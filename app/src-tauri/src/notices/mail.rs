//! Mail that waits for an answer: a letter to the user alone or to a few, that asks
//! something, came three days ago or more, was not answered, and is from someone the user has
//! written to before.
//!
//! - **Rust reads it, read-only.** [`MailReader`] can search and read and nothing else, on
//!   folders opened read-only: nothing is sent, moved or marked as read. No model is asked.
//! - **Only someone the user knows** may be said to wait: every address an answer would go to is
//!   one the user has sent mail to ([`written_to`]). A name is the sender's own claim and
//!   counts for nothing. Lists and machines are left out.
//! - **Nothing of a letter is kept** but its reference in the mailbox and when it came, and
//!   that the user has written to its address: the address alone. Who wrote and the subject
//!   are shown on the card while Shodh runs ([`Words`]) and are never written down; the text is looked at for a question and let go.
//! - **In doubt nothing is said:** an answer that cannot be looked for counts as given.

use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Days, TimeDelta, Utc};
use serde::Serialize;
use shodh_rag::connectors::email::shodh_mail::address::Person;
use shodh_rag::connectors::email::shodh_mail::imap::{Found, Hits, MessageRef, Place, Query, Raw};
use shodh_rag::connectors::email::shodh_mail::{message, MailError};
use shodh_rag::connectors::email::MailAccess;

use super::candidate::{title_fact, Candidate, Evidence, EvidenceKind, Facts};
use super::prep;
use crate::review::sha_hex;

/// How long a letter waits before it is said, in days.
const WAITED_DAYS: i64 = 3;
/// A letter older than this is not said any more, in days.
const KEPT_DAYS: i64 = 14;
/// The most letters said at a time: a reminder, not a second inbox.
pub(super) const MOST_OPEN: usize = 3;
/// The most letters whose text one look reads.
pub(super) const MOST_READ: usize = 10;
/// The most letters one search lists.
const LISTED: usize = 50;
/// A letter to more people than this asks nobody in particular.
const MOST_RECIPIENTS: usize = 5;
/// Mail about a meeting: how far back, and how much of it.
const ABOUT_DAYS: u64 = 30;
const MOST_ABOUT: usize = 3;

/// What a look does with a mailbox.
#[async_trait]
pub(crate) trait MailReader: Send + Sync {
    async fn search(&self, place: &Place, query: &Query, limit: usize) -> Result<Hits, MailError>;
    async fn read(&self, at: &MessageRef) -> Result<Raw, MailError>;
}

/// The connected mailbox, to read only.
pub(crate) struct Connected(pub Arc<dyn MailAccess>);

#[async_trait]
impl MailReader for Connected {
    async fn search(&self, place: &Place, query: &Query, limit: usize) -> Result<Hits, MailError> {
        self.0.search(place, query, limit).await
    }

    async fn read(&self, at: &MessageRef) -> Result<Raw, MailError> {
        self.0.read(at).await
    }
}

/// The mailbox the user lets Shodh look in.
#[derive(Clone)]
pub(crate) struct Mailbox {
    pub mail: Arc<dyn MailReader>,
    pub address: String,
}

impl Mailbox {
    /// What the subjects of this mailbox begin with: another one's are told apart, and the
    /// address is not kept.
    pub fn mark(&self) -> String {
        let mut mark = sha_hex(&self.address.to_ascii_lowercase());
        mark.truncate(16);
        mark
    }
}

/// Who wrote and about what, for the card. In memory only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct Words {
    pub from: String,
    pub subject: String,
}

/// A letter that has waited long enough to be looked into.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Letter {
    pub subject_key: String,
    pub at: MessageRef,
    pub since: DateTime<Utc>,
    pub from: Person,
    /// Where an answer would go: the sender's address and every one it asks to answer to.
    pub addresses: Vec<String>,
    pub subject: String,
}

impl Letter {
    pub fn words(&self) -> Words {
        let from = if self.from.name.is_empty() || self.from.name_shows_another_address() {
            &self.from.address
        } else {
            &self.from.name
        };
        Words {
            from: title_fact(from),
            subject: title_fact(&self.subject),
        }
    }

    pub fn ends(&self) -> DateTime<Utc> {
        self.since + TimeDelta::days(KEPT_DAYS)
    }

    pub fn candidate(&self) -> Candidate {
        let since = self.since.to_rfc3339();
        Candidate {
            subject_key: self.subject_key.clone(),
            facts: Facts::MailWaiting {
                since: since.clone(),
            },
            evidence: vec![evidence(&self.at, since)],
            expires_at: self.ends(),
        }
    }
}

