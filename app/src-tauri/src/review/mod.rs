//! The daily review: once a day, at 09:00, the open tasks are looked over by fixed rules
//! ([`rules`]) and what they suggest waits on the Tasks page and in one Inbox item. Nothing
//! is changed: each suggestion is applied or set aside by the user. No model is asked unless
//! the user turned its help on, and then once a day, after the checks ([`help`]).
//!
//! It is a job of the engine (`daily-review`) in a lane of its own. The lane stays shut
//! until the window is up and the search model's warm-up is over ([`window_ready`]), so a
//! time missed while Shodh was closed never slows the start. Besides its daily time the
//! review runs at the first launch it is part of, when the user asks, and, at most once a
//! day, when the first open task appears after a review that found none.

pub mod commands;
mod decide;
mod duplicates;
pub(crate) mod help;
mod pass;
mod rules;
pub(crate) mod sample;
mod store;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Local, NaiveTime, TimeDelta, Utc};
use serde_json::json;
use shodh_rag::engine::clock::resolve_local;
use shodh_rag::engine::runner::{Engine, Handled, JobHandler};
use shodh_rag::engine::schedule::Schedule;
use shodh_rag::engine::store::{
    parse_instant, CatchUp, CreatedBy, EngineError, EngineResult, EngineStore, Job, JobKind,
    JobPatch, NewJob, Overlap, Run, RunState, Trigger, WaitReason,
};
use shodh_rag::inbox::{InboxKind, InboxLink, InboxStatus, NewInboxItem};
use tauri::{AppHandle, Emitter};

use crate::agent_tools::CalendarChange;
use crate::calendar_store::{is_closed, CalendarStore, TodoItem};
use crate::task_db::{ProjectSummary, TaskDb, TaskLinkView};
use duplicates::Duplicates;
pub(crate) use duplicates::{AppTitles, TitleModel};
use help::{Ending, ModelHelp};
use rules::{Facts, RepeatWait, Rules, MAX_FINDINGS};
pub(crate) use store::FindingMove;
use store::{Cause, FindingState, NewFinding, ReviewRun, ReviewStore, Rule};

/// The review's one job.
pub const REVIEW_JOB: &str = "daily-review";
/// Emitted when a review starts or ends and when a suggestion was decided.
pub const REVIEW_CHANGED_EVENT: &str = "review-changed";
/// The Inbox id of the review's one item.
pub(crate) const ITEM: &str = "review";
/// How long after the window is up a search warm-up may still start before the review
/// takes it that none will.
const WARM_UP_GRACE: Duration = Duration::from_secs(30);
/// The error code of a run that could not read or write the tasks.
const TASKS_UNAVAILABLE: &str = "tasks_unavailable";

/// What the review tells the app.
#[async_trait]
pub(crate) trait ReviewSink: Send + Sync {
    async fn post(&self, item: NewInboxItem);
    async fn resolve(&self, id: &str);
    /// The review or one of its suggestions changed: it is read again.
    fn changed(&self);
}

/// The app: its Inbox and its window.
pub(crate) struct TauriSink {
    pub app: AppHandle,
}

#[async_trait]
impl ReviewSink for TauriSink {
    async fn post(&self, item: NewInboxItem) {
        crate::inbox_commands::post(&self.app, item).await;
    }

    async fn resolve(&self, id: &str) {
        crate::inbox_commands::resolve(&self.app, id.to_string()).await;
    }

    fn changed(&self) {
        if let Err(e) = self.app.emit(REVIEW_CHANGED_EVENT, ()) {
            tracing::warn!("Failed to emit {}: {}", REVIEW_CHANGED_EVENT, e);
        }
    }
}

