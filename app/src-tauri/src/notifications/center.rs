//! What each shown notification is about, and what a click on it may do.
//! No operating system in here: the platform modules show and withdraw, this
//! decides, so every rule is tested without one.
//!
//! - **Subject**: a sender names what a notification is about with a stable
//!   id, the Inbox item's where there is one (`reminder:<task>`,
//!   `approval:<session>:<step>`). A newer notification of the same subject
//!   replaces the older; [`Center::withdraw`] takes it back once handled.
//! - **Payload**: the system is given only an opaque key and an action's name
//!   ([`payload`]). The key is made from the subject and a secret of this run,
//!   so what comes back is looked up here and never trusted: a malformed one
//!   does nothing, an unknown key only opens the Inbox, and a button the
//!   notification never had is refused.
//! - **Actions** ([`Offer`]): Done and Snooze for a task's reminder, Review
//!   for what waits for approval. There is no action that approves, sends,
//!   pays or deletes, and none can be named: those take a click inside Shodh,
//!   where all of it is shown.

use std::collections::VecDeque;

use serde::Serialize;
use sha2::{Digest, Sha256};
use shodh_rag::inbox::{InboxKind, InboxLink, NewInboxItem};

/// What a click shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "to", rename_all = "snake_case")]
pub enum Open {
    /// The window as it is.
    Window,
    /// The Inbox.
    Inbox,
    /// What the Inbox item's Open shows. `kind` picks the Settings section of
    /// a link that names only the view (`settingsSectionOf` in the page).
    Link {
        link: InboxLink,
        kind: Option<InboxKind>,
    },
}

impl Open {
    pub fn link(link: InboxLink) -> Self {
        Open::Link { link, kind: None }
    }

    /// The same as Open on `item` in the Inbox; the Inbox itself without a link.
    pub fn of_item(item: &NewInboxItem) -> Self {
        match &item.link {
            Some(link) => Open::Link {
                link: link.clone(),
                kind: Some(item.kind),
            },
            None => Open::Inbox,
        }
    }

    /// Where several notifications shown as one lead: to what they share, else
    /// to the view they share, else to the Inbox.
    pub fn shared<'a>(all: impl IntoIterator<Item = &'a Open>) -> Self {
        let all: Vec<&Open> = all.into_iter().collect();
        let Some((first, rest)) = all.split_first() else {
            return Open::Inbox;
        };
        if rest.iter().all(|open| open == first) {
            return (*first).clone();
        }
        match first.view() {
            Some(shared) if rest.iter().all(|open| open.view() == Some(shared)) => {
                Open::link(InboxLink::new(shared, None))
            }
            _ => Open::Inbox,
        }
    }

    fn view(&self) -> Option<&str> {
        match self {
            Open::Link { link, .. } => Some(&link.view),
            Open::Window | Open::Inbox => None,
        }
    }
}

/// A button of a notification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Done,
    Snooze,
    Review,
}

impl Action {
    /// Its name in a payload.
    pub fn id(self) -> &'static str {
        match self {
            Action::Done => "done",
            Action::Snooze => "snooze",
            Action::Review => "review",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Action::Done => "Done",
            Action::Snooze => "Snooze 10 min",
            Action::Review => "Review",
        }
    }

    fn parse(id: &str) -> Option<Self> {
        [Action::Done, Action::Snooze, Action::Review]
            .into_iter()
            .find(|action| action.id() == id)
    }
}

/// The buttons a notification has.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Offer {
    #[default]
    Nothing,
    /// The reminder of this task: Done and Snooze.
    Task { task_id: String },
    /// Something waits for approval: Review, which only opens it.
    Review,
}

impl Offer {
    pub fn actions(&self) -> &'static [Action] {
        match self {
            Offer::Nothing => &[],
            Offer::Task { .. } => &[Action::Done, Action::Snooze],
            Offer::Review => &[Action::Review],
        }
    }
}

/// What a notification is about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct About {
    pub subject: String,
    pub open: Open,
    pub offer: Offer,
}

impl About {
    pub fn new(subject: impl Into<String>, open: Open) -> Self {
        Self {
            subject: subject.into(),
            open,
            offer: Offer::Nothing,
        }
    }

    /// About `item`: its id, and what its Open shows.
    pub fn item(item: &NewInboxItem) -> Self {
        Self::new(item.id.clone(), Open::of_item(item))
    }

