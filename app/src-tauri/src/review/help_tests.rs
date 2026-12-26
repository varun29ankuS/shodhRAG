use std::collections::VecDeque;
use std::sync::{Mutex, MutexGuard};

use chrono::TimeDelta;
use serde_json::{json, Value};
use shodh_rag::engine::ledger::Ledger;
use shodh_rag::engine::runner::Engine;
use shodh_rag::engine::store::Trigger;

use super::super::store::Cause;
use super::super::tests::{env_at, friday, Env};
use super::*;
use crate::automations::testing::FakeEnv;
use crate::automations::{FREE_POOL, YIELD_ITEM};
use crate::task_repeat::testing::local;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// A model that answers from a script, counted in the real ledger.
struct FakeHelp {
    env: FakeEnv,
    on: Mutex<bool>,
    /// The answers in order; none left: an empty JSON answer.
    replies: Mutex<VecDeque<Result<String, AskFailure>>>,
    prompts: Mutex<Vec<String>>,
    ledger: Ledger,
    engine: Arc<Engine>,
}

impl FakeHelp {
    fn calls(&self) -> usize {
        lock(&self.prompts).len()
    }

    fn reply(&self, answer: &Value) {
        lock(&self.replies).push_back(Ok(answer.to_string()));
    }

    fn cool_until(&self, until: DateTime<Utc>) {
        lock(&self.env.cooldowns).insert(FREE_POOL.to_string(), until);
    }
}

#[async_trait]
impl ModelHelp for FakeHelp {
    fn enabled(&self) -> bool {
        *lock(&self.on)
    }
    fn model(&self) -> Result<RunModel, ModelBlock> {
        self.env.run_model()
    }
    fn env(&self) -> &dyn AutomationEnv {
        &self.env
    }
    async fn calls_on(&self, day: NaiveDate, spender: Spender) -> u32 {
        self.ledger.count(day, spender).unwrap()
    }
    async fn count(&self, spender: Spender, pool: &str) {
        let day = utc_day(self.engine.now());
        self.ledger.record(day, spender, pool, 1).unwrap();
    }
    async fn ask(&self, _model: &RunModel, prompt: &str) -> Result<String, AskFailure> {
        lock(&self.prompts).push(prompt.to_string());
        lock(&self.replies)
            .pop_front()
            .unwrap_or_else(|| Ok(json!({ "ranking": [] }).to_string()))
    }
}

fn restarted(e: &Env, help: &Arc<FakeHelp>) -> Arc<Review> {
    let review =
        Review::new(e.engine.clone(), e.dir.path(), e.sink.clone()).with_model_help(help.clone());
    review.open();
    Arc::new(review)
}

/// A review with its model help on, over one overdue task ("Write intro") and one with
/// nothing to say about it ("Draft memo").
async fn helped() -> (Env, Arc<FakeHelp>) {
    let mut e = env_at(friday()).await;
    let help = Arc::new(FakeHelp {
        env: FakeEnv::default(),
        on: Mutex::new(true),
        replies: Mutex::default(),
        prompts: Mutex::default(),
        ledger: Ledger::open(&e.dir.path().join("shodh.db"), None).unwrap(),
        engine: e.engine.clone(),
    });
    e.review = restarted(&e, &help);
    e.add("Write intro", Some("2026-12-08"));
    e.add("Draft memo", None);
    (e, help)
}

/// What the model calls "Draft memo": it comes after the task with a finding.
fn memo(e: &Env) -> String {
    let tasks = e.calendar().load().unwrap().tasks;
    let memo = tasks.iter().find(|t| t.title == "Draft memo").unwrap();
    memo.key.clone().unwrap_or_else(|| "task-2".to_string())
}

fn helpful(e: &Env) -> Value {
    json!({
        "ranking": ["s1"],
        "words": { "s1": "The draft waits on this" },
        "added": [{
            "task": memo(e), "field": "priority", "value": "high", "reason": "It is short"
        }],
        "reasoning": "One is late.",
    })
}

async fn today(e: &Env) -> Value {
    serde_json::to_value(e.review.today().await.unwrap()).unwrap()
}

/// The user asks for a review at `now`.
async fn run_now(e: &Env, now: DateTime<Utc>) {
    e.clock.set(now);
    e.review.run_soon().await.unwrap();
    e.review.tick().await.unwrap();
}

