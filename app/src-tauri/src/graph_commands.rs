//! The citation graph's commands: build it (Library → Graph), read its status, the graph
//! view, a paper page, method and dataset pages, and paper filters.
//!
//! Building scans the indexed PDFs and, only when the user's privacy policy allows the web
//! (Local-only mode off and web access on, read fail-closed) and the user asked for it,
//! looks papers up on OpenAlex. Otherwise the build reads only OpenAlex answers already
//! cached on this computer and sends nothing.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use shodh_rag::harness::web::SafeClient;
use shodh_rag::inbox::{InboxKind, InboxLink, InboxStatus};
use shodh_rag::research::citations::graph::GraphSize;
use shodh_rag::research::citations::identity::KnownPaper;
use shodh_rag::research::citations::views::{
    concept_view, find, graph_view, paper_view, ConceptView, GraphView, PaperView,
};
use shodh_rag::research::citations::{
    BuildProgress, BuildReport, PaperFilter, PaperNode, Resolver,
};
use shodh_rag::research::results::ResultRecord;
use shodh_rag::research::snippets::{Snippet, SnippetQuery};
use tauri::{AppHandle, Emitter, Manager, State};

use crate::agent_tools::web_block_reason;
use crate::inbox_commands;
use crate::research_commands::{
    broadcast_change, disk_spelling, indexed_pdfs, ResearchCommandError, ResearchCommandResult,
    ResearchState,
};

/// Emitted with a [`BuildProgress`] while the graph builds.
pub const GRAPH_PROGRESS_EVENT: &str = "citation-graph-progress";
/// Inbox id of the graph build (one build at a time).
const GRAPH_INBOX_ID: &str = "citation_graph";
/// Most papers a filter returns.
const MAX_FOUND: usize = 500;

/// Whether a build is running (one at a time).
static BUILDING: AtomicBool = AtomicBool::new(false);

struct BuildingGuard;

impl BuildingGuard {
    fn acquire() -> Option<Self> {
        BUILDING
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .ok()
            .map(|_| BuildingGuard)
    }
}

impl Drop for BuildingGuard {
    fn drop(&mut self) {
        BUILDING.store(false, Ordering::SeqCst);
    }
}

fn data_dir(app: &AppHandle) -> ResearchCommandResult<std::path::PathBuf> {
    crate::profile::app_data_dir(app).map_err(|e| ResearchCommandError::unavailable(e.to_string()))
}

/// The graph's state for the Library.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphStatus {
    pub report: Option<BuildReport>,
    pub size: GraphSize,
    /// Whether a build may look papers up online now.
    pub online_allowed: bool,
    /// Why it may not, when it may not.
    pub online_blocked_reason: Option<String>,
    pub building: bool,
}

/// Loads the graph of an earlier session in the background, so search can rank with it
/// from the start. Silent when the services cannot open yet (no search models).
pub fn warm(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
        let state = app.state::<ResearchState>();
        let Ok(services) = state.services().await else {
            return;
        };
        if let Err(e) = services.citations.graph(&services.results).await {
            tracing::warn!(target: "shodh::research", error = %e, "citation graph not loaded");
        }
    });
}

#[tauri::command]
pub async fn paper_graph_status(
    app: AppHandle,
    state: State<'_, ResearchState>,
) -> ResearchCommandResult<GraphStatus> {
    let services = state.services().await?;
    let graph = services.citations.graph(&services.results).await?;
    let blocked = web_block_reason(&data_dir(&app)?);
    Ok(GraphStatus {
        report: services.citations.report().await?,
        size: graph.size(),
        online_allowed: blocked.is_none(),
        online_blocked_reason: blocked,
        building: BUILDING.load(Ordering::SeqCst),
    })
}

