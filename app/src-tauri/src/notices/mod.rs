//! Notices: what Shodh says by itself, at a time the user set and when something changed.
//!
//! There is one path for both: a source (the clock, a calendar, a chat's own questions)
//! finds a [`Candidate`] by rules, and [`Notices::say`] is the only thing that lets one
//! through. It keeps the switches of Settings, says a subject once, holds to the user's No,
//! drops what is past its time, and lets at most [`store::INTERRUPTIONS_A_DAY`] a day be a
//! desktop notification too; the rest are in the Inbox only. Reminders the user set and
//! approvals are not notices and take no place in that budget.
//!
//! - **It is work of the one engine** ([`crate::system_jobs::SystemWork::Notices`]): a lane
//!   of its own, due when a source next has something to look at and when what it looks at
//!   changed. Every look works everything out from the clock again, so an early one is
//!   harmless.
//! - **It stays shut** until the window is up and the search model's warm-up is over
//!   ([`window_ready`]), and in a launch probe for good.
//! - **What is new.** A clash is said when it arises, not when Shodh first sees a calendar;
//!   each source's first look is kept in the store. Linked calendars are asked hourly, and
//!   their services can take hours to pass a change on.
//! - **Code finds.** No model is asked, and everything works with none installed.

mod brief;
mod candidate;
mod clash;
pub mod commands;
mod meetings;
mod prep;
mod store;

use std::collections::{BTreeSet, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Days, Local, NaiveDate, NaiveTime, TimeDelta, Utc};
use serde_json::json;
use shodh_rag::audit::AuditKey;
use shodh_rag::engine::runner::Engine;
use shodh_rag::engine::store::parse_instant;
use shodh_rag::inbox::{InboxItem, InboxKind, InboxLink, InboxStatus};
use tauri::{AppHandle, Manager};

use crate::app_settings::{NoticePrefs, SettingsStore};
use crate::calendar_store::{CalendarData, CalendarStore};
use crate::notifications::Category;
use crate::rag_commands::RagState;
use crate::system_jobs::{SystemWork, WorkDone};
use candidate::{Candidate, EvidenceKind, Facts, NoticeKind};
use meetings::Meeting;
use prep::Hit;
use store::{LocalDay, Notice, NoticeStore, Offered};

/// How long after the window is up a search warm-up may still start before the notices
/// take it that none will.
const WARM_UP_GRACE: Duration = Duration::from_secs(30);
/// How long after a look that failed the next one is.
const RETRY_MINUTES: i64 = 15;
/// How often linked calendars are looked at again: their services tell nobody of a change.
const LINKED_MINUTES: i64 = 60;
/// How many days ahead meetings are read.
const DAYS_AHEAD: u64 = 14;
/// How many passages the search for a meeting is asked for.
const PASSAGES: usize = 20;
/// Marks in `notice_look`: when the brief was last worked out.
const BRIEF_LOOK: &str = "brief";

/// The meetings of the linked calendars.
#[derive(Debug, Clone, Default)]
pub(crate) struct Linked {
    pub meetings: Vec<Meeting>,
    /// The calendars' ids.
    pub calendars: Vec<String>,
    /// There is a calendar that can be fetched again.
    pub fetched: bool,
}

/// What the notices need of the app.
#[async_trait]
pub(crate) trait NoticeHost: Send + Sync {
    /// The user's switches; `None` when the settings cannot be read, and nothing is said.
    fn prefs(&self) -> Option<NoticePrefs>;
    fn notify(&self, category: Category, title: &str, body: String);
    /// What the Inbox shows of the notices changed.
    fn changed(&self);
    /// The user's tasks and events.
    async fn calendar(&self) -> Result<CalendarData, String>;
    /// The linked calendars' meetings from `first` to `last`, both included.
    async fn linked(
        &self,
        first: NaiveDate,
        last: NaiveDate,
        now: DateTime<Utc>,
    ) -> Result<Linked, String>;
    /// What the library's search finds for `words`, best first.
    async fn search(&self, words: &str) -> Result<Vec<Hit>, String>;
    /// How many suggestions of the daily review are open.
    async fn review_open(&self) -> usize;
}

