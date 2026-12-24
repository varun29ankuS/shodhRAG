//! Settings → Model → Connect: the three ways to connect a model provider.
//!
//! - **Sign in with a subscription** (Claude Pro/Max, ChatGPT Plus/Pro,
//!   Google Antigravity): the agent runtime's own sign-in
//!   (`omp auth-broker login`, see `harness::omp_auth`), in Shodh's isolated
//!   accounts directory. The app opens the provider's page in the system
//!   browser and reports progress as `connect-sign-in` events; the status
//!   (connected, expired, signed out) comes from omp's `token` command. A
//!   browser that cannot reach the sign-in's callback on this computer can be
//!   finished by pasting the address it was sent to ([`connect_sign_in_paste`]).
//!   Local-only mode refuses every sign-in: each sends prompts to a cloud provider.
//! - **Paste an API key**: the provider is detected from the key's prefix
//!   (or chosen when ambiguous), the key is checked with one cheap request to
//!   that provider and saved in the OS credential store.
//! - **Run locally**: LM Studio and Ollama are detected on this computer.
//! - **Your own API**: an OpenAI-compatible endpoint, Sarvam (fixed address) or a
//!   server of the person's own, checked with one `GET {base}/models` and kept as
//!   an address and model list in the settings, its key in the OS credential store
//!   (`harness::endpoint`).
//!
//! No key, token or account identity is ever logged or audited.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Mutex;

use serde::Serialize;
use shodh_rag::audit::{payload as audit_payload, AuditEventType, AuditRecord};
use shodh_rag::harness::catalog_fetch::{fetch_ollama, verify_key, KeyCheckError};
use shodh_rag::harness::endpoint::{
    check_endpoint, check_endpoint_url, endpoint_name, models_config, Endpoint, EndpointCheck,
};
use shodh_rag::harness::lmstudio::{self, LmStudioState};
use shodh_rag::harness::local_server::{self, LocalServers};
use shodh_rag::harness::model::is_valid_model_id;
use shodh_rag::harness::model_catalog::{
    detect_key_provider, is_plausible_key, KeyDetection, ProviderId, ProviderKind,
};
use shodh_rag::harness::model_choice::{BaseUrlError, ModelPrefs};
use shodh_rag::harness::omp_auth::{self, LineSplitter, LoginParser, LoginStep, SignInState};
use shodh_rag::harness::sidecar::{resolve_binary_path, verify_binary, OmpLayout};
use shodh_rag::harness::HarnessError;
use shodh_rag::llm::{SubscriptionService, LM_STUDIO_DEFAULT_BASE_URL};
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot, Mutex as AsyncMutex};

use crate::api_key_store;
use crate::app_settings::{broadcast, SettingsError, SettingsStore};
use crate::audit_commands::AuditState;
use crate::llm_commands::LLMState;

/// Emitted while a sign-in runs ([`SignInEvent`]).
pub const SIGN_IN_EVENT: &str = "connect-sign-in";

/// One line, next to the Claude button.
pub const CLAUDE_TERMS_NOTE: &str =
    "Anthropic's terms limit this; your account may be restricted. Use an API key.";

/// One line, shown when "Sign in" is pressed for Antigravity and before its sign-in
/// opens (the person continues or cancels): the sign-in uses Antigravity's own client
/// to reach Google's internal Cloud Code API, as the Gemini CLI sign-in did.
pub const ANTIGRAVITY_TERMS_WARNING: &str =
    "Uses Antigravity's own sign-in. Google may restrict your account.";

/// The note always shown next to a subscription's button, if any.
pub fn terms_note(service: SubscriptionService) -> Option<&'static str> {
    match service {
        SubscriptionService::Claude => Some(CLAUDE_TERMS_NOTE),
        SubscriptionService::ChatGpt | SubscriptionService::Antigravity => None,
    }
}

/// The warning shown before a subscription's sign-in opens, if any: the sign-in
/// starts only once the person continues past it.
pub fn sign_in_warning(service: SubscriptionService) -> Option<&'static str> {
    match service {
        SubscriptionService::Antigravity => Some(ANTIGRAVITY_TERMS_WARNING),
        SubscriptionService::Claude | SubscriptionService::ChatGpt => None,
    }
}

/// Why Ollama models are shown but cannot be chosen.
pub const OLLAMA_NOTE: &str =
    "Ollama models don't work through the assistant yet (a known issue in its runtime).";

/// Typed failure of a connect command, for the UI.
#[derive(Debug, Clone, Serialize, thiserror::Error)]
#[serde(rename_all = "camelCase")]
#[error("{message}")]
pub struct ConnectError {
    /// `ambiguous` (choose the provider), `rejected` (the key was refused),
    /// `unreachable`, `invalid`, `runtime_missing`, `busy` or `failed`.
    pub code: &'static str,
    pub message: String,
    /// For `ambiguous`: the providers the key may belong to.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub candidates: Vec<ProviderId>,
}

impl ConnectError {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            candidates: Vec::new(),
        }
    }
}

impl From<HarnessError> for ConnectError {
    fn from(e: HarnessError) -> Self {
        match e {
            HarnessError::BinaryMissing { .. } => Self::new(
                "runtime_missing",
                "The assistant's runtime is not installed yet.",
            ),
            other => Self::new("failed", other.to_string()),
        }
    }
}

type ConnectResult<T> = Result<T, ConnectError>;

/// A subscription's last known status.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscriptionStatus {
    pub provider: ProviderId,
    pub label: &'static str,
    pub state: SignInState,
    /// The signed-in accounts (email or account id), shown on this computer only.
    pub accounts: Vec<String>,
    /// A plain note shown next to the button (Claude's terms).
    pub note: Option<&'static str>,
    /// A warning shown before the sign-in opens (Antigravity's terms): the sign-in
    /// starts only once the person continues.
    pub warning: Option<&'static str>,
}

/// A model server on this computer.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalServer {
    /// Its server answers (LM Studio: with or without a chat model loaded).
    pub running: bool,
    pub models: Vec<String>,
    /// LM Studio only: what detection found, so the UI says exactly what to do.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<LmStudioState>,
    /// LM Studio only: the address that was asked.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    /// LM Studio only: an API token is saved for it.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub has_token: bool,
}

/// Credential-store user of LM Studio's API token (its server's "Require API
/// token" option). Not a provider key: the provider key commands never touch it.
pub const LMSTUDIO_TOKEN_USER: &str = "lmstudio-api-token";

/// LM Studio's saved API token, if any.
pub async fn lmstudio_token() -> Option<String> {
    match tokio::task::spawn_blocking(|| api_key_store::load_secret(LMSTUDIO_TOKEN_USER)).await {
        Ok(Ok(token)) => token
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty()),
        Ok(Err(e)) => {
            tracing::warn!(target: "shodh::connect", "LM Studio token not read: {e}");
            None
        }
        Err(e) => {
            tracing::warn!(target: "shodh::connect", error = %e, "credential store task failed");
            None
        }
    }
}

