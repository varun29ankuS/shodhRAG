use std::path::Path;
use std::sync::Arc;

use super::*;
use crate::calendar_store::{CalendarData, CalendarStore, NewTask, TaskPatch, PRE_TASKS_FILE};
use shodh_rag::workspaces::{NewWorkspace, WorkspaceAuthor, WorkspaceStore};

/// The calendar file of an older version: every kind of task it held.
const BEFORE: &str = include_str!("../tests/fixtures/calendar_data_before_tasks_db.json");

struct Env {
    dir: tempfile::TempDir,
    db: Arc<TaskDb>,
}

impl Env {
    fn store(&self) -> CalendarStore {
        CalendarStore::with_tasks(self.dir.path(), self.db.clone())
    }
    fn file(&self) -> std::path::PathBuf {
        self.dir.path().join(crate::calendar_store::CALENDAR_FILE)
    }
}

fn database(dir: &Path) -> Arc<TaskDb> {
    let path = dir.join("shodh.db");
    let workspaces = WorkspaceStore::open(&path, None).unwrap();
    workspaces
        .create_with_id(
            "ws-thesis",
            &NewWorkspace {
                name: "Thesis".into(),
                description: String::new(),
                template: None,
                icon: None,
                color: None,
                instructions: None,
            },
            WorkspaceAuthor::User,
        )
        .unwrap();
    Arc::new(TaskDb::open(&path, None).unwrap())
}

/// A profile with the older version's calendar file and the app database.
fn env_with_file() -> Env {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join(crate::calendar_store::CALENDAR_FILE),
        BEFORE,
    )
    .unwrap();
    let db = database(dir.path());
    Env { dir, db }
}

fn without_stored_ids(mut tasks: Vec<TodoItem>) -> Vec<TodoItem> {
    for task in &mut tasks {
        task.key = None;
        task.project_id = None;
    }
    tasks
}

#[test]
fn every_task_moves_to_the_database_with_the_same_meaning() {
    let e = env_with_file();
    let old: CalendarData = serde_json::from_str(BEFORE).unwrap();
    let data = e.store().load().unwrap();
    // Every field of every task, in their order: ids, tags (now labels), checklists,
    // reminders fired and snoozed, a repeat's copy, an old status and an unreadable
    // reminder kept as written, a project name without a workspace kept as the name.
    assert_eq!(without_stored_ids(data.tasks.clone()), old.tasks);
    assert_eq!(data.events, old.events, "events stay");
    // Numbered under their workspace's key, in their order.
    let keys: Vec<&str> = data.tasks.iter().filter_map(|t| t.key.as_deref()).collect();
    assert_eq!(keys, ["THE-1", "TASK-1", "THE-2", "TASK-2"]);
    // The workspace's project name is now its project.
    assert!(data.tasks[0].project_id.is_some());
    assert_eq!(
        data.tasks[1].project_id, None,
        "no workspace, no project entity"
    );
    // The tasks left the file only once stored; the original is kept.
    let left: CalendarData =
        serde_json::from_str(&std::fs::read_to_string(e.file()).unwrap()).unwrap();
    assert!(left.tasks.is_empty());
    assert_eq!(left.events, old.events);
    assert_eq!(
        std::fs::read_to_string(e.dir.path().join(PRE_TASKS_FILE)).unwrap(),
        BEFORE
    );
    // Each import is in the task's history.
    let history = e.db.history(&old.tasks[0].id).unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].actor, "import");
    assert_eq!(history[0].field, "imported");
    // Read again: the same tasks, the same keys.
    let again = e.store().load().unwrap();
    assert_eq!(again.tasks, data.tasks);
}

#[test]
fn a_crash_between_the_import_and_the_file_rewrite_makes_no_second_copy() {
    let e = env_with_file();
    let old: CalendarData = serde_json::from_str(BEFORE).unwrap();
    // The import committed, then the app stopped before the file was rewritten.
    e.db.import(&old.tasks).unwrap();
    let data = e.store().load().unwrap();
    assert_eq!(data.tasks.len(), old.tasks.len(), "no duplicates");
    assert_eq!(without_stored_ids(data.tasks), old.tasks);
    let left: CalendarData =
        serde_json::from_str(&std::fs::read_to_string(e.file()).unwrap()).unwrap();
    assert!(left.tasks.is_empty(), "the rewrite is finished");
}

