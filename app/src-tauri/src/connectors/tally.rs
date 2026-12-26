//! The Tally connector in the app: finding TallyPrime on this computer, choosing the
//! companies Shodh may read, the page's commands, and what the assistant's Tally tools use
//! (see `shodh_rag::connectors::tally` for the tools and `shodh_tally` for Tally itself).
//!
//! - **This computer only.** The person can change the port, never the address: Tally's
//!   server takes no password and is plain HTTP.
//! - **Nothing runs by itself.** Tally is asked when the person presses a button on the page
//!   or a chat uses a tool; opening the app or the page asks it nothing.
//! - **Settings** (`connectors.tally` in `app_settings.json`, user-only): the port and the
//!   allowed companies, by Tally's own id. No figure is ever written to disk here.
//! - **Local-only mode** leaves it on: nothing leaves the computer for it.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use shodh_rag::connectors::tally::shodh_tally::date::Mode;
use shodh_rag::connectors::tally::shodh_tally::model::{clean, Companies};
use shodh_rag::connectors::tally::shodh_tally::{Tally, TallyError, DEFAULT_PORT};
use shodh_rag::connectors::tally::{Access, Allowed, TallyHost};
use tauri::{AppHandle, Emitter, Manager, State};

use super::slack::audit_change;
use crate::app_settings::{broadcast, AppSettings, SettingsStore};
use crate::audit_commands::AuditState;

/// Emitted with the [`TallyStatus`] whenever it changes.
pub const TALLY_STATUS_EVENT: &str = "connectors-tally-status";

/// The longest a button on the page waits. A Tally that takes longer to list its companies
/// is busy or shows a message.
const LOOK_LIMIT: Duration = Duration::from_secs(25);

const NOT_CONNECTED: &str =
    "Tally is not connected. Ask the user to connect it under Connectors → Tally.";

// ── Settings ────────────────────────────────────────────────────────

/// A company the person lets Shodh read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TallyCompany {
    /// Tally's own id of it, which stays when it is renamed.
    pub id: String,
    pub name: String,
}

/// The Tally on this computer, once it was found and companies were chosen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TallyConnection {
    pub port: u16,
    pub companies: Vec<TallyCompany>,
    /// Tally did not say it is licensed when it was last looked at.
    #[serde(default)]
    pub education: bool,
    pub connected_at: DateTime<Utc>,
}

/// The Tally connector's settings. User-only.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TallyPrefs {
    pub connection: Option<TallyConnection>,
}

// ── Running state ───────────────────────────────────────────────────

/// Managed state of the Tally connector.
pub struct TallyState {
    data_dir: PathBuf,
    /// The reader of the last port used. One for all chats and the page, because Tally takes
    /// one request at a time.
    reader: Mutex<Option<(u16, Tally)>>,
    /// The last problem ([`TallyError::code`]), until something works again.
    problem: Mutex<Option<&'static str>>,
    /// One change at a time (connect, check, disconnect).
    op: tokio::sync::Mutex<()>,
}

impl TallyState {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            data_dir: data_dir.to_path_buf(),
            reader: Mutex::new(None),
            problem: Mutex::new(None),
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

    async fn save(&self, connection: Option<TallyConnection>) -> Result<AppSettings, String> {
        let store = SettingsStore::in_dir(&self.data_dir);
        tokio::task::spawn_blocking(move || {
            store.update(|s| {
                s.connectors.tally.connection = connection;
                Ok(())
            })
        })
        .await
        .map_err(|e| e.to_string())?
        .map(|(settings, ())| settings)
        .map_err(|e| e.to_string())
    }

    fn reader(&self, port: u16) -> Result<Tally, TallyError> {
        let mut reader = self.reader.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, tally)) = reader.as_ref().filter(|(known, _)| *known == port) {
            return Ok(tally.clone());
        }
        let tally = Tally::new(port)?;
        *reader = Some((port, tally.clone()));
        Ok(tally)
    }

    /// Lets go of the reader and of every answer it remembers.
    fn forget(&self) {
        let reader = self.reader.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some((_, tally)) = reader {
            tally.forget();
        }
    }

    fn problem(&self) -> Option<&'static str> {
        *self.problem.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Whether it changed.
    fn set_problem(&self, problem: Option<&'static str>) -> bool {
        let mut current = self.problem.lock().unwrap_or_else(|e| e.into_inner());
        let changed = *current != problem;
        *current = problem;
        changed
    }
}

// ── Status ──────────────────────────────────────────────────────────

