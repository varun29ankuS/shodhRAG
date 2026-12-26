//! Reading a mailbox, with no way to change it.
//!
//! [`Mailbox`] keeps the IMAP session to itself. What it can send is all here: `LOGIN` or
//! `AUTHENTICATE`, `CAPABILITY`, `LIST`, `EXAMINE` (never `SELECT`), `UID SEARCH`, `UID FETCH`
//! with `BODY.PEEK`, `NOOP`, `LOGOUT`, and `APPEND` to Drafts or Sent. A folder opened with
//! `EXAMINE` is read-only on the server, so reading cannot mark mail as read.
//!
//! Before the password goes out, the connection is encrypted and the certificate checked. With
//! STARTTLS, the server must offer it, must accept it, and must not have sent anything ahead
//! (bytes slipped in before the encryption would otherwise be taken for the server's).

use std::time::Duration;

use async_imap::imap_proto::{MailboxDatum, NameAttribute, Response, ResponseCode, Status};
use async_imap::types::{Fetch, Flag};
use async_imap::{Client, Session};
use base64::Engine as _;
use chrono::NaiveDate;
use futures_util::TryStreamExt;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;

use crate::framing::{Guarded, Wire};
use crate::message::{self, Headers};
use crate::settings::{Credential, Security, Server};
use crate::{MailError, Result};

/// How long connecting, signing in and each short command may take.
const STEP: Duration = Duration::from_secs(30);
/// How long a search or a download may take.
const LONG: Duration = Duration::from_secs(120);

/// How much one short command may answer.
const SMALL: u64 = 1024 * 1024;
/// How much a search may answer: the numbers of over a million messages.
const SEARCH: u64 = 12 * 1024 * 1024;

/// How much of a message is read for its text.
pub const READ_BYTES: u32 = 3 * 1024 * 1024;
/// The largest message an attachment is taken from.
pub const MAX_MESSAGE: u32 = 50 * 1024 * 1024;
/// The most messages one search returns.
pub const MAX_RESULTS: usize = 50;

type Stream = Guarded<Box<dyn Wire>>;

/// A place in the mailbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Place {
    /// The inbox.
    Inbox,
    /// Sent mail.
    Sent,
    /// Drafts.
    Drafts,
    /// Everything, where the server has such a folder (Gmail).
    All,
    /// The archive.
    Archive,
    /// Junk.
    Spam,
    /// Deleted mail.
    Trash,
    /// A folder by name, as [`Mailbox::folders`] shows it.
    Named(String),
}

/// A folder of the mailbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Folder {
    /// The name the server uses.
    raw: String,
    /// The name as a person reads it.
    pub name: String,
    /// What it is for, when the server says so or the name is a usual one.
    pub place: Option<Place>,
}

/// What to look for. Every part given must match.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Query {
    /// Words anywhere in the message.
    pub text: Option<String>,
    /// In the sender's name or address.
    pub from: Option<String>,
    /// In the recipients.
    pub to: Option<String>,
    /// In the subject.
    pub subject: Option<String>,
    /// Received on this day or later.
    pub since: Option<NaiveDate>,
    /// Received before this day.
    pub before: Option<NaiveDate>,
    /// Only mail not read yet.
    pub unread: bool,
    /// The message with this id.
    pub message_id: Option<String>,
}

/// Where a message is. It stops being valid when the server rebuilds the folder.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct MessageRef {
    /// The folder's generation.
    pub validity: u32,
    /// The message's number in it.
    pub uid: u32,
    /// The folder's name, as the server has it.
    pub folder: String,
}

impl std::fmt::Display for MessageRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.validity, self.uid, self.folder)
    }
}

impl std::str::FromStr for MessageRef {
    type Err = MailError;

    fn from_str(value: &str) -> Result<Self> {
        let mut parts = value.splitn(3, '.');
        let number = |p: Option<&str>| p.and_then(|p| p.parse::<u32>().ok());
        match (number(parts.next()), number(parts.next()), parts.next()) {
            (Some(validity), Some(uid), Some(folder))
                if uid > 0 && !folder.is_empty() && !folder.chars().any(char::is_control) =>
            {
                Ok(Self {
                    validity,
                    uid,
                    folder: folder.to_string(),
                })
            }
            _ => Err(MailError::Invalid(
                "That is not a message id from a search.".into(),
            )),
        }
    }
}

/// One message of a search.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// Where it is.
    pub at: MessageRef,
    /// Who, when, about what.
    pub headers: Headers,
    /// Whether it is read.
    pub seen: bool,
    /// Its size in bytes.
    pub size: u32,
}

/// A search's answer: the newest messages, and how many there are in all.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Hits {
    /// How many match.
    pub total: usize,
    /// The newest of them, newest first.
    pub messages: Vec<Found>,
}

