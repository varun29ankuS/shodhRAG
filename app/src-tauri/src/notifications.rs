//! Desktop notifications: the one service every part of the app uses to tell
//! the user something while Shodh is not in front.
//!
//! **Categories** ([`Category`]), each switched in Settings → Notifications
//! ([`NotificationPrefs`], user-only):
//! - reminders: a task reminder rang, or reminders were missed while Shodh
//!   was closed;
//! - needs you: the assistant waits for an approval; memory suggestions are
//!   a separate switch inside it, off by default;
//! - work finished: an answer, a folder's indexing or sync, a result
//!   extraction, an evidence table's fill or a Slack channel's first backfill
//!   finished;
//! - problems: indexing or a sync failed, a background model call for the
//!   app's own work failed (learning memories), a data file had to be
//!   restored or reset, or the Slack connector needs the user (see
//!   [`crate::connectors::slack_notices`]).
//!
//! **When**: only while the main window is not focused, minimised or hidden
//! in the tray ([`should_alert`]). While the user looks at the window, the
//! in-app toasts, banners and the Inbox already say it; a desktop
//! notification on top would be a second alert for the same thing.
//!
//! **Inbox**: reminders, approvals, memory suggestions and indexing results
//! already have Inbox items, which stay the lasting record (posted by their
//! senders as before). Finished answers and result extractions get none: the
//! conversation and the paper show them, and an item per answer would bury
//! the items that wait for the user. Problems of data files and of learning
//! are shown in the window (store notices, the memory page) instead.
//!
//! **Rate**: work-finished notifications are at most one a minute
//! ([`WorkBatch`]): the first is shown at once, what finishes in the next
//! minute is shown together at its end ("3 folders finished indexing"), so
//! one source is never announced twice within a minute. A problem from the
//! same source is shown at most once in [`PROBLEM_COOLDOWN`].
//!
//! **Text**: a short title and a body naming what it is about (a task, a
//! folder, a paper, a conversation title) and counts; never document text,
//! answer text, memory text or error messages, which can quote either.
//!
//! **Clicks**: a sender says what a notification is about ([`About`]): a
//! stable subject, where a click leads and which buttons it has. A click
//! brings the window forward, also from the tray, and opens what the Inbox
//! item's Open would. A reminder has Done and Snooze; what waits for approval
//! has only Review, which opens it. Nothing is approved, sent, paid or
//! deleted from a notification. The rules are in [`center`].
//!
//! **Withdrawing**: a newer notification of a subject replaces the older one,
//! and [`withdraw`] takes it back once it was handled (the Inbox item went,
//! the task was done, the conversation goes on). All are taken back when
//! Shodh quits ([`shutdown`]): only the running program knows what a click is
//! about, and the Inbox keeps what still waits.
//!
//! **Delivery** ([`Deliver`]), decided once per run by [`open_outlet`]:
//! - Windows ([`win_toast`]): toasts with buttons; clicks also reach Shodh
//!   from the notification centre. Only the installed app: one run from a
//!   build folder has no identity the system knows.
//! - macOS ([`mac_center`]): UNUserNotificationCenter with buttons, for an
//!   app bundle the system lets use it.
//! - Linux ([`linux_bus`]): `org.freedesktop.Notifications`, with buttons
//!   and clicks only where the desktop says it has them.
//! - Anything else, and a separate profile on Windows and macOS (one identity
//!   there is one app to the system, so two would answer each other's
//!   clicks): [`Plain`], title and body only through
//!   tauri-plugin-notification. A click does not reach Shodh and no button is
//!   shown.
//!
//! A toast the system blocks is not seen by the app, so Settings says when
//! the system reports them off ([`notification_status`]), and has a test
//! button and a link to the system's settings. Do Not Disturb and Focus are
//! the system's: Shodh hands every notification over and never works around
//! them.
//!
//! **Any later sender** calls [`notify`] with a category, what it is about, a
//! title and a body; the gating above applies.

mod center;
#[cfg(target_os = "linux")]
mod linux_bus;
#[cfg(target_os = "macos")]
mod mac_center;
#[cfg(any(windows, test))]
mod toast_xml;
#[cfg(windows)]
mod win_toast;

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::json;
use shodh_rag::audit::{AuditEventType, AuditRecord};
use shodh_rag::harness::{AgentEvent, RunStatus};
use shodh_rag::inbox::{InboxKind, InboxLink, InboxStatus, NewInboxItem};
use shodh_rag::indexing::IndexingResult;
use shodh_rag::research::tables::fill::{LimitWindow, MODEL_TIMEOUT, SEARCH_FAILED};
use shodh_rag::research::tables::jobs::{
    JobOutcome, PauseReason, FILL_PANICKED, MAX_FAILING_PAPERS,
};
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_notification::NotificationExt;
use tauri_plugin_opener::OpenerExt;

use crate::app_settings::{broadcast, AppSettings, NotificationPrefs, SettingsStore};
use crate::audit_commands::AuditState;
use crate::conversation_commands::ConversationStore;

pub use center::{About, Action, Offer, Open};
use center::{Center, Effect, Ticket};

/// What a notification is about; each has its switch in Settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Category {
    Reminders,
    NeedsYou,
    /// Part of "needs you", with its own switch.
    MemorySuggestions,
    WorkFinished,
    Problems,
}

impl Category {
    pub fn as_str(self) -> &'static str {
        match self {
            Category::Reminders => "reminders",
            Category::NeedsYou => "needs_you",
            Category::MemorySuggestions => "memory_suggestions",
            Category::WorkFinished => "work_finished",
            Category::Problems => "problems",
        }
    }
}

/// Whether the user's settings allow `category`.
pub fn allows(prefs: &NotificationPrefs, category: Category) -> bool {
    match category {
        Category::Reminders => prefs.reminders,
        Category::NeedsYou => prefs.needs_you,
        Category::MemorySuggestions => prefs.needs_you && prefs.memory_suggestions,
        Category::WorkFinished => prefs.work_finished,
        Category::Problems => prefs.problems,
    }
}

/// Where the main window is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowState {
    /// Shown and focused: the user is looking at Shodh.
    Focused,
    /// Shown, behind another window.
    Unfocused,
    /// Minimised, hidden in the tray, or not open.
    Hidden,
}

/// Whether a notification of `category` is shown now.
pub fn should_alert(prefs: &NotificationPrefs, category: Category, window: WindowState) -> bool {
    allows(prefs, category) && window != WindowState::Focused
}

/// The main window's state. A state that cannot be read counts as not
/// focused: a notification too many is better than a reminder missed.
fn window_state(app: &AppHandle) -> WindowState {
    let Some(window) = crate::background::main_window(app) else {
        return WindowState::Hidden;
    };
    let visible = window.is_visible().unwrap_or(false);
    let minimized = window.is_minimized().unwrap_or(false);
    if !visible || minimized {
        return WindowState::Hidden;
    }
    if window.is_focused().unwrap_or(false) {
        WindowState::Focused
    } else {
        WindowState::Unfocused
    }
}

/// Whether the user has Shodh's main window in front of them.
pub(crate) fn in_front(app: &AppHandle) -> bool {
    matches!(window_state(app), WindowState::Focused)
}

/// Longest body text taken from a name or label.
const MAX_NAME_CHARS: usize = 80;

/// `text` on one line, at most [`MAX_NAME_CHARS`] characters.
pub fn one_line(text: &str) -> String {
    let joined = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if joined.chars().count() <= MAX_NAME_CHARS {
        return joined;
    }
    let cut: String = joined.chars().take(MAX_NAME_CHARS - 1).collect();
    format!("{}…", cut.trim_end())
}

/// A notification's text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub title: String,
    pub body: String,
}

// ── Work finished: one a minute, batched ─────────────────────────

/// How long after a work-finished notification the next one waits; what
/// finishes meanwhile is shown together.
pub const WORK_WINDOW: Duration = Duration::from_secs(60);

/// What kind of work finished (for the batched text).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkKind {
    /// A folder was indexed or synced.
    Indexing,
    /// Results were extracted from a paper.
    Results,
    /// An answer finished (or stopped with an error).
    Answer,
    /// An evidence table was filled.
    Tables,
    /// A Slack channel's first backfill finished.
    SlackChannel,
}

impl WorkKind {
    fn counted(self, n: usize) -> String {
        match (self, n) {
            (WorkKind::Indexing, 1) => "1 folder finished indexing".to_string(),
            (WorkKind::Indexing, n) => format!("{n} folders finished indexing"),
            (WorkKind::Results, 1) => "Results extracted from 1 paper".to_string(),
            (WorkKind::Results, n) => format!("Results extracted from {n} papers"),
            (WorkKind::Answer, 1) => "1 answer finished".to_string(),
            (WorkKind::Answer, n) => format!("{n} answers finished"),
            (WorkKind::Tables, 1) => "1 table filled".to_string(),
            (WorkKind::Tables, n) => format!("{n} tables filled"),
            (WorkKind::SlackChannel, 1) => "1 Slack channel indexed".to_string(),
            (WorkKind::SlackChannel, n) => format!("{n} Slack channels indexed"),
        }
    }
}

/// One piece of finished work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkDone {
    /// What finished (an Inbox id, a paper, a conversation): within a batch
    /// only its latest outcome is kept.
    pub source: String,
    pub kind: WorkKind,
    /// Shown when it is the only one.
    pub notice: Notice,
    /// Names it in a batch ("Papers is indexed").
    pub summary: String,
    /// Where a click leads.
    pub open: Open,
}

/// What to do with finished work now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkDecision {
    /// Show this now.
    Show(Notice),
    /// Held for the batch; `flush_in` is set when the caller must flush the
    /// batch after that long (once per batch).
    Hold { flush_in: Option<Duration> },
}

/// The batch shown at the end of a window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Flushed {
    pub about: About,
    pub notice: Notice,
    /// The work it names; their own older notifications are out of date.
    pub sources: Vec<String>,
}

/// Subject of a batch of finished work: a newer batch replaces the older.
const BATCH_SUBJECT: &str = "work:batch";

/// The pacing of work-finished notifications. Shows happen only when no
/// notification was shown in the last [`WORK_WINDOW`] (at once) or at the
/// end of a window (the batch), so two are never less than a window apart
/// and one source is never announced twice within a minute.
#[derive(Debug, Default)]
pub struct WorkBatch {
    window_until: Option<Instant>,
    pending: Vec<WorkDone>,
}

impl WorkBatch {
    pub fn add(&mut self, now: Instant, done: WorkDone) -> WorkDecision {
        let open = self.window_until.is_some_and(|until| now < until);
        // A batch waiting for its flush keeps collecting even if its window
        // just ended, so it is shown once, after the flush.
        if !open && self.pending.is_empty() {
            self.window_until = Some(now + WORK_WINDOW);
            return WorkDecision::Show(done.notice);
        }
        let first = self.pending.is_empty();
        match self.pending.iter_mut().find(|p| p.source == done.source) {
            Some(existing) => *existing = done,
            None => self.pending.push(done),
        }
        let flush_in = first.then(|| {
            self.window_until
                .map_or(Duration::ZERO, |until| until.saturating_duration_since(now))
        });
        WorkDecision::Hold { flush_in }
    }

    /// The batch to show at the end of the window, if anything waits. A new
    /// window starts with it.
    pub fn flush(&mut self, now: Instant) -> Option<Flushed> {
        if self.pending.is_empty() {
            return None;
        }
        let items = std::mem::take(&mut self.pending);
        self.window_until = Some(now + WORK_WINDOW);
        let sources: Vec<String> = items.iter().map(|item| item.source.clone()).collect();
        let about = match items.as_slice() {
            [one] => About::new(one.source.clone(), one.open.clone()),
            many => About::new(BATCH_SUBJECT, Open::shared(many.iter().map(|i| &i.open))),
        };
        Some(Flushed {
            about,
            notice: batch_notice(items),
            sources,
        })
    }

