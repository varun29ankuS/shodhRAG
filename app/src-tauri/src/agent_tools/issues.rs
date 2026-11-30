//! Issue tools: Tasks' projects (list, create, update, delete), the links between issues,
//! their History, and `show_tasks`, which opens the issue views; with at risk, the same
//! deterministic rule the issue views use (`features/issues/model.ts`, `riskOf` and
//! `projectRisk`).
//!
//! Projects, links and History live in the task database ([`TaskDb`]); a tool that needs
//! it says so when the app could not open it. Every write is recorded with the run
//! ([`agent_actor`]), and its preview is computed by the function the write uses.

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Local, NaiveDate};
use serde_json::{json, Value};
use shodh_rag::harness::events::NavigationTarget;
use shodh_rag::harness::profile::app_tools;
use shodh_rag::harness::tools::navigate::{emit_shown, SHOWN_TO_USER};
use shodh_rag::harness::tools::{
    ApprovalPreview, HostTool, RegistryError, ToolContext, ToolError, ToolOutput, ToolRegistry,
};
use shodh_rag::harness::RiskTier;
use shodh_rag::workspaces::Workspace;

use super::calendar::{
    agent_actor, all_workspaces, new_task_workspace, nullable_arg, plural, resolve_workspace,
    reveal_task, store, tool_error, workspace_names, WorkspaceNames,
};
use super::{invalid, limit_arg, str_arg, AgentHost, CalendarChange};
use crate::calendar_store::{
    is_closed, parse_moment, CalendarData, Moment, Owner, OwnerKind, TodoItem,
};
use crate::task_db::{
    apply_project_patch, ProjectFieldChange, ProjectPatch, ProjectSummary, TaskChange, TaskDb,
    PROJECT_STATUSES,
};

const DEFAULT_LIST: usize = 25;
const MAX_LIST: usize = 100;
/// Most projects listed in an error.
const MAX_LISTED_PROJECTS: usize = 20;
/// The rail's views `show_tasks` opens.
pub(super) const ISSUE_VIEWS: [&str; 4] = ["my", "shodh", "all", "projects"];
/// The kinds of link the tools make: `blocked_by` is `blocks` read the other way.
const LINK_KINDS: [&str; 4] = ["blocks", "blocked_by", "relates", "duplicate_of"];

pub(super) fn register(
    registry: &mut ToolRegistry,
    host: &Arc<AgentHost>,
) -> Result<(), RegistryError> {
    let h = || host.clone();
    registry.register(Arc::new(ListProjectsTool { host: h() }))?;
    registry.register(Arc::new(CreateProjectTool { host: h() }))?;
    registry.register(Arc::new(UpdateProjectTool { host: h() }))?;
    registry.register(Arc::new(DeleteProjectTool { host: h() }))?;
    registry.register(Arc::new(LinkTasksTool { host: h() }))?;
    registry.register(Arc::new(UnlinkTasksTool { host: h() }))?;
    registry.register(Arc::new(TaskHistoryTool { host: h() }))?;
    registry.register(Arc::new(ShowTasksTool { host: h() }))?;
    Ok(())
}

// ── At risk (spec §9.2; `model.ts` riskOf and projectRisk) ─────────────────

/// Days before its due date an issue not started is at risk.
pub(super) const DUE_SOON_DAYS: i64 = 2;

/// Why an issue is at risk.
#[derive(Debug, Clone, Copy)]
pub(super) enum Risk<'a> {
    Overdue,
    DueSoon,
    /// A blocker not done is due after this issue.
    BlockerLate(&'a TodoItem),
    /// A blocker not done is overdue.
    BlockerOverdue(&'a TodoItem),
}

/// Why a project is at risk.
#[derive(Debug, Clone, Copy)]
pub(super) enum ProjectRisk<'a> {
    /// An open issue is due after the project's target date.
    DueAfterTarget(&'a TodoItem),
    /// This many of its open issues are at risk.
    IssuesAtRisk(usize),
}

/// The local day of a stored due date: a date, a local date-time, or an instant (in this
/// computer's time zone, as the issue views read it).
pub(super) fn stored_day(value: Option<&str>) -> Option<NaiveDate> {
    let value = value?.trim();
    if let Ok(instant) = DateTime::parse_from_rfc3339(value) {
        return Some(instant.with_timezone(&Local).date_naive());
    }
    parse_moment(value).map(Moment::date)
}

/// The tasks that block each task, in the order of the links; links whose ends are not
/// among the tasks are left out.
pub(super) struct Blockers<'a> {
    by_task: HashMap<&'a str, Vec<&'a TodoItem>>,
}

impl<'a> Blockers<'a> {
    /// `blocks` holds each `blocks` link as (blocker id, blocked id).
    pub(super) fn new(tasks: &'a [TodoItem], blocks: &[(String, String)]) -> Self {
        let by_id: HashMap<&str, &'a TodoItem> = tasks.iter().map(|t| (t.id.as_str(), t)).collect();
        let mut by_task: HashMap<&'a str, Vec<&'a TodoItem>> = HashMap::new();
        for (from, to) in blocks {
            if let (Some(&blocker), Some(&blocked)) =
                (by_id.get(from.as_str()), by_id.get(to.as_str()))
            {
                by_task
                    .entry(blocked.id.as_str())
                    .or_default()
                    .push(blocker);
            }
        }
        Self { by_task }
    }

    /// The open tasks that block `task`.
    fn open_blockers(&self, task: &TodoItem) -> impl Iterator<Item = &'a TodoItem> + '_ {
        self.by_task
            .get(task.id.as_str())
            .into_iter()
            .flatten()
            .copied()
            .filter(|t| !is_closed(&t.status))
    }
}

/// At risk, deterministic: overdue; due within two days and not started (Backlog or
/// Todo); a blocker not done that is overdue, or due after this issue. The first that
/// holds is the reason. A closed issue is never at risk.
pub(super) fn risk_of<'a>(
    task: &TodoItem,
    blockers: &Blockers<'a>,
    today: NaiveDate,
) -> Option<Risk<'a>> {
    if is_closed(&task.status) {
        return None;
    }
    let due = stored_day(task.due_date.as_deref());
    if let Some(due) = due {
        let left = due.signed_duration_since(today).num_days();
        if left < 0 {
            return Some(Risk::Overdue);
        }
        if left <= DUE_SOON_DAYS && matches!(task.status.as_str(), "pending" | "backlog") {
            return Some(Risk::DueSoon);
        }
    }
    for blocker in blockers.open_blockers(task) {
        let Some(blocker_due) = stored_day(blocker.due_date.as_deref()) else {
            continue;
        };
        if blocker_due < today {
            return Some(Risk::BlockerOverdue(blocker));
        }
        if due.is_some_and(|d| blocker_due > d) {
            return Some(Risk::BlockerLate(blocker));
        }
    }
    None
}

