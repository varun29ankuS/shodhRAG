//! Shodh speaks: the optional voice (Settings → General → Voice) and what the page asks it
//! to say.
//!
//! The voice is pinned (size and SHA-256) in `shodh_rag::voice`, downloaded only when the
//! user asks, loaded on first use and dropped again when idle. The page cuts an answer into
//! sentences (`features/voice/spokenText.ts`), sends one at a time ([`start_speech`]) and
//! fetches its sound piece by piece while it is made ([`next_speech`]), so the page sets the
//! pace and every piece passes the command permissions. One sentence is spoken at a time.
//!
//! Only the user speaks to these commands: a voice approves nothing, and the text it is given
//! is never logged.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::json;
use shodh_rag::audit::{AuditEventType, AuditRecord};
use shodh_rag::embeddings::model_store::{
    ArtifactState, HttpByteSource, InstallPhase, InstallProgress, ModelStore,
};
use shodh_rag::lazy_model::LazyModel;
use shodh_rag::voice::phonon::{Phonon, Weights};
use shodh_rag::voice::{
    voice_store, voice_threads, CancellationToken, SpeechEngine, Voice, MAX_SPEECH_CHARS,
    SAMPLE_RATE, VOICE_MODEL_DIR,
};
use tauri::{AppHandle, Emitter, Manager, State, Window, WindowEvent};
use tokio::sync::mpsc;

use crate::audit_commands::AuditState;

/// Progress of a running download (`InstallProgress`, camelCase).
pub const VOICE_PROGRESS_EVENT: &str = "voice-progress";
/// The voice was installed or removed, or its settings changed: read [`voice_status`] again.
pub const VOICE_CHANGED_EVENT: &str = "voice-changed";
/// To the main window: stop the sound now (the window went away, or Shodh is quitting).
pub const VOICE_QUIET_EVENT: &str = "voice-quiet";

/// Returned when the voice is not installed.
pub const NOT_INSTALLED: &str = "voice_not_installed";
/// Returned when the window is minimised or in the tray: nothing is spoken then.
pub const IN_BACKGROUND: &str = "voice_in_background";
/// Returned when a download runs already.
pub const INSTALL_IN_PROGRESS: &str = "install_in_progress";
/// Returned when the user stopped the download.
pub const INSTALL_STOPPED: &str = "install_stopped";

const PROGRESS_INTERVAL: Duration = Duration::from_millis(200);
/// Pieces of sound (80 ms each) made ahead of the page before the engine waits.
const PIECES_AHEAD: usize = 16;
/// The most sound sent in one answer: a second.
const SAMPLES_PER_ANSWER: usize = SAMPLE_RATE as usize;

/// Speaking (Settings → General → Voice). User-only: the assistant neither turns its own
/// voice on nor chooses it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct VoicePrefs {
    /// New answers in the open chat are spoken as they are written. Off by default.
    pub speak_answers: bool,
    /// A voice this version does not know (one a newer version saved) reads as the default,
    /// never as a damaged settings file.
    #[serde(deserialize_with = "known_voice")]
    pub voice: Voice,
}

fn known_voice<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Voice, D::Error> {
    let stored = serde_json::Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(stored).unwrap_or_default())
}

type Sound = Result<Vec<f32>, String>;

/// The sentence being spoken.
struct Turn {
    id: u64,
    cancel: CancellationToken,
    sounds: Arc<tokio::sync::Mutex<mpsc::Receiver<Sound>>>,
}

/// One sentence at a time: a new one ends the one before.
#[derive(Default)]
struct Speaking {
    last_id: AtomicU64,
    turn: Mutex<Option<Turn>>,
}

impl Speaking {
    fn replace(&self, next: Option<Turn>) {
        let before = std::mem::replace(
            &mut *self.turn.lock().unwrap_or_else(|e| e.into_inner()),
            next,
        );
        if let Some(turn) = before {
            turn.cancel.cancel();
        }
    }

    fn begin(&self) -> (u64, CancellationToken, mpsc::Sender<Sound>) {
        let id = self.last_id.fetch_add(1, Ordering::SeqCst) + 1;
        let cancel = CancellationToken::new();
        let (tx, rx) = mpsc::channel(PIECES_AHEAD);
        self.replace(Some(Turn {
            id,
            cancel: cancel.clone(),
            sounds: Arc::new(tokio::sync::Mutex::new(rx)),
        }));
        (id, cancel, tx)
    }

