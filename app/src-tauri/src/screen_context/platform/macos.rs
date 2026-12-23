//! macOS: the front window, its accessibility tree, the two permissions a
//! read needs, and the window's pixels.
//!
//! - The front app is `NSWorkspace`'s frontmost application; its front
//!   window, the first window of that app in the window server's on-screen
//!   list (front to back, normal layer).
//! - The tree is the app's focused window through the accessibility API
//!   (Accessibility permission). Electron apps build theirs only for an
//!   assistive client, so `AXManualAccessibility` is set first. Secure text
//!   fields are never read.
//! - Pixels come from ScreenCaptureKit's screenshots, which exist from
//!   macOS 14; on 13.x the OCR fallback is not available
//!   ([`OCR_NEEDS_MACOS_14`]). Screen Recording permission is asked for only
//!   when a capture is needed.
//!
//! Coordinates are points of the global display space (top-left origin).
//! The walk goes through [`AxSource`], so tests feed recorded trees (CI
//! runners cannot grant Accessibility).

use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use block2::RcBlock;
use objc2::AnyThread;
use objc2_app_kit::{NSRunningApplication, NSWorkspace};
use objc2_application_services::{
    kAXTrustedCheckOptionPrompt, AXCopyMultipleAttributeOptions, AXError, AXIsProcessTrusted,
    AXIsProcessTrustedWithOptions, AXUIElement, AXValue, AXValueType,
};
use objc2_core_foundation::{
    CFArray, CFBoolean, CFDictionary, CFIndex, CFRetained, CFString, CFType, CGPoint, CGRect,
    CGSize,
};
use objc2_core_graphics::CGImage;
use objc2_foundation::{NSArray, NSError};
use objc2_screen_capture_kit::{
    SCContentFilter, SCDisplay, SCScreenshotManager, SCShareableContent, SCStreamConfiguration,
    SCWindow,
};

use super::{FrontWindow, PlatformError, WalkLimits, OCR_NEEDS_MACOS_14};
use crate::screen_context::{Permission, RawElement, ScreenRect};

/// A window of the window server, and the app that owns it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NativeWindow {
    window_id: u32,
    pid: i32,
}

/// An accessibility element a read found.
#[derive(Clone)]
pub struct ElementHandle(CFRetained<AXUIElement>);

// SAFETY: an AXUIElementRef is an immutable CoreFoundation object (a
// reference to an element in another process); the accessibility API may be
// called with it from any thread, and CoreFoundation's retain and release
// are thread-safe.
unsafe impl Send for ElementHandle {}
// SAFETY: as above; no method mutates the reference.
unsafe impl Sync for ElementHandle {}

impl std::fmt::Debug for ElementHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ElementHandle(AXUIElement)")
    }
}

/// Seconds the accessibility API waits for an app before giving up on a call.
const AX_TIMEOUT_SECONDS: f32 = 1.0;
/// How long a capture may take (ScreenCaptureKit answers on its own queue).
const CAPTURE_WAIT: Duration = Duration::from_secs(10);

// ── CoreGraphics and CoreFoundation calls without a binding here ─

/// `kCGWindowListOptionOnScreenOnly | kCGWindowListExcludeDesktopElements`.
const ON_SCREEN_WINDOWS: u32 = 1 | 16;
/// `kCGWindowListOptionIncludingWindow`.
const ONE_WINDOW: u32 = 8;
/// `kCFNumberSInt64Type`.
const SINT64: CFIndex = 4;
/// `kCGImageAlphaNoneSkipLast | kCGBitmapByteOrder32Big`: RGBX bytes.
const RGBX: u32 = 5 | (4 << 12);

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    static kCGWindowNumber: *const c_void;
    static kCGWindowOwnerPID: *const c_void;
    static kCGWindowLayer: *const c_void;
    static kCGWindowBounds: *const c_void;
    fn CGWindowListCopyWindowInfo(option: u32, relative_to: u32) -> *const c_void;
    fn CGRectMakeWithDictionaryRepresentation(dict: *const c_void, rect: *mut CGRect) -> bool;
    fn CGPreflightScreenCaptureAccess() -> bool;
    fn CGRequestScreenCaptureAccess() -> bool;
    fn CGImageGetWidth(image: *const c_void) -> usize;
    fn CGImageGetHeight(image: *const c_void) -> usize;
    fn CGColorSpaceCreateDeviceRGB() -> *mut c_void;
    fn CGColorSpaceRelease(space: *mut c_void);
    fn CGBitmapContextCreate(
        data: *mut c_void,
        width: usize,
        height: usize,
        bits_per_component: usize,
        bytes_per_row: usize,
        space: *mut c_void,
        bitmap_info: u32,
    ) -> *mut c_void;
    fn CGContextDrawImage(context: *mut c_void, rect: CGRect, image: *const c_void);
    fn CGContextRelease(context: *mut c_void);
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFArrayGetCount(array: *const c_void) -> CFIndex;
    fn CFArrayGetValueAtIndex(array: *const c_void, index: CFIndex) -> *const c_void;
    fn CFDictionaryGetValue(dict: *const c_void, key: *const c_void) -> *const c_void;
    fn CFNumberGetValue(number: *const c_void, kind: CFIndex, value: *mut c_void) -> u8;
    fn CFRelease(cf: *const c_void);
}

