//! Installed apps: list, open (or focus when already open), and open links.

use std::collections::HashSet;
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppEntry {
    pub name: String,
    /// App identity (AUMID) in shell:AppsFolder, or the full path of a shortcut.
    pub id: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Opened {
    pub name: String,
    pub window: Option<WindowInfo>,
    /// `false` when the app was open already and only got the focus.
    pub launched: bool,
}

#[derive(Debug, Clone)]
struct Entry {
    app: AppEntry,
    /// Normalised name.
    key: String,
    /// Normalised file stem of the program behind it, when Windows knows it.
    exe: Option<String>,
}

impl Entry {
    fn new(name: String, id: String, target: Option<&str>) -> Self {
        let exe = target.and_then(exe_stem).or_else(|| exe_stem(&id));
        Self { key: text::norm(&name), exe, app: AppEntry { name, id } }
    }

    fn is_shortcut(&self) -> bool {
        let id = self.app.id.to_ascii_lowercase();
        id.ends_with(".lnk") || id.ends_with(".url")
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
static REFRESHING: AtomicBool = AtomicBool::new(false);
const FRESH: Duration = Duration::from_secs(300);

/// Reads the catalogue again on an STA thread, the apartment the shell expects.
fn scan() -> Arc<Vec<Entry>> {
    let entries = std::thread::spawn(|| {
        let _com = Com::sta();
        read_catalogue()
    })
    .join()
    .unwrap_or_default();
    Arc::new(entries)
}

fn catalogue(max_age: Duration) -> Arc<Vec<Entry>> {
    // Holding the lock while scanning lets a caller that arrives during `warm` wait for that scan.
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    match &*cache {
        Some(cached) if cached.at.elapsed() <= max_age => cached.entries.clone(),
        _ => {
            let entries = scan();
            *cache = Some(Cache { entries: entries.clone(), at: Instant::now() });
            entries
        }
    }
}

/// The catalogue without waiting when there is any. An old one is renewed in the background.
fn entries() -> Arc<Vec<Entry>> {
    let entries = catalogue(Duration::MAX);
    let stale = CACHE.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|c| c.at.elapsed() > FRESH);
    if stale && !REFRESHING.swap(true, SeqCst) {
        std::thread::spawn(|| {
            let entries = scan();
            *CACHE.lock().unwrap_or_else(|e| e.into_inner()) = Some(Cache { entries, at: Instant::now() });
            REFRESHING.store(false, SeqCst);
        });
    }
    entries
}

/// Fills the cache in the background, so the first "open" is fast.
pub fn warm() {
    std::thread::spawn(|| {
        entries();
    });
}

/// Everything that can be opened by name.
pub fn list() -> Vec<AppEntry> {
    entries().iter().map(|entry| entry.app.clone()).collect()
}

fn read_catalogue() -> Vec<Entry> {
    let mut all = apps_folder();
    let mut names: HashSet<String> = all.iter().map(|entry| entry.key.clone()).collect();
    for folder in [FOLDERID_Desktop, FOLDERID_PublicDesktop, FOLDERID_StartMenu, FOLDERID_CommonStartMenu] {
        let Some(root) = known_folder(&folder) else { continue };
        let depth = if folder == FOLDERID_Desktop || folder == FOLDERID_PublicDesktop { 0 } else { 4 };
        let mut files = Vec::new();
        shortcuts(&root, depth, &mut files);
        for file in files {
            let Some(name) = file.file_stem().map(|s| s.to_string_lossy().into_owned()) else { continue };
            // The same app is usually in AppsFolder as well, with a better identity.
            if names.insert(text::norm(&name)) {
                let id = file.to_string_lossy().into_owned();
                let target = shell_item(&id).and_then(|item| link_target(&item));
                all.push(Entry::new(name, id, target.as_deref()));
            }
        }
    }
    all.retain(|entry| !entry.key.is_empty());
    all
}

fn apps_folder() -> Vec<Entry> {
    let mut out = Vec::new();
    unsafe {
        let Ok(folder) = SHGetKnownFolderItem::<IShellItem>(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, None) else { return out };
        let Ok(items) = folder.BindToHandler::<_, IEnumShellItems>(None::<&IBindCtx>, &BHID_EnumItems) else { return out };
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
    out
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

fn best_browser(entries: &[Entry]) -> Option<&Entry> {
    let name = default_browser().map(|name| text::norm(&name));
    let process = browser_process();
    entries
        .iter()
        .find(|entry| Some(&entry.key) == name.as_ref())
        .or_else(|| entries.iter().find(|entry| entry.exe.is_some() && entry.exe == process))
        // "Navegador Opera GX" starts through launcher.exe, but its windows belong to "opera".
        .or_else(|| {
            let process = process.as_deref()?;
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
    lookup(&text::query(name), &entries()).map(|entry| entry.app)
}

/// Like `resolve`, but with the error `open` would give: it lists the closest names. Opens nothing.
pub fn find(name: &str) -> Result<AppEntry> {
    let query = text::query(name);
    if query.is_empty() {
        return Err(HandsError::NotFound("Faltou dizer o nome do aplicativo.".into()));
    }
    let known = entries();
    lookup(&query, &known).map(|entry| entry.app).ok_or_else(|| not_found(name, &query, &known))
}

fn lookup(query: &str, entries: &[Entry]) -> Option<Entry> {
    let exact = |query: &str| if text::is_browser(query) { best_browser(entries) } else { best(query, entries) };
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
        return HandsError::NotFound(format!("Não achei “{}” neste computador. Pode não estar instalado.", asked.trim()));
    }
    HandsError::NotFound(format!("Não achei “{}”. Os nomes mais parecidos: {}.", asked.trim(), names.join(", ")))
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

/// Shares a long word with the name. Good enough for a window that was not there before the launch.
fn resembles(entry: &Entry, window: &WindowInfo) -> bool {
    let text = text::norm(&format!("{} {}", window.title, window.process));
    entry.key.split(' ').filter(|word| word.len() >= 4 && !matches!(*word, "microsoft" | "windows")).any(|word| text.split(' ').any(|t| t == word))
}

// ---------------------------------------------------------------------------------------------- launching

/// Opens a file, app or link with the shell on its own STA thread. Returns the process id, 0 when unknown.
/// Dropping the receiver is fine: the launch goes on by itself.
fn shell_open(target: String) -> std::sync::mpsc::Receiver<std::result::Result<u32, String>> {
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
            ShellExecuteExW(&mut info).map_err(|e| e.message()).map(|()| {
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
    // Their main window always has the name of the app. Launching again shows it when only others are open.
    const NAMED: [&str; 2] = ["steam", "epic games launcher"];
    let mut owned: Vec<WindowInfo> = open.into_iter().filter(|window| owns(entry, window)).collect();
    let named = |w: &WindowInfo| format!(" {} ", text::norm(&w.title)).contains(&format!(" {} ", entry.key));
    if let Some(index) = owned.iter().position(named) {
        return Some(owned.swap_remove(index));
    }
    if NAMED.contains(&entry.key.as_str()) { None } else { owned.into_iter().next() }
}

fn focus_open(entry: &Entry) -> Result<Option<WindowInfo>> {
    let Some(window) = main_window(entry, desktop::list()) else { return Ok(None) };
    desktop::focus(window.hwnd)?;
    Ok(Some(refreshed(window)))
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
        return Err(HandsError::NotFound("Faltou dizer o nome do aplicativo.".into()));
    }
    let mut known = entries();
    let mut found = lookup(&query, &known);
    if found.is_none() {
        // Perhaps it was installed a moment ago.
        known = catalogue(Duration::from_secs(15));
        found = lookup(&query, &known);
    }
    let Some(entry) = found else {
        // Portable programs are in no menu, but may be open.
        let open = desktop::find(&query).into_iter().find(|w| desktop::score(&query, w, None) >= 90);
        if let Some(window) = open {
            desktop::focus(window.hwnd)?;
            let window = refreshed(window);
            return Ok(Opened { name: window.title.clone(), window: Some(window), launched: false });
        }
        return Err(not_found(name, &query, &known));
    };
    cancel.check()?;
    if let Some(window) = focus_open(&entry)? {
        return Ok(Opened { name: entry.app.name, window: Some(window), launched: false });
    }
    cancel.check()?;
    let window = launch(&entry, cancel)?;
    Ok(Opened { name: entry.app.name, window, launched: true })
}

fn launch(entry: &Entry, cancel: &Cancel) -> Result<Option<WindowInfo>> {
    let before: HashSet<isize> = desktop::list().iter().map(|w| w.hwnd).collect();
    let started = shell_open(launch_target(entry));
    let deadline = Instant::now() + Duration::from_secs(6);
    let mut pid = 0;
    while Instant::now() < deadline {
        cancel.sleep(Duration::from_millis(60))?;
        match started.try_recv() {
            Ok(Ok(id)) => pid = id,
            Ok(Err(reason)) => {
                return Err(HandsError::Os(format!("Não consegui abrir {}. Tente pelo menu Iniciar. ({reason})", entry.app.name)));
            }
            Err(_) => {}
        }
        let windows = desktop::list();
        let new = |w: &&WindowInfo| !before.contains(&w.hwnd);
        let window = windows
            .iter()
            .filter(new)
            .find(|w| (pid != 0 && w.pid == pid) || owns(entry, w))
            .or_else(|| windows.iter().filter(new).find(|w| resembles(entry, w)))
            .or_else(|| windows.iter().find(|w| w.foreground && owns(entry, w)));
        if let Some(window) = window {
            // The app is open. When it runs as administrator or refuses the focus, that is not a failed launch.
            let _ = desktop::focus(window.hwnd);
            return Ok(Some(refreshed(window.clone())));
        }
    }
    Ok(None)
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
        Ok(Err(reason)) => Err(HandsError::Os(format!("Não consegui abrir o endereço. Confira o navegador padrão. ({reason})"))),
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
        assert_eq!(message, "Não achei “o Blender” neste computador. Pode não estar instalado.");
    }

    #[test]
    fn the_main_window_wins_over_small_ones() {
        let steam = Entry::new("Steam".into(), "Valve.Steam.Client".into(), Some(r"C:\Steam\steam.exe"));
        let friends = || window("Lista de amigos", "steamwebhelper");
        let main = main_window(&steam, vec![friends(), window("Steam", "steamwebhelper")]);
        assert_eq!(main.map(|w| w.title).as_deref(), Some("Steam"));
        assert!(main_window(&steam, vec![friends()]).is_none(), "launching again shows the main window");
        let all = entries();
        let explorer = all.iter().find(|e| e.app.name == "Explorador de Arquivos").unwrap();
        assert!(main_window(explorer, vec![window("Downloads", "explorer")]).is_some());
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
