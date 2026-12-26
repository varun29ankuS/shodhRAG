//! The morning brief: how the day looks, at a time the user sets. It counts what Today and
//! the Tasks page show, from the same reads, and opens them. Rules only.

use chrono::{DateTime, Days, NaiveTime, TimeDelta, TimeZone, Utc};
use shodh_rag::engine::clock::resolve_local;

use super::candidate::{title_fact, Candidate, Evidence, EvidenceKind, Facts};
use super::meetings::Meeting;
use super::store::LocalDay;
use crate::calendar_store::CalendarData;
use crate::today_brief::due_tasks;

/// How late the brief may still be given: after it the morning is over.
const LATE_HOURS: i64 = 3;
/// The most a brief names of what it counts.
const MAX_EVIDENCE: usize = 12;

/// What a brief is made of besides the clock.
pub(crate) struct Sources<'a> {
    pub calendar: &'a CalendarData,
    pub meetings: &'a [Meeting],
    /// Mail that waits for an answer.
    pub mail: usize,
    /// Suggestions of the daily review still open.
    pub suggestions: usize,
}

/// Whether it is time for the brief at `at`, and when it next is.
pub(crate) fn due<Z: TimeZone>(
    now: DateTime<Utc>,
    at: NaiveTime,
    zone: &Z,
) -> (bool, Option<DateTime<Utc>>) {
    let today = LocalDay::of(now, zone).date;
    let time_on = |day: Option<chrono::NaiveDate>| resolve_local(zone, day?.and_time(at));
    let tomorrow = time_on(today.checked_add_days(Days::new(1)));
    match time_on(Some(today)) {
        Some(at) if now < at => (false, Some(at)),
        Some(at) => (now < at + TimeDelta::hours(LATE_HOURS), tomorrow),
        None => (false, tomorrow),
    }
}

/// The brief of the day of `now`; none when there is nothing to say.
pub(crate) fn brief<Z: TimeZone>(
    sources: &Sources<'_>,
    now: DateTime<Utc>,
    zone: &Z,
) -> Option<Candidate> {
    let day = LocalDay::of(now, zone);
    let meetings: Vec<&Meeting> = sources
        .meetings
        .iter()
        .filter(|m| m.busy && m.end >= now && LocalDay::of(m.start, zone).date == day.date)
        .collect();
    let tasks = due_tasks(sources.calendar, day.date);
    let overdue = tasks.iter().filter(|(_, due)| *due < day.date).count();
    let facts = Facts::MorningBrief {
        meetings: meetings.len(),
        due: tasks.len() - overdue,
        overdue,
        mail: sources.mail,
        suggestions: sources.suggestions,
        line: None,
    };
    if meetings.is_empty() && tasks.is_empty() && sources.mail == 0 && sources.suggestions == 0 {
        return None;
    }
    let evidence = meetings
        .iter()
        .map(|m| m.evidence())
        .chain(tasks.iter().map(|(task, _)| Evidence {
            kind: EvidenceKind::Task,
            id: task.id.clone(),
            parent: None,
            label: title_fact(&task.title),
            at: None,
        }))
        .take(MAX_EVIDENCE)
        .collect();
    let midnight = day.date.checked_add_days(Days::new(1))?;
    Some(Candidate {
        // The day: another time for the brief does not make a second one.
        subject_key: day.date.format("%Y-%m-%d").to_string(),
        facts,
        evidence,
        expires_at: resolve_local(zone, midnight.and_time(NaiveTime::MIN))?,
    })
}
