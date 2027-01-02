//! Installed apps: list, open (or focus when already open), and open links.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;
use windows::Win32::Foundation::{CloseHandle, HANDLE, PROPERTYKEY};
use windows::Win32::System::Com::IBindCtx;
use windows::Win32::System::Threading::GetProcessId;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow, SW_SHOWNORMAL};
use windows::core::{GUID, HSTRING, PCWSTR, PWSTR};

use crate::com::{Com, take_pwstr};
use crate::windows::{self as desktop, WindowInfo};
use crate::{Cancel, HandsError, Result, text};

pub const ERR_APP_NOT_FOUND: &str = "app_not_found";
pub const ERR_CATALOGUE_UNAVAILABLE: &str = "catalogue_unavailable";
pub const ERR_FOCUS_DENIED: &str = "focus_denied";
pub const ERR_SHELL_REJECTED: &str = "shell_rejected";
pub const ERR_LAUNCH_TIMEOUT: &str = "launch_timeout";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppEntry {
    pub name: String,
    /// App identity (AUMID) in shell:AppsFolder, or the full path of a shortcut.
    pub id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum LaunchState {
    AlreadyFocused,
    Dispatched,
    WindowReady,
    Focused,
    Timeout,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Opened {
    pub name: String,
    pub window: Option<WindowInfo>,
    /// `false` when the app was open already and only got the focus.
    pub launched: bool,
    pub state: LaunchState,
}

#[derive(Debug, Clone)]
struct Entry {
    app: AppEntry,
    /// Normalised name.
    key: String,
    /// Normalised file stem of the program behind it, when Windows knows it.
    exe: Option<String>,
    /// Alternate launch targets (e.g. Start Menu / Desktop shortcuts) sharing the same normalised name.
    alternates: Vec<AppEntry>,
}

impl Entry {
    fn new(name: String, id: String, target: Option<&str>) -> Self {
        let exe = target.and_then(exe_stem).or_else(|| exe_stem(&id));
        Self { key: text::norm(&name), exe, app: AppEntry { name, id }, alternates: Vec::new() }
    }

    fn is_shortcut(&self) -> bool {
        let id = self.app.id.to_ascii_lowercase();
        id.ends_with(".lnk") || id.ends_with(".url")
    }

    fn push_alternate(&mut self, alt: AppEntry, alt_exe: Option<String>) {
        if self.exe.is_none() {
            self.exe = alt_exe;
        }
        let exists = self.app.id.eq_ignore_ascii_case(&alt.id)
            || self.alternates.iter().any(|existing| existing.id.eq_ignore_ascii_case(&alt.id));
        if !exists {
            self.alternates.push(alt);
        }
    }

    fn candidates(&self) -> Vec<Entry> {
        let mut out = Vec::with_capacity(1 + self.alternates.len());
        out.push(self.clone());
        for alt in &self.alternates {
            out.push(Entry {
                app: alt.clone(),
                key: self.key.clone(),
                exe: self.exe.clone().or_else(|| exe_stem(&alt.id)),
                alternates: Vec::new(),
            });
        }
        out
    }
}

/// Programs that start other programs. Their name says nothing about the window that shows up.
const LAUNCHERS: &[&str] = &[
    "update", "chrome proxy", "msedge proxy", "cmd", "rundll32", "java", "javaw", "python", "pythonw", "powershell", "pwsh", "wscript",
    "mmc", "control", "conhost", "msiexec", "launcher", "hh", "steam", "wsl",
];

fn exe_stem(path: &str) -> Option<String> {
    let file = path.rsplit(['\\', '/']).next()?;
    let stem = file.to_ascii_lowercase().strip_suffix(".exe").map(text::norm)?;
    (!stem.is_empty()).then_some(stem)
}

// ---------------------------------------------------------------------------------------------- catalogue

struct Cache {
    entries: Arc<Vec<Entry>>,
    at: Instant,
}

static CACHE: Mutex<Option<Cache>> = Mutex::new(None);
/// Serializes scans without ever holding `CACHE`, so readers never block on shell enumeration.
static SCAN_LOCK: Mutex<()> = Mutex::new(());
static REFRESHING: AtomicBool = AtomicBool::new(false);
static LAST_CATALOGUE_ERROR: Mutex<Option<String>> = Mutex::new(None);
const FRESH: Duration = Duration::from_secs(300);
const SCAN_TIMEOUT: Duration = Duration::from_secs(10);

struct RefreshGuard;

impl Drop for RefreshGuard {
    fn drop(&mut self) {
        REFRESHING.store(false, SeqCst);
    }
}

fn cached_snapshot() -> Option<(Arc<Vec<Entry>>, Duration)> {
    CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .map(|cached| (cached.entries.clone(), cached.at.elapsed()))
}

fn set_catalogue_error(error: Option<String>) {
    *LAST_CATALOGUE_ERROR.lock().unwrap_or_else(|e| e.into_inner()) = error;
}

/// Last error from scanning the Windows app catalogue, if any.
pub fn catalogue_error() -> Option<String> {
    LAST_CATALOGUE_ERROR.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Reads the catalogue again on an STA thread with a timeout, outside any cache lock.
fn scan() -> std::result::Result<Arc<Vec<Entry>>, String> {
    let (sender, receiver) = channel();
    std::thread::Builder::new()
        .name("lowfly-catalogue-scan".into())
        .spawn(move || {
            let _com = Com::sta();
            let _ = sender.send(read_catalogue());
        })
        .map_err(|e| format!("falha ao iniciar leitura do catálogo ({e})"))?;
    match receiver.recv_timeout(SCAN_TIMEOUT) {
        Ok(Ok(entries)) => Ok(Arc::new(entries)),
        Ok(Err(reason)) => Err(reason),
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => Err("tempo esgotado ao ler o catálogo de aplicativos (10s)".into()),
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => Err("a leitura do catálogo foi interrompida".into()),
    }
}

/// Refreshes outside `CACHE`, publishes complete snapshots atomically, and retains the last good snapshot on failure.
fn refresh_catalogue(max_age: Duration) -> Result<Arc<Vec<Entry>>> {
    if let Some((entries, age)) = cached_snapshot()
        && age <= max_age
    {
        return Ok(entries);
    }
    let _scan_guard = SCAN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((entries, age)) = cached_snapshot()
        && age <= max_age
    {
        return Ok(entries);
    }
    match scan() {
        Ok(fresh) => {
            *CACHE.lock().unwrap_or_else(|e| e.into_inner()) = Some(Cache { entries: fresh.clone(), at: Instant::now() });
            set_catalogue_error(None);
            Ok(fresh)
        }
        Err(reason) => {
            set_catalogue_error(Some(reason.clone()));
            if let Some((last_good, _)) = cached_snapshot() {
                Ok(last_good)
            } else {
                Err(HandsError::Os(format!(
                    "{ERR_CATALOGUE_UNAVAILABLE}: Não consegui ler os aplicativos instalados. ({reason})"
                )))
            }
        }
    }
}

/// The catalogue without waiting when there is any snapshot. Stale ones refresh in the background.
fn entries_checked() -> Result<Arc<Vec<Entry>>> {
    if let Some((entries, age)) = cached_snapshot() {
        if age > FRESH && !REFRESHING.swap(true, SeqCst) {
            std::thread::spawn(|| {
                let _guard = RefreshGuard;
                let _ = refresh_catalogue(FRESH);
            });
        }
        return Ok(entries);
    }
    refresh_catalogue(Duration::MAX)
}

fn entries() -> Arc<Vec<Entry>> {
    entries_checked().unwrap_or_else(|_| Arc::new(Vec::new()))
}

/// Fills the cache in the background, so the first "open" is fast.
pub fn warm() {
    std::thread::spawn(|| {
        let _ = entries_checked();
    });
}

/// Everything that can be opened by name.
pub fn list() -> Vec<AppEntry> {
    entries().iter().map(|entry| entry.app.clone()).collect()
}

fn push_grouped_entry(all: &mut Vec<Entry>, by_key: &mut HashMap<String, usize>, candidate: Entry) {
    if candidate.key.is_empty() {
        return;
    }
    if let Some(&idx) = by_key.get(&candidate.key) {
        all[idx].push_alternate(candidate.app, candidate.exe);
    } else {
        let idx = all.len();
        by_key.insert(candidate.key.clone(), idx);
        all.push(candidate);
    }
}

fn read_catalogue() -> std::result::Result<Vec<Entry>, String> {
    let mut all = Vec::new();
    let mut by_key = HashMap::new();
    let apps_result = apps_folder();
    let apps_err = match apps_result {
        Ok(apps) => {
            for entry in apps {
                push_grouped_entry(&mut all, &mut by_key, entry);
            }
            None
        }
        Err(reason) => Some(reason),
    };
    for folder in [FOLDERID_Desktop, FOLDERID_PublicDesktop, FOLDERID_StartMenu, FOLDERID_CommonStartMenu] {
        let Some(root) = known_folder(&folder) else { continue };
        let depth = if folder == FOLDERID_Desktop || folder == FOLDERID_PublicDesktop { 0 } else { 4 };
        let mut files = Vec::new();
        shortcuts(&root, depth, &mut files);
        for file in files {
            let Some(name) = file.file_stem().map(|s| s.to_string_lossy().into_owned()) else { continue };
            let id = file.to_string_lossy().into_owned();
            let target = shortcut_target(&id);
            // Keep Start Menu / Desktop shortcuts as alternates instead of discarding them when AppsFolder shares the name.
            push_grouped_entry(&mut all, &mut by_key, Entry::new(name, id, target.as_deref()));
        }
    }
    if all.is_empty() {
        if let Some(reason) = apps_err {
            return Err(reason);
        }
        return Err("nenhum aplicativo encontrado no catálogo".into());
    }
    Ok(all)
}

fn apps_folder() -> std::result::Result<Vec<Entry>, String> {
    let mut out = Vec::new();
    unsafe {
        let folder = SHGetKnownFolderItem::<IShellItem>(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, None)
            .map_err(|e| format!("AppsFolder indisponível ({e})"))?;
        let items = folder
            .BindToHandler::<_, IEnumShellItems>(None::<&IBindCtx>, &BHID_EnumItems)
            .map_err(|e| format!("AppsFolder não pôde ser enumerado ({e})"))?;
        loop {
            let mut batch = [None];
            if items.Next(&mut batch, None).is_err() {
                break;
            }
            let [Some(item)] = batch else { break };
            let name = item.GetDisplayName(SIGDN_NORMALDISPLAY).ok().and_then(take_pwstr);
            let id = item.GetDisplayName(SIGDN_PARENTRELATIVEPARSING).ok().and_then(take_pwstr);
            if let (Some(name), Some(id)) = (name, id) {
                // Asking for the target reads a file. Store apps, links and plain paths need no answer.
                let known = id.contains(['!', '\\']) || id.contains("://");
                let target = if known { None } else { link_target(&item) };
                out.push(Entry::new(name, id, target.as_deref()));
            }
        }
    }
    Ok(out)
}

fn shell_item(path: &str) -> Option<IShellItem> {
    unsafe { SHCreateItemFromParsingName(&HSTRING::from(path), None::<&IBindCtx>) }.ok()
}

fn link_target(item: &IShellItem) -> Option<String> {
    // System.Link.TargetParsingPath
    const TARGET: PROPERTYKEY = PROPERTYKEY { fmtid: GUID::from_u128(0xb9b4b3fc_2b51_4a42_b5d8_324146afcf25), pid: 2 };
    let item: IShellItem2 = windows::core::Interface::cast(item).ok()?;
    unsafe { item.GetString(&TARGET) }.ok().and_then(take_pwstr)
}

/// The shell takes 4 ms for each of hundreds of shortcuts, so it is asked only once about each. The catalogue is read
/// again whenever an app is not found, and the person waits for that.
fn shortcut_target(path: &str) -> Option<String> {
    static KNOWN: Mutex<BTreeMap<String, String>> = Mutex::new(BTreeMap::new());
    let known = || KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(target) = known().get(path) {
        return Some(target.clone());
    }
    let target = link_target(&shell_item(path)?)?;
    known().insert(path.into(), target.clone());
    Some(target)
}

fn known_folder(id: &GUID) -> Option<PathBuf> {
    unsafe { SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None) }.ok().and_then(take_pwstr).map(PathBuf::from)
}

fn shortcuts(folder: &Path, depth: u32, out: &mut Vec<PathBuf>) {
    let Ok(items) = std::fs::read_dir(folder) else { return };
    for item in items.flatten() {
        let path = item.path();
        if item.file_type().is_ok_and(|kind| kind.is_dir()) {
            if depth > 0 {
                shortcuts(&path, depth - 1, out);
            }
        } else if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("lnk") || e.eq_ignore_ascii_case("url")) {
            out.push(path);
        }
    }
}

// ---------------------------------------------------------------------------------------------- browser

fn browser_association(what: ASSOCSTR) -> Option<String> {
    let mut buffer = [0u16; 1024];
    let mut length = buffer.len() as u32;
    let read = unsafe { AssocQueryStringW(ASSOCF_NONE, what, windows::core::w!("https"), PCWSTR::null(), Some(PWSTR(buffer.as_mut_ptr())), &mut length) };
    if read.is_err() {
        return None;
    }
    let end = buffer.iter().position(|u| *u == 0)?;
    (end > 0).then(|| String::from_utf16_lossy(&buffer[..end]))
}

/// Name of the browser that opens links, e.g. "Google Chrome".
pub fn default_browser() -> Option<String> {
    browser_association(ASSOCSTR_FRIENDLYAPPNAME)
}

/// Normalised process name of the default browser, e.g. "chrome".
pub(crate) fn browser_process() -> Option<String> {
    exe_stem(&browser_association(ASSOCSTR_EXECUTABLE)?)
}

// ---------------------------------------------------------------------------------------------- matching

/// Lowest score that is still the app the person asked for.
const ACCEPT: u32 = 45;

fn score_entry(query: &str, entry: &Entry) -> u32 {
    let mut score = text::score_with_aliases(query, &entry.key);
    if let Some(exe) = &entry.exe
        && !LAUNCHERS.contains(&exe.as_str())
    {
        if exe == query {
            score = score.max(90);
        }
        if text::alias(query).is_some_and(|a| a.processes.contains(&exe.as_str())) {
            score = score.max(86);
        }
    }
    if is_side_door(query, entry) {
        score = score.saturating_sub(50);
    }
    score
}

/// "Uninstall Foo" and "Foo Help" must not win when the person says "Foo".
fn is_side_door(query: &str, entry: &Entry) -> bool {
    let side_door = |word: &str| {
        matches!(
            word,
            "uninstall" | "uninstaller" | "desinstalar" | "desinstalador" | "remove" | "help" | "ajuda" | "readme" | "leiame" | "manual"
                | "documentation" | "website" | "site" | "faq" | "faqs" | "license" | "repair"
        )
    };
    entry.key.split(' ').any(side_door) && !query.split(' ').any(side_door)
}

fn best<'a>(query: &str, entries: &'a [Entry]) -> Option<&'a Entry> {
    entries
        .iter()
        .map(|entry| (score_entry(query, entry), entry))
        .filter(|(score, _)| *score >= ACCEPT)
        // On a tie: real apps before shortcuts, then the shorter name.
        .max_by_key(|(score, entry)| (*score, !entry.is_shortcut(), std::cmp::Reverse(entry.key.len())))
        .map(|(_, entry)| entry)
}

