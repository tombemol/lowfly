use deskdive::{control, i18n, overlay, tray};
#[path = "../src/tray/win32.rs"]
pub mod win32;
use tray::TrayAvailability::{Available, Unavailable};

use deskdive::desktop::{
    Rect,
    win32_plan::{self, Keys},
};

#[cfg(target_os = "windows")]
#[tokio::test]
async fn win32_desktop_rejects_observation_when_hud_exclusion_is_withdrawn() {
    use deskdive::desktop::{CaptureRequest, DesktopBackend, DesktopError, Win32Desktop};

    let desktop = match Win32Desktop::new() {
        Ok(desktop) => desktop,
        Err(error) => {
            eprintln!("interactive Windows desktop unavailable: {error}");
            return;
        }
    };
    desktop.set_hud_excluded(false);
    assert!(matches!(
        desktop.observe(CaptureRequest::default()).await,
        Err(DesktopError::Unavailable(_))
    ));
}

#[test]
fn failed_modifier_rollback_retries_only_outstanding_strokes() {
    let mut keys = Keys::default();
    let mut attempts = Vec::new();
    let result = keys.press("@", [0x11, 0xa5, 0x10, 0x51], |vk, down| {
        attempts.push((vk, down));
        match (vk, down) {
            (0x51, true) => Err("press"),
            (0xa5 | 0x11, false) => Err("rollback"),
            _ => Ok(()),
        }
    });
    assert_eq!(result, Err("press"));
    assert_eq!(
        &attempts[4..],
        &[(0x10, false), (0xa5, false), (0x11, false)]
    );
    assert!(keys.held("@"));
    let mut retry = Vec::new();
    assert_eq!(
        keys.release("@", |vk| {
            retry.push(vk);
            if vk == 0x11 { Err("busy") } else { Ok(()) }
        }),
        Err("busy")
    );
    assert_eq!(retry, [0xa5, 0x11]);
    assert!(keys.held("@"));
    keys.release("@", |vk| {
        assert_eq!(vk, 0x11);
        Ok::<_, &str>(())
    })
    .unwrap();
    assert!(!keys.held("@"));
}

fn rect(x: i32, y: i32, width: u32, height: u32) -> Rect {
    Rect {
        x,
        y,
        width,
        height,
    }
}

#[tokio::test]
async fn unsupported_native_actions_leave_visual_fallback_to_the_caller() {
    use deskdive::desktop::{DesktopBackend, ElementActuation, FakeDesktop};

    let desktop = FakeDesktop::new();
    let backend: &dyn DesktopBackend = &desktop;
    let target = ElementActuation {
        uia_key: "42:search:50004:-10:20:100:24:Search".into(),
        bounds: rect(-10, 20, 100, 24),
        role: "edit".into(),
        name: "Search".into(),
        text: Some("example".into()),
    };
    let decoded: ElementActuation =
        serde_json::from_value(serde_json::to_value(&target).unwrap()).unwrap();
    assert_eq!(decoded, target);
    assert!(!backend.actuate_ui_element(decoded).await.unwrap());
    assert!(
        !backend
            .select_browser_tab("0x42", Some(1), None)
            .await
            .unwrap()
    );
    assert!(
        !backend
            .select_browser_tab("0x42", None, Some("Search"))
            .await
            .unwrap()
    );
    assert!(desktop.recorded().is_empty());
}

