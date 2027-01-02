//! Open windows: list, find, focus, close, arrange.

use std::collections::HashSet;
use std::ffi::c_void;
use std::path::Path;
use std::thread::sleep;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::{CloseHandle, E_ACCESSDENIED, HANDLE, HWND, LPARAM, POINT, PROPERTYKEY, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow};
use windows::Win32::Security::{
    GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TOKEN_MANDATORY_LABEL, TOKEN_QUERY, TokenIntegrityLevel,
};
use windows::Win32::Storage::Packaging::Appx::GetApplicationUserModelId;
use windows::Win32::System::Threading::{
    AttachThreadInput, GetCurrentProcess, GetCurrentThreadId, OpenProcess, OpenProcessToken, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled;
use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, GUID, PWSTR};

use crate::com::{Com, take_pwstr};
use crate::{HandsError, Rect, Result, text};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowInfo {
    pub hwnd: isize,
    pub title: String,
    /// File name of the program without ".exe".
    pub process: String,
    pub pid: u32,
    pub minimized: bool,
    pub maximized: bool,
    pub foreground: bool,
    /// Runs with more rights than we do, so Windows ignores our input there.
    pub elevated: bool,
    /// The visible frame, without the invisible resize borders.
    pub rect: Rect,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Side {
    Left,
    Right,
    Top,
    Bottom,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MatchPolicy {
    pub min_score: u32,
    pub ambiguity_margin: u32,
}

impl MatchPolicy {
    pub const STANDARD: Self = Self { min_score: 45, ambiguity_margin: 10 };
    /// Stricter threshold and ambiguity margin for destructive actions such as closing a window.
    pub const CLOSE: Self = Self { min_score: 70, ambiguity_margin: 15 };
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum FindError {
    EmptyQuery,
    NoMatch,
    Weak { best_score: u32, candidates: Vec<WindowInfo> },
    Ambiguous { candidates: Vec<WindowInfo> },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum CloseOutcome {
    Closed,
    MinimizedToTray,
    SaveDialog { dialog_hwnd: isize, dialog_title: String },
    Timeout,
}

const VERIFY_TIMEOUT: Duration = Duration::from_millis(600);
const CLOSE_VERIFY_TIMEOUT: Duration = Duration::from_millis(1_500);
const TRAY_HIDE_GRACE: Duration = Duration::from_millis(200);

fn handle(hwnd: isize) -> HWND {
    HWND(hwnd as *mut c_void)
}

fn title(hwnd: HWND) -> String {
    let mut buffer = [0u16; 512];
    let length = unsafe { GetWindowTextW(hwnd, &mut buffer) }.max(0) as usize;
    String::from_utf16_lossy(&buffer[..length]).trim().to_string()
}

fn class(hwnd: HWND) -> String {
    let mut buffer = [0u16; 128];
    let length = unsafe { GetClassNameW(hwnd, &mut buffer) }.max(0) as usize;
    String::from_utf16_lossy(&buffer[..length])
}

fn pid_of(hwnd: HWND) -> u32 {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    pid
}

fn is_cloaked(hwnd: HWND) -> bool {
    let mut cloaked = 0u32;
    let read = unsafe { DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, (&raw mut cloaked).cast(), 4) };
    read.is_ok() && cloaked != 0
}

fn window_rect(hwnd: HWND) -> RECT {
    let mut rect = RECT::default();
    let _ = unsafe { GetWindowRect(hwnd, &mut rect) };
    rect
}

fn frame_rect(hwnd: HWND) -> RECT {
    let mut rect = RECT::default();
    let size = size_of::<RECT>() as u32;
    let read = unsafe { DwmGetWindowAttribute(hwnd, DWMWA_EXTENDED_FRAME_BOUNDS, (&raw mut rect).cast(), size) };
    if read.is_ok() && rect.right > rect.left { rect } else { window_rect(hwnd) }
}

// ---------------------------------------------------------------------------------------------- processes

struct Owned(HANDLE);

impl Drop for Owned {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

fn open_process(pid: u32) -> Option<Owned> {
    unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok().map(Owned)
}

fn process_name(process: &Owned) -> Option<String> {
    let mut buffer = [0u16; 1024];
    let mut length = buffer.len() as u32;
    unsafe { QueryFullProcessImageNameW(process.0, PROCESS_NAME_WIN32, PWSTR(buffer.as_mut_ptr()), &mut length) }.ok()?;
    let path = String::from_utf16_lossy(&buffer[..length as usize]);
    Some(Path::new(&path).file_stem()?.to_string_lossy().into_owned())
}

/// Integrity level of a process. `Err(true)` when Windows refuses to tell.
fn integrity(process: HANDLE) -> std::result::Result<u32, bool> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(process, TOKEN_QUERY, &mut token).map_err(|e| e.code() == E_ACCESSDENIED)?;
        let token = Owned(token);
        // u64 storage keeps the structure aligned.
        let mut buffer = [0u64; 16];
        let mut length = 0;
        GetTokenInformation(token.0, TokenIntegrityLevel, Some(buffer.as_mut_ptr().cast()), size_of_val(&buffer) as u32, &mut length)
            .map_err(|_| false)?;
        let sid = (*buffer.as_ptr().cast::<TOKEN_MANDATORY_LABEL>()).Label.Sid;
        let count = *GetSidSubAuthorityCount(sid);
        Ok(*GetSidSubAuthority(sid, u32::from(count.max(1)) - 1))
    }
}

fn is_elevated(process: &Owned) -> bool {
    static OURS: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    let ours = *OURS.get_or_init(|| integrity(unsafe { GetCurrentProcess() }).unwrap_or(0x2000));
    match integrity(process.0) {
        Ok(theirs) => theirs > ours,
        Err(denied) => denied,
    }
}

/// Store apps live inside a frame of ApplicationFrameHost. The real program owns a child window.
fn real_pid(frame: HWND, frame_pid: u32) -> u32 {
    struct Search {
        frame_pid: u32,
        found: u32,
    }
    unsafe extern "system" fn visit(hwnd: HWND, data: LPARAM) -> BOOL {
        let search = unsafe { &mut *(data.0 as *mut Search) };
        let pid = pid_of(hwnd);
        if pid != search.frame_pid && class(hwnd) == "Windows.UI.Core.CoreWindow" {
            search.found = pid;
            return false.into();
        }
        true.into()
    }
    let mut search = Search { frame_pid, found: frame_pid };
    let _ = unsafe { EnumChildWindows(Some(frame), Some(visit), LPARAM(&raw mut search as isize)) };
    search.found
}

fn info(hwnd: HWND, foreground: HWND) -> WindowInfo {
    let frame_pid = pid_of(hwnd);
    let mut pid = frame_pid;
    let mut process = open_process(pid);
    let mut name = process.as_ref().and_then(process_name).unwrap_or_default();
    if name.eq_ignore_ascii_case("ApplicationFrameHost") {
        pid = real_pid(hwnd, frame_pid);
        if pid != frame_pid {
            process = open_process(pid);
            name = process.as_ref().and_then(process_name).unwrap_or(name);
        }
    }
    let rect = frame_rect(hwnd);
    WindowInfo {
        hwnd: hwnd.0 as isize,
        title: title(hwnd),
        process: name,
        pid,
        minimized: unsafe { IsIconic(hwnd) }.as_bool(),
        maximized: unsafe { IsZoomed(hwnd) }.as_bool(),
        foreground: is_front(hwnd, foreground),
        elevated: process.as_ref().is_some_and(is_elevated),
        rect: Rect { x: rect.left, y: rect.top, width: rect.right - rect.left, height: rect.bottom - rect.top },
    }
}

/// App identity (AUMID) of a window, for Store apps and programs that set one.
pub(crate) fn app_id(window: &WindowInfo) -> Option<String> {
    const APP_ID: PROPERTYKEY = PROPERTYKEY { fmtid: GUID::from_u128(0x9f4c2855_9f79_4b39_a8d0_e1d42de1d5f3), pid: 5 };
    let _com = Com::mta();
    let explicit = unsafe {
        SHGetPropertyStoreForWindow::<IPropertyStore>(handle(window.hwnd))
            .and_then(|store| store.GetValue(&APP_ID))
            .ok()
            .and_then(|value| windows::Win32::System::Com::StructuredStorage::PropVariantToStringAlloc(&value).ok())
            .and_then(take_pwstr)
    };
    if explicit.is_some() {
        return explicit;
    }
    let process = open_process(window.pid)?;
    let mut buffer = [0u16; 256];
    let mut length = buffer.len() as u32;
    let status = unsafe { GetApplicationUserModelId(process.0, &mut length, Some(PWSTR(buffer.as_mut_ptr()))) };
    (status.0 == 0 && length > 1).then(|| String::from_utf16_lossy(&buffer[..length as usize - 1]))
}

// ---------------------------------------------------------------------------------------------- listing

fn is_app_window(hwnd: HWND) -> bool {
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() || hwnd == GetShellWindow() {
            return false;
        }
        let style = WINDOW_EX_STYLE(GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32);
        if style.contains(WS_EX_TOOLWINDOW) {
            return false;
        }
        let owned = GetWindow(hwnd, GW_OWNER).is_ok_and(|owner| !owner.is_invalid());
        if !style.contains(WS_EX_APPWINDOW) && (owned || style.contains(WS_EX_NOACTIVATE)) {
            return false;
        }
    }
    !is_cloaked(hwnd) && pid_of(hwnd) != std::process::id() && !matches!(title(hwnd).as_str(), "" | "Program Manager")
}

fn handles() -> Vec<HWND> {
    unsafe extern "system" fn visit(hwnd: HWND, data: LPARAM) -> BOOL {
        unsafe { &mut *(data.0 as *mut Vec<HWND>) }.push(hwnd);
        true.into()
    }
    let mut all: Vec<HWND> = Vec::with_capacity(512);
    let _ = unsafe { EnumWindows(Some(visit), LPARAM(&raw mut all as isize)) };
    all.retain(|hwnd| is_app_window(*hwnd));
    all
}

/// The windows Alt+Tab shows, front to back, without our own.
pub fn list() -> Vec<WindowInfo> {
    let front = unsafe { GetForegroundWindow() };
    handles().into_iter().map(|hwnd| info(hwnd, front)).collect()
}

/// Root top-level window actually sitting under physical desktop pixel `(x, y)`,
/// including owned dialogs and tool windows excluded from Alt+Tab `list()`.
pub fn root_hwnd_at(x: i32, y: i32) -> Option<isize> {
    unsafe {
        let hit = WindowFromPoint(POINT { x, y });
        if hit.is_invalid() {
            return None;
        }
        let root = GetAncestor(hit, GA_ROOT);
        let hwnd = if root.is_invalid() { hit } else { root };
        if hwnd.is_invalid() || pid_of(hwnd) == std::process::id() {
            return None;
        }
        Some(hwnd.0 as isize)
    }
}

/// The window that receives the keyboard. `None` for the desktop, the taskbar and our own windows.
pub fn foreground() -> Option<WindowInfo> {
    let front = unsafe { GetForegroundWindow() };
    if front.is_invalid() || pid_of(front) == std::process::id() || front == unsafe { GetShellWindow() } {
        return None;
    }
    let found = info(front, front);
    (!found.title.is_empty() && !matches!(class(front).as_str(), "WorkerW" | "Progman" | "Shell_TrayWnd")).then_some(found)
}

/// Score of a window for an already normalised query.
pub(crate) fn score(query: &str, window: &WindowInfo, browser: Option<&str>) -> u32 {
    let (title, process) = (text::norm(&window.title), text::norm(&window.process));
    if text::is_browser(query) {
        return if browser.is_some_and(|b| b == process) { 100 } else { 0 };
    }
    // The title of a browser window names the page, so the process counts a little more there.
    let by_title = text::score_with_aliases(query, &title);
    let mut by_process = text::score_with_aliases(query, &process);
    if text::alias(query).is_some_and(|a| a.processes.contains(&process.as_str())) {
        by_process = by_process.max(97);
    }
    let combined = if by_title == 0 && by_process == 0 {
        // "youtube chrome": one word from the title, the other from the program.
        text::score(query, &format!("{title} {process}")) / 2
    } else {
        0
    };
    let best = by_title.max(by_process).max(combined);
    // Part of a word is no known app: "fecha a pasta" means the Explorer, never "Pasta1 - Excel".
    let other_word = best < MatchPolicy::CLOSE.min_score
        && text::alias(query).is_some_and(|a| !a.processes.is_empty() && !a.names.iter().any(|name| text::has_words(&title, name)));
    if other_word { 0 } else { best }
}

/// Web apps run in the process of their browser, but only the browser itself has its name in the title.
fn shows_its_program(window: &WindowInfo) -> bool {
    let (title, process) = (text::norm(&window.title), text::norm(&window.process));
    let names = text::ALIASES.iter().filter(|a| a.processes.contains(&process.as_str())).flat_map(|a| a.names);
    names.copied().chain([process.as_str()]).any(|name| text::has_words(&title, name))
}

fn scored_windows(query: &str, browser: Option<&str>, open: Vec<WindowInfo>) -> Vec<(u32, WindowInfo)> {
    let mut scored: Vec<(u32, WindowInfo)> = open
        .into_iter()
        .map(|window| (score(query, &window, browser), window))
        .filter(|(score, _)| *score > 0)
        .collect();
    // Stable: equal scores keep the front-to-back order.
    scored.sort_by_key(|(score, window)| std::cmp::Reverse((*score, shows_its_program(window))));
    scored
}

fn select_match(scored: Vec<(u32, WindowInfo)>, policy: MatchPolicy) -> std::result::Result<WindowInfo, FindError> {
    let Some(&(best_score, _)) = scored.first() else {
        return Err(FindError::NoMatch);
    };
    if best_score < policy.min_score {
        let candidates = scored.into_iter().take(5).map(|(_, w)| w).collect();
        return Err(FindError::Weak { best_score, candidates });
    }
    if let Some(&(second_score, _)) = scored.get(1)
        && best_score.saturating_sub(second_score) < policy.ambiguity_margin
    {
        let candidates = scored
            .into_iter()
            .take_while(|(s, _)| best_score.saturating_sub(*s) < policy.ambiguity_margin)
            .take(5)
            .map(|(_, w)| w)
            .collect();
        return Err(FindError::Ambiguous { candidates });
    }
    Ok(scored.into_iter().next().expect("checked non-empty").1)
}

pub(crate) fn find_with_browser(query: &str, browser: Option<&str>) -> Vec<WindowInfo> {
    matching(query, browser, list())
}

fn matching(query: &str, browser: Option<&str>, open: Vec<WindowInfo>) -> Vec<WindowInfo> {
    let found = |query: &str| -> Vec<WindowInfo> {
        scored_windows(query, browser, open.clone())
            .into_iter()
            .filter(|(score, _)| *score >= MatchPolicy::STANDARD.min_score)
            .map(|(_, window)| window)
            .collect()
    };
    let exact = found(query);
    // What opens by a slip of speech recognition must also close by it: "uatsap", "vs cold".
    if exact.is_empty() { text::heard(query).map(found).unwrap_or_default() } else { exact }
}

/// Windows that match a title or program name above the minimum score threshold, best first.
/// Accents, case and language do not matter.
pub fn find(query: &str) -> Vec<WindowInfo> {
    let query = text::query(query);
    if query.is_empty() {
        return Vec::new();
    }
    let browser = text::is_browser(&query).then(crate::apps::browser_process).flatten();
    find_with_browser(&query, browser.as_deref())
}

/// Precision window lookup enforcing minimum score and ambiguity margin (stricter when `for_close` is true).
pub fn find_checked(query: &str, for_close: bool) -> std::result::Result<WindowInfo, FindError> {
    let query = text::query(query);
    if query.is_empty() {
        return Err(FindError::EmptyQuery);
    }
    let browser = text::is_browser(&query).then(crate::apps::browser_process).flatten();
    let policy = if for_close { MatchPolicy::CLOSE } else { MatchPolicy::STANDARD };
    select_match(scored_windows(&query, browser.as_deref(), list()), policy)
}

// ---------------------------------------------------------------------------------------------- acting

fn elevated_title(hwnd: HWND) -> Option<String> {
    let process = open_process(pid_of(hwnd))?;
    is_elevated(&process).then(|| {
        let title = title(hwnd);
        if title.is_empty() { process_name(&process).unwrap_or_else(|| "Essa janela".into()) } else { title }
    })
}

fn check(hwnd: HWND) -> Result<()> {
    match elevated_title(hwnd) {
        Some(title) => Err(HandsError::Elevated(title)),
        None => Ok(()),
    }
}

/// Fails when the window under a point ignores our input.
pub(crate) fn check_point(x: i32, y: i32) -> Result<()> {
    let under = unsafe { GetAncestor(WindowFromPoint(POINT { x, y }), GA_ROOT) };
    if under.is_invalid() { Ok(()) } else { check(under) }
}

/// Fails when the focused window ignores our input.
pub(crate) fn check_foreground() -> Result<()> {
    let front = unsafe { GetForegroundWindow() };
    if front.is_invalid() { Ok(()) } else { check(front) }
}

fn usable(hwnd: isize) -> Result<HWND> {
    let hwnd = handle(hwnd);
    if !unsafe { IsWindow(Some(hwnd)) }.as_bool() {
        return Err(HandsError::NotFound("Essa janela já foi fechada. Peça para abrir de novo.".into()));
    }
    check(hwnd)?;
    Ok(hwnd)
}

fn wait_for(limit: Duration, done: impl Fn() -> bool) -> bool {
    let end = Instant::now() + limit;
    loop {
        if done() {
            return true;
        }
        if Instant::now() >= end {
            return false;
        }
        sleep(Duration::from_millis(8));
    }
}

fn is_front(hwnd: HWND, front: HWND) -> bool {
    !front.is_invalid() && (front == hwnd || unsafe { GetAncestor(front, GA_ROOTOWNER) } == hwnd)
}

fn has_focus(hwnd: HWND) -> bool {
    is_front(hwnd, unsafe { GetForegroundWindow() })
}

/// Brings a window to the front and gives it the keyboard, also when we are in the background.
pub fn focus(hwnd: isize) -> Result<()> {
    let hwnd = usable(hwnd)?;
    if unsafe { IsIconic(hwnd) }.as_bool() {
        let _ = unsafe { ShowWindowAsync(hwnd, SW_RESTORE) };
        wait_for(Duration::from_millis(400), || !unsafe { IsIconic(hwnd) }.as_bool());
    }
    if has_focus(hwnd) {
        return Ok(());
    }
    // An open dialog of that window is what can take the focus.
    let popup = unsafe { GetLastActivePopup(hwnd) };
    let target = if !popup.is_invalid() && unsafe { IsWindowVisible(popup) }.as_bool() { popup } else { hwnd };
    let bring = || {
        let _ = unsafe { SetForegroundWindow(target) };
    };
    let settled = |ms| wait_for(Duration::from_millis(ms), || has_focus(hwnd));

    bring();
    if settled(80) {
        return Ok(());
    }
    crate::input::with_alt_tap(bring);
    if settled(150) {
        return Ok(());
    }
    with_attached_input(target, bring);
    if settled(200) {
        return Ok(());
    }
    // Last resort: a window that is restored takes the focus.
    crate::input::with_alt_tap(|| unsafe {
        let _ = BringWindowToTop(target);
        SwitchToThisWindow(target, true);
    });
    if settled(300) {
        return Ok(());
    }
    Err(HandsError::Os(format!("O Windows não deixou trazer “{}” para a frente. Clique nela uma vez e tente de novo.", title(hwnd))))
}

/// Shares the input queue with the current foreground thread, which lets us change the foreground.
fn with_attached_input(target: HWND, action: impl FnOnce()) {
    unsafe {
        let front = GetForegroundWindow();
        let ours = GetCurrentThreadId();
        // Attaching to a hung thread would hang us too.
        let threads: Vec<u32> = [front, target]
            .into_iter()
            .filter(|w| !w.is_invalid() && !IsHungAppWindow(*w).as_bool())
            .map(|w| GetWindowThreadProcessId(w, None))
            .filter(|thread| *thread != 0 && *thread != ours)
            .collect();
        let attached: Vec<u32> = threads.into_iter().filter(|thread| AttachThreadInput(ours, *thread, true).as_bool()).collect();
        if !IsHungAppWindow(target).as_bool() {
            let _ = BringWindowToTop(target);
        }
        action();
        for thread in attached {
            let _ = AttachThreadInput(ours, thread, false);
        }
    }
}

fn looks_like_dialog_title(raw: &str) -> bool {
    let norm = text::norm(raw);
    norm.split(' ').any(|word| {
        matches!(
            word,
            "save" | "salvar" | "unsaved" | "salvo" | "discard" | "descartar" | "confirm" | "confirmar"
                | "alteracoes" | "changes" | "exit" | "sair" | "close" | "fechar"
        )
    })
}

fn visible_related_windows(target: HWND, target_pid: u32) -> Vec<HWND> {
    struct Search {
        target: HWND,
        target_pid: u32,
        found: Vec<HWND>,
    }
    unsafe extern "system" fn visit(hwnd: HWND, data: LPARAM) -> BOOL {
        let search = unsafe { &mut *(data.0 as *mut Search) };
        if hwnd != search.target
            && unsafe { IsWindowVisible(hwnd) }.as_bool()
            && (pid_of(hwnd) == search.target_pid
                || unsafe { GetWindow(hwnd, GW_OWNER) }.is_ok_and(|owner| owner == search.target))
        {
            search.found.push(hwnd);
        }
        true.into()
    }
    let mut search = Search { target, target_pid, found: Vec::new() };
    let _ = unsafe { EnumWindows(Some(visit), LPARAM(&raw mut search as isize)) };
    search.found
}

fn detect_save_dialog(hwnd: HWND, target_pid: u32, before_popups: &HashSet<isize>) -> Option<(isize, String)> {
    let owner_disabled = !unsafe { IsWindowEnabled(hwnd) }.as_bool();
    let popup = unsafe { GetLastActivePopup(hwnd) };
    if !popup.is_invalid() && popup != hwnd && unsafe { IsWindowVisible(popup) }.as_bool() {
        let popup_title = title(popup);
        let is_new = !before_popups.contains(&(popup.0 as isize));
        if owner_disabled || is_new || class(popup) == "#32770" || looks_like_dialog_title(&popup_title) {
            return Some((popup.0 as isize, popup_title));
        }
    }
    for candidate in visible_related_windows(hwnd, target_pid) {
        if before_popups.contains(&(candidate.0 as isize)) {
            continue;
        }
        let owned = unsafe { GetWindow(candidate, GW_OWNER) }.is_ok_and(|owner| owner == hwnd);
        let candidate_class = class(candidate);
        let candidate_title = title(candidate);
        if owned || candidate_class == "#32770" || looks_like_dialog_title(&candidate_title) {
            return Some((candidate.0 as isize, candidate_title));
        }
    }
    None
}

/// Asks the window to close and polls until closed, minimized to tray, blocked by a save dialog, or timed out.
pub fn close_verified(hwnd: isize, timeout: Duration) -> Result<CloseOutcome> {
    let hwnd = usable(hwnd)?;
    let target_pid = pid_of(hwnd);
    let before_popups: HashSet<isize> = visible_related_windows(hwnd, target_pid)
        .into_iter()
        .map(|w| w.0 as isize)
        .collect();
    unsafe { PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)) }
        .map_err(|e| HandsError::os("Não consegui fechar a janela. Tente fechar no X.", e.message()))?;

    let deadline = Instant::now() + timeout;
    let hide_grace = timeout.min(TRAY_HIDE_GRACE);
    let mut hidden_since: Option<Instant> = None;
    loop {
        // A closed Store app is cloaked at once, but its frame stays, and still counts as visible, for a while.
        if !unsafe { IsWindow(Some(hwnd)) }.as_bool() || is_cloaked(hwnd) {
            return Ok(CloseOutcome::Closed);
        }
        if let Some((dialog_hwnd, dialog_title)) = detect_save_dialog(hwnd, target_pid, &before_popups) {
            return Ok(CloseOutcome::SaveDialog { dialog_hwnd, dialog_title });
        }
        if !unsafe { IsWindowVisible(hwnd) }.as_bool() {
            let since = *hidden_since.get_or_insert_with(Instant::now);
            if since.elapsed() >= hide_grace || Instant::now() >= deadline {
                return if !unsafe { IsWindow(Some(hwnd)) }.as_bool() {
                    Ok(CloseOutcome::Closed)
                } else {
                    Ok(CloseOutcome::MinimizedToTray)
                };
            }
        } else {
            hidden_since = None;
        }
        if Instant::now() >= deadline {
            return Ok(CloseOutcome::Timeout);
        }
        sleep(Duration::from_millis(25));
    }
}

