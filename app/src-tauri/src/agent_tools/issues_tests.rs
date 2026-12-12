use std::sync::atomic::Ordering;

use super::super::testing;
use super::*;
use shodh_rag::workspaces::{NewWorkspace, WorkspaceAuthor};

/// A test host whose tasks are kept in its `shodh.db`, as the app keeps them: tasks get
/// keys, and projects, links and History exist.
async fn host() -> testing::TestHost {
    let t = testing::host().await;
    let db = TaskDb::open(&t.dir.path().join("shodh.db"), None).unwrap();
    crate::task_db::use_database(&t.host.data_dir, Arc::new(db));
    t
}

async fn workspace(t: &testing::TestHost, name: &str) -> Workspace {
    let new = NewWorkspace {
        name: name.to_string(),
        ..NewWorkspace::default()
    };
    t.host
        .workspaces
        .run(move |s| s.create(&new, WorkspaceAuthor::User))
        .await
        .unwrap()
}

/// One of the calendar's tools, as the app registers it.
fn app_tool(t: &testing::TestHost, name: &str) -> Arc<dyn HostTool> {
    crate::agent_tools::build_registry(t.host.clone())
        .unwrap()
        .tool(name)
        .unwrap()
}

fn reload(t: &testing::TestHost, id: &str) -> TodoItem {
    store(&t.host).load().unwrap().task(id).unwrap().clone()
}

/// A task made by the assistant in `workspace_id`, with `extra` arguments, as stored.
async fn task_with(
    t: &testing::TestHost,
    title: &str,
    workspace_id: &str,
    extra: Value,
) -> TodoItem {
    let (ctx, _rx) = testing::ctx();
    let mut args = json!({"title": title, "workspace": workspace_id});
    if let (Some(fields), Value::Object(more)) = (args.as_object_mut(), extra) {
        fields.extend(more);
    }
    let out = app_tool(t, "create_task")
        .execute(args, &ctx)
        .await
        .unwrap();
    reload(t, out.detail.unwrap()["id"].as_str().unwrap())
}

async fn task(t: &testing::TestHost, title: &str, workspace_id: &str) -> TodoItem {
    task_with(t, title, workspace_id, json!({})).await
}

async fn project(t: &testing::TestHost, name: &str, workspace_id: &str) -> String {
    let (ctx, _rx) = testing::ctx();
    let out = CreateProjectTool {
        host: t.host.clone(),
    }
    .execute(json!({"name": name, "workspace": workspace_id}), &ctx)
    .await
    .unwrap();
    out.detail.unwrap()["id"].as_str().unwrap().to_string()
}

fn fields_of(preview: &ApprovalPreview) -> Vec<String> {
    preview.details["changes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["field"].as_str().unwrap().to_string())
        .collect()
}

// ── At risk: the cases of `app/tests/issuesModel.test.ts` ──────────────────

/// Thursday 26 November 2026, as the frontend's table has it.
fn now() -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 11, 26).unwrap()
}

fn issue(id: &str, status: &str, due: Option<&str>) -> TodoItem {
    TodoItem {
        id: id.to_string(),
        title: id.to_string(),
        description: String::new(),
        due_date: due.map(str::to_string),
        priority: "none".to_string(),
        status: status.to_string(),
        tags: Vec::new(),
        subtasks: Vec::new(),
        project: None,
        workspace_id: None,
        source: "user".to_string(),
        source_ref: None,
        created_at: String::new(),
        updated_at: String::new(),
        completed_at: None,
        reminder: None,
        reminder_fired_at: None,
        snoozed_until: None,
        key: None,
        project_id: None,
        parent_id: None,
        owner: Owner::default(),
        provenance: None,
    }
}

