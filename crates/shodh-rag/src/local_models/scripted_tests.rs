//! Starting, reading, keeping and choosing, with an engine that does what a test
//! wrote for it: this test binary, run as `llama-server` would be.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::AtomicUsize;

use super::*;
use crate::harness::protocol::{HostToolDefinition, ToolLoadMode};

/// What the engine does, in a file beside the model's.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Script {
    /// Tokens a second on the graphics and on the processor. `None`: the measurement
    /// fails.
    graphics: Option<(f64, f64)>,
    cpu: Option<(f64, f64)>,
    /// The model does not load on the processor.
    cpu_refuses: bool,
    load_ms: u64,
    read_ms: u64,
    /// Another text reaches the model right after the first it reads.
    intruder: bool,
}

fn beside(model: &Path, extension: &str) -> PathBuf {
    model.with_extension(extension)
}

/// The engine. A "token" is a byte of text.
#[test]
#[ignore = "started by the tests in this file"]
fn engine_entry() {
    let args: Vec<String> = std::env::args().collect();
    let value = |name: &str| {
        let at = args.iter().position(|a| a == name)?;
        args.get(at + 1).cloned()
    };
    let Some(model) = value("--model").map(PathBuf::from) else {
        return;
    };
    let script: Script =
        serde_json::from_slice(&std::fs::read(beside(&model, "script")).unwrap()).unwrap();
    let on_cpu = value("--device").as_deref() == Some("none");
    if on_cpu && script.cpu_refuses {
        println!("0.00.001 E failed to allocate buffer");
        return;
    }
    std::thread::sleep(Duration::from_millis(script.load_ms));
    if !on_cpu {
        println!("load_tensors: offloaded 9/9 layers to GPU");
    }
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    println!(
        "server is listening on http://{}",
        listener.local_addr().unwrap()
    );
    let engine = Arc::new(Engine {
        log: beside(&model, "log"),
        folder: value("--slot-save-path").map(PathBuf::from).unwrap(),
        speed: if on_cpu { script.cpu } else { script.graphics },
        intruder: AtomicBool::new(script.intruder),
        script,
        slot: Mutex::default(),
    });
    for stream in listener.incoming() {
        let engine = engine.clone();
        std::thread::spawn(move || engine.answer(stream.unwrap()));
    }
}

struct Engine {
    script: Script,
    speed: Option<(f64, f64)>,
    log: PathBuf,
    folder: PathBuf,
    /// The text the model has read.
    slot: Mutex<String>,
    intruder: AtomicBool,
}

impl Engine {
    fn answer(&self, mut stream: TcpStream) {
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut request = String::new();
        reader.read_line(&mut request).unwrap();
        let mut length = 0;
        loop {
            let mut header = String::new();
            reader.read_line(&mut header).unwrap();
            let header = header.trim().to_ascii_lowercase();
            if header.is_empty() {
                break;
            }
            if let Some(value) = header.strip_prefix("content-length:") {
                length = value.trim().parse().unwrap();
            }
        }
        let mut body = vec![0; length];
        reader.read_exact(&mut body).unwrap();
        let body: Value = serde_json::from_slice(&body).unwrap_or_default();
        let path = request.split(' ').nth(1).unwrap_or_default().to_string();
        let (status, answer) = match self.reply(&path, &body) {
            Some(answer) => ("200 OK", answer),
            None => ("400 Bad Request", json!({"error": "refused"})),
        };
        let answer = answer.to_string();
        let _ = write!(
            stream,
            "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\
             connection: close\r\n\r\n{answer}",
            answer.len()
        );
    }

