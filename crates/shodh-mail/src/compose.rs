//! Building a message once, and reading it back to show exactly what will be sent.
//!
//! [`build`] makes the finished bytes: date, message id, boundaries and attachment content are
//! fixed in them. It then parses those bytes and compares what they say with what was asked
//! for; what is shown to the person ([`Ready::shown`]) comes from the parsed bytes and the
//! envelope, not from the request. A message that does not read back the same is refused.

use std::time::SystemTime;

use lettre::message::header::{ContentTransferEncoding, ContentType};
use lettre::message::{Attachment as Part, Body, Mailbox, MultiPart, SinglePart};
use serde::{Deserialize, Serialize};

use crate::address::{check_address, domain_of, Person};
use crate::{message, text, MailError};

/// The most recipients of one message, Cc and Bcc included.
pub const MAX_RECIPIENTS: usize = 100;
/// The longest text, in characters.
pub const MAX_TEXT: usize = 100_000;
/// The longest subject, in characters.
pub const MAX_SUBJECT: usize = 300;
/// The most attachments, and their size together in bytes (what providers take, before
/// encoding adds a third).
pub const MAX_FILES: usize = 20;
/// See [`MAX_FILES`].
pub const MAX_FILE_BYTES: usize = 18 * 1024 * 1024;

/// A message to build.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Outgoing {
    /// To.
    pub to: Vec<Person>,
    /// Cc.
    #[serde(default)]
    pub cc: Vec<Person>,
    /// Bcc: in the envelope only, never in the message.
    #[serde(default)]
    pub bcc: Vec<Person>,
    /// The subject.
    pub subject: String,
    /// The text.
    pub text: String,
    /// The id of the message this answers.
    #[serde(default)]
    pub in_reply_to: Option<String>,
    /// The ids of the thread, oldest first.
    #[serde(default)]
    pub references: Vec<String>,
}

/// A file to attach.
#[derive(Clone)]
pub struct File {
    /// Its name.
    pub name: String,
    /// Its content.
    pub content: Vec<u8>,
}

/// What a finished message says, as read back from its bytes. `bcc` is from the envelope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shown {
    /// From.
    pub from: Person,
    /// To.
    pub to: Vec<Person>,
    /// Cc.
    pub cc: Vec<Person>,
    /// Bcc.
    pub bcc: Vec<Person>,
    /// The subject.
    pub subject: String,
    /// The whole text.
    pub text: String,
    /// Name and size of every attachment.
    pub files: Vec<(String, usize)>,
}

/// A finished message: the bytes that go to the server and who gets them.
#[derive(Clone)]
pub struct Ready {
    /// The bytes.
    pub bytes: Vec<u8>,
    /// The sender's address.
    pub from: String,
    /// Every recipient's address, once each.
    pub recipients: Vec<String>,
    /// The message's id, without angle brackets.
    pub message_id: String,
    /// What it says.
    pub shown: Shown,
}

impl std::fmt::Debug for Ready {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Ready")
            .field("bytes", &self.bytes.len())
            .field("recipients", &self.recipients.len())
            .finish_non_exhaustive()
    }
}

impl Ready {
    /// The bytes for the mailbox's Drafts folder: the message, and who gets a blind copy,
    /// which a message that is sent never says and a draft would otherwise lose.
    pub fn for_drafts(&self) -> Vec<u8> {
        if self.shown.bcc.is_empty() {
            return self.bytes.clone();
        }
        let addresses: Vec<&str> = self.shown.bcc.iter().map(|p| p.address.as_str()).collect();
        let mut bytes = format!("Bcc: {}\r\n", addresses.join(",\r\n ")).into_bytes();
        bytes.extend_from_slice(&self.bytes);
        bytes
    }
}

impl Outgoing {
    /// Clean the subject and text (what cannot be seen is taken out, so that what is shown is
    /// what is sent) and refuse what cannot be sent.
    pub fn normalise(mut self) -> Result<Self, MailError> {
        let invalid = |why: &str| Err(MailError::Invalid(why.into()));
        for person in self.to.iter().chain(&self.cc).chain(&self.bcc) {
            check_address(&person.address)?;
        }
        if self.to.len() + self.cc.len() + self.bcc.len() > MAX_RECIPIENTS {
            return invalid("That is more recipients than one message may have (100).");
        }
        for person in self.to.iter_mut().chain(&mut self.cc).chain(&mut self.bcc) {
            person.name = text::one_line(&person.name, 120);
        }
        if self.subject.chars().count() > MAX_SUBJECT {
            return invalid("The subject is too long (300 characters).");
        }
        if self.text.chars().count() > MAX_TEXT {
            return invalid("The text is too long (100,000 characters).");
        }
        self.subject = text::one_line(&self.subject, MAX_SUBJECT);
        self.text = text::clean(&self.text)
            .text
            .lines()
            .map(str::trim_end)
            .collect::<Vec<_>>()
            .join("\n")
            .trim_matches('\n')
            .to_string();
        self.in_reply_to = self.in_reply_to.filter(|id| message::usable_id(id));
        self.references.retain(|id| message::usable_id(id));
        Ok(self)
    }
}