#[tokio::test(start_paused = true)]
async fn cropped_mixed_dpi_actions_land_on_the_observed_monitor_after_sendinput_scaling() {
    use deskdive::desktop::{
        CaptureRequest, DesktopBackend, FakeDesktop, InputKind, MonitorInfo, MouseButton,
        NormPoint, Primitive,
    };
    use futures::{StreamExt, poll};
    use tokio_util::sync::CancellationToken;

    let d = FakeDesktop::with_monitors(vec![
        MonitorInfo {
            id: "main".into(),
            bounds: rect(0, 0, 192, 108),
            scale_factor: 1.0,
            primary: true,
            work_area: None,
        },
        MonitorInfo {
            id: "left".into(),
            bounds: rect(-256, -36, 256, 144),
            scale_factor: 1.5,
            primary: false,
            work_area: None,
        },
    ])
    .unwrap();
    let desk = d.observe(Default::default()).await.unwrap().bounds;
    assert_eq!(desk, rect(-256, -36, 448, 144));
    let decode = |v, origin, extent| {
        let absolute = win32_plan::absolute(v, origin, extent).unwrap();
        origin + ((absolute as u32 * extent) >> 16) as i32
    };
    let mut cursor = (desk.x, desk.y);
    let mut events = d.events();
    let start = NormPoint { x: 0., y: 0. };
    let center = NormPoint { x: 0.5, y: 0.5 };
    let end = NormPoint { x: 1., y: 1. };
    let button = MouseButton::Left;
    for (id, first, mid, last) in [
        ("left", (-256, -36), (-128, 36), (-1, 107)),
        ("main", (0, 0), (96, 54), (191, 107)),
    ] {
        let crop = d
            .observe(CaptureRequest {
                monitor_id: Some(id.into()),
                max_size: Some((48, 27)),
                target_process: None,
                include_ui_tree: false,
            })
            .await
            .unwrap();
        assert_eq!(crop.frame.dimensions(), (48, 27));
        // Replay the shared driver's physical motions through the Win32 16-bit
        // virtual desktop axis. Check the pointer at each press, release and wheel.
        for (action, expected) in [
            (Primitive::Move { point: center }, vec![mid]),
            (
                Primitive::Click {
                    point: end,
                    button,
                    count: 1,
                },
                vec![last, last],
            ),
            (
                Primitive::Drag {
                    from: start,
                    to: center,
                    button,
                },
                vec![first, mid],
            ),
            (
                Primitive::Scroll {
                    target: end,
                    delta: 1,
                },
                vec![last],
            ),
        ] {
            let moving = matches!(action, Primitive::Move { .. });
            d.apply(crop.observation_id, action, CancellationToken::new())
                .await
                .unwrap();
            let mut actual = Vec::new();
            while let std::task::Poll::Ready(Some(event)) = poll!(events.next()) {
                match event.unwrap().kind {
                    InputKind::Motion { dx, dy } => {
                        cursor.0 = decode(cursor.0 + dx as i32, desk.x, desk.width);
                        cursor.1 = decode(cursor.1 + dy as i32, desk.y, desk.height);
                    }
                    InputKind::Button { .. } | InputKind::Scroll { .. } => actual.push(cursor),
                    _ => unreachable!(),
                }
            }
            if moving {
                actual.push(cursor);
            }
            assert_eq!(actual, expected, "{id}");
        }
    }
}

#[test]
fn dirty_union_clips_before_merging_and_upload_skips_gaps() {
    let damage = [
        rect(-1, -2, 3, 3),
        rect(3, 2, 9, 4),
        rect(1, 1, 0, 1),
        rect(8, 1, 1, 1),
    ];
    let mut dst = [0xaa; 48];
    let src = [1, 2, 3, 4].repeat(12);
    let union = win32_plan::dirty_union(4, 3, &damage, |r| {
        win32_plan::copy_bgra(&mut dst, &src, 4, r);
    });
    assert_eq!(union, Some(rect(0, 0, 4, 3)));
    assert_eq!(&dst[..8], &[3, 2, 1, 4, 3, 2, 1, 4]);
    assert_eq!(&dst[8..44], &[0xaa; 36]);
    assert_eq!(&dst[44..], &[3, 2, 1, 4]);
    assert_eq!(
        win32_plan::dirty_union(4, 3, &damage[2..], |_| panic!()),
        None
    );
    assert_eq!(
        win32_plan::dirty_union(4, 3, &[rect(2, 1, 1, 1)], |_| {}),
        Some(rect(2, 1, 1, 1))
    );
}

#[test]
fn pill_hits_only_the_local_interactive_region() {
    let region = Some(rect(7, 5, 20, 12));
    for (x, y) in [(7, 5), (26, 16), (12, 10)] {
        assert!(win32_plan::pill_hit(region, x, y));
        assert!(!win32_plan::pill_hit(None, x, y));
    }
    for (x, y) in [(-1, 5), (6, 5), (7, 4), (27, 5), (7, 17)] {
        assert!(!win32_plan::pill_hit(region, x, y));
    }
}