    fn reply(&self, path: &str, body: &Value) -> Option<Value> {
        let text = body["prompt"].as_str().unwrap_or_default();
        // One request at a time, as the engine's one slot has it.
        let mut slot = lock(&self.slot);
        let mut log = std::fs::File::options()
            .create(true)
            .append(true)
            .open(&self.log)
            .unwrap();
        writeln!(log, "{path} {text}").unwrap();
        let file = || Some(self.folder.join(body["filename"].as_str()?));
        match path {
            "/props" => Some(json!({
                "chat_template_caps": {"supports_tools": true},
                "default_generation_settings": {"n_ctx": 8192},
            })),
            "/v1/chat/completions" => {
                *slot = body["messages"][0]["content"].as_str()?.to_string();
                Some(json!({}))
            }
            "/apply-template" => Some(json!({
                "prompt": format!(
                    "{}|{}|Hi",
                    body["tools"],
                    body["messages"][0]["content"].as_str()?
                ),
            })),
            "/completion" if body["n_predict"] == 0 => {
                std::thread::sleep(Duration::from_millis(self.script.read_ms));
                *slot = text.to_string();
                if self.intruder.swap(false, Ordering::SeqCst) {
                    slot.push_str("a private question");
                }
                Some(json!({"tokens_evaluated": text.len()}))
            }
            "/completion" => {
                *slot = text.to_string();
                let (reads, writes) = self.speed?;
                Some(json!({"timings": {
                    "prompt_per_second": reads,
                    "predicted_per_second": writes,
                }}))
            }
            "/slots/0?action=save" => {
                std::fs::write(file()?, slot.as_bytes()).ok()?;
                Some(json!({"n_saved": slot.len()}))
            }
            "/slots/0?action=restore" => {
                let read = std::fs::read_to_string(file()?).ok()?;
                *slot = read.strip_prefix("[]|").map(|_| read.clone())?;
                Some(json!({"n_restored": read.len()}))
            }
            "/sleep" => {
                slot.clear();
                println!("srv: entering sleeping state");
                Some(json!({}))
            }
            _ => None,
        }
    }
}

struct Setup {
    dir: tempfile::TempDir,
    id: String,
    model: PathBuf,
}

const OWN: &str = "Shodh's first rule.\nShodh's second rule.\nToday";

fn own_text() -> Prefix {
    Prefix::new(OWN, &[])
}

/// What the engine is asked to read for [`own_text`].
const OWN_READ: &str = "[]|Shodh's first rule.\nShodh's second rule.\n";

impl Setup {
    fn new(script: &Script) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let model = dir.path().join("own.gguf");
        std::fs::write(&model, gguf::tests::header(&gguf::tests::CHAT, None)).unwrap();
        let mut setup = Self {
            dir,
            id: String::new(),
            model,
        };
        setup.script(script);
        setup.id = setup.models(|m| m).add_own(&setup.model).unwrap().id;
        setup
    }

    fn script(&self, script: &Script) {
        let script = serde_json::to_vec(script).unwrap();
        std::fs::write(beside(&self.model, "script"), script).unwrap();
    }

    /// Shodh's models, as a start of Shodh has them.
    fn models(&self, with: impl FnOnce(LocalModels) -> LocalModels) -> Arc<LocalModels> {
        let archive = catalog::server_archive().expect("the tests run on a supported platform");
        let (program, args) = live_tests::entry_of("live_tests", "guard_entry");
        let guard = GuardCommand {
            program,
            args,
            env: Vec::new(),
        };
        let (server, mut first_args) = live_tests::entry_of("scripted_tests", "engine_entry");
        first_args.push("--".into());
        let models = with(LocalModels {
            test_engine: Some(install::Engine {
                server,
                graphics_library: None,
                first_args,
            }),
            free_space: |_| Ok(u64::MAX),
            saves_battery: || false,
            // No graphics but the ones a test names.
            graphics_failure: Mutex::new(Some("none here".to_string())),
            ..LocalModels::new(self.dir.path(), guard)
        });
        if !models.engine_installed() {
            install::tests::pretend_installed(&models.runtime_dir(), &archive);
        }
        models.ask_own_text(|| Box::pin(std::future::ready(Some(own_text()))));
        Arc::new(models)
    }

    fn with_graphics(&self) -> Arc<LocalModels> {
        self.models(|m| LocalModels {
            devices: Some("card".to_string()),
            graphics_failure: Mutex::new(None),
            ..m
        })
    }

    /// The requests since the last call, in order.
    fn asked(&self) -> String {
        let log = beside(&self.model, "log");
        let asked = std::fs::read_to_string(&log).unwrap_or_default();
        let _ = std::fs::remove_file(&log);
        asked
    }

    fn kept(&self) -> Vec<(String, String)> {
        let folder = prefix::folder(&self.dir.path().join(FOLDER));
        let Ok(entries) = std::fs::read_dir(folder) else {
            return Vec::new();
        };
        entries
            .map(|e| {
                let path = e.unwrap().path();
                let name = path.file_name().unwrap().to_string_lossy().into_owned();
                (name, std::fs::read_to_string(&path).unwrap())
            })
            .collect()
    }

    fn kept_texts(&self) -> Vec<String> {
        self.kept().into_iter().map(|(_, text)| text).collect()
    }
}

