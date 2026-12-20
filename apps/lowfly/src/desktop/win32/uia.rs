//! UI Automation password discovery. All COM and HWND work stays on one MTA.

use std::{sync::mpsc, thread};

use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, RECT},
        System::{
            Com::{
                CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
                CoUninitialize,
            },
            Variant::{VARIANT_0_0, VT_BOOL, VariantClear},
        },
        UI::{
            Accessibility::{
                CUIAutomation, IUIAutomation, IUIAutomationCacheRequest, IUIAutomationElement,
                TreeScope, TreeScope_Children, TreeScope_Element, UIA_AutomationIdPropertyId,
                UIA_BoundingRectanglePropertyId, UIA_ClassNamePropertyId,
                UIA_ControlTypePropertyId, UIA_HelpTextPropertyId, UIA_IsEnabledPropertyId,
                UIA_IsOffscreenPropertyId, UIA_IsPasswordPropertyId, UIA_NamePropertyId,
                UIA_ProcessIdPropertyId, UIA_WindowIsModalPropertyId,
            },
            WindowsAndMessaging::{
                EnumChildWindows, GWL_STYLE, GetWindowLongPtrW, GetWindowRect, IsWindowVisible,
            },
        },
    },
    core::{BOOL, HRESULT},
};

use super::{PhysicalPixels, probe};
use crate::desktop::{
    DesktopError, Rect, RedactedRegion, RedactionReason, UiElement, capture_plan,
    uia_plan::{self, PasswordPlan},
};

const E_ACCESSDENIED: i32 = 0x8007_0005u32 as i32;
const MAX_ELEMENTS: usize = 20_000;
const MAX_DEPTH: usize = 128;

struct Apartment;

impl Apartment {
    fn enter() -> Result<Self, DesktopError> {
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
            .ok()
            .map(|()| Self)
            .map_err(|error| DesktopError::Unavailable(format!("UIA MTA initialization: {error}")))
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

pub(super) fn inspect(
    bounds: Rect,
    include_tree: bool,
    target: Option<(u32, u64)>,
) -> Result<(Vec<UiElement>, Vec<RedactedRegion>), DesktopError> {
    let (send, receive) = mpsc::sync_channel(1);
    thread::Builder::new()
        .name("lowfly-uia-mta".into())
        .spawn(move || {
            let result = inspect_on_worker(bounds, include_tree, target);
            let _ = send.send(result);
        })
        .map_err(|error| DesktopError::Unavailable(format!("UIA worker: {error}")))?;
    receive
        .recv()
        .map_err(|error| DesktopError::Unavailable(format!("UIA worker stopped: {error}")))?
}

fn inspect_on_worker(
    bounds: Rect,
    include_tree: bool,
    target: Option<(u32, u64)>,
) -> Result<(Vec<UiElement>, Vec<RedactedRegion>), DesktopError> {
    let _apartment = Apartment::enter()?;
    let _pixels =
        PhysicalPixels::enter().map_err(|error| DesktopError::Unavailable(error.to_string()))?;
    let automation: IUIAutomation =
        unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) }.map_err(
            |error| DesktopError::Unavailable(format!("UI Automation initialization: {error}")),
        )?;
    let cache = cache_request(&automation)?;
    let condition = unsafe { automation.CreateTrueCondition() }
        .map_err(|error| DesktopError::Unavailable(format!("UIA condition: {error}")))?;
    let mut elements = Vec::new();
    let mut regions = Vec::new();
    let mut count = 0usize;
    let windows = probe::visible_windows();
    for window in windows {
        if capture_plan::project_rect(window.bounds, bounds, (bounds.width, bounds.height))
            .is_none()
            || target
                .is_some_and(|identity| (window.process_id, window.process_start_time) != identity)
        {
            continue;
        }
        let (owner_before, root_before) = probe::owner_of(window.hwnd);
        if owner_before != window.process_id
            || root_before != window.root
            || probe::start_time(owner_before) != Some(window.process_start_time)
        {
            return Err(DesktopError::Unavailable(
                "visible window ownership changed during UI inspection".into(),
            ));
        }
        let root = match unsafe { automation.ElementFromHandleBuildCache(window.root, &cache) } {
            Ok(root) => root,
            Err(error) if error.code().0 == E_ACCESSDENIED => {
                return Err(DesktopError::Unavailable(
                    "an elevated visible window blocks UI Automation inspection".into(),
                ));
            }
            Err(_) => {
                regions.push(redaction(
                    window.bounds,
                    RedactionReason::UiaPassword,
                    Some(window.process_id),
                    None,
                ));
                continue;
            }
        };
        match scan_element(
            &automation,
            &condition,
            &cache,
            &root,
            bounds,
            window.process_id,
            0,
            &mut count,
            include_tree,
        ) {
            Ok((element, mut found)) => {
                regions.append(&mut found);
                if include_tree {
                    if let Some(element) = element {
                        elements.push(element);
                    }
                }
            }
            Err(error) if error.code().0 == E_ACCESSDENIED => {
                return Err(DesktopError::Unavailable(
                    "an elevated visible window blocks UI Automation inspection".into(),
                ));
            }
            Err(_) => regions.push(redaction(
                window.bounds,
                RedactionReason::UiaPassword,
                Some(window.process_id),
                None,
            )),
        }
        let (owner_after, root_after) = probe::owner_of(window.hwnd);
        if owner_after != window.process_id
            || root_after != window.root
            || probe::start_time(owner_after) != Some(window.process_start_time)
        {
            return Err(DesktopError::Unavailable(
                "visible window ownership changed during UI inspection".into(),
            ));
        }
        find_password_style_children(window.hwnd, bounds, window.process_id, &mut regions)?;
    }
    Ok((elements, regions))
}

