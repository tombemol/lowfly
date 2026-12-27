use std::sync::Arc;

use base64::{Engine, engine::general_purpose::STANDARD};
use image::{RgbImage, RgbaImage, codecs::jpeg::JpegEncoder, imageops::FilterType};
use serde_json::Value;

use crate::{control::ResultMsg, models::ModelError};

#[derive(Clone, Debug)]
pub struct Vision {
    pub vision_max_edge: u32,
    pub image_detail: String,
}

impl Default for Vision {
    fn default() -> Self {
        Self {
            vision_max_edge: 1024,
            image_detail: "auto".into(),
        }
    }
}

impl From<&crate::config::ProviderConfig> for Vision {
    fn from(provider: &crate::config::ProviderConfig) -> Self {
        let defaults = Self::default();
        Self {
            vision_max_edge: provider.vision_max_edge.unwrap_or(defaults.vision_max_edge),
            image_detail: provider
                .vision_detail
                .clone()
                .unwrap_or(defaults.image_detail),
        }
    }
}

impl Vision {
    pub(in crate::models) fn validate(self) -> Result<Self, ModelError> {
        if self.vision_max_edge == 0
            || !matches!(
                self.image_detail.as_str(),
                "auto" | "high" | "low" | "original"
            )
        {
            return Err(ModelError::Config(
                "Invalid brain viewport size or image detail".into(),
            ));
        }
        Ok(self)
    }
}

/// Encode off the async executor, preserving aspect ratio without upscaling.
pub async fn jpeg(frame: Arc<RgbaImage>, limit: u32) -> Result<String, ModelError> {
    Ok(jpeg_sized(frame, limit).await?.base64)
}

#[derive(Clone, Debug)]
pub struct EncodedFrame {
    pub base64: String,
    pub width: u32,
    pub height: u32,
}

pub async fn jpeg_sized(frame: Arc<RgbaImage>, limit: u32) -> Result<EncodedFrame, ModelError> {
    let (base64, (width, height)) = encode(frame, limit, usize::MAX).await?;
    Ok(EncodedFrame {
        base64,
        width,
        height,
    })
}

pub(in crate::models) async fn realtime_jpeg_sized(
    frame: Arc<RgbaImage>,
    limit: u32,
) -> Result<EncodedFrame, ModelError> {
    let (base64, (width, height)) = encode(frame, limit, 256 * 1024).await?;
    Ok(EncodedFrame {
        base64,
        width,
        height,
    })
}

pub(in crate::models) fn draw_pointer_reticle(
    frame: &mut RgbaImage,
    pointer: Option<crate::desktop::NormPoint>,
) {
    let Some(pointer) = pointer else {
        return;
    };
    if frame.width() == 0
        || frame.height() == 0
        || !(0.0..=1.0).contains(&pointer.x)
        || !(0.0..=1.0).contains(&pointer.y)
    {
        return;
    }

    let x = (pointer.x * f64::from(frame.width() - 1)).round() as i32;
    let y = (pointer.y * f64::from(frame.height() - 1)).round() as i32;
    let draw_cross = |frame: &mut RgbaImage, radius: i32, thickness: i32, color| {
        for offset in -radius..=radius {
            for width_offset in -(thickness / 2)..=(thickness / 2) {
                for (px, py) in [
                    (x + offset, y + width_offset),
                    (x + width_offset, y + offset),
                ] {
                    if px >= 0 && py >= 0 && px < frame.width() as i32 && py < frame.height() as i32
                    {
                        frame.put_pixel(px as u32, py as u32, color);
                    }
                }
            }
        }
    };

    draw_cross(frame, 10, 3, image::Rgba([12, 12, 12, 255]));
    draw_cross(frame, 9, 1, image::Rgba([245, 245, 245, 255]));
}

fn fit_dimensions(width: u32, height: u32, limit: u32) -> (u32, u32) {
    let ratio = (f64::from(limit) / f64::from(width)).min(f64::from(limit) / f64::from(height));
    let new_w = ((f64::from(width) * ratio).round() as u32).max(1);
    let new_h = ((f64::from(height) * ratio).round() as u32).max(1);
    (new_w, new_h)
}