/// Asks the window to close and verifies it actually closed instead of hiding to tray or opening a save dialog.
pub fn close(hwnd: isize) -> Result<()> {
    match close_verified(hwnd, CLOSE_VERIFY_TIMEOUT)? {
        CloseOutcome::Closed => Ok(()),
        CloseOutcome::MinimizedToTray => Err(HandsError::Os(
            "window_minimized_to_tray: A janela foi minimizada para a bandeja em vez de fechar.".into(),
        )),
        CloseOutcome::SaveDialog { dialog_title, .. } => {
            let label = if dialog_title.is_empty() { "caixa de diálogo" } else { dialog_title.as_str() };
            Err(HandsError::Os(format!(
                "window_save_dialog: A janela abriu uma confirmação ({label}) antes de fechar."
            )))
        }
        CloseOutcome::Timeout => Err(HandsError::Os(
            "window_close_timeout: A janela não fechou dentro do tempo esperado.".into(),
        )),
    }
}

fn show_verified(hwnd: isize, command: SHOW_WINDOW_CMD, action_label: &str, check: impl Fn(HWND) -> bool) -> Result<()> {
    let hwnd = usable(hwnd)?;
    let _ = unsafe { ShowWindowAsync(hwnd, command) };
    if wait_for(VERIFY_TIMEOUT, || check(hwnd)) {
        Ok(())
    } else {
        Err(HandsError::Os(format!(
            "window_state_timeout: O Windows não confirmou que “{}” foi {action_label}.",
            title(hwnd)
        )))
    }
}