    pub fn offering(mut self, offer: Offer) -> Self {
        self.offer = offer;
        self
    }
}

/// What a click does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    /// Bring the window forward and show this.
    Open(Open),
    /// Mark the task done; `open` is shown when that fails.
    Done { task_id: String, open: Open },
    /// Ring the task's reminder again later; `open` is shown when that fails.
    Snooze { task_id: String, open: Open },
}

/// Characters of a key (hexadecimal): within the 16 a Windows toast's tag may
/// have on its oldest supported version.
const KEY_CHARS: usize = 16;

/// Most notifications remembered; the oldest is forgotten first, and a click
/// on it opens the Inbox.
const MAX_LIVE: usize = 64;

/// What the system hands back for a click on the notification `key` (its
/// body, or the button with the id `button`, as the system names it).
pub fn payload(key: &str, button: Option<&str>) -> String {
    match button {
        Some(button) => format!("{key}:{button}"),
        None => key.to_string(),
    }
}

/// The key and button of a payload; `None` when it is not one [`payload`] makes.
fn parse_payload(text: &str) -> Option<(&str, Option<Action>)> {
    let (key, action) = match text.split_once(':') {
        Some((key, id)) => (key, Some(Action::parse(id)?)),
        None => (text, None),
    };
    let known = key.len() == KEY_CHARS
        && key
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    known.then_some((key, action))
}

/// A notification on its way: taken by [`Center::ticket`] when it is asked
/// for, and given up when the same subject is withdrawn or asked for again
/// before it was shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ticket(u64);

#[derive(Debug)]
struct Live {
    key: String,
    about: About,
}

/// The notifications shown and on their way.
#[derive(Debug)]
pub struct Center {
    secret: String,
    next: u64,
    pending: Vec<(Ticket, String)>,
    live: VecDeque<Live>,
    closed: bool,
}

impl Center {
    /// `secret` is this run's own, so a payload cannot be made up from a subject.
    pub fn new(secret: impl Into<String>) -> Self {
        Self {
            secret: secret.into(),
            next: 0,
            pending: Vec::new(),
            live: VecDeque::new(),
            closed: false,
        }
    }

    fn key(&self, subject: &str) -> String {
        let digest = Sha256::new()
            .chain_update(self.secret.as_bytes())
            .chain_update([0u8])
            .chain_update(subject.as_bytes())
            .finalize();
        hex::encode(&digest[..KEY_CHARS / 2])
    }

    /// A notification about `subject` was asked for; it takes the place of an
    /// older one still on its way.
    pub fn ticket(&mut self, subject: &str) -> Ticket {
        self.pending.retain(|(_, pending)| pending != subject);
        self.next += 1;
        let ticket = Ticket(self.next);
        self.pending.push((ticket, subject.to_string()));
        ticket
    }

    /// `ticket` is not shown after all.
    pub fn forget(&mut self, ticket: Ticket) {
        self.pending.retain(|(pending, _)| *pending != ticket);
    }

    /// The notification of `ticket` is shown now: its key, or `None` when it
    /// was withdrawn or replaced meanwhile, or Shodh is quitting.
    pub fn admit(&mut self, ticket: Ticket, about: About) -> Option<String> {
        let waiting = self.pending.iter().any(|(pending, _)| *pending == ticket);
        self.forget(ticket);
        if !waiting || self.closed {
            return None;
        }
        let key = self.key(&about.subject);
        self.live.retain(|live| live.key != key);
        if self.live.len() == MAX_LIVE {
            self.live.pop_front();
        }
        self.live.push_back(Live {
            key: key.clone(),
            about,
        });
        Some(key)
    }

    /// The system no longer shows the notification `key`.
    pub fn gone(&mut self, key: &str) {
        self.live.retain(|live| live.key != key);
    }

    pub fn is_live(&self, key: &str) -> bool {
        self.live.iter().any(|live| live.key == key)
    }

    /// `subject` was handled or is out of date: the key to take back, if it
    /// is shown. One on its way is not shown any more.
    pub fn withdraw(&mut self, subject: &str) -> Option<String> {
        self.withdraw_where(|s| s == subject).pop()
    }

    /// [`Self::withdraw`] for every subject that starts with `prefix`.
    pub fn withdraw_prefixed(&mut self, prefix: &str) -> Vec<String> {
        self.withdraw_where(|s| s.starts_with(prefix))
    }

