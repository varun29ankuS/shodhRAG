//! Which line the brief gets: the first group that applies and has a line left, and in it the
//! one shown longest ago. No model, no chance: the same day and history give the same line.

use chrono::{Datelike, Days, NaiveDate, Weekday};

use super::festivals::{self, Festival, Tone};
use super::lines::{Line, When, LINES};
use super::places::{self, Place};
use super::{BriefLine, ADDRESS_BOSS};
use crate::app_settings::{PersonalityLevel, PersonalityPrefs};

/// A line does not come back for this many days.
const REST_DAYS: i64 = 60;
/// From how many meetings, or tasks due, a day has many.
const MANY: usize = 4;
/// "boss" is in none of this many lines after one that has it: at most one line in four.
const LINES_WITHOUT_BOSS: usize = 3;
/// A line about the city comes first when none of this many lines before it was one; else
/// only when nothing else is left.
const LINES_BETWEEN_CITY_LINES: usize = 3;
/// A line with a name in it that would be longer than this goes without the name.
pub(crate) const MAX_LINE_CHARS: usize = 89;

/// The brief's day: its date, and the brief's own counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Day {
    pub date: NaiveDate,
    pub meetings: usize,
    pub due: usize,
    pub overdue: usize,
    pub mail: usize,
    /// Every calendar could be read: only then may a day be called light.
    pub whole: bool,
}

/// A line an earlier brief had.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Shown {
    pub date: NaiveDate,
    pub line: BriefLine,
}

/// The line for `day`; none with the personality off, when today has one, on a solemn day
/// that was named already, and when every line that fits was shown within [`REST_DAYS`].
pub(crate) fn pick(prefs: &PersonalityPrefs, day: &Day, shown: &[Shown]) -> Option<BriefLine> {
    if prefs.level == PersonalityLevel::Off || shown.iter().any(|s| s.date == day.date) {
        return None;
    }
    let place = places::find(&prefs.city());
    let festival_on = |date: NaiveDate| festivals::on_day(date, place?.state);
    let today = festival_on(day.date);
    let tomorrow = day
        .date
        .checked_add_days(Days::new(1))
        .and_then(festival_on)
        .filter(|f| f.tone == Tone::Joyful);
    let citys_turn = !latest(shown, LINES_BETWEEN_CITY_LINES).any(|s| is_about_a_city(&s.line.id));
    groups(day, place, citys_turn, today, tomorrow)
        .into_iter()
        .find_map(|(group, festival)| from_group(&group, festival, prefs, day, place, shown))
}

/// The `count` latest of the lines shown.
fn latest(shown: &[Shown], count: usize) -> impl Iterator<Item = &Shown> {
    let mut latest: Vec<&Shown> = shown.iter().collect();
    latest.sort_by_key(|s| std::cmp::Reverse(s.date));
    latest.into_iter().take(count)
}

/// Whether the line `id` is about a city. One no longer in the file is not.
fn is_about_a_city(id: &str) -> bool {
    LINES
        .iter()
        .any(|line| line.id == id && matches!(line.when, When::City(..) | When::Cities(..)))
}