/// One window of the window server's list.
struct ListedWindow {
    id: u32,
    pid: i32,
    layer: i64,
    bounds: ScreenRect,
}

fn number(dict: *const c_void, key: *const c_void) -> Option<i64> {
    // SAFETY: `dict` is a window-info dictionary; a missing key is null.
    unsafe {
        let value = CFDictionaryGetValue(dict, key);
        if value.is_null() {
            return None;
        }
        let mut out = 0i64;
        (CFNumberGetValue(value, SINT64, std::ptr::addr_of_mut!(out).cast()) != 0).then_some(out)
    }
}

/// The window server's windows for `option` and `relative_to`, front to back.
fn listed_windows(option: u32, relative_to: u32) -> Vec<ListedWindow> {
    // SAFETY: the list is released below; each entry is a dictionary.
    unsafe {
        let list = CGWindowListCopyWindowInfo(option, relative_to);
        if list.is_null() {
            return Vec::new();
        }
        let mut out = Vec::new();
        for i in 0..CFArrayGetCount(list) {
            let dict = CFArrayGetValueAtIndex(list, i);
            let (Some(id), Some(pid)) = (
                number(dict, kCGWindowNumber),
                number(dict, kCGWindowOwnerPID),
            ) else {
                continue;
            };
            let bounds_dict = CFDictionaryGetValue(dict, kCGWindowBounds);
            let mut rect = CGRect::default();
            if bounds_dict.is_null()
                || !CGRectMakeWithDictionaryRepresentation(bounds_dict, &mut rect)
            {
                continue;
            }
            out.push(ListedWindow {
                id: id as u32,
                pid: pid as i32,
                layer: number(dict, kCGWindowLayer).unwrap_or(0),
                bounds: ScreenRect::new(
                    rect.origin.x,
                    rect.origin.y,
                    rect.size.width,
                    rect.size.height,
                ),
            });
        }
        CFRelease(list);
        out
    }
}

/// The front window of app `pid`: its first normal-layer window on screen.
fn front_window_of(pid: i32) -> Option<ListedWindow> {
    listed_windows(ON_SCREEN_WINDOWS, 0)
        .into_iter()
        .find(|w| w.pid == pid && w.layer == 0 && !w.bounds.is_empty())
}

// ── Accessibility values ─────────────────────────────────────────

fn copy_attr(el: &AXUIElement, name: &str) -> Option<CFRetained<CFType>> {
    let attribute = CFString::from_str(name);
    let mut value: *const CFType = std::ptr::null();
    // SAFETY: `value` is a valid out pointer; a copied value is +1, owned below.
    let error = unsafe { el.copy_attribute_value(&attribute, NonNull::from(&mut value)) };
    if error != AXError::Success {
        return None;
    }
    NonNull::new(value.cast_mut()).map(|value| unsafe { CFRetained::from_raw(value) })
}

fn copy_element(el: &AXUIElement, name: &str) -> Option<CFRetained<AXUIElement>> {
    copy_attr(el, name)?.downcast::<AXUIElement>().ok()
}

fn string_of(value: &CFType) -> Option<String> {
    value.downcast_ref::<CFString>().map(|s| s.to_string())
}

fn point_of(value: &CFType) -> Option<CGPoint> {
    let value = value.downcast_ref::<AXValue>()?;
    let mut point = CGPoint::default();
    // SAFETY: the out pointer is a CGPoint, the type asked for.
    unsafe { value.value(AXValueType::CGPoint, NonNull::from(&mut point).cast()) }.then_some(point)
}

fn size_of_value(value: &CFType) -> Option<CGSize> {
    let value = value.downcast_ref::<AXValue>()?;
    let mut size = CGSize::default();
    // SAFETY: the out pointer is a CGSize, the type asked for.
    unsafe { value.value(AXValueType::CGSize, NonNull::from(&mut size).cast()) }.then_some(size)
}

/// What a walk reads of one element.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AxAttrs {
    pub role: String,
    pub subrole: String,
    pub title: String,
    pub value: String,
    pub description: String,
    pub frame: Option<ScreenRect>,
    pub focused: bool,
}

/// An accessibility tree, live or recorded.
pub trait AxSource {
    type Node;
    /// At most `max` children of `node`, in order.
    fn children(&self, node: &Self::Node, max: usize) -> Vec<Self::Node>;
    fn attrs(&self, node: &Self::Node) -> AxAttrs;
    /// The element, kept to find it again (Show me); `None` for a recording.
    fn handle(&self, node: &Self::Node) -> Option<ElementHandle>;
}

/// The accessibility role in words: `AXStaticText` → "static text".
pub(crate) fn role_name(role: &str) -> String {
    match role {
        "AXStaticText" => "text".to_string(),
        "AXTextField" | "AXTextArea" | "AXComboBox" => "edit".to_string(),
        "AXLink" => "link".to_string(),
        "" => "element".to_string(),
        other => {
            let bare = other.strip_prefix("AX").unwrap_or(other);
            let mut out = String::new();
            for (i, c) in bare.chars().enumerate() {
                if c.is_uppercase() && i > 0 {
                    out.push(' ');
                }
                out.extend(c.to_lowercase());
            }
            out
        }
    }
}