    /// `source` was handled before its batch was shown: it is not named in it.
    pub fn withdraw(&mut self, source: &str) {
        self.pending.retain(|item| item.source != source);
    }
}

/// Most names listed in a batch's body.
const MAX_BATCH_NAMES: usize = 3;

fn batch_notice(mut items: Vec<WorkDone>) -> Notice {
    if items.len() == 1 {
        return items.remove(0).notice;
    }
    let kinds: Vec<WorkKind> = items.iter().fold(Vec::new(), |mut kinds, item| {
        if !kinds.contains(&item.kind) {
            kinds.push(item.kind);
        }
        kinds
    });
    let title = match kinds.as_slice() {
        [kind] => kind.counted(items.len()),
        _ => kinds
            .iter()
            .map(|kind| kind.counted(items.iter().filter(|i| i.kind == *kind).count()))
            .collect::<Vec<_>>()
            .join(", "),
    };
    let mut names: Vec<String> = items
        .iter()
        .take(MAX_BATCH_NAMES)
        .map(|i| i.summary.clone())
        .collect();
    if items.len() > MAX_BATCH_NAMES {
        names.push(format!("{} more", items.len() - MAX_BATCH_NAMES));
    }
    Notice {
        title,
        body: names.join(" · "),
    }
}

// ── Problems: once per source in a while ─────────────────────────

/// A problem from the same source is shown at most once in this long (a
/// provider that is down would otherwise fail every turn's learning).
pub const PROBLEM_COOLDOWN: Duration = Duration::from_secs(10 * 60);

/// When each source last showed a problem.
#[derive(Debug, Default)]
pub struct ProblemGate {
    last: HashMap<String, Instant>,
}

impl ProblemGate {
    /// Whether a problem from `source` may be shown at `now` (recorded when so).
    pub fn admit(&mut self, now: Instant, source: &str) -> bool {
        self.last
            .retain(|_, at| now.saturating_duration_since(*at) < PROBLEM_COOLDOWN);
        if self.last.contains_key(source) {
            return false;
        }
        self.last.insert(source.to_string(), now);
        true
    }
}

// ── State and delivery ───────────────────────────────────────────

/// Emitted (no payload) when a click asks the window to show something; the
/// page takes it with [`take_notification_open`].
pub const NOTIFICATION_OPEN_EVENT: &str = "notification-open";

/// Managed state: the settings (kept here, so a sender never reads the
/// settings file, which can be locked by the code that reports a problem),
/// the pacing, and what is shown.
pub struct NotificationState {
    prefs: Mutex<NotificationPrefs>,
    work: Mutex<WorkBatch>,
    problems: Mutex<ProblemGate>,
    indexing: Mutex<IndexingMemory>,
    center: Mutex<Center>,
    /// Held while the system is asked to show or take back a notification, so
    /// one that is withdrawn while it is being shown is taken back after.
    sending: Mutex<()>,
    outlet: OnceLock<Box<dyn Deliver + Send + Sync>>,
    /// What the last click asked the page to show, until the page takes it.
    opened: Mutex<Option<Open>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

impl NotificationState {
    pub fn new(prefs: NotificationPrefs) -> Self {
        Self {
            prefs: Mutex::new(prefs),
            work: Mutex::new(WorkBatch::default()),
            problems: Mutex::new(ProblemGate::default()),
            indexing: Mutex::new(IndexingMemory::default()),
            center: Mutex::new(Center::new(uuid::Uuid::new_v4().to_string())),
            sending: Mutex::new(()),
            outlet: OnceLock::new(),
            opened: Mutex::new(None),
        }
    }

    /// Where notifications go, opened on first use. May wait for the system:
    /// never on the main thread.
    fn outlet(&self, app: &AppHandle) -> &(dyn Deliver + Send + Sync) {
        self.outlet.get_or_init(|| open_outlet(app)).as_ref()
    }

    /// State with the saved settings of `data_dir` (the defaults when they
    /// cannot be read).
    pub fn load(data_dir: &std::path::Path) -> Self {
        let prefs = match SettingsStore::in_dir(data_dir).load() {
            Ok(settings) => settings.notifications,
            Err(e) => {
                tracing::warn!(target: "shodh::notify", error = %e, "settings unreadable; default notification settings apply");
                NotificationPrefs::default()
            }
        };
        Self::new(prefs)
    }

    pub fn prefs(&self) -> NotificationPrefs {
        *self.prefs.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn set_prefs(&self, prefs: NotificationPrefs) {
        *self.prefs.lock().unwrap_or_else(|e| e.into_inner()) = prefs;
    }
}

/// The settings changed (called by [`crate::app_settings::broadcast`]).
pub fn settings_changed(app: &AppHandle, prefs: &NotificationPrefs) {
    if let Some(state) = app.try_state::<NotificationState>() {
        state.set_prefs(*prefs);
    }
}

/// One notification as the system is asked to show it.
#[derive(Debug, Clone, Copy)]
pub struct Toast<'a> {
    /// Names it to the system: the same key replaces the notification shown.
    pub key: &'a str,
    pub title: &'a str,
    pub body: &'a str,
    /// Empty unless [`Deliver::buttons`].
    pub actions: &'a [Action],
}

/// Whether the system shows Shodh's notifications, as far as it says.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
// No Linux desktop says whether the user turned them off.
#[cfg_attr(target_os = "linux", allow(dead_code))]
pub enum Allowed {
    On,
    Off,
    #[default]
    Unknown,
}

/// Where notifications go: the system's notification centre, or a recorder
/// in tests.
pub trait Deliver {
    fn show(&self, toast: &Toast<'_>) -> Result<(), String>;

    /// Whether a button works here now. Without it none is shown.
    fn buttons(&self) -> bool {
        false
    }

    /// Takes back the notifications of `keys`, where the system can.
    fn withdraw(&self, _keys: &[String]) {}

    fn allowed(&self) -> Allowed {
        Allowed::Unknown
    }
}

/// Title and body only, through tauri-plugin-notification. The plugin hands
/// the notification to the system on a background task and drops that task's
/// result: only a failure it reports synchronously is seen.
struct Plain(AppHandle);

impl Deliver for Plain {
    fn show(&self, toast: &Toast<'_>) -> Result<(), String> {
        self.0
            .notification()
            .builder()
            .title(toast.title)
            .body(toast.body)
            .show()
            .map_err(|e| e.to_string())
    }
}

/// The best this system offers this build (see the module docs).
#[cfg(windows)]
fn open_outlet(app: &AppHandle) -> Box<dyn Deliver + Send + Sync> {
    if !crate::profile::active().is_separate() && win_toast::installed() {
        match win_toast::Toasts::start(app) {
            Ok(toasts) => return Box::new(toasts),
            Err(e) => {
                tracing::warn!(target: "shodh::notify", error = %e, "clicks on notifications cannot reach Shodh; they show text only")
            }
        }
    }
    Box::new(Plain(app.clone()))
}

#[cfg(target_os = "macos")]
fn open_outlet(app: &AppHandle) -> Box<dyn Deliver + Send + Sync> {
    if !crate::profile::active().is_separate() && mac_center::bundled(&app.config().identifier) {
        return Box::new(mac_center::Banners::start(app));
    }
    Box::new(Plain(app.clone()))
}

#[cfg(target_os = "linux")]
fn open_outlet(app: &AppHandle) -> Box<dyn Deliver + Send + Sync> {
    Box::new(linux_bus::Bus::new(app))
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
fn open_outlet(app: &AppHandle) -> Box<dyn Deliver + Send + Sync> {
    Box::new(Plain(app.clone()))
}

/// Shows `notice` through `sink` unless `ticket` was given up meanwhile; the
/// buttons only where they work. A failure is logged at warn and returned.
fn deliver(
    center: &Mutex<Center>,
    sink: &dyn Deliver,
    label: &str,
    ticket: Ticket,
    mut about: About,
    notice: &Notice,
) -> Result<(), String> {
    if !sink.buttons() {
        about.offer = Offer::Nothing;
    }
    let actions = about.offer.actions();
    let Some(key) = lock(center).admit(ticket, about) else {
        return Ok(());
    };
    sink.show(&Toast {
        key: &key,
        title: &notice.title,
        body: &notice.body,
        actions,
    })
    .map_err(|e| {
        lock(center).gone(&key);
        tracing::warn!(target: "shodh::notify", category = label, error = %e, "desktop notification not shown");
        e
    })
}

/// [`deliver`] to the desktop.
fn hand_over(
    app: &AppHandle,
    state: &NotificationState,
    ticket: Ticket,
    label: &str,
    about: About,
    notice: &Notice,
) -> Result<(), String> {
    let outlet = state.outlet(app);
    let _sending = lock(&state.sending);
    deliver(&state.center, outlet, label, ticket, about, notice)
}

/// Runs `job` off the async runtime's workers and off the caller's locks:
/// reading the window's state waits for the main thread, which may itself
/// wait for a lock the caller holds (a data file reporting a problem).
fn in_background(app: &AppHandle, job: impl FnOnce(&AppHandle) + Send + 'static) {
    let app = app.clone();
    tauri::async_runtime::spawn_blocking(move || job(&app));
}

/// Runs `job` for a notification about `subject` [`in_background`]. Its place
/// is taken now, so one withdrawn or asked for again meanwhile is not shown.
fn send_later(
    app: &AppHandle,
    subject: &str,
    job: impl FnOnce(&AppHandle, &NotificationState, Ticket) + Send + 'static,
) {
    let Some(state) = app.try_state::<NotificationState>() else {
        tracing::debug!(target: "shodh::notify", "notifications not ready; not shown");
        return;
    };
    let ticket = lock(&state.center).ticket(subject);
    in_background(app, move |app| {
        let state = app.state::<NotificationState>();
        job(app, &state, ticket);
        lock(&state.center).forget(ticket);
    });
}

/// Opens the way to the system's notifications, and there takes back what a
/// run that crashed left. Call once, after [`NotificationState`] is managed.
pub fn start(app: &AppHandle) {
    in_background(app, |app| {
        app.state::<NotificationState>().outlet(app);
    });
}

/// Longest wait for the system to take the notifications back when Shodh quits.
const WITHDRAW_WAIT: Duration = Duration::from_secs(1);

/// Shodh quits: takes back every notification it shows, and shows no more.
pub fn shutdown(app: &AppHandle) {
    let Some(state) = app.try_state::<NotificationState>() else {
        return;
    };
    let keys = lock(&state.center).close();
    if keys.is_empty() {
        return;
    }
    let app = app.clone();
    let (done, waiting) = std::sync::mpsc::channel();
    // On a thread of its own: the system may take its time, and quitting does not wait.
    let spawned = std::thread::Builder::new()
        .name("notifications-end".to_string())
        .spawn(move || {
            let state = app.state::<NotificationState>();
            let _sending = lock(&state.sending);
            if let Some(outlet) = state.outlet.get() {
                outlet.withdraw(&keys);
            }
            // Nobody listens any more after the wait.
            let _ = done.send(());
        });
    if spawned.is_err() || waiting.recv_timeout(WITHDRAW_WAIT).is_err() {
        tracing::warn!(target: "shodh::notify", "some notifications may stay after quitting");
    }
}

/// `subject` was handled or is out of date: its notification is taken back,
/// or not shown if it was still on its way.
pub fn withdraw(app: &AppHandle, subject: &str) {
    let Some(state) = app.try_state::<NotificationState>() else {
        return;
    };
    lock(&state.work).withdraw(subject);
    let key = lock(&state.center).withdraw(subject);
    take_back(app, key.into_iter().collect());
}

/// [`withdraw`] for every subject that starts with `prefix`.
pub fn withdraw_prefixed(app: &AppHandle, prefix: &str) {
    let Some(state) = app.try_state::<NotificationState>() else {
        return;
    };
    let keys = lock(&state.center).withdraw_prefixed(prefix);
    take_back(app, keys);
}

fn take_back(app: &AppHandle, mut keys: Vec<String>) {
    if keys.is_empty() {
        return;
    }
    in_background(app, move |app| {
        let state = app.state::<NotificationState>();
        let _sending = lock(&state.sending);
        {
            // Shown again meanwhile: that one stays.
            let center = lock(&state.center);
            keys.retain(|key| !center.is_live(key));
        }
        if let Some(outlet) = state.outlet.get() {
            outlet.withdraw(&keys);
        }
    });
}

/// The notification `key` was not shown after all.
#[cfg(target_os = "macos")]
fn closed(app: &AppHandle, key: &str) {
    if let Some(state) = app.try_state::<NotificationState>() {
        lock(&state.center).gone(key);
    }
}

/// Runs `show` if the notification `key` is still wanted: macOS can wait for
/// the user's permission before it answers.
#[cfg(target_os = "macos")]
fn if_wanted(app: &AppHandle, key: &str, show: impl FnOnce()) {
    let Some(state) = app.try_state::<NotificationState>() else {
        return;
    };
    let _sending = lock(&state.sending);
    let wanted = lock(&state.center).is_live(key);
    if wanted {
        show();
    }
}

/// The user clicked a notification: `text` is what the system handed back
/// ([`center::payload`]), which any program could send. Returns at once.
fn pressed(app: &AppHandle, text: &str) {
    let text = text.to_string();
    in_background(app, move |app| {
        let Some(state) = app.try_state::<NotificationState>() else {
            return;
        };
        let effect = lock(&state.center).press(&text);
        match effect {
            Some(effect) => carry_out(app, effect),
            None => {
                tracing::warn!(target: "shodh::notify", "a click Shodh does not know was ignored")
            }
        }
    });
}

fn carry_out(app: &AppHandle, effect: Effect) {
    let (task_id, answer, open) = match effect {
        Effect::Open(open) => return show(app, open),
        Effect::Done { task_id, open } => (task_id, crate::reminders::Answer::Done, open),
        Effect::Snooze { task_id, open } => (task_id, crate::reminders::Answer::Snooze, open),
    };
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        if let Err(e) = crate::reminders::answer(&app, &task_id, answer).await {
            // The reminder still waits: the task is shown, where it can be answered.
            tracing::warn!(target: "shodh::notify", error = %e, "a reminder could not be answered from its notification");
            show(&app, open);
        }
    });
}

/// Brings the window forward and has the page show `open`.
fn show(app: &AppHandle, open: Open) {
    crate::background::show_main(app);
    if open == Open::Window {
        return;
    }
    if let Some(state) = app.try_state::<NotificationState>() {
        *lock(&state.opened) = Some(open);
    }
    if let Err(e) = app.emit(NOTIFICATION_OPEN_EVENT, ()) {
        tracing::warn!(target: "shodh::notify", error = %e, "the window was not told what to open");
    }
}

/// Shows `title` / `body` as a notification of `category` if the user's
/// settings allow it and the main window is not focused; otherwise an older
/// one about the same thing is out of date and goes. The entry point for
/// every sender; returns at once.
pub fn notify(
    app: &AppHandle,
    category: Category,
    about: About,
    title: impl Into<String>,
    body: impl Into<String>,
) {
    let notice = Notice {
        title: title.into(),
        body: body.into(),
    };
    let subject = about.subject.clone();
    send_later(app, &subject, move |app, state, ticket| {
        if should_alert(&state.prefs(), category, window_state(app)) {
            let _ = hand_over(app, state, ticket, category.as_str(), about, &notice);
        } else {
            withdraw(app, &about.subject);
        }
    });
}

/// A problem from `source` (a folder, a store, the learner): shown as
/// [`Category::Problems`], at most once per [`PROBLEM_COOLDOWN`] per source.
pub fn problem(
    app: &AppHandle,
    source: impl Into<String>,
    about: About,
    title: impl Into<String>,
    body: impl Into<String>,
) {
    let source = source.into();
    let notice = Notice {
        title: title.into(),
        body: body.into(),
    };
    let subject = about.subject.clone();
    send_later(app, &subject, move |app, state, ticket| {
        if !should_alert(&state.prefs(), Category::Problems, window_state(app)) {
            return;
        }
        if lock(&state.problems).admit(Instant::now(), &source) {
            let _ = hand_over(
                app,
                state,
                ticket,
                Category::Problems.as_str(),
                about,
                &notice,
            );
        }
    });
}

/// Finished work: shown as [`Category::WorkFinished`], paced by [`WorkBatch`].
pub fn work_finished(app: &AppHandle, done: WorkDone) {
    let source = done.source.clone();
    send_later(app, &source, move |app, state, ticket| {
        submit_work(app, state, ticket, done)
    });
}

fn submit_work(app: &AppHandle, state: &NotificationState, ticket: Ticket, done: WorkDone) {
    if !should_alert(&state.prefs(), Category::WorkFinished, window_state(app)) {
        withdraw(app, &done.source);
        return;
    }
    let about = About::new(done.source.clone(), done.open.clone());
    let decision = lock(&state.work).add(Instant::now(), done);
    match decision {
        WorkDecision::Show(notice) => {
            let _ = hand_over(
                app,
                state,
                ticket,
                Category::WorkFinished.as_str(),
                about,
                &notice,
            );
        }
        WorkDecision::Hold {
            flush_in: Some(delay),
        } => {
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(delay).await;
                in_background(&app, flush_work);
            });
        }
        WorkDecision::Hold { flush_in: None } => {}
    }
}