/// A message as it came.
pub struct Raw {
    /// Its bytes, or the first of them.
    pub bytes: Vec<u8>,
    /// Whether that is the whole message.
    pub complete: bool,
    /// Whether it is read.
    pub seen: bool,
}

/// A signed-in mailbox. See the module's documentation for what it can do.
pub struct Mailbox {
    session: Session<Stream>,
    /// The server takes literals without being asked first.
    quick_literals: bool,
    folders: Option<Vec<Folder>>,
    /// The folder open now, with its generation and how many messages it has.
    open: Option<(String, u32, u32)>,
}

impl std::fmt::Debug for Mailbox {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Mailbox").finish_non_exhaustive()
    }
}

/// Connect to `server` and sign in as `user`.
pub async fn connect(server: &Server, user: &str, credential: &Credential) -> Result<Mailbox> {
    server.check()?;
    let tcp = within(STEP, async {
        TcpStream::connect((server.host.as_str(), server.port))
            .await
            .map_err(|e| match MailError::from(std::io::Error::from(e.kind())) {
                // A name that does not resolve has no error kind of its own.
                MailError::BadAnswer => MailError::Offline,
                other => other,
            })
    })
    .await?;
    within(STEP, async {
        match server.security {
            Security::Tls => {
                let stream = tls(&server.host, tcp).await?;
                sign_in(stream, false, user, credential).await
            }
            Security::StartTls => {
                let tcp = start_tls(tcp).await?;
                let stream = tls(&server.host, tcp).await?;
                sign_in(stream, true, user, credential).await
            }
        }
    })
    .await
}

/// Encrypt, with the system's certificate and host name checks.
async fn tls(host: &str, tcp: TcpStream) -> Result<Box<dyn Wire>> {
    let connector = native_tls::TlsConnector::builder()
        .min_protocol_version(Some(native_tls::Protocol::Tlsv12))
        .build()
        .map_err(|_| MailError::NotSecure)?;
    let stream = tokio_native_tls::TlsConnector::from(connector)
        .connect(host, tcp)
        .await
        .map_err(|_| MailError::NotSecure)?;
    Ok(Box::new(stream))
}

/// Ask a plain connection to turn encrypted, and refuse every answer but a clean yes.
async fn start_tls(mut tcp: TcpStream) -> Result<TcpStream> {
    greeting(&mut tcp).await?;
    let capabilities = capabilities(&mut tcp, "S1").await?;
    if !capabilities.iter().any(|c| c == "STARTTLS") {
        return Err(MailError::NoTls);
    }
    tcp.write_all(b"S2 STARTTLS\r\n").await?;
    tcp.flush().await?;
    loop {
        let line = read_line(&mut tcp).await?;
        if let Some(rest) = line.strip_prefix("S2 ") {
            if !rest.to_ascii_uppercase().starts_with("OK") {
                return Err(MailError::NoTls);
            }
            // Lines are read a byte at a time, so nothing sent ahead sits in a buffer here:
            // whatever follows goes to the TLS handshake, which fails on anything else.
            return Ok(tcp);
        }
        if !line.starts_with('*') {
            return Err(MailError::BadAnswer);
        }
    }
}

/// The server's first line. Anything but a plain welcome is refused: `PREAUTH` before TLS is
/// how an attacker skips the encryption, and after it means someone else's session.
async fn greeting<S: tokio::io::AsyncRead + Unpin>(stream: &mut S) -> Result<()> {
    let line = read_line(stream).await?;
    let upper = line.to_ascii_uppercase();
    if upper.starts_with("* OK") {
        Ok(())
    } else if upper.starts_with("* BYE") {
        Err(match MailError::from_sign_in(&line) {
            MailError::WrongPassword => MailError::Refused,
            other => other,
        })
    } else {
        Err(MailError::BadAnswer)
    }
}

async fn capabilities<S>(stream: &mut S, tag: &str) -> Result<Vec<String>>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    stream
        .write_all(format!("{tag} CAPABILITY\r\n").as_bytes())
        .await?;
    stream.flush().await?;
    let mut found = Vec::new();
    for _ in 0..50 {
        let line = read_line(stream).await?.to_ascii_uppercase();
        if let Some(list) = line.strip_prefix("* CAPABILITY ") {
            found.extend(list.split_whitespace().map(str::to_string));
        } else if let Some(rest) = line.strip_prefix(&format!("{tag} ")) {
            return if rest.starts_with("OK") {
                Ok(found)
            } else {
                Err(MailError::BadAnswer)
            };
        }
    }
    Err(MailError::BadAnswer)
}