fn rgba_to_rgb(frame: &RgbaImage) -> RgbImage {
    let mut rgb = Vec::with_capacity(frame.width() as usize * frame.height() as usize * 3);
    for px in frame.as_raw().as_chunks::<4>().0 {
        rgb.extend_from_slice(&px[..3]);
    }
    RgbImage::from_raw(frame.width(), frame.height(), rgb)
        .expect("rgb buffer length matches image dimensions")
}

async fn encode(
    frame: Arc<RgbaImage>,
    limit: u32,
    max_bytes: usize,
) -> Result<(String, (u32, u32)), ModelError> {
    tokio::task::spawn_blocking(move || {
        let (width, height) = frame.dimensions();
        if width == 0 || height == 0 {
            return Err(ModelError::Protocol("Empty screen capture".into()));
        }
        let (mut target_width, mut target_height) = if width.max(height) > limit {
            let (new_w, new_h) = fit_dimensions(width, height, limit);
            (new_w, new_h)
        } else {
            (width, height)
        };
        let original = rgba_to_rgb(frame.as_ref());
        let mut bytes = Vec::with_capacity(64 * 1024);
        loop {
            let rgb = if target_width == width && target_height == height {
                original.clone()
            } else {
                image::imageops::resize(
                    &original,
                    target_width,
                    target_height,
                    FilterType::CatmullRom,
                )
            };
            for quality in [85, 75, 65, 55] {
                bytes.clear();
                JpegEncoder::new_with_quality(&mut bytes, quality)
                    .encode_image(&rgb)
                    .map_err(|_| ModelError::Protocol("Cannot encode screen capture".into()))?;
                if bytes.len().div_ceil(3) * 4 <= max_bytes {
                    return Ok((STANDARD.encode(&bytes), (target_width, target_height)));
                }
            }
            if target_width == 1 && target_height == 1 {
                return Ok((STANDARD.encode(&bytes), (target_width, target_height)));
            }
            target_width = (target_width * 3 / 4).max(1);
            target_height = (target_height * 3 / 4).max(1);
        }
    })
    .await
    .map_err(|_| ModelError::Unavailable("Image encoder".into()))?
}

pub fn tool_result(result: ResultMsg) -> Value {
    result.wire_payload()
}

