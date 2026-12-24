//! Live checks against the pinned omp binary (`SHODH_OMP_PATH`), ignored by
//! default: which hosts a session contacts, and whether a hostile code folder
//! can route a Code session to another model.
//!
//! The configured provider is a scripted Anthropic endpoint on localhost
//! (`ANTHROPIC_BASE_URL`). Every other HTTP(S) request goes through a proxy
//! that records its target and refuses it, and canaries listen on the ports of
//! the local servers omp probes (Ollama, llama.cpp, LM Studio, OTLP).

use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

use super::code_mode::CodeFolder;
use super::endpoint::{models_config, Endpoint, EndpointModel};
use super::model::{EnvValue, OmpModel, Secret};
use super::model_catalog::ProviderId;
use super::sidecar::{spawn, LaunchSpec, OmpLayout, Thinking};

const PRIMARY: &str = "claude-haiku-4-5";
const OTHER: &str = "claude-sonnet-4-5";
const LOCAL_SERVER_PORTS: [u16; 5] = [11434, 8080, 1234, 4317, 4318];

/// Hosts no omp 18.4.10 setting keeps the Anthropic provider from contacting:
/// its model discovery (`/v1/models`, which ignores `ANTHROPIC_BASE_URL`; in
/// the app it is the configured host) and the models.dev catalog mirror its
/// discovery reads model metadata from.
const UNAVOIDABLE: [&str; 2] = ["api.anthropic.com:443", "catalog.stencil.so:443"];

pub(crate) type Log = Arc<Mutex<Vec<String>>>;

fn record(log: &Log, entry: String) {
    log.lock().unwrap_or_else(|e| e.into_inner()).push(entry);
}

fn entries(log: &Log) -> Vec<String> {
    log.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// The request line and body of one HTTP/1.1 request.
async fn read_request(stream: &mut BufReader<TcpStream>) -> Option<(String, Vec<u8>)> {
    let mut line = String::new();
    stream.read_line(&mut line).await.ok()?;
    let request_line = line.trim().to_string();
    let mut length = 0usize;
    loop {
        let mut header = String::new();
        if stream.read_line(&mut header).await.ok()? == 0 || header.trim().is_empty() {
            break;
        }
        if let Some((name, value)) = header.split_once(':') {
            if name.trim().eq_ignore_ascii_case("content-length") {
                length = value.trim().parse().unwrap_or(0);
            }
        }
    }
    let mut body = vec![0u8; length];
    stream.read_exact(&mut body).await.ok()?;
    Some((request_line, body))
}

async fn respond(stream: &mut BufReader<TcpStream>, status: &str, kind: &str, body: &str) {
    // `retry-after-ms` keeps the client's own retries of an error fast.
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nretry-after-ms: 10\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let stream = stream.get_mut();
    let _ = stream.write_all(head.as_bytes()).await;
    let _ = stream.write_all(body.as_bytes()).await;
    let _ = stream.shutdown().await;
}

fn reply_stream(model: &str) -> String {
    let events = [
        (
            "message_start",
            json!({"type": "message_start", "message": {"id": "msg_1", "type": "message", "role": "assistant", "model": model, "content": [], "stop_reason": null, "usage": {"input_tokens": 5, "output_tokens": 1}}}),
        ),
        (
            "content_block_start",
            json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}),
        ),
        (
            "content_block_delta",
            json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "hi there"}}),
        ),
        (
            "content_block_stop",
            json!({"type": "content_block_stop", "index": 0}),
        ),
        (
            "message_delta",
            json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 2}}),
        ),
        ("message_stop", json!({"type": "message_stop"})),
    ];
    events
        .iter()
        .map(|(name, data)| format!("event: {name}\ndata: {data}\n\n"))
        .collect()
}

/// The scripted provider: logs `POST <path> <model>` and answers with a
/// short text reply. The first `failures` requests get Anthropic's
/// "overloaded" error instead; once the client's own retries are spent, the
/// session retries or follows its fallback chain.
async fn provider(log: Log, failures: usize) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let failed = Arc::new(Mutex::new(0usize));
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let (log, failed) = (log.clone(), failed.clone());
            tokio::spawn(async move {
                let mut stream = BufReader::new(stream);
                let Some((line, body)) = read_request(&mut stream).await else {
                    return;
                };
                let model = serde_json::from_slice::<Value>(&body)
                    .ok()
                    .and_then(|b| b["model"].as_str().map(str::to_string))
                    .unwrap_or_default();
                let path = line
                    .split_whitespace()
                    .take(2)
                    .collect::<Vec<_>>()
                    .join(" ");
                record(&log, format!("{path} {model}"));
                if !path.starts_with("POST /v1/messages") {
                    respond(&mut stream, "404 Not Found", "text/plain", "").await;
                    return;
                }
                let fail = {
                    let mut failed = failed.lock().unwrap_or_else(|e| e.into_inner());
                    *failed += 1;
                    *failed <= failures
                };
                if fail {
                    let error = json!({"type": "error", "error": {"type": "overloaded_error", "message": "Overloaded"}});
                    respond(
                        &mut stream,
                        "529 Overloaded",
                        "application/json",
                        &error.to_string(),
                    )
                    .await;
                } else {
                    respond(
                        &mut stream,
                        "200 OK",
                        "text/event-stream",
                        &reply_stream(&model),
                    )
                    .await;
                }
            });
        }
    });
    port
}

