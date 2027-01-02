//! UI Automation with a cache request: one cross-process round trip per query.

use std::cell::RefCell;
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use serde::Serialize;
use windows::Win32::Foundation::POINT;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::System::Variant::{VARIANT, VT_BOOL, VT_BSTR, VT_I4, VT_R8};
use windows::Win32::UI::Accessibility::{
    CUIAutomation8, IUIAutomation, IUIAutomation2, IUIAutomationCacheRequest, IUIAutomationCondition,
    IUIAutomationElement, IUIAutomationInvokePattern, IUIAutomationScrollPattern, IUIAutomationTreeWalker,
    PropertyConditionFlags, ScrollAmount, ScrollAmount_LargeDecrement, ScrollAmount_LargeIncrement,
    ScrollAmount_NoAmount, ScrollAmount_SmallDecrement, ScrollAmount_SmallIncrement, TreeScope_Subtree, UIA_E_TIMEOUT,
    UIA_AutomationIdPropertyId, UIA_BoundingRectanglePropertyId, UIA_ComboBoxControlTypeId,
    UIA_ControlTypePropertyId, UIA_DocumentControlTypeId, UIA_EditControlTypeId, UIA_HasKeyboardFocusPropertyId,
    UIA_InvokePatternId, UIA_IsEnabledPropertyId, UIA_IsInvokePatternAvailablePropertyId, UIA_IsOffscreenPropertyId,
    UIA_IsPasswordPropertyId, UIA_IsScrollPatternAvailablePropertyId, UIA_IsTogglePatternAvailablePropertyId,
    UIA_IsValuePatternAvailablePropertyId, UIA_NamePropertyId, UIA_PROPERTY_ID, UIA_ProcessIdPropertyId,
    UIA_ScrollPatternId, UIA_ScrollVerticalScrollPercentPropertyId, UIA_ToggleToggleStatePropertyId,
    UIA_ValueValuePropertyId,
};
use windows::core::Interface;

use crate::text::normalize;
use crate::worker::{SCAN_POOL, UIA_POOL};
use crate::{Elem, Monitor, Rect, ScreenItem, Source, remaining, win};

const INIT_RETRY_COOLDOWN: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScrollTarget {
    pub rect: Rect,
    pub can_scroll_pattern: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FocusedSnapshot {
    pub role: String,
    pub name: String,
    pub automation_id: String,
    pub rect: Rect,
    pub value_len: Option<usize>,
    pub toggle_state: Option<i32>,
    pub scroll_v_percent: Option<i32>,
    pub is_password: bool,
}

pub(crate) struct Ctx {
    auto: IUIAutomation,
    cache: IUIAutomationCacheRequest,
    cache_value: IUIAutomationCacheRequest,
    walker: IUIAutomationTreeWalker,
    visible_named: IUIAutomationCondition,
    visible: IUIAutomationCondition,
    // Keep COM guard last so every UIA interface drops before CoUninitialize runs.
    _com: win::ComGuard,
}

enum InitState {
    Empty,
    Ready(Ctx),
    Failed(Instant),
}

thread_local! {
    static CTX: RefCell<InitState> = const { RefCell::new(InitState::Empty) };
}

fn build() -> windows::core::Result<Ctx> {
    let _com = win::ComGuard::init_mta();
    unsafe {
        // The older CUIAutomation has no IUIAutomation2, so no time limit could be set on it.
        let auto: IUIAutomation = CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)?;
        let make = |value: bool| -> windows::core::Result<IUIAutomationCacheRequest> {
            let cache = auto.CreateCacheRequest()?;
            for property in [
                UIA_NamePropertyId,
                UIA_BoundingRectanglePropertyId,
                UIA_ControlTypePropertyId,
                UIA_AutomationIdPropertyId,
                UIA_IsEnabledPropertyId,
                UIA_IsOffscreenPropertyId,
                UIA_HasKeyboardFocusPropertyId,
                UIA_IsPasswordPropertyId,
                UIA_ProcessIdPropertyId,
                UIA_IsInvokePatternAvailablePropertyId,
                UIA_IsTogglePatternAvailablePropertyId,
                UIA_IsScrollPatternAvailablePropertyId,
                UIA_IsValuePatternAvailablePropertyId,
                UIA_ToggleToggleStatePropertyId,
                UIA_ScrollVerticalScrollPercentPropertyId,
            ] {
                cache.AddProperty(property)?;
            }
            if value {
                cache.AddProperty(UIA_ValueValuePropertyId)?;
            }
            Ok(cache)
        };
        let cache = make(false)?;
        let cache_value = make(true)?;
        let walker = auto.ControlViewWalker()?;
        let visible = auto.CreatePropertyCondition(UIA_IsOffscreenPropertyId, &VARIANT::from(false))?;
        let unnamed = auto.CreatePropertyCondition(UIA_NamePropertyId, &VARIANT::from(""))?;
        let named = auto.CreateNotCondition(&unnamed)?;
        let is_edit =
            auto.CreatePropertyCondition(UIA_ControlTypePropertyId, &VARIANT::from(UIA_EditControlTypeId.0))?;
        let is_combo =
            auto.CreatePropertyCondition(UIA_ControlTypePropertyId, &VARIANT::from(UIA_ComboBoxControlTypeId.0))?;
        let editable = auto.CreateOrCondition(&is_edit, &is_combo)?;
        let named_or_editable = auto.CreateOrCondition(&named, &editable)?;
        let visible_named = auto.CreateAndCondition(&visible, &named_or_editable)?;
        Ok(Ctx { auto, cache, cache_value, walker, visible_named, visible, _com })
    }
}

