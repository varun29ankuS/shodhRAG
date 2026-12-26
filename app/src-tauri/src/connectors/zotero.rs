//! Zotero in the app, read-only (see `shodh_rag::connectors::zotero` for how it is read).
//!
//! - **Settings** (`connectors.zotero` in `app_settings.json`, user-only): the libraries and
//!   collections the person chose. None chosen is not connected.
//! - **A sync** runs when the person chooses or presses Sync, when the page is opened and
//!   the last look is [`PATIENCE`] old, and now and then while the app is open. The first
//!   of those comes [`AFTER_START`] after the app starts, so starting costs nothing.
//! - **Local-only mode** changes nothing: Zotero is asked on this computer, for data that
//!   is on this computer.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use shodh_rag::connectors::zotero::api::{
    parse_link, Collection, Key, Library, Reference, Style, ZoteroApi,
};
use shodh_rag::connectors::zotero::kept::{Counts, FileState, Kept, KeptPaper};
use shodh_rag::connectors::zotero::paper::Part;
use shodh_rag::connectors::zotero::sync::{Progress, Report, Sync, SyncError};
use shodh_rag::connectors::zotero::SPACE;
use shodh_rag::indexing::IndexingState;
use shodh_rag::research::citations::identity::KnownPaper;
use shodh_rag::RAGEngine;
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::sync::RwLock;

use super::slack::audit_change;
use crate::agent_tools::tauri_host::{library_changed_payload, LIBRARY_CHANGED_EVENT};
use crate::app_settings::{broadcast, AppSettings, SettingsError, SettingsStore};
use crate::audit_commands::AuditState;
use crate::rag_commands::RagState;
use crate::system_jobs::{SystemWork, WorkDone};

/// Emitted with the [`ZoteroStatus`] whenever it changes.
pub const ZOTERO_STATUS_EVENT: &str = "connectors-zotero-status";

/// How old the last look may be before opening the page looks again.
const PATIENCE: Duration = Duration::minutes(5);
const AFTER_START: Duration = Duration::minutes(3);
/// Between two looks while the app is open. Zotero 10 answers "nothing changed" at once;
/// earlier versions write out the whole library each time, which their window feels.
const OFTEN: Duration = Duration::minutes(10);
const SELDOM: Duration = Duration::hours(1);
/// Files named on the page when they are missing or could not be read.
const TROUBLE_SHOWN: usize = 50;
/// Papers that fit a question before it has to be asked more exactly.
const MATCHES_SHOWN: usize = 5;

// ── Settings ────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ChosenLibrary {
    pub library: Library,
    /// The group's name; empty for the person's own library.
    #[serde(default)]
    pub name: String,
    pub part: Part,
}

/// What of Zotero is in the Library. User-only.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ZoteroPrefs {
    pub libraries: Vec<ChosenLibrary>,
}

// ── What the page shows ─────────────────────────────────────────────

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Problem {
    #[serde(flatten)]
    pub kind: SyncError,
    pub text: String,
}

impl From<SyncError> for Problem {
    fn from(kind: SyncError) -> Self {
        let text = kind.to_string();
        Self { kind, text }
    }
}

/// A PDF that is not in the Library, and why.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Trouble {
    pub paper: String,
    pub file: String,
    pub link: String,
    pub state: FileState,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ZoteroStatus {
    pub libraries: Vec<ChosenLibrary>,
    pub counts: Counts,
    pub updated: Option<DateTime<Utc>>,
    /// Set while a sync runs.
    pub progress: Option<Progress>,
    pub problem: Option<Problem>,
    pub trouble: Vec<Trouble>,
}

/// A library as the person chooses from it.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryView {
    pub library: Library,
    pub name: String,
    pub collections: Vec<Collection>,
}

/// A paper found for the assistant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub library: Library,
    pub key: Key,
    pub paper: KeptPaper,
}

impl Found {
    pub fn link(&self) -> String {
        self.library.link(&self.key)
    }
}

// ── The service ─────────────────────────────────────────────────────

#[derive(Default)]
struct Live {
    progress: Option<Progress>,
    problem: Option<Problem>,
    tried: Option<DateTime<Utc>>,
    /// The kept file, read once.
    kept: Option<Arc<Kept>>,
}

/// Zotero over one data folder, apart from the app's windows.
pub struct Service {
    data_dir: PathBuf,
    api: ZoteroApi,
    /// One sync or change of the choice at a time.
    turn: tokio::sync::Mutex<()>,
    live: Mutex<Live>,
    started: AtomicBool,
}