/// End of a batch window: shows the batch unless the user is back at the
/// window (or turned these off), when the window and the Inbox show it.
fn flush_work(app: &AppHandle) {
    let Some(state) = app.try_state::<NotificationState>() else {
        return;
    };
    let window = window_state(app);
    let batch = lock(&state.work).flush(Instant::now());
    let Some(Flushed {
        about,
        notice,
        sources,
    }) = batch
    else {
        return;
    };
    if !should_alert(&state.prefs(), Category::WorkFinished, window) {
        return;
    }
    for source in sources.iter().filter(|source| **source != about.subject) {
        withdraw(app, source);
    }
    let ticket = lock(&state.center).ticket(&about.subject);
    let _ = hand_over(
        app,
        &state,
        ticket,
        Category::WorkFinished.as_str(),
        about,
        &notice,
    );
}

/// A notice about the app itself that belongs to no category (where the
/// window went when it was closed to the tray): shown once, as asked. A click
/// brings the window back.
pub fn app_notice(app: &AppHandle, title: &str, body: &str) {
    let notice = Notice {
        title: title.to_string(),
        body: body.to_string(),
    };
    let about = About::new("app:notice", Open::Window);
    let subject = about.subject.clone();
    send_later(app, &subject, move |app, state, ticket| {
        let _ = hand_over(app, state, ticket, "app", about, &notice);
    });
}

// ── Senders' outcomes ────────────────────────────────────────────

/// What an Inbox item that was just posted announces, if anything, before
/// [`IndexingMemory`] decides whether it is routine. Only a folder's indexing
/// or sync that ended: done is finished work, failed a problem. A failure's
/// body names the folder (`data.folder` of a sync's item) and never uses the
/// item's detail, which can carry an error message; an item without a folder
/// name (indexing the user started) is named by its title, which the app
/// writes from the folder's name.
pub fn inbox_outcome(item: &NewInboxItem) -> Option<Outcome> {
    if item.kind != InboxKind::Indexing {
        return None;
    }
    match item.status {
        InboxStatus::Done => {
            let summary = one_line(&item.title);
            let body = match item.detail.as_deref().map(str::trim) {
                Some(detail) if !detail.is_empty() => {
                    format!("{summary} · {}", one_line(detail))
                }
                _ => summary.clone(),
            };
            Some(Outcome::Finished(WorkDone {
                source: item.id.clone(),
                kind: WorkKind::Indexing,
                notice: Notice {
                    title: "Indexing finished".to_string(),
                    body,
                },
                summary,
                open: Open::of_item(item),
            }))
        }
        InboxStatus::Failed => {
            let folder = item
                .data
                .get("folder")
                .and_then(|f| f.as_str())
                .map(one_line)
                .filter(|f| !f.is_empty());
            let outright = item.data.get("failure").and_then(|f| f.as_str()) == Some("sync");
            let body = match (folder, outright) {
                (Some(folder), true) => {
                    format!("{folder} could not be synced. The Inbox has the details.")
                }
                (Some(folder), false) => {
                    format!("{folder}: some files could not be read. The Inbox has the details.")
                }
                (None, _) => format!("{}. The Inbox has the details.", one_line(&item.title)),
            };
            Some(Outcome::Problem {
                source: item.id.clone(),
                notice: Notice {
                    title: "Indexing problem".to_string(),
                    body,
                },
                // Where its text says the details are.
                open: Open::Inbox,
            })
        }
        InboxStatus::Working | InboxStatus::NeedsYou => None,
    }
}

/// Whether an Inbox item is a routine watcher sync (`data.announce: false`).
fn is_routine(item: &NewInboxItem) -> bool {
    item.data.get("announce").and_then(|a| a.as_bool()) == Some(false)
}

/// Whether an Inbox item has nothing to tell, not even as a first sync
/// (`data.quiet: true`): a sync that only chunked files again for this
/// build's chunker and had no file newly fail (failures it lists failed
/// before), or indexing its source's removal cut short.
fn is_quiet(item: &NewInboxItem) -> bool {
    item.data.get("quiet").and_then(|q| q.as_bool()) == Some(true)
}

/// What the folders' indexing told the user so far, so routine syncs stay
/// quiet. A quiet item ([`is_quiet`]) is never announced; other indexing
/// the user started is always announced. A watcher sync is
/// announced only while it is the first sync after the folder started to be
/// watched ([`first_sync`]); after that its successes are silent (the Inbox
/// has them) and its failure is announced only when the folder's previous
/// outcome was not already a failure ([`ProblemGate`] stays a backstop).
#[derive(Debug, Default)]
pub struct IndexingMemory {
    first_syncs: HashSet<String>,
    failed: HashSet<String>,
}

impl IndexingMemory {
    /// The first sync of the folder with Inbox id `key` is running.
    pub fn begin_first_sync(&mut self, key: &str) {
        self.first_syncs.insert(key.to_string());
    }

    /// That first sync ended.
    pub fn end_first_sync(&mut self, key: &str) {
        self.first_syncs.remove(key);
    }

    /// What `item` announces, remembering its outcome.
    pub fn outcome(&mut self, item: &NewInboxItem) -> Option<Outcome> {
        let outcome = inbox_outcome(item)?;
        let failed = item.status == InboxStatus::Failed;
        // A quiet item told the user nothing: a quiet success clears the
        // folder's failure, a quiet failure does not count as announced.
        if is_quiet(item) {
            if !failed {
                self.failed.remove(&item.id);
            }
            return None;
        }
        let was_failed = if failed {
            !self.failed.insert(item.id.clone())
        } else {
            self.failed.remove(&item.id);
            false
        };
        let routine = is_routine(item) && !self.first_syncs.contains(&item.id);
        match (routine, failed) {
            (false, _) => Some(outcome),
            (true, true) if !was_failed => Some(outcome),
            (true, _) => None,
        }
    }
}

