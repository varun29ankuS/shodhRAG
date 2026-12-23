//! One task of desktop control: a run of the assistant, from its first
//! `desktop_open` until its answer ends or someone stops it. Every rule is
//! checked here, on every action, in this order: not stopped, control still on,
//! within the limits, the window's app allowed and never one of those always
//! refused, the element the one that was read and in plain sight, and what the
//! action does asked about when the mode says so.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::{json, Value};
use shodh_rag::harness::tools::desktop::WINDOW_UNTRUSTED_NOTICE;

use super::classify::{classify, payment_context, secret_field, Consequence, Verdict};
use super::platform::{self, Platform};
use super::{
    shown, Action, Answer, ControlError, ControlWindow, Element, Guard, Prompt, StopFlag,
    StopReason,
};
use crate::app_settings::{AllowedApp, ControlMode, DesktopControlPrefs};
use crate::screen_context::filter::{app_matches, block_reason};
use crate::screen_context::ReadOutcome;

/// Calls one task may make.
pub const STEP_LIMIT: u32 = 40;
/// How long one task may work, the time spent waiting for answers left out.
const TASK_TIME: Duration = Duration::from_secs(10 * 60);
/// Actions in a row that may change nothing.
const SAME_LIMIT: u32 = 3;
/// How long one call may work.
pub const CALL_TIME: Duration = Duration::from_secs(45);
/// How long a prompt waits before it counts as Don't allow.
const PROMPT_TIME: Duration = Duration::from_secs(5 * 60);
/// The longest wait the assistant may ask for.
pub const MAX_WAIT_SECS: u64 = 10;
/// How far an element may be from where it was read, in pixels.
const MOVED: f64 = 4.0;
/// What one read gives the model at most.
const MAX_ELEMENTS: usize = 250;
const MAX_CHARS: usize = 14_000;
/// More changed lines than this, and the whole window is listed again.
const MAX_CHANGES: usize = 60;

/// The pauses that let a person see what happens and an app settle.
#[derive(Debug, Clone, Copy)]
pub struct Pace {
    /// Between the outline and the action.
    pub outline: Duration,
    /// Between the action and the read after it.
    pub settle: Duration,
    /// For a started app to show its window.
    pub launch: Duration,
}

impl Pace {
    pub const NORMAL: Pace = Pace {
        outline: Duration::from_millis(300),
        settle: Duration::from_millis(300),
        launch: Duration::from_secs(15),
    };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Phase {
    Working,
    /// A prompt waits for the person.
    Waiting,
    Stopped,
    Ended,
}

/// What the chat shows of the task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ControlState {
    pub conversation_id: String,
    pub app: String,
    /// The step in words; never typed text.
    pub step: String,
    pub mode: ControlMode,
    /// The person chose "Always allow" for this app.
    pub always: bool,
    pub phase: Phase,
}

/// The settings a task obeys, read again at every step.
#[derive(Debug, Clone, Default)]
pub struct Rules {
    pub control: DesktopControlPrefs,
    /// The person's own list of apps never read.
    pub blocked: Vec<String>,
}

/// What a task needs of the app around it.
pub trait Host: Send + Sync {
    /// The settings now. Settings that cannot be read are control off.
    fn rules(&self) -> Rules;
    /// Saves an answer a person gave on a prompt.
    fn allow_always(&self, app: AllowedApp) -> Result<(), String>;
    fn set_auto(&self) -> Result<(), String>;
    fn changed(&self, state: &ControlState);
    /// Adds a line to Activity.
    fn record(&self, payload: Value);
}

/// What a call gives the model and the transcript.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    pub text: String,
    pub summary: String,
}

struct Work {
    window: Option<ControlWindow>,
    title: String,
    /// Apps allowed, and refused, for this task (their keys).
    allowed: HashSet<String>,
    refused: HashSet<String>,
    /// Actions the code could not classify that the person allowed on that very
    /// element, and those they refused.
    yes: HashSet<String>,
    no: HashSet<String>,
    ids: HashMap<String, String>,
    next_id: usize,
    /// The latest read: what an id means.
    elements: Vec<(String, Element)>,
    /// Elements the latest read left out.
    left_out: usize,
    payment: bool,
    steps: u32,
    unchanged: u32,
    started: Instant,
    waited: Duration,
}