/// What the page shows. Asking for it does not reach for Tally.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TallyStatus {
    /// `not_connected`, `connected`, `problem`.
    pub state: &'static str,
    pub port: u16,
    pub companies: Vec<TallyCompany>,
    pub education: bool,
    pub connected_at: Option<String>,
    /// The last problem ([`TallyError::code`]).
    pub problem: Option<&'static str>,
}

fn status_of(settings: &AppSettings, problem: Option<&'static str>) -> TallyStatus {
    let connection = settings.connectors.tally.connection.as_ref();
    let problem = problem.filter(|_| connection.is_some());
    TallyStatus {
        state: match (connection, problem) {
            (None, _) => "not_connected",
            (Some(_), Some(_)) => "problem",
            (Some(_), None) => "connected",
        },
        port: connection.map_or(DEFAULT_PORT, |c| c.port),
        companies: connection.map(|c| c.companies.clone()).unwrap_or_default(),
        education: connection.is_some_and(|c| c.education),
        connected_at: connection.map(|c| c.connected_at.to_rfc3339_opts(SecondsFormat::Secs, true)),
        problem,
    }
}

async fn status(app: &AppHandle) -> Result<TallyStatus, String> {
    let state = app.state::<TallyState>();
    let settings = state.settings().await?;
    Ok(status_of(&settings, state.problem()))
}

/// Tells the page the status changed.
fn emit_status(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        match status(&app).await {
            Ok(status) => {
                if let Err(e) = app.emit(TALLY_STATUS_EVENT, status) {
                    tracing::warn!(target: "shodh::tally", error = %e, "tally status not emitted");
                }
            }
            Err(e) => {
                tracing::warn!(target: "shodh::tally", error = %e, "tally status unavailable")
            }
        }
    });
}

/// Whether Tally is connected: what decides if a new chat of the window gets its tools.
pub fn usable(settings: &AppSettings) -> bool {
    settings.connectors.tally.connection.is_some()
}

// ── Setup ───────────────────────────────────────────────────────────

/// Why a button did not do its work: `code` picks the words and the one action the page
/// shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TallyProblem {
    pub code: &'static str,
    pub message: String,
}

impl From<TallyError> for TallyProblem {
    fn from(error: TallyError) -> Self {
        Self {
            code: error.code(),
            message: error.to_string(),
        }
    }
}

impl From<String> for TallyProblem {
    fn from(message: String) -> Self {
        Self {
            code: "failed",
            message,
        }
    }
}

/// A company open in Tally, to choose from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TallyOpen {
    pub id: String,
    pub name: String,
}

/// What the setup found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TallyFound {
    pub companies: Vec<TallyOpen>,
    pub education: bool,
}

/// The port the person typed; the ones below 1024 belong to the system.
fn checked_port(port: u16) -> Result<u16, TallyProblem> {
    if port < 1024 {
        return Err(TallyProblem {
            code: "bad_port",
            message: "Enter a port from 1024 to 65535.".into(),
        });
    }
    Ok(port)
}

/// Whether TallyPrime answers, and with which companies.
async fn look(tally: &Tally) -> Result<Companies, TallyError> {
    let asked = async {
        tally.check().await?;
        tally.companies().await
    };
    // The request goes on in its own task when this stops waiting, and the next one waits
    // for it: Tally cannot be interrupted.
    tokio::time::timeout(LOOK_LIMIT, asked)
        .await
        .unwrap_or(Err(TallyError::Busy))
}

/// The companies open in Tally on `port`. User-only.
#[tauri::command]
pub async fn tally_look(
    port: u16,
    state: State<'_, TallyState>,
) -> Result<TallyFound, TallyProblem> {
    let tally = state.reader(checked_port(port)?)?;
    let open = look(&tally).await?;
    Ok(TallyFound {
        education: open.mode != Mode::Licensed,
        companies: open
            .list
            .iter()
            .map(|c| TallyOpen {
                id: c.id.clone(),
                name: clean(c.name.as_str()),
            })
            .collect(),
    })
}

