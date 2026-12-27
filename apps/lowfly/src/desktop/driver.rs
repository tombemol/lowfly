//! Native drivers speak physical pixels. This module owns observation identity,
//! serialization of primitives, and the lifetime of synthetic inputs.

use std::{
    collections::VecDeque,
    sync::{
        Mutex,
        atomic::{AtomicI32, AtomicU64, Ordering},
    },
    time::Duration,
};

use super::*;
use crate::control::ActionPacing;

// Scope the observer to this action future, including its intermediate glide samples.
tokio::task_local! {
    // Trajectory rows already carry their own deadlines and interpolation.
    static SAMPLED: ();
    static MOTION: Box<dyn Fn((i32, i32)) + Send + Sync>;
}

impl dyn DesktopBackend {
    pub(crate) async fn with_sample_timing<T>(playback: impl Future<Output = T>) -> T {
        SAMPLED.scope((), playback).await
    }

    pub(crate) async fn with_motion_feedback<T>(
        send: impl Fn((i32, i32)) + Send + Sync + 'static,
        action: impl Future<Output = T>,
    ) -> T {
        MOTION.scope(Box::new(send), action).await
    }
}

const HISTORY_LEN: usize = 16;
/// Maximum RGBA allocation retained by one backend, excluding caller-owned frames.
pub const FRAME_HISTORY_BYTES: usize = 64 * 1024 * 1024;

struct Slot {
    meta: ObservationMeta,
    frame: Option<Arc<RgbaImage>>,
    active_window: Option<WindowInfo>,
    pointer: Option<PointerState>,
    ui_elements: Vec<UiElement>,
    redacted_regions: Vec<RedactedRegion>,
}

pub(super) trait Driver: Clone + Send + Sync + 'static {
    fn core(&self) -> &DesktopCore;
    fn monitors(&self) -> Result<Vec<MonitorInfo>, DesktopError>;
    fn capture(&self, bounds: Rect) -> Result<RgbaImage, DesktopError>;
    fn capture_with_context(
        &self,
        bounds: Rect,
        _request: &CaptureRequest,
    ) -> Result<CaptureOutput, DesktopError> {
        Ok(CaptureOutput {
            frame: self.capture(bounds)?,
            active_window: self.active_window()?,
            ui_elements: Vec::new(),
            redacted_regions: Vec::new(),
        })
    }
    fn active_window(&self) -> Result<Option<WindowInfo>, DesktopError>;
    fn pointer(&self) -> Result<Option<(i32, i32, bool, bool)>, DesktopError>;
    fn move_to(&self, x: i32, y: i32) -> Result<(), DesktopError>;
    fn button(&self, button: MouseButton, pressed: bool) -> Result<(), DesktopError>;
    fn click_count(&self, _count: u8) {}
    fn wheel(&self, delta: i32) -> Result<(), DesktopError>;
    fn before_key(&self, _key: &str, _pressed: bool) -> Result<(), DesktopError> {
        Ok(())
    }
    fn key(&self, key: &str, pressed: bool) -> Result<(), DesktopError>;
    fn paste_chord(&self) -> Vec<String> {
        ctrl_v()
    }
    /// A layout-dependent key can leave modifiers down if rollback also fails.
    fn key_needs_release(&self, _key: &str) -> bool {
        false
    }
    fn type_text(&self, text: &str) -> impl Future<Output = Result<(), DesktopError>> + Send;
    fn input_events(&self) -> BoxStream<'static, Result<InputEvent, DesktopError>>;
    fn caps(&self) -> Capabilities;
    fn capture_backend(&self) -> Option<&'static str> {
        None
    }
    fn list_windows(
        &self,
    ) -> impl Future<Output = Result<Option<Vec<FocusCandidate>>, DesktopError>> + Send {
        async { Ok(None) }
    }
    fn focus_window_by_id(
        &self,
        _id: &str,
    ) -> impl Future<Output = Result<bool, DesktopError>> + Send {
        async { Ok(false) }
    }
    fn close_window_by_id(
        &self,
        _id: &str,
    ) -> impl Future<Output = Result<bool, DesktopError>> + Send {
        async { Ok(false) }
    }
    fn actuate_ui_element(
        &self,
        _target: ElementActuation,
    ) -> impl Future<Output = Result<bool, DesktopError>> + Send {
        async { Ok(false) }
    }
    fn list_browser_tabs(
        &self,
        _window_id: &str,
    ) -> impl Future<Output = Result<Option<Vec<BrowserTabInfo>>, DesktopError>> + Send {
        async { Ok(None) }
    }
    fn select_browser_tab(
        &self,
        _window_id: &str,
        _index: Option<usize>,
        _title: Option<&str>,
    ) -> impl Future<Output = Result<bool, DesktopError>> + Send {
        async { Ok(false) }
    }
    fn record(&self, _primitive: Primitive) {}
}

