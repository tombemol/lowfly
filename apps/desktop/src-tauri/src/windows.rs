//! The three windows. Styles and positions go through Win32 directly: tao rewrites extended styles when it
//! changes its own flags, and SetWindowPos moves and resizes in one step (no flicker).
use std::{
    sync::{Mutex, OnceLock, atomic::{AtomicBool, AtomicIsize, AtomicU32, AtomicU64, Ordering}},
    time::Duration,
};
use tauri::{
    AppHandle, Emitter, Manager, Theme, WebviewUrl, WebviewWindow, WebviewWindowBuilder,
    webview::{Color, PageLoadEvent, PermissionKind, PermissionResponse},
};
use windows::{
    Win32::{
        Foundation::{HANDLE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        UI::{
            Shell::{DefSubclassProc, SetWindowSubclass},
            WindowsAndMessaging::{
                GA_ROOT, GWL_EXSTYLE, GetAncestor, GetForegroundWindow, GetWindowLongPtrW, GetWindowRect,
                GetWindowThreadProcessId, HWND_TOPMOST, IsWindow, IsWindowVisible, MA_NOACTIVATE, SW_HIDE,
                SW_SHOWNOACTIVATE, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SetPropW,
                SetWindowDisplayAffinity, SetWindowLongPtrW, SetWindowPos, ShowWindow, WDA_EXCLUDEFROMCAPTURE,
                WDA_NONE, WM_DISPLAYCHANGE, WM_DPICHANGED, WM_MOUSEACTIVATE, WM_POWERBROADCAST, WM_SETTINGCHANGE,
                WS_EX_APPWINDOW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WindowFromPoint,
            },
        },
    },
    core::w,
};

use crate::{Shell, config::{HudPosition, ThemeMode}, log, win32::{self, MonitorBox}};

pub struct Layout {
    /// Logical size of the pill.
    hud: Mutex<(f64, f64)>,
    typing: AtomicBool,
    /// The hands work under the pill, so it stays away.
    aside: AtomicBool,
    previous: AtomicIsize,
    overlay: Mutex<Option<MonitorBox>>,
    overlay_gen: AtomicU64,
    settings_tab: Mutex<Option<String>>,
}

impl Default for Layout {
    fn default() -> Self {
        Self {
            hud: Mutex::new((460.0, 80.0)),
            typing: AtomicBool::new(false),
            aside: AtomicBool::new(false),
            previous: AtomicIsize::new(0),
            overlay: Mutex::new(None),
            overlay_gen: AtomicU64::new(0),
            settings_tab: Mutex::new(None),
        }
    }
}

/// Identical for every window: WebView2 refuses to share a data directory between different arguments.
fn browser_args() -> String {
    let mut args = String::from(
        "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection,HardwareMediaKeyHandling \
         --autoplay-policy=no-user-gesture-required --use-fake-ui-for-media-stream \
         --disable-background-timer-throttling --disable-renderer-backgrounding \
         --disable-backgrounding-occluded-windows",
    );
    if cfg!(debug_assertions)
        && let Some(port) = std::env::var("LOWFLY_DEBUG_PORT").ok().and_then(|p| p.parse::<u16>().ok())
    {
        args.push_str(&format!(" --remote-debugging-port={port}"));
        // Tests play a file as the microphone.
        if let Ok(extra) = std::env::var("LOWFLY_BROWSER_ARGS") {
            args.push(' ');
            args.push_str(&extra);
        }
    }
    args
}

fn is_trusted_origin(url: &url::Url) -> bool {
    match url.scheme() {
        "tauri" => url.host_str() == Some("localhost"),
        "http" | "https" => {
            if url.host_str() == Some("tauri.localhost") {
                true
            } else if cfg!(debug_assertions) {
                matches!(url.host_str(), Some("127.0.0.1" | "localhost")) && url.port() == Some(1420)
            } else {
                false
            }
        }
        _ => false,
    }
}

fn builder<'a>(
    app: &'a AppHandle,
    label: &str,
    page: &str,
) -> WebviewWindowBuilder<'a, tauri::Wry, AppHandle> {
    WebviewWindowBuilder::new(app, label, WebviewUrl::App(page.into()))
        .title("LowFly")
        .additional_browser_args(&browser_args())
        .disable_drag_drop_handler()
        .on_permission_request(|webview, kind| {
            let trusted = webview.url().is_ok_and(|url| is_trusted_origin(&url));
            if !trusted {
                return PermissionResponse::Deny;
            }
            match kind {
                PermissionKind::Microphone | PermissionKind::Autoplay => PermissionResponse::Allow,
                _ => PermissionResponse::Default,
            }
        })
}

