use super::*;
use chrono::NaiveDate;
use shodh_rag::engine::lease::lease_cutoff;
use shodh_rag::engine::ledger::{Ledger, Spender};
use shodh_rag::engine::schedule::WeekDay;
use shodh_rag::engine::store::{HoldReason, NewRun};

use crate::calendar_store::{NewTask, TaskPatch};
use crate::task_repeat::testing::{local, repeats, TestClock};
use crate::task_repeat::{copy_id, Choice};

/// What the review told the app.
#[derive(Default)]
pub(super) struct Told {
    pub(super) posted: Vec<NewInboxItem>,
    pub(super) resolved: usize,
    pub(super) changed: usize,
}

#[derive(Default)]
pub(super) struct RecordingSink(Mutex<Told>);

impl RecordingSink {
    pub(super) fn told(&self) -> MutexGuard<'_, Told> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

#[async_trait]
impl ReviewSink for RecordingSink {
    async fn post(&self, item: NewInboxItem) {
        self.told().posted.push(item);
    }
    async fn resolve(&self, id: &str) {
        assert_eq!(id, ITEM);
        self.told().resolved += 1;
    }
    fn changed(&self) {
        self.told().changed += 1;
    }
}

pub(super) struct Env {
    pub(super) dir: tempfile::TempDir,
    pub(super) clock: Arc<TestClock>,
    pub(super) engine: Arc<Engine>,
    pub(super) sink: Arc<RecordingSink>,
    pub(super) review: Arc<Review>,
}

/// Friday 11 December 2026, 09:30 on this computer.
pub(super) fn friday() -> DateTime<Utc> {
    local(2026, 12, 11, 9, 30)
}

/// A review over a new `shodh.db`, its lane open, its job made at `now`.
pub(super) async fn env_at(now: DateTime<Utc>) -> Env {
    let e = env_without_tasks(now).await;
    let db = TaskDb::open(&e.dir.path().join("shodh.db"), None).unwrap();
    crate::task_db::use_database(e.dir.path(), Arc::new(db));
    e
}

async fn env_without_tasks(now: DateTime<Utc>) -> Env {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(EngineStore::open(&dir.path().join("shodh.db"), None).unwrap());
    let clock = Arc::new(TestClock(Mutex::new(now)));
    let engine = Arc::new(Engine::with_clock(store, clock.clone(), "review-test"));
    let sink = Arc::new(RecordingSink::default());
    let review = Arc::new(Review::new(engine.clone(), dir.path(), sink.clone()));
    review.ensure_job().await.unwrap();
    review.open();
    Env {
        dir,
        clock,
        engine,
        sink,
        review,
    }
}

impl Env {
    pub(super) fn calendar(&self) -> CalendarStore {
        CalendarStore::in_dir(self.dir.path())
    }

    pub(super) fn store(&self) -> ReviewStore {
        ReviewStore::new(self.calendar().task_db().unwrap().clone())
    }

    pub(super) fn add(&self, title: &str, due: Option<&str>) -> TodoItem {
        self.calendar()
            .update(|d| {
                d.insert_task(NewTask {
                    title: title.to_string(),
                    due_date: due.map(str::to_string),
                    ..NewTask::default()
                })
            })
            .unwrap()
    }

    pub(super) fn patch(&self, id: &str, patch: &TaskPatch) -> TodoItem {
        self.calendar()
            .update(|d| d.patch_task(id, patch).map(|(_, after, _)| after))
            .unwrap()
    }

    pub(super) fn runs(&self) -> Vec<Run> {
        self.engine.store().runs(REVIEW_JOB, 50).unwrap()
    }

    pub(super) fn latest(&self) -> Run {
        self.runs().remove(0)
    }

    /// The findings of the latest review.
    pub(super) fn findings(&self) -> Vec<store::Finding> {
        let store = self.store();
        let run = store.latest_run().unwrap().unwrap();
        store.findings(&run.run_id).unwrap()
    }

    /// The clock moves to `now` and the lane ticks.
    pub(super) async fn tick_at(&self, now: DateTime<Utc>) {
        self.clock.set(now);
        self.review.tick().await.unwrap();
    }