/// Makes the review's job, or puts it back as it should be: one read, and at most one
/// write. A review that kept failing is taken off hold: a new launch may have what it
/// lacked. Blocking.
pub(crate) fn ensure_job(store: &EngineStore, now: DateTime<Utc>) -> EngineResult<()> {
    let schedule = Schedule::Daily {
        at: NaiveTime::from_hms_opt(9, 0, 0).unwrap_or_default(),
    };
    let Some(job) = store.job(REVIEW_JOB)? else {
        store.create_job(
            &NewJob {
                id: REVIEW_JOB.to_string(),
                kind: JobKind::DailyReview,
                subject: REVIEW_JOB.to_string(),
                title: "Daily review".to_string(),
                schedule: Some(schedule),
                input: json!({}),
                overlap: Overlap::Skip,
                catch_up: CatchUp::Once,
                max_attempts: 3,
                created_by: CreatedBy::System,
                provenance: json!({}),
            },
            now,
        )?;
        return Ok(());
    };
    let moved = job.schedule.as_ref() != Some(&schedule);
    if moved || !job.enabled || job.hold_reason.is_some() {
        store.update_job(
            REVIEW_JOB,
            &JobPatch {
                schedule: moved.then_some(schedule),
                enabled: Some(true),
                hold_reason: Some(None),
                reset_failures: job.hold_reason.is_some(),
                ..JobPatch::default()
            },
            now,
        )?;
    }
    Ok(())
}

/// What the review keeps in memory between runs.
#[derive(Debug, Default)]
struct Lane {
    /// The window is up and the start is over: the review may run.
    open: bool,
    /// The first look after opening was taken (is a first review due?).
    looked: bool,
    /// A review asked for besides the daily time, and why.
    asked: Option<Cause>,
    /// Why the latest review started besides the daily time was asked for.
    starting: Option<Cause>,
    /// The latest review found no open task, and the first one may start another today.
    awaiting_first_task: bool,
    /// The run whose suggestions are shown and that waits for the model.
    helping: Option<Ending>,
    /// The model help's switch changed: a run that waits for it is looked at now.
    recheck: bool,
}

/// The daily review.
pub struct Review {
    engine: Arc<Engine>,
    data_dir: PathBuf,
    sink: Arc<dyn ReviewSink>,
    titles: Arc<dyn TitleModel>,
    /// The model help; `None` where there is none to turn on.
    help: Option<Arc<dyn ModelHelp>>,
    lane: Mutex<Lane>,
    /// Held from reading what the Inbox item says until it is posted, so an older item
    /// never replaces a newer one.
    telling: tokio::sync::Mutex<()>,
}

/// The tasks and what hangs on them, as read for one look.
struct Loaded {
    tasks: Vec<TodoItem>,
    links: Vec<TaskLinkView>,
    projects: Vec<ProjectSummary>,
    waits: Vec<RepeatWait>,
}

impl Loaded {
    fn facts<'a>(&'a self, duplicates: &'a [(String, String)], now: DateTime<Utc>) -> Facts<'a> {
        Facts {
            duplicates,
            ..self.facts_over(&self.tasks, now)
        }
    }

    /// The facts with other tasks in place of those read: the ones about to be changed.
    fn facts_over<'a>(&'a self, tasks: &'a [TodoItem], now: DateTime<Utc>) -> Facts<'a> {
        Facts {
            tasks,
            links: &self.links,
            projects: &self.projects,
            waits: &self.waits,
            duplicates: &[],
            now,
            today: now.with_timezone(&Local).date_naive(),
        }
    }
}

/// How a look at the tasks went.
enum Look {
    /// The tasks are not in the database.
    NoTasks,
    Loaded(ReviewStore, Loaded),
}

fn suggestions(n: usize) -> String {
    if n == 1 {
        "1 suggestion".to_string()
    } else {
        format!("{n} suggestions")
    }
}

/// The run's one line: "4 suggestions (2 overdue, 1 duplicate, 1 waiting on you)".
fn summary(rules: &[Rule]) -> String {
    if rules.is_empty() {
        return "No suggestions".to_string();
    }
    format!(
        "{} ({})",
        suggestions(rules.len()),
        rules::counts(rules, ", ")
    )
}

/// The Inbox item for what the latest review found: the open suggestions, "done" when
/// each was decided, none when there was nothing.
fn told(states: &[(Rule, FindingState)]) -> Option<NewInboxItem> {
    if states.is_empty() {
        return None;
    }
    let open: Vec<Rule> = states
        .iter()
        .filter(|(_, state)| *state == FindingState::Open)
        .map(|(rule, _)| *rule)
        .collect();
    let (status, title, detail) = if open.is_empty() {
        (InboxStatus::Done, "Today's review: done".to_string(), None)
    } else {
        (
            InboxStatus::NeedsYou,
            format!("Today's review: {}", suggestions(open.len())),
            Some(rules::counts(&open, " · ")),
        )
    };
    Some(item(status, title, detail, open.len(), states.len()))
}