/// Runs `f` with this thread's automation client, retrying failed initialization after a short cooldown.
pub(crate) fn with<T>(f: impl FnOnce(&Ctx) -> T) -> Option<T> {
    CTX.with(|cell| {
        let mut state = cell.borrow_mut();
        let should_try = match *state {
            InitState::Empty => true,
            InitState::Failed(at) => at.elapsed() >= INIT_RETRY_COOLDOWN,
            InitState::Ready(_) => false,
        };
        if should_try {
            *state = match build() {
                Ok(ctx) => InitState::Ready(ctx),
                Err(_) => InitState::Failed(Instant::now()),
            };
        }
        match &*state {
            InitState::Ready(ctx) => Some(f(ctx)),
            _ => None,
        }
    })
}

pub(crate) fn clear_thread() {
    CTX.with(|cell| {
        *cell.borrow_mut() = InitState::Empty;
    });
}

fn role_name(control_type: i32) -> &'static str {
    match control_type {
        50000 => "button",
        50002 => "checkbox",
        50003 => "combobox",
        50004 => "edit",
        50005 => "link",
        50006 => "image",
        50007 => "listitem",
        50008 => "list",
        50009 | 50010 => "menu",
        50011 => "menuitem",
        50013 => "radio",
        50015 => "slider",
        50018 => "tablist",
        50019 => "tab",
        50020 => "text",
        50021 => "toolbar",
        50024 => "treeitem",
        50025 => "custom",
        50026 => "group",
        50029 => "dataitem",
        50030 => "document",
        50031 => "splitbutton",
        50032 => "window",
        50033 => "pane",
        50035 => "headeritem",
        50037 => "titlebar",
        _ => "element",
    }
}

pub(crate) fn clickable(role: &str) -> bool {
    matches!(
        role,
        "button" | "checkbox" | "combobox" | "edit" | "link" | "listitem" | "menuitem" | "radio" | "slider" | "tab"
            | "treeitem" | "dataitem" | "splitbutton" | "headeritem"
    )
}

fn clip(text: String, max: usize) -> String {
    if text.chars().count() <= max { text } else { text.chars().take(max).collect() }
}

unsafe fn cached_bool(el: &IUIAutomationElement, prop: UIA_PROPERTY_ID) -> bool {
    unsafe { el.GetCachedPropertyValue(prop) }
        .ok()
        .and_then(|v| {
            let inner = unsafe { &v.Anonymous.Anonymous };
            (inner.vt == VT_BOOL).then(|| unsafe { inner.Anonymous.boolVal.0 != 0 })
        })
        .unwrap_or(false)
}

