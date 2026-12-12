//! The `AgentEvent` contract shared by the Rust harness and the React transcript.
//!
//! Every event is serialised as a JSON object with a `type` discriminator in
//! snake_case and camelCase field names. Optional fields are always present
//! (`null` when absent) so the TypeScript mirror in
//! `app/src/features/agent/events.ts` can rely on every key existing.

use serde::{Deserialize, Serialize};

use super::provider_error::ProviderError;

/// Risk tier of a host tool. Decides whether a call needs user approval.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RiskTier {
    /// Runs without approval.
    Read,
    /// Needs approval unless the profile allows writes.
    Write,
    /// Always needs approval.
    Destructive,
}

/// Terminal state of a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    Completed,
    Aborted,
    Error,
}

/// State of a single task-list item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanStatus {
    Pending,
    InProgress,
    Done,
    /// The step cannot go on; the item's `reason` says why.
    Blocked,
}

/// How a command a Code session ran (`run_command`) ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommandState {
    /// The command exited by itself (with its exit code, when it has one).
    Done,
    /// The time limit ended it.
    TimedOut,
    /// The user stopped it.
    Stopped,
    /// A limit killed it (the note says which).
    Killed,
    /// It never started (the note says why).
    Refused,
}

/// Whether retrieved passages cover an information need.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoverageState {
    Covered,
    Missing,
}

/// One item of the run's task list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanItem {
    pub id: String,
    pub text: String,
    pub status: PlanStatus,
    /// The item is an information need of the question (a part the answer
    /// must find in the sources), checked against the retrieved passages.
    /// Absent in events from older builds.
    #[serde(default)]
    pub need: bool,
    /// For a need: whether a retrieved passage covers it, once checked.
    #[serde(default)]
    pub coverage: Option<CoverageState>,
    /// For a covered need: the passages that cover it, best first.
    #[serde(default)]
    pub evidence: Vec<u32>,
    /// Why a blocked item cannot go on, in the agent's words (set only for
    /// [`PlanStatus::Blocked`]). Absent in events from older builds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl PlanItem {
    /// A plain task-list item.
    pub fn task(id: impl Into<String>, text: impl Into<String>, status: PlanStatus) -> Self {
        Self {
            id: id.into(),
            text: text.into(),
            status,
            need: false,
            coverage: None,
            evidence: Vec::new(),
            reason: None,
        }
    }
}

/// How one claim of an answer relates to its sources.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClaimOutcome {
    /// The cited passages support it.
    Supported,
    /// The cited passages are on topic but support it only in part.
    Weak,
    /// The cited passages do not support it, or lack a number it states.
    Unsupported,
    /// A factual statement without a citation, in an answer built from sources.
    UncitedFactual,
    /// It cites a number that no source of this answer has.
    InvalidCitation,
    /// Its only sources cannot be checked (a search provider's answer fragments).
    Unchecked,
    /// It says the user has none of some of their own data ("You have no
    /// tasks") but no tool that reads that data succeeded in this answer
    /// (`grounding::absence`).
    UnverifiedAbsence,
}

/// How support was scored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScoringMethod {
    /// The local entailment (NLI) model on the cited text, plus number checks.
    Entailment,
    /// The local cross-encoder (relevance only, no entailment model
    /// installed), plus number checks.
    CrossEncoder,
    /// Word overlap and number checks only (the model is not installed).
    Lexical,
}

/// What a claim was written as.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClaimKind {
    Sentence,
    ListItem,
    TableRow,
}

/// The verdict on one claim.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClaimCheck {
    /// The text block (assistant message) the claim is in.
    pub message_id: String,
    /// The claim as plain text.
    pub text: String,
    /// Exact text of the message after which the claim's flag goes.
    pub anchor: String,
    pub kind: ClaimKind,
    pub outcome: ClaimOutcome,
    /// Passage numbers it cites.
    pub cited: Vec<u32>,
    /// Cited numbers that no passage of this answer has.
    pub invalid: Vec<u32>,
    /// Best support score of the cited passages, 0..=1.
    pub support: Option<f32>,
    /// With the entailment model: the highest contradiction probability of
    /// the cited text it read. Model output for evaluation, not a verdict
    /// (it is unreliable on notation and on text cut off mid-passage).
    pub contradiction: Option<f32>,
    /// Numbers it states that its cited passages do not contain.
    pub missing_numbers: Vec<String>,
    /// For a flagged claim: the passage that comes closest to supporting it.
    pub closest: Option<u32>,
    pub closest_score: Option<f32>,
    /// For an unsupported claim: a passage of the run that supports it at
    /// the supported threshold although the cited ones do not (the answer
    /// cited the wrong passage). The outcome stays unsupported; the
    /// transcript offers to cite this passage instead. Absent in reports
    /// saved before it existed.
    #[serde(default)]
    pub suggested: Option<u32>,
    /// The support score the check gave the claim against `suggested`, by
    /// the same method as `support`: the claim's support once the user cites
    /// that passage instead. Absent in reports saved before it existed.
    #[serde(default)]
    pub suggested_score: Option<f32>,
    /// With the entailment model: the highest contradiction probability of
    /// the `suggested` passage's windows (as `contradiction` is for the cited
    /// ones). Absent in reports saved before it existed.
    #[serde(default)]
    pub suggested_contradiction: Option<f32>,
}

