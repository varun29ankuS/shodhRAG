//! The whole way: a real MCP client starts a real bridge process, which
//! speaks MCP over real stdin and stdout and reaches a server in this process
//! over the real pipe or socket, in front of a real index.

use std::collections::{BTreeMap, HashMap};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout};
use tokio::sync::{Notify, RwLock};

use super::bridge::{self, supported_versions, CLOSED, MODERN_VERSION, NOT_LISTENING};
use super::endpoint::{connect, Endpoint};
use super::library::{Outcome, CONNECT, LIST_DOCUMENTS, READ_DOCUMENT, SEARCH_LIBRARY, TOOLS};
use super::lock;
use super::server::{Activity, LibraryHost, Server, SharedScope};
use super::wire::{read_line, Line, MAX_REQUEST_BYTES};
use crate::harness::mcp::{McpClient, Transport};
use crate::harness::tools::UNTRUSTED_NOTICE;
use crate::processing::pdf_fixtures::{build_pdf, text};
use crate::RAGEngine;

/// Set for the bridge process: the folder its test's endpoint is named after.
const BRIDGE_ENV: &str = "SHODH_TEST_LIBRARY_BRIDGE";

/// Longest wait for something that must happen.
const PATIENCE: Duration = Duration::from_secs(60);

/// The bridge process's entry point when this test binary is started as one;
/// an ordinary run passes through.
#[test]
fn bridge_child_entry() {
    if let Some(dir) = std::env::var_os(BRIDGE_ENV) {
        // End libtest's "test ... " line, so messages start on their own.
        let _ = std::io::stdout().write_all(b"\n");
        bridge::serve_stdio(Endpoint::for_test(Path::new(&dir)).map_err(|e| e.to_string()));
    }
}

const BRIDGE_ARGS: [&str; 4] = [
    "--exact",
    "library_mcp::tests::bridge_child_entry",
    "--nocapture",
    "--test-threads=1",
];

fn bridge_transport(dir: &Path) -> Transport {
    Transport::Stdio {
        command: std::env::current_exe().unwrap().display().to_string(),
        args: BRIDGE_ARGS.map(str::to_string).to_vec(),
        env: BTreeMap::from([(BRIDGE_ENV.to_string(), dir.display().to_string())]),
        cwd: None,
    }
}

/// A client that writes and reads the protocol's lines itself.
struct Raw {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl Raw {
    fn start(dir: &Path) -> Self {
        let mut child = tokio::process::Command::new(std::env::current_exe().unwrap())
            .args(BRIDGE_ARGS)
            .env(BRIDGE_ENV, dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        Self {
            stdin: child.stdin.take().unwrap(),
            stdout: BufReader::new(child.stdout.take().unwrap()),
            child,
        }
    }

    async fn write(&mut self, line: &str) {
        self.stdin.write_all(line.as_bytes()).await.unwrap();
        self.stdin.write_all(b"\n").await.unwrap();
        self.stdin.flush().await.unwrap();
    }

    /// The next message (libtest's own lines are skipped).
    async fn next(&mut self) -> Value {
        tokio::time::timeout(PATIENCE, async {
            loop {
                let mut line = String::new();
                assert_ne!(self.stdout.read_line(&mut line).await.unwrap(), 0, "ended");
                if let Ok(message) = serde_json::from_str::<Value>(&line) {
                    return message;
                }
            }
        })
        .await
        .expect("no message")
    }

    async fn ask(&mut self, message: Value) -> Value {
        self.write(&message.to_string()).await;
        self.next().await
    }
}

/// A request of the current protocol revision.
fn modern(id: impl Into<Value>, method: &str, mut params: Value) -> Value {
    params["_meta"] = json!({
        "io.modelcontextprotocol/protocolVersion": MODERN_VERSION,
        "io.modelcontextprotocol/clientCapabilities": {},
        "io.modelcontextprotocol/clientInfo": { "name": "Raw client", "version": "1" }
    });
    json!({ "jsonrpc": "2.0", "id": id.into(), "method": method, "params": params })
}

struct Host {
    engine: Arc<RwLock<RAGEngine>>,
    scope: Mutex<Result<SharedScope, String>>,
    activity: Mutex<Vec<Activity>>,
    /// While set, a request waits here before it learns what is shared.
    hold: Mutex<Option<Arc<Notify>>>,
}

#[async_trait]
impl LibraryHost for Host {
    async fn scope(&self) -> Result<SharedScope, String> {
        let hold = lock(&self.hold).clone();
        if let Some(reached) = hold {
            reached.notify_one();
            std::future::pending::<()>().await;
        }
        lock(&self.scope).clone()
    }
    fn engine(&self) -> Arc<RwLock<RAGEngine>> {
        self.engine.clone()
    }
    fn record(&self, activity: Activity) {
        lock(&self.activity).push(activity);
    }
}

impl Host {
    fn share(&self, sources: &[&str]) {
        *lock(&self.scope) = Ok(SharedScope {
            source_ids: sources.iter().map(|s| s.to_string()).collect(),
            files: Vec::new(),
        });
    }

