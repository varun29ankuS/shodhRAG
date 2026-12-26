//! The email connector in the app: finding a mailbox's servers, connecting it, the page's
//! commands, and what the assistant's email tools use (see `shodh_rag::connectors::email`
//! for the tools and `shodh_mail` for the mail itself).
//!
//! - **Password** in the OS credential store (`email-password:<address>`) and in the mail
//!   client that uses it; never logged, never sent back to the window. It is kept only after
//!   both servers accepted it.
//! - **Settings** (`connectors.email` in `app_settings.json`, user-only): the address, the
//!   name mail is sent under and the servers.
//! - **The mailbox** is not copied: nothing read is kept, but for the ids, dates and addresses
//!   of [`crate::notices`]' mail notices. Drafts written in Shodh are in
//!   `email_drafts.json`.
//! - **Local-only mode**: no connection is made and an open one is closed; the sign-in and
//!   the drafts stay for when it is switched off.
//! - **Connections** are opened by the first use and closed after a minute without any.
//! - **Looks by itself** (`watch`, off until the user turns it on here): hourly for mail that
//!   waits for an answer and before a meeting for mail about it, read-only and in Rust
//!   ([`crate::notices`]). A refused sign-in stops them until the user acts.
//! - **Activity**: the email entries of the audit log, which hold no message text.
//!
//! **Known limit (Windows):** commands Shodh runs are not sandboxed on Windows yet, so a
//! command the user approves in Code mode runs as the user and could read this password from
//! the credential store, as with the GitHub sign-in ([`super::github`]).

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use shodh_rag::audit::{AuditEventType, AuditQuery, AuditRecord, AuditRow};
use shodh_rag::connectors::email::drafts::{Draft, DraftStore};
use shodh_rag::connectors::email::shodh_mail::address::{check_address, domain_of, Person};
use shodh_rag::connectors::email::shodh_mail::client::MailClient;
use shodh_rag::connectors::email::shodh_mail::discover::{discover, Discovery};
use shodh_rag::connectors::email::shodh_mail::settings::{
    known_domain, looks_like_app_password, Credential, Known, Provider, Server, Settings,
    Unsupported,
};
use shodh_rag::connectors::email::shodh_mail::{text, MailError};
use shodh_rag::connectors::email::{Account, EmailHost, LibraryFile, SavePlan};
use shodh_rag::connectors::telegram::CancellationToken;
use shodh_rag::harness::tools::{ToolContext, ToolError};
use tauri::{AppHandle, Emitter, Manager, State};

use super::slack::audit_change;
use crate::agent_tools::email_files::EmailFiles;
use crate::app_settings::{broadcast, AppSettings, SettingsStore};
use crate::audit_commands::AuditState;

/// Emitted with the [`EmailStatus`] whenever it changes.
pub const EMAIL_STATUS_EVENT: &str = "connectors-email-status";

/// Credential-store user of the password (never a provider id).
const PASSWORD_USER: &str = "email-password";
const DRAFTS_FILE: &str = "email_drafts.json";
/// The longest a sign-in is waited for: both servers, each with its own shorter limits.
const CONNECT_LIMIT: Duration = Duration::from_secs(90);

const LOCAL_ONLY: &str = "Local-only mode is on, so Shodh does not connect to the mailbox. The user can turn it off in Settings → Privacy.";
const NOT_CONNECTED: &str =
    "No mailbox is connected. Ask the user to connect one under Connectors → Gmail or Other email.";

/// Where Google explains turning on 2-Step Verification, which its app passwords need.
const GOOGLE_TWO_STEP: &str = "https://myaccount.google.com/signinoptions/twosv";

// ── Settings ────────────────────────────────────────────────────────

/// The connected mailbox. No password.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EmailAccount {
    #[serde(flatten)]
    pub settings: Settings,
    /// The name mail is sent under; may be empty.
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub provider: Option<Provider>,
    /// Which tile connected it.
    #[serde(default)]
    pub gmail: bool,
    pub connected_at: DateTime<Utc>,
    /// Shodh looks in the mailbox by itself for mail that waits for an answer
    /// ([`crate::notices`]). Off until the user turns it on.
    #[serde(default)]
    pub watch: bool,
    /// The sign-in was refused during such a look: there is none until the user acts.
    #[serde(default)]
    pub watch_stopped: bool,
}

/// The email connector's settings. User-only.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct EmailPrefs {
    pub account: Option<EmailAccount>,
}

fn password_user(address: &str) -> String {
    format!("{PASSWORD_USER}:{}", address.to_ascii_lowercase())
}

/// Runs a credential-store call off the async runtime.
async fn vault<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| e.to_string())?
}

// ── Running state ───────────────────────────────────────────────────

/// Managed state of the email connector.
pub struct EmailState {
    data_dir: PathBuf,
    drafts: DraftStore,
    /// The client of the saved mailbox, made on first use. It connects when it is used.
    client: Mutex<Option<Arc<MailClient>>>,
    /// The last problem with the saved mailbox, until something works again.
    problem: Mutex<Option<MailError>>,
    /// Stops the sign-in the setup waits for.
    connecting: Mutex<Option<CancellationToken>>,
    /// One change at a time (connect, disconnect).
    op: tokio::sync::Mutex<()>,
}