fn floating<'a>(app: &'a AppHandle, label: &str, page: &str) -> WebviewWindowBuilder<'a, tauri::Wry, AppHandle> {
    builder(app, label, page)
        .transparent(true)
        .background_color(Color(0, 0, 0, 0))
        .decorations(false)
        .shadow(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .resizable(false)
        .maximizable(false)
        .minimizable(false)
        .focused(false)
        .focusable(false)
        .content_protected(true)
        .visible(false)
}

pub fn create(app: &AppHandle) -> tauri::Result<()> {
    let hud = floating(app, "hud", "hud.html").inner_size(460.0, 80.0).build()?;
    let hwnd = hud.hwnd()?;
    float_styles(hwnd, false);
    unsafe {
        let _ = SetWindowSubclass(hwnd, Some(no_activate), 1, 0);
    }
    place_hud(app);
    show(hwnd);

    let overlay = floating(app, "overlay", "overlay.html").build()?;
    overlay.set_ignore_cursor_events(true)?;
    let hwnd = overlay.hwnd()?;
    float_styles(hwnd, false);
    unsafe {
        // Tells the shell this is not a full-screen app, so the taskbar stays on top of normal windows.
        let _ = SetPropW(hwnd, w!("NonRudeHWND"), Some(HANDLE(std::ptr::dangling_mut())));
    }
    watch(app.clone());
    Ok(())
}

/// The thread in `watch`, and how many more looks it owes after the last wake.
static WATCHER: OnceLock<std::thread::Thread> = OnceLock::new();
static LOOKS: AtomicU32 = AtomicU32::new(0);

/// A monitor may have changed or a session started: the watcher looks for the next few seconds.
fn wake_watch() {
    LOOKS.store(10, Ordering::SeqCst);
    if let Some(watcher) = WATCHER.get() {
        watcher.unpark();
    }
}

/// Clicks on the pill never activate it, except in typing mode. Also hears about monitor changes.
unsafe extern "system" fn no_activate(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    _data: usize,
) -> LRESULT {
    // Resolution, scale, docking, taskbar, remote desktop, waking up.
    if matches!(message, WM_DISPLAYCHANGE | WM_DPICHANGED | WM_SETTINGCHANGE | WM_POWERBROADCAST) {
        wake_watch();
    }
    unsafe {
        if message == WM_MOUSEACTIVATE && GetWindowLongPtrW(hwnd, GWL_EXSTYLE) & WS_EX_NOACTIVATE.0 as isize != 0 {
            return LRESULT(MA_NOACTIVATE as isize);
        }
        DefSubclassProc(hwnd, message, wparam, lparam)
    }
}

fn protect_capture(hwnd: HWND) {
    unsafe {
        // Tests need to photograph windows (debug builds only).
        if cfg!(debug_assertions)
            && std::env::var_os("LOWFLY_DEBUG_PORT").is_some()
            && std::env::var_os("LOWFLY_CAPTURABLE").is_some()
        {
            let _ = SetWindowDisplayAffinity(hwnd, WDA_NONE);
        } else if let Err(e) = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) {
            log::warn(format!("window is visible to capture: {e}"));
        }
    }
}

fn float_styles(hwnd: HWND, focusable: bool) {
    unsafe {
        let old = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let mut style = (old | WS_EX_TOOLWINDOW.0 as isize) & !(WS_EX_APPWINDOW.0 as isize);
        if focusable {
            style &= !(WS_EX_NOACTIVATE.0 as isize);
        } else {
            style |= WS_EX_NOACTIVATE.0 as isize;
        }
        if style != old {
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, style);
            let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED;
            let _ = SetWindowPos(hwnd, None, 0, 0, 0, 0, flags);
        }
    }
    protect_capture(hwnd);
}

fn show(hwnd: HWND) {
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    }
}

fn hide(hwnd: HWND) {
    unsafe {
        let _ = ShowWindow(hwnd, SW_HIDE);
    }
}

fn move_to(hwnd: HWND, x: i32, y: i32, width: i32, height: i32) {
    unsafe {
        let wanted = RECT { left: x, top: y, right: x + width, bottom: y + height };
        // Crossing monitors makes tao rescale the window, so check and set it once more.
        for _ in 0..2 {
            let mut now = RECT::default();
            if GetWindowRect(hwnd, &mut now).is_ok() && now == wanted {
                return;
            }
            let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), x, y, width, height, SWP_NOACTIVATE);
        }
    }
}

fn hwnd_of(app: &AppHandle, label: &str) -> Option<HWND> {
    app.get_webview_window(label)?.hwnd().ok()
}

