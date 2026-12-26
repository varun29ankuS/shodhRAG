//! The arbiter and its store, on a clock the test moves and with no network.

use std::sync::Mutex;

use chrono::{FixedOffset, TimeZone};
use shodh_rag::engine::store::EngineStore;

use super::candidate::ClashWith;
use super::store::INTERRUPTIONS_A_DAY;
use super::*;
use crate::task_repeat::testing::{local, TestClock};

/// A host that keeps what it was told, over what the test puts in it.
pub(super) struct FakeHost {
    pub prefs: Mutex<Option<NoticePrefs>>,
    pub personality: Mutex<Option<PersonalityPrefs>>,
    pub notified: Mutex<Vec<(Category, String, String)>>,
    /// The Inbox items told on the desktop, and those taken back.
    pub told: Mutex<Vec<String>>,
    pub withdrawn: Mutex<Vec<String>>,
    pub calendar: Mutex<CalendarData>,
    pub linked: Mutex<Linked>,
    pub library: Mutex<Vec<Hit>>,
    /// What was searched for.
    pub searched: Mutex<Vec<String>>,
    pub review_open: Mutex<usize>,
    pub habits: Mutex<Habits>,
    pub automations: Mutex<Vec<Watched>>,
    /// The automations made and turned off by a Yes, and whether that fails.
    pub made: Mutex<Vec<Draft>>,
    pub turned_off: Mutex<Vec<String>>,
    pub fails: Mutex<bool>,
    /// The mailbox to look in, gone once a sign-in was refused; and what came of the looks.
    pub mailbox: Mutex<Option<Mailbox>>,
    pub looks: Mutex<Vec<Result<(), MailError>>>,
}

impl Default for FakeHost {
    fn default() -> Self {
        Self {
            prefs: Mutex::new(Some(NoticePrefs::default())),
            personality: Mutex::new(Some(PersonalityPrefs::default())),
            notified: Mutex::default(),
            told: Mutex::default(),
            withdrawn: Mutex::default(),
            calendar: Mutex::default(),
            linked: Mutex::default(),
            library: Mutex::default(),
            searched: Mutex::default(),
            review_open: Mutex::default(),
            habits: Mutex::default(),
            automations: Mutex::default(),
            made: Mutex::default(),
            turned_off: Mutex::default(),
            fails: Mutex::default(),
            mailbox: Mutex::default(),
            looks: Mutex::default(),
        }
    }
}

#[async_trait]
impl NoticeHost for FakeHost {
    fn prefs(&self) -> Option<NoticePrefs> {
        self.prefs.lock().unwrap().clone()
    }

    fn personality(&self) -> Option<PersonalityPrefs> {
        self.personality.lock().unwrap().clone()
    }

    fn notify(&self, category: Category, item: String, title: &str, body: String) {
        let told = (category, title.to_string(), body);
        self.notified.lock().unwrap().push(told);
        self.told.lock().unwrap().push(item);
    }

    fn withdraw(&self, item: &str) {
        self.withdrawn.lock().unwrap().push(item.to_string());
    }

    fn changed(&self) {}

    async fn calendar(&self) -> Result<CalendarData, String> {
        Ok(self.calendar.lock().unwrap().clone())
    }

    async fn linked(
        &self,
        _first: NaiveDate,
        _last: NaiveDate,
        _now: DateTime<Utc>,
    ) -> Result<Linked, String> {
        Ok(self.linked.lock().unwrap().clone())
    }

    async fn search(&self, words: &str) -> Result<Vec<Hit>, String> {
        self.searched.lock().unwrap().push(words.to_string());
        Ok(self.library.lock().unwrap().clone())
    }

    async fn review_open(&self) -> usize {
        *self.review_open.lock().unwrap()
    }

    async fn habits(&self, _since: DateTime<Utc>) -> Result<Habits, String> {
        Ok(self.habits.lock().unwrap().clone())
    }

    async fn automations(&self) -> Result<Vec<Watched>, String> {
        Ok(self.automations.lock().unwrap().clone())
    }

    async fn make_automation(&self, draft: Draft, _notice: &str) -> Result<String, String> {
        if *self.fails.lock().unwrap() {
            return Err("It could not be saved.".to_string());
        }
        self.made.lock().unwrap().push(draft);
        Ok("made".to_string())
    }

