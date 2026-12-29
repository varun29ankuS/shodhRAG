//! Shodh listens: the optional listening model (a download the user asks for) and the takes
//! the main window records.
//!
//! The model is pinned (size and SHA-256) in `shodh_rag::listen`, loaded on first use and
//! dropped again when idle. The page opens the microphone and begins a take
//! ([`start_listening`]), which also loads the model, so that wait falls while the user talks.
//! It sends the sound as it comes ([`feed_listening`]), is told when the user has stopped, and
//! asks for the words ([`finish_listening`]). One take at a time: a new one ends the one before.
//!
//! Only the user speaks to these commands. Sound is held in memory for its take and dropped
//! with it; neither sound nor words are written or logged. Hearing needs no network and works
//! in Local-only mode; the download is refused there.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::json;
use shodh_rag::audit::{AuditEventType, AuditRecord};
use shodh_rag::embeddings::model_store::{
    ArtifactState, HttpByteSource, InstallPhase, InstallProgress, ModelStore,
};
use shodh_rag::lazy_model::LazyModel;
use shodh_rag::listen::ending::EndOfSpeech;
use shodh_rag::listen::parakeet::{listening_threads, Parakeet};
use shodh_rag::listen::{
    fits_in_memory, listening_store, CancellationToken, Heard, ListeningEngine,
    LISTENING_MODEL_DIR, LONGEST_TAKE, LONGEST_TAKE_SECONDS, SAMPLE_RATE,
};
use shodh_rag::local_models::computer::free_memory;
use tauri::ipc::{InvokeBody, Request};
use tauri::{AppHandle, Emitter, Manager, State, Window, WindowEvent};

use crate::audit_commands::AuditState;

/// Progress of a running download (`InstallProgress`, camelCase).
pub const LISTENING_PROGRESS_EVENT: &str = "listening-progress";
/// The model was installed or removed: read [`listening_status`] again.
pub const LISTENING_CHANGED_EVENT: &str = "listening-changed";
/// To the main window: the take was dropped (the window went away, or Shodh is quitting);
/// close the microphone.
pub const LISTENING_STOPPED_EVENT: &str = "listening-stopped";

/// Returned when the model is not installed.
pub const NOT_INSTALLED: &str = "listening_not_installed";
/// Returned when the window is minimised or in the tray: nothing is heard then.
pub const IN_BACKGROUND: &str = "listening_in_background";
/// Returned for a take that is over, or that another took the place of.
pub const TAKE_OVER: &str = "listening_take_over";
/// Returned for sound that does not follow what the take has.
pub const OUT_OF_ORDER: &str = "listening_out_of_order";
/// Returned when a download runs already.
pub const INSTALL_IN_PROGRESS: &str = "install_in_progress";
/// Returned when the user stopped the download.
pub const INSTALL_STOPPED: &str = "install_stopped";
/// Returned when the model does not fit in the memory that is free.
pub const LOW_MEMORY: &str = "Not enough free memory to listen. Close an app and try again.";

/// The headers of [`feed_listening`]: the take, and where in it the sound belongs (samples).
pub const TAKE_HEADER: &str = "listening-take";
pub const AT_HEADER: &str = "listening-at";

const PROGRESS_INTERVAL: Duration = Duration::from_millis(200);
/// The most sound in one [`feed_listening`]: two seconds.
const MOST_AT_ONCE: usize = 2 * SAMPLE_RATE;
const BYTES_PER_SAMPLE: usize = std::mem::size_of::<f32>();
/// A take in which nothing was said for this long is worth ending: 8 seconds.
const NOTHING_SAID: usize = 8 * SAMPLE_RATE;

/// How a take is going.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum TakeState {
    /// Nothing was said yet.
    Waiting,
    /// The user is talking, or pausing briefly.
    Talking,
    /// The user has stopped talking: finish it.
    Ended,
    /// Nothing was said for a while: cancel it.
    Nothing,
    /// The longest take is reached and later sound is not kept: finish it.
    Full,
}

struct Take {
    id: u64,
    cancel: CancellationToken,
    sound: Vec<f32>,
    ending: EndOfSpeech,
    /// Its sound was handed over: it takes no more.
    finishing: bool,
}

