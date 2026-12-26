//! The review's rules: pure, from the tasks as they are to what they suggest. A task gets
//! one finding, the first rule that holds in [`RULES`]' order.

use std::collections::{HashMap, HashSet};

use chrono::{
    DateTime, Datelike, Days, Local, NaiveDate, SecondsFormat, TimeDelta, TimeZone, Utc, Weekday,
};
use serde_json::json;
use shodh_rag::engine::store::parse_instant;

use super::store::{sha_hex, Fix, FixField, NewFinding, Rule};
use crate::calendar_store::{is_closed, TodoItem};
use crate::task_db::{ProjectSummary, TaskLinkView};
use crate::task_repeat::is_copy;
use crate::task_risk::{issue_ref, stored_day, Blockers, DUE_SOON_DAYS};

/// The rules in the order they are tried, which is also how findings are ranked.
pub(super) const RULES: [Rule; 7] = [
    Rule::Overdue,
    Rule::DueBeforeBlocker,
    Rule::AfterTarget,
    Rule::Unblocked,
    Rule::DueSoon,
    Rule::Duplicate,
    Rule::RepeatWaiting,
];

/// Most findings a run keeps; the rest are counted.
pub(super) const MAX_FINDINGS: usize = 20;
/// Days after its last blocker closed that a Backlog task is still suggested for Todo.
const UNBLOCKED_DAYS: i64 = 14;
/// Days a repeating task's question waits before the review mentions it.
const WAITING_DAYS: i64 = 3;

/// A repeating task whose run waits for the user's answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RepeatWait {
    /// The series' latest copy.
    pub task_id: String,
    pub run_id: String,
    pub since: DateTime<Utc>,
}

/// What the rules look at.
#[derive(Debug, Clone, Copy)]
pub(super) struct Facts<'a> {
    pub tasks: &'a [TodoItem],
    pub links: &'a [TaskLinkView],
    pub projects: &'a [ProjectSummary],
    pub waits: &'a [RepeatWait],
    /// The latest copy and the first task of each repeating series; the copies between are
    /// known by their ids.
    pub repeating: &'a HashSet<String>,
    pub now: DateTime<Utc>,
    /// The day on this computer.
    pub today: NaiveDate,
}

/// The facts, looked up by task.
pub(super) struct Rules<'a> {
    facts: Facts<'a>,
    blockers: Blockers<'a>,
    tasks: HashMap<&'a str, &'a TodoItem>,
    linked: HashSet<(&'a str, &'a str)>,
}

impl<'a> Rules<'a> {
    pub(super) fn new(facts: Facts<'a>) -> Self {
        let blocks: Vec<(String, String)> = facts
            .links
            .iter()
            .filter(|l| l.kind == "blocks")
            .map(|l| (l.from.clone(), l.to.clone()))
            .collect();
        Self {
            facts,
            blockers: Blockers::new(facts.tasks, &blocks),
            tasks: facts.tasks.iter().map(|t| (t.id.as_str(), t)).collect(),
            linked: linked_pairs(facts.links),
        }
    }

    /// One finding for each open task a rule holds for, ranked by rule, then due date.
    pub(super) fn findings(&self) -> Vec<NewFinding> {
        let duplicate_of = self.duplicates();
        let mut ranked: Vec<((usize, NaiveDate, usize), NewFinding)> = Vec::new();
        for (position, task) in self.facts.tasks.iter().enumerate() {
            let other = duplicate_of.get(task.id.as_str()).copied();
            let first = RULES
                .iter()
                .enumerate()
                .find_map(|(rank, rule)| Some((rank, self.check(*rule, &task.id, other)?)));
            if let Some((rank, found)) = first {
                let due = stored_day(task.due_date.as_deref()).unwrap_or(NaiveDate::MAX);
                ranked.push(((rank, due, position), found));
            }
        }
        ranked.sort_by_key(|(at, _)| *at);
        ranked.into_iter().map(|(_, found)| found).collect()
    }

    /// Whether a task belongs to a repeating series. Its copies share a title and are each
    /// their own work, and canceling the latest would leave the series waiting on it, so
    /// none is ever a duplicate, of another copy or of a task that does not repeat.
    fn repeats(&self, task: &TodoItem) -> bool {
        is_copy(&task.id) || self.facts.repeating.contains(&task.id)
    }