    async fn turn_off(&self, automation: &str) -> Result<(), String> {
        self.turned_off.lock().unwrap().push(automation.to_string());
        Ok(())
    }

    async fn mailbox(&self) -> Result<Option<Mailbox>, String> {
        Ok(self.mailbox.lock().unwrap().clone())
    }

    async fn mail_looked(&self, result: Result<(), MailError>) {
        if result.as_ref().is_err_and(MailError::needs_sign_in) {
            *self.mailbox.lock().unwrap() = None;
        }
        self.looks.lock().unwrap().push(result);
    }
}

pub(super) struct Env {
    pub dir: tempfile::TempDir,
    pub clock: Arc<TestClock>,
    pub host: Arc<FakeHost>,
    pub notices: Notices,
}

/// The notices over the database in `dir`, as after a start.
fn start(dir: &Path, clock: &Arc<TestClock>, host: &Arc<FakeHost>) -> Notices {
    let database = dir.join("shodh.db");
    let store = Arc::new(EngineStore::open(&database, None).unwrap());
    let engine = Arc::new(Engine::with_clock(store, clock.clone(), "notices-test"));
    let notices = Notices::open_database(engine, &database, None, host.clone()).unwrap();
    notices.open();
    notices
}

pub(super) fn env_at(now: DateTime<Utc>) -> Env {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(TestClock(Mutex::new(now)));
    let host = Arc::new(FakeHost::default());
    let notices = start(dir.path(), &clock, &host);
    Env {
        dir,
        clock,
        host,
        notices,
    }
}

impl Env {
    /// Shodh closed and opened again.
    pub fn restart(&mut self) {
        self.notices = start(self.dir.path(), &self.clock, &self.host);
    }

    pub fn interruptions(&self) -> usize {
        self.host.notified.lock().unwrap().len()
    }
}

fn clash(subject: &str, expires_at: DateTime<Utc>) -> Candidate {
    Candidate {
        subject_key: subject.to_string(),
        facts: Facts::Clash {
            title: subject.to_string(),
            starts_at: expires_at.to_rfc3339(),
            with: ClashWith::Meeting,
            other: "Stand-up".to_string(),
        },
        evidence: Vec::new(),
        expires_at,
    }
}

fn suggestion(subject: &str, expires_at: DateTime<Utc>) -> Candidate {
    Candidate {
        subject_key: subject.to_string(),
        facts: Facts::UnreadAutomation {
            automation_id: subject.to_string(),
            name: "Digest".to_string(),
            results: 5,
        },
        evidence: Vec::new(),
        expires_at,
    }
}

const SAID: Offered = Offered::Said { interrupts: true };
const INBOX_ONLY: Offered = Offered::Said { interrupts: false };

#[tokio::test]
async fn at_most_three_notices_a_day_interrupt_and_the_rest_are_in_the_inbox() {
    let mut e = env_at(local(2026, 12, 14, 9, 0));
    let prefs = NoticePrefs::default();
    let later = local(2026, 12, 20, 9, 0);
    for n in 0..INTERRUPTIONS_A_DAY {
        let said = e.notices.say(clash(&format!("a{n}"), later), &prefs).await;
        assert_eq!(said, Ok(SAID));
    }
    e.restart();
    let over = e.notices.say(clash("b", later), &prefs).await;
    assert_eq!(over, Ok(INBOX_ONLY), "a restart starts no new count");
    assert_eq!(e.interruptions(), 3);
    assert_eq!(e.notices.shown().await.unwrap().len(), 4);

    e.clock.set(local(2026, 12, 15, 0, 1));
    let next_day = e.notices.say(clash("c", later), &prefs).await;
    assert_eq!(next_day, Ok(SAID), "a new day has its own");
}

#[tokio::test]
async fn a_suggestion_takes_no_place_in_the_days_budget() {
    let e = env_at(local(2026, 12, 14, 9, 0));
    let prefs = NoticePrefs::default();
    let later = local(2026, 12, 20, 9, 0);
    for n in 0..5 {
        let said = e.notices.say(suggestion(&format!("s{n}"), later), &prefs);
        assert_eq!(said.await, Ok(INBOX_ONLY));
    }
    assert_eq!(e.interruptions(), 0);
    assert_eq!(e.notices.say(clash("a", later), &prefs).await, Ok(SAID));
}

