//! What the macOS and Linux command runners share: the private scratch
//! folder, the account's home folder and the limits a process inherits.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use super::policy::resolved;

/// CPU time a process may use beyond its share of the wall-clock limit.
const CPU_MARGIN_SECS: u64 = 5;

/// The `RLIMIT_CPU` of a command with a wall-clock limit of `time_secs` on a
/// machine with `cores` cores: CPU time adds up over threads, so a process
/// may use every core for the whole time limit (a parallel `cargo test` or
/// BLAS) without reaching it.
pub fn cpu_limit_secs(time_secs: u64, cores: u64) -> u64 {
    time_secs
        .saturating_mul(cores.max(1))
        .saturating_add(CPU_MARGIN_SECS)
}

/// Make `dir` readable, writable and enterable by its owner only (0700).
pub fn make_private(dir: &Path) -> Result<(), String> {
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
        .map_err(|e| format!("{} could not be made private: {e}", dir.display()))
}

/// Keep an existing scratch folder private: its mode is set again (cheap),
/// whatever changed it since.
pub fn keep_private(dir: &Path) -> Result<(), String> {
    make_private(dir)
}

/// The `RLIMIT_NPROC` soft limit that lets a command add at most `max`
/// processes to the `running` the user has, never above the `hard` limit.
pub fn process_limit(running: u64, max: u64, hard: u64) -> u64 {
    running.saturating_add(max).min(hard)
}

/// The limit that ended a process killed by `signal`, in words.
pub fn signal_exit(signal: i32) -> Option<&'static str> {
    (signal == libc::SIGXCPU).then_some("the CPU time limit")
}

/// The home folder of the account Shodh runs as, from the account database
/// (`getpwuid_r`), not from `HOME`.
pub fn account_home() -> Option<PathBuf> {
    use std::ffi::{CStr, OsStr};
    use std::os::unix::ffi::OsStrExt;

    // SAFETY: getuid cannot fail.
    let uid = unsafe { libc::getuid() };
    let mut buffer: Vec<libc::c_char> = vec![0; 16 * 1024];
    // SAFETY: all zero is a valid passwd.
    let mut entry: libc::passwd = unsafe { std::mem::zeroed() };
    let mut found: *mut libc::passwd = std::ptr::null_mut();
    // SAFETY: `entry` and `buffer` outlive the call; `found` is set to
    // `&mut entry` or null.
    let read = unsafe {
        libc::getpwuid_r(
            uid,
            &mut entry,
            buffer.as_mut_ptr(),
            buffer.len(),
            &mut found,
        )
    };
    if read != 0 || found.is_null() || entry.pw_dir.is_null() {
        return None;
    }
    // SAFETY: on success `pw_dir` points at a NUL-terminated string in
    // `buffer`.
    let dir = unsafe { CStr::from_ptr(entry.pw_dir) };
    let dir = PathBuf::from(OsStr::from_bytes(dir.to_bytes()));
    (dir.is_absolute() && dir.as_os_str().len() > 1).then_some(dir)
}

/// The home the sandbox keeps commands out of: the account's own
/// (`account`), and only when `HOME` (`env_home`) names the same folder; a
/// different `HOME` could leave the real one open, so the command is
/// refused.
pub fn sandbox_home(
    account: Option<PathBuf>,
    env_home: Option<PathBuf>,
) -> Result<PathBuf, String> {
    let Some(account) = account else {
        return Err(
            "Shodh could not find your account's home folder, so it cannot keep the \
                    command out of it; the command was not run."
                .to_string(),
        );
    };
    if let Some(env_home) = env_home {
        if resolved(&env_home) != resolved(&account) {
            return Err(format!(
                "HOME is set to {}, not your account's home folder {}, so Shodh cannot be sure \
                 which folder to keep the command out of; the command was not run.",
                env_home.display(),
                account.display()
            ));
        }
    }
    Ok(account)
}