    /// Each open task whose title says the same as an older one's of its project, with the
    /// oldest such task.
    fn duplicates(&self) -> HashMap<&'a str, &'a str> {
        let mut alike: HashMap<(&'a str, TitleKey), Vec<&'a TodoItem>> = HashMap::new();
        let one_off = |t: &&TodoItem| !is_closed(&t.status) && !self.repeats(t);
        for task in self.facts.tasks.iter().filter(one_off) {
            if let Some(project) = task.project_id.as_deref() {
                alike
                    .entry((project, title_key(&task.title)))
                    .or_default()
                    .push(task);
            }
        }
        let mut older = HashMap::new();
        for mut group in alike.into_values() {
            group.sort_by_cached_key(|t| (parse_instant(&t.created_at), t.id.clone()));
            for (i, task) in group.iter().copied().enumerate() {
                let first = group[..i]
                    .iter()
                    .copied()
                    .find(|other| comparable(task, other, &self.linked));
                if let Some(first) = first {
                    older.insert(task.id.as_str(), first.id.as_str());
                }
            }
        }
        older
    }

    /// What `rule` alone says about a task now. `other_id` is the older task a
    /// [`Rule::Duplicate`] compares it with; the other rules find theirs themselves.
    pub(super) fn check(
        &self,
        rule: Rule,
        task_id: &str,
        other_id: Option<&str>,
    ) -> Option<NewFinding> {
        let task = self
            .tasks
            .get(task_id)
            .copied()
            .filter(|t| !is_closed(&t.status))?;
        match rule {
            Rule::Overdue => self.overdue(task),
            Rule::DueBeforeBlocker => self.due_before_blocker(task),
            Rule::AfterTarget => self.after_target(task),
            Rule::Unblocked => self.unblocked(task),
            Rule::DueSoon => self.due_soon(task),
            Rule::Duplicate => self.duplicate(task, other_id?),
            Rule::RepeatWaiting => self.repeat_waiting(task),
            // The model's, not a rule's: see [`Self::facts_key`].
            Rule::Model => None,
        }
    }

    /// The key of the facts `rule` stands on now, or `None` when it no longer holds. The
    /// model's own suggestions stand on the task as it was shown to it.
    pub(super) fn facts_key(
        &self,
        rule: Rule,
        task_id: &str,
        other_id: Option<&str>,
    ) -> Option<String> {
        if rule != Rule::Model {
            return self
                .check(rule, task_id, other_id)
                .map(|found| found.value_key);
        }
        self.tasks
            .get(task_id)
            .copied()
            .filter(|t| !is_closed(&t.status))
            .map(shown_key)
    }

    fn overdue(&self, task: &TodoItem) -> Option<NewFinding> {
        let stored = task.due_date.as_deref()?;
        let due = stored_day(Some(stored)).filter(|due| *due < self.facts.today)?;
        let mut reason = format!("Overdue since {}", day_words(due));
        let blocked: Vec<&TodoItem> = self
            .facts
            .links
            .iter()
            .filter(|l| l.kind == "blocks" && l.from == task.id)
            .filter_map(|l| self.tasks.get(l.to.as_str()).copied())
            .filter(|t| !is_closed(&t.status))
            .collect();
        if let Some(first) = blocked.first() {
            reason.push_str(&format!("; blocks {}", issue_ref(first)));
            if blocked.len() > 1 {
                reason.push_str(&format!(" and {} more", blocked.len() - 1));
            }
        }
        Some(NewFinding {
            rule: Rule::Overdue,
            task_id: task.id.clone(),
            other_id: None,
            value_key: key(&[stored]),
            fix: Some(due_fix(stored, next_weekday(self.facts.today)?)?),
            reason,
        })
    }

    /// The open blocker due last, when it is due after the task: moving the task past it
    /// clears every blocker.
    fn due_before_blocker(&self, task: &TodoItem) -> Option<NewFinding> {
        let stored = task.due_date.as_deref()?;
        let due = stored_day(Some(stored))?;
        let (blocker, blocker_due) = self
            .blockers
            .open_blockers(task)
            .filter_map(|b| Some((b, stored_day(b.due_date.as_deref())?)))
            .filter(|(_, at)| *at > due)
            .max_by_key(|(_, at)| *at)?;
        Some(NewFinding {
            rule: Rule::DueBeforeBlocker,
            task_id: task.id.clone(),
            other_id: Some(blocker.id.clone()),
            value_key: key(&[
                stored,
                &blocker.id,
                blocker.due_date.as_deref().unwrap_or_default(),
            ]),
            fix: Some(due_fix(
                stored,
                blocker_due.checked_add_days(Days::new(1))?,
            )?),
            reason: format!(
                "Blocked by {}, due {}",
                issue_ref(blocker),
                day_words(blocker_due)
            ),
        })
    }

    /// Due after its project's target date. A target already past is not offered: the fix
    /// would make the task overdue.
    fn after_target(&self, task: &TodoItem) -> Option<NewFinding> {
        let stored = task.due_date.as_deref()?;
        let due = stored_day(Some(stored))?;
        let project_id = task.project_id.as_deref()?;
        let project = self.facts.projects.iter().find(|p| p.id == project_id)?;
        if project.archived_at.is_some()
            || matches!(project.status.as_str(), "completed" | "canceled")
        {
            return None;
        }
        let target_text = project.target_date.as_deref()?;
        let target = NaiveDate::parse_from_str(target_text.get(..10)?, "%Y-%m-%d").ok()?;
        if due <= target || target < self.facts.today {
            return None;
        }
        Some(NewFinding {
            rule: Rule::AfterTarget,
            task_id: task.id.clone(),
            other_id: None,
            value_key: key(&[stored, project_id, target_text]),
            fix: Some(due_fix(stored, target)?),
            reason: format!(
                "Due after {} target, {}",
                possessive(&project.name),
                day_words(target)
            ),
        })
    }

    fn unblocked(&self, task: &TodoItem) -> Option<NewFinding> {
        if task.status != "backlog" {
            return None;
        }
        let blockers: Vec<&TodoItem> = self.blockers.of(task).collect();
        if blockers.iter().any(|b| !is_closed(&b.status)) {
            return None;
        }
        let (last, closed) = blockers
            .iter()
            .filter_map(|b| Some((*b, parse_instant(b.completed_at.as_deref()?)?)))
            .max_by_key(|(_, at)| *at)?;
        if self.facts.now - closed > TimeDelta::days(UNBLOCKED_DAYS) {
            return None;
        }
        let mut ids: Vec<&str> = blockers.iter().map(|b| b.id.as_str()).collect();
        ids.sort_unstable();
        let how = if last.status == "canceled" {
            "canceled"
        } else {
            "done"
        };
        Some(NewFinding {
            rule: Rule::Unblocked,
            task_id: task.id.clone(),
            other_id: Some(last.id.clone()),
            value_key: key(&ids),
            fix: Some(status_fix("pending")),
            reason: format!("{} is {how}; nothing blocks this now", issue_ref(last)),
        })
    }

    fn due_soon(&self, task: &TodoItem) -> Option<NewFinding> {
        if !matches!(task.status.as_str(), "pending" | "backlog") {
            return None;
        }
        let stored = task.due_date.as_deref()?;
        let due = stored_day(Some(stored))?;
        let left = due.signed_duration_since(self.facts.today).num_days();
        if !(0..=DUE_SOON_DAYS).contains(&left) {
            return None;
        }
        let when = if left == 0 {
            "today".to_string()
        } else {
            due.format("%a").to_string()
        };
        Some(NewFinding {
            rule: Rule::DueSoon,
            task_id: task.id.clone(),
            other_id: None,
            value_key: key(&[stored, &task.status]),
            fix: Some(status_fix("in_progress")),
            reason: format!("Due {when}, not started"),
        })
    }

    /// `task`'s title says the same as the older `other_id`'s. The titles are among the
    /// facts: renaming either makes the finding stale.
    fn duplicate(&self, task: &TodoItem, other_id: &str) -> Option<NewFinding> {
        let older = self.tasks.get(other_id).copied()?;
        if self.repeats(task)
            || self.repeats(older)
            || !comparable(task, older, &self.linked)
            || title_key(&task.title) != title_key(&older.title)
        {
            return None;
        }
        let name = match &older.key {
            Some(key) => format!("{key} “{}”", older.title),
            None => format!("“{}”", older.title),
        };
        Some(NewFinding {
            rule: Rule::Duplicate,
            task_id: task.id.clone(),
            other_id: Some(older.id.clone()),
            value_key: key(&[
                &older.id,
                &plain_title(&task.title),
                &plain_title(&older.title),
            ]),
            fix: Some(Fix {
                field: FixField::Duplicate,
                value: older.id.clone(),
                other_key: older.key.clone(),
            }),
            reason: format!("Looks like {name}"),
        })
    }

    fn repeat_waiting(&self, task: &TodoItem) -> Option<NewFinding> {
        let wait = self.facts.waits.iter().find(|w| w.task_id == task.id)?;
        let days = (self.facts.now - wait.since).num_days();
        if days < WAITING_DAYS {
            return None;
        }
        Some(NewFinding {
            rule: Rule::RepeatWaiting,
            task_id: task.id.clone(),
            other_id: None,
            value_key: key(&[&wait.run_id]),
            fix: None,
            reason: format!("Waiting on you {days} days"),
        })
    }
}

/// The pairs linked as duplicates or related, both ways round.
fn linked_pairs(links: &[TaskLinkView]) -> HashSet<(&str, &str)> {
    links
        .iter()
        .filter(|l| matches!(l.kind.as_str(), "duplicate_of" | "relates"))
        .flat_map(|l| {
            [
                (l.from.as_str(), l.to.as_str()),
                (l.to.as_str(), l.from.as_str()),
            ]
        })
        .collect()
}

/// Whether two tasks could be the same work: both open, in one project, not linked as such
/// already, and neither the other's sub-issue.
fn comparable(a: &TodoItem, b: &TodoItem, linked: &HashSet<(&str, &str)>) -> bool {
    a.id != b.id
        && !is_closed(&a.status)
        && !is_closed(&b.status)
        && a.project_id.is_some()
        && a.project_id == b.project_id
        && a.parent_id.as_deref() != Some(b.id.as_str())
        && b.parent_id.as_deref() != Some(a.id.as_str())
        && !linked.contains(&(a.id.as_str(), b.id.as_str()))
}

/// A title as a duplicate's facts hold it: trimmed, in lower case.
fn plain_title(title: &str) -> String {
    title.trim().to_lowercase()
}

/// Words that say how the others belong together, or deny them. They are never dropped
/// ("Pay for Asha" is not "Pay Asha"), and where one stands the order of the words counts
/// ("Email Asha about Ben" is not "Email Ben about Asha").
const RELATING: &[&str] = &[
    "about",
    "after",
    "against",
    "and",
    "as",
    "at",
    "before",
    "behind",
    "between",
    "but",
    "by",
    "down",
    "except",
    "for",
    "from",
    "if",
    "in",
    "instead",
    "into",
    "like",
    "minus",
    "neither",
    "never",
    "no",
    "nor",
    "not",
    "of",
    "off",
    "on",
    "only",
    "onto",
    "or",
    "out",
    "over",
    "per",
    "plus",
    "re",
    "than",
    "then",
    "to",
    "toward",
    "towards",
    "under",
    "unless",
    "until",
    "up",
    "upon",
    "versus",
    "via",
    "vs",
    "when",
    "while",
    "with",
    "within",
    "without",
    "और",
    "का",
    "की",
    "के",
    "को",
    "तक",
    "ने",
    "नहीं",
    "पर",
    "बिना",
    "मत",
    "में",
    "या",
    "से",
];
/// Quotes and brackets, ignored around a word.
const WRAPPERS: &[char] = &[
    '"', '\'', '`', '“', '”', '‘', '’', '(', ')', '[', ']', '{', '}',
];
/// Those of them that may stand for feet and inches.
const QUOTES: &[char] = &['"', '\'', '”', '’'];
/// Marks that end a part of a title: ignored after a word, and between two parts the order
/// counts ("Call Asha, email Ben").
const SEPARATORS: &[char] = &['.', ',', ';', ':', '!', '?', '…', '।'];
/// A title of one word this short says too little to be read loosely.
const SHORT_WORD: usize = 4;

/// What a title says, for finding another that says the same: equal keys, same words.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct TitleKey {
    /// The words are in the title's order, else sorted.
    ordered: bool,
    words: Vec<String>,
}