pub fn minimize(hwnd: isize) -> Result<()> {
    show_verified(hwnd, SW_MINIMIZE, "minimizada", |h| unsafe { IsIconic(h) }.as_bool())
}

pub fn maximize(hwnd: isize) -> Result<()> {
    show_verified(hwnd, SW_MAXIMIZE, "maximizada", |h| unsafe { IsZoomed(h) }.as_bool())
}

pub fn restore(hwnd: isize) -> Result<()> {
    let target = usable(hwnd)?;
    let was_minimized = unsafe { IsIconic(target) }.as_bool();
    let was_maximized = unsafe { IsZoomed(target) }.as_bool();
    show_verified(hwnd, SW_RESTORE, "restaurada", |h| {
        let iconic = unsafe { IsIconic(h) }.as_bool();
        let zoomed = unsafe { IsZoomed(h) }.as_bool();
        if was_minimized {
            !iconic
        } else if was_maximized {
            !zoomed
        } else {
            !iconic && !zoomed
        }
    })
}

fn part(work: RECT, side: Side) -> RECT {
    let (middle_x, middle_y) = (work.left + (work.right - work.left) / 2, work.top + (work.bottom - work.top) / 2);
    let mut out = work;
    if matches!(side, Side::Left | Side::TopLeft | Side::BottomLeft) {
        out.right = middle_x;
    }
    if matches!(side, Side::Right | Side::TopRight | Side::BottomRight) {
        out.left = middle_x;
    }
    if matches!(side, Side::Top | Side::TopLeft | Side::TopRight) {
        out.bottom = middle_y;
    }
    if matches!(side, Side::Bottom | Side::BottomLeft | Side::BottomRight) {
        out.top = middle_y;
    }
    out
}