/// A project is at risk when it has a target date and an open issue is due after it, or
/// an open issue of it is at risk. Done and canceled projects are not at risk.
pub(super) fn project_risk<'a>(
    project_id: &str,
    status: &str,
    target_date: Option<&str>,
    tasks: &'a [TodoItem],
    blockers: &Blockers<'_>,
    today: NaiveDate,
) -> Option<ProjectRisk<'a>> {
    if matches!(status, "completed" | "canceled") {
        return None;
    }
    let own: Vec<&'a TodoItem> = tasks
        .iter()
        .filter(|t| t.project_id.as_deref() == Some(project_id) && !is_closed(&t.status))
        .collect();
    let target = target_date
        .and_then(|d| d.get(..10))
        .and_then(|d| NaiveDate::parse_from_str(d, "%Y-%m-%d").ok());
    if let Some(target) = target {
        let late = own
            .iter()
            .copied()
            .find(|t| stored_day(t.due_date.as_deref()).is_some_and(|due| due > target));
        if let Some(late) = late {
            return Some(ProjectRisk::DueAfterTarget(late));
        }
    }
    let risky = own
        .iter()
        .filter(|t| risk_of(t, blockers, today).is_some())
        .count();
    (risky > 0).then_some(ProjectRisk::IssuesAtRisk(risky))
}

/// Why an issue is at risk, in the words a list shows.
pub(super) fn risk_words(risk: &Risk<'_>) -> String {
    match risk {
        Risk::Overdue => "overdue".to_string(),
        Risk::DueSoon => "due soon, not started".to_string(),
        Risk::BlockerLate(b) => format!("blocked by {}, due after it", issue_ref(b)),
        Risk::BlockerOverdue(b) => format!("blocked by {}, overdue", issue_ref(b)),
    }
}

fn project_risk_words(risk: &ProjectRisk<'_>) -> String {
    match risk {
        ProjectRisk::DueAfterTarget(issue) => {
            format!("{} is due after the target date", issue_ref(issue))
        }
        ProjectRisk::IssuesAtRisk(n) => plural(*n, "issue at risk", "issues at risk"),
    }
}

/// Today, on this computer.
pub(super) fn today() -> NaiveDate {
    Local::now().date_naive()
}

/// The `blocks` links of `db` as (blocker, blocked).
pub(super) fn blocking_pairs(db: &TaskDb) -> Result<Vec<(String, String)>, ToolError> {
    Ok(db
        .links(None)
        .map_err(ToolError::Failed)?
        .into_iter()
        .filter(|l| l.kind == "blocks")
        .map(|l| (l.from, l.to))
        .collect())
}

// ── Issues, owners and projects by name ────────────────────────────────────

/// An issue as people name it: its key (`THE-12`), or its title when it has none.
pub(super) fn issue_ref(task: &TodoItem) -> String {
    match &task.key {
        Some(key) => key.clone(),
        None => format!("“{}”", task.title),
    }
}

/// An issue with its key and title: `THE-12 “Draft memo”`.
pub(super) fn issue_name(task: &TodoItem) -> String {
    match &task.key {
        Some(key) => format!("{key} “{}”", task.title),
        None => format!("“{}”", task.title),
    }
}

/// Whether `value` is written like an issue key (`THE-12`).
fn looks_like_key(value: &str) -> bool {
    let Some((key, number)) = value.split_once('-') else {
        return false;
    };
    (2..=5).contains(&key.len())
        && key.chars().next().is_some_and(|c| c.is_ascii_uppercase())
        && key
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
        && !number.is_empty()
        && number.chars().all(|c| c.is_ascii_digit())
}

/// The task `value` names: its id, or its key (`THE-12`, in any case). Nothing matching
/// is an error the model can act on.
pub(super) fn resolve_task<'a>(
    data: &'a CalendarData,
    value: &str,
) -> Result<&'a TodoItem, ToolError> {
    let value = value.trim();
    if let Some(task) = data.tasks.iter().find(|t| t.id == value) {
        return Ok(task);
    }
    let upper = value.to_ascii_uppercase();
    if let Some(task) = data
        .tasks
        .iter()
        .find(|t| t.key.as_deref() == Some(upper.as_str()))
    {
        return Ok(task);
    }
    if looks_like_key(&upper) {
        Err(ToolError::NotFound(format!(
            "No issue has key {upper}. Call list_tasks for valid keys."
        )))
    } else {
        Err(ToolError::NotFound(format!(
            "No task has id {value}. Call list_tasks for valid ids or keys."
        )))
    }
}

/// An owner as given: `me` (the user), `shodh`, or a person's name.
pub(super) fn parse_owner(tool: &str, key: &str, value: &str) -> Result<Owner, ToolError> {
    let value = value.trim();
    if value.is_empty() {
        return Err(invalid(
            tool,
            format!("`{key}` is empty: give me, shodh or a person's name"),
        ));
    }
    Ok(match value.to_lowercase().as_str() {
        "me" => Owner::default(),
        "shodh" => Owner {
            kind: OwnerKind::Shodh,
            reference: None,
        },
        _ => Owner {
            kind: OwnerKind::Person,
            reference: Some(value.to_string()),
        },
    })
}

/// Who an owner is, in the user's words.
pub(super) fn owner_words(owner: &Owner) -> String {
    match owner.kind {
        OwnerKind::Me => "you".to_string(),
        OwnerKind::Shodh => "Shodh".to_string(),
        OwnerKind::Person => owner.reference.clone().unwrap_or_default(),
    }
}

/// A stored owner value (`{"kind": …}`) in the user's words; `null` stays.
pub(super) fn owner_value_words(value: &Value) -> Value {
    match serde_json::from_value::<Option<Owner>>(value.clone()) {
        Ok(Some(owner)) => json!(owner_words(&owner)),
        _ => value.clone(),
    }
}

/// The task database, or why the tool cannot run.
pub(super) fn task_db(host: &AgentHost) -> Result<Arc<TaskDb>, ToolError> {
    store(host).task_db().cloned().ok_or_else(|| {
        ToolError::Unavailable(
            "Projects, links and History need the app database (shodh.db), which could not be \
             opened."
                .to_string(),
        )
    })
}