/// One line, read byte by byte so that nothing after it is taken from the stream.
async fn read_line<S: tokio::io::AsyncRead + Unpin>(stream: &mut S) -> Result<String> {
    let mut line = Vec::new();
    loop {
        let byte = stream.read_u8().await?;
        if byte == b'\n' {
            break;
        }
        line.push(byte);
        if line.len() > 8 * 1024 {
            return Err(MailError::BadAnswer);
        }
    }
    if line.last() == Some(&b'\r') {
        line.pop();
    }
    Ok(String::from_utf8_lossy(&line).into_owned())
}

struct Plain<'a> {
    user: &'a str,
    password: &'a str,
}

impl async_imap::Authenticator for Plain<'_> {
    type Response = String;
    fn process(&mut self, _challenge: &[u8]) -> String {
        format!("\0{}\0{}", self.user, self.password)
    }
}

/// Sign in over an encrypted stream. `greeted`: the welcome was read before the encryption.
async fn sign_in(
    mut stream: Box<dyn Wire>,
    greeted: bool,
    user: &str,
    credential: &Credential,
) -> Result<Mailbox> {
    if !greeted {
        greeting(&mut stream).await?;
    }
    // What was said before the encryption does not count, so this is always asked here.
    let offered = capabilities(&mut stream, "S3").await?;
    let mut guarded = Guarded::new(stream);
    guarded.allow(SMALL);
    let client = Client::new(guarded);
    let refused = |error: async_imap::error::Error| match error {
        async_imap::error::Error::No(text) | async_imap::error::Error::Bad(text) => {
            MailError::from_sign_in(&text)
        }
        other => other.into(),
    };
    let Credential::Password(password) = credential;
    let login = !offered.iter().any(|c| c == "LOGINDISABLED");
    let plain = offered.iter().any(|c| c == "AUTH=PLAIN");
    let simple = user.is_ascii() && password.is_ascii();
    let mut session = if login && (simple || !plain) {
        client
            .login(user, password)
            .await
            .map_err(|(e, _)| refused(e))?
    } else if plain {
        client
            .authenticate("PLAIN", Plain { user, password })
            .await
            .map_err(|(e, _)| refused(e))?
    } else {
        return Err(MailError::Refused);
    };
    session.get_mut().allow(SMALL);
    let quick_literals = session
        .capabilities()
        .await
        .is_ok_and(|c| c.has_str("LITERAL+") || c.has_str("LITERAL-"));
    Ok(Mailbox {
        session,
        quick_literals,
        folders: None,
        open: None,
    })
}

async fn within<T>(
    limit: Duration,
    work: impl std::future::Future<Output = Result<T>>,
) -> Result<T> {
    timeout(limit, work)
        .await
        .unwrap_or(Err(MailError::Timeout))
}

impl Mailbox {
    /// Whether the server still answers.
    pub async fn alive(&mut self) -> bool {
        self.session.get_mut().allow(SMALL);
        within(Duration::from_secs(5), async {
            Ok(self.session.noop().await?)
        })
        .await
        .is_ok()
    }

    /// Leave.
    pub async fn close(mut self) {
        self.session.get_mut().allow(SMALL);
        let _ = timeout(Duration::from_secs(5), self.session.logout()).await;
    }

    /// The folders that hold messages.
    pub async fn folders(&mut self) -> Result<Vec<Folder>> {
        if let Some(folders) = &self.folders {
            return Ok(folders.clone());
        }
        self.session.get_mut().allow(SMALL);
        let session = &mut self.session;
        let names = within(STEP, async {
            let names: Vec<_> = session
                .list(Some(""), Some("*"))
                .await?
                .try_collect()
                .await?;
            Ok(names)
        })
        .await?;
        let mut folders: Vec<Folder> = Vec::new();
        for name in &names {
            let mut place = None;
            let mut holds = true;
            for attribute in name.attributes() {
                match attribute {
                    NameAttribute::NoSelect => holds = false,
                    NameAttribute::All => place = Some(Place::All),
                    NameAttribute::Archive => place = Some(Place::Archive),
                    NameAttribute::Drafts => place = Some(Place::Drafts),
                    NameAttribute::Junk => place = Some(Place::Spam),
                    NameAttribute::Sent => place = Some(Place::Sent),
                    NameAttribute::Trash => place = Some(Place::Trash),
                    _ => {}
                }
            }
            let raw = name.name().to_string();
            if !holds || raw.chars().any(char::is_control) {
                continue;
            }
            if raw.eq_ignore_ascii_case("INBOX") {
                place = Some(Place::Inbox);
            }
            folders.push(Folder {
                name: decode_folder(&raw),
                raw,
                place,
            });
        }
        guess_places(&mut folders);
        self.folders = Some(folders.clone());
        Ok(folders)
    }

