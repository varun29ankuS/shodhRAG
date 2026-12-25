use super::super::store::DISMISSED_DAYS;
use super::super::testing::NoTitles;
use super::super::tests::{due, env_at, friday, status, Env};
use super::super::ReviewSink;
use super::*;
use async_trait::async_trait;
use chrono::TimeDelta;
use serde_json::json;
use shodh_rag::inbox::InboxStatus;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::Notify;

use crate::calendar_store::NewTask;
use crate::task_db::TaskChange;

/// A review of one overdue task, run on Friday 11 December 2026.
async fn overdue() -> (Env, TodoItem, ReviewFinding) {
    let e = env_at(friday()).await;
    let task = e.add("Write intro", Some("2026-12-08"));
    e.tick_at(friday()).await;
    let finding = e.review.today().await.unwrap().findings.remove(0);
    (e, task, finding)
}

fn task(e: &Env, id: &str) -> TodoItem {
    e.calendar().load().unwrap().task(id).unwrap().clone()
}

fn history(e: &Env, id: &str) -> Vec<TaskChange> {
    e.calendar().task_db().unwrap().history(id).unwrap()
}

/// Two tasks of one project whose titles say the same, and a review that found the newer
/// one: seeded as the duplicates check stores it. Returns (older, newer, finding id).
async fn duplicate(e: &Env) -> (TodoItem, TodoItem, String) {
    let new = |title: &str| {
        e.calendar()
            .update(|d| {
                d.insert_task(NewTask {
                    title: title.to_string(),
                    workspace_id: Some("w".to_string()),
                    project: Some("Baselines".to_string()),
                    ..NewTask::default()
                })
            })
            .unwrap()
            .id
    };
    let (older, newer) = (new("Run baselines"), new("Run the baselines"));
    let (older, newer) = (task(e, &older), task(e, &newer));
    let Look::Loaded(store, loaded) = e.review.look().await.unwrap() else {
        panic!("the tasks are there");
    };
    let found = Rules::new(loaded.facts(&[], friday()))
        .check(Rule::Duplicate, &newer.id, Some(&older.id))
        .unwrap();
    let run = super::super::store::ReviewRun {
        run_id: "seeded".to_string(),
        cause: Cause::Schedule,
        empty: false,
        more: 0,
        duplicates_skipped: None,
    };
    assert!(store.record(&run, &[found], friday()).unwrap());
    let id = store.findings("seeded").unwrap().remove(0).id;
    (older, newer, id)
}

#[tokio::test]
async fn todays_review_has_the_shape_the_page_reads() {
    let e = env_at(friday()).await;
    let never = serde_json::to_value(e.review.today().await.unwrap()).unwrap();
    assert_eq!(never["state"], "never");
    assert_eq!(never["runId"], json!(null));
    assert_eq!(never["findings"], json!([]));

    let added = e.add("Write intro", Some("2026-12-08"));
    let stored = task(&e, &added.id);
    e.tick_at(friday()).await;
    let today = serde_json::to_value(e.review.today().await.unwrap()).unwrap();
    let id = e.findings()[0].id.clone();
    assert_eq!(
        today,
        json!({
            "state": "done",
            "runId": e.latest().id,
            "finishedAt": e.latest().ended_at,
            "summary": "1 suggestion (1 overdue)",
            "error": null,
            "findings": [{
                "id": id,
                "rule": "overdue",
                "state": "open",
                "subjectKind": "task",
                "subjectId": stored.id,
                "key": stored.key,
                "title": "Write intro",
                "reason": "Overdue since Tue 8 Dec",
                "otherId": null,
                "fix": {"field": "due", "value": "2026-12-14", "otherKey": null},
            }],
            "total": 1,
            "decided": 0,
            "more": 0,
            "duplicatesSkipped": null,
            "nextAt": timestamp(crate::task_repeat::testing::local(2026, 12, 12, 9, 0)),
        })
    );
}