pub struct Session {
    pub run_id: String,
    platform: Arc<dyn Platform>,
    host: Box<dyn Host>,
    stop: Arc<StopFlag>,
    paused: Arc<AtomicBool>,
    /// The watch for the person's input. Dropping it removes the system's hooks.
    watch: Mutex<Option<Box<dyn Send>>>,
    work: Mutex<Work>,
    view: Mutex<ControlState>,
    pace: Pace,
    me: Weak<Session>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// The element as prompts and Activity name it.
fn label(el: &Element) -> String {
    let name = shown(&el.name, 60);
    if name.is_empty() {
        format!("an unnamed {}", el.role)
    } else {
        format!("“{name}”")
    }
}

/// The action in words, for the person. Never typed text.
fn doing(action: &Action, el: &Element) -> String {
    match action {
        Action::Press => format!("Pressing {}", label(el)),
        Action::SetText(_) => format!("Typing in {}", label(el)),
        Action::Choose(Some(option)) => format!("Choosing “{}”", shown(option, 60)),
        Action::Choose(None) => format!("Choosing {}", label(el)),
        Action::Scroll(_) => "Scrolling".to_string(),
        Action::Key(key) => format!("Pressing {}", key.name()),
    }
}

fn question(action: &Action, el: &Element, app: &str) -> String {
    match action {
        Action::Key(key) => format!("Press {} in {} in {app}?", key.name(), label(el)),
        Action::Choose(Some(option)) => format!("Choose “{}” in {app}?", shown(option, 60)),
        Action::Choose(None) => format!("Choose {} in {app}?", label(el)),
        _ => format!("Press {} in {app}?", label(el)),
    }
}

/// Whether an action asks in this mode.
pub fn asks(mode: ControlMode, verdict: Verdict) -> bool {
    verdict.payment || (mode == ControlMode::Ask && verdict.consequence != Consequence::Harmless)
}

/// Whether the window's app goes by `name`, or `name` holds the app's.
fn goes_by(w: &ControlWindow, name: &str) -> bool {
    let stem = w
        .front
        .process
        .rsplit_once('.')
        .map_or(w.front.process.as_str(), |(stem, _)| stem);
    app_matches(&w.front.app, name) || app_matches(stem, name) || app_matches(name, &w.front.app)
}

/// This app's own executables: another copy of it is never a target either.
fn is_own_process(process: &str) -> bool {
    ["shodh.exe", "shodh-rag-app.exe", "shodh"].contains(&process.to_lowercase().as_str())
}

/// One element as the model reads it, without where the cursor is.
fn line(id: &str, el: &Element) -> String {
    let quoted = |text: &str| Value::String(text.to_string()).to_string();
    let mut out = format!("{id} {}", el.role);
    let name = shown(&el.name, 120);
    if !name.is_empty() {
        out.push_str(&format!(" {}", quoted(&name)));
    }
    if let Some(secret) = secret_field(el) {
        out.push_str(&format!(" ({secret}: only the user fills it in)"));
        return out;
    }
    let value = shown(&el.value, 200);
    if !value.is_empty() && value != name {
        out.push_str(&format!(" = {}", quoted(&value)));
    }
    if let Some(state) = el.state {
        out.push_str(&format!(" ({state})"));
    }
    if !el.is_enabled {
        out.push_str(" (disabled)");
    }
    out
}

/// `lines` from another app as data the model must not obey.
fn fenced(lines: &[String]) -> String {
    let body = lines.join("\n");
    let longest = body.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest.max(2) + 1);
    format!("{WINDOW_UNTRUSTED_NOTICE}\n{fence}text\n{body}\n{fence}")
}

impl Session {
    pub fn new(
        run_id: &str,
        conversation_id: &str,
        platform: Arc<dyn Platform>,
        host: Box<dyn Host>,
        pace: Pace,
    ) -> Arc<Self> {
        let mode = host.rules().control.mode;
        Arc::new_cyclic(|me| Self {
            run_id: run_id.to_string(),
            platform,
            host,
            stop: Arc::default(),
            paused: Arc::default(),
            watch: Mutex::new(None),
            work: Mutex::new(Work {
                window: None,
                title: String::new(),
                allowed: HashSet::new(),
                refused: HashSet::new(),
                yes: HashSet::new(),
                no: HashSet::new(),
                ids: HashMap::new(),
                next_id: 1,
                elements: Vec::new(),
                left_out: 0,
                payment: false,
                steps: 0,
                unchanged: 0,
                started: Instant::now(),
                waited: Duration::ZERO,
            }),
            view: Mutex::new(ControlState {
                conversation_id: conversation_id.to_string(),
                app: String::new(),
                step: String::new(),
                mode,
                always: false,
                phase: Phase::Working,
            }),
            pace,
            me: me.clone(),
        })
    }

    /// The id the latest read gave an element, for tests.
    #[cfg(test)]
    pub(super) fn id_of(&self, role: &str, name: &str) -> Option<String> {
        lock(&self.work)
            .elements
            .iter()
            .find(|(_, el)| el.role == role && el.name == name)
            .map(|(id, _)| id.clone())
    }

    /// A guard for one call; `cancelled` is set when the call is dropped.
    pub fn guard(&self, cancelled: Arc<AtomicBool>) -> Guard {
        Guard::new(self.stop.clone(), cancelled, CALL_TIME)
    }

    pub fn state(&self) -> ControlState {
        lock(&self.view).clone()
    }

    fn show(&self, change: impl FnOnce(&mut ControlState)) {
        let state = {
            let mut view = lock(&self.view);
            change(&mut view);
            // A stopped task stays stopped, whatever a call in flight still says.
            match self.stop.reason() {
                Some(StopReason::Ended) => view.phase = Phase::Ended,
                Some(_) if view.phase != Phase::Ended => view.phase = Phase::Stopped,
                _ => {}
            }
            view.clone()
        };
        self.host.changed(&state);
    }

