//! The library, shared with other AI apps on this computer (Settings → Tools &
//! connections, "Library sharing"): the app's side of [`shodh_rag::library_mcp`].
//!
//! - **Off until the person turns it on**, and then only the workspaces they picked.
//!   What is shared is read from the settings and the workspace store for every
//!   request, so a workspace unpicked, archived or deleted is out at once.
//! - **Never in Local-only mode**: the other app may send what it reads to a cloud
//!   model, and Shodh cannot see whether it does.
//! - **Nothing listens until the window is up** ([`window_ready`]), and nothing at all
//!   while sharing is off.
//! - **Activity.** Every request is recorded (`library_request` events) with the other
//!   app's name for itself, the tool and how it ended; never the question or a path.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use shodh_rag::audit::{AuditEventType, AuditLog, AuditQuery, AuditRecord, AuditRow};
use shodh_rag::library_mcp::endpoint::Endpoint;
use shodh_rag::library_mcp::library::Outcome;
use shodh_rag::library_mcp::server::{Activity, LibraryHost, Server, SharedScope};
use shodh_rag::library_mcp::BRIDGE_ARG;
use shodh_rag::RAGEngine;
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::sync::{Mutex as AsyncMutex, Notify, RwLock};

use crate::app_settings::{AppSettings, SettingsStore};
use crate::audit_commands::AuditState;
use crate::profile::{Profile, DATA_DIR_ENV};
use crate::rag_commands::RagState;
use crate::workspace_commands::{answer_sources, WorkspaceState};

/// Sent to the window when sharing starts or stops, or another app asks something.
pub const LIBRARY_SHARING_EVENT: &str = "library_sharing_changed";

/// How long the window may take to report itself ready before sharing starts anyway (a
/// start-up step that failed must not leave the switch on and nothing listening).
const WINDOW_WAIT: Duration = Duration::from_secs(60);
/// Most workspaces one person can share, and the longest id accepted.
const MAX_WORKSPACES: usize = 200;
const MAX_ID_CHARS: usize = 200;
/// Requests read back to list the apps that connected, and how many apps are listed.
const APP_ROWS: u32 = 500;
const MAX_APPS: usize = 6;
/// The name other apps list Shodh under.
const SERVER_NAME: &str = "shodh";

const OFF: &str = "Library sharing is off in Shodh. Ask the user to turn it on in Settings, \
                   Tools & connections.";
const LOCAL_ONLY: &str =
    "Shodh is in Local-only mode, so it shares nothing with other apps. Only the user can change \
     that, in Settings, Privacy.";
const NONE_PICKED: &str = "No workspace is shared. Ask the user to pick one in Shodh: Settings, \
                           Tools & connections, Library sharing.";
const UNAVAILABLE: &str = "Shodh could not read what is shared. Ask the user to restart Shodh.";

/// What the person shares with other AI apps (`app_settings.json`, `librarySharing`).
/// User-only: the agent's settings tools refuse it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LibrarySharingPrefs {
    pub enabled: bool,
    /// The ids of the workspaces shared.
    pub workspaces: Vec<String>,
}

/// Whether anything may be shared, or why not (words for the other app).
fn allowed(settings: &AppSettings) -> Result<(), &'static str> {
    if !settings.library_sharing.enabled {
        Err(OFF)
    } else if settings.policy.local_only {
        Err(LOCAL_ONLY)
    } else {
        Ok(())
    }
}

/// What is shared right now: the picked workspaces that still exist and are not
/// archived, as the sources and files an answer in them would search.
async fn scope(data_dir: &Path, workspaces: &WorkspaceState) -> Result<SharedScope, String> {
    let settings = SettingsStore::in_dir(data_dir).load().map_err(|e| {
        tracing::warn!(target: "shodh::library_mcp", error = %e, "the settings could not be read");
        UNAVAILABLE.to_string()
    })?;
    allowed(&settings)?;
    let mut shared = SharedScope::default();
    let mut any = false;
    for id in settings.library_sharing.workspaces {
        let detail = match workspaces.run(move |s| s.detail(&id)).await {
            Ok(detail) => detail,
            Err(e) if e.code == "not_found" => continue,
            Err(e) => {
                tracing::warn!(target: "shodh::library_mcp", error = %e, "a shared workspace could not be read");
                return Err(UNAVAILABLE.to_string());
            }
        };
        if detail.workspace.archived {
            continue;
        }
        any = true;
        let sources = answer_sources(&detail);
        shared.source_ids.extend(sources.source_ids);
        shared.files.extend(sources.files);
    }
    if any {
        Ok(shared)
    } else {
        Err(NONE_PICKED.to_string())
    }
}

