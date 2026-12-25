//! The pinned `llama-server` with a small real model, ignored by default: CI runs
//! them on Windows and macOS (`cargo test ... -- --ignored local_models::live_tests::`).
//!
//! The engine and the model are downloaded through the app's own download, checked
//! against their pins, into `SHODH_LOCAL_MODELS_TEST_DIR` or a folder of this run.

use std::ffi::OsString;
use std::io::BufRead;
use std::process::{Child, Command, Stdio};

use super::*;
use crate::embeddings::model_store::HttpByteSource;
use crate::harness::omp_live_tests as omp;

const DIR_VAR: &str = "SHODH_LOCAL_MODELS_TEST_DIR";
const PARENT_VAR: &str = "SHODH_LOCAL_MODELS_TEST_PARENT";

/// Too small to be offered, large enough to call a tool.
const SMALL: ModelEntry<'static> = ModelEntry {
    id: "test-qwen3.5-0.8b",
    name: "Qwen3.5 0.8B",
    license: "Apache-2.0",
    source: ModelFile {
        repo: "ggml-org/Qwen3.5-0.8B-GGUF",
        revision: "1c0b5292de5ccd62235595d1557c0d70d46c3d9d",
        file: "Qwen3.5-0.8B-Q4_0.gguf",
        sha256: "57d1997790d1744fba5b40a7317df71ea5e2acee28c47e78f0cce39c0703f8cf",
        size: 563_036_064,
    },
    sampling: ALWAYS_THE_SAME,
};

/// The likeliest word every time.
const ALWAYS_THE_SAME: Sampling = Sampling {
    temperature: 0.0,
    top_p: 1.0,
    top_k: 1,
    min_p: 0.0,
    presence_penalty: 0.0,
};

/// One test at a time: each runs a model.
static TURN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// This test binary, running one of its entries.
fn entry(name: &str) -> (PathBuf, Vec<OsString>) {
    entry_of("live_tests", name)
}

/// This test binary, running the entry `name` of `file`.
pub(super) fn entry_of(file: &str, name: &str) -> (PathBuf, Vec<OsString>) {
    let args = [
        &format!("local_models::{file}::{name}"),
        "--exact",
        "--ignored",
        "--nocapture",
        "--test-threads=1",
    ];
    (
        std::env::current_exe().unwrap(),
        args.iter().map(OsString::from).collect(),
    )
}

fn models_in(dir: &Path) -> LocalModels {
    let (program, args) = entry("guard_entry");
    let guard = GuardCommand {
        program,
        args,
        env: Vec::new(),
    };
    LocalModels::new(dir, guard).with_own_sampling(ALWAYS_THE_SAME)
}

/// Where the engine and [`SMALL`] are, after downloading what is missing.
async fn installed() -> (PathBuf, String) {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    let dir = DIR.get_or_init(|| match std::env::var_os(DIR_VAR) {
        Some(dir) => PathBuf::from(dir),
        None => tempfile::tempdir().unwrap().keep(),
    });
    let models = models_in(dir);
    let source = HttpByteSource::new().unwrap();
    let step = Mutex::new(None);
    models
        .download(Some(&SMALL), &source, &|p| {
            if lock(&step).replace(p.step) != Some(p.step) {
                eprintln!("{:?} {}", p.step, gigabytes(p.total));
            }
        })
        .await
        .unwrap();
    let own = models
        .add_own(&models.root.join(SMALL.artifact().relative_path))
        .unwrap();
    (dir.clone(), own.id)
}

fn ask(model: &str, content: &str) -> Value {
    json!({
        "model": model,
        "messages": [{"role": "user", "content": content}],
        "max_tokens": 16,
    })
}

/// Shodh as the guard, when a test's server is started through this binary
/// (macOS, Linux).
#[test]
#[ignore = "started by the tests in this file"]
fn guard_entry() {
    #[cfg(unix)]
    if std::env::var_os(process::GUARD_COMMAND_VAR).is_some() {
        process::guard_main();
    }
}

/// A Shodh that starts a model, says where it listens, and stays until it is
/// killed.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "started by the tests in this file"]
async fn parent_entry() {
    let Some(dir) = std::env::var_os(PARENT_VAR) else {
        return;
    };
    let models = Arc::new(models_in(Path::new(&dir)));
    let own = models.own_models().remove(0);
    let connection = models.connect(&own.id).await.unwrap();
    println!("\nLISTENING {}", connection.base_url());
    tokio::time::sleep(Duration::from_secs(600)).await;
}

