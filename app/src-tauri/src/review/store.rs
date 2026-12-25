//! The daily review's tables in `shodh.db` (migrations 26 and 27): each run, what it found,
//! what the user set aside, the title vectors of the duplicates check, and each day's model
//! help. They sit beside the tasks, on the task database's connection.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use chrono::{DateTime, Local, NaiveDate, TimeDelta, Utc};
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use shodh_rag::engine::lease::timestamp;
use shodh_rag::engine::store::parse_instant;

use crate::task_db::TaskDb;

/// Days a dismissed suggestion stays away while its facts are the same.
pub(crate) const DISMISSED_DAYS: i64 = 14;

/// The only subject a finding has today.
const TASK: &str = "task";

macro_rules! stored_enum {
    ($(#[$meta:meta])* $name:ident { $($(#[$vmeta:meta])* $variant:ident => $text:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub(crate) enum $name {
            $($(#[$vmeta])* $variant),+
        }

        impl $name {
            pub(crate) fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $text),+
                }
            }

            fn parse(text: &str) -> Option<Self> {
                match text {
                    $($text => Some(Self::$variant),)+
                    _ => None,
                }
            }
        }
    };
}

stored_enum!(
    /// The review's rules, in the order they are tried: a task has the first that holds.
    Rule {
        Overdue => "overdue",
        DueBeforeBlocker => "due_before_blocker",
        AfterTarget => "after_target",
        Unblocked => "unblocked",
        DueSoon => "due_soon",
        Duplicate => "duplicate",
        RepeatWaiting => "repeat_waiting",
        /// Not a rule of the review's: the model's own suggestion ([`super::pass`]).
        Model => "model",
    }
);

stored_enum!(
    /// Where a finding stands.
    FindingState {
        Open => "open",
        Applied => "applied",
        Dismissed => "dismissed",
        /// Its facts changed since the run.
        Stale => "stale",
        /// A later run took its place before anyone decided.
        Superseded => "superseded",
    }
);

stored_enum!(
    /// Why a review ran.
    Cause {
        /// The daily time, or the catch-up of one missed.
        Schedule => "schedule",
        /// The first review on this computer.
        First => "first",
        /// The first open task appeared after a review with nothing to look at.
        FirstTask => "first_task",
        User => "user",
    }
);

stored_enum!(
    /// Why duplicates were not (all) looked for.
    DuplicatesSkipped {
        NoModels => "no_models",
        TooMany => "too_many",
    }
);

stored_enum!(
    /// How a day's model help went.
    PassState {
        Done => "done",
        Failed => "failed",
        /// No call was made.
        Skipped => "skipped",
    }
);

stored_enum!(
    /// Why model help was skipped or failed.
    PassReason {
        /// Chat needed the calls until the day was over.
        Chat => "chat",
        LocalOnly => "local_only",
        NoModel => "no_model",
        /// The automations' model cannot be used now.
        Unusable => "unusable",
        /// The day of the count of calls (UTC) has its one call already.
        Used => "used",
        /// The call failed.
        NoAnswer => "no_answer",
        Unreadable => "unreadable",
        /// Shodh closed during the call.
        Stopped => "stopped",
    }
);

/// What a fix changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum FixField {
    Due,
    Status,
    Duplicate,
    /// Only the model suggests one.
    Priority,
}

/// The change a finding suggests.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Fix {
    pub field: FixField,
    /// The due date as the task stores it, the status, the priority, or the older task's id.
    pub value: String,
    /// The older task's key, for a duplicate.
    pub other_key: Option<String>,
}

/// What one rule found about one task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct NewFinding {
    pub rule: Rule,
    pub task_id: String,
    pub other_id: Option<String>,
    /// SHA-256 of the facts that fired the rule.
    pub value_key: String,
    pub fix: Option<Fix>,
    pub reason: String,
}

/// A finding as stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Finding {
    pub id: String,
    pub run_id: String,
    pub state: FindingState,
    pub found: NewFinding,
}

/// One run of the review.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ReviewRun {
    pub run_id: String,
    pub cause: Cause,
    /// There was no open task to look at.
    pub empty: bool,
    /// Findings past the most a run keeps.
    pub more: usize,
    pub duplicates_skipped: Option<DuplicatesSkipped>,
}

/// A dismissal's key: the rule, the task and the facts.
pub(crate) type FactKey = (Rule, String, String);

impl NewFinding {
    pub(crate) fn fact_key(&self) -> FactKey {
        (self.rule, self.task_id.clone(), self.value_key.clone())
    }
}

