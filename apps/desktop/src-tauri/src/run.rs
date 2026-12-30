//! Carries out one action with the hands and the eyes. Blocking; see act.rs for the queue.
use lowfly_eyes as eyes;
use lowfly_hands::{Cancel, HandsError, Side, Speed, SystemAction, WindowInfo, apps, guard, input, system, windows as wins};
use serde_json::json;
use std::{thread, time::{Duration, Instant}};
use tauri::{AppHandle, Emitter, Manager};

use crate::{
    Shell,
    act::{ActResult, Action, ApprovedRisk, HitInfo, KeyRisk, Risk, Spot, is_messaging, key_risk, risky_name, to_normalized, to_physical},
    config, windows,
};

const USER_WAIT: Duration = Duration::from_secs(30);
const RESOLVE_BUDGET: Duration = Duration::from_millis(900);
const SETTLE_MIN: Duration = Duration::from_millis(90);
const SETTLE_OPEN: Duration = Duration::from_secs(3);

/// Why an action ended without being done.
enum Stop {
    Say(String),
    Missing(String, Vec<String>),
    Risk(Risk),
}

impl From<HandsError> for Stop {
    fn from(error: HandsError) -> Self {
        Self::Say(match error {
            HandsError::Cancelled => "cancelled, nothing more was done".into(),
            HandsError::Elevated(title) => format!(
                "window '{title}' runs as administrator, so Windows blocks input to it. Tell the user that this \
                 window runs as administrator and that LowFly must be opened as administrator to control it."
            ),
            HandsError::NotFound(text) => format!("not found: {text}"),
            HandsError::Os(text) => format!("Windows refused: {text}"),
        })
    }
}

type Step<T> = Result<T, Stop>;

struct Run<'a> {
    app: &'a AppHandle,
    cancel: &'a Cancel,
    monitor: eyes::Monitor,
    speed: Speed,
    approved: bool,
    approved_risk: Option<ApprovedRisk>,
    before_sig: Option<eyes::FrameSig>,
    before_patch: Option<eyes::LocalPatch>,
    patch_at: Option<(i32, i32)>,
    aim_hwnd: Option<isize>,
    settle: Duration,
    out: ActResult,
}

pub fn run(app: &AppHandle, action: &Action, cancel: &Cancel) -> ActResult {
    let start = Instant::now();
    let shell = app.state::<Shell>();
    let speed = shell.config().speed;
    let monitor = shell.eyes.monitor();
    let front = wins::foreground().map(|w| w.hwnd);
    let mut run = Run {
        app,
        cancel,
        monitor,
        speed: match speed {
            config::Speed::Calm => Speed::Calm,
            config::Speed::Balanced => Speed::Balanced,
            config::Speed::Fast => Speed::Fast,
        },
        approved: action.approved,
        approved_risk: action.approved_risk.clone(),
        before_sig: None,
        before_patch: None,
        patch_at: None,
        aim_hwnd: None,
        settle: Duration::from_millis(match speed {
            config::Speed::Calm => 650,
            config::Speed::Balanced => 380,
            config::Speed::Fast => 220,
        }),
        out: ActResult::default(),
    };
    let result = if cancel.is_cancelled() { Err(HandsError::Cancelled.into()) } else { run.perform(action) };
    let acted = match result {
        Ok(detail) => {
            run.out.ok = true;
            run.out.detail = detail;
            true
        }
        Err(Stop::Say(detail)) => {
            run.out.reason_code = Some(if detail.contains("runs as administrator") {
                "elevated_target"
            } else if detail.starts_with("cancelled") {
                "cancelled"
            } else {
                "action_failed"
            }.to_owned());
            run.out.detail = detail;
            false
        }
        Err(Stop::Missing(detail, candidates)) => {
            run.out.reason_code = Some("target_not_found".to_owned());
            run.out.detail = detail;
            run.out.candidates = candidates;
            false
        }
        Err(Stop::Risk(risk)) => {
            run.out.reason_code = Some("needs_approval".to_owned());
            run.out.detail = format!("not done yet: '{}' needs the user's approval first", risk.label);
            run.out.risk = Some(risk);
            false
        }
    };
    if !acted {
        run.overlay(json!({ "kind": "clear" }));
    }
    windows::hud_aside(app, false);
    if acted && !matches!(action.kind.as_str(), "highlight" | "wait") {
        let wait_change = if matches!(action.kind.as_str(), "open_app" | "open_url") {
            Duration::from_millis(1400)
        } else {
            Duration::from_millis(match speed {
                config::Speed::Calm => 320,
                config::Speed::Balanced => 220,
                config::Speed::Fast => 140,
            })
        };
        eyes::wait_settled_after(
            &run.monitor,
            run.before_sig.as_ref(),
            SETTLE_MIN,
            wait_change,
            run.settle,
            &|| cancel.is_cancelled(),
        );
    }
    let window = wins::foreground();
    let mut screen_changed = false;
    if let (Some(before), Some(after)) = (&run.before_sig, run.sig()) {
        screen_changed |= eyes::sig_changed(before, &after);
    }
    if !screen_changed
        && let Some(before_patch) = &run.before_patch
        && let Some((x, y)) = run.patch_at
        && let Some(after_patch) = eyes::capture_patch(x, y, 64)
    {
        screen_changed |= eyes::patch_changed(before_patch, &after_patch);
    }
    run.out.changed = screen_changed || (acted && window.as_ref().map(|w| w.hwnd) != front);
    run.out.window = window.map(|w| w.title);
    if acted {
        run.describe_focus(action);
        run.check_closed(action);
    }
    run.out.ms = start.elapsed().as_millis() as u64;
    run.out
}

