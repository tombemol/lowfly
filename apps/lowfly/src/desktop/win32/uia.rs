//! UI Automation password discovery. All COM and HWND work stays on one MTA.

use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

use windows::{
    Win32::{
        Foundation::{GetLastError, HWND, LPARAM, RECT, SetLastError, WIN32_ERROR},
        System::{
            Com::{
                CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
                CoUninitialize,
            },
            Variant::{VARIANT, VARIANT_0_0, VT_BOOL, VariantClear},
        },
        UI::{
            Accessibility::{
                CUIAutomation, IUIAutomation, IUIAutomationCacheRequest, IUIAutomationElement,
                IUIAutomationSelectionItemPattern, TreeScope, TreeScope_Children,
                TreeScope_Element, TreeScope_Subtree, UIA_AutomationIdPropertyId,
                UIA_BoundingRectanglePropertyId, UIA_ButtonControlTypeId,
                UIA_CheckBoxControlTypeId, UIA_ClassNamePropertyId, UIA_ControlTypePropertyId,
                UIA_DocumentControlTypeId, UIA_EditControlTypeId, UIA_HelpTextPropertyId,
                UIA_HyperlinkControlTypeId, UIA_ImageControlTypeId, UIA_IsEnabledPropertyId,
                UIA_IsOffscreenPropertyId, UIA_IsPasswordPropertyId, UIA_NamePropertyId,
                UIA_NativeWindowHandlePropertyId, UIA_PROPERTY_ID, UIA_ProcessIdPropertyId,
                UIA_ProgressBarControlTypeId, UIA_RadioButtonControlTypeId,
                UIA_ScrollBarControlTypeId, UIA_SelectionItemPatternId, UIA_SeparatorControlTypeId,
                UIA_SliderControlTypeId, UIA_TabItemControlTypeId, UIA_TextControlTypeId,
                UIA_ThumbControlTypeId, UIA_WindowIsModalPropertyId,
            },
            WindowsAndMessaging::{
                EnumChildWindows, GWL_STYLE, GetForegroundWindow, GetWindowLongPtrW, GetWindowRect,
                IsWindowVisible,
            },
        },
    },
    core::{BOOL, HRESULT},
};

use super::{PhysicalPixels, probe};
use crate::desktop::{
    BrowserTabInfo, DesktopError, Rect, RedactedRegion, RedactionReason, UiElement, capture_plan,
    uia_plan::{self, PasswordPlan},
};

const E_ACCESSDENIED: i32 = 0x8007_0005u32 as i32;
const E_INVALIDARG: i32 = 0x8007_0057u32 as i32;
const MAX_ELEMENTS: usize = 400;
const MAX_DEPTH: usize = 16;
const INSPECTION_TIMEOUT: Duration = Duration::from_secs(12);
const TREE_TIME_BUDGET: Duration = Duration::from_millis(900);
const BROWSER_TABS_TIME_BUDGET: Duration = Duration::from_millis(250);
const MAX_BROWSER_TABS: usize = 24;
static INSPECTION_BUSY: AtomicBool = AtomicBool::new(false);
static BROWSER_TABS_BUSY: AtomicBool = AtomicBool::new(false);
const PASSWORD_PROPERTIES: &[UIA_PROPERTY_ID] = &[
    UIA_BoundingRectanglePropertyId,
    UIA_ProcessIdPropertyId,
    UIA_IsPasswordPropertyId,
    UIA_IsOffscreenPropertyId,
    UIA_NativeWindowHandlePropertyId,
];
const CACHED_PROPERTIES: &[UIA_PROPERTY_ID] = &[
    UIA_BoundingRectanglePropertyId,
    UIA_ProcessIdPropertyId,
    UIA_ControlTypePropertyId,
    UIA_IsEnabledPropertyId,
    UIA_IsPasswordPropertyId,
    UIA_IsOffscreenPropertyId,
    UIA_NativeWindowHandlePropertyId,
    UIA_WindowIsModalPropertyId,
];
const TEXT_PROPERTIES: &[UIA_PROPERTY_ID] = &[
    UIA_NamePropertyId,
    UIA_AutomationIdPropertyId,
    UIA_ClassNamePropertyId,
    UIA_HelpTextPropertyId,
];
const BROWSER_TAB_PROPERTIES: &[UIA_PROPERTY_ID] = &[
    UIA_ControlTypePropertyId,
    UIA_IsPasswordPropertyId,
    UIA_IsOffscreenPropertyId,
];

