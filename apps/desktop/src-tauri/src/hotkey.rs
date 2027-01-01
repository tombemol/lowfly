//! The global shortcut that starts and stops a session, and the rule that keeps it out of games.
use std::sync::{
    Mutex, OnceLock,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::time::Duration;

use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, ShortcutState};

use crate::{Shell, config, log, win32};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Bindings {
    toggle: String,
    ptt: String,
    ptt_enabled: bool,
    dictation: String,
    palette: String,
}

/// The shortcuts the user chose, registered or not.
static WANTED: Mutex<Bindings> = Mutex::new(Bindings {
    toggle: String::new(),
    ptt: String::new(),
    ptt_enabled: false,
    dictation: String::new(),
    palette: String::new(),
});
/// A game is in front, so shortcuts with the space bar are put away.
static IN_GAME: AtomicBool = AtomicBool::new(false);
static WATCHER: OnceLock<std::thread::Thread> = OnceLock::new();

/// What is known about the window in front.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Front {
    /// Full path of the program, empty when Windows does not tell.
    pub exe: String,
    pub title: String,
    /// Windows reports an exclusive full screen app (QUNS_RUNNING_D3D_FULL_SCREEN).
    pub exclusive: bool,
}

/// Space is jump in almost every game, so only shortcuts that contain it step aside.
pub fn uses_space(hotkey: &str) -> bool {
    hotkey.split('+').any(|key| matches!(key.trim().to_ascii_lowercase().as_str(), "space" | "spacebar"))
}

