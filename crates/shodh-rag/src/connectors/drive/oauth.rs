//! Signing in to Google with the person's own browser
//! (<https://developers.google.com/identity/protocols/oauth2/native-app>).
//!
//! 1. [`OAuth::begin`] opens a port on this computer, on 127.0.0.1 only, and makes the
//!    address of Google's sign-in page: a random `state`, and the hash of a random secret
//!    (PKCE, S256) that never leaves this process until step 3.
//! 2. The browser comes back to the port. Only a request with that `state` counts;
//!    anything else gets an error page and the wait goes on, until it is answered, stopped
//!    or [`PATIENCE`] is over. Then the port is closed.
//! 3. [`OAuth::finish`] trades the code and the secret for the tokens.
//!
//! Google's device flow does not allow this scope, which is why there is a port at all.

use std::fmt;
use std::time::Duration;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use chrono::{DateTime, Utc};
use rand::RngCore;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use url::Url;

use super::token::{Access, Refresh};

/// See and download the person's Drive files; change nothing.
pub const SCOPE: &str = "https://www.googleapis.com/auth/drive.readonly";
/// How long the browser may take.
pub const PATIENCE: Duration = Duration::from_secs(5 * 60);
/// Where a person sees and takes back what apps may read.
pub const CONNECTIONS_URL: &str = "https://myaccount.google.com/connections";

const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// The most of a browser's request that is read, and how long it may take to send it.
const MAX_REQUEST: usize = 16 * 1024;
const REQUEST_PATIENCE: Duration = Duration::from_secs(10);
/// An access token is renewed this long before it ends.
const MARGIN: i64 = 60;

/// Shodh's registration with Google. The secret of a desktop app is no secret to Google
/// either, but it is not shown.
#[derive(Clone, PartialEq, Eq)]
pub struct Client {
    id: String,
    secret: String,
}

impl Client {
    /// `None` when the build was not given one.
    pub fn new(id: Option<&str>, secret: Option<&str>) -> Option<Self> {
        let given = |value: Option<&str>| {
            let value = value?.trim();
            (!value.is_empty()).then(|| value.to_string())
        };
        Some(Self {
            id: given(id)?,
            secret: given(secret)?,
        })
    }
}

impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Client([REDACTED])")
    }
}

/// Google's addresses. Tests put a server of their own there.
#[derive(Debug, Clone)]
pub struct Google {
    pub sign_in: Url,
    pub token: Url,
    pub revoke: Url,
    /// Ends in `/`.
    pub api: Url,
}

impl Google {
    pub fn real() -> Result<Self, String> {
        let at = |address: &str| Url::parse(address).map_err(|e| e.to_string());
        Ok(Self {
            sign_in: at("https://accounts.google.com/o/oauth2/v2/auth")?,
            token: at("https://oauth2.googleapis.com/token")?,
            revoke: at("https://oauth2.googleapis.com/revoke")?,
            api: at("https://www.googleapis.com/drive/v3/")?,
        })
    }
}

/// Why a sign-in did not finish, or could not be renewed. Never holds a code or a token.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum OAuthError {
    #[error("Sign-in was cancelled.")]
    Cancelled,
    #[error("Sign-in was cancelled on Google's page.")]
    Denied,
    #[error("Sign-in took too long. Try again.")]
    TimedOut,
    #[error("Google Drive was not ticked on Google's page. Try again and allow it.")]
    NotAllowed,
    #[error("Google needs you to sign in again.")]
    Refused,
    #[error("Google did not accept this copy of Shodh ({0}).")]
    App(String),
    #[error("Google could not be reached: {0}")]
    Offline(String),
    #[error("Google's answer could not be read.")]
    Unreadable,
    #[error("Shodh could not wait for the browser: {0}")]
    Port(String),
}

/// What Google granted.
#[derive(Debug, Clone)]
pub struct Granted {
    pub refresh: Refresh,
    pub access: Access,
    pub until: DateTime<Utc>,
}

/// An access token from a refresh token.
#[derive(Debug, Clone)]
pub struct Renewed {
    pub access: Access,
    pub until: DateTime<Utc>,
    /// Google usually sends none, and the one there is stays good.
    pub refresh: Option<Refresh>,
}

