//! Calendar commands for the UI. Storage and the data rules live in
//! [`crate::calendar_store`], shared with the agent's calendar tools; every
//! change is reported through [`HostEffects::calendar_changed`], which
//! re-indexes the record and emits [`CALENDAR_CHANGED_EVENT`].

use tauri::{AppHandle, Emitter, Manager, State};

use crate::agent_tools::{CalendarChange, HostEffects, TauriEffects};
use crate::calendar_store::{CalendarStore, EventPatch, TaskPatch};
use crate::rag_commands::RagState;
use crate::workspace_commands::WorkspaceState;

pub use crate::calendar_store::{CalendarEvent, NewEvent, NewTask, TodoItem};

/// Emitted after calendar data is written; listeners re-read tasks and events.
pub const CALENDAR_CHANGED_EVENT: &str = "calendar-changed";

fn store(app: &AppHandle) -> Result<CalendarStore, String> {
    let dir = crate::profile::app_data_dir(app)
        .map_err(|e| format!("Failed to get app data directory: {e}"))?;
    Ok(CalendarStore::in_dir(&dir))
}

pub(crate) fn report(app: &AppHandle, change: CalendarChange) {
    TauriEffects::new(app.clone()).calendar_changed(change);
}

/// Fails unless `id` (when given) names an existing workspace, so a task is
/// never filed under a workspace that does not exist.
pub(crate) async fn check_workspace(
    workspaces: &WorkspaceState,
    id: Option<&str>,
) -> Result<(), String> {
    let Some(id) = id.map(str::trim).filter(|id| !id.is_empty()) else {
        return Ok(());
    };
    let id = id.to_string();
    workspaces
        .run(move |s| s.get(&id))
        .await
        .map(|_| ())
        .map_err(|e| e.message)
}

/// Takes the tasks of a deleted workspace out of it. The tasks are kept with
/// no workspace; each is re-indexed and open views refresh. Returns how many
/// tasks changed.
pub fn detach_workspace_tasks(app: &AppHandle, workspace_id: &str) -> Result<usize, String> {
    let detached = store(app)?
        .update_as(
            &crate::task_db::Actor::system().because("workspace deleted"),
            |d| Ok(d.detach_workspace(workspace_id)),
        )
        .map_err(|e| e.to_string())?;
    // The workspace's projects go with it; the names stay with the tasks.
    if let Some(db) = store(app)?.task_db() {
        db.delete_workspace_projects(workspace_id)?;
    }
    let count = detached.len();
    for task in detached {
        report(app, CalendarChange::TaskSaved(Box::new(task)));
    }
    if count > 0 {
        tracing::info!(workspace_id = %workspace_id, tasks = count, "Tasks of a deleted workspace kept without it");
    }
    Ok(count)
}

// ── RAG Indexing Helpers ─────────────────────────────────────────
//
// Convert local structs to shodh_rag equivalents and call the indexer.
// Best-effort: if RAG engine isn't ready, log and continue.

fn to_rag_subtask(s: &crate::calendar_store::SubTask) -> shodh_rag::agent::calendar::SubTask {
    shodh_rag::agent::calendar::SubTask {
        id: s.id.clone(),
        title: s.title.clone(),
        completed: s.completed,
    }
}

fn to_rag_task(task: &TodoItem) -> shodh_rag::agent::calendar::TodoItem {
    shodh_rag::agent::calendar::TodoItem {
        id: task.id.clone(),
        title: task.title.clone(),
        description: task.description.clone(),
        due_date: task.due_date.clone(),
        priority: task.priority.clone(),
        status: task.status.clone(),
        tags: task.tags.clone(),
        subtasks: task.subtasks.iter().map(to_rag_subtask).collect(),
        project: task.project.clone(),
        source: task.source.clone(),
        source_ref: task.source_ref.clone(),
        created_at: task.created_at.clone(),
        updated_at: task.updated_at.clone(),
        completed_at: task.completed_at.clone(),
        reminder: task.reminder.clone(),
    }
}