/// The app.
pub(crate) struct AppHost {
    pub app: AppHandle,
}

#[async_trait]
impl NoticeHost for AppHost {
    fn prefs(&self) -> Option<NoticePrefs> {
        let dir = crate::profile::app_data_dir(&self.app).ok()?;
        match SettingsStore::in_dir(&dir).load() {
            Ok(settings) => Some(settings.notices),
            Err(e) => {
                tracing::warn!(error = %e, "settings unreadable; no notice is given");
                None
            }
        }
    }

    fn notify(&self, category: Category, title: &str, body: String) {
        crate::notifications::notify(&self.app, category, title, body);
    }

    fn changed(&self) {
        crate::inbox_commands::broadcast(&self.app);
    }

    async fn calendar(&self) -> Result<CalendarData, String> {
        let dir = crate::profile::app_data_dir(&self.app).map_err(|e| e.to_string())?;
        blocking(move || {
            CalendarStore::in_dir(&dir)
                .load()
                .map_err(|e| e.to_string())
        })
        .await
    }

    async fn linked(
        &self,
        first: NaiveDate,
        last: NaiveDate,
        now: DateTime<Utc>,
    ) -> Result<Linked, String> {
        let (events, calendars, fetched) =
            crate::connectors::calendar::for_notices(&self.app, first, last, now).await?;
        Ok(Linked {
            meetings: events.iter().filter_map(Meeting::linked).collect(),
            calendars,
            fetched,
        })
    }

    async fn search(&self, words: &str) -> Result<Vec<Hit>, String> {
        let rag = self
            .app
            .try_state::<RagState>()
            .ok_or_else(|| "The library is not ready yet.".to_string())?
            .rag
            .clone();
        let found = rag
            .read()
            .await
            .search_comprehensive(words, PASSAGES, None)
            .await
            .map_err(|e| e.to_string())?;
        Ok(found
            .into_iter()
            .map(|r| Hit {
                source: r.metadata.get("source_file").cloned().unwrap_or_default(),
                title: r.citation.title,
                text: r.snippet,
            })
            .collect())
    }

    async fn review_open(&self) -> usize {
        let Some(review) = crate::engine_commands::review_if_open(&self.app) else {
            return 0;
        };
        match review.today().await {
            Ok(today) => today.findings.len(),
            Err(e) => {
                tracing::warn!(error = %e, "the review's suggestions are left out of the brief");
                0
            }
        }
    }
}

/// Runs `work` on the notices' store, off the async workers.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| e.to_string())?
}

/// The notices.
pub struct Notices {
    engine: Arc<Engine>,
    store: Arc<NoticeStore>,
    host: Arc<dyn NoticeHost>,
    /// The window is up and the start is over: sources may be looked at.
    open: AtomicBool,
}

impl Notices {
    /// Over `shodh.db` at `database`. Blocking.
    pub(crate) fn open_database(
        engine: Arc<Engine>,
        database: &Path,
        key: Option<&AuditKey>,
        host: Arc<dyn NoticeHost>,
    ) -> Result<Self, String> {
        Ok(Self {
            engine,
            store: Arc::new(NoticeStore::open(database, key)?),
            host,
            open: AtomicBool::new(false),
        })
    }

    /// Sources may be looked at from now on.
    pub(crate) fn open(&self) {
        self.open.store(true, Ordering::SeqCst);
    }

