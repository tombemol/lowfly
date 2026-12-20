//! Pure privacy planning for UI Automation and Win32 password controls.

use super::Rect;
use crate::desktop::capture_plan;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PasswordPlan {
    Ignore,
    Redact(Rect),
    FailClosed,
}

/// Unknown password state is treated as password. A visible password element
/// without a usable rectangle cannot be safely captured.
pub(crate) fn password_plan(
    is_password: Option<bool>,
    is_offscreen: Option<bool>,
    bounds: Option<Rect>,
    capture: Rect,
) -> PasswordPlan {
    if !is_password.unwrap_or(true) {
        return PasswordPlan::Ignore;
    }
    let offscreen = is_offscreen.unwrap_or(false);
    let Some(bounds) = bounds.filter(|rect| rect.width > 0 && rect.height > 0) else {
        return if offscreen {
            PasswordPlan::Ignore
        } else {
            PasswordPlan::FailClosed
        };
    };
    capture_plan::project_rect(bounds, capture, (capture.width, capture.height))
        .and_then(|_| clipped(bounds, capture))
        .map_or(PasswordPlan::Ignore, PasswordPlan::Redact)
}

pub(crate) fn password_style_plan(
    style: u32,
    visible: bool,
    bounds: Option<Rect>,
    capture: Rect,
) -> PasswordPlan {
    const ES_PASSWORD: u32 = 0x20;
    if style & ES_PASSWORD == 0 || !visible {
        return PasswordPlan::Ignore;
    }
    let Some(bounds) = bounds.filter(|rect| rect.width > 0 && rect.height > 0) else {
        return PasswordPlan::FailClosed;
    };
    clipped(bounds, capture).map_or(PasswordPlan::Ignore, PasswordPlan::Redact)
}

fn clipped(rect: Rect, capture: Rect) -> Option<Rect> {
    let left = i64::from(rect.x).max(i64::from(capture.x));
    let top = i64::from(rect.y).max(i64::from(capture.y));
    let right = (i64::from(rect.x) + i64::from(rect.width))
        .min(i64::from(capture.x) + i64::from(capture.width));
    let bottom = (i64::from(rect.y) + i64::from(rect.height))
        .min(i64::from(capture.y) + i64::from(capture.height));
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

#[cfg(test)]
mod tests {
    use super::*;

    fn capture() -> Rect {
        Rect {
            x: -100,
            y: -50,
            width: 300,
            height: 200,
        }
    }

    #[test]
    fn unknown_password_state_fails_closed_or_redacts() {
        assert_eq!(
            password_plan(None, Some(false), None, capture()),
            PasswordPlan::FailClosed
        );
        assert_eq!(
            password_plan(None, Some(true), None, capture()),
            PasswordPlan::Ignore
        );
        assert_eq!(
            password_plan(Some(false), None, None, capture()),
            PasswordPlan::Ignore
        );
    }

    #[test]
    fn clips_password_bounds_to_capture_and_fails_on_visible_invalid_bounds() {
        assert_eq!(
            password_plan(
                Some(true),
                Some(false),
                Some(Rect {
                    x: -120,
                    y: 0,
                    width: 40,
                    height: 20,
                }),
                capture(),
            ),
            PasswordPlan::Redact(Rect {
                x: -100,
                y: 0,
                width: 20,
                height: 20,
            })
        );
        assert_eq!(
            password_plan(
                Some(true),
                Some(false),
                Some(Rect {
                    x: 0,
                    y: 0,
                    width: 0,
                    height: 10,
                }),
                capture(),
            ),
            PasswordPlan::FailClosed
        );
    }

    #[test]
    fn password_edit_styles_are_redacted() {
        assert_eq!(
            password_style_plan(
                0x20,
                true,
                Some(Rect {
                    x: -10,
                    y: -10,
                    width: 20,
                    height: 20,
                }),
                capture(),
            ),
            PasswordPlan::Redact(Rect {
                x: -10,
                y: -10,
                width: 20,
                height: 20,
            })
        );
    }
}
