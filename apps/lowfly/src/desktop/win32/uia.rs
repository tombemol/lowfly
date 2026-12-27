//! UI Automation inspection and actions. COM interfaces stay on their MTA worker.

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

use windows::{
    Win32::{
        Foundation::{GetLastError, HWND, LPARAM, POINT, RECT, SetLastError, WIN32_ERROR},
        System::{
            Com::{
                CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
                CoUninitialize,
            },
            Variant::{VARIANT, VARIANT_0_0, VT_BOOL, VariantClear},
        },
        UI::{
            Accessibility::{
                CUIAutomation, ExpandCollapseState_Collapsed, ExpandCollapseState_Expanded,
                ExpandCollapseState_PartiallyExpanded, IUIAutomation, IUIAutomationCacheRequest,
                IUIAutomationElement, IUIAutomationExpandCollapsePattern,
                IUIAutomationInvokePattern, IUIAutomationSelectionItemPattern,
                IUIAutomationTogglePattern, IUIAutomationValuePattern, IUIAutomationWindowPattern,
                TreeScope, TreeScope_Children, TreeScope_Element, TreeScope_Subtree,
                UIA_AutomationIdPropertyId, UIA_BoundingRectanglePropertyId,
                UIA_ButtonControlTypeId, UIA_CheckBoxControlTypeId, UIA_ClassNamePropertyId,
                UIA_ControlTypePropertyId, UIA_DocumentControlTypeId, UIA_EditControlTypeId,
                UIA_ExpandCollapsePatternId, UIA_HelpTextPropertyId, UIA_HyperlinkControlTypeId,
                UIA_ImageControlTypeId, UIA_InvokePatternId, UIA_IsEnabledPropertyId,
                UIA_IsOffscreenPropertyId, UIA_IsPasswordPropertyId,
                UIA_IsTextPatternAvailablePropertyId, UIA_IsValuePatternAvailablePropertyId,
                UIA_ListItemControlTypeId, UIA_NamePropertyId, UIA_NativeWindowHandlePropertyId,
                UIA_PROPERTY_ID, UIA_ProcessIdPropertyId, UIA_ProgressBarControlTypeId,
                UIA_RadioButtonControlTypeId, UIA_ScrollBarControlTypeId,
                UIA_SelectionItemPatternId, UIA_SeparatorControlTypeId, UIA_SliderControlTypeId,
                UIA_TabItemControlTypeId, UIA_TextControlTypeId, UIA_ThumbControlTypeId,
                UIA_TogglePatternId, UIA_TreeItemControlTypeId, UIA_ValuePatternId,
                UIA_WindowIsModalPropertyId, UIA_WindowPatternId,
            },
            WindowsAndMessaging::{
                EnumChildWindows, GWL_STYLE, GetForegroundWindow, GetWindowLongPtrW, GetWindowRect,
                IsIconic, IsWindowVisible,
            },
        },
    },
    core::{BOOL, BSTR, HRESULT},
};

use super::{PhysicalPixels, focus, probe};
use crate::desktop::{
    BrowserTabInfo, DesktopError, ElementActuation, Rect, RedactedRegion, RedactionReason,
    UiElement, capture_plan,
    uia_plan::{self, PasswordPlan},
};

const E_ACCESSDENIED: i32 = 0x8007_0005u32 as i32;
const E_INVALIDARG: i32 = 0x8007_0057u32 as i32;
const MAX_ELEMENTS: usize = 400;
const MAX_DEPTH: usize = 16;
const INSPECTION_TIMEOUT: Duration = Duration::from_secs(12);
const MAX_INSPECTION_WORKERS: usize = 2;
const TREE_TIME_BUDGET: Duration = Duration::from_millis(450);
const ACTION_TIME_BUDGET: Duration = Duration::from_millis(450);
const BROWSER_TABS_TIME_BUDGET: Duration = Duration::from_millis(250);
const MAX_BROWSER_TABS: usize = 24;
static INSPECTION_WORKERS: AtomicUsize = AtomicUsize::new(0);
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

struct InspectionWorkerLease(&'static AtomicUsize);

impl InspectionWorkerLease {
    fn acquire(workers: &'static AtomicUsize) -> Result<Self, DesktopError> {
        loop {
            let active = workers.load(Ordering::Acquire);
            if active >= MAX_INSPECTION_WORKERS {
                return Err(DesktopError::Unavailable(
                    "UI Automation inspection is busy".into(),
                ));
            }
            if workers
                .compare_exchange_weak(active, active + 1, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                return Ok(Self(workers));
            }
        }
    }
}

impl Drop for InspectionWorkerLease {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Release);
    }
}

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
    run_inspection(&INSPECTION_WORKERS, INSPECTION_TIMEOUT, move || {
        inspect_on_worker(bounds, include_tree, target)
    })
}

