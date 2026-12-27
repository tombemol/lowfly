//! One in-flight operation. Only the owner polls this future, so cancellation
//! never leaves a detached task able to inject input into a later generation.
use std::future::Future;
use tokio_util::sync::CancellationToken;

use crate::{
    desktop::{
        ElementActuation, FocusCandidate, FocusMatch, MouseButton, Primitive, WindowInfo,
        focus::pick_focus_window,
    },
    models::{Check, Ctx, Decider, Motor, MotorGoal, OsPredicate, Verify, motor::telemetry},
    overlay::{
        ConfirmPreview, HudContext, HudPresentation, PillState, ReviewPrompt, Scene,
        TrustedPresentation,
    },
};

use super::owner::session::Location;
use super::*;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct BrowserTabRequest {
    action: String,
    #[serde(default)]
    index: Option<u8>,
    #[serde(default)]
    window: Option<String>,
}

fn browser_tab_request(target: &str) -> Result<BrowserTabRequest, String> {
    let request = if target.trim_start().starts_with('{') {
        serde_json::from_str::<BrowserTabRequest>(target)
            .map_err(|_| "browser_tab target must contain a valid action".to_owned())?
    } else {
        BrowserTabRequest {
            action: target.trim().to_ascii_lowercase(),
            index: None,
            window: None,
        }
    };
    if !matches!(
        request.action.as_str(),
        "next" | "previous" | "close" | "new" | "select"
    ) {
        return Err("browser_tab action must be next, previous, close, new or select".into());
    }
    if request.index.is_some_and(|index| !(1..=8).contains(&index)) {
        return Err("browser_tab index must be in [1,8]".into());
    }
    if request.action == "select" && request.index.is_none() {
        return Err("browser_tab select requires an index in [1,8]".into());
    }
    if request.index.is_some() && !matches!(request.action.as_str(), "select" | "close") {
        return Err("browser_tab index is only valid for select or close".into());
    }
    if request
        .window
        .as_deref()
        .is_some_and(|window| window.trim().is_empty())
    {
        return Err("browser_tab window must be nonblank".into());
    }
    Ok(request)
}

fn legacy_browser_request(intent: &str, target: &str) -> Result<BrowserTabRequest, String> {
    if intent.eq_ignore_ascii_case("browser_tab") {
        return browser_tab_request(target);
    }
    let action = match intent.to_ascii_lowercase().as_str() {
        "close_tab" => "close",
        "switch_tab" => "next",
        "new_tab" => "new",
        _ => return Err("Unsupported browser tab action".into()),
    };
    let target = target.trim();
    Ok(BrowserTabRequest {
        action: action.into(),
        index: None,
        window: (!target.is_empty()
            && !target.eq_ignore_ascii_case("active")
            && !target.eq_ignore_ascii_case("current"))
        .then(|| target.to_owned()),
    })
}

fn browser_chord(action: &str, index: Option<u8>) -> Option<Vec<String>> {
    let modifier = crate::desktop::BROWSER_SHORTCUTS.0;
    let chord: Vec<String> = match action {
        "next" => vec![modifier.into(), "Tab".into()],
        "previous" => vec![modifier.into(), "Shift".into(), "Tab".into()],
        "close" => vec![modifier.into(), "w".into()],
        "new" => vec![modifier.into(), "t".into()],
        "select" => vec![modifier.into(), index?.to_string()],
        _ => return None,
    };
    Some(chord)
}

fn candidate_window(candidate: &FocusCandidate) -> WindowInfo {
    WindowInfo {
        id: candidate.id.clone(),
        title: candidate.title.clone(),
        app: candidate.app.clone().or_else(|| candidate.class.clone()),
        editable: None,
        bounds: None,
        process_id: None,
        process_start_time: None,
    }
}

fn candidate_from_window(window: &WindowInfo) -> FocusCandidate {
    FocusCandidate {
        id: window.id.clone(),
        title: window.title.clone(),
        app: window.app.clone(),
        class: None,
    }
}

fn is_browser_candidate(candidate: &FocusCandidate) -> bool {
    instant::is_browser(Some(&candidate_window(candidate)))
}

fn summarize_windows(candidates: Option<&[FocusCandidate]>) -> String {
    let Some(candidates) = candidates else {
        return "open windows unavailable".into();
    };
    if candidates.is_empty() {
        return "no visible windows".into();
    }
    let mut names = candidates
        .iter()
        .take(5)
        .map(|candidate| format!("\"{}\" (id: {})", candidate.title, candidate.id))
        .collect::<Vec<_>>();
    if candidates.len() > 5 {
        names.push(format!("+{} more", candidates.len() - 5));
    }
    names.join(", ")
}

fn active_window_changed(before: &Observation, after: &Observation) -> bool {
    match (before.active_window.as_ref(), after.active_window.as_ref()) {
        (Some(before), Some(after)) => {
            before.id != after.id || before.app != after.app || before.title != after.title
        }
        (None, None) => false,
        _ => true,
    }
}

pub(super) struct Work {
    pub ctx: Ctx,
    pub pacing: ActionPacing,
    pub desktop: Arc<dyn DesktopBackend>,
    pub verify: Arc<dyn Verify>,
    pub motor: Arc<dyn Motor>,
    pub decider: Arc<dyn Decider>,
    pub decider_calls_saved: u64,
    pub continuous: bool,
    pub marker: Option<OverlayShape>,
    pub location: Option<Location>,
    pub overlay: Arc<dyn Overlay>,
    pub capture_request: CaptureRequest,
    /// Client captures return to their own slot and never become Brain feedback.
    pub client_frame: bool,
    pub last: Option<Observation>,
}

// A sequence of inconclusive tool results must not drive an unbounded
// re-plan / re-apply loop, even if the model varies its proposed coordinates.
#[derive(Default)]
pub(super) struct VerifyBudget {
    misses: u8,
}

impl VerifyBudget {
    pub fn exhausted(&mut self, result: &Result<ResultMsg, ControlError>) -> bool {
        match result {
            Ok(ResultMsg::Verified(Evidence {
                verdict: Verdict::Confirmed { .. },
                ..
            })) => self.misses = 0,
            // Hard contradictions count for three misses and soft uncertainties
            // count for one, so two contradictions plus two uncertains stay
            // below threshold while endless uncertain loops still terminate.
            Ok(ResultMsg::Verified(Evidence {
                verdict: Verdict::Contradicted { .. },
                ..
            }))
            | Ok(ResultMsg::AppliedUnverified { .. }) => self.misses += 3,
            Ok(ResultMsg::Verified(Evidence {
                verdict: Verdict::Uncertain { .. },
                ..
            })) => self.misses += 1,
            _ => return false,
        }
        if self.misses >= 9 {
            self.misses = 0;
            return true;
        }
        false
    }
}

fn propagate_after_error(error: &ControlError) -> bool {
    matches!(
        error,
        ControlError::Desktop(DesktopError::ElevatedTarget(_))
    )
}