/// What a sync works on.
pub struct Desk<'a> {
    pub rag: &'a RwLock<RAGEngine>,
    pub indexing: &'a IndexingState,
    /// DOIs of the Library's PDFs, with each PDF's identity in the index.
    pub dois: Vec<(String, String)>,
}

impl Service {
    pub fn new(data_dir: &Path, api: ZoteroApi) -> Self {
        Self {
            data_dir: data_dir.to_path_buf(),
            api,
            turn: tokio::sync::Mutex::new(()),
            live: Mutex::new(Live::default()),
            started: AtomicBool::new(false),
        }
    }

    fn live(&self) -> MutexGuard<'_, Live> {
        self.live.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn file(&self) -> PathBuf {
        self.data_dir.join("zotero").join("library.json")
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

    async fn chosen(&self) -> Result<Vec<ChosenLibrary>, String> {
        let store = SettingsStore::in_dir(&self.data_dir);
        tokio::task::spawn_blocking(move || store.load())
            .await
            .map_err(|e| e.to_string())?
            .map(|settings| settings.connectors.zotero.libraries)
            .map_err(|e| e.to_string())
    }

    pub async fn status(&self) -> Result<ZoteroStatus, String> {
        let libraries = self.chosen().await?;
        let kept = self.kept().await;
        let trouble = kept
            .papers()
            .flat_map(|(library, key, paper)| {
                let link = library.link(key);
                paper
                    .files
                    .iter()
                    .map(move |file| (link.clone(), paper, file))
            })
            .filter(|(_, _, file)| {
                matches!(
                    file.state,
                    FileState::NotDownloaded | FileState::Moved | FileState::Failed { .. }
                )
            })
            .take(TROUBLE_SHOWN)
            .map(|(link, paper, file)| Trouble {
                paper: paper.title.clone(),
                file: file.name.clone(),
                link,
                state: file.state.clone(),
            })
            .collect();
        let live = self.live();
        Ok(ZoteroStatus {
            libraries,
            counts: kept.counts(),
            updated: kept.updated,
            progress: live.progress.clone(),
            problem: live.problem.clone(),
            trouble,
        })
    }

    /// The libraries and collections there are to choose from.
    async fn look(&self) -> Result<Vec<LibraryView>, SyncError> {
        let mut views = vec![LibraryView {
            library: Library::Mine,
            name: String::new(),
            collections: Vec::new(),
        }];
        for group in self.api.groups().await? {
            views.push(LibraryView {
                library: Library::Group(group.id),
                name: group.name,
                collections: Vec::new(),
            });
        }
        for view in &mut views {
            view.collections = self.api.collections(view.library).await?;
        }
        Ok(views)
    }

    async fn choose(&self, libraries: Vec<ChosenLibrary>) -> Result<AppSettings, String> {
        let store = SettingsStore::in_dir(&self.data_dir);
        tokio::task::spawn_blocking(move || {
            store.update(|s| {
                s.connectors.zotero.libraries = libraries;
                Ok::<_, SettingsError>(())
            })
        })
        .await
        .map_err(|e| e.to_string())?
        .map(|(settings, ())| settings)
        .map_err(|e| e.to_string())
    }

    /// Bring the Library in line with Zotero. `None` when there is nothing to do: not
    /// connected, looked at less than `patience` ago, or being done already.
    async fn sync(
        &self,
        desk: Desk<'_>,
        patience: Duration,
        retry: bool,
        tell: &(dyn Fn() + Send + std::marker::Sync),
    ) -> Option<Result<Report, SyncError>> {
        let _turn = self.turn.try_lock().ok()?;
        let now = Utc::now();
        let fresh = self
            .live()
            .tried
            .is_some_and(|tried| tried + patience > now);
        let chosen = match self.chosen().await {
            Ok(chosen) if chosen.is_empty() || fresh => return None,
            Ok(chosen) => chosen,
            Err(e) => return Some(Err(SyncError::Index(e))),
        };
        let choice: BTreeMap<Library, Part> =
            chosen.into_iter().map(|c| (c.library, c.part)).collect();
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
        let result = match desk.indexing.begin_run(SPACE) {
            Some(run) => {
                Sync {
                    api: &self.api,
                    rag: desk.rag,
                    run: &run,
                    file: &self.file(),
                    choice: &choice,
                    dois: desk.dois,
                    retry,
                    progress: &progress,
                }
                .run()
                .await
            }
            None => Err(SyncError::Stopped),
        };
        {
            let mut live = self.live();
            live.progress = None;
            live.kept = None;
            live.problem = match &result {
                Ok(_) | Err(SyncError::Stopped) => None,
                Err(e) => Some(e.clone().into()),
            };
        }
        tell();
        Some(result)
    }

    /// Take everything of Zotero out of the Library, and forget what was seen of it. The
    /// person's files and Zotero are not touched.
    async fn forget(
        &self,
        rag: &RwLock<RAGEngine>,
        indexing: &IndexingState,
    ) -> Result<(), String> {
        let _turn = loop {
            // Again each time: a sync may have begun after the last.
            indexing.cancel_source(SPACE);
            let wait = std::time::Duration::from_millis(200);
            if let Ok(turn) = tokio::time::timeout(wait, self.turn.lock()).await {
                break turn;
            }
        };
        rag.write()
            .await
            .delete_by_space_id(SPACE)
            .await
            .map_err(|e| format!("{e:#}"))?;
        let file = self.file();
        tokio::task::spawn_blocking(move || match std::fs::remove_file(file) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
            _ => Ok(()),
        })
        .await
        .map_err(|e| e.to_string())??;
        *self.live() = Live::default();
        Ok(())
    }

