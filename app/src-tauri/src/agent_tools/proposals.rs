//! `propose_items`: Shodh's suggestions under an answer (proactive PR 8a). A task to add,
//! a decision or a fact to keep, each shown as a card the user saves or dismisses
//! (`proposal_commands.rs` saves one, only when the user clicks Save).
//!
//! Safety, as for the memory tools: the tool writes nothing, and the model never supplies
//! where a suggestion came from. The conversation, the run and the step are the host's;
//! the model gives only the numbers of passages it cited, each checked against the
//! passages this answer was shown. A run that read documents or web pages marks its
//! suggestions as such, so the card says a decision or a fact came from a source.
//!
//! One call per answer: the cards are one set under one answer.

use std::collections::{HashSet, VecDeque};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::Local;
use serde_json::{json, Value};
use shodh_rag::harness::profile::app_tools;
use shodh_rag::harness::tools::{
    HostTool, RegistryError, ToolContext, ToolError, ToolOutput, ToolRegistry,
};
use shodh_rag::harness::RiskTier;

use super::calendar::{all_workspaces, new_task_workspace, store, workspace_names};
use super::issues::resolve_project;
use super::{invalid, str_arg, AgentHost};
use crate::calendar_store::{parse_moment, PRIORITIES};

/// Most suggestions under one answer.
pub const MAX_ITEMS: usize = 5;
/// Longest suggestion text, in characters.
pub const MAX_TEXT_CHARS: usize = 200;
/// Shortest suggestion text, in characters.
const MIN_TEXT_CHARS: usize = 3;
/// Most passages one suggestion cites.
pub const MAX_CITATIONS: usize = 5;
/// What a suggestion can be.
pub const KINDS: [&str; 3] = ["task", "decision", "fact"];
/// The `kind` of the step's detail, which the Ask view draws as cards.
pub const DETAIL_KIND: &str = "proposals";
/// Runs remembered as having made their suggestions (the newest, per process).
const REMEMBERED_RUNS: usize = 512;

/// When to suggest, and what each suggestion may hold (both descriptions).
macro_rules! when_and_what {
    () => {
        "Use it only when the chat holds a commitment (\"I'll re-run the \
    baselines\"), a decision (\"we'll use SIFT1M\") or a fact worth keeping, or when the user \
    asks what to do next; never for what documents or web pages say alone. kind: task (a \
    to-do; it may take workspace, project, due YYYY-MM-DD and priority, resolved as in \
    create_task), decision or fact (kept in memory). text: the task's title, or the decision \
    or fact in one short sentence. citations: the numbers of the passages it comes from, if \
    any. Call it once per answer, together with your last searches and before the answer's \
    text; do not repeat the suggestions in the answer."
    };
}

/// The description while learning asks: nothing is saved without the user's Save.
const DESCRIPTION_ASKS: &str = concat!(
    "Suggest up to 5 things to keep from this chat, shown to the user as cards under your \
     answer, each with Save and Dismiss. Nothing is saved unless the user clicks Save. ",
    when_and_what!()
);

/// The description under automatic learning: a decision or fact the user's own words back
/// is saved without a click (they can undo it); tasks and the rest wait for Save.
const DESCRIPTION_AUTOMATIC: &str = concat!(
    "Suggest up to 5 things to keep from this chat, shown to the user as cards under your \
     answer. A decision or fact the user stated or agreed to in their message is saved to \
     memory at once, and the user can undo it; tasks, and anything the user's own words do \
     not back, wait for the user's Save. ",
    when_and_what!()
);

/// Why a second call in one answer is refused.
pub const ALREADY_PROPOSED: &str = "Suggestions were already shown for this answer. Do not \
    call propose_items again; finish the answer.";

/// The fields only a task takes.
const TASK_FIELDS: [&str; 4] = ["workspace", "project", "due", "priority"];

pub(super) fn register(
    registry: &mut ToolRegistry,
    host: &Arc<AgentHost>,
) -> Result<(), RegistryError> {
    registry.register(Arc::new(ProposeItemsTool::new(host.clone())))?;
    Ok(())
}

