//! At risk: one deterministic rule for issues and projects, the same as the issue views'
//! (`features/issues/model.ts`, `riskOf` and `projectRisk`). The issue tools say it, and the
//! daily review builds on it.

use std::collections::HashMap;

use chrono::{DateTime, Local, NaiveDate};

use crate::calendar_store::{is_closed, parse_moment, Moment, TodoItem};

/// Days before its due date an issue not started is at risk.
pub(crate) const DUE_SOON_DAYS: i64 = 2;

/// Why an issue is at risk.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Risk<'a> {
    Overdue,
    DueSoon,
    /// A blocker not done is due after this issue.
    BlockerLate(&'a TodoItem),
    /// A blocker not done is overdue.
    BlockerOverdue(&'a TodoItem),
}

/// Why a project is at risk.
#[derive(Debug, Clone, Copy)]
pub(crate) enum ProjectRisk<'a> {
    /// An open issue is due after the project's target date.
    DueAfterTarget(&'a TodoItem),
    /// This many of its open issues are at risk.
    IssuesAtRisk(usize),
}

/// The local day of a stored due date: a date, a local date-time, or an instant (in this
/// computer's time zone, as the issue views read it).
pub(crate) fn stored_day(value: Option<&str>) -> Option<NaiveDate> {
    let value = value?.trim();
    if let Ok(instant) = DateTime::parse_from_rfc3339(value) {
        return Some(instant.with_timezone(&Local).date_naive());
    }
    parse_moment(value).map(Moment::date)
}

/// The tasks that block each task, in the order of the links; links whose ends are not
/// among the tasks are left out.
pub(crate) struct Blockers<'a> {
    by_task: HashMap<&'a str, Vec<&'a TodoItem>>,
}

impl<'a> Blockers<'a> {
    /// `blocks` holds each `blocks` link as (blocker id, blocked id).
    pub(crate) fn new(tasks: &'a [TodoItem], blocks: &[(String, String)]) -> Self {
        let by_id: HashMap<&str, &'a TodoItem> = tasks.iter().map(|t| (t.id.as_str(), t)).collect();
        let mut by_task: HashMap<&'a str, Vec<&'a TodoItem>> = HashMap::new();
        for (from, to) in blocks {
            if let (Some(&blocker), Some(&blocked)) =
                (by_id.get(from.as_str()), by_id.get(to.as_str()))
            {
                by_task
                    .entry(blocked.id.as_str())
                    .or_default()
                    .push(blocker);
            }
        }
        Self { by_task }
    }

    /// The tasks that block `task`, closed ones too.
    pub(crate) fn of(&self, task: &TodoItem) -> impl Iterator<Item = &'a TodoItem> + '_ {
        self.by_task
            .get(task.id.as_str())
            .into_iter()
            .flatten()
            .copied()
    }

    /// The open tasks that block `task`.
    pub(crate) fn open_blockers(&self, task: &TodoItem) -> impl Iterator<Item = &'a TodoItem> + '_ {
        self.of(task).filter(|t| !is_closed(&t.status))
    }
}

/// At risk, deterministic: overdue; due within two days and not started (Backlog or
/// Todo); a blocker not done that is overdue, or due after this issue. The first that
/// holds is the reason. A closed issue is never at risk.
pub(crate) fn risk_of<'a>(
    task: &TodoItem,
    blockers: &Blockers<'a>,
    today: NaiveDate,
) -> Option<Risk<'a>> {
    if is_closed(&task.status) {
        return None;
    }
    let due = stored_day(task.due_date.as_deref());
    if let Some(due) = due {
        let left = due.signed_duration_since(today).num_days();
        if left < 0 {
            return Some(Risk::Overdue);
        }
        if left <= DUE_SOON_DAYS && matches!(task.status.as_str(), "pending" | "backlog") {
            return Some(Risk::DueSoon);
        }
    }
    for blocker in blockers.open_blockers(task) {
        let Some(blocker_due) = stored_day(blocker.due_date.as_deref()) else {
            continue;
        };
        if blocker_due < today {
            return Some(Risk::BlockerOverdue(blocker));
        }
        if due.is_some_and(|d| blocker_due > d) {
            return Some(Risk::BlockerLate(blocker));
        }
    }
    None
}

