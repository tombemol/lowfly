//! Destructive proposals are held before any desktop input or native launch.
use super::*;

impl ControlConfig {
    /// Apply a more restrictive override before handing the configuration to
    /// the owner. No model update or client envelope can change this floor.
    pub fn restrict_execution_mode(&mut self, proposed: ExecutionMode) {
        if proposed.is_stricter_than(self.execution_mode) {
            self.execution_mode = proposed;
        }
    }
}

pub(super) const INEFFECTIVE_REASON: &str =
    "Paused after three actions without screen or focus progress";

#[derive(Default)]
pub(super) struct ProgressGuard {
    ineffective: u8,
    pending: Option<Observation>,
}

pub(super) enum ActionProgress {
    Compared(bool),
    AwaitingCapture(Box<Observation>),
}

impl ProgressGuard {
    pub fn can_defer(&self) -> bool {
        self.ineffective < 2 && self.pending.is_none()
    }

    pub fn captured(&mut self, frame: &Observation) {
        if self
            .pending
            .as_ref()
            .is_some_and(|before| before.observation_id != frame.observation_id)
            && let Some(before) = self.pending.take()
        {
            // Only the first two samples may wait for the next capture.
            self.record(ActionProgress::Compared(progressed(&before, frame)));
        }
    }

    pub fn observe(&mut self, before: &Observation, after: &Observation) {
        if self.ineffective > 0 && progressed(before, after) {
            self.ineffective = 0;
        }
    }

    pub fn record(&mut self, sample: ActionProgress) -> bool {
        let progress = match sample {
            ActionProgress::Compared(value) => value,
            ActionProgress::AwaitingCapture(before) => {
                self.pending = Some(*before);
                return false;
            }
        };
        self.ineffective = if progress {
            0
        } else {
            self.ineffective.saturating_add(1)
        };
        self.ineffective >= 3
    }
}

pub(super) fn progressed_for(is_move: bool, before: &Observation, after: &Observation) -> bool {
    // Moving to a different point counts as progress even when the backend
    // omits the cursor from captured pixels, but repeated identical moves
    // with an unchanged known pointer position do not reset ProgressGuard.
    if is_move {
        if let (Some(prev), Some(next)) = (before.pointer, after.pointer) {
            return (prev.point.x - next.point.x).hypot(prev.point.y - next.point.y) > 1e-3;
        }
        return true;
    }
    progressed(before, after)
}

pub(super) fn progressed(before: &Observation, after: &Observation) -> bool {
    use crate::frame::{FrameGate, OsDelta, RoiComparison};
    // FrameGate owns the 256x160 signatures. Check actual pixels as well:
    // a caret can change a bin, and a small edit can vanish in its average.
    let mut frames = FrameGate::default();
    frames.observe(before);
    frames.mark_sent(before.observation_id);
    let delta = frames.observe(after);
    delta.os_delta != OsDelta::default()
        || before.monitors != after.monitors
        || matches!(
            frames.compare_roi(before, after, delta.dirty_rect.unwrap_or(before.bounds)),
            RoiComparison::MeaningfulChange
        )
}

const REPEAT_ACTION_LIMIT: usize = 4;
const REPEAT_CLICK_TOLERANCE: f64 = 0.008 + 1e-9;

#[derive(Default)]
pub(super) struct RepeatGuard {
    last: Option<Update>,
    streak: usize,
}

impl RepeatGuard {
    pub(super) fn blocks(&mut self, update: &Update) -> bool {
        if self
            .last
            .as_ref()
            .is_some_and(|last| identical(last, update))
        {
            self.streak = self.streak.saturating_add(1);
        } else {
            self.streak = 1;
        }
        self.last = Some(update.clone());
        self.streak >= REPEAT_ACTION_LIMIT
    }

    pub(super) fn reset(&mut self) {
        *self = Self::default();
    }
}