fn pointer_settle_needed(check: &Check, verdict: &Verdict) -> bool {
    use crate::frame::{FrameGate, RoiComparison};

    if gate::progressed(&check.before, &check.after) {
        return false;
    }
    if matches!(
        verdict,
        Verdict::Contradicted { reason } if reason == "Region did not change"
    ) {
        return true;
    }
    if !matches!(verdict, Verdict::Uncertain { .. }) {
        return false;
    }
    let Some(roi) = check.target_roi else {
        return false;
    };
    let frames = FrameGate::default();
    matches!(
        frames.compare_roi(&check.before, &check.after, roi),
        RoiComparison::Unchanged | RoiComparison::CursorFlickerOnly
    )
}

impl Work {
    async fn window_candidates_for(
        &mut self,
        target: &str,
    ) -> Result<Option<Vec<FocusCandidate>>, ControlError> {
        let Some(mut candidates) = self.wait(self.desktop.list_windows()).await? else {
            return Ok(None);
        };
        if !matches!(pick_focus_window(&candidates, target), FocusMatch::None) {
            return Ok(Some(candidates));
        }
        for delay_ms in [100, 200, 200] {
            self.wait(async move {
                tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                Ok::<_, ModelError>(())
            })
            .await?;
            let Some(latest) = self.wait(self.desktop.list_windows()).await? else {
                return Ok(None);
            };
            candidates = latest;
            if !matches!(pick_focus_window(&candidates, target), FocusMatch::None) {
                break;
            }
        }
        Ok(Some(candidates))
    }

    async fn ensure_window_foreground(
        &mut self,
        chosen: &FocusCandidate,
        before: &mut Observation,
    ) -> Result<Option<String>, ControlError> {
        let fresh = self.capture(self.capture_request.clone()).await?;
        *before = fresh;
        if before
            .active_window
            .as_ref()
            .is_some_and(|active| active.id.eq_ignore_ascii_case(&chosen.id))
        {
            return Ok(None);
        }
        if chosen.id.trim().is_empty() {
            return Ok(Some(format!(
                "foreground denied: window \"{}\" has no exact window ID",
                chosen.title
            )));
        }
        let activated = self
            .wait(self.desktop.focus_window_by_id(&chosen.id))
            .await?;
        let fresh = self.capture(self.capture_request.clone()).await?;
        let verdict = native::verify_focused_window_id(&fresh, &chosen.id);
        if matches!(verdict, Verdict::Confirmed { .. }) {
            *before = fresh;
            return Ok(None);
        }
        let detail = match verdict {
            Verdict::Contradicted { reason } | Verdict::Uncertain { reason } => reason,
            Verdict::Confirmed { .. } => unreachable!(),
        };
        Ok(Some(if activated {
            format!("foreground denied: {detail}")
        } else {
            format!("foreground denied: exact window activation was unavailable; {detail}")
        }))
    }

    async fn execute_launch(
        &mut self,
        intent: &str,
        target: &str,
        before: &Observation,
        started_at: Instant,
    ) -> Result<ResultMsg, ControlError> {
        // Take the baseline before invoking the launcher. Some launchers return
        // before their first window exists, so verification must allow a short,
        // cancelable startup interval.
        let windows_before = self.wait(self.desktop.list_windows()).await?;
        self.wait(native::launch(intent, target)).await?;

        let mut last = before.clone();
        for delay_ms in [100, 150, 250, 400] {
            self.wait(async move {
                tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                Ok::<_, ModelError>(())
            })
            .await?;

            let windows = self.wait(self.desktop.list_windows()).await?;
            let matching = windows.as_deref().and_then(|candidates| {
                match pick_focus_window(candidates, target) {
                    FocusMatch::Unique(chosen) => Some(chosen.clone()),
                    FocusMatch::Ambiguous(_) | FocusMatch::None => None,
                }
            });
            let after = self.capture(self.capture_request.clone()).await?;

            if let Some(chosen) = matching {
                let was_visible = windows_before.as_ref().is_some_and(|previous| {
                    previous
                        .iter()
                        .any(|window| window.id.eq_ignore_ascii_case(&chosen.id))
                });
                let is_active = after
                    .active_window
                    .as_ref()
                    .is_some_and(|active| active.id.eq_ignore_ascii_case(&chosen.id));
                if !was_visible || is_active {
                    // Visible new windows and matching windows that became
                    // active both get an exact-ID activation attempt.
                    self.wait(self.desktop.focus_window_by_id(&chosen.id))
                        .await?;
                    let focused = self.capture(self.capture_request.clone()).await?;
                    let verdict = native::verify_focused_window_id(&focused, &chosen.id);
                    if matches!(&verdict, Verdict::Confirmed { .. }) {
                        return Ok(ResultMsg::Verified(Evidence {
                            observation_id: focused.observation_id,
                            verdict,
                            elapsed: started_at.elapsed(),
                        }));
                    }
                    last = focused;
                    continue;
                }
            }

            if native::focused(&after, target) {
                return Ok(ResultMsg::Verified(Evidence {
                    observation_id: after.observation_id,
                    verdict: Verdict::Confirmed {
                        reason: "Requested window is focused".into(),
                    },
                    elapsed: started_at.elapsed(),
                }));
            }

            let changed = active_window_changed(before, &after);
            if intent == "open_url" && changed && instant::is_browser(after.active_window.as_ref())
            {
                // The URL can open in an existing browser window whose ID is
                // unchanged. A title or active-window change is still useful
                // evidence that the browser handled the request.
                return Ok(ResultMsg::Verified(Evidence {
                    observation_id: after.observation_id,
                    verdict: Verdict::Confirmed {
                        reason: "Browser focus or title changed after opening the URL".into(),
                    },
                    elapsed: started_at.elapsed(),
                }));
            }

            last = after;
        }

        Ok(ResultMsg::Verified(Evidence {
            observation_id: last.observation_id,
            verdict: Verdict::Uncertain {
                reason: format!(
                    "{intent} was sent for \"{target}\", but no matching active window appeared during the startup check"
                ),
            },
            elapsed: started_at.elapsed(),
        }))
    }

    async fn window_is_gone(&mut self, id: &str) -> Result<Option<bool>, ControlError> {
        Ok(self
            .wait(self.desktop.list_windows())
            .await?
            .map(|windows| {
                !windows
                    .iter()
                    .any(|window| window.id.eq_ignore_ascii_case(id))
            }))
    }

    async fn close_result(
        &mut self,
        chosen: &FocusCandidate,
        receipt: Receipt,
        started_at: Instant,
    ) -> Result<ResultMsg, ControlError> {
        let after = match self.after(receipt).await {
            Ok(after) => after,
            Err(failure) => return Ok(failure),
        };
        let verdict = match self.window_is_gone(&chosen.id).await {
            Ok(Some(true)) => Verdict::Confirmed {
                reason: format!("Window \"{}\" ({}) closed", chosen.title, chosen.id),
            },
            Ok(Some(false)) => Verdict::Contradicted {
                reason: format!(
                    "close_window did not close \"{}\" ({}); the window remains open, possibly waiting for a confirmation dialog",
                    chosen.title, chosen.id
                ),
            },
            Ok(None) => Verdict::Uncertain {
                reason: format!(
                    "Close was sent to \"{}\" ({}), but window enumeration is unavailable",
                    chosen.title, chosen.id
                ),
            },
            Err(error) => Verdict::Uncertain {
                reason: format!(
                    "Close was sent to \"{}\" ({}), but window closure could not be checked: {error}",
                    chosen.title, chosen.id
                ),
            },
        };
        Ok(ResultMsg::Verified(Evidence {
            observation_id: after.observation_id,
            verdict,
            elapsed: started_at.elapsed(),
        }))
    }

