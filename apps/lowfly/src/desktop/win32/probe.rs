//! Process instance and visible window ownership probes for Win32 capture/UIA.

use std::ffi::c_void;

use windows::{
    Win32::{
        Foundation::{CloseHandle, FILETIME, HANDLE, HWND, LPARAM, RECT, WAIT_TIMEOUT},
        System::Threading::{
            GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
            WaitForSingleObject,
        },
        UI::WindowsAndMessaging::{
            EnumChildWindows, EnumWindows, GetClassNameW, GetWindowRect, GetWindowThreadProcessId,
            IsWindowVisible,
        },
    },
    core::BOOL,
};

use crate::desktop::Rect;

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

struct Process(HANDLE);

impl Drop for Process {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

fn open(pid: u32) -> Option<Process> {
    if pid == 0 {
        return None;
    }
    unsafe {
        OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
            false,
            pid,
        )
    }
    .ok()
    .map(Process)
}

/// Process creation time (FILETIME ticks) for a live process instance.
pub(crate) fn start_time(pid: u32) -> Option<u64> {
    let process = open(pid)?;
    if unsafe { WaitForSingleObject(process.0, 0) } != WAIT_TIMEOUT {
        return None;
    }
    let (mut created, mut exited, mut kernel, mut user) = (
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
    );
    unsafe { GetProcessTimes(process.0, &mut created, &mut exited, &mut kernel, &mut user) }
        .ok()?;
    let value = (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime);
    (value != 0).then_some(value)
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
    root: HWND,
    pid: u32,
}

unsafe extern "system" fn find_core_window(hwnd: HWND, data: LPARAM) -> BOOL {
    let search = unsafe { &mut *(data.0 as *mut CoreWindowSearch) };
    let class = class_name(hwnd);
    if class == "Windows.UI.Core.CoreWindow" || class == "CoreWindow" {
        let pid = pid_of(hwnd);
        if pid != 0 {
            search.root = hwnd;
            search.pid = pid;
            return BOOL(0);
        }
    }
    BOOL(1)
}

/// Resolve ApplicationFrameWindow to its app-owned CoreWindow child. The
/// caller rechecks this relation after capture because HWND ownership can move.
pub(crate) fn owner_of(hwnd: HWND) -> (u32, HWND) {
    let host_pid = pid_of(hwnd);
    if class_name(hwnd) != "ApplicationFrameWindow" {
        return (host_pid, hwnd);
    }
    let mut search = CoreWindowSearch {
        root: hwnd,
        pid: host_pid,
    };
    unsafe {
        let _ = EnumChildWindows(
            Some(hwnd),
            Some(find_core_window),
            LPARAM((&mut search as *mut CoreWindowSearch) as isize),
        );
    }
    if search.root == hwnd {
        (host_pid, hwnd)
    } else {
        (search.pid, search.root)
    }
}

struct WindowCollector(Vec<HWND>);

unsafe extern "system" fn collect_window(hwnd: HWND, data: LPARAM) -> BOOL {
    unsafe { &mut *(data.0 as *mut WindowCollector) }
        .0
        .push(hwnd);
    BOOL(1)
}

/// Visible top-level windows in z-order, topmost first. Bounds are in physical
/// virtual desktop coordinates because callers enter PhysicalPixels first.
pub(crate) fn visible_windows() -> Vec<Window> {
    let mut collector = WindowCollector(Vec::new());
    if unsafe {
        EnumWindows(
            Some(collect_window),
            LPARAM((&mut collector as *mut WindowCollector) as isize),
        )
    }
    .is_err()
    {
        return Vec::new();
    }
    collector
        .0
        .into_iter()
        .filter_map(|hwnd| {
            if !unsafe { IsWindowVisible(hwnd) }.as_bool() {
                return None;
            }
            let mut raw = RECT::default();
            if !unsafe { GetWindowRect(hwnd, &mut raw) }.is_ok() {
                return None;
            }
            let width = raw.right - raw.left;
            let height = raw.bottom - raw.top;
            if width <= 0 || height <= 0 {
                return None;
            }
            let (process_id, root) = owner_of(hwnd);
            if class_name(hwnd) == "ApplicationFrameWindow" && root == hwnd {
                return None;
            }
            let process_start_time = start_time(process_id)?;
            Some(Window {
                hwnd,
                root,
                process_id,
                process_start_time,
                bounds: Rect {
                    x: raw.left,
                    y: raw.top,
                    width: width as u32,
                    height: height as u32,
                },
            })
        })
        .collect()
}

pub(crate) fn hwnd_from_raw(raw: isize) -> HWND {
    HWND(raw as *mut c_void)
}

#[allow(dead_code)]
pub(crate) fn window_rect(hwnd: HWND) -> Option<Rect> {
    let mut raw = RECT::default();
    if unsafe { GetWindowRect(hwnd, &mut raw) }.is_err() {
        return None;
    }
    let width = raw.right - raw.left;
    let height = raw.bottom - raw.top;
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
}