/// What the model said of a review. It names findings by their facts, so another review of
/// the same day takes it over.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Answer {
    /// The findings it named, the most pressing first.
    pub ranking: Vec<FactKey>,
    /// Its words, in place of the rule's.
    pub words: Vec<(FactKey, String)>,
    /// Its own suggestions, checked.
    pub added: Vec<NewFinding>,
    pub reasoning: Option<String>,
}

/// A day's model help, as stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Pass {
    pub state: PassState,
    /// The day's one call was made.
    pub called: bool,
    pub reason: Option<PassReason>,
    /// The provider's words, when the call failed.
    pub detail: Option<String>,
    pub answer: Answer,
}

/// The vector of a task's title.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct TitleVector {
    pub task_id: String,
    pub title_sha: String,
    pub vector: Vec<f32>,
}

/// SHA-256, in hex.
pub(crate) fn sha_hex(text: &str) -> String {
    hex::encode(Sha256::digest(text.as_bytes()))
}

/// The id of what `rule` found about `task_id` in `run_id`: the same each time, so a run
/// taken up again never makes a second one.
fn finding_id(run_id: &str, rule: Rule, task_id: &str) -> String {
    let mut id = sha_hex(&format!("{run_id}/{}/{task_id}", rule.as_str()));
    id.truncate(16);
    id
}

fn db_error(e: impl std::fmt::Display) -> String {
    format!("the review's database: {e}")
}

fn parsed<T>(index: usize, text: &str, parse: impl Fn(&str) -> Option<T>) -> rusqlite::Result<T> {
    parse(text).ok_or_else(|| {
        rusqlite::Error::FromSqlConversionFailure(
            index,
            rusqlite::types::Type::Text,
            format!("unknown value {text:?}").into(),
        )
    })
}

const FINDING_COLS: &str =
    "id, run_id, rule, subject_id, other_id, value_key, fix_json, reason, state";

fn finding_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Finding> {
    let fix: Option<String> = r.get(6)?;
    Ok(Finding {
        id: r.get(0)?,
        run_id: r.get(1)?,
        found: NewFinding {
            rule: parsed(2, &r.get::<_, String>(2)?, Rule::parse)?,
            task_id: r.get(3)?,
            other_id: r.get(4)?,
            value_key: r.get(5)?,
            fix: fix
                .map(|text| parsed(6, &text, |t| serde_json::from_str(t).ok()))
                .transpose()?,
            reason: r.get(7)?,
        },
        state: parsed(8, &r.get::<_, String>(8)?, FindingState::parse)?,
    })
}

/// A JSON column, or its default when empty.
fn json_column<T: serde::de::DeserializeOwned + Default>(
    r: &rusqlite::Row<'_>,
    index: usize,
) -> rusqlite::Result<T> {
    let text: Option<String> = r.get(index)?;
    text.map_or_else(
        || Ok(T::default()),
        |text| parsed(index, &text, |t| serde_json::from_str(t).ok()),
    )
}

fn json_text<T: Serialize>(value: &T) -> rusqlite::Result<String> {
    serde_json::to_string(value).map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))
}

fn pass_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Pass> {
    let reason: Option<String> = r.get(2)?;
    Ok(Pass {
        state: parsed(0, &r.get::<_, String>(0)?, PassState::parse)?,
        called: r.get(1)?,
        reason: reason
            .map(|text| parsed(2, &text, PassReason::parse))
            .transpose()?,
        detail: r.get(3)?,
        answer: Answer {
            reasoning: r.get(4)?,
            ranking: json_column(r, 5)?,
            words: json_column(r, 6)?,
            added: json_column(r, 7)?,
        },
    })
}

/// A day as `review_pass` keys it.
fn day_text(day: NaiveDate) -> String {
    day.format("%Y-%m-%d").to_string()
}

fn insert_finding(
    tx: &rusqlite::Transaction<'_>,
    run_id: &str,
    found: &NewFinding,
    rank: usize,
    at: &str,
) -> rusqlite::Result<()> {
    let fix = found.fix.as_ref().map(json_text).transpose()?;
    tx.execute(
        "INSERT INTO review_finding (id, run_id, rule, subject_kind, subject_id,
             other_id, value_key, fix_json, reason, rank, state, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 'open', ?11)",
        params![
            finding_id(run_id, found.rule, &found.task_id),
            run_id,
            found.rule.as_str(),
            TASK,
            found.task_id,
            found.other_id,
            found.value_key,
            fix,
            found.reason,
            i64::try_from(rank).unwrap_or(i64::MAX),
            at
        ],
    )?;
    Ok(())
}