    async fn execute_close_window(
        &mut self,
        target: &str,
        before: &mut Observation,
        started_at: Instant,
    ) -> Result<ResultMsg, ControlError> {
        let listed = self.wait(self.desktop.list_windows()).await?;
        let current =
            target.eq_ignore_ascii_case("active") || target.eq_ignore_ascii_case("current");
        let chosen = if current {
            let Some(active) = before.active_window.as_ref() else {
                return Ok(ResultMsg::Failed(
                    "close_window failed: there is no active visible window".into(),
                ));
            };
            listed
                .as_ref()
                .and_then(|windows| {
                    windows
                        .iter()
                        .find(|window| window.id.eq_ignore_ascii_case(&active.id))
                })
                .cloned()
                .unwrap_or_else(|| candidate_from_window(active))
        } else if let Some(candidates) = listed.as_ref() {
            match pick_focus_window(candidates, target) {
                FocusMatch::Unique(chosen) => chosen.clone(),
                FocusMatch::Ambiguous(matches) => {
                    return Ok(ResultMsg::Failed(crate::desktop::focus::format_ambiguous(
                        target, &matches,
                    )));
                }
                FocusMatch::None => {
                    return Ok(ResultMsg::Failed(format!(
                        "close_window failed: no visible window matches \"{target}\"; open windows: {}",
                        summarize_windows(Some(candidates))
                    )));
                }
            }
        } else if before
            .active_window
            .as_ref()
            .is_some_and(|_| native::focused(before, target))
        {
            candidate_from_window(before.active_window.as_ref().expect("checked above"))
        } else {
            return Ok(ResultMsg::Failed(format!(
                "close_window failed: no visible window matches \"{target}\"; {}",
                summarize_windows(None)
            )));
        };
        if chosen.id.trim().is_empty() {
            return Ok(ResultMsg::Failed(format!(
                "close_window failed: \"{}\" has no exact window ID",
                chosen.title
            )));
        }

        match self
            .wait(self.desktop.close_window_by_id(&chosen.id))
            .await?
        {
            true => {
                let receipt = Receipt {
                    observation_id: before.observation_id,
                    started_at,
                    completed_at: Instant::now(),
                };
                self.close_result(&chosen, receipt, started_at).await
            }
            false => {
                if self.window_is_gone(&chosen.id).await? == Some(true) {
                    let receipt = Receipt {
                        observation_id: before.observation_id,
                        started_at,
                        completed_at: Instant::now(),
                    };
                    return self.close_result(&chosen, receipt, started_at).await;
                }
                if let Some(reason) = self.ensure_window_foreground(&chosen, before).await? {
                    return Ok(ResultMsg::Failed(format!(
                        "close_window failed for \"{}\" ({}): {reason}",
                        chosen.title, chosen.id
                    )));
                }
                let receipt = self
                    .apply(
                        before,
                        Primitive::Key {
                            chord: vec!["Alt".into(), "F4".into()],
                        },
                    )
                    .await?;
                self.close_result(&chosen, receipt, started_at).await
            }
        }
    }