    fn quiet(&self) {
        self.replace(None);
    }

    /// Ends sentence `id`, and no other: the page's stop may arrive after its next start.
    fn stop(&self, id: u64) {
        let mut turn = self.turn.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(turn) = turn.take_if(|t| t.id == id) {
            turn.cancel.cancel();
        }
    }

    /// The next sound of sentence `id`: waits for it, and takes what else is ready, up to a
    /// second. Empty once the sentence is over, or when another took its place.
    async fn next(&self, id: u64) -> Sound {
        let (cancel, sounds) = {
            let turn = self.turn.lock().unwrap_or_else(|e| e.into_inner());
            match turn.as_ref().filter(|t| t.id == id) {
                Some(turn) => (turn.cancel.clone(), turn.sounds.clone()),
                None => return Ok(Vec::new()),
            }
        };
        tokio::select! {
            biased;
            () = cancel.cancelled() => Ok(Vec::new()),
            sound = gather(&sounds) => sound,
        }
    }
}

/// Waits for a sound, then takes what else is ready, up to a second. Empty at the end.
async fn gather(sounds: &tokio::sync::Mutex<mpsc::Receiver<Sound>>) -> Sound {
    let mut sounds = sounds.lock().await;
    let Some(first) = sounds.recv().await else {
        return Ok(Vec::new());
    };
    let mut samples = first?;
    while samples.len() < SAMPLES_PER_ANSWER {
        match sounds.try_recv() {
            Ok(more) => samples.extend(more?),
            Err(_) => break,
        }
    }
    Ok(samples)
}

/// Speaks `text` into `sounds`. Blocking. What goes wrong is told once, as the last sound.
fn speak_into(
    engine: &LazyModel<Box<dyn SpeechEngine>>,
    text: &str,
    voice: Voice,
    cancel: &CancellationToken,
    sounds: &mpsc::Sender<Sound>,
) {
    if cancel.is_cancelled() {
        return;
    }
    let Some(loaded) = engine.get() else {
        // Gone only when the user stopped listening.
        let _ = sounds.blocking_send(Err(NOT_INSTALLED.to_string()));
        return;
    };
    let spoken = loaded.speak(text, voice, cancel, &mut |sound| {
        sounds.blocking_send(Ok(sound)).is_ok()
    });
    if let Err(e) = spoken {
        tracing::warn!(error = %e, "speaking failed");
        let _ = sounds.blocking_send(Err(e.to_string()));
    }
}

/// Where the voice lives, the loaded engine, what is spoken and the download's guard.
pub struct VoiceState {
    model_root: PathBuf,
    pub engine: Arc<LazyModel<Box<dyn SpeechEngine>>>,
    speaking: Speaking,
    install_lock: tokio::sync::Mutex<()>,
    /// Stops the running download.
    installing: Mutex<Option<CancellationToken>>,
    /// Read while a sentence is made, written while the files go: they are not deleted under
    /// an engine that reads them.
    in_use: Arc<tokio::sync::RwLock<()>>,
}

impl VoiceState {
    pub fn new(model_root: PathBuf) -> Self {
        Self {
            model_root,
            engine: Arc::new(LazyModel::new("voice")),
            speaking: Speaking::default(),
            install_lock: tokio::sync::Mutex::new(()),
            installing: Mutex::new(None),
            in_use: Arc::default(),
        }
    }

    fn store(&self) -> ModelStore {
        voice_store(self.model_root.clone())
    }

    /// Makes the voice available when its files are present and verified; it loads on first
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
        let dir = self.model_root.join(VOICE_MODEL_DIR);
        self.engine.set_loader(move || {
            let phonon = Phonon::load(&dir, voice_threads(), Weights::for_this_build())?;
            Ok(Box::new(phonon) as Box<dyn SpeechEngine>)
        });
    }

    fn set_installing(&self, stop: Option<CancellationToken>) {
        *self.installing.lock().unwrap_or_else(|e| e.into_inner()) = stop;
    }
}

