//! Linked calendars in the app: Google Calendar and any other service that gives a private
//! iCal address, read-only (see `shodh_rag::connectors::calendar` for reading them).
//!
//! - **Addresses** are in the system's password store (`calendar-address:<id>`) and nowhere
//!   else. A pasted address comes in through a command and never goes out: statuses, events,
//!   logs and the audit log carry the calendar's name and server.
//! - **Settings** (`connectors.calendar` in `app_settings.json`, user-only): each calendar's
//!   random id, name, colour, server and reminder.
//! - **Copies** are in `linked_calendars` in the app's folder. They are fetched again when
//!   the calendar is on screen or the assistant asks and the copy is [`PATIENCE`] old, when
//!   the person says so, hourly for calendars with reminders, and hourly for all of them
//!   while the brief, meeting prep or clashes are on ([`for_notices`]). The service itself
//!   can take hours to pass a change on.
//! - **Local-only mode** fetches nothing; the copies stay readable.
//! - **Reminders** are off until the person turns them on for a calendar. Events that last
//!   whole days have none.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration as Wait;

use chrono::{DateTime, Duration, Local, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use shodh_rag::connectors::calendar::address::SecretAddress;
use shodh_rag::connectors::calendar::agenda::{self, AgendaEvent};
use shodh_rag::connectors::calendar::expand::expand;
use shodh_rag::connectors::calendar::feed::FeedError;
use shodh_rag::connectors::calendar::feeds::{Feeds, Held, Secrets};
use tauri::{AppHandle, Emitter, Manager, State};

use super::slack::audit_change;
use crate::app_settings::{broadcast, AppSettings, SettingsError, SettingsStore};
use crate::audit_commands::AuditState;
use crate::system_jobs::{SystemWork, WorkDone};

/// Emitted with the [`CalendarStatus`] whenever it changes.
pub const CALENDAR_STATUS_EVENT: &str = "connectors-calendar-status";

/// How old a copy may be before looking at it fetches it again.
const PATIENCE: Duration = Duration::minutes(15);
/// The least time between two fetches the Refresh button causes.
const BUTTON_PATIENCE: Duration = Duration::seconds(10);
/// How often calendars with reminders are fetched.
const REMINDER_REFRESH: Duration = Duration::hours(1);
/// How long after it started an event is still worth a reminder (the computer slept).
const LATE_REMINDER: Duration = Duration::minutes(10);
/// Longest the assistant and the notices wait for a newer copy.
const ASSISTANT_WAIT: Wait = Wait::from_secs(8);
const MAX_CALENDARS: usize = 20;
const MAX_NAME_CHARS: usize = 80;
/// The reminders offered, in minutes before the start.
const REMINDERS: [u16; 5] = [5, 10, 15, 30, 60];
/// Longest stretch of days asked for at once.
const MAX_DAYS: i64 = 400;

// ── Settings ────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Colour {
    Blue,
    Green,
    Amber,
    Rose,
    Violet,
    Teal,
}

impl Colour {
    const ALL: [Self; 6] = [
        Self::Blue,
        Self::Green,
        Self::Amber,
        Self::Rose,
        Self::Violet,
        Self::Teal,
    ];

    /// The first one no calendar has, or the least used.
    fn next(calendars: &[LinkedCalendar]) -> Self {
        Self::ALL
            .into_iter()
            .min_by_key(|c| calendars.iter().filter(|k| k.colour == *c).count())
            .unwrap_or(Self::Blue)
    }
}

/// A linked calendar. Its address is only in the password store.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkedCalendar {
    pub id: String,
    pub name: String,
    pub colour: Colour,
    /// The server it comes from, for the person to recognise it.
    pub host: String,
    /// Remind this many minutes before each event; `None`: no reminders.
    #[serde(default)]
    pub remind_minutes: Option<u16>,
}

/// Linked calendars. User-only.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CalendarPrefs {
    pub calendars: Vec<LinkedCalendar>,
}

/// What the person changes about a calendar.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CalendarEdit {
    name: String,
    colour: Colour,
    remind_minutes: Option<u16>,
}

fn clean_name(name: &str) -> Option<String> {
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    let name: String = name.chars().take(MAX_NAME_CHARS).collect();
    (!name.is_empty()).then_some(name)
}

/// The addresses, in the system's password store.
struct Vault;

fn vault_user(id: &str) -> String {
    format!("calendar-address:{id}")
}