    /// 09:00 of a day of December 2026.
    pub(super) async fn nine_on(&self, day: u32) {
        self.tick_at(local(2026, 12, day, 9, 0)).await;
    }
}

pub(super) fn due(value: &str) -> TaskPatch {
    TaskPatch {
        due_date: Some(Some(value.to_string())),
        ..TaskPatch::default()
    }
}

pub(super) fn status(value: &str) -> TaskPatch {
    TaskPatch {
        status: Some(value.to_string()),
        ..TaskPatch::default()
    }
}

#[tokio::test]
async fn the_review_job_is_made_once_daily_at_nine_and_catches_up_once() {
    let e = env_at(local(2026, 12, 8, 8, 0)).await;
    e.review.ensure_job().await.unwrap();
    let jobs = e.engine.store().jobs(JobKind::DailyReview).unwrap();
    assert_eq!(jobs.len(), 1);
    let job = &jobs[0];
    let nine = Schedule::Daily {
        at: NaiveTime::from_hms_opt(9, 0, 0).unwrap(),
    };
    assert_eq!(job.id, REVIEW_JOB);
    assert_eq!(job.schedule, Some(nine.clone()));
    assert_eq!(job.overlap, Overlap::Skip);
    assert_eq!(job.catch_up, CatchUp::Once);
    assert_eq!(job.max_attempts, 3);
    assert_eq!(job.created_by, CreatedBy::System);

    // A changed schedule is put back, and a job that kept failing gets another chance.
    let changed = JobPatch {
        schedule: Some(Schedule::Daily {
            at: NaiveTime::from_hms_opt(15, 0, 0).unwrap(),
        }),
        hold_reason: Some(Some(HoldReason::Failing)),
        ..JobPatch::default()
    };
    e.engine
        .store()
        .update_job(REVIEW_JOB, &changed, e.engine.now())
        .unwrap();
    e.review.ensure_job().await.unwrap();
    let job = e.engine.store().job(REVIEW_JOB).unwrap().unwrap();
    assert_eq!(job.schedule, Some(nine));
    assert_eq!(job.hold_reason, None);

    // The first review runs at once, whatever the hour.
    e.add("Write intro", None);
    e.tick_at(local(2026, 12, 8, 8, 0)).await;
    assert_eq!(e.runs().len(), 1);
    assert_eq!(e.latest().trigger, Trigger::Event);
    // Then daily; three days asleep make one run.
    e.nine_on(8).await;
    assert_eq!(e.runs().len(), 2);
    e.tick_at(local(2026, 12, 11, 11, 0)).await;
    assert_eq!(e.runs().len(), 3, "the missed days are caught up once");
    assert_eq!(e.latest().trigger, Trigger::CatchUp);
    e.tick_at(local(2026, 12, 11, 11, 5)).await;
    assert_eq!(e.runs().len(), 3);
}

#[tokio::test]
async fn nothing_runs_until_the_window_is_up() {
    let e = env_at(friday()).await;
    e.review.lane().open = false;
    e.add("Write intro", Some("2026-12-08"));
    e.tick_at(friday()).await;
    e.nine_on(12).await;
    assert!(e.runs().is_empty());
    assert_eq!(e.review.next_due().unwrap(), None, "no wake is asked for");
    e.review.open();
    e.nine_on(12).await;
    assert_eq!(e.runs().len(), 1, "the time missed is the first review");
}

#[tokio::test]
async fn an_empty_review_runs_again_when_the_first_task_appears() {
    let e = env_at(friday()).await;
    e.tick_at(friday()).await;
    assert_eq!(e.latest().state, RunState::Skipped);
    assert_eq!(e.latest().summary.as_deref(), Some("No open tasks yet"));
    assert!(e.sink.told().posted.is_empty(), "nothing is posted");

    // The first open task makes the review due, once.
    let task = e.add("Write intro", Some("2026-12-08"));
    let mut closed = task.clone();
    closed.status = "completed".to_string();
    assert!(!e.review.task_saved(&closed));
    assert!(e.review.task_saved(&task));
    assert!(!e.review.task_saved(&task), "never once per change");
    assert_eq!(e.review.next_due().unwrap(), Some(friday()));
    e.tick_at(friday() + TimeDelta::minutes(1)).await;
    assert_eq!(e.runs().len(), 2);
    assert_eq!(e.latest().state, RunState::Succeeded);
    assert_eq!(e.findings().len(), 1);
    assert!(!e.review.task_saved(&task), "it found tasks");

    // Emptied and asked for again the same day: the first task's turn is used up.
    e.patch(&task.id, &status("completed"));
    e.review.ask(Cause::User);
    e.tick_at(friday() + TimeDelta::minutes(5)).await;
    assert_eq!(e.latest().state, RunState::Skipped);
    let second = e.add("Run baselines", None);
    assert!(!e.review.task_saved(&second), "at most once a day");
    e.patch(&second.id, &status("completed"));

    // The next day has a turn of its own, and it outlives a restart.
    e.nine_on(12).await;
    assert_eq!(e.latest().state, RunState::Skipped);
    let runs = e.runs().len();
    e.add("Draft memo", None);
    let restarted = Arc::new(Review::new(e.engine.clone(), e.dir.path(), e.sink.clone()));
    restarted.open();
    e.clock.set(local(2026, 12, 12, 10, 0));
    restarted.tick().await.unwrap();
    assert_eq!(e.runs().len(), runs + 1);
    assert_eq!(e.latest().state, RunState::Succeeded);
}

#[tokio::test]
async fn a_first_task_added_while_the_last_review_is_read_is_not_missed() {
    let e = env_at(friday()).await;
    e.tick_at(friday()).await;
    assert_eq!(e.latest().state, RunState::Skipped);
    let restarted = Arc::new(Review::new(e.engine.clone(), e.dir.path(), e.sink.clone()));
    restarted.open();
    // The tasks cannot be read while they are held here; the review must be listening for
    // a first one by then.
    let (calendar, review) = (e.calendar(), restarted.clone());
    let (held, holding) = tokio::sync::oneshot::channel();
    let listening = tokio::task::spawn_blocking(move || {
        calendar.update(move |_| {
            let _ = held.send(());
            let until = std::time::Instant::now() + Duration::from_secs(10);
            while !review.lane().awaiting_first_task && std::time::Instant::now() < until {
                std::thread::yield_now();
            }
            let listening = review.lane().awaiting_first_task;
            Ok(listening)
        })
    });
    holding.await.unwrap();
    restarted.tick().await.unwrap();
    assert!(listening.await.unwrap().unwrap());
    let first = e.add("Write intro", None);
    assert!(restarted.task_saved(&first));
}

#[tokio::test]
async fn a_review_asked_for_that_could_not_start_is_still_asked_for() {
    let e = env_at(friday()).await;
    e.add("Write intro", Some("2026-12-08"));
    e.tick_at(friday()).await;
    assert_eq!(e.runs().len(), 1);
    let raw = rusqlite::Connection::open(e.dir.path().join("shodh.db")).unwrap();
    raw.execute_batch(
        "CREATE TRIGGER disk_full BEFORE INSERT ON engine_run
         BEGIN SELECT RAISE(ABORT, 'disk full'); END;",
    )
    .unwrap();
    e.review.ask(Cause::User);
    assert!(e.review.tick().await.is_err());
    assert_eq!(e.review.lane().asked, Some(Cause::User));
    raw.execute_batch("DROP TRIGGER disk_full;").unwrap();
    e.review.tick().await.unwrap();
    assert_eq!(e.runs().len(), 2);
    assert_eq!(e.store().latest_run().unwrap().unwrap().cause, Cause::User);
    assert_eq!(e.review.lane().asked, None);
}

#[tokio::test]
async fn no_task_database_skips_with_a_reason() {
    let e = env_without_tasks(friday()).await;
    e.tick_at(friday()).await;
    assert_eq!(e.latest().state, RunState::Skipped);
    assert_eq!(
        e.latest().summary.as_deref(),
        Some("Tasks are not in the database yet.")
    );
    assert!(e.sink.told().posted.is_empty());
}

/// The duplicates of the latest review, as (newer, older).
fn duplicates(e: &Env) -> Vec<(String, String)> {
    e.findings()
        .into_iter()
        .map(|f| {
            assert_eq!(f.found.rule, Rule::Duplicate);
            (f.found.task_id, f.found.other_id.unwrap())
        })
        .collect()
}

fn add_to(e: &Env, title: &str, project: Option<&str>) -> String {
    e.calendar()
        .update(|d| {
            d.insert_task(NewTask {
                title: title.to_string(),
                workspace_id: Some("w".to_string()),
                project: project.map(str::to_string),
                ..NewTask::default()
            })
        })
        .unwrap()
        .id
}

#[tokio::test]
async fn duplicates_pair_titles_within_a_project_only() {
    let e = env_at(friday()).await;
    let first = add_to(&e, "Run baselines", Some("Alpha"));
    let again = add_to(&e, "  Run the BASELINES ", Some("Alpha"));
    let third = add_to(&e, "Baselines run.", Some("Alpha"));
    let ablations = add_to(&e, "Run ablations", Some("Alpha"));
    // The same words in another project, in none, and as pairs already told apart.
    add_to(&e, "Run baselines", Some("Beta"));
    add_to(&e, "Run baselines", None);
    add_to(&e, "Run baselines", None);
    let related = add_to(&e, "Write intro", Some("Gamma"));
    let other = add_to(&e, "Write the intro", Some("Gamma"));
    let db = e.calendar().task_db().unwrap().clone();
    db.link(&related, "relates", &other, &crate::task_db::Actor::user())
        .unwrap();
    let parent = add_to(&e, "Draft memo", Some("Delta"));
    let child = add_to(&e, "Draft the memo", Some("Delta"));
    let sub_issue = TaskPatch {
        parent_id: Some(Some(parent)),
        ..TaskPatch::default()
    };
    e.patch(&child, &sub_issue);
    e.tick_at(friday()).await;
    assert_eq!(
        duplicates(&e),
        [
            (again.clone(), first.clone()),
            (third.clone(), first.clone())
        ],
        "each against the oldest"
    );
    assert_eq!(
        e.latest().summary.as_deref(),
        Some("2 suggestions (2 duplicate)")
    );

    // Titles are read as they are at each review.
    let rename = |title: &str| TaskPatch {
        title: Some(title.to_string()),
        ..TaskPatch::default()
    };
    e.patch(&again, &rename("Run the baselines twice"));
    e.patch(&ablations, &rename("Run the baselines"));
    e.nine_on(12).await;
    assert_eq!(duplicates(&e), [(third, first.clone()), (ablations, first)]);
}

#[tokio::test]
async fn a_repeating_tasks_copies_are_never_duplicates() {
    let e = env_at(friday()).await;
    let first = add_to(&e, "Submit timesheet", Some("Alpha"));
    e.patch(&first, &due("2026-12-14T17:00"));
    let series = repeats(e.dir.path(), e.clock.clone());
    let every_monday = Schedule::Weekly {
        days: vec![WeekDay::Mon],
        at: NaiveTime::from_hms_opt(17, 0, 0).unwrap(),
    };
    series
        .set(&first, every_monday, CreatedBy::User)
        .await
        .unwrap();
    // The first stands for Monday the 14th; it is still open a week later, when the series
    // asks and the next one is made.
    e.clock.set(local(2026, 12, 21, 17, 1));
    series.tick().await.unwrap();
    let job = e
        .engine
        .store()
        .jobs(JobKind::TaskRepeat)
        .unwrap()
        .remove(0);
    series.decide(&job.id, Choice::Make).await.unwrap();
    let copy = copy_id(&job.id, "202612281700");
    let tasks = e.calendar().load().unwrap();
    let (old, new) = (tasks.task(&first).unwrap(), tasks.task(&copy).unwrap());
    assert_eq!(old.status, "pending");
    assert_eq!((&new.title, &new.project_id), (&old.title, &old.project_id));
    e.patch(&first, &due("2026-12-30T17:00"));
    // A task that does not repeat, of the same title.
    add_to(&e, "Submit the timesheet", Some("Alpha"));
    let older = add_to(&e, "Run baselines", Some("Alpha"));
    let newer = add_to(&e, "Run the baselines", Some("Alpha"));
    e.nine_on(22).await;
    assert_eq!(duplicates(&e), [(newer, older)], "none of the series");
}

#[tokio::test]
async fn a_large_projects_duplicates_are_found() {
    let e = env_at(friday()).await;
    let first = add_to(&e, "Run baselines", Some("Archive"));
    e.calendar()
        .update(|d| {
            for i in 0..600 {
                d.insert_task(NewTask {
                    title: format!("Task {i}"),
                    workspace_id: Some("w".to_string()),
                    project: Some("Archive".to_string()),
                    ..NewTask::default()
                })?;
            }
            Ok(())
        })
        .unwrap();
    let again = add_to(&e, "Run the baselines", Some("Archive"));
    e.tick_at(friday()).await;
    assert_eq!(duplicates(&e), [(again, first)]);
}

#[tokio::test]
async fn a_dismissed_finding_stays_hidden_14_days_and_returns_on_day_15() {
    let e = env_at(friday()).await;
    e.add("Write intro", Some("2026-12-08"));
    e.tick_at(friday()).await;
    let finding = e.findings().remove(0);
    assert!(e.store().dismiss(&finding, e.engine.now()).unwrap());
    for day in 12..=25 {
        e.nine_on(day).await;
        assert!(e.findings().is_empty(), "{day} December");
    }
    e.nine_on(26).await;
    assert_eq!(e.findings().len(), 1, "the fifteenth day");
}

#[tokio::test]
async fn a_dismissal_lapses_when_its_facts_change() {
    let e = env_at(friday()).await;
    let task = e.add("Write intro", Some("2026-12-08"));
    e.tick_at(friday()).await;
    let finding = e.findings().remove(0);
    assert!(e.store().dismiss(&finding, e.engine.now()).unwrap());
    e.nine_on(12).await;
    assert!(e.findings().is_empty());
    e.patch(&task.id, &due("2026-12-10"));
    e.nine_on(13).await;
    assert_eq!(e.findings()[0].found.reason, "Overdue since Thu 10 Dec");
}

#[tokio::test]
async fn a_dismissed_finding_does_not_make_room_for_a_lower_rule() {
    let e = env_at(friday()).await;
    let late = e.add("Write intro", Some("2026-12-12"));
    let blocker = e.add("Run baselines", Some("2026-12-20"));
    e.calendar()
        .task_db()
        .unwrap()
        .link(
            &blocker.id,
            "blocks",
            &late.id,
            &crate::task_db::Actor::user(),
        )
        .unwrap();
    e.tick_at(friday()).await;
    let finding = e.findings().remove(0);
    assert_eq!(finding.found.rule, Rule::DueBeforeBlocker);
    assert!(e.store().dismiss(&finding, e.engine.now()).unwrap());
    e.nine_on(12).await;
    assert!(e.findings().is_empty(), "due soon is not said instead");
}

#[tokio::test]
async fn a_resumed_run_makes_no_second_finding() {
    let e = env_at(friday()).await;
    e.add("Write intro", Some("2026-12-08"));
    let store = e.engine.store();
    let new = NewRun {
        id: "r1".to_string(),
        job_id: REVIEW_JOB.to_string(),
        trigger: Trigger::Schedule,
        scheduled_for: Some(friday()),
        missed: 0,
        state: RunState::Queued,
        summary: None,
    };
    store.insert_run(&new, friday()).unwrap().unwrap();
    // A process that wrote its findings and died before it could end the run.
    store
        .claim(
            "r1",
            "dead",
            false,
            false,
            friday(),
            &lease_cutoff(friday()),
        )
        .unwrap()
        .unwrap();
    let Look::Loaded(tables, loaded) = e.review.look().await.unwrap() else {
        panic!("the tasks are there");
    };
    conclude(&tables, &loaded, "r1", Cause::Schedule, friday()).unwrap();
    let first = e.findings();
    assert_eq!(first.len(), 1);

    e.tick_at(friday() + TimeDelta::minutes(20)).await;
    let run = store.run("r1").unwrap().unwrap();
    assert_eq!(run.state, RunState::Succeeded);
    assert_eq!(run.summary.as_deref(), Some("1 suggestion (1 overdue)"));
    assert_eq!(e.findings(), first);
}

#[tokio::test]
async fn a_new_run_supersedes_yesterdays_open_findings() {
    let e = env_at(friday()).await;
    e.add("Write intro", Some("2026-12-08"));
    e.tick_at(friday()).await;
    let yesterday = e.findings().remove(0);
    e.nine_on(12).await;
    assert_eq!(
        e.store().finding(&yesterday.id).unwrap().unwrap().state,
        FindingState::Superseded
    );
    let today = e.findings();
    assert_eq!(today.len(), 1);
    assert_eq!(today[0].state, FindingState::Open);
    assert_ne!(today[0].id, yesterday.id);
}

#[tokio::test]
async fn one_inbox_item_updated_never_repeated() {
    let e = env_at(friday()).await;
    let intro = e.add("Write intro", Some("2026-12-08"));
    e.add("Run baselines", Some("2026-12-12"));
    e.tick_at(friday()).await;
    {
        let told = e.sink.told();
        assert_eq!(told.posted.len(), 1);
        let item = &told.posted[0];
        assert_eq!(item.id, "review");
        assert_eq!(item.kind, InboxKind::Review);
        assert_eq!(item.status, InboxStatus::NeedsYou);
        assert_eq!(item.title, "Today's review: 2 suggestions");
        assert_eq!(item.detail.as_deref(), Some("1 overdue · 1 due soon"));
        assert_eq!(item.data, json!({"open": 2, "total": 2}));
        assert_eq!(
            item.link,
            Some(InboxLink::new(
                "tasks",
                Some(json!({"kind": "issues", "view": "review"}))
            ))
        );
        assert!(told.changed >= 2, "told at the start and at the end");
    }
    assert_eq!(
        e.latest().summary.as_deref(),
        Some("2 suggestions (1 overdue, 1 due soon)")
    );
    e.patch(&intro.id, &status("completed"));
    e.nine_on(12).await;
    {
        let told = e.sink.told();
        assert!(told.posted.iter().all(|i| i.id == "review"));
        assert_eq!(
            told.posted.last().unwrap().title,
            "Today's review: 1 suggestion"
        );
        assert_eq!(told.resolved, 0);
    }
    // Nothing to suggest: the item goes.
    for task in e.calendar().load().unwrap().tasks {
        e.patch(&task.id, &due("2026-12-30"));
    }
    e.nine_on(13).await;
    assert_eq!(e.sink.told().resolved, 1);
    assert_eq!(e.latest().summary.as_deref(), Some("No suggestions"));
}

#[tokio::test]
async fn at_most_twenty_findings_are_kept_and_the_rest_counted() {
    let e = env_at(friday()).await;
    for i in 0..23 {
        e.add(&format!("Task {i}"), Some("2026-12-08"));
    }
    e.tick_at(friday()).await;
    assert_eq!(e.findings().len(), MAX_FINDINGS);
    assert_eq!(e.store().latest_run().unwrap().unwrap().more, 3);
}

#[tokio::test]
async fn a_review_that_cannot_read_the_tasks_says_so_once_it_gives_up() {
    let e = env_at(friday()).await;
    e.add("Write intro", Some("2026-12-08"));
    let raw = rusqlite::Connection::open(e.dir.path().join("shodh.db")).unwrap();
    raw.execute_batch("ALTER TABLE review_dismissal RENAME TO review_dismissal_gone;")
        .unwrap();
    e.tick_at(friday()).await;
    assert_eq!(e.latest().state, RunState::Waiting, "tried again later");
    assert!(e.sink.told().posted.is_empty());
    e.tick_at(friday() + TimeDelta::minutes(2)).await;
    e.tick_at(friday() + TimeDelta::minutes(10)).await;
    assert_eq!(e.latest().state, RunState::Failed);
    {
        let told = e.sink.told();
        assert_eq!(told.posted.len(), 1);
        assert_eq!(told.posted[0].status, InboxStatus::Failed);
        assert_eq!(told.posted[0].title, "Today's review couldn't run");
    }
    raw.execute_batch("ALTER TABLE review_dismissal_gone RENAME TO review_dismissal;")
        .unwrap();
    e.nine_on(12).await;
    assert_eq!(
        e.sink.told().posted.last().unwrap().status,
        InboxStatus::NeedsYou,
        "the same item, now with what it found"
    );
}

#[tokio::test]
async fn a_question_a_repeating_task_waits_on_is_mentioned_after_three_days() {
    let e = env_at(friday()).await;
    let copy = e.add("Submit timesheet", None);
    let store = e.engine.store();
    let asked = friday() - TimeDelta::days(4);
    store
        .create_job(
            &NewJob {
                id: "series".to_string(),
                kind: JobKind::TaskRepeat,
                subject: copy.id.clone(),
                title: copy.title.clone(),
                schedule: None,
                input: json!({}),
                overlap: Overlap::Skip,
                catch_up: CatchUp::Once,
                max_attempts: 1,
                created_by: CreatedBy::User,
                provenance: json!({}),
            },
            asked,
        )
        .unwrap();
    let new = NewRun {
        id: "asks".to_string(),
        job_id: "series".to_string(),
        trigger: Trigger::Manual,
        scheduled_for: None,
        missed: 0,
        state: RunState::Queued,
        summary: None,
    };
    store.insert_run(&new, asked).unwrap().unwrap();
    rusqlite::Connection::open(e.dir.path().join("shodh.db"))
        .unwrap()
        .execute(
            "UPDATE engine_run SET state = 'waiting', wait_reason = 'decision'
              WHERE id = 'asks'",
            [],
        )
        .unwrap();
    e.tick_at(friday()).await;
    let findings = e.findings();
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0].found.rule, Rule::RepeatWaiting);
    assert_eq!(findings[0].found.reason, "Waiting on you 4 days");
    assert_eq!(findings[0].found.fix, None);
}

