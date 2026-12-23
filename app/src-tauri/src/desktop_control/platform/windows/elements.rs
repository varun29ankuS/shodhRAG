//! A window's elements through UI Automation: read with a live handle each, found
//! again by that handle, and acted on.
//!
//! Every action goes through what the control offers (Invoke, Toggle, Select,
//! Expand, Value, Scroll). Only a control that offers nothing for it gets real
//! input, and only after the element under that point is proven to be the one.
//! A pattern call that fails is never followed by a click: what it did is not
//! known, and the caller reads the window again.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ::windows::core::{AgileReference, Interface, BSTR, VARIANT};
use ::windows::Win32::Foundation::{HWND, POINT};
use ::windows::Win32::System::Ole::{
    SafeArrayDestroy, SafeArrayGetElement, SafeArrayGetLBound, SafeArrayGetUBound,
};
use ::windows::Win32::UI::Accessibility::{
    IUIAutomation, IUIAutomationCacheRequest, IUIAutomationElement,
    IUIAutomationExpandCollapsePattern, IUIAutomationInvokePattern, IUIAutomationScrollPattern,
    IUIAutomationSelectionItemPattern, IUIAutomationTextPattern, IUIAutomationTogglePattern,
    IUIAutomationTreeWalker, IUIAutomationValuePattern, PropertyConditionFlags_IgnoreCase,
    ScrollAmount_LargeDecrement, ScrollAmount_LargeIncrement, ScrollAmount_NoAmount,
    TreeScope_Descendants, UIA_AutomationIdPropertyId, UIA_BoundingRectanglePropertyId,
    UIA_ControlTypePropertyId, UIA_ExpandCollapseExpandCollapseStatePropertyId,
    UIA_ExpandCollapsePatternId, UIA_HasKeyboardFocusPropertyId, UIA_InvokePatternId,
    UIA_IsEnabledPropertyId, UIA_IsExpandCollapsePatternAvailablePropertyId,
    UIA_IsInvokePatternAvailablePropertyId, UIA_IsOffscreenPropertyId, UIA_IsPasswordPropertyId,
    UIA_IsScrollPatternAvailablePropertyId, UIA_IsSelectionItemPatternAvailablePropertyId,
    UIA_IsTogglePatternAvailablePropertyId, UIA_IsValuePatternAvailablePropertyId,
    UIA_NamePropertyId, UIA_ScrollPatternId, UIA_SelectionItemIsSelectedPropertyId,
    UIA_SelectionItemPatternId, UIA_TextPatternId, UIA_TogglePatternId,
    UIA_ToggleToggleStatePropertyId, UIA_ValuePatternId, UIA_ValueValuePropertyId, UIA_PROPERTY_ID,
};
use ::windows::Win32::UI::WindowsAndMessaging::WindowFromPoint;

use super::{belongs, failure, handle, has_front, input, popups, top_of};
use crate::desktop_control::classify::secret_field;
use crate::desktop_control::{Action, ControlError, Direction, Element, Guard, Live, Patterns};
use crate::screen_context::platform::windows::{
    bool_of, on_uia_thread, rect, role_name, UIA_WAIT_MARGIN,
};
use crate::screen_context::ScreenRect;

/// A live element, usable from any thread while the UI Automation thread lives.
#[derive(Debug, Clone)]
pub struct NativeElement(AgileReference<IUIAutomationElement>);

/// How far one read goes.
const MAX_NODES: usize = 3_000;
const MAX_DEPTH: usize = 40;
const READ_TIME: Duration = Duration::from_millis(1_500);
/// Text areas without a value whose text is read apart, and how much of each.
const TEXT_AREAS: usize = 4;
const TEXT_CHARS: i32 = 2_000;
/// How long an action's own calls may take.
const ACT_TIME: Duration = Duration::from_secs(40);
/// Characters typed between two checks.
const CHUNK: usize = 16;

const ELEMENT_NOT_ENABLED: u32 = 0x8004_0200;
const ELEMENT_NOT_AVAILABLE: u32 = 0x8004_0201;