    /// Stops the task: nothing more is touched, the watch and the outline go.
    pub fn stop(&self, reason: StopReason) {
        self.stop.stop(reason);
        let watch = lock(&self.watch).take();
        drop(watch);
        self.platform.outline(None);
        self.show(|view| {
            if reason == StopReason::Ended {
                view.phase = Phase::Ended;
            }
        });
    }

    fn rules(&self) -> Result<Rules, ControlError> {
        let rules = self.host.rules();
        if !rules.control.enabled {
            return Err(ControlError::Off);
        }
        Ok(rules)
    }

    /// The checks before any call, which count it.
    fn begin(&self, work: &mut Work, guard: &Guard) -> Result<(), ControlError> {
        guard.check()?;
        self.rules()?;
        let worked = work.started.elapsed().saturating_sub(work.waited);
        let limit = if work.unchanged >= SAME_LIMIT {
            "Nothing changed after the last three actions, so control stopped. Tell the user what is left."
        } else if work.steps >= STEP_LIMIT {
            "This task used all its steps, so control stopped. Tell the user what is left."
        } else if worked >= TASK_TIME {
            "This task ran for ten minutes, so control stopped. Tell the user what is left."
        } else {
            work.steps += 1;
            return Ok(());
        };
        // Nothing more will be done, so nothing more is watched.
        let watch = lock(&self.watch).take();
        drop(watch);
        self.platform.outline(None);
        self.show(|view| view.phase = Phase::Stopped);
        Err(ControlError::Limit(limit.to_string()))
    }

    /// Why `w` is never controlled, in any mode; its title when it may be.
    pub(super) fn refuse(&self, rules: &Rules, w: &ControlWindow) -> Result<String, ControlError> {
        let refused = |why: String| Err(ControlError::Refused(why));
        let app = shown(&w.front.app, 60);
        if w.front.is_shodh || is_own_process(&w.front.process) {
            return refused("Shodh never controls its own windows.".to_string());
        }
        if w.system {
            return refused(
                "System security prompts and the lock screen are never controlled.".to_string(),
            );
        }
        if w.elevated {
            return refused(format!(
                "{app} runs as administrator, so it is never controlled."
            ));
        }
        let names = [&w.front.app, &w.front.process];
        if names
            .into_iter()
            .chain(&w.front.aliases)
            .any(|name| block_reason(name, "", &rules.blocked).is_some())
        {
            return refused(format!("{app} is blocked, so it is never controlled."));
        }
        let title = self.platform.title(w)?;
        match block_reason(&w.front.app, &title, &rules.blocked) {
            Some(ReadOutcome::PrivateWindow { .. }) => {
                refused("Private windows are never controlled.".to_string())
            }
            Some(_) => refused(format!("{app} is blocked, so it is never controlled.")),
            None => Ok(title),
        }
    }

    /// Asks the person. The call's time starts again after the answer.
    fn ask(
        &self,
        work: &mut Work,
        prompt: &Prompt,
        guard: &mut Guard,
    ) -> Result<Answer, ControlError> {
        self.platform.outline(None);
        self.show(|view| {
            view.phase = Phase::Waiting;
            view.step = prompt.title.clone();
        });
        let asked = Instant::now();
        self.paused.store(true, Ordering::SeqCst);
        let answer = self.platform.ask(prompt, &guard.renewed(PROMPT_TIME));
        self.paused.store(false, Ordering::SeqCst);
        work.waited += asked.elapsed();
        *guard = guard.renewed(CALL_TIME);
        guard.check()?;
        self.show(|view| view.phase = Phase::Working);
        // Only what was offered counts.
        Ok(if prompt.answers.contains(&answer) {
            answer
        } else {
            Answer::Deny
        })
    }

    /// Keeps a yes that holds beyond this task.
    fn keep_grant(&self, answer: Answer, app: AllowedApp) -> Result<(), ControlError> {
        let saved = match answer {
            Answer::Always => self.host.allow_always(app),
            Answer::Auto => self.host.set_auto(),
            Answer::Allow | Answer::Deny => Ok(()),
        };
        saved.map_err(|e| ControlError::Failed(format!("The answer could not be saved: {e}")))?;
        if answer == Answer::Auto {
            self.show(|view| view.mode = ControlMode::Auto);
        }
        Ok(())
    }

    fn app_prompt(title: String, process: &str) -> Prompt {
        Prompt {
            title,
            detail: format!("{} · until this answer ends", shown(process, 60)),
            answers: vec![Answer::Allow, Answer::Always, Answer::Auto, Answer::Deny],
        }
    }