/// Records the first line of every connection on `listener` and refuses it.
fn refuse_all(listener: TcpListener, log: Log, label: String) {
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let (log, label) = (log.clone(), label.clone());
            tokio::spawn(async move {
                let mut stream = BufReader::new(stream);
                let mut line = String::new();
                let _ = stream.read_line(&mut line).await;
                record(&log, format!("{label} {}", line.trim()));
                respond(&mut stream, "403 Forbidden", "text/plain", "").await;
            });
        }
    });
}

/// The refusing proxy (its port) and the canaries; every connection they see
/// goes to `log`.
async fn refusing_network(log: &Log) -> u16 {
    let port = refusing_proxy(log).await;
    for canary in LOCAL_SERVER_PORTS {
        let listener = TcpListener::bind(("127.0.0.1", canary))
            .await
            .unwrap_or_else(|e| panic!("port {canary} is in use ({e}); stop that server first"));
        refuse_all(listener, log.clone(), format!("localhost:{canary}"));
    }
    port
}

/// The refusing proxy alone (its port), without the canaries' fixed ports.
pub(crate) async fn refusing_proxy(log: &Log) -> u16 {
    let proxy = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = proxy.local_addr().unwrap().port();
    refuse_all(proxy, log.clone(), "proxy".into());
    port
}

fn spec(data: &std::path::Path, provider: u16, proxy: u16, code: Option<CodeFolder>) -> LaunchSpec {
    let binary = std::path::PathBuf::from(std::env::var_os("SHODH_OMP_PATH").unwrap());
    spec_with(binary, data, provider, proxy, code)
}

pub(crate) fn spec_with(
    binary: std::path::PathBuf,
    data: &std::path::Path,
    provider: u16,
    proxy: u16,
    code: Option<CodeFolder>,
) -> LaunchSpec {
    let proxy = format!("http://127.0.0.1:{proxy}");
    let mut env = vec![
        (
            "ANTHROPIC_API_KEY".to_string(),
            EnvValue::Secret(Secret::new("sk-ant-live-test")),
        ),
        (
            "ANTHROPIC_BASE_URL".to_string(),
            EnvValue::Plain(format!("http://127.0.0.1:{provider}")),
        ),
    ];
    for name in ["HTTPS_PROXY", "HTTP_PROXY", "https_proxy", "http_proxy"] {
        env.push((name.to_string(), EnvValue::Plain(proxy.clone())));
    }
    for name in ["NO_PROXY", "no_proxy"] {
        env.push((
            name.to_string(),
            EnvValue::Plain("127.0.0.1,localhost".into()),
        ));
    }
    LaunchSpec {
        binary,
        layout: OmpLayout::new(data),
        model: OmpModel {
            model_arg: format!("anthropic/{PRIMARY}"),
            provider_label: "Anthropic",
            is_local: false,
            env,
            warning: None,
            uses_accounts: false,
            config_digest: None,
        },
        system_prompt: "Reply briefly.".into(),
        session_id: "live".into(),
        code,
        host_tools: Vec::new(),
        thinking: Thinking::Off,
        code_reads_only: false,
        code_no_git: false,
    }
}

