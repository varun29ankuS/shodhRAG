//! Linux: the files one command may touch, enforced by the kernel's Landlock
//! from its [`SandboxPolicy`].
//!
//! A Landlock ruleset only allows: what no rule names is closed, and nothing
//! inside an allowed folder can be closed again. So the rules are built
//! around what stays closed:
//! - reads: every folder outside the user's home, walked from `/` ([`around`]):
//!   a folder that holds something closed is never allowed itself, only what
//!   is in it. The home, Shodh's data, the policy's deny list, `/dev` and the
//!   user's runtime folders (`/run/user`: sockets, mounted shares) are left
//!   out. So are the other places the same file system shows the home, Shodh's
//!   data and the deny list at (a bind mount, a btrfs subvolume: [`aliases`]).
//!   Not found, so readable there: another disk mounted inside the home and
//!   outside it too, and a second mount of `/dev` or `/run/user`;
//! - inside the home, only the policy's readable folders, again around the
//!   deny list (a toolchain's `credentials.toml`);
//! - changes: only the code folder and the scratch folder. They are allowed
//!   whole, so a code folder with a deny-list path inside it (`~/.config`,
//!   which holds `~/.config/gh`) is refused;
//! - of `/dev`, only the files every program expects ([`DEVICES`]).
//!
//! A file made next to a closed one after the command started is closed too.
//! Listing a folder that is not allowed itself (`/`, `/home`) fails.
//!
//! The kernel also keeps a confined process from reading the environment and
//! memory of a process outside its sandbox through `/proc`, and from mounting
//! anything. Landlock does not cover a file's permissions, owner and dates
//! ([`super::SANDBOX_LINUX`] says so), nor, before [`SIGNALS_ABI`], signals to
//! the user's other programs ([`super::SANDBOX_LINUX_SIGNALS`]).

use std::ffi::{CString, OsString};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

use super::policy::{within, SandboxPolicy};

/// The oldest Landlock that keeps files whole: from 3 on (Linux 6.2) it also
/// stops truncating them.
pub const OLDEST_ABI: i32 = 3;

/// From this Landlock on (Linux 6.12), a confined process cannot signal a
/// process outside its sandbox.
pub const SIGNALS_ABI: i32 = 6;

// linux/landlock.h, which the libc crate does not carry.
const CREATE_RULESET_VERSION: libc::c_uint = 1;
const RULE_PATH_BENEATH: libc::c_int = 1;
const FS_EXECUTE: u64 = 1;
const FS_WRITE_FILE: u64 = 1 << 1;
const FS_READ_FILE: u64 = 1 << 2;
const FS_READ_DIR: u64 = 1 << 3;
const FS_TRUNCATE: u64 = 1 << 14;
/// Every file right of ABI 3: execute, read, write, list, make, remove,
/// move between folders and truncate.
const FS_ALL: u64 = (1 << 15) - 1;
/// Making device files (character and block), which no command needs.
const FS_MAKE_DEVICES: u64 = 1 << 6 | 1 << 11;
const SCOPE_ABSTRACT_UNIX_SOCKET: u64 = 1;
const SCOPE_SIGNAL: u64 = 1 << 1;

const READ: u64 = FS_EXECUTE | FS_READ_FILE | FS_READ_DIR;
const WRITE: u64 = FS_ALL & !FS_MAKE_DEVICES;
/// The rights that apply to a file; the others are a folder's.
const ON_FILES: u64 = FS_EXECUTE | FS_WRITE_FILE | FS_READ_FILE | FS_TRUNCATE;

/// The files of `/dev` a command may read and write.
const DEVICES: [&str; 5] = [
    "/dev/null",
    "/dev/zero",
    "/dev/full",
    "/dev/random",
    "/dev/urandom",
];

/// Folders outside the home that stay closed although any program of the
/// user can read them.
const CLOSED_OUTSIDE_HOME: [&str; 2] = ["/dev", "/run/user"];

