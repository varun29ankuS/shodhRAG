//! Desktop control: the assistant working in another app, in view, for the
//! person who asked for it in this app (docs/superpowers/specs/
//! 2026-12-23-desktop-control-design.md).
//!
//! What keeps it safe is code, checked again on every action, never the
//! model's word:
//!
//! - [`session`] runs one task: which app it may touch, what has to be asked,
//!   whether the element is still the one that was read, the limits, Stop.
//! - [`apps`] says which apps and windows are never controlled in any mode.
//! - [`classify`] decides from an element's role, name and window whether an
//!   action sends, buys, deletes or submits, and which fields are never touched.
//! - [`platform`] is the system behind a trait: reading, acting, the prompt only
//!   a person can answer, the outline, and the watch for the person's own input.
//! - [`tools`] are the assistant's tools, given only to chats whose message was
//!   typed or spoken in this app's window.
//! - [`commands`] are the person's: Settings and Stop.
//!
//! Only Windows has a platform so far. Elsewhere the feature does not exist:
//! no tool, no switch.

// The core compiles on every system; only one with a platform uses all of it.
#![cfg_attr(not(windows), allow(dead_code))]

pub mod apps;
pub mod classify;
pub mod commands;
pub mod platform;
pub mod session;
pub mod tools;

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::screen_context::platform::FrontWindow;
use crate::screen_context::ScreenRect;

/// Whether this system has desktop control at all.
pub const SUPPORTED: bool = cfg!(windows);

/// A window control may consider, and what the refusals need to know of it.
#[derive(Debug, Clone)]
pub struct ControlWindow {
    /// The system's id for the window.
    pub id: isize,
    /// The window as a read describes it. Its title is empty until asked for.
    pub front: FrontWindow,
    /// The app's identity: its executable's full path (a Store app's package
    /// without its version). What "Always allow" remembers; never the name the
    /// app gives itself.
    pub key: String,
    /// The window's class, as its program registered it; [`apps::RUN_BOX`] for the
    /// Run box.
    pub class: String,
    /// The app runs as administrator, or its rights cannot be read.
    pub elevated: bool,
    /// A system security prompt, or the lock screen.
    pub system: bool,
}

/// What a control offers the accessibility API.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Patterns {
    pub invoke: bool,
    pub toggle: bool,
    pub value: bool,
    pub select: bool,
    pub expand: bool,
    pub scroll: bool,
}

impl Patterns {
    fn any(self) -> bool {
        self.invoke || self.toggle || self.value || self.select || self.expand || self.scroll
    }
}

/// One element of the window being worked in.
#[derive(Debug, Clone)]
pub struct Element {
    /// What kind of element it is, in words ("button", "edit").
    pub role: String,
    pub name: String,
    /// Empty for a password field, always.
    pub value: String,
    /// The name its developer gave it (an automation id), which people do not see.
    pub hint: String,
    pub bounds: ScreenRect,
    pub is_password: bool,
    pub is_offscreen: bool,
    pub is_enabled: bool,
    pub is_focused: bool,
    pub can: Patterns,
    /// "checked", "selected", "expanded"…, when the control has such a state.
    pub state: Option<&'static str>,
    /// The class its app gave it (a page's own class names, in a browser).
    pub class: String,
    /// It holds text that could not be read, so `value` says nothing of it.
    pub unread: bool,
    /// The system's identity of the live element: equal means the same element.
    pub identity: String,
    pub native: Option<platform::NativeElement>,
}

/// An element found again now.
#[derive(Debug, Clone)]
pub struct Live {
    pub element: Element,
    /// Another window lies over it.
    pub covered: bool,
    /// The top-level window it is in, when that is not the one being worked in: a
    /// dialog or a menu of its own.
    pub window: Option<Box<ControlWindow>>,
}

/// What opening something in File Explorer does, the least first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Opens {
    Folder,
    /// A file that only another app shows.
    File,
    /// It could not be told.
    Unknown,
    /// It can run code: a program, a script, a shortcut, a document with macros.
    Program,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Up,
    Down,
    Left,
    Right,
}

