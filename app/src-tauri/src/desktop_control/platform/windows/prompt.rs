//! The prompt only a person can answer.
//!
//! It is a window this file draws itself, not a page and not buttons other
//! programs can press: accessibility tools find nothing in it to invoke. Every
//! mouse, touch or key message that could answer is asked where it came from
//! (`GetCurrentInputMessageSource`), and only the system's word that it came from
//! hardware counts. Input made with `SendInput` is marked injected, by this app
//! or any other; a message posted or sent to the window has no source at all. All
//! are ignored. So are the first moments after it shows and a key that was already
//! down. With the keyboard, Tab comes to Don't allow first, any other key takes the
//! choice back, and a yes needs a moment without other keys, so that typing meant
//! for another app never allows anything.
//!
//! Screen readers get its text and the chosen button as the window's name.
//!
//! What this cannot tell from hardware: a program Windows trusts with UI access
//! (signed, installed with administrator rights) and a virtual device driver.

use std::cell::RefCell;
use std::time::{Duration, Instant};

use ::windows::core::{w, PCWSTR};
use ::windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use ::windows::Win32::Graphics::Gdi::{
    BeginPaint, EndPaint, GetDC, GetMonitorInfoW, InvalidateRect, MonitorFromPoint, ReleaseDC,
    ScreenToClient, DRAW_TEXT_FORMAT, DT_CALCRECT, DT_CENTER, DT_EDITCONTROL, DT_NOPREFIX,
    DT_SINGLELINE, DT_VCENTER, DT_WORDBREAK, MONITORINFO, MONITOR_DEFAULTTONEAREST, PAINTSTRUCT,
};
use ::windows::Win32::UI::HiDpi::GetDpiForWindow;
use ::windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, VK_ESCAPE, VK_LEFT, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_SPACE, VK_TAB,
};
use ::windows::Win32::UI::Input::{
    GetCurrentInputMessageSource, IMO_HARDWARE, INPUT_MESSAGE_ORIGIN_ID, INPUT_MESSAGE_SOURCE,
};
use ::windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW,
    GetWindowLongPtrW, InSendMessage, SetForegroundWindow, SetTimer, SetWindowLongPtrW,
    SetWindowPos, SetWindowTextW, GWLP_USERDATA, HMENU, HWND_TOPMOST, MSG, SWP_SHOWWINDOW,
    WM_CLOSE, WM_ERASEBKGND, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_PAINT,
    WM_POINTERDOWN, WM_POINTERUP, WM_TIMER, WS_EX_TOPMOST, WS_POPUP,
};

use super::draw::{self, Font};
use crate::desktop_control::{Answer, Guard, Prompt};
use crate::screen_context::platform::windows::PhysicalPixels;

pub const CLASS: PCWSTR = w!("ShodhControlPrompt");
/// Input this soon after the prompt shows was meant for something else.
const READY_AFTER: Duration = Duration::from_millis(500);
/// A yes from the keyboard needs this long after the choice came to it, and after any
/// key that means nothing here: Tab, Tab, Enter in one go was meant for a form.
const TYPING: Duration = Duration::from_secs(1);
/// How often the prompt looks whether the task was stopped.
const LOOK_MS: u32 = 50;

/// Breaks inside a word too: a long address is one.
const WRAPPED: DRAW_TEXT_FORMAT = DRAW_TEXT_FORMAT(DT_WORDBREAK.0 | DT_EDITCONTROL.0);

const BACK: COLORREF = draw::rgb(0xFB, 0xF9, 0xF5);
const EDGE: COLORREF = draw::rgb(0xCF, 0xC9, 0xBE);
const TEXT: COLORREF = draw::rgb(0x24, 0x21, 0x1E);
const QUIET: COLORREF = draw::rgb(0x6B, 0x65, 0x5D);

/// Whether an input message came from the person's hardware.
pub fn from_person(origin: INPUT_MESSAGE_ORIGIN_ID) -> bool {
    origin == IMO_HARDWARE
}