impl EmailState {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            data_dir: data_dir.to_path_buf(),
            drafts: DraftStore::new(
                data_dir.join(DRAFTS_FILE),
                crate::durable_file::write_atomic,
            ),
            client: Mutex::new(None),
            problem: Mutex::new(None),
            connecting: Mutex::new(None),
            op: tokio::sync::Mutex::new(()),
        }
    }

    async fn settings(&self) -> Result<AppSettings, String> {
        let store = SettingsStore::in_dir(&self.data_dir);
        tokio::task::spawn_blocking(move || store.load())
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| e.to_string())
    }

    fn problem(&self) -> Option<MailError> {
        self.problem
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Whether it changed.
    fn set_problem(&self, problem: Option<MailError>) -> bool {
        let mut current = self.problem.lock().unwrap_or_else(|e| e.into_inner());
        let changed = *current != problem;
        *current = problem;
        changed
    }

    /// Lets the client go and closes its connection.
    fn drop_client(&self) {
        let client = self.client.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(client) = client {
            tauri::async_runtime::spawn(async move { client.disconnect().await });
        }
    }

    fn stop_connecting(&self) {
        let stop = self
            .connecting
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(stop) = stop {
            stop.cancel();
        }
    }

    /// Keeps `client` for the calls to come, unless the mailbox may not be used any more:
    /// Local-only mode or a disconnect may have come while it was made. The settings are read
    /// after it is in place, so that a change made later finds it there and lets it go
    /// ([`settings_changed`]).
    async fn keep(&self, client: Arc<MailClient>) -> Result<AppSettings, String> {
        let settings_of = client.settings().clone();
        let before = self
            .client
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .replace(client);
        if let Some(before) = before {
            tauri::async_runtime::spawn(async move { before.disconnect().await });
        }
        let settings = self.settings().await;
        let refused = match &settings {
            Err(e) => Some(e.clone()),
            Ok(s) if s.policy.local_only => Some(LOCAL_ONLY.to_string()),
            Ok(s) => {
                let account = s.connectors.email.account.as_ref();
                (account.map(|a| &a.settings) != Some(&settings_of))
                    .then(|| NOT_CONNECTED.to_string())
            }
        };
        match refused {
            None => settings,
            Some(why) => {
                self.drop_client();
                Err(why)
            }
        }
    }

    /// The client of `account`, with its password from the credential store.
    async fn client(&self, account: &EmailAccount) -> Result<Arc<MailClient>, String> {
        let current = || {
            self.client
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
                .filter(|c| *c.settings() == account.settings)
        };
        if let Some(client) = current() {
            return Ok(client);
        }
        let user = password_user(&account.settings.address);
        let password = vault(move || crate::api_key_store::load_secret(&user))
            .await?
            .ok_or_else(|| {
                "The email password is no longer saved on this computer. Ask the user to enter it again under Connectors.".to_string()
            })?;
        if let Some(client) = current() {
            return Ok(client);
        }
        let client = Arc::new(MailClient::new(
            account.settings.clone(),
            Credential::Password(password),
        ));
        self.keep(client.clone()).await?;
        Ok(client)
    }
}

async fn save(state: &EmailState, account: Option<EmailAccount>) -> Result<AppSettings, String> {
    let store = SettingsStore::in_dir(&state.data_dir);
    tokio::task::spawn_blocking(move || {
        store.update(|s| {
            s.connectors.email.account = account;
            Ok(())
        })
    })
    .await
    .map_err(|e| e.to_string())?
    .map(|(settings, ())| settings)
    .map_err(|e| e.to_string())
}

// ── Status ──────────────────────────────────────────────────────────

/// What the page shows. Never the password.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EmailStatus {
    /// `not_connected`, `connected`, `problem`, `local_only`.
    pub state: &'static str,
    pub address: Option<String>,
    pub name: Option<String>,
    /// The provider's name, when it is a known one.
    pub provider: Option<&'static str>,
    pub gmail: bool,
    pub imap: Option<Server>,
    pub smtp: Option<Server>,
    pub user: Option<String>,
    pub connected_at: Option<String>,
    /// The last problem ([`MailError::code`]).
    pub problem: Option<&'static str>,
    pub app_password_page: Option<&'static str>,
    pub two_step_page: Option<&'static str>,
    pub drafts: usize,
    /// Shodh looks for waiting mail, and whether a refused sign-in stopped that.
    pub watch: bool,
    pub watch_stopped: bool,
}

/// The page's state word.
fn state_word(local_only: bool, connected: bool, problem: bool) -> &'static str {
    match (local_only, connected, problem) {
        (true, _, _) => "local_only",
        (false, false, _) => "not_connected",
        (false, true, true) => "problem",
        (false, true, false) => "connected",
    }
}

fn status_of(settings: &AppSettings, state: &EmailState) -> EmailStatus {
    let account = settings.connectors.email.account.as_ref();
    let problem = state.problem().filter(|_| account.is_some());
    let provider = account.and_then(|a| a.provider);
    EmailStatus {
        state: state_word(
            settings.policy.local_only,
            account.is_some(),
            problem.is_some(),
        ),
        address: account.map(|a| a.settings.address.clone()),
        name: account.map(|a| a.name.clone()),
        provider: provider.map(Provider::name),
        gmail: account.is_some_and(|a| a.gmail),
        imap: account.map(|a| a.settings.imap.clone()),
        smtp: account.map(|a| a.settings.smtp.clone()),
        user: account.map(|a| a.settings.user.clone()),
        connected_at: account.map(|a| a.connected_at.to_rfc3339_opts(SecondsFormat::Secs, true)),
        problem: problem.as_ref().map(MailError::code),
        app_password_page: provider.and_then(Provider::app_password_page),
        two_step_page: (provider == Some(Provider::Google)).then_some(GOOGLE_TWO_STEP),
        drafts: state.drafts.list().map(|d| d.len()).unwrap_or_default(),
        watch: account.is_some_and(|a| a.watch),
        watch_stopped: account.is_some_and(|a| a.watch && a.watch_stopped),
    }
}