impl AxAttrs {
    fn is_secure(&self) -> bool {
        self.subrole == "AXSecureTextField" || self.role == "AXSecureTextField"
    }

    fn into_raw(self, window: &ScreenRect, handle: Option<ElementHandle>) -> RawElement {
        let is_password = self.is_secure();
        let bounds = self.frame.unwrap_or(ScreenRect::new(0.0, 0.0, 0.0, 0.0));
        let name = if self.title.trim().is_empty() {
            self.description
        } else {
            self.title
        };
        RawElement {
            role: role_name(&self.role),
            name,
            // A secure field's value is never kept, whatever the app reports.
            value: if is_password {
                String::new()
            } else {
                self.value
            },
            is_offscreen: !bounds.intersects(window),
            bounds,
            is_password,
            is_focused: self.focused,
            handle: if is_password { None } else { handle },
        }
    }
}

/// The tree under `root` (not `root` itself), depth first in order, within
/// `limits`. A secure field's children are not walked.
pub(crate) fn walk_ax<S: AxSource>(
    source: &S,
    root: &S::Node,
    window: ScreenRect,
    limits: WalkLimits,
) -> Vec<RawElement> {
    let started = Instant::now();
    let mut elements = Vec::new();
    let mut stack: Vec<(S::Node, usize)> = source
        .children(root, limits.max_nodes)
        .into_iter()
        .rev()
        .map(|child| (child, 1))
        .collect();
    while let Some((node, depth)) = stack.pop() {
        if elements.len() >= limits.max_nodes || started.elapsed() >= limits.budget {
            break;
        }
        let attrs = source.attrs(&node);
        let secure = attrs.is_secure();
        let handle = if secure { None } else { source.handle(&node) };
        elements.push(attrs.into_raw(&window, handle));
        if depth < limits.max_depth && !secure {
            let room = limits
                .max_nodes
                .saturating_sub(elements.len() + stack.len());
            if room > 0 {
                for child in source.children(&node, room).into_iter().rev() {
                    stack.push((child, depth + 1));
                }
            }
        }
    }
    elements
}

/// The live tree of an app, through the accessibility API.
struct LiveAx {
    /// Attribute names for one round trip per element.
    names: CFRetained<CFArray<CFString>>,
}

const ATTRIBUTES: [&str; 8] = [
    "AXRole",
    "AXSubrole",
    "AXTitle",
    "AXValue",
    "AXDescription",
    "AXPosition",
    "AXSize",
    "AXFocused",
];

impl LiveAx {
    fn new() -> Self {
        let names: Vec<CFRetained<CFString>> =
            ATTRIBUTES.iter().map(|n| CFString::from_str(n)).collect();
        Self {
            names: CFArray::from_retained_objects(&names),
        }
    }
}

impl AxSource for LiveAx {
    type Node = CFRetained<AXUIElement>;

    fn children(&self, node: &Self::Node, max: usize) -> Vec<Self::Node> {
        let attribute = CFString::from_str("AXChildren");
        let mut list: *const CFArray = std::ptr::null();
        // SAFETY: `list` is a valid out pointer; the array is +1, owned below.
        let error = unsafe {
            node.copy_attribute_values(
                &attribute,
                0,
                max.min(CFIndex::MAX as usize) as CFIndex,
                NonNull::from(&mut list),
            )
        };
        let Some(list) = (error == AXError::Success)
            .then_some(list)
            .and_then(|l| NonNull::new(l.cast_mut()))
        else {
            return Vec::new();
        };
        // SAFETY: a copied array is owned by the caller.
        let list: CFRetained<CFArray> = unsafe { CFRetained::from_raw(list) };
        // SAFETY: the array holds CoreFoundation objects.
        let list: &CFArray<CFType> = unsafe { list.cast_unchecked::<CFType>() };
        list.iter()
            .filter_map(|child| child.downcast::<AXUIElement>().ok())
            .collect()
    }

    fn attrs(&self, node: &Self::Node) -> AxAttrs {
        let mut values: *const CFArray = std::ptr::null();
        // SAFETY: `names` is an array of attribute names; `values` is a valid
        // out pointer and the array is +1, owned below.
        let error = unsafe {
            node.copy_multiple_attribute_values(
                self.names.as_opaque(),
                AXCopyMultipleAttributeOptions(0),
                NonNull::from(&mut values),
            )
        };
        let Some(values) = (error == AXError::Success)
            .then_some(values)
            .and_then(|v| NonNull::new(v.cast_mut()))
        else {
            return AxAttrs::default();
        };
        // SAFETY: as in `children`.
        let values: CFRetained<CFArray> = unsafe { CFRetained::from_raw(values) };
        let values: &CFArray<CFType> = unsafe { values.cast_unchecked::<CFType>() };
        let at = |i: usize| values.get(i);
        let text = |i: usize| at(i).and_then(|v| string_of(&v)).unwrap_or_default();
        let frame = match (
            at(5).and_then(|v| point_of(&v)),
            at(6).and_then(|v| size_of_value(&v)),
        ) {
            (Some(p), Some(s)) => Some(ScreenRect::new(p.x, p.y, s.width, s.height)),
            _ => None,
        };
        AxAttrs {
            role: text(0),
            subrole: text(1),
            title: text(2),
            value: text(3),
            description: text(4),
            frame,
            focused: at(7)
                .and_then(|v| v.downcast_ref::<CFBoolean>().map(CFBoolean::as_bool))
                .unwrap_or(false),
        }
    }

