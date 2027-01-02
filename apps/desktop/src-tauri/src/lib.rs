//! LowFly shell: windows, tray, hotkey, configuration, secrets, network bridge, and the way to the hands and
//! the eyes. Contracts are in ../ARCHITECTURE.md and ../src/shared/types.ts.
mod act;
mod clipboard;
mod config;
mod decide;
mod hotkey;
mod log;
mod net;
mod oauth;
mod observe;
mod paths;
mod reports;
#[cfg(feature = "native")]
mod run;
mod secrets;
mod tray;
mod tts;
mod updates;
mod vault;
mod win32;
mod windows;

use serde::Serialize;
use std::sync::{Mutex, atomic::{AtomicBool, Ordering}};
use tauri::{AppHandle, Emitter, Manager, RunEvent, WindowEvent};

#[cfg(not(feature = "native"))]
pub(crate) const UNAVAILABLE: &str = "As mãos e os olhos do LowFly estão indisponíveis nesta versão.";

/// Everything the commands share.
pub(crate) struct Shell {
    config: Mutex<config::AppConfig>,
    secrets: secrets::Secrets,
    oauth: oauth::ChatGptOAuth,
    net: net::Net,
    acts: act::Acts,
    #[cfg_attr(not(feature = "native"), allow(dead_code))]
    eyes: observe::Eyes,
    layout: windows::Layout,
    /// A session is running.
    active: AtomicBool,
    hotkey_error: Mutex<Option<String>>,
}

