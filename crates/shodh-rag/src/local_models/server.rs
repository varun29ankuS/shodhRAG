//! `llama-server`, the engine of the built-in models: its arguments, its log and
//! its model. How it is started and ended with Shodh is [`super::process`].
//!
//! - It listens on `127.0.0.1` only, on a port the system picks, and answers only
//!   with the key made for this launch, which it gets in its environment. Its web
//!   page, tools and slot list are off, and it may not reach the network.
//! - It starts with none of Shodh's environment but what a program needs to run:
//!   llama.cpp reads any `LLAMA_ARG_*` variable as a setting.
//! - It unloads the model after [`IDLE_UNLOAD`] without a request and loads it again
//!   for the next one, on the same port with the same key.

use std::ffi::OsString;
use std::path::Path;
use std::process::ExitStatus;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use tokio_util::sync::CancellationToken;

use super::catalog::{self, Sampling, CONTEXT_TOKENS};
use super::install::Engine;
use super::process::{self, GuardCommand, ManagedProcess, Program, STOP_TIMEOUT};
use crate::harness::model::Secret;

/// The model is unloaded after this long without a request.
pub const IDLE_UNLOAD: Duration = Duration::from_secs(10 * 60);
/// The longest a model may take to load: the largest is 21 GB, which a hard disk
/// reads in about four minutes.
pub const LOAD_TIMEOUT: Duration = Duration::from_secs(10 * 60);
/// The longest a graphics card may take, before the processor gets its turn.
pub const GRAPHICS_LOAD_TIMEOUT: Duration = Duration::from_secs(4 * 60);
/// The longest the engine may take to list the graphics devices.
const LIST_TIMEOUT: Duration = Duration::from_secs(30);
/// Tokens read in one go. Between two of them the server says how far it is, and
/// larger ones read no faster.
const BATCH_TOKENS: &str = "512";
/// The same on a processor, where each takes a few seconds.
const PROCESSOR_BATCH_TOKENS: &str = "256";
/// How soon a start that is stopped ends.
const STOP_CHECK: Duration = Duration::from_millis(100);
/// The last lines kept of a starting server's log, for the reason it failed.
const LOG_LINES: usize = 60;

const KEY_VAR: &str = "LLAMA_API_KEY";
const GRAPHICS_VAR: &str = "GGML_BACKEND_PATH";

/// Where the model runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Processor {
    Graphics,
    Cpu,
}

/// Why the server did not start.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum StartError {
    #[error("The model engine couldn't start: {0}")]
    Spawn(String),
    #[error("Not enough free memory for this model. Close other apps or pick a smaller one")]
    Memory,
    #[error("Windows is missing a part the model engine needs. Install the Microsoft Visual C++ Redistributable, then try again")]
    MissingRuntime,
    #[error("The model engine stopped while loading: {0}")]
    Exited(String),
    #[error("The model took too long to load. Try again, or pick a smaller one")]
    TimedOut,
    #[error("This model can't use tools, so it can't search your library")]
    NoTools,
    #[error("The model engine doesn't answer: {0}")]
    NoAnswer(String),
    #[error("Stopped")]
    Stopped,
}

/// What to start.
#[derive(Debug, Clone)]
pub struct Launch<'a> {
    pub engine: &'a Engine,
    pub model: &'a Path,
    /// The id requests name the model by.
    pub alias: &'a str,
    pub sampling: Option<Sampling>,
    /// The computer's memory, which bounds the prompts kept for reuse.
    pub memory_bytes: u64,
    pub processor: Processor,
    /// The graphics devices to use, by llama.cpp's names; every one when `None`.
    pub devices: Option<&'a str>,
    pub idle_unload: Duration,
    /// Where the texts the model has read are kept ([`super::prefix`]).
    pub read_folder: Option<&'a Path>,
    /// How long the model may take to load.
    pub load_timeout: Duration,
    /// Cancelled when the person stops the start.
    pub stop: &'a CancellationToken,
    pub guard: &'a GuardCommand,
    /// Hears every line of the server's log, for as long as it runs.
    pub watch: Watch,
}

