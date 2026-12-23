//! The outline around what is about to be touched, with one line saying what:
//! a window of its own over every other, that no click ever lands on.

use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::Duration;

use ::windows::core::{w, PCWSTR};
use ::windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use ::windows::Win32::Graphics::Gdi::{
    BeginPaint, CombineRgn, CreateRectRgn, DeleteObject, EndPaint, GetDC, GetMonitorInfoW,
    MonitorFromPoint, ReleaseDC, SetWindowRgn, DT_CALCRECT, DT_CENTER, DT_NOPREFIX, DT_SINGLELINE,
    DT_VCENTER, MONITORINFO, MONITOR_DEFAULTTONEAREST, PAINTSTRUCT, RGN_DIFF, RGN_OR,
};
use ::windows::Win32::UI::HiDpi::GetDpiForSystem;
use ::windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, GetWindowLongPtrW,
    PostMessageW, PostQuitMessage, SetLayeredWindowAttributes, SetWindowLongPtrW, SetWindowPos,
    GWLP_USERDATA, HMENU, HTTRANSPARENT, HWND_TOPMOST, LWA_ALPHA, MSG, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOSIZE, SWP_SHOWWINDOW, WM_CLOSE, WM_DESTROY, WM_NCHITTEST, WM_PAINT, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

use super::draw::{self, Font};
use super::handle;
use crate::screen_context::platform::windows::PhysicalPixels;
use crate::screen_context::ScreenRect;

const CLASS: PCWSTR = w!("ShodhControlOutline");
/// How long the outline may take to show before the action goes on without it.
const SHOW_WAIT: Duration = Duration::from_secs(2);

/// An outline on the screen until dropped.
pub struct Ring {
    window: isize,
    thread: Option<JoinHandle<()>>,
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

impl Ring {
    /// `None` when it could not be shown: the work goes on, and the chat still
    /// says which step it is.
    pub fn show(target: ScreenRect, step: &str) -> Option<Self> {
        let text = format!("Shodh: {step} · Esc stops");
        let (tx, rx) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("shodh-control-outline".to_string())
            .spawn(move || run(target, text, &tx))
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

    #[cfg(test)]
    pub fn window(&self) -> HWND {
        handle(self.window)
    }
}

impl Drop for Ring {
    fn drop(&mut self) {
        // SAFETY: a message to the window's own thread.
        let _ = unsafe { PostMessageW(handle(self.window), WM_CLOSE, WPARAM(0), LPARAM(0)) };
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn run(target: ScreenRect, text: String, shown: &mpsc::Sender<isize>) {
    let _physical = PhysicalPixels::new();
    let target = RECT {
        left: target.x.round() as i32,
        top: target.y.round() as i32,
        right: target.right().round() as i32,
        bottom: target.bottom().round() as i32,
    };
    draw::register(CLASS, Some(procedure));
    // SAFETY: window and drawing calls on this thread, which owns all of it.
    unsafe {
        let dpi = GetDpiForSystem();
        let font = Font::new(13, dpi, 600);
        let mut size = RECT::default();
        let dc = GetDC(HWND::default());
        let one_line = DT_SINGLELINE | DT_NOPREFIX;
        draw::text(
            dc,
            &text,
            &font,
            draw::WHITE,
            &mut size,
            one_line | DT_CALCRECT,
        );
        ReleaseDC(HWND::default(), dc);
        let middle = POINT {
            x: (target.left + target.right) / 2,
            y: (target.top + target.bottom) / 2,
        };
        let mut monitor = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let _ = GetMonitorInfoW(
            MonitorFromPoint(middle, MONITOR_DEFAULTTONEAREST),
            &mut monitor,
        );
        let caption = (
            size.right + draw::scaled(16, dpi),
            size.bottom + draw::scaled(8, dpi),
        );
        let at = places(target, draw::scaled(3, dpi), caption, monitor.rcMonitor);
        let caption = Box::new(Caption {
            text,
            area: within(at.caption, &at.window),
            font,
        });
        let Ok(window) = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            CLASS,
            w!(""),
            WS_POPUP,
            at.window.left,
            at.window.top,
            at.window.right - at.window.left,
            at.window.bottom - at.window.top,
            HWND::default(),
            HMENU::default(),
            draw::module(),
            None,
        ) else {
            return;
        };
        SetWindowLongPtrW(window, GWLP_USERDATA, std::ptr::addr_of!(*caption) as isize);
        let _ = SetLayeredWindowAttributes(window, draw::rgb(0, 0, 0), 235, LWA_ALPHA);
        // Hollow: the frame and the caption are all there is of the window.
        let (outer, inner) = (within(at.outer, &at.window), within(at.inner, &at.window));
        let frame = CreateRectRgn(outer.left, outer.top, outer.right, outer.bottom);
        let hole = CreateRectRgn(inner.left, inner.top, inner.right, inner.bottom);
        let area = caption.area;
        let label = CreateRectRgn(area.left, area.top, area.right, area.bottom);
        CombineRgn(frame, frame, hole, RGN_DIFF);
        CombineRgn(frame, frame, label, RGN_OR);
        let _ = DeleteObject(hole);
        let _ = DeleteObject(label);
        // The window owns the region from here on.
        SetWindowRgn(window, frame, true);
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
}