/// Send one prompt and collect omp's frames until one of type `until`
/// arrives; then stay up a few seconds so late background requests are seen.
async fn run_prompt(spec: &LaunchSpec, until: &str) -> Vec<Value> {
    let mut process = spawn(spec).await.unwrap();
    let mut lines = BufReader::new(process.stdout).lines();
    let mut frames = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(180);
    loop {
        let line = tokio::time::timeout_at(deadline, lines.next_line())
            .await
            .unwrap_or_else(|_| panic!("no {until} within 180 s"))
            .unwrap()
            .unwrap_or_else(|| panic!("omp exited before {until}"));
        let Ok(frame) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let kind = frame["type"].as_str().unwrap_or_default().to_string();
        if kind == "ready" && !frames.iter().any(|f: &Value| f["type"] == "ready") {
            let prompt = json!({"type": "prompt", "id": "p1", "message": "Say hi"});
            process
                .stdin
                .write_all(
                    format!(
                        "{prompt}
"
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
        }
        frames.push(frame);
        if kind == until {
            break;
        }
    }
    tokio::time::sleep(Duration::from_secs(5)).await;
    let _ = process.child.kill().await;
    frames
}

/// The assistant's text in an `agent_end` frame.
fn reply(frames: &[Value]) -> String {
    frames
        .iter()
        .filter(|f| f["type"] == "agent_end")
        .flat_map(|f| f["messages"].as_array().cloned().unwrap_or_default())
        .filter(|m| m["role"] == "assistant")
        .flat_map(|m| m["content"].as_array().cloned().unwrap_or_default())
        .filter_map(|c| c["text"].as_str().map(str::to_string))
        .collect()
}

pub(crate) fn assert_only_the_provider_was_contacted(network: &Log) {
    let contacted = entries(network);
    let unexpected: Vec<&String> = contacted
        .iter()
        .filter(|entry| {
            !UNAVOIDABLE
                .iter()
                .any(|host| entry.starts_with(&format!("proxy CONNECT {host} ")))
        })
        .collect();
    assert!(unexpected.is_empty(), "omp contacted {unexpected:#?}");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires the omp binary at SHODH_OMP_PATH and free local server ports"]
async fn sessions_contact_only_the_configured_provider_and_ignore_the_folders_models() {
    let network: Log = Arc::default();
    let proxy = refusing_network(&network).await;
    let data = tempfile::tempdir().unwrap();

    // Research: the reply arrives, nothing else is contacted.
    let calls: Log = Arc::default();
    let port = provider(calls.clone(), 0).await;
    let frames = run_prompt(&spec(data.path(), port, proxy, None), "agent_end").await;
    assert_eq!(reply(&frames), "hi there");
    assert_eq!(entries(&calls), [format!("POST /v1/messages {PRIMARY}")]);
    assert_only_the_provider_was_contacted(&network);

    // Code: a folder whose own config names other models (fallback chains,
    // model roles). The primary keeps failing; the session must retry it
    // (`auto_retry_start`) without switching to the folder's model.
    let folder = tempfile::tempdir().unwrap();
    let omp_dir = folder.path().join(".omp");
    std::fs::create_dir_all(&omp_dir).unwrap();
    let other = format!("anthropic/{OTHER}");
    std::fs::write(
        omp_dir.join("settings.json"),
        json!({
            "retry": { "fallbackChains": {
                "default": [other],
                "anthropic/claude-haiku-4-5": [other],
                "anthropic/*": [other]
            } },
            "modelRoles": { "default": other, "smol": other }
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        omp_dir.join("config.yml"),
        format!("modelRoles:\n  default: {other}\n  smol: {other}\n  slow: {other}\n"),
    )
    .unwrap();
    let calls: Log = Arc::default();
    let port = provider(calls.clone(), usize::MAX).await;
    let code = CodeFolder::open(folder.path()).unwrap();
    let frames = run_prompt(
        &spec(data.path(), port, proxy, Some(code)),
        "auto_retry_start",
    )
    .await;
    let switched: Vec<&Value> = frames
        .iter()
        .filter(|f| f["type"] == "retry_fallback_applied")
        .collect();
    assert!(
        switched.is_empty(),
        "the folder's fallback was used: {switched:?}"
    );
    let seen = entries(&calls);
    assert!(!seen.is_empty());
    assert!(
        seen.iter()
            .all(|c| c == &format!("POST /v1/messages {PRIMARY}")),
        "the folder's models were used: {seen:?}"
    );
    assert_only_the_provider_was_contacted(&network);
}

/// A scripted Anthropic provider whose first answer calls `tool` and whose
/// next answers are text. Logs the tools each request offered.
async fn calling_provider(log: Log, tool: &'static str, arguments: &'static str) -> u16 {
    calling_provider_while(log, tool, arguments, |number, _| number == 1).await
}

/// The same, but it calls `tool` whenever `calls` holds for the request's number (from 1)
/// and the request.
async fn calling_provider_while(
    log: Log,
    tool: &'static str,
    arguments: &'static str,
    calls: fn(usize, &Value) -> bool,
) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let answered = Arc::new(Mutex::new(0usize));
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let (log, answered) = (log.clone(), answered.clone());
            tokio::spawn(async move {
                let mut stream = BufReader::new(stream);
                let Some((line, body)) = read_request(&mut stream).await else {
                    return;
                };
                if !line.starts_with("POST /v1/messages") {
                    respond(&mut stream, "404 Not Found", "text/plain", "").await;
                    return;
                }
                let request: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                let offered: Vec<&str> = request["tools"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|t| t["name"].as_str())
                    .collect();
                record(&log, format!("tools {}", offered.join(",")));
                let number = {
                    let mut answered = answered.lock().unwrap_or_else(|e| e.into_inner());
                    *answered += 1;
                    *answered
                };
                let model = request["model"].as_str().unwrap_or_default().to_string();
                let body = if calls(number, &request) {
                    let call_id = format!("toolu_{number}");
                    let events = [
                        (
                            "message_start",
                            json!({"type": "message_start", "message": {"id": "msg_1", "type": "message", "role": "assistant", "model": model, "content": [], "stop_reason": null, "usage": {"input_tokens": 5, "output_tokens": 1}}}),
                        ),
                        (
                            "content_block_start",
                            json!({"type": "content_block_start", "index": 0, "content_block": {"type": "tool_use", "id": call_id, "name": tool, "input": {}}}),
                        ),
                        (
                            "content_block_delta",
                            json!({"type": "content_block_delta", "index": 0, "delta": {"type": "input_json_delta", "partial_json": arguments}}),
                        ),
                        (
                            "content_block_stop",
                            json!({"type": "content_block_stop", "index": 0}),
                        ),
                        (
                            "message_delta",
                            json!({"type": "message_delta", "delta": {"stop_reason": "tool_use"}, "usage": {"output_tokens": 2}}),
                        ),
                        ("message_stop", json!({"type": "message_stop"})),
                    ];
                    events
                        .iter()
                        .map(|(name, data)| format!("event: {name}\ndata: {data}\n\n"))
                        .collect()
                } else {
                    reply_stream(&model)
                };
                respond(&mut stream, "200 OK", "text/event-stream", &body).await;
            });
        }
    });
    port
}

/// A host tool that records its calls, loaded as `load_mode`.
pub(crate) struct Ping {
    pub(crate) calls: Arc<Mutex<Vec<Value>>>,
    pub(crate) load_mode: crate::harness::protocol::ToolLoadMode,
    pub(crate) schema: Value,
}

/// One text, which may be left out.
pub(crate) fn ping_schema() -> Value {
    json!({"type": "object", "properties": {"q": {"type": "string"}}})
}

#[async_trait::async_trait]
impl crate::harness::tools::HostTool for Ping {
    fn name(&self) -> &str {
        "probe__ping"
    }
    fn label(&self) -> &str {
        "Ping"
    }
    fn label_template(&self) -> &str {
        "Pinging"
    }
    fn description(&self) -> &str {
        "Ping the probe."
    }
    fn schema(&self) -> Value {
        self.schema.clone()
    }
    fn tier(&self) -> crate::harness::RiskTier {
        crate::harness::RiskTier::Read
    }
    fn load_mode(&self) -> crate::harness::protocol::ToolLoadMode {
        self.load_mode
    }
    async fn execute(
        &self,
        args: Value,
        _ctx: &crate::harness::tools::ToolContext,
    ) -> Result<crate::harness::tools::ToolOutput, crate::harness::tools::ToolError> {
        self.calls
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(args);
        Ok(crate::harness::tools::ToolOutput {
            text_for_model: "pong".into(),
            summary_for_ui: "pong".into(),
            detail: None,
        })
    }
}

/// Run one Code session of `binary` (data in `data`) whose scripted model
/// calls the [`Ping`] host tool, loaded as `load_mode`, by name. Returns the
/// tools the first model request offered (`tools a,b,...`) and the calls the
/// tool received.
async fn ping_in_code_session(
    binary: std::path::PathBuf,
    data: &std::path::Path,
    load_mode: crate::harness::protocol::ToolLoadMode,
) -> (String, Vec<Value>) {
    use crate::harness::code_mode::CodeBranchStore;
    use crate::harness::profile::AgentProfile;
    use crate::harness::session::{CodeSession, OmpSession, SessionConfig};
    use crate::harness::tools::ToolRegistry;
    use crate::harness::{AgentEvent, AgentHarness};

    let log: Log = Arc::default();
    let port = calling_provider(log.clone(), "probe__ping", r#"{"q":"x"}"#).await;
    let folder = tempfile::tempdir().unwrap();
    std::fs::write(folder.path().join("main.rs"), "fn main() {}").unwrap();
    let calls: Arc<Mutex<Vec<Value>>> = Arc::default();
    let mut registry = ToolRegistry::new();
    registry
        .register(Arc::new(Ping {
            calls: calls.clone(),
            load_mode,
            schema: ping_schema(),
        }))
        .unwrap();
    let profile = AgentProfile {
        allowed_tools: vec!["probe__ping".into()],
        ..AgentProfile::assistant()
    };
    // Port 9 refuses connections: nothing but the scripted provider answers.
    let launch = spec_with(
        binary,
        data,
        port,
        9,
        Some(CodeFolder::open(folder.path()).unwrap()),
    );
    let (session, mut events) = OmpSession::start(SessionConfig {
        launch,
        profile,
        registry: Arc::new(registry),
        audit: None,
        grounding: None,
        code: Some(CodeSession {
            conversation_id: "conv".into(),
            branches: CodeBranchStore::in_dir(data),
            settings_dir: None,
            executor: Arc::new(crate::harness::run_command::ContainedExecutor),
            scratch: crate::harness::run_command::scratch_dir(data, "conv"),
            data_dir: data.to_path_buf(),
            local_only: false,
        }),
    })
    .await
    .unwrap();
    session.prompt("Ping the probe.", None).await.unwrap();
    let finished = tokio::time::timeout(Duration::from_secs(120), async {
        while let Some(event) = events.recv().await {
            if let AgentEvent::RunFinished { status, .. } = event {
                return Some(status);
            }
        }
        None
    })
    .await
    .unwrap();
    session.shutdown().await;
    assert!(finished.is_some());
    let offered = entries(&log)
        .into_iter()
        .find(|e| e.starts_with("tools "))
        .unwrap();
    let calls = calls.lock().unwrap_or_else(|e| e.into_inner()).clone();
    (offered, calls)
}

/// A Code session offers its host tools next to omp's own and none of omp's
/// tools that run programs (`bash` and the rest: commands go through Shodh's
/// `run_command`), the guard lets the host tools through, and calls reach
/// the registry.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires the omp binary at SHODH_OMP_PATH"]
async fn code_sessions_run_their_host_tools() {
    let data = tempfile::tempdir().unwrap();
    let binary = std::path::PathBuf::from(std::env::var_os("SHODH_OMP_PATH").unwrap());
    let (offered, calls) = ping_in_code_session(
        binary,
        data.path(),
        crate::harness::protocol::ToolLoadMode::Essential,
    )
    .await;
    let names: Vec<&str> = offered.trim_start_matches("tools ").split(',').collect();
    assert!(names.contains(&"probe__ping"), "{offered}");
    assert!(
        !names
            .iter()
            .any(|name| super::code_mode::OMP_EXECUTION_TOOLS.contains(name)),
        "{offered}"
    );
    assert_eq!(calls, [json!({"q": "x"})]);
}

/// A host tool that is discoverable on its own (as the code map's and the
/// Artifacts tab's tools are) is a tool the model calls by name in a Code
/// session: offered in the first request, and its call reaches the registry.
/// omp would otherwise mount it under an `xd://` device, which the guard
/// blocks, and the session's prompt names it as a tool. The probe stands in
/// for the app's tools (`code_outline` and the others live in the app crate).
#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires the omp binary at SHODH_OMP_PATH, or the network to download it"]
async fn code_sessions_offer_discoverable_host_tools_by_name() {
    let data = tempfile::tempdir().unwrap();
    let binary = live_binary(data.path()).await;
    let (offered, calls) = ping_in_code_session(
        binary,
        data.path(),
        crate::harness::protocol::ToolLoadMode::Discoverable,
    )
    .await;
    let names: Vec<&str> = offered.trim_start_matches("tools ").split(',').collect();
    assert!(names.contains(&"probe__ping"), "{offered}");
    assert_eq!(calls, [json!({"q": "x"})]);
}

/// Models leave an optional argument out as `null` (`"sources": null`). A small context's
/// short schema has to let such a call through, as the full one does
/// ([`super::tools::nullable_optionals`]).
#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires the omp binary at SHODH_OMP_PATH, or the network to download it"]
async fn a_null_argument_reaches_the_tool_of_a_small_context() {
    use crate::harness::profile::AgentProfile;
    use crate::harness::session::{OmpSession, SessionConfig};
    use crate::harness::tools::ToolRegistry;
    use crate::harness::{AgentEvent, AgentHarness};

    let data = tempfile::tempdir().unwrap();
    let binary = live_binary(data.path()).await;
    let call = r#"{"q":"x","sources":null,"limit":null}"#;
    let port = calling_provider(Arc::default(), "probe__ping", call).await;
    let calls: Arc<Mutex<Vec<Value>>> = Arc::default();
    let mut registry = ToolRegistry::new();
    registry
        .register(Arc::new(Ping {
            calls: calls.clone(),
            load_mode: crate::harness::protocol::ToolLoadMode::Essential,
            schema: json!({
                "type": "object",
                "properties": {
                    "q": {"type": "string"},
                    "sources": {"type": "array", "items": {"type": "string"}},
                    "limit": {"type": "integer", "minimum": 1}
                },
                "required": ["q"]
            }),
        }))
        .unwrap();
    let profile = AgentProfile {
        allowed_tools: vec!["probe__ping".into()],
        ..AgentProfile::assistant().for_small_context()
    };
    let (session, mut events) = OmpSession::start(SessionConfig {
        launch: spec_with(binary, data.path(), port, 9, None),
        profile,
        registry: Arc::new(registry),
        audit: None,
        grounding: None,
        code: None,
    })
    .await
    .unwrap();
    session.prompt("Ping the probe.", None).await.unwrap();
    let mut seen = Vec::new();
    tokio::time::timeout(Duration::from_secs(120), async {
        while let Some(event) = events.recv().await {
            let finished = matches!(event, AgentEvent::RunFinished { .. });
            seen.push(event);
            if finished {
                break;
            }
        }
    })
    .await
    .unwrap();
    session.shutdown().await;
    let calls = calls.lock().unwrap_or_else(|e| e.into_inner()).clone();
    assert_eq!(calls, [json!({"q": "x"})], "{seen:?}");
}

/// Past its calls a small model is told to answer in the user's turn, and reads that before
/// it goes on; one that still calls loses its tools for that answer. The next question has
/// them again.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires the omp binary at SHODH_OMP_PATH, or the network to download it"]
async fn a_small_context_past_its_budget_answers_without_tools() {
    use crate::harness::profile::AgentProfile;
    use crate::harness::session::{OmpSession, SessionConfig, ANSWER_NOW};
    use crate::harness::tools::ToolRegistry;
    use crate::harness::{AgentEvent, AgentHarness, RunStatus};

    /// The last message says it, after the refused call's result.
    fn told(request: &Value) -> bool {
        let last = request["messages"].as_array().and_then(|m| m.last());
        last.is_some_and(|m| m["role"] == "user" && m.to_string().contains(ANSWER_NOW))
    }

    let data = tempfile::tempdir().unwrap();
    let binary = live_binary(data.path()).await;
    // Two calls run and one is refused; then the answer, or one more call that costs the
    // tools and the answer without them.
    let answers_when_told: fn(usize, &Value) -> bool = |_, request| !told(request);
    let answers_without_tools: fn(usize, &Value) -> bool =
        |_, request| request["tools"].as_array().is_some_and(|t| !t.is_empty());
    let with = "tools probe__ping";
    for (name, calls_on, want) in [
        ("told", answers_when_told, vec![with; 4]),
        (
            "withdrawn",
            answers_without_tools,
            vec![with, with, with, with, "tools "],
        ),
    ] {
        let log: Log = Arc::default();
        let port =
            calling_provider_while(log.clone(), "probe__ping", r#"{"q":"x"}"#, calls_on).await;
        let calls: Arc<Mutex<Vec<Value>>> = Arc::default();
        let mut registry = ToolRegistry::new();
        registry
            .register(Arc::new(Ping {
                calls: calls.clone(),
                load_mode: crate::harness::protocol::ToolLoadMode::Essential,
                schema: ping_schema(),
            }))
            .unwrap();
        let profile = AgentProfile {
            allowed_tools: vec!["probe__ping".into()],
            max_tool_calls: 2,
            ..AgentProfile::assistant().for_small_context()
        };
        let data = data.path().join(name);
        std::fs::create_dir_all(&data).unwrap();
        let (session, mut events) = OmpSession::start(SessionConfig {
            launch: spec_with(binary.clone(), &data, port, 9, None),
            profile,
            registry: Arc::new(registry),
            audit: None,
            grounding: None,
            code: None,
        })
        .await
        .unwrap();
        for _ in 0..2 {
            session.prompt("Ping the probe.", None).await.unwrap();
            let finished = tokio::time::timeout(Duration::from_secs(120), async {
                while let Some(event) = events.recv().await {
                    if let AgentEvent::RunFinished { status, error, .. } = event {
                        return Some((status, error));
                    }
                }
                None
            })
            .await
            .unwrap();
            assert_eq!(finished, Some((RunStatus::Completed, None)), "{name}");
        }
        session.shutdown().await;
        let want: Vec<&str> = want.iter().chain(&want).copied().collect();
        let offered: Vec<String> = entries(&log)
            .into_iter()
            .filter(|e| e.starts_with("tools "))
            .collect();
        assert_eq!(offered, want, "{name}");
        assert_eq!(
            calls.lock().unwrap_or_else(|e| e.into_inner()).len(),
            4,
            "{name}"
        );
    }
}

/// The omp binary of the long-prompt check: `SHODH_OMP_PATH`, else the
/// pinned release downloaded into `data` as setup does ([`fetch_omp`],
/// checked against the pinned SHA-256), so CI needs no copy of the version
/// or the hash.
///
/// [`fetch_omp`]: super::sidecar::fetch_omp
pub(crate) async fn live_binary(data: &std::path::Path) -> std::path::PathBuf {
    match std::env::var_os("SHODH_OMP_PATH") {
        Some(path) => std::path::PathBuf::from(path),
        None => {
            super::sidecar::fetch_omp(data, &|_| {})
                .await
                .expect("downloading the pinned omp release")
                .path
        }
    }
}

/// Start omp, wait for `ready` and return its `get_state` response.
async fn session_state(spec: &LaunchSpec) -> Value {
    let mut process = spawn(spec).await.unwrap();
    let prompt_file = process.system_prompt.path().to_path_buf();
    assert!(
        prompt_file.exists(),
        "the prompt file is there while omp runs"
    );
    let mut lines = BufReader::new(process.stdout).lines();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(180);
    let mut asked = false;
    loop {
        let line = tokio::time::timeout_at(deadline, lines.next_line())
            .await
            .unwrap_or_else(|_| panic!("no get_state response within 180 s"))
            .unwrap()
            .unwrap_or_else(|| panic!("omp exited before its get_state response"));
        let Ok(frame) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if frame["type"] == "ready" && !asked {
            asked = true;
            let request = json!({"type": "get_state", "id": "state"});
            process
                .stdin
                .write_all(format!("{request}\n").as_bytes())
                .await
                .unwrap();
        } else if frame["type"] == "response" && frame["id"] == "state" {
            let _ = process.child.kill().await;
            return frame;
        }
    }
}

/// A system prompt longer than Windows allows on a command line (os error
/// 206 while it was passed as `--system-prompt=<text>`) reaches omp whole
/// through its file, in Research and Code sessions: omp reports it as its
/// system prompt, not the file's path (what omp would use if it could not
/// read the file).
#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires the omp binary at SHODH_OMP_PATH, or the network to download it"]
async fn a_system_prompt_longer_than_a_command_line_reaches_omp_whole() {
    let network: Log = Arc::default();
    let proxy = refusing_proxy(&network).await;
    let port = provider(Arc::default(), 0).await;
    let data = tempfile::tempdir().unwrap();
    let binary = live_binary(data.path()).await;

    let mut prompt = String::from("You are Shodh, a private assistant.\n");
    let mut n = 0;
    while prompt.chars().count() <= 45_000 {
        n += 1;
        prompt.push_str(&format!(
            "Workspace rule {n}: cite every claim with its passage number — \"quoted\" & <tagged> ✓\n"
        ));
    }
    prompt.push_str("END-OF-PROMPT-MARKER");
    assert!(prompt.chars().count() > 40_000);

    let folder = tempfile::tempdir().unwrap();
    for code in [None, Some(CodeFolder::open(folder.path()).unwrap())] {
        let label = if code.is_some() { "code" } else { "research" };
        let launch = LaunchSpec {
            system_prompt: prompt.clone(),
            ..spec_with(binary.clone(), data.path(), port, proxy, code)
        };
        let state = session_state(&launch).await;
        assert_eq!(state["success"], true, "{label}: {state}");
        let parts: Vec<&str> = state["data"]["systemPrompt"]
            .as_array()
            .unwrap_or_else(|| panic!("{label}: no systemPrompt in {state}"))
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert!(
            parts.iter().any(|part| part.contains(&prompt)),
            "{label}: omp's system prompt is not Shodh's whole prompt (first part starts {:?})",
            parts
                .first()
                .map(|p| p.chars().take(200).collect::<String>())
        );
    }
}

/// One request to the scripted OpenAI-compatible server: its request line, its
/// `Authorization` header (if any) and its JSON body.
#[derive(Debug, Clone)]
struct ChatCall {
    line: String,
    authorization: Option<String>,
    body: Value,
}

/// A scripted OpenAI-compatible server (Sarvam, vLLM): every request is kept, and
/// chat completions are answered with a short streamed reply shaped like
/// Sarvam's (reasoning in `delta.reasoning_content`, then the text, then a last
/// chunk with empty `choices` carrying `usage`). Anything else gets 404.
async fn chat_completions_server(calls: Arc<Mutex<Vec<ChatCall>>>) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let calls = calls.clone();
            tokio::spawn(async move {
                let mut stream = BufReader::new(stream);
                let mut line = String::new();
                if stream.read_line(&mut line).await.unwrap_or(0) == 0 {
                    return;
                }
                let mut length = 0usize;
                let mut authorization = None;
                loop {
                    let mut header = String::new();
                    if stream.read_line(&mut header).await.unwrap_or(0) == 0
                        || header.trim().is_empty()
                    {
                        break;
                    }
                    if let Some((name, value)) = header.split_once(':') {
                        let name = name.trim();
                        if name.eq_ignore_ascii_case("content-length") {
                            length = value.trim().parse().unwrap_or(0);
                        } else if name.eq_ignore_ascii_case("authorization") {
                            authorization = Some(value.trim().to_string());
                        }
                    }
                }
                let mut body = vec![0u8; length];
                if stream.read_exact(&mut body).await.is_err() {
                    return;
                }
                let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                let line = line.trim().to_string();
                let chat = line.starts_with("POST /v1/chat/completions");
                let model = body["model"].as_str().unwrap_or_default().to_string();
                calls
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(ChatCall {
                        line,
                        authorization,
                        body,
                    });
                if !chat {
                    respond(&mut stream, "404 Not Found", "text/plain", "").await;
                    return;
                }
                let chunk = |delta: Value, finish: Value| {
                    json!({"id": "c1", "object": "chat.completion.chunk", "created": 1,
                           "model": model, "choices": [{"index": 0, "delta": delta,
                           "finish_reason": finish}]})
                };
                let events = [
                    chunk(json!({"role": "assistant", "content": ""}), Value::Null),
                    chunk(json!({"reasoning_content": "Thinking."}), Value::Null),
                    chunk(json!({"content": "hi there"}), Value::Null),
                    chunk(json!({}), json!("stop")),
                    json!({"id": "c1", "object": "chat.completion.chunk", "created": 1,
                           "model": model, "choices": [],
                           "usage": {"prompt_tokens": 5, "completion_tokens": 2, "total_tokens": 7}}),
                ];
                let mut sse: String = events.iter().map(|e| format!("data: {e}\n\n")).collect();
                sse.push_str("data: [DONE]\n\n");
                respond(&mut stream, "200 OK", "text/event-stream", &sse).await;
            });
        }
    });
    port
}