/// Process-wide connect state: the last subscription statuses, the last
/// local-server detection and the running sign-in.
#[derive(Default)]
pub struct ConnectState {
    subscriptions: Mutex<HashMap<SubscriptionService, (SignInState, Vec<String>)>>,
    /// Subscriptions were checked at least once in this run.
    checked: Mutex<bool>,
    lmstudio: Mutex<LocalServer>,
    ollama: Mutex<LocalServer>,
    /// One status refresh at a time.
    refreshing: AsyncMutex<()>,
    /// The running sign-in.
    sign_in: AsyncMutex<Option<RunningSignIn>>,
    /// Numbers sign-ins, so a finished one never clears a newer one.
    sign_in_seq: std::sync::atomic::AtomicU64,
}

/// A sign-in in progress: its number, its cancel switch, and where a pasted code
/// goes (the login's stdin).
struct RunningSignIn {
    seq: u64,
    cancel: oneshot::Sender<()>,
    paste: mpsc::Sender<String>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl ConnectState {
    /// Subscriptions that can answer now.
    pub fn signed_in(&self) -> Vec<ProviderId> {
        let subs = lock(&self.subscriptions);
        SubscriptionService::ALL
            .into_iter()
            .filter(|s| matches!(subs.get(s), Some((SignInState::Connected, _))))
            .map(ProviderId::from_subscription)
            .collect()
    }

    pub fn subscription_statuses(&self) -> Vec<SubscriptionStatus> {
        let subs = lock(&self.subscriptions);
        SubscriptionService::ALL
            .into_iter()
            .map(|service| {
                let (state, accounts) = subs
                    .get(&service)
                    .cloned()
                    .unwrap_or((SignInState::SignedOut, Vec::new()));
                SubscriptionStatus {
                    provider: ProviderId::from_subscription(service),
                    label: service.label(),
                    state,
                    accounts,
                    note: terms_note(service),
                    warning: sign_in_warning(service),
                }
            })
            .collect()
    }

    pub fn lmstudio(&self) -> LocalServer {
        lock(&self.lmstudio).clone()
    }

    pub fn ollama(&self) -> LocalServer {
        lock(&self.ollama).clone()
    }

    fn set_status(&self, service: SubscriptionService, state: SignInState, accounts: Vec<String>) {
        lock(&self.subscriptions).insert(service, (state, accounts));
    }
}

fn data_dir(app: &AppHandle) -> ConnectResult<PathBuf> {
    crate::profile::app_data_dir(app).map_err(|e| {
        ConnectError::new("failed", format!("The app data folder is unavailable: {e}"))
    })
}

/// LM Studio's address: the Advanced override, else `LM_STUDIO_BASE_URL`,
/// else the port in LM Studio's own server settings, else the default.
pub fn lmstudio_url(app: &AppHandle) -> String {
    let saved = data_dir(app)
        .ok()
        .and_then(|dir| SettingsStore::in_dir(&dir).load().ok())
        .and_then(|s| s.models.base_url(ProviderId::LmStudio).map(str::to_string));
    lmstudio_address(
        saved,
        std::env::var(shodh_rag::harness::model::LM_STUDIO_URL_VAR).ok(),
        lmstudio::configured_port_for_user(),
    )
}

/// LM Studio's address from, in order: the Advanced override, `LM_STUDIO_BASE_URL`,
/// the port in LM Studio's own server settings, the default.
fn lmstudio_address(
    saved: Option<String>,
    env: Option<String>,
    settings_port: Option<u16>,
) -> String {
    let given = |v: Option<String>| v.map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
    given(saved)
        .or_else(|| given(env))
        .or_else(|| settings_port.map(|port| format!("http://127.0.0.1:{port}/v1")))
        .unwrap_or_else(|| LM_STUDIO_DEFAULT_BASE_URL.to_string())
}

/// Whether a local server at `address` may be asked what it runs: always outside
/// Local-only mode; in it, only at an address on this computer (an address in
/// Advanced or the environment can name another one).
fn local_probe_allowed(local_only: bool, address: &str) -> bool {
    !local_only || shodh_rag::harness::model::server_address_on_device(address)
}

/// Detect LM Studio and Ollama. In Local-only mode a server whose address is on
/// another computer is not contacted, and counts as not running.
pub async fn refresh_local(app: &AppHandle, state: &ConnectState, ollama_host: &str) {
    let lm_url = lmstudio_url(app);
    let token = lmstudio_token().await;
    // Without the data folder the settings cannot be read: Local-only counts as on.
    let local_only = data_dir(app)
        .ok()
        .is_none_or(|dir| crate::app_settings::local_only_at(&dir));
    let ask_lm = local_probe_allowed(local_only, &lm_url);
    let ask_ollama = local_probe_allowed(local_only, ollama_host);
    let (lm, ol) = tokio::join!(
        async {
            if ask_lm {
                lmstudio::detect(&lm_url, token.as_deref()).await
            } else {
                lmstudio::LmStudioDetection {
                    state: LmStudioState::NotRunning,
                    models: Vec::new(),
                    address: lm_url.clone(),
                }
            }
        },
        async {
            if ask_ollama {
                fetch_ollama(ollama_host).await.ok()
            } else {
                None
            }
        }
    );
    *lock(&state.lmstudio) = LocalServer {
        running: matches!(
            lm.state,
            LmStudioState::Running | LmStudioState::NoChatModel
        ),
        models: lm.models,
        state: Some(lm.state),
        address: Some(lm.address),
        has_token: token.is_some(),
    };
    *lock(&state.ollama) = match ol {
        Some(models) => LocalServer {
            running: true,
            models,
            ..LocalServer::default()
        },
        None => LocalServer::default(),
    };
}

/// Check every subscription with omp's `token` command. Without the
/// runtime installed, every subscription is signed out. Not in Local-only mode
/// (nor with settings that cannot be read): the check may renew a sign-in with
/// its provider, and every subscription answers from the cloud. The last known
/// state stays, and the next check after Local-only is turned off runs.
pub async fn refresh_subscriptions(app: &AppHandle, state: &ConnectState, force: bool) {
    let _one = state.refreshing.lock().await;
    if !force && *lock(&state.checked) {
        return;
    }
    let Ok(dir) = data_dir(app) else {
        return;
    };
    if crate::app_settings::local_only_at(&dir) {
        return;
    }
    let binary = resolve_binary_path(&dir);
    if !binary.is_file() {
        *lock(&state.checked) = true;
        return;
    }
    if let Err(e) = verify_binary(&binary).await {
        tracing::warn!(target: "shodh::connect", "subscription status not checked: {e}");
        return;
    }
    let layout = OmpLayout::new(&dir);
    let checks = SubscriptionService::ALL.map(|service| {
        let binary = binary.clone();
        let layout = layout.clone();
        async move { (service, omp_auth::status(&binary, &layout, service).await) }
    });
    for (service, result) in futures::future::join_all(checks).await {
        match result {
            Ok((status, accounts)) => state.set_status(service, status, accounts),
            Err(e) => {
                tracing::warn!(target: "shodh::connect", provider = service.omp_provider(), "status check failed: {e}")
            }
        }
    }
    *lock(&state.checked) = true;
}

/// A running sign-in's progress.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SignInEvent {
    pub provider: ProviderId,
    /// `step`, `connected`, `failed` or `cancelled`.
    pub phase: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub step: Option<LoginStep>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// A failed sign-in's page to open (Google's account verification), checked by
    /// [`omp_auth::failure_link`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
}

