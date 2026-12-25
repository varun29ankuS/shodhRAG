//! Models Shodh runs itself, without Ollama or LM Studio: llama.cpp's official
//! `llama-server`, downloaded when the person asks for a model, run as a child
//! process and reached like any other OpenAI-compatible server.
//!
//! Design note: `docs/superpowers/specs/2026-12-23-built-in-models-design.md`.
//!
//! - [`catalog`]: the pinned server release and the offered models;
//! - [`install`]: unpacking the server;
//! - [`gguf`]: checking a model file of the person's own;
//! - [`process`]: a server program run as a child process that ends with Shodh;
//! - [`server`]: `llama-server`, one running model;
//! - this module: what is installed, downloads, and the one server at a time
//!   ([`LocalModels`]).

pub mod catalog;
pub mod computer;
pub mod gguf;
pub mod install;
#[cfg(test)]
mod live_tests;
pub mod prefix;
pub mod process;
#[cfg(test)]
mod scripted_tests;
pub mod server;
pub mod speed;
#[cfg(test)]
mod tests;

use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use futures::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
/// Stops a caller of [`LocalModels::connect_until`] and [`LocalModels::prepare`].
pub use tokio_util::sync::CancellationToken;

use crate::embeddings::model_store::{
    ArtifactState, ByteSource, InstallPhase, InstallProgress, ModelStore, ModelStoreError,
};
use crate::harness::model::{EnvValue, Secret};
use catalog::{ModelEntry, ModelFile, Sampling, MODELS};
use prefix::Prefix;
use process::GuardCommand;
use server::{Launch, Processor, Server, StartError, Watch};

/// The runtime's (omp) provider id of the built-in models.
pub const OMP_PROVIDER: &str = "shodh-builtin";
/// The environment variable the server's key reaches the runtime in.
pub const KEY_VAR: &str = "SHODH_BUILTIN_API_KEY";
/// The most tokens of one answer.
pub const MAX_OUTPUT_TOKENS: u32 = 4096;
/// How long the runtime waits for the first word, and between words. Reading a
/// long prompt on a processor without graphics takes minutes; the runtime's own
/// limit is five.
const RUNTIME_WAIT: Duration = Duration::from_secs(20 * 60);
/// Kept free on the disk after a download.
pub const SPARE_DISK_BYTES: u64 = 2 * 1024 * 1024 * 1024;

const FOLDER: &str = "local-models";
const OWN_MODELS: &str = "own.json";
const HTTP_TIMEOUT: Duration = Duration::from_secs(10);
/// For the one-word answer that proves a graphics card works.
const PROBE_TIMEOUT: Duration = Duration::from_secs(120);
/// For measuring how fast a model is: slower than this is too slow.
const MEASURE_TIMEOUT: Duration = Duration::from_secs(60);
/// The slot of the one answer at a time.
const SLOT: &str = "slots/0";

/// A failure, in words for the person.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LocalModelError {
    #[error("Shodh has no model engine for this computer")]
    Unsupported,
    #[error("This model isn't on this computer. Download it in Settings → Models")]
    NotInstalled,
    #[error("The model engine isn't complete. Download it again in Settings → Models")]
    EngineMissing,
    #[error("The model's file is gone: {0}")]
    FileMissing(String),
    #[error("{0} is answering. Try again when it finishes")]
    Busy(String),
    #[error("A model is already downloading")]
    Downloading,
    #[error("Stopped")]
    Cancelled,
    #[error("Turn off battery saver first")]
    SavesBattery,
    #[error("Not enough disk space: {needed} needed, {free} free")]
    DiskSpace { needed: String, free: String },
    #[error("Couldn't reach the download server. Check the internet connection and try again")]
    Offline,
    #[error("{0}")]
    Download(String),
    #[error("{0}")]
    File(#[from] gguf::GgufError),
    #[error("{0}")]
    Start(StartError),
    #[error("{0}")]
    Io(String),
}

impl LocalModelError {
    fn io(context: &str, error: impl std::fmt::Display) -> Self {
        Self::Io(format!("{context}: {error}"))
    }
}

impl From<StartError> for LocalModelError {
    fn from(error: StartError) -> Self {
        match error {
            StartError::Stopped => Self::Cancelled,
            other => Self::Start(other),
        }
    }
}

impl From<ModelStoreError> for LocalModelError {
    fn from(error: ModelStoreError) -> Self {
        match error {
            ModelStoreError::Unreachable { .. } => Self::Offline,
            ModelStoreError::Io { ref source, .. }
                if source.kind() == std::io::ErrorKind::StorageFull =>
            {
                Self::Download("The disk is full. Free some space and try again".to_string())
            }
            other => {
                let text = other.to_string();
                let mut chars = text.chars();
                Self::Download(chars.next().map_or_else(String::new, |first| {
                    first.to_uppercase().chain(chars).collect()
                }))
            }
        }
    }
}

/// `4.7 GB`, as model pages and stores write sizes.
pub fn gigabytes(bytes: u64) -> String {
    format!("{:.1} GB", bytes as f64 / 1e9)
}

/// A model file of the person's own. It stays where it is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OwnModel {
    pub id: String,
    pub name: String,
    pub path: PathBuf,
}

/// How much of an offered model is on disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum OnDisk {
    No,
    /// An interrupted download, which continues where it stopped.
    Part {
        bytes: u64,
    },
    Yes,
}

/// What the server is doing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum RunState {
    Stopped,
    Starting { model: String, step: StartStep },
    Ready { model: String, processor: Processor },
    Failed { model: String, reason: String },
}

/// The step a start is at.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum StartStep {
    Loading,
    /// The first time only: the graphics and the processor are compared.
    Comparing,
    /// The first time only: the model reads the fixed text of a chat ([`prefix`]).
    Reading,
}

/// The step a download is at.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum DownloadStep {
    Checking,
    Downloading,
    /// The connection failed: it is tried again after a wait.
    Waiting,
    Unpacking,
}

/// How far a download is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadProgress {
    pub step: DownloadStep,
    pub bytes: u64,
    pub total: u64,
}

struct Running {
    model: String,
    /// [`Model::file`].
    file: String,
    server: Server,
    context: u32,
    /// Which start this is: another start is another server, even on the same port.
    start: u64,
}

impl Running {
    /// The file of `text` as this server's model read it.
    fn read_name(&self, text: &str) -> String {
        prefix::file_name(
            text,
            &self.model,
            &self.file,
            self.context,
            self.server.processor,
        )
    }

    /// The address of its OpenAI-compatible API (`http://127.0.0.1:<port>/v1`).
    fn base_url(&self) -> String {
        format!("{}/v1", self.server.address())
    }

    /// The server's block of the runtime's `models.yml`, in the shape of
    /// [`crate::harness::endpoint::Endpoint::provider_config`]. It names the key's
    /// variable, never the key.
    fn provider_config(&self) -> Value {
        json!({
            "baseUrl": self.base_url(),
            "api": "openai-completions",
            "apiKey": KEY_VAR,
            "compat": {
                "maxTokensField": "max_tokens",
                "supportsStore": false,
                "supportsDeveloperRole": false,
            },
            "models": [{
                "id": self.model,
                "name": self.model,
                "reasoning": false,
                "input": ["text"],
                "contextWindow": self.context,
                "maxTokens": MAX_OUTPUT_TOKENS.min(self.context / 4),
            }],
        })
    }
}

/// The running server, as a caller uses it. While one is held, the server is not
/// replaced by another model's.
#[derive(Clone)]
pub struct Connection(Arc<Running>);