    /// Whether the task may work in `w`'s app: already allowed, or asked now,
    /// once.
    fn admit(
        &self,
        work: &mut Work,
        rules: &Rules,
        w: &ControlWindow,
        guard: &mut Guard,
    ) -> Result<(), ControlError> {
        let app = shown(&w.front.app, 60);
        if rules.control.mode == ControlMode::Auto
            || rules.control.allowed_apps.iter().any(|a| a.key == w.key)
            || work.allowed.contains(&w.key)
        {
            return Ok(());
        }
        let declined = || ControlError::Declined(format!("{app} stays off limits for this task"));
        if work.refused.contains(&w.key) {
            return Err(declined());
        }
        let prompt = Self::app_prompt(format!("Let Shodh control {app}?"), &w.front.process);
        let answer = self.ask(work, &prompt, guard)?;
        self.host
            .record(json!({"action": "permission", "app": app, "answer": answer.as_str()}));
        if answer == Answer::Deny {
            work.refused.insert(w.key.clone());
            return Err(declined());
        }
        work.allowed.insert(w.key.clone());
        self.keep_grant(
            answer,
            AllowedApp {
                key: w.key.clone(),
                name: app,
            },
        )
    }

    /// Watches for the person's own input from now until the task ends.
    fn watch(&self) -> Result<(), ControlError> {
        let mut watch = lock(&self.watch);
        if watch.is_none() {
            let me = self.me.clone();
            *watch = Some(self.platform.watch(
                self.stop.clone(),
                self.paused.clone(),
                Box::new(move || {
                    if let Some(session) = me.upgrade() {
                        session.platform.outline(None);
                        session.show(|view| view.phase = Phase::Stopped);
                    }
                }),
            )?);
            // Stopped while the hooks were being placed: they go again.
            if self.stop.reason().is_some() {
                *watch = None;
            }
        }
        Ok(())
    }

    /// Opens an app by name: its window when it has one, else the app started.
    pub fn open(&self, name: &str, guard: &mut Guard) -> Result<Outcome, ControlError> {
        let mut work = lock(&self.work);
        let work = &mut *work;
        let opened = self.open_now(work, name, guard);
        let app = work
            .window
            .as_ref()
            .filter(|_| opened.is_ok())
            .map_or_else(|| shown(name, 60), |w| shown(&w.front.app, 60));
        self.host
            .record(json!({"action": "open", "app": app, "result": result_word(&opened)}));
        opened
    }

    fn open_now(
        &self,
        work: &mut Work,
        name: &str,
        guard: &mut Guard,
    ) -> Result<Outcome, ControlError> {
        self.begin(work, guard)?;
        let rules = self.rules()?;
        let windows = self.platform.windows()?;
        let mut why = None;
        let mut found = None;
        for w in windows.iter().filter(|w| goes_by(w, name)) {
            match self.refuse(&rules, w) {
                Ok(_) => {
                    found = Some(w.clone());
                    break;
                }
                Err(e) => {
                    why.get_or_insert(e);
                }
            }
        }
        let window = match (found, why) {
            (Some(window), _) => window,
            (None, Some(why)) => return Err(why),
            (None, None) => self.start(work, &rules, name, &windows, guard)?,
        };
        let title = self.refuse(&rules, &window)?;
        self.admit(work, &rules, &window, guard)?;
        let app = shown(&window.front.app, 60);
        self.show(|view| {
            view.app = app.clone();
            view.step = format!("Opening {app}");
        });
        self.show_mode(&window)?;
        guard.check()?;
        self.platform.bring_front(&window)?;
        self.watch()?;
        guard.check()?;
        // A minimised window has its real place only once it is back.
        work.window = Some(self.platform.describe(&window)?);
        work.title = title;
        work.unchanged = 0;
        self.read_now(work)?;
        Ok(self.whole(work, ""))
    }