pub struct ProposeItemsTool {
    host: Arc<AgentHost>,
    /// Runs that have made their suggestions, oldest first.
    proposed: Mutex<VecDeque<String>>,
}

impl ProposeItemsTool {
    pub fn new(host: Arc<AgentHost>) -> Self {
        Self {
            host,
            proposed: Mutex::new(VecDeque::new()),
        }
    }

    /// Notes that `run` made its suggestions; false when it already had.
    fn first_for(&self, run: &str) -> bool {
        let mut proposed = self.proposed.lock().unwrap_or_else(|e| e.into_inner());
        if proposed.iter().any(|r| r == run) {
            return false;
        }
        if proposed.len() >= REMEMBERED_RUNS {
            proposed.pop_front();
        }
        proposed.push_back(run.to_string());
        true
    }
}

/// The conversation of this call (the audited session's; the run id when unaudited), as
/// the memory tools name it.
fn conversation_id(ctx: &ToolContext) -> String {
    ctx.audit_scope()
        .map(|s| s.conversation_id.clone())
        .unwrap_or_else(|| ctx.run_id.clone())
}

/// The passages an item cites, each checked against this answer's: number, file, path,
/// page and whether it came from the web. No passage text is kept.
fn citations(
    tool: &str,
    item: &Value,
    ctx: &ToolContext,
    at: usize,
) -> Result<Vec<Value>, ToolError> {
    let Some(list) = item.get("citations") else {
        return Ok(Vec::new());
    };
    let list = list
        .as_array()
        .ok_or_else(|| invalid(tool, format!("items[{at}].citations: give passage numbers")))?;
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for value in list {
        let n = value
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .filter(|n| *n >= 1)
            .ok_or_else(|| {
                invalid(
                    tool,
                    format!("items[{at}].citations: passage numbers start at 1"),
                )
            })?;
        if !seen.insert(n) {
            continue;
        }
        let passage = ctx.cited_passage(n).ok_or_else(|| {
            invalid(
                tool,
                format!(
                    "items[{at}] cites [{n}], which is not a passage of this answer; cite only \
                     the numbers your searches gave, or none"
                ),
            )
        })?;
        out.push(json!({
            "n": n,
            "file": passage.file,
            "path": passage.path,
            "page": passage.page,
            "web": passage.web,
        }));
    }
    if out.len() > MAX_CITATIONS {
        return Err(invalid(
            tool,
            format!("items[{at}] cites more than {MAX_CITATIONS} passages"),
        ));
    }
    Ok(out)
}

/// A task item's fields, resolved as `create_task` resolves them: its workspace (the one
/// it names, else the chat's), its project (one of that workspace's), its due date and
/// priority.
async fn task_fields(
    host: &AgentHost,
    tool: &str,
    item: &Value,
    ctx: &ToolContext,
    at: usize,
) -> Result<Value, ToolError> {
    let workspace = new_task_workspace(host, tool, item, ctx).await?;
    let project = match str_arg(item, "project") {
        None => None,
        Some(name) => {
            let Some((workspace_id, _)) = &workspace else {
                return Err(invalid(
                    tool,
                    format!(
                        "items[{at}]: a project belongs to a workspace; give the task a workspace too"
                    ),
                ));
            };
            match store(host).task_db().cloned() {
                // Tasks are still kept in the calendar file: there are no projects yet,
                // and the name is kept as given, as `create_task` keeps it.
                None => Some(name.to_string()),
                Some(db) => {
                    let workspaces = all_workspaces(host).await?;
                    let projects = db.projects(None).map_err(ToolError::Failed)?;
                    let found = resolve_project(
                        tool,
                        &projects,
                        name,
                        Some(workspace_id),
                        &workspace_names(&workspaces),
                    )?;
                    Some(found.name.clone())
                }
            }
        }
    };
    let due = match str_arg(item, "due") {
        None => None,
        Some(due) => {
            parse_moment(due).ok_or_else(|| {
                invalid(
                    tool,
                    format!("items[{at}].due {due:?}: use YYYY-MM-DD or YYYY-MM-DDTHH:MM"),
                )
            })?;
            Some(due.trim().to_string())
        }
    };
    let (workspace_id, workspace_name) = match workspace {
        Some((id, name)) => (Some(id), Some(name)),
        None => (None, None),
    };
    Ok(json!({
        "workspaceId": workspace_id,
        "workspace": workspace_name,
        "project": project,
        "due": due,
        "priority": str_arg(item, "priority"),
    }))
}

