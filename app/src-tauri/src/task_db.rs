//! Tasks in `shodh.db` (migration 24): where [`crate::calendar_store::CalendarStore`] keeps
//! its tasks when the app gives it the database ([`use_database`]). Events stay in the
//! calendar file.
//!
//! - **The same model.** [`crate::calendar_store::CalendarData`] keeps every rule; a save
//!   ([`TaskDb::save`]) writes, in one transaction, the tasks a change touched, and one
//!   `task_change` row per field it changed, with who changed it ([`Actor`]).
//! - **Issue ids.** A task is numbered under its workspace's key when it is first stored
//!   (`THE-12`; `TASK-12` without a workspace) and keeps that id. A workspace's key is
//!   made from its name ([`key_from_name`]) and can be changed ([`TaskDb::set_issue_key`]);
//!   numbers are never reused.
//! - **Projects and labels.** A task's project name in a workspace is that workspace's
//!   project of that name (made when first named). Tags are shared labels, each with a
//!   colour, kept in the task's order.
//! - **The import** ([`TaskDb::import`]): the tasks of the calendar file, keeping their
//!   ids, in their order; a task already stored keeps the newer of the two.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use chrono::Utc;
use rusqlite::{params, OptionalExtension, Transaction};
use serde::Serialize;
use serde_json::{json, Value};
use shodh_rag::audit::{open_shared_connection, AuditKey, SharedConnection};

use crate::calendar_store::{Owner, OwnerKind, SubTask, TodoItem};
use crate::review::FindingMove;

/// The key of tasks with no workspace.
pub const NO_WORKSPACE_KEY: &str = "TASK";
/// Longest issue key.
pub const MAX_KEY_CHARS: usize = 5;
/// The colours labels are given, in turn by name.
const LABEL_COLORS: [&str; 8] = [
    "#5e6ad2", "#26b5ce", "#4cb782", "#f2c94c", "#f2994a", "#eb5757", "#bb87fc", "#95a2b3",
];

/// What the reference of a change made from the daily review starts with, before its run.
pub const REVIEW_REF: &str = "review:";

/// What is written together with a change of tasks, or not at all: a link made or removed,
/// or a suggestion of the daily review decided. A `blocks` link is made with
/// [`TaskDb::link`] instead, which looks for a circle first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SaveEdit {
    Link {
        task_id: String,
        kind: &'static str,
        target: String,
    },
    Unlink {
        task_id: String,
        kind: &'static str,
        target: String,
    },
    /// Refuses the whole change when the suggestion was decided otherwise meanwhile.
    Finding(FindingMove),
}

/// Who made a change of a task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Actor {
    kind: &'static str,
    reference: Option<String>,
    reason: Option<String>,
}

impl Actor {
    /// The user, in the app.
    pub fn user() -> Self {
        Self::of("user", None)
    }
    /// The assistant, in the conversation `reference` names.
    pub fn agent(reference: Option<String>) -> Self {
        Self::of("agent", reference)
    }
    /// An automation or a repeating task's run.
    pub fn automation(reference: Option<String>) -> Self {
        Self::of("automation", reference)
    }
    /// The user, on a paired phone (`reference`: the phone's name as paired).
    pub fn phone(reference: Option<String>) -> Self {
        Self::of("phone", reference)
    }
    /// The user, applying what the daily review `run_id` suggested.
    pub fn user_from_review(run_id: &str) -> Self {
        Self::of("user", Some(format!("{REVIEW_REF}{run_id}")))
    }
    /// The app itself (a reminder that rang, a deleted workspace).
    pub fn system() -> Self {
        Self::of("system", None)
    }
    fn import() -> Self {
        Self::of("import", None)
    }
    fn of(kind: &'static str, reference: Option<String>) -> Self {
        Self {
            kind,
            reference,
            reason: None,
        }
    }
    /// The same actor, giving `reason` for the change.
    pub fn because(mut self, reason: impl Into<String>) -> Self {
        self.reason = Some(reason.into());
        self
    }
}

/// One recorded change of a task.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskChange {
    pub at: String,
    pub actor: String,
    pub actor_ref: Option<String>,
    pub field: String,
    pub before: Value,
    pub after: Value,
    pub reason: Option<String>,
}

/// The tasks of `shodh.db`.
pub struct TaskDb {
    conn: SharedConnection,
}

impl std::fmt::Debug for TaskDb {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TaskDb").finish_non_exhaustive()
    }
}

static DATABASES: OnceLock<Mutex<HashMap<PathBuf, Arc<TaskDb>>>> = OnceLock::new();

fn databases() -> std::sync::MutexGuard<'static, HashMap<PathBuf, Arc<TaskDb>>> {
    DATABASES
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// From now on the calendar of `data_dir` keeps its tasks in `db`.
pub fn use_database(data_dir: &Path, db: Arc<TaskDb>) {
    databases().insert(data_dir.to_path_buf(), db);
}

/// The task database the calendar of `data_dir` uses, if the app gave it one.
pub fn database_of(data_dir: &Path) -> Option<Arc<TaskDb>> {
    databases().get(data_dir).cloned()
}

fn now() -> String {
    Utc::now().to_rfc3339()
}

fn db_error(e: impl std::fmt::Display) -> String {
    format!("the tasks database: {e}")
}

/// A workspace's issue key made from its name: the initials of its first three words, or
/// the first three letters of one word, in capitals (*Thesis* -> `THE`, *Reading group* ->
/// `RG`). `TASK` when the name has no letters.
pub fn key_from_name(name: &str) -> String {
    let words: Vec<String> = name
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| w.chars().next().is_some_and(|c| c.is_ascii_alphabetic()))
        .map(|w| w.to_ascii_uppercase())
        .collect();
    let key: String = match words.as_slice() {
        [] => String::new(),
        [one] => one.chars().take(3).collect(),
        many => many
            .iter()
            .take(3)
            .filter_map(|w| w.chars().next())
            .collect(),
    };
    if key.is_empty() {
        NO_WORKSPACE_KEY.to_string()
    } else {
        key
    }
}

/// An issue key as given: 2 to 5 capital letters or digits, starting with a letter.
pub fn check_key(key: &str) -> Result<String, String> {
    let key = key.trim().to_ascii_uppercase();
    let fits = (2..=MAX_KEY_CHARS).contains(&key.chars().count())
        && key.chars().next().is_some_and(|c| c.is_ascii_uppercase())
        && key
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit());
    if !fits {
        return Err(format!(
            "An issue key is 2 to {MAX_KEY_CHARS} letters or digits, starting with a letter, not {key:?}."
        ));
    }
    if key == NO_WORKSPACE_KEY {
        return Err(format!(
            "{NO_WORKSPACE_KEY} is the key of tasks without a workspace."
        ));
    }
    Ok(key)
}

