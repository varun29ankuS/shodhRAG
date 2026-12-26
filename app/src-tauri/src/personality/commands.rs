//! Settings → Personality. The user's alone (`agent-coverage.json`): the assistant does not
//! choose how it talks to them, or what it calls them.

use serde::Serialize;
use tauri::AppHandle;

use super::places::{find, PLACES};
use crate::app_settings::{PersonalityPrefs, SettingsStore};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PersonalitySettings {
    pub prefs: PersonalityPrefs,
    /// The cities to suggest; another place may be typed.
    pub cities: Vec<&'static str>,
    /// The city is one of them, by any of its names: its festivals are known.
    pub city_known: bool,
}

fn view(prefs: PersonalityPrefs) -> PersonalitySettings {
    PersonalitySettings {
        city_known: find(&prefs.city()).is_some(),
        prefs,
        cities: PLACES.iter().map(|place| place.name).collect(),
    }
}

fn settings(app: &AppHandle) -> Result<SettingsStore, String> {
    let dir = crate::profile::app_data_dir(app)
        .map_err(|e| format!("Failed to get app data directory: {e}"))?;
    Ok(SettingsStore::in_dir(&dir))
}

#[tauri::command]
pub async fn personality_get(app: AppHandle) -> Result<PersonalitySettings, String> {
    let settings = settings(&app)?.load().map_err(|e| e.to_string())?;
    Ok(view(settings.personality))
}

/// Changes how Shodh talks to the user. User-only.
#[tauri::command]
pub async fn personality_set(
    app: AppHandle,
    prefs: PersonalityPrefs,
) -> Result<PersonalitySettings, String> {
    let (saved, ()) = settings(&app)?
        .update(|s| {
            s.personality = prefs.cleaned();
            Ok(())
        })
        .map_err(|e| e.to_string())?;
    crate::app_settings::broadcast(&app, &saved);
    Ok(view(saved.personality))
}
