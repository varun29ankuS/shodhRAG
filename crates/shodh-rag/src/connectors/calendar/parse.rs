//! An iCalendar file as series of events.
//!
//! One series is everything the file says under one UID: the event (with its repeat rule)
//! and the occurrences that were moved, changed or cancelled on their own.

use std::collections::HashMap;
use std::sync::Arc;

use calcard::common::PartialDateTime;
use calcard::icalendar::{
    ICalendar, ICalendarComponent, ICalendarComponentType, ICalendarDuration, ICalendarEntry,
    ICalendarFrequency, ICalendarParameterName, ICalendarParameterValue, ICalendarPeriod,
    ICalendarProperty, ICalendarRecurrenceRule, ICalendarStatus, ICalendarTransparency,
    ICalendarValue, Uri,
};
use chrono::{DateTime, Duration, FixedOffset, Month, NaiveDate, NaiveDateTime, NaiveTime};
use rrule::{Frequency, NWeekday, RRule, Tz as RuleTz, Unvalidated};

use super::expand::repeats;
use super::zone::{DefinedZone, Zone};
use crate::harness::web::html::html_to_text;

/// Longest title and place kept, in characters.
const MAX_LINE: usize = 300;
/// Longest description kept, in characters.
const MAX_DESCRIPTION: usize = 8_000;
/// People named per event.
const MAX_PEOPLE: usize = 50;
/// Zone changes worked out per rule of a zone the file defines (files start them in 1601).
const MAX_ZONE_CHANGES: usize = 1_000;
/// Zone changes are worked out up to this year.
const LAST_ZONE_YEAR: i32 = 2100;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("The calendar file is damaged or incomplete.")]
pub struct Unreadable;

/// A calendar file, read.
#[derive(Debug, Clone, Default)]
pub struct Calendar {
    /// What the calendar calls itself.
    pub name: Option<String>,
    pub(super) series: Vec<Series>,
    /// Events left out, and repeat rules that could not be followed (their first occurrence
    /// is still there).
    pub unread: usize,
}

/// Everything the file says about one event.
#[derive(Debug, Clone)]
pub(super) struct Series {
    pub uid: String,
    pub main: Option<Main>,
    pub changes: Vec<Change>,
}

#[derive(Debug, Clone)]
pub(super) struct Main {
    pub start: Start,
    pub length: Length,
    pub details: Arc<Details>,
    /// Repeat rules in the event's own wall time, written as if it were UTC.
    pub rules: Vec<RRule<Unvalidated>>,
    pub extra: Vec<(Start, Option<Length>)>,
    pub excluded: Vec<Start>,
}

/// One occurrence that differs from the rest of its series.
#[derive(Debug, Clone)]
pub(super) struct Change {
    /// When the occurrence would have started.
    pub original: Start,
    pub start: Start,
    pub length: Length,
    pub details: Arc<Details>,
    pub cancelled: bool,
    /// The change also holds for every later occurrence.
    pub onwards: bool,
    sequence: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) enum Start {
    Day(NaiveDate),
    At(NaiveDateTime, Zone),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Length {
    /// Whole days.
    Days(i64),
    /// Elapsed time.
    Exact(Duration),
    /// Days on the calendar, then elapsed time (`P1DT2H`).
    Nominal(i64, Duration),
}

/// What an event says. All of it is outside text.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Details {
    pub title: String,
    pub place: String,
    pub description: String,
    /// A video call or a page, `https` only.
    pub link: Option<String>,
    pub people: Vec<String>,
    /// The time is taken. An event can say it leaves the time free.
    pub busy: bool,
    pub tentative: bool,
}

struct Event {
    uid: Option<String>,
    sequence: i64,
    cancelled: bool,
    original: Option<(Start, bool)>,
    main: Main,
    unread_rules: usize,
}

