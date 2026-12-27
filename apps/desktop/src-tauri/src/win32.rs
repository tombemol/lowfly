//! Thin helpers over the Win32 calls the shell needs.
use windows::{
    Win32::{
        Foundation::{CloseHandle, HANDLE, HWND, POINT, RECT},
        Graphics::Gdi::{
            GetMonitorInfoW, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY, MONITORINFO,
            MonitorFromPoint, MonitorFromWindow,
        },
        Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation},
        System::{
            Registry::{
                HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_SET_VALUE, REG_SZ, RRF_RT_REG_SZ, RegCloseKey,
                RegDeleteValueW, RegGetValueW, RegOpenKeyExW, RegSetValueExW,
            },
            SystemInformation::GetLocalTime,
            Threading::{
                AttachThreadInput, GetCurrentProcess, GetCurrentProcessId, GetCurrentThreadId, OpenProcess,
                OpenProcessToken, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
            },
        },
        UI::{
            HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
            Input::KeyboardAndMouse::SetFocus,
            Shell::{QUNS_RUNNING_D3D_FULL_SCREEN, SHQueryUserNotificationState, ShellExecuteW},
            WindowsAndMessaging::{
                BringWindowToTop, GetForegroundWindow, GetWindowTextW, GetWindowThreadProcessId, SW_SHOWNORMAL,
                SetForegroundWindow,
            },
        },
    },
    core::{HSTRING, PCWSTR, PWSTR, w},
};

use crate::hotkey::Front;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MonitorBox {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub work: (i32, i32, i32, i32),
    pub scale: f64,
}

fn describe(monitor: HMONITOR) -> Option<MonitorBox> {
    let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    let (mut dx, mut dy) = (96u32, 96u32);
    unsafe {
        if !GetMonitorInfoW(monitor, &mut info).as_bool() {
            return None;
        }
        let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
    }
    let RECT { left, top, right, bottom } = info.rcMonitor;
    let work = info.rcWork;
    Some(MonitorBox {
        x: left,
        y: top,
        width: right - left,
        height: bottom - top,
        work: (work.left, work.top, work.right, work.bottom),
        scale: f64::from(dx) / 96.0,
    })
}

pub fn primary_monitor() -> Option<MonitorBox> {
    describe(unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) })
}

pub fn monitor_of_foreground() -> Option<MonitorBox> {
    let hwnd = unsafe { GetForegroundWindow() };
    if hwnd.is_invalid() {
        return primary_monitor();
    }
    describe(unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) })
}

#[cfg_attr(not(feature = "native"), allow(dead_code))]
pub fn monitor_at(x: i32, y: i32) -> Option<MonitorBox> {
    describe(unsafe { MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST) })
}

/// Brings a window forward without synthetic input, which the guard would take for the user.
pub fn activate(hwnd: HWND) -> bool {
    unsafe {
        let current = GetForegroundWindow();
        if current == hwnd {
            let _ = SetFocus(Some(hwnd));
            return true;
        }
        let me = GetCurrentThreadId();
        let other = GetWindowThreadProcessId(current, None);
        let attached = other != 0 && other != me && AttachThreadInput(me, other, true).as_bool();
        let _ = BringWindowToTop(hwnd);
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(Some(hwnd));
        if attached {
            let _ = AttachThreadInput(me, other, false);
        }
        GetForegroundWindow() == hwnd
    }
}

/// The window in front, for the rule that keeps the shortcut out of games. None for no window or our own.
/// Only cheap calls that cannot wait on the other program.
pub fn front() -> Option<Front> {
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.is_invalid() {
            return None;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 || pid == GetCurrentProcessId() {
            return None;
        }
        let mut exe = String::new();
        // Limited rights are enough for the path, also when the other program runs as administrator.
        if let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
            let mut buffer = [0u16; 1024];
            let mut len = buffer.len() as u32;
            if QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, PWSTR(buffer.as_mut_ptr()), &mut len).is_ok() {
                exe = String::from_utf16_lossy(&buffer[..(len as usize).min(buffer.len())]);
            }
            let _ = CloseHandle(process);
        }
        let mut text = [0u16; 256];
        let len = GetWindowTextW(hwnd, &mut text).clamp(0, text.len() as i32) as usize;
        let title = String::from_utf16_lossy(&text[..len]);
        let exclusive = SHQueryUserNotificationState().is_ok_and(|state| state == QUNS_RUNNING_D3D_FULL_SCREEN);
        Some(Front { exe, title, exclusive })
    }
}

pub fn is_elevated() -> bool {
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut elevation = TOKEN_ELEVATION::default();
        let mut len = 0u32;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            Some((&raw mut elevation).cast()),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut len,
        );
        let _ = CloseHandle(token);
        ok.is_ok() && elevation.TokenIsElevated != 0
    }
}

fn read_string(root: HKEY, key: PCWSTR, name: PCWSTR) -> Option<String> {
    let mut buffer = [0u16; 256];
    let mut size = size_of_val(&buffer) as u32;
    let status = unsafe {
        RegGetValueW(root, key, name, RRF_RT_REG_SZ, None, Some(buffer.as_mut_ptr().cast()), Some(&mut size))
    };
    status.is_ok().then(|| String::from_utf16_lossy(&buffer[..(size as usize / 2).saturating_sub(1)]))
}

pub fn os_name() -> String {
    let key = w!(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion");
    let build = read_string(HKEY_LOCAL_MACHINE, key, w!("CurrentBuildNumber")).unwrap_or_default();
    let release = read_string(HKEY_LOCAL_MACHINE, key, w!("DisplayVersion")).unwrap_or_default();
    let name = if build.parse::<u32>().unwrap_or(0) >= 22000 { "Windows 11" } else { "Windows 10" };
    format!("{name} {release} ({build})")
}

pub fn set_autostart(on: bool) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let command: Vec<u8> =
        format!("\"{}\"\0", exe.display()).encode_utf16().flat_map(u16::to_le_bytes).collect();
    let mut key = HKEY::default();
    unsafe {
        let path = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
        RegOpenKeyExW(HKEY_CURRENT_USER, path, None, KEY_SET_VALUE, &mut key).ok().map_err(|e| e.message())?;
        let result = if on {
            RegSetValueExW(key, w!("LowFly"), None, REG_SZ, Some(&command)).ok()
        } else {
            let _ = RegDeleteValueW(key, w!("LowFly"));
            Ok(())
        };
        let _ = RegCloseKey(key);
        result.map_err(|e| e.message())
    }
}

/// Opens a folder or an already validated URL with the default program.
pub fn shell_open(target: &str) -> Result<(), String> {
    let result =
        unsafe { ShellExecuteW(None, w!("open"), &HSTRING::from(target), None, None, SW_SHOWNORMAL) };
    if result.0 as usize > 32 { Ok(()) } else { Err("O Windows não conseguiu abrir o endereço.".into()) }
}

pub fn local_timestamp() -> String {
    let t = unsafe { GetLocalTime() };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond, t.wMilliseconds
    )
}

/// "Sunday 2026-12-27 15:10", for the model.
#[cfg_attr(not(feature = "native"), allow(dead_code))]
pub fn local_time_for_model() -> String {
    const DAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
    let t = unsafe { GetLocalTime() };
    let day = DAYS[usize::from(t.wDayOfWeek) % 7];
    format!("{day} {:04}-{:02}-{:02} {:02}:{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute)
}