impl std::fmt::Debug for Connection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Connection")
            .field("model", &self.0.model)
            .field("server", &self.0.server)
            .field("context", &self.0.context)
            .finish()
    }
}

impl Connection {
    pub fn model(&self) -> &str {
        &self.0.model
    }

    /// The address of its OpenAI-compatible API (`http://127.0.0.1:<port>/v1`).
    pub fn base_url(&self) -> String {
        self.0.base_url()
    }

    pub fn key(&self) -> &Secret {
        &self.0.server.key
    }

    /// Tokens the model works with at once.
    pub fn context(&self) -> u32 {
        self.0.context
    }

    pub fn processor(&self) -> Processor {
        self.0.server.processor
    }

    /// [`LocalModels::provider_config`] of this server.
    pub fn provider_config(&self) -> Value {
        self.0.provider_config()
    }

    /// Tells one start of the server from any other: a session started with an
    /// earlier one is not reused (its key no longer works).
    pub fn config_digest(&self) -> u64 {
        let digest =
            Sha256::digest(format!("{} {}", self.0.start, self.provider_config()).as_bytes());
        let mut bytes = [0u8; 8];
        bytes.copy_from_slice(&digest[..8]);
        u64::from_le_bytes(bytes)
    }

    /// What a runtime session needs in its environment to use the server: the key,
    /// time for a slow computer to read a prompt, and no proxy for this computer's
    /// own address (`inherited`: the user's `NO_PROXY`, kept).
    pub fn runtime_env(&self, inherited: Option<&str>) -> Vec<(String, EnvValue)> {
        let wait = RUNTIME_WAIT.as_millis().to_string();
        let own = "127.0.0.1,localhost";
        let no_proxy = match inherited.map(str::trim).filter(|v| !v.is_empty()) {
            Some(value) => format!("{value},{own}"),
            None => own.to_string(),
        };
        vec![
            (KEY_VAR.into(), EnvValue::Secret(self.key().clone())),
            (
                "PI_OPENAI_STREAM_FIRST_EVENT_TIMEOUT_MS".into(),
                EnvValue::Plain(wait.clone()),
            ),
            (
                "PI_OPENAI_STREAM_IDLE_TIMEOUT_MS".into(),
                EnvValue::Plain(wait),
            ),
            ("NO_PROXY".into(), EnvValue::Plain(no_proxy.clone())),
            ("no_proxy".into(), EnvValue::Plain(no_proxy)),
        ]
    }
}

type Changed = Box<dyn Fn() + Send + Sync>;
type TellReading = Box<dyn Fn(Option<Reading>) + Send + Sync>;

/// How far the model is with the prompt it reads.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Reading {
    /// 0 to 1.
    pub progress: f32,
    /// The fixed text of a chat ([`LocalModels::prepare`]), not a question.
    pub ahead: bool,
}

/// What the running server's log says while it runs.
#[derive(Default)]
struct Watched {
    /// How far the model is with the prompt it reads now.
    reading: Mutex<Option<Reading>>,
    /// Whether that is the fixed text of a chat.
    ahead: AtomicBool,
    /// The fixed texts it has read since it loaded ([`prefix`]), by file name.
    read: Mutex<HashSet<String>>,
    /// The file of Shodh's own text ([`LocalModels::ask_own_text`]), once it is kept.
    own: Mutex<Option<String>>,
    on_reading: OnceLock<TellReading>,
    log: Option<Watch>,
}

impl Watched {
    fn line(&self, line: &str) {
        if let Some(log) = &self.log {
            (log.0)(line);
        }
        if let Some(progress) = prefix::progress(line) {
            self.set_reading(Some(progress));
        } else if ["prompt eval time", "n_gen =", "stop processing"]
            .iter()
            .any(|end| line.contains(end))
        {
            self.set_reading(None);
        } else if line.contains("entering sleeping state") {
            // Unloaded: what it had read is gone with it.
            lock(&self.read).clear();
        }
    }

    fn set_reading(&self, progress: Option<f32>) {
        let reading = progress.map(|progress| Reading {
            progress,
            ahead: self.ahead.load(Ordering::SeqCst),
        });
        let before = std::mem::replace(&mut *lock(&self.reading), reading);
        if before != reading {
            if let Some(tell) = self.on_reading.get() {
                tell(reading);
            }
        }
    }

    /// The model reads the fixed text of a chat now, or no longer.
    fn set_ahead(&self, ahead: bool) {
        if self.ahead.swap(ahead, Ordering::SeqCst) != ahead {
            self.set_reading(ahead.then_some(0.0));
        }
    }

    /// The server is another one, or none.
    fn reset(&self) {
        lock(&self.read).clear();
        *lock(&self.own) = None;
        self.set_reading(None);
    }
}

/// The model reads the fixed text of a chat for as long as this is alive.
struct Ahead<'a>(&'a Watched);

impl<'a> Ahead<'a> {
    fn new(watched: &'a Watched) -> Self {
        watched.set_ahead(true);
        Self(watched)
    }
}

impl Drop for Ahead<'_> {
    fn drop(&mut self) {
        self.0.set_ahead(false);
    }
}

/// The graphics a model may run on.
struct Graphics {
    devices: Vec<speed::Device>,
    /// The engine's names of the ones to use; all it finds when `None`.
    only: Option<String>,
}
type InUse = Box<dyn Fn(&str) -> bool + Send + Sync>;
type OwnText = Box<dyn Fn() -> BoxFuture<'static, Option<Prefix>> + Send + Sync>;

/// One who waits for a model.
struct Caller {
    n: u64,
    model: String,
    /// Cancelled once it does not want the model any more.
    stop: CancellationToken,
}

/// Those who wait for a model, and the start that runs for them.
#[derive(Default)]
struct Callers {
    next: u64,
    waiting: Vec<Caller>,
    starting: Option<(String, CancellationToken)>,
}

impl Callers {
    fn want(&self, model: &str) -> bool {
        self.waiting
            .iter()
            .any(|c| c.model == model && !c.stop.is_cancelled())
    }

    /// Stops the start nobody waits for any more.
    fn stop_unwanted(&self) {
        if let Some((model, start)) = &self.starting {
            if !self.want(model) {
                start.cancel();
            }
        }
    }
}

/// A [`Caller`] for as long as this is alive.
struct Calling {
    models: Arc<LocalModels>,
    n: u64,
}

impl Drop for Calling {
    fn drop(&mut self) {
        let mut callers = lock(&self.models.callers);
        callers.waiting.retain(|c| c.n != self.n);
        callers.stop_unwanted();
    }
}

/// The models on this computer and the one server that runs them.
pub struct LocalModels {
    root: PathBuf,
    guard: GuardCommand,
    /// Held while the server is started, replaced or a model removed.
    slot: tokio::sync::Mutex<()>,
    running: Mutex<Option<Arc<Running>>>,
    state: Mutex<RunState>,
    starts: AtomicU64,
    /// Why the graphics card is not used, once an attempt on it failed. Kept for
    /// this run of Shodh only: a new driver is tried at the next.
    graphics_failure: Mutex<Option<String>>,
    /// The running download's model (`None`: the engine alone) and its stop.
    download: Mutex<Option<(Option<String>, CancellationToken)>>,
    callers: Mutex<Callers>,
    own_file: Mutex<()>,
    changed: OnceLock<Changed>,
    in_use: OnceLock<InUse>,
    own_text: OnceLock<OwnText>,
    first_read: OnceLock<Changed>,
    idle_unload: Duration,
    /// How an own model picks its words; its file's or llama.cpp's way when `None`.
    own_sampling: Option<Sampling>,
    /// llama.cpp's names of the graphics devices to use, taken as they are: for tests.
    /// `None`: what this computer has.
    devices: Option<String>,
    /// How long the graphics card may take to load a model.
    graphics_wait: Duration,
    watched: Arc<Watched>,
    /// Held while a chat's fixed text is read or loaded ([`LocalModels::prepare`]).
    preparing: tokio::sync::Mutex<()>,
    /// Stops that when the server is replaced.
    stop_preparing: Mutex<CancellationToken>,
    /// [`computer::free_space`] and [`computer::saves_battery`], or a test's own.
    free_space: fn(&Path) -> std::io::Result<u64>,
    saves_battery: fn() -> bool,
    /// Runs in the engine's place.
    #[cfg(test)]
    test_engine: Option<install::Engine>,
}