pub(in crate::models) fn pcm(encoded: &str) -> Result<crate::models::Pcm, ModelError> {
    use super::transport::invalid_response;
    let bytes = STANDARD.decode(encoded).map_err(|_| invalid_response())?;
    if !bytes.len().is_multiple_of(2) {
        return Err(invalid_response());
    }
    Ok(bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|s| i16::from_le_bytes(*s))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::DynamicImage;

    fn patterned_frame(width: u32, height: u32) -> RgbaImage {
        RgbaImage::from_fn(width, height, |x, y| {
            image::Rgba([
                (x.wrapping_mul(73) ^ y.wrapping_mul(29)) as u8,
                (x.wrapping_mul(11).wrapping_add(y.wrapping_mul(47))) as u8,
                (x.wrapping_mul(31) ^ y.wrapping_mul(89)) as u8,
                255,
            ])
        })
    }

    fn encoded_at_quality(frame: &RgbImage, quality: u8) -> String {
        let mut bytes = Vec::new();
        JpegEncoder::new_with_quality(&mut bytes, quality)
            .encode_image(frame)
            .unwrap();
        STANDARD.encode(bytes)
    }

    #[tokio::test]
    async fn realtime_jpeg_sized_lowers_quality_before_reducing_dimensions() {
        let frame = patterned_frame(512, 256);
        let rgb = rgba_to_rgb(&frame);
        let quality_85 = encoded_at_quality(&rgb, 85);
        let quality_75 = encoded_at_quality(&rgb, 75);
        assert!(quality_85.len() > quality_75.len());

        let (base64, dimensions) = encode(Arc::new(frame), 512, quality_75.len())
            .await
            .unwrap();

        assert_eq!(dimensions, (512, 256));
        assert_eq!(base64, quality_75);
    }

    #[tokio::test]
    async fn realtime_jpeg_sized_resamples_from_original_at_reported_dimensions() {
        let frame = patterned_frame(320, 160);
        let original = rgba_to_rgb(&frame);
        let full_at_55 = encoded_at_quality(&original, 55);
        let resized = image::imageops::resize(&original, 240, 120, FilterType::CatmullRom);
        let resized_at_85 = encoded_at_quality(&resized, 85);
        assert!(full_at_55.len() > resized_at_85.len());
        let max_bytes = (full_at_55.len() + resized_at_85.len()) / 2;

        let (base64, dimensions) = encode(Arc::new(frame), 320, max_bytes).await.unwrap();

        assert_eq!(dimensions, (240, 120));
        assert_eq!(base64, resized_at_85);
    }

    #[tokio::test]
    async fn realtime_jpeg_sized_reports_the_dimensions_used_for_the_image() {
        let frame = realtime_jpeg_sized(Arc::new(RgbaImage::new(1024, 512)), 1024)
            .await
            .unwrap();
        let bytes = STANDARD.decode(&frame.base64).unwrap();
        let image = image::load_from_memory(&bytes).unwrap();
        assert_eq!((frame.width, frame.height), (1024, 512));
        assert_eq!((image.width(), image.height()), (frame.width, frame.height));
    }

    #[test]
    fn pointer_reticle_is_crisp_bounded_and_optional() {
        let original = image::Rgba([96, 112, 128, 255]);
        let mut frame = RgbaImage::from_pixel(40, 30, original);
        let untouched = frame.clone();

        draw_pointer_reticle(&mut frame, None);
        assert_eq!(frame, untouched);

        draw_pointer_reticle(
            &mut frame,
            Some(crate::desktop::NormPoint { x: 0.5, y: 0.5 }),
        );
        assert_eq!(*frame.get_pixel(20, 15), image::Rgba([245, 245, 245, 255]));
        assert_eq!(*frame.get_pixel(29, 15), image::Rgba([245, 245, 245, 255]));
        assert_eq!(*frame.get_pixel(21, 14), image::Rgba([12, 12, 12, 255]));
        assert_eq!(*frame.get_pixel(0, 0), original);

        let unchanged = frame.clone();
        draw_pointer_reticle(
            &mut frame,
            Some(crate::desktop::NormPoint {
                x: f64::NAN,
                y: 0.5,
            }),
        );
        assert_eq!(frame, unchanged);
    }

    #[tokio::test]
    async fn sized_jpeg_reports_encoded_dimensions() {
        for (width, height, limit, expected) in
            [(1920, 1080, 1024, (1024, 576)), (10, 20, 1024, (10, 20))]
        {
            let frame = jpeg_sized(Arc::new(RgbaImage::new(width, height)), limit)
                .await
                .unwrap();
            let bytes = STANDARD.decode(&frame.base64).unwrap();
            let image = image::load_from_memory(&bytes).unwrap();
            assert_eq!((frame.width, frame.height), expected);
            assert_eq!((image.width(), image.height()), expected);
        }
    }

    #[tokio::test]
    async fn jpeg_encoding_matches_dynamic_image_reference_for_shared_frames() {
        for ((w, h), limit) in [
            ((1920, 1080), 1024),
            ((1080, 1920), 1024),
            ((1366, 768), 1024),
            ((640, 480), 1024),
            ((1, 500), 100),
        ] {
            let raw = RgbaImage::from_fn(w, h, |x, y| {
                image::Rgba([
                    ((x.wrapping_mul(17) ^ y.wrapping_mul(31)) & 0xff) as u8,
                    ((x.wrapping_add(y).wrapping_mul(13)) & 0xff) as u8,
                    ((y.wrapping_mul(7)) & 0xff) as u8,
                    255,
                ])
            });
            let shared = Arc::new(raw);
            let _keep_shared = Arc::clone(&shared);

            let actual = jpeg(Arc::clone(&shared), limit).await.unwrap();

            let dyn_img = DynamicImage::ImageRgba8(Arc::unwrap_or_clone(shared));
            let dyn_img = if dyn_img.width().max(dyn_img.height()) > limit {
                dyn_img.resize(limit, limit, FilterType::CatmullRom)
            } else {
                dyn_img
            };
            let rgb = dyn_img.into_rgb8();
            let mut ref_bytes = Vec::new();
            JpegEncoder::new_with_quality(&mut ref_bytes, 85)
                .encode_image(&rgb)
                .unwrap();
            let expected = STANDARD.encode(ref_bytes);

            assert!(actual == expected, "JPEG mismatch for {w}x{h} limit={limit}");
        }
    }
}
