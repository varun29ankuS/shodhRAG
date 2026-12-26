//! Automations suggested from what the user keeps asking: the same question on three days
//! or more. "The same" is the rule that finds duplicate tasks ([`crate::review::same_words`]),
//! so a question that only sounds alike is another one. The instruction suggested is the
//! user's own latest question, whole: nothing here writes one, and nothing that came from
//! outside can be one ([`Question`]).

use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::{DateTime, NaiveDate, NaiveTime, TimeDelta, TimeZone, Timelike, Utc};
use shodh_rag::engine::events::EventTrigger;
use shodh_rag::engine::schedule::{Schedule, WeekDay};

use super::candidate::{title_fact, Candidate, Evidence, EvidenceKind, Facts};
use crate::conversation_commands::Question;
use crate::review::{same_words, sha_hex};

/// On how many days a question was asked before an automation is suggested.
const MIN_DAYS: usize = 3;
/// How many days back questions count.
pub(crate) const DAYS_BACK: i64 = 60;
/// A question not asked for this many days is one the user is done with.
const STILL_ASKED_DAYS: i64 = 14;
/// How long the suggestion waits for an answer, in days.
const OPEN_DAYS: i64 = 14;
/// Asked further apart than this on average, and on no one weekday, there is no rhythm.
const MOST_DAYS_APART: i64 = 4;
/// A question of fewer words says too little by itself ("go on").
const MIN_WORDS: usize = 3;
/// A longer one is a piece of work, not a habit, and could not be shown whole.
const MAX_CHARS: usize = 600;
/// The longest name taken from a question, in characters.
const MAX_NAME_CHARS: usize = 60;
/// How soon after something arrived a question is about it.
const AFTER_HOURS: i64 = 3;
/// Times are suggested on the quarter hour.
const STEP_MINUTES: u32 = 15;

/// Something an automation can be started by, that happened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Arrival {
    pub trigger: EventTrigger,
    /// The folder's or the alert's name.
    pub source: String,
    pub at: DateTime<Utc>,
}

/// What the suggestions are found in.
#[derive(Debug, Clone, Default)]
pub(crate) struct Habits {
    pub questions: Vec<Question>,
    pub arrivals: Vec<Arrival>,
    /// The names of the workspaces there are, by id.
    pub workspaces: HashMap<String, String>,
}

/// The key of what a question asks. A hash: the user's words are not kept with a No.
pub(crate) fn key_of(text: &str) -> String {
    sha_hex(&same_words(text))
}

/// What came of `arrivals` before every one of the `asked` times, if one source always did.
fn follows<'a>(asked: &[DateTime<Utc>], arrivals: &'a [Arrival]) -> Option<&'a Arrival> {
    let mut by_source: HashMap<&EventTrigger, Vec<&Arrival>> = HashMap::new();
    for arrival in arrivals {
        by_source.entry(&arrival.trigger).or_default().push(arrival);
    }
    let always: Vec<&Arrival> = by_source
        .into_values()
        .filter(|of_source| {
            asked.iter().all(|at| {
                of_source
                    .iter()
                    .any(|a| a.at <= *at && *at - a.at <= TimeDelta::hours(AFTER_HOURS))
            })
        })
        .filter_map(|of_source| of_source.first().copied())
        .collect();
    // After two sources at once it cannot be told which one it is about.
    match always.as_slice() {
        [only] => Some(*only),
        _ => None,
    }
}

/// When it is asked: on one weekday, on weekdays, or every day, at the middle of its times.
fn rhythm(first_asked: &BTreeMap<NaiveDate, NaiveTime>) -> Option<Schedule> {
    let mut minutes: Vec<u32> = first_asked
        .values()
        .map(|at| at.hour() * 60 + at.minute())
        .collect();
    minutes.sort_unstable();
    let middle = minutes[minutes.len() / 2] / STEP_MINUTES * STEP_MINUTES;
    let at = NaiveTime::from_hms_opt(middle / 60, middle % 60, 0)?;
    let days: HashSet<WeekDay> = first_asked.keys().map(|day| WeekDay::of(*day)).collect();
    if days.len() == 1 {
        let days = days.into_iter().collect();
        return Some(Schedule::Weekly { days, at });
    }
    let (first, last) = (first_asked.keys().next()?, first_asked.keys().next_back()?);
    let gaps = i64::try_from(first_asked.len() - 1).ok()?;
    if (*last - *first).num_days() > gaps * MOST_DAYS_APART {
        return None;
    }
    Some(
        if days.contains(&WeekDay::Sat) || days.contains(&WeekDay::Sun) {
            Schedule::Daily { at }
        } else {
            Schedule::Weekdays { at }
        },
    )
}

