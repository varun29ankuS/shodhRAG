//! The review's model help: when the user turned it on, one call a day of the automations'
//! model puts the suggestions in order, words them and may add a few ([`super::pass`]).
//!
//! - **After the checks.** What the rules found is stored and shown first, so the review
//!   never waits for a model, and a model that fails takes nothing away.
//! - **Chat first.** The call waits like an automation's
//!   ([`crate::automations::chat_first_gate`]); while it waits the run is put off, which is
//!   no attempt. When the day ends first, the run ends without it.
//! - **One call a day.** The day's row in `review_pass` is written before the call, so a
//!   rerun, a catch-up, a restart or a failed call never makes a second one. Another
//!   review of the day takes over what the model said.
//! - **Never in Local-only mode**, whichever model is chosen.

use async_trait::async_trait;
use chrono::{DateTime, Local, NaiveDate, NaiveTime, Utc};
use serde::Serialize;
use shodh_rag::engine::clock::{resolve_local, utc_day};
use shodh_rag::engine::ledger::Spender;
use shodh_rag::engine::runner::{Handled, JobHandler};
use shodh_rag::engine::store::{EngineResult, Run, RunState, WaitReason};
use shodh_rag::harness::catalog_fetch::is_loopback_url;
use shodh_rag::harness::model_catalog::{ModelRef, ProviderId};
use std::path::Path;
use std::sync::Arc;
use tauri::{AppHandle, Manager};

use super::pass::{read_pass, start_of, taken, Question, MAX_TOKENS};
use super::rules::Rules;
use super::store::{Answer, PassReason, ReviewStore, Rule};
use super::{blocking, look, summary, wrap_up, Look, Review, REVIEW_JOB};
use crate::app_settings::{AppSettings, SettingsStore};
use crate::automation_agent::{limit_until, TauriEnv};
use crate::automations::{chat_first_gate, AutomationEnv, ModelBlock, RunModel};
use crate::calendar_store::CalendarStore;
use crate::llm_commands::LLMState;
use crate::model_picker_commands::configured_model;

/// The model calls of one review's help.
const CALLS: u32 = 1;
const CHAT_NEEDED_THEM: &str = "Model help skipped today: chat needed the calls";

/// What the model help needs of the app.
#[async_trait]
pub(crate) trait ModelHelp: Send + Sync {
    /// Whether the user turned it on.
    fn enabled(&self) -> bool;
    /// The automations' model, or why the review may not ask it.
    fn model(&self) -> Result<RunModel, ModelBlock>;
    /// What the chat-first gate looks at.
    fn env(&self) -> &dyn AutomationEnv;
    /// The calls counted for `spender` on a UTC day.
    async fn calls_on(&self, day: NaiveDate, spender: Spender) -> u32;
    /// Counts one call of `spender` in `pool`.
    async fn count(&self, spender: Spender, pool: &str);
    /// One call of `model` that answers `prompt`.
    async fn ask(&self, model: &RunModel, prompt: &str) -> Result<String, AskFailure>;
}

/// Why the model gave no answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AskFailure {
    pub detail: String,
    /// The provider's limit holds the model's pool until then.
    pub hold_until: Option<DateTime<Utc>>,
}

/// The app: its settings, its models and its count of calls.
pub(crate) struct AppHelp {
    env: TauriEnv,
}

impl AppHelp {
    pub(crate) fn new(app: AppHandle) -> Self {
        Self {
            env: TauriEnv { app },
        }
    }

    fn settings(&self) -> Result<AppSettings, String> {
        let dir = crate::profile::app_data_dir(&self.env.app)
            .map_err(|e| format!("Failed to get app data directory: {e}"))?;
        SettingsStore::in_dir(&dir)
            .load()
            .map_err(|e| e.to_string())
    }

    /// The model a call would reach.
    fn target(&self, model: &RunModel) -> Option<ModelRef> {
        let llm = self.env.app.state::<LLMState>();
        model.model.clone().or_else(|| configured_model(&llm))
    }

