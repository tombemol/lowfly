use std::cell::{Cell, OnceCell};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicI32, AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};

use tokio::sync::broadcast;
use windows_sys::Win32::{
    Foundation::{HWND, LRESULT, POINT, RECT, WAIT_FAILED, WPARAM},
    System::LibraryLoader::GetModuleHandleW,
    UI::Input::KeyboardAndMouse::*,
    UI::WindowsAndMessaging::{
        EnumWindows, GWL_EXSTYLE, GetWindowLongW, GetWindowRect, IsWindowVisible, WS_EX_TRANSPARENT,
    },
};

use super::*;
use win32_plan::{
    absolute, is_extended_key,
    overlay_presses::{self, OverlayPress},
    symbol_keys,
};

const MARKER: usize = 0x4444_5645;

// A later mouse-down must not overwrite an earlier Stop or Cancel
// while the HUD thread is still waiting to dispatch its messages.
static OVERLAY_PRESSES: Mutex<VecDeque<OverlayPress>> = Mutex::new(VecDeque::new());

const MAX_CACHED_OVERLAY_WINDOWS: usize = 4;

struct OverlaySlot {
    seq: AtomicU64,
    hwnd: AtomicUsize,
    left: AtomicI32,
    top: AtomicI32,
    right: AtomicI32,
    bottom: AtomicI32,
}

impl OverlaySlot {
    const fn empty() -> Self {
        Self {
            seq: AtomicU64::new(0),
            hwnd: AtomicUsize::new(0),
            left: AtomicI32::new(0),
            top: AtomicI32::new(0),
            right: AtomicI32::new(0),
            bottom: AtomicI32::new(0),
        }
    }

    fn write(&self, hwnd: usize, left: i32, top: i32, right: i32, bottom: i32) {
        let seq = self.seq.load(Ordering::Relaxed);
        self.seq.store(seq.wrapping_add(1), Ordering::Release);
        self.hwnd.store(hwnd, Ordering::Relaxed);
        self.left.store(left, Ordering::Relaxed);
        self.top.store(top, Ordering::Relaxed);
        self.right.store(right, Ordering::Relaxed);
        self.bottom.store(bottom, Ordering::Relaxed);
        self.seq.store(seq.wrapping_add(2), Ordering::Release);
    }

    fn clear(&self) {
        self.write(0, 0, 0, 0, 0);
    }

    fn contains(&self, point: POINT) -> Option<HWND> {
        loop {
            let start = self.seq.load(Ordering::Acquire);
            if start & 1 != 0 {
                std::hint::spin_loop();
                continue;
            }
            let hwnd = self.hwnd.load(Ordering::Relaxed);
            let left = self.left.load(Ordering::Relaxed);
            let top = self.top.load(Ordering::Relaxed);
            let right = self.right.load(Ordering::Relaxed);
            let bottom = self.bottom.load(Ordering::Relaxed);
            std::sync::atomic::fence(Ordering::Acquire);
            if self.seq.load(Ordering::Relaxed) == start {
                return (hwnd != 0
                    && point.x >= left
                    && point.x < right
                    && point.y >= top
                    && point.y < bottom)
                    .then_some(hwnd as HWND);
            }
        }
    }
}

static OVERLAY_SLOTS: [OverlaySlot; MAX_CACHED_OVERLAY_WINDOWS] = [
    OverlaySlot::empty(),
    OverlaySlot::empty(),
    OverlaySlot::empty(),
    OverlaySlot::empty(),
];
static OVERLAY_WRITE: Mutex<()> = Mutex::new(());

pub(crate) fn take_overlay_press(hwnd: HWND, x: i32, y: i32) -> Option<Instant> {
    let mut point = POINT { x, y };
    unsafe {
        if InSendMessageEx(null()) != ISMEX_NOSEND {
            return None;
        }
        let _pixels = PhysicalPixels::enter().ok()?;
        if windows_sys::Win32::Graphics::Gdi::ClientToScreen(hwnd, &mut point) == 0 {
            return None;
        }
        cache_overlay_window(hwnd);
        overlay_presses::take(
            &mut OVERLAY_PRESSES.lock().unwrap(),
            hwnd as usize,
            GetMessageTime() as u32,
            point.x,
            point.y,
        )
    }
}

