//! Google Drive in the app, read-only (see `shodh_rag::connectors::drive` for how it is
//! read).
//!
//! - **The build decides** whether there is one: Google knows Shodh by a client id and
//!   secret given when the app is built (`SHODH_GOOGLE_CLIENT_ID`,
//!   `SHODH_GOOGLE_CLIENT_SECRET`). A build without them says it has no Drive, and the
//!   page is not shown.
//! - **Sign-in** happens in the person's own browser, after the page has said what is read
//!   and where it goes. Only the refresh token is kept, in the system's credential store;
//!   it is never logged, never sent to the frontend and never written to a file.
//! - **Settings** (`connectors.drive` in `app_settings.json`, user-only): the account, and
//!   the folders and shared drives chosen. Nothing is read before something is chosen.
//! - **A sync** runs when the person chooses or presses Sync, when the page is opened and
//!   the last look is [`PATIENCE`] old, and now and then while the app is open.
//! - **Local-only mode** stops a sign-in and a sync, and nothing asks Google until it is
//!   off. What was read stays in the Library.
#![cfg_attr(clippy, deny(warnings))]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use shodh_rag::connectors::drive::api::{
    Choice, DriveApi, DriveError, Place, PlaceKind, Places, Session,
};
use shodh_rag::connectors::drive::kept::{Counts, FileState, Kept};
use shodh_rag::connectors::drive::oauth::{
    Client, Google, OAuth, OAuthError, SignIn, CONNECTIONS_URL, PATIENCE as SIGN_IN_PATIENCE,
};
use shodh_rag::connectors::drive::sync::{sweep, Progress, Report, Sync, SyncError};
use shodh_rag::connectors::drive::token::Refresh;
use shodh_rag::connectors::drive::{file_of, link_of, SPACE};
use shodh_rag::connectors::telegram::CancellationToken;
use shodh_rag::indexing::IndexingState;
use shodh_rag::RAGEngine;
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::sync::RwLock;

use super::slack::audit_change;
use crate::agent_tools::tauri_host::{library_changed_payload, LIBRARY_CHANGED_EVENT};
use crate::app_settings::{broadcast, AppSettings, SettingsError, SettingsStore};
use crate::audit_commands::AuditState;
use crate::rag_commands::RagState;
use crate::system_jobs::{SystemWork, WorkDone};

/// Emitted with the [`DriveStatus`] whenever it changes.
pub const DRIVE_STATUS_EVENT: &str = "connectors-drive-status";

/// Credential-store user of the sign-in (never a provider id).
const TOKEN_USER: &str = "google-drive-refresh-token";
/// How old the last look may be before opening the page looks again.
const PATIENCE: Duration = Duration::minutes(5);
const AFTER_START: Duration = Duration::minutes(3);
/// Between two looks while the app is open: when nothing changed, a few small requests.
const OFTEN: Duration = Duration::minutes(15);
/// Files named on the page when they are not in the Library.
const TROUBLE_SHOWN: usize = 50;
/// The most folders and shared drives that can be chosen one by one.
const MOST_PLACES: usize = 200;

const NO_DRIVE: &str = "This copy of Shodh has no Google Drive.";
const LOCAL_ONLY: &str = "Local-only mode is on.";

// ── Settings ────────────────────────────────────────────────────────

/// The signed-in Google account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DriveAccount {
    /// Google's id of the account within Drive.
    pub id: String,
    pub name: String,
    pub email: String,
    pub signed_in_at: DateTime<Utc>,
}

/// Whose Drive is connected, and what of it is in the Library. User-only.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DrivePrefs {
    pub account: Option<DriveAccount>,
    pub choice: Option<Choice>,
}

// ── Where the sign-in is kept ───────────────────────────────────────

/// Keeps one secret text. Blocking.
pub trait Vault: Send + std::marker::Sync {
    fn load(&self) -> Result<Option<String>, String>;
    fn store(&self, secret: &str) -> Result<(), String>;
    fn remove(&self) -> Result<(), String>;
}

/// The system's credential store.
struct SystemVault;

impl Vault for SystemVault {
    fn load(&self) -> Result<Option<String>, String> {
        crate::api_key_store::load_secret(TOKEN_USER)
    }
    fn store(&self, secret: &str) -> Result<(), String> {
        crate::api_key_store::store_secret(TOKEN_USER, secret)
    }
    fn remove(&self) -> Result<(), String> {
        crate::api_key_store::remove_secret(TOKEN_USER)
    }
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| e.to_string())?
}

// ── What the page shows ─────────────────────────────────────────────

/// Where the connection stands. The page shows one thing for each.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Stage {
    LocalOnly,
    SigningIn,
    NotSignedIn,
    /// Google does not take the sign-in any more.
    Reconnect,
    /// Signed in, and nothing chosen.
    Choose,
    Connected,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountView {
    pub name: String,
    pub email: String,
}

/// A file that is not in the Library, and why.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Trouble {
    pub name: String,
    pub source: String,
    pub reason: String,
}

/// What the page shows. Never a token.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DriveStatus {
    /// Whether this build has a Google Drive.
    pub available: bool,
    pub stage: Stage,
    pub account: Option<AccountView>,
    /// Why the last sign-in did not finish.
    pub sign_in_error: Option<String>,
    pub choice: Option<Choice>,
    pub counts: Counts,
    pub updated: Option<DateTime<Utc>>,
    /// Set while a sync runs.
    pub progress: Option<Progress>,
    pub problem: Option<String>,
    pub trouble: Vec<Trouble>,
    /// Chosen places that are not in Drive any more.
    pub gone: Vec<String>,
    /// Disconnected here, and Google could not be told: the person can do it there.
    pub still_allowed: bool,
    pub connections_url: &'static str,
}

