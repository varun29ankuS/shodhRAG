//! What the user does with the review's suggestions: reads them, applies one, sets one
//! aside, and takes either back. Each is looked at again first, so nothing is written on
//! facts that changed since the review.

use std::collections::HashMap;

use chrono::{DateTime, Local, Utc};
use serde::Serialize;
use shodh_rag::engine::lease::timestamp;
use shodh_rag::engine::store::{EngineStore, HoldReason, JobPatch, Run, RunState};
use shodh_rag::inbox::NewInboxItem;

use super::help::{local_day, waits_for_model};
use super::rules::Rules;
use super::store::{
    Cause, DuplicatesSkipped, FactKey, Finding, FindingMove, FindingState, Fix, FixField,
    PassReason, PassState, ReviewStore, Rule,
};
use super::{blocking, load, look, told, Loaded, Look, Review, REVIEW_JOB};
use crate::calendar_store::{CalendarError, CalendarStore, TaskPatch, TodoItem};
use crate::task_db::{Actor, SaveEdit, TaskDb};
use crate::task_risk::{issue_ref, stored_day};

const GONE: &str = "That suggestion is gone: a later review took its place.";
const NO_TASKS: &str = "Tasks are not in the database yet.";

/// A suggestion as the Tasks page shows it.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewFinding {
    pub id: String,
    pub(super) rule: Rule,
    pub(super) state: FindingState,
    pub subject_kind: &'static str,
    pub subject_id: String,
    pub key: Option<String>,
    /// The issue's title as it is now.
    pub title: String,
    pub reason: String,
    /// The model's words, shown in place of the reason. Plain text, never to be trusted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub words: Option<String>,
    pub other_id: Option<String>,
    pub(super) fix: Option<Fix>,
}

/// Where the latest review stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewState {
    Never,
    Running,
    Done,
    Skipped,
    Failed,
}

/// Where the model help of the latest review's day stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HelpState {
    /// The call comes after the user's chat.
    Waiting,
    Done,
    Failed,
    Skipped,
}

/// The model help of the latest review's day.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HelpToday {
    pub state: HelpState,
    /// Why it failed or was skipped.
    pub(super) reason: Option<PassReason>,
    /// The provider's words, when there are any.
    pub detail: Option<String>,
}

/// The latest review and its open suggestions.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewToday {
    pub state: ReviewState,
    pub run_id: Option<String>,
    pub finished_at: Option<String>,
    pub summary: Option<String>,
    /// One line, when it failed.
    pub error: Option<String>,
    pub findings: Vec<ReviewFinding>,
    /// Everything the review found.
    pub total: usize,
    pub decided: usize,
    /// Issues past the most a review keeps.
    pub more: usize,
    pub(super) duplicates_skipped: Option<DuplicatesSkipped>,
    pub next_at: Option<String>,
    /// `None` when the model was not to help, and while it answers.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_help: Option<HelpToday>,
}

/// A suggestion after the user decided, and the task that changed with it, if any.
#[derive(Debug, Clone)]
pub struct Decided {
    pub finding: ReviewFinding,
    pub task: Option<TodoItem>,
}

/// What the Inbox shows of the review now: its item, or none.
type Shown = Option<NewInboxItem>;

/// What a decision leaves to tell: the suggestion, the changed task, and the Inbox item
/// (`None`: it is about a later review, and stays).
struct Outcome {
    decided: Decided,
    told: Option<Shown>,
}

/// The model's words about a run's findings: its day's.
fn words_for(store: &ReviewStore, run_id: &str) -> Result<HashMap<FactKey, String>, String> {
    let Some(at) = store.recorded_at(run_id)? else {
        return Ok(HashMap::new());
    };
    Ok(store
        .pass_on(local_day(at))?
        .map(|pass| pass.answer.words.into_iter().collect())
        .unwrap_or_default())
}