    async fn execute_browser_tab(
        &mut self,
        request: BrowserTabRequest,
        before: &mut Observation,
        started_at: Instant,
    ) -> Result<ResultMsg, ControlError> {
        if before.captured_at.elapsed() > Duration::from_millis(400) {
            *before = self.capture(self.capture_request.clone()).await?;
        }
        let active_is_browser = before
            .active_window
            .as_ref()
            .is_some_and(|active| instant::is_browser(Some(active)));
        let listed = if request.window.is_some() || !active_is_browser {
            self.wait(self.desktop.list_windows()).await?
        } else {
            None
        };
        let chosen = if let Some(window) = request.window.as_deref() {
            if let Some(candidates) = listed.as_ref() {
                match pick_focus_window(candidates, window) {
                    FocusMatch::Unique(chosen) => chosen.clone(),
                    FocusMatch::Ambiguous(matches) => {
                        return Ok(ResultMsg::Failed(crate::desktop::focus::format_ambiguous(
                            window, &matches,
                        )));
                    }
                    FocusMatch::None => {
                        return Ok(ResultMsg::Failed(format!(
                            "browser_tab failed: no visible window matches \"{window}\"; open windows: {}",
                            summarize_windows(Some(candidates))
                        )));
                    }
                }
            } else if before
                .active_window
                .as_ref()
                .is_some_and(|_| native::focused(before, window))
            {
                candidate_from_window(before.active_window.as_ref().expect("checked above"))
            } else {
                return Ok(ResultMsg::Failed(format!(
                    "browser_tab failed: no visible window matches \"{window}\"; {}",
                    summarize_windows(None)
                )));
            }
        } else if active_is_browser {
            candidate_from_window(before.active_window.as_ref().expect("checked above"))
        } else {
            let Some(candidates) = listed.as_ref() else {
                return Ok(ResultMsg::Failed(
                    "browser_tab failed: no active browser and browser-window enumeration is unavailable".into(),
                ));
            };
            let browsers = candidates
                .iter()
                .filter(|candidate| is_browser_candidate(candidate))
                .collect::<Vec<_>>();
            match browsers.as_slice() {
                [] => {
                    return Ok(ResultMsg::Failed(format!(
                        "browser_tab failed: no visible browser window; open windows: {}",
                        summarize_windows(Some(candidates))
                    )));
                }
                [chosen] => (*chosen).clone(),
                matches => {
                    return Ok(ResultMsg::Failed(crate::desktop::focus::format_ambiguous(
                        "browser", matches,
                    )));
                }
            }
        };
        if !is_browser_candidate(&chosen) {
            return Ok(ResultMsg::Failed(format!(
                "browser_tab failed: \"{}\" ({}) is not a browser window",
                chosen.title, chosen.id
            )));
        }
        if let Some(reason) = self.ensure_window_foreground(&chosen, before).await? {
            return Ok(ResultMsg::Failed(format!(
                "browser_tab failed for \"{}\" ({}): {reason}",
                chosen.title, chosen.id
            )));
        }
        let tabs_before = self
            .wait(self.desktop.list_browser_tabs(&chosen.id))
            .await?;
        if let Some(index) = request.index {
            match tabs_before.as_ref() {
                Some(tabs) if !tabs.iter().any(|tab| tab.index == usize::from(index)) => {
                    return Ok(ResultMsg::Failed(format!(
                        "browser_tab failed: tab index {index} is not visible in \"{}\"",
                        chosen.title
                    )));
                }
                None if request.action == "close" => {
                    return Ok(ResultMsg::Failed(format!(
                        "browser_tab failed: cannot safely close tab {index} by index because browser tabs for \"{}\" could not be read",
                        chosen.title
                    )));
                }
                _ => {}
            }
        }
        let confirm_foreground = |fresh: &Observation, chosen: &FocusCandidate| -> Option<String> {
            match native::verify_focused_window_id(fresh, &chosen.id) {
                Verdict::Confirmed { .. } => None,
                Verdict::Contradicted { reason } | Verdict::Uncertain { reason } => Some(format!(
                    "foreground changed before sending shortcut: {reason}"
                )),
            }
        };
        let fresh = self.capture(self.capture_request.clone()).await?;
        if let Some(reason) = confirm_foreground(&fresh, &chosen) {
            return Ok(ResultMsg::Failed(format!(
                "browser_tab failed for \"{}\" ({}): {reason}",
                chosen.title, chosen.id
            )));
        }
        *before = fresh;

        let receipt = if request.action == "select" {
            let selected = self
                .wait(self.desktop.select_browser_tab(
                    &chosen.id,
                    request.index.map(usize::from),
                    None,
                ))
                .await?;
            if selected {
                Receipt {
                    observation_id: before.observation_id,
                    started_at,
                    completed_at: Instant::now(),
                }
            } else {
                let Some(chord) = browser_chord(&request.action, request.index) else {
                    return Ok(ResultMsg::Failed("Unsupported browser tab action".into()));
                };
                self.apply(before, Primitive::Key { chord }).await?
            }
        } else if request.action == "close" && request.index.is_some() {
            let index = request.index.map(usize::from);
            let selected = self
                .wait(self.desktop.select_browser_tab(&chosen.id, index, None))
                .await?;
            if !selected {
                let select = browser_chord("select", request.index)
                    .expect("validated browser tab selection");
                self.apply(before, Primitive::Key { chord: select }).await?;
                self.wait(async {
                    tokio::time::sleep(Duration::from_millis(40)).await;
                    Ok::<_, ModelError>(())
                })
                .await?;
                let confirmed_tabs = self
                    .wait(self.desktop.list_browser_tabs(&chosen.id))
                    .await?;
                if !confirmed_tabs.as_ref().is_some_and(|tabs| {
                    tabs.iter()
                        .any(|tab| Some(tab.index) == index && tab.selected)
                }) {
                    return Ok(ResultMsg::Failed(format!(
                        "browser_tab failed: could not confirm tab {} selection before closing in \"{}\"",
                        index.unwrap_or_default(),
                        chosen.title
                    )));
                }
            }
            let fresh = self.capture(self.capture_request.clone()).await?;
            if let Some(reason) = confirm_foreground(&fresh, &chosen) {
                return Ok(ResultMsg::Failed(format!(
                    "browser_tab failed for \"{}\" ({}): {reason}",
                    chosen.title, chosen.id
                )));
            }
            *before = fresh;
            let close = browser_chord("close", None).expect("close has a browser chord");
            self.apply(before, Primitive::Key { chord: close }).await?
        } else {
            let Some(chord) = browser_chord(&request.action, request.index) else {
                return Ok(ResultMsg::Failed("Unsupported browser tab action".into()));
            };
            self.apply(before, Primitive::Key { chord }).await?
        };
        let after = match self.after(receipt).await {
            Ok(after) => after,
            Err(failure) => return Ok(failure),
        };
        let tabs_after = self
            .wait(self.desktop.list_browser_tabs(&chosen.id))
            .await
            .ok()
            .flatten();
        let tab_tuples = tabs_after.as_ref().map(|tabs| {
            tabs.iter()
                .map(|tab| (tab.index, tab.title.clone(), tab.selected))
                .collect::<Vec<_>>()
        });
        let tab_summary = tab_tuples
            .as_deref()
            .and_then(crate::models::brain::live_context::format_tabs)
            .map(|summary| format!("; tabs: {summary}"))
            .unwrap_or_default();
        let verdict = match (tabs_before.as_ref(), tabs_after.as_ref()) {
            (Some(old), Some(new)) if old == new => Verdict::Uncertain {
                reason: format!(
                    "Browser tab {} was sent to \"{}\" ({}), but no change was observed in tabs{tab_summary}",
                    request.action, chosen.title, chosen.id
                ),
            },
            (Some(_), Some(_)) => Verdict::Confirmed {
                reason: format!(
                    "Browser tab {} confirmed in \"{}\" ({}); browser tab state changed{tab_summary}",
                    request.action, chosen.title, chosen.id
                ),
            },
            _ => Verdict::Confirmed {
                reason: format!(
                    "Browser tab {} sent to confirmed browser window \"{}\" ({}){tab_summary}",
                    request.action, chosen.title, chosen.id
                ),
            },
        };
        Ok(ResultMsg::Verified(Evidence {
            observation_id: after.observation_id,
            verdict,
            elapsed: started_at.elapsed(),
        }))
    }

    fn element_point(frame: &Observation, id: u32) -> Result<(NormPoint, Rect), ControlError> {
        let elements = crate::models::som_elements(frame);
        let Some((x, y, bounds)) = crate::som::resolve_center(&elements, id, frame.bounds) else {
            return Err(ModelError::Protocol(format!(
                "UI element #{id} is not available in the current observation. Inspect the screen and retry."
            ))
            .into());
        };
        Ok((NormPoint::from_pixel(frame.bounds, x, y)?, bounds))
    }

    fn bind_element(target: &Target, frame: &Observation) -> Result<Target, ControlError> {
        match target {
            Target::Element { id, .. } => {
                let (point, _) = Self::element_point(frame, *id)?;
                Ok(Target::Point(point))
            }
            _ => Ok(target.clone()),
        }
    }

    fn bind_action_elements(action: Action, frame: &Observation) -> Result<Action, ControlError> {
        Ok(match action {
            Action::Move { target } => Action::Move {
                target: Self::bind_element(&target, frame)?,
            },
            Action::Click {
                target,
                button,
                count,
            } => Action::Click {
                target: Self::bind_element(&target, frame)?,
                button,
                count,
            },
            Action::Drag { from, to } => Action::Drag {
                from: Self::bind_element(&from, frame)?,
                to: Self::bind_element(&to, frame)?,
            },
            Action::Scroll { target, delta } => Action::Scroll {
                target: Self::bind_element(&target, frame)?,
                delta,
            },
            Action::Inspect { target } => Action::Inspect {
                target: target
                    .as_ref()
                    .map(|target| Self::bind_element(target, frame))
                    .transpose()?,
            },
            action => action,
        })
    }

    fn has_element_actuation(action: &Action) -> bool {
        let has_element = |target: &Target| matches!(target, Target::Element { .. });
        match action {
            Action::Move { target }
            | Action::Click { target, .. }
            | Action::Scroll { target, .. } => has_element(target),
            Action::Drag { from, to } => has_element(from) || has_element(to),
            _ => false,
        }
    }

    async fn resolve_target(
        &self,
        frame: &Observation,
        source: Rect,
        target: &Target,
    ) -> Result<ResolvedTarget, ControlError> {
        if let Target::Element { id, .. } = target {
            let (point, bounds) = Self::element_point(frame, *id)?;
            return Ok(crate::overlay::HudTarget {
                point: point.to_pixel(frame.bounds)?,
                bounds: Some(bounds),
            });
        }
        self.locate(frame, source, target).await
    }

