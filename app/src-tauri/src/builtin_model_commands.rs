//! Built-in models: the ones Shodh downloads and runs itself
//! (`shodh_rag::local_models`), for Settings → Models and first run.
//!
//! One command does it all ([`builtin_model_use`]): download what is missing,
//! start the model, choose it. Every step is a state the UI shows
//! ([`BuiltInStatus`]); nothing runs at app start.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::json;
use shodh_rag::audit::{AuditEventType, AuditRecord};
use shodh_rag::embeddings::model_store::HttpByteSource;
use shodh_rag::harness::model_catalog::{ModelRef, ProviderId};
use shodh_rag::local_models::catalog::{self, ModelEntry};
use shodh_rag::local_models::process::GuardCommand;
use shodh_rag::local_models::{
    self, computer, CancellationToken, DownloadProgress, LocalModelError, LocalModels, OnDisk,
    RunState,
};
use tauri::{AppHandle, Emitter, Manager, State};

use crate::agent_session_commands::{AgentSessions, STOPPED};
use crate::audit_commands::AuditState;
use crate::llm_commands::LLMState;
use crate::model_picker_commands::{configured_model, ModelPickerState};

/// The state changed: read [`builtin_model_status`] again. It carries the [`RunState`].
pub const CHANGED_EVENT: &str = "builtin-model-changed";
/// Progress of the running download ([`DownloadProgress`]).
pub const PROGRESS_EVENT: &str = "builtin-model-progress";

/// How far the running model is with the prompt it reads
/// ([`local_models::Reading`]); `null` once it has.
pub const READING_EVENT: &str = "builtin-model-reading";

const GIB: u64 = 1024 * 1024 * 1024;
const PROGRESS_INTERVAL: Duration = Duration::from_millis(200);

/// The app's built-in models, and the running download's last progress (for a
/// window opened in the middle of it).
pub struct BuiltInModelState {
    models: Arc<LocalModels>,
    progress: Mutex<Option<DownloadProgress>>,
    /// What the card is setting up, until it is chosen: its own stop, never a chat's.
    card: Mutex<Option<Setup>>,
    /// Held from a model's start until it is chosen.
    choosing: tokio::sync::Mutex<()>,
}

/// A model the card sets up.
#[derive(Debug, Clone)]
struct Setup {
    model: String,
    stop: CancellationToken,
    /// Another took its place: it is not chosen even when it started.
    replaced: CancellationToken,
}

impl BuiltInModelState {
    /// Sets the models up in the app's data folder. Reads and starts nothing.
    pub fn new(app: &AppHandle, data_dir: &Path) -> std::io::Result<Self> {
        let models = Arc::new(LocalModels::new(data_dir, GuardCommand::current_exe()?));
        let changed = app.clone();
        let state = Arc::downgrade(&models);
        models.on_change(move || {
            let run = state.upgrade().map(|models| models.state());
            if let Err(e) = changed.emit(CHANGED_EVENT, run) {
                tracing::debug!(error = %e, "emitting the built-in models' change failed");
            }
        });
        let reading = app.clone();
        models.on_reading(move |progress| {
            if let Err(e) = reading.emit(READING_EVENT, progress) {
                tracing::debug!(error = %e, "emitting the built-in model's reading failed");
            }
        });
        let sessions = app.clone();
        models.ask_in_use(move |_| {
            sessions
                .try_state::<AgentSessions>()
                .is_some_and(|s| s.provider_is_answering(ProviderId::BuiltIn))
        });
        let folder = data_dir.to_path_buf();
        models.on_first_read(move || crate::agent_session_commands::warm_runtime(&folder));
        let chat = app.clone();
        models.ask_own_text(move || {
            let app = chat.clone();
            Box::pin(async move {
                crate::agent_session_commands::own_fixed_text(&app)
                    .await
                    .inspect_err(|e| {
                        tracing::warn!(error = %e.message, "a chat's fixed text is not read ahead");
                    })
                    .ok()
            })
        });
        local_models::share(models.clone());
        Ok(Self {
            models,
            progress: Mutex::new(None),
            card: Mutex::new(None),
            choosing: tokio::sync::Mutex::new(()),
        })
    }

    fn card(&self) -> std::sync::MutexGuard<'_, Option<Setup>> {
        self.card.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Ends what the card sets up, if `which` holds for its model, and waits for it.
    async fn replace(&self, which: impl Fn(&str) -> bool) {
        let setup = self.card().take_if(|setup| which(&setup.model));
        if let Some(setup) = setup {
            setup.replaced.cancel();
            setup.stop.cancel();
            drop(self.choosing.lock().await);
        }
    }