fn valid_projects_text(projects: &[&ProjectSummary]) -> String {
    if projects.is_empty() {
        return "It has no projects; create_project makes one.".to_string();
    }
    let listed: Vec<String> = projects
        .iter()
        .take(MAX_LISTED_PROJECTS)
        .map(|p| format!("“{}” (id {})", p.name, p.id))
        .collect();
    let more = projects.len().saturating_sub(MAX_LISTED_PROJECTS);
    let more = if more > 0 {
        format!(" and {more} more (call list_projects)")
    } else {
        String::new()
    };
    format!("Its projects: {}{more}.", listed.join(", "))
}

fn workspace_label(names: &WorkspaceNames, id: &str) -> String {
    names
        .get(id)
        .map_or_else(|| id.to_string(), |name| format!("“{name}”"))
}

/// The project `value` names (its id, or its name ignoring case). With `workspace`, it
/// must be that workspace's: a project of another workspace is refused, naming it. A name
/// that matches nothing lists the valid projects; nothing is guessed or made.
pub(super) fn resolve_project<'a>(
    tool: &str,
    projects: &'a [ProjectSummary],
    value: &str,
    workspace: Option<&str>,
    names: &WorkspaceNames,
) -> Result<&'a ProjectSummary, ToolError> {
    let value = value.trim();
    let lower = value.to_lowercase();
    let in_scope = |p: &&ProjectSummary| workspace.is_none_or(|w| p.workspace_id == w);
    let by_id = projects.iter().find(|p| p.id == value);
    let named: Vec<&ProjectSummary> = projects
        .iter()
        .filter(|p| p.name.trim().to_lowercase() == lower)
        .collect();
    let found = match by_id {
        Some(p) => vec![p],
        None => named.iter().copied().filter(in_scope).collect(),
    };
    match found.as_slice() {
        [one] if in_scope(one) => Ok(*one),
        [one] => Err(invalid(
            tool,
            format!(
                "project “{}” is in workspace {}, and a task's project is in its own workspace ({})",
                one.name,
                workspace_label(names, &one.workspace_id),
                workspace.map_or_else(String::new, |w| workspace_label(names, w)),
            ),
        )),
        [] => {
            if let (Some(w), Some(elsewhere)) = (workspace, named.first()) {
                return Err(invalid(
                    tool,
                    format!(
                        "project “{}” is in workspace {}, and a task's project is in its own \
                         workspace ({})",
                        elsewhere.name,
                        workspace_label(names, &elsewhere.workspace_id),
                        workspace_label(names, w),
                    ),
                ));
            }
            let valid: Vec<&ProjectSummary> = projects.iter().filter(in_scope).collect();
            let whose = workspace.map_or_else(
                || "No project".to_string(),
                |w| format!("Workspace {} has no project", workspace_label(names, w)),
            );
            Err(ToolError::NotFound(format!(
                "{whose} named “{value}”. {}",
                valid_projects_text(&valid)
            )))
        }
        several => Err(ToolError::NotFound(format!(
            "“{value}” names projects in several workspaces: {}; pass its id.",
            several
                .iter()
                .map(|p| format!(
                    "“{}” in {} (id {})",
                    p.name,
                    workspace_label(names, &p.workspace_id),
                    p.id
                ))
                .collect::<Vec<_>>()
                .join(", ")
        ))),
    }
}

/// The project a project tool names: `project` (an id or name), in `workspace` when the
/// call gives one. Returns it with the workspace names.
async fn project_arg(
    host: &AgentHost,
    tool: &str,
    args: &Value,
    db: &TaskDb,
) -> Result<(ProjectSummary, WorkspaceNames), ToolError> {
    let value = str_arg(args, "project").ok_or_else(|| invalid(tool, "`project` is required"))?;
    let workspaces = all_workspaces(host).await?;
    let names = workspace_names(&workspaces);
    let workspace = match str_arg(args, "workspace") {
        Some(w) => Some(resolve_workspace(&workspaces, w)?.id.clone()),
        None => None,
    };
    let projects = db.projects(None).map_err(ToolError::Failed)?;
    let project = resolve_project(tool, &projects, value, workspace.as_deref(), &names)?.clone();
    Ok((project, names))
}

fn progress_text(counts: &std::collections::BTreeMap<String, usize>) -> String {
    let total: usize = counts.values().sum();
    let done = counts.get("completed").copied().unwrap_or(0)
        + counts.get("canceled").copied().unwrap_or(0);
    format!("{done}/{total} done")
}

fn issue_count(project: &ProjectSummary) -> usize {
    project.counts.values().sum()
}

/// A project's field change for a preview: the lead in words, and archived as words.
fn project_change_json(change: &ProjectFieldChange) -> Value {
    let (field, before, after) = change;
    let show = |v: &Value| match *field {
        "lead" => owner_value_words(v),
        "archived" => json!(if v.as_bool() == Some(true) {
            "archived"
        } else {
            "active"
        }),
        _ => v.clone(),
    };
    json!({ "field": field, "before": show(before), "after": show(after) })
}

// ── list_projects ──────────────────────────────────────────────────────────

pub struct ListProjectsTool {
    host: Arc<AgentHost>,
}