    // A short advisory call may expire independently of the enclosing action.
    pub(super) async fn decide<T>(
        &self,
        start: impl FnOnce(&dyn Decider, Ctx) -> crate::models::decider::Decision<T>,
    ) -> Result<T, ModelError> {
        let deadline = self
            .ctx
            .deadline
            .min(Instant::now() + Duration::from_millis(2500));
        let token = self.ctx.cancellation_token.child_token();
        let _cancel = token.clone().drop_guard();
        let ctx = Ctx {
            deadline,
            cancellation_token: token,
            ..self.ctx.clone()
        };
        tokio::select! {
            biased;
            _ = self.ctx.cancellation_token.cancelled() => Err(ModelError::Cancelled),
            _ = tokio::time::sleep_until(deadline) => Err(ModelError::DeadlineExceeded),
            result = start(self.decider.as_ref(), ctx) => result,
        }
    }

    pub async fn wait<T, E: Into<ControlError>>(
        &self,
        future: impl Future<Output = Result<T, E>>,
    ) -> Result<T, ControlError> {
        tokio::select! {
            biased;
            _ = self.ctx.cancellation_token.cancelled() => Err(ModelError::Cancelled.into()),
            _ = tokio::time::sleep_until(self.ctx.deadline) => {
                self.ctx.cancellation_token.cancel();
                Err(ModelError::DeadlineExceeded.into())
            }
            result = future => result.map_err(Into::into),
        }
    }

    pub(super) async fn present_review(
        &self,
        mut scene: Scene,
        mut context: HudContext,
        mut prompt: ReviewPrompt,
        preview: Option<ConfirmPreview>,
        timeout: Duration,
    ) -> Result<(), ControlError> {
        scene.shapes.clear();
        self.wait(self.overlay.present_trusted(
            scene.clone(),
            context.clone(),
            TrustedPresentation::DesktopReview {
                prompt: prompt.clone(),
                preview: preview.clone(),
            },
        ))
        .await?;
        // The trusted slot has acknowledged the draw. Synchronize its immutable
        // countdown with the owner, keeping the same target and presentation ID
        // so the native 250 ms settle guard is neither bypassed nor restarted.
        prompt.deadline = Instant::now() + timeout;
        scene.pill = PillState::Reviewing(prompt.clone());
        context.presentation =
            HudPresentation::Trusted(TrustedPresentation::DesktopReview { prompt, preview });
        self.wait(self.overlay.present_hud(scene, context)).await
    }

    pub(super) async fn capture_raw(
        &self,
        request: CaptureRequest,
        stop: Option<&CancellationToken>,
    ) -> Result<Observation, ControlError> {
        if stop.is_some_and(CancellationToken::is_cancelled)
            || self.ctx.cancellation_token.is_cancelled()
        {
            return Err(ModelError::Cancelled.into());
        }
        if Instant::now() >= self.ctx.deadline {
            self.ctx.cancellation_token.cancel();
            return Err(ModelError::DeadlineExceeded.into());
        }
        let observe = async {
            self.wait(self.overlay.hide_for_capture()).await?;
            self.wait(self.desktop.observe(request)).await
        };
        let result = match stop {
            Some(local) => tokio::select! {
                biased;
                _ = local.cancelled() => Err(ModelError::Cancelled.into()),
                frame = observe => frame,
            },
            None => observe.await,
        };
        // Local playback completion must drain restoration without cancelling the command.
        let restored = match tokio::time::timeout(
            Duration::from_secs(2),
            self.overlay.restore_after_capture(),
        )
        .await
        {
            Ok(result) => result.map_err(ControlError::from),
            Err(_) => Err(DesktopError::Unavailable("Overlay restore timed out".into()).into()),
        };
        match result {
            Ok(observation) => {
                restored?;
                Ok(observation)
            }
            Err(ControlError::Model(ModelError::Cancelled))
                if stop.is_some_and(CancellationToken::is_cancelled)
                    && !self.ctx.cancellation_token.is_cancelled() =>
            {
                restored?;
                Err(ModelError::Cancelled.into())
            }
            Err(err) => Err(err),
        }
    }

    pub async fn release_all(&self) -> Result<(), ControlError> {
        let started = Instant::now();
        let result = self.desktop.release_all_inputs().await;
        telemetry::record_release(started.elapsed());
        Ok(result?)
    }

    pub async fn capture(&mut self, request: CaptureRequest) -> Result<Observation, ControlError> {
        let observation = self.capture_raw(request.clone(), None).await?;
        self.capture_request = request;
        self.last = Some(observation.clone());
        Ok(observation)
    }

    pub async fn before(&mut self) -> Result<Observation, ControlError> {
        match &self.last {
            Some(value) => Ok(value.clone()),
            None => self.capture(self.capture_request.clone()).await,
        }
    }

    // A failed refresh after an input cannot leave its original frame current.
    pub async fn after(&mut self, receipt: Receipt) -> Result<Observation, ResultMsg> {
        self.last = None;
        self.capture(self.capture_request.clone())
            .await
            .map_err(|err| ResultMsg::AppliedUnverified {
                receipt,
                reason: format!("Action executed. Capture failed: {err}"),
            })
    }

    pub(super) async fn apply_now(
        &self,
        id: u64,
        primitive: Primitive,
    ) -> Result<Receipt, ControlError> {
        if self.ctx.cancellation_token.is_cancelled() {
            return Err(DesktopError::Cancelled.into());
        }
        if self
            .ctx
            .execution_mode
            .is_stricter_than(ExecutionMode::StepConfirm)
        {
            return Err(ControlError::InvalidRequest(
                "Desktop input disabled".into(),
            ));
        }
        self.wait(self.desktop.apply_paced(
            id,
            primitive,
            self.pacing,
            self.ctx.cancellation_token.clone(),
        ))
        .await
    }

    pub(super) fn record_pointer(
        &mut self,
        frame: &Observation,
        from: Option<NormPoint>,
        to: NormPoint,
    ) -> Result<(), DesktopError> {
        self.location = Some(Location::new(
            frame,
            from.map(|point| point.to_pixel(frame.bounds)).transpose()?,
            to.to_pixel(frame.bounds)?,
        )?);
        Ok(())
    }

    pub async fn apply(
        &mut self,
        frame: &Observation,
        primitive: Primitive,
    ) -> Result<Receipt, ControlError> {
        match primitive {
            Primitive::Move { point }
            | Primitive::Click { point, .. }
            | Primitive::Scroll { target: point, .. } => self.record_pointer(frame, None, point)?,
            Primitive::Drag { from, to, .. } => self.record_pointer(frame, Some(from), to)?,
            _ => {}
        }
        // Even a backend returning immediately must give pending takeover events
        // a chance to preempt the next primitive in a burst.
        tokio::task::yield_now().await;
        self.apply_now(frame.observation_id, primitive).await
    }

