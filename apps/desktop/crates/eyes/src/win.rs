//! Small Win32 helpers: threads, top-level windows.

use std::cell::Cell;

use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT, S_FALSE, S_OK};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, EnumWindows, GW_OWNER, GWL_EXSTYLE, GWL_STYLE, GetClassNameW, GetCursorPos,
    GetForegroundWindow, GetWindow, GetWindowLongW, GetWindowRect, GetWindowThreadProcessId, IsIconic,
    IsWindowVisible, WS_EX_LAYERED, WS_EX_TRANSPARENT, WS_VISIBLE,
};
use windows::core::BOOL;

use crate::Rect;

/// Physical coordinates on every thread we touch, whatever the host process declared.
pub(crate) fn dpi_aware() {
    unsafe {
        let _ = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

thread_local! {
    static COM_ACTIVE: Cell<bool> = const { Cell::new(false) };
}

/// Balances `CoInitializeEx` with `CoUninitialize` on drop, calling `CoInitializeEx` at most once per thread.
pub(crate) struct ComGuard {
    owns: bool,
}

impl ComGuard {
    pub(crate) fn init_mta() -> Self {
        dpi_aware();
        let owns = COM_ACTIVE.with(|active| {
            if active.get() {
                return false;
            }
            let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            if hr == S_OK || hr == S_FALSE {
                active.set(true);
                true
            } else {
                false
            }
        });
        Self { owns }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.owns {
            COM_ACTIVE.with(|active| active.set(false));
            unsafe {
                CoUninitialize();
            }
        }
    }
}

pub(crate) fn rect_from(r: RECT) -> Option<Rect> {
    (r.right > r.left && r.bottom > r.top)
        .then(|| Rect::new(r.left, r.top, (r.right - r.left) as u32, (r.bottom - r.top) as u32))
}

#[derive(Debug, Clone)]
pub(crate) struct TopWindow {
    pub hwnd: isize,
    pub rect: Rect,
    pub pid: u32,
    pub class: String,
    pub owner: isize,
}

pub(crate) fn hwnd(raw: isize) -> HWND {
    HWND(raw as *mut core::ffi::c_void)
}

pub(crate) fn class_name(h: HWND) -> String {
    let mut buf = [0u16; 128];
    let n = unsafe { GetClassNameW(h, &mut buf) }.max(0) as usize;
    String::from_utf16_lossy(&buf[..n])
}

fn describe(h: HWND) -> Option<TopWindow> {
    unsafe {
        if !IsWindowVisible(h).as_bool() || IsIconic(h).as_bool() {
            return None;
        }
        let mut cloaked = 0u32;
        let _ = DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut cloaked as *mut _ as *mut _, 4);
        if cloaked != 0 {
            return None;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(h, Some(&mut pid));
        if pid == GetCurrentProcessId() {
            return None;
        }
        let ex = GetWindowLongW(h, GWL_EXSTYLE) as u32;
        if ex & WS_EX_TRANSPARENT.0 != 0 && ex & WS_EX_LAYERED.0 != 0 {
            return None;
        }
        let mut r = RECT::default();
        if DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS, &mut r as *mut _ as *mut _, 16).is_err()
            || r.right <= r.left
        {
            GetWindowRect(h, &mut r).ok()?;
        }
        let rect = rect_from(r)?;
        let owner = GetWindow(h, GW_OWNER).map(|o| o.0 as isize).unwrap_or(0);
        Some(TopWindow { hwnd: h.0 as isize, rect, pid, class: class_name(h), owner })
    }
}

/// Visible top-level windows in z-order (topmost first), without our own process.
pub(crate) fn top_windows() -> Vec<TopWindow> {
    unsafe extern "system" fn each(h: HWND, lparam: LPARAM) -> BOOL {
        let list = unsafe { &mut *(lparam.0 as *mut Vec<TopWindow>) };
        if let Some(w) = describe(h) {
            list.push(w);
        }
        BOOL(1)
    }
    let mut list: Vec<TopWindow> = Vec::with_capacity(64);
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut list as *mut _ as isize));
    }
    list
}

