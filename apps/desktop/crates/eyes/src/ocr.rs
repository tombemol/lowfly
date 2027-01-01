//! Windows.Media.Ocr on a native-resolution crop of the desktop. Pixels never leave memory.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use windows::Graphics::Imaging::{BitmapAlphaMode, BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Storage::Streams::DataWriter;

use crate::capture::{resize_bgra, with_grab};
use crate::{Elem, Rect, Source};

thread_local! {
    static ENGINE: RefCell<Option<Option<OcrEngine>>> = const { RefCell::new(None) };
}

fn engine() -> Option<OcrEngine> {
    ENGINE.with(|cell| {
        let mut slot = cell.borrow_mut();
        slot.get_or_insert_with(|| {
            OcrEngine::TryCreateFromUserProfileLanguages().ok().or_else(|| {
                let languages = OcrEngine::AvailableRecognizerLanguages().ok()?;
                (0..languages.Size().ok()?)
                    .filter_map(|i| languages.GetAt(i).ok())
                    .find_map(|language| OcrEngine::TryCreateFromLanguage(&language).ok())
            })
        })
        .clone()
    })
}

pub(crate) fn clear_thread() {
    ENGINE.with(|cell| {
        *cell.borrow_mut() = None;
    });
}

/// Recognises the text inside `rect` (physical pixels). `zoom` > 1 upscales first, for tiny text.
/// Returns one element per line, with its words, mapped back to physical pixels.
pub(crate) fn recognize(rect: Rect, zoom: f32, deadline: Instant, cancel: &AtomicBool) -> Vec<Elem> {
    recognize_with_pixels(rect, None, zoom, deadline, cancel)
}

/// Same as `recognize`, optionally reusing pre-grabbed BGRA bytes matching `rect` to avoid a second screen grab.
pub(crate) fn recognize_with_pixels(
    rect: Rect,
    pixels: Option<(&[u8], u32, u32)>,
    zoom: f32,
    deadline: Instant,
    cancel: &AtomicBool,
) -> Vec<Elem> {
    run(rect, pixels, zoom, deadline, cancel).unwrap_or_default()
}

fn run(
    rect: Rect,
    pixels: Option<(&[u8], u32, u32)>,
    zoom: f32,
    deadline: Instant,
    cancel: &AtomicBool,
) -> Option<Vec<Elem>> {
    if Instant::now() >= deadline || cancel.load(Ordering::Relaxed) {
        return None;
    }
    let engine = engine()?;
    let limit = OcrEngine::MaxImageDimension().unwrap_or(10000).max(1000);
    let mut zoom = zoom.max(1.0);
    if (rect.width.max(rect.height) as f32 * zoom) as u32 > limit {
        zoom = 1.0;
    }
    let (w, h) = ((rect.width as f32 * zoom) as u32, (rect.height as f32 * zoom) as u32);
    if w < 8 || h < 8 || w > limit || h > limit {
        return None;
    }
    let writer = DataWriter::new().ok()?;
    let write_pixels = |px: &[u8], pw: u32, ph: u32| -> Option<()> {
        if zoom > 1.0 {
            let big = resize_bgra(px, pw, ph, w, h, true).ok()?;
            writer.WriteBytes(&big).ok()
        } else {
            writer.WriteBytes(px).ok()
        }
    };
    if let Some((px, pw, ph)) = pixels {
        let needed = (pw as usize).checked_mul(ph as usize)?.checked_mul(4)?;
        if pw != rect.width || ph != rect.height || px.len() < needed {
            return None;
        }
        write_pixels(&px[..needed], pw, ph)?;
    } else {
        if Instant::now() >= deadline || cancel.load(Ordering::Relaxed) {
            return None;
        }
        with_grab(rect, write_pixels).ok()??;
    }
    let buffer = writer.DetachBuffer().ok()?;
    let bitmap = SoftwareBitmap::CreateCopyWithAlphaFromBuffer(
        &buffer,
        BitmapPixelFormat::Bgra8,
        w as i32,
        h as i32,
        BitmapAlphaMode::Ignore,
    )
    .ok()?;
    let operation = engine.RecognizeAsync(&bitmap).ok()?;
    let result = loop {
        let status = operation.Status().ok()?.0;
        if status == 1 {
            break operation.GetResults().ok()?;
        }
        if status != 0 || Instant::now() >= deadline || cancel.load(Ordering::Relaxed) {
            let _ = operation.Cancel();
            return None;
        }
        std::thread::sleep(Duration::from_millis(2));
    };
    let map = |r: windows::Foundation::Rect| -> Option<Rect> {
        let x = rect.x + (r.X / zoom).floor() as i32;
        let y = rect.y + (r.Y / zoom).floor() as i32;
        let (bw, bh) = ((r.Width / zoom).ceil() as u32, (r.Height / zoom).ceil() as u32);
        (bw > 0 && bh > 0).then(|| Rect::new(x, y, bw, bh))
    };
    let mut out = Vec::new();
    let lines = result.Lines().ok()?;
    for li in 0..lines.Size().ok()? {
        let Ok(line) = lines.GetAt(li) else { continue };
        let Ok(words) = line.Words() else { continue };
        let mut parts: Vec<(String, Rect)> = Vec::new();
        for wi in 0..words.Size().unwrap_or(0) {
            if let Ok(word) = words.GetAt(wi)
                && let (Ok(text), Ok(bounds)) = (word.Text(), word.BoundingRect())
                && let Some(r) = map(bounds)
            {
                parts.push((text.to_string(), r));
            }
        }
        // A line can span unrelated columns: split where the gap is much wider than the text is tall.
        let mut group: Vec<(String, Rect)> = Vec::new();
        let flush = |group: &mut Vec<(String, Rect)>, out: &mut Vec<Elem>| {
            if group.is_empty() {
                return;
            }
            let rect = group.iter().skip(1).fold(group[0].1, |acc, (_, r)| acc.union(r));
            let name = group.iter().map(|(t, _)| t.as_str()).collect::<Vec<_>>().join(" ");
            out.push(Elem {
                name,
                automation_id: String::new(),
                role: "text",
                rect,
                source: Source::Ocr,
                enabled: true,
                offscreen: false,
                editable: false,
                password: false,
                can_invoke: false,
                can_toggle: false,
                can_scroll: false,
                can_value: false,
                toggle_state: None,
                scroll_v_percent: None,
                value: None,
                words: std::mem::take(group),
            });
        };
        for part in parts {
            if let Some((_, last)) = group.last()
                && part.1.x - last.right() > (last.height as i32 * 2).max(24)
            {
                flush(&mut group, &mut out);
            }
            group.push(part);
        }
        flush(&mut group, &mut out);
    }
    Some(out)
}
