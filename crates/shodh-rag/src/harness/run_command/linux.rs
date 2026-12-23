//! Linux: `/bin/bash` in a sandbox the kernel enforces (Landlock for files,
//! seccomp for the network), in a new session and process group, with a
//! CPU-time limit and a memory watchdog.
//!
//! - The rules are built for each command from its [`SandboxPolicy`]
//!   ([`super::landlock`], [`super::seccomp`]): no network, changes only in
//!   the code folder and the scratch folder, nothing of the rest of the home
//!   or Shodh's data read. The command's process puts itself under them after
//!   `fork` and before bash starts; when that fails, or the kernel cannot
//!   enforce them, the command is refused: it never runs outside the sandbox.
//!   Every process it starts inherits them, and none can lift them.
//! - `PR_SET_NO_NEW_PRIVS` comes with them: `sudo`, `at`, `crontab` and other
//!   programs that change the user get no rights they did not have.
//! - Every descriptor Shodh had open is closed when bash starts.
//! - `setsid` makes the command the leader of its own session and process
//!   group; everything it starts stays in that group unless it leaves it.
//! - `RLIMIT_CPU` ([`cpu_limit_secs`]), inherited by every process it starts,
//!   bounds a process that escaped the end-of-command sweep.
//! - Every process of the run carries the run's marker in its environment
//!   ([`super::RUN_ID_ENV`]), so one that left the group and the tree is
//!   still found, whoever its parent is now.
//! - The watchdog, on its own thread, counts the run's processes and sums
//!   their memory every [`WATCH_INTERVAL`]: over a limit, the run is stopped.
//!   It counts what a process has mapped: memory written to a `memfd` and not
//!   mapped belongs to no process and is not counted.
//! - `RLIMIT_NPROC` is only a backstop against a fork bomb outrunning the
//!   watchdog ([`TASK_BACKSTOP`]).
//! - The command runs at a lower CPU priority (nice 10): without a control
//!   group of its own there is no hard CPU cap, so the prompt promises none.
//! - When the command ends, the run's processes are stopped (`SIGSTOP`, so
//!   none can fork meanwhile), then killed, pass after pass until a pass
//!   finds none.
//!
//! A process that left the group and also dropped the marker (re-executed
//! with an empty environment) is not found, and the prompt says so
//! ([`super::STOPPED_AT_END`]); the sandbox and the CPU-time limit it inherited
//! bound what it can do.

use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use libc::{pid_t, sock_filter, uid_t};
use tokio::process::Child;

use super::landlock::{self, Ruleset};
use super::policy::{PolicyInputs, SandboxPolicy};
use super::unix::{account_home, cpu_limit_secs, process_limit, sandbox_home};
pub use super::unix::{keep_private, make_private, signal_exit};
use super::{seccomp, CommandSpec, Killer, RUN_ID_ENV};

/// The shell commands run in.
const BASH: &str = "/bin/bash";

/// Why commands do not run on a kernel that cannot keep them in the sandbox.
const NO_SANDBOX: &str = "Commands run in a sandbox that needs Linux 6.2 or newer with Landlock \
     on, which this system does not have, so the command was not run.";

/// How often the watchdog adds up the run's memory.
const WATCH_INTERVAL: Duration = Duration::from_millis(100);

/// Most passes of the final sweep; each one stops and kills every process of
/// the run it finds.
const MAX_SWEEPS: usize = 50;

/// Tasks the user may add while a command runs before forks fail
/// ([`process_limit`]). Linux counts every thread against this limit, so it
/// leaves each process the command may have room for 64 of them.
pub const TASK_BACKSTOP: u64 = 64 * super::MAX_PROCESSES as u64;

/// `/bin/bash`, or why commands cannot run.
pub fn locate_shell() -> Result<PathBuf, String> {
    let bash = PathBuf::from(BASH);
    if !bash.is_file() {
        return Err(format!(
            "Commands run in {BASH}, which was not found on this system."
        ));
    }
    Boundary::system().enforced().map(|_| bash)
}

/// The sandbox this system can put commands in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Boundary {
    /// The Landlock version the kernel enforces, if any.
    pub(super) landlock: Option<i32>,
}

impl Boundary {
    /// What the running kernel enforces.
    pub fn system() -> Self {
        Boundary {
            landlock: landlock::abi(),
        }
    }

    /// The Landlock version, when it keeps files whole.
    fn enforced(&self) -> Result<i32, String> {
        self.landlock
            .filter(|abi| *abi >= landlock::OLDEST_ABI)
            .ok_or_else(|| NO_SANDBOX.to_string())
    }
}

