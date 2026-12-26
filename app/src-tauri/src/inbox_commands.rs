//! The Inbox: managed state, the commands of the Inbox panel, and [`post`] /
//! [`resolve`] for the parts of the app that create items (approvals in the agent
//! event forwarder, background work when it finishes).
//!
//! Items live in `<app_data_dir>/shodh.db` (see `shodh_rag::inbox`); the store opens
//! on first use with the database path and key the audit log was opened with. Pending
//! memory suggestions and notices ([`crate::notices`]) are not stored here:
//! [`inbox_list`] reads them where they are kept and merges them in. Every change is broadcast as [`INBOX_CHANGED_EVENT`].
//!
//! Desktop notifications go through [`crate::notifications`]: the agent event forwarder
//! announces an approval there (its one button, Review, opens the conversation; Approve /
//! Deny live in the Inbox and in the chat), and [`post`] hands it every item, so a folder's
//! indexing or sync that ended is announced as finished work or a problem. A notification
//! is about the same id as its item, so an item that goes takes it back.

use std::path::PathBuf;
use std::sync::Arc;

use chrono::Utc;
use serde_json::json;
use shodh_rag::audit::AuditKey;
use shodh_rag::harness::code_mode::{REVIEW_NOTE_KEY, REVIEW_TOKEN_KEY};
use shodh_rag::inbox::{
    aggregate, InboxItem, InboxKind, InboxLink, InboxResult, InboxStatus, InboxStore, NewInboxItem,
};
use shodh_rag::user_memory::learn::{ProposalAction, ProposalStatus, ProposalView};
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::sync::OnceCell;

use crate::audit_commands::AuditState;
use crate::calendar_store::{CalendarData, CalendarStore};
use crate::memory_learn::LearnState;

/// Emitted (no payload) after any Inbox item was added, changed or removed.
pub const INBOX_CHANGED_EVENT: &str = "inbox-changed";

/// Most pending memory suggestions shown in the Inbox (the Memory page lists all).
const MAX_MEMORY_ITEMS: usize = 50;

/// Managed state: the Inbox store, opened on first use.
#[derive(Clone)]
pub struct InboxState {
    inner: Arc<Inner>,
}

struct Inner {
    store: OnceCell<Arc<InboxStore>>,
    database: Option<(PathBuf, Option<AuditKey>)>,
}

impl InboxState {
    /// State over the database the audit log opened (`None` when it could not be opened).
    pub fn new(audit: &AuditState) -> Self {
        Self {
            inner: Arc::new(Inner {
                store: OnceCell::new(),
                database: audit.database(),
            }),
        }
    }

    async fn store(&self) -> Result<Arc<InboxStore>, String> {
        self.inner
            .store
            .get_or_try_init(|| async {
                let (path, key) = self.inner.database.clone().ok_or_else(|| {
                    "The Inbox needs the app database (shodh.db), which could not be opened; \
                     see the audit page."
                        .to_string()
                })?;
                let store =
                    tokio::task::spawn_blocking(move || InboxStore::open(&path, key.as_ref()))
                        .await
                        .map_err(|e| format!("Opening the Inbox failed: {e}"))?
                        .map_err(|e| e.to_string())?;
                Ok(Arc::new(store))
            })
            .await
            .cloned()
    }

    /// Runs `call` against the store on the blocking pool.
    async fn run<T, F>(&self, call: F) -> Result<T, String>
    where
        T: Send + 'static,
        F: FnOnce(&InboxStore) -> InboxResult<T> + Send + 'static,
    {
        let store = self.store().await?;
        tokio::task::spawn_blocking(move || call(&store))
            .await
            .map_err(|e| format!("The Inbox task failed: {e}"))?
            .map_err(|e| e.to_string())
    }
}

/// Tells the Inbox to read its items again.
pub(crate) fn broadcast(app: &AppHandle) {
    if let Err(e) = app.emit(INBOX_CHANGED_EVENT, ()) {
        tracing::warn!(target: "shodh::inbox", error = %e, "inbox change not broadcast");
    }
}