/// Read a calendar file.
pub fn parse(text: &str) -> Result<Calendar, Unreadable> {
    // The parser forgives a missing end; here it means the download was cut short, and the
    // events after the cut would seem to be gone.
    let text = text.trim_start_matches('\u{feff}').trim();
    let last = text.lines().next_back().unwrap_or_default().trim();
    if !last.eq_ignore_ascii_case("END:VCALENDAR") {
        return Err(Unreadable);
    }
    let file = ICalendar::parse(text).map_err(|_| Unreadable)?;
    let zones = zones(&file);
    let mut calendar = Calendar {
        name: file.components.first().and_then(calendar_name),
        ..Calendar::default()
    };
    let mut order: Vec<String> = Vec::new();
    let mut by_uid: HashMap<String, Vec<Event>> = HashMap::new();
    for (index, component) in file.components.iter().enumerate() {
        if component.component_type != ICalendarComponentType::VEvent {
            continue;
        }
        let Some(event) = event(component, &zones) else {
            calendar.unread += 1;
            continue;
        };
        calendar.unread += event.unread_rules;
        // An event without a UID is a series of its own.
        let uid = event.uid.clone().unwrap_or_else(|| format!("\u{0}{index}"));
        let events = by_uid.entry(uid.clone()).or_default();
        if events.is_empty() {
            order.push(uid);
        }
        events.push(event);
    }
    for uid in order {
        if let Some(events) = by_uid.remove(&uid) {
            series(uid, events, &mut calendar.series);
        }
    }
    Ok(calendar)
}

/// The events of one UID as series: the newest version of the event and of each change.
fn series(uid: String, events: Vec<Event>, out: &mut Vec<Series>) {
    let (changed, mains): (Vec<Event>, Vec<Event>) =
        events.into_iter().partition(|e| e.original.is_some());
    let mut changes: Vec<Change> = Vec::new();
    for event in changed {
        let Some((original, onwards)) = event.original else {
            continue;
        };
        let change = Change {
            original,
            start: event.main.start,
            length: event.main.length,
            details: event.main.details,
            cancelled: event.cancelled,
            onwards,
            sequence: event.sequence,
        };
        match changes.iter_mut().find(|c| c.original == change.original) {
            Some(held) if held.sequence <= change.sequence => *held = change,
            Some(_) => {}
            None => changes.push(change),
        }
    }
    let newest = mains.iter().map(|e| e.sequence).max();
    let mut mains: Vec<Event> = mains
        .into_iter()
        .filter(|e| Some(e.sequence) == newest)
        .collect();
    // A repeated copy of the same event counts once; some files give different events one
    // UID, and each of those is kept.
    let mut kept: Vec<Event> = Vec::new();
    for event in mains.drain(..) {
        match kept.iter_mut().find(|k| k.main.start == event.main.start) {
            Some(held) => *held = event,
            None => kept.push(event),
        }
    }
    let had_main = !kept.is_empty();
    kept.retain(|e| !e.cancelled);
    if had_main && kept.is_empty() {
        // The whole series was cancelled.
        return;
    }
    let mut kept = kept.into_iter().map(|e| e.main);
    out.push(Series {
        uid: uid.clone(),
        main: kept.next(),
        changes,
    });
    out.extend(kept.map(|main| Series {
        uid: uid.clone(),
        main: Some(main),
        changes: Vec::new(),
    }));
}

fn calendar_name(root: &ICalendarComponent) -> Option<String> {
    root.entries
        .iter()
        .filter(|e| match &e.name {
            ICalendarProperty::Name => true,
            ICalendarProperty::Other(name) => name.eq_ignore_ascii_case("X-WR-CALNAME"),
            _ => false,
        })
        .find_map(text_of)
        .map(|name| line(&name))
        .filter(|name| !name.is_empty())
}