/// The proof of the feature: a downloaded model, started by Shodh, calls one of
/// Shodh's tools through the agent runtime, configured the way the app does it
/// (`models.yml`, the key in the environment only).
#[tokio::test(flavor = "multi_thread")]
#[ignore = "downloads the pinned llama.cpp server, a model and the agent runtime"]
async fn a_built_in_model_calls_a_tool_through_the_agent_runtime() {
    use crate::harness::profile::AgentProfile;
    use crate::harness::session::{OmpSession, SessionConfig};
    use crate::harness::{AgentEvent, AgentHarness, RunStatus};

    let _turn = TURN.lock().await;
    let (dir, id) = installed().await;
    let models = Arc::new(models_in(&dir));
    let connection = models.connect(&id).await.unwrap();
    eprintln!(
        "running on {:?}; graphics failure: {:?}",
        connection.processor(),
        models.graphics_failure()
    );
    assert_eq!(connection.context(), catalog::CONTEXT_TOKENS);

    let network: omp::Log = Arc::default();
    let proxy = omp::refusing_proxy(&network).await;
    let data = tempfile::tempdir().unwrap();
    let binary = omp::live_binary(data.path()).await;
    let layout = crate::harness::sidecar::OmpLayout::new(data.path());
    let config = crate::harness::endpoint::models_config(&[], models.provider_config());
    layout.write_models_config(config.as_ref()).unwrap();
    let written = std::fs::read_to_string(layout.models_config()).unwrap();
    assert!(!written.contains(connection.key().expose()));

    let selected = crate::harness::model::select_model(
        &crate::llm::LLMMode::External {
            provider: crate::llm::ApiProvider::BuiltIn,
            api_key: String::new(),
            model: id.clone(),
        },
        |_| None,
    )
    .unwrap();
    assert!(selected.is_local);
    // Port 9 refuses connections: only the built-in model can answer.
    let mut launch = omp::spec_with(binary, data.path(), 9, proxy, None);
    launch
        .model
        .env
        .retain(|(name, _)| !name.starts_with("ANTHROPIC_"));
    launch.model.env.extend(connection.runtime_env(None));
    launch.model.model_arg = selected.model_arg;
    launch.model.provider_label = selected.provider_label;
    launch.model.is_local = true;
    launch.model.config_digest = Some(connection.config_digest());
    launch.system_prompt = "You answer with the help of your tools.".into();

    let calls: Arc<Mutex<Vec<Value>>> = Arc::default();
    let mut registry = crate::harness::tools::ToolRegistry::new();
    registry
        .register(Arc::new(omp::Ping {
            calls: calls.clone(),
            load_mode: crate::harness::protocol::ToolLoadMode::Essential,
            schema: omp::ping_schema(),
        }))
        .unwrap();
    let (session, mut events) = OmpSession::start(SessionConfig {
        launch,
        profile: AgentProfile {
            allowed_tools: vec!["probe__ping".into()],
            ..AgentProfile::assistant()
        },
        registry: Arc::new(registry),
        audit: None,
        grounding: None,
        code: None,
    })
    .await
    .unwrap();
    session
        .prompt(
            "Call the tool probe__ping with q set to \"hello\". Then tell me what it returned.",
            None,
        )
        .await
        .unwrap();
    let mut seen = Vec::new();
    let status = tokio::time::timeout(Duration::from_secs(600), async {
        while let Some(event) = events.recv().await {
            seen.push(format!("{event:?}"));
            if let AgentEvent::RunFinished { status, .. } = event {
                return Some(status);
            }
        }
        None
    })
    .await
    .unwrap();
    session.shutdown().await;
    assert_eq!(status, Some(RunStatus::Completed), "{seen:#?}");
    let calls = lock(&calls).clone();
    assert!(
        calls.iter().any(|args| args["q"] == "hello"),
        "the tool was not called as asked: {calls:?}\n{seen:#?}"
    );
    omp::assert_only_the_provider_was_contacted(&network);
}