fn emit(app: &AppHandle, event: SignInEvent) {
    if let Err(e) = app.emit(SIGN_IN_EVENT, event) {
        tracing::debug!(target: "shodh::connect", "emitting sign-in progress failed: {e}");
    }
}

fn subscription_of(provider: ProviderId) -> ConnectResult<SubscriptionService> {
    provider.subscription().ok_or_else(|| {
        ConnectError::new(
            "invalid",
            format!("{} is not a subscription.", provider.label()),
        )
    })
}

/// Why a sign-in is refused in Local-only mode: every subscription answers from the cloud.
fn local_only_sign_in_refusal(provider: ProviderId) -> ConnectError {
    ConnectError::new(
        "local_only",
        format!(
            "{} sends prompts off this computer, and Local-only mode is on. Turn off \
             Local-only mode in Settings → Privacy to sign in.",
            provider.label()
        ),
    )
}

/// Start signing in to a subscription. Returns at once; progress arrives as
/// `connect-sign-in` events. One sign-in at a time; none in Local-only mode.
#[tauri::command]
pub async fn connect_sign_in(
    app: AppHandle,
    provider: ProviderId,
    state: State<'_, ConnectState>,
) -> ConnectResult<()> {
    let service = subscription_of(provider)?;
    let dir = data_dir(&app)?;
    let local_only = SettingsStore::in_dir(&dir)
        .load()
        .map_err(|e| ConnectError::new("failed", format!("Settings could not be read: {e}")))?
        .policy
        .local_only;
    if local_only {
        return Err(local_only_sign_in_refusal(provider));
    }
    let mut running = state.sign_in.lock().await;
    if running.is_some() {
        return Err(ConnectError::new(
            "busy",
            "Another sign-in is in progress. Finish or cancel it first.",
        ));
    }
    let binary = resolve_binary_path(&dir);
    verify_binary(&binary).await?;
    let layout = OmpLayout::new(&dir);
    let mut command = omp_auth::command(&binary, &layout, &omp_auth::login_args(service))?;
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command
        .spawn()
        .map_err(|e| ConnectError::new("failed", format!("The sign-in could not start: {e}")))?;
    let (cancel_tx, cancel_rx) = oneshot::channel();
    let (paste_tx, paste_rx) = mpsc::channel(1);
    let seq = state
        .sign_in_seq
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    *running = Some(RunningSignIn {
        seq,
        cancel: cancel_tx,
        paste: paste_tx,
    });
    drop(running);

    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        let outcome = drive_login(&handle, service, &mut child, cancel_rx, paste_rx).await;
        let _ = child.kill().await;
        let state = handle.state::<ConnectState>();
        {
            let mut slot = state.sign_in.lock().await;
            if slot.as_ref().is_some_and(|s| s.seq == seq) {
                *slot = None;
            }
        }
        let event = |phase, message: Option<String>| SignInEvent {
            provider,
            phase,
            step: None,
            link: message.as_deref().and_then(omp_auth::failure_link),
            message,
        };
        if matches!(outcome, LoginOutcome::Cancelled) {
            emit(&handle, event("cancelled", None));
            return;
        }
        // omp's own status decides: an account saved by a login that then
        // exited with an error still counts, and a failure is re-checked so
        // the row shows the truth.
        refresh_subscriptions(&handle, &state, true).await;
        if state.signed_in().contains(&provider) {
            record(&handle, provider, "sign_in");
            emit(&handle, event("connected", None));
            crate::connection_health::notify(&handle);
            return;
        }
        let message = match outcome {
            LoginOutcome::Failed(message) => message,
            _ => "The account was saved but cannot be used yet. Try signing in again.".into(),
        };
        emit(&handle, event("failed", Some(message)));
    });
    Ok(())
}

/// Act on a sign-in step: open the provider's page (only an https page on
/// its own site).
fn take_step(
    app: &AppHandle,
    service: SubscriptionService,
    step: &LoginStep,
) -> Result<(), String> {
    if let LoginStep::OpenPage { url } = step {
        if !omp_auth::is_sign_in_page(service, url) {
            return Err(
                "The sign-in page was not on the provider's site, so it was not opened.".into(),
            );
        }
        use tauri_plugin_opener::OpenerExt;
        if let Err(e) = app.opener().open_url(url.as_str(), None::<&str>) {
            tracing::warn!(target: "shodh::connect", "browser not opened: {e}");
        }
    }
    Ok(())
}

enum LoginOutcome {
    Saved,
    Cancelled,
    Failed(String),
}

async fn drive_login(
    app: &AppHandle,
    service: SubscriptionService,
    child: &mut tokio::process::Child,
    mut cancel: oneshot::Receiver<()>,
    mut paste: mpsc::Receiver<String>,
) -> LoginOutcome {
    let provider = ProviderId::from_subscription(service);
    // stdin stays open until the login ends: omp's code prompt races the
    // browser callback, and a closed stdin would end the race as a failure.
    // A code pasted in the app is written to it ([`connect_sign_in_paste`]).
    let mut stdin = child.stdin.take();
    let Some(mut stdout) = child.stdout.take() else {
        return LoginOutcome::Failed("The sign-in could not start.".into());
    };
    let stderr = child.stderr.take();
    let stderr_task = tokio::spawn(async move {
        let mut text = String::new();
        if let Some(stderr) = stderr {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if text.len() < 16 * 1024 {
                    text.push_str(&line);
                    text.push('\n');
                }
            }
        }
        text
    });
    let mut split = LineSplitter::default();
    let mut parser = LoginParser::default();
    let mut saved = false;
    let mut paste_offered = false;
    let mut buf = vec![0u8; 8192];
    let deadline = tokio::time::sleep(omp_auth::LOGIN_TIMEOUT);
    tokio::pin!(deadline);
    let step_event = |step: LoginStep| SignInEvent {
        provider,
        phase: "step",
        step: Some(step),
        message: None,
        link: None,
    };
    loop {
        let read = tokio::select! {
            _ = &mut cancel => return LoginOutcome::Cancelled,
            _ = &mut deadline => {
                return LoginOutcome::Failed(omp_auth::SIGN_IN_CANCELLED.into());
            }
            Some(line) = paste.recv() => {
                // Written only once omp asked for it (a line sent earlier would be
                // read before the question and lost); never logged.
                let written = match stdin.as_mut() {
                    Some(input) if paste_offered => {
                        input.write_all(line.as_bytes()).await.is_ok() && input.flush().await.is_ok()
                    }
                    _ => false,
                };
                if !written {
                    return LoginOutcome::Failed("The pasted code could not be passed on. Try again.".into());
                }
                emit(
                    app,
                    step_event(LoginStep::Progress {
                        message: "Checking the pasted code…".into(),
                    }),
                );
                continue;
            }
            read = stdout.read(&mut buf) => read,
        };
        let n = match read {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        let lines = split.push(&String::from_utf8_lossy(&buf[..n]));
        for line in &lines {
            if let Some(step) = parser.feed(line) {
                if let Err(message) = take_step(app, service, &step) {
                    return LoginOutcome::Failed(message);
                }
                saved |= step == LoginStep::Saved;
                emit(app, step_event(step));
            }
        }
        if !paste_offered
            && (lines.iter().any(|l| omp_auth::asks_for_paste(l))
                || omp_auth::asks_for_paste(split.pending()))
        {
            paste_offered = true;
            emit(app, step_event(LoginStep::PasteCode));
        }
    }
    if let Some(step) = split.finish().and_then(|rest| parser.feed(&rest)) {
        saved |= step == LoginStep::Saved;
    }
    drop(stdin);
    let status = tokio::select! {
        _ = &mut cancel => return LoginOutcome::Cancelled,
        status = child.wait() => status,
    };
    let stderr = stderr_task.await.unwrap_or_default();
    match status {
        Ok(_) if saved => LoginOutcome::Saved,
        Ok(status) if status.success() => {
            LoginOutcome::Failed("The sign-in ended without saving an account.".into())
        }
        Ok(_) => LoginOutcome::Failed(omp_auth::login_failure_message(&stderr)),
        Err(e) => LoginOutcome::Failed(format!("The sign-in did not finish: {e}")),
    }
}