fn event(component: &ICalendarComponent, zones: &HashMap<String, Zone>) -> Option<Event> {
    let mut uid = None;
    let mut sequence = 0;
    let mut cancelled = false;
    let mut original = None;
    let mut start = None;
    let mut end = None;
    let mut duration = None;
    let mut marked_all_day = false;
    let mut rules = Vec::new();
    let mut extra = Vec::new();
    let mut excluded = Vec::new();
    let mut unread_rules = 0;
    let mut details = Details {
        busy: true,
        ..Details::default()
    };
    let mut call = None;

    for entry in &component.entries {
        match &entry.name {
            ICalendarProperty::Uid => uid = text_of(entry).filter(|u| !u.is_empty()),
            ICalendarProperty::Sequence => {
                if let Some(ICalendarValue::Integer(n)) = entry.values.first() {
                    sequence = *n;
                }
            }
            ICalendarProperty::Status => match entry.values.first() {
                Some(ICalendarValue::Status(ICalendarStatus::Cancelled)) => cancelled = true,
                Some(ICalendarValue::Status(ICalendarStatus::Tentative)) => {
                    details.tentative = true;
                }
                _ => {}
            },
            ICalendarProperty::Transp => {
                if let Some(ICalendarValue::Transparency(ICalendarTransparency::Transparent)) =
                    entry.values.first()
                {
                    details.busy = false;
                }
            }
            ICalendarProperty::Dtstart => start = times(entry, zones).into_iter().next(),
            ICalendarProperty::Dtend => end = times(entry, zones).into_iter().next(),
            ICalendarProperty::Duration => {
                if let Some(ICalendarValue::Duration(d)) = entry.values.first() {
                    duration = Some(nominal(d));
                }
            }
            ICalendarProperty::RecurrenceId => {
                let onwards = entry
                    .params
                    .iter()
                    .any(|p| p.name == ICalendarParameterName::Range);
                original = times(entry, zones)
                    .into_iter()
                    .next()
                    .map(|start| (start, onwards));
            }
            ICalendarProperty::Rrule => rules.extend(entry.values.iter().cloned()),
            ICalendarProperty::Rdate => {
                extra.extend(times(entry, zones).into_iter().map(|start| (start, None)));
                extra.extend(periods(entry, zones));
            }
            ICalendarProperty::Exdate => excluded.extend(times(entry, zones)),
            ICalendarProperty::Summary => {
                details.title = text_of(entry).map_or_else(String::new, |t| line(&t))
            }
            ICalendarProperty::Location => {
                details.place = text_of(entry).map_or_else(String::new, |t| line(&t))
            }
            ICalendarProperty::Description => {
                details.description = text_of(entry).map_or_else(String::new, |t| paragraphs(&t));
            }
            ICalendarProperty::Url | ICalendarProperty::Conference => {
                details.link = details.link.take().or_else(|| web_link(entry));
            }
            ICalendarProperty::Organizer | ICalendarProperty::Attendee => {
                if let Some(name) = person(entry) {
                    if details.people.len() < MAX_PEOPLE && !details.people.contains(&name) {
                        details.people.push(name);
                    }
                }
            }
            ICalendarProperty::Other(name) => match name.to_ascii_uppercase().as_str() {
                "X-GOOGLE-CONFERENCE" | "X-MICROSOFT-SKYPETEAMSMEETINGURL" => {
                    call = web_link(entry);
                }
                "X-MICROSOFT-CDO-ALLDAYEVENT" => {
                    marked_all_day = text_of(entry).is_some_and(|t| t.eq_ignore_ascii_case("true"));
                }
                "X-MICROSOFT-CDO-BUSYSTATUS" => match text_of(entry) {
                    Some(t) if t.eq_ignore_ascii_case("free") => details.busy = false,
                    Some(t) if t.eq_ignore_ascii_case("tentative") => details.tentative = true,
                    _ => {}
                },
                _ => {}
            },
            _ => {}
        }
    }
    details.link = call.or(details.link);

    let mut start = start.or_else(|| original.as_ref().map(|(start, _)| start.clone()))?;
    let mut length = match (duration, &start) {
        (Some((days, time)), Start::Day(_)) => Length::Days((days + time.num_days()).max(1)),
        (Some((0, time)), Start::At(..)) => Length::Exact(time),
        (Some((days, time)), Start::At(..)) => Length::Nominal(days, time),
        (None, _) => between(&start, end.as_ref()),
    };
    // Outlook writes some all-day events as midnight to midnight and says so on the side.
    if marked_all_day {
        if let (Start::At(at, _), Length::Exact(time)) = (&start, length) {
            // A clock change makes one of the days 23 or 25 hours long.
            let days = (time + Duration::hours(1)).num_days();
            let whole = (time - Duration::days(days)).num_minutes().abs() <= 60;
            if at.time() == NaiveTime::MIN && days >= 1 && whole {
                start = Start::Day(at.date());
                length = Length::Days(days);
            }
        }
    }

    let mut followed = Vec::new();
    for value in &rules {
        let rule = match value {
            ICalendarValue::RecurrenceRule(rule) => repeat_rule(rule, &start),
            _ => None,
        };
        match rule {
            Some(rule) => followed.push(rule),
            None => unread_rules += 1,
        }
    }
    Some(Event {
        uid,
        sequence,
        cancelled,
        original,
        main: Main {
            start,
            length,
            details: Arc::new(details),
            rules: followed,
            extra,
            excluded,
        },
        unread_rules,
    })
}