fn to_rag_event(event: &CalendarEvent) -> shodh_rag::agent::calendar::CalendarEvent {
    shodh_rag::agent::calendar::CalendarEvent {
        id: event.id.clone(),
        title: event.title.clone(),
        description: event.description.clone(),
        start_time: event.start_time.clone(),
        end_time: event.end_time.clone(),
        all_day: event.all_day,
        color: event.color.clone(),
        location: event.location.clone(),
        source: event.source.clone(),
        source_ref: event.source_ref.clone(),
        created_at: event.created_at.clone(),
    }
}

/// Keeps the writes of calendar index entries one at a time (see
/// [`shodh_rag::agent::calendar_indexer::CalendarNow`]): the startup indexing
/// and the indexing of each change take it, so an entry always ends as the
/// calendar's latest version of its item.
static CALENDAR_INDEX_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The task `id` as `calendar` holds it now (`None`: gone).
fn current_task(
    calendar: &CalendarStore,
    id: &str,
) -> Result<Option<shodh_rag::agent::calendar::TodoItem>, String> {
    let data = calendar.load().map_err(|e| e.to_string())?;
    Ok(data.tasks.iter().find(|t| t.id == id).map(to_rag_task))
}

/// The event `id` as `calendar` holds it now (`None`: gone).
fn current_event(
    calendar: &CalendarStore,
    id: &str,
) -> Result<Option<shodh_rag::agent::calendar::CalendarEvent>, String> {
    let data = calendar.load().map_err(|e| e.to_string())?;
    Ok(data.events.iter().find(|e| e.id == id).map(to_rag_event))
}

/// Re-index (or de-index) the changed record in the background: as the
/// calendar holds it when its turn comes, so changes indexed out of order,
/// or during the startup indexing, still leave the latest version.
pub(crate) fn spawn_reindex(app: &AppHandle, change: &CalendarChange) {
    let rag = app.state::<RagState>().rag.clone();
    let calendar = match store(app) {
        Ok(calendar) => calendar,
        Err(e) => {
            tracing::warn!(error = %e, "calendar change not indexed: the calendar is unavailable");
            return;
        }
    };
    let (id, is_task) = match change {
        CalendarChange::TaskSaved(task) => (task.id.clone(), true),
        CalendarChange::TaskRemoved(id) => (id.clone(), true),
        CalendarChange::EventSaved(event) => (event.id.clone(), false),
        CalendarChange::EventRemoved(id) => (id.clone(), false),
    };
    tokio::spawn(async move {
        let task = |id: &str| current_task(&calendar, id);
        let event = |id: &str| current_event(&calendar, id);
        let now = shodh_rag::agent::calendar_indexer::CalendarNow {
            lock: &CALENDAR_INDEX_LOCK,
            task: &task,
            event: &event,
        };
        let done = if is_task {
            shodh_rag::agent::calendar_indexer::reconcile_task(&rag, &now, &id, "calendar").await
        } else {
            shodh_rag::agent::calendar_indexer::reconcile_event(&rag, &now, &id, "calendar").await
        };
        if let Err(e) = done {
            tracing::warn!(id = %id, error = %e, "Failed to bring a calendar item's index entry up to date");
        }
    });
}

// ── Task Commands ────────────────────────────────────────────────

#[tauri::command]
pub async fn load_tasks(app: AppHandle) -> Result<Vec<TodoItem>, String> {
    Ok(store(&app)?.load().map_err(|e| e.to_string())?.tasks)
}

#[tauri::command]
#[allow(clippy::too_many_arguments)] // Tauri passes each field as its own argument.
pub async fn create_task(
    app: AppHandle,
    workspaces: State<'_, WorkspaceState>,
    title: String,
    description: Option<String>,
    due_date: Option<String>,
    priority: Option<String>,
    tags: Option<Vec<String>>,
    project: Option<String>,
    workspace_id: Option<String>,
    source: Option<String>,
    source_ref: Option<String>,
    reminder: Option<String>,
) -> Result<TodoItem, String> {
    create_task_as(
        &app,
        &workspaces,
        &crate::task_db::Actor::user(),
        NewTask {
            title,
            description,
            due_date,
            priority,
            tags,
            project,
            workspace_id,
            source,
            source_ref,
            reminder,
        },
    )
    .await
}

