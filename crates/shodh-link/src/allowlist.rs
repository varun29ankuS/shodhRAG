//! What a phone may ask the desktop to do. Checked on the desktop: anything
//! not listed is refused, and an approval the phone sends is granted only for
//! the kinds a remote device may grant ([`remote_may_approve`]).

use std::path::{Component, Path, PathBuf};

/// Whether an entry is one of the desktop's Tauri commands, forwarded as the
/// desktop window would call it, or an operation only the bridge has
/// (because no command fits the phone, mostly the 4 MiB frame cap).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    /// A Tauri command the desktop registers (`generate_handler!`).
    Command,
    /// Served by the desktop's bridge only; the desktop window has no such
    /// command.
    BridgeOnly,
}

/// One thing the phone may call, and why it may.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entry {
    pub command: &'static str,
    pub kind: EntryKind,
    pub why: &'static str,
}

const fn command(command: &'static str, why: &'static str) -> Entry {
    Entry {
        command,
        kind: EntryKind::Command,
        why,
    }
}

const fn bridge_only(command: &'static str, why: &'static str) -> Entry {
    Entry {
        command,
        kind: EntryKind::BridgeOnly,
        why,
    }
}

/// Everything a phone may call: what the phone's screens (Ask,
/// Conversations, Library, Reader, Approvals) need, and nothing else. No
/// setting, no source change, no deletion, no Code mode.
pub const ALLOWED: &[Entry] = &[
    // Ask
    command(
        "agent_start",
        "Ask: starts (or reuses) the conversation's agent session before a question. The \
         desktop refuses Code mode and the modes that skip approvals (Accept edits, Auto) \
         from a phone.",
    ),
    command(
        "agent_send",
        "Ask: sends the question. Refused into a Code session; the session's approval \
         gate decides every step exactly as for a question typed on the desktop.",
    ),
    command(
        "agent_abort",
        "Ask: the Stop button. It only ends the running answer.",
    ),
    command(
        "agent_approve",
        "Approvals: Allow or Deny on an approval card the phone was sent. Only Ask and \
         Creator steps may be allowed from a phone (remote_may_approve); the rest wait for \
         the computer.",
    ),
    bridge_only(
        "approvals_pending",
        "Approvals: the steps waiting for an answer on the computer (the Inbox's approvals), \
         also those asked before the phone connected, each with whether the phone may allow \
         it. Read only; the steps it lists may then be answered with agent_approve under the \
         same rules as the ones the phone was sent.",
    ),
    command(
        "workspaces_list",
        "Ask and Library: the workspace picker (names and sources of the user's \
         workspaces). Read only.",
    ),
    // Conversations
    bridge_only(
        "conversations_list",
        "Conversations: the list (title, time, workspace, pin) from the desktop's \
         load_conversations, without the messages, which as a whole exceed one frame.",
    ),
    command(
        "load_conversation",
        "Conversations: one conversation as the desktop saved it, to read it, continue it, \
         and see an answer finished while the phone was away. Read only; the desktop saves \
         every turn itself.",
    ),
    // Library and Reader
    bridge_only(
        "library_folders",
        "Library: the user's linked folders, then the child folders and indexed files of \
         one folder inside them, at any depth. A path outside the linked folders is \
         refused.",
    ),
    command(
        "get_source_file_info",
        "Reader: how to show an indexed file (its kind, size and name). Only files the index \
         holds, inside the linked folders.",
    ),
    command(
        "get_pdf_info",
        "Reader: a PDF's page count and page size. Only indexed files inside the linked \
         folders.",
    ),
    bridge_only(
        "read_source_page",
        "Reader: one PDF page (or an image) rendered to PNG at the phone's width. The whole \
         file (read_source_bytes) can exceed one frame; a page fits.",
    ),
    command(
        "read_source_text",
        "Reader: the extracted text of a text, Markdown, code or Office file, sent in parts \
         that each fit one frame. Only indexed files inside the linked folders.",
    ),
    command(
        "read_source_table",
        "Reader: the sheets of a spreadsheet or CSV file. Only indexed files inside the \
         linked folders.",
    ),
    // Files from the phone (transfer.rs)
    bridge_only(
        "phone_file_begin",
        "Library and Ask: send a file from the phone (the share sheet, Add, a camera photo) to \
         \"From my phone\" or a workspace. The computer applies every upload rule before a \
         byte is sent (the file name, files that may hold secrets, file kinds, size limits) \
         and says how much of it it already has, so a broken transfer resumes.",
    ),
    bridge_only(
        "phone_file_chunk",
        "Library and Ask: one part (at most 512 KiB) of a file being sent, appended only at \
         the offset the computer has, and only to this phone's own transfer.",
    ),
    bridge_only(
        "phone_file_finish",
        "Library and Ask: the file is complete. The computer checks its size and SHA-256, then \
         adds it through the chat upload path (secret files blocked, size limits, legacy \
         Office in the guarded worker, skipped reasons), or reads a photo to ask about \
         without adding it to the library.",
    ),
    bridge_only(
        "phone_photo_keep",
        "Ask: \"Keep in library\" for a photo the user asked about: moved to \"From my phone\" \
         and added through the chat upload path. Until then the photo is never indexed.",
    ),
    // Tasks and the calendar: the user's own edits, which need no approval (the
    // assistant's go through its approval gate on the computer).
    command(
        "load_tasks",
        "Tasks: the task list, shown on the phone and kept as its sealed offline copy. Read \
         only.",
    ),
    command(
        "load_events",
        "Tasks and Today: the agenda, shown on the phone, kept as its sealed offline copy, and \
         mirrored into the phone's own \"Shodh\" calendar when the user turns that on. Read only.",
    ),
    command(
        "create_task",
        "Tasks: add a task. Saved as made on the phone (source \"phone\"); the phone may name \
         only its own reference, so a resend after the app was killed is recognised.",
    ),
    command(
        "update_task",
        "Tasks: change a task's status, priority, title or due date, recorded as the phone's \
         change. Projects, sub-issues, owners, notes, labels and reminders are refused: the \
         phone shows them read only, or not at all.",
    ),
    bridge_only(
        "phone_subtask_set",
        "Tasks: tick or untick a checklist item, recorded as the phone's change. It names the \
         state wanted, never a toggle, so an edit sent again from the outbox changes nothing.",
    ),
    command(
        "task_links",
        "Tasks: an issue's links (blocks, blocked by, related, duplicate), shown on the phone \
         read only. Read only.",
    ),
    command(
        "create_event",
        "Tasks and Today: add an event, or (only while \"Let Shodh use my calendar\" is on) an \
         event of the phone's own calendar. Saved as made on the phone.",
    ),
    command(
        "update_event",
        "Today and the phone's calendar: move or rename an event, from the phone's agenda or \
         from an edit in the phone's own calendar app (calendar sync).",
    ),
    command(
        "delete_event",
        "Today and the phone's calendar: remove an event, only after the user confirmed it on \
         the phone (an event deleted in the phone's calendar asks first).",
    ),
    bridge_only(
        "meeting_brief",
        "Today: a short brief before a meeting (the conversations and the notes and documents \
         about it, each cited), asked only while calendar sync and \"Let Shodh use my \
         calendar\" are on. Read only, retrieval only; nothing for an event nothing matches.",
    ),
    bridge_only(
        "phone_push_register",
        "Settings, Notifications: the phone's UnifiedPush address (or none, to stop), kept in \n         the computer's credential store and never logged. The computer posts it only a \n         content-free word (an approval, an answer, a reminder); never in Local-only mode.",
    ),
];

