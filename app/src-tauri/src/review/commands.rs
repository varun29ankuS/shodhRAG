//! The daily review's commands: thin layers over [`super::Review`]. An error is a sentence
//! the page shows.

use tauri::AppHandle;

use super::decide::{Decided, ReviewFinding, ReviewToday};
use super::help::{AppHelp, ReviewSettings};
use crate::agent_tools::CalendarChange;

/// Tells the rest of the app about the task a decision changed.
fn done(app: &AppHandle, decided: Decided) -> ReviewFinding {
    if let Some(task) = decided.task {
        crate::calendar_commands::report(app, CalendarChange::TaskSaved(Box::new(task)));
    }
    decided.finding
}

/// The latest review and its open suggestions.
#[tauri::command]
pub async fn review_today(app: AppHandle) -> Result<ReviewToday, String> {
    crate::engine_commands::review(&app).await?.today().await
}

/// Writes what a suggestion proposes; one whose facts changed comes back `stale` and
/// writes nothing.
#[tauri::command]
pub async fn review_apply(app: AppHandle, finding_id: String) -> Result<ReviewFinding, String> {
    let review = crate::engine_commands::review(&app).await?;
    Ok(done(&app, review.apply(finding_id).await?))
}

/// Takes an applied suggestion back.
#[tauri::command]
pub async fn review_unapply(app: AppHandle, finding_id: String) -> Result<ReviewFinding, String> {
    let review = crate::engine_commands::review(&app).await?;
    Ok(done(&app, review.unapply(finding_id).await?))
}

/// Sets a suggestion aside.
#[tauri::command]
pub async fn review_dismiss(app: AppHandle, finding_id: String) -> Result<ReviewFinding, String> {
    let review = crate::engine_commands::review(&app).await?;
    Ok(done(&app, review.dismiss(finding_id).await?))
}

/// Brings back a suggestion the user set aside.
#[tauri::command]
pub async fn review_undismiss(app: AppHandle, finding_id: String) -> Result<ReviewFinding, String> {
    let review = crate::engine_commands::review(&app).await?;
    Ok(done(&app, review.undismiss(finding_id).await?))
}

/// Settings → General's Daily review: the model help's switch, and what it means now.
#[tauri::command]
pub async fn review_settings_get(app: AppHandle) -> Result<ReviewSettings, String> {
    AppHelp::new(app).view()
}

/// Turns the model help on or off. User-only: it spends a model call a day.
#[tauri::command]
pub async fn review_settings_set(
    app: AppHandle,
    model_pass: bool,
) -> Result<ReviewSettings, String> {
    let dir = crate::profile::app_data_dir(&app)
        .map_err(|e| format!("Failed to get app data directory: {e}"))?;
    let (settings, ()) = crate::app_settings::SettingsStore::in_dir(&dir)
        .update(|s| {
            s.review.model_pass = model_pass;
            Ok(())
        })
        .map_err(|e| e.to_string())?;
    crate::app_settings::broadcast(&app, &settings);
    // A review that waits for the model hears of it at once.
    if let Some(review) = crate::engine_commands::review_if_open(&app) {
        review.help_changed();
        crate::engine_commands::wake(&app);
    }
    AppHelp::new(app).view()
}

/// Makes the review due now.
#[tauri::command]
pub async fn review_run_now(app: AppHandle) -> Result<(), String> {
    let review = crate::engine_commands::review(&app).await?;
    crate::engine_commands::review_lane_up(&app)?;
    review.run_soon().await?;
    crate::engine_commands::wake(&app);
    Ok(())
}