    /// What Zotero knows about PDFs in the Library, by their identity in the index.
    pub async fn known_papers(&self) -> HashMap<String, KnownPaper> {
        self.kept().await.known_papers()
    }

    /// Whether anything of Zotero is in the Library.
    pub async fn connected(&self) -> bool {
        self.chosen().await.is_ok_and(|chosen| !chosen.is_empty())
    }

    /// The papers `asked` can mean: a Zotero link, a PDF's path, a DOI, a citation key, or
    /// words of the title and authors. The exact ones first asked for win.
    pub async fn find(&self, asked: &str) -> Vec<Found> {
        // Search results name an entry "Zotero: <title>".
        let asked = asked.trim();
        let asked = asked.strip_prefix("Zotero: ").unwrap_or(asked);
        let kept = self.kept().await;
        let papers = || {
            kept.papers()
                .filter(|(_, _, paper)| paper.citable)
                .map(|(library, key, paper)| Found {
                    library,
                    key: key.clone(),
                    paper: paper.clone(),
                })
        };
        if let Some((library, key)) = parse_link(asked) {
            return papers()
                .filter(|p| p.library == library && p.key == key)
                .collect();
        }
        let source = shodh_rag::rag_engine::normalize_source_path(Path::new(asked));
        let doi = shodh_rag::harness::web::papers::normalize_doi(asked);
        let exact: Vec<Found> = papers()
            .filter(|p| {
                let has_file = p.paper.files.iter().any(|file| {
                    let own = file.name.eq_ignore_ascii_case(asked)
                        || file.path.as_deref().is_some_and(|path| {
                            shodh_rag::rag_engine::normalize_source_path(path) == source
                        });
                    own || matches!(&file.state, FileState::InLibrary { source: s } if *s == source)
                });
                has_file
                    || (doi.is_some() && p.paper.doi == doi)
                    || p.paper.citation_key.as_deref() == Some(asked)
                    || p.key.as_str() == asked
                    || p.paper.title.eq_ignore_ascii_case(asked)
            })
            .collect();
        if !exact.is_empty() {
            return exact;
        }
        let words: Vec<String> = asked
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .map(str::to_lowercase)
            .collect();
        if words.is_empty() {
            return Vec::new();
        }
        papers()
            .filter(|p| {
                let authors: Vec<&str> =
                    p.paper.authors.iter().map(|a| a.family.as_str()).collect();
                let year = p.paper.year.map(|y| y.to_string()).unwrap_or_default();
                let text = format!("{} {} {year}", p.paper.title, authors.join(" ")).to_lowercase();
                words.iter().all(|w| text.contains(w))
            })
            .take(MATCHES_SHOWN + 1)
            .collect()
    }

    pub async fn reference(&self, found: &Found, style: Style) -> Result<Reference, String> {
        self.api
            .reference(found.library, &found.key, style)
            .await
            .map_err(|e| e.to_string())
    }
}

// ── In the app ──────────────────────────────────────────────────────

/// Managed state.
pub struct ZoteroState(Arc<Service>);

impl ZoteroState {
    pub fn new(data_dir: &Path) -> Result<Self, String> {
        Ok(Self(Arc::new(Service::new(data_dir, ZoteroApi::local()?))))
    }
}

pub fn service(app: &AppHandle) -> Option<Arc<Service>> {
    app.try_state::<ZoteroState>().map(|state| state.0.clone())
}