unsafe fn cached_i32(el: &IUIAutomationElement, prop: UIA_PROPERTY_ID) -> Option<i32> {
    let v = unsafe { el.GetCachedPropertyValue(prop) }.ok()?;
    let inner = unsafe { &v.Anonymous.Anonymous };
    (inner.vt == VT_I4).then(|| unsafe { inner.Anonymous.lVal })
}

unsafe fn cached_f64(el: &IUIAutomationElement, prop: UIA_PROPERTY_ID) -> Option<f64> {
    let v = unsafe { el.GetCachedPropertyValue(prop) }.ok()?;
    let inner = unsafe { &v.Anonymous.Anonymous };
    (inner.vt == VT_R8).then(|| unsafe { inner.Anonymous.dblVal }).filter(|n| n.is_finite() && *n >= 0.0)
}

unsafe fn cached_value_len(el: &IUIAutomationElement) -> Option<usize> {
    let v = unsafe { el.GetCachedPropertyValue(UIA_ValueValuePropertyId) }.ok()?;
    let inner = unsafe { &v.Anonymous.Anonymous };
    (inner.vt == VT_BSTR).then(|| unsafe { inner.Anonymous.bstrVal.to_string().chars().count() })
}

unsafe fn cached_string(el: &IUIAutomationElement, prop: UIA_PROPERTY_ID) -> Option<String> {
    let value = unsafe { el.GetCachedPropertyValue(prop) }.ok()?;
    let inner = unsafe { &value.Anonymous.Anonymous };
    (inner.vt == VT_BSTR).then(|| unsafe { inner.Anonymous.bstrVal.to_string() })
}

fn scroll_amount(steps: i32, allowed: bool) -> ScrollAmount {
    if !allowed || steps == 0 {
        ScrollAmount_NoAmount
    } else if steps >= 3 {
        ScrollAmount_LargeIncrement
    } else if steps > 0 {
        ScrollAmount_SmallIncrement
    } else if steps <= -3 {
        ScrollAmount_LargeDecrement
    } else {
        ScrollAmount_SmallDecrement
    }
}

impl Ctx {
    pub(crate) fn set_timeouts(&self, millis: u32) {
        if let Ok(v2) = self.auto.cast::<IUIAutomation2>() {
            unsafe {
                let _ = v2.SetConnectionTimeout(millis.clamp(150, 2000));
                let _ = v2.SetTransactionTimeout(millis.clamp(250, 3000));
            }
        }
    }

    fn elem(&self, el: &IUIAutomationElement, with_value: bool, strict: bool) -> Option<Elem> {
        unsafe {
            if el.CachedProcessId().ok()? as u32 == std::process::id() {
                return None;
            }
            let rect = win::rect_from(el.CachedBoundingRectangle().ok()?)?;
            let control_type = if strict {
                el.CachedControlType().ok()?.0
            } else {
                el.CachedControlType().map(|c| c.0).unwrap_or(0)
            };
            let role = role_name(control_type);
            let raw_name = if strict {
                el.CachedName().ok()?.to_string()
            } else {
                el.CachedName().map(|b| b.to_string()).unwrap_or_default()
            };
            let name = clip(raw_name.split_whitespace().collect::<Vec<_>>().join(" "), 160);
            let automation_id = el.CachedAutomationId().map(|b| clip(b.to_string(), 160)).unwrap_or_default();
            // Fail closed: if password metadata cannot be read, treat the element as a password field.
            let password = el.CachedIsPassword().map(|b| b.as_bool()).unwrap_or(true);
            let offscreen = el.CachedIsOffscreen().map(|b| b.as_bool()).unwrap_or(false);
            let editable = matches!(role, "edit" | "combobox");
            let can_invoke = cached_bool(el, UIA_IsInvokePatternAvailablePropertyId);
            let can_toggle = cached_bool(el, UIA_IsTogglePatternAvailablePropertyId);
            let can_scroll = cached_bool(el, UIA_IsScrollPatternAvailablePropertyId);
            let can_value = cached_bool(el, UIA_IsValuePatternAvailablePropertyId);
            let toggle_state = can_toggle.then(|| cached_i32(el, UIA_ToggleToggleStatePropertyId)).flatten();
            let scroll_v_percent =
                can_scroll.then(|| cached_f64(el, UIA_ScrollVerticalScrollPercentPropertyId)).flatten();
            let value = (with_value && editable && !password)
                .then(|| el.GetCachedPropertyValue(UIA_ValueValuePropertyId).ok())
                .flatten()
                .and_then(|v| {
                    let inner = &v.Anonymous.Anonymous;
                    (inner.vt == VT_BSTR).then(|| inner.Anonymous.bstrVal.to_string())
                })
                .map(|text| clip(text, 200))
                .filter(|v| !v.is_empty());
            Some(Elem {
                name,
                automation_id,
                role,
                rect,
                source: Source::Uia,
                enabled: el.CachedIsEnabled().map(|b| b.as_bool()).unwrap_or(true),
                offscreen,
                editable,
                password,
                can_invoke,
                can_toggle,
                can_scroll,
                can_value,
                toggle_state,
                scroll_v_percent,
                value,
                words: Vec::new(),
            })
        }
    }