impl Secrets for Vault {
    fn load(&self, id: &str) -> Result<Option<String>, String> {
        crate::api_key_store::load_secret(&vault_user(id))
    }
    fn store(&self, id: &str, address: &str) -> Result<(), String> {
        crate::api_key_store::store_secret(&vault_user(id), address)
    }
    fn remove(&self, id: &str) -> Result<(), String> {
        crate::api_key_store::remove_secret(&vault_user(id))
    }
}

// ── What the page and the calendar show ─────────────────────────────

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Problem {
    pub kind: FeedError,
    pub text: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CalendarView {
    #[serde(flatten)]
    pub calendar: LinkedCalendar,
    /// When the service last gave or confirmed the copy (RFC 3339).
    pub updated: Option<DateTime<Utc>>,
    pub problem: Option<Problem>,
    /// Events in the file that could not be read.
    pub unread: usize,
}

/// What the page shows. Never an address.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CalendarStatus {
    pub local_only: bool,
    pub calendars: Vec<CalendarView>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkedEvent {
    pub calendar_id: String,
    pub calendar: String,
    pub colour: Colour,
    #[serde(flatten)]
    pub event: AgendaEvent,
    #[serde(skip)]
    pub span: (DateTime<Utc>, DateTime<Utc>),
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Agenda {
    /// By start.
    pub events: Vec<LinkedEvent>,
    /// False when a calendar has more than Shodh works out at once.
    pub complete: bool,
}

/// A reminder that rang, so it does not ring twice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Rung {
    calendar: String,
    event: String,
    start: DateTime<Utc>,
}

/// A reminder to show now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ring {
    pub title: String,
    pub calendar: String,
    pub start: DateTime<Utc>,
}

// ── The service ─────────────────────────────────────────────────────

/// Linked calendars over one data folder, apart from the app's windows.
pub struct Service {
    data_dir: PathBuf,
    feeds: Feeds,
    /// One change of the list at a time.
    op: tokio::sync::Mutex<()>,
    /// Reminders that rang; `None` until first read.
    rung: Mutex<Option<Vec<Rung>>>,
}

impl Service {
    pub fn new(data_dir: &Path) -> Self {
        Self::with_feeds(
            data_dir,
            Feeds::new(&data_dir.join("linked_calendars"), Arc::new(Vault)),
        )
    }

    fn with_feeds(data_dir: &Path, feeds: Feeds) -> Self {
        Self {
            data_dir: data_dir.to_path_buf(),
            feeds,
            op: tokio::sync::Mutex::new(()),
            rung: Mutex::new(None),
        }
    }

