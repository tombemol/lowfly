//! What the model sees: frames, the visible elements and the state of the desktop.
use serde::{Deserialize, Serialize};
use tauri::AppHandle;

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
#[cfg_attr(not(feature = "native"), allow(dead_code))]
pub struct ObserveOptions {
    max_width: Option<f64>,
    quality: Option<f64>,
    if_changed: bool,
    #[serde(default)]
    pub grid: bool,
    #[serde(default)]
    pub som: bool,
    pub monitor: Option<u32>,
    region: Option<Region>,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[cfg_attr(not(feature = "native"), allow(dead_code))]
struct Region {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Frame {
    jpeg: Option<String>,
    width: u32,
    height: u32,
    monitor: u32,
    pub frame_id: u64,
    changed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub items: Option<Vec<ScreenItem>>,
}

#[derive(Serialize)]
pub struct ScreenItem {
    name: String,
    role: String,
    x: i32,
    y: i32,
    editable: bool,
    value: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<u32>,
}

#[derive(Serialize)]
pub struct WindowName {
    title: String,
    process: String,
}

#[derive(Serialize)]
pub struct MonitorSize {
    width: u32,
    height: u32,
    scale: f64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopContext {
    foreground: Option<WindowName>,
    windows: Vec<WindowName>,
    monitor: MonitorSize,
    monitor_count: usize,
    browser: Option<String>,
    local_time: String,
}

#[cfg(feature = "native")]
mod native {
    use super::*;
    use crate::{Shell, act::to_physical, win32};
    use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
    use lowfly_eyes as eyes;
    use lowfly_hands as hands;
    use std::sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    };
    use tauri::Manager;

    #[derive(Clone, Debug)]
    pub struct SomSnapshotItem {
        pub id: u32,
        pub rect: eyes::Rect,
        pub role: String,
        pub name: String,
        pub automation_id: String,
        pub hwnd: Option<isize>,
        pub editable: bool,
        pub enabled: bool,
        pub can_invoke: bool,
    }

    struct FrameSnapshot {
        frame_id: u64,
        generation: u64,
        monitor: eyes::Monitor,
        items: Vec<SomSnapshotItem>,
    }

    type LastFrame = Option<(eyes::Monitor, Option<eyes::FrameSig>, u64, u64)>;

    /// Monitor, signature and versioned SoM snapshot of the last full frame.
    #[derive(Default)]
    pub struct Eyes {
        last: Mutex<LastFrame>,
        last_snapshot: Mutex<Option<FrameSnapshot>>,
        generation: AtomicU64,
        frame_id: AtomicU64,
    }

    impl Eyes {
        fn last(&self) -> std::sync::MutexGuard<'_, LastFrame> {
            self.last.lock().unwrap_or_else(|e| e.into_inner())
        }

        fn last_snapshot(&self) -> std::sync::MutexGuard<'_, Option<FrameSnapshot>> {
            self.last_snapshot.lock().unwrap_or_else(|e| e.into_inner())
        }

        pub fn bump_generation(&self) {
            self.generation.fetch_add(1, Ordering::SeqCst);
            *self.last() = None;
            *self.last_snapshot() = None;
        }

        fn generation(&self) -> u64 {
            self.generation.load(Ordering::SeqCst)
        }

        fn next_frame_id(&self) -> u64 {
            self.frame_id.fetch_add(1, Ordering::SeqCst) + 1
        }

        pub fn monitor(&self) -> eyes::Monitor {
            let mut last = self.last();
            if let Some((monitor, _, _, _)) = last.as_ref() {
                if eyes::monitors().contains(monitor) {
                    return monitor.clone();
                }
                // Unplugged or changed since that frame: its coordinates mean nothing now.
                *last = None;
            }
            eyes::active_monitor()
        }

        pub fn lookup_som(&self, frame_id: u64, id: u32) -> Option<(eyes::Monitor, SomSnapshotItem)> {
            let current_gen = self.generation();
            let snap = self.last_snapshot();
            let snap = snap.as_ref()?;
            if snap.generation != current_gen || snap.frame_id != frame_id {
                return None;
            }
            if !eyes::monitors().contains(&snap.monitor) {
                return None;
            }
            let item = snap.items.iter().find(|item| item.id == id)?.clone();
            Some((snap.monitor.clone(), item))
        }
    }

    fn resolve_monitor(index: Option<u32>, fallback: impl FnOnce() -> eyes::Monitor) -> Result<eyes::Monitor, String> {
        let Some(index) = index else { return Ok(fallback()) };
        eyes::monitors()
            .into_iter()
            .find(|m| m.index == index)
            .ok_or_else(|| format!("Monitor {index} não encontrado."))
    }