fn item(
    status: InboxStatus,
    title: String,
    detail: Option<String>,
    open: usize,
    total: usize,
) -> NewInboxItem {
    NewInboxItem {
        id: ITEM.to_string(),
        kind: InboxKind::Review,
        status,
        title,
        detail,
        link: Some(InboxLink::new(
            "tasks",
            Some(json!({ "kind": "issues", "view": "review" })),
        )),
        data: json!({ "open": open, "total": total }),
    }
}

/// The start of the day of `now` on this computer.
fn day_start(now: DateTime<Utc>) -> DateTime<Utc> {
    let midnight = now
        .with_timezone(&Local)
        .date_naive()
        .and_time(NaiveTime::MIN);
    resolve_local(&Local, midnight).unwrap_or(now - TimeDelta::days(1))
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| e.to_string())?
}

impl Review {
    pub(crate) fn new(
        engine: Arc<Engine>,
        data_dir: &Path,
        sink: Arc<dyn ReviewSink>,
        titles: Arc<dyn TitleModel>,
    ) -> Self {
        Self {
            engine,
            data_dir: data_dir.to_path_buf(),
            sink,
            titles,
            help: None,
            lane: Mutex::new(Lane::default()),
            telling: tokio::sync::Mutex::new(()),
        }
    }

    /// Makes the job, or puts it back ([`ensure_job`]).
    pub(crate) async fn ensure_job(&self) -> Result<(), String> {
        let (store, now) = (self.engine.store().clone(), self.engine.now());
        blocking(move || ensure_job(&store, now).map_err(|e| e.to_string())).await
    }

    pub(crate) fn handler(self: &Arc<Self>) -> Arc<dyn JobHandler> {
        Arc::new(ReviewHandler {
            review: self.clone(),
        })
    }

    fn lane(&self) -> MutexGuard<'_, Lane> {
        self.lane.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The review may run from now on.
    pub(crate) fn open(&self) {
        self.lane().open = true;
    }

    /// When the lane has work next: nothing before it is open, now for a review asked
    /// for, else the job's due time.
    pub(crate) fn next_due(&self) -> EngineResult<Option<DateTime<Utc>>> {
        {
            let lane = self.lane();
            if !lane.open {
                return Ok(None);
            }
            if lane.asked.is_some() || lane.recheck {
                return Ok(Some(self.engine.now()));
            }
        }
        self.engine.next_wake(JobKind::DailyReview)
    }

    /// One tick of the lane: the daily time or one missed, then a review asked for.
    pub(crate) async fn tick(self: &Arc<Self>) -> EngineResult<()> {
        if !self.lane().open {
            return Ok(());
        }
        let handler = self.handler();
        let mut ran = self.end_wait(&handler).await?;
        let waited = self.helping();
        let ticked = self.engine.tick(&handler).await?.ran;
        // A run that waited for the model and still does changed nothing.
        ran |= match (waited, self.helping()) {
            (Some(before), Some(after)) if before == after => ticked.iter().any(|id| *id != after),
            _ => !ticked.is_empty(),
        };
        self.look_once().await?;
        let asked = {
            let mut lane = self.lane();
            let asked = lane.asked.take();
            if asked.is_some() {
                lane.starting = asked;
            }
            asked
        };
        if let Some(cause) = asked {
            match self.engine.event(&handler, REVIEW_JOB).await {
                Ok(run) => ran |= run.is_some(),
                Err(e) => {
                    // Still asked for: the lane's next tick tries again.
                    self.ask(cause);
                    return Err(e);
                }
            }
        }
        if ran {
            self.after_run().await;
        }
        Ok(())
    }

