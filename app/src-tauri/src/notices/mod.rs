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
//! - **Mail** is a lane of its own ([`SystemWork::MailWatch`], see [`mail`]), only for a mailbox
//!   the user turned it on for: an hour apart at least, and after a refused sign-in not at all
//!   until they act.
//! - **Code finds.** No model is asked, and everything works with none installed.

mod brief;
mod candidate;
mod clash;
pub mod commands;
mod mail;
mod meetings;
mod prep;
pub(crate) mod sample;
mod store;
mod suggest;
mod unread;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Days, Local, NaiveDate, NaiveTime, TimeDelta, Utc};
use serde::Serialize;
use serde_json::json;
use shodh_rag::audit::AuditKey;
use shodh_rag::connectors::email::shodh_mail::MailError;
use shodh_rag::engine::events::EventTrigger;
use shodh_rag::engine::runner::Engine;
use shodh_rag::engine::store::parse_instant;
use shodh_rag::inbox::{InboxItem, InboxKind, InboxLink, InboxStatus};
use shodh_rag::whats_new::store::FeedKind;
use tauri::{AppHandle, Manager};

use crate::app_settings::{NoticePrefs, PersonalityPrefs, SettingsStore};
use crate::automation_agent::TauriEnv;
use crate::automations::{AutomationEnv, Draft, RUNS_SHOWN};
use crate::calendar_store::{CalendarData, CalendarStore};
use crate::notifications::{About, Category, Open};
use crate::personality;
use crate::rag_commands::RagState;
use crate::system_jobs::{SystemWork, WorkDone};
use candidate::{Candidate, Evidence, EvidenceKind, Facts, NoticeKind};
use mail::{Letter, Mailbox};
use meetings::Meeting;
use prep::Hit;
use store::{LocalDay, Notice, NoticeStore, Offered};
use suggest::{Arrival, Habits};
use unread::Watched;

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
/// How often the mailbox is looked in, in minutes.
const MAIL_MINUTES: i64 = 60;
/// Marks in `notice_look`: when the brief was last worked out.
const BRIEF_LOOK: &str = "brief";
/// When the user's questions were last looked through, and how often they are, in hours.
const HABITS_LOOK: &str = "habits";
const HABITS_HOURS: i64 = 6;
/// Since when it is kept which automations' results are opened.
const RESULTS_LOOK: &str = "results";