/// Whether a phone may call `command`.
pub fn allowed(command: &str) -> bool {
    ALLOWED.iter().any(|e| e.command == command)
}

/// Calls recorded in Activity only when refused or when they fail: each part of
/// a file being sent. The file itself is recorded when it begins and when it is
/// added.
pub const QUIET: &[&str] = &["phone_file_chunk"];

/// Whether a call that went well is left out of Activity ([`QUIET`]).
pub fn quiet(command: &str) -> bool {
    QUIET.contains(&command)
}

/// The argument of each allowlisted command that names a file or folder on
/// the desktop. The bridge checks it is inside the user's linked folders
/// before the command runs.
pub const PATH_ARGS: &[(&str, &str)] = &[
    ("library_folders", "path"),
    ("get_source_file_info", "filePath"),
    ("get_pdf_info", "filePath"),
    ("read_source_page", "filePath"),
    ("read_source_text", "filePath"),
    ("read_source_table", "filePath"),
];

/// The path argument of `command`, if it has one.
pub fn path_arg(command: &str) -> Option<&'static str> {
    PATH_ARGS
        .iter()
        .find(|(c, _)| *c == command)
        .map(|(_, arg)| *arg)
}

/// Why a path from the phone was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PathRefusal {
    #[error(
        "Only files and folders in the folders you linked to Shodh can be opened from your phone."
    )]
    OutsideLinkedFolders,
    #[error("This is not a file on your computer.")]
    NotAFile,
}

/// The shape every path from the phone must have before anything looks at
/// the disk: absolute on the desktop, without `.` or `..` components, not a
/// URL, no NUL.
pub fn path_shape(raw: &str) -> Result<PathBuf, PathRefusal> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('\0') || trimmed.contains("://") {
        return Err(PathRefusal::NotAFile);
    }
    let path = Path::new(trimmed);
    // `components()` drops a `.` inside a path, so the text is checked too
    // (both separators: a phone's path is the desktop's spelling).
    let dotted = trimmed.split(['/', '\\']).any(|s| s == "." || s == "..");
    if dotted
        || !path.is_absolute()
        || path
            .components()
            .any(|c| matches!(c, Component::ParentDir | Component::CurDir))
    {
        return Err(PathRefusal::OutsideLinkedFolders);
    }
    Ok(path.to_path_buf())
}

