//! One running `llama-server`: how it is started, watched and ended.
//!
//! - It listens on `127.0.0.1` only, on a port the system picks, and answers only
//!   with the key made for this launch, which it gets in its environment. Its web
//!   page, tools and slot list are off, and it may not reach the network.
//! - It starts with none of Shodh's environment but what a program needs to run:
//!   llama.cpp reads any `LLAMA_ARG_*` variable as a setting.
//! - It never outlives Shodh. On Windows it is in a job that ends with Shodh's
//!   process. Elsewhere Shodh starts itself as a guard ([`guard_main`]), which
//!   starts the server and ends it when the pipe from Shodh closes, however Shodh
//!   ended.
//! - It unloads the model after [`IDLE_UNLOAD`] without a request and loads it again
//!   for the next one, on the same port with the same key.

use std::ffi::{OsStr, OsString};
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use super::catalog::{Sampling, CONTEXT_TOKENS};
use super::install::Engine;
use crate::harness::model::Secret;

/// The model is unloaded after this long without a request.
pub const IDLE_UNLOAD: Duration = Duration::from_secs(10 * 60);
/// The longest a model may take to load: the largest is 21 GB, which a hard disk
/// reads in about four minutes.
pub const LOAD_TIMEOUT: Duration = Duration::from_secs(10 * 60);
/// How long a server asked to end gets before it is killed.
const STOP_TIMEOUT: Duration = Duration::from_secs(3);
/// The last lines kept of a starting server's log, for the reason it failed.
const LOG_LINES: usize = 60;

/// The variable naming the program (and its arguments) the guard starts, as a
/// JSON list ([`guard_main`]).
pub const GUARD_COMMAND_VAR: &str = "SHODH_MODEL_GUARD_COMMAND";
/// The argument that starts Shodh as the guard (see the app's `main`).
pub const GUARD_ARG: &str = "--model-server-guard";
const KEY_VAR: &str = "LLAMA_API_KEY";
const GRAPHICS_VAR: &str = "GGML_BACKEND_PATH";

/// Where the model runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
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
}

/// How the guard is started (macOS, Linux): Shodh's own program with
/// [`GUARD_ARG`]. The tests start their own binary instead.
#[derive(Debug, Clone)]
pub struct GuardCommand {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    pub env: Vec<(OsString, OsString)>,
}

impl GuardCommand {
    pub fn current_exe() -> std::io::Result<Self> {
        Ok(Self {
            program: std::env::current_exe()?,
            args: vec![GUARD_ARG.into()],
            env: Vec::new(),
        })
    }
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
    pub guard: &'a GuardCommand,
}

impl Launch<'_> {
    /// The server's arguments. Nothing secret: a command line is visible to
    /// every program of this user.
    fn args(&self) -> Vec<OsString> {
        let mut args: Vec<OsString> = vec!["--model".into(), self.model.into()];
        let mut add = |values: &[&str]| args.extend(values.iter().map(OsString::from));
        add(&["--alias", self.alias]);
        add(&["--host", "127.0.0.1", "--port", "0"]);
        add(&["--no-ui", "--offline", "--no-slots"]);
        add(&["--cors-origins", "localhost"]);
        add(&["--ctx-size", &CONTEXT_TOKENS.to_string()]);
        // One answer at a time: a second would halve the context of both.
        add(&["--parallel", "1"]);
        add(&["--cache-ram", &self.prompt_cache_mib().to_string()]);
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
        match (self.processor, self.devices) {
            (Processor::Cpu, _) => add(&["--device", "none"]),
            (Processor::Graphics, Some(devices)) => add(&["--device", devices]),
            (Processor::Graphics, None) => {}
        }
        args
    }

    /// Memory for prompts already read, so a chat is not read again from its
    /// start after something else used the model: a sixteenth of the computer's,
    /// between 512 MiB and 4 GiB (llama.cpp's default is 8 GiB on any computer).
    fn prompt_cache_mib(&self) -> u64 {
        (self.memory_bytes / 16 / (1024 * 1024)).clamp(512, 4096)
    }

    /// The server's whole environment.
    fn env(&self, key: &Secret) -> Vec<(OsString, OsString)> {
        let mut env: Vec<(OsString, OsString)> = inherited_env(|name| std::env::var_os(name));
        env.push((KEY_VAR.into(), key.expose().into()));
        if let (Processor::Graphics, Some(library)) =
            (self.processor, &self.engine.graphics_library)
        {
            env.push((GRAPHICS_VAR.into(), library.into()));
        }
        env
    }
}

