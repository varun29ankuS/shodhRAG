//! The front window, its accessibility tree and its pixels, per OS.
//!
//! Every function here reads only when called, and is called only for a read
//! the user asked for ([`super::read`]). Captures stay in memory.
//!
//! - Windows (`windows.rs`): UI Automation from the window handle, on a
//!   dedicated COM thread; `PrintWindow` into a memory DC.
//! - macOS (`macos.rs`): the frontmost app's focused window through the
//!   accessibility API; ScreenCaptureKit screenshots (macOS 14+).
//! - Elsewhere: nothing can be read ([`PlatformError::NotSupported`]).

use std::time::Duration;

use super::{Permission, ScreenRect};

#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(windows)]
pub mod windows;

#[cfg(target_os = "macos")]
use self::macos as imp;
#[cfg(windows)]
use self::windows as imp;

pub use imp::{ElementHandle, NativeWindow};

/// The window in front when the user pressed the shortcut.
#[derive(Debug, Clone)]
pub struct FrontWindow {
    /// The app's name as the user knows it ("Google Chrome", "1Password").
    pub app: String,
    /// The app's executable file name ("chrome.exe"); blocked apps match it too.
    pub process: String,
    /// Other names the window's app goes by, which blocked apps match too: a
    /// Store app's frame host (Windows), the app's bundle id (macOS).
    pub aliases: Vec<String>,
    /// Empty until the app is known not to be blocked ([`window_title`]).
    /// Never logged or stored in Activity.
    pub title: String,
    pub bounds: ScreenRect,
    pub pid: u32,
    /// The window is Shodh's own.
    pub is_shodh: bool,
    pub(crate) native: NativeWindow,
}

impl FrontWindow {
    /// The window itself, to find it again later.
    pub fn native(&self) -> &NativeWindow {
        &self.native
    }

    /// A window with no native counterpart, for tests of the read pipeline.
    /// Its title is empty, as [`describe`] gives it: the read asks for it.
    #[cfg(test)]
    pub(crate) fn for_test(app: &str, bounds: ScreenRect, is_shodh: bool) -> Self {
        Self {
            app: app.to_string(),
            process: format!("{}.exe", app.to_lowercase()),
            aliases: Vec::new(),
            title: String::new(),
            bounds,
            pid: 4242,
            is_shodh,
            native: NativeWindow::default(),
        }
    }
}

/// How far an accessibility walk may go: a huge window (a long spreadsheet,
/// a chat log) is cut at these limits, never read whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WalkLimits {
    /// Elements visited, text or not.
    pub max_nodes: usize,
    /// Levels below the window.
    pub max_depth: usize,
    /// Time from the walk's start; checked before each element.
    pub budget: Duration,
}

impl WalkLimits {
    /// Desk-set from the spec ("a few hundred ms"): not yet measured on real
    /// apps; the PR that measures them records the numbers.
    pub const DEFAULT: WalkLimits = WalkLimits {
        max_nodes: 3_000,
        max_depth: 40,
        budget: Duration::from_millis(400),
    };
}

/// Why the platform could not read.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PlatformError {
    /// The window's process runs as administrator and Shodh does not.
    #[error("the window runs as administrator")]
    Elevated,
    #[error("the {0:?} permission is needed")]
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))] // only macOS asks for them
    PermissionNeeded(Permission),
    /// Not available here (an OS too old, or a platform without support).
    #[error("not supported: {0}")]
    NotSupported(&'static str),
    #[error("{0}")]
    Failed(String),
}

/// `NotSupported` reason of a capture on macOS before 14.
pub const OCR_NEEDS_MACOS_14: &str = "ocr-needs-macos-14";

/// The window in front now, as a handle only: cheap, so the shortcut's
/// handler takes it at the press, before anything else can take the front.
pub fn front_native() -> Result<NativeWindow, PlatformError> {
    imp::front_native()
}

/// The window `native` as a read sees it: its app, its process, where it is.
/// Its title is left empty ([`window_title`]).
pub fn describe(native: &NativeWindow) -> Result<FrontWindow, PlatformError> {
    imp::describe(native)
}