/// A project is at risk when it has a target date and an open issue is due after it, or
/// an open issue of it is at risk. Done and canceled projects are not at risk.
pub(crate) fn project_risk<'a>(
    project_id: &str,
    status: &str,
    target_date: Option<&str>,
    tasks: &'a [TodoItem],
    blockers: &Blockers<'_>,
    today: NaiveDate,
) -> Option<ProjectRisk<'a>> {
    if matches!(status, "completed" | "canceled") {
        return None;
    }
    let own: Vec<&'a TodoItem> = tasks
        .iter()
        .filter(|t| t.project_id.as_deref() == Some(project_id) && !is_closed(&t.status))
        .collect();
    let target = target_date
        .and_then(|d| d.get(..10))
        .and_then(|d| NaiveDate::parse_from_str(d, "%Y-%m-%d").ok());
    if let Some(target) = target {
        let late = own
            .iter()
            .copied()
            .find(|t| stored_day(t.due_date.as_deref()).is_some_and(|due| due > target));
        if let Some(late) = late {
            return Some(ProjectRisk::DueAfterTarget(late));
        }
    }
    let risky = own
        .iter()
        .filter(|t| risk_of(t, blockers, today).is_some())
        .count();
    (risky > 0).then_some(ProjectRisk::IssuesAtRisk(risky))
}

/// Why an issue is at risk, in the words a list shows.
pub(crate) fn risk_words(risk: &Risk<'_>) -> String {
    match risk {
        Risk::Overdue => "overdue".to_string(),
        Risk::DueSoon => "due soon, not started".to_string(),
        Risk::BlockerLate(b) => format!("blocked by {}, due after it", issue_ref(b)),
        Risk::BlockerOverdue(b) => format!("blocked by {}, overdue", issue_ref(b)),
    }
}