/// Without the key of this launch the server answers nobody, and it shows no page.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "downloads the pinned llama.cpp server and a model"]
async fn the_server_answers_only_with_its_key() {
    let _turn = TURN.lock().await;
    let (dir, id) = installed().await;
    let models = Arc::new(models_in(&dir));
    let connection = models.connect(&id).await.unwrap();
    let client = client().unwrap();
    let chat = format!("{}/chat/completions", connection.base_url());
    let status = |key: Option<&str>| {
        let mut request = client.post(&chat).json(&ask(&id, "Hi"));
        if let Some(key) = key {
            request = request.bearer_auth(key);
        }
        async move { request.send().await.unwrap().status().as_u16() }
    };
    assert_eq!(status(None).await, 401);
    assert_eq!(status(Some("guess")).await, 401);
    assert_eq!(status(Some(connection.key().expose())).await, 200);

    let address = connection.base_url().replace("/v1", "");
    for path in ["props", "slots"] {
        let answer = client
            .get(format!("{address}/{path}"))
            .send()
            .await
            .unwrap()
            .status();
        assert_eq!(answer.as_u16(), 401, "{path}");
    }
    let page = client
        .get(&address)
        .bearer_auth(connection.key().expose())
        .send()
        .await
        .unwrap();
    assert!(!page.status().is_success(), "{}", page.status());

    // While something holds the server, no other model takes its place, and it
    // cannot be removed.
    assert!(matches!(
        models.remove(&id).await,
        Err(LocalModelError::Busy(_))
    ));
    let debug = format!("{connection:?} {models:?}");
    assert!(!debug.contains(connection.key().expose()), "{debug}");
    drop(connection);
    models.stop();
    assert!(client.get(&address).send().await.is_err(), "it is gone");
    assert_eq!(models.state(), RunState::Stopped);
}

/// Why a server did not answer: how it ended, if it did, and the end of its log.
async fn what_happened(connection: &Connection, log: &Mutex<Vec<String>>) -> String {
    // A connection closes before the process that held it is gone.
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    let mut ended = connection.0.server.ended();
    while ended.is_none() && std::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(100)).await;
        ended = connection.0.server.ended();
    }
    let ended = ended.map_or("the server still runs".to_string(), |status| {
        format!("the server ended: {status}")
    });
    let log = lock(log);
    let last = log[log.len().saturating_sub(80)..].join("\n");
    format!("{ended}\n{last}")
}

/// An idle server gives its memory back and answers the next question as before, each
/// time.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "downloads the pinned llama.cpp server and a model"]
async fn an_idle_model_unloads_and_comes_back() {
    let _turn = TURN.lock().await;
    let (dir, id) = installed().await;
    let log: Arc<Mutex<Vec<String>>> = Arc::default();
    let heard = log.clone();
    let models = Arc::new(LocalModels {
        idle_unload: Duration::from_secs(1),
        ..models_in(&dir).with_log(move |line| lock(&heard).push(line.to_string()))
    });
    let connection = models.connect(&id).await.unwrap();
    let client = client().unwrap();
    let address = connection.base_url().replace("/v1", "");
    let props = || async {
        client
            .get(format!("{address}/props"))
            .bearer_auth(connection.key().expose())
            .send()
            .await?
            .json::<Value>()
            .await
    };
    for round in 1..=5 {
        let deadline = std::time::Instant::now() + Duration::from_secs(60);
        loop {
            match props().await {
                Ok(props) if props["is_sleeping"] == json!(true) => break,
                Ok(_) => {}
                Err(e) => panic!(
                    "round {round}, while it unloads: {e:?}\n{}",
                    what_happened(&connection, &log).await
                ),
            }
            assert!(std::time::Instant::now() < deadline, "it never unloaded");
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        let answer = client
            .post(format!("{}/chat/completions", connection.base_url()))
            .bearer_auth(connection.key().expose())
            .json(&ask(&id, "Hi"))
            .send()
            .await;
        match answer {
            Ok(answer) => assert_eq!(answer.status().as_u16(), 200, "round {round}"),
            Err(e) => panic!(
                "round {round}, the next question: {e:?}\n{}",
                what_happened(&connection, &log).await
            ),
        }
    }
    let again = models.connect(&id).await.unwrap();
    assert_eq!(
        again.config_digest(),
        connection.config_digest(),
        "the same server: chats go on"
    );
}

/// A graphics card that cannot be used (here: one that is not there) leaves the
/// processor, says why, and is not tried again.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "downloads the pinned llama.cpp server and a model"]
async fn a_failing_graphics_card_leaves_the_processor() {
    let _turn = TURN.lock().await;
    let (dir, id) = installed().await;
    let models = Arc::new(LocalModels {
        devices: Some("no-such-device".into()),
        ..models_in(&dir)
    });
    let connection = models.connect(&id).await.unwrap();
    assert_eq!(connection.processor(), Processor::Cpu);
    let reason = models.graphics_failure().expect("the reason is kept");
    assert!(reason.contains("device"), "{reason}");
    assert_eq!(
        models.state(),
        RunState::Ready {
            model: id.clone(),
            processor: Processor::Cpu
        }
    );
    let answer = client()
        .unwrap()
        .post(format!("{}/chat/completions", connection.base_url()))
        .bearer_auth(connection.key().expose())
        .json(&ask(&id, "Hi"))
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status().as_u16(), 200);
}

