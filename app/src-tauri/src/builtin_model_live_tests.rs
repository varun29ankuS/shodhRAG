//! What a built-in model has to read before it answers: the assistant's own prompt and
//! tools, as a chat sends them ([`AgentProfile::for_small_context`]).
//!
//! The live test downloads the smallest offered model, the engine and the agent runtime
//! as the app does, and prints the prompt's tokens and the time to the first word. CI
//! runs it on Windows, on a processor alone (`cargo test ... -- --ignored
//! builtin_model_live_tests`).

use std::ffi::OsString;
use std::sync::Arc;
use std::time::{Duration, Instant};

use shodh_rag::embeddings::model_store::HttpByteSource;
use shodh_rag::harness::endpoint;
use shodh_rag::harness::profile::SHORT_TOOLS;
use shodh_rag::harness::sidecar::{fetch_omp, LaunchSpec, OmpLayout, Thinking};
use shodh_rag::harness::tools::plan::UPDATE_PLAN;
use shodh_rag::harness::tools::search::SEARCH_DOCUMENTS;
use shodh_rag::harness::tools::ToolRegistry;
use shodh_rag::harness::{
    select_model, AgentEvent, AgentHarness, AgentProfile, OmpSession, RunStatus, SessionConfig,
};
use shodh_rag::llm::{ApiProvider, LLMMode};
use shodh_rag::local_models::catalog::{Sampling, CONTEXT_TOKENS, MODELS};
use shodh_rag::local_models::process::GuardCommand;
use shodh_rag::local_models::{CancellationToken, Connection, LocalModels};
use tokio::sync::mpsc::UnboundedReceiver;

use crate::agent_session_commands::{fixed_text, warm_runtime, EmailTools};
use crate::agent_tools::{build_registry, testing, AGENT_CANNOT_DO};

/// The longest one answer may take: its tool calls are read and written on a processor.
const ANSWER: Duration = Duration::from_secs(10 * 60);

/// The system prompt and the tools' definitions, as text.
fn prompt(registry: &ToolRegistry, profile: &AgentProfile) -> (String, String) {
    let system = profile.system_prompt(&registry.capability_manifest(profile, AGENT_CANNOT_DO));
    let tools = serde_json::to_string(&registry.definitions(profile)).unwrap();
    (system, tools)
}

/// The fixed part of every question leaves at least three quarters of the context for the
/// conversation, what its tools return and the answer.
#[tokio::test]
async fn the_prompt_of_a_built_in_model_leaves_room_for_the_question() {
    let host = testing::host().await;
    let registry = build_registry(host.host.clone()).unwrap();
    let full = AgentProfile::assistant();
    let short = full.clone().for_small_context();
    for tool in SHORT_TOOLS {
        assert!(registry.offers(tool, &short), "{tool}");
    }
    assert_eq!(registry.definitions(&short).len(), SHORT_TOOLS.len());
    let length = |profile: &AgentProfile| {
        let (system, tools) = prompt(&registry, profile);
        println!(
            "system prompt {} characters, tools {} characters",
            system.len(),
            tools.len()
        );
        system.len() + tools.len()
    };
    let (full, short) = (length(&full), length(&short));
    assert!(short < full);
    // JSON and English take more than three characters a token.
    let tokens = short / 3;
    assert!(
        tokens <= CONTEXT_TOKENS as usize / 4,
        "{short} characters, about {tokens} tokens"
    );
    // The same every time: the model reads a prompt it has already read only once.
    let again = AgentProfile::assistant().for_small_context();
    assert_eq!(
        prompt(&registry, &again),
        prompt(&build_registry(host.host.clone()).unwrap(), &again)
    );
}

/// This test binary as the program that ends the model's server with it (macOS, Linux).
#[test]
#[ignore = "started by the live test"]
fn guard_entry() {
    #[cfg(unix)]
    if std::env::var_os(shodh_rag::local_models::process::GUARD_COMMAND_VAR).is_some() {
        shodh_rag::local_models::process::guard_main();
    }
}

fn guard() -> GuardCommand {
    let args = [
        "builtin_model_live_tests::guard_entry",
        "--exact",
        "--ignored",
        "--nocapture",
        "--test-threads=1",
    ];
    GuardCommand {
        program: std::env::current_exe().unwrap(),
        args: args.iter().map(OsString::from).collect(),
        env: Vec::new(),
    }
}

struct Chat {
    session: OmpSession,
    events: UnboundedReceiver<AgentEvent>,
    /// What starting it, and the model when it did not run, took: the first question
    /// waits for it too.
    starting: Duration,
}

/// What one question cost.
#[derive(Debug)]
struct Asked {
    /// From the question to the first word or tool call, with the chat's start.
    waited: Duration,
    /// Of the first request: every token of it, and those the model had already read.
    prompt: u64,
    reused: u64,
    tools: Vec<String>,
    text: String,
}