async fn status(app: &AppHandle) -> Result<EmailStatus, String> {
    let state = app.state::<EmailState>();
    let settings = state.settings().await?;
    Ok(status_of(&settings, &state))
}

/// Tells the page the status changed.
pub fn emit_status(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        match status(&app).await {
            Ok(status) => {
                if let Err(e) = app.emit(EMAIL_STATUS_EVENT, status) {
                    tracing::warn!(target: "shodh::email", error = %e, "email status not emitted");
                }
            }
            Err(e) => {
                tracing::warn!(target: "shodh::email", error = %e, "email status unavailable")
            }
        }
    });
}

/// Local-only mode switched on stops a sign-in and closes the connection.
pub fn settings_changed(app: &AppHandle, settings: &AppSettings) {
    let Some(state) = app.try_state::<EmailState>() else {
        return;
    };
    if settings.policy.local_only {
        state.stop_connecting();
        state.drop_client();
    }
    emit_status(app);
}

/// When the app exits. A message being handed over is not waited for: its draft stays, and
/// has said that it may have been sent since before the first byte left.
pub fn shutdown(app: &AppHandle) {
    if let Some(state) = app.try_state::<EmailState>() {
        state.stop_connecting();
        state.drop_client();
    }
}

/// Whether a mailbox is connected and may be used now: what decides if a new chat gets the
/// email tools.
pub fn usable(settings: &AppSettings) -> bool {
    settings.connectors.email.account.is_some() && !settings.policy.local_only
}

// ── Setup ───────────────────────────────────────────────────────────

/// Why the setup did not go on: `code` picks the words and the one action the page shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EmailProblem {
    pub code: String,
    pub message: String,
}

impl EmailProblem {
    fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }
}

impl From<MailError> for EmailProblem {
    fn from(error: MailError) -> Self {
        Self::new(error.code(), error.to_string())
    }
}

impl From<String> for EmailProblem {
    fn from(message: String) -> Self {
        Self::new("failed", message)
    }
}

/// What the setup found for an address, before any password is asked for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "kind"
)]
pub enum EmailLookup {
    /// The servers the password will go to, for the person to see first.
    Found {
        provider: Option<Provider>,
        provider_name: Option<&'static str>,
        imap: Server,
        smtp: Server,
        user: String,
        app_password_page: Option<&'static str>,
        two_step_page: Option<&'static str>,
    },
    Unsupported {
        provider: Unsupported,
    },
    Unknown {
        user: String,
    },
}

fn lookup_of(address: &str, found: Discovery) -> EmailLookup {
    match found {
        Discovery::Found {
            provider,
            imap,
            smtp,
            short_user,
        } => EmailLookup::Found {
            provider,
            provider_name: provider.map(Provider::name),
            imap,
            smtp,
            user: match address.split_once('@') {
                Some((user, _)) if short_user => user.to_string(),
                _ => address.to_string(),
            },
            app_password_page: provider.and_then(Provider::app_password_page),
            two_step_page: (provider == Some(Provider::Google)).then_some(GOOGLE_TWO_STEP),
        },
        Discovery::Unsupported { provider } => EmailLookup::Unsupported { provider },
        Discovery::Unknown => EmailLookup::Unknown {
            user: address.to_string(),
        },
    }
}

/// What is known of `address` without asking anyone: the built-in list, and the Gmail tile's
/// own servers for an own domain (Google Workspace).
fn known_of(address: &str, gmail: bool) -> Result<(String, Option<Discovery>), MailError> {
    check_address(address)?;
    let domain =
        domain_of(address).ok_or_else(|| MailError::Invalid("Enter an email address.".into()))?;
    let known = known_domain(&domain)
        .or_else(|| gmail.then(|| known_domain("gmail.com")).flatten())
        .map(Discovery::from);
    Ok((domain, known))
}

/// Finds the servers of an address: only its domain is used, and only the domain itself (or
/// nobody, for a known provider) is asked. User-only.
#[tauri::command]
pub async fn email_lookup(
    address: String,
    gmail: bool,
    state: State<'_, EmailState>,
) -> Result<EmailLookup, EmailProblem> {
    let address = address.trim().to_string();
    let (domain, known) = known_of(&address, gmail)?;
    let found = match known {
        Some(known) => known,
        None => {
            if state.settings().await?.policy.local_only {
                return Err(EmailProblem::new("local_only", LOCAL_ONLY));
            }
            discover(&domain).await
        }
    };
    Ok(lookup_of(&address, found))
}

/// What the setup sends to connect a mailbox.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EmailConnect {
    address: String,
    #[serde(default)]
    name: String,
    user: String,
    imap: Server,
    smtp: Server,
    #[serde(default)]
    provider: Option<Provider>,
    #[serde(default)]
    gmail: bool,
    password: String,
}

