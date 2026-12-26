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
//! - **Code finds.** No model is asked, and everything works with none installed.

mod candidate;
pub mod commands;
mod store;

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Local, TimeDelta, Utc};
use serde_json::json;
use shodh_rag::audit::AuditKey;
use shodh_rag::engine::runner::Engine;
use shodh_rag::engine::store::parse_instant;
use shodh_rag::inbox::{InboxItem, InboxKind, InboxLink, InboxStatus};
use tauri::AppHandle;

use crate::app_settings::{NoticePrefs, SettingsStore};
use crate::notifications::Category;
use crate::system_jobs::{SystemWork, WorkDone};
use candidate::{Candidate, EvidenceKind, Facts};
use store::{LocalDay, Notice, NoticeStore, Offered};

/// How long after the window is up a search warm-up may still start before the notices
/// take it that none will.
const WARM_UP_GRACE: Duration = Duration::from_secs(30);
/// How long after a look that failed the next one is.
const RETRY_MINUTES: i64 = 15;

/// What the notices need of the app.
pub(crate) trait NoticeHost: Send + Sync {
    /// The user's switches; `None` when the settings cannot be read, and nothing is said.
    fn prefs(&self) -> Option<NoticePrefs>;
    fn notify(&self, category: Category, title: &str, body: String);
    /// What the Inbox shows of the notices changed.
    fn changed(&self);
}

/// The app.
pub(crate) struct AppHost {
    pub app: AppHandle,
}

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
        self.stored(|store, now| store.next_end(now)).await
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
        let day = event
            .at
            .as_deref()
            .and_then(parse_instant)
            .map(|at| at.with_timezone(&Local).format("%Y-%m-%d").to_string());
        Some(InboxLink::new(
            "tasks",
            Some(json!({ "kind": "calendar", "eventId": event.id, "date": day })),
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