fn evidence(at: &MessageRef, when: String) -> Evidence {
    Evidence {
        kind: EvidenceKind::Mail,
        id: at.to_string(),
        parent: None,
        label: String::new(),
        at: Some(when),
    }
}

/// Whether nobody reads what is sent to `address`.
fn is_machine(address: &str) -> bool {
    const MACHINES: &[&str] = &[
        "noreply",
        "donotreply",
        "notification",
        "newsletter",
        "mailerdaemon",
        "postmaster",
        "bounce",
        "automated",
        "alerts",
        "marketing",
    ];
    let user = address.split('@').next().unwrap_or("").to_lowercase();
    let user: String = user.chars().filter(|c| c.is_alphanumeric()).collect();
    MACHINES.iter().any(|word| user.contains(word))
}

/// `found` as a letter to the user `own` that has waited, or none.
fn letter(found: Found, mailbox: &Mailbox, now: DateTime<Utc>) -> Option<Letter> {
    let own = &mailbox.address;
    let headers = found.headers;
    let since = DateTime::parse_from_rfc3339(headers.date.as_deref()?)
        .ok()?
        .with_timezone(&Utc);
    let waited = now - since;
    if waited < TimeDelta::days(WAITED_DAYS) || waited >= TimeDelta::days(KEPT_DAYS) {
        return None;
    }
    let [from] = <[Person; 1]>::try_from(headers.from).ok()?;
    let answers_to = std::iter::once(&from).chain(&headers.reply_to);
    let mut addresses: Vec<String> = answers_to.map(|p| p.address.to_ascii_lowercase()).collect();
    addresses.dedup();
    if addresses
        .iter()
        .any(|a| a.eq_ignore_ascii_case(own) || is_machine(a))
    {
        return None;
    }
    // On copy, or one of many: it is not asked of the user.
    if headers.to.len() > MOST_RECIPIENTS || !headers.to.iter().any(|p| p.same_address(own)) {
        return None;
    }
    Some(Letter {
        subject_key: format!("{}:{}", mailbox.mark(), sha_hex(&headers.message_id?)),
        at: found.at,
        since,
        from,
        addresses,
        subject: headers.subject,
    })
}

/// The letters in the inbox that have waited, newest first, and whether those are all.
pub(crate) async fn arrived(
    mailbox: &Mailbox,
    now: DateTime<Utc>,
) -> Result<(Vec<Letter>, bool), MailError> {
    let day = |days: i64| (now - TimeDelta::days(days)).date_naive();
    let query = Query {
        to: Some(mailbox.address.clone()),
        // The server's days are its own: a day more on each side, and the time is looked at.
        since: day(KEPT_DAYS + 1).into(),
        before: day(WAITED_DAYS - 2).into(),
        ..Query::default()
    };
    let hits = mailbox.mail.search(&Place::Inbox, &query, LISTED).await?;
    let whole = hits.total <= hits.messages.len();
    let letters = hits.messages.into_iter();
    Ok((
        letters.filter_map(|f| letter(f, mailbox, now)).collect(),
        whole,
    ))
}

/// Whether the user has ever sent mail to exactly this address. `false` when the Sent folder
/// cannot be searched for it: then nothing is offered.
pub(crate) async fn written_to(mailbox: &Mailbox, address: &str) -> Result<bool, MailError> {
    let query = Query {
        to: Some(address.to_string()),
        ..Query::default()
    };
    let sent = match mailbox.mail.search(&Place::Sent, &query, LISTED).await {
        Ok(sent) => sent,
        Err(MailError::NoSuchFolder | MailError::SearchCharset | MailError::Invalid(_)) => {
            return Ok(false)
        }
        Err(e) => return Err(e),
    };
    // The server looks for the text anywhere in the header, the name too.
    Ok(sent.messages.iter().any(|m| {
        let mut to = m.headers.to.iter().chain(&m.headers.cc);
        to.any(|p| p.same_address(address))
    }))
}

/// Whether the user wrote to its sender since. Any mail to them counts.
pub(crate) async fn answered(mailbox: &Mailbox, letter: &Letter) -> Result<bool, MailError> {
    for address in &letter.addresses {
        if written_since(mailbox, address, letter.since).await? {
            return Ok(true);
        }
    }
    Ok(false)
}

async fn written_since(
    mailbox: &Mailbox,
    address: &str,
    since: DateTime<Utc>,
) -> Result<bool, MailError> {
    let query = Query {
        to: Some(address.to_string()),
        since: since.date_naive().checked_sub_days(Days::new(1)),
        ..Query::default()
    };
    let sent = match mailbox.mail.search(&Place::Sent, &query, LISTED).await {
        Ok(sent) => sent,
        Err(MailError::NoSuchFolder | MailError::SearchCharset) => return Ok(true),
        Err(e) => return Err(e),
    };
    Ok(sent.messages.iter().any(|m| {
        let at = m.headers.date.as_deref();
        at.and_then(|at| DateTime::parse_from_rfc3339(at).ok())
            // One without a readable date may be the answer.
            .is_none_or(|at| at.with_timezone(&Utc) > since)
    }))
}

