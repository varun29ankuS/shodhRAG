//! Signed in-app updates from GitHub Releases (tauri-plugin-updater).
//!
//! The release workflow (`.github/workflows/release.yml`) signs the update
//! bundles and uploads them with `latest.json`; the plugin reads that file
//! from the endpoint in `tauri.conf.json` (`plugins.updater`) and refuses a
//! bundle whose minisign signature does not verify against the public key
//! there. A build made without a public key has no updates and never
//! contacts the update server.
//!
//! Checks are quiet and ask before changing anything: a few minutes after
//! start and then once a day while the app runs (sooner after a check that
//! could not finish: 15 minutes, doubling), only while the user leaves
//! "Check for updates" on and Local-only mode is off. A found update is
//! announced to the window ([`UPDATE_AVAILABLE_EVENT`]); it is downloaded and
//! installed only when the user chooses to.
//!
//! What Install does depends on how Shodh was installed ([`InstallKind`]). The
//! Windows installer, the macOS app and a Linux AppImage replace themselves. A
//! `.deb` belongs to the system's package manager: the check still runs and
//! says a version is out, but Shodh never installs one (the plugin would ask
//! for an administrator password itself); the window offers the download
//! instead. A Linux binary that came in neither package is told the same.
//!
//! Every check ends in a [`LastCheck`] that Settings shows in plain words and
//! the log records once, at the level the outcome deserves. The plugin's own
//! log lines are filtered out (`log_filter`): it logs any refused request as
//! an ERROR, and while no release is published (GitHub answers 404 for
//! `releases/latest` when every release is a draft) that is the normal state,
//! not an error.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use serde::Serialize;
use serde_json::json;
use shodh_rag::audit::{AuditEventType, AuditRecord};
use tauri::utils::{config::BundleType, platform::bundle_type};
use tauri::{AppHandle, Emitter, Manager, Runtime, State};
use tauri_plugin_updater::{Update, UpdaterExt};

use crate::app_settings::{broadcast, AppSettings, SettingsStore};
use crate::audit_commands::AuditState;

/// Emitted with an [`UpdateInfo`] when a check finds a newer version.
pub const UPDATE_AVAILABLE_EVENT: &str = "update-available";
/// Emitted with an [`UpdateProgress`] while an update downloads.
pub const UPDATE_PROGRESS_EVENT: &str = "update-progress";

/// Out of the way of startup and of the idle-memory measurement (60 s runs).
const FIRST_CHECK_DELAY: Duration = Duration::from_secs(5 * 60);
const CHECK_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);
const CHECK_TIMEOUT: Duration = Duration::from_secs(30);

const NOT_CONFIGURED: &str = "This build of Shodh was made without an update key, so it cannot verify updates. Download new versions from the Shodh releases page.";
const LOCAL_ONLY: &str = "Local-only mode is on, so Shodh does not contact the update server. The user can turn it off in Settings → Privacy.";

const PACKAGE_MANAGED: &str = "This copy of Shodh was installed from a .deb package, so Shodh cannot update itself. Download the new .deb and install it.";
const NOT_PACKAGED: &str = "This copy of Shodh was not installed from a release package, so it cannot update itself. Download the new version.";

/// How this copy of Shodh gets a newer version.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum InstallKind {
    /// Shodh downloads, verifies and installs it, then restarts.
    Itself,
    /// Installed from a `.deb`: the user installs the new one.
    Deb,
    /// Linux, in neither package: the user downloads the new version.
    Unpackaged,
}

impl InstallKind {
    /// `linux`: this is a Linux build; `bundle`: the package the bundler
    /// marked the binary as, if any.
    fn of(linux: bool, bundle: Option<BundleType>) -> Self {
        match (linux, bundle) {
            (false, _) | (true, Some(BundleType::AppImage)) => Self::Itself,
            (true, Some(BundleType::Deb)) => Self::Deb,
            (true, _) => Self::Unpackaged,
        }
    }

    /// This running copy's.
    pub fn current() -> Self {
        Self::of(cfg!(target_os = "linux"), bundle_type())
    }

    /// Why Shodh does not install updates itself, when it does not.
    fn refusal(self) -> Option<&'static str> {
        match self {
            Self::Itself => None,
            Self::Deb => Some(PACKAGE_MANAGED),
            Self::Unpackaged => Some(NOT_PACKAGED),
        }
    }
}

