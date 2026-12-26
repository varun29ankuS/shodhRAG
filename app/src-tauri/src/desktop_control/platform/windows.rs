//! Desktop control on Windows.
//!
//! - [`elements`]: a window's elements with live handles, found again before each
//!   action, and the actions themselves (UI Automation, on the same thread screen
//!   context uses).
//! - [`input`]: real mouse and keyboard input where a control offers no pattern,
//!   and the hooks that notice the person's own.
//! - [`prompt`]: the prompt only a person can answer.
//! - [`ring`]: the outline around what is about to be touched, and the line that
//!   says the task is on.
//! - [`presence`]: whether the screen is locked or off.
//! - [`draw`]: what the prompt and the outline draw with.
//! - [`folder`]: what an item in File Explorer is.
//!
//! This file finds windows and apps.

mod draw;
mod elements;
mod folder;
mod input;
mod presence;
mod prompt;
mod ring;
#[cfg(test)]
mod tests;

use std::ffi::c_void;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ::windows::core::{w, PCWSTR, PWSTR};
use ::windows::Win32::Foundation::{BOOL, HWND, LPARAM};
use ::windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use ::windows::Win32::System::Com::{
    CoInitializeEx, CoTaskMemFree, CoUninitialize, IBindCtx, COINIT_APARTMENTTHREADED,
};
use ::windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use ::windows::Win32::UI::Shell::{
    BHID_EnumItems, IEnumShellItems, IShellItem, SHCreateItemFromParsingName, ShellExecuteExW,
    SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, SIGDN, SIGDN_NORMALDISPLAY,
    SIGDN_PARENTRELATIVEPARSING,
};
use ::windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, BringWindowToTop, EnumWindows, GetAncestor, GetClassNameW,
    GetDlgItem, GetForegroundWindow, GetWindow, GetWindowLongPtrW, GetWindowTextLengthW,
    GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible, SetForegroundWindow,
    ShowWindowAsync, GA_ROOT, GWL_EXSTYLE, GW_OWNER, SW_RESTORE, SW_SHOWNORMAL, WS_EX_TOOLWINDOW,
};

pub use elements::NativeElement;

use super::Platform;
use crate::desktop_control::apps;
use crate::desktop_control::{
    Action, Answer, ControlError, ControlWindow, Element, Guard, InstalledApp, Live, Opens, Prompt,
    StopFlag,
};
use crate::screen_context::filter::app_matches;
use crate::screen_context::platform::windows as screen;
use crate::screen_context::platform::PlatformError;
use crate::screen_context::ScreenRect;

/// `ASFW_ANY`: any program may come to the front next (a started app).
const ANY_PROCESS: u32 = u32::MAX;
/// How long a window may take to come to the front.
const FRONT_WAIT: Duration = Duration::from_millis(700);
/// The list of commands in the Run box (shell32's dialog), whatever the language.
const RUN_BOX_COMMAND: i32 = 12_298;
/// The system's security prompts and its lock and sign-in screens.
const SYSTEM_PROCESSES: [&str; 5] = [
    "consent.exe",
    "credentialuibroker.exe",
    "logonui.exe",
    "lockapp.exe",
    "winlogon.exe",
];

pub struct WindowsPlatform {
    ring: Mutex<Option<ring::Ring>>,
    label: Mutex<Option<ring::Label>>,
    /// One prompt at a time.
    prompt: Mutex<()>,
    /// Tests on a CI runner, where every process is elevated, take a window's
    /// rights as normal to reach what comes after that check.
    #[cfg(test)]
    elevated_is_normal: bool,
}

impl WindowsPlatform {
    pub fn new() -> Self {
        Self {
            ring: Mutex::new(None),
            label: Mutex::new(None),
            prompt: Mutex::new(()),
            #[cfg(test)]
            elevated_is_normal: false,
        }
    }