/// The variables of this process the server gets: what a program needs to find
/// the system's libraries and drivers, and a folder for a graphics driver's
/// compiled shaders.
fn inherited_env(get: impl Fn(&str) -> Option<OsString>) -> Vec<(OsString, OsString)> {
    const NAMES: &[&str] = &[
        "SystemRoot",
        "windir",
        "SystemDrive",
        "ProgramData",
        "ProgramFiles",
        "ProgramFiles(x86)",
        "LOCALAPPDATA",
        "APPDATA",
        "USERPROFILE",
        "TEMP",
        "TMP",
        "TMPDIR",
        "HOME",
        "XDG_CACHE_HOME",
        "XDG_DATA_DIRS",
        "XDG_RUNTIME_DIR",
        "LANG",
        "NUMBER_OF_PROCESSORS",
        "PROCESSOR_ARCHITECTURE",
    ];
    let mut env: Vec<(OsString, OsString)> = NAMES
        .iter()
        .filter_map(|name| get(name).map(|value| (OsString::from(name), value)))
        .collect();
    // The Windows build needs Microsoft's C++ runtime, which it does not carry:
    // Shodh's own copy is beside Shodh.exe.
    let mut path: Vec<PathBuf> = Vec::new();
    if cfg!(windows) {
        path.extend(
            std::env::current_exe()
                .ok()
                .and_then(|exe| exe.parent().map(Path::to_path_buf)),
        );
    }
    if let Some(inherited) = get("PATH") {
        path.extend(std::env::split_paths(&inherited));
    }
    if let Ok(joined) = std::env::join_paths(path) {
        env.push(("PATH".into(), joined));
    }
    env
}

/// A running server. Dropping it ends the server.
pub struct Server {
    child: Mutex<Child>,
    #[cfg(windows)]
    job: Mutex<Option<crate::child_job::KillOnClose>>,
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

/// A key for one launch: 256 random bits.
fn new_key() -> Secret {
    use rand::RngCore;
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    Secret::new(hex::encode(bytes))
}

impl Server {
    /// Start a server and wait until it has loaded its model and listens.
    /// Blocking.
    pub fn start(launch: &Launch<'_>) -> Result<Self, StartError> {
        Self::start_within(launch, LOAD_TIMEOUT)
    }