/// What the engine takes for graphics where the runner has none: the processor again.
/// `None` on a Mac, which has them.
fn standing_in() -> Option<String> {
    (!cfg!(target_os = "macos")).then(|| "none".to_string())
}

/// The first start measures the graphics and the processor and keeps the faster one;
/// the next start uses it without measuring.
#[cfg(not(target_os = "macos"))]
#[tokio::test(flavor = "multi_thread")]
#[ignore = "downloads the pinned llama.cpp server and a model"]
async fn the_faster_processor_is_measured_once() {
    let _turn = TURN.lock().await;
    let (dir, id) = installed().await;
    let start = |steps: Arc<Mutex<Vec<StartStep>>>| {
        let models = Arc::new(LocalModels {
            devices: standing_in(),
            ..models_in(&dir)
        });
        let seen = Arc::downgrade(&models);
        models.on_change(move || {
            if let Some(RunState::Starting { step, .. }) = seen.upgrade().map(|m| m.state()) {
                lock(&steps).push(step);
            }
        });
        models
    };
    let steps = Arc::new(Mutex::new(Vec::new()));
    let models = start(steps.clone());
    let started = std::time::Instant::now();
    let connection = models.connect(&id).await.unwrap();
    println!("MEASURED both in {:.1} s", started.elapsed().as_secs_f64());
    // The same processor twice: graphics that are no faster are not used.
    assert_eq!(connection.processor(), Processor::Cpu);
    assert_eq!(models.graphics_failure(), None);
    assert_eq!(*lock(&steps), [StartStep::Loading, StartStep::Comparing]);
    let kept = std::fs::read_to_string(models.root.join("speed.json")).unwrap();
    println!("MEASURED {kept}");
    assert!(kept.contains("\"cpu\"") && !kept.contains("null"), "{kept}");
    drop(connection);
    models.stop();

    let steps = Arc::new(Mutex::new(Vec::new()));
    let models = start(steps.clone());
    let connection = models.connect(&id).await.unwrap();
    assert_eq!(connection.processor(), Processor::Cpu);
    assert_eq!(*lock(&steps), [StartStep::Loading]);
}