    fn window(&self, hwnd: HWND) -> Result<ControlWindow, ControlError> {
        let front = screen::window_for(hwnd).map_err(failure)?;
        let (path, elevated) = screen::process_facts(front.pid).map_err(failure)?;
        // Rights that cannot be read are above Shodh's.
        let elevated = elevated.unwrap_or(true);
        #[cfg(test)]
        let elevated = elevated && !self.elevated_is_normal;
        let process = front.process.to_lowercase();
        Ok(ControlWindow {
            id: hwnd.0 as isize,
            key: app_key(&path),
            class: control_class(hwnd, &process),
            elevated,
            system: SYSTEM_PROCESSES.contains(&process.as_str()),
            front,
        })
    }
}

/// A platform failure in words for the model.
fn failure(error: PlatformError) -> ControlError {
    match error {
        PlatformError::Elevated => ControlError::Refused(
            "That app runs with more rights than Shodh, so it is never controlled.".to_string(),
        ),
        other => ControlError::Failed(format!("The app could not be read: {other}.")),
    }
}

/// An app's identity from its executable's path: lowercase, and for a Store app
/// without the version its folder is named after, so an update is the same app.
fn app_key(path: &str) -> String {
    let path = path.replace('/', "\\").to_lowercase();
    let Some((before, rest)) = path.split_once("\\windowsapps\\") else {
        return path;
    };
    // Only the folder Windows itself protects is a Store app's.
    if !before.ends_with(":\\program files") {
        return path;
    }
    let (package, inside) = rest.split_once('\\').unwrap_or((rest, ""));
    match (package.split('_').next(), package.rsplit('_').next()) {
        (Some(name), Some(publisher)) if package.matches('_').count() >= 3 => {
            format!("windowsapps:{name}_{publisher}\\{inside}")
        }
        _ => path,
    }
}

fn handle(id: isize) -> HWND {
    HWND(id as *mut c_void)
}

/// The top-level window that holds `hwnd`.
fn top_of(hwnd: HWND) -> HWND {
    // SAFETY: plain query; a stale handle gives null.
    unsafe { GetAncestor(hwnd, GA_ROOT) }
}

/// Whether `hwnd` is owned, through any number of windows, by `owner`.
fn owned_by(hwnd: HWND, owner: HWND) -> bool {
    let mut at = hwnd;
    for _ in 0..8 {
        // SAFETY: plain query; no owner is an error or null.
        match unsafe { GetWindow(at, GW_OWNER) } {
            Ok(next) if next == owner => return true,
            Ok(next) if !next.0.is_null() => at = next,
            _ => return false,
        }
    }
    false
}

fn class_name(hwnd: HWND) -> String {
    let mut class = [0u16; 128];
    // SAFETY: the buffer's length is passed with it.
    let len = unsafe { GetClassNameW(hwnd, &mut class) };
    String::from_utf16_lossy(&class[..len.clamp(0, 128) as usize])
}

/// The window's class, or the name of the Run box: a plain dialog of the shell's,
/// told by its list of commands.
fn control_class(hwnd: HWND, process: &str) -> String {
    let class = class_name(hwnd);
    // SAFETY: plain query; a dialog without that control is an error.
    let runs = class == apps::DIALOG
        && apps::is_file_explorer(process)
        && unsafe { GetDlgItem(hwnd, RUN_BOX_COMMAND) }.is_ok_and(|list| !list.0.is_null());
    if runs {
        apps::RUN_BOX.to_string()
    } else {
        class
    }
}

/// A menu or a drop-down list, which Windows gives a window of its own.
fn is_dropdown(hwnd: HWND) -> bool {
    matches!(class_name(hwnd).as_str(), "#32768" | "ComboLBox")
}

/// Whether the top-level window `top` is `main` or something its app opened: a menu,
/// a drop-down, a window it owns. One of another program never belongs, whoever owns
/// it: it may be blocked, elevated or a security prompt, and is opened as itself.
fn belongs(top: HWND, main: HWND) -> bool {
    top == main || ((owned_by(top, main) || is_dropdown(top)) && same_program(top, main))
}

/// Whether both windows are one program's. A Store app's frame is the system's, and the
/// app inside it is the program.
fn same_program(a: HWND, b: HWND) -> bool {
    let of = |hwnd| {
        let shown = screen::window_for(hwnd).map(|w| w.pid).unwrap_or(0);
        [screen::window_pid(hwnd), shown]
    };
    let (a, b) = (of(a), of(b));
    a.iter().any(|pid| *pid != 0 && b.contains(pid)) && (a[1] == 0 || b[1] == 0 || a[1] == b[1])
}