/// A stored `provenance_json`: `None` for the empty object every other task has.
fn provenance_of(stored: &str) -> Option<Value> {
    match serde_json::from_str::<Value>(stored) {
        Ok(Value::Object(map)) if map.is_empty() => None,
        Ok(value @ Value::Object(_)) => Some(value),
        _ => None,
    }
}

fn label_color(name: &str) -> &'static str {
    let sum: usize = name.bytes().map(usize::from).sum();
    LABEL_COLORS[sum % LABEL_COLORS.len()]
}

const TASK_COLS: &str = "id, issue_key, number, title, description, status, priority, due, \
     reminder, reminder_fired_at, snoozed_until, owner_kind, owner_ref, workspace_id, \
     project_id, project_name, parent_id, subtasks_json, source, source_ref, created_at, \
     updated_at, completed_at, provenance_json";

/// What a save records of a task: the fields people change, by name, as `FieldChange`
/// names them.
fn recorded(task: &TodoItem) -> Vec<(&'static str, Value)> {
    vec![
        ("title", json!(task.title)),
        ("notes", json!(task.description)),
        ("due", json!(task.due_date)),
        ("priority", json!(task.priority)),
        ("status", json!(task.status)),
        ("tags", json!(task.tags)),
        ("project", json!(task.project)),
        ("workspace", json!(task.workspace_id)),
        ("reminder", json!(task.reminder)),
        (
            "subtasks",
            json!(task
                .subtasks
                .iter()
                .map(|s| json!({ "title": s.title, "completed": s.completed }))
                .collect::<Vec<_>>()),
        ),
        ("parent", json!(task.parent_id)),
        ("owner", json!(task.owner)),
    ]
}

fn record(
    tx: &Transaction<'_>,
    task_id: &str,
    actor: &Actor,
    field: &str,
    before: &Value,
    after: &Value,
    at: &str,
) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT INTO task_change (task_id, at, actor, actor_ref, field, before_json, after_json, reason)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            task_id,
            at,
            actor.kind,
            actor.reference,
            field,
            before.to_string(),
            after.to_string(),
            actor.reason
        ],
    )?;
    Ok(())
}

/// Links two tasks, recording it on `task_id`.
fn add_link(
    tx: &Transaction<'_>,
    task_id: &str,
    kind: &str,
    target: &str,
    actor: &Actor,
    at: &str,
) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT OR IGNORE INTO task_link (task_id, kind, target, created_at, created_by)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![task_id, kind, target, at, actor.kind],
    )?;
    record(
        tx,
        task_id,
        actor,
        "link",
        &Value::Null,
        &json!({ "kind": kind, "target": target }),
        at,
    )
}

/// Removes a link, recording it on `task_id`; refused when there is none.
fn remove_link(
    tx: &Transaction<'_>,
    task_id: &str,
    kind: &str,
    target: &str,
    actor: &Actor,
    at: &str,
) -> Result<(), WriteError> {
    let removed = tx.execute(
        "DELETE FROM task_link WHERE task_id = ?1 AND kind = ?2 AND target = ?3",
        params![task_id, kind, target],
    )?;
    if removed == 0 {
        return Err(WriteError::Refused(
            "Those tasks are not linked that way.".to_string(),
        ));
    }
    record(
        tx,
        task_id,
        actor,
        "unlink",
        &json!({ "kind": kind, "target": target }),
        &Value::Null,
        at,
    )?;
    Ok(())
}

impl TaskDb {
    /// Opens the tasks of `shodh.db` at `path`, applying pending migrations.
    pub fn open(path: &Path, key: Option<&AuditKey>) -> Result<Self, String> {
        Ok(Self {
            conn: open_shared_connection(path, key).map_err(db_error)?,
        })
    }

    /// The connection, for the tables that hang on the tasks (the daily review's).
    pub(crate) fn connection(&self) -> &SharedConnection {
        &self.conn
    }