struct Apartment;

struct InspectionLease(&'static AtomicBool);

impl InspectionLease {
    fn acquire(busy: &'static AtomicBool) -> Result<Self, DesktopError> {
        busy.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map(|_| Self(busy))
            .map_err(|_| DesktopError::Unavailable("UI Automation inspection is busy".into()))
    }
}

impl Drop for InspectionLease {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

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
    let lease = acquire_capture_inspection()?;
    let (send, receive) = mpsc::sync_channel(1);
    thread::Builder::new()
        .name("lowfly-uia-mta".into())
        .spawn(move || {
            let result = inspect_on_worker(bounds, include_tree, target);
            drop(lease);
            let _ = send.send(result);
        })
        .map_err(|error| DesktopError::Unavailable(format!("UIA worker: {error}")))?;
    receive_inspection(receive, INSPECTION_TIMEOUT)
}

fn acquire_capture_inspection() -> Result<InspectionLease, DesktopError> {
    InspectionLease::acquire(&INSPECTION_BUSY)
}

fn receive_inspection<T>(
    receive: mpsc::Receiver<Result<T, DesktopError>>,
    timeout: Duration,
) -> Result<T, DesktopError> {
    receive.recv_timeout(timeout).map_err(|error| match error {
        mpsc::RecvTimeoutError::Timeout => {
            DesktopError::Unavailable("UI Automation inspection timed out".into())
        }
        mpsc::RecvTimeoutError::Disconnected => {
            DesktopError::Unavailable("UI Automation worker stopped".into())
        }
    })?
}

/// Query tab labels on a short-lived MTA worker. UIA calls can block inside an
/// application provider, so callers get `None` on contention or timeout while
/// the worker retains its inspection lease until its COM work actually ends.
pub(super) async fn list_browser_tabs(
    raw_hwnd: usize,
) -> Result<Option<Vec<BrowserTabInfo>>, DesktopError> {
    if BROWSER_TABS_BUSY
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return Ok(None);
    }
    let lease = BrowserTabsLease;
    let (send, receive) = tokio::sync::oneshot::channel();
    if thread::Builder::new()
        .name("lowfly-uia-tabs-mta".into())
        .spawn(move || {
            let result = browser_tabs_on_worker(raw_hwnd);
            drop(lease);
            let _ = send.send(result);
        })
        .is_err()
    {
        return Ok(None);
    }

    match tokio::time::timeout(BROWSER_TABS_TIME_BUDGET, receive).await {
        Ok(Ok(Ok(tabs))) => Ok(Some(tabs)),
        _ => Ok(None),
    }
}

struct BrowserTabsLease;

impl Drop for BrowserTabsLease {
    fn drop(&mut self) {
        BROWSER_TABS_BUSY.store(false, Ordering::Release);
    }
}