impl std::fmt::Debug for LocalModels {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LocalModels")
            .field("root", &self.root)
            .field("state", &self.state())
            .finish_non_exhaustive()
    }
}

static SHARED: OnceLock<Arc<LocalModels>> = OnceLock::new();

/// Make `models` the app's own ([`shared`]). The first one stays.
pub fn share(models: Arc<LocalModels>) {
    if SHARED.set(models).is_err() {
        tracing::warn!("the built-in models were set up twice; the first are kept");
    }
}

/// The app's built-in models, once it has set them up.
pub fn shared() -> Option<&'static Arc<LocalModels>> {
    SHARED.get()
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// What is needed to start one model.
struct Model {
    id: String,
    /// Tells its file from any other: what is measured and read holds for one file.
    file: String,
    path: PathBuf,
    sampling: Option<Sampling>,
}

impl LocalModels {
    /// The models kept in the app's data folder. Reads nothing yet.
    pub fn new(data_dir: &Path, guard: GuardCommand) -> Self {
        Self {
            root: data_dir.join(FOLDER),
            guard,
            slot: tokio::sync::Mutex::new(()),
            running: Mutex::new(None),
            state: Mutex::new(RunState::Stopped),
            starts: AtomicU64::new(0),
            graphics_failure: Mutex::new(None),
            download: Mutex::new(None),
            callers: Mutex::default(),
            own_file: Mutex::new(()),
            changed: OnceLock::new(),
            in_use: OnceLock::new(),
            own_text: OnceLock::new(),
            first_read: OnceLock::new(),
            idle_unload: server::IDLE_UNLOAD,
            own_sampling: None,
            devices: None,
            graphics_wait: server::GRAPHICS_LOAD_TIMEOUT,
            watched: Arc::default(),
            preparing: tokio::sync::Mutex::new(()),
            stop_preparing: Mutex::new(CancellationToken::new()),
            free_space: computer::free_space,
            saves_battery: computer::saves_battery,
            #[cfg(test)]
            test_engine: None,
        }
    }

    /// Give every line of the server's log to `watch`: for tests that measure.
    pub fn with_log(self, watch: impl Fn(&str) + Send + Sync + 'static) -> Self {
        Self {
            watched: Arc::new(Watched {
                log: Some(Watch(Arc::new(watch))),
                ..Watched::default()
            }),
            ..self
        }
    }

    /// Pick every word of an own model this way: for tests that need the same answer
    /// each time.
    pub fn with_own_sampling(self, sampling: Sampling) -> Self {
        Self {
            own_sampling: Some(sampling),
            ..self
        }
    }

    /// Call `changed` after every change of [`Self::state`] and of what is
    /// installed.
    pub fn on_change(&self, changed: impl Fn() + Send + Sync + 'static) {
        let _ = self.changed.set(Box::new(changed));
    }

    /// Ask `in_use` whether a model is answering outside this process (an agent
    /// session's run) before its server is replaced.
    pub fn ask_in_use(&self, in_use: impl Fn(&str) -> bool + Send + Sync + 'static) {
        let _ = self.in_use.set(Box::new(in_use));
    }

    /// Ask `own_text` for the fixed text of a chat as far as it is Shodh's own: nothing
    /// a person or a connected tool wrote. The model reads it at its first start, and
    /// what it read is kept on disk ([`prefix`]).
    pub fn ask_own_text(
        &self,
        own_text: impl Fn() -> BoxFuture<'static, Option<Prefix>> + Send + Sync + 'static,
    ) {
        let _ = self.own_text.set(Box::new(own_text));
    }

    /// Tell `begun` when a model starts to read that text, which takes most of its first
    /// start: time to get ready what the first chat needs next. Not when it is on disk.
    pub fn on_first_read(&self, begun: impl Fn() + Send + Sync + 'static) {
        let _ = self.first_read.set(Box::new(begun));
    }

    fn notify(&self) {
        if let Some(changed) = self.changed.get() {
            changed();
        }
    }

    fn set_state(&self, state: RunState) {
        *lock(&self.state) = state;
        self.notify();
    }

    /// What the server is doing now.
    pub fn state(&self) -> RunState {
        let state = lock(&self.state).clone();
        if matches!(state, RunState::Ready { .. }) && self.with_running(|_| ()).is_none() {
            return RunState::Stopped;
        }
        state
    }

    /// Why the graphics card is not used, when an attempt on it failed.
    pub fn graphics_failure(&self) -> Option<String> {
        lock(&self.graphics_failure).clone()
    }

    fn runtime_dir(&self) -> PathBuf {
        self.root.join("runtime")
    }

    // --- What is installed -------------------------------------------------

    /// Whether the engine is installed.
    pub fn engine_installed(&self) -> bool {
        catalog::server_archive()
            .is_some_and(|archive| install::installed(&self.runtime_dir(), &archive).is_some())
    }

    /// How much of `file` is on disk, from file sizes and stamps only.
    pub fn on_disk(&self, file: &ModelFile<'_>) -> OnDisk {
        let store = ModelStore::with_artifacts(&self.root, vec![file.artifact(file.file)]);
        let artifact = store
            .status(false)
            .ok()
            .and_then(|status| status.artifacts.into_iter().next());
        match artifact {
            Some(a) if a.state == ArtifactState::Verified => OnDisk::Yes,
            Some(a) if a.state == ArtifactState::Partial => OnDisk::Part {
                bytes: a.present_bytes,
            },
            _ => OnDisk::No,
        }
    }

    /// The person's own model files.
    pub fn own_models(&self) -> Vec<OwnModel> {
        let _file = lock(&self.own_file);
        self.read_own()
    }

    fn read_own(&self) -> Vec<OwnModel> {
        match std::fs::read(self.root.join(OWN_MODELS)) {
            Ok(json) => serde_json::from_slice(&json).unwrap_or_else(|e| {
                tracing::warn!(error = %e, "the list of own models could not be read");
                Vec::new()
            }),
            Err(_) => Vec::new(),
        }
    }

    fn write_own(&self, models: &[OwnModel]) -> Result<(), LocalModelError> {
        let write = || -> std::io::Result<()> {
            std::fs::create_dir_all(&self.root)?;
            let path = self.root.join(OWN_MODELS);
            let temporary = path.with_extension("json.tmp");
            let json = serde_json::to_vec_pretty(models).map_err(std::io::Error::other)?;
            std::fs::write(&temporary, json)?;
            std::fs::rename(&temporary, &path)
        };
        write().map_err(|e| LocalModelError::io("The model couldn't be saved", e))
    }