/// Adds or updates an item and tells the Inbox. Failures are logged: the Inbox is a
/// view of work that already happened and never fails that work. The item may also
/// raise a desktop notification ([`crate::notifications::on_inbox_item`]).
pub async fn post(app: &AppHandle, item: NewInboxItem) {
    crate::notifications::on_inbox_item(app, &item);
    let state = app.state::<InboxState>().inner().clone();
    let id = item.id.clone();
    match state.run(move |store| store.put(&item, Utc::now())).await {
        Ok(_) => broadcast(app),
        Err(e) => {
            tracing::warn!(target: "shodh::inbox", id = %id, error = %e, "inbox item not saved")
        }
    }
}

/// Removes an item (it was answered elsewhere) and tells the Inbox.
pub async fn resolve(app: &AppHandle, id: String) {
    crate::notifications::withdraw(app, &id);
    let state = app.state::<InboxState>().inner().clone();
    match state.run(move |store| store.remove(&id)).await {
        Ok(true) => broadcast(app),
        Ok(false) => {}
        Err(e) => tracing::warn!(target: "shodh::inbox", error = %e, "inbox item not removed"),
    }
}

/// Removes the items of `kind` whose id starts with `prefix`, and tells the Inbox
/// when any went.
pub async fn resolve_prefixed(app: &AppHandle, kind: InboxKind, prefix: String) {
    crate::notifications::withdraw_prefixed(app, &prefix);
    let state = app.state::<InboxState>().inner().clone();
    match state
        .run(move |store| store.remove_prefixed(kind, &prefix))
        .await
    {
        Ok(0) => {}
        Ok(_) => broadcast(app),
        Err(e) => tracing::warn!(target: "shodh::inbox", error = %e, "inbox items not removed"),
    }
}

/// Removes the approvals of a session (its run ended or it closed).
pub async fn resolve_session_approvals(app: &AppHandle, session_id: &str) {
    let state = app.state::<InboxState>().inner().clone();
    let prefix = approval_prefix(session_id);
    crate::notifications::withdraw_prefixed(app, &prefix);
    match state
        .run(move |store| store.remove_prefixed(InboxKind::Approval, &prefix))
        .await
    {
        Ok(0) => {}
        Ok(_) => broadcast(app),
        Err(e) => tracing::warn!(target: "shodh::inbox", error = %e, "inbox approvals not removed"),
    }
}

/// On launch: drop the previous run's approvals, mark interrupted work, prune.
pub fn recover_on_launch(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let state = app.state::<InboxState>().inner().clone();
        match state.run(|store| store.recover(Utc::now())).await {
            Ok(0) => {}
            Ok(_) => broadcast(&app),
            Err(e) => tracing::warn!(target: "shodh::inbox", error = %e, "inbox not recovered"),
        }
    });
}

fn approval_prefix(session_id: &str) -> String {
    format!("approval:{session_id}:")
}

/// Open shows the conversation.
pub fn conversation_link(conversation_id: &str) -> InboxLink {
    InboxLink::new(
        "ask",
        Some(json!({ "kind": "conversation", "conversationId": conversation_id })),
    )
}

/// Open shows the file in the Library's viewer.
pub fn document_link(path: &str) -> InboxLink {
    InboxLink::new("library", Some(json!({ "kind": "document", "path": path })))
}

/// The Inbox item of an export: ready (Open shows the file) or failed (Open shows the
/// conversation that asked for it).
pub fn export_item(
    key: &str,
    ok: bool,
    summary: &str,
    path: Option<&str>,
    conversation_id: &str,
) -> NewInboxItem {
    let (status, title, link) = match (ok, path) {
        (true, Some(path)) => (InboxStatus::Done, "Export ready", document_link(path)),
        _ => (
            InboxStatus::Failed,
            "The export failed",
            conversation_link(conversation_id),
        ),
    };
    work_item(
        format!("export:{key}"),
        InboxKind::Export,
        status,
        title,
        Some(path.map_or_else(|| summary.to_string(), str::to_string)),
        Some(link),
    )
}

