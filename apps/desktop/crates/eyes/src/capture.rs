//! Monitor capture (GDI BitBlt of the composed desktop), downscale, JPEG, hash, settle detection.

use std::cell::RefCell;
use std::time::{Duration, Instant};

use fast_image_resize as fir;
use windows::Win32::Foundation::{LPARAM, POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC,
    DeleteObject, EnumDisplayMonitors, GetDC, GetMonitorInfoW, HBITMAP, HDC, HGDIOBJ, HMONITOR, MONITOR_DEFAULTTONEAREST,
    MONITOR_DEFAULTTONULL, MONITORINFO, MonitorFromPoint, MonitorFromWindow, ReleaseDC, SRCCOPY, SelectObject,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{CURSOR_SHOWING, CURSORINFO, GetCursorInfo};
use windows::core::BOOL;

use crate::{EyesError, Frame, Monitor, Rect, Result, win};

const MONITORINFOF_PRIMARY: u32 = 1;

fn monitor_handles() -> Vec<(HMONITOR, Monitor)> {
    unsafe extern "system" fn each(h: HMONITOR, _dc: HDC, _r: *mut RECT, lparam: LPARAM) -> BOOL {
        let list = unsafe { &mut *(lparam.0 as *mut Vec<(HMONITOR, Monitor)>) };
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        if unsafe { GetMonitorInfoW(h, &mut info) }.as_bool() {
            let r = info.rcMonitor;
            let (mut dx, mut dy) = (96u32, 96u32);
            let _ = unsafe { GetDpiForMonitor(h, MDT_EFFECTIVE_DPI, &mut dx, &mut dy) };
            list.push((
                h,
                Monitor {
                    index: list.len() as u32,
                    x: r.left,
                    y: r.top,
                    width: (r.right - r.left).max(1) as u32,
                    height: (r.bottom - r.top).max(1) as u32,
                    scale: dx as f64 / 96.0,
                    primary: info.dwFlags & MONITORINFOF_PRIMARY != 0,
                },
            ));
        }
        BOOL(1)
    }
    win::dpi_aware();
    let mut list: Vec<(HMONITOR, Monitor)> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(each), LPARAM(&mut list as *mut _ as isize));
    }
    list
}

pub fn monitors() -> Vec<Monitor> {
    monitor_handles().into_iter().map(|(_, m)| m).collect()
}

fn fallback_monitor() -> Monitor {
    Monitor { index: 0, x: 0, y: 0, width: 1920, height: 1080, scale: 1.0, primary: true }
}

/// Monitor of the foreground window, else of the cursor, else the primary one.
pub fn active_monitor() -> Monitor {
    let all = monitor_handles();
    let pick = |h: HMONITOR| all.iter().find(|(m, _)| *m == h).map(|(_, m)| m.clone());
    let fg = win::foreground_hwnd();
    if fg != 0 {
        let h = unsafe { MonitorFromWindow(win::hwnd(fg), MONITOR_DEFAULTTONULL) };
        if !h.is_invalid()
            && let Some(m) = pick(h)
        {
            return m;
        }
    }
    if let Some((x, y)) = win::cursor_pos() {
        let h = unsafe { MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST) };
        if let Some(m) = pick(h) {
            return m;
        }
    }
    all.iter()
        .find(|(_, m)| m.primary)
        .or(all.first())
        .map(|(_, m)| m.clone())
        .unwrap_or_else(fallback_monitor)
}

pub(crate) fn monitor_for(rect: &Rect) -> Monitor {
    let (cx, cy) = rect.center();
    let all = monitors();
    all.iter()
        .find(|m| m.rect().contains(cx, cy))
        .or(all.iter().find(|m| m.primary))
        .or(all.first())
        .cloned()
        .unwrap_or_else(fallback_monitor)
}

/// A reusable top-down 32-bit DIB section selected into a memory DC.
struct Surface {
    mem: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u8,
    width: u32,
    height: u32,
}

