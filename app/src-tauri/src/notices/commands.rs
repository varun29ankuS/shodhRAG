//! The notices' commands: the answers of a card, and the switches in Settings. All of them
//! are the user's alone (`agent-coverage.json`): the assistant neither answers what it was
//! asked to ask, nor chooses when it speaks.

use serde::Serialize;
use tauri::AppHandle;

use crate::app_settings::{NoticePrefs, SettingsStore};

/// Settings → Notices.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NoticeSettings {
    pub prefs: NoticePrefs,
    /// Suggestions the user said No to, which [`notice_ask_again`] takes back.
    pub refused: usize,
}

async fn view(app: &AppHandle, prefs: NoticePrefs) -> Result<NoticeSettings, String> {
    let notices = crate::engine_commands::notices(app).await?;
    Ok(NoticeSettings {
        prefs,
        refused: notices.refused_suggestions().await?,
    })
}

fn settings(app: &AppHandle) -> Result<SettingsStore, String> {
    let dir = crate::profile::app_data_dir(app)
        .map_err(|e| format!("Failed to get app data directory: {e}"))?;
    Ok(SettingsStore::in_dir(&dir))
}

#[tauri::command]
pub async fn notice_settings_get(app: AppHandle) -> Result<NoticeSettings, String> {
    let prefs = settings(&app)?.load().map_err(|e| e.to_string())?.notices;
    view(&app, prefs).await
}

/// Changes which notices there are and when. User-only.
#[tauri::command]
pub async fn notice_settings_set(
    app: AppHandle,
    prefs: NoticePrefs,
) -> Result<NoticeSettings, String> {
    prefs.validate()?;
    let (saved, ()) = settings(&app)?
        .update(|s| {
            s.notices = prefs;
            Ok(())
        })
        .map_err(|e| e.to_string())?;
    crate::app_settings::broadcast(&app, &saved);
    crate::inbox_commands::broadcast(&app);
    view(&app, saved.notices).await
}

/// The user's No to a notice: nothing is said about its subject again.
#[tauri::command]
pub async fn notice_dismiss(app: AppHandle, id: String) -> Result<bool, String> {
    crate::engine_commands::notices(&app)
        .await?
        .refuse(id)
        .await
}

/// Takes every No to a suggestion back.
#[tauri::command]
pub async fn notice_ask_again(app: AppHandle) -> Result<NoticeSettings, String> {
    crate::engine_commands::notices(&app)
        .await?
        .ask_again()
        .await?;
    super::look_soon(&app);
    notice_settings_get(app).await
}
