//! Real mouse and keyboard input, and noticing the person's own.
//!
//! What is sent here carries the system's injected mark, as every program's input
//! does, and a mark of Shodh's own. The watch takes input without the system's mark
//! for the person's hand, and Esc for the person's word whoever sent it, unless it
//! has Shodh's mark. It keeps nothing: a key is only compared with Esc.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use ::windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use ::windows::Win32::System::LibraryLoader::GetModuleHandleW;
use ::windows::Win32::System::Threading::GetCurrentThreadId;
use ::windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT,
    KEYBD_EVENT_FLAGS, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE,
    MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
    MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK,
    MOUSEEVENTF_WHEEL, MOUSEINPUT, MOUSE_EVENT_FLAGS, VIRTUAL_KEY, VK_A, VK_BACK, VK_CONTROL,
    VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_F, VK_HOME, VK_LEFT, VK_NEXT, VK_PRIOR, VK_RETURN,
    VK_RIGHT, VK_S, VK_SHIFT, VK_SPACE, VK_TAB, VK_UP, VK_Z,
};
use ::windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetCursorPos, GetMessageW, GetSystemMetrics, PeekMessageW, PostThreadMessageW,
    SetWindowsHookExW, UnhookWindowsHookEx, HC_ACTION, HHOOK, KBDLLHOOKSTRUCT, LLKHF_INJECTED,
    LLKHF_LOWER_IL_INJECTED, LLMHF_INJECTED, LLMHF_LOWER_IL_INJECTED, MSG, MSLLHOOKSTRUCT,
    PM_NOREMOVE, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_SWAPBUTTON, SM_XVIRTUALSCREEN,
    SM_YVIRTUALSCREEN, WH_KEYBOARD_LL, WH_MOUSE_LL, WM_APP, WM_KEYDOWN, WM_LBUTTONUP, WM_MBUTTONUP,
    WM_MOUSEMOVE, WM_QUIT, WM_RBUTTONUP, WM_SYSKEYDOWN, WM_XBUTTONUP,
};

use crate::desktop_control::{ControlError, Direction, Key, StopFlag, StopReason};
use crate::screen_context::platform::windows::PhysicalPixels;

// ── Sending ──────────────────────────────────────────────────────

/// Shodh's mark on the input it sends ("Shdh").
const OURS: usize = 0x5368_6468;
/// One notch of a wheel.
const WHEEL_NOTCH: i32 = 120;

fn send(inputs: &[INPUT]) -> Result<(), ControlError> {
    // SAFETY: the inputs and their size go together.
    let sent = unsafe { SendInput(inputs, std::mem::size_of::<INPUT>() as i32) };
    if sent as usize == inputs.len() {
        Ok(())
    } else if sent == 0 {
        Err(ControlError::Failed(
            "Windows did not let the input through.".to_string(),
        ))
    } else {
        Err(ControlError::Uncertain(
            "Windows let only part of the input through.".to_string(),
        ))
    }
}

/// Sends `inputs`; when only a part of them got through, `release` lets go of what may
/// still be held down.
fn send_whole(inputs: &[INPUT], release: &[INPUT]) -> Result<(), ControlError> {
    let sent = send(inputs);
    if matches!(sent, Err(ControlError::Uncertain(_))) {
        for held in release {
            let _ = send(std::slice::from_ref(held));
        }
    }
    sent
}

fn key_input(key: VIRTUAL_KEY, scan: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: key,
                wScan: scan,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: OURS,
            },
        },
    }
}

/// Presses `keys` together: down in order, up in reverse.
fn chord(keys: &[VIRTUAL_KEY]) -> Result<(), ControlError> {
    let extended = |key: VIRTUAL_KEY| {
        if [
            VK_DELETE, VK_HOME, VK_END, VK_PRIOR, VK_NEXT, VK_UP, VK_DOWN, VK_LEFT, VK_RIGHT,
        ]
        .contains(&key)
        {
            KEYEVENTF_EXTENDEDKEY
        } else {
            KEYBD_EVENT_FLAGS(0)
        }
    };
    let down = keys.iter().map(|key| key_input(*key, 0, extended(*key)));
    let up: Vec<INPUT> = keys
        .iter()
        .rev()
        .map(|key| key_input(*key, 0, extended(*key) | KEYEVENTF_KEYUP))
        .collect();
    let whole: Vec<INPUT> = down.chain(up.iter().copied()).collect();
    send_whole(&whole, &up)
}