impl Surface {
    fn new(width: u32, height: u32) -> Result<Self> {
        unsafe {
            let screen = GetDC(None);
            let mem = CreateCompatibleDC(Some(screen));
            ReleaseDC(None, screen);
            if mem.is_invalid() {
                return Err(EyesError::Capture("sem contexto gráfico".into()));
            }
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width as i32,
                    biHeight: -(height as i32),
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
            let bitmap = match CreateDIBSection(Some(mem), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
                Ok(b) if !bits.is_null() => b,
                _ => {
                    let _ = DeleteDC(mem);
                    return Err(EyesError::Capture("sem memória para a imagem".into()));
                }
            };
            let old = SelectObject(mem, bitmap.into());
            Ok(Self { mem, bitmap, old, bits: bits as *mut u8, width, height })
        }
    }

    fn pixels(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.bits, self.width as usize * self.height as usize * 4) }
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.mem, self.old);
            let _ = DeleteObject(self.bitmap.into());
            let _ = DeleteDC(self.mem);
        }
    }
}

thread_local! {
    static SURFACE: RefCell<Option<Surface>> = const { RefCell::new(None) };
}

/// Copies a desktop rectangle and hands the BGRA pixels (top-down, alpha undefined) to `f`.
pub(crate) fn with_grab<T>(rect: Rect, f: impl FnOnce(&[u8], u32, u32) -> T) -> Result<T> {
    if rect.width == 0 || rect.height == 0 || rect.width > 16384 || rect.height > 16384 {
        return Err(EyesError::InvalidRect);
    }
    win::dpi_aware();
    SURFACE.with(|cell| {
        let mut slot = cell.borrow_mut();
        if !matches!(slot.as_ref(), Some(s) if s.width == rect.width && s.height == rect.height) {
            *slot = None;
            *slot = Some(Surface::new(rect.width, rect.height)?);
        }
        let surface = slot.as_ref().ok_or(EyesError::InvalidRect)?;
        unsafe {
            let screen = GetDC(None);
            let done = BitBlt(
                surface.mem,
                0,
                0,
                rect.width as i32,
                rect.height as i32,
                Some(screen),
                rect.x,
                rect.y,
                SRCCOPY,
            );
            ReleaseDC(None, screen);
            if done.is_err() {
                *slot = None;
                return Err(EyesError::Capture("a tela está bloqueada ou protegida".into()));
            }
        }
        Ok(f(surface.pixels(), rect.width, rect.height))
    })
}

fn luma(px: &[u8]) -> u32 {
    (px[2] as u32 * 77 + px[1] as u32 * 150 + px[0] as u32 * 29) >> 8
}

/// Mean luma (x16, fixed point) of each cell of a `cols` x `rows` grid, sampling every `step` pixels.
pub(crate) fn luma_grid(bgra: &[u8], width: u32, height: u32, cols: usize, rows: usize, step: usize) -> Vec<u16> {
    let (w, h) = (width as usize, height as usize);
    let mut sum = vec![0u64; cols * rows];
    let mut count = vec![0u32; cols * rows];
    if w == 0 || h == 0 {
        return vec![0; cols * rows];
    }
    let step = step.max(1);
    for y in (0..h).step_by(step) {
        let row = (y * rows / h) * cols;
        let line = &bgra[y * w * 4..(y + 1) * w * 4];
        for x in (0..w).step_by(step) {
            let cell = row + x * cols / w;
            sum[cell] += luma(&line[x * 4..x * 4 + 4]) as u64;
            count[cell] += 1;
        }
    }
    sum.iter().zip(&count).map(|(s, c)| if *c == 0 { 0 } else { (s * 16 / *c as u64) as u16 }).collect()
}

/// 8x8 luma-grid hash: one bit per cell, the bit parity of its mean luma quantised to two levels.
/// Any real change flips several bits; a blinking caret moves one cell by a fraction of a level.
pub(crate) fn luma_hash(bgra: &[u8], width: u32, height: u32) -> u64 {
    let step = (width as usize / 640).max(1);
    let grid = luma_grid(bgra, width, height, 8, 8, step);
    grid.iter().enumerate().fold(0u64, |acc, (i, v)| acc | ((((*v >> 5).count_ones() as u64) & 1) << i))
}

/// True when two frame hashes differ by more than a blinking caret could explain.
pub fn changed(a: u64, b: u64) -> bool {
    (a ^ b).count_ones() >= 2
}