async fn send(connection: &Connection, path: &str, body: Value) {
    let response = client()
        .unwrap()
        .post(connection.base_url().replace("/v1", path))
        .bearer_auth(connection.key().expose())
        .json(&body)
        .send()
        .await
        .unwrap();
    assert!(response.status().is_success(), "{path}");
}

fn question(text: &str) -> Value {
    json!({"messages": [{"role": "user", "content": text}]})
}

async fn until(what: &str, holds: impl Fn() -> bool) {
    let waited = tokio::time::timeout(Duration::from_secs(60), async {
        while !holds() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    });
    assert!(waited.await.is_ok(), "never: {what}");
}

fn at_step(models: &LocalModels, wanted: StartStep) -> bool {
    matches!(models.state(), RunState::Starting { step, .. } if step == wanted)
}

/// Whoever asks while the model reads Shodh's text gets the server after it is kept:
/// nothing of a chat is in the file.
#[tokio::test(flavor = "multi_thread")]
async fn a_chat_that_asks_between_the_read_and_the_save_is_not_in_the_file() {
    let setup = Setup::new(&Script {
        read_ms: 1500,
        ..Script::default()
    });
    let models = setup.models(|m| m);
    let start = models.connect(&setup.id);
    let chat = async {
        until("it reads", || at_step(&models, StartStep::Reading)).await;
        assert!(models.reading().is_some_and(|r| r.ahead));
        // No one gets the address while it reads.
        assert!(models.connection().is_none() && models.provider_config().is_none());
        let connection = models.connect(&setup.id).await.unwrap();
        let ask = question("a private question");
        send(&connection, "/v1/chat/completions", ask).await;
    };
    let (started, ()) = tokio::join!(start, chat);
    drop(started.unwrap());
    let asked = setup.asked();
    let at = |what: &str| {
        asked
            .find(what)
            .unwrap_or_else(|| panic!("{what}: {asked}"))
    };
    let (read, saved) = (at("/completion "), at("action=save"));
    let chat = asked.rfind("/v1/chat/completions").unwrap();
    assert!(read < saved && saved < chat, "{asked}");
    assert_eq!(setup.kept_texts(), [OWN_READ]);
    assert_eq!(models.reading(), None);
}

