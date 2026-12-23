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
use shodh_rag::harness::tools::search::SEARCH_DOCUMENTS;
use shodh_rag::harness::tools::ToolRegistry;
use shodh_rag::harness::{
    select_model, AgentEvent, AgentHarness, AgentProfile, OmpSession, RunStatus, SessionConfig,
};
use shodh_rag::llm::{ApiProvider, LLMMode};
use shodh_rag::local_models::catalog::{Sampling, CONTEXT_TOKENS, MODELS};
use shodh_rag::local_models::process::GuardCommand;
use shodh_rag::local_models::{Connection, LocalModels};
use tokio::sync::mpsc::UnboundedReceiver;

use crate::agent_tools::{build_registry, testing, AGENT_CANNOT_DO};

/// The longest one answer may take: its tool calls are read and written on a processor.
const ANSWER: Duration = Duration::from_secs(10 * 60);

/// The system prompt and the tools' definitions, as text.
fn prompt(registry: &ToolRegistry, profile: &AgentProfile) -> (String, String) {
    let system = profile.system_prompt(&registry.capability_manifest(profile, AGENT_CANNOT_DO));
    let tools = serde_json::to_string(&registry.definitions(profile)).unwrap();
    (system, tools)
}

/// The fixed part of every question leaves at least half of the context for the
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
        tokens <= CONTEXT_TOKENS as usize / 2,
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
}

/// What one question cost.
#[derive(Debug)]
struct Asked {
    /// Until the first word or tool call.
    first: Duration,
    /// Of the first request: every token of it, and those the model had already read.
    prompt: u64,
    reused: u64,
    tools: Vec<String>,
}

impl Chat {
    async fn start(
        data: &std::path::Path,
        connection: &Connection,
        registry: &Arc<ToolRegistry>,
        id: &str,
    ) -> Self {
        let mode = LLMMode::External {
            provider: ApiProvider::BuiltIn,
            api_key: String::new(),
            model: connection.model().to_string(),
        };
        let mut model = select_model(&mode, |_| None).unwrap();
        model.env.extend(connection.runtime_env(None));
        model.config_digest = Some(connection.config_digest());
        let profile = AgentProfile::assistant().for_small_context();
        let (system_prompt, _) = prompt(registry, &profile);
        let (session, events) = OmpSession::start(SessionConfig {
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
        })
        .await
        .unwrap();
        Self { session, events }
    }

    async fn ask(&mut self, question: &str) -> Asked {
        let started = Instant::now();
        self.session.prompt(question, None).await.unwrap();
        let (mut first, mut usage, mut tools) = (None, None, Vec::new());
        let status = tokio::time::timeout(ANSWER, async {
            while let Some(event) = self.events.recv().await {
                match event {
                    AgentEvent::TextDelta { .. } => {
                        first.get_or_insert_with(|| started.elapsed());
                    }
                    AgentEvent::StepStarted { tool, .. } => {
                        first.get_or_insert_with(|| started.elapsed());
                        tools.push(tool);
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
            first: first.expect("an answer"),
            prompt: input + reused,
            reused,
            tools,
        };
        println!(
            "MEASURED {question:?}: prompt {} tokens, {} already read, first word after {:.1} s, tools {:?}, answered in {:.1} s",
            asked.prompt,
            asked.reused,
            asked.first.as_secs_f64(),
            asked.tools,
            started.elapsed().as_secs_f64(),
        );
        asked
    }
}

/// The smallest offered model with the assistant's real prompt and tools: it searches
/// the library when asked about a document, and reads the fixed part of the prompt once,
/// for the next question and for a new chat.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "downloads the pinned llama.cpp server, an offered model and the agent runtime"]
async fn the_smallest_offered_model_works_with_the_assistants_prompt() {
    let data = tempfile::tempdir().unwrap();
    let smallest = &MODELS[0];
    // The likeliest word every time, so every run measures the same answer.
    let models = Arc::new(
        LocalModels::new(data.path(), guard()).with_own_sampling(Sampling {
            temperature: 0.0,
            top_p: 1.0,
            top_k: 1,
            min_p: 0.0,
            presence_penalty: 0.0,
        }),
    );
    models
        .download(Some(smallest), &HttpByteSource::new().unwrap(), &|_| {})
        .await
        .unwrap();
    let file = data
        .path()
        .join("local-models")
        .join(smallest.artifact().relative_path);
    let own = models.add_own(&file).unwrap();
    let connection = models.connect(&own.id).await.unwrap();
    println!(
        "MEASURED {} on {:?}, {} threads",
        smallest.name,
        connection.processor(),
        std::thread::available_parallelism().map_or(0, usize::from)
    );
    fetch_omp(data.path(), &|_, _| {}).await.unwrap();
    let config = endpoint::models_config(&[], models.provider_config());
    OmpLayout::new(data.path())
        .write_models_config(config.as_ref())
        .unwrap();

    let host = testing::host().await;
    let registry = Arc::new(build_registry(host.host.clone()).unwrap());
    let mut chat = Chat::start(data.path(), &connection, &registry, "first").await;
    let first = chat
        .ask("What notice period does my office lease require?")
        .await;
    let next = chat.ask("What does the lease say about pets?").await;
    chat.session.shutdown().await;
    let mut other = Chat::start(data.path(), &connection, &registry, "second").await;
    let new_chat = other.ask("What do my contracts say about payment?").await;
    other.session.shutdown().await;

    assert!(
        first.tools.iter().any(|tool| tool == SEARCH_DOCUMENTS),
        "{first:?}"
    );
    assert!(first.prompt <= u64::from(CONTEXT_TOKENS / 2), "{first:?}");
    for asked in [&next, &new_chat] {
        assert!(asked.reused * 2 > asked.prompt, "{asked:?}");
    }
}