    pub fn models(&self) -> &Arc<LocalModels> {
        &self.models
    }

    fn progress(&self) -> std::sync::MutexGuard<'_, Option<DownloadProgress>> {
        self.progress.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// A model Shodh offers.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OfferedModel {
    pub id: &'static str,
    pub name: &'static str,
    pub license: &'static str,
    /// The page of the exact revision that is downloaded.
    pub page: String,
    pub size_bytes: u64,
    /// What a computer needs to run it, in GiB, rounded up.
    pub memory_gb: u64,
    /// This computer has the memory for it.
    pub fits: bool,
    pub on_disk: OnDisk,
}

/// A model file of the person's own.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OwnModelView {
    pub id: String,
    pub name: String,
    pub path: String,
    /// The file is where it was.
    pub found: bool,
}

/// The running download.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadView {
    /// The model it is for (`None`: the engine alone, for an own file).
    pub model: Option<String>,
    pub progress: Option<DownloadProgress>,
}

/// Everything the card shows.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BuiltInStatus {
    /// There is an engine for this kind of computer.
    pub supported: bool,
    /// That engine is in place, in the version this Shodh uses.
    pub engine_installed: bool,
    /// The model to suggest; `None` when the computer has too little memory.
    pub recommended: Option<&'static str>,
    pub models: Vec<OfferedModel>,
    pub own: Vec<OwnModelView>,
    pub download: Option<DownloadView>,
    pub run: RunState,
    /// How far the model is with the prompt it reads now.
    pub reading: Option<local_models::Reading>,
    /// The built-in model that answers now, when one is chosen.
    pub chosen: Option<String>,
    /// Why the graphics card is not used, when an attempt on it failed.
    pub graphics_failure: Option<String>,
    /// The model the card sets up now: Stop on the card stops this one only.
    pub setting_up: Option<String>,
    /// The models whose speed was compared, which can be measured again.
    pub measured: BTreeSet<String>,
}

fn offered(
    model: &ModelEntry<'static>,
    computer: Option<&catalog::Computer>,
    on_disk: OnDisk,
) -> OfferedModel {
    let size = model.source.size;
    OfferedModel {
        id: model.id,
        name: model.name,
        license: model.license,
        page: model.source.page(),
        size_bytes: size,
        memory_gb: catalog::memory_needed(size, catalog::CONTEXT_TOKENS).div_ceil(GIB),
        fits: computer.is_none_or(|c| catalog::fits(size, catalog::CONTEXT_TOKENS, c)),
        on_disk,
    }
}

/// Reads the disk and the graphics cards. Blocking.
fn read_status(
    models: &LocalModels,
    progress: Option<DownloadProgress>,
    chosen: Option<String>,
    setting_up: Option<String>,
) -> BuiltInStatus {
    let computer = computer::detect();
    BuiltInStatus {
        supported: catalog::server_archive().is_some(),
        engine_installed: models.engine_installed(),
        recommended: computer
            .as_ref()
            .and_then(catalog::recommended)
            .map(|m| m.id),
        models: catalog::MODELS
            .iter()
            .map(|m| offered(m, computer.as_ref(), models.on_disk(&m.source)))
            .collect(),
        own: models
            .own_models()
            .into_iter()
            .map(|m| OwnModelView {
                found: m.path.is_file(),
                path: m.path.display().to_string(),
                id: m.id,
                name: m.name,
            })
            .collect(),
        download: models
            .downloading()
            .map(|model| DownloadView { model, progress }),
        run: models.state(),
        reading: models.reading(),
        chosen,
        graphics_failure: models.graphics_failure(),
        setting_up,
        measured: models.measured(),
    }
}

async fn status(state: &BuiltInModelState, llm: &LLMState) -> Result<BuiltInStatus, String> {
    let models = state.models.clone();
    let progress = *state.progress();
    let chosen = configured_model(llm)
        .filter(|m| m.provider == ProviderId::BuiltIn)
        .map(|m| m.model);
    let setting_up = state.card().as_ref().map(|setup| setup.model.clone());
    tokio::task::spawn_blocking(move || read_status(&models, progress, chosen, setting_up))
        .await
        .map_err(|e| format!("The built-in models could not be read: {e}"))
}