pub fn press_key(key: Key) -> Result<(), ControlError> {
    match key {
        Key::Enter => chord(&[VK_RETURN]),
        Key::Tab => chord(&[VK_TAB]),
        Key::BackTab => chord(&[VK_SHIFT, VK_TAB]),
        Key::Escape => chord(&[VK_ESCAPE]),
        Key::Space => chord(&[VK_SPACE]),
        Key::Backspace => chord(&[VK_BACK]),
        Key::Delete => chord(&[VK_DELETE]),
        Key::Up => chord(&[VK_UP]),
        Key::Down => chord(&[VK_DOWN]),
        Key::Left => chord(&[VK_LEFT]),
        Key::Right => chord(&[VK_RIGHT]),
        Key::Home => chord(&[VK_HOME]),
        Key::End => chord(&[VK_END]),
        Key::PageUp => chord(&[VK_PRIOR]),
        Key::PageDown => chord(&[VK_NEXT]),
        Key::SelectAll => select_all(),
        Key::Find => chord(&[VK_CONTROL, VK_F]),
        Key::Save => chord(&[VK_CONTROL, VK_S]),
        Key::Undo => chord(&[VK_CONTROL, VK_Z]),
    }
}

pub fn select_all() -> Result<(), ControlError> {
    chord(&[VK_CONTROL, VK_A])
}

/// Types characters as such, whatever the keyboard's layout.
pub fn type_text(text: &[char]) -> Result<(), ControlError> {
    let mut inputs = Vec::with_capacity(text.len() * 2);
    let mut units = [0u16; 2];
    for c in text {
        for unit in c.encode_utf16(&mut units) {
            for flags in [KEYEVENTF_UNICODE, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP] {
                inputs.push(key_input(VIRTUAL_KEY(0), *unit, flags));
            }
        }
    }
    send(&inputs)
}

fn mouse_input(at: POINT, data: i32, flags: MOUSE_EVENT_FLAGS) -> INPUT {
    // SAFETY: plain queries.
    let (left, top, width, height) = unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        )
    };
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: absolute(at.x - left, width),
                dy: absolute(at.y - top, height),
                mouseData: data as u32,
                dwFlags: flags | MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
                time: 0,
                dwExtraInfo: OURS,
            },
        },
    }
}

/// A pixel's middle on the 0–65535 scale absolute mouse input uses.
fn absolute(pixel: i32, size: i32) -> i32 {
    ((i64::from(pixel) * 65_536 + 32_768) / i64::from(size.max(1))) as i32
}

fn cursor() -> Option<POINT> {
    let mut at = POINT::default();
    // SAFETY: a valid out pointer.
    unsafe { GetCursorPos(&mut at) }.ok().map(|()| at)
}

/// Does `inputs` at a place, then puts the pointer back where the person left it.
fn with_pointer_back(inputs: &[INPUT], release: &[INPUT]) -> Result<(), ControlError> {
    let before = cursor();
    let done = send_whole(inputs, release);
    if let Some(before) = before {
        // The click is handled first.
        std::thread::sleep(Duration::from_millis(40));
        let _ = send(&[mouse_input(before, 0, MOUSE_EVENT_FLAGS(0))]);
    }
    done
}

pub fn click(at: POINT) -> Result<(), ControlError> {
    let _physical = PhysicalPixels::new();
    // SAFETY: plain query. With the buttons swapped, the right one is the main one.
    let swapped = unsafe { GetSystemMetrics(SM_SWAPBUTTON) } != 0;
    let (down, up) = if swapped {
        (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP)
    } else {
        (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP)
    };
    let up = mouse_input(at, 0, up);
    with_pointer_back(&[mouse_input(at, 0, down), up], &[up])
}

