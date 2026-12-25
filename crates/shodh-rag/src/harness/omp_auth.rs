//! Signing in to subscriptions (Claude Pro/Max, ChatGPT Plus/Pro, Google
//! Antigravity) through the agent runtime's own login, in Shodh's isolated
//! accounts directory ([`OmpLayout::accounts_dir`]).
//!
//! omp 18.4.10 commands used (verified against the binary's `--help` and
//! source; `login` itself is never run by the tests):
//! - `omp auth-broker login <provider>`: the provider's OAuth flow (each is an
//!   `oauth-code` login). It prints the page to open, waits for the browser to
//!   finish (a callback on this computer) and saves the account in the local
//!   credential store. It never opens a browser itself, so the app opens the
//!   (checked) page. While it waits it also reads stdin for the code or the
//!   whole redirect address ([`PASTE_PROMPT`]), for a browser that cannot reach
//!   the callback; whichever comes first wins.
//! - `omp token <provider> --list`: the signed-in accounts, one
//!   `N. identity` line each; exit 1 when there are none.
//! - `omp token <provider>`: exit 0 when a usable token exists (refreshing
//!   an expired one). It prints the token, so its stdout is discarded.
//! - `omp auth-broker logout <provider>`: removes the stored account.
//!
//! Every command runs with [`child_env`]'s cleared, isolated environment.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde::Serialize;
use tokio::process::Command;

use super::error::HarnessError;
use super::model::OmpModel;
use super::sidecar::{child_env, OmpLayout};
use crate::llm::SubscriptionService;

/// omp's callback wait is 300 s; the app gives up a little later.
pub const LOGIN_TIMEOUT: Duration = Duration::from_secs(330);

/// Status commands answer from the local store (a refresh may contact the provider).
pub const STATUS_TIMEOUT: Duration = Duration::from_secs(30);

/// The provider id for a subscription, from a fixed list (never user text).
pub fn omp_id(service: SubscriptionService) -> &'static str {
    service.omp_provider()
}

pub fn login_args(service: SubscriptionService) -> Vec<String> {
    vec!["auth-broker".into(), "login".into(), omp_id(service).into()]
}

pub fn logout_args(service: SubscriptionService) -> Vec<String> {
    vec![
        "auth-broker".into(),
        "logout".into(),
        omp_id(service).into(),
    ]
}

pub fn accounts_args(service: SubscriptionService) -> Vec<String> {
    vec!["token".into(), omp_id(service).into(), "--list".into()]
}

pub fn token_check_args(service: SubscriptionService) -> Vec<String> {
    vec!["token".into(), omp_id(service).into()]
}

/// omp's question for the code (or the whole redirect address) while it waits for
/// the browser's callback (`oauth-terminal.ts`, `runTerminalOAuthLogin`). No newline
/// follows it while it waits; anything printed next lands on the same line.
pub const PASTE_PROMPT: &str = "Paste the authorization code (or full redirect URL):";

/// Whether the login's output so far (`text`: a line, or the unfinished last one)
/// asks for a pasted code: the app then offers a field for it ([`LoginStep::PasteCode`]).
pub fn asks_for_paste(text: &str) -> bool {
    text.contains(PASTE_PROMPT)
}

/// Longest code or redirect address accepted from the paste field.
pub const MAX_PASTE_CHARS: usize = 4096;

/// The line to write to the login's stdin for `pasted` (the code, or the whole
/// address the browser was sent back to): trimmed, one line of printable text.
/// `None` for anything else. omp checks the code and its state itself; the text
/// is never logged.
pub fn paste_line(pasted: &str) -> Option<String> {
    let text = pasted.trim();
    let ok = !text.is_empty()
        && text.chars().count() <= MAX_PASTE_CHARS
        && !text.chars().any(char::is_control);
    ok.then(|| format!("{text}\n"))
}

/// Splits a child's output into lines, keeping the unfinished last line
/// (a prompt waiting for input) visible.
#[derive(Debug, Default)]
pub struct LineSplitter {
    pending: String,
}

impl LineSplitter {
    /// Add output; returns the lines it completed.
    pub fn push(&mut self, chunk: &str) -> Vec<String> {
        self.pending.push_str(chunk);
        let mut lines = Vec::new();
        while let Some(at) = self.pending.find('\n') {
            let line: String = self.pending.drain(..=at).collect();
            lines.push(line.trim_end_matches(['\r', '\n']).to_string());
        }
        // A runaway line without a newline is cut, not buffered forever.
        if self.pending.len() > 64 * 1024 {
            lines.push(std::mem::take(&mut self.pending));
        }
        lines
    }