/// Build the finished message `from` sends. See the module's documentation.
pub fn build(from: &Person, draft: &Outgoing, files: Vec<File>) -> Result<Ready, MailError> {
    let draft = draft.clone().normalise()?;
    check_address(&from.address)?;
    let recipients = envelope(&draft);
    if recipients.is_empty() {
        return Err(MailError::Invalid("The message has no recipient.".into()));
    }
    if files.len() > MAX_FILES
        || files.iter().map(|f| f.content.len()).sum::<usize>() > MAX_FILE_BYTES
    {
        return Err(MailError::Invalid(
            "The attachments are too large (20 files, 18 MB together).".into(),
        ));
    }
    let domain = domain_of(&from.address).unwrap_or_default();
    // The id says nothing about this computer: the library would put its name in it.
    let message_id = format!("{}@{domain}", uuid::Uuid::new_v4());

    let mut builder = lettre::Message::builder()
        .from(mailbox(from)?)
        .subject(draft.subject.clone())
        .date(SystemTime::now())
        .message_id(Some(format!("<{message_id}>")));
    for person in &draft.to {
        builder = builder.to(mailbox(person)?);
    }
    for person in &draft.cc {
        builder = builder.cc(mailbox(person)?);
    }
    if let Some(id) = &draft.in_reply_to {
        builder = builder.in_reply_to(format!("<{id}>"));
        let mut thread: Vec<String> = draft.references.iter().map(|r| format!("<{r}>")).collect();
        if !draft.references.contains(id) {
            thread.push(format!("<{id}>"));
        }
        builder = builder.references(thread.join(" "));
    }
    // The envelope is given separately, so the builder need not find one (a message with only
    // Bcc recipients has none it could find) and nothing about Bcc is in the message.
    let envelope = lettre::address::Envelope::new(
        Some(address(&from.address)?),
        recipients
            .iter()
            .map(|r| address(r))
            .collect::<Result<_, _>>()?,
    )
    .map_err(|_| unbuildable())?;
    builder = builder.envelope(envelope);

    let body = SinglePart::plain(draft.text.clone());
    let built = if files.is_empty() {
        builder.singlepart(body)
    } else {
        let mut parts = MultiPart::mixed().singlepart(body);
        for file in &files {
            let name = file_name(&file.name);
            let kind = ContentType::parse(mime_for(&name)).map_err(|_| unbuildable())?;
            // Always base64: a text file sent as text would have its line ends changed on the way.
            let content =
                Body::new_with_encoding(file.content.clone(), ContentTransferEncoding::Base64)
                    .map_err(|_| unbuildable())?;
            parts = parts.singlepart(Part::new(name).body(content, kind));
        }
        builder.multipart(parts)
    }
    .map_err(|_| unbuildable())?;
    let bytes = built.formatted();
    let shown = read_back(&bytes, from, &draft, &files)?;
    Ok(Ready {
        bytes,
        from: from.address.clone(),
        recipients,
        message_id,
        shown,
    })
}

fn unbuildable() -> MailError {
    MailError::Invalid("The message could not be built.".into())
}

fn address(address: &str) -> Result<lettre::Address, MailError> {
    address.parse().map_err(|_| unbuildable())
}

fn mailbox(person: &Person) -> Result<Mailbox, MailError> {
    let name = (!person.name.is_empty()).then(|| person.name.clone());
    Ok(Mailbox::new(name, address(&person.address)?))
}

/// Everyone who gets the message, each address once.
fn envelope(draft: &Outgoing) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for person in draft.to.iter().chain(&draft.cc).chain(&draft.bcc) {
        if !out.iter().any(|a| person.same_address(a)) {
            out.push(person.address.clone());
        }
    }
    out
}

/// The name an attachment gets: one clean line, no folders.
fn file_name(name: &str) -> String {
    let name = text::one_line(name, 150);
    let name = name.rsplit(['/', '\\']).next().unwrap_or_default().trim();
    if name.is_empty() {
        "attachment".into()
    } else {
        name.replace('"', "'")
    }
}

/// The type of a file by its name; anything else is plain bytes.
fn mime_for(name: &str) -> &'static str {
    let ending = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase());
    match ending.as_deref() {
        Some("pdf") => "application/pdf",
        Some("docx") => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        Some("xlsx") => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        Some("pptx") => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("zip") => "application/zip",
        _ => "application/octet-stream",
    }
}