    async fn settings(&self) -> Result<AppSettings, String> {
        let store = SettingsStore::in_dir(&self.data_dir);
        tokio::task::spawn_blocking(move || store.load())
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| e.to_string())
    }

    /// The linked calendars, and whether Local-only mode is on.
    pub async fn calendars(&self) -> Result<(Vec<LinkedCalendar>, bool), String> {
        let settings = self.settings().await?;
        Ok((
            settings.connectors.calendar.calendars,
            settings.policy.local_only,
        ))
    }

    async fn save(
        &self,
        change: impl FnOnce(&mut Vec<LinkedCalendar>) -> Result<(), String> + Send + 'static,
    ) -> Result<AppSettings, String> {
        let store = SettingsStore::in_dir(&self.data_dir);
        tokio::task::spawn_blocking(move || {
            store.update(|s| {
                change(&mut s.connectors.calendar.calendars).map_err(|reason| {
                    SettingsError::InvalidValue {
                        key: "connectors.calendar".into(),
                        reason,
                    }
                })
            })
        })
        .await
        .map_err(|e| e.to_string())?
        .map(|(settings, ())| settings)
        .map_err(|e| match e {
            SettingsError::InvalidValue { reason, .. } => reason,
            other => other.to_string(),
        })
    }

    pub async fn status(&self) -> Result<CalendarStatus, String> {
        let (calendars, local_only) = self.calendars().await?;
        let mut views = Vec::with_capacity(calendars.len());
        for calendar in calendars {
            let Held {
                calendar: held,
                freshness,
            } = self.feeds.held(&calendar.id).await;
            views.push(CalendarView {
                calendar,
                updated: freshness.updated,
                problem: freshness.error.map(|kind| Problem {
                    kind,
                    text: kind.to_string(),
                }),
                unread: held.unread,
            });
        }
        Ok(CalendarStatus {
            local_only,
            calendars: views,
        })
    }

    /// Read the pasted address and link what is there.
    async fn add(
        &self,
        pasted: &str,
        now: DateTime<Utc>,
    ) -> Result<(AppSettings, LinkedCalendar), String> {
        let _op = self.op.lock().await;
        let (calendars, local_only) = self.calendars().await?;
        if local_only {
            return Err(LOCAL_ONLY.to_string());
        }
        if calendars.len() >= MAX_CALENDARS {
            return Err(format!("Shodh links up to {MAX_CALENDARS} calendars."));
        }
        let address = SecretAddress::parse(pasted).map_err(|e| e.to_string())?;
        self.not_linked(&calendars, &address).await?;
        let checked = self
            .feeds
            .check(&address)
            .await
            .map_err(|e| e.to_string())?;
        let calendar = LinkedCalendar {
            id: uuid::Uuid::new_v4().to_string(),
            name: checked
                .calendar
                .name
                .as_deref()
                .and_then(clean_name)
                .unwrap_or_else(|| address.host().to_string()),
            colour: Colour::next(&calendars),
            host: address.host().to_string(),
            remind_minutes: None,
        };
        self.feeds
            .keep(&calendar.id, &address, checked, now)
            .await?;
        let added = calendar.clone();
        let saved = self
            .save(move |list| {
                list.push(added);
                Ok(())
            })
            .await;
        match saved {
            Ok(settings) => Ok((settings, calendar)),
            Err(e) => {
                // Not on the list: nothing of it stays behind either.
                if let Err(left) = self.feeds.forget(&calendar.id).await {
                    tracing::warn!(target: "shodh::calendar", error = %left, "a calendar that was not added could not be forgotten");
                }
                Err(e)
            }
        }
    }

    async fn not_linked(
        &self,
        calendars: &[LinkedCalendar],
        address: &SecretAddress,
    ) -> Result<(), String> {
        let ids = calendars.iter().map(|c| c.id.clone()).collect();
        match self.feeds.linked_as(ids, address).await? {
            Some(id) => {
                let name = calendars
                    .iter()
                    .find(|c| c.id == id)
                    .map_or("", |c| c.name.as_str());
                Err(format!("That calendar is already linked, as “{name}”."))
            }
            None => Ok(()),
        }
    }

    /// Use another address for the calendar `id` (the old one was reset).
    async fn replace_address(
        &self,
        id: &str,
        pasted: &str,
        now: DateTime<Utc>,
    ) -> Result<(AppSettings, LinkedCalendar), String> {
        let _op = self.op.lock().await;
        let (calendars, local_only) = self.calendars().await?;
        if local_only {
            return Err(LOCAL_ONLY.to_string());
        }
        let mut calendar = find(&calendars, id)?.clone();
        let address = SecretAddress::parse(pasted).map_err(|e| e.to_string())?;
        let others: Vec<_> = calendars.iter().filter(|c| c.id != id).cloned().collect();
        self.not_linked(&others, &address).await?;
        let checked = self
            .feeds
            .check(&address)
            .await
            .map_err(|e| e.to_string())?;
        self.feeds.keep(id, &address, checked, now).await?;
        calendar.host = address.host().to_string();
        let (id, host) = (id.to_string(), calendar.host.clone());
        let settings = self
            .save(move |list| {
                find_mut(list, &id)?.host = host;
                Ok(())
            })
            .await?;
        Ok((settings, calendar))
    }

    async fn change(&self, id: &str, edit: CalendarEdit) -> Result<AppSettings, String> {
        let _op = self.op.lock().await;
        let name = clean_name(&edit.name).ok_or("Give the calendar a name.")?;
        if edit
            .remind_minutes
            .is_some_and(|minutes| !REMINDERS.contains(&minutes))
        {
            return Err("Choose one of the listed reminders.".into());
        }
        let id = id.to_string();
        self.save(move |list| {
            let calendar = find_mut(list, &id)?;
            calendar.name = name;
            calendar.colour = edit.colour;
            calendar.remind_minutes = edit.remind_minutes;
            Ok(())
        })
        .await
    }

    async fn remove(&self, id: &str) -> Result<(AppSettings, LinkedCalendar), String> {
        let _op = self.op.lock().await;
        let calendar = find(&self.calendars().await?.0, id)?.clone();
        // The address first: a calendar still listed can be removed again, an address
        // without its calendar could not.
        self.feeds.forget(id).await?;
        let gone = id.to_string();
        let settings = self
            .save(move |list| {
                list.retain(|c| c.id != gone);
                Ok(())
            })
            .await?;
        Ok((settings, calendar))
    }

    /// Fetch every calendar `wanted` whose copy is older than `patience`. True when one was
    /// asked for.
    async fn refresh(
        &self,
        patience: Duration,
        now: DateTime<Utc>,
        wanted: impl Fn(&LinkedCalendar) -> bool,
    ) -> Result<bool, String> {
        let (calendars, local_only) = self.calendars().await?;
        if local_only {
            return Ok(false);
        }
        let mut asked = false;
        for calendar in calendars.iter().filter(|c| wanted(c)) {
            let held = self.feeds.refresh(&calendar.id, patience, now).await;
            asked |= held.freshness.tried == Some(now);
        }
        Ok(asked)
    }

    /// The linked events from `first` to `last`, local days, from the copies held.
    pub async fn agenda(&self, first: NaiveDate, last: NaiveDate) -> Result<Agenda, String> {
        let last = last.min(first + Duration::days(MAX_DAYS));
        let (from, to) = agenda::days(first, last, &Local);
        self.between(from, to, |_| true).await
    }

    async fn between(
        &self,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
        wanted: impl Fn(&LinkedCalendar) -> bool,
    ) -> Result<Agenda, String> {
        let mut all = Agenda {
            events: Vec::new(),
            complete: true,
        };
        for calendar in self.calendars().await?.0.into_iter().filter(|c| wanted(c)) {
            let held = self.feeds.held(&calendar.id).await.calendar;
            let (events, complete) = tokio::task::spawn_blocking(move || {
                let window = expand(&held, from, to, &Local);
                let events: Vec<LinkedEvent> = window
                    .occurrences
                    .iter()
                    .map(|o| LinkedEvent {
                        calendar_id: calendar.id.clone(),
                        calendar: calendar.name.clone(),
                        colour: calendar.colour,
                        event: agenda::local(o, &Local),
                        span: (o.start.instant(&Local), o.end.instant(&Local)),
                    })
                    .collect();
                (events, window.complete)
            })
            .await
            .map_err(|e| e.to_string())?;
            all.events.extend(events);
            all.complete &= complete;
        }
        all.events.sort_by_key(|e| e.span);
        Ok(all)
    }

    /// The reminders to show now, and when to look again. `None` when no calendar has any.
    async fn reminders(
        &self,
        now: DateTime<Utc>,
    ) -> Result<(Vec<Ring>, Option<DateTime<Utc>>), String> {
        let calendars = self.calendars().await?.0;
        let ahead = |id: &str| {
            calendars
                .iter()
                .find(|c| c.id == id)
                .and_then(|c| c.remind_minutes)
                .map(|minutes| Duration::minutes(minutes.into()))
        };
        if !calendars.iter().any(|c| c.remind_minutes.is_some()) {
            return Ok((Vec::new(), None));
        }
        let mut next = now + REMINDER_REFRESH;
        let until = next + Duration::minutes(REMINDERS[REMINDERS.len() - 1].into());
        let agenda = self
            .between(now - LATE_REMINDER, until, |c| c.remind_minutes.is_some())
            .await?;
        let mut rung = self.rung().await;
        let before = rung.clone();
        rung.retain(|r| r.start > now - Duration::days(1));
        let mut rings = Vec::new();
        for item in agenda.events.iter().filter(|e| !e.event.all_day) {
            let Some(ahead) = ahead(&item.calendar_id) else {
                continue;
            };
            let start = item.span.0;
            if start + LATE_REMINDER <= now {
                continue;
            }
            let at = start - ahead;
            if at > now {
                next = next.min(at);
                continue;
            }
            let this = Rung {
                calendar: item.calendar_id.clone(),
                event: item.event.id.clone(),
                start,
            };
            if !rung.contains(&this) {
                rung.push(this);
                rings.push(Ring {
                    title: item.event.title.clone(),
                    calendar: item.calendar.clone(),
                    start,
                });
            }
        }
        if rung != before {
            self.keep_rung(rung).await?;
        }
        Ok((rings, Some(next)))
    }

    fn rung_file(&self) -> PathBuf {
        self.data_dir
            .join("linked_calendars")
            .join("reminders.json")
    }

    async fn rung(&self) -> Vec<Rung> {
        let known = self.rung.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Some(rung) = known {
            return rung;
        }
        let file = self.rung_file();
        tokio::task::spawn_blocking(move || {
            std::fs::read(file)
                .ok()
                .and_then(|text| serde_json::from_slice(&text).ok())
                .unwrap_or_default()
        })
        .await
        .unwrap_or_default()
    }

    /// Written before the reminders are shown: a crash then loses one, never repeats it.
    async fn keep_rung(&self, rung: Vec<Rung>) -> Result<(), String> {
        let file = self.rung_file();
        let text = serde_json::to_vec(&rung).map_err(|e| e.to_string())?;
        *self.rung.lock().unwrap_or_else(|e| e.into_inner()) = Some(rung);
        tokio::task::spawn_blocking(move || {
            if let Some(dir) = file.parent() {
                std::fs::create_dir_all(dir)?;
            }
            crate::durable_file::write_atomic(&file, &text)
        })
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())
    }

    /// The agenda for the assistant, after a short wait for newer copies.
    pub async fn agenda_for_assistant(
        self: Arc<Self>,
        first: NaiveDate,
        last: NaiveDate,
    ) -> Result<(CalendarStatus, Agenda), String> {
        let service = self.clone();
        let fetch =
            tokio::spawn(async move { service.refresh(PATIENCE, Utc::now(), |_| true).await });
        // Late or failed, the copies held answer, and the status says how old they are.
        let _ = tokio::time::timeout(ASSISTANT_WAIT, fetch).await;
        Ok((self.status().await?, self.agenda(first, last).await?))
    }
}