/// Decides whether the window in front is a game. Launchers, browsers and video players are not.
pub fn is_game(front: &Front) -> bool {
    const NOT_GAMES: [&str; 22] = [
        "steam.exe",
        "steamwebhelper.exe",
        "epicgameslauncher.exe",
        "minecraftlauncher.exe",
        "explorer.exe",
        "lowfly-desktop.exe",
        "chrome.exe",
        "msedge.exe",
        "firefox.exe",
        "brave.exe",
        "opera.exe",
        "vivaldi.exe",
        "arc.exe",
        "vlc.exe",
        "mpv.exe",
        "mpc-hc.exe",
        "mpc-hc64.exe",
        "mpc-be64.exe",
        "wmplayer.exe",
        "microsoft.media.player.exe",
        "video.ui.exe",
        "robloxstudiobeta.exe",
    ];
    const LAUNCHER_FOLDERS: [&str; 3] =
        [r"\epic games\launcher\", r"\riot games\riot client\", r"\minecraft launcher\"];
    const GAME_FOLDERS: [&str; 5] =
        [r"\steamapps\common\", r"\epic games\", r"\xboxgames\", r"\riot games\", r"\.minecraft\"];

    let exe = front.exe.replace('/', "\\").to_lowercase();
    let name = exe.rsplit('\\').next().unwrap_or_default();
    let title = front.title.trim().to_lowercase();
    if NOT_GAMES.contains(&name) || LAUNCHER_FOLDERS.iter().any(|folder| exe.contains(folder)) {
        return false;
    }
    if GAME_FOLDERS.iter().any(|folder| exe.contains(folder)) {
        return true;
    }
    // Java edition runs inside java, Bedrock has its own program or the old app frame.
    let minecraft_host = matches!(name, "javaw.exe" | "java.exe" | "applicationframehost.exe");
    if name == "minecraft.windows.exe"
        || (minecraft_host && title.starts_with("minecraft") && !title.starts_with("minecraft launcher"))
    {
        return true;
    }
    if name.starts_with("robloxplayer") || (name == "applicationframehost.exe" && title == "roblox") {
        return true;
    }
    front.exclusive
}

fn wanted() -> Bindings {
    WANTED.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

fn any_uses_space(b: &Bindings) -> bool {
    uses_space(&b.toggle)
        || (b.ptt_enabled && uses_space(&b.ptt))
        || uses_space(&b.dictation)
        || uses_space(&b.palette)
}

#[cfg(feature = "native")]
fn sync_ignored_bindings(b: &Bindings) {
    let mut ignored: Vec<String> = Vec::new();
    for combo in [
        b.toggle.as_str(),
        if b.ptt_enabled { b.ptt.as_str() } else { "" },
        b.dictation.as_str(),
        b.palette.as_str(),
    ] {
        let trimmed = combo.trim();
        if !trimmed.is_empty() && !ignored.iter().any(|existing| existing.eq_ignore_ascii_case(trimmed)) {
            ignored.push(trimmed.to_owned());
        }
    }
    lowfly_hands::guard::set_ignored_hotkeys(ignored);
}

#[cfg(feature = "native")]
pub fn sync_ignored(config: &config::AppConfig) {
    let b = Bindings {
        toggle: config.hotkey.clone(),
        ptt: config.ptt_hotkey.clone(),
        ptt_enabled: config.capture_mode == config::CaptureMode::Ptt,
        dictation: config.dictation_hotkey.clone(),
        palette: config.palette_hotkey.clone(),
    };
    sync_ignored_bindings(&b);
}

fn game_in_front() -> bool {
    win32::front().is_some_and(|front| is_game(&front))
}

/// Runs on the main thread and waits for it, but never forever.
fn on_main(app: &AppHandle, task: fn(&AppHandle)) {
    let handle = app.clone();
    let (done, wait) = mpsc::channel();
    let sent = app.run_on_main_thread(move || {
        task(&handle);
        let _ = done.send(());
    });
    if sent.is_ok() {
        let _ = wait.recv_timeout(Duration::from_secs(5));
    }
}

fn register_binding<F>(
    shortcuts: &tauri_plugin_global_shortcut::GlobalShortcut<tauri::Wry>,
    registered: &mut Vec<String>,
    combo: &str,
    in_game: bool,
    handler: F,
) -> Option<String>
where
    F: Fn(&AppHandle, &tauri_plugin_global_shortcut::Shortcut, tauri_plugin_global_shortcut::ShortcutEvent)
        + Send
        + Sync
        + 'static,
{
    let trimmed = combo.trim();
    if trimmed.is_empty() || (uses_space(trimmed) && in_game) {
        return None;
    }
    if registered.iter().any(|existing| existing.eq_ignore_ascii_case(trimmed)) {
        log::warn(format!("hotkey {trimmed}: duplicate binding skipped"));
        return None;
    }
    match shortcuts.on_shortcut(trimmed, handler) {
        Ok(()) => {
            registered.push(trimmed.to_owned());
            None
        }
        Err(e) => {
            log::error(format!("hotkey {trimmed}: {e}"));
            Some(format!("O atalho {trimmed} não pôde ser usado: outro programa já usa ou ele é inválido. Escolha outro."))
        }
    }
}

/// Makes registered shortcuts match what is wanted now. Main thread only, so two callers never mix.
fn reconcile(app: &AppHandle) {
    let b = wanted();
    let shortcuts = app.global_shortcut();
    let _ = shortcuts.unregister_all();
    let in_game = IN_GAME.load(Ordering::SeqCst);
    let mut registered = Vec::new();
    let toggle_error = register_binding(shortcuts, &mut registered, &b.toggle, in_game, |app, _, event| {
        if event.state() != ShortcutState::Pressed {
            return;
        }
        // The watcher may be up to half a second late: look again before starting anything.
        if uses_space(&wanted().toggle) && game_in_front() {
            wake();
            return;
        }
        toggle(app);
    });
    let ptt_error = if b.ptt_enabled {
        register_binding(shortcuts, &mut registered, &b.ptt, in_game, |app, _, event| match event.state() {
            ShortcutState::Pressed => {
                if uses_space(&wanted().ptt) && game_in_front() {
                    wake();
                    return;
                }
                let _ = app.emit("ptt-down", ());
            }
            ShortcutState::Released => {
                let _ = app.emit("ptt-up", ());
            }
        })
    } else {
        None
    };
    let dictation_error = register_binding(shortcuts, &mut registered, &b.dictation, in_game, |app, _, event| {
        if event.state() != ShortcutState::Pressed {
            return;
        }
        if uses_space(&wanted().dictation) && game_in_front() {
            wake();
            return;
        }
        let _ = app.emit("dictation-toggle", ());
    });
    let palette_error = register_binding(shortcuts, &mut registered, &b.palette, in_game, |app, _, event| {
        if event.state() != ShortcutState::Pressed {
            return;
        }
        if uses_space(&wanted().palette) && game_in_front() {
            wake();
            return;
        }
        let _ = app.emit("palette-toggle", ());
    });
    let error = toggle_error.or(ptt_error).or(dictation_error).or(palette_error);
    *app.state::<Shell>().hotkey_error.lock().unwrap_or_else(|e| e.into_inner()) = error;
}

/// Replaces all configured shortcuts and updates guard ignore list.
pub fn apply_all(app: &AppHandle, config: &config::AppConfig) {
    let bindings = Bindings {
        toggle: config.hotkey.clone(),
        ptt: config.ptt_hotkey.clone(),
        ptt_enabled: config.capture_mode == config::CaptureMode::Ptt,
        dictation: config.dictation_hotkey.clone(),
        palette: config.palette_hotkey.clone(),
    };
    #[cfg(feature = "native")]
    sync_ignored_bindings(&bindings);
    *WANTED.lock().unwrap_or_else(|e| e.into_inner()) = bindings.clone();
    IN_GAME.store(any_uses_space(&bindings) && game_in_front(), Ordering::SeqCst);
    on_main(app, reconcile);
    wake();
}

fn wake() {
    if let Some(watcher) = WATCHER.get() {
        watcher.unpark();
    }
}

/// Starts the thread that puts shortcuts with the space bar away while a game is in front.
/// It sleeps for good while no shortcut has the space bar; otherwise it looks twice a second.
pub fn watch(app: &AppHandle) {
    if WATCHER.get().is_some() {
        return;
    }
    let app = app.clone();
    let spawned = std::thread::Builder::new().name("hotkey-games".into()).spawn(move || {
        loop {
            if !any_uses_space(&wanted()) {
                std::thread::park();
                continue;
            }
            let game = game_in_front();
            if IN_GAME.swap(game, Ordering::SeqCst) != game {
                log::info(if game { "game in front: shortcut put away" } else { "game left: shortcut back" });
                on_main(&app, reconcile);
            }
            std::thread::park_timeout(Duration::from_millis(500));
        }
    });
    match spawned {
        Ok(thread) => {
            let _ = WATCHER.set(thread.thread().clone());
        }
        Err(e) => log::error(format!("hotkey watcher: {e}")),
    }
}

pub fn toggle(app: &AppHandle) {
    let _ = app.emit("hotkey-toggle", ());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn front(exe: &str, title: &str, exclusive: bool) -> Front {
        Front { exe: exe.into(), title: title.into(), exclusive }
    }

    #[test]
    fn only_shortcuts_with_space_step_aside() {
        assert!(uses_space("Ctrl+Space"));
        assert!(uses_space("ctrl + space"));
        assert!(uses_space("Alt+Shift+Space"));
        assert!(!uses_space("Ctrl+Alt+L"));
        assert!(!uses_space("F8"));
        assert!(!uses_space(""));
    }

    #[test]
    fn games_are_found_by_folder() {
        for exe in [
            r"C:\Program Files (x86)\Steam\steamapps\common\Counter-Strike Global Offensive\game\bin\win64\cs2.exe",
            r"D:\SteamLibrary\steamapps\common\Hades\x64\Hades.exe",
            r"C:\Program Files\Epic Games\Fortnite\FortniteGame\Binaries\Win64\FortniteClient-Win64-Shipping.exe",
            r"C:\XboxGames\Forza Horizon 5\Content\ForzaHorizon5.exe",
            r"C:\Riot Games\VALORANT\live\ShooterGame\Binaries\Win64\VALORANT-Win64-Shipping.exe",
            r"C:\Users\Tom\AppData\Roaming\.minecraft\runtime\java-runtime-delta\bin\javaw.exe",
            "c:/program files (x86)/steam/STEAMAPPS/common/Terraria/Terraria.exe",
        ] {
            assert!(is_game(&front(exe, "", false)), "{exe}");
        }
    }

    #[test]
    fn minecraft_and_roblox_are_games() {
        assert!(is_game(&front(r"C:\Program Files\Java\jdk-21\bin\javaw.exe", "Minecraft 1.21.4", false)));
        assert!(is_game(&front(r"C:\tools\java.exe", "Minecraft* 1.20.1 - Singleplayer", false)));
        assert!(is_game(&front(r"C:\Program Files\WindowsApps\Microsoft.Minecraft\Minecraft.Windows.exe", "", false)));
        assert!(is_game(&front(r"C:\Windows\System32\ApplicationFrameHost.exe", "Minecraft", false)));
        assert!(is_game(&front(
            r"C:\Users\Tom\AppData\Local\Roblox\Versions\version-1\RobloxPlayerBeta.exe",
            "Roblox",
            false
        )));
        assert!(is_game(&front(r"C:\Windows\System32\ApplicationFrameHost.exe", "Roblox", false)));
    }

    #[test]
    fn launchers_browsers_and_videos_are_not_games() {
        for (exe, title, exclusive) in [
            (r"C:\Program Files (x86)\Steam\steam.exe", "Steam", false),
            (r"C:\Program Files (x86)\Steam\bin\cef\cef.win7x64\steamwebhelper.exe", "Steam", true),
            (r"C:\Program Files\Google\Chrome\Application\chrome.exe", "Minecraft - YouTube", true),
            (r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe", "Roblox", false),
            (r"C:\Program Files\VideoLAN\VLC\vlc.exe", "filme.mkv", true),
            (r"C:\Program Files (x86)\Epic Games\Launcher\Portal\Binaries\Win64\EpicGamesLauncher.exe", "", false),
            (r"C:\Riot Games\Riot Client\UX\RiotClientUx.exe", "Riot Client", false),
            (r"C:\XboxGames\Minecraft Launcher\Content\Minecraft.exe", "Minecraft Launcher", false),
            (r"C:\Program Files\Java\jdk-21\bin\javaw.exe", "IntelliJ IDEA", false),
            (r"C:\Program Files\Java\jdk-21\bin\javaw.exe", "Minecraft Launcher", false),
            (r"C:\Windows\System32\notepad.exe", "Minecraft.txt - Bloco de Notas", false),
            (r"C:\Windows\explorer.exe", "", true),
            ("", "", false),
        ] {
            assert!(!is_game(&front(exe, title, exclusive)), "{exe} / {title}");
        }
    }

    #[test]
    fn reading_the_window_in_front_only_reads() {
        // Whatever is in front right now, looking at it twice gives an answer and touches nothing.
        let first = game_in_front();
        let started = std::time::Instant::now();
        for _ in 0..20 {
            let _ = game_in_front();
        }
        assert!(started.elapsed() < Duration::from_secs(1), "20 looks took {:?}", started.elapsed());
        println!("game in front: {first}, 20 looks took {:?}", started.elapsed());
    }

    #[test]
    fn exclusive_full_screen_is_a_game_even_when_unknown() {
        assert!(is_game(&front(r"D:\Jogos\Algum\jogo.exe", "Jogo", true)));
        assert!(is_game(&front("", "", true)));
        assert!(!is_game(&front(r"D:\Jogos\Algum\jogo.exe", "Jogo", false)));
    }
}