    /// Every task, in the calendar's order.
    pub fn load(&self) -> Result<Vec<TodoItem>, String> {
        let conn = self.conn.read().map_err(db_error)?;
        let mut labels: HashMap<String, Vec<String>> = HashMap::new();
        {
            let mut stmt = conn
                .prepare(
                    "SELECT l.task_id, d.name FROM task_label l JOIN task_label_def d
                       ON d.id = l.label_id ORDER BY l.task_id, l.position",
                )
                .map_err(db_error)?;
            let rows = stmt
                .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
                .map_err(db_error)?;
            for row in rows {
                let (task, name) = row.map_err(db_error)?;
                labels.entry(task).or_default().push(name);
            }
        }
        let mut stmt = conn
            .prepare(&format!(
                "SELECT {TASK_COLS} FROM task ORDER BY position, created_at, id"
            ))
            .map_err(db_error)?;
        let rows = stmt
            .query_map([], |r| {
                let subtasks: String = r.get(17)?;
                let owner_kind: String = r.get(11)?;
                Ok(TodoItem {
                    id: r.get(0)?,
                    key: Some(format!(
                        "{}-{}",
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2)?
                    )),
                    title: r.get(3)?,
                    description: r.get(4)?,
                    status: r.get(5)?,
                    priority: r.get(6)?,
                    due_date: r.get(7)?,
                    reminder: r.get(8)?,
                    reminder_fired_at: r.get(9)?,
                    snoozed_until: r.get(10)?,
                    owner: Owner {
                        kind: OwnerKind::parse(&owner_kind).unwrap_or_default(),
                        reference: r.get(12)?,
                    },
                    workspace_id: r.get(13)?,
                    project_id: r.get(14)?,
                    project: r.get(15)?,
                    parent_id: r.get(16)?,
                    subtasks: serde_json::from_str::<Vec<SubTask>>(&subtasks).unwrap_or_default(),
                    source: r.get(18)?,
                    source_ref: r.get(19)?,
                    created_at: r.get(20)?,
                    updated_at: r.get(21)?,
                    completed_at: r.get(22)?,
                    tags: Vec::new(),
                    provenance: provenance_of(&r.get::<_, String>(23)?),
                })
            })
            .map_err(db_error)?;
        let mut tasks = Vec::new();
        for row in rows {
            let mut task = row.map_err(db_error)?;
            task.tags = labels.remove(&task.id).unwrap_or_default();
            tasks.push(task);
        }
        Ok(tasks)
    }

    /// Writes what a change did: `before` is the calendar's tasks as loaded, `after` as the
    /// change left them. New tasks are numbered, projects and labels are made as named,
    /// and `after` is given the ids and keys it was stored with. `links` are made or removed
    /// with them. One transaction.
    pub fn save(
        &self,
        before: &[TodoItem],
        after: &mut [TodoItem],
        actor: &Actor,
        edits: &[SaveEdit],
    ) -> Result<(), String> {
        let at = now();
        self.conn
            .write(|tx| -> Result<(), WriteError> {
                let kept: HashSet<&str> = after.iter().map(|t| t.id.as_str()).collect();
                for gone in before.iter().filter(|t| !kept.contains(t.id.as_str())) {
                    delete_task(tx, &gone.id)?;
                    record(
                        tx,
                        &gone.id,
                        actor,
                        "deleted",
                        &json!(gone.title),
                        &Value::Null,
                        &at,
                    )?;
                }
                let old: HashMap<&str, (usize, &TodoItem)> = before
                    .iter()
                    .enumerate()
                    .map(|(i, t)| (t.id.as_str(), (i, t)))
                    .collect();
                for (position, task) in after.iter_mut().enumerate() {
                    let previous = old.get(task.id.as_str()).copied();
                    if previous.is_some_and(|(p, t)| p == position && t == &*task) {
                        continue;
                    }
                    store_task(tx, task, position, previous.map(|(_, t)| t), actor, &at)?;
                }
                for edit in edits {
                    match edit {
                        SaveEdit::Link {
                            task_id,
                            kind,
                            target,
                        } => add_link(tx, task_id, kind, target, actor, &at)?,
                        SaveEdit::Unlink {
                            task_id,
                            kind,
                            target,
                        } => remove_link(tx, task_id, kind, target, actor, &at)?,
                        SaveEdit::Finding(finding) => {
                            if !finding.write(tx)? {
                                return Err(WriteError::Refused(
                                    "That suggestion changed meanwhile, so nothing was written."
                                        .to_string(),
                                ));
                            }
                        }
                    }
                }
                Ok(())
            })
            .map_err(String::from)
    }

    /// Imports the tasks of the calendar file, keeping their ids and their order after the
    /// tasks already stored. A task stored already keeps the newer of its two versions; a
    /// task deleted from the database stays deleted unless the file's version is newer
    /// than the deletion (an older copy, such as the calendar's backup read when the file
    /// is damaged, never brings it back). Returns how many were written.
    pub fn import(&self, tasks: &[TodoItem]) -> Result<usize, String> {
        let at = now();
        let actor = Actor::import();
        self.conn
            .write(|tx| -> rusqlite::Result<usize> {
                let mut next: i64 =
                    tx.query_row("SELECT COALESCE(MAX(position) + 1, 0) FROM task", [], |r| {
                        r.get(0)
                    })?;
                let mut written = 0;
                for task in tasks {
                    let stored: Option<(String, i64)> = tx
                        .query_row(
                            "SELECT updated_at, position FROM task WHERE id = ?1",
                            params![task.id],
                            |r| Ok((r.get(0)?, r.get(1)?)),
                        )
                        .optional()?;
                    let mut task = task.clone();
                    task.key = None;
                    task.project_id = None;
                    let position = match &stored {
                        Some((updated, _)) if updated.as_str() >= task.updated_at.as_str() => {
                            continue
                        }
                        Some((_, position)) => *position,
                        None => {
                            // Deleted here since the file's version was saved.
                            let deleted: bool = tx.query_row(
                                "SELECT EXISTS (SELECT 1 FROM task_change WHERE task_id = ?1
                                     AND field = 'deleted' AND at >= ?2)",
                                params![task.id, task.updated_at],
                                |r| r.get(0),
                            )?;
                            if deleted {
                                continue;
                            }
                            let p = next;
                            next += 1;
                            p
                        }
                    };
                    let position = usize::try_from(position).unwrap_or(0);
                    store_task(tx, &mut task, position, None, &actor, &at)?;
                    written += 1;
                }
                Ok(written)
            })
            .map_err(db_error)
    }

    /// The task's recorded changes, oldest first.
    pub fn history(&self, task_id: &str) -> Result<Vec<TaskChange>, String> {
        let conn = self.conn.read().map_err(db_error)?;
        let mut stmt = conn
            .prepare(
                "SELECT at, actor, actor_ref, field, before_json, after_json, reason
                   FROM task_change WHERE task_id = ?1 ORDER BY id",
            )
            .map_err(db_error)?;
        let parse = |text: Option<String>| {
            text.and_then(|t| serde_json::from_str(&t).ok())
                .unwrap_or(Value::Null)
        };
        let rows = stmt
            .query_map(params![task_id], |r| {
                Ok(TaskChange {
                    at: r.get(0)?,
                    actor: r.get(1)?,
                    actor_ref: r.get(2)?,
                    field: r.get(3)?,
                    before: parse(r.get(4)?),
                    after: parse(r.get(5)?),
                    reason: r.get(6)?,
                })
            })
            .map_err(db_error)?;
        rows.collect::<Result<_, _>>().map_err(db_error)
    }

    /// The key of `workspace_id`'s new tasks (made from its name when it has none) and the id its next task will be given
    /// (`THE-14`), without giving it.
    pub fn next_issue_id(&self, workspace_id: Option<&str>) -> Result<(String, String), String> {
        self.conn
            .write(|tx| -> rusqlite::Result<(String, String)> {
                let key = key_for(tx, workspace_id)?;
                let number = peek_number(tx, &key)?;
                let next = format!("{key}-{number}");
                Ok((key, next))
            })
            .map_err(db_error)
    }

    /// Changes the key of `workspace_id`'s new tasks. Tasks numbered already keep their
    /// ids. Refused when another workspace has that key.
    pub fn set_issue_key(&self, workspace_id: &str, key: &str) -> Result<String, String> {
        let key = check_key(key)?;
        let taken: Option<String> = {
            let conn = self.conn.read().map_err(db_error)?;
            conn.query_row(
                "SELECT workspace_id FROM task_issue_key WHERE issue_key = ?1",
                params![key],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_error)?
        };
        if taken.as_deref().is_some_and(|w| w != workspace_id) {
            return Err(format!("Another workspace's tasks are numbered {key}-…"));
        }
        self.conn
            .write(|tx| {
                tx.execute(
                    "INSERT INTO task_issue_key (workspace_id, issue_key) VALUES (?1, ?2)
                     ON CONFLICT (workspace_id) DO UPDATE SET issue_key = ?2",
                    params![workspace_id, key],
                )
            })
            .map_err(db_error)?;
        Ok(key)
    }

    /// Links `task_id` to `target` (`blocks`, `relates`, `duplicate_of`, …). A `blocks`
    /// link that would make a task wait for itself is refused, naming the chain.
    pub fn link(
        &self,
        task_id: &str,
        kind: &str,
        target: &str,
        actor: &Actor,
    ) -> Result<(), String> {
        self.check_link(task_id, kind, target)?;
        let at = now();
        self.conn
            .write(|tx| add_link(tx, task_id, kind, target, actor, &at))
            .map_err(db_error)
    }

    /// Whether [`Self::link`] would make the link: refused for a task linked to itself and
    /// for a `blocks` link that would make a task wait for itself (the refusal names the
    /// chain, by title). Changes nothing, so a preview gives the same refusal as the write.
    pub fn check_link(&self, task_id: &str, kind: &str, target: &str) -> Result<(), String> {
        if task_id == target {
            return Err("A task cannot be linked to itself.".to_string());
        }
        if kind != "blocks" {
            return Ok(());
        }
        let Some(chain) = self.blocking_chain(target, task_id)? else {
            return Ok(());
        };
        let titles: HashMap<String, String> =
            self.load()?.into_iter().map(|t| (t.id, t.title)).collect();
        let title = |id: &str| titles.get(id).cloned().unwrap_or_else(|| id.to_string());
        let mut names: Vec<String> = vec![title(task_id)];
        names.extend(chain.iter().map(|id| title(id)));
        Err(format!(
            "That would make {} wait for itself ({}).",
            title(task_id),
            names.join(" -> ")
        ))
    }

    /// The tasks `from` blocks, followed until `to` (`from`, …, `to`), if `from` waits on
    /// a chain that reaches `to`.
    fn blocking_chain(&self, from: &str, to: &str) -> Result<Option<Vec<String>>, String> {
        let conn = self.conn.read().map_err(db_error)?;
        let mut stmt = conn
            .prepare("SELECT task_id, target FROM task_link WHERE kind = 'blocks'")
            .map_err(db_error)?;
        let edges: Vec<(String, String)> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(db_error)?
            .collect::<Result<_, _>>()
            .map_err(db_error)?;
        let mut stack: Vec<Vec<String>> = vec![vec![from.to_string()]];
        let mut seen: HashSet<String> = HashSet::new();
        while let Some(path) = stack.pop() {
            let last = path.last().cloned().unwrap_or_default();
            if last == to {
                return Ok(Some(path));
            }
            if !seen.insert(last.clone()) {
                continue;
            }
            for (_, next) in edges.iter().filter(|(a, _)| *a == last) {
                let mut longer = path.clone();
                longer.push(next.clone());
                stack.push(longer);
            }
        }
        Ok(None)
    }

    /// Deletes a project. Its tasks stay in their workspace with no project, each with a
    /// recorded change. Returns how many tasks it had.
    pub fn delete_project(&self, project_id: &str, actor: &Actor) -> Result<usize, String> {
        let at = now();
        let actor = actor.clone().because("project deleted");
        self.conn
            .write(|tx| -> rusqlite::Result<usize> {
                let mut stmt =
                    tx.prepare("SELECT id, project_name FROM task WHERE project_id = ?1")?;
                let tasks: Vec<(String, Option<String>)> = stmt
                    .query_map(params![project_id], |r| Ok((r.get(0)?, r.get(1)?)))?
                    .collect::<Result<_, _>>()?;
                drop(stmt);
                for (id, name) in &tasks {
                    tx.execute(
                        "UPDATE task SET project_id = NULL, project_name = NULL, updated_at = ?2
                          WHERE id = ?1",
                        params![id, at],
                    )?;
                    record(tx, id, &actor, "project", &json!(name), &Value::Null, &at)?;
                }
                tx.execute(
                    "DELETE FROM task_project WHERE id = ?1",
                    params![project_id],
                )?;
                Ok(tasks.len())
            })
            .map_err(db_error)
    }

    /// Deletes the projects of a deleted workspace (its tasks have left it already).
    pub fn delete_workspace_projects(&self, workspace_id: &str) -> Result<usize, String> {
        self.conn
            .write(|tx| {
                tx.execute(
                    "DELETE FROM task_project WHERE workspace_id = ?1",
                    params![workspace_id],
                )
            })
            .map_err(db_error)
    }
}