    fn withdraw_where(&mut self, matches: impl Fn(&str) -> bool) -> Vec<String> {
        self.pending.retain(|(_, subject)| !matches(subject));
        let mut keys = Vec::new();
        self.live.retain(|live| {
            let taken = matches(&live.about.subject);
            if taken {
                keys.push(live.key.clone());
            }
            !taken
        });
        keys
    }

    /// Shodh quits: everything shown is taken back and nothing is shown any
    /// more, so no button outlives the program that answers it.
    pub fn close(&mut self) -> Vec<String> {
        self.closed = true;
        self.withdraw_where(|_| true)
    }

    /// What the click `text` does. A notification is answered once.
    pub fn press(&mut self, text: &str) -> Option<Effect> {
        let (key, action) = parse_payload(text)?;
        let Some(at) = self.live.iter().position(|live| live.key == key) else {
            // Shown before, and answered, forgotten or left by a run that crashed.
            return Some(Effect::Open(Open::Inbox));
        };
        let offered = |action: &Action| self.live[at].about.offer.actions().contains(action);
        if action.as_ref().is_some_and(|action| !offered(action)) {
            return None;
        }
        let About { open, offer, .. } = self.live.remove(at)?.about;
        Some(match (action, offer) {
            (Some(Action::Done), Offer::Task { task_id }) => Effect::Done { task_id, open },
            (Some(Action::Snooze), Offer::Task { task_id }) => Effect::Snooze { task_id, open },
            _ => Effect::Open(open),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn task_link(id: &str) -> Open {
        Open::link(InboxLink::new(
            "tasks",
            Some(json!({ "kind": "calendar", "taskId": id })),
        ))
    }

    fn reminder(id: &str) -> About {
        About::new(format!("reminder:{id}"), task_link(id)).offering(Offer::Task {
            task_id: id.to_string(),
        })
    }

    fn show(center: &mut Center, about: About) -> Option<String> {
        let ticket = center.ticket(&about.subject);
        center.admit(ticket, about)
    }

    #[test]
    fn a_click_opens_what_the_notification_is_about_once() {
        let mut center = Center::new("s");
        let key = show(&mut center, reminder("t1")).unwrap();
        assert_eq!(key.len(), KEY_CHARS);
        assert!(!key.contains("t1"), "the payload says nothing");
        assert_eq!(
            center.press(&payload(&key, None)),
            Some(Effect::Open(task_link("t1")))
        );
        // Answered: the same click again only opens the Inbox.
        assert_eq!(
            center.press(&payload(&key, Some(Action::Done.id()))),
            Some(Effect::Open(Open::Inbox))
        );
    }

    #[test]
    fn a_reminders_buttons_name_its_task() {
        let mut center = Center::new("s");
        let key = show(&mut center, reminder("t1")).unwrap();
        assert_eq!(
            center.press(&payload(&key, Some(Action::Done.id()))),
            Some(Effect::Done {
                task_id: "t1".into(),
                open: task_link("t1")
            })
        );
        let key = show(&mut center, reminder("t2")).unwrap();
        assert_eq!(
            center.press(&payload(&key, Some(Action::Snooze.id()))),
            Some(Effect::Snooze {
                task_id: "t2".into(),
                open: task_link("t2")
            })
        );
    }

    #[test]
    fn an_approval_can_only_be_reviewed() {
        assert_eq!(Offer::Review.actions(), &[Action::Review]);
        let open = Open::link(InboxLink::new("ask", None));
        let about = About::new("approval:s:1", open.clone()).offering(Offer::Review);
        let mut center = Center::new("s");
        let key = show(&mut center, about).unwrap();
        // A button it never had is refused, and the notification still waits.
        assert_eq!(center.press(&payload(&key, Some(Action::Done.id()))), None);
        assert_eq!(center.press(&format!("{key}:approve")), None);
        assert!(center.is_live(&key));
        assert_eq!(
            center.press(&payload(&key, Some(Action::Review.id()))),
            Some(Effect::Open(open))
        );
    }

    #[test]
    fn an_unknown_payload_does_nothing_or_opens_the_inbox() {
        let mut center = Center::new("s");
        show(&mut center, reminder("t1")).unwrap();
        for bad in [
            "",
            "reminder:t1",
            "0123456789ABCDEF",
            "0123456789abcdef0",
            "0123456789abcdef:",
            "0123456789abcdef:delete",
            "0123456789abcdef:done:done",
            "ask?conversation=1",
        ] {
            assert_eq!(center.press(bad), None, "{bad}");
        }
        for unknown in ["0123456789abcdef", "0123456789abcdef:done"] {
            assert_eq!(
                center.press(unknown),
                Some(Effect::Open(Open::Inbox)),
                "{unknown}"
            );
        }
    }

    #[test]
    fn the_same_subject_replaces_and_another_run_has_other_keys() {
        let mut center = Center::new("s");
        let first = show(&mut center, reminder("t1")).unwrap();
        let newer = About::new("reminder:t1", Open::Inbox);
        assert_eq!(show(&mut center, newer), Some(first.clone()));
        assert_eq!(
            center.press(&first),
            Some(Effect::Open(Open::Inbox)),
            "the newer one's link"
        );
        assert_ne!(
            show(&mut Center::new("another"), reminder("t1")),
            Some(first)
        );
    }

    #[test]
    fn a_handled_subject_is_taken_back() {
        let mut center = Center::new("s");
        let key = show(&mut center, reminder("t1")).unwrap();
        let other = show(&mut center, reminder("t10")).unwrap();
        assert_eq!(center.withdraw("reminder:t1"), Some(key));
        assert_eq!(center.withdraw("reminder:t1"), None);
        assert!(center.is_live(&other));

        let a = show(&mut center, About::new("approval:s:1", Open::Inbox)).unwrap();
        let b = show(&mut center, About::new("approval:s:2", Open::Inbox)).unwrap();
        show(&mut center, About::new("approval:s1:1", Open::Inbox)).unwrap();
        assert_eq!(center.withdraw_prefixed("approval:s:"), vec![a, b]);
        assert_eq!(
            center.withdraw_prefixed("approval:s:"),
            Vec::<String>::new()
        );
    }

    #[test]
    fn one_on_its_way_is_dropped_when_withdrawn_or_replaced() {
        let mut center = Center::new("s");
        let ticket = center.ticket("reminder:t1");
        assert_eq!(center.withdraw("reminder:t1"), None);
        assert_eq!(center.admit(ticket, reminder("t1")), None);

        let older = center.ticket("reminder:t1");
        let newer = center.ticket("reminder:t1");
        assert!(center.admit(newer, reminder("t1")).is_some());
        assert_eq!(center.admit(older, reminder("t1")), None);

        let unused = center.ticket("reminder:t2");
        center.forget(unused);
        assert_eq!(center.admit(unused, reminder("t2")), None);
    }

    #[test]
    fn quitting_takes_everything_back_and_shows_nothing_more() {
        let mut center = Center::new("s");
        let a = show(&mut center, reminder("t1")).unwrap();
        let b = show(&mut center, reminder("t2")).unwrap();
        assert_eq!(center.close(), vec![a, b]);
        assert_eq!(show(&mut center, reminder("t3")), None);
    }

    #[test]
    fn only_so_many_are_remembered() {
        let mut center = Center::new("s");
        let first = show(&mut center, reminder("first")).unwrap();
        for i in 0..MAX_LIVE {
            show(&mut center, reminder(&i.to_string())).unwrap();
        }
        assert_eq!(center.live.len(), MAX_LIVE);
        assert!(!center.is_live(&first));
    }

    #[test]
    fn several_lead_to_what_they_share() {
        let link = |view: &str, id: &str| {
            Open::link(InboxLink::new(view, Some(json!({ "sourceId": id }))))
        };
        let one = link("library", "a");
        assert_eq!(Open::shared([&one, &one]), one);
        assert_eq!(
            Open::shared([&one, &link("library", "b")]),
            Open::link(InboxLink::new("library", None))
        );
        assert_eq!(Open::shared([&one, &link("ask", "c")]), Open::Inbox);
        assert_eq!(Open::shared([&one, &Open::Inbox]), Open::Inbox);
        assert_eq!(Open::shared([]), Open::Inbox);
    }

    #[test]
    fn the_page_reads_where_to_go() {
        assert_eq!(
            serde_json::to_value(Open::Inbox).unwrap(),
            json!({ "to": "inbox" })
        );
        assert_eq!(
            serde_json::to_value(Open::Link {
                link: InboxLink::new("settings", None),
                kind: Some(InboxKind::Model),
            })
            .unwrap(),
            json!({ "to": "link", "link": { "view": "settings" }, "kind": "model" })
        );
    }
}