/// The window in front now, described.
#[cfg_attr(not(test), allow(dead_code))] // the shortcut takes the handle and describes it later
pub fn front_window() -> Result<FrontWindow, PlatformError> {
    describe(&front_native()?)
}

/// `w`'s title. Asked only once `w`'s app is known not to be blocked (on
/// macOS the title comes from the app itself). A title that cannot be read
/// is an error, never an empty title: the private-window check needs it.
pub fn window_title(w: &FrontWindow) -> Result<String, PlatformError> {
    imp::window_title(w)
}

/// The selected text and the elements of `w`'s accessibility tree, within
/// `limits`.
pub fn read_accessibility(
    w: &FrontWindow,
    limits: WalkLimits,
) -> Result<(Option<String>, Vec<super::RawElement>), PlatformError> {
    imp::read_accessibility(w, limits)
}

/// `w`'s pixels, in memory.
pub fn capture_window(w: &FrontWindow) -> Result<image::RgbaImage, PlatformError> {
    imp::capture_window(w)
}

/// The pixels of a rectangle of the screen, in memory.
#[cfg_attr(not(test), allow(dead_code))] // Show me's re-check calls it
pub fn capture_region(rect: ScreenRect) -> Result<image::RgbaImage, PlatformError> {
    imp::capture_region(rect)
}

/// Where the element is now; `None` when it is gone.
#[cfg_attr(not(test), allow(dead_code))] // Show me's re-check calls it
pub fn element_bounds_now(h: &ElementHandle) -> Option<ScreenRect> {
    imp::element_bounds_now(h)
}

/// Where the window is now; `None` when it is closed.
#[cfg_attr(not(test), allow(dead_code))] // Show me's re-check calls it
pub fn window_bounds_now(w: &NativeWindow) -> Option<ScreenRect> {
    imp::window_bounds_now(w)
}

/// Whether the window is in front now.
#[cfg_attr(not(test), allow(dead_code))] // Show me's re-check calls it
pub fn is_front(w: &NativeWindow) -> bool {
    imp::is_front(w)
}

/// Platforms without screen reading: every read says so.
#[cfg(not(any(windows, target_os = "macos")))]
mod unsupported {
    use super::{FrontWindow, PlatformError, WalkLimits};
    use crate::screen_context::{RawElement, ScreenRect};

    const REASON: &str = "screen reading needs Windows or macOS";

    /// No live element exists on this platform.
    #[derive(Debug, Clone)]
    pub struct ElementHandle;

    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
    pub struct NativeWindow;

    pub fn front_native() -> Result<NativeWindow, PlatformError> {
        Err(PlatformError::NotSupported(REASON))
    }

    pub fn describe(_native: &NativeWindow) -> Result<FrontWindow, PlatformError> {
        Err(PlatformError::NotSupported(REASON))
    }

    pub fn window_title(_w: &FrontWindow) -> Result<String, PlatformError> {
        Err(PlatformError::NotSupported(REASON))
    }

    pub fn read_accessibility(
        _w: &FrontWindow,
        _limits: WalkLimits,
    ) -> Result<(Option<String>, Vec<RawElement>), PlatformError> {
        Err(PlatformError::NotSupported(REASON))
    }

    pub fn capture_window(_w: &FrontWindow) -> Result<image::RgbaImage, PlatformError> {
        Err(PlatformError::NotSupported(REASON))
    }

    pub fn capture_region(_rect: ScreenRect) -> Result<image::RgbaImage, PlatformError> {
        Err(PlatformError::NotSupported(REASON))
    }

    pub fn element_bounds_now(_h: &ElementHandle) -> Option<ScreenRect> {
        None
    }

    pub fn window_bounds_now(_w: &NativeWindow) -> Option<ScreenRect> {
        None
    }

    pub fn is_front(_w: &NativeWindow) -> bool {
        false
    }
}
#[cfg(not(any(windows, target_os = "macos")))]
use self::unsupported as imp;