/// "2 tasks and a decision".
fn kinds_words(items: &[Value]) -> String {
    let count = |kind: &str| items.iter().filter(|i| i["kind"] == kind).count();
    let parts: Vec<String> = [
        ("task", "a task", "tasks"),
        ("decision", "a decision", "decisions"),
        ("fact", "a fact", "facts"),
    ]
    .iter()
    .filter_map(|(kind, one, many)| match count(*kind) {
        0 => None,
        1 => Some(one.to_string()),
        n => Some(format!("{n} {many}")),
    })
    .collect();
    match parts.as_slice() {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

#[async_trait]
impl HostTool for ProposeItemsTool {
    fn name(&self) -> &'static str {
        app_tools::PROPOSE_ITEMS
    }
    fn label(&self) -> &'static str {
        "Suggest"
    }
    fn label_template(&self) -> &'static str {
        "Suggesting what to keep"
    }
    fn description(&self) -> &'static str {
        if crate::memory_learn::learning_is_automatic(&self.host.data_dir) {
            DESCRIPTION_AUTOMATIC
        } else {
            DESCRIPTION_ASKS
        }
    }
    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "items": {
                    "type": "array",
                    "minItems": 1,
                    "maxItems": MAX_ITEMS,
                    "items": {
                        "type": "object",
                        "properties": {
                            "kind": {"type": "string", "enum": KINDS},
                            "text": {
                                "type": "string",
                                "minLength": MIN_TEXT_CHARS,
                                "maxLength": MAX_TEXT_CHARS
                            },
                            "citations": {
                                "type": "array",
                                "maxItems": MAX_CITATIONS,
                                "items": {"type": "integer", "minimum": 1}
                            },
                            "workspace": {"type": ["string", "null"], "minLength": 1, "maxLength": 200},
                            "project": {"type": "string", "minLength": 1, "maxLength": 200},
                            "due": {"type": "string", "minLength": 10, "maxLength": 40},
                            "priority": {"type": "string", "enum": PRIORITIES}
                        },
                        "required": ["kind", "text"],
                        "additionalProperties": false
                    }
                }
            },
            "required": ["items"],
            "additionalProperties": false
        })
    }
    fn tier(&self) -> RiskTier {
        RiskTier::Read
    }

    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        let tool = app_tools::PROPOSE_ITEMS;
        let items = args
            .get("items")
            .and_then(Value::as_array)
            .ok_or_else(|| invalid(tool, "`items` is required"))?;
        if items.is_empty() || items.len() > MAX_ITEMS {
            return Err(invalid(tool, format!("give 1 to {MAX_ITEMS} items")));
        }
        let tainted = ctx.passages_issued() > 0;
        let mut shown = Vec::with_capacity(items.len());
        for (at, item) in items.iter().enumerate() {
            let kind = str_arg(item, "kind")
                .filter(|k| KINDS.contains(k))
                .ok_or_else(|| {
                    invalid(tool, format!("items[{at}].kind: task, decision or fact"))
                })?;
            let text = str_arg(item, "text").map(str::trim).unwrap_or_default();
            let chars = text.chars().count();
            if !(MIN_TEXT_CHARS..=MAX_TEXT_CHARS).contains(&chars) {
                return Err(invalid(
                    tool,
                    format!("items[{at}].text: {MIN_TEXT_CHARS} to {MAX_TEXT_CHARS} characters"),
                ));
            }
            let cited = citations(tool, item, ctx, at)?;
            let mut entry = json!({
                "idx": at,
                "kind": kind,
                "text": text,
                "citations": cited,
                "tainted": tainted,
            });
            if kind == "task" {
                entry["task"] = task_fields(&self.host, tool, item, ctx, at).await?;
            } else if let Some(field) = TASK_FIELDS.iter().find(|f| item.get(**f).is_some()) {
                return Err(invalid(
                    tool,
                    format!("items[{at}].{field} is for a task, not a {kind}"),
                ));
            }
            shown.push(entry);
        }
        // Checked last, so arguments the model must correct never use up the answer's call.
        if !self.first_for(&ctx.run_id) {
            return Err(ToolError::Forbidden(ALREADY_PROPOSED.to_string()));
        }
        let words = kinds_words(&shown);
        let count = shown.len();
        let detail = json!({
            "kind": DETAIL_KIND,
            "runId": ctx.run_id,
            "conversationId": conversation_id(ctx),
            "workspaceId": ctx.scope().workspace,
            "date": Local::now().date_naive().format("%Y-%m-%d").to_string(),
            "items": shown,
        });
        let kept = if crate::memory_learn::learning_is_automatic(&self.host.data_dir) {
            let own = ctx.scope().own_words.clone().unwrap_or_default();
            shown
                .iter()
                .filter(|i| i["kind"] != "task")
                .filter(|i| {
                    shodh_rag::user_memory::learn::extract::backs_suggestion(
                        &own,
                        i["text"].as_str().unwrap_or_default(),
                        tainted,
                    )
                })
                .count()
        } else {
            0
        };
        let saving = match kept {
            0 => "Nothing is saved until the user saves it.".to_string(),
            1 => "The decision or fact the user's words back is saved to memory now (they \
                  can undo it); the rest wait for Save."
                .to_string(),
            n => format!(
                "The {n} decisions or facts the user's words back are saved to memory now \
                 (they can undo them); the rest wait for Save."
            ),
        };
        Ok(ToolOutput {
            text_for_model: format!(
                "Shown to the user as {count} suggestion card{} under your answer ({words}). \
                 {saving} Do not repeat them in the answer text.",
                if count == 1 { "" } else { "s" }
            ),
            summary_for_ui: format!("Suggested {words}"),
            detail: Some(detail),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::testing;
    use super::*;
    use crate::task_db::{Actor, TaskDb};
    use shodh_rag::audit::AuditScope;
    use shodh_rag::harness::profile::AgentProfile;
    use shodh_rag::harness::tools::{ApprovalGate, CitedPassage, ToolAudit, ToolCall};
    use shodh_rag::workspaces::{NewWorkspace, WorkspaceAuthor};

    fn tool(t: &testing::TestHost) -> ProposeItemsTool {
        ProposeItemsTool::new(t.host.clone())
    }

    fn passage(file: &str) -> CitedPassage {
        CitedPassage {
            n: 0,
            file: file.to_string(),
            path: format!("C:/papers/{file}"),
            page: Some("4".to_string()),
            web: false,
            text: format!("A passage of {file}."),
            checkable: true,
        }
    }

    /// A host whose tasks are in its `shodh.db`, with a workspace "Thesis" and its project
    /// "Baselines".
    async fn host_with_project() -> (testing::TestHost, String) {
        let t = testing::host().await;
        let db = TaskDb::open(&t.dir.path().join("shodh.db"), None).unwrap();
        crate::task_db::use_database(&t.host.data_dir, Arc::new(db));
        let new = NewWorkspace {
            name: "Thesis".to_string(),
            ..NewWorkspace::default()
        };
        let workspace = t
            .host
            .workspaces
            .run(move |s| s.create(&new, WorkspaceAuthor::User))
            .await
            .unwrap();
        store(&t.host)
            .task_db()
            .unwrap()
            .create_project(&workspace.id, "Baselines", &Actor::user())
            .unwrap();
        (t, workspace.id)
    }

    /// Everything a suggestion could write to: tasks, memories' and the suggestions'
    /// tables, the Inbox and the audit's write events, as rows counted in `shodh.db`.
    fn written(t: &testing::TestHost) -> Vec<(String, i64)> {
        let conn = rusqlite::Connection::open(t.dir.path().join("shodh.db")).unwrap();
        [
            "task",
            "task_change",
            "chat_proposal",
            "inbox_items",
            "memory_proposals",
        ]
        .iter()
        .map(|table| {
            let n: i64 = conn
                .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
                .unwrap_or(-1);
            (table.to_string(), n)
        })
        .collect()
    }

    #[tokio::test]
    async fn propose_items_writes_nothing_and_navigates_nowhere() {
        let (t, workspace) = host_with_project().await;
        let before = written(&t);
        let tasks_before = store(&t.host).load().unwrap().tasks.len();
        let (ctx, mut rx) = testing::ctx();
        let three = ctx.cite_passage(passage("splits.pdf"));
        let out = tool(&t)
            .execute(
                json!({"items": [
                    {"kind": "task", "text": "Re-run baselines with the fixed split",
                     "workspace": workspace, "project": "Baselines", "due": "2026-12-12",
                     "priority": "high", "citations": [three]},
                    {"kind": "decision", "text": "Use SIFT1M as the main benchmark"},
                    {"kind": "fact", "text": "The dataset licence is CC BY 4.0", "citations": [three]}
                ]}),
                &ctx,
            )
            .await
            .unwrap();
        assert_eq!(written(&t), before, "no table changed");
        assert_eq!(store(&t.host).load().unwrap().tasks.len(), tasks_before);
        assert!(
            t.effects.calendar.lock().unwrap().is_empty(),
            "no calendar change told"
        );
        assert!(testing::no_navigation(&mut rx), "nothing opens");
        assert_eq!(
            out.summary_for_ui,
            "Suggested a task, a decision and a fact"
        );
        let detail = out.detail.unwrap();
        assert_eq!(detail["kind"], DETAIL_KIND);
        assert_eq!(detail["runId"], "run-1");
        let items = detail["items"].as_array().unwrap();
        assert_eq!(items.len(), 3);
        assert_eq!(items[0]["task"]["project"], "Baselines");
        assert_eq!(items[0]["task"]["workspace"], "Thesis");
        assert_eq!(items[0]["task"]["due"], "2026-12-12");
        assert_eq!(items[0]["citations"][0]["n"], three);
        assert_eq!(items[0]["citations"][0]["file"], "splits.pdf");
        assert_eq!(items[0]["citations"][0]["page"], "4");
        assert!(
            items[0]["citations"][0].get("text").is_none(),
            "no passage text kept"
        );
        assert_eq!(items[2]["tainted"], true, "the run read a document");
        assert!(out.text_for_model.contains("Do not repeat them"));
    }

    #[tokio::test]
    async fn the_model_cannot_supply_provenance_to_propose_items() {
        let t = testing::host().await;
        let registry = crate::agent_tools::build_registry(t.host.clone()).unwrap();
        let gate = ApprovalGate::default();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let ctx = ToolContext::new("run-7", "step-3", tx).with_audit(Some(ToolAudit {
            log: t.host.audit.clone().unwrap(),
            scope: AuditScope {
                principal: "local-owner".into(),
                conversation_id: "conv-42".into(),
                profile_id: "assistant".into(),
            },
        }));
        let call = |args: Value| ToolCall {
            tool: app_tools::PROPOSE_ITEMS.to_string(),
            args,
            call_index: 1,
        };
        for forged in [
            json!({"items": [{"kind": "decision", "text": "Use SIFT1M", "conversation_id": "other"}]}),
            json!({"items": [{"kind": "decision", "text": "Use SIFT1M", "source": {"turn_id": "t"}}]}),
            json!({"items": [{"kind": "decision", "text": "Use SIFT1M"}], "conversationId": "other"}),
        ] {
            let refused = registry
                .dispatch(
                    call(forged.clone()),
                    &AgentProfile::assistant(),
                    &gate,
                    &ctx,
                )
                .await;
            assert!(
                !refused.ok && refused.invalid_arguments,
                "{forged} must be refused"
            );
        }
        let out = registry
            .dispatch(
                call(json!({"items": [{"kind": "decision", "text": "Use SIFT1M"}]})),
                &AgentProfile::assistant(),
                &gate,
                &ctx,
            )
            .await;
        assert!(out.ok, "{}", out.text_for_model);
        let detail = out.detail.unwrap();
        assert_eq!(detail["runId"], "run-7", "the host names the run");
        assert_eq!(detail["conversationId"], "conv-42", "and the conversation");
        assert_eq!(detail["items"][0]["tainted"], false, "nothing was read");
    }

    #[tokio::test]
    async fn unknown_citations_and_unknown_projects_are_refused_with_the_valid_ones() {
        let (t, workspace) = host_with_project().await;
        let proposer = tool(&t);
        let (ctx, _rx) = testing::ctx();
        let one = ctx.cite_passage(passage("a.pdf"));
        let unknown = proposer
            .execute(
                json!({"items": [{"kind": "fact", "text": "Recall is 0.93", "citations": [one, 7]}]}),
                &ctx,
            )
            .await;
        match unknown {
            Err(ToolError::InvalidArguments { reasons, .. }) => {
                assert!(reasons.contains("[7]"), "{reasons}")
            }
            other => panic!("expected a refusal, got {other:?}"),
        }
        let project = proposer
            .execute(
                json!({"items": [{"kind": "task", "text": "Run ablations", "workspace": workspace,
                                  "project": "Ablations"}]}),
                &ctx,
            )
            .await;
        let refusal = format!("{project:?}");
        assert!(project.is_err());
        assert!(
            refusal.contains("Baselines"),
            "lists the valid projects: {refusal}"
        );
        let field = proposer
            .execute(
                json!({"items": [{"kind": "decision", "text": "Use SIFT1M", "due": "2026-12-12"}]}),
                &ctx,
            )
            .await;
        assert!(format!("{field:?}").contains("is for a task"));
        let due = proposer
            .execute(
                json!({"items": [{"kind": "task", "text": "Draft", "due": "next Friday!"}]}),
                &ctx,
            )
            .await;
        assert!(format!("{due:?}").contains("YYYY-MM-DD"));
        // The refusals spent nothing: the answer may still suggest, once.
        proposer
            .execute(
                json!({"items": [{"kind": "task", "text": "Draft the intro"}]}),
                &ctx,
            )
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn a_second_propose_items_in_one_answer_is_refused() {
        let t = testing::host().await;
        let proposer = tool(&t);
        let (ctx, _rx) = testing::ctx();
        let args = json!({"items": [{"kind": "task", "text": "Draft the intro"}]});
        proposer.execute(args.clone(), &ctx).await.unwrap();
        match proposer.execute(args.clone(), &ctx).await {
            Err(ToolError::Forbidden(reason)) => assert_eq!(reason, ALREADY_PROPOSED),
            other => panic!("expected a refusal, got {other:?}"),
        }
        let (tx, _rx2) = tokio::sync::mpsc::unbounded_channel();
        let next = ToolContext::new("run-2", "step-1", tx);
        proposer.execute(args, &next).await.unwrap();
    }

    #[tokio::test]
    async fn a_task_suggestion_lands_in_the_chats_workspace_by_default() {
        let (t, workspace) = host_with_project().await;
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let scope = shodh_rag::harness::tools::RunScope {
            workspace: Some(workspace.clone()),
            workspace_name: Some("Thesis".to_string()),
            ..shodh_rag::harness::tools::RunScope::default()
        };
        let ctx = ToolContext::new("run-ws", "step-1", tx).with_scope(Arc::new(scope));
        let out = tool(&t)
            .execute(
                json!({"items": [{"kind": "task", "text": "Run baselines", "project": "Baselines"}]}),
                &ctx,
            )
            .await
            .unwrap();
        let detail = out.detail.unwrap();
        assert_eq!(detail["workspaceId"], workspace);
        assert_eq!(detail["items"][0]["task"]["workspaceId"], workspace);
        assert_eq!(detail["items"][0]["task"]["project"], "Baselines");
    }

    #[test]
    fn kinds_are_counted_in_words() {
        let items =
            |kinds: &[&str]| -> Vec<Value> { kinds.iter().map(|k| json!({"kind": k})).collect() };
        assert_eq!(kinds_words(&items(&["task"])), "a task");
        assert_eq!(
            kinds_words(&items(&["task", "task", "decision"])),
            "2 tasks and a decision"
        );
        assert_eq!(kinds_words(&items(&["fact", "fact"])), "2 facts");
    }
}