#[async_trait]
impl HostTool for ListProjectsTool {
    fn name(&self) -> &'static str {
        app_tools::LIST_PROJECTS
    }
    fn label(&self) -> &'static str {
        "List projects"
    }
    fn label_template(&self) -> &'static str {
        "Listing projects[ in {workspace}]"
    }
    fn description(&self) -> &'static str {
        "List the user's projects (groups of issues in a workspace) with their ids, status \
         (backlog, planned, in_progress, paused, completed, canceled), lead, target date, \
         progress (issues done of all) and why one is at risk. Filter by workspace (an id or \
         name). Archived projects are left out unless archived is true."
    }
    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "workspace": {"type": "string", "minLength": 1, "maxLength": 200},
                "archived": {"type": "boolean"},
                "limit": {"type": "integer", "minimum": 1, "maximum": MAX_LIST}
            },
            "additionalProperties": false
        })
    }
    fn tier(&self) -> RiskTier {
        RiskTier::Read
    }

    async fn execute(&self, args: Value, _ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        let tool = app_tools::LIST_PROJECTS;
        let db = task_db(&self.host)?;
        let workspaces = all_workspaces(&self.host).await?;
        let names = workspace_names(&workspaces);
        let workspace = match str_arg(&args, "workspace") {
            Some(w) => Some(resolve_workspace(&workspaces, w)?.id.clone()),
            None => None,
        };
        let archived = args.get("archived").and_then(Value::as_bool) == Some(true);
        let projects: Vec<ProjectSummary> = db
            .projects(workspace.as_deref())
            .map_err(ToolError::Failed)?
            .into_iter()
            .filter(|p| archived || p.archived_at.is_none())
            .collect();
        let data = store(&self.host).load().map_err(|e| tool_error(tool, e))?;
        let pairs = blocking_pairs(&db)?;
        let blockers = Blockers::new(&data.tasks, &pairs);
        let today = today();
        let limit = limit_arg(&args, DEFAULT_LIST, MAX_LIST);
        let total = projects.len();
        let shown: Vec<Value> = projects
            .iter()
            .take(limit)
            .map(|p| {
                let risk = project_risk(
                    &p.id,
                    &p.status,
                    p.target_date.as_deref(),
                    &data.tasks,
                    &blockers,
                    today,
                );
                json!({
                    "id": p.id,
                    "name": p.name,
                    "workspace": { "id": p.workspace_id, "name": names.get(&p.workspace_id) },
                    "status": p.status,
                    "lead": p.lead.as_ref().map(owner_words),
                    "target": p.target_date,
                    "archived": p.archived_at.is_some(),
                    "progress": progress_text(&p.counts),
                    "atRisk": risk.as_ref().map(project_risk_words),
                })
            })
            .collect();
        let more = if total > shown.len() {
            format!(" Showing the first {}.", shown.len())
        } else {
            String::new()
        };
        let body = serde_json::to_string(&shown)
            .map_err(|e| ToolError::Failed(format!("Could not encode projects: {e}")))?;
        Ok(ToolOutput {
            text_for_model: format!("{}.{more}\n{body}", plural(total, "project", "projects")),
            summary_for_ui: plural(total, "project", "projects"),
            detail: Some(json!({ "total": total, "projects": shown })),
        })
    }
}

// ── create_project / update_project / delete_project ───────────────────────

/// The fields of a project write besides its name (`create_project`'s extras, or all of
/// `update_project`'s).
fn project_patch_from_args(
    tool: &str,
    args: &Value,
    name: bool,
) -> Result<ProjectPatch, ToolError> {
    let lead = match nullable_arg(args, "lead") {
        None => None,
        Some(None) => Some(None),
        Some(Some(value)) => Some(Some(parse_owner(tool, "lead", &value)?)),
    };
    Ok(ProjectPatch {
        name: if name {
            str_arg(args, "name").map(str::to_string)
        } else {
            None
        },
        description: args
            .get("description")
            .and_then(Value::as_str)
            .map(str::to_string),
        status: str_arg(args, "status").map(str::to_string),
        lead,
        target_date: nullable_arg(args, "target_date"),
        archived: args.get("archived").and_then(Value::as_bool),
    })
}

/// A name another project of `workspace_id` has already (ignoring case), if any.
fn name_taken<'a>(
    projects: &'a [ProjectSummary],
    workspace_id: &str,
    name: &str,
    except: Option<&str>,
) -> Option<&'a ProjectSummary> {
    let lower = name.trim().to_lowercase();
    projects.iter().find(|p| {
        p.workspace_id == workspace_id
            && Some(p.id.as_str()) != except
            && p.name.trim().to_lowercase() == lower
    })
}

/// What `create_project` would make: its workspace, its name and its other fields,
/// checked as the write checks them.
struct NewProject {
    workspace_id: String,
    workspace_name: String,
    name: String,
    patch: ProjectPatch,
}

async fn plan_new_project(
    host: &AgentHost,
    tool: &str,
    args: &Value,
    ctx: &ToolContext,
    db: &TaskDb,
) -> Result<NewProject, ToolError> {
    let name = str_arg(args, "name")
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .ok_or_else(|| invalid(tool, "`name` is required"))?;
    let (workspace_id, workspace_name) = new_task_workspace(host, tool, args, ctx)
        .await?
        .ok_or_else(|| {
            invalid(
                tool,
                "a project is made in a workspace: give workspace (an id or name from \
                 list_workspaces)",
            )
        })?;
    let projects = db
        .projects(Some(&workspace_id))
        .map_err(ToolError::Failed)?;
    if let Some(taken) = name_taken(&projects, &workspace_id, name, None) {
        return Err(invalid(
            tool,
            format!(
                "workspace “{workspace_name}” has a project named “{}” already (id {})",
                taken.name, taken.id
            ),
        ));
    }
    let patch = project_patch_from_args(tool, args, false)?;
    // Checked now with the function the write uses, so a bad field fails before the user
    // is asked and the project is never made without it.
    let draft = ProjectSummary {
        id: String::new(),
        workspace_id: workspace_id.clone(),
        name: name.to_string(),
        description: String::new(),
        status: PROJECT_STATUSES[0].to_string(),
        lead: None,
        target_date: None,
        archived_at: None,
        created_at: String::new(),
        updated_at: String::new(),
        counts: std::collections::BTreeMap::new(),
    };
    apply_project_patch(&draft, &patch, "").map_err(|e| invalid(tool, e))?;
    Ok(NewProject {
        workspace_id,
        workspace_name,
        name: name.to_string(),
        patch,
    })
}

pub struct CreateProjectTool {
    host: Arc<AgentHost>,
}