fn shown(
    finding: &Finding,
    state: FindingState,
    tasks: &[TodoItem],
    words: &HashMap<FactKey, String>,
) -> ReviewFinding {
    let task = tasks.iter().find(|t| t.id == finding.found.task_id);
    ReviewFinding {
        id: finding.id.clone(),
        rule: finding.found.rule,
        // To the page a suggestion a later review replaced is one whose facts are old.
        state: match state {
            FindingState::Superseded => FindingState::Stale,
            other => other,
        },
        subject_kind: "task",
        subject_id: finding.found.task_id.clone(),
        key: task.and_then(|t| t.key.clone()),
        title: task.map_or_else(|| "Deleted issue".to_string(), |t| t.title.clone()),
        reason: finding.found.reason.clone(),
        words: words.get(&finding.found.fact_key()).cloned(),
        other_id: finding.found.other_id.clone(),
        fix: finding.found.fix.clone(),
    }
}

/// Whether the facts that fired a finding are still so. A date suggested days ago that is
/// past by now is no suggestion any more either.
fn still_holds(finding: &Finding, rules: &Rules<'_>, now: DateTime<Utc>) -> bool {
    let today = now.with_timezone(&Local).date_naive();
    let past = finding.found.fix.as_ref().is_some_and(|fix| {
        fix.field == FixField::Due && stored_day(Some(&fix.value)).is_none_or(|day| day < today)
    });
    !past
        && rules
            .facts_key(
                finding.found.rule,
                &finding.found.task_id,
                finding.found.other_id.as_deref(),
            )
            .is_some_and(|now| now == finding.found.value_key)
}

/// The Inbox item for the findings of `run_id`, when that is still the latest review: a
/// decision about an older one leaves the item alone.
fn item_after(store: &ReviewStore, run_id: &str) -> Result<Option<Shown>, String> {
    if store.latest_run()?.is_none_or(|run| run.run_id != run_id) {
        return Ok(None);
    }
    let states: Vec<(Rule, FindingState)> = store
        .findings(run_id)?
        .iter()
        .map(|f| (f.found.rule, f.state))
        .collect();
    Ok(Some(told(&states)))
}

fn one_line(text: &str) -> String {
    text.lines().next().unwrap_or_default().trim().to_string()
}

/// The patch that writes `value` to a fix's field. A duplicate is canceled.
fn patch_of(fix: &Fix) -> TaskPatch {
    match fix.field {
        FixField::Due => TaskPatch {
            due_date: Some(Some(fix.value.clone())),
            ..TaskPatch::default()
        },
        FixField::Status => TaskPatch {
            status: Some(fix.value.clone()),
            ..TaskPatch::default()
        },
        FixField::Duplicate => TaskPatch {
            status: Some("canceled".to_string()),
            ..TaskPatch::default()
        },
        FixField::Priority => TaskPatch {
            priority: Some(fix.value.clone()),
            ..TaskPatch::default()
        },
    }
}

/// Undoes [`patch_of`]: `before` is what the field held.
fn patch_back(fix: &Fix, before: Option<String>) -> TaskPatch {
    match fix.field {
        FixField::Due => TaskPatch {
            due_date: Some(before),
            ..TaskPatch::default()
        },
        FixField::Status | FixField::Duplicate => TaskPatch {
            status: before,
            ..TaskPatch::default()
        },
        FixField::Priority => TaskPatch {
            priority: before,
            ..TaskPatch::default()
        },
    }
}

/// The value a fix changes, as `task` holds it.
fn held<'a>(fix: &Fix, task: &'a TodoItem) -> Option<&'a str> {
    match fix.field {
        FixField::Due => task.due_date.as_deref(),
        FixField::Status | FixField::Duplicate => Some(&task.status),
        FixField::Priority => Some(&task.priority),
    }
}

fn duplicate_link(task_id: &str, fix: &Fix) -> Option<(String, &'static str, String)> {
    (fix.field == FixField::Duplicate)
        .then(|| (task_id.to_string(), "duplicate_of", fix.value.clone()))
}

/// The task database, the review's tables and the suggestion `id`.
fn find(calendar: &CalendarStore, id: &str) -> Result<(ReviewStore, Finding), String> {
    let db = calendar.task_db().ok_or(NO_TASKS)?;
    let store = ReviewStore::new(db.clone());
    let finding = store.finding(id)?.ok_or(GONE)?;
    Ok((store, finding))
}

fn tasks_of(calendar: &CalendarStore) -> Result<Vec<TodoItem>, String> {
    Ok(calendar.load().map_err(|e| e.to_string())?.tasks)
}

