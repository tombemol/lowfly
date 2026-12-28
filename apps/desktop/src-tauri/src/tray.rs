//! Tray icon: state at a glance, left click toggles the session.
use tauri::{
    AppHandle, Manager,
    image::Image,
    menu::{Menu, MenuItem, PredefinedMenuItem},
    tray::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent},
};

use crate::{Shell, hotkey, log, reports, vault, win32, windows};

pub struct Tray {
    icon: TrayIcon,
    toggle: MenuItem<tauri::Wry>,
}

pub fn create(app: &AppHandle) -> tauri::Result<()> {
    let toggle = MenuItem::with_id(app, "toggle", "Começar", true, None::<&str>)?;
    let settings = MenuItem::with_id(app, "settings", "Configurações", true, None::<&str>)?;
    let vault_item = MenuItem::with_id(app, "vault", "Abrir Vault (Obsidian)", true, None::<&str>)?;
    let reports_item = MenuItem::with_id(app, "reports", "Abrir relatórios", true, None::<&str>)?;
    let logs = MenuItem::with_id(app, "logs", "Abrir pasta de logs", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Sair", true, None::<&str>)?;
    let line = PredefinedMenuItem::separator(app)?;
    let menu = Menu::with_items(app, &[&toggle, &settings, &vault_item, &reports_item, &logs, &line, &quit])?;
    let mut builder = TrayIconBuilder::with_id("main")
        .tooltip("LowFly: desligado")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "toggle" => hotkey::toggle(app),
            "settings" => windows::open_settings_soon(app, None),
            "vault" => {
                let (dir, _) = vault::active_vault_dir(&app.state::<Shell>().config());
                let _ = vault::ensure_vault(&dir);
                if let Err(e) = win32::shell_open(&dir.to_string_lossy()) {
                    log::warn(format!("vault folder: {e}"));
                }
            }
            "reports" => {
                if let Err(e) = reports::open_reports_dir() {
                    log::warn(format!("reports folder: {e}"));
                }
            }
            "logs" => {
                let _ = std::fs::create_dir_all(log::dir());
                if let Err(e) = win32::shell_open(&log::dir().to_string_lossy()) {
                    log::warn(format!("log folder: {e}"));
                }
            }
            "quit" => crate::quit(app),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = event {
                hotkey::toggle(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }
    let icon = builder.build(app)?;
    app.manage(Tray { icon, toggle });
    Ok(())
}

pub fn phase_name(phase: &str) -> &'static str {
    match phase {
        "connecting" => "conectando",
        "listening" => "ouvindo",
        "thinking" => "pensando",
        "speaking" => "falando",
        "acting" => "agindo",
        "yielding" => "esperando você soltar o mouse",
        "confirming" => "esperando confirmação",
        "error" => "erro",
        _ => "desligado",
    }
}

pub fn update(app: &AppHandle, phase: &str, label: &str, active: bool) {
    let Some(tray) = app.try_state::<Tray>() else { return };
    let _ = tray.toggle.set_text(if active { "Parar" } else { "Começar" });
    let state = phase_name(phase);
    let text = if label.is_empty() { format!("LowFly: {state}") } else { format!("LowFly: {state}. {label}") };
    // The shell cuts tooltips at 127 UTF-16 units.
    let _ = tray.icon.set_tooltip(Some(text.chars().take(100).collect::<String>()));
    let color = match phase {
        "error" => Some([239, 68, 68]),
        "yielding" | "confirming" | "connecting" => Some([245, 158, 11]),
        _ if active => Some([34, 197, 94]),
        _ => None,
    };
    if let Some(icon) = app.default_window_icon() {
        let _ = tray.icon.set_icon(Some(match color {
            Some(color) => with_dot(icon, color),
            None => icon.clone(),
        }));
    }
}

/// The app icon with a status dot in the lower right corner.
fn with_dot(icon: &Image<'_>, color: [u8; 3]) -> Image<'static> {
    let (width, height) = (icon.width(), icon.height());
    let mut rgba = icon.rgba().to_vec();
    let radius = f64::from(width.min(height)) * 0.24;
    let (cx, cy) = (f64::from(width) - radius - 0.5, f64::from(height) - radius - 0.5);
    for (i, pixel) in rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let (x, y) = (i as u32 % width, i as u32 / width);
        if (f64::from(x) - cx).hypot(f64::from(y) - cy) <= radius {
            *pixel = [color[0], color[1], color[2], 255];
        }
    }
    Image::new_owned(rgba, width, height)
}