fn browser_tabs_on_worker(raw_hwnd: usize) -> Result<Vec<BrowserTabInfo>, DesktopError> {
    use std::collections::VecDeque;

    const MAX_TAB_TREE_DEPTH: usize = 8;
    const MAX_TAB_VISITED: usize = 250;

    let _apartment = Apartment::enter()?;
    let automation: IUIAutomation =
        unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) }.map_err(
            |error| DesktopError::Unavailable(format!("UI Automation initialization: {error}")),
        )?;
    let root = unsafe { automation.ElementFromHandle(HWND(raw_hwnd as *mut _)) }
        .map_err(|error| DesktopError::Unavailable(format!("UI Automation window: {error}")))?;
    let control_condition = unsafe { automation.ControlViewCondition() }.map_err(|error| {
        DesktopError::Unavailable(format!("UI Automation control condition: {error}"))
    })?;
    let cache = cache_request(&automation, BROWSER_TAB_PROPERTIES)?;
    let deadline = Instant::now() + BROWSER_TABS_TIME_BUDGET;
    let mut queue = VecDeque::from([(root, 0usize)]);
    let mut tabs = Vec::with_capacity(MAX_BROWSER_TABS);
    let mut visited = 0usize;

    while let Some((node, depth)) = queue.pop_front() {
        if Instant::now() >= deadline
            || visited >= MAX_TAB_VISITED
            || tabs.len() >= MAX_BROWSER_TABS
        {
            break;
        }
        let Ok(children) = (unsafe {
            node.FindAllBuildCache(TreeScope(TreeScope_Children.0), &control_condition, &cache)
        }) else {
            continue;
        };
        let Ok(length) = (unsafe { children.Length() }) else {
            continue;
        };
        for ordinal in 0..length {
            if Instant::now() >= deadline
                || visited >= MAX_TAB_VISITED
                || tabs.len() >= MAX_BROWSER_TABS
            {
                break;
            }
            visited += 1;
            let Ok(item) = (unsafe { children.GetElement(ordinal) }) else {
                continue;
            };
            // Fail closed when the provider cannot confirm the control is not a
            // password field. Never query names or descend before this passes.
            if !matches!(unsafe { item.CachedIsPassword() }, Ok(is_password) if !is_password.as_bool())
            {
                continue;
            }
            let Ok(control_type) = (unsafe { item.CachedControlType() }) else {
                continue;
            };
            // Never walk inside web-page HTML Document subtrees.
            if control_type.0 == UIA_DocumentControlTypeId.0 {
                continue;
            }
            let visible = matches!(
                unsafe { item.CachedIsOffscreen() },
                Ok(is_offscreen) if !is_offscreen.as_bool()
            );
            if control_type.0 == UIA_TabItemControlTypeId.0 {
                if !visible {
                    continue;
                }
                let Ok(title) = (unsafe { item.CurrentName() }) else {
                    continue;
                };
                let title = title.to_string();
                if title.is_empty() {
                    continue;
                }
                let selected = unsafe {
                    item.GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(
                        UIA_SelectionItemPatternId,
                    )
                }
                .and_then(|pattern| unsafe { pattern.CurrentIsSelected() })
                .is_ok_and(|selected| selected.as_bool());
                tabs.push(BrowserTabInfo {
                    index: tabs.len() + 1,
                    title,
                    selected,
                });
                continue;
            }
            if visible && depth < MAX_TAB_TREE_DEPTH {
                queue.push_back((item, depth + 1));
            }
        }
    }
    Ok(tabs)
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
    let password_cache = cache_request(&automation, PASSWORD_PROPERTIES)?;
    let tree_cache = if include_tree {
        Some(cache_request(&automation, CACHED_PROPERTIES)?)
    } else {
        None
    };
    let text_cache = if include_tree {
        Some(cache_request(&automation, TEXT_PROPERTIES)?)
    } else {
        None
    };
    let control_condition = unsafe { automation.ControlViewCondition() }
        .map_err(|error| DesktopError::Unavailable(format!("UIA control condition: {error}")))?;
    let password_value = VARIANT::from(true);
    let password_condition =
        unsafe { automation.CreatePropertyCondition(UIA_IsPasswordPropertyId, &password_value) }
            .map_err(|error| {
                DesktopError::Unavailable(format!("UIA password condition: {error}"))
            })?;
    let mut elements = Vec::new();
    let mut regions = Vec::new();
    let foreground = unsafe { GetForegroundWindow() };
    let windows = probe::visible_windows(bounds)?;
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
        let root =
            match unsafe { automation.ElementFromHandleBuildCache(window.root, &password_cache) } {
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

        match find_password_regions(
            &password_condition,
            &password_cache,
            &root,
            bounds,
            window.process_id,
        ) {
            Ok(mut found) => regions.append(&mut found),
            Err(error) if error.code().0 == E_ACCESSDENIED => {
                return Err(DesktopError::Unavailable(
                    "an elevated visible window blocks UI Automation inspection".into(),
                ));
            }
            Err(error) if error.code().0 == E_INVALIDARG => {
                return Err(DesktopError::Unavailable(
                    "a visible password control has invalid bounds".into(),
                ));
            }
            Err(_) => regions.push(redaction(
                window.bounds,
                RedactionReason::UiaPassword,
                Some(window.process_id),
                None,
            )),
        }

        let include_window_tree = include_tree
            && (target.is_some() || window.hwnd == foreground || window.root == foreground);
        if include_window_tree {
            let tree_cache = tree_cache
                .as_ref()
                .expect("tree cache initialized when include_tree is set");
            let mut count = 0usize;
            let tree_deadline = Instant::now() + TREE_TIME_BUDGET;
            let tree_root =
                match unsafe { automation.ElementFromHandleBuildCache(window.root, tree_cache) } {
                    Ok(tree_root) => Some(tree_root),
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
                        None
                    }
                };
            if let Some(tree_root) = tree_root {
                match scan_element(
                    &control_condition,
                    tree_cache,
                    text_cache.as_ref(),
                    &tree_root,
                    bounds,
                    window.process_id,
                    0,
                    &mut count,
                    true,
                    Some(tree_deadline),
                ) {
                    Ok((element, mut found)) => {
                        regions.append(&mut found);
                        if let Some(element) = element {
                            elements.push(element);
                        }
                    }
                    Err(error) if error.code().0 == E_ACCESSDENIED => {
                        return Err(DesktopError::Unavailable(
                            "an elevated visible window blocks UI Automation inspection".into(),
                        ));
                    }
                    Err(error) if error.code().0 == E_INVALIDARG => {
                        return Err(DesktopError::Unavailable(
                            "a visible password control has invalid bounds".into(),
                        ));
                    }
                    Err(_) => regions.push(redaction(
                        window.bounds,
                        RedactionReason::UiaPassword,
                        Some(window.process_id),
                        None,
                    )),
                }
            }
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
    uia_plan::strip_password_secrets(&mut elements, &regions, bounds);
    Ok((elements, regions))
}