/// The mark in `notice_look` of when a result of `automation` was last opened.
fn opened_look(automation: &str) -> String {
    format!("opened:{automation}")
}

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
    /// How Shodh talks to the user; `None` when the settings cannot be read.
    fn personality(&self) -> Option<PersonalityPrefs>;
    /// Tells it on the desktop; `item` is the notice's id in the Inbox.
    fn notify(&self, category: Category, item: String, title: &str, body: String);
    /// The notice `item` is over: what the desktop still shows of it goes.
    fn withdraw(&self, item: &str);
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
    /// What the user asked since `since`, and what arrived that an automation can follow.
    async fn habits(&self, since: DateTime<Utc>) -> Result<Habits, String>;
    async fn automations(&self) -> Result<Vec<Watched>, String>;
    /// Makes the automation the user said yes to in `notice`, held to a model on this
    /// computer. Returns its id.
    async fn make_automation(&self, draft: Draft, notice: &str) -> Result<String, String>;
    async fn turn_off(&self, automation: &str) -> Result<(), String>;
    /// The mailbox the user lets Shodh look in; `None` when there is none, in Local-only mode
    /// and after a refused sign-in.
    async fn mailbox(&self) -> Result<Option<Mailbox>, String>;
    /// The mailbox was looked in: it goes to Activity, and a refused sign-in stops the looks
    /// until the user acts.
    async fn mail_looked(&self, result: Result<(), MailError>);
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

    fn personality(&self) -> Option<PersonalityPrefs> {
        let dir = crate::profile::app_data_dir(&self.app).ok()?;
        match SettingsStore::in_dir(&dir).load() {
            // The brief stays on this computer, so it may have what Shodh found itself.
            Ok(settings) => {
                let found = personality::automatic(&dir);
                Some(personality::with_found(&settings.personality, &found))
            }
            Err(e) => {
                tracing::warn!(error = %e, "settings unreadable; the brief goes without a line");
                None
            }
        }
    }

    fn notify(&self, category: Category, item: String, title: &str, body: String) {
        // Its card in the Inbox has the answers and what it rests on.
        let about = About::new(item, Open::Inbox);
        crate::notifications::notify(&self.app, category, about, title, body);
    }

    fn withdraw(&self, item: &str) {
        crate::notifications::withdraw(&self.app, item);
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

    async fn habits(&self, since: DateTime<Utc>) -> Result<Habits, String> {
        let conversations = crate::conversation_commands::store(&self.app)?;
        let questions = blocking(move || conversations.questions(since)).await?;
        let env = TauriEnv {
            app: self.app.clone(),
        };
        let scope = env.draft_scope().await;
        let names = |named: Vec<crate::automations::Named>| -> HashMap<String, String> {
            named.into_iter().map(|n| (n.id, n.name)).collect()
        };
        let (folders, alerts) = (names(scope.folders), names(scope.alerts));
        Ok(Habits {
            questions,
            arrivals: arrivals(&self.app, &folders, &alerts).await,
            workspaces: names(scope.workspaces),
        })
    }

    async fn automations(&self) -> Result<Vec<Watched>, String> {
        let automations = crate::engine_commands::automations_for_command(&self.app).await?;
        blocking(move || {
            automations
                .list()?
                .into_iter()
                .map(|a| {
                    Ok::<_, String>(Watched {
                        runs: automations.runs(&a.id, RUNS_SHOWN)?,
                        id: a.id,
                        name: a.name,
                        instruction: a.instruction,
                        enabled: a.enabled,
                    })
                })
                .collect()
        })
        .await
    }

    async fn make_automation(&self, draft: Draft, notice: &str) -> Result<String, String> {
        let automations = crate::engine_commands::automations_for_command(&self.app).await?;
        let provenance = json!({ "via": "notice", "noticeId": notice });
        let made = blocking(move || automations.create_on_laptop(draft, provenance)).await?;
        crate::engine_commands::wake(&self.app);
        Ok(made.id)
    }

    async fn turn_off(&self, automation: &str) -> Result<(), String> {
        let automations = crate::engine_commands::automations_for_command(&self.app).await?;
        automations.set_enabled(automation, false).await?;
        crate::engine_commands::wake(&self.app);
        Ok(())
    }

    async fn mailbox(&self) -> Result<Option<Mailbox>, String> {
        let account = crate::connectors::email::watched(&self.app).await?;
        Ok(account.map(|account| Mailbox {
            mail: Arc::new(mail::Connected(account.mail)),
            address: account.from.address,
        }))
    }

    async fn mail_looked(&self, result: Result<(), MailError>) {
        crate::connectors::email::looked(&self.app, result).await;
    }
}