/// Should another text get in all the same, the file is not kept.
#[tokio::test(flavor = "multi_thread")]
async fn a_file_with_more_than_shodhs_text_is_deleted() {
    let setup = Setup::new(&Script {
        intruder: true,
        ..Script::default()
    });
    let models = setup.models(|m| m);
    models.connect(&setup.id).await.unwrap();
    assert!(setup.asked().contains("action=save"));
    assert!(setup.kept().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_kept_text_is_loaded_and_a_damaged_one_read_again() {
    let setup = Setup::new(&Script::default());
    let first_reads = Arc::new(AtomicUsize::new(0));
    let start = || async {
        let models = setup.models(|m| m);
        let (own, reads) = (Arc::downgrade(&models), first_reads.clone());
        models.on_first_read(move || {
            // What is got ready meanwhile cannot reach the server.
            assert!(own.upgrade().unwrap().provider_config().is_none());
            reads.fetch_add(1, Ordering::SeqCst);
        });
        models.connect(&setup.id).await.unwrap();
        models.stop();
        setup.asked()
    };
    assert!(start().await.contains("action=save"));
    assert_eq!(first_reads.load(Ordering::SeqCst), 1);
    let again = start().await;
    assert_eq!(first_reads.load(Ordering::SeqCst), 1, "it is on disk");
    assert!(again.contains("action=restore"), "{again}");
    assert!(!again.contains("/completion "), "{again}");

    let folder = prefix::folder(&setup.dir.path().join(FOLDER));
    let name = setup.kept().remove(0).0;
    std::fs::write(folder.join(&name), b"cut sh").unwrap();
    std::fs::write(folder.join(prefix::part_name(&name)), b"half").unwrap();
    let damaged = start().await;
    assert!(damaged.contains("/completion "), "{damaged}");
    assert_eq!(setup.kept(), [(name, OWN_READ.to_string())]);
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_is_kept_on_a_full_disk() {
    let setup = Setup::new(&Script::default());
    let models = setup.models(|m| LocalModels {
        free_space: |_| Ok(SPARE_DISK_BYTES),
        ..m
    });
    models.connect(&setup.id).await.unwrap();
    let asked = setup.asked();
    assert!(asked.contains("/completion ") && !asked.contains("action=save"));
    assert!(setup.kept().is_empty());
}

/// A chat with a connected tool is read in memory only. After an idle unload it goes on
/// from Shodh's own text.
#[tokio::test(flavor = "multi_thread")]
async fn a_chats_own_tools_are_never_written_to_disk() {
    let setup = Setup::new(&Script::default());
    let models = setup.models(|m| m);
    let connection = models.connect(&setup.id).await.unwrap();
    let tool = HostToolDefinition {
        name: "mcp_notes".to_string(),
        description: "The person's private notes".to_string(),
        parameters: json!({}),
        ..own_tool()
    };
    let chat = Prefix::new(OWN, &[tool]);
    let stop = CancellationToken::new();
    setup.asked();
    assert!(models.prepare(connection.clone(), &own_text(), &stop).await);
    assert!(!setup.asked().contains("/completion "), "read at the start");
    assert!(models.prepare(connection.clone(), &chat, &stop).await);
    let asked = setup.asked();
    assert!(asked.contains("/completion ") && asked.contains("private notes"));
    assert!(!asked.contains("action="), "{asked}");
    assert!(models.prepare(connection.clone(), &chat, &stop).await);
    assert!(!setup.asked().contains("/completion "), "read once");

    send(&connection, "/sleep", json!({})).await;
    until("it forgets", || lock(&models.watched.read).is_empty()).await;
    setup.asked();
    assert!(models.prepare(connection.clone(), &chat, &stop).await);
    let asked = setup.asked();
    let at = |what: &str| {
        asked
            .find(what)
            .unwrap_or_else(|| panic!("{what}: {asked}"))
    };
    assert!(at("action=restore") < at("/completion "), "{asked}");
    assert!(!asked.contains("action=save"), "{asked}");
    assert_eq!(setup.kept_texts(), [OWN_READ]);
}

fn own_tool() -> HostToolDefinition {
    HostToolDefinition {
        name: "t".to_string(),
        label: "T".to_string(),
        description: String::new(),
        parameters: json!({}),
        load_mode: ToolLoadMode::Essential,
    }
}

/// Stopped while it reads, the model is ready without a file.
#[tokio::test(flavor = "multi_thread")]
async fn stopping_the_read_leaves_the_model_ready() {
    let setup = Setup::new(&Script {
        read_ms: 60_000,
        ..Script::default()
    });
    let models = setup.models(|m| m);
    let stop = CancellationToken::new();
    let stopping = async {
        until("it reads", || at_step(&models, StartStep::Reading)).await;
        stop.cancel();
    };
    let (connected, ()) = tokio::join!(models.connect_until(&setup.id, &stop), stopping);
    connected.unwrap();
    assert!(matches!(models.state(), RunState::Ready { .. }));
    assert_eq!(models.reading(), None);
    assert!(setup.kept().is_empty());
}

/// Each caller stops for itself: the start goes on for the other, and ends with the last.
#[tokio::test(flavor = "multi_thread")]
async fn one_callers_stop_is_not_anothers() {
    let setup = Setup::new(&Script {
        load_ms: 1500,
        ..Script::default()
    });
    let models = setup.models(|m| m);
    let (first, second) = (CancellationToken::new(), CancellationToken::new());
    let stopping = async {
        until("it starts", || at_step(&models, StartStep::Loading)).await;
        until("both wait", || lock(&models.callers).waiting.len() == 2).await;
        first.cancel();
    };
    let (stopped, connected, ()) = tokio::join!(
        async {
            let stopped = models.connect_until(&setup.id, &first).await;
            // At once, not when the model has loaded for the other.
            assert!(at_step(&models, StartStep::Loading));
            stopped
        },
        models.connect_until(&setup.id, &second),
        stopping
    );
    assert_eq!(stopped.map(|_| ()), Err(LocalModelError::Cancelled));
    drop(connected.unwrap());
    models.stop();

    let (first, second) = (CancellationToken::new(), CancellationToken::new());
    let stopping = async {
        until("it starts", || at_step(&models, StartStep::Loading)).await;
        until("both wait", || lock(&models.callers).waiting.len() == 2).await;
        assert!(matches!(
            models.remove(&setup.id).await,
            Err(LocalModelError::Busy(_))
        ));
        first.cancel();
        second.cancel();
    };
    let (one, two, ()) = tokio::join!(
        models.connect_until(&setup.id, &first),
        models.connect_until(&setup.id, &second),
        stopping
    );
    assert_eq!(one.map(|_| ()), Err(LocalModelError::Cancelled));
    assert_eq!(two.map(|_| ()), Err(LocalModelError::Cancelled));
    until("it is stopped", || models.state() == RunState::Stopped).await;
    models.connect(&setup.id).await.unwrap();
}

/// Deleting a model stops a chat's text being read, and takes what was kept with it.
#[tokio::test(flavor = "multi_thread")]
async fn a_model_is_deleted_while_it_prepares() {
    let setup = Setup::new(&Script::default());
    let models = setup.models(|m| m);
    drop(models.connect(&setup.id).await.unwrap());
    models.stop();
    assert_eq!(setup.kept().len(), 1);
    setup.script(&Script {
        read_ms: 60_000,
        ..Script::default()
    });
    let connection = models.connect(&setup.id).await.unwrap();
    let chat = Prefix::new("Another chat.\nIts rules.\nToday", &[]);
    let stop = CancellationToken::new();
    let preparing = models.prepare(connection, &chat, &stop);
    let deleting = async {
        until("it reads", || models.reading().is_some()).await;
        models.remove(&setup.id).await
    };
    let (prepared, deleted) = tokio::join!(preparing, deleting);
    assert!(!prepared);
    deleted.unwrap();
    assert_eq!(models.state(), RunState::Stopped);
    assert!(setup.kept().is_empty());
}

/// The graphics are the faster ones: measured once, then loaded there at once, until
/// the person asks to measure again.
#[cfg(not(target_os = "macos"))]
#[tokio::test(flavor = "multi_thread")]
async fn faster_graphics_are_loaded_again_and_remembered() {
    let setup = Setup::new(&Script {
        graphics: Some((400.0, 30.0)),
        cpu: Some((60.0, 9.0)),
        ..Script::default()
    });
    let models = setup.with_graphics();
    let steps = Arc::new(Mutex::new(Vec::new()));
    let (seen, told) = (Arc::downgrade(&models), steps.clone());
    models.on_change(move || {
        if let Some(RunState::Starting { step, .. }) = seen.upgrade().map(|m| m.state()) {
            lock(&told).push(step);
        }
    });
    let connection = models.connect(&setup.id).await.unwrap();
    assert_eq!(connection.processor(), Processor::Graphics);
    use StartStep::{Comparing, Loading, Reading};
    let compared = [Loading, Comparing, Loading, Reading];
    assert_eq!(std::mem::take(&mut *lock(&steps)), compared);
    assert_eq!(models.measured(), BTreeSet::from([setup.id.clone()]));
    assert!(matches!(
        models.measure_again(&setup.id).await,
        Err(LocalModelError::Busy(_))
    ));
    drop(connection);
    models.stop();

    drop(models.connect(&setup.id).await.unwrap());
    assert_eq!(std::mem::take(&mut *lock(&steps)), [Loading]);

    // The processor is the faster one now.
    setup.script(&Script {
        graphics: Some((40.0, 3.0)),
        cpu: Some((60.0, 9.0)),
        ..Script::default()
    });
    models.measure_again(&setup.id).await.unwrap();
    assert!(models.measured().is_empty());
    let connection = models.connect(&setup.id).await.unwrap();
    assert_eq!(connection.processor(), Processor::Cpu);
    assert_eq!(*lock(&steps), [Loading, Comparing, Reading]);
}

/// Only a certain choice is remembered, and none is made on battery saver.
#[cfg(not(target_os = "macos"))]
#[tokio::test(flavor = "multi_thread")]
async fn a_speed_that_was_not_measured_is_not_remembered() {
    let graphics = Some((40.0, 5.0));
    for (script, saves_battery, remembered) in [
        (
            Script {
                graphics,
                cpu_refuses: true,
                ..Script::default()
            },
            false,
            true,
        ),
        // The processor's measurement fails.
        (
            Script {
                graphics,
                ..Script::default()
            },
            false,
            false,
        ),
        (
            Script {
                graphics,
                cpu: Some((400.0, 30.0)),
                ..Script::default()
            },
            true,
            false,
        ),
    ] {
        let setup = Setup::new(&script);
        let models = setup.models(|m| LocalModels {
            devices: Some("card".to_string()),
            graphics_failure: Mutex::new(None),
            saves_battery: if saves_battery { || true } else { || false },
            ..m
        });
        let connection = models.connect(&setup.id).await.unwrap();
        assert_eq!(connection.processor(), Processor::Graphics, "{script:?}");
        assert_eq!(!models.measured().is_empty(), remembered, "{script:?}");
        drop(connection);
        if saves_battery {
            assert_eq!(
                models.measure_again(&setup.id).await,
                Err(LocalModelError::SavesBattery)
            );
        }
    }
}