// Click events carry current uptime timestamps that never move backward. Fixed
// offsets can backdate an up edge when a paced hold lasts longer than expected.
static CLICK_INDEX: AtomicU8 = AtomicU8::new(0);
static CLICK_LAST: AtomicU32 = AtomicU32::new(0);

pub(super) fn click_count(index: u8) {
    if index == 1 {
        let now = unsafe { windows_sys::Win32::System::SystemInformation::GetTickCount() };
        CLICK_LAST.store(now.wrapping_sub(1), Ordering::SeqCst);
    }
    CLICK_INDEX.store(index, Ordering::SeqCst);
}

fn click_time(_pressed: bool) -> u32 {
    if CLICK_INDEX.load(Ordering::SeqCst) == 0 {
        return 0;
    }
    let now = unsafe { windows_sys::Win32::System::SystemInformation::GetTickCount() };
    loop {
        let last = CLICK_LAST.load(Ordering::SeqCst);
        // GetTickCount wraps about every 49 days. Do not move event time
        // backward if the SendInput pair crosses a tick-count boundary.
        let next = if now.wrapping_sub(last) < (1 << 31) {
            now
        } else {
            last
        };
        if CLICK_LAST
            .compare_exchange(last, next, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
        {
            return next;
        }
    }
}

pub(crate) fn is_own_input() -> bool {
    unsafe { GetMessageExtraInfo() as usize == MARKER }
}

fn send(inputs: &[INPUT]) -> Result<(), DesktopError> {
    let sent = unsafe {
        SendInput(
            inputs.len() as u32,
            inputs.as_ptr(),
            size_of::<INPUT>() as i32,
        )
    } as usize;
    if sent != inputs.len() {
        let error = io::Error::last_os_error();
        // The only batches are Unicode down/up pairs. Release a partial pair
        // here, since the outer driver cannot track individual UTF-16 units.
        if sent % 2 == 1 {
            unsafe { SendInput(1, &inputs[sent], size_of::<INPUT>() as i32) };
        }
        if let Some(elevated) = crate::desktop::focus::elevated_foreground_target() {
            return Err(elevated);
        }
        let operation = format!("SendInput ({sent}/{})", inputs.len());
        return Err(DesktopError::Backend(if error.raw_os_error() == Some(0) {
            operation
        } else {
            format!("{operation}: {error}")
        }));
    }
    Ok(())
}

fn mouse(dx: i32, dy: i32, data: u32, flags: MOUSE_EVENT_FLAGS) -> Result<(), DesktopError> {
    mouse_at(dx, dy, data, flags, 0)
}

fn mouse_at(
    dx: i32,
    dy: i32,
    data: u32,
    flags: MOUSE_EVENT_FLAGS,
    time: u32,
) -> Result<(), DesktopError> {
    send(&[INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: data,
                dwFlags: flags,
                time,
                dwExtraInfo: MARKER,
            },
        },
    }])
}

pub(super) fn move_to(x: i32, y: i32) -> Result<(), DesktopError> {
    // Keep the thread in the same physical coordinate space for the metrics
    // lookup and SendInput, including when a Tokio worker changes between moves.
    let pixels = PhysicalPixels::enter().map_err(backend)?;
    let bounds = pixels.workspace().map_err(backend)?;
    mouse(
        absolute(x, bounds.x, bounds.width)?,
        absolute(y, bounds.y, bounds.height)?,
        0,
        MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK | MOUSEEVENTF_MOVE,
    )
}

pub(super) fn button(button: MouseButton, pressed: bool) -> Result<(), DesktopError> {
    let swapped = unsafe { GetSystemMetrics(SM_SWAPBUTTON) } != 0;
    mouse_at(
        0,
        0,
        0,
        button_flags(button, pressed, swapped),
        click_time(pressed),
    )
}