    fn build_som_snapshot(items: &[eyes::ScreenItem]) -> Vec<SomSnapshotItem> {
        items
            .iter()
            .enumerate()
            .map(|(i, item)| {
                let (cx, cy) = item.rect.center();
                let hwnd = hands::windows::root_hwnd_at(cx, cy);
                SomSnapshotItem {
                    id: (i + 1) as u32,
                    rect: item.rect,
                    role: item.role.clone(),
                    name: item.name.clone(),
                    automation_id: item.automation_id.clone(),
                    hwnd,
                    editable: item.editable,
                    enabled: item.enabled,
                    can_invoke: item.can_invoke,
                }
            })
            .collect()
    }

    fn to_screen_items(items: Vec<eyes::ScreenItem>) -> Vec<ScreenItem> {
        items
            .into_iter()
            .enumerate()
            .map(|(i, item)| ScreenItem {
                name: item.name,
                role: item.role,
                x: item.x,
                y: item.y,
                editable: item.editable,
                value: item.value,
                id: Some((i + 1) as u32),
            })
            .collect()
    }

    pub fn observe(app: &AppHandle, opts: &ObserveOptions) -> Result<Frame, String> {
        let shell = app.state::<Shell>();
        let state = &shell.eyes;
        let started_gen = state.generation();
        let width = opts.max_width.unwrap_or(1280.0).clamp(320.0, 3840.0) as u32;
        let quality = opts.quality.unwrap_or(72.0).clamp(1.0, 100.0) as u8;
        if let Some(r) = opts.region {
            // A zoom does not change what full-frame coordinates refer to.
            let m = resolve_monitor(opts.monitor, || state.monitor())?;
            let at = |x, y| to_physical((m.x, m.y), (m.width, m.height), x, y);
            let ((left, top), (right, bottom)) = (at(r.x, r.y), at(r.x + r.width, r.y + r.height));
            let raw_rect = eyes::Rect::new(left, top, (right - left).max(16) as u32, (bottom - top).max(16) as u32);
            let rect = raw_rect
                .intersect(&m.rect())
                .ok_or_else(|| "Área fora do monitor ativo.".to_owned())?;
            let items = if opts.som {
                Some(
                    eyes::read_screen_on(&m, 50, std::time::Duration::from_millis(1200))
                        .into_iter()
                        .filter(|item| item.rect.intersect(&rect).is_some())
                        .collect::<Vec<_>>(),
                )
            } else {
                None
            };
            let frame = match items.as_ref() {
                Some(items) => eyes::capture_rect_som_on(&m, rect, width, quality, opts.grid, items),
                None => eyes::capture_rect_som_on(&m, rect, width, quality, opts.grid, &[]),
            }
            .map_err(|e| e.to_string())?;
            let frame_id = state.next_frame_id();
            if let Some(raw) = items.as_ref()
                && state.generation() == started_gen
            {
                *state.last_snapshot() = Some(FrameSnapshot {
                    frame_id,
                    generation: started_gen,
                    monitor: frame.monitor.clone(),
                    items: build_som_snapshot(raw),
                });
            }
            return Ok(Frame {
                jpeg: Some(BASE64.encode(&frame.jpeg)),
                width: frame.width,
                height: frame.height,
                monitor: frame.monitor.index,
                frame_id,
                changed: true,
                items: items.map(to_screen_items),
            });
        }
        let monitor = resolve_monitor(opts.monitor, eyes::active_monitor)?;
        let (prev_monitor, prev_sig, prev_hash, prev_frame_id) = match state.last().as_ref() {
            Some((m, sig, hash, fid)) => (Some(m.clone()), sig.clone(), *hash, *fid),
            None => (None, None, 0, 0),
        };
        let same_monitor = prev_monitor.as_ref().is_some_and(|m| *m == monitor);
        if opts.som {
            let raw_items = eyes::read_screen_on(&monitor, 50, std::time::Duration::from_millis(1200));
            let frame = eyes::capture_som(&monitor, width, quality, opts.grid, &raw_items)
                .map_err(|e| e.to_string())?;
            let sig = frame.sig.clone();
            let changed = match (same_monitor, prev_sig.as_ref(), sig.as_ref()) {
                (false, _, _) => true,
                (true, Some(previous), Some(current)) => eyes::sig_changed(previous, current),
                (true, _, _) => prev_hash != frame.hash,
            };
            let frame_id = state.next_frame_id();
            let snapshot_items = build_som_snapshot(&raw_items);
            if state.generation() == started_gen {
                *state.last() = Some((frame.monitor.clone(), sig, frame.hash, frame_id));
                *state.last_snapshot() = Some(FrameSnapshot {
                    frame_id,
                    generation: started_gen,
                    monitor: frame.monitor.clone(),
                    items: snapshot_items,
                });
            }
            return Ok(Frame {
                jpeg: Some(BASE64.encode(&frame.jpeg)),
                width: frame.width,
                height: frame.height,
                monitor: frame.monitor.index,
                frame_id,
                changed,
                items: Some(to_screen_items(raw_items)),
            });
        }

        let sig_for_check = if opts.if_changed && same_monitor { prev_sig.as_ref() } else { None };
        let (frame, maybe_sig) = eyes::capture_monitor_if_changed(
            &monitor,
            sig_for_check,
            width,
            quality,
            opts.grid,
            opts.if_changed,
        )
        .map_err(|e| e.to_string())?;

        let (changed, send, sig) = if opts.if_changed && sig_for_check.is_some() {
            if frame.jpeg.is_empty() {
                (false, false, prev_sig)
            } else {
                (true, true, maybe_sig.or(frame.sig.clone()))
            }
        } else {
            let sig = maybe_sig.or(frame.sig.clone());
            let changed = match (same_monitor, prev_sig.as_ref(), sig.as_ref()) {
                (false, _, _) => true,
                (true, Some(previous), Some(current)) => eyes::sig_changed(previous, current),
                (true, _, _) => prev_hash != frame.hash,
            };
            (changed, true, sig)
        };

        let frame_id = if send { state.next_frame_id() } else { prev_frame_id };
        if send && state.generation() == started_gen {
            *state.last() = Some((frame.monitor.clone(), sig, frame.hash, frame_id));
            if !same_monitor {
                *state.last_snapshot() = None;
            }
        }
        Ok(Frame {
            jpeg: send.then(|| BASE64.encode(&frame.jpeg)),
            width: frame.width,
            height: frame.height,
            monitor: frame.monitor.index,
            frame_id,
            changed,
            items: None,
        })
    }