/// Adds a task as `actor`'s change: the Tasks view's are the user's, a phone's are the
/// phone's (its History says which).
pub(crate) async fn create_task_as(
    app: &AppHandle,
    workspaces: &WorkspaceState,
    actor: &crate::task_db::Actor,
    new: NewTask,
) -> Result<TodoItem, String> {
    check_workspace(workspaces, new.workspace_id.as_deref()).await?;
    let task = store(app)?
        .update_as(actor, |d| d.insert_task(new))
        .map_err(|e| e.to_string())?;
    report(app, CalendarChange::TaskSaved(Box::new(task.clone())));
    tracing::info!(task_id = %task.id, "Created task");
    Ok(task)
}

/// Change a task. A field left out keeps its value; `clear` names the
/// optional fields to empty (`due_date`, `project`, `description`,
/// `reminder`, `workspace_id`, `parent_id`), since an absent value can never mean
/// "remove". `parent_id` makes it a sub-issue of another task of its workspace;
/// `owner` is who it is for (you, Shodh, or a person by name).
#[tauri::command]
#[allow(clippy::too_many_arguments)] // Tauri passes each field as its own argument.
pub async fn update_task(
    app: AppHandle,
    workspaces: State<'_, WorkspaceState>,
    id: String,
    title: Option<String>,
    description: Option<String>,
    due_date: Option<String>,
    priority: Option<String>,
    status: Option<String>,
    tags: Option<Vec<String>>,
    project: Option<String>,
    workspace_id: Option<String>,
    reminder: Option<String>,
    parent_id: Option<String>,
    owner: Option<crate::calendar_store::Owner>,
    clear: Option<Vec<String>>,
) -> Result<TodoItem, String> {
    let patch = TaskPatch {
        title,
        description,
        due_date: due_date.map(Some),
        priority,
        status,
        tags,
        project: project.map(Some),
        workspace_id: workspace_id.map(Some),
        reminder: reminder.map(Some),
        subtasks: None,
        parent_id: parent_id.map(Some),
        owner,
    }
    .clearing(&clear.unwrap_or_default())
    .map_err(|e| e.to_string())?;
    update_task_as(
        &app,
        &workspaces,
        &crate::task_db::Actor::user(),
        &id,
        &patch,
    )
    .await
}

/// Saves `patch` to the task `id` as `actor`'s change (see [`create_task_as`]).
pub(crate) async fn update_task_as(
    app: &AppHandle,
    workspaces: &WorkspaceState,
    actor: &crate::task_db::Actor,
    id: &str,
    patch: &TaskPatch,
) -> Result<TodoItem, String> {
    if let Some(Some(workspace_id)) = &patch.workspace_id {
        check_workspace(workspaces, Some(workspace_id)).await?;
    }
    let (_, updated, _) = store(app)?
        .update_as(actor, |d| d.patch_task(id, patch))
        .map_err(|e| e.to_string())?;
    report(app, CalendarChange::TaskSaved(Box::new(updated.clone())));
    tracing::info!(task_id = %updated.id, "Updated task");
    Ok(updated)
}

/// Ticks or unticks a checklist item as `actor`'s change. Saying the state wanted, not
/// "toggle", a request sent twice changes it once.
pub(crate) fn set_subtask_as(
    app: &AppHandle,
    actor: &crate::task_db::Actor,
    task_id: &str,
    subtask_id: &str,
    completed: bool,
) -> Result<TodoItem, String> {
    let updated = store(app)?
        .update_as(actor, |d| d.set_subtask(task_id, subtask_id, completed))
        .map_err(|e| e.to_string())?;
    report(app, CalendarChange::TaskSaved(Box::new(updated.clone())));
    Ok(updated)
}