#[async_trait]
impl HostTool for CreateProjectTool {
    fn name(&self) -> &'static str {
        app_tools::CREATE_PROJECT
    }
    fn label(&self) -> &'static str {
        "Create project"
    }
    fn label_template(&self) -> &'static str {
        "Creating project {name}"
    }
    fn description(&self) -> &'static str {
        "Create a project (a group of issues) in a workspace (an id or name from \
         list_workspaces; in a workspace chat it defaults to that workspace). Optional: \
         description, status (backlog, planned, in_progress, paused, completed, canceled), lead \
         (me, shodh or a person's name) and target_date (YYYY-MM-DD). Put issues in it with \
         create_task or update_task's project."
    }
    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "name": {"type": "string", "minLength": 1, "maxLength": 200},
                "workspace": {"type": "string", "minLength": 1, "maxLength": 200},
                "description": {"type": "string", "maxLength": 4000},
                "status": {"type": "string", "enum": PROJECT_STATUSES},
                "lead": {"type": "string", "minLength": 1, "maxLength": 200},
                "target_date": {"type": "string", "minLength": 10, "maxLength": 10}
            },
            "required": ["name"],
            "additionalProperties": false
        })
    }
    fn tier(&self) -> RiskTier {
        RiskTier::Write
    }
    // Not a local edit: a project's name and description are the model's words, read back
    // by later answers, so making one always asks.
    async fn preview_in(
        &self,
        args: &Value,
        ctx: &ToolContext,
    ) -> Result<ApprovalPreview, ToolError> {
        let tool = app_tools::CREATE_PROJECT;
        let db = task_db(&self.host)?;
        let plan = plan_new_project(&self.host, tool, args, ctx, &db).await?;
        Ok(ApprovalPreview {
            label: Some(format!(
                "Create project “{}” in {}",
                plan.name, plan.workspace_name
            )),
            details: json!({
                "project": plan.name,
                "workspace": plan.workspace_name,
                "description": plan.patch.description,
                "status": plan.patch.status,
                "lead": plan.patch.lead.flatten().as_ref().map(owner_words),
                "target": plan.patch.target_date.flatten(),
            }),
        })
    }

    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        let tool = app_tools::CREATE_PROJECT;
        let db = task_db(&self.host)?;
        let plan = plan_new_project(&self.host, tool, &args, ctx, &db).await?;
        let actor = agent_actor(ctx);
        let mut made = db
            .create_project(&plan.workspace_id, &plan.name, &actor)
            .map_err(|e| invalid(tool, e))?;
        if plan.patch != ProjectPatch::default() {
            let id = made.id.clone();
            made = db.update_project(&id, &plan.patch, &actor).map_err(|e| {
                ToolError::Failed(format!(
                    "The project was created (id {id}), but its other fields were not saved: {e}"
                ))
            })?;
        }
        self.host.effects.issues_changed();
        Ok(ToolOutput {
            text_for_model: format!(
                "Created project “{}” (id {}) in workspace “{}”.",
                made.name, made.id, plan.workspace_name
            ),
            summary_for_ui: format!("Created project “{}”", made.name),
            detail: Some(
                json!({ "id": made.id, "name": made.name, "workspaceId": made.workspace_id }),
            ),
        })
    }
}

/// The project an `update_project` call changes, and what it would become.
struct ProjectUpdate {
    before: ProjectSummary,
    changes: Vec<ProjectFieldChange>,
    patch: ProjectPatch,
    names: WorkspaceNames,
}

async fn plan_project_update(
    host: &AgentHost,
    tool: &str,
    args: &Value,
    db: &TaskDb,
) -> Result<ProjectUpdate, ToolError> {
    let patch = project_patch_from_args(tool, args, true)?;
    if patch == ProjectPatch::default() {
        return Err(invalid(
            tool,
            "give at least one field to change: name, description, status, lead, target_date \
             or archived",
        ));
    }
    let (before, names) = project_arg(host, tool, args, db).await?;
    let (after, changes) = apply_project_patch(&before, &patch, &chrono::Utc::now().to_rfc3339())
        .map_err(|e| invalid(tool, e))?;
    if changes.is_empty() {
        return Err(ToolError::Failed(format!(
            "Project “{}” already has those values; nothing to change.",
            before.name
        )));
    }
    if after.name != before.name {
        let projects = db
            .projects(Some(&before.workspace_id))
            .map_err(ToolError::Failed)?;
        if let Some(taken) = name_taken(
            &projects,
            &before.workspace_id,
            &after.name,
            Some(before.id.as_str()),
        ) {
            return Err(invalid(
                tool,
                format!("its workspace has a project named “{}” already", taken.name),
            ));
        }
    }
    Ok(ProjectUpdate {
        before,
        changes,
        patch,
        names,
    })
}

pub struct UpdateProjectTool {
    host: Arc<AgentHost>,
}

#[async_trait]
impl HostTool for UpdateProjectTool {
    fn name(&self) -> &'static str {
        app_tools::UPDATE_PROJECT
    }
    fn label(&self) -> &'static str {
        "Update project"
    }
    fn label_template(&self) -> &'static str {
        "Updating project {project}"
    }
    fn description(&self) -> &'static str {
        "Change a project (its id or name from list_projects; workspace narrows a name): name, \
         description, status (backlog, planned, in_progress, paused, completed, canceled), lead \
         (me, shodh or a person's name; null clears it), target_date (YYYY-MM-DD; null clears \
         it), or archived (true hides it, false restores it; its issues stay). Only the fields \
         you pass change."
    }
    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "project": {"type": "string", "minLength": 1, "maxLength": 200},
                "workspace": {"type": "string", "minLength": 1, "maxLength": 200},
                "name": {"type": "string", "minLength": 1, "maxLength": 200},
                "description": {"type": "string", "maxLength": 4000},
                "status": {"type": "string", "enum": PROJECT_STATUSES},
                "lead": {"type": ["string", "null"], "minLength": 1, "maxLength": 200},
                "target_date": {"type": ["string", "null"], "minLength": 10, "maxLength": 10},
                "archived": {"type": "boolean"}
            },
            "required": ["project"],
            "additionalProperties": false
        })
    }
    fn tier(&self) -> RiskTier {
        RiskTier::Write
    }
    // Not a local edit: a new name or description is the model's words, and a rename
    // re-indexes every issue of the project under it, so a change always asks.
    async fn preview(&self, args: &Value) -> Result<ApprovalPreview, ToolError> {
        let tool = app_tools::UPDATE_PROJECT;
        let db = task_db(&self.host)?;
        let plan = plan_project_update(&self.host, tool, args, &db).await?;
        let effect = match plan.patch.archived {
            Some(true) if plan.before.archived_at.is_none() => Some("hides it; its issues stay"),
            Some(false) if plan.before.archived_at.is_some() => Some("shows it again"),
            _ => None,
        };
        Ok(ApprovalPreview {
            label: Some(format!("Update project “{}”", plan.before.name)),
            details: json!({
                "project": plan.before.name,
                "workspace": plan.names.get(&plan.before.workspace_id),
                "changes": plan.changes.iter().map(project_change_json).collect::<Vec<_>>(),
                "effect": effect,
            }),
        })
    }

    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        let tool = app_tools::UPDATE_PROJECT;
        let db = task_db(&self.host)?;
        let plan = plan_project_update(&self.host, tool, &args, &db).await?;
        let updated = db
            .update_project(&plan.before.id, &plan.patch, &agent_actor(ctx))
            .map_err(|e| invalid(tool, e))?;
        if updated.name != plan.before.name {
            // Its issues carry the new name: each is indexed again as stored.
            let data = store(&self.host).load().map_err(|e| tool_error(tool, e))?;
            for task in data
                .tasks
                .into_iter()
                .filter(|t| t.project_id.as_deref() == Some(updated.id.as_str()))
            {
                self.host
                    .effects
                    .calendar_changed(CalendarChange::TaskSaved(Box::new(task)));
            }
        }
        self.host.effects.issues_changed();
        let fields: Vec<&str> = plan.changes.iter().map(|(field, _, _)| *field).collect();
        Ok(ToolOutput {
            text_for_model: format!(
                "Updated project “{}” (id {}): {}.",
                plan.before.name,
                updated.id,
                plan.changes
                    .iter()
                    .map(|(field, before, after)| format!("{field}: {before} → {after}"))
                    .collect::<Vec<_>>()
                    .join("; ")
            ),
            summary_for_ui: format!("Updated project “{}” ({})", updated.name, fields.join(", ")),
            detail: Some(json!({
                "id": updated.id,
                "name": updated.name,
                "changes": plan.changes.iter().map(project_change_json).collect::<Vec<_>>(),
            })),
        })
    }
}