fn stage(local_only: bool, signing_in: bool, refused: bool, prefs: &DrivePrefs) -> Stage {
    if local_only {
        Stage::LocalOnly
    } else if signing_in {
        Stage::SigningIn
    } else if prefs.account.is_none() {
        Stage::NotSignedIn
    } else if refused {
        Stage::Reconnect
    } else if prefs.choice.is_none() {
        Stage::Choose
    } else {
        Stage::Connected
    }
}

// ── The service ─────────────────────────────────────────────────────

#[derive(Default)]
struct Live {
    progress: Option<Progress>,
    problem: Option<String>,
    tried: Option<DateTime<Utc>>,
    /// The kept file, read once.
    kept: Option<Arc<Kept>>,
    refused: bool,
    sign_in_error: Option<String>,
    still_allowed: bool,
}

/// The API with the sign-in of the account.
struct Open {
    api: DriveApi,
    /// Set once the sign-in is given up: a token Google sends after that is not stored.
    closed: Arc<Mutex<bool>>,
}

/// Google Drive over one data folder, apart from the app's windows.
pub struct Service {
    data_dir: PathBuf,
    /// `None` in a build without a client.
    oauth: Option<OAuth>,
    vault: Arc<dyn Vault>,
    open: tokio::sync::Mutex<Option<Open>>,
    /// The sign-in waiting for the browser.
    signing_in: Mutex<Option<CancellationToken>>,
    /// One change of the account at a time.
    change: tokio::sync::Mutex<()>,
    /// One sync at a time; also held while the documents are taken out.
    turn: tokio::sync::Mutex<()>,
    live: Mutex<Live>,
    started: AtomicBool,
}

/// What a sync works on.
#[derive(Clone, Copy)]
pub struct Desk<'a> {
    pub rag: &'a RwLock<RAGEngine>,
    pub indexing: &'a IndexingState,
}

impl Service {
    /// Also deletes the files a crash left while they were read.
    pub fn new(data_dir: &Path, oauth: Option<OAuth>, vault: Arc<dyn Vault>) -> Self {
        let service = Self {
            data_dir: data_dir.to_path_buf(),
            oauth,
            vault,
            open: tokio::sync::Mutex::new(None),
            signing_in: Mutex::new(None),
            change: tokio::sync::Mutex::new(()),
            turn: tokio::sync::Mutex::new(()),
            live: Mutex::new(Live::default()),
            started: AtomicBool::new(false),
        };
        sweep(&service.passing());
        service
    }

    fn live(&self) -> MutexGuard<'_, Live> {
        self.live.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn signing_in(&self) -> MutexGuard<'_, Option<CancellationToken>> {
        self.signing_in.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn file(&self) -> PathBuf {
        self.data_dir.join("google-drive").join("files.json")
    }

    fn passing(&self) -> PathBuf {
        self.data_dir.join("google-drive").join("passing")
    }

    fn oauth(&self) -> Result<&OAuth, String> {
        self.oauth.as_ref().ok_or_else(|| NO_DRIVE.to_string())
    }

    async fn kept(&self) -> Arc<Kept> {
        let known = self.live().kept.clone();
        if let Some(kept) = known {
            return kept;
        }
        let file = self.file();
        let read = tokio::task::spawn_blocking(move || Kept::load(&file)).await;
        let kept = Arc::new(read.unwrap_or_default());
        self.live().kept = Some(kept.clone());
        kept
    }

    async fn settings(&self) -> Result<AppSettings, String> {
        let store = SettingsStore::in_dir(&self.data_dir);
        blocking(move || store.load().map_err(|e| e.to_string())).await
    }

    async fn save(
        &self,
        change: impl FnOnce(&mut DrivePrefs) + Send + 'static,
    ) -> Result<AppSettings, String> {
        let store = SettingsStore::in_dir(&self.data_dir);
        blocking(move || {
            store
                .update(|s| {
                    change(&mut s.connectors.drive);
                    Ok::<_, SettingsError>(())
                })
                .map(|(settings, ())| settings)
                .map_err(|e| e.to_string())
        })
        .await
    }

    /// The settings, when Google may be asked at all.
    async fn allowed(&self) -> Result<AppSettings, String> {
        self.oauth()?;
        let settings = self.settings().await?;
        if settings.policy.local_only {
            return Err(LOCAL_ONLY.to_string());
        }
        Ok(settings)
    }

    pub async fn status(&self) -> Result<DriveStatus, String> {
        let settings = self.settings().await?;
        let prefs = settings.connectors.drive;
        let kept = self.kept().await;
        let trouble = kept
            .files
            .iter()
            .filter_map(|(id, file)| match &file.state {
                FileState::Skipped { reason } | FileState::Failed { reason } => Some(Trouble {
                    name: file.name.clone(),
                    source: shodh_rag::connectors::drive::source_of(id),
                    reason: reason.clone(),
                }),
                FileState::Read | FileState::Waiting => None,
            })
            .take(TROUBLE_SHOWN)
            .collect();
        let signing_in = self.signing_in().is_some();
        let live = self.live();
        Ok(DriveStatus {
            available: self.oauth.is_some(),
            stage: stage(settings.policy.local_only, signing_in, live.refused, &prefs),
            account: prefs.account.map(|account| AccountView {
                name: account.name,
                email: account.email,
            }),
            sign_in_error: live.sign_in_error.clone(),
            choice: prefs.choice,
            counts: kept.counts(),
            updated: kept.updated,
            progress: live.progress.clone(),
            problem: live.problem.clone(),
            trouble,
            gone: kept.gone.clone(),
            still_allowed: live.still_allowed,
            connections_url: CONNECTIONS_URL,
        })
    }