/// The length of an event from its start and end.
fn between(start: &Start, end: Option<&Start>) -> Length {
    match (start, end) {
        (Start::Day(first), Some(Start::Day(end))) => {
            Length::Days((*end - *first).num_days().max(1))
        }
        (Start::Day(first), Some(Start::At(end, _))) => {
            Length::Days((end.date() - *first).num_days().max(1))
        }
        (Start::Day(_), None) => Length::Days(1),
        (Start::At(..), None) => Length::Exact(Duration::zero()),
        (Start::At(start, zone), Some(end)) => {
            let (end, end_zone) = match end {
                Start::Day(day) => (day.and_time(NaiveTime::MIN), zone),
                Start::At(end, end_zone) => (*end, end_zone),
            };
            // Floating times on both sides differ by their wall time.
            let utc = &chrono::Utc;
            let time = end_zone.to_utc(end, utc) - zone.to_utc(*start, utc);
            Length::Exact(time.max(Duration::zero()))
        }
    }
}

fn nominal(d: &ICalendarDuration) -> (i64, Duration) {
    if d.neg {
        return (0, Duration::zero());
    }
    let days = i64::from(d.weeks) * 7 + i64::from(d.days);
    let time = Duration::seconds(
        i64::from(d.hours) * 3_600 + i64::from(d.minutes) * 60 + i64::from(d.seconds),
    );
    (days, time)
}