/// Case, articles and the punctuation around words are ignored, and the order of the words
/// where nothing in the title gives it a meaning: no word of [`RELATING`], no parts, no
/// number or letter that may name something ("section 2 figure 3"). Applying a duplicate cancels a task, so
/// what may tell two tasks apart is kept: every other word, numbers, and signs within or
/// before a word ("C++", "1.2", "-5").
fn title_key(title: &str) -> TitleKey {
    let parts: Vec<&str> = title.split_whitespace().collect();
    let mut ordered = false;
    let mut words: Vec<String> = Vec::new();
    for (i, part) in parts.iter().enumerate() {
        let next = parts.get(i + 1);
        if next.is_some_and(|next| is_article(part, next)) {
            continue;
        }
        let inner = part.trim_start_matches(WRAPPERS);
        let mut word =
            inner.trim_end_matches(|c: char| WRAPPERS.contains(&c) || SEPARATORS.contains(&c));
        if word.ends_with(char::is_numeric) {
            // A quote after a number may be its unit: 5' is not 5".
            let unit = inner[word.len()..].chars().next();
            if let Some(quote) = unit.filter(|c| QUOTES.contains(c)) {
                word = &inner[..word.len() + quote.len_utf8()];
            }
        }
        ordered |= next.is_some() && inner[word.len()..].contains(SEPARATORS);
        if word.is_empty() {
            continue;
        }
        let word = word.to_lowercase().replace('’', "'");
        ordered |= RELATING.contains(&word.as_str())
            || word.ends_with("n't")
            || !word.chars().any(char::is_alphanumeric)
            || word.chars().any(char::is_numeric)
            || word.chars().count() == 1;
        words.push(word);
    }
    let too_little = match words.as_slice() {
        [] => true,
        [only] => only.chars().count() <= SHORT_WORD,
        _ => false,
    };
    if too_little {
        return TitleKey {
            ordered: true,
            words: parts.iter().map(|part| part.to_lowercase()).collect(),
        };
    }
    if !ordered {
        words.sort_unstable();
    }
    TitleKey { ordered, words }
}