/// `struct landlock_ruleset_attr`. An older kernel takes the longer struct
/// when the fields it does not know are zero.
#[repr(C)]
struct RulesetAttr {
    handled_access_fs: u64,
    handled_access_net: u64,
    scoped: u64,
}

/// `struct landlock_path_beneath_attr`.
#[repr(C, packed)]
struct PathBeneathAttr {
    allowed_access: u64,
    parent_fd: i32,
}

/// The Landlock version this kernel enforces, or `None` when it has none
/// (too old, built without it, or turned off at boot).
pub fn abi() -> Option<i32> {
    // SAFETY: with this flag the call takes no attributes and only reports
    // the version.
    let version = unsafe {
        libc::syscall(
            libc::SYS_landlock_create_ruleset,
            std::ptr::null::<RulesetAttr>(),
            0usize,
            CREATE_RULESET_VERSION,
        )
    };
    i32::try_from(version).ok().filter(|version| *version > 0)
}

/// The rules of one command, ready for the kernel to enforce on it.
#[derive(Debug)]
pub struct Ruleset(OwnedFd);

impl Ruleset {
    pub fn fd(&self) -> libc::c_int {
        self.0.as_raw_fd()
    }
}

/// One mount of `/proc/self/mountinfo`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Mount {
    /// The file system (`major:minor`).
    device: String,
    /// The folder of that file system the mount shows.
    root: PathBuf,
    /// Where it shows it.
    at: PathBuf,
}

/// A path as `/proc/self/mountinfo` writes it: blanks and backslashes are
/// three octal digits after a backslash.
fn unescaped(text: &[u8]) -> PathBuf {
    let mut out = Vec::with_capacity(text.len());
    let mut rest = text;
    while let Some((&byte, after)) = rest.split_first() {
        let octal = (byte == b'\\')
            .then(|| after.get(..3))
            .flatten()
            .and_then(|digits| std::str::from_utf8(digits).ok())
            .and_then(|digits| u8::from_str_radix(digits, 8).ok());
        if let Some(value) = octal {
            out.push(value);
            rest = &after[3..];
        } else {
            out.push(byte);
            rest = after;
        }
    }
    PathBuf::from(OsString::from_vec(out))
}

/// The mounts of a `/proc/self/mountinfo`, in its order.
fn parse_mounts(mountinfo: &[u8]) -> Vec<Mount> {
    mountinfo
        .split(|&byte| byte == b'\n')
        .filter_map(|line| {
            let mut fields = line.split(|&byte| byte == b' ').skip(2);
            let device = String::from_utf8(fields.next()?.to_vec()).ok()?;
            let root = unescaped(fields.next()?);
            let at = unescaped(fields.next()?);
            Some(Mount { device, root, at })
        })
        .collect()
}

/// The other places `mounts` show `path` at, or a part of it: the same
/// folder of the same file system, mounted elsewhere too.
fn aliases(path: &Path, mounts: &[Mount]) -> Vec<PathBuf> {
    // The mount `path` is on: the deepest one above it, the last of equals.
    let Some(home) = mounts
        .iter()
        .filter(|mount| path.starts_with(&mount.at))
        .max_by_key(|mount| mount.at.components().count())
    else {
        return Vec::new();
    };
    let Ok(below) = path.strip_prefix(&home.at) else {
        return Vec::new();
    };
    let inside = home.root.join(below);
    let mut found: Vec<PathBuf> = Vec::new();
    for mount in mounts.iter().filter(|mount| mount.device == home.device) {
        let shown = if let Ok(rest) = inside.strip_prefix(&mount.root) {
            mount.at.join(rest)
        } else if mount.root.starts_with(&inside) {
            mount.at.clone()
        } else {
            continue;
        };
        // `join("")` leaves a trailing separator: compared by components.
        if shown.as_path() != path && !found.contains(&shown) {
            found.push(shown);
        }
    }
    found
}