/// Puts a run's findings in the model's order (those it did not name after, as the rules
/// ranked them) and its own suggestions last. Again, it changes nothing.
fn arrange(
    tx: &rusqlite::Transaction<'_>,
    run_id: &str,
    ranking: &[FactKey],
    added: &[NewFinding],
    at: &str,
) -> rusqlite::Result<()> {
    let mut findings: Vec<Finding> = tx
        .prepare(&format!(
            "SELECT {FINDING_COLS} FROM review_finding WHERE run_id = ?1 ORDER BY rank"
        ))?
        .query_map(params![run_id], finding_row)?
        .collect::<Result<_, _>>()?;
    findings.sort_by_key(|f| {
        let key = f.found.fact_key();
        ranking.iter().position(|k| *k == key).unwrap_or(usize::MAX)
    });
    for (rank, finding) in findings.iter().enumerate() {
        tx.execute(
            "UPDATE review_finding SET rank = ?2 WHERE id = ?1",
            params![finding.id, i64::try_from(rank).unwrap_or(i64::MAX)],
        )?;
    }
    let new = added.iter().filter(|a| {
        !findings
            .iter()
            .any(|f| f.found.rule == a.rule && f.found.task_id == a.task_id)
    });
    for (at_end, found) in new.enumerate() {
        insert_finding(tx, run_id, found, findings.len() + at_end, at)?;
    }
    Ok(())
}

const RUN_COLS: &str = "run_id, cause, empty, more, duplicates_skipped";

fn run_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<ReviewRun> {
    let skipped: Option<String> = r.get(4)?;
    Ok(ReviewRun {
        run_id: r.get(0)?,
        cause: parsed(1, &r.get::<_, String>(1)?, Cause::parse)?,
        empty: r.get(2)?,
        more: usize::try_from(r.get::<_, i64>(3)?).unwrap_or(0),
        duplicates_skipped: skipped
            .map(|text| parsed(4, &text, DuplicatesSkipped::parse))
            .transpose()?,
    })
}

/// A finding's move from one state to another, written in the transaction of the task it
/// changes ([`crate::task_db::SaveEdit::Finding`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FindingMove {
    id: String,
    from: FindingState,
    to: FindingState,
    decided_at: Option<String>,
    /// The value an applied fix replaced, as JSON.
    before: Option<String>,
}

impl FindingMove {
    /// An open finding's fix is written; `before` is the value it replaces.
    pub(crate) fn applied(
        id: &str,
        before: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<Self, String> {
        Ok(Self {
            id: id.to_string(),
            from: FindingState::Open,
            to: FindingState::Applied,
            decided_at: Some(timestamp(now)),
            before: Some(serde_json::to_string(&before).map_err(db_error)?),
        })
    }

    /// An applied fix is taken back.
    pub(crate) fn reopened(id: &str) -> Self {
        Self {
            id: id.to_string(),
            from: FindingState::Applied,
            to: FindingState::Open,
            decided_at: None,
            before: None,
        }
    }

    /// False when the finding is not in the state the move starts from.
    pub(crate) fn write(&self, tx: &rusqlite::Transaction<'_>) -> rusqlite::Result<bool> {
        tx.execute(
            "UPDATE review_finding SET state = ?3, decided_at = ?4, before_json = ?5
              WHERE id = ?1 AND state = ?2",
            params![
                self.id,
                self.from.as_str(),
                self.to.as_str(),
                self.decided_at,
                self.before
            ],
        )
        .map(|n| n > 0)
    }
}

/// The review's tables.
#[derive(Debug, Clone)]
pub(crate) struct ReviewStore {
    db: Arc<TaskDb>,
}

impl ReviewStore {
    pub(crate) fn new(db: Arc<TaskDb>) -> Self {
        Self { db }
    }

    /// Records a run with what it found, in rank order, and sets the open findings of the
    /// runs before it aside. False when the run is recorded already (it was taken up again
    /// after a crash): nothing is written.
    pub(crate) fn record(
        &self,
        run: &ReviewRun,
        findings: &[NewFinding],
        now: DateTime<Utc>,
    ) -> Result<bool, String> {
        let at = timestamp(now);
        self.db
            .connection()
            .write(|tx| -> rusqlite::Result<bool> {
                let added = tx.execute(
                    &format!(
                        "INSERT OR IGNORE INTO review_run ({RUN_COLS}, created_at)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6)"
                    ),
                    params![
                        run.run_id,
                        run.cause.as_str(),
                        run.empty,
                        i64::try_from(run.more).unwrap_or(i64::MAX),
                        run.duplicates_skipped.map(DuplicatesSkipped::as_str),
                        at
                    ],
                )?;
                if added == 0 {
                    return Ok(false);
                }
                tx.execute(
                    "UPDATE review_finding SET state = 'superseded'
                      WHERE state = 'open' AND run_id <> ?1",
                    params![run.run_id],
                )?;
                for (rank, found) in findings.iter().enumerate() {
                    insert_finding(tx, &run.run_id, found, rank, &at)?;
                }
                Ok(true)
            })
            .map_err(db_error)
    }