impl Take {
    fn state(&self) -> TakeState {
        if self.ending.ended() {
            TakeState::Ended
        } else if self.sound.len() >= LONGEST_TAKE {
            TakeState::Full
        } else if self.ending.spoken() {
            TakeState::Talking
        } else if self.sound.len() >= NOTHING_SAID {
            TakeState::Nothing
        } else {
            TakeState::Waiting
        }
    }
}

/// A whole take, on its way to the engine.
struct Whole {
    sound: Vec<f32>,
    spoken: bool,
    cancel: CancellationToken,
}

/// One take at a time: a new one ends the one before.
#[derive(Default)]
struct Takes {
    last_id: AtomicU64,
    take: Mutex<Option<Take>>,
}

impl Takes {
    fn lock(&self) -> std::sync::MutexGuard<'_, Option<Take>> {
        self.take.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn begin(&self) -> u64 {
        let id = self.last_id.fetch_add(1, Ordering::SeqCst) + 1;
        let before = self.lock().replace(Take {
            id,
            cancel: CancellationToken::new(),
            sound: Vec::new(),
            ending: EndOfSpeech::default(),
            finishing: false,
        });
        if let Some(take) = before {
            take.cancel.cancel();
        }
        id
    }

    /// Adds `sound` to take `id`, whose samples so far must be `at`.
    fn feed(&self, id: u64, at: usize, sound: &[f32]) -> Result<Feeding, String> {
        let mut take = self.lock();
        let take = take
            .as_mut()
            .filter(|t| t.id == id && !t.finishing)
            .ok_or(TAKE_OVER)?;
        if at != take.sound.len() {
            return Err(OUT_OF_ORDER.to_string());
        }
        let fits = sound.len().min(LONGEST_TAKE - take.sound.len());
        take.sound.extend_from_slice(&sound[..fits]);
        take.ending.feed(&sound[..fits]);
        Ok(Feeding {
            state: take.state(),
            samples: take.sound.len(),
        })
    }

    /// Hands over the sound of take `id`. The take stays, so that it can still be cancelled,
    /// until [`Self::over`].
    fn finish(&self, id: u64) -> Result<Whole, String> {
        let mut take = self.lock();
        let take = take
            .as_mut()
            .filter(|t| t.id == id && !t.finishing)
            .ok_or(TAKE_OVER)?;
        take.finishing = true;
        Ok(Whole {
            sound: std::mem::take(&mut take.sound),
            spoken: take.ending.spoken(),
            cancel: take.cancel.clone(),
        })
    }

    /// Ends take `id`, and no other: the page's cancel may arrive after its next start.
    fn over(&self, id: u64) {
        if let Some(take) = self.lock().take_if(|t| t.id == id) {
            take.cancel.cancel();
        }
    }

    fn hears(&self) -> bool {
        self.lock().as_ref().is_some_and(|take| !take.finishing)
    }

    /// Ends the take there is. Whether there was one.
    fn drop_any(&self) -> bool {
        let take = self.lock().take();
        if let Some(take) = &take {
            take.cancel.cancel();
        }
        take.is_some()
    }
}

/// Counts a load that is under way for as long as it lives.
struct Loading(Arc<AtomicUsize>);

impl Loading {
    fn begin(count: &Arc<AtomicUsize>) -> Self {
        count.fetch_add(1, Ordering::SeqCst);
        Self(count.clone())
    }
}

impl Drop for Loading {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

type Engine = LazyModel<Box<dyn ListeningEngine>>;

/// Where the model lives, the loaded engine, the take and the download's guard.
pub struct ListenState {
    model_root: PathBuf,
    pub engine: Arc<Engine>,
    takes: Takes,
    /// Loads under way: the engine's lock is held during one, so nothing asks it then.
    loading: Arc<AtomicUsize>,
    install_lock: tokio::sync::Mutex<()>,
    /// Stops the running download.
    installing: Mutex<Option<CancellationToken>>,
    /// Read while the model loads or hears, written while the files go: they are not deleted
    /// under an engine that reads them.
    in_use: Arc<tokio::sync::RwLock<()>>,
}

impl ListenState {
    pub fn new(model_root: PathBuf) -> Self {
        Self {
            model_root,
            engine: Arc::new(LazyModel::new("listening")),
            takes: Takes::default(),
            loading: Arc::default(),
            install_lock: tokio::sync::Mutex::new(()),
            installing: Mutex::new(None),
            in_use: Arc::default(),
        }
    }

