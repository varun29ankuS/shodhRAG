//! What may be said: a kind, its subject, the typed facts the UI makes words from, and what
//! it rests on. Text that came from outside (a meeting's title, a file's name) is a fact to
//! show and nothing else: no fact is ever an instruction, but for the one kind whose words
//! are the user's own ([`Facts::SuggestedAutomation`]).

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use shodh_rag::engine::events::EventTrigger;
use shodh_rag::engine::schedule::Schedule;

use crate::app_settings::NoticePrefs;
use crate::notifications::Category;
use crate::personality::BriefLine;

/// Longest title or name kept in a fact, in characters.
const MAX_TITLE_CHARS: usize = 120;

/// A kind of notice; the user can turn each off.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum NoticeKind {
    MorningBrief,
    MeetingPrep,
    Clash,
    MailWaiting,
    SuggestedAutomation,
    UnreadAutomation,
}

impl NoticeKind {
    pub const ALL: [NoticeKind; 6] = [
        NoticeKind::MorningBrief,
        NoticeKind::MeetingPrep,
        NoticeKind::Clash,
        NoticeKind::MailWaiting,
        NoticeKind::SuggestedAutomation,
        NoticeKind::UnreadAutomation,
    ];

    /// The kinds that ask for a yes or a no, and whose No is worth taking back later: the
    /// others are over with their day.
    pub const SUGGESTIONS: [NoticeKind; 2] = [
        NoticeKind::SuggestedAutomation,
        NoticeKind::UnreadAutomation,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::MorningBrief => "morning_brief",
            Self::MeetingPrep => "meeting_prep",
            Self::Clash => "clash",
            Self::MailWaiting => "mail_waiting",
            Self::SuggestedAutomation => "suggested_automation",
            Self::UnreadAutomation => "unread_automation",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == text)
    }

    /// Whether the user has this kind on.
    pub fn is_on(self, prefs: &NoticePrefs) -> bool {
        match self {
            Self::MorningBrief => prefs.brief,
            Self::MeetingPrep => prefs.prep,
            Self::Clash => prefs.clashes,
            Self::MailWaiting => prefs.mail,
            Self::SuggestedAutomation => prefs.suggestions,
            Self::UnreadAutomation => prefs.unread,
        }
    }

    /// The desktop notification it may be, within the day's budget. A suggestion is never
    /// one: it can wait, and would take the place of something that cannot.
    pub fn interrupts(self) -> Option<Category> {
        match self {
            Self::MorningBrief | Self::MeetingPrep | Self::Clash => Some(Category::Reminders),
            Self::MailWaiting => Some(Category::NeedsYou),
            Self::SuggestedAutomation | Self::UnreadAutomation => None,
        }
    }
}

/// What a meeting overlaps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ClashWith {
    Task,
    Meeting,
}

/// What a notice says, as values.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub(crate) enum Facts {
    MorningBrief {
        meetings: usize,
        due: usize,
        overdue: usize,
        /// Mail that waits for an answer.
        mail: usize,
        /// Suggestions of the daily review still open.
        suggestions: usize,
        /// The line under the counts ([`crate::personality`]), when there is one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        line: Option<BriefLine>,
    },
    MeetingPrep {
        title: String,
        /// RFC 3339, UTC.
        starts_at: String,
        /// What was found for it: files and notes, then mail.
        documents: usize,
        mail: usize,
    },
    Clash {
        title: String,
        starts_at: String,
        with: ClashWith,
        other: String,
    },
    MailWaiting {
        /// When it came (RFC 3339, UTC). Neither who sent it nor what it says is kept.
        since: String,
    },
    SuggestedAutomation {
        name: String,
        /// The user's own words from their own chat, whole. The only instruction there is.
        instruction: String,
        schedule: Option<Schedule>,
        trigger: Option<EventTrigger>,
        /// The folder or the alert it follows, by name.
        source: Option<String>,
        /// The workspace it was always asked in, and its name.
        #[serde(default)]
        workspace_id: Option<String>,
        #[serde(default)]
        workspace: Option<String>,
        /// On how many days it was asked.
        days: usize,
    },
    UnreadAutomation {
        automation_id: String,
        name: String,
        /// How many results in a row nobody opened.
        results: usize,
    },
}