/// What deleting a project does to its issues, in words.
fn issues_leave_text(count: usize) -> String {
    match count {
        0 => "It has no issues".to_string(),
        1 => "1 issue moves to No project".to_string(),
        n => format!("{n} issues move to No project"),
    }
}

pub struct DeleteProjectTool {
    host: Arc<AgentHost>,
}

#[async_trait]
impl HostTool for DeleteProjectTool {
    fn name(&self) -> &'static str {
        app_tools::DELETE_PROJECT
    }
    fn label(&self) -> &'static str {
        "Delete project"
    }
    fn label_template(&self) -> &'static str {
        "Deleting project {project}"
    }
    fn description(&self) -> &'static str {
        "Delete a project (its id or name from list_projects; workspace narrows a name). Its \
         issues are kept, in their workspace, with no project. To hide a project instead, call \
         update_project with archived true."
    }
    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "project": {"type": "string", "minLength": 1, "maxLength": 200},
                "workspace": {"type": "string", "minLength": 1, "maxLength": 200}
            },
            "required": ["project"],
            "additionalProperties": false
        })
    }
    fn tier(&self) -> RiskTier {
        RiskTier::Destructive
    }
    async fn preview(&self, args: &Value) -> Result<ApprovalPreview, ToolError> {
        let tool = app_tools::DELETE_PROJECT;
        let db = task_db(&self.host)?;
        let (project, names) = project_arg(&self.host, tool, args, &db).await?;
        Ok(ApprovalPreview {
            label: Some(format!("Delete project “{}”", project.name)),
            details: json!({
                "project": project.name,
                "workspace": names.get(&project.workspace_id),
                "issues": issues_leave_text(issue_count(&project)),
            }),
        })
    }

    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        let tool = app_tools::DELETE_PROJECT;
        let db = task_db(&self.host)?;
        let (project, _) = project_arg(&self.host, tool, &args, &db).await?;
        let ids = db
            .project_task_ids(&project.id)
            .map_err(ToolError::Failed)?;
        let moved = db
            .delete_project(&project.id, &agent_actor(ctx))
            .map_err(ToolError::Failed)?;
        // Its issues lost their project: each is indexed again as stored.
        let data = store(&self.host).load().map_err(|e| tool_error(tool, e))?;
        for task in data.tasks.into_iter().filter(|t| ids.contains(&t.id)) {
            self.host
                .effects
                .calendar_changed(CalendarChange::TaskSaved(Box::new(task)));
        }
        self.host.effects.issues_changed();
        let what = issues_leave_text(moved);
        Ok(ToolOutput {
            text_for_model: format!(
                "Deleted project “{}” (id {}). {what}.",
                project.name, project.id
            ),
            summary_for_ui: format!("Deleted project “{}”", project.name),
            detail: Some(json!({ "id": project.id, "name": project.name, "issues": moved })),
        })
    }
}

// ── link_tasks / unlink_tasks ──────────────────────────────────────────────

/// The link a call names, read in the direction it is stored (`blocked_by` turned round).
struct LinkPlan {
    from: TodoItem,
    kind: &'static str,
    to: TodoItem,
}

impl LinkPlan {
    /// `SP-12 blocks SP-9`.
    fn sentence(&self) -> String {
        let (from, to) = (issue_ref(&self.from), issue_ref(&self.to));
        match self.kind {
            "blocks" => format!("{from} blocks {to}"),
            "relates" => format!("{from} relates to {to}"),
            _ => format!("{from} duplicates {to}"),
        }
    }
}

fn link_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "task": {"type": "string", "minLength": 1, "maxLength": 200},
            "kind": {"type": "string", "enum": LINK_KINDS},
            "target": {"type": "string", "minLength": 1, "maxLength": 200}
        },
        "required": ["task", "kind", "target"],
        "additionalProperties": false
    })
}

fn plan_link(host: &AgentHost, tool: &str, args: &Value) -> Result<LinkPlan, ToolError> {
    let task = str_arg(args, "task").ok_or_else(|| invalid(tool, "`task` is required"))?;
    let target = str_arg(args, "target").ok_or_else(|| invalid(tool, "`target` is required"))?;
    let kind = str_arg(args, "kind").ok_or_else(|| invalid(tool, "`kind` is required"))?;
    let data = store(host).load().map_err(|e| tool_error(tool, e))?;
    let a = resolve_task(&data, task)?.clone();
    let b = resolve_task(&data, target)?.clone();
    let (from, kind, to) = match kind {
        "blocks" => (a, "blocks", b),
        "blocked_by" => (b, "blocks", a),
        "relates" => (a, "relates", b),
        "duplicate_of" => (a, "duplicate_of", b),
        other => {
            return Err(invalid(
                tool,
                format!("`kind` {other:?}: use {}", LINK_KINDS.join(", ")),
            ))
        }
    };
    Ok(LinkPlan { from, kind, to })
}

/// The stored link `plan` names, as (from, to): `relates` is found either way round.
fn stored_link(db: &TaskDb, plan: &LinkPlan) -> Result<Option<(String, String)>, ToolError> {
    let links = db.links(Some(&plan.from.id)).map_err(ToolError::Failed)?;
    Ok(links
        .into_iter()
        .find(|l| {
            l.kind == plan.kind
                && ((l.from == plan.from.id && l.to == plan.to.id)
                    || (plan.kind == "relates" && l.from == plan.to.id && l.to == plan.from.id))
        })
        .map(|l| (l.from, l.to)))
}

pub struct LinkTasksTool {
    host: Arc<AgentHost>,
}

/// A link check refused (a task linked to itself, a chain of blocks that would wait for
/// itself) or a link already there, before the user is asked.
fn check_new_link(tool: &str, db: &TaskDb, plan: &LinkPlan) -> Result<(), ToolError> {
    db.check_link(&plan.from.id, plan.kind, &plan.to.id)
        .map_err(|e| invalid(tool, e))?;
    if stored_link(db, plan)?.is_some() {
        return Err(ToolError::Failed(format!(
            "{} already; nothing to change.",
            plan.sentence()
        )));
    }
    Ok(())
}