    /// Output after the last newline.
    pub fn pending(&self) -> &str {
        &self.pending
    }

    /// The unfinished last line, at the end of the output.
    pub fn finish(&mut self) -> Option<String> {
        let rest = std::mem::take(&mut self.pending);
        (!rest.trim().is_empty()).then_some(rest)
    }
}

/// Hosts a sign-in page may be on. The app opens only pages on these hosts.
fn allowed_hosts(service: SubscriptionService) -> &'static [&'static str] {
    match service {
        SubscriptionService::Claude => &["claude.ai", "console.anthropic.com"],
        SubscriptionService::ChatGpt => &["auth.openai.com"],
        SubscriptionService::Antigravity => &["accounts.google.com"],
    }
}

/// Whether `url` is an https page of the subscription's provider.
pub fn is_sign_in_page(service: SubscriptionService, url: &str) -> bool {
    let Ok(parsed) = url::Url::parse(url) else {
        return false;
    };
    parsed.scheme() == "https"
        && parsed.username().is_empty()
        && parsed.password().is_none()
        && parsed.port().is_none()
        && parsed
            .host_str()
            .is_some_and(|h| allowed_hosts(service).contains(&h))
}

/// Whether a subscription can be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SignInState {
    Connected,
    /// Signed in, but the token is no longer usable (sign in again).
    Expired,
    SignedOut,
}

/// The accounts in `omp token <p> --list` output (`N. identity` lines).
pub fn parse_accounts(success: bool, stdout: &str) -> Vec<String> {
    if !success {
        return Vec::new();
    }
    stdout
        .lines()
        .filter_map(|line| {
            let line = line.trim();
            let (number, rest) = line.split_once(". ")?;
            if number.is_empty() || !number.chars().all(|c| c.is_ascii_digit()) {
                return None;
            }
            let identity = rest.trim();
            (!identity.is_empty()).then(|| identity.chars().take(200).collect())
        })
        .collect()
}

pub fn classify(accounts: &[String], token_ok: bool) -> SignInState {
    match (accounts.is_empty(), token_ok) {
        (true, _) => SignInState::SignedOut,
        (false, true) => SignInState::Connected,
        (false, false) => SignInState::Expired,
    }
}

/// One step of a running sign-in, from the login's output.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LoginStep {
    /// The provider's page to open.
    OpenPage { url: String },
    /// The login also accepts the code (or the whole redirect address) pasted
    /// here, for a browser that cannot reach this computer's callback.
    PasteCode,
    /// A progress message from the runtime.
    Progress { message: String },
    /// The account was saved.
    Saved,
}

/// Reads a sign-in's stdout line by line.
#[derive(Debug, Default)]
pub struct LoginParser {
    expect_url: bool,
}

const OPEN_URL: &str = "Open this URL in your browser:";
const SAVED: &str = "Credentials saved to";

impl LoginParser {
    pub fn feed(&mut self, raw: &str) -> Option<LoginStep> {
        // The paste prompt can precede other output on the same line (no newline).
        let mut line = raw.trim();
        if let Some(rest) = line.strip_prefix(PASTE_PROMPT) {
            line = rest.trim();
        }
        if line.is_empty() {
            return None;
        }
        if self.expect_url {
            self.expect_url = false;
            if line.starts_with("https://") {
                return Some(LoginStep::OpenPage {
                    url: line.to_string(),
                });
            }
        }
        if line.starts_with(OPEN_URL) {
            self.expect_url = true;
            return None;
        }
        if line.starts_with(SAVED) {
            return Some(LoginStep::Saved);
        }
        if line.starts_with("Local shortcut") || line.starts_with("http") {
            return None;
        }
        Some(LoginStep::Progress {
            message: line.chars().take(300).collect(),
        })
    }
}

/// Longest failure message shown: room for a reason and Google's verification
/// address on one line.
pub const MAX_FAILURE_CHARS: usize = 600;

/// What a failed command printed: the error's name (`OAuthError`), when it printed
/// one, and its message.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Failure {
    name: Option<String>,
    message: String,
}

/// The error name of a `Name: message` header line (`OAuthError: …`, `Error: …`,
/// `error: …`, also after a `[label] ` prefix), and the message after it.
fn error_header(line: &str) -> Option<(&str, &str)> {
    let line = match line.strip_prefix('[') {
        Some(rest) => rest.split_once("] ")?.1,
        None => line,
    };
    let (name, message) = line.split_once(": ")?;
    let is_error_name = name == "error"
        || (name.ends_with("Error")
            && name.starts_with(|c: char| c.is_ascii_uppercase())
            && name.chars().all(|c| c.is_ascii_alphanumeric()));
    (is_error_name && !message.trim().is_empty()).then_some((name, message.trim()))
}