/// Check the UIA-focused control for web-based editors that do not expose a
/// native EDIT HWND. The worker is bounded so an unresponsive provider cannot
/// stall foreground-window observation.
pub(super) fn focused_editable() -> Option<bool> {
    let lease = InspectionWorkerLease::acquire(&INSPECTION_WORKERS).ok()?;
    let (send, receive) = mpsc::sync_channel(1);
    thread::Builder::new()
        .name("lowfly-uia-focus-mta".into())
        .spawn(move || {
            let _lease = lease;
            let result = (|| {
                let _apartment = Apartment::enter().ok()?;
                let _pixels = PhysicalPixels::enter().ok()?;
                let automation = automation().ok()?;
                let element = unsafe { automation.GetFocusedElement() }.ok()?;
                let is_edit = unsafe { element.CurrentControlType() }
                    .is_ok_and(|control_type| control_type.0 == UIA_EditControlTypeId.0);
                let has_text_pattern =
                    current_bool_property(&element, UIA_IsTextPatternAvailablePropertyId)
                        .unwrap_or(false);
                let has_value_pattern =
                    current_bool_property(&element, UIA_IsValuePatternAvailablePropertyId)
                        .unwrap_or(false);
                Some(is_edit || has_text_pattern || has_value_pattern)
            })();
            let _ = send.send(result);
        })
        .ok()?;
    receive
        .recv_timeout(Duration::from_millis(180))
        .ok()
        .flatten()
}

fn current_bool_property(
    element: &IUIAutomationElement,
    property: UIA_PROPERTY_ID,
) -> Option<bool> {
    let mut value = unsafe { element.GetCurrentPropertyValue(property) }.ok()?;
    let result = unsafe {
        let variant = &*(&value.Anonymous.Anonymous as *const _ as *const VARIANT_0_0);
        (variant.vt == VT_BOOL).then_some(variant.Anonymous.boolVal.0 != 0)
    };
    unsafe {
        let _ = VariantClear(&mut value);
    }
    result
}

fn run_inspection<T: Send + 'static>(
    workers: &'static AtomicUsize,
    timeout: Duration,
    inspect: impl FnOnce() -> Result<T, DesktopError> + Send + 'static,
) -> Result<T, DesktopError> {
    // The worker owns its slot. A caller cancelled while waiting does not
    // keep the inspection gate held, while a provider stuck inside COM still
    // counts against the small worker limit.
    let lease = InspectionWorkerLease::acquire(workers)?;
    let (send, receive) = mpsc::sync_channel(1);
    thread::Builder::new()
        .name("lowfly-uia-mta".into())
        .spawn(move || {
            let _lease = lease;
            let result = inspect();
            drop(_lease);
            let _ = send.send(result);
        })
        .map_err(|error| DesktopError::Unavailable(format!("UIA worker: {error}")))?;
    receive.recv_timeout(timeout).map_err(|error| match error {
        mpsc::RecvTimeoutError::Timeout => {
            DesktopError::Unavailable("UI Automation inspection timed out".into())
        }
        mpsc::RecvTimeoutError::Disconnected => {
            DesktopError::Unavailable("UI Automation worker stopped".into())
        }
    })?
}

// No COM reference crosses threads. Discovery can block in an application
// provider, so abandon late results and check the receiver before acting.
async fn on_mta<T: Send + 'static>(
    budget: Duration,
    work: impl FnOnce(&IUIAutomation, &dyn Fn() -> bool) -> T + Send + 'static,
) -> Option<T> {
    let deadline = Instant::now() + budget;
    let (send, receive) = tokio::sync::oneshot::channel();
    thread::Builder::new()
        .name("lowfly-uia-control-mta".into())
        .spawn(move || {
            let Ok(_apartment) = Apartment::enter() else {
                return;
            };
            let Ok(_pixels) = PhysicalPixels::enter() else {
                return;
            };
            let Ok(automation) = automation() else { return };
            let expired = || Instant::now() >= deadline || send.is_closed();
            if !expired() {
                let result = work(&automation, &expired);
                let _ = send.send(result);
            }
        })
        .ok()?;
    tokio::time::timeout_at(deadline.into(), receive)
        .await
        .ok()?
        .ok()
}

fn automation() -> Result<IUIAutomation, DesktopError> {
    unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) }.map_err(|error| {
        DesktopError::Unavailable(format!("UI Automation initialization: {error}"))
    })
}

struct Action<'a> {
    expired: &'a dyn Fn() -> bool,
    issued: &'a AtomicBool,
}

impl Action<'_> {
    fn dispatch(&self, call: impl FnOnce() -> windows::core::Result<()>) -> bool {
        !(self.expired)() && !self.issued.swap(true, Ordering::AcqRel) && call().is_ok()
    }
}