/// One request as the Activity log keeps it.
fn audit_record(activity: &Activity) -> AuditRecord {
    let mut payload = json!({ "client": activity.client, "tool": activity.tool });
    let (outcome, extra) = match &activity.outcome {
        Outcome::Done { documents } => ("done", Some(("documents", json!(documents)))),
        Outcome::Refused(why) => ("refused", Some(("reason", json!(why)))),
        Outcome::Failed => ("failed", None),
        Outcome::Stopped => ("stopped", None),
    };
    payload["outcome"] = json!(outcome);
    if let Some((key, value)) = extra {
        payload[key] = value;
    }
    AuditRecord::new(AuditEventType::LibraryRequest, payload)
        .principal(format!("app:{}", activity.client))
}

/// The library as the server asks for it.
struct AppLibrary {
    app: AppHandle,
}

#[async_trait]
impl LibraryHost for AppLibrary {
    async fn scope(&self) -> Result<SharedScope, String> {
        let dir = crate::profile::app_data_dir(&self.app).map_err(|_| UNAVAILABLE.to_string())?;
        let workspaces = self.app.state::<WorkspaceState>().inner().clone();
        scope(&dir, &workspaces).await
    }

    fn engine(&self) -> Arc<RwLock<RAGEngine>> {
        self.app.state::<RagState>().rag.clone()
    }

    fn record(&self, activity: Activity) {
        self.app
            .state::<AuditState>()
            .record(audit_record(&activity));
        changed(&self.app);
    }
}

fn changed(app: &AppHandle) {
    if let Err(e) = app.emit(LIBRARY_SHARING_EVENT, ()) {
        tracing::warn!(target: "shodh::library_mcp", error = %e, "the window was not told library sharing changed");
    }
}

/// Managed state: the running server, and why it is not running when it should be.
#[derive(Default)]
pub struct LibraryShareState {
    server: AsyncMutex<Option<Server>>,
    error: Mutex<Option<String>>,
    /// The window is up, so listening may start.
    ready: AtomicBool,
    ready_told: Notify,
}

/// Manage the state, and start listening once the window is up.
pub fn manage(app: &AppHandle) {
    app.manage(LibraryShareState::default());
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let Some(state) = app.try_state::<LibraryShareState>() else {
            return;
        };
        let _ = tokio::time::timeout(WINDOW_WAIT, state.ready_told.notified()).await;
        state.ready.store(true, Ordering::SeqCst);
        sync(&app).await;
    });
}

/// The main window finished starting (`startup.rs`; again after a reload).
pub fn window_ready(app: &AppHandle) {
    if let Some(state) = app.try_state::<LibraryShareState>() {
        state.ready_told.notify_one();
    }
}

/// After a settings change: listen, or stop, as the settings now say.
pub fn settings_changed(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move { sync(&app).await });
}

/// Listen exactly when the saved settings allow it. The settings are read under the
/// lock, so the last change wins however many run at once.
async fn sync(app: &AppHandle) {
    // Settings can change before this is managed at startup.
    let Some(state) = app.try_state::<LibraryShareState>() else {
        return;
    };
    if !state.ready.load(Ordering::SeqCst) {
        return;
    }
    let mut server = state.server.lock().await;
    let wanted = crate::profile::app_data_dir(app)
        .ok()
        .and_then(|dir| SettingsStore::in_dir(&dir).load().ok())
        // Settings that cannot be read share nothing.
        .is_some_and(|settings| allowed(&settings).is_ok());
    let running = server.as_ref().is_some_and(Server::is_running);
    if wanted == running {
        if !wanted {
            *lock_error(&state) = None;
        }
        return;
    }
    if let Some(old) = server.take() {
        old.stop().await;
    }
    let error = if wanted {
        let host = Arc::new(AppLibrary { app: app.clone() });
        let started = endpoint(crate::profile::active())
            .and_then(|at| Server::start(&at, host).map_err(|e| e.to_string()));
        match started {
            Ok(new) => {
                *server = Some(new);
                None
            }
            Err(e) => {
                tracing::error!(target: "shodh::library_mcp", error = %e, "the library could not be shared");
                Some(e)
            }
        }
    } else {
        None
    };
    *lock_error(&state) = error;
    drop(server);
    changed(app);
}

