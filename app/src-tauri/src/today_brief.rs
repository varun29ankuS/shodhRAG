//! What deserves the user's attention now, for the "Today" block on the start screen (the
//! empty Ask chat): one read of what the app already keeps, no model call, nothing changed.
//!
//! - **Rows.** At most [`MAX_ROWS`], most urgent first ([`rows_of`]): the user's tasks due
//!   and overdue, reminders still to ring today, automations that stopped, suggestions
//!   nobody decided on, answers Shodh closed during, and files not yet seen in What's new.
//!   Each row carries what the window needs to say it and to open it, never a sentence.
//! - **Each source on its own.** One that cannot be read is logged and left out; the others
//!   still show.
//! - **Bounded.** Everything runs off the main thread. The conversations are one file: only
//!   the messages of those updated in the last [`CHAT_DAYS`] days are parsed, and not again
//!   until the file changes ([`recent_chats`]).

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};

use chrono::{DateTime, Local, NaiveDate, TimeDelta, TimeZone, Utc};
use serde::Serialize;
use serde_json::Value;
use shodh_rag::engine::store::{HoldReason, Run, RunState};
use shodh_rag::whats_new::store::{FeedItem, FeedKind};
use tauri::{AppHandle, Manager};

use crate::agent_session_commands::AgentSessions;
use crate::agent_tools::proposals::{DETAIL_KIND, KINDS};
use crate::calendar_store::{is_closed, CalendarData, CalendarStore, TodoItem};
use crate::conversation_commands::{ConversationOutline, ConversationStore, FileStamp};
use crate::task_db::ProposalRow;
use crate::task_risk::stored_day;

/// Most rows the block shows.
pub const MAX_ROWS: usize = 5;
/// Most stopped answers offered at once.
pub const MAX_STOPPED: usize = 2;
/// How far back a conversation's suggestions and stopped answers count, in days.
pub const CHAT_DAYS: i64 = 14;
/// How long a failed automation run is told of, in days: an automation run once by hand
/// that failed is not on the start screen for good. One on hold is told of until resumed.
pub const FAILED_DAYS: i64 = 7;

/// One row of the block: what it says and what its one button opens.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum TodayRow {
    /// The user's open tasks due today, and those overdue.
    Tasks { due: usize, overdue: usize },
    /// Reminders still to ring today; the task and time are the next one's.
    Reminders {
        count: usize,
        task_id: String,
        title: String,
        at: DateTime<Utc>,
    },
    /// Automations that failed or are on hold; the id, name and trouble are the first one's.
    Automations {
        count: usize,
        automation_id: String,
        name: String,
        trouble: Trouble,
    },
    /// Suggestions neither saved nor dismissed; the answer is the newest one with any.
    Suggestions {
        count: usize,
        conversation_id: String,
        message_id: String,
    },
    /// An answer Shodh closed during, which can be continued.
    Stopped {
        conversation_id: String,
        message_id: String,
        title: String,
    },
    /// Files in What's new not yet seen; the folder's name when all are in one.
    Files {
        count: usize,
        folder: Option<String>,
    },
}

/// Why an automation needs a look.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Trouble {
    /// It does not run until the user resumes it.
    OnHold,
    /// Its last run failed.
    Failed,
}

/// The user's open tasks with a due date: how many are due today, how many overdue.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TasksDue {
    pub due: usize,
    pub overdue: usize,
}

/// A reminder still to ring today.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NextReminder {
    pub task_id: String,
    pub title: String,
    pub at: DateTime<Utc>,
}

/// An automation that needs a look.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Troubled {
    pub id: String,
    pub name: String,
    pub trouble: Trouble,
}

/// A conversation's undecided suggestions, and its newest answer with any.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenSuggestions {
    pub conversation_id: String,
    pub message_id: String,
    pub count: usize,
}

/// An answer that can be continued.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoppedAnswer {
    pub conversation_id: String,
    pub message_id: String,
    pub title: String,
}

/// What the rows are made of, each list in its own order: reminders by time, suggestions
/// and stopped answers newest first.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TodayInputs {
    pub tasks: TasksDue,
    pub reminders: Vec<NextReminder>,
    pub automations: Vec<Troubled>,
    pub suggestions: Vec<OpenSuggestions>,
    pub stopped: Vec<StoppedAnswer>,
    /// The folder's name of each unseen file.
    pub files: Vec<String>,
}