fn cache_request(automation: &IUIAutomation) -> Result<IUIAutomationCacheRequest, DesktopError> {
    let cache = unsafe { automation.CreateCacheRequest() }
        .map_err(|error| DesktopError::Unavailable(format!("UIA cache request: {error}")))?;
    unsafe { cache.SetTreeScope(TreeScope(TreeScope_Element.0)) }
        .map_err(|error| DesktopError::Unavailable(format!("UIA cache scope: {error}")))?;
    for property in [
        UIA_BoundingRectanglePropertyId,
        UIA_ProcessIdPropertyId,
        UIA_ControlTypePropertyId,
        UIA_NamePropertyId,
        UIA_IsEnabledPropertyId,
        UIA_AutomationIdPropertyId,
        UIA_ClassNamePropertyId,
        UIA_HelpTextPropertyId,
        UIA_IsPasswordPropertyId,
        UIA_IsOffscreenPropertyId,
        UIA_WindowIsModalPropertyId,
    ] {
        unsafe { cache.AddProperty(property) }
            .map_err(|error| DesktopError::Unavailable(format!("UIA cache property: {error}")))?;
    }
    Ok(cache)
}

#[allow(clippy::too_many_arguments)]
fn scan_element(
    automation: &IUIAutomation,
    condition: &windows::Win32::UI::Accessibility::IUIAutomationCondition,
    cache: &IUIAutomationCacheRequest,
    element: &IUIAutomationElement,
    capture: Rect,
    fallback_pid: u32,
    depth: usize,
    count: &mut usize,
    include_tree: bool,
) -> Result<(Option<UiElement>, Vec<RedactedRegion>), windows::core::Error> {
    *count += 1;
    if *count > MAX_ELEMENTS || depth > MAX_DEPTH {
        return Err(windows::core::Error::from_hresult(HRESULT(
            0x8000_4005u32 as i32,
        )));
    }

    let is_password = unsafe { element.CachedIsPassword() }
        .ok()
        .map(|value| value.as_bool());
    let is_offscreen = unsafe { element.CachedIsOffscreen() }
        .ok()
        .map(|value| value.as_bool());
    let bounds = unsafe { element.CachedBoundingRectangle() }
        .ok()
        .and_then(rect_from_raw);
    let process_id = unsafe { element.CachedProcessId() }
        .ok()
        .and_then(|value| u32::try_from(value).ok())
        .or(Some(fallback_pid));
    let automation_id = bstr(unsafe { element.CachedAutomationId() }.ok());

    let plan = uia_plan::password_plan(is_password, is_offscreen, bounds, capture);
    let mut regions = Vec::new();
    match plan {
        PasswordPlan::Ignore => {}
        PasswordPlan::Redact(bounds) => regions.push(redaction(
            bounds,
            RedactionReason::UiaPassword,
            process_id,
            automation_id.clone(),
        )),
        PasswordPlan::FailClosed => {
            return Err(windows::core::Error::from_hresult(HRESULT(E_ACCESSDENIED)));
        }
    }

    let password = is_password.unwrap_or(true);
    let mut output = include_tree.then(|| UiElement {
        // Names of password elements are intentionally not included.
        name: (!password)
            .then(|| bstr(unsafe { element.CachedName() }.ok()))
            .flatten(),
        automation_id,
        class_name: bstr(unsafe { element.CachedClassName() }.ok()),
        help_text: bstr(unsafe { element.CachedHelpText() }.ok()),
        control_type: unsafe { element.CachedControlType() }
            .ok()
            .map(|value| value.0),
        process_id,
        bounds,
        frame_bounds: None,
        is_enabled: unsafe { element.CachedIsEnabled() }
            .ok()
            .map(|value| value.as_bool()),
        is_password: Some(password),
        is_offscreen: Some(is_offscreen.unwrap_or(false)),
        window_is_modal: cached_modal(element),
        children: Vec::new(),
    });

    // Never enumerate or cache children below a password control.
    if !password {
        let children = unsafe {
            element.FindAllBuildCache(TreeScope(TreeScope_Children.0), condition, cache)
        }?;
        let length = unsafe { children.Length() }?;
        for index in 0..length {
            let child = unsafe { children.GetElement(index) }?;
            let (child_output, mut child_regions) = scan_element(
                automation,
                condition,
                cache,
                &child,
                capture,
                fallback_pid,
                depth + 1,
                count,
                include_tree,
            )?;
            regions.append(&mut child_regions);
            if let (Some(parent), Some(child)) = (&mut output, child_output) {
                parent.children.push(child);
            }
        }
    }
    let _ = automation;
    Ok((output, regions))
}