async fn emit_status(app: &AppHandle, service: &Service) {
    match service.status().await {
        Ok(status) => {
            if let Err(e) = app.emit(ZOTERO_STATUS_EVENT, status) {
                tracing::warn!("Failed to emit {ZOTERO_STATUS_EVENT}: {e}");
            }
        }
        Err(e) => {
            tracing::warn!(target: "shodh::zotero", error = %e, "Zotero's status could not be read")
        }
    }
}

/// DOIs of the PDFs read for the citation graph so far, by the DOI.
async fn library_dois(app: &AppHandle) -> Vec<(String, String)> {
    let (scans, _) = crate::paper_alerts::library_sources(app).await;
    let known = service(app);
    let ours = match &known {
        Some(service) => service.known_papers().await,
        None => HashMap::new(),
    };
    tokio::task::spawn_blocking(move || {
        scans
            .iter()
            .filter_map(|scan| {
                let scan: serde_json::Value = serde_json::from_str(scan).ok()?;
                let source = shodh_rag::research::path_key(scan["filePath"].as_str()?);
                let read = scan["identity"]["doi"].as_str().map(str::to_string);
                // Zotero's word goes before what was read from the PDF.
                let doi = ours.get(&source).and_then(|p| p.doi.clone()).or(read)?;
                Some((doi, source))
            })
            .collect()
    })
    .await
    .unwrap_or_default()
}

/// One sync in the app, with everything that hears of it.
async fn sync(app: &AppHandle, patience: Duration, retry: bool) -> bool {
    let Some(service) = service(app) else {
        return false;
    };
    if !service.connected().await {
        return false;
    }
    let tell = {
        let (app, service) = (app.clone(), service.clone());
        // One status at a time, and always one after the last change.
        let changes = Arc::new(tokio::sync::Notify::new());
        let heard = changes.clone();
        let teller = tauri::async_runtime::spawn(async move {
            loop {
                heard.notified().await;
                emit_status(&app, &service).await;
                tokio::time::sleep(std::time::Duration::from_millis(250)).await;
            }
        });
        (move || changes.notify_one(), teller)
    };
    let rag = app.state::<RagState>().rag.clone();
    let indexing = app.state::<IndexingState>();
    let desk = Desk {
        rag: &rag,
        indexing: &indexing,
        dois: library_dois(app).await,
    };
    let done = service.sync(desk, patience, retry, &tell.0).await;
    tell.1.abort();
    emit_status(app, &service).await;
    let Some(done) = done else {
        return false;
    };
    match done {
        Ok(report) => {
            if report.records + report.files + report.removed > 0 {
                if let Err(e) = app.emit(LIBRARY_CHANGED_EVENT, library_changed_payload(SPACE)) {
                    tracing::warn!("Failed to emit {LIBRARY_CHANGED_EVENT}: {e}");
                }
            }
            if report.citations {
                crate::graph_commands::reference_data_changed(app).await;
            }
            true
        }
        Err(e) => {
            tracing::info!(target: "shodh::zotero", reason = %e, "Zotero was not synced");
            false
        }
    }
}

/// Looking at Zotero now and then ([`SystemWork::Zotero`]).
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
    let quick = service.kept().await.server.is_some();
    WorkDone::nothing(Some(Utc::now() + if quick { OFTEN } else { SELDOM }))
}

fn sync_soon(app: &AppHandle, patience: Duration, retry: bool) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move { sync(&app, patience, retry).await });
}

#[tauri::command]
pub async fn zotero_status(state: State<'_, ZoteroState>) -> Result<ZoteroStatus, String> {
    state.0.status().await
}

/// The libraries and collections in Zotero, or why it cannot be read.
#[tauri::command]
pub async fn zotero_look(state: State<'_, ZoteroState>) -> Result<Vec<LibraryView>, Problem> {
    state.0.look().await.map_err(Problem::from)
}

