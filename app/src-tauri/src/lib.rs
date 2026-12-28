mod answer_check_commands;
mod api_key_store;
mod app_settings;
mod audit_commands;
mod background;
mod builtin_model_commands;
#[cfg(test)]
mod builtin_model_live_tests;
mod connect_commands;
mod connection_health;
mod connectors;
mod creation_commands;
mod creations;
mod database_commands;
mod desktop_control;
mod document_upload_commands;
mod durable_file;
mod enhanced_rag_commands;
mod file_watcher;
mod graph_commands;
mod image_upload_commands;
mod inbox_commands;
mod indexing_control;
mod launch_probe;
mod library_profile;
mod library_share;
mod listen_commands;
mod llm_bootstrap;
mod llm_commands;
mod log_file;
mod log_filter;
mod mcp;
mod mcp_commands;
mod memory_commands;
mod memory_learn;
mod microphone;
mod model_fallback;
mod model_picker_commands;
mod notices;
mod notifications;
mod paper_alerts;
mod pdf_export;
mod personality;
mod phone_link;
mod profile;
mod proposal_commands;
mod rag_commands;
mod recall_commands;
mod reminders;
mod research_commands;
mod review;
mod scan_reader;
mod screen_context;
mod search_model_switch;
mod search_models_commands;
mod search_warmup;
mod shutdown;
mod source_viewer_commands;
mod space_manager;
mod startup;
mod startup_stores;
mod storage_commands;
mod store_notices;
mod system_jobs;
mod table_commands;
mod table_model_commands;
mod task_db;
mod task_repeat;
mod task_risk;
mod today_brief;
mod ui_state_commands;
mod updater;
mod visual_commands;
mod voice_commands;
mod whats_new;
mod workspace_commands;

// Unified chat system modules
mod acl_manifest;
mod agent_coverage;
mod agent_session_commands;
mod agent_tools;
mod agent_transcript;
mod automation_agent;
mod automations;
mod calendar_commands;
mod calendar_store;
mod code_intel_commands;
mod code_map_commands;
mod code_review_commands;
mod conversation_commands;
mod conversation_turns;
mod design_check_commands;
mod dock_layer;
mod engine_commands;
mod event_emitter;

use tauri::Manager;

// The Slack card's commands are registered as `slack::…` (one module level, as the
// agent coverage check reads them).
use connectors::{calendar, drive, email, github, slack, slack_index, tally, telegram, zotero};
// Settings → General → Screen's commands, registered one module level deep too.
use desktop_control::commands as control_commands;
use notices::commands as notice_commands;
use personality::commands as personality_commands;
use review::commands as review_commands;
use screen_context::commands as screen_commands;

use enhanced_rag_commands::IndexingState;
use llm_commands::{ApiKeys, LLMState};
use rag_commands::{AppPaths, RagState};
use shodh_rag::llm::LLMConfig;
use space_manager::SpaceManager;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::sync::RwLock as AsyncRwLock;

/// Resolve the directory holding the search models (E5 + reranker).
///
/// 1. `MODEL_PATH` environment variable: always used when set (explicit
///    override, also the install target).
///
/// Otherwise the first directory that already contains `multilingual-e5-base/`:
/// 2. Adjacent to the executable: `<exe_dir>/models/`
/// 3. Two levels up from the executable: `<exe_dir>/../../models/`
/// 4. Inside app data: `<app_data_dir>/models/`
///
/// When none has the models yet (first run), this is where
/// `install_search_models` downloads them:
/// - debug builds: the checkout's `models/` (from `CARGO_MANIFEST_DIR`);
/// - release builds: `<app_data_dir>/models/` — never a build-machine path.
fn resolve_model_dir(app_data_dir: &std::path::Path) -> PathBuf {
    let e5_subdir = shodh_rag::embeddings::model_store::E5_DIR;

    // 1. Explicit env var
    if let Some(env_path) = std::env::var_os("MODEL_PATH").filter(|p| !p.is_empty()) {
        let p = PathBuf::from(env_path);
        tracing::info!("Model dir from MODEL_PATH env var: {:?}", p);
        return p;
    }

    // 2. Adjacent to executable
    if let Ok(exe) = std::env::current_exe() {
        if let Some(exe_dir) = exe.parent() {
            let candidate = exe_dir.join("models");
            if candidate.join(e5_subdir).exists() {
                tracing::info!("Model dir adjacent to exe: {:?}", candidate);
                return candidate;
            }

            // 3. Two levels up (dev layout: target/debug/ → project root)
            if let Some(grandparent) = exe_dir.parent().and_then(|p| p.parent()) {
                let candidate = grandparent.join("models");
                if candidate.join(e5_subdir).exists() {
                    tracing::info!("Model dir from dev layout: {:?}", candidate);
                    return candidate;
                }
            }
        }
    }

    // 4. App data directory
    let candidate = app_data_dir.join("models");
    if candidate.join(e5_subdir).exists() {
        tracing::info!("Model dir from app data: {:?}", candidate);
        return candidate;
    }

    // Not installed anywhere yet: choose the install location.
    if cfg!(debug_assertions) {
        if let Some(repo_root) = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(|p| p.parent())
        {
            let dev = repo_root.join("models");
            tracing::info!("Search models not installed; dev install dir: {:?}", dev);
            return dev;
        }
    }
    tracing::info!("Search models not installed; install dir: {:?}", candidate);
    candidate
}

/// Report a setup failure that leaves the app unable to start.
fn setup_error(context: &str, error: impl std::fmt::Display) -> Box<dyn std::error::Error> {
    let message = format!("{context}: {error}");
    tracing::error!("{}", message);
    message.into()
}

