use image::RgbaImage;

use crate::desktop::{Rect, UiElement};

/// Augments sparse UI Automation element lists with locally recognized visible
/// controls on platforms that support on-device OCR.
pub fn augment_elements(
    _frame: &RgbaImage,
    _bounds: Rect,
    _focus_bounds: Option<Rect>,
    existing: Vec<UiElement>,
) -> Vec<UiElement> {
    existing
}
