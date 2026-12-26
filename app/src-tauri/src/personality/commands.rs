//! Settings → Personality. The user's alone (`agent-coverage.json`): the assistant does not
//! choose how it talks to them, or what it calls them.

use std::path::{Path, PathBuf};

use serde::Serialize;
use tauri::AppHandle;
use tauri_plugin_opener::OpenerExt;

use super::places::{find, PLACES};
use super::{automatic, found, locate, Automatic};
use crate::app_settings::{AppSettings, PersonalityPrefs, SettingsStore};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PersonalitySettings {
    pub prefs: PersonalityPrefs,
    /// The cities to suggest; another place may be typed.
    pub cities: Vec<&'static str>,
    /// The city is one of them, by any of its names: its festivals are known.
    pub city_known: bool,
    /// What Shodh found itself, used where nothing is typed; each may be empty. The page
    /// only reads it: [`personality_set`] takes the user's own choices and nothing else.
    pub found_name: String,
    pub found_city: String,
    /// There is no city because location is off or was refused, and the system has a page
    /// to turn it on.
    pub location_off: bool,
}

/// `found` is what [`automatic`] gives for `dir`.
fn view(dir: &Path, settings: AppSettings, found: Automatic) -> PersonalitySettings {
    let looks = found::load(dir);
    let prefs = settings.personality.clone();
    PersonalitySettings {
        city_known: find(&prefs.city()).is_some(),
        location_off: looks.refused
            && found.city.is_empty()
            && found::is_wanted(&settings)
            && locate::settings_url().is_some(),
        found_name: found.name,
        found_city: found.city,
        prefs,
        cities: PLACES.iter().map(|place| place.name).collect(),
    }
}

fn data_dir(app: &AppHandle) -> Result<PathBuf, String> {
    crate::profile::app_data_dir(app).map_err(|e| format!("Failed to get app data directory: {e}"))
}

/// Runs `work` where it may wait: the system can take a while to say the account's name.
async fn waiting<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(work)
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn personality_get(app: AppHandle) -> Result<PersonalitySettings, String> {
    let dir = data_dir(&app)?;
    waiting(move || {
        let settings = SettingsStore::in_dir(&dir)
            .load()
            .map_err(|e| e.to_string())?;
        Ok(view(&dir, settings, automatic(&dir)))
    })
    .await
}

/// Changes how Shodh talks to the user. User-only.
#[tauri::command]
pub async fn personality_set(
    app: AppHandle,
    prefs: PersonalityPrefs,
) -> Result<PersonalitySettings, String> {
    let dir = data_dir(&app)?;
    let (saved, ()) = SettingsStore::in_dir(&dir)
        .update(|s| {
            s.personality = prefs.cleaned();
            Ok(())
        })
        .map_err(|e| e.to_string())?;
    crate::app_settings::broadcast(&app, &saved);
    waiting(move || Ok(view(&dir, saved, automatic(&dir)))).await
}

/// Settings → Personality → "Turn on location": the system's own page of it. The page is
/// chosen here, so the window cannot ask the opener for any other link. User-only.
#[tauri::command]
pub async fn open_location_settings(app: AppHandle) -> Result<(), String> {
    let url = locate::settings_url()
        .ok_or_else(|| "This system has no location settings page Shodh can open.".to_string())?;
    app.opener()
        .open_url(url, None::<&str>)
        .map_err(|e| format!("The system location settings could not be opened: {e}"))?;
    let dir = data_dir(&app)?;
    waiting(move || {
        found::wanted(&dir).map_err(|e| format!("The next look could not be planned: {e}"))
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app_settings::PersonalityLevel;

    fn found_file(dir: &Path, text: &str) {
        std::fs::write(dir.join("personality_found.json"), text).unwrap();
    }

    /// The page's view with the account's name "Asha", whoever's computer this runs on.
    fn shown(dir: &Path, settings: AppSettings) -> PersonalitySettings {
        let found = Automatic {
            name: "Asha".to_string(),
            city: found::load(dir).city().to_string(),
        };
        view(dir, settings, found)
    }

    fn settings(level: PersonalityLevel, city: &str) -> AppSettings {
        AppSettings {
            personality: PersonalityPrefs::new(level, "", city),
            ..AppSettings::default()
        }
    }

    #[test]
    fn the_page_shows_what_was_found_apart_from_what_is_typed() {
        let dir = tempfile::tempdir().unwrap();
        found_file(dir.path(), r#"{"city": "Pune"}"#);
        let page = shown(dir.path(), settings(PersonalityLevel::Light, ""));
        assert_eq!(
            (page.found_city.as_str(), page.location_off),
            ("Pune", false)
        );
        assert_eq!(page.prefs.city(), "");
        assert!(!page.city_known);
        let typed = shown(dir.path(), settings(PersonalityLevel::Light, "Mumbai"));
        assert_eq!(
            (typed.prefs.city().as_str(), typed.city_known),
            ("Mumbai", true)
        );
    }

    /// What the page sends is read into the typed settings alone, whatever else it holds.
    #[test]
    fn the_page_cannot_write_or_erase_what_was_found() {
        let dir = tempfile::tempdir().unwrap();
        found_file(dir.path(), r#"{"city": "Pune"}"#);
        let sent = serde_json::json!({
            "level": "light", "name": "", "city": "",
            "foundCity": "Mumbai", "foundName": "Ravi", "refused": true,
        });
        let prefs: PersonalityPrefs = serde_json::from_value(sent).unwrap();
        let (saved, ()) = SettingsStore::in_dir(dir.path())
            .update(|s| {
                s.personality = prefs.cleaned();
                Ok(())
            })
            .unwrap();
        let page = shown(dir.path(), saved);
        assert_eq!(
            (page.found_city.as_str(), page.location_off),
            ("Pune", false)
        );
        assert_eq!(page.found_name, "Asha");
    }

    #[test]
    fn location_is_said_to_be_off_only_where_that_is_why_there_is_no_city() {
        let dir = tempfile::tempdir().unwrap();
        let off = |settings: AppSettings| shown(dir.path(), settings).location_off;
        let light = || settings(PersonalityLevel::Light, "");
        assert!(!off(light()), "never looked");
        found_file(dir.path(), r#"{"refused": true}"#);
        assert_eq!(off(light()), locate::settings_url().is_some());
        assert!(!off(settings(PersonalityLevel::Light, "Mumbai")));
        assert!(!off(settings(PersonalityLevel::Off, "")));
        let mut local_only = light();
        local_only.policy.local_only = true;
        assert!(!off(local_only));
        found_file(dir.path(), r#"{"city": "Pune", "refused": true}"#);
        assert!(!off(light()), "the last one found is still shown");
    }
}