fn button_flags(button: MouseButton, pressed: bool, swapped: bool) -> MOUSE_EVENT_FLAGS {
    let physical = match (button, swapped) {
        (MouseButton::Left, true) => MouseButton::Right,
        (MouseButton::Right, true) => MouseButton::Left,
        _ => button,
    };
    match (physical, pressed) {
        (MouseButton::Left, true) => MOUSEEVENTF_LEFTDOWN,
        (MouseButton::Left, false) => MOUSEEVENTF_LEFTUP,
        (MouseButton::Right, true) => MOUSEEVENTF_RIGHTDOWN,
        (MouseButton::Right, false) => MOUSEEVENTF_RIGHTUP,
        (MouseButton::Middle, true) => MOUSEEVENTF_MIDDLEDOWN,
        (MouseButton::Middle, false) => MOUSEEVENTF_MIDDLEUP,
    }
}

pub(super) fn wheel(delta: i32) -> Result<(), DesktopError> {
    mouse(0, 0, (delta * WHEEL_DELTA as i32) as u32, MOUSEEVENTF_WHEEL)
}

fn keyboard(vk: u16, scan: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: scan,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: MARKER,
            },
        },
    }
}

fn named_key(key: &str) -> Option<u16> {
    Some(match key.to_ascii_lowercase().as_str() {
        "ctrl" | "control" => VK_CONTROL,
        "alt" => VK_MENU,
        "shift" => VK_SHIFT,
        "super" | "meta" | "win" | "windows" => VK_LWIN,
        "esc" | "escape" => VK_ESCAPE,
        "return" | "enter" => VK_RETURN,
        "tab" => VK_TAB,
        "backspace" => VK_BACK,
        "space" => VK_SPACE,
        "home" => VK_HOME,
        "end" => VK_END,
        "insert" => VK_INSERT,
        "delete" | "del" => VK_DELETE,
        "left" | "arrowleft" => VK_LEFT,
        "right" | "arrowright" => VK_RIGHT,
        "up" | "arrowup" => VK_UP,
        "down" | "arrowdown" => VK_DOWN,
        "pageup" => VK_PRIOR,
        "pagedown" => VK_NEXT,
        "capslock" => VK_CAPITAL,
        // Key names such as Ctrl+C are case insensitive.
        name if name.len() == 1 && name.as_bytes()[0].is_ascii_alphabetic() => {
            u16::from(name.as_bytes()[0].to_ascii_uppercase())
        }
        name => {
            let number = name.strip_prefix('f')?.parse::<u16>().ok()?;
            if !(1..=24).contains(&number) {
                return None;
            }
            VK_F1 + number - 1
        }
    })
}

#[derive(Default, Clone, Copy)]
struct Stroke {
    vk: u16,
    scan: u32,
}

impl Stroke {
    fn send(self, pressed: bool) -> Result<(), DesktopError> {
        let mut flags = if pressed { 0 } else { KEYEVENTF_KEYUP };
        if is_extended_key(self.vk, self.scan) {
            flags |= KEYEVENTF_EXTENDEDKEY;
        }
        send(&[keyboard(self.vk, self.scan as u16 & 0xff, flags)])
    }
}

// One driver "key" may include layout-dependent modifiers. Keep the exact
// strokes until release, even if focus or keyboard layout changes mid-chord.
#[derive(Default)]
pub(super) struct Keys(win32_plan::Keys<Stroke>);

impl Keys {
    pub(super) fn held(&self, key: &str) -> bool {
        self.0.held(key)
    }

    fn resolve(&self, key: &str, layout: HKL) -> Option<Vec<u16>> {
        if let Some(vk) = named_key(key) {
            return Some(vec![vk]);
        }
        let mut units = key.encode_utf16();
        let ch = units.next()?;
        if units.next().is_some() || ch < 0x20 {
            return None;
        }
        let code = unsafe {
            if layout.is_null() {
                VkKeyScanW(ch)
            } else {
                VkKeyScanExW(ch, layout)
            }
        };
        symbol_keys(code, |vk| {
            self.0.strokes().any(|stroke| stroke.vk == vk)
                || unsafe { GetAsyncKeyState(vk.into()) < 0 }
        })
    }

