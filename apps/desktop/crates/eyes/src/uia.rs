//! UI Automation with a cache request: one cross-process round trip per query.

use std::cell::OnceCell;

use windows::Win32::Foundation::POINT;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::System::Variant::{VARIANT, VT_BSTR};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomation2, IUIAutomationCacheRequest, IUIAutomationCondition,
    IUIAutomationElement, IUIAutomationTreeWalker, PropertyConditionFlags, TreeScope_Subtree,
    UIA_AutomationIdPropertyId, UIA_BoundingRectanglePropertyId, UIA_ControlTypePropertyId,
    UIA_HasKeyboardFocusPropertyId, UIA_IsEnabledPropertyId, UIA_IsOffscreenPropertyId, UIA_IsPasswordPropertyId,
    UIA_NamePropertyId, UIA_ProcessIdPropertyId, UIA_ValueValuePropertyId,
};
use windows::core::Interface;

use crate::{Elem, Source, win};

pub(crate) struct Ctx {
    auto: IUIAutomation,
    cache: IUIAutomationCacheRequest,
    cache_value: IUIAutomationCacheRequest,
    walker: IUIAutomationTreeWalker,
    visible_named: IUIAutomationCondition,
    visible: IUIAutomationCondition,
}

thread_local! {
    static CTX: OnceCell<Option<Ctx>> = const { OnceCell::new() };
}

fn build() -> windows::core::Result<Ctx> {
    win::init_thread();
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
        let visible_named = auto.CreateAndCondition(&visible, &named)?;
        Ok(Ctx { auto, cache, cache_value, walker, visible_named, visible })
    }
}

/// Runs `f` with this thread's automation client (created on first use).
pub(crate) fn with<T>(f: impl FnOnce(&Ctx) -> T) -> Option<T> {
    CTX.with(|cell| cell.get_or_init(|| build().ok()).as_ref().map(f))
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
            let password = el.CachedIsPassword().map(|b| b.as_bool()).unwrap_or(false);
            let editable = matches!(role, "edit" | "combobox");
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
                role,
                rect,
                source: Source::Uia,
                enabled: el.CachedIsEnabled().map(|b| b.as_bool()).unwrap_or(true),
                editable,
                password,
                value,
                words: Vec::new(),
            })
        }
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

    /// Every visible named element of a window.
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
}