fn best_browser<'a>(entries: &'a [Entry], browser_name: Option<&str>, browser_proc: Option<&str>) -> Option<&'a Entry> {
    entries
        .iter()
        .find(|entry| browser_name.is_some_and(|name| entry.key == name))
        .or_else(|| entries.iter().find(|entry| browser_proc.is_some_and(|proc_name| entry.exe.as_deref() == Some(proc_name))))
        // "Navegador Opera GX" starts through launcher.exe, but its windows belong to "opera".
        .or_else(|| {
            let process = browser_proc?;
            entries.iter().filter(|entry| names_process(entry, process)).min_by_key(|entry| entry.key.len())
        })
}

/// The program's name is a word of the app's name, and nothing better is known about the app.
fn names_process(entry: &Entry, process: &str) -> bool {
    process.len() >= 4
        && entry.exe.as_deref().is_none_or(|exe| exe == "launcher")
        && !entry.app.id.contains("://")
        && entry.key.split(' ').any(|word| word == process)
}

/// The app that `open` would pick for this name, without opening anything.
pub fn resolve(name: &str) -> Option<AppEntry> {
    let query = text::query(name);
    let (browser_name, browser_proc) = if text::is_browser(&query) {
        (default_browser().map(|n| text::norm(&n)), browser_process())
    } else {
        (None, None)
    };
    lookup_with_browser(&query, &entries(), browser_name.as_deref(), browser_proc.as_deref()).map(|entry| entry.app)
}