/// The key `workspace_id`'s new tasks are numbered under, made and kept on first use.
fn key_for(tx: &Transaction<'_>, workspace_id: Option<&str>) -> rusqlite::Result<String> {
    let Some(workspace_id) = workspace_id else {
        return Ok(NO_WORKSPACE_KEY.to_string());
    };
    let known: Option<String> = tx
        .query_row(
            "SELECT issue_key FROM task_issue_key WHERE workspace_id = ?1",
            params![workspace_id],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(key) = known {
        return Ok(key);
    }
    let name: Option<String> = tx
        .query_row(
            "SELECT name FROM workspaces WHERE id = ?1",
            params![workspace_id],
            |r| r.get(0),
        )
        .optional()?;
    let base = key_from_name(name.as_deref().unwrap_or(""));
    let base = if base == NO_WORKSPACE_KEY {
        "WS".to_string()
    } else {
        base
    };
    let mut key = base.clone();
    let mut n = 2;
    loop {
        let taken: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM task_issue_key WHERE issue_key = ?1)",
            params![key],
            |r| r.get(0),
        )?;
        if !taken {
            break;
        }
        key = format!("{}{n}", &base[..base.len().min(MAX_KEY_CHARS - 1)]);
        n += 1;
    }
    tx.execute(
        "INSERT INTO task_issue_key (workspace_id, issue_key) VALUES (?1, ?2)",
        params![workspace_id, key],
    )?;
    Ok(key)
}

/// The number the next task under `key` will be given, not yet given.
fn peek_number(tx: &Transaction<'_>, key: &str) -> rusqlite::Result<i64> {
    let used: i64 = tx.query_row(
        "SELECT COALESCE(MAX(number), 0) FROM task WHERE issue_key = ?1",
        params![key],
        |r| r.get(0),
    )?;
    let counted: Option<i64> = tx
        .query_row(
            "SELECT next FROM issue_counter WHERE issue_key = ?1",
            params![key],
            |r| r.get(0),
        )
        .optional()?;
    Ok(counted.unwrap_or(1).max(used + 1))
}

/// The next number under `key`: never one given before.
fn next_number(tx: &Transaction<'_>, key: &str) -> rusqlite::Result<i64> {
    let number = peek_number(tx, key)?;
    tx.execute(
        "INSERT INTO issue_counter (issue_key, next) VALUES (?1, ?2)
         ON CONFLICT (issue_key) DO UPDATE SET next = ?2",
        params![key, number + 1],
    )?;
    Ok(number)
}

