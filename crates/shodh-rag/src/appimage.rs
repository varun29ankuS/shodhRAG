//! Linux: an AppImage starts Shodh with `LD_LIBRARY_PATH`, `PATH`, GTK's
//! settings and the like pointing into its own mounted files. A program of
//! the system's that inherits them (git, a code editor) loads the AppImage's
//! libraries instead of its own and may not start, so [`for_system_program`]
//! gives it the environment the user had.
//!
//! Shodh's own environment keeps them: its web engine's helper processes find
//! their libraries only through `LD_LIBRARY_PATH`. Programs that get a built
//! environment (the agent runtime, MCP servers, Code mode's commands) take
//! the few variables they are passed, `PATH` first, from [`system_var`]. Links and files open through `xdg-open`, which
//! the opener plugin runs itself: the AppImage carries a launcher that does
//! the same clean-up before the system's (`app/src-tauri/linux/xdg-open`).

use std::process::Command;

/// Give `command`, a program of the system's, the environment it would have
/// had without the AppImage Shodh runs from. Nothing outside an AppImage.
pub fn for_system_program(command: &mut Command) {
    #[cfg(target_os = "linux")]
    for (name, kept) in linux::changes(std::env::vars_os(), &linux::mount()) {
        match kept {
            Some(value) => command.env(name, value),
            None => command.env_remove(name),
        };
    }
    #[cfg(not(target_os = "linux"))]
    let _ = command;
}

/// The variable `name` of Shodh's environment without what the AppImage added
/// to it: what a program that gets a built environment is passed. `None` when
/// it is not set, is not Unicode, or only the AppImage set it.
pub fn system_var(name: &str) -> Option<String> {
    let value = std::env::var(name).ok()?;
    #[cfg(target_os = "linux")]
    if let Some((_, kept)) = linux::changes([(name.into(), value.clone().into())], &linux::mount())
        .into_iter()
        .next()
    {
        return kept.and_then(|kept| kept.into_string().ok());
    }
    Some(value)
}

#[cfg(target_os = "linux")]
mod linux {
    use std::ffi::{OsStr, OsString};
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    use std::path::{Path, PathBuf};

    /// Where the AppImage Shodh runs from is mounted; empty when it does not
    /// run from one.
    pub fn mount() -> Vec<PathBuf> {
        match (std::env::var_os("APPIMAGE"), std::env::var_os("APPDIR")) {
            (Some(_), Some(given)) => forms(PathBuf::from(given)),
            _ => Vec::new(),
        }
    }

    /// The mount as its runtime names it and, when that goes through a link
    /// (a linked `/tmp`), where it really is: the AppImage's launcher sets
    /// some variables from the one and some from the other.
    pub fn forms(given: PathBuf) -> Vec<PathBuf> {
        let resolved = std::fs::canonicalize(&given).ok();
        let mut forms = Vec::new();
        for form in std::iter::once(given).chain(resolved) {
            if form.is_absolute() && form.parent().is_some() && !forms.contains(&form) {
                forms.push(form);
            }
        }
        forms
    }

    /// The variables of `environment` that name files inside `mount` (any of
    /// its [`forms`]), each with what is left of it without them (`None`:
    /// nothing).
    pub fn changes(
        environment: impl IntoIterator<Item = (OsString, OsString)>,
        mount: &[PathBuf],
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

    fn inside(entry: &[u8], mount: &[PathBuf]) -> bool {
        let entry = Path::new(OsStr::from_bytes(entry));
        mount.iter().any(|form| entry.starts_with(form))
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn only_the_appimages_own_entries_go() {
            let mount = [
                PathBuf::from("/tmp/.mount_ShodhAbc"),
                PathBuf::from("/data/tmp/.mount_ShodhAbc"),
            ];
            let environment = [
                (
                    "PATH",
                    "/tmp/.mount_ShodhAbc/usr/bin/:/usr/local/bin:/usr/bin",
                ),
                // The empty entry its launcher leaves when the variable was not set.
                ("LD_LIBRARY_PATH", "/tmp/.mount_ShodhAbc/usr/lib/:"),
                ("GTK_PATH", "/tmp/.mount_ShodhAbc//usr/lib/gtk-3.0"),
                // The same mount through its other name.
                (
                    "XDG_DATA_DIRS",
                    "/tmp/.mount_ShodhAbc/usr/share:/data/tmp/.mount_ShodhAbc/usr/share/:/usr/share",
                ),
                ("PYTHONPATH", "/tmp/.mount_ShodhAbcd/lib:/opt/lib"),
                ("LANG", "en_IN.UTF-8"),
                ("EMPTY", ""),
            ]
            .map(|(name, value)| (OsString::from(name), OsString::from(value)));
            assert_eq!(
                changes(environment.clone(), &mount),
                [
                    ("PATH".into(), Some("/usr/local/bin:/usr/bin".into())),
                    ("LD_LIBRARY_PATH".into(), None),
                    ("GTK_PATH".into(), None),
                    ("XDG_DATA_DIRS".into(), Some("/usr/share".into())),
                ]
            );
            // Not in an AppImage: nothing changes.
            assert!(changes(environment, &[]).is_empty());
        }

        #[test]
        fn a_mount_behind_a_link_is_known_by_both_names() {
            let dir = tempfile::tempdir().unwrap();
            let real = std::fs::canonicalize(dir.path()).unwrap().join("real");
            std::fs::create_dir_all(real.join("mount")).unwrap();
            let link = real.with_file_name("link");
            std::os::unix::fs::symlink(&real, &link).unwrap();
            assert_eq!(
                forms(link.join("mount")),
                [link.join("mount"), real.join("mount")]
            );
            assert_eq!(forms(real.join("mount")), [real.join("mount")]);
            // Never the whole system, nor a path that depends on the folder.
            assert!(forms(PathBuf::from("/")).is_empty());
            assert!(forms(PathBuf::from("no/such/mount")).is_empty());
        }
    }
}