impl Review {
    fn calendar(&self) -> CalendarStore {
        CalendarStore::in_dir(&self.data_dir)
    }

    /// The latest review: its state, and its open suggestions as the tasks are now. Those
    /// whose facts changed are marked stale and left out.
    pub(crate) async fn today(&self) -> Result<ReviewToday, String> {
        let (dir, engine, now) = (
            self.data_dir.clone(),
            self.engine.clone(),
            self.engine.now(),
        );
        let _telling = self.telling.lock().await;
        let (today, told) = blocking(move || {
            let runs = engine.store();
            let active = runs.active_run(REVIEW_JOB).map_err(|e| e.to_string())?;
            let latest = match active {
                Some(run) => Some(run),
                None => runs
                    .runs(REVIEW_JOB, 1)
                    .map_err(|e| e.to_string())?
                    .into_iter()
                    .next(),
            };
            let next = match runs.job(REVIEW_JOB).map_err(|e| e.to_string())? {
                Some(job) if job.enabled && job.hold_reason.is_none() => {
                    engine.next_due(&job).map_err(|e| e.to_string())?
                }
                _ => None,
            };
            let mut today = standing(latest.as_ref());
            today.next_at = next.map(timestamp);
            let Look::Loaded(store, loaded) = look(&dir, runs)? else {
                return Ok((today, None));
            };
            let told = add_findings(&mut today, &store, &loaded, now)?;
            add_help(&mut today, &store, latest.as_ref())?;
            Ok((today, told))
        })
        .await?;
        if let Some(told) = told {
            self.tell(told).await;
            self.sink.changed();
        }
        Ok(today)
    }

    /// Writes what a suggestion proposes, as the user's change, when its facts still hold;
    /// else the suggestion is stale and nothing is written.
    pub(crate) async fn apply(&self, id: String) -> Result<Decided, String> {
        let (calendar, engine, now) = (
            self.calendar(),
            self.engine.store().clone(),
            self.engine.now(),
        );
        self.decide(move || {
            let (store, finding) = find(&calendar, &id)?;
            write_fix(&calendar, &engine, &store, &finding, now)
        })
        .await
    }

    /// Takes an applied suggestion back: the task holds again what it held, and the
    /// suggestion is open. Refused once what it wrote was changed.
    pub(crate) async fn unapply(&self, id: String) -> Result<Decided, String> {
        let calendar = self.calendar();
        self.decide(move || {
            let (store, finding) = find(&calendar, &id)?;
            let (fix, before) = match (&finding.found.fix, store.value_before(&finding.id)?) {
                (Some(fix), Some(before)) => (fix.clone(), before),
                _ if finding.state == FindingState::Open => {
                    return outcome(
                        &store,
                        &finding,
                        FindingState::Open,
                        &tasks_of(&calendar)?,
                        None,
                    );
                }
                _ => return Err("This suggestion is not applied.".to_string()),
            };
            take_back(&calendar, &store, &finding, &fix, before)
        })
        .await
    }

    /// Sets a suggestion aside for two weeks, or until its facts change.
    pub(crate) async fn dismiss(&self, id: String) -> Result<Decided, String> {
        let (calendar, now) = (self.calendar(), self.engine.now());
        self.decide(move || {
            let (store, finding) = find(&calendar, &id)?;
            match finding.state {
                FindingState::Open => {
                    store.dismiss(&finding, now)?;
                }
                FindingState::Dismissed => {}
                FindingState::Applied => {
                    return Err("This suggestion is applied already; undo it first.".to_string())
                }
                FindingState::Stale | FindingState::Superseded => return Err(GONE.to_string()),
            }
            outcome(
                &store,
                &finding,
                FindingState::Dismissed,
                &tasks_of(&calendar)?,
                None,
            )
        })
        .await
    }

    /// Brings back a suggestion the user set aside.
    pub(crate) async fn undismiss(&self, id: String) -> Result<Decided, String> {
        let calendar = self.calendar();
        self.decide(move || {
            let (store, finding) = find(&calendar, &id)?;
            match finding.state {
                FindingState::Dismissed => {
                    store.undismiss(&finding)?;
                }
                FindingState::Open => {}
                FindingState::Applied | FindingState::Stale | FindingState::Superseded => {
                    return Err("This suggestion was not set aside.".to_string())
                }
            }
            outcome(
                &store,
                &finding,
                FindingState::Open,
                &tasks_of(&calendar)?,
                None,
            )
        })
        .await
    }