    fn handle(&self, node: &Self::Node) -> Option<ElementHandle> {
        Some(ElementHandle(node.clone()))
    }
}

// ── Permissions ──────────────────────────────────────────────────

fn accessibility_trusted() -> bool {
    // SAFETY: no arguments.
    unsafe { AXIsProcessTrusted() }
}

/// Asks the OS for `permission`: its own prompt (Accessibility), or its
/// Screen Recording request. Only from the user's Allow.
#[cfg_attr(not(test), allow(dead_code))] // the panel's Allow calls it
pub fn request_permission(permission: Permission) {
    match permission {
        Permission::Accessibility => {
            // SAFETY: the static is a constant CFString; the dictionary is
            // a valid options dictionary.
            unsafe {
                let key: &CFString = kAXTrustedCheckOptionPrompt;
                let options = CFDictionary::from_slices(&[key], &[CFBoolean::new(true)]);
                let _ = AXIsProcessTrustedWithOptions(Some(options.as_opaque()));
            }
        }
        Permission::ScreenRecording => {
            // SAFETY: no arguments.
            let _ = unsafe { CGRequestScreenCaptureAccess() };
        }
    }
}

// ── The front window ─────────────────────────────────────────────

/// One timeout for every accessibility call this process makes (set on the
/// system-wide element, it covers every element of every app), so an app that
/// stops answering cannot hold a walk past its budget by more than this.
fn bound_accessibility_calls() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        // SAFETY: creating the system-wide element and setting its timeout.
        unsafe {
            let system = AXUIElement::new_system_wide();
            let _ = system.set_messaging_timeout(AX_TIMEOUT_SECONDS);
        }
    });
}

/// A value of `el` that may be missing: `Ok(None)` when the element has no
/// such value; an error when the app did not answer or refused.
fn attr_or_missing(el: &AXUIElement, name: &str) -> Result<Option<CFRetained<CFType>>, AXError> {
    let attribute = CFString::from_str(name);
    let mut value: *const CFType = std::ptr::null();
    // SAFETY: `value` is a valid out pointer; a copied value is +1, owned below.
    let error = unsafe { el.copy_attribute_value(&attribute, NonNull::from(&mut value)) };
    if error == AXError::NoValue || error == AXError::AttributeUnsupported {
        return Ok(None);
    }
    if error != AXError::Success {
        return Err(error);
    }
    // SAFETY: a copied value is owned by the caller.
    Ok(NonNull::new(value.cast_mut()).map(|value| unsafe { CFRetained::from_raw(value) }))
}

/// Where an accessibility element is, in points.
fn frame_of(el: &AXUIElement) -> Option<ScreenRect> {
    let point = copy_attr(el, "AXPosition").and_then(|v| point_of(&v))?;
    let size = copy_attr(el, "AXSize").and_then(|v| size_of_value(&v))?;
    Some(ScreenRect::new(point.x, point.y, size.width, size.height))
}

/// Whether two frames are the same window's (the window server and the
/// accessibility API round differently).
fn same_frame(a: &ScreenRect, b: &ScreenRect) -> bool {
    const TOLERANCE: f64 = 2.0;
    (a.x - b.x).abs() <= TOLERANCE
        && (a.y - b.y).abs() <= TOLERANCE
        && (a.width - b.width).abs() <= TOLERANCE
        && (a.height - b.height).abs() <= TOLERANCE
}

/// The app's accessibility element, with every call bounded.
fn app_element(pid: i32) -> CFRetained<AXUIElement> {
    bound_accessibility_calls();
    // SAFETY: creating an element for a pid is always valid; the timeout is a
    // plain setter on our own reference.
    unsafe {
        let app = AXUIElement::new_application(pid);
        let _ = app.set_messaging_timeout(AX_TIMEOUT_SECONDS);
        app
    }
}

/// The accessibility window that is `w`: the app's window whose frame is the
/// one the window server gave for the window in front at the press. The tree,
/// the title and a capture all come from this same window.
fn ax_window(app: &AXUIElement, w: &FrontWindow) -> Result<CFRetained<AXUIElement>, PlatformError> {
    let windows = attr_or_missing(app, "AXWindows")
        .map_err(|e| PlatformError::Failed(format!("the app's windows (AX error {})", e.0)))?
        .and_then(|list| list.downcast::<CFArray>().ok())
        .ok_or_else(|| PlatformError::Failed("the app lists no windows".to_string()))?;
    // SAFETY: the array holds CoreFoundation objects.
    let windows: &CFArray<CFType> = unsafe { windows.cast_unchecked::<CFType>() };
    windows
        .iter()
        .filter_map(|window| window.downcast::<AXUIElement>().ok())
        .find(|window| frame_of(window).is_some_and(|frame| same_frame(&frame, &w.bounds)))
        .ok_or_else(|| PlatformError::Failed("the window in front changed".to_string()))
}