/// A repeat rule in the event's own wall time. `None` when it cannot be followed.
fn repeat_rule(rule: &ICalendarRecurrenceRule, start: &Start) -> Option<RRule<Unvalidated>> {
    // Only the ordinary calendar; a rule that skips differently has other dates.
    let gregorian = rule
        .rscale
        .as_ref()
        .is_none_or(|scale| *scale == calcard::common::CalendarScale::Gregorian);
    if !gregorian || rule.skip.is_some() || rule.bymonth.iter().any(|m| m.is_leap()) {
        return None;
    }
    let frequency = match rule.freq {
        ICalendarFrequency::Yearly => Frequency::Yearly,
        ICalendarFrequency::Monthly => Frequency::Monthly,
        ICalendarFrequency::Weekly => Frequency::Weekly,
        ICalendarFrequency::Daily => Frequency::Daily,
        ICalendarFrequency::Hourly => Frequency::Hourly,
        ICalendarFrequency::Minutely => Frequency::Minutely,
        ICalendarFrequency::Secondly => Frequency::Secondly,
    };
    let months = rule
        .bymonth
        .iter()
        .map(|m| Month::try_from(m.month()).ok())
        .collect::<Option<Vec<_>>>()?;
    let mut out = RRule::new(frequency)
        .interval(rule.interval.unwrap_or(1).max(1))
        .by_second(rule.bysecond.clone())
        .by_minute(rule.byminute.clone())
        .by_hour(rule.byhour.clone())
        .by_month_day(rule.bymonthday.clone())
        .by_year_day(rule.byyearday.clone())
        .by_week_no(rule.byweekno.clone())
        .by_set_pos(rule.bysetpos.clone())
        .by_month(&months)
        .by_weekday(
            rule.byday
                .iter()
                .map(|day| NWeekday::new(day.ordwk, day.weekday.into()))
                .collect(),
        );
    if let Some(day) = rule.wkst {
        out = out.week_start(day.into());
    }
    if let Some(count) = rule.count {
        out = out.count(count);
    }
    if let Some(until) = &rule.until {
        out = out.until(
            until_local(until, start)?
                .and_utc()
                .with_timezone(&RuleTz::UTC),
        );
    }
    // Checked now, so a rule nobody can follow is counted once and not met again.
    repeats(&out, start.wall()).then_some(out)
}

/// A rule's last moment in the event's own wall time. A day counts to its end.
fn until_local(until: &PartialDateTime, start: &Start) -> Option<NaiveDateTime> {
    let (date, time) = parts(until)?;
    let end_of_day = date.and_hms_opt(23, 59, 59)?;
    match (start, time) {
        (Start::Day(_), _) | (_, None) => Some(end_of_day),
        (Start::At(_, zone), Some(time)) => {
            let at = date.and_time(time);
            match offset(until) {
                Some(offset) => {
                    let utc = (at - Duration::seconds(offset.local_minus_utc().into())).and_utc();
                    Some(match zone {
                        // Local time everywhere: the wall time as written.
                        Zone::Floating | Zone::Unknown => at,
                        _ => zone.to_local(utc, &chrono::Utc),
                    })
                }
                None => Some(at),
            }
        }
    }
}

impl Start {
    /// The date and time as written.
    pub fn wall(&self) -> NaiveDateTime {
        match self {
            Self::Day(day) => day.and_time(NaiveTime::MIN),
            Self::At(at, _) => *at,
        }
    }

    /// The same kind of start (day, or time in the same zone) at another wall time.
    pub fn at_wall(&self, wall: NaiveDateTime) -> Self {
        match self {
            Self::Day(_) => Self::Day(wall.date()),
            Self::At(_, zone) => Self::At(wall, zone.clone()),
        }
    }
}

/// The zones a file defines, by the name it gives them.
fn zones(file: &ICalendar) -> HashMap<String, Zone> {
    file.components
        .iter()
        .filter(|c| c.component_type == ICalendarComponentType::VTimezone)
        .filter_map(|component| {
            let name = component
                .entries
                .iter()
                .find(|e| e.name == ICalendarProperty::Tzid)
                .and_then(text_of)?;
            let known = component.timezone().and_then(|(_, tz)| Zone::of_known(tz));
            let zone = known.or_else(|| defined(file, component))?;
            Some((name, zone))
        })
        .collect()
}