/// Hears the lines of a server's log. No line holds a prompt or an answer.
#[derive(Clone)]
pub struct Watch(pub std::sync::Arc<dyn Fn(&str) + Send + Sync>);

impl std::fmt::Debug for Watch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Watch")
    }
}

impl Launch<'_> {
    /// The server's arguments. Nothing secret: a command line is visible to
    /// every program of this user.
    fn args(&self) -> Vec<OsString> {
        let mut args = self.engine.first_args.clone();
        args.extend(["--model".into(), self.model.into()]);
        let mut add = |values: &[&str]| args.extend(values.iter().map(OsString::from));
        add(&["--alias", self.alias]);
        add(&["--host", "127.0.0.1", "--port", "0"]);
        add(&["--no-ui", "--offline", "--no-slots"]);
        add(&["--cors-origins", "localhost"]);
        add(&["--ctx-size", &CONTEXT_TOKENS.to_string()]);
        // One answer at a time: a second would halve the context of both.
        add(&["--parallel", "1"]);
        let cache_mib = catalog::prompt_cache(self.memory_bytes) / (1024 * 1024);
        add(&["--cache-ram", &cache_mib.to_string()]);
        add(&["--jinja", "--reasoning", "off"]);
        add(&[
            "--sleep-idle-seconds",
            &self.idle_unload.as_secs().max(1).to_string(),
        ]);
        // 4: where the layers went is logged at this level; prompts are not.
        add(&["--log-verbosity", "4", "--log-colors", "off"]);
        if let Some(s) = self.sampling {
            add(&["--temp", &s.temperature.to_string()]);
            add(&["--top-p", &s.top_p.to_string()]);
            add(&["--top-k", &s.top_k.to_string()]);
            add(&["--min-p", &s.min_p.to_string()]);
            add(&["--presence-penalty", &s.presence_penalty.to_string()]);
        }
        let batch = match self.processor {
            Processor::Graphics => BATCH_TOKENS,
            Processor::Cpu => PROCESSOR_BATCH_TOKENS,
        };
        add(&["--batch-size", batch, "--ubatch-size", batch]);
        match (self.processor, self.devices) {
            (Processor::Cpu, _) => {
                add(&["--device", "none"]);
                // Reading gains from every thread of a core, unlike writing, which keeps
                // llama.cpp's own choice (one a core).
                if let Ok(threads) = std::thread::available_parallelism() {
                    add(&["--threads-batch", &threads.to_string()]);
                }
            }
            (Processor::Graphics, Some(devices)) => add(&["--device", devices]),
            (Processor::Graphics, None) => {}
        }
        if let Some(folder) = self.read_folder {
            args.extend(["--slot-save-path".into(), folder.into()]);
        }
        args
    }

    /// The server as a program to start.
    fn program(&self, key: &Secret) -> Program<'_> {
        Program {
            path: &self.engine.server,
            args: self.args(),
            env: self.env(key),
            guard: self.guard,
        }
    }

    /// The server's whole environment.
    fn env(&self, key: &Secret) -> Vec<(OsString, OsString)> {
        let mut env: Vec<(OsString, OsString)> = process::system_env();
        env.push((KEY_VAR.into(), key.expose().into()));
        if self.processor == Processor::Graphics {
            env.extend(graphics_env(self.engine));
        }
        env
    }
}

/// What makes the engine load its graphics library.
fn graphics_env(engine: &Engine) -> Option<(OsString, OsString)> {
    let library = engine.graphics_library.as_ref()?;
    Some((GRAPHICS_VAR.into(), library.into()))
}

