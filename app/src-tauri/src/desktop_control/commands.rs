//! Settings → General → Desktop control, and Stop: the person's commands. None
//! is an agent tool (agent-coverage.json), and `AGENT_DENIED: desktop_control`
//! refuses the settings to the agent.
//!
//! A window's click can be made by a program, so what widens control (turning
//! it on, Auto) is asked again on the system's own prompt, which takes only a
//! person's input ([`super::platform::Platform::ask`]). What narrows it is not.

use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;
use serde_json::json;
use tauri::{AppHandle, State};

use super::platform::Platform;
use super::session::{ControlState, DesktopControl};
use super::tools::{settings_changed, settings_store};
use super::{Answer, Guard, Prompt, SUPPORTED};
use crate::app_settings::{AllowedApp, ControlMode, DesktopControlPrefs};

/// How long a prompt opened from Settings waits.
const CONFIRM_TIME: Duration = Duration::from_secs(60);

/// What Settings and the chat show of desktop control.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ControlStatus {
    /// Whether this system has it; where it does not, nothing of it is shown.
    pub supported: bool,
    pub enabled: bool,
    /// On, but not offered: the window can be debugged from outside.
    pub debugged: bool,
    pub mode: ControlMode,
    pub allowed_apps: Vec<AllowedApp>,
    /// The task working now.
    pub active: Option<ControlState>,
}

fn status(prefs: DesktopControlPrefs, control: &DesktopControl) -> ControlStatus {
    ControlStatus {
        supported: SUPPORTED,
        enabled: SUPPORTED && prefs.enabled,
        debugged: SUPPORTED && prefs.enabled && crate::profile::remote_debugging(),
        mode: prefs.mode,
        allowed_apps: prefs.allowed_apps,
        active: control.state(),
    }
}

fn load(app: &AppHandle) -> Result<DesktopControlPrefs, String> {
    Ok(settings_store(app)?
        .load()
        .map_err(|e| e.to_string())?
        .desktop_control)
}

fn platform(control: &DesktopControl) -> Result<Arc<dyn Platform>, String> {
    control
        .platform()
        .ok_or_else(|| "Desktop control is not available on this system".to_string())
}

/// The prompt before Auto, the same in Settings and after Auto on an app's prompt.
pub(super) fn auto_prompt() -> Prompt {
    yes_or_no("Use Auto?", mode_line(ControlMode::Auto))
}

fn yes_or_no(title: &str, detail: &str) -> Prompt {
    Prompt {
        title: title.to_string(),
        detail: detail.to_string(),
        answers: vec![Answer::Allow, Answer::Deny],
    }
}

/// Asks the person on the system's own prompt.
async fn confirmed(platform: Arc<dyn Platform>, prompt: Prompt) -> Result<bool, String> {
    let answer = tauri::async_runtime::spawn_blocking(move || {
        let guard = Guard::new(Arc::default(), Arc::default(), CONFIRM_TIME);
        platform.ask(&prompt, &guard)
    })
    .await
    .map_err(|e| format!("The prompt could not be shown: {e}"))?;
    Ok(answer == Answer::Allow)
}

/// What a mode means, in one line.
fn mode_line(mode: ControlMode) -> &'static str {
    match mode {
        ControlMode::Ask => "Shodh asks once for each app.",
        ControlMode::Auto => {
            "Asks before most payments and new web addresses. Pages and emails can mislead it."
        }
    }
}

#[tauri::command]
pub async fn desktop_control_status(
    app: AppHandle,
    control: State<'_, DesktopControl>,
) -> Result<ControlStatus, String> {
    Ok(status(load(&app)?, &control))
}

/// Stops the task working now, before its next action.
#[tauri::command]
pub async fn stop_desktop_control(control: State<'_, DesktopControl>) -> Result<(), String> {
    control.stop();
    Ok(())
}

/// Turns desktop control on (asked on the system's prompt) or off. User-only.
#[tauri::command]
pub async fn set_desktop_control_enabled(
    app: AppHandle,
    enabled: bool,
    control: State<'_, DesktopControl>,
) -> Result<ControlStatus, String> {
    let now = load(&app)?;
    if enabled && !now.enabled {
        let platform = platform(&control)?;
        if !confirmed(
            platform,
            yes_or_no("Turn on desktop control?", mode_line(now.mode)),
        )
        .await?
        {
            return Ok(status(load(&app)?, &control));
        }
    }
    let (settings, before) = settings_store(&app)?
        .update(|s| Ok(std::mem::replace(&mut s.desktop_control.enabled, enabled)))
        .map_err(|e| e.to_string())?;
    if !enabled {
        control.stop();
    }
    settings_changed(
        &app,
        "desktop_control_enabled",
        json!(before),
        json!(enabled),
        "ui",
        &settings,
    );
    Ok(status(settings.desktop_control, &control))
}

/// Chooses Ask, or Auto (asked on the system's prompt). User-only.
#[tauri::command]
pub async fn set_desktop_control_mode(
    app: AppHandle,
    mode: ControlMode,
    control: State<'_, DesktopControl>,
) -> Result<ControlStatus, String> {
    if mode == ControlMode::Auto && load(&app)?.mode != ControlMode::Auto {
        let platform = platform(&control)?;
        if !confirmed(platform, auto_prompt()).await? {
            return Ok(status(load(&app)?, &control));
        }
    }
    let (settings, before) = settings_store(&app)?
        .update(|s| Ok(std::mem::replace(&mut s.desktop_control.mode, mode)))
        .map_err(|e| e.to_string())?;
    settings_changed(
        &app,
        "desktop_control_mode",
        json!(before),
        json!(mode),
        "ui",
        &settings,
    );
    Ok(status(settings.desktop_control, &control))
}

/// Takes an app off "Always allow". User-only.
#[tauri::command]
pub async fn forget_desktop_control_app(
    app: AppHandle,
    key: String,
    control: State<'_, DesktopControl>,
) -> Result<ControlStatus, String> {
    let (settings, gone) = settings_store(&app)?
        .update(|s| {
            let apps = &mut s.desktop_control.allowed_apps;
            let gone = apps.iter().find(|a| a.key == key).map(|a| a.name.clone());
            apps.retain(|a| a.key != key);
            Ok(gone)
        })
        .map_err(|e| e.to_string())?;
    settings_changed(
        &app,
        "desktop_control_app",
        json!(gone),
        json!(null),
        "ui",
        &settings,
    );
    Ok(status(settings.desktop_control, &control))
}