fn cursor_position() -> Option<(i32, i32)> {
    let mut info = CURSORINFO { cbSize: size_of::<CURSORINFO>() as u32, ..Default::default() };
    unsafe { GetCursorInfo(&mut info) }.ok()?;
    (info.flags.0 & CURSOR_SHOWING.0 != 0).then_some((info.ptScreenPos.x, info.ptScreenPos.y))
}

/// Ring with a white halo and a centre dot at the pointer hotspot.
pub(crate) fn draw_pointer(bgra: &mut [u8], width: u32, height: u32, cx: i32, cy: i32) {
    let mut put = |x: i32, y: i32, color: [u8; 3]| {
        if x >= 0 && y >= 0 && (x as u32) < width && (y as u32) < height {
            let i = (y as usize * width as usize + x as usize) * 4;
            bgra[i..i + 3].copy_from_slice(&color);
        }
    };
    for dy in -9i32..=9 {
        for dx in -9i32..=9 {
            let d = ((dx * dx + dy * dy) as f32).sqrt();
            if (5.0..=7.2).contains(&d) || d <= 1.2 {
                put(cx + dx, cy + dy, [90, 40, 255]);
            } else if (3.8..5.0).contains(&d) || (7.2..=8.6).contains(&d) || d <= 2.4 {
                put(cx + dx, cy + dy, [255, 255, 255]);
            }
        }
    }
}

thread_local! {
    static RESIZER: RefCell<fir::Resizer> = RefCell::new(fir::Resizer::new());
}

pub(crate) fn resize_bgra(bgra: &[u8], width: u32, height: u32, out_w: u32, out_h: u32, sharp: bool) -> Result<Vec<u8>> {
    use fir::{images::{TypedImage, TypedImageRef}, pixels::U8x4};
    let failed = |e: &dyn std::fmt::Display| EyesError::Encode(e.to_string());
    let mut out = vec![0u8; out_w as usize * out_h as usize * 4];
    // Typed images: the untyped call compiles the resizer for every pixel format, which takes minutes.
    let src = TypedImageRef::<U8x4>::from_buffer(width, height, bgra).map_err(|e| failed(&e))?;
    let mut dst = TypedImage::<U8x4>::from_buffer(out_w, out_h, &mut out).map_err(|e| failed(&e))?;
    let filter = if sharp { fir::FilterType::CatmullRom } else { fir::FilterType::Bilinear };
    let options = fir::ResizeOptions::new().resize_alg(fir::ResizeAlg::Convolution(filter)).use_alpha(false);
    RESIZER.with(|r| r.borrow_mut().resize_typed(&src, &mut dst, &options)).map_err(|e| failed(&e))?;
    Ok(out)
}

/// Subtle translucent 0..1000 coordinate grid (every 100 units) mapped from full-monitor space.
fn draw_grid(bgra: &mut [u8], out_w: u32, out_h: u32, rect: Rect, monitor: Rect) {
    let blend = |bgra: &mut [u8], x: u32, y: u32, color: [u8; 3], alpha: u32| {
        if x < out_w && y < out_h {
            let i = (y as usize * out_w as usize + x as usize) * 4;
            for c in 0..3 {
                bgra[i + c] = ((bgra[i + c] as u32 * (255 - alpha) + color[c] as u32 * alpha) / 255) as u8;
            }
        }
    };
    let step = if rect.width * 2 < monitor.width || rect.height * 2 < monitor.height { 50 } else { 100 };
    let mut g = step;
    while g < 1000 {
        let major = g % 100 == 0;
        let color = if major { [255, 210, 60] } else { [200, 200, 200] }; // BGR: cyan-gold for major lines
        let alpha = if major { 115 } else { 65 };
        let px = monitor.x + (g as f64 * monitor.width as f64 / 1000.0).round() as i32;
        if px >= rect.x && px < rect.right() {
            let sx = ((px - rect.x) as f64 * out_w as f64 / rect.width as f64).round() as u32;
            for sy in 0..out_h {
                blend(bgra, sx, sy, color, alpha);
            }
        }
        let py = monitor.y + (g as f64 * monitor.height as f64 / 1000.0).round() as i32;
        if py >= rect.y && py < rect.bottom() {
            let sy = ((py - rect.y) as f64 * out_h as f64 / rect.height as f64).round() as u32;
            for sx in 0..out_w {
                blend(bgra, sx, sy, color, alpha);
            }
        }
        g += step;
    }
}