/// Like `resolve`, but with the error `open` would give: it lists the closest names. Opens nothing.
pub fn find(name: &str) -> Result<AppEntry> {
    let query = text::query(name);
    if query.is_empty() {
        return Err(HandsError::NotFound(format!("{ERR_APP_NOT_FOUND}: Faltou dizer o nome do aplicativo.")));
    }
    let known = entries_checked()?;
    let (browser_name, browser_proc) = if text::is_browser(&query) {
        (default_browser().map(|n| text::norm(&n)), browser_process())
    } else {
        (None, None)
    };
    lookup_with_browser(&query, &known, browser_name.as_deref(), browser_proc.as_deref())
        .map(|entry| entry.app)
        .ok_or_else(|| not_found(name, &query, &known))
}

#[cfg(test)]
fn lookup(query: &str, entries: &[Entry]) -> Option<Entry> {
    lookup_with_browser(query, entries, None, None)
}

fn lookup_with_browser(
    query: &str,
    entries: &[Entry],
    browser_name: Option<&str>,
    browser_proc: Option<&str>,
) -> Option<Entry> {
    let exact = |query: &str| {
        if text::is_browser(query) {
            best_browser(entries, browser_name, browser_proc)
        } else {
            best(query, entries)
        }
    };
    exact(query)
        // Speech recognition slips: "whats up", "calculadoura".
        .or_else(|| text::heard(query).and_then(exact))
        .or_else(|| best_loose(query, entries))
        // "Minecraft" where only another launcher of it is installed.
        .or_else(|| text::stand_ins(query).iter().find_map(|name| entries.iter().find(|entry| entry.key == *name)))
        .cloned()
}