/// What the engine lists as devices. Blocking.
pub fn list_devices(
    engine: &Engine,
    guard: &GuardCommand,
    stop: &CancellationToken,
) -> Result<Vec<String>, StartError> {
    let mut env = process::system_env();
    env.extend(graphics_env(engine));
    let (process, lines) = ManagedProcess::start(&Program {
        path: &engine.server,
        args: vec!["--list-devices".into()],
        env,
        guard,
    })
    .map_err(StartError::Spawn)?;
    let deadline = Instant::now() + LIST_TIMEOUT;
    let mut listed = Vec::new();
    loop {
        if stop.is_cancelled() {
            return Err(StartError::Stopped);
        }
        let left = deadline.saturating_duration_since(Instant::now());
        match lines.recv_timeout(left.min(STOP_CHECK)) {
            Ok(line) => listed.push(line),
            Err(RecvTimeoutError::Timeout) if left > STOP_CHECK => {}
            Err(RecvTimeoutError::Timeout) => return Err(StartError::TimedOut),
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    process.end(STOP_TIMEOUT);
    Ok(listed)
}

/// A running server. Dropping it ends the server.
pub struct Server {
    process: ManagedProcess,
    pub port: u16,
    pub key: Secret,
    pub processor: Processor,
}

impl std::fmt::Debug for Server {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Server")
            .field("port", &self.port)
            .field("key", &self.key)
            .field("processor", &self.processor)
            .finish_non_exhaustive()
    }
}

/// What the starting server's log has said.
#[derive(Debug, Default)]
struct StartLog {
    lines: std::collections::VecDeque<String>,
    on_graphics: bool,
}

impl StartLog {
    /// Reads one line; the port, once the server listens.
    fn read(&mut self, line: String) -> Option<u16> {
        if let Some(layers) = offloaded_layers(&line) {
            self.on_graphics = layers > 0;
        }
        let port = listening_port(&line);
        if self.lines.len() == LOG_LINES {
            self.lines.pop_front();
        }
        self.lines.push_back(line);
        port
    }

    /// Why the server ended while loading.
    fn failure(&self, status: Option<ExitStatus>) -> StartError {
        // STATUS_DLL_NOT_FOUND
        #[cfg(windows)]
        if status.and_then(|s| s.code()) == Some(0xC000_0135_u32 as i32) {
            return StartError::MissingRuntime;
        }
        let memory = ["failed to allocate", "unable to allocate", "out of memory"];
        if self.lines.iter().any(|line| {
            let line = line.to_ascii_lowercase();
            memory.iter().any(|m| line.contains(m))
        }) {
            return StartError::Memory;
        }
        let error = self
            .lines
            .iter()
            .rev()
            .find_map(|line| error_text(line))
            .map(|text| crate::harness::truncate_chars(text, 200))
            .or_else(|| status.map(|s| s.to_string()))
            .unwrap_or_else(|| "no reason given".to_string());
        StartError::Exited(error)
    }
}

/// The message of a log line llama.cpp marks as an error (`0.01.234 E text`), or
/// of its first lines before the log starts (`error: text`).
fn error_text(line: &str) -> Option<&str> {
    let text = line
        .split_once(" E ")
        .map(|(_, text)| text)
        .or_else(|| line.strip_prefix("E "))
        .or_else(|| {
            line.to_ascii_lowercase()
                .starts_with("error")
                .then_some(line)
        })?;
    Some(text.trim()).filter(|t| !t.is_empty())
}

/// `... listening on http://127.0.0.1:52113`.
fn listening_port(line: &str) -> Option<u16> {
    let (_, address) = line.split_once("listening on http://")?;
    let port = address.trim().trim_end_matches('/').rsplit(':').next()?;
    port.parse().ok().filter(|port| *port != 0)
}

/// `load_tensors: offloaded 25/33 layers to GPU`.
fn offloaded_layers(line: &str) -> Option<u32> {
    let (_, rest) = line.split_once("offloaded ")?;
    let (layers, rest) = rest.split_once('/')?;
    rest.contains("layers to GPU")
        .then(|| layers.trim().parse().ok())?
}

impl Server {
    /// Start a server and wait until it has loaded its model and listens.
    /// Blocking.
    pub fn start(launch: &Launch<'_>) -> Result<Self, StartError> {
        let key = process::new_key();
        let (process, log) =
            ManagedProcess::start(&launch.program(&key)).map_err(StartError::Spawn)?;
        let mut server = Self {
            process,
            port: 0,
            key,
            processor: launch.processor,
        };
        let (port, on_graphics) = server.wait_until_listening(&log, launch)?;
        let watch = launch.watch.clone();
        std::thread::Builder::new()
            .name("shodh-model-watch".to_string())
            .spawn(move || log.iter().for_each(|line| (watch.0)(&line)))
            .map_err(|e| StartError::Spawn(e.to_string()))?;
        server.port = port;
        if !on_graphics {
            server.processor = Processor::Cpu;
        }
        tracing::info!(
            model = launch.alias,
            processor = ?server.processor,
            "the built-in model is loaded"
        );
        Ok(server)
    }

    fn wait_until_listening(
        &self,
        lines: &Receiver<String>,
        launch: &Launch<'_>,
    ) -> Result<(u16, bool), StartError> {
        let deadline = Instant::now() + launch.load_timeout;
        let mut log = StartLog::default();
        loop {
            if launch.stop.is_cancelled() {
                return Err(StartError::Stopped);
            }
            let left = deadline.saturating_duration_since(Instant::now());
            match lines.recv_timeout(left.min(STOP_CHECK)) {
                Ok(line) => {
                    (launch.watch.0)(&line);
                    if let Some(port) = log.read(line) {
                        return Ok((port, log.on_graphics));
                    }
                }
                // Both outputs closed: the server ended.
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(log.failure(self.process.end(STOP_TIMEOUT)))
                }
                Err(RecvTimeoutError::Timeout) if left > STOP_CHECK => {}
                Err(RecvTimeoutError::Timeout) => return Err(StartError::TimedOut),
            }
        }
    }

    /// `http://127.0.0.1:<port>`, without a path.
    pub fn address(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    pub fn is_running(&self) -> bool {
        self.process.is_running()
    }

    /// How the server ended; `None` while it runs.
    pub fn ended(&self) -> Option<ExitStatus> {
        self.process.ended()
    }

    /// End the server and wait until it is gone.
    pub fn stop(&self) {
        self.process.end(Duration::ZERO);
    }

    #[cfg(test)]
    pub(crate) fn child_id(&self) -> u32 {
        self.process.id()
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn launch<'a>(engine: &'a Engine, guard: &'a GuardCommand) -> Launch<'a> {
        static STOP: std::sync::LazyLock<CancellationToken> =
            std::sync::LazyLock::new(CancellationToken::new);
        Launch {
            engine,
            model: Path::new("/models/a b.gguf"),
            alias: "qwen3.5-4b",
            sampling: None,
            memory_bytes: 8 << 30,
            processor: Processor::Graphics,
            devices: None,
            idle_unload: IDLE_UNLOAD,
            read_folder: None,
            load_timeout: LOAD_TIMEOUT,
            stop: &STOP,
            guard,
            watch: Watch(std::sync::Arc::new(|_| {})),
        }
    }

    fn parts() -> (Engine, GuardCommand) {
        (
            Engine {
                server: PathBuf::from("/engine/llama-server"),
                graphics_library: Some(PathBuf::from("/engine/graphics/libggml-vulkan.so")),
                first_args: Vec::new(),
            },
            GuardCommand {
                program: PathBuf::from("/shodh"),
                args: vec![process::GUARD_ARG.into()],
                env: Vec::new(),
            },
        )
    }

    fn pair(args: &[OsString], name: &str) -> Option<String> {
        let at = args.iter().position(|a| a == name)?;
        args.get(at + 1).map(|v| v.to_string_lossy().into_owned())
    }

    #[test]
    fn the_server_is_private_and_its_key_is_not_on_the_command_line() {
        let (engine, guard) = parts();
        let launch = launch(&engine, &guard);
        let args = launch.args();
        assert_eq!(pair(&args, "--host").as_deref(), Some("127.0.0.1"));
        assert_eq!(pair(&args, "--port").as_deref(), Some("0"));
        assert_eq!(pair(&args, "--cors-origins").as_deref(), Some("localhost"));
        for flag in ["--no-ui", "--offline", "--no-slots"] {
            assert!(args.iter().any(|a| a == flag), "{flag}");
        }
        assert!(!args.iter().any(|a| a.to_string_lossy().contains("key")));

        let key = process::new_key();
        let command = process::command(&launch.program(&key)).unwrap();
        let line = format!("{:?}", command.get_args().collect::<Vec<_>>());
        assert!(!line.contains(key.expose()));
        let env: Vec<_> = command
            .get_envs()
            .filter_map(|(k, v)| Some((k.to_str()?.to_string(), v?.to_os_string())))
            .collect();
        assert!(env.contains(&(KEY_VAR.into(), key.expose().into())));
        // The guard's command does not carry it either.
        assert!(env
            .iter()
            .filter(|(name, _)| name == process::GUARD_COMMAND_VAR)
            .all(|(_, value)| !value.to_string_lossy().contains(key.expose())));
    }

    #[test]
    fn only_a_graphics_attempt_loads_the_graphics_library() {
        let (engine, guard) = parts();
        let mut launch = launch(&engine, &guard);
        let has_library = |launch: &Launch| {
            launch
                .env(&Secret::new("k"))
                .iter()
                .any(|(name, _)| name == GRAPHICS_VAR)
        };
        assert!(has_library(&launch));
        assert_eq!(pair(&launch.args(), "--device"), None);
        launch.processor = Processor::Cpu;
        assert!(!has_library(&launch));
        assert_eq!(pair(&launch.args(), "--device").as_deref(), Some("none"));
    }

    #[test]
    fn the_prompt_cache_follows_the_computers_memory() {
        let (engine, guard) = parts();
        let mut launch = launch(&engine, &guard);
        for (gib, mib) in [(4u64, 512), (8, 512), (16, 1024), (32, 2048), (128, 4096)] {
            launch.memory_bytes = gib << 30;
            assert_eq!(
                pair(&launch.args(), "--cache-ram"),
                Some(mib.to_string()),
                "{gib} GiB"
            );
        }
    }

    #[test]
    fn the_log_says_the_port_and_where_the_layers_went() {
        let mut log = StartLog::default();
        assert_eq!(
            log.read("0.00.812.021 I load_tensors: offloaded 25/33 layers to GPU".into()),
            None
        );
        assert!(log.on_graphics);
        assert_eq!(
            log.read(
                "0.01.100.000 I srv  server_on_listening: listening on http://127.0.0.1:52113"
                    .into()
            ),
            Some(52113)
        );
        assert_eq!(listening_port("listening on http://127.0.0.1:0"), None);
        assert_eq!(listening_port("listening on unix:/tmp/x"), None);
        assert_eq!(offloaded_layers("offloaded 0/33 layers to GPU"), Some(0));
        assert_eq!(
            offloaded_layers("offloading 3 repeating layers to GPU"),
            None
        );
    }

    #[test]
    fn a_failure_gives_its_reason() {
        let failure = |lines: &[&str]| {
            let mut log = StartLog::default();
            for line in lines {
                log.read(line.to_string());
            }
            log.failure(None)
        };
        assert_eq!(
            failure(&[
                "0.00.100.000 I build: 13642",
                "0.00.200.000 E llama_model_load: error loading model: bad magic",
                "0.00.300.000 I bye",
            ]),
            StartError::Exited("llama_model_load: error loading model: bad magic".into())
        );
        assert_eq!(
            failure(&["error while handling argument \"--device\": invalid device: X"]),
            StartError::Exited(
                "error while handling argument \"--device\": invalid device: X".into()
            )
        );
        assert_eq!(
            failure(&["0.1 E ggml_backend_cpu_buffer_type_alloc_buffer: failed to allocate buffer of size 9"]),
            StartError::Memory
        );
        assert_eq!(failure(&[]), StartError::Exited("no reason given".into()));
    }

    #[test]
    fn a_server_that_cannot_start_says_so() {
        let (mut engine, mut guard) = parts();
        let dir = tempfile::tempdir().unwrap();
        engine.server = dir.path().join("no-such-server");
        guard.program = dir.path().join("no-such-guard");
        let error = Server::start(&launch(&engine, &guard)).unwrap_err();
        assert!(matches!(error, StartError::Spawn(_)), "{error}");
    }
}