    /// The Activity entries of tool calls, waiting until there are `count`.
    async fn calls(&self, count: usize) -> Vec<Activity> {
        for _ in 0..PATIENCE.as_millis() / 20 {
            let calls: Vec<Activity> = lock(&self.activity)
                .iter()
                .filter(|a| a.tool != CONNECT)
                .cloned()
                .collect();
            if calls.len() >= count {
                return calls;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!(
            "{count} calls were not recorded: {:?}",
            lock(&self.activity)
        );
    }
}

struct Library {
    dir: tempfile::TempDir,
    host: Arc<Host>,
    server: Option<Server>,
    /// The file of the workspace that is not shared.
    private: PathBuf,
}

impl Library {
    /// Two indexed sources: "papers" (shared) holds a PDF with three pages,
    /// "private" (not shared) a PDF about the same thing.
    async fn open() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut config = crate::config::RAGConfig::default();
        config.data_dir = dir.path().join("data");
        config.embedding.model_dir = dir.path().join("models");
        config.embedding.use_e5 = false;
        config.embedding.dimension = crate::statements::testing::DIM;
        config.search.min_score_threshold = 0.0;
        let mut engine = Box::pin(RAGEngine::new(config)).await.unwrap();
        engine
            .attach_search_models(crate::rag_engine::SearchModels::from_embedder(Arc::new(
                crate::statements::testing::HashEmbedder,
            )))
            .unwrap();
        let page = |lines: [&str; 3]| {
            lines
                .iter()
                .zip([700.0, 680.0, 660.0])
                .map(|(line, y)| text(72.0, y, 12.0, line))
                .collect::<Vec<_>>()
        };
        let papers = dir.path().join("papers");
        let private = dir.path().join("private");
        for folder in [&papers, &private] {
            std::fs::create_dir(folder).unwrap();
        }
        let paper = papers.join("Harbour.pdf");
        std::fs::write(
            &paper,
            build_pdf(
                &[
                    page([
                        "The harbour survey began in the spring of the first year.",
                        "Boats were counted each morning from the northern pier,",
                        "and the weather was written down beside every count.",
                    ]),
                    page([
                        "The lighthouse keeper recorded forty two herons at dawn.",
                        "Most of the herons stood on the rocks below the lighthouse",
                        "until the tide covered them later in the morning.",
                    ]),
                    page([
                        "Fishing licences are renewed at the office every winter.",
                        "The fee has not changed since the survey was started,",
                        "although the number of licences has fallen by a third.",
                    ]),
                ],
                None,
            ),
        )
        .unwrap();
        let secret = private.join("Diary.pdf");
        std::fs::write(
            &secret,
            build_pdf(
                &[page([
                    "My private diary says the lighthouse keeper invented the herons.",
                    "Nobody else knows that the herons at the lighthouse at dawn",
                    "were painted wood, and nobody must ever read this page.",
                ])],
                None,
            ),
        )
        .unwrap();
        for (file, space) in [(&paper, "papers"), (&secret, "private")] {
            Box::pin(engine.add_document_from_file(
                file,
                HashMap::from([("space_id".to_string(), space.to_string())]),
            ))
            .await
            .unwrap();
        }
        let host = Arc::new(Host {
            engine: Arc::new(RwLock::new(engine)),
            scope: Mutex::new(Err("Sharing is off.".to_string())),
            activity: Mutex::default(),
            hold: Mutex::default(),
        });
        host.share(&["papers"]);
        let mut library = Self {
            dir,
            host,
            server: None,
            private: secret,
        };
        library.start();
        library
    }

    fn endpoint(&self) -> Endpoint {
        Endpoint::for_test(self.dir.path()).unwrap()
    }

    fn start(&mut self) {
        self.server = Some(Server::start(&self.endpoint(), self.host.clone()).unwrap());
    }

    async fn stop(&mut self) {
        if let Some(server) = self.server.take() {
            server.stop().await;
        }
    }

    async fn client(&self) -> McpClient {
        McpClient::connect(&bridge_transport(self.dir.path()))
            .await
            .unwrap()
    }
}

/// The JSON an answer carries after its notice.
fn body(text: &str) -> Value {
    let (notice, body) = text.split_once('\n').unwrap_or_else(|| panic!("{text}"));
    assert_eq!(notice, UNTRUSTED_NOTICE);
    serde_json::from_str(body).unwrap()
}

const QUESTION: &str = "how many herons did the lighthouse keeper record at dawn";

#[tokio::test]
async fn another_app_gets_a_passage_with_its_page_and_nothing_unshared() {
    let library = Box::pin(Library::open()).await;
    let client = library.client().await;
    let listed: Vec<String> = client
        .list_tools()
        .await
        .unwrap()
        .into_iter()
        .map(|t| {
            assert!(t.read_only() && t.closed_world(), "{t:?}");
            t.name
        })
        .collect();
    assert_eq!(listed, TOOLS);

    // Search: the passage, cited with the page it is on.
    let found = client
        .call_tool(SEARCH_LIBRARY, json!({ "query": QUESTION }))
        .await
        .unwrap();
    assert!(!found.is_error, "{}", found.text);
    let passages = body(&found.text)["passages"].as_array().unwrap().clone();
    let first = &passages[0];
    assert_eq!(first["document"], "Harbour.pdf");
    assert!(
        first["text"].as_str().unwrap().contains("forty two herons"),
        "{first}"
    );
    let page = first["page"].as_str().unwrap();
    assert_eq!(first["cite_as"], format!("Harbour.pdf, p. {page}"));
    // A keyword score depends on the whole library, unshared documents included.
    assert!(first.get("score").is_none());
    let id = first["document_id"].as_str().unwrap().to_string();
    // The private document says the same words and is nowhere in the answer;
    // neither is any path of this computer.
    let root = library.dir.path().display().to_string();
    for hidden in [
        "diary",
        "Diary",
        "painted wood",
        &root,
        &root.replace('\\', "/"),
    ] {
        assert!(!found.text.contains(hidden), "{hidden} in {}", found.text);
    }

    // Read the page the lighthouse is on.
    let read = client
        .call_tool(READ_DOCUMENT, json!({ "document_id": id, "page": 2 }))
        .await
        .unwrap();
    assert!(!read.is_error, "{}", read.text);
    let read = body(&read.text);
    assert_eq!(read["location"], "page 2");
    assert_eq!(read["document"], "Harbour.pdf");
    assert_eq!(read["passages"][0]["page"], "2");
    assert_eq!(read["passages"][0]["cite_as"], "Harbour.pdf, p. 2");
    let text = read["passages"][0]["text"].as_str().unwrap();
    assert!(text.contains("forty two herons") && !text.contains("licences"));

    // A page it does not have.
    let missing = client
        .call_tool(READ_DOCUMENT, json!({ "document_id": id, "page": 9 }))
        .await
        .unwrap();
    assert!(missing.is_error && missing.text.contains("pages 1 to 3"));

    // List.
    let list = client.call_tool(LIST_DOCUMENTS, json!({})).await.unwrap();
    let list = body(&list.text);
    assert_eq!(list["total"], 1);
    assert_eq!(list["documents"][0]["document_id"], id);

    // Every request is recorded, with the client's name, before its answer.
    let done = |tool| Activity {
        client: "shodh".to_string(),
        tool,
        outcome: Outcome::Done { documents: 1 },
    };
    let calls = library.host.calls(4).await;
    assert_eq!(calls[0], done(SEARCH_LIBRARY));
    assert_eq!(calls[1], done(READ_DOCUMENT));
    assert_eq!(calls[2].tool, READ_DOCUMENT);
    assert_eq!(
        calls[2].outcome,
        Outcome::Refused("That part of the document could not be read.".into())
    );
    assert_eq!(calls[3], done(LIST_DOCUMENTS));
    assert!(lock(&library.host.activity)
        .iter()
        .any(|a| a.tool == CONNECT && a.client == "shodh"));
}

/// A page longer than one answer says where to read on, and that offset with
/// the same page gives the rest, still cited with its page.
#[tokio::test]
async fn a_page_longer_than_an_answer_can_be_read_to_its_end() {
    let library = Box::pin(Library::open()).await;
    // 110 lines of small print, about 17,000 characters.
    let lines: Vec<String> = (0..110)
        .map(|n| {
            format!(
                "Entry {n} of the harbour ledger lists the boats that came in, the cargo they \
                 carried, the weather on the pier and the name of the person who wrote it down."
            )
        })
        .collect();
    let page = lines
        .iter()
        .zip(0u8..)
        .map(|(line, n)| text(40.0, 740.0 - 6.0 * f32::from(n), 4.0, line))
        .collect();
    let file = library.dir.path().join("papers").join("Ledger.pdf");
    std::fs::write(&file, build_pdf(&[page], None)).unwrap();
    Box::pin(library.host.engine.write().await.add_document_from_file(
        &file,
        HashMap::from([("space_id".to_string(), "papers".to_string())]),
    ))
    .await
    .unwrap();

    let client = library.client().await;
    let listed = client
        .call_tool(LIST_DOCUMENTS, json!({ "name_contains": "ledger" }))
        .await
        .unwrap();
    let id = body(&listed.text)["documents"][0]["document_id"].clone();
    let client = &client;
    let read = |args: Value| async move {
        let answer = client.call_tool(READ_DOCUMENT, args).await.unwrap();
        assert!(!answer.is_error, "{}", answer.text);
        body(&answer.text)
    };
    let words = |read: &Value| {
        let passages = read["passages"].as_array().unwrap();
        assert!(passages
            .iter()
            .all(|p| p["cite_as"].as_str().unwrap().ends_with(", p. 1")));
        let text: Vec<&str> = passages.iter().filter_map(|p| p["text"].as_str()).collect();
        text.join(" ")
    };
    let first = read(json!({ "document_id": id, "page": 1 })).await;
    let next = first["next_offset"].as_u64().expect("the page was cut");
    assert!(words(&first).contains("Entry 0 of"));
    assert!(!words(&first).contains("Entry 109 of"));
    let rest = read(json!({ "document_id": id, "page": 1, "offset": next })).await;
    assert!(words(&rest).contains("Entry 109 of"));
    assert!(rest.get("next_offset").is_none(), "{rest}");
}

#[tokio::test]
async fn an_unshared_document_cannot_be_reached_by_search_id_or_path() {
    let library = Box::pin(Library::open()).await;
    let private_id = {
        let engine = library.host.engine.read().await;
        let rows = engine.document_sources().await.unwrap();
        let row = rows.iter().find(|r| r.space_id == "private").unwrap();
        row.doc_id.clone()
    };
    let client = library.client().await;
    let read = |id: String| client.call_tool(READ_DOCUMENT, json!({ "document_id": id }));

    // Its real id, its path in several spellings, its name, and an id that
    // never existed all get the same words.
    let unknown = read("00000000-0000-4000-8000-000000000000".into())
        .await
        .unwrap();
    assert!(unknown.is_error);
    let path = library.private.display().to_string();
    for attempt in [
        private_id,
        path.clone(),
        path.replace('\\', "/"),
        path.to_lowercase(),
        "Diary.pdf".to_string(),
        "../private/Diary.pdf".to_string(),
    ] {
        assert_eq!(read(attempt.clone()).await.unwrap(), unknown, "{attempt}");
    }
    // Arguments of the in-app tools do not widen anything.
    for args in [
        json!({ "query": QUESTION, "sources": ["private"] }),
        json!({ "query": QUESTION, "workspace": "private" }),
    ] {
        assert!(
            client
                .call_tool(SEARCH_LIBRARY, args)
                .await
                .unwrap()
                .is_error
        );
    }
    let found = client
        .call_tool(
            SEARCH_LIBRARY,
            json!({ "query": "private diary painted wood", "limit": 10 }),
        )
        .await
        .unwrap();
    assert!(!found.text.contains("Diary") && !found.text.contains("painted"));

    // The same document is found once its workspace is shared, so the checks
    // above did not pass for want of a match; and no longer once it is not.
    library.host.share(&["private"]);
    let found = client
        .call_tool(SEARCH_LIBRARY, json!({ "query": QUESTION }))
        .await
        .unwrap();
    assert!(found.text.contains("Diary.pdf") && !found.text.contains("Harbour"));
    library.host.share(&[]);
    let nothing = client
        .call_tool(SEARCH_LIBRARY, json!({ "query": QUESTION }))
        .await
        .unwrap();
    assert!(nothing.is_error && !nothing.text.contains("Diary"));
}

#[tokio::test]
async fn sharing_that_is_off_is_refused_in_words_and_works_once_on() {
    let mut library = Box::pin(Library::open()).await;
    library.stop().await;
    // Nothing listens: the client still connects, and its calls say why.
    let client = library.client().await;
    let ask = || client.call_tool(SEARCH_LIBRARY, json!({ "query": QUESTION }));
    let off = ask().await.unwrap();
    assert!(off.is_error);
    assert_eq!(off.text, NOT_LISTENING);
    assert!(lock(&library.host.activity).is_empty());

    // Turned on: the same bridge works, without the client reconnecting.
    library.start();
    assert!(!ask().await.unwrap().is_error);

    // The app says no (Local-only mode, say): refused, and recorded.
    *lock(&library.host.scope) = Err("Local-only mode is on.".to_string());
    let refused = ask().await.unwrap();
    assert!(refused.is_error);
    assert_eq!(refused.text, "Local-only mode is on.");
    let calls = library.host.calls(2).await;
    assert_eq!(
        calls[1].outcome,
        Outcome::Refused("Local-only mode is on.".into())
    );
}

#[tokio::test]
async fn the_app_quitting_during_a_request_is_a_clear_error() {
    let mut library = Box::pin(Library::open()).await;
    let client = library.client().await;
    let reached = Arc::new(Notify::new());
    *lock(&library.host.hold) = Some(reached.clone());
    let (answer, ()) = tokio::join!(
        client.call_tool(SEARCH_LIBRARY, json!({ "query": QUESTION })),
        async {
            tokio::time::timeout(PATIENCE, reached.notified())
                .await
                .unwrap();
            library.stop().await;
        }
    );
    let answer = answer.unwrap();
    assert!(answer.is_error);
    assert_eq!(answer.text, CLOSED);
    assert_eq!(library.host.calls(1).await[0].outcome, Outcome::Stopped);
    // The bridge lives on and finds Shodh when it is open again.
    *lock(&library.host.hold) = None;
    library.start();
    let again = client
        .call_tool(SEARCH_LIBRARY, json!({ "query": QUESTION }))
        .await
        .unwrap();
    assert!(!again.is_error, "{}", again.text);
}

#[tokio::test]
async fn the_current_protocol_revision_needs_no_handshake() {
    let library = Box::pin(Library::open()).await;
    let mut raw = Raw::start(library.dir.path());

    let discovered = raw.ask(modern("d", "server/discover", json!({}))).await;
    assert_eq!(discovered["id"], "d");
    let result = &discovered["result"];
    assert_eq!(result["resultType"], "complete");
    assert_eq!(result["supportedVersions"], json!(supported_versions()));
    assert!(result["capabilities"]["tools"].is_object());
    assert_eq!(
        result["_meta"]["io.modelcontextprotocol/serverInfo"]["name"],
        "shodh"
    );

    let tools = raw.ask(modern(1, "tools/list", json!({}))).await;
    assert_eq!(tools["result"]["resultType"], "complete");
    assert!(tools["result"]["ttlMs"].is_u64());
    assert_eq!(tools["result"]["cacheScope"], "private");
    assert_eq!(tools["result"]["tools"].as_array().unwrap().len(), 3);

    let call = json!({ "name": SEARCH_LIBRARY, "arguments": { "query": QUESTION } });
    let found = raw.ask(modern(2, "tools/call", call.clone())).await;
    assert_eq!(found["id"], 2);
    assert_eq!(found["result"]["resultType"], "complete");
    assert_eq!(found["result"]["isError"], false);
    assert!(found["result"].get("structuredContent").is_none());
    let text = found["result"]["content"][0]["text"].as_str().unwrap();
    assert_eq!(body(text)["passages"][0]["document"], "Harbour.pdf");
    assert_eq!(library.host.calls(1).await[0].client, "Raw client");

    // Another version, a request without its version, and removed methods.
    let mut old = modern(3, "tools/list", json!({}));
    old["params"]["_meta"]["io.modelcontextprotocol/protocolVersion"] = json!("2030-01-01");
    let refused = raw.ask(old).await;
    assert_eq!(refused["error"]["code"], -32022);
    assert_eq!(
        refused["error"]["data"],
        json!({
            "supported": ["2026-07-28", "2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"],
            "requested": "2030-01-01"
        })
    );
    let bare = json!({ "jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": call });
    assert_eq!(raw.ask(bare).await["error"]["code"], -32602);
    for method in ["ping", "resources/list"] {
        let gone = raw.ask(modern(5, method, json!({}))).await;
        assert_eq!(gone["error"]["code"], -32601, "{method}");
    }
    let unknown = modern(6, "tools/call", json!({ "name": "delete_library" }));
    let unknown = raw.ask(unknown).await;
    assert_eq!(unknown["error"]["code"], -32602);

    // The process ends when its input does.
    drop(raw.stdin);
    let status = tokio::time::timeout(PATIENCE, raw.child.wait())
        .await
        .expect("the bridge did not end");
    assert!(status.unwrap().success());
}

#[tokio::test]
async fn malformed_and_oversized_input_is_survived() {
    let library = Box::pin(Library::open()).await;
    let mut raw = Raw::start(library.dir.path());
    for (line, code) in [
        ("{not json".to_string(), -32700),
        ("\"text\"".to_string(), -32600),
        ("[]".to_string(), -32600),
        ("[".repeat(100_000), -32700),
        (json!({ "id": 1, "method": "ping" }).to_string(), -32600),
        (
            json!({ "jsonrpc": "2.0", "id": 1.5, "method": "ping" }).to_string(),
            -32600,
        ),
        (
            json!({ "jsonrpc": "2.0", "id": null, "method": "ping" }).to_string(),
            -32600,
        ),
        (format!("\"{}\"", "x".repeat(3 * 1024 * 1024)), -32600),
    ] {
        raw.write(&line).await;
        let answer = raw.next().await;
        let start: String = line.chars().take(60).collect();
        assert_eq!(answer["error"]["code"], code, "{start}: {answer}");
        assert_ne!(answer.get("id"), Some(&Value::Null), "{start}");
    }
    // Too much for the app: refused by the bridge.
    let long = json!({ "name": SEARCH_LIBRARY, "arguments": { "query": "x".repeat(100_000) } });
    let answer = raw.ask(modern(1, "tools/call", long)).await;
    assert_eq!(answer["result"]["isError"], true);

    // Straight to the pipe or socket, past the bridge: bytes that are no
    // request, a request that is too long, one from another version, and a
    // connection closed at once.
    let endpoint = library.endpoint();
    let other_version = json!({ "v": 99, "ask": { "kind": "hello" } }).to_string();
    for message in [
        b"\xff\xfe\x00garbage\n".to_vec(),
        [vec![b'x'; MAX_REQUEST_BYTES + 1], b"\n".to_vec()].concat(),
        format!("{other_version}\n").into_bytes(),
    ] {
        let mut stream = BufReader::new(connect(&endpoint).await.unwrap());
        stream.write_all(&message).await.unwrap();
        stream.flush().await.unwrap();
        let Line::Full(reply) = read_line(&mut stream, 4096).await.unwrap() else {
            panic!("no reply");
        };
        let reply: Value = serde_json::from_slice(&reply).unwrap();
        assert_eq!(reply["is_error"], true, "{reply}");
    }
    drop(connect(&endpoint).await.unwrap());

    // Everything still works.
    let call = json!({ "name": SEARCH_LIBRARY, "arguments": { "query": QUESTION } });
    let found = raw.ask(modern(2, "tools/call", call)).await;
    assert_eq!(found["result"]["isError"], false, "{found}");
}

#[tokio::test]
async fn a_cancelled_call_is_stopped_and_never_answered() {
    let library = Box::pin(Library::open()).await;
    let mut raw = Raw::start(library.dir.path());
    let reached = Arc::new(Notify::new());
    *lock(&library.host.hold) = Some(reached.clone());
    let call = json!({ "name": LIST_DOCUMENTS });
    raw.write(&modern(7, "tools/call", call).to_string()).await;
    tokio::time::timeout(PATIENCE, reached.notified())
        .await
        .unwrap();
    let cancel = json!({
        "jsonrpc": "2.0", "method": "notifications/cancelled", "params": { "requestId": 7 }
    });
    raw.write(&cancel.to_string()).await;
    // The app stops waiting on it...
    assert_eq!(library.host.calls(1).await[0].outcome, Outcome::Stopped);
    // ...and the next message is the next request's answer.
    let next = raw.ask(modern(8, "tools/list", json!({}))).await;
    assert_eq!(next["id"], 8);
}

#[tokio::test]
async fn a_batch_of_the_revision_that_has_them_is_answered_as_one() {
    let library = Box::pin(Library::open()).await;
    let mut raw = Raw::start(library.dir.path());
    let hello = json!({
        "jsonrpc": "2.0", "id": 0, "method": "initialize",
        "params": {
            "protocolVersion": "2025-03-26", "capabilities": {},
            "clientInfo": { "name": "Batcher", "version": "1" }
        }
    });
    let hello = raw.ask(hello).await;
    assert_eq!(hello["result"]["protocolVersion"], "2025-03-26");
    raw.write(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#)
        .await;
    let batch = json!([
        { "jsonrpc": "2.0", "id": 1, "method": "ping" },
        { "jsonrpc": "2.0", "method": "notifications/anything" },
        {
            "jsonrpc": "2.0", "id": 2, "method": "tools/call",
            "params": { "name": LIST_DOCUMENTS, "arguments": {} }
        }
    ]);
    let answers = raw.ask(batch).await;
    let ids: Vec<&Value> = answers
        .as_array()
        .unwrap()
        .iter()
        .map(|a| &a["id"])
        .collect();
    assert_eq!(ids, [&json!(1), &json!(2)]);
}