    /// Runs `call` on the store.
    async fn stored<T: Send + 'static>(
        &self,
        call: impl FnOnce(&NoticeStore, DateTime<Utc>) -> Result<T, String> + Send + 'static,
    ) -> Result<T, String> {
        let (store, now) = (self.store.clone(), self.engine.now());
        blocking(move || call(&store, now)).await
    }

    /// The arbiter: says `candidate` or does not. Whatever found it, this is its only way
    /// to the user.
    async fn say(&self, candidate: Candidate, prefs: &NoticePrefs) -> Result<Offered, String> {
        let kind = candidate.kind();
        if !kind.is_on(prefs) {
            return Ok(Offered::Refused);
        }
        let category = kind.interrupts();
        let (title, body) = candidate.facts.words();
        let offered = self
            .stored(move |store, now| {
                store.offer(
                    &candidate,
                    category.is_some(),
                    LocalDay::of(now, &Local),
                    now,
                )
            })
            .await?;
        if let Offered::Said { interrupts } = &offered {
            if let Some(category) = category.filter(|_| *interrupts) {
                self.host.notify(category, &title, body);
            }
            self.host.changed();
        }
        Ok(offered)
    }

    /// One turn of the lane.
    pub(crate) async fn look(&self) -> WorkDone {
        if !self.open.load(Ordering::SeqCst) {
            return WorkDone::nothing(None);
        }
        match self.look_over().await {
            Ok(next) => WorkDone::nothing(next),
            Err(e) => {
                tracing::warn!(error = %e, "the notices could not be looked over");
                let again = self.engine.now() + TimeDelta::minutes(RETRY_MINUTES);
                WorkDone::nothing(Some(again))
            }
        }
    }

    /// Looks at everything that may have something to say now. Returns when to look again.
    async fn look_over(&self) -> Result<Option<DateTime<Utc>>, String> {
        if self.stored(|store, now| store.sweep(now)).await? {
            self.host.changed();
        }
        let mut next = vec![self.stored(|store, now| store.next_end(now)).await?];
        if let Some(prefs) = self.host.prefs() {
            next.extend(self.look_at_the_day(&prefs).await?);
        }
        let now = self.engine.now();
        Ok(next.into_iter().flatten().filter(|at| *at > now).min())
    }

    /// The brief, the meetings and what clashes. Returns when each has something to look at again.
    async fn look_at_the_day(
        &self,
        prefs: &NoticePrefs,
    ) -> Result<Vec<Option<DateTime<Utc>>>, String> {
        if !(prefs.brief || prefs.prep || prefs.clashes) {
            return Ok(Vec::new());
        }
        let now = self.engine.now();
        let calendar = self.host.calendar().await?;
        let first = LocalDay::of(now, &Local).date;
        let last = first
            .checked_add_days(Days::new(DAYS_AHEAD))
            .unwrap_or(first);
        let (linked, whole) = match self.host.linked(first, last, now).await {
            Ok(linked) => (linked, true),
            Err(e) => {
                tracing::warn!(error = %e, "the notices go without the linked calendars");
                (Linked::default(), false)
            }
        };
        let mut calendars: BTreeSet<String> = linked.calendars.into_iter().collect();
        calendars.insert(clash::OWN.to_string());
        let own = calendar
            .events
            .iter()
            .filter_map(|e| Meeting::own(e, &Local));
        let meetings = meetings::gather(own.chain(linked.meetings).collect());
        let mut next = vec![linked
            .fetched
            .then(|| now + TimeDelta::minutes(LINKED_MINUTES))];
        if whole {
            // A meeting that was called off needs no papers.
            let ahead = meetings.iter().filter(|m| m.start > now);
            let keys = ahead.map(Meeting::key).collect();
            self.end_others(NoticeKind::MeetingPrep, keys).await?;
        }
        // What is about to begin comes before the day as a whole: the first to be said
        // has the places in the day's budget.
        if prefs.prep {
            next.push(self.prepare(&meetings, prefs).await?);
        }
        if prefs.brief {
            next.push(self.brief(&calendar, &meetings, prefs).await?);
        }
        if prefs.clashes {
            let found = clash::clashes(&meetings, &calendar, now, &Local);
            if whole {
                let keys = found.iter().map(|c| c.candidate.subject_key.clone());
                self.end_others(NoticeKind::Clash, keys.collect()).await?;
            }
            self.clash(found, &calendars, prefs).await?;
        }
        Ok(next)
    }

    /// Ends the open notices of `kind` that are about none of `current`.
    async fn end_others(&self, kind: NoticeKind, current: HashSet<String>) -> Result<(), String> {
        if self
            .stored(move |store, now| store.end_others(kind, &current, now))
            .await?
        {
            self.host.changed();
        }
        Ok(())
    }

    /// Says what newly clashes. What clashed when a calendar was first looked at is the
    /// user's own doing, or older than Shodh's eye on it, and is kept quiet.
    async fn clash(
        &self,
        found: Vec<clash::Clash>,
        calendars: &BTreeSet<String>,
        prefs: &NoticePrefs,
    ) -> Result<(), String> {
        let mark = |calendar: &String| format!("clashes:{calendar}");
        let mut new = BTreeSet::new();
        for calendar in calendars {
            let source = mark(calendar);
            if self
                .stored(move |store, _| store.looked_at(&source))
                .await?
                .is_none()
            {
                new.insert(calendar.clone());
            }
        }
        for clash::Clash {
            candidate,
            calendars,
        } in found
        {
            let key = candidate.subject_key.clone();
            let settled = self
                .stored(move |store, _| store.is_settled(NoticeKind::Clash, &key))
                .await?;
            if settled || !calendars.is_disjoint(&new) {
                let (key, until) = (candidate.subject_key, candidate.expires_at);
                self.stored(move |store, now| store.hush(NoticeKind::Clash, &key, until, now))
                    .await?;
            } else {
                self.say(candidate, prefs).await?;
            }
        }
        for calendar in &new {
            let source = mark(calendar);
            self.stored(move |store, now| store.looked(&source, now))
                .await?;
        }
        Ok(())
    }

    /// The meetings about to begin, each looked into once.
    async fn prepare(
        &self,
        meetings: &[Meeting],
        prefs: &NoticePrefs,
    ) -> Result<Option<DateTime<Utc>>, String> {
        let (due, next) = prep::due(meetings, self.engine.now(), prefs.prep_minutes);
        for meeting in due {
            let key = meeting.key();
            if self
                .stored(move |store, _| store.is_settled(NoticeKind::MeetingPrep, &key))
                .await?
            {
                continue;
            }
            let topic = prep::topic(&meeting.title);
            let hits = if topic.is_empty() {
                Vec::new()
            } else {
                match self.host.search(&topic.join(" ")).await {
                    Ok(hits) => hits,
                    Err(e) => {
                        // Also when no search model is installed: there is nothing to say.
                        tracing::info!(error = %e, "no search for a meeting's papers");
                        continue;
                    }
                }
            };
            match prep::prep(meeting, &topic, hits) {
                Some(candidate) => {
                    self.say(candidate, prefs).await?;
                }
                None => {
                    let (key, until) = (meeting.key(), meeting.start);
                    self.stored(move |store, now| {
                        store.hush(NoticeKind::MeetingPrep, &key, until, now)
                    })
                    .await?;
                }
            }
        }
        Ok(next)
    }

    /// The day's brief, worked out once a day: when there is nothing to say at its time,
    /// nothing is said later.
    async fn brief(
        &self,
        calendar: &CalendarData,
        meetings: &[Meeting],
        prefs: &NoticePrefs,
    ) -> Result<Option<DateTime<Utc>>, String> {
        let at = NaiveTime::parse_from_str(&prefs.brief_at, "%H:%M")
            .map_err(|e| format!("the brief's time: {e}"))?;
        let now = self.engine.now();
        let (due, next) = brief::due(now, at, &Local);
        let today = LocalDay::of(now, &Local).date;
        let looked = self
            .stored(|store, _| store.looked_at(BRIEF_LOOK))
            .await?
            .is_some_and(|at| LocalDay::of(at, &Local).date == today);
        if due && !looked {
            let sources = brief::Sources {
                calendar,
                meetings,
                mail: 0,
                suggestions: self.host.review_open().await,
            };
            if let Some(candidate) = brief::brief(&sources, now, &Local) {
                self.say(candidate, prefs).await?;
            }
            self.stored(|store, now| store.looked(BRIEF_LOOK, now))
                .await?;
        }
        Ok(next)
    }

    /// The notices the Inbox shows: open, in time, of a kind that is on.
    async fn shown(&self) -> Result<Vec<Notice>, String> {
        let Some(prefs) = self.host.prefs() else {
            return Ok(Vec::new());
        };
        let open = self.stored(|store, now| store.open_notices(now)).await?;
        Ok(open
            .into_iter()
            .filter(|notice| notice.facts.kind().is_on(&prefs))
            .collect())
    }

    async fn refuse(&self, id: String) -> Result<bool, String> {
        let done = self
            .stored(move |store, now| store.refuse(&id, now))
            .await?;
        self.host.changed();
        Ok(done)
    }

    async fn refused_suggestions(&self) -> Result<usize, String> {
        self.stored(|store, _| store.refused_suggestions()).await
    }

    async fn ask_again(&self) -> Result<(), String> {
        self.stored(|store, _| store.ask_again()).await
    }
}