/// Says in the log which package this copy came in (the launch test reads it).
pub fn log_install_kind() {
    tracing::info!("Updates: {:?}", InstallKind::current());
}

/// A newer version the update server offers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInfo {
    pub version: String,
    pub current_version: String,
    /// Release date (RFC 3339), when the server gives one.
    pub date: Option<String>,
    /// Release notes, when the server gives them.
    pub notes: Option<String>,
    /// Whether Shodh installs it, or the user does.
    pub install: InstallKind,
}

impl From<&Update> for UpdateInfo {
    fn from(update: &Update) -> Self {
        Self {
            version: update.version.clone(),
            current_version: update.current_version.clone(),
            date: update.date.and_then(|d| {
                chrono::DateTime::from_timestamp(d.unix_timestamp(), 0).map(|d| d.to_rfc3339())
            }),
            notes: update.body.clone().filter(|b| !b.trim().is_empty()),
            install: InstallKind::current(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateProgress {
    pub downloaded: u64,
    pub total: Option<u64>,
}

/// What Settings shows about updates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateStatus {
    pub current_version: String,
    pub check_automatically: bool,
    /// Why this app may not check now (no update key, Local-only mode).
    pub blocked_reason: Option<&'static str>,
    /// The last check in this run (the background one or Check now).
    pub last_check: Option<LastCheck>,
}

/// How a check ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum CheckOutcome {
    /// The server offers this version or an older one.
    UpToDate,
    /// A newer version is offered.
    Available,
    /// The update address gave no release: nothing is published there yet
    /// (GitHub answers `releases/latest` with 404 while every release is a
    /// draft). Any refused request reads the same to the plugin, so this is
    /// "none found", not a diagnosis.
    NoRelease,
    /// The update server could not be reached (offline, DNS, a timeout).
    Unreachable,
    /// Anything else (a damaged release file, an unsupported platform).
    Failed,
}

/// The result of one check, as Settings shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LastCheck {
    /// When the check ended (RFC 3339).
    pub at: String,
    pub outcome: CheckOutcome,
    /// What happened, in plain words.
    pub message: String,
    /// The newer version, when one is offered.
    pub update: Option<UpdateInfo>,
}

const UP_TO_DATE: &str = "Shodh is up to date.";
const NO_RELEASE: &str = "No published release of Shodh was found on GitHub yet, so there is nothing to update to. New versions show up here once one is published.";
const UNREACHABLE: &str =
    "GitHub could not be reached, so Shodh could not check for updates. It tries again later.";

/// The first retry after a check that could not finish; each failure in a row
/// doubles it, up to [`CHECK_INTERVAL`].
const RETRY_START: Duration = Duration::from_secs(15 * 60);

/// The outcome a failed check stands for, before the update address is asked
/// again. The plugin reports every refused request (404, 403, 429, 5xx) as
/// `ReleaseNotFound`, so that one is only a candidate for [`refused_outcome`].
fn failure_outcome(error: &tauri_plugin_updater::Error) -> CheckOutcome {
    match error {
        tauri_plugin_updater::Error::ReleaseNotFound => CheckOutcome::NoRelease,
        tauri_plugin_updater::Error::Reqwest(e) if !e.is_decode() => CheckOutcome::Unreachable,
        _ => CheckOutcome::Failed,
    }
}

/// What a refused check means, from the status a plain request to the update
/// address got (`None`: no answer). Only a 404 means nothing is published there;
/// a rate limit (403, 429) or a server error is GitHub not answering now, and an
/// answer that worked this time means the refusal a moment ago was passing.
fn refused_outcome(status: Option<u16>) -> CheckOutcome {
    match status {
        Some(404) => CheckOutcome::NoRelease,
        None | Some(403 | 429 | 500..=599 | 200..=299) => CheckOutcome::Unreachable,
        Some(_) => CheckOutcome::Failed,
    }
}

/// When to check next: a day after a check that finished (whatever it found),
/// sooner after one that could not finish (15 minutes, doubling per failure in a
/// row, at most a day). `failures`: checks in a row that could not finish, this
/// one included.
fn next_check_after(outcome: CheckOutcome, failures: u32) -> Duration {
    match outcome {
        CheckOutcome::UpToDate | CheckOutcome::Available | CheckOutcome::NoRelease => {
            CHECK_INTERVAL
        }
        CheckOutcome::Unreachable | CheckOutcome::Failed => {
            let doublings = failures.saturating_sub(1).min(16);
            RETRY_START
                .saturating_mul(1u32 << doublings)
                .min(CHECK_INTERVAL)
        }
    }
}

impl LastCheck {
    fn found(update: Option<&UpdateInfo>, at: chrono::DateTime<chrono::Utc>) -> Self {
        match update {
            Some(info) => Self {
                at: at.to_rfc3339(),
                outcome: CheckOutcome::Available,
                message: format!("Version {} is available.", info.version),
                update: Some(info.clone()),
            },
            None => Self {
                at: at.to_rfc3339(),
                outcome: CheckOutcome::UpToDate,
                message: UP_TO_DATE.to_string(),
                update: None,
            },
        }
    }