#[tauri::command]
pub async fn delete_task(app: AppHandle, id: String) -> Result<bool, String> {
    store(&app)?
        .update(|d| d.delete_task(&id))
        .map_err(|e| e.to_string())?;
    report(&app, CalendarChange::TaskRemoved(id.clone()));
    tracing::info!(task_id = %id, "Deleted task");
    Ok(true)
}

// ── Subtask Commands ─────────────────────────────────────────────

#[tauri::command]
pub async fn add_subtask(
    app: AppHandle,
    task_id: String,
    title: String,
) -> Result<TodoItem, String> {
    let updated = store(&app)?
        .update(|d| d.add_subtask(&task_id, &title))
        .map_err(|e| e.to_string())?;
    report(&app, CalendarChange::TaskSaved(Box::new(updated.clone())));
    Ok(updated)
}

#[tauri::command]
pub async fn toggle_subtask(
    app: AppHandle,
    task_id: String,
    subtask_id: String,
) -> Result<TodoItem, String> {
    let updated = store(&app)?
        .update(|d| d.toggle_subtask(&task_id, &subtask_id))
        .map_err(|e| e.to_string())?;
    report(&app, CalendarChange::TaskSaved(Box::new(updated.clone())));
    Ok(updated)
}

#[tauri::command]
pub async fn rename_subtask(
    app: AppHandle,
    task_id: String,
    subtask_id: String,
    title: String,
) -> Result<TodoItem, String> {
    let updated = store(&app)?
        .update(|d| d.rename_subtask(&task_id, &subtask_id, &title))
        .map_err(|e| e.to_string())?;
    report(&app, CalendarChange::TaskSaved(Box::new(updated.clone())));
    Ok(updated)
}

#[tauri::command]
pub async fn delete_subtask(
    app: AppHandle,
    task_id: String,
    subtask_id: String,
) -> Result<TodoItem, String> {
    let updated = store(&app)?
        .update(|d| d.delete_subtask(&task_id, &subtask_id))
        .map_err(|e| e.to_string())?;
    report(&app, CalendarChange::TaskSaved(Box::new(updated.clone())));
    Ok(updated)
}

// ── Event Commands ───────────────────────────────────────────────

#[tauri::command]
pub async fn load_events(app: AppHandle) -> Result<Vec<CalendarEvent>, String> {
    Ok(store(&app)?.load().map_err(|e| e.to_string())?.events)
}

#[tauri::command]
#[allow(clippy::too_many_arguments)] // Tauri passes each field as its own argument.
pub async fn create_event(
    app: AppHandle,
    title: String,
    start_time: String,
    end_time: Option<String>,
    all_day: Option<bool>,
    description: Option<String>,
    color: Option<String>,
    source: Option<String>,
    source_ref: Option<String>,
    location: Option<String>,
) -> Result<CalendarEvent, String> {
    let event = store(&app)?
        .update(|d| {
            d.insert_event(NewEvent {
                title,
                start_time,
                end_time,
                all_day,
                description,
                color,
                location,
                source,
                source_ref,
            })
        })
        .map_err(|e| e.to_string())?;
    report(&app, CalendarChange::EventSaved(Box::new(event.clone())));
    tracing::info!(event_id = %event.id, "Created event");
    Ok(event)
}

/// Change an event. A field left out keeps its value; `clear` names the
/// optional fields to empty (`description`, `end_time`, `location`).
#[tauri::command]
#[allow(clippy::too_many_arguments)] // Tauri passes each field as its own argument.
pub async fn update_event(
    app: AppHandle,
    id: String,
    title: Option<String>,
    description: Option<String>,
    start_time: Option<String>,
    end_time: Option<String>,
    all_day: Option<bool>,
    color: Option<String>,
    location: Option<String>,
    clear: Option<Vec<String>>,
) -> Result<CalendarEvent, String> {
    let patch = EventPatch {
        title,
        description,
        start_time,
        end_time: end_time.map(Some),
        all_day,
        color,
        location: location.map(Some),
    }
    .clearing(&clear.unwrap_or_default())
    .map_err(|e| e.to_string())?;
    let (_, updated, _) = store(&app)?
        .update(|d| d.patch_event(&id, &patch))
        .map_err(|e| e.to_string())?;
    report(&app, CalendarChange::EventSaved(Box::new(updated.clone())));
    tracing::info!(event_id = %updated.id, "Updated event");
    Ok(updated)
}