/// Where a notice opens: what it is about, when there is one place that shows it.
fn link_of(notice: &Notice) -> Option<InboxLink> {
    let event = || {
        let event = notice
            .evidence
            .iter()
            .find(|e| e.kind == EvidenceKind::Event)?;
        // Only the user's own event has a page; a linked one is shown on its day.
        let own = event.parent.is_none().then_some(&event.id);
        let day = event
            .at
            .as_deref()
            .and_then(parse_instant)
            .map(|at| at.with_timezone(&Local).format("%Y-%m-%d").to_string());
        Some(InboxLink::new(
            "tasks",
            Some(json!({ "kind": "calendar", "eventId": own, "date": day })),
        ))
    };
    match &notice.facts {
        Facts::MorningBrief { .. } => Some(InboxLink::new("tasks", None)),
        Facts::MeetingPrep { .. } | Facts::Clash { .. } => event(),
        Facts::MailWaiting { .. } | Facts::SuggestedAutomation { .. } => None,
        Facts::UnreadAutomation { automation_id, .. } => Some(InboxLink::new(
            "automations",
            Some(json!({ "kind": "automation", "automationId": automation_id, "runId": null })),
        )),
    }
}

/// A notice as an Inbox item. The UI makes its words from the facts in `data`; the title and
/// detail say the same plainly.
fn inbox_item(notice: Notice) -> InboxItem {
    let (title, detail) = notice.facts.words();
    InboxItem {
        id: format!("notice:{}", notice.id),
        kind: InboxKind::Notice,
        status: InboxStatus::NeedsYou,
        title,
        detail: Some(detail).filter(|d| !d.is_empty()),
        link: link_of(&notice),
        created_at: notice.created_at.clone(),
        updated_at: notice.created_at.clone(),
        data: json!({ "notice": notice }),
    }
}