/// Builds the graph of the indexed PDFs. With `online`, papers are looked up on OpenAlex
/// when the privacy policy allows the web; otherwise only cached answers are used.
#[tauri::command]
pub async fn paper_graph_build(
    app: AppHandle,
    state: State<'_, ResearchState>,
    rag: State<'_, crate::rag_commands::RagState>,
    online: Option<bool>,
) -> ResearchCommandResult<BuildReport> {
    let _guard = BuildingGuard::acquire().ok_or_else(|| ResearchCommandError {
        code: "conflict",
        message: "The graph is already being built.".to_string(),
    })?;
    let services = state.services().await?;
    let resolver = resolver_for(
        &data_dir(&app)?,
        online.unwrap_or(false),
        services.db.clone(),
        Arc::new(SafeClient::system()),
    );
    let files: Vec<String> = indexed_pdfs(&rag.rag)
        .await
        .into_iter()
        .map(|f| disk_spelling(&f))
        .collect();
    let emitter = app.clone();
    let progress = move |p: BuildProgress| {
        if let Err(e) = emitter.emit(GRAPH_PROGRESS_EVENT, &p) {
            tracing::debug!(target: "shodh::research", error = %e, "graph progress not sent");
        }
    };
    let link = Some(InboxLink::new("library", None));
    inbox_commands::post(
        &app,
        inbox_commands::work_item(
            GRAPH_INBOX_ID.into(),
            InboxKind::CitationGraph,
            InboxStatus::Working,
            "Building the citation graph",
            Some(format!("{} indexed PDFs", files.len())),
            link.clone(),
        ),
    )
    .await;
    let built = services
        .citations
        .build_knowing(
            &files,
            &known_papers(&app).await,
            &services.results,
            &resolver,
            &progress,
        )
        .await;
    let item = match &built {
        Ok(report) => inbox_commands::work_item(
            GRAPH_INBOX_ID.into(),
            InboxKind::CitationGraph,
            InboxStatus::Done,
            "Citation graph built",
            Some(format!(
                "{} papers, {} references{}",
                report.files,
                report.references,
                if report.failed.is_empty() {
                    String::new()
                } else {
                    format!(", {} files could not be read", report.failed.len())
                }
            )),
            link,
        ),
        Err(e) => inbox_commands::work_item(
            GRAPH_INBOX_ID.into(),
            InboxKind::CitationGraph,
            InboxStatus::Failed,
            "The citation graph was not built",
            Some(e.to_string()),
            link,
        ),
    };
    inbox_commands::post(&app, item).await;
    let report = built?;
    broadcast_change(&app, "graph", None);
    Ok(report)
}

/// What the user's reference manager says about PDFs in the Library.
async fn known_papers(app: &AppHandle) -> std::collections::HashMap<String, KnownPaper> {
    match crate::connectors::zotero::service(app) {
        Some(service) => service.known_papers().await,
        None => std::collections::HashMap::new(),
    }
}

/// The user's reference manager corrected a paper: the graph follows, from the scans and
/// answers it has, with nothing parsed or looked up. A graph never built stays unbuilt, and
/// a build going on now is left to finish: the next change or build catches up.
pub async fn reference_data_changed(app: &AppHandle) {
    let Some(_guard) = BuildingGuard::acquire() else {
        return;
    };
    let Ok(services) = app.state::<ResearchState>().services().await else {
        return;
    };
    if !matches!(services.citations.report().await, Ok(Some(_))) {
        return;
    }
    let (scans, _) = crate::paper_alerts::library_sources(app).await;
    let scanned: std::collections::HashSet<String> = scans
        .iter()
        .filter_map(|scan| {
            let scan: serde_json::Value = serde_json::from_str(scan).ok()?;
            Some(shodh_rag::research::path_key(scan["filePath"].as_str()?))
        })
        .collect();
    let files: Vec<String> = indexed_pdfs(&app.state::<crate::rag_commands::RagState>().rag)
        .await
        .into_iter()
        .filter(|file| scanned.contains(file))
        .map(|file| disk_spelling(&file))
        .collect();
    let built = services
        .citations
        .build_knowing(
            &files,
            &known_papers(app).await,
            &services.results,
            &Resolver::cache_only(services.db.clone()),
            &|_| {},
        )
        .await;
    match built {
        Ok(_) => broadcast_change(app, "graph", None),
        Err(e) => {
            tracing::warn!(target: "shodh::research", error = %e, "the citation graph does not follow a correction yet")
        }
    }
}

/// The resolver of a build: online only when the user asked for it and the stored
/// privacy policy allows the web (Local-only mode off, web access on); an unreadable
/// policy counts as not allowing it. Otherwise only answers cached on this computer are
/// read and nothing is sent.
pub fn resolver_for(
    data_dir: &std::path::Path,
    online: bool,
    db: Arc<shodh_rag::research::ResearchDb>,
    transport: Arc<dyn shodh_rag::research::citations::ScholarlyTransport>,
) -> Resolver {
    if online && web_block_reason(data_dir).is_none() {
        Resolver::online(transport, db)
    } else {
        Resolver::cache_only(db)
    }
}

#[tauri::command]
pub async fn paper_graph_view(state: State<'_, ResearchState>) -> ResearchCommandResult<GraphView> {
    let services = state.services().await?;
    let graph = services.citations.graph(&services.results).await?;
    Ok(graph_view(&graph))
}