impl Facts {
    pub fn kind(&self) -> NoticeKind {
        match self {
            Self::MorningBrief { .. } => NoticeKind::MorningBrief,
            Self::MeetingPrep { .. } => NoticeKind::MeetingPrep,
            Self::Clash { .. } => NoticeKind::Clash,
            Self::MailWaiting { .. } => NoticeKind::MailWaiting,
            Self::SuggestedAutomation { .. } => NoticeKind::SuggestedAutomation,
            Self::UnreadAutomation { .. } => NoticeKind::UnreadAutomation,
        }
    }

    /// The desktop notification's two lines, and the Inbox item's plain title and detail:
    /// names and counts, as every notification.
    pub fn words(&self) -> (String, String) {
        match self {
            Self::MorningBrief {
                meetings,
                due,
                overdue,
                mail,
                suggestions,
                line,
            } => {
                let parts: Vec<String> = [
                    (*meetings, "meeting", "meetings"),
                    (*due, "task due", "tasks due"),
                    (*overdue, "overdue", "overdue"),
                    (*mail, "email to answer", "emails to answer"),
                    (*suggestions, "suggestion", "suggestions"),
                ]
                .into_iter()
                .filter(|(n, _, _)| *n > 0)
                .map(|(n, one, many)| counted(n, one, many))
                .collect();
                let mut body = parts.join(" · ");
                if let Some(line) = line {
                    body.push('\n');
                    body.push_str(&line.text);
                }
                ("Your day".to_string(), body)
            }
            Self::MeetingPrep {
                title,
                documents,
                mail,
                ..
            } => {
                let parts: Vec<String> = [
                    (*documents, "document", "documents"),
                    (*mail, "email", "emails"),
                ]
                .into_iter()
                .filter(|(n, _, _)| *n > 0)
                .map(|(n, one, many)| counted(n, one, many))
                .collect();
                (format!("For {title}"), parts.join(" · "))
            }
            Self::Clash { title, other, .. } => (
                "Two things at once".to_string(),
                format!("{title} · {other}"),
            ),
            Self::MailWaiting { .. } => (
                "An email waits for an answer".to_string(),
                "For 3 days or more".to_string(),
            ),
            Self::SuggestedAutomation { name, days, .. } => (
                "Make this an automation?".to_string(),
                format!("{name} · asked on {days} days"),
            ),
            Self::UnreadAutomation { name, results, .. } => (
                format!("Turn off {name}?"),
                format!("{results} results not opened"),
            ),
        }
    }
}

fn counted(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// A title from outside as a fact keeps it: one line, not too long.
pub(crate) fn title_fact(title: &str) -> String {
    let line = title.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(MAX_TITLE_CHARS) {
        Some((cut, _)) => format!("{}…", line[..cut].trim_end()),
        None => line,
    }
}

/// What a piece of evidence is, and so what opening it shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum EvidenceKind {
    Task,
    /// `parent` is the linked calendar it is from, none for the user's own.
    Event,
    File,
    /// A message of the user's in a chat; `parent` is its conversation.
    Chat,
    /// An email, by its reference in the mailbox. It has no label: what it is about is
    /// read from the mailbox when the user asks.
    Mail,
    /// A result of an automation; `parent` is the automation.
    Run,
}

/// One thing a notice rests on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Evidence {
    pub kind: EvidenceKind,
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    #[serde(default)]
    pub label: String,
    /// When it was (RFC 3339, UTC).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
}

/// Something found that may be worth saying.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Candidate {
    /// What it is about: said once, and a No to it is final.
    pub subject_key: String,
    pub facts: Facts,
    pub evidence: Vec<Evidence>,
    /// From then on it is not worth saying.
    pub expires_at: DateTime<Utc>,
}

impl Candidate {
    pub fn kind(&self) -> NoticeKind {
        self.facts.kind()
    }
}