    async fn folder(&mut self, place: &Place) -> Result<String> {
        if *place == Place::Inbox {
            return Ok("INBOX".into());
        }
        let folders = self.folders().await?;
        // Only a name the server listed is ever sent back to it.
        let found = match place {
            Place::Named(name) => folders
                .iter()
                .find(|f| f.name == *name || f.raw == *name)
                .or_else(|| {
                    folders
                        .iter()
                        .find(|f| f.name.to_lowercase() == name.to_lowercase())
                }),
            place => folders.iter().find(|f| f.place.as_ref() == Some(place)),
        };
        found.map(|f| f.raw.clone()).ok_or(MailError::NoSuchFolder)
    }

    /// Open a folder read-only. Returns its generation and how many messages it has.
    async fn open(&mut self, folder: &str) -> Result<(u32, u32)> {
        self.open = None;
        self.session.get_mut().allow(SMALL);
        let session = &mut self.session;
        let opened = within(STEP, async {
            session.examine(folder).await.map_err(|e| match e {
                async_imap::error::Error::No(_) => MailError::NoSuchFolder,
                other => other.into(),
            })
        })
        .await?;
        let validity = opened.uid_validity.unwrap_or(0);
        self.open = Some((folder.to_string(), validity, opened.exists));
        Ok((validity, opened.exists))
    }

    /// The newest messages of `place` that match `query`, at most `limit`.
    pub async fn search(&mut self, place: &Place, query: &Query, limit: usize) -> Result<Hits> {
        let parts = search_parts(query)?;
        let limit = limit.clamp(1, MAX_RESULTS);
        let folder = self.folder(place).await?;
        let (validity, exists) = self.open(&folder).await?;
        if exists == 0 {
            return Ok(Hits::default());
        }
        let (mut uids, total) = if parts.is_empty() {
            // Everything matches: ask only for the numbers of the last few.
            let first = exists.saturating_sub(limit as u32 - 1).max(1);
            let uids = self
                .find(&[Part::Words(format!("{first}:*"))], false)
                .await?;
            (uids, exists as usize)
        } else {
            let utf8 = parts
                .iter()
                .any(|p| matches!(p, Part::Text(t) if !t.is_ascii()));
            let uids = self.find(&parts, utf8).await?;
            let total = uids.len();
            (uids, total)
        };
        uids.sort_unstable_by(|a, b| b.cmp(a));
        uids.dedup();
        uids.truncate(limit);
        if uids.is_empty() {
            return Ok(Hits::default());
        }
        let set = uids
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(",");
        let fetched = self
            .fetch(
                &set,
                "(UID FLAGS RFC822.SIZE BODY.PEEK[HEADER.FIELDS (FROM REPLY-TO TO CC SUBJECT DATE MESSAGE-ID)])",
                uids.len() as u64 * 128 * 1024 + SMALL,
            )
            .await?;
        let mut messages: Vec<Found> = fetched
            .iter()
            .filter_map(|f| {
                Some(Found {
                    at: MessageRef {
                        validity,
                        uid: f.uid?,
                        folder: folder.clone(),
                    },
                    headers: message::headers(f.header().unwrap_or_default()),
                    seen: f.flags().any(|flag| flag == Flag::Seen),
                    size: f.size.unwrap_or(0),
                })
            })
            // A server can add answers nobody asked for.
            .filter(|f| uids.contains(&f.at.uid))
            .collect();
        messages.sort_by_key(|m| std::cmp::Reverse(m.at.uid));
        messages.dedup_by_key(|f| f.at.uid);
        Ok(Hits { total, messages })
    }

    /// The first `max` bytes of a message.
    pub async fn read(&mut self, at: &MessageRef, max: u32) -> Result<Raw> {
        self.enter(at).await?;
        let uid = at.uid.to_string();
        let query = format!("(UID FLAGS RFC822.SIZE BODY.PEEK[]<0.{max}>)");
        let fetched = self.fetch(&uid, &query, u64::from(max) + SMALL).await?;
        let found = fetched
            .iter()
            .find(|f| f.uid == Some(at.uid))
            .ok_or(MailError::NoSuchMessage)?;
        let bytes = found.body().unwrap_or_default().to_vec();
        let size = found.size.unwrap_or(0) as usize;
        let seen = found.flags().any(|flag| flag == Flag::Seen);
        Ok(Raw {
            // Servers count line ends in different ways, so a small difference is no cut.
            complete: bytes.len() < max as usize || bytes.len() >= size,
            seen,
            bytes,
        })
    }

