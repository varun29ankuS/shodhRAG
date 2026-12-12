//! Saving Shodh's suggestions under an answer (proactive PR 8a). The assistant's
//! `propose_items` shows them as cards and writes nothing; these commands are the user's
//! Save and Dismiss, and nothing else saves a suggestion (the assistant is refused them,
//! `agent-coverage.json`).
//!
//! - **What is saved is what the run recorded.** A suggestion is read from the saved
//!   conversation (its answer's transcript, the `propose_items` step's detail), never
//!   from the window, so where it came from (the conversation, the run, the step, the
//!   passages it cited) is the run's. The user's edits of a task (title, project, due
//!   date) are the user's own words, applied on top.
//! - **A task** gets an id derived from its run, step and place, and is inserted only if
//!   absent: a second window or a retry never makes two. It is the user's change, with
//!   the reason "saved from Shodh's suggestion", and keeps where it came from in its
//!   `provenance`.
//! - **A decision or a fact** is a memory the user approved in the conversation
//!   (`Origin::approved_in_conversation`, formulated by the model): a decision is a
//!   `Decision` made, a fact a note.
//! - **What was done** is kept in `chat_proposal` (migration 25). A saved suggestion stays
//!   saved; a dismissed one can be brought back.

use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use shodh_ontology::{ExtractorKind, RawValue};
use shodh_rag::statements::{PutOutcome, Scope};
use shodh_rag::user_memory::{Actor as MemoryActor, MemoryContent, MemoryService, Origin};
use tauri::{AppHandle, Emitter, Manager, State};

use crate::agent_tools::proposals::{DETAIL_KIND, KINDS};
use crate::agent_tools::CalendarChange;
use crate::calendar_store::{parse_moment, CalendarStore, NewTask, TodoItem};
use crate::conversation_commands::ConversationStore;
use crate::memory_commands::{MemoryState, APP_VERSION};
use crate::memory_learn::LearnState;
use crate::task_db::{Actor, ProposalRow, TaskDb};
use crate::workspace_commands::WorkspaceState;
use shodh_rag::user_memory::learn::SuggestionOutcome;

/// Emitted with `{ conversationId }` when a suggestion was saved, dismissed or brought
/// back, so every window's cards follow.
pub const PROPOSALS_CHANGED_EVENT: &str = "proposals-changed";
/// Why a suggestion cannot be saved yet: its answer is still being written, so the
/// conversation does not hold its step.
pub const NOT_READY: &str = "Ready when the answer ends.";
/// Why nothing can be saved without the app database.
pub const NO_DATABASE: &str =
    "Suggestions need the app database (shodh.db), which could not be opened.";
/// The reason a saved task's History gives.
pub const SAVED_REASON: &str = "saved from Shodh's suggestion";
/// The `source` of a task saved from a suggestion.
pub const SUGGESTION_SOURCE: &str = "suggestion";
/// Longest task title, as the calendar takes it.
const MAX_TITLE_CHARS: usize = 200;

/// One suggestion, as the run recorded it.
#[derive(Debug, Clone, PartialEq)]
pub struct SavedItem {
    pub conversation_id: String,
    pub message_id: String,
    pub run_id: String,
    pub step_id: String,
    pub idx: u32,
    /// `task`, `decision` or `fact`.
    pub kind: String,
    pub text: String,
    /// A task's fields (`workspaceId`, `project`, `due`, `priority`); null otherwise.
    pub task: Value,
    /// The passages it cited: `n`, `file`, `path`, `page`, `web`.
    pub citations: Vec<Value>,
    /// The chat's workspace, which a memory is kept in.
    pub chat_workspace: Option<String>,
}

/// The user's changes to a task suggestion before saving it: all three are given (the
/// card's edit row), an empty project or due date meaning none.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProposalEdits {
    pub title: String,
    #[serde(default)]
    pub project: String,
    #[serde(default)]
    pub due: String,
}

/// What the cards show of a suggestion the user acted on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProposalView {
    pub run_id: String,
    pub step_id: String,
    pub idx: u32,
    pub kind: String,
    /// `saved` or `dismissed`.
    pub state: String,
    pub saved_ref: Option<String>,
    /// A saved task's id as people name it (`THE-14`), while it exists.
    pub task_key: Option<String>,
    /// The saved task was deleted since.
    pub gone: bool,
}

