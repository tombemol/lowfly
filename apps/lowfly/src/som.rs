use std::cell::RefCell;

use cosmic_text::{
    Align, Attrs, Buffer, Color, FontSystem, Metrics, Shaping, SwashCache, Weight, Wrap,
};
use image::RgbaImage;
use tiny_skia::{Paint, Pixmap, Transform};

use crate::desktop::Rect;

/// Default and upper limit for numbered visual marks.
pub const DEFAULT_MAX_ELEMENTS: usize = 120;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SomElement {
    pub id: u32,
    pub uia_key: String,
    pub role: String,
    pub name: String,
    pub bounds: Rect,
    pub interactive: bool,
    pub enabled: bool,
    pub focused: bool,
    pub editable: Option<bool>,
}

/// Return visible, enabled interactive elements in reading order.
///
/// Pass `None` for the default limit, or a number/`Some(number)` for a lower
/// limit. Marks are always capped at 120. The input geometry is preserved.
pub fn filter_and_number(
    elements: &[SomElement],
    capture_bounds: Rect,
    max_elements: impl Into<Option<usize>>,
) -> Vec<SomElement> {
    let limit = max_elements
        .into()
        .unwrap_or(DEFAULT_MAX_ELEMENTS)
        .min(DEFAULT_MAX_ELEMENTS);
    if limit == 0 {
        return Vec::new();
    }
    let mut visible: Vec<_> = elements
        .iter()
        .filter_map(|source| {
            let mut element = source.clone();
            let is_ocr = normalize_ocr_element(&mut element);
            if is_ocr && (element.bounds.width < 10 || element.bounds.height < 8) {
                return None;
            }
            (element.interactive
                && element.enabled
                && intersection(element.bounds, capture_bounds).is_some())
            .then_some(element)
        })
        .collect();
    visible.sort_by_key(|element| (element.bounds.y, element.bounds.x));
    visible
        .into_iter()
        .take(limit)
        .enumerate()
        .map(|(index, mut element)| {
            element.id = index as u32 + 1;
            element
        })
        .collect()
}

/// Convert the OCR automation id embedded in the raw UIA key into its public
/// SoM identity and role. The desktop UIA adapter prefixes automation ids with
/// the process id and appends its usual control geometry fields.
fn normalize_ocr_element(element: &mut SomElement) -> bool {
    let automation_id = if element.uia_key.starts_with("ocr:") {
        element.uia_key.as_str()
    } else {
        let Some((process_id, tail)) = element.uia_key.split_once(':') else {
            return false;
        };
        if process_id.parse::<u32>().is_err() {
            return false;
        }
        tail
    };
    let Some(index_and_label) = automation_id.strip_prefix("ocr:") else {
        return false;
    };
    let Some((index, _)) = index_and_label.split_once(':') else {
        return false;
    };
    let Ok(index) = index.parse::<u32>() else {
        return false;
    };
    let Some((label, normalized)) = crate::ocr::normalize_ocr_label(&element.name) else {
        return false;
    };
    element.uia_key = format!("ocr:{index}:{normalized}");
    element.role = "ocr_text".into();
    element.name = label;
    element.interactive = true;
    element.enabled = true;
    true
}

// Rectangles use half-open physical-pixel bounds. Intermediate values are
// widened so off-screen rectangles and monitors crossing zero cannot overflow.
fn intersection(a: Rect, b: Rect) -> Option<Rect> {
    let left = i64::from(a.x).max(i64::from(b.x));
    let top = i64::from(a.y).max(i64::from(b.y));
    let right = (i64::from(a.x) + i64::from(a.width))
        .min(i64::from(b.x) + i64::from(b.width))
        .min(i64::from(i32::MAX) + 1);
    let bottom = (i64::from(a.y) + i64::from(a.height))
        .min(i64::from(b.y) + i64::from(b.height))
        .min(i64::from(i32::MAX) + 1);
    if right <= left || bottom <= top {
        return None;
    }
    Some(Rect {
        x: i32::try_from(left).ok()?,
        y: i32::try_from(top).ok()?,
        width: u32::try_from(right - left).ok()?,
        height: u32::try_from(bottom - top).ok()?,
    })
}

thread_local! {
    // Loading system fonts can be expensive; keep shaping and raster caches
    // local to the rendering thread, where they need no synchronization.
    static TEXT_CACHE: RefCell<(FontSystem, SwashCache)> =
        RefCell::new((FontSystem::new(), SwashCache::new()));
}

#[derive(Clone, Copy)]
struct PixelRect {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
}