const LOCAL_ONLY: &str = "Local-only mode is on, and a calendar link needs the internet. Turn it off in Settings → Privacy.";

fn find<'a>(calendars: &'a [LinkedCalendar], id: &str) -> Result<&'a LinkedCalendar, String> {
    calendars
        .iter()
        .find(|c| c.id == id)
        .ok_or_else(|| GONE.to_string())
}

fn find_mut<'a>(
    calendars: &'a mut [LinkedCalendar],
    id: &str,
) -> Result<&'a mut LinkedCalendar, String> {
    calendars
        .iter_mut()
        .find(|c| c.id == id)
        .ok_or_else(|| GONE.to_string())
}

const GONE: &str = "That calendar is no longer linked.";

/// What a reminder's notification is about: the event. A click opens the
/// calendar on its day.
fn ring_about(ring: &Ring) -> crate::notifications::About {
    let day = ring.start.with_timezone(&Local).format("%Y-%m-%d");
    crate::notifications::About::new(
        format!(
            "linked:{}:{}:{}",
            ring.calendar,
            ring.start.timestamp(),
            ring.title
        ),
        crate::notifications::Open::link(shodh_rag::inbox::InboxLink::new(
            "tasks",
            Some(serde_json::json!({ "kind": "calendar", "date": day.to_string() })),
        )),
    )
}