/// The rows, most urgent first: what has a time (tasks, reminders), what stopped working
/// (automations), what waits for an answer (suggestions, stopped answers), what is only new
/// (files). Over [`MAX_ROWS`], the second stopped answer gives way first, so no kind is
/// dropped while another shows twice; then the least urgent.
pub fn rows_of(inputs: TodayInputs) -> Vec<TodayRow> {
    let TodayInputs {
        tasks,
        reminders,
        automations,
        suggestions,
        stopped,
        files,
    } = inputs;
    let mut before: Vec<TodayRow> = Vec::new();
    if tasks.due > 0 || tasks.overdue > 0 {
        before.push(TodayRow::Tasks {
            due: tasks.due,
            overdue: tasks.overdue,
        });
    }
    let count = reminders.len();
    if let Some(next) = reminders.into_iter().next() {
        before.push(TodayRow::Reminders {
            count,
            task_id: next.task_id,
            title: next.title,
            at: next.at,
        });
    }
    let count = automations.len();
    if let Some(first) = automations.into_iter().next() {
        before.push(TodayRow::Automations {
            count,
            automation_id: first.id,
            name: first.name,
            trouble: first.trouble,
        });
    }
    let count = suggestions.iter().map(|s| s.count).sum();
    if let Some(newest) = suggestions.into_iter().find(|s| s.count > 0) {
        before.push(TodayRow::Suggestions {
            count,
            conversation_id: newest.conversation_id,
            message_id: newest.message_id,
        });
    }
    let files_row = files.first().map(|first| TodayRow::Files {
        count: files.len(),
        folder: files
            .iter()
            .all(|f| f == first)
            .then(|| first.clone())
            .filter(|f| !f.is_empty()),
    });
    let room = MAX_ROWS
        .saturating_sub(before.len() + usize::from(files_row.is_some()))
        .clamp(1, MAX_STOPPED);
    let mut rows = before;
    rows.extend(stopped.into_iter().take(room).map(|s| TodayRow::Stopped {
        conversation_id: s.conversation_id,
        message_id: s.message_id,
        title: s.title,
    }));
    rows.extend(files_row);
    rows.truncate(MAX_ROWS);
    rows
}

// ── Tasks and reminders ──────────────────────────────────────────

/// The user's own open tasks due on `today` and before it, with the day each was due: those
/// My issues lists, which is what the row opens. A task for someone else, or for Shodh, is
/// not among them.
pub fn due_tasks(data: &CalendarData, today: NaiveDate) -> Vec<(&TodoItem, NaiveDate)> {
    data.tasks
        .iter()
        .filter(|task| !is_closed(&task.status) && task.owner.is_me())
        .filter_map(|task| Some((task, stored_day(task.due_date.as_deref())?)))
        .filter(|(_, due)| *due <= today)
        .collect()
}

/// How many of [`due_tasks`] are due today, and how many overdue.
pub fn tasks_due(data: &CalendarData, today: NaiveDate) -> TasksDue {
    let tasks = due_tasks(data, today);
    let due = tasks.iter().filter(|(_, due)| *due == today).count();
    TasksDue {
        due,
        overdue: tasks.len() - due,
    }
}

/// The reminders still to ring on the day of `now` in `tz`, the next first.
pub fn reminders_today<Tz: TimeZone>(
    data: &CalendarData,
    now: DateTime<Utc>,
    tz: &Tz,
) -> Vec<NextReminder> {
    let today = now.with_timezone(tz).date_naive();
    crate::reminders::pending(data, tz)
        .into_iter()
        .filter(|r| r.at > now && r.at.with_timezone(tz).date_naive() == today)
        .map(|r| NextReminder {
            task_id: r.task_id,
            title: r.title,
            at: r.at,
        })
        .collect()
}

// ── Automations ──────────────────────────────────────────────────

/// Why an automation needs a look, if it does: on hold after failing (not when the user
/// put it on hold or turned it off), or its last run failed within [`FAILED_DAYS`] days.
pub fn trouble_of(
    enabled: bool,
    hold: Option<HoldReason>,
    failed_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> Option<Trouble> {
    if !enabled {
        return None;
    }
    match hold {
        Some(HoldReason::User) => None,
        Some(HoldReason::Failing | HoldReason::ModelUnavailable | HoldReason::Offline) => {
            Some(Trouble::OnHold)
        }
        None => failed_at
            .filter(|at| now.signed_duration_since(*at) <= TimeDelta::days(FAILED_DAYS))
            .map(|_| Trouble::Failed),
    }
}

/// When `run` failed; `None` for a run that did not.
fn failed_at(run: &Run) -> Option<DateTime<Utc>> {
    if run.state != RunState::Failed {
        return None;
    }
    instant(run.ended_at.as_deref().unwrap_or(&run.created_at))
}

// ── What's new ───────────────────────────────────────────────────

/// The folder's name of each file in What's new the user has not seen.
pub fn unseen_files(items: &[FeedItem]) -> Vec<String> {
    items
        .iter()
        .filter(|item| {
            item.kind == FeedKind::File && item.seen_at.is_none() && item.dismissed_at.is_none()
        })
        .map(|item| {
            item.data
                .get("folder")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        })
        .collect()
}

// ── Conversations ────────────────────────────────────────────────

/// One suggestion, as `chat_proposal` names it: its run, step and place.
type SuggestionKey = (String, String, u32);

/// An answer with suggestions.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SuggestingAnswer {
    message_id: String,
    /// The run that wrote it: while it runs, its suggestions cannot be saved yet.
    run_id: String,
    items: Vec<SuggestionKey>,
}

/// What a conversation has for the brief.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ChatDigest {
    conversation_id: String,
    title: String,
    updated_at: DateTime<Utc>,
    suggesting: Vec<SuggestingAnswer>,
    /// Its latest answer, when Shodh closed during it: the message and its run.
    stopped: Option<(String, String)>,
}

fn instant(text: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|t| t.with_timezone(&Utc))
}

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

