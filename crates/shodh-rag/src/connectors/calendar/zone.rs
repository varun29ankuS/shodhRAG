//! What a time in a calendar file means.

use std::sync::Arc;

use calcard::common::timezone::Tz as KnownTz;
use chrono::{DateTime, Duration, FixedOffset, NaiveDateTime, Offset, TimeZone, Utc};

/// Longest jump forward looked across when a time does not exist (a zone that skipped a
/// whole day by moving across the date line is the largest there has been).
const LONGEST_GAP_HOURS: i64 = 48;

/// The zone a time was written in.
#[derive(Debug, Clone, PartialEq)]
pub enum Zone {
    Named(chrono_tz::Tz),
    Fixed(FixedOffset),
    /// A zone the file defines itself, under a name nobody else knows.
    Defined(Arc<DefinedZone>),
    /// "Local time, wherever you are".
    Floating,
    /// The file names a zone but nothing says what it is: read as local time, and said so.
    Unknown,
}

impl Zone {
    pub const UTC: Self = Self::Named(chrono_tz::UTC);

    /// The zone of a name: IANA (`Europe/Berlin`), Windows (`W. Europe Standard Time`) and
    /// the common variations on both.
    pub fn of_name(name: &str) -> Option<Self> {
        name.parse::<KnownTz>().ok().and_then(Self::of_known)
    }

    pub(super) fn of_known(tz: KnownTz) -> Option<Self> {
        match tz {
            KnownTz::Tz(tz) => Some(Self::Named(tz)),
            KnownTz::Fixed(offset) => Some(Self::Fixed(offset)),
            KnownTz::Floating => None,
        }
    }

    /// The instant `local` names here. Floating times are read in `viewer`, the zone of the
    /// person looking.
    pub fn to_utc<V: TimeZone>(&self, local: NaiveDateTime, viewer: &V) -> DateTime<Utc> {
        match self {
            Self::Named(tz) => resolve(tz, local),
            Self::Fixed(offset) => resolve(offset, local),
            Self::Defined(zone) => zone.to_utc(local),
            Self::Floating | Self::Unknown => resolve(viewer, local),
        }
    }

    /// The wall time of `instant` here.
    pub fn to_local<V: TimeZone>(&self, instant: DateTime<Utc>, viewer: &V) -> NaiveDateTime {
        match self {
            Self::Named(tz) => instant.with_timezone(tz).naive_local(),
            Self::Fixed(offset) => instant.with_timezone(offset).naive_local(),
            Self::Defined(zone) => {
                instant.naive_utc() + Duration::seconds(zone.offset_at(instant.naive_utc()).into())
            }
            Self::Floating | Self::Unknown => instant.with_timezone(viewer).naive_local(),
        }
    }
}

/// The instant `local` names in `zone`. A time that happens twice (clocks going back) is the
/// first one; a time that is skipped (clocks going forward) keeps the offset from before the
/// change, as RFC 5545 says, so 02:30 becomes 03:30.
pub fn resolve<Z: TimeZone>(zone: &Z, local: NaiveDateTime) -> DateTime<Utc> {
    if let Some(found) = zone.from_local_datetime(&local).earliest() {
        return found.with_timezone(&Utc);
    }
    for hours in 1..=LONGEST_GAP_HOURS {
        let Some(before) = local.checked_sub_signed(Duration::hours(hours)) else {
            break;
        };
        if let Some(found) = zone.from_local_datetime(&before).latest() {
            let offset = found.offset().fix().local_minus_utc();
            return (local - Duration::seconds(offset.into())).and_utc();
        }
    }
    local.and_utc()
}

/// A zone built from a file's VTIMEZONE: its offsets over time.
#[derive(Debug, Clone, PartialEq)]
pub struct DefinedZone {
    /// Seconds east of UTC before the first change.
    first: i32,
    /// Each change: the instant (UTC) and the offset from then on. Ascending.
    changes: Vec<(NaiveDateTime, i32)>,
}

impl DefinedZone {
    /// `onsets`: for each change, its local time in the offset before it, that offset and
    /// the offset after. `None` without any.
    pub fn new(onsets: Vec<(NaiveDateTime, i32, i32)>) -> Option<Self> {
        let mut changes: Vec<(NaiveDateTime, i32, i32)> = onsets
            .into_iter()
            .filter_map(|(local, from, to)| {
                let at = local.checked_sub_signed(Duration::seconds(from.into()))?;
                Some((at, from, to))
            })
            .collect();
        changes.sort_unstable();
        changes.dedup();
        let first = changes.first()?.1;
        Some(Self {
            first,
            changes: changes.into_iter().map(|(at, _, to)| (at, to)).collect(),
        })
    }

    fn offset_at(&self, utc: NaiveDateTime) -> i32 {
        let next = self.changes.partition_point(|(at, _)| *at <= utc);
        match next.checked_sub(1).and_then(|i| self.changes.get(i)) {
            Some((_, offset)) => *offset,
            None => self.first,
        }
    }

    fn to_utc(&self, local: NaiveDateTime) -> DateTime<Utc> {
        // Only the offsets in force around this time can apply to it.
        let near = self.changes.partition_point(|(at, _)| *at <= local);
        let from = near.saturating_sub(2);
        let to = (near + 2).min(self.changes.len());
        let mut offsets: Vec<i32> = vec![match from.checked_sub(1) {
            Some(i) => self.changes[i].1,
            None => self.first,
        }];
        offsets.extend(self.changes[from..to].iter().map(|(_, offset)| *offset));
        let earliest = offsets
            .iter()
            .map(|offset| (local - Duration::seconds((*offset).into()), *offset))
            .filter(|(utc, offset)| self.offset_at(*utc) == *offset)
            .map(|(utc, _)| utc)
            .min();
        match earliest {
            Some(utc) => utc.and_utc(),
            // Skipped by a change: the offset from before it.
            None => {
                let before = offsets
                    .iter()
                    .map(|offset| local - Duration::seconds((*offset).into()))
                    .min()
                    .map_or(self.first, |utc| self.offset_at(utc - Duration::seconds(1)));
                (local - Duration::seconds(before.into())).and_utc()
            }
        }
    }
}
