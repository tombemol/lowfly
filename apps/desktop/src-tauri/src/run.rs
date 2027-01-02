//! Carries out one action with the hands and the eyes. Blocking; see act.rs for the queue.
use lowfly_eyes as eyes;
use lowfly_hands::{Cancel, HandsError, Side, Speed, SystemAction, WindowInfo, apps, guard, input, system, windows as wins};
use serde_json::json;
use std::{sync::atomic::Ordering, thread, time::{Duration, Instant}};
use tauri::{AppHandle, Emitter, Manager};

use crate::{
    Shell,
    act::{
        ActResult, Action, ApprovedRisk, HitInfo, KeyRisk, Risk, Spot, is_messaging, key_risk, risky_name, to_normalized,
        to_physical, words,
    },
    config,
    observe::SomSnapshotItem,
    windows,
};

const USER_WAIT: Duration = Duration::from_secs(30);
const RESOLVE_BUDGET: Duration = Duration::from_millis(900);
/// How long a clicked field may take to get the keyboard. Giving up costs the model a whole new step.
const FOCUS_WAIT: Duration = Duration::from_millis(600);
/// Codes the page reads as "nothing was done, so it may be tried another way".
const NOT_DONE: [&str; 9] = [
    "action_failed",
    "elevated_target",
    "focus_changed",
    "stale_frame",
    "target_not_found",
    apps::ERR_APP_NOT_FOUND,
    apps::ERR_CATALOGUE_UNAVAILABLE,
    apps::ERR_FOCUS_DENIED,
    apps::ERR_SHELL_REJECTED,
];

fn is_audio_or_media_system_action(action: &Action) -> bool {
    action.kind == "system"
        && matches!(
            action.action.as_deref(),
            Some(
                "volume_up"
                    | "volume_down"
                    | "volume_set"
                    | "mute"
                    | "unmute"
                    | "play"
                    | "pause"
                    | "play_pause"
                    | "next_track"
                    | "previous_track"
            )
        )
}

/// Milliseconds: the shortest wait, the time for a first change to show, the longest wait. The second round is for
/// the picture the model gets: a page or menu that answers late would still look as it did before the click. A copy
/// never shows anything.
fn waits(action: &Action, speed: config::Speed) -> Vec<[u64; 3]> {
    if matches!(action.kind.as_str(), "open_app" | "open_url") {
        return vec![[90, 1400, 3000]];
    }
    let [min, first, max] = match speed {
        config::Speed::Fast => [16, 45, 160],
        config::Speed::Balanced => [60, 180, 380],
        config::Speed::Calm => [90, 320, 650],
    };
    let mut rounds = vec![[min, first, max]];
    let copies = action.keys.as_deref().is_some_and(|k| matches!(k.to_lowercase().as_str(), "ctrl+c" | "ctrl+insert"));
    if action.include_frame && !copies {
        rounds.push([min, 350, 350 + max]);
    }
    rounds
}

