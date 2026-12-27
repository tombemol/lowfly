//! Physical-pixel Win32 desktop with process-local HUD affinity tracking.

mod capture;
mod focus;
pub(crate) mod gdi;
mod input;
mod launcher;
mod probe;
mod uia;

use std::{
    collections::HashSet,
    io,
    ptr::{null, null_mut},
    sync::{Mutex, OnceLock, RwLock},
};
use windows_sys::{
    Win32::{
        Foundation::{GetLastError, HWND, LPARAM, RECT, SetLastError},
        Graphics::Gdi::{EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFOEXW},
        UI::{
            HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
            Input::KeyboardAndMouse::{GetAsyncKeyState, IsWindowEnabled, VK_LBUTTON, VK_RBUTTON},
            WindowsAndMessaging::*,
        },
    },
    core::{PCWSTR, w},
};

use super::*;
use gdi::{Dib, PhysicalPixels};
pub(crate) use input::{
    clear_overlay_window, is_own_input, sync_overlay_window, take_overlay_press,
};

pub(crate) const PILL_PROPERTY: PCWSTR = w!("LowFly.Pill");
// Keep every HUD HWND registered from its creation until it is destroyed.
// Capture holds a read lock while obtaining a frame, so a new HUD cannot be
// shown and an existing one cannot disappear between the affinity checks.
static HUD_WINDOWS: RwLock<Vec<isize>> = RwLock::new(Vec::new());
// Back-to-back VK_PACKET bursts drop or repeat characters in Win11 Notepad; 5 ms still fails, 10 ms holds, 15 ms adds margin.
const TEXT_CHAR_GAP: std::time::Duration = std::time::Duration::from_millis(15);

#[derive(Clone)]
pub struct Win32Desktop {
    core: Arc<DesktopCore>,
    capabilities: Capabilities,
    keys: Arc<Mutex<input::Keys>>,
    launcher: Arc<launcher::Launcher>,
    hud_excluded: Arc<std::sync::atomic::AtomicBool>,
}

fn backend(error: io::Error) -> DesktopError {
    DesktopError::Backend(error.to_string())
}

impl Win32Desktop {
    pub fn new() -> Result<Self, DesktopError> {
        let monitoring = input::Hooks::install().is_ok();
        let exclusion_confirmed = probe_exclusion();
        let desktop = Self {
            core: Arc::default(),
            capabilities: Capabilities {
                capture: true,
                capture_exclusion: exclusion_confirmed,
                input_injection: true,
                physical_input_monitoring: monitoring,
                keyboard_confirmation: false,
                ui_automation_redaction: true,
                intervention: monitoring.then_some(crate::desktop::InterventionCapability {
                    source: crate::desktop::InterventionSource::Win32LowLevelHook,
                    relinquishment_bound: std::time::Duration::from_millis(100),
                }),
            },
            keys: Arc::default(),
            launcher: Arc::new(launcher::Launcher::discover()),
            hud_excluded: Arc::new(std::sync::atomic::AtomicBool::new(exclusion_confirmed)),
        };
        desktop.monitors()?;
        // Probe the actual input desktop. A service may have display metrics
        // but no permission to read pixels from the interactive session.
        Dib::capture(Rect {
            x: 0,
            y: 0,
            width: 1,
            height: 1,
        })
        .map_err(|error| DesktopError::Unavailable(error.to_string()))?;
        Ok(desktop)
    }

    /// Start one local application without passing arguments to a shell.
    pub async fn launch_app(&self, target: &str) -> Result<(), DesktopError> {
        self.launcher.launch(target).await
    }

    /// Set after the overlay confirms its current native capture affinity.
    pub fn set_hud_excluded(&self, excluded: bool) {
        self.hud_excluded
            .store(excluded, std::sync::atomic::Ordering::Release);
    }
}

static APP_LAUNCHER: OnceLock<launcher::Launcher> = OnceLock::new();

/// Start one local application on Windows using cached discovery and `ShellExecuteExW`.
pub async fn launch_app(target: &str) -> Result<(), DesktopError> {
    APP_LAUNCHER
        .get_or_init(launcher::Launcher::discover)
        .launch(target)
        .await
}

fn rect(raw: RECT) -> Rect {
    Rect {
        x: raw.left,
        y: raw.top,
        width: raw.right.abs_diff(raw.left),
        height: raw.bottom.abs_diff(raw.top),
    }
}

unsafe extern "system" fn collect_monitor(
    monitor: HMONITOR,
    _: HDC,
    _: *mut RECT,
    data: LPARAM,
) -> i32 {
    // EnumDisplayMonitors invokes the callback synchronously.
    unsafe { &mut *(data as *mut Vec<HMONITOR>) }.push(monitor);
    1
}