/// Top centre of the primary work area. Main thread only.
fn place_hud(app: &AppHandle) {
    let (Some(hwnd), Some(monitor)) = (hwnd_of(app, "hud"), win32::primary_monitor()) else { return };
    if app.state::<Shell>().layout.aside.load(Ordering::SeqCst) {
        return;
    }
    let size = *app.state::<Shell>().layout.hud.lock().unwrap_or_else(|e| e.into_inner());
    let (x, y, width, height) = hud_rect(&monitor, size, app.state::<Shell>().config().hud_position);
    move_to(hwnd, x, y, width, height);
}

/// The user chose another place for the pill.
pub fn hud_moved(app: &AppHandle) {
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || place_hud(&handle));
}

fn hud_rect(monitor: &MonitorBox, (width, height): (f64, f64), position: HudPosition) -> (i32, i32, i32, i32) {
    let (left, top, right, bottom) = monitor.work;
    let width = ((width * monitor.scale).round() as i32).clamp(1, right - left);
    let height = ((height * monitor.scale).round() as i32).clamp(1, bottom - top);
    let free = right - left - width;
    // Corners keep clear of the tabs and window buttons of a maximised window.
    let x = match position {
        HudPosition::Left => free / 5,
        HudPosition::Center => free / 2,
        HudPosition::Right => free * 4 / 5,
    };
    (left + x, top, width, height)
}

/// True when the screen point lands on LowFly's own settings window.
#[cfg_attr(not(feature = "native"), allow(dead_code))]
pub fn on_settings(app: &AppHandle, x: i32, y: i32) -> bool {
    let under = unsafe { GetAncestor(WindowFromPoint(POINT { x, y }), GA_ROOT) };
    hwnd_of(app, "settings").is_some_and(|own| own == under)
}

/// True when the point is under the pill, with room for the captions that unfold on hover.
#[cfg_attr(not(feature = "native"), allow(dead_code))]
pub fn under_hud(app: &AppHandle, x: i32, y: i32) -> bool {
    let mut r = RECT::default();
    let found = hwnd_of(app, "hud").is_some_and(|hwnd| unsafe { GetWindowRect(hwnd, &mut r) }.is_ok());
    found && x >= r.left - 60 && x < r.right + 60 && y >= r.top && y < r.bottom + 60
}

/// Moves the pill off the screen, so a click reaches what is under it, and back.
#[cfg_attr(not(feature = "native"), allow(dead_code))]
pub fn hud_aside(app: &AppHandle, on: bool) {
    let layout = &app.state::<Shell>().layout;
    if layout.aside.swap(on, Ordering::SeqCst) == on {
        return;
    }
    let handle = app.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    let _ = app.run_on_main_thread(move || {
        if on {
            if let Some(hwnd) = hwnd_of(&handle, "hud") {
                let flags = SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE;
                let _ = unsafe { SetWindowPos(hwnd, None, -32000, -32000, 0, 0, flags) };
            }
        } else {
            place_hud(&handle);
        }
        let _ = tx.send(());
    });
    let _ = rx.recv_timeout(Duration::from_millis(200));
}

/// Shows the overlay on the active monitor while a session runs and the settings allow it.
pub fn sync_overlay(app: &AppHandle) {
    wake_watch();
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        let shell = handle.state::<Shell>();
        let generation = shell.layout.overlay_gen.fetch_add(1, Ordering::SeqCst) + 1;
        let Some(hwnd) = hwnd_of(&handle, "overlay") else { return };
        let visible = unsafe { IsWindowVisible(hwnd) }.as_bool();
        if !shell.active.load(Ordering::SeqCst) || !shell.config().glow {
            if visible {
                let delayed = handle.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(180));
                    let inner = delayed.clone();
                    let _ = delayed.run_on_main_thread(move || {
                        let shell = inner.state::<Shell>();
                        if shell.layout.overlay_gen.load(Ordering::SeqCst) != generation {
                            return;
                        }
                        if shell.active.load(Ordering::SeqCst) && shell.config().glow {
                            return;
                        }
                        if let Some(hwnd) = hwnd_of(&inner, "overlay") {
                            hide(hwnd);
                        }
                    });
                });
            }
            return;
        }
        if let Some(monitor) = win32::monitor_of_foreground() {
            place_overlay(&shell, hwnd, &monitor);
        }
        if !visible {
            show(hwnd);
        }
    });
}

fn place_overlay(shell: &Shell, hwnd: HWND, monitor: &MonitorBox) {
    move_to(hwnd, monitor.x, monitor.y, monitor.width, monitor.height);
    *shell.layout.overlay.lock().unwrap_or_else(|e| e.into_inner()) = Some(*monitor);
}