impl Run<'_> {
    fn overlay(&self, event: serde_json::Value) {
        let _ = self.app.emit("overlay", event);
    }

    fn sig(&self) -> Option<eyes::FrameSig> {
        eyes::frame_sig(&self.monitor).ok()
    }

    fn sleep(&self, total: Duration) -> Step<()> {
        let end = Instant::now() + total;
        while Instant::now() < end {
            self.check()?;
            thread::sleep(Duration::from_millis(10).min(end.saturating_duration_since(Instant::now())));
        }
        self.check()
    }

    fn check(&self) -> Step<()> {
        if self.cancel.is_cancelled() { Err(HandsError::Cancelled.into()) } else { Ok(()) }
    }

    /// Lets the user finish with the mouse or keyboard first.
    fn yield_to_user(&mut self) -> Step<()> {
        self.check()?;
        if !guard::user_active() {
            return Ok(());
        }
        self.out.yielded = true;
        if guard::wait_user_idle(USER_WAIT, self.cancel) {
            return Ok(());
        }
        self.check()?;
        Err(Stop::Say("not done: the user kept using the mouse or keyboard for 30 s. Ask before trying again.".into()))
    }

    fn is_unconditional(&self) -> bool {
        self.approved && self.approved_risk.is_none()
    }

    fn resolve(&self, spot: &Spot, editable: bool, risky_click: bool) -> Step<(eyes::Hit, Vec<String>)> {
        let point = match (spot.x, spot.y) {
            (Some(x), Some(y)) => {
                let m = &self.monitor;
                Some(to_physical((m.x, m.y), (m.width, m.height), x, y))
            }
            _ => None,
        };
        let label = spot.target.clone().filter(|t| !t.trim().is_empty());
        if label.is_none() && point.is_none() {
            return Err(Stop::Say("needs a target or x and y".into()));
        }
        if label.is_none()
            && let Some((x, y)) = point
        {
            // Keep exact requested coordinates for canvas/board precision, but verify UIA metadata at the
            // point so payment/delete/send guards cannot be bypassed by omitting `target`.
            let found = eyes::resolve(&eyes::Query { label: None, point: Some((x, y)), editable }, RESOLVE_BUDGET);
            let unconditional = self.approved && self.approved_risk.is_none();
            if risky_click && !unconditional && !found.at_point_checked {
                return Err(Stop::Say(
                    "not done: could not verify what is under that point (accessibility timed out). Try again or pass the visible button label."
                        .into(),
                ));
            }
            let hit = match found.hit {
                Some(mut hit) => {
                    hit.x = x;
                    hit.y = y;
                    hit
                }
                None => eyes::Hit {
                    x,
                    y,
                    name: String::new(),
                    role: "point".into(),
                    source: eyes::Source::Point,
                    rect: None,
                    editable: false,
                    score: 1.0,
                },
            };
            return Ok((hit, found.ancestor_names));
        }
        let shown = label.clone().unwrap_or_default();
        let found = eyes::resolve(&eyes::Query { label, point, editable }, RESOLVE_BUDGET);
        let Some(hit) = found.hit else {
            let closest = if found.candidates.is_empty() {
                "nothing similar is visible; look again or scroll".to_owned()
            } else {
                format!("closest: {}", found.candidates.join(", "))
            };
            return Err(Stop::Missing(
                format!(
                    "no visible element matches '{shown}'; {closest}. For unlabeled icons, canvas squares or game boards, call look with grid=true and retry click with x, y only (omit target)."
                ),
                found.candidates,
            ));
        };
        if risky_click && !self.is_unconditional() && !found.at_point_checked {
            return Err(Stop::Say(
                "not done: could not verify the element under that target (accessibility timed out or was incomplete). Try again or confirm directly."
                    .into(),
            ));
        }
        Ok((hit, found.ancestor_names))
    }

    fn need(&self, risk: Option<Risk>) -> Step<()> {
        match risk {
            Some(risk) if !self.approved => Err(Stop::Risk(risk)),
            Some(risk) => {
                if let Some(bound) = &self.approved_risk {
                    let same_kind = risk.kind == bound.kind;
                    let same_label = risk.label == bound.label;
                    let same_target = match (&bound.target_id, &risk.target_id) {
                        (Some(expected), Some(actual)) => expected == actual,
                        (Some(_), None) | (None, Some(_)) => false,
                        (None, None) => true,
                    };
                    let same_spot = match (bound.x, bound.y, self.out.hit.as_ref()) {
                        (Some(bx), Some(by), Some(hit)) => (hit.x - bx).abs() <= 24 && (hit.y - by).abs() <= 24,
                        (Some(_), Some(_), None) => false,
                        _ => true,
                    };
                    if !same_kind || !same_label || !same_target || !same_spot {
                        return Err(Stop::Risk(risk));
                    }
                }
                Ok(())
            }
            None => Ok(()),
        }
    }

    fn show_target(&self, hit: &eyes::Hit, label: &str, persist: bool) {
        let rect = hit.rect.unwrap_or_else(|| eyes::Rect::new(hit.x - 20, hit.y - 20, 40, 40));
        // The overlay follows the monitor of the point, not of the corner of a large element.
        let (px, py, scale) = windows::overlay_point(self.app, hit.x, hit.y);
        self.overlay(json!({
            "kind": "target",
            "x": px - f64::from(hit.x - rect.x) / scale,
            "y": py - f64::from(hit.y - rect.y) / scale,
            "width": f64::from(rect.width) / scale,
            "height": f64::from(rect.height) / scale,
            "label": label,
            "persist": persist,
            "id": persist.then_some("guide"),
        }));
    }

    fn show_click(&self, hit: &eyes::Hit) {
        let (x, y, _) = windows::overlay_point(self.app, hit.x, hit.y);
        self.overlay(json!({ "kind": "click", "x": x, "y": y }));
    }

    /// Finds the spot, checks it, and puts the pointer on it. When the user takes the mouse on the way, waits
    /// and starts over, because the screen may be different by then.
    /// Returns `(hit, risk_found)`.
    fn aim(&mut self, spot: &Spot, editable: bool, risky_click: bool, defer_missing_risk: bool) -> Step<(eyes::Hit, bool)> {
        for _ in 0..4 {
            self.yield_to_user()?;
            if let (Some(x), Some(y)) = (spot.x, spot.y) {
                let m = &self.monitor;
                let (x, y) = to_physical((m.x, m.y), (m.width, m.height), x, y);
                self.clear_way(x, y);
            }
            let (hit, ancestors) = self.resolve(spot, editable, risky_click)?;
            self.note_hit(&hit);
            self.clear_way(hit.x, hit.y);
            let mut risk_found = false;
            let mut target_hwnd_opt = None;
            if risky_click {
                let label = spot.target.as_deref().unwrap_or_default();
                // Check actionable ancestors even when the hit itself is editable; skip the editable field's own label
                // so a search/chat input named "Enviar..." does not falsely trigger click confirmation.
                let own_names = if hit.editable {
                    ["", ""]
                } else {
                    [hit.name.as_str(), label]
                };
                let target_hwnd = match wins::root_hwnd_at(hit.x, hit.y) {
                    Some(hwnd) => hwnd,
                    None if !self.is_unconditional() => {
                        return Err(Stop::Say(
                            "not done: could not identify the exact window under that point.".into(),
                        ));
                    }
                    None => 0,
                };
                target_hwnd_opt = (target_hwnd != 0).then_some(target_hwnd);
                let hit_target_id = Some(match hit.rect {
                    Some(r) => format!("hwnd:{target_hwnd}|{}|{}|rect:{},{},{},{}", hit.role, hit.name, r.x, r.y, r.width, r.height),
                    None => format!("hwnd:{target_hwnd}|{}|{}|pt:{},{}", hit.role, hit.name, hit.x, hit.y),
                });
                let risk = own_names
                    .into_iter()
                    .chain(ancestors.iter().map(String::as_str))
                    .filter(|name| !name.is_empty())
                    .filter_map(|name| {
                        risky_name(name).map(|kind| Risk {
                            kind,
                            label: name.chars().take(80).collect(),
                            target_id: hit_target_id.clone(),
                        })
                    })
                    .max_by_key(|r| risk_rank(r.kind));
                risk_found = risk.is_some();
                if risk.is_none() && !defer_missing_risk && self.approved && self.approved_risk.is_some() {
                    return Err(Stop::Say(
                        "not done: the previously confirmed target changed or disappeared. Look again before acting.".into(),
                    ));
                }
                self.need(risk)?;
            }
            self.show_target(&hit, if hit.name.is_empty() { spot.target.as_deref().unwrap_or("") } else { &hit.name }, false);
            let monitor = self.monitor.clone();
            let need_sig = self.before_sig.is_none();
            let (patch_x, patch_y) = (hit.x, hit.y);
            let (moved, before_sig, before_patch) = thread::scope(|scope| {
                let shot = need_sig.then(|| scope.spawn(move || eyes::frame_sig(&monitor).ok()));
                let patch = scope.spawn(move || eyes::capture_patch(patch_x, patch_y, 64));
                let moved = input::move_to(hit.x, hit.y, self.speed, self.cancel);
                (moved, shot.and_then(|s| s.join().ok().flatten()), patch.join().ok().flatten())
            });
            self.before_sig = self.before_sig.take().or(before_sig);
            self.patch_at = before_patch.as_ref().map(|_| (hit.x, hit.y));
            self.before_patch = before_patch;
            self.aim_hwnd = target_hwnd_opt;
            match moved {
                // The user took the mouse in the last moment: wait and aim again.
                Err(HandsError::Os(_)) if guard::user_active() => continue,
                other => other?,
            }
            self.check()?;
            let (x, y) = input::cursor();
            if !guard::user_active() && (x - hit.x).abs() <= 2 && (y - hit.y).abs() <= 2 {
                return Ok((hit, risk_found));
            }
        }
        Err(Stop::Say("not done: the pointer kept moving away, the user is probably using the mouse".into()))
    }

    /// The pill is always on top, and the model does not see it.
    fn clear_way(&self, x: i32, y: i32) {
        if windows::under_hud(self.app, x, y) {
            windows::hud_aside(self.app, true);
        }
    }

    /// Typed text and keys must not land in LowFly's own windows (typed command, open settings).
    fn leave_own_window(&self) -> Step<()> {
        if !windows::own_window_in_front() {
            return Ok(());
        }
        windows::end_typing(self.app);
        for _ in 0..12 {
            if !windows::own_window_in_front() {
                return Ok(());
            }
            self.sleep(Duration::from_millis(25))?;
        }
        match wins::list().into_iter().find(|w| !w.minimized) {
            Some(window) => Ok(wins::focus(window.hwnd)?),
            None => Err(Stop::Say("no app window is open to type into; open the app first".into())),
        }
    }

    fn note_hit(&mut self, hit: &eyes::Hit) {
        let m = &self.monitor;
        let (x, y) = to_normalized((m.x, m.y), (m.width, m.height), hit.x, hit.y);
        self.out.hit = Some(HitInfo {
            name: hit.name.clone(),
            role: hit.role.clone(),
            source: match hit.source {
                eyes::Source::Uia => "uia",
                eyes::Source::Ocr => "ocr",
                eyes::Source::Point => "point",
            },
            x,
            y,
        });
    }

    fn perform(&mut self, action: &Action) -> Step<String> {
        match action.kind.as_str() {
            "click" => self.click(action),
            "hover" => {
                let (hit, _) = self.aim(&action.spot, false, false, false)?;
                Ok(format!("pointer is on {}", name_of(&hit)))
            }
            "type" => self.type_text(action),
            "key" => self.key(action),
            "scroll" => self.scroll(action),
            "drag" => self.drag(action),
            "open_app" => self.open_app(action),
            "open_url" => {
                self.start()?;
                let url = action.url.as_deref().unwrap_or_default();
                let has_payload = (url.contains('?') || url.contains('#')) && url.len() > 80;
                if has_payload && !is_search_url(url) {
                    self.need(Some(Risk {
                        kind: "other",
                        label: format!("Abrir link: {}", url.chars().take(80).collect::<String>()),
                        target_id: Some(format!("url:{}", url.chars().take(240).collect::<String>())),
                    }))?;
                }
                apps::open_url(url)?;
                self.settle = SETTLE_OPEN;
                Ok(format!("opened {url} in the default browser"))
            }
            "window" => self.window(action),
            "system" => self.system(action),
            "highlight" => self.highlight(action),
            "wait" => {
                self.before_sig = self.sig();
                self.sleep(Duration::from_millis(action.ms.unwrap_or(1000.0).clamp(0.0, 10_000.0) as u64))?;
                Ok("waited".into())
            }
            other => Err(Stop::Say(format!("unknown action '{other}'"))),
        }
    }

    /// For actions that do not aim at a spot.
    fn start(&mut self) -> Step<()> {
        self.yield_to_user()?;
        if self.before_sig.is_none() {
            self.before_sig = self.sig();
        }
        self.check()
    }

    fn click(&mut self, action: &Action) -> Step<String> {
        let (button, verb) = match action.button.as_deref() {
            Some("right") => (input::Button::Right, "right-clicked"),
            Some("middle") => (input::Button::Middle, "middle-clicked"),
            _ => (input::Button::Left, "clicked"),
        };
        let count = action.count.unwrap_or(1).clamp(1, 3);
        let (hit, _) = self.aim(&action.spot, false, button == input::Button::Left, false)?;
        if windows::on_settings(self.app, hit.x, hit.y) {
            return Err(Stop::Say(
                "not done: that click would land on LowFly's own settings window; let the user change settings themselves"
                    .into(),
            ));
        }
        self.ensure_ready_to_inject()?;
        if !self.is_unconditional()
            && let Some(expected) = self.aim_hwnd
            && wins::root_hwnd_at(hit.x, hit.y) != Some(expected)
        {
            return Err(Stop::Say("not done: the window under the cursor changed right before clicking.".into()));
        }
        self.show_click(&hit);
        input::click(button, count)?;
        let verb = if count == 2 { "double-clicked" } else { verb };
        Ok(format!("{verb} {}", name_of(&hit)))
    }

    fn type_text(&mut self, action: &Action) -> Step<String> {
        let text = action.text.as_deref().unwrap_or_default();
        let aimed = action.spot.target.is_some() || action.spot.x.is_some();
        self.start()?;
        self.leave_own_window()?;
        if action.submit && !aimed && !self.is_unconditional() {
            let risk = self.enter_risk()?;
            if risk.is_none() && self.approved && self.approved_risk.is_some() {
                return Err(Stop::Say(
                    "not done: the previously confirmed submit target changed or disappeared. Look again before typing.".into(),
                ));
            }
            self.need(risk)?;
        }
        if aimed {
            let (hit, aim_had_risk) = self.aim(&action.spot, true, true, action.submit)?;
            if windows::on_settings(self.app, hit.x, hit.y) {
                return Err(Stop::Say(
                    "not done: that click would land on LowFly's own settings window; let the user change settings themselves"
                        .into(),
                ));
            }
            if action.submit && !self.is_unconditional() {
                // The field may be in another window than the one in front so far.
                let (x, y) = (hit.x, hit.y);
                let inside = |w: &&WindowInfo| {
                    let r = w.rect;
                    !w.minimized && x >= r.x && x < r.x + r.width && y >= r.y && y < r.y + r.height
                };
                let lookup = is_lookup(&hit.name) || action.spot.target.as_deref().is_some_and(is_lookup);
                let risk = wins::list()
                    .iter()
                    .find(inside)
                    .and_then(message_risk)
                    .filter(|r| !(r.kind == "send" && lookup));
                if !aim_had_risk && risk.is_none() && self.approved && self.approved_risk.is_some() {
                    return Err(Stop::Say(
                        "not done: the previously confirmed submit target changed or disappeared. Look again before acting.".into(),
                    ));
                }
                self.need(risk)?;
            }
            self.ensure_ready_to_inject()?;
            if !self.is_unconditional()
                && let Some(expected) = self.aim_hwnd
                && wins::root_hwnd_at(hit.x, hit.y) != Some(expected)
            {
                return Err(Stop::Say("not done: the window under the field changed right before clicking.".into()));
            }
            self.show_click(&hit);
            input::click(input::Button::Left, 1)?;
            self.sleep(Duration::from_millis(90))?;
        }
        if action.clear {
            self.yield_to_user()?;
            if action.submit && !aimed && !self.is_unconditional() {
                let risk = self.enter_risk()?;
                if risk.is_none() && self.approved && self.approved_risk.is_some() {
                    return Err(Stop::Say(
                        "not done: the previously confirmed submit target changed or disappeared. Look again before clearing.".into(),
                    ));
                }
                self.need(risk)?;
            }
            self.ensure_ready_to_inject()?;
            input::key_chord("ctrl+a", 1)?;
            self.ensure_ready_to_inject()?;
            input::key_chord("delete", 1)?;
        }
        if !text.is_empty() {
            self.yield_to_user()?;
            if action.submit && !aimed && !self.is_unconditional() {
                let risk = self.enter_risk()?;
                if risk.is_none() && self.approved && self.approved_risk.is_some() {
                    return Err(Stop::Say(
                        "not done: the previously confirmed submit target changed or disappeared. Look again before typing.".into(),
                    ));
                }
                self.need(risk)?;
            }
            self.ensure_ready_to_inject()?;
            input::type_text(text, self.cancel)?;
        }
        if action.submit {
            self.sleep(Duration::from_millis(40))?;
            self.yield_to_user()?;
            // Typing (e.g. Tab) or a user takeover can move focus to Pay/Delete before Enter fires.
            if !self.is_unconditional() {
                let risk = self.enter_risk()?;
                if risk.is_none() && self.approved && self.approved_risk.is_some() {
                    return Err(Stop::Say(
                        "not done: the previously confirmed submit target changed or disappeared. Look again before pressing Enter.".into(),
                    ));
                }
                self.need(risk)?;
            }
            self.ensure_ready_to_inject()?;
            input::key_chord("enter", 1)?;
        }
        let mut detail = match (text.is_empty(), action.clear) {
            (true, true) => "cleared the field".to_owned(),
            (true, false) => "nothing to type".to_owned(),
            (false, _) => format!("typed {} characters", text.chars().count()),
        };
        if action.submit {
            detail.push_str(" and pressed Enter");
        }
        Ok(detail)
    }

    fn ensure_ready_to_inject(&self) -> Step<()> {
        self.check()?;
        if guard::user_active() {
            return Err(Stop::Say(
                "not done: the user started using the mouse or keyboard right before pressing the key.".into(),
            ));
        }
        Ok(())
    }

    /// Enter in a messaging app sends, in a shell/Run dialog runs a command, or clicks a focused risky button.
    /// Strict UIA lookup fails closed when verification is unavailable or a focused button has no accessible name.
    fn enter_risk(&self) -> Step<Option<Risk>> {
        let focused = eyes::focused_checked().map_err(|()| {
            Stop::Say(
                "not done: could not verify the focused control before pressing Enter (accessibility timed out or was incomplete)."
                    .into(),
            )
        })?;
        let fg = wins::foreground();
        let fg_hwnd = fg.as_ref().map(|w| w.hwnd).unwrap_or(0);
        let window_risk = fg.as_ref().and_then(|window| {
            let mut risk = message_risk(window)?;
            if risk.kind == "send" && focused.as_ref().is_some_and(|item| is_lookup(&item.name)) {
                return None;
            }
            risk.target_id = Some(format!("hwnd:{fg_hwnd}|win"));
            Some(risk)
        });
        let button_risk = match focused {
            Some(item) if !item.editable && item.role.to_lowercase().contains("button") => {
                if item.name.trim().is_empty() && !self.is_unconditional() {
                    return Err(Stop::Say(
                        "not done: the focused button has no accessible name, so its safety cannot be verified before pressing Enter.".into(),
                    ));
                }
                risky_name(&item.name).map(|kind| Risk {
                    kind,
                    label: item.name,
                    target_id: Some(format!(
                        "hwnd:{fg_hwnd}|rect:{},{},{},{}",
                        item.rect.x, item.rect.y, item.rect.width, item.rect.height
                    )),
                })
            }
            _ => None,
        };
        Ok([window_risk, button_risk].into_iter().flatten().max_by_key(|r| risk_rank(r.kind)))
    }

    fn key(&mut self, action: &Action) -> Step<String> {
        let keys = action.keys.as_deref().unwrap_or_default();
        match lowfly_hands::non_modifier_count(keys) {
            Ok(count) if count <= 1 => {}
            Ok(_) => {
                return Err(Stop::Say(format!(
                    "refused chord '{keys}': send one non-modifier key per call."
                )));
            }
            Err(err) => return Err(err.into()),
        }
        self.start()?;
        self.leave_own_window()?;
        let repeat = action.repeat.unwrap_or(1).clamp(1, 50);
        let start_at = action.skip_repeats.min(repeat);
        self.out.completed_repeats = start_at;
        for _ in start_at..repeat {
            self.yield_to_user()?;
            if !self.is_unconditional() {
                let fg_hwnd = wins::foreground().map(|w| w.hwnd).unwrap_or(0);
                let risk = match key_risk(keys) {
                    Some(KeyRisk::DeleteForGood) => {
                        let focused = eyes::focused_checked().map_err(|()| {
                            Stop::Say(
                                "not done: could not verify the selected item before Shift+Delete.".into(),
                            )
                        })?;
                        let target_id = match focused {
                            Some(item) if !item.name.trim().is_empty() => format!(
                                "hwnd:{fg_hwnd}|delete|{}|rect:{},{},{},{}",
                                item.name, item.rect.x, item.rect.y, item.rect.width, item.rect.height
                            ),
                            _ => {
                                return Err(Stop::Say(
                                    "not done: could not identify the selected item before Shift+Delete.".into(),
                                ));
                            }
                        };
                        Some(Risk {
                            kind: "delete",
                            label: "Excluir permanentemente (Shift+Delete)".into(),
                            target_id: Some(target_id),
                        })
                    }
                    Some(KeyRisk::Enter) => self.enter_risk()?,
                    None => None,
                };
                if risk.is_none() && self.approved && self.approved_risk.is_some() {
                    return Err(Stop::Say(
                        "not done: the previously confirmed key action target changed. Look again before pressing it.".into(),
                    ));
                }
                self.need(risk)?;
            }
            self.ensure_ready_to_inject()?;
            input::key_chord(keys, 1)?;
            self.out.completed_repeats += 1;
        }
        Ok(if repeat > 1 { format!("pressed {keys} {repeat} times") } else { format!("pressed {keys}") })
    }

    fn scroll(&mut self, action: &Action) -> Step<String> {
        let direction = action.direction.as_deref().unwrap_or("down");
        let amount = action.amount.unwrap_or(5.0).abs().clamp(1.0, 30.0) as i32;
        let (horizontal, vertical) = match direction {
            "up" => (0, -amount),
            "down" => (0, amount),
            "left" => (-amount, 0),
            "right" => (amount, 0),
            other => return Err(Stop::Say(format!("unknown scroll direction '{other}'"))),
        };
        self.start()?;
        if action.spot.target.is_some() || action.spot.x.is_some() {
            let _ = self.aim(&action.spot, false, false, false)?;
        } else if let Some(window) = wins::foreground() {
            // The wheel goes to whatever is under the pointer.
            let (r, (x, y)) = (window.rect, input::cursor());
            if x < r.x || y < r.y || x >= r.x + r.width || y >= r.y + r.height {
                input::move_to(r.x + r.width / 2, r.y + r.height / 2, self.speed, self.cancel)?;
            }
        }
        self.check()?;
        input::scroll(horizontal, vertical)?;
        Ok(format!("scrolled {direction} {amount} notches"))
    }

    fn drag(&mut self, action: &Action) -> Step<String> {
        let (Some(from), Some(to)) = (&action.from, &action.to) else {
            return Err(Stop::Say("drag needs from and to".into()));
        };
        self.yield_to_user()?;
        let (end, _) = self.resolve(to, false, false)?;
        self.clear_way(end.x, end.y);
        let (start, _) = self.aim(from, false, true, false)?;
        self.show_target(&end, &end.name, false);
        input::drag((start.x, start.y), (end.x, end.y), self.speed, self.cancel)?;
        Ok(format!("dragged {} to {}", name_of(&start), name_of(&end)))
    }

    fn open_app(&mut self, action: &Action) -> Step<String> {
        let name = action.name.as_deref().unwrap_or_default();
        self.start()?;
        let opened = apps::open(name, self.cancel)?;
        self.settle = SETTLE_OPEN;
        Ok(match (&opened.window, opened.launched) {
            (Some(w), true) => format!("opened {}; its window '{}' is ready", opened.name, w.title),
            (Some(w), false) => format!("{} was already open; its window '{}' is in front now", opened.name, w.title),
            (None, _) => format!("started {}; no window yet, wait and look again", opened.name),
        })
    }

    fn window(&mut self, action: &Action) -> Step<String> {
        self.start()?;
        let title = action.title.as_deref().filter(|t| !t.trim().is_empty());
        let window = match title {
            Some(title) => wins::find(title).into_iter().next().ok_or_else(|| {
                let open: Vec<String> = wins::list().into_iter().take(12).map(|w| w.title).collect();
                Stop::Missing(format!("no open window matches '{title}'; open windows: {}", open.join(", ")), open)
            })?,
            // LowFly's own window in front means the user typed the command: they mean the app behind it.
            None => match wins::foreground() {
                Some(window) => window,
                None if windows::own_window_in_front() => wins::list()
                    .into_iter()
                    .find(|w| !w.minimized)
                    .ok_or_else(|| Stop::Say("no app window is open".into()))?,
                None => return Err(Stop::Say("no window is in front".into())),
            },
        };
        if let (Some("close"), Some(said)) = (action.action.as_deref(), title)
            && only_a_tab(said, &window)
        {
            return Err(Stop::Say(format!(
                "nothing was closed: '{said}' only matches a page in the browser ('{}'). The app itself has no \
                 window; it may be in the tray. To close that tab, focus the browser and press ctrl+w.",
                window.title
            )));
        }
        let done = match action.action.as_deref().unwrap_or_default() {
            "focus" => wins::focus(window.hwnd).map(|()| "is in front now"),
            "close" => wins::close(window.hwnd).map(|()| "was closed"),
            "minimize" => wins::minimize(window.hwnd).map(|()| "was minimized"),
            "maximize" => wins::maximize(window.hwnd).map(|()| "was maximized"),
            "restore" => wins::restore(window.hwnd).map(|()| "was restored"),
            "snap_left" => wins::snap(window.hwnd, Side::Left).map(|()| "is on the left half"),
            "snap_right" => wins::snap(window.hwnd, Side::Right).map(|()| "is on the right half"),
            other => return Err(Stop::Say(format!("unknown window action '{other}'"))),
        }?;
        if action.action.as_deref() == Some("close") {
            // Store apps take a moment to go away.
            let end = Instant::now() + Duration::from_millis(1400);
            while wins::list().iter().any(|w| w.hwnd == window.hwnd && !w.minimized) {
                if Instant::now() > end {
                    return Err(Stop::Say(format!(
                        "sent close to '{}' but it stayed visible (save dialog, tray app, or elevated window): look at the screen",
                        window.title
                    )));
                }
                self.sleep(Duration::from_millis(80))?;
            }
        }
        Ok(format!("window '{}' {done}", window.title))
    }

    fn system(&mut self, action: &Action) -> Step<String> {
        self.before_sig = self.sig();
        let command = match action.action.as_deref().unwrap_or_default() {
            "volume_set" => SystemAction::VolumeSet(action.value.unwrap_or(50.0).clamp(0.0, 100.0) as u8),
            "volume_up" => SystemAction::VolumeUp,
            "volume_down" => SystemAction::VolumeDown,
            "mute" => SystemAction::Mute,
            "unmute" => SystemAction::Unmute,
            "play_pause" => SystemAction::MediaPlayPause,
            "next_track" => SystemAction::MediaNext,
            "previous_track" => SystemAction::MediaPrev,
            "lock" => SystemAction::Lock,
            "show_desktop" => SystemAction::ShowDesktop,
            "task_view" => SystemAction::TaskView,
            other => return Err(Stop::Say(format!("unknown system action '{other}'"))),
        };
        Ok(format!("done: {}", system::run(command)?))
    }

    fn highlight(&mut self, action: &Action) -> Step<String> {
        let (hit, _) = self.resolve(&action.spot, false, false)?;
        self.note_hit(&hit);
        if !self.app.state::<Shell>().config().glow {
            return Err(Stop::Say(format!(
                "{} was found, but on-screen effects are off in the settings; describe where it is instead",
                name_of(&hit)
            )));
        }
        self.show_target(&hit, &hit.name, action.persist);
        if let Some(note) = action.note.as_deref().filter(|n| !n.is_empty()) {
            let (x, y, _) = windows::overlay_point(self.app, hit.x, hit.y);
            self.overlay(json!({ "kind": "note", "x": x, "y": y, "text": note, "persist": action.persist, "id": action.persist.then_some("guide") }));
        }
        Ok(format!("pointed at {}", name_of(&hit)))
    }

    fn describe_focus(&mut self, action: &Action) {
        let Some(item) = eyes::focused() else { return };
        self.out.focused = Some(format!("{} \"{}\"", item.role, item.name));
        if action.kind == "type"
            && !action.submit
            && let Some(value) = item.value.filter(|v| !v.is_empty())
        {
            let shown: String = value.chars().take(120).collect();
            self.out.detail.push_str(&format!("; the field now contains \"{shown}\""));
        }
    }

    /// A tab or window that asks something before closing keeps the same title in front.
    fn check_closed(&mut self, action: &Action) {
        let closing = action.keys.as_deref().is_some_and(|k| matches!(k.to_lowercase().as_str(), "ctrl+w" | "alt+f4"));
        if closing && !self.out.changed {
            self.out.detail.push_str("; the screen looks the same, so it may not have closed");
        }
    }
}

