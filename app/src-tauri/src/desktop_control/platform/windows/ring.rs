//! The outline around what is about to be touched, with one line saying what, and
//! the line that says the task is on: windows over every other, that no click ever
//! lands on.

use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::Duration;

use ::windows::core::{w, PCWSTR};
use ::windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use ::windows::Win32::Graphics::Gdi::{
    BeginPaint, CombineRgn, CreateRectRgn, DeleteObject, EndPaint, GetDC, GetMonitorInfoW,
    MonitorFromPoint, MonitorFromWindow, ReleaseDC, SetWindowRgn, DT_CALCRECT, DT_CENTER,
    DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, HMONITOR, HRGN, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    PAINTSTRUCT, RGN_DIFF, RGN_OR,
};
use ::windows::Win32::UI::HiDpi::GetDpiForSystem;
use ::windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetForegroundWindow, GetMessageW,
    GetWindowLongPtrW, PostMessageW, PostQuitMessage, SetLayeredWindowAttributes,
    SetWindowLongPtrW, SetWindowPos, GWLP_USERDATA, HMENU, HTTRANSPARENT, HWND_TOPMOST, LWA_ALPHA,
    MSG, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, WM_CLOSE, WM_DESTROY,
    WM_NCHITTEST, WM_PAINT, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP,
};

use super::draw::{self, Font};
use super::handle;
use crate::screen_context::platform::windows::PhysicalPixels;
use crate::screen_context::ScreenRect;

const CLASS: PCWSTR = w!("ShodhControlOutline");
/// How long the outline may take to show before the action goes on without it.
const SHOW_WAIT: Duration = Duration::from_secs(2);

/// A window over every other that no click lands on, until dropped.
struct Overlay {
    window: isize,
    thread: Option<JoinHandle<()>>,
}

/// The outline around what is about to be touched, with the step beside it.
pub struct Ring {
    /// Kept only to be dropped with it.
    _overlay: Overlay,
}

/// The line that says the task is on, for as long as it is.
pub struct Label {
    overlay: Overlay,
    text: String,
    size: (i32, i32),
    /// The screen it is on, without the taskbar.
    screen: RECT,
}

/// What the window draws.
struct Caption {
    text: String,
    /// In the window's own coordinates.
    area: RECT,
    font: Font,
}

/// Where the outline, its caption and the window that holds both go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Places {
    window: RECT,
    outer: RECT,
    inner: RECT,
    caption: RECT,
}

/// `caption` is its size. It goes above the outline, or below when there is no
/// room above on this screen, or inside its top when there is none at all.
fn places(target: RECT, line: i32, caption: (i32, i32), screen: RECT) -> Places {
    let inner = RECT {
        left: target.left - line,
        top: target.top - line,
        right: target.right + line,
        bottom: target.bottom + line,
    };
    let outer = RECT {
        left: inner.left - line,
        top: inner.top - line,
        right: inner.right + line,
        bottom: inner.bottom + line,
    };
    let (width, height) = caption;
    let left = outer.left.min(screen.right - width).max(screen.left);
    let top = if outer.top - height >= screen.top {
        outer.top - height
    } else if outer.bottom + height <= screen.bottom {
        outer.bottom
    } else {
        outer.top.max(screen.top)
    };
    let caption = RECT {
        left,
        top,
        right: left + width,
        bottom: top + height,
    };
    Places {
        window: RECT {
            left: outer.left.min(caption.left),
            top: outer.top.min(caption.top),
            right: outer.right.max(caption.right),
            bottom: outer.bottom.max(caption.bottom),
        },
        outer,
        inner,
        caption,
    }
}

fn within(area: RECT, window: &RECT) -> RECT {
    RECT {
        left: area.left - window.left,
        top: area.top - window.top,
        right: area.right - window.left,
        bottom: area.bottom - window.top,
    }
}

impl Overlay {
    /// `None` when it could not be shown: the work goes on, and the chat still says
    /// what is being done.
    fn show(draw: impl FnOnce(&mpsc::Sender<isize>) + Send + 'static) -> Option<Self> {
        let (tx, rx) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("shodh-control-outline".to_string())
            .spawn(move || draw(&tx))
            .ok()?;
        match rx.recv_timeout(SHOW_WAIT) {
            Ok(window) => Some(Self {
                window,
                thread: Some(thread),
            }),
            Err(_) => {
                tracing::warn!(target: "shodh::desktop", "the outline could not be shown");
                None
            }
        }
    }
}