/// Physical desktop point to logical px inside the overlay, after moving the overlay to that monitor.
#[cfg_attr(not(feature = "native"), allow(dead_code))]
pub fn overlay_point(app: &AppHandle, x: i32, y: i32) -> (f64, f64, f64) {
    let Some(monitor) = win32::monitor_at(x, y) else { return (0.0, 0.0, 1.0) };
    let shell = app.state::<Shell>();
    let current = *shell.layout.overlay.lock().unwrap_or_else(|e| e.into_inner());
    if current != Some(monitor) {
        let handle = app.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        let _ = app.run_on_main_thread(move || {
            if let Some(hwnd) = hwnd_of(&handle, "overlay") {
                place_overlay(&handle.state::<Shell>(), hwnd, &monitor);
            }
            let _ = tx.send(());
        });
        let _ = rx.recv_timeout(Duration::from_millis(200));
    }
    (f64::from(x - monitor.x) / monitor.scale, f64::from(y - monitor.y) / monitor.scale, monitor.scale)
}

/// Follows monitor changes: resolution, scale, docking, and the active monitor during a session.
/// In the tray with no session it sleeps until Windows says something about the monitors changed.
fn watch(app: AppHandle) {
    let spawned = std::thread::Builder::new().name("monitors".into()).spawn(move || {
        let mut primary = win32::primary_monitor();
        loop {
            if !app.state::<Shell>().active.load(Ordering::SeqCst) && LOOKS.load(Ordering::SeqCst) == 0 {
                std::thread::park();
                continue;
            }
            std::thread::sleep(Duration::from_millis(400));
            let _ = LOOKS.fetch_update(Ordering::SeqCst, Ordering::SeqCst, |looks| looks.checked_sub(1));
            let now = win32::primary_monitor();
            if now != primary {
                primary = now;
                let handle = app.clone();
                let _ = app.run_on_main_thread(move || place_hud(&handle));
            }
            let shell = app.state::<Shell>();
            // While the hands work, act.rs decides where the overlay is.
            if shell.active.load(Ordering::SeqCst) && !shell.acts.busy() {
                let current = *shell.layout.overlay.lock().unwrap_or_else(|e| e.into_inner());
                if win32::monitor_of_foreground() != current {
                    sync_overlay(&app);
                }
            }
        }
    });
    match spawned {
        Ok(thread) => {
            let _ = WATCHER.set(thread.thread().clone());
        }
        Err(e) => log::error(format!("monitor watcher: {e}")),
    }
}

#[tauri::command]
pub fn hud_resize(app: AppHandle, width: f64, height: f64) -> Result<(), String> {
    if !(width.is_finite() && height.is_finite() && width >= 1.0 && height >= 1.0) {
        return Err("Tamanho inválido.".into());
    }
    *app.state::<Shell>().layout.hud.lock().unwrap_or_else(|e| e.into_inner()) = (width, height);
    let handle = app.clone();
    app.run_on_main_thread(move || place_hud(&handle)).map_err(|e| e.to_string())
}

/// The keyboard belongs to the pill or the settings.
#[cfg_attr(not(feature = "native"), allow(dead_code))]
pub fn own_window_in_front() -> bool {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut pid)) };
    pid == std::process::id()
}

/// Gives the keyboard back to the app the user had in front before typing into the pill.
#[cfg_attr(not(feature = "native"), allow(dead_code))]
pub fn end_typing(app: &AppHandle) {
    if app.state::<Shell>().layout.typing.load(Ordering::SeqCst) {
        let _ = hud_typing(app.clone(), false);
    }
}

#[tauri::command]
pub fn hud_typing(app: AppHandle, on: bool) -> Result<(), String> {
    let handle = app.clone();
    app.run_on_main_thread(move || {
        let shell = handle.state::<Shell>();
        let Some(hwnd) = hwnd_of(&handle, "hud") else { return };
        let was = shell.layout.typing.swap(on, Ordering::SeqCst);
        if on {
            let current = unsafe { GetForegroundWindow() };
            if current != hwnd {
                shell.layout.previous.store(current.0 as isize, Ordering::SeqCst);
            }
            float_styles(hwnd, true);
            if !win32::activate(hwnd) {
                log::warn("the HUD could not take the focus");
            }
        } else if was {
            let previous = HWND(shell.layout.previous.swap(0, Ordering::SeqCst) as *mut _);
            let had_focus = unsafe { GetForegroundWindow() } == hwnd;
            // Only give the focus back when the user did not already go somewhere else.
            if had_focus && unsafe { IsWindow(Some(previous)) }.as_bool() {
                win32::activate(previous);
            }
            float_styles(hwnd, false);
        }
    })
    .map_err(|e| e.to_string())
}