impl Chat {
    async fn start(
        data: &std::path::Path,
        models: &LocalModels,
        connection: &Connection,
        registry: &Arc<ToolRegistry>,
        id: &str,
        most_calls: Option<u32>,
    ) -> Self {
        let mode = LLMMode::External {
            provider: ApiProvider::BuiltIn,
            api_key: String::new(),
            model: connection.model().to_string(),
        };
        let mut model = select_model(&mode, |_| None).unwrap();
        model.env.extend(connection.runtime_env(None));
        model.config_digest = Some(connection.config_digest());
        let mut profile = AgentProfile::assistant().for_small_context();
        profile.max_tool_calls = most_calls.unwrap_or(profile.max_tool_calls);
        let started = Instant::now();
        let (system_prompt, prefix) = fixed_text(
            data,
            registry,
            &profile,
            false,
            false,
            EmailTools::None,
            false,
        );
        let start = OmpSession::start(SessionConfig {
            launch: LaunchSpec {
                binary: shodh_rag::harness::sidecar::default_binary_path(data),
                layout: OmpLayout::new(data),
                model,
                system_prompt,
                session_id: id.into(),
                code: None,
                host_tools: Vec::new(),
                thinking: Thinking::Off,
                code_reads_only: false,
                code_no_git: false,
            },
            profile,
            registry: registry.clone(),
            audit: None,
            grounding: None,
            code: None,
        });
        let stop = CancellationToken::new();
        let (started_session, _) =
            tokio::join!(start, models.prepare(connection.clone(), &prefix, &stop));
        let (session, events) = started_session.unwrap();
        println!(
            "MEASURED chat started in {:.1} s",
            started.elapsed().as_secs_f64()
        );
        Self {
            session,
            events,
            starting: started.elapsed(),
        }
    }

    async fn ask(&mut self, question: &str) -> Asked {
        let starting = std::mem::take(&mut self.starting);
        let started = Instant::now();
        self.session.prompt(question, None).await.unwrap();
        let (mut first, mut usage, mut tools) = (None, None, Vec::new());
        let mut text = String::new();
        let status = tokio::time::timeout(ANSWER, async {
            while let Some(event) = self.events.recv().await {
                println!("EVENT {:.1} {event:?}", started.elapsed().as_secs_f64());
                match event {
                    AgentEvent::TextDelta { delta, .. } => {
                        text.push_str(&delta);
                        first.get_or_insert_with(|| started.elapsed());
                    }
                    AgentEvent::StepStarted { tool, .. } => {
                        first.get_or_insert_with(|| started.elapsed());
                        tools.push(tool);
                    }
                    // Someone at the computer answers; this one keeps to their files.
                    AgentEvent::ApprovalRequested { step_id, .. } => {
                        self.session.approve(&step_id, false).unwrap();
                    }
                    AgentEvent::Usage {
                        input_tokens,
                        cache_read_tokens,
                        ..
                    } => {
                        // The first request's: later ones of the answer add to it.
                        usage.get_or_insert((input_tokens, cache_read_tokens));
                    }
                    AgentEvent::RunFinished { status, error, .. } => {
                        return Some((status, error));
                    }
                    _ => {}
                }
            }
            None
        })
        .await
        .expect("an answer in time");
        assert!(
            matches!(status, Some((RunStatus::Completed, _))),
            "{status:?}"
        );
        let (input, reused) = usage.expect("the server counts tokens");
        let asked = Asked {
            waited: starting + first.expect("an answer"),
            prompt: input + reused,
            reused,
            tools,
            text,
        };
        println!(
            "MEASURED {question:?}: prompt {} tokens, {} already read, first word after {:.1} s, tools {:?}, answered in {:.1} s",
            asked.prompt,
            asked.reused,
            asked.waited.as_secs_f64(),
            asked.tools,
            (starting + started.elapsed()).as_secs_f64(),
        );
        asked
    }
}

/// The longest a person waits for the first word when nothing has been read yet, and
/// for every question after that: in the same chat, in a new one, and after a restart.
const COLD: Duration = Duration::from_secs(60);
const LATER: Duration = Duration::from_secs(10);