/// The project named `name` in `workspace_id`, made when it is first named.
fn project_for(
    tx: &Transaction<'_>,
    workspace_id: &str,
    name: &str,
    actor: &Actor,
    at: &str,
) -> rusqlite::Result<String> {
    let found: Option<String> = tx
        .query_row(
            "SELECT id FROM task_project WHERE workspace_id = ?1 AND name = ?2",
            params![workspace_id, name],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(id) = found {
        return Ok(id);
    }
    let id = format!("proj-{}", uuid::Uuid::new_v4());
    tx.execute(
        "INSERT INTO task_project (id, workspace_id, name, created_by, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?5)",
        params![id, workspace_id, name, actor.kind, at],
    )?;
    Ok(id)
}

/// The label named `name`, made with its colour when first used.
fn label_for(tx: &Transaction<'_>, name: &str, at: &str) -> rusqlite::Result<String> {
    let found: Option<String> = tx
        .query_row(
            "SELECT id FROM task_label_def WHERE name = ?1",
            params![name],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(id) = found {
        return Ok(id);
    }
    let id = format!("label-{}", uuid::Uuid::new_v4());
    tx.execute(
        "INSERT INTO task_label_def (id, name, color, created_at) VALUES (?1, ?2, ?3, ?4)",
        params![id, name, label_color(name), at],
    )?;
    Ok(id)
}

fn delete_task(tx: &Transaction<'_>, id: &str) -> rusqlite::Result<()> {
    tx.execute("DELETE FROM task_label WHERE task_id = ?1", params![id])?;
    tx.execute(
        "DELETE FROM task_link WHERE task_id = ?1 OR target = ?1",
        params![id],
    )?;
    tx.execute("DELETE FROM task WHERE id = ?1", params![id])?;
    Ok(())
}

/// Writes `task` at `position` (insert or update), with its project and labels, and
/// records what changed since `previous` (all of it, as created, when there is none).
fn store_task(
    tx: &Transaction<'_>,
    task: &mut TodoItem,
    position: usize,
    previous: Option<&TodoItem>,
    actor: &Actor,
    at: &str,
) -> rusqlite::Result<()> {
    let stored: Option<(String, i64)> = tx
        .query_row(
            "SELECT issue_key, number FROM task WHERE id = ?1",
            params![task.id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let (key, number) = match stored {
        Some(found) => found,
        None => {
            let key = key_for(tx, task.workspace_id.as_deref())?;
            let number = next_number(tx, &key)?;
            (key, number)
        }
    };
    let project_id = match (&task.workspace_id, &task.project) {
        (Some(workspace), Some(name)) => Some(project_for(tx, workspace, name, actor, at)?),
        _ => None,
    };
    let subtasks = serde_json::to_string(&task.subtasks)
        .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
    let position = i64::try_from(position).unwrap_or(i64::MAX);
    tx.execute(
        &format!(
            "INSERT INTO task (position, {TASK_COLS})
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17,
                     ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25)
             ON CONFLICT (id) DO UPDATE SET position = ?1, title = ?5, description = ?6,
                 status = ?7, priority = ?8, due = ?9, reminder = ?10, reminder_fired_at = ?11,
                 snoozed_until = ?12, owner_kind = ?13, owner_ref = ?14, workspace_id = ?15,
                 project_id = ?16, project_name = ?17, parent_id = ?18, subtasks_json = ?19,
                 source = ?20, source_ref = ?21, created_at = ?22, updated_at = ?23,
                 completed_at = ?24"
        ),
        params![
            position,
            task.id,
            key,
            number,
            task.title,
            task.description,
            task.status,
            task.priority,
            task.due_date,
            task.reminder,
            task.reminder_fired_at,
            task.snoozed_until,
            task.owner.kind.as_str(),
            task.owner.reference,
            task.workspace_id,
            project_id,
            task.project,
            task.parent_id,
            subtasks,
            task.source,
            task.source_ref,
            task.created_at,
            task.updated_at,
            task.completed_at,
            // Written with a new task only: the update above leaves it as it was.
            task.provenance
                .as_ref()
                .map_or_else(|| "{}".to_string(), Value::to_string),
        ],
    )?;
    tx.execute(
        "DELETE FROM task_label WHERE task_id = ?1",
        params![task.id],
    )?;
    let mut placed: HashSet<String> = HashSet::new();
    for (i, name) in task.tags.iter().enumerate() {
        let label = label_for(tx, name, at)?;
        if placed.insert(label.clone()) {
            tx.execute(
                "INSERT INTO task_label (task_id, label_id, position) VALUES (?1, ?2, ?3)",
                params![task.id, label, i64::try_from(i).unwrap_or(i64::MAX)],
            )?;
        }
    }
    task.key = Some(format!("{key}-{number}"));
    task.project_id = project_id;
    match previous {
        None => record(
            tx,
            &task.id,
            actor,
            if actor.kind == "import" {
                "imported"
            } else {
                "created"
            },
            &Value::Null,
            &json!(task.title),
            at,
        )?,
        Some(previous) => {
            for ((field, before), (_, after)) in recorded(previous).into_iter().zip(recorded(task))
            {
                if before != after {
                    record(tx, &task.id, actor, field, &before, &after, at)?;
                }
            }
        }
    }
    Ok(())
}

// ── Projects, links and labels, as the issue pages read and change them ──

/// A project's statuses, Linear's six (migration 24's `task_project.status`).
pub const PROJECT_STATUSES: [&str; 6] = [
    "backlog",
    "planned",
    "in_progress",
    "paused",
    "completed",
    "canceled",
];

/// The kinds of link between two tasks the issue page shows.
pub const TASK_LINK_KINDS: [&str; 3] = ["blocks", "relates", "duplicate_of"];

/// A project, with its tasks counted by status: its progress is counted, never stored.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectSummary {
    pub id: String,
    pub workspace_id: String,
    pub name: String,
    pub description: String,
    pub status: String,
    pub lead: Option<Owner>,
    pub target_date: Option<String>,
    pub archived_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    pub counts: std::collections::BTreeMap<String, usize>,
}

/// Changes to a project. `None` keeps a field; `Some(None)` clears an optional one.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ProjectPatch {
    pub name: Option<String>,
    pub description: Option<String>,
    pub status: Option<String>,
    pub lead: Option<Option<Owner>>,
    /// `YYYY-MM-DD`.
    pub target_date: Option<Option<String>>,
    /// Archive (`true`) or restore (`false`).
    pub archived: Option<bool>,
}

/// One change in a project's History: of the project itself (`task_key` absent) or of one
/// of its tasks.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectChange {
    #[serde(flatten)]
    pub change: TaskChange,
    pub task_id: Option<String>,
    pub task_key: Option<String>,
    pub task_title: Option<String>,
}

