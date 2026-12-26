//! Meeting prep: shortly before a meeting, what the library has about it, found by the
//! search the user has. A meeting's title comes from outside; it is words to search for and
//! to show, and nothing reads it as an instruction. Nothing related: no notice.

use std::collections::HashSet;

use chrono::{DateTime, TimeDelta, Utc};
use shodh_rag::harness::web::relevance::query_terms;

use super::candidate::{title_fact, Candidate, Evidence, EvidenceKind, Facts};
use super::meetings::Meeting;

/// The most related documents a notice names.
pub(crate) const MAX_RELATED: usize = 5;
/// How many of a title's own words a document must have, when it has as many.
const WORDS_IN_COMMON: usize = 2;

/// Words that say it is a meeting and not what about, as `query_terms` gives them.
pub(super) const MEETING_WORDS: &[&str] = &[
    "meeting",
    "meet",
    "call",
    "sync",
    "standup",
    "stand",
    "up",
    "catch",
    "catchup",
    "chat",
    "talk",
    "discussion",
    "discuss",
    "session",
    "weekly",
    "daily",
    "monthly",
    "biweekly",
    "fortnightly",
    "review",
    "update",
    "status",
    "check",
    "checkin",
    "follow",
    "followup",
    "kickoff",
    "intro",
    "introduction",
    "team",
    "group",
    "zoom",
    "google",
    "online",
    "lunch",
    "coffee",
    "dinner",
    "breakfast",
    "break",
    "appointment",
    "interview",
    "class",
    "lecture",
    "seminar",
    "workshop",
    "block",
    "focus",
    "busy",
    "hold",
    "time",
    "monday",
    "tuesday",
    "wednesday",
    "thursday",
    "friday",
    "saturday",
    "sunday",
    "today",
    "tomorrow",
    "morning",
    "afternoon",
    "evening",
];

/// A document the search found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Hit {
    pub source: String,
    pub title: String,
    pub text: String,
}

/// The meetings whose prep is due, and when the next one's is.
pub(crate) fn due(
    meetings: &[Meeting],
    now: DateTime<Utc>,
    minutes: u32,
) -> (Vec<&Meeting>, Option<DateTime<Utc>>) {
    let before = TimeDelta::minutes(minutes.into());
    let (due, later): (Vec<&Meeting>, Vec<&Meeting>) = meetings
        .iter()
        .filter(|m| m.start > now)
        .partition(|m| m.start - before <= now);
    (due, later.iter().map(|m| m.start - before).min())
}

/// The words of a title that say what it is about; none when it only says it is a meeting.
pub(crate) fn topic(title: &str) -> Vec<String> {
    query_terms(title)
        .into_iter()
        .filter(|w| w.chars().count() > 1 && w.chars().any(char::is_alphabetic))
        .filter(|w| !MEETING_WORDS.contains(&w.as_str()))
        .collect()
}

/// Whether `text` has enough of the topic's words to be about it.
pub(super) fn is_about(topic: &[String], text: &str) -> bool {
    let has: HashSet<String> = query_terms(text).into_iter().collect();
    let common = topic.iter().filter(|w| has.contains(*w)).count();
    common >= topic.len().min(WORDS_IN_COMMON)
}

/// The documents about `topic`, best first and each once. A search always finds something
/// nearest, so a document must also have the topic's words. The calendar's own copies in
/// the index are the meeting again.
fn related(topic: &[String], hits: Vec<Hit>) -> Vec<Evidence> {
    let mut seen = HashSet::new();
    hits.into_iter()
        .filter(|hit| !hit.source.is_empty() && !hit.source.starts_with("calendar://"))
        .filter(|hit| is_about(topic, &format!("{} {}", hit.title, hit.text)))
        .filter(|hit| seen.insert(hit.source.clone()))
        .take(MAX_RELATED)
        .map(|hit| Evidence {
            kind: EvidenceKind::File,
            id: hit.source,
            parent: None,
            label: title_fact(&hit.title),
            at: None,
        })
        .collect()
}

/// The notice for `meeting`, from what a search for its `topic` found and the `mail` about it.
pub(crate) fn prep(
    meeting: &Meeting,
    topic: &[String],
    hits: Vec<Hit>,
    mail: Vec<Evidence>,
) -> Option<Candidate> {
    let documents = related(topic, hits);
    if topic.is_empty() || (documents.is_empty() && mail.is_empty()) {
        return None;
    }
    Some(Candidate {
        subject_key: meeting.key(),
        facts: Facts::MeetingPrep {
            title: meeting.title.clone(),
            starts_at: meeting.start.to_rfc3339(),
            documents: documents.len(),
            mail: mail.len(),
        },
        evidence: std::iter::once(meeting.evidence())
            .chain(documents)
            .chain(mail)
            .collect(),
        expires_at: meeting.start,
    })
}
