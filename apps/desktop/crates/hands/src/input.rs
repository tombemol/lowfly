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
const FAST_CHUNK: usize = 64;
const WHEEL_BATCH: usize = 4;
const CF_UNICODETEXT: u32 = 13;
/// Longest wait for the user to let go of the keys of a shortcut.
const RELEASE_TIMEOUT: Duration = Duration::from_secs(1);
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

fn blocked_error() -> HandsError {
    HandsError::Os(
        "O Windows bloqueou o mouse e o teclado. Feche o aviso de segurança ou desbloqueie a tela e tente de novo.".into(),
    )
}

fn check_injection(cancel: &Cancel) -> Result<()> {
    cancel.check()?;
    if crate::guard::user_active() {
        return Err(HandsError::Os("user_active: o usuário assumiu o mouse ou o teclado.".into()));
    }
    Ok(())
}

fn send_raw(inputs: &[INPUT]) -> Result<()> {
    let mut rest = inputs;
    for _ in 0..5 {
        let sent = unsafe { SendInput(rest, size_of::<INPUT>() as i32) } as usize;
        rest = &rest[sent.min(rest.len())..];
        if rest.is_empty() {
            return Ok(());
        }
        sleep(Duration::from_millis(5));
    }
    Err(blocked_error())
}

fn send_checked(inputs: &[INPUT], cancel: &Cancel) -> Result<()> {
    let mut rest = inputs;
    for _ in 0..5 {
        check_injection(cancel)?;
        let sent = unsafe { SendInput(rest, size_of::<INPUT>() as i32) } as usize;
        rest = &rest[sent.min(rest.len())..];
        if rest.is_empty() {
            return Ok(());
        }
        sleep(Duration::from_millis(5));
    }
    Err(blocked_error())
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

/// Keys and buttons that LowFly itself pressed and has not released yet.
/// Tracking counts guarantees `release_all` never releases physical inputs held by the user.
static HELD: Mutex<Held> = Mutex::new(Held { keys: Vec::new(), buttons: [0; 3] });

struct Held {
    keys: Vec<(u16, u32)>,
    buttons: [u32; 3],
}

impl Held {
    fn key_down(&mut self, vk: VIRTUAL_KEY) {
        if let Some((_, count)) = self.keys.iter_mut().find(|(code, _)| *code == vk.0) {
            *count += 1;
        } else {
            self.keys.push((vk.0, 1));
        }
    }

    fn key_up(&mut self, vk: VIRTUAL_KEY) -> bool {
        if let Some(idx) = self.keys.iter().position(|(code, _)| *code == vk.0) {
            if self.keys[idx].1 > 1 {
                self.keys[idx].1 -= 1;
            } else {
                self.keys.remove(idx);
            }
            true
        } else {
            false
        }
    }

    fn button_index(button: Button) -> usize {
        match button {
            Button::Left => 0,
            Button::Right => 1,
            Button::Middle => 2,
        }
    }

    fn button_down(&mut self, button: Button) {
        self.buttons[Self::button_index(button)] += 1;
    }

    fn button_up(&mut self, button: Button) -> bool {
        let slot = &mut self.buttons[Self::button_index(button)];
        if *slot > 0 {
            *slot -= 1;
            true
        } else {
            false
        }
    }

    fn take_all(&mut self) -> (Vec<VIRTUAL_KEY>, Vec<Button>) {
        let keys = std::mem::take(&mut self.keys).into_iter().map(|(vk, _)| VIRTUAL_KEY(vk)).collect();
        let mut buttons = Vec::new();
        for button in [Button::Left, Button::Right, Button::Middle] {
            let slot = &mut self.buttons[Self::button_index(button)];
            if *slot > 0 {
                *slot = 0;
                buttons.push(button);
            }
        }
        (keys, buttons)
    }

    fn take_owned_modifiers(&mut self, wanted: &[VIRTUAL_KEY]) -> Vec<VIRTUAL_KEY> {
        let mut taken = Vec::new();
        let mut idx = 0;
        while idx < self.keys.len() {
            let vk = VIRTUAL_KEY(self.keys[idx].0);
            if is_modifier(vk) && !wanted.contains(&vk) {
                self.keys.remove(idx);
                taken.push(vk);
            } else {
                idx += 1;
            }
        }
        taken
    }
}

fn held() -> std::sync::MutexGuard<'static, Held> {
    HELD.lock().unwrap_or_else(|e| e.into_inner())
}