#[tokio::test]
async fn the_review_never_notifies() {
    let e = env_at(friday()).await;
    e.add("Write intro", Some("2026-12-08"));
    e.tick_at(friday()).await;
    e.nine_on(12).await;
    // The app announces an Inbox item only while a folder is indexed
    // (`notifications::on_inbox_item`); the review's items are never of that kind.
    let told = e.sink.told();
    assert_eq!(told.posted.len(), 2);
    assert!(told.posted.iter().all(|i| i.kind == InboxKind::Review));
}

#[test]
fn review_code_never_calls_notify() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/review");
    let mut read = 0;
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if !name.ends_with(".rs") || name.ends_with("_tests.rs") {
            continue;
        }
        read += 1;
        let text = std::fs::read_to_string(&path).unwrap();
        for word in ["notify", "notifications", "notification"] {
            assert!(!text.contains(word), "{name} mentions {word}");
        }
    }
    assert!(read >= 3, "the review's sources are read");
}

#[tokio::test]
async fn checks_run_with_model_help_off_and_record_no_call() {
    let e = env_at(friday()).await;
    e.add("Write intro", Some("2026-12-08"));
    e.tick_at(friday()).await;
    e.nine_on(12).await;
    assert_eq!(e.runs().len(), 2);
    let ledger = Ledger::open(&e.dir.path().join("shodh.db"), None).unwrap();
    for day in [11, 12] {
        let day = NaiveDate::from_ymd_opt(2026, 12, day).unwrap();
        assert_eq!(ledger.count(day, Spender::Review).unwrap(), 0);
    }
    assert!(e
        .runs()
        .iter()
        .all(|r| r.used_calls == 0 && r.planned_calls == 0));
}
