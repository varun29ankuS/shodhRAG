//! Windows: the front window, its UI Automation tree, its pixels.
//!
//! UI Automation runs on one dedicated thread, created on the first read and
//! kept for the app's life, with COM initialised once as a multithreaded
//! apartment and never on a pooled thread (Windows OCR shares the blocking
//! pool and may initialise it differently). Keeping that apartment alive
//! keeps the elements a read found reachable for a later Show me; they are
//! held as agile references, which any thread may resolve. UI Automation's
//! connection and transaction timeouts bound each call into a hung app, and
//! the walk checks its limits before each element.
//!
//! Coordinates are physical pixels: every call that reads or captures a
//! rectangle runs per-monitor DPI aware. A capture is a memory DC; no pixel
//! is written to disk.

use std::ffi::c_void;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use ::windows::core::{AgileReference, Interface, BSTR, PCWSTR, PWSTR};
use ::windows::Win32::Foundation::{CloseHandle, BOOL, E_ACCESSDENIED, HANDLE, HWND, LPARAM, RECT};
use ::windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GdiFlush, GetDC,
    ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CAPTUREBLT, DIB_RGB_COLORS,
    HBITMAP, HDC, HGDIOBJ, ROP_CODE, SRCCOPY,
};
use ::windows::Win32::Security::{
    GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY,
};
use ::windows::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
};
use ::windows::Win32::Storage::Xps::{PrintWindow, PRINT_WINDOW_FLAGS};
use ::windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use ::windows::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, OpenProcessToken, QueryFullProcessImageNameW,
    PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use ::windows::Win32::UI::Accessibility::{
    CUIAutomation, CUIAutomation8, IUIAutomation, IUIAutomation2, IUIAutomationCacheRequest,
    IUIAutomationElement, IUIAutomationTextPattern, IUIAutomationTreeWalker,
    UIA_BoundingRectanglePropertyId, UIA_ControlTypePropertyId, UIA_HasKeyboardFocusPropertyId,
    UIA_IsOffscreenPropertyId, UIA_IsPasswordPropertyId, UIA_NamePropertyId, UIA_TextPatternId,
    UIA_ValueValuePropertyId, UIA_PROPERTY_ID,
};
use ::windows::Win32::UI::HiDpi::{
    SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use ::windows::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, GetClassNameW, GetForegroundWindow, GetWindowRect, GetWindowTextLengthW,
    GetWindowTextW, GetWindowThreadProcessId, IsHungAppWindow, IsIconic, IsWindow,
    PW_RENDERFULLCONTENT,
};

use super::{FrontWindow, PlatformError, WalkLimits};
use crate::screen_context::{RawElement, ScreenRect};

/// A window, by its handle (stored as an integer: a handle is plain data,
/// valid to compare and pass on any thread).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NativeWindow {
    hwnd: isize,
}

impl NativeWindow {
    pub(crate) fn hwnd(&self) -> HWND {
        HWND(self.hwnd as *mut c_void)
    }
}

/// A UI Automation element a read found, as an agile reference: any thread
/// can resolve it, and it stays valid while the UI Automation thread's
/// apartment lives (the app's life).
#[derive(Debug, Clone)]
pub struct ElementHandle(AgileReference<IUIAutomationElement>);

/// The longest selection read (the read's budget cuts it further).
const MAX_SELECTION_CHARS: i32 = 20_000;
/// UI Automation gives up on an unresponsive app after these (ms).
const CONNECTION_TIMEOUT_MS: u32 = 2_000;
const TRANSACTION_TIMEOUT_MS: u32 = 2_000;
/// How long a caller waits for the UI Automation thread beyond the walk's own
/// budget (one call into a hung app can take both timeouts above).
pub(crate) const UIA_WAIT_MARGIN: Duration = Duration::from_secs(10);
/// How long a capture may take (a window that stops answering mid-capture).
const CAPTURE_WAIT: Duration = Duration::from_secs(5);

/// The properties every walked element carries in one round trip.
const CACHED: [UIA_PROPERTY_ID; 7] = [
    UIA_NamePropertyId,
    UIA_ValueValuePropertyId,
    UIA_BoundingRectanglePropertyId,
    UIA_IsOffscreenPropertyId,
    UIA_IsPasswordPropertyId,
    UIA_HasKeyboardFocusPropertyId,
    UIA_ControlTypePropertyId,
];

// ── DPI ──────────────────────────────────────────────────────────

/// Per-monitor DPI awareness for this thread until dropped, so rectangles
/// are in physical pixels whatever the process's own awareness.
pub(crate) struct PhysicalPixels(DPI_AWARENESS_CONTEXT);

impl PhysicalPixels {
    pub(crate) fn new() -> Self {
        // SAFETY: changes only this thread's awareness; restored on drop.
        Self(unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) })
    }
}

impl Drop for PhysicalPixels {
    fn drop(&mut self) {
        if !self.0 .0.is_null() {
            // SAFETY: restores the context this thread had.
            unsafe { SetThreadDpiAwarenessContext(self.0) };
        }
    }
}

pub(crate) fn rect(r: RECT) -> ScreenRect {
    ScreenRect::new(
        f64::from(r.left),
        f64::from(r.top),
        f64::from(r.right - r.left),
        f64::from(r.bottom - r.top),
    )
}

fn window_rect(hwnd: HWND) -> Option<ScreenRect> {
    let _physical = PhysicalPixels::new();
    let mut r = RECT::default();
    // SAFETY: `r` is a valid out pointer.
    unsafe { GetWindowRect(hwnd, &mut r) }.ok()?;
    let bounds = rect(r);
    (!bounds.is_empty()).then_some(bounds)
}

// ── The front window ─────────────────────────────────────────────