fn identical(a: &Update, b: &Update) -> bool {
    match (a, b) {
        (
            Update::Ready(Action::Click {
                target: Target::Point(a),
                button: a_button,
                count: a_count,
            }),
            Update::Ready(Action::Click {
                target: Target::Point(b),
                button: b_button,
                count: b_count,
            }),
        ) => {
            a_button == b_button
                && a_count == b_count
                && (a.x - b.x).abs() <= REPEAT_CLICK_TOLERANCE
                && (a.y - b.y).abs() <= REPEAT_CLICK_TOLERANCE
        }
        _ => a == b,
    }
}

/// Local control verbs are never forwarded as remote prompts. Authority for
/// the memory store still comes exclusively from the stamped ingress origin.
pub(super) fn local_command(text: &str) -> bool {
    let mut words = text.split_whitespace();
    let Some(verb) = words.next() else {
        return false;
    };
    match verb
        .trim_start_matches('/')
        .trim_end_matches(':')
        .to_ascii_lowercase()
        .as_str()
    {
        "remember" | "reset_session" | "resetsession" | "reset-session" | "reset_safety" => true,
        "reset" => words
            .next()
            .is_some_and(|s| s.eq_ignore_ascii_case("session") || s.eq_ignore_ascii_case("safety")),
        "write" | "append" => words
            .next()
            .is_some_and(|s| s.eq_ignore_ascii_case("memory.md")),
        _ => false,
    }
}

fn shell(text: &str) -> bool {
    text.to_ascii_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '-')
        .any(|word| {
            matches!(
                word,
                "rm" | "rmdir"
                    | "del"
                    | "erase"
                    | "shred"
                    | "unlink"
                    | "mkfs"
                    | "dd"
                    | "wipefs"
                    | "truncate"
                    | "chmod"
                    | "chown"
                    | "chgrp"
                    | "setfacl"
                    | "remove-item"
                    | "diskpart"
                    | "icacls"
                    | "revoke"
                    | "grant"
            )
        })
}

fn split_risk_words(label: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut prev_lower_or_digit = false;
    let mut prev_upper = false;
    let mut chars = label.chars().peekable();
    while let Some(ch) = chars.next() {
        if !ch.is_alphanumeric() || matches!(ch, '\u{3400}'..='\u{9fff}') {
            if !current.is_empty() {
                words.push(std::mem::take(&mut current));
            }
            prev_lower_or_digit = false;
            prev_upper = false;
            continue;
        }
        let next_is_lower = chars.peek().is_some_and(|next| next.is_lowercase());
        if ch.is_uppercase()
            && !current.is_empty()
            && (prev_lower_or_digit || (prev_upper && next_is_lower))
        {
            words.push(std::mem::take(&mut current));
        }
        for lower in ch.to_lowercase() {
            current.push(lower);
        }
        prev_lower_or_digit = ch.is_lowercase() || ch.is_numeric();
        prev_upper = ch.is_uppercase();
    }
    if !current.is_empty() {
        words.push(current);
    }
    words
}

pub(super) fn destructive(label: &str) -> bool {
    // These labels are often embedded in unsegmented button text.
    if [
        "删除", "刪除", "移除", "清空", "支付", "付款", "转账", "轉帳", "发送", "發送", "确认",
        "確認", "提交", "覆盖", "覆蓋", "购买", "購買", "授权", "授權", "削除", "送信", "支払",
        "購入", "삭제", "전송", "결제",
    ]
    .iter()
    .any(|word| label.contains(word))
    {
        return true;
    }
    split_risk_words(label).into_iter().any(|word| {
        matches!(
            word.as_str(),
            "delete"
                | "eliminar"
                | "borrar"
                | "enviar"
                | "pagar"
                | "comprar"
                | "supprimer"
                | "effacer"
                | "envoyer"
                | "payer"
                | "acheter"
                | "löschen"
                | "senden"
                | "bezahlen"
                | "kaufen"
                | "excluir"
                | "apagar"
                | "удалить"
                | "отправить"
                | "оплатить"
                | "очистить"
                | "купить"
                | "подтвердить"
                | "разрешить"
                | "перевести"
                | "опубликовать"
                | "перезаписать"
                | "remove"
                | "trash"
                | "erase"
                | "send"
                | "submit"
                | "purchase"
                | "buy"
                | "pay"
                | "checkout"
                | "publish"
                | "grant"
                | "revoke"
                | "permissions"
                | "permission"
                | "approve"
                | "allow"
                | "filedelete"
                | "externalsend"
                | "terminalexec"
                | "exec"
                | "execute"
                | "shell"
                | "terminal"
        )
    })
}