    // ── The sign-in ─────────────────────────────────────────────────

    /// Opens the port for the browser and gives the page to show. A sign-in that was
    /// waiting ends.
    async fn begin(&self) -> Result<(SignIn, CancellationToken), String> {
        self.allowed().await?;
        self.cancel_sign_in();
        let sign_in = self.oauth()?.begin().await.map_err(|e| e.to_string())?;
        let stop = CancellationToken::new();
        *self.signing_in() = Some(stop.clone());
        let mut live = self.live();
        live.sign_in_error = None;
        live.still_allowed = false;
        drop(live);
        Ok((sign_in, stop))
    }

    fn cancel_sign_in(&self) {
        if let Some(stop) = self.signing_in().take() {
            stop.cancel();
        }
    }

    /// Waits for the browser and keeps what it brings. `None` when the sign-in was
    /// cancelled or another took its place, which has the page now.
    async fn finish(
        &self,
        sign_in: SignIn,
        stop: &CancellationToken,
        desk: Desk<'_>,
    ) -> Option<Result<AppSettings, String>> {
        let done = match self.oauth() {
            Ok(oauth) => match oauth.finish(sign_in, stop, SIGN_IN_PATIENCE).await {
                Ok(granted) => {
                    let closed = Arc::new(Mutex::new(false));
                    let on_new = self.store_new(closed.clone());
                    let session = Session::granted(oauth.clone(), granted, on_new);
                    match DriveApi::new(Arc::new(session)) {
                        Ok(api) => self.keep(Open { api, closed }, stop, desk).await,
                        Err(e) => Err(e),
                    }
                }
                Err(e) => Err(e.to_string()),
            },
            Err(e) => Err(e),
        };
        if !stop.is_cancelled() {
            *self.signing_in() = None;
            self.live().sign_in_error = done.as_ref().err().cloned();
        } else if done.is_err() {
            return None;
        }
        Some(done)
    }

    /// Keeps a sign-in Google granted: the token in the vault, the account in the settings.
    /// Another account than before starts with nothing chosen and nothing read.
    async fn keep(
        &self,
        open: Open,
        stop: &CancellationToken,
        desk: Desk<'_>,
    ) -> Result<AppSettings, String> {
        let kept = async {
            let user = open.api.user().await.map_err(|e| e.to_string())?;
            let _change = self.change.lock().await;
            // Also when Local-only mode was switched on in the meantime.
            let settings = self.allowed().await?;
            if stop.is_cancelled() {
                return Err(OAuthError::Cancelled.to_string());
            }
            let before = settings.connectors.drive.account;
            let other = before.is_some_and(|before| before.id != user.permission_id);
            // The place of the old sign-in, so nothing of it is used from here on.
            let _turn = self.stop_syncing(desk.indexing).await;
            if other {
                self.forget(desk.rag).await?;
                if let Some(old) = self.saved_token().await.unwrap_or_default() {
                    self.give_back(&old).await;
                }
            }
            let token = open.api.session().refresh_token().await;
            let vault = self.vault.clone();
            blocking(move || vault.store(token.secret())).await?;
            let account = DriveAccount {
                id: user.permission_id,
                name: user.display_name,
                email: user.email_address,
                signed_in_at: Utc::now(),
            };
            let settings = self
                .save(move |prefs| {
                    if other {
                        prefs.choice = None;
                    }
                    prefs.account = Some(account);
                })
                .await?;
            Ok(settings)
        }
        .await;
        match kept {
            Ok(settings) => {
                self.close().await;
                *self.open.lock().await = Some(open);
                let mut live = self.live();
                live.refused = false;
                live.problem = None;
                live.tried = None;
                Ok(settings)
            }
            Err(e) => {
                // Not kept here, so not left with Google either.
                let token = open.api.session().refresh_token().await;
                self.give_back(&token).await;
                Err(e)
            }
        }
    }

    /// Stores a refresh token Google sends in place of the one there is.
    fn store_new(
        &self,
        closed: Arc<Mutex<bool>>,
    ) -> Box<dyn Fn(&Refresh) + Send + std::marker::Sync> {
        let vault = self.vault.clone();
        Box::new(move |new| {
            let closed = closed.lock().unwrap_or_else(|e| e.into_inner());
            if *closed {
                return;
            }
            if let Err(error) = vault.store(new.secret()) {
                tracing::warn!(target: "shodh::drive", %error, "Google's new sign-in could not be stored");
            }
        })
    }

    async fn saved_token(&self) -> Result<Option<Refresh>, String> {
        let vault = self.vault.clone();
        let saved = blocking(move || vault.load()).await?;
        // One that cannot be read is no sign-in.
        Ok(saved.and_then(|text| Refresh::new(&text).ok()))
    }