impl Direction {
    pub const ALL: [(&'static str, Direction); 4] = [
        ("up", Direction::Up),
        ("down", Direction::Down),
        ("left", Direction::Left),
        ("right", Direction::Right),
    ];
}

/// The keys control may press. No Windows key, no Alt, no app switching.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Enter,
    Tab,
    BackTab,
    Escape,
    Space,
    Backspace,
    Delete,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    SelectAll,
    Find,
    Save,
    Undo,
}

impl Key {
    pub const ALL: [(&'static str, Key); 19] = [
        ("enter", Key::Enter),
        ("tab", Key::Tab),
        ("shift+tab", Key::BackTab),
        ("escape", Key::Escape),
        ("space", Key::Space),
        ("backspace", Key::Backspace),
        ("delete", Key::Delete),
        ("up", Key::Up),
        ("down", Key::Down),
        ("left", Key::Left),
        ("right", Key::Right),
        ("home", Key::Home),
        ("end", Key::End),
        ("page_up", Key::PageUp),
        ("page_down", Key::PageDown),
        ("ctrl+a", Key::SelectAll),
        ("ctrl+f", Key::Find),
        ("ctrl+s", Key::Save),
        ("ctrl+z", Key::Undo),
    ];

    pub fn name(self) -> &'static str {
        Key::ALL
            .iter()
            .find(|(_, key)| *key == self)
            .map_or("key", |(name, _)| *name)
    }
}

/// One action on one element.
#[derive(Clone, PartialEq, Eq)]
pub enum Action {
    Press,
    SetText(String),
    /// Select the element, or the option of that name inside it.
    Choose(Option<String>),
    Scroll(Direction),
    Key(Key),
}

/// Never prints what is typed.
impl std::fmt::Debug for Action {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Action::SetText(text) => write!(f, "SetText({} characters)", text.chars().count()),
            other => f.write_str(other.kind()),
        }
    }
}

impl Action {
    /// The kind, as Activity records it.
    pub fn kind(&self) -> &'static str {
        match self {
            Action::Press => "press",
            Action::SetText(_) => "set_text",
            Action::Choose(_) => "choose",
            Action::Scroll(_) => "scroll",
            Action::Key(_) => "key",
        }
    }
}

/// An app that can be started, from the system's own list of apps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledApp {
    pub name: String,
    /// The system's id for it; never a path or a command the model gave.
    pub id: String,
}

/// Why control did not do something. Said to the model, so it never holds
/// typed text.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ControlError {
    #[error("{0}")]
    Stopped(&'static str),
    #[error("Desktop control is off. The user can turn it on in Settings → General.")]
    Off,
    #[error("The user said no: {0}. Do not ask again; go on without it or say what is left.")]
    Declined(String),
    /// Never allowed, in any mode.
    #[error("{0}")]
    Refused(String),
    /// The element or the window is not the one that was read.
    #[error("{0} Use desktop_read and pick from the new list.")]
    Stale(String),
    #[error("{0}")]
    Limit(String),
    #[error("{0}")]
    Failed(String),
    /// Begun, and not known to have finished.
    #[error("{0}")]
    Uncertain(String),
}

/// Why a task stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopReason {
    /// The person used the mouse or the keyboard.
    Person = 1,
    /// Stop was pressed.
    Button = 2,
    /// The answer ended.
    Ended = 3,
}

impl StopReason {
    fn line(self) -> &'static str {
        match self {
            StopReason::Person => {
                "The user took over, so control stopped. Do not act again; say what was done and what is left."
            }
            StopReason::Button => {
                "The user pressed Stop, so control stopped. Do not act again; say what was done and what is left."
            }
            StopReason::Ended => "This answer ended, so control stopped.",
        }
    }
}

/// Set once, by whoever stops the task first, and never cleared.
#[derive(Debug, Default)]
pub struct StopFlag(AtomicU8);

impl StopFlag {
    pub fn stop(&self, reason: StopReason) {
        let _ = self
            .0
            .compare_exchange(0, reason as u8, Ordering::SeqCst, Ordering::SeqCst);
    }

    pub fn reason(&self) -> Option<StopReason> {
        match self.0.load(Ordering::SeqCst) {
            0 => None,
            1 => Some(StopReason::Person),
            2 => Some(StopReason::Button),
            _ => Some(StopReason::Ended),
        }
    }
}