    fn resolve_strokes(&self, key: &str, layout: HKL) -> Option<Vec<Stroke>> {
        let keys = self.resolve(key, layout)?;
        Some(
            keys.into_iter()
                .map(|vk| Stroke {
                    vk,
                    scan: unsafe { MapVirtualKeyExW(vk.into(), MAPVK_VK_TO_VSC_EX, layout) },
                })
                .collect(),
        )
    }
}

// Keep mutex guards off SendInput calls so physical queries or release checks never stall.
pub(super) fn set_key(keys: &Mutex<Keys>, key: &str, pressed: bool) -> Result<(), DesktopError> {
    let invalid = || DesktopError::InvalidInput(key.to_owned());
    if !pressed {
        let mut strokes = keys.lock().unwrap().0.take(key).ok_or_else(invalid)?;
        let mut result = Ok(());
        for index in (0..strokes.len()).rev() {
            match strokes[index].send(false) {
                Ok(()) => {
                    strokes.remove(index);
                }
                Err(error) => result = Err(error),
            }
        }
        if !strokes.is_empty() {
            keys.lock().unwrap().0.record(key, strokes);
        }
        return result;
    }
    let layout = unsafe {
        let thread = GetWindowThreadProcessId(GetForegroundWindow(), null_mut());
        GetKeyboardLayout(thread)
    };
    let strokes = keys
        .lock()
        .unwrap()
        .resolve_strokes(key, layout)
        .ok_or_else(invalid)?;
    let mut held: Vec<Stroke> = Vec::with_capacity(strokes.len());
    for stroke in strokes {
        if let Err(error) = stroke.send(true) {
            for index in (0..held.len()).rev() {
                if held[index].send(false).is_ok() {
                    held.remove(index);
                }
            }
            if !held.is_empty() {
                keys.lock().unwrap().0.record(key, held);
            }
            return Err(error);
        }
        held.push(stroke);
    }
    keys.lock().unwrap().0.record(key, held);
    Ok(())
}

pub(super) fn type_char(ch: char) -> Result<(), DesktopError> {
    send(unicode_pairs(ch, &mut [INPUT::default(); 4]))
}

fn unicode_pairs(ch: char, inputs: &mut [INPUT; 4]) -> &[INPUT] {
    let mut written = 0;
    for &unit in ch.encode_utf16(&mut [0; 2]).iter() {
        inputs[written] = keyboard(0, unit, KEYEVENTF_UNICODE);
        inputs[written + 1] = keyboard(0, unit, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP);
        written += 2;
    }
    &inputs[..written]
}

struct Watch {
    tx: broadcast::Sender<Result<InputEvent, String>>,
    cursor: Arc<AtomicU64>,
    escape_down: Cell<bool>,
}

// Both low-level hooks execute on the thread which installed them. Keep
// callbacks short and never wait for the controller to consume an event.
thread_local! {
    static WATCH: OnceCell<Watch> = const { OnceCell::new() };
}

fn source(flags: u32, injected: u32, marker: usize) -> InputSource {
    if flags & injected != 0 || marker == MARKER {
        InputSource::Synthetic
    } else {
        InputSource::Physical
    }
}

impl Watch {
    fn emit(&self, source: InputSource, kind: InputKind) {
        let _ = self.tx.send(Ok(InputEvent {
            server_time_ms: None,
            source,
            at: Instant::now(),
            kind,
        }));
    }