    /// A take is open and still hears: the only time the page may have the microphone.
    pub fn takes_sound(&self) -> bool {
        self.takes.hears()
    }

    fn store(&self) -> ModelStore {
        listening_store(self.model_root.clone())
    }

    /// Makes the model available when its files are present and verified; it loads on first
    /// use. Blocking. `Ok(false)` when it is not installed.
    pub fn load_if_installed(&self) -> Result<bool, String> {
        let status = self.store().status(true).map_err(|e| e.to_string())?;
        let whole = status
            .artifacts
            .iter()
            .all(|a| a.state == ArtifactState::Verified);
        if whole {
            self.make_available();
        }
        Ok(whole)
    }

    fn make_available(&self) {
        let dir = self.model_root.join(LISTENING_MODEL_DIR);
        self.engine.set_loader(move || {
            let parakeet = Parakeet::load(&dir, listening_threads())?;
            Ok(Box::new(parakeet) as Box<dyn ListeningEngine>)
        });
    }

    fn set_installing(&self, stop: Option<CancellationToken>) {
        *self.installing.lock().unwrap_or_else(|e| e.into_inner()) = stop;
    }
}

/// Whether the engine can be used now. Asked before it loads and not by its loader: a load
/// that fails makes the model count as not installed. Blocking.
fn ready(engine: &Engine, free: impl FnOnce() -> Option<u64>) -> Result<(), &'static str> {
    if !engine.available() {
        Err(NOT_INSTALLED)
    } else if engine.is_loaded() || fits_in_memory(free()) {
        Ok(())
    } else {
        Err(LOW_MEMORY)
    }
}

/// What Settings and the microphone show.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ListeningStatus {
    /// The model is on this computer and can listen.
    pub installed: bool,
    pub installing: bool,
    /// Bytes of an interrupted download that are kept.
    pub present_bytes: u64,
    pub total_bytes: u64,
}

async fn read_status(state: &ListenState) -> Result<ListeningStatus, String> {
    let installing = state
        .installing
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_some();
    let store = state.store();
    let total_bytes = store.total_bytes();
    let engine = state.engine.clone();
    // Off the async threads: the engine's lock is held while it loads.
    let (installed, present_bytes) = tokio::task::spawn_blocking(move || {
        if engine.available() {
            return Ok((true, total_bytes));
        }
        let files = store.status(false).map_err(|e| e.to_string())?;
        let present = files.artifacts.iter().map(|a| a.present_bytes).sum::<u64>();
        Ok::<_, String>((false, present))
    })
    .await
    .map_err(|e| format!("Listening status task failed: {e}"))??;
    Ok(ListeningStatus {
        installed,
        installing,
        present_bytes,
        total_bytes,
    })
}

fn changed(app: &AppHandle) {
    if let Err(e) = app.emit(LISTENING_CHANGED_EVENT, ()) {
        tracing::debug!(error = %e, "emitting listening changed failed");
    }
}

/// Stops listening at once: the take and its sound are dropped, and the page closes the
/// microphone.
pub fn stop(app: &AppHandle) {
    let Some(state) = app.try_state::<ListenState>() else {
        return;
    };
    if !state.takes.drop_any() {
        return;
    }
    let main = tauri::EventTarget::Webview {
        label: crate::background::MAIN_WINDOW.to_string(),
    };
    if let Err(e) = app.emit_to(main, LISTENING_STOPPED_EVENT, ()) {
        tracing::debug!(error = %e, "emitting listening stopped failed");
    }
}

/// The main window was minimised: Shodh never listens in the background. (Closing it to the
/// tray goes through [`stop`] in `background.rs`.)
pub fn on_window_event(window: &Window, event: &WindowEvent) {
    if !matches!(event, WindowEvent::Resized(_)) || window.label() != crate::background::MAIN_WINDOW
    {
        return;
    }
    if window.is_minimized().unwrap_or(false) {
        stop(window.app_handle());
    }
}

/// Whether the model is installed, and its download's size.
#[tauri::command]
pub async fn listening_status(state: State<'_, ListenState>) -> Result<ListeningStatus, String> {
    read_status(&state).await
}