    /// Whether Google took the sign-in back.
    async fn give_back(&self, token: &Refresh) -> bool {
        let Ok(oauth) = self.oauth() else {
            return false;
        };
        match oauth.revoke(token).await {
            Ok(()) => true,
            Err(error) => {
                tracing::warn!(target: "shodh::drive", %error, "a sign-in was not given back to Google");
                false
            }
        }
    }

    /// Ends the use of the sign-in in memory.
    async fn close(&self) {
        if let Some(open) = self.open.lock().await.take() {
            *open.closed.lock().unwrap_or_else(|e| e.into_inner()) = true;
        }
    }

    /// The API, signed in. The caller has checked that Google may be asked.
    async fn api(&self) -> Result<DriveApi, SyncError> {
        let mut open = self.open.lock().await;
        if let Some(open) = &*open {
            return Ok(open.api.clone());
        }
        let saved = self.saved_token().await.map_err(SyncError::Index)?;
        let refresh = saved.ok_or(SyncError::Drive(DriveError::Reconnect))?;
        let closed = Arc::new(Mutex::new(false));
        let oauth = self.oauth().map_err(SyncError::Index)?.clone();
        let session = Session::new(oauth, refresh, self.store_new(closed.clone()));
        let api = DriveApi::new(Arc::new(session)).map_err(SyncError::Index)?;
        *open = Some(Open {
            api: api.clone(),
            closed,
        });
        Ok(api)
    }

    /// `error` in words; one that ends the sign-in is remembered as that.
    fn tell(&self, error: &DriveError) -> String {
        if *error == DriveError::Reconnect {
            self.live().refused = true;
        }
        error.to_string()
    }

    /// Signs out: everything of Drive leaves the Library, the sign-in leaves this
    /// computer, and Google is told. Nothing in Drive changes. Every step can be done
    /// again when a later one fails.
    async fn disconnect(&self, desk: Desk<'_>) -> Result<(AppSettings, bool), String> {
        self.cancel_sign_in();
        let _change = self.change.lock().await;
        let _turn = self.stop_syncing(desk.indexing).await;
        self.forget(desk.rag).await?;
        let token = self.saved_token().await?;
        self.close().await;
        let vault = self.vault.clone();
        blocking(move || vault.remove()).await?;
        let settings = self.save(|prefs| *prefs = DrivePrefs::default()).await?;
        let revoked = match token {
            Some(_) if settings.policy.local_only => false,
            Some(token) => self.give_back(&token).await,
            // Nothing of it was left here to give back.
            None => false,
        };
        *self.live() = Live {
            still_allowed: !revoked,
            ..Live::default()
        };
        Ok((settings, revoked))
    }

    // ── Choosing ────────────────────────────────────────────────────

    async fn places(&self) -> Result<Places, String> {
        self.allowed().await?;
        let api = self.api().await.map_err(|e| self.words(&e))?;
        api.places().await.map_err(|e| self.tell(&e))
    }

    async fn folders(&self, place: &Place) -> Result<Vec<Place>, String> {
        if !place.is_sound() {
            return Err("That is not a folder in Google Drive.".to_string());
        }
        self.allowed().await?;
        let api = self.api().await.map_err(|e| self.words(&e))?;
        api.folders_in(place).await.map_err(|e| self.tell(&e))
    }

    fn words(&self, error: &SyncError) -> String {
        match error {
            SyncError::Drive(error) => self.tell(error),
            other => other.to_string(),
        }
    }

    async fn choose(&self, choice: Choice) -> Result<AppSettings, String> {
        if let Choice::Places(places) = &choice {
            if places.is_empty() {
                return Err("Choose a folder or a shared drive.".to_string());
            }
            if places.len() > MOST_PLACES || !places.iter().all(Place::is_sound) {
                return Err("That cannot be chosen.".to_string());
            }
        }
        let _change = self.change.lock().await;
        if self.settings().await?.connectors.drive.account.is_none() {
            return Err(DriveError::Reconnect.to_string());
        }
        self.save(move |prefs| prefs.choice = Some(choice)).await
    }

    // ── Syncing ─────────────────────────────────────────────────────

    /// Bring the Library in line with Drive. `None` when there is nothing to do: nothing
    /// chosen, not allowed, looked at less than `patience` ago, or being done already.
    async fn sync(
        &self,
        desk: Desk<'_>,
        patience: Duration,
        retry: bool,
        tell: &(dyn Fn() + Send + std::marker::Sync),
    ) -> Option<Result<Report, SyncError>> {
        let _turn = self.turn.try_lock().ok()?;
        // Before the settings are read: Local-only mode switched on after that stops it.
        let run = desk.indexing.begin_run(SPACE)?;
        let now = Utc::now();
        {
            let live = self.live();
            if live.refused || live.tried.is_some_and(|tried| tried + patience > now) {
                return None;
            }
        }
        let prefs = self.allowed().await.ok()?.connectors.drive;
        let (account, choice) = (prefs.account?, prefs.choice?);
        {
            let mut live = self.live();
            live.tried = Some(now);
            live.progress = Some(Progress {
                done: 0,
                total: 0,
                title: String::new(),
            });
        }
        tell();
        let progress = |progress: Progress| {
            self.live().progress = Some(progress);
            tell();
        };
        let result = match self.api().await {
            Ok(api) => {
                Sync {
                    api: &api,
                    rag: desk.rag,
                    run: &run,
                    file: &self.file(),
                    passing: &self.passing(),
                    account: &account.id,
                    choice: &choice,
                    retry,
                    progress: &progress,
                }
                .run()
                .await
            }
            Err(e) => Err(e),
        };
        let problem = match &result {
            Ok(_) | Err(SyncError::Stopped) => None,
            Err(e) => Some(self.words(e)),
        };
        {
            let mut live = self.live();
            live.progress = None;
            live.kept = None;
            live.problem = problem;
        }
        tell();
        Some(result)
    }