/// The window's title, through the accessibility API. Fails closed: without
/// the permission, or when the app does not answer, there is no title, and
/// the read stops (the private-window check needs it). Only a window that has
/// no title at all reads as an empty one.
pub fn window_title(w: &FrontWindow) -> Result<String, PlatformError> {
    if !accessibility_trusted() {
        return Err(PlatformError::PermissionNeeded(Permission::Accessibility));
    }
    let app = app_element(w.native.pid);
    let window = ax_window(&app, w)?;
    match attr_or_missing(&window, "AXTitle") {
        Ok(None) => Ok(String::new()),
        Ok(Some(title)) => string_of(&title)
            .ok_or_else(|| PlatformError::Failed("the window's title is not text".to_string())),
        Err(e) => Err(PlatformError::Failed(format!(
            "the window's title (AX error {})",
            e.0
        ))),
    }
}

/// The frontmost app's pid and its front window, from the window server:
/// cheap, for the shortcut's handler.
pub fn front_native() -> Result<NativeWindow, PlatformError> {
    let pid = NSWorkspace::sharedWorkspace()
        .frontmostApplication()
        .ok_or_else(|| PlatformError::Failed("no app is in front".to_string()))?
        .processIdentifier();
    if pid <= 0 {
        return Err(PlatformError::Failed(
            "the front app has no process".to_string(),
        ));
    }
    let window = front_window_of(pid).ok_or_else(|| {
        PlatformError::Failed("the front app has no window on screen".to_string())
    })?;
    Ok(NativeWindow {
        window_id: window.id,
        pid,
    })
}

pub fn describe(native: &NativeWindow) -> Result<FrontWindow, PlatformError> {
    let app = NSRunningApplication::runningApplicationWithProcessIdentifier(native.pid)
        .ok_or_else(|| PlatformError::Failed("the app has quit".to_string()))?;
    let process = app
        .executableURL()
        .and_then(|url| url.lastPathComponent())
        .map(|name| name.to_string())
        .unwrap_or_default();
    let name = app
        .localizedName()
        .map(|name| name.to_string())
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| process.clone());
    let aliases = app
        .bundleIdentifier()
        .map(|id| vec![id.to_string()])
        .unwrap_or_default();
    let bounds = window_bounds_now(native)
        .ok_or_else(|| PlatformError::Failed("the window closed".to_string()))?;
    Ok(FrontWindow {
        app: name,
        process,
        aliases,
        // Asked for separately (`window_title`), once the app is known not to
        // be blocked: the title comes from the app itself.
        title: String::new(),
        bounds,
        pid: native.pid as u32,
        is_shodh: native.pid as u32 == std::process::id(),
        native: *native,
    })
}

pub fn read_accessibility(
    w: &FrontWindow,
    limits: WalkLimits,
) -> Result<(Option<String>, Vec<RawElement>), PlatformError> {
    if !accessibility_trusted() {
        return Err(PlatformError::PermissionNeeded(Permission::Accessibility));
    }
    let app = app_element(w.native.pid);
    // SAFETY: a plain setter on our own reference. Chromium and Electron
    // build their tree for an assistive client only when asked.
    unsafe {
        let manual = CFString::from_str("AXManualAccessibility");
        let truthy: &CFType = CFBoolean::new(true);
        let _ = app.set_attribute_value(&manual, truthy);
    }
    let window = ax_window(&app, w)?;
    let elements = walk_ax(&LiveAx::new(), &window, w.bounds, limits);
    Ok((selection(&app, w), elements))
}

/// The text selected in the app's focused element, when that element is in
/// `w` and is not a secure field.
fn selection(app: &AXUIElement, w: &FrontWindow) -> Option<String> {
    let focused = copy_element(app, "AXFocusedUIElement")?;
    let in_window = copy_element(&focused, "AXWindow")
        .and_then(|window| frame_of(&window))
        .is_some_and(|frame| same_frame(&frame, &w.bounds));
    if !in_window {
        return None;
    }
    let secure = |name: &str| {
        copy_attr(&focused, name)
            .and_then(|v| string_of(&v))
            .is_some_and(|v| v == "AXSecureTextField")
    };
    if secure("AXRole") || secure("AXSubrole") {
        return None;
    }
    copy_attr(&focused, "AXSelectedText")
        .and_then(|v| string_of(&v))
        .filter(|s| !s.trim().is_empty())
}

// ── Now, for Show me ─────────────────────────────────────────────

#[cfg_attr(not(test), allow(dead_code))] // Show me's re-check calls it
pub fn element_bounds_now(h: &ElementHandle) -> Option<ScreenRect> {
    bound_accessibility_calls();
    frame_of(&h.0).filter(|bounds| !bounds.is_empty())
}

/// Where the window is now (`describe` and Show me's re-check).
pub fn window_bounds_now(w: &NativeWindow) -> Option<ScreenRect> {
    listed_windows(ONE_WINDOW, w.window_id)
        .into_iter()
        .find(|listed| listed.id == w.window_id)
        .map(|listed| listed.bounds)
        .filter(|bounds| !bounds.is_empty())
}

#[cfg_attr(not(test), allow(dead_code))] // Show me's re-check calls it
pub fn is_front(w: &NativeWindow) -> bool {
    let front = NSWorkspace::sharedWorkspace()
        .frontmostApplication()
        .map(|app| app.processIdentifier());
    front == Some(w.pid) && front_window_of(w.pid).is_some_and(|listed| listed.id == w.window_id)
}