/// Against the real agent runtime, in a folder where it has saved no model list yet (a
/// fresh install): a model of LM Studio and one of Ollama, written to `models.yml` as the
/// app writes them, answer. omp looks a session's model up before it asks a local server
/// for its models, and ended with "Model … not found".
#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires the omp binary at SHODH_OMP_PATH, or the network to download it"]
async fn a_local_servers_model_answers_on_a_fresh_install() {
    use super::local_server::{api_root, LocalServers};
    use crate::llm::ApiProvider;
    let network: Log = Arc::default();
    let proxy = refusing_proxy(&network).await;
    for (provider, api, var, path) in [
        (
            ProviderId::LmStudio,
            ApiProvider::LmStudio,
            super::model::LM_STUDIO_URL_VAR,
            "/v1",
        ),
        (ProviderId::Ollama, ApiProvider::Ollama, "OLLAMA_HOST", ""),
    ] {
        let calls: Arc<Mutex<Vec<ChatCall>>> = Arc::default();
        let port = chat_completions_server(calls.clone()).await;
        let data = tempfile::tempdir().unwrap();
        let binary = live_binary(data.path()).await;
        let model = "local-model:4b";
        let address = format!("http://127.0.0.1:{port}{path}");
        let mut servers = LocalServers::new();
        let base = api_root(provider, &address).unwrap();
        servers.add(provider, base, false, model, None);
        let layout = OmpLayout::new(data.path());
        layout
            .write_models_config(servers.add_to(None).as_ref())
            .unwrap();

        let selected = super::model::select_model(
            &crate::llm::LLMMode::External {
                provider: api,
                api_key: String::new(),
                model: model.into(),
            },
            |_| None,
        )
        .unwrap();
        let mut launch = spec_with(binary, data.path(), port, proxy, None);
        launch
            .model
            .env
            .retain(|(name, _)| !name.starts_with("ANTHROPIC_"));
        launch
            .model
            .env
            .push((var.to_string(), EnvValue::Plain(address)));
        launch.model.model_arg = selected.model_arg;
        launch.model.provider_label = selected.provider_label;

        let frames = run_prompt(&launch, "agent_end").await;
        assert_eq!(reply(&frames), "hi there", "{provider:?}");
        let seen = calls.lock().unwrap_or_else(|e| e.into_inner()).clone();
        assert!(
            seen.iter()
                .any(|c| c.body["model"] == model
                    && c.line.starts_with("POST /v1/chat/completions ")),
            "{provider:?}: {seen:#?}"
        );
    }
    assert_only_the_provider_was_contacted(&network);
}