impl Drop for Overlay {
    fn drop(&mut self) {
        // SAFETY: a message to the window's own thread.
        let _ = unsafe { PostMessageW(handle(self.window), WM_CLOSE, WPARAM(0), LPARAM(0)) };
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Ring {
    pub fn show(target: ScreenRect, step: &str) -> Option<Self> {
        let text = step.to_string();
        Overlay::show(move |shown| outline(target, text, shown)).map(|_overlay| Self { _overlay })
    }

    #[cfg(test)]
    pub fn window(&self) -> HWND {
        handle(self._overlay.window)
    }
}

/// How far the label stays from the edge of the screen and from an outline.
const MARGIN: i32 = 12;

/// Where a label of `size` goes: in the middle of the top edge, or at the first other
/// place that is clear of `target` (what is outlined). When nothing is clear, the
/// target fills the screen and the label is at least not over its middle.
fn label_place(size: (i32, i32), screen: RECT, target: Option<RECT>) -> (i32, i32) {
    let (width, height) = size;
    let middle = screen.left + (screen.right - screen.left - width) / 2;
    let (left, right) = (screen.left + MARGIN, screen.right - width - MARGIN);
    let (top, bottom) = (screen.top + MARGIN, screen.bottom - height - MARGIN);
    let places = [
        (middle, top),
        (middle, bottom),
        (left, top),
        (right, top),
        (left, bottom),
        (right, bottom),
    ];
    // The outline's own caption is as high as the label, above or below it.
    let room = height + MARGIN;
    let clear = |(x, y): &(i32, i32)| {
        target.is_none_or(|t| {
            x + width <= t.left - MARGIN
                || *x >= t.right + MARGIN
                || y + height <= t.top - room
                || *y >= t.bottom + room
        })
    };
    places.into_iter().find(clear).unwrap_or(places[0])
}

impl Label {
    pub fn show(text: &str) -> Option<Self> {
        let _physical = PhysicalPixels::new();
        // SAFETY: plain queries; the font lives through its use.
        let (screen, dpi, size) = unsafe {
            let dpi = GetDpiForSystem();
            let front = MonitorFromWindow(GetForegroundWindow(), MONITOR_DEFAULTTONEAREST);
            let size = measured(text, &Font::new(13, dpi, 600), dpi);
            (monitor(front).rcWork, dpi, size)
        };
        let (left, top) = label_place(size, screen, None);
        let caption = text.to_string();
        let overlay = Overlay::show(move |shown| {
            let _physical = PhysicalPixels::new();
            let area = RECT {
                right: size.0,
                bottom: size.1,
                ..RECT::default()
            };
            let window = RECT {
                left,
                top,
                right: left + size.0,
                bottom: top + size.1,
            };
            let caption = Caption {
                text: caption,
                area,
                font: Font::new(13, dpi, 600),
            };
            // SAFETY: on the thread that owns the window from here on.
            unsafe { hold(caption, window, None, shown) };
        })?;
        Some(Self {
            overlay,
            text: text.to_string(),
            size,
            screen,
        })
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    /// Moves it off what is about to be outlined.
    pub fn keep_off(&self, target: ScreenRect) {
        let _physical = PhysicalPixels::new();
        let (left, top) = label_place(self.size, self.screen, Some(pixels(target)));
        // SAFETY: a window of this program, on a thread that handles its messages.
        let _ = unsafe {
            SetWindowPos(
                handle(self.overlay.window),
                HWND_TOPMOST,
                left,
                top,
                0,
                0,
                SWP_NOSIZE | SWP_NOACTIVATE,
            )
        };
    }

    #[cfg(test)]
    pub fn window(&self) -> HWND {
        handle(self.overlay.window)
    }
}

fn pixels(area: ScreenRect) -> RECT {
    RECT {
        left: area.x.round() as i32,
        top: area.y.round() as i32,
        right: area.right().round() as i32,
        bottom: area.bottom().round() as i32,
    }
}

/// # Safety
/// `monitor` comes from the system.
unsafe fn monitor(monitor: HMONITOR) -> MONITORINFO {
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let _ = GetMonitorInfoW(monitor, &mut info);
    info
}

/// The size of one line of text with room around it.
///
/// # Safety
/// `font` is a live font.
unsafe fn measured(text: &str, font: &Font, dpi: u32) -> (i32, i32) {
    let mut size = RECT::default();
    let dc = GetDC(HWND::default());
    draw::text(
        dc,
        text,
        font,
        draw::WHITE,
        &mut size,
        DT_SINGLELINE | DT_NOPREFIX | DT_CALCRECT,
    );
    ReleaseDC(HWND::default(), dc);
    (
        size.right + draw::scaled(16, dpi),
        size.bottom + draw::scaled(8, dpi),
    )
}

fn outline(target: ScreenRect, text: String, shown: &mpsc::Sender<isize>) {
    let _physical = PhysicalPixels::new();
    let target = pixels(target);
    // SAFETY: window and drawing calls on this thread, which owns all of it.
    unsafe {
        let dpi = GetDpiForSystem();
        let font = Font::new(13, dpi, 600);
        let size = measured(&text, &font, dpi);
        let middle = POINT {
            x: (target.left + target.right) / 2,
            y: (target.top + target.bottom) / 2,
        };
        let screen = monitor(MonitorFromPoint(middle, MONITOR_DEFAULTTONEAREST)).rcMonitor;
        let at = places(target, draw::scaled(3, dpi), size, screen);
        let area = within(at.caption, &at.window);
        // Hollow: the frame and the caption are all there is of the window.
        let (outer, inner) = (within(at.outer, &at.window), within(at.inner, &at.window));
        let frame = CreateRectRgn(outer.left, outer.top, outer.right, outer.bottom);
        let hole = CreateRectRgn(inner.left, inner.top, inner.right, inner.bottom);
        let label = CreateRectRgn(area.left, area.top, area.right, area.bottom);
        CombineRgn(frame, frame, hole, RGN_DIFF);
        CombineRgn(frame, frame, label, RGN_OR);
        let _ = DeleteObject(hole);
        let _ = DeleteObject(label);
        hold(Caption { text, area, font }, at.window, Some(frame), shown);
    }
}

/// Shows a window at `at` that draws `caption`, says so on `shown`, and handles its
/// messages until it is closed. `region` is all there is of it, if given.
///
/// # Safety
/// `region` is a live region nobody else uses.
unsafe fn hold(caption: Caption, at: RECT, region: Option<HRGN>, shown: &mpsc::Sender<isize>) {
    draw::register(CLASS, Some(procedure));
    let caption = Box::new(caption);
    let Ok(window) = CreateWindowExW(
        WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
        CLASS,
        w!(""),
        WS_POPUP,
        at.left,
        at.top,
        at.right - at.left,
        at.bottom - at.top,
        HWND::default(),
        HMENU::default(),
        draw::module(),
        None,
    ) else {
        if let Some(region) = region {
            let _ = DeleteObject(region);
        }
        return;
    };
    SetWindowLongPtrW(window, GWLP_USERDATA, std::ptr::addr_of!(*caption) as isize);
    let _ = SetLayeredWindowAttributes(window, draw::rgb(0, 0, 0), 235, LWA_ALPHA);
    if let Some(region) = region {
        // The window owns the region from here on.
        SetWindowRgn(window, region, true);
    }
    let _ = SetWindowPos(
        window,
        HWND_TOPMOST,
        0,
        0,
        0,
        0,
        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
    );
    if shown.send(window.0 as isize).is_err() {
        // Nobody waits for it any more: it closes at once.
        let _ = PostMessageW(window, WM_CLOSE, WPARAM(0), LPARAM(0));
    }
    let mut msg = MSG::default();
    while GetMessageW(&mut msg, HWND::default(), 0, 0).0 > 0 {
        DispatchMessageW(&msg);
    }
    drop(caption);
}

unsafe extern "system" fn procedure(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_PAINT => {
            let mut paint = PAINTSTRUCT::default();
            let dc = BeginPaint(window, &mut paint);
            draw::fill(dc, &paint.rcPaint, draw::ACCENT);
            // SAFETY: the caption outlives the window, on this same thread.
            if let Some(caption) =
                (GetWindowLongPtrW(window, GWLP_USERDATA) as *const Caption).as_ref()
            {
                let mut area = caption.area;
                draw::text(
                    dc,
                    &caption.text,
                    &caption.font,
                    draw::WHITE,
                    &mut area,
                    DT_SINGLELINE | DT_NOPREFIX | DT_CENTER | DT_VCENTER,
                );
            }
            let _ = EndPaint(window, &paint);
            LRESULT(0)
        }
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(window, message, wparam, lparam),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: RECT = RECT {
        left: 0,
        top: 0,
        right: 1000,
        bottom: 800,
    };

    fn target(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
        RECT {
            left,
            top,
            right,
            bottom,
        }
    }

    #[test]
    fn the_caption_stays_on_the_screen_and_off_the_target() {
        let above = places(target(100, 100, 200, 130), 3, (300, 24), SCREEN);
        assert!(above.caption.bottom <= above.outer.top);
        assert_eq!(above.window.top, above.caption.top);
        let below = places(target(900, 4, 980, 30), 3, (300, 24), SCREEN);
        assert!(below.caption.top >= below.outer.bottom);
        assert!(below.caption.right <= SCREEN.right);
        let whole = places(target(0, 0, 1000, 800), 3, (300, 24), SCREEN);
        assert!(whole.caption.top >= SCREEN.top && whole.caption.bottom <= SCREEN.bottom);
    }

    #[test]
    fn the_label_is_never_over_what_is_pressed() {
        let size = (300, 24);
        let clear = |t: RECT| {
            let (x, y) = label_place(size, SCREEN, Some(t));
            assert!(x >= 0 && y >= 0 && x + size.0 <= 1000 && y + size.1 <= 800);
            x + size.0 <= t.left || x >= t.right || y + size.1 <= t.top || y >= t.bottom
        };
        assert_eq!(label_place(size, SCREEN, None), (350, MARGIN));
        for at in [
            target(450, 10, 520, 40),
            target(0, 0, 1000, 60),
            target(480, 740, 520, 780),
            target(350, 0, 650, 800),
            target(0, 0, 600, 800),
        ] {
            assert!(clear(at), "{at:?}");
        }
        // A target that fills the screen: not over its middle, where a click would go.
        let (_, y) = label_place(size, SCREEN, Some(target(0, 0, 1000, 800)));
        assert!(y + size.1 < 400);
    }
}
