//! Mouse and keyboard through SendInput. Every event carries [`MAGIC`] so the guard knows it is ours.

use std::sync::Mutex;
use std::thread::sleep;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND, POINT};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint};
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::w;

use crate::chord::{self, Key, is_modifier};
use crate::{Cancel, HandsError, Result, Speed};

/// `dwExtraInfo` of every event this crate sends ("LFLY" in ASCII).
///
/// Must fit in 31 bits: Windows cuts the value of mouse events to 32 bits before it reaches the hooks.
pub const MAGIC: usize = 0x4C46_4C59;
const _: () = assert!(MAGIC <= i32::MAX as usize);

const STEP: Duration = Duration::from_micros(8_333);
/// Longer texts go through the clipboard.
const PASTE_ABOVE: usize = 400;
const CHUNK: usize = 16;
const CF_UNICODETEXT: u32 = 13;
/// Unassigned key. Tapping it stops a lone Alt or Win release from opening a menu.
const NEUTRAL: VIRTUAL_KEY = VIRTUAL_KEY(0xE8);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Button {
    #[default]
    Left,
    Right,
    Middle,
}

// ---------------------------------------------------------------------------------------------- sending

fn send(inputs: &[INPUT]) -> Result<()> {
    let mut rest = inputs;
    for _ in 0..5 {
        let sent = unsafe { SendInput(rest, size_of::<INPUT>() as i32) } as usize;
        rest = &rest[sent.min(rest.len())..];
        if rest.is_empty() {
            return Ok(());
        }
        sleep(Duration::from_millis(5));
    }
    Err(HandsError::Os(
        "O Windows bloqueou o mouse e o teclado. Feche o aviso de segurança ou desbloqueie a tela e tente de novo.".into(),
    ))
}

fn mouse(dx: i32, dy: i32, data: i32, flags: MOUSE_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 { mi: MOUSEINPUT { dx, dy, mouseData: data as u32, dwFlags: flags, time: 0, dwExtraInfo: MAGIC } },
    }
}

fn keyboard(vk: VIRTUAL_KEY, scan: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: vk, wScan: scan, dwFlags: flags, time: 0, dwExtraInfo: MAGIC } },
    }
}

fn is_extended(vk: VIRTUAL_KEY) -> bool {
    matches!(
        vk,
        VK_UP | VK_DOWN | VK_LEFT | VK_RIGHT | VK_HOME | VK_END | VK_PRIOR | VK_NEXT | VK_INSERT | VK_DELETE | VK_LWIN | VK_RWIN
            | VK_APPS | VK_RCONTROL | VK_RMENU | VK_SNAPSHOT | VK_DIVIDE | VK_NUMLOCK
    ) || (VK_BROWSER_BACK.0..=VK_LAUNCH_APP2.0).contains(&vk.0)
}

fn key_input(vk: VIRTUAL_KEY, down: bool) -> INPUT {
    let scan = if vk == VK_SNAPSHOT { 0x37 } else { unsafe { MapVirtualKeyW(vk.0 as u32, MAPVK_VK_TO_VSC) as u16 & 0xFF } };
    let mut flags = KEYBD_EVENT_FLAGS(0);
    if is_extended(vk) {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    if !down {
        flags |= KEYEVENTF_KEYUP;
    }
    keyboard(vk, scan, flags)
}

fn is_down(vk: VIRTUAL_KEY) -> bool {
    (unsafe { GetAsyncKeyState(vk.0 as i32) }) < 0
}

/// Keys and buttons this crate is holding right now.
static HELD: Mutex<Held> = Mutex::new(Held { keys: Vec::new(), buttons: Vec::new() });

struct Held {
    keys: Vec<VIRTUAL_KEY>,
    buttons: Vec<Button>,
}

fn held() -> std::sync::MutexGuard<'static, Held> {
    HELD.lock().unwrap_or_else(|e| e.into_inner())
}