/// Marks the first sync of the folder source `source_id` after it started to
/// be watched (it was added, or Shodh started): its outcome is announced like
/// indexing the user started. Ends when the guard is dropped.
pub fn first_sync(app: &AppHandle, source_id: &str) -> FirstSync {
    let key = format!("indexing:{source_id}");
    if let Some(state) = app.try_state::<NotificationState>() {
        state
            .indexing
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .begin_first_sync(&key);
    }
    FirstSync {
        app: app.clone(),
        key,
    }
}

/// See [`first_sync`].
pub struct FirstSync {
    app: AppHandle,
    key: String,
}

impl Drop for FirstSync {
    fn drop(&mut self) {
        if let Some(state) = self.app.try_state::<NotificationState>() {
            state
                .indexing
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .end_first_sync(&self.key);
        }
    }
}

/// What a file the assistant indexed during an answer announces: only a
/// failure. The answer's own notification covers the file; a folder index the
/// assistant starts runs on after the answer and uses
/// [`indexing_result_outcome`] instead.
pub fn agent_indexing_outcome(
    source: String,
    path: &str,
    result: &Result<IndexingResult, String>,
) -> Option<Outcome> {
    match indexing_result_outcome(source, path, result) {
        problem @ Outcome::Problem { .. } => Some(problem),
        Outcome::Finished(_) => None,
    }
}

/// What a folder index the assistant started announces when it ends
/// ([`indexing_result_outcome`]): nothing when its source was removed
/// (`removed`), which cut the run short or refused it: the user removed the
/// folder.
pub fn agent_run_outcome(
    removed: bool,
    source: String,
    folder: &str,
    result: &Result<IndexingResult, String>,
) -> Option<Outcome> {
    (!removed).then(|| indexing_result_outcome(source, folder, result))
}

/// What indexing outside the Inbox announces (it has no Inbox item):
/// `source` keys it, `path` is the folder or file, named by its last part.
pub fn indexing_result_outcome(
    source: String,
    path: &str,
    result: &Result<IndexingResult, String>,
) -> Outcome {
    let name = std::path::Path::new(path)
        .file_name()
        .map(|n| one_line(&n.to_string_lossy()))
        .unwrap_or_else(|| one_line(path));
    let open = indexed_link(&source, path);
    match result {
        Ok(done) if done.stopped => Outcome::Finished(WorkDone {
            source,
            kind: WorkKind::Indexing,
            notice: Notice {
                title: "Indexing cancelled".to_string(),
                body: format!(
                    "{name} · {} indexed before it stopped",
                    match done.files_processed {
                        1 => "1 file".to_string(),
                        n => format!("{n} files"),
                    }
                ),
            },
            summary: name,
            open,
        }),
        Ok(done) if done.failures.is_empty() => {
            let count = match done.files_processed {
                1 => "1 file indexed".to_string(),
                n => format!("{n} files indexed"),
            };
            Outcome::Finished(WorkDone {
                source,
                kind: WorkKind::Indexing,
                notice: Notice {
                    title: "Indexing finished".to_string(),
                    body: format!("{name} · {count}"),
                },
                summary: name,
                open,
            })
        }
        Ok(done) => Outcome::Problem {
            source,
            notice: Notice {
                title: "Indexing problem".to_string(),
                body: format!(
                    "{name}: {} indexed, {} could not be read.",
                    done.files_processed,
                    done.failures.len()
                ),
            },
            open,
        },
        Err(_) => Outcome::Problem {
            source,
            notice: Notice {
                title: "Indexing problem".to_string(),
                body: format!("{name} was not indexed."),
            },
            open,
        },
    }
}

/// Where indexing outside the Inbox leads: a folder source to its place in the
/// Library (as its sync's Inbox item does), a file to itself.
fn indexed_link(source: &str, path: &str) -> Open {
    Open::link(match source.strip_prefix("indexing:") {
        Some(id) => InboxLink::new("library", Some(json!({ "kind": "source", "sourceId": id }))),
        None => crate::inbox_commands::document_link(path),
    })
}

/// What a sender's result announces.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Finished(WorkDone),
    Problem {
        source: String,
        notice: Notice,
        open: Open,
    },
}

/// Announces `outcome`.
pub fn announce(app: &AppHandle, outcome: Outcome) {
    match outcome {
        Outcome::Finished(done) => work_finished(app, done),
        Outcome::Problem {
            source,
            notice,
            open,
        } => {
            let about = About::new(source.clone(), open);
            problem(app, source, about, notice.title, notice.body)
        }
    }
}

/// Called by [`crate::inbox_commands::post`] for every item it saves.
pub fn on_inbox_item(app: &AppHandle, item: &NewInboxItem) {
    if item.kind != InboxKind::Indexing {
        return;
    }
    let Some(state) = app.try_state::<NotificationState>() else {
        return;
    };
    let outcome = state
        .indexing
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .outcome(item);
    if let Some(outcome) = outcome {
        announce(app, outcome);
    }
}

/// What a finished run of a conversation announces: its title names it
/// (`None`: not saved yet). An aborted run was stopped by the user.
pub fn answer_outcome(
    conversation_id: &str,
    status: RunStatus,
    title: Option<&str>,
) -> Option<WorkDone> {
    let name = title
        .map(one_line)
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| "Your question".to_string());
    let (heading, body) = match status {
        RunStatus::Completed => ("Answer ready", name.clone()),
        RunStatus::Error => (
            "The answer stopped with an error",
            format!("{name} · open it in Shodh to try again"),
        ),
        RunStatus::Aborted => return None,
    };
    Some(WorkDone {
        source: answer_subject(conversation_id),
        kind: WorkKind::Answer,
        notice: Notice {
            title: heading.to_string(),
            body,
        },
        summary: name,
        open: Open::link(crate::inbox_commands::conversation_link(conversation_id)),
    })
}

fn answer_subject(conversation_id: &str) -> String {
    format!("answer:{conversation_id}")
}

/// The assistant works on `conversation_id` again: its last answer is no news.
pub fn answer_started(app: &AppHandle, conversation_id: &str) {
    withdraw(app, &answer_subject(conversation_id));
}

/// A run of a main conversation (not a side thread) finished.
pub fn answer_finished(app: &AppHandle, conversation_id: &str, event: &AgentEvent) {
    let AgentEvent::RunFinished { status, .. } = event else {
        return;
    };
    if *status == RunStatus::Aborted {
        return;
    }
    let status = *status;
    let conversation_id = conversation_id.to_string();
    let subject = answer_subject(&conversation_id);
    send_later(app, &subject, move |app, state, ticket| {
        // Checked before reading the conversations, which is only needed for
        // a notification that will be shown.
        if !should_alert(&state.prefs(), Category::WorkFinished, window_state(app)) {
            return;
        }
        let title = conversation_title(app, &conversation_id);
        if let Some(done) = answer_outcome(&conversation_id, status, title.as_deref()) {
            submit_work(app, state, ticket, done);
        }
    });
}

/// The assistant of `conversation_id` waits for the approval with Inbox id
/// `approval_id`. Named by the conversation's title, never by the action's
/// label, which the model writes and which can quote a command line or a
/// file's text. Its button only opens the conversation: approving takes a
/// click where all of it is shown.
pub fn approval_requested(app: &AppHandle, conversation_id: &str, approval_id: &str) {
    let conversation_id = conversation_id.to_string();
    let about = About::new(
        approval_id,
        Open::link(crate::inbox_commands::conversation_link(&conversation_id)),
    )
    .offering(Offer::Review);
    send_later(app, approval_id, move |app, state, ticket| {
        if !should_alert(&state.prefs(), Category::NeedsYou, window_state(app)) {
            return;
        }
        let title = conversation_title(app, &conversation_id);
        let _ = hand_over(
            app,
            state,
            ticket,
            Category::NeedsYou.as_str(),
            about,
            &approval_notice(title.as_deref()),
        );
    });
}

/// The text of an approval request in the conversation titled `title`.
pub fn approval_notice(title: Option<&str>) -> Notice {
    let body = match title.map(one_line).filter(|t| !t.is_empty()) {
        Some(title) => format!("{title} · an action waits for Approve or Deny"),
        None => "An action waits for Approve or Deny.".to_string(),
    };
    Notice {
        title: "Shodh needs your approval".to_string(),
        body,
    }
}

fn conversation_title(app: &AppHandle, conversation_id: &str) -> Option<String> {
    let dir = crate::profile::app_data_dir(app).ok()?;
    match ConversationStore::in_dir(&dir).load() {
        Ok(conversations) => conversations
            .into_iter()
            .find(|c| c.id == conversation_id)
            .map(|c| c.title),
        Err(e) => {
            tracing::debug!(target: "shodh::notify", error = %e, "conversation title not read");
            None
        }
    }
}

/// What a result extraction announces: done, with counts, or failed.
pub fn results_outcome(file_path: &str, file_name: &str, added: Option<usize>) -> Outcome {
    let name = one_line(file_name);
    let source = format!("results:{file_path}");
    let open = Open::link(crate::inbox_commands::document_link(file_path));
    match added {
        Some(added) => Outcome::Finished(WorkDone {
            source,
            kind: WorkKind::Results,
            notice: Notice {
                title: "Results extracted".to_string(),
                body: match added {
                    0 => format!("{name} · no new results"),
                    1 => format!("{name} · 1 new result"),
                    n => format!("{name} · {n} new results"),
                },
            },
            summary: name,
            open,
        }),
        None => Outcome::Problem {
            source,
            notice: Notice {
                title: "Results were not extracted".to_string(),
                body: format!("{name}. Open the paper in Shodh to see why."),
            },
            open,
        },
    }
}

/// What the end of an evidence table fill's run announces.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TableNotice {
    /// The table is filled ([`Category::WorkFinished`]).
    Finished(WorkDone),
    /// The fill waits for the user, or for a long time ([`Category::NeedsYou`]).
    NeedsYou(Notice),
    /// The fill stopped for good ([`Category::Problems`]).
    Problem { source: String, notice: Notice },
}

/// The end of a fill's run, as far as the user is told.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TableRunEnd<'a> {
    pub outcome: &'a JobOutcome,
    /// The kind of limit of a quota pause (see `RunReport::quota_window`).
    pub quota_window: Option<LimitWindow>,
    /// The job's `last_error` (a code; for a search failure with its detail).
    pub last_error: Option<&'a str>,
    /// The day's cap of table calls.
    pub cap: usize,
    /// Papers the run took up, and of them those skipped as not indexed yet.
    pub papers: usize,
    pub not_indexed: usize,
    /// Model calls the run made.
    pub calls: usize,
    /// The user's Fill started the run (the app shows its state already).
    pub by_user: bool,
}