/// What a reminder says under the event's title: "09:30 · Work".
fn ring_body(ring: &Ring) -> String {
    format!(
        "{} · {}",
        ring.start.with_timezone(&Local).format("%H:%M"),
        ring.calendar
    )
}

// ── In the app ──────────────────────────────────────────────────────

/// Managed state.
pub struct LinkedCalendars(Arc<Service>);

impl LinkedCalendars {
    pub fn new(data_dir: &Path) -> Self {
        Self(Arc::new(Service::new(data_dir)))
    }
}

pub fn service(app: &AppHandle) -> Option<Arc<Service>> {
    app.try_state::<LinkedCalendars>()
        .map(|state| state.0.clone())
}

async fn emit_status(app: &AppHandle, service: &Service) {
    match service.status().await {
        Ok(status) => {
            if let Err(e) = app.emit(CALENDAR_STATUS_EVENT, status) {
                tracing::warn!("Failed to emit {CALENDAR_STATUS_EVENT}: {e}");
            }
        }
        Err(e) => {
            tracing::warn!(target: "shodh::calendar", error = %e, "the calendars' status could not be read")
        }
    }
}

/// Local-only mode or a calendar changed: open windows show it.
pub fn settings_changed(app: &AppHandle, _settings: &AppSettings) {
    if let Some(service) = service(app) {
        let app = app.clone();
        tauri::async_runtime::spawn(async move { emit_status(&app, &service).await });
    }
}

/// The reminders of linked calendars ([`SystemWork::LinkedCalendars`]).
pub async fn system_plan(app: &AppHandle) -> WorkDone {
    let Some(service) = service(app) else {
        return WorkDone::nothing(None);
    };
    let now = Utc::now();
    let has_reminder = |c: &LinkedCalendar| c.remind_minutes.is_some();
    match service.refresh(REMINDER_REFRESH, now, has_reminder).await {
        Ok(true) => emit_status(app, &service).await,
        Ok(false) => {}
        Err(e) => {
            tracing::warn!(target: "shodh::calendar", error = %e, "linked calendars could not be refreshed")
        }
    }
    match service.reminders(Utc::now()).await {
        Ok((rings, next)) if rings.is_empty() => WorkDone::nothing(next),
        Ok((rings, next)) => {
            for ring in &rings {
                crate::notifications::notify(
                    app,
                    crate::notifications::Category::Reminders,
                    ring_about(ring),
                    ring.title.clone(),
                    ring_body(ring),
                );
            }
            WorkDone::did(format!("{} shown", rings.len()), next)
        }
        Err(e) => {
            tracing::warn!(target: "shodh::calendar", error = %e, "linked calendars' reminders could not be planned");
            WorkDone::nothing(Some(now + REMINDER_REFRESH))
        }
    }
}