/// `row` as the cards show it: a saved task with its key while it exists, and "gone" for a
/// saved task deleted since or a saved memory forgotten or undone since (its id is in
/// `forgotten`).
fn view(row: ProposalRow, tasks: &[TodoItem], forgotten: &HashSet<String>) -> ProposalView {
    let task = (row.kind == "task")
        .then(|| {
            row.saved_ref
                .as_deref()
                .and_then(|id| tasks.iter().find(|t| t.id == id))
        })
        .flatten();
    let gone = row.state == "saved"
        && if row.kind == "task" {
            task.is_none()
        } else {
            row.saved_ref
                .as_deref()
                .is_some_and(|id| forgotten.contains(id))
        };
    ProposalView {
        task_key: task.and_then(|t| t.key.clone()),
        gone,
        run_id: row.run_id,
        step_id: row.step_id,
        idx: row.idx,
        kind: row.kind,
        state: row.state,
        saved_ref: row.saved_ref,
    }
}

/// The id of the task a suggestion is saved as: the same for the same suggestion,
/// whoever saves it and however often.
pub fn proposal_task_id(run_id: &str, step_id: &str, idx: u32) -> String {
    let digest = Sha256::digest(format!("{run_id}/{step_id}/{idx}").as_bytes());
    let hex: String = digest.iter().take(8).map(|b| format!("{b:02x}")).collect();
    format!("prop-{hex}")
}

/// Suggestion `idx` of step `step_id` of answer `message_id`, as the conversation keeps
/// it. Refused until the answer's step is saved, and for anything that is not a
/// suggestion.
pub fn find_item(
    store: &ConversationStore,
    conversation_id: &str,
    message_id: &str,
    step_id: &str,
    idx: u32,
) -> Result<SavedItem, String> {
    let conversation = store
        .get(conversation_id)?
        .ok_or_else(|| "This conversation is no longer saved.".to_string())?;
    let message = conversation
        .messages
        .iter()
        .find(|m| m.id == message_id && m.role == "assistant")
        .ok_or_else(|| NOT_READY.to_string())?;
    let step = message
        .transcript
        .as_ref()
        .and_then(|t| t.get("steps"))
        .and_then(|steps| steps.get(step_id))
        .ok_or_else(|| NOT_READY.to_string())?;
    if step.get("tool").and_then(Value::as_str) != Some("propose_items") {
        return Err("That step made no suggestions.".to_string());
    }
    if step.get("status").and_then(Value::as_str) != Some("done") {
        return Err(NOT_READY.to_string());
    }
    let detail = step
        .get("detail")
        .filter(|d| d.get("kind").and_then(Value::as_str) == Some(DETAIL_KIND))
        .ok_or_else(|| "That step made no suggestions.".to_string())?;
    let run_id = detail
        .get("runId")
        .and_then(Value::as_str)
        .filter(|r| !r.is_empty())
        .ok_or_else(|| "The suggestion does not say which answer made it.".to_string())?;
    let item = detail
        .get("items")
        .and_then(Value::as_array)
        .and_then(|items| items.get(usize::try_from(idx).ok()?))
        .ok_or_else(|| "No such suggestion.".to_string())?;
    let kind = item
        .get("kind")
        .and_then(Value::as_str)
        .filter(|k| KINDS.contains(k))
        .ok_or_else(|| "No such suggestion.".to_string())?;
    let text = item
        .get("text")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .ok_or_else(|| "The suggestion has no words.".to_string())?;
    Ok(SavedItem {
        conversation_id: conversation_id.to_string(),
        message_id: message_id.to_string(),
        run_id: run_id.to_string(),
        step_id: step_id.to_string(),
        idx,
        kind: kind.to_string(),
        text: text.to_string(),
        task: item.get("task").cloned().unwrap_or(Value::Null),
        citations: item
            .get("citations")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default(),
        chat_workspace: detail
            .get("workspaceId")
            .and_then(Value::as_str)
            .map(str::to_string),
    })
}

fn task_text(item: &SavedItem, key: &str) -> Option<String> {
    item.task
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_string)
}

/// Where a task saved from `item` came from.
pub fn task_provenance(item: &SavedItem) -> Value {
    json!({
        "kind": "chat",
        "conversationId": item.conversation_id,
        "messageId": item.message_id,
        "runId": item.run_id,
        "stepId": item.step_id,
        "idx": item.idx,
        "passages": item.citations,
    })
}

