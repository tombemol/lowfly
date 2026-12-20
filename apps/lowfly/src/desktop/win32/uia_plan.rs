//! Pure privacy planning for UI Automation and Win32 password controls.

use super::{Rect, RedactedRegion, UiElement};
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

/// Do not expose strings or descendants belonging to password controls.
/// A Win32 password-style region also protects providers that incorrectly
/// report IsPassword=false. Strip overlapping container strings as well.
pub(crate) fn strip_password_secrets(
    elements: &mut Vec<UiElement>,
    regions: &[RedactedRegion],
    capture: Rect,
) {
    elements.retain_mut(|element| {
        let password = element.is_password != Some(false);
        let unknown_bounds = element.bounds.is_none() && !regions.is_empty();
        let visible_bounds = element.bounds.and_then(|bounds| clipped(bounds, capture));
        let overlaps = visible_bounds.is_some_and(|bounds| {
            regions
                .iter()
                .any(|region| clipped(bounds, region.bounds).is_some())
        });
        let covered = visible_bounds.is_some_and(|bounds| {
            regions
                .iter()
                .any(|region| clipped(bounds, region.bounds) == Some(bounds))
        });
        // UIA_EditControlTypeId; a partially overlapping edit can be larger
        // than the native password rectangle, especially at a monitor edge.
        let password_edit = element.control_type == Some(50004)
            && visible_bounds.is_some_and(|bounds| {
                regions.iter().any(|region| {
                    region.reason == super::RedactionReason::Win32PasswordStyle
                        && clipped(bounds, region.bounds).is_some()
                })
            });
        let covered_by_style = visible_bounds.is_some_and(|bounds| {
            regions.iter().any(|region| {
                region.reason == super::RedactionReason::Win32PasswordStyle
                    && clipped(bounds, region.bounds) == Some(bounds)
            })
        });
        if password_edit || covered_by_style {
            return false;
        }
        if password || unknown_bounds || overlaps {
            element.name = None;
            element.automation_id = None;
            element.class_name = None;
            element.help_text = None;
        }
        if password || unknown_bounds || covered {
            element.children.clear();
        } else {
            strip_password_secrets(&mut element.children, regions, capture);
        }
        true
    });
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
    use crate::desktop::RedactionReason;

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

    #[test]
    fn strips_password_strings_and_descendants_even_when_style_disagrees_with_uia() {
        let secret = |bounds, is_password| UiElement {
            name: Some("secret name".into()),
            automation_id: Some("secret id".into()),
            class_name: Some("secret class".into()),
            help_text: Some("secret help".into()),
            bounds,
            is_password,
            children: vec![UiElement {
                name: Some("secret child".into()),
                is_password: Some(false),
                ..Default::default()
            }],
            ..Default::default()
        };
        let password_bounds = Rect {
            x: -20,
            y: 0,
            width: 20,
            height: 10,
        };
        let sibling_bounds = Rect {
            x: 40,
            y: 0,
            width: 10,
            height: 10,
        };
        let mut root = secret(Some(capture()), Some(false));
        let mut larger_edit = secret(
            Some(Rect {
                x: -22,
                y: -1,
                width: 24,
                height: 12,
            }),
            Some(false),
        );
        larger_edit.control_type = Some(50004);
        root.children = vec![
            secret(Some(password_bounds), Some(false)),
            secret(Some(sibling_bounds), Some(false)),
            secret(Some(sibling_bounds), None),
            larger_edit,
            secret(Some(sibling_bounds), Some(true)),
        ];
        let regions = [RedactedRegion {
            bounds: password_bounds,
            reason: RedactionReason::Win32PasswordStyle,
            process_id: None,
            automation_id: None,
            frame_bounds: None,
        }];
        let mut elements = vec![root];
        strip_password_secrets(&mut elements, &regions, capture());
        let root = &elements[0];
        assert!(root.name.is_none()); // The container overlaps the secret.
        assert_eq!(root.children.len(), 3); // Both style-matched edits were removed.
        assert_eq!(root.children[0].name.as_deref(), Some("secret name"));
        for protected in &root.children[1..] {
            assert!(protected.name.is_none());
            assert!(protected.automation_id.is_none());
            assert!(protected.class_name.is_none());
            assert!(protected.help_text.is_none());
            assert!(protected.children.is_empty());
        }
    }

    #[test]
    fn missing_bounds_never_expose_strings_when_a_password_is_present() {
        let mut elements = vec![UiElement {
            name: Some("unknown location".into()),
            is_password: Some(false),
            children: vec![UiElement::default()],
            ..Default::default()
        }];
        let regions = [RedactedRegion {
            bounds: capture(),
            reason: RedactionReason::UiaPassword,
            process_id: None,
            automation_id: None,
            frame_bounds: None,
        }];
        strip_password_secrets(&mut elements, &regions, capture());
        assert!(elements[0].name.is_none());
        assert!(elements[0].children.is_empty());
    }

    #[test]
    fn password_styles_require_visibility_and_valid_geometry() {
        let outside = Rect {
            x: 500,
            ..capture()
        };
        assert_eq!(
            password_style_plan(0x20, false, None, capture()),
            PasswordPlan::Ignore
        );
        assert_eq!(
            password_style_plan(0x00, true, None, capture()),
            PasswordPlan::Ignore
        );
        assert_eq!(
            password_style_plan(0x20, true, None, capture()),
            PasswordPlan::FailClosed
        );
        assert_eq!(
            password_style_plan(0x20, true, Some(outside), capture()),
            PasswordPlan::Ignore
        );
    }
}