async fn run_action(
    work: impl FnOnce(&IUIAutomation, &Action<'_>) -> Result<bool, DesktopError> + Send + 'static,
) -> Result<bool, DesktopError> {
    let issued = Arc::new(AtomicBool::new(false));
    let worker = issued.clone();
    let result = on_mta(ACTION_TIME_BUDGET, move |automation, expired| {
        work(
            automation,
            &Action {
                expired,
                issued: &worker,
            },
        )
    })
    .await;
    match result {
        Some(result) => result,
        // Race the worker for the right to dispatch. A timeout after dispatch
        // is indeterminate. A fallback click could repeat a non-idempotent action.
        None if issued.swap(true, Ordering::AcqRel) => Err(DesktopError::Backend(
            "UI Automation action was sent but could not be confirmed".into(),
        )),
        None => Ok(false),
    }
}

pub(super) async fn close_window(raw: usize, pid: u32) {
    let _ = run_action(move |automation, action| {
        let hwnd = HWND(raw as *mut _);
        let Ok(element) = (unsafe { automation.ElementFromHandle(hwnd) }) else {
            return Ok(false);
        };
        let Ok(pattern) = (unsafe {
            element.GetCurrentPatternAs::<IUIAutomationWindowPattern>(UIA_WindowPatternId)
        }) else {
            return Ok(false);
        };
        let mut current_pid = 0;
        unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId(
                hwnd.0,
                &mut current_pid,
            );
            if current_pid != pid
                || !windows_sys::Win32::UI::WindowsAndMessaging::GetPropW(
                    hwnd.0,
                    super::PILL_PROPERTY,
                )
                .is_null()
            {
                return Ok(false);
            }
        }
        Ok(action.dispatch(|| unsafe { pattern.Close() }))
    })
    .await;
}

struct ElementKey<'a> {
    process_id: u32,
    automation_id: &'a str,
    control_type: i32,
}

impl<'a> ElementKey<'a> {
    fn parse(target: &'a ElementActuation) -> Option<Self> {
        // som_elements does not escape colons in either string. Match the
        // known geometry and name suffix first, then split the ID from the right.
        let Rect {
            x,
            y,
            width,
            height,
        } = target.bounds;
        let suffix = format!(":{x}:{y}:{width}:{height}:{}", target.name);
        let (pid, rest) = target.uia_key.strip_suffix(&suffix)?.split_once(':')?;
        let (automation_id, control_type) = rest.rsplit_once(':')?;
        let process_id = pid.parse().ok()?;
        let control_type = control_type.parse().ok()?;
        (process_id != 0 && control_type > 0 && width > 0 && height > 0).then_some(Self {
            process_id,
            automation_id,
            control_type,
        })
    }
}

fn window_for_process<'a>(windows: &'a [probe::Window], pid: u32) -> Option<&'a probe::Window> {
    windows.iter().find(|window| window.process_id == pid)
}

fn candidate_matches_and_actuate(
    item: &IUIAutomationElement,
    window: &probe::Window,
    target: &ElementActuation,
    key: &ElementKey<'_>,
    action: &Action<'_>,
) -> Result<Option<bool>, DesktopError> {
    if unsafe { item.CurrentProcessId() }
        .ok()
        .and_then(|id| u32::try_from(id).ok())
        != Some(key.process_id)
        || unsafe { item.CurrentControlType() }
            .ok()
            .map(|value| value.0)
            != Some(key.control_type)
        || unsafe { item.CurrentBoundingRectangle() }
            .ok()
            .and_then(rect_from_raw)
            != Some(target.bounds)
    {
        return Ok(None);
    }
    if !can_actuate(item, key.process_id, &target.name)? {
        return Ok(None);
    }
    let (Ok(id), Ok(name)) = (unsafe { item.CurrentAutomationId() }, unsafe {
        item.CurrentName()
    }) else {
        return Ok(None);
    };
    let id = id.to_string();
    let name = name.to_string();
    let label = if name.trim().is_empty() { &id } else { &name };
    if id != key.automation_id || *label != target.name {
        return Ok(None);
    }
    // Recheck live window ownership and bounds right before invoking the pattern.
    if probe::owner_of(window.hwnd) != (key.process_id, window.root)
        || probe::start_time(key.process_id) != Some(window.process_start_time)
        || !unsafe { IsWindowVisible(window.hwnd) }.as_bool()
        || unsafe { IsIconic(window.hwnd) }.as_bool()
        || unsafe { item.CurrentBoundingRectangle() }
            .ok()
            .and_then(rect_from_raw)
            != Some(target.bounds)
        || !can_actuate(item, key.process_id, &target.name)?
    {
        return Ok(Some(false));
    }
    Ok(Some(actuate_pattern(
        item,
        target,
        key.control_type,
        action,
    )))
}