fn cache_request(
    automation: &IUIAutomation,
    properties: &[UIA_PROPERTY_ID],
) -> Result<IUIAutomationCacheRequest, DesktopError> {
    let cache = unsafe { automation.CreateCacheRequest() }
        .map_err(|error| DesktopError::Unavailable(format!("UIA cache request: {error}")))?;
    unsafe { cache.SetTreeScope(TreeScope(TreeScope_Element.0)) }
        .map_err(|error| DesktopError::Unavailable(format!("UIA cache scope: {error}")))?;
    for &property in properties {
        unsafe { cache.AddProperty(property) }
            .map_err(|error| DesktopError::Unavailable(format!("UIA cache property: {error}")))?;
    }
    Ok(cache)
}

fn find_password_regions(
    password_condition: &windows::Win32::UI::Accessibility::IUIAutomationCondition,
    cache: &IUIAutomationCacheRequest,
    root: &IUIAutomationElement,
    capture: Rect,
    fallback_pid: u32,
) -> Result<Vec<RedactedRegion>, windows::core::Error> {
    let controls = unsafe {
        root.FindAllBuildCache(TreeScope(TreeScope_Subtree.0), password_condition, cache)
    }?;
    let length = unsafe { controls.Length() }?;
    let mut count = 0usize;
    let mut regions = Vec::new();
    for index in 0..length {
        let control = unsafe { controls.GetElement(index) }?;
        let (_, mut found) = scan_element(
            password_condition,
            cache,
            None,
            &control,
            capture,
            fallback_pid,
            0,
            &mut count,
            false,
            None,
        )?;
        regions.append(&mut found);
    }
    Ok(regions)
}

