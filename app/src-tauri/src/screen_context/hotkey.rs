//! The screen context shortcut.
//!
//! The global-shortcut plugin is added to the app only when the user has the
//! feature on, and only after the main window's first load
//! (`startup::startup_ready`) or from Settings: nothing of it runs on the
//! launch path, and a user who never turns it on never loads it. The plugin
//! runs its hotkey manager on the main thread, so it is added there; its
//! register and unregister calls wait on the main thread, so this module is
//! never called from it.
//!
//! A press reads the window in front ([`super::read::read_front_window`]) and
//! says what was read in a notice; one read runs at a time.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Mutex};
use std::time::Duration;

use tauri::{AppHandle, Manager, Wry};
use tauri_plugin_global_shortcut::{
    GlobalShortcut, GlobalShortcutExt, Modifiers, Shortcut, ShortcutState,
};

use crate::app_settings::{ScreenPrefs, SettingsStore};

/// How long adding the plugin may wait for the main thread.
const MAIN_THREAD_WAIT: Duration = Duration::from_secs(10);

/// The operating system refused the shortcut: another app (or the system)
/// has it.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{shortcut} is taken: {reason}")]
pub struct ShortcutTaken {
    pub shortcut: String,
    pub reason: String,
}

/// Why the shortcut is not registered.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RegisterError {
    /// Another app or the system has it (Settings: "Taken").
    #[error(transparent)]
    Taken(#[from] ShortcutTaken),
    /// Not a usable shortcut, or the shortcut service could not be set up
    /// (Settings: "Couldn't set").
    #[error("the shortcut could not be set: {0}")]
    Unavailable(String),
}

/// What went wrong with the last registration, for Settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Failure {
    Taken,
    Unavailable,
}

/// The shortcut's state (managed; empty until the user turns the feature on).
#[derive(Debug, Default)]
pub struct HotkeyState {
    /// The shortcut registered now.
    registered: Mutex<Option<Shortcut>>,
    /// Why the last registration failed, if it did.
    failure: Mutex<Option<Failure>>,
    /// A read is running; presses meanwhile are ignored.
    reading: AtomicBool,
}

impl HotkeyState {
    pub fn is_registered(&self) -> bool {
        self.registered
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
    }

