//! The notices' tables in `shodh.db` (migration 28): what was said, the user's No, and when
//! each source was last looked at.
//!
//! [`NoticeStore::offer`] is the one way in: it keeps a subject from being said twice, holds
//! to a No, drops what is past its time and takes a place in the day's budget, all in one
//! transaction, so neither a crash nor a second look can say more than was allowed.

use std::collections::HashSet;
use std::path::Path;

use chrono::{DateTime, NaiveDate, NaiveTime, TimeDelta, TimeZone, Utc};
use rusqlite::{params, OptionalExtension};
use serde::Serialize;
use shodh_rag::audit::{open_shared_connection, AuditKey, SharedConnection};
use shodh_rag::engine::clock::resolve_local;
use shodh_rag::engine::lease::timestamp;
use shodh_rag::engine::store::parse_instant;

use super::candidate::{Candidate, Evidence, Facts, NoticeKind};
use crate::personality::Shown;
use crate::review::sha_hex;

/// The most notices a day that are also a desktop notification.
pub(crate) const INTERRUPTIONS_A_DAY: i64 = 3;
/// Days a notice stays in the table after its time: longer than a brief's line rests.
const KEPT_DAYS: i64 = 90;

/// A day on this computer: its date and when it began.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LocalDay {
    pub date: NaiveDate,
    pub start: DateTime<Utc>,
}

impl LocalDay {
    pub fn of<Z: TimeZone>(now: DateTime<Utc>, zone: &Z) -> Self {
        let date = now.with_timezone(zone).date_naive();
        let start =
            resolve_local(zone, date.and_time(NaiveTime::MIN)).unwrap_or(now - TimeDelta::days(1));
        Self { date, start }
    }

    fn text(&self) -> String {
        self.date.format("%Y-%m-%d").to_string()
    }
}

/// What came of a candidate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Offered {
    /// It is in the Inbox now; `interrupts` when it has a place in the day's budget too.
    Said { interrupts: bool },
    /// Its subject was said before, or was there before Shodh began to look.
    Known,
    /// The user said No to its subject.
    Refused,
    /// Its time is over.
    Late,
}

/// A notice in the Inbox.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Notice {
    pub id: String,
    pub facts: Facts,
    pub evidence: Vec<Evidence>,
    pub expires_at: String,
    pub created_at: String,
}

/// The id of what is said of a subject: the same each time.
pub(super) fn notice_id(kind: NoticeKind, subject_key: &str) -> String {
    let mut id = sha_hex(&format!("{}/{subject_key}", kind.as_str()));
    id.truncate(16);
    id
}

fn db_error(e: impl std::fmt::Display) -> String {
    format!("the notices' database: {e}")
}

/// Notices in `shodh.db`.
pub(crate) struct NoticeStore {
    conn: SharedConnection,
}

impl NoticeStore {
    /// Opens `shodh.db` at `path`, applying pending migrations. Blocking, as every call.
    pub fn open(path: &Path, key: Option<&AuditKey>) -> Result<Self, String> {
        Ok(Self {
            conn: open_shared_connection(path, key).map_err(db_error)?,
        })
    }