fn monitor_info(monitor: HMONITOR) -> Result<MonitorInfo, DesktopError> {
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    if unsafe { GetMonitorInfoW(monitor, (&raw mut info).cast()) } == 0 {
        return Err(backend(io::Error::last_os_error()));
    }
    let (mut dpi, mut vertical) = (0, 0);
    let result = unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut vertical) };
    if result < 0 || dpi == 0 {
        return Err(DesktopError::Backend(format!(
            "GetDpiForMonitor: {result:#x}"
        )));
    }
    let device = info
        .szDevice
        .split(|&ch| ch == 0)
        .next()
        .unwrap_or_default();
    Ok(MonitorInfo {
        id: String::from_utf16_lossy(device),
        bounds: rect(info.monitorInfo.rcMonitor),
        scale_factor: f64::from(dpi) / 96.0,
        primary: info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0,
        work_area: Some(rect(info.monitorInfo.rcWork)),
    })
}

pub(crate) fn exclude_from_capture(hwnd: HWND) -> bool {
    let mut actual = WDA_NONE;
    unsafe {
        SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) != 0
            && GetWindowDisplayAffinity(hwnd, &mut actual) != 0
            && actual == WDA_EXCLUDEFROMCAPTURE
    }
}

pub(crate) fn register_hud_window(hwnd: HWND) -> io::Result<()> {
    HUD_WINDOWS
        .write()
        .map_err(|_| io::Error::other("HUD window registry is unavailable"))?
        .push(hwnd as isize);
    Ok(())
}

pub(crate) fn destroy_hud_window(hwnd: HWND, destroy: impl FnOnce()) {
    let mut windows = HUD_WINDOWS
        .write()
        .unwrap_or_else(|error| error.into_inner());
    destroy();
    windows.retain(|&handle| handle != hwnd as isize);
}

#[cfg(test)]
pub(crate) fn hud_window_is_registered(hwnd: HWND) -> bool {
    HUD_WINDOWS
        .read()
        .is_ok_and(|windows| windows.contains(&(hwnd as isize)))
}

pub(crate) fn registered_hud_windows()
-> Result<std::sync::RwLockReadGuard<'static, Vec<isize>>, DesktopError> {
    HUD_WINDOWS
        .read()
        .map_err(|_| DesktopError::Unavailable("HUD window registry is unavailable".into()))
}

fn hud_windows_are_excluded(windows: &[isize]) -> bool {
    windows.iter().all(|&handle| {
        let mut actual = WDA_NONE;
        unsafe {
            GetWindowDisplayAffinity(handle as HWND, &mut actual) != 0
                && actual == WDA_EXCLUDEFROMCAPTURE
        }
    })
}

fn probe_exclusion() -> bool {
    unsafe {
        let hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
            w!("STATIC"),
            null(),
            WS_POPUP,
            0,
            0,
            1,
            1,
            null_mut(),
            null_mut(),
            null_mut(),
            null(),
        );
        if hwnd.is_null() {
            return false;
        }
        let excluded = exclude_from_capture(hwnd);
        DestroyWindow(hwnd);
        excluded
    }
}

fn window_class(hwnd: HWND) -> Option<String> {
    let mut class = [0; 256];
    let len = unsafe { GetClassNameW(hwnd, class.as_mut_ptr(), class.len() as i32) };
    (len > 0).then(|| String::from_utf16_lossy(&class[..len as usize]))
}