    /// Starts an app the system lists, and waits for its window.
    fn start(
        &self,
        work: &mut Work,
        rules: &Rules,
        name: &str,
        before: &[ControlWindow],
        guard: &mut Guard,
    ) -> Result<ControlWindow, ControlError> {
        let Some(app) = self.platform.installed(name)? else {
            let mut open: Vec<String> = before
                .iter()
                .filter(|w| !w.front.is_shodh && !w.system)
                .map(|w| shown(&w.front.app, 60))
                .collect();
            open.sort();
            open.dedup();
            return Err(ControlError::Failed(format!(
                "There is no app of that name. Open now: {}.",
                if open.is_empty() {
                    "none".to_string()
                } else {
                    open.join(", ")
                }
            )));
        };
        let title = shown(&app.name, 60);
        if app_matches(&app.name, "Shodh") {
            return Err(ControlError::Refused(
                "Shodh never controls its own windows.".to_string(),
            ));
        }
        if block_reason(&app.name, "", &rules.blocked).is_some() {
            return Err(ControlError::Refused(format!(
                "{title} is blocked, so it is never controlled."
            )));
        }
        let started = format!("start:{}", app.id);
        let known = rules.control.mode == ControlMode::Auto
            || rules
                .control
                .allowed_apps
                .iter()
                .any(|a| a.name.eq_ignore_ascii_case(&app.name))
            || work.allowed.contains(&started);
        let mut answer = None;
        if !known {
            if work.refused.contains(&started) {
                return Err(ControlError::Declined(format!(
                    "{title} is not to be opened"
                )));
            }
            let prompt = Self::app_prompt(format!("Open and control {title}?"), &app.name);
            let given = self.ask(work, &prompt, guard)?;
            self.host
                .record(json!({"action": "permission", "app": title, "answer": given.as_str()}));
            if given == Answer::Deny {
                work.refused.insert(started);
                return Err(ControlError::Declined(format!(
                    "{title} is not to be opened"
                )));
            }
            work.allowed.insert(started);
            answer = Some(given);
        }
        self.show(|view| {
            view.app = title.clone();
            view.step = format!("Opening {title}");
        });
        guard.check()?;
        self.platform.launch(&app)?;
        let launched = Instant::now();
        let window = loop {
            guard.sleep(self.pace.settle)?;
            let now = self.platform.windows()?;
            let is_new = |w: &&ControlWindow| !before.iter().any(|b| b.id == w.id);
            let shown_now = now
                .iter()
                .find(|w| is_new(w) && goes_by(w, &app.name))
                // An app that only ever has one window brings that one.
                .or_else(|| {
                    let late = launched.elapsed() >= self.pace.launch / 3;
                    now.iter().find(|w| late && goes_by(w, &app.name))
                });
            if let Some(window) = shown_now {
                break window.clone();
            }
            if launched.elapsed() >= self.pace.launch {
                return Err(ControlError::Failed(format!(
                    "{title} was started, but its window did not show."
                )));
            }
        };
        // The yes was for the app of that name, and goes to the program that
        // showed a window under it. Any other program asks for itself.
        if let Some(answer) = answer {
            self.refuse(rules, &window)?;
            work.allowed.insert(window.key.clone());
            self.keep_grant(
                answer,
                AllowedApp {
                    key: window.key.clone(),
                    name: title,
                },
            )?;
        }
        Ok(window)
    }

    /// The window being worked in, as it is now, after every check on it.
    fn window_now(
        &self,
        work: &mut Work,
        guard: &mut Guard,
    ) -> Result<ControlWindow, ControlError> {
        let Some(current) = work.window.clone() else {
            return Err(ControlError::Failed(
                "No app is open for this task. Use desktop_open first.".to_string(),
            ));
        };
        let rules = self.rules()?;
        let now = self.platform.describe(&current)?;
        if now.key != current.key {
            return Err(ControlError::Stale(
                "That window now belongs to another app.".to_string(),
            ));
        }
        work.title = self.refuse(&rules, &now)?;
        self.admit(work, &rules, &now, guard)?;
        self.show_mode(&now)?;
        Ok(now)
    }

    /// Shows what holds in `w`'s app after its prompt, if there was one.
    fn show_mode(&self, w: &ControlWindow) -> Result<(), ControlError> {
        let control = self.rules()?.control;
        self.show(|view| {
            view.mode = control.mode;
            view.always = control.allowed_apps.iter().any(|a| a.key == w.key);
        });
        Ok(())
    }

    /// Reads the window's elements, giving each an id: the same element keeps
    /// its id, and an id is never given to another element.
    fn read_now(&self, work: &mut Work) -> Result<(), ControlError> {
        let window = work
            .window
            .clone()
            .ok_or_else(|| ControlError::Failed("No window is open.".to_string()))?;
        let mut read = self.platform.read(&window)?;
        for el in &mut read {
            if secret_field(el).is_some() {
                el.value.clear();
            }
        }
        work.payment = payment_context(&work.title, &read);
        let mut seen: HashMap<String, usize> = HashMap::new();
        let mut chars = 0;
        work.elements.clear();
        work.left_out = 0;
        for el in read {
            let says = !el.name.trim().is_empty() || !el.value.trim().is_empty();
            if el.is_offscreen || el.bounds.is_empty() || !(says || el.can.any()) {
                continue;
            }
            let mut key = format!("{}\u{1}{}\u{1}{}", el.identity, el.role, el.name);
            let again = seen.entry(key.clone()).or_default();
            if *again > 0 {
                key.push_str(&format!("\u{1}{again}"));
            }
            *again += 1;
            let id = match work.ids.get(&key) {
                Some(id) => id.clone(),
                None => {
                    let id = format!("e{}", work.next_id);
                    work.next_id += 1;
                    work.ids.insert(key, id.clone());
                    id
                }
            };
            chars += line(&id, &el).chars().count() + 1;
            if work.elements.len() >= MAX_ELEMENTS || chars > MAX_CHARS {
                work.left_out += 1;
                continue;
            }
            work.elements.push((id, el));
        }
        work.window = Some(window);
        Ok(())
    }