impl EmailConnect {
    /// The account and its password, checked before anything goes to a server.
    fn checked(self) -> Result<(EmailAccount, Credential), EmailProblem> {
        let settings = Settings {
            address: self.address.trim().to_string(),
            user: self.user.trim().to_string(),
            imap: self.imap,
            smtp: self.smtp,
        };
        settings.check()?;
        if let Some(Known::Unsupported(_)) =
            domain_of(&settings.address).and_then(|d| known_domain(&d))
        {
            return Err(EmailProblem::new(
                "unsupported",
                "This provider cannot be connected yet.",
            ));
        }
        // Google takes nothing but app passwords here, and they have one shape: the account's
        // own password is not even sent.
        if self.provider == Some(Provider::Google) && !looks_like_app_password(&self.password) {
            return Err(MailError::AppPasswordNeeded.into());
        }
        let credential = Credential::password(&self.password, self.provider)?;
        Ok((
            EmailAccount {
                settings,
                name: text::one_line(&self.name, 80),
                provider: self.provider,
                gmail: self.gmail,
                connected_at: Utc::now(),
                watch: false,
                watch_stopped: false,
            },
            credential,
        ))
    }
}

/// Signs in to both servers with what the person entered and keeps the mailbox when both
/// accept it. User-only: the password goes to the servers shown and the credential store.
#[tauri::command]
pub async fn email_connect(
    account: EmailConnect,
    app: AppHandle,
    state: State<'_, EmailState>,
    audit: State<'_, AuditState>,
) -> Result<EmailStatus, EmailProblem> {
    let (account, credential) = account.checked()?;
    connect(&app, &state, &audit, account, credential).await
}

/// Signs the saved mailbox in again with a new password. User-only.
#[tauri::command]
pub async fn email_new_password(
    password: String,
    app: AppHandle,
    state: State<'_, EmailState>,
    audit: State<'_, AuditState>,
) -> Result<EmailStatus, EmailProblem> {
    let saved = state
        .settings()
        .await?
        .connectors
        .email
        .account
        .ok_or_else(|| EmailProblem::new("not_connected", "No mailbox is connected."))?;
    let (account, credential) = EmailConnect {
        address: saved.settings.address,
        name: saved.name,
        user: saved.settings.user,
        imap: saved.settings.imap,
        smtp: saved.settings.smtp,
        provider: saved.provider,
        gmail: saved.gmail,
        password,
    }
    .checked()?;
    connect(&app, &state, &audit, account, credential).await
}

async fn connect(
    app: &AppHandle,
    state: &EmailState,
    audit: &AuditState,
    mut account: EmailAccount,
    credential: Credential,
) -> Result<EmailStatus, EmailProblem> {
    let _op = state.op.lock().await;
    let client = Arc::new(MailClient::new(
        account.settings.clone(),
        credential.clone(),
    ));
    let signed_in = sign_in(state, client.check()).await;
    if let Err(problem) = signed_in {
        client.disconnect().await;
        audit_change(
            audit,
            "email_connect_failed",
            json!({ "error": problem.code }),
        );
        return Err(problem);
    }

    let address = account.settings.address.clone();
    let Credential::Password(password) = credential;
    let user = password_user(&address);
    vault(move || crate::api_key_store::store_secret(&user, &password)).await?;
    let previous = state.settings().await?.connectors.email.account;
    // The user's yes to the looks was for this mailbox, not for another one.
    account.watch = previous
        .as_ref()
        .is_some_and(|a| a.watch && a.settings.address.eq_ignore_ascii_case(&address));
    let previous = previous.map(|a| a.settings.address);
    let saved = save(state, Some(account)).await?;
    if let Some(old) = previous.filter(|old| !old.eq_ignore_ascii_case(&address)) {
        let user = password_user(&old);
        if let Err(e) = vault(move || crate::api_key_store::remove_secret(&user)).await {
            tracing::warn!(target: "shodh::email", error = %e, "the earlier mailbox's password could not be deleted");
        }
    }
    state.set_problem(None);
    // Local-only mode switched on by now: the mailbox is connected, and off with the rest.
    let settings = match state.keep(client).await {
        Ok(settings) => settings,
        Err(_) => state.settings().await.unwrap_or(saved),
    };
    audit_change(audit, "email_connect", json!({ "address": address }));
    broadcast(app, &settings);
    Ok(status_of(&settings, state))
}

fn local_only(settings: &AppSettings) -> Result<(), EmailProblem> {
    if settings.policy.local_only {
        return Err(EmailProblem::new("local_only", LOCAL_ONLY));
    }
    Ok(())
}

/// Waits for `check`, the sign-in to both servers. Local-only mode is looked at once the sign-in can be stopped, so
/// that switching it on stops it, and again when the servers have answered: nothing is kept
/// then.
async fn sign_in(
    state: &EmailState,
    check: impl Future<Output = Result<(), MailError>>,
) -> Result<(), EmailProblem> {
    let stop = CancellationToken::new();
    *state.connecting.lock().unwrap_or_else(|e| e.into_inner()) = Some(stop.clone());
    let signed_in = async {
        local_only(&state.settings().await?)?;
        tokio::select! {
            _ = stop.cancelled() => return Err(EmailProblem::new("cancelled", "Stopped.")),
            done = tokio::time::timeout(CONNECT_LIMIT, check) => {
                done.unwrap_or(Err(MailError::Timeout))?;
            }
        }
        local_only(&state.settings().await?)
    }
    .await;
    state
        .connecting
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    signed_in
}

/// Stops the sign-in the setup waits for.
#[tauri::command]
pub async fn email_connect_cancel(state: State<'_, EmailState>) -> Result<(), String> {
    state.stop_connecting();
    Ok(())
}

