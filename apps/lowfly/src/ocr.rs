use image::RgbaImage;

use crate::desktop::{Rect, UiElement};

const OCR_BUTTON_CONTROL_TYPE: i32 = 50000;
const MIN_LABEL_CHARS: usize = 2;
const MAX_LABEL_CHARS: usize = 40;
const MIN_LABEL_WIDTH: u32 = 12;
const MAX_LABEL_WIDTH: u32 = 500;
const MIN_LABEL_HEIGHT: u32 = 8;
const MAX_LABEL_HEIGHT: u32 = 80;
const MAX_OCR_ELEMENTS: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq)]
struct TextCandidate {
    label: String,
    bounds: Rect,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct AcceptedCandidate {
    label: String,
    normalized: String,
    bounds: Rect,
}

/// Augments sparse UI Automation element lists with locally recognized visible
/// controls on platforms that support on-device OCR.
pub fn augment_elements(
    frame: &RgbaImage,
    bounds: Rect,
    focus_bounds: Option<Rect>,
    mut existing: Vec<UiElement>,
) -> Vec<UiElement> {
    let Some(region) = focus_bounds
        .and_then(|focus| intersect(bounds, focus))
        .or_else(|| focus_bounds.is_none().then_some(bounds))
    else {
        return existing;
    };
    if !should_run_ocr(&existing, Some(region)) {
        return existing;
    }

    #[cfg(target_os = "windows")]
    {
        let Some(candidates) = windows_ocr::recognize(frame, bounds, region) else {
            return existing;
        };
        let accepted = filter_candidates(frame, bounds, region, &existing, candidates);
        for (index, candidate) in accepted.into_iter().enumerate() {
            let automation_id = format!("ocr:{}:{}", index + 1, candidate.normalized);
            existing.push(UiElement {
                name: Some(candidate.label),
                automation_id: Some(automation_id),
                class_name: Some("ocr_text".into()),
                control_type: Some(OCR_BUTTON_CONTROL_TYPE),
                bounds: Some(candidate.bounds),
                frame_bounds: frame_rect(candidate.bounds, bounds, frame.dimensions())
                    .and_then(PixelRect::as_rect),
                is_enabled: Some(true),
                is_password: Some(false),
                is_offscreen: Some(false),
                ..UiElement::default()
            });
        }
    }

    #[cfg(not(target_os = "windows"))]
    {
        let _ = (frame, bounds, region);
    }

    existing
}

/// Normalize a visible label into display text and a stable key component.
///
/// Kept cross-platform so OCR filtering and SoM key conversion use identical
/// rules and can be covered by ordinary unit tests.
pub(crate) fn normalize_ocr_label(label: &str) -> Option<(String, String)> {
    let trimmed = label
        .split_whitespace()
        .filter(|part| !part.chars().all(char::is_control))
        .collect::<Vec<_>>()
        .join(" ");
    let trimmed = trimmed.trim();
    let char_count = trimmed.chars().count();
    if !(MIN_LABEL_CHARS..=MAX_LABEL_CHARS).contains(&char_count)
        || !trimmed.chars().any(char::is_alphanumeric)
    {
        return None;
    }

    let mut normalized = String::new();
    let mut separator = false;
    for ch in trimmed.chars().flat_map(char::to_lowercase) {
        if ch.is_alphanumeric() {
            if separator && !normalized.is_empty() {
                normalized.push('-');
            }
            normalized.push(ch);
            separator = false;
        } else if ch == '_' || ch == '-' {
            if !normalized.is_empty() {
                separator = true;
            }
        } else if ch.is_whitespace() || ch.is_ascii_punctuation() {
            if !normalized.is_empty() {
                separator = true;
            }
        } else if !normalized.is_empty() {
            separator = true;
        }
    }
    if normalized.is_empty() {
        return None;
    }
    Some((trimmed.to_owned(), normalized))
}

fn should_run_ocr(existing: &[UiElement], focus_bounds: Option<Rect>) -> bool {
    let mut count = 0;
    count_non_container_controls(existing, focus_bounds, &mut count);
    count < 4
}

fn count_non_container_controls(
    elements: &[UiElement],
    focus_bounds: Option<Rect>,
    count: &mut usize,
) {
    for element in elements {
        if element.is_offscreen != Some(true)
            && element
                .control_type
                .is_some_and(is_interactive_leaf_control)
            && element.bounds.is_some_and(|bounds| {
                focus_bounds.is_none_or(|focus| intersect(bounds, focus).is_some())
            })
        {
            *count += 1;
        }
        count_non_container_controls(&element.children, focus_bounds, count);
    }
}

fn is_interactive_leaf_control(control_type: i32) -> bool {
    matches!(
        control_type,
        50000 // button
            | 50002 // checkbox
            | 50003 // combobox
            | 50004 // edit
            | 50005 // hyperlink
            | 50008 // list item
            | 50011 // menu item
            | 50013 // radio button
            | 50015 // slider
            | 50016 // spinner
            | 50019 // tab item
            | 50024 // tree item
            | 50029 // data item
            | 50031 // split button
            | 50035 // header item
    )
}

fn filter_candidates(
    frame: &RgbaImage,
    capture_bounds: Rect,
    clip_bounds: Rect,
    existing: &[UiElement],
    candidates: Vec<TextCandidate>,
) -> Vec<AcceptedCandidate> {
    let Some(clip_bounds) = intersect(capture_bounds, clip_bounds) else {
        return Vec::new();
    };
    let mut existing_rects = Vec::new();
    collect_bounds(existing, &mut existing_rects);

    let mut candidates: Vec<_> = candidates
        .into_iter()
        .filter_map(|candidate| {
            let (label, normalized) = normalize_ocr_label(&candidate.label)?;
            if candidate.bounds.width < MIN_LABEL_WIDTH
                || candidate.bounds.width > MAX_LABEL_WIDTH
                || candidate.bounds.height < MIN_LABEL_HEIGHT
                || candidate.bounds.height > MAX_LABEL_HEIGHT
            {
                return None;
            }
            let clipped = intersect(candidate.bounds, clip_bounds)?;
            if clipped.width < MIN_LABEL_WIDTH
                || clipped.width > MAX_LABEL_WIDTH
                || clipped.height < MIN_LABEL_HEIGHT
                || clipped.height > MAX_LABEL_HEIGHT
                || is_solid_redaction(frame, capture_bounds, clipped)
                || existing_rects
                    .iter()
                    .any(|&other| heavily_overlaps(clipped, other))
            {
                return None;
            }
            Some(AcceptedCandidate {
                label,
                normalized,
                bounds: clipped,
            })
        })
        .collect();

    // Top-of-window labels are usually navigation and toolbar targets. Stable
    // top-to-bottom, left-to-right ordering also makes the generated keys
    // deterministic between observations.
    candidates.sort_by_key(|candidate| (candidate.bounds.y, candidate.bounds.x));
    let mut accepted: Vec<AcceptedCandidate> = Vec::with_capacity(MAX_OCR_ELEMENTS);
    for candidate in candidates {
        if accepted
            .iter()
            .any(|other| heavily_overlaps(candidate.bounds, other.bounds))
        {
            continue;
        }
        accepted.push(candidate);
        if accepted.len() == MAX_OCR_ELEMENTS {
            break;
        }
    }
    accepted
}

fn collect_bounds(elements: &[UiElement], output: &mut Vec<Rect>) {
    for element in elements {
        if let Some(bounds) = element.bounds {
            output.push(bounds);
        }
        collect_bounds(&element.children, output);
    }
}

fn heavily_overlaps(a: Rect, b: Rect) -> bool {
    let Some(overlap) = intersect(a, b) else {
        return false;
    };
    let overlap_area = u64::from(overlap.width) * u64::from(overlap.height);
    let area_a = u64::from(a.width) * u64::from(a.height);
    let area_b = u64::from(b.width) * u64::from(b.height);
    if area_a == 0 || area_b == 0 {
        return false;
    }
    let union_area = area_a.saturating_add(area_b).saturating_sub(overlap_area);
    if union_area == 0 {
        return false;
    }
    let smaller_area = area_a.min(area_b);
    let larger_area = area_a.max(area_b);
    overlap_area.saturating_mul(2) > union_area
        || (larger_area <= smaller_area.saturating_mul(4)
            && overlap_area.saturating_mul(2) > smaller_area)
}

fn is_solid_redaction(frame: &RgbaImage, capture_bounds: Rect, candidate: Rect) -> bool {
    let Some(pixels) = frame_rect(candidate, capture_bounds, frame.dimensions()) else {
        return true;
    };
    for y in pixels.y..pixels.y + pixels.height {
        for x in pixels.x..pixels.x + pixels.width {
            if frame.get_pixel(x, y).0 != [0, 0, 0, 255] {
                return false;
            }
        }
    }
    true
}

fn intersect(a: Rect, b: Rect) -> Option<Rect> {
    let left = i64::from(a.x).max(i64::from(b.x));
    let top = i64::from(a.y).max(i64::from(b.y));
    let right = (i64::from(a.x) + i64::from(a.width)).min(i64::from(b.x) + i64::from(b.width));
    let bottom = (i64::from(a.y) + i64::from(a.height)).min(i64::from(b.y) + i64::from(b.height));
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PixelRect {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
}

fn frame_rect(bounds: Rect, capture: Rect, frame: (u32, u32)) -> Option<PixelRect> {
    if capture.width == 0 || capture.height == 0 || frame.0 == 0 || frame.1 == 0 {
        return None;
    }
    let clipped = intersect(bounds, capture)?;
    let project = |start: i32, length: u32, origin: i32, span: u32, pixels: u32| {
        let offset = u64::try_from(i64::from(start) - i64::from(origin)).ok()?;
        let end_offset = offset.checked_add(u64::from(length))?;
        let scale = |value: u64, round_up: bool| {
            let product = value.checked_mul(u64::from(pixels))?;
            let result = if round_up {
                product.div_ceil(u64::from(span))
            } else {
                product / u64::from(span)
            };
            Some(result.min(u64::from(pixels)) as u32)
        };
        Some((scale(offset, false)?, scale(end_offset, true)?))
    };
    let (left, right) = project(clipped.x, clipped.width, capture.x, capture.width, frame.0)?;
    let (top, bottom) = project(
        clipped.y,
        clipped.height,
        capture.y,
        capture.height,
        frame.1,
    )?;
    (right > left && bottom > top).then_some(PixelRect {
        x: left,
        y: top,
        width: right - left,
        height: bottom - top,
    })
}

impl PixelRect {
    fn to_desktop(self, capture: Rect, frame: (u32, u32)) -> Option<Rect> {
        let edge = |start: u32, length: u32, origin: i32, span: u32, pixels: u32| {
            if pixels == 0 || span == 0 {
                return None;
            }
            let start_px = u64::from(start);
            let end_px = start_px.checked_add(u64::from(length))?;
            let start_offset = start_px.checked_mul(u64::from(span))? / u64::from(pixels);
            let end_offset = end_px
                .checked_mul(u64::from(span))?
                .div_ceil(u64::from(pixels));
            let left = i64::from(origin) + i64::try_from(start_offset).ok()?;
            let right = i64::from(origin) + i64::try_from(end_offset).ok()?;
            Some((i32::try_from(left).ok()?, u32::try_from(right - left).ok()?))
        };
        let (x, width) = edge(self.x, self.width, capture.x, capture.width, frame.0)?;
        let (y, height) = edge(self.y, self.height, capture.y, capture.height, frame.1)?;
        Some(Rect {
            x,
            y,
            width,
            height,
        })
    }

    fn as_rect(self) -> Option<Rect> {
        Some(Rect {
            x: i32::try_from(self.x).ok()?,
            y: i32::try_from(self.y).ok()?,
            width: self.width,
            height: self.height,
        })
    }
}

#[cfg(target_os = "windows")]
mod windows_ocr {
    use std::{
        thread,
        time::{Duration, Instant},
    };

    use image::RgbaImage;
    use windows::{
        Graphics::Imaging::{BitmapAlphaMode, BitmapPixelFormat, SoftwareBitmap},
        Media::Ocr::{OcrEngine, OcrLine},
        Storage::Streams::DataWriter,
    };

    use super::{PixelRect, TextCandidate, frame_rect, intersect};
    use crate::desktop::Rect;

    const OCR_TIMEOUT: Duration = Duration::from_millis(200);

    pub(super) fn recognize(
        frame: &RgbaImage,
        capture_bounds: Rect,
        region: Rect,
    ) -> Option<Vec<TextCandidate>> {
        if frame.width() == 0 || frame.height() == 0 {
            return None;
        }
        let crop_pixels = frame_rect(region, capture_bounds, frame.dimensions())?;
        let crop_desktop = crop_pixels.to_desktop(capture_bounds, frame.dimensions())?;
        let crop = image::imageops::crop_imm(
            frame,
            crop_pixels.x,
            crop_pixels.y,
            crop_pixels.width,
            crop_pixels.height,
        )
        .to_image();
        let engine = OcrEngine::TryCreateFromUserProfileLanguages().ok()?;
        let writer = DataWriter::new().ok()?;
        writer.WriteBytes(crop.as_raw()).ok()?;
        let buffer = writer.DetachBuffer().ok()?;
        let bitmap = SoftwareBitmap::CreateCopyWithAlphaFromBuffer(
            &buffer,
            BitmapPixelFormat::Rgba8,
            i32::try_from(crop.width()).ok()?,
            i32::try_from(crop.height()).ok()?,
            BitmapAlphaMode::Straight,
        )
        .ok()?;
        let operation = engine.RecognizeAsync(&bitmap).ok()?;
        let started = Instant::now();
        let result = loop {
            match operation.Status().ok()?.0 {
                1 => break operation.GetResults().ok()?,
                2 | 3 => return None,
                _ if started.elapsed() >= OCR_TIMEOUT => {
                    let _ = operation.Cancel();
                    return None;
                }
                _ => thread::sleep(Duration::from_millis(4)),
            }
        };

        let mut candidates = Vec::new();
        let lines = result.Lines().ok()?;
        for line_index in 0..lines.Size().ok()? {
            let line: OcrLine = lines.GetAt(line_index).ok()?;
            let line_text = line.Text().ok()?.to_string();
            let words = line.Words().ok()?;
            let mut word_candidates = Vec::new();
            let mut word_rects = Vec::new();
            for word_index in 0..words.Size().ok()? {
                let word = words.GetAt(word_index).ok()?;
                let text = word.Text().ok()?.to_string();
                let bounds = winrt_rect_to_desktop(
                    word.BoundingRect().ok()?,
                    crop_desktop,
                    crop.dimensions(),
                    region,
                )?;
                word_rects.push(bounds);
                word_candidates.push(TextCandidate {
                    label: text,
                    bounds,
                });
            }
            if word_candidates.iter().any(|candidate| {
                super::normalize_ocr_label(&candidate.label).is_some()
                    && candidate.bounds.width >= super::MIN_LABEL_WIDTH
                    && candidate.bounds.height >= super::MIN_LABEL_HEIGHT
            }) {
                candidates.extend(word_candidates);
            } else if let Some(bounds) = union_rects(&word_rects) {
                candidates.push(TextCandidate {
                    label: line_text,
                    bounds,
                });
            }
        }
        Some(candidates)
    }

    fn winrt_rect_to_desktop(
        bounds: windows::Foundation::Rect,
        crop_desktop: Rect,
        crop_size: (u32, u32),
        clip_bounds: Rect,
    ) -> Option<Rect> {
        if !bounds.X.is_finite()
            || !bounds.Y.is_finite()
            || !bounds.Width.is_finite()
            || !bounds.Height.is_finite()
            || bounds.X < 0.0
            || bounds.Y < 0.0
            || bounds.Width <= 0.0
            || bounds.Height <= 0.0
        {
            return None;
        }
        let left = bounds.X.floor().max(0.0) as u64;
        let top = bounds.Y.floor().max(0.0) as u64;
        let right = (bounds.X + bounds.Width).ceil().max(0.0) as u64;
        let bottom = (bounds.Y + bounds.Height).ceil().max(0.0) as u64;
        let local = PixelRect {
            x: u32::try_from(left.min(u64::from(crop_size.0))).ok()?,
            y: u32::try_from(top.min(u64::from(crop_size.1))).ok()?,
            width: u32::try_from(right.min(u64::from(crop_size.0))).ok()?,
            height: u32::try_from(bottom.min(u64::from(crop_size.1))).ok()?,
        };
        if local.width <= local.x || local.height <= local.y {
            return None;
        }
        let local = PixelRect {
            width: local.width - local.x,
            height: local.height - local.y,
            ..local
        };
        let candidate = local.to_desktop(crop_desktop, crop_size)?;
        intersect(candidate, clip_bounds)
    }

    fn union_rects(rects: &[Rect]) -> Option<Rect> {
        let first = *rects.first()?;
        let mut left = i64::from(first.x);
        let mut top = i64::from(first.y);
        let mut right = left + i64::from(first.width);
        let mut bottom = top + i64::from(first.height);
        for rect in &rects[1..] {
            left = left.min(i64::from(rect.x));
            top = top.min(i64::from(rect.y));
            right = right.max(i64::from(rect.x) + i64::from(rect.width));
            bottom = bottom.max(i64::from(rect.y) + i64::from(rect.height));
        }
        Some(Rect {
            x: i32::try_from(left).ok()?,
            y: i32::try_from(top).ok()?,
            width: u32::try_from(right - left).ok()?,
            height: u32::try_from(bottom - top).ok()?,
        })
    }
}

#[cfg(test)]
mod tests {
    use image::{Rgba, RgbaImage};

    use super::*;

    fn rect(x: i32, y: i32, width: u32, height: u32) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    fn uia(bounds: Rect, control_type: i32) -> UiElement {
        UiElement {
            bounds: Some(bounds),
            control_type: Some(control_type),
            ..UiElement::default()
        }
    }

    #[test]
    fn normalization_cleans_spacing_and_creates_stable_unicode_keys() {
        assert_eq!(
            normalize_ocr_label("  BIBLIOTECA\n\t   Rápida  "),
            Some(("BIBLIOTECA Rápida".into(), "biblioteca-rápida".into()))
        );
        assert_eq!(normalize_ocr_label(" A "), None);
        assert_eq!(normalize_ocr_label("   "), None);
        assert_eq!(normalize_ocr_label("---"), None);
        assert_eq!(
            normalize_ocr_label("name\u{0007} here"),
            Some(("name\u{0007} here".into(), "name-here".into()))
        );
    }

    #[test]
    fn sparse_gate_counts_interactive_leaf_controls_and_respects_focus_bounds() {
        let elements = vec![
            uia(rect(0, 0, 100, 100), 50010), // container menubar
            uia(rect(10, 10, 20, 20), 50000),
            uia(rect(40, 10, 20, 20), 50002),
            uia(rect(70, 10, 20, 20), 50005),
            uia(rect(90, 10, 20, 20), 50000),
        ];
        assert!(!should_run_ocr(&elements, None));
        assert!(should_run_ocr(&elements, Some(rect(0, 0, 65, 50))));
        assert!(should_run_ocr(&[], None));
    }

    #[test]
    fn candidate_filter_clips_bounds_sorts_caps_and_rejects_bad_geometry() {
        let frame = RgbaImage::from_pixel(120, 80, Rgba([90, 100, 110, 255]));
        let candidates = vec![
            TextCandidate {
                label: "Lower menu".into(),
                bounds: rect(80, 40, 30, 14),
            },
            TextCandidate {
                label: "Top menu".into(),
                bounds: rect(-8, 2, 36, 14),
            },
            TextCandidate {
                label: "Too wide".into(),
                bounds: rect(0, 60, 510, 14),
            },
            TextCandidate {
                label: "A".into(),
                bounds: rect(40, 40, 20, 14),
            },
            TextCandidate {
                label: "Tiny".into(),
                bounds: rect(50, 50, 8, 7),
            },
        ];
        let accepted = filter_candidates(
            &frame,
            rect(0, 0, 120, 80),
            rect(0, 0, 100, 70),
            &[],
            candidates,
        );
        assert_eq!(accepted.len(), 2);
        assert_eq!(accepted[0].label, "Top menu");
        assert_eq!(accepted[0].bounds, rect(0, 2, 28, 14));
        assert_eq!(accepted[1].label, "Lower menu");
    }

    #[test]
    fn candidate_filter_removes_uia_and_ocr_overlaps() {
        let frame = RgbaImage::from_pixel(200, 80, Rgba([100, 100, 100, 255]));
        let existing = vec![uia(rect(20, 10, 70, 20), 50000)];
        let candidates = vec![
            TextCandidate {
                label: "Already represented".into(),
                bounds: rect(30, 12, 40, 14),
            },
            TextCandidate {
                label: "New label".into(),
                bounds: rect(110, 12, 45, 14),
            },
            TextCandidate {
                label: "Duplicate label".into(),
                bounds: rect(112, 13, 44, 14),
            },
        ];
        let accepted = filter_candidates(
            &frame,
            rect(0, 0, 200, 80),
            rect(0, 0, 200, 80),
            &existing,
            candidates,
        );
        assert_eq!(accepted.len(), 1);
        assert_eq!(accepted[0].label, "New label");
    }

    #[test]
    fn candidate_filter_ignores_solid_black_redacted_pixels() {
        let mut frame = RgbaImage::from_pixel(100, 40, Rgba([120, 120, 120, 255]));
        for y in 5..20 {
            for x in 8..50 {
                frame.put_pixel(x, y, Rgba([0, 0, 0, 255]));
            }
        }
        let accepted = filter_candidates(
            &frame,
            rect(0, 0, 100, 40),
            rect(0, 0, 100, 40),
            &[],
            vec![
                TextCandidate {
                    label: "Secret label".into(),
                    bounds: rect(8, 5, 42, 15),
                },
                TextCandidate {
                    label: "Visible label".into(),
                    bounds: rect(55, 5, 42, 15),
                },
            ],
        );
        assert_eq!(accepted.len(), 1);
        assert_eq!(accepted[0].label, "Visible label");
    }

    #[test]
    fn frame_and_desktop_projection_preserve_crop_offset_and_clip() {
        let capture = rect(-200, -100, 400, 200);
        let frame = (200, 100);
        let focus = rect(-80, -60, 100, 80);
        let pixels = frame_rect(focus, capture, frame).unwrap();
        assert_eq!(
            pixels,
            PixelRect {
                x: 60,
                y: 20,
                width: 50,
                height: 40
            }
        );
        let crop_desktop = pixels.to_desktop(capture, frame).unwrap();
        assert_eq!(crop_desktop, focus);

        let clipped = intersect(rect(-90, -55, 30, 20), focus).unwrap();
        assert_eq!(clipped, rect(-80, -55, 20, 20));
    }

    #[test]
    fn candidate_limit_keeps_the_top_sixty_four_labels() {
        let frame = RgbaImage::from_pixel(700, 100, Rgba([90, 90, 90, 255]));
        let candidates = (0..70)
            .map(|index| TextCandidate {
                label: format!("Menu item {index}"),
                bounds: rect((index % 7) * 90, (index / 7) * 10, 60, 9),
            })
            .collect();
        let accepted = filter_candidates(
            &frame,
            rect(0, 0, 700, 100),
            rect(0, 0, 700, 100),
            &[],
            candidates,
        );
        assert_eq!(accepted.len(), MAX_OCR_ELEMENTS);
        assert_eq!(accepted[0].label, "Menu item 0");
    }
}