    /// Add a GGUF file of the person's own, after checking that it is a chat model
    /// that can call tools. Reads the file's header. Blocking.
    pub fn add_own(&self, path: &Path) -> Result<OwnModel, LocalModelError> {
        let path =
            std::path::absolute(path).map_err(|e| gguf::GgufError::Unreadable(e.to_string()))?;
        let chat = gguf::read_chat_model(&path)?;
        let stem = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let model = OwnModel {
            id: own_id(&stem, &path),
            name: chat.name.unwrap_or(stem),
            path,
        };
        {
            let _file = lock(&self.own_file);
            let mut models = self.read_own();
            models.retain(|m| m.id != model.id);
            models.push(model.clone());
            self.write_own(&models)?;
        }
        self.notify();
        Ok(model)
    }

    /// The name people see for a model that is on this computer; `None` when it is
    /// not (an own model's file may have been moved).
    pub fn installed_name(&self, id: &str) -> Option<String> {
        if let Some(model) = catalog::curated(id) {
            return (self.on_disk(&model.source) == OnDisk::Yes).then(|| model.name.to_string());
        }
        self.own_models()
            .into_iter()
            .find(|m| m.id == id && m.path.is_file())
            .map(|m| m.name)
    }

    /// Every model that can be used now: `(id, name)`. Empty without the engine.
    pub fn usable(&self) -> Vec<(String, String)> {
        // Nothing was ever downloaded: one look at the disk, at app start too.
        if !self.root.is_dir() || !self.engine_installed() {
            return Vec::new();
        }
        MODELS
            .iter()
            .filter(|m| self.on_disk(&m.source) == OnDisk::Yes)
            .map(|m| (m.id.to_string(), m.name.to_string()))
            .chain(
                self.own_models()
                    .into_iter()
                    .filter(|m| m.path.is_file())
                    .map(|m| (m.id, m.name)),
            )
            .collect()
    }