    pub(super) async fn resolve(
        &self,
        update: &Update,
        frame: &Observation,
        source: Rect,
    ) -> Result<ResolvedAction, ControlError> {
        let step = match update {
            Update::Ready(Action::Move { target }) => {
                ResolvedStep::Move(self.resolve_target(frame, source, target).await?)
            }
            Update::Ready(Action::Click {
                target,
                button,
                count,
            }) => ResolvedStep::Click {
                target: self.resolve_target(frame, source, target).await?,
                button: *button,
                count: *count,
            },
            Update::Ready(Action::Scroll { target, delta }) => ResolvedStep::Scroll {
                target: self.resolve_target(frame, source, target).await?,
                delta: *delta,
            },
            Update::Ready(Action::Drag { from, to }) => ResolvedStep::Drag {
                from: self.resolve_target(frame, source, from).await?,
                to: self.resolve_target(frame, source, to).await?,
            },
            Update::Ready(Action::Key { chord }) => ResolvedStep::Key {
                chord: chord.clone(),
            },
            Update::Ready(Action::Text(text)) => ResolvedStep::Text(text.clone()),
            Update::SemanticAction { intent, target, .. } => {
                match intent.to_ascii_lowercase().as_str() {
                    "open_url" => ResolvedStep::OpenUrl(target.clone()),
                    "launch_app" => ResolvedStep::LaunchApp(target.clone()),
                    "focus_window" => ResolvedStep::FocusWindow(target.clone()),
                    "close_window" => ResolvedStep::CloseWindow(target.clone()),
                    "browser_tab" | "close_tab" | "switch_tab" | "new_tab" => {
                        let request = legacy_browser_request(intent, target)
                            .map_err(ControlError::InvalidRequest)?;
                        ResolvedStep::BrowserTab {
                            action: request.action,
                            target: request.window.unwrap_or_default(),
                        }
                    }
                    "clipboard_paste" if target.is_empty() => ResolvedStep::Key {
                        chord: self.desktop.paste_chord(),
                    },
                    "clipboard_paste" => ResolvedStep::Text(target.clone()),
                    name if name == "click" || gate::destructive(name) => ResolvedStep::Click {
                        target: self
                            .resolve_target(frame, source, &Target::Query(target.clone()))
                            .await?,
                        button: MouseButton::Left,
                        count: 1,
                    },
                    _ => {
                        return Err(ControlError::InvalidRequest(
                            "Unsupported semantic action".into(),
                        ));
                    }
                }
            }
            Update::Block(_) => {
                return Err(ControlError::InvalidRequest(
                    "Action block resolution pending scheduler integration".into(),
                ));
            }
            _ => {
                return Err(ControlError::InvalidRequest(
                    "Unsupported desktop action".into(),
                ));
            }
        };
        Ok(ResolvedAction {
            observation_id: frame.observation_id,
            bounds: frame.bounds,
            step,
        })
    }

    async fn drive_fresh(
        &mut self,
        before: &mut Observation,
        goal: MotorGoal,
        pin: Option<&ResolvedAction>,
    ) -> Result<Result<(Receipt, Option<Rect>), String>, ControlError> {
        if self.continuous
            && motion::needs_continuous_samples(&goal)
            && before.captured_at.elapsed() >= motion::FRAME_PERIOD
        {
            let fresh = self.capture(self.capture_request.clone()).await?;
            if pin.is_some()
                && let Gate::Block(reason) = gate::recheck(before, &fresh)
            {
                return Ok(Err(reason));
            }
            *before = fresh;
        }
        if let Some(pin) = pin {
            let point = |(x, y)| NormPoint::from_pixel(before.bounds, x, y);
            let primitive = match pin.step {
                ResolvedStep::Move(target) => Primitive::Move {
                    point: point(target.point)?,
                },
                ResolvedStep::Click {
                    target,
                    button,
                    count,
                } => Primitive::Click {
                    point: point(target.point)?,
                    button,
                    count,
                },
                ResolvedStep::Scroll { target, delta } => Primitive::Scroll {
                    target: point(target.point)?,
                    delta,
                },
                ResolvedStep::Drag { from, to } => Primitive::Drag {
                    from: point(from.point)?,
                    to: point(to.point)?,
                    button: MouseButton::Left,
                },
                _ => return Ok(Err("Missing reviewed coordinates".into())),
            };
            let roi = match pin.step {
                ResolvedStep::Click { target, .. } | ResolvedStep::Scroll { target, .. } => {
                    motion::target_roi(before.bounds, target, None)
                }
                ResolvedStep::Drag { from, to } => {
                    motion::target_roi(before.bounds, from, Some(to))
                }
                _ => None,
            };
            let receipt = self.apply(before, primitive).await?;
            return Ok(Ok((receipt, roi)));
        }
        self.drive(before, goal).await.map(Ok)
    }

    /// Refresh the live foreground observation whenever `before` appears to
    /// match the requested window (whether `before` came from cache or from
    /// before async `list_windows()`), updating `Owner`'s progress baseline so
    /// subsequent activation compares live pre-activation against post-activation.
    async fn confirm_already_focused(
        &mut self,
        before: &mut Observation,
        before_out: Option<&mut Observation>,
        started_at: Instant,
        matches: impl Fn(&Observation) -> bool,
    ) -> Result<Option<ResultMsg>, ControlError> {
        if !matches(before) {
            return Ok(None);
        }
        *before = self.capture(self.capture_request.clone()).await?;
        if let Some(baseline) = before_out {
            *baseline = before.clone();
        }
        Ok(matches(before).then(|| {
            ResultMsg::Verified(Evidence {
                observation_id: before.observation_id,
                verdict: Verdict::Confirmed {
                    reason: "Window already focused".into(),
                },
                elapsed: started_at.elapsed(),
            })
        }))
    }

    pub async fn execute(
        &mut self,
        update: Update,
        instant: bool,
        pin: Option<&ResolvedAction>,
        before_out: Option<&mut Observation>,
    ) -> Result<ResultMsg, ControlError> {
        telemetry::scope_motion(self.execute_inner(update, instant, pin, before_out)).await
    }