#[test]
fn a_task_edited_in_the_file_meanwhile_keeps_its_newer_version() {
    let e = env_with_file();
    let mut old: CalendarData = serde_json::from_str(BEFORE).unwrap();
    e.db.import(&old.tasks).unwrap();
    // The database could not be opened for a while: the task was changed in the file.
    old.tasks[1].title = "Pay rent and deposit".into();
    old.tasks[1].updated_at = "2026-11-25T08:00:00+00:00".into();
    std::fs::write(e.file(), serde_json::to_string(&old).unwrap()).unwrap();
    let data = e.store().load().unwrap();
    assert_eq!(data.tasks[1].title, "Pay rent and deposit");
    assert_eq!(data.tasks[1].key.as_deref(), Some("TASK-1"), "the same id");
}

#[test]
fn a_task_deleted_since_the_move_stays_deleted_when_the_backup_is_read() {
    let e = env_with_file();
    let old: CalendarData = serde_json::from_str(BEFORE).unwrap();
    let store = e.store();
    store.load().unwrap();
    // The move rewrote the file, so its backup is the file as the older version left
    // it, tasks included, until an event changes.
    let backup = crate::durable_file::backup_path(&e.file());
    let kept: CalendarData =
        serde_json::from_str(&std::fs::read_to_string(&backup).unwrap()).unwrap();
    assert_eq!(kept.tasks, old.tasks);
    let gone = old.tasks[1].id.clone();
    store.update(|d| d.delete_task(&gone)).unwrap();

    // The calendar file is damaged: the backup is read and its tasks imported again.
    std::fs::write(e.file(), "{\"tasks\": [").unwrap();
    let data = store.load().unwrap();
    assert!(
        data.tasks.iter().all(|t| t.id != gone),
        "a deleted task never comes back from an older copy"
    );
    assert_eq!(data.tasks.len(), old.tasks.len() - 1, "the others stay");
    assert_eq!(data.events, old.events);

    // A version saved after the deletion is newer: that one is kept.
    let mut later = old.clone();
    later.tasks[1].updated_at = "2100-01-01T00:00:00+00:00".into();
    std::fs::write(e.file(), serde_json::to_string(&later).unwrap()).unwrap();
    let data = store.load().unwrap();
    assert!(data.tasks.iter().any(|t| t.id == gone));
}

#[test]
fn a_failed_import_leaves_the_file_as_it_was_and_the_tasks_in_it() {
    let e = env_with_file();
    let conn = rusqlite::Connection::open(e.dir.path().join("shodh.db")).unwrap();
    conn.execute_batch("DROP TABLE task;").unwrap();
    drop(conn);
    let old: CalendarData = serde_json::from_str(BEFORE).unwrap();
    let data = e.store().load().unwrap();
    assert_eq!(data.tasks, old.tasks, "read from the file");
    assert_eq!(std::fs::read_to_string(e.file()).unwrap(), BEFORE);
}

#[test]
fn every_change_is_recorded_with_who_made_it() {
    let e = env_with_file();
    let store = e.store();
    let id = store
        .update_as(&Actor::agent(Some("conversation:c-7".into())), |d| {
            d.insert_task(NewTask {
                title: "Draft related work".into(),
                workspace_id: Some("ws-thesis".into()),
                ..NewTask::default()
            })
            .map(|t| t.id)
        })
        .unwrap();
    store
        .update(|d| {
            d.patch_task(
                &id,
                &TaskPatch {
                    priority: Some("urgent".into()),
                    status: Some("canceled".into()),
                    ..TaskPatch::default()
                },
            )
        })
        .unwrap();
    let task = store.load().unwrap().task(&id).unwrap().clone();
    assert_eq!(task.key.as_deref(), Some("THE-3"));
    assert!(task.completed_at.is_some(), "canceled is closed");
    let history = e.db.history(&id).unwrap();
    let fields: Vec<(&str, &str)> = history
        .iter()
        .map(|c| (c.actor.as_str(), c.field.as_str()))
        .collect();
    assert_eq!(
        fields,
        [
            ("agent", "created"),
            ("user", "priority"),
            ("user", "status")
        ]
    );
    assert_eq!(history[0].actor_ref.as_deref(), Some("conversation:c-7"));
    assert_eq!(
        history[1].before,
        json!("none"),
        "new tasks start at No priority"
    );
    assert_eq!(history[1].after, json!("urgent"));
}