#[allow(clippy::too_many_arguments)]
fn scan_element(
    condition: &windows::Win32::UI::Accessibility::IUIAutomationCondition,
    cache: &IUIAutomationCacheRequest,
    text_cache: Option<&IUIAutomationCacheRequest>,
    element: &IUIAutomationElement,
    capture: Rect,
    fallback_pid: u32,
    depth: usize,
    count: &mut usize,
    include_tree: bool,
    tree_deadline: Option<Instant>,
) -> Result<(Option<UiElement>, Vec<RedactedRegion>), windows::core::Error> {
    if include_tree {
        if *count >= MAX_ELEMENTS
            || depth > MAX_DEPTH
            || tree_deadline.is_some_and(|deadline| Instant::now() >= deadline)
        {
            return Ok((None, Vec::new()));
        }
        *count += 1;
    }

    let mut is_password =
        optional_property(unsafe { element.CachedIsPassword() })?.map(|value| value.as_bool());
    let native = optional_property(unsafe { element.CachedNativeWindowHandle() })?;
    let password_style = if let Some(hwnd) = native.filter(|hwnd| !hwnd.0.is_null()) {
        unsafe { SetLastError(WIN32_ERROR(0)) };
        let style = unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) } as u32;
        if style == 0 && unsafe { GetLastError() }.0 != 0 {
            return Err(windows::core::Error::from_hresult(HRESULT(E_ACCESSDENIED)));
        }
        style & 0x20 != 0
    } else {
        false
    };
    if password_style {
        is_password = Some(true);
    }
    let is_offscreen =
        optional_property(unsafe { element.CachedIsOffscreen() })?.map(|value| value.as_bool());
    let bounds =
        optional_property(unsafe { element.CachedBoundingRectangle() })?.and_then(rect_from_raw);
    let process_id = optional_property(unsafe { element.CachedProcessId() })?
        .and_then(|value| u32::try_from(value).ok())
        .or(Some(fallback_pid));
    let plan = uia_plan::password_plan(is_password, is_offscreen, bounds, capture);
    let mut regions = Vec::new();
    match plan {
        PasswordPlan::Ignore => {}
        PasswordPlan::Redact(bounds) => regions.push(redaction(
            bounds,
            if password_style {
                RedactionReason::Win32PasswordStyle
            } else {
                RedactionReason::UiaPassword
            },
            process_id,
            None,
        )),
        PasswordPlan::FailClosed => {
            return Err(windows::core::Error::from_hresult(HRESULT(E_INVALIDARG)));
        }
    }

    let password = is_password.unwrap_or(true);
    let offscreen = is_offscreen == Some(true);
    let control_type = if include_tree {
        optional_property(unsafe { element.CachedControlType() })?.map(|value| value.0)
    } else {
        None
    };
    let mut output = if include_tree {
        // Query textual properties only after confirming this is not a password.
        // In particular, ValueValuePropertyId is never requested or cached.
        let (name, automation_id, class_name, help_text) =
            if password || offscreen || bounds.is_none() {
                (None, None, None, None)
            } else if let Some(text_cache) = text_cache {
                if let Some(updated) =
                    optional_property(unsafe { element.BuildUpdatedCache(text_cache) })?
                {
                    (
                        bstr(optional_property(unsafe { updated.CachedName() })?),
                        bstr(optional_property(unsafe { updated.CachedAutomationId() })?),
                        bstr(optional_property(unsafe { updated.CachedClassName() })?),
                        bstr(optional_property(unsafe { updated.CachedHelpText() })?),
                    )
                } else {
                    (None, None, None, None)
                }
            } else {
                (
                    bstr(optional_property(unsafe { element.CurrentName() })?),
                    bstr(optional_property(unsafe { element.CurrentAutomationId() })?),
                    bstr(optional_property(unsafe { element.CurrentClassName() })?),
                    bstr(optional_property(unsafe { element.CurrentHelpText() })?),
                )
            };
        Some(UiElement {
            name,
            automation_id,
            class_name,
            help_text,
            control_type,
            process_id,
            bounds,
            frame_bounds: None,
            is_enabled: optional_property(unsafe { element.CachedIsEnabled() })?
                .map(|value| value.as_bool()),
            is_password: Some(password),
            is_offscreen: Some(is_offscreen.unwrap_or(false)),
            window_is_modal: cached_modal(element)?,
            children: Vec::new(),
        })
    } else {
        None
    };

    // Never enumerate or cache children below a password control, leaf widget, or outside the time budget.
    if include_tree
        && !password
        && !offscreen
        && !is_leaf_control(control_type)
        && depth < MAX_DEPTH
        && !tree_deadline.is_some_and(|deadline| Instant::now() >= deadline)
    {
        let children = unsafe {
            element.FindAllBuildCache(TreeScope(TreeScope_Children.0), condition, cache)
        }?;
        let length = unsafe { children.Length() }?;
        for index in 0..length {
            if *count >= MAX_ELEMENTS
                || tree_deadline.is_some_and(|deadline| Instant::now() >= deadline)
            {
                break;
            }
            let child = unsafe { children.GetElement(index) }?;
            let (child_output, mut child_regions) = scan_element(
                condition,
                cache,
                text_cache,
                &child,
                capture,
                fallback_pid,
                depth + 1,
                count,
                true,
                tree_deadline,
            )?;
            regions.append(&mut child_regions);
            if let (Some(parent), Some(child)) = (&mut output, child_output) {
                parent.children.push(child);
            }
        }
    }
    Ok((output, regions))
}