#[tauri::command]
pub async fn delete_event(app: AppHandle, id: String) -> Result<bool, String> {
    store(&app)?
        .update(|d| d.delete_event(&id))
        .map_err(|e| e.to_string())?;
    report(&app, CalendarChange::EventRemoved(id.clone()));
    tracing::info!(event_id = %id, "Deleted event");
    Ok(true)
}

// ── Bulk Reindex ─────────────────────────────────────────────────

/// Index calendar items that are missing from the search index (startup, and
/// after the search models are installed). Items already indexed are not
/// re-embedded; edits are indexed as they are made.
pub async fn reindex_all_calendar_data(app: &AppHandle) {
    let data = match store(app).and_then(|s| s.load().map_err(|e| e.to_string())) {
        Ok(d) => d,
        Err(e) => {
            tracing::warn!(error = %e, "Could not read calendar data for reindexing");
            return;
        }
    };

    if data.tasks.is_empty() && data.events.is_empty() {
        return;
    }

    let rag = app.state::<RagState>().rag.clone();
    let rag_tasks: Vec<_> = data.tasks.iter().map(to_rag_task).collect();
    let rag_events: Vec<_> = data.events.iter().map(to_rag_event).collect();

    let calendar = match store(app) {
        Ok(calendar) => calendar,
        Err(e) => {
            tracing::warn!(error = %e, "Could not read calendar data for reindexing");
            return;
        }
    };
    tokio::spawn(async move {
        // Each item is read again and written under the calendar index lock,
        // with the engine taken for one item at a time (see `index_missing`).
        let task = |id: &str| current_task(&calendar, id);
        let event = |id: &str| current_event(&calendar, id);
        let now = shodh_rag::agent::calendar_indexer::CalendarNow {
            lock: &CALENDAR_INDEX_LOCK,
            task: &task,
            event: &event,
        };
        match shodh_rag::agent::calendar_indexer::index_missing(
            &rag,
            &now,
            &rag_tasks,
            &rag_events,
            "calendar",
        )
        .await
        {
            Ok((t, e)) => tracing::info!(
                tasks = t,
                events = e,
                "Calendar items missing from the index were indexed"
            ),
            Err(e) => tracing::warn!(error = %e, "Failed to index calendar data into RAG"),
        }
    });
}

/// What changed on a task, oldest first, and who changed it: the History of its sheet.
/// Empty while tasks are kept in the calendar file (the app database could not be opened).
#[tauri::command]
pub async fn task_history(
    app: AppHandle,
    task_id: String,
) -> Result<Vec<crate::task_db::TaskChange>, String> {
    let store = store(&app)?;
    tokio::task::spawn_blocking(move || match store.task_db() {
        Some(db) => db.history(&task_id),
        None => Ok(Vec::new()),
    })
    .await
    .map_err(|e| e.to_string())?
}

/// A workspace's issue key and the id its next task will be given.
#[derive(Debug, Clone, serde::Serialize)]
pub struct IssueKeyInfo {
    /// The key its tasks are numbered under (`THE` of `THE-12`).
    pub key: String,
    /// The id of its next task (`THE-14`).
    pub next: String,
}

/// The key a workspace's tasks are numbered under, and the id its next task will be given.
#[tauri::command]
pub async fn task_issue_key_get(
    app: AppHandle,
    workspace_id: String,
) -> Result<IssueKeyInfo, String> {
    let db = task_db_of(&app)?;
    let (key, next) = tokio::task::spawn_blocking(move || db.next_issue_id(Some(&workspace_id)))
        .await
        .map_err(|e| e.to_string())??;
    Ok(IssueKeyInfo { key, next })
}