fn lock_error(state: &LibraryShareState) -> std::sync::MutexGuard<'_, Option<String>> {
    state.error.lock().unwrap_or_else(|e| e.into_inner())
}

/// Whether other apps can connect now (the launch test asks).
pub fn is_listening(app: &AppHandle) -> bool {
    app.try_state::<LibraryShareState>().is_some_and(|state| {
        state
            .server
            .try_lock()
            .is_ok_and(|server| server.as_ref().is_some_and(Server::is_running))
    })
}

/// Close every connection as the app ends: a request in progress ends with a clear
/// error in the other app.
pub fn shutdown(app: &AppHandle) {
    if let Some(state) = app.try_state::<LibraryShareState>() {
        tauri::async_runtime::block_on(async {
            if let Some(server) = state.server.lock().await.as_ref() {
                server.close();
            }
        });
    }
}

// ── The bridge ─────────────────────────────────────────────────────

/// Where the instance of `profile` listens.
fn endpoint(profile: &Profile) -> Result<Endpoint, String> {
    Endpoint::for_profile(&profile.endpoint_id()).map_err(|e| e.to_string())
}

/// Where the instance whose data folder is `data_dir` (the value of
/// [`DATA_DIR_ENV`]; none: the normal profile) listens.
pub fn endpoint_of(data_dir: Option<&std::ffi::OsStr>) -> Result<Endpoint, String> {
    endpoint(&Profile::from_env_value(data_dir)?)
}

/// This process as the bridge another app started: MCP on stdin and stdout, until that
/// app closes them. Opens no window, data or log.
pub fn run_bridge() -> ! {
    shodh_rag::library_mcp::bridge::serve_stdio(endpoint_of(
        std::env::var_os(DATA_DIR_ENV).as_deref(),
    ))
}

// ── Settings → Tools & connections ─────────────────────────────────

/// An app that connected: its own name for itself, and when it last asked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SeenApp {
    pub name: String,
    pub last_seen: String,
}

/// How to connect one app: what to copy, and where it goes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectStep {
    pub id: &'static str,
    pub name: &'static str,
    /// The text to copy.
    pub text: String,
    /// The config file it goes in, or `None` for a terminal command.
    pub file: Option<&'static str>,
}

/// `library_sharing_status`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LibrarySharingStatus {
    pub enabled: bool,
    pub workspaces: Vec<String>,
    pub local_only: bool,
    /// Other apps can connect now.
    pub running: bool,
    /// Why it is not running when it should be.
    pub error: Option<String>,
    pub apps: Vec<SeenApp>,
    pub connect: Vec<ConnectStep>,
}

/// The apps in `rows` (newest first), each once with its latest request. A refused app
/// got nothing, but it did connect, so it is listed too.
fn seen_apps(rows: &[AuditRow]) -> Vec<SeenApp> {
    let mut apps: Vec<SeenApp> = Vec::new();
    for row in rows {
        let Some(name) = row.payload.get("client").and_then(Value::as_str) else {
            continue;
        };
        if apps.len() < MAX_APPS && !apps.iter().any(|app| app.name == name) {
            apps.push(SeenApp {
                name: name.to_string(),
                last_seen: row.ts.clone(),
            });
        }
    }
    apps
}

fn read_apps(log: &AuditLog) -> Result<Vec<SeenApp>, String> {
    let rows = log
        .query(&AuditQuery {
            types: vec![AuditEventType::LibraryRequest],
            limit: Some(APP_ROWS),
            ..AuditQuery::default()
        })
        .map_err(|e| e.to_string())?;
    Ok(seen_apps(&rows))
}

/// `text` as one argument in a terminal: double quotes on Windows (cmd and PowerShell),
/// single quotes elsewhere.
fn shell_arg(text: &str, windows: bool) -> String {
    if windows {
        format!("\"{text}\"")
    } else {
        format!("'{}'", text.replace('\'', r"'\''"))
    }
}

