//! Solid RGBA masking for password regions. This module has no Win32 imports.

use image::RgbaImage;

use super::{Rect, RedactedRegion, capture_plan};

const PAD: i64 = 2;
const REDACTED: [u8; 4] = [0, 0, 0, 255];

/// Paint source-space virtual desktop regions into the capture raster.
pub(crate) fn paint(frame: &mut RgbaImage, bounds: Rect, regions: &[RedactedRegion]) {
    for region in regions {
        if let Some(projected) =
            capture_plan::project_rect(region.bounds, bounds, frame.dimensions())
        {
            paint_rect(frame, projected);
        }
    }
}

/// Repaint privacy regions after resampling to eliminate filter bleed.
pub(crate) fn paint_frame_bounds(frame: &mut RgbaImage, regions: &[RedactedRegion]) {
    for region in regions {
        if let Some(projected) = region.frame_bounds {
            paint_rect(frame, projected);
        }
    }
}

fn paint_rect(frame: &mut RgbaImage, rect: Rect) {
    let left = (i64::from(rect.x) - PAD).clamp(0, i64::from(frame.width()));
    let top = (i64::from(rect.y) - PAD).clamp(0, i64::from(frame.height()));
    let right =
        (i64::from(rect.x) + i64::from(rect.width) + PAD).clamp(0, i64::from(frame.width()));
    let bottom =
        (i64::from(rect.y) + i64::from(rect.height) + PAD).clamp(0, i64::from(frame.height()));
    for y in top..bottom {
        for x in left..right {
            frame.put_pixel(x as u32, y as u32, image::Rgba(REDACTED));
        }
    }
}

#[cfg(test)]
mod tests {
    use image::Rgba;

    use super::*;
    use crate::desktop::RedactionReason;

    #[test]
    fn paints_black_opaque_pixels_with_padding_and_clips_negative_origins() {
        let mut frame = RgbaImage::from_pixel(8, 6, Rgba([180, 40, 70, 0]));
        paint(
            &mut frame,
            Rect {
                x: -4,
                y: -2,
                width: 8,
                height: 6,
            },
            &[RedactedRegion {
                bounds: Rect {
                    x: -5,
                    y: -3,
                    width: 4,
                    height: 3,
                },
                reason: RedactionReason::UiaPassword,
                process_id: None,
                automation_id: None,
                frame_bounds: None,
            }],
        );
        assert_eq!(*frame.get_pixel(0, 0), Rgba([0, 0, 0, 255]));
        assert_eq!(*frame.get_pixel(1, 1), Rgba([0, 0, 0, 255]));
        assert_eq!(*frame.get_pixel(5, 4), Rgba([180, 40, 70, 0]));
    }

    #[test]
    fn post_resize_repaint_clips_to_frame() {
        let mut frame = RgbaImage::from_pixel(5, 4, Rgba([1, 2, 3, 255]));
        paint_frame_bounds(
            &mut frame,
            &[RedactedRegion {
                bounds: Rect {
                    x: 0,
                    y: 0,
                    width: 2,
                    height: 2,
                },
                reason: RedactionReason::Win32PasswordStyle,
                process_id: None,
                automation_id: None,
                frame_bounds: Some(Rect {
                    x: 4,
                    y: 3,
                    width: 10,
                    height: 10,
                }),
            }],
        );
        assert_eq!(*frame.get_pixel(4, 3), Rgba([0, 0, 0, 255]));
        assert_eq!(*frame.get_pixel(0, 0), Rgba([1, 2, 3, 255]));
    }
}
