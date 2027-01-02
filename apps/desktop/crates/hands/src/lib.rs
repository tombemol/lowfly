//! The hands of LowFly: mouse, keyboard, windows, apps and system control on Windows.
//!
//! Every function is plain and blocking. Coordinates are physical virtual-desktop pixels, so the process
//! must be per-monitor DPI aware (v2). Error messages are pt-BR and ready to show.

pub mod apps;
pub mod guard;
pub mod input;
pub mod system;
pub mod windows;

mod chord;
mod com;
mod media;
mod text;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

pub use apps::{
    AppEntry, ERR_APP_NOT_FOUND, ERR_CATALOGUE_UNAVAILABLE, ERR_FOCUS_DENIED,
    ERR_LAUNCH_TIMEOUT, ERR_SHELL_REJECTED, LaunchState, Opened,
};
pub use chord::{ChordClass, classify_chord, non_modifier_count};
pub use guard::{GuardEvent, GuardHealth};
pub use input::{Button, contains_control_keys, inject_text_verified};
pub use system::SystemAction;
pub use self::windows::{CloseOutcome, FindError, MatchPolicy, Side, WindowInfo};

pub type Result<T> = std::result::Result<T, HandsError>;

/// How calm the pointer moves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Speed {
    Calm,
    #[default]
    Balanced,
    Fast,
}

/// Physical virtual-desktop pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// Shared flag that aborts a running action. Clones point to the same flag.
#[derive(Debug, Clone, Default)]
pub struct Cancel(Arc<AtomicBool>);

impl Cancel {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }

    pub fn reset(&self) {
        self.0.store(false, Ordering::SeqCst);
    }

    pub(crate) fn check(&self) -> Result<()> {
        if self.is_cancelled() { Err(HandsError::Cancelled) } else { Ok(()) }
    }

    /// Sleeps in short slices so a cancel is noticed within about 15 ms.
    pub(crate) fn sleep(&self, total: Duration) -> Result<()> {
        let end = Instant::now() + total;
        loop {
            self.check()?;
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(());
            }
            std::thread::sleep(left.min(Duration::from_millis(15)));
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, Serialize)]
#[serde(rename_all = "camelCase", tag = "kind", content = "detail")]
pub enum HandsError {
    #[error("Cancelado.")]
    Cancelled,
    /// Holds the title of the window that runs as administrator.
    #[error("“{0}” está aberta como administrador. Abra o LowFly como administrador ou use essa janela você mesmo.")]
    Elevated(String),
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    Os(String),
}

impl HandsError {
    pub(crate) fn os(what: &str, error: impl std::fmt::Display) -> Self {
        Self::Os(format!("{what} ({error})"))
    }
}