fn message_origin() -> INPUT_MESSAGE_ORIGIN_ID {
    let mut source = INPUT_MESSAGE_SOURCE::default();
    // Real input comes through the queue; only a program sends a message to a window.
    // SAFETY: plain query.
    if unsafe { InSendMessage() }.as_bool() {
        return source.originId;
    }
    // SAFETY: a valid out pointer. Without an answer the origin stays "unavailable".
    match unsafe { GetCurrentInputMessageSource(&mut source) } {
        Ok(()) => source.originId,
        Err(_) => INPUT_MESSAGE_SOURCE::default().originId,
    }
}

/// What the keys on the prompt do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pressed {
    Next,
    Previous,
    Answer,
    Leave,
    /// A key with no meaning here: the person is typing for something else.
    Other,
}

/// Who may answer, and when: everything but the drawing.
struct Panel {
    buttons: Vec<(Answer, RECT)>,
    shown_at: Instant,
    /// The button a person's press went down on.
    down: Option<usize>,
    /// The button Tab chose: none until it is used.
    chosen: Option<usize>,
    /// The chosen button Enter or Space went down on.
    held: Option<usize>,
    /// When a key that means nothing here was last pressed, or the choice last moved.
    typed_at: Option<Instant>,
    answer: Option<Answer>,
}

impl Panel {
    fn new(buttons: Vec<(Answer, RECT)>, shown_at: Instant) -> Self {
        Self {
            buttons,
            shown_at,
            down: None,
            chosen: None,
            held: None,
            typed_at: None,
            answer: None,
        }
    }

    fn counts(&self, origin: INPUT_MESSAGE_ORIGIN_ID, now: Instant) -> bool {
        from_person(origin) && now.duration_since(self.shown_at) >= READY_AFTER
    }

    fn button_at(&self, x: i32, y: i32) -> Option<usize> {
        self.buttons
            .iter()
            .position(|(_, r)| x >= r.left && x < r.right && y >= r.top && y < r.bottom)
    }

    fn press(&mut self, x: i32, y: i32, origin: INPUT_MESSAGE_ORIGIN_ID, now: Instant) {
        self.down = if self.counts(origin, now) {
            self.button_at(x, y)
        } else {
            None
        };
    }

    /// Answers when a person's press and release are both on one button.
    fn release(&mut self, x: i32, y: i32, origin: INPUT_MESSAGE_ORIGIN_ID, now: Instant) {
        let down = self.down.take();
        if self.counts(origin, now) && down.is_some() && down == self.button_at(x, y) {
            self.answer = down.map(|at| self.buttons[at].0);
        }
    }

    /// The button the first Tab or arrow comes to.
    fn no(&self) -> usize {
        self.buttons
            .iter()
            .position(|(answer, _)| *answer == Answer::Deny)
            .unwrap_or(0)
    }

    fn key(&mut self, key: Pressed, origin: INPUT_MESSAGE_ORIGIN_ID, now: Instant) {
        if key == Pressed::Other {
            // Whoever typed it, and also before the prompt takes answers.
            (self.chosen, self.held) = (None, None);
            self.typed_at = Some(now);
            return;
        }
        if !self.counts(origin, now) || self.buttons.is_empty() {
            return;
        }
        let (count, no) = (self.buttons.len(), self.no());
        self.held = None;
        if matches!(key, Pressed::Next | Pressed::Previous) {
            self.typed_at = Some(now);
        }
        match key {
            Pressed::Next => self.chosen = Some(self.chosen.map_or(no, |at| (at + 1) % count)),
            Pressed::Previous => {
                self.chosen = Some(self.chosen.map_or(no, |at| (at + count - 1) % count))
            }
            Pressed::Answer => self.held = self.chosen,
            Pressed::Leave => self.answer = Some(Answer::Deny),
            Pressed::Other => {}
        }
    }

    /// Answers when Enter or Space comes up again, so that a key held a little longer is
    /// not one more key after the prompt.
    fn key_up(&mut self, origin: INPUT_MESSAGE_ORIGIN_ID, now: Instant) {
        let Some(at) = self.held.take().filter(|_| self.counts(origin, now)) else {
            return;
        };
        let answer = self.buttons[at].0;
        let typing = self
            .typed_at
            .is_some_and(|typed| now.duration_since(typed) < TYPING);
        if answer == Answer::Deny || !typing {
            self.answer = Some(answer);
        }
    }
}