    /// The switch, and what turning it on means now.
    pub(super) fn view(&self) -> Result<ReviewSettings, String> {
        let mut view = ReviewSettings {
            model_pass: self.settings()?.review.model_pass,
            model: None,
            shares_chat: false,
            sent_to: None,
            blocked: None,
        };
        let model = match self.model() {
            Ok(model) => model,
            Err(block) => {
                view.blocked = Some(why_blocked(&block).0);
                return Ok(view);
            }
        };
        let Some(target) = self.target(&model) else {
            view.blocked = Some(PassReason::NoModel);
            return Ok(view);
        };
        let source = crate::model_fallback::PlanSource::read(&self.env.app)?;
        view.model = Some(source.name_of(&target));
        view.shares_chat = model.shares_chat;
        view.sent_to = sent_to(
            target.provider,
            source
                .prefs()
                .endpoint(target.provider)
                .map(|e| (e.url.as_str(), e.name.as_deref())),
        );
        Ok(view)
    }
}

/// Who receives what a model of `provider` is asked, or `None` when it stays on this
/// computer. `endpoint` is the address and name of the person's own server.
fn sent_to(provider: ProviderId, endpoint: Option<(&str, Option<&str>)>) -> Option<String> {
    if provider.is_local() {
        return None;
    }
    match endpoint {
        Some((url, _)) if is_loopback_url(url) => None,
        Some((_, Some(name))) => Some(name.to_string()),
        Some((url, None)) if provider == ProviderId::Custom => Some(url.to_string()),
        _ => Some(provider.label().to_string()),
    }
}

#[async_trait]
impl ModelHelp for AppHelp {
    fn enabled(&self) -> bool {
        // Settings that cannot be read turn nothing on.
        self.settings().is_ok_and(|s| s.review.model_pass)
    }

    fn model(&self) -> Result<RunModel, ModelBlock> {
        let may_leave = self.settings().is_ok_and(|s| !s.policy.local_only);
        if !may_leave {
            return Err(ModelBlock::LocalOnly);
        }
        self.env.run_model()
    }

    fn env(&self) -> &dyn AutomationEnv {
        &self.env
    }

    async fn calls_on(&self, day: NaiveDate, spender: Spender) -> u32 {
        let Some(ledger) = crate::engine_commands::ledger(&self.env.app).await else {
            return 0;
        };
        blocking(move || ledger.count(day, spender).map_err(|e| e.to_string()))
            .await
            .unwrap_or_else(|e| {
                tracing::warn!(error = %e, "the review's calls could not be counted");
                0
            })
    }

    async fn count(&self, spender: Spender, pool: &str) {
        crate::engine_commands::record_call(&self.env.app, spender, pool.to_string()).await;
    }

    async fn ask(&self, model: &RunModel, prompt: &str) -> Result<String, AskFailure> {
        let Some(target) = self.target(model) else {
            return Err(AskFailure {
                detail: "No model is set up.".to_string(),
                hold_until: None,
            });
        };
        crate::model_fallback::complete_once(&self.env.app, &target, prompt, MAX_TOKENS)
            .await
            .map(|reply| reply.text)
            .map_err(|failure| AskFailure {
                hold_until: limit_until(failure.kind, None, None, Utc::now()),
                detail: format!("{}: {}", failure.summary(), failure.detail),
            })
    }
}

/// Settings → General's Daily review row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewSettings {
    pub model_pass: bool,
    /// The automations' model, by name; `None` when none can be used now.
    pub model: Option<String>,
    /// Its calls count against chat's limit too.
    pub shares_chat: bool,
    /// Who receives the issues' titles and details; `None`: they stay on this computer.
    pub sent_to: Option<String>,
    /// Why the review may not ask it.
    pub(super) blocked: Option<PassReason>,
}

/// A run whose suggestions are shown, and how it will end once the model had its turn.
#[derive(Debug, Clone)]
pub(super) struct Ending {
    pub run_id: String,
    pub summary: String,
    /// What the review did not check, for the summary.
    pub note: Option<String>,
}