/// A zone from the file's own rules for it.
fn defined(file: &ICalendar, zone: &ICalendarComponent) -> Option<Zone> {
    let mut onsets = Vec::new();
    for id in &zone.component_ids {
        let Some(part) = file.components.get(*id as usize) else {
            continue;
        };
        if !matches!(
            part.component_type,
            ICalendarComponentType::Standard | ICalendarComponentType::Daylight
        ) {
            continue;
        }
        let value = |name: ICalendarProperty| {
            part.entries
                .iter()
                .find(|e| e.name == name)
                .and_then(|e| e.values.first())
                .and_then(|v| v.as_partial_date_time())
        };
        let seconds = |name| value(name).and_then(offset).map(|o| o.local_minus_utc());
        let (Some(from), Some(to)) = (
            seconds(ICalendarProperty::Tzoffsetfrom),
            seconds(ICalendarProperty::Tzoffsetto),
        ) else {
            continue;
        };
        let Some((date, time)) = value(ICalendarProperty::Dtstart).and_then(parts) else {
            continue;
        };
        let first = date.and_time(time.unwrap_or(NaiveTime::MIN));
        // A change's time is written in the offset before it.
        let written = Start::At(first, Zone::Fixed(FixedOffset::east_opt(from)?));
        onsets.push((first, from, to));
        for entry in &part.entries {
            match &entry.name {
                ICalendarProperty::Rrule => {
                    let Some(ICalendarValue::RecurrenceRule(rule)) = entry.values.first() else {
                        continue;
                    };
                    let Some(rule) = repeat_rule(rule, &written) else {
                        continue;
                    };
                    let Ok(set) = rule.build(first.and_utc().with_timezone(&RuleTz::UTC)) else {
                        continue;
                    };
                    onsets.extend(
                        (&set.limit())
                            .into_iter()
                            .take(MAX_ZONE_CHANGES)
                            .map(|at| at.naive_utc())
                            .take_while(|at| {
                                at.date()
                                    <= NaiveDate::from_ymd_opt(LAST_ZONE_YEAR, 1, 1)
                                        .unwrap_or(NaiveDate::MAX)
                            })
                            .map(|at| (at, from, to)),
                    );
                }
                ICalendarProperty::Rdate => onsets.extend(
                    entry
                        .values
                        .iter()
                        .filter_map(|v| v.as_partial_date_time())
                        .filter_map(parts)
                        .map(|(date, time)| {
                            (date.and_time(time.unwrap_or(NaiveTime::MIN)), from, to)
                        }),
                ),
                _ => {}
            }
        }
    }
    DefinedZone::new(onsets).map(|zone| Zone::Defined(Arc::new(zone)))
}

/// The dates or times of a property, in the zone it names.
fn times(entry: &ICalendarEntry, zones: &HashMap<String, Zone>) -> Vec<Start> {
    let named = named_zone(entry, zones);
    entry
        .values
        .iter()
        .filter_map(|v| v.as_partial_date_time())
        .filter_map(|value| start_of(value, &named))
        .collect()
}

fn periods(entry: &ICalendarEntry, zones: &HashMap<String, Zone>) -> Vec<(Start, Option<Length>)> {
    let named = named_zone(entry, zones);
    entry
        .values
        .iter()
        .filter_map(|value| match value {
            ICalendarValue::Period(ICalendarPeriod::Range { start, end }) => {
                let start = start_of(start, &named)?;
                let length = between(&start, start_of(end, &named).as_ref());
                Some((start, Some(length)))
            }
            ICalendarValue::Period(ICalendarPeriod::Duration { start, duration }) => {
                let (days, time) = nominal(duration);
                Some((start_of(start, &named)?, Some(Length::Nominal(days, time))))
            }
            _ => None,
        })
        .collect()
}

fn named_zone(entry: &ICalendarEntry, zones: &HashMap<String, Zone>) -> Zone {
    match entry.tz_id() {
        Some(name) => zones
            .get(name)
            .cloned()
            .or_else(|| Zone::of_name(name))
            .unwrap_or(Zone::Unknown),
        None => Zone::Floating,
    }
}

fn start_of(value: &PartialDateTime, named: &Zone) -> Option<Start> {
    let (date, time) = parts(value)?;
    let Some(time) = time else {
        return Some(Start::Day(date));
    };
    let zone = match offset(value) {
        Some(offset) if offset.local_minus_utc() == 0 => Zone::UTC,
        Some(offset) => Zone::Fixed(offset),
        None => named.clone(),
    };
    Some(Start::At(date.and_time(time), zone))
}

