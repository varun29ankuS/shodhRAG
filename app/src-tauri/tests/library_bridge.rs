//! The shipped program as the bridge other AI apps start (`library-mcp`): it is a
//! GUI-subsystem executable in release builds, so what matters is that its own `main`
//! speaks MCP on the pipes it was given, and nothing else, without starting the app.
//!
//! The answers themselves, over the same channel, are tested in
//! `shodh_rag::library_mcp::tests` and `library_share::tests`.

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};
use shodh_rag::library_mcp::bridge::NOT_LISTENING;
use shodh_rag::library_mcp::library::Outcome;
use shodh_rag::library_mcp::server::{Activity, LibraryHost, Server, SharedScope};
use shodh_rag::library_mcp::BRIDGE_ARG;
use shodh_rag::RAGEngine;

const WAIT: Duration = Duration::from_secs(30);

/// Another app with the bridge as its MCP server.
struct Client {
    child: Child,
    input: Option<ChildStdin>,
    lines: Receiver<String>,
}

impl Client {
    fn start(data_dir: &Path) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_shodh-rag-app"))
            .arg(BRIDGE_ARG)
            .env("SHODH_DATA_DIR", data_dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("the app's program starts");
        let output = child.stdout.take().expect("piped");
        let (told, lines) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(output).lines().map_while(Result::ok) {
                if told.send(line).is_err() {
                    break;
                }
            }
        });
        Self {
            input: child.stdin.take(),
            child,
            lines,
        }
    }

    fn send(&mut self, message: Value) {
        let input = self.input.as_mut().expect("still open");
        writeln!(input, "{message}").expect("the bridge reads");
        input.flush().expect("the bridge reads");
    }

    /// The next line, which must be a protocol message: nothing else may be on stdout.
    fn next(&self) -> Value {
        let line = self.lines.recv_timeout(WAIT).expect("the bridge answers");
        serde_json::from_str(&line).unwrap_or_else(|e| panic!("not a message ({e}): {line}"))
    }

    fn open(&mut self) {
        self.send(json!({
            "jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": {
                "protocolVersion": "2025-11-25",
                "capabilities": {},
                "clientInfo": { "name": "bridge-test", "version": "1" },
            },
        }));
        let opened = self.next();
        assert_eq!(opened["result"]["protocolVersion"], "2025-11-25");
        self.send(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
    }

    fn search(&mut self, id: u32) -> Value {
        self.send(json!({
            "jsonrpc": "2.0", "id": id, "method": "tools/call",
            "params": { "name": "search_library", "arguments": { "query": "recall" } },
        }));
        let answer = self.next();
        assert_eq!(answer["id"], id);
        answer["result"].clone()
    }

    /// Closes its input, as an app that quits does; the bridge must end by itself.
    fn close(mut self) {
        self.input = None;
        let ends = std::time::Instant::now() + WAIT;
        loop {
            if let Some(status) = self.child.try_wait().expect("the bridge's state") {
                assert!(status.success(), "{status}");
                break;
            }
            if std::time::Instant::now() >= ends {
                let _ = self.child.kill();
                panic!("the bridge did not end when its input closed");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            self.lines.recv_timeout(WAIT).is_err(),
            "nothing more is said"
        );
    }
}

#[test]
fn the_program_answers_as_a_bridge_and_says_when_shodh_is_closed() {
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path().join("profile");
    let mut client = Client::start(&profile);
    client.open();
    client.send(json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }));
    let tools = client.next();
    let names: Vec<&str> = tools["result"]["tools"]
        .as_array()
        .expect("a list")
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    assert_eq!(names, ["search_library", "read_document", "list_documents"]);

    let answer = client.search(3);
    assert_eq!(answer["isError"], true);
    assert_eq!(answer["content"][0]["text"], NOT_LISTENING);
    client.close();
    assert!(!profile.exists(), "the bridge opened the app's data");
}

/// A Shodh that shares nothing: what is under test is that the program finds it.
struct SharesNothing {
    seen: Arc<Mutex<Vec<Activity>>>,
}

#[async_trait::async_trait]
impl LibraryHost for SharesNothing {
    async fn scope(&self) -> Result<SharedScope, String> {
        Err("Nothing is shared in this test.".to_string())
    }

    fn engine(&self) -> Arc<tokio::sync::RwLock<RAGEngine>> {
        unreachable!("nothing is shared, so the index is never opened")
    }

    fn record(&self, activity: Activity) {
        self.seen
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(activity);
    }
}

#[test]
fn the_program_finds_the_shodh_of_its_own_profile() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let host = Arc::new(SharesNothing { seen: seen.clone() });
    let at = shodh_rag_app_lib::library_endpoint_of(Some(dir.path().as_os_str())).unwrap();
    let server = {
        let _inside = runtime.enter();
        Server::start(&at, host).expect("the channel opens")
    };

    let mut client = Client::start(dir.path());
    client.open();
    let answer = client.search(2);
    assert_eq!(answer["isError"], true);
    assert_eq!(
        answer["content"][0]["text"],
        "Nothing is shared in this test."
    );
    client.close();

    // Another profile's bridge does not reach it.
    let other = tempfile::tempdir().unwrap();
    let mut client = Client::start(other.path());
    client.open();
    assert_eq!(client.search(2)["content"][0]["text"], NOT_LISTENING);
    client.close();
    runtime.block_on(server.stop());

    let seen = seen.lock().unwrap_or_else(|e| e.into_inner());
    assert!(seen.iter().all(|a| a.client == "bridge-test"));
    assert!(seen.iter().any(|a| a.tool == "search_library"
        && a.outcome == Outcome::Refused("Nothing is shared in this test.".to_string())));
}