fn press_key(vk: VIRTUAL_KEY) -> Result<()> {
    held().keys.push(vk);
    send(&[key_input(vk, true)])
}

fn release_key(vk: VIRTUAL_KEY) -> Result<()> {
    held().keys.retain(|k| *k != vk);
    send(&[key_input(vk, false)])
}

/// Presses keys in order and releases them in reverse order, also when something fails in between.
#[derive(Default)]
struct KeysDown(Vec<VIRTUAL_KEY>);

impl KeysDown {
    fn press(&mut self, vk: VIRTUAL_KEY) -> Result<()> {
        if !self.0.contains(&vk) {
            self.0.push(vk);
            press_key(vk)?;
        }
        Ok(())
    }
}

impl Drop for KeysDown {
    fn drop(&mut self) {
        while let Some(vk) = self.0.pop() {
            let _ = release_key(vk);
        }
    }
}

fn button_flags(button: Button, down: bool, swapped: bool) -> MOUSE_EVENT_FLAGS {
    // SendInput speaks physical buttons. With swapped buttons, a logical left click is the physical right one.
    let physical = match (button, swapped) {
        (Button::Left, true) => Button::Right,
        (Button::Right, true) => Button::Left,
        (other, _) => other,
    };
    match (physical, down) {
        (Button::Left, true) => MOUSEEVENTF_LEFTDOWN,
        (Button::Left, false) => MOUSEEVENTF_LEFTUP,
        (Button::Right, true) => MOUSEEVENTF_RIGHTDOWN,
        (Button::Right, false) => MOUSEEVENTF_RIGHTUP,
        (Button::Middle, true) => MOUSEEVENTF_MIDDLEDOWN,
        (Button::Middle, false) => MOUSEEVENTF_MIDDLEUP,
    }
}

fn send_button(button: Button, down: bool) -> Result<()> {
    let swapped = unsafe { GetSystemMetrics(SM_SWAPBUTTON) } != 0;
    send(&[mouse(0, 0, 0, button_flags(button, down, swapped))])
}

/// Holds a mouse button and lets it go on drop.
struct ButtonDown(Button);

impl ButtonDown {
    fn press(button: Button) -> Result<Self> {
        held().buttons.push(button);
        let guard = Self(button);
        send_button(button, true)?;
        Ok(guard)
    }
}

impl Drop for ButtonDown {
    fn drop(&mut self) {
        let was_held = {
            let mut held = held();
            let before = held.buttons.len();
            held.buttons.retain(|b| *b != self.0);
            held.buttons.len() != before
        };
        // `release_all` may have released it already.
        if was_held {
            let _ = send_button(self.0, false);
        }
    }
}

// ---------------------------------------------------------------------------------------------- mouse

pub fn cursor() -> (i32, i32) {
    let mut point = POINT::default();
    let _ = unsafe { GetCursorPos(&mut point) };
    (point.x, point.y)
}

/// Absolute coordinate of the centre of a pixel, so truncation in Windows can never land on a neighbour.
fn to_absolute(pixel: i32, origin: i32, size: i32) -> i32 {
    let size = i64::from(size.max(1));
    let offset = i64::from(pixel - origin).clamp(0, size - 1);
    (((2 * offset + 1) * 32_768) / size) as i32
}

fn send_move(x: i32, y: i32) -> Result<()> {
    let (left, top, width, height) = unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        )
    };
    let flags = MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK | MOUSEEVENTF_MOVE_NOCOALESCE;
    send(&[mouse(to_absolute(x, left, width), to_absolute(y, top, height), 0, flags)])
}

/// Nearest point that is on a monitor. Monitors of different sizes leave holes in the virtual desktop.
fn onto_monitor(x: i32, y: i32) -> (i32, i32) {
    let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    let known = unsafe { GetMonitorInfoW(MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST), &mut info) };
    if !known.as_bool() {
        return (x, y);
    }
    let r = info.rcMonitor;
    (x.clamp(r.left, r.right - 1), y.clamp(r.top, r.bottom - 1))
}