/// The suggestions a stored transcript holds, as its cards draw them
/// (`features/ask/proposals.ts`, `proposalStepsOf`).
fn suggestions_in(transcript: &Value) -> Vec<SuggestionKey> {
    let Some(steps) = transcript.get("steps").and_then(Value::as_object) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (step_id, step) in steps {
        if text(step, "tool") != Some("propose_items") || text(step, "status") != Some("done") {
            continue;
        }
        let Some(detail) = step
            .get("detail")
            .filter(|d| text(d, "kind") == Some(DETAIL_KIND))
        else {
            continue;
        };
        let (Some(run_id), Some(items)) = (
            text(detail, "runId").filter(|r| !r.is_empty()),
            detail.get("items").and_then(Value::as_array),
        ) else {
            continue;
        };
        for (at, item) in items.iter().enumerate() {
            let known = text(item, "kind").is_some_and(|k| KINDS.contains(&k));
            let worded = text(item, "text").is_some_and(|t| !t.trim().is_empty());
            let place = item.get("idx").and_then(Value::as_u64).unwrap_or(at as u64);
            let Ok(idx) = u32::try_from(place) else {
                continue;
            };
            if known && worded {
                out.push((run_id.to_string(), step_id.clone(), idx));
            }
        }
    }
    out
}

/// Whether the window can restore a stored transcript (`fromPersisted` in
/// `features/agent/reducer.ts`): one it cannot has no Continue.
fn restorable(transcript: &Value) -> bool {
    text(transcript, "runId").is_some()
        && transcript.get("startedAtMs").is_some_and(Value::is_number)
        && transcript.get("blocks").is_some_and(Value::is_array)
        && transcript.get("steps").is_some_and(Value::is_object)
}

/// The latest answer of `chat`, when Shodh closed during it and Ask can continue it: the
/// last message, after a question, in a chat of the user's own (not an automation's run).
fn stopped_in(chat: &ConversationOutline) -> Option<(String, String)> {
    if chat.automation {
        return None;
    }
    let (last, earlier) = chat.messages.split_last()?;
    let transcript = last.transcript.as_ref()?;
    if last.role != "assistant"
        || !earlier.iter().any(|m| m.role == "user")
        || !restorable(transcript)
        || !crate::agent_transcript::stopped_by_close(transcript)
    {
        return None;
    }
    Some((last.id.clone(), text(transcript, "runId")?.to_string()))
}

/// What `chat` has for the brief; `None` when nothing.
fn digest_of(chat: ConversationOutline) -> Option<ChatDigest> {
    let suggesting: Vec<SuggestingAnswer> = chat
        .messages
        .iter()
        .filter(|m| m.role == "assistant")
        .filter_map(|m| {
            let transcript = m.transcript.as_ref()?;
            let items = suggestions_in(transcript);
            (!items.is_empty()).then(|| SuggestingAnswer {
                message_id: m.id.clone(),
                run_id: text(transcript, "runId").unwrap_or_default().to_string(),
                items,
            })
        })
        .collect();
    let stopped = stopped_in(&chat);
    if suggesting.is_empty() && stopped.is_none() {
        return None;
    }
    Some(ChatDigest {
        conversation_id: chat.id,
        title: chat.title,
        updated_at: chat.updated_at,
        suggesting,
        stopped,
    })
}

/// The digests of the conversations file as it was at `stamp`.
struct CachedChats {
    dir: PathBuf,
    stamp: FileStamp,
    chats: Arc<Vec<ChatDigest>>,
}

static CHATS: LazyLock<Mutex<Option<CachedChats>>> = LazyLock::new(|| Mutex::new(None));

/// The conversations updated since `since` that have something for the brief, newest
/// first. The file is read again only when it changed; `since` only moves on, so what was
/// kept holds every conversation a later brief may count. A connector's conversation is
/// read-only in Ask, with neither cards nor Continue: it is not among them.
fn recent_chats(dir: &Path, since: DateTime<Utc>) -> Result<Vec<ChatDigest>, String> {
    let store = ConversationStore::in_dir(dir);
    // Taken before the read: a write in between is read again next time.
    let stamp = store.stamp();
    let kept = CHATS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .filter(|c| stamp.is_some() && c.dir == dir && Some(c.stamp) == stamp)
        .map(|c| c.chats.clone());
    let chats = match kept {
        Some(chats) => chats,
        None => {
            let mut chats: Vec<ChatDigest> = store
                .outlines(since)?
                .into_iter()
                .filter_map(digest_of)
                .collect();
            chats.sort_by_key(|c| std::cmp::Reverse(c.updated_at));
            let chats = Arc::new(chats);
            if let Some(stamp) = stamp {
                *CHATS.lock().unwrap_or_else(|e| e.into_inner()) = Some(CachedChats {
                    dir: dir.to_path_buf(),
                    stamp,
                    chats: chats.clone(),
                });
            }
            chats
        }
    };
    Ok(chats
        .iter()
        .take_while(|c| c.updated_at >= since)
        .cloned()
        .collect())
}

