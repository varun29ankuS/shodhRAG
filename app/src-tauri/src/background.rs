//! Background mode: closing the main window hides it to the tray (a
//! setting, on by default, explained the first time), so reminders keep
//! ringing; the tray menu opens the window, pauses background work or quits.
//! Starting with Windows is optional and off by default.
//!
//! The tray's pause is the indexing pause of the status strip and the
//! Library ([`crate::indexing_control`]): every indexing run waits before its
//! next file or batch, jobs the agent starts and folder syncs wait before
//! they take the index lock, and the pause is kept across restarts. Agent
//! answers and reminders are not paused.

mod tray_host;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use serde::Serialize;
use serde_json::json;
use shodh_rag::audit::{AuditEventType, AuditRecord};
use shodh_rag::indexing::PauseSwitch;
use tauri::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, State, Window, WindowEvent, Wry};
use tauri_plugin_autostart::ManagerExt;

use crate::app_settings::{broadcast, AppSettings, SettingsStore};
use crate::audit_commands::AuditState;

/// The window that hides to the tray. Other windows (daily brief, map,
/// floating widget) close normally.
pub const MAIN_WINDOW: &str = "main";

/// The main window. Look it up with this (or [`main_webview`]), never with
/// `get_webview_window`: while the main window holds child webviews (the
/// embedded Artifacts preview, the floating chat over it), Tauri no longer
/// counts it as a webview window, and that lookup finds nothing.
pub fn main_window<R: tauri::Runtime, M: Manager<R>>(app: &M) -> Option<Window<R>> {
    app.get_window(MAIN_WINDOW)
}

/// The main window's own webview (the app's page), with or without child
/// webviews beside it.
pub fn main_webview<R: tauri::Runtime, M: Manager<R>>(app: &M) -> Option<tauri::Webview<R>> {
    app.get_webview(MAIN_WINDOW)
}

/// Name of the autostart entry (the Windows Run value, the macOS launch
/// agent). Fixed rather than taken from the product name, which the plugin
/// would otherwise use: an entry made before the app was renamed to Shodh
/// keeps being found, so it is never orphaned.
pub const AUTOSTART_ENTRY: &str = "shodh-rag-app";

/// Command-line flag the autostart entry passes: start hidden in the tray.
pub const BACKGROUND_FLAG: &str = "--background";

const MENU_OPEN: &str = "tray-open";
const MENU_PAUSE: &str = "tray-pause";
const MENU_QUIT: &str = "tray-quit";

const PAUSE_LABEL: &str = "Pause indexing";
const RESUME_LABEL: &str = "Resume indexing";

/// Tray and pause state, managed by Tauri.
#[derive(Default)]
pub struct BackgroundState {
    /// Quit was chosen: let the main window close.
    quitting: AtomicBool,
    /// The tray icon exists. Without it, or on a Linux desktop that shows no
    /// tray icons ([`tray_host::present`]), a hidden window could not be
    /// brought back from there, so closing then quits as usual.
    tray_ready: AtomicBool,
    /// Whether indexing is paused: the switch the engine's indexing state
    /// shares ([`shodh_rag::indexing::PauseSwitch`]).
    pause: PauseSwitch,
    pause_item: Mutex<Option<MenuItem<Wry>>>,
}

impl BackgroundState {
    /// Tray state over `pause`, the indexing pause switch.
    pub fn with_pause(pause: PauseSwitch) -> Self {
        Self {
            quitting: AtomicBool::new(false),
            tray_ready: AtomicBool::new(false),
            pause,
            pause_item: Mutex::new(None),
        }
    }

    pub fn is_paused(&self) -> bool {
        self.pause.is_paused()
    }

    /// Pauses or resumes indexing and relabels the tray item; returns
    /// whether anything changed. [`crate::indexing_control::set_paused`]
    /// also saves it and tells the window.
    pub(crate) fn set_paused(&self, paused: bool) -> bool {
        let changed = self.pause.set(paused);
        self.relabel();
        changed
    }