fn cached_modal(element: &IUIAutomationElement) -> Option<bool> {
    let mut value = unsafe { element.GetCachedPropertyValue(UIA_WindowIsModalPropertyId) }.ok()?;
    let result = unsafe {
        let variant = &*(&value.Anonymous.Anonymous as *const _ as *const VARIANT_0_0);
        (variant.vt == VT_BOOL).then(|| variant.Anonymous.boolVal.0 != 0)
    };
    unsafe {
        let _ = VariantClear(&mut value);
    }
    result
}

fn bstr(value: Option<windows::core::BSTR>) -> Option<String> {
    value
        .map(|value| value.to_string())
        .filter(|value| !value.is_empty())
}

fn rect_from_raw(raw: RECT) -> Option<Rect> {
    let width = raw.right - raw.left;
    let height = raw.bottom - raw.top;
    (width > 0 && height > 0).then_some(Rect {
        x: raw.left,
        y: raw.top,
        width: width as u32,
        height: height as u32,
    })
}

fn redaction(
    bounds: Rect,
    reason: RedactionReason,
    process_id: Option<u32>,
    automation_id: Option<String>,
) -> RedactedRegion {
    RedactedRegion {
        bounds,
        reason,
        process_id,
        automation_id,
        frame_bounds: None,
    }
}

struct PasswordChildren {
    capture: Rect,
    process_id: u32,
    regions: Vec<RedactedRegion>,
}

unsafe extern "system" fn inspect_password_child(hwnd: HWND, data: LPARAM) -> BOOL {
    let context = unsafe { &mut *(data.0 as *mut PasswordChildren) };
    let style = unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) } as u32;
    let visible = unsafe { IsWindowVisible(hwnd) }.as_bool();
    let mut raw = RECT::default();
    let bounds = unsafe { GetWindowRect(hwnd, &mut raw) }
        .ok()
        .and_then(|()| rect_from_raw(raw));
    match uia_plan::password_style_plan(style, visible, bounds, context.capture) {
        PasswordPlan::Ignore => {}
        PasswordPlan::Redact(bounds) => context.regions.push(redaction(
            bounds,
            RedactionReason::Win32PasswordStyle,
            Some(context.process_id),
            None,
        )),
        PasswordPlan::FailClosed => context.regions.push(redaction(
            context.capture,
            RedactionReason::Win32PasswordStyle,
            Some(context.process_id),
            None,
        )),
    }
    BOOL(1)
}

fn find_password_style_children(
    hwnd: HWND,
    capture: Rect,
    process_id: u32,
    regions: &mut Vec<RedactedRegion>,
) -> Result<(), DesktopError> {
    let mut context = PasswordChildren {
        capture,
        process_id,
        regions: Vec::new(),
    };
    unsafe {
        let _ = EnumChildWindows(
            Some(hwnd),
            Some(inspect_password_child),
            LPARAM((&mut context as *mut PasswordChildren) as isize),
        );
    }
    regions.append(&mut context.regions);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_time_and_uia_initialization_are_available_on_interactive_windows() {
        assert!(probe::start_time(std::process::id()).is_some());
    }
}
