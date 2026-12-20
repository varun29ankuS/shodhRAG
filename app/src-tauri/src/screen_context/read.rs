//! One read of the front window, from the shortcut press to the stored read
//! and its Activity line.
//!
//! 1. The window in front. Shodh's own windows are never read.
//! 2. Blocked apps and private windows stop here, before anything is read.
//! 3. The accessibility tree, within [`WalkLimits::DEFAULT`].
//! 4. Too little text ([`filter::needs_ocr`]): the window's pixels, in
//!    memory, read by OCR; each line becomes an element placed on the screen.
//!    The image is dropped as soon as the lines are read.
//! 5. The selection and elements cut to the text budget; the read is kept in
//!    memory ([`ReadStore`]) and Activity records the app, how it was read and
//!    how many words: never the window's title or any of its text.
//!
//! The steps run against [`ScreenPlatform`], [`LineReader`] and
//! [`AuditSink`], so every rule here is tested without a screen.

use image::RgbaImage;
use serde_json::json;
use shodh_rag::audit::{AuditEventType, AuditRecord};
use shodh_rag::processing::ocr::LineBox;
use tauri::{AppHandle, Manager};

use super::filter;
use super::ocr::{OcrUnavailable, ScreenOcr};
use super::platform::{self, FrontWindow, PlatformError, WalkLimits, OCR_NEEDS_MACOS_14};
use super::store::ReadStore;
use super::{RawElement, ReadMethod, ReadOutcome, ScreenRect, WindowRead};
use crate::app_settings::ScreenPrefs;
use crate::audit_commands::AuditState;

/// How a read names a window whose app could not be told.
const UNKNOWN_APP: &str = "this window";

/// The front window, its tree and its pixels.
pub trait ScreenPlatform {
    fn front_window(&self) -> Result<FrontWindow, PlatformError>;
    /// The window's title, asked once its app is known not to be blocked.
    fn window_title(&self, w: &FrontWindow) -> String;
    fn read_accessibility(
        &self,
        w: &FrontWindow,
        limits: WalkLimits,
    ) -> Result<(Option<String>, Vec<RawElement>), PlatformError>;
    fn capture_window(&self, w: &FrontWindow) -> Result<RgbaImage, PlatformError>;
}

/// This computer's screen.
pub struct System;

impl ScreenPlatform for System {
    fn front_window(&self) -> Result<FrontWindow, PlatformError> {
        platform::front_window()
    }

    fn window_title(&self, w: &FrontWindow) -> String {
        platform::window_title(w)
    }

    fn read_accessibility(
        &self,
        w: &FrontWindow,
        limits: WalkLimits,
    ) -> Result<(Option<String>, Vec<RawElement>), PlatformError> {
        platform::read_accessibility(w, limits)
    }

    fn capture_window(&self, w: &FrontWindow) -> Result<RgbaImage, PlatformError> {
        platform::capture_window(w)
    }
}

/// Text lines with their boxes, from an image.
pub trait LineReader {
    fn lines(&self, img: &RgbaImage) -> Result<Vec<LineBox>, OcrUnavailable>;
}

impl LineReader for ScreenOcr {
    fn lines(&self, img: &RgbaImage) -> Result<Vec<LineBox>, OcrUnavailable> {
        ScreenOcr::lines(self, img)
    }
}

/// Where Activity lines go.
pub trait AuditSink {
    fn record(&self, record: AuditRecord);
}

impl AuditSink for AuditState {
    fn record(&self, record: AuditRecord) {
        AuditState::record(self, record);
    }
}

/// The Activity line of a read: the app, how it was read, how many words.
/// Never the window's title, the selection or any element's text.
pub fn read_record(app: &str, method: ReadMethod, words: usize) -> AuditRecord {
    AuditRecord::new(
        AuditEventType::ScreenRead,
        json!({
            "action": "read",
            "app": app,
            "method": method.as_str(),
            "words": words,
        }),
    )
}

/// What a platform failure means for the user.
fn outcome_of(error: &PlatformError, app: &str) -> ReadOutcome {
    match error {
        PlatformError::Elevated => ReadOutcome::Elevated {
            app: app.to_string(),
        },
        PlatformError::PermissionNeeded(permission) => ReadOutcome::PermissionNeeded(*permission),
        PlatformError::NotSupported(reason) if *reason == OCR_NEEDS_MACOS_14 => {
            ReadOutcome::OcrNeedsNewerMac
        }
        PlatformError::NotSupported(_) | PlatformError::Failed(_) => ReadOutcome::NoText {
            app: app.to_string(),
        },
    }
}