fn is_leaf_control(control_type: Option<i32>) -> bool {
    matches!(
        control_type,
        Some(id)
            if id == UIA_ButtonControlTypeId.0
                || id == UIA_CheckBoxControlTypeId.0
                || id == UIA_EditControlTypeId.0
                || id == UIA_HyperlinkControlTypeId.0
                || id == UIA_ImageControlTypeId.0
                || id == UIA_ProgressBarControlTypeId.0
                || id == UIA_RadioButtonControlTypeId.0
                || id == UIA_ScrollBarControlTypeId.0
                || id == UIA_SeparatorControlTypeId.0
                || id == UIA_SliderControlTypeId.0
                || id == UIA_TextControlTypeId.0
                || id == UIA_ThumbControlTypeId.0
    )
}

fn optional_property<T>(
    result: Result<T, windows::core::Error>,
) -> Result<Option<T>, windows::core::Error> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.code().0 == E_ACCESSDENIED => Err(error),
        Err(_) => Ok(None),
    }
}

fn cached_modal(element: &IUIAutomationElement) -> Result<Option<bool>, windows::core::Error> {
    let Some(mut value) =
        optional_property(unsafe { element.GetCachedPropertyValue(UIA_WindowIsModalPropertyId) })?
    else {
        return Ok(None);
    };
    let result = unsafe {
        let variant = &*(&value.Anonymous.Anonymous as *const _ as *const VARIANT_0_0);
        if variant.vt == VT_BOOL {
            Some(variant.Anonymous.boolVal.0 != 0)
        } else {
            None
        }
    };
    unsafe {
        let _ = VariantClear(&mut value);
    }
    Ok(result)
}

fn bstr(value: Option<windows::core::BSTR>) -> Option<String> {
    value
        .map(|value| value.to_string())
        .filter(|value| !value.is_empty())
}