/// The connection after the person chose `ids`: names come from Tally, never from the
/// window, and a company allowed before stays although it is closed now.
fn chosen(
    port: u16,
    ids: &[String],
    open: &Companies,
    before: Option<&TallyConnection>,
) -> Option<TallyConnection> {
    let companies: Vec<TallyCompany> = ids
        .iter()
        .filter_map(|id| {
            let now = open.list.iter().find(|c| c.id == *id);
            now.map(|c| TallyCompany {
                id: c.id.clone(),
                name: clean(c.name.as_str()),
            })
            .or_else(|| {
                let kept = before?.companies.iter().find(|c| c.id == *id)?;
                Some(kept.clone())
            })
        })
        .collect();
    (!companies.is_empty()).then(|| TallyConnection {
        port,
        companies,
        education: open.mode != Mode::Licensed,
        connected_at: before.map_or_else(Utc::now, |b| b.connected_at),
    })
}

/// Lets Shodh read these companies. User-only.
#[tauri::command]
pub async fn tally_connect(
    port: u16,
    companies: Vec<String>,
    app: AppHandle,
    state: State<'_, TallyState>,
    audit: State<'_, AuditState>,
) -> Result<TallyStatus, TallyProblem> {
    let _op = state.op.lock().await;
    let tally = state.reader(checked_port(port)?)?;
    let open = look(&tally).await?;
    let before = state.settings().await?.connectors.tally.connection;
    let connection =
        chosen(port, &companies, &open, before.as_ref()).ok_or(TallyError::CompanyClosed)?;
    let count = connection.companies.len();
    let settings = state.save(Some(connection)).await?;
    state.set_problem(None);
    // How many, not which: the audit log keeps no name from the books.
    audit_change(
        &audit,
        "tally_connect",
        json!({ "companies": count, "port": port }),
    );
    broadcast(&app, &settings);
    emit_status(&app);
    Ok(status_of(&settings, state.problem()))
}

/// What a check found out about the saved connection: its companies' names and Tally's mode
/// as they are now, or that none of its companies is open.
fn checked(connection: &TallyConnection, open: &Companies) -> Result<TallyConnection, TallyError> {
    let ids: Vec<String> = connection.companies.iter().map(|c| c.id.clone()).collect();
    if !open.list.iter().any(|c| ids.contains(&c.id)) {
        return Err(TallyError::CompanyClosed);
    }
    chosen(connection.port, &ids, open, Some(connection)).ok_or(TallyError::CompanyClosed)
}

/// Asks the saved Tally again. The status says what is wrong. User-only.
#[tauri::command]
pub async fn tally_check(
    app: AppHandle,
    state: State<'_, TallyState>,
) -> Result<TallyStatus, String> {
    let _op = state.op.lock().await;
    let mut settings = state.settings().await?;
    let Some(connection) = settings.connectors.tally.connection.clone() else {
        return Ok(status_of(&settings, None));
    };
    let result = async {
        let tally = state.reader(connection.port)?;
        checked(&connection, &look(&tally).await?)
    }
    .await;
    state.set_problem(result.as_ref().err().map(TallyError::code));
    if let Ok(now) = result {
        if now != connection {
            settings = state.save(Some(now)).await?;
        }
    }
    emit_status(&app);
    Ok(status_of(&settings, state.problem()))
}

/// Forgets the connection and every answer held in memory. Nothing in Tally changes.
/// User-only.
#[tauri::command]
pub async fn tally_disconnect(
    app: AppHandle,
    state: State<'_, TallyState>,
    audit: State<'_, AuditState>,
) -> Result<TallyStatus, String> {
    let _op = state.op.lock().await;
    let settings = state.save(None).await?;
    state.forget();
    state.set_problem(None);
    audit_change(&audit, "tally_disconnect", json!({}));
    broadcast(&app, &settings);
    emit_status(&app);
    Ok(status_of(&settings, None))
}

#[tauri::command]
pub async fn tally_status(app: AppHandle) -> Result<TallyStatus, String> {
    status(&app).await
}

// ── The assistant's side ────────────────────────────────────────────

/// What the Tally tools use of the app.
pub struct AppTally {
    app: AppHandle,
}

impl AppTally {
    pub fn new(app: AppHandle) -> Arc<Self> {
        Arc::new(Self { app })
    }
}

/// The saved connection as the tools see it.
fn access_of(connection: TallyConnection, tally: Tally) -> Access {
    Access {
        tally,
        companies: connection
            .companies
            .into_iter()
            .map(|c| Allowed {
                id: c.id,
                name: c.name,
            })
            .collect(),
    }
}

#[async_trait]
impl TallyHost for AppTally {
    async fn access(&self) -> Result<Access, String> {
        let state = self.app.state::<TallyState>();
        let connection = state
            .settings()
            .await?
            .connectors
            .tally
            .connection
            .filter(|c| !c.companies.is_empty())
            .ok_or(NOT_CONNECTED)?;
        let tally = state.reader(connection.port).map_err(|e| e.to_string())?;
        Ok(access_of(connection, tally))
    }