fn destructive_target_hint(target: &Target) -> bool {
    match target {
        Target::Query(label) => destructive(label),
        Target::Element { label_hint, .. } => label_hint.as_deref().is_some_and(destructive),
        Target::Point(_) => false,
    }
}

pub(super) fn element_destructive(update: &Update, observation: &Observation) -> bool {
    let elements = crate::models::som_elements(observation);
    let target_is_destructive = |target: &Target| match target {
        Target::Element { id, label_hint } => {
            label_hint.as_deref().is_some_and(destructive)
                || elements
                    .iter()
                    .find(|element| element.id == *id)
                    .is_some_and(|element| destructive(&element.name))
        }
        _ => false,
    };
    let action_is_destructive = |action: &Action| match action {
        Action::Click { target, .. } => target_is_destructive(target),
        Action::Drag { from, to } => target_is_destructive(from) || target_is_destructive(to),
        _ => false,
    };
    match update {
        Update::Ready(action) => action_is_destructive(action),
        Update::Block(block) => block
            .steps()
            .iter()
            .any(|step| action_is_destructive(&step.clone().into())),
        _ => false,
    }
}

/// Whether an update acts on the desktop (moves or clicks the pointer, presses
/// keys, types, opens or focuses things) as opposed to looking at it, drawing on
/// the HUD or stopping. Matched exhaustively, so a new kind of update has to be
/// placed on one side or the other.
pub(super) fn acts_on_desktop(update: &Update) -> bool {
    match update {
        Update::SemanticAction { .. } | Update::Block(_) => true,
        Update::Ready(action) => match action {
            Action::Move { .. }
            | Action::Click { .. }
            | Action::Drag { .. }
            | Action::Scroll { .. }
            | Action::Key { .. }
            | Action::Text(_) => true,
            Action::Inspect { .. }
            | Action::Wait(_)
            | Action::Stop
            | Action::Circle { .. }
            | Action::Box { .. }
            | Action::Arrow { .. }
            | Action::Label { .. }
            | Action::Clear => false,
        },
        Update::Begin(_) | Update::Delta(_) | Update::Cancelled(_) | Update::SceneDelta { .. } => {
            false
        }
    }
}

pub(super) fn single_backspace(update: &Update) -> bool {
    matches!(update, Update::Ready(Action::Key { chord }) if matches!(chord.as_slice(), [key] if key.eq_ignore_ascii_case("backspace")))
}

pub(super) fn editable(observation: &Observation) -> bool {
    observation
        .active_window
        .as_ref()
        .and_then(|window| window.editable)
        == Some(true)
}

fn has_control_key(text: &str) -> bool {
    text.contains(['\r', '\n', '\x08', '\x7f'])
}