/// The largest folders and files in `path` that hold nothing of `closed`.
/// Links are left out: what one points to is allowed, or closed, where it
/// really is.
fn around(path: &Path, closed: &[PathBuf], found: &mut Vec<PathBuf>) {
    if closed.iter().any(|shut| within(path, shut)) {
        return;
    }
    if !closed.iter().any(|shut| within(shut, path)) {
        found.push(path.to_path_buf());
        return;
    }
    // A folder that cannot be listed stays closed.
    let Ok(entries) = std::fs::read_dir(path) else {
        return;
    };
    for entry in entries.flatten() {
        if entry.file_type().is_ok_and(|kind| !kind.is_symlink()) {
            around(&entry.path(), closed, found);
        }
    }
}

/// The folders and files `policy` lets a command read, with `mounts` as the
/// system's.
fn readable(policy: &SandboxPolicy, mounts: &[Mount]) -> Vec<PathBuf> {
    let with_aliases = |paths: Vec<PathBuf>| -> Vec<PathBuf> {
        let shown: Vec<PathBuf> = paths
            .iter()
            .flat_map(|path| aliases(path, mounts))
            .collect();
        paths.into_iter().chain(shown).collect()
    };
    let denied = with_aliases(policy.deny_read.clone());
    let mut outside: Vec<PathBuf> = CLOSED_OUTSIDE_HOME.iter().map(PathBuf::from).collect();
    outside.extend(with_aliases(policy.private.iter().cloned().collect()));
    outside.extend(denied.iter().cloned());
    let mut found = Vec::new();
    around(Path::new("/"), &outside, &mut found);
    for root in &policy.readable {
        around(root, &denied, &mut found);
    }
    found
}

/// Allow `rights` on `path` and everything in it. A path that is gone, or
/// that this account may not open, stays closed; `Ok(false)` says so.
fn allow(ruleset: &OwnedFd, path: &Path, rights: u64) -> io::Result<bool> {
    let name = CString::new(path.as_os_str().as_bytes())?;
    // SAFETY: `name` is NUL-terminated; O_PATH opens nothing for reading.
    let opened = unsafe {
        libc::open(
            name.as_ptr(),
            libc::O_PATH | libc::O_CLOEXEC | libc::O_NOFOLLOW,
        )
    };
    if opened == -1 {
        return Ok(false);
    }
    // SAFETY: `opened` was just opened and belongs to nobody else.
    let opened = unsafe { OwnedFd::from_raw_fd(opened) };
    // SAFETY: all zero is a valid stat.
    let mut status: libc::stat = unsafe { std::mem::zeroed() };
    // SAFETY: fills `status`.
    if unsafe { libc::fstat(opened.as_raw_fd(), &mut status) } == -1 {
        return Err(io::Error::last_os_error());
    }
    let folder = status.st_mode & libc::S_IFMT == libc::S_IFDIR;
    let rule = PathBeneathAttr {
        allowed_access: if folder { rights } else { rights & ON_FILES },
        parent_fd: opened.as_raw_fd(),
    };
    // SAFETY: `rule` is the structure this rule type reads, and both
    // descriptors are open.
    let added = unsafe {
        libc::syscall(
            libc::SYS_landlock_add_rule,
            ruleset.as_raw_fd(),
            RULE_PATH_BENEATH,
            &rule as *const PathBeneathAttr,
            0 as libc::c_uint,
        )
    };
    if added == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(true)
}

