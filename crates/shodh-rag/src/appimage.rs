//! Linux: an AppImage starts Shodh with `LD_LIBRARY_PATH`, `PATH`, GTK's
//! settings and the like pointing into its own mounted files. A program of
//! the system's that inherits them (git, a code editor) loads the AppImage's
//! libraries instead of its own and may not start, so [`for_system_program`]
//! gives it the environment the user had.
//!
//! Shodh's own environment keeps them: its web engine's helper processes find
//! their libraries only through `LD_LIBRARY_PATH`. Programs that get a built
//! environment (the agent runtime, MCP servers, Code mode's commands) never
//! receive these variables. Links and files open through `xdg-open`, which
//! the opener plugin runs itself: the AppImage carries a launcher that does
//! the same clean-up before the system's (`app/src-tauri/linux/xdg-open`).

use std::process::Command;

/// Give `command`, a program of the system's, the environment it would have
/// had without the AppImage Shodh runs from. Nothing outside an AppImage.
pub fn for_system_program(command: &mut Command) {
    #[cfg(target_os = "linux")]
    if let Some(mount) = linux::mount() {
        for (name, kept) in linux::changes(std::env::vars_os(), &mount) {
            match kept {
                Some(value) => command.env(name, value),
                None => command.env_remove(name),
            };
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = command;
}

#[cfg(target_os = "linux")]
mod linux {
    use std::ffi::{OsStr, OsString};
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    use std::path::{Path, PathBuf};

    /// Where the AppImage Shodh runs from is mounted; `None` when it does not
    /// run from one.
    pub fn mount() -> Option<PathBuf> {
        std::env::var_os("APPIMAGE")?;
        let mount = PathBuf::from(std::env::var_os("APPDIR")?);
        (mount.is_absolute() && mount.parent().is_some()).then_some(mount)
    }

    /// The variables of `environment` that name files inside `mount`, each
    /// with what is left of it without them (`None`: nothing).
    pub fn changes(
        environment: impl IntoIterator<Item = (OsString, OsString)>,
        mount: &Path,
    ) -> Vec<(OsString, Option<OsString>)> {
        environment
            .into_iter()
            .filter(|(_, value)| entries(value).any(|entry| inside(entry, mount)))
            .map(|(name, value)| {
                let kept: Vec<&[u8]> = entries(&value)
                    .filter(|entry| !entry.is_empty() && !inside(entry, mount))
                    .collect();
                let kept = (!kept.is_empty()).then(|| OsString::from_vec(kept.join(&b':')));
                (name, kept)
            })
            .collect()
    }

    fn entries(value: &OsStr) -> impl Iterator<Item = &[u8]> {
        value.as_bytes().split(|&byte| byte == b':')
    }

    fn inside(entry: &[u8], mount: &Path) -> bool {
        Path::new(OsStr::from_bytes(entry)).starts_with(mount)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn only_the_appimages_own_entries_go() {
            let mount = Path::new("/tmp/.mount_ShodhAbc");
            let environment = [
                (
                    "PATH",
                    "/tmp/.mount_ShodhAbc/usr/bin/:/usr/local/bin:/usr/bin",
                ),
                // The empty entry its launcher leaves when the variable was not set.
                ("LD_LIBRARY_PATH", "/tmp/.mount_ShodhAbc/usr/lib/:"),
                ("GTK_PATH", "/tmp/.mount_ShodhAbc//usr/lib/gtk-3.0"),
                ("PYTHONPATH", "/tmp/.mount_ShodhAbcd/lib:/opt/lib"),
                ("LANG", "en_IN.UTF-8"),
                ("EMPTY", ""),
            ]
            .map(|(name, value)| (OsString::from(name), OsString::from(value)));
            assert_eq!(
                changes(environment, mount),
                [
                    ("PATH".into(), Some("/usr/local/bin:/usr/bin".into())),
                    ("LD_LIBRARY_PATH".into(), None),
                    ("GTK_PATH".into(), None),
                ]
            );
        }
    }
}