    fn model(&self, id: &str) -> Result<Model, LocalModelError> {
        if let Some(model) = catalog::curated(id) {
            if self.on_disk(&model.source) != OnDisk::Yes {
                return Err(LocalModelError::NotInstalled);
            }
            return Ok(Model {
                id: id.to_string(),
                file: model.source.sha256.to_string(),
                path: self.root.join(model.artifact().relative_path),
                sampling: Some(model.sampling),
            });
        }
        let own = self
            .own_models()
            .into_iter()
            .find(|m| m.id == id)
            .ok_or(LocalModelError::NotInstalled)?;
        let Some(data) = std::fs::metadata(&own.path).ok().filter(|d| d.is_file()) else {
            return Err(LocalModelError::FileMissing(own.path.display().to_string()));
        };
        let changed = data
            .modified()
            .ok()
            .and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok())
            .unwrap_or_default();
        Ok(Model {
            id: own.id,
            file: format!(
                "{} {} {}",
                own.path.display(),
                data.len(),
                changed.as_nanos()
            ),
            path: own.path,
            sampling: self.own_sampling,
        })
    }

    // --- Downloads ---------------------------------------------------------

    /// The model being downloaded, if any (`Some(None)`: the engine alone).
    pub fn downloading(&self) -> Option<Option<String>> {
        lock(&self.download)
            .as_ref()
            .map(|(model, _)| model.clone())
    }

    /// Stop the running download. What arrived is kept and used by the next one.
    pub fn cancel_download(&self) {
        if let Some((_, stop)) = lock(&self.download).as_ref() {
            stop.cancel();
        }
    }

    /// Download and unpack the engine, unless it is installed, and `model`, unless
    /// `None` or on disk. One at a time. An interrupted download continues.
    pub async fn download(
        &self,
        model: Option<&ModelEntry<'_>>,
        source: &dyn ByteSource,
        progress: &(dyn Fn(DownloadProgress) + Send + Sync),
    ) -> Result<(), LocalModelError> {
        self.download_with(model, source, progress, &|dir| computer::free_space(dir))
            .await
    }

    async fn download_with(
        &self,
        model: Option<&ModelEntry<'_>>,
        source: &dyn ByteSource,
        progress: &(dyn Fn(DownloadProgress) + Send + Sync),
        free_space: &(dyn Fn(&Path) -> std::io::Result<u64> + Send + Sync),
    ) -> Result<(), LocalModelError> {
        let stop = CancellationToken::new();
        {
            let mut download = lock(&self.download);
            if download.is_some() {
                return Err(LocalModelError::Downloading);
            }
            *download = Some((model.map(|m| m.id.to_string()), stop.clone()));
        }
        // Whatever ends this, a dropped call included, the next may start.
        struct Finished<'a>(&'a LocalModels);
        impl Drop for Finished<'_> {
            fn drop(&mut self) {
                *lock(&self.0.download) = None;
                self.0.notify();
            }
        }
        let _finished = Finished(self);
        self.notify();
        tokio::select! {
            biased;
            () = stop.cancelled() => Err(LocalModelError::Cancelled),
            result = self.fetch(model, source, progress, free_space) => result,
        }
    }

    async fn fetch(
        &self,
        model: Option<&ModelEntry<'_>>,
        source: &dyn ByteSource,
        progress: &(dyn Fn(DownloadProgress) + Send + Sync),
        free_space: &(dyn Fn(&Path) -> std::io::Result<u64> + Send + Sync),
    ) -> Result<(), LocalModelError> {
        let archive = catalog::server_archive().ok_or(LocalModelError::Unsupported)?;
        let runtime = self.runtime_dir();
        let needs_engine = install::installed(&runtime, &archive).is_none();
        let mut artifacts = Vec::new();
        if needs_engine {
            artifacts.push(archive.artifact());
        }
        artifacts.extend(model.map(ModelEntry::artifact));
        let store = ModelStore::with_artifacts(&self.root, artifacts);

        let status = store.status(false)?;
        let missing: u64 = status
            .artifacts
            .iter()
            .filter(|a| !matches!(a.state, ArtifactState::Verified | ArtifactState::Unverified))
            .map(|a| match a.state {
                ArtifactState::Partial => a.size.saturating_sub(a.present_bytes),
                _ => a.size,
            })
            .sum();
        if missing > 0 {
            let needed = missing + SPARE_DISK_BYTES;
            let free = free_space(&self.root)
                .map_err(|e| LocalModelError::io("The disk couldn't be checked", e))?;
            if free < needed {
                return Err(LocalModelError::DiskSpace {
                    needed: gigabytes(needed),
                    free: gigabytes(free),
                });
            }
        }

        let total = status.total_bytes;
        let report = |p: &InstallProgress| {
            progress(DownloadProgress {
                step: match p.phase {
                    InstallPhase::Checking | InstallPhase::Verifying => DownloadStep::Checking,
                    InstallPhase::Downloading | InstallPhase::Verified => DownloadStep::Downloading,
                    InstallPhase::Waiting => DownloadStep::Waiting,
                },
                bytes: p.overall_bytes,
                total,
            });
        };
        store.install(source, &report).await?;

        if needs_engine {
            progress(DownloadProgress {
                step: DownloadStep::Unpacking,
                bytes: total,
                total,
            });
            // A running server keeps its files open: end it before they are replaced.
            let _slot = self.slot.lock().await;
            self.stop();
            let path = self.root.join(archive.artifact().relative_path);
            tokio::task::spawn_blocking(move || {
                let unpacked = install::unpack(&path, &archive, &runtime);
                if unpacked.is_ok() {
                    remove_download(&path);
                }
                unpacked
            })
            .await
            .map_err(|e| LocalModelError::io("Unpacking stopped", e))?
            .map_err(|e| LocalModelError::io("The model engine couldn't be installed", e))?;
        }
        Ok(())
    }

    /// Remove a model: an offered one's files (a part of a download too), or an own
    /// one from the list (its file is the person's and stays).
    pub async fn remove(&self, id: &str) -> Result<(), LocalModelError> {
        if self.downloading().flatten().as_deref() == Some(id) {
            return Err(LocalModelError::Downloading);
        }
        if lock(&self.callers).want(id) {
            return Err(self.busy(id));
        }
        let _slot = self.slot.lock().await;
        self.end_if(|running| running.model == id).await?;
        prefix::forget(&prefix::folder(&self.root), id);
        speed::forget(&self.root, id);
        if let Some(model) = catalog::curated(id) {
            let dir = self.root.join(model.source.folder());
            match tokio::fs::remove_dir_all(&dir).await {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(LocalModelError::io("The model couldn't be deleted", e)),
            }
        } else {
            let _file = lock(&self.own_file);
            let mut models = self.read_own();
            models.retain(|m| m.id != id);
            self.write_own(&models)?;
        }
        let failed_here =
            matches!(&*lock(&self.state), RunState::Failed { model, .. } if model == id);
        if failed_here {
            *lock(&self.state) = RunState::Stopped;
        }
        self.notify();
        Ok(())
    }

    // --- The server --------------------------------------------------------

    /// Something of the running server, if there is one, without holding it.
    fn with_running<T>(&self, read: impl Fn(&Arc<Running>) -> T) -> Option<T> {
        lock(&self.running)
            .as_ref()
            .filter(|running| running.server.is_running())
            .map(read)
    }

    /// The running server, if there is one.
    pub fn connection(&self) -> Option<Connection> {
        self.with_running(|running| Connection(running.clone()))
    }

    /// The running server's block of the runtime's `models.yml`
    /// ([`Connection::provider_config`]).
    pub fn provider_config(&self) -> Option<Value> {
        self.with_running(|running| running.provider_config())
    }

    /// End the server and the running start now, whatever uses it (the app is closing).
    /// Blocking.
    pub fn stop(&self) {
        if let Some((_, start)) = &lock(&self.callers).starting {
            start.cancel();
        }
        let running = lock(&self.running).take();
        if let Some(running) = running {
            running.server.stop();
            self.set_state(RunState::Stopped);
        }
    }

    fn busy(&self, id: &str) -> LocalModelError {
        LocalModelError::Busy(self.installed_name(id).unwrap_or_else(|| id.to_string()))
    }

    /// End the running server when `which` holds, unless something is using it. Reading
    /// a chat's fixed text ahead is not using it: that is stopped first.
    async fn end_if(&self, which: impl Fn(&Running) -> bool) -> Result<(), LocalModelError> {
        if !lock(&self.running).as_ref().is_some_and(|r| which(r)) {
            return Ok(());
        }
        std::mem::take(&mut *lock(&self.stop_preparing)).cancel();
        let _preparing = self.preparing.lock().await;
        let ended = {
            let mut running = lock(&self.running);
            let Some(current) = running.as_ref().filter(|r| which(r)) else {
                return Ok(());
            };
            if current.server.is_running() {
                let asked = self.in_use.get();
                if Arc::strong_count(current) > 1
                    || asked.is_some_and(|in_use| in_use(&current.model))
                {
                    let id = current.model.clone();
                    drop(running);
                    return Err(self.busy(&id));
                }
            }
            running.take()
        };
        if let Some(ended) = ended {
            // Ending a process waits for it.
            tokio::task::spawn_blocking(move || ended.server.stop())
                .await
                .map_err(|e| LocalModelError::io("The model couldn't be stopped", e))?;
            self.set_state(RunState::Stopped);
        }
        Ok(())
    }

    /// [`Self::connect_until`], for a caller that does not stop.
    pub async fn connect(self: &Arc<Self>, id: &str) -> Result<Connection, LocalModelError> {
        self.connect_until(id, &CancellationToken::new()).await
    }

    /// A server running `id`: the running one, or a new one once the model has
    /// loaded. Callers at the same time wait for one start. A caller that goes away
    /// does not stop it; `stop` does, unless another caller wants the model too.
    pub async fn connect_until(
        self: &Arc<Self>,
        id: &str,
        stop: &CancellationToken,
    ) -> Result<Connection, LocalModelError> {
        let calling = {
            let mut callers = lock(&self.callers);
            callers.next += 1;
            let n = callers.next;
            callers.waiting.push(Caller {
                n,
                model: id.to_string(),
                stop: stop.clone(),
            });
            Calling {
                models: self.clone(),
                n,
            }
        };
        let (wanted, until) = (id.to_string(), stop.clone());
        let mut task = tokio::spawn(async move {
            let models = &calling.models;
            let connecting = models.connect_in_turn(&wanted, &until);
            tokio::pin!(connecting);
            tokio::select! {
                biased;
                connected = &mut connecting => return connected,
                () = until.cancelled() => lock(&models.callers).stop_unwanted(),
            }
            connecting.await
        });
        let left_to_others = async {
            stop.cancelled().await;
            if !lock(&self.callers).want(id) {
                // The start ends: its end is the answer.
                std::future::pending::<()>().await;
            }
        };
        tokio::select! {
            biased;
            connected = &mut task => connected
                .map_err(|e| LocalModelError::io("Starting the model stopped", e))?,
            () = left_to_others => Err(LocalModelError::Cancelled),
        }
    }

    async fn connect_in_turn(
        &self,
        id: &str,
        stop: &CancellationToken,
    ) -> Result<Connection, LocalModelError> {
        let _slot = tokio::select! {
            biased;
            slot = self.slot.lock() => slot,
            () = stop.cancelled() => return Err(LocalModelError::Cancelled),
        };
        if let Some(connection) = self.connection().filter(|c| c.model() == id) {
            return Ok(connection);
        }
        let start = CancellationToken::new();
        {
            let mut callers = lock(&self.callers);
            if stop.is_cancelled() && !callers.want(id) {
                return Err(LocalModelError::Cancelled);
            }
            callers.starting = Some((id.to_string(), start.clone()));
        }
        let started = self.start_server(id, &start).await;
        lock(&self.callers).starting = None;
        started
    }

    async fn start_server(
        &self,
        id: &str,
        stop: &CancellationToken,
    ) -> Result<Connection, LocalModelError> {
        let model = self.model(id)?;
        let archive = catalog::server_archive().ok_or(LocalModelError::Unsupported)?;
        let engine = install::installed(&self.runtime_dir(), &archive)
            .ok_or(LocalModelError::EngineMissing)?;
        #[cfg(test)]
        let engine = self.test_engine.clone().unwrap_or(engine);
        self.note_lost_graphics();
        self.end_if(|_| true).await?;
        self.watched.reset();
        prefix::remove_parts(&prefix::folder(&self.root));
        self.set_state(RunState::Starting {
            model: id.to_string(),
            step: StartStep::Loading,
        });
        match self.start(&model, engine, stop).await {
            Ok(running) => {
                // Before anyone gets the server's address: nothing else is in the model.
                if let Err(e) = self.read_own_text(&running, stop).await {
                    tracing::warn!(error = %e, "the fixed text of a chat was not read ahead");
                }
                let running = Arc::new(running);
                *lock(&self.running) = Some(running.clone());
                self.set_state(RunState::Ready {
                    model: id.to_string(),
                    processor: running.server.processor,
                });
                Ok(Connection(running))
            }
            Err(LocalModelError::Cancelled) => {
                self.set_state(RunState::Stopped);
                Err(LocalModelError::Cancelled)
            }
            Err(e) => {
                tracing::warn!(model = id, error = %e, "the built-in model did not start");
                self.set_state(RunState::Failed {
                    model: id.to_string(),
                    reason: e.to_string(),
                });
                Err(e)
            }
        }
    }

    /// A server on the graphics card that ended by itself (one Shodh ends is taken
    /// away first): its driver passed the first word and failed later, and would again.
    fn note_lost_graphics(&self) {
        let ended = lock(&self.running)
            .as_ref()
            .and_then(|running| Some((running.model.clone(), running.server.ended()?)));
        if let Some((model, status)) = ended {
            tracing::warn!(model, %status, "the model engine ended by itself");
        }
        let lost = lock(&self.running).as_ref().is_some_and(|running| {
            running.server.processor == Processor::Graphics && !running.server.is_running()
        });
        if lost {
            tracing::warn!("the model stopped on the graphics card; the processor will run it");
            *lock(&self.graphics_failure) =
                Some("The model stopped on the graphics card".to_string());
        }
    }

    /// The graphics this computer has for the engine; `None` when there are none.
    async fn graphics(
        &self,
        engine: &install::Engine,
        stop: &CancellationToken,
    ) -> Result<Option<Graphics>, StartError> {
        if self.devices.is_some() {
            return Ok(Some(Graphics {
                devices: Vec::new(),
                only: self.devices.clone(),
            }));
        }
        // Apple silicon's graphics (Metal) are in the engine itself.
        if cfg!(target_os = "macos") {
            return Ok(Some(Graphics {
                devices: Vec::new(),
                only: None,
            }));
        }
        if engine.graphics_library.is_none() {
            return Ok(None);
        }
        let (engine, guard, stop) = (engine.clone(), self.guard.clone(), stop.clone());
        let lines =
            tokio::task::spawn_blocking(move || server::list_devices(&engine, &guard, &stop))
                .await
                .map_err(|e| StartError::Spawn(e.to_string()))??;
        let (devices, others) = speed::graphics_devices(&lines);
        tracing::info!(?devices, "graphics for the built-in model");
        let names: Vec<&str> = devices.iter().map(|d| d.id.as_str()).collect();
        let only = others.then(|| names.join(","));
        Ok((!devices.is_empty()).then_some(Graphics { devices, only }))
    }

    /// Start `model` where it runs fastest: on the graphics or on the processor, which
    /// also takes over when the graphics fail.
    async fn start(
        &self,
        model: &Model,
        engine: install::Engine,
        stop: &CancellationToken,
    ) -> Result<Running, LocalModelError> {
        let mut failed = None;
        let mut graphics = None;
        if self.graphics_failure().is_none() {
            match self.graphics(&engine, stop).await {
                Ok(found) => graphics = found,
                Err(StartError::Stopped) => return Err(LocalModelError::Cancelled),
                Err(e) => failed = Some(e.to_string()),
            }
        }
        let size = std::fs::metadata(&model.path).map_or(0, |file| file.len());
        // Integrated graphics may be the slower ones: measured once.
        let key = graphics
            .as_ref()
            .filter(|_| !cfg!(target_os = "macos") && !card_holds(size))
            .map(|g| speed::key(&model.file, &g.devices));
        let choice = key
            .as_deref()
            .and_then(|key| speed::remembered(&self.root, key));
        if choice
            .as_ref()
            .is_some_and(|c| c.processor == Processor::Cpu)
        {
            graphics = None;
        }
        if let Some(graphics) = &graphics {
            match self.attempt(model, &engine, Some(graphics), stop).await {
                // On battery saver both are slower than they are: measured another time.
                Ok(running) => match key.filter(|_| choice.is_none() && !(self.saves_battery)()) {
                    Some(key) if running.server.processor == Processor::Graphics => {
                        return self
                            .faster(model, &engine, graphics, running, &key, stop)
                            .await
                    }
                    _ => return Ok(running),
                },
                Err(
                    e @ (StartError::MissingRuntime | StartError::NoTools | StartError::Stopped),
                ) => return Err(e.into()),
                Err(e) => {
                    tracing::warn!(error = %e, "the graphics card can't run the model; the processor will");
                    failed = Some(e.to_string());
                }
            }
        }
        // A card may hold a model that the computer's memory does not.
        let instead_of_graphics = failed.is_some() || self.graphics_failure().is_some();
        if instead_of_graphics && !memory_holds(&model.path) {
            return Err(StartError::Memory.into());
        }
        let running = self.attempt(model, &engine, None, stop).await?;
        // Only now is it the card: a model that starts on neither says nothing of it.
        if failed.is_some() {
            *lock(&self.graphics_failure) = failed;
        }
        Ok(running)
    }

    /// Measure the model on the graphics, where it runs now, and on the processor;
    /// remember the faster one and leave the model running there.
    async fn faster(
        &self,
        model: &Model,
        engine: &install::Engine,
        graphics: &Graphics,
        on_graphics: Running,
        key: &str,
        stop: &CancellationToken,
    ) -> Result<Running, LocalModelError> {
        if !memory_holds(&model.path) {
            return Ok(on_graphics);
        }
        self.set_state(RunState::Starting {
            model: model.id.clone(),
            step: StartStep::Comparing,
        });
        let on_graphics_speed = measure(&on_graphics.server, stop).await?;
        // One at a time: two would share the memory, and slow each other down.
        end(on_graphics).await?;
        let (on_cpu, on_cpu_speed) = match self.attempt(model, engine, None, stop).await {
            Ok(running) => {
                let speed = measure(&running.server, stop).await?;
                (Some(running), speed)
            }
            Err(StartError::Stopped) => return Err(LocalModelError::Cancelled),
            Err(e) => {
                tracing::warn!(error = %e, "the processor can't run the model");
                let speed = match e {
                    StartError::Memory | StartError::Exited(_) => speed::Measured::CantRun,
                    StartError::TimedOut => speed::Measured::TooSlow,
                    _ => speed::Measured::Unknown,
                };
                (None, speed)
            }
        };
        let (choice, certain) = speed::Choice::between(&model.id, on_graphics_speed, on_cpu_speed);
        tracing::info!(model = %model.id, ?choice, certain, "compared the graphics and the processor");
        let processor = choice.processor;
        if certain {
            speed::remember(&self.root, key, choice);
        }
        match on_cpu {
            Some(running) if processor == Processor::Cpu => Ok(running),
            on_cpu => {
                if let Some(running) = on_cpu {
                    end(running).await?;
                }
                self.set_state(RunState::Starting {
                    model: model.id.clone(),
                    step: StartStep::Loading,
                });
                match self.attempt(model, engine, Some(graphics), stop).await {
                    Ok(running) => Ok(running),
                    Err(StartError::Stopped) => Err(LocalModelError::Cancelled),
                    // It ran there a minute ago; the processor did too.
                    Err(e) => {
                        tracing::warn!(error = %e, "the graphics card can't run the model again; the processor will");
                        *lock(&self.graphics_failure) = Some(e.to_string());
                        Ok(self.attempt(model, engine, None, stop).await?)
                    }
                }
            }
        }
    }

    // --- The fixed text of a chat -------------------------------------------

    /// Tell `tell` how far the model is with the prompt it reads, and `None`
    /// once it has. The first caller stays.
    pub fn on_reading(&self, tell: impl Fn(Option<Reading>) + Send + Sync + 'static) {
        let _ = self.watched.on_reading.set(Box::new(tell));
    }

    /// How far the model is with the prompt it reads now.
    pub fn reading(&self) -> Option<Reading> {
        *lock(&self.watched.reading)
    }

    /// Have the model read the fixed text of a chat, so a question only adds its own.
    /// Nothing to do when it has since it loaded. It stays in memory: only
    /// [`Self::ask_own_text`]'s is kept on disk. What fails here only costs time: the
    /// question brings the same text. `false` when `stop` or another model's start
    /// stopped it.
    pub async fn prepare(
        &self,
        connection: Connection,
        prefix: &Prefix,
        stop: &CancellationToken,
    ) -> bool {
        let replaced = lock(&self.stop_preparing).clone();
        let stopped = async {
            tokio::select! {
                () = stop.cancelled() => {}
                () = replaced.cancelled() => {}
            }
        };
        tokio::pin!(stopped);
        let turn = tokio::select! {
            biased;
            () = &mut stopped => return false,
            turn = self.preparing.lock() => turn,
        };
        let prepared = tokio::select! {
            biased;
            () = &mut stopped => None,
            prepared = self.read_prefix(&connection.0, prefix) => Some(prepared),
        };
        // In this order: who waits for the turn may end the server.
        drop(connection);
        drop(turn);
        if let Some(Err(e)) = &prepared {
            tracing::warn!(error = %e, "the fixed text of a chat was not read ahead");
        }
        prepared.is_some()
    }

    async fn read_prefix(&self, running: &Running, prefix: &Prefix) -> Result<(), StartError> {
        let reader = Reader::new(&running.server)?;
        let text = reader.text(prefix).await?;
        let name = running.read_name(&text);
        let has_read = |name: &String| lock(&self.watched.read).contains(name);
        if has_read(&name) {
            return Ok(());
        }
        // Unloaded since: Shodh's own text is what every chat begins with.
        let own = lock(&self.watched.own).clone();
        if let Some(own) = own.filter(|own| !has_read(own)) {
            if reader.restore(&prefix::folder(&self.root), &own).await {
                lock(&self.watched.read).insert(own);
            }
        }
        if !has_read(&name) {
            let _ahead = Ahead::new(&self.watched);
            reader.read(&text).await?;
            lock(&self.watched.read).insert(name);
        }
        Ok(())
    }

    /// Have the starting server's model read Shodh's own text, from its file or, the
    /// first time, word by word, and keep that file. Only for a server whose address
    /// and key nobody has: a file holds all that is in the model. Stopped, the model is
    /// as ready as without it.
    async fn read_own_text(
        &self,
        running: &Running,
        stop: &CancellationToken,
    ) -> Result<(), StartError> {
        let Some(own_text) = self.own_text.get() else {
            return Ok(());
        };
        let reader = Reader::new(&running.server)?;
        let folder = prefix::folder(&self.root);
        let reading = async {
            let Some(prefix) = own_text().await else {
                return Ok(None);
            };
            let text = reader.text(&prefix).await?;
            let name = running.read_name(&text);
            if reader.restore(&folder, &name).await {
                return Ok(Some((name, None)));
            }
            self.set_state(RunState::Starting {
                model: running.model.clone(),
                step: StartStep::Reading,
            });
            if let Some(begun) = self.first_read.get() {
                begun();
            }
            let _ahead = Ahead::new(&self.watched);
            let tokens = reader.read(&text).await?;
            Ok::<_, StartError>(Some((name, Some(tokens))))
        };
        let read = tokio::select! {
            biased;
            () = stop.cancelled() => return Ok(()),
            read = reading => read?,
        };
        let Some((name, new)) = read else {
            return Ok(());
        };
        lock(&self.watched.read).insert(name.clone());
        if let Some(tokens) = new {
            let free = (self.free_space)(&folder).unwrap_or(0);
            if free < SPARE_DISK_BYTES + prefix::MOST_BYTES {
                tracing::info!(free, "too little disk space to keep what the model read");
                return Ok(());
            }
            let kept = reader.keep(&folder, &name, tokens).await;
            prefix::tidy(&folder, prefix::MOST_BYTES);
            if let Err(e) = kept {
                tracing::warn!(error = %e, "what the model read could not be kept");
                return Ok(());
            }
        }
        *lock(&self.watched.own) = Some(name);
        Ok(())
    }

    // --- Speed --------------------------------------------------------------

    /// The models whose speed was measured, on the graphics and on the processor.
    pub fn measured(&self) -> BTreeSet<String> {
        speed::measured(&self.root)
    }

    /// Compare the graphics and the processor again at the next start of `id`, which
    /// this ends when it runs.
    pub async fn measure_again(&self, id: &str) -> Result<(), LocalModelError> {
        if (self.saves_battery)() {
            return Err(LocalModelError::SavesBattery);
        }
        if lock(&self.callers).want(id) {
            return Err(self.busy(id));
        }
        let _slot = self.slot.lock().await;
        self.end_if(|running| running.model == id).await?;
        speed::forget(&self.root, id);
        *lock(&self.graphics_failure) = None;
        self.notify();
        Ok(())
    }

    async fn attempt(
        &self,
        model: &Model,
        engine: &install::Engine,
        graphics: Option<&Graphics>,
        stop: &CancellationToken,
    ) -> Result<Running, StartError> {
        let processor = match graphics {
            Some(_) => Processor::Graphics,
            None => Processor::Cpu,
        };
        let load_timeout = match processor {
            Processor::Graphics => self.graphics_wait,
            Processor::Cpu => server::LOAD_TIMEOUT,
        };
        let loading = stop.clone();
        let watched = self.watched.clone();
        let read_folder = prefix::folder(&self.root);
        let read_folder = match std::fs::create_dir_all(&read_folder) {
            Ok(()) => Some(read_folder),
            Err(e) => {
                tracing::warn!(error = %e, "what the model reads can't be kept");
                None
            }
        };
        let (engine, path, alias, guard, devices, sampling, idle_unload) = (
            engine.clone(),
            model.path.clone(),
            model.id.clone(),
            self.guard.clone(),
            graphics.and_then(|g| g.only.clone()),
            model.sampling,
            self.idle_unload,
        );
        let server = tokio::task::spawn_blocking(move || {
            Server::start(&Launch {
                engine: &engine,
                model: &path,
                alias: &alias,
                sampling,
                memory_bytes: computer::detect().map_or(0, |c| c.memory_bytes),
                processor,
                devices: devices.as_deref(),
                idle_unload,
                read_folder: read_folder.as_deref(),
                load_timeout,
                stop: &loading,
                guard: &guard,
                watch: Watch(Arc::new(move |line| watched.line(line))),
            })
        })
        .await
        .map_err(|e| StartError::Spawn(e.to_string()))??;
        let client = client().map_err(StartError::NoAnswer)?;
        let check = async {
            let context = check_model(&client, &server).await?;
            if server.processor == Processor::Graphics {
                check_answer(&client, &server, &model.id).await?;
            }
            Ok::<u32, StartError>(context)
        };
        let context = tokio::select! {
            biased;
            () = stop.cancelled() => Err(StartError::Stopped),
            checked = check => checked,
        }?;
        Ok(Running {
            model: model.id.clone(),
            file: model.file.clone(),
            server,
            context,
            start: self.starts.fetch_add(1, Ordering::Relaxed) + 1,
        })
    }
}