/// The foreground window's handle: one call, for the shortcut's handler.
pub fn front_native() -> Result<NativeWindow, PlatformError> {
    // SAFETY: no arguments; a null handle is checked below.
    let hwnd = unsafe { GetForegroundWindow() };
    if hwnd.0.is_null() {
        return Err(PlatformError::Failed("no window is in front".to_string()));
    }
    Ok(NativeWindow {
        hwnd: hwnd.0 as isize,
    })
}

pub fn describe(native: &NativeWindow) -> Result<FrontWindow, PlatformError> {
    // SAFETY: a stale handle makes IsWindow false.
    if !unsafe { IsWindow(native.hwnd()) }.as_bool() {
        return Err(PlatformError::Failed("the window closed".to_string()));
    }
    window_for(native.hwnd())
}

/// The process that owns `hwnd` (0: none).
pub(crate) fn window_pid(hwnd: HWND) -> u32 {
    let mut pid = 0u32;
    // SAFETY: `pid` is a valid out pointer.
    unsafe { GetWindowThreadProcessId(hwnd, Some(std::ptr::addr_of_mut!(pid))) };
    pid
}

/// The executable of a Store (UWP) app's frame: the frame belongs to it, the
/// app itself to the `Windows.UI.Core.CoreWindow` inside.
const FRAME_HOST: &str = "ApplicationFrameHost.exe";
const CORE_WINDOW_CLASS: &str = "Windows.UI.Core.CoreWindow";

unsafe extern "system" fn find_core_window(hwnd: HWND, found: LPARAM) -> BOOL {
    let mut class = [0u16; 64];
    let len = GetClassNameW(hwnd, &mut class);
    if String::from_utf16_lossy(&class[..len.clamp(0, 64) as usize]) == CORE_WINDOW_CLASS {
        // SAFETY: `found` is the address of the caller's isize, alive for the call.
        *(found.0 as *mut isize) = hwnd.0 as isize;
        return BOOL(0);
    }
    BOOL(1)
}

/// The Store app inside a frame host's window `frame`, if one is there.
fn store_app_window(frame: HWND) -> Option<HWND> {
    let mut found: isize = 0;
    // SAFETY: the callback writes `found` only while EnumChildWindows runs.
    unsafe {
        let _ = EnumChildWindows(
            frame,
            Some(find_core_window),
            LPARAM(std::ptr::addr_of_mut!(found) as isize),
        );
    }
    (found != 0).then_some(HWND(found as *mut c_void))
}

/// The window `hwnd` as a read sees it. The title is left empty: it is asked
/// for ([`window_title`]) once the app is known not to be blocked.
pub(crate) fn window_for(hwnd: HWND) -> Result<FrontWindow, PlatformError> {
    let mut pid = window_pid(hwnd);
    if pid == 0 {
        return Err(PlatformError::Failed(
            "the window has no process".to_string(),
        ));
    }
    let bounds = window_rect(hwnd)
        .ok_or_else(|| PlatformError::Failed("the window has no size".to_string()))?;
    let (mut app, mut process) = app_name(pid)?;
    let mut aliases = Vec::new();
    if process.eq_ignore_ascii_case(FRAME_HOST) {
        // A Store app: its frame says nothing about which app it is, so the
        // app inside is named, the frame kept as an alias. Without the app
        // inside (suspended), the window cannot be told apart from any other
        // Store app's and is not read.
        let inner = store_app_window(hwnd)
            .map(window_pid)
            .filter(|inner| *inner != 0 && *inner != pid)
            .ok_or_else(|| {
                PlatformError::Failed("the Store app in this window could not be told".to_string())
            })?;
        let (inner_app, inner_process) = app_name(inner)?;
        aliases = vec![app, process];
        app = inner_app;
        process = inner_process;
        pid = inner;
    }
    Ok(FrontWindow {
        app,
        process,
        aliases,
        title: String::new(),
        bounds,
        pid,
        is_shodh: pid == std::process::id(),
        native: NativeWindow {
            hwnd: hwnd.0 as isize,
        },
    })
}

/// The window's title now (the window manager's caption), whole.
pub fn window_title(w: &FrontWindow) -> Result<String, PlatformError> {
    Ok(caption(w.native.hwnd()))
}

pub(crate) fn caption(hwnd: HWND) -> String {
    // SAFETY: plain query; the buffer below is sized from it.
    let len = unsafe { GetWindowTextLengthW(hwnd) }.max(0) as usize;
    let mut buf = vec![0u16; len + 1];
    // SAFETY: the buffer's length is passed with it.
    let copied = unsafe { GetWindowTextW(hwnd, &mut buf) };
    String::from_utf16_lossy(&buf[..copied.clamp(0, len as i32 + 1) as usize])
}

/// Closes a kernel handle when dropped.
struct Owned(HANDLE);

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: the handle was opened by this module and is closed once.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// The app's name and its executable's file name. A process Shodh may not
/// even query (protected, or above Shodh's rights) is not read at all.
fn app_name(pid: u32) -> Result<(String, String), PlatformError> {
    let mut wide = process_path(&open_process(pid)?)?;
    let path = String::from_utf16_lossy(&wide);
    let file = path.rsplit(['\\', '/']).next().unwrap_or(&path).to_string();
    let stem = file
        .rsplit_once('.')
        .map_or(file.as_str(), |(stem, _)| stem)
        .to_string();
    wide.push(0);
    let app = file_description(&wide)
        .filter(|d| !d.is_empty())
        .unwrap_or(stem);
    Ok((app, file))
}

