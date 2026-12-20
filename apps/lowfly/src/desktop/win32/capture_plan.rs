//! Pure geometry and fail-closed decisions shared by native capture and tests.

use super::{Rect, UiElement};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CaptureMode {
    WindowsGraphicsCapture,
    GdiUnsupportedFallback,
}

/// GDI is permitted only when WGC explicitly reports that it is unsupported.
pub(crate) fn capture_mode(
    session_id: u32,
    wgc_supported: bool,
    hud_excluded: bool,
) -> Result<CaptureMode, &'static str> {
    if session_id == 0 {
        return Err("screen capture is unavailable in Session 0");
    }
    if !hud_excluded {
        return Err("HUD capture exclusion could not be confirmed");
    }
    Ok(if wgc_supported {
        CaptureMode::WindowsGraphicsCapture
    } else {
        CaptureMode::GdiUnsupportedFallback
    })
}

/// Project source desktop coordinates into a raster, rounding outward so that
/// a partially covered edge pixel is retained.
pub(crate) fn project_rect(rect: Rect, source: Rect, raster: (u32, u32)) -> Option<Rect> {
    if source.width == 0 || source.height == 0 || raster.0 == 0 || raster.1 == 0 {
        return None;
    }
    let left = i64::from(rect.x).max(i64::from(source.x));
    let top = i64::from(rect.y).max(i64::from(source.y));
    let right = (i64::from(rect.x) + i64::from(rect.width))
        .min(i64::from(source.x) + i64::from(source.width));
    let bottom = (i64::from(rect.y) + i64::from(rect.height))
        .min(i64::from(source.y) + i64::from(source.height));
    if right <= left || bottom <= top {
        return None;
    }
    let x1 = floor_scale((left - i64::from(source.x)) as u64, raster.0, source.width);
    let y1 = floor_scale((top - i64::from(source.y)) as u64, raster.1, source.height);
    let x2 = ceil_scale((right - i64::from(source.x)) as u64, raster.0, source.width);
    let y2 = ceil_scale(
        (bottom - i64::from(source.y)) as u64,
        raster.1,
        source.height,
    );
    Some(local_rect(x1, y1, x2, y2)?)
}

/// Rescale a rectangle already local to a raster, again rounding outward.
pub(crate) fn project_local_rect(
    rect: Rect,
    source_size: (u32, u32),
    raster: (u32, u32),
) -> Option<Rect> {
    if source_size.0 == 0 || source_size.1 == 0 || raster.0 == 0 || raster.1 == 0 {
        return None;
    }
    let x1_i64 = i64::from(rect.x).max(0);
    let y1_i64 = i64::from(rect.y).max(0);
    let x2_i64 = (i64::from(rect.x) + i64::from(rect.width)).min(i64::from(source_size.0));
    let y2_i64 = (i64::from(rect.y) + i64::from(rect.height)).min(i64::from(source_size.1));
    if x2_i64 <= x1_i64 || y2_i64 <= y1_i64 {
        return None;
    }
    let (x1, y1, x2, y2) = (x1_i64 as u64, y1_i64 as u64, x2_i64 as u64, y2_i64 as u64);
    let left = floor_scale(x1, raster.0, source_size.0);
    let top = floor_scale(y1, raster.1, source_size.1);
    let right = ceil_scale(x2, raster.0, source_size.0);
    let bottom = ceil_scale(y2, raster.1, source_size.1);
    Some(local_rect(left, top, right, bottom)?)
}

fn floor_scale(value: u64, output: u32, input: u32) -> u64 {
    value * u64::from(output) / u64::from(input)
}

fn ceil_scale(value: u64, output: u32, input: u32) -> u64 {
    (value * u64::from(output)).div_ceil(u64::from(input))
}

fn local_rect(left: u64, top: u64, right: u64, bottom: u64) -> Option<Rect> {
    let (x, y, width, height) = (
        i32::try_from(left).ok()?,
        i32::try_from(top).ok()?,
        u32::try_from(right.checked_sub(left)?).ok()?,
        u32::try_from(bottom.checked_sub(top)?).ok()?,
    );
    (width != 0 && height != 0).then_some(Rect {
        x,
        y,
        width,
        height,
    })
}

pub(crate) fn project_ui_elements(elements: &mut [UiElement], source: Rect, raster: (u32, u32)) {
    for element in elements {
        element.frame_bounds = element
            .bounds
            .and_then(|bounds| project_rect(bounds, source, raster));
        project_ui_elements(&mut element.children, source, raster);
    }
}

pub(crate) fn project_ui_elements_local(
    elements: &mut [UiElement],
    source_size: (u32, u32),
    raster: (u32, u32),
) {
    for element in elements {
        element.frame_bounds = element
            .frame_bounds
            .and_then(|bounds| project_local_rect(bounds, source_size, raster));
        project_ui_elements_local(&mut element.children, source_size, raster);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chooses_gdi_only_for_explicit_wgc_unsupported_result() {
        for supported in [false, true] {
            for excluded in [false, true] {
                assert!(capture_mode(0, supported, excluded).is_err());
                if !excluded {
                    assert!(capture_mode(1, supported, excluded).is_err());
                } else {
                    assert_eq!(
                        capture_mode(1, supported, excluded),
                        Ok(if supported {
                            CaptureMode::WindowsGraphicsCapture
                        } else {
                            CaptureMode::GdiUnsupportedFallback
                        })
                    );
                }
            }
        }
    }

    #[test]
    fn projects_negative_desktop_origins_and_rounds_outward() {
        let source = Rect {
            x: -100,
            y: -50,
            width: 200,
            height: 100,
        };
        let projected = project_rect(
            Rect {
                x: -1,
                y: -1,
                width: 2,
                height: 2,
            },
            source,
            (100, 50),
        )
        .unwrap();
        assert_eq!(
            projected,
            Rect {
                x: 49,
                y: 24,
                width: 2,
                height: 2,
            }
        );
    }

    #[test]
    fn local_projection_clips_and_rounds_outward() {
        assert_eq!(
            project_local_rect(
                Rect {
                    x: 1,
                    y: 1,
                    width: 2,
                    height: 2,
                },
                (10, 10),
                (3, 3),
            ),
            Some(Rect {
                x: 0,
                y: 0,
                width: 1,
                height: 1,
            })
        );
        assert_eq!(
            project_local_rect(
                Rect {
                    x: -10,
                    y: 0,
                    width: 5,
                    height: 5,
                },
                (10, 10),
                (5, 5),
            ),
            None
        );
    }

    #[test]
    fn projection_clips_across_a_negative_origin_and_both_monitor_edges() {
        let desktop = Rect {
            x: -256,
            y: -36,
            width: 448,
            height: 144,
        };
        let left = Rect {
            x: -256,
            y: -36,
            width: 256,
            height: 144,
        };
        let right = Rect {
            x: 0,
            y: 0,
            width: 192,
            height: 108,
        };
        let password = Rect {
            x: -3,
            y: -2,
            width: 7,
            height: 5,
        };
        assert_eq!(
            project_rect(password, desktop, (112, 36)),
            Some(Rect {
                x: 63,
                y: 8,
                width: 2,
                height: 2,
            })
        );
        assert_eq!(
            project_rect(password, left, (64, 36)),
            Some(Rect {
                x: 63,
                y: 8,
                width: 1,
                height: 2,
            })
        );
        assert_eq!(
            project_rect(password, right, (48, 27)),
            Some(Rect {
                x: 0,
                y: 0,
                width: 1,
                height: 1,
            })
        );
    }
}