    /// The latest run recorded.
    pub(crate) fn latest_run(&self) -> Result<Option<ReviewRun>, String> {
        let conn = self.db.connection().read().map_err(db_error)?;
        conn.query_row(
            &format!(
                "SELECT {RUN_COLS} FROM review_run ORDER BY created_at DESC, rowid DESC LIMIT 1"
            ),
            [],
            run_row,
        )
        .optional()
        .map_err(db_error)
    }

    /// When a run was recorded, with what it found; `None` when it was not.
    pub(crate) fn recorded_at(&self, run_id: &str) -> Result<Option<DateTime<Utc>>, String> {
        let conn = self.db.connection().read().map_err(db_error)?;
        let at: Option<String> = conn
            .query_row(
                "SELECT created_at FROM review_run WHERE run_id = ?1",
                params![run_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_error)?;
        Ok(at.as_deref().and_then(parse_instant))
    }

    /// The model help of a day on this computer.
    pub(crate) fn pass_on(&self, day: NaiveDate) -> Result<Option<Pass>, String> {
        let conn = self.db.connection().read().map_err(db_error)?;
        conn.query_row(
            "SELECT state, calls, reason, detail, reasoning, ranking_json, words_json, added_json
               FROM review_pass WHERE local_day = ?1",
            params![day_text(day)],
            pass_row,
        )
        .optional()
        .map_err(db_error)
    }

    /// Takes the day's one call for `run_id`; false when it was taken already. Written
    /// before the call is made, as one that Shodh closed during: [`Self::finish_pass`] or
    /// [`Self::fail_pass`] says how it went.
    pub(crate) fn claim_pass(
        &self,
        run_id: &str,
        day: NaiveDate,
        now: DateTime<Utc>,
    ) -> Result<bool, String> {
        self.begin_pass(run_id, day, true, (PassReason::Stopped, None), now)
    }

    /// Says why `day` has no model help so far. A day whose call was made keeps its row.
    pub(crate) fn skip_pass(
        &self,
        run_id: &str,
        day: NaiveDate,
        why: (PassReason, Option<&str>),
        now: DateTime<Utc>,
    ) -> Result<bool, String> {
        self.begin_pass(run_id, day, false, why, now)
    }

    fn begin_pass(
        &self,
        run_id: &str,
        day: NaiveDate,
        call: bool,
        (reason, detail): (PassReason, Option<&str>),
        now: DateTime<Utc>,
    ) -> Result<bool, String> {
        let day = day_text(day);
        let state = if call {
            PassState::Failed
        } else {
            PassState::Skipped
        };
        self.db
            .connection()
            .write(|tx| -> rusqlite::Result<bool> {
                tx.execute(
                    "DELETE FROM review_pass WHERE calls = 0 AND (local_day = ?1 OR run_id = ?2)",
                    params![day, run_id],
                )?;
                let added = tx.execute(
                    "INSERT OR IGNORE INTO review_pass
                         (run_id, local_day, state, calls, reason, detail, created_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    params![
                        run_id,
                        day,
                        state.as_str(),
                        call,
                        reason.as_str(),
                        detail,
                        timestamp(now)
                    ],
                )?;
                Ok(added > 0)
            })
            .map_err(db_error)
    }

    /// Keeps what the model said, and arranges the run's findings by it.
    pub(crate) fn finish_pass(
        &self,
        run_id: &str,
        answer: &Answer,
        now: DateTime<Utc>,
    ) -> Result<(), String> {
        let at = timestamp(now);
        self.db
            .connection()
            .write(|tx| -> rusqlite::Result<()> {
                tx.execute(
                    "UPDATE review_pass SET state = 'done', reason = NULL, detail = NULL,
                         reasoning = ?2, ranking_json = ?3, words_json = ?4, added_json = ?5
                      WHERE run_id = ?1",
                    params![
                        run_id,
                        answer.reasoning,
                        json_text(&answer.ranking)?,
                        json_text(&answer.words)?,
                        json_text(&answer.added)?
                    ],
                )?;
                arrange(tx, run_id, &answer.ranking, &answer.added, &at)
            })
            .map_err(db_error)
    }

    /// The call gave nothing to use: why, the provider's words, and the start of the
    /// answer that could not be read.
    pub(crate) fn fail_pass(
        &self,
        run_id: &str,
        reason: PassReason,
        detail: Option<&str>,
        reply: Option<&str>,
    ) -> Result<(), String> {
        self.db
            .connection()
            .write(|tx| {
                tx.execute(
                    "UPDATE review_pass SET state = 'failed', reason = ?2, detail = ?3, reply = ?4
                      WHERE run_id = ?1",
                    params![run_id, reason.as_str(), detail, reply],
                )
            })
            .map(|_| ())
            .map_err(db_error)
    }

    /// Arranges a later run of the day by the help it already had. `added` are the model's
    /// suggestions that still hold.
    pub(crate) fn reuse_pass(
        &self,
        run_id: &str,
        ranking: &[FactKey],
        added: &[NewFinding],
        now: DateTime<Utc>,
    ) -> Result<(), String> {
        let at = timestamp(now);
        self.db
            .connection()
            .write(|tx| arrange(tx, run_id, ranking, added, &at))
            .map_err(db_error)
    }

    /// Whether a review ran for a first open task at or after `since`.
    pub(crate) fn ran_for_first_task_since(&self, since: DateTime<Utc>) -> Result<bool, String> {
        let conn = self.db.connection().read().map_err(db_error)?;
        conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM review_run
                             WHERE cause = 'first_task' AND created_at >= ?1)",
            params![timestamp(since)],
            |r| r.get(0),
        )
        .map_err(db_error)
    }