fn rect_from_raw(raw: RECT) -> Option<Rect> {
    let width = i64::from(raw.right) - i64::from(raw.left);
    let height = i64::from(raw.bottom) - i64::from(raw.top);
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
    let visible = unsafe { IsWindowVisible(hwnd) }.as_bool();
    if !visible {
        return BOOL(1);
    }
    unsafe { SetLastError(WIN32_ERROR(0)) };
    let style = unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) } as u32;
    if style == 0 && unsafe { GetLastError() }.0 != 0 {
        context.regions.push(redaction(
            context.capture,
            RedactionReason::Win32PasswordStyle,
            Some(context.process_id),
            None,
        ));
        return BOOL(1);
    }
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
        // The root can itself be an EDIT control, not just a container.
        let _ = inspect_password_child(
            hwnd,
            LPARAM((&mut context as *mut PasswordChildren) as isize),
        );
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

    #[test]
    fn password_values_and_textual_properties_are_never_cached() {
        use windows::Win32::UI::Accessibility::{
            UIA_AutomationIdPropertyId, UIA_ClassNamePropertyId, UIA_HelpTextPropertyId,
            UIA_NamePropertyId, UIA_ValueValuePropertyId,
        };
        for property in [
            UIA_AutomationIdPropertyId,
            UIA_ClassNamePropertyId,
            UIA_HelpTextPropertyId,
            UIA_NamePropertyId,
            UIA_ValueValuePropertyId,
        ] {
            assert!(!CACHED_PROPERTIES.contains(&property));
        }
        assert!(!BROWSER_TAB_PROPERTIES.contains(&UIA_ValueValuePropertyId));
    }

    #[test]
    fn access_denied_property_errors_are_not_treated_as_missing() {
        let denied = windows::core::Error::from_hresult(HRESULT(E_ACCESSDENIED));
        assert!(optional_property::<bool>(Err(denied)).is_err());
        let other = windows::core::Error::from_hresult(HRESULT(0x8000_4005u32 as i32));
        assert_eq!(optional_property::<bool>(Err(other)).unwrap(), None);
    }

    #[test]
    fn timed_out_inspection_keeps_its_gate_until_the_worker_exits() {
        static TEST_BUSY: AtomicBool = AtomicBool::new(false);
        let lease = InspectionLease::acquire(&TEST_BUSY).unwrap();
        let (send_result, receive_result) = mpsc::sync_channel(1);
        let (release, wait) = mpsc::sync_channel::<()>(1);
        let worker = thread::spawn(move || {
            wait.recv().unwrap();
            drop(lease);
            let _ = send_result.send(Ok(()));
        });
        assert!(matches!(
            receive_inspection(receive_result, Duration::from_millis(20)),
            Err(DesktopError::Unavailable(message)) if message.contains("timed out")
        ));
        assert!(InspectionLease::acquire(&TEST_BUSY).is_err());
        release.send(()).unwrap();
        worker.join().unwrap();
        assert!(InspectionLease::acquire(&TEST_BUSY).is_ok());
    }

    #[test]
    fn native_password_edit_is_discovered_without_uia() {
        use std::ptr::{null, null_mut};
        use windows_sys::{
            Win32::UI::WindowsAndMessaging::{
                CreateWindowExW, DestroyWindow, ES_PASSWORD, WS_CHILD, WS_EX_NOACTIVATE,
                WS_EX_TOOLWINDOW, WS_POPUP, WS_VISIBLE,
            },
            core::w,
        };

        let _pixels = PhysicalPixels::enter().unwrap();
        let parent = unsafe {
            CreateWindowExW(
                WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
                w!("STATIC"),
                null(),
                WS_POPUP | WS_VISIBLE,
                -32000,
                -32000,
                300,
                100,
                null_mut(),
                null_mut(),
                null_mut(),
                null(),
            )
        };
        assert!(!parent.is_null(), "could not create native test window");
        let child = unsafe {
            CreateWindowExW(
                0,
                w!("EDIT"),
                w!("test-secret"),
                WS_CHILD | WS_VISIBLE | ES_PASSWORD as u32,
                10,
                10,
                120,
                24,
                parent,
                null_mut(),
                null_mut(),
                null(),
            )
        };
        assert!(!child.is_null(), "could not create native password edit");
        let capture = probe::window_rect(HWND(parent)).unwrap();
        let child_bounds = probe::window_rect(HWND(child)).unwrap();
        let mut regions = Vec::new();
        find_password_style_children(HWND(parent), capture, std::process::id(), &mut regions)
            .unwrap();
        unsafe { DestroyWindow(parent) };
        assert!(regions.iter().any(|region| {
            region.reason == RedactionReason::Win32PasswordStyle
                && region.bounds == child_bounds
                && region.automation_id.is_none()
        }));
    }

    #[test]
    fn invalid_and_extreme_uia_rectangles_do_not_overflow() {
        assert!(
            rect_from_raw(RECT {
                left: 1,
                top: 0,
                right: 0,
                bottom: 1
            })
            .is_none()
        );
        assert_eq!(
            rect_from_raw(RECT {
                left: i32::MIN,
                top: 0,
                right: i32::MAX,
                bottom: 1,
            }),
            Some(Rect {
                x: i32::MIN,
                y: 0,
                width: u32::MAX,
                height: 1
            })
        );
    }
}