/// What Settings and the speaker button show.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceStatus {
    /// The voice is on this computer and can speak.
    pub installed: bool,
    pub installing: bool,
    /// Bytes of an interrupted download that are kept.
    pub present_bytes: u64,
    pub total_bytes: u64,
    #[serde(flatten)]
    pub prefs: VoicePrefs,
}

fn settings_store(app: &AppHandle) -> Result<crate::app_settings::SettingsStore, String> {
    crate::profile::app_data_dir(app)
        .map(|dir| crate::app_settings::SettingsStore::in_dir(&dir))
        .map_err(|e| format!("Failed to get app data directory: {e}"))
}

async fn read_status(app: &AppHandle, state: &VoiceState) -> Result<VoiceStatus, String> {
    let prefs = settings_store(app)?
        .load()
        .map_err(|e| e.to_string())?
        .voice;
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
    .map_err(|e| format!("Voice status task failed: {e}"))??;
    Ok(VoiceStatus {
        installed,
        installing,
        present_bytes,
        total_bytes,
        prefs,
    })
}

fn changed(app: &AppHandle) {
    if let Err(e) = app.emit(VOICE_CHANGED_EVENT, ()) {
        tracing::debug!(error = %e, "emitting voice changed failed");
    }
}

/// Goes quiet at once: the engine after its current step, and the page's sound.
pub fn hush(app: &AppHandle) {
    let Some(state) = app.try_state::<VoiceState>() else {
        return;
    };
    state.speaking.quiet();
    let main = tauri::EventTarget::Webview {
        label: crate::background::MAIN_WINDOW.to_string(),
    };
    if let Err(e) = app.emit_to(main, VOICE_QUIET_EVENT, ()) {
        tracing::debug!(error = %e, "emitting voice quiet failed");
    }
}

/// The main window was minimised: Shodh never speaks in the background. (Closing it to the
/// tray goes through [`hush`] in `background.rs`.)
pub fn on_window_event(window: &Window, event: &WindowEvent) {
    if !matches!(event, WindowEvent::Resized(_)) || window.label() != crate::background::MAIN_WINDOW
    {
        return;
    }
    if window.is_minimized().unwrap_or(false) {
        hush(window.app_handle());
    }
}

/// Whether the user can see the main window. A window that cannot be asked counts as seen:
/// the page follows its own visibility too.
pub fn in_background(app: &AppHandle) -> bool {
    crate::background::main_window(app)
        .is_none_or(|w| w.is_minimized().unwrap_or(false) || !w.is_visible().unwrap_or(true))
}

/// Whether the voice is installed, its download's size, and the user's choices.
#[tauri::command]
pub async fn voice_status(
    app: AppHandle,
    state: State<'_, VoiceState>,
) -> Result<VoiceStatus, String> {
    read_status(&app, &state).await
}

/// Downloads (or resumes), verifies and loads the voice. Emits [`VOICE_PROGRESS_EVENT`]
/// while it runs. [`stop_voice_install`] ends it, keeping what arrived.
#[tauri::command]
pub async fn install_voice(
    app: AppHandle,
    state: State<'_, VoiceState>,
    audit: State<'_, AuditState>,
) -> Result<VoiceStatus, String> {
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
    read_status(&app, &state).await
}

async fn download(
    app: &AppHandle,
    state: &VoiceState,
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
        if let Err(e) = emitter.emit(VOICE_PROGRESS_EVENT, p) {
            tracing::debug!(error = %e, "emitting voice progress failed");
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
                json!({"component": "voice", "ok": false, "error": e.to_string()}),
            ));
            tracing::error!(error = %e, "Voice install failed");
            return Err(e.to_string());
        }
    };
    audit.record(AuditRecord::new(
        AuditEventType::RuntimeInstall,
        json!({
            "component": "voice",
            "ok": true,
            "artifacts": report.artifacts,
            "model_dir": state.model_root.display().to_string(),
        }),
    ));
    // Loaded once here: a voice that cannot load is found now, not at the first answer.
    state.make_available();
    let engine = state.engine.clone();
    let loaded = tokio::task::spawn_blocking(move || engine.get().is_some())
        .await
        .map_err(|e| format!("Loading the voice failed: {e}"))?;
    if loaded {
        Ok(())
    } else {
        Err("The voice was downloaded but could not be loaded.".to_string())
    }
}