/// What a text says as one line, by the same rule: two texts say the same when these are
/// equal.
pub(crate) fn same_words(text: &str) -> String {
    let key = title_key(text);
    format!(
        "{}{}",
        if key.ordered { "=" } else { "~" },
        key.words.join(" ")
    )
}

/// Whether `part` is an article before the word `next`. A capital "A", and an "a" with
/// nothing after it, may be a name ("Write section A").
fn is_article(part: &str, next: &str) -> bool {
    matches!(part, "a" | "an" | "An" | "the" | "The")
        && next
            .trim_start_matches(WRAPPERS)
            .starts_with(char::is_alphanumeric)
}

/// How many findings each rule has, in words: "2 overdue, 1 duplicate".
pub(super) fn counts(rules: &[Rule], separator: &str) -> String {
    RULES
        .iter()
        .chain(&[Rule::Model])
        .filter_map(|rule| {
            let n = rules.iter().filter(|r| *r == rule).count();
            (n > 0).then(|| {
                let words = match rule {
                    Rule::Overdue => "overdue",
                    Rule::DueBeforeBlocker => "due before a blocker",
                    Rule::AfterTarget => "after the target",
                    Rule::Unblocked => "unblocked",
                    Rule::DueSoon => "due soon",
                    Rule::Duplicate => "duplicate",
                    Rule::RepeatWaiting => "waiting on you",
                    Rule::Model => "from the model",
                };
                format!("{n} {words}")
            })
        })
        .collect::<Vec<_>>()
        .join(separator)
}