/// The suggestions in `habits`, the most asked first. `automated` are the keys of what
/// the automations there are already do.
pub(crate) fn suggestions<Z: TimeZone>(
    habits: &Habits,
    automated: &HashSet<String>,
    now: DateTime<Utc>,
    zone: &Z,
) -> Vec<Candidate> {
    let since = now - TimeDelta::days(DAYS_BACK);
    let mut groups: HashMap<String, Vec<&Question>> = HashMap::new();
    for question in &habits.questions {
        let text = question.text.trim();
        if question.at < since
            || question.at > now
            || text.split_whitespace().count() < MIN_WORDS
            || text.chars().count() > MAX_CHARS
        {
            continue;
        }
        groups.entry(key_of(text)).or_default().push(question);
    }
    let mut out: Vec<(usize, Candidate)> = groups
        .into_iter()
        .filter(|(key, _)| !automated.contains(key))
        .filter_map(|(key, mut asked)| {
            asked.sort_by_key(|q| q.at);
            let latest = *asked.last()?;
            if now - latest.at > TimeDelta::days(STILL_ASKED_DAYS) {
                return None;
            }
            let mut first_asked: BTreeMap<NaiveDate, NaiveTime> = BTreeMap::new();
            for question in &asked {
                let local = question.at.with_timezone(zone);
                first_asked
                    .entry(local.date_naive())
                    .or_insert_with(|| local.time());
            }
            let days = first_asked.len();
            if days < MIN_DAYS {
                return None;
            }
            let times: Vec<DateTime<Utc>> = asked.iter().map(|q| q.at).collect();
            let after = follows(&times, &habits.arrivals);
            let schedule = match after {
                Some(_) => None,
                None => Some(rhythm(&first_asked)?),
            };
            // Asked in one workspace, it is answered from that one.
            let workspace = latest
                .workspace_id
                .as_ref()
                .filter(|id| asked.iter().all(|q| q.workspace_id.as_ref() == Some(*id)))
                .and_then(|id| habits.workspaces.get_key_value(id));
            let instruction = latest.text.trim().to_string();
            let candidate = Candidate {
                subject_key: key,
                facts: Facts::SuggestedAutomation {
                    name: name_of(&instruction),
                    instruction,
                    schedule,
                    trigger: after.map(|a| a.trigger.clone()),
                    source: after.map(|a| title_fact(&a.source)),
                    workspace_id: workspace.map(|(id, _)| id.clone()),
                    workspace: workspace.map(|(_, name)| title_fact(name)),
                    days,
                },
                evidence: asked
                    .iter()
                    .rev()
                    .map(|q| Evidence {
                        kind: EvidenceKind::Chat,
                        id: q.message_id.clone(),
                        parent: Some(q.conversation_id.clone()),
                        label: title_fact(&q.text),
                        at: Some(q.at.to_rfc3339()),
                    })
                    .take(MAX_EVIDENCE)
                    .collect(),
                expires_at: now + TimeDelta::days(OPEN_DAYS),
            };
            Some((days, candidate))
        })
        .collect();
    out.sort_by(|(a, x), (b, y)| b.cmp(a).then_with(|| x.subject_key.cmp(&y.subject_key)));
    out.into_iter().map(|(_, candidate)| candidate).collect()
}

/// The most questions a card lists.
const MAX_EVIDENCE: usize = 5;

/// The question as a name: its first words, on one line.
fn name_of(text: &str) -> String {
    let mut name = String::new();
    for word in text.split_whitespace() {
        let room = MAX_NAME_CHARS.saturating_sub(name.chars().count() + 1);
        if word.chars().count() > room {
            break;
        }
        if !name.is_empty() {
            name.push(' ');
        }
        name.push_str(word);
    }
    if name.is_empty() {
        name = text.chars().take(MAX_NAME_CHARS).collect();
    }
    let name = name.trim_end_matches(['?', '.', '!', ',', ':', ';']);
    let mut chars = name.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => "Automation".to_string(),
    }
}