type Group = (Vec<When>, Option<&'static Festival>);

/// The groups of lines that fit the day, the nearest to it first; the city's stands before
/// the shape of the day on its turn, and last on other days. On a solemn day there is
/// only its own: no other line stands beside its name.
fn groups(
    day: &Day,
    place: Option<&'static Place>,
    citys_turn: bool,
    today: Option<&'static Festival>,
    tomorrow: Option<&'static Festival>,
) -> Vec<Group> {
    let mut groups: Vec<Group> = Vec::new();
    if let Some(festival) = today {
        match festival.tone {
            Tone::Solemn => return vec![(vec![When::SolemnToday], today)],
            Tone::Quiet => groups.push((vec![When::QuietToday], today)),
            Tone::Joyful => {
                groups.push((vec![When::Today(festival.id)], today));
                groups.push((vec![When::JoyfulToday], today));
            }
        }
    }
    if let Some(festival) = tomorrow {
        groups.push((vec![When::Tomorrow(festival.id)], tomorrow));
        groups.push((vec![When::JoyfulTomorrow], tomorrow));
    }
    let city = place.map(|place| (of_the_city(place, day), None));
    if citys_turn {
        groups.extend(city.clone());
    }
    let light = day.whole && day.meetings <= 1 && day.due <= 1 && day.overdue == 0 && day.mail == 0;
    let shapes = [
        (day.overdue == 1, When::OneOverdue),
        (day.overdue > 1, When::ManyOverdue),
        (day.meetings >= MANY, When::ManyMeetings),
        (day.due >= MANY, When::ManyDue),
        (day.mail > 0, When::MailWaits),
        (light, When::LightDay),
    ];
    let fitting = shapes.into_iter().filter(|(fits, _)| *fits);
    groups.extend(fitting.map(|(_, when)| (vec![when], None)));
    let weekday = match day.date.weekday() {
        Weekday::Mon => When::Monday,
        Weekday::Tue | Weekday::Wed | Weekday::Thu => When::Midweek,
        Weekday::Fri => When::Friday,
        Weekday::Sat | Weekday::Sun => When::Weekend,
    };
    groups.push((vec![weekday], None));
    groups.push((vec![When::AnyDay], None));
    if !citys_turn {
        groups.extend(city);
    }
    groups
}

/// The conditions of the lines about `place` that hold on `day`.
fn of_the_city(place: &Place, day: &Day) -> Vec<When> {
    let now = |months: &[u32]| months.is_empty() || months.contains(&day.date.month());
    LINES
        .iter()
        .map(|line| line.when)
        .filter(|when| match when {
            When::City(city, months, meetings) => {
                *city == place.name && now(months) && day.meetings >= *meetings
            }
            When::Cities(cities, months) => cities.contains(&place.name) && now(months),
            _ => false,
        })
        .collect()
}

/// What a line is remembered by: a greeting that serves many festivals is another line for
/// each of them.
fn key(line: &Line, festival: Option<&Festival>) -> String {
    match festival {
        Some(festival) => format!("{}/{}", line.id, festival.id),
        None => line.id.to_string(),
    }
}

/// The line of `group` shown longest ago, those never shown first; of equals the date
/// decides.
fn from_group(
    group: &[When],
    festival: Option<&'static Festival>,
    prefs: &PersonalityPrefs,
    day: &Day,
    place: Option<&Place>,
    shown: &[Shown],
) -> Option<BriefLine> {
    let last_shown = |id: &str| {
        let dates = shown.iter().filter(|s| s.line.id == id).map(|s| s.date);
        dates.max()
    };
    let rested: Vec<(Option<NaiveDate>, String, &Line)> = LINES
        .iter()
        .filter(|line| group.contains(&line.when))
        .map(|line| (key(line, festival), line))
        .map(|(id, line)| (last_shown(&id), id, line))
        .filter(|(last, _, _)| last.is_none_or(|last| (day.date - last).num_days() > REST_DAYS))
        .collect();
    let longest_ago = rested.iter().map(|(last, _, _)| *last).min()?;
    let equals: Vec<_> = rested
        .into_iter()
        .filter(|(last, _, _)| *last == longest_ago)
        .collect();
    let days = usize::try_from(day.date.num_days_from_ce()).unwrap_or(0);
    let index = days % equals.len();
    let (_, id, line) = equals.into_iter().nth(index)?;
    if let Some(festival) = festival {
        for source in festival.sources {
            tracing::debug!(
                festival = festival.id,
                order = source.order,
                url = source.url,
                "the brief names a festival by this document"
            );
        }
    }
    let written = line.text.replace("{city}", place.map_or("", |p| p.name));
    let address = address(prefs, festival.is_some(), shown);
    let text = filled(&written, day, festival, &address);
    let text = if text.chars().count() > MAX_LINE_CHARS {
        filled(&written, day, festival, "")
    } else {
        text
    };
    Some(BriefLine { id, text })
}

/// What `{you}` becomes: the name, or "boss" where it may be said. A greeting takes the name
/// whenever there is one.
fn address(prefs: &PersonalityPrefs, greeting: bool, shown: &[Shown]) -> String {
    let name = prefs.name();
    let boss_rested = !latest(shown, LINES_WITHOUT_BOSS).any(|s| says_boss(&s.line.text));
    let playful = prefs.level == PersonalityLevel::Playful && !greeting;
    if boss_rested && (name.is_empty() || playful) {
        format!(", {ADDRESS_BOSS}")
    } else if name.is_empty() {
        String::new()
    } else {
        format!(", {name}")
    }
}

pub(crate) fn says_boss(text: &str) -> bool {
    text.split(|c: char| !c.is_alphanumeric())
        .any(|word| word == ADDRESS_BOSS)
}

fn filled(text: &str, day: &Day, festival: Option<&Festival>, address: &str) -> String {
    text.replace("{meetings}", &day.meetings.to_string())
        .replace("{due}", &day.due.to_string())
        .replace("{overdue}", &day.overdue.to_string())
        .replace("{festival}", festival.map_or("", |f| f.name))
        .replace("{you}", address)
}