#[tokio::test]
async fn apply_records_the_user_with_the_review_run_and_reason() {
    let (e, before, finding) = overdue().await;
    let decided = e.review.apply(finding.id.clone()).await.unwrap();
    assert_eq!(decided.finding.state, FindingState::Applied);
    assert_eq!(
        decided.task.unwrap().due_date.as_deref(),
        Some("2026-12-14")
    );
    assert_eq!(task(&e, &before.id).due_date.as_deref(), Some("2026-12-14"));
    let change = history(&e, &before.id).pop().unwrap();
    assert_eq!(change.actor, "user");
    assert_eq!(change.actor_ref, Some(format!("review:{}", e.latest().id)));
    assert_eq!(change.reason.as_deref(), Some("Overdue since Tue 8 Dec"));
    assert_eq!(change.field, "due");
    let today = e.review.today().await.unwrap();
    assert!(today.findings.is_empty());
    assert_eq!((today.total, today.decided), (1, 1));
    // Pressed twice, it is applied once.
    let again = e.review.apply(finding.id).await.unwrap();
    assert_eq!(again.finding.state, FindingState::Applied);
    assert!(again.task.is_none());
    assert_eq!(history(&e, &before.id).pop().unwrap(), change);
}

#[tokio::test]
async fn apply_rechecks_and_marks_a_changed_finding_stale() {
    let (e, before, finding) = overdue().await;
    e.patch(&before.id, &due("2026-12-10"));
    let written = history(&e, &before.id).len();
    let decided = e.review.apply(finding.id.clone()).await.unwrap();
    assert_eq!(decided.finding.state, FindingState::Stale);
    assert!(decided.task.is_none());
    assert_eq!(history(&e, &before.id).len(), written, "nothing is written");
    assert_eq!(
        e.store().finding(&finding.id).unwrap().unwrap().state,
        FindingState::Stale
    );
    assert!(e.review.unapply(finding.id).await.is_err());
    assert!(e.review.apply("no-such-finding".to_string()).await.is_err());
}

#[tokio::test]
async fn a_changed_finding_leaves_the_list_and_the_inbox_once() {
    let (e, before, finding) = overdue().await;
    e.add("Run baselines", None);
    e.patch(&before.id, &status("completed"));
    let told = e.sink.told().changed;
    let today = e.review.today().await.unwrap();
    assert!(today.findings.is_empty());
    assert_eq!((today.total, today.decided), (1, 0));
    assert_eq!(e.sink.told().changed, told + 1);
    assert_eq!(
        e.sink.told().posted.last().unwrap().status,
        InboxStatus::Done
    );
    e.review.today().await.unwrap();
    assert_eq!(
        e.sink.told().changed,
        told + 1,
        "read again, nothing changed"
    );
    assert_eq!(
        e.store().finding(&finding.id).unwrap().unwrap().state,
        FindingState::Stale
    );
}

#[tokio::test]
async fn a_date_suggested_that_is_past_by_now_is_stale() {
    let (e, before, finding) = overdue().await;
    e.clock.set(friday() + TimeDelta::days(4));
    let decided = e.review.apply(finding.id).await.unwrap();
    assert_eq!(decided.finding.state, FindingState::Stale);
    assert_eq!(task(&e, &before.id).due_date.as_deref(), Some("2026-12-08"));
}

#[tokio::test]
async fn undo_restores_the_values_and_reopens_the_finding() {
    let (e, before, finding) = overdue().await;
    e.review.apply(finding.id.clone()).await.unwrap();
    let decided = e.review.unapply(finding.id.clone()).await.unwrap();
    assert_eq!(decided.finding.state, FindingState::Open);
    assert_eq!(task(&e, &before.id).due_date.as_deref(), Some("2026-12-08"));
    let change = history(&e, &before.id).pop().unwrap();
    assert_eq!((change.actor.as_str(), change.actor_ref), ("user", None));
    assert_eq!(e.review.today().await.unwrap().findings, [finding.clone()]);

    // Changed after it was applied: undo would lose that, so it is refused.
    e.review.apply(finding.id.clone()).await.unwrap();
    e.patch(&before.id, &due("2026-12-30"));
    let refused = e.review.unapply(finding.id.clone()).await.unwrap_err();
    assert!(refused.contains("changed since"), "{refused}");
    assert_eq!(task(&e, &before.id).due_date.as_deref(), Some("2026-12-30"));
    assert_eq!(
        e.store().finding(&finding.id).unwrap().unwrap().state,
        FindingState::Applied
    );
}

