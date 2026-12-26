//! Screen context: text read from what is on the user's screen, locally.
//!
//! Nothing here runs until the user asks: the shortcut ([`hotkey`]) reads the
//! window in front at that moment ([`read`]), as text with positions: its
//! accessibility tree first ([`platform`]), its pixels read by OCR ([`ocr`])
//! when the tree carries too little text. Password fields and blocked apps
//! are never read ([`filter`]); no pixel is ever written to disk. A read is
//! kept in memory only ([`store`]) and recorded in Activity without the
//! window's title. The agent has no way to start a read of this kind; working
//! in an app the user let it use is `desktop_control`.
//!
//! [`ocr`] also reads pasted images.

pub mod commands;
pub mod filter;
pub mod hotkey;
pub mod ocr;
pub mod platform;
pub mod read;
pub mod store;

use serde::Serialize;

pub use platform::ElementHandle;

/// A rectangle on the screen. Windows: physical pixels of the virtual
/// screen. macOS: points of the global display space (the window server has
/// no global pixel space; anything drawn there later is placed in points).
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreenRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl ScreenRect {
    pub fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub fn right(&self) -> f64 {
        self.x + self.width
    }

    pub fn bottom(&self) -> f64 {
        self.y + self.height
    }

    /// No area (or a size that is not a number).
    pub fn is_empty(&self) -> bool {
        !(self.width > 0.0 && self.height > 0.0)
    }

    /// Whether the two rectangles share any area.
    pub fn intersects(&self, other: &ScreenRect) -> bool {
        !self.is_empty()
            && !other.is_empty()
            && self.x < other.right()
            && other.x < self.right()
            && self.y < other.bottom()
            && other.y < self.bottom()
    }

    pub(crate) fn centre(&self) -> (f64, f64) {
        (self.x + self.width / 2.0, self.y + self.height / 2.0)
    }

    /// The distance between the two rectangles' centres.
    pub fn distance_to(&self, other: &ScreenRect) -> f64 {
        let (ax, ay) = self.centre();
        let (bx, by) = other.centre();
        (ax - bx).hypot(ay - by)
    }
}

/// One element as the platform read it, before filtering. Never sent
/// anywhere: [`filter::fit_budget`] turns the kept ones into
/// [`ScreenElement`]s.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RawElement {
    /// What kind of element it is, in words ("button", "edit", "text").
    pub role: String,
    pub name: String,
    pub value: String,
    pub bounds: ScreenRect,
    pub is_password: bool,
    pub is_offscreen: bool,
    pub is_focused: bool,
    /// The live element, to find it again later (Show me). Opaque.
    #[serde(skip)]
    pub handle: Option<ElementHandle>,
}

impl RawElement {
    /// The element's text: its name and its value, each once.
    pub fn text(&self) -> String {
        let name = self.name.trim();
        let value = self.value.trim();
        match (name.is_empty(), value.is_empty()) {
            (true, true) => String::new(),
            (false, true) => name.to_string(),
            (true, false) => value.to_string(),
            (false, false) if name == value => name.to_string(),
            (false, false) => format!("{name}: {value}"),
        }
    }
}

/// One element of a read, as the model and the panel see it.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreenElement {
    /// `e1`, `e2`, … in output (reading) order; unique within one read.
    pub id: String,
    pub role: String,
    pub text: String,
    pub bounds: ScreenRect,
}

/// How a window was read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ReadMethod {
    Accessibility,
    Ocr,
}

impl ReadMethod {
    pub fn as_str(self) -> &'static str {
        match self {
            ReadMethod::Accessibility => "accessibility",
            ReadMethod::Ocr => "ocr",
        }
    }
}

/// A window read as text with positions.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowRead {
    pub read_id: String,
    /// The app's name as the user knows it ("Google Chrome").
    pub app: String,
    /// The window's title. Shown to the user; never stored in Activity or
    /// written to the log.
    pub title: String,
    pub window: ScreenRect,
    /// The text the user had selected, which leads the read.
    pub selection: Option<String>,
    pub elements: Vec<ScreenElement>,
    pub method: ReadMethod,
    pub words: usize,
}

/// An OS permission a read needs (macOS).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))] // only macOS asks for them
#[serde(rename_all = "camelCase")]
pub enum Permission {
    Accessibility,
    ScreenRecording,
}