fn duration_ms(distance: f64, speed: Speed) -> f64 {
    let (low, high) = match speed {
        Speed::Fast => (20.0, 65.0),
        Speed::Balanced => (85.0, 190.0),
        Speed::Calm => (300.0, 700.0),
    };
    low + (high - low) * (distance / 1600.0).clamp(0.0, 1.0).sqrt()
}

fn ease_out(t: f64) -> f64 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3)
}

fn glide(target: (i32, i32), duration: Duration, cancel: &Cancel) -> Result<()> {
    let (from, start) = (cursor(), Instant::now());
    let (dx, dy) = (f64::from(target.0 - from.0), f64::from(target.1 - from.1));
    let mut last = from;
    loop {
        cancel.check()?;
        let t = start.elapsed().as_secs_f64() / duration.as_secs_f64();
        if t >= 1.0 {
            break;
        }
        let eased = ease_out(t);
        let at = ((f64::from(from.0) + dx * eased).round() as i32, (f64::from(from.1) + dy * eased).round() as i32);
        if at != last {
            send_move(at.0, at.1)?;
            last = at;
        }
        sleep(STEP.min(duration.saturating_sub(start.elapsed())));
    }
    send_move(target.0, target.1)
}

/// Waits a moment for the pointer to arrive and fixes the last pixel when needed.
fn land(target: (i32, i32)) -> Result<()> {
    for attempt in 0..12 {
        if cursor() == target {
            return Ok(());
        }
        if attempt == 3 || attempt == 8 {
            let _ = unsafe { SetCursorPos(target.0, target.1) };
        }
        sleep(Duration::from_millis(1));
    }
    let at = cursor();
    if (at.0 - target.0).abs() <= 1 && (at.1 - target.1).abs() <= 1 {
        return Ok(());
    }
    Err(HandsError::Os("O ponteiro não chegou ao lugar certo. Solte o mouse e tente de novo.".into()))
}

/// Glides to a physical pixel. Points outside every monitor go to the nearest visible pixel.
pub fn move_to(x: i32, y: i32, speed: Speed, cancel: &Cancel) -> Result<()> {
    cancel.check()?;
    let target = onto_monitor(x, y);
    let from = cursor();
    let distance = f64::from(target.0 - from.0).hypot(f64::from(target.1 - from.1));
    if distance >= 2.0 {
        glide(target, Duration::from_secs_f64(duration_ms(distance, speed) / 1000.0), cancel)?;
    } else {
        send_move(target.0, target.1)?;
    }
    land(target)
}

/// Clicks where the pointer is. `count` 2 is a double click.
pub fn click(button: Button, count: u32) -> Result<()> {
    let (x, y) = cursor();
    crate::windows::check_point(x, y)?;
    // Well inside the double click time of the user, but slow enough for apps to see two clicks.
    let gap = Duration::from_millis(u64::from(unsafe { GetDoubleClickTime() } / 5).clamp(20, 70));
    for index in 0..count.clamp(1, 10) {
        if index > 0 {
            sleep(gap);
        }
        let down = ButtonDown::press(button)?;
        sleep(Duration::from_millis(18));
        drop(down);
    }
    Ok(())
}

/// Drags with the left button. The button is always released, also on cancel or error.
pub fn drag(from: (i32, i32), to: (i32, i32), speed: Speed, cancel: &Cancel) -> Result<()> {
    crate::windows::check_point(from.0, from.1)?;
    move_to(from.0, from.1, speed, cancel)?;
    let target = onto_monitor(to.0, to.1);
    let distance = f64::from(target.0 - from.0).hypot(f64::from(target.1 - from.1));
    let down = ButtonDown::press(Button::Left)?;
    let result = (|| {
        cancel.sleep(Duration::from_millis(35))?;
        // A nudge past the drag threshold, so the app starts dragging before the long move.
        let nudge = |a: i32, b: i32| a + (b - a).signum() * (b - a).abs().min(6);
        send_move(nudge(from.0, target.0), nudge(from.1, target.1))?;
        cancel.sleep(Duration::from_millis(15))?;
        let duration = duration_ms(distance, speed).max(110.0) * 1.1;
        glide(target, Duration::from_secs_f64(duration / 1000.0), cancel)?;
        land(target)?;
        cancel.sleep(Duration::from_millis(45))
    })();
    drop(down);
    result
}