/// A link between two tasks, with both tasks' ids and titles: `from` blocks, relates to or
/// duplicates `to`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskLinkView {
    pub from: String,
    pub kind: String,
    pub to: String,
    pub from_key: String,
    pub from_title: String,
    pub to_key: String,
    pub to_title: String,
}

/// A shared label and its colour.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LabelDef {
    pub name: String,
    pub color: String,
}

/// A write that may be refused for a reason the user reads.
enum WriteError {
    Db(rusqlite::Error),
    Refused(String),
}

impl From<rusqlite::Error> for WriteError {
    fn from(e: rusqlite::Error) -> Self {
        Self::Db(e)
    }
}

impl From<WriteError> for String {
    fn from(e: WriteError) -> Self {
        match e {
            WriteError::Db(e) => db_error(e),
            WriteError::Refused(reason) => reason,
        }
    }
}

fn check_project_name(name: &str) -> Result<String, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("A project needs a name.".to_string());
    }
    Ok(name.to_string())
}

fn check_target_date(date: &str) -> Result<String, String> {
    let date = date.trim();
    chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d")
        .map(|_| date.to_string())
        .map_err(|_| format!("A target date is written YYYY-MM-DD, not {date:?}."))
}

fn check_lead(lead: &Owner) -> Result<Owner, String> {
    let reference = lead
        .reference
        .as_deref()
        .map(str::trim)
        .filter(|r| !r.is_empty())
        .map(str::to_string);
    match lead.kind {
        OwnerKind::Person if reference.is_none() => Err("A person lead needs a name.".to_string()),
        OwnerKind::Person => Ok(Owner {
            kind: OwnerKind::Person,
            reference,
        }),
        kind => Ok(Owner {
            kind,
            reference: None,
        }),
    }
}