/// The ruleset of `policy` on a kernel whose Landlock is `abi`, or why the
/// command is refused. It reads folders: call it off the async workers.
pub fn build(policy: &SandboxPolicy, abi: i32) -> Result<Ruleset, String> {
    if let Some(inside) = policy.deny_inside_writable().first() {
        return Err(format!(
            "{} is inside the code folder and holds credentials commands never read; open a \
             folder without it",
            inside.display()
        ));
    }
    let failed = |what: &str, e: io::Error| format!("{what} ({e})");
    let mounts = std::fs::read("/proc/self/mountinfo")
        .map_err(|e| failed("the system's mounts could not be read", e))?;
    let mounts = parse_mounts(&mounts);

    let attr = RulesetAttr {
        handled_access_fs: FS_ALL,
        handled_access_net: 0,
        scoped: if abi >= SIGNALS_ABI {
            SCOPE_ABSTRACT_UNIX_SOCKET | SCOPE_SIGNAL
        } else {
            0
        },
    };
    // SAFETY: `attr` is the structure the call reads, with its size.
    let created = unsafe {
        libc::syscall(
            libc::SYS_landlock_create_ruleset,
            &attr as *const RulesetAttr,
            std::mem::size_of::<RulesetAttr>(),
            0 as libc::c_uint,
        )
    };
    let created = match libc::c_int::try_from(created) {
        Ok(fd) if fd >= 0 => fd,
        _ => {
            return Err(failed(
                "Landlock refused its rules",
                io::Error::last_os_error(),
            ))
        }
    };
    // SAFETY: the call returned a new descriptor (close-on-exec), ours alone.
    let ruleset = unsafe { OwnedFd::from_raw_fd(created) };

    // What cannot be allowed (a special file system, a folder gone since)
    // stays closed.
    let devices = DEVICES.iter().map(|device| {
        (
            PathBuf::from(device),
            FS_READ_FILE | FS_WRITE_FILE | FS_TRUNCATE,
        )
    });
    let reads = readable(policy, &mounts)
        .into_iter()
        .map(|path| (path, READ));
    for (path, rights) in reads.chain(devices) {
        if let Err(e) = allow(&ruleset, &path, rights) {
            tracing::debug!(target: "shodh::harness", path = %path.display(), error = %e, "a path stays closed to commands");
        }
    }
    for folder in &policy.writable {
        let opened = allow(&ruleset, folder, WRITE)
            .map_err(|e| failed(&format!("{} could not be opened", folder.display()), e))?;
        if !opened {
            return Err(format!("{} could not be opened", folder.display()));
        }
    }
    Ok(Ruleset(ruleset))
}

#[cfg(test)]
mod tests {
    use super::*;

    const MOUNTS: &[u8] = b"\
22 1 0:21 / / rw - btrfs /dev/sda2 rw\n\
23 22 0:21 /home /home rw,relatime shared:1 - btrfs /dev/sda2 rw\n\
24 22 0:21 / /mnt/whole\\040disk rw - btrfs /dev/sda2 rw\n\
25 22 0:30 / /proc rw - proc proc rw\n\
26 22 0:21 /home/me/shared /srv/shared rw - btrfs /dev/sda2 rw\n\
27 22 8:1 / /boot rw - ext4 /dev/sda1 rw\n";

    #[test]
    fn a_folder_is_found_wherever_else_it_is_mounted() {
        let mounts = parse_mounts(MOUNTS);
        assert_eq!(mounts.len(), 6);
        assert_eq!(mounts[2].at, PathBuf::from("/mnt/whole disk"));
        assert_eq!(
            aliases(Path::new("/home/me"), &mounts),
            vec![
                PathBuf::from("/mnt/whole disk/home/me"),
                PathBuf::from("/srv/shared"),
            ]
        );
        // Another file system shows none of it.
        assert!(aliases(Path::new("/boot/efi"), &mounts).is_empty());
        assert!(aliases(Path::new("/home/me"), &[]).is_empty());
    }

    #[test]
    fn what_is_closed_is_walked_around_and_links_are_left_out() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        for folder in ["a/keep", "a/shut", "b"] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
        }
        std::fs::write(root.join("a").join("file"), "x").unwrap();
        std::os::unix::fs::symlink(root.join("a").join("shut"), root.join("link")).unwrap();
        let mut found = Vec::new();
        around(&root, &[root.join("a").join("shut")], &mut found);
        found.sort();
        assert_eq!(
            found,
            vec![
                root.join("a").join("file"),
                root.join("a").join("keep"),
                root.join("b")
            ]
        );
        // Nothing closed inside: the folder itself.
        found.clear();
        around(&root, &[PathBuf::from("/elsewhere")], &mut found);
        assert_eq!(found, vec![root.clone()]);
        // Closed itself, or inside something closed: nothing.
        found.clear();
        around(&root.join("b"), &[root], &mut found);
        assert!(found.is_empty(), "{found:?}");
    }
}
