//! Which calls the user may approve several of with one click.
//!
//! One request often needs several small additions (three tasks and two automations), and
//! each is an approval of its own. The app may show those as one list with one button; every
//! call still waits, is answered and is audited by its own step id. Whether a call may stand
//! in such a list is decided here, from the tool the registry runs and the arguments it
//! runs with, and sent as [`AgentEvent::ApprovalRequested`]'s `together`: never read from
//! the preview, which for some tools is what the model wrote.
//!
//! A tool that is not in [`TOGETHER_TOOLS`] is always asked about alone: mail, payments,
//! deletions, commands, files, the computer, installs, accounts, sharing, the web, and every
//! tool added later until it is named here.
//!
//! [`AgentEvent::ApprovalRequested`]: crate::harness::events::AgentEvent::ApprovalRequested

use serde_json::Value;

use super::HostTool;
use crate::harness::events::RiskTier;
use crate::harness::profile::app_tools;

/// The tools whose calls may be approved together: they only add to, or change, the user's
/// own tasks, events and automations on this computer, and can be taken back.
pub const TOGETHER_TOOLS: [&str; 6] = [
    app_tools::CREATE_TASK,
    app_tools::CREATE_EVENT,
    app_tools::UPDATE_TASK,
    app_tools::COMPLETE_TASK,
    app_tools::UPDATE_EVENT,
    app_tools::CREATE_AUTOMATION,
];

/// Words in an automation's name or instruction that ask for something always approved
/// alone. An automation's run has no tool for most of it and saves every other change for
/// the user's OK ([`super::deferred`]), so this is a second lock: it can only take an
/// automation out of the list, and reads generously.
const ALONE_WORDS: [&str; 66] = [
    "book",
    "books",
    "buy",
    "buys",
    "cancel",
    "clear",
    "click",
    "command",
    "commands",
    "connect",
    "delete",
    "deletes",
    "deleting",
    "deploy",
    "download",
    "downloads",
    "draft",
    "drafts",
    "email",
    "emailing",
    "emails",
    "erase",
    "execute",
    "export",
    "forward",
    "install",
    "installs",
    "invite",
    "mail",
    "mails",
    "message",
    "messages",
    "order",
    "orders",
    "overwrite",
    "pay",
    "payment",
    "payments",
    "pays",
    "post",
    "posts",
    "publish",
    "purchase",
    "push",
    "remove",
    "removes",
    "rename",
    "reply",
    "respond",
    "run",
    "runs",
    "save",
    "script",
    "send",
    "sending",
    "sends",
    "share",
    "shares",
    "sign",
    "submit",
    "submits",
    "subscribe",
    "transfer",
    "tweet",
    "uninstall",
    "upload",
];

/// Whether this call of `tool`, which waits for the user, may be approved in one click with
/// others.
pub(super) fn may_be_approved_together(tool: &dyn HostTool, args: &Value) -> bool {
    tool.tier() == RiskTier::Write && !tool.needs_person() && listed(tool.name(), args)
}

fn listed(name: &str, args: &Value) -> bool {
    if !TOGETHER_TOOLS.contains(&name) {
        return false;
    }
    match name {
        // A new list of subtasks drops the ones it leaves out.
        app_tools::UPDATE_TASK => args.get("subtasks").is_none_or(Value::is_null),
        app_tools::CREATE_AUTOMATION => !["name", "instruction"]
            .iter()
            .filter_map(|field| args.get(field).and_then(Value::as_str))
            .any(asks_for_more),
        _ => true,
    }
}

/// Whether `text` has a word of [`ALONE_WORDS`].
fn asks_for_more(text: &str) -> bool {
    text.split(|c: char| !c.is_alphanumeric())
        .any(|word| ALONE_WORDS.contains(&word.to_lowercase().as_str()))
}

#[cfg(test)]
mod tests {
    use super::super::{desktop, web};
    use super::*;
    use crate::connectors::email::tools as email;
    use crate::harness::profile::{AgentProfile, CORE_TOOLS};
    use serde_json::json;

    #[test]
    fn only_the_named_tools_are_approved_together() {
        for name in TOGETHER_TOOLS {
            assert!(listed(name, &json!({ "title": "Call the bank" })), "{name}");
        }
        let others = app_tools::ALL
            .iter()
            .chain(CORE_TOOLS.iter())
            .filter(|name| !TOGETHER_TOOLS.contains(name))
            .copied()
            .chain([
                app_tools::REVIEW_CODE,
                desktop::DESKTOP_OPEN,
                desktop::DESKTOP_ACT,
                web::WEB_SEARCH,
                web::FETCH_URL,
                email::EMAIL_SEND,
                email::EMAIL_DRAFT,
                email::EMAIL_SAVE_DRAFT,
                email::EMAIL_SAVE_ATTACHMENT,
                "run_command",
                "write_file",
                "github__create_issue",
                // A connected server's tool of the same name is not the app's.
                "calendar__create_task",
                "Create_Task",
                "a_tool_added_later",
                "",
            ]);
        for name in others {
            assert!(!listed(name, &json!({})), "{name}");
        }
    }

    #[test]
    fn a_task_whose_subtasks_are_replaced_stays_alone() {
        let task = |args| listed(app_tools::UPDATE_TASK, &args);
        assert!(task(json!({ "task_id": "t1", "due": "2027-01-04" })));
        assert!(task(json!({ "task_id": "t1", "subtasks": null })));
        assert!(!task(json!({ "task_id": "t1", "subtasks": [] })));
    }

    #[test]
    fn an_automation_that_asks_for_more_stays_alone() {
        let automation = |name: &str, instruction: &str| {
            listed(
                app_tools::CREATE_AUTOMATION,
                &json!({ "name": name, "instruction": instruction, "schedule": "manual" }),
            )
        };
        assert!(automation(
            "Morning summary",
            "Summarise what changed in my library and list today's tasks."
        ));
        // A word inside another word is not that word.
        assert!(automation("Trends", "Compare the postal and payroll rules"));
        for instruction in [
            "Send the summary to Priya",
            "Email me the digest",
            "summarise, then DELETE the old notes",
            "Pay the invoice",
            "Submit the form",
            "Run the tests",
            "Install updates",
            "Share the report\nwith the team",
            "post it to Slack",
        ] {
            assert!(!automation("Digest", instruction), "{instruction}");
        }
        assert!(!automation("Send the digest", "Summarise my week"));
    }

    /// Why an automation may stand in the list at all: what it runs has none of the tools
    /// always asked about alone, and what it would change is saved for the user's OK.
    #[test]
    fn an_automations_run_cannot_do_what_is_always_asked_alone() {
        let profile = AgentProfile::automation();
        for name in [
            app_tools::DOWNLOAD_FILE,
            app_tools::UPDATE_SETTING,
            app_tools::RUN_AUTOMATION,
            app_tools::CREATE_AUTOMATION,
            desktop::DESKTOP_OPEN,
            desktop::DESKTOP_ACT,
            email::EMAIL_SEND,
            email::EMAIL_DRAFT,
            email::EMAIL_SAVE_DRAFT,
            email::EMAIL_SAVE_ATTACHMENT,
            "run_command",
        ] {
            assert!(!profile.allows(name), "{name}");
        }
    }

    #[test]
    fn the_words_are_whole_lowercase_and_sorted() {
        assert!(ALONE_WORDS.windows(2).all(|pair| pair[0] < pair[1]));
        assert!(ALONE_WORDS
            .iter()
            .all(|word| word.chars().all(|c| c.is_ascii_lowercase())));
    }
}