/// Stop the running sign-in.
#[tauri::command]
pub async fn connect_sign_in_cancel(state: State<'_, ConnectState>) -> ConnectResult<()> {
    if let Some(running) = state.sign_in.lock().await.take() {
        let _ = running.cancel.send(());
    }
    Ok(())
}

/// Finish the running sign-in with the code, or the whole address the browser was
/// sent back to, when the browser could not reach the sign-in's callback on this
/// computer. Offered once the login asks for it ([`LoginStep::PasteCode`]); the
/// runtime checks the code. The text is never logged or audited.
#[tauri::command]
pub async fn connect_sign_in_paste(
    code: String,
    state: State<'_, ConnectState>,
) -> ConnectResult<()> {
    let line = omp_auth::paste_line(&code).ok_or_else(|| {
        ConnectError::new(
            "invalid",
            "Paste the code or the whole address from the browser, on one line.",
        )
    })?;
    let running = state.sign_in.lock().await;
    let Some(running) = running.as_ref() else {
        return Err(ConnectError::new(
            "not_connected",
            "No sign-in is waiting for a code. Start it again.",
        ));
    };
    running
        .paste
        .try_send(line)
        .map_err(|_| ConnectError::new("busy", "A pasted code is already being checked."))
}

/// Sign out of a subscription (removes the account from Shodh's runtime only).
#[tauri::command]
pub async fn connect_sign_out(
    app: AppHandle,
    provider: ProviderId,
    state: State<'_, ConnectState>,
) -> ConnectResult<()> {
    let service = subscription_of(provider)?;
    let dir = data_dir(&app)?;
    let binary = resolve_binary_path(&dir);
    verify_binary(&binary).await?;
    omp_auth::sign_out(&binary, &OmpLayout::new(&dir), service).await?;
    state.set_status(service, SignInState::SignedOut, Vec::new());
    record(&app, provider, "sign_out");
    crate::connection_health::notify(&app);
    Ok(())
}

fn record(app: &AppHandle, provider: ProviderId, action: &str) {
    app.state::<AuditState>().record(AuditRecord::new(
        AuditEventType::SettingsChange,
        serde_json::json!({"action": "provider_connection", "provider": provider.as_str(), "change": action}),
    ));
}

/// A key provider's connection.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyStatus {
    pub provider: ProviderId,
    pub label: &'static str,
    /// `vault` (saved in the OS credential store) or `environment` (an
    /// environment variable, which wins; it cannot be removed here).
    pub source: &'static str,
}

/// Providers with a key, and where the key in use comes from (a saved key
/// wins over the environment, see [`api_key_store::choose_key`]).
pub fn key_statuses(llm: &LLMState) -> Vec<KeyStatus> {
    let keys = lock(&llm.api_keys).clone();
    ProviderId::KEYED
        .into_iter()
        .filter_map(|provider| {
            let id = provider.as_str();
            let (_, origin) =
                api_key_store::choose_key(keys.get(id), api_key_store::process_env_key(id))?;
            Some(KeyStatus {
                provider,
                label: provider.label(),
                source: origin.as_str(),
            })
        })
        .collect()
}

/// The result of saving a key.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedKey {
    pub provider: ProviderId,
    pub label: &'static str,
}

/// Which provider a key is for: the person's choice, else its prefix.
pub fn key_provider(key: &str, chosen: Option<ProviderId>) -> ConnectResult<ProviderId> {
    if !is_plausible_key(key) {
        return Err(ConnectError::new(
            "invalid",
            "That does not look like an API key. Paste the whole key, on one line.",
        ));
    }
    if let Some(provider) = chosen {
        if !provider.needs_key() {
            return Err(ConnectError::new(
                "invalid",
                format!("{} does not use an API key.", provider.label()),
            ));
        }
        return Ok(provider);
    }
    match detect_key_provider(key) {
        KeyDetection::Known { provider } => Ok(provider),
        KeyDetection::Ambiguous { candidates } => Err(ConnectError {
            code: "ambiguous",
            message: "Choose which provider this key is for.".into(),
            candidates,
        }),
    }
}

/// Check a pasted key with its provider and save it in the OS credential
/// store. `provider` is the person's choice when the prefix was ambiguous.
#[tauri::command]
pub async fn connect_save_key(
    app: AppHandle,
    key: String,
    provider: Option<ProviderId>,
    llm: State<'_, LLMState>,
    audit: State<'_, AuditState>,
) -> ConnectResult<SavedKey> {
    let key = key.trim().to_string();
    let provider = key_provider(&key, provider)?;
    // Checking the key sends it to the provider: not in Local-only mode.
    if crate::app_settings::local_only_at(&data_dir(&app)?) {
        return Err(local_only_refusal(provider));
    }
    verify_key(provider, &key).await.map_err(|e| match e {
        KeyCheckError::Rejected(_) => ConnectError::new("rejected", e.to_string()),
        KeyCheckError::Unreachable(..) => ConnectError::new("unreachable", e.to_string()),
        KeyCheckError::NoKey(_) => ConnectError::new("invalid", e.to_string()),
    })?;
    let id = provider.as_str();
    let to_store = key.clone();
    tokio::task::spawn_blocking(move || api_key_store::store(id, &to_store))
        .await
        .map_err(|e| ConnectError::new("failed", format!("Credential store task failed: {e}")))?
        .map_err(|e| ConnectError::new("failed", e))?;
    // The check above is the provider's answer for this key: the status
    // shows it works without a second request.
    crate::connection_health::record_verified_key(&app, provider, &key);
    lock(&llm.api_keys).set(id, Some(key.clone()));
    crate::llm_commands::use_provider_key(&llm, provider, &key).await;
    crate::connection_health::notify(&app);
    audit.record(AuditRecord::new(
        AuditEventType::SettingsChange,
        audit_payload::api_key_change(id, audit_payload::KeyAction::Set),
    ));
    Ok(SavedKey {
        provider,
        label: provider.label(),
    })
}