fn parts(value: &PartialDateTime) -> Option<(NaiveDate, Option<NaiveTime>)> {
    let date = NaiveDate::from_ymd_opt(
        i32::from(value.year?),
        u32::from(value.month?),
        u32::from(value.day?),
    )?;
    let time = match value.hour {
        // A leap second (60) is the last ordinary one.
        Some(hour) => Some(NaiveTime::from_hms_opt(
            u32::from(hour),
            u32::from(value.minute.unwrap_or(0)),
            u32::from(value.second.unwrap_or(0)).min(59),
        )?),
        None => None,
    };
    Some((date, time))
}

/// The offset written with a value (`Z`, or a zone's `+0530`).
fn offset(value: &PartialDateTime) -> Option<FixedOffset> {
    let hours = i32::from(value.tz_hour?);
    let seconds = hours * 3_600 + i32::from(value.tz_minute.unwrap_or(0)) * 60;
    FixedOffset::east_opt(if value.tz_minus { -seconds } else { seconds })
}

fn text_of(entry: &ICalendarEntry) -> Option<String> {
    match entry.values.first()? {
        ICalendarValue::Text(text) => Some(text.clone()),
        ICalendarValue::Uri(Uri::Location(uri)) => Some(uri.clone()),
        ICalendarValue::Boolean(value) => Some(value.to_string()),
        ICalendarValue::Integer(value) => Some(value.to_string()),
        _ => None,
    }
}

fn web_link(entry: &ICalendarEntry) -> Option<String> {
    let url = url::Url::parse(text_of(entry)?.trim()).ok()?;
    (url.scheme() == "https" && url.as_str().len() <= 2_048).then(|| url.to_string())
}

/// The name of a person invited, or their address when that is all there is.
fn person(entry: &ICalendarEntry) -> Option<String> {
    let named = entry
        .params
        .iter()
        .find(|p| p.name == ICalendarParameterName::Cn)
        .and_then(|p| match &p.value {
            ICalendarParameterValue::Text(name) => Some(name.clone()),
            _ => None,
        });
    let name = named.or_else(|| {
        let address = text_of(entry)?;
        let at = address.to_ascii_lowercase().starts_with("mailto:");
        Some(if at {
            address[7..].to_string()
        } else {
            address
        })
    })?;
    Some(line(&name)).filter(|n| !n.is_empty())
}

/// `text` without characters that hide or reorder what is written.
fn visible(text: &str) -> String {
    text.chars()
        .filter(|c| {
            (!c.is_control() || *c == '\n' || *c == '\t')
                && !matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')
        })
        .collect()
}

fn cut(text: String, max: usize) -> String {
    if text.chars().count() <= max {
        return text;
    }
    let mut short: String = text.chars().take(max).collect();
    short.push('…');
    short
}

/// One line of plain text.
fn line(text: &str) -> String {
    let words: Vec<&str> = text.split_whitespace().collect();
    cut(visible(&words.join(" ")), MAX_LINE)
}

/// Plain paragraphs. Google writes descriptions as HTML.
fn paragraphs(text: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let html = [
        "<br", "<p>", "<p ", "<a ", "<div", "<ul", "<ol", "<b>", "<i>", "<span", "<html",
    ]
    .iter()
    .any(|tag| lower.contains(tag));
    let plain = if html {
        // Line breaks written beside the markup are breaks too.
        html_to_text(&text.replace('\n', "<br>"))
    } else {
        text.trim().to_string()
    };
    cut(visible(&plain), MAX_DESCRIPTION)
}

/// `wall` as the crate that steps through rules wants it.
pub(super) fn rule_time(wall: NaiveDateTime) -> DateTime<RuleTz> {
    wall.and_utc().with_timezone(&RuleTz::UTC)
}