unsafe extern "system" fn collect(hwnd: HWND, list: LPARAM) -> BOOL {
    // SAFETY: `list` is the caller's vector, alive while EnumWindows runs.
    (*(list.0 as *mut Vec<isize>)).push(hwnd.0 as isize);
    BOOL(1)
}

/// Every visible top-level window, the front one first.
fn visible_windows() -> Vec<HWND> {
    let mut found: Vec<isize> = Vec::new();
    // SAFETY: the callback writes `found` only while EnumWindows runs.
    let _ = unsafe {
        EnumWindows(
            Some(collect),
            LPARAM(std::ptr::addr_of_mut!(found) as isize),
        )
    };
    found
        .into_iter()
        .map(handle)
        // SAFETY: plain query.
        .filter(|hwnd| unsafe { IsWindowVisible(*hwnd) }.as_bool())
        .collect()
}

/// The menus and drop-downs `main` has open now, and the windows it owns.
fn popups(main: HWND) -> Vec<HWND> {
    visible_windows()
        .into_iter()
        .filter(|hwnd| *hwnd != main && belongs(*hwnd, main))
        .collect()
}

/// Whether the system hides the window (another desktop, a suspended Store app).
fn cloaked(hwnd: HWND) -> bool {
    let mut cloaked = 0u32;
    // SAFETY: the buffer is a u32 of the size passed.
    let asked = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            std::ptr::addr_of_mut!(cloaked).cast(),
            std::mem::size_of::<u32>() as u32,
        )
    };
    asked.is_ok() && cloaked != 0
}

/// Whether `hwnd` is an app's own window, as the taskbar shows them.
fn is_app_window(hwnd: HWND) -> bool {
    // SAFETY: plain queries.
    let (style, title) = unsafe {
        (
            GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32,
            GetWindowTextLengthW(hwnd),
        )
    };
    style & WS_EX_TOOLWINDOW.0 == 0
        && title > 0
        && !cloaked(hwnd)
        && !apps::is_shell_class(&class_name(hwnd))
}

/// Whether what has the keyboard is `main`, or a window it owns.
fn has_front(main: HWND) -> bool {
    // SAFETY: no arguments.
    let front = unsafe { GetForegroundWindow() };
    !front.0.is_null() && belongs(top_of(front), main)
}