    /// Everything a run found, in rank order.
    pub(crate) fn findings(&self, run_id: &str) -> Result<Vec<Finding>, String> {
        let conn = self.db.connection().read().map_err(db_error)?;
        let mut stmt = conn
            .prepare(&format!(
                "SELECT {FINDING_COLS} FROM review_finding WHERE run_id = ?1 ORDER BY rank"
            ))
            .map_err(db_error)?;
        let rows = stmt
            .query_map(params![run_id], finding_row)
            .map_err(db_error)?;
        rows.collect::<Result<_, _>>().map_err(db_error)
    }

    pub(crate) fn finding(&self, id: &str) -> Result<Option<Finding>, String> {
        let conn = self.db.connection().read().map_err(db_error)?;
        conn.query_row(
            &format!("SELECT {FINDING_COLS} FROM review_finding WHERE id = ?1"),
            params![id],
            finding_row,
        )
        .optional()
        .map_err(db_error)
    }

    /// Moves a finding; false when it was not in the state the move starts from.
    fn move_state(&self, change: &FindingMove) -> Result<bool, String> {
        self.db
            .connection()
            .write(|tx| change.write(tx))
            .map_err(db_error)
    }

    /// The facts of an open finding changed.
    pub(crate) fn mark_stale(&self, id: &str, now: DateTime<Utc>) -> Result<bool, String> {
        self.move_state(&FindingMove {
            id: id.to_string(),
            from: FindingState::Open,
            to: FindingState::Stale,
            decided_at: Some(timestamp(now)),
            before: None,
        })
    }

    /// The value an applied fix replaced (`None` inside: the field was empty); `None` when
    /// the finding is not applied.
    pub(crate) fn value_before(&self, id: &str) -> Result<Option<Option<String>>, String> {
        let conn = self.db.connection().read().map_err(db_error)?;
        let stored: Option<Option<String>> = conn
            .query_row(
                "SELECT before_json FROM review_finding WHERE id = ?1 AND state = 'applied'",
                params![id],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_error)?;
        stored
            .flatten()
            .map(|text| serde_json::from_str(&text).map_err(db_error))
            .transpose()
    }

    /// Sets an open finding aside: its rule stays quiet about these facts for
    /// [`DISMISSED_DAYS`]. False when it was not open.
    pub(crate) fn dismiss(&self, finding: &Finding, now: DateTime<Utc>) -> Result<bool, String> {
        let at = timestamp(now);
        let until = timestamp(now + TimeDelta::days(DISMISSED_DAYS));
        self.db
            .connection()
            .write(|tx| -> rusqlite::Result<bool> {
                let moved = tx.execute(
                    "UPDATE review_finding SET state = 'dismissed', decided_at = ?2
                      WHERE id = ?1 AND state = 'open'",
                    params![finding.id, at],
                )?;
                if moved == 0 {
                    return Ok(false);
                }
                tx.execute(
                    "INSERT INTO review_dismissal (rule, subject_kind, subject_id, value_key,
                         dismissed_at, until)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                     ON CONFLICT (rule, subject_kind, subject_id, value_key) DO UPDATE SET
                         dismissed_at = excluded.dismissed_at, until = excluded.until",
                    params![
                        finding.found.rule.as_str(),
                        TASK,
                        finding.found.task_id,
                        finding.found.value_key,
                        at,
                        until
                    ],
                )?;
                Ok(true)
            })
            .map_err(db_error)
    }