#[tokio::test]
async fn model_help_makes_one_call_a_day_through_reruns_catch_up_and_run_now() {
    let (mut e, help) = helped().await;
    e.tick_at(friday()).await;
    assert_eq!(help.calls(), 1);
    run_now(&e, friday() + TimeDelta::hours(1)).await;
    run_now(&e, friday() + TimeDelta::hours(2)).await;
    assert_eq!((e.runs().len(), help.calls()), (3, 1));

    // The next day's time was missed: its catch-up has a call, which fails and is not made
    // again, also not after a restart.
    lock(&help.replies).push_back(Err(AskFailure {
        detail: "The connection broke".to_string(),
        hold_until: None,
    }));
    e.tick_at(local(2026, 12, 12, 11, 0)).await;
    assert_eq!(e.latest().trigger, Trigger::CatchUp);
    assert_eq!((e.runs().len(), help.calls()), (4, 2));
    e.review = restarted(&e, &help);
    run_now(&e, local(2026, 12, 12, 12, 0)).await;
    assert_eq!((e.runs().len(), help.calls()), (5, 2));
    let shown = today(&e).await;
    assert_eq!(
        shown["modelHelp"],
        json!({ "state": "failed", "reason": "no_answer", "detail": "The connection broke" })
    );
    assert!(e.runs().iter().all(|r| r.state == RunState::Succeeded));
}

#[tokio::test]
async fn model_help_counts_as_review_on_its_pool() {
    let (e, help) = helped().await;
    e.tick_at(friday()).await;
    let day = help.ledger.day(utc_day(friday())).unwrap();
    assert_eq!(day.by_pool.get(FREE_POOL).copied(), Some(1));
    let count = |spender| help.ledger.count(utc_day(friday()), spender).unwrap();
    assert_eq!(count(Spender::Review), 1);
    assert_eq!(count(Spender::Automations), 0);
    // A limit the call ran into holds the pool's automations back too.
    let until = friday() + TimeDelta::days(2);
    lock(&help.replies).push_back(Err(AskFailure {
        detail: "Too many requests".to_string(),
        hold_until: Some(until),
    }));
    e.nine_on(12).await;
    assert_eq!(help.env.cooldown(FREE_POOL), Some(until));
}

#[tokio::test]
async fn model_help_waits_while_the_user_is_answering() {
    let (e, help) = helped().await;
    help.reply(&helpful(&e));
    *lock(&help.env.answering) = true;
    e.tick_at(friday()).await;
    let run = e.latest();
    assert_eq!(run.state, RunState::Waiting);
    assert_eq!(run.wait_reason, Some(WaitReason::Yield));
    // The checks are done, shown and told meanwhile.
    let shown = today(&e).await;
    assert_eq!(shown["state"], "done");
    assert_eq!(shown["summary"], "1 suggestion (1 overdue)");
    assert_eq!(shown["findings"].as_array().unwrap().len(), 1);
    assert_eq!(
        shown["modelHelp"],
        json!({ "state": "waiting", "reason": null, "detail": null })
    );
    let (posted, changed) = {
        let told = e.sink.told();
        (told.posted.len(), told.changed)
    };
    assert_eq!(posted, 1);

    // Looked at again and again, it is no attempt, and nothing is told again.
    for i in 1..=5 {
        e.tick_at(friday() + TimeDelta::seconds(31 * i)).await;
    }
    let run = e.latest();
    assert_eq!((run.state, run.attempt), (RunState::Waiting, 0));
    assert_eq!(help.calls(), 0);
    {
        let told = e.sink.told();
        assert_eq!((told.posted.len(), told.changed), (posted, changed));
    }

    *lock(&help.env.answering) = false;
    e.tick_at(friday() + TimeDelta::minutes(5)).await;
    assert_eq!((e.runs().len(), help.calls()), (1, 1));
    let run = e.latest();
    assert_eq!(run.state, RunState::Succeeded);
    assert_eq!(
        run.summary.as_deref(),
        Some("2 suggestions (1 overdue, 1 from the model)")
    );
    let shown = today(&e).await;
    assert_eq!(shown["modelHelp"]["state"], "done");
    assert_eq!(shown["findings"][0]["words"], "The draft waits on this");
    assert_eq!(shown["findings"][0]["reason"], "Overdue since Tue 8 Dec");
    assert_eq!(shown["findings"][1]["rule"], "model");
    assert_eq!(
        shown["findings"][1]["fix"],
        json!({ "field": "priority", "value": "high", "otherKey": null })
    );
    let told = e.sink.told();
    assert_eq!(
        told.posted.last().unwrap().title,
        "Today's review: 2 suggestions"
    );
}