/// What pressing the shortcut gave.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", content = "detail", rename_all = "camelCase")]
pub enum ReadOutcome {
    Read(WindowRead),
    /// Shodh itself was in front: nothing was read.
    ShodhInFront,
    /// A password manager, or an app the user blocked: never read.
    Blocked {
        app: String,
    },
    /// A private browsing window: never read.
    PrivateWindow {
        app: String,
    },
    /// The window runs as administrator; Shodh (not elevated) cannot read it.
    Elevated {
        app: String,
    },
    /// Nothing readable: no text in the tree and none found by OCR.
    NoText {
        app: String,
    },
    PermissionNeeded(Permission),
    /// The OCR fallback needs ScreenCaptureKit's screenshots (macOS 14).
    OcrNeedsNewerMac,
}

impl ReadOutcome {
    /// The outcome in one line, as the notice shows it (the panel shows the
    /// same lines once it exists).
    pub fn line(&self) -> String {
        match self {
            ReadOutcome::Read(read) => format!("Read {} · {} words", read.app, read.words),
            ReadOutcome::ShodhInFront => "Switch to the window you want to ask about.".to_string(),
            ReadOutcome::Blocked { app } => format!("Not read: {app} is blocked."),
            ReadOutcome::PrivateWindow { .. } => "Not read: private window.".to_string(),
            ReadOutcome::Elevated { .. } => {
                "Can't read windows running as administrator.".to_string()
            }
            ReadOutcome::NoText { app } => format!("No text found in {app}."),
            ReadOutcome::PermissionNeeded(Permission::Accessibility) => {
                "Shodh needs Accessibility to read windows.".to_string()
            }
            ReadOutcome::PermissionNeeded(Permission::ScreenRecording) => {
                "Shodh needs Screen Recording for this window.".to_string()
            }
            ReadOutcome::OcrNeedsNewerMac => "This window needs macOS 14 to read.".to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_element_says_its_name_and_value_once() {
        let el = |name: &str, value: &str| RawElement {
            role: "edit".into(),
            name: name.into(),
            value: value.into(),
            bounds: ScreenRect::new(0.0, 0.0, 10.0, 10.0),
            is_password: false,
            is_offscreen: false,
            is_focused: false,
            handle: None,
        };
        assert_eq!(el("Subject", "Reviewer 2").text(), "Subject: Reviewer 2");
        assert_eq!(el("Submit", "").text(), "Submit");
        assert_eq!(el("", " notes ").text(), "notes");
        assert_eq!(el("Same", "Same").text(), "Same");
        assert_eq!(el(" ", "").text(), "");
    }

    #[test]
    fn rectangles_overlap_only_with_shared_area() {
        let a = ScreenRect::new(0.0, 0.0, 10.0, 10.0);
        assert!(a.intersects(&ScreenRect::new(5.0, 5.0, 10.0, 10.0)));
        assert!(!a.intersects(&ScreenRect::new(10.0, 0.0, 10.0, 10.0)));
        assert!(!a.intersects(&ScreenRect::new(2.0, 2.0, 0.0, 4.0)));
        assert!(ScreenRect::new(0.0, 0.0, f64::NAN, 1.0).is_empty());
    }

    #[test]
    fn every_outcome_reads_as_one_line() {
        let outcomes = [
            ReadOutcome::ShodhInFront,
            ReadOutcome::Blocked {
                app: "1Password".into(),
            },
            ReadOutcome::PrivateWindow {
                app: "Microsoft Edge".into(),
            },
            ReadOutcome::Elevated {
                app: "Task Manager".into(),
            },
            ReadOutcome::NoText {
                app: "Paint".into(),
            },
            ReadOutcome::PermissionNeeded(Permission::Accessibility),
            ReadOutcome::PermissionNeeded(Permission::ScreenRecording),
            ReadOutcome::OcrNeedsNewerMac,
        ];
        for outcome in outcomes {
            let line = outcome.line();
            assert!(!line.is_empty() && !line.contains('\n'), "{line}");
        }
        assert_eq!(
            ReadOutcome::Blocked {
                app: "1Password".into()
            }
            .line(),
            "Not read: 1Password is blocked."
        );
        // A private window's line names neither the window nor the app.
        assert_eq!(
            ReadOutcome::PrivateWindow {
                app: "Microsoft Edge".into()
            }
            .line(),
            "Not read: private window."
        );
    }

    #[test]
    fn an_outcome_serializes_with_its_kind() {
        let value =
            serde_json::to_value(ReadOutcome::PermissionNeeded(Permission::ScreenRecording))
                .unwrap();
        assert_eq!(
            value,
            serde_json::json!({"kind": "permissionNeeded", "detail": "screenRecording"})
        );
        let value = serde_json::to_value(ReadOutcome::ShodhInFront).unwrap();
        assert_eq!(value, serde_json::json!({"kind": "shodhInFront"}));
    }
}
