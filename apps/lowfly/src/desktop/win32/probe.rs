//! Process instance and visible window ownership probes for Win32 capture/UIA.

use std::{ffi::c_void, mem::size_of};

use windows::{
    Win32::{
        Foundation::{
            CloseHandle, FILETIME, HANDLE, HWND, LPARAM, RECT, STILL_ACTIVE, WAIT_TIMEOUT,
        },
        Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute},
        Security::{
            GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TOKEN_ELEVATION,
            TOKEN_MANDATORY_LABEL, TOKEN_QUERY, TokenElevation, TokenIntegrityLevel,
        },
        System::Threading::{
            GetCurrentProcess, GetExitCodeProcess, GetProcessTimes, OpenProcess, OpenProcessToken,
            PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, WaitForSingleObject,
        },
        UI::WindowsAndMessaging::{
            EnumChildWindows, EnumWindows, GetClassNameW, GetPropW, GetWindowRect,
            GetWindowThreadProcessId, IsIconic, IsWindowVisible,
        },
    },
    core::{BOOL, PCWSTR},
};

use super::PILL_PROPERTY;
use crate::desktop::{DesktopError, Rect, capture_plan, win32::registered_hud_windows};

#[derive(Clone, Copy, Debug)]
pub(crate) struct Window {
    /// Top-level window used for visibility and bounds checks.
    pub hwnd: HWND,
    /// UIA and capture root. For UWP this is the verified CoreWindow child.
    pub root: HWND,
    pub process_id: u32,
    pub process_start_time: u64,
    pub bounds: Rect,
}

struct Process {
    handle: HANDLE,
    can_synchronize: bool,
}

impl Drop for Process {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.handle) };
    }
}

fn open(pid: u32) -> Option<Process> {
    if pid == 0 {
        return None;
    }
    match unsafe {
        OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
            false,
            pid,
        )
    } {
        Ok(handle) => Some(Process {
            handle,
            can_synchronize: true,
        }),
        Err(_) => unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }
            .ok()
            .map(|handle| Process {
                handle,
                can_synchronize: false,
            }),
    }
}

/// Process creation time (FILETIME ticks) for a live process instance.
pub(crate) fn start_time(pid: u32) -> Option<u64> {
    let process = open(pid)?;
    if process.can_synchronize {
        if unsafe { WaitForSingleObject(process.handle, 0) } != WAIT_TIMEOUT {
            return None;
        }
    } else {
        let mut exit_code = 0;
        unsafe { GetExitCodeProcess(process.handle, &mut exit_code) }.ok()?;
        if exit_code != STILL_ACTIVE.0 as u32 {
            return None;
        }
    }
    let (mut created, mut exited, mut kernel, mut user) = (
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
    );
    unsafe {
        GetProcessTimes(
            process.handle,
            &mut created,
            &mut exited,
            &mut kernel,
            &mut user,
        )
    }
    .ok()?;
    let value = (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime);
    (value != 0).then_some(value)
}

struct OwnedHandle(HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

fn token_for_process(process: HANDLE) -> Option<OwnedHandle> {
    let mut token = HANDLE::default();
    unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) }.ok()?;
    (!token.is_invalid()).then_some(OwnedHandle(token))
}

fn token_integrity_rid(token: HANDLE) -> Option<u32> {
    let mut required = 0u32;
    let _ = unsafe { GetTokenInformation(token, TokenIntegrityLevel, None, 0, &mut required) };
    if (required as usize) < size_of::<TOKEN_MANDATORY_LABEL>() {
        return None;
    }
    let word_count = (required as usize).div_ceil(size_of::<usize>());
    let mut buffer = vec![0usize; word_count];
    let buffer_len = u32::try_from(buffer.len().checked_mul(size_of::<usize>())?).ok()?;
    let mut returned = 0u32;
    unsafe {
        GetTokenInformation(
            token,
            TokenIntegrityLevel,
            Some(buffer.as_mut_ptr().cast()),
            buffer_len,
            &mut returned,
        )
    }
    .ok()?;
    let label = unsafe { &*buffer.as_ptr().cast::<TOKEN_MANDATORY_LABEL>() };
    let sid = label.Label.Sid;
    if sid.0.is_null() {
        return None;
    }
    let count = unsafe { GetSidSubAuthorityCount(sid) };
    if count.is_null() || unsafe { *count } == 0 {
        return None;
    }
    let rid = unsafe { GetSidSubAuthority(sid, u32::from(*count) - 1) };
    (!rid.is_null()).then(|| unsafe { *rid })
}

fn token_is_elevated(token: HANDLE) -> Option<bool> {
    let mut elevation = TOKEN_ELEVATION::default();
    let mut returned = 0u32;
    unsafe {
        GetTokenInformation(
            token,
            TokenElevation,
            Some((&mut elevation as *mut TOKEN_ELEVATION).cast()),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut returned,
        )
    }
    .ok()
    .map(|()| elevation.TokenIsElevated != 0)
}