    fn failure(&self) -> Option<Failure> {
        *self.failure.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The last registration failed because the shortcut is someone else's.
    pub fn is_taken(&self) -> bool {
        self.failure() == Some(Failure::Taken)
    }

    /// The last registration failed for any other reason.
    pub fn is_unavailable(&self) -> bool {
        self.failure() == Some(Failure::Unavailable)
    }
}

/// `text` as a shortcut the feature accepts: one key with at least one of
/// Ctrl, Alt (Option) or the Windows (Command) key, so it never takes a key
/// the user types (Shift alone makes capitals).
pub fn parse_shortcut(text: &str) -> Result<Shortcut, String> {
    let shortcut: Shortcut = text
        .trim()
        .parse()
        .map_err(|e| format!("not a shortcut: {e}"))?;
    if !shortcut
        .mods
        .intersects(Modifiers::CONTROL | Modifiers::ALT | Modifiers::SUPER)
    {
        return Err("a shortcut needs Ctrl, Alt or the Windows / Command key".to_string());
    }
    Ok(shortcut)
}

/// The saved screen settings (`None`: unreadable; nothing is registered).
pub fn saved_prefs(app: &AppHandle) -> Option<ScreenPrefs> {
    let dir = crate::profile::app_data_dir(app).ok()?;
    match SettingsStore::in_dir(&dir).load() {
        Ok(settings) => Some(settings.screen),
        Err(e) => {
            tracing::warn!(error = %e, "settings unreadable; the screen shortcut stays off");
            None
        }
    }
}

/// Whether the global-shortcut plugin is in the app (it manages its state).
fn plugin_present(app: &AppHandle) -> bool {
    app.try_state::<GlobalShortcut<Wry>>().is_some()
}

/// Adds the global-shortcut plugin to the app, on the main thread. The check
/// is made again there, where the closures run one at a time, so the plugin
/// is added once even when a caller gave up waiting and another asks again.
fn ensure_plugin(app: &AppHandle) -> Result<(), String> {
    if plugin_present(app) {
        return Ok(());
    }
    let (tx, rx) = mpsc::channel();
    let handle = app.clone();
    app.run_on_main_thread(move || {
        let result = if plugin_present(&handle) {
            Ok(())
        } else {
            handle
                .plugin(tauri_plugin_global_shortcut::Builder::new().build())
                .map_err(|e| e.to_string())
        };
        let _ = tx.send(result);
    })
    .map_err(|e| e.to_string())?;
    rx.recv_timeout(MAIN_THREAD_WAIT)
        .map_err(|_| "the main thread did not answer".to_string())?
}

/// Makes the registered shortcut what `prefs` says. A new shortcut is
/// registered before the old one is let go, so a refused change leaves the
/// old shortcut working.
fn apply(
    app: &AppHandle,
    current: &mut Option<Shortcut>,
    prefs: &ScreenPrefs,
) -> Result<(), RegisterError> {
    if !prefs.enabled {
        if let Some(old) = current.take() {
            if let Err(e) = app.global_shortcut().unregister(old) {
                tracing::warn!(error = %e, "the screen shortcut could not be unregistered");
            }
        }
        return Ok(());
    }
    let shortcut = parse_shortcut(&prefs.shortcut).map_err(RegisterError::Unavailable)?;
    if *current == Some(shortcut) {
        return Ok(());
    }
    ensure_plugin(app).map_err(RegisterError::Unavailable)?;
    app.global_shortcut()
        .on_shortcut(shortcut, |app, _shortcut, event| {
            if event.state == ShortcutState::Pressed {
                on_press(app);
            }
        })
        .map_err(|e| match e {
            tauri_plugin_global_shortcut::Error::GlobalHotkey(reason) => {
                RegisterError::Taken(ShortcutTaken {
                    shortcut: prefs.shortcut.clone(),
                    reason,
                })
            }
            other => RegisterError::Unavailable(other.to_string()),
        })?;
    if let Some(old) = current.replace(shortcut) {
        if let Err(e) = app.global_shortcut().unregister(old) {
            tracing::warn!(error = %e, "the previous screen shortcut could not be unregistered");
        }
    }
    tracing::info!("screen shortcut registered");
    Ok(())
}

/// Registers `prefs.shortcut` when the feature is on (replacing the shortcut
/// registered before only once the new one is registered), or unregisters it
/// when off. Never call it from the main thread: the plugin waits on it.
pub fn register(app: &AppHandle, prefs: &ScreenPrefs) -> Result<(), RegisterError> {
    let state = app.state::<HotkeyState>();
    let mut current = state.registered.lock().unwrap_or_else(|e| e.into_inner());
    let result = apply(app, &mut current, prefs);
    *state.failure.lock().unwrap_or_else(|e| e.into_inner()) = match &result {
        Ok(()) => None,
        Err(RegisterError::Taken(_)) => Some(Failure::Taken),
        Err(RegisterError::Unavailable(_)) => Some(Failure::Unavailable),
    };
    result
}

/// Clears the in-flight flag when the read ends, however it ends.
struct ReadingGuard(AppHandle);

impl Drop for ReadingGuard {
    fn drop(&mut self) {
        self.0
            .state::<HotkeyState>()
            .reading
            .store(false, Ordering::SeqCst);
    }
}

/// The shortcut was pressed (on the main thread). The window in front is
/// taken now, a handle only, before anything else can take the front; it is
/// described and read off the main thread, and the notice says what was read.
fn on_press(app: &AppHandle) {
    let state = app.state::<HotkeyState>();
    if state.reading.swap(true, Ordering::SeqCst) {
        return;
    }
    let pressed = super::platform::front_native();
    let guard = ReadingGuard(app.clone());
    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        let _guard = guard;
        let prefs = match tauri::async_runtime::spawn_blocking({
            let handle = handle.clone();
            move || saved_prefs(&handle)
        })
        .await
        {
            Ok(Some(prefs)) if prefs.enabled => prefs,
            _ => return,
        };
        let outcome = super::read::read_front_window(&handle, &prefs, pressed).await;
        crate::notifications::app_notice(&handle, "Shodh", &outcome.line());
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    #[test]
    fn default_shortcuts_parse_and_bare_keys_do_not() {
        assert!(parse_shortcut("Ctrl+Alt+Space").is_ok());
        assert!(parse_shortcut("Option+Shift+Space").is_ok());
        assert!(parse_shortcut("Alt+`").is_ok());
        assert!(parse_shortcut("Option+`").is_ok());
        assert!(parse_shortcut(crate::app_settings::DEFAULT_SCREEN_SHORTCUT).is_ok());
        assert!(parse_shortcut(" ctrl+alt+space ").is_ok());
        for bad in ["Space", "Shift+A", "", "Ctrl+", "Hyper+Nothing"] {
            assert!(parse_shortcut(bad).is_err(), "{bad}");
        }
    }

    fn src() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src")
    }

    fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).expect("the sources").flatten() {
            let path = entry.path();
            if path.is_dir() {
                rust_files(&path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push(path);
            }
        }
    }

    /// The body of `fn name` in `source` (to its closing brace at column 0).
    fn body_of<'a>(source: &'a str, head: &str) -> &'a str {
        let start = source.find(head).unwrap_or_else(|| panic!("{head}"));
        let end = source[start..]
            .find("\n}\n")
            .map_or(source.len(), |i| start + i);
        &source[start..end]
    }

    /// The shortcut is registered after the main window's first load and from
    /// Settings, never during setup (the launch path the Footprint budget times).
    #[test]
    fn registration_happens_only_in_startup_ready() {
        let mut files = Vec::new();
        rust_files(&src(), &mut files);
        let mut callers = Vec::new();
        for file in files {
            if file.ends_with(Path::new("screen_context").join("hotkey.rs")) {
                continue;
            }
            let source = std::fs::read_to_string(&file).expect("a source");
            if source.contains("hotkey::register(") {
                callers.push(
                    file.strip_prefix(src())
                        .unwrap()
                        .to_string_lossy()
                        .replace('\\', "/"),
                );
            }
        }
        callers.sort();
        assert_eq!(callers, ["screen_context/commands.rs", "startup.rs"]);
        let startup = std::fs::read_to_string(src().join("startup.rs")).unwrap();
        assert!(
            body_of(&startup, "pub fn startup_ready(").contains("hotkey::register("),
            "startup.rs registers in startup_ready"
        );
        let lib = std::fs::read_to_string(src().join("lib.rs")).unwrap();
        assert!(!lib.contains("hotkey::register"));
        assert!(
            !lib.contains("tauri_plugin_global_shortcut"),
            "the plugin is added at run time, not during setup"
        );
    }

    /// The one-time tip belongs to the panel's release: registering shows no
    /// notice and never marks the tip shown.
    #[test]
    fn registration_shows_no_tip() {
        let hotkey =
            std::fs::read_to_string(src().join("screen_context").join("hotkey.rs")).unwrap();
        let tests_start = hotkey.find("#[cfg(test)]").unwrap_or(hotkey.len());
        let code = &hotkey[..tests_start];
        let register = body_of(code, "pub fn register(");
        assert!(!register.contains("app_notice"), "{register}");
        assert!(!code.contains("tip_shown"));
        let commands =
            std::fs::read_to_string(src().join("screen_context").join("commands.rs")).unwrap();
        let tests_start = commands.find("#[cfg(test)]").unwrap_or(commands.len());
        assert!(!commands[..tests_start].contains("tip_shown"));
        assert!(!commands[..tests_start].contains("app_notice"));
    }
}