/// Forgets the mailbox: its password is deleted from this computer. The drafts go too when
/// the person says so. User-only.
#[tauri::command]
pub async fn email_disconnect(
    delete_drafts: bool,
    app: AppHandle,
    state: State<'_, EmailState>,
    audit: State<'_, AuditState>,
) -> Result<EmailStatus, String> {
    state.stop_connecting();
    let _op = state.op.lock().await;
    // First: refused while a message is being sent, and then nothing has changed.
    if delete_drafts {
        state.drafts.clear().map_err(|e| e.to_string())?;
    }
    let settings = state.settings().await?;
    if let Some(account) = &settings.connectors.email.account {
        let user = password_user(&account.settings.address);
        vault(move || crate::api_key_store::remove_secret(&user))
            .await
            .map_err(|e| {
                format!("The password could not be deleted from this computer ({e}). Try again.")
            })?;
        audit_change(
            &audit,
            "email_disconnect",
            json!({ "address": account.settings.address }),
        );
    }
    state.drop_client();
    state.set_problem(None);
    let settings = save(&state, None).await?;
    broadcast(&app, &settings);
    Ok(status_of(&settings, &state))
}

#[tauri::command]
pub async fn email_connector_status(app: AppHandle) -> Result<EmailStatus, String> {
    status(&app).await
}

/// Signs in with the saved password once more, after a problem.
#[tauri::command]
pub async fn email_retry(app: AppHandle) -> Result<EmailStatus, String> {
    let host = AppEmail::new(app.clone());
    // Why it fails is the status's to say, with its own action.
    if let Ok(client) = host.mail_client().await {
        let result = client.check().await;
        host.outcome(result.as_ref().map(|_| ()));
        if result.is_ok() {
            set_stopped(&app, false).await?;
        }
    }
    status(&app).await
}

/// Changes the saved mailbox, when there is one, and tells the app when that changed it.
async fn change_account(
    app: &AppHandle,
    change: impl FnOnce(&mut EmailAccount) + Send + 'static,
) -> Result<AppSettings, String> {
    let state = app.state::<EmailState>();
    let store = SettingsStore::in_dir(&state.data_dir);
    let before = state.settings().await?.connectors.email;
    let (settings, ()) = tokio::task::spawn_blocking(move || {
        store.update(|s| {
            if let Some(account) = &mut s.connectors.email.account {
                change(account);
            }
            Ok(())
        })
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())?;
    if settings.connectors.email != before {
        broadcast(app, &settings);
    }
    Ok(settings)
}

async fn set_stopped(app: &AppHandle, stopped: bool) -> Result<(), String> {
    change_account(app, move |account| account.watch_stopped = stopped)
        .await
        .map(|_| ())
}

/// Lets Shodh look in the mailbox by itself for mail that waits, or not. User-only.
#[tauri::command]
pub async fn email_watch_set(on: bool, app: AppHandle) -> Result<EmailStatus, String> {
    let settings = change_account(&app, move |account| {
        account.watch = on;
        account.watch_stopped = false;
    })
    .await?;
    Ok(status_of(&settings, &app.state::<EmailState>()))
}

/// Whether Shodh may look in the mailbox by itself now.
fn may_look(settings: &AppSettings) -> bool {
    let account = settings.connectors.email.account.as_ref();
    usable(settings) && account.is_some_and(|a| a.watch && !a.watch_stopped)
}

/// The mailbox Shodh may look in by itself, to read only; `None` when the user did not turn
/// that on, in Local-only mode, and after a refused sign-in.
pub(crate) async fn watched(app: &AppHandle) -> Result<Option<Account>, String> {
    let host = AppEmail::new(app.clone());
    if !may_look(&host.state().settings().await?) {
        return Ok(None);
    }
    // Refused in a chat meanwhile: not tried again here either.
    if host
        .state()
        .problem()
        .is_some_and(|problem| problem.needs_sign_in())
    {
        set_stopped(app, true).await?;
        return Ok(None);
    }
    host.account().await.map(Some)
}

/// One look by Shodh itself is over: it is in Activity whatever came of it, and a refused
/// sign-in was the last.
pub(crate) async fn looked(app: &AppHandle, result: Result<(), MailError>) {
    let error = result.as_ref().err().map(MailError::code);
    app.state::<AuditState>().record(AuditRecord::new(
        AuditEventType::Email,
        json!({ "action": "look", "ok": result.is_ok(), "error": error }),
    ));
    AppEmail::new(app.clone()).outcome(result.as_ref().map(|_| ()));
    if result.is_err_and(|e| e.needs_sign_in()) {
        if let Err(e) = set_stopped(app, true).await {
            tracing::warn!(target: "shodh::email", error = %e, "the looks in the mailbox could not be stopped");
        }
    }
}

// ── Drafts ──────────────────────────────────────────────────────────

/// A draft as the page lists it.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DraftView {
    pub id: String,
    pub to: Vec<Person>,
    pub cc: Vec<Person>,
    pub bcc: Vec<Person>,
    pub subject: String,
    pub text: String,
    pub files: Vec<String>,
    pub updated_at: String,
    pub maybe_sent: bool,
}

impl From<Draft> for DraftView {
    fn from(draft: Draft) -> Self {
        Self {
            id: draft.id,
            to: draft.to,
            cc: draft.cc,
            bcc: draft.bcc,
            subject: draft.subject,
            text: draft.text,
            files: draft.files.into_iter().map(|f| f.name).collect(),
            updated_at: draft.updated_at.to_rfc3339_opts(SecondsFormat::Secs, true),
            maybe_sent: draft.maybe_sent,
        }
    }
}

/// The drafts kept in Shodh, newest first.
#[tauri::command]
pub async fn email_drafts(state: State<'_, EmailState>) -> Result<Vec<DraftView>, String> {
    let drafts = state.drafts.list().map_err(|e| e.to_string())?;
    Ok(drafts.into_iter().map(DraftView::from).collect())
}