/// Reads a failed command's stderr: the last error header (see [`error_header`])
/// with the unindented lines that continue its message (omp's Google eligibility
/// error puts the verification address on its own line; the error's fields and
/// stack follow indented), else the last meaningful line. ANSI codes are removed.
fn read_failure(stderr: &str) -> Failure {
    let clean = strip_ansi(stderr);
    let lines: Vec<&str> = clean.lines().collect();
    let header = lines
        .iter()
        .enumerate()
        .rev()
        .find_map(|(at, line)| error_header(line).map(|(name, message)| (at, name, message)));
    let (name, message) = match header {
        Some((at, name, first)) => {
            let mut message = first.to_string();
            for line in &lines[at + 1..] {
                let continues = !line.trim().is_empty()
                    && !line.starts_with(char::is_whitespace)
                    && !line.starts_with("at ")
                    && !line.starts_with('[')
                    && error_header(line).is_none();
                if !continues {
                    break;
                }
                message.push(' ');
                message.push_str(line.trim());
            }
            (Some(name.to_string()), message)
        }
        None => {
            let line = lines
                .iter()
                .map(|l| l.trim())
                .rev()
                .find(|l| !l.is_empty() && !l.starts_with("at "))
                .unwrap_or("The sign-in did not finish.");
            (None, line.to_string())
        }
    };
    let message = message
        .strip_prefix("Login failed: ")
        .unwrap_or(&message)
        .chars()
        .take(MAX_FAILURE_CHARS)
        .collect();
    Failure { name, message }
}

/// The message of a failed command's stderr, without ANSI codes, the error's
/// name and its stack, for the UI.
pub fn failure_message(stderr: &str) -> String {
    read_failure(stderr).message
}

/// Hosts of the pages a failed sign-in may point to (Google's account
/// verification for an Antigravity account that is not eligible yet).
const FAILURE_LINK_HOSTS: [&str; 2] = ["accounts.google.com", "support.google.com"];

/// The page a failed sign-in's message points to, when it is an https page of
/// [`FAILURE_LINK_HOSTS`] (Google's verification address for an account that
/// must be verified first): the app shows it as a button. Never another host.
pub fn failure_link(message: &str) -> Option<String> {
    message
        .split_whitespace()
        .map(|word| word.trim_end_matches(['.', ',', ';', ')', '"', '\'']))
        .filter(|word| word.starts_with("https://"))
        .find_map(|word| {
            let parsed = url::Url::parse(word).ok()?;
            let ok = parsed.scheme() == "https"
                && parsed.username().is_empty()
                && parsed.password().is_none()
                && parsed.port().is_none()
                && parsed
                    .host_str()
                    .is_some_and(|h| FAILURE_LINK_HOSTS.contains(&h));
            ok.then(|| parsed.to_string())
        })
}

/// What the UI says when a sign-in was cancelled or ran out of time, in the
/// browser or here.
pub const SIGN_IN_CANCELLED: &str = "Sign-in was cancelled or timed out. Try again.";

/// A failed login's message for the UI. omp reports a closed or abandoned
/// browser page as an error name ("LoginCancelledError: OAuth callback
/// cancelled: TimeoutError"), which reads as [`SIGN_IN_CANCELLED`]; anything
/// else is [`failure_message`].
pub fn login_failure_message(stderr: &str) -> String {
    let Failure { name, message } = read_failure(stderr);
    let lower = format!("{} {message}", name.unwrap_or_default()).to_ascii_lowercase();
    let cancelled = [
        "cancelled",
        "canceled",
        "timeouterror",
        "timed out",
        "aborterror",
    ]
    .iter()
    .any(|word| lower.contains(word));
    if cancelled {
        SIGN_IN_CANCELLED.to_string()
    } else {
        message
    }
}

fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for n in chars.by_ref() {
                    if n.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
            continue;
        }
        out.push(c);
    }
    out
}

/// The isolated environment for sign-in commands: the accounts directory,
/// no model, no credentials.
pub fn accounts_env(
    layout: &OmpLayout,
    parent: impl Fn(&str) -> Option<String>,
) -> Vec<(String, super::model::EnvValue)> {
    let accounts = OmpModel {
        model_arg: String::new(),
        provider_label: "none",
        is_local: false,
        env: Vec::new(),
        warning: None,
        uses_accounts: true,
        config_digest: None,
    };
    child_env(layout, &accounts, parent)
}