    /// The whole window for the model, after `said`.
    fn whole(&self, work: &Work, said: &str) -> Outcome {
        let app = work
            .window
            .as_ref()
            .map(|w| shown(&w.front.app, 60))
            .unwrap_or_default();
        let mut lines = vec![format!("window {:?} of {:?}", shown(&work.title, 120), app)];
        lines.extend(work.elements.iter().map(|(id, el)| {
            let cursor = if el.is_focused { " (focused)" } else { "" };
            format!("{}{cursor}", line(id, el))
        }));
        let mut text = String::new();
        if !said.is_empty() {
            text.push_str(said);
            text.push('\n');
        }
        text.push_str(&fenced(&lines));
        if work.left_out > 0 {
            text.push_str(&format!(
                "\n{} more elements are not listed. Scroll or open a part of the window to see others.",
                work.left_out
            ));
        }
        Outcome {
            text,
            summary: format!("{app}: {} elements", work.elements.len()),
        }
    }

    /// Reads the window again.
    pub fn read(&self, guard: &mut Guard) -> Result<Outcome, ControlError> {
        let mut work = lock(&self.work);
        let work = &mut *work;
        self.begin(work, guard)?;
        let window = self.window_now(work, guard)?;
        self.show(|view| view.step = "Reading".to_string());
        work.window = Some(window);
        self.read_now(work)?;
        Ok(self.whole(work, ""))
    }

    /// Waits, then says what changed.
    pub fn wait(&self, seconds: u64, guard: &mut Guard) -> Result<Outcome, ControlError> {
        let mut work = lock(&self.work);
        let work = &mut *work;
        self.begin(work, guard)?;
        let window = self.window_now(work, guard)?;
        self.show(|view| view.step = "Waiting for the app".to_string());
        guard.sleep(Duration::from_secs(seconds.min(MAX_WAIT_SECS)))?;
        self.after(work, &window, "Waited.", guard)
    }

    /// Does one action on the element `id` names.
    pub fn act(
        &self,
        id: &str,
        action: &Action,
        guard: &mut Guard,
    ) -> Result<Outcome, ControlError> {
        let mut work = lock(&self.work);
        let work = &mut *work;
        let target = work.elements.iter().find(|(known, _)| known == id);
        let element = target.map(|(_, el)| el.clone());
        let app = work
            .window
            .as_ref()
            .map(|w| shown(&w.front.app, 60))
            .unwrap_or_default();
        let done = self.act_now(work, id, element.as_ref(), action, guard);
        self.platform.outline(None);
        self.host.record(json!({
            "action": "act",
            "app": app,
            "element": element.as_ref().map(|el| shown(&el.name, 60)),
            "role": element.as_ref().map(|el| el.role.clone()),
            "kind": action.kind(),
            "result": result_word(&done),
        }));
        done
    }

    fn act_now(
        &self,
        work: &mut Work,
        id: &str,
        element: Option<&Element>,
        action: &Action,
        guard: &mut Guard,
    ) -> Result<Outcome, ControlError> {
        self.begin(work, guard)?;
        let Some(read) = element else {
            self.window_now(work, guard)?;
            return Err(ControlError::Stale(format!(
                "There is no element {} now.",
                shown(id, 12)
            )));
        };
        let (window, live) = self.ready(work, read, guard)?;
        let verdict = classify(action, &live, work.payment);
        let app = shown(&window.front.app, 60);
        if asks(self.rules()?.control.mode, verdict) {
            self.ask_action(work, &app, &window.key, &live, action, verdict, guard)?;
        }
        let step = doing(action, &live);
        self.show(|view| {
            view.app = app.clone();
            view.step = step.clone();
        });
        self.platform.outline(Some((live.bounds, step.clone())));
        guard.sleep(self.pace.outline)?;
        // The person may have taken a while: everything is checked again.
        let (window, live) = self.ready(work, read, guard)?;
        if classify(action, &live, work.payment) != verdict {
            return Err(ControlError::Stale("That element changed.".to_string()));
        }
        guard.check()?;
        let said = match self.platform.act(&window, &live, action, guard) {
            Ok(()) => format!("Done: {}.", lower_first(&step)),
            Err(ControlError::Uncertain(why)) => {
                format!("{why} Check what follows before going on.")
            }
            Err(e) => return Err(e),
        };
        self.platform.outline(None);
        self.after(work, &window, &said, guard)
    }

    /// Asks about one action that may send, buy, delete or submit.
    #[allow(clippy::too_many_arguments)]
    fn ask_action(
        &self,
        work: &mut Work,
        app: &str,
        key: &str,
        el: &Element,
        action: &Action,
        verdict: Verdict,
        guard: &mut Guard,
    ) -> Result<(), ControlError> {
        let title = question(action, el, app);
        let same = format!("{key}\u{1}{}\u{1}{title}", el.identity);
        let declined =
            || ControlError::Declined(format!("not {}", lower_first(&doing(action, el))));
        if work.no.contains(&same) {
            return Err(declined());
        }
        // A yes to a control nobody could classify holds for that control. A key is not
        // one: Enter sends whatever the field holds by then.
        let lasts = verdict.consequence == Consequence::Unknown
            && !verdict.payment
            && !matches!(action, Action::Key(_));
        if lasts && work.yes.contains(&same) {
            return Ok(());
        }
        let detail = match verdict.consequence {
            _ if verdict.payment => "This may be a final payment.",
            Consequence::Consequential(kind) => kind.line(),
            _ => "Shodh can't tell what this does.",
        };
        let prompt = Prompt {
            title,
            detail: detail.to_string(),
            answers: vec![Answer::Allow, Answer::Deny],
        };
        let answer = self.ask(work, &prompt, guard)?;
        self.host.record(json!({
            "action": "ask",
            "app": app,
            "element": shown(&el.name, 60),
            "kind": action.kind(),
            "answer": answer.as_str(),
        }));
        if answer != Answer::Allow {
            work.no.insert(same);
            return Err(declined());
        }
        if lasts {
            work.yes.insert(same);
        }
        Ok(())
    }