    /// Stops the sync under way; none starts while the guard is held.
    async fn stop_syncing(&self, indexing: &IndexingState) -> tokio::sync::MutexGuard<'_, ()> {
        loop {
            // Again each time: a sync may have begun after the last.
            indexing.cancel_source(SPACE);
            let wait = std::time::Duration::from_millis(200);
            if let Ok(turn) = tokio::time::timeout(wait, self.turn.lock()).await {
                return turn;
            }
        }
    }

    /// Takes everything of Drive out of the Library and forgets what was seen of it. The
    /// caller holds the turn.
    async fn forget(&self, rag: &RwLock<RAGEngine>) -> Result<(), String> {
        rag.write()
            .await
            .delete_by_space_id(SPACE)
            .await
            .map_err(|e| format!("{e:#}"))?;
        let (file, passing) = (self.file(), self.passing());
        blocking(move || {
            sweep(&passing);
            match std::fs::remove_file(file) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
                _ => Ok(()),
            }
        })
        .await?;
        self.live().kept = None;
        Ok(())
    }

    /// Whether there is anything to sync.
    async fn connected(&self) -> bool {
        self.oauth.is_some()
            && self.settings().await.is_ok_and(|settings| {
                let prefs = settings.connectors.drive;
                prefs.account.is_some() && prefs.choice.is_some()
            })
    }

    /// The page of an indexed file, at Google.
    async fn link(&self, source: &str) -> Result<String, String> {
        let id = file_of(source).ok_or("That is not a file in Google Drive.")?;
        let kept = self.kept().await;
        let given = kept.files.get(id).map(|file| file.link.as_str());
        Ok(link_of(id, given))
    }
}

// ── In the app ──────────────────────────────────────────────────────

/// Managed state.
pub struct DriveState(Arc<Service>);

impl DriveState {
    pub fn new(data_dir: &Path) -> Result<Self, String> {
        // Not in the repository: a release is built with them (release.yml).
        let client = Client::new(
            option_env!("SHODH_GOOGLE_CLIENT_ID"),
            option_env!("SHODH_GOOGLE_CLIENT_SECRET"),
        );
        let oauth = match client {
            Some(client) => Some(OAuth::new(client, Google::real()?)?),
            None => None,
        };
        let service = Service::new(data_dir, oauth, Arc::new(SystemVault));
        Ok(Self(Arc::new(service)))
    }
}

fn service(app: &AppHandle) -> Option<Arc<Service>> {
    app.try_state::<DriveState>().map(|state| state.0.clone())
}

async fn emit_status(app: &AppHandle, service: &Service) {
    match service.status().await {
        Ok(status) => {
            if let Err(e) = app.emit(DRIVE_STATUS_EVENT, status) {
                tracing::warn!("Failed to emit {DRIVE_STATUS_EVENT}: {e}");
            }
        }
        Err(e) => {
            tracing::warn!(target: "shodh::drive", error = %e, "Google Drive's status could not be read")
        }
    }
}

fn library_changed(app: &AppHandle) {
    if let Err(e) = app.emit(LIBRARY_CHANGED_EVENT, library_changed_payload(SPACE)) {
        tracing::warn!("Failed to emit {LIBRARY_CHANGED_EVENT}: {e}");
    }
}

/// Local-only mode switched on stops a sign-in and a sync in progress.
pub fn settings_changed(app: &AppHandle, settings: &AppSettings) {
    let Some(service) = service(app).filter(|service| service.oauth.is_some()) else {
        return;
    };
    if settings.policy.local_only {
        service.cancel_sign_in();
        if let Some(indexing) = app.try_state::<IndexingState>() {
            indexing.cancel_source(SPACE);
        }
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move { emit_status(&app, &service).await });
}

/// One sync in the app, with everything that hears of it.
async fn sync(app: &AppHandle, patience: Duration, retry: bool) {
    let Some(service) = service(app) else {
        return;
    };
    if !service.connected().await {
        return;
    }
    // One status at a time, and always one after the last change.
    let changes = Arc::new(tokio::sync::Notify::new());
    let teller = {
        let (app, service, heard) = (app.clone(), service.clone(), changes.clone());
        tauri::async_runtime::spawn(async move {
            loop {
                heard.notified().await;
                emit_status(&app, &service).await;
                tokio::time::sleep(std::time::Duration::from_millis(250)).await;
            }
        })
    };
    let rag = app.state::<RagState>().rag.clone();
    let indexing = app.state::<IndexingState>();
    let desk = Desk {
        rag: &rag,
        indexing: &indexing,
    };
    let done = service
        .sync(desk, patience, retry, &|| changes.notify_one())
        .await;
    teller.abort();
    emit_status(app, &service).await;
    match done {
        Some(Ok(report)) => {
            if report.files + report.removed > 0 {
                library_changed(app);
            }
        }
        Some(Err(e)) => {
            // What was read before it stopped is in the Library.
            library_changed(app);
            tracing::info!(target: "shodh::drive", reason = %e, "Google Drive was not synced");
        }
        None => {}
    }
}