fn open_process(pid: u32) -> Result<Owned, PlatformError> {
    // SAFETY: plain call; the handle is owned by the caller.
    match unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) } {
        Ok(handle) => Ok(Owned(handle)),
        Err(e) if e.code() == E_ACCESSDENIED => Err(PlatformError::Elevated),
        Err(e) => Err(PlatformError::Failed(format!(
            "the window's process could not be opened: {e}"
        ))),
    }
}

/// Process `pid`'s executable (its full path) and whether it runs elevated
/// (`None`: its rights cannot be read).
pub(crate) fn process_facts(pid: u32) -> Result<(String, Option<bool>), PlatformError> {
    let process = open_process(pid)?;
    let path = String::from_utf16_lossy(&process_path(&process)?);
    Ok((path, token_elevated(process.0)))
}

/// The full path of `process`'s executable.
fn process_path(process: &Owned) -> Result<Vec<u16>, PlatformError> {
    let mut buf = vec![0u16; 32_768];
    let mut len = buf.len() as u32;
    // SAFETY: the buffer and its length in characters go together.
    unsafe {
        QueryFullProcessImageNameW(
            process.0,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
    }
    .map_err(|e| PlatformError::Failed(format!("the window's app is unknown: {e}")))?;
    buf.truncate(len as usize);
    Ok(buf)
}

/// The `FileDescription` of the executable at `path` (nul-terminated): the
/// name its maker gives it ("Google Chrome").
fn file_description(path: &[u16]) -> Option<String> {
    let file = PCWSTR(path.as_ptr());
    // SAFETY: `path` is nul-terminated.
    let size = unsafe { GetFileVersionInfoSizeW(file, None) };
    if size == 0 {
        return None;
    }
    let mut data = vec![0u8; size as usize];
    // SAFETY: the buffer is `size` bytes.
    unsafe { GetFileVersionInfoW(file, 0, size, data.as_mut_ptr().cast()) }.ok()?;
    let mut translation = String::from("040904b0");
    let mut ptr: *mut c_void = std::ptr::null_mut();
    let mut len = 0u32;
    let key: Vec<u16> = "\\VarFileInfo\\Translation\0".encode_utf16().collect();
    // SAFETY: `data` holds the version block; the out pointers are valid.
    let found = unsafe {
        VerQueryValueW(
            data.as_ptr().cast(),
            PCWSTR(key.as_ptr()),
            &mut ptr,
            &mut len,
        )
    };
    if found.as_bool() && len >= 4 && !ptr.is_null() {
        // SAFETY: the translation entry is two u16 values inside `data`.
        let (lang, codepage) = unsafe {
            let words = ptr.cast::<u16>();
            (*words, *words.add(1))
        };
        translation = format!("{lang:04x}{codepage:04x}");
    }
    let key: Vec<u16> = format!("\\StringFileInfo\\{translation}\\FileDescription\0")
        .encode_utf16()
        .collect();
    // SAFETY: as above.
    let found = unsafe {
        VerQueryValueW(
            data.as_ptr().cast(),
            PCWSTR(key.as_ptr()),
            &mut ptr,
            &mut len,
        )
    };
    if !found.as_bool() || ptr.is_null() || len == 0 {
        return None;
    }
    // SAFETY: `len` characters inside `data`.
    let text = unsafe { std::slice::from_raw_parts(ptr.cast::<u16>(), len as usize) };
    Some(
        String::from_utf16_lossy(text)
            .trim_end_matches('\0')
            .trim()
            .to_string(),
    )
}

/// Whether `process`'s token is elevated (`None`: it cannot be read).
fn token_elevated(process: HANDLE) -> Option<bool> {
    let mut token = HANDLE::default();
    // SAFETY: `token` is a valid out pointer.
    unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) }.ok()?;
    let token = Owned(token);
    let mut elevation = TOKEN_ELEVATION::default();
    let mut written = 0u32;
    // SAFETY: the buffer is a TOKEN_ELEVATION of the size passed.
    unsafe {
        GetTokenInformation(
            token.0,
            TokenElevation,
            Some(std::ptr::addr_of_mut!(elevation).cast()),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut written,
        )
    }
    .ok()?;
    Some(elevation.TokenIsElevated != 0)
}

/// Whether process `pid` runs with rights Shodh does not have: elevated
/// while Shodh is not, or so protected that its token cannot be read.
fn runs_above_us(pid: u32) -> bool {
    // SAFETY: the pseudo handle needs no closing.
    if token_elevated(unsafe { GetCurrentProcess() }).unwrap_or(false) {
        return false;
    }
    // SAFETY: plain call; the handle is owned below.
    match unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) } {
        Ok(handle) => {
            let process = Owned(handle);
            token_elevated(process.0).unwrap_or(true)
        }
        Err(_) => true,
    }
}

// ── The UI Automation thread ─────────────────────────────────────

type Job = Box<dyn FnOnce(Result<&IUIAutomation, &str>) + Send>;

fn uia_slot() -> &'static Mutex<Option<mpsc::Sender<Job>>> {
    static JOBS: OnceLock<Mutex<Option<mpsc::Sender<Job>>>> = OnceLock::new();
    JOBS.get_or_init(|| Mutex::new(None))
}

/// Jobs for the UI Automation thread, started on first use, and again after
/// it stopped.
fn uia_jobs() -> Result<mpsc::Sender<Job>, PlatformError> {
    let mut slot = uia_slot().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(jobs) = slot.as_ref() {
        return Ok(jobs.clone());
    }
    let (tx, rx) = mpsc::channel::<Job>();
    std::thread::Builder::new()
        .name("shodh-screen-uia".to_string())
        .spawn(move || {
            // Physical pixels for every rectangle this thread reads.
            let _physical = PhysicalPixels::new();
            // SAFETY: once, on this thread; never uninitialised, so the
            // apartment (and the elements it holds) lives as long as the app.
            let init = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            let automation = if init.is_err() {
                Err(format!("COM could not start: {init:?}"))
            } else {
                create_automation()
            };
            for job in rx {
                // A job that panics fails its own read (its reply is never
                // sent); the thread goes on serving the next one.
                let ran = catch_unwind(AssertUnwindSafe(|| {
                    job(automation.as_ref().map_err(String::as_str))
                }));
                if ran.is_err() {
                    tracing::error!("a UI Automation job panicked");
                }
            }
        })
        .map_err(|e| PlatformError::Failed(format!("the screen reader thread: {e}")))?;
    *slot = Some(tx.clone());
    Ok(tx)
}