/// Last chance: every word said is in the name, give or take a letter.
fn best_loose<'a>(query: &str, entries: &'a [Entry]) -> Option<&'a Entry> {
    entries
        .iter()
        .map(|entry| (text::score_loose(query, &entry.key), entry))
        .filter(|(score, entry)| *score >= ACCEPT && !is_side_door(query, entry))
        .max_by_key(|(score, entry)| (*score, !entry.is_shortcut(), std::cmp::Reverse(entry.key.len())))
        .map(|(_, entry)| entry)
}

fn not_found(asked: &str, query: &str, entries: &[Entry]) -> HandsError {
    // Words that say nothing about which app it is.
    let telling = |word: &&str| word.chars().count() >= 4 && !matches!(*word, "microsoft" | "windows" | "games" | "game" | "launcher" | "studio");
    let said: Vec<&str> = query.split(' ').filter(telling).collect();
    let mut close: Vec<(f32, &Entry)> = entries
        .iter()
        .filter(|entry| !is_side_door(query, entry))
        .map(|entry| {
            let by_word = entry
                .key
                .split(' ')
                .filter(telling)
                .flat_map(|word| said.iter().map(move |q| text::similarity(q, word)))
                .fold(0.0, f32::max);
            let near = text::similarity(query, &entry.key).max(by_word);
            (near * 100.0 + score_entry(query, entry) as f32, entry)
        })
        // Only names that really look like what was said. A list of strangers helps nobody.
        .filter(|(near, _)| *near >= 70.0)
        .collect();
    close.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.key.len().cmp(&b.1.key.len())));
    let names: Vec<&str> = close.iter().take(5).map(|(_, entry)| entry.app.name.as_str()).collect();
    if names.is_empty() {
        return HandsError::NotFound(format!(
            "{ERR_APP_NOT_FOUND}: Não achei “{}” neste computador. Pode não estar instalado.",
            asked.trim()
        ));
    }
    HandsError::NotFound(format!(
        "{ERR_APP_NOT_FOUND}: Não achei “{}”. Os nomes mais parecidos: {}.",
        asked.trim(),
        names.join(", ")
    ))
}

/// Does this window belong to that app?
fn owns(entry: &Entry, window: &WindowInfo) -> bool {
    let process = text::norm(&window.process);
    let title = text::norm(&window.title);
    if let Some(exe) = &entry.exe
        && !LAUNCHERS.contains(&exe.as_str())
        && *exe == process
    {
        return true;
    }
    if process == entry.key || title == entry.key || names_process(entry, &process) {
        return true;
    }
    if text::alias(&entry.key).is_some_and(|a| a.processes.contains(&process.as_str())) {
        return true;
    }
    // "Document - App name". Browsers end with their own name, so a page about the app does not match.
    let last = window.title.rsplit(" - ").next().is_some_and(|part| text::norm(part) == entry.key);
    let same_words = !process.is_empty() && process.replace(' ', "") == entry.key.replace(' ', "");
    last || same_words || desktop::app_id(window).is_some_and(|id| id.eq_ignore_ascii_case(&entry.app.id))
}

/// Shares a long word with the name. Kept for reference; launch matching uses strict PID/exe/owns checks.
#[allow(dead_code)]
fn resembles(entry: &Entry, window: &WindowInfo) -> bool {
    let text = text::norm(&format!("{} {}", window.title, window.process));
    entry.key.split(' ').filter(|word| word.len() >= 4 && !matches!(*word, "microsoft" | "windows")).any(|word| text.split(' ').any(|t| t == word))
}

// ---------------------------------------------------------------------------------------------- launching

/// Structured error returned by `ShellExecuteExW`.
#[derive(Debug, Clone)]
struct ShellError {
    code: u32,
    win32: Option<u32>,
    message: String,
    pre_launch_rejection: bool,
}

impl ShellError {
    fn from_win(error: windows::core::Error) -> Self {
        let code = error.code().0 as u32;
        let win32 = ((code & 0xFFFF_0000) == 0x8007_0000).then_some(code & 0xFFFF);
        let pre_launch_rejection = is_pre_launch_rejection(code, win32);
        Self { code, win32, message: error.message(), pre_launch_rejection }
    }