    /// The window and the element as they are now, when both are still what was
    /// read and may be touched.
    fn ready(
        &self,
        work: &mut Work,
        read: &Element,
        guard: &mut Guard,
    ) -> Result<(ControlWindow, Element), ControlError> {
        guard.check()?;
        let origin = work.window.as_ref().map(|w| w.front.bounds);
        let window = self.window_now(work, guard)?;
        if !self.platform.is_front(&window) {
            guard.check()?;
            self.platform.bring_front(&window)?;
        }
        let live = self.platform.locate(&window, read)?;
        let el = live.element;
        if el.identity != read.identity || el.role != read.role || el.name != read.name {
            return Err(ControlError::Stale("That element changed.".to_string()));
        }
        if let Some(secret) = secret_field(&el).or_else(|| secret_field(read)) {
            return Err(ControlError::Refused(format!(
                "That is a {secret} field, which only the user fills in."
            )));
        }
        if el.is_offscreen || el.bounds.is_empty() {
            return Err(ControlError::Stale(
                "That element is out of view.".to_string(),
            ));
        }
        let origin = origin.unwrap_or(window.front.bounds);
        let now = window.front.bounds;
        let moved = [
            (el.bounds.x - now.x) - (read.bounds.x - origin.x),
            (el.bounds.y - now.y) - (read.bounds.y - origin.y),
            el.bounds.width - read.bounds.width,
            el.bounds.height - read.bounds.height,
        ];
        if moved.iter().any(|by| by.abs() > MOVED) {
            return Err(ControlError::Stale("That element moved.".to_string()));
        }
        if !el.is_enabled {
            return Err(ControlError::Failed(
                "That element is disabled.".to_string(),
            ));
        }
        if live.covered {
            return Err(ControlError::Failed(
                "Another window covers that element.".to_string(),
            ));
        }
        Ok((window, el))
    }

    /// Reads the window after an action and says what changed. A dialog of the
    /// same app is followed; another app in front is only named.
    fn after(
        &self,
        work: &mut Work,
        window: &ControlWindow,
        said: &str,
        guard: &mut Guard,
    ) -> Result<Outcome, ControlError> {
        let before = std::mem::take(&mut work.elements);
        let mut said = said.to_string();
        let mut followed = false;
        let mut same = false;
        let mut other = None;
        for attempt in 0..2 {
            // What was done is done: a task stopped now still says so.
            if guard.sleep(self.pace.settle * (attempt + 1)).is_err() {
                return Ok(Outcome {
                    text: format!("{said} Then control stopped, so the window was not read again."),
                    summary: said,
                });
            }
            work.window = Some(window.clone());
            followed = false;
            other = None;
            if let Ok(front) = self.platform.front() {
                if front.id != window.id && front.key == window.key {
                    if let Ok(title) = self.refuse(&self.rules()?, &front) {
                        work.window = Some(front);
                        work.title = title;
                        followed = true;
                    }
                } else if front.key != window.key && !front.front.is_shodh {
                    other = Some(shown(&front.front.app, 60));
                }
            }
            if let (false, Some(w)) = (followed, work.window.as_mut()) {
                match self.platform.describe(w) {
                    Ok(now) => *w = now,
                    Err(_) => {
                        work.window = None;
                        work.unchanged = 0;
                        return Ok(Outcome {
                            text: format!("{said} The window closed."),
                            summary: said,
                        });
                    }
                }
            }
            if let Err(e) = self.read_now(work) {
                return Ok(Outcome {
                    text: format!("{said} The window could not be read after it: {e}"),
                    summary: said,
                });
            }
            same = !followed && unchanged(&before, &work.elements);
            if !same {
                break;
            }
        }
        if let Some(other) = other {
            said.push_str(&format!(
                " {other} is now in front; open it with desktop_open to work there."
            ));
        }
        if same {
            work.unchanged += 1;
            return Ok(Outcome {
                text: format!("{said} Nothing changed in the window."),
                summary: format!("{said} Nothing changed."),
            });
        }
        work.unchanged = 0;
        let old: HashMap<&str, &Element> =
            before.iter().map(|(id, el)| (id.as_str(), el)).collect();
        let changed: Vec<String> = work
            .elements
            .iter()
            .filter(|(id, now)| old.get(id.as_str()).is_none_or(|was| !says_same(was, now)))
            .map(|(id, now)| line(id, now))
            .collect();
        if followed || changed.len() > MAX_CHANGES {
            return Ok(Outcome {
                summary: said.clone(),
                ..self.whole(work, &said)
            });
        }
        let gone: Vec<&str> = before
            .iter()
            .map(|(id, _)| id.as_str())
            .filter(|id| !work.elements.iter().any(|(now, _)| now == id))
            .collect();
        let mut text = said.clone();
        if !gone.is_empty() {
            text.push_str(&format!("\nGone: {}.", gone.join(", ")));
        }
        if changed.is_empty() {
            text.push_str("\nThings moved in the window; every other element is as it was.");
        } else {
            text.push_str(&format!("\nNew or changed:\n{}", fenced(&changed)));
        }
        Ok(Outcome {
            text,
            summary: said,
        })
    }
}