fn press_key(vk: VIRTUAL_KEY, cancel: &Cancel) -> Result<()> {
    check_injection(cancel)?;
    held().key_down(vk);
    if let Err(err) = send_raw(&[key_input(vk, true)]) {
        held().key_up(vk);
        return Err(err);
    }
    Ok(())
}

fn release_key(vk: VIRTUAL_KEY) -> Result<()> {
    if held().key_up(vk) {
        send_raw(&[key_input(vk, false)])
    } else {
        Ok(())
    }
}

/// Presses keys in order and releases them in reverse order, also when something fails in between.
#[derive(Default)]
struct KeysDown(Vec<VIRTUAL_KEY>);

impl KeysDown {
    fn press(&mut self, vk: VIRTUAL_KEY, cancel: &Cancel) -> Result<()> {
        if !self.0.contains(&vk) {
            press_key(vk, cancel)?;
            self.0.push(vk);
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

fn send_button_raw(button: Button, down: bool) -> Result<()> {
    let swapped = unsafe { GetSystemMetrics(SM_SWAPBUTTON) } != 0;
    send_raw(&[mouse(0, 0, 0, button_flags(button, down, swapped))])
}

/// Sends a single button down+up atomically in one `SendInput` batch.
/// If only down is delivered, releases the button unconditionally or keeps it owned for `release_all`.
fn send_button_click(button: Button, cancel: &Cancel) -> Result<()> {
    let swapped = unsafe { GetSystemMetrics(SM_SWAPBUTTON) } != 0;
    let pair = [
        mouse(0, 0, 0, button_flags(button, true, swapped)),
        mouse(0, 0, 0, button_flags(button, false, swapped)),
    ];
    let mut down_sent = false;
    let mut rest = &pair[..];
    for attempt in 0..5 {
        if attempt > 0 {
            sleep(Duration::from_millis(5));
        }
        if !down_sent {
            check_injection(cancel)?;
        }
        let sent = unsafe { SendInput(rest, size_of::<INPUT>() as i32) } as usize;
        let consumed = sent.min(rest.len());
        if !down_sent && consumed == 1 {
            down_sent = true;
            held().button_down(button);
        }
        rest = &rest[consumed..];
        if rest.is_empty() {
            if down_sent {
                held().button_up(button);
            }
            return Ok(());
        }
    }
    Err(blocked_error())
}

/// Holds a mouse button and lets it go on drop.
struct ButtonDown(Button);

impl ButtonDown {
    fn press(button: Button, cancel: &Cancel) -> Result<Self> {
        check_injection(cancel)?;
        held().button_down(button);
        let guard = Self(button);
        if let Err(err) = send_button_raw(button, true) {
            held().button_up(button);
            std::mem::forget(guard);
            return Err(err);
        }
        Ok(guard)
    }
}

impl Drop for ButtonDown {
    fn drop(&mut self) {
        // `release_all` may have released it already.
        if held().button_up(self.0) {
            let _ = send_button_raw(self.0, false);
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

fn send_move_checked(x: i32, y: i32, cancel: &Cancel) -> Result<()> {
    let (left, top, width, height) = unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        )
    };
    let flags = MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK | MOUSEEVENTF_MOVE_NOCOALESCE;
    send_checked(&[mouse(to_absolute(x, left, width), to_absolute(y, top, height), 0, flags)], cancel)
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
        Speed::Fast => (0.0, 4.0),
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
        check_injection(cancel)?;
        let t = start.elapsed().as_secs_f64() / duration.as_secs_f64();
        if t >= 1.0 {
            break;
        }
        let eased = ease_out(t);
        let at = ((f64::from(from.0) + dx * eased).round() as i32, (f64::from(from.1) + dy * eased).round() as i32);
        if at != last {
            send_move_checked(at.0, at.1, cancel)?;
            last = at;
        }
        sleep(STEP.min(duration.saturating_sub(start.elapsed())));
    }
    send_move_checked(target.0, target.1, cancel)
}

/// Waits a moment for the pointer to arrive and fixes the last pixel when needed.
fn land_checked(target: (i32, i32), max_attempts: u32, cancel: &Cancel) -> Result<()> {
    for attempt in 0..max_attempts {
        if cursor() == target {
            return Ok(());
        }
        check_injection(cancel)?;
        if (max_attempts <= 4 && attempt == 1) || attempt == 3 || attempt == 8 {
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
/// In `Speed::Fast`, snaps directly in 0–4 ms.
pub fn move_to(x: i32, y: i32, speed: Speed, cancel: &Cancel) -> Result<()> {
    check_injection(cancel)?;
    let target = onto_monitor(x, y);
    if speed == Speed::Fast {
        send_move_checked(target.0, target.1, cancel)?;
        return land_checked(target, 4, cancel);
    }
    let from = cursor();
    let distance = f64::from(target.0 - from.0).hypot(f64::from(target.1 - from.1));
    if distance >= 2.0 {
        glide(target, Duration::from_secs_f64(duration_ms(distance, speed) / 1000.0), cancel)?;
    } else {
        send_move_checked(target.0, target.1, cancel)?;
    }
    land_checked(target, 12, cancel)
}

/// Clicks where the pointer is. `count` 2 is a double click.
pub fn click(button: Button, count: u32) -> Result<()> {
    click_checked(button, count, &Cancel::new())
}

/// Cancellable click checking `cancel` and `guard::user_active()` before every `SendInput` batch and inter-click delay.
pub fn click_checked(button: Button, count: u32, cancel: &Cancel) -> Result<()> {
    check_injection(cancel)?;
    let (x, y) = cursor();
    crate::windows::check_point(x, y)?;
    // Well inside the double click time of the user, but slow enough for apps to see two clicks.
    let gap = Duration::from_millis(u64::from(unsafe { GetDoubleClickTime() } / 5).clamp(20, 70));
    for index in 0..count.clamp(1, 10) {
        if index > 0 {
            check_injection(cancel)?;
            cancel.sleep(gap)?;
            check_injection(cancel)?;
        }
        send_button_click(button, cancel)?;
    }
    Ok(())
}

/// Drags with the left button. The button is always released, also on cancel or error.
pub fn drag(from: (i32, i32), to: (i32, i32), speed: Speed, cancel: &Cancel) -> Result<()> {
    crate::windows::check_point(from.0, from.1)?;
    crate::windows::check_point(to.0, to.1)?;
    let target = onto_monitor(to.0, to.1);
    if target != to {
        crate::windows::check_point(target.0, target.1)?;
    }
    move_to(from.0, from.1, speed, cancel)?;
    let distance = f64::from(target.0 - from.0).hypot(f64::from(target.1 - from.1));
    let down = ButtonDown::press(Button::Left, cancel)?;
    let result = (|| {
        cancel.sleep(Duration::from_millis(35))?;
        // A nudge past the drag threshold, so the app starts dragging before the long move.
        let nudge = |a: i32, b: i32| a + (b - a).signum() * (b - a).abs().min(6);
        send_move_checked(nudge(from.0, target.0), nudge(from.1, target.1), cancel)?;
        cancel.sleep(Duration::from_millis(15))?;
        let duration = duration_ms(distance, speed).max(110.0) * 1.1;
        glide(target, Duration::from_secs_f64(duration / 1000.0), cancel)?;
        land_checked(target, if speed == Speed::Fast { 4 } else { 12 }, cancel)?;
        cancel.sleep(Duration::from_millis(45))
    })();
    drop(down);
    result
}

/// Wheel notches where the pointer is: positive is right and down.
pub fn scroll(horizontal: i32, vertical: i32) -> Result<()> {
    scroll_checked(horizontal, vertical, &Cancel::new())
}

/// Cancellable wheel scroll that batches wheel events safely while checking `cancel` and `guard::user_active()` before every batch.
pub fn scroll_checked(horizontal: i32, vertical: i32, cancel: &Cancel) -> Result<()> {
    check_injection(cancel)?;
    let (x, y) = cursor();
    crate::windows::check_point(x, y)?;
    let step = WHEEL_DELTA as i32;
    let send_axis = |notches: i32, data: i32, flags: MOUSE_EVENT_FLAGS| -> Result<()> {
        let mut remaining = notches.unsigned_abs().min(100) as usize;
        let mut batch = Vec::with_capacity(WHEEL_BATCH);
        while remaining > 0 {
            check_injection(cancel)?;
            let count = remaining.min(WHEEL_BATCH);
            batch.clear();
            for _ in 0..count {
                batch.push(mouse(0, 0, data, flags));
            }
            send_checked(&batch, cancel)?;
            remaining -= count;
            if remaining > 0 {
                sleep(Duration::from_millis(2));
            }
        }
        Ok(())
    };
    send_axis(vertical, -step * vertical.signum(), MOUSEEVENTF_WHEEL)?;
    send_axis(horizontal, step * horizontal.signum(), MOUSEEVENTF_HWHEEL)?;
    Ok(())
}

// ---------------------------------------------------------------------------------------------- keyboard

#[derive(Debug, PartialEq, Eq)]
enum Piece {
    Text(String),
    Newline,
    Tab,
}

/// True when `text` contains key-like control characters (`\n`, `\r`, `\t`).
pub fn contains_control_keys(text: &str) -> bool {
    text.chars().any(|ch| matches!(ch, '\n' | '\r' | '\t'))
}

fn verify_hwnd(expected_hwnd: Option<isize>) -> Result<()> {
    if let Some(expected) = expected_hwnd {
        let actual = unsafe { GetForegroundWindow() }.0 as isize;
        if actual != expected {
            return Err(HandsError::Os(format!(
                "focus_changed: A janela ativa mudou antes de digitar (esperado {expected:#x}, atual {actual:#x})."
            )));
        }
    }
    Ok(())
}

/// Splits into chunks of whole characters, with line breaks and tabs as their own keys.
fn pieces_with_chunk(text: &str, chunk_size: usize) -> Vec<Piece> {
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
        if (key.is_some() || length == chunk_size) && !run.is_empty() {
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

#[cfg(test)]
fn pieces(text: &str) -> Vec<Piece> {
    pieces_with_chunk(text, CHUNK)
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

fn type_chunks(
    text: &str,
    chunk_size: usize,
    pause: Duration,
    expected_hwnd: Option<isize>,
    cancel: &Cancel,
) -> Result<()> {
    for piece in pieces_with_chunk(text, chunk_size) {
        check_injection(cancel)?;
        verify_hwnd(expected_hwnd)?;
        match piece {
            Piece::Text(run) => send_checked(&unicode_inputs(&run), cancel)?,
            Piece::Newline => tap_atomic(&[VK_LSHIFT], &[VK_RETURN], cancel)?,
            Piece::Tab => tap_atomic(&[], &[VK_TAB], cancel)?,
        }
        if !pause.is_zero() {
            sleep(pause);
        }
    }
    Ok(())
}

/// Types into the focused control. "\n" is Shift+Enter, because Enter alone sends messages in chat apps.
pub fn type_text(text: &str, cancel: &Cancel) -> Result<()> {
    type_text_with_speed(text, Speed::Balanced, cancel)
}

/// Types with bounded Unicode batch sizing tuned for `speed`.
pub fn type_text_with_speed(text: &str, speed: Speed, cancel: &Cancel) -> Result<()> {
    check_injection(cancel)?;
    crate::windows::check_foreground()?;
    free_modifiers(cancel)?;
    if text.chars().count() > PASTE_ABOVE && paste_checked(text, None, cancel)? {
        return Ok(());
    }
    let (chunk_size, pause) = match speed {
        Speed::Fast => (FAST_CHUNK, Duration::from_millis(1)),
        Speed::Balanced | Speed::Calm => (CHUNK, Duration::from_millis(5)),
    };
    type_chunks(text, chunk_size, pause, None, cancel)
}

/// Injects text after verifying foreground HWND matches `expected_hwnd` (when `Some`).
/// Used by Dictation Mode to guarantee text never lands in a different window.
pub fn inject_text_verified(
    text: &str,
    use_paste: bool,
    expected_hwnd: Option<isize>,
    cancel: &Cancel,
) -> Result<()> {
    check_injection(cancel)?;
    verify_hwnd(expected_hwnd)?;
    crate::windows::check_foreground()?;
    free_modifiers(cancel)?;
    if use_paste && paste_checked(text, expected_hwnd, cancel)? {
        return Ok(());
    }
    type_chunks(text, FAST_CHUNK, Duration::from_millis(1), expected_hwnd, cancel)
}

/// Returns keys (in release order) that were sent down but not yet released when `SendInput` accepted only `sent_count` entries.
fn unreleased_after_partial(down_seq: &[VIRTUAL_KEY], up_seq: &[VIRTUAL_KEY], sent_count: usize) -> Vec<VIRTUAL_KEY> {
    let down_sent = sent_count.min(down_seq.len());
    let up_sent = sent_count.saturating_sub(down_seq.len()).min(up_seq.len());
    let mut still_down: Vec<VIRTUAL_KEY> = down_seq[..down_sent].to_vec();
    for released in &up_seq[..up_sent] {
        if let Some(pos) = still_down.iter().rposition(|vk| vk == released) {
            still_down.remove(pos);
        }
    }
    still_down.reverse();
    still_down
}

/// Sends a single modifier+key chord as one atomic `SendInput` batch, safely cleaning up partial sends.
fn tap_atomic(modifiers: &[VIRTUAL_KEY], keys: &[VIRTUAL_KEY], cancel: &Cancel) -> Result<()> {
    let mut down_seq = Vec::with_capacity(modifiers.len() + keys.len());
    let mut up_seq = Vec::with_capacity(modifiers.len() + keys.len());
    for vk in modifiers {
        if !down_seq.contains(vk) {
            down_seq.push(*vk);
        }
    }
    for vk in keys {
        if !down_seq.contains(vk) {
            down_seq.push(*vk);
        }
    }
    for vk in down_seq.iter().rev() {
        up_seq.push(*vk);
    }
    let mut inputs = Vec::with_capacity(down_seq.len() + up_seq.len());
    for vk in &down_seq {
        inputs.push(key_input(*vk, true));
    }
    for vk in &up_seq {
        inputs.push(key_input(*vk, false));
    }
    let mut total_sent = 0usize;
    let mut rest = &inputs[..];
    for attempt in 0..5 {
        if attempt > 0 {
            sleep(Duration::from_millis(5));
        }
        if total_sent == 0 {
            check_injection(cancel)?;
        }
        let sent = unsafe { SendInput(rest, size_of::<INPUT>() as i32) } as usize;
        total_sent += sent.min(rest.len());
        rest = &rest[sent.min(rest.len())..];
        if rest.is_empty() {
            return Ok(());
        }
    }
    // Partial send: record still-pressed keys so `release_all` can release ONLY our keys.
    let mut state = held();
    for vk in unreleased_after_partial(&down_seq, &up_seq, total_sent) {
        state.key_down(vk);
    }
    Err(blocked_error())
}

fn tap(modifiers: &[VIRTUAL_KEY], keys: &[VIRTUAL_KEY], repeat: u32, cancel: &Cancel) -> Result<()> {
    let repeat = repeat.clamp(1, 100);
    if repeat == 1 {
        return tap_atomic(modifiers, keys, cancel);
    }
    let mut mods = KeysDown::default();
    for vk in modifiers {
        mods.press(*vk, cancel)?;
    }
    if !modifiers.is_empty() {
        cancel.sleep(Duration::from_millis(8))?;
    }
    for index in 0..repeat {
        if index > 0 {
            cancel.sleep(Duration::from_millis(25))?;
        }
        check_injection(cancel)?;
        let mut down = KeysDown::default();
        for vk in keys {
            down.press(*vk, cancel)?;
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
    key_chord_checked(chord, repeat, &Cancel::new())
}

/// Cancellable key chord checking `cancel` and `guard::user_active()` before every `SendInput` batch.
pub fn key_chord_checked(chord: &str, repeat: u32, cancel: &Cancel) -> Result<()> {
    check_injection(cancel)?;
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
                    for index in 0..repeat.clamp(1, 100) {
                        if index > 0 {
                            cancel.sleep(Duration::from_millis(25))?;
                        }
                        check_injection(cancel)?;
                        send_checked(&unicode_inputs(&ch.to_string()), cancel)?;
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
    tap(&modifiers, &keys, repeat, cancel)
}

fn release_stray_modifiers(wanted: &[VIRTUAL_KEY]) {
    // Only release modifiers owned by LowFly, never physical keys held by the user.
    let owned = held().take_owned_modifiers(wanted);
    for vk in owned.into_iter().rev() {
        if matches!(vk, VK_LMENU | VK_RMENU | VK_LWIN | VK_RWIN) {
            let _ = send_raw(&[key_input(NEUTRAL, true), key_input(NEUTRAL, false)]);
        }
        let _ = send_raw(&[key_input(vk, false)]);
    }
}

/// Lets go of LowFly-owned modifiers that are still down, and waits for the user's own, so text does not become shortcuts.
fn free_modifiers(cancel: &Cancel) -> Result<()> {
    release_stray_modifiers(&[]);
    wait_released(|| crate::guard::modifiers_down() != 0, cancel)
}

fn wait_released(mut held: impl FnMut() -> bool, cancel: &Cancel) -> Result<()> {
    let end = Instant::now() + RELEASE_TIMEOUT;
    while held() {
        if Instant::now() >= end {
            return Err(HandsError::Os("Solte Ctrl, Shift, Alt e Windows e tente de novo.".into()));
        }
        cancel.sleep(Duration::from_millis(10))?;
    }
    Ok(())
}

/// Releases ONLY buttons and keys owned by LowFly. Never touches physical inputs held by the user.
pub fn release_all() {
    let (keys, buttons) = held().take_all();
    for button in buttons {
        let _ = send_button_raw(button, false);
    }
    for vk in keys.iter().rev().copied().filter(|vk| !is_modifier(*vk)) {
        let _ = send_raw(&[key_input(vk, false)]);
    }
    for vk in keys.into_iter().rev().filter(|vk| is_modifier(*vk)) {
        if matches!(vk, VK_LMENU | VK_RMENU | VK_LWIN | VK_RWIN) {
            let _ = send_raw(&[key_input(NEUTRAL, true), key_input(NEUTRAL, false)]);
        }
        let _ = send_raw(&[key_input(vk, false)]);
    }
}

/// Taps Alt around `action`. Windows then accepts a foreground change from a background process.
pub(crate) fn with_alt_tap(action: impl FnOnce()) {
    let mut alt = KeysDown::default();
    let _ = alt.press(VK_LMENU, &Cancel::new());
    let _ = send_raw(&[key_input(NEUTRAL, true), key_input(NEUTRAL, false)]);
    action();
}

pub(crate) fn tap_key(vk: VIRTUAL_KEY) -> Result<()> {
    tap(&[], &[vk], 1, &Cancel::new())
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

/// Pastes and puts the previous text back, rechecking `GetClipboardSequenceNumber()` *while holding* `OpenClipboard`.
/// `false` means nothing was pasted and the text should be typed:
/// the clipboard is busy, or holds something like an image that could not be restored.
fn paste_checked(text: &str, expected_hwnd: Option<isize>, cancel: &Cancel) -> Result<bool> {
    const MAX_BACKUP_UNITS: usize = 1_048_576;
    let units: Vec<u16> = text.replace("\r\n", "\n").replace('\n', "\r\n").encode_utf16().filter(|u| *u != 0).collect();
    let (previous, ours) = {
        let Some(clipboard) = Clipboard::open() else { return Ok(false) };
        let previous = clipboard.text(MAX_BACKUP_UNITS);
        if previous.as_ref().is_some_and(|p| p.len() >= MAX_BACKUP_UNITS) {
            return Ok(false);
        }
        if previous.is_none() && unsafe { CountClipboardFormats() } > 0 {
            return Ok(false);
        }
        if !clipboard.set(&units) {
            let restored = match &previous {
                Some(prev) => clipboard.set(prev),
                None => unsafe { EmptyClipboard() }.is_ok(),
            };
            if !restored {
                return Err(HandsError::Os(
                    "clipboard_restore_failed: Não consegui restaurar o conteúdo anterior da área de transferência após falha ao gravar.".into(),
                ));
            }
            return Ok(false);
        }
        (previous, unsafe { GetClipboardSequenceNumber() })
    };
    let result = check_injection(cancel)
        .and_then(|()| verify_hwnd(expected_hwnd))
        .and_then(|()| tap_atomic(&[VK_LCONTROL], &[VIRTUAL_KEY(b'V' as u16)], cancel));
    if result.is_ok() {
        // The app reads the clipboard some time after the keys arrive.
        sleep(Duration::from_millis(450));
    }
    let restore_err: Option<String> = match Clipboard::open() {
        Some(clipboard) => {
            // Recheck sequence number while holding OpenClipboard: if someone else copied meanwhile, theirs wins.
            if unsafe { GetClipboardSequenceNumber() } == ours {
                let restored = match &previous {
                    Some(prev) => clipboard.set(prev),
                    None => unsafe { EmptyClipboard() }.is_ok(),
                };
                if restored {
                    None
                } else {
                    Some(
                        "clipboard_restore_failed: Não consegui restaurar o conteúdo anterior da área de transferência.".into(),
                    )
                }
            } else {
                None
            }
        }
        None => {
            if unsafe { GetClipboardSequenceNumber() } == ours {
                Some(
                    "clipboard_restore_failed: Não consegui reabrir a área de transferência para restaurar o conteúdo anterior.".into(),
                )
            } else {
                None
            }
        }
    };
    match (result, restore_err) {
        (Ok(()), None) => Ok(true),
        (Ok(()), Some(err)) => Err(HandsError::Os(err)),
        (Err(e), None) => Err(e),
        (Err(e), Some(err)) => Err(HandsError::Os(format!("{e}; {err}"))),
    }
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
        for (speed, low, high) in [(Speed::Fast, 0.0, 4.0), (Speed::Balanced, 85.0, 190.0), (Speed::Calm, 300.0, 700.0)] {
            assert_eq!(duration_ms(0.0, speed), low);
            assert_eq!(duration_ms(9000.0, speed), high);
            assert!(duration_ms(300.0, speed) < duration_ms(900.0, speed));
        }
        assert_eq!((ease_out(0.0), ease_out(1.0)), (0.0, 1.0));
        assert!(ease_out(0.5) > 0.5);
    }

    #[test]
    fn detects_control_keys_and_partial_chord_cleanup() {
        assert!(contains_control_keys("a\nb"));
        assert!(contains_control_keys("a\rb"));
        assert!(contains_control_keys("a\tb"));
        assert!(!contains_control_keys("olá mundo 123"));
        let down = [VK_LCONTROL, VIRTUAL_KEY(b'C' as u16)];
        let up = [VIRTUAL_KEY(b'C' as u16), VK_LCONTROL];
        assert_eq!(unreleased_after_partial(&down, &up, 0), vec![]);
        assert_eq!(unreleased_after_partial(&down, &up, 1), vec![VK_LCONTROL]);
        assert_eq!(unreleased_after_partial(&down, &up, 2), vec![VIRTUAL_KEY(b'C' as u16), VK_LCONTROL]);
        assert_eq!(unreleased_after_partial(&down, &up, 3), vec![VK_LCONTROL]);
        assert_eq!(unreleased_after_partial(&down, &up, 4), vec![]);
    }

    #[test]
    fn owned_input_tracking_only_releases_owned_entries() {
        let mut state = Held { keys: Vec::new(), buttons: [0; 3] };
        state.key_down(VK_LSHIFT);
        state.key_down(VK_LSHIFT);
        assert!(state.key_up(VK_LSHIFT));
        assert!(state.take_owned_modifiers(&[VK_LCONTROL]).contains(&VK_LSHIFT));
        assert!(state.keys.is_empty());
        state.button_down(Button::Left);
        let (_, buttons) = state.take_all();
        assert_eq!(buttons, vec![Button::Left]);
        assert!(!state.button_up(Button::Left));
    }

    /// Dictation ends with Ctrl+Shift+Space. With these keys still down, Ctrl+V is another shortcut and the text is lost.
    #[test]
    fn text_waits_for_the_user_to_let_go_of_a_shortcut() {
        let mut looks = 0;
        let brief = || {
            looks += 1;
            looks < 5
        };
        assert!(wait_released(brief, &Cancel::new()).is_ok());
        assert_eq!(looks, 5);
        assert!(wait_released(|| true, &Cancel::new()).is_err(), "nothing is sent while they stay down");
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