/// What an approval the phone answers would allow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalKind {
    /// A step of an Ask (research) answer: a web fetch, a note, an export, a
    /// GitHub post.
    AskStep,
    /// A step of a Creator answer, inside its creation folder.
    CreatorStep,
    /// A command in Code mode.
    CodeCommand,
    /// A file edit or write.
    FileEdit,
    /// Any other step of a Code session.
    CodeStep,
    /// "Allow for the rest of this conversation".
    AllowForConversation,
    /// A step the phone was never sent, or one the desktop cannot place.
    Unknown,
}

/// What the phone shows instead of Allow for an approval it may not grant.
pub const APPROVE_ON_COMPUTER: &str = "Approve this on your computer";

/// Whether a phone may grant an approval of `kind`: Ask and Creator steps
/// only. Code-mode commands, file edits, every Code step, "allow for the
/// rest of this conversation" and anything unknown wait for the computer.
pub fn remote_may_approve(kind: &ApprovalKind) -> bool {
    matches!(kind, ApprovalKind::AskStep | ApprovalKind::CreatorStep)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_outside_the_allowlist_is_refused() {
        for refused in [
            "save_conversation",
            "delete_conversation",
            "delete_task",
            "delete_subtask",
            "add_subtask",
            "toggle_subtask",
            "task_link",
            "task_unlink",
            "task_project_create",
            "task_project_update",
            "task_project_delete",
            "clear_all_documents",
            "reset_database",
            "set_app_policy",
            "set_default_agent_mode",
            "code_settings_set",
            "read_source_bytes",
            "jump_to_source",
            "agent_steer",
            "run_command_stop",
            "phone_device_remove",
            "phone_pairing_start",
            "telegram_link_code",
            "",
            "agent_start ",
            "AGENT_START",
        ] {
            assert!(!allowed(refused), "{refused} must be refused");
        }
        for entry in ALLOWED {
            assert!(allowed(entry.command));
        }
    }

    #[test]
    fn every_entry_says_why_and_is_listed_once() {
        for (i, entry) in ALLOWED.iter().enumerate() {
            assert!(entry.why.len() >= 40, "{}: say why", entry.command);
            assert!(
                !ALLOWED[i + 1..].iter().any(|e| e.command == entry.command),
                "{} listed twice",
                entry.command
            );
        }
        for (command, _) in PATH_ARGS {
            assert!(allowed(command), "{command} has a path but is not allowed");
        }
        for command in QUIET {
            assert!(allowed(command), "{command} is quiet but not allowed");
        }
    }

    #[test]
    fn only_ask_and_creator_steps_may_be_approved_remotely() {
        assert!(remote_may_approve(&ApprovalKind::AskStep));
        assert!(remote_may_approve(&ApprovalKind::CreatorStep));
        for kind in [
            ApprovalKind::CodeCommand,
            ApprovalKind::FileEdit,
            ApprovalKind::CodeStep,
            ApprovalKind::AllowForConversation,
            ApprovalKind::Unknown,
        ] {
            assert!(!remote_may_approve(&kind), "{kind:?}");
        }
    }

    #[test]
    fn a_path_must_be_absolute_without_dots() {
        let root = std::env::temp_dir();
        let inside = root.join("papers").join("self-rag.pdf");
        assert_eq!(
            path_shape(&inside.display().to_string()),
            Ok(inside.clone())
        );
        let up = format!(
            "{}{}..{}secret.txt",
            root.display(),
            std::path::MAIN_SEPARATOR,
            std::path::MAIN_SEPARATOR
        );
        assert_eq!(path_shape(&up), Err(PathRefusal::OutsideLinkedFolders));
        let here = format!(
            "{}{}.{}a.txt",
            root.display(),
            std::path::MAIN_SEPARATOR,
            std::path::MAIN_SEPARATOR
        );
        assert_eq!(path_shape(&here), Err(PathRefusal::OutsideLinkedFolders));
        assert_eq!(
            path_shape("papers/self-rag.pdf"),
            Err(PathRefusal::OutsideLinkedFolders)
        );
        assert_eq!(
            path_shape("../etc/passwd"),
            Err(PathRefusal::OutsideLinkedFolders)
        );
        assert_eq!(
            path_shape("https://example.org/a.pdf"),
            Err(PathRefusal::NotAFile)
        );
        assert_eq!(path_shape("note://abc"), Err(PathRefusal::NotAFile));
        assert_eq!(path_shape("   "), Err(PathRefusal::NotAFile));
        assert_eq!(path_shape("C:/a\0b"), Err(PathRefusal::NotAFile));
    }
}