pub fn wheel(at: POINT, direction: Direction) -> Result<(), ControlError> {
    let _physical = PhysicalPixels::new();
    let (flags, notches) = match direction {
        Direction::Up => (MOUSEEVENTF_WHEEL, 3),
        Direction::Down => (MOUSEEVENTF_WHEEL, -3),
        Direction::Left => (MOUSEEVENTF_HWHEEL, -3),
        Direction::Right => (MOUSEEVENTF_HWHEEL, 3),
    };
    with_pointer_back(&[mouse_input(at, notches * WHEEL_NOTCH, flags)], &[])
}

// ── Watching ─────────────────────────────────────────────────────

/// The pointer may drift this far (a nudged desk) before it counts.
const DRIFT: i32 = 40;
/// Movement this long apart is not one movement.
const STILL: Duration = Duration::from_secs(1);
/// After a prompt closes, the hand that answered it is still moving. Only its
/// movement is let be: a click or a key stops at once.
const SETTLE: Duration = Duration::from_millis(700);

/// What a hook saw: of a key, only whether it is Esc.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Seen {
    Moved(i32, i32),
    /// A button coming up: the end of a click that counted already, or of the one that
    /// answered a prompt.
    Released,
    /// A click, the wheel, a key going down.
    Used,
    /// Esc going down, not sent by Shodh.
    Esc,
}

/// Decides when what was seen is the person taking over.
struct Judge {
    stop: Arc<StopFlag>,
    paused: Arc<AtomicBool>,
    anchor: Option<(i32, i32)>,
    moved_at: Option<Instant>,
    paused_at: Option<Instant>,
}

impl Judge {
    fn new(stop: Arc<StopFlag>, paused: Arc<AtomicBool>) -> Self {
        Self {
            stop,
            paused,
            anchor: None,
            moved_at: None,
            paused_at: None,
        }
    }

    /// A watch that begins at `now`, right after the app's prompt was answered: the
    /// hand on that button is still moving.
    fn beginning(stop: Arc<StopFlag>, paused: Arc<AtomicBool>, now: Instant) -> Self {
        Self {
            paused_at: Some(now),
            ..Self::new(stop, paused)
        }
    }

    /// Whether the person took over with this; `injected` input is a program's. Esc
    /// always counts: with a prompt open, right after it, and from another program (a
    /// screen reader, a remote control), as stopping is never the wrong side to err on.
    fn sees(&mut self, seen: Seen, injected: bool, now: Instant) -> bool {
        if seen == Seen::Esc {
            self.stop.stop(StopReason::Person);
            return true;
        }
        if injected || seen == Seen::Released {
            return false;
        }
        if self.paused.load(Ordering::SeqCst) {
            self.paused_at = Some(now);
            self.anchor = None;
            return false;
        }
        let took_over = match seen {
            Seen::Used | Seen::Esc => true,
            Seen::Released => false,
            Seen::Moved(..)
                if self
                    .paused_at
                    .is_some_and(|at| now.duration_since(at) < SETTLE) =>
            {
                false
            }
            Seen::Moved(x, y) => {
                let resting = self
                    .moved_at
                    .is_none_or(|at| now.duration_since(at) >= STILL);
                self.moved_at = Some(now);
                match self.anchor {
                    Some((ax, ay)) if !resting => (x - ax).abs() > DRIFT || (y - ay).abs() > DRIFT,
                    _ => {
                        self.anchor = Some((x, y));
                        false
                    }
                }
            }
        };
        if took_over {
            self.stop.stop(StopReason::Person);
        }
        took_over
    }
}

thread_local! {
    /// The hook thread's own; the system calls the hooks on it.
    static JUDGE: RefCell<Option<Judge>> = const { RefCell::new(None) };
}

/// Whether what was seen stops control.
fn judged(seen: Seen, injected: bool) -> bool {
    #[cfg(test)]
    if injected {
        tests::INJECTED.fetch_add(1, Ordering::SeqCst);
    }
    let took_over = JUDGE.with(|judge| {
        judge
            .try_borrow_mut()
            .ok()
            .and_then(|mut judge| Some(judge.as_mut()?.sees(seen, injected, Instant::now())))
            .unwrap_or(false)
    });
    if took_over {
        // SAFETY: a message to this thread's own queue, which ends the watch.
        let _ = unsafe { PostThreadMessageW(GetCurrentThreadId(), WM_APP, WPARAM(0), LPARAM(0)) };
    }
    took_over
}