    fn label(&self) -> String {
        match self.win32 {
            Some(win32) => format!("win32={win32}, hr={:#010x}", self.code),
            None => format!("hr={:#010x}", self.code),
        }
    }
}

/// Only retry an alternate shortcut when the shell definitively rejected the entry before launching a process.
fn is_pre_launch_rejection(hr: u32, win32: Option<u32>) -> bool {
    matches!(win32, Some(2 | 3 | 11 | 123 | 193 | 1155 | 1157)) || matches!(hr, 0x8004_01F5 | 0x8004_0154)
}

fn format_shell_error(app_name: &str, err: &ShellError) -> HandsError {
    HandsError::Os(format!(
        "{ERR_SHELL_REJECTED} ({}): Não consegui abrir {app_name}. Tente pelo menu Iniciar. ({})",
        err.label(),
        err.message
    ))
}

fn focus_error(err: HandsError, context: &str) -> HandsError {
    match err {
        HandsError::Os(msg) => HandsError::Os(format!("{ERR_FOCUS_DENIED}: {context} ({msg})")),
        other => other,
    }
}

/// Opens a file, app or link with the shell on its own STA thread. Returns the process id, 0 when unknown.
/// Dropping the receiver is fine: the launch goes on by itself.
fn shell_open(target: String) -> std::sync::mpsc::Receiver<std::result::Result<u32, ShellError>> {
    let (sender, receiver) = channel();
    std::thread::spawn(move || {
        let _com = Com::sta();
        let file = HSTRING::from(target);
        let mut info = SHELLEXECUTEINFOW {
            cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI | SEE_MASK_NOCLOSEPROCESS,
            lpFile: PCWSTR(file.as_ptr()),
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };
        let result = unsafe {
            let _ = AllowSetForegroundWindow(ASFW_ANY);
            ShellExecuteExW(&mut info).map_err(ShellError::from_win).map(|()| {
                if info.hProcess == HANDLE::default() {
                    return 0;
                }
                let pid = GetProcessId(info.hProcess);
                let _ = CloseHandle(info.hProcess);
                pid
            })
        };
        let _ = sender.send(result);
    });
    receiver
}

fn launch_target(entry: &Entry) -> String {
    // Some Start menu items are links themselves, such as Steam games.
    if entry.is_shortcut() || entry.app.id.contains("://") { entry.app.id.clone() } else { format!("shell:AppsFolder\\{}", entry.app.id) }
}

/// The window to bring back for an app that runs already. The main one has the name of the app in its title;
/// an app may also have small windows of its own, such as the friends list of Steam.
fn main_window(entry: &Entry, open: Vec<WindowInfo>) -> Option<WindowInfo> {
    // Their main window always has the name of the app. Launching again shows it when only others are open,
    // such as a web app that runs in the process of its browser.
    const NAMED: [&str; 4] = ["steam", "epic games launcher", "google chrome", "microsoft edge"];
    let mut owned: Vec<WindowInfo> = open.into_iter().filter(|window| owns(entry, window)).collect();
    let named = |w: &WindowInfo| text::has_words(&text::norm(&w.title), &entry.key);
    if let Some(index) = owned.iter().position(named) {
        return Some(owned.swap_remove(index));
    }
    if NAMED.contains(&entry.key.as_str()) { None } else { owned.into_iter().next() }
}

fn focus_open(entry: &Entry) -> Result<Option<WindowInfo>> {
    let Some(window) = main_window(entry, desktop::list()) else { return Ok(None) };
    desktop::focus(window.hwnd).map_err(|e| focus_error(e, &format!("{} já está aberto, mas o foco foi recusado", entry.app.name)))?;
    let ready = refreshed(window);
    if !ready.foreground {
        return Err(HandsError::Os(format!(
            "{ERR_FOCUS_DENIED}: {} já está aberto, mas não confirmou o foco.",
            entry.app.name
        )));
    }
    Ok(Some(ready))
}

/// State after focusing: position, minimised and foreground may have changed.
fn refreshed(window: WindowInfo) -> WindowInfo {
    desktop::list().into_iter().find(|w| w.hwnd == window.hwnd).unwrap_or(window)
}

/// Opens an app by its spoken name in Portuguese or English. When it is open already, only focuses it.
pub fn open(name: &str, cancel: &Cancel) -> Result<Opened> {
    cancel.check()?;
    let query = text::query(name);
    if query.is_empty() {
        return Err(HandsError::NotFound(format!("{ERR_APP_NOT_FOUND}: Faltou dizer o nome do aplicativo.")));
    }
    // Resolve default browser once and pass it consistently through both catalogue and open-window lookup stages.
    let (browser_name, browser_proc) = if text::is_browser(&query) {
        (default_browser().map(|n| text::norm(&n)), browser_process())
    } else {
        (None, None)
    };
    let mut known = entries_checked()?;
    let mut found = lookup_with_browser(&query, &known, browser_name.as_deref(), browser_proc.as_deref());
    if found.is_none() {
        // Perhaps it was installed a moment ago.
        known = refresh_catalogue(Duration::from_secs(15))?;
        found = lookup_with_browser(&query, &known, browser_name.as_deref(), browser_proc.as_deref());
    }
    let Some(entry) = found else {
        // Portable programs are in no menu, but may be open.
        let open = desktop::find_with_browser(&query, browser_proc.as_deref())
            .into_iter()
            .find(|w| desktop::score(&query, w, browser_proc.as_deref()) >= 90);
        if let Some(window) = open {
            desktop::focus(window.hwnd).map_err(|e| focus_error(e, "A janela aberta recusou o foco"))?;
            let window = refreshed(window);
            if !window.foreground {
                return Err(HandsError::Os(format!(
                    "{ERR_FOCUS_DENIED}: “{}” não confirmou o foco.",
                    window.title
                )));
            }
            return Ok(Opened {
                name: window.title.clone(),
                window: Some(window),
                launched: false,
                state: LaunchState::AlreadyFocused,
            });
        }
        return Err(not_found(name, &query, &known));
    };
    cancel.check()?;
    if let Some(window) = focus_open(&entry)? {
        return Ok(Opened {
            name: entry.app.name,
            window: Some(window),
            launched: false,
            state: LaunchState::AlreadyFocused,
        });
    }
    cancel.check()?;
    let (window, state) = launch(&entry, cancel)?;
    Ok(Opened { name: entry.app.name, window: Some(window), launched: true, state })
}