    /// A check that did not find out. `status`: what the update address
    /// answered a plain request, when it was asked; `pending`: the update an
    /// earlier check found, which can still be installed (it stays signed and
    /// verified), and is said so.
    fn failed(
        outcome: CheckOutcome,
        status: Option<u16>,
        error: &dyn std::fmt::Display,
        pending: Option<UpdateInfo>,
        at: chrono::DateTime<chrono::Utc>,
    ) -> Self {
        let mut message = match (outcome, status) {
            (CheckOutcome::NoRelease, _) => NO_RELEASE.to_string(),
            (CheckOutcome::Unreachable, Some(code)) => format!(
                "GitHub did not answer the update check (HTTP {code}). Shodh tries again later."
            ),
            (CheckOutcome::Unreachable, None) => UNREACHABLE.to_string(),
            (_, Some(code)) => {
                format!("The update check failed: the update address answered HTTP {code}.")
            }
            (_, None) => format!("The update check failed: {error}"),
        };
        if let Some(info) = &pending {
            message.push_str(&format!(
                " Version {} found earlier can still be installed.",
                info.version
            ));
        }
        Self {
            at: at.to_rfc3339(),
            outcome,
            message,
            update: pending,
        }
    }

    /// One log line per check, at the level the outcome deserves: a missing
    /// release or a network outage is expected and never an error; a refusal
    /// with a status (a rate limit, a server error) is a warning.
    fn log(&self, status: Option<u16>, detail: Option<&str>) {
        match (self.outcome, status) {
            (CheckOutcome::Available, _) => tracing::info!("{}", self.message),
            (CheckOutcome::UpToDate, _) => tracing::debug!("No update available"),
            (CheckOutcome::NoRelease, _) => {
                tracing::info!("Update check: no published release at the update address")
            }
            (CheckOutcome::Unreachable, None) => tracing::info!(
                error = detail.unwrap_or_default(),
                "Update check: the update server could not be reached"
            ),
            (CheckOutcome::Unreachable, Some(code)) => {
                tracing::warn!(status = code, "Update check: the update address refused it")
            }
            (CheckOutcome::Failed, _) => tracing::warn!("{}", self.message),
        }
    }
}

/// The update found by the last check, kept so Install installs exactly
/// what the user was shown, and the last check's result. One check runs at a
/// time (the daily one and Check now never interleave their results).
#[derive(Default)]
pub struct UpdaterState {
    pending: tokio::sync::Mutex<Option<Update>>,
    last: Mutex<Option<LastCheck>>,
    checking: tokio::sync::Mutex<()>,
    installing: AtomicBool,
}

impl UpdaterState {
    fn last_check(&self) -> Option<LastCheck> {
        self.last.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn record(&self, check: &LastCheck) {
        *self.last.lock().unwrap_or_else(|e| e.into_inner()) = Some(check.clone());
    }
}

/// Why no check may run now, if none may. `configured`: the build has an
/// update public key.
pub fn block_reason(configured: bool, settings: &AppSettings) -> Option<&'static str> {
    if !configured {
        Some(NOT_CONFIGURED)
    } else if settings.policy.local_only {
        Some(LOCAL_ONLY)
    } else {
        None
    }
}

/// Whether the background check may contact the update server now.
pub fn automatic_check_allowed(configured: bool, settings: &AppSettings) -> bool {
    settings.updates.check_automatically && block_reason(configured, settings).is_none()
}

/// The build carries an update public key (`plugins.updater.pubkey`).
pub fn is_configured<R: Runtime>(app: &AppHandle<R>) -> bool {
    app.config()
        .plugins
        .0
        .get("updater")
        .and_then(|updater| updater.get("pubkey"))
        .and_then(serde_json::Value::as_str)
        .is_some_and(|key| !key.trim().is_empty())
}

fn settings_store<R: Runtime>(app: &AppHandle<R>) -> Result<SettingsStore, String> {
    crate::profile::app_data_dir(app)
        .map(|dir| SettingsStore::in_dir(&dir))
        .map_err(|e| format!("Failed to get app data directory: {e}"))
}

fn load_settings<R: Runtime>(app: &AppHandle<R>) -> Result<AppSettings, String> {
    settings_store(app)?.load().map_err(|e| e.to_string())
}

fn status<R: Runtime>(
    app: &AppHandle<R>,
    settings: &AppSettings,
    state: &UpdaterState,
) -> UpdateStatus {
    UpdateStatus {
        current_version: app.package_info().version.to_string(),
        check_automatically: settings.updates.check_automatically,
        blocked_reason: block_reason(is_configured(app), settings),
        last_check: state.last_check(),
    }
}

/// The update address from the configuration (`plugins.updater.endpoints`).
fn endpoint<R: Runtime>(app: &AppHandle<R>) -> Option<String> {
    app.config()
        .plugins
        .0
        .get("updater")
        .and_then(|updater| updater.get("endpoints"))
        .and_then(|endpoints| endpoints.get(0))
        .and_then(serde_json::Value::as_str)
        .map(str::to_string)
}

/// The status a plain request to the update address gets now (`None`: no
/// answer), read after the plugin refused a check: it does not say why.
async fn probe_status(url: &str) -> Option<u16> {
    let client = reqwest::Client::builder()
        .timeout(CHECK_TIMEOUT)
        .user_agent(concat!("Shodh/", env!("CARGO_PKG_VERSION")))
        .build()
        .ok()?;
    match client.get(url).send().await {
        Ok(response) => Some(response.status().as_u16()),
        Err(_) => None,
    }
}

/// Ask the update server for a newer version, keep it for Install and
/// announce it to the window. Every outcome is kept for Settings and logged
/// once. A check that fails keeps the update an earlier one found.
async fn check(app: &AppHandle, state: &UpdaterState) -> LastCheck {
    let _one_at_a_time = state.checking.lock().await;
    // On Windows the installer ends the process with `process::exit` (no
    // `RunEvent::Exit`): connectors, commands and the log's last line are seen to
    // just before.
    let releasing = app.clone();
    let checked = match app
        .updater_builder()
        .timeout(CHECK_TIMEOUT)
        .on_before_exit(move || {
            crate::shutdown::release_everything(&releasing, "installing an update")
        })
        .build()
    {
        Ok(updater) => updater.check().await,
        Err(e) => Err(e),
    };
    let result = match checked {
        Ok(update) => {
            let info = update.as_ref().map(UpdateInfo::from);
            *state.pending.lock().await = update;
            let result = LastCheck::found(info.as_ref(), chrono::Utc::now());
            result.log(None, None);
            if let Some(info) = &info {
                if let Err(e) = app.emit(UPDATE_AVAILABLE_EVENT, info) {
                    tracing::warn!("Failed to emit {UPDATE_AVAILABLE_EVENT}: {e}");
                }
            }
            result
        }
        Err(e) => {
            let mut outcome = failure_outcome(&e);
            let mut status = None;
            if outcome == CheckOutcome::NoRelease {
                status = match endpoint(app) {
                    Some(url) => probe_status(&url).await,
                    None => None,
                };
                outcome = refused_outcome(status);
            }
            let pending = state.pending.lock().await.as_ref().map(UpdateInfo::from);
            let result = LastCheck::failed(outcome, status, &e, pending, chrono::Utc::now());
            result.log(status, Some(&e.to_string()));
            result
        }
    };
    state.record(&result);
    result
}

/// Check a few minutes after start, then a day after each check that finished
/// and sooner after one that could not ([`next_check_after`]), while allowed.
pub fn spawn_background_checks(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(FIRST_CHECK_DELAY).await;
        let mut failures: u32 = 0;
        loop {
            let allowed = match load_settings(&app) {
                Ok(settings) => automatic_check_allowed(is_configured(&app), &settings),
                Err(e) => {
                    tracing::warn!("Update check skipped: settings unavailable: {e}");
                    false
                }
            };
            let wait = if allowed {
                let state = app.state::<UpdaterState>();
                let outcome = check(&app, &state).await.outcome;
                failures = match outcome {
                    CheckOutcome::Unreachable | CheckOutcome::Failed => failures.saturating_add(1),
                    _ => 0,
                };
                next_check_after(outcome, failures)
            } else {
                CHECK_INTERVAL
            };
            tokio::time::sleep(wait).await;
        }
    });
}