/// What a command needs before its process starts: the rules it puts itself
/// under.
#[derive(Debug)]
pub struct Prepared {
    files: Ruleset,
    calls: Vec<sock_filter>,
}

impl Prepared {
    /// The rules of `policy` under `boundary`, or why the command is refused.
    pub(super) fn new(policy: &SandboxPolicy, boundary: &Boundary) -> Result<Self, String> {
        let abi = boundary.enforced()?;
        let files = landlock::build(policy, abi)
            .map_err(|reason| format!("Shodh's sandbox cannot run this command: {reason}."))?;
        Ok(Prepared {
            files,
            calls: seccomp::filter(policy.network),
        })
    }

    /// Put the calling process under the rules, for good. Every descriptor
    /// but the standard three closes when it starts a program.
    ///
    /// # Safety
    /// Meant for the child between `fork` and `exec`: it makes only system
    /// calls and allocates nothing.
    pub(super) unsafe fn enter(&self) -> io::Result<()> {
        const ON: libc::c_ulong = 1;
        const OFF: libc::c_ulong = 0;
        if libc::prctl(libc::PR_SET_NO_NEW_PRIVS, ON, OFF, OFF, OFF) == -1 {
            return Err(io::Error::last_os_error());
        }
        if libc::syscall(
            libc::SYS_close_range,
            3 as libc::c_uint,
            libc::c_uint::MAX,
            libc::CLOSE_RANGE_CLOEXEC,
        ) == -1
        {
            return Err(io::Error::last_os_error());
        }
        if libc::syscall(
            libc::SYS_landlock_restrict_self,
            self.files.fd(),
            0 as libc::c_uint,
        ) == -1
        {
            return Err(io::Error::last_os_error());
        }
        let program = libc::sock_fprog {
            len: self.calls.len() as libc::c_ushort,
            // The kernel only reads it.
            filter: self.calls.as_ptr().cast_mut(),
        };
        if libc::syscall(
            libc::SYS_seccomp,
            libc::SECCOMP_SET_MODE_FILTER,
            0 as libc::c_uint,
            &program as *const libc::sock_fprog,
        ) == -1
        {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

/// The rules `spec`'s command runs under, or why it is refused. It reads the
/// file system: call it off the async workers.
pub fn prepare(
    shell: &Path,
    spec: &CommandSpec,
    env: &[(String, String)],
    boundary: &Boundary,
) -> Result<Arc<Prepared>, String> {
    // Without the real home, the sandbox could not keep commands out of it.
    let home = sandbox_home(account_home(), std::env::var_os("HOME").map(PathBuf::from))?;
    let tools: Vec<PathBuf> = shell.parent().map(Path::to_path_buf).into_iter().collect();
    let policy = SandboxPolicy::for_command(PolicyInputs {
        folder: &spec.folder,
        scratch: &spec.scratch,
        data_dir: &spec.data_dir,
        home: Some(&home),
        env,
        tools: &tools,
    })
    .map_err(|reason| format!("Shodh's sandbox cannot run this command: {reason}."))?
    .with_network(spec.network);
    Prepared::new(&policy, boundary).map(Arc::new)
}

/// Start `spec`'s command in `shell`, under the rules [`prepare`] built, in
/// its own session and process group with its CPU-time limit.
pub fn spawn_contained(
    shell: &Path,
    spec: &CommandSpec,
    env: &[(String, String)],
    command_id: &str,
    _boundary: &Boundary,
    prepared: &Arc<Prepared>,
) -> Result<(Child, Contained), String> {
    let cores = std::thread::available_parallelism()
        .map(|n| u64::try_from(n.get()).unwrap_or(u64::MAX))
        .unwrap_or(1);
    let soft: libc::rlim_t = cpu_limit_secs(spec.limits.time.as_secs(), cores);
    let hard = soft.saturating_add(1);
    // SAFETY: getuid cannot fail.
    let uid = unsafe { libc::getuid() };
    let mut nproc = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: reads the limit into `nproc`.
    if unsafe { libc::getrlimit(libc::RLIMIT_NPROC, &mut nproc) } == -1 {
        return Err(format!(
            "Shodh could not read the process limit ({}), so the command was not run.",
            io::Error::last_os_error()
        ));
    }
    let running: u64 = processes()
        .values()
        .filter(|proc| proc.uid == uid)
        .map(|proc| proc.threads)
        .sum();
    let tasks_soft = process_limit(running, TASK_BACKSTOP, nproc.rlim_max);
    let tasks_hard = nproc.rlim_max;
    let mut command = tokio::process::Command::new(shell);
    command
        .arg("-c")
        .arg(&spec.command)
        .current_dir(&spec.folder)
        .env_clear()
        .envs(
            env.iter()
                .map(|(name, value)| (name.as_str(), value.as_str())),
        )
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let rules = Arc::clone(prepared);
    // SAFETY: the closure runs in the child between fork and exec and makes
    // only system calls (setsid, setrlimit, setpriority, and those of
    // `Prepared::enter`).
    unsafe {
        command.pre_exec(move || {
            if libc::setsid() == -1 {
                return Err(io::Error::last_os_error());
            }
            let cpu = libc::rlimit {
                rlim_cur: soft,
                rlim_max: hard,
            };
            if libc::setrlimit(libc::RLIMIT_CPU, &cpu) == -1 {
                return Err(io::Error::last_os_error());
            }
            let tasks = libc::rlimit {
                rlim_cur: tasks_soft,
                rlim_max: tasks_hard,
            };
            if libc::setrlimit(libc::RLIMIT_NPROC, &tasks) == -1 {
                return Err(io::Error::last_os_error());
            }
            if libc::setpriority(libc::PRIO_PROCESS, 0, 10) == -1 {
                return Err(io::Error::last_os_error());
            }
            rules.enter()
        });
    }
    let child = command.spawn().map_err(|e| {
        format!(
            "Shodh could not start {} in its sandbox: {e}",
            shell.display()
        )
    })?;
    let Some(pid) = child.id().and_then(|pid| pid_t::try_from(pid).ok()) else {
        return Err("the command's process was not found".to_string());
    };
    let target = Arc::new(Target {
        group: pid,
        marker: format!("{RUN_ID_ENV}={command_id}").into_bytes(),
        uid,
    });
    let watch = Arc::new(Watch::default());
    let watched = (Arc::clone(&target), Arc::clone(&watch));
    let limits = spec.limits;
    let started = std::thread::Builder::new()
        .name("shodh-command-watchdog".to_string())
        .spawn(move || watchdog(&watched.0, &watched.1, &limits));
    if let Err(e) = started {
        sweep(&target);
        return Err(format!(
            "Shodh could not watch the command's memory ({e}), so it was stopped."
        ));
    }
    Ok((
        child,
        Contained {
            target,
            watch,
            swept: false,
            escaped: false,
        },
    ))
}

/// What the watchdog thread and the run share.
#[derive(Debug, Default)]
struct Watch {
    /// The run ended: the watchdog stops.
    done: AtomicBool,
    /// The limit the run went over, in words.
    over: Mutex<Option<String>>,
}

/// Every [`WATCH_INTERVAL`] until the run ends: the run's processes (its
/// group and their descendants), counted and their memory summed; over a
/// limit, they are frozen until the run kills them, the limit is reported and
/// the watch ends.
fn watchdog(target: &Target, watch: &Watch, limits: &super::CommandLimits) {
    while !watch.done.load(Ordering::SeqCst) {
        let all = processes();
        let (found, _) = run_processes(target, &all, false);
        let over = if found.len() > limits.max_processes as usize {
            Some(format!(
                "the process limit ({} at once)",
                limits.max_processes
            ))
        } else {
            // Forked processes share pages this sum counts in each of them:
            // over the limit, they are added up again, shared pages split.
            let counted: u64 = found
                .iter()
                .filter_map(|pid| all.get(pid))
                .map(|proc| proc.memory)
                .sum();
            (counted > limits.memory_bytes
                && found
                    .iter()
                    .map(|pid| {
                        shared_out(*pid)
                            .or_else(|| all.get(pid).map(|proc| proc.memory))
                            .unwrap_or(0)
                    })
                    .sum::<u64>()
                    > limits.memory_bytes)
                .then(|| {
                    format!(
                        "the memory limit ({} MB for all its processes)",
                        limits.memory_mb()
                    )
                })
        };
        if over.is_some() {
            for &pid in &found {
                // SAFETY: a signal to a process of the run.
                unsafe { libc::kill(pid, libc::SIGSTOP) };
            }
            *watch.over.lock().unwrap_or_else(|e| e.into_inner()) = over;
            return;
        }
        std::thread::sleep(WATCH_INTERVAL);
    }
}

/// How the processes of one run are found.
#[derive(Debug)]
struct Target {
    /// The run's process group (the command's own pid).
    group: pid_t,
    /// `SHODH_RUN_COMMAND_ID=<id>`, as it appears in their environment.
    marker: Vec<u8>,
    uid: uid_t,
}

/// What `/proc/<pid>/status` tells about a process.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Proc {
    ppid: pid_t,
    pgid: pid_t,
    /// The user it belongs to (the real one).
    uid: uid_t,
    threads: u64,
    /// It has ended and only waits to be reaped.
    zombie: bool,
    /// Memory of its own in bytes, swapped out or not: file pages are left
    /// out, pages shared with a forked process counted in each.
    memory: u64,
}

impl Proc {
    /// A `status` file, or `None` when it is not one.
    fn parse(status: &str) -> Option<Self> {
        let mut proc = Proc::default();
        let mut known = false;
        for line in status.lines() {
            let Some((name, value)) = line.split_once(':') else {
                continue;
            };
            let first = value.split_whitespace().next().unwrap_or("");
            let kilobytes = || first.parse::<u64>().unwrap_or(0).saturating_mul(1024);
            match name {
                "State" => proc.zombie = matches!(first, "Z" | "X"),
                "PPid" => proc.ppid = first.parse().ok()?,
                "NSpgid" => proc.pgid = first.parse().ok()?,
                "Uid" => {
                    proc.uid = first.parse().ok()?;
                    known = true;
                }
                "Threads" => proc.threads = first.parse().unwrap_or(1),
                "RssAnon" | "RssShmem" | "VmSwap" => {
                    proc.memory = proc.memory.saturating_add(kilobytes());
                }
                _ => {}
            }
        }
        known.then_some(proc)
    }
}

/// Every process of the system now, by pid.
fn processes() -> HashMap<pid_t, Proc> {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return HashMap::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let pid: pid_t = entry.file_name().to_str()?.parse().ok()?;
            // Gone since it was listed: nothing to read.
            let status = std::fs::read(entry.path().join("status")).ok()?;
            Some((pid, Proc::parse(&String::from_utf8_lossy(&status))?))
        })
        .collect()
}

