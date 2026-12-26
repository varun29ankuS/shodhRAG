//! Two things at once: a meeting that overlaps another, or during which a task is due. Only
//! what was not so before is said ([`super::Notices`] keeps what it found the first time it
//! looked at a calendar to itself). Rules only.

use std::collections::BTreeSet;

use chrono::{DateTime, NaiveTime, TimeZone, Timelike, Utc};

use super::candidate::{title_fact, Candidate, ClashWith, Evidence, EvidenceKind, Facts};
use super::meetings::{stored_instant, Meeting};
use crate::calendar_store::{is_closed, CalendarData};

/// The user's own calendar, among the calendars a clash is between.
pub(crate) const OWN: &str = "own";

/// A clash, and the calendars it is between.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Clash {
    pub candidate: Candidate,
    pub calendars: BTreeSet<String>,
}

fn calendar_of(meeting: &Meeting) -> String {
    meeting.calendar.clone().unwrap_or_else(|| OWN.to_string())
}

/// What a meeting is in a clash's key: a repeating one is the same each week, so two that
/// always overlap are said once.
fn part(meeting: &Meeting) -> String {
    meeting.series.clone().unwrap_or_else(|| meeting.key())
}

fn key(a: String, b: String) -> String {
    let (first, second) = if a <= b { (a, b) } else { (b, a) };
    format!("{first}/{second}")
}

/// Whether two share time. One without a length is a point in it.
fn overlap(a: &Meeting, b: &Meeting) -> bool {
    let (starts, ends) = (a.start.max(b.start), a.end.min(b.end));
    starts < ends
        || (starts == ends && (a.start == a.end) != (b.start == b.end) && starts < a.end.max(b.end))
}

/// A task of the user's with a time to be done by.
struct Timed {
    id: String,
    title: String,
    due: DateTime<Utc>,
}

/// The open tasks due at a time of day. A task due on a day only (also as midnight) is not
/// due during anything.
fn timed_tasks<Z: TimeZone>(data: &CalendarData, zone: &Z) -> Vec<Timed> {
    data.tasks
        .iter()
        .filter(|task| !is_closed(&task.status) && task.owner.is_me())
        .filter_map(|task| {
            let due = stored_instant(task.due_date.as_deref()?, zone)?;
            (due.with_timezone(zone).time().with_second(0) != Some(NaiveTime::MIN)).then(|| Timed {
                id: task.id.clone(),
                title: title_fact(&task.title),
                due,
            })
        })
        .collect()
}

/// What clashes among `meetings` (by start) and the tasks, of what has not begun, each
/// subject once.
pub(crate) fn clashes<Z: TimeZone>(
    meetings: &[Meeting],
    data: &CalendarData,
    now: DateTime<Utc>,
    zone: &Z,
) -> Vec<Clash> {
    let ahead: Vec<&Meeting> = meetings
        .iter()
        .filter(|m| m.busy && m.start > now)
        .collect();
    let tasks = timed_tasks(data, zone);
    let mut out: Vec<Clash> = Vec::new();
    let mut add = |meeting: &Meeting,
                   with: ClashWith,
                   other: String,
                   subject_key: String,
                   evidence: Evidence,
                   calendars: BTreeSet<String>| {
        if out
            .iter()
            .any(|c: &Clash| c.candidate.subject_key == subject_key)
        {
            return;
        }
        out.push(Clash {
            candidate: Candidate {
                subject_key,
                facts: Facts::Clash {
                    title: meeting.title.clone(),
                    starts_at: meeting.start.to_rfc3339(),
                    with,
                    other,
                },
                evidence: vec![meeting.evidence(), evidence],
                expires_at: meeting.start,
            },
            calendars,
        });
    };
    for (i, meeting) in ahead.iter().enumerate() {
        let later = ahead[i + 1..]
            .iter()
            .take_while(|other| other.start <= meeting.end);
        for other in later.filter(|other| overlap(meeting, other)) {
            add(
                meeting,
                ClashWith::Meeting,
                other.title.clone(),
                key(part(meeting), part(other)),
                other.evidence(),
                BTreeSet::from([calendar_of(meeting), calendar_of(other)]),
            );
        }
        for task in &tasks {
            if task.due < meeting.start || task.due >= meeting.end {
                continue;
            }
            add(
                meeting,
                ClashWith::Task,
                task.title.clone(),
                key(
                    part(meeting),
                    format!("{}@{}", task.id, task.due.timestamp()),
                ),
                Evidence {
                    kind: EvidenceKind::Task,
                    id: task.id.clone(),
                    parent: None,
                    label: task.title.clone(),
                    at: Some(task.due.to_rfc3339()),
                },
                BTreeSet::from([calendar_of(meeting), OWN.to_string()]),
            );
        }
    }
    out
}