/// Draw marks on a copy, mapping physical desktop bounds to the frame pixels.
///
/// The frame may be downscaled from its capture bounds. Badge dimensions
/// grow with large frames so they remain legible after resizing to 768 pixels.
pub fn annotate_frame(
    frame: &RgbaImage,
    capture_bounds: Rect,
    elements: &[SomElement],
) -> RgbaImage {
    let mut result = frame.clone();
    if frame.width() == 0 || frame.height() == 0 {
        return result;
    }
    let visible: Vec<_> = elements
        .iter()
        .filter_map(|element| {
            frame_rect(element.bounds, capture_bounds, frame.dimensions())
                .map(|bounds| (element.id, bounds))
        })
        .collect();
    if visible.is_empty() {
        return result;
    }
    let Some(mut overlay) = Pixmap::new(frame.width(), frame.height()) else {
        return result;
    };
    let scale = (frame.width().max(frame.height()) as f32 / 768.0).max(1.0);
    let edge = (4.0 * scale).round().max(1.0) as u32;
    let inner_edge = (2.0 * scale).round().max(1.0) as u32;
    for &(_, bounds) in &visible {
        outline(&mut overlay, bounds, edge, [0, 0, 0, 255]);
        if let Some(inner) = inset(bounds, inner_edge) {
            outline(&mut overlay, inner, inner_edge, [255, 255, 255, 255]);
        }
    }

    let mut used_badges = Vec::with_capacity(visible.len());
    TEXT_CACHE.with(|text_cache| {
        let (fonts, cache) = &mut *text_cache.borrow_mut();
        for &(id, bounds) in &visible {
            let text = id.to_string();
            let width = ((12.0 + 9.0 * text.len() as f32) * scale)
                .round()
                .max(24.0 * scale) as u32;
            let height = (24.0 * scale).round().max(1.0) as u32;
            let badge = place_badge(bounds, (width, height), frame.dimensions(), &used_badges);
            used_badges.push(badge);
            fill(&mut overlay, badge, [255, 255, 255, 255]);
            if let Some(inner) = inset(badge, (2.0 * scale).round().max(1.0) as u32) {
                fill(&mut overlay, inner, [0, 0, 0, 255]);
                draw_number(&mut overlay, inner, &text, scale, fonts, cache);
            }
        }
    });

    // tiny-skia stores premultiplied colors; image::RgbaImage stores straight
    // colors. Compose only changed pixels, preserving untouched RGBA bytes.
    for (dst, src) in result.pixels_mut().zip(overlay.pixels()) {
        let alpha = u32::from(src.alpha());
        if alpha == 0 {
            continue;
        }
        let dst_alpha = u32::from(dst[3]);
        let out_alpha = alpha + (dst_alpha * (255 - alpha) + 127) / 255;
        for (channel, source) in dst.0[..3]
            .iter_mut()
            .zip([src.red(), src.green(), src.blue()])
        {
            let numerator =
                u32::from(source) * 255 * 255 + u32::from(*channel) * dst_alpha * (255 - alpha);
            let denominator = out_alpha * 255;
            *channel = ((numerator + denominator / 2) / denominator).min(255) as u8;
        }
        dst[3] = out_alpha as u8;
    }
    result
}

fn frame_rect(bounds: Rect, capture: Rect, frame: (u32, u32)) -> Option<PixelRect> {
    let clipped = intersection(bounds, capture)?;
    let project = |start: i32, length: u32, origin: i32, span: u32, pixels: u32| {
        let offset = (i64::from(start) - i64::from(origin)) as u64;
        let start = offset * u64::from(pixels) / u64::from(span);
        let end = ((offset + u64::from(length)) * u64::from(pixels)).div_ceil(u64::from(span));
        (
            start.min(u64::from(pixels)) as u32,
            end.min(u64::from(pixels)) as u32,
        )
    };
    let (left, right) = project(clipped.x, clipped.width, capture.x, capture.width, frame.0);
    let (top, bottom) = project(
        clipped.y,
        clipped.height,
        capture.y,
        capture.height,
        frame.1,
    );
    if right <= left || bottom <= top {
        return None;
    }
    Some(PixelRect {
        x: left,
        y: top,
        width: right - left,
        height: bottom - top,
    })
}

fn inset(rect: PixelRect, amount: u32) -> Option<PixelRect> {
    let width = rect.width.checked_sub(amount.checked_mul(2)?)?;
    let height = rect.height.checked_sub(amount.checked_mul(2)?)?;
    (width > 0 && height > 0).then_some(PixelRect {
        x: rect.x + amount,
        y: rect.y + amount,
        width,
        height,
    })
}