/// Save LM Studio's API token (for a server with "Require API token" on) in the OS
/// credential store, or remove it with an empty `token`. Detection and the agent
/// runtime (`LM_STUDIO_API_KEY`) use it from then on.
#[tauri::command]
pub async fn connect_set_lmstudio_token(app: AppHandle, token: String) -> ConnectResult<()> {
    let token = token.trim().to_string();
    if token.len() > 4096 || token.chars().any(char::is_control) {
        return Err(ConnectError::new(
            "invalid",
            "That doesn't look like an LM Studio API token.".to_string(),
        ));
    }
    tokio::task::spawn_blocking(move || {
        if token.is_empty() {
            api_key_store::remove_secret(LMSTUDIO_TOKEN_USER)
        } else {
            api_key_store::store_secret(LMSTUDIO_TOKEN_USER, &token)
        }
    })
    .await
    .map_err(|e| ConnectError::new("failed", format!("Credential store task failed: {e}")))?
    .map_err(|e| ConnectError::new("failed", e))?;
    crate::agent_session_commands::stop_provider_sessions(&app, ProviderId::LmStudio).await;
    crate::connection_health::notify(&app);
    Ok(())
}

/// Remove a saved key (an environment key, if set, is used from then on).
///
/// Every copy goes: the vault entry, the in-memory key, the copy the
/// configured model was set up with (in the mode and the in-process
/// manager), and the agent sessions launched with it. The next request to
/// the provider then carries the environment's key or none, which is what
/// the connection status shows.
#[tauri::command]
pub async fn connect_remove_key(
    app: AppHandle,
    provider: ProviderId,
    llm: State<'_, LLMState>,
    audit: State<'_, AuditState>,
) -> ConnectResult<()> {
    if !provider.needs_key() {
        return Err(ConnectError::new(
            "invalid",
            format!("{} does not use an API key.", provider.label()),
        ));
    }
    let id = provider.as_str();
    tokio::task::spawn_blocking(move || api_key_store::remove(id))
        .await
        .map_err(|e| ConnectError::new("failed", format!("Credential store task failed: {e}")))?
        .map_err(|e| ConnectError::new("failed", e))?;
    lock(&llm.api_keys).set(id, None);
    crate::llm_commands::forget_provider_key(&llm, provider, api_key_store::process_env_key(id))
        .await;
    crate::agent_session_commands::stop_provider_sessions(&app, provider).await;
    crate::connection_health::notify(&app);
    audit.record(AuditRecord::new(
        AuditEventType::SettingsChange,
        audit_payload::api_key_change(id, audit_payload::KeyAction::Deleted),
    ));
    Ok(())
}

// ── Your own API: OpenAI-compatible endpoints ──────────────────────

/// One writer of the runtime's `models.yml` at a time (connecting, refreshing,
/// removing, and every endpoint session's start).
static MODELS_CONFIG_LOCK: Mutex<()> = Mutex::new(());

/// The models of LM Studio and Ollama that sessions were started with
/// ([`local_model_for_session`]).
static LOCAL_SERVERS: Mutex<LocalServers> = Mutex::new(LocalServers::new());

/// Write the runtime's `models.yml` for the endpoints in `prefs`, the running built-in
/// model's server and the local servers sessions use (removed when there are none).
pub(crate) fn write_models_config(dir: &Path, prefs: &ModelPrefs) -> Result<(), String> {
    let _one = lock(&MODELS_CONFIG_LOCK);
    let built_in = shodh_rag::local_models::shared().and_then(|models| models.provider_config());
    let config = lock(&LOCAL_SERVERS).add_to(models_config(&prefs.endpoints, built_in));
    OmpLayout::new(dir)
        .write_models_config(config.as_ref())
        .map_err(|e| format!("The assistant's model settings could not be written: {e}"))
}

/// Give the runtime `model` of LM Studio or Ollama (`provider`) at `address`, before a
/// session with it starts: the runtime does not ask the server for its models in time.
/// Returns the digest a session with it is known by.
pub(crate) async fn local_model_for_session(
    dir: &Path,
    prefs: &ModelPrefs,
    provider: ProviderId,
    address: &str,
    model: &str,
) -> Result<u64, String> {
    let base = local_server::api_root(provider, address)
        .ok_or_else(|| format!("{} has no valid address: {address}", provider.label()))?;
    let (token, details) = if provider == ProviderId::LmStudio {
        let token = lmstudio_token().await;
        let details = local_server::lmstudio_details(&base, token.as_deref(), model).await;
        (token, details)
    } else {
        (None, None)
    };
    let digest = lock(&LOCAL_SERVERS).add(provider, base, token.is_some(), model, details);
    write_models_config(dir, prefs)?;
    Ok(digest)
}

fn not_connected_message(provider: ProviderId) -> String {
    format!(
        "{} is not connected. Connect it in Settings → Model.",
        provider.label()
    )
}

/// The endpoint a session answering with `model` of `provider` uses. `model` is
/// added to its list first when it is not there (the runtime takes only the models
/// it is given), and the runtime's `models.yml` is written from the settings.
pub(crate) fn endpoint_for_session(
    app: &AppHandle,
    provider: ProviderId,
    model: &str,
) -> Result<Endpoint, String> {
    let dir = data_dir(app).map_err(|e| e.message)?;
    let store = SettingsStore::in_dir(&dir);
    let settings = store
        .load()
        .map_err(|e| format!("Settings could not be read: {e}"))?;
    let mut prefs = settings.models.sanitized();
    let listed = prefs
        .endpoint(provider)
        .ok_or_else(|| not_connected_message(provider))?
        .has_model(model);
    if !listed {
        if !is_valid_model_id(model) {
            return Err(format!("The model id {model:?} is not valid."));
        }
        let (saved, ()) = store
            .update(|s| {
                let mut next = std::mem::take(&mut s.models).sanitized();
                if let Some(endpoint) = next.endpoints.iter_mut().find(|e| e.provider == provider) {
                    endpoint
                        .add_by_id(model)
                        .map_err(|e| SettingsError::InvalidValue {
                            key: "models.endpoints".to_string(),
                            reason: e.to_string(),
                        })?;
                }
                s.models = next;
                Ok(())
            })
            .map_err(|e| format!("Settings could not be saved: {e}"))?;
        broadcast(app, &saved);
        prefs = saved.models.sanitized();
    }
    write_models_config(&dir, &prefs)?;
    prefs
        .endpoint(provider)
        .cloned()
        .ok_or_else(|| not_connected_message(provider))
}

/// A connected (or refreshed) endpoint, for the setup screen.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EndpointConnected {
    pub endpoint: Endpoint,
    pub label: &'static str,
    /// `listed` (its models are listed), `no_list` (the server has no model list:
    /// models are added by id, and the key is not checked) or `limited` (the key is
    /// right but out of credit or rate-limited).
    pub state: &'static str,
    /// The provider's own message, for `limited`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// `no_list` at an address without a version segment: `/v1` may be missing.
    pub try_v1: bool,
    /// Requests are encrypted (https); plain http is shown as "Not encrypted".
    pub encrypted: bool,
    /// The server is on this computer (Local-only mode allows it).
    pub on_device: bool,
}