/// An item of background work (indexing, tables, the graph, an export, an install).
pub fn work_item(
    id: String,
    kind: InboxKind,
    status: InboxStatus,
    title: impl Into<String>,
    detail: Option<String>,
    link: Option<InboxLink>,
) -> NewInboxItem {
    NewInboxItem {
        id,
        kind,
        status,
        title: title.into(),
        detail,
        link,
        data: json!({}),
    }
}

/// `data` key of a failure that ended by itself (one answer failed, one push was
/// rejected, a rate limit that lifts on its own): nothing the user owns stays stopped,
/// so the Inbox shows it under Info, not Attention (`features/inbox/model.ts` `tabOf`).
pub const ONE_OFF_KEY: &str = "oneOff";

/// Marks `item` as a one-off failure ([`ONE_OFF_KEY`]), keeping the rest of its data.
pub fn one_off(mut item: NewInboxItem) -> NewInboxItem {
    if !item.data.is_object() {
        item.data = json!({});
    }
    item.data[ONE_OFF_KEY] = json!(true);
    item
}

/// Inbox id of an approval.
pub fn approval_id(session_id: &str, step_id: &str) -> String {
    format!("{}{step_id}", approval_prefix(session_id))
}

/// The Inbox item of an approval the assistant is waiting for. A Code
/// command prompt that lists files changed without review (`preview`) is
/// only shown in full in the conversation, so approving from the Inbox
/// marks nothing reviewed; the item says so.
pub fn approval_item(
    session_id: &str,
    conversation_id: &str,
    step_id: &str,
    label: &str,
    tool: &str,
    preview: &serde_json::Value,
) -> NewInboxItem {
    let unreviewed = preview.get(REVIEW_NOTE_KEY).is_some();
    let own_prompt = preview.get(REVIEW_TOKEN_KEY).is_some() && !unreviewed;
    let detail = if own_prompt {
        "Open the conversation to see all of it and answer.".to_string()
    } else if unreviewed {
        format!(
            "The assistant waits for your approval ({tool}). Files changed without your review are listed in the conversation; approving here runs it but does not mark them reviewed."
        )
    } else {
        format!("The assistant waits for your approval ({tool}).")
    };
    NewInboxItem {
        id: approval_id(session_id, step_id),
        kind: InboxKind::Approval,
        status: InboxStatus::NeedsYou,
        title: if label.trim().is_empty() {
            format!("Approve {tool}?")
        } else {
            label.to_string()
        },
        detail: Some(detail),
        link: Some(conversation_link(conversation_id)),
        // The tool says what granting the step would allow: the phone link's
        // Approvals read (`approvals_pending`) classifies it with it, and an item
        // without one is never answerable from a phone.
        data: json!({
            "sessionId": session_id,
            "stepId": step_id,
            "tool": tool,
            "conversationId": conversation_id,
            // Answered only in the prompt that shows everything (sending mail).
            "ownPrompt": own_prompt,
        }),
    }
}

/// The approvals waiting for an answer: the phone's Approvals, read over the
/// phone link (`approvals_pending`), including those asked before the phone
/// connected.
pub async fn pending_approvals(app: &AppHandle) -> Result<Vec<InboxItem>, String> {
    let state = app.state::<InboxState>().inner().clone();
    let items = state.run(|store| store.list()).await?;
    Ok(items
        .into_iter()
        .filter(|i| i.kind == InboxKind::Approval && i.status == InboxStatus::NeedsYou)
        .collect())
}

/// The Inbox item of a pending memory suggestion.
fn memory_item(view: &ProposalView) -> InboxItem {
    let title = match &view.action {
        ProposalAction::Remember { text, .. } => format!("Remember: {text}"),
        ProposalAction::Revise { text, .. } => format!("Update memory: {text}"),
        ProposalAction::Link { a_text, b_text, .. } => {
            format!("Link memories: “{a_text}” and “{b_text}”")
        }
        ProposalAction::Resolve {
            keep_text,
            retire_text,
            ..
        } => format!("Keep “{keep_text}” over “{retire_text}”"),
        ProposalAction::Archive { text, .. } => format!("Archive faded memory: {text}"),
    };
    let at = view
        .created_at
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    InboxItem {
        id: format!("memory:{}", view.id),
        kind: InboxKind::Memory,
        status: InboxStatus::NeedsYou,
        title,
        detail: Some("Memory suggestion".to_string()),
        link: Some(InboxLink::new("settings", None)),
        data: json!({ "suggestionId": view.id, "conversationId": view.conversation_id }),
        created_at: at.clone(),
        updated_at: at,
    }
}