fn encode(bgra: &[u8], rect: Rect, monitor: Rect, max_width: u32, quality: u8, grid: bool) -> Result<(Vec<u8>, u32, u32, u64)> {
    let hash = luma_hash(bgra, rect.width, rect.height);
    let max_width = max_width.clamp(64, 16384);
    let (out_w, out_h) = if rect.width > max_width {
        let h = (rect.height as f64 * max_width as f64 / rect.width as f64).round().max(1.0) as u32;
        (max_width, h)
    } else {
        (rect.width, rect.height)
    };
    let mut small = if (out_w, out_h) == (rect.width, rect.height) {
        bgra.to_vec()
    } else {
        resize_bgra(bgra, rect.width, rect.height, out_w, out_h, true)?
    };
    if grid {
        draw_grid(&mut small, out_w, out_h, rect, monitor);
    }
    if let Some((px, py)) = cursor_position()
        && rect.contains(px, py)
    {
        let sx = ((px - rect.x) as f64 * out_w as f64 / rect.width as f64) as i32;
        let sy = ((py - rect.y) as f64 * out_h as f64 / rect.height as f64) as i32;
        draw_pointer(&mut small, out_w, out_h, sx, sy);
    }
    let mut jpeg = Vec::with_capacity((out_w * out_h / 6) as usize);
    let encoder = jpeg_encoder::Encoder::new(&mut jpeg, quality.clamp(20, 100));
    encoder
        .encode(&small, out_w as u16, out_h as u16, jpeg_encoder::ColorType::Bgra)
        .map_err(|e| EyesError::Encode(e.to_string()))?;
    Ok((jpeg, out_w, out_h, hash))
}

/// Captures a whole monitor, downscales it to at most `max_width` and draws the pointer.
pub fn capture(monitor: &Monitor, max_width: u32, quality: u8) -> Result<Frame> {
    capture_opts(monitor, max_width, quality, false)
}

/// Captures a whole monitor, optionally drawing a 0..1000 coordinate grid.
pub fn capture_opts(monitor: &Monitor, max_width: u32, quality: u8, grid: bool) -> Result<Frame> {
    let rect = monitor.rect();
    let (jpeg, width, height, hash) = with_grab(rect, |px, _, _| encode(px, rect, rect, max_width, quality, grid))??;
    Ok(Frame { jpeg, width, height, monitor: monitor.clone(), hash })
}

/// Captures a desktop rectangle (zoom). The rectangle is clipped to its monitor.
pub fn capture_rect(rect: Rect, max_width: u32, quality: u8) -> Result<Frame> {
    capture_rect_opts(rect, max_width, quality, false)
}

/// Captures a desktop rectangle (zoom), optionally drawing a 0..1000 coordinate grid.
pub fn capture_rect_opts(rect: Rect, max_width: u32, quality: u8, grid: bool) -> Result<Frame> {
    let monitor = monitor_for(&rect);
    let mrect = monitor.rect();
    let rect = rect.intersect(&mrect).ok_or(EyesError::InvalidRect)?;
    let (jpeg, width, height, hash) = with_grab(rect, |px, _, _| encode(px, rect, mrect, max_width, quality, grid))??;
    Ok(Frame { jpeg, width, height, monitor, hash })
}

const GRID_COLS: usize = 48;
const GRID_ROWS: usize = 27;

/// Share of grid cells whose mean luma moved by more than ~3 levels.
pub(crate) fn grid_change(a: &[u16], b: &[u16]) -> f32 {
    if a.len() != b.len() || a.is_empty() {
        return 1.0;
    }
    let moved = a.iter().zip(b).filter(|(x, y)| x.abs_diff(**y) > 48).count();
    moved as f32 / a.len() as f32
}

fn settle_sample(monitor: &Monitor) -> Option<Vec<u16>> {
    with_grab(monitor.rect(), |px, w, h| luma_grid(px, w, h, GRID_COLS, GRID_ROWS, 4)).ok()
}

fn nap(total: Duration, stop: &dyn Fn() -> bool) -> bool {
    let end = Instant::now() + total;
    loop {
        if stop() {
            return false;
        }
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return true;
        }
        std::thread::sleep(left.min(Duration::from_millis(10)));
    }
}