fn create_automation() -> Result<IUIAutomation, String> {
    // SAFETY: COM is initialised on this thread.
    let automation: IUIAutomation = unsafe {
        CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)
            .or_else(|_| CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER))
    }
    .map_err(|e| format!("UI Automation is unavailable: {e}"))?;
    if let Ok(timeouts) = automation.cast::<IUIAutomation2>() {
        // SAFETY: plain setters.
        unsafe {
            let _ = timeouts.SetConnectionTimeout(CONNECTION_TIMEOUT_MS);
            let _ = timeouts.SetTransactionTimeout(TRANSACTION_TIMEOUT_MS);
        }
    }
    Ok(automation)
}

/// Runs `f` on the UI Automation thread and waits up to `wait` for it.
pub(crate) fn on_uia_thread<T: Send + 'static>(
    wait: Duration,
    f: impl FnOnce(&IUIAutomation) -> Result<T, PlatformError> + Send + 'static,
) -> Result<T, PlatformError> {
    let (tx, rx) = mpsc::channel();
    let job: Job = Box::new(move |automation| {
        let result = match automation {
            Ok(automation) => f(automation),
            Err(e) => Err(PlatformError::Failed(e.to_string())),
        };
        let _ = tx.send(result);
    });
    if uia_jobs()?.send(job).is_err() {
        // The thread is gone: the next read starts a new one.
        *uia_slot().lock().unwrap_or_else(|e| e.into_inner()) = None;
        return Err(PlatformError::Failed(
            "the screen reader thread stopped".to_string(),
        ));
    }
    rx.recv_timeout(wait).map_err(|e| match e {
        mpsc::RecvTimeoutError::Timeout => {
            PlatformError::Failed("the window did not answer UI Automation in time".to_string())
        }
        mpsc::RecvTimeoutError::Disconnected => {
            PlatformError::Failed("the UI Automation read failed".to_string())
        }
    })?
}

// ── The accessibility walk ───────────────────────────────────────

/// UI Automation's control type in words.
pub(crate) fn role_name(control_type: i32) -> &'static str {
    match control_type {
        50000 => "button",
        50001 => "calendar",
        50002 => "check box",
        50003 => "combo box",
        50004 => "edit",
        50005 => "link",
        50006 => "image",
        50007 => "list item",
        50008 => "list",
        50009 => "menu",
        50010 => "menu bar",
        50011 => "menu item",
        50012 => "progress bar",
        50013 => "radio button",
        50014 => "scroll bar",
        50015 => "slider",
        50016 => "spinner",
        50017 => "status bar",
        50018 => "tab",
        50019 => "tab item",
        50020 => "text",
        50021 => "tool bar",
        50022 => "tooltip",
        50023 => "tree",
        50024 => "tree item",
        50026 => "group",
        50027 => "thumb",
        50028 => "data grid",
        50029 => "data item",
        50030 => "document",
        50031 => "split button",
        50032 => "window",
        50033 => "pane",
        50034 => "header",
        50035 => "header item",
        50036 => "table",
        50037 => "title bar",
        50038 => "separator",
        _ => "element",
    }
}

pub fn read_accessibility(
    w: &FrontWindow,
    limits: WalkLimits,
) -> Result<(Option<String>, Vec<RawElement>), PlatformError> {
    if runs_above_us(w.pid) {
        return Err(PlatformError::Elevated);
    }
    let native = w.native;
    let window = w.bounds;
    let pid = w.pid;
    on_uia_thread(limits.budget + UIA_WAIT_MARGIN, move |automation| {
        // SAFETY: UI Automation calls on its own COM thread.
        unsafe { walk(automation, native.hwnd(), window, pid, limits) }
    })
}

fn failed(what: &str) -> impl FnOnce(::windows::core::Error) -> PlatformError + '_ {
    move |e| PlatformError::Failed(format!("{what}: {e}"))
}

/// The window's tree, depth first in document order, within `limits`.
///
/// # Safety
/// Call on the UI Automation thread.
unsafe fn walk(
    automation: &IUIAutomation,
    hwnd: HWND,
    window: ScreenRect,
    pid: u32,
    limits: WalkLimits,
) -> Result<(Option<String>, Vec<RawElement>), PlatformError> {
    let started = Instant::now();
    let root = automation.ElementFromHandle(hwnd).map_err(|e| {
        if e.code() == E_ACCESSDENIED {
            PlatformError::Elevated
        } else {
            PlatformError::Failed(format!("UI Automation could not open the window: {e}"))
        }
    })?;
    let cache: IUIAutomationCacheRequest = automation
        .CreateCacheRequest()
        .map_err(failed("the cache request"))?;
    for property in CACHED {
        cache
            .AddProperty(property)
            .map_err(failed("a cached property"))?;
    }
    let walker: IUIAutomationTreeWalker = automation
        .ControlViewWalker()
        .map_err(failed("the tree walker"))?;

    let mut elements = Vec::new();
    let mut visited = 0usize;
    // (element to visit, its depth). A popped element pushes its next
    // sibling, then its first child, so its subtree comes before the sibling.
    let mut stack: Vec<(IUIAutomationElement, usize)> = Vec::new();
    if let Ok(first) = walker.GetFirstChildElementBuildCache(&root, &cache) {
        stack.push((first, 1));
    }
    while let Some((el, depth)) = stack.pop() {
        if visited >= limits.max_nodes || started.elapsed() >= limits.budget {
            break;
        }
        visited += 1;
        if let Ok(next) = walker.GetNextSiblingElementBuildCache(&el, &cache) {
            stack.push((next, depth));
        }
        let raw = cached_element(&el, &window);
        let password = raw.is_password;
        elements.push(raw);
        if depth < limits.max_depth && !password {
            if let Ok(child) = walker.GetFirstChildElementBuildCache(&el, &cache) {
                stack.push((child, depth + 1));
            }
        }
    }
    let selection = selection(automation, pid);
    Ok((selection, elements))
}