/// The OCR lines of `img` (a capture of a window at `window`) as elements
/// placed on the screen: image pixels scaled to the window's size (Windows:
/// both physical pixels; macOS: a capture in pixels of a window in points),
/// then moved to the window's origin.
fn placed_lines(lines: Vec<LineBox>, img: (u32, u32), window: ScreenRect) -> Vec<RawElement> {
    let sx = if img.0 > 0 {
        window.width / f64::from(img.0)
    } else {
        1.0
    };
    let sy = if img.1 > 0 {
        window.height / f64::from(img.1)
    } else {
        1.0
    };
    lines
        .into_iter()
        .map(|line| RawElement {
            role: "text".to_string(),
            name: line.text,
            value: String::new(),
            bounds: ScreenRect::new(
                window.x + f64::from(line.bounds.x) * sx,
                window.y + f64::from(line.bounds.y) * sy,
                f64::from(line.bounds.width) * sx,
                f64::from(line.bounds.height) * sy,
            ),
            is_password: false,
            is_offscreen: false,
            is_focused: false,
            handle: None,
        })
        .collect()
}

/// The window's text read by OCR, or why it could not be.
fn ocr_elements(
    platform: &impl ScreenPlatform,
    ocr: &impl LineReader,
    front: &FrontWindow,
) -> Result<Vec<RawElement>, PlatformError> {
    let lines = {
        let img = platform.capture_window(front)?;
        let size = img.dimensions();
        let lines = ocr.lines(&img).map_err(|e| match e {
            OcrUnavailable::NoModels => PlatformError::NotSupported("no OCR on this computer"),
            OcrUnavailable::Failed(reason) => PlatformError::Failed(reason),
        })?;
        (lines, size)
        // The image is dropped here, as soon as its lines are read.
    };
    Ok(placed_lines(lines.0, lines.1, front.bounds))
}

/// One read of the front window, through `platform`, `ocr` and `audit`.
/// Blocking: call from a blocking thread.
pub fn read_with(
    platform: &impl ScreenPlatform,
    ocr: &impl LineReader,
    audit: &impl AuditSink,
    store: &ReadStore,
    blocked_apps: &[String],
) -> ReadOutcome {
    let mut front = match platform.front_window() {
        Ok(front) => front,
        Err(e) => {
            tracing::warn!(error = %e, "screen read: no front window");
            return outcome_of(&e, UNKNOWN_APP);
        }
    };
    if front.is_shodh {
        return ReadOutcome::ShodhInFront;
    }
    let blocked = |title: &str| {
        filter::block_reason(&front.app, title, blocked_apps)
            .or_else(|| filter::block_reason(&front.process, title, blocked_apps))
    };
    // A blocked app first, before even its title is asked for (on macOS the
    // title comes from the app itself); then a private window, by its title.
    if let Some(outcome) = blocked("") {
        return outcome;
    }
    let title = platform.window_title(&front);
    if let Some(outcome) = blocked(&title) {
        return outcome;
    }
    front.title = title;
    let app = if front.app.trim().is_empty() {
        UNKNOWN_APP.to_string()
    } else {
        front.app.clone()
    };

    let (selection, mut elements, mut method) =
        match platform.read_accessibility(&front, WalkLimits::DEFAULT) {
            Ok((selection, elements)) => (selection, elements, ReadMethod::Accessibility),
            Err(e @ (PlatformError::Elevated | PlatformError::PermissionNeeded(_))) => {
                return outcome_of(&e, &app)
            }
            Err(e) => {
                tracing::warn!(error = %e, "screen read: the accessibility tree could not be read");
                (None, Vec::new(), ReadMethod::Accessibility)
            }
        };
    if filter::needs_ocr(&elements) {
        match ocr_elements(platform, ocr, &front) {
            Ok(lines) if !lines.is_empty() => {
                elements = lines;
                method = ReadMethod::Ocr;
            }
            Ok(_) => {}
            Err(e) => {
                tracing::info!(error = %e, "screen read: no OCR fallback");
                // What the tree had is still a read; with nothing at all, the
                // reason OCR could not run is the outcome.
                let tree_has_text = elements.iter().any(filter::keep);
                if !tree_has_text && selection.is_none() {
                    return outcome_of(&e, &app);
                }
            }
        }
    }

    let (selection, elements, handles) = filter::fit_budget_with_handles(
        selection.as_deref(),
        elements,
        crate::agent_session_commands::MAX_ATTACHED_CONTEXT_CHARS,
    );
    if selection.is_none() && elements.is_empty() {
        return ReadOutcome::NoText { app };
    }
    let words = filter::word_count(selection.as_deref(), &elements);
    let mut read = WindowRead {
        read_id: String::new(),
        app: app.clone(),
        title: front.title.clone(),
        window: front.bounds,
        selection,
        elements,
        method,
        words,
    };
    read.read_id = store.put(read.clone(), handles, *front.native());
    audit.record(read_record(&app, method, words));
    tracing::info!(method = method.as_str(), words, "screen read");
    ReadOutcome::Read(read)
}