/// Waits until the screen stops changing: two samples ~60 ms apart with under 2 % of a coarse
/// grid still moving (so a video or spinner does not hold it). Returns true when settled,
/// false at `max` or when `stop` fires.
pub fn wait_settled(monitor: &Monitor, min: Duration, max: Duration, stop: &dyn Fn() -> bool) -> bool {
    const GAP: Duration = Duration::from_millis(60);
    let start = Instant::now();
    if !nap(min.saturating_sub(GAP), stop) {
        return false;
    }
    let mut taken = Instant::now();
    let mut previous = settle_sample(monitor);
    loop {
        // The gap runs between sample starts: copying a large monitor takes a good part of it.
        let wait = GAP.saturating_sub(taken.elapsed()).max(Duration::from_millis(8));
        let left = max.saturating_sub(start.elapsed());
        if left.is_zero() || !nap(wait.min(left), stop) {
            return false;
        }
        taken = Instant::now();
        let current = settle_sample(monitor);
        if start.elapsed() >= min
            && let (Some(a), Some(b)) = (&previous, &current)
            && grid_change(a, b) < 0.02
        {
            return true;
        }
        if start.elapsed() >= max {
            return false;
        }
        previous = current;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn canvas(w: u32, h: u32, value: u8) -> Vec<u8> {
        vec![value; (w * h * 4) as usize]
    }

    fn fill(buf: &mut [u8], w: u32, rect: (u32, u32, u32, u32), value: u8) {
        for y in rect.1..rect.1 + rect.3 {
            for x in rect.0..rect.0 + rect.2 {
                let i = ((y * w + x) * 4) as usize;
                buf[i..i + 4].copy_from_slice(&[value; 4]);
            }
        }
    }

    #[test]
    fn hash_ignores_caret_and_sees_real_changes() {
        let (w, h) = (1280, 540);
        let mut base = canvas(w, h, 30);
        fill(&mut base, w, (100, 100, 400, 200), 200);
        let a = luma_hash(&base, w, h);
        assert_eq!(a, luma_hash(&base, w, h));
        let mut caret = base.clone();
        fill(&mut caret, w, (700, 300, 2, 18), 255);
        assert!(!changed(a, luma_hash(&caret, w, h)));
        let mut dialog = base.clone();
        fill(&mut dialog, w, (500, 150, 500, 300), 240);
        assert!(changed(a, luma_hash(&dialog, w, h)));
        assert!(changed(a, luma_hash(&canvas(w, h, 250), w, h)));
    }

    #[test]
    fn grid_tolerates_small_animated_regions() {
        let (w, h) = (1920, 1080);
        let base = canvas(w, h, 40);
        let g0 = luma_grid(&base, w, h, GRID_COLS, GRID_ROWS, 4);
        let mut spinner = base.clone();
        fill(&mut spinner, w, (900, 500, 48, 48), 220);
        assert!(grid_change(&g0, &luma_grid(&spinner, w, h, GRID_COLS, GRID_ROWS, 4)) < 0.02);
        let mut page = base.clone();
        fill(&mut page, w, (0, 200, 1920, 600), 220);
        assert!(grid_change(&g0, &luma_grid(&page, w, h, GRID_COLS, GRID_ROWS, 4)) > 0.3);
    }

    #[test]
    fn pointer_stays_inside_the_image() {
        let mut img = canvas(64, 32, 0);
        draw_pointer(&mut img, 64, 32, 0, 0);
        draw_pointer(&mut img, 64, 32, 63, 31);
        draw_pointer(&mut img, 64, 32, 500, 500);
        assert_eq!(&img[0..3], &[90, 40, 255]);
    }

    #[test]
    fn monitor_coordinates_round_trip() {
        let m = Monitor { index: 1, x: -2560, y: 0, width: 2560, height: 1080, scale: 1.0, primary: false };
        assert_eq!(m.to_normalized(-2560, 0), (0, 0));
        assert_eq!(m.to_normalized(-1280, 540), (500, 500));
        assert_eq!(m.to_physical(500, 500), (-1280, 540));
        assert_eq!(m.to_physical(1000, 1000), (-1, 1079));
        let (nx, ny) = m.to_normalized(-2368, 47);
        let (px, py) = m.to_physical(nx, ny);
        assert!((px + 2368).abs() <= 2 && (py - 47).abs() <= 1);
    }
}