fn fill(pixmap: &mut Pixmap, rect: PixelRect, color: [u8; 4]) {
    let Some(shape) = tiny_skia::Rect::from_xywh(
        rect.x as f32,
        rect.y as f32,
        rect.width as f32,
        rect.height as f32,
    ) else {
        return;
    };
    let mut paint = Paint {
        anti_alias: false,
        ..Paint::default()
    };
    paint.set_color_rgba8(color[0], color[1], color[2], color[3]);
    pixmap.fill_rect(shape, &paint, Transform::identity(), None);
}

fn outline(pixmap: &mut Pixmap, rect: PixelRect, thickness: u32, color: [u8; 4]) {
    let t = thickness.min(rect.width).min(rect.height);
    fill(pixmap, PixelRect { height: t, ..rect }, color);
    fill(
        pixmap,
        PixelRect {
            y: rect.y + rect.height - t,
            height: t,
            ..rect
        },
        color,
    );
    fill(pixmap, PixelRect { width: t, ..rect }, color);
    fill(
        pixmap,
        PixelRect {
            x: rect.x + rect.width - t,
            width: t,
            ..rect
        },
        color,
    );
}

fn overlaps(a: PixelRect, b: PixelRect) -> bool {
    a.x < b.x + b.width && b.x < a.x + a.width && a.y < b.y + b.height && b.y < a.y + a.height
}

fn place_badge(
    bounds: PixelRect,
    size: (u32, u32),
    frame: (u32, u32),
    used: &[PixelRect],
) -> PixelRect {
    let width = size.0.min(frame.0);
    let height = size.1.min(frame.1);
    let max_x = frame.0 - width;
    let max_y = frame.1 - height;
    let x = bounds.x.min(max_x);
    let y = bounds.y.min(max_y);
    let above = bounds.y.saturating_sub(height).min(max_y);
    let below = bounds.y.saturating_add(bounds.height).min(max_y);
    let right = bounds.x.saturating_add(bounds.width).min(max_x);
    let left = bounds.x.saturating_sub(width).min(max_x);
    let candidates = [(x, above), (x, y), (x, below), (right, y), (left, y)];
    for (x, y) in candidates {
        let candidate = PixelRect {
            x,
            y,
            width,
            height,
        };
        if used.iter().all(|&other| !overlaps(candidate, other)) {
            return candidate;
        }
    }
    // If nearby marks are crowded, find another visible slot rather than
    // silently painting one number over another.
    for y in (0..=max_y).step_by(height as usize) {
        for x in (0..=max_x).step_by(width as usize) {
            let candidate = PixelRect {
                x,
                y,
                width,
                height,
            };
            if used.iter().all(|&other| !overlaps(candidate, other)) {
                return candidate;
            }
        }
    }
    PixelRect {
        x,
        y: above,
        width,
        height,
    }
}

fn draw_number(
    pixmap: &mut Pixmap,
    bounds: PixelRect,
    text: &str,
    scale: f32,
    fonts: &mut FontSystem,
    cache: &mut SwashCache,
) {
    if !fonts.db().is_empty() && bounds.height >= 3 && bounds.width >= 3 {
        let size = (16.0 * scale).min(bounds.height as f32 * 0.85);
        let mut buffer = Buffer::new_empty(Metrics::new(size, bounds.height as f32));
        buffer.set_size(Some(bounds.width as f32), Some(bounds.height as f32));
        buffer.set_wrap(Wrap::None);
        buffer.set_text(
            text,
            &Attrs::new().weight(Weight::BOLD),
            Shaping::Advanced,
            Some(Align::Center),
        );
        buffer.shape_until_scroll(fonts, false);
        let glyphs: Vec<_> = buffer
            .layout_runs()
            .flat_map(|run| run.glyphs.iter())
            .collect();
        if glyphs.len() == text.len() && glyphs.iter().all(|glyph| glyph.glyph_id != 0) {
            let stride = pixmap.width() as usize;
            let pixels = pixmap.data_mut();
            let mut drawn = false;
            buffer.draw(
                fonts,
                cache,
                Color::rgb(255, 255, 255),
                |x, y, w, h, color| {
                    for py in y..y + h as i32 {
                        for px in x..x + w as i32 {
                            if px < 0
                                || py < 0
                                || px as u32 >= bounds.width
                                || py as u32 >= bounds.height
                            {
                                continue;
                            }
                            let index = 4
                                * ((bounds.y as usize + py as usize) * stride
                                    + bounds.x as usize
                                    + px as usize);
                            let alpha = u32::from(color.a());
                            if alpha == 0 {
                                continue;
                            }
                            for channel in &mut pixels[index..index + 3] {
                                *channel =
                                    ((255 * alpha + u32::from(*channel) * (255 - alpha) + 127)
                                        / 255) as u8;
                            }
                            drawn = true;
                        }
                    }
                },
            );
            if drawn {
                return;
            }
        }
    }
    draw_fallback_number(pixmap, bounds, text);
}