/// Counts over the checked claims of one answer.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroundingSummary {
    /// Claims checked: every cited claim and every uncited factual one.
    pub checked: u32,
    pub supported: u32,
    pub weak: u32,
    pub unsupported: u32,
    pub uncited: u32,
    pub invalid: u32,
    pub unchecked: u32,
    /// (supported + weak / 2) / (checked − unchecked), 0..=1; `None` when
    /// nothing checkable was claimed.
    pub score: Option<f32>,
}

/// Coverage of one information need of the question.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NeedCheck {
    /// Task-list item id.
    pub id: String,
    pub text: String,
    pub state: CoverageState,
    /// Passages that cover it, best first.
    pub passages: Vec<u32>,
}

/// The grounding check of an answer after one round of answering.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroundingReport {
    /// 0 for the first answer, then one per follow-up turn.
    pub round: u32,
    /// The last check of the run: this is the answer's grounding.
    pub is_final: bool,
    pub method: ScoringMethod,
    pub summary: GroundingSummary,
    /// Checked claims, in reading order.
    pub claims: Vec<ClaimCheck>,
    pub needs: Vec<NeedCheck>,
    /// Text blocks (message ids) the claims come from.
    pub message_ids: Vec<String>,
    /// Text blocks replaced by a revised answer (kept in the transcript as
    /// an earlier draft).
    pub superseded_message_ids: Vec<String>,
}

/// Why the harness asked the model for a follow-up turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RevisionReason {
    /// Re-ground or remove flagged claims.
    Repair,
    /// Search for parts of the question that no passage covers.
    Coverage,
    /// Both.
    RepairAndCoverage,
    /// The answer did not search the user's documents: the app searched
    /// them for the question and asks for the answer from what it found.
    Retrieve,
}

/// Where a `navigated` event points inside a view. Serialised with a `kind`
/// discriminator in snake_case and camelCase fields; optional fields are
/// always present (`null` when absent).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum NavigationTarget {
    /// Open a document in the viewer, optionally at a page and passage.
    Document {
        path: String,
        page: Option<u32>,
        passage: Option<String>,
    },
    /// Show a calendar date, task or event: its sheet opens (`show_calendar`),
    /// or, `highlight_only` (after a write), its row is only highlighted, so
    /// nothing modal takes the user's focus.
    Calendar {
        date: Option<String>,
        task_id: Option<String>,
        event_id: Option<String>,
        /// Absent in events from builds before writes only highlighted.
        #[serde(default)]
        highlight_only: bool,
    },
    /// Open a saved conversation.
    Conversation { conversation_id: String },
    /// Show the audit log filtered to these event types, tool, range and text,
    /// with one entry (by its id) expanded and highlighted when given.
    Audit {
        types: Vec<String>,
        tool: Option<String>,
        from: Option<String>,
        to: Option<String>,
        text: Option<String>,
        /// Absent in events from builds before entries could be shown.
        #[serde(default)]
        entry_id: Option<u64>,
    },
    /// Show an indexed folder source in the Library.
    Source { source_id: String },
    /// Open a generated visual (gallery) in the focus pop-out, at a version (the latest
    /// when absent), or, `highlight_only` (after a write), highlight its card in the
    /// gallery without opening anything.
    Visual {
        visual_id: String,
        version: Option<u32>,
        /// Absent in events from builds before writes only highlighted.
        #[serde(default)]
        highlight_only: bool,
    },
    /// Open a workspace's page, at a tab (`overview`, `sources`, `chats`, `tasks`,
    /// `memory`, `visuals`, `results`; the overview when absent).
    Workspace {
        workspace_id: String,
        tab: Option<String>,
    },
    /// Open a creation in the Artifacts tab, at a version (the folder as it is
    /// now when absent) and a pane (`preview`, `files` or `versions`; the
    /// preview when absent).
    Artifact {
        artifact_id: String,
        version: Option<u32>,
        pane: Option<String>,
    },
    /// Show code of a workspace's code folder in the code pane: a file (`view`
    /// `file`) or its changes (`diff`; every changed file when `path` is
    /// absent), with lines `line` to `end_line` selected.
    Code {
        workspace_id: String,
        /// The conversation whose branch the changes are against (the last commit
        /// when absent).
        conversation_id: Option<String>,
        path: Option<String>,
        line: Option<u32>,
        end_line: Option<u32>,
        view: Option<String>,
    },
    /// Open a code review in the code pane, its code shown with the reviewed
    /// lines selected.
    Review { review_id: String },
    /// Open a design check's findings in the code pane.
    DesignCheck { check_id: String },
    /// Show a Settings section, with one item highlighted when given: a setting
    /// (its key, e.g. `theme`) or, in `memory`, a memory (its id).
    Setting {
        section: String,
        item: Option<String>,
    },
    /// Show a part of the Library: `snippets` (a snippet highlighted by its id),
    /// `graph` (the paper graph), `paper` (a paper's page, by its id) or `recall` (a
    /// coding session opened at a receipt, `<file>:<turn>`).
    Library {
        section: String,
        item: Option<String>,
    },
    /// Open the System status panel over the current view with `part`
    /// (`search`, `indexing`) highlighted. Its event's view is
    /// [`STATUS_VIEW`]: the panel is not a view of its own.
    Status { part: String },
    /// Open Automations with an automation highlighted, at one of its runs when `run_id`
    /// is set (the run page).
    Automation {
        automation_id: String,
        run_id: Option<String>,
    },
    /// Show Tasks' issue views: a view (`my`, `shodh`, `all` or `projects`), a
    /// workspace's issues, a project's page or an issue's page, highlighted.
    Issues {
        view: Option<String>,
        workspace_id: Option<String>,
        project_id: Option<String>,
        task_id: Option<String>,
    },
}