/// A command against the accounts directory, ready to spawn.
pub fn command(
    binary: &Path,
    layout: &OmpLayout,
    args: &[String],
) -> Result<Command, HarnessError> {
    std::fs::create_dir_all(&layout.accounts_dir)?;
    std::fs::create_dir_all(&layout.home)?;
    std::fs::create_dir_all(&layout.temp)?;
    let mut command = Command::new(binary);
    command
        .args(args)
        .env_clear()
        .current_dir(&layout.temp)
        .kill_on_drop(true);
    for (name, value) in accounts_env(layout, crate::appimage::system_var) {
        command.env(name, value.as_str());
    }
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    Ok(command)
}

/// The subscription's state, from omp's own `token` command.
pub async fn status(
    binary: &Path,
    layout: &OmpLayout,
    service: SubscriptionService,
) -> Result<(SignInState, Vec<String>), HarnessError> {
    let mut list = command(binary, layout, &accounts_args(service))?;
    list.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let output = tokio::time::timeout(STATUS_TIMEOUT, list.output())
        .await
        .map_err(|_| HarnessError::Spawn("omp token --list did not answer in time".into()))?
        .map_err(|e| HarnessError::Spawn(e.to_string()))?;
    let accounts = parse_accounts(
        output.status.success(),
        &String::from_utf8_lossy(&output.stdout),
    );
    if accounts.is_empty() {
        return Ok((SignInState::SignedOut, accounts));
    }
    // The token is printed on stdout: never read it.
    let mut check = command(binary, layout, &token_check_args(service))?;
    check
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let token_ok = match tokio::time::timeout(STATUS_TIMEOUT, check.status()).await {
        Ok(Ok(status)) => status.success(),
        Ok(Err(e)) => return Err(HarnessError::Spawn(e.to_string())),
        Err(_) => false,
    };
    Ok((classify(&accounts, token_ok), accounts))
}

/// Remove the signed-in account.
pub async fn sign_out(
    binary: &Path,
    layout: &OmpLayout,
    service: SubscriptionService,
) -> Result<(), HarnessError> {
    let mut logout = command(binary, layout, &logout_args(service))?;
    logout
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let output = tokio::time::timeout(STATUS_TIMEOUT, logout.output())
        .await
        .map_err(|_| HarnessError::Spawn("omp auth-broker logout did not answer in time".into()))?
        .map_err(|e| HarnessError::Spawn(e.to_string()))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(HarnessError::Spawn(failure_message(
            &String::from_utf8_lossy(&output.stderr),
        )))
    }
}

/// The runtime's providers of the sign-ins Shodh no longer offers (GitHub Copilot
/// and the Google Gemini CLI sign-in, removed in 0.0.12). Accounts saved for them
/// are removed once ([`forget_accounts`]); omp keeps them under these ids (neither
/// login stores its credential under another id).
pub const RETIRED_OMP_PROVIDERS: [&str; 2] = ["github-copilot", "google-gemini-cli"];

/// omp's credential database in the accounts directory (`getAgentDbPath`:
/// `<PI_CODING_AGENT_DIR>/agent.db`; sign-in commands run with the accounts
/// directory as `PI_CODING_AGENT_DIR`, [`accounts_env`]).
pub fn accounts_db(layout: &OmpLayout) -> PathBuf {
    layout.accounts_dir.join("agent.db")
}

/// How long a database another process is writing (a running session refreshing
/// a token) is waited for.
const ACCOUNTS_DB_BUSY: Duration = Duration::from_secs(10);

/// Opens the accounts database at `db` without ever creating it; `None` when there
/// is no database, or no credential table in it (nothing was ever signed in).
fn open_accounts(
    db: &Path,
    flags: rusqlite::OpenFlags,
) -> Result<Option<rusqlite::Connection>, rusqlite::Error> {
    if !db.is_file() {
        return Ok(None);
    }
    let conn = rusqlite::Connection::open_with_flags(db, flags)?;
    conn.busy_timeout(ACCOUNTS_DB_BUSY)?;
    let has_table: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'auth_credentials')",
        [],
        |row| row.get(0),
    )?;
    Ok(has_table.then_some(conn))
}