/// What one call must check before it touches anything: the task was not
/// stopped, the call was not dropped, its time is not up.
#[derive(Debug, Clone)]
pub struct Guard {
    stop: Arc<StopFlag>,
    cancelled: Arc<AtomicBool>,
    deadline: Instant,
}

impl Guard {
    pub fn new(stop: Arc<StopFlag>, cancelled: Arc<AtomicBool>, within: Duration) -> Self {
        Self {
            stop,
            cancelled,
            deadline: Instant::now() + within,
        }
    }

    /// The same call with its time counted anew.
    pub fn renewed(&self, within: Duration) -> Self {
        Self::new(self.stop.clone(), self.cancelled.clone(), within)
    }

    pub fn check(&self) -> Result<(), ControlError> {
        if let Some(reason) = self.stop.reason() {
            return Err(ControlError::Stopped(reason.line()));
        }
        if self.cancelled.load(Ordering::SeqCst) {
            return Err(ControlError::Stopped(StopReason::Ended.line()));
        }
        if Instant::now() >= self.deadline {
            return Err(ControlError::Failed(
                "The app took too long, so nothing more was done.".to_string(),
            ));
        }
        Ok(())
    }

    /// Waits `time`, checking all the while.
    pub fn sleep(&self, time: Duration) -> Result<(), ControlError> {
        let until = Instant::now() + time;
        loop {
            self.check()?;
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(());
            }
            std::thread::sleep(left.min(Duration::from_millis(20)));
        }
    }
}

/// What a person can answer on a prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Allow,
    Always,
    Auto,
    Deny,
}

impl Answer {
    pub fn label(self) -> &'static str {
        match self {
            Answer::Allow => "Allow",
            Answer::Always => "Always allow",
            Answer::Auto => "Auto",
            Answer::Deny => "Don't allow",
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Answer::Allow => "allow",
            Answer::Always => "always",
            Answer::Auto => "auto",
            Answer::Deny => "deny",
        }
    }
}

/// A question only a person at this computer can answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prompt {
    pub title: String,
    pub detail: String,
    pub answers: Vec<Answer>,
}

/// Text from another app, made safe to show in a prompt or a status line: one
/// line, no invisible characters, cut to `max`.
pub fn shown(text: &str, max: usize) -> String {
    let clean: String = text
        .chars()
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .filter(|c| !c.is_control() && !classify::invisible(*c))
        .collect();
    let line = clean.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= max {
        return line;
    }
    let cut: String = line.chars().take(max.saturating_sub(1)).collect();
    format!("{}…", cut.trim_end())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_reason_to_stop_stays() {
        let flag = StopFlag::default();
        assert_eq!(flag.reason(), None);
        flag.stop(StopReason::Person);
        flag.stop(StopReason::Ended);
        assert_eq!(flag.reason(), Some(StopReason::Person));
    }

    #[test]
    fn a_guard_fails_once_stopped_dropped_or_late() {
        let long = Duration::from_secs(60);
        let stop = Arc::new(StopFlag::default());
        let cancelled = Arc::new(AtomicBool::new(false));
        let guard = Guard::new(stop.clone(), cancelled.clone(), long);
        assert!(guard.check().is_ok());
        cancelled.store(true, Ordering::SeqCst);
        assert!(matches!(guard.check(), Err(ControlError::Stopped(_))));
        cancelled.store(false, Ordering::SeqCst);
        stop.stop(StopReason::Button);
        assert!(guard.sleep(long).is_err(), "a stopped wait ends at once");
        let late = Guard::new(Arc::default(), Arc::default(), Duration::ZERO);
        assert!(matches!(late.check(), Err(ControlError::Failed(_))));
    }

    #[test]
    fn typed_text_is_never_printed() {
        let printed = format!("{:?}", Action::SetText("hunter2".into()));
        assert_eq!(printed, "SetText(7 characters)");
    }

    #[test]
    fn text_from_an_app_is_one_short_clean_line() {
        assert_eq!(shown("Save\n\tall\u{202e}\u{200b} now", 40), "Save all now");
        assert_eq!(shown("abcdefghij", 5), "abcd…");
    }

    #[test]
    fn every_key_and_direction_has_its_own_name() {
        for (name, key) in Key::ALL {
            assert_eq!(key.name(), name);
        }
        assert_eq!(Direction::ALL.len(), 4);
    }
}