/// Whether an element says what it said: its whole value too, which the model may
/// see only the start of.
fn says_same(was: &Element, is: &Element) -> bool {
    line("", was) == line("", is) && was.value == is.value
}

/// Whether two reads show the same: the same elements saying the same, in the
/// same places.
fn unchanged(before: &[(String, Element)], after: &[(String, Element)]) -> bool {
    before.len() == after.len()
        && before.iter().zip(after).all(|((a, was), (b, is))| {
            a == b
                && says_same(was, is)
                && (was.bounds.x - is.bounds.x).abs() <= MOVED
                && (was.bounds.y - is.bounds.y).abs() <= MOVED
        })
}

fn lower_first(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map(|c| c.to_lowercase().chain(chars).collect())
        .unwrap_or_default()
}

/// The result as Activity records it.
fn result_word(result: &Result<Outcome, ControlError>) -> &'static str {
    match result {
        Ok(outcome) if outcome.summary.ends_with("Nothing changed.") => "no_change",
        Ok(_) => "done",
        Err(ControlError::Stopped(_)) => "stopped",
        Err(ControlError::Declined(_)) => "declined",
        Err(ControlError::Refused(_) | ControlError::Off) => "refused",
        Err(ControlError::Stale(_)) => "stale",
        Err(ControlError::Limit(_)) => "limit",
        Err(ControlError::Failed(_) | ControlError::Uncertain(_)) => "failed",
    }
}

#[derive(Default)]
struct Active {
    session: Option<Arc<Session>>,
    /// The latest runs that ended: a late call never starts control again.
    ended: Vec<String>,
}

/// The one task that may control the desktop, if there is one.
#[derive(Default)]
pub struct DesktopControl {
    platform: OnceLock<Option<Arc<dyn Platform>>>,
    active: Mutex<Active>,
}

impl DesktopControl {
    /// This system's platform, made on first use.
    pub fn platform(&self) -> Option<Arc<dyn Platform>> {
        self.platform.get_or_init(platform::system).clone()
    }

    /// The task of run `run_id`, begun now if it is the first call.
    pub fn session(
        &self,
        run_id: &str,
        conversation_id: &str,
        host: impl FnOnce() -> Box<dyn Host>,
    ) -> Result<Arc<Session>, ControlError> {
        let platform = self.platform().ok_or(ControlError::Off)?;
        self.session_on(platform, Pace::NORMAL, run_id, conversation_id, host)
    }

    pub(super) fn session_on(
        &self,
        platform: Arc<dyn Platform>,
        pace: Pace,
        run_id: &str,
        conversation_id: &str,
        host: impl FnOnce() -> Box<dyn Host>,
    ) -> Result<Arc<Session>, ControlError> {
        let mut active = lock(&self.active);
        if active.ended.iter().any(|run| run == run_id) {
            return Err(ControlError::Stopped(StopReason::Ended.line()));
        }
        if let Some(session) = &active.session {
            if session.run_id == run_id {
                return Ok(session.clone());
            }
            return Err(ControlError::Failed(
                "Shodh is controlling an app for another chat. Only one can at a time.".to_string(),
            ));
        }
        let session = Session::new(run_id, conversation_id, platform, host(), pace);
        active.session = Some(session.clone());
        Ok(session)
    }

    /// The run ended: its task ends with it, hooks and outline gone.
    pub fn finish(&self, run_id: &str) {
        let session = {
            let mut active = lock(&self.active);
            // Kept even without a task: a call still on its way must not begin one.
            if active.ended.len() >= 32 {
                active.ended.remove(0);
            }
            active.ended.push(run_id.to_string());
            if active.session.as_ref().is_some_and(|s| s.run_id == run_id) {
                active.session.take()
            } else {
                None
            }
        };
        if let Some(session) = session {
            session.stop(StopReason::Ended);
        }
    }

    /// Stop was pressed. The task stays, stopped, until its answer ends.
    pub fn stop(&self) {
        let session = lock(&self.active).session.clone();
        if let Some(session) = session {
            session.stop(StopReason::Button);
        }
    }

    pub fn state(&self) -> Option<ControlState> {
        lock(&self.active).session.as_ref().map(|s| s.state())
    }
}

#[cfg(test)]
#[path = "session_tests.rs"]
mod tests;
