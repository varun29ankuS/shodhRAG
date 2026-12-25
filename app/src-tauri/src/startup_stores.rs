//! The stores Shodh starts with, opened while the system builds the main window.
//!
//! The window's page is read through the main thread, which answers no request until
//! the app's setup has finished: every millisecond of setup after the window is created
//! is one the page waits for its first file. Building the window is mostly waiting for
//! the system's browser engine, so the slow part of setup (`shodh.db`, the search index)
//! runs on a thread of its own meanwhile ([`begin`]) and is collected as soon as the
//! window exists ([`Opening::finish`]).
//!
//! Nothing here needs the window or the app handle, and nothing is managed here: setup
//! still hands every state to the app before the page can ask for one.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread::JoinHandle;

use shodh_rag::comprehensive_system::ComprehensiveRAG;
use shodh_rag::research::tables::TableStoreHandle;

use crate::app_settings::{IndexingPrefs, SettingsStore};
use crate::audit_commands::AuditState;
use crate::task_db::TaskDb;

/// Everything opened before the page is served.
pub struct Stores {
    pub audit: AuditState,
    /// The tasks' tables in `shodh.db`; `None` when they could not be opened (tasks stay
    /// in the calendar file).
    pub tasks: Option<Arc<TaskDb>>,
    pub model_dir: PathBuf,
    /// The saved indexing settings: whether search may use the graphics card, and
    /// whether indexing was paused when the app last ran.
    pub indexing: IndexingPrefs,
    pub rag: ComprehensiveRAG,
    /// The evidence tables, already told of every paper `rag` removes.
    pub tables: Arc<TableStoreHandle>,
}

/// The thread's stack: what a main thread has on macOS and Linux, where this work ran
/// before (a spawned thread gets 2 MB, and opening the index is a deep call).
const STACK_BYTES: usize = 8 * 1024 * 1024;

/// Stores being opened on their own thread.
pub struct Opening(JoinHandle<Result<Stores, String>>);

/// Starts opening the stores of `app_data_dir`, which must exist.
pub fn begin(app_data_dir: PathBuf) -> std::io::Result<Opening> {
    std::thread::Builder::new()
        .name("shodh-startup-stores".to_string())
        .stack_size(STACK_BYTES)
        .spawn(move || {
            let model_dir = crate::resolve_model_dir(&app_data_dir);
            tracing::info!("Model directory: {:?}", model_dir);
            open(&app_data_dir, model_dir)
        })
        .map(Opening)
}

impl Opening {
    /// The stores, waiting for them if they are not open yet.
    pub fn finish(self) -> Result<Stores, String> {
        self.0
            .join()
            .unwrap_or_else(|_| Err("opening the app's data stopped unexpectedly".to_string()))
    }
}

/// Only the document index is needed to start: without `shodh.db` the parts that use it
/// say so themselves.
fn open(app_data_dir: &Path, model_dir: PathBuf) -> Result<Stores, String> {
    // Audit log first, so every later event can be recorded.
    let audit = AuditState::open(app_data_dir);
    let tasks = audit
        .database()
        .and_then(|(path, key)| match TaskDb::open(&path, key.as_ref()) {
            Ok(db) => Some(Arc::new(db)),
            Err(e) => {
                tracing::warn!(error = %e, "tasks stay in the calendar file");
                None
            }
        });
    let indexing = SettingsStore::in_dir(app_data_dir)
        .load()
        .map(|s| s.indexing)
        .unwrap_or_else(|e| {
            tracing::warn!(error = %e, "settings unreadable; indexing runs, search may use the GPU");
            Default::default()
        });

    // Without the search models (first run) the engine starts in a "needs setup" state;
    // the frontend offers `install_search_models`, which attaches them without a restart.
    let mut config = shodh_rag::config::RAGConfig::default();
    config.embedding.model_dir = model_dir.clone();
    config.embedding.use_e5 = true;
    // The vector index dimension must match the model that will be attached: the
    // installed E5 variant, else the pinned E5 base (768).
    config.embedding.dimension = shodh_rag::embeddings::e5::E5Config::auto_detect(&model_dir)
        .map(|c| c.dimension)
        .unwrap_or(768);
    config.data_dir = app_data_dir.to_path_buf();
    config.embedding.compute = crate::indexing_control::compute_preference(indexing.use_gpu);
    let mut rag = tauri::async_runtime::block_on(ComprehensiveRAG::new(config))
        .map_err(|e| format!("{e:#}"))?;
    if !rag.has_search_models() {
        tracing::warn!("Search models are not installed; search needs first-run setup");
    }

    // A paper that leaves the index (any removal: a source, a deleted file, a reset) is
    // forgotten by the evidence tables too. The handle is the engine's removal observer
    // from the start, whether or not the database opens: a removal it cannot report is
    // written down and reported on a later start.
    let tables = Arc::new(TableStoreHandle::new(audit.database()));
    rag.set_removal_observer(Some(tables.clone()));
    let settled = tauri::async_runtime::block_on(rag.settle_forgotten());
    if settled > 0 {
        tracing::info!(files = settled, "removed files forgotten by tables");
    }

    Ok(Stores {
        audit,
        tasks,
        model_dir,
        indexing,
        rag,
        tables,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_folder_opens_with_its_database_and_no_search_models() {
        let data = tempfile::tempdir().unwrap();
        let models = tempfile::tempdir().unwrap();
        let stores = open(data.path(), models.path().to_path_buf()).unwrap();

        assert!(stores.audit.log().is_some());
        assert!(stores.tasks.unwrap().load().unwrap().is_empty());
        assert!(data.path().join(crate::audit_commands::DB_FILE).is_file());
        assert_eq!(stores.model_dir, models.path());
        assert_eq!(stores.indexing, IndexingPrefs::default());
        assert!(!stores.rag.has_search_models());
    }

    #[test]
    fn the_saved_indexing_settings_are_the_ones_opened_with() {
        let data = tempfile::tempdir().unwrap();
        let models = tempfile::tempdir().unwrap();
        SettingsStore::in_dir(data.path())
            .update(|s| {
                s.indexing.paused = true;
                s.indexing.use_gpu = false;
                Ok(())
            })
            .unwrap();
        let stores = open(data.path(), models.path().to_path_buf()).unwrap();

        assert!(stores.indexing.paused);
        assert!(!stores.indexing.use_gpu);
    }

    #[test]
    fn a_thread_that_stops_is_an_error_and_not_a_panic() {
        let opening = Opening(std::thread::spawn(|| panic!("stopped")));
        assert!(opening.finish().is_err());
    }
}
