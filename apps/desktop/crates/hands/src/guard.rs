//! Notices the person at the mouse and keyboard, so the hands can wait for them.
//!
//! Low-level hooks run on their own thread. Whatever does not carry [`crate::input::MAGIC`] is the user, also
//! events marked as injected: Parsec, RDP and other remote tools inject the input of a real person.
//!
//! The hooks exist only while the guard is armed. Disarmed, nothing of ours sits in the input path, so a game
//! with a 1000 Hz mouse never waits for this process.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::SeqCst};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::Serialize;
use windows::Win32::Foundation::{LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{GetCurrentThread, GetCurrentThreadId, SetThreadPriority, THREAD_PRIORITY_TIME_CRITICAL};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::chord::{self, Key, is_modifier};
use crate::input::MAGIC;
use crate::{Cancel, HandsError, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum GuardEvent {
    /// The user took the mouse or keyboard.
    UserActive,
    /// 900 ms passed without the user touching anything.
    UserIdle,
    /// Esc once: drops an open question.
    Escape,
    /// Esc twice.
    Panic,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GuardHealth {
    pub hooked: bool,
    pub last_error: Option<String>,
}

const IDLE_AFTER: u64 = 900;
const PANIC_WINDOW: u64 = 700;
const TRAVEL_WINDOW: u64 = 250;
const TRAVEL_LIMIT: i64 = 12;

static ARMED: AtomicBool = AtomicBool::new(false);
static ACTIVE: AtomicBool = AtomicBool::new(false);
static STARTED: AtomicBool = AtomicBool::new(false);
/// True while the low-level hooks are installed. Written by the hook thread only.
static HOOKED: AtomicBool = AtomicBool::new(false);
/// Id of the hook thread, 0 before `start`.
static HOOK_THREAD: AtomicU32 = AtomicU32::new(0);
/// Calls to `set_armed` so far, and the last of them the hook thread has followed.
static ASKED: AtomicU64 = AtomicU64::new(0);
static SYNCED: AtomicU64 = AtomicU64::new(0);
/// Counts every install, for the tests.
static INSTALLS: AtomicU32 = AtomicU32::new(0);
/// Tells the hook thread to look at `ARMED` again.
const WM_SYNC: u32 = WM_APP + 0x4c46;
/// Windows drops a hook without notice after a slow moment, e.g. waking from sleep. Renewed this often.
const RENEW_MS: u32 = 20_000;
/// Longest wait for the hook thread to follow `set_armed`.
const SYNC_WAIT: Duration = Duration::from_millis(250);
/// Changes whenever the guard is armed or disarmed, so a takeover never leaks into the next session.
static EPOCH: AtomicU32 = AtomicU32::new(0);
static LAST_ACTIVITY: AtomicU64 = AtomicU64::new(0);
/// The app hotkey: modifier bits in the high half, virtual key in the low half. 0 is none.
static HOTKEY: AtomicU32 = AtomicU32::new(0);
/// Last hook/start error for fail-closed health reporting. Cleared on successful install/start.
static LAST_ERROR: Mutex<Option<String>> = Mutex::new(None);
/// Extra hotkeys synced atomically from hotkey manager to the hook thread without locking in `on_key`.
static IGNORED_HOTKEYS: Mutex<Vec<u32>> = Mutex::new(Vec::new());
static HOTKEYS_ASKED: AtomicU64 = AtomicU64::new(0);
static HOTKEYS_SYNCED: AtomicU64 = AtomicU64::new(0);

const CTRL: u32 = 1;
const ALT: u32 = 2;
const SHIFT: u32 = 4;
const WIN: u32 = 8;

enum Signal {
    Active,
    Escape,
    Panic,
}

fn now() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    // Starts above zero so "never" can be 0.
    START.get_or_init(Instant::now).elapsed().as_millis() as u64 + 10_000
}

/// What the hooks remember between events. Lives on the hook thread only.
#[derive(Default)]
struct Watch {
    last: Option<(i32, i32)>,
    travel: i64,
    travel_since: u64,
    esc_down: bool,
    last_esc: u64,
    /// A hotkey is being pressed: `(vk, had_modifiers)` so keys do not count until it goes up.
    hotkey_down: Option<(u32, bool)>,
    /// Hook-thread mirror of `IGNORED_HOTKEYS` so `on_key` never touches a mutex.
    ignored_hotkeys: Vec<u32>,
    ignored_version: u64,
}

#[derive(Debug, PartialEq, Eq)]
enum Verdict {
    Nothing,
    Activity,
    Escape,
    Panic,
}

impl Watch {
    fn moved(&mut self, x: i32, y: i32, ours: bool, at: u64) -> Verdict {
        let (from_x, from_y) = self.last.replace((x, y)).unwrap_or((x, y));
        if ours {
            return Verdict::Nothing;
        }
        if at.saturating_sub(self.travel_since) > TRAVEL_WINDOW {
            self.travel = 0;
            self.travel_since = at;
        }
        let (dx, dy) = (i64::from(x - from_x), i64::from(y - from_y));
        self.travel += dx.abs().max(dy.abs());
        if self.travel > TRAVEL_LIMIT { Verdict::Activity } else { Verdict::Nothing }
    }

    fn key(&mut self, vk: u32, down: bool, modifiers: u32, hotkey: u32, at: u64) -> Verdict {
        if vk == u32::from(VK_ESCAPE.0) {
            let repeat = std::mem::replace(&mut self.esc_down, down) && down;
            if !down || repeat || modifiers & (CTRL | ALT | WIN) != 0 {
                return Verdict::Nothing;
            }
            if self.last_esc != 0 && at.saturating_sub(self.last_esc) <= PANIC_WINDOW {
                self.last_esc = 0;
                return Verdict::Panic;
            }
            self.last_esc = at;
            return Verdict::Escape;
        }
        if !down {
            if let Some((held_vk, _)) = self.hotkey_down
                && held_vk == vk
            {
                self.hotkey_down = None;
            }
            return Verdict::Nothing;
        }
        if is_modifier(VIRTUAL_KEY(vk as u16)) {
            return Verdict::Nothing;
        }
        let pressed = modifiers << 16 | vk;
        let is_default = pressed == CTRL << 16 | u32::from(VK_SPACE.0);
        let is_primary = hotkey != 0 && pressed == hotkey;
        let is_ignored = self.ignored_hotkeys.contains(&pressed);
        if is_default || is_primary || is_ignored {
            self.hotkey_down = Some((vk, modifiers != 0));
        }
        // Without its modifiers the hotkey was let go and we missed it.
        if let Some((_, had_mods)) = self.hotkey_down
            && had_mods
            && modifiers == 0
        {
            self.hotkey_down = None;
        }
        if self.hotkey_down.is_some() { Verdict::Nothing } else { Verdict::Activity }
    }
}

thread_local! {
    static WATCH: RefCell<(Watch, Option<Sender<Signal>>)> = RefCell::new((Watch::default(), None));
}

fn report(verdict: Verdict, sender: &Option<Sender<Signal>>) {
    let signal = match verdict {
        Verdict::Nothing => return,
        Verdict::Escape => Signal::Escape,
        Verdict::Panic => Signal::Panic,
        Verdict::Activity => {
            LAST_ACTIVITY.store(now(), SeqCst);
            if ACTIVE.swap(true, SeqCst) {
                return;
            }
            Signal::Active
        }
    };
    if let Some(sender) = sender {
        let _ = sender.send(signal);
    }
}

unsafe extern "system" fn on_mouse(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let event = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
        let ours = event.dwExtraInfo == MAGIC;
        let armed = ARMED.load(SeqCst);
        WATCH.with(|watch| {
            let Ok(mut watch) = watch.try_borrow_mut() else { return };
            let (state, sender) = &mut *watch;
            let verdict = match wparam.0 as u32 {
                WM_MOUSEMOVE => state.moved(event.pt.x, event.pt.y, ours, now()),
                // Releases do not count: the press before did.
                WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN | WM_MOUSEWHEEL | WM_MOUSEHWHEEL if !ours => {
                    Verdict::Activity
                }
                _ => Verdict::Nothing,
            };
            if armed {
                report(verdict, sender);
            }
        });
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

pub(crate) fn modifiers_down() -> u32 {
    let down = |vk: VIRTUAL_KEY| unsafe { GetAsyncKeyState(vk.0 as i32) } < 0;
    let mut bits = 0;
    for (bit, pressed) in [(CTRL, down(VK_CONTROL)), (ALT, down(VK_MENU)), (SHIFT, down(VK_SHIFT)), (WIN, down(VK_LWIN) || down(VK_RWIN))] {
        if pressed {
            bits |= bit;
        }
    }
    bits
}

unsafe extern "system" fn on_key(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let event = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        if event.dwExtraInfo != MAGIC {
            let armed = ARMED.load(SeqCst);
            WATCH.with(|watch| {
                let Ok(mut watch) = watch.try_borrow_mut() else { return };
                let (state, sender) = &mut *watch;
                let down = matches!(wparam.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
                let modifiers = if down { modifiers_down() } else { 0 };
                let verdict = state.key(event.vkCode, down, modifiers, HOTKEY.load(SeqCst), now());
                if armed {
                    report(verdict, sender);
                } else {
                    state.last_esc = 0;
                }
            });
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

fn install() -> windows::core::Result<[HHOOK; 2]> {
    unsafe {
        let module = GetModuleHandleW(None)?;
        let mouse = SetWindowsHookExW(WH_MOUSE_LL, Some(on_mouse), Some(module.into()), 0)?;
        match SetWindowsHookExW(WH_KEYBOARD_LL, Some(on_key), Some(module.into()), 0) {
            Ok(keyboard) => Ok([mouse, keyboard]),
            Err(error) => {
                let _ = UnhookWindowsHookEx(mouse);
                Err(error)
            }
        }
    }
}

/// Keeps what is installed in step with what is wanted. Idempotent, so any number of quick toggles ends right.
struct Latch<H> {
    held: Option<H>,
}

impl<H> Latch<H> {
    fn sync(&mut self, want: bool, install: impl FnOnce() -> Option<H>, remove: impl FnOnce(H)) -> bool {
        match (want, self.held.take()) {
            (true, None) => self.held = install(),
            (true, held) => self.held = held,
            (false, Some(held)) => remove(held),
            (false, None) => {}
        }
        self.held.is_some()
    }
}

fn remove(hooks: [HHOOK; 2]) {
    for hook in hooks {
        let _ = unsafe { UnhookWindowsHookEx(hook) };
    }
}

fn set_last_error(error: Option<String>) {
    *LAST_ERROR.lock().unwrap_or_else(|e| e.into_inner()) = error;
}

/// Keeps the hook thread's lock-free mirror of ignored hotkeys in step with `IGNORED_HOTKEYS`.
fn sync_hotkeys() {
    let target = HOTKEYS_ASKED.load(SeqCst);
    let need = WATCH.with(|watch| watch.try_borrow().ok().is_some_and(|w| w.0.ignored_version < target));
    if !need {
        return;
    }
    let (snapshot, applied) = {
        let guard = IGNORED_HOTKEYS.lock().unwrap_or_else(|e| e.into_inner());
        (guard.clone(), HOTKEYS_ASKED.load(SeqCst))
    };
    WATCH.with(|watch| {
        if let Ok(mut watch) = watch.try_borrow_mut() {
            watch.0.ignored_hotkeys = snapshot;
            watch.0.ignored_version = applied;
        }
    });
    HOTKEYS_SYNCED.fetch_max(applied, SeqCst);
}

/// Forgets the last session and starts from what is true now: where the pointer is, whether Esc is held.
fn fresh_watch() {
    let (snapshot, version) = {
        let guard = IGNORED_HOTKEYS.lock().unwrap_or_else(|e| e.into_inner());
        (guard.clone(), HOTKEYS_ASKED.load(SeqCst))
    };
    WATCH.with(|watch| {
        let mut watch = watch.borrow_mut();
        let mut at = POINT::default();
        let last = unsafe { GetCursorPos(&mut at) }.is_ok().then_some((at.x, at.y));
        let esc_down = unsafe { GetAsyncKeyState(i32::from(VK_ESCAPE.0)) } < 0;
        watch.0 = Watch { last, esc_down, ignored_hotkeys: snapshot, ignored_version: version, ..Watch::default() };
    });
    HOTKEYS_SYNCED.fetch_max(version, SeqCst);
}

/// Runs on the hook thread: installs when armed, removes when disarmed.
fn sync_hooks(latch: &mut Latch<[HHOOK; 2]>, timer: &mut usize) {
    sync_hotkeys();
    // Read before the flag: every call counted here has written its flag already.
    let asked = ASKED.load(SeqCst);
    let want = ARMED.load(SeqCst);
    let now_hooked = latch.sync(
        want,
        || {
            fresh_watch();
            match install() {
                Ok(hooks) => {
                    set_last_error(None);
                    INSTALLS.fetch_add(1, SeqCst);
                    Some(hooks)
                }
                Err(error) => {
                    set_last_error(Some(format!("hook_install_failed: {error}")));
                    None
                }
            }
        },
        remove,
    );
    unsafe {
        // Armed without hooks means the install failed: the timer tries again.
        if want && *timer == 0 {
            *timer = SetTimer(None, 0, RENEW_MS, None);
        } else if !want && *timer != 0 {
            let _ = KillTimer(None, *timer);
            *timer = 0;
        }
    }
    HOOKED.store(now_hooked, SeqCst);
    SYNCED.fetch_max(asked, SeqCst);
}

fn hook_thread(sender: Sender<Signal>, ready: Sender<()>) {
    WATCH.with(|watch| watch.borrow_mut().1 = Some(sender));
    let mut latch = Latch { held: None };
    let mut timer = 0usize;
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL);
        let mut message = MSG::default();
        // Creates the message queue, so `set_armed` can post to this thread.
        let _ = PeekMessageW(&mut message, None, WM_USER, WM_USER, PM_NOREMOVE);
        HOOK_THREAD.store(GetCurrentThreadId(), SeqCst);
        sync_hooks(&mut latch, &mut timer);
        let _ = ready.send(());
        while GetMessageW(&mut message, None, 0, 0).0 > 0 {
            match message.message {
                WM_SYNC => sync_hooks(&mut latch, &mut timer),
                WM_TIMER if ARMED.load(SeqCst) && latch.held.is_some() => {
                    // New hooks first, so no event is missed in between.
                    match install() {
                        Ok(fresh) => {
                            set_last_error(None);
                            if let Some(old) = latch.held.replace(fresh) {
                                remove(old);
                            }
                        }
                        Err(error) => {
                            set_last_error(Some(format!("hook_renew_failed: {error}")));
                        }
                    }
                }
                WM_TIMER => sync_hooks(&mut latch, &mut timer),
                _ => {}
            }
        }
        HOOK_THREAD.store(0, SeqCst);
        if let Some(hooks) = latch.held.take() {
            remove(hooks);
        }
        HOOKED.store(false, SeqCst);
    }
}

/// Calls the user callback, away from the hooks, and decides when the user is idle again.
fn dispatch(signals: Receiver<Signal>, on_event: impl Fn(GuardEvent)) {
    let mut announced = false;
    let mut epoch = EPOCH.load(SeqCst);
    loop {
        let signal = if announced {
            let left = (LAST_ACTIVITY.load(SeqCst) + IDLE_AFTER).saturating_sub(now());
            signals.recv_timeout(Duration::from_millis(left.max(1)))
        } else {
            signals.recv().map_err(|_| RecvTimeoutError::Disconnected)
        };
        let current = EPOCH.load(SeqCst);
        if current != epoch {
            epoch = current;
            if std::mem::take(&mut announced) {
                on_event(GuardEvent::UserIdle);
            }
        }
        match signal {
            Ok(Signal::Escape) => {
                if ARMED.load(SeqCst) {
                    on_event(GuardEvent::Escape);
                }
            }
            Ok(Signal::Panic) => {
                if ARMED.load(SeqCst) {
                    on_event(GuardEvent::Panic);
                }
            }
            Ok(Signal::Active) => {
                if !announced && ARMED.load(SeqCst) {
                    announced = true;
                    on_event(GuardEvent::UserActive);
                }
            }
            Err(RecvTimeoutError::Timeout) => {
                if !announced {
                    continue;
                }
                if now() < LAST_ACTIVITY.load(SeqCst) + IDLE_AFTER {
                    continue;
                }
                ACTIVE.store(false, SeqCst);
                // The hook may have seen something between the check and the store.
                if now() < LAST_ACTIVITY.load(SeqCst) + IDLE_AFTER {
                    ACTIVE.store(true, SeqCst);
                    continue;
                }
                announced = false;
                on_event(GuardEvent::UserIdle);
            }
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

/// Starts the guard threads. `on_event` runs on its own thread and may block. Starts disarmed, and disarmed
/// there is no hook at all: `set_armed(true)` installs them, `set_armed(false)` removes them.
pub fn start(on_event: impl Fn(GuardEvent) + Send + 'static) -> Result<()> {
    if STARTED.swap(true, SeqCst) {
        return Err(HandsError::Os("O guarda do mouse já está ligado.".into()));
    }
    let failed = |error: &dyn std::fmt::Display| {
        let thread = HOOK_THREAD.load(SeqCst);
        if thread != 0 {
            let _ = unsafe { PostThreadMessageW(thread, WM_QUIT, WPARAM(0), LPARAM(0)) };
            let end = Instant::now() + SYNC_WAIT;
            while HOOK_THREAD.load(SeqCst) != 0 && Instant::now() < end {
                std::thread::yield_now();
            }
        }
        set_last_error(Some(format!("guard_start_failed: {error}")));
        STARTED.store(false, SeqCst);
        HandsError::os("Não consegui vigiar o mouse e o teclado. Reinicie o LowFly.", error)
    };
    let (signal_sender, signals) = channel();
    let (ready_sender, ready) = channel();
    std::thread::Builder::new()
        .name("lowfly-guard-hooks".into())
        .spawn(move || hook_thread(signal_sender, ready_sender))
        .map_err(|e| failed(&e))?;
    ready.recv().map_err(|e| failed(&e))?;
    std::thread::Builder::new()
        .name("lowfly-guard-events".into())
        .spawn(move || dispatch(signals, on_event))
        .map_err(|e| failed(&e))?;
    if !ARMED.load(SeqCst) {
        set_last_error(None);
    }
    Ok(())
}

/// Armed, the hooks are installed and watch the user. Disarmed, they are removed and nothing is emitted.
/// Returns when the hooks follow the latest call, or after a quarter of a second at most.
pub fn set_armed(on: bool) {
    if ARMED.swap(on, SeqCst) != on {
        ACTIVE.store(false, SeqCst);
        LAST_ACTIVITY.store(0, SeqCst);
        EPOCH.fetch_add(1, SeqCst);
    }
    let mine = ASKED.fetch_add(1, SeqCst) + 1;
    let thread = HOOK_THREAD.load(SeqCst);
    // Before `start` there is nothing to tell: the hook thread reads the flag when it comes up.
    if thread == 0 || thread == unsafe { GetCurrentThreadId() } {
        return;
    }
    if let Err(error) = unsafe { PostThreadMessageW(thread, WM_SYNC, WPARAM(0), LPARAM(0)) } {
        set_last_error(Some(format!("hook_sync_post_failed: {error}")));
        return;
    }
    let end = Instant::now() + SYNC_WAIT;
    while SYNCED.load(SeqCst) < mine && HOOK_THREAD.load(SeqCst) != 0 && Instant::now() < end {
        std::thread::yield_now();
    }
}

/// True while the low-level mouse and keyboard hooks are installed.
pub fn hooked() -> bool {
    HOOKED.load(SeqCst)
}

/// Fail-closed snapshot of hook installation status and the most recent guard error.
pub fn health() -> GuardHealth {
    GuardHealth {
        hooked: hooked(),
        last_error: LAST_ERROR.lock().unwrap_or_else(|e| e.into_inner()).clone(),
    }
}

fn encode_hotkey(hotkey: &str) -> Result<u32> {
    let parsed = chord::parse(hotkey)?;
    let mut bits = 0;
    for vk in parsed.modifiers {
        bits |= match vk {
            VK_LCONTROL | VK_RCONTROL => CTRL,
            VK_LMENU | VK_RMENU => ALT,
            VK_LSHIFT | VK_RSHIFT => SHIFT,
            _ => WIN,
        };
    }
    let vk = match parsed.keys.first() {
        Some(Key::Vk(vk)) => u32::from(vk.0),
        Some(Key::Char(ch)) => {
            let mut units = [0u16; 2];
            let scan = unsafe { VkKeyScanW(ch.encode_utf16(&mut units)[0]) };
            if scan == -1 { 0 } else { u32::from(scan as u16 & 0xFF) }
        }
        None => 0,
    };
    Ok(if vk == 0 { 0 } else { bits << 16 | vk })
}

/// The app hotkey, e.g. "ctrl+space". Pressing it is not a takeover. Ctrl+Space is always exempt.
pub fn set_hotkey(hotkey: &str) -> Result<()> {
    HOTKEY.store(encode_hotkey(hotkey)?, SeqCst);
    Ok(())
}

/// Atomically replaces the list of extra hotkeys ignored by the takeover guard.
/// Callable whenever hotkeys change; the hook thread swaps in a lock-free mirror.
pub fn set_ignored_hotkeys(combos: Vec<String>) {
    let mut encoded = Vec::with_capacity(combos.len());
    for combo in combos {
        if let Ok(code) = encode_hotkey(&combo)
            && code != 0
            && !encoded.contains(&code)
        {
            encoded.push(code);
        }
    }
    let mine = {
        let mut guard = IGNORED_HOTKEYS.lock().unwrap_or_else(|e| e.into_inner());
        *guard = encoded;
        HOTKEYS_ASKED.fetch_add(1, SeqCst) + 1
    };
    let thread = HOOK_THREAD.load(SeqCst);
    if thread == 0 || thread == unsafe { GetCurrentThreadId() } {
        return;
    }
    if unsafe { PostThreadMessageW(thread, WM_SYNC, WPARAM(0), LPARAM(0)) }.is_err() {
        return;
    }
    let end = Instant::now() + SYNC_WAIT;
    while HOTKEYS_SYNCED.load(SeqCst) < mine && HOOK_THREAD.load(SeqCst) != 0 && Instant::now() < end {
        std::thread::yield_now();
    }
}

/// True from the first touch of the user until 900 ms after the last one.
pub fn user_active() -> bool {
    ARMED.load(SeqCst) && ACTIVE.load(SeqCst) && now() < LAST_ACTIVITY.load(SeqCst) + IDLE_AFTER
}

/// Waits until the user lets go. `false` on timeout or cancel.
pub fn wait_user_idle(max: Duration, cancel: &Cancel) -> bool {
    let end = Instant::now() + max;
    loop {
        if cancel.is_cancelled() {
            return false;
        }
        if !user_active() {
            return true;
        }
        if Instant::now() >= end {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: u32 = 0x41;
    const ESC: u32 = VK_ESCAPE.0 as u32;
    const SPACE: u32 = VK_SPACE.0 as u32;

    #[test]
    fn small_or_slow_movement_is_not_a_takeover() {
        let mut watch = Watch::default();
        assert_eq!(watch.moved(100, 100, false, 1000), Verdict::Nothing);
        assert_eq!(watch.moved(106, 100, false, 1010), Verdict::Nothing);
        assert_eq!(watch.moved(112, 100, false, 1020), Verdict::Nothing);
        assert_eq!(watch.moved(113, 100, false, 1030), Verdict::Activity);
        // Vibration spread over time never adds up.
        let mut watch = Watch::default();
        for i in 0..40 {
            assert_eq!(watch.moved(100 + i % 2, 100, false, 1000 + i as u64 * 60), Verdict::Nothing);
        }
    }

    #[test]
    fn our_own_movement_is_ignored_but_tracked() {
        let mut watch = Watch::default();
        watch.moved(0, 0, true, 1000);
        assert_eq!(watch.moved(900, 500, true, 1010), Verdict::Nothing);
        assert_eq!(watch.moved(903, 500, false, 1020), Verdict::Nothing);
        assert_eq!(watch.moved(930, 500, false, 1030), Verdict::Activity);
    }

    #[test]
    fn typing_counts_and_lone_modifiers_do_not() {
        let mut watch = Watch::default();
        assert_eq!(watch.key(A, true, 0, 0, 1000), Verdict::Activity);
        assert_eq!(watch.key(A, false, 0, 0, 1010), Verdict::Nothing);
        for vk in [VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_LWIN, VK_RSHIFT] {
            assert_eq!(watch.key(u32::from(vk.0), true, 0, 0, 1020), Verdict::Nothing);
        }
    }

    #[test]
    fn hotkeys_do_not_count_while_held() {
        let mut watch = Watch::default();
        assert_eq!(watch.key(SPACE, true, CTRL, 0, 1000), Verdict::Nothing);
        assert_eq!(watch.key(SPACE, true, CTRL, 0, 1050), Verdict::Nothing);
        watch.key(SPACE, false, 0, 0, 1100);
        assert_eq!(watch.key(SPACE, true, 0, 0, 1200), Verdict::Activity);
        let custom = (CTRL | ALT) << 16 | A;
        assert_eq!(watch.key(A, true, CTRL | ALT, custom, 2000), Verdict::Nothing);
        watch.key(A, false, 0, custom, 2100);
        assert_eq!(watch.key(A, true, CTRL, custom, 2200), Verdict::Activity);
        // Ignored hotkeys mirror behaves identically without touching a lock in `on_key`.
        let extra = (CTRL | SHIFT) << 16 | A;
        watch.ignored_hotkeys = vec![extra];
        assert_eq!(watch.key(A, true, CTRL | SHIFT, 0, 3000), Verdict::Nothing);
        assert_eq!(watch.key(A, true, CTRL | SHIFT, 0, 3050), Verdict::Nothing);
        assert_eq!(watch.key(A, true, 0, 0, 3100), Verdict::Activity);
    }

    #[test]
    fn health_reports_snapshot() {
        let snap = health();
        assert_eq!(snap.hooked, hooked());
    }

    #[test]
    fn panic_is_two_separate_escapes() {
        let mut watch = Watch::default();
        assert_eq!(watch.key(ESC, true, 0, 0, 1000), Verdict::Escape);
        assert_eq!(watch.key(ESC, true, 0, 0, 1300), Verdict::Nothing, "auto-repeat");
        watch.key(ESC, false, 0, 0, 1350);
        assert_eq!(watch.key(ESC, true, 0, 0, 1600), Verdict::Panic);
        watch.key(ESC, false, 0, 0, 1650);
        assert_eq!(watch.key(ESC, true, 0, 0, 1700), Verdict::Escape, "a third press starts over");
        watch.key(ESC, false, 0, 0, 1750);
        assert_eq!(watch.key(ESC, true, 0, 0, 2500), Verdict::Escape, "too late");
    }

    /// Tests that read or change the armed flag take this, so they never see each other.
    static ARMING: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn latch_follows_any_order_of_toggles() {
        use std::cell::Cell;
        let (installs, removes) = (Cell::new(0u32), Cell::new(0u32));
        let mut latch = Latch { held: None };
        let mut step = |want: bool| {
            let install = || {
                installs.set(installs.get() + 1);
                Some(installs.get())
            };
            let hooked = latch.sync(want, install, |_| removes.set(removes.get() + 1));
            assert_eq!(hooked, want);
            // Never two sets of hooks at once, never a removal without an install.
            assert_eq!(installs.get() - removes.get(), u32::from(want));
        };
        for want in [false, true, true, false, false, true, false, true, true, true, false] {
            step(want);
        }
        assert_eq!((installs.get(), removes.get()), (3, 3));
        // A failed install leaves it empty and the next sync tries again.
        let mut failing: Latch<u32> = Latch { held: None };
        assert!(!failing.sync(true, || None, |_| {}));
        assert!(failing.sync(true, || Some(1), |_| {}));
    }

    /// Installs real hooks for a few milliseconds. They only watch: no input is sent or blocked.
    #[test]
    fn hooks_exist_only_while_armed() {
        let _lock = ARMING.lock().unwrap_or_else(|e| e.into_inner());
        // Before `start` arming is only a flag.
        set_armed(true);
        assert!(!hooked());
        set_armed(false);
        start(|_| {}).unwrap();
        assert!(!hooked(), "starts without hooks");
        assert!(start(|_| {}).is_err(), "only one guard");
        let before = INSTALLS.load(SeqCst);
        set_armed(true);
        assert!(hooked());
        set_armed(true);
        assert_eq!(INSTALLS.load(SeqCst), before + 1, "arming twice installs once");
        set_armed(false);
        assert!(!hooked());
        // Quick toggles from several threads at once end in the last state asked for.
        let threads: Vec<_> = (0..4)
            .map(|_| {
                std::thread::spawn(|| {
                    for i in 0..50 {
                        set_armed(i % 2 == 0);
                    }
                })
            })
            .collect();
        for thread in threads {
            thread.join().unwrap();
        }
        set_armed(true);
        assert!(hooked());
        let slowest = (0..20)
            .map(|i| {
                let at = Instant::now();
                set_armed(i % 2 == 1);
                assert_eq!(hooked(), i % 2 == 1);
                at.elapsed()
            })
            .max()
            .unwrap();
        assert!(slowest < Duration::from_millis(100), "toggle took {slowest:?}");
        set_armed(false);
        assert!(!hooked() && !user_active());
    }

    #[test]
    fn disarmed_guard_never_blocks() {
        let _lock = ARMING.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!user_active());
        assert!(wait_user_idle(Duration::ZERO, &Cancel::default()));
        let cancel = Cancel::default();
        cancel.cancel();
        assert!(!wait_user_idle(Duration::from_secs(5), &cancel));
    }
}