/// Downloads (or resumes), verifies and loads the model. Emits [`LISTENING_PROGRESS_EVENT`]
/// while it runs. [`stop_listening_install`] ends it, keeping what arrived.
#[tauri::command]
pub async fn install_listening(
    app: AppHandle,
    state: State<'_, ListenState>,
    audit: State<'_, AuditState>,
) -> Result<ListeningStatus, String> {
    let guard = state
        .install_lock
        .try_lock()
        .map_err(|_| INSTALL_IN_PROGRESS.to_string())?;
    let stop = CancellationToken::new();
    state.set_installing(Some(stop.clone()));
    changed(&app);
    let result = download(&app, &state, &audit, &stop).await;
    state.set_installing(None);
    drop(guard);
    changed(&app);
    result?;
    read_status(&state).await
}

async fn download(
    app: &AppHandle,
    state: &ListenState,
    audit: &AuditState,
    stop: &CancellationToken,
) -> Result<(), String> {
    let data_dir = crate::profile::app_data_dir(app).map_err(|e| e.to_string())?;
    let source = HttpByteSource::new()
        .map_err(|e| e.to_string())?
        .with_gate(crate::app_settings::download_gate(data_dir));
    let emitter = app.clone();
    let last_emit = Mutex::new(None::<(Instant, InstallPhase)>);
    let progress = move |p: &InstallProgress| {
        let mut last = last_emit.lock().unwrap_or_else(|e| e.into_inner());
        let throttled = last.is_some_and(|(at, phase)| {
            phase == p.phase
                && p.phase == InstallPhase::Downloading
                && at.elapsed() < PROGRESS_INTERVAL
        });
        if throttled {
            return;
        }
        *last = Some((Instant::now(), p.phase));
        if let Err(e) = emitter.emit(LISTENING_PROGRESS_EVENT, p) {
            tracing::debug!(error = %e, "emitting listening progress failed");
        }
    };
    let store = state.store();
    let installed = tokio::select! {
        biased;
        () = stop.cancelled() => return Err(INSTALL_STOPPED.to_string()),
        installed = store.install(&source, &progress) => installed,
    };
    let report = match installed {
        Ok(report) => report,
        Err(e) => {
            audit.record(AuditRecord::new(
                AuditEventType::RuntimeInstall,
                json!({"component": "listening", "ok": false, "error": e.to_string()}),
            ));
            tracing::error!(error = %e, "Listening model install failed");
            return Err(e.to_string());
        }
    };
    audit.record(AuditRecord::new(
        AuditEventType::RuntimeInstall,
        json!({
            "component": "listening",
            "ok": true,
            "artifacts": report.artifacts,
            "model_dir": state.model_root.display().to_string(),
        }),
    ));
    // Loaded once here, where it fits: a model that cannot load is found now, not at the
    // first take.
    state.make_available();
    let in_use = state.in_use.clone().read_owned().await;
    let engine = state.engine.clone();
    let loading = Loading::begin(&state.loading);
    let loaded = tokio::task::spawn_blocking(move || {
        let _in_use = in_use;
        let _loading = loading;
        ready(&engine, free_memory) == Err(LOW_MEMORY) || engine.get().is_some()
    })
    .await
    .map_err(|e| format!("Loading the listening model failed: {e}"))?;
    if loaded {
        Ok(())
    } else {
        Err("The listening model was downloaded but could not be loaded.".to_string())
    }
}

/// Stops the running download; what arrived is kept and the next one goes on from there.
#[tauri::command]
pub async fn stop_listening_install(state: State<'_, ListenState>) -> Result<(), String> {
    if let Some(stop) = state
        .installing
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
    {
        stop.cancel();
    }
    Ok(())
}