    /// The first tick after the lane opened: a review that has never run is asked for, and
    /// so is one for a first task that came while the latest had nothing to look at.
    async fn look_once(&self) -> EngineResult<()> {
        if self.lane().looked {
            return Ok(());
        }
        let store = self.engine.store().clone();
        let never = tokio::task::spawn_blocking(move || store.runs(REVIEW_JOB, 1))
            .await
            .map_err(|e| EngineError::Task(e.to_string()))??
            .is_empty();
        self.lane().looked = true;
        if never {
            self.ask(Cause::First);
            return Ok(());
        }
        let (dir, now) = (self.data_dir.clone(), self.engine.now());
        // Before the tasks are read: one added meanwhile is not missed.
        self.lane().awaiting_first_task = true;
        let waiting = blocking(move || {
            let calendar = CalendarStore::in_dir(&dir);
            let Some(db) = calendar.task_db() else {
                return Ok((false, false));
            };
            let store = ReviewStore::new(db.clone());
            if !store.latest_run()?.is_some_and(|run| run.empty)
                || store.ran_for_first_task_since(day_start(now))?
            {
                return Ok((false, false));
            }
            let tasks = calendar.load().map_err(|e| e.to_string())?.tasks;
            Ok((true, tasks.iter().any(|t| !is_closed(&t.status))))
        })
        .await;
        match waiting {
            Ok((true, false)) => {}
            Ok((true, true)) => {
                self.lane().awaiting_first_task = false;
                self.ask(Cause::FirstTask);
            }
            Ok((false, _)) => self.await_no_first_task(),
            Err(e) => {
                self.await_no_first_task();
                tracing::warn!(error = %e, "the last review could not be read");
            }
        }
        Ok(())
    }

    /// A first task makes no review due, also one that came while that was looked up.
    fn await_no_first_task(&self) {
        let mut lane = self.lane();
        lane.awaiting_first_task = false;
        lane.asked = lane.asked.filter(|asked| *asked != Cause::FirstTask);
    }

    fn ask(&self, cause: Cause) {
        self.lane().asked.get_or_insert(cause);
    }

    /// A task was saved. True when it is the first open one after a review with none, so a
    /// review is due now.
    fn task_saved(&self, task: &TodoItem) -> bool {
        if is_closed(&task.status) {
            return false;
        }
        let mut lane = self.lane();
        if !std::mem::take(&mut lane.awaiting_first_task) {
            return false;
        }
        lane.asked.get_or_insert(Cause::FirstTask);
        true
    }

    /// After a run ended: a failed one is told in the Inbox, and the page reads again.
    async fn after_run(&self) {
        let store = self.engine.store().clone();
        let _telling = self.telling.lock().await;
        let latest = blocking(move || store.runs(REVIEW_JOB, 1).map_err(|e| e.to_string())).await;
        match latest {
            Ok(runs) => {
                if runs.first().is_some_and(|r| r.state == RunState::Failed) {
                    let title = "Today's review couldn't run".to_string();
                    self.sink
                        .post(item(InboxStatus::Failed, title, None, 0, 0))
                        .await;
                }
            }
            Err(e) => tracing::warn!(error = %e, "how the review ended could not be read"),
        }
        self.sink.changed();
    }

    /// Why `run` runs. An event's run taken up again after a crash has forgotten; it counts
    /// as the user's.
    fn cause_of(&self, run: &Run) -> Cause {
        match run.trigger {
            Trigger::Schedule | Trigger::CatchUp => Cause::Schedule,
            Trigger::Event | Trigger::Manual | Trigger::Retry => {
                self.lane().starting.unwrap_or(Cause::User)
            }
        }
    }

    async fn run(&self, run: &Run) -> Handled {
        // Its checks are done and shown: only the model's turn is left.
        let helping = self.lane().helping.take();
        if let Some(ending) = helping.filter(|ending| ending.run_id == run.id) {
            return self.help(run, ending).await;
        }
        let cause = self.cause_of(run);
        self.sink.changed();
        match self.look_over(run, cause).await {
            Ok(handled) => handled,
            Err(detail) => {
                self.lane().awaiting_first_task = false;
                Handled::Transient {
                    code: TASKS_UNAVAILABLE.to_string(),
                    detail,
                }
            }
        }
    }

