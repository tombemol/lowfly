//! UI Automation with a cache request: one cross-process round trip per query.

use std::cell::RefCell;
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use serde::Serialize;
use windows::Win32::Foundation::POINT;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::System::Variant::{VARIANT, VT_BOOL, VT_BSTR, VT_I4, VT_R8};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomation2, IUIAutomationCacheRequest, IUIAutomationCondition,
    IUIAutomationElement, IUIAutomationInvokePattern, IUIAutomationScrollPattern, IUIAutomationTreeWalker,
    PropertyConditionFlags, ScrollAmount, ScrollAmount_LargeDecrement, ScrollAmount_LargeIncrement,
    ScrollAmount_NoAmount, ScrollAmount_SmallDecrement, ScrollAmount_SmallIncrement, TreeScope_Subtree,
    UIA_AutomationIdPropertyId, UIA_BoundingRectanglePropertyId, UIA_ComboBoxControlTypeId,
    UIA_ControlTypePropertyId, UIA_EditControlTypeId, UIA_HasKeyboardFocusPropertyId, UIA_InvokePatternId,
    UIA_IsEnabledPropertyId, UIA_IsInvokePatternAvailablePropertyId, UIA_IsOffscreenPropertyId,
    UIA_IsPasswordPropertyId, UIA_IsScrollPatternAvailablePropertyId, UIA_IsTogglePatternAvailablePropertyId,
    UIA_IsValuePatternAvailablePropertyId, UIA_NamePropertyId, UIA_PROPERTY_ID, UIA_ProcessIdPropertyId,
    UIA_ScrollPatternId, UIA_ScrollVerticalScrollPercentPropertyId, UIA_ToggleToggleStatePropertyId,
    UIA_ValueValuePropertyId,
};
use windows::core::Interface;

use crate::text::normalize;
use crate::worker::UIA_POOL;
use crate::{Elem, Rect, Source, remaining, win};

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
        let auto: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)?;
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

    fn try_scroll_pattern_inner(&self, x: i32, y: i32, vertical_steps: i32, horizontal_steps: i32) -> bool {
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
                    return unsafe { pattern.Scroll(h_amt, v_amt) }.is_ok();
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
        deadline: Instant,
    ) -> std::result::Result<bool, String> {
        let want_name = normalize(expected_name);
        let want_role = expected_role.trim().to_ascii_lowercase();
        let want_automation_id = expected_automation_id.trim();
        if want_name.is_empty() && want_role.is_empty() && want_automation_id.is_empty() {
            return Err("identidade esperada vazia".into());
        }
        let root = unsafe { self.auto.GetRootElement() }.ok();
        let mut el = unsafe { self.auto.ElementFromPointBuildCache(POINT { x, y }, &self.cache) }
            .map_err(|e| format!("elemento não encontrado em ({x}, {y}): {e}"))?;
        for depth in 0..5 {
            if Instant::now() >= deadline {
                return Err("tempo esgotado antes da invocação".into());
            }
            let e = self.elem(&el, false, true).ok_or_else(|| format!("metadados ausentes em ({x}, {y})"))?;
            if !e.rect.contains(x, y) {
                return Err(format!("elemento em ({x}, {y}) não contém o ponto"));
            }
            let role_ok = want_role.is_empty() || e.role.eq_ignore_ascii_case(&want_role);
            let name_ok = want_name.is_empty() || normalize(&e.name) == want_name;
            let id_ok = want_automation_id.is_empty() || e.automation_id == want_automation_id;
            if role_ok && name_ok && id_ok {
                if !e.enabled || e.offscreen {
                    return Err("elemento desabilitado ou fora da tela".into());
                }
                if !e.can_invoke {
                    return Ok(false);
                }
                let pattern = unsafe { el.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId) }
                    .map_err(|err| format!("padrão Invoke indisponível: {err}"))?;
                if Instant::now() >= deadline {
                    return Err("tempo esgotado antes de invocar".into());
                }
                unsafe { pattern.Invoke() }.map_err(|err| format!("falha ao invocar: {err}"))?;
                return Ok(true);
            }
            // Do not walk past an unexpected interactive control sitting on top at (x, y).
            if depth == 0 && clickable(e.role) {
                return Err(format!("identidade divergente em ({x}, {y}): {} '{}'", e.role, e.name));
            }
            if e.role == "window" {
                break;
            }
            let Some(parent) = self.walk_parent(&el, root.as_ref()) else { break };
            el = parent;
        }
        Err(format!("identidade divergente em ({x}, {y})"))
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
/// Returns `None` if UIA is unavailable, saturated, or times out.
pub fn try_scroll_pattern(x: i32, y: i32, vertical_steps: i32, horizontal_steps: i32) -> Option<bool> {
    if vertical_steps == 0 && horizontal_steps == 0 {
        return Some(false);
    }
    let (tx, rx) = channel();
    if !UIA_POOL.submit(move || {
        let found = with(|ctx| {
            ctx.set_timeouts(400);
            ctx.try_scroll_pattern_inner(x, y, vertical_steps, horizontal_steps)
        });
        let _ = tx.send(found);
    }) {
        return None;
    }
    rx.recv_timeout(Duration::from_millis(450)).ok().flatten()
}

/// Live-verifies element identity at `(x, y)` and invokes `IUIAutomationInvokePattern`.
/// Never auto-retries: returns `Err` on mismatch, saturation, timeout, or invoke failure.
pub fn invoke_element_at(
    x: i32,
    y: i32,
    expected_name: &str,
    expected_role: &str,
    expected_automation_id: &str,
    timeout: Duration,
) -> std::result::Result<bool, String> {
    let deadline = Instant::now() + timeout;
    if remaining(deadline).is_zero() {
        return Err("tempo esgotado antes da invocação".into());
    }
    let expected_name = expected_name.to_string();
    let expected_role = expected_role.to_string();
    let expected_automation_id = expected_automation_id.to_string();
    let (tx, rx) = channel();
    if !UIA_POOL.submit(move || {
        let result = with(|ctx| {
            ctx.set_timeouts(remaining(deadline).as_millis().clamp(1, 2000) as u32);
            ctx.invoke_element_inner(x, y, &expected_name, &expected_role, &expected_automation_id, deadline)
        })
        .unwrap_or_else(|| Err("UIA indisponível".into()));
        let _ = tx.send(result);
    }) {
        return Err("worker UIA ocupado".into());
    }
    let wait = remaining(deadline);
    if wait.is_zero() {
        return Err("tempo esgotado na invocação UIA".into());
    }
    rx.recv_timeout(wait).map_err(|_| "tempo esgotado na invocação UIA".to_string())?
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