pub(super) async fn type_chars(
    text: &str,
    mut send: impl FnMut(char) -> Result<(), DesktopError>,
) -> Result<(), DesktopError> {
    for ch in text.chars() {
        send(ch)?;
        tokio::task::yield_now().await;
    }
    Ok(())
}

#[derive(Default)]
pub(super) struct DesktopCore {
    history: Mutex<VecDeque<Slot>>,
    sequence: AtomicU64,
    actions: tokio::sync::Mutex<()>,
    interrupt: Mutex<CancellationToken>,
    held: Mutex<Vec<Held>>,
    scroll: AtomicI32,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) enum Held {
    Button(MouseButton),
    Key(String),
}

impl Held {
    fn send(&self, driver: &impl Driver, down: bool) -> Result<(), DesktopError> {
        match self {
            Self::Button(b) => driver.button(*b, down),
            Self::Key(k) => driver.key(k, down),
        }
    }
}

impl DesktopCore {
    pub(super) fn wheel(&self, delta: i32) {
        self.scroll.fetch_add(delta, Ordering::Relaxed);
    }

    pub(super) fn observations(&self) -> Vec<Observation> {
        self.history
            .lock()
            .unwrap()
            .iter()
            .filter_map(|slot| {
                Some(Observation {
                    observation_id: slot.meta.observation_id,
                    captured_at: slot.meta.captured_at,
                    bounds: slot.meta.bounds,
                    frame: slot.frame.clone()?,
                    monitors: slot.meta.monitors.clone(),
                    active_window: slot.active_window.clone(),
                    pointer: slot.pointer,
                    ui_elements: slot.ui_elements.clone(),
                    redacted_regions: slot.redacted_regions.clone(),
                })
            })
            .collect()
    }

    pub(super) fn metadata(&self) -> Vec<ObservationMeta> {
        self.history
            .lock()
            .unwrap()
            .iter()
            .map(|slot| slot.meta.clone())
            .collect()
    }

    pub(super) fn held(&self) -> Vec<Held> {
        self.held.lock().unwrap().clone()
    }

    fn release(&self, driver: &impl Driver) -> Result<(), DesktopError> {
        let held = self.held();
        let mut error = None;
        let mut failed = Vec::new();
        // Release in reverse press order. A failed release must not strand the
        // other inputs, and stays tracked for a subsequent release attempt.
        for input in held.iter().rev() {
            if let Err(e) = input.send(driver, false) {
                error = Some(e);
                failed.push(input.clone());
            }
        }
        self.held
            .lock()
            .unwrap()
            .retain(|input| failed.contains(input));
        driver.click_count(0);
        error.map_or(Ok(()), Err)
    }

    fn resolve(&self, id: u64, monitors: &[MonitorInfo]) -> Result<Rect, DesktopError> {
        let mut history = self.history.lock().unwrap();
        history.retain(|o| o.meta.monitors == monitors);
        history
            .iter()
            .find(|o| o.meta.observation_id == id)
            .map(|o| o.meta.bounds)
            .ok_or(DesktopError::StaleObservation(id))
    }
}

fn observe(driver: &impl Driver, request: CaptureRequest) -> Result<Observation, DesktopError> {
    observe_inner(driver, request, true)
}

