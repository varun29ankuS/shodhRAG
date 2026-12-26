//! Occurrences as the person reading sees them: local dates and times.

use chrono::{DateTime, Duration, NaiveDate, NaiveTime, TimeZone, Utc};
use serde::Serialize;

use super::expand::{Moment, Occurrence};
use super::zone::resolve;

const LOCAL_TIME: &str = "%Y-%m-%dT%H:%M";

/// One occurrence of a linked calendar's event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgendaEvent {
    pub id: String,
    /// The same for every occurrence of a repeating event; for this computer's own use.
    #[serde(skip)]
    pub series: String,
    pub title: String,
    /// `2026-06-01T09:00`, or `2026-06-01` for a whole day.
    pub start: String,
    /// The same way; for whole days the last day, not the day after it.
    pub end: String,
    pub all_day: bool,
    /// The first and last dates it is on.
    pub first_day: NaiveDate,
    pub last_day: NaiveDate,
    pub place: String,
    pub description: String,
    pub link: Option<String>,
    pub people: Vec<String>,
    pub busy: bool,
    pub tentative: bool,
    pub repeats: bool,
    pub zone_unknown: bool,
}

/// `occurrence` in the local time of `viewer`.
pub fn local<V: TimeZone>(occurrence: &Occurrence, viewer: &V) -> AgendaEvent {
    let details = &occurrence.details;
    let (start, end, all_day, first_day, last_day) = match (occurrence.start, occurrence.end) {
        (Moment::Day(first), end) => {
            let last = match end {
                Moment::Day(end) => end.pred_opt().unwrap_or(end),
                Moment::At(end) => end.with_timezone(viewer).date_naive(),
            }
            .max(first);
            (first.to_string(), last.to_string(), true, first, last)
        }
        (Moment::At(start), end) => {
            let starts = start.with_timezone(viewer).naive_local();
            let ends = end.instant(viewer).with_timezone(viewer).naive_local();
            // One that ends at midnight is not on the next day.
            let last = (ends - Duration::seconds(1)).date().max(starts.date());
            (
                starts.format(LOCAL_TIME).to_string(),
                ends.format(LOCAL_TIME).to_string(),
                false,
                starts.date(),
                last,
            )
        }
    };
    AgendaEvent {
        id: occurrence.id.clone(),
        series: occurrence.series.clone(),
        title: details.title.clone(),
        start,
        end,
        all_day,
        first_day,
        last_day,
        place: details.place.clone(),
        description: details.description.clone(),
        link: details.link.clone(),
        people: details.people.clone(),
        busy: details.busy,
        tentative: details.tentative,
        repeats: occurrence.repeats,
        zone_unknown: occurrence.zone_unknown,
    }
}

/// The instants from the start of `first` to the end of `last`, local days of `viewer`.
pub fn days<V: TimeZone>(
    first: NaiveDate,
    last: NaiveDate,
    viewer: &V,
) -> (DateTime<Utc>, DateTime<Utc>) {
    let midnight = |day: NaiveDate| resolve(viewer, day.and_time(NaiveTime::MIN));
    let after = last.max(first).succ_opt().unwrap_or(last);
    (midnight(first), midnight(after))
}