#[tokio::test]
async fn a_status_fix_starts_the_task_and_undo_puts_it_back() {
    let e = env_at(friday()).await;
    let soon = e.add("Write intro", Some("2026-12-12"));
    e.tick_at(friday()).await;
    let finding = e.review.today().await.unwrap().findings.remove(0);
    e.review.apply(finding.id.clone()).await.unwrap();
    assert_eq!(task(&e, &soon.id).status, "in_progress");
    e.review.unapply(finding.id).await.unwrap();
    assert_eq!(task(&e, &soon.id).status, "pending");
}

#[tokio::test]
async fn the_duplicate_fix_cancels_and_links_in_one_call() {
    let e = env_at(friday()).await;
    let (older, newer, id) = duplicate(&e).await;
    let decided = e.review.apply(id.clone()).await.unwrap();
    assert_eq!(decided.finding.state, FindingState::Applied);
    assert_eq!(
        decided.finding.fix,
        Some(Fix {
            field: FixField::Duplicate,
            value: older.id.clone(),
            other_key: older.key.clone(),
        })
    );
    let db = e.calendar().task_db().unwrap().clone();
    let canceled = task(&e, &newer.id);
    assert_eq!(canceled.status, "canceled");
    assert!(canceled.completed_at.is_some());
    let links = db.links(Some(&newer.id)).unwrap();
    assert_eq!(links.len(), 1);
    assert_eq!(
        (links[0].from.as_str(), links[0].kind.as_str()),
        (newer.id.as_str(), "duplicate_of")
    );
    assert_eq!(links[0].to, older.id);
    let changes = history(&e, &newer.id);
    let made: Vec<&TaskChange> = changes
        .iter()
        .filter(|c| c.actor_ref.as_deref() == Some("review:seeded"))
        .collect();
    let fields: Vec<&str> = made.iter().map(|c| c.field.as_str()).collect();
    assert_eq!(fields, ["status", "link"]);
    assert_eq!(made[0].at, made[1].at, "one transaction");

    // Undo reverses both.
    e.review.unapply(id.clone()).await.unwrap();
    let back = task(&e, &newer.id);
    assert_eq!((back.status.as_str(), back.completed_at), ("pending", None));
    assert!(db.links(Some(&newer.id)).unwrap().is_empty());
    assert_eq!(task(&e, &older.id).status, "pending");

    // Without the link, undo has nothing whole to take back and changes nothing.
    e.review.apply(id.clone()).await.unwrap();
    db.unlink(&newer.id, "duplicate_of", &older.id, &Actor::user())
        .unwrap();
    assert!(e.review.unapply(id).await.is_err());
    assert_eq!(task(&e, &newer.id).status, "canceled");
}

#[tokio::test]
async fn the_item_moves_to_info_when_all_are_decided() {
    let e = env_at(friday()).await;
    e.add("Write intro", Some("2026-12-08"));
    e.add("Run baselines", Some("2026-12-09"));
    e.tick_at(friday()).await;
    let findings = e.review.today().await.unwrap().findings;
    e.review.apply(findings[0].id.clone()).await.unwrap();
    {
        let told = e.sink.told();
        let item = told.posted.last().unwrap();
        assert_eq!(item.status, InboxStatus::NeedsYou);
        assert_eq!(item.title, "Today's review: 1 suggestion");
        assert_eq!(item.data, json!({"open": 1, "total": 2}));
    }
    e.review.dismiss(findings[1].id.clone()).await.unwrap();
    {
        let told = e.sink.told();
        let item = told.posted.last().unwrap();
        assert_eq!(item.status, InboxStatus::Done);
        assert_eq!(item.title, "Today's review: done");
        assert_eq!(item.data, json!({"open": 0, "total": 2}));
    }
    e.review.undismiss(findings[1].id.clone()).await.unwrap();
    assert_eq!(
        e.sink.told().posted.last().unwrap().status,
        InboxStatus::NeedsYou
    );
}