pub use library_share::{endpoint_of as library_endpoint_of, run_bridge as run_library_bridge};

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // Shodh's own lines from INFO, the libraries' internals from WARN (`log_filter`);
    // `RUST_LOG` replaces that for a developer's session.
    tracing_subscriber::fmt()
        .with_env_filter(log_filter::from_env())
        .with_target(false)
        .with_ansi(false)
        .with_writer(log_file::Writer::default)
        .init();

    // The data folder decides everything below, so it is fixed first.
    let profile = match profile::init() {
        Ok(profile) => profile,
        Err(e) => {
            tracing::error!("{}", e);
            std::process::exit(2);
        }
    };
    if let Some(dir) = profile.data_dir() {
        tracing::info!("Separate profile from {}: {:?}", profile::DATA_DIR_ENV, dir);
    }

    let mut builder = tauri::Builder::default();
    if profile.uses_single_instance() {
        // First, so a second launch exits before it opens any data.
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
            background::on_second_launch(app, &args);
        }));
    }
    let app = builder
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_fs::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(
            // macOS: a launch agent (the builder's default launcher).
            tauri_plugin_autostart::Builder::new()
                .arg(background::BACKGROUND_FLAG)
                .app_name(background::AUTOSTART_ENTRY)
                .build(),
        )
        .plugin(tauri_plugin_updater::Builder::new().build())
        .on_window_event(|window, event| {
            // The Artifacts preview window: its place, its end, and closing with Shodh.
            creations::preview_window::on_window_event(window, event);
            background::on_window_event(window, event);
            voice_commands::on_window_event(window, event);
            listen_commands::on_window_event(window, event);
        })
        // Each page load (the first, and any reload) is drawn at the saved text size.
        .on_page_load(|webview, payload| {
            if payload.event() == tauri::webview::PageLoadEvent::Finished {
                app_settings::on_page_loaded(webview);
            }
            // A (re)load of the main window starts with no conversation shown:
            // the code map leases of the page before it are given back.
            if payload.event() == tauri::webview::PageLoadEvent::Started && webview.label() == "main" {
                // Nothing reports the Artifacts pane for the page before it:
                // the embedded preview hides until the new page does.
                creations::preview_embed::main_reloaded(webview.app_handle());
                // Nobody listens to what the page before it had begun to say.
                voice_commands::hush(webview.app_handle());
                // Nor does it record any more.
                listen_commands::stop(webview.app_handle());
                #[cfg(windows)]
                microphone::forget_answer(webview, payload.url());
                if let Some(maps) = webview.app_handle().try_state::<code_map_commands::CodeMapState>() {
                    let released = maps.release_all();
                    if released > 0 {
                        tracing::info!(target: "shodh::code_map", released, "code map leases of a reloaded window given back");
                    }
                }
            }
        })
        // Creator mode's previews: agent-built pages, served only to their own
        // preview window, which holds no grants (creations/preview.rs, preview_window.rs).
        .register_asynchronous_uri_scheme_protocol(
            creations::preview::SCHEME,
            creation_commands::preview_protocol,
        )
        .manage(shutdown::ShutdownState::default())
        .manage(code_review_commands::CodeReviewState::default())
        .manage(design_check_commands::DesignCheckState::default())
        .setup(|app| {
            // Installed builds have no console: from here on the log is also kept in
            // `<app data>/logs/shodh.log`. A folder that can't be written keeps stderr only.
            match profile::app_data_dir(app.handle())
                .map_err(|e| e.to_string())
                .and_then(|dir| log_file::open(&dir.join("logs")).map_err(|e| e.to_string()))
            {
                Ok(path) => tracing::info!("Shodh {} log: {:?}", app.package_info().version, path),
                Err(e) => tracing::warn!("The log file could not be opened: {}", e),
            }
            updater::log_install_kind();
            // Get app data directory for persistent storage. Without it
            // nothing can be stored, so this is the one fatal setup error.
            let app_data_dir = crate::profile::app_data_dir(app.handle())
                .map_err(|e| setup_error("Failed to resolve the app data directory", e))?;
            std::fs::create_dir_all(&app_data_dir)
                .map_err(|e| setup_error("Failed to create the app data directory", e))?;
            tracing::info!("App data directory: {:?}", app_data_dir);
            // The databases and the search index open while the window is built; the page
            // gets no file before setup ends (see startup_stores.rs).
            let stores = startup_stores::begin(app_data_dir.clone())
                .map_err(|e| setup_error("Failed to start opening the app's data", e))?;

            // The main window is created here rather than from the config, so
            // its WebView storage follows the profile. Logged on both sides so
            // a startup that never shows a window says which side it stopped on.
            tracing::info!("Creating the main window");
            for config in app.config().app.windows.iter() {
                let window = profile::webview_defaults(tauri::WebviewWindowBuilder::from_config(
                    app.handle(),
                    config,
                )?)
                .on_permission_request(microphone::answer)
                .build()?;
                #[cfg(windows)]
                microphone::keep_no_answer(window.as_ref());
                #[cfg(not(windows))]
                drop(window);
            }
            tracing::info!("Main window created");
            let startup_stores::Stores {
                audit: audit_state,
                tasks,
                model_dir,
                indexing: indexing_prefs,
                rag: mut default_rag,
                tables: table_handle,
            } = stores
                .finish()
                .map_err(|e| setup_error("Failed to open the document index", e))?;
            // Drawn at the user's text size from the start.
            app_settings::apply_saved_text_size(app.handle());
            // Notices about damaged data files reach the window from here on;
            // earlier ones are listed by `store_notices`.
            // Only after the stores' thread has finished: the main thread waits for it
            // above, so nothing on it may wait for the window.
            store_notices::attach(app.handle());

            // Leftover answer-engine downloads that can never resume (earlier builds wrote
            // them under random names) are removed; the current one is kept to resume.
            {
                let dir = app_data_dir.clone();
                tauri::async_runtime::spawn(async move {
                    shodh_rag::harness::sidecar::sweep_stale_downloads(&dir).await;
                });
            }

            audit_state.spawn_retention();
            // Tasks live in shodh.db from here on; the calendar file's are moved there on
            // their first read. Without the database they stay in the file.
            if let Some(db) = tasks {
                task_db::use_database(&app_data_dir, db);
            }
            app.manage(audit_state);
            // Desktop notifications, before anything that sends one.
            app.manage(notifications::NotificationState::load(&app_data_dir));
            notifications::start(app.handle());

            app.manage(search_models_commands::SearchModelsState::new(
                model_dir.clone(),
            ));
            // The optional answer checking model: made available in the background
            // when its files are installed and verify (it loads on first use).
            app.manage(answer_check_commands::AnswerCheckState::new(
                model_dir.clone(),
            ));
            let answer_check_handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                let loaded = tokio::task::spawn_blocking(move || {
                    answer_check_handle
                        .state::<answer_check_commands::AnswerCheckState>()
                        .load_if_installed()
                })
                .await;
                match loaded {
                    Ok(Ok(true)) => tracing::info!("Answer checking model available"),
                    Ok(Ok(false)) => tracing::info!(
                        "Answer checking model not installed; answers are checked for topic and numbers only"
                    ),
                    Ok(Err(e)) => tracing::warn!("{e}"),
                    Err(e) => tracing::warn!("Answer checking model load task failed: {e}"),
                }
            });

            // The optional voice, made available the same way.
            app.manage(voice_commands::VoiceState::new(model_dir.clone()));
            let voice_handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                let loaded = tokio::task::spawn_blocking(move || {
                    voice_handle
                        .state::<voice_commands::VoiceState>()
                        .load_if_installed()
                })
                .await;
                match loaded {
                    Ok(Ok(true)) => tracing::info!("Voice available"),
                    Ok(Ok(false)) => tracing::info!("Voice not installed"),
                    Ok(Err(e)) => tracing::warn!("Voice not loaded: {e}"),
                    Err(e) => tracing::warn!("Voice load task failed: {e}"),
                }
            });

            // The optional listening model, made available the same way.
            app.manage(listen_commands::ListenState::new(model_dir.clone()));
            let listen_handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                let loaded = tokio::task::spawn_blocking(move || {
                    listen_handle
                        .state::<listen_commands::ListenState>()
                        .load_if_installed()
                })
                .await;
                match loaded {
                    Ok(Ok(true)) => tracing::info!("Listening available"),
                    Ok(Ok(false)) => tracing::info!("Listening model not installed"),
                    Ok(Err(e)) => tracing::warn!("Listening model not loaded: {e}"),
                    Err(e) => tracing::warn!("Listening model load task failed: {e}"),
                }
            });

            // The optional table structure model, loaded the same way.
            app.manage(table_model_commands::TableModelState::new(model_dir.clone()));
            let table_model_handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                let loaded = tokio::task::spawn_blocking(move || {
                    table_model_handle
                        .state::<table_model_commands::TableModelState>()
                        .load_if_installed()
                })
                .await;
                match loaded {
                    Ok(Ok(true)) => tracing::info!("Table model available"),
                    Ok(Ok(false)) => tracing::info!(
                        "Table model not installed; tables are read with the layout heuristics only"
                    ),
                    Ok(Err(e)) => tracing::warn!("Table model not loaded: {e}"),
                    Err(e) => tracing::warn!("Table model load task failed: {e}"),
                }
            });

            // Initialize SpaceManager with persistent storage
            let space_manager = SpaceManager::with_data_dir(app_data_dir.clone());
            // Files outside a separate profile's folder belong to the normal one.
            let space_manager = if profile::active().is_separate() {
                space_manager.without_legacy_cleanup()
            } else {
                space_manager
            };

            // Create app paths
            let app_paths = AppPaths {
                data_dir: app_data_dir.clone(),
                db_path: app_data_dir.join("kalki_data"),
            };

            // Initialize LLMState FIRST so RagState can reference its manager
            let shared_llm_manager = Arc::new(AsyncRwLock::new(None));

            app.manage(model_picker_commands::ModelPickerState::default());
            app.manage(model_fallback::FallbackState::default());
            app.manage(connect_commands::ConnectState::default());
            app.manage(connection_health::ConnectionHealthState::default());
            app.manage(LLMState {
                manager: shared_llm_manager.clone(),
                config: Arc::new(Mutex::new(LLMConfig::default())),
                api_keys: Arc::new(Mutex::new(ApiKeys::default())),
            });

            // The models Shodh runs itself: set up only, nothing is read or started.
            app.manage(builtin_model_commands::BuiltInModelState::new(
                app.handle(),
                &app_data_dir,
            )?);

            // Load provider API keys saved in the OS credential store, then
            // apply the opt-in SHODH_LLM_PROVIDER / SHODH_LLM_MODEL environment
            // configuration. Order matters: environment keys override stored ones.
            // `models_loaded` turns true at the end, so background work that calls a
            // model (evidence table fills) never starts before the model and key are known.
            let (models_loaded_tx, models_loaded) = tokio::sync::watch::channel(false);
            // The removed sign-ins' launch step waits for the model settings too.
            let sign_ins_loaded = models_loaded.clone();
            let llm_bootstrap_handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                let llm_state = llm_bootstrap_handle.state::<LLMState>();
                // Once: keys from the environment are saved in the OS
                // credential store (a saved key wins over the environment at run time).
                let migrate_handle = llm_bootstrap_handle.clone();
                if let Err(e) = tokio::task::spawn_blocking(move || {
                    connect_commands::migrate_env_keys_once(&migrate_handle)
                })
                .await
                {
                    tracing::warn!("Environment key migration failed: {}", e);
                }
                // A key saved or removed while the store is read is not
                // overwritten with the copy read before.
                let since = llm_state
                    .api_keys
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .generations();
                match tokio::task::spawn_blocking(api_key_store::load_all).await {
                    Ok(stored) => {
                        let merged = llm_state
                            .api_keys
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .merge_missing(stored, &since);
                        if merged > 0 {
                            tracing::info!(
                                "Loaded {} provider API key(s) from the OS credential store",
                                merged
                            );
                        }
                    }
                    Err(e) => tracing::warn!("Loading stored API keys failed: {}", e),
                }
                let environment = match llm_bootstrap::configure_from_environment(&llm_state).await {
                    Ok(Some(configured)) => {
                        tracing::info!(
                            "LLM configured from environment: {}",
                            configured.description
                        );
                        configured.model
                    }
                    Ok(None) => None,
                    Err(e) => {
                        tracing::warn!("LLM environment configuration failed: {}", e);
                        None
                    }
                };
                // The saved model choice applies unless the environment set one.
                model_picker_commands::apply_startup_choice(&llm_bootstrap_handle, environment)
                    .await;
                let _ = models_loaded_tx.send(true);
                // The top bar's connection status: checked once keys are
                // loaded, in the background, without spending a chat request.
                connection_health::check_at_startup(&llm_bootstrap_handle);
            });

            // The citation graph ranks library files for queries about papers and
            // citations; search reads the same snapshot the graph commands build.
            let graph_slot: shodh_rag::research::citations::GraphSlot = Default::default();
            default_rag.set_source_ranker(Some(Arc::new(
                shodh_rag::research::citations::GraphRanker::new(graph_slot.clone()),
            )));
            app.manage(table_handle.clone());
            // PDFs indexed with table-candidate pages are refined in the background.
            let refinement = table_model_commands::spawn_refinement(app.handle(), &mut default_rag);
            // Scans read without the scan reader (installed before it shipped)
            // are offered the install once and read again after it.
            app.manage(scan_reader::ScanReaderState::new(&app_data_dir));
            let scan_reader_reports = scan_reader::connect(&mut default_rag);
            scan_reader::start_worker(app.handle().clone(), scan_reader_reports);
            // Scans are read in a child process (this executable, started for
            // OCR only), stopped after a minute without work: OCR's memory and
            // threads never stay in the app, and a stuck reader can be killed.
            match shodh_rag::processing::ocr::worker::WorkerCommand::current_exe() {
                Ok(command) => {
                    let worker = default_rag.use_ocr_worker(command.clone());
                    // Pasted images (and screen reads) are read in a child of their
                    // own at normal priority, so they never wait behind indexing,
                    // with the model the indexing child reads with (read at each
                    // image: the model may be installed after start-up). The child
                    // starts on the first image.
                    let screen_worker = shodh_rag::processing::ocr::worker::screen_ocr_worker(
                        command,
                        default_rag.ocr_model_dir(),
                    );
                    let index_worker = worker.clone();
                    app.manage(screen_context::ocr::ScreenOcr::new(
                        Some(screen_worker.clone()),
                        Arc::new(move || index_worker.model_dir()),
                    ));
                    // The legacy Office reader's and the screen reader's children
                    // are stopped when idle too.
                    let mut children = vec![
                        worker as Arc<dyn shodh_rag::lazy_model::IdleUnload>,
                        screen_worker as Arc<dyn shodh_rag::lazy_model::IdleUnload>,
                    ];
                    if let Some(office) = default_rag.office_worker() {
                        children.push(office as Arc<dyn shodh_rag::lazy_model::IdleUnload>);
                    }
                    tauri::async_runtime::spawn(shodh_rag::lazy_model::unload_idle_models(
                        children,
                        shodh_rag::processing::ocr::worker::IDLE,
                    ));
                }
                Err(e) => {
                    tracing::warn!(
                        error = %format!("{e:#}"),
                        "OCR runs in the app process: its executable was not found"
                    );
                    // No OCR child: pasted images are read by the system OCR
                    // where there is one, and say they could not be read elsewhere.
                    let model_dir = default_rag.ocr_model_dir();
                    app.manage(screen_context::ocr::ScreenOcr::new(
                        None,
                        Arc::new(move || model_dir.clone()),
                    ));
                }
            }
            // Screen context: the shortcut's state and the recent reads, both empty
            // (the shortcut is registered after the window's first load, when on).
            app.manage(screen_context::hotkey::HotkeyState::default());
            app.manage(screen_context::store::ReadStore::default());
            // Desktop control: no task yet; the system is asked for nothing until one starts.
            app.manage(desktop_control::session::DesktopControl::default());
            // The embedding, reranker, OCR, answer checking, table and listening models, and
            // the voice, load on first use; unload them when idle.
            if let Some(idle) = shodh_rag::lazy_model::idle_period() {
                let models: Vec<Arc<dyn shodh_rag::lazy_model::IdleUnload>> = vec![
                    default_rag.embedder_handle(),
                    default_rag.reranker_handle(),
                    default_rag.ocr_handle(),
                    app.state::<answer_check_commands::AnswerCheckState>()
                        .model
                        .clone(),
                    app.state::<table_model_commands::TableModelState>()
                        .model
                        .clone(),
                    app.state::<voice_commands::VoiceState>().engine.clone(),
                    app.state::<listen_commands::ListenState>().engine.clone(),
                ];
                tauri::async_runtime::spawn(shodh_rag::lazy_model::unload_idle_models(
                    models, idle,
                ));
            }
            // The window's status strip follows what runs search.
            indexing_control::watch_compute(app.handle().clone(), default_rag.compute_status());
            tauri::async_runtime::spawn(default_rag.store_maintenance().maintain_when_quiet(
                std::time::Duration::from_secs(60),
                std::time::Duration::from_secs(120),
            ));
            let rag_engine = Arc::new(AsyncRwLock::new(default_rag));
            table_model_commands::start_worker(app.handle().clone(), rag_engine.clone(), refinement);
            // Long-term memory: typed statements next to the document index, dynamics in
            // shodh.db. Opens on first use (it needs the search models' embedder).
            let memory_state = memory_commands::MemoryState::new(
                &app_data_dir,
                rag_engine.clone(),
                &app.state::<audit_commands::AuditState>(),
            );
            // Snippets and Result statements share the memory's statement store; images,
            // extraction reports and rejections live in shodh.db. Opens on first use.
            app.manage(research_commands::ResearchState::new(
                memory_state.clone(),
                &app.state::<audit_commands::AuditState>(),
                app.state::<table_model_commands::TableModelState>()
                    .model
                    .clone(),
                graph_slot,
            ));
            // Load a graph built in an earlier session, so search can use it from the start.
            graph_commands::warm(app.handle().clone());
            app.manage(memory_state);
            // Generated visuals (the gallery), in shodh.db. Opens on first use.
            let visual_state =
                visual_commands::VisualState::new(&app.state::<audit_commands::AuditState>());
            app.manage(visual_state);
            // Workspaces (sources, instructions), in shodh.db. Opens on first use.
            app.manage(workspace_commands::WorkspaceState::new(
                &app.state::<audit_commands::AuditState>(),
            ));
            // The Inbox (approvals, finished background work), in shodh.db.
            app.manage(inbox_commands::InboxState::new(
                &app.state::<audit_commands::AuditState>(),
            ));
            inbox_commands::recover_on_launch(app.handle());
            // Once: an OpenAI or OpenRouter base URL saved by an earlier version never
            // reached the runtime; the Inbox says so and the setting is removed.
            model_picker_commands::retire_base_urls_on_launch(app.handle());
            // Once: the GitHub Copilot and Google Gemini sign-ins are removed. After the
            // chosen model moved off them, the Inbox says what changed and their saved
            // accounts are deleted from Shodh's own accounts folder.
            model_picker_commands::retire_sign_ins_on_launch(app.handle(), sign_ins_loaded);
            // The Slack connector: connects only when the user left it on (and
            // Local-only mode is off); otherwise nothing runs.
            app.manage(connectors::slack::SlackState::new(
                &app_data_dir,
                app.state::<audit_commands::AuditState>().database(),
            ));
            connectors::slack::start_saved(app.handle());
            // The Telegram connector: polls only when the user left it on (and Local-only
            // mode is off).
            app.manage(connectors::telegram::TelegramState::new(&app_data_dir));
            connectors::telegram::start_saved(app.handle());
            // The GitHub connector: nothing runs until the user signs in; its tools ask for
            // the sign-in afresh on every call.
            app.manage(connectors::github::GitHubState::new(&app_data_dir));
            app.manage(connectors::email::EmailState::new(&app_data_dir));
            // Linked calendars: nothing is read until the calendar, the assistant or a
            // reminder asks.
            app.manage(connectors::calendar::LinkedCalendars::new(&app_data_dir));
            // Zotero: asked a few minutes after the start, and only once it is connected.
            app.manage(connectors::zotero::ZoteroState::new(&app_data_dir)?);
            // Google Drive: nothing is asked until the user signs in and chooses.
            app.manage(connectors::drive::DriveState::new(&app_data_dir)?);
            app.manage(connectors::tally::TallyState::new(&app_data_dir));
            // Learning from conversations (needs the memory, LLM and audit states).
            memory_learn::manage(app, &app_data_dir);

            // Evidence tables: commands, and the scheduler that resumes due fills.
            {
                let llm = app.state::<LLMState>();
                app.manage(table_commands::TableState::new(
                    table_commands::TableStateParts {
                        handle: table_handle,
                        database: app.state::<audit_commands::AuditState>().database(),
                        data_dir: app_data_dir.clone(),
                        llm: (
                            llm.manager.clone(),
                            llm.config.clone(),
                            llm.api_keys.clone(),
                        ),
                        rag: rag_engine.clone(),
                        nli: app
                            .state::<answer_check_commands::AnswerCheckState>()
                            .model
                            .clone(),
                        research: app
                            .state::<research_commands::ResearchState>()
                            .inner()
                            .clone(),
                        models_loaded,
                    },
                ));
            }

            app.manage(RagState {
                rag: rag_engine,
                space_manager: Mutex::new(space_manager),
                app_paths,
                rag_initialized: Arc::new(AsyncRwLock::new(false)),
                initialization_lock: Arc::new(tokio::sync::Mutex::new(())),
            });

            // Sources removed from the Library in an earlier run are never
            // indexed or watched again.
            let folder_sync = file_watcher::FolderSyncState::new(app_data_dir.join("folder_sync"));
            // One pause for every indexing run and the tray, kept across restarts.
            let pause = shodh_rag::indexing::PauseSwitch::new(indexing_prefs.paused);
            let indexing_state = IndexingState::with_pause(pause.clone());
            for source_id in folder_sync.removed_ids() {
                indexing_state.mark_removed(&source_id);
            }
            app.manage(indexing_state);
            app.manage(folder_sync);
            // Code mode's code maps: nothing is opened or read until a Code
            // project asks for its map.
            let code_maps =
                code_map_commands::CodeMapState::new(app_data_dir.clone(), Some(pause.clone()));
            code_maps.attach(app.handle().clone());
            app.manage(code_maps);
            // Recall (Library → AI coding sessions): off until the user turns it on;
            // nothing is opened or read before that.
            recall_commands::manage(app, &app_data_dir, &model_dir, indexing_prefs.use_gpu);
            // Re-indexing for faster search: one that Shodh closed in the middle of
            // goes on (and waits while indexing is paused).
            app.manage(search_model_switch::SearchModelSwitchState::default());
            search_model_switch::resume_at_start(app.handle());
            // Task reminders: native notifications while the app runs.
            app.manage(reminders::ReminderState::default());
            // Scheduled work, on the scheduler engine (shodh.db): one loop for repeating
            // tasks, automations, reminders, table fills and the nightly code map refresh,
            // woken by every change.
            app.manage(engine_commands::EngineState::new(
                &app.state::<audit_commands::AuditState>(),
            ));
            // Automations wait after a rate limit or a used-up quota on their model's limit.
            app.manage(automation_agent::PoolCooldowns::default());
            engine_commands::spawn(app.handle().clone());
            table_commands::first_check_when_loaded(app.handle().clone());

            // Tray icon: the window can hide there and reminders keep ringing.
            app.manage(background::BackgroundState::with_pause(pause));
            let tray = background::create_tray(app.handle());
            if let Err(e) = &tray {
                // Without a tray, hiding would strand the window: closing quits.
                tracing::error!("Tray icon unavailable: {e}");
            }
            if tray.is_ok() && background::started_in_background() {
                if let Some(window) = background::main_window(app.handle()) {
                    if let Err(e) = window.hide() {
                        tracing::warn!("Could not start hidden: {e}");
                    }
                }
            }
            app.manage(agent_session_commands::AgentSessions::default());
            agent_session_commands::start_idle_reaper(app.handle().clone());
            // The phone link: listens only once a phone is paired (and Local-only mode is
            // off); pairing in Settings, Phone starts it.
            phone_link::manage(app.handle());
            phone_link::start_saved(app.handle());
            // The library shared with other AI apps: listens once the window is up, and
            // only while it is on.
            library_share::manage(app.handle());
            pdf_export::manage(app.handle());

            // Quiet update checks (off in Local-only mode or when the user
            // turns them off; none without an update key).
            app.manage(updater::UpdaterState::default());
            updater::spawn_background_checks(app.handle().clone());

            // MCP servers and skills for the agent (Settings → Tools & connections).
            app.manage(mcp_commands::McpState(mcp::McpManager::new(
                app_data_dir.clone(),
            )));
            app.manage(mcp::skills::SkillInstaller::default());

            // Re-index existing calendar data into RAG engine (best-effort, background)
            {
                let app_handle = app.handle().clone();
                tauri::async_runtime::spawn(async move {
                    // Brief delay to let RAG engine finish initializing
                    tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                    let ready = app_handle
                        .state::<RagState>()
                        .rag
                        .read()
                        .await
                        .has_search_models();
                    // Without search models this would fail per item; the
                    // install command re-runs it once they are attached.
                    if ready {
                        calendar_commands::reindex_all_calendar_data(&app_handle).await;
                    }
                });
            }

            // Start with the configured (default: disabled) LLM mode unless the
            // environment bootstrap above already installed a manager.
            let llm_state = app.state::<LLMState>();
            let manager_clone = llm_state.manager.clone();
            let config_clone = llm_state.config.clone();

            tauri::async_runtime::spawn(async move {
                let config = config_clone
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                let mut llm_manager = shodh_rag::llm::LLMManager::new(config);
                if let Err(e) = llm_manager.initialize().await {
                    tracing::error!("Failed to initialize LLM manager: {}", e);
                    return;
                }
                let mut slot = manager_clone.write().await;
                if slot.is_none() {
                    *slot = Some(llm_manager);
                    tracing::info!("LLM manager initialized");
                }
            });

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            // RAG commands
            rag_commands::initialize_rag,
            rag_commands::get_statistics,
            rag_commands::delete_folder_source,
            rag_commands::get_source_files,
            rag_commands::indexed_file_exists,
            rag_commands::library_skipped_files,
            // First-run search model setup
            search_models_commands::search_models_status,
            search_models_commands::install_search_models,
            answer_check_commands::answer_check_status,
            answer_check_commands::install_answer_check_model,
            builtin_model_commands::builtin_model_status,
            builtin_model_commands::builtin_model_use,
            builtin_model_commands::builtin_model_stop,
            builtin_model_commands::builtin_model_measure_again,
            builtin_model_commands::builtin_model_delete,
            builtin_model_commands::builtin_model_add_file,
            table_model_commands::table_model_status,
            table_model_commands::install_table_model,
            voice_commands::voice_status,
            voice_commands::install_voice,
            voice_commands::stop_voice_install,
            voice_commands::remove_voice,
            voice_commands::set_voice_preferences,
            voice_commands::start_speech,
            voice_commands::next_speech,
            voice_commands::stop_speech,
            listen_commands::listening_status,
            listen_commands::install_listening,
            listen_commands::stop_listening_install,
            listen_commands::remove_listening,
            listen_commands::start_listening,
            listen_commands::feed_listening,
            listen_commands::finish_listening,
            listen_commands::cancel_listening,
            // Enhanced RAG commands
            enhanced_rag_commands::link_folder_enhanced,
            enhanced_rag_commands::index_single_file,
            indexing_control::pause_indexing,
            indexing_control::resume_indexing,
            indexing_control::cancel_indexing,
            indexing_control::set_search_gpu,
            indexing_control::system_status,
            search_model_switch::start_search_model_switch,
            search_model_switch::stop_search_model_switch,
            search_model_switch::cancel_search_model_switch,
            search_model_switch::restart_for_search_model_switch,
            enhanced_rag_commands::check_path_type,
            // PDF export and printing
            pdf_export::export_pdf,
            pdf_export::print_job,
            pdf_export::print_job_ready,
            // Citation tracking commands
            rag_commands::jump_to_source,
            // File watcher commands
            file_watcher::sync_folder_sources,
            file_watcher::removed_library_sources,
            // LLM commands
            llm_commands::get_llm_info,
            llm_commands::set_api_key,
            model_picker_commands::model_picker_view,
            model_picker_commands::model_select,
            model_picker_commands::model_set_favourite,
            model_picker_commands::model_set_fallback,
            model_picker_commands::model_fallback_offer,
            model_fallback::model_fallback_chain,
            model_picker_commands::model_set_allow_paid,
            model_picker_commands::model_use_pick,
            model_picker_commands::model_set_provider_order,
            model_picker_commands::model_set_base_url,
            connect_commands::connect_sign_in,
            connect_commands::connect_sign_in_cancel,
            connect_commands::connect_sign_in_paste,
            connect_commands::connect_sign_out,
            connect_commands::connect_save_key,
            connect_commands::connect_set_lmstudio_token,
            connect_commands::connect_remove_key,
            connect_commands::connect_endpoint,
            connect_commands::connect_endpoint_refresh,
            connect_commands::connect_endpoint_add_model,
            connect_commands::connect_endpoint_remove,
            connection_health::connection_status,
            connection_health::connection_check,
            // Database management commands
            database_commands::reset_database,
            database_commands::clear_all_documents,
            database_commands::get_database_stats,
            database_commands::list_indexed_sources,
            database_commands::resolve_path_case,
            // Storage commands
            storage_commands::optimize_storage,
            // Source viewer
            source_viewer_commands::get_source_file_info,
            source_viewer_commands::read_source_bytes,
            source_viewer_commands::read_source_text,
            source_viewer_commands::read_source_table,
            source_viewer_commands::get_pdf_info,
            // Image upload commands
            image_upload_commands::read_clipboard_image,
            image_upload_commands::process_image_from_base64,
            image_upload_commands::process_image_from_file,
            // Tools & connections: MCP servers, skills, the composer tool chip
            mcp_commands::tools_overview,
            mcp_commands::mcp_test_server,
            mcp_commands::mcp_add_servers,
            mcp_commands::mcp_remove_server,
            mcp_commands::mcp_set_server,
            mcp_commands::mcp_set_tool,
            mcp_commands::mcp_open_config,
            mcp_commands::enola_install,
            mcp_commands::skills_prepare_install,
            mcp_commands::skills_prepare_recommended,
            mcp_commands::skills_set_modes,
            mcp_commands::skills_confirm_install,
            mcp_commands::skills_cancel_install,
            mcp_commands::skills_set_enabled,
            mcp_commands::skills_remove,
            // Code intelligence: tokens saved (Code status line, Activity), Settings → Code skills
            code_intel_commands::code_savings_get,
            code_intel_commands::code_savings_total,
            code_intel_commands::code_savings_set_enabled,
            code_intel_commands::code_savings_set_default,
            code_intel_commands::code_skills_list,
            code_intel_commands::code_skills_set_enabled,
            code_map_commands::code_map_open,
            code_map_commands::code_map_close,
            code_map_commands::code_map_status,
            code_map_commands::code_map_rebuild,
            code_map_commands::code_map_cancel,
            code_map_commands::code_map_outline,
            code_map_commands::code_map_find,
            // Recall: the Library's AI coding sessions
            recall_commands::recall_status,
            recall_commands::recall_save_settings,
            recall_commands::recall_sync_now,
            recall_commands::recall_remove_session,
            recall_commands::recall_search,
            recall_commands::recall_scope,
            recall_commands::recall_open,
            mcp_commands::tools_for_chat,
            // Document Upload commands
            document_upload_commands::upload_document_file,
            document_upload_commands::save_temp_file,
            document_upload_commands::discard_upload,
            // Agent sessions (omp harness)
            agent_session_commands::agent_start,
            agent_session_commands::agent_send,
            agent_session_commands::agent_steer,
            agent_session_commands::agent_abort,
            agent_session_commands::agent_stop_start,
            agent_session_commands::agent_approve,
            agent_session_commands::run_command_stop,
            agent_session_commands::agent_code_status,
            agent_session_commands::agent_code_discard,
            agent_session_commands::agent_code_paths,
            agent_session_commands::code_settings_get,
            agent_session_commands::code_settings_set,
            agent_session_commands::code_build_trust,
            agent_session_commands::code_trust_builds,
            agent_session_commands::agent_install_runtime,
            library_profile::library_profile,
            ui_state_commands::ui_state_get,
            ui_state_commands::ui_state_set,
            audit_commands::audit_query,
            audit_commands::audit_verify,
            audit_commands::audit_export,
            audit_commands::audit_set_retention_days,
            audit_commands::audit_stats,
            audit_commands::audit_record_citation_correction,
            agent_session_commands::agent_runtime_status,
            agent_session_commands::agent_close_session,
            agent_session_commands::agent_session_counts,
            // Conversation persistence commands
            conversation_commands::load_conversations,
            conversation_commands::save_conversation,
            conversation_commands::save_conversation_messages,
            conversation_commands::load_conversation,
            conversation_commands::delete_conversation,
            conversation_commands::rename_conversation,
            conversation_commands::pin_conversation,
            // App settings (preferences: user and agent; policy: user only)
            app_settings::get_app_settings,
            app_settings::update_app_preferences,
            app_settings::set_app_policy,
            app_settings::set_memory_preferences,
            app_settings::set_answer_preferences,
            app_settings::set_code_mode,
            app_settings::set_default_agent_mode,
            // Desktop notifications (Settings → Notifications)
            notifications::set_notification_preferences,
            notifications::send_test_notification,
            notifications::open_notification_settings,
            notifications::notification_status,
            notifications::take_notification_open,
            // Updates (Settings → Privacy)
            updater::get_update_status,
            updater::set_update_checks,
            updater::check_for_update,
            updater::install_update,
            // Long-term memory (Settings → Memory)
            memory_commands::memory_list,
            memory_commands::memory_history,
            memory_commands::memory_update,
            memory_commands::memory_set_pinned,
            memory_commands::memory_forget,
            memory_commands::memory_forget_notice,
            memory_commands::memory_export,
            memory_commands::memory_used_lookup,
            memory_commands::memory_core_list,
            memory_commands::memory_mark_not_relevant,
            memory_learn::memory_learn_status,
            memory_learn::memory_suggestions_list,
            memory_learn::memory_suggestions_for_turns,
            memory_learn::memory_suggestion_accept,
            memory_learn::memory_suggestions_accept_many,
            memory_learn::memory_suggestion_reject,
            memory_learn::memory_suggestion_undo,
            memory_learn::memory_learning_stop,
            memory_learn::memory_consolidate_now,
            // Generated visuals (the gallery and the focus pop-out)
            visual_commands::visuals_capture,
            inbox_commands::inbox_list,
            inbox_commands::inbox_dismiss,
            workspace_commands::workspaces_list,
            workspace_commands::workspaces_templates,
            workspace_commands::workspaces_get,
            workspace_commands::workspaces_create,
            workspace_commands::workspaces_update,
            workspace_commands::workspaces_set_archived,
            workspace_commands::workspaces_set_instructions,
            workspace_commands::workspaces_instruction_history,
            workspace_commands::workspaces_add_sources,
            workspace_commands::workspaces_remove_source,
            workspace_commands::workspaces_delete,
            workspace_commands::workspaces_source_health,
            // Connectors (the Slack card)
            slack::slack_status,
            slack::slack_connect,
            slack::slack_check_permissions,
            slack::slack_set_enabled,
            slack::slack_set_answer_workspace,
            slack::slack_list_channels,
            slack::slack_set_answer_channels,
            slack::slack_set_daily_cap,
            slack::slack_disconnect,
            slack_index::slack_index_channel,
            slack_index::slack_forget_channel,
            slack_index::slack_set_index_window,
            slack_index::slack_list_people,
            slack_index::slack_set_owner,
            slack_index::slack_memories,
            slack_index::slack_promote_memory,
            slack_index::slack_delete_memory,
            telegram::telegram_status,
            telegram::telegram_connect,
            telegram::telegram_link_code,
            telegram::telegram_unlink_owner,
            telegram::telegram_set_enabled,
            telegram::telegram_set_answer_workspace,
            telegram::telegram_set_group,
            telegram::telegram_remove_person,
            telegram::telegram_set_daily_cap,
            telegram::telegram_disconnect,
            // The phone link (Settings → Phone)
            phone_link::phone_pairing_start,
            phone_link::phone_devices,
            phone_link::phone_device_remove,
            phone_link::phone_stay_available,
            phone_link::phone_stay_available_set,
            // The library shared with other AI apps (Settings → Tools & connections)
            library_share::library_sharing_status,
            library_share::set_library_sharing,
            github::github_status,
            github::github_sign_in_start,
            github::github_sign_in_cancel,
            github::github_sign_out,
            github::github_available_repos,
            github::github_set_repo,
            github::github_remove_repo,
            github::github_activity,
            email::email_connector_status,
            email::email_lookup,
            email::email_connect,
            email::email_new_password,
            email::email_connect_cancel,
            email::email_retry,
            email::email_watch_set,
            email::email_disconnect,
            email::email_drafts,
            email::email_delete_draft,
            email::email_activity,
            calendar::linked_calendars_status,
            calendar::linked_calendars_add,
            calendar::linked_calendars_change,
            calendar::linked_calendars_replace_address,
            calendar::linked_calendars_remove,
            calendar::linked_calendars_refresh,
            calendar::linked_calendar_events,
            zotero::zotero_status,
            zotero::zotero_look,
            zotero::zotero_choose,
            zotero::zotero_sync,
            zotero::zotero_start_over,
            zotero::zotero_disconnect,
            zotero::zotero_open,
            drive::drive_status,
            drive::drive_sign_in,
            drive::drive_sign_in_cancel,
            drive::drive_places,
            drive::drive_folders,
            drive::drive_choose,
            drive::drive_sync,
            drive::drive_disconnect,
            drive::drive_open,
            tally::tally_status,
            tally::tally_look,
            tally::tally_connect,
            tally::tally_check,
            tally::tally_disconnect,
            creation_commands::creations_prepare,
            creation_commands::creations_list,
            creation_commands::creation_get,
            creation_commands::creation_for_conversation,
            creation_commands::creation_files,
            creation_commands::creation_file,
            creation_commands::creation_diff,
            code_review_commands::code_review_run,
            code_review_commands::code_review_get,
            code_review_commands::code_review_target,
            code_review_commands::code_file_read,
            code_review_commands::code_diff,
            design_check_commands::design_check_run,
            design_check_commands::design_check_get,
            design_check_commands::design_check_latest,
            design_check_commands::design_check_fix_applies,
            creation_commands::creation_preview,
            creation_commands::creation_preview_status,
            creation_commands::creation_preview_focus,
            creation_commands::creation_preview_reload,
            creation_commands::creation_preview_close,
            creation_commands::creation_preview_embed,
            creation_commands::creation_preview_place,
            creation_commands::creation_preview_pop_out,
            // The floating chat over the embedded preview (dock_layer.rs)
            dock_layer::dock_layer_publish,
            dock_layer::dock_layer_action,
            dock_layer::dock_layer_size,
            creation_commands::creation_keep,
            creation_commands::creation_export,
            creation_commands::creation_delete,
            creation_commands::code_changes_list,
            visual_commands::visuals_backfill_status,
            visual_commands::visuals_backfill,
            visual_commands::visuals_list,
            visual_commands::visuals_count,
            visual_commands::visuals_get,
            visual_commands::visuals_rename,
            visual_commands::visuals_set_pinned,
            visual_commands::visuals_set_note,
            visual_commands::visuals_add_version,
            visual_commands::visuals_delete,
            visual_commands::visuals_restore,
            research_commands::snippets_create,
            research_commands::snippets_list,
            research_commands::snippets_get,
            research_commands::snippets_image,
            research_commands::snippets_set_image,
            research_commands::snippets_update,
            research_commands::snippets_delete,
            research_commands::snippets_table,
            research_commands::snippets_transcribe_latex,
            research_commands::vision_capability,
            research_commands::results_extract,
            research_commands::results_list,
            research_commands::results_review,
            research_commands::results_query,
            research_commands::results_facets,
            research_commands::paper_objects,
            graph_commands::paper_graph_status,
            graph_commands::paper_graph_build,
            graph_commands::paper_graph_view,
            graph_commands::paper_get,
            graph_commands::papers_find,
            graph_commands::paper_concept,
            // Evidence tables
            table_commands::tables_list,
            table_commands::table_create,
            table_commands::table_rename,
            table_commands::table_delete,
            table_commands::table_get,
            table_commands::column_add,
            table_commands::column_update,
            table_commands::column_delete,
            table_commands::column_move,
            table_commands::rows_add,
            table_commands::row_remove,
            table_commands::cell_edit,
            table_commands::cell_clear,
            table_commands::cell_refill,
            table_commands::fill_estimate,
            table_commands::fill_start,
            table_commands::fill_cancel,
            table_commands::fill_status,
            table_commands::table_fill_paper,
            table_commands::table_captures_export,
            table_commands::tables_settings_get,
            table_commands::tables_settings_set,
            // Calendar/Todo commands
            calendar_commands::load_tasks,
            calendar_commands::create_task,
            calendar_commands::update_task,
            calendar_commands::delete_task,
            calendar_commands::task_history,
            // Shodh's suggestions under an answer: the user's Save and Dismiss
            proposal_commands::proposal_states,
            proposal_commands::proposal_save,
            proposal_commands::proposal_dismiss,
            proposal_commands::proposal_undismiss,
            review_commands::review_today,
            review_commands::review_apply,
            review_commands::review_unapply,
            review_commands::review_dismiss,
            review_commands::review_undismiss,
            review_commands::review_run_now,
            review_commands::review_settings_get,
            review_commands::review_settings_set,
            // What Shodh says by itself (notices/)
            notice_commands::notice_settings_get,
            notice_commands::notice_settings_set,
            notice_commands::notice_dismiss,
            notice_commands::notice_accept,
            notice_commands::notice_result_opened,
            notice_commands::notice_ask_again,
            notice_commands::computer_saves_battery,
            // How Shodh talks to the user (personality/)
            personality_commands::personality_get,
            personality_commands::personality_set,
            personality_commands::open_location_settings,
            calendar_commands::task_issue_key_get,
            calendar_commands::task_issue_key_set,
            calendar_commands::task_link,
            calendar_commands::task_project_delete,
            calendar_commands::task_projects_list,
            calendar_commands::task_project_create,
            calendar_commands::task_project_update,
            calendar_commands::task_project_history,
            calendar_commands::task_links,
            calendar_commands::task_unlink,
            calendar_commands::task_labels,
            calendar_commands::add_subtask,
            calendar_commands::toggle_subtask,
            calendar_commands::rename_subtask,
            calendar_commands::delete_subtask,
            calendar_commands::load_events,
            calendar_commands::create_event,
            calendar_commands::update_event,
            calendar_commands::delete_event,
            // Task reminders
            reminders::snooze_reminder,
            reminders::list_missed_reminders,
            reminders::dismiss_missed_reminders,
            // Repeating tasks
            task_repeat::task_repeat_get,
            task_repeat::task_repeat_set,
            task_repeat::task_repeat_clear,
            task_repeat::task_repeat_runs,
            task_repeat::task_repeat_decide,
            // The start screen's Today block
            today_brief::today_brief,
            whats_new::whats_new_list,
            whats_new::whats_new_mark_seen,
            whats_new::whats_new_dismiss,
            whats_new::folder_watch_set,
            paper_alerts::paper_alert_create,
            paper_alerts::paper_alert_update,
            paper_alerts::paper_alert_delete,
            paper_alerts::paper_alert_suggestions,
            paper_alerts::whats_new_add_to_library,
            // The ledger of model calls
            engine_commands::model_usage_today,
            // Automations
            automations::automations_list,
            automations::automation_get,
            automations::automation_runs,
            automations::automation_run_get,
            automations::automation_create,
            automations::automation_update,
            automations::automation_delete,
            automations::automation_pause,
            automations::automation_resume,
            automations::automation_run_now,
            automations::engine_approval_decide,
            automations::automations_model_set,
            automations::automation_draft,
            automations::automation_templates,
            // Background mode (tray, start with Windows)
            background::get_background_status,
            background::set_close_to_tray,
            background::set_agent_idle_minutes,
            background::set_start_with_windows,
            // Screen context (Settings → General → Screen)
            screen_commands::screen_context_status,
            screen_commands::set_screen_context_enabled,
            screen_commands::set_screen_context_shortcut,
            screen_commands::set_screen_blocked_apps,
            // Desktop control (Settings → General → Desktop control, and Stop)
            control_commands::desktop_control_status,
            control_commands::stop_desktop_control,
            control_commands::set_desktop_control_enabled,
            control_commands::set_desktop_control_mode,
            control_commands::forget_desktop_control_app,
            shutdown::quit_ready,
            // The main window's first-load handshake (the log says it is ready)
            startup::startup_ready,
            // The launch test's measure of a view's text (launch_probe.rs; dropped unless the probe runs)
            launch_probe::launch_probe_text_fit,
            // Damaged data files (backup used, settings reset)
            store_notices::store_notices,
        ])
        .build(compiled_context());

    let app = match app {
        Ok(app) => app,
        Err(e) => {
            tracing::error!("Shodh could not start: {}", e);
            eprintln!("Shodh could not start: {e}");
            std::process::exit(1);
        }
    };
    app.run(|app_handle, event| match event {
        tauri::RunEvent::ExitRequested { code, api, .. } => {
            // The main window writes its waiting saves before the app exits.
            if shutdown::on_exit_requested(app_handle, code) {
                api.prevent_exit();
            }
        }
        tauri::RunEvent::Exit => shutdown::release_everything(app_handle, "quit"),
        // macOS: the Dock icon brings back a window closed to the tray.
        #[cfg(target_os = "macos")]
        tauri::RunEvent::Reopen {
            has_visible_windows,
            ..
        } => background::on_reopen(app_handle, has_visible_windows),
        _ => {}
    });
}

/// The app's compiled configuration and ACL. Expanded here only: on macOS each
/// `generate_context!` embeds Info.plist under one fixed symbol, so a second
/// expansion (the ACL test's) fails to link.
pub(crate) fn compiled_context<R: tauri::Runtime>() -> tauri::Context<R> {
    tauri::generate_context!()
}