#[test]
fn numbers_are_never_given_twice_and_a_new_key_keeps_old_ids() {
    let e = env_with_file();
    let store = e.store();
    let data = store.load().unwrap();
    let last = data.tasks[2].id.clone();
    assert_eq!(data.tasks[2].key.as_deref(), Some("THE-2"));
    store.update(|d| d.delete_task(&last).map(|_| ())).unwrap();
    let next = store
        .update(|d| {
            d.insert_task(NewTask {
                title: "Plot results".into(),
                workspace_id: Some("ws-thesis".into()),
                ..NewTask::default()
            })
        })
        .unwrap();
    assert_eq!(
        store.load().unwrap().task(&next.id).unwrap().key.as_deref(),
        Some("THE-3"),
        "THE-2 was deleted, and is not given again"
    );
    assert_eq!(
        e.db.next_issue_id(Some("ws-thesis")).unwrap(),
        ("THE".to_string(), "THE-4".to_string()),
        "the next id is told, not given"
    );
    assert_eq!(e.db.next_issue_id(Some("ws-thesis")).unwrap().1, "THE-4");
    assert_eq!(e.db.set_issue_key("ws-thesis", "thz").unwrap(), "THZ");
    let new = store
        .update(|d| {
            d.insert_task(NewTask {
                title: "Write up".into(),
                workspace_id: Some("ws-thesis".into()),
                ..NewTask::default()
            })
        })
        .unwrap();
    let data = store.load().unwrap();
    assert_eq!(data.task(&new.id).unwrap().key.as_deref(), Some("THZ-1"));
    assert_eq!(data.tasks[0].key.as_deref(), Some("THE-1"), "old ids stay");
    assert!(
        e.db.set_issue_key("ws-other", "THZ").is_err(),
        "one workspace per key"
    );
    assert!(check_key("1AB").is_err());
    assert!(check_key("TASK").is_err());
    assert_eq!(key_from_name("Reading group"), "RG");
    assert_eq!(key_from_name("Thesis"), "THE");
    assert_eq!(key_from_name("—"), NO_WORKSPACE_KEY);
}

#[test]
fn a_blocking_cycle_is_refused_naming_it() {
    let e = env_with_file();
    let data = e.store().load().unwrap();
    let (a, b) = (data.tasks[0].id.clone(), data.tasks[1].id.clone());
    e.db.link(&a, "blocks", &b, &Actor::user()).unwrap();
    let refused = e.db.link(&b, "blocks", &a, &Actor::user()).unwrap_err();
    assert_eq!(
        refused,
        "That would make Pay rent wait for itself (Pay rent -> Run baselines -> Pay rent)."
    );
    e.db.link(&b, "relates", &a, &Actor::user()).unwrap();
}

#[test]
fn deleting_a_project_keeps_its_tasks_and_says_why() {
    let e = env_with_file();
    let data = e.store().load().unwrap();
    let project = data.tasks[0].project_id.clone().unwrap();
    assert_eq!(e.db.delete_project(&project, &Actor::user()).unwrap(), 1);
    let after = e.store().load().unwrap();
    assert_eq!(after.tasks.len(), data.tasks.len(), "every task stays");
    assert_eq!(after.tasks[0].project, None);
    assert_eq!(after.tasks[0].workspace_id.as_deref(), Some("ws-thesis"));
    let last = e.db.history(&data.tasks[0].id).unwrap().pop().unwrap();
    assert_eq!(last.reason.as_deref(), Some("project deleted"));
}