fn try_actuate_from_point(
    automation: &IUIAutomation,
    windows: &[probe::Window],
    target: &ElementActuation,
    key: &ElementKey<'_>,
    action: &Action<'_>,
) -> Result<Option<bool>, DesktopError> {
    if (action.expired)() {
        return Ok(None);
    }
    let center = POINT {
        x: target
            .bounds
            .x
            .saturating_add((target.bounds.width / 2) as i32),
        y: target
            .bounds
            .y
            .saturating_add((target.bounds.height / 2) as i32),
    };
    let Ok(mut current) = (unsafe { automation.ElementFromPoint(center) }) else {
        return Ok(None);
    };
    let walker = unsafe { automation.ControlViewWalker() }.ok();
    for depth in 0..=3 {
        if (action.expired)() {
            return Ok(None);
        }
        if let Ok(pid) = unsafe { current.CurrentProcessId() }.and_then(|id| {
            u32::try_from(id).map_err(|_| windows::core::Error::from(HRESULT(E_INVALIDARG)))
        }) && let Some(window) = window_for_process(windows, pid)
            && let Some(outcome) =
                candidate_matches_and_actuate(&current, window, target, key, action)?
        {
            return Ok(Some(outcome));
        }
        if depth == 3 {
            break;
        }
        let Some(walker) = walker.as_ref() else {
            break;
        };
        let Ok(parent) = (unsafe { walker.GetParentElement(&current) }) else {
            break;
        };
        current = parent;
    }
    Ok(None)
}

pub(super) async fn actuate_ui_element(target: ElementActuation) -> Result<bool, DesktopError> {
    run_action(move |automation, action| {
        let Some(key) = ElementKey::parse(&target) else {
            return Ok(false);
        };
        let Ok(windows) = probe::visible_windows(target.bounds) else {
            return Ok(false);
        };
        let matching_windows: Vec<_> = windows
            .into_iter()
            .filter(|window| window.process_id == key.process_id)
            .collect();
        for window in &matching_windows {
            if focus::window_process_name(window.root.0)
                .as_deref()
                .is_some_and(is_password_manager)
            {
                return Err(DesktopError::InvalidInput(
                    "refusing to actuate a password manager".into(),
                ));
            }
            if probe::target_exceeds_our_integrity(window.process_id) == Some(true) {
                return Err(DesktopError::ElevatedTarget(target.name.clone()));
            }
        }
        // O(1) hit-test avoids deep subtree walks on large Chromium/desktop trees.
        if let Some(outcome) =
            try_actuate_from_point(automation, &matching_windows, &target, &key, action)?
        {
            return Ok(outcome);
        }
        let Ok(condition) = (unsafe {
            automation.CreatePropertyCondition(
                UIA_ControlTypePropertyId,
                &VARIANT::from(key.control_type),
            )
        }) else {
            return Ok(false);
        };
        let cache = cache_request(automation, CACHED_PROPERTIES)?;
        for window in &matching_windows {
            if (action.expired)() {
                break;
            }
            let root = match unsafe { automation.ElementFromHandle(window.root) } {
                Ok(root) => root,
                Err(error)
                    if error.code().0 == E_ACCESSDENIED
                        && probe::target_exceeds_our_integrity(window.process_id) == Some(true) =>
                {
                    return Err(DesktopError::ElevatedTarget(target.name.clone()));
                }
                Err(_) => continue,
            };
            let candidates = match unsafe {
                root.FindAllBuildCache(TreeScope_Subtree, &condition, &cache)
            } {
                Ok(candidates) => candidates,
                Err(error)
                    if error.code().0 == E_ACCESSDENIED
                        && probe::target_exceeds_our_integrity(window.process_id) == Some(true) =>
                {
                    return Err(DesktopError::ElevatedTarget(target.name.clone()));
                }
                Err(_) => continue,
            };
            for ordinal in 0..unsafe { candidates.Length() }.unwrap_or(0) {
                if (action.expired)() {
                    return Ok(false);
                }
                let Ok(item) = (unsafe { candidates.GetElement(ordinal) }) else {
                    continue;
                };
                if unsafe { item.CachedProcessId() }
                    .ok()
                    .and_then(|id| u32::try_from(id).ok())
                    != Some(key.process_id)
                    || unsafe { item.CachedBoundingRectangle() }
                        .ok()
                        .and_then(rect_from_raw)
                        != Some(target.bounds)
                {
                    continue;
                }
                if let Some(outcome) =
                    candidate_matches_and_actuate(&item, window, &target, &key, action)?
                {
                    return Ok(outcome);
                }
            }
        }
        Ok(false)
    })
    .await
}