/// The notices for the Inbox; none when they cannot be read.
pub(crate) async fn inbox_items(app: &AppHandle) -> Vec<InboxItem> {
    let shown = match crate::engine_commands::notices(app).await {
        Ok(notices) => notices.shown().await,
        Err(e) => Err(e),
    };
    match shown {
        Ok(shown) => shown.into_iter().map(inbox_item).collect(),
        Err(e) => {
            tracing::warn!(target: "shodh::inbox", error = %e, "notices not read");
            Vec::new()
        }
    }
}

/// The lane's work ([`SystemWork::Notices`]): nothing before [`window_ready`] opened it.
pub async fn system_plan(app: &AppHandle) -> WorkDone {
    match crate::engine_commands::notices_if_open(app) {
        Some(notices) => notices.look().await,
        None => WorkDone::nothing(None),
    }
}

/// Opens the notices once the window is up and the search model's warm-up is over. Never on
/// the launch path, and never in a launch probe.
pub fn window_ready(app: &AppHandle) {
    if crate::launch_probe::requested() {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        crate::search_warmup::settled(WARM_UP_GRACE).await;
        match crate::engine_commands::notices(&app).await {
            Ok(notices) => {
                notices.open();
                look_soon(&app);
            }
            Err(e) => tracing::warn!(error = %e, "notices are off"),
        }
    });
}

/// Something a notice may be about changed: they are looked over now.
pub fn look_soon(app: &AppHandle) {
    crate::engine_commands::due_now(app, SystemWork::Notices);
}

#[cfg(test)]
#[path = "notices_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "day_tests.rs"]
mod day_tests;
