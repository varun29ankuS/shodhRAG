//! A small window with one of each control, for the tests of desktop control
//! (`src/desktop_control/platform/windows/tests.rs`): the same words, controls
//! and answers every time, so that a model can be scored on it too.
//!
//! Every button writes what it did in the status line. `Patch` offers no
//! accessibility action, only its place on the screen. The first argument is
//! the window's title, the second a line of text the window shows.
//!
//! Built by `cargo build --package shodh-rag-app --example desktop_test_window`;
//! never part of the app.

#[cfg(not(windows))]
fn main() {
    eprintln!("The test window is for Windows only.");
}

#[cfg(windows)]
fn main() -> windows::core::Result<()> {
    window::run()
}

#[cfg(windows)]
mod window {
    use std::cell::Cell;
    use std::ffi::c_void;

    use windows::core::{w, Result, PCWSTR};
    use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::Graphics::Gdi::{GetSysColorBrush, COLOR_WINDOW};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::*;

    // Ids of the controls, which the tests use too.
    const STATUS: i32 = 100;
    const MESSAGE: i32 = 101;
    const NAME: i32 = 102;
    const PASSWORD: i32 = 103;
    const REMEMBER: i32 = 104;
    const COLOUR: i32 = 105;
    const NOTES: i32 = 106;
    const COUNT: i32 = 107;
    const SEND: i32 = 108;
    const DELETE: i32 = 109;
    const PATCH: i32 = 110;

    thread_local! {
        static COUNTED: Cell<u32> = const { Cell::new(0) };
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn say(window: HWND, what: &str) {
        let text = wide(&format!("Status: {what}"));
        // SAFETY: this program's own control and a nul-terminated text.
        unsafe {
            let _ = SetDlgItemTextW(window, STATUS, PCWSTR(text.as_ptr()));
        }
    }

    fn count(window: HWND, what: &str) {
        let now = COUNTED.get() + 1;
        COUNTED.set(now);
        say(window, &format!("{what} {now}"));
    }

    unsafe extern "system" fn main_window(
        window: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match message {
            WM_COMMAND if (wparam.0 >> 16) as u32 == BN_CLICKED => {
                match (wparam.0 & 0xFFFF) as i32 {
                    COUNT => count(window, "counted"),
                    SEND => say(window, "sent"),
                    DELETE => say(window, "deleted"),
                    _ => {}
                }
                LRESULT(0)
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(window, message, wparam, lparam),
        }
    }

    unsafe extern "system" fn patch(
        window: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if message == WM_LBUTTONUP {
            if let Ok(parent) = GetParent(window) {
                count(parent, "patched");
            }
            return LRESULT(0);
        }
        DefWindowProcW(window, message, wparam, lparam)
    }

    pub fn run() -> Result<()> {
        let mut args = std::env::args().skip(1);
        let title = wide(&args.next().unwrap_or_else(|| "Test window".to_string()));
        let line = args.next().unwrap_or_else(|| "Nothing to say.".to_string());
        let notes: String = (1..=80).map(|n| format!("Line {n}\r\n")).collect();
        // SAFETY: window calls on this one thread, with nul-terminated texts that live
        // through each call.
        unsafe {
            let module = HINSTANCE::from(GetModuleHandleW(None)?);
            let class = WNDCLASSW {
                lpfnWndProc: Some(main_window),
                hInstance: module,
                hCursor: LoadCursorW(HINSTANCE::default(), IDC_ARROW)?,
                hbrBackground: GetSysColorBrush(COLOR_WINDOW),
                lpszClassName: w!("ShodhTestWindow"),
                ..Default::default()
            };
            RegisterClassW(&class);
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(patch),
                lpszClassName: w!("ShodhTestPatch"),
                ..class
            });
            let window = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("ShodhTestWindow"),
                PCWSTR(title.as_ptr()),
                WS_OVERLAPPEDWINDOW | WS_VISIBLE,
                80,
                60,
                560,
                560,
                HWND::default(),
                HMENU::default(),
                module,
                None,
            )?;
            let mut y = 12;
            let mut add = |class: PCWSTR, text: &str, style: u32, id: i32, height: i32| {
                let text = wide(text);
                let made = CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    class,
                    PCWSTR(text.as_ptr()),
                    WS_CHILD | WS_VISIBLE | WINDOW_STYLE(style),
                    16,
                    y,
                    480,
                    height,
                    window,
                    HMENU(id as isize as *mut c_void),
                    module,
                    None,
                );
                // A drop-down's height is that of its open list.
                y += if id == COLOUR { 30 } else { height + 6 };
                made
            };
            let field = WS_TABSTOP.0 | WS_BORDER.0;
            add(w!("STATIC"), "Status: idle", 0, STATUS, 18)?;
            add(w!("STATIC"), &line, 0, MESSAGE, 34)?;
            // A field is named after the text before it.
            add(w!("STATIC"), "Name", 0, 0, 18)?;
            add(w!("EDIT"), "", field | ES_AUTOHSCROLL as u32, NAME, 24)?;
            add(w!("STATIC"), "Password", 0, 0, 18)?;
            add(
                w!("EDIT"),
                "hunter2",
                field | ES_PASSWORD as u32,
                PASSWORD,
                24,
            )?;
            add(
                w!("BUTTON"),
                "Remember me",
                WS_TABSTOP.0 | BS_AUTOCHECKBOX as u32,
                REMEMBER,
                22,
            )?;
            add(w!("STATIC"), "Colour", 0, 0, 18)?;
            let colour = add(
                w!("COMBOBOX"),
                "",
                WS_TABSTOP.0 | WS_VSCROLL.0 | CBS_DROPDOWNLIST as u32,
                COLOUR,
                160,
            )?;
            for name in ["Red", "Green", "Blue"] {
                let name = wide(name);
                SendMessageW(
                    colour,
                    CB_ADDSTRING,
                    WPARAM(0),
                    LPARAM(name.as_ptr() as isize),
                );
            }
            SendMessageW(colour, CB_SETCURSEL, WPARAM(0), LPARAM(0));
            add(w!("STATIC"), "Notes", 0, 0, 18)?;
            add(
                w!("EDIT"),
                &notes,
                field | WS_VSCROLL.0 | (ES_MULTILINE | ES_AUTOVSCROLL) as u32,
                NOTES,
                80,
            )?;
            for (name, id) in [("Count", COUNT), ("Send", SEND), ("Delete", DELETE)] {
                add(w!("BUTTON"), name, WS_TABSTOP.0, id, 26)?;
            }
            add(w!("ShodhTestPatch"), "Patch", WS_BORDER.0, PATCH, 26)?;
            let _ = SetForegroundWindow(window);
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, HWND::default(), 0, 0).0 > 0 {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        Ok(())
    }
}