#[tokio::test]
async fn model_help_waits_for_a_limit_reset_and_gives_up_at_day_end() {
    let (e, help) = helped().await;
    help.cool_until(local(2026, 12, 11, 14, 0));
    e.tick_at(friday()).await;
    assert_eq!(e.latest().wait_reason, Some(WaitReason::Quota));
    assert_eq!(help.env.posted_ids(), [YIELD_ITEM.to_string()]);
    e.tick_at(local(2026, 12, 11, 13, 0)).await;
    assert_eq!(help.calls(), 0);
    e.tick_at(local(2026, 12, 11, 14, 0)).await;
    assert_eq!(e.latest().state, RunState::Succeeded);
    assert_eq!(help.calls(), 1);

    // A reset on another day: the review ends without the model.
    help.cool_until(local(2026, 12, 13, 5, 0));
    e.nine_on(12).await;
    let without = "1 suggestion (1 overdue). Model help skipped today: chat needed the calls";
    assert_eq!(e.latest().state, RunState::Succeeded);
    assert_eq!(e.latest().summary.as_deref(), Some(without));
    assert_eq!(
        today(&e).await["modelHelp"],
        json!({ "state": "skipped", "reason": "chat", "detail": null })
    );

    // Shodh slept through the reset: yesterday's review ends, and today's is its own.
    help.cool_until(local(2026, 12, 13, 23, 0));
    e.nine_on(13).await;
    assert_eq!(e.latest().state, RunState::Waiting);
    let waited = e.latest().id;
    e.nine_on(14).await;
    assert_eq!((e.runs().len(), help.calls()), (4, 2));
    let yesterday = e.engine.store().run(&waited).unwrap().unwrap();
    assert_eq!(yesterday.state, RunState::Succeeded);
    assert_eq!(yesterday.summary.as_deref(), Some(without));
    assert_ne!(e.latest().id, waited);
    assert_eq!(e.latest().state, RunState::Succeeded);
}

#[tokio::test]
async fn a_review_that_waits_ends_when_another_is_asked_for_or_the_help_is_off() {
    let (e, help) = helped().await;
    *lock(&help.env.answering) = true;
    e.tick_at(friday()).await;
    let first = e.latest().id;
    run_now(&e, friday() + TimeDelta::seconds(5)).await;
    let ended = e.engine.store().run(&first).unwrap().unwrap();
    assert_eq!(ended.state, RunState::Succeeded);
    assert_eq!(ended.summary.as_deref(), Some("1 suggestion (1 overdue)"));
    assert_eq!(e.runs().len(), 2);
    assert_eq!(e.latest().state, RunState::Waiting);

    *lock(&help.on) = false;
    e.review.help_changed();
    assert_eq!(e.review.next_due().unwrap(), Some(e.engine.now()));
    e.tick_at(friday() + TimeDelta::seconds(6)).await;
    assert_eq!(e.latest().state, RunState::Succeeded);
    assert_eq!((e.runs().len(), help.calls()), (2, 0));
    assert_eq!(today(&e).await.get("modelHelp"), None);
}

#[tokio::test]
async fn a_restart_while_it_waits_makes_the_call_once() {
    let (mut e, help) = helped().await;
    *lock(&help.env.answering) = true;
    e.tick_at(friday()).await;
    e.review = restarted(&e, &help);
    *lock(&help.env.answering) = false;
    e.tick_at(friday() + TimeDelta::minutes(1)).await;
    e.tick_at(friday() + TimeDelta::minutes(2)).await;
    assert_eq!((e.runs().len(), help.calls()), (1, 1));
    assert_eq!(e.latest().state, RunState::Succeeded);
    assert_eq!(e.findings().len(), 1);
    let first = e.store().latest_run().unwrap().unwrap();
    assert_eq!(first.cause, Cause::First, "the run is recorded once");
}