    /// Keeps `candidate` as a notice, unless it must not be said (see [`Offered`]). With
    /// `may_interrupt` it also takes one of the day's [`INTERRUPTIONS_A_DAY`] places while
    /// there is one. A place is taken before the notification is shown, so a crash between
    /// the two loses a notification and never adds one.
    pub fn offer(
        &self,
        candidate: &Candidate,
        may_interrupt: bool,
        day: LocalDay,
        now: DateTime<Utc>,
    ) -> Result<Offered, String> {
        if candidate.expires_at <= now {
            return Ok(Offered::Late);
        }
        let kind = candidate.kind();
        let subject = &candidate.subject_key;
        let facts = serde_json::to_string(&candidate.facts).map_err(db_error)?;
        let evidence = serde_json::to_string(&candidate.evidence).map_err(db_error)?;
        self.conn
            .write(|tx| -> rusqlite::Result<Offered> {
                let refused: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM notice_no WHERE kind = ?1 AND subject_key = ?2)",
                    params![kind.as_str(), subject],
                    |r| r.get(0),
                )?;
                if refused {
                    return Ok(Offered::Refused);
                }
                // An instant of today, or one marked with today's date: neither a flight
                // nor a changed clock starts the count again.
                let used: i64 = tx.query_row(
                    "SELECT count(*) FROM notice
                      WHERE interrupted_at >= ?1 OR interrupted_day = ?2",
                    params![timestamp(day.start), day.text()],
                    |r| r.get(0),
                )?;
                let interrupts = may_interrupt && used < INTERRUPTIONS_A_DAY;
                let added = tx.execute(
                    "INSERT INTO notice (id, kind, subject_key, state, facts_json,
                         evidence_json, expires_at, interrupted_at, interrupted_day, created_at)
                     VALUES (?1, ?2, ?3, 'open', ?4, ?5, ?6, ?7, ?8, ?9)
                     ON CONFLICT DO NOTHING",
                    params![
                        notice_id(kind, subject),
                        kind.as_str(),
                        subject,
                        facts,
                        evidence,
                        timestamp(candidate.expires_at),
                        interrupts.then(|| timestamp(now)),
                        interrupts.then(|| day.text()),
                        timestamp(now),
                    ],
                )?;
                Ok(if added == 0 {
                    Offered::Known
                } else {
                    Offered::Said { interrupts }
                })
            })
            .map_err(db_error)
    }

    /// Keeps `subject_key` from being said, at least `until` then: there is nothing to say
    /// of it, it was there before Shodh began to look, or it was said and is still so.
    pub fn hush(
        &self,
        kind: NoticeKind,
        subject_key: &str,
        until: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Result<(), String> {
        self.conn
            .write(|tx| -> rusqlite::Result<()> {
                tx.execute(
                    "INSERT INTO notice (id, kind, subject_key, state, evidence_json,
                         expires_at, created_at)
                     VALUES (?1, ?2, ?3, 'quiet', '[]', ?4, ?5)
                     ON CONFLICT DO UPDATE SET expires_at = excluded.expires_at
                      WHERE state <> 'open' AND expires_at < excluded.expires_at",
                    params![
                        notice_id(kind, subject_key),
                        kind.as_str(),
                        subject_key,
                        timestamp(until),
                        timestamp(now),
                    ],
                )?;
                Ok(())
            })
            .map_err(db_error)
    }

    /// Whether `subject_key` was said, hushed or refused: nothing more to find out for it.
    pub fn is_settled(&self, kind: NoticeKind, subject_key: &str) -> Result<bool, String> {
        self.conn
            .read()
            .and_then(|conn| {
                conn.query_row(
                    "SELECT EXISTS(SELECT 1 FROM notice WHERE kind = ?1 AND subject_key = ?2)
                         OR EXISTS(SELECT 1 FROM notice_no WHERE kind = ?1 AND subject_key = ?2)",
                    params![kind.as_str(), subject_key],
                    |r| r.get(0),
                )
            })
            .map_err(db_error)
    }

    /// The subjects of the open notices of `kind`.
    pub fn open_subjects(
        &self,
        kind: NoticeKind,
        now: DateTime<Utc>,
    ) -> Result<HashSet<String>, String> {
        self.conn
            .read()
            .and_then(|conn| {
                conn.prepare(
                    "SELECT subject_key FROM notice
                      WHERE kind = ?1 AND state = 'open' AND expires_at > ?2",
                )?
                .query_map(params![kind.as_str(), timestamp(now)], |r| r.get(0))?
                .collect::<Result<_, _>>()
            })
            .map_err(db_error)
    }

    /// Ends the open notices of `kind` whose subject is not among `current`: what they say
    /// is no longer so. Returns their ids.
    pub fn end_others(
        &self,
        kind: NoticeKind,
        current: &HashSet<String>,
        now: DateTime<Utc>,
    ) -> Result<Vec<String>, String> {
        self.conn
            .write(|tx| -> rusqlite::Result<Vec<String>> {
                let open: Vec<(String, String)> = tx
                    .prepare(
                        "SELECT id, subject_key FROM notice
                          WHERE kind = ?1 AND state = 'open' AND expires_at > ?2",
                    )?
                    .query_map(params![kind.as_str(), timestamp(now)], |r| {
                        Ok((r.get(0)?, r.get(1)?))
                    })?
                    .collect::<Result<_, _>>()?;
                let mut ended = Vec::new();
                for (id, _) in open.into_iter().filter(|(_, key)| !current.contains(key)) {
                    tx.execute(
                        "UPDATE notice SET expires_at = ?2, decided_at = ?2 WHERE id = ?1",
                        params![id, timestamp(now)],
                    )?;
                    ended.push(id);
                }
                Ok(ended)
            })
            .map_err(db_error)
    }

    /// The open notice `id`, when its time is not over.
    pub fn open_notice(&self, id: &str, now: DateTime<Utc>) -> Result<Option<Notice>, String> {
        let open = self.open_notices(now)?;
        Ok(open.into_iter().find(|notice| notice.id == id))
    }

    /// The open notices whose time is not over, newest first. One this version cannot read
    /// is left out.
    pub fn open_notices(&self, now: DateTime<Utc>) -> Result<Vec<Notice>, String> {
        self.conn
            .read()
            .and_then(|conn| {
                let rows: Vec<(String, String, String, String, String)> = conn
                    .prepare(
                        "SELECT id, facts_json, evidence_json, expires_at, created_at
                           FROM notice WHERE state = 'open' AND expires_at > ?1
                          ORDER BY created_at DESC, id",
                    )?
                    .query_map(params![timestamp(now)], |r| {
                        Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
                    })?
                    .collect::<Result<_, _>>()?;
                Ok(rows)
            })
            .map(|rows| {
                rows.into_iter()
                    .filter_map(|(id, facts, evidence, expires_at, created_at)| {
                        let read = serde_json::from_str(&facts).and_then(|facts| {
                            serde_json::from_str(&evidence).map(|evidence| (facts, evidence))
                        });
                        match read {
                            Ok((facts, evidence)) => Some(Notice {
                                id,
                                facts,
                                evidence,
                                expires_at,
                                created_at,
                            }),
                            Err(e) => {
                                tracing::warn!(id = %id, error = %e, "a notice could not be read");
                                None
                            }
                        }
                    })
                    .collect()
            })
            .map_err(db_error)
    }

    /// The lines the briefs still in the table had, each with its day.
    pub fn brief_lines(&self) -> Result<Vec<Shown>, String> {
        self.conn
            .read()
            .and_then(|conn| {
                conn.prepare(
                    "SELECT subject_key, facts_json FROM notice
                      WHERE kind = ?1 AND facts_json IS NOT NULL",
                )?
                .query_map(params![NoticeKind::MorningBrief.as_str()], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })?
                .collect::<Result<Vec<(String, String)>, _>>()
            })
            .map(|rows| {
                rows.into_iter()
                    .filter_map(|(day, facts)| {
                        let date = NaiveDate::parse_from_str(&day, "%Y-%m-%d").ok()?;
                        match serde_json::from_str::<Facts>(&facts).ok()? {
                            Facts::MorningBrief {
                                line: Some(line), ..
                            } => Some(Shown { date, line }),
                            _ => None,
                        }
                    })
                    .collect()
            })
            .map_err(db_error)
    }

    /// The user's No: the notice goes, and nothing of its kind is said about its subject
    /// again. False when it was not open.
    pub fn refuse(&self, id: &str, now: DateTime<Utc>) -> Result<bool, String> {
        self.conn
            .write(|tx| -> rusqlite::Result<bool> {
                if !move_state(tx, id, "open", "dismissed", Some(now))? {
                    return Ok(false);
                }
                tx.execute(
                    "INSERT INTO notice_no (kind, subject_key, said_at)
                     SELECT kind, subject_key, ?2 FROM notice WHERE id = ?1
                     ON CONFLICT DO NOTHING",
                    params![id, timestamp(now)],
                )?;
                Ok(true)
            })
            .map_err(db_error)
    }

    /// The user's Yes. False when it was not open: of two clicks one is the answer.
    pub fn accept(&self, id: &str, now: DateTime<Utc>) -> Result<bool, String> {
        self.conn
            .write(|tx| move_state(tx, id, "open", "accepted", Some(now)))
            .map_err(db_error)
    }

    /// What a Yes asked for could not be done: the notice asks again.
    pub fn reopen(&self, id: &str) -> Result<bool, String> {
        self.conn
            .write(|tx| move_state(tx, id, "accepted", "open", None))
            .map_err(db_error)
    }

    /// How many suggestions the user said No to.
    pub fn refused_suggestions(&self) -> Result<usize, String> {
        let [a, b] = NoticeKind::SUGGESTIONS;
        self.conn
            .read()
            .and_then(|conn| {
                conn.query_row(
                    "SELECT count(*) FROM notice_no WHERE kind IN (?1, ?2)",
                    params![a.as_str(), b.as_str()],
                    |r| r.get::<_, i64>(0),
                )
            })
            .map(|n| usize::try_from(n).unwrap_or(0))
            .map_err(db_error)
    }

    /// Takes every No to a suggestion back: each may be asked again when it is found again.
    pub fn ask_again(&self) -> Result<(), String> {
        let [a, b] = NoticeKind::SUGGESTIONS;
        self.conn
            .write(|tx| -> rusqlite::Result<()> {
                tx.execute(
                    "DELETE FROM notice WHERE state = 'dismissed' AND kind IN (?1, ?2)",
                    params![a.as_str(), b.as_str()],
                )?;
                tx.execute(
                    "DELETE FROM notice_no WHERE kind IN (?1, ?2)",
                    params![a.as_str(), b.as_str()],
                )?;
                Ok(())
            })
            .map_err(db_error)
    }

    /// When `source` was last looked at.
    pub fn looked_at(&self, source: &str) -> Result<Option<DateTime<Utc>>, String> {
        self.conn
            .read()
            .and_then(|conn| {
                conn.query_row(
                    "SELECT looked_at FROM notice_look WHERE source = ?1",
                    params![source],
                    |r| r.get::<_, String>(0),
                )
                .optional()
            })
            .map(|at| at.as_deref().and_then(parse_instant))
            .map_err(db_error)
    }

    pub fn looked(&self, source: &str, now: DateTime<Utc>) -> Result<(), String> {
        self.conn
            .write(|tx| -> rusqlite::Result<()> {
                tx.execute(
                    "INSERT INTO notice_look (source, looked_at) VALUES (?1, ?2)
                     ON CONFLICT(source) DO UPDATE SET looked_at = excluded.looked_at",
                    params![source, timestamp(now)],
                )?;
                Ok(())
            })
            .map_err(db_error)
    }

    /// Whether the user is known to have sent mail to `address` from `mailbox`.
    pub fn is_written_to(&self, mailbox: &str, address: &str) -> Result<bool, String> {
        self.conn
            .read()
            .and_then(|conn| {
                conn.query_row(
                    "SELECT EXISTS(SELECT 1 FROM notice_written_to
                                    WHERE mailbox = ?1 AND address = ?2)",
                    params![mailbox, address],
                    |r| r.get(0),
                )
            })
            .map_err(db_error)
    }

    pub fn keep_written_to(&self, mailbox: &str, address: &str) -> Result<(), String> {
        self.conn
            .write(|tx| -> rusqlite::Result<()> {
                tx.execute(
                    "INSERT OR IGNORE INTO notice_written_to (mailbox, address) VALUES (?1, ?2)",
                    params![mailbox, address],
                )?;
                Ok(())
            })
            .map_err(db_error)
    }

    /// Forgets the addresses of every mailbox but `mailbox`; of all with `None`.
    pub fn forget_written_to(&self, mailbox: Option<&str>) -> Result<(), String> {
        self.conn
            .write(|tx| -> rusqlite::Result<()> {
                tx.execute(
                    "DELETE FROM notice_written_to WHERE ?1 IS NULL OR mailbox != ?1",
                    params![mailbox],
                )?;
                Ok(())
            })
            .map_err(db_error)
    }

    /// Marks the open notices whose time is over as ended, and forgets the oldest; a No is
    /// never forgotten. Returns the ids of the open ones that ended since the last call.
    pub fn sweep(&self, now: DateTime<Utc>) -> Result<Vec<String>, String> {
        self.conn
            .write(|tx| -> rusqlite::Result<Vec<String>> {
                let ended = tx
                    .prepare(
                        "UPDATE notice SET decided_at = ?1
                          WHERE state = 'open' AND expires_at <= ?1 AND decided_at IS NULL
                          RETURNING id",
                    )?
                    .query_map(params![timestamp(now)], |r| r.get(0))?
                    .collect::<Result<_, _>>()?;
                tx.execute(
                    "DELETE FROM notice WHERE expires_at < ?1",
                    params![timestamp(now - TimeDelta::days(KEPT_DAYS))],
                )?;
                Ok(ended)
            })
            .map_err(db_error)
    }

    /// When the next open notice ends.
    pub fn next_end(&self, now: DateTime<Utc>) -> Result<Option<DateTime<Utc>>, String> {
        self.conn
            .read()
            .and_then(|conn| {
                conn.query_row(
                    "SELECT min(expires_at) FROM notice WHERE state = 'open' AND expires_at > ?1",
                    params![timestamp(now)],
                    |r| r.get::<_, Option<String>>(0),
                )
            })
            .map(|at| at.as_deref().and_then(parse_instant))
            .map_err(db_error)
    }
}

fn move_state(
    tx: &rusqlite::Transaction<'_>,
    id: &str,
    from: &str,
    to: &str,
    decided: Option<DateTime<Utc>>,
) -> rusqlite::Result<bool> {
    Ok(tx.execute(
        "UPDATE notice SET state = ?3, decided_at = ?4 WHERE id = ?1 AND state = ?2",
        params![id, from, to, decided.map(timestamp)],
    )? > 0)
}