// ── Pixels ───────────────────────────────────────────────────────

/// Whether ScreenCaptureKit can take screenshots here (macOS 14+).
fn screenshots_available() -> bool {
    objc2::available!(macos = 14.0)
}

/// Whether a capture may run: macOS 14, and Screen Recording granted.
fn capture_allowed() -> Result<(), PlatformError> {
    if !screenshots_available() {
        return Err(PlatformError::NotSupported(OCR_NEEDS_MACOS_14));
    }
    // SAFETY: no arguments.
    if !unsafe { CGPreflightScreenCaptureAccess() } {
        return Err(PlatformError::PermissionNeeded(Permission::ScreenRecording));
    }
    Ok(())
}

fn error_text(error: *mut NSError) -> String {
    if error.is_null() {
        return "ScreenCaptureKit gave no reason".to_string();
    }
    // SAFETY: a non-null error from a completion handler is a valid NSError.
    unsafe { &*error }.localizedDescription().to_string()
}

/// The image's pixels as RGBA (opaque), drawn into a bitmap of our own.
///
/// # Safety
/// `image` must be a valid CGImage.
unsafe fn rgba_of(image: *const c_void) -> Result<image::RgbaImage, PlatformError> {
    let width = CGImageGetWidth(image);
    let height = CGImageGetHeight(image);
    if width == 0 || height == 0 {
        return Err(PlatformError::Failed("an empty screenshot".to_string()));
    }
    let mut pixels = vec![0u8; width * height * 4];
    let space = CGColorSpaceCreateDeviceRGB();
    if space.is_null() {
        return Err(PlatformError::Failed("no RGB colour space".to_string()));
    }
    let context = CGBitmapContextCreate(
        pixels.as_mut_ptr().cast(),
        width,
        height,
        8,
        width * 4,
        space,
        RGBX,
    );
    CGColorSpaceRelease(space);
    if context.is_null() {
        return Err(PlatformError::Failed(
            "no bitmap for the screenshot".to_string(),
        ));
    }
    let rect = CGRect {
        origin: CGPoint { x: 0.0, y: 0.0 },
        size: CGSize {
            width: width as f64,
            height: height as f64,
        },
    };
    CGContextDrawImage(context, rect, image);
    CGContextRelease(context);
    for px in pixels.chunks_exact_mut(4) {
        px[3] = 255;
    }
    image::RgbaImage::from_raw(width as u32, height as u32, pixels)
        .ok_or_else(|| PlatformError::Failed("the screenshot's pixels".to_string()))
}

type Delivery = mpsc::Sender<Result<image::RgbaImage, PlatformError>>;

/// Takes the screenshot `filter` and `config` describe and sends its pixels.
///
/// # Safety
/// macOS 14+.
unsafe fn screenshot(filter: &SCContentFilter, config: &SCStreamConfiguration, deliver: Delivery) {
    let on_image = RcBlock::new(move |image: *mut CGImage, error: *mut NSError| {
        let result = if image.is_null() {
            Err(PlatformError::Failed(error_text(error)))
        } else {
            // SAFETY: a non-null image from the handler is a valid CGImage.
            unsafe { rgba_of(image.cast_const().cast()) }
        };
        let _ = deliver.send(result);
    });
    SCScreenshotManager::captureImageWithFilter_configuration_completionHandler(
        filter,
        config,
        Some(&on_image),
    );
}

/// The shareable content (on-screen windows and displays), then `then` with
/// it, on ScreenCaptureKit's queue; waits for the pixels `then` delivers.
fn with_shareable_content(
    then: impl Fn(&SCShareableContent, Delivery) + 'static,
) -> Result<image::RgbaImage, PlatformError> {
    capture_allowed()?;
    let (tx, rx) = mpsc::channel();
    let on_content = RcBlock::new(
        move |content: *mut SCShareableContent, error: *mut NSError| {
            let deliver = tx.clone();
            if content.is_null() {
                let _ = deliver.send(Err(PlatformError::Failed(error_text(error))));
                return;
            }
            // SAFETY: a non-null content object from the handler is valid.
            then(unsafe { &*content }, deliver);
        },
    );
    // SAFETY: macOS 14+ (checked above); the handler is retained by the call.
    unsafe {
        SCShareableContent::getShareableContentExcludingDesktopWindows_onScreenWindowsOnly_completionHandler(
            true,
            true,
            &on_content,
        );
    }
    rx.recv_timeout(CAPTURE_WAIT)
        .map_err(|_| PlatformError::Failed("the screenshot did not arrive in time".to_string()))?
}

fn window_named(
    content: &SCShareableContent,
    window_id: u32,
) -> Option<objc2::rc::Retained<SCWindow>> {
    // SAFETY: plain getters of the content's windows.
    unsafe {
        let windows = content.windows();
        (0..windows.count())
            .map(|i| windows.objectAtIndex(i))
            .find(|window| window.windowID() == window_id)
    }
}

/// Pixels per point of the content `filter` shows.
///
/// # Safety
/// macOS 14+.
unsafe fn pixel_scale(filter: &SCContentFilter) -> f64 {
    let scale = f64::from(SCShareableContent::infoForFilter(filter).pointPixelScale());
    if scale > 0.0 {
        scale
    } else {
        1.0
    }
}