/// The `view` of a `navigated` event that opens the System status panel
/// ([`NavigationTarget::Status`]) and leaves the current view as it is.
pub const STATUS_VIEW: &str = "status";

/// Longest item label a `navigated` event carries (characters).
pub const MAX_NAVIGATION_LABEL_CHARS: usize = 40;

impl NavigationTarget {
    /// Every target kind, as serialised in `kind`. [`Self::kind`] is an
    /// exhaustive match, so a new variant cannot compile until it has a kind,
    /// and the coverage test checks this list against the frontend.
    pub const KINDS: [&'static str; 16] = [
        "document",
        "calendar",
        "conversation",
        "audit",
        "source",
        "visual",
        "workspace",
        "artifact",
        "code",
        "review",
        "design_check",
        "setting",
        "library",
        "status",
        "automation",
        "issues",
    ];

    /// This target's `kind`.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Document { .. } => "document",
            Self::Calendar { .. } => "calendar",
            Self::Conversation { .. } => "conversation",
            Self::Audit { .. } => "audit",
            Self::Source { .. } => "source",
            Self::Visual { .. } => "visual",
            Self::Workspace { .. } => "workspace",
            Self::Artifact { .. } => "artifact",
            Self::Code { .. } => "code",
            Self::Review { .. } => "review",
            Self::DesignCheck { .. } => "design_check",
            Self::Setting { .. } => "setting",
            Self::Library { .. } => "library",
            Self::Status { .. } => "status",
            Self::Automation { .. } => "automation",
            Self::Issues { .. } => "issues",
        }
    }
}

/// A normalised agent event. Produced from omp frames and from host-tool
/// execution, consumed by the transcript UI.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum AgentEvent {
    RunStarted {
        run_id: String,
        session_id: String,
        model: String,
        at_ms: u64,
        /// Shown to the user for the whole run, e.g. a data-handling warning
        /// about the selected model.
        warning: Option<String>,
    },
    TextDelta {
        run_id: String,
        message_id: String,
        delta: String,
    },
    /// Whether the text of `message_id` is the model's working note rather
    /// than the answer. A message that calls tools is interim: its text
    /// ("I'll search the contracts first") led into the calls, and the answer
    /// is the turn that follows them. Sent when the first tool call of the
    /// message is seen (`interim: true`), and with `interim: false` when a
    /// round ends without any other text, so its last interim text is the
    /// answer after all. Answer text is every text block not interim and not
    /// superseded by a revision.
    TextInterim {
        run_id: String,
        message_id: String,
        interim: bool,
    },
    Thinking {
        run_id: String,
        message_id: String,
        delta: String,
    },
    StepStarted {
        run_id: String,
        step_id: String,
        parent_step_id: Option<String>,
        tool: String,
        label: String,
        args: serde_json::Value,
        tier: RiskTier,
        at_ms: u64,
    },
    StepProgress {
        run_id: String,
        step_id: String,
        text: String,
    },
    StepFinished {
        run_id: String,
        step_id: String,
        ok: bool,
        summary: String,
        detail: Option<serde_json::Value>,
        duration_ms: u64,
        /// The call failed because its arguments did not fit the tool's
        /// schema (the runtime's or the host's validation): the model's
        /// mistake, which it usually corrects with its next call. The
        /// transcript shows such a step as retried once a later call of the
        /// same tool succeeds.
        #[serde(default)]
        invalid_arguments: bool,
    },
    ApprovalRequested {
        run_id: String,
        step_id: String,
        tool: String,
        label: String,
        tier: RiskTier,
        preview: serde_json::Value,
    },
    PlanUpdated {
        run_id: String,
        items: Vec<PlanItem>,
    },
    Navigated {
        run_id: String,
        view: String,
        focus: Option<String>,
        /// What to show inside the view. Absent in events from older
        /// builds, which only switched the view.
        #[serde(default)]
        target: Option<NavigationTarget>,
        /// The item shown, in the user's words ("Renew lease", "lease.pdf,
        /// page 4"), at most [`MAX_NAVIGATION_LABEL_CHARS`]: for the shell's
        /// "Shodh has … to show you" line. Never sent to the model.
        #[serde(default)]
        label: Option<String>,
    },
    Usage {
        run_id: String,
        input_tokens: u64,
        output_tokens: u64,
        cache_read_tokens: u64,
        cost_usd: f64,
    },
    /// The model finished a round of answering and the answer is being
    /// checked against its sources (the run is not over yet).
    GroundingStarted { run_id: String, round: u32 },
    /// The grounding check of the answer so far (after each round of
    /// answering; `report.is_final` on the last one, before `RunFinished`).
    Grounding {
        run_id: String,
        report: GroundingReport,
    },
    /// The harness asked the model for one more turn: to re-ground flagged
    /// claims and/or to search for uncovered parts of the question.
    RevisionStarted {
        run_id: String,
        round: u32,
        reason: RevisionReason,
        /// Flagged claims the model was asked to fix.
        flagged: u32,
        /// Information needs still without a covering passage.
        missing_needs: Vec<String>,
    },
    /// Memories from the user's long-term memory put in front of this run's question,
    /// by id (the UI reads their words live, so a forgotten memory's never stay in a
    /// conversation). Sent before the run starts; not sent when none were, unless memory
    /// was not ready (`not_ready`: it could not be read, or the search models were
    /// missing or late), which the answer shows.
    MemoriesUsed {
        run_id: String,
        ids: Vec<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        not_ready: bool,
    },
    /// A command of a Code session started in its own process; `step_id` is
    /// its `run_command` call.
    CommandStarted {
        run_id: String,
        step_id: String,
        /// The command's process run; `run_command_stop` takes it.
        command_id: String,
        command: String,
        /// Wall-clock limit in seconds.
        time_limit_secs: u64,
        /// The sandbox it runs in, in words
        /// ([`super::run_command::sandbox_text`]).
        sandbox: String,
        at_ms: u64,
    },
    /// Output of a running command: stdout and stderr interleaved as they
    /// arrived, sent at most about ten times a second.
    CommandOutput {
        run_id: String,
        step_id: String,
        command_id: String,
        text: String,
    },
    /// The command ended. `refused` ones did not run: no `CommandStarted`
    /// came before, except for a macOS command whose sandbox could not start
    /// it after its process was created.
    CommandFinished {
        run_id: String,
        step_id: String,
        command_id: String,
        state: CommandState,
        exit_code: Option<i32>,
        /// What acted on it, in words: the limit that killed it, why it was
        /// refused, or what a limit refused while it ran.
        note: Option<String>,
        duration_ms: u64,
    },
    RunFinished {
        run_id: String,
        status: RunStatus,
        duration_ms: u64,
        error: Option<String>,
        /// What kind of provider failure `error` is (rate limit, quota, bad key,
        /// unavailable model), so the UI can offer the next step.
        provider_error: Option<ProviderError>,
    },
}