/// Changes the key a workspace's new tasks are numbered under; tasks numbered already
/// keep their ids. Returns the key as stored.
#[tauri::command]
pub async fn task_issue_key_set(
    app: AppHandle,
    workspace_id: String,
    key: String,
) -> Result<String, String> {
    let db = task_db_of(&app)?;
    tokio::task::spawn_blocking(move || db.set_issue_key(&workspace_id, &key))
        .await
        .map_err(|e| e.to_string())?
}

/// Links a task to another (`blocks`, `relates`, `duplicate_of`): a block that would make
/// a task wait for itself is refused, naming the chain.
#[tauri::command]
pub async fn task_link(
    app: AppHandle,
    task_id: String,
    kind: String,
    target: String,
) -> Result<(), String> {
    if !matches!(kind.as_str(), "blocks" | "relates" | "duplicate_of") {
        return Err(format!(
            "A task links as blocks, relates or duplicate_of, not {kind:?}."
        ));
    }
    let db = task_db_of(&app)?;
    tokio::task::spawn_blocking(move || {
        db.link(&task_id, &kind, &target, &crate::task_db::Actor::user())
    })
    .await
    .map_err(|e| e.to_string())??;
    emit_changed(&app);
    Ok(())
}

/// Deletes a project. Its tasks stay in their workspace without a project. Returns how
/// many tasks it had.
#[tauri::command]
pub async fn task_project_delete(app: AppHandle, project_id: String) -> Result<usize, String> {
    let db = task_db_of(&app)?;
    let removed = tokio::task::spawn_blocking(move || {
        db.delete_project(&project_id, &crate::task_db::Actor::user())
    })
    .await
    .map_err(|e| e.to_string())??;
    emit_changed(&app);
    Ok(removed)
}

fn task_db_of(app: &AppHandle) -> Result<std::sync::Arc<crate::task_db::TaskDb>, String> {
    store(app)?.task_db().cloned().ok_or_else(|| {
        "Task ids need the app database (shodh.db), which could not be opened.".to_string()
    })
}

/// Tells open views that tasks, projects or links changed.
fn emit_changed(app: &AppHandle) {
    if let Err(e) = app.emit(CALENDAR_CHANGED_EVENT, ()) {
        tracing::warn!(error = %e, "could not emit {}", CALENDAR_CHANGED_EVENT);
    }
}

/// The projects of a workspace (every workspace's when none is given), archived ones too,
/// each with its tasks counted by status, so its progress is counted, never stored.
#[tauri::command]
pub async fn task_projects_list(
    app: AppHandle,
    workspace_id: Option<String>,
) -> Result<Vec<crate::task_db::ProjectSummary>, String> {
    let db = task_db_of(&app)?;
    tokio::task::spawn_blocking(move || db.projects(workspace_id.as_deref()))
        .await
        .map_err(|e| e.to_string())?
}

/// Makes a project in a workspace. Refused when the workspace has one of that name.
#[tauri::command]
pub async fn task_project_create(
    app: AppHandle,
    workspaces: State<'_, WorkspaceState>,
    workspace_id: String,
    name: String,
) -> Result<crate::task_db::ProjectSummary, String> {
    if workspace_id.trim().is_empty() {
        return Err("A project is made in a workspace.".to_string());
    }
    check_workspace(&workspaces, Some(&workspace_id)).await?;
    let db = task_db_of(&app)?;
    let made = tokio::task::spawn_blocking(move || {
        db.create_project(&workspace_id, &name, &crate::task_db::Actor::user())
    })
    .await
    .map_err(|e| e.to_string())??;
    emit_changed(&app);
    tracing::info!(project_id = %made.id, "Created project");
    Ok(made)
}

