//! A morning brief for the launch probe's scene: kept as a brief is, with its line chosen as
//! a brief's is, and ended after the picture. The lane that says real ones stays shut there.

use std::collections::HashSet;

use chrono::{NaiveDate, TimeDelta};
use tauri::AppHandle;

use super::candidate::{Candidate, Facts, NoticeKind};
use super::store::LocalDay;
use crate::app_settings::PersonalityPrefs;
use crate::personality;

/// The sample's day: an ordinary Wednesday, so the scene shows the same line whenever it runs.
const DAY: Option<NaiveDate> = NaiveDate::from_ymd_opt(2027, 2, 3);

/// The sample brief's facts; none when no line is found for it.
fn facts() -> Option<Facts> {
    let day = personality::Day {
        date: DAY?,
        meetings: 1,
        due: 2,
        overdue: 1,
        mail: 0,
        whole: true,
    };
    let line = personality::pick(&PersonalityPrefs::default(), &day, &[])?;
    Some(Facts::MorningBrief {
        meetings: day.meetings,
        due: day.due,
        overdue: day.overdue,
        mail: day.mail,
        suggestions: 0,
        line: Some(line),
    })
}

/// Puts the sample brief in the Inbox (`on`), with no desktop notification, or ends it.
pub(crate) async fn set(app: &AppHandle, on: bool) -> Result<(), String> {
    let notices = crate::engine_commands::notices(app).await?;
    if on {
        let facts = facts().ok_or("the sample brief has no line")?;
        notices
            .stored(move |store, now| {
                let sample = Candidate {
                    // Its own each time: the one before it ended with its scene.
                    subject_key: format!("launch-probe-{}", uuid::Uuid::new_v4()),
                    facts,
                    evidence: Vec::new(),
                    expires_at: now + TimeDelta::days(1),
                };
                store.offer(&sample, false, LocalDay::of(now, &chrono::Local), now)
            })
            .await?;
    } else {
        notices
            .stored(|store, now| store.end_others(NoticeKind::MorningBrief, &HashSet::new(), now))
            .await?;
    }
    notices.host.changed();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sample_brief_has_a_line() {
        assert!(matches!(
            facts(),
            Some(Facts::MorningBrief { line: Some(_), .. })
        ));
    }
}