fn observe_inner(
    driver: &impl Driver,
    request: CaptureRequest,
    publish: bool,
) -> Result<Observation, DesktopError> {
    let monitors = driver.monitors()?;
    let bounds = CoordinateMapper::new(monitors.clone())?.bounds(request.monitor_id.as_deref())?;
    let (w, h) = request.max_size.unwrap_or((bounds.width, bounds.height));
    if w == 0 || h == 0 {
        return Err(DesktopError::InvalidInput(format!("max_size {w}x{h}")));
    }

    let output = driver.capture_with_context(bounds, &request)?;
    let mut frame = output.frame;
    let captured_at = Instant::now();
    let active_window = output.active_window;
    let mut ui_elements = output.ui_elements;
    let mut redacted_regions = output.redacted_regions;
    if frame.dimensions() != (bounds.width, bounds.height) || monitors != driver.monitors()? {
        return Err(DesktopError::Backend("capture geometry".into()));
    }
    let source_size = frame.dimensions();
    for region in &mut redacted_regions {
        if region.bounds.width == 0 || region.bounds.height == 0 {
            return Err(DesktopError::Unavailable(
                "password redaction has invalid bounds".into(),
            ));
        }
        region.frame_bounds = capture_plan::project_rect(region.bounds, bounds, source_size);
    }
    capture_plan::project_ui_elements(&mut ui_elements, bounds, source_size);
    redact::paint(&mut frame, bounds, &redacted_regions);
    let pointer = driver.pointer()?.and_then(|(x, y, left, right)| {
        Some(PointerState {
            point: NormPoint::from_pixel(bounds, x, y).ok()?,
            left,
            right,
            scroll: if publish {
                driver.core().scroll.swap(0, Ordering::Relaxed)
            } else {
                driver.core().scroll.load(Ordering::Relaxed)
            },
        })
    });
    let mut frame = if frame.width() > w || frame.height() > h {
        let scale =
            (f64::from(w) / f64::from(frame.width())).min(f64::from(h) / f64::from(frame.height()));
        let scaled = |n| (f64::from(n) * scale).round().max(1.0) as u32;
        image::imageops::resize(
            &frame,
            scaled(frame.width()),
            scaled(frame.height()),
            image::imageops::FilterType::Triangle,
        )
    } else {
        frame
    };
    let output_size = frame.dimensions();
    if output_size != source_size {
        for region in &mut redacted_regions {
            region.frame_bounds = region
                .frame_bounds
                .and_then(|rect| capture_plan::project_local_rect(rect, source_size, output_size));
        }
        capture_plan::project_ui_elements_local(&mut ui_elements, source_size, output_size);
        redact::paint_frame_bounds(&mut frame, &redacted_regions);
    }
    if !publish {
        return Ok(Observation {
            observation_id: 0,
            captured_at,
            bounds,
            frame: Arc::new(frame),
            monitors,
            active_window,
            pointer,
            ui_elements,
            redacted_regions,
        });
    }
    let core = driver.core();
    let mut history = core.history.lock().unwrap();
    let obs = Observation {
        observation_id: core.sequence.fetch_add(1, Ordering::Relaxed) + 1,
        captured_at,
        bounds,
        frame: Arc::new(frame),
        monitors,
        active_window,
        pointer,
        ui_elements: ui_elements.clone(),
        redacted_regions: redacted_regions.clone(),
    };
    history.retain(|o| o.meta.monitors == obs.monitors);
    if history.len() == HISTORY_LEN {
        history.pop_front();
    }
    // Reserve the new allocation first. Count Vec capacity, including any
    // unused space in native buffers, and drop old Arcs before insertion.
    let bytes = obs.frame.as_raw().capacity();
    let cache = bytes <= FRAME_HISTORY_BYTES;
    let mut free = if cache {
        FRAME_HISTORY_BYTES - bytes
    } else {
        FRAME_HISTORY_BYTES
    };
    for slot in history.iter_mut().rev() {
        if let Some(frame) = &slot.frame {
            if let Some(left) = free.checked_sub(frame.as_raw().capacity()) {
                free = left;
            } else {
                slot.frame = None;
                free = 0;
            }
        }
    }
    history.push_back(Slot {
        meta: ObservationMeta {
            observation_id: obs.observation_id,
            captured_at,
            bounds,
            frame_size: obs.frame.dimensions(),
            monitor_id: request.monitor_id,
            monitors: obs.monitors.clone(),
        },
        frame: cache.then(|| obs.frame.clone()),
        active_window: obs.active_window.clone(),
        pointer: obs.pointer,
        ui_elements: obs.ui_elements.clone(),
        redacted_regions: obs.redacted_regions.clone(),
    });
    Ok(obs)
}

/// Drop runs on task abort too, including while a drag is asleep between samples.
struct Action<'a, D: Driver> {
    driver: &'a D,
    token: CancellationToken,
    interrupted: CancellationToken,
    armed: bool,
    pacing: ActionPacing,
}

impl<D: Driver> Drop for Action<'_, D> {
    fn drop(&mut self) {
        if self.armed {
            let _ = self.driver.core().release(self.driver);
        }
    }
}