/// What every element carries in one round trip.
const CACHED: [UIA_PROPERTY_ID; 18] = [
    UIA_NamePropertyId,
    UIA_ValueValuePropertyId,
    UIA_BoundingRectanglePropertyId,
    UIA_IsOffscreenPropertyId,
    UIA_IsPasswordPropertyId,
    UIA_IsEnabledPropertyId,
    UIA_HasKeyboardFocusPropertyId,
    UIA_ControlTypePropertyId,
    UIA_AutomationIdPropertyId,
    UIA_IsInvokePatternAvailablePropertyId,
    UIA_IsTogglePatternAvailablePropertyId,
    UIA_IsValuePatternAvailablePropertyId,
    UIA_IsSelectionItemPatternAvailablePropertyId,
    UIA_IsExpandCollapsePatternAvailablePropertyId,
    UIA_IsScrollPatternAvailablePropertyId,
    UIA_ToggleToggleStatePropertyId,
    UIA_SelectionItemIsSelectedPropertyId,
    UIA_ExpandCollapseExpandCollapseStatePropertyId,
];

type Done<T> = Result<T, ControlError>;

fn failed(what: &'static str) -> impl FnOnce(::windows::core::Error) -> ControlError {
    move |e| ControlError::Failed(format!("{what}: {e}."))
}

/// Runs `f` on the UI Automation thread.
fn uia<T: Send + 'static>(
    wait: Duration,
    f: impl FnOnce(&IUIAutomation) -> Done<T> + Send + 'static,
) -> Done<T> {
    on_uia_thread(wait, move |automation| Ok(f(automation))).map_err(failure)?
}

/// # Safety
/// As every function below marked unsafe: call on the UI Automation thread.
unsafe fn cache_request(automation: &IUIAutomation) -> Done<IUIAutomationCacheRequest> {
    let cache = automation
        .CreateCacheRequest()
        .map_err(failed("The app could not be read"))?;
    for property in CACHED {
        cache
            .AddProperty(property)
            .map_err(failed("The app could not be read"))?;
    }
    Ok(cache)
}

/// The element's runtime id as text; empty when it has none.
unsafe fn identity(el: &IUIAutomationElement) -> String {
    let Ok(array) = el.GetRuntimeId() else {
        return String::new();
    };
    if array.is_null() {
        return String::new();
    }
    let mut parts = Vec::new();
    if let (Ok(low), Ok(high)) = (SafeArrayGetLBound(array, 1), SafeArrayGetUBound(array, 1)) {
        for index in low..=high {
            let mut part = 0i32;
            let out = std::ptr::addr_of_mut!(part).cast();
            if SafeArrayGetElement(array, &index, out).is_ok() {
                parts.push(part.to_string());
            }
        }
    }
    let _ = SafeArrayDestroy(array);
    parts.join(".")
}

unsafe fn flag(el: &IUIAutomationElement, property: UIA_PROPERTY_ID) -> bool {
    el.GetCachedPropertyValue(property)
        .ok()
        .and_then(|v| bool::try_from(&v).ok())
        .unwrap_or(false)
}

unsafe fn number(el: &IUIAutomationElement, property: UIA_PROPERTY_ID) -> Option<i32> {
    el.GetCachedPropertyValue(property)
        .ok()
        .and_then(|v| i32::try_from(&v).ok())
}

unsafe fn text(el: &IUIAutomationElement, property: UIA_PROPERTY_ID) -> String {
    el.GetCachedPropertyValue(property)
        .ok()
        .and_then(|v| BSTR::try_from(&v).ok())
        .map(|v| v.to_string())
        .unwrap_or_default()
}

unsafe fn state(el: &IUIAutomationElement, can: Patterns) -> Option<&'static str> {
    if can.toggle {
        return match number(el, UIA_ToggleToggleStatePropertyId) {
            Some(0) => Some("not checked"),
            Some(1) => Some("checked"),
            _ => Some("partly checked"),
        };
    }
    if can.select && flag(el, UIA_SelectionItemIsSelectedPropertyId) {
        return Some("selected");
    }
    match number(el, UIA_ExpandCollapseExpandCollapseStatePropertyId) {
        Some(0) if can.expand => Some("closed"),
        Some(1 | 2) if can.expand => Some("open"),
        _ => None,
    }
}