    fn walk_parent(&self, el: &IUIAutomationElement, root: Option<&IUIAutomationElement>) -> Option<IUIAutomationElement> {
        let parent = unsafe { self.walker.GetParentElementBuildCache(el, &self.cache) }.ok()?;
        if unsafe { self.auto.CompareElements(el, &parent) }.is_ok_and(|b| b.as_bool()) {
            return None;
        }
        if let Some(root) = root
            && unsafe { self.auto.CompareElements(&parent, root) }.is_ok_and(|b| b.as_bool())
        {
            return None;
        }
        Some(parent)
    }

    /// The element under the point and its ancestors up to the window/desktop root.
    /// The boolean is true only when traversal reached the root cleanly without UIA errors or truncation.
    pub(crate) fn at_point(&self, x: i32, y: i32) -> (Vec<Elem>, bool) {
        let mut chain = Vec::new();
        let mut complete = false;
        unsafe {
            let root = self.auto.GetRootElement().ok();
            let Ok(mut el) = self.auto.ElementFromPointBuildCache(POINT { x, y }, &self.cache) else {
                return (chain, false);
            };
            for depth in 0..32 {
                let Some(e) = self.elem(&el, false, true) else {
                    return (chain, false);
                };
                let role = e.role;
                chain.push(e);
                if role == "window" {
                    complete = true;
                    break;
                }
                if let Some(root) = root.as_ref()
                    && self.auto.CompareElements(&el, root).is_ok_and(|b| b.as_bool())
                {
                    complete = true;
                    break;
                }
                match self.walker.GetParentElementBuildCache(&el, &self.cache) {
                    Ok(parent) => {
                        if self.auto.CompareElements(&el, &parent).is_ok_and(|b| b.as_bool()) {
                            complete = true;
                            break;
                        }
                        el = parent;
                    }
                    Err(err) => {
                        complete = depth > 0 && err.code().0 == 0;
                        break;
                    }
                }
            }
        }
        (chain, complete)
    }

    fn collect(&self, hwnd: isize, condition: &IUIAutomationCondition, with_value: bool) -> Vec<Elem> {
        let cache = if with_value { &self.cache_value } else { &self.cache };
        let mut out = Vec::new();
        unsafe {
            let Ok(root) = self.auto.ElementFromHandleBuildCache(win::hwnd(hwnd), cache) else {
                return out;
            };
            let Ok(found) = root.FindAllBuildCache(TreeScope_Subtree, condition, cache) else {
                return out;
            };
            let count = found.Length().unwrap_or(0).min(4000);
            out.reserve(count as usize);
            for i in 0..count {
                if let Ok(el) = found.GetElement(i)
                    && let Some(e) = self.elem(&el, with_value, false)
                {
                    out.push(e);
                }
            }
        }
        out
    }