impl AgentEvent {
    /// The run this event belongs to.
    pub fn run_id(&self) -> &str {
        match self {
            AgentEvent::RunStarted { run_id, .. }
            | AgentEvent::TextDelta { run_id, .. }
            | AgentEvent::TextInterim { run_id, .. }
            | AgentEvent::Thinking { run_id, .. }
            | AgentEvent::StepStarted { run_id, .. }
            | AgentEvent::StepProgress { run_id, .. }
            | AgentEvent::StepFinished { run_id, .. }
            | AgentEvent::ApprovalRequested { run_id, .. }
            | AgentEvent::PlanUpdated { run_id, .. }
            | AgentEvent::Navigated { run_id, .. }
            | AgentEvent::Usage { run_id, .. }
            | AgentEvent::GroundingStarted { run_id, .. }
            | AgentEvent::Grounding { run_id, .. }
            | AgentEvent::RevisionStarted { run_id, .. }
            | AgentEvent::MemoriesUsed { run_id, .. }
            | AgentEvent::CommandStarted { run_id, .. }
            | AgentEvent::CommandOutput { run_id, .. }
            | AgentEvent::CommandFinished { run_id, .. }
            | AgentEvent::RunFinished { run_id, .. } => run_id,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    /// The TypeScript mirror. Every key pinned below must appear in it.
    const TS_CONTRACT: &str = include_str!("../../../../app/src/features/agent/events.ts");

    fn samples() -> Vec<(AgentEvent, &'static str, Vec<&'static str>)> {
        vec![
            (
                AgentEvent::RunStarted {
                    run_id: "r".into(),
                    session_id: "s".into(),
                    model: "anthropic/claude".into(),
                    at_ms: 1,
                    warning: Some("careful".into()),
                },
                "run_started",
                vec!["runId", "sessionId", "model", "atMs", "warning"],
            ),
            (
                AgentEvent::TextDelta {
                    run_id: "r".into(),
                    message_id: "m".into(),
                    delta: "hi".into(),
                },
                "text_delta",
                vec!["runId", "messageId", "delta"],
            ),
            (
                AgentEvent::TextInterim {
                    run_id: "r".into(),
                    message_id: "m".into(),
                    interim: true,
                },
                "text_interim",
                vec!["runId", "messageId", "interim"],
            ),
            (
                AgentEvent::Thinking {
                    run_id: "r".into(),
                    message_id: "m".into(),
                    delta: "hmm".into(),
                },
                "thinking",
                vec!["runId", "messageId", "delta"],
            ),
            (
                AgentEvent::StepStarted {
                    run_id: "r".into(),
                    step_id: "st".into(),
                    parent_step_id: None,
                    tool: "search_documents".into(),
                    label: "Searching".into(),
                    args: json!({"query": "x"}),
                    tier: RiskTier::Read,
                    at_ms: 2,
                },
                "step_started",
                vec![
                    "runId",
                    "stepId",
                    "parentStepId",
                    "tool",
                    "label",
                    "args",
                    "tier",
                    "atMs",
                ],
            ),
            (
                AgentEvent::StepProgress {
                    run_id: "r".into(),
                    step_id: "st".into(),
                    text: "working".into(),
                },
                "step_progress",
                vec!["runId", "stepId", "text"],
            ),
            (
                AgentEvent::StepFinished {
                    run_id: "r".into(),
                    step_id: "st".into(),
                    ok: true,
                    summary: "3 passages".into(),
                    detail: Some(json!({"n": 3})),
                    duration_ms: 12,
                    invalid_arguments: false,
                },
                "step_finished",
                vec![
                    "runId",
                    "stepId",
                    "ok",
                    "summary",
                    "detail",
                    "durationMs",
                    "invalidArguments",
                ],
            ),
            (
                AgentEvent::ApprovalRequested {
                    run_id: "r".into(),
                    step_id: "st".into(),
                    tool: "create_task".into(),
                    label: "Creating task".into(),
                    tier: RiskTier::Write,
                    preview: json!({"title": "Pay invoice"}),
                },
                "approval_requested",
                vec!["runId", "stepId", "tool", "label", "tier", "preview"],
            ),
            (
                AgentEvent::PlanUpdated {
                    run_id: "r".into(),
                    items: vec![PlanItem {
                        id: "1".into(),
                        text: "Find the notice period".into(),
                        status: PlanStatus::InProgress,
                        need: true,
                        coverage: Some(CoverageState::Covered),
                        evidence: vec![3],
                        reason: None,
                    }],
                },
                "plan_updated",
                vec![
                    "runId", "items", "id", "text", "status", "need", "coverage", "evidence",
                ],
            ),
            (
                AgentEvent::Navigated {
                    run_id: "r".into(),
                    view: "calendar".into(),
                    focus: Some("task-1".into()),
                    target: Some(NavigationTarget::Calendar {
                        date: Some("2026-10-30".into()),
                        task_id: Some("task-1".into()),
                        event_id: None,
                        highlight_only: true,
                    }),
                    label: Some("Renew lease".into()),
                },
                "navigated",
                vec!["runId", "view", "focus", "target", "label"],
            ),
            (
                AgentEvent::Usage {
                    run_id: "r".into(),
                    input_tokens: 10,
                    output_tokens: 5,
                    cache_read_tokens: 2,
                    cost_usd: 0.01,
                },
                "usage",
                vec![
                    "runId",
                    "inputTokens",
                    "outputTokens",
                    "cacheReadTokens",
                    "costUsd",
                ],
            ),
            (
                AgentEvent::GroundingStarted {
                    run_id: "r".into(),
                    round: 0,
                },
                "grounding_started",
                vec!["runId", "round"],
            ),
            (
                AgentEvent::Grounding {
                    run_id: "r".into(),
                    report: sample_report(),
                },
                "grounding",
                vec!["runId", "report"],
            ),
            (
                AgentEvent::RevisionStarted {
                    run_id: "r".into(),
                    round: 1,
                    reason: RevisionReason::RepairAndCoverage,
                    flagged: 2,
                    missing_needs: vec!["Renewal fee".into()],
                },
                "revision_started",
                vec!["runId", "round", "reason", "flagged", "missingNeeds"],
            ),
            (
                AgentEvent::MemoriesUsed {
                    run_id: "r".into(),
                    ids: vec!["mem-1".into()],
                    not_ready: false,
                },
                "memories_used",
                vec!["runId", "ids"],
            ),
            (
                AgentEvent::MemoriesUsed {
                    run_id: "r".into(),
                    ids: Vec::new(),
                    not_ready: true,
                },
                "memories_used",
                vec!["runId", "ids", "notReady"],
            ),
            (
                AgentEvent::CommandStarted {
                    run_id: "r".into(),
                    step_id: "st".into(),
                    command_id: "c".into(),
                    command: "cargo test".into(),
                    time_limit_secs: 600,
                    sandbox: "Sandboxed".into(),
                    at_ms: 3,
                },
                "command_started",
                vec![
                    "runId",
                    "stepId",
                    "commandId",
                    "command",
                    "timeLimitSecs",
                    "sandbox",
                    "atMs",
                ],
            ),
            (
                AgentEvent::CommandOutput {
                    run_id: "r".into(),
                    step_id: "st".into(),
                    command_id: "c".into(),
                    text: "running 3 tests".into(),
                },
                "command_output",
                vec!["runId", "stepId", "commandId", "text"],
            ),
            (
                AgentEvent::CommandFinished {
                    run_id: "r".into(),
                    step_id: "st".into(),
                    command_id: "c".into(),
                    state: CommandState::Killed,
                    exit_code: None,
                    note: Some("memory limit (4096 MB)".into()),
                    duration_ms: 1200,
                },
                "command_finished",
                vec![
                    "runId",
                    "stepId",
                    "commandId",
                    "state",
                    "exitCode",
                    "note",
                    "durationMs",
                ],
            ),
            (
                AgentEvent::RunFinished {
                    run_id: "r".into(),
                    status: RunStatus::Completed,
                    duration_ms: 100,
                    error: None,
                    provider_error: None,
                },
                "run_finished",
                vec!["runId", "status", "durationMs", "error", "providerError"],
            ),
        ]
    }

    fn sample_report() -> GroundingReport {
        GroundingReport {
            round: 0,
            is_final: true,
            method: ScoringMethod::Entailment,
            summary: GroundingSummary {
                checked: 2,
                supported: 1,
                weak: 0,
                unsupported: 0,
                uncited: 0,
                invalid: 1,
                unchecked: 0,
                score: Some(0.5),
            },
            claims: vec![ClaimCheck {
                message_id: "m1".into(),
                text: "The fee is 90 EUR.".into(),
                anchor: "The fee is 90 EUR [7].".into(),
                kind: ClaimKind::Sentence,
                outcome: ClaimOutcome::InvalidCitation,
                cited: vec![7],
                invalid: vec![7],
                support: None,
                contradiction: Some(0.8),
                missing_numbers: vec!["90".into()],
                closest: Some(2),
                closest_score: Some(0.41),
                suggested: Some(2),
                suggested_score: Some(0.93),
                suggested_contradiction: Some(0.02),
            }],
            needs: vec![NeedCheck {
                id: "2".into(),
                text: "Renewal fee".into(),
                state: CoverageState::Missing,
                passages: vec![],
            }],
            message_ids: vec!["m1".into()],
            superseded_message_ids: vec![],
        }
    }

    /// Keys of the grounding report, at every level, as the TS mirror spells them.
    const REPORT_KEYS: [&str; 28] = [
        "round",
        "isFinal",
        "method",
        "summary",
        "claims",
        "needs",
        "messageIds",
        "supersededMessageIds",
        "checked",
        "supported",
        "weak",
        "unsupported",
        "uncited",
        "invalid",
        "unchecked",
        "score",
        "messageId",
        "anchor",
        "kind",
        "outcome",
        "cited",
        "support",
        "missingNumbers",
        "closest",
        "closestScore",
        "passages",
        "state",
        "contradiction",
    ];

    fn collect_keys(value: &Value, out: &mut std::collections::BTreeSet<String>) {
        match value {
            Value::Object(map) => {
                for (k, v) in map {
                    out.insert(k.clone());
                    collect_keys(v, out);
                }
            }
            Value::Array(items) => items.iter().for_each(|i| collect_keys(i, out)),
            _ => {}
        }
    }

    #[test]
    fn grounding_report_serialises_every_pinned_key_and_round_trips() {
        let value = serde_json::to_value(sample_report()).unwrap();
        let mut keys = std::collections::BTreeSet::new();
        collect_keys(&value, &mut keys);
        for key in REPORT_KEYS {
            assert!(keys.contains(key), "report is missing {key}: {value}");
            assert!(
                TS_CONTRACT.contains(&format!("{key}:")),
                "events.ts is missing report key {key}"
            );
        }
        assert_eq!(value["claims"][0]["outcome"], "invalid_citation");
        assert_eq!(value["claims"][0]["kind"], "sentence");
        assert_eq!(value["method"], "entailment");
        assert_eq!(value["needs"][0]["state"], "missing");
        // Optional in the TS mirror: reports saved before it existed lack it.
        assert_eq!(value["claims"][0]["suggested"], 2);
        assert!(value["claims"][0]["suggestedScore"].is_number());
        assert!(value["claims"][0]["suggestedContradiction"].is_number());
        for key in ["suggested", "suggestedScore", "suggestedContradiction"] {
            assert!(
                TS_CONTRACT.contains(&format!("{key}?:")),
                "events.ts is missing report key {key}"
            );
        }
        let back: GroundingReport = serde_json::from_value(value).unwrap();
        assert_eq!(back, sample_report());
    }

    #[test]
    fn claims_saved_before_the_suggested_passage_existed_still_load() {
        let mut value = serde_json::to_value(sample_report()).unwrap();
        let claim = value["claims"][0].as_object_mut().unwrap();
        claim.remove("suggested");
        claim.remove("suggestedScore");
        claim.remove("suggestedContradiction");
        let back: GroundingReport = serde_json::from_value(value).unwrap();
        assert_eq!(back.claims[0].suggested, None);
        assert_eq!(back.claims[0].suggested_score, None);
        assert_eq!(back.claims[0].suggested_contradiction, None);
        assert_eq!(back.claims[0].closest, Some(2));
    }

    #[test]
    fn plan_items_from_older_builds_parse_without_need_fields() {
        let old = json!({"type": "plan_updated", "runId": "r", "items": [{"id": "1", "text": "Search", "status": "done"}]});
        let event: AgentEvent = serde_json::from_value(old).unwrap();
        assert_eq!(
            event,
            AgentEvent::PlanUpdated {
                run_id: "r".into(),
                items: vec![PlanItem::task("1", "Search", PlanStatus::Done)],
            }
        );
    }

    #[test]
    fn a_blocked_item_carries_its_reason_and_others_leave_it_out() {
        let blocked = PlanItem {
            reason: Some("The build needs a key the user has not set".into()),
            ..PlanItem::task("2", "Run the build", PlanStatus::Blocked)
        };
        let value = serde_json::to_value(&blocked).unwrap();
        assert_eq!(value["status"], json!("blocked"));
        assert_eq!(
            value["reason"],
            json!("The build needs a key the user has not set")
        );
        let back: PlanItem = serde_json::from_value(value).unwrap();
        assert_eq!(back, blocked);
        let plain = serde_json::to_value(PlanItem::task("1", "Search", PlanStatus::Done)).unwrap();
        assert!(plain.get("reason").is_none(), "{plain}");
    }

    #[test]
    fn every_variant_round_trips_with_pinned_keys() {
        for (event, tag, keys) in samples() {
            let value = serde_json::to_value(&event).unwrap();
            assert_eq!(value["type"], Value::String(tag.to_string()), "{tag}");
            let object = value.as_object().unwrap();
            for key in &keys {
                let present = object.contains_key(*key)
                    || object.values().any(|v| {
                        v.as_array()
                            .map(|items| items.iter().any(|i| i.get(*key).is_some()))
                            .unwrap_or(false)
                    });
                assert!(present, "{tag} is missing key {key}: {value}");
            }
            let back: AgentEvent = serde_json::from_value(value).unwrap();
            assert_eq!(back, event);
        }
    }

    fn targets() -> Vec<(NavigationTarget, &'static str, Vec<&'static str>)> {
        vec![
            (
                NavigationTarget::Document {
                    path: "c:/docs/a.pdf".into(),
                    page: Some(4),
                    passage: Some("notice period".into()),
                },
                "document",
                vec!["path", "page", "passage"],
            ),
            (
                NavigationTarget::Calendar {
                    date: Some("2026-10-30".into()),
                    task_id: None,
                    event_id: Some("e1".into()),
                    highlight_only: true,
                },
                "calendar",
                vec!["date", "taskId", "eventId", "highlightOnly"],
            ),
            (
                NavigationTarget::Conversation {
                    conversation_id: "c1".into(),
                },
                "conversation",
                vec!["conversationId"],
            ),
            (
                NavigationTarget::Audit {
                    types: vec!["tool_call".into()],
                    tool: Some("web_search".into()),
                    from: None,
                    to: None,
                    text: None,
                    entry_id: Some(42),
                },
                "audit",
                vec!["types", "tool", "from", "to", "text", "entryId"],
            ),
            (
                NavigationTarget::Source {
                    source_id: "s1".into(),
                },
                "source",
                vec!["sourceId"],
            ),
            (
                NavigationTarget::Visual {
                    visual_id: "v1".into(),
                    version: Some(2),
                    highlight_only: false,
                },
                "visual",
                vec!["visualId", "version", "highlightOnly"],
            ),
            (
                NavigationTarget::Workspace {
                    workspace_id: "ws-1".into(),
                    tab: Some("sources".into()),
                },
                "workspace",
                vec!["workspaceId", "tab"],
            ),
            (
                NavigationTarget::Artifact {
                    artifact_id: "cr_1".into(),
                    version: Some(3),
                    pane: Some("files".into()),
                },
                "artifact",
                vec!["artifactId", "version", "pane"],
            ),
            (
                NavigationTarget::Code {
                    workspace_id: "ws-1".into(),
                    conversation_id: Some("c1".into()),
                    path: Some("src/lib.rs".into()),
                    line: Some(10),
                    end_line: Some(14),
                    view: Some("file".into()),
                },
                "code",
                vec![
                    "workspaceId",
                    "conversationId",
                    "path",
                    "line",
                    "endLine",
                    "view",
                ],
            ),
            (
                NavigationTarget::Review {
                    review_id: "rv_1".into(),
                },
                "review",
                vec!["reviewId"],
            ),
            (
                NavigationTarget::DesignCheck {
                    check_id: "dc_1".into(),
                },
                "design_check",
                vec!["checkId"],
            ),
            (
                NavigationTarget::Setting {
                    section: "memory".into(),
                    item: Some("mem-1".into()),
                },
                "setting",
                vec!["section", "item"],
            ),
            (
                NavigationTarget::Library {
                    section: "paper".into(),
                    item: Some("paper-1".into()),
                },
                "library",
                vec!["section", "item"],
            ),
            (
                NavigationTarget::Status {
                    part: "indexing".into(),
                },
                "status",
                vec!["part"],
            ),
            (
                NavigationTarget::Automation {
                    automation_id: "auto-1".into(),
                    run_id: Some("run-1".into()),
                },
                "automation",
                vec!["automationId", "runId"],
            ),
            (
                NavigationTarget::Issues {
                    view: None,
                    workspace_id: Some("ws-1".into()),
                    project_id: Some("proj-1".into()),
                    task_id: Some("t1".into()),
                },
                "issues",
                vec!["view", "workspaceId", "projectId", "taskId"],
            ),
        ]
    }

    #[test]
    fn navigation_targets_round_trip_with_pinned_keys() {
        for (target, kind, keys) in targets() {
            let value = serde_json::to_value(&target).unwrap();
            assert_eq!(value["kind"], Value::String(kind.to_string()));
            for key in keys {
                assert!(value.get(key).is_some(), "{kind} is missing {key}: {value}");
            }
            let back: NavigationTarget = serde_json::from_value(value).unwrap();
            assert_eq!(back, target);
            assert_eq!(target.kind(), kind);
        }
        // Every kind is round-tripped above, and KINDS lists each exactly once.
        let mut tested: Vec<&str> = targets().iter().map(|(_, kind, _)| *kind).collect();
        tested.sort_unstable();
        let mut kinds = NavigationTarget::KINDS.to_vec();
        kinds.sort_unstable();
        assert_eq!(tested, kinds);
    }

    #[test]
    fn targets_from_older_builds_open_as_before() {
        let old =
            json!({"kind": "calendar", "date": "2026-10-30", "taskId": "t1", "eventId": null});
        assert!(matches!(
            serde_json::from_value::<NavigationTarget>(old).unwrap(),
            NavigationTarget::Calendar {
                highlight_only: false,
                ..
            }
        ));
        let old = json!({"kind": "visual", "visualId": "v1", "version": null});
        assert!(matches!(
            serde_json::from_value::<NavigationTarget>(old).unwrap(),
            NavigationTarget::Visual {
                highlight_only: false,
                ..
            }
        ));
    }

    #[test]
    fn an_audit_target_from_an_older_build_has_no_entry() {
        let old = json!({"kind": "audit", "types": [], "tool": null, "from": null, "to": null, "text": "x"});
        match serde_json::from_value::<NavigationTarget>(old).unwrap() {
            NavigationTarget::Audit { entry_id, text, .. } => {
                assert_eq!(entry_id, None);
                assert_eq!(text.as_deref(), Some("x"));
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn navigated_without_a_target_still_parses() {
        let old = json!({"type": "navigated", "runId": "r", "view": "library", "focus": null});
        let event: AgentEvent = serde_json::from_value(old).unwrap();
        assert_eq!(
            event,
            AgentEvent::Navigated {
                run_id: "r".into(),
                view: "library".into(),
                focus: None,
                target: None,
                label: None,
            }
        );
        let value = serde_json::to_value(&event).unwrap();
        assert_eq!(value["target"], Value::Null);
    }

    #[test]
    fn optional_fields_serialise_as_null() {
        let event = AgentEvent::RunFinished {
            run_id: "r".into(),
            status: RunStatus::Aborted,
            duration_ms: 1,
            error: None,
            provider_error: None,
        };
        let value = serde_json::to_value(&event).unwrap();
        assert_eq!(value["error"], Value::Null);
        assert_eq!(value["providerError"], Value::Null);
        assert_eq!(value["status"], json!("aborted"));
    }

    #[test]
    fn enums_use_snake_case() {
        assert_eq!(
            serde_json::to_value(RiskTier::Destructive).unwrap(),
            json!("destructive")
        );
        assert_eq!(
            serde_json::to_value(PlanStatus::InProgress).unwrap(),
            json!("in_progress")
        );
        assert_eq!(
            serde_json::to_value(CommandState::TimedOut).unwrap(),
            json!("timed_out")
        );
    }

    #[test]
    fn typescript_mirror_declares_every_tag_and_key() {
        for (_, tag, keys) in samples() {
            assert!(
                TS_CONTRACT.contains(&format!("type: \"{tag}\"")),
                "events.ts is missing variant {tag}"
            );
            for key in keys {
                // Optional in TypeScript (`key?:`) when older saved runs lack it.
                assert!(
                    TS_CONTRACT.contains(&format!("{key}:"))
                        || TS_CONTRACT.contains(&format!("{key}?:")),
                    "events.ts is missing key {key} (variant {tag})"
                );
            }
        }
        for (_, kind, keys) in targets() {
            assert!(
                TS_CONTRACT.contains(&format!("kind: \"{kind}\"")),
                "events.ts is missing navigation target {kind}"
            );
            for key in keys {
                assert!(
                    TS_CONTRACT.contains(&format!("{key}:")),
                    "events.ts is missing key {key} (target {kind})"
                );
            }
        }
        for literal in [
            "\"read\"",
            "\"write\"",
            "\"destructive\"",
            "\"completed\"",
            "\"aborted\"",
            "\"error\"",
            "\"pending\"",
            "\"in_progress\"",
            "\"done\"",
            "\"covered\"",
            "\"missing\"",
            "\"supported\"",
            "\"weak\"",
            "\"unsupported\"",
            "\"uncited_factual\"",
            "\"invalid_citation\"",
            "\"unchecked\"",
            "\"entailment\"",
            "\"cross_encoder\"",
            "\"lexical\"",
            "\"sentence\"",
            "\"list_item\"",
            "\"table_row\"",
            "\"repair\"",
            "\"coverage\"",
            "\"repair_and_coverage\"",
            "\"timed_out\"",
            "\"stopped\"",
            "\"killed\"",
            "\"refused\"",
        ] {
            assert!(
                TS_CONTRACT.contains(literal),
                "events.ts is missing {literal}"
            );
        }
    }
}
