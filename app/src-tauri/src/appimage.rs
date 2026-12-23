//! Linux: an AppImage starts Shodh with `LD_LIBRARY_PATH`, `PATH` and the
//! like pointing into its own mounted files. Every program Shodh starts (the
//! browser, git, an MCP server's Python) would inherit them and load the
//! AppImage's libraries instead of the system's, so they are put back as the
//! user had them before anything is started. Shodh's own libraries are found
//! by the paths written into them; the settings only its window toolkit reads
//! (GTK's modules, icons and schemas) stay.

use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::Path;

/// The variables an AppImage sets that change how other programs run.
const CHANGED: [&str; 6] = [
    "LD_LIBRARY_PATH",
    "PATH",
    "PERLLIB",
    "PYTHONHOME",
    "PYTHONPATH",
    "QT_PLUGIN_PATH",
];

/// `value` without its entries inside `mount`; `None` when none is left.
fn outside(value: &OsStr, mount: &Path) -> Option<OsString> {
    let kept: Vec<&[u8]> = value
        .as_bytes()
        .split(|&byte| byte == b':')
        .filter(|entry| {
            !entry.is_empty() && !Path::new(OsStr::from_bytes(entry)).starts_with(mount)
        })
        .collect();
    (!kept.is_empty()).then(|| OsString::from_vec(kept.join(&b':')))
}

/// Undo what the AppImage Shodh runs from changed. Nothing outside one. Call
/// it first thing in `main`, before any thread exists.
pub fn restore_environment() {
    if std::env::var_os("APPIMAGE").is_none() {
        return;
    }
    let Some(mount) = std::env::var_os("APPDIR").filter(|dir| Path::new(dir).is_absolute()) else {
        return;
    };
    for name in CHANGED {
        let Some(value) = std::env::var_os(name) else {
            continue;
        };
        match outside(&value, Path::new(&mount)) {
            Some(kept) if kept == value => {}
            Some(kept) => std::env::set_var(name, kept),
            None => std::env::remove_var(name),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_appimages_own_entries_go() {
        let mount = Path::new("/tmp/.mount_ShodhAbc");
        let kept = |value: &str| outside(OsStr::new(value), mount);
        assert_eq!(
            kept("/tmp/.mount_ShodhAbc/usr/bin/:/tmp/.mount_ShodhAbc/bin:/usr/local/bin:/usr/bin"),
            Some("/usr/local/bin:/usr/bin".into())
        );
        assert_eq!(kept("/tmp/.mount_ShodhAbc/usr/"), None);
        // The empty entry its launcher leaves when the variable was not set.
        assert_eq!(kept("/tmp/.mount_ShodhAbc/usr/lib/:"), None);
        assert_eq!(
            kept("/tmp/.mount_ShodhAbcd/lib:/opt/lib"),
            Some("/tmp/.mount_ShodhAbcd/lib:/opt/lib".into())
        );
    }
}