/// What is offered, installed, downloading and running.
#[tauri::command]
pub async fn builtin_model_status(
    state: State<'_, BuiltInModelState>,
    llm: State<'_, LLMState>,
) -> Result<BuiltInStatus, String> {
    status(&state, &llm).await
}

/// Download the engine and `model` (`None`: the engine alone) as far as they are
/// missing, and record it.
async fn fetch(
    app: &AppHandle,
    state: &BuiltInModelState,
    model: Option<&'static ModelEntry<'static>>,
) -> Result<(), LocalModelError> {
    let models = &state.models;
    let present = model.is_none_or(|m| models.on_disk(&m.source) == OnDisk::Yes);
    if present && models.engine_installed() {
        return Ok(());
    }
    let data_dir = crate::profile::app_data_dir(app)
        .map_err(|e| LocalModelError::Io(format!("The app data folder is unavailable: {e}")))?;
    // The gate refuses each request; asked first, its reason stands alone.
    if let Some(reason) = crate::app_settings::download_block_reason(&data_dir) {
        return Err(LocalModelError::Download(reason.to_string()));
    }
    let source = HttpByteSource::new()?.with_gate(crate::app_settings::download_gate(data_dir));
    let emitter = app.clone();
    let last = Mutex::new(None::<(Instant, local_models::DownloadStep)>);
    let progress = |p: DownloadProgress| {
        *state.progress() = Some(p);
        let mut last = last.lock().unwrap_or_else(|e| e.into_inner());
        let soon =
            last.is_some_and(|(at, step)| step == p.step && at.elapsed() < PROGRESS_INTERVAL);
        if soon && p.bytes < p.total {
            return;
        }
        *last = Some((Instant::now(), p.step));
        if let Err(e) = emitter.emit(PROGRESS_EVENT, p) {
            tracing::debug!(error = %e, "emitting the built-in model's progress failed");
        }
    };
    let result = models.download(model, &source, &progress).await;
    if result != Err(LocalModelError::Downloading) {
        *state.progress() = None;
    }
    // Stopping a download is not a failed install, and a second click is none at all.
    if !matches!(
        result,
        Err(LocalModelError::Cancelled | LocalModelError::Downloading)
    ) {
        app.state::<AuditState>().record(AuditRecord::new(
            AuditEventType::RuntimeInstall,
            json!({
                "component": "built_in_model",
                "ok": result.is_ok(),
                "engine": catalog::SERVER_BUILD,
                "model": model.map(|m| json!({
                    "id": m.id,
                    "repo": m.source.repo,
                    "revision": m.source.revision,
                    "sha256": m.source.sha256,
                })),
                "error": result.as_ref().err().map(ToString::to_string),
            }),
        ));
    }
    result
}

/// Why a model is not ready. The code is [`STOPPED`] for what the person stopped, in
/// this window or another: it is not a failure.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UseError {
    code: &'static str,
    message: String,
}

impl From<LocalModelError> for UseError {
    fn from(error: LocalModelError) -> Self {
        Self {
            code: if error == LocalModelError::Cancelled {
                STOPPED
            } else {
                "failed"
            },
            message: error.to_string(),
        }
    }
}

impl From<String> for UseError {
    fn from(message: String) -> Self {
        Self {
            code: "failed",
            message,
        }
    }
}

/// Make `id` the model that answers: download what is missing, start it, choose
/// it. Returns once it is ready; a failure leaves the chosen model as it was. One that
/// was being set up is stopped.
#[tauri::command]
pub async fn builtin_model_use(
    app: AppHandle,
    id: String,
    state: State<'_, BuiltInModelState>,
    picker: State<'_, ModelPickerState>,
    llm: State<'_, LLMState>,
    audit: State<'_, AuditState>,
) -> Result<BuiltInStatus, UseError> {
    set_up(&app, &id, &state, &picker, &llm, &audit).await
}

/// Compare the graphics and the processor again, and make `id` the model that answers.
#[tauri::command]
pub async fn builtin_model_measure_again(
    app: AppHandle,
    id: String,
    state: State<'_, BuiltInModelState>,
    picker: State<'_, ModelPickerState>,
    llm: State<'_, LLMState>,
    audit: State<'_, AuditState>,
) -> Result<BuiltInStatus, UseError> {
    state.replace(|_| true).await;
    state.models.measure_again(&id).await?;
    set_up(&app, &id, &state, &picker, &llm, &audit).await
}