/// Looking at Drive now and then ([`SystemWork::GoogleDrive`]).
pub async fn system_plan(app: &AppHandle) -> WorkDone {
    let Some(service) = service(app) else {
        return WorkDone::nothing(None);
    };
    if !service.connected().await {
        return WorkDone::nothing(None);
    }
    if !service.started.swap(true, Ordering::SeqCst) {
        return WorkDone::nothing(Some(Utc::now() + AFTER_START));
    }
    sync(app, PATIENCE, false).await;
    WorkDone::nothing(Some(Utc::now() + OFTEN))
}

/// Sync as soon as the one under way has stopped.
fn sync_afresh(app: &AppHandle, service: Arc<Service>) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        drop(service.turn.lock().await);
        service.live().tried = None;
        sync(&app, Duration::zero(), false).await;
        crate::engine_commands::due_now(&app, SystemWork::GoogleDrive);
    });
}

#[tauri::command]
pub async fn drive_status(state: State<'_, DriveState>) -> Result<DriveStatus, String> {
    state.0.status().await
}

/// Opens Google's sign-in page in the person's browser, and waits for them in the
/// background. The page has told them what is read before this is called. User-only.
#[tauri::command]
pub async fn drive_sign_in(
    app: AppHandle,
    state: State<'_, DriveState>,
) -> Result<DriveStatus, String> {
    use tauri_plugin_opener::OpenerExt;
    let service = state.0.clone();
    let (sign_in, stop) = service.begin().await?;
    if let Err(e) = app.opener().open_url(sign_in.address(), None::<&str>) {
        service.cancel_sign_in();
        return Err(format!("The browser could not be opened: {e}"));
    }
    let waiting = app.clone();
    tauri::async_runtime::spawn(async move {
        let (app, service) = (waiting, service);
        let rag = app.state::<RagState>().rag.clone();
        let indexing = app.state::<IndexingState>();
        let desk = Desk {
            rag: &rag,
            indexing: &indexing,
        };
        match service.finish(sign_in, &stop, desk).await {
            Some(Ok(settings)) => {
                audit_change(&app.state::<AuditState>(), "drive_sign_in", json!({}));
                broadcast(&app, &settings);
                library_changed(&app);
                sync_afresh(&app, service.clone());
            }
            Some(Err(error)) => {
                tracing::warn!(target: "shodh::drive", %error, "Google sign-in did not finish");
            }
            None => {}
        }
        emit_status(&app, &service).await;
    });
    state.0.status().await
}

#[tauri::command]
pub async fn drive_sign_in_cancel(state: State<'_, DriveState>) -> Result<DriveStatus, String> {
    state.0.cancel_sign_in();
    state.0.status().await
}

/// My Drive, the folders shared with the person and their shared drives.
#[tauri::command]
pub async fn drive_places(state: State<'_, DriveState>) -> Result<Places, String> {
    state.0.places().await
}

/// The folders right inside a folder or shared drive.
#[tauri::command]
pub async fn drive_folders(
    state: State<'_, DriveState>,
    place: Place,
) -> Result<Vec<Place>, String> {
    state.0.folders(&place).await
}

/// Have what is in these folders and shared drives in the Library, and nothing else of
/// Drive. User-only.
#[tauri::command]
pub async fn drive_choose(
    app: AppHandle,
    state: State<'_, DriveState>,
    audit: State<'_, AuditState>,
    choice: Choice,
) -> Result<DriveStatus, String> {
    let count = |kind: PlaceKind| match &choice {
        Choice::Everything => 0,
        Choice::Places(places) => places.iter().filter(|p| p.kind == kind).count(),
    };
    let chosen = json!({
        "everything": choice == Choice::Everything,
        "folders": count(PlaceKind::Folder),
        "drives": count(PlaceKind::Drive),
    });
    let settings = state.0.choose(choice).await?;
    audit_change(&audit, "drive_choose", chosen);
    broadcast(&app, &settings);
    // A sync of the old choice stops, and the new one takes its place.
    app.state::<IndexingState>().cancel_source(SPACE);
    sync_afresh(&app, state.0.clone());
    state.0.status().await
}

/// Look at Drive: `now` when the person asks, else only when the last look is old.
#[tauri::command]
pub async fn drive_sync(
    app: AppHandle,
    state: State<'_, DriveState>,
    now: bool,
) -> Result<DriveStatus, String> {
    let patience = if now { Duration::zero() } else { PATIENCE };
    tauri::async_runtime::spawn(async move { sync(&app, patience, now).await });
    state.0.status().await
}

/// Take Drive's files out of the Library, delete the sign-in and tell Google. User-only.
#[tauri::command]
pub async fn drive_disconnect(
    app: AppHandle,
    state: State<'_, DriveState>,
    rag: State<'_, RagState>,
    indexing: State<'_, IndexingState>,
    audit: State<'_, AuditState>,
) -> Result<DriveStatus, String> {
    let desk = Desk {
        rag: &rag.rag,
        indexing: &indexing,
    };
    let (settings, revoked) = state.0.disconnect(desk).await?;
    audit_change(&audit, "drive_disconnect", json!({ "revoked": revoked }));
    broadcast(&app, &settings);
    library_changed(&app);
    state.0.status().await
}

