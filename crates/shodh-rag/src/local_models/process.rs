//! A server program Shodh runs as a child process, whatever it serves: how it is
//! started without Shodh's settings and secrets, given a key of its own, watched,
//! and ended with Shodh. [`super::server`] runs `llama-server` with it.
//!
//! It never outlives Shodh. On Windows it is in a job that ends with Shodh's
//! process. Elsewhere Shodh starts itself as a guard ([`guard_main`]), which starts
//! the program and ends it when the pipe from Shodh closes, however Shodh ended.

use std::ffi::{OsStr, OsString};
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::Receiver;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::harness::model::Secret;

/// How long a program asked to end gets before it is killed.
pub const STOP_TIMEOUT: Duration = Duration::from_secs(3);

/// The variable naming the program (and its arguments) the guard starts, as a
/// JSON list ([`guard_main`]).
pub const GUARD_COMMAND_VAR: &str = "SHODH_MODEL_GUARD_COMMAND";
/// The argument that starts Shodh as the guard (see the app's `main`).
pub const GUARD_ARG: &str = "--model-server-guard";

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

/// A program to start. Not `Debug`: its environment holds its key.
pub struct Program<'a> {
    pub path: &'a Path,
    /// Nothing secret: a command line is visible to every program of this user.
    pub args: Vec<OsString>,
    /// Its whole environment ([`system_env`] and its own settings).
    pub env: Vec<(OsString, OsString)>,
    pub guard: &'a GuardCommand,
}

/// A running program. Dropping it ends it.
pub struct ManagedProcess {
    child: Mutex<Child>,
    #[cfg(windows)]
    job: Mutex<Option<crate::child_job::KillOnClose>>,
}

impl ManagedProcess {
    /// Start `program`. Its output arrives line by line; the channel closes when the
    /// program has ended.
    pub fn start(program: &Program<'_>) -> Result<(Self, Receiver<String>), String> {
        let mut child = command(program)?.spawn().map_err(|e| e.to_string())?;
        #[cfg(windows)]
        let job = match crate::child_job::KillOnClose::with_memory_limit(None)
            .and_then(|job| job.assign(&child).map(|()| job))
        {
            Ok(job) => job,
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("{e:#}"));
            }
        };
        let outputs: [Option<Box<dyn Read + Send>>; 2] = [
            child.stdout.take().map(|o| Box::new(o) as _),
            child.stderr.take().map(|o| Box::new(o) as _),
        ];
        let process = Self {
            child: Mutex::new(child),
            #[cfg(windows)]
            job: Mutex::new(Some(job)),
        };
        let (lines, log) = std::sync::mpsc::channel();
        for output in outputs.into_iter().flatten() {
            let lines = lines.clone();
            std::thread::Builder::new()
                .name("shodh-model-log".to_string())
                .spawn(move || forward_lines(output, &lines))
                .map_err(|e| e.to_string())?;
        }
        Ok((process, log))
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

    /// How it ended; `None` while it runs.
    pub fn ended(&self) -> Option<ExitStatus> {
        self.child
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .try_wait()
            .ok()
            .flatten()
    }

    /// Waits up to `grace` for it to end by itself, then ends it.
    pub fn end(&self, grace: Duration) -> Option<ExitStatus> {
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
            // The guard ends the program, then itself.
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
    pub(crate) fn id(&self) -> u32 {
        self.child.lock().unwrap_or_else(|e| e.into_inner()).id()
    }
}

impl Drop for ManagedProcess {
    fn drop(&mut self) {
        self.end(Duration::ZERO);
    }
}

/// A key for one launch: 256 random bits.
pub fn new_key() -> Secret {
    use rand::RngCore;
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    Secret::new(hex::encode(bytes))
}

/// The environment a program starts with: none of Shodh's settings or secrets.
pub fn system_env() -> Vec<(OsString, OsString)> {
    inherited_env(|name| std::env::var_os(name))
}

/// The variables of this process a program gets: what a program needs to find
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

/// Sends each line of the program's output to whoever started it. Once nobody takes
/// them any more they are still read, so the program never waits on a full pipe,
/// and dropped.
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

/// The command that starts the program: itself in Windows, its guard elsewhere.
pub(super) fn command(program: &Program<'_>) -> Result<Command, String> {
    let dir = program.path.parent().ok_or("the program has no folder")?;
    let mut command;
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command = Command::new(program.path);
        command.args(&program.args).creation_flags(CREATE_NO_WINDOW);
        command.stdin(Stdio::null()).env_clear();
    }
    #[cfg(not(windows))]
    {
        use std::os::unix::process::CommandExt;
        let line: Vec<&str> = std::iter::once(program.path.as_os_str())
            .chain(program.args.iter().map(OsString::as_os_str))
            .map(|part| part.to_str().ok_or("a path that is not Unicode"))
            .collect::<Result<_, _>>()?;
        let line = serde_json::to_string(&line).map_err(|e| e.to_string())?;
        command = Command::new(&program.guard.program);
        command
            .args(&program.guard.args)
            .stdin(Stdio::piped())
            .process_group(0)
            .env_clear()
            .env(GUARD_COMMAND_VAR, line)
            .envs(program.guard.env.iter().map(|(k, v)| (k, v)));
    }
    command
        .envs(program.env.iter().map(|(k, v)| (k, v)))
        // Its libraries are beside it (llama.cpp looks for them in the working folder).
        .current_dir(dir)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    Ok(command)
}

/// Shodh as a program's guard: starts the program named in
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
        // SAFETY: one async-signal-safe call between fork and exec. The program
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
    fn every_launch_has_a_key_of_its_own() {
        let key = new_key();
        assert_eq!(key.expose().len(), 64);
        assert_ne!(key, new_key());
    }
}