async fn set_up(
    app: &AppHandle,
    id: &str,
    state: &BuiltInModelState,
    picker: &ModelPickerState,
    llm: &LLMState,
    audit: &AuditState,
) -> Result<BuiltInStatus, UseError> {
    fetch(app, state, catalog::curated(id)).await?;
    state.replace(|_| true).await;
    let setup = Setup {
        model: id.to_string(),
        stop: CancellationToken::new(),
        replaced: CancellationToken::new(),
    };
    let turn = state.choosing.lock().await;
    *state.card() = Some(setup.clone());
    let chosen = start_and_choose(app, &setup, state, picker, llm, audit).await;
    if !setup.replaced.is_cancelled() {
        *state.card() = None;
    }
    drop(turn);
    chosen?;
    Ok(status(state, llm).await?)
}

async fn start_and_choose(
    app: &AppHandle,
    setup: &Setup,
    state: &BuiltInModelState,
    picker: &ModelPickerState,
    llm: &LLMState,
    audit: &AuditState,
) -> Result<(), UseError> {
    // Held until it is chosen, so no other model takes its place in between.
    let connection = state
        .models
        .connect_until(&setup.model, &setup.stop)
        .await?;
    if setup.replaced.is_cancelled() {
        return Err(LocalModelError::Cancelled.into());
    }
    crate::model_picker_commands::select_built_in(
        app,
        picker,
        llm,
        audit,
        ModelRef::new(ProviderId::BuiltIn, connection.model()),
    )
    .await
    .map_err(|e| e.message)?;
    Ok(())
}

/// Stop getting a model ready, at whichever step it is: the agent runtime's download,
/// the model's, or the start the card asked for. What arrived stays, for the next try.
#[tauri::command]
pub async fn builtin_model_stop(
    state: State<'_, BuiltInModelState>,
    sessions: State<'_, AgentSessions>,
    llm: State<'_, LLMState>,
) -> Result<BuiltInStatus, String> {
    sessions.stop_runtime_install();
    state.models.cancel_download();
    if let Some(setup) = state.card().as_ref() {
        setup.stop.cancel();
    }
    status(&state, &llm).await
}

/// Delete a model's files, or take an own file off the list (it stays on disk).
#[tauri::command]
pub async fn builtin_model_delete(
    id: String,
    state: State<'_, BuiltInModelState>,
    llm: State<'_, LLMState>,
) -> Result<BuiltInStatus, String> {
    state.replace(|model| model == id).await;
    state.models.remove(&id).await.map_err(|e| e.to_string())?;
    status(&state, &llm).await
}

/// Add a GGUF file the person picked. Returns its id, for [`builtin_model_use`].
#[tauri::command]
pub async fn builtin_model_add_file(
    path: PathBuf,
    state: State<'_, BuiltInModelState>,
) -> Result<String, String> {
    let models = state.models.clone();
    tokio::task::spawn_blocking(move || models.add_own(&path))
        .await
        .map_err(|e| format!("The file could not be read: {e}"))?
        .map(|own| own.id)
        .map_err(|e| e.to_string())
}

/// The card's status in a launch-tour scene (`launch_probe::BUILT_IN_SCENES`): the
/// offered models on a computer with 16 GB, at that scene's step. `None` for every
/// other view, which shows this computer's own status.
pub(crate) fn sample_status(scene: &str) -> Option<BuiltInStatus> {
    let computer = catalog::Computer {
        memory_bytes: 16 * GIB,
        graphics_memory_bytes: Some(12 * GIB),
        unified_memory: false,
    };
    let model = catalog::recommended(&computer)?;
    let id = model.id.to_string();
    let mut on_disk = OnDisk::Yes;
    let mut download = None;
    let mut run = RunState::Stopped;
    let mut chosen = None;
    let mut reading = None;
    let mut setting_up = None;
    match scene {
        "built-in-model" => on_disk = OnDisk::No,
        "built-in-model-downloading" => {
            on_disk = OnDisk::No;
            download = Some(DownloadView {
                model: Some(id),
                progress: Some(DownloadProgress {
                    step: local_models::DownloadStep::Downloading,
                    bytes: model.source.size / 5 * 2,
                    total: model.source.size,
                }),
            });
        }
        "built-in-model-starting" => {
            setting_up = Some(id.clone());
            run = RunState::Starting {
                model: id,
                step: local_models::StartStep::Loading,
            };
        }
        "built-in-model-preparing" => {
            setting_up = Some(id.clone());
            run = RunState::Starting {
                model: id,
                step: local_models::StartStep::Reading,
            };
            reading = Some(local_models::Reading {
                progress: 0.4,
                ahead: true,
            });
        }
        "built-in-model-ready" => {
            chosen = Some(id.clone());
            run = RunState::Ready {
                model: id,
                processor: local_models::server::Processor::Graphics,
            };
        }
        "built-in-model-failed" => {
            run = RunState::Failed {
                model: id,
                reason: LocalModelError::DiskSpace {
                    needed: local_models::gigabytes(
                        model.source.size + local_models::SPARE_DISK_BYTES,
                    ),
                    free: local_models::gigabytes(3 * GIB),
                }
                .to_string(),
            };
            on_disk = OnDisk::No;
        }
        _ => return None,
    }
    Some(BuiltInStatus {
        supported: true,
        engine_installed: true,
        recommended: Some(model.id),
        models: catalog::MODELS
            .iter()
            .map(|m| {
                let disk = if m.id == model.id {
                    on_disk
                } else {
                    OnDisk::No
                };
                offered(m, Some(&computer), disk)
            })
            .collect(),
        own: Vec::new(),
        download,
        run,
        reading,
        chosen,
        graphics_failure: None,
        setting_up,
        measured: BTreeSet::from([model.id.to_string()]),
    })
}