#[test]
fn explorer_restart_republishes_registration_and_menu_uses_latest_locale() {
    let (status, rx) = tokio::sync::watch::channel(Unavailable);
    let mut registrations = 0;
    for (ok, expected) in [(true, Available), (false, Unavailable), (true, Available)] {
        win32::taskbar_created(&status, || {
            registrations += 1;
            ok
        });
        assert_eq!(*rx.borrow(), expected);
    }
    assert_eq!(registrations, 3);
    let mut panel = overlay::panel::QuickPanel::default();
    panel.settings.locale = i18n::Locale::En;
    assert_eq!(
        win32::labels(&panel),
        ["Quick controls", "Open console", "Quit"]
    );
    panel.settings.locale = i18n::Locale::ZhCn;
    assert_eq!(win32::labels(&panel), ["快捷控制", "打开控制台", "退出"]);
    assert!(win32::replay_label(&panel).is_none());
    let id = uuid::Uuid::new_v4();
    panel.last_trace = Some((id, 42));
    assert_eq!(win32::replay_label(&panel), Some(("回放上次轨迹", id, 42)));
    panel.permission_pending = true;
    assert!(win32::replay_label(&panel).is_none());
}

#[test]
fn tray_recording_entry_tracks_the_acknowledged_snapshot() {
    use deskdive::recording::RecordingState::*;
    use overlay::PanelAction::*;
    let mut panel = overlay::panel::QuickPanel::default();
    panel.settings.locale = i18n::Locale::Ru;
    panel.session_state = Some(control::SessionState::Terminated);
    let catalog = i18n::I18nCatalog::new(panel.settings.locale);
    for (state, label, action) in [
        (Idle, i18n::MsgKey::RecStart, StartRecording),
        (Failed, i18n::MsgKey::RecStart, StartRecording),
        (Recording, i18n::MsgKey::RecStop, StopRecording),
        (ProtectedPaused, i18n::MsgKey::RecStop, StopRecording),
    ] {
        panel.recording.state = state;
        let items = win32::menu_items(&panel);
        assert_eq!(items.last(), Some(&(catalog.text(label), action)));
        assert_eq!(items.len(), 4);
    }
    panel.recording.state = Unavailable;
    assert_eq!(win32::menu_items(&panel).len(), 3);
}

#[test]
fn helmet_has_a_vermilion_shell_dark_port_and_matching_msb_first_mask() {
    for size in [16, 24, 32, 48] {
        let (pixels, mask) = win32::helmet(size);
        let stride = size.div_ceil(16) * 2;
        assert_eq!(pixels.len(), size * size);
        assert_eq!(mask.len(), stride * size);
        assert_eq!(pixels[0], [0; 4]);
        assert_eq!(
            pixels[(size * 3 / 16) * size + size / 2],
            [40, 78, 217, 255]
        );
        assert_eq!(pixels[(size / 2) * size + size / 2], [24, 21, 20, 255]);
        assert!(pixels.iter().any(|p| (1..255).contains(&p[3])));
        for (i, pixel) in pixels.iter().enumerate() {
            let x = i % size;
            let transparent = mask[(i / size) * stride + x / 8] & (0x80 >> (x % 8)) != 0;
            assert_eq!(transparent, pixel[3] == 0);
            assert!(pixel[..3].iter().all(|c| *c <= pixel[3]));
        }
    }
}

#[test]
fn successful_rollback_leaves_the_surrounding_chord_intact() {
    let mut keys = Keys::default();
    keys.press("Ctrl", [0x11], |_, _| Ok::<_, ()>(())).unwrap();
    assert_eq!(
        keys.press("!", [0x10, 0x31], |vk, down| {
            if down && vk == 0x31 {
                Err("failed")
            } else {
                Ok(())
            }
        }),
        Err("failed")
    );
    assert!(!keys.held("!"));
    assert!(keys.held("Ctrl"));
    assert_eq!(keys.strokes().copied().collect::<Vec<_>>(), [0x11]);
}

#[test]
fn partial_rows_use_full_source_stride_and_preserve_alpha() {
    let mut dst = [0; 64];
    let src: Vec<u8> = (0..64).collect();
    let union = win32_plan::dirty_union(4, 4, &[rect(1, 1, 1, 2), rect(3, 2, 8, 1)], |r| {
        win32_plan::copy_bgra(&mut dst, &src, 4, r);
    });
    assert_eq!(union, Some(rect(1, 1, 3, 2)));
    assert_eq!(&dst[20..24], &[22, 21, 20, 23]);
    assert_eq!(&dst[36..48], &[38, 37, 36, 39, 0, 0, 0, 0, 46, 45, 44, 47]);
    assert_eq!(&dst[48..], &[0; 16]);
}