pub(crate) fn bool_of(value: ::windows::core::Result<::windows::Win32::Foundation::BOOL>) -> bool {
    value.map(|b| b.as_bool()).unwrap_or(false)
}

/// One element from its cached properties. A password field keeps no value
/// (UI Automation hides it too; this does not rely on that).
///
/// # Safety
/// Call on the UI Automation thread with an element from a cached walk.
unsafe fn cached_element(el: &IUIAutomationElement, window: &ScreenRect) -> RawElement {
    let is_password = bool_of(el.CachedIsPassword());
    let name = el.CachedName().map(|n| n.to_string()).unwrap_or_default();
    let value = if is_password {
        String::new()
    } else {
        el.GetCachedPropertyValue(UIA_ValueValuePropertyId)
            .ok()
            .and_then(|v| BSTR::try_from(&v).ok())
            .map(|v| v.to_string())
            .unwrap_or_default()
    };
    let bounds = el
        .CachedBoundingRectangle()
        .map(rect)
        .unwrap_or(ScreenRect::new(0.0, 0.0, 0.0, 0.0));
    let is_offscreen = bool_of(el.CachedIsOffscreen()) || !bounds.intersects(window);
    let role = el
        .CachedControlType()
        .map(|t| role_name(t.0))
        .unwrap_or("element")
        .to_string();
    let has_text = !name.trim().is_empty() || !value.trim().is_empty();
    let handle = if has_text && !is_password {
        AgileReference::new(el).ok().map(ElementHandle)
    } else {
        None
    };
    RawElement {
        role,
        name,
        value,
        bounds,
        is_password,
        is_offscreen,
        is_focused: bool_of(el.CachedHasKeyboardFocus()),
        handle,
    }
}

/// The text selected in the focused element, when it is in this window's
/// process and not a password field.
///
/// # Safety
/// Call on the UI Automation thread.
unsafe fn selection(automation: &IUIAutomation, pid: u32) -> Option<String> {
    let focused = automation.GetFocusedElement().ok()?;
    if focused.CurrentProcessId().ok()? as u32 != pid || bool_of(focused.CurrentIsPassword()) {
        return None;
    }
    let pattern: IUIAutomationTextPattern = focused.GetCurrentPatternAs(UIA_TextPatternId).ok()?;
    let ranges = pattern.GetSelection().ok()?;
    let mut parts = Vec::new();
    for i in 0..ranges.Length().ok()? {
        if let Ok(text) = ranges
            .GetElement(i)
            .and_then(|r| r.GetText(MAX_SELECTION_CHARS))
        {
            let text = text.to_string();
            if !text.trim().is_empty() {
                parts.push(text);
            }
        }
    }
    let joined = parts.join("\n");
    (!joined.trim().is_empty()).then_some(joined)
}

// ── Now, for Show me ─────────────────────────────────────────────

#[cfg_attr(not(test), allow(dead_code))] // Show me's re-check calls it
pub fn element_bounds_now(h: &ElementHandle) -> Option<ScreenRect> {
    let reference = h.0.clone();
    on_uia_thread(UIA_WAIT_MARGIN, move |_| {
        // SAFETY: UI Automation calls on its own COM thread.
        unsafe {
            let el = reference.resolve().map_err(failed("the element is gone"))?;
            if bool_of(el.CurrentIsOffscreen()) {
                return Ok(None);
            }
            let bounds = rect(
                el.CurrentBoundingRectangle()
                    .map_err(failed("the element's bounds"))?,
            );
            Ok((!bounds.is_empty()).then_some(bounds))
        }
    })
    .ok()
    .flatten()
}

#[cfg_attr(not(test), allow(dead_code))] // Show me's re-check calls it
pub fn window_bounds_now(w: &NativeWindow) -> Option<ScreenRect> {
    // SAFETY: a stale handle makes IsWindow false.
    if !unsafe { IsWindow(w.hwnd()) }.as_bool() {
        return None;
    }
    window_rect(w.hwnd())
}

#[cfg_attr(not(test), allow(dead_code))] // Show me's re-check calls it
pub fn is_front(w: &NativeWindow) -> bool {
    // SAFETY: no arguments.
    let front = unsafe { GetForegroundWindow() };
    front == w.hwnd()
}

// ── Pixels ───────────────────────────────────────────────────────

/// A DIB section of `width` × `height` 32-bit pixels, top-down, selected into
/// its own memory DC; everything is released when dropped.
struct MemoryBitmap {
    screen: HDC,
    dc: HDC,
    bitmap: HBITMAP,
    previous: HGDIOBJ,
    bits: *mut c_void,
    width: u32,
    height: u32,
}