/// One element from its cached properties. A password field keeps no value.
unsafe fn element(el: &IUIAutomationElement) -> Element {
    let is_password = bool_of(el.CachedIsPassword());
    let can = Patterns {
        invoke: flag(el, UIA_IsInvokePatternAvailablePropertyId),
        toggle: flag(el, UIA_IsTogglePatternAvailablePropertyId),
        value: flag(el, UIA_IsValuePatternAvailablePropertyId),
        select: flag(el, UIA_IsSelectionItemPatternAvailablePropertyId),
        expand: flag(el, UIA_IsExpandCollapsePatternAvailablePropertyId),
        scroll: flag(el, UIA_IsScrollPatternAvailablePropertyId),
    };
    Element {
        role: el
            .CachedControlType()
            .map(|t| role_name(t.0))
            .unwrap_or("element")
            .to_string(),
        name: el.CachedName().map(|n| n.to_string()).unwrap_or_default(),
        value: if is_password || !can.value {
            String::new()
        } else {
            text(el, UIA_ValueValuePropertyId)
        },
        hint: text(el, UIA_AutomationIdPropertyId),
        bounds: el
            .CachedBoundingRectangle()
            .map(rect)
            .unwrap_or(ScreenRect::new(0.0, 0.0, 0.0, 0.0)),
        is_password,
        is_offscreen: bool_of(el.CachedIsOffscreen()),
        // Not known is not enabled.
        is_enabled: bool_of(el.CachedIsEnabled()),
        is_focused: bool_of(el.CachedHasKeyboardFocus()),
        can,
        state: state(el, can),
        identity: identity(el),
        native: None,
    }
}

/// The text of an area that has no value.
unsafe fn area_text(el: &IUIAutomationElement) -> Option<String> {
    let pattern: IUIAutomationTextPattern = el.GetCurrentPatternAs(UIA_TextPatternId).ok()?;
    let text = pattern.DocumentRange().ok()?.GetText(TEXT_CHARS).ok()?;
    Some(text.to_string())
}

pub fn read(id: isize) -> Done<Vec<Element>> {
    uia(READ_TIME + UIA_WAIT_MARGIN, move |automation| {
        let main = handle(id);
        let mut out = Vec::new();
        let mut roots = popups(main);
        roots.push(main);
        let started = Instant::now();
        for root in roots {
            // SAFETY: on the UI Automation thread.
            let walked = unsafe { walk(automation, root, started, &mut out) };
            // A menu may close while it is read; the window itself must answer.
            if root == main {
                walked?;
            }
        }
        Ok(out)
    })
}

/// The tree of `root`, depth first in document order, added to `out`.
unsafe fn walk(
    automation: &IUIAutomation,
    root: HWND,
    started: Instant,
    out: &mut Vec<Element>,
) -> Done<()> {
    let top = automation
        .ElementFromHandle(root)
        .map_err(failed("The app could not be read"))?;
    let cache = cache_request(automation)?;
    let walker: IUIAutomationTreeWalker = automation
        .ControlViewWalker()
        .map_err(failed("The app could not be read"))?;
    let mut areas = 0;
    let mut stack: Vec<(IUIAutomationElement, usize)> = Vec::new();
    if let Ok(first) = walker.GetFirstChildElementBuildCache(&top, &cache) {
        stack.push((first, 1));
    }
    while let Some((el, depth)) = stack.pop() {
        if out.len() >= MAX_NODES || started.elapsed() >= READ_TIME {
            break;
        }
        if let Ok(next) = walker.GetNextSiblingElementBuildCache(&el, &cache) {
            stack.push((next, depth));
        }
        let mut read = element(&el);
        let secret = read.is_password;
        if !read.is_offscreen && !read.bounds.is_empty() {
            read.native = AgileReference::new(&el).ok().map(NativeElement);
            let area = matches!(read.role.as_str(), "edit" | "document") && !read.can.value;
            if area && areas < TEXT_AREAS && secret_field(&read).is_none() {
                areas += 1;
                read.value = area_text(&el).unwrap_or_default();
            }
        }
        out.push(read);
        if depth < MAX_DEPTH && !secret {
            if let Ok(child) = walker.GetFirstChildElementBuildCache(&el, &cache) {
                stack.push((child, depth + 1));
            }
        }
    }
    Ok(())
}