/// The commands and snippets that make each app start `exe` as its bridge. A separate
/// profile's folder goes along, so the bridge finds that profile's Shodh.
fn connect_steps(exe: &str, data_dir: Option<&str>, windows: bool) -> Vec<ConnectStep> {
    let command = format!("{} {BRIDGE_ARG}", shell_arg(exe, windows));
    let env = data_dir
        .map(|dir| {
            format!(
                "--env {} ",
                shell_arg(&format!("{DATA_DIR_ENV}={dir}"), windows)
            )
        })
        .unwrap_or_default();
    let config = |typed: bool| {
        let mut server = json!({ "command": exe, "args": [BRIDGE_ARG] });
        if typed {
            server["type"] = json!("stdio");
        }
        if let Some(dir) = data_dir {
            server["env"] = json!({ DATA_DIR_ENV: dir });
        }
        format!("{:#}", json!({ "mcpServers": { SERVER_NAME: server } }))
    };
    vec![
        ConnectStep {
            id: "claude-code",
            name: "Claude Code",
            text: format!(
                "claude mcp add {env}--transport stdio --scope user {SERVER_NAME} -- {command}"
            ),
            file: None,
        },
        ConnectStep {
            id: "claude-desktop",
            name: "Claude Desktop",
            text: config(false),
            file: Some("claude_desktop_config.json"),
        },
        ConnectStep {
            id: "cursor",
            name: "Cursor",
            text: config(true),
            file: Some("~/.cursor/mcp.json"),
        },
        ConnectStep {
            id: "codex",
            name: "Codex",
            text: format!("codex mcp add {SERVER_NAME} {env}-- {command}"),
            file: None,
        },
    ]
}

/// The program other apps start. An AppImage runs from a mount that is gone when it
/// quits, so there it is the AppImage file itself.
fn installed_exe() -> Result<String, String> {
    if cfg!(target_os = "linux") {
        if let Some(image) = std::env::var_os("APPIMAGE").filter(|v| !v.is_empty()) {
            return Ok(image.to_string_lossy().into_owned());
        }
    }
    std::env::current_exe()
        .map(|exe| exe.to_string_lossy().into_owned())
        .map_err(|e| format!("Shodh's own program could not be found: {e}"))
}

async fn status(app: &AppHandle) -> Result<LibrarySharingStatus, String> {
    let dir = crate::profile::app_data_dir(app).map_err(|e| e.to_string())?;
    let settings = SettingsStore::in_dir(&dir)
        .load()
        .map_err(|e| e.to_string())?;
    let state = app.state::<LibraryShareState>();
    let running = state
        .server
        .lock()
        .await
        .as_ref()
        .is_some_and(Server::is_running);
    let apps = match app.state::<AuditState>().log() {
        Some(log) => tauri::async_runtime::spawn_blocking(move || read_apps(&log))
            .await
            .map_err(|e| e.to_string())??,
        None => Vec::new(),
    };
    let profile_dir = crate::profile::active()
        .data_dir()
        .map(|dir| dir.to_string_lossy().into_owned());
    let error = lock_error(&state).clone();
    Ok(LibrarySharingStatus {
        enabled: settings.library_sharing.enabled,
        workspaces: settings.library_sharing.workspaces,
        local_only: settings.policy.local_only,
        running,
        error,
        apps,
        connect: connect_steps(&installed_exe()?, profile_dir.as_deref(), cfg!(windows)),
    })
}

/// Whether the library is shared, with whom, and how to connect an app.
#[tauri::command]
pub async fn library_sharing_status(app: AppHandle) -> Result<LibrarySharingStatus, String> {
    status(&app).await
}

/// `ids` that name a workspace the person can see, once each, with the workspaces'
/// names. An archived one is dropped: it would be shared again, unseen, once unarchived.
async fn known_workspaces(
    workspaces: &WorkspaceState,
    ids: Vec<String>,
) -> Result<Vec<(String, String)>, String> {
    if ids.len() > MAX_WORKSPACES || ids.iter().any(|id| id.chars().count() > MAX_ID_CHARS) {
        return Err("Too many workspaces.".to_string());
    }
    let listed = workspaces
        .run(|s| s.list(false))
        .await
        .map_err(|e| e.to_string())?;
    Ok(listed
        .into_iter()
        .filter(|w| ids.contains(&w.id))
        .map(|w| (w.id, w.name))
        .collect())
}