impl MemoryBitmap {
    /// # Safety
    /// Use and drop on one thread.
    unsafe fn new(width: u32, height: u32) -> Result<Self, PlatformError> {
        let screen = GetDC(HWND::default());
        if screen.is_invalid() {
            return Err(PlatformError::Failed(
                "the screen could not be drawn from".to_string(),
            ));
        }
        let dc = CreateCompatibleDC(screen);
        if dc.is_invalid() {
            ReleaseDC(HWND::default(), screen);
            return Err(PlatformError::Failed(
                "no memory for the window's pixels".to_string(),
            ));
        }
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width as i32,
                biHeight: -(height as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut c_void = std::ptr::null_mut();
        let bitmap = match CreateDIBSection(
            screen,
            &info,
            DIB_RGB_COLORS,
            &mut bits,
            HANDLE::default(),
            0,
        ) {
            Ok(bitmap) if !bits.is_null() => bitmap,
            other => {
                if let Ok(bitmap) = other {
                    let _ = DeleteObject(bitmap);
                }
                let _ = DeleteDC(dc);
                ReleaseDC(HWND::default(), screen);
                return Err(PlatformError::Failed(
                    "no memory for the window's pixels".to_string(),
                ));
            }
        };
        let previous = SelectObject(dc, bitmap);
        Ok(Self {
            screen,
            dc,
            bitmap,
            previous,
            bits,
            width,
            height,
        })
    }

    /// The pixels as RGBA, opaque (the DIB is BGRA with no meaningful alpha).
    ///
    /// # Safety
    /// After drawing into `self.dc` is done.
    unsafe fn to_rgba(&self) -> Result<image::RgbaImage, PlatformError> {
        // Every GDI drawing into the DIB is finished before its bits are read.
        let _ = GdiFlush();
        let len = self.width as usize * self.height as usize * 4;
        let bgra = std::slice::from_raw_parts(self.bits.cast::<u8>(), len);
        image::RgbaImage::from_raw(self.width, self.height, rgba_of_bgra(bgra))
            .ok_or_else(|| PlatformError::Failed("the window's pixels".to_string()))
    }
}

/// BGRA pixels (a DIB's, whose fourth byte means nothing) as opaque RGBA.
fn rgba_of_bgra(bgra: &[u8]) -> Vec<u8> {
    let mut rgba = Vec::with_capacity(bgra.len());
    for px in bgra.chunks_exact(4) {
        rgba.extend_from_slice(&[px[2], px[1], px[0], 255]);
    }
    rgba
}

impl Drop for MemoryBitmap {
    fn drop(&mut self) {
        // SAFETY: each object was created by `new` and is released once.
        unsafe {
            SelectObject(self.dc, self.previous);
            let _ = DeleteObject(self.bitmap);
            let _ = DeleteDC(self.dc);
            ReleaseDC(HWND::default(), self.screen);
        }
    }
}

/// A capture thread is running. One at a time: a capture stuck in an app
/// that stopped answering keeps its thread (and the DC and bitmap it owns,
/// freed when it ends), and no other capture starts beside it.
static CAPTURING: AtomicBool = AtomicBool::new(false);

/// Clears [`CAPTURING`] when the capture thread ends, however it ends.
struct CaptureSlot;

impl Drop for CaptureSlot {
    fn drop(&mut self) {
        CAPTURING.store(false, Ordering::SeqCst);
    }
}

/// Runs `capture` on a thread of its own and waits up to [`CAPTURE_WAIT`]:
/// drawing a window asks its app, which may have stopped answering. The
/// thread owns everything it draws with, so it is all released when it ends.
fn bounded_capture(
    capture: impl FnOnce() -> Result<image::RgbaImage, PlatformError> + Send + 'static,
) -> Result<image::RgbaImage, PlatformError> {
    if CAPTURING.swap(true, Ordering::SeqCst) {
        return Err(PlatformError::Failed(
            "an earlier capture has not finished".to_string(),
        ));
    }
    let slot = CaptureSlot;
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("shodh-screen-capture".to_string())
        .spawn(move || {
            let _slot = slot;
            let _physical = PhysicalPixels::new();
            let _ = tx.send(capture());
        })
        .map_err(|e| PlatformError::Failed(format!("the capture thread: {e}")))?;
    rx.recv_timeout(CAPTURE_WAIT)
        .map_err(|_| PlatformError::Failed("the window did not draw in time".to_string()))?
}

pub fn capture_window(w: &FrontWindow) -> Result<image::RgbaImage, PlatformError> {
    let native = w.native;
    bounded_capture(move || {
        let hwnd = native.hwnd();
        // SAFETY: plain queries of a window handle.
        unsafe {
            if !IsWindow(hwnd).as_bool() {
                return Err(PlatformError::Failed("the window closed".to_string()));
            }
            if IsIconic(hwnd).as_bool() {
                return Err(PlatformError::Failed("the window is minimised".to_string()));
            }
            if IsHungAppWindow(hwnd).as_bool() {
                return Err(PlatformError::Failed(
                    "the window is not responding".to_string(),
                ));
            }
        }
        let bounds = window_rect(hwnd)
            .ok_or_else(|| PlatformError::Failed("the window has no size".to_string()))?;
        // SAFETY: the bitmap lives on this thread only; PrintWindow draws the
        // window, as the compositor shows it, into the memory DC.
        unsafe {
            let bitmap = MemoryBitmap::new(bounds.width as u32, bounds.height as u32)?;
            if !PrintWindow(hwnd, bitmap.dc, PRINT_WINDOW_FLAGS(PW_RENDERFULLCONTENT)).as_bool() {
                return Err(PlatformError::Failed(
                    "the window could not be drawn".to_string(),
                ));
            }
            bitmap.to_rgba()
        }
    })
}

#[cfg_attr(not(test), allow(dead_code))] // Show me's OCR re-check calls it
pub fn capture_region(rect: ScreenRect) -> Result<image::RgbaImage, PlatformError> {
    if rect.is_empty() {
        return Err(PlatformError::Failed("an empty region".to_string()));
    }
    bounded_capture(move || {
        let (x, y) = (rect.x.round() as i32, rect.y.round() as i32);
        let (width, height) = (rect.width.round() as u32, rect.height.round() as u32);
        // SAFETY: the bitmap lives on this thread only; BitBlt copies the
        // screen's pixels in the rectangle into it.
        unsafe {
            let bitmap = MemoryBitmap::new(width, height)?;
            BitBlt(
                bitmap.dc,
                0,
                0,
                width as i32,
                height as i32,
                bitmap.screen,
                x,
                y,
                ROP_CODE(SRCCOPY.0 | CAPTUREBLT.0),
            )
            .map_err(failed("the screen could not be copied"))?;
            bitmap.to_rgba()
        }
    })
}

#[cfg(all(test, windows))]
pub(crate) mod tests {
    use super::*;
    use ::windows::core::w;
    use ::windows::Win32::Foundation::HINSTANCE;
    use ::windows::Win32::Foundation::{LPARAM, WPARAM};
    use ::windows::Win32::System::Threading::GetCurrentThreadId;
    use ::windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, DispatchMessageW, GetMessageW, PostThreadMessageW,
        SetForegroundWindow, TranslateMessage, ES_PASSWORD, HMENU, MSG, WINDOW_EX_STYLE,
        WINDOW_STYLE, WM_QUIT, WS_BORDER, WS_CHILD, WS_OVERLAPPEDWINDOW, WS_VISIBLE,
    };