fn integrity_exceeds(
    target_rid: Option<u32>,
    current_rid: Option<u32>,
    target_elevated: Option<bool>,
    current_elevated: Option<bool>,
) -> Option<bool> {
    match (target_rid, current_rid) {
        (Some(target), Some(current)) => Some(target > current),
        _ => Some(target_elevated? && !current_elevated?),
    }
}

/// Whether `pid` runs at a higher mandatory integrity level than this process.
/// TokenElevation is used as a fallback on systems where integrity information
/// cannot be queried from one of the process tokens.
pub(crate) fn target_exceeds_our_integrity(pid: u32) -> Option<bool> {
    if pid == 0 {
        return None;
    }
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
    let _process = OwnedHandle(process);
    let target_token = token_for_process(process)?;
    let current_token = token_for_process(unsafe { GetCurrentProcess() })?;
    integrity_exceeds(
        token_integrity_rid(target_token.0),
        token_integrity_rid(current_token.0),
        token_is_elevated(target_token.0),
        token_is_elevated(current_token.0),
    )
}

fn class_name(hwnd: HWND) -> String {
    let mut buffer = [0u16; 256];
    let length = unsafe { GetClassNameW(hwnd, &mut buffer) };
    String::from_utf16_lossy(&buffer[..length.max(0) as usize])
}

fn pid_of(hwnd: HWND) -> u32 {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    pid
}

struct CoreWindowSearch {
    owner: Option<(u32, HWND)>,
}

unsafe extern "system" fn find_core_window(hwnd: HWND, data: LPARAM) -> BOOL {
    let search = unsafe { &mut *(data.0 as *mut CoreWindowSearch) };
    let class = class_name(hwnd);
    if class == "Windows.UI.Core.CoreWindow" || class == "CoreWindow" {
        let pid = pid_of(hwnd);
        if pid != 0 {
            search.owner = Some((pid, hwnd));
            return BOOL(0);
        }
    }
    BOOL(1)
}

/// Resolve ApplicationFrameWindow to its app-owned CoreWindow child. The
/// caller rechecks this relation after capture because HWND ownership can move.
pub(crate) fn owner_of(hwnd: HWND) -> (u32, HWND) {
    let host_pid = pid_of(hwnd);
    let class = class_name(hwnd);
    if class != "ApplicationFrameWindow" {
        return (host_pid, hwnd);
    }
    let mut search = CoreWindowSearch { owner: None };
    unsafe {
        let _ = EnumChildWindows(
            Some(hwnd),
            Some(find_core_window),
            LPARAM((&mut search as *mut CoreWindowSearch) as isize),
        );
    }
    resolve_window_owner(&class, host_pid, hwnd, search.owner)
}

fn resolve_window_owner(
    class: &str,
    host_pid: u32,
    hwnd: HWND,
    core_window: Option<(u32, HWND)>,
) -> (u32, HWND) {
    if class == "ApplicationFrameWindow"
        && let Some((pid, root)) = core_window
        && pid != 0
    {
        return (pid, root);
    }
    (host_pid, hwnd)
}

struct WindowCollector(Vec<HWND>);

unsafe extern "system" fn collect_window(hwnd: HWND, data: LPARAM) -> BOOL {
    unsafe { &mut *(data.0 as *mut WindowCollector) }
        .0
        .push(hwnd);
    BOOL(1)
}

fn required_start_time(pid: u32, start: Option<u64>) -> Result<u64, DesktopError> {
    start.ok_or_else(|| {
        DesktopError::Unavailable(format!(
            "cannot inspect the process instance for visible window (pid {pid})"
        ))
    })
}

/// Visible overlapping windows in z-order, topmost first. Do not silently
/// omit a window whose geometry or process identity cannot be established.
/// Callers enter PhysicalPixels before collecting virtual desktop bounds.
pub(crate) fn visible_windows(capture: Rect) -> Result<Vec<Window>, DesktopError> {
    let hud_windows = registered_hud_windows()?;
    visible_windows_with_hud_windows(capture, hud_windows.as_slice())
}