    /// A whole message, or [`MailError::TooLarge`].
    pub async fn read_whole(&mut self, at: &MessageRef) -> Result<Vec<u8>> {
        self.enter(at).await?;
        let uid = at.uid.to_string();
        let fetched = self.fetch(&uid, "(UID RFC822.SIZE)", SMALL).await?;
        let size = fetched
            .iter()
            .find(|f| f.uid == Some(at.uid))
            .ok_or(MailError::NoSuchMessage)?
            .size
            .unwrap_or(0);
        if size > MAX_MESSAGE {
            return Err(MailError::TooLarge(MAX_MESSAGE / (1024 * 1024)));
        }
        let raw = self.read(at, MAX_MESSAGE).await?;
        if raw.complete {
            Ok(raw.bytes)
        } else {
            Err(MailError::TooLarge(MAX_MESSAGE / (1024 * 1024)))
        }
    }

    /// Put a finished message into Drafts.
    pub async fn save_draft(&mut self, bytes: &[u8]) -> Result<()> {
        self.append(&Place::Drafts, "(\\Draft \\Seen)", bytes).await
    }

    /// Put a copy of a sent message into Sent, unless it is there already.
    pub async fn keep_sent_copy(&mut self, message_id: &str, bytes: &[u8]) -> Result<()> {
        let query = Query {
            message_id: Some(message_id.to_string()),
            ..Query::default()
        };
        if self.search(&Place::Sent, &query, 1).await?.total > 0 {
            return Ok(());
        }
        self.append(&Place::Sent, "(\\Seen)", bytes).await
    }

    async fn append(&mut self, place: &Place, flags: &str, bytes: &[u8]) -> Result<()> {
        let folder = self.folder(place).await?;
        self.session.get_mut().allow(SMALL);
        let session = &mut self.session;
        within(LONG, async {
            Ok(session.append(&folder, Some(flags), None, bytes).await?)
        })
        .await
    }

    /// Open the message's folder and check it is still the same one.
    async fn enter(&mut self, at: &MessageRef) -> Result<()> {
        if let Some((folder, validity, _)) = &self.open {
            if *folder == at.folder && *validity == at.validity {
                return Ok(());
            }
        }
        // The id came back from the model: only a folder the server listed is opened.
        let known = at.folder.eq_ignore_ascii_case("INBOX")
            || self.folders().await?.iter().any(|f| f.raw == at.folder);
        if !known {
            return Err(MailError::NoSuchMessage);
        }
        let (validity, _) = self.open(&at.folder).await?;
        if validity == at.validity {
            Ok(())
        } else {
            Err(MailError::NoSuchMessage)
        }
    }

    async fn fetch(&mut self, uids: &str, query: &str, budget: u64) -> Result<Vec<Fetch>> {
        self.session.get_mut().allow(budget);
        let session = &mut self.session;
        within(LONG, async {
            Ok(session.uid_fetch(uids, query).await?.try_collect().await?)
        })
        .await
    }

    /// Run a search. Text in other scripts goes as literals, which is the only form the
    /// protocol allows for it.
    async fn find(&mut self, parts: &[Part], utf8: bool) -> Result<Vec<u32>> {
        self.session.get_mut().allow(SEARCH);
        let lines = search_lines(parts, utf8, self.quick_literals);
        let session = &mut self.session;
        within(LONG, async {
            let mut lines = lines.iter();
            let id = session
                .run_command(lines.next().map(String::as_str).unwrap_or_default())
                .await?;
            let mut found = Vec::new();
            loop {
                let answer = session
                    .read_response()
                    .await?
                    .ok_or(MailError::ConnectionLost)?;
                match answer.parsed() {
                    Response::MailboxData(MailboxDatum::Search(uids)) => found.extend(uids),
                    Response::Continue(_) => {
                        // The server is ready for the literal just announced.
                        let next = lines.next().ok_or(MailError::BadAnswer)?;
                        session.run_command_untagged(next).await?;
                    }
                    Response::Done {
                        tag,
                        status,
                        outcome,
                    } if *tag == id => {
                        let charset = matches!(outcome.code, Some(ResponseCode::BadCharset(_)));
                        let said = outcome.information.as_deref().unwrap_or_default();
                        return match status {
                            Status::Ok => Ok(found),
                            _ => Err(search_refusal(charset, utf8, said)),
                        };
                    }
                    Response::Data {
                        status: Status::Bye,
                        ..
                    } => return Err(MailError::ConnectionLost),
                    _ => {}
                }
            }
        })
        .await
    }
}

/// Why a server refused a search. A limit on the account comes first: with it, nothing is
/// known about the script the text is in.
fn search_refusal(bad_charset: bool, utf8: bool, said: &str) -> MailError {
    match MailError::from_refusal(said) {
        MailError::RateLimited => MailError::RateLimited,
        _ if bad_charset || utf8 => MailError::SearchCharset,
        other => other,
    }
}

/// A piece of a search: protocol words made here, or text from outside.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Part {
    Words(String),
    Text(String),
}

