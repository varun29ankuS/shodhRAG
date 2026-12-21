//! One read of the front window, from the shortcut press to the stored read
//! and its Activity line.
//!
//! 1. The window in front when the shortcut was pressed (its handle is taken
//!    in the handler). Shodh's own windows are never read.
//! 2. Blocked apps stop here, before even their title is asked for; private
//!    windows stop at their title. A title that cannot be read stops the read.
//! 3. The accessibility tree, within [`WalkLimits::DEFAULT`].
//! 4. Too little text ([`filter::needs_ocr`]): the window's pixels, in
//!    memory, with every password field the tree found painted out, read by
//!    OCR; a line that touches a password field is dropped, and each other
//!    line becomes an element placed on the screen. The image is dropped as
//!    soon as the lines are read. Without a tree (it could not be read) there
//!    is no OCR either: nothing would say where a password field is.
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
use super::platform::{
    self, FrontWindow, NativeWindow, PlatformError, WalkLimits, OCR_NEEDS_MACOS_14,
};
use super::store::ReadStore;
use super::{RawElement, ReadMethod, ReadOutcome, ScreenRect, WindowRead};
use crate::app_settings::ScreenPrefs;
use crate::audit_commands::AuditState;

/// How a read names a window whose app could not be told.
const UNKNOWN_APP: &str = "this window";

/// The front window, its tree and its pixels.
pub trait ScreenPlatform {
    /// The window behind the handle taken at the press, its title empty.
    fn describe(&self, native: &NativeWindow) -> Result<FrontWindow, PlatformError>;
    /// The window's title, asked once its app is known not to be blocked.
    fn window_title(&self, w: &FrontWindow) -> Result<String, PlatformError>;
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
    fn describe(&self, native: &NativeWindow) -> Result<FrontWindow, PlatformError> {
        platform::describe(native)
    }