fn risk_kind(risk: Option<Risk<'_>>) -> Option<&'static str> {
    risk.map(|r| match r {
        Risk::Overdue => "overdue",
        Risk::DueSoon => "dueSoon",
        Risk::BlockerLate(_) => "blockerLate",
        Risk::BlockerOverdue(_) => "blockerOverdue",
    })
}

#[test]
fn at_risk_matches_the_issue_views_table_of_cases() {
    type Case = (
        &'static str,
        (&'static str, Option<&'static str>),
        Option<(&'static str, &'static str)>,
        Option<&'static str>,
    );
    let cases: [Case; 15] = [
        ("no due date", ("pending", None), None, None),
        (
            "overdue",
            ("pending", Some("2026-11-25")),
            None,
            Some("overdue"),
        ),
        (
            "overdue, in progress",
            ("in_progress", Some("2026-11-25")),
            None,
            Some("overdue"),
        ),
        (
            "due today, Todo",
            ("pending", Some("2026-11-26")),
            None,
            Some("dueSoon"),
        ),
        (
            "due in 2 days, Backlog",
            ("backlog", Some("2026-11-28")),
            None,
            Some("dueSoon"),
        ),
        (
            "due in 3 days, Todo",
            ("pending", Some("2026-11-29")),
            None,
            None,
        ),
        (
            "due tomorrow, started",
            ("in_progress", Some("2026-11-27")),
            None,
            None,
        ),
        (
            "done and overdue",
            ("completed", Some("2026-11-01")),
            None,
            None,
        ),
        (
            "canceled and overdue",
            ("canceled", Some("2026-11-01")),
            None,
            None,
        ),
        (
            "blocker due after it",
            ("pending", Some("2026-12-10")),
            Some(("pending", "2026-12-12")),
            Some("blockerLate"),
        ),
        (
            "blocker due before it",
            ("pending", Some("2026-12-10")),
            Some(("pending", "2026-12-08")),
            None,
        ),
        (
            "blocker overdue",
            ("pending", Some("2026-12-10")),
            Some(("pending", "2026-11-20")),
            Some("blockerOverdue"),
        ),
        (
            "blocker overdue, no due date",
            ("pending", None),
            Some(("pending", "2026-11-20")),
            Some("blockerOverdue"),
        ),
        (
            "blocker done and late",
            ("pending", Some("2026-12-10")),
            Some(("completed", "2026-12-12")),
            None,
        ),
        (
            "due at a time, overdue",
            ("pending", Some("2026-11-25T09:00")),
            None,
            Some("overdue"),
        ),
    ];
    for (name, (status, due), blocker, want) in cases {
        let mut tasks = vec![issue("task", status, due)];
        let mut links = Vec::new();
        if let Some((blocker_status, blocker_due)) = blocker {
            tasks.push(issue("blocker", blocker_status, Some(blocker_due)));
            links.push(("blocker".to_string(), "task".to_string()));
        }
        let blockers = Blockers::new(&tasks, &links);
        assert_eq!(
            risk_kind(risk_of(&tasks[0], &blockers, now())),
            want,
            "{name}"
        );
    }
}

#[test]
fn a_link_to_a_task_not_loaded_blocks_nothing() {
    let tasks = vec![issue("task", "pending", Some("2026-12-10"))];
    let links = vec![("gone".to_string(), "task".to_string())];
    let blockers = Blockers::new(&tasks, &links);
    assert_eq!(risk_kind(risk_of(&tasks[0], &blockers, now())), None);
}

#[test]
fn project_risk_matches_the_issue_views_table_of_cases() {
    type Case = (
        &'static str,
        (&'static str, Option<&'static str>),
        (&'static str, &'static str),
        Option<&'static str>,
    );
    let cases: [Case; 6] = [
        (
            "all due before target",
            ("in_progress", Some("2026-12-05")),
            ("pending", "2026-12-04"),
            None,
        ),
        (
            "open issue due after target",
            ("in_progress", Some("2026-12-05")),
            ("pending", "2026-12-09"),
            Some("dueAfterTarget"),
        ),
        (
            "done issue due after target",
            ("in_progress", Some("2026-12-05")),
            ("completed", "2026-12-09"),
            None,
        ),
        (
            "no target, issue overdue",
            ("in_progress", None),
            ("pending", "2026-11-20"),
            Some("issuesAtRisk"),
        ),
        (
            "no target, nothing late",
            ("in_progress", None),
            ("in_progress", "2026-12-20"),
            None,
        ),
        (
            "project done",
            ("completed", Some("2026-12-05")),
            ("pending", "2026-12-09"),
            None,
        ),
    ];
    for (name, (status, target), (issue_status, due), want) in cases {
        let mut one = issue("i0", issue_status, Some(due));
        one.project_id = Some("p".to_string());
        let tasks = vec![one];
        let blockers = Blockers::new(&tasks, &[]);
        let risk = project_risk("p", status, target, &tasks, &blockers, now());
        let kind = risk.map(|r| match r {
            ProjectRisk::DueAfterTarget(_) => "dueAfterTarget",
            ProjectRisk::IssuesAtRisk(_) => "issuesAtRisk",
        });
        assert_eq!(kind, want, "{name}");
    }
}

// ── Projects ───────────────────────────────────────────────────────────────

#[tokio::test]
async fn projects_are_made_listed_changed_and_deleted_with_plain_previews() {
    let t = host().await;
    let thesis = workspace(&t, "Thesis").await;
    let (ctx, _rx) = testing::ctx();
    let create = CreateProjectTool {
        host: t.host.clone(),
    };
    assert_eq!(create.tier(), RiskTier::Write);
    assert!(!create.edits_locally(), "the model's words: it always asks");
    let args = json!({"name": "Baselines", "workspace": "thesis", "target_date": "2030-01-31"});
    let preview = create.preview_in(&args, &ctx).await.unwrap();
    assert_eq!(
        preview.label.as_deref(),
        Some("Create project “Baselines” in Thesis")
    );
    assert_eq!(preview.details["target"], "2030-01-31");
    let made = create.execute(args, &ctx).await.unwrap();
    let id = made.detail.unwrap()["id"].as_str().unwrap().to_string();
    assert!(
        t.effects.issues.load(Ordering::SeqCst) >= 1,
        "views refresh"
    );
    // The same name in any case, or no workspace, is refused before the user is asked.
    for args in [
        json!({"name": "baselines", "workspace": "Thesis"}),
        json!({"name": "Loose"}),
        json!({"name": "Dated", "workspace": "Thesis", "target_date": "31/01/2030"}),
    ] {
        assert!(
            matches!(
                create.preview_in(&args, &ctx).await,
                Err(ToolError::InvalidArguments { .. })
            ),
            "{args}"
        );
    }

    let a = task(&t, "Run baseline", &thesis.id).await;
    let b = task(&t, "Plot results", &thesis.id).await;
    let update_task = app_tool(&t, "update_task");
    for issue in [&a, &b] {
        update_task
            .execute(json!({"task_id": issue.id, "project": "BASELINES"}), &ctx)
            .await
            .unwrap();
    }
    assert_eq!(reload(&t, &a.id).project_id.as_deref(), Some(id.as_str()));

    let listed = ListProjectsTool {
        host: t.host.clone(),
    }
    .execute(json!({}), &ctx)
    .await
    .unwrap();
    assert_eq!(listed.summary_for_ui, "1 project");
    let row = listed.detail.unwrap()["projects"][0].clone();
    assert_eq!(row["progress"], "0/2 done");
    assert_eq!(row["workspace"]["name"], "Thesis");
    assert_eq!(row["target"], "2030-01-31");
    assert_eq!(row["atRisk"], Value::Null);

    let update = UpdateProjectTool {
        host: t.host.clone(),
    };
    assert!(
        !update.edits_locally(),
        "a rename re-indexes its issues: it always asks"
    );
    let preview = update
        .preview(&json!({"project": "Baselines", "status": "in_progress", "lead": "shodh", "archived": true}))
        .await
        .unwrap();
    assert_eq!(preview.label.as_deref(), Some("Update project “Baselines”"));
    assert_eq!(fields_of(&preview), ["status", "lead", "archived"]);
    let changes = &preview.details["changes"];
    assert_eq!(changes[1]["after"], "Shodh");
    assert_eq!(changes[2]["after"], "archived");
    assert_eq!(preview.details["effect"], "hides it; its issues stay");
    assert!(matches!(
        update
            .preview(&json!({"project": "Baselines", "status": "done"}))
            .await,
        Err(ToolError::InvalidArguments { .. })
    ));
    assert!(matches!(
        update
            .preview(&json!({"project": "Baselines", "status": "backlog"}))
            .await,
        Err(ToolError::Failed(_))
    ));
    update
        .execute(json!({"project": id, "name": "Baselines v2"}), &ctx)
        .await
        .unwrap();
    assert_eq!(reload(&t, &a.id).project.as_deref(), Some("Baselines v2"));

    let delete = DeleteProjectTool {
        host: t.host.clone(),
    };
    assert_eq!(delete.tier(), RiskTier::Destructive);
    let preview = delete
        .preview(&json!({"project": "baselines v2"}))
        .await
        .unwrap();
    assert_eq!(
        preview.label.as_deref(),
        Some("Delete project “Baselines v2”")
    );
    assert_eq!(preview.details["issues"], "2 issues move to No project");
    delete.execute(json!({"project": id}), &ctx).await.unwrap();
    let kept = reload(&t, &a.id);
    assert_eq!(kept.project_id, None);
    assert_eq!(kept.project, None);
    assert_eq!(kept.workspace_id.as_deref(), Some(thesis.id.as_str()));
    assert!(matches!(
        delete.preview(&json!({"project": id})).await,
        Err(ToolError::NotFound(_))
    ));
}

#[tokio::test]
async fn without_the_task_database_the_project_tools_say_so() {
    let t = testing::host().await;
    let (ctx, _rx) = testing::ctx();
    assert!(matches!(
        ListProjectsTool {
            host: t.host.clone(),
        }
        .execute(json!({}), &ctx)
        .await,
        Err(ToolError::Unavailable(_))
    ));
}

// ── Issue fields of create_task and update_task ────────────────────────────

#[tokio::test]
async fn issue_fields_are_previewed_in_plain_words_and_refused_across_workspaces() {
    let t = host().await;
    let thesis = workspace(&t, "Thesis").await;
    let tax = workspace(&t, "Tax").await;
    let (ctx, _rx) = testing::ctx();
    project(&t, "Baselines", &thesis.id).await;
    project(&t, "Filing", &tax.id).await;
    let parent = task(&t, "Write chapter", &thesis.id).await;
    let child = task(&t, "Draft intro", &thesis.id).await;
    let elsewhere = task(&t, "File return", &tax.id).await;
    assert_eq!(parent.key.as_deref(), Some("THE-1"));
    assert_eq!(child.key.as_deref(), Some("THE-2"));

    let update = app_tool(&t, "update_task");
    let args =
        json!({"task_id": "the-2", "project": "baselines", "parent": "THE-1", "owner": "shodh"});
    let preview = update.preview(&args).await.unwrap();
    assert_eq!(preview.label.as_deref(), Some("Update THE-2 “Draft intro”"));
    assert_eq!(
        preview.details["effect"],
        "joins project Baselines; makes THE-2 a sub-issue of THE-1; assigns it to Shodh"
    );
    assert_eq!(fields_of(&preview), ["project", "parent", "owner"]);
    assert_eq!(preview.details["changes"][1]["after"], "THE-1");
    assert_eq!(preview.details["changes"][2]["before"], "you");
    assert_eq!(preview.details["changes"][2]["after"], "Shodh");
    update.execute(args, &ctx).await.unwrap();
    let stored = reload(&t, &child.id);
    assert_eq!(stored.parent_id.as_deref(), Some(parent.id.as_str()));
    assert_eq!(stored.owner.kind, OwnerKind::Shodh);
    assert_eq!(stored.project.as_deref(), Some("Baselines"));

    let preview = update
        .preview(&json!({"task_id": child.id, "project": null, "parent": null}))
        .await
        .unwrap();
    assert_eq!(
        preview.details["effect"],
        "leaves project Baselines; THE-2 is no longer a sub-issue of THE-1"
    );

    // A project of another workspace is refused, naming it; an unknown one lists the
    // workspace's projects; nothing is made.
    let err = update
        .preview(&json!({"task_id": child.id, "project": "Filing"}))
        .await
        .unwrap_err();
    assert!(matches!(err, ToolError::InvalidArguments { .. }), "{err}");
    assert!(err.to_string().contains("“Tax”"), "{err}");
    let err = update
        .preview(&json!({"task_id": child.id, "project": "Nope"}))
        .await
        .unwrap_err();
    assert!(matches!(err, ToolError::NotFound(_)), "{err}");
    assert!(err.to_string().contains("Baselines"), "{err}");
    // A parent in another workspace, a parent loop, and a key nobody has.
    let err = update
        .preview(&json!({"task_id": child.id, "parent": elsewhere.key}))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("another one"), "{err}");
    let err = update
        .preview(&json!({"task_id": parent.id, "parent": "THE-2"}))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("sub-issue of itself"), "{err}");
    let err = update
        .preview(&json!({"task_id": "THE-99", "title": "x"}))
        .await
        .unwrap_err();
    assert_eq!(
        err,
        ToolError::NotFound("No issue has key THE-99. Call list_tasks for valid keys.".into())
    );

    // create_task takes the same fields, in one save.
    let create = app_tool(&t, "create_task");
    let args = json!({
        "title": "Read paper", "workspace": "Thesis", "project": "Baselines", "parent": "THE-1",
        "labels": ["reading", "Reading", " "], "status": "in_progress"
    });
    let preview = create.preview_in(&args, &ctx).await.unwrap();
    assert_eq!(
        preview.details["effect"],
        "joins project Baselines; makes it a sub-issue of THE-1"
    );
    assert_eq!(preview.details["labels"], json!(["reading"]));
    let out = create.execute(args, &ctx).await.unwrap();
    assert!(
        out.text_for_model.contains("key THE-3"),
        "{}",
        out.text_for_model
    );
    let made = reload(&t, out.detail.unwrap()["id"].as_str().unwrap());
    assert_eq!(made.status, "in_progress");
    assert_eq!(made.parent_id.as_deref(), Some(parent.id.as_str()));
    assert_eq!(made.tags, ["reading"]);
    assert!(made.project_id.is_some());
    let before = store(&t.host).load().unwrap().tasks.len();
    assert!(create
        .execute(
            json!({"title": "x", "workspace": "Thesis", "project": "Filing"}),
            &ctx
        )
        .await
        .is_err());
    assert!(create
        .execute(
            json!({"title": "x", "workspace": "Thesis", "parent": elsewhere.id}),
            &ctx
        )
        .await
        .is_err());
    assert_eq!(
        store(&t.host).load().unwrap().tasks.len(),
        before,
        "nothing made"
    );
}