/// `data` key on every memory item when more suggestions are pending than the Inbox
/// lists: the Attention count then reads "50+" (`features/inbox/model.ts`), never a
/// number lower than what waits.
pub const MEMORY_CAPPED_KEY: &str = "capped";

/// The first `max` memory items; when there were more, each kept one is marked
/// [`MEMORY_CAPPED_KEY`].
fn cap_memory_items(mut items: Vec<InboxItem>, max: usize) -> Vec<InboxItem> {
    if items.len() <= max {
        return items;
    }
    items.truncate(max);
    for item in &mut items {
        if !item.data.is_object() {
            item.data = json!({});
        }
        item.data[MEMORY_CAPPED_KEY] = json!(true);
    }
    items
}

async fn pending_memory_items(learn: &LearnState) -> Vec<InboxItem> {
    // Learning off or its store unavailable: no suggestions to show, not an error.
    let Ok(learner) = learn.learner().await else {
        return Vec::new();
    };
    // One more than shown, to know whether more are pending than the Inbox lists.
    match learner.list(&[ProposalStatus::Pending], MAX_MEMORY_ITEMS + 1) {
        Ok(views) => cap_memory_items(views.iter().map(memory_item).collect(), MAX_MEMORY_ITEMS),
        Err(e) => {
            tracing::warn!(target: "shodh::inbox", error = %e, "memory suggestions not read");
            Vec::new()
        }
    }
}

/// Everything in the Inbox: stored items, pending memory suggestions and notices, in order.
#[tauri::command]
pub async fn inbox_list(
    app: AppHandle,
    inbox: State<'_, InboxState>,
    learn: State<'_, LearnState>,
) -> Result<Vec<InboxItem>, String> {
    let mut stored = inbox.run(|store| store.list()).await?;
    // A reminder whose task was done or deleted since it rang waits on nothing.
    if stored.iter().any(|i| i.kind == InboxKind::Reminder) {
        if let Some(calendar) = read_calendar(&app).await {
            let settled = settled_reminders(&stored, &calendar);
            if !settled.is_empty() {
                stored.retain(|i| !settled.contains(&i.id));
                inbox
                    .run(move |store| {
                        for id in &settled {
                            store.remove(id)?;
                        }
                        Ok(())
                    })
                    .await?;
            }
        }
    }
    let mut live = pending_memory_items(&learn).await;
    live.extend(crate::notices::inbox_items(&app).await);
    Ok(aggregate(stored, live))
}

/// The calendar, or `None` when it cannot be read (reminders are then kept).
async fn read_calendar(app: &AppHandle) -> Option<CalendarData> {
    let dir = crate::profile::app_data_dir(app).ok()?;
    let store = CalendarStore::in_dir(&dir);
    match tokio::task::spawn_blocking(move || store.load()).await {
        Ok(Ok(data)) => Some(data),
        Ok(Err(e)) => {
            tracing::debug!(target: "shodh::inbox", error = %e, "calendar not read");
            None
        }
        Err(_) => None,
    }
}

/// Ids of reminder items whose task is completed or no longer exists.
fn settled_reminders(items: &[InboxItem], calendar: &CalendarData) -> Vec<String> {
    items
        .iter()
        .filter(|item| item.kind == InboxKind::Reminder)
        .filter(|item| {
            let task_id = item.data.get("taskId").and_then(|t| t.as_str());
            !calendar
                .tasks
                .iter()
                .any(|t| Some(t.id.as_str()) == task_id && t.status != "completed")
        })
        .map(|item| item.id.clone())
        .collect()
}