/// The key of a notice shown at most once per UTC day across all tables: the day's cap of
/// table calls, and the provider's daily quota. Other notices have none.
pub fn once_a_day_key(end: &TableRunEnd<'_>) -> Option<&'static str> {
    match end.outcome {
        JobOutcome::Paused {
            reason: PauseReason::DailyCap,
            until: Some(_),
        } => Some("daily_cap"),
        JobOutcome::Paused {
            reason: PauseReason::Quota,
            until: Some(_),
        } if end.quota_window == Some(LimitWindow::Daily) => Some("daily_quota"),
        _ => None,
    }
}

/// The notices already shown today, by key ([`once_a_day_key`]).
#[derive(Debug, Default)]
pub struct OncePerDay {
    seen: HashSet<(&'static str, chrono::NaiveDate)>,
}

impl OncePerDay {
    /// Whether the notice `key` may be shown on `day` (it is then counted as shown).
    pub fn admit(&mut self, key: &'static str, day: chrono::NaiveDate) -> bool {
        self.seen.retain(|(_, seen)| *seen >= day);
        self.seen.insert((key, day))
    }
}

/// What the end of a table fill's run announces, if anything. Only what needs the user,
/// or costs the rest of the day, is told: the table filled; the fill failed; a pause that
/// waits for the user (`until: None`: the key was refused, papers kept failing, the
/// provider kept refusing); a pause for the day's cap of table calls or for the
/// provider's daily quota. A short wait that resumes on its own (a rate limit, an
/// unreachable model, a busy database), a cancel (the user's own, or a table deleted) and
/// a run that did not start announce nothing. Times are shown at `offset` (the local
/// time). The body names the table and never quotes an error message.
pub fn table_outcome(
    table_id: &str,
    table_name: &str,
    end: TableRunEnd<'_>,
    offset: chrono::FixedOffset,
) -> Option<TableNotice> {
    let name = {
        let name = one_line(table_name);
        if name.is_empty() {
            "Your table".to_string()
        } else {
            name
        }
    };
    let source = format!("table:{table_id}");
    let at = |until: &chrono::DateTime<chrono::Utc>| {
        until.with_timezone(&offset).format("%H:%M").to_string()
    };
    let paused = |body: String| {
        Some(TableNotice::NeedsYou(Notice {
            title: "Table fill paused".to_string(),
            body,
        }))
    };
    match end.outcome {
        JobOutcome::Done if end.not_indexed > 0 => {
            let filled = end.papers.saturating_sub(end.not_indexed);
            Some(TableNotice::NeedsYou(Notice {
                title: "Table filled in part".to_string(),
                body: format!(
                    "{name}: filled {filled} of {} papers; {} not indexed yet. Fill again once they are indexed.",
                    end.papers, end.not_indexed
                ),
            }))
        }
        JobOutcome::Done => Some(TableNotice::Finished(WorkDone {
            source,
            kind: WorkKind::Tables,
            notice: Notice {
                title: "Table filled".to_string(),
                body: name.clone(),
            },
            summary: name,
            open: Open::link(InboxLink::new("workspaces", None)),
        })),
        JobOutcome::Failed { error } => {
            let body = if error.starts_with(SEARCH_FAILED) {
                format!(
                    "{name}: its papers could not be searched. Check the search models in Settings, then fill again."
                )
            } else if error.starts_with(FILL_PANICKED) {
                format!("{name}: the fill failed twice. Open the table to start it again.")
            } else {
                format!("{name}: the fill stopped with an error. Open the table to see why.")
            };
            Some(TableNotice::Problem {
                source,
                notice: Notice {
                    title: "Table fill stopped".to_string(),
                    body,
                },
            })
        }
        JobOutcome::Paused {
            reason,
            until: None,
        } => paused(match reason {
            PauseReason::Auth => format!(
                "{name}: the provider refused the API key. Check it in Settings → Model, then press Fill."
            ),
            PauseReason::Failing if end.last_error == Some(MODEL_TIMEOUT) => format!(
                "{name}: the model could not be reached for a while. Press Fill to try again."
            ),
            PauseReason::Failing => format!(
                "{name}: the model failed on {MAX_FAILING_PAPERS} papers in a row. Check the model in Settings → Model, then press Fill."
            ),
            PauseReason::ModelUnavailable => match end.last_error {
                Some("refused_reasoning") => format!(
                    "{name}: the chosen model always reasons at length, which tables cannot use. Choose another model in Settings → Model; filling goes on then."
                ),
                Some("local_only") => format!(
                    "{name}: Local-only mode is on, so tables need a local model. Choose one in Settings → Model; filling goes on then."
                ),
                Some("no_key") => format!(
                    "{name}: the model's provider needs an API key. Add it in Settings → Model; filling goes on then."
                ),
                _ => format!(
                    "{name}: no model is set for tables. Choose one in Settings → Model; filling goes on then."
                ),
            },
            _ => format!(
                "{name}: the provider kept refusing requests. Press Fill to try again later."
            ),
        }),
        // The user pressed Fill with the day's calls used up: the app shows it.
        JobOutcome::Paused {
            reason: PauseReason::DailyCap,
            until: Some(_),
        } if end.by_user && end.calls == 0 => None,
        JobOutcome::Paused {
            reason: PauseReason::DailyCap,
            until: Some(until),
        } => paused(format!(
            "{name}: tables reached today's limit of {} calls. Filling goes on at {}.",
            end.cap,
            at(until)
        )),
        JobOutcome::Paused {
            reason: PauseReason::Quota,
            until: Some(until),
        } if end.quota_window == Some(LimitWindow::Daily) => paused(format!(
            "{name}: the provider's daily limit is used up. Filling goes on at {}.",
            at(until)
        )),
        JobOutcome::Paused { .. }
        | JobOutcome::Cancelled
        | JobOutcome::Lost
        | JobOutcome::NotClaimed { .. } => None,
    }
}

/// The tables of the workspace `workspace_id`.
fn tables_link(workspace_id: &str) -> Open {
    Open::link(InboxLink::new(
        "workspaces",
        Some(json!({ "kind": "workspace", "workspaceId": workspace_id, "tab": "tables" })),
    ))
}

fn table_subject(table_id: &str) -> String {
    format!("table:{table_id}")
}

/// The user started table `table_id`'s fill again or cancelled it: what was
/// told about it is out of date.
pub fn table_answered(app: &AppHandle, table_id: &str) {
    withdraw(app, &table_subject(table_id));
}

/// Announces the end of a run of table `table_id`'s fill ([`table_outcome`]);
/// a click shows the tables of its workspace.
pub fn announce_table(app: &AppHandle, table_id: &str, workspace_id: &str, notice: TableNotice) {
    let about = About::new(table_subject(table_id), tables_link(workspace_id));
    match notice {
        TableNotice::Finished(done) => work_finished(
            app,
            WorkDone {
                open: about.open,
                ..done
            },
        ),
        TableNotice::NeedsYou(notice) => {
            notify(app, Category::NeedsYou, about, notice.title, notice.body)
        }
        TableNotice::Problem { source, notice } => {
            problem(app, source, about, notice.title, notice.body)
        }
    }
}

const SUGGESTIONS_SUBJECT: &str = "memory:suggestions";

/// No memory suggestion waits any more.
pub fn memory_suggestions_answered(app: &AppHandle) {
    withdraw(app, SUGGESTIONS_SUBJECT);
}

/// `waiting` new memory suggestions wait for the user.
pub fn memory_suggestions(app: &AppHandle, waiting: usize) {
    if waiting == 0 {
        return;
    }
    let body = if waiting == 1 {
        "1 new suggestion waits for you in the Inbox.".to_string()
    } else {
        format!("{waiting} new suggestions wait for you in the Inbox.")
    };
    notify(
        app,
        Category::MemorySuggestions,
        About::new(SUGGESTIONS_SUBJECT, Open::Inbox),
        "Memory suggestions",
        body,
    );
}

/// The learning model could not be used for the app's own work (learning
/// from a conversation, or the daily consolidation of memories).
pub fn learning_failed(app: &AppHandle) {
    problem(
        app,
        "memory-learning",
        About::new(
            "memory-learning",
            Open::Link {
                link: InboxLink::new("settings", None),
                kind: Some(InboxKind::Memory),
            },
        ),
        "Learning memories failed",
        "The learning model could not be reached. Shodh tries again later.",
    );
}

// ── Commands ─────────────────────────────────────────────────────

pub const TEST_TITLE: &str = "Notifications work";
pub const TEST_BODY: &str =
    "This is how Shodh tells you about reminders, approvals and finished work.";

/// Shows the test notification through `sink`, regardless of the settings
/// and of the window being focused (the user just clicked the button).
fn send_test(center: &Mutex<Center>, sink: &dyn Deliver) -> Result<(), String> {
    let about = About::new("app:test", Open::Window);
    let ticket = lock(center).ticket(&about.subject);
    deliver(
        center,
        sink,
        "test",
        ticket,
        about,
        &Notice {
            title: TEST_TITLE.to_string(),
            body: TEST_BODY.to_string(),
        },
    )
    .map_err(|e| format!("The system did not accept the notification: {e}"))
}

/// How long after the click the test notification is sent: time for the user
/// to switch to another window. macOS shows no banner for the app in front,
/// so a test sent at once would land silently in Notification Centre; the
/// delay is the same on every platform.
pub const TEST_DELAY: Duration = Duration::from_secs(5);

/// Waits for `wait`, then runs `send`. Resolves once the notification was
/// handed to the system (or refused).
async fn send_test_after(
    wait: impl std::future::Future<Output = ()>,
    send: impl std::future::Future<Output = Result<(), String>>,
) -> Result<(), String> {
    wait.await;
    send.await
}

/// Runs `ask` with the state and the outlet on the blocking pool.
async fn with_outlet<T: Send + 'static>(
    app: AppHandle,
    ask: impl FnOnce(&NotificationState, &(dyn Deliver + Send + Sync)) -> T + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<NotificationState>();
        ask(&state, state.outlet(&app))
    })
    .await
    .map_err(|e| format!("The system's notifications did not answer: {e}"))
}

/// Settings → Notifications → "Send a test notification": sent
/// [`TEST_DELAY`] after the click; returns once it was handed to the system.
#[tauri::command]
pub async fn send_test_notification(app: AppHandle) -> Result<(), String> {
    let send = async {
        with_outlet(app, |state, outlet| {
            let _sending = lock(&state.sending);
            send_test(&state.center, outlet)
        })
        .await?
    };
    send_test_after(tokio::time::sleep(TEST_DELAY), send).await
}

/// Whether the system shows Shodh's notifications, for Settings →
/// Notifications.
#[tauri::command]
pub async fn notification_status(app: AppHandle) -> Result<Allowed, String> {
    with_outlet(app, |_, outlet| outlet.allowed()).await
}

/// What the last click on a notification asked to show, once.
#[tauri::command]
pub fn take_notification_open(state: State<'_, NotificationState>) -> Option<Open> {
    lock(&state.opened).take()
}

/// The system's notification settings page.
pub fn system_settings_url() -> Option<&'static str> {
    if cfg!(target_os = "windows") {
        Some("ms-settings:notifications")
    } else if cfg!(target_os = "macos") {
        Some("x-apple.systempreferences:com.apple.preference.notifications")
    } else {
        None
    }
}

/// Settings → Notifications → "Open system notification settings". The page
/// is chosen here, so the window cannot ask the opener for any other link.
#[tauri::command]
pub async fn open_notification_settings(app: AppHandle) -> Result<(), String> {
    let url = system_settings_url().ok_or_else(|| {
        "This system has no notification settings page Shodh can open.".to_string()
    })?;
    app.opener()
        .open_url(url, None::<&str>)
        .map_err(|e| format!("The system notification settings could not be opened: {e}"))
}