    /// Takes a dismissal back; false when the finding was not dismissed.
    pub(crate) fn undismiss(&self, finding: &Finding) -> Result<bool, String> {
        self.db
            .connection()
            .write(|tx| -> rusqlite::Result<bool> {
                let moved = tx.execute(
                    "UPDATE review_finding SET state = 'open', decided_at = NULL
                      WHERE id = ?1 AND state = 'dismissed'",
                    params![finding.id],
                )?;
                if moved == 0 {
                    return Ok(false);
                }
                tx.execute(
                    "DELETE FROM review_dismissal
                      WHERE rule = ?1 AND subject_kind = ?2 AND subject_id = ?3
                        AND value_key = ?4",
                    params![
                        finding.found.rule.as_str(),
                        TASK,
                        finding.found.task_id,
                        finding.found.value_key
                    ],
                )?;
                Ok(true)
            })
            .map_err(db_error)
    }

    /// The dismissals that hold at `now`.
    pub(crate) fn dismissed(&self, now: DateTime<Utc>) -> Result<HashSet<FactKey>, String> {
        let conn = self.db.connection().read().map_err(db_error)?;
        let mut stmt = conn
            .prepare(
                "SELECT rule, subject_id, value_key FROM review_dismissal
                  WHERE subject_kind = ?1 AND until > ?2",
            )
            .map_err(db_error)?;
        let rows = stmt
            .query_map(params![TASK, timestamp(now)], |r| {
                Ok((
                    parsed(0, &r.get::<_, String>(0)?, Rule::parse)?,
                    r.get(1)?,
                    r.get(2)?,
                ))
            })
            .map_err(db_error)?;
        rows.collect::<Result<_, _>>().map_err(db_error)
    }

    /// Deletes what nothing needs any more: lapsed dismissals, the findings of runs the
    /// engine no longer keeps, their model help once its day is over (until then it is
    /// what says the day's call was made), and the vectors of deleted tasks.
    pub(crate) fn prune(&self, now: DateTime<Utc>) -> Result<(), String> {
        self.db
            .connection()
            .write(|tx| -> rusqlite::Result<()> {
                tx.execute(
                    "DELETE FROM review_dismissal WHERE until <= ?1",
                    params![timestamp(now)],
                )?;
                tx.execute(
                    "DELETE FROM review_finding WHERE run_id NOT IN (SELECT id FROM engine_run)",
                    [],
                )?;
                tx.execute(
                    "DELETE FROM review_run WHERE run_id NOT IN (SELECT id FROM engine_run)",
                    [],
                )?;
                tx.execute(
                    "DELETE FROM review_pass
                      WHERE local_day < ?1 AND run_id NOT IN (SELECT id FROM engine_run)",
                    params![day_text(now.with_timezone(&Local).date_naive())],
                )?;
                tx.execute(
                    "DELETE FROM review_title_vec WHERE task_id NOT IN (SELECT id FROM task)",
                    [],
                )?;
                Ok(())
            })
            .map_err(db_error)
    }

    /// Forgets every day's model help, for a sample review.
    pub(crate) fn forget_passes(&self) -> Result<(), String> {
        self.db
            .connection()
            .write(|tx| tx.execute("DELETE FROM review_pass", []))
            .map(|_| ())
            .map_err(db_error)
    }

    /// The title vectors `model` made, by task. Those of another model or length are left
    /// out, and replaced when their titles are read again.
    pub(crate) fn title_vectors(
        &self,
        model: &str,
        dim: usize,
    ) -> Result<HashMap<String, TitleVector>, String> {
        let conn = self.db.connection().read().map_err(db_error)?;
        let mut stmt = conn
            .prepare(
                "SELECT task_id, title_sha, vector FROM review_title_vec
                  WHERE model = ?1 AND dim = ?2",
            )
            .map_err(db_error)?;
        let rows = stmt
            .query_map(
                params![model, i64::try_from(dim).unwrap_or(i64::MAX)],
                |r| {
                    let bytes: Vec<u8> = r.get(2)?;
                    Ok(TitleVector {
                        task_id: r.get(0)?,
                        title_sha: r.get(1)?,
                        vector: bytes
                            .chunks_exact(4)
                            .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
                            .collect(),
                    })
                },
            )
            .map_err(db_error)?;
        let mut vectors = HashMap::new();
        for row in rows {
            let vector = row.map_err(db_error)?;
            if vector.vector.len() == dim {
                vectors.insert(vector.task_id.clone(), vector);
            }
        }
        Ok(vectors)
    }