/// A project's changed field, as its History records it: name, before, after.
pub type ProjectFieldChange = (&'static str, Value, Value);

/// `before` with `patch` applied, `at` being now (an archive's time), and the fields that
/// changed. Validates every field first. Pure: [`TaskDb::update_project`] saves what it
/// returns, and the assistant's preview shows the same changes before the user approves.
pub fn apply_project_patch(
    before: &ProjectSummary,
    patch: &ProjectPatch,
    at: &str,
) -> Result<(ProjectSummary, Vec<ProjectFieldChange>), String> {
    let name = patch.name.as_deref().map(check_project_name).transpose()?;
    if let Some(status) = &patch.status {
        if !PROJECT_STATUSES.contains(&status.as_str()) {
            return Err(format!(
                "A project's status is one of {}, not {status:?}.",
                PROJECT_STATUSES.join(", ")
            ));
        }
    }
    let lead = match &patch.lead {
        Some(Some(lead)) => Some(Some(check_lead(lead)?)),
        Some(None) => Some(None),
        None => None,
    };
    let target = match &patch.target_date {
        Some(Some(date)) => Some(Some(check_target_date(date)?)),
        Some(None) => Some(None),
        None => None,
    };
    let mut after = before.clone();
    if let Some(name) = name {
        after.name = name;
    }
    if let Some(description) = &patch.description {
        after.description.clone_from(description);
    }
    if let Some(status) = &patch.status {
        after.status.clone_from(status);
    }
    if let Some(lead) = lead {
        after.lead = lead;
    }
    if let Some(target) = target {
        after.target_date = target;
    }
    match patch.archived {
        Some(true) if before.archived_at.is_none() => after.archived_at = Some(at.to_string()),
        Some(false) => after.archived_at = None,
        _ => {}
    }
    let changes: Vec<ProjectFieldChange> = [
        ("name", json!(before.name), json!(after.name)),
        (
            "description",
            json!(before.description),
            json!(after.description),
        ),
        ("status", json!(before.status), json!(after.status)),
        ("lead", json!(before.lead), json!(after.lead)),
        (
            "target",
            json!(before.target_date),
            json!(after.target_date),
        ),
        (
            "archived",
            json!(before.archived_at.is_some()),
            json!(after.archived_at.is_some()),
        ),
    ]
    .into_iter()
    .filter(|(_, b, a)| b != a)
    .collect();
    Ok((after, changes))
}

const PROJECT_COLS: &str = "id, workspace_id, name, description, status, lead_kind, lead_ref, \
     target_date, archived_at, created_at, updated_at";

fn project_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<ProjectSummary> {
    let lead_kind: Option<String> = r.get(5)?;
    let lead_ref: Option<String> = r.get(6)?;
    Ok(ProjectSummary {
        id: r.get(0)?,
        workspace_id: r.get(1)?,
        name: r.get(2)?,
        description: r.get(3)?,
        status: r.get(4)?,
        lead: lead_kind
            .as_deref()
            .and_then(OwnerKind::parse)
            .map(|kind| Owner {
                kind,
                reference: lead_ref,
            }),
        target_date: r.get(7)?,
        archived_at: r.get(8)?,
        created_at: r.get(9)?,
        updated_at: r.get(10)?,
        counts: std::collections::BTreeMap::new(),
    })
}

fn parse_json(text: Option<String>) -> Value {
    text.and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or(Value::Null)
}

impl TaskDb {
    /// The projects of `workspace_id` (every workspace's when `None`), archived ones too,
    /// each with its tasks counted by status.
    pub fn projects(&self, workspace_id: Option<&str>) -> Result<Vec<ProjectSummary>, String> {
        let conn = self.conn.read().map_err(db_error)?;
        let mut stmt = conn
            .prepare(&format!(
                "SELECT {PROJECT_COLS} FROM task_project
                  WHERE ?1 IS NULL OR workspace_id = ?1
                  ORDER BY workspace_id, position, created_at, id"
            ))
            .map_err(db_error)?;
        let mut projects: Vec<ProjectSummary> = stmt
            .query_map(params![workspace_id], project_row)
            .map_err(db_error)?
            .collect::<Result<_, _>>()
            .map_err(db_error)?;
        let mut counts = conn
            .prepare(
                "SELECT project_id, status, COUNT(*) FROM task
                  WHERE project_id IS NOT NULL GROUP BY project_id, status",
            )
            .map_err(db_error)?;
        let rows = counts
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            })
            .map_err(db_error)?;
        let mut by_project: HashMap<String, Vec<(String, usize)>> = HashMap::new();
        for row in rows {
            let (project, status, n) = row.map_err(db_error)?;
            by_project
                .entry(project)
                .or_default()
                .push((status, usize::try_from(n).unwrap_or(0)));
        }
        for project in &mut projects {
            if let Some(found) = by_project.remove(&project.id) {
                project.counts = found.into_iter().collect();
            }
        }
        Ok(projects)
    }

    /// One project, with its counts.
    pub fn project(&self, project_id: &str) -> Result<ProjectSummary, String> {
        let workspace: Option<String> = {
            let conn = self.conn.read().map_err(db_error)?;
            conn.query_row(
                "SELECT workspace_id FROM task_project WHERE id = ?1",
                params![project_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_error)?
        };
        let workspace = workspace.ok_or_else(|| "That project no longer exists.".to_string())?;
        self.projects(Some(&workspace))?
            .into_iter()
            .find(|p| p.id == project_id)
            .ok_or_else(|| "That project no longer exists.".to_string())
    }

    /// Makes a project named `name` in `workspace_id`. Refused when the workspace has a
    /// project of that name.
    pub fn create_project(
        &self,
        workspace_id: &str,
        name: &str,
        actor: &Actor,
    ) -> Result<ProjectSummary, String> {
        let name = check_project_name(name)?;
        let at = now();
        let id = format!("proj-{}", uuid::Uuid::new_v4());
        self.conn
            .write(|tx| -> Result<(), WriteError> {
                let taken: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM task_project WHERE workspace_id = ?1 AND name = ?2)",
                    params![workspace_id, name],
                    |r| r.get(0),
                )?;
                if taken {
                    return Err(WriteError::Refused(format!(
                        "This workspace has a project named {name} already."
                    )));
                }
                let position: i64 = tx.query_row(
                    "SELECT COALESCE(MAX(position) + 1, 0) FROM task_project WHERE workspace_id = ?1",
                    params![workspace_id],
                    |r| r.get(0),
                )?;
                tx.execute(
                    "INSERT INTO task_project (id, workspace_id, name, position, created_by, created_at, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)",
                    params![id, workspace_id, name, position, actor.kind, at],
                )?;
                record(tx, &id, actor, "created", &Value::Null, &json!(name), &at)?;
                Ok(())
            })
            .map_err(String::from)?;
        self.project(&id)
    }

    /// Changes a project, recording each changed field in its History. A new name is
    /// given to its tasks too, so they stay in it. Returns the project as stored.
    pub fn update_project(
        &self,
        project_id: &str,
        patch: &ProjectPatch,
        actor: &Actor,
    ) -> Result<ProjectSummary, String> {
        let before = self.project(project_id)?;
        let at = now();
        let (after, changes) = apply_project_patch(&before, patch, &at)?;
        if changes.is_empty() {
            return Ok(before);
        }
        self.conn
            .write(|tx| -> Result<(), WriteError> {
                if after.name != before.name {
                    let taken: bool = tx.query_row(
                        "SELECT EXISTS(SELECT 1 FROM task_project
                           WHERE workspace_id = ?1 AND name = ?2 AND id <> ?3)",
                        params![after.workspace_id, after.name, project_id],
                        |r| r.get(0),
                    )?;
                    if taken {
                        return Err(WriteError::Refused(format!(
                            "This workspace has a project named {} already.",
                            after.name
                        )));
                    }
                    // A task's project is found by its name on every save: its tasks take
                    // the new name, or the next save would make the old one again.
                    tx.execute(
                        "UPDATE task SET project_name = ?2 WHERE project_id = ?1",
                        params![project_id, after.name],
                    )?;
                }
                tx.execute(
                    "UPDATE task_project SET name = ?2, description = ?3, status = ?4,
                         lead_kind = ?5, lead_ref = ?6, target_date = ?7, archived_at = ?8,
                         updated_at = ?9
                      WHERE id = ?1",
                    params![
                        project_id,
                        after.name,
                        after.description,
                        after.status,
                        after.lead.as_ref().map(|l| l.kind.as_str()),
                        after.lead.as_ref().and_then(|l| l.reference.clone()),
                        after.target_date,
                        after.archived_at,
                        at
                    ],
                )?;
                for (field, before, after) in &changes {
                    record(tx, project_id, actor, field, before, after, &at)?;
                }
                Ok(())
            })
            .map_err(String::from)?;
        self.project(project_id)
    }

    /// The ids of a project's tasks.
    pub fn project_task_ids(&self, project_id: &str) -> Result<Vec<String>, String> {
        let conn = self.conn.read().map_err(db_error)?;
        let mut stmt = conn
            .prepare("SELECT id FROM task WHERE project_id = ?1 ORDER BY position")
            .map_err(db_error)?;
        let ids = stmt
            .query_map(params![project_id], |r| r.get(0))
            .map_err(db_error)?
            .collect::<Result<_, _>>()
            .map_err(db_error)?;
        Ok(ids)
    }

    /// A project's History: its own changes and its tasks', newest first.
    pub fn project_history(&self, project_id: &str) -> Result<Vec<ProjectChange>, String> {
        let conn = self.conn.read().map_err(db_error)?;
        let mut stmt = conn
            .prepare(
                "SELECT c.at, c.actor, c.actor_ref, c.field, c.before_json, c.after_json, c.reason,
                        c.task_id, t.issue_key, t.number, t.title
                   FROM task_change c LEFT JOIN task t ON t.id = c.task_id
                  WHERE c.task_id = ?1 OR t.project_id = ?1
                  ORDER BY c.id DESC",
            )
            .map_err(db_error)?;
        let rows = stmt
            .query_map(params![project_id], |r| {
                let task_id: String = r.get(7)?;
                let key: Option<String> = r.get(8)?;
                let number: Option<i64> = r.get(9)?;
                let own = task_id == project_id;
                Ok(ProjectChange {
                    change: TaskChange {
                        at: r.get(0)?,
                        actor: r.get(1)?,
                        actor_ref: r.get(2)?,
                        field: r.get(3)?,
                        before: parse_json(r.get(4)?),
                        after: parse_json(r.get(5)?),
                        reason: r.get(6)?,
                    },
                    task_key: key.zip(number).map(|(k, n)| format!("{k}-{n}")),
                    task_title: r.get(10)?,
                    task_id: (!own).then_some(task_id),
                })
            })
            .map_err(db_error)?;
        rows.collect::<Result<_, _>>().map_err(db_error)
    }

    /// The links between tasks the issue page shows (`blocks`, `relates`, `duplicate_of`):
    /// those of `task_id` in both directions, or every one when `None`.
    pub fn links(&self, task_id: Option<&str>) -> Result<Vec<TaskLinkView>, String> {
        let conn = self.conn.read().map_err(db_error)?;
        let mut stmt = conn
            .prepare(
                "SELECT l.task_id, l.kind, l.target, a.issue_key, a.number, a.title,
                        b.issue_key, b.number, b.title
                   FROM task_link l
                   JOIN task a ON a.id = l.task_id
                   JOIN task b ON b.id = l.target
                  WHERE l.kind IN ('blocks', 'relates', 'duplicate_of')
                    AND (?1 IS NULL OR l.task_id = ?1 OR l.target = ?1)
                  ORDER BY l.created_at, l.task_id, l.target",
            )
            .map_err(db_error)?;
        let rows = stmt
            .query_map(params![task_id], |r| {
                Ok(TaskLinkView {
                    from: r.get(0)?,
                    kind: r.get(1)?,
                    to: r.get(2)?,
                    from_key: format!("{}-{}", r.get::<_, String>(3)?, r.get::<_, i64>(4)?),
                    from_title: r.get(5)?,
                    to_key: format!("{}-{}", r.get::<_, String>(6)?, r.get::<_, i64>(7)?),
                    to_title: r.get(8)?,
                })
            })
            .map_err(db_error)?;
        rows.collect::<Result<_, _>>().map_err(db_error)
    }

    /// Removes the link `task_id` -> `target` of `kind`, recording it on `task_id`.
    pub fn unlink(
        &self,
        task_id: &str,
        kind: &str,
        target: &str,
        actor: &Actor,
    ) -> Result<(), String> {
        let at = now();
        self.conn
            .write(|tx| remove_link(tx, task_id, kind, target, actor, &at))
            .map_err(String::from)
    }

    /// Every label, by name, with its colour.
    pub fn labels(&self) -> Result<Vec<LabelDef>, String> {
        let conn = self.conn.read().map_err(db_error)?;
        let mut stmt = conn
            .prepare("SELECT name, color FROM task_label_def ORDER BY name COLLATE NOCASE")
            .map_err(db_error)?;
        let rows = stmt
            .query_map([], |r| {
                Ok(LabelDef {
                    name: r.get(0)?,
                    color: r.get(1)?,
                })
            })
            .map_err(db_error)?;
        rows.collect::<Result<_, _>>().map_err(db_error)
    }
}