pub(super) fn requires_review(update: &Update) -> bool {
    match update {
        Update::Ready(Action::Key { chord }) => {
            let chord = chord.join("+").to_ascii_lowercase();
            let keys = chord
                .split(['+', ' '])
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>();
            let command = keys.iter().any(|key| {
                matches!(
                    *key,
                    "ctrl" | "control" | "cmd" | "meta" | "command" | "super" | "win"
                )
            });
            keys.iter().any(|key| {
                matches!(
                    *key,
                    "delete" | "del" | "backspace" | "enter" | "return" | "kp_enter"
                ) || (command && matches!(*key, "w" | "q"))
                    || (keys.contains(&"alt") && *key == "f4")
            })
        }
        Update::Ready(Action::Text(text)) => shell(text) || has_control_key(text),
        Update::Ready(Action::Click { target, .. } | Action::Drag { to: target, .. }) => {
            destructive_target_hint(target)
        }
        Update::SemanticAction { intent, .. }
            if matches!(
                intent.to_ascii_lowercase().as_str(),
                "browser_tab" | "close_tab" | "switch_tab" | "new_tab"
            ) =>
        {
            false
        }
        Update::SemanticAction { intent, target, .. }
            if intent.eq_ignore_ascii_case("close_window") && !target.trim().is_empty() =>
        {
            false
        }
        Update::SemanticAction {
            intent,
            target,
            expected_effect,
        } => {
            destructive(intent)
                || shell(intent)
                || shell(target)
                || destructive(target)
                || destructive(expected_effect)
                || (intent.eq_ignore_ascii_case("clipboard_paste") && has_control_key(target))
        }
        Update::Block(block) => block
            .steps()
            .iter()
            .any(|step| requires_review(&Update::Ready(step.clone().into()))),
        _ => false,
    }
}

