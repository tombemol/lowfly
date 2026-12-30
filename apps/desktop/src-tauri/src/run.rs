//! Carries out one action with the hands and the eyes. Blocking; see act.rs for the queue.
use lowfly_eyes as eyes;
use lowfly_hands::{Cancel, HandsError, Side, Speed, SystemAction, WindowInfo, apps, guard, input, system, windows as wins};
use serde_json::json;
use std::{thread, time::{Duration, Instant}};
use tauri::{AppHandle, Emitter, Manager};

use crate::{
    Shell,
    act::{ActResult, Action, HitInfo, KeyRisk, Risk, Spot, is_messaging, key_risk, risky_name, to_normalized, to_physical},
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
    before: Option<u64>,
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
        before: None,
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
        eyes::wait_settled(&run.monitor, SETTLE_MIN, run.settle, &|| cancel.is_cancelled());
    }
    let window = wins::foreground();
    if let (Some(before), Some(after)) = (run.before, run.hash()) {
        run.out.changed = before != after;
    }
    run.out.changed |= acted && window.as_ref().map(|w| w.hwnd) != front;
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

    fn hash(&self) -> Option<u64> {
        eyes::capture(&self.monitor, 160, 30).ok().map(|f| f.hash)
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

    fn resolve(&self, spot: &Spot, editable: bool) -> Step<eyes::Hit> {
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
            return Ok(eyes::Hit {
                x,
                y,
                name: String::new(),
                role: "point".into(),
                source: eyes::Source::Point,
                rect: None,
                editable: false,
                score: 1.0,
            });
        }
        let shown = label.clone().unwrap_or_default();
        let found = eyes::resolve(&eyes::Query { label, point, editable }, RESOLVE_BUDGET);
        found.hit.ok_or_else(|| {
            let closest = if found.candidates.is_empty() {
                "nothing similar is visible; look again or scroll".to_owned()
            } else {
                format!("closest: {}", found.candidates.join(", "))
            };
            Stop::Missing(format!("no visible element matches '{shown}'; {closest}"), found.candidates)
        })
    }

    fn need(&self, risk: Option<Risk>) -> Step<()> {
        match risk {
            Some(risk) if !self.approved => Err(Stop::Risk(risk)),
            _ => Ok(()),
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
    fn aim(&mut self, spot: &Spot, editable: bool, risky_click: bool) -> Step<eyes::Hit> {
        for _ in 0..4 {
            self.yield_to_user()?;
            if let (Some(x), Some(y)) = (spot.x, spot.y) {
                let m = &self.monitor;
                let (x, y) = to_physical((m.x, m.y), (m.width, m.height), x, y);
                self.clear_way(x, y);
            }
            let hit = self.resolve(spot, editable)?;
            self.note_hit(&hit);
            self.clear_way(hit.x, hit.y);
            if risky_click && !hit.editable {
                let label = spot.target.as_deref().unwrap_or_default();
                let risk = [hit.name.as_str(), label].into_iter().find_map(|name| {
                    risky_name(name).map(|kind| Risk { kind, label: name.chars().take(80).collect() })
                });
                self.need(risk)?;
            }
            self.show_target(&hit, if hit.name.is_empty() { spot.target.as_deref().unwrap_or("") } else { &hit.name }, false);
            let monitor = self.monitor.clone();
            let need_hash = self.before.is_none();
            let (moved, before) = thread::scope(|scope| {
                let shot = need_hash.then(|| scope.spawn(move || eyes::capture(&monitor, 160, 30).ok().map(|f| f.hash)));
                let moved = input::move_to(hit.x, hit.y, self.speed, self.cancel);
                (moved, shot.and_then(|s| s.join().ok().flatten()))
            });
            self.before = self.before.or(before);
            match moved {
                // The user took the mouse in the last moment: wait and aim again.
                Err(HandsError::Os(_)) if guard::user_active() => continue,
                other => other?,
            }
            self.check()?;
            let (x, y) = input::cursor();
            if !guard::user_active() && (x - hit.x).abs() <= 2 && (y - hit.y).abs() <= 2 {
                return Ok(hit);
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
                let hit = self.aim(&action.spot, false, false)?;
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
                    self.need(Some(Risk { kind: "other", label: format!("Abrir link: {}", url.chars().take(80).collect::<String>()) }))?;
                }
                apps::open_url(url)?;
                self.settle = SETTLE_OPEN;
                Ok(format!("opened {url} in the default browser"))
            }
            "window" => self.window(action),
            "system" => self.system(action),
            "highlight" => self.highlight(action),
            "wait" => {
                self.before = self.hash();
                self.sleep(Duration::from_millis(action.ms.unwrap_or(1000.0).clamp(0.0, 10_000.0) as u64))?;
                Ok("waited".into())
            }
            other => Err(Stop::Say(format!("unknown action '{other}'"))),
        }
    }

    /// For actions that do not aim at a spot.
    fn start(&mut self) -> Step<()> {
        self.yield_to_user()?;
        self.before = self.before.or_else(|| self.hash());
        self.check()
    }

    fn click(&mut self, action: &Action) -> Step<String> {
        let (button, verb) = match action.button.as_deref() {
            Some("right") => (input::Button::Right, "right-clicked"),
            Some("middle") => (input::Button::Middle, "middle-clicked"),
            _ => (input::Button::Left, "clicked"),
        };
        let count = action.count.unwrap_or(1).clamp(1, 3);
        let hit = self.aim(&action.spot, false, button == input::Button::Left)?;
        if windows::on_settings(self.app, hit.x, hit.y) {
            return Err(Stop::Say(
                "not done: that click would land on LowFly's own settings window; let the user change settings themselves"
                    .into(),
            ));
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
        if action.submit && !aimed {
            self.need(self.enter_risk())?;
        }
        if aimed {
            let hit = self.aim(&action.spot, true, true)?;
            if windows::on_settings(self.app, hit.x, hit.y) {
                return Err(Stop::Say(
                    "not done: that click would land on LowFly's own settings window; let the user change settings themselves"
                        .into(),
                ));
            }
            if action.submit {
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
                self.need(risk)?;
            }
            self.show_click(&hit);
            input::click(input::Button::Left, 1)?;
            self.sleep(Duration::from_millis(90))?;
        }
        if action.clear {
            self.yield_to_user()?;
            input::key_chord("ctrl+a", 1)?;
            input::key_chord("delete", 1)?;
        }
        if !text.is_empty() {
            self.yield_to_user()?;
            input::type_text(text, self.cancel)?;
        }
        if action.submit {
            self.sleep(Duration::from_millis(40))?;
            self.yield_to_user()?;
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

    /// Enter in a messaging app sends, and in a shell/Run dialog executes a command; skip search/address bars.
    fn enter_risk(&self) -> Option<Risk> {
        let window = wins::foreground()?;
        let risk = message_risk(&window)?;
        if risk.kind == "send" && eyes::focused().is_some_and(|item| is_lookup(&item.name)) {
            return None;
        }
        Some(risk)
    }

    fn key(&mut self, action: &Action) -> Step<String> {
        let keys = action.keys.as_deref().unwrap_or_default();
        self.start()?;
        self.leave_own_window()?;
        if !self.approved {
            let risk = match key_risk(keys) {
                Some(KeyRisk::DeleteForGood) => {
                    Some(Risk { kind: "delete", label: "Excluir permanentemente (Shift+Delete)".into() })
                }
                Some(KeyRisk::Enter) => self.enter_risk().or_else(|| {
                    let item = eyes::focused().filter(|i| !i.editable && i.role.to_lowercase().contains("button"))?;
                    risky_name(&item.name).map(|kind| Risk { kind, label: item.name })
                }),
                None => None,
            };
            self.need(risk)?;
        }
        self.yield_to_user()?;
        let repeat = action.repeat.unwrap_or(1).clamp(1, 50);
        input::key_chord(keys, repeat)?;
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
            self.aim(&action.spot, false, false)?;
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
        let end = self.resolve(to, false)?;
        self.clear_way(end.x, end.y);
        let start = self.aim(from, false, false)?;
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
        self.before = self.hash();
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
        let hit = self.resolve(&action.spot, false)?;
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
        return Some(Risk { kind: "other", label: format!("Executar comando em {}", window.title) });
    }
    is_messaging(&window.title, &window.process)
        .then(|| Risk { kind: "send", label: format!("Enviar mensagem em {}", window.title) })
}

fn name_of(hit: &eyes::Hit) -> String {
    if hit.name.is_empty() {
        format!("the point {},{}", hit.x, hit.y)
    } else {
        format!("{} '{}'", hit.role, hit.name)
    }
}