enum LaunchAttemptError {
    ShellRejected(ShellError),
    Timeout { dispatched: bool, pid: u32 },
    Other(HandsError),
}

fn match_launched_window<'a>(entry: &Entry, pid: u32, before: &HashSet<isize>, windows: &'a [WindowInfo]) -> Option<&'a WindowInfo> {
    let is_new = |w: &&WindowInfo| !before.contains(&w.hwnd);
    let strong_exe = |w: &&WindowInfo| {
        let proc_norm = text::norm(&w.process);
        entry.exe.as_deref().is_some_and(|exe| !LAUNCHERS.contains(&exe) && exe == proc_norm)
            || desktop::app_id(w).is_some_and(|id| id.eq_ignore_ascii_case(&entry.app.id))
    };
    windows
        .iter()
        .filter(is_new)
        .find(|w| pid != 0 && w.pid == pid)
        .or_else(|| windows.iter().filter(is_new).find(strong_exe))
        .or_else(|| windows.iter().filter(is_new).find(|w| owns(entry, w)))
        .or_else(|| windows.iter().find(|w| w.foreground && ((pid != 0 && w.pid == pid) || owns(entry, w))))
}

fn launch_one(candidate: &Entry, before: &HashSet<isize>, cancel: &Cancel) -> std::result::Result<(WindowInfo, LaunchState), LaunchAttemptError> {
    let started = shell_open(launch_target(candidate));
    let deadline = Instant::now() + Duration::from_secs(6);
    let mut pid = 0;
    let mut dispatched = false;
    while Instant::now() < deadline {
        cancel.sleep(Duration::from_millis(60)).map_err(LaunchAttemptError::Other)?;
        match started.try_recv() {
            Ok(Ok(id)) => {
                pid = id;
                dispatched = true;
            }
            Ok(Err(err)) => return Err(LaunchAttemptError::ShellRejected(err)),
            Err(_) => {}
        }
        let windows = desktop::list();
        if let Some(window) = match_launched_window(candidate, pid, before, &windows) {
            return bring_up(&candidate.app.name, window.clone()).map_err(LaunchAttemptError::Other);
        }
    }
    Err(LaunchAttemptError::Timeout { dispatched, pid })
}

/// Gives the keyboard to the window of an app that just opened.
fn bring_up(name: &str, window: WindowInfo) -> Result<(WindowInfo, LaunchState)> {
    // Opened, as asked, and Windows lets us do nothing else with it.
    if window.elevated {
        return Ok((window, LaunchState::WindowReady));
    }
    desktop::focus(window.hwnd).map_err(|e| focus_error(e, &format!("{name} abriu (janela pronta), mas o foco foi recusado")))?;
    let ready = refreshed(window);
    if !ready.foreground {
        return Err(HandsError::Os(format!("{ERR_FOCUS_DENIED}: {name} abriu (janela pronta), mas não recebeu o foco.")));
    }
    Ok((ready, LaunchState::Focused))
}

fn launch(entry: &Entry, cancel: &Cancel) -> Result<(WindowInfo, LaunchState)> {
    let before: HashSet<isize> = desktop::list().iter().map(|w| w.hwnd).collect();
    let candidates = entry.candidates();
    let last_index = candidates.len() - 1;
    for (index, candidate) in candidates.iter().enumerate() {
        match launch_one(candidate, &before, cancel) {
            Ok(done) => return Ok(done),
            Err(LaunchAttemptError::ShellRejected(err)) if err.pre_launch_rejection && index < last_index => continue,
            Err(LaunchAttemptError::ShellRejected(err)) => return Err(format_shell_error(&entry.app.name, &err)),
            Err(LaunchAttemptError::Timeout { dispatched: true, pid }) => {
                return Err(HandsError::Os(format!(
                    "{ERR_LAUNCH_TIMEOUT}: {} foi iniciado (dispatched, pid={pid}), mas nenhuma janela correspondente apareceu em 6s.",
                    entry.app.name
                )));
            }
            Err(LaunchAttemptError::Timeout { dispatched: false, .. }) => {
                return Err(HandsError::Os(format!(
                    "{ERR_LAUNCH_TIMEOUT}: O shell do Windows não respondeu ao abrir {} em 6s.",
                    entry.app.name
                )));
            }
            Err(LaunchAttemptError::Other(err)) => return Err(err),
        }
    }
    Err(HandsError::Os(format!("{ERR_LAUNCH_TIMEOUT}: Não consegui abrir {}.", entry.app.name)))
}

// ---------------------------------------------------------------------------------------------- links