/// The live element `el` stands for.
fn resolve(el: &Element) -> Done<IUIAutomationElement> {
    el.native
        .as_ref()
        .and_then(|native| native.0.resolve().ok())
        .ok_or_else(gone)
}

fn gone() -> ControlError {
    ControlError::Stale("That element is gone.".to_string())
}

/// The top-level window an element is in now: none when it is no longer part of
/// any window.
unsafe fn window_of(automation: &IUIAutomation, el: &IUIAutomationElement) -> Option<HWND> {
    let walker = automation.RawViewWalker().ok()?;
    let mut at = el.clone();
    for _ in 0..80 {
        if let Ok(hwnd) = at.CurrentNativeWindowHandle() {
            if !hwnd.0.is_null() {
                let top = top_of(hwnd);
                return (!top.0.is_null()).then_some(top);
            }
        }
        at = walker.GetParentElement(&at).ok()?;
    }
    None
}

fn is_over(top: HWND, x: f64, y: f64) -> bool {
    let point = POINT {
        x: x.round() as i32,
        y: y.round() as i32,
    };
    // SAFETY: plain query.
    let under = unsafe { WindowFromPoint(point) };
    !under.0.is_null() && top_of(under) == top
}

/// Whether another window lies over the element: over its middle, or over more
/// than a corner of it.
fn covered(top: HWND, bounds: &ScreenRect) -> bool {
    let (x, y) = bounds.centre();
    let (dx, dy) = (bounds.width * 0.4, bounds.height * 0.4);
    let corners = [(-dx, -dy), (dx, -dy), (-dx, dy), (dx, dy)];
    let seen = corners
        .iter()
        .filter(|(dx, dy)| is_over(top, x + dx, y + dy))
        .count();
    !is_over(top, x, y) || seen < 3
}

/// `el` as it is now, with the window it is in.
unsafe fn found_again(
    automation: &IUIAutomation,
    main: HWND,
    el: &Element,
) -> Done<(IUIAutomationElement, Element, HWND)> {
    let native = resolve(el)?;
    let cache = cache_request(automation)?;
    let now = native.BuildUpdatedCache(&cache).map_err(|_| gone())?;
    let mut live = element(&now);
    if live.identity.is_empty() || live.identity != el.identity {
        return Err(gone());
    }
    let top = window_of(automation, &native).ok_or_else(gone)?;
    if !belongs(top, main) {
        return Err(gone());
    }
    live.native = el.native.clone();
    Ok((native, live, top))
}

pub fn locate(id: isize, el: &Element) -> Done<Live> {
    let el = el.clone();
    uia(UIA_WAIT_MARGIN, move |automation| {
        // SAFETY: on the UI Automation thread.
        let (_, element, top) = unsafe { found_again(automation, handle(id), &el) }?;
        let covered = !element.bounds.is_empty() && covered(top, &element.bounds);
        Ok(Live { element, covered })
    })
}

/// Gives a window the keyboard through UI Automation, when it will not come to
/// the front otherwise.
pub fn focus_window(id: isize) {
    let _ = uia(UIA_WAIT_MARGIN, move |automation| {
        // SAFETY: on the UI Automation thread.
        unsafe {
            automation
                .ElementFromHandle(handle(id))
                .and_then(|el| el.SetFocus())
        }
        .map_err(failed("The window took no focus"))
    });
}