fn can_actuate(item: &IUIAutomationElement, pid: u32, label: &str) -> Result<bool, DesktopError> {
    // Do not even read identifying strings unless the provider can rule out
    // password input. A refusal must not trigger a visual typing fallback.
    match unsafe { item.CurrentIsPassword() } {
        Ok(value) if !value.as_bool() => {}
        Ok(_) => {
            return Err(DesktopError::InvalidInput(
                "refusing to actuate a password or unverified control".into(),
            ));
        }
        Err(error)
            if error.code().0 == E_ACCESSDENIED
                && probe::target_exceeds_our_integrity(pid) == Some(true) =>
        {
            return Err(DesktopError::ElevatedTarget(label.to_owned()));
        }
        Err(_) => {
            return Err(DesktopError::InvalidInput(
                "refusing to actuate a password or unverified control".into(),
            ));
        }
    }
    Ok(
        unsafe { item.CurrentIsEnabled() }.is_ok_and(|v| v.as_bool())
            && unsafe { item.CurrentIsOffscreen() }.is_ok_and(|v| !v.as_bool()),
    )
}

fn select_item(item: &IUIAutomationElement, action: &Action<'_>) -> bool {
    let Ok(pattern) = (unsafe {
        item.GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)
    }) else {
        return false;
    };
    action.dispatch(|| unsafe { pattern.Select() })
        && unsafe { pattern.CurrentIsSelected() }.is_ok_and(|value| value.as_bool())
}

fn actuate_pattern(
    item: &IUIAutomationElement,
    target: &ElementActuation,
    control_type: i32,
    action: &Action<'_>,
) -> bool {
    if let Some(text) = &target.text {
        let Ok(pattern) =
            (unsafe { item.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId) })
        else {
            return false;
        };
        let value = BSTR::from(text.as_str());
        return action.dispatch(|| unsafe { pattern.SetValue(&value) });
    }

    let role = target.role.as_str();
    if [
        UIA_TabItemControlTypeId.0,
        UIA_ListItemControlTypeId.0,
        UIA_TreeItemControlTypeId.0,
        UIA_RadioButtonControlTypeId.0,
    ]
    .contains(&control_type)
        || matches!(
            role,
            "tab"
                | "tabitem"
                | "tab_item"
                | "listitem"
                | "list_item"
                | "treeitem"
                | "tree_item"
                | "radio"
                | "radiobutton"
        )
    {
        return select_item(item, action);
    }

    let toggle =
        || unsafe { item.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId) };
    let prefer_toggle =
        control_type == UIA_CheckBoxControlTypeId.0 || matches!(role, "checkbox" | "switch");
    if prefer_toggle && let Ok(pattern) = toggle() {
        return action.dispatch(|| unsafe { pattern.Toggle() });
    }
    if let Ok(pattern) =
        unsafe { item.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId) }
    {
        return action.dispatch(|| unsafe { pattern.Invoke() });
    }
    if let Ok(pattern) = unsafe {
        item.GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId)
    } {
        if let Ok(state) = unsafe { pattern.CurrentExpandCollapseState() } {
            if state == ExpandCollapseState_Expanded {
                return action.dispatch(|| unsafe { pattern.Collapse() });
            }
            if state == ExpandCollapseState_Collapsed
                || state == ExpandCollapseState_PartiallyExpanded
            {
                return action.dispatch(|| unsafe { pattern.Expand() });
            }
        }
    }
    if !prefer_toggle && let Ok(pattern) = toggle() {
        return action.dispatch(|| unsafe { pattern.Toggle() });
    }
    select_item(item, action)
}

pub(super) async fn list_browser_tabs(
    raw_hwnd: usize,
) -> Result<Option<Vec<BrowserTabInfo>>, DesktopError> {
    let Ok(_lease) = InspectionLease::acquire(&BROWSER_TABS_BUSY) else {
        return Ok(None);
    };
    let tabs = on_mta(BROWSER_TABS_TIME_BUDGET, move |automation, expired| {
        let mut tabs = Vec::with_capacity(MAX_BROWSER_TABS);
        visit_browser_tabs(automation, raw_hwnd, expired, |index, title, item| {
            let selected = unsafe {
                item.GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(
                    UIA_SelectionItemPatternId,
                )
            }
            .and_then(|pattern| unsafe { pattern.CurrentIsSelected() })
            .is_ok_and(|selected| selected.as_bool());
            tabs.push(BrowserTabInfo {
                index,
                title,
                selected,
            });
            tabs.len() == MAX_BROWSER_TABS
        })
        .ok()?;
        Some(tabs)
    })
    .await;
    Ok(tabs.flatten())
}

fn tab_matches(index: Option<usize>, title: Option<&str>, ordinal: usize, name: &str) -> bool {
    if let Some(index) = index {
        return index == ordinal;
    }
    title.map(str::trim).is_some_and(|title| {
        !title.is_empty() && name.to_lowercase().contains(&title.to_lowercase())
    })
}

