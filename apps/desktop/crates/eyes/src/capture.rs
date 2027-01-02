//! Monitor capture (GDI BitBlt of the composed desktop), downscale, JPEG, hash, settle detection.

use std::cell::RefCell;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, Once, OnceLock};
use std::time::{Duration, Instant};

use fast_image_resize as fir;
use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC,
    DeleteObject, EnumDisplayMonitors, GetDC, GetMonitorInfoW, HBITMAP, HDC, HGDIOBJ, HMONITOR, MONITOR_DEFAULTTONEAREST,
    MONITOR_DEFAULTTONULL, MONITORINFO, MonitorFromPoint, MonitorFromWindow, ReleaseDC, SRCCOPY, SelectObject,
};
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{
    CURSOR_SHOWING, CURSORINFO, DispatchMessageW, EVENT_OBJECT_FOCUS, EVENT_OBJECT_LOCATIONCHANGE,
    EVENT_OBJECT_NAMECHANGE, EVENT_OBJECT_SHOW, EVENT_OBJECT_VALUECHANGE, EVENT_SYSTEM_FOREGROUND, GetCursorInfo,
    GetMessageW, GetWindowThreadProcessId, MSG, TranslateMessage, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS,
};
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

struct ScreenDc(HDC);

impl ScreenDc {
    fn get() -> Result<Self> {
        let dc = unsafe { GetDC(None) };
        if dc.is_invalid() {
            return Err(EyesError::Capture("sem contexto gráfico".into()));
        }
        Ok(Self(dc))
    }
}

impl Drop for ScreenDc {
    fn drop(&mut self) {
        unsafe {
            let _ = ReleaseDC(None, self.0);
        }
    }
}

struct MemDc(HDC);

impl Drop for MemDc {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = DeleteDC(self.0);
            }
        }
    }
}

struct Bitmap(HBITMAP);

impl Drop for Bitmap {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = DeleteObject(self.0.into());
            }
        }
    }
}

/// A reusable top-down 32-bit DIB section selected into a memory DC.
struct Surface {
    _bitmap: Bitmap,
    mem: MemDc,
    old: HGDIOBJ,
    bits: *mut u8,
    width: u32,
    height: u32,
}

impl Surface {
    fn new(width: u32, height: u32) -> Result<Self> {
        unsafe {
            let screen = ScreenDc::get()?;
            let mem_raw = CreateCompatibleDC(Some(screen.0));
            drop(screen);
            if mem_raw.is_invalid() {
                return Err(EyesError::Capture("sem contexto gráfico".into()));
            }
            let mem = MemDc(mem_raw);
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
            let bitmap_raw = CreateDIBSection(Some(mem.0), &info, DIB_RGB_COLORS, &mut bits, None, 0)
                .map_err(|_| EyesError::Capture("sem memória para a imagem".into()))?;
            if bitmap_raw.is_invalid() {
                return Err(EyesError::Capture("sem memória para a imagem".into()));
            }
            // Wrap immediately so `DeleteObject` runs even if `bits` is null or `SelectObject` fails.
            let bitmap = Bitmap(bitmap_raw);
            if bits.is_null() {
                return Err(EyesError::Capture("sem memória para a imagem".into()));
            }
            let old = SelectObject(mem.0, bitmap.0.into());
            if old.is_invalid() {
                return Err(EyesError::Capture("falha ao selecionar o bitmap".into()));
            }
            Ok(Self { _bitmap: bitmap, mem, old, bits: bits as *mut u8, width, height })
        }
    }

    fn pixels(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.bits, self.width as usize * self.height as usize * 4) }
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        // Restore old bitmap before `self.bitmap` and `self.mem` drop in field order.
        unsafe {
            if !self.old.is_invalid() {
                let _ = SelectObject(self.mem.0, self.old);
            }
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
        let screen = ScreenDc::get()?;
        let done = unsafe {
            BitBlt(
                surface.mem.0,
                0,
                0,
                rect.width as i32,
                rect.height as i32,
                Some(screen.0),
                rect.x,
                rect.y,
                SRCCOPY,
            )
        };
        drop(screen);
        if done.is_err() {
            *slot = None;
            return Err(EyesError::Capture("a tela está bloqueada ou protegida".into()));
        }
        Ok(f(surface.pixels(), rect.width, rect.height))
    })
}