/// What a screen reader is told: the text and the chosen button.
fn said(title: &str, detail: &str, chosen: Option<Answer>) -> String {
    let detail = detail.replace('\n', " ");
    match chosen {
        Some(answer) => format!("{title} {detail} {}", answer.label()),
        None => format!("{title} {detail}"),
    }
}

/// The open prompt, as its window procedure reaches it.
struct Open {
    panel: Panel,
    guard: Guard,
    title: String,
    detail: String,
    title_area: RECT,
    detail_area: RECT,
    size: (i32, i32),
    title_font: Font,
    text_font: Font,
    dpi: u32,
}

/// Shows `prompt` and waits for a person's answer. Closing it, the task stopping
/// or its time running out is Don't allow.
pub fn ask(prompt: &Prompt, guard: &Guard) -> Answer {
    let (prompt, guard) = (prompt.clone(), guard.clone());
    std::thread::Builder::new()
        .name("shodh-control-prompt".to_string())
        .spawn(move || run(&prompt, guard))
        .map_err(|e| tracing::error!(target: "shodh::desktop", error = %e, "the prompt could not be shown"))
        .ok()
        .and_then(|thread| thread.join().ok())
        .flatten()
        .unwrap_or(Answer::Deny)
}

/// Lays the prompt out: the text on top, the buttons in a row at the bottom right.
fn lay_out(prompt: &Prompt, guard: Guard, dpi: u32) -> Open {
    let px = |n| draw::scaled(n, dpi);
    let title_font = Font::new(18, dpi, 600);
    let text_font = Font::new(14, dpi, 400);
    // SAFETY: the screen's device context, given back below.
    let dc = unsafe { GetDC(HWND::default()) };
    let measure = |text: &str, font: &Font, width: i32, wrap: bool| {
        let mut area = RECT {
            right: width,
            ..RECT::default()
        };
        let lines = if wrap { WRAPPED } else { DT_SINGLELINE };
        draw::text(
            dc,
            text,
            font,
            TEXT,
            &mut area,
            lines | DT_NOPREFIX | DT_CALCRECT,
        );
        (area.right, area.bottom)
    };
    let widths: Vec<i32> = prompt
        .answers
        .iter()
        .map(|a| measure(a.label(), &text_font, 0, false).0 + px(28))
        .collect();
    let row: i32 = widths.iter().sum::<i32>() + px(8) * (widths.len() as i32 - 1).max(0);
    let width = px(420).max(row + px(40));
    let inside = width - px(40);
    let title_height = measure(&prompt.title, &title_font, inside, true).1;
    let detail_height = measure(&prompt.detail, &text_font, inside, true).1;
    // SAFETY: as above.
    unsafe { ReleaseDC(HWND::default(), dc) };
    let line = |top: i32, height: i32| RECT {
        left: px(20),
        top,
        right: px(20) + inside,
        bottom: top + height,
    };
    let title_area = line(px(18), title_height);
    let detail_area = line(title_area.bottom + px(6), detail_height);
    let top = detail_area.bottom + px(18);
    let mut left = width - px(20) - row;
    let mut buttons = Vec::new();
    for (answer, wide) in prompt.answers.iter().zip(widths) {
        buttons.push((
            *answer,
            RECT {
                left,
                top,
                right: left + wide,
                bottom: top + px(34),
            },
        ));
        left += wide + px(8);
    }
    Open {
        panel: Panel::new(buttons, Instant::now()),
        guard,
        title: prompt.title.clone(),
        detail: prompt.detail.clone(),
        title_area,
        detail_area,
        size: (width, top + px(34) + px(18)),
        title_font,
        text_font,
        dpi,
    }
}