// ── Commands ─────────────────────────────────────────────────────

#[tauri::command]
pub async fn get_update_status(
    app: AppHandle,
    state: State<'_, UpdaterState>,
) -> Result<UpdateStatus, String> {
    let settings = load_settings(&app)?;
    Ok(status(&app, &settings, &state))
}

/// Turn the automatic check on or off. User-only: no agent tool calls this,
/// and the agent's settings tools refuse `check_for_updates`.
#[tauri::command]
pub async fn set_update_checks(
    app: AppHandle,
    enabled: bool,
    audit: State<'_, AuditState>,
    state: State<'_, UpdaterState>,
) -> Result<UpdateStatus, String> {
    let (settings, before) = settings_store(&app)?
        .update(|s| {
            Ok(std::mem::replace(
                &mut s.updates.check_automatically,
                enabled,
            ))
        })
        .map_err(|e| e.to_string())?;
    if before != enabled {
        audit.record(AuditRecord::new(
            AuditEventType::SettingsChange,
            json!({"action": "check_for_updates", "old": before, "new": enabled, "via": "ui"}),
        ));
    }
    broadcast(&app, &settings);
    Ok(status(&app, &settings, &state))
}

/// Check now (Settings → Privacy, Check now). Allowed with the automatic
/// check off, never in Local-only mode or without an update key. A check
/// that found nothing (none published, offline) is a result, not an error.
#[tauri::command]
pub async fn check_for_update(
    app: AppHandle,
    state: State<'_, UpdaterState>,
) -> Result<LastCheck, String> {
    let settings = load_settings(&app)?;
    if let Some(reason) = block_reason(is_configured(&app), &settings) {
        return Err(reason.to_string());
    }
    Ok(check(&app, &state).await)
}