    fn outcome(&self, result: Result<(), &TallyError>) {
        let state = self.app.state::<TallyState>();
        if state.set_problem(result.err().map(TallyError::code)) {
            emit_status(&self.app);
        }
    }
}

/// The crate's stand-in for Tally: a real HTTP server on this computer.
#[cfg(test)]
#[path = "../../../../crates/shodh-tally/tests/support/mod.rs"]
mod support;

#[cfg(test)]
mod tests {
    use super::*;

    use super::support::{FakeTally, Manners, COMPANY, COMPANY_ID, OTHER, OTHER_ID};

    fn ids(of: &[&str]) -> Vec<String> {
        of.iter().map(|s| s.to_string()).collect()
    }

    #[tokio::test]
    async fn the_choice_is_by_tallys_id_and_the_names_are_tallys() {
        let server = FakeTally::start(Manners::default()).await;
        let dir = tempfile::tempdir().unwrap();
        let state = TallyState::new(dir.path());
        let tally = state.reader(server.port).unwrap();
        let open = look(&tally).await.unwrap();
        let connection = chosen(server.port, &ids(&[COMPANY_ID, "made-up"]), &open, None).unwrap();
        assert_eq!(connection.companies.len(), 1);
        assert_eq!(connection.companies[0].name, COMPANY);
        assert!(!connection.education);
        assert_eq!(chosen(server.port, &ids(&["made-up"]), &open, None), None);

        let settings = state.save(Some(connection.clone())).await.unwrap();
        assert!(usable(&settings));
        assert_eq!(state.settings().await.unwrap(), settings);
        let saved = std::fs::read_to_string(dir.path().join("app_settings.json")).unwrap();
        assert!(!saved.contains(OTHER), "a company that was not chosen");
        let access = access_of(connection.clone(), tally.clone());
        assert_eq!(access.companies[0].id, COMPANY_ID);

        // One closed meanwhile stays allowed when another is added; a check without any
        // of the chosen ones open says so.
        server.change(|m| {
            m.open = vec![(OTHER, OTHER_ID)];
            m.edu_field = "Yes";
        });
        let open = look(&tally).await.unwrap();
        assert_eq!(checked(&connection, &open), Err(TallyError::CompanyClosed));
        let both = chosen(
            server.port,
            &ids(&[COMPANY_ID, OTHER_ID]),
            &open,
            Some(&connection),
        )
        .unwrap();
        assert_eq!(both.companies.len(), 2);
        assert_eq!(both.connected_at, connection.connected_at);
        let now = checked(&both, &open).unwrap();
        assert!(now.education && now.companies.len() == 2);
    }

    #[test]
    fn the_status_names_the_state_and_one_problem() {
        let mut settings = AppSettings::default();
        let empty = status_of(&settings, Some("busy"));
        assert_eq!(
            (empty.state, empty.problem, empty.port),
            ("not_connected", None, 9000)
        );
        settings.connectors.tally.connection = Some(TallyConnection {
            port: 9001,
            companies: vec![TallyCompany {
                id: COMPANY_ID.into(),
                name: COMPANY.into(),
            }],
            education: false,
            connected_at: Utc::now(),
        });
        assert_eq!(status_of(&settings, None).state, "connected");
        let busy = status_of(&settings, Some("busy"));
        assert_eq!((busy.state, busy.problem), ("problem", Some("busy")));
        assert_eq!(busy.port, 9001);
        // Local-only mode does not take it away: nothing leaves the computer.
        settings.policy.local_only = true;
        assert!(usable(&settings));
        assert_eq!(status_of(&settings, None).state, "connected");
    }

    #[test]
    fn a_reader_is_kept_for_its_port_and_system_ports_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let state = TallyState::new(dir.path());
        state.reader(9000).unwrap();
        state.reader(9000).unwrap();
        assert_eq!(state.reader.lock().unwrap().as_ref().unwrap().0, 9000);
        state.reader(9001).unwrap();
        assert_eq!(state.reader.lock().unwrap().as_ref().unwrap().0, 9001);
        state.forget();
        assert!(state.reader.lock().unwrap().is_none());
        assert_eq!(checked_port(80).unwrap_err().code, "bad_port");
        assert_eq!(checked_port(9000), Ok(9000));
        assert!(state.set_problem(Some("busy")) && !state.set_problem(Some("busy")));
    }
}