/// The letter's text; `None` when a list or a machine sent it, or it is gone.
pub(crate) async fn text_of_a_person(
    mailbox: &Mailbox,
    letter: &Letter,
) -> Result<Option<String>, MailError> {
    let raw = match mailbox.mail.read(&letter.at).await {
        Ok(raw) => raw,
        // Moved or deleted since it was listed.
        Err(MailError::NoSuchMessage) => return Ok(None),
        Err(e) => return Err(e),
    };
    tokio::task::spawn_blocking(move || {
        (!message::is_automatic(&raw.bytes)).then(|| message::read(&raw.bytes, raw.complete).body)
    })
    .await
    .map_err(|_| MailError::BadAnswer)
}

/// Whether a letter asks its reader for something. What an answer quotes, its subject too,
/// was asked before, and what offers to be unsubscribed from was sent to many.
pub(crate) fn asks_something(subject: &str, body: &str) -> bool {
    const REQUESTS: &[&str] = &[
        "could you",
        "can you",
        "would you",
        "will you",
        "let me know",
        "please send",
        "please share",
        "please confirm",
        "please reply",
        "please review",
    ];
    if body.to_lowercase().contains("unsubscribe") {
        return false;
    }
    let start = subject.trim_start().to_lowercase();
    let quoted = ["re:", "fw:", "fwd:"].iter().any(|r| start.starts_with(r));
    let own: Vec<&str> = body
        .lines()
        .map(str::trim)
        .take_while(|line| !line.ends_with("wrote:") && !line.starts_with("-----Original"))
        .filter(|line| !line.starts_with('>'))
        .collect();
    let subject = if quoted { "" } else { subject };
    let own = format!("{subject} {}", own.join(" ")).to_lowercase();
    REQUESTS.iter().any(|request| own.contains(request))
        || own
            .split_whitespace()
            .filter(|word| !word.contains("://") && !word.starts_with("www."))
            .any(|word| word.contains(['?', '？', '؟']))
}

/// Mail about a meeting, newest first: its subject has the meeting's title, and is not the
/// calendar's own mail of it.
pub(crate) async fn about(
    mailbox: &Mailbox,
    title: &str,
    topic: &[String],
    now: DateTime<Utc>,
) -> Result<Vec<Evidence>, MailError> {
    const CALENDARS: &[&str] = &[
        "invitation:",
        "updated invitation",
        "accepted:",
        "declined:",
        "tentative",
        "canceled",
        "cancelled",
        "reminder:",
    ];
    let query = Query {
        subject: Some(title.to_string()),
        since: now.date_naive().checked_sub_days(Days::new(ABOUT_DAYS)),
        ..Query::default()
    };
    let hits = mailbox.mail.search(&Place::Inbox, &query, LISTED).await?;
    Ok(hits
        .messages
        .into_iter()
        .filter(|m| {
            let subject = m.headers.subject.trim().to_lowercase();
            !CALENDARS.iter().any(|word| subject.starts_with(word))
                && prep::is_about(topic, &subject)
        })
        .take(MOST_ABOUT)
        .map(|m| evidence(&m.at, m.headers.date.unwrap_or_default()))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_question_is_one_in_the_letters_own_words() {
        for asks in [
            "Hi,\nare you free on Friday?\nAsha",
            "Could you send the draft.",
            "क्या आप आएँगे?",
            "Please confirm the time",
        ] {
            assert!(asks_something("Draft", asks), "{asks}");
        }
        assert!(asks_something("Free on Friday?", "Asha"));
        assert!(!asks_something("Re: Free on Friday?", "Yes."));
        assert!(!asks_something("Ready to save?", "Click here. Unsubscribe"));
        for not in [
            "Thanks, that settles it.",
            "Done.\n> Are you free on Friday?",
            "Done.\nOn Monday Asha wrote:\nAre you free?",
            "See https://example.com/a?b=c",
            "Ready to save? Click here. Unsubscribe",
            "",
        ] {
            assert!(!asks_something("Draft", not), "{not}");
        }
    }

    #[test]
    fn a_machine_waits_for_no_answer() {
        for address in [
            "no-reply@example.com",
            "do_not_reply@example.com",
            "Notifications@example.com",
        ] {
            assert!(is_machine(address), "{address}");
        }
        assert!(!is_machine("asha@noreply-tours.example"));
    }
}
