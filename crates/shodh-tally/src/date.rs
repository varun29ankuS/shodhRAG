//! Dates: Tally's formats, financial years, and the days education mode takes.

use chrono::{Datelike, Days, Months, NaiveDate};
use serde::Serialize;

/// How this Tally is licensed, which decides the dates it takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// Any date.
    Licensed,
    /// Only day 1, 2 or 31 bounds a period.
    Education,
    /// Tally did not say; treated as education.
    Unknown,
}

impl Mode {
    /// Whether Tally takes `date` as a period's first or last day. It ignores any other in
    /// silence and answers for a longer period.
    pub fn takes(self, date: NaiveDate) -> bool {
        self == Self::Licensed || [1, 2, 31].contains(&date.day())
    }

    /// The nearest dates it takes, before and after `date`.
    pub fn nearest(self, date: NaiveDate) -> Vec<NaiveDate> {
        [self.before(date), self.after(date)]
            .into_iter()
            .flatten()
            .collect()
    }

    /// `date`, or the last one before it that Tally takes.
    pub fn before(self, date: NaiveDate) -> Option<NaiveDate> {
        (0..62)
            .filter_map(|n| date.checked_sub_days(Days::new(n)))
            .find(|d| self.takes(*d))
    }

    fn after(self, date: NaiveDate) -> Option<NaiveDate> {
        (0..62)
            .filter_map(|n| date.checked_add_days(Days::new(n)))
            .find(|d| self.takes(*d))
    }
}

/// `1 Apr 2026`.
pub fn shown(date: NaiveDate) -> String {
    date.format("%-d %b %Y").to_string()
}

/// Tally's own form, `20260401`.
pub(crate) fn compact(date: NaiveDate) -> String {
    format!("{:04}{:02}{:02}", date.year(), date.month(), date.day())
}

/// Reads `20260401`.
pub(crate) fn from_compact(text: &str) -> Option<NaiveDate> {
    let text = text.trim();
    if text.len() != 8 || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    NaiveDate::parse_from_str(text, "%Y%m%d").ok()
}

/// Reads a report's date, `1-May-26` (or a full year, `1-Dec-2108`). Two digits are the
/// year nearest to `near`, within fifty years either way.
pub(crate) fn from_report(text: &str, near: NaiveDate) -> Option<NaiveDate> {
    const MONTHS: [&str; 12] = [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ];
    let mut parts = text.trim().split(['-', ' ']).filter(|p| !p.is_empty());
    let day: u32 = parts.next()?.parse().ok()?;
    let month = parts.next()?.to_lowercase();
    let year = parts.next()?;
    if parts.next().is_some() || !year.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let short = month.get(..3)?;
    let month = MONTHS.iter().position(|m| *m == short)? as u32 + 1;
    let number: i32 = year.parse().ok()?;
    let year = match year.len() {
        4 => number,
        2 => {
            let century = near.year() - near.year().rem_euclid(100);
            [century - 100, century, century + 100]
                .into_iter()
                .map(|c| c + number)
                .min_by_key(|y| (y - near.year()).abs())?
        }
        _ => return None,
    };
    NaiveDate::from_ymd_opt(year, month, day)
}

/// The first day of the financial year `date` is in, for a company whose years begin on
/// the day and month of `begins` (1 April when it is not known).
pub fn year_start(date: NaiveDate, begins: Option<NaiveDate>) -> NaiveDate {
    let (month, day) = begins.map_or((4, 1), |b| (b.month(), b.day()));
    let start = |year| {
        NaiveDate::from_ymd_opt(year, month, day)
            .or_else(|| NaiveDate::from_ymd_opt(year, month, 1))
            .unwrap_or(date)
    };
    let this = start(date.year());
    if this <= date {
        this
    } else {
        start(date.year() - 1)
    }
}

/// `from..=to` in calendar months, as few days a request as possible.
pub(crate) fn months(from: NaiveDate, to: NaiveDate) -> Vec<(NaiveDate, NaiveDate)> {
    let mut out = Vec::new();
    let mut start = from;
    while start <= to {
        let next = start
            .with_day(1)
            .and_then(|d| d.checked_add_months(Months::new(1)));
        let Some(next) = next else { break };
        let end = next.pred_opt().unwrap_or(to).min(to);
        out.push((start, end));
        start = next;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    #[test]
    fn education_mode_takes_three_days_of_a_month() {
        let mode = Mode::Education;
        assert!(mode.takes(d(2026, 4, 1)) && mode.takes(d(2026, 3, 31)));
        // The last day of a month is not enough.
        assert!(!mode.takes(d(2026, 6, 30)) && !mode.takes(d(2026, 2, 28)));
        assert_eq!(mode.nearest(d(2026, 6, 30)), [d(2026, 6, 2), d(2026, 7, 1)]);
        assert_eq!(Mode::Unknown.before(d(2026, 12, 24)), Some(d(2026, 12, 2)));
        assert!(Mode::Licensed.takes(d(2026, 6, 30)));
    }

    #[test]
    fn a_two_digit_year_is_the_nearest_one() {
        let near = d(2026, 7, 31);
        assert_eq!(from_report("1-May-26", near), Some(d(2026, 5, 1)));
        assert_eq!(from_report("31-Mar-99", near), Some(d(1999, 3, 31)));
        assert_eq!(from_report("1-Dec-2108", near), Some(d(2108, 12, 1)));
        for odd in [
            "",
            "1-Foo-26",
            "31-Feb-26",
            "1-May",
            "1-May-26-1",
            "30 Days",
        ] {
            assert_eq!(from_report(odd, near), None, "{odd}");
        }
    }

    #[test]
    fn financial_years_run_from_april_unless_the_company_says_otherwise() {
        assert_eq!(year_start(d(2026, 3, 31), None), d(2025, 4, 1));
        assert_eq!(year_start(d(2026, 4, 1), None), d(2026, 4, 1));
        assert_eq!(
            year_start(d(2026, 3, 31), Some(d(2020, 1, 1))),
            d(2026, 1, 1)
        );
    }

    #[test]
    fn a_period_is_cut_at_month_ends() {
        assert_eq!(
            months(d(2026, 4, 15), d(2026, 6, 10)),
            [
                (d(2026, 4, 15), d(2026, 4, 30)),
                (d(2026, 5, 1), d(2026, 5, 31)),
                (d(2026, 6, 1), d(2026, 6, 10)),
            ]
        );
        assert!(months(d(2026, 5, 1), d(2026, 4, 1)).is_empty());
    }

    #[test]
    fn compact_dates_round_trip() {
        assert_eq!(compact(d(2026, 4, 1)), "20260401");
        assert_eq!(from_compact("20260401"), Some(d(2026, 4, 1)));
        assert_eq!(from_compact("20261301"), None);
        assert_eq!(from_compact("+2026401"), None);
    }
}