    /// Every visible element, or nothing: a partial list could hide a second control with the same label.
    fn find_all_visible(&self, hwnd: isize) -> Option<Vec<Elem>> {
        let mut out = Vec::new();
        unsafe {
            let root = self.auto.ElementFromHandleBuildCache(win::hwnd(hwnd), &self.cache).ok()?;
            let found = root.FindAllBuildCache(TreeScope_Subtree, &self.visible, &self.cache).ok()?;
            let count = found.Length().ok()?;
            if count > 4000 {
                return None;
            }
            out.reserve(count as usize);
            for i in 0..count {
                let el = found.GetElement(i).ok()?;
                // Web pages are full of visible elements without a size. Nobody can point at those.
                if el.CachedProcessId().ok()? as u32 == std::process::id()
                    || win::rect_from(el.CachedBoundingRectangle().ok()?).is_none()
                {
                    continue;
                }
                out.push(self.elem(&el, false, false)?);
            }
        }
        // A browser adds its page to the tree only some time after the first client asks.
        if win::shows_web_page(hwnd) && !out.iter().any(|e| e.role == "document") {
            return None;
        }
        Some(out)
    }

    /// Address of a visible page that `wanted` accepts. The outer `None` means there is no page in the tree yet.
    fn find_page(&self, hwnd: isize, wanted: &dyn Fn(&str) -> bool) -> Option<Option<String>> {
        let address = |page: &IUIAutomationElement| unsafe { cached_string(page, UIA_ValueValuePropertyId) };
        unsafe {
            let root = self.auto.ElementFromHandle(win::hwnd(hwnd)).ok()?;
            let document = self
                .auto
                .CreatePropertyCondition(UIA_ControlTypePropertyId, &VARIANT::from(UIA_DocumentControlTypeId.0))
                .ok()?;
            let visible = self.auto.CreateAndCondition(&self.visible, &document).ok()?;
            // Stops at the first page, nearly always the right one. Reading a long page to the end takes 400 ms.
            let first = root.FindFirstBuildCache(TreeScope_Subtree, &visible, &self.cache_value).ok()?;
            if let Some(url) = address(&first).filter(|url| wanted(url)) {
                return Some(Some(url));
            }
            // A side panel or the browser's own interface can come before the page.
            let pages = root.FindAllBuildCache(TreeScope_Subtree, &visible, &self.cache_value).ok()?;
            let outer = self.auto.CreateTreeWalker(&document).ok()?;
            'pages: for i in 0..pages.Length().ok()? {
                let mut page = pages.GetElement(i).ok()?;
                let Some(url) = address(&page).filter(|url| wanted(url)) else { continue };
                // A frame inside another site is not the page that is open.
                for _ in 0..8 {
                    match outer.GetParentElementBuildCache(&page, &self.cache_value) {
                        Ok(parent) if address(&parent).is_none_or(|url| url.starts_with("http")) => continue 'pages,
                        Ok(parent) => page = parent,
                        Err(end) if end.code().is_ok() => return Some(Some(url)),
                        Err(_) => continue 'pages,
                    }
                }
            }
        }
        Some(None)
    }

    /// Visible elements whose name contains `key` (filtered inside the provider process: fast).
    pub(crate) fn find_named(&self, hwnd: isize, key: &str) -> Vec<Elem> {
        unsafe {
            // IgnoreCase (1) | MatchSubstring (2)
            let Ok(by_name) =
                self.auto.CreatePropertyConditionEx(UIA_NamePropertyId, &VARIANT::from(key), PropertyConditionFlags(3))
            else {
                return Vec::new();
            };
            let Ok(condition) = self.auto.CreateAndCondition(&self.visible, &by_name) else {
                return Vec::new();
            };
            self.collect(hwnd, &condition, false)
        }
    }

    /// Every visible named or editable element of a window.
    pub(crate) fn find_all(&self, hwnd: isize, with_value: bool) -> Vec<Elem> {
        self.collect(hwnd, &self.visible_named, with_value)
    }

    pub(crate) fn focused(&self) -> Option<Elem> {
        let el = unsafe { self.auto.GetFocusedElementBuildCache(&self.cache_value) }.ok()?;
        self.elem(&el, true, false)
    }

    /// Strict focus lookup for safety guards: fails (`Err(())`) on UIA errors or missing control-type/name metadata.
    pub(crate) fn focused_strict(&self) -> Result<Option<Elem>, ()> {
        let el = match unsafe { self.auto.GetFocusedElementBuildCache(&self.cache_value) } {
            Ok(el) => el,
            Err(err) => return if err.code().0 == 0 { Ok(None) } else { Err(()) },
        };
        let pid = unsafe { el.CachedProcessId().map_err(|_| ())? as u32 };
        if pid == std::process::id() {
            return Ok(None);
        }
        self.elem(&el, true, true).map(Some).ok_or(())
    }

    fn focused_snapshot_inner(&self) -> Option<FocusedSnapshot> {
        let el = unsafe { self.auto.GetFocusedElementBuildCache(&self.cache_value) }.ok()?;
        let elem = self.elem(&el, true, false)?;
        let value_len = (!elem.password && (elem.editable || elem.can_value))
            .then(|| unsafe { cached_value_len(&el) })
            .flatten();
        let scroll_v_percent = elem
            .scroll_v_percent
            .filter(|v| v.is_finite() && *v >= 0.0)
            .map(|v| (v * 10.0).round() as i32);
        Some(FocusedSnapshot {
            role: elem.role.to_string(),
            name: elem.name,
            automation_id: elem.automation_id,
            rect: elem.rect,
            value_len,
            toggle_state: elem.toggle_state,
            scroll_v_percent,
            is_password: elem.password,
        })
    }

    fn scrollable_ancestor_inner(&self, x: i32, y: i32) -> Option<ScrollTarget> {
        let root = unsafe { self.auto.GetRootElement() }.ok();
        let mut el = unsafe { self.auto.ElementFromPointBuildCache(POINT { x, y }, &self.cache) }.ok()?;
        let mut fallback: Option<ScrollTarget> = None;
        for _ in 0..32 {
            let Some(e) = self.elem(&el, false, false) else { break };
            if e.rect.contains(x, y) && e.rect.width >= 32 && e.rect.height >= 32 && !e.offscreen {
                if e.can_scroll
                    && let Ok(pattern) =
                        unsafe { el.GetCurrentPatternAs::<IUIAutomationScrollPattern>(UIA_ScrollPatternId) }
                {
                    let v_ok = unsafe { pattern.CurrentVerticallyScrollable() }.is_ok_and(|b| b.as_bool());
                    let h_ok = unsafe { pattern.CurrentHorizontallyScrollable() }.is_ok_and(|b| b.as_bool());
                    if v_ok || h_ok {
                        return Some(ScrollTarget { rect: e.rect, can_scroll_pattern: true });
                    }
                }
                if fallback.is_none() && matches!(e.role, "document" | "list" | "pane") {
                    fallback = Some(ScrollTarget { rect: e.rect, can_scroll_pattern: false });
                }
            }
            if e.role == "window" {
                break;
            }
            let Some(parent) = self.walk_parent(&el, root.as_ref()) else { break };
            el = parent;
        }
        fallback
    }

    fn try_scroll_pattern_inner(
        &self,
        x: i32,
        y: i32,
        vertical_steps: i32,
        horizontal_steps: i32,
        may: &dyn Fn() -> bool,
    ) -> bool {
        let root = unsafe { self.auto.GetRootElement() }.ok();
        let Ok(mut el) = (unsafe { self.auto.ElementFromPointBuildCache(POINT { x, y }, &self.cache) }) else {
            return false;
        };
        for _ in 0..32 {
            let Some(e) = self.elem(&el, false, false) else { break };
            if e.can_scroll
                && e.enabled
                && !e.offscreen
                && let Ok(pattern) =
                    unsafe { el.GetCurrentPatternAs::<IUIAutomationScrollPattern>(UIA_ScrollPatternId) }
            {
                let v_ok = unsafe { pattern.CurrentVerticallyScrollable() }.is_ok_and(|b| b.as_bool());
                let h_ok = unsafe { pattern.CurrentHorizontallyScrollable() }.is_ok_and(|b| b.as_bool());
                let v_amt = scroll_amount(vertical_steps, v_ok);
                let h_amt = scroll_amount(horizontal_steps, h_ok);
                if v_amt != ScrollAmount_NoAmount || h_amt != ScrollAmount_NoAmount {
                    return may()
                        && match unsafe { pattern.Scroll(h_amt, v_amt) } {
                            Ok(()) => true,
                            // It may still scroll, and the wheel would do it again.
                            Err(err) => err.code().0 as u32 == UIA_E_TIMEOUT,
                        };
                }
            }
            if e.role == "window" {
                break;
            }
            let Some(parent) = self.walk_parent(&el, root.as_ref()) else { break };
            el = parent;
        }
        false
    }

    fn invoke_element_inner(
        &self,
        x: i32,
        y: i32,
        expected_name: &str,
        expected_role: &str,
        expected_automation_id: &str,
        may: &dyn Fn() -> bool,
    ) -> std::result::Result<bool, String> {
        let want_name = normalize(expected_name);
        let want_role = expected_role.trim().to_ascii_lowercase();
        let want_automation_id = expected_automation_id.trim();
        if want_name.is_empty() && want_role.is_empty() && want_automation_id.is_empty() {
            return Ok(false);
        }
        let root = unsafe { self.auto.GetRootElement() }.ok();
        let Ok(mut el) = (unsafe { self.auto.ElementFromPointBuildCache(POINT { x, y }, &self.cache) }) else {
            return Ok(false);
        };
        for depth in 0..5 {
            let Some(e) = self.elem(&el, false, true) else { break };
            if !e.rect.contains(x, y) {
                break;
            }
            let role_ok = want_role.is_empty() || e.role.eq_ignore_ascii_case(&want_role);
            let name_ok = want_name.is_empty() || normalize(&e.name) == want_name;
            let id_ok = want_automation_id.is_empty() || e.automation_id == want_automation_id;
            if role_ok && name_ok && id_ok {
                if !e.enabled || e.offscreen || !e.can_invoke {
                    break;
                }
                let Ok(pattern) =
                    (unsafe { el.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId) })
                else {
                    break;
                };
                if !may() {
                    break;
                }
                unsafe { pattern.Invoke() }.map_err(|err| format!("falha ao invocar: {err}"))?;
                return Ok(true);
            }
            // Do not walk past an unexpected interactive control sitting on top at (x, y).
            if depth == 0 && clickable(e.role) {
                break;
            }
            if e.role == "window" {
                break;
            }
            let Some(parent) = self.walk_parent(&el, root.as_ref()) else { break };
            el = parent;
        }
        Ok(false)
    }
}

