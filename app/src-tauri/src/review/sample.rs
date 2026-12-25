//! A review for the launch probe's scenes: run at once over the profile's sample issues,
//! outside the loop (whose lane stays shut there), and forgotten after the picture.

use std::path::Path;

use chrono::Utc;
use shodh_rag::engine::lease::lease_cutoff;
use shodh_rag::engine::store::{End, EngineStore, NewRun, RunState, Trigger};
use shodh_rag::inbox::NewInboxItem;

use super::duplicates::Duplicates;
use super::help::local_day;
use super::rules::{shown_key, status_fix};
use super::store::{Answer, Cause, NewFinding, ReviewStore, Rule};
use super::{conclude, ensure_job, look, Look, REVIEW_JOB};
use crate::calendar_store::CalendarStore;

/// Who claims the sample's runs.
const TOKEN: &str = "launch-probe";

/// Reviews the tasks of `data_dir` now and returns what the Inbox shows of it. `duplicates`
/// are the pairs (newer, older) said to be alike, since a probe has no search model;
/// `nothing` reviews as if there were nothing to suggest. Blocking.
pub(crate) fn run(
    engine: &EngineStore,
    data_dir: &Path,
    duplicates: &[(String, String)],
    nothing: bool,
) -> Result<Option<NewInboxItem>, String> {
    let now = Utc::now();
    let error = |e: shodh_rag::engine::store::EngineError| e.to_string();
    ensure_job(engine, now).map_err(error)?;
    let Look::Loaded(store, mut loaded) = look(data_dir, engine)? else {
        return Err("the sample review needs the tasks in the app database".to_string());
    };
    if nothing {
        loaded.tasks.clear();
    }
    let id = uuid::Uuid::new_v4().to_string();
    let new = NewRun {
        id: id.clone(),
        job_id: REVIEW_JOB.to_string(),
        trigger: Trigger::Manual,
        scheduled_for: None,
        missed: 0,
        state: RunState::Queued,
        summary: None,
    };
    engine
        .insert_run(&new, now)
        .map_err(error)?
        .map_err(|active| format!("a review is active already ({})", active.id))?;
    engine
        .claim(&id, TOKEN, false, false, now, &lease_cutoff(now))
        .map_err(error)?
        .ok_or("the sample review could not be started")?;
    let duplicates = Duplicates {
        pairs: duplicates.to_vec(),
        ..Duplicates::default()
    };
    let (summary, told) = conclude(&store, &loaded, &duplicates, &id, Cause::User, now)?;
    let end = End::Succeeded {
        summary,
        scheduled_for: None,
    };
    engine.finish(&id, TOKEN, &end, now).map_err(error)?;
    Ok(told)
}

/// A model's help with the latest sample review, as an answer of one would be kept: its
/// words for a task's finding, which goes first, and a task it suggests to start.
pub(crate) struct SampleHelp<'a> {
    /// (task id, words)
    pub words: (&'a str, &'a str),
    /// (task id, reason)
    pub start: (&'a str, &'a str),
}

/// Adds `help` to the latest review of `data_dir`. No model is asked. Blocking.
pub(crate) fn add_help(
    engine: &EngineStore,
    data_dir: &Path,
    help: &SampleHelp<'_>,
) -> Result<(), String> {
    let now = Utc::now();
    let Look::Loaded(store, loaded) = look(data_dir, engine)? else {
        return Err("the sample review needs the tasks in the app database".to_string());
    };
    let run = store
        .latest_run()?
        .ok_or("the model helps with a review that ran")?;
    let first = store
        .findings(&run.run_id)?
        .into_iter()
        .find(|f| f.found.task_id == help.words.0)
        .ok_or("the model words a finding there is")?
        .found
        .fact_key();
    let task = loaded
        .tasks
        .iter()
        .find(|t| t.id == help.start.0)
        .ok_or("the model suggests to start a task there is")?;
    let answer = Answer {
        ranking: vec![first.clone()],
        words: vec![(first, help.words.1.to_string())],
        added: vec![NewFinding {
            rule: Rule::Model,
            task_id: task.id.clone(),
            other_id: None,
            value_key: shown_key(task),
            fix: Some(status_fix("in_progress")),
            reason: help.start.1.to_string(),
        }],
        reasoning: None,
    };
    if !store.claim_pass(&run.run_id, local_day(now), now)? {
        return Err("the sample review has the day's model help already".to_string());
    }
    store.finish_pass(&run.run_id, &answer, now)
}

/// Forgets every review of `data_dir`, as before the first. Blocking.
pub(crate) fn forget(engine: &EngineStore, data_dir: &Path) -> Result<(), String> {
    let now = Utc::now();
    engine.delete_job(REVIEW_JOB).map_err(|e| e.to_string())?;
    ensure_job(engine, now).map_err(|e| e.to_string())?;
    match CalendarStore::in_dir(data_dir).task_db() {
        // The findings and the runs go with the engine's runs.
        Some(db) => {
            let store = ReviewStore::new(db.clone());
            store.forget_passes()?;
            store.prune(now)
        }
        None => Ok(()),
    }
}