pub(crate) fn visible_windows_with_hud_windows(
    capture: Rect,
    hud_windows: &[isize],
) -> Result<Vec<Window>, DesktopError> {
    let mut collector = WindowCollector(Vec::new());
    unsafe {
        EnumWindows(
            Some(collect_window),
            LPARAM((&mut collector as *mut WindowCollector) as isize),
        )
    }
    .map_err(|error| DesktopError::Unavailable(format!("EnumWindows: {error}")))?;
    let mut windows = Vec::new();
    for hwnd in collector.0 {
        let visible = unsafe { IsWindowVisible(hwnd) }.as_bool();
        let iconic = unsafe { IsIconic(hwnd) }.as_bool();
        let cloaked = is_window_cloaked(hwnd);
        let has_pill_property = !unsafe { GetPropW(hwnd, PCWSTR(PILL_PROPERTY)) }.0.is_null();
        let registered_hud = hud_windows.contains(&(hwnd.0 as isize));
        if !include_window(visible, iconic, cloaked, has_pill_property, registered_hud) {
            continue;
        }
        let mut raw = RECT::default();
        unsafe { GetWindowRect(hwnd, &mut raw) }.map_err(|error| {
            DesktopError::Unavailable(format!("visible window bounds unavailable: {error}"))
        })?;
        let width = i64::from(raw.right) - i64::from(raw.left);
        let height = i64::from(raw.bottom) - i64::from(raw.top);
        if width == 0 || height == 0 {
            continue;
        }
        let bounds = Rect {
            x: raw.left,
            y: raw.top,
            width: u32::try_from(width).map_err(|_| {
                DesktopError::Unavailable("visible window has invalid bounds".into())
            })?,
            height: u32::try_from(height).map_err(|_| {
                DesktopError::Unavailable("visible window has invalid bounds".into())
            })?,
        };
        if capture_plan::project_rect(bounds, capture, (capture.width, capture.height)).is_none() {
            continue;
        }
        let (process_id, root) = owner_of(hwnd);
        let process_start_time = required_start_time(process_id, start_time(process_id))?;
        windows.push(Window {
            hwnd,
            root,
            process_id,
            process_start_time,
            bounds,
        });
    }
    Ok(windows)
}

fn is_window_cloaked(hwnd: HWND) -> bool {
    let mut cloaked = 0u32;
    let result = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&raw mut cloaked).cast(),
            std::mem::size_of::<u32>() as u32,
        )
    };
    result.is_ok() && cloaked != 0
}

fn include_window(
    visible: bool,
    iconic: bool,
    cloaked: bool,
    has_pill_property: bool,
    registered_hud: bool,
) -> bool {
    visible && !iconic && !cloaked && !has_pill_property && !registered_hud
}

pub(crate) fn hwnd_from_raw(raw: isize) -> HWND {
    HWND(raw as *mut c_void)
}

pub(crate) fn window_rect(hwnd: HWND) -> Option<Rect> {
    let mut raw = RECT::default();
    if unsafe { GetWindowRect(hwnd, &mut raw) }.is_err() {
        return None;
    }
    let width = i64::from(raw.right) - i64::from(raw.left);
    let height = i64::from(raw.bottom) - i64::from(raw.top);
    (width > 0 && height > 0).then_some(Rect {
        x: raw.left,
        y: raw.top,
        width: width as u32,
        height: height as u32,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn current_process_has_a_stable_start_time_and_zero_pid_is_rejected() {
        let pid = std::process::id();
        let first = start_time(pid).expect("current process should be queryable");
        assert_eq!(start_time(pid), Some(first));
        assert_eq!(start_time(0), None);
    }

    #[test]
    fn current_process_is_not_above_its_own_integrity_level() {
        assert_eq!(target_exceeds_our_integrity(0), None);
        assert_eq!(
            target_exceeds_our_integrity(std::process::id()),
            Some(false)
        );
        assert_eq!(
            integrity_exceeds(Some(0x3000), Some(0x2000), None, None),
            Some(true)
        );
        assert_eq!(
            integrity_exceeds(Some(0x2000), Some(0x2000), None, None),
            Some(false)
        );
        assert_eq!(
            integrity_exceeds(None, Some(0x2000), Some(true), Some(false)),
            Some(true)
        );
        assert_eq!(
            integrity_exceeds(None, None, Some(true), Some(true)),
            Some(false)
        );
    }

    #[test]
    fn inaccessible_window_process_identity_is_an_error() {
        assert_eq!(required_start_time(42, Some(123)).unwrap(), 123);
        assert!(matches!(
            required_start_time(42, None),
            Err(DesktopError::Unavailable(message)) if message.contains("visible window")
        ));
    }

    #[test]
    fn skips_hidden_minimized_cloaked_and_hud_windows_and_keeps_unresolved_frame_host() {
        assert!(include_window(true, false, false, false, false));
        assert!(!include_window(false, false, false, false, false));
        assert!(!include_window(true, true, false, false, false));
        assert!(!include_window(true, false, true, false, false));
        assert!(!include_window(true, false, false, true, false));
        assert!(!include_window(true, false, false, false, true));

        let frame = hwnd_from_raw(0x1234);
        let store_app_pid = 55;
        let (owner_pid, root) = resolve_window_owner("ApplicationFrameWindow", 42, frame, None);
        assert_eq!((owner_pid, root), (42, frame));
        assert_ne!(owner_pid, store_app_pid);
        assert_eq!(required_start_time(owner_pid, Some(123)).unwrap(), 123);

        let core_window = hwnd_from_raw(0x5678);
        assert_eq!(
            resolve_window_owner(
                "ApplicationFrameWindow",
                42,
                frame,
                Some((store_app_pid, core_window))
            ),
            (store_app_pid, core_window)
        );
        assert_eq!(
            resolve_window_owner(
                "OrdinaryWindow",
                42,
                frame,
                Some((store_app_pid, core_window))
            ),
            (42, frame)
        );
    }
}