/// Where a run's model help is.
enum Turn {
    Wait {
        at: DateTime<Utc>,
        reason: WaitReason,
    },
    Over {
        /// The run's findings are in another order, or more.
        arranged: bool,
        /// Why there is none, for the summary.
        note: Option<&'static str>,
    },
}

/// The turn is over and changed nothing.
const NONE: Turn = Turn::Over {
    arranged: false,
    note: None,
};

fn without(note: &'static str) -> Turn {
    Turn::Over {
        arranged: false,
        note: Some(note),
    }
}

/// Why a block keeps the model from helping, for the page and for the summary.
fn why_blocked(block: &ModelBlock) -> (PassReason, &'static str) {
    match block {
        ModelBlock::LocalOnly => (
            PassReason::LocalOnly,
            "Model help skipped: Local-only is on",
        ),
        ModelBlock::NoModel => (
            PassReason::NoModel,
            "Model help skipped: no model is set up",
        ),
        ModelBlock::Unusable(_) => (
            PassReason::Unusable,
            "Model help skipped: its model can't be used now",
        ),
    }
}

/// The day of `at` on this computer.
pub(super) fn local_day(at: DateTime<Utc>) -> NaiveDate {
    at.with_timezone(&Local).date_naive()
}

/// When `day` ends on this computer.
fn end_of(day: NaiveDate) -> Option<DateTime<Utc>> {
    resolve_local(&Local, day.succ_opt()?.and_time(NaiveTime::MIN))
}

fn tables(dir: &Path) -> Result<ReviewStore, String> {
    CalendarStore::in_dir(dir)
        .task_db()
        .map(|db| ReviewStore::new(db.clone()))
        .ok_or_else(|| "tasks are not in the database".to_string())
}

/// Whether `run` waits for the model's turn (a wait after an error is another).
pub(super) fn waits_for_model(run: &Run) -> bool {
    run.state == RunState::Waiting
        && matches!(run.wait_reason, Some(WaitReason::Yield | WaitReason::Quota))
}

impl Review {
    /// Lets the model help this review when the user turned that on.
    pub(crate) fn with_model_help(mut self, help: Arc<dyn ModelHelp>) -> Self {
        self.help = Some(help);
        self
    }

    /// The switch changed: a run waiting for the model is looked at again now. The caller
    /// wakes the loop.
    pub(crate) fn help_changed(&self) {
        self.lane().recheck = true;
    }

    /// The run that waits for the model.
    pub(super) fn helping(&self) -> Option<String> {
        self.lane().helping.as_ref().map(|e| e.run_id.clone())
    }

    /// The model's turn after a review's checks: the run ends, or waits for it.
    pub(super) async fn help(&self, run: &Run, mut ending: Ending) -> Handled {
        match self.turn(run).await {
            Ok(Turn::Wait { at, reason }) => {
                self.lane().helping = Some(ending);
                return Handled::Defer { at, reason };
            }
            Ok(Turn::Over { arranged, note }) => {
                if arranged {
                    match self.tell_again(&ending).await {
                        Ok(summary) => ending.summary = summary,
                        Err(e) => {
                            tracing::warn!(error = %e, "the review's item could not be updated");
                        }
                    }
                }
                if let Some(note) = note {
                    ending.summary.push_str(". ");
                    ending.summary.push_str(note);
                }
            }
            // The review itself is done and shown.
            Err(e) => tracing::warn!(error = %e, "the review had no model help"),
        }
        Handled::Succeeded {
            summary: ending.summary,
            scheduled_for: None,
        }
    }

    /// Shows the review's item with what the model changed, and returns the run's summary.
    async fn tell_again(&self, ending: &Ending) -> Result<String, String> {
        let (dir, id, note) = (
            self.data_dir.clone(),
            ending.run_id.clone(),
            ending.note.clone(),
        );
        let _telling = self.telling.lock().await;
        let (summary, told) =
            blocking(move || wrap_up(&tables(&dir)?, &id, note.as_deref())).await?;
        self.tell(told).await;
        Ok(summary)
    }