pub fn capture_window(w: &FrontWindow) -> Result<image::RgbaImage, PlatformError> {
    let window_id = w.native.window_id;
    with_shareable_content(move |content, deliver| {
        let Some(window) = window_named(content, window_id) else {
            let _ = deliver.send(Err(PlatformError::Failed(
                "the window is no longer on screen".to_string(),
            )));
            return;
        };
        // SAFETY: macOS 14+ (checked before the content was asked for).
        unsafe {
            let filter = SCContentFilter::initWithDesktopIndependentWindow(
                SCContentFilter::alloc(),
                &window,
            );
            let scale = pixel_scale(&filter);
            let frame = window.frame();
            let config = SCStreamConfiguration::new();
            config.setWidth((frame.size.width * scale).round().max(1.0) as usize);
            config.setHeight((frame.size.height * scale).round().max(1.0) as usize);
            config.setShowsCursor(false);
            config.setIgnoreShadowsSingleWindow(true);
            screenshot(&filter, &config, deliver);
        }
    })
}

fn display_containing(
    content: &SCShareableContent,
    rect: ScreenRect,
) -> Option<objc2::rc::Retained<SCDisplay>> {
    // SAFETY: plain getters of the content's displays.
    unsafe {
        let displays = content.displays();
        (0..displays.count())
            .map(|i| displays.objectAtIndex(i))
            .find(|display| {
                let f = display.frame();
                ScreenRect::new(f.origin.x, f.origin.y, f.size.width, f.size.height)
                    .intersects(&rect)
            })
    }
}