    async fn look_over(&self, run: &Run, cause: Cause) -> Result<Handled, String> {
        let now = self.engine.now();
        // Before the tasks are read: one added meanwhile is not missed.
        self.lane().awaiting_first_task = true;
        let (store, loaded) = match self.look().await? {
            Look::NoTasks => {
                self.lane().awaiting_first_task = false;
                return Ok(Handled::Skipped {
                    summary: "Tasks are not in the database yet.".to_string(),
                });
            }
            Look::Loaded(store, loaded) => (store, loaded),
        };
        if loaded.tasks.iter().all(|t| is_closed(&t.status)) {
            return self.nothing_to_look_at(store, run, cause, now).await;
        }
        // This review sees the task that asked for another.
        self.await_no_first_task();
        let duplicates = duplicates::find(&store, self.titles.as_ref(), &loaded, now).await?;
        let run_id = run.id.clone();
        let note = duplicates.note.clone();
        // Let go before the model's turn, which may take as long as it likes.
        let summary = {
            let _telling = self.telling.lock().await;
            let (summary, told) =
                blocking(move || conclude(&store, &loaded, &duplicates, &run_id, cause, now))
                    .await?;
            self.tell(told).await;
            summary
        };
        let ending = Ending {
            run_id: run.id.clone(),
            summary,
            note,
        };
        Ok(self.help(run, ending).await)
    }

    /// Ends a run that found no open task. It does not use up the day: the first one to
    /// appear starts another, once a day.
    async fn nothing_to_look_at(
        &self,
        store: ReviewStore,
        run: &Run,
        cause: Cause,
        now: DateTime<Utc>,
    ) -> Result<Handled, String> {
        let record = ReviewRun {
            run_id: run.id.clone(),
            cause,
            empty: true,
            more: 0,
            duplicates_skipped: None,
        };
        let _telling = self.telling.lock().await;
        let had_its_turn = blocking(move || {
            store.record(&record, &[], now)?;
            store.prune(now)?;
            store.ran_for_first_task_since(day_start(now))
        })
        .await?;
        if had_its_turn {
            self.await_no_first_task();
        }
        self.sink.resolve(ITEM).await;
        Ok(Handled::Skipped {
            summary: "No open tasks yet".to_string(),
        })
    }

    async fn look(&self) -> Result<Look, String> {
        let (dir, engine) = (self.data_dir.clone(), self.engine.store().clone());
        blocking(move || look(&dir, &engine)).await
    }

    /// Shows the review's item as it is now, or takes it away.
    async fn tell(&self, told: Option<NewInboxItem>) {
        match told {
            Some(item) => self.sink.post(item).await,
            None => self.sink.resolve(ITEM).await,
        }
    }
}

/// Reads the tasks, their links and projects, and the questions repeating tasks wait on.
fn look(dir: &Path, engine: &EngineStore) -> Result<Look, String> {
    let calendar = CalendarStore::in_dir(dir);
    let Some(db) = calendar.task_db().cloned() else {
        return Ok(Look::NoTasks);
    };
    let tasks = calendar.load().map_err(|e| e.to_string())?.tasks;
    let loaded = load(&db, engine, tasks)?;
    Ok(Look::Loaded(ReviewStore::new(db), loaded))
}

fn load(db: &TaskDb, engine: &EngineStore, tasks: Vec<TodoItem>) -> Result<Loaded, String> {
    let mut waits = Vec::new();
    for job in engine
        .jobs(JobKind::TaskRepeat)
        .map_err(|e| e.to_string())?
    {
        let waiting = engine
            .active_run(&job.id)
            .map_err(|e| e.to_string())?
            .filter(|run| {
                run.state == RunState::Waiting && run.wait_reason == Some(WaitReason::Decision)
            });
        if let Some(run) = waiting {
            if let Some(since) = parse_instant(&run.created_at) {
                waits.push(RepeatWait {
                    task_id: job.subject,
                    run_id: run.id,
                    since,
                });
            }
        }
    }
    Ok(Loaded {
        tasks,
        links: db.links(None)?,
        projects: db.projects(None)?,
        waits,
    })
}