/// The day is the one where the user is: a flight changes it and never starts the count
/// again for hours that were counted.
#[test]
fn a_change_of_time_zone_does_not_start_the_count_again() {
    let dir = tempfile::tempdir().unwrap();
    let store = NoticeStore::open(&dir.path().join("shodh.db"), None).unwrap();
    let hours = |h: i32| FixedOffset::east_opt(h * 3600).unwrap();
    let at = |d, h| Utc.with_ymd_and_hms(2026, 12, d, h, 0, 0).unwrap();
    let later = at(28, 0);
    let offer = |subject: &str, now: DateTime<Utc>, zone: FixedOffset| {
        let day = LocalDay::of(now, &zone);
        store.offer(&clash(subject, later), true, day, now).unwrap()
    };
    // The 15th, 01:00 to 03:00, five hours east.
    for (n, h) in [20, 21, 22].into_iter().enumerate() {
        assert_eq!(offer(&format!("a{n}"), at(14, h), hours(5)), SAID);
    }
    // West, where the same hours were the 14th.
    assert_eq!(offer("b", at(14, 23), hours(-8)), INBOX_ONLY);
    // The 15th there too: the date that was counted.
    assert_eq!(offer("c", at(15, 9), hours(-8)), INBOX_ONLY);
    // The 16th there.
    assert_eq!(offer("d", at(16, 9), hours(-8)), SAID);
}

#[test]
fn a_day_begins_at_midnight_where_the_user_is() {
    let kolkata = FixedOffset::east_opt(5 * 3600 + 1800).unwrap();
    let now = Utc.with_ymd_and_hms(2026, 12, 14, 19, 0, 0).unwrap();
    let day = LocalDay::of(now, &kolkata);
    assert_eq!(day.date, NaiveDate::from_ymd_opt(2026, 12, 15).unwrap());
    let midnight = Utc.with_ymd_and_hms(2026, 12, 14, 18, 30, 0).unwrap();
    assert_eq!(day.start, midnight);
}

#[tokio::test]
async fn a_subject_is_said_once_and_never_past_its_time() {
    let mut e = env_at(local(2026, 12, 14, 9, 0));
    let prefs = NoticePrefs::default();
    let ends = local(2026, 12, 14, 10, 0);
    assert_eq!(e.notices.say(clash("a", ends), &prefs).await, Ok(SAID));
    let again = e.notices.say(clash("a", ends), &prefs).await;
    assert_eq!(again, Ok(Offered::Known));
    assert_eq!(e.interruptions(), 1);

    e.clock.set(ends);
    let late = e.notices.say(clash("b", ends), &prefs).await;
    assert_eq!(late, Ok(Offered::Late));
    assert!(e.notices.shown().await.unwrap().is_empty());
    e.restart();
    assert!(e.notices.shown().await.unwrap().is_empty());
    assert_eq!(e.interruptions(), 1);
}

#[tokio::test]
async fn a_no_is_final_until_it_is_taken_back() {
    let mut e = env_at(local(2026, 12, 14, 9, 0));
    let prefs = NoticePrefs::default();
    let later = local(2026, 12, 20, 9, 0);
    e.notices.say(suggestion("a", later), &prefs).await.unwrap();
    let id = e.notices.shown().await.unwrap()[0].id.clone();
    assert!(e.notices.refuse(id.clone()).await.unwrap());
    assert!(!e.notices.refuse(id.clone()).await.unwrap(), "one answer");
    assert!(e.notices.shown().await.unwrap().is_empty());
    assert_eq!(e.notices.refused_suggestions().await, Ok(1));

    // Long after, with the notice itself forgotten.
    e.clock.set(local(2027, 12, 14, 9, 0));
    e.restart();
    e.notices.look().await;
    let again = suggestion("a", local(2027, 12, 20, 9, 0));
    let said = e.notices.say(again.clone(), &prefs).await;
    assert_eq!(said, Ok(Offered::Refused));
    let other = suggestion("b", local(2027, 12, 20, 9, 0));
    assert_eq!(e.notices.say(other, &prefs).await, Ok(INBOX_ONLY));

    e.notices.ask_again().await.unwrap();
    assert_eq!(e.notices.refused_suggestions().await, Ok(0));
    assert_eq!(e.notices.say(again, &prefs).await, Ok(INBOX_ONLY));
}