/// Whether this computer's memory holds the model in `path` with everything else it
/// needs. What cannot be read is left to the engine to say.
fn memory_holds(path: &Path) -> bool {
    match (std::fs::metadata(path), computer::detect()) {
        (Ok(file), Some(computer)) => {
            catalog::fits_in_memory(file.len(), catalog::CONTEXT_TOKENS, &computer)
        }
        _ => true,
    }
}

/// Whether a graphics card with memory of its own holds a model of `size` bytes.
fn card_holds(size: u64) -> bool {
    computer::detect()
        .is_some_and(|computer| catalog::fits_on_card(size, catalog::CONTEXT_TOKENS, &computer))
}

/// End a server that nothing uses yet. Ending a process waits for it.
async fn end(running: Running) -> Result<(), LocalModelError> {
    tokio::task::spawn_blocking(move || running.server.stop())
        .await
        .map_err(|e| LocalModelError::io("The model couldn't be stopped", e))
}

/// How fast the server's model is.
async fn measure(
    server: &Server,
    stop: &CancellationToken,
) -> Result<speed::Measured, LocalModelError> {
    let client = client().map_err(StartError::NoAnswer)?;
    let answer = tokio::select! {
        biased;
        () = stop.cancelled() => return Err(LocalModelError::Cancelled),
        answer = tokio::time::timeout(
            MEASURE_TIMEOUT,
            server_post(&client, server, "completion".to_string(), speed::Speed::request()),
        ) => answer,
    };
    Ok(match answer {
        Ok(Ok(answer)) => {
            speed::Speed::of(&answer).map_or(speed::Measured::Unknown, speed::Measured::Speed)
        }
        Ok(Err(e)) => {
            tracing::warn!(error = %e, "a model's speed could not be measured");
            speed::Measured::Unknown
        }
        Err(_) => speed::Measured::TooSlow,
    })
}