#[async_trait]
impl HostTool for LinkTasksTool {
    fn name(&self) -> &'static str {
        app_tools::LINK_TASKS
    }
    fn label(&self) -> &'static str {
        "Link tasks"
    }
    fn label_template(&self) -> &'static str {
        "Linking {task} and {target}"
    }
    fn description(&self) -> &'static str {
        "Link two issues (ids or keys like THE-12 from list_tasks): task blocks target, task is \
         blocked_by target, task relates to target, or task is a duplicate_of target. A block \
         that would make an issue wait for itself is refused with the chain. To make one a \
         sub-issue of another, use update_task's parent."
    }
    fn schema(&self) -> Value {
        link_schema()
    }
    fn tier(&self) -> RiskTier {
        RiskTier::Write
    }
    fn edits_locally(&self) -> bool {
        true
    }
    async fn preview(&self, args: &Value) -> Result<ApprovalPreview, ToolError> {
        let tool = app_tools::LINK_TASKS;
        let db = task_db(&self.host)?;
        let plan = plan_link(&self.host, tool, args)?;
        check_new_link(tool, &db, &plan)?;
        Ok(ApprovalPreview {
            label: Some(plan.sentence()),
            details: json!({
                "task": issue_name(&plan.from),
                "link": plan.sentence(),
                "target": issue_name(&plan.to),
            }),
        })
    }

    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        let tool = app_tools::LINK_TASKS;
        let db = task_db(&self.host)?;
        let plan = plan_link(&self.host, tool, &args)?;
        check_new_link(tool, &db, &plan)?;
        db.link(&plan.from.id, plan.kind, &plan.to.id, &agent_actor(ctx))
            .map_err(|e| invalid(tool, e))?;
        self.host.effects.issues_changed();
        reveal_task(ctx, &plan.from);
        Ok(ToolOutput {
            text_for_model: format!("Linked: {}. In Tasks: {SHOWN_TO_USER}", plan.sentence()),
            summary_for_ui: plan.sentence(),
            detail: Some(json!({ "from": plan.from.id, "kind": plan.kind, "to": plan.to.id })),
        })
    }
}

pub struct UnlinkTasksTool {
    host: Arc<AgentHost>,
}

/// The stored link to remove, or why there is none.
fn existing_link(db: &TaskDb, plan: &LinkPlan) -> Result<(String, String), ToolError> {
    stored_link(db, plan)?.ok_or_else(|| {
        ToolError::Failed(format!(
            "There is no such link: {} is not stored. Call list_tasks with key to see an \
             issue's links.",
            plan.sentence()
        ))
    })
}

#[async_trait]
impl HostTool for UnlinkTasksTool {
    fn name(&self) -> &'static str {
        app_tools::UNLINK_TASKS
    }
    fn label(&self) -> &'static str {
        "Unlink tasks"
    }
    fn label_template(&self) -> &'static str {
        "Unlinking {task} and {target}"
    }
    fn description(&self) -> &'static str {
        "Remove a link between two issues that link_tasks (or the user) made: the same task, \
         kind and target."
    }
    fn schema(&self) -> Value {
        link_schema()
    }
    fn tier(&self) -> RiskTier {
        RiskTier::Write
    }
    fn edits_locally(&self) -> bool {
        true
    }
    async fn preview(&self, args: &Value) -> Result<ApprovalPreview, ToolError> {
        let tool = app_tools::UNLINK_TASKS;
        let db = task_db(&self.host)?;
        let plan = plan_link(&self.host, tool, args)?;
        existing_link(&db, &plan)?;
        Ok(ApprovalPreview {
            label: Some(format!("Unlink: {}", plan.sentence())),
            details: json!({
                "task": issue_name(&plan.from),
                "link": format!("no longer: {}", plan.sentence()),
                "target": issue_name(&plan.to),
            }),
        })
    }

    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        let tool = app_tools::UNLINK_TASKS;
        let db = task_db(&self.host)?;
        let plan = plan_link(&self.host, tool, &args)?;
        let (from, to) = existing_link(&db, &plan)?;
        db.unlink(&from, plan.kind, &to, &agent_actor(ctx))
            .map_err(ToolError::Failed)?;
        self.host.effects.issues_changed();
        reveal_task(ctx, &plan.from);
        Ok(ToolOutput {
            text_for_model: format!(
                "Unlinked: {} no longer. In Tasks: {SHOWN_TO_USER}",
                plan.sentence()
            ),
            summary_for_ui: format!("Unlinked: {}", plan.sentence()),
            detail: Some(json!({ "from": from, "kind": plan.kind, "to": to })),
        })
    }
}

// ── task_history ───────────────────────────────────────────────────────────

/// Who made a recorded change, in the user's words.
fn actor_words(actor: &str) -> &'static str {
    match actor {
        "user" => "you",
        "agent" => "Shodh",
        "automation" => "an automation",
        "import" => "the move to the app database",
        _ => "the app",
    }
}

fn change_line(change: &TaskChange, issue: Option<String>) -> Value {
    let show = |v: &Value| {
        if change.field == "owner" {
            owner_value_words(v)
        } else {
            v.clone()
        }
    };
    json!({
        "at": change.at,
        "by": actor_words(&change.actor),
        "issue": issue,
        "field": change.field,
        "before": show(&change.before),
        "after": show(&change.after),
        "reason": change.reason,
    })
}

pub struct TaskHistoryTool {
    host: Arc<AgentHost>,
}

