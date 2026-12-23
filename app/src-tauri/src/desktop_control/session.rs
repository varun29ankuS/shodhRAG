//! One task of desktop control: a run of the assistant, from its first
//! `desktop_open` until its answer ends or someone stops it. Every rule is
//! checked here, on every action, in this order: not stopped, control still on,
//! within the limits, the window's app allowed and never one of those always
//! refused, the element the one that was read and in plain sight, and what the
//! action does asked about when the mode says so. A key is judged by what has the
//! keyboard and a click by what is under it, not only by the element named.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::{json, Value};
use shodh_rag::harness::tools::desktop::WINDOW_UNTRUSTED_NOTICE;

use super::apps::{self, AppRule};
use super::classify::{
    address_bar, classify, command_line, opening, opens, payment_context, runs_paths, searches,
    secret_field, yes_lasts, Around, Consequence, Verdict,
};
use super::platform::{self, Platform};
use super::{
    shown, Action, Answer, ControlError, ControlWindow, Element, Guard, Key, Opens, Prompt,
    StopFlag, StopReason,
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
/// Kept free of what a result may hold for what is said around the elements: the
/// notice, the fence, the window's title, what was done and the ids that are gone.
const AROUND_CHARS: usize = 3_000;
/// The longest address a prompt shows; a longer one is not opened.
const MAX_ADDRESS: usize = 500;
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
    /// Where the text of the windows it works in goes, in one line.
    fn text_goes_to(&self) -> String;
    fn changed(&self, state: &ControlState);
    /// Adds a line to Activity.
    fn record(&self, payload: Value);
}

/// What a call gives the model and the transcript.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    pub text: String,
    pub summary: String,
    /// False when the app did not say whether the action was done.
    pub confirmed: bool,
}

impl Outcome {
    fn new(text: String, summary: String) -> Self {
        Self {
            text,
            summary,
            confirmed: true,
        }
    }
}

struct Work {
    window: Option<ControlWindow>,
    title: String,
    /// Apps allowed, and refused, for this task (their keys).
    allowed: HashSet<String>,
    refused: HashSet<String>,
    /// Apps worked in without a question, as the settings allow them.
    entered: HashSet<String>,
    /// The model had read text from outside the chat before the latest call, and the
    /// person was asked about an app since.
    outside: bool,
    outside_asked: bool,
    /// The apps whose windows were read (key and name): what one of them says may be what
    /// asks for the next.
    read_in: Vec<(String, String)>,
    /// The most characters a result may have, or its end is cut off.
    room: usize,
    /// The user's own words in the message this task began with.
    words: String,
    /// What was typed for the assistant in this task, by element, and last in a search
    /// field. Never leaves this process.
    typed: HashMap<String, String>,
    query: Option<String>,
    /// What was typed in an address bar and not opened yet.
    address: Option<String>,
    /// The element whose whole text the last action selected.
    all_selected: Option<String>,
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
    steps: u32,
    unchanged: u32,
    started: Instant,
    waited: Duration,
}

impl Work {
    /// What is known of `el` besides itself.
    fn around(&self, el: &Element, payment: bool) -> Around<'_> {
        Around {
            payment,
            typed: self.typed.get(&el.identity).map(String::as_str),
            query: self.query.as_deref(),
            address: self.address.as_deref(),
            words: &self.words,
            all_selected: self.all_selected.as_ref() == Some(&el.identity),
            toolbar: self.in_toolbar(el),
            opens: None,
        }
    }

    /// Whether `el` is a browser's own, outside every page it shows. A browser whose page
    /// was not read says nothing.
    fn in_toolbar(&self, el: &Element) -> bool {
        let browser = |w: &ControlWindow| apps::is_browser(&w.front.process);
        let mut pages = self
            .elements
            .iter()
            .filter(|(_, el)| el.role == "document")
            .peekable();
        self.window.as_ref().is_some_and(browser)
            && pages.peek().is_some()
            && pages.all(|(_, page)| !page.bounds.intersects(&el.bounds))
    }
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
        Action::SetText(_) => format!("Replace the text of {} in {app}?", label(el)),
        _ => format!("Press {} in {app}?", label(el)),
    }
}

/// Whether two looks at what an action reaches saw the same: for Enter, the same text
/// in it too, as that is what goes.
fn same_target(action: &Action, was: &Element, is: &Element) -> bool {
    was.identity == is.identity
        && was.role == is.role
        && was.name == is.name
        && (*action != Action::Key(Key::Enter) || was.value == is.value)
}