    fn on_mouse(&self, message: u32, event: &MSLLHOOKSTRUCT) {
        // Track both sources so the next hardware delta never includes a
        // preceding SendInput jump.
        let previous = unpack_point(self.cursor.swap(pack_point(event.pt), Ordering::AcqRel));
        let origin = source(
            event.flags,
            LLMHF_INJECTED | LLMHF_LOWER_IL_INJECTED,
            event.dwExtraInfo,
        );
        let kind = match message {
            WM_MOUSEMOVE => InputKind::Motion {
                dx: f64::from(event.pt.x) - f64::from(previous.x),
                dy: f64::from(event.pt.y) - f64::from(previous.y),
            },
            WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
                let raw = i32::from((event.mouseData >> 16) as i16);
                let steps = raw / WHEEL_DELTA as i32;
                InputKind::Scroll {
                    delta: if steps == 0 { raw.signum() } else { steps },
                }
            }
            _ => {
                let button = match message {
                    WM_LBUTTONDOWN | WM_LBUTTONUP => MouseButton::Left,
                    WM_RBUTTONDOWN | WM_RBUTTONUP => MouseButton::Right,
                    WM_MBUTTONDOWN | WM_MBUTTONUP => MouseButton::Middle,
                    _ => return,
                };
                let at = Instant::now();
                let window = cached_overlay_at(event.pt);
                let on_overlay = window.is_some();
                if message == WM_LBUTTONDOWN && on_overlay && origin == InputSource::Physical {
                    if let Ok(mut presses) = OVERLAY_PRESSES.try_lock() {
                        overlay_presses::record(
                            &mut presses,
                            OverlayPress {
                                window: window.unwrap() as usize,
                                time: event.time,
                                x: event.pt.x,
                                y: event.pt.y,
                                at,
                            },
                        );
                    }
                }
                InputKind::Button {
                    button,
                    pressed: matches!(message, WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN),
                    on_overlay,
                }
            }
        };
        self.emit(origin, kind);
    }

    fn on_key(&self, event: &KBDLLHOOKSTRUCT) {
        let src = source(event.flags, LLKHF_INJECTED, event.dwExtraInfo);
        let pressed = event.flags & LLKHF_UP == 0;
        let escape = event.vkCode == u32::from(VK_ESCAPE);
        // Auto-repeat from one held Escape must not count as a second tap.
        if escape && src == InputSource::Physical && self.escape_down.replace(pressed) && pressed {
            return;
        }
        // Only Escape carries meaning for takeover. Don't collect typed text.
        let key = if escape { "Escape" } else { "Key" };
        self.emit(
            src,
            InputKind::Key {
                key: key.into(),
                pressed,
            },
        );
    }
}

fn pack_point(point: POINT) -> u64 {
    u64::from(point.x as u32) | (u64::from(point.y as u32) << 32)
}

fn unpack_point(packed: u64) -> POINT {
    POINT {
        x: packed as u32 as i32,
        y: (packed >> 32) as u32 as i32,
    }
}

pub(crate) fn clear_overlay_window(hwnd: HWND) {
    sync_overlay_window(hwnd, None);
}

pub(crate) fn sync_overlay_window(hwnd: HWND, bounds: Option<Rect>) {
    let raw = hwnd as usize;
    if raw == 0 {
        return;
    }
    let rect = bounds.filter(|b| b.width > 0 && b.height > 0);
    let _guard = OVERLAY_WRITE.lock().unwrap();
    if let Some(bounds) = rect {
        let right = bounds.x.saturating_add_unsigned(bounds.width);
        let bottom = bounds.y.saturating_add_unsigned(bounds.height);
        if let Some(slot) = OVERLAY_SLOTS
            .iter()
            .find(|slot| slot.hwnd.load(Ordering::Relaxed) == raw)
            .or_else(|| {
                OVERLAY_SLOTS
                    .iter()
                    .find(|slot| slot.hwnd.load(Ordering::Relaxed) == 0)
            })
        {
            slot.write(raw, bounds.x, bounds.y, right, bottom);
        }
    } else {
        for slot in &OVERLAY_SLOTS {
            if slot.hwnd.load(Ordering::Relaxed) == raw {
                slot.clear();
            }
        }
    }
}

fn is_overlay_interactive(hwnd: HWND) -> bool {
    unsafe {
        IsWindowVisible(hwnd) != 0
            && (GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TRANSPARENT) == 0
    }
}

fn cache_overlay_window(hwnd: HWND) {
    if hwnd.is_null() {
        return;
    }
    if !is_overlay_interactive(hwnd) {
        clear_overlay_window(hwnd);
        return;
    }
    let mut bounds = RECT::default();
    if unsafe { GetWindowRect(hwnd, &mut bounds) } == 0
        || bounds.right <= bounds.left
        || bounds.bottom <= bounds.top
    {
        clear_overlay_window(hwnd);
        return;
    }
    sync_overlay_window(hwnd, Some(super::rect(bounds)));
}