fn run(prompt: &Prompt, guard: Guard) -> Option<Answer> {
    let _physical = PhysicalPixels::new();
    draw::register(CLASS, Some(procedure));
    let said =
        draw::wide(&Panel::new(Vec::new(), Instant::now()).said(&prompt.title, &prompt.detail));
    // SAFETY: window calls on this thread, which owns the window; `open` outlives it.
    unsafe {
        // On the screen the person is at.
        let mut cursor = POINT::default();
        let _ = GetCursorPos(&mut cursor);
        let mut monitor = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let _ = GetMonitorInfoW(
            MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST),
            &mut monitor,
        );
        let screen = monitor.rcWork;
        let window = CreateWindowExW(
            WS_EX_TOPMOST,
            CLASS,
            PCWSTR(text.as_ptr()),
            WS_POPUP,
            screen.left,
            screen.top,
            10,
            10,
            HWND::default(),
            HMENU::default(),
            draw::module(),
            None,
        )
        .map_err(|e| tracing::error!(target: "shodh::desktop", error = %e, "the prompt could not be shown"))
        .ok()?;
        let open = RefCell::new(lay_out(prompt, guard, GetDpiForWindow(window)));
        let (width, height) = open.borrow().size;
        SetWindowLongPtrW(window, GWLP_USERDATA, std::ptr::addr_of!(open) as isize);
        SetTimer(window, 1, LOOK_MS, None);
        let _ = SetWindowPos(
            window,
            HWND_TOPMOST,
            screen.left + (screen.right - screen.left - width) / 2,
            screen.top + (screen.bottom - screen.top - height) / 2,
            width,
            height,
            SWP_SHOWWINDOW,
        );
        let _ = SetForegroundWindow(window);
        let mut msg = MSG::default();
        let answer = loop {
            if GetMessageW(&mut msg, HWND::default(), 0, 0).0 <= 0 {
                break None;
            }
            DispatchMessageW(&msg);
            let answer = open.borrow().panel.answer;
            if answer.is_some() {
                break answer;
            }
        };
        SetWindowLongPtrW(window, GWLP_USERDATA, 0);
        let _ = DestroyWindow(window);
        answer
    }
}

/// The two halves of an `LPARAM` that holds a point.
fn point_of(lparam: LPARAM) -> POINT {
    POINT {
        x: i32::from(lparam.0 as i16),
        y: i32::from((lparam.0 >> 16) as i16),
    }
}