/// An Inbox whose first item takes until it is let go to be posted.
#[derive(Default)]
struct SlowInbox {
    posting: AtomicBool,
    started: Notify,
    go: Notify,
    posted: Mutex<Vec<InboxStatus>>,
}

#[async_trait]
impl ReviewSink for SlowInbox {
    async fn post(&self, item: NewInboxItem) {
        if !self.posting.swap(true, Ordering::SeqCst) {
            self.started.notify_one();
            self.go.notified().await;
        }
        self.posted
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(item.status);
    }
    async fn resolve(&self, _id: &str) {}
    fn changed(&self) {}
}

#[tokio::test]
async fn two_quick_decisions_leave_the_item_of_the_later_one() {
    let e = env_at(friday()).await;
    e.add("Write intro", Some("2026-12-08"));
    e.add("Run baselines", Some("2026-12-09"));
    e.tick_at(friday()).await;
    let findings = e.review.today().await.unwrap().findings;
    let inbox = Arc::new(SlowInbox::default());
    let review = Arc::new(Review::new(
        e.engine.clone(),
        e.dir.path(),
        inbox.clone(),
        Arc::new(NoTitles),
    ));
    let apply = |id: &str| {
        let (review, id) = (review.clone(), id.to_string());
        tokio::spawn(async move { review.apply(id).await })
    };
    let first = apply(&findings[0].id);
    inbox.started.notified().await;
    let mut second = apply(&findings[1].id);
    // Without an order the second is through long before this ends.
    let early = tokio::time::timeout(std::time::Duration::from_millis(500), &mut second).await;
    assert!(early.is_err(), "the second waits for the first's item");
    inbox.go.notify_one();
    first.await.unwrap().unwrap();
    second.await.unwrap().unwrap();
    assert_eq!(
        *inbox.posted.lock().unwrap_or_else(|e| e.into_inner()),
        [InboxStatus::NeedsYou, InboxStatus::Done]
    );
}

#[tokio::test]
async fn a_suggestion_decided_since_it_was_read_changes_no_task() {
    for superseded in [false, true] {
        let (e, before, finding) = overdue().await;
        let read = e.store().finding(&finding.id).unwrap().unwrap();
        let state = if superseded {
            e.nine_on(12).await;
            FindingState::Superseded
        } else {
            assert!(e.store().mark_stale(&finding.id, friday()).unwrap());
            FindingState::Stale
        };
        let written = history(&e, &before.id).len();
        let left = write_fix(
            &e.calendar(),
            e.engine.store(),
            &e.store(),
            &read,
            e.engine.now(),
        )
        .unwrap()
        .decided;
        assert_eq!(left.finding.state, FindingState::Stale);
        assert!(left.task.is_none());
        assert_eq!(task(&e, &before.id).due_date.as_deref(), Some("2026-12-08"));
        assert_eq!(history(&e, &before.id).len(), written);
        assert_eq!(
            e.store().finding(&finding.id).unwrap().unwrap().state,
            state
        );
    }
}

#[tokio::test]
async fn a_suggestion_taken_back_since_it_was_read_is_not_taken_back_again() {
    let (e, before, finding) = overdue().await;
    e.review.apply(finding.id.clone()).await.unwrap();
    let read = e.store().finding(&finding.id).unwrap().unwrap();
    let value = e.store().value_before(&finding.id).unwrap().unwrap();
    e.review.unapply(finding.id.clone()).await.unwrap();
    // The user then sets the very day the fix had written.
    e.patch(&before.id, &due("2026-12-14"));
    let fix = read.found.fix.clone().unwrap();
    let left = take_back(&e.calendar(), &e.store(), &read, &fix, value)
        .unwrap()
        .decided;
    assert_eq!(left.finding.state, FindingState::Open);
    assert!(left.task.is_none());
    assert_eq!(task(&e, &before.id).due_date.as_deref(), Some("2026-12-14"));
}