    /// Keeps the vectors `model` made, in place of the tasks' earlier ones.
    pub(crate) fn keep_title_vectors(
        &self,
        model: &str,
        vectors: &[TitleVector],
        now: DateTime<Utc>,
    ) -> Result<(), String> {
        let at = timestamp(now);
        self.db
            .connection()
            .write(|tx| -> rusqlite::Result<()> {
                for vector in vectors {
                    let bytes: Vec<u8> =
                        vector.vector.iter().flat_map(|v| v.to_le_bytes()).collect();
                    tx.execute(
                        "INSERT OR REPLACE INTO review_title_vec
                             (task_id, title_sha, model, dim, vector, updated_at)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                        params![
                            vector.task_id,
                            vector.title_sha,
                            model,
                            i64::try_from(vector.vector.len()).unwrap_or(i64::MAX),
                            bytes,
                            at
                        ],
                    )?;
                }
                Ok(())
            })
            .map_err(db_error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 11, 9, 0, 0).unwrap()
    }

    fn store() -> (tempfile::TempDir, ReviewStore) {
        let dir = tempfile::tempdir().unwrap();
        let db = TaskDb::open(&dir.path().join("shodh.db"), None).unwrap();
        (dir, ReviewStore::new(Arc::new(db)))
    }

    fn run(id: &str) -> ReviewRun {
        ReviewRun {
            run_id: id.to_string(),
            cause: Cause::Schedule,
            empty: false,
            more: 3,
            duplicates_skipped: Some(DuplicatesSkipped::NoModels),
        }
    }

    fn found(rule: Rule, task: &str) -> NewFinding {
        NewFinding {
            rule,
            task_id: task.to_string(),
            other_id: None,
            value_key: sha_hex(task),
            fix: Some(Fix {
                field: FixField::Due,
                value: "2026-12-14".to_string(),
                other_key: None,
            }),
            reason: "Overdue since Tue 8 Dec".to_string(),
        }
    }