impl<D: Driver> Action<'_, D> {
    fn check(&self) -> Result<(), DesktopError> {
        if self.token.is_cancelled() || self.interrupted.is_cancelled() {
            Err(DesktopError::Cancelled)
        } else {
            Ok(())
        }
    }

    fn set(&self, input: Held, pressed: bool) -> Result<(), DesktopError> {
        if pressed && let Held::Key(key) = &input {
            self.check()?;
            self.driver.before_key(key, true)?;
        }
        self.check()?;
        {
            let held = self.driver.core().held.lock().unwrap();
            if pressed && held.contains(&input) {
                return Err(DesktopError::InvalidInput(format!("duplicate {input:?}")));
            }
        }
        // SendInput may synchronously wait on the input desktop. Never keep
        // the synchronous held-state mutex across the driver call.
        let result = input.send(self.driver, pressed);
        let needs_release =
            pressed && matches!(&input, Held::Key(key) if self.driver.key_needs_release(key));
        let mut held = self.driver.core().held.lock().unwrap();
        if pressed {
            if result.is_ok() || needs_release {
                if !held.contains(&input) {
                    held.push(input);
                }
            }
        } else if result.is_ok() {
            held.retain(|existing| existing != &input);
        }
        drop(held);
        result
    }

    fn resolve_current(&self, id: u64) -> Result<Rect, DesktopError> {
        self.driver.core().resolve(id, &self.driver.monitors()?)
    }

    fn motion(&self, point: (i32, i32)) -> Result<(), DesktopError> {
        self.check()?;
        if let Err(error) = self.driver.move_to(point.0, point.1) {
            return Err(foreground_integrity_error().unwrap_or(error));
        }
        crate::models::motor::telemetry::record_first_motion();
        let _ = MOTION.try_with(|send| send(point));
        Ok(())
    }

    async fn wait_until(&self, deadline: Instant) -> Result<(), DesktopError> {
        tokio::select! {
            biased;
            _ = self.token.cancelled() => Err(DesktopError::Cancelled),
            _ = self.interrupted.cancelled() => Err(DesktopError::Cancelled),
            _ = tokio::time::sleep_until(deadline) => Ok(()),
        }
    }

    async fn glide_to(
        &self,
        id: u64,
        target: (i32, i32),
        monitors: &[MonitorInfo],
    ) -> Result<(), DesktopError> {
        let Some((x, y, ..)) = self.driver.pointer()? else {
            return self.motion(target);
        };
        if (x, y) == target {
            return Ok(());
        }
        let dx = f64::from(target.0) - f64::from(x);
        let dy = f64::from(target.1) - f64::from(y);
        if dx.hypot(dy) <= 3.0 {
            return self.motion(target);
        }
        self.travel(id, (x, y), target, monitors).await
    }

    async fn travel(
        &self,
        id: u64,
        from: (i32, i32),
        to: (i32, i32),
        monitors: &[MonitorInfo],
    ) -> Result<(), DesktopError> {
        if from == to {
            return Ok(());
        }
        let dx = f64::from(to.0) - f64::from(from.0);
        let dy = f64::from(to.1) - f64::from(from.1);
        let duration_ms = (90.0 + 0.20 * dx.hypot(dy)).clamp(90.0, 220.0).round() as u64;
        let duration_ms = match self.pacing {
            ActionPacing::Calm => duration_ms * 3 / 2,
            ActionPacing::Standard => duration_ms,
            ActionPacing::Fast => duration_ms / 3,
        };
        let steps = (duration_ms * 60).div_ceil(1000).max(1);
        let started = Instant::now();
        let mut last = from;
        for i in 1..=steps {
            // Anchor every sample to the start so a slow backend never accumulates delay.
            let nanos = u128::from(duration_ms) * 1_000_000 * u128::from(i) / u128::from(steps);
            let deadline = started + Duration::from_nanos(nanos as u64);
            if i < steps && Instant::now() > deadline {
                continue;
            }
            self.wait_until(deadline).await?;
            if i == steps {
                break;
            }

            let t = i as f64 / steps as f64;
            let eased = match self.pacing {
                ActionPacing::Calm => t * t * (3.0 - 2.0 * t),
                ActionPacing::Standard | ActionPacing::Fast => 1.0 - (1.0 - t).powi(2),
            };
            let point = (
                (f64::from(from.0) + dx * eased).round() as i32,
                (f64::from(from.1) + dy * eased).round() as i32,
            );
            if point == last || point == to {
                continue;
            }
            if !monitors.is_empty() && !monitors.iter().any(|m| m.bounds.contains(point.0, point.1))
            {
                continue;
            }
            self.motion(point)?;
            last = point;
        }
        // The display layout may have changed while this action was asleep.
        self.resolve_current(id)?;
        self.motion(to)
    }

    async fn run(&self, id: u64, p: &Primitive) -> Result<(), DesktopError> {
        self.check()?;
        let monitors = self.driver.monitors()?;
        let bounds = self.driver.core().resolve(id, &monitors)?;
        let target_pixel = |point: NormPoint| {
            let (x, y) = point.to_pixel(bounds)?;
            if !monitors.iter().any(|monitor| monitor.bounds.contains(x, y)) {
                return Err(DesktopError::InvalidInput(
                    "Target outside active displays".into(),
                ));
            }
            Ok((x, y))
        };
        let sampled = SAMPLED.try_with(|_| ()).is_ok();
        match p {
            Primitive::Move { point } => {
                let target = target_pixel(*point)?;
                if sampled {
                    self.motion(target)?;
                } else {
                    self.glide_to(id, target, &monitors).await?;
                }
            }
            Primitive::Press { button } => self.set(Held::Button(*button), true)?,
            Primitive::Release { button } => self.set(Held::Button(*button), false)?,
            Primitive::Click {
                point,
                button,
                count,
            } => {
                if *count == 0 {
                    return Err(DesktopError::InvalidInput("count=0".into()));
                }
                let target = target_pixel(*point)?;
                self.glide_to(id, target, &monitors).await?;
                tokio::task::yield_now().await;
                let (hover, hold) = match self.pacing {
                    ActionPacing::Calm => (300, 32),
                    ActionPacing::Standard => (24, 16),
                    ActionPacing::Fast => (4, 4),
                };
                let mut next_press = Instant::now() + Duration::from_millis(hover);
                for i in 1..=*count {
                    self.wait_until(next_press).await?;
                    self.resolve_current(id)?;
                    if self.pacing == ActionPacing::Calm
                        && let Some((x, y, ..)) = self.driver.pointer()?
                    {
                        let distance = |point: (i32, i32)| {
                            f64::from(point.0.abs_diff(target.0))
                                .hypot(f64::from(point.1.abs_diff(target.1)))
                        };
                        let mut error = Some(distance((x, y)));
                        // SendInput's 16-bit absolute coordinate and monitor
                        // DPI seams can leave a small quantization error.
                        if error.is_some_and(|error| error > 6.0 && error <= 16.0) {
                            self.motion(target)?;
                            error = self.driver.pointer()?.map(|(x, y, ..)| distance((x, y)));
                        }
                        if let Some(error) = error.filter(|error| *error > 6.0) {
                            if let Some(elevated) = foreground_integrity_error() {
                                return Err(elevated);
                            }
                            return Err(DesktopError::Backend(format!(
                                "Pointer did not reach the target region ({error:.1}px away)"
                            )));
                        }
                    }
                    self.driver.click_count(i);
                    self.set(Held::Button(*button), true)?;
                    let pressed = Instant::now();
                    next_press = pressed + Duration::from_millis(50);
                    self.wait_until(pressed + Duration::from_millis(hold))
                        .await?;
                    self.set(Held::Button(*button), false)?;
                }
                self.driver.click_count(0);
            }
            Primitive::Drag { from, to, button } => {
                let from = target_pixel(*from)?;
                let to = target_pixel(*to)?;
                self.glide_to(id, from, &monitors).await?;
                self.set(Held::Button(*button), true)?;
                self.travel(id, from, to, &monitors).await?;
                self.set(Held::Button(*button), false)?;
            }
            Primitive::Scroll { target, delta } => {
                let target = target_pixel(*target)?;
                if !sampled {
                    self.glide_to(id, target, &monitors).await?;
                }
                tokio::task::yield_now().await;
                self.check()?;
                self.resolve_current(id)?;
                for i in 0..delta.unsigned_abs() {
                    if i > 0 {
                        self.wait_until(Instant::now() + Duration::from_millis(12))
                            .await?;
                        self.resolve_current(id)?;
                    }
                    self.check()?;
                    self.driver.wheel(delta.signum())?;
                    self.driver.core().wheel(delta.signum());
                }
            }
            Primitive::Key { chord } => {
                if chord.is_empty() || chord.iter().any(String::is_empty) {
                    return Err(DesktopError::InvalidInput("chord".into()));
                }
                for key in chord {
                    self.set(Held::Key(key.clone()), true)?;
                    tokio::task::yield_now().await;
                }
                for key in chord.iter().rev() {
                    self.set(Held::Key(key.clone()), false)?;
                }
            }
            Primitive::Text(text) => {
                tokio::select! {
                    biased;
                    _ = self.token.cancelled() => return Err(DesktopError::Cancelled),
                    _ = self.interrupted.cancelled() => return Err(DesktopError::Cancelled),
                    result = self.driver.type_text(text) => result?,
                }
            }
        }
        self.check()
    }
}