unsafe extern "system" fn procedure(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: set to the prompt that owns this window while it is open, on this thread.
    let open = (GetWindowLongPtrW(window, GWLP_USERDATA) as *const RefCell<Open>).as_ref();
    let Some(mut open) = open.and_then(|open| open.try_borrow_mut().ok()) else {
        return DefWindowProcW(window, message, wparam, lparam);
    };
    let now = Instant::now();
    match message {
        WM_LBUTTONDOWN | WM_LBUTTONUP | WM_POINTERDOWN | WM_POINTERUP => {
            let origin = message_origin();
            let mut at = point_of(lparam);
            if matches!(message, WM_POINTERDOWN | WM_POINTERUP) {
                // Touch and pen say where on the screen.
                let _ = ScreenToClient(window, &mut at);
            }
            #[cfg(test)]
            if !from_person(origin) && open.panel.button_at(at.x, at.y).is_some() {
                tests::NOT_A_PERSON.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
            if matches!(message, WM_LBUTTONDOWN | WM_POINTERDOWN) {
                open.panel.press(at.x, at.y, origin, now);
            } else {
                open.panel.release(at.x, at.y, origin, now);
            }
        }
        WM_KEYDOWN => {
            // Bit 30: the key was already down.
            let held = lparam.0 & (1 << 30) != 0;
            let back = GetKeyState(i32::from(VK_SHIFT.0)) < 0;
            let key = wparam.0 as u16;
            let pressed = match key {
                _ if key == VK_TAB.0 && back => Some(Pressed::Previous),
                _ if key == VK_TAB.0 || key == VK_RIGHT.0 => Some(Pressed::Next),
                _ if key == VK_LEFT.0 => Some(Pressed::Previous),
                _ if key == VK_RETURN.0 || key == VK_SPACE.0 => Some(Pressed::Answer),
                _ if key == VK_ESCAPE.0 => Some(Pressed::Leave),
                // Shift alone goes with Tab.
                _ if key == VK_SHIFT.0 => None,
                _ => Some(Pressed::Other),
            };
            if let Some(pressed) = pressed.filter(|_| !held) {
                let origin = message_origin();
                #[cfg(test)]
                if !from_person(origin) {
                    tests::NOT_A_PERSON.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
                let before = open.panel.chosen;
                open.panel.key(pressed, origin, now);
                let _ = InvalidateRect(window, None, false);
                if open.panel.chosen != before {
                    let chosen = open.panel.chosen.map(|at| open.panel.buttons[at].0);
                    let text = draw::wide(&said(&open.title, &open.detail, chosen));
                    // Setting it comes back here as a message.
                    drop(open);
                    let _ = SetWindowTextW(window, PCWSTR(text.as_ptr()));
                }
            }
        }
        WM_KEYUP if [VK_RETURN.0, VK_SPACE.0].contains(&(wparam.0 as u16)) => {
            open.panel.key_up(message_origin(), now);
        }
        WM_TIMER => {
            if open.guard.check().is_err() {
                open.panel.answer = Some(Answer::Deny);
            }
        }
        WM_CLOSE => open.panel.answer = Some(Answer::Deny),
        WM_ERASEBKGND => return LRESULT(1),
        WM_PAINT => {
            let mut paint = PAINTSTRUCT::default();
            let dc = BeginPaint(window, &mut paint);
            let edge = draw::scaled(1, open.dpi);
            let frame = |area: RECT, line: i32, border: COLORREF, back: COLORREF| {
                draw::fill(dc, &area, border);
                let inside = RECT {
                    left: area.left + line,
                    top: area.top + line,
                    right: area.right - line,
                    bottom: area.bottom - line,
                };
                draw::fill(dc, &inside, back);
            };
            let whole = RECT {
                left: 0,
                top: 0,
                right: open.size.0,
                bottom: open.size.1,
            };
            frame(whole, edge, EDGE, BACK);
            let lines = WRAPPED | DT_NOPREFIX;
            let (mut title, mut detail) = (open.title_area, open.detail_area);
            draw::text(dc, &open.title, &open.title_font, TEXT, &mut title, lines);
            draw::text(dc, &open.detail, &open.text_font, QUIET, &mut detail, lines);
            for (index, (answer, area)) in open.panel.buttons.iter().enumerate() {
                let (line, border) = if open.panel.chosen == Some(index) {
                    (edge * 2, draw::ACCENT)
                } else {
                    (edge, EDGE)
                };
                frame(*area, line, border, draw::WHITE);
                let mut label = *area;
                draw::text(
                    dc,
                    answer.label(),
                    &open.text_font,
                    TEXT,
                    &mut label,
                    DT_SINGLELINE | DT_NOPREFIX | DT_CENTER | DT_VCENTER,
                );
            }
            let _ = EndPaint(window, &paint);
        }
        _ => {
            drop(open);
            return DefWindowProcW(window, message, wparam, lparam);
        }
    }
    LRESULT(0)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use ::windows::Win32::UI::Input::{IMO_INJECTED, IMO_SYSTEM, IMO_UNAVAILABLE};
    use std::sync::atomic::AtomicUsize;

    /// Clicks on a button, and keys, that were refused because no person made them.
    pub static NOT_A_PERSON: AtomicUsize = AtomicUsize::new(0);

    fn panel() -> (Panel, Instant) {
        let shown = Instant::now();
        let area = |left| RECT {
            left,
            top: 0,
            right: left + 50,
            bottom: 30,
        };
        let buttons = vec![(Answer::Allow, area(0)), (Answer::Deny, area(60))];
        (
            Panel::new(buttons, shown),
            shown + READY_AFTER + Duration::from_millis(1),
        )
    }

    #[test]
    fn only_a_persons_press_and_release_on_one_button_answers() {
        for origin in [IMO_INJECTED, IMO_SYSTEM, IMO_UNAVAILABLE] {
            let (mut panel, later) = panel();
            panel.press(10, 10, origin, later);
            panel.release(10, 10, origin, later);
            assert_eq!(panel.answer, None, "{origin:?}");
            // Half of a click from a program is not a person's click either.
            panel.press(10, 10, origin, later);
            panel.release(10, 10, IMO_HARDWARE, later);
            panel.press(10, 10, IMO_HARDWARE, later);
            panel.release(10, 10, origin, later);
            assert_eq!(panel.answer, None, "{origin:?}");
            for key in [Pressed::Next, Pressed::Answer, Pressed::Leave] {
                panel.key(key, origin, later);
                panel.key_up(origin, later);
            }
            assert_eq!((panel.answer, panel.chosen), (None, None), "{origin:?}");
        }
        let (mut panel, later) = panel();
        panel.press(10, 10, IMO_HARDWARE, later);
        panel.release(70, 10, IMO_HARDWARE, later);
        assert_eq!(panel.answer, None, "let go elsewhere");
        panel.press(10, 10, IMO_HARDWARE, later);
        panel.release(12, 12, IMO_HARDWARE, later);
        assert_eq!(panel.answer, Some(Answer::Allow));
    }

    #[test]
    fn what_was_typed_for_another_app_does_not_answer() {
        let (mut early, _) = panel();
        early.press(10, 10, IMO_HARDWARE, early.shown_at);
        early.release(10, 10, IMO_HARDWARE, early.shown_at);
        early.key(Pressed::Leave, IMO_HARDWARE, early.shown_at);
        assert_eq!(early.answer, None, "too soon");
        let (mut panel, later) = panel();
        enter(&mut panel, later);
        assert_eq!(panel.answer, None, "no button is chosen yet");
        panel.key(Pressed::Previous, IMO_HARDWARE, later);
        panel.key(Pressed::Next, IMO_HARDWARE, later);
        enter(&mut panel, later);
        assert_eq!(panel.answer, None, "in one go, as in a form");
        enter(&mut panel, later + TYPING);
        assert_eq!(panel.answer, Some(Answer::Allow));
        panel.answer = None;
        panel.key(Pressed::Leave, IMO_HARDWARE, later);
        assert_eq!(panel.answer, Some(Answer::Deny));
    }

    fn enter(panel: &mut Panel, now: Instant) {
        panel.key(Pressed::Answer, IMO_HARDWARE, now);
        panel.key_up(IMO_HARDWARE, now);
    }

    #[test]
    fn the_first_tab_or_arrow_lands_on_dont_allow() {
        for first in [Pressed::Next, Pressed::Previous] {
            let (mut panel, later) = panel();
            panel.key(first, IMO_HARDWARE, later);
            let chosen = panel.chosen.map(|at| panel.buttons[at].0);
            assert_eq!(
                said("Send?", "Now.\nHere.", chosen),
                "Send? Now. Here. Don't allow"
            );
            enter(&mut panel, later);
            assert_eq!(panel.answer, Some(Answer::Deny), "{first:?}");
        }
    }

    #[test]
    fn typing_never_allows() {
        use Pressed::{Next, Other};
        // "a", Tab, "b", Tab, Enter.
        let (mut panel, later) = panel();
        for key in [Other, Next, Other, Next] {
            panel.key(key, IMO_HARDWARE, later);
        }
        enter(&mut panel, later);
        assert_ne!(panel.answer, Some(Answer::Allow));
        // "a", Tab, Tab, Enter: on Allow, but in the middle of typing.
        let (mut panel, later) = self::panel();
        for key in [Other, Next, Next] {
            panel.key(key, IMO_HARDWARE, later);
        }
        enter(&mut panel, later + Duration::from_millis(400));
        assert_eq!(panel.answer, None);
        enter(&mut panel, later + TYPING);
        assert_eq!(
            panel.answer,
            Some(Answer::Allow),
            "a moment later it is meant"
        );
        // Enter that went down elsewhere and only comes up here.
        let (mut panel, later) = self::panel();
        panel.key(Next, IMO_HARDWARE, later);
        panel.key_up(IMO_HARDWARE, later);
        assert_eq!(panel.answer, None);
    }
}