/// What arrived in the watched folders and by the paper alerts there are, from the feed of
/// What's new: when, and by which name.
async fn arrivals(
    app: &AppHandle,
    folders: &HashMap<String, String>,
    alerts: &HashMap<String, String>,
) -> Vec<Arrival> {
    let Some(whats_new) = crate::engine_commands::whats_new(app).await else {
        return Vec::new();
    };
    let items = match blocking(move || whats_new.items()).await {
        Ok(items) => items,
        Err(e) => {
            tracing::warn!(error = %e, "suggestions go without what arrived");
            return Vec::new();
        }
    };
    items
        .into_iter()
        .filter_map(|item| {
            let at = parse_instant(&item.found_at)?;
            let (trigger, source) = match item.kind {
                FeedKind::File => {
                    let id = item.data.get("sourceId")?.as_str()?.to_string();
                    let name = folders.get(&id)?.clone();
                    (EventTrigger::FilesAdded { source_id: id }, name)
                }
                FeedKind::Paper => {
                    let name = alerts.get(&item.job_id)?.clone();
                    let alert_id = item.job_id;
                    (EventTrigger::PaperFound { alert_id }, name)
                }
            };
            Some(Arrival {
                trigger,
                source,
                at,
            })
        })
        .collect()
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
    /// What the open mail notices' cards show, by notice id: kept here and nowhere else.
    mail_words: Mutex<HashMap<String, mail::Words>>,
    /// Those were looked up once before the hour was over, as after a start: not twice.
    words_sought: AtomicBool,
    /// There is a mailbox to look in: only then are its notices known to be so, and shown.
    mail_on: AtomicBool,
    /// Held from asking for the mailbox to what came of it: a refused sign-in is not tried a
    /// second time by the other lane.
    mail_use: tokio::sync::Mutex<()>,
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
            mail_words: Mutex::default(),
            words_sought: AtomicBool::new(false),
            mail_on: AtomicBool::new(false),
            mail_use: tokio::sync::Mutex::default(),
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
        let item = item_id(&store::notice_id(kind, &candidate.subject_key));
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
                self.host.notify(category, item, &title, body);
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
        let ended = self.stored(|store, now| store.sweep(now)).await?;
        self.over(&ended);
        let mut next = vec![self.stored(|store, now| store.next_end(now)).await?];
        if let Some(prefs) = self.host.prefs() {
            next.extend(self.look_at_the_day(&prefs).await?);
            if prefs.suggestions {
                next.push(self.suggest(&prefs).await?);
            }
            if prefs.unread {
                self.unread(&prefs).await?;
            }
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
            next.push(self.brief(&calendar, &meetings, whole, prefs).await?);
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
        let ended = self
            .stored(move |store, now| store.end_others(kind, &current, now))
            .await?;
        self.over(&ended);
        Ok(())
    }

    /// These notices are over: they go from the Inbox and from the desktop.
    fn over(&self, ids: &[String]) {
        for id in ids {
            self.host.withdraw(&item_id(id));
        }
        if !ids.is_empty() {
            self.host.changed();
        }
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
            let mail = if topic.is_empty() {
                Vec::new()
            } else {
                self.mail_about(meeting, &topic).await
            };
            match prep::prep(meeting, &topic, hits, mail) {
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
    /// nothing is said later. `whole` when every linked calendar could be read.
    async fn brief(
        &self,
        calendar: &CalendarData,
        meetings: &[Meeting],
        whole: bool,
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
                mail: self.mail_waiting(prefs).await?,
                suggestions: self.host.review_open().await,
            };
            if let Some(mut candidate) = brief::brief(&sources, now, &Local) {
                self.add_line(&mut candidate, today, whole).await;
                self.say(candidate, prefs).await?;
            }
            self.stored(|store, now| store.looked(BRIEF_LOOK, now))
                .await?;
        }
        Ok(next)
    }

    /// Puts the day's line under a brief, when there is one ([`personality::pick()`]). A
    /// brief whose earlier lines cannot be read goes without: it could repeat one.
    async fn add_line(&self, brief: &mut Candidate, today: NaiveDate, whole: bool) {
        let Facts::MorningBrief {
            meetings,
            due,
            overdue,
            mail,
            line,
            ..
        } = &mut brief.facts
        else {
            return;
        };
        let Some(prefs) = self.host.personality() else {
            return;
        };
        let day = personality::Day {
            date: today,
            meetings: *meetings,
            due: *due,
            overdue: *overdue,
            mail: *mail,
            whole,
        };
        *line = match self.stored(|store, _| store.brief_lines()).await {
            Ok(shown) => personality::pick(&prefs, &day, &shown),
            Err(e) => {
                tracing::warn!(error = %e, "the brief goes without a line");
                None
            }
        };
    }

    /// The mail about `meeting`; none when it cannot be looked for.
    async fn mail_about(&self, meeting: &Meeting, topic: &[String]) -> Vec<Evidence> {
        let _use = self.mail_use.lock().await;
        let mailbox = match self.host.mailbox().await {
            Ok(Some(mailbox)) => mailbox,
            Ok(None) => return Vec::new(),
            Err(e) => {
                tracing::warn!(error = %e, "a meeting's prep goes without mail");
                return Vec::new();
            }
        };
        let found = mail::about(&mailbox, &meeting.title, topic, self.engine.now()).await;
        let looked = found.as_ref().map(|_| ()).map_err(Clone::clone);
        self.host.mail_looked(looked).await;
        found.unwrap_or_default()
    }

    /// How many letters wait for an answer, as of the last look.
    async fn mail_waiting(&self, prefs: &NoticePrefs) -> Result<usize, String> {
        if !prefs.mail || !matches!(self.host.mailbox().await, Ok(Some(_))) {
            return Ok(0);
        }
        let open = self
            .stored(|store, now| store.open_subjects(NoticeKind::MailWaiting, now))
            .await?;
        Ok(open.len())
    }

    /// One turn of the mail lane.
    pub(crate) async fn look_at_mail(&self) -> WorkDone {
        if !self.open.load(Ordering::SeqCst) {
            return WorkDone::nothing(None);
        }
        match self.mail().await {
            Ok(next) => WorkDone::nothing(next),
            Err(e) => {
                tracing::warn!(error = %e, "the mailbox could not be looked over");
                let again = self.engine.now() + TimeDelta::minutes(MAIL_MINUTES);
                WorkDone::nothing(Some(again))
            }
        }
    }

    /// Looks in the mailbox, once an hour at most. Returns when to look again: never, when
    /// there is no mailbox to look in.
    async fn mail(&self) -> Result<Option<DateTime<Utc>>, String> {
        let _use = self.mail_use.lock().await;
        let prefs = self.host.prefs().filter(|prefs| prefs.mail);
        let mailbox = match &prefs {
            Some(_) => self.host.mailbox().await?,
            None => None,
        };
        let on = mailbox.is_some();
        if self.mail_on.swap(on, Ordering::SeqCst) != on {
            self.host.changed();
        }
        let (Some(prefs), Some(mailbox)) = (prefs, mailbox) else {
            self.words_of_mail().clear();
            self.words_sought.store(false, Ordering::SeqCst);
            self.stored(|store, _| store.forget_written_to(None))
                .await?;
            return Ok(None);
        };
        let of_mailbox = mailbox.mark();
        let this = of_mailbox.clone();
        self.stored(move |store, _| store.forget_written_to(Some(&this)))
            .await?;
        let mut open = self
            .stored(|store, now| store.open_subjects(NoticeKind::MailWaiting, now))
            .await?;
        // Those of a mailbox that was connected before are over.
        open.retain(|key| key.starts_with(&of_mailbox));
        self.end_others(NoticeKind::MailWaiting, open.clone())
            .await?;
        let (now, every) = (self.engine.now(), TimeDelta::minutes(MAIL_MINUTES));
        let look = format!("mail:{of_mailbox}");
        let mark = look.clone();
        let looked = self.stored(move |store, _| store.looked_at(&mark)).await?;
        // After a start the cards have no words: they are looked up again.
        let wordless = !open.is_empty()
            && self.words_of_mail().is_empty()
            && !self.words_sought.swap(true, Ordering::SeqCst);
        if let Some(looked) = looked.filter(|at| !wordless && *at <= now && now - *at < every) {
            return Ok(Some(looked + every));
        }
        // Before the look: one that is cut off is not begun again at once.
        self.stored(move |store, now| store.looked(&look, now))
            .await?;
        let result = self.look_in(&mailbox, open, &prefs).await?;
        let refused = result.as_ref().is_err_and(MailError::needs_sign_in);
        self.host.mail_looked(result).await;
        Ok((!refused).then(|| now + every))
    }

    /// One look in `mailbox`, whose letters `open` are said already. The outer error is
    /// Shodh's own, the inner one the mailbox's.
    async fn look_in(
        &self,
        mailbox: &Mailbox,
        open: HashSet<String>,
        prefs: &NoticePrefs,
    ) -> Result<Result<(), MailError>, String> {
        let (letters, whole) = match mail::arrived(mailbox, self.engine.now()).await {
            Ok(arrived) => arrived,
            Err(e) => return Ok(Err(e)),
        };
        let (said, new): (Vec<Letter>, Vec<Letter>) = letters
            .into_iter()
            .partition(|letter| open.contains(&letter.subject_key));
        // One that left the inbox was dealt with, unless there are more than were listed.
        let mut current = if whole { HashSet::new() } else { open };
        for letter in &said {
            match mail::answered(mailbox, letter).await {
                Ok(true) => {
                    current.remove(&letter.subject_key);
                }
                Ok(false) => {
                    current.insert(letter.subject_key.clone());
                    self.keep_words(letter);
                }
                Err(e) => return Ok(Err(e)),
            }
        }
        let ids: HashSet<String> = current
            .iter()
            .map(|key| store::notice_id(NoticeKind::MailWaiting, key))
            .collect();
        self.words_of_mail().retain(|id, _| ids.contains(id));
        let mut room = mail::MOST_OPEN.saturating_sub(current.len());
        self.end_others(NoticeKind::MailWaiting, current).await?;
        self.host.changed();
        let mut read = 0;
        for letter in new {
            if room == 0 || read == mail::MOST_READ {
                break;
            }
            let key = letter.subject_key.clone();
            if self
                .stored(move |store, _| store.is_settled(NoticeKind::MailWaiting, &key))
                .await?
            {
                continue;
            }
            read += 1;
            let text = match self.answerable(mailbox, &letter).await? {
                Ok(text) => text,
                Err(e) => return Ok(Err(e)),
            };
            if text.is_some_and(|text| mail::asks_something(&letter.subject, &text)) {
                self.keep_words(&letter);
                self.say(letter.candidate(), prefs).await?;
                room -= 1;
            } else {
                let (key, until) = (letter.subject_key.clone(), letter.ends());
                self.stored(move |store, now| {
                    store.hush(NoticeKind::MailWaiting, &key, until, now)
                })
                .await?;
            }
        }
        Ok(Ok(()))
    }

    /// The one gate to saying that `letter` waits for an answer: its text, when the user has
    /// written to every address an answer would go to, has not answered yet, and a person sent
    /// it. The outer error is Shodh's own, the inner one the mailbox's.
    async fn answerable(
        &self,
        mailbox: &Mailbox,
        letter: &Letter,
    ) -> Result<Result<Option<String>, MailError>, String> {
        for address in &letter.addresses {
            let (of_mailbox, known) = (mailbox.mark(), address.clone());
            if self
                .stored(move |store, _| store.is_written_to(&of_mailbox, &known))
                .await?
            {
                continue;
            }
            match mail::written_to(mailbox, address).await {
                Ok(true) => {
                    let (of_mailbox, known) = (mailbox.mark(), address.clone());
                    self.stored(move |store, _| store.keep_written_to(&of_mailbox, &known))
                        .await?;
                }
                Ok(false) => return Ok(Ok(None)),
                Err(e) => return Ok(Err(e)),
            }
        }
        match mail::answered(mailbox, letter).await {
            Ok(true) => Ok(Ok(None)),
            Ok(false) => Ok(mail::text_of_a_person(mailbox, letter).await),
            Err(e) => Ok(Err(e)),
        }
    }

    fn words_of_mail(&self) -> std::sync::MutexGuard<'_, HashMap<String, mail::Words>> {
        self.mail_words.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn keep_words(&self, letter: &Letter) {
        let id = store::notice_id(NoticeKind::MailWaiting, &letter.subject_key);
        self.words_of_mail().insert(id, letter.words());
    }

    /// The automations worth suggesting, looked for every [`HABITS_HOURS`]: it reads the
    /// saved conversations.
    async fn suggest(&self, prefs: &NoticePrefs) -> Result<Option<DateTime<Utc>>, String> {
        let now = self.engine.now();
        let looked = self.stored(|store, _| store.looked_at(HABITS_LOOK)).await?;
        let every = TimeDelta::hours(HABITS_HOURS);
        if let Some(looked) = looked.filter(|at| *at <= now && now - *at < every) {
            return Ok(Some(looked + every));
        }
        let habits = self
            .host
            .habits(now - TimeDelta::days(suggest::DAYS_BACK))
            .await?;
        let automated = self.host.automations().await?;
        let automated = automated
            .iter()
            .map(|a| suggest::key_of(&a.instruction))
            .collect();
        let found = suggest::suggestions(&habits, &automated, now, &Local);
        let keys = found.iter().map(|c| c.subject_key.clone()).collect();
        self.end_others(NoticeKind::SuggestedAutomation, keys)
            .await?;
        for candidate in found {
            self.say(candidate, prefs).await?;
        }
        self.stored(|store, now| store.looked(HABITS_LOOK, now))
            .await?;
        Ok(Some(now + every))
    }

    /// The automations nobody reads. What ran before this was first kept does not count.
    async fn unread(&self, prefs: &NoticePrefs) -> Result<(), String> {
        let Some(kept_since) = self
            .stored(|store, _| store.looked_at(RESULTS_LOOK))
            .await?
        else {
            return self
                .stored(|store, now| store.looked(RESULTS_LOOK, now))
                .await;
        };
        let mut found = Vec::new();
        for automation in self.host.automations().await? {
            let look = opened_look(&automation.id);
            let opened = self.stored(move |store, _| store.looked_at(&look)).await?;
            let since = opened.map_or(kept_since, |at| at.max(kept_since));
            found.extend(unread::unread(&automation, since, self.engine.now()));
        }
        let keys = found.iter().map(|c| c.subject_key.clone()).collect();
        self.end_others(NoticeKind::UnreadAutomation, keys).await?;
        for candidate in found {
            self.say(candidate, prefs).await?;
        }
        Ok(())
    }

    /// The user opened a result of `automation`.
    async fn opened(&self, automation: String) -> Result<(), String> {
        self.stored(move |store, now| store.looked(&opened_look(&automation), now))
            .await
    }

    /// The user's Yes to the notice `id`: the automation is made, as they changed it when
    /// they did (`draft`), or the one nobody reads is turned off. Returns the automation's
    /// id. When it cannot be done the notice asks again.
    async fn accept(&self, id: String, draft: Option<Draft>) -> Result<String, String> {
        const GONE: &str = "This is no longer open.";
        let wanted = id.clone();
        let notice = self
            .stored(move |store, now| store.open_notice(&wanted, now))
            .await?
            .ok_or(GONE)?;
        if !NoticeKind::SUGGESTIONS.contains(&notice.facts.kind()) {
            return Err("There is nothing to say yes to.".to_string());
        }
        let taken = id.clone();
        if !self
            .stored(move |store, now| store.accept(&taken, now))
            .await?
        {
            return Err(GONE.to_string());
        }
        let done = match notice.facts {
            Facts::SuggestedAutomation {
                name,
                instruction,
                schedule,
                trigger,
                workspace_id,
                ..
            } => {
                let draft = draft.unwrap_or(Draft {
                    name,
                    instruction,
                    schedule,
                    trigger,
                    workspace_id,
                    answer_only: false,
                });
                self.host.make_automation(draft, &id).await
            }
            Facts::UnreadAutomation { automation_id, .. } => self
                .host
                .turn_off(&automation_id)
                .await
                .map(|()| automation_id),
            _ => Err("There is nothing to say yes to.".to_string()),
        };
        if done.is_err() {
            self.stored(move |store, _| store.reopen(&id)).await?;
        }
        self.host.changed();
        done
    }

    /// The notices the Inbox shows: open, in time, of a kind that is on; those of the
    /// mailbox while Shodh may look in it.
    async fn shown(&self) -> Result<Vec<Notice>, String> {
        let Some(prefs) = self.host.prefs() else {
            return Ok(Vec::new());
        };
        let open = self.stored(|store, now| store.open_notices(now)).await?;
        let mail_on = self.mail_on.load(Ordering::SeqCst);
        Ok(open
            .into_iter()
            .filter(|notice| notice.facts.kind().is_on(&prefs))
            .filter(|notice| mail_on || notice.facts.kind() != NoticeKind::MailWaiting)
            .collect())
    }

    async fn refuse(&self, id: String) -> Result<bool, String> {
        self.host.withdraw(&item_id(&id));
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
        self.stored(|store, _| {
            store.ask_again()?;
            // The questions are looked through again at once.
            store.looked(HABITS_LOOK, DateTime::UNIX_EPOCH)
        })
        .await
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

/// Where the automation a card suggests would run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum RunsOn {
    Laptop,
    /// Nowhere yet: it is held to this computer, which has no model.
    NoModel,
    /// With the automations' model, wherever that is: the user allowed it.
    Anywhere,
}

impl RunsOn {
    fn now(app: &AppHandle) -> Self {
        let env = TauriEnv { app: app.clone() };
        if env.allows_cloud() {
            Self::Anywhere
        } else if env.laptop_model().is_some() {
            Self::Laptop
        } else {
            Self::NoModel
        }
    }
}

/// The Inbox item of the notice `id`, and what its desktop notification is about.
fn item_id(id: &str) -> String {
    format!("notice:{id}")
}

/// A notice as an Inbox item. The UI makes its words from the facts in `data`; the title and
/// detail say the same plainly. `runs_on` is said of a suggested automation, `mail` of a
/// letter that waits.
fn inbox_item(notice: Notice, runs_on: Option<RunsOn>, mail: Option<mail::Words>) -> InboxItem {
    let (title, detail) = notice.facts.words();
    InboxItem {
        id: item_id(&notice.id),
        kind: InboxKind::Notice,
        status: InboxStatus::NeedsYou,
        title,
        detail: Some(detail).filter(|d| !d.is_empty()),
        link: link_of(&notice),
        created_at: notice.created_at.clone(),
        updated_at: notice.created_at.clone(),
        data: json!({ "notice": notice, "runsOn": runs_on, "mail": mail }),
    }
}

/// The notices for the Inbox; none when they cannot be read.
pub(crate) async fn inbox_items(app: &AppHandle) -> Vec<InboxItem> {
    let shown = match crate::engine_commands::notices(app).await {
        Ok(notices) => notices.shown().await.map(|shown| {
            let words = notices.words_of_mail();
            let with_words = |notice: Notice| {
                let mail = words.get(&notice.id).cloned();
                (notice, mail)
            };
            shown.into_iter().map(with_words).collect::<Vec<_>>()
        }),
        Err(e) => Err(e),
    };
    match shown {
        Ok(shown) => shown
            .into_iter()
            .map(|(notice, mail)| {
                let suggested = notice.facts.kind() == NoticeKind::SuggestedAutomation;
                inbox_item(notice, suggested.then(|| RunsOn::now(app)), mail)
            })
            .collect(),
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

/// The mail lane's work ([`SystemWork::MailWatch`]).
pub async fn mail_plan(app: &AppHandle) -> WorkDone {
    match crate::engine_commands::notices_if_open(app) {
        Some(notices) => notices.look_at_mail().await,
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
                settings_changed(&app);
            }
            Err(e) => tracing::warn!(error = %e, "notices are off"),
        }
    });
}

/// The user's switches or the mailbox changed: everything is looked over now, the mailbox
/// only when its hour is over.
pub fn settings_changed(app: &AppHandle) {
    look_soon(app);
    crate::engine_commands::due_now(app, SystemWork::MailWatch);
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

#[cfg(test)]
#[path = "habit_tests.rs"]
mod habit_tests;

#[cfg(test)]
#[path = "mail_tests.rs"]
mod mail_tests;