unsafe extern "system" fn mouse_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: for HC_ACTION the system passes an MSLLHOOKSTRUCT.
        let event = &*(lparam.0 as *const MSLLHOOKSTRUCT);
        let injected = event.flags & (LLMHF_INJECTED | LLMHF_LOWER_IL_INJECTED) != 0;
        let seen = match wparam.0 as u32 {
            WM_MOUSEMOVE => Seen::Moved(event.pt.x, event.pt.y),
            WM_LBUTTONUP | WM_RBUTTONUP | WM_MBUTTONUP | WM_XBUTTONUP => Seen::Released,
            _ => Seen::Used,
        };
        judged(seen, injected);
    }
    CallNextHookEx(HHOOK::default(), code, wparam, lparam)
}

/// Whether a key that stopped control goes no further. The person's Esc was for Shodh:
/// the app in front would close something with it. With Ctrl it is the system's (Task
/// Manager, the Start menu).
fn kept_from_app(esc: bool, injected: bool, ctrl: bool) -> bool {
    esc && !injected && !ctrl
}

unsafe extern "system" fn keyboard_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && [WM_KEYDOWN, WM_SYSKEYDOWN].contains(&(wparam.0 as u32)) {
        // SAFETY: for HC_ACTION the system passes a KBDLLHOOKSTRUCT.
        let event = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
        let injected = event.flags.0 & (LLKHF_INJECTED.0 | LLKHF_LOWER_IL_INJECTED.0) != 0;
        let esc = event.vkCode == u32::from(VK_ESCAPE.0);
        let seen = if esc && !(injected && event.dwExtraInfo == OURS) {
            Seen::Esc
        } else {
            Seen::Used
        };
        // SAFETY: plain query.
        let ctrl = unsafe { GetAsyncKeyState(i32::from(VK_CONTROL.0)) } < 0;
        if judged(seen, injected) && kept_from_app(esc, injected, ctrl) {
            return LRESULT(1);
        }
    }
    CallNextHookEx(HHOOK::default(), code, wparam, lparam)
}

/// Removes a hook when dropped.
struct Hook(HHOOK);

impl Drop for Hook {
    fn drop(&mut self) {
        // SAFETY: installed by this thread, removed once.
        let _ = unsafe { UnhookWindowsHookEx(self.0) };
    }
}

fn install() -> Result<(Hook, Hook), String> {
    // SAFETY: the callbacks live as long as the program; both hooks are removed on this
    // thread before it ends.
    unsafe {
        let module = GetModuleHandleW(None).map_err(|e| e.to_string())?;
        let module = HINSTANCE::from(module);
        let mouse = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook), module, 0)
            .map(Hook)
            .map_err(|e| e.to_string())?;
        let keyboard = SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_hook), module, 0)
            .map(Hook)
            .map_err(|e| e.to_string())?;
        Ok((mouse, keyboard))
    }
}

/// The two system-wide hooks, on a thread of their own, until dropped or until
/// the person takes over, whichever is first.
pub struct Watch {
    thread_id: u32,
    thread: Option<JoinHandle<()>>,
}