/// One action in progress: what each step of it checks first.
struct Acting<'a> {
    automation: &'a IUIAutomation,
    main: HWND,
    el: IUIAutomationElement,
    read: Element,
    top: HWND,
    guard: Guard,
    /// Nobody waits for the action any more.
    late: Arc<AtomicBool>,
}

pub fn act(id: isize, el: &Element, action: &Action, guard: &Guard) -> Done<()> {
    let late = Arc::new(AtomicBool::new(false));
    let (el, action, guard, dropped) = (el.clone(), action.clone(), guard.clone(), late.clone());
    let done = on_uia_thread(ACT_TIME, move |automation| {
        // SAFETY: on the UI Automation thread.
        Ok(unsafe {
            let main = handle(id);
            found_again(automation, main, &el).and_then(|(el, read, top)| {
                Acting {
                    automation,
                    main,
                    el,
                    read,
                    top,
                    guard,
                    late: dropped,
                }
                .run(&action)
            })
        })
    });
    match done {
        Ok(done) => done,
        Err(e) => {
            late.store(true, Ordering::SeqCst);
            Err(ControlError::Uncertain(format!(
                "The app did not answer in time ({e}), so it is not known whether that was done."
            )))
        }
    }
}

/// What a failed pattern call says: refused for certain, or not known.
fn unconfirmed(error: &::windows::core::Error) -> ControlError {
    match error.code().0 as u32 {
        ELEMENT_NOT_ENABLED => ControlError::Failed("That element is disabled.".to_string()),
        ELEMENT_NOT_AVAILABLE => gone(),
        _ => ControlError::Uncertain(format!(
            "The app did not confirm it ({error}), so it may or may not have been done."
        )),
    }
}