/// Finds the nearest scrollable ancestor containing `(x, y)`.
pub fn scrollable_ancestor_at(x: i32, y: i32) -> Option<ScrollTarget> {
    let (tx, rx) = channel();
    if !UIA_POOL.submit(move || {
        let found = with(|ctx| {
            ctx.set_timeouts(400);
            ctx.scrollable_ancestor_inner(x, y)
        })
        .flatten();
        let _ = tx.send(found);
    }) {
        return None;
    }
    rx.recv_timeout(Duration::from_millis(450)).ok().flatten()
}

/// Attempts to scroll the nearest ancestor at `(x, y)` using UIA ScrollPattern.
/// Returns `None` if UIA is unavailable, saturated, or times out. Only `Some(true)` scrolled or still may.
pub fn try_scroll_pattern(x: i32, y: i32, vertical_steps: i32, horizontal_steps: i32) -> Option<bool> {
    if vertical_steps == 0 && horizontal_steps == 0 {
        return Some(false);
    }
    let scrolled = UIA_POOL.act(Duration::from_millis(450), move |may| {
        with(|ctx| {
            ctx.set_timeouts(400);
            ctx.try_scroll_pattern_inner(x, y, vertical_steps, horizontal_steps, may)
        })
    });
    scrolled.unwrap_or_else(|begun| begun.then_some(true))
}