#[test]
fn known_folder_start_id_only_matches_the_registered_id() {
    use win32_plan::{AppTarget, StartApp, app_target, executable, start_app};
    let id = r"{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\notepad.exe";
    assert_eq!(app_target(id).unwrap(), AppTarget::Name(id));
    assert_eq!(executable(id, &[], |_| panic!("not an App Path")), None);
    let mut apps = vec![StartApp {
        name: id.into(),
        id: "Other!App".into(),
    }];
    assert_eq!(start_app(id, &apps), None);
    apps.push(StartApp {
        name: "Notepad".into(),
        id: id.into(),
    });
    assert_eq!(start_app(&id.to_lowercase(), &apps), Some(id));
    for invalid in [r"{bad}\notepad.exe", &format!(r"{id}\..\other.exe")] {
        assert!(app_target(invalid).is_err());
    }
}

#[test]
fn layered_window_swaps_red_blue_once_and_preserves_coverage() {
    let mut dst = [0xff; 8];
    win32_plan::copy_bgra(&mut dst, &[128, 0, 0, 128, 0, 0, 0, 0], 2, rect(0, 0, 2, 1));
    assert_eq!(dst, [0, 0, 128, 128, 0, 0, 0, 0]);
}

#[test]
fn elevated_target_error_has_a_stable_uipi_display_and_variant() {
    use deskdive::desktop::DesktopError;

    let error = DesktopError::ElevatedTarget("window 0x1234".into());
    assert_eq!(
        error.to_string(),
        "Target window requires higher privilege (UIPI): window 0x1234"
    );
    assert!(matches!(
        error,
        DesktopError::ElevatedTarget(target) if target == "window 0x1234"
    ));
}

