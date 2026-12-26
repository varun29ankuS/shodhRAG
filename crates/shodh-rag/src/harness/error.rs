//! Typed harness errors. Every message says what failed and, where there is
//! one, what the user can do about it.

use std::path::PathBuf;

#[derive(Debug, thiserror::Error)]
pub enum HarnessError {
    #[error("The agent runtime (omp {version}) is not installed at {path}. Install it with the agent runtime download, or set SHODH_OMP_PATH to a verified copy.")]
    BinaryMissing {
        path: PathBuf,
        version: &'static str,
    },

    /// The plain sentence comes first; the checksums stay in the fields and in the
    /// tracing log (`verify_binary`, `fetch_omp`) for diagnostics, never in the message a
    /// user reads (the audit log records that message).
    #[error("The answer engine on this computer doesn't match the official copy, so it may be damaged or changed, and Shodh won't run it. Download it again to replace it.")]
    HashMismatch {
        path: PathBuf,
        expected: String,
        actual: String,
    },

    #[error("Shodh has nothing to check the answer engine against on this platform ({0}). Download it through Shodh so it can be checked before it runs.")]
    NoPinnedHash(String),

    #[error("The agent runtime is not available for this platform ({0}).")]
    UnsupportedPlatform(String),

    #[error("Downloading the agent runtime failed: {0}")]
    Download(String),

    /// The download could not connect (offline, DNS, firewall) or timed out.
    #[error("Couldn't reach {0} to download the answer engine. Check the internet connection and try again.")]
    Unreachable(&'static str),

    #[error("No language model is configured. Choose a provider in Settings → Models.")]
    LlmDisabled,

    #[error("The {0} provider is not supported by the agent runtime. Choose OpenRouter, Anthropic, OpenAI, Google, xAI or a built-in model.")]
    UnsupportedProvider(String),

    #[error("No API key is set for {0}. Add it in Settings → Models.")]
    MissingApiKey(&'static str),

    #[error("The model id {0:?} is not valid.")]
    InvalidModel(String),

    #[error("The model {0} is not allowed: stealth models may log prompts for training. Choose another model, or select it again in the model picker and confirm that you accept this risk.")]
    DisallowedModel(String),

    #[error("Local-only mode is on, so the agent cannot use {0}, which sends data off this computer. Choose a local model (Ollama) in Settings → Models, or turn off Local-only mode in Settings → Privacy.")]
    LocalOnlyCloudModel(String),

    #[error("Unknown agent profile {0:?}.")]
    UnknownProfile(String),

    #[error("Starting the agent runtime failed: {0}")]
    Spawn(String),

    #[error("The agent runtime did not become ready: {0}")]
    NotReady(String),

    #[error("The agent runtime rejected {command}: {error}")]
    CommandFailed { command: String, error: String },

    #[error("The agent runtime did not answer {0} in time.")]
    Timeout(String),

    #[error("The agent session has ended. Start a new conversation turn to restart it.")]
    SessionClosed,

    #[error("An answer is already running. Steer it or interrupt it first.")]
    RunInProgress,

    #[error("Messages starting with '/' are reserved for runtime commands. Rephrase the message.")]
    SlashCommand,

    #[error("The message is empty.")]
    EmptyMessage,

    #[error(
        "The message is too long ({0} characters). Shorten it or attach the text as a document."
    )]
    MessageTooLong(usize),

    #[error("No approval is pending for step {0}.")]
    NoPendingApproval(String),

    /// A yes that did not come from the prompt itself, for a step that needs it to
    /// ([`crate::harness::tools::HostTool::needs_person`]).
    #[error("Open the chat to approve this: only its own prompt can.")]
    OnlyInItsPrompt,

    #[error("Agent session {0} does not exist.")]
    UnknownSession(String),

    #[error("Code mode cannot use the code folder: {0}")]
    CodeFolder(String),

    #[error("Code mode's safety checks did not start ({0}), so Code mode was not started. Switch this conversation to Research, or try again.")]
    CodeGuard(String),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("Could not encode a message for the agent runtime: {0}")]
    Encode(#[from] serde_json::Error),
}

impl From<super::tools::ApprovalError> for HarnessError {
    fn from(error: super::tools::ApprovalError) -> Self {
        use super::tools::ApprovalError;
        match error {
            ApprovalError::NotPending(step) => Self::NoPendingApproval(step),
            ApprovalError::OnlyInItsPrompt(_) => Self::OnlyInItsPrompt,
        }
    }
}