/// Live-verifies element identity at `(x, y)` and invokes `IUIAutomationInvokePattern`.
/// `Ok(false)` means that nothing was invoked. `Err` means that it may have been: do not click again.
pub fn invoke_element_at(
    x: i32,
    y: i32,
    expected_name: &str,
    expected_role: &str,
    expected_automation_id: &str,
    timeout: Duration,
) -> std::result::Result<bool, String> {
    let expected_name = expected_name.to_string();
    let expected_role = expected_role.to_string();
    let expected_automation_id = expected_automation_id.to_string();
    let invoked = UIA_POOL.act(timeout, move |may| {
        with(|ctx| {
            ctx.set_timeouts(timeout.as_millis() as u32);
            ctx.invoke_element_inner(x, y, &expected_name, &expected_role, &expected_automation_id, may)
        })
        .unwrap_or(Ok(false))
    });
    invoked.unwrap_or_else(|begun| if begun { Err("tempo esgotado na invocação UIA".into()) } else { Ok(false) })
}

/// Snapshot of the focused element without exposing any field contents (`value_len` is `None` for passwords).
pub fn focused_snapshot() -> Option<FocusedSnapshot> {
    let (tx, rx) = channel();
    if !UIA_POOL.submit(move || {
        let found = with(|ctx| {
            ctx.set_timeouts(400);
            ctx.focused_snapshot_inner()
        })
        .flatten();
        let _ = tx.send(found);
    }) {
        return None;
    }
    rx.recv_timeout(Duration::from_millis(450)).ok().flatten()
}