    pub fn read_screen(app: &AppHandle, max_items: usize) -> Vec<ScreenItem> {
        let shell = app.state::<Shell>();
        let started_gen = shell.eyes.generation();
        let active = eyes::active_monitor();
        let items = eyes::read_screen(max_items.clamp(1, 400), std::time::Duration::from_millis(1500));
        // These coordinates are about the active monitor, so the next action must use it too.
        let mut last = shell.eyes.last();
        if shell.eyes.generation() == started_gen && last.as_ref().is_none_or(|(m, _, _, _)| *m != active) {
            *last = Some((active, None, 0, 0));
        }
        items
            .into_iter()
            .map(|i| ScreenItem { name: i.name, role: i.role, x: i.x, y: i.y, editable: i.editable, value: i.value, id: None })
            .collect()
    }

    pub fn context() -> DesktopContext {
        let name = |w: hands::WindowInfo| WindowName { title: w.title, process: w.process };
        let monitor = eyes::active_monitor();
        DesktopContext {
            foreground: hands::windows::foreground().map(name),
            windows: hands::windows::list().into_iter().take(30).map(name).collect(),
            monitor: MonitorSize { width: monitor.width, height: monitor.height, scale: monitor.scale },
            monitor_count: eyes::monitors().len(),
            browser: hands::apps::default_browser(),
            local_time: win32::local_time_for_model(),
        }
    }
}

#[cfg(feature = "native")]
pub use native::Eyes;

#[cfg(not(feature = "native"))]
#[derive(Default)]
pub struct Eyes;

#[cfg(not(feature = "native"))]
impl Eyes {
    pub fn bump_generation(&self) {}
}

#[cfg(not(feature = "native"))]
mod native {
    use super::*;

    pub fn observe(_: &AppHandle, _: &ObserveOptions) -> Result<Frame, String> {
        Err(crate::UNAVAILABLE.into())
    }
}

#[cfg(feature = "native")]
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(work)
        .await
        .map_err(|_| "Não consegui ler a tela. Tente de novo.".to_owned())
}

#[tauri::command]
pub async fn observe(app: AppHandle, opts: Option<ObserveOptions>) -> Result<Frame, String> {
    let opts = opts.unwrap_or_default();
    tauri::async_runtime::spawn_blocking(move || native::observe(&app, &opts))
        .await
        .map_err(|_| "Não consegui ver a tela. Tente de novo.".to_owned())?
}

#[tauri::command]
pub async fn read_screen(app: AppHandle, max_items: Option<usize>) -> Result<Vec<ScreenItem>, String> {
    #[cfg(feature = "native")]
    return blocking(move || native::read_screen(&app, max_items.unwrap_or(80))).await;
    #[cfg(not(feature = "native"))]
    {
        let _ = (app, max_items);
        Err(crate::UNAVAILABLE.into())
    }
}

#[tauri::command]
pub async fn desktop_context() -> Result<DesktopContext, String> {
    #[cfg(feature = "native")]
    return blocking(native::context).await;
    #[cfg(not(feature = "native"))]
    Err(crate::UNAVAILABLE.into())
}