pub(super) async fn select_browser_tab(
    raw_hwnd: usize,
    index: Option<usize>,
    title: Option<&str>,
) -> Result<bool, DesktopError> {
    let title = title.map(str::to_owned);
    run_action(move |automation, action| {
        let pid = probe::owner_of(HWND(raw_hwnd as *mut _)).0;
        if pid != 0 && probe::target_exceeds_our_integrity(pid) == Some(true) {
            return Err(DesktopError::ElevatedTarget(
                title.unwrap_or_else(|| "browser tab".into()),
            ));
        }
        let mut selected = Ok(false);
        let _ = visit_browser_tabs(
            automation,
            raw_hwnd,
            action.expired,
            |ordinal, name, item| {
                if !tab_matches(index, title.as_deref(), ordinal, &name) {
                    return false;
                }
                let item_pid = unsafe { item.CurrentProcessId() }
                    .ok()
                    .and_then(|id| u32::try_from(id).ok())
                    .unwrap_or(pid);
                selected = can_actuate(item, item_pid, &name)
                    .map(|enabled| enabled && select_item(item, action));
                true
            },
        );
        selected
    })
    .await
}

/// Use exactly the same tab strip traversal for listing and selection. Stop
/// as soon as the visitor has its answer, while the live element is available.
fn visit_browser_tabs(
    automation: &IUIAutomation,
    raw_hwnd: usize,
    expired: &dyn Fn() -> bool,
    mut visit: impl FnMut(usize, String, &IUIAutomationElement) -> bool,
) -> Result<(), DesktopError> {
    use std::collections::VecDeque;

    const MAX_TAB_TREE_DEPTH: usize = 8;
    const MAX_TAB_VISITED: usize = 250;

    let hwnd = HWND(raw_hwnd as *mut _);
    if !unsafe { IsWindowVisible(hwnd) }.as_bool()
        || unsafe { IsIconic(hwnd) }.as_bool()
        || focus::is_window_cloaked(hwnd.0)
    {
        return Ok(());
    }
    let root = unsafe { automation.ElementFromHandle(hwnd) }
        .map_err(|error| DesktopError::Unavailable(format!("UI Automation window: {error}")))?;
    let control_condition = unsafe { automation.ControlViewCondition() }.map_err(|error| {
        DesktopError::Unavailable(format!("UI Automation control condition: {error}"))
    })?;
    let cache = cache_request(automation, BROWSER_TAB_PROPERTIES)?;
    let mut queue = VecDeque::from([(root, 0usize)]);
    let mut index = 0;
    let mut visited = 0usize;

    while let Some((node, depth)) = queue.pop_front() {
        if expired() || visited >= MAX_TAB_VISITED {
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
            if expired() || visited >= MAX_TAB_VISITED {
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
                index += 1;
                if visit(index, title.to_string(), &item) {
                    return Ok(());
                }
                continue;
            }
            if visible && depth < MAX_TAB_TREE_DEPTH {
                queue.push_back((item, depth + 1));
            }
        }
    }
    Ok(())
}

pub(super) fn is_password_manager(executable: &str) -> bool {
    let name = executable.to_ascii_lowercase();
    matches!(
        name.strip_suffix(".exe").unwrap_or(&name),
        "1password"
            | "1password 7"
            | "1password7"
            | "bitwarden"
            | "keepass"
            | "keepassxc"
            | "lastpass"
            | "dashlane"
            | "proton pass"
            | "protonpass"
            | "proton-pass"
            | "credentialuibroker"
    )
}

fn explicit_target_window(target: Option<(u32, u64)>, window: &probe::Window) -> bool {
    target == Some((window.process_id, window.process_start_time))
}

fn target_password_access_denied(window: &probe::Window) -> DesktopError {
    let name = focus::window_process_name(window.root.0)
        .unwrap_or_else(|| format!("process {}", window.process_id));
    if probe::target_exceeds_our_integrity(window.process_id) == Some(true) {
        DesktopError::ElevatedTarget(name)
    } else {
        DesktopError::Unavailable(format!(
            "UI Automation denied password inspection for target {name}"
        ))
    }
}