/// Applies the rules and keeps what they found, without what the user set aside. What is told is read back, so a run taken up again after a crash says what it said.
fn conclude(
    store: &ReviewStore,
    loaded: &Loaded,
    duplicates: &Duplicates,
    run_id: &str,
    cause: Cause,
    now: DateTime<Utc>,
) -> Result<(String, Option<NewInboxItem>), String> {
    let dismissed = store.dismissed(now)?;
    let mut found: Vec<NewFinding> = Rules::new(loaded.facts(&duplicates.pairs, now))
        .findings()
        .into_iter()
        .filter(|f| !dismissed.contains(&f.fact_key()))
        .collect();
    let more = found.len().saturating_sub(MAX_FINDINGS);
    found.truncate(MAX_FINDINGS);
    store.record(
        &ReviewRun {
            run_id: run_id.to_string(),
            cause,
            empty: false,
            more,
            duplicates_skipped: duplicates.skipped,
        },
        &found,
        now,
    )?;
    store.prune(now)?;
    wrap_up(store, run_id, duplicates.note.as_deref())
}

/// The summary of a recorded run and what the Inbox shows of it. `note` is what it did not
/// check.
fn wrap_up(
    store: &ReviewStore,
    run_id: &str,
    note: Option<&str>,
) -> Result<(String, Option<NewInboxItem>), String> {
    let states: Vec<(Rule, FindingState)> = store
        .findings(run_id)?
        .iter()
        .map(|f| (f.found.rule, f.state))
        .collect();
    let rules: Vec<Rule> = states.iter().map(|(rule, _)| *rule).collect();
    let mut summary = summary(&rules);
    if let Some(note) = note {
        summary.push_str(". ");
        summary.push_str(note);
    }
    Ok((summary, told(&states)))
}

struct ReviewHandler {
    review: Arc<Review>,
}

#[async_trait]
impl JobHandler for ReviewHandler {
    fn kind(&self) -> JobKind {
        JobKind::DailyReview
    }

    async fn run(&self, _job: &Job, run: &Run) -> Handled {
        self.review.run(run).await
    }

    /// The review asks no question, so a run of it never waits for an answer and none is
    /// folded into a later time.
    async fn folded(&self, _job: &Job, _run: &Run) {}

    /// Each failed run is told as it ends ([`Review::after_run`]), and the next launch
    /// takes the job off hold ([`ensure_job`]).
    async fn held(&self, _job: &Job, _run: &Run) {}
}

/// Opens the review's lane once the window is up and the search model's warm-up is over.
/// Never on the launch path, and never in a launch probe, whose scenes hold their own
/// review.
pub fn window_ready(app: &AppHandle) {
    if crate::launch_probe::requested() {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        crate::search_warmup::settled(WARM_UP_GRACE).await;
        crate::engine_commands::open_review(&app).await;
    });
}

/// A task changed: the first open one after a review with none makes the next one due.
pub fn on_calendar_change(app: &AppHandle, change: &CalendarChange) {
    let CalendarChange::TaskSaved(task) = change else {
        return;
    };
    if crate::engine_commands::review_if_open(app).is_some_and(|review| review.task_saved(task)) {
        crate::engine_commands::wake(app);
    }
}

/// The review for other modules' tests: over a temporary data folder, on a clock the test
/// moves, telling nobody.
#[cfg(test)]
pub(crate) mod testing {
    use super::*;

    struct QuietSink;

    #[async_trait]
    impl ReviewSink for QuietSink {
        async fn post(&self, _item: NewInboxItem) {}
        async fn resolve(&self, _id: &str) {}
        fn changed(&self) {}
    }

    /// A computer without the search models.
    pub struct NoTitles;

    #[async_trait]
    impl TitleModel for NoTitles {
        async fn embed(&self, _titles: Vec<String>) -> Result<Option<Vec<Vec<f32>>>, String> {
            Ok(None)
        }
    }

    /// The review of the tasks in `dir`, its lane open; [`Review::ensure_job`] makes its job.
    pub fn review(dir: &Path, clock: Arc<crate::task_repeat::testing::TestClock>) -> Review {
        let store = Arc::new(EngineStore::open(&dir.join("shodh.db"), None).unwrap());
        let engine = Arc::new(Engine::with_clock(store, clock, "agent-review-test"));
        let review = Review::new(engine, dir, Arc::new(QuietSink), Arc::new(NoTitles));
        review.open();
        review
    }
}

#[cfg(test)]
#[path = "review_tests.rs"]
mod tests;