/// `pid`'s memory in bytes with each shared page split among the processes
/// that share it, file pages left out, or `None` when it cannot be read.
fn shared_out(pid: pid_t) -> Option<u64> {
    let rollup = std::fs::read_to_string(format!("/proc/{pid}/smaps_rollup")).ok()?;
    Some(
        rollup
            .lines()
            .filter_map(|line| line.split_once(':'))
            .filter(|(name, _)| matches!(*name, "Pss_Anon" | "Pss_Shmem" | "SwapPss"))
            .filter_map(|(_, value)| value.split_whitespace().next()?.parse::<u64>().ok())
            .sum::<u64>()
            .saturating_mul(1024),
    )
}

/// Whether `pid`'s environment holds `marker`.
fn carries_marker(pid: pid_t, marker: &[u8]) -> bool {
    std::fs::read(format!("/proc/{pid}/environ")).is_ok_and(|environment| {
        environment
            .split(|&byte| byte == 0)
            .any(|entry| entry == marker)
    })
}

/// The live processes of the run among `all`: its process group, every
/// descendant, and (with `marked`) the user's other processes that carry its
/// marker with theirs. Never Shodh itself. Also how many were found only by
/// the marker: processes that left the run's group and tree.
fn run_processes(
    target: &Target,
    all: &HashMap<pid_t, Proc>,
    marked: bool,
) -> (HashSet<pid_t>, usize) {
    // SAFETY: getpid cannot fail.
    let me = unsafe { libc::getpid() };
    let ours = |pid: pid_t, proc: &Proc| pid != me && proc.uid == target.uid && !proc.zombie;
    let with_descendants = |found: &mut HashSet<pid_t>| loop {
        let before = found.len();
        for (&pid, proc) in all {
            if ours(pid, proc) && found.contains(&proc.ppid) {
                found.insert(pid);
            }
        }
        if found.len() == before {
            break;
        }
    };
    let mut found: HashSet<pid_t> = all
        .iter()
        .filter(|(&pid, proc)| ours(pid, proc) && proc.pgid == target.group)
        .map(|(&pid, _)| pid)
        .collect();
    with_descendants(&mut found);
    let mut left = 0;
    if marked {
        for (&pid, proc) in all {
            if ours(pid, proc) && !found.contains(&pid) && carries_marker(pid, &target.marker) {
                found.insert(pid);
                left += 1;
            }
        }
        with_descendants(&mut found);
    }
    (found, left)
}

