//! Settings → General → Screen: the commands the main window calls. Each is
//! the user's own: none is an agent tool (agent-coverage.json), and the
//! settings they change are refused to the agent's settings tools
//! (`AGENT_DENIED: screen`). No command here reads the screen.

use serde::Serialize;
use serde_json::{json, Value};
use shodh_rag::audit::{AuditEventType, AuditRecord};
use tauri::{AppHandle, Manager, State};

use super::hotkey::{self, HotkeyState};
use crate::app_settings::{broadcast, AppSettings, ScreenPrefs, SettingsStore};
use crate::audit_commands::AuditState;

/// The most apps the user's own "never read" list holds.
pub const MAX_BLOCKED_APPS: usize = 100;
/// The longest app name in that list.
const MAX_APP_NAME_CHARS: usize = 200;

/// What Settings shows about screen context.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreenStatus {
    pub enabled: bool,
    pub shortcut: String,
    /// The shortcut is registered now.
    pub registered: bool,
    /// The last registration failed: another app or the system has it.
    pub taken: bool,
    /// The last registration failed for another reason (not a usable
    /// shortcut, or the shortcut service could not be set up).
    pub unavailable: bool,
    pub blocked_apps: Vec<String>,
}

fn settings_store(app: &AppHandle) -> Result<SettingsStore, String> {
    crate::profile::app_data_dir(app)
        .map(|dir| SettingsStore::in_dir(&dir))
        .map_err(|e| format!("Failed to get app data directory: {e}"))
}

fn status(app: &AppHandle, prefs: &ScreenPrefs) -> ScreenStatus {
    let (registered, taken, unavailable) = app
        .try_state::<HotkeyState>()
        .map_or((false, false, false), |s| {
            (s.is_registered(), s.is_taken(), s.is_unavailable())
        });
    ScreenStatus {
        enabled: prefs.enabled,
        shortcut: prefs.shortcut.clone(),
        registered,
        taken,
        unavailable,
        blocked_apps: prefs.blocked_apps.clone(),
    }
}

/// The user's list as kept: trimmed, without blanks or repeats (any case),
/// each name at most [`MAX_APP_NAME_CHARS`].
pub fn clean_blocked_apps(apps: Vec<String>) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = Vec::new();
    for app in apps {
        let name = app.trim();
        if name.is_empty() {
            continue;
        }
        if name.chars().count() > MAX_APP_NAME_CHARS {
            return Err(format!(
                "An app name is at most {MAX_APP_NAME_CHARS} characters"
            ));
        }
        if !out
            .iter()
            .any(|kept| kept.to_lowercase() == name.to_lowercase())
        {
            out.push(name.to_string());
        }
    }
    if out.len() > MAX_BLOCKED_APPS {
        return Err(format!("The list holds at most {MAX_BLOCKED_APPS} apps"));
    }
    Ok(out)
}

/// After a saved change: records it (when something changed), tells the
/// windows, and registers the shortcut as the settings now say, off the
/// main thread (the shortcut plugin waits on it).
async fn finish(
    app: &AppHandle,
    audit: &AuditState,
    action: &str,
    old: Value,
    new: Value,
    settings: AppSettings,
) -> Result<ScreenStatus, String> {
    if old != new {
        audit.record(AuditRecord::new(
            AuditEventType::SettingsChange,
            json!({"action": action, "old": old, "new": new, "via": "ui"}),
        ));
    }
    broadcast(app, &settings);
    let prefs = settings.screen.clone();
    let handle = app.clone();
    let registered =
        tauri::async_runtime::spawn_blocking(move || hotkey::register(&handle, &prefs))
            .await
            .map_err(|e| format!("The shortcut could not be set up: {e}"))?;
    if let Err(e) = registered {
        tracing::warn!(error = %e, "the screen shortcut could not be registered");
    }
    Ok(status(app, &settings.screen))
}

#[tauri::command]
pub async fn screen_context_status(app: AppHandle) -> Result<ScreenStatus, String> {
    let settings = settings_store(&app)?.load().map_err(|e| e.to_string())?;
    Ok(status(&app, &settings.screen))
}

/// Turns the screen shortcut on or off. User-only.
#[tauri::command]
pub async fn set_screen_context_enabled(
    app: AppHandle,
    enabled: bool,
    audit: State<'_, AuditState>,
) -> Result<ScreenStatus, String> {
    let (settings, before) = settings_store(&app)?
        .update(|s| Ok(std::mem::replace(&mut s.screen.enabled, enabled)))
        .map_err(|e| e.to_string())?;
    finish(
        &app,
        &audit,
        "screen_enabled",
        json!(before),
        json!(enabled),
        settings,
    )
    .await
}

/// Changes the shortcut. User-only. A key alone (or with Shift only) is
/// refused: it would take a key the user types everywhere.
#[tauri::command]
pub async fn set_screen_context_shortcut(
    app: AppHandle,
    shortcut: String,
    audit: State<'_, AuditState>,
) -> Result<ScreenStatus, String> {
    let shortcut = shortcut.trim().to_string();
    hotkey::parse_shortcut(&shortcut).map_err(|e| format!("That shortcut can't be used: {e}"))?;
    let new = shortcut.clone();
    let (settings, before) = settings_store(&app)?
        .update(|s| Ok(std::mem::replace(&mut s.screen.shortcut, shortcut)))
        .map_err(|e| e.to_string())?;
    finish(
        &app,
        &audit,
        "screen_shortcut",
        json!(before),
        json!(new),
        settings,
    )
    .await
}

/// Sets the apps never read, on top of the password managers that are never
/// read anyway. User-only.
#[tauri::command]
pub async fn set_screen_blocked_apps(
    app: AppHandle,
    apps: Vec<String>,
    audit: State<'_, AuditState>,
) -> Result<ScreenStatus, String> {
    let apps = clean_blocked_apps(apps)?;
    let new = apps.clone();
    let (settings, before) = settings_store(&app)?
        .update(|s| Ok(std::mem::replace(&mut s.screen.blocked_apps, apps)))
        .map_err(|e| e.to_string())?;
    finish(
        &app,
        &audit,
        "screen_blocked_apps",
        json!(before),
        json!(new),
        settings,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_blocked_list_is_kept_clean() {
        let apps = vec![
            " Slack ".to_string(),
            "slack".to_string(),
            "".to_string(),
            "Microsoft Teams".to_string(),
        ];
        assert_eq!(
            clean_blocked_apps(apps).unwrap(),
            ["Slack", "Microsoft Teams"].map(String::from)
        );
        assert!(clean_blocked_apps(vec!["x".repeat(201)]).is_err());
        let many: Vec<String> = (0..=MAX_BLOCKED_APPS).map(|i| format!("App {i}")).collect();
        assert!(clean_blocked_apps(many).is_err());
    }

    #[test]
    fn the_status_reads_in_camel_case() {
        let value = serde_json::to_value(ScreenStatus {
            enabled: false,
            shortcut: "Ctrl+Alt+Space".into(),
            registered: false,
            taken: true,
            unavailable: false,
            blocked_apps: vec!["Slack".into()],
        })
        .unwrap();
        assert_eq!(
            value,
            json!({
                "enabled": false,
                "shortcut": "Ctrl+Alt+Space",
                "registered": false,
                "taken": true,
                "unavailable": false,
                "blockedApps": ["Slack"],
            })
        );
    }
}