#[test]
fn a_sub_issue_stays_in_its_parents_workspace_and_never_under_itself() {
    let e = env_with_file();
    let store = e.store();
    let data = store.load().unwrap();
    let (parent, child, elsewhere) = (
        data.tasks[0].id.clone(),
        data.tasks[2].id.clone(),
        data.tasks[1].id.clone(),
    );
    let sub = |parent: &str| TaskPatch {
        parent_id: Some(Some(parent.to_string())),
        ..TaskPatch::default()
    };
    store
        .update(|d| d.patch_task(&child, &sub(&parent)))
        .unwrap();
    let cycle = store
        .update(|d| d.patch_task(&parent, &sub(&child)))
        .unwrap_err();
    assert_eq!(
        cycle.to_string(),
        "That would make Run baselines a sub-issue of itself."
    );
    let across = store
        .update(|d| d.patch_task(&elsewhere, &sub(&parent)))
        .unwrap_err();
    assert!(across.to_string().contains("in its parent's workspace"));
    // Moved out of the workspace, it leaves its parent and its project behind.
    store
        .update(|d| {
            d.patch_task(
                &parent,
                &TaskPatch {
                    workspace_id: Some(None),
                    ..TaskPatch::default()
                },
            )
        })
        .unwrap();
    let after = store.load().unwrap();
    assert_eq!(after.task(&parent).unwrap().project, None);
    assert_eq!(after.task(&child).unwrap().parent_id, None);
}

#[test]
fn projects_are_listed_with_their_tasks_counted_and_made_once_per_name() {
    let e = env_with_file();
    let data = e.store().load().unwrap();
    let projects = e.db.projects(Some("ws-thesis")).unwrap();
    assert_eq!(
        projects.len(),
        1,
        "the file's project name made one project"
    );
    let first = &projects[0];
    assert_eq!(Some(first.id.clone()), data.tasks[0].project_id);
    assert_eq!(first.counts.values().sum::<usize>(), 1);
    let made =
        e.db.create_project("ws-thesis", "  Related work ", &Actor::user())
            .unwrap();
    assert_eq!(made.name, "Related work");
    assert_eq!(made.status, "backlog");
    assert!(made.counts.is_empty());
    let again =
        e.db.create_project("ws-thesis", "Related work", &Actor::user())
            .unwrap_err();
    assert_eq!(
        again,
        "This workspace has a project named Related work already."
    );
    assert!(e
        .db
        .create_project("ws-thesis", "  ", &Actor::user())
        .is_err());
    assert_eq!(e.db.projects(None).unwrap().len(), 2);
    let history = e.db.history(&made.id).unwrap();
    assert_eq!(history[0].field, "created");
}

#[test]
fn a_renamed_project_keeps_its_tasks_and_records_each_change() {
    let e = env_with_file();
    let store = e.store();
    let data = store.load().unwrap();
    let task = data.tasks[0].clone();
    let project = task.project_id.clone().unwrap();
    let updated =
        e.db.update_project(
            &project,
            &ProjectPatch {
                name: Some("Benchmarks".into()),
                status: Some("in_progress".into()),
                lead: Some(Some(Owner {
                    kind: OwnerKind::Shodh,
                    reference: Some("ignored".into()),
                })),
                target_date: Some(Some("2026-12-05".into())),
                ..ProjectPatch::default()
            },
            &Actor::user(),
        )
        .unwrap();
    assert_eq!(updated.name, "Benchmarks");
    assert_eq!(
        updated.lead.as_ref().map(|l| l.kind),
        Some(OwnerKind::Shodh)
    );
    assert_eq!(
        updated.lead.as_ref().and_then(|l| l.reference.clone()),
        None
    );
    assert_eq!(updated.target_date.as_deref(), Some("2026-12-05"));
    // Its task is in it under the new name, and the next save of the task makes no project.
    let after = store.load().unwrap();
    assert_eq!(after.tasks[0].project.as_deref(), Some("Benchmarks"));
    store
        .update(|d| {
            d.patch_task(
                &task.id,
                &TaskPatch {
                    priority: Some("urgent".into()),
                    ..TaskPatch::default()
                },
            )
        })
        .unwrap();
    assert_eq!(e.db.projects(Some("ws-thesis")).unwrap().len(), 1);
    assert_eq!(
        store.load().unwrap().tasks[0].project_id.as_deref(),
        Some(project.as_str())
    );
    // Archive and restore, and a refused status and date.
    let archived =
        e.db.update_project(
            &project,
            &ProjectPatch {
                archived: Some(true),
                ..ProjectPatch::default()
            },
            &Actor::user(),
        )
        .unwrap();
    assert!(archived.archived_at.is_some());
    let restored =
        e.db.update_project(
            &project,
            &ProjectPatch {
                archived: Some(false),
                target_date: Some(None),
                ..ProjectPatch::default()
            },
            &Actor::user(),
        )
        .unwrap();
    assert!(restored.archived_at.is_none());
    assert_eq!(restored.target_date, None);
    let bad_status = ProjectPatch {
        status: Some("active".into()),
        ..ProjectPatch::default()
    };
    assert!(e
        .db
        .update_project(&project, &bad_status, &Actor::user())
        .is_err());
    let bad_date = ProjectPatch {
        target_date: Some(Some("5 Dec".into())),
        ..ProjectPatch::default()
    };
    assert!(e
        .db
        .update_project(&project, &bad_date, &Actor::user())
        .is_err());
    // Its History: its own changes and its task's, newest first.
    let history = e.db.project_history(&project).unwrap();
    let fields: Vec<(&str, Option<&str>)> = history
        .iter()
        .map(|c| (c.change.field.as_str(), c.task_key.as_deref()))
        .collect();
    assert_eq!(
        &fields[..6],
        [
            ("archived", None),
            ("target", None),
            ("archived", None),
            ("priority", Some("THE-1")),
            ("target", None),
            ("lead", None),
        ]
    );
    let renamed = history.iter().find(|c| c.change.field == "name").unwrap();
    assert_eq!(renamed.change.before, json!("Baselines"));
    assert_eq!(renamed.change.after, json!("Benchmarks"));
    assert_eq!(renamed.task_id, None);
}