/// Reads fixed texts into a server's model, and keeps and loads what it read.
struct Reader<'a> {
    client: reqwest::Client,
    server: &'a Server,
}

impl<'a> Reader<'a> {
    fn new(server: &'a Server) -> Result<Self, StartError> {
        let client = client().map_err(StartError::NoAnswer)?;
        Ok(Self { client, server })
    }

    async fn post(&self, path: &str, body: Value) -> Result<Value, StartError> {
        server_post(&self.client, self.server, path.to_string(), body).await
    }

    /// The fixed text in the model's own format.
    async fn text(&self, prefix: &Prefix) -> Result<String, StartError> {
        let rendered = self
            .post("apply-template", prefix.template_request())
            .await?;
        prefix
            .cut(&rendered)
            .ok_or_else(|| StartError::NoAnswer("its format changes the text".into()))
    }

    /// Load what the model had read. `false` when there is no file, or a damaged one,
    /// which is deleted.
    async fn restore(&self, folder: &Path, name: &str) -> bool {
        let file = folder.join(name);
        if !file.is_file() {
            return false;
        }
        let restored = self
            .post(
                &format!("{SLOT}?action=restore"),
                json!({ "filename": name }),
            )
            .await;
        if let Err(e) = restored {
            tracing::warn!(error = %e, "a text the model had read could not be loaded");
            prefix::remove(&file);
            return false;
        }
        // Kept longest: used last.
        let touched = std::fs::File::options()
            .write(true)
            .open(&file)
            .and_then(|f| f.set_modified(std::time::SystemTime::now()));
        if let Err(e) = touched {
            tracing::debug!(error = %e, "a text's file could not be marked as used");
        }
        true
    }