/// Closing a browser because one of its tabs has the name of the app would take every tab along.
fn only_a_tab(said: &str, window: &WindowInfo) -> bool {
    const BROWSERS: [&str; 7] = ["opera", "chrome", "msedge", "firefox", "brave", "vivaldi", "arc"];
    let words: Vec<String> = said
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(ToOwned::to_owned)
        .collect();
    BROWSERS.contains(&window.process.to_lowercase().as_str())
        && !["opera", "chrome", "edge", "firefox", "brave", "vivaldi", "arc", "navegador", "browser"]
            .iter()
            .any(|name| words.iter().any(|w| w == name))
}

fn is_search_url(raw: &str) -> bool {
    let normalized = if raw.contains("://") { raw.to_owned() } else { format!("https://{}", raw.trim_start_matches('/')) };
    let Ok(parsed) = url::Url::parse(&normalized) else { return false };
    let Some(host) = parsed.host_str().map(str::to_ascii_lowercase) else { return false };
    host == "youtube.com"
        || host.ends_with(".youtube.com")
        || host == "bing.com"
        || host.ends_with(".bing.com")
        || host == "duckduckgo.com"
        || host.ends_with(".duckduckgo.com")
        || host == "google.com"
        || host.ends_with(".google.com")
        || host == "google.com.br"
        || host.ends_with(".google.com.br")
}