/// Turn library sharing on or off and choose the workspaces shared. User-only: no agent
/// tool calls this, and the agent's settings tools refuse `library_sharing`. Refused in
/// Local-only mode, where only turning it off is possible.
#[tauri::command]
pub async fn set_library_sharing(
    app: AppHandle,
    enabled: bool,
    workspaces: Vec<String>,
    audit: State<'_, AuditState>,
    store: State<'_, WorkspaceState>,
) -> Result<LibrarySharingStatus, String> {
    let dir = crate::profile::app_data_dir(&app).map_err(|e| e.to_string())?;
    // Turning it off must work even when the workspaces cannot be read.
    let picked = match known_workspaces(&store, workspaces).await {
        Ok(picked) => Some(picked),
        Err(e) if enabled => return Err(e),
        Err(_) => None,
    };
    let (settings, before) = SettingsStore::in_dir(&dir)
        .update(|s| {
            let before = s.library_sharing.clone();
            if !(enabled && s.policy.local_only) {
                s.library_sharing.enabled = enabled;
                if let Some(picked) = &picked {
                    s.library_sharing.workspaces =
                        picked.iter().map(|(id, _)| id.clone()).collect();
                }
            }
            Ok(before)
        })
        .map_err(|e| e.to_string())?;
    if enabled && settings.policy.local_only {
        return Err("Local-only mode is on.".to_string());
    }
    if before != settings.library_sharing {
        let names: Vec<&str> = picked
            .iter()
            .flatten()
            .map(|(_, name)| name.as_str())
            .collect();
        audit.record(AuditRecord::new(
            AuditEventType::SettingsChange,
            json!({
                "action": "library_sharing_change",
                "old": before.enabled,
                "new": enabled,
                "workspaces": names,
                "via": "ui",
            }),
        ));
    }
    crate::app_settings::broadcast(&app, &settings);
    // The person clicked in the window, so it is up.
    app.state::<LibraryShareState>()
        .ready
        .store(true, Ordering::SeqCst);
    sync(&app).await;
    status(&app).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use shodh_rag::library_mcp::library::CONNECT;
    use shodh_rag::workspaces::{
        NewSource, NewWorkspace, SourceKind, WorkspaceAuthor, WorkspacePatch,
    };

    async fn workspace(state: &WorkspaceState, id: &'static str, folder: &'static str) {
        state
            .run(move |s| {
                let new = NewWorkspace {
                    name: id.to_string(),
                    description: String::new(),
                    template: None,
                    icon: None,
                    color: None,
                    instructions: None,
                };
                let sources = [
                    NewSource {
                        kind: SourceKind::Folder,
                        reference: folder.to_string(),
                        label: folder.to_string(),
                        path: Some(format!("C:/{folder}")),
                    },
                    NewSource {
                        kind: SourceKind::File,
                        reference: format!("c:/{folder}.pdf"),
                        label: folder.to_string(),
                        path: Some(format!("C:/{folder}.pdf")),
                    },
                ];
                s.create_with_sources(id, &new, &sources, WorkspaceAuthor::User)
                    .map(|_| ())
            })
            .await
            .unwrap();
    }

    fn save(dir: &Path, enabled: bool, local_only: bool, workspaces: &[&str]) {
        SettingsStore::in_dir(dir)
            .update(|s| {
                s.policy.local_only = local_only;
                s.library_sharing = LibrarySharingPrefs {
                    enabled,
                    workspaces: workspaces.iter().map(|w| w.to_string()).collect(),
                };
                Ok(())
            })
            .unwrap();
    }

    #[tokio::test]
    async fn only_the_picked_workspaces_are_shared_and_only_while_sharing_is_allowed() {
        let dir = tempfile::tempdir().unwrap();
        let state = WorkspaceState::at(Some((dir.path().join("shodh.db"), None)));
        workspace(&state, "ws-shared", "shared").await;
        workspace(&state, "ws-private", "private").await;

        assert_eq!(
            scope(dir.path(), &state).await,
            Err(OFF.to_string()),
            "new profile"
        );
        save(dir.path(), true, false, &[]);
        assert_eq!(
            scope(dir.path(), &state).await,
            Err(NONE_PICKED.to_string())
        );

        save(dir.path(), true, false, &["ws-shared", "ws-deleted"]);
        let shared = scope(dir.path(), &state).await.unwrap();
        assert_eq!(shared.source_ids, vec!["shared"]);
        assert_eq!(shared.files, vec!["C:/shared.pdf"]);

        save(dir.path(), true, true, &["ws-shared"]);
        assert_eq!(scope(dir.path(), &state).await, Err(LOCAL_ONLY.to_string()));
        save(dir.path(), false, false, &["ws-shared"]);
        assert_eq!(scope(dir.path(), &state).await, Err(OFF.to_string()));

        // An archived workspace is out of sight, so it is not shared either.
        save(dir.path(), true, false, &["ws-shared"]);
        state
            .run(|s| {
                let patch = WorkspacePatch {
                    archived: Some(true),
                    ..WorkspacePatch::default()
                };
                s.update("ws-shared", &patch).map(|_| ())
            })
            .await
            .unwrap();
        assert_eq!(
            scope(dir.path(), &state).await,
            Err(NONE_PICKED.to_string())
        );
    }

    #[tokio::test]
    async fn a_save_keeps_only_workspaces_the_person_can_see() {
        let dir = tempfile::tempdir().unwrap();
        let state = WorkspaceState::at(Some((dir.path().join("shodh.db"), None)));
        workspace(&state, "ws-open", "open").await;
        workspace(&state, "ws-archived", "archived").await;
        let picked = || {
            let ids = ["ws-open", "ws-archived", "ws-deleted"];
            known_workspaces(&state, ids.map(str::to_string).to_vec())
        };
        let kept = |names: Vec<(String, String)>| {
            let mut ids: Vec<String> = names.into_iter().map(|(id, _)| id).collect();
            ids.sort();
            ids
        };
        assert_eq!(kept(picked().await.unwrap()), ["ws-archived", "ws-open"]);
        state
            .run(|s| {
                let patch = WorkspacePatch {
                    archived: Some(true),
                    ..WorkspacePatch::default()
                };
                s.update("ws-archived", &patch).map(|_| ())
            })
            .await
            .unwrap();
        assert_eq!(kept(picked().await.unwrap()), ["ws-open"]);
    }

    #[tokio::test]
    async fn settings_that_cannot_be_read_share_nothing() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("app_settings.json")).unwrap();
        let state = WorkspaceState::at(Some((dir.path().join("shodh.db"), None)));
        assert_eq!(
            scope(dir.path(), &state).await,
            Err(UNAVAILABLE.to_string())
        );
    }

    #[test]
    fn every_request_is_kept_with_the_app_and_how_it_ended() {
        let dir = tempfile::tempdir().unwrap();
        let log = AuditLog::open(dir.path().join("audit.db"), None).unwrap();
        let ask = |client: &str, tool, outcome| {
            log.append(audit_record(&Activity {
                client: client.to_string(),
                tool,
                outcome,
            }))
            .unwrap()
        };
        ask("claude-code", CONNECT, Outcome::Done { documents: 0 });
        ask("cursor", "search_library", Outcome::Refused("No.".into()));
        let last = ask(
            "claude-code",
            "search_library",
            Outcome::Done { documents: 2 },
        );

        let row = log.entry(last).unwrap().unwrap();
        assert_eq!(row.event_type, "library_request");
        assert_eq!(row.principal, "app:claude-code");
        assert_eq!(
            row.payload,
            json!({ "client": "claude-code", "tool": "search_library", "outcome": "done", "documents": 2 })
        );
        let apps = read_apps(&log).unwrap();
        let names: Vec<&str> = apps.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["claude-code", "cursor"], "newest first, each once");
        assert_eq!(apps[0].last_seen, row.ts);
        assert!(log.verify().unwrap().ok);
    }

    #[test]
    fn each_app_gets_what_it_needs_to_start_the_bridge() {
        let exe = r"C:\Program Files\Shodh\shodh.exe";
        let steps = connect_steps(exe, None, true);
        assert_eq!(
            steps[0].text,
            r#"claude mcp add --transport stdio --scope user shodh -- "C:\Program Files\Shodh\shodh.exe" library-mcp"#
        );
        assert_eq!(
            steps[3].text,
            r#"codex mcp add shodh -- "C:\Program Files\Shodh\shodh.exe" library-mcp"#
        );
        for step in &steps[1..3] {
            let config: Value = serde_json::from_str(&step.text).unwrap();
            let server = &config["mcpServers"]["shodh"];
            assert_eq!(server["command"], exe);
            assert_eq!(server["args"], json!(["library-mcp"]));
            assert!(server.get("env").is_none());
            assert!(step.file.is_some());
        }

        // A separate profile's bridge is told which Shodh is meant.
        let steps = connect_steps("/Applications/It's.app/shodh", Some("/tmp/demo"), false);
        assert_eq!(
            steps[0].text,
            r"claude mcp add --env 'SHODH_DATA_DIR=/tmp/demo' --transport stdio --scope user shodh -- '/Applications/It'\''s.app/shodh' library-mcp"
        );
        assert_eq!(
            steps[3].text,
            r"codex mcp add shodh --env 'SHODH_DATA_DIR=/tmp/demo' -- '/Applications/It'\''s.app/shodh' library-mcp"
        );
        let config: Value = serde_json::from_str(&steps[1].text).unwrap();
        assert_eq!(
            config["mcpServers"]["shodh"]["env"]["SHODH_DATA_DIR"],
            "/tmp/demo"
        );
    }
}