/// Deletes one draft of Shodh. User-only; nothing in the mailbox changes.
#[tauri::command]
pub async fn email_delete_draft(
    id: String,
    app: AppHandle,
    state: State<'_, EmailState>,
) -> Result<(), String> {
    state.drafts.delete(&id).map_err(|e| e.to_string())?;
    emit_status(&app);
    Ok(())
}

// ── Activity ────────────────────────────────────────────────────────

/// One line of the connector's activity. The page words it from `action`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EmailActivity {
    pub at: String,
    /// `look` (by Shodh itself), `search`, `read`, `send`, `sent_copy`, `save_draft`, `save_attachment`, `declined`, `connect`,
    /// `disconnect`, `connect_failed`.
    pub action: String,
    pub ok: bool,
    /// Who a message went to.
    pub to: Vec<String>,
    /// Why it failed ([`MailError::code`]).
    pub error: Option<String>,
}

fn activity_of(rows: Vec<AuditRow>, limit: usize) -> Vec<EmailActivity> {
    rows.into_iter()
        .filter_map(|row| {
            let payload = &row.payload;
            let word = |key: &str| payload.get(key).and_then(Value::as_str);
            let ok = payload.get("ok").and_then(Value::as_bool);
            let action = match row.event_type.as_str() {
                "email" => word("action")?.to_string(),
                "tool_call" => match word("tool")? {
                    "email_search" => "search".into(),
                    "email_read" => "read".into(),
                    _ => return None,
                },
                "approval" => {
                    let ours = word("tool").is_some_and(|t| t.starts_with("email_"));
                    if !ours || word("decision") != Some("denied") {
                        return None;
                    }
                    "declined".into()
                }
                "settings_change" => word("action")?.strip_prefix("email_")?.to_string(),
                _ => return None,
            };
            let to = ["to", "cc", "bcc"]
                .iter()
                .filter_map(|key| payload.get(*key)?.as_array())
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect();
            Some(EmailActivity {
                at: row.ts.clone(),
                ok: ok.unwrap_or(action != "connect_failed"),
                action,
                to,
                error: word("error").map(str::to_string),
            })
        })
        .take(limit)
        .collect()
}

/// The connector's latest actions, from the audit log.
#[tauri::command]
pub async fn email_activity(
    app: AppHandle,
    limit: Option<usize>,
) -> Result<Vec<EmailActivity>, String> {
    let limit = limit.unwrap_or(50).clamp(1, 200);
    let Some(log) = app.state::<AuditState>().log() else {
        return Ok(Vec::new());
    };
    tokio::task::spawn_blocking(move || {
        let of = |types: Vec<AuditEventType>, text: Option<&str>| {
            log.query(&AuditQuery {
                types,
                text: text.map(str::to_string),
                limit: Some(500),
                ..AuditQuery::default()
            })
            .map_err(|e| e.to_string())
        };
        let mut rows = of(vec![AuditEventType::Email], None)?;
        rows.extend(of(
            vec![
                AuditEventType::ToolCall,
                AuditEventType::Approval,
                AuditEventType::SettingsChange,
            ],
            Some("email_"),
        )?);
        rows.sort_by_key(|row| std::cmp::Reverse(row.id));
        Ok(activity_of(rows, limit))
    })
    .await
    .map_err(|e| e.to_string())?
}

// ── The assistant's bridge ──────────────────────────────────────────

/// What the assistant's email tools use in the app.
pub struct AppEmail {
    app: AppHandle,
}

impl AppEmail {
    pub fn new(app: AppHandle) -> Self {
        Self { app }
    }

    fn state(&self) -> State<'_, EmailState> {
        self.app.state::<EmailState>()
    }

    async fn saved(&self) -> Result<EmailAccount, String> {
        let settings = self.state().settings().await?;
        if settings.policy.local_only {
            return Err(LOCAL_ONLY.into());
        }
        settings
            .connectors
            .email
            .account
            .ok_or_else(|| NOT_CONNECTED.to_string())
    }

    async fn mail_client(&self) -> Result<Arc<MailClient>, String> {
        let account = self.saved().await?;
        self.state().client(&account).await
    }

    fn files(&self) -> EmailFiles {
        let rag = self
            .app
            .state::<crate::rag_commands::RagState>()
            .rag
            .clone();
        EmailFiles {
            roots: Arc::new(crate::agent_tools::IndexedRoots { rag: rag.clone() }),
            rag,
            effects: Arc::new(crate::agent_tools::TauriEffects::new(self.app.clone())),
        }
    }
}

/// Whether a failed call says something about the mailbox (its sign-in, its servers), as
/// opposed to the one thing that was asked for.
fn about_the_mailbox(error: &MailError) -> bool {
    error.needs_sign_in()
        || matches!(
            error,
            MailError::RateLimited
                | MailError::Offline
                | MailError::NoSuchServer
                | MailError::Timeout
                | MailError::NotSecure
                | MailError::NoTls
        )
}

#[async_trait]
impl EmailHost for AppEmail {
    async fn account(&self) -> Result<Account, String> {
        let account = self.saved().await?;
        let mail = self.state().client(&account).await?;
        // A refused sign-in is not tried again by itself: repeated wrong passwords get an
        // account locked. The person's own "Try again" or a new password clears it.
        if let Some(problem) = self.state().problem().filter(MailError::needs_sign_in) {
            return Err(format!(
                "{problem} Ask the user to open Connectors and fix the email sign-in."
            ));
        }
        Ok(Account {
            mail,
            from: Person {
                name: account.name,
                address: account.settings.address,
            },
            keeps_sent_copy: account.provider.is_some_and(Provider::keeps_sent_copy),
        })
    }