/// Stops listening, forgets the model and deletes its files, a part of a download included.
#[tauri::command]
pub async fn remove_listening(
    app: AppHandle,
    state: State<'_, ListenState>,
) -> Result<ListeningStatus, String> {
    let guard = state
        .install_lock
        .try_lock()
        .map_err(|_| INSTALL_IN_PROGRESS.to_string())?;
    stop(&app);
    // A load or a take under way ends first; off the async threads, as the engine's lock is
    // held during a load.
    let unused = state.in_use.write().await;
    let engine = state.engine.clone();
    let forgotten = tokio::task::spawn_blocking(move || engine.uninstall()).await;
    let folder = state.model_root.join(LISTENING_MODEL_DIR);
    let removed = match tokio::fs::remove_dir_all(&folder).await {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            Err(format!("The listening model could not be removed: {e}"))
        }
        _ => Ok(()),
    };
    drop(unused);
    drop(guard);
    changed(&app);
    forgotten.map_err(|e| format!("Removing the listening model failed: {e}"))?;
    removed?;
    read_status(&state).await
}

/// A take that has begun.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Listening {
    pub id: u64,
    /// Samples a second it must be fed (mono, 32-bit float, little-endian).
    pub sample_rate: usize,
    pub longest_seconds: usize,
    /// The most bytes in one [`feed_listening`].
    pub most_bytes: usize,
}

/// Whether Shodh stops speaking for a take, as the microphone would hear it. In a conversation
/// that goes on (`goes_on`) it may speak: the page then feeds nothing of what is heard.
fn quiets(goes_on: Option<bool>) -> bool {
    !goes_on.unwrap_or(false)
}

/// Begins a take; the one before ends, and Shodh stops speaking unless a conversation goes on
/// ([`quiets`]). The model loads meanwhile. Refused with [`NOT_INSTALLED`], [`LOW_MEMORY`] or
/// [`IN_BACKGROUND`].
#[tauri::command]
pub async fn start_listening(
    app: AppHandle,
    state: State<'_, ListenState>,
    goes_on: Option<bool>,
) -> Result<Listening, String> {
    if crate::voice_commands::in_background(&app) {
        return Err(IN_BACKGROUND.to_string());
    }
    let in_use = state.in_use.clone().read_owned().await;
    // A load under way was found to fit, and asking now would wait for its end.
    if state.loading.load(Ordering::SeqCst) == 0 {
        let engine = state.engine.clone();
        tokio::task::spawn_blocking(move || ready(&engine, free_memory))
            .await
            .map_err(|e| format!("Listening could not start: {e}"))??;
    }
    if quiets(goes_on) {
        crate::voice_commands::hush(&app);
    }
    let id = state.takes.begin();
    let engine = state.engine.clone();
    let loading = Loading::begin(&state.loading);
    tokio::task::spawn_blocking(move || {
        let _in_use = in_use;
        let _loading = loading;
        // Whether it loaded is asked when the take is finished.
        engine.get();
    });
    Ok(Listening {
        id,
        sample_rate: SAMPLE_RATE,
        longest_seconds: LONGEST_TAKE_SECONDS,
        most_bytes: MOST_AT_ONCE * BYTES_PER_SAMPLE,
    })
}

/// How a take is going after a [`feed_listening`].
#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Feeding {
    pub state: TakeState,
    /// Samples the take has: where the next sound belongs.
    pub samples: usize,
}

/// The next sound of a take: the body is its samples as raw bytes (an `Uint8Array`), the
/// headers [`TAKE_HEADER`] and [`AT_HEADER`] say which take and where in it. One at a time:
/// the next is sent after this one's answer. Refused with [`TAKE_OVER`] or [`OUT_OF_ORDER`].
#[tauri::command]
pub async fn feed_listening(
    state: State<'_, ListenState>,
    request: Request<'_>,
) -> Result<Feeding, String> {
    let header = |name: &str| {
        request
            .headers()
            .get(name)
            .and_then(|value| value.to_str().ok()?.parse::<u64>().ok())
            .ok_or_else(|| format!("The header {name} is missing."))
    };
    let (id, at) = (header(TAKE_HEADER)?, header(AT_HEADER)?);
    let at = usize::try_from(at).map_err(|_| OUT_OF_ORDER.to_string())?;
    state.takes.feed(id, at, &samples(request.body())?)
}