/// Stops the running download; what arrived is kept and the next one goes on from there.
#[tauri::command]
pub async fn stop_voice_install(state: State<'_, VoiceState>) -> Result<(), String> {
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

/// Goes quiet, forgets the voice and deletes its files, a part of a download included.
#[tauri::command]
pub async fn remove_voice(
    app: AppHandle,
    state: State<'_, VoiceState>,
) -> Result<VoiceStatus, String> {
    let guard = state
        .install_lock
        .try_lock()
        .map_err(|_| INSTALL_IN_PROGRESS.to_string())?;
    hush(&app);
    state.engine.uninstall();
    // A sentence being made ends first.
    let unused = state.in_use.write().await;
    let folder = state.model_root.join(VOICE_MODEL_DIR);
    let removed = match tokio::fs::remove_dir_all(&folder).await {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            Err(format!("The voice could not be removed: {e}"))
        }
        _ => Ok(()),
    };
    drop(unused);
    drop(guard);
    changed(&app);
    removed?;
    read_status(&app, &state).await
}

/// Saves whether new answers are spoken, and by whom. User-only.
#[tauri::command]
pub async fn set_voice_preferences(
    app: AppHandle,
    state: State<'_, VoiceState>,
    speak_answers: bool,
    voice: Voice,
) -> Result<VoiceStatus, String> {
    let (settings, ()) = settings_store(&app)?
        .update(|s| {
            s.voice = VoicePrefs {
                speak_answers,
                voice,
            };
            Ok(())
        })
        .map_err(|e| e.to_string())?;
    crate::app_settings::broadcast(&app, &settings);
    changed(&app);
    read_status(&app, &state).await
}

/// A sentence that is being spoken.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Speech {
    pub id: u64,
    /// Samples a second of its sound (mono, 32-bit float, little-endian).
    pub sample_rate: u32,
}

/// Begins to speak `text`; the sentence before it ends. Its sound, or why there is none
/// ([`NOT_INSTALLED`] too), comes from [`next_speech`]. Refused with [`IN_BACKGROUND`].
#[tauri::command]
pub async fn start_speech(
    app: AppHandle,
    state: State<'_, VoiceState>,
    text: String,
    voice: Voice,
) -> Result<Speech, String> {
    if text.trim().is_empty() || text.chars().count() > MAX_SPEECH_CHARS {
        return Err("There is nothing to say, or too much at once.".to_string());
    }
    if in_background(&app) {
        return Err(IN_BACKGROUND.to_string());
    }
    let (id, cancel, sounds) = state.speaking.begin();
    let in_use = state.in_use.clone().read_owned().await;
    let engine = state.engine.clone();
    tokio::task::spawn_blocking(move || {
        let _in_use = in_use;
        speak_into(&engine, &text, voice, &cancel, &sounds);
    });
    Ok(Speech {
        id,
        sample_rate: SAMPLE_RATE,
    })
}

/// The next sound of sentence `id`, as raw samples; empty when it is over.
#[tauri::command]
pub async fn next_speech(
    state: State<'_, VoiceState>,
    id: u64,
) -> Result<tauri::ipc::Response, String> {
    let samples = state.speaking.next(id).await?;
    let bytes: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
    Ok(tauri::ipc::Response::new(bytes))
}