    /// The tray item says what choosing it does now.
    fn relabel(&self) {
        let paused = self.is_paused();
        let item = self.pause_item.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(item) = item.as_ref() {
            let label = if paused { RESUME_LABEL } else { PAUSE_LABEL };
            if let Err(e) = item.set_text(label) {
                tracing::warn!(error = %e, "could not relabel the tray pause item");
            }
        }
    }

    /// Whether the user can see the tray icon now.
    fn tray_available(&self) -> bool {
        self.tray_ready.load(Ordering::SeqCst) && tray_host::present()
    }

    /// Wait while indexing is paused. Call before taking the index lock for
    /// an agent-started job or a folder sync.
    pub async fn wait_until_resumed(&self) {
        self.pause.wait_until_resumed().await;
    }
}

/// Brings the main window forward, also from the tray (the tray, a second
/// launch, a click on a notification).
pub(crate) fn show_main(app: &AppHandle) {
    if let Some(window) = main_window(app) {
        if let Err(e) = window.show().and_then(|()| window.unminimize()) {
            tracing::warn!(error = %e, "could not show the main window");
        }
        // The Artifacts preview comes back with it, before Shodh takes the focus.
        crate::creations::preview_window::show_with_main(app);
        if let Err(e) = window.set_focus() {
            tracing::debug!(error = %e, "could not focus the main window");
        }
    }
}

fn on_menu(app: &AppHandle, event: MenuEvent) {
    match event.id().as_ref() {
        MENU_OPEN => show_main(app),
        MENU_PAUSE => {
            let paused = !app.state::<BackgroundState>().is_paused();
            crate::indexing_control::set_paused(app, paused);
            tracing::info!(paused, "indexing paused or resumed from the tray");
        }
        MENU_QUIT => {
            let state = app.state::<BackgroundState>();
            if state.quitting.swap(true, Ordering::SeqCst) {
                return;
            }
            // The window writes its waiting saves first (bounded wait).
            crate::shutdown::quit_after_saves(app);
        }
        _ => {}
    }
}

/// Create the tray icon and its menu. Call once in setup, after
/// [`BackgroundState`] is managed.
pub fn create_tray(app: &AppHandle) -> tauri::Result<()> {
    let open = MenuItem::with_id(app, MENU_OPEN, "Open Shodh", true, None::<&str>)?;
    let pause = MenuItem::with_id(app, MENU_PAUSE, PAUSE_LABEL, true, None::<&str>)?;
    let quit = MenuItem::with_id(app, MENU_QUIT, "Quit Shodh", true, None::<&str>)?;
    let separator = PredefinedMenuItem::separator(app)?;
    let menu = Menu::with_items(app, &[&open, &pause, &separator, &quit])?;
    *app.state::<BackgroundState>()
        .pause_item
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = Some(pause);
    // Paused in an earlier run: the item offers to resume.
    app.state::<BackgroundState>().relabel();

    let mut tray = TrayIconBuilder::with_id("shodh")
        .tooltip("Shodh")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(on_menu)
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_main(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        tray = tray.icon(icon.clone());
    }
    tray.build(app)?;
    app.state::<BackgroundState>()
        .tray_ready
        .store(true, Ordering::SeqCst);
    Ok(())
}

/// Shodh was started again while running (often: hidden in the tray, the
/// user opened it from the Start menu). Show the running window, unless the
/// second launch was the autostart entry, which must stay in the tray.
pub fn on_second_launch(app: &AppHandle, args: &[String]) {
    if args.iter().any(|a| a == BACKGROUND_FLAG) {
        return;
    }
    show_main(app);
}