#[cfg_attr(not(test), allow(dead_code))] // Show me's OCR re-check calls it
pub fn capture_region(rect: ScreenRect) -> Result<image::RgbaImage, PlatformError> {
    if rect.is_empty() {
        return Err(PlatformError::Failed("an empty region".to_string()));
    }
    with_shareable_content(move |content, deliver| {
        let Some(display) = display_containing(content, rect) else {
            let _ = deliver.send(Err(PlatformError::Failed(
                "the region is on no display".to_string(),
            )));
            return;
        };
        // SAFETY: macOS 14+ (checked before the content was asked for).
        unsafe {
            let none: objc2::rc::Retained<NSArray<SCWindow>> = NSArray::new();
            let filter = SCContentFilter::initWithDisplay_excludingWindows(
                SCContentFilter::alloc(),
                &display,
                &none,
            );
            let scale = pixel_scale(&filter);
            let origin = display.frame().origin;
            let config = SCStreamConfiguration::new();
            config.setSourceRect(CGRect {
                origin: CGPoint {
                    x: rect.x - origin.x,
                    y: rect.y - origin.y,
                },
                size: CGSize {
                    width: rect.width,
                    height: rect.height,
                },
            });
            config.setWidth((rect.width * scale).round().max(1.0) as usize);
            config.setHeight((rect.height * scale).round().max(1.0) as usize);
            config.setShowsCursor(false);
            screenshot(&filter, &config, deliver);
        }
    })
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use serde::Deserialize;

    /// One element of a recorded tree (`tests/fixtures/ax/*.json`).
    #[derive(Debug, Clone, Default, Deserialize)]
    #[serde(default)]
    struct Recorded {
        role: String,
        subrole: String,
        title: String,
        value: String,
        description: String,
        position: Option<[f64; 2]>,
        size: Option<[f64; 2]>,
        focused: bool,
        children: Vec<Recorded>,
    }

    /// A recorded tree, flattened: nodes are indexes.
    struct RecordedTree {
        attrs: Vec<AxAttrs>,
        children: Vec<Vec<usize>>,
    }

    impl RecordedTree {
        fn new(root: &Recorded) -> Self {
            let mut tree = Self {
                attrs: Vec::new(),
                children: Vec::new(),
            };
            tree.add(root);
            tree
        }

        fn add(&mut self, node: &Recorded) -> usize {
            let at = self.attrs.len();
            self.attrs.push(AxAttrs {
                role: node.role.clone(),
                subrole: node.subrole.clone(),
                title: node.title.clone(),
                value: node.value.clone(),
                description: node.description.clone(),
                frame: match (node.position, node.size) {
                    (Some([x, y]), Some([w, h])) => Some(ScreenRect::new(x, y, w, h)),
                    _ => None,
                },
                focused: node.focused,
            });
            self.children.push(Vec::new());
            let kids: Vec<usize> = node.children.iter().map(|c| self.add(c)).collect();
            self.children[at] = kids;
            at
        }
    }

    impl AxSource for RecordedTree {
        type Node = usize;

        fn children(&self, node: &usize, max: usize) -> Vec<usize> {
            self.children[*node].iter().copied().take(max).collect()
        }

        fn attrs(&self, node: &usize) -> AxAttrs {
            self.attrs[*node].clone()
        }

        fn handle(&self, _node: &usize) -> Option<ElementHandle> {
            None
        }
    }

    fn mail_window() -> Recorded {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/ax/mail_window.json"
        );
        serde_json::from_str(&std::fs::read_to_string(path).expect("the fixture"))
            .expect("the fixture parses")
    }

    #[test]
    fn recorded_tree_yields_texts_and_drops_secure_fields() {
        let root = mail_window();
        let tree = RecordedTree::new(&root);
        let window = ScreenRect::new(100.0, 100.0, 900.0, 700.0);
        let elements = walk_ax(&tree, &0, window, WalkLimits::DEFAULT);
        let texts: Vec<String> = elements.iter().map(RawElement::text).collect();
        assert!(
            texts.iter().any(|t| t.contains("Reviewer 2 comments")),
            "{texts:?}"
        );
        let secure = elements
            .iter()
            .find(|e| e.is_password)
            .expect("the secure field is marked");
        assert!(secure.value.is_empty());
        assert!(!format!("{elements:?}").contains("hunter2"));
        let (_, out) = crate::screen_context::filter::fit_budget(None, elements, 20_000);
        assert!(!serde_json::to_string(&out).unwrap().contains("hunter2"));
        assert!(out.iter().any(|e| e.text.contains("Reviewer 2 comments")));
        // Roles read as words.
        assert!(out.iter().any(|e| e.role == "button"));
    }

    #[test]
    fn recorded_huge_tree_respects_limits() {
        let rows: Vec<Recorded> = (0..20_000)
            .map(|i| Recorded {
                role: "AXStaticText".into(),
                value: format!("row {i}"),
                position: Some([10.0, 10.0 + i as f64]),
                size: Some([100.0, 1.0]),
                ..Default::default()
            })
            .collect();
        let root = Recorded {
            role: "AXWindow".into(),
            children: vec![Recorded {
                role: "AXTable".into(),
                children: rows,
                ..Default::default()
            }],
            ..Default::default()
        };
        let tree = RecordedTree::new(&root);
        let limits = WalkLimits {
            max_nodes: 500,
            ..WalkLimits::DEFAULT
        };
        let started = Instant::now();
        let elements = walk_ax(
            &tree,
            &0,
            ScreenRect::new(0.0, 0.0, 2_000.0, 30_000.0),
            limits,
        );
        assert!(elements.len() <= 500, "{}", elements.len());
        assert!(!elements.is_empty());
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    /// The real permission check, either way: without the grant every read
    /// and title stops with "Accessibility needed", never an empty read; with
    /// it, a window that is not there is an error of its own.
    #[test]
    fn untrusted_process_reports_accessibility_needed() {
        let w = FrontWindow::for_test("Mail", ScreenRect::new(0.0, 0.0, 800.0, 600.0), false);
        let read = read_accessibility(&w, WalkLimits::DEFAULT);
        let title = window_title(&w);
        let needed = PlatformError::PermissionNeeded(Permission::Accessibility);
        if accessibility_trusted() {
            assert!(!matches!(read, Err(ref e) if *e == needed), "{read:?}");
            assert!(read.is_err(), "pid 4242 has no window to read");
            assert!(!matches!(title, Err(ref e) if *e == needed), "{title:?}");
        } else {
            assert_eq!(read.unwrap_err(), needed);
            assert_eq!(title.unwrap_err(), needed);
        }
    }

    /// A tree that answers slowly: the walk stops at its time budget, long
    /// before its node limit.
    #[test]
    fn a_slow_tree_stops_at_the_time_budget() {
        struct Slow(RecordedTree);

        impl AxSource for Slow {
            type Node = usize;

            fn children(&self, node: &usize, max: usize) -> Vec<usize> {
                self.0.children(node, max)
            }

            fn attrs(&self, node: &usize) -> AxAttrs {
                std::thread::sleep(Duration::from_millis(5));
                self.0.attrs(node)
            }

            fn handle(&self, _node: &usize) -> Option<ElementHandle> {
                None
            }
        }

        let rows: Vec<Recorded> = (0..2_000)
            .map(|i| Recorded {
                role: "AXStaticText".into(),
                value: format!("row {i}"),
                position: Some([10.0, 10.0 + i as f64]),
                size: Some([100.0, 1.0]),
                ..Default::default()
            })
            .collect();
        let root = Recorded {
            role: "AXWindow".into(),
            children: rows,
            ..Default::default()
        };
        let slow = Slow(RecordedTree::new(&root));
        let limits = WalkLimits {
            max_nodes: 2_000,
            max_depth: 40,
            budget: Duration::from_millis(100),
        };
        let started = Instant::now();
        let elements = walk_ax(
            &slow,
            &0,
            ScreenRect::new(0.0, 0.0, 2_000.0, 3_000.0),
            limits,
        );
        let took = started.elapsed();
        // At 5 ms an element, 100 ms is about 20 elements: the clock stopped
        // the walk, not the node limit.
        assert!(elements.len() < 100, "{}", elements.len());
        assert!(took >= limits.budget, "{took:?}");
        assert!(
            took < limits.budget + Duration::from_millis(250),
            "{took:?}"
        );
    }

    #[test]
    fn roles_read_as_words() {
        assert_eq!(role_name("AXButton"), "button");
        assert_eq!(role_name("AXStaticText"), "text");
        assert_eq!(role_name("AXTextField"), "edit");
        assert_eq!(role_name("AXMenuItem"), "menu item");
        assert_eq!(role_name(""), "element");
    }
}