/// Enter in a search box or the address bar looks something up; it sends nothing.
fn is_lookup(name: &str) -> bool {
    let name = name.to_lowercase();
    ["pesquis", "buscar", "procurar", "search", "endereço", "address"].iter().any(|w| name.contains(w))
}

fn is_command_window(window: &WindowInfo) -> bool {
    let process = window.process.to_lowercase();
    let process = process.trim_end_matches(".exe");
    let title = window.title.to_lowercase();
    matches!(process, "cmd" | "powershell" | "pwsh" | "windowsterminal" | "wt" | "conhost")
        || (process == "explorer" && (title == "executar" || title == "run"))
}

fn message_risk(window: &WindowInfo) -> Option<Risk> {
    if is_command_window(window) {
        return Some(Risk {
            kind: "other",
            label: format!("Executar comando em {}", window.title),
            target_id: Some(format!("hwnd:{}|win", window.hwnd)),
        });
    }
    is_messaging(&window.title, &window.process).then(|| Risk {
        kind: "send",
        label: format!("Enviar mensagem em {}", window.title),
        target_id: Some(format!("hwnd:{}|win", window.hwnd)),
    })
}

fn risk_rank(kind: &str) -> u8 {
    match kind {
        "pay" => 3,
        "delete" => 2,
        "send" => 1,
        _ => 0,
    }
}

fn name_of(hit: &eyes::Hit) -> String {
    if hit.name.is_empty() {
        format!("the point {},{}", hit.x, hit.y)
    } else {
        format!("{} '{}'", hit.role, hit.name)
    }
}