impl EndpointConnected {
    fn new(endpoint: Endpoint, state: &'static str, message: Option<String>, try_v1: bool) -> Self {
        Self {
            label: endpoint.provider.label(),
            encrypted: endpoint.is_encrypted(),
            on_device: endpoint.is_on_device(),
            endpoint,
            state,
            message,
            try_v1,
        }
    }
}

/// A key the endpoint can be sent: one line of printable ASCII, no spaces.
fn valid_endpoint_key(key: &str) -> bool {
    (1..=4096).contains(&key.len()) && key.chars().all(|c| c.is_ascii_graphic())
}

fn endpoint_provider(provider: ProviderId) -> ConnectResult<ProviderId> {
    if provider.kind() == ProviderKind::Endpoint {
        Ok(provider)
    } else {
        Err(ConnectError::new(
            "invalid",
            format!("{} is not an OpenAI-compatible endpoint.", provider.label()),
        ))
    }
}

fn local_only_refusal(provider: ProviderId) -> ConnectError {
    ConnectError::new(
        "local_only",
        format!(
            "{} sends prompts off this computer, and Local-only mode is on. Use a server on \
             this computer, or turn off Local-only mode in Settings → Privacy.",
            provider.label()
        ),
    )
}

/// What a check that did not connect means for the person, as a typed error.
fn check_refusal(provider: ProviderId, check: EndpointCheck, key_given: bool) -> ConnectError {
    let label = provider.label();
    match check {
        EndpointCheck::Rejected { .. } if !key_given => ConnectError::new(
            "needs_key",
            "This server needs a key. Paste it and connect again.",
        ),
        EndpointCheck::Rejected { message, .. } => ConnectError::new(
            "rejected",
            match message {
                Some(message) => format!("{label} did not accept this key: {message}"),
                None => format!("{label} did not accept this key."),
            },
        ),
        EndpointCheck::NotOpenAi => ConnectError::new(
            "not_openai",
            "That address is not an OpenAI-compatible API. Check the address.",
        ),
        EndpointCheck::Redirect => ConnectError::new(
            "redirect",
            "The server redirected. Enter the final address.",
        ),
        EndpointCheck::Unreachable { message } => ConnectError::new(
            "unreachable",
            format!("{label} could not be reached: {message}"),
        ),
        EndpointCheck::Listed(_) | EndpointCheck::NoList { .. } | EndpointCheck::Limited { .. } => {
            ConnectError::new("failed", format!("{label} could not be connected."))
        }
    }
}