/// macOS: the Dock icon (or Finder) opened Shodh while it runs. macOS hands
/// that to the running process as a reopen, never as a second launch, so
/// with the window closed to the tray this is the only way back to it.
/// Nothing happens while a window is visible or the app is quitting.
#[cfg(target_os = "macos")]
pub fn on_reopen(app: &AppHandle, has_visible_windows: bool) {
    let quitting = app
        .state::<BackgroundState>()
        .quitting
        .load(Ordering::SeqCst);
    if has_visible_windows || quitting {
        return;
    }
    show_main(app);
}

/// Whether this launch came from the autostart entry.
pub fn started_in_background() -> bool {
    std::env::args().any(|a| a == BACKGROUND_FLAG)
}

/// Where closing the main window takes it: the tray (with the settings
/// store and settings, to explain it the first time), or closed.
fn close_to_tray(app: &AppHandle, state: &BackgroundState) -> Option<(SettingsStore, AppSettings)> {
    if !state.tray_available() {
        return None;
    }
    let store = match crate::profile::app_data_dir(app) {
        Ok(dir) => SettingsStore::in_dir(&dir),
        Err(e) => {
            tracing::warn!(error = %e, "no app data directory; closing normally");
            return None;
        }
    };
    let settings = match store.load() {
        Ok(s) => s,
        Err(e) => {
            tracing::warn!(error = %e, "settings unreadable; closing normally");
            return None;
        }
    };
    settings
        .background
        .close_to_tray
        .then_some((store, settings))
}

/// Window events: closing the main window hides it to the tray when the
/// setting is on. The first time, a notification explains where it went.
/// Otherwise the window closes once its waiting saves are written.
pub fn on_window_event(window: &Window, event: &WindowEvent) {
    let WindowEvent::CloseRequested { api, .. } = event else {
        return;
    };
    if window.label() != MAIN_WINDOW {
        return;
    }
    let app = window.app_handle();
    let state = app.state::<BackgroundState>();
    // Quit already had the window write its saves.
    if state.quitting.load(Ordering::SeqCst) {
        return;
    }
    let Some((store, settings)) = close_to_tray(app, &state) else {
        api.prevent_close();
        crate::shutdown::close_after_saves(window);
        return;
    };
    api.prevent_close();
    if let Err(e) = window.hide() {
        tracing::warn!(error = %e, "could not hide the main window");
    }
    // Shodh does not speak from the tray.
    crate::voice_commands::hush(app);
    // Nor does it listen there.
    crate::listen_commands::stop(app);
    // An owned window stays up when its owner hides, so the preview goes too.
    crate::creations::preview_window::hide_with_main(app);
    if !settings.background.close_to_tray_explained {
        // Belongs to no notification category: it explains, once, the close the
        // user just made (a failure is logged by the notification service).
        crate::notifications::app_notice(
            app,
            "Shodh is still running",
            "It stays in the tray so reminders can ring. Use the tray icon to open or quit \
             Shodh; turn this off in Settings → General.",
        );
        match store.update(|s| {
            s.background.close_to_tray_explained = true;
            Ok(())
        }) {
            Ok((saved, ())) => broadcast(app, &saved),
            Err(e) => {
                tracing::warn!(error = %e, "could not record that close-to-tray was explained")
            }
        }
    }
}

// ── Commands ─────────────────────────────────────────────────────

/// What Settings shows about background mode.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BackgroundStatus {
    pub close_to_tray: bool,
    /// Read from the operating system (the user can also turn it off in
    /// Task Manager), not from the settings file.
    pub start_with_windows: bool,
    pub paused: bool,
    /// Whether this desktop shows the tray icon; without it, closing quits.
    pub tray_available: bool,
    /// See [`crate::app_settings::BackgroundPrefs::agent_idle_minutes`].
    pub agent_idle_minutes: u32,
}

fn settings_store(app: &AppHandle) -> Result<SettingsStore, String> {
    crate::profile::app_data_dir(app)
        .map(|dir| SettingsStore::in_dir(&dir))
        .map_err(|e| format!("Failed to get app data directory: {e}"))
}