/// Have these libraries and collections in the Library, and nothing else of Zotero.
#[tauri::command]
pub async fn zotero_choose(
    app: AppHandle,
    state: State<'_, ZoteroState>,
    audit: State<'_, AuditState>,
    libraries: Vec<ChosenLibrary>,
) -> Result<ZoteroStatus, String> {
    let empty = |c: &ChosenLibrary| matches!(&c.part, Part::Collections(keys) if keys.is_empty());
    if libraries.is_empty() || libraries.iter().any(empty) {
        return Err("Choose a library or a collection.".into());
    }
    let before = state.0.chosen().await?;
    let settings = state.0.choose(libraries.clone()).await?;
    let action = if before.is_empty() {
        "zotero_connect"
    } else {
        "zotero_choose"
    };
    audit_change(&audit, action, json!({ "libraries": libraries.len() }));
    broadcast(&app, &settings);
    state.0.live().tried = None;
    // A sync of the old choice stops, and the new one takes its place.
    app.state::<IndexingState>().cancel_source(SPACE);
    let later = app.clone();
    let service = state.0.clone();
    tauri::async_runtime::spawn(async move {
        drop(service.turn.lock().await);
        service.live().tried = None;
        sync(&later, Duration::zero(), false).await;
        crate::engine_commands::due_now(&later, SystemWork::Zotero);
    });
    state.0.status().await
}

/// Look at Zotero: `now` when the person asks, else only when the last look is old.
#[tauri::command]
pub async fn zotero_sync(
    app: AppHandle,
    state: State<'_, ZoteroState>,
    now: bool,
) -> Result<ZoteroStatus, String> {
    sync_soon(&app, if now { Duration::zero() } else { PATIENCE }, now);
    state.0.status().await
}

/// Use the Zotero library that answers now in place of the one known.
#[tauri::command]
pub async fn zotero_start_over(
    app: AppHandle,
    state: State<'_, ZoteroState>,
    rag: State<'_, RagState>,
    indexing: State<'_, IndexingState>,
    audit: State<'_, AuditState>,
) -> Result<ZoteroStatus, String> {
    state.0.forget(&rag.rag, &indexing).await?;
    audit_change(&audit, "zotero_start_over", json!({}));
    sync_soon(&app, Duration::zero(), false);
    state.0.status().await
}

/// Take Zotero's papers out of the Library. The files stay where they are.
#[tauri::command]
pub async fn zotero_disconnect(
    app: AppHandle,
    state: State<'_, ZoteroState>,
    rag: State<'_, RagState>,
    indexing: State<'_, IndexingState>,
    audit: State<'_, AuditState>,
) -> Result<ZoteroStatus, String> {
    // The choice first: nothing syncs again while the documents go.
    let settings = state.0.choose(Vec::new()).await?;
    broadcast(&app, &settings);
    state.0.forget(&rag.rag, &indexing).await?;
    audit_change(&audit, "zotero_disconnect", json!({}));
    if let Err(e) = app.emit(LIBRARY_CHANGED_EVENT, library_changed_payload(SPACE)) {
        tracing::warn!("Failed to emit {LIBRARY_CHANGED_EVENT}: {e}");
    }
    let status = state.0.status().await?;
    emit_status(&app, &state.0).await;
    Ok(status)
}

/// Show an item in Zotero. Only an address this connector wrote is opened.
#[tauri::command]
pub async fn zotero_open(app: AppHandle, link: String) -> Result<(), String> {
    open(&app, &link)
}

pub fn open(app: &AppHandle, link: &str) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;
    let (library, key) = parse_link(link).ok_or("That is not an item in Zotero.")?;
    app.opener()
        .open_url(library.link(&key), None::<&str>)
        .map_err(|e| format!("Zotero could not be opened: {e}"))
}

#[cfg(test)]
pub mod testing {
    use super::*;
    use shodh_rag::connectors::zotero::testing::FakeZotero;

