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
    Coded(&'static str, String),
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

struct Resolved {
    hit: eyes::Hit,
    ancestors: Vec<String>,
    som_name: Option<String>,
    som_can_invoke: bool,
    som_hwnd: Option<isize>,
}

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
    before_focus: Option<eyes::FocusedSnapshot>,
    before_value_len: Option<usize>,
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
        before_focus: None,
        before_value_len: None,
        aim_hwnd: None,
        settle: Duration::from_millis(match speed {
            config::Speed::Calm => 650,
            config::Speed::Balanced => 380,
            config::Speed::Fast => 220,
        }),
        out: ActResult::default(),
    };
    let mutating = !matches!(action.kind.as_str(), "highlight" | "wait");
    if mutating {
        run.before_focus = eyes::focused_snapshot();
    }
    let result = if cancel.is_cancelled() {
        Err(HandsError::Cancelled.into())
    } else if mutating && !guard::health().hooked {
        Err(guard_unavailable_stop())
    } else {
        run.perform(action)
    };
    let acted = match result {
        Ok(detail) => {
            run.out.ok = true;
            run.out.detail = detail;
            true
        }
        Err(Stop::Coded(code, detail)) => {
            run.out.reason_code = Some(code.to_owned());
            run.out.detail = detail;
            false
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
    if acted && mutating {
        let (settle_min, wait_change, settle_max) = if matches!(action.kind.as_str(), "open_app" | "open_url") {
            (SETTLE_MIN, Duration::from_millis(1400), run.settle)
        } else {
            match speed {
                config::Speed::Fast => (Duration::from_millis(16), Duration::from_millis(45), Duration::from_millis(160)),
                config::Speed::Balanced => (Duration::from_millis(60), Duration::from_millis(180), run.settle),
                config::Speed::Calm => (SETTLE_MIN, Duration::from_millis(320), run.settle),
            }
        };
        eyes::wait_settled_events(
            &run.monitor,
            run.before_sig.as_ref(),
            settle_min,
            wait_change,
            settle_max,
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
    if screen_changed {
        run.push_evidence("frame_diff");
    }
    if acted && window.as_ref().map(|w| w.hwnd) != front {
        run.push_evidence("window_changed");
    }
    let after_focus = if acted && mutating {
        let after_focus = eyes::focused_snapshot();
        if let (Some(before), Some(after)) = (&run.before_focus, &after_focus) {
            let focus_changed =
                before.name != after.name || before.role != after.role || before.automation_id != after.automation_id;
            let toggle_changed = before.toggle_state != after.toggle_state;
            let scroll_changed = before.scroll_v_percent != after.scroll_v_percent;
            let value_changed = before.value_len != after.value_len;
            if focus_changed {
                run.push_evidence("focus_changed");
            }
            if toggle_changed {
                run.push_evidence("toggle_changed");
            }
            if scroll_changed {
                run.push_evidence("scroll_changed");
            }
            if value_changed {
                run.push_evidence("uia_value_changed");
            }
        } else if run.before_focus.is_some() != after_focus.is_some() {
            run.push_evidence("focus_changed");
        }
        Some(after_focus)
    } else {
        None
    };
    run.out.changed = screen_changed || (acted && mutating && !run.out.evidence.is_empty());
    run.out.window = window.map(|w| w.title);
    if acted {
        run.describe_focus(action, after_focus.as_ref());
        run.check_closed(action);
    }
    run.out.ms = start.elapsed().as_millis() as u64;
    run.out
}

fn guard_unavailable_stop() -> Stop {
    let health = guard::health();
    let suffix = health
        .last_error
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(|e| format!(" Details: {e}."))
        .unwrap_or_default();
    Stop::Coded(
        "guard_unavailable",
        format!(
            "not done: input safety guard is unavailable (low-level mouse/keyboard hooks are not active).{suffix} Tell the user to restart LowFly or check security software blocking input hooks."
        ),
    )
}

/// Retries a read-only focus lookup when UIA is temporarily incomplete or still reports the old focus.
fn retry_focus_read<T, E>(
    attempts: usize,
    mut read: impl FnMut() -> Result<T, E>,
    mut is_ready: impl FnMut(&T) -> bool,
    mut pause: impl FnMut() -> Step<()>,
) -> Step<Result<T, E>> {
    let attempts = attempts.max(1);
    let mut last = None;
    for attempt in 0..attempts {
        let result = read();
        if result.as_ref().is_ok_and(&mut is_ready) {
            return Ok(result);
        }
        last = Some(result);
        if attempt + 1 < attempts {
            pause()?;
        }
    }
    Ok(last.expect("focus read always makes at least one attempt"))
}

impl Run<'_> {
    fn push_evidence(&mut self, tag: &str) {
        if !self.out.evidence.iter().any(|existing| existing == tag) {
            self.out.evidence.push(tag.to_owned());
        }
    }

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

    fn switch_monitor(&mut self, monitor: eyes::Monitor) {
        if self.monitor != monitor {
            self.monitor = monitor;
            self.before_sig = None;
        }
    }

    fn resolve(&mut self, spot: &Spot, editable: bool, risky_click: bool) -> Step<Resolved> {
        if let Some(id) = spot.id {
            let Some(frame_id) = spot.frame_id else {
                return Err(Stop::Coded(
                    "stale_frame",
                    "SoM id requires frameId from the latest observe({ som: true }) call. Look again before acting.".into(),
                ));
            };
            let Some((snap_monitor, item)) = self.app.state::<Shell>().eyes.lookup_som(frame_id, id) else {
                return Err(Stop::Coded(
                    "stale_frame",
                    format!("SoM frame {frame_id} id {id} is stale or missing. Call look with som=true again before acting."),
                ));
            };
            if !item.enabled {
                return Err(Stop::Say(format!("not done: element '{}' is disabled.", item.name)));
            }
            self.switch_monitor(snap_monitor);
            let (x, y) = item.rect.center();
            let live_hwnd = wins::root_hwnd_at(x, y);
            if let Some(expected_hwnd) = item.hwnd
                && live_hwnd != Some(expected_hwnd)
            {
                return Err(Stop::Coded(
                    "stale_frame",
                    "not done: the window under that numbered element changed since the frame was captured. Look again before acting.".into(),
                ));
            }
            let found = eyes::resolve(&eyes::Query { label: None, point: Some((x, y)), editable }, RESOLVE_BUDGET);
            if risky_click && !self.is_unconditional() && !found.at_point_checked {
                return Err(Stop::Say(
                    "not done: could not verify what is under that numbered element (accessibility timed out). Look again or pass the visible button label.".into(),
                ));
            }
            let (hit, som_can_invoke) = match found.hit {
                Some(mut live) => {
                    if !self.is_unconditional()
                        && !item.name.trim().is_empty()
                        && !live.name.trim().is_empty()
                        && !names_compatible(&item.name, &live.name)
                    {
                        return Err(Stop::Coded(
                            "stale_frame",
                            format!(
                                "not done: element #{id} changed from '{}' to '{}'. Call look with som=true again before acting.",
                                item.name, live.name
                            ),
                        ));
                    }
                    if !self.is_unconditional()
                        && !item.automation_id.trim().is_empty()
                        && !live.automation_id.trim().is_empty()
                        && item.automation_id != live.automation_id
                    {
                        return Err(Stop::Coded(
                            "stale_frame",
                            format!(
                                "not done: element #{id} changed identity since the frame was captured. Call look with som=true again before acting."
                            ),
                        ));
                    }
                    if live.automation_id.trim().is_empty() && !item.automation_id.trim().is_empty() {
                        live.automation_id = item.automation_id.clone();
                    }
                    live.x = x;
                    live.y = y;
                    if live.rect.is_none() {
                        live.rect = Some(item.rect);
                    }
                    let can_invoke = item.can_invoke || live.role == "button";
                    (live, can_invoke)
                }
                None => (
                    eyes::Hit {
                        x,
                        y,
                        name: item.name.clone(),
                        role: item.role.clone(),
                        source: eyes::Source::Uia,
                        rect: Some(item.rect),
                        editable: item.editable,
                        score: 1.0,
                        automation_id: item.automation_id.clone(),
                    },
                    item.can_invoke || item.role == "button",
                ),
            };
            return Ok(Resolved {
                hit,
                ancestors: found.ancestor_names,
                som_name: Some(item.name),
                som_can_invoke,
                som_hwnd: item.hwnd,
            });
        }
        if let Some(index) = spot.monitor {
            let target_monitor = eyes::monitors()
                .into_iter()
                .find(|m| m.index == index)
                .ok_or_else(|| Stop::Say(format!("monitor {index} not found")))?;
            self.switch_monitor(target_monitor);
        }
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
                    automation_id: String::new(),
                },
            };
            let som_can_invoke = hit.role == "button";
            return Ok(Resolved { hit, ancestors: found.ancestor_names, som_name: None, som_can_invoke, som_hwnd: None });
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
        let som_can_invoke = hit.role == "button";
        Ok(Resolved { hit, ancestors: found.ancestor_names, som_name: None, som_can_invoke, som_hwnd: None })
    }

    fn compute_click_risk(
        &self,
        hit: &eyes::Hit,
        label: &str,
        som_name: Option<&str>,
        ancestors: &[String],
    ) -> Step<(Option<Risk>, Option<isize>)> {
        // Check actionable ancestors even when the hit itself is editable; skip the editable field's own label
        // so a search/chat input named "Enviar..." does not falsely trigger click confirmation.
        let own_names: [&str; 3] = if hit.editable {
            ["", "", ""]
        } else {
            [hit.name.as_str(), label, som_name.unwrap_or("")]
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
        Ok((risk, (target_hwnd != 0).then_some(target_hwnd)))
    }

    fn revalidate_after_glide(
        &self,
        hit: &eyes::Hit,
        label: &str,
        editable: bool,
        pre_risk: Option<&Risk>,
        approved_as_composite: bool,
    ) -> Step<()> {
        if !self.is_unconditional()
            && let Some(expected) = self.aim_hwnd
            && wins::root_hwnd_at(hit.x, hit.y) != Some(expected)
        {
            return Err(Stop::Coded(
                "stale_frame",
                "not done: the window under the cursor changed while moving the pointer.".into(),
            ));
        }
        let post = eyes::resolve(&eyes::Query { label: None, point: Some((hit.x, hit.y)), editable }, Duration::from_millis(400));
        if !post.at_point_checked {
            return Err(Stop::Say(
                "not done: could not re-verify the control under the cursor after moving the pointer.".into(),
            ));
        }
        let post_hit = match post.hit {
            Some(mut live) => {
                live.x = hit.x;
                live.y = hit.y;
                live
            }
            None => hit.clone(),
        };
        let (post_risk, _) = self.compute_click_risk(&post_hit, label, None, &post.ancestor_names)?;
        if let Some(risk) = post_risk {
            if !risk_unchanged(pre_risk, &risk) {
                return Err(Stop::Risk(risk));
            }
            if !approved_as_composite {
                self.need(Some(risk))?;
            }
        } else if pre_risk.is_some() && self.approved && self.approved_risk.is_some() {
            return Err(Stop::Say(
                "not done: the previously confirmed target changed while moving the pointer. Look again before acting.".into(),
            ));
        }
        Ok(())
    }

    fn need(&self, risk: Option<Risk>) -> Step<()> {
        match risk {
            Some(risk) if !self.approved => Err(Stop::Risk(risk)),
            Some(risk) => {
                if let Some(bound) = &self.approved_risk
                    && !approved_risk_matches(&risk, bound, self.out.hit.as_ref())
                {
                    return Err(Stop::Risk(risk));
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
            let resolved = self.resolve(spot, editable, risky_click)?;
            let hit = resolved.hit;
            self.note_hit(&hit);
            self.clear_way(hit.x, hit.y);
            let mut risk_found = false;
            let mut pre_risk: Option<Risk> = None;
            let mut target_hwnd_opt = resolved.som_hwnd;
            if risky_click {
                let label = spot.target.as_deref().unwrap_or_default();
                let (risk, hwnd) = self.compute_click_risk(&hit, label, resolved.som_name.as_deref(), &resolved.ancestors)?;
                target_hwnd_opt = hwnd;
                risk_found = risk.is_some();
                if risk.is_none() && !defer_missing_risk && self.approved && self.approved_risk.is_some() {
                    return Err(Stop::Say(
                        "not done: the previously confirmed target changed or disappeared. Look again before acting.".into(),
                    ));
                }
                self.need(risk.clone())?;
                pre_risk = risk;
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
                if risky_click && !self.is_unconditional() {
                    self.revalidate_after_glide(
                        &hit,
                        spot.target.as_deref().unwrap_or_default(),
                        editable,
                        pre_risk.as_ref(),
                        false,
                    )?;
                }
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

    fn clear_spot_way(&self, spot: &Spot) {
        if let (Some(x), Some(y)) = (spot.x, spot.y) {
            let m = match spot.monitor.and_then(|idx| eyes::monitors().into_iter().find(|m| m.index == idx)) {
                Some(m) => m,
                None => self.monitor.clone(),
            };
            let (px, py) = to_physical((m.x, m.y), (m.width, m.height), x, y);
            self.clear_way(px, py);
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
                Ok(format!("requested {url} in the default browser; inspect the screen to confirm the destination"))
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
        let risky_click = button == input::Button::Left;

        // Selective UIA InvokePattern fast-path for ordinary left-click on a button in Fast mode.
        if self.speed == Speed::Fast && risky_click && count == 1 {
            self.yield_to_user()?;
            let resolved = self.resolve(&action.spot, false, true)?;
            let hit = resolved.hit;
            self.note_hit(&hit);
            let label = action.spot.target.as_deref().unwrap_or_default();
            let (risk, target_hwnd) = self.compute_click_risk(&hit, label, resolved.som_name.as_deref(), &resolved.ancestors)?;
            if risk.is_none() && self.approved && self.approved_risk.is_some() {
                return Err(Stop::Say(
                    "not done: the previously confirmed target changed or disappeared. Look again before acting.".into(),
                ));
            }
            self.need(risk)?;
            if windows::on_settings(self.app, hit.x, hit.y) {
                return Err(Stop::Say(
                    "not done: that click would land on LowFly's own settings window; let the user change settings themselves"
                        .into(),
                ));
            }
            if resolved.som_can_invoke || hit.role == "button" {
                self.before_sig = self.before_sig.take().or_else(|| self.sig());
                self.before_patch = eyes::capture_patch(hit.x, hit.y, 64);
                self.patch_at = self.before_patch.as_ref().map(|_| (hit.x, hit.y));
                self.aim_hwnd = target_hwnd;
                self.ensure_ready_to_inject()?;
                if !self.is_unconditional()
                    && let Some(expected) = target_hwnd
                    && wins::root_hwnd_at(hit.x, hit.y) != Some(expected)
                {
                    return Err(Stop::Coded(
                        "stale_frame",
                        "not done: the window under the button changed right before invoking.".into(),
                    ));
                }
                match eyes::invoke_element_at(
                    hit.x,
                    hit.y,
                    &hit.name,
                    &hit.role,
                    &hit.automation_id,
                    Duration::from_millis(450),
                ) {
                    Ok(true) => {
                        self.show_click(&hit);
                        return Ok(format!("invoked {}", name_of(&hit)));
                    }
                    Ok(false) => {}
                    Err(err) => {
                        // Never auto-retry with a physical click: the Invoke call may already have fired.
                        return Err(Stop::Coded(
                            "invoke_uncertain",
                            format!("invoke failed or timed out ({err}); did not retry with a physical click. Look at the screen before acting again."),
                        ));
                    }
                }
            }
        }

        let (hit, _) = self.aim(&action.spot, false, risky_click, false)?;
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

    fn ensure_focused_editable(&self, retry_once: bool) -> Step<Option<usize>> {
        let attempts = if retry_once { 2 } else { 1 };
        let focused = retry_focus_read(
            attempts,
            eyes::focused_checked,
            |item| item.as_ref().is_some_and(|item| item.editable),
            || self.sleep(Duration::from_millis(40)),
        )?
        .map_err(|_| {
            Stop::Coded(
                "focus_unverified",
                "not done: could not verify the focused control before clearing or typing (accessibility timed out or was incomplete)."
                    .into(),
            )
        })?;
        match focused {
            Some(item) if item.editable => Ok(item.value.as_ref().map(|v| v.chars().count())),
            Some(item) => Err(Stop::Coded(
                "not_editable",
                format!(
                    "not done: focused control ({} '{}') is not editable; refusing to clear or type.",
                    item.role, item.name
                ),
            )),
            None => Err(Stop::Coded(
                "not_editable",
                "not done: no editable control has keyboard focus; refusing to clear or type.".into(),
            )),
        }
    }

    fn type_text(&mut self, action: &Action) -> Step<String> {
        let text = action.text.as_deref().unwrap_or_default();
        if action.skip_typing {
            if !action.submit {
                return Ok("skipped typing".into());
            }
            self.start()?;
            self.leave_own_window()?;
            self.sleep(Duration::from_millis(40))?;
            self.yield_to_user()?;
            if !self.is_unconditional() {
                let (risk, expected_hwnd) = self.enter_risk()?;
                if risk.is_none() && self.approved && self.approved_risk.is_some() {
                    return Err(Stop::Say(
                        "not done: the previously confirmed submit target changed or disappeared. Look again before pressing Enter.".into(),
                    ));
                }
                self.need(risk)?;
                self.ensure_ready_to_inject()?;
                self.ensure_foreground(
                    expected_hwnd,
                    "not done: the foreground window changed right before pressing Enter.",
                )?;
            } else {
                let expected_hwnd = wins::foreground().map(|w| w.hwnd);
                self.ensure_ready_to_inject()?;
                self.ensure_foreground(
                    expected_hwnd,
                    "not done: the foreground window changed right before pressing Enter.",
                )?;
            }
            input::key_chord("enter", 1)?;
            self.out.completed_stage = Some("submitted".to_owned());
            return Ok("pressed Enter".into());
        }

        let aimed = action.spot.target.is_some() || action.spot.x.is_some() || action.spot.id.is_some();
        self.start()?;
        self.leave_own_window()?;
        let mut expected_hwnd = wins::foreground().map(|w| w.hwnd);
        if action.submit && !aimed && !self.is_unconditional() {
            let (risk, risk_hwnd) = self.enter_risk()?;
            if risk.is_none() && self.approved && self.approved_risk.is_some() {
                return Err(Stop::Say(
                    "not done: the previously confirmed submit target changed or disappeared. Look again before typing.".into(),
                ));
            }
            self.need(risk)?;
            expected_hwnd = risk_hwnd;
        }
        let mut indicator_at: Option<(i32, i32)> = None;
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
            indicator_at = Some((hit.x, hit.y));
            input::click(input::Button::Left, 1)?;
            self.sleep(Duration::from_millis(90))?;
            expected_hwnd = self.aim_hwnd.or_else(|| wins::foreground().map(|w| w.hwnd));
        }
        if action.clear || !text.is_empty() {
            self.before_value_len = self.ensure_focused_editable(aimed)?;
        }
        if action.clear {
            self.yield_to_user()?;
            if action.submit && !aimed && !self.is_unconditional() {
                let (risk, risk_hwnd) = self.enter_risk()?;
                if risk.is_none() && self.approved && self.approved_risk.is_some() {
                    return Err(Stop::Say(
                        "not done: the previously confirmed submit target changed or disappeared. Look again before clearing.".into(),
                    ));
                }
                self.need(risk)?;
                if risk_hwnd != expected_hwnd {
                    return Err(Stop::Coded(
                        "focus_changed",
                        "not done: the foreground window changed right before clearing the field.".into(),
                    ));
                }
            }
            self.ensure_ready_to_inject()?;
            self.ensure_foreground(
                expected_hwnd,
                "not done: the foreground window changed right before clearing the field.",
            )?;
            input::key_chord("ctrl+a", 1)?;
            self.ensure_ready_to_inject()?;
            self.ensure_foreground(
                expected_hwnd,
                "not done: the foreground window changed right before deleting the selected text.",
            )?;
            input::key_chord("delete", 1)?;
        }
        if !text.is_empty() {
            self.yield_to_user()?;
            let has_control_keys = input::contains_control_keys(text);
            if (has_control_keys || (action.submit && !aimed)) && !self.is_unconditional() {
                let (risk, risk_hwnd) = self.enter_risk()?;
                if risk.is_none() && self.approved && self.approved_risk.is_some() {
                    return Err(Stop::Say(
                        "not done: the previously confirmed submit target changed or disappeared. Look again before typing.".into(),
                    ));
                }
                self.need(risk)?;
                if risk_hwnd != expected_hwnd {
                    return Err(Stop::Coded(
                        "focus_changed",
                        "not done: the foreground window changed right before typing.".into(),
                    ));
                }
            }
            let (ox, oy, _) = match indicator_at {
                Some((x, y)) => windows::overlay_point(self.app, x, y),
                None => {
                    let (cx, cy) = input::cursor();
                    windows::overlay_point(self.app, cx, cy)
                }
            };
            self.overlay(json!({ "kind": "type", "x": ox, "y": oy, "length": text.chars().count() }));
            self.ensure_ready_to_inject()?;
            self.ensure_foreground(
                expected_hwnd,
                "not done: the foreground window changed right before typing.",
            )?;
            input::type_text(text, self.cancel)?;
            self.out.completed_stage = Some("typed".to_owned());
        } else if action.clear {
            self.out.completed_stage = Some("typed".to_owned());
        }
        if action.submit {
            self.sleep(Duration::from_millis(40))?;
            self.yield_to_user()?;
            // Typing (e.g. Tab) or a user takeover can move focus to Pay/Delete before Enter fires.
            if !self.is_unconditional() {
                let (risk, risk_hwnd) = self.enter_risk()?;
                if risk.is_none() && self.approved && self.approved_risk.is_some() {
                    return Err(Stop::Say(
                        "not done: the previously confirmed submit target changed or disappeared. Look again before pressing Enter.".into(),
                    ));
                }
                self.need(risk)?;
                if risk_hwnd != expected_hwnd {
                    return Err(Stop::Coded(
                        "focus_changed",
                        "not done: the foreground window changed right before pressing Enter.".into(),
                    ));
                }
            }
            self.ensure_ready_to_inject()?;
            self.ensure_foreground(
                expected_hwnd,
                "not done: the foreground window changed right before pressing Enter.",
            )?;
            input::key_chord("enter", 1)?;
            self.out.completed_stage = Some("submitted".to_owned());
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

    fn ensure_foreground(&self, expected_hwnd: Option<isize>, detail: &str) -> Step<()> {
        if wins::foreground().map(|w| w.hwnd) != expected_hwnd {
            return Err(Stop::Coded("focus_changed", detail.into()));
        }
        Ok(())
    }

    fn ensure_ready_to_inject(&self) -> Step<()> {
        self.check()?;
        if !guard::health().hooked {
            return Err(guard_unavailable_stop());
        }
        if guard::user_active() {
            return Err(Stop::Say(
                "not done: the user started using the mouse or keyboard right before pressing the key.".into(),
            ));
        }
        Ok(())
    }

    /// Enter in a messaging app sends, in a shell/Run dialog runs a command, or clicks a focused risky button.
    /// Strict UIA lookup fails closed when verification is unavailable or a focused button has no accessible name.
    fn enter_risk(&self) -> Step<(Option<Risk>, Option<isize>)> {
        let focused = eyes::focused_checked().map_err(|_| {
            Stop::Say(
                "not done: could not verify the focused control before pressing Enter (accessibility timed out or was incomplete)."
                    .into(),
            )
        })?;
        let fg = wins::foreground();
        let fg_hwnd_opt = fg.as_ref().map(|w| w.hwnd);
        let fg_hwnd = fg_hwnd_opt.unwrap_or(0);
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
        let risk = [window_risk, button_risk].into_iter().flatten().max_by_key(|r| risk_rank(r.kind));
        Ok((risk, fg_hwnd_opt))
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
        let expected_hwnd = wins::foreground().map(|w| w.hwnd);
        let repeat = action.repeat.unwrap_or(1).clamp(1, 50);
        let start_at = action.skip_repeats.min(repeat);
        self.out.completed_repeats = start_at;
        for _ in start_at..repeat {
            self.yield_to_user()?;
            let current_hwnd = wins::foreground().map(|w| w.hwnd);
            if expected_hwnd.is_some() && current_hwnd != expected_hwnd {
                return Err(Stop::Coded(
                    "focus_changed",
                    format!(
                        "stopped after {} of {repeat} presses: the foreground window changed.",
                        self.out.completed_repeats
                    ),
                ));
            }
            if !self.is_unconditional() {
                let fg_hwnd = current_hwnd.unwrap_or(0);
                let risk = match key_risk(keys) {
                    Some(KeyRisk::DeleteForGood) => {
                        let focused = eyes::focused_checked().map_err(|_| {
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
                    Some(KeyRisk::Enter) => self.enter_risk()?.0,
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
            if expected_hwnd.is_some() && wins::foreground().map(|w| w.hwnd) != expected_hwnd {
                return Err(Stop::Coded(
                    "focus_changed",
                    format!(
                        "stopped after {} of {repeat} presses: the foreground window changed.",
                        self.out.completed_repeats
                    ),
                ));
            }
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
        let (scroll_x, scroll_y) = if action.spot.target.is_some() || action.spot.x.is_some() || action.spot.id.is_some() {
            let (hit, _) = self.aim(&action.spot, false, false, false)?;
            (hit.x, hit.y)
        } else {
            let (cx, cy) = input::cursor();
            let (probe_x, probe_y) = if let Some(window) = wins::foreground() {
                let r = window.rect;
                // Stay clear of titlebars/headers (~48 px) and outer margins.
                let inside_content = cx >= r.x + 12
                    && cx < r.x + r.width - 12
                    && cy >= r.y + 48
                    && cy < r.y + r.height - 12;
                if inside_content {
                    (cx, cy)
                } else {
                    (r.x + r.width / 2, r.y + (r.height / 2).max(48.min(r.height.saturating_sub(1))))
                }
            } else {
                (cx, cy)
            };
            if let Some(target) = eyes::scrollable_ancestor_at(probe_x, probe_y) {
                let (tx, ty) = target.rect.center();
                if !target.rect.contains(cx, cy) {
                    self.clear_way(tx, ty);
                    input::move_to(tx, ty, self.speed, self.cancel)?;
                }
                (tx, ty)
            } else {
                if (cx, cy) != (probe_x, probe_y) {
                    self.clear_way(probe_x, probe_y);
                    input::move_to(probe_x, probe_y, self.speed, self.cancel)?;
                }
                (probe_x, probe_y)
            }
        };
        self.check()?;
        let (ox, oy, _) = windows::overlay_point(self.app, scroll_x, scroll_y);
        self.overlay(json!({ "kind": "scroll", "x": ox, "y": oy, "direction": direction, "amount": amount }));
        if eyes::try_scroll_pattern(scroll_x, scroll_y, vertical, horizontal) == Some(true) {
            self.push_evidence("scroll_changed");
            return Ok(format!("scrolled {direction} {amount} notches via UIA"));
        }
        self.ensure_ready_to_inject()?;
        input::scroll(horizontal, vertical)?;
        Ok(format!("scrolled {direction} {amount} notches"))
    }

    fn drag(&mut self, action: &Action) -> Step<String> {
        let (Some(from), Some(to)) = (&action.from, &action.to) else {
            return Err(Stop::Say("drag needs from and to".into()));
        };
        let initial_monitor = self.monitor.clone();
        self.yield_to_user()?;
        self.clear_spot_way(to);
        let resolved_end = self.resolve(to, false, true)?;
        let end = resolved_end.hit;
        let end_monitor = self.monitor.clone();
        self.clear_way(end.x, end.y);
        if windows::on_settings(self.app, end.x, end.y) {
            return Err(Stop::Say(
                "not done: that drag would land on LowFly's own settings window; let the user change settings themselves"
                    .into(),
            ));
        }
        let end_label = to.target.as_deref().unwrap_or_default();
        let (dest_risk, dest_hwnd) =
            self.compute_click_risk(&end, end_label, resolved_end.som_name.as_deref(), &resolved_end.ancestors)?;
        if dest_hwnd.is_none() && !self.is_unconditional() {
            return Err(Stop::Say(
                "not done: could not identify the exact destination window under that point.".into(),
            ));
        }

        // Restore the pre-destination monitor so a monitor-less `from` resolves on the original display.
        self.monitor = initial_monitor;
        self.clear_spot_way(from);
        let resolved_start = self.resolve(from, false, true)?;
        let start_hit = resolved_start.hit;
        let start_monitor = self.monitor.clone();
        self.clear_way(start_hit.x, start_hit.y);
        if windows::on_settings(self.app, start_hit.x, start_hit.y) {
            return Err(Stop::Say(
                "not done: that drag would start on LowFly's own settings window; let the user change settings themselves"
                    .into(),
            ));
        }
        let start_label = from.target.as_deref().unwrap_or_default();
        let (src_risk, src_hwnd) =
            self.compute_click_risk(&start_hit, start_label, resolved_start.som_name.as_deref(), &resolved_start.ancestors)?;
        if src_hwnd.is_none() && !self.is_unconditional() {
            return Err(Stop::Say(
                "not done: could not identify the exact source window under that point.".into(),
            ));
        }

        let (risk_hit, risk_monitor) = match (&src_risk, &dest_risk) {
            (Some(sr), Some(dr)) => {
                let (hit, mon) = if risk_rank(dr.kind) >= risk_rank(sr.kind) {
                    (&end, end_monitor.clone())
                } else {
                    (&start_hit, start_monitor.clone())
                };
                (hit, mon)
            }
            (Some(_), None) => (&start_hit, start_monitor.clone()),
            (None, Some(_)) => (&end, end_monitor.clone()),
            (None, None) => (&start_hit, start_monitor.clone()),
        };
        let combined_risk = combine_drag_risk(src_risk.as_ref(), dest_risk.as_ref());
        if combined_risk.is_none() && self.approved && self.approved_risk.is_some() {
            return Err(Stop::Say(
                "not done: the previously confirmed target changed or disappeared. Look again before acting.".into(),
            ));
        }
        let prev_monitor = std::mem::replace(&mut self.monitor, risk_monitor);
        self.note_hit(risk_hit);
        self.monitor = prev_monitor;
        self.need(combined_risk)?;

        // Glide directly to the verified `start_hit` instead of re-resolving `from` without risk checks.
        self.start()?;
        self.clear_way(start_hit.x, start_hit.y);
        self.show_target(&start_hit, &start_hit.name, false);
        input::move_to(start_hit.x, start_hit.y, self.speed, self.cancel)?;
        self.yield_to_user()?;
        if !self.is_unconditional() {
            self.aim_hwnd = src_hwnd;
            self.revalidate_after_glide(&start_hit, start_label, false, src_risk.as_ref(), true)?;
            self.aim_hwnd = dest_hwnd;
            self.revalidate_after_glide(&end, end_label, false, dest_risk.as_ref(), true)?;
            self.aim_hwnd = src_hwnd;
        }
        if windows::on_settings(self.app, start_hit.x, start_hit.y) {
            return Err(Stop::Say(
                "not done: that drag would start on LowFly's own settings window; let the user change settings themselves"
                    .into(),
            ));
        }
        if windows::on_settings(self.app, end.x, end.y) {
            return Err(Stop::Say(
                "not done: that drag would land on LowFly's own settings window; let the user change settings themselves"
                    .into(),
            ));
        }
        self.ensure_ready_to_inject()?;
        if !self.is_unconditional() {
            if dest_hwnd.is_none() || wins::root_hwnd_at(end.x, end.y) != dest_hwnd {
                return Err(Stop::Coded(
                    "stale_frame",
                    "not done: the destination window changed right before dragging.".into(),
                ));
            }
            if src_hwnd.is_none() || wins::root_hwnd_at(start_hit.x, start_hit.y) != src_hwnd {
                return Err(Stop::Coded(
                    "stale_frame",
                    "not done: the source window changed right before dragging.".into(),
                ));
            }
        }
        self.monitor = start_monitor;
        let (fx, fy, _) = windows::overlay_point(self.app, start_hit.x, start_hit.y);
        let (tx, ty, _) = windows::overlay_point(self.app, end.x, end.y);
        self.overlay(json!({ "kind": "drag", "fromX": fx, "fromY": fy, "toX": tx, "toY": ty }));
        self.show_target(&end, &end.name, false);
        input::drag((start_hit.x, start_hit.y), (end.x, end.y), self.speed, self.cancel)?;
        Ok(format!("dragged {} to {}", name_of(&start_hit), name_of(&end)))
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
        self.start()?;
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
        let hit = self.resolve(&action.spot, false, false)?.hit;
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

    fn describe_focus(&mut self, action: &Action, after_focus: Option<&Option<eyes::FocusedSnapshot>>) {
        let focus = if let Some(after_focus) = after_focus {
            after_focus.as_ref().map(|item| (item.role.clone(), item.name.clone(), item.value_len))
        } else {
            eyes::focused().map(|item| (item.role, item.name, item.value.as_ref().map(|v| v.chars().count())))
        };
        let Some((role, name, after_len)) = focus else { return };
        self.out.focused = Some(format!("{role} \"{name}\""));
        if action.kind == "type" && !action.submit {
            match (self.before_value_len, after_len) {
                (Some(before), Some(after)) => {
                    let delta = after as isize - before as isize;
                    if after != before {
                        self.push_evidence("uia_value_changed");
                    }
                    self.out.detail.push_str(&format!("; field length changed by {delta:+} chars (now {after})"));
                }
                (None, Some(after)) => {
                    self.out.detail.push_str(&format!("; field now has {after} chars"));
                }
                _ => {}
            }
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

fn risk_unchanged(before: Option<&Risk>, after: &Risk) -> bool {
    before == Some(after)
}

fn combine_drag_risk(src: Option<&Risk>, dest: Option<&Risk>) -> Option<Risk> {
    match (src, dest) {
        (Some(sr), Some(dr)) => Some(Risk {
            kind: if risk_rank(dr.kind) >= risk_rank(sr.kind) { dr.kind } else { sr.kind },
            label: format!("{} -> {}", sr.label, dr.label),
            target_id: Some(format!(
                "src:{}|dst:{}",
                sr.target_id.as_deref().unwrap_or_default(),
                dr.target_id.as_deref().unwrap_or_default()
            )),
        }),
        (Some(risk), None) | (None, Some(risk)) => Some(risk.clone()),
        (None, None) => None,
    }
}

fn approved_risk_matches(risk: &Risk, bound: &ApprovedRisk, hit: Option<&HitInfo>) -> bool {
    let same_kind = risk.kind == bound.kind;
    let same_label = risk.label == bound.label;
    let same_target = match (&bound.target_id, &risk.target_id) {
        (Some(expected), Some(actual)) => expected == actual,
        (Some(_), None) | (None, Some(_)) => false,
        (None, None) => true,
    };
    let same_spot = match (bound.x, bound.y, hit) {
        (Some(bx), Some(by), Some(hit)) => (hit.x - bx).abs() <= 24 && (hit.y - by).abs() <= 24,
        (Some(_), Some(_), None) => false,
        _ => true,
    };
    same_kind && same_label && same_target && same_spot
}

fn names_compatible(expected: &str, live: &str) -> bool {
    let norm = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
    let (a, b) = (norm(expected), norm(live));
    a == b || a.contains(&b) || b.contains(&a)
}

fn name_of(hit: &eyes::Hit) -> String {
    if hit.name.is_empty() {
        format!("the point {},{}", hit.x, hit.y)
    } else {
        format!("{} '{}'", hit.role, hit.name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn risk(kind: &'static str, label: &str, target_id: &str) -> Risk {
        Risk { kind, label: label.into(), target_id: Some(target_id.into()) }
    }

    #[test]
    fn both_risky_drag_retry_keeps_composite_approval_after_endpoint_revalidation() {
        let src = risk("send", "Mensagem", "hwnd:10|uia:source");
        let dest = risk("delete", "Lixeira", "hwnd:20|uia:destination");
        let combined = combine_drag_risk(Some(&src), Some(&dest)).unwrap();
        let approved = ApprovedRisk {
            kind: combined.kind.into(),
            label: combined.label.clone(),
            target_id: combined.target_id.clone(),
            x: Some(100),
            y: Some(50),
        };
        let hit = HitInfo { name: "Lixeira".into(), role: "button".into(), source: "uia", x: 100, y: 50 };

        assert_eq!(combined.kind, "delete");
        assert!(approved_risk_matches(&combined, &approved, Some(&hit)));
        assert!(!approved_risk_matches(&src, &approved, Some(&hit)));
        assert!(!approved_risk_matches(&dest, &approved, Some(&hit)));
        assert!(risk_unchanged(Some(&src), &src));
        assert!(risk_unchanged(Some(&dest), &dest));
        assert!(!risk_unchanged(Some(&src), &risk("send", "Outro", "hwnd:10|uia:source")));
    }

    #[test]
    fn focus_lookup_retries_transient_errors_and_stale_focus_but_stays_bounded() {
        use std::collections::VecDeque;

        let mut reads = VecDeque::from([Err("timeout"), Ok("old focus"), Ok("editable")]);
        let mut pauses = 0;
        let result = retry_focus_read(
            3,
            || reads.pop_front().expect("scripted focus result"),
            |value| *value == "editable",
            || {
                pauses += 1;
                Ok(())
            },
        )
        .ok()
        .expect("scripted focus retry should not be cancelled");
        assert_eq!(result, Ok("editable"));
        assert_eq!(pauses, 2);

        let mut reads = VecDeque::from([Err("timeout"), Err("timeout")]);
        let mut pauses = 0;
        let result = retry_focus_read(
            2,
            || reads.pop_front().expect("scripted focus result"),
            |_: &&str| false,
            || {
                pauses += 1;
                Ok(())
            },
        )
        .ok()
        .expect("scripted focus retry should not be cancelled");
        assert_eq!(result, Err("timeout"));
        assert_eq!(pauses, 1);
    }
}