// ── Suggestions saved from chat (`chat_proposal`, migration 25) ──────────────

/// What the user did with one of Shodh's suggestions under an answer: `saved` (as a
/// task or a memory, `saved_ref`) or `dismissed`. A suggestion with no row is open.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProposalRow {
    pub run_id: String,
    pub step_id: String,
    pub idx: u32,
    pub conversation_id: String,
    pub message_id: String,
    /// `task`, `decision` or `fact`.
    pub kind: String,
    /// `saved` or `dismissed`.
    pub state: String,
    /// The task's or the memory's id, once saved.
    pub saved_ref: Option<String>,
    pub decided_at: String,
}

const PROPOSAL_COLS: &str =
    "run_id, step_id, idx, conversation_id, message_id, kind, state, saved_ref, decided_at";

fn proposal_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<ProposalRow> {
    Ok(ProposalRow {
        run_id: r.get(0)?,
        step_id: r.get(1)?,
        idx: r.get(2)?,
        conversation_id: r.get(3)?,
        message_id: r.get(4)?,
        kind: r.get(5)?,
        state: r.get(6)?,
        saved_ref: r.get(7)?,
        decided_at: r.get(8)?,
    })
}

impl TaskDb {
    /// What the user did with the suggestions of `conversation_id`, in the order they
    /// were shown.
    pub fn proposals(&self, conversation_id: &str) -> Result<Vec<ProposalRow>, String> {
        let conn = self.conn.read().map_err(db_error)?;
        let mut stmt = conn
            .prepare(&format!(
                "SELECT {PROPOSAL_COLS} FROM chat_proposal WHERE conversation_id = ?1
                  ORDER BY run_id, step_id, idx"
            ))
            .map_err(db_error)?;
        let rows = stmt
            .query_map(params![conversation_id], proposal_row)
            .map_err(db_error)?;
        rows.collect::<Result<_, _>>().map_err(db_error)
    }

    /// What the user did with one suggestion, if anything.
    pub fn proposal(
        &self,
        run_id: &str,
        step_id: &str,
        idx: u32,
    ) -> Result<Option<ProposalRow>, String> {
        let conn = self.conn.read().map_err(db_error)?;
        conn.query_row(
            &format!(
                "SELECT {PROPOSAL_COLS} FROM chat_proposal
                  WHERE run_id = ?1 AND step_id = ?2 AND idx = ?3"
            ),
            params![run_id, step_id, idx],
            proposal_row,
        )
        .optional()
        .map_err(db_error)
    }

    /// Records what the user did with a suggestion, and returns it as stored. A saved
    /// suggestion stays saved: a later dismissal or a second save (another window, a
    /// retry) changes nothing, and the first save's row is returned.
    pub fn decide_proposal(&self, row: &ProposalRow) -> Result<ProposalRow, String> {
        self.conn
            .write(|tx| -> rusqlite::Result<ProposalRow> {
                tx.execute(
                    &format!(
                        "INSERT INTO chat_proposal ({PROPOSAL_COLS})
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                         ON CONFLICT (run_id, step_id, idx) DO UPDATE SET
                             state = excluded.state, saved_ref = excluded.saved_ref,
                             decided_at = excluded.decided_at
                           WHERE chat_proposal.state = 'dismissed'"
                    ),
                    params![
                        row.run_id,
                        row.step_id,
                        row.idx,
                        row.conversation_id,
                        row.message_id,
                        row.kind,
                        row.state,
                        row.saved_ref,
                        row.decided_at
                    ],
                )?;
                tx.query_row(
                    &format!(
                        "SELECT {PROPOSAL_COLS} FROM chat_proposal
                          WHERE run_id = ?1 AND step_id = ?2 AND idx = ?3"
                    ),
                    params![row.run_id, row.step_id, row.idx],
                    proposal_row,
                )
            })
            .map_err(db_error)
    }

    /// Brings a dismissed suggestion back (open again). A saved one stays saved. True
    /// when it was dismissed.
    pub fn undismiss_proposal(
        &self,
        run_id: &str,
        step_id: &str,
        idx: u32,
    ) -> Result<bool, String> {
        self.conn
            .write(|tx| {
                tx.execute(
                    "DELETE FROM chat_proposal
                      WHERE run_id = ?1 AND step_id = ?2 AND idx = ?3 AND state = 'dismissed'",
                    params![run_id, step_id, idx],
                )
            })
            .map(|n| n > 0)
            .map_err(db_error)
    }

    /// Forgets what the user did with a deleted conversation's suggestions (the tasks and
    /// memories saved from it stay). Returns how many rows went.
    pub fn delete_conversation_proposals(&self, conversation_id: &str) -> Result<usize, String> {
        self.conn
            .write(|tx| {
                tx.execute(
                    "DELETE FROM chat_proposal WHERE conversation_id = ?1",
                    params![conversation_id],
                )
            })
            .map_err(db_error)
    }
}

#[cfg(test)]
#[path = "task_db_tests.rs"]
mod tests;