fn safe_url(url: &str) -> Result<String> {
    let refuse = |why: &str| Err(HandsError::NotFound(why.to_string()));
    let url = url.trim();
    if url.is_empty() {
        return refuse("Faltou o endereço do site.");
    }
    if url.chars().any(|c| c.is_control() || matches!(c, '"' | '<' | '>' | '\\')) {
        return refuse("Esse endereço tem caracteres inválidos. Diga o site de novo.");
    }
    let url = url.replace(' ', "%20");
    let (scheme, rest) = match url.split_once(':') {
        // "localhost:3000" and "site.com:8080/x" carry a port, not a scheme.
        Some((head, tail)) if !(tail.starts_with(|c: char| c.is_ascii_digit()) && !head.eq_ignore_ascii_case("mailto")) && !head.contains(['/', '?', '#']) => {
            (head.to_ascii_lowercase(), tail.to_string())
        }
        _ => ("https".to_string(), format!("//{}", url.trim_start_matches('/'))),
    };
    match scheme.as_str() {
        "http" | "https" => {
            let host = rest.strip_prefix("//").unwrap_or_default().split(['/', '?', '#']).next().unwrap_or_default();
            let bare = host.rsplit('@').next().unwrap_or_default();
            let name = bare.split(':').next().unwrap_or_default();
            if name.is_empty() || !(name.contains('.') || name.eq_ignore_ascii_case("localhost") || bare.starts_with('[')) {
                return refuse("Esse endereço não parece um site. Diga o endereço completo, como google.com.");
            }
        }
        "mailto" | "ms-settings" => {}
        "steam"
            if ["//open/", "//nav/", "//store/", "//rungameid/", "//url/"]
                .iter()
                .any(|p| rest.to_ascii_lowercase().starts_with(p)) => {}
        _ => return refuse("Só abro sites, e-mail, Configurações e Steam. Diga um endereço como google.com."),
    }
    Ok(format!("{scheme}:{rest}"))
}