fn status(app: &AppHandle, settings: &AppSettings) -> BackgroundStatus {
    let start_with_windows = app.autolaunch().is_enabled().unwrap_or_else(|e| {
        tracing::warn!(error = %e, "could not read the startup entry");
        false
    });
    BackgroundStatus {
        close_to_tray: settings.background.close_to_tray,
        start_with_windows,
        paused: app.state::<BackgroundState>().is_paused(),
        tray_available: app.state::<BackgroundState>().tray_available(),
        agent_idle_minutes: settings.background.agent_idle_minutes,
    }
}

#[tauri::command]
pub async fn get_background_status(app: AppHandle) -> Result<BackgroundStatus, String> {
    let settings = settings_store(&app)?.load().map_err(|e| e.to_string())?;
    Ok(status(&app, &settings))
}

/// Whether closing the main window hides it to the tray. User-only.
#[tauri::command]
pub async fn set_close_to_tray(
    app: AppHandle,
    enabled: bool,
    audit: State<'_, AuditState>,
) -> Result<BackgroundStatus, String> {
    let (settings, before) = settings_store(&app)?
        .update(|s| {
            let before = s.background.close_to_tray;
            s.background.close_to_tray = enabled;
            // Choosing it in Settings is its own explanation.
            s.background.close_to_tray_explained = true;
            Ok(before)
        })
        .map_err(|e| e.to_string())?;
    if before != enabled {
        audit.record(AuditRecord::new(
            AuditEventType::SettingsChange,
            json!({"action": "close_to_tray", "old": before, "new": enabled, "via": "ui"}),
        ));
    }
    broadcast(&app, &settings);
    Ok(status(&app, &settings))
}

/// How many minutes an idle agent runtime is kept (`0`: until the app exits).
/// User-only.
#[tauri::command]
pub async fn set_agent_idle_minutes(
    app: AppHandle,
    minutes: u32,
    audit: State<'_, AuditState>,
) -> Result<BackgroundStatus, String> {
    if minutes > crate::app_settings::MAX_AGENT_IDLE_MINUTES {
        return Err(format!(
            "The idle period is at most {} minutes",
            crate::app_settings::MAX_AGENT_IDLE_MINUTES
        ));
    }
    let (settings, before) = settings_store(&app)?
        .update(|s| {
            Ok(std::mem::replace(
                &mut s.background.agent_idle_minutes,
                minutes,
            ))
        })
        .map_err(|e| e.to_string())?;
    if before != minutes {
        audit.record(AuditRecord::new(
            AuditEventType::SettingsChange,
            json!({"action": "agent_idle_minutes", "old": before, "new": minutes, "via": "ui"}),
        ));
    }
    broadcast(&app, &settings);
    Ok(status(&app, &settings))
}

/// The `Exec` line of a desktop entry that starts `program` in the background,
/// quoted as the Desktop Entry Specification asks: the program in double
/// quotes with `"`, `` ` ``, `$` and `\` escaped, once more for the file's own
/// escapes, and `%` doubled. `None` for a path the line cannot hold.
#[cfg(any(target_os = "linux", test))]
fn startup_exec(program: &str) -> Option<String> {
    if program.contains(char::is_control) {
        return None;
    }
    let mut quoted = String::with_capacity(program.len());
    for c in program.chars() {
        match c {
            '\\' => quoted.push_str(r"\\\\"),
            '"' | '`' | '$' => {
                quoted.push_str(r"\\");
                quoted.push(c);
            }
            '%' => quoted.push_str("%%"),
            c => quoted.push(c),
        }
    }
    Some(format!("Exec=\"{quoted}\" {BACKGROUND_FLAG}"))
}