/// The smallest offered model with the assistant's real prompt and tools, as the app
/// runs it: it searches the library when asked about a document, and reads the fixed
/// part of the prompt once per computer.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "downloads the pinned llama.cpp server, an offered model and the agent runtime"]
async fn the_smallest_offered_model_works_with_the_assistants_prompt() {
    let data = tempfile::tempdir().unwrap();
    let smallest = &MODELS[0];
    let host = testing::host().await;
    let registry = Arc::new(build_registry(host.host.clone()).unwrap());
    let models = || {
        let models = LocalModels::new(data.path(), guard())
            // The likeliest word every time, so every run measures the same answer.
            .with_own_sampling(Sampling {
                temperature: 0.0,
                top_p: 1.0,
                top_k: 1,
                min_p: 0.0,
                presence_penalty: smallest.sampling.presence_penalty,
            })
            .with_log(|line| println!("SERVER {line}"));
        let profile = AgentProfile::assistant().for_small_context();
        let (_, own) = fixed_text(
            data.path(),
            &registry,
            &profile,
            false,
            false,
            EmailTools::None,
            false,
        );
        let folder = data.path().to_path_buf();
        models.on_first_read(move || warm_runtime(&folder));
        models.ask_own_text(move || Box::pin(std::future::ready(Some(own.clone()))));
        models
    };
    let first_start = Arc::new(models());
    first_start
        .download(Some(smallest), &HttpByteSource::new().unwrap(), &|_| {})
        .await
        .unwrap();
    fetch_omp(data.path(), &|_| {}).await.unwrap();
    let file = data
        .path()
        .join("local-models")
        .join(smallest.artifact().relative_path);
    let own = first_start.add_own(&file).unwrap();

    let (connection, started) = connected(&first_start, data.path(), &own.id).await;
    println!(
        "MEASURED {} on {:?}, {} threads",
        smallest.name,
        connection.processor(),
        std::thread::available_parallelism().map_or(0, usize::from)
    );
    let mut chat = Chat::start(
        data.path(),
        &first_start,
        &connection,
        &registry,
        "first",
        None,
    )
    .await;
    chat.starting += started;
    let first = chat
        .ask("What notice period does my office lease require?")
        .await;
    let next = chat.ask("What does the lease say about pets?").await;
    chat.session.shutdown().await;
    let mut other = Chat::start(
        data.path(),
        &first_start,
        &connection,
        &registry,
        "second",
        None,
    )
    .await;
    let new_chat = other.ask("What do my contracts say about payment?").await;
    other.session.shutdown().await;
    drop(connection);
    first_start.stop();

    let restarted = Arc::new(models());
    let (connection, started) = connected(&restarted, data.path(), &own.id).await;
    let mut chat = Chat::start(
        data.path(),
        &restarted,
        &connection,
        &registry,
        "third",
        None,
    )
    .await;
    chat.starting += started;
    let after_restart = chat.ask("When does my office lease end?").await;
    let checklist = chat
        .ask("Make me a checklist for moving to a new flat.")
        .await;
    chat.session.shutdown().await;
    // Past its calls it answers from what it found, and has its tools again after that.
    let mut chat = Chat::start(
        data.path(),
        &restarted,
        &connection,
        &registry,
        "fourth",
        Some(1),
    )
    .await;
    let past_budget = chat
        .ask("Look in my documents, tasks, events and chats for my office lease.")
        .await;
    let after_that = chat.ask("Which tasks do I have?").await;
    chat.session.shutdown().await;

    assert!(
        first.tools.iter().any(|tool| tool == SEARCH_DOCUMENTS),
        "{first:?}"
    );
    assert!(first.prompt <= u64::from(CONTEXT_TOKENS / 4), "{first:?}");
    for asked in [&first, &next, &new_chat, &after_restart] {
        // The runtime's own lines and the question are all that is left to read.
        assert!(asked.reused * 4 > asked.prompt * 3, "{asked:?}");
    }
    // A plain list in the answer, not a tool it does not have.
    assert!(
        !checklist.tools.iter().any(|tool| tool == UPDATE_PLAN),
        "{checklist:?}"
    );
    let items = checklist.text.lines().filter(|line| {
        let line = line.trim_start();
        line.starts_with(['-', '*', '+']) || line.starts_with(|c: char| c.is_ascii_digit())
    });
    assert!(items.count() >= 3, "{checklist:?}");
    for asked in [
        &first,
        &next,
        &new_chat,
        &after_restart,
        &checklist,
        &past_budget,
        &after_that,
    ] {
        assert!(!asked.text.trim().is_empty(), "{asked:?}");
        assert!(!asked.text.contains("<tool_call>"), "{asked:?}");
    }
    assert!(first.waited <= COLD, "{first:?}");
    for asked in [&next, &new_chat, &after_restart] {
        assert!(asked.waited <= LATER, "{asked:?}");
    }
}

/// Start the model as the app does, and how long it took, with its address where the runtime reads it.
async fn connected(
    models: &Arc<LocalModels>,
    data: &std::path::Path,
    id: &str,
) -> (Connection, Duration) {
    let started = Instant::now();
    let connection = models.connect(id).await.unwrap();
    let took = started.elapsed();
    println!("MEASURED model started in {:.1} s", took.as_secs_f64());
    let config = endpoint::models_config(&[], models.provider_config());
    OmpLayout::new(data)
        .write_models_config(config.as_ref())
        .unwrap();
    (connection, took)
}