fn search_parts(query: &Query) -> Result<Vec<Part>> {
    let mut parts = Vec::new();
    let mut words = |w: &str| parts.push(Part::Words(w.to_string()));
    if query.unread {
        words("UNSEEN");
    }
    if let Some(day) = query.since {
        words(&format!("SINCE {}", day.format("%d-%b-%Y")));
    }
    if let Some(day) = query.before {
        words(&format!("BEFORE {}", day.format("%d-%b-%Y")));
    }
    for (key, value) in [
        ("FROM", &query.from),
        ("TO", &query.to),
        ("SUBJECT", &query.subject),
        ("TEXT", &query.text),
        ("HEADER Message-ID", &query.message_id),
    ] {
        let Some(value) = value.as_deref().map(str::trim).filter(|v| !v.is_empty()) else {
            continue;
        };
        if value.chars().any(char::is_control) {
            return Err(MailError::Invalid(
                "A search cannot have line breaks or control characters.".into(),
            ));
        }
        if value.chars().count() > 300 {
            return Err(MailError::Invalid(
                "The search text is too long (300 characters).".into(),
            ));
        }
        parts.push(Part::Words(key.to_string()));
        parts.push(Part::Text(value.to_string()));
    }
    Ok(parts)
}

/// The command, cut where the server has to say it is ready for a literal. With `quick`
/// literals it is one piece.
fn search_lines(parts: &[Part], utf8: bool, quick: bool) -> Vec<String> {
    let mut lines = vec![String::from("UID SEARCH")];
    if utf8 {
        lines[0].push_str(" CHARSET UTF-8");
    }
    for part in parts {
        let last = lines.len() - 1;
        match part {
            Part::Words(words) => {
                lines[last].push(' ');
                lines[last].push_str(words);
            }
            Part::Text(text) if text.is_ascii() => {
                let quoted = text.replace('\\', "\\\\").replace('"', "\\\"");
                lines[last].push_str(&format!(" \"{quoted}\""));
            }
            Part::Text(text) if quick => {
                lines[last].push_str(&format!(" {{{}+}}\r\n{text}", text.len()));
            }
            Part::Text(text) => {
                lines[last].push_str(&format!(" {{{}}}", text.len()));
                lines.push(text.clone());
            }
        }
    }
    lines
}

/// Name the folders whose purpose the server does not say, by the usual names.
fn guess_places(folders: &mut [Folder]) {
    for (place, names) in [
        (
            Place::Sent,
            &["sent", "sent items", "sent mail", "sent messages"][..],
        ),
        (Place::Drafts, &["drafts", "draft"][..]),
        (Place::Archive, &["archive", "archives"][..]),
        (
            Place::Spam,
            &["spam", "junk", "junk e-mail", "junk mail"][..],
        ),
        (
            Place::Trash,
            &["trash", "deleted items", "deleted messages", "bin"][..],
        ),
    ] {
        if folders.iter().any(|f| f.place.as_ref() == Some(&place)) {
            continue;
        }
        let named = folders.iter_mut().find(|f| {
            let name = f.name.to_lowercase();
            // Some servers keep every folder under the inbox.
            let name = name
                .strip_prefix("inbox.")
                .or_else(|| name.strip_prefix("inbox/"))
                .unwrap_or(&name);
            f.place.is_none() && names.contains(&name)
        });
        if let Some(folder) = named {
            folder.place = Some(place);
        }
    }
}