#[async_trait]
impl HostTool for TaskHistoryTool {
    fn name(&self) -> &'static str {
        app_tools::TASK_HISTORY
    }
    fn label(&self) -> &'static str {
        "Task history"
    }
    fn label_template(&self) -> &'static str {
        "Reading the history[ of {task}][ of {project}]"
    }
    fn description(&self) -> &'static str {
        "What changed on an issue (task: an id or key) or on a project and its issues \
         (project: an id or name; workspace narrows a name), newest first: when, who (you, \
         Shodh, an automation, the app), the field, before and after, and the reason when one \
         was given. Give task or project."
    }
    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "task": {"type": "string", "minLength": 1, "maxLength": 200},
                "project": {"type": "string", "minLength": 1, "maxLength": 200},
                "workspace": {"type": "string", "minLength": 1, "maxLength": 200},
                "limit": {"type": "integer", "minimum": 1, "maximum": MAX_LIST}
            },
            "additionalProperties": false
        })
    }
    fn tier(&self) -> RiskTier {
        RiskTier::Read
    }

    async fn execute(&self, args: Value, _ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        let tool = app_tools::TASK_HISTORY;
        let db = task_db(&self.host)?;
        let limit = limit_arg(&args, DEFAULT_LIST, MAX_LIST);
        let (of, total, lines) = match (str_arg(&args, "task"), str_arg(&args, "project")) {
            (Some(task), None) => {
                let data = store(&self.host).load().map_err(|e| tool_error(tool, e))?;
                let task = resolve_task(&data, task)?;
                let changes = db.history(&task.id).map_err(ToolError::Failed)?;
                let lines: Vec<Value> = changes
                    .iter()
                    .rev()
                    .take(limit)
                    .map(|c| change_line(c, None))
                    .collect();
                (issue_name(task), changes.len(), lines)
            }
            (None, Some(_)) => {
                let (project, _) = project_arg(&self.host, tool, &args, &db).await?;
                let changes = db.project_history(&project.id).map_err(ToolError::Failed)?;
                let lines: Vec<Value> = changes
                    .iter()
                    .take(limit)
                    .map(|c| {
                        let issue =
                            c.task_id
                                .as_ref()
                                .map(|_| match (&c.task_key, &c.task_title) {
                                    (Some(key), Some(title)) => format!("{key} “{title}”"),
                                    (Some(key), None) => key.clone(),
                                    (None, Some(title)) => format!("“{title}”"),
                                    (None, None) => "a deleted issue".to_string(),
                                });
                        change_line(&c.change, issue)
                    })
                    .collect();
                (format!("project “{}”", project.name), changes.len(), lines)
            }
            _ => return Err(invalid(tool, "give task or project (one of them)")),
        };
        let more = if total > lines.len() {
            format!(" Showing the newest {}.", lines.len())
        } else {
            String::new()
        };
        let body = serde_json::to_string(&lines)
            .map_err(|e| ToolError::Failed(format!("Could not encode the history: {e}")))?;
        Ok(ToolOutput {
            text_for_model: format!(
                "{} of {of}.{more}\n{body}",
                plural(total, "change", "changes")
            ),
            summary_for_ui: format!("{} of {of}", plural(total, "change", "changes")),
            detail: Some(json!({ "total": total, "changes": lines })),
        })
    }
}

// ── show_tasks ─────────────────────────────────────────────────────────────

fn view_words(view: &str) -> &'static str {
    match view {
        "my" => "My issues",
        "shodh" => "Shodh's issues",
        "projects" => "Projects",
        _ => "All issues",
    }
}

pub struct ShowTasksTool {
    host: Arc<AgentHost>,
}

#[async_trait]
impl HostTool for ShowTasksTool {
    fn name(&self) -> &'static str {
        app_tools::SHOW_TASKS
    }
    fn label(&self) -> &'static str {
        "Show tasks"
    }
    fn label_template(&self) -> &'static str {
        "Opening Tasks[ at {view!}]"
    }
    fn description(&self) -> &'static str {
        "Open Tasks' issue views for the user and highlight what you point at: a view (my: \
         the user's open issues, shodh: issues assigned to you, all, projects: the projects \
         list), a workspace's issues (an id or name), a project's page (an id or name from \
         list_projects), or an issue's page (an id or key from list_tasks). Give at least one."
    }
    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "view": {"type": "string", "enum": ISSUE_VIEWS},
                "workspace": {"type": "string", "minLength": 1, "maxLength": 200},
                "project": {"type": "string", "minLength": 1, "maxLength": 200},
                "task": {"type": "string", "minLength": 1, "maxLength": 200}
            },
            "additionalProperties": false
        })
    }
    fn tier(&self) -> RiskTier {
        RiskTier::Read
    }

    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        let tool = app_tools::SHOW_TASKS;
        let view = str_arg(&args, "view");
        if let Some(v) = view {
            if !ISSUE_VIEWS.contains(&v) {
                return Err(invalid(
                    tool,
                    format!("`view` {v:?}: use {}", ISSUE_VIEWS.join(", ")),
                ));
            }
        }
        let (workspace_value, project_value, task_value) = (
            str_arg(&args, "workspace"),
            str_arg(&args, "project"),
            str_arg(&args, "task"),
        );
        if view.is_none()
            && workspace_value.is_none()
            && project_value.is_none()
            && task_value.is_none()
        {
            return Err(invalid(
                tool,
                "give a view, a workspace, a project or a task",
            ));
        }
        let mut workspace: Option<Workspace> = None;
        if let Some(value) = workspace_value {
            let workspaces = all_workspaces(&self.host).await?;
            workspace = Some(resolve_workspace(&workspaces, value)?.clone());
        }
        let mut project: Option<ProjectSummary> = None;
        if project_value.is_some() {
            let db = task_db(&self.host)?;
            project = Some(project_arg(&self.host, tool, &args, &db).await?.0);
        }
        let mut task: Option<TodoItem> = None;
        if let Some(value) = task_value {
            let data = store(&self.host).load().map_err(|e| tool_error(tool, e))?;
            task = Some(resolve_task(&data, value)?.clone());
        }
        let label = match (&task, &project, &workspace) {
            (Some(t), _, _) => issue_name(t),
            (None, Some(p), _) => format!("project “{}”", p.name),
            (None, None, Some(w)) => format!("workspace “{}”", w.name),
            (None, None, None) => view_words(view.unwrap_or("all")).to_string(),
        };
        let focus = task
            .as_ref()
            .map(|t| t.id.clone())
            .or_else(|| project.as_ref().map(|p| p.id.clone()));
        let workspace_id = workspace
            .as_ref()
            .map(|w| w.id.clone())
            .or_else(|| project.as_ref().map(|p| p.workspace_id.clone()));
        let target = NavigationTarget::Issues {
            view: view.map(str::to_string),
            workspace_id: workspace_id.clone(),
            project_id: project.as_ref().map(|p| p.id.clone()),
            task_id: task.as_ref().map(|t| t.id.clone()),
        };
        emit_shown(ctx, "tasks", focus, Some(target), Some(&label));
        Ok(ToolOutput {
            text_for_model: format!("Tasks at {label}: {SHOWN_TO_USER}"),
            summary_for_ui: format!("Opened Tasks at {label}"),
            detail: Some(json!({
                "view": view,
                "workspaceId": workspace_id,
                "projectId": project.as_ref().map(|p| p.id.clone()),
                "taskId": task.as_ref().map(|t| t.id.clone()),
            })),
        })
    }
}

#[cfg(test)]
#[path = "issues_tests.rs"]
mod tests;