fn focused_editable(hwnd: HWND) -> Option<bool> {
    let mut gui = GUITHREADINFO {
        cbSize: size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    unsafe {
        if GetGUIThreadInfo(0, &mut gui) == 0 || gui.hwndActive != hwnd || gui.hwndFocus.is_null() {
            return None;
        }
        let focus = gui.hwndFocus;
        if gui.flags & (GUI_INMENUMODE | GUI_POPUPMENUMODE | GUI_SYSTEMMENUMODE | GUI_INMOVESIZE)
            != 0
            || IsWindowEnabled(focus) == 0
        {
            return Some(false);
        }
        let class = window_class(focus).unwrap_or_default().to_ascii_lowercase();
        if class == "scintilla" {
            const SCI_GETREADONLY: u32 = 2140;
            let mut readonly = 0;
            let ok = SendMessageTimeoutW(
                focus,
                SCI_GETREADONLY,
                0,
                0,
                SMTO_ABORTIFHUNG,
                50,
                &mut readonly,
            );
            return (ok != 0).then_some(readonly == 0);
        }
        if class == "edit" || class.starts_with("richedit") {
            SetLastError(0);
            let style = GetWindowLongW(focus, GWL_STYLE);
            return win32_plan::edit_style_editable(style, GetLastError());
        }
        uia::focused_editable().or(Some(false))
    }
}

pub(crate) fn enumerate_monitors() -> Result<Vec<MonitorInfo>, DesktopError> {
    let _pixels = PhysicalPixels::enter().map_err(backend)?;
    let mut handles: Vec<HMONITOR> = Vec::new();
    let ok = unsafe {
        EnumDisplayMonitors(
            null_mut(),
            null(),
            Some(collect_monitor),
            (&raw mut handles) as LPARAM,
        )
    };
    if ok == 0 || handles.is_empty() {
        return Err(DesktopError::Unavailable(format!(
            "EnumDisplayMonitors: {}",
            io::Error::last_os_error()
        )));
    }
    let mut monitors = handles
        .into_iter()
        .map(monitor_info)
        .collect::<Result<Vec<_>, _>>()?;
    // A change in enumeration order alone does not invalidate a frame.
    monitors.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(monitors)
}

impl Driver for Win32Desktop {
    fn core(&self) -> &DesktopCore {
        &self.core
    }

    fn monitors(&self) -> Result<Vec<MonitorInfo>, DesktopError> {
        enumerate_monitors()
    }

    fn capture(&self, bounds: Rect) -> Result<RgbaImage, DesktopError> {
        Dib::capture(bounds).map_err(backend)
    }

    fn capture_with_context(
        &self,
        bounds: Rect,
        request: &CaptureRequest,
    ) -> Result<CaptureOutput, DesktopError> {
        if !self.hud_excluded.load(std::sync::atomic::Ordering::Acquire) {
            return Err(DesktopError::Unavailable(
                "HUD capture exclusion could not be confirmed".into(),
            ));
        }
        let (mut ui_elements, mut redacted_regions) =
            uia::inspect(bounds, request.include_ui_tree, request.target_process)?;
        let windows = HUD_WINDOWS
            .read()
            .map_err(|_| DesktopError::Unavailable("HUD window registry is unavailable".into()))?;
        let excluded = || {
            self.hud_excluded.load(std::sync::atomic::Ordering::Acquire)
                && hud_windows_are_excluded(&windows)
        };
        let mut frame = capture::capture(bounds, request, excluded(), windows.clone())?;
        if !excluded() {
            return Err(DesktopError::Unavailable(
                "HUD capture exclusion changed during capture".into(),
            ));
        }
        drop(windows);
        // Re-scan only password controls after capture so late-appearing fields cannot slip into OCR.
        let (_, post_redactions) = uia::inspect(bounds, false, request.target_process)?;
        redacted_regions.extend(post_redactions);
        let mut seen = HashSet::new();
        redacted_regions.retain(|region| {
            seen.insert((
                region.bounds.x,
                region.bounds.y,
                region.bounds.width,
                region.bounds.height,
                region.reason == RedactionReason::Win32PasswordStyle,
                region.process_id,
                region.automation_id.clone(),
            ))
        });
        uia_plan::strip_password_secrets(&mut ui_elements, &redacted_regions, bounds);
        super::redact::paint(&mut frame, bounds, &redacted_regions);
        let active_window = self.active_window()?;
        if request.include_ui_tree {
            ui_elements = crate::ocr::augment_elements(
                &frame,
                bounds,
                active_window.as_ref().and_then(|window| window.bounds),
                ui_elements,
            );
        }
        Ok(CaptureOutput {
            frame,
            active_window,
            ui_elements,
            redacted_regions,
        })
    }

    fn active_window(&self) -> Result<Option<WindowInfo>, DesktopError> {
        let _pixels = PhysicalPixels::enter().map_err(backend)?;
        unsafe {
            let hwnd = GetForegroundWindow();
            if hwnd.is_null() {
                return Ok(None);
            }
            let app = focus::window_process_name(hwnd).or_else(|| window_class(hwnd));
            let title =
                if let Some(vault) = app.as_deref().filter(|name| uia::is_password_manager(name)) {
                    vault.to_owned()
                } else {
                    let mut title = vec![0; GetWindowTextLengthW(hwnd) as usize + 1];
                    let length = GetWindowTextW(hwnd, title.as_mut_ptr(), title.len() as i32);
                    String::from_utf16_lossy(&title[..length as usize])
                };
            let mut bounds = RECT::default();
            Ok(Some(WindowInfo {
                editable: focused_editable(hwnd),
                id: format!("{hwnd:p}"),
                title,
                app,
                bounds: (GetWindowRect(hwnd, &mut bounds) != 0).then(|| rect(bounds)),
                process_id: {
                    let (pid, _) = probe::owner_of(probe::hwnd_from_raw(hwnd as isize));
                    (pid != 0).then_some(pid)
                },
                process_start_time: {
                    let (pid, _) = probe::owner_of(probe::hwnd_from_raw(hwnd as isize));
                    probe::start_time(pid)
                },
            }))
        }
    }

    fn pointer(&self) -> Result<Option<(i32, i32, bool, bool)>, DesktopError> {
        let pixels = PhysicalPixels::enter().map_err(backend)?;
        let point = pixels.cursor().map_err(backend)?;
        unsafe {
            Ok(Some((
                point.x,
                point.y,
                GetAsyncKeyState(VK_LBUTTON.into()) < 0,
                GetAsyncKeyState(VK_RBUTTON.into()) < 0,
            )))
        }
    }

    fn move_to(&self, x: i32, y: i32) -> Result<(), DesktopError> {
        input::move_to(x, y)
    }

    fn button(&self, button: MouseButton, pressed: bool) -> Result<(), DesktopError> {
        input::button(button, pressed)
    }

    fn click_count(&self, count: u8) {
        input::click_count(count)
    }

    fn wheel(&self, delta: i32) -> Result<(), DesktopError> {
        input::wheel(delta)
    }

    fn key(&self, key: &str, pressed: bool) -> Result<(), DesktopError> {
        input::set_key(&self.keys, key, pressed)
    }

    fn key_needs_release(&self, key: &str) -> bool {
        self.keys.lock().unwrap().held(key)
    }

    async fn type_text(&self, text: &str) -> Result<(), DesktopError> {
        for (index, ch) in text.chars().enumerate() {
            if index > 0 {
                tokio::time::sleep(TEXT_CHAR_GAP).await;
            }
            input::type_char(ch)?;
        }
        Ok(())
    }

    fn input_events(&self) -> BoxStream<'static, Result<InputEvent, DesktopError>> {
        input::events()
    }

    fn caps(&self) -> Capabilities {
        self.capabilities
    }

    async fn list_windows(&self) -> Result<Option<Vec<FocusCandidate>>, DesktopError> {
        focus::list_windows().await
    }

    async fn focus_window_by_id(&self, id: &str) -> Result<bool, DesktopError> {
        focus::focus_window_by_id(id).await
    }

    async fn close_window_by_id(&self, id: &str) -> Result<bool, DesktopError> {
        focus::close_window_by_id(id).await
    }

    async fn actuate_ui_element(&self, target: ElementActuation) -> Result<bool, DesktopError> {
        uia::actuate_ui_element(target).await
    }

    async fn list_browser_tabs(
        &self,
        window_id: &str,
    ) -> Result<Option<Vec<BrowserTabInfo>>, DesktopError> {
        let Some(raw) = focus::parse_hwnd_id(window_id) else {
            return Ok(None);
        };
        uia::list_browser_tabs(raw).await
    }

    async fn select_browser_tab(
        &self,
        window_id: &str,
        index: Option<usize>,
        title: Option<&str>,
    ) -> Result<bool, DesktopError> {
        let Some(raw) = focus::parse_hwnd_id(window_id) else {
            return Ok(false);
        };
        uia::select_browser_tab(raw, index, title).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::DesktopBackend;

    #[test]
    fn wda_exclude_from_capture_is_applied_and_read_back() {
        let Ok(_pixels) = PhysicalPixels::enter() else {
            return;
        };
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_LAYERED | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
                w!("STATIC"),
                null(),
                WS_POPUP,
                0,
                0,
                1,
                1,
                null_mut(),
                null_mut(),
                null_mut(),
                null(),
            )
        };
        if hwnd.is_null() {
            return;
        }
        assert!(!hud_windows_are_excluded(&[hwnd as isize]));
        assert!(exclude_from_capture(hwnd));
        assert!(hud_windows_are_excluded(&[hwnd as isize]));
        assert_ne!(unsafe { SetWindowDisplayAffinity(hwnd, WDA_NONE) }, 0);
        assert!(!hud_windows_are_excluded(&[hwnd as isize]));
        unsafe { DestroyWindow(hwnd) };
    }

    #[tokio::test]
    async fn desktop_initializes_and_observes_a_frame_when_interactive_capture_is_available() {
        let desktop = match Win32Desktop::new() {
            Ok(desktop) => desktop,
            Err(error) => {
                eprintln!("interactive Windows desktop unavailable: {error}");
                return;
            }
        };
        let observation = match desktop.observe(CaptureRequest::default()).await {
            Ok(observation) => observation,
            Err(DesktopError::Unavailable(reason)) => {
                eprintln!("Windows capture failed closed: {reason}");
                return;
            }
            Err(error) => panic!("unexpected Windows capture error: {error}"),
        };
        assert_eq!(
            observation.frame.dimensions(),
            (observation.bounds.width, observation.bounds.height)
        );
    }
}