/// The providers of `providers` that omp's accounts database at `db` holds an
/// account of: signed in, or signed out but still stored.
pub fn providers_with_accounts<'p>(
    db: &Path,
    providers: &[&'p str],
) -> Result<Vec<&'p str>, rusqlite::Error> {
    let flags =
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let Some(conn) = open_accounts(db, flags)? else {
        return Ok(Vec::new());
    };
    let mut stored = Vec::new();
    for provider in providers {
        let found: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM auth_credentials WHERE provider = ?1)",
            [provider],
            |row| row.get(0),
        )?;
        if found {
            stored.push(*provider);
        }
    }
    Ok(stored)
}

/// Deletes every stored account of `providers` from omp's accounts database at
/// `db`, its tokens included, and returns how many were deleted.
///
/// omp's own `auth-broker logout` is not enough: it only marks the rows disabled
/// (omp 18.4.10 `sqlite-credential-store.ts:463`, `UPDATE auth_credentials SET
/// disabled_cause = …`) and keeps the access and refresh tokens in their `data`
/// column (`:738`). So the rows are deleted, signed-out ones too, with
/// `secure_delete` on so the freed pages are overwritten, and the write-ahead log
/// is checkpointed and truncated so no copy stays in it. Only the database given
/// is touched (Shodh's own accounts directory, never the person's own omp or pi
/// folders). A missing database or table means nothing is stored; the database is
/// never created.
pub fn forget_accounts(db: &Path, providers: &[&str]) -> Result<usize, rusqlite::Error> {
    let flags =
        rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let Some(conn) = open_accounts(db, flags)? else {
        return Ok(0);
    };
    // Both pragmas answer with a row, so they are read, not executed.
    conn.query_row("PRAGMA secure_delete = ON", [], |_| Ok(()))?;
    let mut deleted = 0;
    for provider in providers {
        deleted += conn.execute(
            "DELETE FROM auth_credentials WHERE provider = ?1",
            [provider],
        )?;
    }
    if deleted > 0 {
        conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
    }
    Ok(deleted)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_name_one_provider_from_the_fixed_list() {
        assert_eq!(
            login_args(SubscriptionService::Claude),
            ["auth-broker", "login", "anthropic"]
        );
        assert_eq!(
            login_args(SubscriptionService::ChatGpt),
            ["auth-broker", "login", "openai-codex"]
        );
        assert_eq!(
            login_args(SubscriptionService::Antigravity),
            ["auth-broker", "login", "google-antigravity"]
        );
        assert_eq!(
            logout_args(SubscriptionService::Antigravity),
            ["auth-broker", "logout", "google-antigravity"]
        );
        assert_eq!(
            accounts_args(SubscriptionService::Antigravity),
            ["token", "google-antigravity", "--list"]
        );
        assert_eq!(
            token_check_args(SubscriptionService::Claude),
            ["token", "anthropic"]
        );
        for service in SubscriptionService::ALL {
            // A provider id is always given: without one omp opens an interactive picker.
            assert_eq!(login_args(service).len(), 3);
            assert!(!login_args(service)[2].starts_with('-'));
            // A removed sign-in is never offered again.
            assert!(!RETIRED_OMP_PROVIDERS.contains(&omp_id(service)));
        }
    }

    #[test]
    fn the_paste_prompt_is_seen_and_a_pasted_code_is_one_line() {
        // omp 18.4.10 `runTerminalOAuthLogin`: the prompt waits without a newline.
        assert!(asks_for_paste(
            "Paste the authorization code (or full redirect URL): "
        ));
        assert!(asks_for_paste(
            "Paste the authorization code (or full redirect URL): Exchanging authorization code for tokens..."
        ));
        assert!(!asks_for_paste("Waiting for browser authentication..."));

        let redirect = "http://127.0.0.1:51121/oauth-callback?state=abc&code=4/0Ab-x";
        assert_eq!(
            paste_line(&format!("  {redirect}\n")),
            Some(format!("{redirect}\n"))
        );
        assert_eq!(paste_line("4/0Ab-x"), Some("4/0Ab-x\n".to_string()));
        assert_eq!(paste_line(""), None);
        assert_eq!(paste_line("   "), None);
        assert_eq!(paste_line("one\ntwo"), None, "one line only");
        assert_eq!(paste_line("tab\tinside"), None);
        assert!(paste_line(&"x".repeat(MAX_PASTE_CHARS)).is_some());
        assert_eq!(paste_line(&"x".repeat(MAX_PASTE_CHARS + 1)), None);
    }

    #[test]
    fn status_is_parsed_from_omps_own_output() {
        // `omp token anthropic --list` with no account (captured from omp 18.4.10):
        // stderr "No OAuth accounts found for provider "anthropic"." and exit 1.
        assert!(parse_accounts(false, "").is_empty());
        assert_eq!(
            classify(&parse_accounts(false, ""), false),
            SignInState::SignedOut
        );
        // The source's format: `${position + 1}. ${identity}`.
        let listed = "1. ada@example.com (Example Org)\n2. credential #7\n";
        let accounts = parse_accounts(true, listed);
        assert_eq!(accounts, ["ada@example.com (Example Org)", "credential #7"]);
        assert_eq!(classify(&accounts, true), SignInState::Connected);
        assert_eq!(classify(&accounts, false), SignInState::Expired);
        assert!(parse_accounts(true, "Warning: something\n").is_empty());
        assert!(parse_accounts(true, "x. y\n").is_empty());
    }

    #[test]
    fn login_output_becomes_steps() {
        let mut p = LoginParser::default();
        // oauth-code providers (Claude, ChatGPT, Antigravity).
        assert_eq!(p.feed(""), None);
        assert_eq!(p.feed("Open this URL in your browser:"), None);
        assert_eq!(
            p.feed("https://claude.ai/oauth/authorize?code=true&client_id=x&state=abc"),
            Some(LoginStep::OpenPage {
                url: "https://claude.ai/oauth/authorize?code=true&client_id=x&state=abc".into()
            })
        );
        assert_eq!(
            p.feed("Local shortcut (this machine only): http://localhost:54545/launch"),
            None
        );
        assert_eq!(
            p.feed("Waiting for browser authentication..."),
            Some(LoginStep::Progress {
                message: "Waiting for browser authentication...".into()
            })
        );
        assert_eq!(
            p.feed("Paste the authorization code (or full redirect URL): Exchanging authorization code for tokens..."),
            Some(LoginStep::Progress {
                message: "Exchanging authorization code for tokens...".into()
            })
        );
        assert_eq!(
            p.feed("Credentials saved to C:\\data\\omp\\accounts\\agent.db"),
            Some(LoginStep::Saved)
        );

        // Antigravity's flow (google-antigravity.ts): the page, then the project hook's
        // progress after the token exchange.
        let mut a = LoginParser::default();
        assert_eq!(a.feed("Open this URL in your browser:"), None);
        let page = "https://accounts.google.com/o/oauth2/v2/auth?client_id=x&response_type=code&redirect_uri=http%3A%2F%2F127.0.0.1%3A51121%2Foauth-callback&state=s";
        assert_eq!(a.feed(page), Some(LoginStep::OpenPage { url: page.into() }));
        assert_eq!(
            a.feed("Complete the sign-in in your browser."),
            Some(LoginStep::Progress {
                message: "Complete the sign-in in your browser.".into()
            })
        );
        assert_eq!(
            a.feed("Paste the authorization code (or full redirect URL): Checking Cloud Code Assist account status..."),
            Some(LoginStep::Progress {
                message: "Checking Cloud Code Assist account status...".into()
            })
        );
        assert_eq!(
            a.feed("Preferred port 51121 unavailable, using port 50123"),
            Some(LoginStep::Progress {
                message: "Preferred port 51121 unavailable, using port 50123".into()
            })
        );
    }

    #[test]
    fn output_is_split_into_lines_and_a_waiting_prompt() {
        let mut split = LineSplitter::default();
        assert!(split.push("Open this URL").is_empty());
        assert_eq!(split.pending(), "Open this URL");
        assert_eq!(
            split.push(
                " in your browser:\r\nhttps://accounts.google.com/o/oauth2/v2/auth\nPaste the"
            ),
            [
                "Open this URL in your browser:",
                "https://accounts.google.com/o/oauth2/v2/auth"
            ]
        );
        assert_eq!(split.pending(), "Paste the");
        assert_eq!(split.finish().as_deref(), Some("Paste the"));
        assert_eq!(split.finish(), None);
        let mut long = LineSplitter::default();
        assert_eq!(long.push(&"x".repeat(70 * 1024)).len(), 1);
        assert_eq!(long.pending(), "");
    }

    #[test]
    fn only_the_providers_https_pages_are_opened() {
        use SubscriptionService::*;
        assert!(is_sign_in_page(
            Claude,
            "https://claude.ai/oauth/authorize?x=1"
        ));
        assert!(is_sign_in_page(
            ChatGpt,
            "https://auth.openai.com/oauth/authorize?x=1"
        ));
        assert!(is_sign_in_page(
            Antigravity,
            "https://accounts.google.com/o/oauth2/v2/auth?x"
        ));
        assert!(!is_sign_in_page(Claude, "http://claude.ai/oauth/authorize"));
        assert!(!is_sign_in_page(
            Claude,
            "https://claude.ai.evil.example/oauth"
        ));
        assert!(!is_sign_in_page(
            Claude,
            "https://auth.openai.com/oauth/authorize"
        ));
        assert!(!is_sign_in_page(
            Antigravity,
            "https://user@accounts.google.com/o/oauth2/v2/auth"
        ));
        assert!(!is_sign_in_page(
            Antigravity,
            "https://accounts.google.com:8443/o/oauth2/v2/auth"
        ));
        assert!(!is_sign_in_page(
            Antigravity,
            "https://accounts.google.com.evil.example/o/oauth2"
        ));
        assert!(!is_sign_in_page(
            Antigravity,
            "file:///C:/Windows/system32/calc.exe"
        ));
        assert!(!is_sign_in_page(Antigravity, "not a url"));
    }

    #[test]
    fn failures_are_short_and_plain() {
        assert_eq!(
            failure_message(
                "\u{1b}[31mLogin failed: OAuth callback port 1455 is in use.\u{1b}[39m\n"
            ),
            "OAuth callback port 1455 is in use."
        );
        assert_eq!(failure_message(""), "The sign-in did not finish.");
        assert_eq!(
            failure_message(&"x".repeat(1000)).chars().count(),
            MAX_FAILURE_CHARS
        );
        // An error header: its message, without the name, the fields or the stack.
        assert_eq!(
            failure_message(
                "ConfigurationError: OAuth callback port 51121 is in use.\n kind: \"config\",\n      at start (callback-server.ts:380)\n"
            ),
            "OAuth callback port 51121 is in use."
        );
    }

    #[test]
    fn googles_eligibility_failure_keeps_its_reason_and_address() {
        // google-antigravity.ts `assertFreeTierEligible`: `${reasonMessage}\n${validationUrl}`,
        // thrown as an OAuthError (its fields and stack follow, indented).
        let url = "https://accounts.google.com/signin/continue?sarp=1&scc=1&plt=AKgnsbt";
        let stderr = format!(
            "\u{1b}[31mOAuthError\u{1b}[39m: Your current account is not eligible for Antigravity.\n{url}\n kind: \"provisioning\",\n provider: \"google-antigravity\",\n\n      at assertFreeTierEligible (google-antigravity.ts:125)\n"
        );
        let message = login_failure_message(&stderr);
        assert_eq!(
            message,
            format!("Your current account is not eligible for Antigravity. {url}")
        );
        assert_eq!(failure_link(&message).as_deref(), Some(url));

        // google-validation.ts `formatGoogleValidationRequiredMessage`: one line.
        let verify = "Account verification required. Visit https://accounts.google.com/v/verify?x=1 to continue, then sign in again.";
        let message =
            login_failure_message(&format!("OAuthError: {verify}\n    at hook (x.ts:1)\n"));
        assert_eq!(message, verify);
        assert_eq!(
            failure_link(&message).as_deref(),
            Some("https://accounts.google.com/v/verify?x=1")
        );

        // A link only to Google's account pages, over https.
        assert_eq!(
            failure_link("See https://evil.example/accounts.google.com now"),
            None
        );
        assert_eq!(failure_link("See http://accounts.google.com/x"), None);
        assert_eq!(
            failure_link("See https://accounts.google.com.evil.example/x"),
            None
        );
        assert_eq!(failure_link("OAuth callback port 51121 is in use."), None);
    }

    #[test]
    fn a_cancelled_or_timed_out_login_reads_in_plain_words() {
        for stderr in [
            "\u{1b}[31mLoginCancelledError: OAuth callback cancelled: TimeoutError\u{1b}[39m\n    at login (auth.js:10)\n",
            "Login failed: OAuth callback cancelled\n",
            "Error: TimeoutError: The operation timed out.\n",
            "AbortError: The user aborted a request.\n",
        ] {
            assert_eq!(login_failure_message(stderr), SIGN_IN_CANCELLED, "{stderr}");
        }
        // Other failures keep their own short message.
        assert_eq!(
            login_failure_message("Login failed: OAuth callback port 1455 is in use.\n"),
            "OAuth callback port 1455 is in use."
        );
        assert_eq!(login_failure_message(""), "The sign-in did not finish.");
    }

    #[test]
    fn sign_in_commands_use_the_accounts_directory_and_no_keys() {
        let layout = OmpLayout::new(Path::new("/data"));
        let env = accounts_env(&layout, |name| match name {
            "ANTHROPIC_API_KEY" => Some("sk-ant-leak".into()),
            "PATH" => Some("/usr/bin".into()),
            _ => None,
        });
        let get = |k: &str| {
            env.iter()
                .find(|(n, _)| n == k)
                .map(|(_, v)| v.as_str().to_string())
        };
        assert_eq!(
            get("PI_CODING_AGENT_DIR"),
            Some(layout.accounts_dir.display().to_string())
        );
        assert_eq!(get("ANTHROPIC_API_KEY"), None);
        assert_eq!(get("PATH").as_deref(), Some("/usr/bin"));
        assert_eq!(accounts_db(&layout), layout.accounts_dir.join("agent.db"));
    }

    /// omp 18.4.10's credential table (`sqlite-credential-store.ts:738`), with rows
    /// as a sign-in and a sign-out leave them.
    fn omp_accounts_db(dir: &Path) -> PathBuf {
        let db = dir.join("agent.db");
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             CREATE TABLE auth_credentials (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 provider TEXT NOT NULL,
                 credential_type TEXT NOT NULL,
                 data TEXT NOT NULL,
                 disabled_cause TEXT DEFAULT NULL,
                 identity_key TEXT DEFAULT NULL,
                 created_at INTEGER NOT NULL DEFAULT 0,
                 updated_at INTEGER NOT NULL DEFAULT 0
             );
             INSERT INTO auth_credentials (provider, credential_type, data)
                 VALUES ('github-copilot', 'oauth', '{\"refresh\":\"gho-refresh\"}');
             INSERT INTO auth_credentials (provider, credential_type, data, disabled_cause)
                 VALUES ('google-gemini-cli', 'oauth', '{\"refresh\":\"1//gemini\"}', 'logged out by user');
             INSERT INTO auth_credentials (provider, credential_type, data)
                 VALUES ('anthropic', 'oauth', '{\"refresh\":\"sk-ant-ort\"}');",
        )
        .unwrap();
        db
    }

    fn providers_in(db: &Path) -> Vec<String> {
        let conn = rusqlite::Connection::open(db).unwrap();
        let mut stmt = conn
            .prepare("SELECT provider FROM auth_credentials ORDER BY id")
            .unwrap();
        let rows = stmt.query_map([], |r| r.get(0)).unwrap();
        rows.map(Result::unwrap).collect()
    }

    #[test]
    fn retired_accounts_are_deleted_with_their_tokens_and_others_stay() {
        let dir = tempfile::tempdir().unwrap();
        let db = omp_accounts_db(dir.path());
        assert_eq!(
            providers_with_accounts(&db, &RETIRED_OMP_PROVIDERS).unwrap(),
            RETIRED_OMP_PROVIDERS
        );
        assert!(providers_with_accounts(&db, &["openai-codex"])
            .unwrap()
            .is_empty());

        // The signed-out Gemini row (a tombstone omp's logout leaves) goes too.
        assert_eq!(forget_accounts(&db, &RETIRED_OMP_PROVIDERS).unwrap(), 2);
        assert_eq!(providers_in(&db), ["anthropic"]);
        assert!(providers_with_accounts(&db, &RETIRED_OMP_PROVIDERS)
            .unwrap()
            .is_empty());
        let stored = std::fs::read(&db).unwrap();
        let text = String::from_utf8_lossy(&stored);
        assert!(
            !text.contains("gho-refresh"),
            "no copy of the token stays in the file"
        );
        assert!(!text.contains("1//gemini"));

        // Again: nothing to do.
        assert_eq!(forget_accounts(&db, &RETIRED_OMP_PROVIDERS).unwrap(), 0);
        assert_eq!(providers_in(&db), ["anthropic"]);
    }

    #[test]
    fn no_database_or_table_means_nothing_is_stored_and_nothing_is_created() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("agent.db");
        assert!(providers_with_accounts(&missing, &RETIRED_OMP_PROVIDERS)
            .unwrap()
            .is_empty());
        assert_eq!(
            forget_accounts(&missing, &RETIRED_OMP_PROVIDERS).unwrap(),
            0
        );
        assert!(!missing.exists(), "the database is never created");

        let empty = dir.path().join("empty.db");
        rusqlite::Connection::open(&empty)
            .unwrap()
            .execute_batch("CREATE TABLE settings (key TEXT);")
            .unwrap();
        assert!(providers_with_accounts(&empty, &RETIRED_OMP_PROVIDERS)
            .unwrap()
            .is_empty());
        assert_eq!(forget_accounts(&empty, &RETIRED_OMP_PROVIDERS).unwrap(), 0);
    }
}