    /// Connected to all of `zotero`'s own library, and synced.
    pub async fn connected(
        data_dir: &Path,
        zotero: &FakeZotero,
        rag: &RwLock<RAGEngine>,
    ) -> Arc<Service> {
        let service = Arc::new(Service::new(data_dir, zotero.api()));
        let all = ChosenLibrary {
            library: Library::Mine,
            name: String::new(),
            part: Part::Whole,
        };
        service.choose(vec![all]).await.expect("chosen");
        let desk = Desk {
            rag,
            indexing: &IndexingState::default(),
            dois: Vec::new(),
        };
        let done = service.sync(desk, Duration::zero(), false, &|| {}).await;
        done.expect("a sync").expect("a good one");
        service
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use shodh_rag::connectors::zotero::api::ZoteroError;
    use shodh_rag::connectors::zotero::testing::{
        article, collection, stored_pdf, FakeZotero, Mood,
    };

    async fn engine(dir: &Path) -> RwLock<RAGEngine> {
        RwLock::new(crate::agent_tools::testing::engine_with_search_models(dir).await)
    }

    #[tokio::test]
    async fn choosing_syncing_and_disconnecting() {
        let dir = tempfile::tempdir().unwrap();
        let rag = engine(dir.path()).await;
        let zotero = FakeZotero::open().await;
        let missing = dir.path().join("Zotero/storage/BBBBBBB1/a.pdf");
        {
            let mut world = zotero.world();
            world.items = vec![
                article("AAAAAAA1", "Delta rule", "10.1000/delta", &[]),
                stored_pdf("BBBBBBB1", "AAAAAAA1", &missing),
            ];
            world.collections = vec![collection("CCCCCCC1", "Thesis", None)];
            world.groups = vec![(5, "Reading group".into(), Vec::new())];
        }
        let service = Service::new(dir.path(), zotero.api());
        assert!(!service.connected().await);
        let views = service.look().await.unwrap();
        assert_eq!(views.len(), 2);
        assert_eq!(views[1].name, "Reading group");
        assert_eq!(views[0].collections[0].name, "Thesis");

        let service = testing::connected(dir.path(), &zotero, &rag).await;
        let status = service.status().await.unwrap();
        assert!(status.updated.is_some() && status.problem.is_none() && status.progress.is_none());
        assert_eq!((status.counts.papers, status.counts.not_downloaded), (1, 1));
        assert_eq!(
            status.trouble[0].link,
            "zotero://select/library/items/AAAAAAA1"
        );

        // Looked at just now: not again unless asked.
        let indexing = IndexingState::default();
        let desk = || Desk {
            rag: &rag,
            indexing: &indexing,
            dois: Vec::new(),
        };
        zotero.world().mood = Mood::Off;
        assert!(service
            .sync(desk(), PATIENCE, false, &|| {})
            .await
            .is_none());
        let asked = service.sync(desk(), Duration::zero(), true, &|| {}).await;
        assert_eq!(asked, Some(Err(SyncError::Zotero(ZoteroError::Off))));
        let status = service.status().await.unwrap();
        let problem = serde_json::to_value(status.problem.unwrap()).unwrap();
        assert_eq!(problem["kind"], "zotero");
        assert_eq!(problem["detail"], "off");
        assert_eq!(status.counts.papers, 1, "what was read stays");

        service.choose(Vec::new()).await.unwrap();
        service.forget(&rag, &indexing).await.unwrap();
        assert!(rag
            .read()
            .await
            .document_sources()
            .await
            .unwrap()
            .is_empty());
        let status = service.status().await.unwrap();
        assert_eq!(status.counts, Counts::default());
        assert!(status.libraries.is_empty() && status.updated.is_none());
        // Every request was a read: the server refuses any other.
        assert!(zotero.requests().iter().all(|r| r.starts_with("GET /api/")));
    }

    #[tokio::test]
    async fn a_paper_is_found_by_what_names_it() {
        let dir = tempfile::tempdir().unwrap();
        let rag = engine(dir.path()).await;
        let zotero = FakeZotero::open().await;
        let pdf = dir.path().join("Zotero/storage/BBBBBBB1/a.pdf");
        let mut keyed = article("AAAAAAA2", "Delta rule again", "", &[]);
        keyed["data"]["extra"] = json!("Citation Key: yang2025");
        zotero.world().items = vec![
            article("AAAAAAA1", "Delta rule", "10.1000/delta", &[]),
            stored_pdf("BBBBBBB1", "AAAAAAA1", &pdf),
            keyed,
        ];
        let service = testing::connected(dir.path(), &zotero, &rag).await;
        let keys = |asked: String| {
            let service = service.clone();
            async move {
                let found = service.find(&asked).await;
                found.iter().map(|f| f.key.to_string()).collect::<Vec<_>>()
            }
        };
        for (asked, expected) in [
            ("zotero://select/library/items/AAAAAAA2", vec!["AAAAAAA2"]),
            (&*pdf.display().to_string(), vec!["AAAAAAA1"]),
            ("https://doi.org/10.1000/DELTA", vec!["AAAAAAA1"]),
            ("yang2025", vec!["AAAAAAA2"]),
            ("delta rule", vec!["AAAAAAA1"]),
            ("Zotero: Delta rule", vec!["AAAAAAA1"]),
            ("A.pdf", vec!["AAAAAAA1"]),
            ("AAAAAAA2", vec!["AAAAAAA2"]),
            ("Yang delta 2024", vec!["AAAAAAA1", "AAAAAAA2"]),
            ("cooking", vec![]),
            ("  ", vec![]),
        ] {
            assert_eq!(keys(asked.to_string()).await, expected, "{asked}");
        }
    }
}