/// Show an indexed file at Google. Only a page of Google's is opened.
#[tauri::command]
pub async fn drive_open(
    app: AppHandle,
    state: State<'_, DriveState>,
    source: String,
) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;
    let link = state.0.link(&source).await?;
    app.opener()
        .open_url(link, None::<&str>)
        .map_err(|e| format!("Google Drive could not be opened: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use shodh_rag::connectors::drive::testing::{folder, visit, FakeGoogle, REFRESH, ROOT};

    /// A credential store of the test's own.
    #[derive(Default)]
    struct TestVault {
        secret: Mutex<Option<String>>,
        stuck: AtomicBool,
    }

    impl TestVault {
        fn secret(&self) -> MutexGuard<'_, Option<String>> {
            self.secret.lock().unwrap_or_else(|e| e.into_inner())
        }
    }

    impl Vault for TestVault {
        fn load(&self) -> Result<Option<String>, String> {
            Ok(self.secret().clone())
        }
        fn store(&self, secret: &str) -> Result<(), String> {
            *self.secret() = Some(secret.to_string());
            Ok(())
        }
        fn remove(&self) -> Result<(), String> {
            if self.stuck.load(Ordering::SeqCst) {
                return Err("locked".to_string());
            }
            *self.secret() = None;
            Ok(())
        }
    }

    struct Rig {
        google: FakeGoogle,
        vault: Arc<TestVault>,
        service: Service,
        rag: RwLock<RAGEngine>,
        indexing: IndexingState,
        dir: tempfile::TempDir,
    }

    impl Rig {
        async fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let rag = crate::agent_tools::testing::engine_with_search_models(dir.path()).await;
            let google = FakeGoogle::open().await;
            {
                let mut world = google.world();
                world.put(folder("papers", "Papers", ROOT));
                world.write("one", "One.txt", "papers", "The harbour opens at six.");
            }
            let vault = Arc::new(TestVault::default());
            Self {
                service: Service::new(dir.path(), Some(google.oauth()), vault.clone()),
                vault,
                google,
                rag: RwLock::new(rag),
                indexing: IndexingState::default(),
                dir,
            }
        }

        fn desk(&self) -> Desk<'_> {
            Desk {
                rag: &self.rag,
                indexing: &self.indexing,
            }
        }

        async fn sign_in(&self) -> Option<Result<AppSettings, String>> {
            let (sign_in, stop) = self.service.begin().await.unwrap();
            assert_eq!(self.stage().await, Stage::SigningIn);
            let back = self.google.allow(sign_in.address());
            let finish = self.service.finish(sign_in, &stop, self.desk());
            tokio::join!(finish, visit(&back)).0
        }

        async fn connect(&self) {
            self.sign_in().await.unwrap().unwrap();
            self.service.choose(papers()).await.unwrap();
            let done = self.sync().await.unwrap().unwrap();
            assert_eq!(done.files, 1);
        }

        async fn sync(&self) -> Option<Result<Report, SyncError>> {
            let now = Duration::zero();
            self.service.sync(self.desk(), now, true, &|| {}).await
        }

        async fn stage(&self) -> Stage {
            self.service.status().await.unwrap().stage
        }

        async fn documents(&self) -> usize {
            let rows = self.rag.read().await.document_sources().await;
            rows.unwrap().len()
        }

        async fn local_only(&self, on: bool) {
            let store = SettingsStore::in_dir(self.dir.path());
            store
                .update(|s| {
                    s.policy.local_only = on;
                    Ok::<_, SettingsError>(())
                })
                .unwrap();
        }
    }

    fn papers() -> Choice {
        Choice::Places(vec![Place {
            kind: PlaceKind::Folder,
            id: "papers".into(),
            name: "Papers".into(),
            drive: None,
        }])
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn signing_in_choosing_syncing_and_disconnecting() {
        let rig = Rig::new().await;
        assert_eq!(rig.stage().await, Stage::NotSignedIn);
        rig.sign_in().await.unwrap().unwrap();
        assert_eq!(rig.vault.secret().as_deref(), Some(REFRESH));
        assert_eq!(rig.stage().await, Stage::Choose);
        assert!(rig.sync().await.is_none(), "nothing is chosen by itself");
        assert_eq!(rig.documents().await, 0);

        let places = rig.service.places().await.unwrap();
        let inside = rig.service.folders(&places.mine).await.unwrap();
        assert_eq!(inside[0].name, "Papers");
        assert!(rig.service.choose(Choice::Places(vec![])).await.is_err());
        rig.service.choose(papers()).await.unwrap();
        assert_eq!(rig.sync().await.unwrap().unwrap().files, 1);
        let status = rig.service.status().await.unwrap();
        assert_eq!(status.stage, Stage::Connected);
        assert_eq!((status.counts.files, status.counts.read), (1, 1));
        assert!(status.updated.is_some() && status.problem.is_none());
        let source = "gdrive://file/one";
        assert_eq!(
            rig.service.link(source).await.unwrap(),
            "https://drive.google.com/file/d/one/view"
        );
        assert!(rig.service.link("C:/a.txt").await.is_err());
        // Looked at just now: not again unless asked.
        let again = rig.service.sync(rig.desk(), PATIENCE, false, &|| {}).await;
        assert!(again.is_none());

        // The secret is in the vault and nowhere else.
        let settings = std::fs::read_to_string(rig.dir.path().join("app_settings.json")).unwrap();
        let kept = std::fs::read_to_string(rig.service.file()).unwrap();
        let shown = serde_json::to_string(&status).unwrap();
        for text in [&settings, &kept, &shown] {
            assert!(!text.contains("refresh-first") && !text.contains("ya29."));
        }

        let (settings, revoked) = rig.service.disconnect(rig.desk()).await.unwrap();
        assert!(revoked);
        assert_eq!(settings.connectors.drive, DrivePrefs::default());
        assert_eq!(rig.google.world().revoked, [REFRESH]);
        assert!(rig.vault.secret().is_none());
        assert_eq!(rig.documents().await, 0);
        assert!(!rig.service.file().exists());
        let status = rig.service.status().await.unwrap();
        assert_eq!(status.stage, Stage::NotSignedIn);
        assert!(!status.still_allowed);
        assert!(rig.sync().await.is_none());
        let requests = rig.google.requests();
        let drive = requests.iter().filter(|r| r.contains("/drive/v3/"));
        assert!(drive.clone().count() > 0);
        assert!(drive.into_iter().all(|r| r.starts_with("GET ")));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_sign_in_google_ended_is_shown_and_signing_in_again_goes_on() {
        let rig = Rig::new().await;
        rig.connect().await;
        // As after a restart: the token comes from the vault.
        rig.service.close().await;
        rig.google.world().refresh = None;
        assert!(rig.sync().await.unwrap().is_err());
        let status = rig.service.status().await.unwrap();
        assert_eq!(status.stage, Stage::Reconnect);
        assert!(status.problem.is_some());
        assert_eq!(rig.documents().await, 1, "what was read stays");
        rig.google.requests();
        assert!(rig.sync().await.is_none());
        assert!(
            rig.google.requests().is_empty(),
            "Google is not asked again"
        );

        rig.sign_in().await.unwrap().unwrap();
        assert_eq!(rig.stage().await, Stage::Connected, "the choice is kept");
        assert!(rig.sync().await.unwrap().is_ok());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn another_account_starts_with_nothing() {
        let rig = Rig::new().await;
        rig.connect().await;
        rig.google.world().account = "account-2".into();
        rig.sign_in().await.unwrap().unwrap();
        assert_eq!(rig.stage().await, Stage::Choose);
        assert_eq!(rig.documents().await, 0);
        assert!(!rig.service.file().exists());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn local_only_mode_asks_google_nothing() {
        let rig = Rig::new().await;
        rig.connect().await;
        rig.google.requests();
        rig.local_only(true).await;
        assert_eq!(rig.stage().await, Stage::LocalOnly);
        assert!(rig.sync().await.is_none());
        assert!(rig.service.begin().await.is_err());
        assert!(rig.service.places().await.is_err());
        assert_eq!(rig.documents().await, 1, "what was read stays");
        // Disconnecting works, and says that Google was not told.
        let (_, revoked) = rig.service.disconnect(rig.desk()).await.unwrap();
        assert!(!revoked);
        assert!(rig.service.status().await.unwrap().still_allowed);
        assert!(rig.vault.secret().is_none());
        assert_eq!(rig.documents().await, 0);
        assert!(rig.google.requests().is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn local_only_mode_during_a_sign_in_keeps_nothing() {
        let rig = Rig::new().await;
        let (sign_in, stop) = rig.service.begin().await.unwrap();
        let back = rig.google.allow(sign_in.address());
        rig.local_only(true).await;
        let finish = rig.service.finish(sign_in, &stop, rig.desk());
        let (done, _) = tokio::join!(finish, visit(&back));
        assert!(done.unwrap().is_err());
        assert!(rig.vault.secret().is_none());
        assert_eq!(rig.google.world().revoked, [REFRESH]);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_second_sign_in_takes_the_place_of_the_first() {
        let rig = Rig::new().await;
        let (first, stop) = rig.service.begin().await.unwrap();
        let (_second, _) = rig.service.begin().await.unwrap();
        assert!(rig.service.finish(first, &stop, rig.desk()).await.is_none());
        assert_eq!(rig.stage().await, Stage::SigningIn, "the second waits");
        rig.service.cancel_sign_in();
        let status = rig.service.status().await.unwrap();
        assert_eq!(status.stage, Stage::NotSignedIn);
        assert!(status.sign_in_error.is_none());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_token_that_cannot_be_deleted_is_not_called_gone() {
        let rig = Rig::new().await;
        rig.connect().await;
        rig.vault.stuck.store(true, Ordering::SeqCst);
        assert!(rig.service.disconnect(rig.desk()).await.is_err());
        assert_ne!(
            rig.stage().await,
            Stage::NotSignedIn,
            "it can be tried again"
        );
        rig.vault.stuck.store(false, Ordering::SeqCst);
        rig.service.disconnect(rig.desk()).await.unwrap();
        assert!(rig.vault.secret().is_none());
    }

    #[tokio::test]
    async fn a_build_without_a_client_has_no_drive() {
        let dir = tempfile::tempdir().unwrap();
        let left = dir.path().join("google-drive/passing/0f/Plan.txt");
        std::fs::create_dir_all(left.parent().unwrap()).unwrap();
        std::fs::write(&left, "left by a crash").unwrap();
        let service = Service::new(dir.path(), None, Arc::new(TestVault::default()));
        assert!(!left.exists());
        assert!(!service.status().await.unwrap().available);
        assert!(service.begin().await.is_err());
        assert!(service.places().await.is_err());
        assert!(!service.connected().await);
    }
}