fn refresh_overlay_cache() {
    let _pixels = match PhysicalPixels::enter() {
        Ok(pixels) => pixels,
        Err(_) => return,
    };
    unsafe extern "system" fn collect(hwnd: HWND, data: isize) -> i32 {
        unsafe {
            if GetPropW(hwnd, PILL_PROPERTY).is_null() || !is_overlay_interactive(hwnd) {
                return 1;
            }
            let mut bounds = RECT::default();
            if GetWindowRect(hwnd, &mut bounds) != 0
                && bounds.right > bounds.left
                && bounds.bottom > bounds.top
            {
                let found = &mut *(data as *mut Vec<(usize, RECT)>);
                if found.len() < MAX_CACHED_OVERLAY_WINDOWS {
                    found.push((hwnd as usize, bounds));
                }
            }
            1
        }
    }
    let mut found: Vec<(usize, RECT)> = Vec::with_capacity(MAX_CACHED_OVERLAY_WINDOWS);
    unsafe { EnumWindows(Some(collect), (&raw mut found) as isize) };
    let _guard = OVERLAY_WRITE.lock().unwrap();
    for (index, slot) in OVERLAY_SLOTS.iter().enumerate() {
        if let Some((hwnd, bounds)) = found.get(index) {
            slot.write(*hwnd, bounds.left, bounds.top, bounds.right, bounds.bottom);
        } else {
            slot.clear();
        }
    }
}

fn cached_overlay_at(point: POINT) -> Option<HWND> {
    OVERLAY_SLOTS.iter().find_map(|slot| slot.contains(point))
}

fn resync_cursor(cursor: &AtomicU64, skipped: u64) {
    let position = PhysicalPixels::enter().and_then(|pixels| pixels.cursor());
    match position {
        Ok(point) => {
            cursor.store(pack_point(point), Ordering::Release);
            tracing::warn!(
                skipped,
                x = point.x,
                y = point.y,
                "input event stream lagged; cursor resynced"
            );
        }
        Err(error) => {
            tracing::warn!(skipped, %error, "input event stream lagged; cursor resync failed");
        }
    }
}

fn coalesce_motion(first: &mut InputEvent, next: InputEvent) -> Result<(), InputEvent> {
    if first.source != next.source {
        return Err(next);
    }
    if let (
        InputKind::Motion { dx, dy },
        InputKind::Motion {
            dx: next_dx,
            dy: next_dy,
        },
    ) = (&mut first.kind, &next.kind)
    {
        *dx += *next_dx;
        *dy += *next_dy;
        first.at = next.at;
        first.server_time_ms = next.server_time_ms;
        return Ok(());
    }
    Err(next)
}

unsafe extern "system" fn mouse_hook(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        WATCH.with(|watch| {
            if let Some(watch) = watch.get() {
                watch.on_mouse(wp as u32, unsafe { &*(lp as *const MSLLHOOKSTRUCT) });
            }
        });
    }
    unsafe { CallNextHookEx(null_mut(), code, wp, lp) }
}

unsafe extern "system" fn key_hook(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        WATCH.with(|watch| {
            if let Some(watch) = watch.get() {
                watch.on_key(unsafe { &*(lp as *const KBDLLHOOKSTRUCT) });
            }
        });
    }
    unsafe { CallNextHookEx(null_mut(), code, wp, lp) }
}

pub(super) struct Hooks([HHOOK; 2]);