/// What is over is not left on the desktop, however it ended.
#[tokio::test]
async fn a_notice_that_is_over_is_taken_back_from_the_desktop() {
    let e = env_at(local(2026, 12, 14, 9, 0));
    let prefs = NoticePrefs::default();
    let soon = local(2026, 12, 14, 10, 0);
    for subject in ["refused", "ended", "over"] {
        e.notices.say(clash(subject, soon), &prefs).await.unwrap();
    }
    let told = e.host.told.lock().unwrap().clone();
    let shown = e.notices.shown().await.unwrap();
    let listed: HashSet<String> = shown
        .into_iter()
        .map(|n| inbox_item(n, None, None).id)
        .collect();
    let about: HashSet<String> = told.iter().cloned().collect();
    assert_eq!(listed, about, "the Inbox's own items");
    let id = told[0].strip_prefix("notice:").unwrap().to_string();
    assert!(e.notices.refuse(id).await.unwrap());
    let current = HashSet::from(["over".to_string()]);
    e.notices
        .end_others(NoticeKind::Clash, current)
        .await
        .unwrap();
    assert_eq!(*e.host.withdrawn.lock().unwrap(), told[..2]);
    e.clock.set(soon);
    e.notices.look().await;
    assert_eq!(*e.host.withdrawn.lock().unwrap(), told, "each once");
}

#[tokio::test]
async fn a_kind_that_is_off_says_nothing_and_shows_nothing() {
    let e = env_at(local(2026, 12, 14, 9, 0));
    let later = local(2026, 12, 20, 9, 0);
    let on = NoticePrefs::default();
    e.notices.say(clash("a", later), &on).await.unwrap();
    let off = NoticePrefs {
        clashes: false,
        ..on
    };
    let said = e.notices.say(clash("b", later), &off).await;
    assert_eq!(said, Ok(Offered::Refused));
    *e.host.prefs.lock().unwrap() = Some(off);
    assert!(e.notices.shown().await.unwrap().is_empty());
    *e.host.prefs.lock().unwrap() = None;
    assert!(e.notices.shown().await.unwrap().is_empty(), "unreadable");
}

#[tokio::test]
async fn nothing_is_looked_at_before_the_window_is_up() {
    let e = env_at(local(2026, 12, 14, 9, 0));
    e.notices.open.store(false, Ordering::SeqCst);
    assert_eq!(e.notices.look().await, WorkDone::nothing(None));
}

#[test]
fn every_kind_has_a_name_and_a_switch() {
    let all_off = NoticePrefs {
        brief: false,
        prep: false,
        clashes: false,
        mail: false,
        suggestions: false,
        unread: false,
        ..NoticePrefs::default()
    };
    for kind in NoticeKind::ALL {
        assert_eq!(NoticeKind::parse(kind.as_str()), Some(kind));
        assert!(kind.is_on(&NoticePrefs::default()), "{kind:?}");
        assert!(!kind.is_on(&all_off), "{kind:?}");
    }
}

#[tokio::test]
async fn a_notice_is_an_inbox_item_that_carries_its_facts() {
    let e = env_at(local(2026, 12, 14, 9, 0));
    let later = local(2026, 12, 20, 9, 0);
    let prefs = NoticePrefs::default();
    e.notices.say(clash("Viva", later), &prefs).await.unwrap();
    let item = inbox_item(e.notices.shown().await.unwrap().remove(0), None, None);
    assert_eq!(item.kind, InboxKind::Notice);
    assert_eq!(item.status, InboxStatus::NeedsYou);
    assert_eq!(item.detail.as_deref(), Some("Viva · Stand-up"));
    let notice = &item.data["notice"];
    assert_eq!(
        item.id,
        format!("notice:{}", notice["id"].as_str().unwrap())
    );
    assert_eq!(notice["facts"]["kind"], "clash");
    assert_eq!(notice["facts"]["startsAt"], later.to_rfc3339());
}