/// Changes a project: its name, description, status, lead, target date, or archives or
/// restores it. `clear` names the optional fields to empty (`lead`, `target_date`). A new
/// name is given to its tasks, which are indexed again under it.
#[tauri::command]
#[allow(clippy::too_many_arguments)] // Tauri passes each field as its own argument.
pub async fn task_project_update(
    app: AppHandle,
    project_id: String,
    name: Option<String>,
    description: Option<String>,
    status: Option<String>,
    lead: Option<crate::calendar_store::Owner>,
    target_date: Option<String>,
    archived: Option<bool>,
    clear: Option<Vec<String>>,
) -> Result<crate::task_db::ProjectSummary, String> {
    let clear = clear.unwrap_or_default();
    for field in &clear {
        if !matches!(field.as_str(), "lead" | "target_date") {
            return Err(format!(
                "`{field}` cannot be cleared on a project; clearable fields: lead, target_date"
            ));
        }
    }
    let cleared = |field: &str| clear.iter().any(|c| c == field);
    if (cleared("lead") && lead.is_some()) || (cleared("target_date") && target_date.is_some()) {
        return Err("A field is both set and cleared in the same update".to_string());
    }
    let renamed = name.is_some();
    let patch = crate::task_db::ProjectPatch {
        name,
        description,
        status,
        lead: if cleared("lead") {
            Some(None)
        } else {
            lead.map(Some)
        },
        target_date: if cleared("target_date") {
            Some(None)
        } else {
            target_date.map(Some)
        },
        archived,
    };
    let db = task_db_of(&app)?;
    let (updated, tasks) = tokio::task::spawn_blocking(move || {
        let updated = db.update_project(&project_id, &patch, &crate::task_db::Actor::user())?;
        let tasks = if renamed {
            db.project_task_ids(&project_id)?
        } else {
            Vec::new()
        };
        Ok::<_, String>((updated, tasks))
    })
    .await
    .map_err(|e| e.to_string())??;
    // The index entry is brought up to the task as stored when its turn comes (a task
    // still stored is indexed again, not removed): only its id is read from the change.
    for id in tasks {
        spawn_reindex(&app, &CalendarChange::TaskRemoved(id));
    }
    emit_changed(&app);
    Ok(updated)
}

/// A project's History: its own changes and those of its tasks, newest first, each with
/// who made it.
#[tauri::command]
pub async fn task_project_history(
    app: AppHandle,
    project_id: String,
) -> Result<Vec<crate::task_db::ProjectChange>, String> {
    let db = task_db_of(&app)?;
    tokio::task::spawn_blocking(move || db.project_history(&project_id))
        .await
        .map_err(|e| e.to_string())?
}

/// The links between tasks (blocks, relates, duplicate of): a task's in both directions,
/// or every one when no task is given, each with both tasks' ids and titles.
#[tauri::command]
pub async fn task_links(
    app: AppHandle,
    task_id: Option<String>,
) -> Result<Vec<crate::task_db::TaskLinkView>, String> {
    let db = task_db_of(&app)?;
    tokio::task::spawn_blocking(move || db.links(task_id.as_deref()))
        .await
        .map_err(|e| e.to_string())?
}

/// Removes a link `task_link` made.
#[tauri::command]
pub async fn task_unlink(
    app: AppHandle,
    task_id: String,
    kind: String,
    target: String,
) -> Result<(), String> {
    if !crate::task_db::TASK_LINK_KINDS.contains(&kind.as_str()) {
        return Err(format!(
            "A task links as blocks, relates or duplicate_of, not {kind:?}."
        ));
    }
    let db = task_db_of(&app)?;
    tokio::task::spawn_blocking(move || {
        db.unlink(&task_id, &kind, &target, &crate::task_db::Actor::user())
    })
    .await
    .map_err(|e| e.to_string())??;
    emit_changed(&app);
    Ok(())
}

/// Every label, with its colour, for the label picker.
#[tauri::command]
pub async fn task_labels(app: AppHandle) -> Result<Vec<crate::task_db::LabelDef>, String> {
    let db = task_db_of(&app)?;
    tokio::task::spawn_blocking(move || db.labels())
        .await
        .map_err(|e| e.to_string())?
}