    /// Makes the review due now, also one that is off after failing again and again. The
    /// caller wakes the loop.
    pub(crate) async fn run_soon(&self) -> Result<(), String> {
        let (store, now) = (self.engine.store().clone(), self.engine.now());
        blocking(move || {
            let held = store
                .job(REVIEW_JOB)
                .map_err(|e| e.to_string())?
                .is_some_and(|job| job.hold_reason == Some(HoldReason::Failing));
            if held {
                let resume = JobPatch {
                    hold_reason: Some(None),
                    reset_failures: true,
                    ..JobPatch::default()
                };
                store
                    .update_job(REVIEW_JOB, &resume, now)
                    .map_err(|e| e.to_string())?;
            }
            Ok(())
        })
        .await?;
        self.open();
        self.ask(Cause::User);
        Ok(())
    }

    /// Runs a decision, then tells the Inbox and the page.
    async fn decide(
        &self,
        work: impl FnOnce() -> Result<Outcome, String> + Send + 'static,
    ) -> Result<Decided, String> {
        let _telling = self.telling.lock().await;
        let outcome = blocking(work).await?;
        if let Some(told) = outcome.told {
            self.tell(told).await;
        }
        self.sink.changed();
        Ok(outcome.decided)
    }
}

/// The state `finding` is in by now.
fn state_now(store: &ReviewStore, finding: &Finding) -> Result<FindingState, String> {
    Ok(store.finding(&finding.id)?.ok_or(GONE)?.state)
}

/// Writes the fix of `finding`, as it was read, when its facts still hold and nothing
/// decided it meanwhile. The task and the finding change together. Blocking.
fn write_fix(
    calendar: &CalendarStore,
    engine: &EngineStore,
    store: &ReviewStore,
    finding: &Finding,
    now: DateTime<Utc>,
) -> Result<Outcome, String> {
    let db: &TaskDb = calendar.task_db().ok_or(NO_TASKS)?;
    let fix = match (finding.state, &finding.found.fix) {
        (FindingState::Open, Some(fix)) => fix.clone(),
        (FindingState::Open, None) => {
            return Err("This one waits for your answer on the issue.".to_string())
        }
        (FindingState::Dismissed, _) => {
            return Err("You set this suggestion aside; bring it back first.".to_string())
        }
        (state, _) => {
            return outcome(store, finding, state, &tasks_of(calendar)?, None);
        }
    };
    let rest = load(db, engine, Vec::new())?;
    let actor = Actor::user_from_review(&finding.run_id).because(finding.found.reason.as_str());
    let written = calendar.update_with_edits(&actor, |data| {
        let holds = {
            let rules = Rules::new(rest.facts_over(&data.tasks, now));
            still_holds(finding, &rules, now)
        };
        if !holds {
            return Ok((None, Vec::new()));
        }
        let (before, after, _) = data.patch_task(&finding.found.task_id, &patch_of(&fix))?;
        let applied = FindingMove::applied(&finding.id, held(&fix, &before), now)
            .map_err(CalendarError::Store)?;
        let mut edits = vec![SaveEdit::Finding(applied)];
        edits.extend(
            duplicate_link(&after.id, &fix).map(|(task_id, kind, target)| SaveEdit::Link {
                task_id,
                kind,
                target,
            }),
        );
        Ok((Some(after), edits))
    });
    let (state, task) = match written {
        Ok(Some(task)) => (FindingState::Applied, Some(task)),
        Ok(None) => {
            store.mark_stale(&finding.id, now)?;
            (state_now(store, finding)?, None)
        }
        // Decided by something else since it was read: that stands.
        Err(e) => match state_now(store, finding)? {
            FindingState::Open | FindingState::Dismissed => return Err(e.to_string()),
            state => (state, None),
        },
    };
    outcome(store, finding, state, &tasks_of(calendar)?, task)
}