    /// Window tests take the foreground and the screen: one at a time.
    pub(crate) static ONE_WINDOW: Mutex<()> = Mutex::new(());

    /// A top-level window on a thread of its own that pumps its messages (UI
    /// Automation asks the window's thread), closed when dropped.
    struct TestWindow {
        hwnd: HWND,
        thread_id: u32,
        thread: Option<std::thread::JoinHandle<()>>,
    }

    impl TestWindow {
        fn open(children: impl FnOnce(HWND) + Send + 'static) -> Self {
            let (tx, rx) = mpsc::channel::<(isize, u32)>();
            let thread = std::thread::spawn(move || unsafe {
                let hwnd = CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    w!("STATIC"),
                    w!("Screen test window"),
                    WS_OVERLAPPEDWINDOW | WS_VISIBLE,
                    120,
                    120,
                    640,
                    480,
                    HWND::default(),
                    HMENU::default(),
                    HINSTANCE::default(),
                    None,
                )
                .expect("the test window");
                children(hwnd);
                let _ = SetForegroundWindow(hwnd);
                tx.send((hwnd.0 as isize, GetCurrentThreadId())).unwrap();
                let mut msg = MSG::default();
                while GetMessageW(&mut msg, HWND::default(), 0, 0).0 > 0 {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                let _ = DestroyWindow(hwnd);
            });
            let (hwnd, thread_id) = rx
                .recv_timeout(Duration::from_secs(30))
                .expect("the test window opened");
            Self {
                hwnd: HWND(hwnd as *mut c_void),
                thread_id,
                thread: Some(thread),
            }
        }
    }

    impl Drop for TestWindow {
        fn drop(&mut self) {
            unsafe {
                let _ = PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
            }
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }

    unsafe fn child(
        parent: HWND,
        class: PCWSTR,
        text: PCWSTR,
        style: WINDOW_STYLE,
        y: i32,
        id: isize,
    ) {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class,
            text,
            WS_CHILD | WS_VISIBLE | style,
            12,
            y,
            360,
            26,
            parent,
            HMENU(id as *mut c_void),
            HINSTANCE::default(),
            None,
        )
        .expect("a child control");
    }

    fn form() -> TestWindow {
        TestWindow::open(|parent| unsafe {
            child(
                parent,
                w!("STATIC"),
                w!("Shodh screen test 4821"),
                WINDOW_STYLE(0),
                12,
                1,
            );
            child(
                parent,
                w!("EDIT"),
                w!("visible field text"),
                WS_BORDER,
                52,
                2,
            );
            child(
                parent,
                w!("EDIT"),
                w!("hunter2"),
                WS_BORDER | WINDOW_STYLE(ES_PASSWORD as u32),
                92,
                3,
            );
        })
    }

    #[test]
    fn reads_its_own_test_window_text_with_bounds_inside_it() {
        let _one = ONE_WINDOW.lock().unwrap_or_else(|e| e.into_inner());
        let window = form();
        let w = window_for(window.hwnd).expect("the test window");
        assert!(w.is_shodh, "the test window is this process's own");
        let (_, elements) = read_accessibility(&w, WalkLimits::DEFAULT).expect("the walk");
        let label = elements
            .iter()
            .find(|e| e.text().contains("Shodh screen test 4821"))
            .unwrap_or_else(|| panic!("the label was read: {elements:?}"));
        let b = label.bounds;
        assert!(
            b.x >= w.bounds.x
                && b.y >= w.bounds.y
                && b.right() <= w.bounds.right()
                && b.bottom() <= w.bounds.bottom(),
            "{b:?} inside {:?}",
            w.bounds
        );
        assert!(elements
            .iter()
            .any(|e| e.text().contains("visible field text")));
        // The shortcut hands over the window that was in front, and it is this one that is read.
        let described = describe(&w.native).expect("the test window");
        assert_eq!(described.native, w.native);
        assert!(described.is_shodh, "described as {}", described.app);
        // Which window that is, Windows decides: it leaves another program's (the console the
        // tests run in) in front, whatever this one asks. Whoever's it is, it is the one told.
        let before = front_native().expect("a window in front");
        let told = crate::screen_context::platform::front_window();
        if let (Ok(told), Ok(after)) = (told, front_native()) {
            assert!(
                told.native == before || told.native == after,
                "front window: {}",
                told.app
            );
        }
    }