/// Saves task suggestion `item` (with the user's `edits`) in `store`, once: a second save
/// returns the task the first made. Its project must still be one of its workspace's.
pub fn save_task(
    store: &CalendarStore,
    item: &SavedItem,
    edits: Option<&ProposalEdits>,
) -> Result<TodoItem, String> {
    let (title, project, due) = match edits {
        Some(edits) => (
            edits.title.trim().to_string(),
            Some(edits.project.trim().to_string()).filter(|p| !p.is_empty()),
            Some(edits.due.trim().to_string()).filter(|d| !d.is_empty()),
        ),
        None => (
            item.text.clone(),
            task_text(item, "project"),
            task_text(item, "due"),
        ),
    };
    let chars = title.chars().count();
    if chars == 0 || chars > MAX_TITLE_CHARS {
        return Err(format!(
            "A task's title is 1 to {MAX_TITLE_CHARS} characters."
        ));
    }
    if let Some(due) = &due {
        if parse_moment(due).is_none() {
            return Err(format!("“{due}” is not a date (YYYY-MM-DD)."));
        }
    }
    let workspace_id = task_text(item, "workspaceId");
    if let Some(name) = &project {
        let Some(workspace) = workspace_id.as_deref() else {
            return Err("A project belongs to a workspace, and this task has none.".to_string());
        };
        if let Some(db) = store.task_db() {
            let known = db
                .projects(Some(workspace))?
                .into_iter()
                .any(|p| &p.name == name && p.archived_at.is_none());
            if !known {
                return Err(format!(
                    "“{name}” isn’t a project of this workspace now. Pick another."
                ));
            }
        }
    }
    let id = proposal_task_id(&item.run_id, &item.step_id, item.idx);
    let new = NewTask {
        title,
        due_date: due,
        priority: task_text(item, "priority"),
        project,
        workspace_id,
        source: Some(SUGGESTION_SOURCE.to_string()),
        source_ref: Some(format!("conversation:{}", item.conversation_id)),
        ..NewTask::default()
    };
    let provenance = task_provenance(item);
    store
        .update_as(&Actor::user().because(SAVED_REASON), |d| {
            let (task, made) = d.insert_task_if_absent(&id, new, &[])?;
            if made {
                d.set_task_provenance(&id, provenance)
            } else {
                Ok(task)
            }
        })
        .map_err(|e| e.to_string())?;
    // Read back as stored: the task database gave it its key.
    let data = store.load().map_err(|e| e.to_string())?;
    data.task(&id).cloned().map_err(|e| e.to_string())
}

/// The memory a decision or fact suggestion is saved as: a decision made, or a note.
pub fn memory_content(item: &SavedItem) -> MemoryContent {
    if item.kind == "decision" {
        let mut properties = BTreeMap::new();
        properties.insert(
            "decisionText".to_string(),
            RawValue::Text(item.text.clone()),
        );
        properties.insert(
            "decisionStatus".to_string(),
            RawValue::Text("made".to_string()),
        );
        MemoryContent::Fact {
            class: "Decision".to_string(),
            subject: None,
            properties,
            valid_from: None,
        }
    } else {
        MemoryContent::Note {
            text: item.text.clone(),
        }
    }
}

/// Where a memory saved from `item` came from: the user approved the model's words in
/// this conversation's turn, at the suggestion's step.
pub fn memory_origin(item: &SavedItem) -> Origin {
    let mut origin = Origin::approved_in_conversation(
        &item.conversation_id,
        &item.run_id,
        &item.step_id,
        APP_VERSION,
    );
    origin.extractor = ExtractorKind::Llm;
    origin
}

/// Saves decision or fact suggestion `item` as a memory, in the chat's workspace (or for
/// every chat). Returns the memory's id. A memory it would contradict is not changed:
/// that is an error the card shows.
pub async fn save_memory(service: &MemoryService, item: &SavedItem) -> Result<String, String> {
    let outcome = service
        .remember(
            memory_content(item),
            Scope::for_workspace(item.chat_workspace.as_deref()),
            &memory_origin(item),
            &MemoryActor::ui(),
        )
        .await
        .map_err(|e| e.to_string())?;
    match outcome.outcome {
        PutOutcome::Added { id } | PutOutcome::Updated { id, .. } => Ok(id),
        PutOutcome::Historical { id, .. } => Ok(id),
        PutOutcome::Unchanged { existing } => Ok(existing),
        PutOutcome::Conflict { .. } => Err(
            "It conflicts with a memory you have. Change that one in Settings → Memory."
                .to_string(),
        ),
    }
}

fn now() -> String {
    Utc::now().to_rfc3339()
}

fn data_dir(app: &AppHandle) -> Result<std::path::PathBuf, String> {
    crate::profile::app_data_dir(app).map_err(|e| format!("Failed to get app data directory: {e}"))
}

fn database(dir: &Path) -> Result<std::sync::Arc<TaskDb>, String> {
    crate::task_db::database_of(dir).ok_or_else(|| NO_DATABASE.to_string())
}

fn changed(app: &AppHandle, conversation_id: &str) {
    if let Err(e) = app.emit(
        PROPOSALS_CHANGED_EVENT,
        json!({ "conversationId": conversation_id }),
    ) {
        tracing::warn!(error = %e, "emitting proposals-changed failed");
    }
}

fn tasks_of(dir: &Path) -> Vec<TodoItem> {
    CalendarStore::in_dir(dir)
        .load()
        .map(|d| d.tasks)
        .unwrap_or_default()
}