    #[test]
    fn a_run_recorded_twice_adds_nothing_the_second_time() {
        let (_dir, store) = store();
        assert_eq!(store.latest_run().unwrap(), None);
        assert!(store
            .record(&run("r1"), &[found(Rule::Overdue, "a")], now())
            .unwrap());
        assert!(
            !store
                .record(&run("r1"), &[found(Rule::DueSoon, "a")], now())
                .unwrap(),
            "the run is recorded already, whatever it finds now"
        );
        let findings = store.findings("r1").unwrap();
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].found, found(Rule::Overdue, "a"));
        assert_eq!(findings[0].state, FindingState::Open);
        assert_eq!(findings[0].id.len(), 16);
        assert_eq!(store.latest_run().unwrap(), Some(run("r1")));
    }

    #[test]
    fn a_new_run_supersedes_open_findings_and_leaves_decided_ones() {
        let (_dir, store) = store();
        let all = ["a", "b", "c"].map(|t| found(Rule::Overdue, t));
        store.record(&run("r1"), &all, now()).unwrap();
        let first = store.findings("r1").unwrap();
        assert!(store.dismiss(&first[1], now()).unwrap());
        assert!(store
            .move_state(&FindingMove::applied(&first[2].id, Some("2026-12-08"), now()).unwrap())
            .unwrap());
        store
            .record(&run("r2"), &[], now() + TimeDelta::days(1))
            .unwrap();
        let states: Vec<FindingState> = store
            .findings("r1")
            .unwrap()
            .iter()
            .map(|f| f.state)
            .collect();
        assert_eq!(
            states,
            [
                FindingState::Superseded,
                FindingState::Dismissed,
                FindingState::Applied
            ]
        );
        assert_eq!(store.latest_run().unwrap().unwrap().run_id, "r2");
    }

    #[test]
    fn only_an_open_finding_is_decided_and_undo_opens_it_again() {
        let (_dir, store) = store();
        store
            .record(&run("r1"), &[found(Rule::Overdue, "a")], now())
            .unwrap();
        let finding = store.findings("r1").unwrap().remove(0);
        assert_eq!(store.value_before(&finding.id).unwrap(), None);
        assert!(store
            .move_state(&FindingMove::applied(&finding.id, None, now()).unwrap())
            .unwrap());
        assert_eq!(store.value_before(&finding.id).unwrap(), Some(None));
        assert!(!store.dismiss(&finding, now()).unwrap());
        assert!(store.dismissed(now()).unwrap().is_empty());
        assert!(store
            .move_state(&FindingMove::reopened(&finding.id))
            .unwrap());

        assert!(store.dismiss(&finding, now()).unwrap());
        let key = finding.found.fact_key();
        assert!(store.dismissed(now()).unwrap().contains(&key));
        assert!(store
            .dismissed(now() + TimeDelta::days(DISMISSED_DAYS - 1))
            .unwrap()
            .contains(&key));
        assert!(store
            .dismissed(now() + TimeDelta::days(DISMISSED_DAYS + 1))
            .unwrap()
            .is_empty());
        assert!(store.undismiss(&finding).unwrap());
        assert!(!store.undismiss(&finding).unwrap());
        assert!(store.dismissed(now()).unwrap().is_empty());
        assert_eq!(
            store.finding(&finding.id).unwrap().unwrap().state,
            FindingState::Open
        );
    }

    fn day(n: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 12, n).unwrap()
    }

    #[test]
    fn a_day_has_one_call_and_a_skipped_one_leaves_it_free() {
        let (_dir, store) = store();
        assert_eq!(store.pass_on(day(11)).unwrap(), None);
        let skip = (PassReason::LocalOnly, None);
        assert!(store.skip_pass("r1", day(11), skip, now()).unwrap());
        let skipped = store.pass_on(day(11)).unwrap().unwrap();
        assert_eq!(skipped.state, PassState::Skipped);
        assert_eq!(skipped.reason, Some(PassReason::LocalOnly));
        assert!(!skipped.called);

        assert!(store.claim_pass("r2", day(11), now()).unwrap());
        let claimed = store.pass_on(day(11)).unwrap().unwrap();
        assert_eq!(claimed.state, PassState::Failed, "until it answered");
        assert_eq!(claimed.reason, Some(PassReason::Stopped));
        assert!(claimed.called);
        assert!(!store.claim_pass("r2", day(11), now()).unwrap());
        assert!(!store.claim_pass("r3", day(11), now()).unwrap());
        assert!(!store.skip_pass("r3", day(11), skip, now()).unwrap());
        assert_eq!(store.pass_on(day(11)).unwrap(), Some(claimed));
        // The engine keeps neither run; today's row stays all the same.
        store.prune(now()).unwrap();
        assert!(store.pass_on(day(11)).unwrap().is_some());
        store.prune(now() + TimeDelta::days(2)).unwrap();
        assert_eq!(store.pass_on(day(11)).unwrap(), None);
        assert!(store.claim_pass("r3", day(12), now()).unwrap());
    }

    #[test]
    fn the_models_order_and_suggestions_are_kept_once() {
        let (_dir, store) = store();
        let all = ["a", "b", "c"].map(|t| found(Rule::Overdue, t));
        store.record(&run("r1"), &all, now()).unwrap();
        store.claim_pass("r1", day(11), now()).unwrap();
        let answer = Answer {
            ranking: vec![all[2].fact_key(), all[0].fact_key()],
            words: vec![(all[2].fact_key(), "Blocks the draft".to_string())],
            added: vec![found(Rule::Model, "d")],
            reasoning: Some("The draft waits on it.".to_string()),
        };
        store.finish_pass("r1", &answer, now()).unwrap();
        store
            .reuse_pass("r1", &answer.ranking, &answer.added, now())
            .unwrap();
        let tasks = |run: &str| -> Vec<String> {
            let findings = store.findings(run).unwrap();
            findings.into_iter().map(|f| f.found.task_id).collect()
        };
        assert_eq!(tasks("r1"), ["c", "a", "b", "d"]);
        let pass = store.pass_on(day(11)).unwrap().unwrap();
        assert_eq!((pass.state, pass.reason), (PassState::Done, None));
        assert_eq!(pass.answer, answer);
        // Another review of the day is arranged the same.
        store.record(&run("r2"), &all, now()).unwrap();
        store
            .reuse_pass("r2", &pass.answer.ranking, &pass.answer.added, now())
            .unwrap();
        assert_eq!(tasks("r2"), ["c", "a", "b", "d"]);
    }

    #[test]
    fn title_vectors_of_another_model_or_length_are_left_out() {
        let (_dir, store) = store();
        let vector = TitleVector {
            task_id: "a".to_string(),
            title_sha: sha_hex("run baselines"),
            vector: vec![0.25, -1.5],
        };
        store
            .keep_title_vectors("e5", std::slice::from_ref(&vector), now())
            .unwrap();
        assert_eq!(store.title_vectors("e5", 2).unwrap()["a"], vector);
        assert!(store.title_vectors("other", 2).unwrap().is_empty());
        assert!(store.title_vectors("e5", 3).unwrap().is_empty());
        store.prune(now()).unwrap();
        assert!(
            store.title_vectors("e5", 2).unwrap().is_empty(),
            "no such task any more"
        );
    }
}