fn key(facts: &[&str]) -> String {
    sha_hex(&json!(facts).to_string())
}

/// The key of what the model is shown of a task, besides its project and its finding.
pub(super) fn shown_key(task: &TodoItem) -> String {
    key(&[
        &task.title,
        &task.status,
        &task.priority,
        task.due_date.as_deref().unwrap_or_default(),
    ])
}

/// A day as the review writes it: "Tue 9 Dec".
pub(super) fn day_words(day: NaiveDate) -> String {
    day.format("%a %-d %b").to_string()
}

fn possessive(name: &str) -> String {
    if name.ends_with(['s', 'S']) {
        format!("{name}'")
    } else {
        format!("{name}'s")
    }
}

/// The first weekday after `day`.
fn next_weekday(day: NaiveDate) -> Option<NaiveDate> {
    day.iter_days()
        .skip(1)
        .find(|d| !matches!(d.weekday(), Weekday::Sat | Weekday::Sun))
}

pub(super) fn status_fix(status: &str) -> Fix {
    Fix {
        field: FixField::Status,
        value: status.to_string(),
        other_key: None,
    }
}

pub(super) fn due_fix(stored: &str, day: NaiveDate) -> Option<Fix> {
    Some(Fix {
        field: FixField::Due,
        value: on_day(stored, day)?,
        other_key: None,
    })
}

/// The stored due date `stored`, moved to `day`: written the way it was, at the same time
/// of day on this computer.
fn on_day(stored: &str, day: NaiveDate) -> Option<String> {
    let stored = stored.trim();
    if let Ok(instant) = DateTime::parse_from_rfc3339(stored) {
        let time = instant.with_timezone(&Local).time();
        let wanted = day.and_time(time);
        // A time the clocks skip that day is an hour later, as calendars show it.
        let moved = Local
            .from_local_datetime(&wanted)
            .earliest()
            .or_else(|| {
                Local
                    .from_local_datetime(&(wanted + TimeDelta::hours(1)))
                    .earliest()
            })?
            .with_timezone(instant.offset());
        let precision = if stored.contains('.') {
            SecondsFormat::Millis
        } else {
            SecondsFormat::Secs
        };
        return Some(moved.to_rfc3339_opts(precision, stored.ends_with(['Z', 'z'])));
    }
    let time = stored.find(['T', ' ']).map_or("", |at| &stored[at..]);
    Some(format!("{}{time}", day.format("%Y-%m-%d")))
}

#[cfg(test)]
#[path = "rules_tests.rs"]
mod tests;