#[test]
fn links_read_both_ways_and_an_unlink_is_recorded() {
    let e = env_with_file();
    let data = e.store().load().unwrap();
    let (a, b, c) = (
        data.tasks[0].id.clone(),
        data.tasks[1].id.clone(),
        data.tasks[2].id.clone(),
    );
    e.db.link(&a, "blocks", &b, &Actor::user()).unwrap();
    e.db.link(&c, "relates", &a, &Actor::user()).unwrap();
    let of_a = e.db.links(Some(a.as_str())).unwrap();
    assert_eq!(of_a.len(), 2, "both directions");
    assert_eq!(of_a[0].from_key, "THE-1");
    assert_eq!(of_a[0].to_title, "Pay rent");
    assert_eq!(e.db.links(Some(b.as_str())).unwrap().len(), 1);
    assert_eq!(e.db.links(None).unwrap().len(), 2);
    e.db.unlink(&a, "blocks", &b, &Actor::user()).unwrap();
    assert_eq!(
        e.db.unlink(&a, "blocks", &b, &Actor::user()).unwrap_err(),
        "Those tasks are not linked that way."
    );
    assert_eq!(e.db.links(Some(b.as_str())).unwrap().len(), 0);
    let last = e.db.history(&a).unwrap().pop().unwrap();
    assert_eq!(last.field, "unlink");
    assert_eq!(last.before, json!({ "kind": "blocks", "target": b }));
}

#[test]
fn labels_are_listed_with_their_colours() {
    let e = env_with_file();
    // The calendar file's tasks move to the database on its first read.
    e.store().load().unwrap();
    let labels = e.db.labels().unwrap();
    assert!(!labels.is_empty(), "the file's tags are labels");
    for label in &labels {
        assert!(LABEL_COLORS.contains(&label.color.as_str()), "{label:?}");
    }
    let names: Vec<&str> = labels.iter().map(|l| l.name.as_str()).collect();
    assert_eq!(names, ["experiments", "home", "paper", "reading"]);
}

#[test]
fn clearing_the_parent_keeps_the_notes() {
    let e = env_with_file();
    let store = e.store();
    let data = store.load().unwrap();
    let (parent, child) = (data.tasks[0].id.clone(), data.tasks[2].id.clone());
    let notes = data.tasks[2].description.clone();
    store
        .update(|d| {
            d.patch_task(
                &child,
                &TaskPatch {
                    parent_id: Some(Some(parent.clone())),
                    ..TaskPatch::default()
                },
            )
        })
        .unwrap();
    let clear = TaskPatch::default()
        .clearing(&["parent_id".to_string()])
        .unwrap();
    store.update(|d| d.patch_task(&child, &clear)).unwrap();
    let after = store.load().unwrap();
    assert_eq!(after.task(&child).unwrap().parent_id, None);
    assert_eq!(after.task(&child).unwrap().description, notes);
}