/// Ends sentence `id`, if it is still the one being spoken.
#[tauri::command]
pub async fn stop_speech(state: State<'_, VoiceState>, id: u64) -> Result<(), String> {
    state.speaking.stop(id);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use shodh_rag::voice::{Spoken, VoiceError};

    /// Makes one piece of sound a character, or fails on "bad".
    struct Letters;

    impl SpeechEngine for Letters {
        fn speak(
            &self,
            text: &str,
            _voice: Voice,
            cancel: &CancellationToken,
            hear: &mut dyn FnMut(Vec<f32>) -> bool,
        ) -> Result<Spoken, VoiceError> {
            if text == "bad" {
                return Err(VoiceError::Speak("computing failed"));
            }
            for _ in text.chars() {
                if cancel.is_cancelled() || !hear(vec![0.5; 4]) {
                    return Ok(Spoken::Stopped);
                }
            }
            Ok(Spoken::All)
        }
    }

    fn engine() -> Arc<LazyModel<Box<dyn SpeechEngine>>> {
        let engine = LazyModel::new("test voice");
        engine.set_loader(|| Ok(Box::new(Letters) as Box<dyn SpeechEngine>));
        Arc::new(engine)
    }

    fn say(speaking: &Speaking, text: &'static str) -> (u64, tokio::task::JoinHandle<()>) {
        let (id, cancel, sounds) = speaking.begin();
        let engine = engine();
        let task = tokio::task::spawn_blocking(move || {
            speak_into(&engine, text, Voice::Priya, &cancel, &sounds);
        });
        (id, task)
    }

    async fn all_of(speaking: &Speaking, id: u64) -> usize {
        let mut samples = 0;
        loop {
            let sound = speaking.next(id).await.unwrap();
            if sound.is_empty() {
                return samples;
            }
            samples += sound.len();
        }
    }

    #[tokio::test]
    async fn a_sentence_arrives_whole_and_then_ends() {
        let speaking = Speaking::default();
        let text = "far more pieces than are made ahead of the page";
        let (id, task) = say(&speaking, text);
        assert_eq!(all_of(&speaking, id).await, text.len() * 4);
        task.await.unwrap();
        assert!(speaking.next(id).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_new_sentence_ends_the_one_before_and_quiet_ends_both() {
        let speaking = Speaking::default();
        let long = "a sentence with many pieces that nobody fetches, so the engine waits";
        let (first, first_task) = say(&speaking, long);
        let (second, second_task) = say(&speaking, long);
        first_task.await.unwrap();
        assert!(speaking.next(first).await.unwrap().is_empty());
        assert!(!speaking.next(second).await.unwrap().is_empty());
        speaking.quiet();
        second_task.await.unwrap();
        assert!(speaking.next(second).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_late_stop_leaves_the_next_sentence_alone() {
        let speaking = Speaking::default();
        let (first, _, _first_sounds) = speaking.begin();
        let (second, cancel, _sounds) = speaking.begin();
        speaking.stop(first);
        assert!(!cancel.is_cancelled());
        speaking.stop(second);
        assert!(cancel.is_cancelled());
    }

    #[tokio::test]
    async fn quiet_ends_a_page_that_waits_for_sound() {
        let speaking = Arc::new(Speaking::default());
        // Nothing is ever made for this one.
        let (id, _cancel, _sounds) = speaking.begin();
        let waiting = tokio::spawn({
            let speaking = speaking.clone();
            async move { speaking.next(id).await }
        });
        tokio::task::yield_now().await;
        speaking.quiet();
        assert!(waiting.await.unwrap().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_failure_reaches_the_page_without_the_text() {
        let speaking = Speaking::default();
        let (id, task) = say(&speaking, "bad");
        let error = speaking.next(id).await.unwrap_err();
        assert!(error.contains("computing failed") && !error.contains("bad"));
        task.await.unwrap();
    }

    #[test]
    fn the_voice_is_not_installed_in_an_empty_folder() {
        let dir = tempfile::tempdir().unwrap();
        let state = VoiceState::new(dir.path().to_path_buf());
        assert_eq!(state.load_if_installed(), Ok(false));
        assert!(!state.engine.available());
    }

    #[test]
    fn speaking_is_off_at_first_and_an_unknown_voice_is_the_default() {
        assert_eq!(
            VoicePrefs::default(),
            VoicePrefs {
                speak_answers: false,
                voice: Voice::Priya
            }
        );
        let read: VoicePrefs =
            serde_json::from_str(r#"{"speakAnswers": true, "voice": "someoneNew"}"#).unwrap();
        assert!(read.speak_answers);
        assert_eq!(read.voice, Voice::Priya);
        assert_eq!(
            serde_json::to_value(VoicePrefs {
                speak_answers: true,
                voice: Voice::Aditya
            })
            .unwrap(),
            json!({"speakAnswers": true, "voice": "aditya"})
        );
    }
}