fn draw_fallback_number(pixmap: &mut Pixmap, bounds: PixelRect, text: &str) {
    const DIGITS: [[u8; 7]; 10] = [
        [14, 17, 19, 21, 25, 17, 14],
        [4, 12, 4, 4, 4, 4, 14],
        [14, 17, 1, 2, 4, 8, 31],
        [30, 1, 1, 14, 1, 1, 30],
        [2, 6, 10, 18, 31, 2, 2],
        [31, 16, 16, 30, 1, 1, 30],
        [14, 16, 16, 30, 17, 17, 14],
        [31, 1, 2, 4, 8, 8, 8],
        [14, 17, 17, 14, 17, 17, 14],
        [14, 17, 17, 15, 1, 1, 14],
    ];
    let columns = (text.len() as u32).saturating_mul(6).saturating_sub(1);
    if columns == 0 {
        return;
    }
    let cell = (bounds.width / columns).min(bounds.height / 7);
    if cell == 0 {
        return;
    }
    let left = bounds.x + (bounds.width - columns * cell) / 2;
    let top = bounds.y + (bounds.height - 7 * cell) / 2;
    for (index, digit) in text.bytes().enumerate() {
        let Some(pattern) = digit.checked_sub(b'0').and_then(|n| DIGITS.get(n as usize)) else {
            continue;
        };
        for (row, &bits) in pattern.iter().enumerate() {
            for column in 0..5 {
                if bits & (1 << (4 - column)) != 0 {
                    fill(
                        pixmap,
                        PixelRect {
                            x: left + (index as u32 * 6 + column) * cell,
                            y: top + row as u32 * cell,
                            width: cell,
                            height: cell,
                        },
                        [255, 255, 255, 255],
                    );
                }
            }
        }
    }
}

/// Format complete entries within a Unicode-character budget.
///
/// Names are escaped and limited to 48 displayed characters including an
/// ellipsis when shortened. An entry that does not fit is omitted entirely.
pub fn format_compact_ui_list(elements: &[SomElement], max_chars: usize) -> String {
    let mut result = String::new();
    let mut used = 0;
    for element in elements {
        let role: String = element
            .role
            .chars()
            .map(|ch| {
                if ch.is_control() || ch == '|' {
                    ' '
                } else {
                    ch
                }
            })
            .collect();
        let name = compact_name(&element.name);
        let mut flags = Vec::new();
        if element.focused {
            flags.push("focused");
        }
        match element.editable {
            Some(true) => flags.push("editable"),
            Some(false) => flags.push("not editable"),
            None => {}
        }
        let state = if flags.is_empty() {
            String::new()
        } else {
            format!(" ({})", flags.join(", "))
        };
        let item = format!("[{}] {} \"{}\"{}", element.id, role, name, state);
        let separator = if result.is_empty() { "" } else { " | " };
        let item_chars = separator.chars().count() + item.chars().count();
        if item_chars > max_chars.saturating_sub(used) {
            break;
        }
        result.push_str(separator);
        result.push_str(&item);
        used += item_chars;
    }
    result
}

fn compact_name(name: &str) -> String {
    let escaped_len = |ch| if ch == '"' || ch == '\\' { 2 } else { 1 };
    let truncated = name
        .chars()
        .map(escaped_len)
        .scan(0, |total, count| {
            *total += count;
            Some(*total)
        })
        .any(|count| count > 48);
    let limit = if truncated { 47 } else { 48 };
    let mut result = String::new();
    let mut used = 0;
    for ch in name.chars() {
        let count = escaped_len(ch);
        if used + count > limit {
            break;
        }
        if ch == '"' || ch == '\\' {
            result.push('\\');
        }
        result.push(if ch.is_control() { ' ' } else { ch });
        used += count;
    }
    if truncated {
        result.push('…');
    }
    result
}

/// Resolve an ID to the center and physical bounds of its visible intersection.
pub fn resolve_center(
    elements: &[SomElement],
    element_id: u32,
    capture_bounds: Rect,
) -> Option<(i32, i32, Rect)> {
    let element = elements.iter().find(|element| element.id == element_id)?;
    let bounds = intersection(element.bounds, capture_bounds)?;
    let x = i64::from(bounds.x) + i64::from(bounds.width / 2);
    let y = i64::from(bounds.y) + i64::from(bounds.height / 2);
    Some((i32::try_from(x).ok()?, i32::try_from(y).ok()?, bounds))
}