/// The linked events from `first` to `last` for the notices, after a short wait for copies
/// no older than an hour; the ids of the calendars; and whether they can be fetched again.
pub async fn for_notices(
    app: &AppHandle,
    first: NaiveDate,
    last: NaiveDate,
    now: DateTime<Utc>,
) -> Result<(Vec<LinkedEvent>, Vec<String>, bool), String> {
    let Some(service) = service(app) else {
        return Ok((Vec::new(), Vec::new(), false));
    };
    let (calendars, local_only) = service.calendars().await?;
    if calendars.is_empty() {
        return Ok((Vec::new(), Vec::new(), false));
    }
    let ids = calendars.into_iter().map(|c| c.id).collect();
    let (fetcher, window) = (service.clone(), app.clone());
    let fetch = tokio::spawn(async move {
        match fetcher.refresh(REMINDER_REFRESH, now, |_| true).await {
            Ok(true) => emit_status(&window, &fetcher).await,
            Ok(false) => {}
            Err(e) => {
                tracing::warn!(target: "shodh::calendar", error = %e, "linked calendars could not be refreshed")
            }
        }
    });
    // Late or failed, the copies held answer.
    let _ = tokio::time::timeout(ASSISTANT_WAIT, fetch).await;
    let events = service.agenda(first, last).await?.events;
    Ok((events, ids, !local_only))
}

/// After a change: windows, the reminders and the status hear of it.
async fn changed(
    app: &AppHandle,
    service: &Service,
    settings: &AppSettings,
) -> Result<CalendarStatus, String> {
    broadcast(app, settings);
    crate::engine_commands::due_now(app, SystemWork::LinkedCalendars);
    service.status().await
}

#[tauri::command]
pub async fn linked_calendars_status(
    state: State<'_, LinkedCalendars>,
) -> Result<CalendarStatus, String> {
    state.0.status().await
}

/// Link the calendar at the pasted private address.
#[tauri::command]
pub async fn linked_calendars_add(
    app: AppHandle,
    state: State<'_, LinkedCalendars>,
    audit: State<'_, AuditState>,
    address: String,
) -> Result<CalendarStatus, String> {
    let (settings, calendar) = state.0.add(&address, Utc::now()).await?;
    audit_change(
        &audit,
        "calendar_link",
        json!({ "name": calendar.name, "host": calendar.host }),
    );
    changed(&app, &state.0, &settings).await
}

#[tauri::command]
pub async fn linked_calendars_replace_address(
    app: AppHandle,
    state: State<'_, LinkedCalendars>,
    audit: State<'_, AuditState>,
    id: String,
    address: String,
) -> Result<CalendarStatus, String> {
    let (settings, calendar) = state.0.replace_address(&id, &address, Utc::now()).await?;
    audit_change(
        &audit,
        "calendar_address",
        json!({ "name": calendar.name, "host": calendar.host }),
    );
    changed(&app, &state.0, &settings).await
}

#[tauri::command]
pub async fn linked_calendars_change(
    app: AppHandle,
    state: State<'_, LinkedCalendars>,
    audit: State<'_, AuditState>,
    id: String,
    edit: CalendarEdit,
) -> Result<CalendarStatus, String> {
    let settings = state.0.change(&id, edit).await?;
    let calendar = find(&settings.connectors.calendar.calendars, &id)?;
    audit_change(
        &audit,
        "calendar_change",
        json!({ "name": calendar.name, "remindMinutes": calendar.remind_minutes }),
    );
    changed(&app, &state.0, &settings).await
}

/// Unlink a calendar: its address and its copy are deleted from this computer.
#[tauri::command]
pub async fn linked_calendars_remove(
    app: AppHandle,
    state: State<'_, LinkedCalendars>,
    audit: State<'_, AuditState>,
    id: String,
) -> Result<CalendarStatus, String> {
    let (settings, calendar) = state.0.remove(&id).await?;
    audit_change(&audit, "calendar_unlink", json!({ "name": calendar.name }));
    changed(&app, &state.0, &settings).await
}