/// Download the update the last check found, verify its signature, stop the
/// agent runtimes and install it, then restart into the new version. On
/// Windows the installer replaces the running app and starts it again.
#[tauri::command]
pub async fn install_update(
    app: AppHandle,
    state: State<'_, UpdaterState>,
    audit: State<'_, AuditState>,
) -> Result<(), String> {
    let settings = load_settings(&app)?;
    if let Some(reason) = block_reason(is_configured(&app), &settings) {
        return Err(reason.to_string());
    }
    if let Some(reason) = InstallKind::current().refusal() {
        return Err(reason.to_string());
    }
    if state.installing.swap(true, Ordering::SeqCst) {
        return Err("An update is already being installed".to_string());
    }
    let result = download_and_install(&app, &state, &audit).await;
    state.installing.store(false, Ordering::SeqCst);
    // The plugin's own log lines are filtered out: a failure is logged here.
    if let Err(e) = &result {
        tracing::warn!(error = %e, "the update was not installed");
    }
    result?;
    app.restart()
}

async fn download_and_install(
    app: &AppHandle,
    state: &UpdaterState,
    audit: &AuditState,
) -> Result<(), String> {
    let Some(update) = state.pending.lock().await.clone() else {
        return Err("No update is waiting to be installed. Check for updates first.".to_string());
    };
    let mut downloaded: u64 = 0;
    let mut last_percent: Option<u64> = None;
    let bytes = update
        .download(
            |chunk, total| {
                downloaded += chunk as u64;
                // One event per whole percent (or per MiB without a length).
                let mark = match total {
                    Some(total) if total > 0 => downloaded * 100 / total,
                    _ => downloaded >> 20,
                };
                if last_percent != Some(mark) {
                    last_percent = Some(mark);
                    let _ = app.emit(UPDATE_PROGRESS_EVENT, UpdateProgress { downloaded, total });
                }
            },
            || {},
        )
        .await
        .map_err(|e| format!("Downloading the update failed: {e}"))?;

    audit.record(AuditRecord::new(
        AuditEventType::SettingsChange,
        json!({
            "action": "app_update_install",
            "old": update.current_version,
            "new": update.version,
            "via": "ui",
        }),
    ));
    // The installer replaces files the agent runtimes may hold open, and on
    // Windows it ends this process without the normal exit path: the window
    // writes its waiting saves first (bounded wait).
    crate::shutdown::prepare_exit(app).await;
    app.state::<crate::agent_session_commands::AgentSessions>()
        .shutdown_all()
        .await;
    let installed = match tokio::task::spawn_blocking(move || update.install(bytes)).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(e)) => Err(format!("Installing the update failed: {e}")),
        Err(e) => Err(format!("Installing the update failed: {e}")),
    };
    if installed.is_err() {
        crate::shutdown::cancel_exit(app);
    }
    installed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_need_a_key_and_respect_local_only_and_the_setting() {
        let mut settings = AppSettings::default();
        assert!(automatic_check_allowed(true, &settings));
        assert_eq!(block_reason(true, &settings), None);

        assert!(!automatic_check_allowed(false, &settings));
        assert_eq!(block_reason(false, &settings), Some(NOT_CONFIGURED));

        settings.policy.local_only = true;
        assert!(!automatic_check_allowed(true, &settings));
        assert_eq!(block_reason(true, &settings), Some(LOCAL_ONLY));

        settings.policy.local_only = false;
        settings.updates.check_automatically = false;
        assert!(!automatic_check_allowed(true, &settings));
        // A manual check is still allowed.
        assert_eq!(block_reason(true, &settings), None);
    }

    #[test]
    fn only_a_copy_that_can_replace_itself_installs_updates() {
        use InstallKind::{Deb, Itself, Unpackaged};
        for bundle in [
            None,
            Some(BundleType::Nsis),
            Some(BundleType::App),
            Some(BundleType::Dmg),
        ] {
            assert_eq!(InstallKind::of(false, bundle), Itself);
        }
        assert_eq!(InstallKind::of(true, Some(BundleType::AppImage)), Itself);
        assert_eq!(InstallKind::of(true, Some(BundleType::Deb)), Deb);
        assert_eq!(InstallKind::of(true, None), Unpackaged);
        assert_eq!(Itself.refusal(), None);
        assert_eq!(Deb.refusal(), Some(PACKAGE_MANAGED));
        assert_eq!(Unpackaged.refusal(), Some(NOT_PACKAGED));
        assert_eq!(serde_json::to_value(Deb).unwrap(), json!("deb"));
    }

    fn at() -> chrono::DateTime<chrono::Utc> {
        chrono::DateTime::from_timestamp(1_793_000_000, 0).unwrap()
    }

    /// The live log: every release is a draft, so `releases/latest` answers
    /// 404 and the plugin reports `ReleaseNotFound`. That is a quiet state
    /// with its own words, not an error.
    fn not_found() -> tauri_plugin_updater::Error {
        tauri_plugin_updater::Error::ReleaseNotFound
    }

    /// A refused check (the plugin's `ReleaseNotFound`) asked the update address
    /// again: only a 404 is "nothing published".
    fn refused(status: Option<u16>) -> LastCheck {
        LastCheck::failed(refused_outcome(status), status, &not_found(), None, at())
    }

    #[test]
    fn no_published_release_is_a_quiet_state_not_an_error() {
        assert_eq!(failure_outcome(&not_found()), CheckOutcome::NoRelease);
        let check = refused(Some(404));
        assert_eq!(check.outcome, CheckOutcome::NoRelease);
        assert_eq!(check.message, NO_RELEASE);
        assert!(!check.message.contains("failed"));
        assert_eq!(check.update, None);
        let json = serde_json::to_value(&check).unwrap();
        assert_eq!(json["outcome"], json!("noRelease"));
        assert_eq!(json["at"], json!(at().to_rfc3339()));
    }

    /// v0.0.10 is published now: a server error or a rate limit while checking
    /// must not read as "nothing to update to".
    #[test]
    fn a_refusal_that_is_not_a_404_is_not_called_no_release() {
        for code in [403, 429, 500, 502, 503] {
            let check = refused(Some(code));
            assert_eq!(check.outcome, CheckOutcome::Unreachable, "HTTP {code}");
            assert!(
                check.message.contains(&format!("HTTP {code}")),
                "{}",
                check.message
            );
            assert_ne!(check.message, NO_RELEASE);
        }
        let silent = refused(None);
        assert_eq!(silent.outcome, CheckOutcome::Unreachable);
        assert_eq!(silent.message, UNREACHABLE);
        // Answered this time: the refusal a moment ago was passing.
        assert_eq!(refused(Some(200)).outcome, CheckOutcome::Unreachable);
        let odd = refused(Some(410));
        assert_eq!(odd.outcome, CheckOutcome::Failed);
        assert!(odd.message.contains("HTTP 410"), "{}", odd.message);
    }

    #[test]
    fn a_check_that_could_not_finish_is_tried_again_sooner() {
        let day = CHECK_INTERVAL;
        for done in [
            CheckOutcome::UpToDate,
            CheckOutcome::Available,
            CheckOutcome::NoRelease,
        ] {
            assert_eq!(next_check_after(done, 0), day);
        }
        let minutes = |m: u64| Duration::from_secs(m * 60);
        for outcome in [CheckOutcome::Unreachable, CheckOutcome::Failed] {
            assert_eq!(next_check_after(outcome, 1), minutes(15));
            assert_eq!(next_check_after(outcome, 2), minutes(30));
            assert_eq!(next_check_after(outcome, 3), minutes(60));
            assert_eq!(next_check_after(outcome, 7), minutes(960));
            assert_eq!(next_check_after(outcome, 8), day, "at most a day");
            assert_eq!(next_check_after(outcome, u32::MAX), day);
        }
    }

    #[test]
    fn a_failed_check_says_an_update_found_earlier_is_still_there() {
        let info = UpdateInfo {
            version: "0.0.11".into(),
            current_version: "0.0.10".into(),
            date: None,
            notes: None,
            install: InstallKind::Itself,
        };
        let check = LastCheck::failed(
            CheckOutcome::Unreachable,
            None,
            &not_found(),
            Some(info.clone()),
            at(),
        );
        assert!(check.message.starts_with(UNREACHABLE), "{}", check.message);
        assert!(
            check
                .message
                .ends_with("Version 0.0.11 found earlier can still be installed."),
            "{}",
            check.message
        );
        assert_eq!(check.update, Some(info));
    }

    #[test]
    fn other_failures_keep_their_reason() {
        let error = tauri_plugin_updater::Error::TargetNotFound("windows-x86_64".into());
        let check = LastCheck::failed(failure_outcome(&error), None, &error, None, at());
        assert_eq!(check.outcome, CheckOutcome::Failed);
        assert!(check.message.starts_with("The update check failed: "));
        assert!(check.message.contains("windows-x86_64"));
        assert_eq!(
            failure_outcome(&tauri_plugin_updater::Error::EmptyEndpoints),
            CheckOutcome::Failed
        );
    }

    #[test]
    fn a_found_version_or_none_is_said_plainly() {
        let info = UpdateInfo {
            version: "0.0.11".into(),
            current_version: "0.0.10".into(),
            date: None,
            notes: None,
            install: InstallKind::Itself,
        };
        let found = LastCheck::found(Some(&info), at());
        assert_eq!(found.outcome, CheckOutcome::Available);
        assert_eq!(found.message, "Version 0.0.11 is available.");
        assert_eq!(found.update, Some(info));
        let none = LastCheck::found(None, at());
        assert_eq!(none.outcome, CheckOutcome::UpToDate);
        assert_eq!(none.message, UP_TO_DATE);
        assert_eq!(
            serde_json::to_value(&none).unwrap()["outcome"],
            json!("upToDate")
        );
    }

    #[test]
    fn the_last_check_is_kept_and_replaced() {
        let state = UpdaterState::default();
        assert_eq!(state.last_check(), None);
        let first = refused(Some(404));
        state.record(&first);
        assert_eq!(state.last_check(), Some(first));
        let second = LastCheck::found(None, at());
        state.record(&second);
        assert_eq!(state.last_check(), Some(second));
    }

    #[test]
    fn release_config_points_at_github_releases_over_https() {
        let conf: serde_json::Value =
            serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        let updater = &conf["plugins"]["updater"];
        assert!(
            updater["pubkey"].is_string(),
            "plugin init needs the pubkey field"
        );
        let endpoints = updater["endpoints"].as_array().unwrap();
        assert_eq!(
            endpoints,
            &[json!(
                "https://github.com/varun29ankuS/shodhRAG/releases/latest/download/latest.json"
            )]
        );
        assert_eq!(conf["version"], json!(env!("CARGO_PKG_VERSION")));
    }
}