/// What the finished bytes say, or a refusal when that is not what was asked for.
fn read_back(
    bytes: &[u8],
    from: &Person,
    draft: &Outgoing,
    files: &[File],
) -> Result<Shown, MailError> {
    let differs = |what: &str| {
        Err(MailError::Invalid(format!(
            "The finished message does not read back as written ({what}), so it cannot be sent."
        )))
    };
    if !bytes.is_ascii() {
        return differs("encoding");
    }
    let read = message::read(bytes, true);
    let same = |a: &[Person], b: &[Person]| {
        a.len() == b.len()
            && a.iter()
                .zip(b)
                .all(|(a, b)| a.address == b.address && a.name == b.name)
    };
    let headers = read.headers;
    if !same(&headers.from, std::slice::from_ref(from)) || !headers.reply_to.is_empty() {
        return differs("sender");
    }
    if !same(&headers.to, &draft.to) || !same(&headers.cc, &draft.cc) {
        return differs("recipients");
    }
    if headers.subject != draft.subject {
        return differs("subject");
    }
    let text = message::plain_text(bytes).unwrap_or_default();
    if text != draft.text || read.hidden != 0 || read.cut {
        return differs("text");
    }
    if read.attachments.len() != files.len() {
        return differs("attachments");
    }
    let mut shown_files = Vec::new();
    for (i, file) in files.iter().enumerate() {
        let (listed, content) = message::attachment(bytes, i + 1)?;
        if content != file.content || listed.name != file_name(&file.name) {
            return differs("attachments");
        }
        shown_files.push((listed.name, content.len()));
    }
    Ok(Shown {
        from: from.clone(),
        to: headers.to,
        cc: headers.cc,
        bcc: draft.bcc.clone(),
        subject: headers.subject,
        text,
        files: shown_files,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::address::parse_recipient;

    fn me() -> Person {
        parse_recipient("Ravi Kumar <ravi@example.com>").unwrap()
    }

    fn draft() -> Outgoing {
        Outgoing {
            to: vec![parse_recipient("आशा राव <asha@example.com>").unwrap()],
            cc: vec![parse_recipient("team@example.com").unwrap()],
            bcc: vec![parse_recipient("Secret <hidden@example.net>").unwrap()],
            subject: "बैठक कल — 10 बजे".into(),
            text: "नमस्ते आशा,\n\n.\nक्\u{200D}ष ok ❤\u{FE0F}\n-- \nRavi".into(),
            in_reply_to: Some("a1@example.com".into()),
            references: vec!["a0@example.com".into()],
        }
    }

    /// That the message says none of `hidden` and nothing about Bcc. Its own id is left out:
    /// one random id in 170 has the letters "bcc" in it.
    fn says_no_blind_copy(ready: &Ready, hidden: &[&str]) {
        let sent = String::from_utf8(ready.bytes.clone()).unwrap();
        assert_eq!(sent.matches(&ready.message_id).count(), 1);
        let rest = sent.replace(&ready.message_id, "").to_ascii_lowercase();
        for word in hidden.iter().chain(&["bcc"]) {
            assert!(!rest.contains(&word.to_ascii_lowercase()), "{word}: {rest}");
        }
    }

    #[test]
    fn what_is_shown_is_read_from_the_bytes_that_are_sent() {
        let files = vec![
            File {
                name: "बिल.pdf".into(),
                content: vec![0, 159, 146, 150, 13, 10, 10],
            },
            File {
                name: "notes.txt".into(),
                content: b"caf\xe9\nline\r\n".to_vec(),
            },
        ];
        let ready = build(&me(), &draft(), files).unwrap();
        assert_eq!(ready.shown.to[0].shown(), "आशा राव <asha@example.com>");
        assert_eq!(ready.shown.cc[0].address, "team@example.com");
        assert_eq!(ready.shown.subject, "बैठक कल — 10 बजे");
        assert_eq!(
            ready.shown.text,
            "नमस्ते आशा,\n\n.\nक्\u{200D}ष ok ❤\u{FE0F}\n--\nRavi"
        );
        assert_eq!(
            ready.shown.files,
            [("बिल.pdf".to_string(), 7), ("notes.txt".to_string(), 11)]
        );
        assert_eq!(
            ready.recipients,
            ["asha@example.com", "team@example.com", "hidden@example.net"]
        );
        // A second reading of the same bytes says the same.
        let again = message::read(&ready.bytes, true);
        assert_eq!(again.headers.subject, ready.shown.subject);
        assert_eq!(
            again.headers.references,
            ["a0@example.com", "a1@example.com"]
        );
        assert_eq!(
            again.headers.message_id.as_deref(),
            Some(ready.message_id.as_str())
        );
    }

    #[test]
    fn bcc_and_this_computers_name_are_not_in_the_message() {
        let ready = build(&me(), &draft(), Vec::new()).unwrap();
        says_no_blind_copy(&ready, &["hidden@example.net", "Secret"]);
        let text = String::from_utf8(ready.bytes).unwrap();
        assert!(text.contains("@example.com>"));
        assert!(!text.contains("localhost"));
    }

    #[test]
    fn a_message_with_only_bcc_recipients_can_be_built() {
        let only = Outgoing {
            to: Vec::new(),
            cc: Vec::new(),
            ..draft()
        };
        let ready = build(&me(), &only, Vec::new()).unwrap();
        assert_eq!(ready.recipients, ["hidden@example.net"]);
        assert_eq!(ready.shown.bcc.len(), 1);
    }

    #[test]
    fn a_line_break_cannot_add_a_header() {
        let mut bad = draft();
        bad.subject = "Hi\r\nBcc: spy@example.net\r\n\r\nother body".into();
        bad.in_reply_to = Some("x>\r\nBcc: <spy@example.net".into());
        let ready = build(&me(), &bad, Vec::new()).unwrap();
        assert_eq!(ready.shown.subject, "Hi Bcc: spy@example.net other body");
        let text = String::from_utf8(ready.bytes.clone()).unwrap();
        assert!(!text
            .lines()
            .any(|l| l.to_ascii_lowercase().starts_with("bcc")));
        assert!(!text.contains("In-Reply-To"));
        assert!(!ready.recipients.iter().any(|r| r.contains("spy")));

        let mut bad = draft();
        bad.to[0].name = "Asha\r\nBcc: spy@example.net".into();
        let ready = build(&me(), &bad, Vec::new()).unwrap();
        let text = String::from_utf8(ready.bytes).unwrap();
        assert!(!text
            .lines()
            .any(|l| l.to_ascii_lowercase().starts_with("bcc")));

        let mut bad = draft();
        bad.to[0].address = "asha@example.com>\r\nBcc: <spy@example.net".into();
        assert!(build(&me(), &bad, Vec::new()).is_err());
    }

    #[test]
    fn text_nobody_can_see_is_taken_out_before_it_is_shown() {
        let mut d = draft();
        d.text = "Pay \u{202E}0001\u{202C} now\u{E0041}".into();
        assert_eq!(
            build(&me(), &d, Vec::new()).unwrap().shown.text,
            "Pay 0001 now"
        );
    }

    #[test]
    fn long_lines_and_difficult_text_survive() {
        for text in [
            "x".repeat(5_000),
            "é".repeat(3_000),
            "= =3D =20\n.\n..\nFrom here".into(),
            "tab\tinside".into(),
            "tab\tinside\n\n\n\n   four lines on".into(),
            String::new(),
        ] {
            let d = Outgoing {
                text: text.clone(),
                ..draft()
            };
            assert_eq!(build(&me(), &d, Vec::new()).unwrap().shown.text, text);
        }
    }

    #[test]
    fn limits_hold() {
        let nobody = Outgoing {
            to: Vec::new(),
            cc: Vec::new(),
            bcc: Vec::new(),
            ..draft()
        };
        assert!(build(&me(), &nobody, Vec::new()).is_err());
        let many = Outgoing {
            to: vec![me(); MAX_RECIPIENTS + 1],
            ..draft()
        };
        assert!(build(&me(), &many, Vec::new()).is_err());
        let big = File {
            name: "a".into(),
            content: vec![0; MAX_FILE_BYTES + 1],
        };
        assert!(build(&me(), &draft(), vec![big]).is_err());
        let long = Outgoing {
            text: "x".repeat(MAX_TEXT + 1),
            ..draft()
        };
        assert!(build(&me(), &long, Vec::new()).is_err());
    }

    #[test]
    fn a_path_in_an_attachment_name_is_dropped() {
        assert_eq!(file_name("..\\..\\C:\\secret\\a.pdf"), "a.pdf");
        assert_eq!(file_name("/etc/passwd"), "passwd");
        assert_eq!(file_name("  "), "attachment");
    }

    #[test]
    fn a_draft_keeps_its_blind_copies_and_a_sent_message_never_says_them() {
        let from = parse_recipient("ravi@example.com").unwrap();
        let draft = Outgoing {
            to: vec![parse_recipient("asha@example.com").unwrap()],
            bcc: vec![
                parse_recipient("meera@example.com").unwrap(),
                parse_recipient("Dev <dev@example.com>").unwrap(),
            ],
            text: "x".into(),
            ..Outgoing::default()
        };
        let ready = build(&from, &draft, Vec::new()).unwrap();
        let sent = String::from_utf8(ready.bytes.clone()).unwrap();
        says_no_blind_copy(&ready, &["meera", "dev"]);
        let kept = String::from_utf8(ready.for_drafts()).unwrap();
        assert_eq!(
            kept,
            format!("Bcc: meera@example.com,\r\n dev@example.com\r\n{sent}")
        );
    }
}