fn comes_front(main: HWND) -> bool {
    let until = Instant::now() + FRONT_WAIT;
    while !has_front(main) {
        if Instant::now() >= until {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    true
}

/// Runs `f` on a thread of its own with a single-threaded apartment, as the
/// shell wants.
fn on_shell_thread<T: Send>(
    f: impl FnOnce() -> Result<T, ControlError> + Send,
) -> Result<T, ControlError> {
    std::thread::scope(|scope| {
        scope
            .spawn(|| {
                // SAFETY: paired with CoUninitialize below on this thread.
                let init = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
                if init.is_err() {
                    return Err(ControlError::Failed(format!(
                        "The system's list of apps is not available: {init:?}."
                    )));
                }
                let result = f();
                // SAFETY: as above; `f` has dropped its COM objects.
                unsafe { CoUninitialize() };
                result
            })
            .join()
            .unwrap_or_else(|_| {
                Err(ControlError::Failed(
                    "The system's list of apps could not be read.".to_string(),
                ))
            })
    })
}

/// # Safety
/// Call on a thread with COM.
unsafe fn display_name(item: &IShellItem, kind: SIGDN) -> Option<String> {
    let text: PWSTR = item.GetDisplayName(kind).ok()?;
    let name = text.to_string().ok();
    CoTaskMemFree(Some(text.0 as *const c_void));
    name
}

/// The apps the Start menu lists.
fn installed_apps() -> Result<Vec<InstalledApp>, ControlError> {
    on_shell_thread(|| {
        let failed = |e: ::windows::core::Error| {
            ControlError::Failed(format!("The system's list of apps could not be read: {e}."))
        };
        let mut apps = Vec::new();
        // SAFETY: COM calls on a thread that has it.
        unsafe {
            let folder: IShellItem =
                SHCreateItemFromParsingName(w!("shell:AppsFolder"), None::<&IBindCtx>)
                    .map_err(failed)?;
            let items: IEnumShellItems = folder
                .BindToHandler(None::<&IBindCtx>, &BHID_EnumItems)
                .map_err(failed)?;
            loop {
                let mut next: [Option<IShellItem>; 1] = [None];
                if items.Next(&mut next, None).is_err() {
                    break;
                }
                let [Some(item)] = next else { break };
                if let (Some(name), Some(id)) = (
                    display_name(&item, SIGDN_NORMALDISPLAY),
                    display_name(&item, SIGDN_PARENTRELATIVEPARSING),
                ) {
                    apps.push(InstalledApp { name, id });
                }
            }
        }
        Ok(apps)
    })
}

/// The app that goes by `name`: exactly, else the shortest name that has it.
/// Web links and uninstallers are not apps.
fn pick_app(apps: Vec<InstalledApp>, name: &str) -> Option<InstalledApp> {
    let mut fitting: Vec<InstalledApp> = apps
        .into_iter()
        .filter(|app| !app.id.contains("://"))
        .filter(|app| !app.name.to_lowercase().starts_with("uninstall"))
        .filter(|app| app_matches(&app.name, name))
        .collect();
    fitting.sort_by_key(|app| {
        (
            !app.name.eq_ignore_ascii_case(name.trim()),
            app.name.chars().count(),
        )
    });
    fitting.into_iter().next()
}

impl Platform for WindowsPlatform {
    fn windows(&self) -> Result<Vec<ControlWindow>, ControlError> {
        Ok(visible_windows()
            .into_iter()
            .filter(|hwnd| is_app_window(*hwnd))
            // One that cannot be told apart is never a target.
            .filter_map(|hwnd| self.window(hwnd).ok())
            .collect())
    }

    fn front(&self) -> Result<ControlWindow, ControlError> {
        // SAFETY: no arguments.
        let front = top_of(unsafe { GetForegroundWindow() });
        if front.0.is_null() {
            return Err(ControlError::Failed("No window is in front.".to_string()));
        }
        // File Explorer's program is the desktop's and the taskbar's too.
        if cloaked(front) || apps::is_shell_class(&class_name(front)) {
            return Err(ControlError::Failed("No app is in front.".to_string()));
        }
        self.window(front)
    }

    fn describe(&self, w: &ControlWindow) -> Result<ControlWindow, ControlError> {
        let hwnd = handle(w.id);
        // SAFETY: a stale handle makes both false.
        if !unsafe { IsWindow(hwnd).as_bool() && IsWindowVisible(hwnd).as_bool() } {
            return Err(ControlError::Stale("That window closed.".to_string()));
        }
        self.window(hwnd)
    }

    fn title(&self, w: &ControlWindow) -> Result<String, ControlError> {
        Ok(screen::caption(handle(w.id)))
    }

    fn installed(&self, name: &str) -> Result<Option<InstalledApp>, ControlError> {
        Ok(pick_app(installed_apps()?, name))
    }

    fn launch(&self, app: &InstalledApp) -> Result<(), ControlError> {
        let target: Vec<u16> = format!("shell:AppsFolder\\{}\0", app.id)
            .encode_utf16()
            .collect();
        on_shell_thread(move || {
            let mut start = SHELLEXECUTEINFOW {
                cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
                // The thread ends right after, so the start is finished on it.
                fMask: SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
                lpVerb: w!("open"),
                lpFile: PCWSTR(target.as_ptr()),
                nShow: SW_SHOWNORMAL.0,
                ..Default::default()
            };
            // SAFETY: `target` is nul-terminated, outlives the call and names an entry of
            // the system's own list; no arguments are passed.
            unsafe {
                let _ = AllowSetForegroundWindow(ANY_PROCESS);
                ShellExecuteExW(&mut start)
            }
            .map_err(|e| ControlError::Failed(format!("The app could not be started: {e}.")))
        })
    }

    fn bring_front(&self, w: &ControlWindow) -> Result<(), ControlError> {
        let hwnd = handle(w.id);
        // SAFETY: window calls on a handle that may be stale, which fails them.
        unsafe {
            if IsIconic(hwnd).as_bool() {
                let _ = ShowWindowAsync(hwnd, SW_RESTORE);
                std::thread::sleep(Duration::from_millis(300));
            }
            if has_front(hwnd) {
                return Ok(());
            }
            let _ = SetForegroundWindow(hwnd);
            if comes_front(hwnd) {
                return Ok(());
            }
            // Windows lets the thread that has the keyboard hand it over.
            let front = GetWindowThreadProcessId(GetForegroundWindow(), None);
            let own = GetCurrentThreadId();
            if front != 0 && front != own && AttachThreadInput(own, front, true).as_bool() {
                let _ = BringWindowToTop(hwnd);
                let _ = SetForegroundWindow(hwnd);
                let _ = AttachThreadInput(own, front, false);
            }
        }
        if comes_front(hwnd) {
            return Ok(());
        }
        elements::focus_window(w.id);
        if comes_front(hwnd) {
            return Ok(());
        }
        Err(ControlError::Failed(format!(
            "{} could not be brought to the front. Ask the user to click on it.",
            w.front.app
        )))
    }

    fn is_front(&self, w: &ControlWindow) -> bool {
        has_front(handle(w.id))
    }

    fn read(&self, w: &ControlWindow) -> Result<Vec<Element>, ControlError> {
        elements::read(w.id)
    }

    fn locate(&self, w: &ControlWindow, el: &Element) -> Result<Live, ControlError> {
        let (element, covered, top) = elements::locate(w.id, el)?;
        let window = if top == w.id {
            None
        } else {
            Some(Box::new(self.window(handle(top))?))
        };
        Ok(Live {
            element,
            covered,
            window,
        })
    }

    fn landing(
        &self,
        w: &ControlWindow,
        el: &Element,
        action: &Action,
        guard: &Guard,
    ) -> Result<Option<Element>, ControlError> {
        elements::landing(w.id, el, action, guard)
    }

    fn opens(&self, w: &ControlWindow, named: &str) -> Opens {
        folder::opens(handle(w.id), named)
    }

    fn act(
        &self,
        w: &ControlWindow,
        el: &Element,
        landing: Option<&Element>,
        action: &Action,
        guard: &Guard,
    ) -> Result<(), ControlError> {
        elements::act(w.id, el, landing, action, guard)
    }

    fn ask(&self, prompt: &Prompt, guard: &Guard) -> Answer {
        let _one = self.prompt.lock().unwrap_or_else(|e| e.into_inner());
        prompt::ask(prompt, guard)
    }

    fn outline(&self, at: Option<(ScreenRect, String)>) {
        let mut shown = self.ring.lock().unwrap_or_else(|e| e.into_inner());
        // The old one goes before the new one comes.
        *shown = None;
        if let Some((rect, caption)) = at {
            let label = self.label.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(label) = label.as_ref() {
                label.keep_off(rect);
            }
            *shown = ring::Ring::show(rect, &caption);
        }
    }

    fn label(&self, text: Option<&str>) {
        let mut shown = self.label.lock().unwrap_or_else(|e| e.into_inner());
        if shown.as_ref().map(ring::Label::text) == text {
            return;
        }
        *shown = None;
        if let Some(text) = text {
            *shown = ring::Label::show(text);
        }
    }

    fn away(&self) -> Option<&'static str> {
        presence::away()
    }

    fn runs_elevated(&self) -> bool {
        screen::process_facts(std::process::id()).is_ok_and(|(_, elevated)| elevated == Some(true))
    }

    fn watch(
        &self,
        stop: Arc<StopFlag>,
        paused: Arc<AtomicBool>,
        stopped: Box<dyn FnOnce() + Send>,
    ) -> Result<Box<dyn Send>, ControlError> {
        Ok(Box::new(input::Watch::start(stop, paused, stopped)?))
    }
}