/// Fetch every calendar now.
#[tauri::command]
pub async fn linked_calendars_refresh(
    app: AppHandle,
    state: State<'_, LinkedCalendars>,
) -> Result<CalendarStatus, String> {
    if state.0.calendars().await?.1 {
        return Err(LOCAL_ONLY.to_string());
    }
    state
        .0
        .refresh(BUTTON_PATIENCE, Utc::now(), |_| true)
        .await?;
    emit_status(&app, &state.0).await;
    crate::notices::look_soon(&app);
    state.0.status().await
}

/// The linked events of the days on screen (`YYYY-MM-DD`, both included), at once from the
/// copies held. Old copies are fetched in the background; the status event says when newer
/// ones are there.
#[tauri::command]
pub async fn linked_calendar_events(
    app: AppHandle,
    state: State<'_, LinkedCalendars>,
    from: NaiveDate,
    to: NaiveDate,
) -> Result<Agenda, String> {
    let agenda = state.0.agenda(from, to).await?;
    let service = state.0.clone();
    tauri::async_runtime::spawn(async move {
        match service.refresh(PATIENCE, Utc::now(), |_| true).await {
            Ok(true) => {
                emit_status(&app, &service).await;
                crate::notices::look_soon(&app);
            }
            Ok(false) => {}
            Err(e) => {
                tracing::warn!(target: "shodh::calendar", error = %e, "linked calendars could not be refreshed")
            }
        }
    });
    Ok(agenda)
}

#[cfg(test)]
pub mod testing {
    use std::collections::HashMap;

    use super::*;

    /// Addresses in memory: tests never touch the system's password store.
    #[derive(Default)]
    pub struct Memory(Mutex<HashMap<String, String>>);

    impl Secrets for Memory {
        fn load(&self, id: &str) -> Result<Option<String>, String> {
            Ok(self
                .0
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(id)
                .cloned())
        }
        fn store(&self, id: &str, address: &str) -> Result<(), String> {
            self.0
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(id.into(), address.into());
            Ok(())
        }
        fn remove(&self, id: &str) -> Result<(), String> {
            self.0.lock().unwrap_or_else(|e| e.into_inner()).remove(id);
            Ok(())
        }
    }

    pub fn service(data_dir: &Path) -> Service {
        let feeds = Feeds::new(
            &data_dir.join("linked_calendars"),
            Arc::new(Memory::default()),
        );
        Service::with_feeds(data_dir, feeds)
    }

    /// Link a calendar as an earlier session of the app left it: on the list, with a copy
    /// fetched just now, so nothing asks the internet for it.
    pub fn link(data_dir: &Path, name: &str, remind_minutes: Option<u16>, events: &str) -> String {
        let id = uuid::Uuid::new_v4().to_string();
        let dir = data_dir.join("linked_calendars");
        std::fs::create_dir_all(&dir).unwrap();
        let text = format!("BEGIN:VCALENDAR\nVERSION:2.0\n{events}\nEND:VCALENDAR\n");
        std::fs::write(dir.join(format!("{id}.ics")), text.replace('\n', "\r\n")).unwrap();
        let now = Utc::now();
        std::fs::write(
            dir.join(format!("{id}.json")),
            json!({ "updated": now, "tried": now }).to_string(),
        )
        .unwrap();
        let calendar = LinkedCalendar {
            id: id.clone(),
            name: name.into(),
            colour: Colour::Blue,
            host: "calendar.example".into(),
            remind_minutes,
        };
        SettingsStore::in_dir(data_dir)
            .update(|s| {
                s.connectors.calendar.calendars.push(calendar);
                Ok(())
            })
            .unwrap();
        id
    }
}

#[cfg(test)]
mod tests {
    use super::testing::{link, service};
    use super::*;

    fn at(text: &str) -> DateTime<Utc> {
        text.parse().unwrap()
    }

    const TWO: &str = "BEGIN:VEVENT\nUID:a\nDTSTART:20260601T090000Z\nDTEND:20260601T100000Z\nRRULE:FREQ=DAILY;COUNT=3\nSUMMARY:Stand-up\nEND:VEVENT\nBEGIN:VEVENT\nUID:b\nDTSTART;VALUE=DATE:20260601\nSUMMARY:Holiday\nEND:VEVENT";