    #[test]
    fn password_edit_is_marked_password() {
        let _one = ONE_WINDOW.lock().unwrap_or_else(|e| e.into_inner());
        let window = form();
        let w = window_for(window.hwnd).expect("the test window");
        let (selection, elements) = read_accessibility(&w, WalkLimits::DEFAULT).expect("the walk");
        assert!(
            elements.iter().any(|e| e.is_password),
            "the password field is marked: {elements:?}"
        );
        let kept: Vec<String> = elements
            .iter()
            .filter(|e| crate::screen_context::filter::keep(e))
            .map(RawElement::text)
            .collect();
        assert!(kept.iter().all(|t| !t.contains("hunter2")), "{kept:?}");
        assert!(!selection.unwrap_or_default().contains("hunter2"));
        let (_, out) = crate::screen_context::filter::fit_budget(None, elements, 20_000);
        assert!(!serde_json::to_string(&out).unwrap().contains("hunter2"));
    }

    #[test]
    fn capture_window_returns_the_window_size() {
        let _one = ONE_WINDOW.lock().unwrap_or_else(|e| e.into_inner());
        let window = form();
        let w = window_for(window.hwnd).expect("the test window");
        let img = capture_window(&w).expect("the capture");
        assert!(
            (f64::from(img.width()) - w.bounds.width).abs() <= 1.0,
            "{} vs {:?}",
            img.width(),
            w.bounds
        );
        assert!(
            (f64::from(img.height()) - w.bounds.height).abs() <= 1.0,
            "{} vs {:?}",
            img.height(),
            w.bounds
        );
        // The capture holds the window's real pixels: Windows OCR (no models
        // needed) reads the label off it. Read at twice the size, as the
        // label is the system's small dialog font.
        use shodh_rag::processing::windows_ocr::{is_ocr_available, ocr_lines_rgba};
        assert!(is_ocr_available(), "Windows OCR on the runner");
        let larger = image::imageops::resize(
            &img,
            img.width() * 2,
            img.height() * 2,
            image::imageops::FilterType::CatmullRom,
        );
        let lines = ocr_lines_rgba(larger.width(), larger.height(), larger.as_raw())
            .expect("Windows OCR reads the capture");
        let text = lines
            .iter()
            .map(|l| l.text.to_lowercase())
            .collect::<Vec<_>>()
            .join(" | ");
        assert!(
            text.contains("4821") || text.contains("screen test"),
            "the label is not in the capture: {text}"
        );
    }

    #[test]
    fn dib_pixels_become_opaque_rgba() {
        // Blue, green, red, then a pixel whose fourth byte is garbage.
        let bgra = [255, 0, 0, 0, 0, 255, 0, 7, 0, 0, 255, 255, 10, 20, 30, 40];
        assert_eq!(
            rgba_of_bgra(&bgra),
            [0, 0, 255, 255, 0, 255, 0, 255, 255, 0, 0, 255, 30, 20, 10, 255]
        );
    }

    fn image_files_in_temp() -> std::collections::BTreeSet<std::path::PathBuf> {
        std::fs::read_dir(std::env::temp_dir())
            .map(|entries| {
                entries
                    .filter_map(Result::ok)
                    .map(|e| e.path())
                    .filter(|p| {
                        p.extension().and_then(|e| e.to_str()).is_some_and(|e| {
                            ["png", "bmp", "jpg", "jpeg", "tif", "tiff"]
                                .contains(&e.to_ascii_lowercase().as_str())
                        })
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    #[test]
    fn no_file_is_written_by_capture() {
        let _one = ONE_WINDOW.lock().unwrap_or_else(|e| e.into_inner());
        let window = form();
        let w = window_for(window.hwnd).expect("the test window");
        let before = image_files_in_temp();
        capture_window(&w).expect("the capture");
        capture_region(ScreenRect::new(w.bounds.x, w.bounds.y, 64.0, 32.0)).expect("a region");
        let after = image_files_in_temp();
        let new: Vec<_> = after.difference(&before).collect();
        assert!(new.is_empty(), "image files appeared: {new:?}");
    }

    #[test]
    fn walk_stops_at_the_node_limit() {
        let _one = ONE_WINDOW.lock().unwrap_or_else(|e| e.into_inner());
        let window = TestWindow::open(|parent| unsafe {
            for i in 0..5_000 {
                let text: Vec<u16> = format!("cell {i}\0").encode_utf16().collect();
                CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    w!("STATIC"),
                    PCWSTR(text.as_ptr()),
                    WS_CHILD | WS_VISIBLE,
                    (i % 10) * 60,
                    (i / 10) * 2,
                    58,
                    2,
                    parent,
                    HMENU((i + 1) as isize as *mut c_void),
                    HINSTANCE::default(),
                    None,
                )
                .expect("a cell");
            }
        });
        let w = window_for(window.hwnd).expect("the test window");
        let limits = WalkLimits {
            max_nodes: 500,
            ..WalkLimits::DEFAULT
        };
        let started = Instant::now();
        let (_, elements) = read_accessibility(&w, limits).expect("the walk");
        let took = started.elapsed();
        assert!(elements.len() <= 500, "{}", elements.len());
        assert!(!elements.is_empty());
        assert!(took < Duration::from_secs(1), "{took:?}");
    }

    #[test]
    fn control_types_read_as_words() {
        assert_eq!(role_name(50000), "button");
        assert_eq!(role_name(50004), "edit");
        assert_eq!(role_name(50020), "text");
        assert_eq!(role_name(1), "element");
    }
}
