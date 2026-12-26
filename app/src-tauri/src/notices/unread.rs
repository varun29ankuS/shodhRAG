//! Automations whose results nobody opens: after five in a row, Shodh offers to turn one
//! off. Only results since Shodh began to keep track count, and since one was last opened.

use chrono::{DateTime, TimeDelta, Utc};
use shodh_rag::engine::store::{parse_instant, Run, RunState, Trigger};

use super::candidate::{title_fact, Candidate, Evidence, EvidenceKind, Facts};
use crate::automations::NOTHING_NEW;

/// How many results in a row must be left unopened.
const UNREAD_RESULTS: usize = 5;
/// How long the offer waits for an answer, in days.
const OPEN_DAYS: i64 = 14;

/// An automation as the notices look at it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Watched {
    pub id: String,
    pub name: String,
    pub instruction: String,
    pub enabled: bool,
    /// Its latest runs, newest first.
    pub runs: Vec<Run>,
}

/// When `run` gave a result nobody had asked for just then: a run the user started, one that
/// failed or was skipped, and one that found nothing new leave nothing to open.
fn result_at(run: &Run) -> Option<DateTime<Utc>> {
    if run.state != RunState::Succeeded || run.trigger == Trigger::Manual {
        return None;
    }
    let summary = run.summary.as_deref().unwrap_or("");
    if summary.starts_with(NOTHING_NEW) {
        return None;
    }
    parse_instant(run.ended_at.as_deref()?)
}

/// The offer to turn `automation` off, when its last results since `since` were not opened.
pub(crate) fn unread(
    automation: &Watched,
    since: DateTime<Utc>,
    now: DateTime<Utc>,
) -> Option<Candidate> {
    if !automation.enabled {
        return None;
    }
    let results: Vec<(&Run, DateTime<Utc>)> = automation
        .runs
        .iter()
        .filter_map(|run| result_at(run).map(|at| (run, at)))
        .filter(|(_, at)| *at > since)
        .collect();
    if results.len() < UNREAD_RESULTS {
        return None;
    }
    Some(Candidate {
        subject_key: automation.id.clone(),
        facts: Facts::UnreadAutomation {
            automation_id: automation.id.clone(),
            name: title_fact(&automation.name),
            results: results.len(),
        },
        evidence: results
            .iter()
            .take(UNREAD_RESULTS)
            .map(|(run, at)| Evidence {
                kind: EvidenceKind::Run,
                id: run.id.clone(),
                parent: Some(automation.id.clone()),
                label: String::new(),
                at: Some(at.to_rfc3339()),
            })
            .collect(),
        expires_at: now + TimeDelta::days(OPEN_DAYS),
    })
}