/// The samples in a request's body. Where the webview cannot send raw bytes, Tauri sends them
/// as a list of numbers.
fn samples(body: &InvokeBody) -> Result<Vec<f32>, String> {
    let refused = || "This is not sound, or too much at once.".to_string();
    let sized = |bytes: usize| {
        bytes > 0
            && bytes <= MOST_AT_ONCE * BYTES_PER_SAMPLE
            && bytes.is_multiple_of(BYTES_PER_SAMPLE)
    };
    let listed: Vec<u8>;
    let bytes = match body {
        InvokeBody::Raw(bytes) if sized(bytes.len()) => bytes,
        InvokeBody::Json(serde_json::Value::Array(numbers)) if sized(numbers.len()) => {
            listed = numbers
                .iter()
                .map(|n| n.as_u64().and_then(|n| u8::try_from(n).ok()))
                .collect::<Option<_>>()
                .ok_or_else(refused)?;
            &listed
        }
        _ => return Err(refused()),
    };
    bytes
        .chunks_exact(BYTES_PER_SAMPLE)
        .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        .map(|sample| sample.is_finite().then(|| sample.clamp(-1.0, 1.0)))
        .collect::<Option<_>>()
        .ok_or_else(refused)
}

/// What came of a take.
#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase", tag = "outcome")]
pub enum Outcome {
    /// Never empty.
    Words { words: String },
    /// Nothing was said, or no words were in it.
    Nothing,
    /// It was cancelled, or another take began.
    Cancelled,
}

/// The words of a whole take. Blocking.
fn hear(engine: &Engine, whole: &Whole) -> Result<Outcome, String> {
    if whole.cancel.is_cancelled() {
        return Ok(Outcome::Cancelled);
    }
    if !whole.spoken {
        return Ok(Outcome::Nothing);
    }
    ready(engine, free_memory)?;
    // Gone only when it could not be loaded.
    let loaded = engine.get().ok_or(NOT_INSTALLED)?;
    match loaded.hear(&whole.sound, &whole.cancel) {
        Ok(Heard::Words(words)) if words.is_empty() => Ok(Outcome::Nothing),
        Ok(Heard::Words(words)) => Ok(Outcome::Words { words }),
        Ok(Heard::Stopped) => Ok(Outcome::Cancelled),
        Err(e) => {
            tracing::warn!(error = %e, "listening failed");
            Err(e.to_string())
        }
    }
}

/// The words of take `id`, whose sound is all there. [`cancel_listening`] still ends it.
/// Refused with [`TAKE_OVER`].
#[tauri::command]
pub async fn finish_listening(state: State<'_, ListenState>, id: u64) -> Result<Outcome, String> {
    let whole = state.takes.finish(id)?;
    let cancel = whole.cancel.clone();
    let in_use = state.in_use.clone().read_owned().await;
    let engine = state.engine.clone();
    let hearing = tokio::task::spawn_blocking(move || {
        let _in_use = in_use;
        hear(&engine, &whole)
    });
    let outcome = tokio::select! {
        biased;
        // At once for the page; the engine stops after the step it is in.
        () = cancel.cancelled() => Ok(Outcome::Cancelled),
        heard = hearing => heard.unwrap_or_else(|e| Err(format!("Listening failed: {e}"))),
    };
    state.takes.over(id);
    outcome
}

