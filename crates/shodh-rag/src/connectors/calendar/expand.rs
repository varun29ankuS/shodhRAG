//! Which occurrences of a calendar's events fall in a window of time.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Instant;

use chrono::{DateTime, Duration, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Utc};
use rrule::{Frequency, RRule, Unvalidated};
use sha2::{Digest, Sha256};

use super::parse::{rule_time, Calendar, Change, Details, Length, Main, Series, Start};
use super::zone::{resolve, Zone};

/// Steps through one series' rules per window: some 50 years of a daily event that has to be
/// counted from its start.
const MAX_STEPS_PER_SERIES: usize = 20_000;
/// Occurrences given per window.
const MAX_OCCURRENCES: usize = 20_000;
/// Longest a window may take to work out, whatever a feed contains.
const MAX_TIME: std::time::Duration = std::time::Duration::from_secs(3);

/// The start or end of an occurrence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Moment {
    /// A whole day, the same date for everyone.
    Day(NaiveDate),
    At(DateTime<Utc>),
}

impl Moment {
    /// The instant, a day being its midnight for the person looking.
    pub fn instant<V: TimeZone>(&self, viewer: &V) -> DateTime<Utc> {
        match self {
            Self::Day(day) => resolve(viewer, day.and_time(NaiveTime::MIN)),
            Self::At(at) => *at,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Occurrence {
    /// The same for the same occurrence each time the feed is read, even when it moves.
    pub id: String,
    /// The same for every occurrence of a repeating event.
    pub series: String,
    pub start: Moment,
    /// Exclusive: an event on one whole day ends on the next.
    pub end: Moment,
    pub details: Arc<Details>,
    pub repeats: bool,
    /// The file names a zone nobody can place; the time is read as local time.
    pub zone_unknown: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Window {
    /// By start.
    pub occurrences: Vec<Occurrence>,
    /// False when a limit was reached and events may be missing.
    pub complete: bool,
}

/// The occurrences of `calendar` that overlap `from..to`, for a person whose own zone is
/// `viewer`.
pub fn expand<V: TimeZone>(
    calendar: &Calendar,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
    viewer: &V,
) -> Window {
    let began = Instant::now();
    let mut window = Window {
        occurrences: Vec::new(),
        complete: true,
    };
    for series in &calendar.series {
        if began.elapsed() > MAX_TIME || window.occurrences.len() >= MAX_OCCURRENCES {
            window.complete = false;
            break;
        }
        let mut pass = Pass {
            series,
            from,
            to,
            viewer,
            window: &mut window,
        };
        pass.run();
    }
    window.occurrences.truncate(MAX_OCCURRENCES);
    window.occurrences.sort_by_cached_key(|o| {
        (
            o.start.instant(viewer),
            matches!(o.start, Moment::At(_)),
            o.id.clone(),
        )
    });
    window
}

/// Busy stretches as the fewest that cover the same time, by start.
pub fn merge_busy(
    mut busy: Vec<(DateTime<Utc>, DateTime<Utc>)>,
) -> Vec<(DateTime<Utc>, DateTime<Utc>)> {
    busy.retain(|(start, end)| start < end);
    busy.sort_unstable();
    let mut merged: Vec<(DateTime<Utc>, DateTime<Utc>)> = Vec::new();
    for (start, end) in busy {
        match merged.last_mut() {
            Some(last) if start <= last.1 => last.1 = last.1.max(end),
            _ => merged.push((start, end)),
        }
    }
    merged
}

/// Whether `rule` can be stepped through from `start`. One that ended before the event
/// begins is a rule that adds nothing, not a bad one.
pub(super) fn repeats(rule: &RRule<Unvalidated>, start: NaiveDateTime) -> bool {
    ended_before(rule, start) || rule.clone().validate(rule_time(start)).is_ok()
}

fn ended_before(rule: &RRule<Unvalidated>, at: NaiveDateTime) -> bool {
    rule.get_until().is_some_and(|until| until.naive_utc() < at)
}

/// Occurrences to look up by when they start: by instant, and by date for a file that writes
/// one side as a day and the other as a time.
#[derive(Default)]
struct Marks {
    instants: HashSet<DateTime<Utc>>,
    days: HashSet<NaiveDate>,
    dates_of_instants: HashSet<NaiveDate>,
}

impl Marks {
    fn new<'a, V: TimeZone>(starts: impl Iterator<Item = &'a Start>, viewer: &V) -> Self {
        let mut marks = Self::default();
        for start in starts {
            match start {
                Start::Day(day) => {
                    marks.days.insert(*day);
                }
                Start::At(at, zone) => {
                    marks.instants.insert(zone.to_utc(*at, viewer));
                    marks.dates_of_instants.insert(at.date());
                }
            }
        }
        marks
    }

    fn has<V: TimeZone>(&self, start: &Start, viewer: &V) -> bool {
        match start {
            Start::Day(day) => self.days.contains(day) || self.dates_of_instants.contains(day),
            Start::At(at, zone) => {
                self.instants.contains(&zone.to_utc(*at, viewer)) || self.days.contains(&at.date())
            }
        }
    }
}

struct Pass<'a, V: TimeZone> {
    series: &'a Series,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
    viewer: &'a V,
    window: &'a mut Window,
}

impl<V: TimeZone> Pass<'_, V> {
    fn run(&mut self) {
        let series = self.series;
        // Changed occurrences come from their own words, wherever they moved to.
        for change in series.changes.iter().filter(|c| !c.cancelled) {
            self.add(
                &change.original,
                &change.start,
                change.length,
                &change.details,
                true,
            );
        }
        let Some(main) = &series.main else {
            return;
        };
        let changed = Marks::new(series.changes.iter().map(|c| &c.original), self.viewer);
        let excluded = Marks::new(main.excluded.iter(), self.viewer);
        let mut onwards: Vec<(DateTime<Utc>, &Change)> = series
            .changes
            .iter()
            .filter(|c| c.onwards)
            .map(|c| (self.instant(&c.original), c))
            .collect();
        onwards.sort_by_key(|(at, _)| *at);
        let repeats = !main.rules.is_empty() || !main.extra.is_empty();

        let mut seen: HashSet<DateTime<Utc>> = HashSet::new();
        for (start, length) in self.starts(main, &onwards) {
            let at = self.instant(&start);
            if !seen.insert(at)
                || changed.has(&start, self.viewer)
                || excluded.has(&start, self.viewer)
            {
                continue;
            }
            let after = onwards.partition_point(|(from, _)| *from <= at);
            match after.checked_sub(1).and_then(|i| onwards.get(i)) {
                Some((_, change)) if change.cancelled => {}
                Some((_, change)) => {
                    let moved = change.start.at_wall(
                        self.wall_like(&start, &change.start)
                            + (change.start.wall()
                                - self.wall_like(&change.original, &change.start)),
                    );
                    self.add(&start, &moved, change.length, &change.details, repeats);
                }
                None => self.add(
                    &start,
                    &start,
                    length.unwrap_or(main.length),
                    &main.details,
                    repeats,
                ),
            }
        }
    }

    fn instant(&self, start: &Start) -> DateTime<Utc> {
        match start {
            Start::Day(day) => day.and_time(NaiveTime::MIN).and_utc(),
            Start::At(at, zone) => zone.to_utc(*at, self.viewer),
        }
    }

    /// The wall time of `start` where `like` is.
    fn wall_like(&self, start: &Start, like: &Start) -> NaiveDateTime {
        match (start, like) {
            (Start::At(at, zone), Start::At(_, other)) if zone != other => {
                other.to_local(zone.to_utc(*at, self.viewer), self.viewer)
            }
            _ => start.wall(),
        }
    }

    /// The starts the event and its rules give, near the window. Changed and excluded ones
    /// are still among them.
    fn starts(
        &mut self,
        main: &Main,
        onwards: &[(DateTime<Utc>, &Change)],
    ) -> Vec<(Start, Option<Length>)> {
        // Wall times are at most 14 hours from UTC; two days cover that and a change of
        // clocks. An occurrence that starts earlier can still be going on.
        let margin = Duration::days(2);
        let mut longest = days_of(main.length);
        let mut shift = Duration::zero();
        for (_, change) in onwards {
            longest = longest.max(days_of(change.length));
            shift = shift.max((change.start.wall() - change.original.wall()).abs());
        }
        for (_, length) in &main.extra {
            longest = longest.max(length.map_or(0, days_of));
        }
        let reach = margin + shift;
        let lower = self
            .from
            .naive_utc()
            .checked_sub_signed(reach + Duration::days(longest))
            .unwrap_or(NaiveDateTime::MIN);
        let upper = self
            .to
            .naive_utc()
            .checked_add_signed(reach)
            .unwrap_or(NaiveDateTime::MAX);
        let near = |at: NaiveDateTime| at >= lower && at <= upper;

        // The event itself is always the first occurrence, also when its rule would not
        // give that date.
        let first = main.start.wall();
        let mut starts = Vec::new();
        if near(first) {
            starts.push((main.start.clone(), None));
        }
        for rule in &main.rules {
            let (walls, complete) = follow(rule, first, lower, upper);
            self.window.complete &= complete;
            starts.extend(
                walls
                    .into_iter()
                    .map(|wall| (main.start.at_wall(wall), None)),
            );
        }
        starts.extend(
            main.extra
                .iter()
                .filter(|(start, _)| near(start.wall()))
                .cloned(),
        );
        starts
    }

    fn add(
        &mut self,
        original: &Start,
        start: &Start,
        length: Length,
        details: &Arc<Details>,
        repeats: bool,
    ) {
        let (first, end) = match start {
            Start::Day(day) => {
                let days = match length {
                    Length::Days(days) | Length::Nominal(days, _) => days,
                    Length::Exact(time) => time.num_days(),
                };
                let Some(end) = day.checked_add_signed(Duration::days(days.max(1))) else {
                    return;
                };
                (Moment::Day(*day), Moment::Day(end))
            }
            Start::At(at, zone) => {
                let first = zone.to_utc(*at, self.viewer);
                let end = match length {
                    Length::Exact(time) => first.checked_add_signed(time),
                    Length::Days(days) => at
                        .checked_add_signed(Duration::days(days))
                        .map(|end| zone.to_utc(end, self.viewer)),
                    Length::Nominal(days, time) => at
                        .checked_add_signed(Duration::days(days))
                        .and_then(|end| zone.to_utc(end, self.viewer).checked_add_signed(time)),
                };
                let Some(end) = end else {
                    return;
                };
                (Moment::At(first), Moment::At(end.max(first)))
            }
        };
        let (begins, ends) = (first.instant(self.viewer), end.instant(self.viewer));
        let overlaps =
            begins < self.to && (ends > self.from || (begins == ends && begins >= self.from));
        if !overlaps {
            return;
        }
        self.window.occurrences.push(Occurrence {
            id: self.id(original),
            series: self.series_id(),
            start: first,
            end,
            details: details.clone(),
            repeats,
            zone_unknown: matches!(start, Start::At(_, Zone::Unknown)),
        });
    }

    fn series_id(&self) -> String {
        hex::encode(&Sha256::digest(self.series.uid.as_bytes())[..12])
    }

    fn id(&self, original: &Start) -> String {
        let mut hash = Sha256::new();
        hash.update(self.series.uid.as_bytes());
        hash.update([0]);
        hash.update(match original {
            Start::Day(day) => day.to_string(),
            Start::At(at, Zone::Floating | Zone::Unknown) => at.to_string(),
            Start::At(at, zone) => zone.to_utc(*at, self.viewer).to_rfc3339(),
        });
        hex::encode(&hash.finalize()[..12])
    }
}

fn days_of(length: Length) -> i64 {
    match length {
        Length::Days(days) => days,
        Length::Exact(time) => time.num_days() + 1,
        Length::Nominal(days, time) => days + time.num_days() + 1,
    }
}

/// The wall times `rule` gives between `lower` and `upper`, for an event that first starts at
/// `first`; and whether all of them were found.
fn follow(
    rule: &RRule<Unvalidated>,
    first: NaiveDateTime,
    lower: NaiveDateTime,
    upper: NaiveDateTime,
) -> (Vec<NaiveDateTime>, bool) {
    if first > upper || ended_before(rule, lower.max(first)) {
        return (Vec::new(), true);
    }
    let begin = match rule.get_count() {
        // A count has to be counted from the start.
        Some(_) => first,
        None => skip_ahead(rule, first, lower),
    };
    if ended_before(rule, begin) {
        return (Vec::new(), true);
    }
    let Ok(set) = rule.clone().build(rule_time(begin)) else {
        return (Vec::new(), false);
    };
    let mut found = Vec::new();
    let mut allowed = rule.get_count().unwrap_or(u32::MAX);
    for (step, at) in (&set.limit()).into_iter().enumerate() {
        let at = at.naive_utc();
        if step == 0 && rule.get_count().is_some() && at != first {
            // The event's own start is one of the count, though the rule does not give it.
            allowed = allowed.saturating_sub(1);
        }
        if at > upper || step as u64 >= u64::from(allowed) {
            return (found, true);
        }
        if step >= MAX_STEPS_PER_SERIES {
            return (found, false);
        }
        if at >= lower {
            found.push(at);
        }
    }
    (found, true)
}

/// A later start that gives the same occurrences from `lower` on: a whole number of the
/// rule's own steps after `first`. Rules by month and year are short enough to walk.
fn skip_ahead(
    rule: &RRule<Unvalidated>,
    first: NaiveDateTime,
    lower: NaiveDateTime,
) -> NaiveDateTime {
    let unit = match rule.get_freq() {
        Frequency::Yearly | Frequency::Monthly => return first,
        Frequency::Weekly => 7 * 86_400,
        Frequency::Daily => 86_400,
        Frequency::Hourly => 3_600,
        Frequency::Minutely => 60,
        Frequency::Secondly => 1,
    };
    let step = unit * i64::from(rule.get_interval().max(1));
    let steps = ((lower - first).num_seconds() / step - 1).max(0);
    first
        .checked_add_signed(Duration::seconds(steps * step))
        .unwrap_or(first)
}
