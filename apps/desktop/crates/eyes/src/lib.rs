//! LowFly eyes: screen capture, UI Automation, OCR and target resolution.
//!
//! Everything is blocking and callable from any thread. Nothing captured (pixels or text) is ever
//! written to disk or logged by this crate.

use std::time::Duration;

use serde::Serialize;

pub mod browser_url;
mod capture;
mod ocr;
mod resolve;
pub mod text;
mod uia;
mod win;
mod worker;

pub use capture::{
    active_monitor, capture, capture_monitor_if_changed, capture_opts, capture_patch, capture_rect,
    capture_rect_opts, capture_rect_som, capture_rect_som_on, capture_som, changed, frame_sig, monitors,
    patch_changed, sig_changed, wait_settled, wait_settled_after, wait_settled_events, win_event_seq, FrameSig,
    LocalPatch,
};
pub use resolve::{focused, focused_checked, read_screen, read_screen_on, resolve};
pub use uia::{
    focused_snapshot, invoke_element_at, read_foreground_items, scrollable_ancestor_at, try_scroll_pattern,
    FocusedSnapshot, ScrollTarget,
};
pub use browser_url::{verify_browser_url, urls_match_strict, UrlMatchDetail, UrlVerification};

#[derive(Debug, thiserror::Error)]
pub enum EyesError {
    #[error("Não consegui capturar a tela: {0}")]
    Capture(String),
    #[error("Área de captura inválida")]
    InvalidRect,
    #[error("Falha ao codificar a imagem: {0}")]
    Encode(String),
}

pub type Result<T> = std::result::Result<T, EyesError>;

/// Rectangle in physical virtual-desktop pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl Rect {
    pub fn new(x: i32, y: i32, width: u32, height: u32) -> Self {
        Self { x, y, width, height }
    }
    pub fn right(&self) -> i32 {
        self.x + self.width as i32
    }
    pub fn bottom(&self) -> i32 {
        self.y + self.height as i32
    }
    pub fn center(&self) -> (i32, i32) {
        (self.x + self.width as i32 / 2, self.y + self.height as i32 / 2)
    }
    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.x && x < self.right() && y >= self.y && y < self.bottom()
    }
    pub fn area(&self) -> u64 {
        self.width as u64 * self.height as u64
    }
    pub fn intersect(&self, other: &Rect) -> Option<Rect> {
        let x = self.x.max(other.x);
        let y = self.y.max(other.y);
        let r = self.right().min(other.right());
        let b = self.bottom().min(other.bottom());
        (r > x && b > y).then(|| Rect::new(x, y, (r - x) as u32, (b - y) as u32))
    }
    pub fn union(&self, other: &Rect) -> Rect {
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        let r = self.right().max(other.right());
        let b = self.bottom().max(other.bottom());
        Rect::new(x, y, (r - x) as u32, (b - y) as u32)
    }
    /// Distance from a point to the rectangle (0 when inside).
    pub fn distance_to(&self, x: i32, y: i32) -> f64 {
        let dx = (self.x - x).max(0).max(x - (self.right() - 1)) as f64;
        let dy = (self.y - y).max(0).max(y - (self.bottom() - 1)) as f64;
        (dx * dx + dy * dy).sqrt()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Monitor {
    pub index: u32,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub scale: f64,
    pub primary: bool,
}

impl Monitor {
    pub fn rect(&self) -> Rect {
        Rect::new(self.x, self.y, self.width, self.height)
    }
    /// Physical pixel -> normalized 0..1000 on this monitor.
    pub fn to_normalized(&self, x: i32, y: i32) -> (i32, i32) {
        let nx = ((x - self.x) as f64 * 1000.0 / self.width.max(1) as f64).round() as i32;
        let ny = ((y - self.y) as f64 * 1000.0 / self.height.max(1) as f64).round() as i32;
        (nx.clamp(0, 1000), ny.clamp(0, 1000))
    }
    /// Normalized 0..1000 on this monitor -> physical pixel.
    pub fn to_physical(&self, nx: i32, ny: i32) -> (i32, i32) {
        let x = self.x + (nx.clamp(0, 1000) as f64 * self.width as f64 / 1000.0).round() as i32;
        let y = self.y + (ny.clamp(0, 1000) as f64 * self.height as f64 / 1000.0).round() as i32;
        (x.min(self.x + self.width as i32 - 1), y.min(self.y + self.height as i32 - 1))
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Frame {
    pub jpeg: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub monitor: Monitor,
    pub hash: u64,
    #[serde(skip)]
    pub sig: Option<FrameSig>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Query {
    pub label: Option<String>,
    /// Physical virtual-desktop pixels.
    pub point: Option<(i32, i32)>,
    pub editable: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Source {
    Uia,
    Ocr,
    Point,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Hit {
    pub x: i32,
    pub y: i32,
    pub name: String,
    pub role: String,
    pub source: Source,
    pub rect: Option<Rect>,
    pub editable: bool,
    pub score: f32,
    #[serde(skip)]
    pub automation_id: String,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Resolution {
    pub hit: Option<Hit>,
    pub candidates: Vec<String>,
    /// True when UIA answered the point query without timing out.
    #[serde(skip)]
    pub at_point_checked: bool,
    /// Names of actionable UIA ancestors containing the queried point (for risk checks).
    #[serde(skip)]
    pub ancestor_names: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreenItem {
    pub name: String,
    pub role: String,
    /// Centre, normalized 0..1000 on the active monitor.
    pub x: i32,
    pub y: i32,
    /// Physical pixels.
    pub rect: Rect,
    pub editable: bool,
    pub value: Option<String>,
    #[serde(skip)]
    pub automation_id: String,
    #[serde(skip)]
    pub enabled: bool,
    #[serde(skip)]
    pub can_invoke: bool,
}

/// Internal element shared by UIA and OCR.
#[derive(Debug, Clone)]
pub(crate) struct Elem {
    pub name: String,
    pub automation_id: String,
    pub role: &'static str,
    pub rect: Rect,
    pub source: Source,
    pub enabled: bool,
    pub offscreen: bool,
    pub editable: bool,
    pub password: bool,
    pub can_invoke: bool,
    #[allow(dead_code)]
    pub can_toggle: bool,
    pub can_scroll: bool,
    pub can_value: bool,
    pub toggle_state: Option<i32>,
    pub scroll_v_percent: Option<f64>,
    pub value: Option<String>,
    /// OCR lines keep their words so a phrase inside a longer line can be located.
    pub words: Vec<(String, Rect)>,
}

pub(crate) fn remaining(deadline: std::time::Instant) -> Duration {
    deadline.saturating_duration_since(std::time::Instant::now())
}