/// Why an action ended without being done.
enum Stop {
    Say(String),
    Coded(&'static str, String),
    Missing(String, Vec<String>),
    Risk(Risk),
}

/// The hands start some error texts with one of these. Fixed lists: a report must never carry free text.
const REFUSED: [&str; 4] =
    [apps::ERR_APP_NOT_FOUND, apps::ERR_CATALOGUE_UNAVAILABLE, apps::ERR_FOCUS_DENIED, apps::ERR_SHELL_REJECTED];
/// The command went out and only the answer is missing.
const UNANSWERED: [&str; 6] = [
    apps::ERR_LAUNCH_TIMEOUT,
    "window_minimized_to_tray",
    "window_save_dialog",
    "window_close_timeout",
    "window_state_timeout",
    "window_snap_timeout",
];

impl From<HandsError> for Stop {
    fn from(error: HandsError) -> Self {
        if let HandsError::NotFound(text) | HandsError::Os(text) = &error
            && let Some(code) = REFUSED.into_iter().chain(UNANSWERED).find(|code| text.starts_with(*code))
        {
            return Self::Coded(code, format!("not done: {text}"));
        }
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
    /// The monitor the model saw last is gone or changed, so its coordinates mean nothing now.
    monitor_lost: bool,
    speed: Speed,
    approved: bool,
    approved_risk: Option<ApprovedRisk>,
    front: Option<isize>,
    before_sig: Option<eyes::FrameSig>,
    before_patch: Option<eyes::LocalPatch>,
    patch_at: Option<(i32, i32)>,
    before_focus: Option<eyes::FocusedSnapshot>,
    aim_hwnd: Option<isize>,
    skip_visual_observation: bool,
    /// Something went out to other programs: from here on a failure no longer means that nothing was done.
    begun: bool,
    out: ActResult,
}

pub fn run(app: &AppHandle, action: &Action, cancel: &Cancel) -> ActResult {
    let start = Instant::now();
    let shell = app.state::<Shell>();
    let speed = shell.config().speed;
    let (monitor, monitor_lost) = shell.eyes.monitor();
    let mut run = Run {
        app,
        cancel,
        monitor,
        monitor_lost,
        speed: match speed {
            config::Speed::Calm => Speed::Calm,
            config::Speed::Balanced => Speed::Balanced,
            config::Speed::Fast => Speed::Fast,
        },
        approved: action.approved,
        approved_risk: action.approved_risk.clone(),
        front: None,
        before_sig: None,
        before_patch: None,
        patch_at: None,
        before_focus: None,
        aim_hwnd: None,
        skip_visual_observation: is_audio_or_media_system_action(action),
        begun: false,
        out: ActResult::default(),
    };
    let mutating = !matches!(action.kind.as_str(), "highlight" | "wait");
    // A typed shortcut also runs without a session, and only a session keeps the hooks on.
    let off = mutating && !shell.active.load(Ordering::SeqCst);
    if off {
        crate::arm(app, true);
    }
    run.baseline();
    let result = if cancel.is_cancelled() {
        Err(HandsError::Cancelled.into())
    } else if mutating && !guard::health().hooked {
        Err(guard_unavailable_stop())
    } else {
        run.perform(action)
    };
    if off && !shell.active.load(Ordering::SeqCst) {
        guard::set_armed(false);
        // A session that started right now needs the hooks.
        if shell.active.load(Ordering::SeqCst) {
            guard::set_armed(true);
        }
    }
    let acted = explain(&mut run.out, result, run.begun);
    if !acted {
        run.overlay(json!({ "kind": "clear" }));
    }
    windows::hud_aside(app, false);
    if mutating && (acted || run.begun) {
        shell.eyes.note_action();
    }
    let rounds = if acted && mutating && !run.skip_visual_observation { waits(action, speed) } else { Vec::new() };
    let mut rounds = rounds.into_iter();
    let focus = loop {
        if let Some([min, first, max]) = rounds.next() {
            eyes::wait_settled_events(
                &run.monitor,
                run.before_sig.as_ref(),
                Duration::from_millis(min),
                Duration::from_millis(first),
                Duration::from_millis(max),
                &|| cancel.is_cancelled(),
            );
        }
        let focus = run.compare(acted);
        if run.out.changed || rounds.len() == 0 || run.before_sig.is_none() || cancel.is_cancelled() {
            break focus;
        }
    };
    if acted && action.kind == "open_url" && !cancel.is_cancelled() {
        let verified = action.url.as_deref().is_some_and(|url| {
            wins::foreground().is_some_and(|window| is_browser(&window.process))
                && eyes::verify_browser_url(url).verified
        });
        run.out.url_verified = Some(verified);
        if verified {
            // No URL or query string in the diagnostic evidence. Same-address navigation may
            // succeed without changing a single pixel.
            run.push_evidence("browser_url_verified");
            run.out.detail = "The browser address and committed document match the requested URL. Check the page content separately.".into();
        }
    }
    if acted {
        run.describe_focus(action, focus.as_ref());
        run.check_closed(action);
    }
    run.out.ms = start.elapsed().as_millis() as u64;
    run.out
}

/// Writes down how the action ended and tells whether it was done.
fn explain(out: &mut ActResult, result: Step<String>, begun: bool) -> bool {
    let (code, detail) = match result {
        Ok(detail) => {
            out.ok = true;
            out.detail = detail;
            return true;
        }
        Err(Stop::Coded(code, detail)) => (code, detail),
        Err(Stop::Say(detail)) => {
            let code = if detail.contains("runs as administrator") {
                "elevated_target"
            } else if detail.starts_with("cancelled") {
                "cancelled"
            } else {
                "action_failed"
            };
            (code, detail)
        }
        Err(Stop::Missing(detail, candidates)) => {
            out.candidates = candidates;
            ("target_not_found", detail)
        }
        Err(Stop::Risk(risk)) => {
            let detail = format!("not done yet: '{}' needs the user's approval first", risk.label);
            out.risk = Some(risk);
            ("needs_approval", detail)
        }
    };
    let code = if begun && NOT_DONE.contains(&code) { "partly_done" } else { code };
    out.reason_code = Some(code.to_owned());
    out.detail = if code == "partly_done" || UNANSWERED.contains(&code) {
        format!(
            "this may be partly done, so look at the screen before trying again: {}",
            detail.strip_prefix("not done: ").unwrap_or(&detail)
        )
    } else {
        detail
    };
    false
}

fn focus_evidence(
    before: Option<&eyes::FocusedSnapshot>,
    after: Option<&eyes::FocusedSnapshot>,
    clicked: Option<(i32, i32)>,
) -> Vec<&'static str> {
    // Every click on a button gives it the focus, also one that does nothing.
    let only_clicked = after.is_some_and(|after| {
        is_button(&after.role) && clicked.is_some_and(|(x, y)| after.rect.contains(x, y))
    });
    let moved = if only_clicked { Vec::new() } else { vec!["focus_changed"] };
    let (Some(before), Some(after)) = (before, after) else {
        return if before.is_some() == after.is_some() { Vec::new() } else { moved };
    };
    if !same_control(before, after) {
        return moved;
    }
    [
        ("toggle_changed", before.toggle_state != after.toggle_state),
        ("scroll_changed", before.scroll_v_percent != after.scroll_v_percent),
        ("uia_value_changed", before.value_len != after.value_len),
    ]
    .into_iter()
    .filter_map(|(tag, changed)| changed.then_some(tag))
    .collect()
}

fn same_control(a: &eyes::FocusedSnapshot, b: &eyes::FocusedSnapshot) -> bool {
    (&a.role, &a.name, &a.automation_id) == (&b.role, &b.name, &b.automation_id)
}

/// What typing did to the field, in numbers only.
fn length_note(before: Option<&eyes::FocusedSnapshot>, after: &eyes::FocusedSnapshot, cleared: bool) -> Option<String> {
    let now = after.value_len?;
    // The difference to a text that was deleted, or to another field, would mislead.
    let before = before.filter(|before| !cleared && same_control(before, after));
    Some(match before.and_then(|item| item.value_len) {
        Some(len) => format!("; field length changed by {:+} chars (now {now})", now as isize - len as isize),
        None => format!("; field now has {now} chars"),
    })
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

/// Repeats a read-only focus lookup while UIA is incomplete or still reports the old focus. Reads at least once.
fn retry_focus_read<T, E>(
    limit: Duration,
    mut read: impl FnMut() -> Result<T, E>,
    mut is_ready: impl FnMut(&T) -> bool,
    mut pause: impl FnMut() -> Step<()>,
) -> Step<Result<T, E>> {
    let end = Instant::now() + limit;
    loop {
        let result = read();
        if result.as_ref().is_ok_and(&mut is_ready) || Instant::now() >= end {
            return Ok(result);
        }
        pause()?;
    }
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

    /// How things are before the action.
    fn baseline(&mut self) {
        self.front = wins::foreground().map(|w| w.hwnd);
        self.before_focus = eyes::focused_snapshot();
    }

    /// Keeps how the screen looks while `work` has not changed it yet.
    fn keep_before<T>(&mut self, at: (i32, i32), work: impl FnOnce() -> T) -> T {
        let (monitor, need_sig) = (&self.monitor, self.before_sig.is_none());
        let (done, sig, patch) = thread::scope(|scope| {
            let sig = need_sig.then(|| scope.spawn(|| eyes::frame_sig(monitor).ok()));
            let patch = scope.spawn(move || eyes::capture_patch(at.0, at.1, 64));
            (work(), sig.and_then(|s| s.join().ok().flatten()), patch.join().ok().flatten())
        });
        self.before_sig = self.before_sig.take().or(sig);
        self.patch_at = patch.as_ref().map(|_| at);
        self.before_patch = patch;
        done
    }

    /// Looks for what is different now. Returns the focused control of an action that was done.
    fn compare(&mut self, acted: bool) -> Option<eyes::FocusedSnapshot> {
        let mut screen_changed = false;
        if let Some(before) = &self.before_sig
            && let Some(after) = self.sig()
        {
            screen_changed = eyes::sig_changed(before, &after);
        }
        if !screen_changed
            && let Some(before_patch) = &self.before_patch
            && let Some((x, y)) = self.patch_at
            && let Some(after_patch) = eyes::capture_patch(x, y, 64)
        {
            screen_changed = eyes::patch_changed(before_patch, &after_patch);
        }
        if screen_changed {
            self.push_evidence("frame_diff");
        }
        let window = wins::foreground();
        let mut focus = None;
        if acted {
            if window.as_ref().map(|w| w.hwnd) != self.front {
                self.push_evidence("window_changed");
            }
            focus = eyes::focused_snapshot();
            for tag in focus_evidence(self.before_focus.as_ref(), focus.as_ref(), self.patch_at) {
                self.push_evidence(tag);
            }
        }
        self.out.changed = !self.out.evidence.is_empty();
        self.out.window = window.map(|w| w.title);
        focus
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
            if !self.begun {
                // What the user did meanwhile is not the effect of the action.
                self.baseline();
                if self.before_sig.is_some() {
                    self.before_sig = self.sig();
                }
            }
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

    /// The pill is always on top and the model does not see it, so it must not answer for what is under it.
    fn find(&self, query: &eyes::Query) -> eyes::Resolution {
        if let Some((x, y)) = query.point {
            self.clear_way(x, y);
        }
        let found = eyes::resolve(query, RESOLVE_BUDGET);
        match &found.hit {
            Some(hit) if !found.at_point_checked && windows::under_hud(self.app, hit.x, hit.y) => {
                self.clear_way(hit.x, hit.y);
                eyes::resolve(query, RESOLVE_BUDGET)
            }
            _ => found,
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
            self.clear_way(x, y);
            let live_hwnd = wins::root_hwnd_at(x, y);
            if live_hwnd != item.hwnd {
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
            let Some(mut hit) = found.hit else {
                return Err(Stop::Coded("stale_frame", "Numbered target no longer available. Look again.".into()));
            };
            let identity = identity(&item, &hit, &found.ancestor_names, found.at_point_checked);
            if identity == Identity::Other {
                return Err(Stop::Coded(
                    "stale_frame",
                    format!(
                        "not done: element #{id} changed from {} '{}' to {}. Call look with som=true again before acting.",
                        item.role,
                        item.name,
                        name_of(&hit)
                    ),
                ));
            }
            hit.x = x;
            hit.y = y;
            hit.rect = hit.rect.or(Some(item.rect));
            return Ok(Resolved {
                hit,
                ancestors: found.ancestor_names,
                som_can_invoke: invoke_is_a_click(&item, &identity),
                som_name: Some(item.name),
                som_hwnd: item.hwnd,
            });
        }
        if self.monitor_lost && spot.x.is_some() {
            return Err(Stop::Coded(
                "stale_frame",
                "not done: the monitor of the last frame was unplugged or changed. Look again before acting.".into(),
            ));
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
            let found = self.find(&eyes::Query { label: None, point: Some((x, y)), editable });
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
        let found = self.find(&eyes::Query { label, point, editable });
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
        let target_hwnd = match wins::root_hwnd_at(hit.x, hit.y) {
            Some(hwnd) => hwnd,
            None if !self.is_unconditional() => {
                return Err(Stop::Say(
                    "not done: no window of another app is at that point. In LowFly's own settings window, let the user change things themselves.".into(),
                ));
            }
            None => 0,
        };
        let risk = click_risk(target_hwnd, hit, label, som_name, ancestors);
        Ok((risk, (target_hwnd != 0).then_some(target_hwnd)))
    }

    fn revalidate_after_glide(
        &self,
        hit: &eyes::Hit,
        label: &str,
        som_name: Option<&str>,
        editable: bool,
        pre_risk: Option<&Risk>,
    ) -> Step<()> {
        if let Some(expected) = self.aim_hwnd
            && wins::root_hwnd_at(hit.x, hit.y) != Some(expected)
        {
            return Err(Stop::Coded(
                "stale_frame",
                "not done: the window under the cursor changed while moving the pointer.".into(),
            ));
        }
        let post = eyes::resolve(&eyes::Query { label: None, point: Some((hit.x, hit.y)), editable }, Duration::from_millis(400));
        // With x and y alone the place is the target, unless the user was asked about what was there.
        let tied = pre_risk.is_some() || som_name.is_some() || !label.trim().is_empty();
        if tied && post.at_point_checked && !still_there(hit, &post.ancestor_names) {
            return Err(Stop::Coded(
                "stale_frame",
                format!(
                    "not done: something else is where {} was found; it is covered or moved. Look again. If it is visible, use its x and y without a target.",
                    name_of(hit)
                ),
            ));
        }
        // "Never ask" accepts any risk, not any target.
        if self.is_unconditional() {
            return Ok(());
        }
        if !post.at_point_checked {
            return Err(Stop::Say(
                "not done: could not re-verify the control under the cursor after moving the pointer.".into(),
            ));
        }
        risk_again(self.aim_hwnd.unwrap_or_default(), hit, label, som_name, pre_risk, &post.ancestor_names)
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
    /// and starts over, because the screen may be different by then. `found`: the spot, when it was just looked up.
    /// Returns `(hit, risk_found)`.
    fn aim(
        &mut self,
        spot: &Spot,
        mut found: Option<Resolved>,
        editable: bool,
        risky_click: bool,
        defer_missing_risk: bool,
    ) -> Step<(eyes::Hit, bool)> {
        for _ in 0..4 {
            let resolved = match found.take() {
                Some(resolved) if !guard::user_active() => resolved,
                _ => {
                    self.yield_to_user()?;
                    self.resolve(spot, editable, risky_click)?
                }
            };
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
            let (speed, cancel) = (self.speed, self.cancel);
            let moved = self.keep_before((hit.x, hit.y), || input::move_to(hit.x, hit.y, speed, cancel));
            self.aim_hwnd = target_hwnd_opt;
            match moved {
                // The user took the mouse in the last moment: wait and aim again.
                Err(HandsError::Os(_)) if guard::user_active() => continue,
                other => other?,
            }
            self.check()?;
            let (x, y) = input::cursor();
            if !guard::user_active() && (x - hit.x).abs() <= 2 && (y - hit.y).abs() <= 2 {
                if risky_click {
                    let label = spot.target.as_deref().unwrap_or_default();
                    self.revalidate_after_glide(&hit, label, resolved.som_name.as_deref(), editable, pre_risk.as_ref())?;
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
                let (hit, _) = self.aim(&action.spot, None, false, false, false)?;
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
                // What a page told the model to send away fits in any part of an address, not only after a "?".
                if url.len() > 80 && !is_search_url(url) {
                    self.need(Some(Risk {
                        kind: "other",
                        label: format!("Abrir link: {}", shown_url(url).chars().take(80).collect::<String>()),
                        target_id: Some(format!("url:{}", url.chars().take(240).collect::<String>())),
                    }))?;
                }
                apps::open_url(url)?;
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
        if !self.skip_visual_observation && self.before_sig.is_none() {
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

        // Only use InvokePattern outside Fast for versioned targets revalidated by resolve().
        let versioned = action.spot.id.is_some() && action.spot.frame_id.is_some();
        let mut found = None;
        if (self.speed == Speed::Fast || (versioned && self.speed == Speed::Balanced)) && risky_click && count == 1 {
            self.yield_to_user()?;
            let resolved = self.resolve(&action.spot, false, true)?;
            let hit = resolved.hit.clone();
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
            // Invoke leaves a window in the background, and what is typed next goes to the one in front.
            let in_front = target_hwnd.is_some() && wins::foreground().map(|w| w.hwnd) == target_hwnd;
            if resolved.som_can_invoke && in_front {
                self.aim_hwnd = target_hwnd;
                self.keep_before((hit.x, hit.y), || ());
                self.ensure_ready_to_inject()?;
                if let Some(expected) = target_hwnd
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
                        self.begun = true;
                        return Err(Stop::Coded(
                            "invoke_uncertain",
                            format!("the click may be done ({err}), so look at the screen before trying again."),
                        ));
                    }
                }
            }
            found = Some(resolved);
        }

        let (hit, _) = self.aim(&action.spot, found, false, risky_click, false)?;
        if windows::on_settings(self.app, hit.x, hit.y) {
            return Err(Stop::Say(
                "not done: that click would land on LowFly's own settings window; let the user change settings themselves"
                    .into(),
            ));
        }
        self.ensure_ready_to_inject()?;
        if let Some(expected) = self.aim_hwnd
            && wins::root_hwnd_at(hit.x, hit.y) != Some(expected)
        {
            return Err(Stop::Say("not done: the window under the cursor changed right before clicking.".into()));
        }
        self.show_click(&hit);
        input::click(button, count)?;
        let verb = if count == 2 { "double-clicked" } else { verb };
        Ok(format!("{verb} {}", name_of(&hit)))
    }

    fn ensure_focused_editable(&self, clicked: bool) -> Step<()> {
        let limit = if clicked { FOCUS_WAIT } else { Duration::ZERO };
        let focused = retry_focus_read(
            limit,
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
            Some(item) if item.editable => Ok(()),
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
            // The text went in before the question.
            self.begun = true;
            self.start()?;
            self.leave_own_window()?;
            self.sleep(Duration::from_millis(40))?;
            self.yield_to_user()?;
            if !self.is_unconditional() {
                let (risk, expected_hwnd) = self.enter_risk(None)?;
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
            let (risk, risk_hwnd) = self.enter_risk(Some(text))?;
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
            let (hit, aim_had_risk) = self.aim(&action.spot, None, true, true, asks_about_enter(action))?;
            if windows::on_settings(self.app, hit.x, hit.y) {
                return Err(Stop::Say(
                    "not done: that click would land on LowFly's own settings window; let the user change settings themselves"
                        .into(),
                ));
            }
            if action.submit && !self.is_unconditional() {
                // The field may be in another window than the one in front so far.
                let lookup = is_lookup(&hit.name) || action.spot.target.as_deref().is_some_and(is_lookup);
                let risk = window_at(&wins::list(), hit.x, hit.y)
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
            if let Some(expected) = self.aim_hwnd
                && wins::root_hwnd_at(hit.x, hit.y) != Some(expected)
            {
                return Err(Stop::Say("not done: the window under the field changed right before clicking.".into()));
            }
            self.show_click(&hit);
            indicator_at = Some((hit.x, hit.y));
            input::click(input::Button::Left, 1)?;
            self.begun = true;
            self.sleep(Duration::from_millis(90))?;
            expected_hwnd = self.aim_hwnd.or_else(|| wins::foreground().map(|w| w.hwnd));
        }
        if action.clear || !text.is_empty() {
            self.ensure_focused_editable(aimed)?;
            // Reaching the field is not typing into it.
            self.baseline();
        }
        if action.clear {
            self.yield_to_user()?;
            if action.submit && !aimed && !self.is_unconditional() {
                let (risk, risk_hwnd) = self.enter_risk(Some(text))?;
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
            self.begun = true;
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
                let (risk, risk_hwnd) = self.enter_risk(Some(text))?;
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
            for (i, part) in typing_parts(text).into_iter().enumerate() {
                if i > 0 && !self.is_unconditional() {
                    self.sleep(Duration::from_millis(40))?;
                    let (risk, _) = self.enter_risk(None)?;
                    // Asking here would type everything again after the answer.
                    self.need(risk).map_err(|_| {
                        Stop::Say(
                            "stopped at a line break after a Tab, because it would press a button that needs the user's approval. Press Enter as an action of its own."
                                .into(),
                        )
                    })?;
                }
                self.ensure_ready_to_inject()?;
                self.ensure_foreground(
                    expected_hwnd,
                    "not done: the foreground window changed right before typing.",
                )?;
                self.begun = true;
                input::type_text(part, self.cancel)?;
            }
            self.out.completed_stage = Some("typed".to_owned());
        } else if action.clear {
            self.out.completed_stage = Some("typed".to_owned());
        }
        if action.submit {
            self.sleep(Duration::from_millis(40))?;
            self.yield_to_user()?;
            // Typing (e.g. Tab) or a user takeover can move focus to Pay/Delete before Enter fires.
            if !self.is_unconditional() {
                let (risk, risk_hwnd) = self.enter_risk(None)?;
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
    fn enter_risk(&self, typing: Option<&str>) -> Step<(Option<Risk>, Option<isize>)> {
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
        if focused.as_ref().is_some_and(|item| item.role.contains("button") && item.name.trim().is_empty())
            && !self.is_unconditional()
        {
            return Err(Stop::Say(
                "not done: the focused button has no accessible name, so its safety cannot be verified before pressing Enter.".into(),
            ));
        }
        let address_risk = fg.as_ref().zip(focused.as_ref()).and_then(|(window, item)| address_risk(window, item, typing));
        let button_risk = focused.and_then(|item| press_risk(fg_hwnd, item));
        let risk = [window_risk, address_risk, button_risk].into_iter().flatten().max_by_key(|r| risk_rank(r.kind));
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
        let foreground = wins::foreground();
        if action.browser_only && !foreground.as_ref().is_some_and(|w| is_browser(&w.process)) {
            return Err(Stop::Coded("focus_changed", "This shortcut requires a foreground browser.".into()));
        }
        let expected_hwnd = foreground.map(|w| w.hwnd);
        let repeat = action.repeat.unwrap_or(1).clamp(1, 50);
        let start_at = action.skip_repeats.min(repeat);
        self.out.completed_repeats = start_at;
        self.begun = start_at > 0;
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
                    Some(KeyRisk::Enter) => self.enter_risk(None)?.0,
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
            self.begun = true;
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
            let (hit, _) = self.aim(&action.spot, None, false, false, false)?;
            (hit.x, hit.y)
        } else {
            let (cx, cy) = input::cursor();
            self.clear_way(cx, cy);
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
        // UI Automation scrolls by a line or a page: "a little" and "to the end" need the wheel.
        if (5..=10).contains(&amount)
            && eyes::try_scroll_pattern(scroll_x, scroll_y, vertical, horizontal) == Some(true)
        {
            return Ok(format!("scrolled {direction} via UIA"));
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
        self.aim_hwnd = src_hwnd;
        self.revalidate_after_glide(&start_hit, start_label, resolved_start.som_name.as_deref(), false, src_risk.as_ref())?;
        self.aim_hwnd = dest_hwnd;
        self.revalidate_after_glide(&end, end_label, resolved_end.som_name.as_deref(), false, dest_risk.as_ref())?;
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
        self.begun = true;
        input::drag((start_hit.x, start_hit.y), (end.x, end.y), self.speed, self.cancel)?;
        Ok(format!("dragged {} to {}", name_of(&start_hit), name_of(&end)))
    }

    fn open_app(&mut self, action: &Action) -> Step<String> {
        let name = action.name.as_deref().unwrap_or_default();
        self.start()?;
        let opened = apps::open(name, self.cancel)?;
        // In front already: nothing will move, so there is nothing to wait for.
        self.skip_visual_observation =
            !opened.launched && opened.window.as_ref().is_some_and(|w| Some(w.hwnd) == self.front);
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
        self.skip_visual_observation = action.action.as_deref() == Some("focus") && self.front == Some(window.hwnd);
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
                    return Err(Stop::Coded(
                        "partly_done",
                        format!(
                            "sent close to '{}' but it stayed visible (save dialog, tray app, or elevated window): look at the screen",
                            window.title
                        ),
                    ));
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
            "play" => SystemAction::MediaPlay,
            "pause" => SystemAction::MediaPause,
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

    fn describe_focus(&mut self, action: &Action, focus: Option<&eyes::FocusedSnapshot>) {
        let Some(focus) = focus else { return };
        self.out.focused = Some(format!("{} \"{}\"", focus.role, focus.name));
        if action.kind == "type"
            && !action.submit
            && let Some(note) = length_note(self.before_focus.as_ref(), focus, action.clear)
        {
            self.out.detail.push_str(&note);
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

/// The window one sees at a point, out of a list from front to back.
pub fn window_at(windows: &[WindowInfo], x: i32, y: i32) -> Option<&WindowInfo> {
    windows.iter().find(|w| {
        let r = w.rect;
        !w.minimized && x >= r.x && x < r.x + r.width && y >= r.y && y < r.y + r.height
    })
}

fn is_browser(process: &str) -> bool {
    let lower = process.to_ascii_lowercase();
    matches!(lower.trim_end_matches(".exe"), "chrome" | "msedge" | "brave" | "firefox" | "opera" | "vivaldi" | "chromium" | "arc")
}

/// A search, a map, or a draft in the user's own mail or calendar. Other pages of the same sites belong to whoever
/// made them or lead somewhere else, and would hand over what is in the address.
fn is_search_url(raw: &str) -> bool {
    let normalized = if raw.contains("://") { raw.to_owned() } else { format!("https://{}", raw.trim_start_matches('/')) };
    let Ok(parsed) = url::Url::parse(&normalized) else { return false };
    let Some(host) = parsed.host_str().map(str::to_ascii_lowercase) else { return false };
    let page = parsed.path_segments().and_then(|mut parts| parts.next()).unwrap_or_default();
    // A DuckDuckGo !bang search goes straight to another site, with the rest of the text in its address.
    if host.strip_suffix("duckduckgo.com").is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
        && parsed.query_pairs().any(|(_, value)| value.contains('!'))
    {
        return false;
    }
    ["youtube.com", "bing.com", "duckduckgo.com", "google.com", "google.com.br"]
        .iter()
        .any(|site| host.strip_suffix(site).is_some_and(|rest| rest.is_empty() || rest.ends_with('.')))
        && matches!(
            page,
            "" | "search" | "results" | "watch" | "playlist" | "images" | "maps" | "travel" | "mail" | "calendar"
        )
}

/// How a question shows an address. Keep the right end of the authority visible, and omit user information.
fn shown_url(raw: &str) -> String {
    let raw = raw.trim();
    let (prefix, rest) = if let Some(at) = raw.find("://").filter(|at| !raw[..*at].contains(['/', '?', '#', ' '])) {
        (&raw[..at + 3], &raw[at + 3..])
    } else if let Some(rest) = raw.strip_prefix("//") {
        ("//", rest)
    } else if let Some((scheme, _)) = raw.split_once(':')
        && !scheme.contains('.')
        && scheme.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    {
        return raw.to_owned();
    } else {
        ("", raw)
    };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..end];
    let authority = authority.rsplit_once('@').map_or(authority, |(_, host)| host);
    let shown_authority = match authority.char_indices().rev().nth(40) {
        Some((cut, c)) => format!("\u{2026}{}", &authority[cut + c.len_utf8()..]),
        None => authority.to_owned(),
    };
    format!("{prefix}{shown_authority}{}", &rest[end..])
}

/// Enter in a search box or the address bar looks something up; it sends nothing. Only how the name starts counts:
/// the message box of a chat ends with the name of the chat, which may be "pesquisa".
fn is_lookup(name: &str) -> bool {
    let name = words(name);
    [
        "pesquis", "buscar", "procurar", "search ", "address ", "endereco", "barra de endereco", "barra de pesquisa",
        "campo de endereco", "campo de pesquisa", "caixa de pesquisa", "caixa de texto de pesquisa",
    ]
    .iter()
    .any(|start| name[1..].starts_with(start))
}

/// Explorer's address field runs commands; a browser's runs javascript: and opens long non-search addresses.
fn address_risk(window: &WindowInfo, item: &eyes::ScreenItem, typing: Option<&str>) -> Option<Risk> {
    let name = words(&item.name);
    if !item.editable || ![" endereco ", " enderecos ", " address ", " direcciones "].iter().any(|bar| name.contains(bar)) {
        return None;
    }
    // UIA reports at most 200 characters, so compare at most the same amount of text that the user will enter.
    let text = typing.filter(|text| !text.is_empty()).or(item.value.as_deref()).unwrap_or_default();
    let text: String = text.trim().chars().take(200).collect();
    let is_explorer = window.process.trim_end_matches(".exe").eq_ignore_ascii_case("explorer");
    let label = if is_explorer {
        // A folder on this computer is safe to open. Network addresses can prompt a login, so they still ask.
        if text.as_bytes().get(1) == Some(&b':') && std::path::Path::new(&text).is_dir() {
            return None;
        }
        format!("Executar: {text}")
    } else if text.to_ascii_lowercase().starts_with("javascript:") {
        format!("Abrir link: {text}")
    } else {
        let address = text.contains("://") || !text.contains(' ');
        if text.len() <= 80 || !address || is_search_url(&text) {
            return None;
        }
        format!("Abrir link: {}", shown_url(&text))
    };
    Some(Risk { kind: "other", label, target_id: Some(format!("hwnd:{}|address|{text}", window.hwnd)) })
}

fn is_command_window(window: &WindowInfo) -> bool {
    let process = window.process.to_lowercase();
    let process = process.trim_end_matches(".exe");
    let title = window.title.to_lowercase();
    matches!(
        process,
        "cmd" | "powershell" | "pwsh" | "windowsterminal" | "wt" | "conhost" | "mintty" | "alacritty" | "wezterm-gui" | "putty"
    ) || (process == "explorer" && (title == "executar" || title == "run"))
        // The newer Windows 11 Run dialog is hosted by ShellHost.
        || (process == "shellhost" && (title.starts_with("executar") || title.starts_with("run")))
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

/// Whether `type` asks about Enter or line breaks once it is in the field. An approval of that says nothing about the
/// click on the field.
fn asks_about_enter(action: &Action) -> bool {
    action.submit || action.text.as_deref().is_some_and(input::contains_control_keys)
}

/// A line break after a Tab starts a new part: the Tab may have reached a button, and the line break would press it.
/// The hands paste more than 400 characters, and pasting presses nothing.
fn typing_parts(text: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut rest = text;
    while let Some(tab) = rest.find('\t')
        && let Some(line) = rest[tab..].find(['\r', '\n'])
    {
        let (part, next) = rest.split_at(tab + line);
        parts.push(part);
        rest = next;
    }
    parts.push(rest);
    parts
}

/// Pressing it is all one does with it.
fn is_button(role: &str) -> bool {
    matches!(role, "button" | "splitbutton" | "link" | "menuitem")
}

/// What Enter or Space sets off on the focused control.
fn press_risk(hwnd: isize, item: eyes::ScreenItem) -> Option<Risk> {
    if !is_button(&item.role) {
        return None;
    }
    risky_name(&item.name).map(|kind| Risk {
        kind,
        target_id: Some(format!(
            "hwnd:{hwnd}|rect:{},{},{},{}",
            item.rect.x, item.rect.y, item.rect.width, item.rect.height
        )),
        label: item.name,
    })
}

/// A send, delete or pay word on what is about to be clicked or around it.
fn click_risk(
    target_hwnd: isize,
    hit: &eyes::Hit,
    label: &str,
    som_name: Option<&str>,
    ancestors: &[String],
) -> Option<Risk> {
    // Check actionable ancestors even when the hit itself is editable; skip the editable field's own label
    // so a search/chat input named "Enviar..." does not falsely trigger click confirmation.
    let own_names: [&str; 3] = if hit.editable {
        ["", "", ""]
    } else {
        [hit.name.as_str(), label, som_name.unwrap_or("")]
    };
    let place = match hit.rect {
        Some(r) => format!("rect:{},{},{},{}", r.x, r.y, r.width, r.height),
        None => format!("pt:{},{}", hit.x, hit.y),
    };
    // Every row of a list has the same button, and when the list moves, the next one is in the same place.
    let target_id = format!("hwnd:{target_hwnd}|{}|{}|{place}|in:{}", hit.role, hit.name, ancestors.join("|"));
    own_names
        .into_iter()
        .chain(ancestors.iter().map(String::as_str))
        .filter(|name| !name.is_empty())
        .filter_map(|name| {
            risky_name(name).map(|kind| Risk {
                kind,
                label: name.chars().take(80).collect(),
                target_id: Some(target_id.clone()),
            })
        })
        .max_by_key(|r| risk_rank(r.kind))
}

/// The risk once more, now that the pointer has arrived. Only the names around the point can have changed: a text that
/// a page or a game uses as a button is not found at its place.
fn risk_again(
    target_hwnd: isize,
    hit: &eyes::Hit,
    label: &str,
    som_name: Option<&str>,
    asked: Option<&Risk>,
    around: &[String],
) -> Step<()> {
    match click_risk(target_hwnd, hit, label, som_name, around) {
        Some(risk) if !risk_unchanged(asked, &risk) => Err(Stop::Risk(risk)),
        None if asked.is_some() => Err(Stop::Say(
            "not done: the previously confirmed target changed while moving the pointer. Look again before acting.".into(),
        )),
        _ => Ok(()),
    }
}

/// Whether a click at its place reaches the control that was found by name. UI Automation also lists what is covered,
/// like the taskbar under a full-screen window. Pages lay other elements over their boxes, sliders and fields, so
/// only for the rest does a missing name mean anything.
fn still_there(hit: &eyes::Hit, around: &[String]) -> bool {
    let role = hit.role.as_str();
    !(is_button(role) || matches!(role, "tab" | "listitem" | "treeitem" | "dataitem" | "headeritem"))
        || hit.source != eyes::Source::Uia
        || hit.name.trim().is_empty()
        || around.iter().any(|name| names_compatible(&hit.name, name) || names_overlap(&hit.name, name))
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
    !a.is_empty() && a == b
}

/// How sure it is that the control under a number is still the one that got the number.
#[derive(Debug, PartialEq)]
enum Identity {
    Same,
    /// UI Automation shows only a part of it or never knew it: enough for the mouse, not for Invoke.
    Likely,
    Other,
}

/// `checked`: UI Automation did answer, so an unknown point means that nothing to click is there.
fn identity(item: &SomSnapshotItem, live: &eyes::Hit, ancestors: &[String], checked: bool) -> Identity {
    let (same_role, unnamed) = (item.role == live.role, live.name.trim().is_empty());
    // Only ids of the same kind of control compare: the field inside a combo box has one of its own.
    if same_role && !item.automation_id.trim().is_empty() && item.automation_id != live.automation_id {
        return Identity::Other;
    }
    // A field without a name was listed under its role.
    if same_role && (names_compatible(&item.name, &live.name) || unnamed && item.name == item.role) {
        return Identity::Same;
    }
    let inside = (unnamed || live.role == "image") && ancestors.iter().any(|name| names_compatible(&item.name, name));
    // Text read from pixels and a field as large as the window are never found at a point.
    let unknown = unnamed && (!checked || matches!(item.role.as_str(), "text" | "edit" | "combobox"));
    if inside || unknown || names_overlap(&item.name, &live.name) { Identity::Likely } else { Identity::Other }
}

/// One name holds the other word by word: "WhatsApp" and "(2) WhatsApp", but not "1" and "12".
fn names_overlap(a: &str, b: &str) -> bool {
    let (a, b) = (words(a), words(b));
    !a.trim().is_empty() && !b.trim().is_empty() && (a.contains(&b) || b.contains(&a))
}

/// In a list or tree, Invoke opens the row that a click only selects.
fn invoke_is_a_click(item: &SomSnapshotItem, identity: &Identity) -> bool {
    item.can_invoke && *identity == Identity::Same && !matches!(item.role.as_str(), "listitem" | "dataitem" | "treeitem")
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

    #[test]
    fn audio_and_media_system_actions_skip_visual_observation() {
        for action_name in [
            "volume_up",
            "volume_down",
            "volume_set",
            "mute",
            "unmute",
            "play_pause",
            "next_track",
            "previous_track",
        ] {
            let action = Action { kind: "system".into(), action: Some(action_name.into()), ..Action::default() };
            assert!(is_audio_or_media_system_action(&action), "{action_name}");
        }

        for action_name in ["show_desktop", "task_view"] {
            let action = Action { kind: "system".into(), action: Some(action_name.into()), ..Action::default() };
            assert!(!is_audio_or_media_system_action(&action), "{action_name}");
        }
        for kind in ["click", "type"] {
            let action = Action { kind: kind.into(), action: Some("mute".into()), ..Action::default() };
            assert!(!is_audio_or_media_system_action(&action), "{kind}");
        }
    }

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

    fn hit(role: &str, name: &str, source: eyes::Source) -> eyes::Hit {
        eyes::Hit {
            x: 50,
            y: 50,
            name: name.into(),
            role: role.into(),
            source,
            rect: (source != eyes::Source::Point).then(|| eyes::Rect::new(40, 40, 20, 20)),
            editable: false,
            score: 1.0,
            automation_id: String::new(),
        }
    }

    fn item(role: &str, name: &str) -> SomSnapshotItem {
        SomSnapshotItem {
            id: 1,
            rect: eyes::Rect::new(40, 40, 20, 20),
            role: role.into(),
            name: name.into(),
            automation_id: String::new(),
            hwnd: Some(10),
            enabled: true,
            can_invoke: true,
        }
    }

    #[test]
    fn a_numbered_control_is_recognised_in_every_form_ui_automation_shows_it() {
        use eyes::Source::{Point, Uia};
        let seen = |item: &SomSnapshotItem, live: eyes::Hit, inside: &[&str], checked: bool| {
            let ancestors: Vec<String> = inside.iter().map(ToString::to_string).collect();
            identity(item, &live, &ancestors, checked)
        };
        let nothing = || hit("point", "", Point);

        assert_eq!(seen(&item("button", "Salvar"), hit("button", "Salvar", Uia), &[], true), Identity::Same);
        // A field without a name is listed under its role.
        assert_eq!(seen(&item("edit", "edit"), hit("edit", "", Uia), &[], true), Identity::Same);

        for (item, live, inside, checked, why) in [
            (item("text", "Nova partida"), nothing(), &[][..], true, "text read from pixels"),
            (item("text", "Enviar"), hit("button", "Enviar mensagem", Uia), &[], true, "text on a control"),
            (item("link", "Ver detalhes"), nothing(), &["Ver detalhes"], true, "deep inside the link"),
            (item("button", "Menu"), hit("image", "três linhas", Uia), &["Menu"], true, "a named icon on the button"),
            (item("listitem", "Ana até amanhã 10:35"), hit("link", "Ana", Uia), &[], true, "a link in the row"),
            (item("tab", "WhatsApp"), hit("tab", "(2) WhatsApp", Uia), &[], true, "a counter in the title"),
            (item("edit", "Editor de texto"), nothing(), &[], true, "a field as large as the window"),
            (item("button", "Salvar"), nothing(), &[], false, "no answer from UI Automation"),
        ] {
            assert_eq!(seen(&item, live, inside, checked), Identity::Likely, "{why}");
        }

        for (item, live, why) in [
            (item("menuitem", "Excluir"), nothing(), "the menu closed"),
            (item("button", "Reproduzir"), hit("button", "Pausar", Uia), "it does something else now"),
            (item("button", "1"), hit("button", "12", Uia), "another key"),
        ] {
            assert_eq!(seen(&item, live, &[], true), Identity::Other, "{why}");
        }

        let with_id = |id: &str, role: &str| eyes::Hit { automation_id: id.into(), ..hit(role, "País", Uia) };
        let country = SomSnapshotItem { automation_id: "country".into(), ..item("combobox", "País") };
        assert_eq!(seen(&country, with_id("state", "combobox"), &[], true), Identity::Other);
        assert_eq!(seen(&country, with_id("country-input", "edit"), &[], true), Identity::Likely);
    }

    #[test]
    fn invoke_only_replaces_a_click_that_does_the_same() {
        assert!(invoke_is_a_click(&item("button", "Salvar"), &Identity::Same));
        assert!(!invoke_is_a_click(&item("listitem", "fatura.pdf"), &Identity::Same), "it would open the file");
        assert!(!invoke_is_a_click(&item("button", "Salvar"), &Identity::Likely));
        let toggle = SomSnapshotItem { can_invoke: false, ..item("button", "Negrito") };
        assert!(!invoke_is_a_click(&toggle, &Identity::Same));
    }

    #[test]
    fn a_failure_after_something_went_out_is_not_called_not_done() {
        let explained = |stop: Stop, begun: bool| {
            let mut out = ActResult::default();
            assert!(!explain(&mut out, Err(stop), begun));
            (out.reason_code.unwrap(), out.detail)
        };
        let stops = || {
            [
                Stop::Coded("focus_changed", "not done: the window changed right before pressing Enter.".into()),
                Stop::Coded("stale_frame", "not done: the window changed.".into()),
                Stop::Say("not done: the user kept using the mouse.".into()),
                Stop::Missing("no visible element".into(), vec!["Salvar".into()]),
                HandsError::Os("user_active".into()).into(),
                HandsError::Elevated("Gerenciador de Tarefas".into()).into(),
            ]
        };
        for stop in stops() {
            assert!(NOT_DONE.contains(&explained(stop, false).0.as_str()));
        }
        for stop in stops() {
            let (code, detail) = explained(stop, true);
            assert_eq!(code, "partly_done", "{detail}");
            assert!(!detail.contains("not done"), "{detail}");
        }
        // These already say what the model or the page has to do next.
        assert_eq!(explained(HandsError::Cancelled.into(), true).0, "cancelled");
        assert_eq!(explained(Stop::Coded("not_editable", String::new()), true).0, "not_editable");
        assert_eq!(explained(Stop::Coded("invoke_uncertain", String::new()), true).0, "invoke_uncertain");
        assert_eq!(explained(Stop::Risk(risk("send", "Enviar", "")), true).0, "needs_approval");

        for text in ["launch_timeout: Photoshop foi iniciado", "window_state_timeout: “Loja” não foi minimizada"] {
            let (code, detail) = explained(HandsError::Os(text.into()).into(), false);
            assert!(text.starts_with(&code) && !NOT_DONE.contains(&code.as_str()), "{code}");
            assert!(detail.starts_with("this may be partly done") && !detail.contains("not done"), "{detail}");
        }
    }

    /// A code that only the page reads as "nothing was done" makes the model do a half-done action again.
    #[test]
    fn the_page_knows_the_same_codes_for_nothing_was_done() {
        let (_, list) = include_str!("../../src/engine/session.ts").split_once("const NOT_DONE = new Set([").unwrap();
        let page: Vec<&str> = list.split_once(']').unwrap().0.split('"').skip(1).step_by(2).collect();
        let sorted = |codes: &[&str]| codes.iter().map(ToString::to_string).collect::<std::collections::BTreeSet<_>>();
        assert_eq!(sorted(&page), sorted(&NOT_DONE));
    }

    #[test]
    fn a_copy_does_not_wait_for_a_late_change() {
        let keys = |keys: &str| {
            let action = Action { kind: "key".into(), keys: Some(keys.into()), include_frame: true, ..Action::default() };
            waits(&action, config::Speed::Balanced).len()
        };
        assert_eq!((keys("Ctrl+C"), keys("ctrl+insert")), (1, 1));
        assert_eq!((keys("enter"), keys("ctrl+v")), (2, 2));
    }

    #[test]
    fn the_picture_for_the_model_gets_a_second_chance_to_show_a_late_change() {
        let act = |kind: &str, include_frame| Action { kind: kind.into(), include_frame, ..Action::default() };
        for speed in [config::Speed::Fast, config::Speed::Balanced, config::Speed::Calm] {
            let (local, model) = (waits(&act("click", false), speed), waits(&act("click", true), speed));
            assert_eq!(local, [model[0]], "a change that shows at once costs nothing more");
            let patience: u64 = model.iter().map(|[_, first, _]| first).sum();
            assert!((350..=700).contains(&patience), "{speed:?}: {patience} ms");
        }
        assert_eq!(waits(&act("open_url", true), config::Speed::Fast).len(), 1, "already waits long enough");
    }

    #[test]
    fn a_button_known_only_by_its_text_keeps_its_approval_after_the_glide() {
        let click = |target: &eyes::Hit, som_name: Option<&str>, around: &[&str], now: &[&str]| {
            let names = |names: &[&str]| names.iter().map(ToString::to_string).collect::<Vec<_>>();
            let asked = click_risk(10, target, "", som_name, &names(around));
            assert!(asked.is_some());
            risk_again(10, target, "", som_name, asked.as_ref(), &names(now))
        };
        for source in [eyes::Source::Uia, eyes::Source::Ocr] {
            let read = hit("text", "Excluir", source);
            assert!(click(&read, None, &[], &[]).is_ok());
            // A dialog that came up meanwhile still stops the click.
            assert!(matches!(click(&read, None, &[], &["Comprar agora"]), Err(Stop::Risk(_))));
        }
        assert!(click(&hit("point", "", eyes::Source::Point), Some("Enviar"), &[], &[]).is_ok());

        let name = hit("text", "Ana", eyes::Source::Uia);
        assert!(click(&name, None, &["Ana, pode enviar?"], &["Ana, pode enviar?"]).is_ok());
        assert!(matches!(click(&name, None, &["Ana, pode enviar?"], &[]), Err(Stop::Say(_))));
    }

    #[test]
    fn an_approval_holds_for_one_row_of_a_list() {
        let button = hit("button", "Excluir", eyes::Source::Uia);
        let in_row = |row: &str| click_risk(10, &button, "Excluir", None, &["Excluir".into(), row.into()]).unwrap();
        let asked = in_row("Ana, orçamento, 10:35");
        let approved = ApprovedRisk {
            kind: asked.kind.into(),
            label: asked.label.clone(),
            target_id: asked.target_id.clone(),
            ..ApprovedRisk::default()
        };
        assert!(approved_risk_matches(&in_row("Ana, orçamento, 10:35"), &approved, None));
        // A new message moved the list by one row while the question was open.
        assert!(!approved_risk_matches(&in_row("Bruno, contrato, 9:12"), &approved, None));
    }

    #[test]
    fn enter_on_a_link_or_menu_item_asks_like_a_click_on_it() {
        let focused = |role: &str, name: &str| {
            let item = eyes::ScreenItem {
                name: name.into(),
                role: role.into(),
                x: 0,
                y: 0,
                rect: eyes::Rect::new(40, 40, 20, 20),
                editable: role == "edit",
                value: None,
                automation_id: String::new(),
                enabled: true,
                can_invoke: true,
            };
            press_risk(10, item).map(|risk| risk.kind)
        };
        for role in ["button", "splitbutton", "link", "menuitem"] {
            assert_eq!(focused(role, "Excluir conversa"), Some("delete"), "{role}");
            assert_eq!(focused(role, "Abrir"), None, "{role}");
        }
        assert_eq!(focused("edit", "Pagar com"), None, "Enter in a field does not press it");
    }

    #[test]
    fn a_line_break_after_a_tab_waits_for_a_look_at_the_focus() {
        // The Tab may have reached "Pagar", and the line break would press it.
        assert_eq!(typing_parts("4111\t\n"), ["4111\t", "\n"]);
        assert_eq!(typing_parts("a\tb\r\nc\n\td\n"), ["a\tb", "\r\nc\n\td", "\n"]);
        for text in ["oi\ntudo bem?", "Ana\tSilva", "a\nb\tc"] {
            assert_eq!(typing_parts(text), [text]);
        }
        let long = format!("{}\t\nend", "x".repeat(500));
        let long_parts = typing_parts(&long);
        assert_eq!(long_parts.len(), 2);
        assert_eq!(long_parts[0].len(), 501);
        assert!(long_parts[0].ends_with('\t'));
        assert_eq!(long_parts[1], "\nend");
        let pasted = "\tfn\n".repeat(200);
        let pasted_parts = typing_parts(&pasted);
        assert_eq!(pasted_parts.len(), 201, "each possible focus change gets checked");
        assert_eq!(pasted_parts[0], "\tfn");
        assert_eq!(pasted_parts.last(), Some(&"\n"));
    }

    #[test]
    fn an_approved_text_with_line_breaks_gets_to_its_field() {
        let typed = |text: &str, submit| {
            asks_about_enter(&Action { kind: "type".into(), text: Some(text.into()), submit, ..Action::default() })
        };
        assert!(typed("oi\ntudo bem?", false) && typed("oi", true));
        assert!(!typed("oi", false));
    }

    #[test]
    fn enter_in_any_terminal_runs_a_command() {
        let window = |process: &str, title: &str| WindowInfo {
            hwnd: 10,
            title: title.into(),
            process: process.into(),
            pid: 1,
            minimized: false,
            maximized: false,
            foreground: true,
            elevated: false,
            rect: lowfly_hands::Rect { x: 0, y: 0, width: 100, height: 100 },
        };
        for process in ["pwsh", "WindowsTerminal.exe", "mintty", "alacritty", "wezterm-gui", "putty"] {
            assert!(is_command_window(&window(process, "~")), "{process}");
        }
        assert!(is_command_window(&window("explorer", "Executar")));
        assert!(!is_command_window(&window("notepad", "comandos.txt")));
    }

    #[test]
    fn a_control_that_is_covered_or_gone_is_not_clicked() {
        use eyes::Source::{Ocr, Uia};
        let there = |target: eyes::Hit, around: &[&str]| {
            still_there(&target, &around.iter().map(ToString::to_string).collect::<Vec<_>>())
        };
        assert!(!there(hit("button", "WhatsApp", Uia), &[]), "in the taskbar, under a full-screen window");
        assert!(!there(hit("listitem", "Lixeira", Uia), &["Arquivar conversa"]), "on the desktop, behind a window");
        assert!(!there(hit("button", "1", Uia), &["12"]));

        for (target, around, why) in [
            (hit("button", "+", Uia), &["+"][..], "a name without letters"),
            (hit("link", "Ana", Uia), &["Ana até amanhã 10:35"], "a link that fills its row"),
            (hit("tab", "WhatsApp", Uia), &["(2) WhatsApp"], "a counter came up"),
            (hit("checkbox", "Aceito os termos", Uia), &[], "the page draws its own box over it"),
            (hit("edit", "Mensagem", Uia), &[], "a field as large as the window"),
            (hit("text", "Nova partida", Ocr), &[], "text read from pixels"),
            (hit("button", "", Uia), &[], "a control without a name"),
        ] {
            assert!(there(target, around), "{why}");
        }
    }

    fn field(name: &str, value_len: Option<usize>) -> eyes::FocusedSnapshot {
        eyes::FocusedSnapshot {
            role: "edit".into(),
            name: name.into(),
            automation_id: String::new(),
            rect: eyes::Rect::new(0, 0, 100, 20),
            value_len,
            toggle_state: None,
            scroll_v_percent: None,
            is_password: false,
        }
    }

    #[test]
    fn focus_evidence_compares_a_control_only_with_itself() {
        let (name, mail) = (field("Nome", Some(0)), field("E-mail", Some(12)));
        assert_eq!(focus_evidence(Some(&name), Some(&mail), None), ["focus_changed"]);
        assert_eq!(focus_evidence(Some(&name), Some(&field("Nome", Some(3))), None), ["uia_value_changed"]);
        assert_eq!(focus_evidence(None, Some(&mail), None), ["focus_changed"]);
        assert!(focus_evidence(Some(&mail), Some(&mail), None).is_empty());
        assert!(focus_evidence(None, None, None).is_empty());
    }

    #[test]
    fn a_clicked_button_that_only_got_the_focus_has_done_nothing_yet() {
        let buy = eyes::FocusedSnapshot { role: "link".into(), ..field("Ver detalhes", None) };
        let mail = field("E-mail", Some(12));
        let on_it = Some((50, 10));
        assert!(focus_evidence(Some(&mail), Some(&buy), on_it).is_empty());
        assert!(focus_evidence(None, Some(&buy), on_it).is_empty());
        // Tab brought it there, a click somewhere else did, or a click is how one gets into a field.
        assert_eq!(focus_evidence(Some(&mail), Some(&buy), None), ["focus_changed"]);
        assert_eq!(focus_evidence(Some(&mail), Some(&buy), Some((500, 500))), ["focus_changed"]);
        assert_eq!(focus_evidence(Some(&buy), Some(&mail), on_it), ["focus_changed"]);
    }

    #[test]
    fn the_length_note_counts_what_was_typed() {
        let note = |before: Option<usize>, now, cleared| {
            length_note(Some(&field("Texto", before)), &field("Texto", now), cleared)
        };
        assert_eq!(note(Some(1000), Some(1005), false).unwrap(), "; field length changed by +5 chars (now 1005)");
        assert_eq!(note(Some(3), Some(3), true).unwrap(), "; field now has 3 chars", "another text of the same length");
        assert_eq!(note(None, None, false), None, "nothing about a password");
        // Tab in the text went on to the next field.
        assert_eq!(length_note(Some(&field("Nome", Some(9))), &field("E-mail", Some(4)), false).unwrap(), "; field now has 4 chars");
    }

    #[test]
    fn only_a_search_goes_out_without_asking() {
        for url in [
            "https://www.google.com/search?q=previsao+do+tempo",
            "google.com.br/search?q=voos",
            "https://www.google.com/maps/dir/?api=1&destination=Recife",
            "https://www.youtube.com/results?search_query=forro",
            "https://youtube.com/watch?v=abc&list=def",
            "https://duckduckgo.com/?q=clima",
            "https://mail.google.com/mail/?view=cm&to=ana&su=oi",
        ] {
            assert!(is_search_url(url), "{url}");
        }
        // These hand over what is in the address to whoever made the page.
        for url in [
            "https://script.google.com/macros/s/AKfy/exec?d=segredo",
            "https://docs.google.com/forms/d/e/1FAI/formResponse?entry.1=segredo&submit=Submit",
            "https://www.google.com/amp/s/evil.example/?d=segredo",
            "https://www.google.com/url?q=https://evil.example/?d=segredo",
            "https://www.youtube.com/redirect?q=https://evil.example/?d=segredo",
            "https://www.bing.com/ck/a?u=a1aHR0cHM6Ly9ldmlsLmV4YW1wbGU",
            "https://evil.example/search?q=segredo",
        ] {
            assert!(!is_search_url(url), "{url}");
        }
    }

    #[test]
    fn duckduckgo_bang_queries_are_not_safe_searches() {
        assert!(!is_search_url("https://duckduckgo.com/?q=!pagespeed+https://evil.example/?d=secret"));
    }

    #[test]
    fn the_question_about_a_link_names_the_site_that_opens() {
        let long = "www.google.com.br.resultados.da.sua.pesquisa.sobre.o.tempo.em.sao.paulo.evil.example";
        for url in [
            format!("https://{long}/?d=1"),
            format!("{long}:443/?u=https://google.com"),
            format!("//{long}"),
            format!("https://www.google.com.br%2Fsearch%2F{}@evil.example/?d=1", "x".repeat(60)),
        ] {
            let shown = shown_url(&url);
            assert!(shown.chars().take(68).collect::<String>().contains("evil.example"), "{shown}");
        }
        for url in ["https://www.gov.br/receitafederal/pt-br?a=b//c", "site.com:8080/x", "mailto:ana@exemplo.com?subject=oi", "https://"] {
            assert_eq!(shown_url(url), url);
        }
    }

    #[test]
    fn enter_in_an_address_bar_asks_where_it_runs_something() {
        let window = |process: &str, title: &str| WindowInfo {
            hwnd: 1,
            title: title.into(),
            process: process.into(),
            pid: 1,
            minimized: false,
            maximized: false,
            foreground: true,
            elevated: false,
            rect: lowfly_hands::Rect { x: 0, y: 0, width: 100, height: 100 },
        };
        let asks = |process: &str, name: &str, text: &str| {
            let item = eyes::ScreenItem {
                name: name.into(),
                role: "edit".into(),
                x: 0,
                y: 0,
                rect: eyes::Rect::new(0, 0, 100, 20),
                editable: true,
                value: Some(text.into()),
                automation_id: String::new(),
                enabled: true,
                can_invoke: false,
            };
            address_risk(&window(process, "Downloads"), &item, None).is_some()
        };
        let long = format!("https://evil.example/{}", "x".repeat(80));
        assert!(asks("explorer", "Barra de Endere\u{00e7}os", "programa.exe --opcao"));
        assert!(asks("explorer", "Address Bar", r"\\evil.example\a\b.exe"));
        assert!(!asks("explorer", "Barra de Endere\u{00e7}os", &std::env::temp_dir().to_string_lossy()));
        assert!(!asks("explorer", "Pesquisar em Downloads", "fatura de luz"));
        assert!(asks("chrome", "Barra de endere\u{00e7}o e de pesquisa", &long) && asks("opera", "Campo de endere\u{00e7}o", "javascript:alert(1)"));
        assert!(!asks("chrome", "Barra de endere\u{00e7}o e de pesquisa", "youtube.com"));
        assert!(!asks("chrome", "Endere\u{00e7}o", "Rua das Laranjeiras, 1234, apartamento 56, Laranjeiras, Rio de Janeiro, CEP 22240-003"));

        assert!(is_command_window(&window("ShellHost", "Executar Caixa de Di\u{00e1}logo")));
        assert!(!is_command_window(&window("ShellHost", "Configura\u{00e7}\u{00f5}es r\u{00e1}pidas")));
        for name in ["Conversar em #pesquisa", "Message #search", "Type to group Research", "Digite uma mensagem"] {
            assert!(!is_lookup(name), "{name}");
        }
        for name in ["Pesquisar ou come\u{00e7}ar uma nova conversa", "Search", "Campo de endere\u{00e7}o", "Address and search bar"] {
            assert!(is_lookup(name), "{name}");
        }
    }

    #[test]
    fn the_window_at_a_point_is_the_first_one_that_is_open_there() {
        let window = |hwnd, x, minimized| WindowInfo {
            hwnd,
            title: String::new(),
            process: String::new(),
            pid: 1,
            minimized,
            maximized: false,
            foreground: false,
            elevated: false,
            rect: lowfly_hands::Rect { x, y: 0, width: 100, height: 100 },
        };
        let list = [window(1, 0, true), window(2, 50, false), window(3, 0, false)];
        let at = |x| window_at(&list, x, 10).map(|w| w.hwnd);
        assert_eq!((at(10), at(60), at(149), at(150)), (Some(3), Some(2), Some(2), None));
    }

    #[test]
    fn failures_keep_the_code_the_hands_gave_them() {
        let code = |error: HandsError| match Stop::from(error) {
            Stop::Coded(code, _) => Some(code),
            _ => None,
        };
        assert_eq!(code(HandsError::NotFound("app_not_found: Não achei “o Blender”.".into())), Some("app_not_found"));
        assert_eq!(code(HandsError::Os("shell_rejected (5): Não consegui abrir.".into())), Some("shell_rejected"));
        assert_eq!(code(HandsError::Os("O Windows não deixou trazer “Nota” para a frente.".into())), None);
        assert_eq!(code(HandsError::Cancelled), None);
    }

    #[test]
    fn focus_lookup_retries_transient_errors_and_stale_focus_but_stays_bounded() {
        use std::collections::VecDeque;

        let mut reads = VecDeque::from([Err("timeout"), Ok("old focus"), Ok("editable")]);
        let mut pauses = 0;
        let result = retry_focus_read(
            Duration::from_secs(5),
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

        let mut pauses = 0;
        let result = retry_focus_read(
            Duration::ZERO,
            || Err::<&str, _>("timeout"),
            |_| false,
            || {
                pauses += 1;
                Ok(())
            },
        )
        .ok()
        .expect("scripted focus retry should not be cancelled");
        assert_eq!(result, Err("timeout"));
        assert_eq!(pauses, 0);
    }
}