#[tokio::test]
async fn list_tasks_narrows_to_my_work_at_risk_a_label_a_project_or_a_key() {
    let t = host().await;
    let thesis = workspace(&t, "Thesis").await;
    let (ctx, _rx) = testing::ctx();
    project(&t, "Baselines", &thesis.id).await;
    let late = task_with(&t, "Late", &thesis.id, json!({"due": "2020-01-06"})).await;
    let later = task_with(
        &t,
        "Later",
        &thesis.id,
        json!({"due": "2099-01-05", "labels": ["Reading"], "project": "Baselines"}),
    )
    .await;
    task_with(
        &t,
        "Shodh's",
        &thesis.id,
        json!({"due": "2020-01-06", "owner": "shodh"}),
    )
    .await;
    task_with(
        &t,
        "Done",
        &thesis.id,
        json!({"due": "2020-01-06", "status": "completed"}),
    )
    .await;
    let list = app_tool(&t, "list_tasks");
    let ids = |out: ToolOutput| -> Vec<String> {
        out.detail.unwrap()["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["title"].as_str().unwrap().to_string())
            .collect()
    };
    let mine = list
        .execute(json!({"view": "my_work"}), &ctx)
        .await
        .unwrap();
    assert_eq!(ids(mine), ["Late", "Later"]);
    let risky = list
        .execute(json!({"view": "at_risk"}), &ctx)
        .await
        .unwrap();
    assert_eq!(
        risky.detail.as_ref().unwrap()["tasks"][0]["atRisk"],
        "overdue"
    );
    assert_eq!(ids(risky), ["Late", "Shodh's"]);
    let labelled = list
        .execute(json!({"label": "reading"}), &ctx)
        .await
        .unwrap();
    assert_eq!(ids(labelled), ["Later"]);
    let in_project = list
        .execute(json!({"project": "baselines"}), &ctx)
        .await
        .unwrap();
    assert_eq!(ids(in_project), ["Later"]);
    let keyed = list.execute(json!({"key": later.key}), &ctx).await.unwrap();
    let row = keyed.detail.unwrap()["tasks"][0].clone();
    assert_eq!(row["key"], later.key.clone().unwrap());
    assert_eq!(row["labels"], json!(["Reading"]));
    assert_eq!(row["owner"], "you");
    assert!(matches!(
        list.execute(json!({"view": "soon"}), &ctx).await,
        Err(ToolError::InvalidArguments { .. })
    ));
    assert!(matches!(
        list.execute(json!({"key": "THE-99"}), &ctx).await,
        Err(ToolError::NotFound(_))
    ));
    assert_eq!(late.key.as_deref(), Some("THE-1"));
}

// ── Links ──────────────────────────────────────────────────────────────────

#[tokio::test]
async fn links_preview_in_words_refuse_a_cycle_by_its_chain_and_show_the_issue() {
    let t = host().await;
    let thesis = workspace(&t, "Thesis").await;
    let a = task(&t, "Collect data", &thesis.id).await;
    let b = task(&t, "Train model", &thesis.id).await;
    task(&t, "Write up", &thesis.id).await;
    let (ctx, mut rx) = testing::ctx();
    let link = LinkTasksTool {
        host: t.host.clone(),
    };
    assert!(link.edits_locally());
    let args = json!({"task": "THE-1", "kind": "blocks", "target": "the-2"});
    let preview = link.preview(&args).await.unwrap();
    assert_eq!(preview.label.as_deref(), Some("THE-1 blocks THE-2"));
    assert_eq!(preview.details["target"], "THE-2 “Train model”");
    link.execute(args.clone(), &ctx).await.unwrap();
    let shown = testing::expect_navigation(&mut rx, "link_tasks");
    assert!(matches!(
        shown.target,
        Some(NavigationTarget::Calendar { task_id: Some(ref id), highlight_only: true, .. }) if *id == a.id
    ));
    assert!(matches!(
        link.preview(&args).await,
        Err(ToolError::Failed(_))
    ));
    link.execute(
        json!({"task": "THE-2", "kind": "blocks", "target": "THE-3"}),
        &ctx,
    )
    .await
    .unwrap();
    testing::expect_navigation(&mut rx, "link_tasks");

    // THE-1 waiting on THE-3 would close the chain.
    let err = link
        .preview(&json!({"task": "THE-1", "kind": "blocked_by", "target": "THE-3"}))
        .await
        .unwrap_err();
    assert!(matches!(err, ToolError::InvalidArguments { .. }), "{err}");
    assert!(
        err.to_string()
            .contains("Write up -> Collect data -> Train model -> Write up"),
        "{err}"
    );
    assert!(link
        .preview(&json!({"task": "THE-1", "kind": "relates", "target": "the-1"}))
        .await
        .unwrap_err()
        .to_string()
        .contains("itself"));
    assert!(matches!(
        link.preview(&json!({"task": "THE-1", "kind": "relates", "target": "THE-99"}))
            .await,
        Err(ToolError::NotFound(_))
    ));

    // list_tasks shows the links both ways.
    let row = app_tool(&t, "list_tasks")
        .execute(json!({"key": "THE-2"}), &ctx)
        .await
        .unwrap()
        .detail
        .unwrap()["tasks"][0]
        .clone();
    assert_eq!(row["blockedBy"], json!(["THE-1"]));
    assert_eq!(row["blocks"], json!(["THE-3"]));

    let unlink = UnlinkTasksTool {
        host: t.host.clone(),
    };
    let args = json!({"task": "THE-2", "kind": "blocked_by", "target": "THE-1"});
    let preview = unlink.preview(&args).await.unwrap();
    assert_eq!(preview.label.as_deref(), Some("Unlink: THE-1 blocks THE-2"));
    unlink.execute(args.clone(), &ctx).await.unwrap();
    let shown = testing::expect_navigation(&mut rx, "unlink_tasks");
    assert!(matches!(
        shown.target,
        Some(NavigationTarget::Calendar { task_id: Some(ref id), .. }) if *id == a.id
    ));
    assert!(matches!(
        unlink.preview(&args).await,
        Err(ToolError::Failed(_))
    ));
    // A relation is removed from either end.
    link.execute(
        json!({"task": "THE-1", "kind": "relates", "target": "THE-3"}),
        &ctx,
    )
    .await
    .unwrap();
    unlink
        .execute(
            json!({"task": "THE-3", "kind": "relates", "target": "THE-1"}),
            &ctx,
        )
        .await
        .unwrap();
    let left = task_db(&t.host).unwrap().links(Some(&b.id)).unwrap();
    assert_eq!(left.len(), 1, "THE-2 blocks THE-3 stays");
}

// ── History ────────────────────────────────────────────────────────────────

#[tokio::test]
async fn task_history_lists_an_issues_or_a_projects_changes_newest_first() {
    let t = host().await;
    let thesis = workspace(&t, "Thesis").await;
    project(&t, "Baselines", &thesis.id).await;
    let a = task(&t, "Run baseline", &thesis.id).await;
    let (ctx, _rx) = testing::ctx();
    app_tool(&t, "update_task")
        .execute(
            json!({"task_id": a.id, "status": "in_progress", "project": "Baselines"}),
            &ctx,
        )
        .await
        .unwrap();
    let history = TaskHistoryTool {
        host: t.host.clone(),
    };
    let out = history
        .execute(json!({"task": "THE-1"}), &ctx)
        .await
        .unwrap();
    let changes = out.detail.unwrap()["changes"].as_array().unwrap().clone();
    let fields: Vec<&str> = changes
        .iter()
        .map(|c| c["field"].as_str().unwrap())
        .collect();
    assert_eq!(fields, ["project", "status", "created"]);
    assert_eq!(changes[1]["by"], "Shodh");
    assert_eq!(changes[1]["after"], "in_progress");

    let out = history
        .execute(json!({"project": "baselines"}), &ctx)
        .await
        .unwrap();
    let changes = out.detail.unwrap()["changes"].as_array().unwrap().clone();
    assert!(changes
        .iter()
        .any(|c| c["field"] == "project" && c["issue"] == "THE-1 “Run baseline”"));
    assert!(changes
        .iter()
        .any(|c| c["field"] == "created" && c["issue"] == Value::Null));
    assert!(matches!(
        history.execute(json!({}), &ctx).await,
        Err(ToolError::InvalidArguments { .. })
    ));
}

// ── show_tasks ─────────────────────────────────────────────────────────────

#[tokio::test]
async fn show_tasks_opens_a_view_a_project_or_an_issue() {
    let t = host().await;
    let thesis = workspace(&t, "Thesis").await;
    let project_id = project(&t, "Baselines", &thesis.id).await;
    let a = task(&t, "Run baseline", &thesis.id).await;
    let (ctx, mut rx) = testing::ctx();
    let show = ShowTasksTool {
        host: t.host.clone(),
    };
    assert_eq!(show.tier(), RiskTier::Read);
    assert!(show.execute(json!({}), &ctx).await.is_err());

    show.execute(json!({"project": "baselines"}), &ctx)
        .await
        .unwrap();
    let shown = testing::expect_navigation(&mut rx, "show_tasks");
    assert_eq!(shown.view, "tasks");
    assert_eq!(shown.focus.as_deref(), Some(project_id.as_str()));
    assert_eq!(shown.label.as_deref(), Some("project “Baselines”"));
    assert_eq!(
        shown.target,
        Some(NavigationTarget::Issues {
            view: None,
            workspace_id: Some(thesis.id.clone()),
            project_id: Some(project_id.clone()),
            task_id: None,
        })
    );

    show.execute(json!({"task": "the-1", "view": "my"}), &ctx)
        .await
        .unwrap();
    let shown = testing::expect_navigation(&mut rx, "show_tasks");
    assert_eq!(shown.label.as_deref(), Some("THE-1 “Run baseline”"));
    assert!(matches!(
        shown.target,
        Some(NavigationTarget::Issues { task_id: Some(ref id), view: Some(ref v), .. }) if *id == a.id && v == "my"
    ));

    show.execute(json!({"view": "projects"}), &ctx)
        .await
        .unwrap();
    assert_eq!(
        testing::expect_navigation(&mut rx, "show_tasks")
            .label
            .as_deref(),
        Some("Projects")
    );

    assert!(matches!(
        show.execute(json!({"task": "THE-99"}), &ctx).await,
        Err(ToolError::NotFound(_))
    ));
    assert!(rx.try_recv().is_err(), "a refused call shows nothing");
}