fn settings_failed(e: impl std::fmt::Display) -> ConnectError {
    ConnectError::new("failed", format!("Settings could not be saved: {e}"))
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// Connect an OpenAI-compatible endpoint: Sarvam (its address is fixed; a key is
/// required) or the person's own server at `url` (a key only when it needs one).
/// The address is checked against the address rule, then one `GET {base}/models`
/// checks the key and lists the models. Only a connection that works (or a server
/// without a model list, or a right key that is limited) is saved: the key in the
/// OS credential store, the address and models in the settings.
#[tauri::command]
pub async fn connect_endpoint(
    app: AppHandle,
    provider: ProviderId,
    url: Option<String>,
    key: Option<String>,
    name: Option<String>,
    llm: State<'_, LLMState>,
    audit: State<'_, AuditState>,
) -> ConnectResult<EndpointConnected> {
    let provider = endpoint_provider(provider)?;
    let dir = data_dir(&app)?;
    let store = SettingsStore::in_dir(&dir);
    let settings = store.load().map_err(settings_failed)?;
    let base = check_endpoint_url(provider, url.as_deref().unwrap_or_default()).map_err(|e| {
        let code = match e {
            BaseUrlError::Insecure | BaseUrlError::HttpNeedsIp => "insecure",
            BaseUrlError::Invalid | BaseUrlError::NotSupported(_) => "invalid",
        };
        ConnectError::new(code, e.to_string())
    })?;
    let key = key.map(|k| k.trim().to_string()).filter(|k| !k.is_empty());
    let mut endpoint = Endpoint::new(
        provider,
        base.clone(),
        endpoint_name(name.as_deref()),
        key.is_some() || provider == ProviderId::Sarvam,
    );
    if settings.policy.local_only && !endpoint.is_on_device() {
        return Err(local_only_refusal(provider));
    }
    if let Some(key) = &key {
        if !valid_endpoint_key(key) {
            return Err(ConnectError::new(
                "invalid",
                "That does not look like a key. Paste the whole key, on one line.",
            ));
        }
    } else if provider == ProviderId::Sarvam {
        return Err(ConnectError::new("invalid", "Paste your Sarvam API key."));
    }
    let check = check_endpoint(&base, key.as_deref()).await;
    if !check.connects() {
        return Err(check_refusal(provider, check, key.is_some()));
    }
    // The same address keeps the models added by id (and its last list when this
    // check could not list).
    let previous = settings
        .models
        .clone()
        .sanitized()
        .endpoint(provider)
        .filter(|e| e.url == base)
        .cloned();
    if let Some(previous) = &previous {
        endpoint.by_id = previous.by_id.clone();
    }
    let (state, message, try_v1) = match check {
        EndpointCheck::Listed(models) => {
            endpoint.models = models;
            endpoint.listed_at_ms = Some(now_ms());
            ("listed", None, false)
        }
        EndpointCheck::NoList { try_v1 } => ("no_list", None, try_v1),
        EndpointCheck::Limited { message, .. } => {
            if let Some(previous) = previous {
                endpoint.models = previous.models;
                endpoint.listed_at_ms = previous.listed_at_ms;
            }
            ("limited", message, false)
        }
        other => return Err(check_refusal(provider, other, key.is_some())),
    };

    let id = provider.as_str();
    let stored = key.clone();
    tokio::task::spawn_blocking(move || match stored {
        Some(key) => api_key_store::store(id, &key),
        None => api_key_store::remove(id),
    })
    .await
    .map_err(|e| ConnectError::new("failed", format!("Credential store task failed: {e}")))?
    .map_err(|e| ConnectError::new("failed", e))?;
    let had_key = lock(&llm.api_keys).get(id).is_some();
    lock(&llm.api_keys).set(id, key.clone());
    match &key {
        Some(key) => crate::llm_commands::use_provider_key(&llm, provider, key).await,
        // A key saved before (the server needed one then) is dropped everywhere.
        None if had_key => crate::llm_commands::forget_provider_key(&llm, provider, None).await,
        None => {}
    }

    let (saved, ()) = store
        .update(|s| {
            let mut prefs = std::mem::take(&mut s.models).sanitized();
            prefs.set_endpoint(endpoint.clone());
            s.models = prefs.sanitized();
            Ok(())
        })
        .map_err(settings_failed)?;
    broadcast(&app, &saved);
    let prefs = saved.models.sanitized();
    write_models_config(&dir, &prefs).map_err(|e| ConnectError::new("failed", e))?;
    let endpoint = prefs
        .endpoint(provider)
        .cloned()
        .ok_or_else(|| ConnectError::new("failed", not_connected_message(provider)))?;
    crate::agent_session_commands::stop_provider_sessions(&app, provider).await;
    crate::connection_health::notify(&app);
    audit.record(AuditRecord::new(
        AuditEventType::SettingsChange,
        serde_json::json!({
            "action": "endpoint_connect",
            "provider": id,
            "encrypted": endpoint.is_encrypted(),
            "models": endpoint.catalog_models().len(),
        }),
    ));
    Ok(EndpointConnected::new(endpoint, state, message, try_v1))
}

/// List a connected endpoint's models again (Refresh models), with its saved key.
/// A refusal leaves the saved connection as it was.
#[tauri::command]
pub async fn connect_endpoint_refresh(
    app: AppHandle,
    provider: ProviderId,
    llm: State<'_, LLMState>,
) -> ConnectResult<EndpointConnected> {
    let provider = endpoint_provider(provider)?;
    let dir = data_dir(&app)?;
    let store = SettingsStore::in_dir(&dir);
    let settings = store.load().map_err(settings_failed)?;
    let prefs = settings.models.clone().sanitized();
    let endpoint = prefs
        .endpoint(provider)
        .cloned()
        .ok_or_else(|| ConnectError::new("not_connected", not_connected_message(provider)))?;
    if settings.policy.local_only && !endpoint.is_on_device() {
        return Err(local_only_refusal(provider));
    }
    let key = crate::model_picker_commands::endpoint_key(&llm, &endpoint)
        .map_err(|e| ConnectError::new("missing_key", e.message))?;
    let check = check_endpoint(&endpoint.url, key.as_deref()).await;
    let (models, listed_at_ms, state, message, try_v1) = match check {
        EndpointCheck::Listed(models) => (Some(models), Some(now_ms()), "listed", None, false),
        EndpointCheck::NoList { try_v1 } => (None, None, "no_list", None, try_v1),
        EndpointCheck::Limited { message, .. } => {
            (None, endpoint.listed_at_ms, "limited", message, false)
        }
        other => return Err(check_refusal(provider, other, key.is_some())),
    };
    let (saved, ()) = store
        .update(|s| {
            let mut next = std::mem::take(&mut s.models).sanitized();
            if let Some(e) = next.endpoints.iter_mut().find(|e| e.provider == provider) {
                if let Some(models) = models.clone() {
                    e.models = models;
                }
                e.listed_at_ms = listed_at_ms;
            }
            s.models = next.sanitized();
            Ok(())
        })
        .map_err(settings_failed)?;
    broadcast(&app, &saved);
    let prefs = saved.models.sanitized();
    write_models_config(&dir, &prefs).map_err(|e| ConnectError::new("failed", e))?;
    let endpoint = prefs
        .endpoint(provider)
        .cloned()
        .ok_or_else(|| ConnectError::new("not_connected", not_connected_message(provider)))?;
    crate::connection_health::notify(&app);
    Ok(EndpointConnected::new(endpoint, state, message, try_v1))
}

/// Add a model by id to a connected endpoint (a server without a model list, or
/// a model it does not list).
#[tauri::command]
pub async fn connect_endpoint_add_model(
    app: AppHandle,
    provider: ProviderId,
    model: String,
) -> ConnectResult<Endpoint> {
    let provider = endpoint_provider(provider)?;
    let model = model.trim().to_string();
    if !is_valid_model_id(&model) {
        return Err(ConnectError::new(
            "invalid",
            format!("The model id {model:?} is not valid."),
        ));
    }
    let dir = data_dir(&app)?;
    let store = SettingsStore::in_dir(&dir);
    let (saved, found) = store
        .update(|s| {
            let mut next = std::mem::take(&mut s.models).sanitized();
            let found = match next.endpoints.iter_mut().find(|e| e.provider == provider) {
                Some(endpoint) => {
                    endpoint
                        .add_by_id(&model)
                        .map_err(|e| SettingsError::InvalidValue {
                            key: "models.endpoints".to_string(),
                            reason: e.to_string(),
                        })?;
                    true
                }
                None => false,
            };
            s.models = next;
            Ok(found)
        })
        .map_err(settings_failed)?;
    if !found {
        return Err(ConnectError::new(
            "not_connected",
            not_connected_message(provider),
        ));
    }
    broadcast(&app, &saved);
    let prefs = saved.models.sanitized();
    write_models_config(&dir, &prefs).map_err(|e| ConnectError::new("failed", e))?;
    prefs
        .endpoint(provider)
        .cloned()
        .ok_or_else(|| ConnectError::new("not_connected", not_connected_message(provider)))
}

/// Disconnect an endpoint: its key leaves the OS credential store and the app, its
/// address and models leave the settings and the runtime's config, and the
/// sessions using it stop. A model chosen from it then says it is not connected.
#[tauri::command]
pub async fn connect_endpoint_remove(
    app: AppHandle,
    provider: ProviderId,
    llm: State<'_, LLMState>,
    audit: State<'_, AuditState>,
) -> ConnectResult<()> {
    let provider = endpoint_provider(provider)?;
    let id = provider.as_str();
    tokio::task::spawn_blocking(move || api_key_store::remove(id))
        .await
        .map_err(|e| ConnectError::new("failed", format!("Credential store task failed: {e}")))?
        .map_err(|e| ConnectError::new("failed", e))?;
    lock(&llm.api_keys).set(id, None);
    crate::llm_commands::forget_provider_key(&llm, provider, None).await;
    let dir = data_dir(&app)?;
    let (saved, ()) = SettingsStore::in_dir(&dir)
        .update(|s| {
            let mut next = std::mem::take(&mut s.models).sanitized();
            next.remove_endpoint(provider);
            s.models = next;
            Ok(())
        })
        .map_err(settings_failed)?;
    broadcast(&app, &saved);
    write_models_config(&dir, &saved.models.sanitized())
        .map_err(|e| ConnectError::new("failed", e))?;
    crate::agent_session_commands::stop_provider_sessions(&app, provider).await;
    crate::connection_health::notify(&app);
    audit.record(AuditRecord::new(
        AuditEventType::SettingsChange,
        serde_json::json!({"action": "endpoint_remove", "provider": id}),
    ));
    Ok(())
}

/// At startup, once: copy provider keys from the environment into the OS
/// credential store, then record that this ran.
pub fn migrate_env_keys_once(app: &AppHandle) {
    let Ok(dir) = data_dir(app) else {
        return;
    };
    let store = SettingsStore::in_dir(&dir);
    match store.load() {
        Ok(settings) if settings.models.env_keys_migrated => return,
        Ok(_) => {}
        Err(e) => {
            tracing::warn!(target: "shodh::connect", "key migration skipped: {e}");
            return;
        }
    }
    match api_key_store::migrate_env_keys(&api_key_store::OsVault, |name| std::env::var(name).ok())
    {
        Ok(copied) => {
            if !copied.is_empty() {
                tracing::info!(target: "shodh::connect", providers = ?copied, "environment keys saved in the OS credential store");
            }
            if let Err(e) = store.update(|s| {
                s.models.env_keys_migrated = true;
                Ok(())
            }) {
                tracing::warn!(target: "shodh::connect", "key migration not recorded: {e}");
            }
        }
        // Retried at the next start.
        Err(e) => tracing::warn!(target: "shodh::connect", "environment keys not saved: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_only_asks_only_a_local_server_on_this_computer() {
        assert!(local_probe_allowed(true, LM_STUDIO_DEFAULT_BASE_URL));
        assert!(local_probe_allowed(true, "http://127.0.0.1:11434"));
        assert!(!local_probe_allowed(true, "http://192.168.1.20:1234/v1"));
        assert!(!local_probe_allowed(true, "https://studio.example.com/v1"));
        assert!(local_probe_allowed(false, "http://192.168.1.20:1234/v1"));
    }

    #[test]
    fn lm_studio_is_looked_for_at_the_port_its_own_settings_name() {
        assert_eq!(
            lmstudio_address(None, None, None),
            LM_STUDIO_DEFAULT_BASE_URL
        );
        assert_eq!(
            lmstudio_address(None, None, Some(4321)),
            "http://127.0.0.1:4321/v1"
        );
        // The environment and the Advanced override win, in that order.
        assert_eq!(
            lmstudio_address(None, Some("http://127.0.0.1:9000/v1".into()), Some(4321)),
            "http://127.0.0.1:9000/v1"
        );
        assert_eq!(
            lmstudio_address(
                Some("http://localhost:7000/v1".into()),
                Some("x".into()),
                Some(4321)
            ),
            "http://localhost:7000/v1"
        );
        // Blank values are no value.
        assert_eq!(
            lmstudio_address(Some(" ".into()), Some(String::new()), Some(4321)),
            "http://127.0.0.1:4321/v1"
        );
    }

    #[test]
    fn keys_are_routed_by_prefix_or_by_choice() {
        assert_eq!(
            key_provider("sk-ant-api03-0123456789", None).unwrap(),
            ProviderId::Anthropic
        );
        let ambiguous = key_provider("sk-0123456789abcdef", None).unwrap_err();
        assert_eq!(ambiguous.code, "ambiguous");
        assert_eq!(ambiguous.candidates[0], ProviderId::OpenAI);
        let json = serde_json::to_value(&ambiguous).unwrap();
        assert_eq!(json["candidates"][0], "openai");
        assert!(!json["message"].as_str().unwrap().contains("sk-"));
        assert_eq!(
            key_provider("sk-0123456789abcdef", Some(ProviderId::OpenRouter)).unwrap(),
            ProviderId::OpenRouter
        );
        assert_eq!(
            key_provider("sk-0123456789abcdef", Some(ProviderId::ClaudeSub))
                .unwrap_err()
                .code,
            "invalid"
        );
        assert_eq!(key_provider("short", None).unwrap_err().code, "invalid");
    }

    #[test]
    fn statuses_default_to_signed_out_and_only_connected_ones_answer() {
        let state = ConnectState::default();
        assert!(state.signed_in().is_empty());
        let statuses = state.subscription_statuses();
        assert_eq!(statuses.len(), 3);
        assert!(statuses.iter().all(|s| s.state == SignInState::SignedOut));
        let status = |provider| statuses.iter().find(|s| s.provider == provider).unwrap();
        assert_eq!(status(ProviderId::ClaudeSub).note, Some(CLAUDE_TERMS_NOTE));
        assert_eq!(status(ProviderId::ClaudeSub).warning, None);
        assert_eq!(status(ProviderId::AntigravitySub).note, None);
        assert_eq!(
            status(ProviderId::AntigravitySub).warning,
            Some(ANTIGRAVITY_TERMS_WARNING)
        );
        assert_eq!(status(ProviderId::ChatGptSub).note, None);
        assert_eq!(status(ProviderId::ChatGptSub).warning, None);
        // The warning is one short line (the UI shows no paragraphs).
        assert!(ANTIGRAVITY_TERMS_WARNING.split_whitespace().count() <= 15);

        state.set_status(
            SubscriptionService::Antigravity,
            SignInState::Connected,
            vec!["ada@example.com".into()],
        );
        state.set_status(
            SubscriptionService::Claude,
            SignInState::Expired,
            vec!["a@b".into()],
        );
        assert_eq!(state.signed_in(), vec![ProviderId::AntigravitySub]);
        assert_eq!(
            local_only_sign_in_refusal(ProviderId::AntigravitySub).code,
            "local_only"
        );
    }

    #[test]
    fn endpoint_keys_are_one_line_of_printable_text() {
        assert!(valid_endpoint_key("sk_live_0123"));
        assert!(valid_endpoint_key("x"));
        assert!(!valid_endpoint_key("two words"));
        assert!(!valid_endpoint_key("line\nbreak"));
        assert!(!valid_endpoint_key(""));
        assert!(!valid_endpoint_key(&"k".repeat(4097)));
    }

    /// Every check that does not connect is a typed error with one plain sentence;
    /// a server that refuses a missing key is told apart from one refusing a key.
    #[test]
    fn endpoint_checks_that_do_not_connect_say_what_to_do() {
        let code = |check, key_given| check_refusal(ProviderId::Custom, check, key_given).code;
        let rejected = || EndpointCheck::Rejected {
            status: Some(401),
            message: Some("Invalid key".into()),
        };
        assert_eq!(code(rejected(), false), "needs_key");
        assert_eq!(code(rejected(), true), "rejected");
        assert!(check_refusal(ProviderId::Sarvam, rejected(), true)
            .message
            .starts_with("Sarvam did not accept this key: Invalid key"));
        assert_eq!(code(EndpointCheck::NotOpenAi, false), "not_openai");
        assert_eq!(code(EndpointCheck::Redirect, true), "redirect");
        assert_eq!(
            code(
                EndpointCheck::Unreachable {
                    message: "connection refused".into()
                },
                false
            ),
            "unreachable"
        );
        assert_eq!(
            endpoint_provider(ProviderId::OpenAI).unwrap_err().code,
            "invalid"
        );
        assert_eq!(
            endpoint_provider(ProviderId::Sarvam).unwrap(),
            ProviderId::Sarvam
        );
        assert_eq!(local_only_refusal(ProviderId::Sarvam).code, "local_only");
    }

    #[test]
    fn the_runtime_config_follows_the_saved_endpoints() {
        use shodh_rag::harness::endpoint::SARVAM_BASE_URL;
        let data = tempfile::tempdir().unwrap();
        let mut prefs = ModelPrefs::default();
        prefs.set_endpoint(Endpoint::new(
            ProviderId::Sarvam,
            SARVAM_BASE_URL.into(),
            None,
            true,
        ));
        write_models_config(data.path(), &prefs).unwrap();
        let path = OmpLayout::new(data.path()).models_config();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"shodh-sarvam\""), "{text}");
        assert!(text.contains("SHODH_SARVAM_API_KEY"), "{text}");
        prefs.remove_endpoint(ProviderId::Sarvam);
        write_models_config(data.path(), &prefs).unwrap();
        assert!(!path.exists(), "no endpoint, no config");
    }

    #[test]
    fn errors_serialise_with_a_code() {
        let e: ConnectError = HarnessError::BinaryMissing {
            path: PathBuf::from("/x/omp"),
            version: "18.4.10",
        }
        .into();
        assert_eq!(e.code, "runtime_missing");
        let json = serde_json::to_value(&e).unwrap();
        assert!(json.get("candidates").is_none());
    }
}