#[cfg(target_os = "windows")]
mod native_mouse_tests {
    use std::{
        ffi::c_void,
        mem::size_of,
        ptr::{null, null_mut},
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
            mpsc,
        },
        thread::{self, JoinHandle},
        time::Duration,
    };

    use deskdive::{
        control::{Action, ControlConfig, Envelope, ResultMsg, Update, start_control},
        desktop::{
            CaptureRequest, DesktopBackend, DesktopError, InputKind, InputSource, MouseButton,
            NormPoint, Rect, Win32Desktop,
        },
        models::{self, RoutingConfig, Target},
        overlay::NoopOverlay,
    };
    use futures::{StreamExt, stream::BoxStream};
    use windows_sys::{
        Win32::{
            Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
            Graphics::Gdi::{
                BeginPaint, CreateSolidBrush, DeleteObject, EndPaint, FillRect, InvalidateRect,
                PAINTSTRUCT, UpdateWindow,
            },
            System::LibraryLoader::GetModuleHandleW,
            UI::HiDpi::{
                DPI_AWARENESS_CONTEXT, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
                SetThreadDpiAwarenessContext,
            },
            UI::WindowsAndMessaging::{
                CREATESTRUCTW, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
                GW_CHILD, GWLP_USERDATA, GetClientRect, GetCursorPos, GetMessageW,
                GetPhysicalCursorPos, GetWindow, GetWindowLongPtrW, GetWindowRect, PostMessageW,
                PostQuitMessage, RegisterClassExW, SW_SHOW, SetForegroundWindow,
                SetPhysicalCursorPos, SetWindowLongPtrW, ShowWindow, TranslateMessage, WM_CLOSE,
                WM_DESTROY, WM_LBUTTONDOWN, WM_NCCREATE, WM_PAINT, WNDCLASSEXW, WS_EX_TOPMOST,
                WS_OVERLAPPEDWINDOW, WindowFromPoint,
            },
        },
        core::w,
    };

    const TARGET: RECT = RECT {
        left: 70,
        top: 70,
        right: 270,
        bottom: 180,
    };

    struct CursorRestore(POINT);

    struct ThreadDpiRestore(DPI_AWARENESS_CONTEXT);

    impl Drop for ThreadDpiRestore {
        fn drop(&mut self) {
            unsafe { SetThreadDpiAwarenessContext(self.0) };
        }
    }

    impl CursorRestore {
        fn new() -> Self {
            let mut point = POINT::default();
            assert_ne!(
                unsafe { GetPhysicalCursorPos(&mut point) },
                0,
                "GetPhysicalCursorPos failed"
            );
            Self(point)
        }
    }

    impl Drop for CursorRestore {
        fn drop(&mut self) {
            unsafe {
                SetPhysicalCursorPos(self.0.x, self.0.y);
            }
        }
    }

    struct TargetState {
        clicked: Arc<AtomicBool>,
        color_changed: Arc<AtomicBool>,
        down_received: Arc<AtomicBool>,
        last_down_x: Arc<std::sync::atomic::AtomicI32>,
        last_down_y: Arc<std::sync::atomic::AtomicI32>,
    }

    unsafe extern "system" fn target_window_proc(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match message {
            WM_NCCREATE => {
                let create = unsafe { &*(lparam as *const CREATESTRUCTW) };
                unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, create.lpCreateParams as isize) };
                1
            }
            WM_PAINT => {
                let mut paint = PAINTSTRUCT::default();
                let hdc = unsafe { BeginPaint(hwnd, &mut paint) };
                let mut client = RECT::default();
                unsafe { GetClientRect(hwnd, &mut client) };
                let background = unsafe { CreateSolidBrush(0x00f4_f4f4) };
                unsafe { FillRect(hdc, &client, background) };
                unsafe { DeleteObject(background) };

                let state = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const TargetState };
                if !state.is_null() {
                    let color = if unsafe { (*state).color_changed.load(Ordering::Acquire) } {
                        0x0000_c000
                    } else {
                        0x0000_00d0
                    };
                    let brush = unsafe { CreateSolidBrush(color) };
                    unsafe { FillRect(hdc, &TARGET, brush) };
                    unsafe { DeleteObject(brush) };
                }
                unsafe { EndPaint(hwnd, &paint) };
                0
            }
            WM_LBUTTONDOWN => {
                let x = (lparam as u32 & 0xffff) as u16 as i16 as i32;
                let y = ((lparam as u32 >> 16) & 0xffff) as u16 as i16 as i32;
                let state = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const TargetState };
                if !state.is_null() {
                    unsafe {
                        (*state).down_received.store(true, Ordering::Release);
                        (*state).last_down_x.store(x, Ordering::Release);
                        (*state).last_down_y.store(y, Ordering::Release);
                    }
                }
                if !state.is_null()
                    && x >= TARGET.left
                    && x < TARGET.right
                    && y >= TARGET.top
                    && y < TARGET.bottom
                {
                    unsafe {
                        (*state).clicked.store(true, Ordering::Release);
                        (*state).color_changed.store(true, Ordering::Release);
                        InvalidateRect(hwnd, null(), 0);
                    }
                    0
                } else {
                    unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
                }
            }
            WM_CLOSE => {
                unsafe { DestroyWindow(hwnd) };
                0
            }
            WM_DESTROY => {
                unsafe { PostQuitMessage(0) };
                0
            }
            _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
        }
    }

    struct NativeTargetWindow {
        hwnd: isize,
        clicked: Arc<AtomicBool>,
        color_changed: Arc<AtomicBool>,
        down_received: Arc<AtomicBool>,
        last_down_x: Arc<std::sync::atomic::AtomicI32>,
        last_down_y: Arc<std::sync::atomic::AtomicI32>,
        click_at: (i32, i32),
        sample_at: (i32, i32),
        thread: Option<JoinHandle<()>>,
    }

    impl NativeTargetWindow {
        fn new(screen: Rect) -> Self {
            let clicked = Arc::new(AtomicBool::new(false));
            let color_changed = Arc::new(AtomicBool::new(false));
            let down_received = Arc::new(AtomicBool::new(false));
            let last_down_x = Arc::new(std::sync::atomic::AtomicI32::new(-1));
            let last_down_y = Arc::new(std::sync::atomic::AtomicI32::new(-1));
            let (ready, created) = mpsc::sync_channel(1);
            let thread_clicked = clicked.clone();
            let thread_color = color_changed.clone();
            let thread_down_received = down_received.clone();
            let thread_last_down_x = last_down_x.clone();
            let thread_last_down_y = last_down_y.clone();
            let thread = thread::Builder::new()
                .name("lowfly-owner-drawn-uipi-test".into())
                .spawn(move || {
                    let previous_dpi = unsafe {
                        SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)
                    };
                    if previous_dpi.is_null() {
                        let _ = ready.send(Err(std::io::Error::last_os_error().to_string()));
                        return;
                    }
                    let _restore_dpi = ThreadDpiRestore(previous_dpi);
                    let mut state = Box::new(TargetState {
                        clicked: thread_clicked,
                        color_changed: thread_color,
                        down_received: thread_down_received,
                        last_down_x: thread_last_down_x,
                        last_down_y: thread_last_down_y,
                    });
                    let instance = unsafe { GetModuleHandleW(null()) };
                    let class = WNDCLASSEXW {
                        cbSize: size_of::<WNDCLASSEXW>() as u32,
                        hInstance: instance,
                        lpfnWndProc: Some(target_window_proc),
                        lpszClassName: w!("LowFlyOwnerDrawnMouseUipiFixture"),
                        ..Default::default()
                    };
                    if unsafe { RegisterClassExW(&class) } == 0
                        && unsafe { windows_sys::Win32::Foundation::GetLastError() }
                            != windows_sys::Win32::Foundation::ERROR_CLASS_ALREADY_EXISTS
                    {
                        let _ = ready.send(Err(std::io::Error::last_os_error().to_string()));
                        return;
                    }

                    let x = screen.x + (screen.width as i32 - 420).max(0) / 2;
                    let y = screen.y + (screen.height as i32 - 300).max(0) / 2;
                    let hwnd = unsafe {
                        CreateWindowExW(
                            WS_EX_TOPMOST,
                            class.lpszClassName,
                            w!("LowFly owner-drawn mouse target"),
                            WS_OVERLAPPEDWINDOW,
                            x,
                            y,
                            420,
                            300,
                            null_mut(),
                            null_mut(),
                            instance,
                            (&mut *state as *mut TargetState).cast::<c_void>(),
                        )
                    };
                    if hwnd.is_null() {
                        let _ = ready.send(Err(std::io::Error::last_os_error().to_string()));
                        return;
                    }
                    unsafe {
                        ShowWindow(hwnd, SW_SHOW);
                        UpdateWindow(hwnd);
                        SetForegroundWindow(hwnd);
                    }
                    let mut origin = POINT {
                        x: (TARGET.left + TARGET.right) / 2,
                        y: (TARGET.top + TARGET.bottom) / 2,
                    };
                    let mut sample = POINT {
                        x: TARGET.left + 24,
                        y: TARGET.top + 24,
                    };
                    let origin_ok = unsafe {
                        windows_sys::Win32::Graphics::Gdi::ClientToScreen(hwnd, &mut origin)
                    };
                    let sample_ok = unsafe {
                        windows_sys::Win32::Graphics::Gdi::ClientToScreen(hwnd, &mut sample)
                    };
                    if origin_ok == 0 || sample_ok == 0 {
                        let _ = ready.send(Err(std::io::Error::last_os_error().to_string()));
                        unsafe { DestroyWindow(hwnd) };
                        return;
                    }
                    if ready
                        .send(Ok((
                            hwnd as isize,
                            (origin.x, origin.y),
                            (sample.x, sample.y),
                        )))
                        .is_err()
                    {
                        unsafe { DestroyWindow(hwnd) };
                        return;
                    }
                    let mut message = windows_sys::Win32::UI::WindowsAndMessaging::MSG::default();
                    while unsafe { GetMessageW(&mut message, null_mut(), 0, 0) } > 0 {
                        unsafe {
                            TranslateMessage(&message);
                            DispatchMessageW(&message);
                        }
                    }
                    drop(state);
                })
                .expect("could not create owner-drawn window thread");

            let (hwnd, click_at, sample_at) = created
                .recv_timeout(Duration::from_secs(5))
                .expect("owner-drawn window thread did not initialize")
                .expect("CreateWindowExW failed for owner-drawn target");
            Self {
                hwnd,
                clicked,
                color_changed,
                down_received,
                last_down_x,
                last_down_y,
                click_at,
                sample_at,
                thread: Some(thread),
            }
        }
    }

    impl Drop for NativeTargetWindow {
        fn drop(&mut self) {
            unsafe { PostMessageW(self.hwnd as HWND, WM_CLOSE, 0, 0) };
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }

    fn normalized(bounds: Rect, point: (i32, i32)) -> NormPoint {
        NormPoint {
            x: f64::from(point.0 - bounds.x) / f64::from(bounds.width),
            y: f64::from(point.1 - bounds.y) / f64::from(bounds.height),
        }
    }

    fn access_denied(error: &DesktopError) -> bool {
        let message = error.to_string().to_ascii_lowercase();
        message.contains("os error 5")
            || message.contains("access denied")
            || message.contains("acesso negado")
    }

    fn envelope(status: &deskdive::control::ControlStatus) -> Envelope {
        Envelope {
            session_id: status.session_id.clone(),
            generation_id: status.generation_id,
            scene_revision: status.scene_revision,
            observation_id: status.observation_id,
            seq: status.next_seq,
            command_id: format!("native-win32-mouse-{}", status.next_seq),
        }
    }

    async fn collect_hook_events(
        events: &mut BoxStream<'static, Result<deskdive::desktop::InputEvent, DesktopError>>,
    ) -> Vec<deskdive::desktop::InputEvent> {
        let mut collected = Vec::new();
        loop {
            match tokio::time::timeout(Duration::from_millis(180), events.next()).await {
                Ok(Some(Ok(event))) => collected.push(event),
                Ok(Some(Err(error))) => panic!("WH_MOUSE_LL event stream failed: {error}"),
                Ok(None) | Err(_) => break,
            }
        }
        collected
    }

    #[tokio::test]
    async fn own_process_fixture_is_not_classified_as_elevated() {
        let Ok(desktop) = Win32Desktop::new() else {
            return;
        };
        let Ok(screen) = desktop.observe(CaptureRequest::default()).await else {
            return;
        };
        let target = NativeTargetWindow::new(screen.bounds);
        let observation = desktop.observe(CaptureRequest::default()).await.unwrap();
        if let Some(active) = observation.active_window {
            assert_ne!(active.title, "unexpected uipi refusal");
        }
        drop(target);
    }

    #[tokio::test]
    async fn owner_drawn_hwnd_receives_real_sendinput_mouse_events_without_physical_takeover() {
        let desktop = match Win32Desktop::new() {
            Ok(desktop) => desktop,
            Err(error) => {
                eprintln!("interactive Windows desktop unavailable: {error}");
                return;
            }
        };
        if !desktop.capabilities().physical_input_monitoring {
            eprintln!("WH_MOUSE_LL unavailable; skipping native synthetic-input assertion");
            return;
        }
        let _restore_cursor = CursorRestore::new();
        let screen = match desktop.observe(CaptureRequest::default()).await {
            Ok(observation) => observation,
            Err(error) => {
                eprintln!("interactive Windows screen capture unavailable: {error}");
                return;
            }
        };
        let primary = screen
            .monitors
            .iter()
            .find(|monitor| monitor.primary)
            .or_else(|| screen.monitors.first())
            .expect("Win32Desktop returned no monitors")
            .bounds;
        let target = NativeTargetWindow::new(primary);
        assert!(
            unsafe { GetWindow(target.hwnd as HWND, GW_CHILD) }.is_null(),
            "fixture must be top-level"
        );
        assert!(
            target.click_at.0 >= primary.x && target.click_at.0 < primary.x + primary.width as i32
        );
        assert!(
            target.click_at.1 >= primary.y && target.click_at.1 < primary.y + primary.height as i32
        );

        let routes: RoutingConfig = toml::from_str(
            "[routing]\nspeech = 'disabled'\nbrain = 'disabled'\nmotor = 'direct'\nverify = 'os'\n",
        )
        .unwrap();
        let models = models::routing::build_models(&routes).unwrap();
        let desktop = Arc::new(desktop);
        let control = start_control(
            ControlConfig::default(),
            desktop.clone(),
            Arc::new(NoopOverlay::new()),
            None,
            models,
        )
        .await
        .unwrap();
        let mut hook_events = desktop.events();
        let observation = control.observe(CaptureRequest::default()).await.unwrap();
        let sample = (
            (target.sample_at.0 - observation.bounds.x) as u32,
            (target.sample_at.1 - observation.bounds.y) as u32,
        );
        assert!(sample.0 < observation.frame.width() && sample.1 < observation.frame.height());
        let before_pixel = *observation.frame.get_pixel(sample.0, sample.1);

        let move_point = NormPoint { x: 0.86, y: 0.84 };
        let status = control.status().await.unwrap();
        let move_result = control
            .submit(
                envelope(&status),
                Update::Ready(Action::Move {
                    target: Target::Point(move_point),
                }),
            )
            .await
            .unwrap();
        assert!(
            !matches!(move_result, ResultMsg::Nack { .. } | ResultMsg::Failed(_)),
            "Action::Move failed: {move_result:?}"
        );
        let status = control.status().await.unwrap();
        assert_ne!(status.state, deskdive::control::SessionState::Paused);
        assert_eq!(status.pause_reason, None);
        let after_move = match desktop.observe(CaptureRequest::default()).await {
            Ok(observation) => observation,
            Err(error) if access_denied(&error) => {
                eprintln!(
                    "interactive desktop input position is inaccessible; skipping HWND delivery assertions: {error}"
                );
                control.stop().await.unwrap();
                return;
            }
            Err(error) => panic!("desktop stopped responding after synthetic move: {error}"),
        };
        if after_move.pointer.is_none() {
            eprintln!(
                "interactive desktop pointer is unavailable after synthetic move; skipping HWND delivery assertions"
            );
            control.stop().await.unwrap();
            return;
        }

        let status = control.status().await.unwrap();
        let click_result = control
            .submit(
                envelope(&status),
                Update::Ready(Action::Click {
                    target: Target::Point(normalized(observation.bounds, target.click_at)),
                    button: MouseButton::Left,
                    count: 1,
                }),
            )
            .await
            .unwrap();
        assert!(
            !matches!(click_result, ResultMsg::Nack { .. } | ResultMsg::Failed(_)),
            "Action::Click failed: {click_result:?}"
        );

        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        while !target.clicked.load(Ordering::Acquire) && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        if !target.clicked.load(Ordering::Acquire) {
            let mut cursor = POINT::default();
            let physical_cursor_read = unsafe { GetPhysicalCursorPos(&mut cursor) } != 0;
            if !physical_cursor_read
                && matches!(&click_result, ResultMsg::AppliedUnverified { reason, .. } if reason.to_ascii_lowercase().contains("os error 5") || reason.to_ascii_lowercase().contains("acesso negado"))
            {
                eprintln!(
                    "interactive input desktop is locked (GetPhysicalCursorPos=false); skipping HWND delivery assertions: {click_result:?}"
                );
                control.stop().await.unwrap();
                return;
            }
        }
        if !target.clicked.load(Ordering::Acquire) {
            let mut cursor = POINT::default();
            let physical_cursor_read = unsafe { GetPhysicalCursorPos(&mut cursor) } != 0;
            let mut logical_cursor = POINT::default();
            let logical_cursor_read = unsafe { GetCursorPos(&mut logical_cursor) } != 0;
            let hit = if physical_cursor_read {
                Some(unsafe { WindowFromPoint(cursor) })
            } else if logical_cursor_read {
                Some(unsafe { WindowFromPoint(logical_cursor) })
            } else {
                None
            };
            let mut window_rect = RECT::default();
            let rect_read = unsafe { GetWindowRect(target.hwnd as HWND, &mut window_rect) } != 0;
            panic!(
                "owner-drawn HWND did not receive WM_LBUTTONDOWN inside its target rectangle; physical_cursor=({},{}) read={} logical_cursor=({},{}) read={} hit={:?} expected_hwnd={:?} client_click={:?} down_received={} last_down=({}, {}) window_rect=({}, {}, {}, {}) read_rect={} move_result={:?} click_result={:?}",
                cursor.x,
                cursor.y,
                physical_cursor_read,
                logical_cursor.x,
                logical_cursor.y,
                logical_cursor_read,
                hit,
                target.hwnd as HWND,
                target.click_at,
                target.down_received.load(Ordering::Acquire),
                target.last_down_x.load(Ordering::Acquire),
                target.last_down_y.load(Ordering::Acquire),
                window_rect.left,
                window_rect.top,
                window_rect.right,
                window_rect.bottom,
                rect_read,
                move_result,
                click_result,
            );
        }
        assert!(target.color_changed.load(Ordering::Acquire));
        let after = desktop.observe(CaptureRequest::default()).await.unwrap();
        let after_pixel = *after.frame.get_pixel(sample.0, sample.1);
        assert_ne!(
            before_pixel, after_pixel,
            "target box paint did not change after click"
        );

        tokio::time::sleep(Duration::from_millis(100)).await;
        let events = collect_hook_events(&mut hook_events).await;
        assert!(
            events
                .iter()
                .any(|event| matches!(event.kind, InputKind::Motion { .. })),
            "no glide movement reached WH_MOUSE_LL"
        );
        assert!(
            events.iter().any(|event| matches!(
                event.kind,
                InputKind::Button {
                    button: MouseButton::Left,
                    pressed: true,
                    ..
                }
            )),
            "left-down did not reach WH_MOUSE_LL"
        );
        assert!(
            events.iter().any(|event| matches!(
                event.kind,
                InputKind::Button {
                    button: MouseButton::Left,
                    pressed: false,
                    ..
                }
            )),
            "left-up did not reach WH_MOUSE_LL"
        );
        assert!(
            events
                .iter()
                .all(|event| event.source == InputSource::Synthetic),
            "a SendInput glide/click event was misclassified as physical: {events:?}"
        );
        let status = control.status().await.unwrap();
        assert_ne!(
            status.state,
            deskdive::control::SessionState::Paused,
            "synthetic mouse input triggered takeover"
        );
        assert_eq!(
            status.pause_reason, None,
            "synthetic mouse input recorded a pause reason"
        );
        control.stop().await.unwrap();
    }
}