/// A sign-in waiting for the browser. Its port is open as long as it lives.
pub struct SignIn {
    listener: TcpListener,
    address: Url,
    redirect: String,
    state: String,
    verifier: String,
}

impl SignIn {
    /// The page to open in the person's browser.
    pub fn address(&self) -> &str {
        self.address.as_str()
    }
}

impl fmt::Debug for SignIn {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SignIn")
            .field("redirect", &self.redirect)
            .finish_non_exhaustive()
    }
}

#[derive(Clone)]
pub struct OAuth {
    http: reqwest::Client,
    client: Client,
    google: Google,
}

impl fmt::Debug for OAuth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OAuth").finish_non_exhaustive()
    }
}

/// 256 random bits, as an address can hold them.
fn random() -> String {
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

/// The PKCE challenge of `verifier` (S256).
pub(super) fn challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

fn offline(error: reqwest::Error) -> OAuthError {
    OAuthError::Offline(error.without_url().to_string())
}

#[derive(Deserialize)]
struct TokenAnswer {
    access_token: String,
    expires_in: i64,
    refresh_token: Option<String>,
    scope: Option<String>,
}

impl TokenAnswer {
    fn access(&self) -> Result<(Access, DateTime<Utc>), OAuthError> {
        let access = Access::new(&self.access_token).map_err(|_| OAuthError::Unreadable)?;
        let lasts = (self.expires_in - MARGIN).clamp(0, 24 * 3600);
        Ok((access, Utc::now() + chrono::Duration::seconds(lasts)))
    }

    fn refresh(&self) -> Result<Option<Refresh>, OAuthError> {
        self.refresh_token
            .as_deref()
            .map(Refresh::new)
            .transpose()
            .map_err(|_| OAuthError::Unreadable)
    }
}

impl OAuth {
    pub fn new(client: Client, google: Google) -> Result<Self, String> {
        let http = reqwest::Client::builder()
            .timeout(REQUEST_TIMEOUT)
            .connect_timeout(CONNECT_TIMEOUT)
            // A token is posted to the address above and nowhere else.
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(concat!("Shodh/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|e| e.without_url().to_string())?;
        Ok(Self {
            http,
            client,
            google,
        })
    }

    pub(super) fn google(&self) -> &Google {
        &self.google
    }

    /// Open the port and make the page's address.
    pub async fn begin(&self) -> Result<SignIn, OAuthError> {
        let port = |e: std::io::Error| OAuthError::Port(e.to_string());
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.map_err(port)?;
        let number = listener.local_addr().map_err(port)?.port();
        let redirect = format!("http://127.0.0.1:{number}");
        let (state, verifier) = (random(), random());
        let mut address = self.google.sign_in.clone();
        address
            .query_pairs_mut()
            .append_pair("client_id", &self.client.id)
            .append_pair("redirect_uri", &redirect)
            .append_pair("response_type", "code")
            .append_pair("scope", SCOPE)
            .append_pair("state", &state)
            .append_pair("code_challenge", &challenge(&verifier))
            .append_pair("code_challenge_method", "S256")
            // A refresh token, also when the person signed in before.
            .append_pair("access_type", "offline")
            .append_pair("prompt", "consent select_account");
        Ok(SignIn {
            listener,
            address,
            redirect,
            state,
            verifier,
        })
    }

    /// Wait for the browser and take the tokens. The port is closed before Google is asked
    /// for them, and in any case when this returns or is dropped.
    pub async fn finish(
        &self,
        sign_in: SignIn,
        stop: &CancellationToken,
        patience: Duration,
    ) -> Result<Granted, OAuthError> {
        let SignIn {
            listener,
            redirect,
            state,
            verifier,
            ..
        } = sign_in;
        let code = tokio::select! {
            () = stop.cancelled() => return Err(OAuthError::Cancelled),
            () = tokio::time::sleep(patience) => return Err(OAuthError::TimedOut),
            code = wait_for_browser(listener, &state) => code?,
        };
        let form = [
            ("client_id", self.client.id.as_str()),
            ("client_secret", self.client.secret.as_str()),
            ("code", code.as_str()),
            ("code_verifier", verifier.as_str()),
            ("grant_type", "authorization_code"),
            ("redirect_uri", redirect.as_str()),
        ];
        let answer = tokio::select! {
            () = stop.cancelled() => return Err(OAuthError::Cancelled),
            answer = self.ask(&form) => answer?,
        };
        let (access, until) = answer.access()?;
        let refresh = answer.refresh()?;
        // The person can leave Drive unticked and still press Continue.
        let allowed = answer
            .scope
            .as_deref()
            .is_some_and(|scopes| scopes.split_whitespace().any(|s| s == SCOPE));
        let refused = if allowed {
            OAuthError::Unreadable
        } else {
            OAuthError::NotAllowed
        };
        match refresh {
            Some(refresh) if allowed => Ok(Granted {
                refresh,
                access,
                until,
            }),
            // Of no use to Shodh, so it is given back.
            refresh => {
                let token = refresh
                    .as_ref()
                    .map_or(access.secret(), |refresh| refresh.secret());
                if let Err(error) = self.revoke_token(token).await {
                    tracing::warn!(target: "shodh::drive", %error, "a sign-in without Drive was not given back");
                }
                Err(refused)
            }
        }
    }

    /// A new access token. [`OAuthError::Refused`] when the person has to sign in again.
    pub async fn renew(&self, refresh: &Refresh) -> Result<Renewed, OAuthError> {
        let answer = self
            .ask(&[
                ("client_id", self.client.id.as_str()),
                ("client_secret", self.client.secret.as_str()),
                ("grant_type", "refresh_token"),
                ("refresh_token", refresh.secret()),
            ])
            .await?;
        let (access, until) = answer.access()?;
        Ok(Renewed {
            access,
            until,
            refresh: answer.refresh()?,
        })
    }

    /// Give the sign-in back: Google forgets it. One it does not know any more is gone too.
    pub async fn revoke(&self, refresh: &Refresh) -> Result<(), OAuthError> {
        self.revoke_token(refresh.secret()).await
    }

    async fn revoke_token(&self, token: &str) -> Result<(), OAuthError> {
        let answer = self
            .http
            .post(self.google.revoke.clone())
            .form(&[("token", token)])
            .send()
            .await
            .map_err(offline)?;
        match answer.status().as_u16() {
            200 => Ok(()),
            // `invalid_token`: expired or taken back already.
            400 => match error_word(answer).await.as_deref() {
                Some("invalid_token") => Ok(()),
                word => Err(OAuthError::App(word.unwrap_or("HTTP 400").to_string())),
            },
            status => Err(OAuthError::Offline(format!("HTTP {status}"))),
        }
    }

    async fn ask(&self, form: &[(&str, &str)]) -> Result<TokenAnswer, OAuthError> {
        let answer = self
            .http
            .post(self.google.token.clone())
            .form(form)
            .send()
            .await
            .map_err(offline)?;
        let status = answer.status().as_u16();
        if status == 200 {
            // Not the parser's own words: they can quote what they could not read.
            return answer.json().await.map_err(|_| OAuthError::Unreadable);
        }
        match error_word(answer).await.as_deref() {
            Some("invalid_grant") => Err(OAuthError::Refused),
            Some(word) if status < 500 && status != 429 => Err(OAuthError::App(word.to_string())),
            _ => Err(OAuthError::Offline(format!("HTTP {status}"))),
        }
    }
}

/// The `error` of an answer of Google's, when it is one of the plain words it uses.
async fn error_word(answer: reqwest::Response) -> Option<String> {
    let value: serde_json::Value = answer.json().await.ok()?;
    let word = value.get("error")?.as_str()?;
    let plain = word.len() <= 64 && word.bytes().all(|b| b.is_ascii_lowercase() || b == b'_');
    plain.then(|| word.to_string())
}

/// The code the browser brings, from the first request that knows `state`.
async fn wait_for_browser(listener: TcpListener, state: &str) -> Result<String, OAuthError> {
    let (tell, mut told) = mpsc::channel(1);
    let mut visits = tokio::task::JoinSet::new();
    loop {
        tokio::select! {
            visit = listener.accept() => match visit {
                // Each on its own: a browser opens connections it never uses.
                Ok((stream, _)) => {
                    let (tell, state) = (tell.clone(), state.to_string());
                    visits.spawn(async move {
                        if let Some(outcome) = receive(stream, &state).await {
                            // A second answer to the same sign-in is of no interest.
                            let _ = tell.try_send(outcome);
                        }
                    });
                }
                Err(e) => return Err(OAuthError::Port(e.to_string())),
            },
            Some(outcome) = told.recv() => return outcome,
            Some(_) = visits.join_next() => {}
        }
    }
}

/// One visit to the port. `Some` when it settles the sign-in, after the browser has been
/// told what to show.
async fn receive(mut stream: TcpStream, state: &str) -> Option<Result<String, OAuthError>> {
    let request = tokio::time::timeout(REQUEST_PATIENCE, read_head(&mut stream))
        .await
        .ok()??;
    let outcome = settle(&request, state);
    let (status, words) = match &outcome {
        Some(Ok(_)) => ("200 OK", "You can close this window and go back to Shodh."),
        Some(Err(_)) => (
            "200 OK",
            "Google Drive was not connected. You can close this window.",
        ),
        None => ("400 Bad Request", "This page is not for you."),
    };
    let page = format!(
        "<!doctype html><html lang=\"en\"><meta charset=\"utf-8\"><title>Shodh</title>\
         <body style=\"font:16px system-ui;margin:20vh auto;max-width:28rem;text-align:center\">\
         <p>{words}</p></body></html>"
    );
    let answer = format!(
        "HTTP/1.1 {status}\r\ncontent-type: text/html; charset=utf-8\r\ncontent-length: {}\r\n\
         cache-control: no-store\r\nreferrer-policy: no-referrer\r\n\
         content-security-policy: default-src 'none'; style-src 'unsafe-inline'\r\n\
         x-content-type-options: nosniff\r\nconnection: close\r\n\r\n{page}",
        page.len()
    );
    let send = async {
        stream.write_all(answer.as_bytes()).await?;
        stream.shutdown().await
    };
    // The browser may be gone; what it brought counts all the same.
    let _ = tokio::time::timeout(REQUEST_PATIENCE, send).await;
    outcome
}

/// The first line and headers of a request, or `None` when they are not that.
async fn read_head(stream: &mut TcpStream) -> Option<String> {
    let mut head = Vec::new();
    let mut buffer = [0; 1024];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
        let read = stream.read(&mut buffer).await.ok()?;
        if read == 0 || head.len() + read > MAX_REQUEST {
            return None;
        }
        head.extend_from_slice(&buffer[..read]);
    }
    String::from_utf8(head).ok()
}

/// What a request to the port says about the sign-in with `state`: nothing, unless it
/// carries that very `state`, once.
fn settle(request: &str, state: &str) -> Option<Result<String, OAuthError>> {
    let mut line = request.lines().next()?.split(' ');
    let (method, target) = (line.next()?, line.next()?);
    let query = target.strip_prefix("/?")?;
    if method != "GET" {
        return None;
    }
    let (mut states, mut codes, mut errors) = (Vec::new(), Vec::new(), Vec::new());
    for (name, value) in url::form_urlencoded::parse(query.as_bytes()) {
        match &*name {
            "state" => states.push(value.into_owned()),
            "code" => codes.push(value.into_owned()),
            "error" => errors.push(value.into_owned()),
            _ => {}
        }
    }
    if states.len() != 1 || states[0] != state {
        return None;
    }
    match (codes.as_slice(), errors.as_slice()) {
        ([code], []) if !code.is_empty() => Some(Ok(code.clone())),
        ([], [error]) if error == "access_denied" => Some(Err(OAuthError::Denied)),
        ([], [error]) => {
            let word: String = error
                .chars()
                .filter(|c| c.is_ascii_lowercase() || *c == '_')
                .take(64)
                .collect();
            Some(Err(OAuthError::App(word)))
        }
        _ => None,
    }
}