    async fn execute_inner(
        &mut self,
        update: Update,
        instant: bool,
        pin: Option<&ResolvedAction>,
        before_out: Option<&mut Observation>,
    ) -> Result<ResultMsg, ControlError> {
        if self.ctx.cancellation_token.is_cancelled() {
            return Err(ModelError::Cancelled.into());
        }
        if let Update::Ready(Action::Wait(delay)) = update {
            let started_at = Instant::now();
            let until = started_at
                .checked_add(delay)
                .ok_or_else(|| ControlError::InvalidRequest("Invalid wait".into()))?;
            self.wait(async {
                tokio::time::sleep_until(until).await;
                Ok::<_, ModelError>(())
            })
            .await?;
            let observation_id = self
                .last
                .as_ref()
                .map(|o| o.observation_id)
                .unwrap_or_default();
            return Ok(executed(
                Receipt {
                    observation_id,
                    started_at,
                    completed_at: Instant::now(),
                },
                None,
            ));
        }
        if matches!(update, Update::Ready(Action::Inspect { target: None })) {
            let started_at = Instant::now();
            let observation_id = self
                .capture(self.capture_request.clone())
                .await?
                .observation_id;
            return Ok(executed(
                Receipt {
                    observation_id,
                    started_at,
                    completed_at: Instant::now(),
                },
                None,
            ));
        }
        if gate::acts_on_desktop(&update) {
            let permitted = if pin.is_some() {
                ExecutionMode::StepConfirm
            } else {
                ExecutionMode::Standard
            };
            if self.ctx.execution_mode.is_stricter_than(permitted) {
                return Ok(ResultMsg::Failed(
                    "Desktop input not authorized in this mode".into(),
                ));
            }
        }
        let mut before = if instant && matches!(update, Update::Ready(Action::Key { .. })) {
            let fresh = if pin.is_some() {
                self.before().await?
            } else {
                self.capture(self.capture_request.clone()).await?
            };
            if !instant::is_browser(fresh.active_window.as_ref()) {
                return Ok(ResultMsg::Failed(
                    "Focused window is no longer a browser".into(),
                ));
            }
            fresh
        } else {
            self.before().await?
        };
        let started_at = Instant::now();
        let settle_pointer_action = matches!(
            &update,
            Update::Ready(Action::Click { .. } | Action::Drag { .. } | Action::Scroll { .. })
        ) || matches!(
            &update,
            Update::SemanticAction { intent, .. }
                if intent.eq_ignore_ascii_case("click") || gate::destructive(intent)
        );
        let mut predicate = None;
        let mut resolved_window_id: Option<String> = None;
        let mut grounded = false;
        let mut effect = String::new();
        let (receipt, target_roi) = match update {
            Update::SemanticAction {
                intent,
                target,
                expected_effect,
            } => {
                effect = expected_effect;
                match intent.to_ascii_lowercase().as_str() {
                    "close_window" => {
                        return self
                            .execute_close_window(&target, &mut before, started_at)
                            .await;
                    }
                    name @ ("browser_tab" | "close_tab" | "switch_tab" | "new_tab") => {
                        let request = match legacy_browser_request(name, &target) {
                            Ok(request) => request,
                            Err(reason) => return Ok(ResultMsg::Failed(reason)),
                        };
                        return self
                            .execute_browser_tab(request, &mut before, started_at)
                            .await;
                    }
                    "clipboard_paste" => {
                        let primitive = if target.is_empty() {
                            Primitive::Key {
                                chord: self.desktop.paste_chord(),
                            }
                        } else {
                            Primitive::Text(target)
                        };
                        (self.apply(&before, primitive).await?, None)
                    }
                    "focus_window" => {
                        native::validate_focus_target(&target)?;
                        if let Some(candidates) = self.window_candidates_for(&target).await? {
                            match pick_focus_window(&candidates, &target) {
                                FocusMatch::Unique(chosen) => {
                                    if let Some(confirmed) = self
                                        .confirm_already_focused(
                                            &mut before,
                                            before_out,
                                            started_at,
                                            |obs| {
                                                obs.active_window.as_ref().is_some_and(|active| {
                                                    active.id.eq_ignore_ascii_case(&chosen.id)
                                                })
                                            },
                                        )
                                        .await?
                                    {
                                        return Ok(confirmed);
                                    }
                                    let activated = self
                                        .wait(self.desktop.focus_window_by_id(&chosen.id))
                                        .await?;
                                    // A unique ID or app can still have a shared title.
                                    // Never retry by title if it loses that distinction.
                                    if !activated
                                        && matches!(
                                            pick_focus_window(&candidates, &chosen.title),
                                            FocusMatch::Unique(window) if window.id == chosen.id
                                        )
                                    {
                                        // The exact-ID check below reports the real
                                        // outcome, so a fallback that exits non-zero
                                        // (AppActivate sometimes does after it has
                                        // focused the window) must not end the step.
                                        // Cancellation and deadline errors still do.
                                        match self
                                            .wait(native::launch("focus_window", &chosen.title))
                                            .await
                                        {
                                            Ok(())
                                            | Err(ControlError::Desktop(DesktopError::Backend(
                                                _,
                                            ))) => {}
                                            Err(error) => return Err(error),
                                        }
                                    }
                                    resolved_window_id = Some(chosen.id.clone());
                                }
                                FocusMatch::Ambiguous(matches) => {
                                    return Ok(ResultMsg::Failed(
                                        crate::desktop::focus::format_ambiguous(&target, &matches),
                                    ));
                                }
                                FocusMatch::None => {
                                    return Ok(ResultMsg::Failed(format!(
                                        "focus_window failed: no visible window matches \"{target}\"; open windows: {}",
                                        summarize_windows(Some(&candidates))
                                    )));
                                }
                            }
                        } else {
                            if let Some(confirmed) = self
                                .confirm_already_focused(
                                    &mut before,
                                    before_out,
                                    started_at,
                                    |obs| native::focused(obs, &target),
                                )
                                .await?
                            {
                                return Ok(confirmed);
                            }
                            self.wait(native::launch("focus_window", &target)).await?;
                            predicate = Some(OsPredicate::WindowTitleContains(target));
                        }
                        let receipt = Receipt {
                            observation_id: before.observation_id,
                            started_at,
                            completed_at: Instant::now(),
                        };
                        (receipt, None)
                    }
                    name @ ("open_url" | "launch_app") => {
                        return self
                            .execute_launch(name, &target, &before, started_at)
                            .await;
                    }
                    name if name == "click" || gate::destructive(name) => {
                        let query = if target.trim().is_empty() {
                            intent
                        } else {
                            target
                        };
                        let goal = motion::goal(Action::Click {
                            target: Target::Query(query),
                            button: MouseButton::Left,
                            count: 1,
                        })?;
                        grounded = true;
                        match self.drive_fresh(&mut before, goal, pin).await? {
                            Ok(result) => result,
                            Err(reason) => return Ok(ResultMsg::Failed(reason)),
                        }
                    }
                    _ => return Ok(ResultMsg::Failed("Unsupported semantic action".into())),
                }
            }
            Update::Ready(Action::Key { chord }) => {
                (self.apply(&before, Primitive::Key { chord }).await?, None)
            }
            Update::Ready(Action::Text(text)) => {
                (self.apply(&before, Primitive::Text(text)).await?, None)
            }
            Update::Ready(Action::Scroll {
                target: Target::Point(target),
                delta,
            }) if instant && pin.is_none() => (
                self.apply(&before, Primitive::Scroll { target, delta })
                    .await?,
                None,
            ),
            Update::Ready(action) => {
                let element_pin = if pin.is_none() && Self::has_element_actuation(&action) {
                    Some(
                        self.resolve(&Update::Ready(action.clone()), &before, before.bounds)
                            .await?,
                    )
                } else {
                    None
                };
                let pin = pin.or(element_pin.as_ref());
                let native_target = if let Action::Click {
                    target: Target::Element { id, .. },
                    button: MouseButton::Left,
                    count: 1,
                } = &action
                {
                    let elements = crate::models::som_elements(&before);
                    if let Some(element) = elements.into_iter().find(|item| item.id == *id) {
                        let bounds = element.bounds;
                        let actuated = self
                            .wait(self.desktop.actuate_ui_element(ElementActuation {
                                uia_key: element.uia_key,
                                bounds,
                                role: element.role,
                                name: element.name,
                                text: None,
                            }))
                            .await?;
                        if actuated { Some(bounds) } else { None }
                    } else {
                        None
                    }
                } else {
                    None
                };
                if let Some(bounds) = native_target {
                    effect = "The requested target was clicked.".into();
                    grounded = true;
                    (
                        Receipt {
                            observation_id: before.observation_id,
                            started_at,
                            completed_at: Instant::now(),
                        },
                        Some(bounds),
                    )
                } else {
                    let action = Self::bind_action_elements(action, &before)?;
                    effect = match &action {
                        Action::Click { .. } => "The requested target was clicked.",
                        Action::Drag { .. } => "The item moved to its destination.",
                        Action::Scroll { .. } => "The target scrolled.",
                        _ => "",
                    }
                    .into();
                    grounded = true;
                    match self
                        .drive_fresh(&mut before, motion::goal(action)?, pin)
                        .await?
                    {
                        Ok(result) => result,
                        Err(reason) => return Ok(ResultMsg::Failed(reason)),
                    }
                }
            }
            Update::Block(_) => {
                return Ok(ResultMsg::Failed(
                    "Action block execution pending scheduler integration".into(),
                ));
            }
            _ => return Ok(ResultMsg::Failed("Unsupported action".into())),
        };
        if instant {
            let grounding =
                grounded.then(|| receipt.started_at.saturating_duration_since(started_at));
            return Ok(executed(receipt, grounding));
        }
        if effect.is_empty() {
            let grounding =
                grounded.then(|| receipt.started_at.saturating_duration_since(started_at));
            return Ok(executed(receipt, grounding));
        }
        self.last = None;
        let mut after = match self.capture(self.capture_request.clone()).await {
            Ok(frame) => frame,
            Err(error) if propagate_after_error(&error) => return Err(error),
            Err(error) => {
                return Ok(ResultMsg::AppliedUnverified {
                    receipt,
                    reason: format!("Action executed. Capture failed: {error}"),
                });
            }
        };
        let mut check = Check {
            target_roi,
            before,
            after: after.clone(),
            expected_effect: effect,
            predicate,
            stop_condition: None,
        };
        let mut verdict = if let Some(expected_id) = resolved_window_id.as_deref() {
            match native::verify_focused_window_id(&check.after, expected_id) {
                Verdict::Contradicted { reason } => Verdict::Contradicted {
                    reason: format!("focus_window failed: foreground denied; {reason}"),
                },
                Verdict::Uncertain { reason } => Verdict::Uncertain {
                    reason: format!("focus_window failed: foreground not confirmed; {reason}"),
                },
                verdict => verdict,
            }
        } else if let Some(OsPredicate::WindowTitleContains(target)) = &check.predicate
            && native::focused(&check.after, target)
        {
            Verdict::Confirmed {
                reason: "Window focused".into(),
            }
        } else {
            match self
                .wait(self.verify.assess(self.ctx.clone(), check.clone()))
                .await
            {
                Ok(verdict) => verdict,
                Err(error) => {
                    return Ok(ResultMsg::AppliedUnverified {
                        receipt,
                        reason: format!("Action executed. Verification failed: {error}"),
                    });
                }
            }
        };

        if settle_pointer_action && pointer_settle_needed(&check, &verdict) {
            if let Err(error) = self
                .wait(async {
                    tokio::time::sleep(Duration::from_millis(150)).await;
                    Ok::<_, ModelError>(())
                })
                .await
            {
                if propagate_after_error(&error) {
                    return Err(error);
                }
                return Ok(ResultMsg::AppliedUnverified {
                    receipt,
                    reason: format!("Action executed. Verification interrupted: {error}"),
                });
            }
            self.last = None;
            after = match self.capture(self.capture_request.clone()).await {
                Ok(frame) => frame,
                Err(error) if propagate_after_error(&error) => return Err(error),
                Err(error) => {
                    return Ok(ResultMsg::AppliedUnverified {
                        receipt,
                        reason: format!("Action executed. Capture failed: {error}"),
                    });
                }
            };
            if gate::progressed(&check.before, &after) {
                check.after = after.clone();
                verdict = match self
                    .wait(self.verify.assess(self.ctx.clone(), check.clone()))
                    .await
                {
                    Ok(verdict) => verdict,
                    Err(error) if propagate_after_error(&error) => return Err(error),
                    Err(error) => {
                        return Ok(ResultMsg::AppliedUnverified {
                            receipt,
                            reason: format!("Action executed. Verification failed: {error}"),
                        });
                    }
                };
            }
        }
        Ok(ResultMsg::Verified(Evidence {
            observation_id: after.observation_id,
            verdict,
            elapsed: started_at.elapsed(),
        }))
    }
}