/// Removes a stored item (Dismiss on a finished item or a reminder). True when it was
/// there. Memory suggestions are dismissed by rejecting them, notices by a No.
#[tauri::command]
pub async fn inbox_dismiss(
    id: String,
    app: AppHandle,
    inbox: State<'_, InboxState>,
) -> Result<bool, String> {
    crate::notifications::withdraw(&app, &id);
    let removed = inbox.run(move |store| store.remove(&id)).await?;
    if removed {
        broadcast(&app);
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approvals_of_a_session_share_a_prefix_no_other_session_has() {
        let item = approval_item(
            "s1",
            "conv-1",
            "step-9",
            "Write notes.md",
            "write_file",
            &json!({}),
        );
        assert_eq!(item.id, "approval:s1:step-9");
        assert!(item.id.starts_with(&approval_prefix("s1")));
        assert!(!approval_id("s11", "x").starts_with(&approval_prefix("s1")));
        assert_eq!(item.status, InboxStatus::NeedsYou);
        assert_eq!(
            item.link,
            Some(InboxLink::new(
                "ask",
                Some(json!({ "kind": "conversation", "conversationId": "conv-1" }))
            ))
        );
        assert_eq!(item.data["stepId"], "step-9");
        assert_eq!(item.data["sessionId"], "s1");
        assert_eq!(item.data["tool"], "write_file");
        assert_eq!(item.data["conversationId"], "conv-1");
        let unnamed = approval_item("s1", "c", "a", " ", "run_command", &json!({}));
        assert_eq!(unnamed.title, "Approve run_command?");
    }

    #[test]
    fn an_inbox_approval_says_it_marks_nothing_reviewed() {
        let plain = approval_item("s1", "c", "a", "Run: pytest", "run_command", &json!({}));
        assert!(!plain.detail.unwrap().contains("reviewed"));
        let listed = approval_item(
            "s1",
            "c",
            "a",
            "Run: pytest",
            "run_command",
            &json!({ REVIEW_NOTE_KEY: "Approving runs this command", "changed_without_review": ["conftest.py"] }),
        );
        assert!(listed
            .detail
            .unwrap()
            .contains("approving here runs it but does not mark them reviewed"));
    }

    /// Sending mail: the Inbox points to the prompt that shows it, and offers no yes.
    #[test]
    fn an_approval_with_its_own_prompt_is_answered_there() {
        let send = approval_item(
            "s1",
            "c",
            "a",
            "Send an email",
            "email_send",
            &json!({ REVIEW_TOKEN_KEY: "t", "email": { "text": "private words" } }),
        );
        assert_eq!(send.data["ownPrompt"], true);
        let stored = format!("{send:?}");
        assert!(!stored.contains("private words"), "{stored}");
        let plain = approval_item("s1", "c", "a", "Run: pytest", "run_command", &json!({}));
        assert_eq!(plain.data["ownPrompt"], false);
    }

    #[test]
    fn reminders_of_done_or_deleted_tasks_are_settled() {
        let task = |id: &str, status: &str| {
            serde_json::from_value::<crate::calendar_store::TodoItem>(json!({
                "id": id, "title": id, "status": status, "createdAt": "2026-10-01T00:00:00Z", "updatedAt": "2026-10-01T00:00:00Z"
            }))
            .unwrap()
        };
        let calendar = CalendarData {
            tasks: vec![task("open", "pending"), task("done", "completed")],
            events: Vec::new(),
        };
        let reminder = |task_id: &str| InboxItem {
            id: format!("reminder:{task_id}"),
            kind: InboxKind::Reminder,
            status: InboxStatus::NeedsYou,
            title: task_id.into(),
            detail: None,
            link: None,
            data: json!({ "taskId": task_id }),
            created_at: String::new(),
            updated_at: String::new(),
        };
        let mut export = reminder("open");
        export.id = "export:1".into();
        export.kind = InboxKind::Export;
        let items = vec![
            reminder("open"),
            reminder("done"),
            reminder("deleted"),
            export,
        ];
        assert_eq!(
            settled_reminders(&items, &calendar),
            ["reminder:done", "reminder:deleted"]
        );
    }

    /// The rows `recover` leaves for work stopped by a close, exactly as `inbox_list`
    /// sends them. `app/tests/inbox.test.ts` reads the same file and checks that they
    /// land in Info, so a restart never raises the bell.
    #[test]
    fn work_stopped_at_close_matches_the_fixture_the_inbox_tabs_read() {
        use chrono::TimeZone;
        let dir = tempfile::tempdir().unwrap();
        let store = InboxStore::open(&dir.path().join("shodh.db"), None).unwrap();
        let started = Utc.with_ymd_and_hms(2026, 11, 23, 9, 0, 0).unwrap();
        // The working items of a folder's first index and of the citation graph, as
        // `enhanced_rag_commands` and `graph_commands` post them.
        for item in [
            work_item(
                "indexing:s1".into(),
                InboxKind::Indexing,
                InboxStatus::Working,
                "Indexing Papers",
                None,
                Some(InboxLink::new(
                    "library",
                    Some(json!({ "kind": "source", "sourceId": "s1" })),
                )),
            ),
            work_item(
                "citation_graph".into(),
                InboxKind::CitationGraph,
                InboxStatus::Working,
                "Building the citation graph",
                Some("3 indexed PDFs".into()),
                Some(InboxLink::new("library", None)),
            ),
        ] {
            store.put(&item, started).unwrap();
        }
        store
            .recover(started + chrono::Duration::minutes(5))
            .unwrap();
        let sent = serde_json::to_value(store.list().unwrap()).unwrap();
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../tests/fixtures/inbox/stopped-at-close.json");
        let fixture: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(
            sent,
            fixture,
            "{}",
            serde_json::to_string_pretty(&sent).unwrap()
        );
    }

    #[test]
    fn memory_items_past_the_cap_are_cut_and_marked_capped() {
        let memory = |n: usize| InboxItem {
            id: format!("memory:p{n}"),
            kind: InboxKind::Memory,
            status: InboxStatus::NeedsYou,
            title: format!("Remember: {n}"),
            detail: None,
            link: None,
            data: json!({ "suggestionId": format!("p{n}") }),
            created_at: String::new(),
            updated_at: String::new(),
        };
        let at_cap: Vec<InboxItem> = (0..MAX_MEMORY_ITEMS).map(memory).collect();
        let kept = cap_memory_items(at_cap.clone(), MAX_MEMORY_ITEMS);
        assert_eq!(
            kept, at_cap,
            "exactly at the cap: nothing cut, nothing marked"
        );

        let over: Vec<InboxItem> = (0..=MAX_MEMORY_ITEMS).map(memory).collect();
        let kept = cap_memory_items(over, MAX_MEMORY_ITEMS);
        assert_eq!(kept.len(), MAX_MEMORY_ITEMS);
        assert_eq!(kept[0].id, "memory:p0", "the first ones are kept");
        assert!(kept.iter().all(
            |i| i.data[MEMORY_CAPPED_KEY] == json!(true) && i.data["suggestionId"].is_string()
        ));
    }

    #[test]
    fn a_one_off_mark_keeps_the_items_data() {
        let item = NewInboxItem {
            id: "slack:model:T1".into(),
            kind: InboxKind::Connector,
            status: InboxStatus::Failed,
            title: "A Slack answer failed".into(),
            detail: None,
            link: None,
            data: json!({ "connector": "slack" }),
        };
        let marked = one_off(item.clone());
        assert_eq!(marked.data, json!({ "connector": "slack", "oneOff": true }));
        let bare = one_off(NewInboxItem {
            data: serde_json::Value::Null,
            ..item
        });
        assert_eq!(bare.data, json!({ "oneOff": true }));
    }

    #[test]
    fn an_export_opens_its_file_when_ready_and_its_chat_when_it_failed() {
        let ready = export_item("s1:e1", true, "Saved a.pdf", Some("C:/out/a.pdf"), "c1");
        assert_eq!(ready.id, "export:s1:e1");
        assert_eq!(ready.status, InboxStatus::Done);
        assert_eq!(ready.link, Some(document_link("C:/out/a.pdf")));
        assert_eq!(ready.detail.as_deref(), Some("C:/out/a.pdf"));
        let failed = export_item("s1:e2", false, "No folder", None, "c1");
        assert_eq!(failed.status, InboxStatus::Failed);
        assert_eq!(failed.link, Some(conversation_link("c1")));
        assert_eq!(failed.detail.as_deref(), Some("No folder"));
    }
}
