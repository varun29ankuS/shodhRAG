//! Which apps and windows are never controlled whatever the mode, and which ask
//! once per task even in Auto. Pure: decided from what the system says of a
//! window (its program, its class, its title), never from what the model says.
//!
//! A terminal, a script host, the Run box and Registry Editor can do anything to
//! the computer with one line of text, so no yes covers them. What cannot be
//! told apart, each of which is controlled like any other app:
//!
//! - A terminal drawn by an editor that says nothing of it (JetBrains IDEs,
//!   Visual Studio, Sublime Text's plugins), an editor's command palette and its
//!   tasks. VS Code and editors built on it name their terminal, and it is
//!   refused ([`super::classify::command_line`]).
//! - A terminal in a web page that names it nothing, and what runs inside a
//!   remote desktop or virtual machine window.
//! - A terminal program that is not listed here and does not use the system's
//!   console window.
//! - A shortcut in the Start menu that runs a script under a name that does not
//!   say so. A console window it shows is refused, but it was started. A program or
//!   script opened in File Explorer asks first, in Auto too.

use crate::screen_context::filter::{app_matches, DEFAULT_BLOCKED_APPS};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppRule {
    /// The mode decides.
    ByMode,
    /// Asks once in every task, in Auto and Always allow too.
    EachTask,
    /// Never, and why.
    Never(&'static str),
}

const RUNS_COMMANDS: AppRule = AppRule::Never(
    "Terminals, script hosts, the Run box and Registry Editor are never controlled.",
);
const SHELL: AppRule =
    AppRule::Never("The desktop, the taskbar and the Start menu are never controlled.");

/// What the platform calls the Run box, which Windows gives no class of its own.
pub const RUN_BOX: &str = "Shodh.RunBox";
/// A classic dialog, the file dialogs among them.
pub const DIALOG: &str = "#32770";

/// Programs (without `.exe`) that take commands or run scripts.
const COMMANDS: &[&str] = &[
    "wt",
    "openconsole",
    "conhost",
    "cmd",
    "cmder",
    "bash",
    "sh",
    "zsh",
    "fish",
    "nu",
    "wsl",
    "wslhost",
    "wslg",
    "msrdc",
    "kali",
    "git-bash",
    "git-cmd",
    "mintty",
    "msys2",
    "kitty",
    "putty",
    "hyper",
    "tabby",
    "terminus",
    "termius",
    "fluentterminal",
    "mobaxterm",
    "securecrt",
    "xshell",
    "warp",
    "rio",
    "ghostty",
    "wscript",
    "cscript",
    "mshta",
    "py",
    "pyw",
    "node",
    "deno",
    "bun",
    "perl",
    "ruby",
    "irb",
    "lua",
    "php",
    "autohotkey",
    "regedit",
    "regedt32",
    "taskmgr",
    "powertoys.run",
    "powertoys.powerlauncher",
    "microsoft.cmdpal.ui",
];
/// The same, for programs whose name goes on with a version or a kind.
const COMMANDS_START: &[&str] = &[
    "windowsterminal",
    "powershell",
    "pwsh",
    "python",
    "ubuntu",
    "debian",
    "opensuse",
    "conemu",
    "alacritty",
    "wezterm",
    "autohotkey",
];
/// Classes of windows that take commands, whatever program shows them.
const COMMAND_CLASSES: &[&str] = &[
    "consolewindowclass",
    "cascadia_hosting_window_class",
    "pseudoconsolewindow",
    "virtualconsoleclass",
    "mintty",
    "putty",
    "kitty",
    "tmobaxtermform",
    "org.wezfurlong.wezterm",
    "regedit_regedit",
];
/// The desktop, the taskbar, and what the system shows over the apps.
const SHELL_CLASSES: &[&str] = &[
    "progman",
    "workerw",
    "shell_traywnd",
    "shell_secondarytraywnd",
    "notifyiconoverflowwindow",
    "toplevelwindowforoverflowxamlisland",
    "xamlexplorerhostislandwindow",
    "multitaskingviewframe",
    "tasklistthumbnailwnd",
    "foregroundstaging",
];
/// Start and Search start anything by its name.
const SHELL_PROGRAMS: &[&str] = &[
    "startmenuexperiencehost",
    "shellexperiencehost",
    "searchhost",
    "searchapp",
    "searchui",
];
const BROWSERS: &[&str] = &[
    "chrome",
    "msedge",
    "firefox",
    "brave",
    "opera",
    "opera_gx",
    "vivaldi",
    "arc",
    "chromium",
    "iexplore",
    "librewolf",
    "waterfox",
    "zen",
    "floorp",
    "whale",
    "duckduckgo",
    "comet",
    "dia",
];

/// A program's file name, lowercase, without `.exe`.
fn stem(process: &str) -> String {
    let process = process.to_lowercase();
    process
        .strip_suffix(".exe")
        .map_or_else(|| process.clone(), str::to_string)
}

fn takes_commands(stem: &str) -> bool {
    COMMANDS.contains(&stem) || COMMANDS_START.iter().any(|start| stem.starts_with(start))
}

pub fn is_file_explorer(process: &str) -> bool {
    stem(process) == "explorer"
}

pub fn is_browser(process: &str) -> bool {
    BROWSERS.contains(&stem(process).as_str())
}

/// Whether windows of this class belong to the system, not to an app.
pub fn is_shell_class(class: &str) -> bool {
    SHELL_CLASSES.contains(&class.to_lowercase().as_str())
}

/// The rule for a window that is open.
pub fn rule(process: &str, class: &str, title: &str) -> AppRule {
    let program = stem(process);
    if class == RUN_BOX
        || takes_commands(&program)
        || COMMAND_CLASSES.contains(&class.to_lowercase().as_str())
        // A browser's console runs what is typed in it.
        || (is_browser(process) && title.starts_with("DevTools"))
    {
        return RUNS_COMMANDS;
    }
    if is_shell_class(class) || SHELL_PROGRAMS.contains(&program.as_str()) {
        return SHELL;
    }
    if ["systemsettings", "control"].contains(&program.as_str()) {
        return AppRule::EachTask;
    }
    AppRule::ByMode
}

/// The rule for an app about to be started, from its name and id in the system's
/// list: its window does not exist yet.
pub fn start_rule(name: &str, id: &str) -> AppRule {
    let (name, id) = (name.to_lowercase(), id.to_lowercase());
    let file = id.rsplit(['\\', '/']).next().unwrap_or_default();
    // A Store app's id is "package_publisher!entry".
    let package = id.split(['_', '!']).next().unwrap_or_default();
    let named = [
        "command prompt",
        "powershell",
        "registry editor",
        "git bash",
        "git cmd",
        "msys2",
        "cygwin",
        "windows subsystem for linux",
    ];
    if file
        .strip_suffix(".exe")
        .is_some_and(|program| takes_commands(program) || program == "cygwin")
        || package.split('.').any(takes_commands)
        || id.contains("rundialog")
        || ["run", "terminal", "windows terminal"].contains(&name.as_str())
        || named.iter().any(|words| name.contains(words))
    {
        return RUNS_COMMANDS;
    }
    if id.contains("immersivecontrolpanel") || id.contains("windows.controlpanel") {
        return AppRule::EachTask;
    }
    AppRule::ByMode
}

/// The password manager a browser's title names, if it shows one: a part of the
/// title ("Vault | Bitwarden Web Vault") begins with its name.
pub fn manager_in_title(process: &str, title: &str) -> Option<&'static str> {
    if !is_browser(process) {
        return None;
    }
    let parts: Vec<&str> = title.split(['|', '-', '–', '—', '·', ':', '•']).collect();
    DEFAULT_BLOCKED_APPS
        .iter()
        .copied()
        .chain(["Password Manager", "Google Password Manager"])
        .find(|manager| {
            parts.iter().any(|part| {
                let first = part.split_whitespace().next().unwrap_or_default();
                // Its name from the part's first word on, not somewhere in it.
                app_matches(part, manager)
                    && manager.to_lowercase().starts_with(&first.to_lowercase())
            })
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_takes_commands_is_never_controlled_by_program_or_by_window() {
        for (process, class, title) in [
            (
                "WindowsTerminal.exe",
                "CASCADIA_HOSTING_WINDOW_CLASS",
                "PowerShell",
            ),
            ("cmd.exe", "ConsoleWindowClass", "Command Prompt"),
            ("powershell_ise.exe", "HwndWrapper", "ISE"),
            ("pwsh.exe", "", ""),
            ("wscript.exe", "#32770", "Windows Script Host"),
            ("mshta.exe", "HTML Application Host Window Class", ""),
            ("python3.12.exe", "TkTopLevel", "IDLE"),
            ("ubuntu2204.exe", "", ""),
            ("regedit.exe", "RegEdit_RegEdit", "Registry Editor"),
            ("explorer.exe", RUN_BOX, "Run"),
            // A program nobody listed, in the system's console window.
            ("my-tool.exe", "ConsoleWindowClass", "my tool"),
            ("chrome.exe", "Chrome_WidgetWin_1", "DevTools - example.org"),
        ] {
            assert_eq!(rule(process, class, title), RUNS_COMMANDS, "{process}");
        }
        for (process, class) in [
            ("explorer.exe", "Progman"),
            ("explorer.exe", "Shell_TrayWnd"),
            ("SearchHost.exe", "Windows.UI.Core.CoreWindow"),
        ] {
            assert_eq!(rule(process, class, ""), SHELL, "{process} {class}");
        }
        for (process, class) in [
            ("notepad.exe", "Notepad"),
            ("explorer.exe", "CabinetWClass"),
            ("chrome.exe", "Chrome_WidgetWin_1"),
            ("Code.exe", "Chrome_WidgetWin_1"),
            ("nodepad.exe", ""),
        ] {
            assert_eq!(rule(process, class, "Notes"), AppRule::ByMode, "{process}");
        }
        assert_eq!(
            rule("SystemSettings.exe", "ApplicationFrameWindow", "Settings"),
            AppRule::EachTask
        );
    }

    #[test]
    fn a_terminal_is_not_even_started() {
        for (name, id) in [
            ("Terminal", "Microsoft.WindowsTerminal_8wekyb3d8bbwe!App"),
            (
                "Command Prompt",
                "{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\\cmd.exe",
            ),
            ("Developer Command Prompt for VS 2022", "x.lnk"),
            ("Windows PowerShell ISE", "a\\powershell_ise.exe"),
            ("Run", "Microsoft.Windows.Shell.RunDialog"),
            ("Registry Editor", "{F38BF404}\\regedit.exe"),
            (
                "Ubuntu 22.04",
                "CanonicalGroupLimited.Ubuntu22.04LTS_79rhkp1fndgsc!ubuntu",
            ),
            ("Eingabeaufforderung", "{1AC14E77}\\cmd.exe"),
        ] {
            assert_eq!(start_rule(name, id), RUNS_COMMANDS, "{name}");
        }
        assert_eq!(
            start_rule(
                "Settings",
                "windows.immersivecontrolpanel_cw5n1h2txyewy!microsoft.windows.immersivecontrolpanel"
            ),
            AppRule::EachTask
        );
        for (name, id) in [
            ("Notepad", "Microsoft.WindowsNotepad_8wekyb3d8bbwe!App"),
            ("Google Chrome", "Chrome"),
            ("Bloomberg Terminal", "C:\\blp\\Wintrv\\wintrv.exe"),
            ("Terminal Tours", "Example.Tours_1a2b3c!App"),
        ] {
            assert_eq!(start_rule(name, id), AppRule::ByMode, "{name}");
        }
    }

    #[test]
    fn a_password_manager_in_a_browser_is_told_by_its_title() {
        for title in [
            "Vault | Bitwarden Web Vault - Google Chrome",
            "My Vault - LastPass - Google Chrome",
            "1Password – Sign in",
            "Google Password Manager - Google Chrome",
        ] {
            assert!(manager_in_title("chrome.exe", title).is_some(), "{title}");
        }
        for title in [
            "How the goalkeeper trained - News - Google Chrome",
            "The best keeper of the season - Google Chrome",
            "Inbox (3) - Mail - Google Chrome",
        ] {
            assert_eq!(manager_in_title("chrome.exe", title), None, "{title}");
        }
        assert_eq!(manager_in_title("notepad.exe", "Bitwarden - Notepad"), None);
    }
}