impl<D: Driver> DesktopBackend for D {
    fn observe(&self, request: CaptureRequest) -> BoxFuture<'_, Result<Observation, DesktopError>> {
        let driver = self.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || observe(&driver, request))
                .await
                .map_err(|e| DesktopError::Backend(e.to_string()))?
        })
    }

    fn observe_passive(
        &self,
        request: CaptureRequest,
    ) -> BoxFuture<'_, Result<Observation, DesktopError>> {
        let driver = self.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || observe_inner(&driver, request, false))
                .await
                .map_err(|e| DesktopError::Backend(e.to_string()))?
        })
    }

    fn apply(
        &self,
        observation_id: u64,
        primitive: Primitive,
        token: CancellationToken,
    ) -> BoxFuture<'_, Result<Receipt, DesktopError>> {
        self.apply_paced(observation_id, primitive, ActionPacing::Standard, token)
    }

    fn apply_paced(
        &self,
        observation_id: u64,
        primitive: Primitive,
        pacing: ActionPacing,
        token: CancellationToken,
    ) -> BoxFuture<'_, Result<Receipt, DesktopError>> {
        let core = self.core();
        let interrupted = core.interrupt.lock().unwrap().clone();
        Box::pin(async move {
            let _serial = core.actions.lock().await;
            let started_at = Instant::now();
            let mut action = Action {
                driver: self,
                token,
                interrupted,
                armed: true,
                pacing,
            };
            let result = action.run(observation_id, &primitive).await;
            action.armed = false;
            if let Err(e) = result {
                core.release(self)?;
                return Err(e);
            }
            self.record(primitive);
            Ok(Receipt {
                observation_id,
                started_at,
                completed_at: Instant::now(),
            })
        })
    }

    fn events(&self) -> BoxStream<'static, Result<InputEvent, DesktopError>> {
        self.input_events()
    }

    fn release_all_inputs(&self) -> BoxFuture<'_, Result<(), DesktopError>> {
        Box::pin(async move {
            std::mem::take(&mut *self.core().interrupt.lock().unwrap()).cancel();
            let _serial = self.core().actions.lock().await;
            self.core().release(self)
        })
    }

    fn capabilities(&self) -> Capabilities {
        self.caps()
    }

    fn paste_chord(&self) -> Vec<String> {
        Driver::paste_chord(self)
    }

    fn capture_backend(&self) -> Option<&'static str> {
        Driver::capture_backend(self)
    }

    fn list_windows(&self) -> BoxFuture<'_, Result<Option<Vec<FocusCandidate>>, DesktopError>> {
        Box::pin(Driver::list_windows(self))
    }

    fn focus_window_by_id(&self, id: &str) -> BoxFuture<'_, Result<bool, DesktopError>> {
        let id = id.to_owned();
        Box::pin(async move { Driver::focus_window_by_id(self, &id).await })
    }

    fn close_window_by_id(&self, id: &str) -> BoxFuture<'_, Result<bool, DesktopError>> {
        let id = id.to_owned();
        Box::pin(async move { Driver::close_window_by_id(self, &id).await })
    }

    fn actuate_ui_element(
        &self,
        target: ElementActuation,
    ) -> BoxFuture<'_, Result<bool, DesktopError>> {
        Box::pin(Driver::actuate_ui_element(self, target))
    }

    fn list_browser_tabs(
        &self,
        window_id: &str,
    ) -> BoxFuture<'_, Result<Option<Vec<BrowserTabInfo>>, DesktopError>> {
        let window_id = window_id.to_owned();
        Box::pin(async move { Driver::list_browser_tabs(self, &window_id).await })
    }

    fn select_browser_tab(
        &self,
        window_id: &str,
        index: Option<usize>,
        title: Option<&str>,
    ) -> BoxFuture<'_, Result<bool, DesktopError>> {
        let window_id = window_id.to_owned();
        let title = title.map(str::to_owned);
        Box::pin(async move {
            Driver::select_browser_tab(self, &window_id, index, title.as_deref()).await
        })
    }
}