impl Acting<'_> {
    fn check(&self) -> Done<()> {
        if self.late.load(Ordering::SeqCst) {
            return Err(ControlError::Failed("The app took too long.".to_string()));
        }
        self.guard.check()
    }

    unsafe fn pattern<T: Interface>(
        &self,
        id: ::windows::Win32::UI::Accessibility::UIA_PATTERN_ID,
    ) -> Done<T> {
        self.el.GetCurrentPatternAs(id).map_err(|_| {
            ControlError::Failed("That element does not take this action now.".to_string())
        })
    }

    unsafe fn run(&self, action: &Action) -> Done<()> {
        self.check()?;
        // Read a moment ago by the caller; what must never be touched is looked at here too.
        if secret_field(&self.read).is_some() {
            return Err(ControlError::Refused(
                "That field is only the user's to fill in.".to_string(),
            ));
        }
        match action {
            Action::Press => self.press(),
            Action::SetText(text) => self.set_text(text),
            Action::Choose(None) => self.choose(),
            Action::Choose(Some(option)) => self.choose_option(option),
            Action::Scroll(direction) => self.scroll(*direction),
            Action::Key(key) => {
                self.focus()?;
                self.check()?;
                input::press_key(*key)
            }
        }
    }

    unsafe fn press(&self) -> Done<()> {
        let can = self.read.can;
        let field = matches!(self.read.role.as_str(), "edit" | "document" | "spinner");
        let row = matches!(
            self.read.role.as_str(),
            "list item" | "tree item" | "data item"
        );
        if field {
            return self.focus();
        }
        // Pressing a row selects it, as one click does; opening it takes Enter.
        if can.select && (row || !can.invoke) {
            return self.choose();
        }
        if can.invoke {
            let pattern: IUIAutomationInvokePattern = self.pattern(UIA_InvokePatternId)?;
            self.check()?;
            return pattern.Invoke().map_err(|e| unconfirmed(&e));
        }
        if can.toggle {
            let pattern: IUIAutomationTogglePattern = self.pattern(UIA_TogglePatternId)?;
            self.check()?;
            return pattern.Toggle().map_err(|e| unconfirmed(&e));
        }
        if can.expand {
            let pattern: IUIAutomationExpandCollapsePattern =
                self.pattern(UIA_ExpandCollapsePatternId)?;
            self.check()?;
            let done = if self.read.state == Some("open") {
                pattern.Collapse()
            } else {
                pattern.Expand()
            };
            return done.map_err(|e| unconfirmed(&e));
        }
        self.click()
    }

    unsafe fn choose(&self) -> Done<()> {
        if !self.read.can.select {
            return Err(ControlError::Failed(
                "That element is not a choice. Press it, or name an option.".to_string(),
            ));
        }
        let pattern: IUIAutomationSelectionItemPattern =
            self.pattern(UIA_SelectionItemPatternId)?;
        self.check()?;
        pattern.Select().map_err(|e| unconfirmed(&e))
    }

    /// The option called `name` inside `within`, that can be selected.
    unsafe fn option(
        &self,
        within: &IUIAutomationElement,
        name: &str,
    ) -> Option<IUIAutomationSelectionItemPattern> {
        let named = self
            .automation
            .CreatePropertyConditionEx(
                UIA_NamePropertyId,
                &VARIANT::from(name),
                PropertyConditionFlags_IgnoreCase,
            )
            .ok()?;
        let selectable = self
            .automation
            .CreatePropertyCondition(
                UIA_IsSelectionItemPatternAvailablePropertyId,
                &VARIANT::from(true),
            )
            .ok()?;
        let both = self
            .automation
            .CreateAndCondition(&named, &selectable)
            .ok()?;
        within
            .FindFirst(TreeScope_Descendants, &both)
            .ok()?
            .GetCurrentPatternAs(UIA_SelectionItemPatternId)
            .ok()
    }

    unsafe fn choose_option(&self, name: &str) -> Done<()> {
        let mut opened = None;
        if self.read.can.expand && self.read.state != Some("open") {
            let pattern: IUIAutomationExpandCollapsePattern =
                self.pattern(UIA_ExpandCollapsePatternId)?;
            self.check()?;
            pattern.Expand().map_err(|e| unconfirmed(&e))?;
            opened = Some(pattern);
        }
        let until = Instant::now() + Duration::from_millis(1_200);
        let found = loop {
            self.check()?;
            if let Some(option) = self.option(&self.el, name) {
                break Some(option);
            }
            // A drop-down may be a window of its own, open only for this element.
            let elsewhere = opened.as_ref().and_then(|_| {
                popups(self.main).into_iter().find_map(|popup| {
                    let popup = self.automation.ElementFromHandle(popup).ok()?;
                    self.option(&popup, name)
                })
            });
            if elsewhere.is_some() || Instant::now() >= until {
                break elsewhere;
            }
            std::thread::sleep(Duration::from_millis(60));
        };
        let done = match found {
            Some(option) => self
                .check()
                .and_then(|()| option.Select().map_err(|e| unconfirmed(&e))),
            None => Err(ControlError::Failed(
                "There is no option of that name in it.".to_string(),
            )),
        };
        if let Some(pattern) = opened {
            // Selecting may have closed it already.
            let _ = pattern.Collapse();
        }
        done
    }

    unsafe fn set_text(&self, text: &str) -> Done<()> {
        if self.read.can.value {
            let pattern: IUIAutomationValuePattern = self.pattern(UIA_ValuePatternId)?;
            if bool_of(pattern.CurrentIsReadOnly()) {
                return Err(ControlError::Failed(
                    "That field cannot be changed.".to_string(),
                ));
            }
            self.check()?;
            return pattern
                .SetValue(&BSTR::from(text))
                .map_err(|e| unconfirmed(&e));
        }
        if !matches!(
            self.read.role.as_str(),
            "edit" | "document" | "combo box" | "spinner"
        ) {
            return Err(ControlError::Failed(
                "That element takes no text.".to_string(),
            ));
        }
        // Typed key by key, a new line is Enter, which may send.
        if text.contains(['\n', '\r', '\t']) {
            return Err(ControlError::Failed(
                "This field takes one line only: give the text without line breaks or tabs."
                    .to_string(),
            ));
        }
        self.focus()?;
        self.check()?;
        input::select_all()?;
        let units: Vec<char> = text.chars().collect();
        if units.is_empty() {
            return input::press_key(crate::desktop_control::Key::Delete);
        }
        for chunk in units.chunks(CHUNK) {
            self.check()?;
            // The cursor may have been taken elsewhere since the last piece.
            if !has_front(self.main) || !self.has_focus() {
                return Err(ControlError::Uncertain(
                    "The cursor left the field, so only part of the text was typed.".to_string(),
                ));
            }
            input::type_text(chunk)?;
        }
        Ok(())
    }

    /// Whether the keyboard goes to this element, or to a part of it, and that
    /// is not a password field.
    unsafe fn has_focus(&self) -> bool {
        let Ok(focused) = self.automation.GetFocusedElement() else {
            return false;
        };
        !bool_of(focused.CurrentIsPassword()) && self.is_part(focused)
    }

    /// Whether `other` is this element or inside it.
    unsafe fn is_part(&self, other: IUIAutomationElement) -> bool {
        let Ok(walker) = self.automation.RawViewWalker() else {
            return false;
        };
        let mut at = other;
        for _ in 0..40 {
            if bool_of(self.automation.CompareElements(&self.el, &at)) {
                return true;
            }
            match walker.GetParentElement(&at) {
                Ok(parent) => at = parent,
                Err(_) => return false,
            }
        }
        false
    }

    /// Puts the keyboard on the element, and proves it is there.
    unsafe fn focus(&self) -> Done<()> {
        self.check()?;
        if !self.has_focus() {
            let _ = self.el.SetFocus();
        }
        let until = Instant::now() + Duration::from_millis(500);
        loop {
            if has_front(self.main) && self.has_focus() {
                return Ok(());
            }
            if Instant::now() >= until {
                return Err(ControlError::Failed(
                    "That element does not take the keyboard.".to_string(),
                ));
            }
            std::thread::sleep(Duration::from_millis(30));
        }
    }

    /// The middle of the element, when it is what is under that point.
    unsafe fn point(&self) -> Done<POINT> {
        let (x, y) = self.read.bounds.centre();
        let point = POINT {
            x: x.round() as i32,
            y: y.round() as i32,
        };
        let hit = is_over(self.top, x, y)
            && self
                .automation
                .ElementFromPoint(point)
                .is_ok_and(|under| self.is_part(under));
        if hit {
            Ok(point)
        } else {
            Err(ControlError::Failed(
                "Something else is at that element's place, so it was not clicked.".to_string(),
            ))
        }
    }

    unsafe fn click(&self) -> Done<()> {
        let point = self.point()?;
        self.check()?;
        input::click(point)
    }

    unsafe fn scroll(&self, direction: Direction) -> Done<()> {
        let sideways = matches!(direction, Direction::Left | Direction::Right);
        let amount = match direction {
            Direction::Up | Direction::Left => ScrollAmount_LargeDecrement,
            Direction::Down | Direction::Right => ScrollAmount_LargeIncrement,
        };
        // The element itself, or the nearest thing around it that scrolls that way.
        if let Ok(walker) = self.automation.ControlViewWalker() {
            let mut at = self.el.clone();
            for _ in 0..20 {
                let pattern: ::windows::core::Result<IUIAutomationScrollPattern> =
                    at.GetCurrentPatternAs(UIA_ScrollPatternId);
                if let Ok(pattern) = pattern {
                    let scrolls = bool_of(if sideways {
                        pattern.CurrentHorizontallyScrollable()
                    } else {
                        pattern.CurrentVerticallyScrollable()
                    });
                    if scrolls {
                        self.check()?;
                        return if sideways {
                            pattern.Scroll(amount, ScrollAmount_NoAmount)
                        } else {
                            pattern.Scroll(ScrollAmount_NoAmount, amount)
                        }
                        .map_err(|e| unconfirmed(&e));
                    }
                }
                match walker.GetParentElement(&at) {
                    Ok(parent) => at = parent,
                    Err(_) => break,
                }
            }
        }
        let point = self.point()?;
        self.check()?;
        input::wheel(point, direction)
    }
}