/// Changes which notifications are shown. User-only: no agent tool calls
/// this, and the agent's settings tools refuse `notifications`.
#[tauri::command]
pub async fn set_notification_preferences(
    app: AppHandle,
    notifications: NotificationPrefs,
    audit: State<'_, AuditState>,
) -> Result<AppSettings, String> {
    let dir = crate::profile::app_data_dir(&app)
        .map_err(|e| format!("Failed to get app data directory: {e}"))?;
    let (settings, before) = SettingsStore::in_dir(&dir)
        .update(|s| Ok(std::mem::replace(&mut s.notifications, notifications)))
        .map_err(|e| e.to_string())?;
    if before != settings.notifications {
        audit.record(AuditRecord::new(
            AuditEventType::SettingsChange,
            json!({
                "action": "notification_preferences_change",
                "old": before,
                "new": settings.notifications,
                "via": "ui",
            }),
        ));
    }
    broadcast(&app, &settings);
    Ok(settings)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn all_on() -> NotificationPrefs {
        NotificationPrefs {
            reminders: true,
            needs_you: true,
            memory_suggestions: true,
            work_finished: true,
            problems: true,
        }
    }

    const CATEGORIES: [Category; 5] = [
        Category::Reminders,
        Category::NeedsYou,
        Category::MemorySuggestions,
        Category::WorkFinished,
        Category::Problems,
    ];

    #[test]
    fn each_category_follows_its_switch() {
        let defaults = NotificationPrefs::default();
        assert!(allows(&defaults, Category::Reminders));
        assert!(allows(&defaults, Category::NeedsYou));
        assert!(allows(&defaults, Category::WorkFinished));
        assert!(allows(&defaults, Category::Problems));
        assert!(
            !allows(&defaults, Category::MemorySuggestions),
            "off by default"
        );
        let off = |change: fn(&mut NotificationPrefs)| {
            let mut prefs = all_on();
            change(&mut prefs);
            prefs
        };
        let cases: [(NotificationPrefs, Category); 5] = [
            (off(|p| p.reminders = false), Category::Reminders),
            (off(|p| p.needs_you = false), Category::NeedsYou),
            (
                off(|p| p.memory_suggestions = false),
                Category::MemorySuggestions,
            ),
            (off(|p| p.work_finished = false), Category::WorkFinished),
            (off(|p| p.problems = false), Category::Problems),
        ];
        for (prefs, silenced) in cases {
            for category in CATEGORIES {
                // Memory suggestions are part of "needs you": switching that
                // off silences them too.
                let nested =
                    silenced == Category::NeedsYou && category == Category::MemorySuggestions;
                assert_eq!(
                    allows(&prefs, category),
                    category != silenced && !nested,
                    "{} with {} off",
                    category.as_str(),
                    silenced.as_str()
                );
            }
        }
        // Memory suggestions are part of "needs you".
        let mut prefs = all_on();
        prefs.needs_you = false;
        assert!(!allows(&prefs, Category::MemorySuggestions));
    }

    #[test]
    fn nothing_is_shown_while_the_user_looks_at_the_window() {
        let prefs = all_on();
        for category in CATEGORIES {
            assert!(!should_alert(&prefs, category, WindowState::Focused));
            assert!(should_alert(&prefs, category, WindowState::Unfocused));
            assert!(should_alert(&prefs, category, WindowState::Hidden));
        }
        let mut prefs = all_on();
        prefs.reminders = false;
        assert!(!should_alert(
            &prefs,
            Category::Reminders,
            WindowState::Hidden
        ));
    }

    fn done(source: &str, kind: WorkKind, summary: &str) -> WorkDone {
        WorkDone {
            source: source.to_string(),
            kind,
            notice: Notice {
                title: format!("{summary} title"),
                body: format!("{summary} body"),
            },
            summary: summary.to_string(),
            open: Open::Inbox,
        }
    }

    #[test]
    fn the_first_finished_work_is_shown_at_once_and_the_rest_of_the_minute_together() {
        let t0 = Instant::now();
        let mut batch = WorkBatch::default();
        assert_eq!(
            batch.add(t0, done("indexing:a", WorkKind::Indexing, "Papers")),
            WorkDecision::Show(Notice {
                title: "Papers title".into(),
                body: "Papers body".into()
            })
        );
        // Within the minute: held; the first held one asks for a flush at
        // the end of the window.
        assert_eq!(
            batch.add(
                t0 + Duration::from_secs(10),
                done("indexing:b", WorkKind::Indexing, "Notes")
            ),
            WorkDecision::Hold {
                flush_in: Some(Duration::from_secs(50))
            }
        );
        assert_eq!(
            batch.add(
                t0 + Duration::from_secs(20),
                done("indexing:c", WorkKind::Indexing, "Code")
            ),
            WorkDecision::Hold { flush_in: None }
        );
        assert_eq!(
            batch.add(
                t0 + Duration::from_secs(30),
                done("indexing:d", WorkKind::Indexing, "Thesis")
            ),
            WorkDecision::Hold { flush_in: None }
        );
        let flushed = batch.flush(t0 + WORK_WINDOW).unwrap().notice;
        assert_eq!(flushed.title, "3 folders finished indexing");
        assert_eq!(flushed.body, "Notes · Code · Thesis");
        assert_eq!(batch.flush(t0 + WORK_WINDOW), None, "nothing left");
    }

    #[test]
    fn one_source_is_announced_at_most_once_a_minute() {
        let t0 = Instant::now();
        let mut batch = WorkBatch::default();
        assert!(matches!(
            batch.add(t0, done("indexing:a", WorkKind::Indexing, "Papers")),
            WorkDecision::Show(_)
        ));
        // The same folder again, twice, within the minute: one entry, the latest.
        let mut again = done("indexing:a", WorkKind::Indexing, "Papers");
        again.notice.body = "second".into();
        assert!(matches!(
            batch.add(t0 + Duration::from_secs(5), again),
            WorkDecision::Hold { flush_in: Some(_) }
        ));
        let mut third = done("indexing:a", WorkKind::Indexing, "Papers");
        third.notice.body = "third".into();
        assert_eq!(
            batch.add(t0 + Duration::from_secs(6), third),
            WorkDecision::Hold { flush_in: None }
        );
        let flushed = batch.flush(t0 + WORK_WINDOW).unwrap().notice;
        assert_eq!(flushed.body, "third", "a batch of one is shown as itself");
        // Ten seconds after that batch: held for the end of its window.
        let later = t0 + WORK_WINDOW + Duration::from_secs(10);
        assert!(matches!(
            batch.add(later, done("indexing:a", WorkKind::Indexing, "Papers")),
            WorkDecision::Hold {
                flush_in: Some(d)
            } if d == Duration::from_secs(50)
        ));
        // Once that window was flushed and another passed in silence, the
        // next is shown at once.
        let after = t0 + WORK_WINDOW * 3;
        assert!(batch.flush(t0 + WORK_WINDOW * 2).is_some());
        assert!(matches!(
            batch.add(after, done("indexing:a", WorkKind::Indexing, "Papers")),
            WorkDecision::Show(_)
        ));
    }

    #[test]
    fn a_held_batch_is_shown_once_even_if_work_arrives_as_its_window_ends() {
        let t0 = Instant::now();
        let mut batch = WorkBatch::default();
        batch.add(t0, done("a", WorkKind::Indexing, "A"));
        batch.add(
            t0 + Duration::from_secs(1),
            done("b", WorkKind::Indexing, "B"),
        );
        // The window ended but its flush has not run yet: still held.
        assert_eq!(
            batch.add(t0 + WORK_WINDOW, done("c", WorkKind::Answer, "C")),
            WorkDecision::Hold { flush_in: None }
        );
        let flushed = batch.flush(t0 + WORK_WINDOW).unwrap().notice;
        assert_eq!(
            flushed.title,
            "1 folder finished indexing, 1 answer finished"
        );
        assert_eq!(flushed.body, "B · C");
    }

    #[test]
    fn a_large_batch_names_three_and_counts_the_rest() {
        let items: Vec<WorkDone> = ["A", "B", "C", "D", "E"]
            .iter()
            .map(|n| done(n, WorkKind::Results, n))
            .collect();
        let notice = batch_notice(items);
        assert_eq!(notice.title, "Results extracted from 5 papers");
        assert_eq!(notice.body, "A · B · C · 2 more");
    }

    #[test]
    fn a_problem_from_one_source_is_shown_once_in_ten_minutes() {
        let t0 = Instant::now();
        let mut gate = ProblemGate::default();
        assert!(gate.admit(t0, "memory-learning"));
        assert!(!gate.admit(t0 + Duration::from_secs(60), "memory-learning"));
        assert!(gate.admit(t0 + Duration::from_secs(60), "indexing:a"));
        assert!(gate.admit(t0 + PROBLEM_COOLDOWN, "memory-learning"));
    }

    fn item(status: InboxStatus, title: &str, detail: Option<&str>) -> NewInboxItem {
        NewInboxItem {
            id: "indexing:src-1".into(),
            kind: InboxKind::Indexing,
            status,
            title: title.into(),
            detail: detail.map(str::to_string),
            link: None,
            data: json!({}),
        }
    }

    #[test]
    fn indexing_items_announce_finished_work_or_a_problem_without_error_text() {
        let finished = inbox_outcome(&item(
            InboxStatus::Done,
            "Papers is indexed",
            Some("120 files indexed"),
        ));
        let work = match finished {
            Some(Outcome::Finished(work)) => work,
            other => panic!("finished work: {other:?}"),
        };
        assert_eq!(work.source, "indexing:src-1");
        assert_eq!(work.notice.title, "Indexing finished");
        assert_eq!(work.notice.body, "Papers is indexed · 120 files indexed");
        assert_eq!(work.summary, "Papers is indexed");

        let failed = inbox_outcome(&item(
            InboxStatus::Failed,
            "Papers was not synced",
            Some("C:\\Users\\me\\secret.pdf: permission denied"),
        ));
        let (source, notice) = match failed {
            Some(Outcome::Problem { source, notice, .. }) => (source, notice),
            other => panic!("a problem: {other:?}"),
        };
        assert_eq!(source, "indexing:src-1");
        assert_eq!(notice.title, "Indexing problem");
        assert_eq!(
            notice.body,
            "Papers was not synced. The Inbox has the details."
        );
        assert!(!notice.body.contains("secret"), "no error text");

        assert_eq!(
            inbox_outcome(&item(InboxStatus::Working, "Indexing Papers", None)),
            None
        );
        let mut reminder = item(InboxStatus::NeedsYou, "Call the bank", None);
        reminder.kind = InboxKind::Reminder;
        assert_eq!(
            inbox_outcome(&reminder),
            None,
            "reminders notify themselves"
        );
        let mut tables = item(InboxStatus::Done, "Tables refined", None);
        tables.kind = InboxKind::Tables;
        assert_eq!(inbox_outcome(&tables), None);
    }

    fn sync_item(status: InboxStatus) -> NewInboxItem {
        NewInboxItem {
            id: "indexing:src-1".into(),
            kind: InboxKind::Indexing,
            status,
            title: "Papers is up to date".into(),
            detail: Some("C:\\secret\\a.pdf: denied".into()),
            link: None,
            data: json!({ "sourceId": "src-1", "announce": false, "folder": "Papers" }),
        }
    }

    #[test]
    fn routine_syncs_stay_quiet_and_the_first_sync_after_a_folder_is_watched_is_announced() {
        let mut memory = IndexingMemory::default();
        // A routine sync that indexed changes: the Inbox has it, no notification.
        assert_eq!(memory.outcome(&sync_item(InboxStatus::Done)), None);
        // The first sync after the folder started to be watched is announced.
        memory.begin_first_sync("indexing:src-1");
        assert!(matches!(
            memory.outcome(&sync_item(InboxStatus::Done)),
            Some(Outcome::Finished(_))
        ));
        memory.end_first_sync("indexing:src-1");
        assert_eq!(memory.outcome(&sync_item(InboxStatus::Done)), None);
        // Indexing the user started (no `announce: false`) is always announced.
        let started = item(
            InboxStatus::Done,
            "Papers is indexed",
            Some("3 files indexed"),
        );
        assert!(memory.outcome(&started).is_some());
        assert!(memory.outcome(&started).is_some());
    }

    #[test]
    fn a_failing_sync_is_announced_once_until_it_recovers() {
        let mut memory = IndexingMemory::default();
        let first = memory.outcome(&sync_item(InboxStatus::Failed));
        let notice = match first {
            Some(Outcome::Problem { notice, .. }) => notice,
            other => panic!("a problem: {other:?}"),
        };
        assert_eq!(
            notice.body,
            "Papers: some files could not be read. The Inbox has the details."
        );
        assert!(!notice.body.contains("up to date"), "not the item's title");
        assert!(!notice.body.contains("secret"), "not the item's detail");
        // Still failing: quiet.
        assert_eq!(memory.outcome(&sync_item(InboxStatus::Failed)), None);
        assert_eq!(memory.outcome(&sync_item(InboxStatus::Failed)), None);
        // It recovered (quietly), then failed again: announced again.
        assert_eq!(memory.outcome(&sync_item(InboxStatus::Done)), None);
        assert!(matches!(
            memory.outcome(&sync_item(InboxStatus::Failed)),
            Some(Outcome::Problem { .. })
        ));
        // Another folder's failure is its own.
        let mut other = sync_item(InboxStatus::Failed);
        other.id = "indexing:src-2".into();
        assert!(memory.outcome(&other).is_some());
        // A failure of indexing the user started is always announced.
        let started = item(InboxStatus::Failed, "Papers was not indexed", Some("boom"));
        assert!(memory.outcome(&started).is_some());
        assert!(memory.outcome(&started).is_some());
    }

    #[test]
    fn a_sync_that_failed_outright_says_so() {
        let mut memory = IndexingMemory::default();
        let mut failed = sync_item(InboxStatus::Failed);
        failed.data["failure"] = json!("sync");
        match memory.outcome(&failed) {
            Some(Outcome::Problem { notice, .. }) => assert_eq!(
                notice.body,
                "Papers could not be synced. The Inbox has the details."
            ),
            other => panic!("a problem: {other:?}"),
        }
        // A sync that ran but could not read some files (failure: null).
        let mut partial = sync_item(InboxStatus::Failed);
        partial.id = "indexing:src-2".into();
        partial.data["failure"] = serde_json::Value::Null;
        match memory.outcome(&partial) {
            Some(Outcome::Problem { notice, .. }) => assert_eq!(
                notice.body,
                "Papers: some files could not be read. The Inbox has the details."
            ),
            other => panic!("a problem: {other:?}"),
        }
    }

    #[test]
    fn indexing_during_an_answer_announces_only_failures() {
        let ok = IndexingResult {
            files_processed: 4,
            total_chunks: 0,
            failed_files: Vec::new(),
            failures: Vec::new(),
            files_unchanged: 0,
            duration: 0,
            stopped: false,
        };
        assert_eq!(
            agent_indexing_outcome("indexing:s".into(), "C:/d/Papers", &Ok(ok)),
            None,
            "the answer's notification covers it"
        );
        assert!(matches!(
            agent_indexing_outcome("indexing:s".into(), "C:/d/Papers", &Err("x".into())),
            Some(Outcome::Problem { .. })
        ));
    }

    #[test]
    fn indexing_the_assistant_started_names_the_folder_and_counts() {
        let done = |processed: usize, failures: usize| IndexingResult {
            files_processed: processed,
            failures: (0..failures)
                .map(|i| shodh_rag::indexing::FileFailure {
                    file: format!("f{i}"),
                    reason: "x".into(),
                })
                .collect(),
            total_chunks: 0,
            failed_files: Vec::new(),
            files_unchanged: 0,
            duration: 0,
            stopped: false,
        };
        let finished =
            indexing_result_outcome("indexing:s".into(), "C:/data/Papers", &Ok(done(12, 0)));
        match finished {
            Outcome::Finished(work) => {
                assert_eq!(work.notice.body, "Papers · 12 files indexed");
                assert_eq!(work.source, "indexing:s");
            }
            other => panic!("finished: {other:?}"),
        }
        match indexing_result_outcome("indexing:s".into(), "C:/data/Papers", &Ok(done(3, 2))) {
            Outcome::Problem { notice, .. } => {
                assert_eq!(notice.body, "Papers: 3 indexed, 2 could not be read.")
            }
            other => panic!("problem: {other:?}"),
        }
        match indexing_result_outcome(
            "indexing:s".into(),
            "C:/data/Papers",
            &Err("C:/data/Papers/secret.pdf: denied".into()),
        ) {
            Outcome::Problem { notice, .. } => assert_eq!(notice.body, "Papers was not indexed."),
            other => panic!("problem: {other:?}"),
        }
    }

    #[test]
    fn a_folder_index_of_a_removed_source_announces_nothing() {
        let done = IndexingResult {
            files_processed: 3,
            failures: Vec::new(),
            total_chunks: 0,
            failed_files: Vec::new(),
            files_unchanged: 0,
            duration: 0,
            stopped: false,
        };
        let refused: Result<IndexingResult, String> =
            Err("C:/data/Papers was removed from the Library and is not indexed".into());
        let run = |removed: bool, result: &Result<IndexingResult, String>| {
            agent_run_outcome(removed, "indexing:s".into(), "C:/data/Papers", result)
        };
        // Cut short part way, or refused before it started.
        assert_eq!(run(true, &Ok(done.clone())), None);
        assert_eq!(run(true, &refused), None);
        // Not removed: announced as before.
        assert!(matches!(run(false, &Ok(done)), Some(Outcome::Finished(_))));
        assert!(matches!(
            run(false, &refused),
            Some(Outcome::Problem { .. })
        ));
    }

    #[test]
    fn answers_are_named_by_their_conversation_title_only() {
        let ready = answer_outcome(
            "c1",
            RunStatus::Completed,
            Some("Transformer\nscaling laws"),
        )
        .unwrap();
        assert_eq!(ready.source, "answer:c1");
        assert_eq!(ready.notice.title, "Answer ready");
        assert_eq!(ready.notice.body, "Transformer scaling laws");
        let unsaved = answer_outcome("c2", RunStatus::Completed, None).unwrap();
        assert_eq!(unsaved.notice.body, "Your question");
        let failed = answer_outcome("c1", RunStatus::Error, Some("Taxes")).unwrap();
        assert_eq!(failed.notice.title, "The answer stopped with an error");
        assert_eq!(failed.notice.body, "Taxes · open it in Shodh to try again");
        assert_eq!(
            answer_outcome("c1", RunStatus::Aborted, Some("Taxes")),
            None
        );
    }

    #[test]
    fn approvals_name_the_conversation_not_the_action() {
        let notice = approval_notice(Some("Lab notes"));
        assert_eq!(notice.title, "Shodh needs your approval");
        assert_eq!(
            notice.body,
            "Lab notes · an action waits for Approve or Deny"
        );
        assert_eq!(
            approval_notice(None).body,
            "An action waits for Approve or Deny."
        );
        assert_eq!(
            approval_notice(Some("  ")).body,
            "An action waits for Approve or Deny."
        );
    }

    #[test]
    fn result_extractions_name_the_paper_and_count() {
        let Outcome::Finished(done) = results_outcome("C:/p/a.pdf", "a.pdf", Some(4)) else {
            panic!("finished");
        };
        assert_eq!(done.notice.body, "a.pdf · 4 new results");
        assert_eq!(done.source, "results:C:/p/a.pdf");
        let Outcome::Problem { notice, .. } = results_outcome("C:/p/a.pdf", "a.pdf", None) else {
            panic!("problem");
        };
        assert_eq!(notice.title, "Results were not extracted");
    }

    #[test]
    fn names_are_one_short_line() {
        assert_eq!(one_line("  Write\n notes.md  "), "Write notes.md");
        let long = "x".repeat(200);
        let cut = one_line(&long);
        assert_eq!(cut.chars().count(), MAX_NAME_CHARS);
        assert!(cut.ends_with('…'));
    }

    #[derive(Default)]
    struct Recorder {
        shown: RefCell<Vec<(String, String)>>,
        /// The key and buttons of each, as shown.
        toasts: RefCell<Vec<(String, Vec<Action>)>>,
        fail: Option<String>,
        buttons: bool,
    }

    impl Deliver for Recorder {
        fn show(&self, toast: &Toast<'_>) -> Result<(), String> {
            if let Some(e) = &self.fail {
                return Err(e.clone());
            }
            self.shown
                .borrow_mut()
                .push((toast.title.to_string(), toast.body.to_string()));
            self.toasts
                .borrow_mut()
                .push((toast.key.to_string(), toast.actions.to_vec()));
            Ok(())
        }

        fn buttons(&self) -> bool {
            self.buttons
        }
    }

    fn new_center() -> Mutex<Center> {
        Mutex::new(Center::new("test"))
    }

    fn reminder() -> About {
        About::new("reminder:t1", Open::Inbox).offering(Offer::Task {
            task_id: "t1".into(),
        })
    }

    fn send(center: &Mutex<Center>, sink: &Recorder, about: About) -> Result<(), String> {
        let ticket = lock(center).ticket(&about.subject);
        let notice = Notice {
            title: "Reminder".into(),
            body: "Call the bank".into(),
        };
        deliver(center, sink, "reminders", ticket, about, &notice)
    }

    #[test]
    fn buttons_are_shown_only_where_they_work() {
        let center = new_center();
        let plain = Recorder::default();
        send(&center, &plain, reminder()).unwrap();
        let (key, actions) = plain.toasts.borrow()[0].clone();
        assert!(actions.is_empty(), "text only");
        // And a button it was never shown with is refused.
        let done = center::payload(&key, Some(Action::Done.id()));
        assert_eq!(lock(&center).press(&done), None);
        assert_eq!(
            lock(&center).press(&key),
            Some(Effect::Open(Open::Inbox)),
            "a click still opens it"
        );

        let full = Recorder {
            buttons: true,
            ..Recorder::default()
        };
        send(&center, &full, reminder()).unwrap();
        let (key, actions) = full.toasts.borrow()[0].clone();
        assert_eq!(actions, [Action::Done, Action::Snooze]);
        let snooze = center::payload(&key, Some(Action::Snooze.id()));
        assert!(matches!(
            lock(&center).press(&snooze),
            Some(Effect::Snooze { task_id, .. }) if task_id == "t1"
        ));
    }

    #[test]
    fn snooze_says_how_long() {
        let minutes = crate::reminders::DEFAULT_SNOOZE_MINUTES;
        assert_eq!(Action::Snooze.label(), format!("Snooze {minutes} min"));
    }

    #[test]
    fn a_withdrawn_or_refused_notification_is_not_kept() {
        let center = new_center();
        let sink = Recorder::default();
        let ticket = lock(&center).ticket("reminder:t1");
        lock(&center).withdraw("reminder:t1");
        let notice = approval_notice(None);
        deliver(&center, &sink, "reminders", ticket, reminder(), &notice).unwrap();
        assert!(
            sink.shown.borrow().is_empty(),
            "handled before it was shown"
        );

        let refusing = Recorder {
            fail: Some("no bus".into()),
            ..Recorder::default()
        };
        assert!(send(&center, &refusing, reminder()).is_err());
        assert_eq!(lock(&center).withdraw("reminder:t1"), None);
    }

    #[test]
    fn a_batch_leads_to_what_its_work_shares() {
        let t0 = Instant::now();
        let answer = |id: &str| answer_outcome(id, RunStatus::Completed, None).unwrap();
        let mut batch = WorkBatch::default();
        batch.add(t0, answer("c0"));
        batch.add(t0, answer("c1"));
        let one = batch.flush(t0 + WORK_WINDOW).unwrap();
        assert_eq!(one.about.subject, "answer:c1");
        assert_eq!(one.about.open, answer("c1").open);

        batch.add(t0 + WORK_WINDOW, answer("c1"));
        batch.add(t0 + WORK_WINDOW, answer("c2"));
        batch.add(t0 + WORK_WINDOW, answer("c3"));
        batch.withdraw("answer:c3");
        let two = batch.flush(t0 + WORK_WINDOW * 2).unwrap();
        assert_eq!(two.about.subject, BATCH_SUBJECT);
        assert_eq!(two.about.open, Open::link(InboxLink::new("ask", None)));
        assert_eq!(two.sources, ["answer:c1", "answer:c2"]);
        assert_eq!(two.notice.title, "2 answers finished");
    }

    #[test]
    fn outcomes_open_what_they_are_about() {
        let link = |outcome: Outcome| match outcome {
            Outcome::Finished(WorkDone { open, .. }) | Outcome::Problem { open, .. } => open,
        };
        assert_eq!(
            link(results_outcome("C:/p/a.pdf", "a.pdf", Some(1))),
            Open::link(crate::inbox_commands::document_link("C:/p/a.pdf"))
        );
        let failed = Err("x".to_string());
        assert_eq!(
            link(indexing_result_outcome(
                "indexing:s".into(),
                "C:/d",
                &failed
            )),
            Open::link(InboxLink::new(
                "library",
                Some(json!({ "kind": "source", "sourceId": "s" }))
            ))
        );
        let file = "indexing-file:C:/d/a.pdf".to_string();
        assert_eq!(
            link(indexing_result_outcome(file, "C:/d/a.pdf", &failed)),
            Open::link(crate::inbox_commands::document_link("C:/d/a.pdf"))
        );
    }

    #[tokio::test]
    async fn the_test_notification_is_sent_only_after_the_wait() {
        assert_eq!(TEST_DELAY, Duration::from_secs(5));
        let center = new_center();
        let recorder = Recorder::default();
        let waited = std::cell::Cell::new(false);
        let wait = async {
            assert!(
                recorder.shown.borrow().is_empty(),
                "nothing is sent before the wait ends"
            );
            waited.set(true);
        };
        send_test_after(wait, async { send_test(&center, &recorder) })
            .await
            .unwrap();
        assert!(waited.get());
        assert_eq!(
            recorder.shown.borrow().as_slice(),
            &[(TEST_TITLE.to_string(), TEST_BODY.to_string())]
        );
        let refusing = Recorder {
            fail: Some("no executable path".into()),
            ..Recorder::default()
        };
        let error = send_test_after(async {}, async { send_test(&center, &refusing) })
            .await
            .unwrap_err();
        assert!(error.contains("did not accept"), "{error}");
    }

    #[test]
    fn the_test_notification_is_sent_as_is_and_a_refusal_is_reported() {
        let center = new_center();
        let recorder = Recorder::default();
        send_test(&center, &recorder).unwrap();
        assert_eq!(
            recorder.shown.borrow().as_slice(),
            &[(TEST_TITLE.to_string(), TEST_BODY.to_string())]
        );
        let refusing = Recorder {
            fail: Some("no executable path".into()),
            ..Recorder::default()
        };
        let error = send_test(&center, &refusing).unwrap_err();
        assert!(error.contains("did not accept"), "{error}");
        assert!(error.contains("no executable path"), "{error}");
    }

    fn table_end(outcome: &JobOutcome) -> TableRunEnd<'_> {
        TableRunEnd {
            outcome,
            quota_window: None,
            last_error: None,
            cap: 30,
            papers: 14,
            not_indexed: 0,
            calls: 14,
            by_user: false,
        }
    }

    #[test]
    fn a_fill_that_skipped_papers_says_how_many() {
        let done = JobOutcome::Done;
        let partial = TableRunEnd {
            not_indexed: 2,
            ..table_end(&done)
        };
        let (kind, title, body) = outcome(partial);
        assert_eq!(
            (kind, title.as_str()),
            ("needs_you", "Table filled in part")
        );
        assert_eq!(
            body,
            "Retrieval papers: filled 12 of 14 papers; 2 not indexed yet. Fill again once they are indexed."
        );
    }

    #[test]
    fn the_cap_is_told_once_a_day_and_not_for_the_users_own_fill_at_the_cap() {
        use chrono::{NaiveDate, TimeZone, Utc};
        let midnight = Utc.with_ymd_and_hms(2026, 10, 23, 0, 0, 0).unwrap();
        let cap = JobOutcome::Paused {
            reason: PauseReason::DailyCap,
            until: Some(midnight),
        };
        let by_user = TableRunEnd {
            by_user: true,
            calls: 0,
            ..table_end(&cap)
        };
        assert_eq!(outcome(by_user).0, "none");
        let mid_fill = TableRunEnd {
            by_user: true,
            calls: 4,
            ..table_end(&cap)
        };
        assert_eq!(outcome(mid_fill).0, "needs_you");
        assert_eq!(once_a_day_key(&table_end(&cap)), Some("daily_cap"));
        let quota = JobOutcome::Paused {
            reason: PauseReason::Quota,
            until: Some(midnight),
        };
        let daily = TableRunEnd {
            quota_window: Some(LimitWindow::Daily),
            ..table_end(&quota)
        };
        assert_eq!(once_a_day_key(&daily), Some("daily_quota"));
        assert_eq!(once_a_day_key(&table_end(&JobOutcome::Done)), None);

        let day = NaiveDate::from_ymd_opt(2026, 10, 22).unwrap();
        let mut once = OncePerDay::default();
        assert!(once.admit("daily_cap", day), "the first table's");
        assert!(!once.admit("daily_cap", day), "not the second table's");
        assert!(once.admit("daily_quota", day));
        let next = day.succ_opt().unwrap();
        assert!(once.admit("daily_cap", next), "again the next UTC day");
        assert!(!once.admit("daily_cap", next));
    }

    #[test]
    fn a_job_without_a_usable_model_says_what_to_change() {
        let blocked = JobOutcome::Paused {
            reason: PauseReason::ModelUnavailable,
            until: None,
        };
        for (code, words) in [
            ("refused_reasoning", "always reasons"),
            ("local_only", "Local-only mode"),
            ("no_key", "API key"),
            ("no_model", "no model is set"),
        ] {
            let end = TableRunEnd {
                last_error: Some(code),
                ..table_end(&blocked)
            };
            let (kind, title, body) = outcome(end);
            assert_eq!((kind, title.as_str()), ("needs_you", "Table fill paused"));
            assert!(body.contains(words), "{code}: {body}");
            assert!(body.contains("Settings → Model"), "{body}");
        }
    }

    fn told(notice: Option<TableNotice>) -> (&'static str, String, String) {
        match notice {
            Some(TableNotice::Finished(done)) => {
                assert_eq!(done.kind, WorkKind::Tables);
                ("finished", done.notice.title, done.notice.body)
            }
            Some(TableNotice::NeedsYou(notice)) => ("needs_you", notice.title, notice.body),
            Some(TableNotice::Problem { source, notice }) => {
                assert_eq!(source, "table:t1");
                ("problem", notice.title, notice.body)
            }
            None => ("none", String::new(), String::new()),
        }
    }

    /// India's offset: 00:00 UTC is 05:30 there.
    fn ist() -> chrono::FixedOffset {
        chrono::FixedOffset::east_opt(5 * 3600 + 1800).unwrap()
    }

    fn outcome(end: TableRunEnd<'_>) -> (&'static str, String, String) {
        told(table_outcome("t1", "  Retrieval\n papers ", end, ist()))
    }

    #[test]
    fn a_table_fill_tells_only_what_needs_the_user() {
        use chrono::{TimeZone, Utc};
        let midnight = Utc.with_ymd_and_hms(2026, 10, 23, 0, 0, 0).unwrap();
        let soon = Utc.with_ymd_and_hms(2026, 10, 22, 9, 1, 0).unwrap();

        let done = JobOutcome::Done;
        assert_eq!(
            outcome(table_end(&done)),
            (
                "finished",
                "Table filled".to_string(),
                "Retrieval papers".to_string()
            )
        );

        let search = JobOutcome::Failed {
            error: "search_failed: the search models are not installed".to_string(),
        };
        let (kind, title, body) = outcome(table_end(&search));
        assert_eq!((kind, title.as_str()), ("problem", "Table fill stopped"));
        assert!(
            body.starts_with("Retrieval papers: its papers could not be searched"),
            "{body}"
        );
        assert!(
            !body.contains("not installed"),
            "never the error's own text"
        );
        let panicked = JobOutcome::Failed {
            error: FILL_PANICKED.to_string(),
        };
        assert!(outcome(table_end(&panicked)).2.contains("failed twice"));

        let auth = JobOutcome::Paused {
            reason: PauseReason::Auth,
            until: None,
        };
        let (kind, title, body) = outcome(table_end(&auth));
        assert_eq!((kind, title.as_str()), ("needs_you", "Table fill paused"));
        assert!(body.contains("refused the API key"), "{body}");
        let failing = JobOutcome::Paused {
            reason: PauseReason::Failing,
            until: None,
        };
        assert!(outcome(table_end(&failing)).2.contains("3 papers in a row"));
        let unreachable_end = TableRunEnd {
            last_error: Some(MODEL_TIMEOUT),
            ..table_end(&failing)
        };
        assert!(outcome(unreachable_end).2.contains("could not be reached"));
        let ladder_end = JobOutcome::Paused {
            reason: PauseReason::Quota,
            until: None,
        };
        assert_eq!(outcome(table_end(&ladder_end)).0, "needs_you");

        // The day's cap: when filling goes on, in local time (00:00 UTC is 05:30 IST).
        let cap = JobOutcome::Paused {
            reason: PauseReason::DailyCap,
            until: Some(midnight),
        };
        assert_eq!(
            outcome(table_end(&cap)).2,
            "Retrieval papers: tables reached today's limit of 30 calls. Filling goes on at 05:30."
        );
        // The provider's daily quota is told; a short limit is not.
        let quota = JobOutcome::Paused {
            reason: PauseReason::Quota,
            until: Some(midnight),
        };
        let daily = TableRunEnd {
            quota_window: Some(LimitWindow::Daily),
            ..table_end(&quota)
        };
        assert!(outcome(daily)
            .2
            .contains("daily limit is used up. Filling goes on at 05:30"));
        let short = JobOutcome::Paused {
            reason: PauseReason::Quota,
            until: Some(soon),
        };
        for window in [Some(LimitWindow::Short), Some(LimitWindow::Unknown), None] {
            let end = TableRunEnd {
                quota_window: window,
                ..table_end(&short)
            };
            assert_eq!(outcome(end).0, "none", "{window:?}");
        }

        // Waits that end on their own, and ends the user caused, are not told.
        for quiet in [
            JobOutcome::Paused {
                reason: PauseReason::Unreachable,
                until: Some(soon),
            },
            JobOutcome::Paused {
                reason: PauseReason::Busy,
                until: Some(soon),
            },
            JobOutcome::Cancelled,
            JobOutcome::Lost,
            JobOutcome::NotClaimed { state: None },
        ] {
            assert_eq!(outcome(table_end(&quiet)).0, "none", "{quiet:?}");
        }
        assert_eq!(
            told(table_outcome("t1", "  ", table_end(&done), ist())).2,
            "Your table"
        );
    }

    #[test]
    fn filled_tables_are_counted_in_a_batch() {
        assert_eq!(WorkKind::Tables.counted(1), "1 table filled");
        assert_eq!(WorkKind::Tables.counted(3), "3 tables filled");
    }

    #[test]
    fn the_system_settings_page_is_the_platforms_own() {
        let url = system_settings_url();
        if cfg!(target_os = "windows") {
            assert_eq!(url, Some("ms-settings:notifications"));
        } else if cfg!(target_os = "macos") {
            assert_eq!(
                url,
                Some("x-apple.systempreferences:com.apple.preference.notifications")
            );
        } else {
            assert_eq!(url, None);
        }
    }
}