    /// Have the model read `text`; how many tokens it is.
    async fn read(&self, text: &str) -> Result<u64, StartError> {
        let read = self
            .post(
                "completion",
                json!({"prompt": text, "n_predict": 0, "cache_prompt": true}),
            )
            .await?;
        read["tokens_evaluated"]
            .as_u64()
            .ok_or_else(|| StartError::NoAnswer("it gave no size of the text".into()))
    }

    /// Write what the model has read, `tokens` and no more, to a file. It has another
    /// name until it is whole and checked.
    async fn keep(&self, folder: &Path, name: &str, tokens: u64) -> Result<(), StartError> {
        let part = prefix::part_name(name);
        let kept = async {
            let saved = self
                .post(&format!("{SLOT}?action=save"), json!({"filename": part}))
                .await?;
            if saved["n_saved"].as_u64() != Some(tokens) {
                return Err(StartError::NoAnswer(format!(
                    "it kept {} tokens instead of {tokens}",
                    saved["n_saved"]
                )));
            }
            std::fs::rename(folder.join(&part), folder.join(name))
                .map_err(|e| StartError::NoAnswer(e.to_string()))
        }
        .await;
        if kept.is_err() {
            prefix::remove(&folder.join(&part));
        }
        kept
    }
}

/// Send `body` to the server and return its answer.
async fn server_post(
    client: &reqwest::Client,
    server: &Server,
    path: String,
    body: Value,
) -> Result<Value, StartError> {
    client
        .post(format!("{}/{path}", server.address()))
        .bearer_auth(server.key.expose())
        .json(&body)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(no_answer)?
        .json()
        .await
        .map_err(no_answer)
}

/// An own model's id: its file name in the characters an id may have, and a digest
/// of its path, so two files of one name stay apart.
fn own_id(stem: &str, path: &Path) -> String {
    let name: String = stem
        .to_ascii_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' {
                c
            } else {
                '-'
            }
        })
        .take(60)
        .collect();
    let digest = hex::encode(Sha256::digest(path.to_string_lossy().as_bytes()));
    format!("own-{}-{}", name.trim_matches('-'), &digest[..8])
}

/// The unpacked archive is not needed any more.
fn remove_download(path: &Path) {
    let mut stamp = path.as_os_str().to_os_string();
    stamp.push(".verified");
    for file in [path.to_path_buf(), stamp.into()] {
        if let Err(e) = std::fs::remove_file(&file) {
            if e.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!(error = %e, "the engine's archive could not be removed");
            }
        }
    }
}

/// A client for the server on this computer: never through a proxy, and as patient
/// as the runtime.
pub fn client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .no_proxy()
        .connect_timeout(HTTP_TIMEOUT)
        .read_timeout(RUNTIME_WAIT)
        .build()
        .map_err(|e| e.to_string())
}

fn no_answer(error: reqwest::Error) -> StartError {
    StartError::NoAnswer(error.without_url().to_string())
}

/// The loaded model's context, after checking that it can call tools.
async fn check_model(client: &reqwest::Client, server: &Server) -> Result<u32, StartError> {
    let props: Value = client
        .get(format!("{}/props", server.address()))
        .bearer_auth(server.key.expose())
        .timeout(HTTP_TIMEOUT)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(no_answer)?
        .json()
        .await
        .map_err(no_answer)?;
    if props["chat_template_caps"]["supports_tools"] == json!(false) {
        return Err(StartError::NoTools);
    }
    props["default_generation_settings"]["n_ctx"]
        .as_u64()
        .and_then(|n| u32::try_from(n).ok())
        .filter(|n| *n > 0)
        .ok_or_else(|| StartError::NoAnswer("it gave no context size".to_string()))
}

/// One word from the model: a graphics driver can load a model and still fail to
/// run it.
async fn check_answer(
    client: &reqwest::Client,
    server: &Server,
    model: &str,
) -> Result<(), StartError> {
    client
        .post(format!("{}/v1/chat/completions", server.address()))
        .bearer_auth(server.key.expose())
        .timeout(PROBE_TIMEOUT)
        .json(&json!({
            "model": model,
            "messages": [{"role": "user", "content": "Hi"}],
            "max_tokens": 1,
        }))
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map(|_| ())
        .map_err(no_answer)
}