// ---------------------------------------------------------------- settings

const TABS_MAX: usize = 40;

/// Shows the settings window, creating it when needed. Not on the main thread: creating a WebView2 window
/// from inside a window procedure blocks for ever.
pub fn open_settings_soon(app: &AppHandle, tab: Option<String>) {
    let app = app.clone();
    std::thread::spawn(move || {
        if let Err(e) = show_settings(&app, tab) {
            log::error(format!("settings window: {e}"));
        }
    });
}

fn native_theme(theme: ThemeMode) -> Option<Theme> {
    match theme {
        ThemeMode::Dark => Some(Theme::Dark),
        ThemeMode::Light => Some(Theme::Light),
        ThemeMode::System => None,
    }
}

fn background_for(theme: Option<Theme>) -> Color {
    match theme.unwrap_or(Theme::Dark) {
        Theme::Light => Color(245, 246, 248, 255),
        _ => Color(11, 13, 17, 255),
    }
}

pub fn apply_theme(app: &AppHandle, theme: ThemeMode) {
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        let Some(window) = handle.get_webview_window("settings") else { return };
        let native = native_theme(theme);
        let _ = window.set_theme(native);
        let effective = native.or_else(|| window.theme().ok());
        let _ = window.set_background_color(Some(background_for(effective)));
    });
}

#[tauri::command]
pub fn window_set_theme(app: AppHandle, theme: ThemeMode) {
    apply_theme(&app, theme);
}

fn show_settings(app: &AppHandle, tab: Option<String>) -> tauri::Result<()> {
    let tab = tab.filter(|t| t.len() <= TABS_MAX && t.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'));
    static OPENING: Mutex<()> = Mutex::new(());
    let _one_at_a_time = OPENING.lock().unwrap_or_else(|e| e.into_inner());
    let theme_mode = app.state::<Shell>().config().theme;
    let initial_theme = native_theme(theme_mode);
    if let Some(window) = app.get_webview_window("settings") {
        apply_theme(app, theme_mode);
        present(&window)?;
        if let Some(tab) = tab {
            app.emit("settings-tab", tab)?;
        }
        return Ok(());
    }
    let page = tab.as_ref().map_or("settings.html".to_owned(), |t| format!("settings.html?tab={t}"));
    *app.state::<Shell>().layout.settings_tab.lock().unwrap_or_else(|e| e.into_inner()) = tab;
    let window = builder(app, "settings", &page)
        .title("LowFly: Configurações")
        .inner_size(980.0, 720.0)
        .min_inner_size(720.0, 520.0)
        .center()
        .theme(initial_theme)
        .background_color(background_for(initial_theme))
        .on_page_load(|window, payload| {
            if payload.event() == PageLoadEvent::Finished {
                let app = window.app_handle().clone();
                std::thread::spawn(move || {
                    // The page subscribes right after its first render.
                    std::thread::sleep(Duration::from_millis(300));
                    let shell = app.state::<Shell>();
                    let tab = shell.layout.settings_tab.lock().unwrap_or_else(|e| e.into_inner()).take();
                    if let Some(tab) = tab {
                        let _ = app.emit("settings-tab", tab);
                    }
                });
            }
        })
        .build()?;
    if let Ok(hwnd) = window.hwnd() {
        protect_capture(hwnd);
    }
    if initial_theme.is_none() {
        let _ = window.set_background_color(Some(background_for(window.theme().ok())));
    }
    present(&window)
}

fn present(window: &WebviewWindow) -> tauri::Result<()> {
    window.unminimize()?;
    window.show()?;
    window.set_focus()
}

#[tauri::command]
pub async fn open_settings(app: AppHandle, tab: Option<String>) -> Result<(), String> {
    show_settings(&app, tab).map_err(|e| format!("Não consegui abrir as configurações: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_disables_hardware_media_key_handling() {
        assert!(browser_args().contains("msSmartScreenProtection,HardwareMediaKeyHandling"));
    }

    #[test]
    fn hud_is_centred_in_physical_pixels() {
        let monitor =
            MonitorBox { x: 0, y: 0, width: 3840, height: 2160, work: (0, 40, 3840, 2160), scale: 1.5 };
        assert_eq!(hud_rect(&monitor, (400.0, 60.0), HudPosition::Center), (1620, 40, 600, 90));
        assert_eq!(hud_rect(&monitor, (400.0, 60.0), HudPosition::Left).0, 648);
        assert_eq!(hud_rect(&monitor, (9000.0, 60.0), HudPosition::Right).2, 3840);
    }
}