/// One save at a time: two windows saving the same suggestion make one task or memory.
static SAVING: std::sync::LazyLock<tokio::sync::Mutex<()>> =
    std::sync::LazyLock::new(|| tokio::sync::Mutex::new(()));

/// What the user did with the suggestions of a conversation: saved (with the task's key
/// while it exists) or dismissed. A suggestion not listed is open.
#[tauri::command]
pub async fn proposal_states(
    app: AppHandle,
    memory: State<'_, MemoryState>,
    conversation_id: String,
) -> Result<Vec<ProposalView>, String> {
    let dir = data_dir(&app)?;
    let Some(db) = crate::task_db::database_of(&dir) else {
        return Ok(Vec::new());
    };
    let rows = {
        let db = db.clone();
        tokio::task::spawn_blocking(move || db.proposals(&conversation_id))
            .await
            .map_err(|e| e.to_string())??
    };
    let forgotten = forgotten_memories(&memory, &rows).await?;
    tokio::task::spawn_blocking(move || -> Result<Vec<ProposalView>, String> {
        let tasks = tasks_of(&dir);
        Ok(rows
            .into_iter()
            .map(|row| view(row, &tasks, &forgotten))
            .collect())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// The memories saved from `rows` (decisions and facts) that are gone now: forgotten, or
/// undone where they were saved automatically.
async fn forgotten_memories(
    memory: &MemoryState,
    rows: &[ProposalRow],
) -> Result<HashSet<String>, String> {
    let ids: Vec<String> = rows
        .iter()
        .filter(|r| r.state == "saved" && r.kind != "task")
        .filter_map(|r| r.saved_ref.clone())
        .collect();
    if ids.is_empty() {
        return Ok(HashSet::new());
    }
    let service = memory.service().await?;
    let found = service
        .lookup(&ids)
        .await
        .map_err(crate::memory_commands::error_text)?;
    Ok(ids
        .into_iter()
        .zip(found)
        .filter(|(_, record)| record.is_none())
        .map(|(id, _)| id)
        .collect())
}

/// Saves a suggestion: a task in Tasks, or a decision or fact in memory. The user's
/// confirmation of what Shodh suggested; a saved suggestion stays saved.
#[tauri::command]
#[allow(clippy::too_many_arguments)] // Tauri passes each field as its own argument.
pub async fn proposal_save(
    app: AppHandle,
    workspaces: State<'_, WorkspaceState>,
    memory: State<'_, MemoryState>,
    conversation_id: String,
    message_id: String,
    step_id: String,
    idx: u32,
    edits: Option<ProposalEdits>,
) -> Result<ProposalView, String> {
    let dir = data_dir(&app)?;
    let db = database(&dir)?;
    let _one_at_a_time = SAVING.lock().await;
    let item = find_item(
        &ConversationStore::in_dir(&dir),
        &conversation_id,
        &message_id,
        &step_id,
        idx,
    )?;
    if let Some(row) = db.proposal(&item.run_id, &item.step_id, idx)? {
        if row.state == "saved" {
            return Ok(view(row, &tasks_of(&dir), &HashSet::new()));
        }
    }
    let saved_ref = if item.kind == "task" {
        crate::calendar_commands::check_workspace(
            &workspaces,
            task_text(&item, "workspaceId").as_deref(),
        )
        .await?;
        let task = save_task(&CalendarStore::in_dir(&dir), &item, edits.as_ref())?;
        crate::calendar_commands::report(&app, CalendarChange::TaskSaved(Box::new(task.clone())));
        task.id
    } else {
        let service = memory.service().await?;
        let id = save_memory(&service, &item).await?;
        memory.changed();
        id
    };
    let row = db.decide_proposal(&ProposalRow {
        run_id: item.run_id.clone(),
        step_id: item.step_id.clone(),
        idx,
        conversation_id: conversation_id.clone(),
        message_id,
        kind: item.kind.clone(),
        state: "saved".to_string(),
        saved_ref: Some(saved_ref),
        decided_at: now(),
    })?;
    changed(&app, &conversation_id);
    Ok(view(row, &tasks_of(&dir), &HashSet::new()))
}

/// Sets a suggestion aside. A saved one stays saved.
#[tauri::command]
pub async fn proposal_dismiss(
    app: AppHandle,
    conversation_id: String,
    message_id: String,
    step_id: String,
    idx: u32,
) -> Result<ProposalView, String> {
    let dir = data_dir(&app)?;
    let db = database(&dir)?;
    let item = find_item(
        &ConversationStore::in_dir(&dir),
        &conversation_id,
        &message_id,
        &step_id,
        idx,
    )?;
    let row = db.decide_proposal(&ProposalRow {
        run_id: item.run_id,
        step_id: item.step_id,
        idx,
        conversation_id: conversation_id.clone(),
        message_id,
        kind: item.kind,
        state: "dismissed".to_string(),
        saved_ref: None,
        decided_at: now(),
    })?;
    changed(&app, &conversation_id);
    Ok(view(row, &tasks_of(&dir), &HashSet::new()))
}

/// Brings a dismissed suggestion back. True when it was dismissed.
#[tauri::command]
pub async fn proposal_undismiss(
    app: AppHandle,
    conversation_id: String,
    message_id: String,
    step_id: String,
    idx: u32,
) -> Result<bool, String> {
    let dir = data_dir(&app)?;
    let db = database(&dir)?;
    let item = find_item(
        &ConversationStore::in_dir(&dir),
        &conversation_id,
        &message_id,
        &step_id,
        idx,
    )?;
    let back = db.undismiss_proposal(&item.run_id, &item.step_id, idx)?;
    changed(&app, &conversation_id);
    Ok(back)
}

/// The suggestions of answer `run_id` (`propose_items`) as the conversation keeps them:
/// the answer's message id, and each step's id with its items.
fn suggestions_of(
    store: &ConversationStore,
    conversation_id: &str,
    run_id: &str,
) -> Result<Option<(String, Vec<(String, Vec<Value>)>)>, String> {
    let Some(conversation) = store.get(conversation_id)? else {
        return Ok(None);
    };
    let Some(message) = conversation.messages.iter().find(|m| {
        m.role == "assistant"
            && m.transcript
                .as_ref()
                .and_then(|t| t.get("runId"))
                .and_then(Value::as_str)
                == Some(run_id)
    }) else {
        return Ok(None);
    };
    let steps = message
        .transcript
        .as_ref()
        .and_then(|t| t.get("steps"))
        .and_then(Value::as_object)
        .map(|steps| {
            steps
                .iter()
                .filter(|(_, step)| {
                    step.get("tool").and_then(Value::as_str) == Some("propose_items")
                        && step.get("status").and_then(Value::as_str) == Some("done")
                })
                .filter_map(|(id, step)| {
                    let items = step
                        .get("detail")
                        .filter(|d| d.get("kind").and_then(Value::as_str) == Some(DETAIL_KIND))?
                        .get("items")?
                        .as_array()?
                        .clone();
                    Some((id.clone(), items))
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(Some((message.id.clone(), steps)))
}

/// Under automatic learning, saves the decisions and facts answer `run_id` suggested
/// (`propose_items`) once the answer is saved: each one the user's typed words of that
/// turn back is kept as a learned memory, undoable under the turn ("Remembered · Undo")
/// and shown saved on its card; the rest wait for Save, with the reason kept. Any sign-in
/// can make them: they come from the answer itself, with no model call of their own.
/// Nothing happens for a run that was not the user's typed question.
pub async fn auto_save_suggestions(app: &AppHandle, conversation_id: &str, run_id: &str) {
    let learn = app.state::<LearnState>();
    let Some(turn) = learn.take_finished_turn(run_id) else {
        return;
    };
    let Ok(dir) = data_dir(app) else {
        return;
    };
    if !crate::memory_learn::learning_is_automatic(&dir) {
        return;
    }
    let store = ConversationStore::in_dir(&dir);
    let found = {
        let (store, conversation, run) = (
            store.clone(),
            conversation_id.to_string(),
            run_id.to_string(),
        );
        tokio::task::spawn_blocking(move || suggestions_of(&store, &conversation, &run)).await
    };
    let (message_id, steps) = match found {
        Ok(Ok(Some(found))) => found,
        Ok(Ok(None)) => return,
        Ok(Err(e)) => {
            tracing::warn!(target: "shodh::memory", error = %e, "the answer's suggestions could not be read; none saved");
            return;
        }
        Err(e) => {
            tracing::warn!(target: "shodh::memory", error = %e, "reading the answer's suggestions did not finish; none saved");
            return;
        }
    };
    if steps.iter().all(|(_, items)| {
        items
            .iter()
            .all(|i| i.get("kind").and_then(Value::as_str) == Some("task"))
    }) {
        return;
    }
    let Some(db) = crate::task_db::database_of(&dir) else {
        tracing::warn!(target: "shodh::memory", "{NO_DATABASE} The answer's suggestions wait for Save.");
        return;
    };
    let learner = match learn.learner().await {
        Ok(learner) => learner,
        Err(e) => {
            tracing::warn!(target: "shodh::memory", error = %e, "the answer's suggestions wait for Save: memory is unavailable");
            return;
        }
    };
    let _one_at_a_time = SAVING.lock().await;
    let mut saved: Vec<String> = Vec::new();
    let mut left = 0usize;
    for (step_id, items) in &steps {
        for (at, raw) in items.iter().enumerate() {
            let Ok(idx) = u32::try_from(at) else {
                continue;
            };
            let item = match find_item(&store, conversation_id, &message_id, step_id, idx) {
                Ok(item) if item.kind != "task" => item,
                Ok(_) => continue,
                Err(e) => {
                    tracing::warn!(target: "shodh::memory", error = %e, "a suggestion of the answer could not be read; it waits for Save");
                    continue;
                }
            };
            match db.proposal(&item.run_id, &item.step_id, idx) {
                Ok(None) => {}
                // The user saved or dismissed it already.
                Ok(Some(_)) => continue,
                Err(e) => {
                    tracing::warn!(target: "shodh::memory", error = %e, "a suggestion's state could not be read; it waits for Save");
                    continue;
                }
            }
            let suggested = shodh_rag::user_memory::learn::SuggestedItem {
                decision: item.kind == "decision",
                text: item.text.clone(),
                conversation_id: item.conversation_id.clone(),
                run_id: item.run_id.clone(),
                step_id: item.step_id.clone(),
                user_words: turn.user_text.clone(),
                tainted: raw.get("tainted").and_then(Value::as_bool).unwrap_or(true),
                scope: Scope::for_workspace(item.chat_workspace.as_deref()),
                at: turn.at,
            };
            match learner.file_suggestion(&suggested).await {
                Ok(SuggestionOutcome::Saved { proposal, memory }) => {
                    let row = ProposalRow {
                        run_id: item.run_id.clone(),
                        step_id: item.step_id.clone(),
                        idx,
                        conversation_id: conversation_id.to_string(),
                        message_id: message_id.clone(),
                        kind: item.kind.clone(),
                        state: "saved".to_string(),
                        saved_ref: Some(memory),
                        decided_at: now(),
                    };
                    if let Err(e) = db.decide_proposal(&row) {
                        tracing::warn!(target: "shodh::memory", error = %e, "a saved suggestion's card was not marked saved");
                    }
                    saved.push(proposal);
                }
                Ok(SuggestionOutcome::Left(reason)) => {
                    left += 1;
                    tracing::info!(target: "shodh::memory", reason, "a suggestion waits for Save");
                }
                Ok(SuggestionOutcome::Waiting(_) | SuggestionOutcome::AlreadyKept) => left += 1,
                Err(e) => {
                    left += 1;
                    tracing::warn!(target: "shodh::memory", error = %e, "a suggestion was not saved; it waits for Save");
                }
            }
        }
    }
    tracing::info!(target: "shodh::memory", saved = saved.len(), left, "the answer's suggested decisions and facts were looked at");
    if !saved.is_empty() {
        let ids: Vec<&str> = saved.iter().map(String::as_str).collect();
        learn.announce_saved(&learner, conversation_id, run_id, &ids);
        changed(app, conversation_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conversation_commands::{ConversationMessage, TurnWrite};
    use std::sync::Arc;

    /// A conversation `c1` whose answer `a1` made three suggestions at step `s1` of run
    /// `r1`: a task in workspace `w1`'s project Baselines citing [3], a decision, a fact.
    fn conversation(dir: &Path, status: &str) -> ConversationStore {
        let store = ConversationStore::in_dir(dir);
        let detail = json!({
            "kind": DETAIL_KIND,
            "runId": "r1",
            "conversationId": "c1",
            "workspaceId": "w1",
            "date": "2026-12-11",
            "items": [
                {"idx": 0, "kind": "task", "text": "Re-run baselines with the fixed split",
                 "task": {"workspaceId": "w1", "workspace": "Thesis", "project": "Baselines",
                          "due": "2026-12-12", "priority": "high"},
                 "citations": [{"n": 3, "file": "splits.pdf", "path": "C:/papers/splits.pdf",
                                "page": "4", "web": false}],
                 "tainted": true},
                {"idx": 1, "kind": "decision", "text": "Use SIFT1M as the main benchmark",
                 "citations": [], "tainted": false},
                {"idx": 2, "kind": "fact", "text": "The dataset licence is CC BY 4.0",
                 "citations": [], "tainted": true}
            ]
        });
        let answer = ConversationMessage {
            id: "a1".to_string(),
            role: "assistant".to_string(),
            content: "Here is the plan.".to_string(),
            timestamp: "2026-12-11T10:00:05Z".to_string(),
            artifacts: None,
            search_results: None,
            metadata: None,
            run: None,
            transcript: Some(json!({
                "runId": "r1",
                "status": "completed",
                "steps": {"s1": {"id": "s1", "tool": "propose_items", "status": status,
                                 "detail": if status == "done" { detail } else { Value::Null }}},
            })),
        };
        let question = ConversationMessage {
            id: "q1".to_string(),
            role: "user".to_string(),
            content: "What next?".to_string(),
            timestamp: "2026-12-11T10:00:00Z".to_string(),
            artifacts: None,
            search_results: None,
            metadata: None,
            run: None,
            transcript: None,
        };
        store
            .write_turns(
                "c1",
                vec![TurnWrite::Whole(question), TurnWrite::Whole(answer)],
                &[],
                true,
            )
            .unwrap();
        store
    }

    /// A calendar whose tasks are in `dir/shodh.db`, with workspace `w1`'s project
    /// Baselines.
    fn calendar(dir: &Path) -> CalendarStore {
        let db = TaskDb::open(&dir.join("shodh.db"), None).unwrap();
        db.create_project("w1", "Baselines", &Actor::user())
            .unwrap();
        crate::task_db::use_database(dir, Arc::new(db));
        CalendarStore::in_dir(dir)
    }

    #[test]
    fn save_task_carries_the_conversation_turn_and_cited_passages() {
        let dir = tempfile::tempdir().unwrap();
        let conversations = conversation(dir.path(), "done");
        let store = calendar(dir.path());
        let item = find_item(&conversations, "c1", "a1", "s1", 0).unwrap();
        let task = save_task(&store, &item, None).unwrap();
        assert_eq!(task.id, proposal_task_id("r1", "s1", 0));
        assert_eq!(task.title, "Re-run baselines with the fixed split");
        assert_eq!(task.workspace_id.as_deref(), Some("w1"));
        assert_eq!(task.project.as_deref(), Some("Baselines"));
        assert!(task.project_id.is_some(), "the existing project");
        assert_eq!(task.due_date.as_deref(), Some("2026-12-12"));
        assert_eq!(task.priority, "high");
        assert_eq!(task.source, SUGGESTION_SOURCE);
        assert_eq!(task.source_ref.as_deref(), Some("conversation:c1"));
        assert!(task.key.is_some(), "numbered by the task database");
        let provenance = task.provenance.clone().unwrap();
        assert_eq!(provenance["conversationId"], "c1");
        assert_eq!(provenance["messageId"], "a1");
        assert_eq!(provenance["runId"], "r1");
        assert_eq!(provenance["stepId"], "s1");
        assert_eq!(provenance["passages"][0]["n"], 3);
        assert_eq!(provenance["passages"][0]["file"], "splits.pdf");
        let history = store.task_db().unwrap().history(&task.id).unwrap();
        assert_eq!(history[0].actor, "user");
        assert_eq!(history[0].reason.as_deref(), Some(SAVED_REASON));
    }

    #[test]
    fn save_twice_from_two_windows_makes_one_task() {
        let dir = tempfile::tempdir().unwrap();
        let conversations = conversation(dir.path(), "done");
        let store = calendar(dir.path());
        let item = find_item(&conversations, "c1", "a1", "s1", 0).unwrap();
        let first = save_task(&store, &item, None).unwrap();
        let second = save_task(&store, &item, None).unwrap();
        assert_eq!(first.id, second.id);
        assert_eq!(first.key, second.key);
        let saved = store
            .load()
            .unwrap()
            .tasks
            .iter()
            .filter(|t| t.source == SUGGESTION_SOURCE)
            .count();
        assert_eq!(saved, 1);
        // The row as the first save wrote it stays: a later dismissal changes nothing.
        let db = store.task_db().unwrap();
        let row = |state: &str, saved_ref: Option<&str>| ProposalRow {
            run_id: "r1".into(),
            step_id: "s1".into(),
            idx: 0,
            conversation_id: "c1".into(),
            message_id: "a1".into(),
            kind: "task".into(),
            state: state.into(),
            saved_ref: saved_ref.map(str::to_string),
            decided_at: now(),
        };
        db.decide_proposal(&row("saved", Some(&first.id))).unwrap();
        let after = db.decide_proposal(&row("dismissed", None)).unwrap();
        assert_eq!(after.state, "saved");
        assert_eq!(after.saved_ref.as_deref(), Some(first.id.as_str()));
        assert!(
            !db.undismiss_proposal("r1", "s1", 0).unwrap(),
            "a saved one stays"
        );
    }

    #[test]
    fn a_crash_between_the_task_and_its_row_finishes_on_the_next_save() {
        let dir = tempfile::tempdir().unwrap();
        let conversations = conversation(dir.path(), "done");
        let store = calendar(dir.path());
        let item = find_item(&conversations, "c1", "a1", "s1", 0).unwrap();
        // The task was written, then the app stopped before its row.
        let made = save_task(&store, &item, None).unwrap();
        let db = store.task_db().unwrap();
        assert!(db.proposal("r1", "s1", 0).unwrap().is_none());
        // The next save finds the same task and writes only the row.
        let again = save_task(&store, &item, None).unwrap();
        assert_eq!(again, made);
        let tasks = store.load().unwrap().tasks;
        assert_eq!(tasks.iter().filter(|t| t.id == made.id).count(), 1);
    }

    #[test]
    fn save_reads_the_saved_transcript_and_refuses_before_the_answer_is_saved() {
        let dir = tempfile::tempdir().unwrap();
        let conversations = conversation(dir.path(), "running");
        assert_eq!(
            find_item(&conversations, "c1", "a1", "s1", 0).unwrap_err(),
            NOT_READY
        );
        assert_eq!(
            find_item(&conversations, "c1", "a-later", "s1", 0).unwrap_err(),
            NOT_READY
        );
        let conversations = conversation(dir.path(), "done");
        assert!(find_item(&conversations, "c1", "a1", "s1", 5).is_err());
        assert!(
            find_item(&conversations, "c1", "q1", "s1", 0).is_err(),
            "a question is no answer"
        );
        let item = find_item(&conversations, "c1", "a1", "s1", 2).unwrap();
        assert_eq!(item.kind, "fact");
        assert_eq!(item.run_id, "r1");
        assert_eq!(item.chat_workspace.as_deref(), Some("w1"));
    }

    #[test]
    fn the_users_edits_are_saved_and_a_gone_project_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let conversations = conversation(dir.path(), "done");
        let store = calendar(dir.path());
        let item = find_item(&conversations, "c1", "a1", "s1", 0).unwrap();
        let gone = ProposalEdits {
            title: "Re-run baselines".to_string(),
            project: "Ablations".to_string(),
            due: String::new(),
        };
        let refused = save_task(&store, &item, Some(&gone)).unwrap_err();
        assert!(refused.contains("Ablations"), "{refused}");
        assert!(store.load().unwrap().tasks.is_empty(), "nothing saved");
        let edits = ProposalEdits {
            title: "Re-run baselines".to_string(),
            project: String::new(),
            due: "2026-12-15".to_string(),
        };
        let task = save_task(&store, &item, Some(&edits)).unwrap();
        assert_eq!(task.title, "Re-run baselines");
        assert_eq!(task.project, None);
        assert_eq!(task.due_date.as_deref(), Some("2026-12-15"));
        assert!(
            task.provenance.is_some(),
            "edited, it still says where it came from"
        );
    }

    #[test]
    fn a_decision_is_a_decision_made_and_a_fact_a_note_approved_in_the_conversation() {
        let dir = tempfile::tempdir().unwrap();
        let conversations = conversation(dir.path(), "done");
        let decision = find_item(&conversations, "c1", "a1", "s1", 1).unwrap();
        match memory_content(&decision) {
            MemoryContent::Fact {
                class, properties, ..
            } => {
                assert_eq!(class, "Decision");
                assert_eq!(
                    properties.get("decisionText"),
                    Some(&RawValue::Text(
                        "Use SIFT1M as the main benchmark".to_string()
                    ))
                );
            }
            other => panic!("expected a decision, got {other:?}"),
        }
        let fact = find_item(&conversations, "c1", "a1", "s1", 2).unwrap();
        assert!(matches!(memory_content(&fact), MemoryContent::Note { .. }));
        let origin = memory_origin(&decision);
        assert_eq!(origin.source, "conversation://c1/turn/r1");
        assert_eq!(origin.extractor, ExtractorKind::Llm);
        shodh_rag::user_memory::check_write_origin(&origin)
            .expect("the memory guard accepts the user's approval in the conversation");
    }

    #[tokio::test]
    async fn save_decision_writes_a_decision_memory_approved_in_the_conversation() {
        let dir = tempfile::tempdir().unwrap();
        let conversations = conversation(dir.path(), "done");
        let state = crate::agent_tools::testing::memory_state(dir.path(), None).await;
        let service = state.service().await.unwrap();
        let item = find_item(&conversations, "c1", "a1", "s1", 1).unwrap();
        let id = save_memory(&service, &item).await.unwrap();
        let again = save_memory(&service, &item).await.unwrap();
        assert_eq!(id, again, "the same decision is not stored twice");
        let record = service.get(&id).await.unwrap();
        assert_eq!(record.class, "Decision");
        assert_eq!(record.source, "conversation://c1/turn/r1");
        assert_eq!(record.extractor, "llm");
    }

    #[test]
    fn a_tasks_id_is_its_suggestions() {
        let id = proposal_task_id("r1", "s1", 0);
        assert!(
            id.starts_with("prop-") && id.len() == "prop-".len() + 16,
            "{id}"
        );
        assert_eq!(id, proposal_task_id("r1", "s1", 0));
        assert_ne!(id, proposal_task_id("r1", "s1", 1));
        assert_ne!(id, proposal_task_id("r2", "s1", 0));
    }
}