/// Grows the target by the invisible borders, so the visible frame fills it.
fn with_borders(target: RECT, window: RECT, frame: RECT) -> RECT {
    RECT {
        left: target.left - (frame.left - window.left),
        top: target.top - (frame.top - window.top),
        right: target.right + (window.right - frame.right),
        bottom: target.bottom + (window.bottom - frame.bottom),
    }
}

fn rect_matches_snap(before: RECT, actual: RECT, target: RECT) -> bool {
    let near = |a: i32, b: i32| (a - b).abs() <= 16;
    let exact = near(actual.left, target.left)
        && near(actual.top, target.top)
        && near(actual.right, target.right)
        && near(actual.bottom, target.bottom);
    // Respect windows with minimum width/height that still moved into the requested corner.
    let corner_moved = before != actual && near(actual.left, target.left) && near(actual.top, target.top);
    exact || corner_moved
}

/// Fills one half or quarter of the monitor the window is on, above the taskbar.
pub fn snap(hwnd: isize, side: Side) -> Result<()> {
    let hwnd = usable(hwnd)?;
    unsafe {
        let mut monitor = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut monitor).as_bool() {
            return Err(HandsError::Os("Não achei o monitor dessa janela. Tente de novo.".into()));
        }
        if IsIconic(hwnd).as_bool() || IsZoomed(hwnd).as_bool() {
            let _ = ShowWindowAsync(hwnd, SW_RESTORE);
            wait_for(Duration::from_millis(400), || !IsIconic(hwnd).as_bool() && !IsZoomed(hwnd).as_bool());
            // The frame bounds follow the restore animation.
            sleep(Duration::from_millis(60));
        }
        let target = part(monitor.rcWork, side);
        let before = frame_rect(hwnd);
        let place = with_borders(target, window_rect(hwnd), before);
        let flags = SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_ASYNCWINDOWPOS;
        SetWindowPos(hwnd, None, place.left, place.top, place.right - place.left, place.bottom - place.top, flags)
            .map_err(|e| HandsError::os("Não consegui mover a janela. Tente arrastar com o mouse.", e.message()))?;
        if wait_for(VERIFY_TIMEOUT, || rect_matches_snap(before, frame_rect(hwnd), target)) {
            Ok(())
        } else {
            Err(HandsError::Os(format!(
                "window_snap_timeout: O Windows não confirmou o posicionamento de “{}”.",
                title(hwnd)
            )))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(title: &str, process: &str) -> WindowInfo {
        WindowInfo {
            hwnd: 1,
            title: title.into(),
            process: process.into(),
            pid: 1,
            minimized: false,
            maximized: false,
            foreground: false,
            elevated: false,
            rect: Rect::default(),
        }
    }

    fn rect(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
        RECT { left, top, right, bottom }
    }

    #[test]
    fn scores_windows() {
        let chrome = window("Como fazer pão - YouTube - Google Chrome", "chrome");
        let code = window("main.rs - lowfly - Visual Studio Code", "Code");
        let files = window("Downloads - Explorador de Arquivos", "explorer");
        let whatsapp = window("WhatsApp", "WhatsApp.Root");
        let get = |query: &str, w: &WindowInfo| score(&text::query(query), w, Some("chrome"));
        assert_eq!(get("navegador", &chrome), 100);
        assert_eq!(get("navegador", &code), 0);
        assert!(get("pao", &chrome) > 0 && get("YouTube", &chrome) > 0);
        assert!(get("vs code", &code) > 90 && get("vscode", &code) > 90);
        assert!(get("explorador", &files) > 90 && get("arquivos", &files) > 90);
        assert!(get("zap", &whatsapp) > 90);
        assert_eq!(get("spotify", &chrome), 0);
        assert!(get("chrome", &chrome) > get("chrome", &window("chrome tips - Bloco de Notas", "Notepad")));
    }

    #[test]
    fn a_known_app_is_never_part_of_another_word() {
        let get = |query: &str, title: &str, process: &str| score(query, &window(title, process), None);
        assert_eq!(get("pasta", "Pasta1 - Excel", "EXCEL"), 0);
        assert_eq!(get("opera", "Operação Lava Jato - Google Chrome", "chrome"), 0);
        assert!(get("excel", "Pasta1 - Excel", "EXCEL") > 90);
        assert!(get("mine", "Minecraft 1.20.4 - Singleplayer", "javaw") > 0, "a nickname of the app in the title");
        assert!(get("relat", "Relatório.docx - Word", "WINWORD") > 0, "other names may be said in part");
    }

    #[test]
    fn a_browser_wins_over_the_web_apps_in_its_process() {
        for said in ["chrome", "navegador"] {
            let open = vec![window("WhatsApp", "chrome"), window("Nova guia - Google Chrome", "chrome")];
            assert_eq!(matching(said, Some("chrome"), open)[0].title, "Nova guia - Google Chrome", "{said}");
        }
    }

    #[test]
    fn slips_of_speech_recognition_still_find_the_window() {
        for (said, process) in [("uatsap", "WhatsApp.Root"), ("vs cold", "Code")] {
            let open = vec![window("WhatsApp", "WhatsApp.Root"), window("main.rs - x - Visual Studio Code", "Code")];
            assert_eq!(matching(said, None, open).first().map(|w| w.process.as_str()), Some(process), "{said}");
        }
    }

    #[test]
    fn halves_and_quarters_cover_the_work_area() {
        let work = rect(-1921, 0, 0, 1041);
        assert_eq!(part(work, Side::Left).right, part(work, Side::Right).left);
        assert_eq!(part(work, Side::Top).bottom, part(work, Side::Bottom).top);
        assert_eq!(part(work, Side::BottomRight), rect(-961, 520, 0, 1041));
    }

    #[test]
    fn invisible_borders_are_compensated() {
        let placed = with_borders(rect(0, 0, 960, 1040), rect(100, 100, 500, 500), rect(107, 100, 493, 493));
        assert_eq!(placed, rect(-7, 0, 967, 1047));
    }

    #[test]
    fn window_matching_enforces_threshold_and_ambiguity() {
        let w1 = window("Relatório - Google Chrome", "chrome");
        let w2 = window("Docs - Google Chrome", "chrome");
        assert!(matches!(
            select_match(vec![(39, w1.clone())], MatchPolicy::STANDARD),
            Err(FindError::Weak { best_score: 39, .. })
        ));
        assert!(matches!(
            select_match(vec![(80, w1.clone()), (72, w2.clone())], MatchPolicy::CLOSE),
            Err(FindError::Ambiguous { candidates }) if candidates.len() == 2
        ));
        assert_eq!(
            select_match(vec![(96, w1.clone()), (70, w2)], MatchPolicy::CLOSE).unwrap(),
            w1
        );
    }

    #[test]
    fn snap_verification_accepts_exact_and_min_size_corner_move() {
        let before = rect(100, 100, 1100, 800);
        let target = rect(0, 0, 960, 1040);
        assert!(rect_matches_snap(before, rect(2, 0, 958, 1040), target));
        assert!(rect_matches_snap(before, rect(0, 0, 1024, 1040), target));
        assert!(!rect_matches_snap(before, before, target));
    }
}