impl Watch {
    pub fn start(
        stop: Arc<StopFlag>,
        paused: Arc<AtomicBool>,
        stopped: Box<dyn FnOnce() + Send>,
    ) -> Result<Self, ControlError> {
        let refused = |why: String| {
            ControlError::Failed(format!(
                "Your own mouse and keyboard could not be watched ({why}), so nothing was done."
            ))
        };
        let (tx, rx) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("shodh-control-watch".to_string())
            .spawn(move || {
                let mut msg = MSG::default();
                // SAFETY: makes this thread's message queue before anyone posts to it.
                let _ = unsafe { PeekMessageW(&mut msg, HWND::default(), 0, 0, PM_NOREMOVE) };
                let watching = Judge::beginning(stop.clone(), paused, Instant::now());
                JUDGE.with(|judge| *judge.borrow_mut() = Some(watching));
                let hooks = match install() {
                    Ok(hooks) => hooks,
                    Err(e) => {
                        let _ = tx.send(Err(e));
                        return;
                    }
                };
                // SAFETY: plain query.
                if tx.send(Ok(unsafe { GetCurrentThreadId() })).is_err() {
                    // Nobody waits for the watch any more: the hooks go at once.
                    return;
                }
                // SAFETY: the hooks are called while this thread waits for messages.
                while unsafe { GetMessageW(&mut msg, HWND::default(), 0, 0) }.0 > 0 {
                    if msg.message == WM_APP {
                        break;
                    }
                }
                drop(hooks);
                JUDGE.with(|judge| *judge.borrow_mut() = None);
                if stop.reason() == Some(StopReason::Person) {
                    stopped();
                }
            })
            .map_err(|e| refused(e.to_string()))?;
        match rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(thread_id)) => Ok(Self {
                thread_id,
                thread: Some(thread),
            }),
            Ok(Err(why)) => Err(refused(why)),
            Err(_) => Err(refused("no answer from the system".to_string())),
        }
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        // SAFETY: the thread may have ended already, which fails the call.
        let _ = unsafe { PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0)) };
        if let Some(thread) = self.thread.take() {
            // `stopped` may hold the last owner of this watch, on the thread itself.
            if thread.thread().id() != std::thread::current().id() {
                let _ = thread.join();
            }
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use ::windows::Win32::UI::WindowsAndMessaging::{
        KBDLLHOOKSTRUCT_FLAGS, WM_KEYUP, WM_LBUTTONDOWN,
    };
    use std::sync::atomic::AtomicUsize;

    /// Input the hooks saw that a program made.
    pub static INJECTED: AtomicUsize = AtomicUsize::new(0);

    /// The hooks themselves, given what the system gives them. A test cannot move a
    /// real mouse: everything it sends is marked injected.
    #[test]
    fn the_hooks_stop_on_hardware_input_only() {
        // Another test counts what the hooks see.
        let _one = crate::screen_context::platform::windows::tests::ONE_WINDOW
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let (watching, stop, _) = judge();
        JUDGE.with(|judge| *judge.borrow_mut() = Some(watching));
        let press = |key: VIRTUAL_KEY, extra: usize, flags: u32, message: u32| {
            let event = KBDLLHOOKSTRUCT {
                vkCode: u32::from(key.0),
                flags: KBDLLHOOKSTRUCT_FLAGS(flags),
                dwExtraInfo: extra,
                ..Default::default()
            };
            let at = LPARAM(std::ptr::addr_of!(event) as isize);
            unsafe { keyboard_hook(HC_ACTION as i32, WPARAM(message as usize), at) }.0
        };
        let key = |flags: u32, message: u32| press(VK_A, 0, flags, message);
        key(LLKHF_INJECTED.0, WM_KEYDOWN);
        key(LLKHF_LOWER_IL_INJECTED.0, WM_KEYDOWN);
        key(0, WM_KEYUP);
        press(VK_ESCAPE, OURS, LLKHF_INJECTED.0, WM_KEYDOWN);
        assert_eq!(stop.reason(), None, "Shodh's own Esc is not the person's");
        assert_ne!(key(0, WM_KEYDOWN), 1, "the person's key reaches their app");
        assert_eq!(stop.reason(), Some(StopReason::Person));

        // Esc from another program stops too; only the person's own is kept from the app.
        for (flags, swallowed) in [(LLKHF_INJECTED.0, false), (0, true)] {
            let (watching, stop, _) = judge();
            JUDGE.with(|judge| *judge.borrow_mut() = Some(watching));
            let kept = press(VK_ESCAPE, 0, flags, WM_KEYDOWN) == 1;
            assert_eq!(stop.reason(), Some(StopReason::Person), "{flags}");
            assert_eq!(kept, swallowed, "{flags}");
        }

        let (watching, stop, _) = judge();
        JUDGE.with(|judge| *judge.borrow_mut() = Some(watching));
        let click = |flags: u32, message: u32| {
            let event = MSLLHOOKSTRUCT {
                flags,
                ..Default::default()
            };
            let at = LPARAM(std::ptr::addr_of!(event) as isize);
            unsafe { mouse_hook(HC_ACTION as i32, WPARAM(message as usize), at) };
        };
        click(LLMHF_INJECTED, WM_LBUTTONDOWN);
        click(0, WM_LBUTTONUP);
        assert_eq!(stop.reason(), None);
        click(0, WM_LBUTTONDOWN);
        assert_eq!(stop.reason(), Some(StopReason::Person));
        JUDGE.with(|judge| *judge.borrow_mut() = None);
    }

    fn judge() -> (Judge, Arc<StopFlag>, Arc<AtomicBool>) {
        let (stop, paused) = (
            Arc::new(StopFlag::default()),
            Arc::new(AtomicBool::new(false)),
        );
        (Judge::new(stop.clone(), paused.clone()), stop, paused)
    }

    #[test]
    fn a_persons_click_or_key_stops_and_a_programs_does_not() {
        let (mut judge, stop, _) = judge();
        let now = Instant::now();
        assert!(!judge.sees(Seen::Used, true, now));
        assert!(!judge.sees(Seen::Moved(900, 900), true, now));
        assert_eq!(stop.reason(), None);
        assert!(judge.sees(Seen::Used, false, now));
        assert_eq!(stop.reason(), Some(StopReason::Person));
    }

    #[test]
    fn a_nudge_is_not_taking_over_and_a_real_move_is() {
        let (mut judge, stop, _) = judge();
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        assert!(!judge.sees(Seen::Moved(100, 100), false, at(0)));
        assert!(!judge.sees(Seen::Moved(130, 100), false, at(50)));
        // Still for a while: the next nudge starts from where it is.
        assert!(!judge.sees(Seen::Moved(165, 100), false, at(2_000)));
        assert_eq!(stop.reason(), None);
        assert!(judge.sees(Seen::Moved(220, 100), false, at(2_100)));
    }

    #[test]
    fn answering_a_prompt_is_not_taking_over() {
        let (mut judge, stop, paused) = judge();
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        paused.store(true, Ordering::SeqCst);
        assert!(!judge.sees(Seen::Used, false, at(0)));
        paused.store(false, Ordering::SeqCst);
        assert!(!judge.sees(Seen::Released, false, at(100)));
        assert!(!judge.sees(Seen::Moved(10, 10), false, at(150)));
        assert!(!judge.sees(Seen::Moved(300, 10), false, at(200)));
        assert_eq!(stop.reason(), None);
        assert!(judge.sees(Seen::Used, false, at(250)), "a new click or key");
        assert_eq!(stop.reason(), Some(StopReason::Person));
    }

    #[test]
    fn ctrl_shift_esc_reaches_the_system() {
        assert!(kept_from_app(true, false, false));
        assert!(!kept_from_app(true, false, true));
        assert!(!kept_from_app(true, true, false));
        assert!(!kept_from_app(false, false, false));
    }

    #[test]
    fn esc_always_stops() {
        // Right after a prompt, well within the time its hand may still move.
        let (_, stop, paused) = judge();
        let start = Instant::now();
        let mut after = Judge::beginning(stop.clone(), paused, start);
        assert!(after.sees(Seen::Esc, false, start + Duration::from_millis(100)));
        assert_eq!(stop.reason(), Some(StopReason::Person));
        // While one is open, which may not have the keyboard.
        let (mut during, stop, paused) = judge();
        paused.store(true, Ordering::SeqCst);
        assert!(during.sees(Seen::Esc, false, start));
        assert_eq!(stop.reason(), Some(StopReason::Person));
        // From another program.
        let (mut other, stop, _) = judge();
        assert!(other.sees(Seen::Esc, true, start));
        assert_eq!(stop.reason(), Some(StopReason::Person));
    }

    #[test]
    fn the_hand_that_allowed_the_app_does_not_stop_it() {
        let (_, stop, paused) = judge();
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut judge = Judge::beginning(stop.clone(), paused, start);
        assert!(!judge.sees(Seen::Moved(100, 100), false, at(100)));
        assert!(!judge.sees(Seen::Moved(400, 300), false, at(300)));
        assert_eq!(stop.reason(), None);
        assert!(judge.sees(Seen::Used, false, at(900)));
    }

    #[test]
    fn a_pixel_maps_onto_itself() {
        for (size, pixel) in [(1920, 0), (1920, 1919), (3840, 1234), (1024, 511)] {
            let there = absolute(pixel, size);
            assert_eq!((i64::from(there) * i64::from(size) / 65_536) as i32, pixel);
        }
    }
}