    fn outcome(&self, result: Result<(), &MailError>) {
        let changed = match result {
            Ok(()) => self.state().set_problem(None),
            Err(e) if about_the_mailbox(e) => self.state().set_problem(Some(e.clone())),
            Err(_) => false,
        };
        if changed {
            emit_status(&self.app);
        }
    }

    fn drafts(&self) -> &DraftStore {
        &self.app.state::<EmailState>().inner().drafts
    }

    async fn library_file(&self, name: &str) -> Result<LibraryFile, ToolError> {
        self.files().find(name).await
    }

    async fn plan_save(
        &self,
        folder: &str,
        name: &str,
        content: &[u8],
    ) -> Result<SavePlan, ToolError> {
        self.files().plan(folder, name, content).await
    }

    async fn save(
        &self,
        ctx: &ToolContext,
        folder: &str,
        plan: &SavePlan,
        content: Vec<u8>,
    ) -> Result<String, ToolError> {
        self.files().save(ctx, folder, plan, content).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed(address: &str, provider: Option<Provider>, password: &str) -> EmailConnect {
        EmailConnect {
            address: address.into(),
            name: "Asha\r\nBcc: spy@example.net".into(),
            user: address.into(),
            imap: Server::tls("imap.example.com", 993),
            smtp: Server::tls("smtp.example.com", 465),
            provider,
            gmail: false,
            password: password.into(),
        }
    }

    #[test]
    fn the_state_word_follows_local_only_the_mailbox_and_its_problem() {
        assert_eq!(state_word(true, true, true), "local_only");
        assert_eq!(state_word(false, false, true), "not_connected");
        assert_eq!(state_word(false, true, true), "problem");
        assert_eq!(state_word(false, true, false), "connected");
    }

    #[test]
    fn what_is_typed_is_checked_before_a_server_hears_of_it() {
        let code = |c: EmailConnect| c.checked().unwrap_err().code;
        assert_eq!(
            code(typed(
                "asha@gmail.com",
                Some(Provider::Google),
                "my own password"
            )),
            "app_password_needed"
        );
        assert_eq!(code(typed("asha@hotmail.com", None, "x")), "unsupported");
        assert_eq!(code(typed("asha", None, "x")), "invalid");
        assert_eq!(code(typed("asha@example.com", None, "")), "invalid");
        let (account, credential) = typed(
            "asha@gmail.com",
            Some(Provider::Google),
            "abcd efgh ijkl mnop",
        )
        .checked()
        .unwrap();
        assert_eq!(
            credential,
            Credential::Password("abcdefghijklmnop".into()),
            "the spaces Google shows are not part of it"
        );
        assert!(!account.name.contains(['\r', '\n']));
        assert!(!format!("{credential:?}").contains("abcd"));
    }

    #[test]
    fn known_addresses_are_told_apart_without_asking_anyone() {
        let of = |address: &str, gmail: bool| {
            let (_, known) = known_of(address, gmail).unwrap();
            known.map(|k| lookup_of(address, k))
        };
        let Some(EmailLookup::Found {
            provider_name,
            imap,
            user,
            app_password_page,
            ..
        }) = of("asha@gmail.com", false)
        else {
            panic!("Gmail is known");
        };
        assert_eq!(provider_name, Some("Gmail"));
        assert_eq!(imap.host, "imap.gmail.com");
        assert_eq!(user, "asha@gmail.com");
        assert_eq!(
            app_password_page,
            Some("https://myaccount.google.com/apppasswords")
        );
        for microsoft in ["a@outlook.com", "a@hotmail.co.uk", "a@live.in"] {
            for gmail in [false, true] {
                assert_eq!(
                    of(microsoft, gmail),
                    Some(EmailLookup::Unsupported {
                        provider: Unsupported::Microsoft
                    })
                );
            }
        }
        assert_eq!(of("asha@example.com", false), None, "asks the domain");
        assert!(matches!(
            of("asha@example.com", true),
            Some(EmailLookup::Found {
                provider: Some(Provider::Google),
                ..
            })
        ));
        assert!(known_of("asha", true).is_err());
    }

    #[test]
    fn the_saved_settings_and_the_status_hold_no_password() {
        let (account, credential) = typed("asha@example.com", None, "the-secret")
            .checked()
            .unwrap();
        let mut settings = AppSettings::default();
        settings.connectors.email.account = Some(account.clone());
        let dir = tempfile::tempdir().unwrap();
        let state = EmailState::new(dir.path());
        *state.client.lock().unwrap() =
            Some(Arc::new(MailClient::new(account.settings, credential)));
        state.set_problem(Some(MailError::WrongPassword));
        let status = status_of(&settings, &state);
        assert_eq!(
            (status.state, status.problem),
            ("problem", Some("wrong_password"))
        );
        let saved = serde_json::to_string(&settings).unwrap();
        assert!(saved.contains("imap.example.com"));
        for text in [
            saved,
            serde_json::to_string(&status).unwrap(),
            format!("{settings:?} {:?}", state.client),
        ] {
            assert!(!text.contains("the-secret"), "{text}");
        }
    }

    /// A state whose settings on disk have `account` and Local-only mode as given.
    async fn state_with(account: Option<EmailAccount>, local_only: bool) -> TestState {
        let dir = tempfile::tempdir().unwrap();
        let state = EmailState::new(dir.path());
        SettingsStore::in_dir(dir.path())
            .update(|s| {
                s.policy.local_only = local_only;
                s.connectors.email.account = account;
                Ok(())
            })
            .unwrap();
        TestState { state, _dir: dir }
    }

    struct TestState {
        state: EmailState,
        _dir: tempfile::TempDir,
    }

    #[tokio::test]
    async fn a_client_is_kept_only_while_the_mailbox_may_be_used() {
        let (account, credential) = typed("asha@example.com", None, "x").checked().unwrap();
        let client = || {
            Arc::new(MailClient::new(
                account.settings.clone(),
                credential.clone(),
            ))
        };
        let kept = |s: &EmailState| s.client.lock().unwrap().is_some();
        let test = state_with(Some(account.clone()), false).await;
        test.state.keep(client()).await.unwrap();
        assert!(kept(&test.state));
        // Switched on, or disconnected, while the client was being made.
        for (saved, local_only, why) in [
            (Some(account.clone()), true, LOCAL_ONLY),
            (None, false, NOT_CONNECTED),
        ] {
            let test = state_with(saved, local_only).await;
            assert_eq!(test.state.keep(client()).await.unwrap_err(), why);
            assert!(!kept(&test.state), "{why}");
        }
    }

    #[tokio::test]
    async fn local_only_mode_ends_a_sign_in_before_during_and_after() {
        let test = state_with(None, true).await;
        let asked = std::cell::Cell::new(false);
        let refused = sign_in(&test.state, async {
            asked.set(true);
            Ok(())
        })
        .await;
        assert_eq!(refused.unwrap_err().code, "local_only");
        assert!(!asked.get(), "a server was contacted in Local-only mode");

        // Switched on while the servers were asked: the switch stops the sign-in.
        let test = state_with(None, false).await;
        let stopped = sign_in(&test.state, async {
            test.state.stop_connecting();
            std::future::pending().await
        })
        .await;
        assert_eq!(stopped.unwrap_err().code, "cancelled");

        // Or the servers had just said yes.
        let late = sign_in(&test.state, async {
            SettingsStore::in_dir(&test.state.data_dir)
                .update(|s| {
                    s.policy.local_only = true;
                    Ok(())
                })
                .unwrap();
            Ok(())
        })
        .await;
        assert_eq!(late.unwrap_err().code, "local_only");
        assert!(test.state.connecting.lock().unwrap().is_none());
    }

    #[test]
    fn a_mailbox_is_usable_only_when_connected_and_not_local_only() {
        let mut settings = AppSettings::default();
        settings.policy.local_only = false;
        assert!(!usable(&settings));
        let (account, _) = typed("asha@example.com", None, "x").checked().unwrap();
        settings.connectors.email.account = Some(account);
        assert!(usable(&settings));
        settings.policy.local_only = true;
        assert!(!usable(&settings));
    }

    #[test]
    fn shodh_looks_by_itself_only_where_it_was_allowed_and_not_after_a_refusal() {
        let (account, _) = typed("asha@example.com", None, "x").checked().unwrap();
        assert!(!account.watch, "off until the user turns it on");
        let mut saved = serde_json::to_value(&account).unwrap();
        for key in ["watch", "watchStopped"] {
            saved.as_object_mut().unwrap().remove(key).unwrap();
        }
        let older: EmailAccount = serde_json::from_value(saved).unwrap();
        assert!(!older.watch, "a mailbox connected before");

        let may = |watch, watch_stopped, local_only| {
            let mut settings = AppSettings::default();
            settings.policy.local_only = local_only;
            settings.connectors.email.account = Some(EmailAccount {
                watch,
                watch_stopped,
                ..account.clone()
            });
            may_look(&settings)
        };
        assert!(may(true, false, false));
        assert!(!may(false, false, false));
        assert!(!may(true, true, false), "after a refused sign-in");
        assert!(!may(true, false, true), "in Local-only mode");
    }

    #[test]
    fn activity_names_what_was_done_and_to_whom() {
        let row = |id: i64, event_type: &str, payload: Value| AuditRow {
            id,
            ts: "2026-12-23T10:00:00Z".into(),
            principal: "local-owner".into(),
            conversation_id: None,
            profile_id: None,
            run_id: None,
            event_type: event_type.into(),
            payload,
            prev_hash: String::new(),
            hash: String::new(),
        };
        let rows = vec![
            row(
                6,
                "email",
                json!({"action": "send", "to": ["a@example.com"], "bcc": ["b@example.com"], "ok": false, "error": "offline"}),
            ),
            row(
                5,
                "approval",
                json!({"tool": "email_send", "decision": "denied"}),
            ),
            row(
                4,
                "approval",
                json!({"tool": "email_send", "decision": "approved"}),
            ),
            row(3, "tool_call", json!({"tool": "email_search", "ok": true})),
            row(2, "tool_call", json!({"tool": "email_draft", "ok": true})),
            row(
                1,
                "settings_change",
                json!({"action": "email_connect_failed", "error": "blocked"}),
            ),
        ];
        let said: Vec<(String, bool)> = activity_of(rows.clone(), 10)
            .into_iter()
            .map(|a| (a.action, a.ok))
            .collect();
        assert_eq!(
            said,
            [
                ("send".to_string(), false),
                ("declined".to_string(), true),
                ("search".to_string(), true),
                ("connect_failed".to_string(), false),
            ]
        );
        let first = &activity_of(rows, 1)[0];
        assert_eq!(first.to, ["a@example.com", "b@example.com"]);
        assert_eq!(first.error.as_deref(), Some("offline"));
    }
}