/// The fixed text of a chat is read once: the next start loads what was read, and a
/// chat that begins with it reads only the rest.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "downloads the pinned llama.cpp server and a model"]
async fn the_fixed_text_of_a_chat_is_read_once() {
    let _turn = TURN.lock().await;
    let (dir, id) = installed().await;
    let rules: String = (0..80)
        .map(|n| format!("- Rule {n}: answer in {n} words.\n"))
        .collect();
    let prefix = Prefix::new(&rules, &[]);
    let reused = |connection: Connection, rules: String| async move {
        let answer: Value = client()
            .unwrap()
            .post(format!("{}/chat/completions", connection.base_url()))
            .bearer_auth(connection.key().expose())
            .json(&json!({
                "messages": [
                    {"role": "system", "content": format!("{rules}The person likes tea.")},
                    {"role": "user", "content": "Hi"},
                ],
                "max_tokens": 1,
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        println!("MEASURED {}", answer["timings"]);
        let count = |name: &str| answer["timings"][name].as_u64().unwrap();
        (count("cache_n"), count("prompt_n"))
    };
    let read = Arc::new(Mutex::new(Vec::new()));
    let folder = dir.join("local-models").join("read");
    if folder.exists() {
        std::fs::remove_dir_all(&folder).unwrap();
    }
    for start in ["read", "loaded"] {
        let models = Arc::new(models_in(&dir));
        let told = read.clone();
        models.on_reading(move |reading| lock(&told).push(reading));
        let own = prefix.clone();
        models.ask_own_text(move || Box::pin(std::future::ready(Some(own.clone()))));
        let connection = models.connect(&id).await.unwrap();
        // The size the engine says it kept is the size it read.
        assert!(lock(&models.watched.own).is_some());
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 1);
        let stop = CancellationToken::new();
        assert!(models.prepare(connection.clone(), &prefix, &stop).await);
        let ahead = std::mem::take(&mut *lock(&read));
        // Told only when it reads; loading takes a moment.
        assert_eq!(!ahead.is_empty(), start == "read", "{ahead:?}");
        assert_eq!(models.reading(), None);
        let (cached, new) = reused(connection, rules.clone()).await;
        assert!(cached > new * 5, "{start}: {cached} reused, {new} read");
        // For the folder the next start reads.
        models.stop();
    }
}

/// A graphics card that takes too long leaves the processor too.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "downloads the pinned llama.cpp server and a model"]
async fn a_slow_graphics_card_leaves_the_processor() {
    let _turn = TURN.lock().await;
    let (dir, id) = installed().await;
    let models = Arc::new(LocalModels {
        graphics_wait: Duration::ZERO,
        devices: standing_in(),
        ..models_in(&dir)
    });
    let connection = models.connect(&id).await.unwrap();
    assert_eq!(connection.processor(), Processor::Cpu);
    assert_eq!(
        models.graphics_failure(),
        Some(StartError::TimedOut.to_string())
    );
}

/// A server that ends by itself on the graphics card starts on the processor next,
/// and stays there.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "downloads the pinned llama.cpp server and a model"]
async fn a_graphics_card_that_fails_during_an_answer_is_not_used_again() {
    let _turn = TURN.lock().await;
    let (dir, id) = installed().await;
    let models = Arc::new(models_in(&dir));
    drop(models.connect(&id).await.unwrap());
    {
        let mut running = lock(&models.running);
        let running = Arc::get_mut(running.as_mut().unwrap()).unwrap();
        // The runner may have no card: what matters is that the server says it ran on
        // one, and that its process ends without Shodh taking it away.
        running.server.processor = Processor::Graphics;
        running.server.stop();
    }
    let again = models.connect(&id).await.unwrap();
    assert_eq!(again.processor(), Processor::Cpu);
    assert!(models.graphics_failure().is_some());
}

/// A start can be stopped: it ends at once, without a failure, and can be tried again.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "downloads the pinned llama.cpp server and a model"]
async fn a_start_can_be_stopped() {
    let _turn = TURN.lock().await;
    let (dir, id) = installed().await;
    let models = Arc::new(models_in(&dir));
    let (first, second) = (CancellationToken::new(), CancellationToken::new());
    let stop = async {
        while !matches!(models.state(), RunState::Starting { .. }) {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        first.cancel();
        second.cancel();
    };
    let (started, waiting, ()) = tokio::join!(
        models.connect_until(&id, &first),
        models.connect_until(&id, &second),
        stop
    );
    assert_eq!(started.map(|_| ()), Err(LocalModelError::Cancelled));
    assert_eq!(waiting.map(|_| ()), Err(LocalModelError::Cancelled));
    assert_eq!(models.state(), RunState::Stopped);
    assert!(models.connection().is_none());
    models.connect(&id).await.unwrap();
}

struct Killed(Child);

impl Drop for Killed {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Killing Shodh (no clean-up runs) ends the server.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "downloads the pinned llama.cpp server and a model"]
async fn the_server_ends_when_shodh_is_killed() {
    let _turn = TURN.lock().await;
    let (dir, _) = installed().await;
    let (program, args) = entry("parent_entry");
    let mut parent = Killed(
        Command::new(program)
            .args(args)
            .env(PARENT_VAR, &dir)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let output = parent.0.stdout.take().unwrap();
    let address = tokio::task::spawn_blocking(move || {
        std::io::BufReader::new(output)
            .lines()
            .map_while(Result::ok)
            .find_map(|line| line.strip_prefix("LISTENING ").map(str::to_string))
    })
    .await
    .unwrap()
    .expect("the other Shodh started its model");
    let health = format!("{}/health", address.replace("/v1", ""));
    let client = client().unwrap();
    let alive = || async { client.get(&health).send().await.is_ok() };
    assert!(alive().await);

    parent.0.kill().unwrap();
    parent.0.wait().unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while alive().await {
        assert!(
            std::time::Instant::now() < deadline,
            "the server outlived the app that started it"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}