/// Wheel notches where the pointer is: positive is right and down.
pub fn scroll(horizontal: i32, vertical: i32) -> Result<()> {
    let (x, y) = cursor();
    crate::windows::check_point(x, y)?;
    let step = WHEEL_DELTA as i32;
    for _ in 0..vertical.unsigned_abs().min(100) {
        send(&[mouse(0, 0, -step * vertical.signum(), MOUSEEVENTF_WHEEL)])?;
        sleep(Duration::from_millis(8));
    }
    for _ in 0..horizontal.unsigned_abs().min(100) {
        send(&[mouse(0, 0, step * horizontal.signum(), MOUSEEVENTF_HWHEEL)])?;
        sleep(Duration::from_millis(8));
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------- keyboard

#[derive(Debug, PartialEq, Eq)]
enum Piece {
    Text(String),
    Newline,
    Tab,
}

/// Splits into chunks of whole characters, with line breaks and tabs as their own keys.
fn pieces(text: &str) -> Vec<Piece> {
    let mut out = Vec::new();
    let mut run = String::new();
    let mut length = 0;
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        let key = match ch {
            '\r' => {
                chars.next_if_eq(&'\n');
                Some(Piece::Newline)
            }
            '\n' => Some(Piece::Newline),
            '\t' => Some(Piece::Tab),
            ch if ch.is_control() => continue,
            ch => {
                run.push(ch);
                length += 1;
                None
            }
        };
        if (key.is_some() || length == CHUNK) && !run.is_empty() {
            out.push(Piece::Text(std::mem::take(&mut run)));
        }
        if run.is_empty() {
            length = 0;
        }
        out.extend(key);
    }
    if !run.is_empty() {
        out.push(Piece::Text(run));
    }
    out
}

fn unicode_inputs(text: &str) -> Vec<INPUT> {
    text.encode_utf16()
        .flat_map(|unit| {
            [
                keyboard(VIRTUAL_KEY(0), unit, KEYEVENTF_UNICODE),
                keyboard(VIRTUAL_KEY(0), unit, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP),
            ]
        })
        .collect()
}

/// Types into the focused control. "\n" is Shift+Enter, because Enter alone sends messages in chat apps.
pub fn type_text(text: &str, cancel: &Cancel) -> Result<()> {
    cancel.check()?;
    crate::windows::check_foreground()?;
    release_modifiers();
    if text.chars().count() > PASTE_ABOVE && paste(text, cancel)? {
        return Ok(());
    }
    for piece in pieces(text) {
        cancel.check()?;
        match piece {
            Piece::Text(run) => send(&unicode_inputs(&run))?,
            Piece::Newline => tap(&[VK_LSHIFT], &[VK_RETURN], 1)?,
            Piece::Tab => tap(&[], &[VK_TAB], 1)?,
        }
        sleep(Duration::from_millis(5));
    }
    Ok(())
}

fn tap(modifiers: &[VIRTUAL_KEY], keys: &[VIRTUAL_KEY], repeat: u32) -> Result<()> {
    let mut mods = KeysDown::default();
    for vk in modifiers {
        mods.press(*vk)?;
    }
    if !modifiers.is_empty() {
        sleep(Duration::from_millis(8));
    }
    for index in 0..repeat.clamp(1, 100) {
        if index > 0 {
            sleep(Duration::from_millis(25));
        }
        let mut down = KeysDown::default();
        for vk in keys {
            down.press(*vk)?;
        }
        sleep(Duration::from_millis(12));
    }
    Ok(())
}

/// Key and extra modifiers that produce a character on the keyboard layout of the focused window.
fn char_keys(ch: char) -> Option<(VIRTUAL_KEY, Vec<VIRTUAL_KEY>)> {
    let mut units = [0u16; 2];
    let [unit] = ch.encode_utf16(&mut units) else { return None };
    let scan = unsafe {
        let thread = GetWindowThreadProcessId(GetForegroundWindow(), None);
        VkKeyScanExW(*unit, GetKeyboardLayout(thread))
    };
    let (vk, state) = (scan as u16 & 0xFF, (scan as u16 >> 8) & 0xFF);
    if scan == -1 || vk == 0xFF {
        // Layouts without Latin letters still answer Ctrl+C by the key code.
        return ch.is_ascii_alphanumeric().then(|| (VIRTUAL_KEY(ch.to_ascii_uppercase() as u16), Vec::new()));
    }
    let extra = [(1, VK_LSHIFT), (2, VK_LCONTROL), (4, VK_LMENU)];
    Some((VIRTUAL_KEY(vk), extra.into_iter().filter(|(bit, _)| state & bit != 0).map(|(_, vk)| vk).collect()))
}

/// Presses a combination such as "ctrl+shift+t". With `repeat`, modifiers stay down between taps.
pub fn key_chord(chord: &str, repeat: u32) -> Result<()> {
    let parsed = chord::parse(chord)?;
    let has = |vk| parsed.modifiers.contains(&vk);
    // Windows ignores these two when they come from a program.
    if has(VK_LWIN) && parsed.keys == [Key::Char('l')] {
        return crate::system::run(crate::SystemAction::Lock).map(drop);
    }
    if has(VK_LCONTROL) && has(VK_LMENU) && parsed.keys == [Key::Vk(VK_DELETE)] {
        return Err(HandsError::Os("O Windows só aceita Ctrl+Alt+Del do teclado de verdade. Aperte você mesmo.".into()));
    }
    crate::windows::check_foreground()?;

    let mut modifiers = parsed.modifiers.clone();
    let mut keys = Vec::new();
    for key in &parsed.keys {
        match *key {
            Key::Vk(vk) => keys.push(vk),
            Key::Char(ch) => match char_keys(ch) {
                Some((vk, extra)) => {
                    for vk in extra {
                        if !modifiers.contains(&vk) {
                            modifiers.push(vk);
                        }
                    }
                    keys.push(vk);
                }
                None if parsed.modifiers.is_empty() && parsed.keys.len() == 1 => {
                    for _ in 0..repeat.clamp(1, 100) {
                        send(&unicode_inputs(&ch.to_string()))?;
                        sleep(Duration::from_millis(25));
                    }
                    return Ok(());
                }
                None => {
                    return Err(HandsError::NotFound(format!("O teclado atual não tem a tecla “{ch}”. Use outro atalho.")));
                }
            },
        }
    }
    // A modifier alone, such as "win", is a tap of that key.
    if keys.is_empty()
        && let Some(last) = modifiers.pop()
    {
        keys.push(last);
    }
    release_stray_modifiers(&modifiers);
    tap(&modifiers, &keys, repeat)
}

const MODIFIERS: [VIRTUAL_KEY; 8] = [VK_LCONTROL, VK_RCONTROL, VK_LSHIFT, VK_RSHIFT, VK_LMENU, VK_RMENU, VK_LWIN, VK_RWIN];

fn release_stray_modifiers(wanted: &[VIRTUAL_KEY]) {
    for vk in MODIFIERS {
        if is_down(vk) && !wanted.contains(&vk) {
            if matches!(vk, VK_LMENU | VK_RMENU | VK_LWIN | VK_RWIN) {
                let _ = send(&[key_input(NEUTRAL, true), key_input(NEUTRAL, false)]);
            }
            let _ = release_key(vk);
        }
    }
}

/// Lets go of modifiers that are still down, e.g. from the hotkey, so text does not become shortcuts.
fn release_modifiers() {
    release_stray_modifiers(&[]);
}

/// Releases every button and key that is held. Safe to call at any time from any thread.
pub fn release_all() {
    let (keys, buttons) = {
        let mut held = held();
        (std::mem::take(&mut held.keys), std::mem::take(&mut held.buttons))
    };
    for button in [Button::Left, Button::Right, Button::Middle] {
        let vk = match button {
            Button::Left => VK_LBUTTON,
            Button::Right => VK_RBUTTON,
            Button::Middle => VK_MBUTTON,
        };
        // GetAsyncKeyState speaks physical buttons.
        if buttons.contains(&button) {
            let _ = send_button(button, false);
        } else if is_down(vk) {
            let _ = send(&[mouse(0, 0, 0, button_flags(button, false, false))]);
        }
    }
    for vk in keys.into_iter().rev().filter(|vk| !is_modifier(*vk)) {
        let _ = send(&[key_input(vk, false)]);
    }
    release_modifiers();
}

/// Taps Alt around `action`. Windows then accepts a foreground change from a background process.
pub(crate) fn with_alt_tap(action: impl FnOnce()) {
    let mut alt = KeysDown::default();
    let _ = alt.press(VK_LMENU);
    let _ = send(&[key_input(NEUTRAL, true), key_input(NEUTRAL, false)]);
    action();
}

pub(crate) fn tap_key(vk: VIRTUAL_KEY) -> Result<()> {
    tap(&[], &[vk], 1)
}

// ---------------------------------------------------------------------------------------------- clipboard

struct Clipboard {
    owner: Option<HWND>,
}

impl Clipboard {
    fn open() -> Option<Self> {
        let owner = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("Static"),
                w!(""),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                None,
                None,
            )
            .ok()
        };
        for _ in 0..15 {
            if unsafe { OpenClipboard(owner) }.is_ok() {
                return Some(Self { owner });
            }
            sleep(Duration::from_millis(10));
        }
        if let Some(hwnd) = owner {
            let _ = unsafe { DestroyWindow(hwnd) };
        }
        None
    }

    fn text(&self, max_units: usize) -> Option<Vec<u16>> {
        unsafe {
            let handle = GetClipboardData(CF_UNICODETEXT).ok()?;
            if handle.0.is_null() {
                return None;
            }
            let memory = HGLOBAL(handle.0);
            let data = GlobalLock(memory) as *const u16;
            if data.is_null() {
                return None;
            }
            let size = (GlobalSize(memory) / 2).min(max_units);
            if size == 0 {
                let _ = GlobalUnlock(memory);
                return Some(Vec::new());
            }
            let units = std::slice::from_raw_parts(data, size);
            let end = units.iter().position(|u| *u == 0).unwrap_or(units.len());
            let copy = units[..end].to_vec();
            let _ = GlobalUnlock(memory);
            Some(copy)
        }
    }

    fn put(format: u32, units: &[u16]) -> bool {
        unsafe {
            let Ok(memory) = GlobalAlloc(GMEM_MOVEABLE, (units.len() + 1) * 2) else { return false };
            let data = GlobalLock(memory) as *mut u16;
            if data.is_null() {
                let _ = GlobalFree(Some(memory));
                return false;
            }
            std::ptr::copy_nonoverlapping(units.as_ptr(), data, units.len());
            data.add(units.len()).write(0);
            let _ = GlobalUnlock(memory);
            if SetClipboardData(format, Some(HANDLE(memory.0))).is_err() {
                let _ = GlobalFree(Some(memory));
                return false;
            }
            true
        }
    }

    /// Replaces the content and keeps it out of the Win+V history.
    fn set(&self, units: &[u16]) -> bool {
        if self.owner.is_none() || unsafe { EmptyClipboard() }.is_err() {
            return false;
        }
        let private = unsafe { RegisterClipboardFormatW(w!("ExcludeClipboardContentFromMonitorProcessing")) };
        Self::put(CF_UNICODETEXT, units) && (private == 0 || Self::put(private, &[]))
    }
}