#[tokio::test]
async fn an_unreadable_answer_keeps_the_rules_order_and_counts_the_call() {
    let (e, help) = helped().await;
    e.add("Send the form", Some("2026-12-09"));
    let reply = format!("I would start with the form. {}", "é".repeat(3_000));
    lock(&help.replies).push_back(Ok(reply));
    e.tick_at(friday()).await;
    let shown = today(&e).await;
    let titles: Vec<&str> = shown["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["title"].as_str().unwrap())
        .collect();
    assert_eq!(titles, ["Write intro", "Send the form"]);
    assert_eq!(shown["findings"][0].get("words"), None);
    assert_eq!(
        shown["modelHelp"],
        json!({ "state": "failed", "reason": "unreadable", "detail": null })
    );
    assert_eq!(shown["state"], "done", "the review itself went well");
    let counted = help.ledger.count(utc_day(friday()), Spender::Review);
    assert_eq!(counted.unwrap(), 1);
    let kept: String = rusqlite::Connection::open(e.dir.path().join("shodh.db"))
        .unwrap()
        .query_row("SELECT reply FROM review_pass", [], |r| r.get(0))
        .unwrap();
    assert!(kept.starts_with("I would start with the form."));
    assert!(kept.len() <= 2_048);
}

#[tokio::test]
async fn the_reasoning_is_stored_with_the_run() {
    let (e, help) = helped().await;
    help.reply(&helpful(&e));
    e.tick_at(friday()).await;
    let (run, reasoning): (String, String) =
        rusqlite::Connection::open(e.dir.path().join("shodh.db"))
            .unwrap()
            .query_row("SELECT run_id, reasoning FROM review_pass", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
    assert_eq!(run, e.latest().id);
    assert_eq!(reasoning, "One is late.");
}

#[tokio::test]
async fn local_only_skips_model_help_and_says_why() {
    let (e, help) = helped().await;
    *lock(&help.env.model) = Some(Err(ModelBlock::LocalOnly));
    e.tick_at(friday()).await;
    assert_eq!(help.calls(), 0);
    assert_eq!(
        e.latest().summary.as_deref(),
        Some("1 suggestion (1 overdue). Model help skipped: Local-only is on")
    );
    assert_eq!(
        today(&e).await["modelHelp"],
        json!({ "state": "skipped", "reason": "local_only", "detail": null })
    );
    // Nothing was spent: once a model may be asked, the day still has its call.
    *lock(&help.env.model) = None;
    run_now(&e, friday() + TimeDelta::hours(1)).await;
    assert_eq!(help.calls(), 1);
    assert_eq!(today(&e).await["modelHelp"]["state"], "done");
}

#[tokio::test]
async fn another_review_of_the_day_keeps_the_models_words_and_suggestions() {
    let (e, help) = helped().await;
    help.reply(&helpful(&e));
    e.tick_at(friday()).await;
    run_now(&e, friday() + TimeDelta::hours(1)).await;
    assert_eq!(help.calls(), 1);
    let shown = today(&e).await;
    assert_eq!(shown["findings"][0]["words"], "The draft waits on this");
    let added = shown["findings"][1]["id"].as_str().unwrap().to_string();

    // Applied like any other, taken back, and applied again.
    let priority = || {
        let tasks = e.calendar().load().unwrap().tasks;
        let memo = tasks.iter().find(|t| t.title == "Draft memo").unwrap();
        memo.priority.clone()
    };
    let before = priority();
    e.review.apply(added.clone()).await.unwrap();
    assert_eq!(priority(), "high");
    e.review.unapply(added.clone()).await.unwrap();
    assert_eq!(priority(), before);
    e.review.apply(added).await.unwrap();
    // Its task is not as the model saw it any more: it does not come back.
    run_now(&e, friday() + TimeDelta::hours(2)).await;
    assert_eq!(today(&e).await["findings"].as_array().unwrap().len(), 1);
}

#[test]
fn titles_leave_this_computer_unless_the_model_is_on_it() {
    let own = |url, name| sent_to(&ModelRef::new(ProviderId::Custom, "m"), Some((url, name)));
    let of = |provider, model: &str| sent_to(&ModelRef::new(provider, model), None);
    assert_eq!(of(ProviderId::BuiltIn, "m"), None);
    assert_eq!(of(ProviderId::Ollama, "qwen3:4b"), None);
    assert_eq!(
        of(ProviderId::Ollama, "glm-4.6:cloud").as_deref(),
        Some("Ollama")
    );
    assert_eq!(of(ProviderId::Google, "m").as_deref(), Some("Google"));
    assert_eq!(own("http://127.0.0.1:8000/v1", Some("Here")), None);
    assert_eq!(
        own("http://192.168.1.20:8000/v1", Some("Lab vLLM")).as_deref(),
        Some("Lab vLLM"),
        "a server on the network is another computer"
    );
    assert_eq!(
        own("https://llm.example/v1", None).as_deref(),
        Some("https://llm.example/v1")
    );
}