pub(super) fn summary(update: &Update) -> String {
    let detail = match update {
        Update::Block(block) => format!("Run {} steps", block.steps().len()),
        Update::Ready(Action::Key { chord }) => chord.join("+"),
        Update::Ready(Action::Wait(delay)) => format!("Wait {} ms", delay.as_millis()),
        Update::Ready(Action::Text(text)) => format!("Type {text}"),
        Update::Ready(Action::Click {
            target: Target::Query(label),
            ..
        }) => format!("Click {label}"),
        Update::Ready(Action::Drag {
            to: Target::Query(label),
            ..
        }) => format!("Drag to {label}"),
        Update::SemanticAction {
            expected_effect, ..
        } if destructive(expected_effect) => expected_effect.clone(),
        Update::SemanticAction { intent, target, .. } => format!("{intent} {target}"),
        _ => crate::ui_copy::STATUS_REVIEWING.to_owned(),
    };
    detail.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub(super) fn details(update: &Update) -> std::sync::Arc<crate::overlay::ReviewDetails> {
    use crate::overlay::{ReviewAction, ReviewDetails};
    let target_text = |t: &Target| match t {
        Target::Query(q) => Some(q.trim().to_owned()).filter(|s| !s.is_empty()),
        Target::Point(p) => Some(format!("{:.0}%, {:.0}%", p.x * 100., p.y * 100.)),
        Target::Element { id, label_hint } => Some(match label_hint.as_deref() {
            Some(label) if !label.trim().is_empty() => format!("#{id} {label}"),
            _ => format!("UI element #{id}"),
        }),
    };
    let d = match update {
        Update::Block(block) => ReviewDetails {
            action: ReviewAction::Block {
                steps: block.steps().len(),
            },
            target: None,
            application: None,
            display: None,
            effect: None,
        },
        Update::Ready(Action::Move { target }) => ReviewDetails {
            action: ReviewAction::Move,
            target: target_text(target),
            application: None,
            display: None,
            effect: None,
        },
        Update::Ready(Action::Click {
            target,
            button,
            count,
        }) => ReviewDetails {
            action: ReviewAction::Click {
                button: *button,
                count: *count,
            },
            target: target_text(target),
            application: None,
            display: None,
            effect: None,
        },
        Update::Ready(Action::Drag { from, to }) => ReviewDetails {
            action: ReviewAction::Drag,
            target: target_text(from)
                .zip(target_text(to))
                .map(|(a, b)| format!("{a} -> {b}")),
            application: None,
            display: None,
            effect: None,
        },
        Update::Ready(Action::Scroll { target, delta }) => ReviewDetails {
            action: ReviewAction::Scroll { delta: *delta },
            target: target_text(target),
            application: None,
            display: None,
            effect: None,
        },
        Update::Ready(Action::Key { chord }) => ReviewDetails {
            action: ReviewAction::Key {
                chord: chord.clone(),
            },
            target: None,
            application: None,
            display: None,
            effect: None,
        },
        Update::Ready(Action::Text(text)) => ReviewDetails {
            action: ReviewAction::Text {
                characters: text.chars().count(),
            },
            target: Some(text.split_whitespace().collect::<Vec<_>>().join(" "))
                .filter(|s| !s.is_empty()),
            application: None,
            display: None,
            effect: None,
        },
        Update::Ready(Action::Wait(delay)) => ReviewDetails {
            action: ReviewAction::Wait {
                ms: delay.as_millis() as u64,
            },
            target: None,
            application: None,
            display: None,
            effect: None,
        },
        Update::SemanticAction {
            intent,
            target,
            expected_effect,
        } => {
            let action = match intent.to_ascii_lowercase().as_str() {
                "clipboard_paste" | "paste" => ReviewAction::Paste { characters: None },
                "launch_app" | "launch" => ReviewAction::LaunchApp,
                "open_url" => ReviewAction::OpenUrl,
                "focus_window" | "focus" => ReviewAction::FocusWindow,
                "close_window" => ReviewAction::Key {
                    chord: vec!["Alt".into(), "F4".into()],
                },
                "close_tab" => ReviewAction::Key {
                    chord: vec![crate::desktop::BROWSER_SHORTCUTS.0.into(), "w".into()],
                },
                "new_tab" => ReviewAction::Key {
                    chord: vec![crate::desktop::BROWSER_SHORTCUTS.0.into(), "t".into()],
                },
                "switch_tab" => ReviewAction::Key {
                    chord: vec![crate::desktop::BROWSER_SHORTCUTS.0.into(), "Tab".into()],
                },
                "browser_tab" => semantic_browser_chord(target)
                    .map(|chord| ReviewAction::Key { chord })
                    .unwrap_or_else(|| ReviewAction::Key {
                        chord: vec!["Ctrl".into(), "Tab".into()],
                    }),
                _ => ReviewAction::Click {
                    button: crate::desktop::MouseButton::Left,
                    count: 1,
                },
            };
            ReviewDetails {
                action,
                target: Some(target.trim().to_owned()).filter(|s| !s.is_empty()),
                application: None,
                display: None,
                effect: Some(expected_effect.trim().to_owned()).filter(|s| !s.is_empty()),
            }
        }
        _ => ReviewDetails {
            action: ReviewAction::Click {
                button: crate::desktop::MouseButton::Left,
                count: 1,
            },
            target: Some(summary(update)),
            application: None,
            display: None,
            effect: None,
        },
    };
    std::sync::Arc::new(d)
}

fn semantic_browser_chord(target: &str) -> Option<Vec<String>> {
    let value: serde_json::Value = serde_json::from_str(target).ok()?;
    let action = value["action"].as_str()?;
    let modifier = crate::desktop::BROWSER_SHORTCUTS.0;
    let chord: Vec<String> = match action {
        "next" => vec![modifier.into(), "Tab".into()],
        "previous" => vec![modifier.into(), "Shift".into(), "Tab".into()],
        "close" => vec![modifier.into(), "w".into()],
        "new" => vec![modifier.into(), "t".into()],
        "select" => vec![modifier.into(), value["index"].as_u64()?.to_string()],
        _ => return None,
    };
    Some(chord)
}

// The frozen observation has no element identity. Require the same focus,
// display layout and image, allowing only small per-channel capture noise or
// a strictly isolated vertical blinking text caret.
// The human pointer can move independently of the target during confirmation.
pub(super) fn recheck(before: &Observation, after: &Observation) -> Gate {
    const MAX_CHANNEL_DRIFT: u8 = 8;
    if before.bounds != after.bounds
        || before.monitors != after.monitors
        || before.active_window != after.active_window
        || before.frame.dimensions() != after.frame.dimensions()
    {
        return Gate::Block(crate::ui_copy::ERR_DRIFT_CANCELLED.into());
    }
    if before.frame == after.frame {
        return Gate::Allow;
    }
    // Peripheral banners can animate while the foreground and UIA control
    // layout stay stable. Ignore those pixels only when the changed raster
    // lies outside every stable control; the review owner separately rechecks
    // the pinned target identity.
    if peripheral_ui_change(before, after, MAX_CHANNEL_DRIFT) {
        return Gate::Allow;
    }
    let (w, h) = before.frame.dimensions();
    let (mut left, mut top, mut right, mut bottom) = (w, h, 0, 0);
    let mut changed = 0u32;
    for row in 0..h {
        for col in 0..w {
            let a = before.frame.get_pixel(col, row).0;
            let b = after.frame.get_pixel(col, row).0;
            if (0..4).all(|i| a[i].abs_diff(b[i]) <= MAX_CHANNEL_DRIFT) {
                continue;
            }
            changed += 1;
            left = left.min(col);
            right = right.max(col + 1);
            top = top.min(row);
            bottom = bottom.max(row + 1);
            if right - left > 2 || bottom - top > 48 {
                return Gate::Block(crate::ui_copy::ERR_DRIFT_CANCELLED.into());
            }
        }
    }
    if changed == 0 || (bottom - top >= 4 && changed == (right - left) * (bottom - top)) {
        Gate::Allow
    } else {
        Gate::Block(crate::ui_copy::ERR_DRIFT_CANCELLED.into())
    }
}

fn peripheral_ui_change(before: &Observation, after: &Observation, max_drift: u8) -> bool {
    let before_elements = crate::models::som_elements(before);
    let after_elements = crate::models::som_elements(after);
    if before_elements.is_empty() || before_elements.len() != after_elements.len() {
        return false;
    }
    let mut controls = Vec::with_capacity(before_elements.len());
    for element in &before_elements {
        let Some(same) = after_elements.iter().find(|candidate| {
            candidate.uia_key == element.uia_key && candidate.bounds == element.bounds
        }) else {
            return false;
        };
        controls.push(same.bounds);
    }
    let Some(raster_controls) = controls
        .iter()
        .map(|bounds| raster_bounds(before.bounds, before.frame.dimensions(), *bounds))
        .collect::<Option<Vec<_>>>()
    else {
        return false;
    };

    let (w, h) = before.frame.dimensions();
    let mut changed = false;
    for row in 0..h {
        for col in 0..w {
            let a = before.frame.get_pixel(col, row).0;
            let b = after.frame.get_pixel(col, row).0;
            if (0..4).all(|i| a[i].abs_diff(b[i]) <= max_drift) {
                continue;
            }
            changed = true;
            if raster_controls.iter().any(|(left, top, right, bottom)| {
                col >= *left && col < *right && row >= *top && row < *bottom
            }) {
                return false;
            }
        }
    }
    changed
}

fn raster_bounds(screen: Rect, raster: (u32, u32), bounds: Rect) -> Option<(u32, u32, u32, u32)> {
    if screen.width == 0 || screen.height == 0 {
        return None;
    }
    let left = i64::from(bounds.x).max(i64::from(screen.x));
    let top = i64::from(bounds.y).max(i64::from(screen.y));
    let right = (i64::from(bounds.x) + i64::from(bounds.width))
        .min(i64::from(screen.x) + i64::from(screen.width));
    let bottom = (i64::from(bounds.y) + i64::from(bounds.height))
        .min(i64::from(screen.y) + i64::from(screen.height));
    if left >= right || top >= bottom {
        return None;
    }
    let x0 = left - i64::from(screen.x);
    let y0 = top - i64::from(screen.y);
    let x1 = right - i64::from(screen.x);
    let y1 = bottom - i64::from(screen.y);
    let width = i64::from(screen.width);
    let height = i64::from(screen.height);
    let frame_width = i64::from(raster.0);
    let frame_height = i64::from(raster.1);
    Some((
        (x0 * frame_width / width) as u32,
        (y0 * frame_height / height) as u32,
        ((x1 * frame_width + width - 1) / width).min(frame_width) as u32,
        ((y1 * frame_height + height - 1) / height).min(frame_height) as u32,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::WindowInfo;

    fn obs_with(frame: image::RgbaImage) -> Observation {
        Observation {
            observation_id: 1,
            captured_at: Instant::now(),
            bounds: Rect {
                x: 0,
                y: 0,
                width: frame.width(),
                height: frame.height(),
            },
            frame: Arc::new(frame),
            monitors: vec![],
            active_window: None,
            pointer: None,
            ui_elements: Vec::new(),
            redacted_regions: Vec::new(),
        }
    }

    #[test]
    fn recheck_ignores_isolated_vertical_caret_blink_but_blocks_other_edits() {
        let base = image::RgbaImage::from_pixel(64, 48, image::Rgba([10, 10, 10, 255]));
        let before = obs_with(base.clone());

        let mut caret = base.clone();
        for y in 10..26 {
            caret.put_pixel(20, y, image::Rgba([240, 240, 240, 255]));
        }
        assert_eq!(recheck(&before, &obs_with(caret)), Gate::Allow);

        let mut dot = base.clone();
        dot.put_pixel(20, 10, image::Rgba([240, 240, 240, 255]));
        assert!(matches!(
            recheck(&before, &obs_with(dot)),
            Gate::Block(reason) if reason == crate::ui_copy::ERR_DRIFT_CANCELLED
        ));

        let mut wide = base;
        for y in 10..26 {
            for x in 20..23 {
                wide.put_pixel(x, y, image::Rgba([240, 240, 240, 255]));
            }
        }
        assert!(matches!(
            recheck(&before, &obs_with(wide)),
            Gate::Block(reason) if reason == crate::ui_copy::ERR_DRIFT_CANCELLED
        ));
    }

    #[test]
    fn recheck_allows_peripheral_animation_outside_stable_controls() {
        let base = image::RgbaImage::from_pixel(64, 48, image::Rgba([10, 10, 10, 255]));
        let mut before = obs_with(base.clone());
        let active = WindowInfo {
            id: "steam".into(),
            title: "Steam".into(),
            app: Some("steam.exe".into()),
            editable: None,
            bounds: None,
            process_id: None,
            process_start_time: None,
        };
        before.active_window = Some(active);
        before.ui_elements.push(crate::desktop::UiElement {
            name: Some("Library".into()),
            automation_id: Some("library".into()),
            control_type: Some(50000),
            process_id: Some(7),
            bounds: Some(Rect {
                x: 8,
                y: 8,
                width: 20,
                height: 24,
            }),
            is_enabled: Some(true),
            ..Default::default()
        });

        let mut banner = base;
        for y in 4..13 {
            for x in 42..60 {
                banner.put_pixel(x, y, image::Rgba([240, 240, 240, 255]));
            }
        }
        let mut after = before.clone();
        after.observation_id = 2;
        after.frame = Arc::new(banner);
        assert_eq!(recheck(&before, &after), Gate::Allow);

        after.ui_elements.clear();
        assert!(matches!(
            recheck(&before, &after),
            Gate::Block(reason) if reason == crate::ui_copy::ERR_DRIFT_CANCELLED
        ));
    }

    #[test]
    fn progress_counts_a_dot_edit_but_not_a_caret_blink() {
        // The progress guard trusts compare_roi: a 4x4 dot appearing is real
        // progress, a blinking caret is not, and a disconnected glyph edit
        // (dot over stem, like a typed i) is progress too.
        let base = image::RgbaImage::from_pixel(200, 200, image::Rgba([10, 10, 10, 255]));
        let before = obs_with(base.clone());
        let paint = |blocks: &[(u32, u32, u32, u32)]| {
            let mut frame = base.clone();
            for &(x, y, w, h) in blocks {
                for row in y..y + h {
                    for col in x..x + w {
                        frame.put_pixel(col, row, image::Rgba([240, 240, 240, 255]));
                    }
                }
            }
            obs_with(frame)
        };
        assert!(progressed(&before, &paint(&[(50, 40, 4, 4)])));
        assert!(progressed(
            &before,
            &paint(&[(50, 40, 2, 2), (50, 44, 2, 10)])
        ));
        assert!(!progressed(&before, &paint(&[(50, 40, 2, 16)])));
    }

    fn move_to(x: f64, y: f64) -> Update {
        Update::Ready(Action::Move {
            target: Target::Point(NormPoint { x, y }),
        })
    }

    #[test]
    fn moves_count_as_progress_without_cursor_pixels_and_repeats_stay_guarded() {
        let stable = obs_with(image::RgbaImage::from_pixel(
            64,
            48,
            image::Rgba([10, 10, 10, 255]),
        ));
        let mut progress = ProgressGuard::default();
        for _ in 0..4 {
            assert!(progressed_for(true, &stable, &stable));
            assert!(!progress.record(ActionProgress::Compared(progressed_for(
                true, &stable, &stable,
            ))));
            assert_eq!(progress.ineffective, 0);
        }

        let mut repeats = RepeatGuard::default();
        assert!(!repeats.blocks(&move_to(0.2, 0.3)));
        assert!(!repeats.blocks(&move_to(0.3, 0.4)));
        for index in 0..3 {
            assert_eq!(repeats.blocks(&move_to(0.3, 0.4)), index == 2);
        }
    }

    fn click(x: f64, y: f64, button: MouseButton, count: u8) -> Update {
        Update::Ready(Action::Click {
            target: Target::Point(NormPoint { x, y }),
            button,
            count,
        })
    }

    #[test]
    fn explicit_browser_and_window_actions_skip_standard_review_but_raw_chords_do_not() {
        for intent in ["browser_tab", "close_tab", "switch_tab", "new_tab"] {
            assert!(!requires_review(&Update::SemanticAction {
                intent: intent.into(),
                target: r#"{"action":"close"}"#.into(),
                expected_effect: "Close browser tab".into(),
            }));
        }
        assert!(!requires_review(&Update::SemanticAction {
            intent: "close_window".into(),
            target: "Opera".into(),
            expected_effect: "Close the window".into(),
        }));

        for chord in [
            vec!["Ctrl".into(), "Q".into()],
            vec!["Ctrl".into(), "Shift".into(), "W".into()],
            vec!["Alt".into(), "F4".into()],
            vec!["Delete".into()],
        ] {
            assert!(requires_review(&Update::Ready(Action::Key { chord })));
        }
    }

    #[test]
    fn neighboring_point_clicks_keep_the_streak_even_after_a_block() {
        let mut guard = RepeatGuard::default();
        for step in 0..5 {
            let offset = f64::from(step) * 0.004;
            let update = click(0.25 + offset, 0.5 - offset, MouseButton::Left, 1);
            assert_eq!(guard.blocks(&update), step >= 3);
        }

        let mut boundary = RepeatGuard::default();
        for step in 0..4 {
            let x = if step < 3 { 0.25 } else { 0.258 };
            assert_eq!(
                boundary.blocks(&click(x, 0.5, MouseButton::Left, 1)),
                step == 3
            );
        }
    }

    #[test]
    fn either_axis_button_or_count_can_break_a_point_click_streak() {
        let original = click(0.25, 0.5, MouseButton::Left, 1);
        for different in [
            click(0.259, 0.5, MouseButton::Left, 1),
            click(0.25, 0.509, MouseButton::Left, 1),
            click(0.25, 0.5, MouseButton::Right, 1),
            click(0.25, 0.5, MouseButton::Left, 2),
        ] {
            let mut guard = RepeatGuard::default();
            for _ in 0..3 {
                assert!(!guard.blocks(&original));
            }
            assert!(!guard.blocks(&different));
            assert!(!guard.blocks(&original));
        }
    }

    #[test]
    fn destructive_splits_camel_case_and_uppercase_acronym_identifiers() {
        assert!(destructive("BuyNowButton"));
        assert!(destructive("DeleteAccount"));
        assert!(destructive("URLDeleteAccount"));
        assert!(destructive("UIAPayButton"));
        assert!(destructive("HTTPSendRequest"));
        assert!(!destructive("OpenLibraryButton"));
        assert!(!destructive("URLNavigationBar"));
    }
}