impl Drop for Clipboard {
    fn drop(&mut self) {
        let _ = unsafe { CloseClipboard() };
        if let Some(hwnd) = self.owner.take() {
            let _ = unsafe { DestroyWindow(hwnd) };
        }
    }
}

/// Reads plain Unicode text from the Windows clipboard, truncated to `max_chars`.
pub fn read_clipboard_text(max_chars: usize) -> Result<(String, bool)> {
    let clipboard = Clipboard::open().ok_or_else(|| HandsError::Os("Could not open the Windows clipboard.".into()))?;
    let limit = max_chars.min(16_000);
    // Read at most one extra code unit past UTF-16 worst case (2 units per char) so we detect truncation without copying unbounded clipboard blobs.
    let cap_units = limit.saturating_mul(2).saturating_add(1);
    let Some(units) = clipboard.text(cap_units) else {
        return Ok((String::new(), false));
    };
    let hit_unit_cap = units.len() >= cap_units;
    let text = String::from_utf16_lossy(&units);
    let truncated = hit_unit_cap || text.chars().count() > limit;
    Ok((text.chars().take(limit).collect(), truncated))
}

/// Writes plain Unicode text to the Windows clipboard (max 64 KiB chars).
pub fn write_clipboard_text(text: &str) -> Result<()> {
    let clipboard = Clipboard::open().ok_or_else(|| HandsError::Os("Could not open the Windows clipboard.".into()))?;
    let text = text.split('\0').next().unwrap_or_default();
    let units: Vec<u16> = text.chars().take(65_536).collect::<String>().encode_utf16().collect();
    if clipboard.set(&units) {
        Ok(())
    } else {
        Err(HandsError::Os("Could not write to the Windows clipboard.".into()))
    }
}