/// Undoes the `fix` of the applied `finding`; `before` is what its field held. The task and
/// the finding change together. Blocking.
fn take_back(
    calendar: &CalendarStore,
    store: &ReviewStore,
    finding: &Finding,
    fix: &Fix,
    before: Option<String>,
) -> Result<Outcome, String> {
    let db: &TaskDb = calendar.task_db().ok_or(NO_TASKS)?;
    let written = match fix.field {
        FixField::Due | FixField::Status | FixField::Priority => fix.value.clone(),
        FixField::Duplicate => "canceled".to_string(),
    };
    let undone = calendar.update_with_edits(&Actor::user(), |data| {
        let task = data.task(&finding.found.task_id)?;
        let linked = match duplicate_link(&task.id, fix) {
            Some((id, kind, target)) => db
                .links(Some(&id))
                .map_err(CalendarError::Store)?
                .iter()
                .any(|l| l.from == id && l.kind == kind && l.to == target),
            None => true,
        };
        if !linked || held(fix, task) != Some(written.as_str()) {
            return Err(CalendarError::Invalid(format!(
                "{} changed since, so nothing was undone.",
                issue_ref(task)
            )));
        }
        let (_, after, _) = data.patch_task(&finding.found.task_id, &patch_back(fix, before))?;
        let mut edits = vec![SaveEdit::Finding(FindingMove::reopened(&finding.id))];
        edits.extend(
            duplicate_link(&after.id, fix).map(|(task_id, kind, target)| SaveEdit::Unlink {
                task_id,
                kind,
                target,
            }),
        );
        Ok((after, edits))
    });
    let task = match undone {
        Ok(task) => Some(task),
        // Taken back by something else since it was read.
        Err(_) if state_now(store, finding)? == FindingState::Open => None,
        Err(e) => return Err(e.to_string()),
    };
    outcome(
        store,
        finding,
        FindingState::Open,
        &tasks_of(calendar)?,
        task,
    )
}

/// What a decision leaves.
fn outcome(
    store: &ReviewStore,
    finding: &Finding,
    state: FindingState,
    tasks: &[TodoItem],
    task: Option<TodoItem>,
) -> Result<Outcome, String> {
    Ok(Outcome {
        decided: Decided {
            finding: shown(finding, state, tasks, &words_for(store, &finding.run_id)?),
            task,
        },
        told: item_after(store, &finding.run_id)?,
    })
}

/// Where the review stands by its latest run.
fn standing(run: Option<&Run>) -> ReviewToday {
    let state = match run.map(|r| r.state) {
        None => ReviewState::Never,
        Some(RunState::Queued | RunState::Running | RunState::Waiting) => ReviewState::Running,
        Some(RunState::Succeeded) => ReviewState::Done,
        Some(RunState::Skipped | RunState::Cancelled) => ReviewState::Skipped,
        Some(RunState::Failed) => ReviewState::Failed,
    };
    ReviewToday {
        state,
        run_id: run.map(|r| r.id.clone()),
        finished_at: run.and_then(|r| r.ended_at.clone()),
        summary: run.and_then(|r| r.summary.clone()),
        error: run
            .filter(|_| state == ReviewState::Failed)
            .map(|r| one_line(r.error_detail.as_deref().unwrap_or("The review stopped."))),
        findings: Vec::new(),
        total: 0,
        decided: 0,
        more: 0,
        duplicates_skipped: None,
        next_at: None,
        model_help: None,
    }
}

/// Adds the latest review's suggestions. Returns what to tell when some went stale.
fn add_findings(
    today: &mut ReviewToday,
    store: &ReviewStore,
    loaded: &Loaded,
    now: DateTime<Utc>,
) -> Result<Option<Shown>, String> {
    let Some(run) = store.latest_run()? else {
        return Ok(None);
    };
    let findings = store.findings(&run.run_id)?;
    today.total = findings.len();
    today.more = run.more;
    today.duplicates_skipped = run.duplicates_skipped;
    let rules = Rules::new(loaded.facts(&[], now));
    let words = words_for(store, &run.run_id)?;
    let mut went_stale = false;
    for finding in &findings {
        match finding.state {
            FindingState::Applied | FindingState::Dismissed => today.decided += 1,
            FindingState::Open if still_holds(finding, &rules, now) => {
                today
                    .findings
                    .push(shown(finding, FindingState::Open, &loaded.tasks, &words));
            }
            FindingState::Open => went_stale |= store.mark_stale(&finding.id, now)?,
            FindingState::Stale | FindingState::Superseded => {}
        }
    }
    if went_stale {
        item_after(store, &run.run_id)
    } else {
        Ok(None)
    }
}