impl Hooks {
    pub(super) fn install() -> io::Result<Self> {
        let mut hooks = Self([null_mut(); 2]);
        let module = unsafe { GetModuleHandleW(null()) };
        let callbacks: [(WINDOWS_HOOK_ID, HOOKPROC); 2] = [
            (WH_MOUSE_LL, Some(mouse_hook)),
            (WH_KEYBOARD_LL, Some(key_hook)),
        ];
        for (handle, (id, callback)) in hooks.0.iter_mut().zip(callbacks) {
            *handle = unsafe { SetWindowsHookExW(id, callback, module, 0) };
            if handle.is_null() {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(hooks)
    }
}

impl Drop for Hooks {
    fn drop(&mut self) {
        for handle in self.0 {
            if !handle.is_null() {
                unsafe { UnhookWindowsHookEx(handle) };
            }
        }
    }
}

fn watch(
    tx: &broadcast::Sender<Result<InputEvent, String>>,
    cursor: Arc<AtomicU64>,
    ready: mpsc::SyncSender<()>,
) -> io::Result<()> {
    let pixels = PhysicalPixels::enter()?;
    cursor.store(pack_point(pixels.cursor()?), Ordering::Release);
    refresh_overlay_cache();
    WATCH.with(|state| {
        let _ = state.set(Watch {
            tx: tx.clone(),
            cursor: cursor.clone(),
            escape_down: Cell::new(false),
        });
    });
    let _hooks = Hooks::install()?;
    let _ = ready.send(());
    let mut msg = MSG::default();
    while tx.receiver_count() != 0 {
        // Low-level events wake the thread immediately. The timeout only
        // bounds teardown after the stream has been dropped.
        unsafe {
            if MsgWaitForMultipleObjectsEx(0, null(), 50, QS_ALLINPUT, MWMO_INPUTAVAILABLE)
                == WAIT_FAILED
            {
                return Err(io::Error::last_os_error());
            }
            while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                if msg.message == WM_QUIT {
                    return Ok(());
                }
                DispatchMessageW(&msg);
            }
        }
        // SetCursorPos can move the cursor without a corresponding hook event.
        // Refresh after dispatch so the next hardware delta starts at reality.
        if let Ok(point) = pixels.cursor() {
            cursor.store(pack_point(point), Ordering::Release);
        }
    }
    Ok(())
}

pub(super) fn events() -> BoxStream<'static, Result<InputEvent, DesktopError>> {
    let (tx, rx) = broadcast::channel(4096);
    let cursor = Arc::new(AtomicU64::new(0));
    let watch_cursor = cursor.clone();
    let (ready, installed) = mpsc::sync_channel(1);
    let thread = std::thread::Builder::new()
        .name("deskdive-input".into())
        .spawn(move || {
            if let Err(error) = watch(&tx, watch_cursor, ready) {
                let _ = tx.send(Err(error.to_string()));
            }
        });
    if let Err(error) = thread {
        return Box::pin(futures::stream::once(async move { Err(backend(error)) }));
    }
    // events() must return only after the hooks can observe the first action.
    let _ = installed.recv();
    Box::pin(futures::stream::unfold(
        (rx, cursor, None::<Result<InputEvent, String>>),
        |(mut rx, cursor, mut pending)| async move {
            loop {
                let mut event = match pending.take() {
                    Some(event) => event,
                    None => match rx.recv().await {
                        Ok(event) => event,
                        Err(broadcast::error::RecvError::Closed) => return None,
                        Err(broadcast::error::RecvError::Lagged(skipped)) => {
                            resync_cursor(&cursor, skipped);
                            continue;
                        }
                    },
                };

                if let Ok(first) = &mut event
                    && matches!(&first.kind, InputKind::Motion { .. })
                {
                    loop {
                        match rx.try_recv() {
                            Ok(Ok(next)) => match coalesce_motion(first, next) {
                                Ok(()) => {}
                                Err(next) => {
                                    pending = Some(Ok(next));
                                    break;
                                }
                            },
                            Ok(Err(error)) => {
                                pending = Some(Err(error));
                                break;
                            }
                            Err(broadcast::error::TryRecvError::Lagged(skipped)) => {
                                resync_cursor(&cursor, skipped);
                                break;
                            }
                            Err(
                                broadcast::error::TryRecvError::Empty
                                | broadcast::error::TryRecvError::Closed,
                            ) => break,
                        }
                    }
                }
                let event = event.map_err(DesktopError::Backend);
                return Some((event, (rx, cursor, pending)));
            }
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swapped_buttons_use_opposite_physical_flags_for_both_edges() {
        use MouseButton::*;
        for (button, swapped, down, up) in [
            (Left, false, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP),
            (Right, false, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP),
            (Left, true, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP),
            (Right, true, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP),
            (Middle, true, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP),
            (Middle, false, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP),
        ] {
            assert_eq!(button_flags(button, true, swapped), down);
            assert_eq!(button_flags(button, false, swapped), up);
        }
    }

    #[test]
    fn injected_flags_and_own_marker_each_identify_synthetic_events() {
        assert_eq!(source(0, LLMHF_INJECTED, MARKER), InputSource::Synthetic);
        assert_eq!(
            source(LLMHF_INJECTED, LLMHF_INJECTED, 0),
            InputSource::Synthetic
        );
        assert_eq!(
            source(LLKHF_INJECTED, LLKHF_INJECTED, 0),
            InputSource::Synthetic
        );
        assert_eq!(source(LLKHF_UP, LLKHF_INJECTED, 0), InputSource::Physical);
    }

    #[test]
    fn unicode_pairs_release_each_tagged_utf16_unit() {
        for ch in ['A', '字', '🌊'] {
            let mut buffer = [INPUT::default(); 4];
            let inputs = unicode_pairs(ch, &mut buffer);
            assert_eq!(inputs.len(), ch.len_utf16() * 2);
            for (pair, unit) in inputs
                .as_chunks::<2>()
                .0
                .iter()
                .zip(ch.encode_utf16(&mut [0; 2]))
            {
                for (input, flags) in pair
                    .iter()
                    .zip([KEYEVENTF_UNICODE, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP])
                {
                    assert_eq!(input.r#type, INPUT_KEYBOARD);
                    let event = unsafe { input.Anonymous.ki };
                    assert_eq!(
                        (event.wVk, event.wScan, event.dwFlags, event.dwExtraInfo),
                        (0, *unit, flags, MARKER)
                    );
                }
            }
        }
    }

    #[test]
    fn arrow_and_navigation_keys_are_extended_without_e0_prefix() {
        // Scan codes as returned by MapVirtualKeyW(MAPVK_VK_TO_VSC_EX) on
        // Windows 11: no 0xE0 prefix, shared with the numeric keypad.
        for (vk, scan_code) in [
            (VK_LEFT, 0x004b),
            (VK_UP, 0x0048),
            (VK_RIGHT, 0x004d),
            (VK_DOWN, 0x0050),
            (VK_HOME, 0x0047),
            (VK_END, 0x004f),
            (VK_PRIOR, 0x0049),
            (VK_NEXT, 0x0051),
            (VK_INSERT, 0x0052),
            (VK_DELETE, 0x0053),
        ] {
            assert!(is_extended_key(vk, scan_code), "vk {vk:#x}");
        }
        // Keys that do carry the prefix stay extended via the scan code.
        assert!(is_extended_key(VK_LWIN, 0xe05b));
        // Ordinary keys are not extended.
        assert!(!is_extended_key(u16::from(b'A'), 0x001e));
        assert!(!is_extended_key(VK_RETURN, 0x001c));
        assert!(!is_extended_key(VK_ESCAPE, 0x0001));
        assert!(!is_extended_key(VK_F1, 0x003b));
        assert!(!is_extended_key(VK_SPACE, 0x0039));
    }

    #[test]
    fn held_escape_is_one_tap_until_physical_release() {
        let (tx, mut rx) = broadcast::channel(8);
        let watch = Watch {
            tx,
            cursor: Arc::new(AtomicU64::new(pack_point(POINT::default()))),
            escape_down: Cell::new(false),
        };
        let mut event = KBDLLHOOKSTRUCT {
            vkCode: u32::from(VK_ESCAPE),
            ..Default::default()
        };
        for flags in [0, 0, LLKHF_UP | LLKHF_INJECTED, 0, LLKHF_UP, 0] {
            event.flags = flags;
            watch.on_key(&event);
        }
        let taps = std::iter::from_fn(|| rx.try_recv().ok())
            .filter(|event| {
                matches!(event, Ok(InputEvent {
                source: InputSource::Physical, kind: InputKind::Key { key, pressed: true }, ..
            }) if key == "Escape")
            })
            .count();
        assert_eq!(taps, 2);
    }
}