/// Pastes and puts the previous text back. `false` means nothing was pasted and the text should be typed:
/// the clipboard is busy, or holds something like an image that could not be restored.
fn paste(text: &str, cancel: &Cancel) -> Result<bool> {
    const MAX_BACKUP_UNITS: usize = 1_048_576;
    let units: Vec<u16> = text.replace("\r\n", "\n").replace('\n', "\r\n").encode_utf16().filter(|u| *u != 0).collect();
    let previous = {
        let Some(clipboard) = Clipboard::open() else { return Ok(false) };
        let previous = clipboard.text(MAX_BACKUP_UNITS);
        if previous.as_ref().is_some_and(|p| p.len() >= MAX_BACKUP_UNITS) {
            return Ok(false);
        }
        if previous.is_none() && unsafe { CountClipboardFormats() } > 0 {
            return Ok(false);
        }
        if !clipboard.set(&units) {
            clipboard.set(previous.as_deref().unwrap_or_default());
            return Ok(false);
        }
        previous
    };
    let ours = unsafe { GetClipboardSequenceNumber() };
    let result = cancel.check().and_then(|()| tap(&[VK_LCONTROL], &[VIRTUAL_KEY(b'V' as u16)], 1));
    if result.is_ok() {
        // The app reads the clipboard some time after the keys arrive.
        sleep(Duration::from_millis(450));
    }
    // Someone else copied something meanwhile: theirs wins.
    if unsafe { GetClipboardSequenceNumber() } == ours
        && let Some(clipboard) = Clipboard::open()
    {
        match previous {
            Some(previous) => {
                clipboard.set(&previous);
            }
            None => {
                let _ = unsafe { EmptyClipboard() };
            }
        }
    }
    result.map(|()| true)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Both readings of the documentation (65536 and 65535 steps) must give the same pixel.
    #[test]
    fn absolute_coordinates_hit_the_exact_pixel() {
        for (origin, size) in [(0, 1920), (0, 1080), (-1920, 5760), (-1080, 2520), (0, 3840), (-2560, 6000), (0, 7680), (0, 1366)] {
            for pixel in origin..origin + size {
                let absolute = i64::from(to_absolute(pixel, origin, size));
                assert!((0..=65_535).contains(&absolute));
                for steps in [65_535, 65_536] {
                    assert_eq!(absolute * i64::from(size) / steps + i64::from(origin), i64::from(pixel), "{origin} {size}");
                }
            }
        }
    }

    #[test]
    fn absolute_coordinates_stay_on_the_desktop() {
        assert_eq!(to_absolute(-50, 0, 1920), to_absolute(0, 0, 1920));
        assert_eq!(to_absolute(5000, 0, 1920), to_absolute(1919, 0, 1920));
    }

    #[test]
    fn durations_follow_distance_and_speed() {
        for (speed, low, high) in [(Speed::Fast, 20.0, 65.0), (Speed::Balanced, 85.0, 190.0), (Speed::Calm, 300.0, 700.0)] {
            assert_eq!(duration_ms(0.0, speed), low);
            assert_eq!(duration_ms(9000.0, speed), high);
            assert!(duration_ms(300.0, speed) < duration_ms(900.0, speed));
        }
        assert_eq!((ease_out(0.0), ease_out(1.0)), (0.0, 1.0));
        assert!(ease_out(0.5) > 0.5);
    }

    #[test]
    fn text_is_split_into_chunks_and_keys() {
        let text = |t: &str| Piece::Text(t.into());
        assert_eq!(pieces("a\r\nb\n\tc"), [text("a"), Piece::Newline, text("b"), Piece::Newline, Piece::Tab, text("c")]);
        assert_eq!(pieces(&"x".repeat(33)), [text(&"x".repeat(16)), text(&"x".repeat(16)), text("x")]);
        assert_eq!(pieces(&"😀".repeat(17)), [text(&"😀".repeat(16)), text("😀")]);
        assert!(pieces("").is_empty());
    }

    #[test]
    fn unicode_uses_tagged_surrogate_pairs() {
        let inputs = unicode_inputs("😀");
        let keys: Vec<KEYBDINPUT> = inputs.iter().map(|i| unsafe { i.Anonymous.ki }).collect();
        assert_eq!(keys.iter().map(|k| k.wScan).collect::<Vec<_>>(), [0xD83D, 0xD83D, 0xDE00, 0xDE00]);
        assert!(keys.iter().all(|k| k.dwExtraInfo == MAGIC && k.dwFlags.contains(KEYEVENTF_UNICODE)));
    }

    #[test]
    fn navigation_keys_are_extended_and_have_scan_codes() {
        for vk in [VK_UP, VK_DELETE, VK_LWIN, VK_PRIOR, VK_VOLUME_UP, VK_MEDIA_NEXT_TRACK] {
            let key = unsafe { key_input(vk, true).Anonymous.ki };
            assert!(key.dwFlags.contains(KEYEVENTF_EXTENDEDKEY), "{vk:?}");
        }
        let enter = unsafe { key_input(VK_RETURN, false).Anonymous.ki };
        assert_eq!((enter.wScan, enter.dwFlags), (0x1C, KEYEVENTF_KEYUP));
    }

    #[test]
    fn swapped_buttons() {
        assert_eq!(button_flags(Button::Left, true, true), MOUSEEVENTF_RIGHTDOWN);
        assert_eq!(button_flags(Button::Right, false, true), MOUSEEVENTF_LEFTUP);
        assert_eq!(button_flags(Button::Middle, true, true), MOUSEEVENTF_MIDDLEDOWN);
    }
}