/// Controls of the foreground window and its open menu, clipped to `monitor`. Passwords and labels used more than once
/// are left out.
/// Empty when the window changed meanwhile or UI Automation did not answer in time.
pub fn read_foreground_items(monitor: &Monitor, max_items: usize, timeout: Duration) -> Vec<ScreenItem> {
    let hwnd = win::foreground_hwnd();
    if hwnd == 0 || timeout.is_zero() {
        return Vec::new();
    }
    let deadline = Instant::now() + timeout;
    let (tx, rx) = channel();
    if !SCAN_POOL.submit(move || {
        let found = with(|ctx| {
            ctx.set_timeouts(remaining(deadline).as_millis().clamp(150, 2000) as u32);
            if win::foreground_hwnd() != hwnd {
                return None;
            }
            let mut found = ctx.find_all_visible(hwnd)?;
            // An open classic menu is a window of its own, outside the tree of the one it belongs to.
            for menu in win::top_windows().iter().filter(|w| w.class == "#32768") {
                found.extend(ctx.find_all_visible(menu.hwnd)?);
            }
            Some(found)
        })
        .flatten();
        let _ = tx.send(found);
    }) {
        return Vec::new();
    }
    let Some(found) = rx.recv_timeout(remaining(deadline)).ok().flatten() else {
        return Vec::new();
    };
    if win::foreground_hwnd() != hwnd {
        return Vec::new();
    }
    let safe: Vec<_> = found.into_iter().filter(|elem| !elem.password).collect();
    crate::resolve::unique_controls(safe, monitor, max_items)
}

/// Address of a page visible in the foreground browser that `wanted` accepts.
pub(crate) fn foreground_page(wanted: impl Fn(&str) -> bool + Send + 'static, timeout: Duration) -> Option<String> {
    let hwnd = win::foreground_hwnd();
    let class = win::class_name(win::hwnd(hwnd));
    if !matches!(class.as_str(), "Chrome_WidgetWin_1" | "MozillaWindowClass" | "OperaWindowClass") {
        return None;
    }
    let deadline = Instant::now() + timeout;
    let (tx, rx) = channel();
    if !UIA_POOL.submit(move || {
        let found = with(|ctx| {
            // A browser adds its page to the tree only some time after the first client asks.
            while !remaining(deadline).is_zero() {
                ctx.set_timeouts(remaining(deadline).as_millis() as u32);
                if let Some(page) = ctx.find_page(hwnd, &wanted) {
                    return page;
                }
                std::thread::sleep(Duration::from_millis(30));
            }
            None
        })
        .flatten();
        let _ = tx.send(found);
    }) {
        return None;
    }
    let page = rx.recv_timeout(remaining(deadline)).ok().flatten()?;
    (win::foreground_hwnd() == hwnd).then_some(page)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_timeouts_reaches_ui_automation() {
        let limits = with(|ctx| {
            ctx.set_timeouts(400);
            let v2 = ctx.auto.cast::<IUIAutomation2>().ok()?;
            unsafe { Some((v2.ConnectionTimeout().ok()?, v2.TransactionTimeout().ok()?)) }
        });
        assert_eq!(limits, Some(Some((400, 400))));
    }
}