/// The autostart plugin writes the program's path into the entry as it is, so
/// one with a space (an AppImage in a folder of the user's) starts nothing:
/// write its `Exec` line again, quoted. The path is the plugin's: the
/// AppImage's file, else this program.
#[cfg(target_os = "linux")]
fn quote_startup_entry(app: &AppHandle) -> Result<(), String> {
    let program = match app.env().appimage {
        Some(image) => std::path::PathBuf::from(image),
        None => std::env::current_exe().map_err(|e| e.to_string())?,
    };
    let exec = program
        .to_str()
        .and_then(startup_exec)
        .ok_or_else(|| format!("{} cannot be put in it", program.display()))?;
    let entry = app
        .path()
        .home_dir()
        .map_err(|e| e.to_string())?
        .join(".config")
        .join("autostart")
        .join(format!("{AUTOSTART_ENTRY}.desktop"));
    let failed = |e: std::io::Error| format!("{} ({e})", entry.display());
    let text = std::fs::read_to_string(&entry).map_err(failed)?;
    let lines: Vec<&str> = text
        .lines()
        .map(|line| {
            if line.starts_with("Exec=") {
                exec.as_str()
            } else {
                line
            }
        })
        .collect();
    std::fs::write(&entry, lines.join("\n") + "\n").map_err(failed)
}

/// Add or remove the "start with Windows" entry. User-only.
#[tauri::command]
pub async fn set_start_with_windows(
    app: AppHandle,
    enabled: bool,
    audit: State<'_, AuditState>,
) -> Result<BackgroundStatus, String> {
    // The startup entry is one per app; a separate profile must not change it.
    if crate::profile::active().is_separate() {
        return Err(format!(
            "The startup entry belongs to the normal profile; it cannot be changed while {} is set.",
            crate::profile::DATA_DIR_ENV
        ));
    }
    let launcher = app.autolaunch();
    let before = launcher.is_enabled().unwrap_or(false);
    let result = if enabled {
        launcher.enable()
    } else {
        launcher.disable()
    };
    result.map_err(|e| format!("Could not change the startup entry: {e}"))?;
    #[cfg(target_os = "linux")]
    if enabled {
        if let Err(e) = quote_startup_entry(&app) {
            // An entry that may start nothing is not left behind.
            if let Err(e) = launcher.disable() {
                tracing::warn!(error = %e, "the startup entry could not be removed");
            }
            return Err(format!("Could not change the startup entry: {e}"));
        }
    }
    if before != enabled {
        audit.record(AuditRecord::new(
            AuditEventType::SettingsChange,
            json!({"action": "start_with_windows", "old": before, "new": enabled, "via": "ui"}),
        ));
    }
    let settings = settings_store(&app)?.load().map_err(|e| e.to_string())?;
    Ok(status(&app, &settings))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::time::Duration;

    #[test]
    fn the_startup_entry_quotes_the_programs_path() {
        assert_eq!(
            startup_exec("/usr/bin/Shodh").unwrap(),
            r#"Exec="/usr/bin/Shodh" --background"#
        );
        assert_eq!(
            startup_exec("/home/me/My Apps/Shodh_amd64.AppImage").unwrap(),
            r#"Exec="/home/me/My Apps/Shodh_amd64.AppImage" --background"#
        );
        // As the file holds it: `\\` is read as one backslash, which then
        // escapes the character after it inside the quotes.
        assert_eq!(
            startup_exec(r#"/a$b`c"d\e/100%"#).unwrap(),
            r#"Exec="/a\\$b\\`c\\"d\\\\e/100%%" --background"#
        );
        assert!(startup_exec("/a\nb").is_none());
    }

    #[tokio::test]
    async fn paused_work_waits_until_resumed() {
        let state = Arc::new(BackgroundState::default());
        // Not paused: returns at once.
        tokio::time::timeout(Duration::from_millis(100), state.wait_until_resumed())
            .await
            .unwrap();
        state.set_paused(true);
        let waiter = {
            let state = state.clone();
            tokio::spawn(async move { state.wait_until_resumed().await })
        };
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!waiter.is_finished(), "held while paused");
        state.set_paused(false);
        tokio::time::timeout(Duration::from_secs(1), waiter)
            .await
            .unwrap()
            .unwrap();
    }
}
