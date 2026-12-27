//! Manual checks on a real desktop.
//!
//! Read-only: `windows [query]`, `apps [query]`, `which <name>, <name>...`, `cursor`, `volume`, `guard [seconds]`.
//! Acts for real: `open <name>`, `selftest`.

use std::time::{Duration, Instant};

use lowfly_hands::{Button, Cancel, HandsError, Speed, SystemAction, apps, guard, input, system, windows as desktop};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO, SetFocus};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::w;

fn main() {
    let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    let args: Vec<String> = std::env::args().skip(1).collect();
    let rest = args.get(1..).unwrap_or_default().join(" ");
    let result = match args.first().map(String::as_str) {
        Some("windows") => {
            let start = Instant::now();
            let found = if rest.is_empty() { desktop::list() } else { desktop::find(&rest) };
            let took = start.elapsed();
            for w in &found {
                println!(
                    "{:>8x} {:<24} {}{}{}{} {:?} {}",
                    w.hwnd,
                    w.process,
                    if w.foreground { 'F' } else { '-' },
                    if w.minimized { 'm' } else { '-' },
                    if w.maximized { 'M' } else { '-' },
                    if w.elevated { 'E' } else { '-' },
                    (w.rect.x, w.rect.y, w.rect.width, w.rect.height),
                    w.title
                );
            }
            println!("{} windows in {took:?}; foreground: {:?}", found.len(), desktop::foreground().map(|w| w.process));
            Ok(())
        }
        Some("apps") => {
            let start = Instant::now();
            let all = apps::list();
            println!("{} apps in {:?}; default browser: {:?}", all.len(), start.elapsed(), apps::default_browser());
            for app in all.iter().filter(|a| a.name.to_lowercase().contains(&rest.to_lowercase())) {
                println!("{:<48} {}", app.name, app.id);
            }
            Ok(())
        }
        Some("which") => {
            for name in rest.split(',') {
                println!("{:<24} {:?}", name.trim(), apps::resolve(name).map(|a| (a.name, a.id)));
            }
            Ok(())
        }
        Some("open") => apps::open(&rest, &Cancel::default()).map(|opened| println!("{opened:#?}")),
        Some("cursor") => {
            println!("{:?}", input::cursor());
            Ok(())
        }
        Some("guard") => watch(Duration::from_secs(rest.parse().unwrap_or(3))),
        Some("volume") => match rest.parse() {
            Ok(percent) => system::run(SystemAction::VolumeSet(percent)).map(|text| println!("{text}")),
            Err(_) => system::volume().map(|(percent, muted)| println!("volume {percent}%, muted {muted}")),
        },
        Some("selftest") => selftest(),
        _ => {
            println!("windows [query] | apps [query] | which <names> | open <name> | cursor | guard [seconds] | volume [0-100] | selftest");
            Ok(())
        }
    };
    if let Err(error) = result {
        eprintln!("{error}");
        std::process::exit(1);
    }
}

fn watch(time: Duration) -> Result<(), HandsError> {
    let start = Instant::now();
    guard::start(move |event| println!("{:>6} ms {event:?}", start.elapsed().as_millis()))?;
    guard::set_armed(true);
    println!("hooks installed in {:?}", start.elapsed());
    std::thread::sleep(time);
    println!("user_active: {}", guard::user_active());
    guard::set_armed(false);
    Ok(())
}

/// Prints mouse events that do not carry our tag, to explain a takeover during the self-test.
fn log_foreign_events() {
    unsafe extern "system" fn hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        let event = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
        if event.dwExtraInfo != input::MAGIC {
            println!("foreign: message {:#x} at {:?} flags {} tag {:#x}", wparam.0, (event.pt.x, event.pt.y), event.flags, event.dwExtraInfo);
        }
        unsafe { CallNextHookEx(None, code, wparam, lparam) }
    }
    std::thread::spawn(|| unsafe {
        let _ = SetWindowsHookExW(WH_MOUSE_LL, Some(hook), None, 0);
        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).0 > 0 {}
    });
}