/// Adds where the model help stands. A run whose checks are done, and which only waits for
/// the model or is asking it, reads as done: its suggestions are there to act on.
fn add_help(
    today: &mut ReviewToday,
    store: &ReviewStore,
    latest: Option<&Run>,
) -> Result<(), String> {
    let Some(review) = store.latest_run()? else {
        return Ok(());
    };
    let Some(at) = store.recorded_at(&review.run_id)? else {
        return Ok(());
    };
    let going = latest.filter(|run| {
        run.id == review.run_id
            && matches!(
                run.state,
                RunState::Queued | RunState::Running | RunState::Waiting
            )
    });
    if let Some(run) = going.filter(|_| !review.empty) {
        let rules: Vec<Rule> = store
            .findings(&review.run_id)?
            .iter()
            .map(|f| f.found.rule)
            .collect();
        today.state = ReviewState::Done;
        today.finished_at = Some(timestamp(at));
        today.summary = Some(super::summary(&rules));
        if waits_for_model(run) {
            today.model_help = Some(HelpToday {
                state: HelpState::Waiting,
                reason: None,
                detail: None,
            });
        }
        return Ok(());
    }
    today.model_help = store.pass_on(local_day(at))?.map(|pass| HelpToday {
        state: match pass.state {
            PassState::Done => HelpState::Done,
            PassState::Failed => HelpState::Failed,
            PassState::Skipped => HelpState::Skipped,
        },
        reason: pass.reason,
        detail: pass.detail,
    });
    Ok(())
}

/// What a fix does, for the assistant: "due Fri 12 Dec".
fn fix_words(fix: &Fix) -> String {
    match fix.field {
        FixField::Due => {
            let day = stored_day(Some(&fix.value));
            format!(
                "due {}",
                day.map_or_else(|| fix.value.clone(), super::rules::day_words)
            )
        }
        FixField::Status => match fix.value.as_str() {
            "pending" => "status Todo".to_string(),
            "in_progress" => "status In progress".to_string(),
            other => format!("status {other}"),
        },
        FixField::Duplicate => format!(
            "canceling it as a duplicate of {}",
            fix.other_key.as_deref().unwrap_or("the older issue")
        ),
        FixField::Priority => format!("priority {}", fix.value),
    }
}

/// A sentence as it reads after a colon: its first word in lower case, unless it is a key.
fn after_colon(sentence: &str) -> String {
    let mut letters = sentence.chars();
    match (letters.next(), letters.next()) {
        (Some(first), Some(second)) if second.is_lowercase() => {
            let rest = &sentence[first.len_utf8()..];
            first.to_lowercase().chain(rest.chars()).collect()
        }
        _ => sentence.to_string(),
    }
}

impl ReviewFinding {
    /// "THE-12 Data cleaning: overdue since Tue 9 Dec; suggests due Fri 12 Dec".
    pub(crate) fn line(&self) -> String {
        let name = match &self.key {
            Some(key) => format!("{key} {}", self.title),
            None => self.title.clone(),
        };
        let reason = after_colon(&self.reason);
        match &self.fix {
            Some(fix) => format!("{name}: {reason}; suggests {}", fix_words(fix)),
            None => format!("{name}: {reason}; asks for the user's answer on its page"),
        }
    }
}

impl ReviewToday {
    /// How the latest review went, in a sentence.
    pub(crate) fn words(&self) -> String {
        match self.state {
            ReviewState::Never => "The daily review has not run yet.".to_string(),
            ReviewState::Running => "The daily review is running now.".to_string(),
            ReviewState::Failed => format!(
                "The last daily review could not run: {}",
                self.error.as_deref().unwrap_or("unknown error")
            ),
            ReviewState::Done | ReviewState::Skipped => format!(
                "The latest daily review: {}.",
                self.summary
                    .as_deref()
                    .unwrap_or("nothing to say")
                    .trim_end_matches('.')
            ),
        }
    }
}

#[cfg(test)]
#[path = "decide_tests.rs"]
mod tests;