pub(super) fn executed(receipt: Receipt, grounding: Option<Duration>) -> ResultMsg {
    executed_with_active_window(receipt, grounding, None)
}

pub(super) fn set_active_window(timings: &mut Timings, active_window: Option<&WindowInfo>) {
    timings.active_window = active_window.map(|window| format!("{} ({})", window.title, window.id));
}

fn executed_with_active_window(
    receipt: Receipt,
    grounding: Option<Duration>,
    active_window: Option<&WindowInfo>,
) -> ResultMsg {
    let mut timings = Timings {
        queued: Duration::ZERO,
        grounding,
        execution: receipt.completed_at.duration_since(receipt.started_at),
        active_window: None,
    };
    set_active_window(&mut timings, active_window);
    ResultMsg::Executed { timings, receipt }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn verified(verdict: Verdict) -> Result<ResultMsg, ControlError> {
        Ok(ResultMsg::Verified(Evidence {
            observation_id: 1,
            verdict,
            elapsed: Duration::ZERO,
        }))
    }

    #[test]
    fn verify_budget_counts_contradictions_but_keeps_uncertainty_soft() {
        let mut budget = VerifyBudget::default();
        let contradicted = || {
            verified(Verdict::Contradicted {
                reason: "Region did not change".into(),
            })
        };
        let uncertain = || {
            verified(Verdict::Uncertain {
                reason: "Screen changed outside the target region".into(),
            })
        };

        assert!(!budget.exhausted(&contradicted()));
        assert!(!budget.exhausted(&uncertain()));
        assert!(!budget.exhausted(&uncertain()));
        assert!(!budget.exhausted(&contradicted()));
        assert!(budget.exhausted(&contradicted()));

        assert!(!budget.exhausted(&uncertain()));
        assert!(!budget.exhausted(&verified(Verdict::Confirmed {
            reason: "Region changed".into(),
        })));
        assert!(!budget.exhausted(&contradicted()));

        let mut uncertain_only = VerifyBudget::default();
        for _ in 0..8 {
            assert!(!uncertain_only.exhausted(&uncertain()));
        }
        assert!(uncertain_only.exhausted(&uncertain()));
    }

    #[test]
    fn executed_key_payload_includes_the_captured_active_window() {
        let now = Instant::now();
        let window = WindowInfo {
            id: "0x1234".into(),
            title: "Browser page".into(),
            app: Some("firefox.exe".into()),
            editable: None,
            bounds: None,
            process_id: None,
            process_start_time: None,
        };
        let result = executed_with_active_window(
            Receipt {
                observation_id: 19,
                started_at: now,
                completed_at: now,
            },
            None,
            Some(&window),
        );
        assert_eq!(
            result.wire_payload()["active_window"],
            "Browser page (0x1234)"
        );
    }

    #[test]
    fn browser_tab_shortcuts_use_the_platform_modifier() {
        let modifier = crate::desktop::BROWSER_SHORTCUTS.0;
        assert_eq!(browser_chord("next", None).unwrap(), [modifier, "Tab"]);
        assert_eq!(
            browser_chord("previous", None).unwrap(),
            [modifier, "Shift", "Tab"]
        );
        assert_eq!(browser_chord("select", Some(4)).unwrap(), [modifier, "4"]);
        assert_eq!(browser_chord("close", None).unwrap(), [modifier, "w"]);
    }
}