/// Uses only its own small window, and puts the focus and the pointer back. Takes about two seconds.
fn selftest() -> Result<(), HandsError> {
    const TEXT: &str = "olá 😀\nção";
    let cancel = Cancel::default();
    // Never compete with a person: wait for 4 quiet seconds, give up after 45, stop when they come back.
    let quiet = || unsafe {
        let mut last = LASTINPUTINFO { cbSize: size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
        let _ = GetLastInputInfo(&mut last);
        GetTickCount().wrapping_sub(last.dwTime)
    };
    let waiting = Instant::now();
    while quiet() < 4000 {
        if waiting.elapsed() > Duration::from_secs(45) {
            return Err(HandsError::Os("the user is busy, nothing was done".into()));
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    guard::start(|event| println!("guard: {event:?}"))?;
    guard::set_armed(true);
    log_foreign_events();
    let calm = || if guard::user_active() { Err(HandsError::Os("the user came back, stopped".into())) } else { Ok(()) };
    let (front, pointer) = (unsafe { GetForegroundWindow() }.0 as isize, input::cursor());
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || unsafe {
        let style = WS_OVERLAPPEDWINDOW | WS_VISIBLE | WINDOW_STYLE((ES_MULTILINE | ES_WANTRETURN) as u32);
        // A bare multi-line edit control as the whole window. Shown without taking the focus.
        let window = CreateWindowExW(WS_EX_TOPMOST | WS_EX_NOACTIVATE, w!("EDIT"), w!(""), style, 200, 200, 420, 200, None, None, None, None);
        let Ok(window) = window else { return };
        let _ = SetWindowLongPtrW(window, GWL_EXSTYLE, WS_EX_TOPMOST.0 as isize);
        let _ = sender.send(window.0 as isize);
        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).0 > 0 {
            if message.message == WM_APP {
                let _ = DestroyWindow(window);
                return;
            }
            if message.message == WM_LBUTTONDOWN {
                let _ = SetFocus(Some(window));
            }
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    });
    let Ok(window) = receiver.recv_timeout(Duration::from_secs(1)) else {
        return Err(HandsError::Os("no test window".into()));
    };
    let hwnd = HWND(window as *mut _);
    std::thread::sleep(Duration::from_millis(100));

    let start = Instant::now();
    let check = (|| {
        desktop::focus(window)?;
        println!("focused in {:?}", start.elapsed());
        let moved = Instant::now();
        input::move_to(333, 301, Speed::Balanced, &cancel)?;
        println!("moved to {:?} in {:?}", input::cursor(), moved.elapsed());
        calm()?;
        input::click(Button::Left, 1)?;
        // Never type into somebody else's window.
        if unsafe { GetForegroundWindow() } != hwnd {
            return Err(HandsError::Os("the test window lost the focus, nothing was typed".into()));
        }
        calm()?;
        input::type_text(TEXT, &cancel)?;
        calm()?;
        // Selects "ão" and replaces it.
        input::key_chord("shift+seta para esquerda", 2)?;
        input::key_chord("x", 1)?;
        std::thread::sleep(Duration::from_millis(80));
        Ok(())
    })();
    let mut buffer = [0u16; 128];
    let length = unsafe { SendMessageW(hwnd, WM_GETTEXT, Some(WPARAM(buffer.len())), Some(LPARAM(buffer.as_mut_ptr() as isize))) }.0 as usize;
    let got = String::from_utf16_lossy(&buffer[..length]);

    input::release_all();
    let back = input::move_to(pointer.0, pointer.1, Speed::Fast, &cancel);
    let refocus = desktop::focus(front);
    let _ = unsafe { PostMessageW(Some(hwnd), WM_APP, WPARAM(0), LPARAM(0)) };
    std::thread::sleep(Duration::from_millis(50));
    println!("read back {got:?}; pointer restored {back:?} at {:?} (was {pointer:?}); focus restored {refocus:?}; total {:?}", input::cursor(), start.elapsed());
    check?;
    if got == "olá 😀\r\nçx" { Ok(()) } else { Err(HandsError::Os("the text did not arrive as typed".into())) }
}