/// The undecided suggestions of each of `chats`, in their order. `decided` reads what the
/// user did with a conversation's; `live` says whether a run is still answering.
fn open_suggestions(
    chats: &[ChatDigest],
    decided: impl Fn(&str) -> Result<Vec<ProposalRow>, String>,
    live: impl Fn(&str) -> bool,
) -> Result<Vec<OpenSuggestions>, String> {
    let mut out = Vec::new();
    for chat in chats.iter().filter(|c| !c.suggesting.is_empty()) {
        let done: HashSet<SuggestionKey> = decided(&chat.conversation_id)?
            .into_iter()
            .map(|row| (row.run_id, row.step_id, row.idx))
            .collect();
        let mut count = 0;
        let mut newest = None;
        for answer in chat.suggesting.iter().filter(|a| !live(&a.run_id)) {
            let open = answer.items.iter().filter(|i| !done.contains(*i)).count();
            if open > 0 {
                count += open;
                newest = Some(&answer.message_id);
            }
        }
        if let Some(message_id) = newest {
            out.push(OpenSuggestions {
                conversation_id: chat.conversation_id.clone(),
                message_id: message_id.clone(),
                count,
            });
        }
    }
    Ok(out)
}

/// The answers of `chats` that can be continued, in their order; one still running is not
/// stopped.
fn stopped_answers(chats: &[ChatDigest], live: impl Fn(&str) -> bool) -> Vec<StoppedAnswer> {
    chats
        .iter()
        .filter_map(|chat| {
            let (message_id, run_id) = chat.stopped.as_ref()?;
            (!live(run_id)).then(|| StoppedAnswer {
                conversation_id: chat.conversation_id.clone(),
                message_id: message_id.clone(),
                title: chat.title.clone(),
            })
        })
        .collect()
}

// ── The command ──────────────────────────────────────────────────