/// An issue as people name it: its key (`THE-12`), or its title when it has none.
pub(crate) fn issue_ref(task: &TodoItem) -> String {
    match &task.key {
        Some(key) => key.clone(),
        None => format!("“{}”", task.title),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::calendar_store::Owner;

    // ── At risk: the cases of `app/tests/issuesModel.test.ts` ──────────────────

    /// Thursday 26 November 2026, as the frontend's table has it.
    fn now() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 11, 26).unwrap()
    }

    fn issue(id: &str, status: &str, due: Option<&str>) -> TodoItem {
        TodoItem {
            id: id.to_string(),
            title: id.to_string(),
            description: String::new(),
            due_date: due.map(str::to_string),
            priority: "none".to_string(),
            status: status.to_string(),
            tags: Vec::new(),
            subtasks: Vec::new(),
            project: None,
            workspace_id: None,
            source: "user".to_string(),
            source_ref: None,
            created_at: String::new(),
            updated_at: String::new(),
            completed_at: None,
            reminder: None,
            reminder_fired_at: None,
            snoozed_until: None,
            key: None,
            project_id: None,
            parent_id: None,
            owner: Owner::default(),
            provenance: None,
        }
    }

    fn risk_kind(risk: Option<Risk<'_>>) -> Option<&'static str> {
        risk.map(|r| match r {
            Risk::Overdue => "overdue",
            Risk::DueSoon => "dueSoon",
            Risk::BlockerLate(_) => "blockerLate",
            Risk::BlockerOverdue(_) => "blockerOverdue",
        })
    }

    #[test]
    fn at_risk_matches_the_issue_views_table_of_cases() {
        type Case = (
            &'static str,
            (&'static str, Option<&'static str>),
            Option<(&'static str, &'static str)>,
            Option<&'static str>,
        );
        let cases: [Case; 15] = [
            ("no due date", ("pending", None), None, None),
            (
                "overdue",
                ("pending", Some("2026-11-25")),
                None,
                Some("overdue"),
            ),
            (
                "overdue, in progress",
                ("in_progress", Some("2026-11-25")),
                None,
                Some("overdue"),
            ),
            (
                "due today, Todo",
                ("pending", Some("2026-11-26")),
                None,
                Some("dueSoon"),
            ),
            (
                "due in 2 days, Backlog",
                ("backlog", Some("2026-11-28")),
                None,
                Some("dueSoon"),
            ),
            (
                "due in 3 days, Todo",
                ("pending", Some("2026-11-29")),
                None,
                None,
            ),
            (
                "due tomorrow, started",
                ("in_progress", Some("2026-11-27")),
                None,
                None,
            ),
            (
                "done and overdue",
                ("completed", Some("2026-11-01")),
                None,
                None,
            ),
            (
                "canceled and overdue",
                ("canceled", Some("2026-11-01")),
                None,
                None,
            ),
            (
                "blocker due after it",
                ("pending", Some("2026-12-10")),
                Some(("pending", "2026-12-12")),
                Some("blockerLate"),
            ),
            (
                "blocker due before it",
                ("pending", Some("2026-12-10")),
                Some(("pending", "2026-12-08")),
                None,
            ),
            (
                "blocker overdue",
                ("pending", Some("2026-12-10")),
                Some(("pending", "2026-11-20")),
                Some("blockerOverdue"),
            ),
            (
                "blocker overdue, no due date",
                ("pending", None),
                Some(("pending", "2026-11-20")),
                Some("blockerOverdue"),
            ),
            (
                "blocker done and late",
                ("pending", Some("2026-12-10")),
                Some(("completed", "2026-12-12")),
                None,
            ),
            (
                "due at a time, overdue",
                ("pending", Some("2026-11-25T09:00")),
                None,
                Some("overdue"),
            ),
        ];
        for (name, (status, due), blocker, want) in cases {
            let mut tasks = vec![issue("task", status, due)];
            let mut links = Vec::new();
            if let Some((blocker_status, blocker_due)) = blocker {
                tasks.push(issue("blocker", blocker_status, Some(blocker_due)));
                links.push(("blocker".to_string(), "task".to_string()));
            }
            let blockers = Blockers::new(&tasks, &links);
            assert_eq!(
                risk_kind(risk_of(&tasks[0], &blockers, now())),
                want,
                "{name}"
            );
        }
    }

    #[test]
    fn a_link_to_a_task_not_loaded_blocks_nothing() {
        let tasks = vec![issue("task", "pending", Some("2026-12-10"))];
        let links = vec![("gone".to_string(), "task".to_string())];
        let blockers = Blockers::new(&tasks, &links);
        assert_eq!(risk_kind(risk_of(&tasks[0], &blockers, now())), None);
    }

    #[test]
    fn project_risk_matches_the_issue_views_table_of_cases() {
        type Case = (
            &'static str,
            (&'static str, Option<&'static str>),
            (&'static str, &'static str),
            Option<&'static str>,
        );
        let cases: [Case; 6] = [
            (
                "all due before target",
                ("in_progress", Some("2026-12-05")),
                ("pending", "2026-12-04"),
                None,
            ),
            (
                "open issue due after target",
                ("in_progress", Some("2026-12-05")),
                ("pending", "2026-12-09"),
                Some("dueAfterTarget"),
            ),
            (
                "done issue due after target",
                ("in_progress", Some("2026-12-05")),
                ("completed", "2026-12-09"),
                None,
            ),
            (
                "no target, issue overdue",
                ("in_progress", None),
                ("pending", "2026-11-20"),
                Some("issuesAtRisk"),
            ),
            (
                "no target, nothing late",
                ("in_progress", None),
                ("in_progress", "2026-12-20"),
                None,
            ),
            (
                "project done",
                ("completed", Some("2026-12-05")),
                ("pending", "2026-12-09"),
                None,
            ),
        ];
        for (name, (status, target), (issue_status, due), want) in cases {
            let mut one = issue("i0", issue_status, Some(due));
            one.project_id = Some("p".to_string());
            let tasks = vec![one];
            let blockers = Blockers::new(&tasks, &[]);
            let risk = project_risk("p", status, target, &tasks, &blockers, now());
            let kind = risk.map(|r| match r {
                ProjectRisk::DueAfterTarget(_) => "dueAfterTarget",
                ProjectRisk::IssuesAtRisk(_) => "issuesAtRisk",
            });
            assert_eq!(kind, want, "{name}");
        }
    }
}