fn foreground_integrity_error() -> Option<DesktopError> {
    #[cfg(windows)]
    {
        crate::desktop::focus::elevated_foreground_target()
    }
    #[cfg(not(windows))]
    {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    #[derive(Clone)]
    struct PasswordCapture {
        desktop: FakeDesktop,
        region: RedactedRegion,
    }

    impl Driver for PasswordCapture {
        fn core(&self) -> &DesktopCore {
            self.desktop.core()
        }
        fn monitors(&self) -> Result<Vec<MonitorInfo>, DesktopError> {
            self.desktop.monitors()
        }
        fn capture(&self, bounds: Rect) -> Result<RgbaImage, DesktopError> {
            self.desktop.capture(bounds)
        }
        fn capture_with_context(
            &self,
            bounds: Rect,
            _: &CaptureRequest,
        ) -> Result<CaptureOutput, DesktopError> {
            Ok(CaptureOutput {
                frame: self.capture(bounds)?,
                active_window: None,
                ui_elements: Vec::new(),
                redacted_regions: vec![self.region.clone()],
            })
        }
        fn active_window(&self) -> Result<Option<WindowInfo>, DesktopError> {
            Ok(None)
        }
        fn pointer(&self) -> Result<Option<(i32, i32, bool, bool)>, DesktopError> {
            Ok(None)
        }
        fn move_to(&self, _: i32, _: i32) -> Result<(), DesktopError> {
            unreachable!()
        }
        fn button(&self, _: MouseButton, _: bool) -> Result<(), DesktopError> {
            unreachable!()
        }
        fn wheel(&self, _: i32) -> Result<(), DesktopError> {
            unreachable!()
        }
        fn key(&self, _: &str, _: bool) -> Result<(), DesktopError> {
            unreachable!()
        }
        async fn type_text(&self, _: &str) -> Result<(), DesktopError> {
            unreachable!()
        }
        fn input_events(&self) -> BoxStream<'static, Result<InputEvent, DesktopError>> {
            unreachable!()
        }
        fn caps(&self) -> Capabilities {
            self.desktop.caps()
        }
    }

    #[tokio::test]
    async fn resized_observations_repaint_passwords_across_negative_origin_monitors() {
        use image::{Rgba, imageops};

        let monitors = vec![
            MonitorInfo {
                id: "left".into(),
                bounds: Rect {
                    x: -11,
                    y: -4,
                    width: 11,
                    height: 16,
                },
                scale_factor: 1.0,
                primary: false,
                work_area: None,
            },
            MonitorInfo {
                id: "right".into(),
                bounds: Rect {
                    x: 0,
                    y: -4,
                    width: 13,
                    height: 16,
                },
                scale_factor: 1.0,
                primary: true,
                work_area: None,
            },
        ];
        let fixture = PasswordCapture {
            desktop: FakeDesktop::with_monitors(monitors).unwrap(),
            region: RedactedRegion {
                bounds: Rect {
                    x: -3,
                    y: -1,
                    width: 5,
                    height: 7,
                },
                reason: RedactionReason::UiaPassword,
                process_id: None,
                automation_id: None,
                frame_bounds: None,
            },
        };
        let make_frame = |secret| {
            let mut image = RgbaImage::from_pixel(24, 16, Rgba([200, 160, 120, 255]));
            for y in 3..10 {
                for x in 8..13 {
                    image.put_pixel(x, y, Rgba(secret));
                }
            }
            image
        };
        for monitor in [None, Some("left"), Some("right")] {
            let request = CaptureRequest {
                monitor_id: monitor.map(str::to_owned),
                max_size: Some((10, 7)),
                ..Default::default()
            };
            fixture
                .desktop
                .set_frame(make_frame([255, 0, 240, 255]))
                .unwrap();
            let observed = fixture.observe(request.clone()).await.unwrap();
            let projected = observed.redacted_regions[0].frame_bounds.unwrap();
            assert_eq!(
                projected,
                capture_plan::project_rect(
                    fixture.region.bounds,
                    observed.bounds,
                    observed.frame.dimensions()
                )
                .unwrap()
            );
            for y in projected.y as u32..projected.y as u32 + projected.height {
                for x in projected.x as u32..projected.x as u32 + projected.width {
                    assert_eq!(*observed.frame.get_pixel(x, y), Rgba([0, 0, 0, 255]));
                }
            }
            fixture
                .desktop
                .set_frame(make_frame([13, 255, 2, 255]))
                .unwrap();
            let other = fixture.observe_passive(request).await.unwrap();
            assert_eq!(
                *observed.frame, *other.frame,
                "password pixels reached the output"
            );

            if monitor.is_none() {
                let mut source = fixture.capture(observed.bounds).unwrap();
                redact::paint(
                    &mut source,
                    observed.bounds,
                    std::slice::from_ref(&fixture.region),
                );
                let filtered = imageops::resize(
                    &source,
                    observed.frame.width(),
                    observed.frame.height(),
                    imageops::FilterType::Triangle,
                );
                assert!(
                    (projected.y as u32..projected.y as u32 + projected.height).any(|y| {
                        (projected.x as u32..projected.x as u32 + projected.width)
                            .any(|x| *filtered.get_pixel(x, y) != Rgba([0, 0, 0, 255]))
                    }),
                    "fixture must demonstrate why the repaint is necessary"
                );
            }
        }
    }

    #[tokio::test]
    async fn invalid_redaction_geometry_fails_closed() {
        let fixture = PasswordCapture {
            desktop: FakeDesktop::new(),
            region: RedactedRegion {
                bounds: Rect {
                    x: 0,
                    y: 0,
                    width: 0,
                    height: 10,
                },
                reason: RedactionReason::UiaPassword,
                process_id: None,
                automation_id: None,
                frame_bounds: None,
            },
        };
        assert!(matches!(fixture.observe(CaptureRequest::default()).await,
            Err(DesktopError::Unavailable(message)) if message.contains("invalid bounds")));
    }

    #[derive(Clone, Default)]
    struct PartialPress {
        desktop: FakeDesktop,
        modifier_down: Arc<AtomicBool>,
        can_release: Arc<AtomicBool>,
    }

    impl Driver for PartialPress {
        fn core(&self) -> &DesktopCore {
            self.desktop.core()
        }
        fn monitors(&self) -> Result<Vec<MonitorInfo>, DesktopError> {
            self.desktop.monitors()
        }
        fn capture(&self, bounds: Rect) -> Result<RgbaImage, DesktopError> {
            self.desktop.capture(bounds)
        }
        fn active_window(&self) -> Result<Option<WindowInfo>, DesktopError> {
            Ok(None)
        }
        fn pointer(&self) -> Result<Option<(i32, i32, bool, bool)>, DesktopError> {
            Ok(None)
        }
        fn move_to(&self, _: i32, _: i32) -> Result<(), DesktopError> {
            unreachable!()
        }
        fn button(&self, _: MouseButton, _: bool) -> Result<(), DesktopError> {
            unreachable!()
        }
        fn wheel(&self, _: i32) -> Result<(), DesktopError> {
            unreachable!()
        }
        fn key(&self, key: &str, pressed: bool) -> Result<(), DesktopError> {
            assert_eq!(key, "!");
            if pressed {
                // Shift succeeded, then the symbol and the rollback both failed.
                self.modifier_down.store(true, Ordering::Relaxed);
            } else if self.can_release.load(Ordering::Relaxed) {
                assert!(
                    self.modifier_down.swap(false, Ordering::Relaxed),
                    "released twice"
                );
                return Ok(());
            }
            Err(DesktopError::Backend("partial chord".into()))
        }
        fn key_needs_release(&self, _: &str) -> bool {
            self.modifier_down.load(Ordering::Relaxed)
        }
        async fn type_text(&self, _: &str) -> Result<(), DesktopError> {
            unreachable!()
        }
        fn input_events(&self) -> BoxStream<'static, Result<InputEvent, DesktopError>> {
            unreachable!()
        }
        fn caps(&self) -> Capabilities {
            self.desktop.caps()
        }
    }

    #[tokio::test]
    async fn release_all_retries_residual_strokes_after_a_failed_press_and_rollback() {
        let driver = PartialPress::default();
        let frame = driver.observe(CaptureRequest::default()).await.unwrap();
        let chord = Primitive::Key {
            chord: vec!["!".into()],
        };
        assert!(
            driver
                .apply(frame.observation_id, chord, CancellationToken::new())
                .await
                .is_err()
        );
        assert!(driver.modifier_down.load(Ordering::Relaxed));
        assert!(driver.release_all_inputs().await.is_err());
        driver.can_release.store(true, Ordering::Relaxed);
        driver.release_all_inputs().await.unwrap();
        assert!(!driver.modifier_down.load(Ordering::Relaxed));
        driver.release_all_inputs().await.unwrap();
    }
}