/// Runs `read` off the main thread; a source that cannot be read is logged and left out.
async fn source<T, F>(name: &'static str, read: F) -> T
where
    T: Default + Send + 'static,
    F: FnOnce() -> Result<T, String> + Send + 'static,
{
    let result = match tokio::task::spawn_blocking(read).await {
        Ok(result) => result,
        Err(e) => Err(e.to_string()),
    };
    result.unwrap_or_else(|e| {
        tracing::warn!(source = name, error = %e, "Today: this could not be read and is left out");
        T::default()
    })
}

/// The start screen's "Today" rows, most urgent first; empty when nothing needs the user.
#[tauri::command]
pub async fn today_brief(app: AppHandle) -> Result<Vec<TodayRow>, String> {
    let dir = crate::profile::app_data_dir(&app)
        .map_err(|e| format!("Failed to get app data directory: {e}"))?;
    let now = Utc::now();

    let calendar_dir = dir.clone();
    let calendar = source("tasks and reminders", move || {
        let data = CalendarStore::in_dir(&calendar_dir)
            .load()
            .map_err(|e| e.to_string())?;
        let today = now.with_timezone(&Local).date_naive();
        Ok((tasks_due(&data, today), reminders_today(&data, now, &Local)))
    });

    let chats_app = app.clone();
    let chats = async move {
        let read_dir = dir.clone();
        let since = now - TimeDelta::days(CHAT_DAYS);
        let chats = source("conversations", move || recent_chats(&read_dir, since)).await;
        let live = move |run_id: &str| {
            chats_app
                .try_state::<AgentSessions>()
                .is_some_and(|sessions| sessions.is_answering(run_id))
        };
        let stopped = stopped_answers(&chats, &live);
        let suggestions = source("suggestions", move || {
            // Without the app database a suggestion cannot be saved or set aside.
            let Some(db) = crate::task_db::database_of(&dir) else {
                return Ok(Vec::new());
            };
            open_suggestions(&chats, |id| db.proposals(id), &live)
        })
        .await;
        (suggestions, stopped)
    };

    let automations = async {
        let Some(automations) = crate::engine_commands::automations(&app).await else {
            return Vec::new();
        };
        source("automations", move || {
            Ok(automations
                .list()?
                .into_iter()
                .filter_map(|view| {
                    let failed = view.last.as_ref().and_then(failed_at);
                    let trouble = trouble_of(view.enabled, view.hold_reason, failed, now)?;
                    Some(Troubled {
                        id: view.id,
                        name: view.name,
                        trouble,
                    })
                })
                .collect())
        })
        .await
    };

    let files = async {
        let Some(whats_new) = crate::engine_commands::whats_new(&app).await else {
            return Vec::new();
        };
        source("What's new", move || Ok(unseen_files(&whats_new.items()?))).await
    };

    let ((tasks, reminders), (suggestions, stopped), automations, files) =
        tokio::join!(calendar, chats, automations, files);
    Ok(rows_of(TodayInputs {
        tasks,
        reminders,
        automations,
        suggestions,
        stopped,
        files,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::calendar_store::{NewTask, Owner, OwnerKind, TaskPatch};
    use crate::conversation_commands::{ConversationMessage, TurnWrite};
    use crate::task_db::TaskDb;
    use serde_json::json;

    fn at(text: &str) -> DateTime<Utc> {
        instant(text).unwrap()
    }

    fn reminder(id: &str) -> NextReminder {
        NextReminder {
            task_id: id.to_string(),
            title: format!("Task {id}"),
            at: at("2026-12-25T15:00:00Z"),
        }
    }

    fn troubled(id: &str) -> Troubled {
        Troubled {
            id: id.to_string(),
            name: format!("Automation {id}"),
            trouble: Trouble::OnHold,
        }
    }

    fn suggested(id: &str, count: usize) -> OpenSuggestions {
        OpenSuggestions {
            conversation_id: id.to_string(),
            message_id: format!("{id}-a"),
            count,
        }
    }

    fn stopped(id: &str) -> StoppedAnswer {
        StoppedAnswer {
            conversation_id: id.to_string(),
            message_id: format!("{id}-a"),
            title: format!("Chat {id}"),
        }
    }

    /// A row in short: its kind, and which one of its kind it opens.
    fn short(row: &TodayRow) -> String {
        match row {
            TodayRow::Tasks { due, overdue } => format!("tasks {due}+{overdue}"),
            TodayRow::Reminders { count, task_id, .. } => format!("reminders {count} {task_id}"),
            TodayRow::Automations {
                count,
                automation_id,
                ..
            } => format!("automations {count} {automation_id}"),
            TodayRow::Suggestions {
                count,
                conversation_id,
                ..
            } => format!("suggestions {count} {conversation_id}"),
            TodayRow::Stopped {
                conversation_id, ..
            } => format!("stopped {conversation_id}"),
            TodayRow::Files { count, folder } => {
                format!("files {count} {}", folder.as_deref().unwrap_or("-"))
            }
        }
    }

    #[test]
    fn rows_are_the_most_urgent_first_and_at_most_five() {
        let files = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        let cases: Vec<(&str, TodayInputs, Vec<&str>)> = vec![
            ("nothing", TodayInputs::default(), vec![]),
            (
                "the approved sketch",
                TodayInputs {
                    tasks: TasksDue { due: 2, overdue: 1 },
                    suggestions: vec![suggested("c1", 3)],
                    stopped: vec![stopped("c2")],
                    files: files(&["Papers", "Papers", "Papers", "Papers"]),
                    ..TodayInputs::default()
                },
                vec![
                    "tasks 2+1",
                    "suggestions 3 c1",
                    "stopped c2",
                    "files 4 Papers",
                ],
            ),
            (
                "only overdue tasks still make a row",
                TodayInputs {
                    tasks: TasksDue { due: 0, overdue: 3 },
                    ..TodayInputs::default()
                },
                vec!["tasks 0+3"],
            ),
            (
                "counts add up, the first of each is opened",
                TodayInputs {
                    reminders: vec![reminder("t1"), reminder("t2")],
                    automations: vec![troubled("p1"), troubled("p2")],
                    suggestions: vec![suggested("c1", 1), suggested("c2", 4)],
                    files: files(&["Papers", "Notes"]),
                    ..TodayInputs::default()
                },
                vec![
                    "reminders 2 t1",
                    "automations 2 p1",
                    "suggestions 5 c1",
                    "files 2 -",
                ],
            ),
            (
                "at most two stopped answers",
                TodayInputs {
                    stopped: vec![stopped("c1"), stopped("c2"), stopped("c3")],
                    ..TodayInputs::default()
                },
                vec!["stopped c1", "stopped c2"],
            ),
            (
                "the second stopped answer gives way before the files do",
                TodayInputs {
                    tasks: TasksDue { due: 1, overdue: 0 },
                    reminders: vec![reminder("t1")],
                    suggestions: vec![suggested("c1", 1)],
                    stopped: vec![stopped("c2"), stopped("c3")],
                    files: files(&["Papers"]),
                    ..TodayInputs::default()
                },
                vec![
                    "tasks 1+0",
                    "reminders 1 t1",
                    "suggestions 1 c1",
                    "stopped c2",
                    "files 1 Papers",
                ],
            ),
            (
                "everything at once: the files, the least urgent, are left out",
                TodayInputs {
                    tasks: TasksDue { due: 1, overdue: 1 },
                    reminders: vec![reminder("t1")],
                    automations: vec![troubled("p1")],
                    suggestions: vec![suggested("c1", 1)],
                    stopped: vec![stopped("c2"), stopped("c3")],
                    files: files(&["Papers"]),
                },
                vec![
                    "tasks 1+1",
                    "reminders 1 t1",
                    "automations 1 p1",
                    "suggestions 1 c1",
                    "stopped c2",
                ],
            ),
            (
                "a file whose folder is not known names none",
                TodayInputs {
                    files: files(&["", ""]),
                    ..TodayInputs::default()
                },
                vec!["files 2 -"],
            ),
        ];
        for (name, inputs, want) in cases {
            let rows = rows_of(inputs);
            assert_eq!(rows.iter().map(short).collect::<Vec<_>>(), want, "{name}");
        }
    }

    #[test]
    fn a_row_reaches_the_window_in_its_words() {
        let row = TodayRow::Automations {
            count: 1,
            automation_id: "p1".to_string(),
            name: "Digest".to_string(),
            trouble: Trouble::OnHold,
        };
        assert_eq!(
            serde_json::to_value(&row).unwrap(),
            json!({"kind": "automations", "count": 1, "automationId": "p1", "name": "Digest",
                   "trouble": "on_hold"})
        );
        let row = TodayRow::Reminders {
            count: 2,
            task_id: "t1".to_string(),
            title: "Call".to_string(),
            at: at("2026-12-25T15:00:00Z"),
        };
        assert_eq!(
            serde_json::to_value(&row).unwrap(),
            json!({"kind": "reminders", "count": 2, "taskId": "t1", "title": "Call",
                   "at": "2026-12-25T15:00:00Z"})
        );
    }

    #[test]
    fn only_the_users_open_tasks_due_by_today_count() {
        let dir = tempfile::tempdir().unwrap();
        let store = CalendarStore::in_dir(dir.path());
        let make = |id: &str, due: Option<&str>, patch: TaskPatch| {
            store
                .update(|d| {
                    d.insert_task_if_absent(
                        id,
                        NewTask {
                            title: format!("Task {id}"),
                            due_date: due.map(str::to_string),
                            ..NewTask::default()
                        },
                        &[],
                    )?;
                    if patch.is_empty() {
                        return Ok(());
                    }
                    d.patch_task(id, &patch).map(|_| ())
                })
                .unwrap();
        };
        let status = |s: &str| TaskPatch {
            status: Some(s.to_string()),
            ..TaskPatch::default()
        };
        make("today", Some("2026-12-25"), TaskPatch::default());
        make(
            "today-timed",
            Some("2026-12-25T08:00"),
            status("in_progress"),
        );
        make("late", Some("2026-12-24"), TaskPatch::default());
        make("tomorrow", Some("2026-12-26"), TaskPatch::default());
        make("undated", None, TaskPatch::default());
        make("done", Some("2026-12-24"), status("completed"));
        make("canceled", Some("2026-12-25"), status("canceled"));
        make(
            "asha",
            Some("2026-12-24"),
            TaskPatch {
                owner: Some(Owner {
                    kind: OwnerKind::Person,
                    reference: Some("Asha".to_string()),
                }),
                ..TaskPatch::default()
            },
        );
        let today = NaiveDate::from_ymd_opt(2026, 12, 25).unwrap();
        assert_eq!(
            tasks_due(&store.load().unwrap(), today),
            TasksDue { due: 2, overdue: 1 }
        );
    }

    #[test]
    fn a_due_instant_counts_on_its_day_here_whatever_offset_it_was_stored_with() {
        use chrono::{FixedOffset, Offset};
        let today = NaiveDate::from_ymd_opt(2026, 12, 25).unwrap();
        let noon = Local
            .from_local_datetime(&today.and_hms_opt(12, 0, 0).unwrap())
            .earliest()
            .unwrap();
        // Thirteen hours from this computer's offset, towards UTC, noon is on another day.
        let here = noon.offset().fix().local_minus_utc();
        let away = if here > 0 { -13 } else { 13 };
        let there = noon.with_timezone(&FixedOffset::east_opt(here + away * 3600).unwrap());
        assert_ne!(there.date_naive(), today);
        let task = serde_json::from_value::<crate::calendar_store::TodoItem>(json!({
            "id": "noon", "title": "noon", "dueDate": there.to_rfc3339(),
            "createdAt": "2026-12-20T00:00:00Z", "updatedAt": "2026-12-20T00:00:00Z",
        }))
        .unwrap();
        assert!(task.due_date.is_some());
        let data = CalendarData {
            tasks: vec![task],
            events: Vec::new(),
        };
        assert_eq!(tasks_due(&data, today), TasksDue { due: 1, overdue: 0 });
    }

    #[test]
    fn a_reminder_counts_until_it_rings_on_its_local_day() {
        let task = |id: &str, reminder: &str| {
            serde_json::from_value::<crate::calendar_store::TodoItem>(json!({
                "id": id, "title": id, "reminder": reminder,
                "createdAt": "2026-12-20T00:00:00Z", "updatedAt": "2026-12-20T00:00:00Z",
            }))
            .unwrap()
        };
        let mut rang = task("rang", "2026-12-25T21:00");
        rang.reminder_fired_at = Some("2026-12-25T12:00:00Z".to_string());
        let data = CalendarData {
            tasks: vec![
                task("evening", "2026-12-25T20:00"),
                task("noon", "2026-12-25T12:00"),
                task("next", "2026-12-25T18:00"),
                task("tomorrow", "2026-12-26T00:30"),
                rang,
            ],
            events: Vec::new(),
        };
        // 17:30 in Kolkata: the day there, not the one in UTC, is what counts.
        let ids: Vec<String> =
            reminders_today(&data, at("2026-12-25T12:00:00Z"), &chrono_tz::Asia::Kolkata)
                .into_iter()
                .map(|r| r.task_id)
                .collect();
        assert_eq!(ids, vec!["next", "evening"]);
    }

    #[test]
    fn an_automation_needs_a_look_on_hold_or_after_a_recent_failure() {
        let now = at("2026-12-25T12:00:00Z");
        let recent = Some(at("2026-12-24T12:00:00Z"));
        let old = Some(at("2026-12-10T12:00:00Z"));
        let cases = [
            ("running well", true, None, None, None),
            ("failed lately", true, None, recent, Some(Trouble::Failed)),
            ("failed long ago", true, None, old, None),
            (
                "on hold after failing, however long ago",
                true,
                Some(HoldReason::Failing),
                old,
                Some(Trouble::OnHold),
            ),
            (
                "its model is gone",
                true,
                Some(HoldReason::ModelUnavailable),
                None,
                Some(Trouble::OnHold),
            ),
            (
                "the user's own hold",
                true,
                Some(HoldReason::User),
                recent,
                None,
            ),
            ("turned off", false, Some(HoldReason::Failing), recent, None),
        ];
        for (name, enabled, hold, failed, want) in cases {
            assert_eq!(trouble_of(enabled, hold, failed, now), want, "{name}");
        }
    }

    #[test]
    fn only_unseen_files_count_not_papers() {
        let item = |kind: FeedKind, seen: bool| FeedItem {
            id: "f".to_string(),
            kind,
            source_ref: "r".to_string(),
            job_id: "j".to_string(),
            title: "a.pdf".to_string(),
            detail: None,
            found_at: "2026-12-25T10:00:00Z".to_string(),
            posted_run_id: None,
            seen_at: seen.then(|| "2026-12-25T11:00:00Z".to_string()),
            dismissed_at: None,
            link: Value::Null,
            data: json!({"folder": "Papers"}),
        };
        assert_eq!(
            unseen_files(&[
                item(FeedKind::File, false),
                item(FeedKind::File, true),
                item(FeedKind::Paper, false),
            ]),
            vec!["Papers"]
        );
    }

    fn message(id: &str, role: &str, transcript: Option<Value>) -> ConversationMessage {
        ConversationMessage {
            id: id.to_string(),
            role: role.to_string(),
            content: format!("What {id} says"),
            timestamp: "2026-12-25T10:00:00Z".to_string(),
            artifacts: None,
            search_results: None,
            metadata: None,
            run: None,
            transcript,
        }
    }

    fn transcript(run: &str, status: &str, steps: Value) -> Value {
        json!({"runId": run, "status": status, "startedAtMs": 1, "blocks": [], "steps": steps})
    }

    /// A `propose_items` step with a task, a decision, an unknown kind and an empty text.
    fn suggesting(run: &str) -> Value {
        json!({"s1": {"id": "s1", "tool": "propose_items", "status": "done", "detail": {
            "kind": DETAIL_KIND, "runId": run, "items": [
                {"idx": 0, "kind": "task", "text": "Re-run baselines"},
                {"idx": 1, "kind": "decision", "text": "Use SIFT1M"},
                {"idx": 2, "kind": "poem", "text": "Roses"},
                {"idx": 3, "kind": "fact", "text": "  "},
            ]}},
            // Another tool's detail, in a shape of its own.
            "s2": {"id": "s2", "tool": "search_documents", "status": "done", "detail": "4 hits"}})
    }

    fn write(dir: &Path, id: &str, messages: Vec<ConversationMessage>) {
        ConversationStore::in_dir(dir)
            .write_turns(
                id,
                messages.into_iter().map(TurnWrite::Whole).collect(),
                &[],
                true,
            )
            .unwrap();
    }

    fn ago() -> DateTime<Utc> {
        Utc::now() - TimeDelta::days(CHAT_DAYS)
    }

    #[test]
    fn open_suggestions_are_counted_and_the_newest_answer_opened() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "c1",
            vec![
                message("q1", "user", None),
                message(
                    "a1",
                    "assistant",
                    Some(transcript("r1", "completed", suggesting("r1"))),
                ),
                message("q2", "user", None),
                message(
                    "a2",
                    "assistant",
                    Some(transcript("r2", "completed", suggesting("r2"))),
                ),
            ],
        );
        let db = TaskDb::open(&dir.path().join("shodh.db"), None).unwrap();
        let chats = recent_chats(dir.path(), ago()).unwrap();
        let open = |live: &dyn Fn(&str) -> bool| {
            open_suggestions(&chats, |id| db.proposals(id), live).unwrap()
        };
        assert_eq!(
            open(&|_| false),
            vec![OpenSuggestions {
                conversation_id: "c1".to_string(),
                message_id: "a2".to_string(),
                count: 4,
            }]
        );
        // An answer still being written has nothing to save yet.
        assert_eq!(open(&|run| run == "r2")[0].message_id, "a1");
        // Decided on: one saved, one set aside, and the older answer is what is left.
        for (idx, state) in [(0, "saved"), (1, "dismissed")] {
            db.decide_proposal(&ProposalRow {
                run_id: "r2".to_string(),
                step_id: "s1".to_string(),
                idx,
                conversation_id: "c1".to_string(),
                message_id: "a2".to_string(),
                kind: "task".to_string(),
                state: state.to_string(),
                saved_ref: None,
                decided_at: "2026-12-25T10:00:00Z".to_string(),
            })
            .unwrap();
        }
        let left = open(&|_| false);
        assert_eq!((left[0].count, left[0].message_id.as_str()), (2, "a1"));
    }

    #[test]
    fn a_stopped_answer_is_offered_only_where_ask_can_continue_it() {
        let none = || json!({});
        let mut by_close = transcript("r", "aborted", none());
        by_close["stoppedByClose"] = json!(true);
        let mut checking = transcript("r", "running", none());
        checking["savedWhileChecking"] = json!(true);
        let mut broken = transcript("r", "running", none());
        broken["blocks"] = Value::Null;
        let cases = [
            (
                "closed while it ran",
                transcript("r", "running", none()),
                true,
            ),
            ("restored as stopped", by_close, true),
            (
                "stopped by the user",
                transcript("r", "aborted", none()),
                false,
            ),
            ("finished", transcript("r", "completed", none()), false),
            ("failed", transcript("r", "error", none()), false),
            ("only its check was lost", checking, false),
            ("cannot be restored", broken, false),
        ];
        for (name, stored, want) in cases {
            let dir = tempfile::tempdir().unwrap();
            write(
                dir.path(),
                "c1",
                vec![
                    message("q1", "user", None),
                    message("a1", "assistant", Some(stored)),
                ],
            );
            let chats = recent_chats(dir.path(), ago()).unwrap();
            let found = stopped_answers(&chats, |_| false);
            assert_eq!(!found.is_empty(), want, "{name}");
            if want {
                assert_eq!(found[0].message_id, "a1", "{name}");
                assert_eq!(found[0].title, "What q1 says", "{name}");
                // The same answer while it runs now is not stopped.
                assert!(
                    stopped_answers(&chats, |run| run == "r").is_empty(),
                    "{name}"
                );
            }
        }
        // Asked on since: only the latest answer can be continued.
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "c1",
            vec![
                message("q1", "user", None),
                message("a1", "assistant", Some(transcript("r", "running", none()))),
                message("q2", "user", None),
            ],
        );
        assert!(recent_chats(dir.path(), ago()).unwrap().is_empty());
    }

    #[test]
    fn a_connectors_chat_and_an_automations_run_offer_no_continue() {
        let now = Utc::now().to_rfc3339();
        let old = (ago() - TimeDelta::days(1)).to_rfc3339();
        let chat = |id: &str, extra: Value| {
            let mut chat = json!({
                "id": id, "title": "Chat", "updatedAt": now,
                "messages": [
                    {"id": "q1", "role": "user"},
                    {"id": "a1", "role": "assistant",
                     "transcript": transcript("r", "running", suggesting("r"))},
                ],
            });
            for (key, value) in extra.as_object().unwrap() {
                chat[key] = value.clone();
            }
            chat
        };
        let dir = tempfile::tempdir().unwrap();
        let file = json!({"conversations": [
            chat("own", json!({})),
            chat("run", json!({"automation": {"id": "p1", "name": "Digest"}})),
            chat("slack", json!({"source": {"connector": "slack"}})),
            // Not recent: its messages are not even parsed, or these would fail the read.
            chat("old", json!({"updatedAt": old, "messages": "not messages"})),
        ]});
        std::fs::write(
            dir.path()
                .join(crate::conversation_commands::CONVERSATIONS_FILE),
            file.to_string(),
        )
        .unwrap();
        let chats = recent_chats(dir.path(), ago()).unwrap();
        let mut found: Vec<(&str, bool, usize)> = chats
            .iter()
            .map(|c| {
                (
                    c.conversation_id.as_str(),
                    c.stopped.is_some(),
                    c.suggesting.len(),
                )
            })
            .collect();
        found.sort_unstable();
        assert_eq!(found, vec![("own", true, 1), ("run", false, 1)]);
    }

    #[test]
    fn the_conversations_are_read_again_only_when_they_changed_and_only_recent_ones_count() {
        let dir = tempfile::tempdir().unwrap();
        // Never saved: nothing, and no error.
        assert!(recent_chats(dir.path(), ago()).unwrap().is_empty());
        let stopped_chat = |id: &str| {
            vec![
                message(&format!("{id}-q"), "user", None),
                message(
                    &format!("{id}-a"),
                    "assistant",
                    Some(transcript(id, "running", json!({}))),
                ),
            ]
        };
        write(dir.path(), "c1", stopped_chat("c1"));
        assert_eq!(recent_chats(dir.path(), ago()).unwrap().len(), 1);
        write(dir.path(), "c2", stopped_chat("c2"));
        let ids: Vec<String> = recent_chats(dir.path(), ago())
            .unwrap()
            .into_iter()
            .map(|c| c.conversation_id)
            .collect();
        assert_eq!(ids.len(), 2, "the change was seen");
        // Older than asked for: left out.
        let later = Utc::now() + TimeDelta::days(1);
        assert!(recent_chats(dir.path(), later).unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_source_that_fails_is_left_out() {
        let failed: Vec<String> = source("test", || Err("the file is locked".to_string())).await;
        assert!(failed.is_empty());
        let read: Vec<String> = source("test", || Ok(vec!["kept".to_string()])).await;
        assert_eq!(read, vec!["kept"]);
        // Nor does one that panics take the brief with it.
        let crashed: TasksDue = source("test", || panic!("a source crashed")).await;
        assert_eq!(crashed, TasksDue::default());
    }
}
