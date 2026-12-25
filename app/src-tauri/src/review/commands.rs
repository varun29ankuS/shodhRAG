//! The daily review's commands: thin layers over [`super::Review`]. An error is a sentence
//! the page shows.

use tauri::AppHandle;

use super::decide::{Decided, ReviewFinding, ReviewToday};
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

/// Makes the review due now.
#[tauri::command]
pub async fn review_run_now(app: AppHandle) -> Result<(), String> {
    let review = crate::engine_commands::review(&app).await?;
    crate::engine_commands::review_lane_up(&app)?;
    review.run_soon().await?;
    crate::engine_commands::wake(&app);
    Ok(())
}