pub(crate) fn foreground_hwnd() -> isize {
    unsafe { GetForegroundWindow().0 as isize }
}

/// Whether a browser, Electron or WebView2 page is showing inside this window. Background tabs keep a hidden one.
pub(crate) fn shows_web_page(parent: isize) -> bool {
    unsafe extern "system" fn each(h: HWND, lparam: LPARAM) -> BOOL {
        let found = unsafe { &mut *(lparam.0 as *mut bool) };
        let shown = unsafe { GetWindowLongW(h, GWL_STYLE) } as u32 & WS_VISIBLE.0 != 0;
        *found = shown && class_name(h) == "Chrome_RenderWidgetHostHWND";
        BOOL::from(!*found)
    }
    let mut found = false;
    unsafe {
        let _ = EnumChildWindows(Some(hwnd(parent)), Some(each), LPARAM(&mut found as *mut _ as isize));
    }
    found
}

pub(crate) fn cursor_pos() -> Option<(i32, i32)> {
    let mut p = POINT::default();
    unsafe { GetCursorPos(&mut p) }.ok().map(|_| (p.x, p.y))
}

/// Windows worth searching for a target, most relevant first.
pub(crate) fn search_windows(point: Option<(i32, i32)>) -> Vec<TopWindow> {
    let tops = top_windows();
    let fg = foreground_hwnd();
    let mut out: Vec<TopWindow> = Vec::new();
    let push = |w: &TopWindow, out: &mut Vec<TopWindow>| {
        if !out.iter().any(|o| o.hwnd == w.hwnd) {
            out.push(w.clone());
        }
    };
    if let Some((x, y)) = point
        && let Some(w) = tops.iter().find(|w| w.rect.contains(x, y))
    {
        push(w, &mut out);
    }
    let fg_win = tops.iter().find(|w| w.hwnd == fg);
    if let Some(w) = fg_win {
        push(w, &mut out);
    }
    // Popups, menus and owned windows of what we already look at; open Start/Search panes.
    let pids: Vec<u32> = out.iter().map(|w| w.pid).collect();
    let roots: Vec<isize> = out.iter().map(|w| w.hwnd).collect();
    for w in &tops {
        let shell_pane = w.class == "Windows.UI.Core.CoreWindow" || w.class == "XamlExplorerHostIslandWindow";
        if w.class == "#32768" || roots.contains(&w.owner) || pids.contains(&w.pid) && w.class != "Progman" && w.class != "WorkerW" || shell_pane {
            push(w, &mut out);
        }
    }
    for w in &tops {
        if w.class == "Shell_TrayWnd" || w.class == "Shell_SecondaryTrayWnd" {
            push(w, &mut out);
        }
    }
    if let Some(w) = tops.iter().find(|w| w.class == "Progman") {
        push(w, &mut out);
    }
    out.truncate(8);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::{LRESULT, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, HWND_MESSAGE, RegisterClassW, WINDOW_EX_STYLE, WINDOW_STYLE,
        WNDCLASSW, WS_CHILD,
    };
    use windows::core::w;

    #[test]
    fn only_the_front_tab_counts_as_a_page() {
        unsafe extern "system" fn proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
            unsafe { DefWindowProcW(h, msg, wp, lp) }
        }
        let page = w!("Chrome_RenderWidgetHostHWND");
        // Message-only windows: nothing ever appears on screen.
        let window = |style: WINDOW_STYLE, parent: HWND| unsafe {
            CreateWindowExW(WINDOW_EX_STYLE(0), page, None, style, 0, 0, 1, 1, Some(parent), None, None, None).unwrap()
        };
        unsafe { RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(proc), lpszClassName: page, ..Default::default() }) };
        let top = window(WINDOW_STYLE(0), HWND_MESSAGE);
        let shows = || shows_web_page(top.0 as isize);
        assert!(!shows());
        window(WS_CHILD, top);
        assert!(!shows(), "a background tab is hidden");
        window(WS_CHILD | WS_VISIBLE, top);
        assert!(shows());
        unsafe { DestroyWindow(top).unwrap() };
    }
}
