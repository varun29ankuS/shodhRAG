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
    /// Tasks whose titles say the same, as (newer id, older id).
    pub duplicates: &'a [(String, String)],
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
        let duplicate_of: HashMap<&str, &str> = self
            .facts
            .duplicates
            .iter()
            .map(|(newer, older)| (newer.as_str(), older.as_str()))
            .collect();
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
        if !comparable(task, older, &self.linked) {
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
pub(super) fn linked_pairs(links: &[TaskLinkView]) -> HashSet<(&str, &str)> {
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
pub(super) fn comparable(a: &TodoItem, b: &TodoItem, linked: &HashSet<(&str, &str)>) -> bool {
    a.id != b.id
        && !is_closed(&a.status)
        && !is_closed(&b.status)
        && a.project_id.is_some()
        && a.project_id == b.project_id
        && a.parent_id.as_deref() != Some(b.id.as_str())
        && b.parent_id.as_deref() != Some(a.id.as_str())
        && !linked.contains(&(a.id.as_str(), b.id.as_str()))
}

/// A title as titles are compared: trimmed, in lower case.
pub(super) fn plain_title(title: &str) -> String {
    title.trim().to_lowercase()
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