    fn window_title(&self, w: &FrontWindow) -> Result<String, PlatformError> {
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

/// How far past a password field's bounds its pixels are painted out, and a
/// line touching it is dropped (screen units): a field's border and focus
/// ring, and text drawn a little outside it.
const SECRET_MARGIN: f64 = 4.0;

/// The password fields of a tree, where they are on the screen (with
/// [`SECRET_MARGIN`]).
fn secret_areas(elements: &[RawElement]) -> Vec<ScreenRect> {
    elements
        .iter()
        .filter(|e| e.is_password && !e.bounds.is_empty())
        .map(|e| {
            ScreenRect::new(
                e.bounds.x - SECRET_MARGIN,
                e.bounds.y - SECRET_MARGIN,
                e.bounds.width + 2.0 * SECRET_MARGIN,
                e.bounds.height + 2.0 * SECRET_MARGIN,
            )
        })
        .collect()
}

/// Paints `areas` (on the screen) white on `img`, a capture of the screen
/// rectangle `shown`, so no OCR ever sees what is in them.
pub fn paint_out(img: &mut RgbaImage, shown: ScreenRect, areas: &[ScreenRect]) {
    if shown.is_empty() || img.width() == 0 || img.height() == 0 {
        return;
    }
    let sx = f64::from(img.width()) / shown.width;
    let sy = f64::from(img.height()) / shown.height;
    for area in areas {
        let x0 = ((area.x - shown.x) * sx).floor().max(0.0) as u32;
        let y0 = ((area.y - shown.y) * sy).floor().max(0.0) as u32;
        let x1 = ((area.right() - shown.x) * sx).ceil().max(0.0) as u32;
        let y1 = ((area.bottom() - shown.y) * sy).ceil().max(0.0) as u32;
        for y in y0..y1.min(img.height()) {
            for x in x0..x1.min(img.width()) {
                img.put_pixel(x, y, image::Rgba([255, 255, 255, 255]));
            }
        }
    }
}

/// The window's text read by OCR, with `secrets` (password fields on the
/// screen) painted out first and every line touching them dropped, or why it
/// could not be read.
fn ocr_elements(
    platform: &impl ScreenPlatform,
    ocr: &impl LineReader,
    front: &FrontWindow,
    secrets: &[ScreenRect],
) -> Result<Vec<RawElement>, PlatformError> {
    let lines = {
        let mut img = platform.capture_window(front)?;
        paint_out(&mut img, front.bounds, secrets);
        let size = img.dimensions();
        let lines = ocr.lines(&img).map_err(|e| match e {
            OcrUnavailable::NoModels => PlatformError::NotSupported("no OCR on this computer"),
            OcrUnavailable::Failed(reason) => PlatformError::Failed(reason),
        })?;
        (lines, size)
        // The image is dropped here, as soon as its lines are read.
    };
    Ok(placed_lines(lines.0, lines.1, front.bounds)
        .into_iter()
        .filter(|line| !secrets.iter().any(|secret| secret.intersects(&line.bounds)))
        .collect())
}

/// One read of the window `pressed` (taken when the shortcut was pressed),
/// through `platform`, `ocr` and `audit`. Blocking: call from a blocking
/// thread.
pub fn read_with(
    platform: &impl ScreenPlatform,
    pressed: Result<NativeWindow, PlatformError>,
    ocr: &impl LineReader,
    audit: &impl AuditSink,
    store: &ReadStore,
    blocked_apps: &[String],
) -> ReadOutcome {
    let mut front = match pressed.and_then(|native| platform.describe(&native)) {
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
        std::iter::once(&front.app)
            .chain(std::iter::once(&front.process))
            .chain(front.aliases.iter())
            .find_map(|name| filter::block_reason(name, title, blocked_apps))
            .map(|outcome| match outcome {
                // Named as the user knows the app, whichever name matched.
                ReadOutcome::Blocked { .. } => ReadOutcome::Blocked {
                    app: front.app.clone(),
                },
                ReadOutcome::PrivateWindow { .. } => ReadOutcome::PrivateWindow {
                    app: front.app.clone(),
                },
                other => other,
            })
    };
    let app = if front.app.trim().is_empty() {
        UNKNOWN_APP.to_string()
    } else {
        front.app.clone()
    };
    // A blocked app first, before even its title is asked for (on macOS the
    // title comes from the app itself); then a private window, by its title.
    if let Some(outcome) = blocked("") {
        return outcome;
    }
    let title = match platform.window_title(&front) {
        Ok(title) => title,
        Err(e) => {
            // No title, no private-window check: nothing is read.
            tracing::warn!(error = %e, "screen read: the window's title could not be read");
            return outcome_of(&e, &app);
        }
    };
    if let Some(outcome) = blocked(&title) {
        return outcome;
    }
    front.title = title;

    let (selection, mut elements) = match platform.read_accessibility(&front, WalkLimits::DEFAULT) {
        Ok(read) => read,
        Err(e) => {
            // Without a tree nothing says where a password field is, so the
            // window's pixels are not read either.
            tracing::warn!(error = %e, "screen read: the accessibility tree could not be read");
            return outcome_of(&e, &app);
        }
    };
    let mut method = ReadMethod::Accessibility;
    if filter::needs_ocr(&elements) {
        let secrets = secret_areas(&elements);
        match ocr_elements(platform, ocr, &front, &secrets) {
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

/// One read of the window that was in front when the shortcut was pressed
/// (`pressed`, taken in the shortcut's handler). Never called for the agent:
/// only the user's own shortcut starts a read.
pub async fn read_front_window(
    app: &AppHandle,
    prefs: &ScreenPrefs,
    pressed: Result<NativeWindow, PlatformError>,
) -> ReadOutcome {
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
            pressed,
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
    use crate::screen_context::Permission;
    use shodh_rag::processing::ocr::OcrBox;
    use std::cell::{Cell, RefCell};

    const WINDOW: ScreenRect = ScreenRect {
        x: 100.0,
        y: 200.0,
        width: 800.0,
        height: 600.0,
    };

    /// A screen of one window, with the title, tree, pixels and OCR lines a
    /// test gives it. Its window starts with an empty title, as the platform
    /// describes it: a read that used the title before asking for it, or asked
    /// a blocked app for it, fails here.
    struct FakeScreen {
        front: Result<FrontWindow, PlatformError>,
        title: Result<String, PlatformError>,
        tree: Result<(Option<String>, Vec<RawElement>), PlatformError>,
        capture: Result<(u32, u32), PlatformError>,
        walks: Cell<usize>,
        captures: Cell<usize>,
        titles: Cell<usize>,
    }

    impl FakeScreen {
        fn new(app: &str, title: &str) -> Self {
            Self {
                front: Ok(FrontWindow::for_test(app, WINDOW, false)),
                title: Ok(title.to_string()),
                tree: Ok((None, Vec::new())),
                capture: Ok((800, 600)),
                walks: Cell::new(0),
                captures: Cell::new(0),
                titles: Cell::new(0),
            }
        }

        fn read(&self, ocr: &impl LineReader, audit: &Recorded, blocked: &[String]) -> ReadOutcome {
            read_with(
                self,
                Ok(NativeWindow::default()),
                ocr,
                audit,
                &ReadStore::default(),
                blocked,
            )
        }
    }

    fn blocked_anyhow(w: &FrontWindow, title: &str) -> bool {
        std::iter::once(&w.app)
            .chain(std::iter::once(&w.process))
            .chain(w.aliases.iter())
            .any(|name| filter::block_reason(name, title, &[]).is_some())
    }

    impl ScreenPlatform for FakeScreen {
        fn describe(&self, _native: &NativeWindow) -> Result<FrontWindow, PlatformError> {
            self.front.clone()
        }

        fn window_title(&self, w: &FrontWindow) -> Result<String, PlatformError> {
            assert!(
                !blocked_anyhow(w, ""),
                "a blocked app's title was asked for: {}",
                w.app
            );
            self.titles.set(self.titles.get() + 1);
            self.title.clone()
        }

        fn read_accessibility(
            &self,
            w: &FrontWindow,
            _limits: WalkLimits,
        ) -> Result<(Option<String>, Vec<RawElement>), PlatformError> {
            assert!(
                !blocked_anyhow(w, &w.title),
                "a blocked window was walked: {}",
                w.app
            );
            self.walks.set(self.walks.get() + 1);
            self.tree.clone()
        }

        fn capture_window(&self, w: &FrontWindow) -> Result<RgbaImage, PlatformError> {
            assert!(!blocked_anyhow(w, &w.title));
            self.captures.set(self.captures.get() + 1);
            self.capture
                .clone()
                .map(|(width, height)| RgbaImage::new(width, height))
        }
    }

    /// OCR that answers `lines` and keeps the image it was given.
    struct FakeOcr {
        lines: Result<Vec<LineBox>, OcrUnavailable>,
        seen: RefCell<Option<RgbaImage>>,
    }

    impl FakeOcr {
        fn answering(lines: Result<Vec<LineBox>, OcrUnavailable>) -> Self {
            Self {
                lines,
                seen: RefCell::new(None),
            }
        }
    }

    impl LineReader for FakeOcr {
        fn lines(&self, img: &RgbaImage) -> Result<Vec<LineBox>, OcrUnavailable> {
            *self.seen.borrow_mut() = Some(img.clone());
            self.lines.clone()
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
        FakeOcr::answering(Err(OcrUnavailable::NoModels))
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
        screen.front = Ok(FrontWindow::for_test("Shodh", WINDOW, true));
        let audit = Recorded::default();
        let outcome = screen.read(&no_ocr(), &audit, &[]);
        assert!(matches!(outcome, ReadOutcome::ShodhInFront));
        assert_eq!(screen.walks.get(), 0);
        assert_eq!(screen.captures.get(), 0);
        assert_eq!(screen.titles.get(), 0);
        assert!(audit.0.borrow().is_empty());
    }

    #[test]
    fn blocked_app_is_never_walked() {
        // The fake screen panics if a blocked window is walked or captured, or
        // a blocked app's title is asked for; its window's title is empty
        // until asked, so a private window is only found by asking.
        for (app, title, titles_asked) in [
            ("1Password", "Vault", 0),
            ("Microsoft Edge", "Bank - InPrivate", 1),
        ] {
            let screen = FakeScreen::new(app, title);
            let audit = Recorded::default();
            let outcome = screen.read(&no_ocr(), &audit, &[]);
            assert!(
                matches!(
                    outcome,
                    ReadOutcome::Blocked { .. } | ReadOutcome::PrivateWindow { .. }
                ),
                "{outcome:?}"
            );
            assert_eq!(screen.walks.get(), 0);
            assert_eq!(screen.captures.get(), 0);
            assert_eq!(screen.titles.get(), titles_asked, "{app}");
            assert!(audit.0.borrow().is_empty());
        }
        // The user's own list, matched by app or executable.
        let screen = FakeScreen::new("Slack", "general");
        let outcome = screen.read(&no_ocr(), &Recorded::default(), &["slack.exe".to_string()]);
        assert!(
            matches!(outcome, ReadOutcome::Blocked { .. }),
            "{outcome:?}"
        );
        assert_eq!(screen.walks.get(), 0);
        assert_eq!(screen.titles.get(), 0);
        // A Store app's frame host: the app inside is blocked by its own name,
        // and the frame's names (its aliases) are checked too.
        let mut screen = FakeScreen::new("Contoso Vault", "Vault");
        if let Ok(front) = screen.front.as_mut() {
            front.aliases = vec![
                "Application Frame Host".to_string(),
                "ApplicationFrameHost.exe".to_string(),
            ];
        }
        let outcome = screen.read(
            &no_ocr(),
            &Recorded::default(),
            &["ApplicationFrameHost".to_string()],
        );
        assert!(
            matches!(&outcome, ReadOutcome::Blocked { app } if app == "Contoso Vault"),
            "{outcome:?}"
        );
        assert_eq!(screen.titles.get(), 0);
    }

    #[test]
    fn a_title_that_cannot_be_read_stops_the_read() {
        let mut screen = FakeScreen::new("Firefox", "");
        screen.title = Err(PlatformError::Failed("the app did not answer".to_string()));
        screen.tree = Ok((None, long_tree()));
        let audit = Recorded::default();
        let outcome = screen.read(&no_ocr(), &audit, &[]);
        assert!(matches!(outcome, ReadOutcome::NoText { .. }), "{outcome:?}");
        assert_eq!(screen.walks.get(), 0);
        assert_eq!(screen.captures.get(), 0);
        assert!(audit.0.borrow().is_empty());
        // Without the permission the title needs, the user is told which.
        let mut screen = FakeScreen::new("Mail", "");
        screen.title = Err(PlatformError::PermissionNeeded(Permission::Accessibility));
        assert!(matches!(
            screen.read(&no_ocr(), &audit, &[]),
            ReadOutcome::PermissionNeeded(Permission::Accessibility)
        ));
    }

    #[test]
    fn thin_tree_falls_back_to_ocr_with_offset_bounds() {
        let mut screen = FakeScreen::new("Preview", "paper.pdf");
        screen.tree = Ok((None, vec![element("only five words in here", 220.0)]));
        let ocr = FakeOcr::answering(Ok(vec![line(
            "Table 2 reports recall at ten for every corpus we tried",
            10.0,
            10.0,
        )]));
        let audit = Recorded::default();
        let store = ReadStore::default();
        let ReadOutcome::Read(read) = read_with(
            &screen,
            Ok(NativeWindow::default()),
            &ocr,
            &audit,
            &store,
            &[],
        ) else {
            panic!("a read");
        };
        assert_eq!(read.method, ReadMethod::Ocr);
        assert_eq!(screen.captures.get(), 1);
        let first = &read.elements[0];
        assert_eq!((first.bounds.x, first.bounds.y), (110.0, 210.0));
        assert_eq!(first.id, "e1");
        // A capture at twice the window's size (a Retina screenshot of a
        // window in points) is scaled back to the window.
        let placed = placed_lines(vec![line("x", 10.0, 10.0)], (1600, 1200), WINDOW);
        assert_eq!((placed[0].bounds.x, placed[0].bounds.y), (105.0, 205.0));
        assert_eq!(placed[0].bounds.width, 100.0);
        // The read is kept under the id it was given.
        assert!(store.get(&read.read_id).is_some());
    }

    /// A login page is a thin tree, so it is read by OCR: the password field
    /// the tree found is painted out of the pixels before OCR sees them, and
    /// a line read inside it is dropped all the same.
    #[test]
    fn ocr_never_reads_a_password_field() {
        let mut screen = FakeScreen::new("Google Chrome", "Sign in");
        let mut password = element("Password", 300.0);
        password.value = "hunter2".into();
        password.is_password = true;
        screen.tree = Ok((None, vec![element("Sign in", 220.0), password]));
        // The field is at (120, 300, 300, 20) on the screen: (20, 100) in the
        // capture of the window at (100, 200).
        let ocr = FakeOcr::answering(Ok(vec![
            line(
                "Welcome back to the reviewing system of the conference",
                20.0,
                30.0,
            ),
            line("hunter2", 30.0, 101.0),
        ]));
        let audit = Recorded::default();
        let ReadOutcome::Read(read) = screen.read(&ocr, &audit, &[]) else {
            panic!("a read");
        };
        assert_eq!(read.method, ReadMethod::Ocr);
        let out = serde_json::to_string(&read).unwrap();
        assert!(!out.contains("hunter2"), "{out}");
        assert!(out.contains("Welcome back"), "{out}");
        // The pixels OCR saw: the field (and its margin) white, the rest as captured.
        let seen = ocr.seen.borrow();
        let seen = seen.as_ref().expect("OCR saw the capture");
        assert_eq!(seen.get_pixel(30, 110).0, [255, 255, 255, 255]);
        assert_eq!(seen.get_pixel(17, 97).0, [255, 255, 255, 255]);
        assert_eq!(seen.get_pixel(30, 30).0, [0, 0, 0, 0]);
        assert_eq!(seen.get_pixel(500, 110).0, [0, 0, 0, 0]);
    }

    #[test]
    fn painting_out_follows_the_capture_scale() {
        // A 2x capture (Retina) of the window: a field at (120, 300, 300, 20)
        // on the screen covers (40.., 200..) in the capture.
        let mut img = RgbaImage::new(1600, 1200);
        paint_out(
            &mut img,
            WINDOW,
            &[ScreenRect::new(120.0, 300.0, 300.0, 20.0)],
        );
        assert_eq!(img.get_pixel(40, 200).0, [255, 255, 255, 255]);
        assert_eq!(img.get_pixel(639, 239).0, [255, 255, 255, 255]);
        assert_eq!(img.get_pixel(641, 241).0, [0, 0, 0, 0]);
        assert_eq!(img.get_pixel(39, 199).0, [0, 0, 0, 0]);
        // An area partly off the capture is clipped, not a panic.
        paint_out(
            &mut img,
            WINDOW,
            &[ScreenRect::new(850.0, 750.0, 200.0, 200.0)],
        );
        assert_eq!(img.get_pixel(1599, 1199).0, [255, 255, 255, 255]);
    }

    #[test]
    fn without_a_tree_nothing_is_captured() {
        let mut screen = FakeScreen::new("Legacy App", "Main");
        screen.tree = Err(PlatformError::Failed("UI Automation timed out".to_string()));
        let ocr = FakeOcr::answering(Ok(vec![line("anything at all", 10.0, 10.0)]));
        let outcome = screen.read(&ocr, &Recorded::default(), &[]);
        assert!(matches!(outcome, ReadOutcome::NoText { .. }), "{outcome:?}");
        assert_eq!(screen.captures.get(), 0);
        assert!(ocr.seen.borrow().is_none());
    }

    #[test]
    fn a_full_tree_is_read_without_capturing() {
        let mut screen = FakeScreen::new("Google Chrome", "Reviewer 2 comments");
        screen.tree = Ok((Some("point 3".to_string()), long_tree()));
        let audit = Recorded::default();
        let ReadOutcome::Read(read) = screen.read(&no_ocr(), &audit, &[]) else {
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
        let ReadOutcome::Read(read) = screen.read(&no_ocr(), &audit, &[]) else {
            panic!("a read");
        };
        let records = audit.0.borrow();
        assert_eq!(records.len(), 1);
        let record = &records[0];
        assert_eq!(record.event_type, AuditEventType::ScreenRead);
        let mut keys: Vec<&str> = record
            .payload
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        assert_eq!(keys, ["action", "app", "method", "words"]);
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
        let outcome = screen.read(&no_ocr(), &audit, &[]);
        assert!(matches!(outcome, ReadOutcome::NoText { .. }), "{outcome:?}");
        assert!(audit.0.borrow().is_empty());
        // The capture needs a permission (macOS): the outcome says which.
        let mut screen = FakeScreen::new("Preview", "scan.pdf");
        screen.capture = Err(PlatformError::PermissionNeeded(Permission::ScreenRecording));
        let outcome = screen.read(&no_ocr(), &audit, &[]);
        assert!(
            matches!(
                outcome,
                ReadOutcome::PermissionNeeded(Permission::ScreenRecording)
            ),
            "{outcome:?}"
        );
        // macOS 13: the OCR fallback is not available.
        let mut screen = FakeScreen::new("Preview", "scan.pdf");
        screen.capture = Err(PlatformError::NotSupported(OCR_NEEDS_MACOS_14));
        let outcome = screen.read(&no_ocr(), &audit, &[]);
        assert!(
            matches!(outcome, ReadOutcome::OcrNeedsNewerMac),
            "{outcome:?}"
        );
        // An elevated window, and a lost Accessibility grant, stop the read.
        let mut screen = FakeScreen::new("Task Manager", "Task Manager");
        screen.tree = Err(PlatformError::Elevated);
        let outcome = screen.read(&no_ocr(), &audit, &[]);
        assert!(
            matches!(outcome, ReadOutcome::Elevated { .. }),
            "{outcome:?}"
        );
        assert_eq!(screen.captures.get(), 0);
        let mut screen = FakeScreen::new("Mail", "Inbox");
        screen.tree = Err(PlatformError::PermissionNeeded(Permission::Accessibility));
        let outcome = screen.read(&no_ocr(), &audit, &[]);
        assert!(
            matches!(
                outcome,
                ReadOutcome::PermissionNeeded(Permission::Accessibility)
            ),
            "{outcome:?}"
        );
        assert_eq!(screen.captures.get(), 0);
        // The window was gone by the time it was described.
        let outcome = read_with(
            &screen,
            Err(PlatformError::Failed("no window is in front".to_string())),
            &no_ocr(),
            &audit,
            &ReadStore::default(),
            &[],
        );
        assert!(matches!(outcome, ReadOutcome::NoText { .. }), "{outcome:?}");
        assert!(audit.0.borrow().is_empty());
    }
}