/// A folder's name in IMAP's own form of UTF-7, as text. A name that is not in that form is
/// shown as it is.
fn decode_folder(raw: &str) -> String {
    let mut out = String::new();
    let mut rest = raw;
    while let Some(start) = rest.find('&') {
        out.push_str(&rest[..start]);
        let Some(length) = rest[start..].find('-') else {
            return raw.to_string();
        };
        let coded = &rest[start + 1..start + length];
        if coded.is_empty() {
            out.push('&');
        } else {
            let bytes = base64::engine::general_purpose::STANDARD_NO_PAD
                .decode(coded.replace(',', "/"))
                .ok()
                .filter(|b| b.len() % 2 == 0);
            let Some(bytes) = bytes else {
                return raw.to_string();
            };
            let units = bytes.chunks(2).map(|b| u16::from_be_bytes([b[0], b[1]]));
            out.extend(char::decode_utf16(units).map(|c| c.unwrap_or('\u{FFFD}')));
        }
        rest = &rest[start + length + 1..];
    }
    out.push_str(rest);
    crate::text::one_line(&out, 200)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_limit_is_said_before_a_script_that_cannot_be_searched() {
        let limits = [
            "[OVERQUOTA] Account exceeded command or bandwidth limits. (Failure)",
            "[LIMIT] Too many commands",
        ];
        for said in limits {
            for (charset, utf8) in [(false, true), (true, true), (false, false)] {
                let error = search_refusal(charset, utf8, said);
                assert_eq!(error, MailError::RateLimited, "{said}");
            }
        }
        let of = |charset, utf8| search_refusal(charset, utf8, "Could not parse command");
        assert_eq!(of(false, true), MailError::SearchCharset);
        assert_eq!(of(true, false), MailError::SearchCharset);
        assert_eq!(of(false, false), MailError::Refused);
    }

    #[test]
    fn a_query_cannot_start_a_second_command() {
        for bad in [
            "x\r\nA2 STORE 1 +FLAGS (\\Deleted)",
            "x\nA2 EXPUNGE",
            "x\rA2 EXPUNGE",
            "x\0",
        ] {
            for query in [
                Query {
                    text: Some(bad.into()),
                    ..Query::default()
                },
                Query {
                    from: Some(bad.into()),
                    ..Query::default()
                },
                Query {
                    to: Some(bad.into()),
                    ..Query::default()
                },
                Query {
                    subject: Some(bad.into()),
                    ..Query::default()
                },
                Query {
                    message_id: Some(bad.into()),
                    ..Query::default()
                },
            ] {
                assert!(search_parts(&query).is_err(), "{query:?}");
            }
        }
        let query = Query {
            text: Some("a\" OR ALL \\".into()),
            ..Query::default()
        };
        assert_eq!(
            search_lines(&search_parts(&query).unwrap(), false, true),
            ["UID SEARCH TEXT \"a\\\" OR ALL \\\\\""]
        );
    }

    #[test]
    fn other_scripts_are_sent_as_literals_of_their_length_in_bytes() {
        let query = Query {
            subject: Some("बिल".into()),
            from: Some("asha".into()),
            since: NaiveDate::from_ymd_opt(2026, 12, 1),
            unread: true,
            ..Query::default()
        };
        let parts = search_parts(&query).unwrap();
        assert_eq!(
            search_lines(&parts, true, true),
            ["UID SEARCH CHARSET UTF-8 UNSEEN SINCE 01-Dec-2026 FROM \"asha\" SUBJECT {9+}\r\nबिल"]
        );
        assert_eq!(
            search_lines(&parts, true, false),
            [
                "UID SEARCH CHARSET UTF-8 UNSEEN SINCE 01-Dec-2026 FROM \"asha\" SUBJECT {9}",
                "बिल"
            ]
        );
    }

    #[test]
    fn folder_names_and_purposes() {
        assert_eq!(decode_folder("Entw&APw-rfe"), "Entwürfe");
        assert_eq!(decode_folder("R&-D"), "R&D");
        assert_eq!(decode_folder("broken & name"), "broken & name");
        let folder = |raw: &str, place| Folder {
            raw: raw.into(),
            name: raw.into(),
            place,
        };
        let mut folders = vec![
            folder("INBOX", Some(Place::Inbox)),
            folder("INBOX.Sent", None),
            folder("Drafts", None),
            folder("Old sent", None),
        ];
        guess_places(&mut folders);
        assert_eq!(folders[1].place, Some(Place::Sent));
        assert_eq!(folders[2].place, Some(Place::Drafts));
        assert_eq!(folders[3].place, None);
    }

    #[test]
    fn message_ids_survive_and_nonsense_is_refused() {
        let at = MessageRef {
            validity: 7,
            uid: 42,
            folder: "[Gmail]/Sent. Mail".into(),
        };
        assert_eq!(at.to_string().parse::<MessageRef>().unwrap(), at);
        for bad in [
            "",
            "1.2",
            "1.0.INBOX",
            "a.b.c",
            "1.2.",
            "1.2.INBOX\r\nA2 EXPUNGE",
        ] {
            assert!(bad.parse::<MessageRef>().is_err(), "{bad:?}");
        }
    }

    /// A server that plays a script: it reads a line, checks how it starts, and answers.
    async fn scripted(
        script: Vec<(&'static str, Vec<u8>)>,
    ) -> (Result<Mailbox>, tokio::task::JoinHandle<Vec<String>>) {
        let (ours, theirs) = tokio::io::duplex(1024 * 1024);
        let server = tokio::spawn(async move {
            let mut theirs = theirs;
            let mut seen = Vec::new();
            let _ = theirs.write_all(b"* OK ready\r\n").await;
            for (expect, answer) in script {
                let Ok(line) = read_line(&mut theirs).await else {
                    break;
                };
                assert!(line.contains(expect), "expected {expect}, got {line}");
                let tag = line.split(' ').next().unwrap_or_default().to_string();
                seen.push(line);
                let answer = [&answer[..], tag.as_bytes(), b" OK done\r\n"].concat();
                if theirs.write_all(&answer).await.is_err() {
                    break;
                }
            }
            while let Ok(line) = read_line(&mut theirs).await {
                seen.push(line);
            }
            seen
        });
        let credential = Credential::Password("pass \"word\"".into());
        (
            sign_in(Box::new(ours), false, "asha@example.com", &credential).await,
            server,
        )
    }

    fn opening() -> Vec<(&'static str, Vec<u8>)> {
        vec![
            (
                "CAPABILITY",
                b"* CAPABILITY IMAP4rev1 LITERAL+\r\n".to_vec(),
            ),
            (
                "LOGIN \"asha@example.com\" \"pass \\\"word\\\"\"",
                Vec::new(),
            ),
            (
                "CAPABILITY",
                b"* CAPABILITY IMAP4rev1 LITERAL+\r\n".to_vec(),
            ),
        ]
    }

    #[tokio::test]
    async fn a_search_opens_the_folder_read_only_and_peeks() {
        let header = "From: Asha <asha@example.com>\r\nSubject: Hi\r\n\r\n";
        let mut script = opening();
        script.push((
            "EXAMINE \"INBOX\"",
            b"* 9 EXISTS\r\n* OK [UIDVALIDITY 7] ok\r\n".to_vec(),
        ));
        script.push(("UID SEARCH FROM \"asha\"", b"* SEARCH 3 11 5\r\n".to_vec()));
        script.push((
            "UID FETCH 11,5 (UID FLAGS RFC822.SIZE BODY.PEEK[HEADER.FIELDS",
            format!("* 4 FETCH (UID 5 FLAGS (\\Seen) RFC822.SIZE 10 BODY[HEADER.FIELDS (FROM)] {{{0}}}\r\n{header})\r\n* 8 FETCH (UID 11 FLAGS () RFC822.SIZE 20 BODY[HEADER.FIELDS (FROM)] {{{0}}}\r\n{header})\r\n* 9 FETCH (UID 99 FLAGS () RFC822.SIZE 1)\r\n", header.len()).into_bytes(),
        ));
        let (mailbox, server) = scripted(script).await;
        let mut mailbox = mailbox.unwrap();
        let query = Query {
            from: Some("asha".into()),
            ..Query::default()
        };
        let hits = mailbox.search(&Place::Inbox, &query, 2).await.unwrap();
        assert_eq!(hits.total, 3);
        assert_eq!(
            hits.messages.iter().map(|m| m.at.uid).collect::<Vec<_>>(),
            [11, 5]
        );
        assert_eq!(hits.messages[0].headers.subject, "Hi");
        assert!(!hits.messages[0].seen && hits.messages[1].seen);
        drop(mailbox);
        let sent = server.await.unwrap().join("\n");
        for word in [
            "SELECT", "STORE", "EXPUNGE", "MOVE", "COPY", "DELETE", " BODY[",
        ] {
            assert!(!sent.contains(word), "{word} in {sent}");
        }
    }

    #[tokio::test]
    async fn a_message_of_a_rebuilt_folder_is_not_mixed_up_with_another() {
        let mut script = opening();
        script.push((
            "EXAMINE",
            b"* 9 EXISTS\r\n* OK [UIDVALIDITY 8] ok\r\n".to_vec(),
        ));
        let (mailbox, _server) = scripted(script).await;
        let at = MessageRef {
            validity: 7,
            uid: 1,
            folder: "INBOX".into(),
        };
        assert_eq!(
            mailbox.unwrap().read(&at, 100).await.err(),
            Some(MailError::NoSuchMessage)
        );
    }

    #[tokio::test]
    async fn an_answer_far_over_what_was_asked_for_is_refused() {
        let mut script = opening();
        script.push((
            "EXAMINE",
            b"* 9 EXISTS\r\n* OK [UIDVALIDITY 7] ok\r\n".to_vec(),
        ));
        script.push((
            "UID FETCH",
            b"* 1 FETCH (UID 1 FLAGS () RFC822.SIZE 10 BODY[]<0> {400000000}\r\n".to_vec(),
        ));
        let (mailbox, _server) = scripted(script).await;
        let at = MessageRef {
            validity: 7,
            uid: 1,
            folder: "INBOX".into(),
        };
        assert_eq!(
            mailbox.unwrap().read(&at, 100).await.err(),
            Some(MailError::BadAnswer)
        );
    }

    #[tokio::test]
    async fn a_session_that_is_already_signed_in_is_refused() {
        let (ours, mut theirs) = tokio::io::duplex(1024);
        theirs.write_all(b"* PREAUTH welcome\r\n").await.unwrap();
        let credential = Credential::Password("secret".into());
        let result = sign_in(Box::new(ours), false, "asha", &credential).await;
        assert_eq!(result.err(), Some(MailError::BadAnswer));
        let mut sent = Vec::new();
        theirs.read_to_end(&mut sent).await.unwrap();
        assert!(sent.is_empty());
    }
}