/// End the server when Shodh quits. Blocking, bounded by the server's own limits.
pub fn shutdown(app: &AppHandle) {
    if let Some(state) = app.try_state::<BuiltInModelState>() {
        state.models.cancel_download();
        state.models.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_the_person_stopped_has_its_own_code() {
        assert_eq!(
            serde_json::to_value(UseError::from(LocalModelError::Cancelled)).unwrap(),
            json!({ "code": "stopped", "message": "Stopped" })
        );
        assert_eq!(
            serde_json::to_value(UseError::from(LocalModelError::Offline)).unwrap()["code"],
            json!("failed")
        );
    }

    /// The UI's names for each state (`app/src/features/builtinModel/builtinApi.ts`).
    #[test]
    fn the_status_is_what_the_card_reads() {
        let dir = tempfile::tempdir().unwrap();
        let models = LocalModels::new(
            dir.path(),
            GuardCommand {
                program: "none".into(),
                args: Vec::new(),
                env: Vec::new(),
            },
        );
        let status = serde_json::to_value(read_status(&models, None, None, None)).unwrap();
        assert_eq!(status["run"], json!({ "kind": "stopped" }));
        assert_eq!(status["download"], serde_json::Value::Null);
        assert_eq!(status["own"], json!([]));
        assert_eq!(status["reading"], serde_json::Value::Null);
        assert_eq!(status["settingUp"], serde_json::Value::Null);
        assert_eq!(status["measured"], json!([]));
        assert_eq!(
            serde_json::to_value(local_models::StartStep::Reading).unwrap(),
            json!("reading")
        );
        assert_eq!(
            serde_json::to_value(local_models::Reading {
                progress: 0.5,
                ahead: true
            })
            .unwrap(),
            json!({ "progress": 0.5, "ahead": true })
        );
        assert_eq!(
            serde_json::to_value(RunState::Starting {
                model: "a".into(),
                step: local_models::StartStep::Comparing
            })
            .unwrap(),
            json!({ "kind": "starting", "model": "a", "step": "comparing" })
        );
        assert_eq!(status["engineInstalled"], json!(false));
        let first = &status["models"][0];
        assert_eq!(first["onDisk"], json!({ "kind": "no" }));
        for field in [
            "id",
            "name",
            "license",
            "page",
            "sizeBytes",
            "memoryGb",
            "fits",
        ] {
            assert!(!first[field].is_null(), "{field}");
        }
        assert_eq!(
            serde_json::to_value(OnDisk::Part { bytes: 7 }).unwrap(),
            json!({ "kind": "part", "bytes": 7 })
        );
        assert_eq!(
            serde_json::to_value(RunState::Failed {
                model: "m".into(),
                reason: "r".into()
            })
            .unwrap(),
            json!({ "kind": "failed", "model": "m", "reason": "r" })
        );
        assert_eq!(
            serde_json::to_value(RunState::Ready {
                model: "m".into(),
                processor: local_models::server::Processor::Cpu
            })
            .unwrap(),
            json!({ "kind": "ready", "model": "m", "processor": "cpu" })
        );
    }
}
