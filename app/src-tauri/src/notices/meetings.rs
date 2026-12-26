//! The user's meetings, from their own calendar and from the linked ones, on one clock.

use chrono::{DateTime, TimeZone, Utc};
use shodh_rag::engine::clock::resolve_local;

use super::candidate::{title_fact, Evidence, EvidenceKind};
use crate::calendar_store::{parse_moment, CalendarEvent, Moment};
use crate::connectors::calendar::LinkedEvent;

/// An event with a time. One that lasts whole days is a holiday or a trip, not a meeting,
/// and is not among them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Meeting {
    pub id: String,
    /// The linked calendar it is from; none for the user's own.
    pub calendar: Option<String>,
    pub title: String,
    pub start: DateTime<Utc>,
    pub end: DateTime<Utc>,
    /// The person's time is taken (a linked calendar can say it is not).
    pub busy: bool,
    /// For a repeating one, what is the same each time.
    pub series: Option<String>,
}

impl Meeting {
    /// The user's own event; `None` for whole days and for a time that cannot be read.
    pub fn own<Z: TimeZone>(event: &CalendarEvent, zone: &Z) -> Option<Self> {
        if event.all_day {
            return None;
        }
        let start = stored_instant(&event.start_time, zone)?;
        let end = event
            .end_time
            .as_deref()
            .and_then(|end| stored_instant(end, zone))
            .filter(|end| *end >= start)
            .unwrap_or(start);
        Some(Self {
            id: event.id.clone(),
            calendar: None,
            title: title_fact(&event.title),
            start,
            end,
            busy: true,
            series: None,
        })
    }

    pub fn linked(event: &LinkedEvent) -> Option<Self> {
        (!event.event.all_day).then(|| Self {
            id: event.event.id.clone(),
            calendar: Some(event.calendar_id.clone()),
            title: title_fact(&event.event.title),
            start: event.span.0,
            end: event.span.1,
            busy: event.event.busy,
            series: event
                .event
                .repeats
                .then(|| format!("series:{}", event.event.series)),
        })
    }

    /// Whether `other` is this meeting, seen in another calendar.
    pub fn is_same(&self, other: &Self) -> bool {
        self.start == other.start && self.end == other.end && self.title == other.title
    }

    /// The meeting at its time: a repeating one is another subject each time.
    pub fn key(&self) -> String {
        format!("{}@{}", self.id, self.start.timestamp())
    }

    pub fn evidence(&self) -> Evidence {
        Evidence {
            kind: EvidenceKind::Event,
            id: self.id.clone(),
            parent: self.calendar.clone(),
            label: self.title.clone(),
            at: Some(self.start.to_rfc3339()),
        }
    }
}

/// The instant of a stored date and time: an instant, or the time on the clock in `zone`.
/// `None` for a date alone.
pub(crate) fn stored_instant<Z: TimeZone>(value: &str, zone: &Z) -> Option<DateTime<Utc>> {
    if let Ok(at) = DateTime::parse_from_rfc3339(value.trim()) {
        return Some(at.with_timezone(&Utc));
    }
    match parse_moment(value)? {
        Moment::DateTime(at) => resolve_local(zone, at),
        Moment::Date(_) => None,
    }
}

/// All of them by start, each meeting once although two calendars have it.
pub(crate) fn gather(mut meetings: Vec<Meeting>) -> Vec<Meeting> {
    // The user's own first: it can be opened.
    meetings.sort_by(|a, b| {
        (a.start, a.end, &a.calendar, &a.id).cmp(&(b.start, b.end, &b.calendar, &b.id))
    });
    let mut out: Vec<Meeting> = Vec::with_capacity(meetings.len());
    for meeting in meetings {
        if !out.iter().rev().any(|seen| seen.is_same(&meeting)) {
            out.push(meeting);
        }
    }
    out
}