/// Stop and kill every process of the run, pass after pass until one finds
/// none. Returns how many processes it killed, and whether some of them had
/// left the run's group and tree.
fn sweep(target: &Target) -> (usize, bool) {
    let mut killed: HashSet<pid_t> = HashSet::new();
    let mut escaped = false;
    for _ in 0..MAX_SWEEPS {
        let (found, left) = run_processes(target, &processes(), true);
        escaped |= left > 0;
        if found.is_empty() {
            break;
        }
        // SAFETY: signals to the run's own processes; an error (one is gone)
        // changes nothing.
        unsafe {
            for &pid in &found {
                libc::kill(pid, libc::SIGSTOP);
            }
            for &pid in &found {
                libc::kill(pid, libc::SIGKILL);
            }
        }
        killed.extend(found);
        // Killed processes leave the table once their parent reaps them;
        // zombies are not counted on the next pass.
        std::thread::sleep(Duration::from_millis(5));
    }
    (killed.len(), escaped)
}

/// A running command's process group.
#[derive(Debug)]
pub struct Contained {
    target: Arc<Target>,
    watch: Arc<Watch>,
    swept: bool,
    escaped: bool,
}

impl Contained {
    /// The limit the watchdog found the run over, in words.
    pub fn over_limit(&mut self) -> Option<String> {
        self.watch
            .over
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Stop every process of the run. Returns how many were still running
    /// (the command's own process, once it has ended, is not among them).
    /// It lists processes and waits between passes: call it off the async
    /// workers.
    pub fn terminate(&mut self) -> usize {
        self.watch.done.store(true, Ordering::SeqCst);
        self.swept = true;
        let (left, escaped) = sweep(&self.target);
        self.escaped |= escaped;
        left
    }

    /// Whether the final sweep found processes that had left the run's
    /// group and tree.
    pub fn escaped(&self) -> bool {
        self.escaped
    }

    /// What acted on the run besides how it ended (nothing on Linux: the
    /// watchdog's kill is the run's end).
    pub fn notes(&mut self) -> Vec<String> {
        Vec::new()
    }

    /// Kills every process of the run at once, from any thread.
    pub fn killer(&self) -> Killer {
        let target = Arc::clone(&self.target);
        Arc::new(move || {
            sweep(&target);
        })
    }
}

impl Drop for Contained {
    fn drop(&mut self) {
        self.watch.done.store(true, Ordering::SeqCst);
        if self.swept {
            return;
        }
        // Dropped on an async worker (a cancelled call): the sweep runs on
        // its own thread, or here when no thread can be started.
        let target = Arc::clone(&self.target);
        let swept = std::thread::Builder::new()
            .name("shodh-command-sweep".to_string())
            .spawn(move || {
                sweep(&target);
            });
        if swept.is_err() {
            sweep(&self.target);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_process_is_read_from_its_status_file() {
        let status = "Name:\tcc1 (x):y\nState:\tS (sleeping)\nPid:\t42\nPPid:\t7\n\
                      Uid:\t1000\t0\t0\t0\nNSpgid:\t40\t1\nVmRSS:\t  9000 kB\n\
                      RssAnon:\t    2048 kB\nRssFile:\t    4096 kB\nRssShmem:\t    1024 kB\n\
                      VmSwap:\t    1024 kB\nThreads:\t3\n";
        assert_eq!(
            Proc::parse(status),
            Some(Proc {
                ppid: 7,
                pgid: 40,
                uid: 1000,
                threads: 3,
                zombie: false,
                memory: 4096 * 1024,
            })
        );
        let ended = Proc::parse("State:\tZ (zombie)\nPPid:\t7\nUid:\t1000\t1000\t1000\t1000\n");
        assert!(ended.is_some_and(|proc| proc.zombie));
        assert_eq!(Proc::parse(""), None);
        // This process, as the system tells it.
        let all = processes();
        let me = all[&pid_t::try_from(std::process::id()).unwrap()];
        assert!(me.threads >= 1 && me.memory > 0 && !me.zombie, "{me:?}");
        assert!(shared_out(pid_t::try_from(std::process::id()).unwrap()).unwrap() > 0);
    }

    #[test]
    fn a_kernel_without_the_sandbox_is_told_so() {
        for landlock in [None, Some(1), Some(2)] {
            let refused = Boundary { landlock }.enforced().unwrap_err();
            assert!(refused.contains("Linux 6.2 or newer"), "{refused}");
        }
        assert_eq!(Boundary { landlock: Some(3) }.enforced(), Ok(3));
    }
}