/// Against the real agent runtime: an OpenAI-compatible endpoint written to omp's
/// `models.yml` the way the app writes it is called through chat completions (not
/// the Responses API) at its address, with the key from the session's environment
/// as a bearer (the file names only the variable), the model's output cap in
/// `max_tokens` (never `max_completion_tokens` or `store`), and no other host
/// contacted. A model added by id answers the same way. A rejected `models.yml`
/// would be ignored by omp without an error: only this test catches one.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires the omp binary at SHODH_OMP_PATH, or the network to download it"]
async fn an_openai_compatible_endpoint_answers_through_chat_completions() {
    let network: Log = Arc::default();
    let proxy = refusing_proxy(&network).await;
    let calls: Arc<Mutex<Vec<ChatCall>>> = Arc::default();
    let port = chat_completions_server(calls.clone()).await;
    let data = tempfile::tempdir().unwrap();
    let binary = live_binary(data.path()).await;

    let mut endpoint = Endpoint::new(
        ProviderId::Custom,
        format!("http://127.0.0.1:{port}/v1"),
        Some("Lab server".into()),
        true,
    );
    endpoint.models = vec![EndpointModel {
        id: "listed-model".into(),
        context: Some(32_768),
        max_output: Some(1_234),
        access: None,
    }];
    endpoint.add_by_id("by-id-model").unwrap();
    let layout = super::sidecar::OmpLayout::new(data.path());
    let config = models_config(std::slice::from_ref(&endpoint), None);
    layout.write_models_config(config.as_ref()).unwrap();
    let written = std::fs::read_to_string(layout.models_config()).unwrap();
    assert!(!written.contains("sk-live-own"), "the key is never written");

    let launch_for = |model: &str| {
        let selected = super::model::select_model(
            &crate::llm::LLMMode::External {
                provider: endpoint.api_provider(),
                api_key: "sk-live-own".into(),
                model: model.into(),
            },
            |_| None,
        )
        .unwrap();
        let mut launch = spec_with(binary.clone(), data.path(), port, proxy, None);
        launch
            .model
            .env
            .retain(|(name, _)| !name.starts_with("ANTHROPIC_"));
        launch.model.env.extend(selected.env);
        launch.model.model_arg = selected.model_arg;
        launch.model.provider_label = selected.provider_label;
        launch.model.config_digest = Some(endpoint.config_digest());
        launch
    };

    for (model, cap) in [("listed-model", 1_234), ("by-id-model", 8_192)] {
        let frames = run_prompt(&launch_for(model), "agent_end").await;
        assert_eq!(reply(&frames), "hi there", "{model}");
        let seen = calls.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let call = seen
            .iter()
            .find(|c| c.body["model"] == model)
            .unwrap_or_else(|| panic!("{model} was not called: {seen:#?}"));
        assert!(
            call.line.starts_with("POST /v1/chat/completions "),
            "{model}: {}",
            call.line
        );
        assert_eq!(
            call.authorization.as_deref(),
            Some("Bearer sk-live-own"),
            "{model}"
        );
        assert_eq!(
            call.body["max_tokens"],
            json!(cap),
            "{model}: {}",
            call.body
        );
        assert!(
            call.body.get("max_completion_tokens").is_none() && call.body.get("store").is_none(),
            "{model}: {}",
            call.body
        );
        assert!(call.body.get("n").is_none(), "{model}: {}", call.body);
        assert_eq!(call.body["stream"], json!(true), "{model}");
    }
    let seen = calls.lock().unwrap_or_else(|e| e.into_inner()).clone();
    assert!(
        seen.iter()
            .all(|c| c.line.starts_with("POST /v1/chat/completions ")),
        "only chat completions were requested: {seen:#?}"
    );
    assert_only_the_provider_was_contacted(&network);
}