/// A paper page: the graph's view of the paper, and for a library paper its results and
/// snippets.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PaperDetail {
    #[serde(flatten)]
    pub view: PaperView,
    pub results: Vec<ResultRecord>,
    pub snippets: Vec<Snippet>,
}

/// The page of a paper named by graph id, file path, arXiv id, DOI or title.
pub async fn paper_detail(
    state: &ResearchState,
    paper: &str,
) -> ResearchCommandResult<PaperDetail> {
    let services = state.services().await?;
    let graph = services.citations.graph(&services.results).await?;
    let node = graph.find(paper).ok_or_else(|| ResearchCommandError {
        code: "not_found",
        message: if graph.papers().is_empty() {
            "The paper graph has not been built yet (Library → Graph → Build).".to_string()
        } else {
            format!("No paper in the graph matches \"{paper}\".")
        },
    })?;
    let view = paper_view(&graph, &node.id).ok_or_else(|| ResearchCommandError {
        code: "not_found",
        message: format!("No paper in the graph matches \"{paper}\"."),
    })?;
    let (results, snippets) = match &view.paper.file_path {
        Some(file) => {
            let results = services.results.list(file).await?.results;
            let snippets = services
                .snippets
                .list(&SnippetQuery {
                    file_path: Some(file.clone()),
                    text: None,
                    scopes: Vec::new(),
                    within: None,
                    limit: Some(100),
                })
                .await?;
            (results, snippets)
        }
        None => (Vec::new(), Vec::new()),
    };
    Ok(PaperDetail {
        view,
        results,
        snippets,
    })
}

#[tauri::command]
pub async fn paper_get(
    state: State<'_, ResearchState>,
    paper: String,
) -> ResearchCommandResult<PaperDetail> {
    paper_detail(&state, &paper).await
}

#[tauri::command]
pub async fn papers_find(
    state: State<'_, ResearchState>,
    filter: PaperFilter,
) -> ResearchCommandResult<Vec<PaperNode>> {
    let services = state.services().await?;
    let graph = services.citations.graph(&services.results).await?;
    Ok(find(&graph, &filter, MAX_FOUND))
}

/// Input of [`paper_concept`].
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConceptInput {
    /// `method` or `dataset`.
    pub kind: String,
    /// Canonical id (`method:deltanet`) or label as printed.
    pub id: String,
}

#[tauri::command]
pub async fn paper_concept(
    state: State<'_, ResearchState>,
    concept: ConceptInput,
) -> ResearchCommandResult<ConceptView> {
    let services = state.services().await?;
    let graph = services.citations.graph(&services.results).await?;
    concept_view(&graph, &concept.kind, &concept.id).ok_or_else(|| ResearchCommandError {
        code: "not_found",
        message: format!(
            "The {} \"{}\" is not in the graph (methods and datasets come from results extracted from papers' tables).",
            concept.kind, concept.id
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_users_policy_lets_a_build_look_papers_up_online() {
        use crate::app_settings::{SettingsStore, SETTINGS_FILE};
        let dir = tempfile::tempdir().unwrap();
        let db = Arc::new(
            shodh_rag::research::ResearchDb::open(&dir.path().join("shodh.db"), None).unwrap(),
        );
        let transport: Arc<dyn shodh_rag::research::citations::ScholarlyTransport> =
            Arc::new(SafeClient::system());
        let online = |asked: bool| {
            resolver_for(dir.path(), asked, db.clone(), transport.clone()).is_online()
        };
        // Default policy: web access on, Local-only off.
        assert!(online(true));
        assert!(!online(false), "not asked: cache only");
        let store = SettingsStore::in_dir(dir.path());
        store
            .update(|s| {
                s.policy.local_only = true;
                Ok(())
            })
            .unwrap();
        assert!(!online(true), "Local-only mode sends nothing");
        store
            .update(|s| {
                s.policy.local_only = false;
                s.policy.web_access = false;
                Ok(())
            })
            .unwrap();
        assert!(!online(true), "web access off sends nothing");
        std::fs::write(dir.path().join(SETTINGS_FILE), "{not json").unwrap();
        assert!(!online(true), "an unreadable policy fails closed");
    }

    #[test]
    fn only_one_build_runs_at_a_time() {
        let first = BuildingGuard::acquire();
        assert!(first.is_some());
        assert!(BuildingGuard::acquire().is_none());
        drop(first);
        assert!(BuildingGuard::acquire().is_some());
    }
}