fn inspect_on_worker(
    bounds: Rect,
    include_tree: bool,
    target: Option<(u32, u64)>,
) -> Result<(Vec<UiElement>, Vec<RedactedRegion>), DesktopError> {
    let _apartment = Apartment::enter()?;
    let _pixels =
        PhysicalPixels::enter().map_err(|error| DesktopError::Unavailable(error.to_string()))?;
    let automation = automation()?;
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
    let mut tree_deadline = None;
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
        // A vault can render secrets as ordinary labels, images, or custom
        // controls. Cover its entire window before asking UIA for any strings.
        if focus::window_process_name(window.root.0)
            .as_deref()
            .is_some_and(is_password_manager)
        {
            regions.push(redaction(
                window.bounds,
                RedactionReason::UiaPassword,
                Some(window.process_id),
                None,
            ));
            continue;
        }
        let is_target = explicit_target_window(target, &window);
        let root =
            match unsafe { automation.ElementFromHandleBuildCache(window.root, &password_cache) } {
                Ok(root) => Some(root),
                Err(error) if error.code().0 == E_ACCESSDENIED && is_target => {
                    return Err(target_password_access_denied(&window));
                }
                Err(_) => {
                    // If a background provider is inaccessible, protect its pixels
                    // but let the rest of desktop observation continue.
                    regions.push(redaction(
                        window.bounds,
                        RedactionReason::UiaPassword,
                        Some(window.process_id),
                        None,
                    ));
                    None
                }
            };

        let mut password_inspected = false;
        if let Some(root) = &root {
            match find_password_regions(
                &password_condition,
                &password_cache,
                root,
                bounds,
                window.process_id,
            ) {
                Ok(mut found) => {
                    regions.append(&mut found);
                    password_inspected = true;
                }
                Err(error) if error.code().0 == E_ACCESSDENIED && is_target => {
                    return Err(target_password_access_denied(&window));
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

        let include_window_tree = include_tree
            && password_inspected
            && tree_deadline.is_none_or(|end| Instant::now() < end)
            && (target.is_some() || window.hwnd == foreground || window.root == foreground);
        if include_window_tree {
            let tree_cache = tree_cache
                .as_ref()
                .expect("tree cache initialized when include_tree is set");
            let mut count = 0usize;
            let tree_deadline =
                *tree_deadline.get_or_insert_with(|| Instant::now() + TREE_TIME_BUDGET);
            let tree_root =
                unsafe { automation.ElementFromHandleBuildCache(window.root, tree_cache) };
            if let Ok(tree_root) = tree_root {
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
                    // Password inspection already succeeded above. A later
                    // control-tree failure must not erase otherwise visible
                    // pixels or replace the tree with a privacy redaction.
                    Err(_) => {}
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
    fn som_key_preserves_colons_and_rejects_inconsistent_geometry_or_labels() {
        let mut target = ElementActuation {
            uia_key: "42:form:button:50000:-150:-20:160:25:Save: copy".into(),
            bounds: Rect {
                x: -150,
                y: -20,
                width: 160,
                height: 25,
            },
            role: "button".into(),
            name: "Save: copy".into(),
            text: None,
        };
        let key = ElementKey::parse(&target).unwrap();
        assert_eq!(key.process_id, 42);
        assert_eq!(key.automation_id, "form:button");
        assert_eq!(key.control_type, UIA_ButtonControlTypeId.0);
        for invalid in [
            "",
            "0::50000:-150:-20:160:25:Save: copy",
            "42::50000:-149:-20:160:25:Save: copy",
            "42::50000:-150:-20:160:25:Save",
            "42:other:value:-150:-20:160:25:Save: copy",
        ] {
            target.uia_key = invalid.into();
            assert!(ElementKey::parse(&target).is_none());
        }
        target.uia_key = "42::50000:-150:-20:160:25:".into();
        target.name.clear();
        assert_eq!(ElementKey::parse(&target).unwrap().automation_id, "");
    }

    #[test]
    fn password_managers_are_identified_by_executable_name() {
        for executable in [
            "1Password.exe",
            "Bitwarden.EXE",
            "KeePass.exe",
            "KeePassXC.exe",
            "lastpass.exe",
            "Dashlane.exe",
            "Proton Pass.exe",
            "ProtonPass.exe",
            "CredentialUIBroker.exe",
        ] {
            assert!(is_password_manager(executable), "{executable}");
        }
        for other in [
            "opera.exe",
            "notepad.exe",
            "NotKeePass.exe",
            "Proton VPN.exe",
        ] {
            assert!(!is_password_manager(other), "{other}");
        }
    }

    #[test]
    fn tab_selection_is_one_based_or_by_nonempty_case_insensitive_substring() {
        assert!(tab_matches(Some(2), None, 2, "Second"));
        assert!(!tab_matches(Some(1), None, 2, "Second"));
        assert!(!tab_matches(Some(0), None, 1, "First"));
        assert!(tab_matches(None, Some("  AÇÃo "), 1, "Documentação"));
        assert!(!tab_matches(None, Some("   "), 1, "First"));
        assert!(!tab_matches(None, None, 1, "First"));
    }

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
    fn password_scan_access_denial_is_fatal_only_for_the_explicit_target() {
        let window = probe::Window {
            hwnd: probe::hwnd_from_raw(0x1234),
            root: probe::hwnd_from_raw(0x1234),
            process_id: 42,
            process_start_time: 55,
            bounds: Rect {
                x: 0,
                y: 0,
                width: 1,
                height: 1,
            },
        };
        assert!(explicit_target_window(Some((42, 55)), &window));
        assert!(!explicit_target_window(None, &window));
        assert!(!explicit_target_window(Some((99, 55)), &window));
    }

    #[test]
    fn timed_out_inspection_does_not_consume_the_callers_worker_slot() {
        static TEST_WORKERS: AtomicUsize = AtomicUsize::new(0);
        let (release, wait) = mpsc::sync_channel::<()>(1);
        let (done, finished) = mpsc::sync_channel(1);
        let result = run_inspection(&TEST_WORKERS, Duration::from_millis(20), move || {
            wait.recv().unwrap();
            done.send(()).unwrap();
            Ok(())
        });
        assert!(matches!(
            result,
            Err(DesktopError::Unavailable(message)) if message.contains("timed out")
        ));
        assert_eq!(TEST_WORKERS.load(Ordering::Acquire), 1);
        let next = run_inspection(&TEST_WORKERS, Duration::from_secs(1), || Ok(42))
            .expect("a second worker should remain available after cancellation");
        assert_eq!(next, 42);
        assert_eq!(TEST_WORKERS.load(Ordering::Acquire), 1);
        release.send(()).unwrap();
        finished.recv_timeout(Duration::from_secs(2)).unwrap();
        let deadline = Instant::now() + Duration::from_secs(1);
        while TEST_WORKERS.load(Ordering::Acquire) != 0 && Instant::now() < deadline {
            thread::yield_now();
        }
        assert_eq!(TEST_WORKERS.load(Ordering::Acquire), 0);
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

    #[tokio::test]
    async fn native_value_pattern_edits_only_the_matching_non_password_field() {
        use std::ptr::{null, null_mut};
        use windows::Win32::System::Threading::GetCurrentThreadId;
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, DispatchMessageW, ES_PASSWORD, GetMessageW,
            GetWindowTextLengthW, GetWindowTextW, LWA_ALPHA, MSG, PostThreadMessageW,
            SetLayeredWindowAttributes, TranslateMessage, WM_QUIT, WS_CHILD, WS_EX_LAYERED,
            WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT, WS_POPUP, WS_VISIBLE,
        };
        use windows_sys::core::w;

        // Host the dialog on its own Win32 message thread so cross-thread UIA
        // COM queries never starve behind the async executor.
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        let ui_thread = thread::spawn(move || {
            let _pixels = PhysicalPixels::enter().unwrap();
            let dialog = unsafe {
                CreateWindowExW(
                    WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
                    w!("#32770"),
                    null(),
                    WS_POPUP | WS_VISIBLE,
                    10,
                    10,
                    180,
                    80,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null(),
                )
            };
            assert!(!dialog.is_null());
            unsafe { SetLayeredWindowAttributes(dialog, 0, 0, LWA_ALPHA) };
            let create_edit = |id: usize, y, style| unsafe {
                CreateWindowExW(
                    0,
                    w!("EDIT"),
                    null(),
                    WS_CHILD | WS_VISIBLE | style,
                    10,
                    y,
                    140,
                    24,
                    dialog,
                    id as *mut _,
                    null_mut(),
                    null(),
                )
            };
            let plain = create_edit(101, 5, 0);
            let password = create_edit(102, 40, ES_PASSWORD as u32);
            let tid = unsafe { GetCurrentThreadId() };
            ready_tx
                .send((tid, dialog as usize, plain as usize, password as usize))
                .unwrap();
            let mut msg = MSG::default();
            while unsafe { GetMessageW(&mut msg, null_mut(), 0, 0) } > 0 {
                unsafe {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            unsafe { DestroyWindow(dialog) };
        });

        let (tid, _dialog, plain, password) =
            ready_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let run = |hwnd: usize, id: u32| async move {
            let bounds = probe::window_rect(HWND(hwnd as *mut _)).unwrap();
            let target = ElementActuation {
                uia_key: format!(
                    "{}:{id}:50004:{}:{}:{}:{}:{id}",
                    std::process::id(),
                    bounds.x,
                    bounds.y,
                    bounds.width,
                    bounds.height
                ),
                bounds,
                role: "edit".into(),
                name: id.to_string(),
                text: Some("Example".into()),
            };
            actuate_ui_element(target).await
        };
        let mismatched = run(plain, 999).await;
        let changed = run(plain, 101).await;
        let refused = run(password, 102).await;
        let mut text = [0u16; 32];
        let length =
            unsafe { GetWindowTextW(plain as *mut _, text.as_mut_ptr(), text.len() as i32) };
        let password_length = unsafe { GetWindowTextLengthW(password as *mut _) };
        unsafe { PostThreadMessageW(tid, WM_QUIT, 0, 0) };
        ui_thread.join().unwrap();
        assert!(!mismatched.unwrap());
        assert!(changed.unwrap());
        assert_eq!(
            String::from_utf16_lossy(&text[..length as usize]),
            "Example"
        );
        assert!(matches!(refused, Err(DesktopError::InvalidInput(_))));
        assert_eq!(password_length, 0);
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