    fn start_within(launch: &Launch<'_>, timeout: Duration) -> Result<Self, StartError> {
        let key = new_key();
        let mut command = command(launch, &key).map_err(StartError::Spawn)?;
        let mut child = command
            .spawn()
            .map_err(|e| StartError::Spawn(e.to_string()))?;
        #[cfg(windows)]
        let job = match crate::child_job::KillOnClose::with_memory_limit(None)
            .and_then(|job| job.assign(&child).map(|()| job))
        {
            Ok(job) => job,
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(StartError::Spawn(format!("{e:#}")));
            }
        };
        let (lines, log) = std::sync::mpsc::channel();
        let outputs: [Option<Box<dyn Read + Send>>; 2] = [
            child.stdout.take().map(|o| Box::new(o) as _),
            child.stderr.take().map(|o| Box::new(o) as _),
        ];
        let mut server = Self {
            child: Mutex::new(child),
            #[cfg(windows)]
            job: Mutex::new(Some(job)),
            port: 0,
            key,
            processor: launch.processor,
        };
        for output in outputs.into_iter().flatten() {
            let lines = lines.clone();
            std::thread::Builder::new()
                .name("shodh-model-log".to_string())
                .spawn(move || forward_lines(output, &lines))
                .map_err(|e| StartError::Spawn(e.to_string()))?;
        }
        drop(lines);
        let (port, on_graphics) = server.wait_until_listening(&log, timeout)?;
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
        timeout: Duration,
    ) -> Result<(u16, bool), StartError> {
        let deadline = Instant::now() + timeout;
        let mut log = StartLog::default();
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match lines.recv_timeout(left) {
                Ok(line) => {
                    if let Some(port) = log.read(line) {
                        return Ok((port, log.on_graphics));
                    }
                }
                // Both outputs closed: the server ended.
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(log.failure(self.end(STOP_TIMEOUT)))
                }
                Err(RecvTimeoutError::Timeout) => return Err(StartError::TimedOut),
            }
        }
    }

    /// `http://127.0.0.1:<port>`, without a path.
    pub fn address(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    pub fn is_running(&self) -> bool {
        matches!(
            self.child
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .try_wait(),
            Ok(None)
        )
    }

    /// End the server and wait until it is gone.
    pub fn stop(&self) {
        self.end(Duration::ZERO);
    }

    /// Waits up to `grace` for the server to end by itself, then ends it.
    fn end(&self, grace: Duration) -> Option<ExitStatus> {
        let mut child = self.child.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(status) = wait(&mut child, grace) {
            return Some(status);
        }
        #[cfg(windows)]
        {
            // Closing the job ends every process in it.
            drop(self.job.lock().unwrap_or_else(|e| e.into_inner()).take());
        }
        #[cfg(unix)]
        {
            // The guard ends the server, then itself.
            drop(child.stdin.take());
            if wait(&mut child, STOP_TIMEOUT).is_none() {
                // SAFETY: signals the process group the guard was started in
                // ([`command`]); it has not been waited for, so its id is its own.
                unsafe { libc::killpg(child.id() as libc::pid_t, libc::SIGKILL) };
            }
        }
        if let Some(status) = wait(&mut child, STOP_TIMEOUT) {
            return Some(status);
        }
        let _ = child.kill();
        child.wait().ok()
    }

    #[cfg(test)]
    pub(crate) fn child_id(&self) -> u32 {
        self.child.lock().unwrap_or_else(|e| e.into_inner()).id()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Waits up to `limit` for `child` to end.
fn wait(child: &mut Child, limit: Duration) -> Option<ExitStatus> {
    let deadline = Instant::now() + limit;
    loop {
        if let Ok(Some(status)) = child.try_wait() {
            return Some(status);
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Sends each line of the server's log to the starting thread. Once the server
/// listens nobody takes them any more: they are still read, so the server never
/// waits on a full pipe, and dropped.
fn forward_lines(output: impl Read, lines: &std::sync::mpsc::Sender<String>) {
    let mut reader = BufReader::new(output);
    let mut line = Vec::new();
    loop {
        line.clear();
        match reader.read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => return,
            Ok(_) => {
                let text = String::from_utf8_lossy(&line).trim_end().to_string();
                let _ = lines.send(text);
            }
        }
    }
}

/// The command that starts the server: itself in Windows, its guard elsewhere.
fn command(launch: &Launch<'_>, key: &Secret) -> Result<Command, String> {
    let server = &launch.engine.server;
    let dir = server.parent().ok_or("the engine has no folder")?;
    let args = launch.args();
    let mut command;
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command = Command::new(server);
        command.args(&args).creation_flags(CREATE_NO_WINDOW);
        command.stdin(Stdio::null()).env_clear();
    }
    #[cfg(not(windows))]
    {
        use std::os::unix::process::CommandExt;
        let line: Vec<&str> = std::iter::once(server.as_os_str())
            .chain(args.iter().map(OsString::as_os_str))
            .map(|part| part.to_str().ok_or("a path that is not Unicode"))
            .collect::<Result<_, _>>()?;
        let line = serde_json::to_string(&line).map_err(|e| e.to_string())?;
        command = Command::new(&launch.guard.program);
        command
            .args(&launch.guard.args)
            .stdin(Stdio::piped())
            .process_group(0)
            .env_clear()
            .env(GUARD_COMMAND_VAR, line)
            .envs(launch.guard.env.iter().map(|(k, v)| (k, v)));
    }
    command
        .envs(launch.env(key))
        // llama.cpp also looks for its libraries in the working folder.
        .current_dir(dir)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    Ok(command)
}

/// Shodh as the server's guard: starts the program named in
/// [`GUARD_COMMAND_VAR`] and ends it when standard input closes, which happens when
/// Shodh ends in any way. Never returns.
#[cfg(unix)]
pub fn guard_main() -> ! {
    let line = std::env::var(GUARD_COMMAND_VAR)
        .ok()
        .and_then(|line| serde_json::from_str::<Vec<String>>(&line).ok())
        .unwrap_or_default();
    let Some((program, args)) = line.split_first() else {
        eprintln!("error: nothing to guard");
        std::process::exit(2);
    };
    let mut command = Command::new(program);
    command
        .args(args)
        .env_remove(GUARD_COMMAND_VAR)
        .stdin(Stdio::null());
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: one async-signal-safe call between fork and exec. The server
        // also ends if the guard itself is killed.
        unsafe {
            command.pre_exec(|| {
                libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL);
                Ok(())
            });
        }
    }
    let child = match command.spawn() {
        Ok(child) => std::sync::Arc::new(Mutex::new(child)),
        Err(e) => {
            eprintln!("error: {e}");
            std::process::exit(2);
        }
    };
    let guarded = child.clone();
    // On the main thread, which lives as long as the guard: PR_SET_PDEATHSIG
    // follows the thread that started the child.
    std::thread::spawn(move || {
        let _ = std::io::copy(&mut std::io::stdin().lock(), &mut std::io::sink());
        let mut child = guarded.lock().unwrap_or_else(|e| e.into_inner());
        let _ = child.kill();
        let _ = child.wait();
        std::process::exit(0);
    });
    loop {
        let status = child.lock().unwrap_or_else(|e| e.into_inner()).try_wait();
        match status {
            Ok(Some(status)) => std::process::exit(status.code().unwrap_or(1)),
            Ok(None) => std::thread::sleep(Duration::from_millis(200)),
            Err(_) => std::process::exit(1),
        }
    }
}

/// Whether `arg` asks this program to be the guard.
pub fn is_guard_arg(arg: Option<&OsStr>) -> bool {
    arg == Some(OsStr::new(GUARD_ARG))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn launch<'a>(engine: &'a Engine, guard: &'a GuardCommand) -> Launch<'a> {
        Launch {
            engine,
            model: Path::new("/models/a b.gguf"),
            alias: "qwen3.5-4b",
            sampling: None,
            memory_bytes: 8 << 30,
            processor: Processor::Graphics,
            devices: None,
            idle_unload: IDLE_UNLOAD,
            guard,
        }
    }

    fn parts() -> (Engine, GuardCommand) {
        (
            Engine {
                server: PathBuf::from("/engine/llama-server"),
                graphics_library: Some(PathBuf::from("/engine/graphics/libggml-vulkan.so")),
            },
            GuardCommand {
                program: PathBuf::from("/shodh"),
                args: vec![GUARD_ARG.into()],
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

        let key = new_key();
        assert_eq!(key.expose().len(), 64);
        assert_ne!(key, new_key());
        let command = command(&launch, &key).unwrap();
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
            .filter(|(name, _)| name == GUARD_COMMAND_VAR)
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
    fn the_server_does_not_inherit_settings_or_secrets() {
        let env = inherited_env(|name| Some(format!("{name}-value").into()));
        let names: Vec<String> = env
            .iter()
            .map(|(name, _)| name.to_string_lossy().into_owned())
            .collect();
        assert!(names.contains(&"PATH".to_string()));
        assert!(!names
            .iter()
            .any(|n| n.contains("LLAMA") || n.contains("KEY") || n.contains("PROXY")));
        if cfg!(windows) {
            let path = &env.iter().find(|(name, _)| name == "PATH").unwrap().1;
            let own = std::env::current_exe().unwrap();
            assert_eq!(
                std::env::split_paths(path).next().as_deref(),
                own.parent(),
                "Shodh's folder, with the C++ runtime, comes first"
            );
        }
    }

    #[test]
    fn the_prompt_cache_follows_the_computers_memory() {
        let (engine, guard) = parts();
        let mut launch = launch(&engine, &guard);
        for (gib, mib) in [(4u64, 512), (8, 512), (16, 1024), (32, 2048), (128, 4096)] {
            launch.memory_bytes = gib << 30;
            assert_eq!(launch.prompt_cache_mib(), mib, "{gib} GiB");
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