impl Shell {
    fn config(&self) -> config::AppConfig {
        self.config.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GuardStatus {
    pub hooked: bool,
    pub last_error: Option<String>,
}

#[tauri::command]
fn guard_status() -> GuardStatus {
    #[cfg(feature = "native")]
    {
        let health = lowfly_hands::guard::health();
        GuardStatus { hooked: health.hooked, last_error: health.last_error }
    }
    #[cfg(not(feature = "native"))]
    {
        GuardStatus { hooked: false, last_error: Some(UNAVAILABLE.into()) }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AppInfo {
    version: String,
    os: String,
    elevated: bool,
    config_path: String,
    log_path: String,
    hotkey_error: Option<String>,
}

#[tauri::command]
fn app_info(app: AppHandle, shell: tauri::State<'_, Shell>) -> AppInfo {
    AppInfo {
        version: app.package_info().version.to_string(),
        os: win32::os_name(),
        elevated: win32::is_elevated(),
        config_path: config::path().display().to_string(),
        log_path: log::path().display().to_string(),
        hotkey_error: shell.hotkey_error.lock().unwrap_or_else(|e| e.into_inner()).clone(),
    }
}

#[tauri::command]
fn quit_app(app: AppHandle) {
    quit(&app);
}

pub(crate) fn quit(app: &AppHandle) {
    app.state::<Shell>().acts.cancel_all();
    app.exit(0);
}

/// Opens a web page in the default browser (links in the settings).
#[tauri::command]
async fn open_external(url: String) -> Result<(), String> {
    let parsed = url::Url::parse(&url).map_err(|_| "Endereço inválido.".to_owned())?;
    if !matches!(parsed.scheme(), "https" | "http" | "mailto" | "ms-settings") {
        return Err("Esse tipo de endereço não pode ser aberto.".into());
    }
    win32::shell_open(parsed.as_str())
}

#[tauri::command]
fn engine_state(app: AppHandle, phase: String, label: String) {
    let active = !matches!(phase.as_str(), "off" | "error");
    let was = app.state::<Shell>().active.swap(active, Ordering::SeqCst);
    if was != active {
        app.state::<Shell>().eyes.bump_generation();
        arm(&app, active);
        windows::sync_overlay(&app);
        log::info(if active { "session started" } else { "session ended" });
    }
    tray::update(&app, &phase, &label, active);
    let _ = app.emit("overlay", serde_json::json!({ "kind": "phase", "phase": phase }));
}

#[cfg(feature = "native")]
fn arm(app: &AppHandle, on: bool) {
    use lowfly_hands::guard;
    static STARTED: std::sync::Once = std::sync::Once::new();
    if on {
        let handle = app.clone();
        STARTED.call_once(|| {
            let started = guard::start(move |event| {
                let _ = match event {
                    guard::GuardEvent::UserActive => handle.emit("takeover", serde_json::json!({ "active": true })),
                    guard::GuardEvent::UserIdle => handle.emit("takeover", serde_json::json!({ "active": false })),
                    guard::GuardEvent::Escape => handle.emit("escape", ()),
                    guard::GuardEvent::Panic => {
                        handle.state::<Shell>().acts.cancel_all();
                        handle.emit("panic-stop", ())
                    }
                };
            });
            if let Err(e) = started {
                log::error(format!("guard: {e}"));
            }
        });
        let cfg = app.state::<Shell>().config();
        let _ = guard::set_hotkey(&cfg.hotkey);
        hotkey::sync_ignored(&cfg);
    } else {
        app.state::<Shell>().acts.cancel_all();
    }
    guard::set_armed(on);
}

#[cfg(not(feature = "native"))]
fn arm(_: &AppHandle, _: bool) {}

fn setup(app: &AppHandle, toggle: bool) -> tauri::Result<()> {
    let shell = app.state::<Shell>();
    if let Some(provider) = shell.secrets.import_env_file() {
        let patch = serde_json::Map::from_iter([("provider".to_owned(), provider.into())]);
        if let Err(e) = config::update(app, &patch) {
            log::error(format!("first run: {e}"));
        }
    }
    let config = shell.config();
    if let Err(e) = vault::vault_init(app.clone()) {
        log::warn(format!("vault init: {e}"));
    }
    tray::create(app)?;
    windows::create(app)?;
    updates::start_monitor(app.clone());
    hotkey::apply_all(app, &config);
    hotkey::watch(app);
    if config.autostart
        && !cfg!(debug_assertions)
        && let Err(e) = win32::set_autostart(true)
    {
        log::warn(format!("autostart: {e}"));
    }
    let hotkey_taken = shell.hotkey_error.lock().unwrap_or_else(|e| e.into_inner()).is_some();
    if !config.onboarded || hotkey_taken {
        windows::open_settings_soon(app, (config.onboarded && hotkey_taken).then(|| "controle".to_owned()));
    }
    #[cfg(feature = "native")]
    lowfly_hands::apps::warm();
    if toggle {
        let handle = app.clone();
        std::thread::spawn(move || {
            // The HUD needs a moment to load and subscribe.
            std::thread::sleep(std::time::Duration::from_millis(1500));
            hotkey::toggle(&handle);
        });
    }
    Ok(())
}

/// ring builds without a C toolchain; the providers used here all accept its classic key exchange.
#[allow(deprecated)]
fn install_crypto() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}

pub fn run() {
    use ::windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    install_crypto();
    std::panic::set_hook(Box::new(|info| log::error(format!("panic: {info}"))));
    let wants_toggle = |args: &[String]| args.iter().any(|a| a == "--toggle");
    let toggle = wants_toggle(&std::env::args().collect::<Vec<_>>());

    let app = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(move |app, args, _| {
            if wants_toggle(&args) {
                hotkey::toggle(app);
            } else {
                windows::open_settings_soon(app, None);
            }
        }))
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .manage(Shell {
            config: Mutex::new(config::load(&config::path())),
            secrets: secrets::Secrets::load(),
            oauth: oauth::ChatGptOAuth::load(),
            net: net::Net::default(),
            acts: act::Acts::default(),
            eyes: observe::Eyes::default(),
            layout: windows::Layout::default(),
            active: AtomicBool::new(false),
            hotkey_error: Mutex::new(None),
        })
        .invoke_handler(tauri::generate_handler![
            config::config_get,
            config::config_set,
            secrets::secret_set,
            secrets::secret_delete,
            secrets::secret_status,
            oauth::chatgpt_auth_status,
            oauth::chatgpt_sign_in,
            oauth::chatgpt_sign_out,
            tts::tts_edge_speak,
            tts::tts_edge_stream,
            tts::tts_edge_cancel,
            vault::vault_init,
            vault::vault_status,
            vault::vault_pick_folder,
            vault::vault_open,
            vault::vault_recall,
            vault::vault_remember,
            vault::vault_summary,
            vault::vault_read,
            vault::vault_update,
            vault::vault_delete,
            vault::vault_pin,
            vault::vault_use_default,
            reports::report_save,
            reports::report_list,
            reports::report_read,
            reports::open_reports_dir,
            net::ws_open,
            net::ws_send,
            net::ws_close,
            net::http_request,
            net::http_stream,
            net::http_cancel,
            observe::observe,
            observe::snapshot_uia,
            decide::prepare_eou,
            decide::classify_eou,
            observe::read_screen,
            observe::desktop_context,
            act::act,
            act::act_and_observe,
            act::act_cancel,
            clipboard::clipboard_read,
            clipboard::clipboard_write,
            clipboard::dictate_insert,
            clipboard::foreground_hwnd,
            windows::hud_resize,
            windows::hud_typing,
            windows::open_settings,
            windows::window_set_theme,
            guard_status,
            log::log_line,
            engine_state,
            open_external,
            app_info,
            updates::check_for_update,
            updates::dismiss_update,
            updates::install_update,
            quit_app,
        ])
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                if window.label() == "settings" {
                    let _ = window.hide();
                }
            }
        })
        .setup(move |app| {
            log::info(format!("LowFly {} on {}", app.package_info().version, win32::os_name()));
            setup(app.handle(), toggle)?;
            Ok(())
        })
        .build(tauri::generate_context!());
    match app {
        Ok(app) => app.run(|app, event| {
            if let RunEvent::Exit = event {
                let _ = app.emit("app-exit", ());
                // Let a running action stop and let go of its keys, so none stays down after we are gone.
                let acts = &app.state::<Shell>().acts;
                acts.cancel_all();
                for _ in 0..30 {
                    if !acts.busy() {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                acts.cancel_all();
                log::info("LowFly closed");
            }
        }),
        Err(e) => {
            log::error(format!("could not start: {e}"));
            std::process::exit(1);
        }
    }
}