    async fn turn(&self, run: &Run) -> Result<Turn, String> {
        let Some(help) = self.help.clone() else {
            return Ok(NONE);
        };
        let now = self.engine.now();
        let (dir, id) = (self.data_dir.clone(), run.id.clone());
        let read = blocking(move || {
            let store = tables(&dir)?;
            let Some(at) = store.recorded_at(&id)? else {
                return Ok(None);
            };
            let day = local_day(at);
            Ok(Some((day, store.pass_on(day)?)))
        })
        .await?;
        let Some((day, had)) = read else {
            return Ok(NONE);
        };
        if let Some(pass) = had.filter(|pass| pass.called) {
            return self.take_over(run, pass.answer).await;
        }
        if !help.enabled() {
            return Ok(NONE);
        }
        if local_day(now) != day {
            self.skip(run, day, PassReason::Chat, None).await?;
            return Ok(without(CHAT_NEEDED_THEM));
        }
        let model = match help.model() {
            Ok(model) => model,
            Err(block) => {
                let (reason, note) = why_blocked(&block);
                let detail = match block {
                    ModelBlock::Unusable(why) => Some(why),
                    ModelBlock::NoModel | ModelBlock::LocalOnly => None,
                };
                self.skip(run, day, reason, detail).await?;
                return Ok(without(note));
            }
        };
        if help.calls_on(utc_day(now), Spender::Review).await > 0 {
            self.skip(run, day, PassReason::Used, None).await?;
            return Ok(without("Model help skipped: today's call is used"));
        }
        if let Some(wait) = chat_first_gate(help.env(), run, &model, CALLS, now).await {
            if end_of(day).is_some_and(|end| wait.at < end) {
                return Ok(Turn::Wait {
                    at: wait.at,
                    reason: wait.reason,
                });
            }
            self.skip(run, day, PassReason::Chat, None).await?;
            return Ok(without(CHAT_NEEDED_THEM));
        }
        self.call(help.as_ref(), run, &model, day).await
    }

    /// Makes the day's one call and keeps what came of it.
    async fn call(
        &self,
        help: &dyn ModelHelp,
        run: &Run,
        model: &RunModel,
        day: NaiveDate,
    ) -> Result<Turn, String> {
        let now = self.engine.now();
        let (dir, engine, id) = (
            self.data_dir.clone(),
            self.engine.store().clone(),
            run.id.clone(),
        );
        let question = blocking(move || {
            let Look::Loaded(store, loaded) = look(&dir, &engine)? else {
                return Ok(None);
            };
            let question =
                Question::new(&store.findings(&id)?, &loaded, &store.dismissed(now)?, now);
            // Taken only when there is something to ask.
            match question {
                Some(question) if store.claim_pass(&id, day, now)? => Ok(Some(question)),
                _ => Ok(None),
            }
        })
        .await?;
        let Some(question) = question else {
            return Ok(NONE);
        };
        // What the checks found is on the page while the model answers.
        self.sink.changed();
        help.count(Spender::Review, &model.pool).await;
        let asked = help.ask(model, &question.prompt()).await;
        if let Err(failure) = &asked {
            if let Some(until) = failure.hold_until {
                help.env().hold_pool(&model.pool, until);
            }
        }
        let (dir, id) = (self.data_dir.clone(), run.id.clone());
        let now = self.engine.now();
        blocking(move || {
            let store = tables(&dir)?;
            let reply = match asked {
                Ok(reply) => reply,
                Err(failure) => {
                    store.fail_pass(&id, PassReason::NoAnswer, Some(&failure.detail), None)?;
                    return Ok(NONE);
                }
            };
            match read_pass(&reply, &question) {
                Some(answer) => {
                    store.finish_pass(&id, &answer, now)?;
                    Ok(Turn::Over {
                        arranged: !answer.added.is_empty(),
                        note: None,
                    })
                }
                None => {
                    store.fail_pass(&id, PassReason::Unreadable, None, Some(start_of(&reply)))?;
                    Ok(NONE)
                }
            }
        })
        .await
    }