    #[tokio::test]
    async fn a_reminder_rings_once_even_after_a_restart_and_late_ones_only_briefly() {
        let dir = tempfile::tempdir().unwrap();
        link(dir.path(), "Quiet", None, TWO);
        let quiet = service(dir.path());
        assert_eq!(
            quiet.reminders(at("2026-06-01T08:55:00Z")).await.unwrap(),
            (vec![], None),
            "off until turned on, and never due again"
        );

        link(dir.path(), "Work", Some(10), TWO);
        let service_1 = service(dir.path());
        let (rings, next) = service_1
            .reminders(at("2026-06-01T08:30:00Z"))
            .await
            .unwrap();
        assert!(rings.is_empty());
        assert_eq!(next, Some(at("2026-06-01T08:50:00Z")));

        let (rings, _) = service_1
            .reminders(at("2026-06-01T08:50:00Z"))
            .await
            .unwrap();
        assert_eq!(
            rings.len(),
            1,
            "one calendar has reminders, all-day events none"
        );
        assert_eq!(
            (rings[0].title.as_str(), rings[0].calendar.as_str()),
            ("Stand-up", "Work")
        );
        for again in [&service_1, &service(dir.path())] {
            let (rings, _) = again.reminders(at("2026-06-01T08:51:00Z")).await.unwrap();
            assert!(rings.is_empty());
        }

        // The computer slept through the reminder of the second day, then of the third.
        let late = service_1.reminders(at("2026-06-02T09:05:00Z")).await;
        assert_eq!(late.unwrap().0.len(), 1);
        let too_late = service_1.reminders(at("2026-06-03T09:10:00Z")).await;
        assert!(too_late.unwrap().0.is_empty());
    }

    #[tokio::test]
    async fn the_page_and_the_settings_file_never_hold_the_address() {
        let dir = tempfile::tempdir().unwrap();
        let id = link(dir.path(), "Work", None, TWO);
        let service = service(dir.path());
        let edit = CalendarEdit {
            name: "  Team   calendar ".into(),
            colour: Colour::Rose,
            remind_minutes: Some(15),
        };
        service.change(&id, edit).await.unwrap();
        let bad = CalendarEdit {
            name: "x".into(),
            colour: Colour::Rose,
            remind_minutes: Some(7),
        };
        assert!(service.change(&id, bad).await.is_err());
        let status = serde_json::to_value(service.status().await.unwrap()).unwrap();
        let calendar = &status["calendars"][0];
        assert_eq!(calendar["name"], "Team calendar");
        assert_eq!(calendar["remindMinutes"], 15);
        assert!(calendar["updated"].is_string() && calendar["problem"].is_null());
        let mut keys: Vec<_> = calendar.as_object().unwrap().keys().cloned().collect();
        keys.sort();
        assert_eq!(
            keys,
            [
                "colour",
                "host",
                "id",
                "name",
                "problem",
                "remindMinutes",
                "unread",
                "updated"
            ]
        );

        service.remove(&id).await.unwrap();
        assert!(service.status().await.unwrap().calendars.is_empty());
        assert!(service
            .change(
                &id,
                CalendarEdit {
                    name: "x".into(),
                    colour: Colour::Blue,
                    remind_minutes: None,
                }
            )
            .await
            .is_err());
        assert!(!dir
            .path()
            .join("linked_calendars")
            .join(format!("{id}.ics"))
            .exists());
    }

    #[tokio::test]
    async fn local_only_mode_keeps_the_copy_and_fetches_nothing() {
        let dir = tempfile::tempdir().unwrap();
        link(dir.path(), "Work", None, TWO);
        SettingsStore::in_dir(dir.path())
            .update(|s| {
                s.policy.local_only = true;
                Ok(())
            })
            .unwrap();
        let service = service(dir.path());
        let secret = "https://calendar.example/ical/s3cret/basic.ics";
        let refused = service.add(secret, Utc::now()).await.unwrap_err();
        assert_eq!(refused, LOCAL_ONLY);
        assert!(!service
            .refresh(Duration::zero(), Utc::now(), |_| true)
            .await
            .unwrap());
        let day = |d| NaiveDate::from_ymd_opt(2026, 6, d).unwrap();
        let agenda = service.agenda(day(1), day(3)).await.unwrap();
        assert_eq!(agenda.events.len(), 4);
        assert!(service.status().await.unwrap().local_only);
    }

    #[tokio::test]
    async fn a_wrong_paste_is_refused_without_repeating_it() {
        let dir = tempfile::tempdir().unwrap();
        let service = service(dir.path());
        for pasted in [
            "http://calendar.example/ical/s3cret/basic.ics",
            "https://calendar.google.com/calendar/u/0/r?cid=s3cret",
            "s3cret",
        ] {
            let error = service.add(pasted, Utc::now()).await.unwrap_err();
            assert!(!error.contains("s3cret"), "{error}");
        }
        assert!(service.status().await.unwrap().calendars.is_empty());
    }
}