/// Why this action on this element is never done, in any mode.
fn never(action: &Action, el: &Element, w: &ControlWindow) -> Option<String> {
    if let Some(secret) = secret_field(el) {
        return Some(format!(
            "That is a {secret} field, which only the user fills in."
        ));
    }
    if command_line(el) {
        return Some("That is a terminal, which is never controlled.".to_string());
    }
    let runs = matches!(
        action,
        Action::SetText(_) | Action::Choose(_) | Action::Key(Key::Enter)
    );
    if runs && runs_paths(el, &w.front.process, &w.class) {
        return Some(
            "That field can run commands, so nothing is typed or opened in it. Open folders by \
             their place in the list."
                .to_string(),
        );
    }
    None
}

/// Whether an action asks in this mode.
pub fn asks(mode: ControlMode, verdict: Verdict) -> bool {
    verdict.payment
        || verdict.address
        || verdict.runs
        || (mode == ControlMode::Ask && verdict.consequence != Consequence::Harmless)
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
    if command_line(el) {
        out.push_str(" (a terminal: never controlled)");
        return out;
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
                entered: HashSet::new(),
                outside: false,
                outside_asked: false,
                read_in: Vec::new(),
                room: usize::MAX,
                words: String::new(),
                typed: HashMap::new(),
                query: None,
                address: None,
                all_selected: None,
                yes: HashSet::new(),
                no: HashSet::new(),
                ids: HashMap::new(),
                next_id: 1,
                elements: Vec::new(),
                left_out: 0,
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

    /// What the call that follows comes with: the user's own words, whether the model
    /// has read text from outside the chat, which may be what asks for it, and the most
    /// characters its result may have.
    pub fn told(&self, words: &str, outside: bool, room: usize) {
        let mut work = lock(&self.work);
        work.room = room;
        if work.words != words {
            work.words = words.to_string();
        }
        work.outside |= outside;
    }

    /// Takes away everything the task shows on the screen.
    fn clear_screen(&self) {
        self.platform.outline(None);
        self.platform.label(None);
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
        self.clear_screen();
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
        self.someone_there()?;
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
        self.clear_screen();
        self.show(|view| view.phase = Phase::Stopped);
        Err(ControlError::Limit(limit.to_string()))
    }

    /// Nothing is done on a screen nobody can see.
    fn someone_there(&self) -> Result<(), ControlError> {
        match self.platform.away() {
            Some(why) => Err(ControlError::Failed(format!(
                "{why}, so nothing was done. Tell the user what is left."
            ))),
            None => Ok(()),
        }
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
        if let AppRule::Never(why) = apps::rule(&w.front.process, &w.class, "") {
            return refused(why.to_string());
        }
        if w.elevated && self.platform.runs_elevated() {
            return refused(
                "Windows runs every app as administrator here (User Account Control is off), so \
                 desktop control cannot be used on this computer. The user can turn User Account \
                 Control on in Windows."
                    .to_string(),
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
        if let AppRule::Never(why) = apps::rule(&w.front.process, &w.class, &title) {
            return refused(why.to_string());
        }
        if let Some(manager) = apps::manager_in_title(&w.front.process, &title) {
            return refused(format!(
                "{app} shows {manager}, so it is not controlled now."
            ));
        }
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

    /// Asks once about an app, and keeps the answer. `narrow`: only yes for this answer
    /// or no, whatever the settings are. Auto is asked again as it is in Settings; a no
    /// to that brings the question back without it.
    fn ask_app(
        &self,
        work: &mut Work,
        app: &str,
        title: &str,
        process: &str,
        narrow: bool,
        guard: &mut Guard,
    ) -> Result<Answer, ControlError> {
        let mut lines = vec![
            shown(process, 60),
            self.host.text_goes_to(),
            "Allow lasts until this answer ends.".to_string(),
        ];
        if work.outside {
            lines.insert(
                1,
                "This chat has read files, pages or messages.".to_string(),
            );
        } else if let Some((_, read)) = work.read_in.last() {
            lines.insert(1, format!("Shodh has read text in {read}."));
        }
        let mut prompt = Prompt {
            title: title.to_string(),
            detail: lines.join("\n"),
            answers: if narrow {
                vec![Answer::Allow, Answer::Deny]
            } else {
                vec![Answer::Allow, Answer::Always, Answer::Auto, Answer::Deny]
            },
        };
        let answer = loop {
            let answer = self.ask(work, &prompt, guard)?;
            if answer != Answer::Auto
                || self.ask(work, &super::commands::auto_prompt(), guard)? == Answer::Allow
            {
                break answer;
            }
            prompt.answers.retain(|offered| *offered != Answer::Auto);
        };
        self.host
            .record(json!({"action": "permission", "app": app, "answer": answer.as_str()}));
        work.outside_asked |= work.outside || !work.read_in.is_empty();
        Ok(answer)
    }

    /// Whether opening the app `key` (`None`: one not running yet) needs a yes the
    /// settings cannot give: the model has read text from outside the chat, or in another
    /// app, and nobody was asked in this answer since. Once per answer, never more.
    fn must_ask(work: &Work, key: Option<&str>) -> bool {
        let elsewhere = work
            .read_in
            .iter()
            .any(|(read, _)| Some(read.as_str()) != key);
        (work.outside || elsewhere) && !work.outside_asked
    }

    /// Whether the task may work in `w`'s app: already allowed, or asked now,
    /// once. `entering`: it is being opened, not worked in already.
    fn admit(
        &self,
        work: &mut Work,
        rules: &Rules,
        w: &ControlWindow,
        entering: bool,
        guard: &mut Guard,
    ) -> Result<(), ControlError> {
        let app = shown(&w.front.app, 60);
        let declined = || ControlError::Declined(format!("{app} stays off limits for this task"));
        if work.refused.contains(&w.key) {
            return Err(declined());
        }
        if work.allowed.contains(&w.key) {
            return Ok(());
        }
        let known = rules.control.mode == ControlMode::Auto
            || rules.control.allowed_apps.iter().any(|a| a.key == w.key);
        let every_task = apps::rule(&w.front.process, &w.class, "") == AppRule::EachTask;
        let misled =
            entering && Self::must_ask(work, Some(&w.key)) && !work.entered.contains(&w.key);
        if known && !every_task && !misled {
            work.entered.insert(w.key.clone());
            return Ok(());
        }
        let title = format!("Let Shodh control {app}?");
        let narrow = known || every_task;
        let answer = self.ask_app(work, &app, &title, &w.front.process, narrow, guard)?;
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
                        session.clear_screen();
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
        self.refuse(&rules, &window)?;
        self.admit(work, &rules, &window, true, guard)?;
        // From the yes on, the person's input stops it.
        self.watch()?;
        let app = shown(&window.front.app, 60);
        self.show(|view| {
            view.app = app.clone();
            view.step = format!("Opening {app}");
        });
        self.show_mode(&window)?;
        guard.check()?;
        self.platform.bring_front(&window)?;
        guard.check()?;
        self.platform
            .label(Some(&format!("Shodh is using {app} · Esc stops")));
        // Stopped just then: what it took away does not come back.
        if let Err(stopped) = guard.check() {
            self.platform.label(None);
            return Err(stopped);
        }
        // A minimised window has its real place only once it is back.
        work.window = Some(self.platform.describe(&window)?);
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
        let rule = apps::start_rule(&app.name, &app.id);
        if let AppRule::Never(why) = rule {
            return Err(ControlError::Refused(why.to_string()));
        }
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
                .any(|a| a.name.eq_ignore_ascii_case(&app.name));
        let every_task = rule == AppRule::EachTask;
        let mut answer = None;
        if !work.allowed.contains(&started) && (!known || every_task || Self::must_ask(work, None))
        {
            if work.refused.contains(&started) {
                return Err(ControlError::Declined(format!(
                    "{title} is not to be opened"
                )));
            }
            let question = format!("Open and control {title}?");
            let narrow = known || every_task;
            let given = self.ask_app(work, &title, &question, &app.name, narrow, guard)?;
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
        self.watch()?;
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
        self.admit(work, &rules, &now, false, guard)?;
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
    /// its id, and an id is never given to another element. Every rule on the window is
    /// checked right before and after: an action can bring a password manager's tab.
    fn read_now(&self, work: &mut Work) -> Result<(), ControlError> {
        let window = work
            .window
            .clone()
            .ok_or_else(|| ControlError::Failed("No window is open.".to_string()))?;
        // Without a list, nothing of a window that turns out to be refused is used.
        work.elements.clear();
        work.left_out = 0;
        let rules = self.rules()?;
        self.refuse(&rules, &window)?;
        let mut read = self.platform.read(&window)?;
        work.title = self.refuse(&rules, &window)?;
        if !work.read_in.iter().any(|(key, _)| *key == window.key) {
            let app = shown(&window.front.app, 60);
            work.read_in.push((window.key.clone(), app));
        }
        let most = MAX_CHARS.min(work.room.saturating_sub(AROUND_CHARS));
        for el in &mut read {
            if secret_field(el).is_some() {
                el.value.clear();
            }
        }
        let mut seen: HashMap<String, usize> = HashMap::new();
        let mut chars = 0;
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
            if work.elements.len() >= MAX_ELEMENTS || chars > most {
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
        Outcome::new(text, format!("{app}: {} elements", work.elements.len()))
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
        // As it was read too: a password shown in plain letters is still one.
        if let Some(why) = never(action, read, &window) {
            return Err(ControlError::Refused(why));
        }
        let (verdict, target) = self.judge(work, &window, &live, action, guard)?;
        let app = shown(&window.front.app, 60);
        if asks(self.rules()?.control.mode, verdict) {
            self.ask_action(work, &app, &window.key, &target, action, verdict, guard)?;
        }
        let step = doing(action, &target);
        self.show(|view| {
            view.app = app.clone();
            view.step = step.clone();
        });
        self.platform.outline(Some((live.bounds, step.clone())));
        guard.sleep(self.pace.outline)?;
        // The person may have taken a while: everything is checked again.
        let (window, live) = self.ready(work, read, guard)?;
        let (again, now) = self.judge(work, &window, &live, action, guard)?;
        if again != verdict || !same_target(action, &target, &now) {
            return Err(ControlError::Stale("That element changed.".to_string()));
        }
        guard.check()?;
        let opened = opens(action, &now, &work.around(&now, false)).is_some();
        let landing = (now.identity != live.identity).then_some(&now);
        let done = self.platform.act(&window, &live, landing, action, guard);
        work.all_selected = None;
        if opened {
            work.address = None;
        }
        let (said, confirmed) = match done {
            Ok(()) => (format!("Done: {}.", lower_first(&step)), true),
            Err(ControlError::Uncertain(why)) => (
                format!("Not confirmed: {why} Check what follows before going on."),
                false,
            ),
            Err(e) => return Err(e),
        };
        match action {
            Action::SetText(text) => {
                if address_bar(&live) || address_bar(&now) {
                    work.address = Some(text.clone());
                } else if searches(&live) {
                    work.query = Some(text.clone());
                }
                work.typed.insert(now.identity.clone(), text.clone());
                work.typed.insert(live.identity.clone(), text.clone());
            }
            Action::Key(Key::SelectAll) => work.all_selected = Some(now.identity.clone()),
            _ => {}
        }
        self.platform.outline(None);
        let after = self.after(work, &window, &said, guard)?;
        Ok(Outcome { confirmed, ..after })
    }

    /// What `action` on `live` does and what it really reaches: `live`, or the part of it
    /// that has the keyboard or is under the pointer. The more serious of the two holds,
    /// and what is never touched is refused on both.
    fn judge(
        &self,
        work: &Work,
        window: &ControlWindow,
        live: &Element,
        action: &Action,
        guard: &Guard,
    ) -> Result<(Verdict, Element), ControlError> {
        let refuse = |el: &Element| match never(action, el, window) {
            Some(why) => Err(ControlError::Refused(why)),
            None => Ok(()),
        };
        // Before the keyboard is put anywhere.
        refuse(live)?;
        let landing = self.platform.landing(window, live, action, guard)?;
        if let Some(at) = &landing {
            refuse(at)?;
        }
        let opened = self.opened(window, action, live);
        let opened_there = landing
            .as_ref()
            .and_then(|at| self.opened(window, action, at));
        let verdict = |payment: bool| {
            let of = |el: &Element, opens: Option<Opens>| {
                let around = Around {
                    opens,
                    ..work.around(el, payment)
                };
                classify(action, el, &around)
            };
            match &landing {
                Some(at) => of(live, opened).stricter(of(at, opened_there)),
                None => of(live, opened),
            }
        };
        let mut told = verdict(false);
        // The page may have turned into a checkout since it was read.
        if told.consequence != Consequence::Harmless && !told.payment {
            let title = self.platform.title(window)?;
            if payment_context(&title, &self.platform.read(window)?) {
                told = verdict(true);
            }
        }
        Ok((told, landing.unwrap_or_else(|| live.clone())))
    }

    /// What `action` on `el` opens, in a File Explorer window.
    fn opened(&self, w: &ControlWindow, action: &Action, el: &Element) -> Option<Opens> {
        if !apps::is_file_explorer(&w.front.process) || w.class == apps::DIALOG {
            return None;
        }
        let named = opening(action, el)?;
        // The folders beside the list.
        if el.role == "tree item" {
            return Some(Opens::Folder);
        }
        Some(self.platform.opens(w, named))
    }

    /// The question about one action that may send, buy, delete or submit. What a
    /// browser is sent to is shown whole, or not opened.
    fn action_prompt(
        work: &Work,
        app: &str,
        el: &Element,
        action: &Action,
        verdict: Verdict,
    ) -> Result<Prompt, ControlError> {
        let entered = *action == Action::Key(Key::Enter);
        let text = el.value.split_whitespace().collect::<Vec<_>>().join(" ");
        let typed = work.typed.contains_key(&el.identity);
        let mut title = question(action, el, app);
        let detail = if verdict.address {
            let text = opens(action, el, &work.around(el, false)).map_or(text, |(all, _)| all);
            let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
            if text.is_empty() || shown(&text, MAX_ADDRESS) != text {
                return Err(ControlError::Refused(
                    "That address cannot be shown whole to the user, so it is not opened."
                        .to_string(),
                ));
            }
            title = format!("Go to this address in {app}?");
            text
        } else if verdict.runs {
            if opening(action, el).is_some_and(|named| !named.is_empty()) {
                title = format!("Open {} in {app}?", label(el));
            }
            "This may run a program.".to_string()
        } else {
            match verdict.consequence {
                _ if verdict.payment => "This may be a final payment.".to_string(),
                Consequence::Consequential(kind) => kind.line().to_string(),
                _ if entered && searches(el) && !text.is_empty() => {
                    format!("Searches for: {}", shown(&text, MAX_ADDRESS))
                }
                _ if entered && typed => "This may send it.".to_string(),
                _ => "Shodh can't tell what this does.".to_string(),
            }
        };
        Ok(Prompt {
            title,
            detail,
            answers: vec![Answer::Allow, Answer::Deny],
        })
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
        let prompt = Self::action_prompt(work, app, el, action, verdict)?;
        // An address is the same one wherever it is opened from.
        let on = if verdict.address {
            ""
        } else {
            el.identity.as_str()
        };
        let same = format!("{key}\u{1}{on}\u{1}{}\u{1}{}", prompt.title, prompt.detail);
        let declined =
            || ControlError::Declined(format!("not {}", lower_first(&doing(action, el))));
        if work.no.contains(&same) {
            return Err(declined());
        }
        // A yes to a control nobody could classify holds for that control, unless its
        // label only agrees to whatever the window asks by then. One to an address holds for
        // that address.
        let lasts = verdict.consequence == Consequence::Unknown
            && !verdict.payment
            && !verdict.runs
            && (verdict.address || yes_lasts(action, el));
        if lasts && work.yes.contains(&same) {
            return Ok(());
        }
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
        self.someone_there()?;
        let origin = work.window.as_ref().map(|w| w.front.bounds);
        let window = self.window_now(work, guard)?;
        if !self.platform.is_front(&window) {
            guard.check()?;
            self.platform.bring_front(&window)?;
        }
        let live = self.platform.locate(&window, read)?;
        // An element of a dialog obeys the rules of the dialog's own window and app.
        if let Some(own) = live.window.as_deref() {
            let rules = self.rules()?;
            self.refuse(&rules, own)?;
            self.admit(work, &rules, own, true, guard)?;
        }
        let el = live.element;
        if el.identity != read.identity || el.role != read.role || el.name != read.name {
            return Err(ControlError::Stale("That element changed.".to_string()));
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
                return Ok(Outcome::new(
                    format!("{said} Then control stopped, so the window was not read again."),
                    said,
                ));
            }
            work.window = Some(window.clone());
            followed = false;
            other = None;
            if let Ok(front) = self.platform.front() {
                if front.id != window.id && front.key == window.key {
                    if self.refuse(&self.rules()?, &front).is_ok() {
                        work.window = Some(front);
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
                        return Ok(Outcome::new(format!("{said} The window closed."), said));
                    }
                }
            }
            if let Err(e) = self.read_now(work) {
                return Ok(Outcome::new(
                    format!("{said} The window could not be read after it: {e}"),
                    said,
                ));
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
            return Ok(Outcome::new(
                format!("{said} Nothing changed in the window."),
                format!("{said} Nothing changed."),
            ));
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
        Ok(Outcome::new(text, said))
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
        Ok(outcome) if !outcome.confirmed => "not_confirmed",
        Ok(outcome) if outcome.summary.ends_with("Nothing changed.") => "no_change",
        Ok(_) => "done",
        Err(ControlError::Stopped(_)) => "stopped",
        Err(ControlError::Declined(_)) => "declined",
        Err(ControlError::Refused(_) | ControlError::Off) => "refused",
        Err(ControlError::Stale(_)) => "stale",
        Err(ControlError::Limit(_)) => "limit",
        Err(ControlError::Uncertain(_)) => "not_confirmed",
        Err(ControlError::Failed(_)) => "failed",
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