#[tokio::test]
async fn a_decision_that_cannot_be_recorded_leaves_the_task_as_it_was() {
    let (e, before, finding) = overdue().await;
    let raw = rusqlite::Connection::open(e.dir.path().join("shodh.db")).unwrap();
    let fail = || {
        raw.execute_batch(
            "CREATE TRIGGER disk_full BEFORE UPDATE ON review_finding
             BEGIN SELECT RAISE(ABORT, 'disk full'); END;",
        )
        .unwrap();
    };
    let mend = || raw.execute_batch("DROP TRIGGER disk_full;").unwrap();
    let stands = |day: &str, state: FindingState| {
        assert_eq!(task(&e, &before.id).due_date.as_deref(), Some(day));
        assert_eq!(
            e.store().finding(&finding.id).unwrap().unwrap().state,
            state
        );
    };
    fail();
    assert!(e.review.apply(finding.id.clone()).await.is_err());
    stands("2026-12-08", FindingState::Open);
    mend();
    e.review.apply(finding.id.clone()).await.unwrap();
    fail();
    assert!(e.review.unapply(finding.id.clone()).await.is_err());
    stands("2026-12-14", FindingState::Applied);
    mend();
    e.review.unapply(finding.id.clone()).await.unwrap();
    stands("2026-12-08", FindingState::Open);
}

#[tokio::test]
async fn a_decision_about_an_older_review_leaves_the_inbox_alone() {
    let (e, _, finding) = overdue().await;
    e.review.apply(finding.id.clone()).await.unwrap();
    e.nine_on(12).await;
    let (posted, resolved) = {
        let told = e.sink.told();
        (told.posted.len(), told.resolved)
    };
    e.review.unapply(finding.id).await.unwrap();
    let told = e.sink.told();
    assert_eq!((told.posted.len(), told.resolved), (posted, resolved));
}

#[tokio::test]
async fn undoing_a_dismissal_lets_the_rule_speak_again() {
    let (e, _, finding) = overdue().await;
    let dismissed = e.review.dismiss(finding.id.clone()).await.unwrap();
    assert_eq!(dismissed.finding.state, FindingState::Dismissed);
    assert!(e.review.today().await.unwrap().findings.is_empty());
    assert!(e.review.apply(finding.id.clone()).await.is_err());
    let back = e.review.undismiss(finding.id.clone()).await.unwrap();
    assert_eq!(back.finding, finding);
    let later = friday() + TimeDelta::days(DISMISSED_DAYS - 1);
    assert!(e.store().dismissed(later).unwrap().is_empty());
}

#[tokio::test]
async fn run_now_runs_another_review_even_after_it_was_held() {
    let (e, _, _) = overdue().await;
    let held = JobPatch {
        hold_reason: Some(Some(HoldReason::Failing)),
        ..JobPatch::default()
    };
    e.engine
        .store()
        .update_job(REVIEW_JOB, &held, friday())
        .unwrap();
    e.tick_at(friday() + TimeDelta::minutes(1)).await;
    assert_eq!(e.runs().len(), 1);
    assert_eq!(e.review.today().await.unwrap().next_at, None);
    e.review.run_soon().await.unwrap();
    assert_eq!(e.review.next_due().unwrap(), Some(e.engine.now()));
    e.tick_at(friday() + TimeDelta::minutes(2)).await;
    assert_eq!(e.runs().len(), 2);
    assert_eq!(e.review.today().await.unwrap().state, ReviewState::Done);
}

#[tokio::test]
async fn a_failed_review_says_why_in_one_line() {
    let run: ReviewToday = standing(None);
    assert_eq!(run.state, ReviewState::Never);
    let (e, _, _) = overdue().await;
    let mut run = e.latest();
    run.state = RunState::Failed;
    run.error_detail = Some("the tasks database: locked\nat line 3".to_string());
    let today = standing(Some(&run));
    assert_eq!(today.state, ReviewState::Failed);
    assert_eq!(today.error.as_deref(), Some("the tasks database: locked"));
    run.state = RunState::Waiting;
    assert_eq!(standing(Some(&run)).state, ReviewState::Running);
    assert_eq!(standing(Some(&run)).error, None);
}