/// Drops take `id` and its sound, if it is still the one there is.
#[tauri::command]
pub async fn cancel_listening(state: State<'_, ListenState>, id: u64) -> Result<(), String> {
    state.takes.over(id);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use shodh_rag::listen::{ListenError, FREE_MEMORY_NEEDED};

    /// Says how many samples it was given, or fails on a take of one second.
    struct Counts;

    impl ListeningEngine for Counts {
        fn hear(&self, sound: &[f32], cancel: &CancellationToken) -> Result<Heard, ListenError> {
            if cancel.is_cancelled() {
                return Ok(Heard::Stopped);
            }
            match sound.len() {
                SAMPLE_RATE => Err(ListenError::Hear("computing failed".into())),
                0 => Ok(Heard::Words(String::new())),
                samples => Ok(Heard::Words(samples.to_string())),
            }
        }
    }

    fn engine() -> Engine {
        let engine = LazyModel::new("test listening");
        engine.set_loader(|| Ok(Box::new(Counts) as Box<dyn ListeningEngine>));
        engine
    }

    /// `seconds` of a voice that swells and fades, as syllables do.
    fn talk(seconds: f32) -> Vec<f32> {
        (0..(seconds * SAMPLE_RATE as f32) as usize)
            .map(|n| {
                let t = n as f32 / SAMPLE_RATE as f32;
                let swell = (std::f32::consts::PI * 5.0 * t).sin().powi(2);
                0.3 * swell * (std::f32::consts::TAU * 140.0 * t).sin()
            })
            .collect()
    }

    /// Feeds `sound` in tenths of a second; the last answer.
    fn feed_all(takes: &Takes, id: u64, sound: &[f32]) -> Feeding {
        let mut at = takes.lock().as_ref().unwrap().sound.len();
        let mut last = None;
        for piece in sound.chunks(SAMPLE_RATE / 10) {
            let fed = takes.feed(id, at, piece).unwrap();
            at = fed.samples;
            last = Some(fed);
        }
        last.unwrap()
    }

    #[test]
    fn a_take_makes_shodh_quiet_unless_a_conversation_goes_on() {
        assert!(quiets(None));
        assert!(quiets(Some(false)));
        assert!(!quiets(Some(true)));
    }

    #[test]
    fn a_take_is_followed_and_its_words_come_back_once() {
        let takes = Takes::default();
        let id = takes.begin();
        assert_eq!(
            takes.feed(id, 0, &[0.0; 100]).unwrap().state,
            TakeState::Waiting
        );
        assert_eq!(feed_all(&takes, id, &talk(2.0)).state, TakeState::Talking);
        let fed = feed_all(&takes, id, &vec![0.0; 3 * SAMPLE_RATE / 2]);
        assert_eq!(fed.state, TakeState::Ended);

        let whole = takes.finish(id).unwrap();
        let words = fed.samples.to_string();
        assert_eq!(hear(&engine(), &whole), Ok(Outcome::Words { words }));
        assert_eq!(takes.finish(id).err().as_deref(), Some(TAKE_OVER), "twice");
        assert_eq!(
            takes.feed(id, 0, &[0.0]),
            Err(TAKE_OVER.into()),
            "late sound"
        );
    }

    #[test]
    fn it_hears_from_a_takes_start_to_its_end() {
        let takes = Takes::default();
        assert!(!takes.hears());
        let id = takes.begin();
        assert!(takes.hears());
        takes.finish(id).unwrap();
        assert!(!takes.hears(), "its sound was handed over");
        takes.begin();
        assert!(takes.drop_any());
        assert!(!takes.hears());
    }

    #[test]
    fn a_new_take_ends_the_one_before_and_refuses_its_sound() {
        let takes = Takes::default();
        let first = takes.begin();
        takes.feed(first, 0, &talk(1.0)).unwrap();
        let whole = takes.finish(first).unwrap();
        let second = takes.begin();
        assert_eq!(hear(&engine(), &whole), Ok(Outcome::Cancelled));
        assert_eq!(takes.feed(first, 0, &[0.1]), Err(TAKE_OVER.into()));
        // The late end of the first leaves the second alone.
        takes.over(first);
        assert_eq!(takes.feed(second, 0, &[0.1]).unwrap().samples, 1);
        assert!(takes.drop_any() && !takes.drop_any());
        assert_eq!(takes.feed(second, 1, &[0.1]), Err(TAKE_OVER.into()));
    }

    #[test]
    fn a_take_can_be_cancelled_while_it_is_heard() {
        let takes = Takes::default();
        let id = takes.begin();
        takes.feed(id, 0, &talk(1.5)).unwrap();
        let whole = takes.finish(id).unwrap();
        takes.over(id);
        assert!(whole.cancel.is_cancelled());
        assert!(takes.lock().is_none());
    }

    #[test]
    fn sound_out_of_order_is_refused_and_changes_nothing() {
        let takes = Takes::default();
        let id = takes.begin();
        takes.feed(id, 0, &[0.1; 10]).unwrap();
        for at in [0, 9, 11, usize::MAX] {
            assert_eq!(takes.feed(id, at, &[0.1]), Err(OUT_OF_ORDER.into()));
        }
        assert_eq!(takes.feed(id, 10, &[0.1]).unwrap().samples, 11);
    }

    #[test]
    fn the_longest_take_is_kept_and_no_more() {
        let takes = Takes::default();
        let id = takes.begin();
        let fed = feed_all(&takes, id, &talk(LONGEST_TAKE_SECONDS as f32 + 0.5));
        assert_eq!((fed.state, fed.samples), (TakeState::Full, LONGEST_TAKE));
        assert_eq!(takes.finish(id).unwrap().sound.len(), LONGEST_TAKE);
    }

    #[test]
    fn silence_says_so_and_never_reaches_the_engine() {
        let takes = Takes::default();
        let id = takes.begin();
        let fed = feed_all(&takes, id, &vec![0.0; NOTHING_SAID]);
        assert_eq!(fed.state, TakeState::Nothing);
        let missing = LazyModel::new("not installed");
        assert_eq!(
            hear(&missing, &takes.finish(id).unwrap()),
            Ok(Outcome::Nothing)
        );
    }

    #[test]
    fn a_failure_and_a_missing_model_are_told() {
        let whole = |sound: Vec<f32>| Whole {
            sound,
            spoken: true,
            cancel: CancellationToken::new(),
        };
        let failed = hear(&engine(), &whole(vec![0.1; SAMPLE_RATE])).unwrap_err();
        assert!(failed.contains("computing failed"), "{failed}");
        assert_eq!(hear(&engine(), &whole(Vec::new())), Ok(Outcome::Nothing));
        let missing = LazyModel::new("not installed");
        assert_eq!(hear(&missing, &whole(vec![0.1])), Err(NOT_INSTALLED.into()));
    }

    #[test]
    fn it_loads_only_when_there_is_room_and_stays_installed_when_there_is_not() {
        let engine = engine();
        assert_eq!(
            ready(&engine, || Some(FREE_MEMORY_NEEDED - 1)),
            Err(LOW_MEMORY)
        );
        assert!(engine.available() && !engine.is_loaded());
        assert_eq!(ready(&engine, || Some(FREE_MEMORY_NEEDED)), Ok(()));
        engine.get().unwrap();
        assert_eq!(ready(&engine, || Some(0)), Ok(()), "it is loaded already");
        engine.uninstall();
        assert_eq!(ready(&engine, || Some(u64::MAX)), Err(NOT_INSTALLED));
    }

    #[test]
    fn sound_comes_as_bytes_or_as_a_list_of_them() {
        let sound = [0.5_f32, -0.25, 3.0];
        let bytes: Vec<u8> = sound.iter().flat_map(|s| s.to_le_bytes()).collect();
        let kept = vec![0.5, -0.25, 1.0];
        assert_eq!(samples(&InvokeBody::Json(json!(bytes))), Ok(kept.clone()));
        assert_eq!(samples(&InvokeBody::Raw(bytes)), Ok(kept));
    }

    #[test]
    fn what_is_not_sound_or_too_much_is_refused() {
        let most = MOST_AT_ONCE * BYTES_PER_SAMPLE;
        assert!(samples(&InvokeBody::Raw(vec![0; most])).is_ok());
        for body in [
            InvokeBody::Raw(Vec::new()),
            InvokeBody::Raw(vec![0; 6]),
            InvokeBody::Raw(vec![0; most + BYTES_PER_SAMPLE]),
            InvokeBody::Raw(f32::NAN.to_le_bytes().to_vec()),
            InvokeBody::Json(json!([0, 0, 0, 256])),
            InvokeBody::Json(json!({"sound": [0, 0, 0, 0]})),
        ] {
            assert!(samples(&body).is_err());
        }
    }

    #[test]
    fn what_the_page_reads() {
        let fed = Feeding {
            state: TakeState::Talking,
            samples: 1600,
        };
        assert_eq!(
            serde_json::to_value(fed).unwrap(),
            json!({"state": "talking", "samples": 1600})
        );
        let words = Outcome::Words {
            words: "the rent".into(),
        };
        assert_eq!(
            serde_json::to_value(words).unwrap(),
            json!({"outcome": "words", "words": "the rent"})
        );
        assert_eq!(
            serde_json::to_value(Outcome::Nothing).unwrap(),
            json!({"outcome": "nothing"})
        );
    }

    #[test]
    fn it_is_not_installed_in_an_empty_folder() {
        let dir = tempfile::tempdir().unwrap();
        let state = ListenState::new(dir.path().to_path_buf());
        assert_eq!(state.load_if_installed(), Ok(false));
        assert!(!state.engine.available());
    }
}
