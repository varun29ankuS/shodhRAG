//! The system behind desktop control. The rules are in [`super::session`]; an
//! implementation only reports what is there and does what it is told, but
//! asks the [`Guard`] itself right before it touches anything.

use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use super::{
    Action, Answer, ControlError, ControlWindow, Element, Guard, InstalledApp, Live, Opens, Prompt,
    StopFlag,
};
use crate::screen_context::ScreenRect;

#[cfg(windows)]
pub mod windows;

#[cfg(windows)]
pub use self::windows::NativeElement;

/// No live element exists on a system without a platform.
#[cfg(not(windows))]
#[derive(Debug, Clone)]
pub struct NativeElement;

pub trait Platform: Send + Sync {
    /// The windows open now, the front one first, without their titles.
    fn windows(&self) -> Result<Vec<ControlWindow>, ControlError>;
    /// The window in front now.
    fn front(&self) -> Result<ControlWindow, ControlError>;
    /// `w` as it is now: its app, its rights, where it is.
    fn describe(&self, w: &ControlWindow) -> Result<ControlWindow, ControlError>;
    /// `w`'s title. Asked only once its app is known not to be blocked.
    fn title(&self, w: &ControlWindow) -> Result<String, ControlError>;
    /// The app the system lists under this name, if there is one.
    fn installed(&self, name: &str) -> Result<Option<InstalledApp>, ControlError>;
    fn launch(&self, app: &InstalledApp) -> Result<(), ControlError>;
    fn bring_front(&self, w: &ControlWindow) -> Result<(), ControlError>;
    fn is_front(&self, w: &ControlWindow) -> bool;
    /// The elements of `w` and of the menus it has open.
    fn read(&self, w: &ControlWindow) -> Result<Vec<Element>, ControlError>;
    /// `el` as it is now, by its live handle. An element that is gone is
    /// [`ControlError::Stale`].
    fn locate(&self, w: &ControlWindow, el: &Element) -> Result<Live, ControlError>;
    /// What `action` on `el` really reaches, when that is not `el` itself: the part of
    /// it that has the keyboard, for a key (which first puts the keyboard on `el`), or
    /// the part of it under the pointer, for a click. `None`: `el` itself.
    fn landing(
        &self,
        w: &ControlWindow,
        el: &Element,
        action: &Action,
        guard: &Guard,
    ) -> Result<Option<Element>, ControlError>;
    /// What opening the item `named` in the File Explorer window `w` does, with what is
    /// selected there, as that opens too; "" is the selection alone.
    fn opens(&self, w: &ControlWindow, named: &str) -> Opens;
    /// Does `action`: through the accessibility API when the control offers it,
    /// else with real input after proving `el` is what is under that point.
    /// [`ControlError::Uncertain`] when it began and may not have finished.
    /// `landing` is what [`Platform::landing`] said and the rules were checked on:
    /// right before the input it is looked at again, and anything else is
    /// [`ControlError::Stale`].
    fn act(
        &self,
        w: &ControlWindow,
        el: &Element,
        landing: Option<&Element>,
        action: &Action,
        guard: &Guard,
    ) -> Result<(), ControlError>;
    /// Asks the person at this computer, and takes no other answer: input that
    /// a program made is ignored. Closing it, or `guard` failing, is Deny.
    fn ask(&self, prompt: &Prompt, guard: &Guard) -> Answer;
    /// Outlines a place on the screen with a caption, or takes the outline away.
    fn outline(&self, at: Option<(ScreenRect, String)>);
    /// Shows one line on the screen for the whole task, or takes it away: no click
    /// lands on it, and it is never over what is outlined.
    fn label(&self, text: Option<&str>);
    /// Why nobody can be watching the screen, if so: it is locked or off.
    fn away(&self) -> Option<&'static str>;
    /// Whether this app itself runs as administrator: with every other app doing so
    /// too, the system's User Account Control is off.
    fn runs_elevated(&self) -> bool;
    /// Watches for the person's own mouse and keyboard until dropped, stops the
    /// task at the first use, stops watching, and calls `stopped`. Keeps nothing
    /// of what was typed. While `paused` (a prompt is open), input is not a
    /// reason to stop; right after it only the moving hand is not.
    fn watch(
        &self,
        stop: Arc<StopFlag>,
        paused: Arc<AtomicBool>,
        stopped: Box<dyn FnOnce() + Send>,
    ) -> Result<Box<dyn Send>, ControlError>;
}

/// This system's platform; `None` where control does not exist.
pub fn system() -> Option<Arc<dyn Platform>> {
    #[cfg(windows)]
    {
        Some(Arc::new(self::windows::WindowsPlatform::new()))
    }
    #[cfg(not(windows))]
    {
        None
    }
}