    /// Arranges another review of the day by what the model said already. Its suggestions
    /// come back while their tasks are as it was shown them and have no other.
    async fn take_over(&self, run: &Run, answer: Answer) -> Result<Turn, String> {
        if answer.ranking.is_empty() && answer.added.is_empty() {
            return Ok(NONE);
        }
        let now = self.engine.now();
        let (dir, engine, id) = (
            self.data_dir.clone(),
            self.engine.store().clone(),
            run.id.clone(),
        );
        blocking(move || {
            let Look::Loaded(store, loaded) = look(&dir, &engine)? else {
                return Ok(NONE);
            };
            let taken = taken(&store.findings(&id)?, &store.dismissed(now)?);
            let rules = Rules::new(loaded.facts(&[], now));
            let mut added = answer.added;
            added.retain(|found| {
                !taken.contains(&found.task_id)
                    && rules.facts_key(found.rule, &found.task_id, None).as_ref()
                        == Some(&found.value_key)
            });
            store.reuse_pass(&id, &answer.ranking, &added, now)?;
            Ok(Turn::Over {
                arranged: !added.is_empty(),
                note: None,
            })
        })
        .await
    }

    async fn skip(
        &self,
        run: &Run,
        day: NaiveDate,
        reason: PassReason,
        detail: Option<String>,
    ) -> Result<(), String> {
        let (dir, id, now) = (self.data_dir.clone(), run.id.clone(), self.engine.now());
        blocking(move || {
            tables(&dir)?
                .skip_pass(&id, day, (reason, detail.as_deref()), now)
                .map(|_| ())
        })
        .await
    }

    /// Ends a run that still waits for the model when it should not any more: its day is
    /// over (the next review must not be folded into it), the user asked for another
    /// review, or turned the help off. True when it ended.
    pub(super) async fn end_wait(&self, handler: &Arc<dyn JobHandler>) -> EngineResult<bool> {
        let asked = {
            let mut lane = self.lane();
            lane.recheck = false;
            lane.asked.is_some()
        };
        let (dir, engine) = (self.data_dir.clone(), self.engine.store().clone());
        let waiting = blocking(move || {
            let Some(run) = engine
                .active_run(REVIEW_JOB)
                .map_err(|e| e.to_string())?
                .filter(waits_for_model)
            else {
                return Ok(None);
            };
            let store = tables(&dir)?;
            let Some(at) = store.recorded_at(&run.id)? else {
                return Ok(None);
            };
            let rules: Vec<Rule> = store
                .findings(&run.id)?
                .iter()
                .map(|f| f.found.rule)
                .collect();
            Ok(Some((run, local_day(at), summary(&rules))))
        })
        .await;
        let (run, day, found) = match waiting {
            Ok(Some(waiting)) => waiting,
            Ok(None) => return Ok(false),
            Err(e) => {
                tracing::warn!(error = %e, "the review waiting for the model could not be read");
                return Ok(false);
            }
        };
        let on = self.help.as_ref().is_some_and(|help| help.enabled());
        let over = local_day(self.engine.now()) != day;
        if on && !over && !asked {
            return Ok(false);
        }
        let ending = self.lane().helping.take();
        let mut summary = ending
            .filter(|ending| ending.run_id == run.id)
            .map_or(found, |ending| ending.summary);
        if on && over {
            if let Err(e) = self.skip(&run, day, PassReason::Chat, None).await {
                tracing::warn!(error = %e, "the review's skipped model help was not kept");
            }
            summary.push_str(". ");
            summary.push_str(CHAT_NEEDED_THEM);
        }
        let ended = Handled::Succeeded {
            summary,
            scheduled_for: None,
        };
        let settled = self
            .engine
            .settle(handler, REVIEW_JOB, &run.id, ended)
            .await?;
        Ok(settled.is_some())
    }
}

#[cfg(test)]
#[path = "help_tests.rs"]
mod tests;