/// Grabs a desktop rectangle into an owned BGRA buffer for reuse across crops/OCR.
pub(crate) fn grab_bgra(rect: Rect) -> Result<Vec<u8>> {
    with_grab(rect, |px, _, _| px.to_vec())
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameSig {
    pub cols: usize,
    pub rows: usize,
    pub cells: Vec<u16>,
    pub hash: u64,
}

const SIG_COLS: usize = 32;
const SIG_ROWS: usize = 18;

/// Captures a compact cell signature for detecting small on-screen changes.
pub fn frame_sig(monitor: &Monitor) -> Result<FrameSig> {
    let rect = monitor.rect();
    with_grab(rect, |px, w, h| frame_sig_from(px, w, h, luma_hash(px, w, h)))
}

/// True when a coarse hash or any high-resolution cell detects a meaningful change.
pub fn sig_changed(a: &FrameSig, b: &FrameSig) -> bool {
    changed(a.hash, b.hash)
        || a.cells.len() != b.cells.len()
        || a.cells.iter().zip(&b.cells).any(|(x, y)| x.abs_diff(*y) > 72)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalPatch {
    pub rect: Rect,
    pub w: u32,
    pub h: u32,
    pub luma: Vec<u8>,
}

/// Captures a clipped square around a desktop point, sampled every two pixels.
pub fn capture_patch(center_x: i32, center_y: i32, radius: u32) -> Option<LocalPatch> {
    let monitor = monitors().into_iter().find(|m| m.rect().contains(center_x, center_y))?;
    let radius = radius.clamp(16, 96) as i32;
    let requested = Rect::new(center_x - radius, center_y - radius, (radius * 2) as u32, (radius * 2) as u32);
    let rect = requested.intersect(&monitor.rect())?;
    with_grab(rect, |px, width, height| {
        let w = width.div_ceil(2);
        let h = height.div_ceil(2);
        let mut luma_px = Vec::with_capacity(w as usize * h as usize);
        for y in (0..height).step_by(2) {
            for x in (0..width).step_by(2) {
                let i = ((y * width + x) * 4) as usize;
                luma_px.push(luma(&px[i..i + 4]) as u8);
            }
        }
        LocalPatch { rect, w, h, luma: luma_px }
    })
    .ok()
}

/// Compares matching sampled patches while ignoring thin vertical carets (including 200% DPI).
pub fn patch_changed(a: &LocalPatch, b: &LocalPatch) -> bool {
    if a.rect != b.rect || a.w != b.w || a.h != b.h || a.luma.len() != b.luma.len() || a.w == 0 {
        return false;
    }
    let w = a.w as usize;
    let mut changed = 0usize;
    let mut min_x = usize::MAX;
    let mut max_x = 0usize;
    for (idx, (x, y)) in a.luma.iter().zip(&b.luma).enumerate() {
        if x.abs_diff(*y) > 18 {
            changed += 1;
            let col = idx % w;
            min_x = min_x.min(col);
            max_x = max_x.max(col);
        }
    }
    changed >= 16 && max_x.saturating_sub(min_x) >= 2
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

const DIGIT_FONT: [[u8; 7]; 10] = [
    [0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110],
    [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
    [0b01110, 0b10001, 0b00001, 0b00010, 0b00100, 0b01000, 0b11111],
    [0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110],
    [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010],
    [0b11111, 0b10000, 0b10000, 0b11110, 0b00001, 0b00001, 0b11110],
    [0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110],
    [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000],
    [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110],
    [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b11100],
];

fn text_width(text: &str) -> u32 {
    let count = text.bytes().filter(|b| b.is_ascii_digit()).count() as u32;
    count.saturating_mul(5).saturating_add(count.saturating_sub(1))
}

fn put_pixel(bgra: &mut [u8], width: u32, height: u32, x: i32, y: i32, color: [u8; 3]) {
    if x < 0 || y < 0 || x as u32 >= width || y as u32 >= height {
        return;
    }
    let i = (y as usize * width as usize + x as usize) * 4;
    if i + 3 <= bgra.len() {
        bgra[i..i + 3].copy_from_slice(&color);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_rect_filled(bgra: &mut [u8], width: u32, height: u32, x: i32, y: i32, w: u32, h: u32, color: [u8; 3]) {
    if w == 0 || h == 0 || width == 0 || height == 0 {
        return;
    }
    let left = (x as i64).max(0).min(width as i64);
    let top = (y as i64).max(0).min(height as i64);
    let right = (x as i64 + w as i64).max(0).min(width as i64);
    let bottom = (y as i64 + h as i64).max(0).min(height as i64);
    for py in top..bottom {
        for px in left..right {
            let i = (py as usize * width as usize + px as usize) * 4;
            if i + 3 <= bgra.len() {
                bgra[i..i + 3].copy_from_slice(&color);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_rect_outline(bgra: &mut [u8], width: u32, height: u32, x: i32, y: i32, w: u32, h: u32, color: [u8; 3]) {
    if w == 0 || h == 0 {
        return;
    }
    draw_rect_filled(bgra, width, height, x, y, w, 1, color);
    if h > 1 {
        draw_rect_filled(bgra, width, height, x, y.saturating_add(h as i32 - 1), w, 1, color);
    }
    if h > 2 {
        draw_rect_filled(bgra, width, height, x, y.saturating_add(1), 1, h - 2, color);
        if w > 1 {
            draw_rect_filled(bgra, width, height, x.saturating_add(w as i32 - 1), y.saturating_add(1), 1, h - 2, color);
        }
    }
}

fn draw_text(bgra: &mut [u8], width: u32, height: u32, x: i32, y: i32, text: &str, color: [u8; 3]) {
    let mut pen_x = x;
    for byte in text.bytes() {
        if !byte.is_ascii_digit() {
            continue;
        }
        let glyph = &DIGIT_FONT[(byte - b'0') as usize];
        for (row, bits) in glyph.iter().enumerate() {
            for col in 0..5 {
                if *bits & (1u8 << (4u32 - col as u32)) != 0 {
                    put_pixel(bgra, width, height, pen_x.saturating_add(col), y.saturating_add(row as i32), color);
                }
            }
        }
        pen_x = pen_x.saturating_add(6);
    }
}

fn badge_dimensions(text: &str) -> (u32, u32) {
    (text_width(text) + 6, 11)
}

/// Draws an orange numbered badge and returns its requested (unclipped) rectangle.
fn draw_badge(bgra: &mut [u8], width: u32, height: u32, x: i32, y: i32, text: &str) -> Rect {
    let (badge_w, badge_h) = badge_dimensions(text);
    draw_rect_filled(bgra, width, height, x, y, badge_w, badge_h, [12, 16, 22]);
    if badge_w > 2 && badge_h > 2 {
        draw_rect_filled(
            bgra,
            width,
            height,
            x.saturating_add(1),
            y.saturating_add(1),
            badge_w - 2,
            badge_h - 2,
            [20, 91, 255],
        );
    }
    draw_text(bgra, width, height, x.saturating_add(3), y.saturating_add(2), text, [255, 255, 255]);
    Rect::new(x, y, badge_w, badge_h)
}

fn draw_grid_label(bgra: &mut [u8], width: u32, height: u32, x: i32, y: i32, text: &str) {
    let label_w = text_width(text) + 6;
    let label_h = 11;
    if label_w == 0 || label_h == 0 || width == 0 || height == 0 {
        return;
    }
    let x = (x as i64).clamp(0, (width as i64 - label_w as i64).max(0)) as i32;
    let y = (y as i64).clamp(0, (height as i64 - label_h as i64).max(0)) as i32;
    // Narrower first and last rows give the dark chip softly rounded ends.
    draw_rect_filled(bgra, width, height, x + 2, y, label_w.saturating_sub(4), 1, [12, 13, 15]);
    draw_rect_filled(bgra, width, height, x + 1, y + 1, label_w.saturating_sub(2), 1, [12, 13, 15]);
    draw_rect_filled(bgra, width, height, x, y + 2, label_w, label_h - 4, [12, 13, 15]);
    draw_rect_filled(bgra, width, height, x + 1, y + label_h as i32 - 2, label_w.saturating_sub(2), 1, [12, 13, 15]);
    draw_rect_filled(bgra, width, height, x + 2, y + label_h as i32 - 1, label_w.saturating_sub(4), 1, [12, 13, 15]);
    draw_text(bgra, width, height, x + 3, y + 2, text, [255, 255, 255]);
}

/// Subtle translucent 0..1000 coordinate grid (every 100 units) mapped from full-monitor space.
fn draw_grid(bgra: &mut [u8], out_w: u32, out_h: u32, rect: Rect, monitor: Rect) {
    if rect.width == 0 || rect.height == 0 || out_w == 0 || out_h == 0 {
        return;
    }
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
        let label = g.to_string();
        if px >= rect.x && px < rect.right() {
            let sx = ((px - rect.x) as f64 * out_w as f64 / rect.width as f64).round() as i32;
            draw_grid_label(bgra, out_w, out_h, sx - (text_width(&label) as i32 + 6) / 2, 1, &label);
        }
        if py >= rect.y && py < rect.bottom() {
            let sy = ((py - rect.y) as f64 * out_h as f64 / rect.height as f64).round() as i32;
            draw_grid_label(bgra, out_w, out_h, 1, sy - 5, &label);
        }
        g += step;
    }
}

fn rects_overlap(a: Rect, b: Rect) -> bool {
    (a.x as i64) < b.right() as i64
        && (b.x as i64) < a.right() as i64
        && (a.y as i64) < b.bottom() as i64
        && (b.y as i64) < a.bottom() as i64
}

fn draw_som_items(bgra: &mut [u8], out_w: u32, out_h: u32, rect: Rect, items: &[crate::ScreenItem]) {
    if rect.width == 0 || rect.height == 0 || out_w == 0 || out_h == 0 {
        return;
    }
    let mut placed: Vec<Rect> = Vec::new();
    for (index, item) in items.iter().enumerate() {
        let Some(clipped) = item.rect.intersect(&rect) else { continue };
        let sx0 = (((clipped.x - rect.x) as f64 * out_w as f64 / rect.width as f64).floor() as i64)
            .clamp(0, out_w as i64) as i32;
        let sy0 = (((clipped.y - rect.y) as f64 * out_h as f64 / rect.height as f64).floor() as i64)
            .clamp(0, out_h as i64) as i32;
        let sx1 = (((clipped.right() - rect.x) as f64 * out_w as f64 / rect.width as f64).ceil() as i64)
            .clamp(0, out_w as i64) as i32;
        let sy1 = (((clipped.bottom() - rect.y) as f64 * out_h as f64 / rect.height as f64).ceil() as i64)
            .clamp(0, out_h as i64) as i32;
        let item_w = (sx1 - sx0).max(1) as u32;
        let item_h = (sy1 - sy0).max(1) as u32;
        draw_rect_outline(bgra, out_w, out_h, sx0, sy0, item_w, item_h, [20, 91, 255]);

        let label = (index + 1).to_string();
        let (badge_w, badge_h) = badge_dimensions(&label);
        let max_x = (out_w as i64 - badge_w as i64).max(0) as i32;
        let max_y = (out_h as i64 - badge_h as i64).max(0) as i32;
        let top = sy0 + 2;
        let left = sx0 + 2;
        let bottom = sy1 - badge_h as i32 - 2;
        let right = sx1 - badge_w as i32 - 2;
        let raw_positions = [
            (left, top),
            (right, top),
            (left, bottom),
            (right, bottom),
            (sx0 + 2, sy0 - badge_h as i32 - 2),
            (sx0 - badge_w as i32 - 2, sy0 + 2),
        ];
        let positions: Vec<(i32, i32)> = raw_positions
            .iter()
            .map(|(x, y)| ((*x).clamp(0, max_x), (*y).clamp(0, max_y)))
            .collect();
        let mut chosen = positions[0];
        let mut found = false;
        for position in positions {
            let candidate = Rect::new(position.0, position.1, badge_w, badge_h);
            if !placed.iter().any(|prior| rects_overlap(candidate, *prior)) {
                chosen = position;
                found = true;
                break;
            }
        }
        if !found {
            'search: for y in (0..=max_y).step_by(badge_h.max(1) as usize) {
                for x in (0..=max_x).step_by(badge_w.max(1) as usize) {
                    let candidate = Rect::new(x, y, badge_w, badge_h);
                    if !placed.iter().any(|prior| rects_overlap(candidate, *prior)) {
                        chosen = (x, y);
                        break 'search;
                    }
                }
            }
        }
        let badge_rect = draw_badge(bgra, out_w, out_h, chosen.0, chosen.1, &label);
        placed.push(badge_rect);
    }
}

fn frame_sig_from(bgra: &[u8], width: u32, height: u32, hash: u64) -> FrameSig {
    let step = (width as usize / 640).max(1);
    FrameSig {
        cols: SIG_COLS,
        rows: SIG_ROWS,
        cells: luma_grid(bgra, width, height, SIG_COLS, SIG_ROWS, step),
        hash,
    }
}

fn scaled_dims(rect: Rect, max_width: u32) -> (u32, u32) {
    let max_width = max_width.clamp(64, 16384);
    if rect.width > max_width {
        let h = (rect.height as f64 * max_width as f64 / rect.width as f64).round().max(1.0) as u32;
        (max_width, h)
    } else {
        (rect.width, rect.height)
    }
}

#[allow(clippy::too_many_arguments)]
fn encode_bgra_with_sig(
    bgra: &[u8],
    rect: Rect,
    monitor: Rect,
    max_width: u32,
    quality: u8,
    grid: bool,
    items: &[crate::ScreenItem],
    hash: u64,
    sig: FrameSig,
) -> Result<(Vec<u8>, u32, u32, u64, FrameSig)> {
    let (out_w, out_h) = scaled_dims(rect, max_width);
    let mut small = if (out_w, out_h) == (rect.width, rect.height) {
        bgra.to_vec()
    } else {
        resize_bgra(bgra, rect.width, rect.height, out_w, out_h, true)?
    };
    if grid {
        draw_grid(&mut small, out_w, out_h, rect, monitor);
    }
    draw_som_items(&mut small, out_w, out_h, rect, items);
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
    Ok((jpeg, out_w, out_h, hash, sig))
}

fn encode_with_items(
    bgra: &[u8],
    rect: Rect,
    monitor: Rect,
    max_width: u32,
    quality: u8,
    grid: bool,
    items: &[crate::ScreenItem],
) -> Result<(Vec<u8>, u32, u32, u64, FrameSig)> {
    let hash = luma_hash(bgra, rect.width, rect.height);
    let sig = frame_sig_from(bgra, rect.width, rect.height, hash);
    encode_bgra_with_sig(bgra, rect, monitor, max_width, quality, grid, items, hash, sig)
}

/// Grabs BGRA once, computes `FrameSig`, and skips resize/JPEG encoding when `if_changed && !sig_changed`.
/// When skipped, `frame.jpeg` is empty and the returned signature is `Some(sig)`.
pub fn capture_monitor_if_changed(
    monitor: &Monitor,
    last_sig: Option<&FrameSig>,
    max_width: u32,
    quality: u8,
    grid: bool,
    if_changed: bool,
) -> Result<(Frame, Option<FrameSig>)> {
    let rect = monitor.rect();
    with_grab(rect, |px, w, h| {
        let hash = luma_hash(px, w, h);
        let sig = frame_sig_from(px, w, h, hash);
        if if_changed && last_sig.is_some_and(|prev| !sig_changed(prev, &sig)) {
            let (width, height) = scaled_dims(rect, max_width);
            let frame = Frame {
                jpeg: Vec::new(),
                width,
                height,
                monitor: monitor.clone(),
                hash,
                sig: Some(sig.clone()),
            };
            return Ok((frame, Some(sig)));
        }
        let (jpeg, width, height, hash, sig) =
            encode_bgra_with_sig(px, rect, rect, max_width, quality, grid, &[], hash, sig)?;
        let frame = Frame { jpeg, width, height, monitor: monitor.clone(), hash, sig: Some(sig.clone()) };
        Ok((frame, Some(sig)))
    })?
}

/// Captures a whole monitor, downscales it to at most `max_width` and draws the pointer.
pub fn capture(monitor: &Monitor, max_width: u32, quality: u8) -> Result<Frame> {
    capture_opts(monitor, max_width, quality, false)
}

/// Captures a whole monitor, optionally drawing a 0..1000 coordinate grid.
pub fn capture_opts(monitor: &Monitor, max_width: u32, quality: u8, grid: bool) -> Result<Frame> {
    let rect = monitor.rect();
    let (jpeg, width, height, hash, sig) =
        with_grab(rect, |px, _, _| encode_with_items(px, rect, rect, max_width, quality, grid, &[]))??;
    Ok(Frame { jpeg, width, height, monitor: monitor.clone(), hash, sig: Some(sig) })
}

/// Captures a monitor and draws numbered badges over the supplied screen items.
pub fn capture_som(monitor: &Monitor, max_width: u32, quality: u8, grid: bool, items: &[crate::ScreenItem]) -> Result<Frame> {
    let rect = monitor.rect();
    let (jpeg, width, height, hash, sig) = with_grab(rect, |px, _, _| {
        encode_with_items(px, rect, rect, max_width, quality, grid, items)
    })??;
    Ok(Frame { jpeg, width, height, monitor: monitor.clone(), hash, sig: Some(sig) })
}

/// Captures a desktop rectangle (zoom). The rectangle is clipped to its monitor.
pub fn capture_rect(rect: Rect, max_width: u32, quality: u8) -> Result<Frame> {
    capture_rect_opts(rect, max_width, quality, false)
}

/// Captures a desktop rectangle (zoom), optionally drawing a 0..1000 coordinate grid.
pub fn capture_rect_opts(rect: Rect, max_width: u32, quality: u8, grid: bool) -> Result<Frame> {
    let monitor = monitor_for(&rect);
    capture_rect_som_on(&monitor, rect, max_width, quality, grid, &[])
}

/// Captures a desktop rectangle and draws numbered badges over the supplied screen items.
pub fn capture_rect_som(
    rect: Rect,
    max_width: u32,
    quality: u8,
    grid: bool,
    items: &[crate::ScreenItem],
) -> Result<Frame> {
    let monitor = monitor_for(&rect);
    capture_rect_som_on(&monitor, rect, max_width, quality, grid, items)
}

/// Captures a desktop rectangle strictly clipped to `monitor`, keeping badge IDs on that monitor.
pub fn capture_rect_som_on(
    monitor: &Monitor,
    rect: Rect,
    max_width: u32,
    quality: u8,
    grid: bool,
    items: &[crate::ScreenItem],
) -> Result<Frame> {
    let mrect = monitor.rect();
    let rect = rect.intersect(&mrect).ok_or(EyesError::InvalidRect)?;
    let (jpeg, width, height, hash, sig) = with_grab(rect, |px, _, _| {
        encode_with_items(px, rect, mrect, max_width, quality, grid, items)
    })??;
    Ok(Frame { jpeg, width, height, monitor: monitor.clone(), hash, sig: Some(sig) })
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

struct EventSignal {
    lock: Mutex<u64>,
    cv: Condvar,
}

static WIN_EVENT_SEQ: AtomicU64 = AtomicU64::new(0);
static FOREGROUND_EVENT_SEQ: AtomicU64 = AtomicU64::new(0);
static OWN_PID: AtomicU32 = AtomicU32::new(0);
static WIN_EVENT_STARTED: Once = Once::new();
static WIN_EVENT_SIGNAL: OnceLock<EventSignal> = OnceLock::new();

struct HookGuard(Vec<HWINEVENTHOOK>);

impl Drop for HookGuard {
    fn drop(&mut self) {
        for hook in self.0.drain(..) {
            if !hook.is_invalid() {
                unsafe {
                    let _ = UnhookWinEvent(hook);
                }
            }
        }
    }
}

unsafe extern "system" fn win_event_proc(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    _id_object: i32,
    _id_child: i32,
    _event_thread: u32,
    _event_time: u32,
) {
    if !matches!(
        event,
        EVENT_SYSTEM_FOREGROUND
            | EVENT_OBJECT_FOCUS
            | EVENT_OBJECT_SHOW
            | EVENT_OBJECT_LOCATIONCHANGE
            | EVENT_OBJECT_VALUECHANGE
            | EVENT_OBJECT_NAMECHANGE
    ) {
        return;
    }
    if !hwnd.0.is_null() {
        let mut pid = 0u32;
        unsafe {
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
        }
        if pid != 0 && pid == OWN_PID.load(Ordering::Relaxed) {
            return;
        }
    }
    if event == EVENT_SYSTEM_FOREGROUND {
        FOREGROUND_EVENT_SEQ.fetch_add(1, Ordering::Release);
    }
    let seq = WIN_EVENT_SEQ.fetch_add(1, Ordering::Release).wrapping_add(1);
    if let Some(signal) = WIN_EVENT_SIGNAL.get() {
        let mut guard = signal.lock.lock().unwrap_or_else(|e| e.into_inner());
        *guard = seq;
        signal.cv.notify_all();
    }
}

fn ensure_win_event_monitor() {
    let _ = WIN_EVENT_SIGNAL.get_or_init(|| EventSignal { lock: Mutex::new(0), cv: Condvar::new() });
    WIN_EVENT_STARTED.call_once(|| {
        OWN_PID.store(std::process::id(), Ordering::Relaxed);
        let _ = std::thread::Builder::new().name("lowfly-winevent".into()).spawn(|| {
            win::dpi_aware();
            let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
            let events = [
                EVENT_SYSTEM_FOREGROUND,
                EVENT_OBJECT_FOCUS,
                EVENT_OBJECT_SHOW,
                EVENT_OBJECT_LOCATIONCHANGE,
                EVENT_OBJECT_VALUECHANGE,
                EVENT_OBJECT_NAMECHANGE,
            ];
            let mut hooks = HookGuard(Vec::with_capacity(events.len()));
            for ev in events {
                let hook = unsafe { SetWinEventHook(ev, ev, None, Some(win_event_proc), 0, 0, flags) };
                if !hook.is_invalid() {
                    hooks.0.push(hook);
                }
            }
            if hooks.0.is_empty() {
                return;
            }
            let mut msg = MSG::default();
            loop {
                let status = unsafe { GetMessageW(&mut msg, None, 0, 0) }.0;
                if status <= 0 {
                    break;
                }
                unsafe {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        });
    });
}

/// Monotonic counter bumped by out-of-context WinEvent notifications from other processes.
pub fn win_event_seq() -> u64 {
    ensure_win_event_monitor();
    WIN_EVENT_SEQ.load(Ordering::Acquire)
}

fn wait_for_event_or_timeout(seen_seq: u64, timeout: Duration, stop: &dyn Fn() -> bool) -> Option<u64> {
    let end = Instant::now() + timeout;
    let signal = WIN_EVENT_SIGNAL.get();
    loop {
        if stop() {
            return None;
        }
        let cur = WIN_EVENT_SEQ.load(Ordering::Acquire);
        if cur != seen_seq {
            return Some(cur);
        }
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Some(cur);
        }
        let slice = left.min(Duration::from_millis(12));
        if let Some(sig) = signal {
            let guard = sig.lock.lock().unwrap_or_else(|e| e.into_inner());
            if *guard == seen_seq {
                let _ = sig.cv.wait_timeout(guard, slice);
            }
        } else {
            std::thread::sleep(slice);
        }
    }
}

/// Like `wait_settled_after`, but wakes immediately when `win_event_seq()` advances before checking `sig_changed`,
/// with fast polling fallback and early return on `!saw_change`.
pub fn wait_settled_events(
    monitor: &Monitor,
    before: Option<&FrameSig>,
    min: Duration,
    wait_change: Duration,
    max: Duration,
    stop: &dyn Fn() -> bool,
) -> bool {
    ensure_win_event_monitor();
    const GAP: Duration = Duration::from_millis(60);
    const FOREGROUND_QUIET: Duration = Duration::from_millis(25);
    let poll_gap = if wait_change >= Duration::from_millis(500) { Duration::from_millis(120) } else { GAP };
    let start = Instant::now();
    let foreground_at_start = FOREGROUND_EVENT_SEQ.load(Ordering::Acquire);
    if let Some(before) = before
        && !wait_change.is_zero()
    {
        let deadline = start + wait_change.min(max);
        let mut changed_sig = None;
        loop {
            if stop() {
                return false;
            }
            let poll_start = Instant::now();
            let seen_seq = WIN_EVENT_SEQ.load(Ordering::Acquire);
            if let Ok(sig) = frame_sig(monitor)
                && sig_changed(before, &sig)
            {
                changed_sig = Some(sig);
                break;
            }
            if Instant::now() >= deadline {
                break;
            }
            let wait = poll_gap.saturating_sub(poll_start.elapsed()).max(Duration::from_millis(8));
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            if wait_for_event_or_timeout(seen_seq, wait.min(left), stop).is_none() {
                return false;
            }
        }
        if stop() {
            return false;
        }
        let Some(changed_sig) = changed_sig else {
            return true;
        };
        if FOREGROUND_EVENT_SEQ.load(Ordering::Acquire) != foreground_at_start
            && let Some(settled) = wait_foreground_quiet(
                changed_sig.cells,
                &|| frame_sig(monitor).ok().map(|sig| sig.cells),
                start + min,
                start + max,
                FOREGROUND_QUIET,
                stop,
            )
        {
            return settled;
        }
    }
    wait_settled_from(monitor, start, min, max, stop)
}

fn wait_foreground_quiet(
    mut last: Vec<u16>,
    sample: &dyn Fn() -> Option<Vec<u16>>,
    min_deadline: Instant,
    max_deadline: Instant,
    quiet: Duration,
    stop: &dyn Fn() -> bool,
) -> Option<bool> {
    let mut last_foreground_seq = FOREGROUND_EVENT_SEQ.load(Ordering::Acquire);
    let mut quiet_since = Instant::now();
    loop {
        if stop() {
            return Some(false);
        }
        let now = Instant::now();
        if now >= max_deadline {
            return None;
        }
        let ready_at = min_deadline.max(quiet_since + quiet);
        if now >= ready_at {
            return Some(true);
        }
        if !nap((ready_at - now).min(Duration::from_millis(8)), stop) {
            return Some(false);
        }
        let foreground_seq = FOREGROUND_EVENT_SEQ.load(Ordering::Acquire);
        if foreground_seq != last_foreground_seq {
            last_foreground_seq = foreground_seq;
            quiet_since = Instant::now();
        }
        let current = sample()?;
        if grid_change(&last, &current) >= 0.02 {
            last = current;
            quiet_since = Instant::now();
        }
    }
}

/// Waits briefly for an initial visible change (relative to `before`), then waits until the
/// screen settles: two samples ~60 ms apart with under 2 % of a coarse grid still moving.
/// Returns true when settled, false at `max` or when `stop` fires.
pub fn wait_settled_after(
    monitor: &Monitor,
    before: Option<&FrameSig>,
    min: Duration,
    wait_change: Duration,
    max: Duration,
    stop: &dyn Fn() -> bool,
) -> bool {
    const GAP: Duration = Duration::from_millis(60);
    let poll_gap = if wait_change >= Duration::from_millis(500) { Duration::from_millis(120) } else { GAP };
    let start = Instant::now();
    if let Some(before) = before
        && !wait_change.is_zero()
    {
        let deadline = start + wait_change.min(max);
        let mut saw_change = false;
        loop {
            if stop() {
                return false;
            }
            let poll_start = Instant::now();
            if let Ok(sig) = frame_sig(monitor)
                && sig_changed(before, &sig)
            {
                saw_change = true;
                break;
            }
            if Instant::now() >= deadline {
                break;
            }
            let wait = poll_gap.saturating_sub(poll_start.elapsed()).max(Duration::from_millis(8));
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() || !nap(wait.min(left), stop) {
                return false;
            }
        }
        if stop() {
            return false;
        }
        if !saw_change {
            return true;
        }
    }
    wait_settled_from(monitor, start, min, max, stop)
}

/// Waits until the screen stops changing: two samples ~60 ms apart with under 2 % of a coarse
/// grid still moving (so a video or spinner does not hold it). Returns true when settled,
/// false at `max` or when `stop` fires.
pub fn wait_settled(monitor: &Monitor, min: Duration, max: Duration, stop: &dyn Fn() -> bool) -> bool {
    wait_settled_from(monitor, Instant::now(), min, max, stop)
}

fn wait_settled_from(
    monitor: &Monitor,
    start: Instant,
    min: Duration,
    max: Duration,
    stop: &dyn Fn() -> bool,
) -> bool {
    const GAP: Duration = Duration::from_millis(60);
    let initial_wait = min.saturating_sub(GAP).saturating_sub(start.elapsed());
    if !initial_wait.is_zero() && !nap(initial_wait, stop) {
        return false;
    }
    if max.saturating_sub(start.elapsed()).is_zero() {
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

    fn test_sig(px: &[u8], w: u32, h: u32) -> FrameSig {
        FrameSig {
            cols: 32,
            rows: 18,
            cells: luma_grid(px, w, h, 32, 18, (w as usize / 640).max(1)),
            hash: luma_hash(px, w, h),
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
    fn sig_ignores_caret_and_detects_small_toggle() {
        let (w, h) = (1920, 1080);
        let base = canvas(w, h, 40);
        let a = test_sig(&base, w, h);

        let mut caret = base.clone();
        fill(&mut caret, w, (300, 300, 2, 18), 255);
        assert!(!sig_changed(&a, &test_sig(&caret, w, h)));

        let mut checkbox = base.clone();
        fill(&mut checkbox, w, (600, 300, 24, 24), 120);
        assert!(sig_changed(&a, &test_sig(&checkbox, w, h)));

        let mut square = base;
        fill(&mut square, w, (900, 600, 24, 24), 125);
        assert!(sig_changed(&a, &test_sig(&square, w, h)));
    }

    #[test]
    fn patch_ignores_caret_and_detects_focus_ring() {
        let rect = Rect::new(0, 0, 128, 128);
        let base = LocalPatch { rect, w: 64, h: 64, luma: vec![40; 64 * 64] };

        let mut caret = base.clone();
        for y in 10..19 {
            caret.luma[y * 64 + 10] = 255;
        }
        assert!(!patch_changed(&base, &caret));

        // 200% DPI tall 2-column vertical caret: 40 sampled px, but narrow horizontal span.
        let mut tall_caret = base.clone();
        for y in 10..30 {
            tall_caret.luma[y * 64 + 10] = 255;
            tall_caret.luma[y * 64 + 11] = 255;
        }
        assert!(!patch_changed(&base, &tall_caret));

        let mut checkmark = base.clone();
        for x in 10..26 {
            checkmark.luma[30 * 64 + x] = 255;
        }
        assert!(patch_changed(&base, &checkmark));

        let mut focus = base.clone();
        for y in 20..30 {
            for x in 20..30 {
                focus.luma[y * 64 + x] = 255;
            }
        }
        assert!(patch_changed(&base, &focus));

        let mut mismatched = focus;
        mismatched.rect.x = 1;
        assert!(!patch_changed(&base, &mismatched));
    }

    #[test]
    fn grid_and_badge_stay_in_bounds() {
        let (w, h) = (64, 32);
        let rect = Rect::new(0, 0, w, h);
        let mut img = canvas(w, h, 40);
        draw_grid(&mut img, w, h, rect, rect);
        draw_badge(&mut img, w, h, 0, 0, "1");
        draw_badge(&mut img, w, h, w as i32 - 1, h as i32 - 1, "27");
        draw_badge(&mut img, w, h, -20, -20, "3");
        draw_badge(&mut img, w, h, w as i32 + 10, h as i32 + 10, "4");
        assert!(img.as_chunks::<4>().0.iter().any(|px| px[..3] == [20, 91, 255]));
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

    #[test]
    fn something_small_that_moves_does_not_hold_a_new_window() {
        let quiet = |moving: usize| {
            let frame = std::cell::Cell::new(0u16);
            let sample = || {
                frame.set(frame.get() ^ 800);
                let mut cells = vec![0; SIG_COLS * SIG_ROWS];
                cells[..moving].fill(frame.get());
                Some(cells)
            };
            let start = Instant::now();
            let end = start + Duration::from_millis(300);
            wait_foreground_quiet(sample().unwrap(), &sample, start, end, Duration::from_millis(25), &|| false)
        };
        assert_eq!(quiet(10), Some(true));
        assert_eq!(quiet(SIG_COLS * 4), None, "a window still being drawn");
    }
}