#[test]
fn a_phone_edit_is_recorded_as_the_phone_and_a_tick_sent_twice_counts_once() {
    let e = env_with_file();
    let store = e.store();
    let (id, item) = store
        .update(|d| {
            let task = d.insert_task(NewTask {
                title: "Run baselines".into(),
                workspace_id: Some("ws-thesis".into()),
                ..NewTask::default()
            })?;
            let task = d.add_subtask(&task.id, "Fix the split")?;
            Ok((task.id.clone(), task.subtasks[0].id.clone()))
        })
        .unwrap();
    let phone = Actor::phone(Some("Pixel 8".into()));
    // The same tick, sent again from the phone's outbox after its app was closed.
    for _ in 0..2 {
        store
            .update_as(&phone, |d| d.set_subtask(&id, &item, true))
            .unwrap();
    }
    store
        .update_as(&phone, |d| {
            d.patch_task(
                &id,
                &TaskPatch {
                    status: Some("in_progress".into()),
                    ..TaskPatch::default()
                },
            )
        })
        .unwrap();
    let task = store.load().unwrap().task(&id).unwrap().clone();
    assert!(task.subtasks[0].completed);
    let history = e.db.history(&id).unwrap();
    let by_phone: Vec<(Option<&str>, &str)> = history
        .iter()
        .filter(|c| c.actor == "phone")
        .map(|c| (c.actor_ref.as_deref(), c.field.as_str()))
        .collect();
    assert_eq!(
        by_phone,
        [(Some("Pixel 8"), "subtasks"), (Some("Pixel 8"), "status")]
    );
    // Unticked, and an item that is not there is refused, not made.
    store
        .update_as(&phone, |d| d.set_subtask(&id, &item, false))
        .unwrap();
    assert!(!store.load().unwrap().task(&id).unwrap().subtasks[0].completed);
    assert!(store
        .update_as(&phone, |d| d.set_subtask(&id, "missing", true))
        .is_err());
}

#[test]
fn provenance_survives_an_edit_and_a_reload() {
    let e = env_with_file();
    let store = e.store();
    let came_from = serde_json::json!({
        "kind": "chat",
        "conversationId": "c-7",
        "runId": "r-1",
        "passages": [{"n": 3, "file": "splits.pdf", "page": "4"}],
    });
    let id = store
        .update(|d| {
            let made = d.insert_task(NewTask {
                title: "Re-run baselines".into(),
                workspace_id: Some("ws-thesis".into()),
                source: Some("suggestion".into()),
                ..NewTask::default()
            })?;
            d.set_task_provenance(&made.id, came_from.clone())
                .map(|t| t.id)
        })
        .unwrap();
    store
        .update(|d| {
            d.patch_task(
                &id,
                &TaskPatch {
                    title: Some("Re-run baselines on the fixed split".into()),
                    ..TaskPatch::default()
                },
            )
        })
        .unwrap();
    let reopened = CalendarStore::with_tasks(
        e.dir.path(),
        Arc::new(TaskDb::open(&e.dir.path().join("shodh.db"), None).unwrap()),
    );
    let task = reopened.load().unwrap().task(&id).unwrap().clone();
    assert_eq!(task.title, "Re-run baselines on the fixed split");
    assert_eq!(
        task.provenance,
        Some(came_from.clone()),
        "an edit never erases it"
    );
    // Kept as first recorded: it cannot be set again.
    assert!(store
        .update(|d| d.set_task_provenance(&id, serde_json::json!({"kind": "other"})))
        .is_err());
    // Every other task has none, and its JSON for the phone has no such field.
    let other = store
        .update(|d| {
            d.insert_task(NewTask {
                title: "Plain".into(),
                ..NewTask::default()
            })
        })
        .unwrap();
    let plain = store.load().unwrap().task(&other.id).unwrap().clone();
    assert_eq!(plain.provenance, None);
    assert!(serde_json::to_value(&plain)
        .unwrap()
        .get("provenance")
        .is_none());
}