/// Opens a link with the default app. Only http, https, mailto, ms-settings and steam.
pub fn open_url(url: &str) -> Result<()> {
    let url = safe_url(url)?;
    match shell_open(url).recv_timeout(Duration::from_secs(6)) {
        Ok(Err(err)) => Err(HandsError::Os(format!(
            "{ERR_SHELL_REJECTED} ({}): Não consegui abrir o endereço. Confira o navegador padrão. ({})",
            err.label(),
            err.message
        ))),
        // Still busy after 6 s: a slow browser start, not an error.
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entries() -> Vec<Entry> {
        [
            ("Calculadora", "Microsoft.WindowsCalculator_8wekyb3d8bbwe!App", None),
            ("Bloco de Notas", "Microsoft.WindowsNotepad_8wekyb3d8bbwe!App", None),
            ("Notepad++", r"{6D809377}\Notepad++\notepad++.exe", None),
            ("Configurações", "windows.immersivecontrolpanel_cw5n1h2txyewy!microsoft.windows.immersivecontrolpanel", None),
            ("Explorador de Arquivos", "Microsoft.Windows.Explorer", Some(r"C:\Windows\explorer.exe")),
            ("Uninstall Spotify", "x", None),
            ("Spotify", "Spotify", Some(r"C:\Users\x\Spotify.exe")),
            ("Discord", "com.squirrel.Discord.Discord", Some(r"C:\Users\x\Update.exe")),
            ("Visual Studio Code", "Microsoft.VisualStudioCode", Some(r"C:\Code\Code.exe")),
            ("Adobe Photoshop 2025", "Photoshop", Some(r"C:\Adobe\Photoshop.exe")),
            ("Navegador Opera GX", "OperaSoftware.OperaGXWebBrowser.1", Some(r"C:\Users\x\Opera GX\launcher.exe")),
            ("Counter-Strike 2", r"C:\Users\x\Desktop\Counter-Strike 2.url", None),
        ]
        .map(|(name, id, target)| Entry::new(name.into(), id.into(), target))
        .to_vec()
    }

    fn window(title: &str, process: &str) -> WindowInfo {
        WindowInfo {
            hwnd: 0,
            title: title.into(),
            process: process.into(),
            pid: 0,
            minimized: false,
            maximized: false,
            foreground: false,
            elevated: false,
            rect: Default::default(),
        }
    }

    fn opened(name: &str) -> Option<String> {
        best(&text::query(name), &entries()).map(|e| e.app.name.clone())
    }

    #[test]
    fn names_in_both_languages() {
        for (said, app) in [
            ("calculator", "Calculadora"),
            ("a calculadora", "Calculadora"),
            ("notepad", "Bloco de Notas"),
            ("notepad++", "Notepad++"),
            ("settings", "Configurações"),
            ("file explorer", "Explorador de Arquivos"),
            ("spotify", "Spotify"),
            ("Spotfy", "Spotify"),
            ("vscode", "Visual Studio Code"),
            ("photoshop", "Adobe Photoshop 2025"),
            ("counter strike", "Counter-Strike 2"),
        ] {
            assert_eq!(opened(said).as_deref(), Some(app), "{said}");
        }
    }

    #[test]
    fn slips_of_speech_recognition_still_find_the_app() {
        let all = entries();
        let found = |said: &str| lookup(&text::query(said), &all).map(|e| e.app.name);
        for (said, app) in [
            ("calculadoura", "Calculadora"),
            ("bloco de nota", "Bloco de Notas"),
            ("esplorador de arquivos", "Explorador de Arquivos"),
            ("minhas pastas", "Explorador de Arquivos"),
            ("configuração", "Configurações"),
            ("spotifai", "Spotify"),
            ("discorde", "Discord"),
            ("vs cold", "Visual Studio Code"),
            ("fotoshop", "Adobe Photoshop 2025"),
            ("ópera", "Navegador Opera GX"),
        ] {
            assert_eq!(found(said).as_deref(), Some(app), "{said}");
        }
        for said in ["whats up", "excell", "maincraft", "obs studio", "fotos", "blender", "spotify uninstal"] {
            assert_eq!(found(said), None, "{said}");
        }
        // Minecraft through another launcher, but the real one first.
        let mut with_launcher = entries();
        with_launcher.push(Entry::new("Modrinth App".into(), "ModrinthApp".into(), None));
        with_launcher.push(Entry::new("TLauncher".into(), r"C:\x\TLauncher.exe".into(), None));
        let minecraft = |said: &str, all: &[Entry]| lookup(&text::query(said), all).map(|e| e.app.name);
        for said in ["minecraft", "o Minecraft", "maincraft", "mine craft"] {
            assert_eq!(minecraft(said, &with_launcher).as_deref(), Some("TLauncher"), "{said}");
        }
        with_launcher.push(Entry::new("Minecraft Launcher".into(), "Microsoft.4297127D64EC6_8wekyb3d8bbwe!Minecraft".into(), None));
        assert_eq!(minecraft("minecraft", &with_launcher).as_deref(), Some("Minecraft Launcher"));
    }

    #[test]
    fn unknown_apps_are_not_guessed() {
        for said in ["whatsapp", "excel", "obs studio", "visual novel maker", "fotos"] {
            assert_eq!(opened(said), None, "{said}");
        }
        let HandsError::NotFound(message) = not_found("spotifi music player", "spotifi music player", &entries()) else { panic!() };
        assert!(message.contains("parecidos: Spotify.") && !message.contains("Uninstall"), "{message}");
        let HandsError::NotFound(message) = not_found("notepad plus", "notepad plus", &entries()) else { panic!() };
        assert!(message.contains("Notepad++"), "{message}");
        // Nothing close: say so instead of listing strangers.
        let HandsError::NotFound(message) = not_found("o Blender", "blender", &entries()) else { panic!() };
        assert_eq!(message, "app_not_found: Não achei “o Blender” neste computador. Pode não estar instalado.");
    }

    #[test]
    fn groups_alternate_shortcuts_and_checks_pre_launch_rejection() {
        let mut all = Vec::new();
        let mut by_key = HashMap::new();
        push_grouped_entry(&mut all, &mut by_key, Entry::new("Spotify".into(), "Broken.AUMID".into(), None));
        push_grouped_entry(
            &mut all,
            &mut by_key,
            Entry::new("Spotify".into(), r"C:\Users\x\Start Menu\Spotify.lnk".into(), Some(r"C:\Users\x\Spotify.exe")),
        );
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].candidates().len(), 2);
        assert_eq!(all[0].exe.as_deref(), Some("spotify"));
        assert!(is_pre_launch_rejection(0x8007_0002, Some(2)));
        assert!(!is_pre_launch_rejection(0x8007_0005, Some(5)));
    }

    #[test]
    fn default_browser_matching_uses_passed_process_consistently() {
        let all = entries();
        let found = best_browser(&all, None, Some("opera"));
        assert_eq!(found.map(|e| e.app.name.as_str()), Some("Navegador Opera GX"));
    }

    #[test]
    fn the_main_window_wins_over_small_ones() {
        let steam = Entry::new("Steam".into(), "Valve.Steam.Client".into(), Some(r"C:\Steam\steam.exe"));
        let friends = || window("Lista de amigos", "steamwebhelper");
        let main = main_window(&steam, vec![friends(), window("Steam", "steamwebhelper")]);
        assert_eq!(main.map(|w| w.title).as_deref(), Some("Steam"));
        assert!(main_window(&steam, vec![friends()]).is_none(), "launching again shows the main window");
        let chrome = Entry::new("Google Chrome".into(), "Chrome".into(), Some(r"C:\Chrome\chrome.exe"));
        assert!(main_window(&chrome, vec![window("WhatsApp", "chrome")]).is_none(), "a web app is not the browser");
        let all = entries();
        let explorer = all.iter().find(|e| e.app.name == "Explorador de Arquivos").unwrap();
        assert!(main_window(explorer, vec![window("Downloads", "explorer")]).is_some());
    }

    /// Task Manager takes these rights by itself, and then Windows ignores what we send it.
    #[test]
    fn an_app_that_runs_as_administrator_counts_as_opened() {
        let window = WindowInfo { elevated: true, ..window("Gerenciador de Tarefas", "Taskmgr") };
        assert!(matches!(bring_up("Gerenciador de Tarefas", window), Ok((_, LaunchState::WindowReady))));
    }

    #[test]
    fn windows_belong_to_their_app() {
        let all = entries();
        let entry = |name: &str| all.iter().find(|e| e.app.name == name).unwrap();
        assert!(owns(entry("Visual Studio Code"), &window("main.rs - x - Visual Studio Code", "Code")));
        assert!(owns(entry("Discord"), &window("#geral | Servidor - Discord", "Discord")));
        assert!(!owns(entry("Discord"), &window("Discord - Google Chrome", "chrome")));
        assert!(!owns(entry("Bloco de Notas"), &window("a.txt - Notepad++", "notepad++")));
        assert!(owns(entry("Bloco de Notas"), &window("a.txt - Bloco de Notas", "Notepad")));
        assert!(owns(entry("Navegador Opera GX"), &window("Notícias - Opera", "opera")));
        assert!(!owns(entry("Discord"), &window("Atualizando", "Update")));
    }

    #[test]
    fn links() {
        for (given, opened) in [
            ("google.com", "https://google.com"),
            ("https://a.com/b c", "https://a.com/b%20c"),
            ("HTTP://a.com", "http://a.com"),
            ("localhost:3000/x", "https://localhost:3000/x"),
            ("a.com/?u=http://b.com", "https://a.com/?u=http://b.com"),
            ("mailto:a@b.com", "mailto:a@b.com"),
            ("ms-settings:display", "ms-settings:display"),
            ("steam://rungameid/730", "steam://rungameid/730"),
        ] {
            assert_eq!(safe_url(given).unwrap(), opened);
        }
        for bad in ["", "javascript:alert(1)", "file:///c:/x.exe", r"C:\x.exe", "C:/x.exe", "tel:123x", "shell:startup", "http://", "calc", "https:foo.com", "steam://uninstall/730", "steam://run/730//-exec"] {
            assert!(safe_url(bad).is_err(), "{bad}");
        }
    }
}