/// One read of the front window, for the shortcut. Never called for the
/// agent: only the user's own shortcut starts a read.
pub async fn read_front_window(app: &AppHandle, prefs: &ScreenPrefs) -> ReadOutcome {
    let handle = app.clone();
    let blocked_apps = prefs.blocked_apps.clone();
    let read = tauri::async_runtime::spawn_blocking(move || {
        let (Some(ocr), Some(audit), Some(store)) = (
            handle.try_state::<ScreenOcr>(),
            handle.try_state::<AuditState>(),
            handle.try_state::<ReadStore>(),
        ) else {
            tracing::warn!("screen read: the app is still starting");
            return ReadOutcome::NoText {
                app: UNKNOWN_APP.to_string(),
            };
        };
        read_with(
            &System,
            ocr.inner(),
            audit.inner(),
            store.inner(),
            &blocked_apps,
        )
    })
    .await;
    read.unwrap_or_else(|e| {
        tracing::warn!(error = %e, "screen read: the read stopped");
        ReadOutcome::NoText {
            app: UNKNOWN_APP.to_string(),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use shodh_rag::processing::ocr::OcrBox;
    use std::cell::{Cell, RefCell};

    /// A screen of one window, with the tree, the pixels and the OCR lines
    /// a test gives it.
    struct FakeScreen {
        front: Result<FrontWindow, PlatformError>,
        tree: Result<(Option<String>, Vec<RawElement>), PlatformError>,
        capture: Result<(u32, u32), PlatformError>,
        walks: Cell<usize>,
        captures: Cell<usize>,
        titles: Cell<usize>,
    }

    impl FakeScreen {
        fn new(app: &str, title: &str) -> Self {
            Self {
                front: Ok(FrontWindow::for_test(
                    app,
                    title,
                    ScreenRect::new(100.0, 200.0, 800.0, 600.0),
                    false,
                )),
                tree: Ok((None, Vec::new())),
                capture: Ok((800, 600)),
                walks: Cell::new(0),
                captures: Cell::new(0),
                titles: Cell::new(0),
            }
        }
    }

    impl ScreenPlatform for FakeScreen {
        fn front_window(&self) -> Result<FrontWindow, PlatformError> {
            self.front.clone()
        }

        fn window_title(&self, w: &FrontWindow) -> String {
            assert!(
                filter::block_reason(&w.app, "", &[]).is_none(),
                "a blocked app's title was asked for: {}",
                w.app
            );
            self.titles.set(self.titles.get() + 1);
            w.title.clone()
        }

        fn read_accessibility(
            &self,
            w: &FrontWindow,
            _limits: WalkLimits,
        ) -> Result<(Option<String>, Vec<RawElement>), PlatformError> {
            assert!(
                filter::block_reason(&w.app, &w.title, &[]).is_none(),
                "a blocked window was walked: {}",
                w.app
            );
            self.walks.set(self.walks.get() + 1);
            self.tree.clone()
        }

        fn capture_window(&self, w: &FrontWindow) -> Result<RgbaImage, PlatformError> {
            assert!(filter::block_reason(&w.app, &w.title, &[]).is_none());
            self.captures.set(self.captures.get() + 1);
            self.capture
                .clone()
                .map(|(width, height)| RgbaImage::new(width, height))
        }
    }

    struct FakeOcr(Result<Vec<LineBox>, OcrUnavailable>);

    impl LineReader for FakeOcr {
        fn lines(&self, _img: &RgbaImage) -> Result<Vec<LineBox>, OcrUnavailable> {
            self.0.clone()
        }
    }

    #[derive(Default)]
    struct Recorded(RefCell<Vec<AuditRecord>>);

    impl AuditSink for Recorded {
        fn record(&self, record: AuditRecord) {
            self.0.borrow_mut().push(record);
        }
    }

    fn element(text: &str, y: f64) -> RawElement {
        RawElement {
            role: "text".into(),
            name: text.into(),
            value: String::new(),
            bounds: ScreenRect::new(120.0, y, 300.0, 20.0),
            is_password: false,
            is_offscreen: false,
            is_focused: false,
            handle: None,
        }
    }

    fn line(text: &str, x: f32, y: f32) -> LineBox {
        LineBox {
            text: text.to_string(),
            score: 0.9,
            bounds: OcrBox {
                x,
                y,
                width: 200.0,
                height: 18.0,
            },
        }
    }

    fn no_ocr() -> FakeOcr {
        FakeOcr(Err(OcrUnavailable::NoModels))
    }

    fn long_tree() -> Vec<RawElement> {
        (0..40)
            .map(|i| {
                element(
                    &format!("line {i} of the reviewer's comments"),
                    220.0 + 25.0 * i as f64,
                )
            })
            .collect()
    }

    #[test]
    fn shodh_in_front_reads_nothing_and_logs_nothing() {
        let mut screen = FakeScreen::new("Shodh", "Ask");
        screen.front = Ok(FrontWindow::for_test(
            "Shodh",
            "Ask",
            ScreenRect::new(0.0, 0.0, 800.0, 600.0),
            true,
        ));
        let audit = Recorded::default();
        let store = ReadStore::default();
        let outcome = read_with(&screen, &no_ocr(), &audit, &store, &[]);
        assert!(matches!(outcome, ReadOutcome::ShodhInFront));
        assert_eq!(screen.walks.get(), 0);
        assert_eq!(screen.captures.get(), 0);
        assert!(audit.0.borrow().is_empty());
    }

    #[test]
    fn blocked_app_is_never_walked() {
        // The fake screen panics if a blocked window is walked or captured, or
        // a blocked app's title is asked for.
        for (app, title, titles_asked) in [
            ("1Password", "Vault", 0),
            ("Microsoft Edge", "Bank - InPrivate", 1),
        ] {
            let screen = FakeScreen::new(app, title);
            let audit = Recorded::default();
            let outcome = read_with(&screen, &no_ocr(), &audit, &ReadStore::default(), &[]);
            assert!(
                matches!(
                    outcome,
                    ReadOutcome::Blocked { .. } | ReadOutcome::PrivateWindow { .. }
                ),
                "{outcome:?}"
            );
            assert_eq!(screen.walks.get(), 0);
            assert_eq!(screen.titles.get(), titles_asked, "{app}");
            assert!(audit.0.borrow().is_empty());
        }
        // The user's own list, matched by app or executable.
        let screen = FakeScreen::new("Slack", "general");
        let outcome = read_with(
            &screen,
            &no_ocr(),
            &Recorded::default(),
            &ReadStore::default(),
            &["slack.exe".to_string()],
        );
        assert!(
            matches!(outcome, ReadOutcome::Blocked { .. }),
            "{outcome:?}"
        );
        assert_eq!(screen.walks.get(), 0);
        assert_eq!(screen.titles.get(), 0);
    }

    #[test]
    fn thin_tree_falls_back_to_ocr_with_offset_bounds() {
        let mut screen = FakeScreen::new("Preview", "paper.pdf");
        screen.tree = Ok((None, vec![element("only five words in here", 220.0)]));
        let ocr = FakeOcr(Ok(vec![line(
            "Table 2 reports recall at ten for every corpus we tried",
            10.0,
            10.0,
        )]));
        let audit = Recorded::default();
        let store = ReadStore::default();
        let ReadOutcome::Read(read) = read_with(&screen, &ocr, &audit, &store, &[]) else {
            panic!("a read");
        };
        assert_eq!(read.method, ReadMethod::Ocr);
        assert_eq!(screen.captures.get(), 1);
        let first = &read.elements[0];
        assert_eq!((first.bounds.x, first.bounds.y), (110.0, 210.0));
        assert_eq!(first.id, "e1");
        // A capture at twice the window's size (a Retina screenshot of a
        // window in points) is scaled back to the window.
        let placed = placed_lines(
            vec![line("x", 10.0, 10.0)],
            (1600, 1200),
            ScreenRect::new(100.0, 200.0, 800.0, 600.0),
        );
        assert_eq!((placed[0].bounds.x, placed[0].bounds.y), (105.0, 205.0));
        assert_eq!(placed[0].bounds.width, 100.0);
        // The read is kept under the id it was given.
        assert!(store.get(&read.read_id).is_some());
    }

    #[test]
    fn a_full_tree_is_read_without_capturing() {
        let mut screen = FakeScreen::new("Google Chrome", "Reviewer 2 comments");
        screen.tree = Ok((Some("point 3".to_string()), long_tree()));
        let audit = Recorded::default();
        let ReadOutcome::Read(read) =
            read_with(&screen, &no_ocr(), &audit, &ReadStore::default(), &[])
        else {
            panic!("a read");
        };
        assert_eq!(read.method, ReadMethod::Accessibility);
        assert_eq!(screen.captures.get(), 0);
        assert_eq!(read.selection.as_deref(), Some("point 3"));
        assert_eq!(read.title, "Reviewer 2 comments");
        assert_eq!(audit.0.borrow().len(), 1);
    }

    #[test]
    fn audit_read_line_has_no_title() {
        let mut screen = FakeScreen::new("Google Chrome", "Secret plan - Reviewer 2");
        screen.tree = Ok((Some("selected words".to_string()), long_tree()));
        let audit = Recorded::default();
        let ReadOutcome::Read(read) =
            read_with(&screen, &no_ocr(), &audit, &ReadStore::default(), &[])
        else {
            panic!("a read");
        };
        let records = audit.0.borrow();
        assert_eq!(records.len(), 1);
        let record = &records[0];
        assert_eq!(record.event_type, AuditEventType::ScreenRead);
        let keys: Vec<&str> = record
            .payload
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        let mut sorted = keys.clone();
        sorted.sort_unstable();
        assert_eq!(sorted, ["action", "app", "method", "words"]);
        assert_eq!(record.payload["action"], "read");
        assert_eq!(record.payload["app"], "Google Chrome");
        assert_eq!(record.payload["method"], "accessibility");
        assert_eq!(record.payload["words"], read.words);
        let text = record.payload.to_string();
        for private in ["Secret plan", "Reviewer 2", "selected words", "comments"] {
            assert!(!text.contains(private), "{private} in {text}");
        }
    }

    #[test]
    fn nothing_readable_says_why() {
        // No tree text, OCR not installed: no text, and nothing recorded.
        let screen = FakeScreen::new("Paint", "Untitled");
        let audit = Recorded::default();
        let outcome = read_with(&screen, &no_ocr(), &audit, &ReadStore::default(), &[]);
        assert!(matches!(outcome, ReadOutcome::NoText { .. }), "{outcome:?}");
        assert!(audit.0.borrow().is_empty());
        // The capture needs a permission (macOS): the outcome says which.
        let mut screen = FakeScreen::new("Preview", "scan.pdf");
        screen.capture = Err(PlatformError::PermissionNeeded(
            crate::screen_context::Permission::ScreenRecording,
        ));
        let outcome = read_with(&screen, &no_ocr(), &audit, &ReadStore::default(), &[]);
        assert!(
            matches!(
                outcome,
                ReadOutcome::PermissionNeeded(crate::screen_context::Permission::ScreenRecording)
            ),
            "{outcome:?}"
        );
        // macOS 13: the OCR fallback is not available.
        let mut screen = FakeScreen::new("Preview", "scan.pdf");
        screen.capture = Err(PlatformError::NotSupported(OCR_NEEDS_MACOS_14));
        let outcome = read_with(&screen, &no_ocr(), &audit, &ReadStore::default(), &[]);
        assert!(
            matches!(outcome, ReadOutcome::OcrNeedsNewerMac),
            "{outcome:?}"
        );
        // An elevated window, and a lost Accessibility grant, stop the read.
        let mut screen = FakeScreen::new("Task Manager", "Task Manager");
        screen.tree = Err(PlatformError::Elevated);
        let outcome = read_with(&screen, &no_ocr(), &audit, &ReadStore::default(), &[]);
        assert!(
            matches!(outcome, ReadOutcome::Elevated { .. }),
            "{outcome:?}"
        );
        assert_eq!(screen.captures.get(), 0);
        let mut screen = FakeScreen::new("Mail", "Inbox");
        screen.tree = Err(PlatformError::PermissionNeeded(
            crate::screen_context::Permission::Accessibility,
        ));
        let outcome = read_with(&screen, &no_ocr(), &audit, &ReadStore::default(), &[]);
        assert!(
            matches!(
                outcome,
                ReadOutcome::PermissionNeeded(crate::screen_context::Permission::Accessibility)
            ),
            "{outcome:?}"
        );
        assert_eq!(screen.captures.get(), 0);
        assert!(audit.0.borrow().is_empty());
    }
}
