//! Shared streaming contracts. Each stream belongs to one generation.

use std::{collections::BTreeMap, fmt, sync::Arc, time::Duration};

use futures::{future::BoxFuture, stream::BoxStream};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::control::{CommandOrigin, Envelope, ExecutionMode, ResultMsg, Update};
use crate::desktop::{MouseButton, NormPoint, Observation, PointerState, Rect};

pub mod aggregate;
pub mod brain;
pub mod catalog;
pub mod decider;
pub mod exchange;
pub mod motor;
pub mod routing;
pub mod speech;
pub mod tts;
pub mod verify;
pub mod wire;

pub use catalog::{
    BrainPlan, Capabilities as RouteCapabilities, CapabilityRole, Catalog, CredentialRef,
    DecisionPlan, DisclosureTier, Endpoint, EnginePresetId, ExchangeKind, MotorPlan, ResolvedRoute,
    RoutePlan, SessionMeter, SpeechPlan, SpendReservation, Tariff, TtsPlan, UsageEvent, UsageSink,
    VerificationPlan, WireProtocol,
};
pub use decider::{
    AddressabilityVerdict, ConditionInput, ConditionVerdict, Decider, LocalDecider, NoopDecider,
    RerankInput, RerankVerdict, RiskEscalation, RiskInput, VerifyFramesInput,
};

pub type Input<T> = BoxStream<'static, T>;
pub type Output<T> = BoxStream<'static, Result<T, ModelError>>;

pub trait Speech: Send + Sync {
    fn open(&self, ctx: Ctx, pcm: Input<Pcm>) -> Output<SpeechEvent>;
}

pub trait Brain: Send + Sync {
    /// A routed provider sets the per-turn budget. Unbound brains use the owner's default.
    fn turn_timeout(&self) -> Option<Duration> {
        None
    }

    /// Called after streams drain on a true session change. A prompt epoch
    /// rotation does not retire the transcript or reset cumulative usage.
    fn retire_session<'a>(&'a self, _session_id: &'a str) -> BoxFuture<'a, ()> {
        Box::pin(std::future::ready(()))
    }

    /// Cumulative usage across completed requests, including retired prompt epochs.
    fn usage(&self) -> brain::Usage {
        brain::Usage::default()
    }

    fn open(&self, ctx: Ctx, input: Input<BrainInput>) -> Output<BrainEvent>;
}

pub trait Motor: Send + Sync {
    fn run(
        &self,
        ctx: Ctx,
        goal: MotorGoal,
        observations: Input<Observation>,
    ) -> Output<MotorEvent>;
}

pub trait Verify: Send + Sync {
    fn assess(&self, ctx: Ctx, check: Check) -> BoxFuture<'static, Result<Verdict, ModelError>>;
}

/// Reads the owner's cumulative cost immediately before a paid attempt.
#[derive(Clone)]
pub struct BudgetGuard(Arc<dyn Fn() -> bool + Send + Sync>);

impl BudgetGuard {
    pub fn new(check: impl Fn() -> bool + Send + Sync + 'static) -> Self {
        Self(Arc::new(check))
    }

    pub fn exceeded(&self) -> bool {
        (self.0)()
    }
}

impl fmt::Debug for BudgetGuard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("BudgetGuard")
    }
}

#[derive(Clone, Debug)]
pub struct Ctx {
    pub budget: Option<BudgetGuard>,
    pub memory: crate::config::MemoryConfig,
    pub execution_mode: ExecutionMode,
    /// Owner-stamped ingress metadata. Tool requests never inherit this authority.
    pub command_origin: Option<CommandOrigin>,
    pub session_id: String,
    pub generation_id: u64,
    pub deadline: Instant,
    pub cancellation_token: CancellationToken,
}

impl Ctx {
    fn check_budget(&self) -> Result<(), ModelError> {
        if self.budget.as_ref().is_some_and(BudgetGuard::exceeded) {
            return Err(ModelError::Unavailable(
                "Session spending limit reached".into(),
            ));
        }
        Ok(())
    }
}

/// A live stream can span multiple turns within a generation.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct TurnAuthority {
    pub session_id: String,
    pub generation_id: u64,
    pub turn_id: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ConnectionId(pub u64);

/// Provider call IDs can be reused on another socket or in a later turn.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct CallKey {
    pub connection_id: ConnectionId,
    pub turn: TurnAuthority,
    pub call_id: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct OutputId(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PlaybackKey {
    pub epoch: brain::history::EpochId,
    pub output_id: OutputId,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PlaybackPrecision {
    Confirmed,
    Estimated,
    #[default]
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct UtteranceId(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SpeechRevision(pub u64);

impl TurnAuthority {
    /// Turn IDs are local to the opened stream. The first turn is numbered one.
    pub fn first(ctx: &Ctx) -> Self {
        Self {
            session_id: ctx.session_id.clone(),
            generation_id: ctx.generation_id,
            turn_id: 1,
        }
    }

    pub(crate) fn advance(&mut self) {
        self.turn_id += 1;
    }
}

/// Signed mono samples. Capture uses 16 kHz and playback uses 24 kHz.
pub type Pcm = Vec<i16>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SpeechEvent {
    Audio(Pcm),
    EmergencyStop,
    Partial(String),
    Final(String),
    SpeechStarted,
    SpeechEnded,
}

// Bound only while opening one controlled microphone. Its raw stop cue must
// remain pollable even when the owner cannot advance the recognizer stream.
tokio::task_local! {
    pub(crate) static SPEECH_STOP: tokio::sync::mpsc::Sender<Result<SpeechEvent, ModelError>>;
}

#[derive(Clone, Debug)]
pub enum BrainInput {
    /// Owner requests a drain for a mode or memory change. The adapter may
    /// also initiate a drain itself when it reaches an image/context budget.
    FlushEpoch {
        rotation: brain::EpochRotation,
        replacement: Arc<crate::config::EpochSnapshot>,
    },
    /// Owner-side grant after BarrierReady. The adapter must recheck its
    /// socket, epoch and quiescence before swapping. New work revokes readiness.
    RotateEpoch(brain::EpochRotation),
    Text(String),
    Audio(Pcm),
    Observation {
        observation: Observation,
        scene_revision: u64,
    },
    ToolResult {
        command_id: String,
        result: ResultMsg,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub enum BrainEvent {
    EpochStarted {
        connection_id: ConnectionId,
        prompt_epoch: brain::history::EpochId,
    },
    /// The adapter has drained responses, pending calls/results, image encodes,
    /// cancellation and terminal usage. Re-offer if the owner is still busy.
    BarrierReady(brain::EpochRotation),
    /// The same observation can be uploaded on multiple connections. Tag the
    /// receipt with the epoch that sent it, even if a new one is already live.
    FrameDelivery {
        epoch: brain::PromptEpoch,
        delivery: crate::frame::FrameDelivery,
    },
    TextDelta(String),
    Audio(Pcm),
    Update {
        envelope: Envelope,
        update: Update,
    },
    ToolWithdrawn {
        command_id: String,
        turn_id: u64,
    },
    Interrupted,
    Finished,
}

/// A point is already grounded in the source observation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Target {
    Point(NormPoint),
    Query(String),
    Element {
        id: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label_hint: Option<String>,
    },
}

impl fmt::Display for Target {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Point(point) => write!(f, "{:.1}%, {:.1}%", point.x * 100.0, point.y * 100.0),
            Self::Query(query) => f.write_str(query),
            Self::Element { id, label_hint } => match label_hint.as_deref() {
                Some(label) if !label.trim().is_empty() => write!(f, "UI element #{id} ({label})"),
                _ => write!(f, "UI element #{id}"),
            },
        }
    }
}

/// Convert one observation's UIA tree into the numbered, visible interactive
/// elements shared by SoM prompts and control target resolution.
pub(crate) fn som_elements(observation: &Observation) -> Vec<crate::som::SomElement> {
    fn role(control_type: Option<i32>) -> &'static str {
        match control_type {
            Some(50000) => "button",
            Some(50001) => "calendar",
            Some(50002) => "checkbox",
            Some(50003) => "combobox",
            Some(50004) => "edit",
            Some(50005) => "link",
            Some(50007) => "list",
            Some(50008) => "listitem",
            Some(50009) => "menu",
            Some(50010) => "menubar",
            Some(50011) => "menuitem",
            Some(50013) => "radiobutton",
            Some(50014) => "scrollbar",
            Some(50015) => "slider",
            Some(50016) => "spinner",
            Some(50018) => "tab",
            Some(50019) => "tabitem",
            Some(50021) => "toolbar",
            Some(50023) => "tree",
            Some(50024) => "treeitem",
            Some(50028) => "datagrid",
            Some(50029) => "dataitem",
            Some(50031) => "splitbutton",
            Some(50035) => "headeritem",
            Some(50036) => "table",
            Some(50039) => "semanticzoom",
            Some(50040) => "appbar",
            Some(_) => "control",
            None => "unknown",
        }
    }

    fn interactive(control_type: Option<i32>) -> bool {
        matches!(
            control_type,
            Some(
                50000
                    | 50001
                    | 50002
                    | 50003
                    | 50004
                    | 50005
                    | 50007
                    | 50008
                    | 50009
                    | 50010
                    | 50011
                    | 50013
                    | 50014
                    | 50015
                    | 50016
                    | 50018
                    | 50019
                    | 50021
                    | 50023
                    | 50024
                    | 50028
                    | 50029
                    | 50031
                    | 50035
                    | 50036
                    | 50039
                    | 50040
            )
        )
    }

    fn visit(
        elements: &[crate::desktop::UiElement],
        ancestor_password: bool,
        output: &mut Vec<crate::som::SomElement>,
    ) {
        for element in elements {
            let password = ancestor_password || element.is_password == Some(true);
            if !password {
                if let Some(bounds) = element.bounds {
                    let name = element
                        .name
                        .as_deref()
                        .filter(|name| !name.trim().is_empty())
                        .or(element.automation_id.as_deref())
                        .unwrap_or_default()
                        .to_owned();
                    let role = role(element.control_type);
                    let uia_key = format!(
                        "{}:{}:{}:{}:{}:{}:{}:{}",
                        element.process_id.unwrap_or_default(),
                        element.automation_id.as_deref().unwrap_or_default(),
                        element.control_type.unwrap_or_default(),
                        bounds.x,
                        bounds.y,
                        bounds.width,
                        bounds.height,
                        name
                    );
                    output.push(crate::som::SomElement {
                        id: 0,
                        uia_key,
                        role: role.to_owned(),
                        name,
                        bounds,
                        interactive: interactive(element.control_type),
                        enabled: element.is_enabled != Some(false),
                        focused: false,
                        editable: (element.control_type == Some(50004)).then_some(true),
                    });
                }
                visit(&element.children, false, output);
            }
        }
    }

    let mut elements = Vec::new();
    visit(&observation.ui_elements, false, &mut elements);
    crate::som::filter_and_number(&elements, observation.bounds, None)
}

#[cfg(test)]
mod target_tests {
    use super::*;
    use crate::desktop::UiElement;

    #[test]
    fn element_targets_have_stable_serde_equality_and_display() {
        let target = Target::Element {
            id: 7,
            label_hint: Some("Delete item".into()),
        };
        assert_eq!(
            serde_json::from_value::<Target>(serde_json::to_value(&target).unwrap()).unwrap(),
            target
        );
        assert_eq!(target.to_string(), "UI element #7 (Delete item)");
        assert_eq!(
            serde_json::to_value(Target::Element {
                id: 1,
                label_hint: None,
            })
            .unwrap(),
            serde_json::json!({"element":{"id":1}})
        );
    }

    #[test]
    fn uia_elements_are_numbered_after_password_and_interaction_filters() {
        let bounds = Rect {
            x: -20,
            y: 10,
            width: 100,
            height: 80,
        };
        let observation = Observation {
            observation_id: 1,
            captured_at: Instant::now(),
            bounds,
            frame: Arc::new(image::RgbaImage::new(100, 80)),
            monitors: Vec::new(),
            active_window: None,
            pointer: None,
            ui_elements: vec![
                UiElement {
                    name: Some("Later".into()),
                    control_type: Some(50000),
                    bounds: Some(Rect {
                        x: 5,
                        y: 30,
                        width: 12,
                        height: 8,
                    }),
                    is_password: Some(false),
                    is_enabled: Some(true),
                    ..Default::default()
                },
                UiElement {
                    name: Some("Earlier".into()),
                    control_type: Some(50000),
                    bounds: Some(Rect {
                        x: 5,
                        y: 15,
                        width: 12,
                        height: 8,
                    }),
                    is_password: Some(false),
                    ..Default::default()
                },
                UiElement {
                    name: Some("Password secret".into()),
                    control_type: Some(50000),
                    bounds: Some(Rect {
                        x: 5,
                        y: 20,
                        width: 12,
                        height: 8,
                    }),
                    is_password: Some(true),
                    ..Default::default()
                },
                UiElement {
                    name: Some("Disabled".into()),
                    control_type: Some(50000),
                    bounds: Some(Rect {
                        x: 5,
                        y: 40,
                        width: 12,
                        height: 8,
                    }),
                    is_password: Some(false),
                    is_enabled: Some(false),
                    ..Default::default()
                },
                UiElement {
                    name: Some("Static text".into()),
                    control_type: Some(50020),
                    bounds: Some(Rect {
                        x: 5,
                        y: 50,
                        width: 12,
                        height: 8,
                    }),
                    is_password: Some(false),
                    is_enabled: Some(true),
                    ..Default::default()
                },
            ],
            redacted_regions: Vec::new(),
        };
        let elements = som_elements(&observation);
        assert_eq!(
            elements
                .iter()
                .map(|element| (element.id, element.name.as_str()))
                .collect::<Vec<_>>(),
            [(1, "Earlier"), (2, "Later")]
        );
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MotorGoal {
    Locate {
        query: Target,
    },
    Click {
        query: Target,
        button: MouseButton,
        count: u8,
    },
    Drag {
        from: Target,
        to: Target,
    },
    Scroll {
        target: Target,
        delta: i32,
    },
    Move {
        query: Target,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct TimedPointerState {
    /// Time since capture of the associated observation.
    pub offset: Duration,
    pub state: PointerState,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GroundingCandidate {
    pub label: String,
    pub point: NormPoint,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bounds: Option<Rect>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum MotorEvent {
    Target {
        observation_id: u64,
        point: NormPoint,
        bounds: Option<Rect>,
    },
    Candidates {
        observation_id: u64,
        candidates: Vec<GroundingCandidate>,
    },
    Samples {
        observation_id: u64,
        timed_pointer_states: Vec<TimedPointerState>,
    },
    Finished {
        status: MotorStatus,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MotorStatus {
    Completed,
    TargetNotFound,
    Cancelled,
}

#[derive(Clone, Debug)]
pub struct Check {
    pub target_roi: Option<Rect>,
    pub before: Observation,
    pub after: Observation,
    pub expected_effect: String,
    pub stop_condition: Option<String>,
    pub predicate: Option<OsPredicate>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OsPredicate {
    FocusChanged,
    WindowTitleContains(String),
    /// Local comparison only. Clipboard contents stay out of the visual request.
    ClipboardMatches {
        expected_digest: u64,
        actual_digest: u64,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Confirmed { reason: String },
    Contradicted { reason: String },
    Uncertain { reason: String },
}

#[derive(Debug, Error)]
pub enum ModelError {
    #[error("Invalid model configuration: {0}")]
    Config(String),
    #[error("{}", crate::ui_copy::ERR_MISSING_ENV.replacen("{}", .variable, 1).replacen("{}", .profile, 1))]
    MissingEnv { variable: String, profile: String },
    #[error("Model unavailable: {0}")]
    Unavailable(String),
    #[error("Model transport failed: {0}")]
    Transport(String),
    #[error("Invalid model response: {0}")]
    Protocol(String),
    #[error("Model deadline exceeded")]
    DeadlineExceeded,
    #[error("Model request cancelled")]
    Cancelled,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoutingConfig {
    pub routing: Routes,
    #[serde(default)]
    pub profiles: BTreeMap<String, ProfileConfig>,
    /// Optional local pixel-change check in virtual desktop coordinates.
    pub verify_roi: Option<Rect>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Routes {
    pub speech: String,
    pub brain: String,
    pub motor: String,
    pub verify: String,
}

/// Profiles name a credential source. Resolved key values stay in the adapter.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileConfig {
    pub cache: Option<crate::config::ProviderCacheConfig>,
    pub adapter: String,
    pub model: Option<String>,
    pub endpoint: Option<String>,
    pub api_key_env: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_sse: Option<bool>,
    pub thinking: Option<bool>,
    pub reasoning_effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vision_max_edge: Option<u32>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ModelCapabilities {
    pub speech_input: bool,
    pub brain_audio_input: bool,
    pub brain_audio_output: bool,
    pub brain_video: bool,
    pub continuous_motor: bool,
    pub visual_verification: bool,
}

#[derive(Clone)]
pub struct ModelBundle {
    pub speech: Arc<dyn Speech>,
    pub tts: Arc<dyn tts::Tts>,
    pub brain: Arc<dyn Brain>,
    pub decider: Arc<dyn Decider>,
    pub motor: Arc<dyn Motor>,
    pub verify: Arc<dyn Verify>,
    pub capabilities: ModelCapabilities,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routing_distinguishes_builtin_roles_and_named_profiles() {
        let config: RoutingConfig = toml::from_str(
            r#"
            [routing]
            speech = "disabled"
            brain = "gateway"
            motor = "direct"
            verify = "os"

            [profiles.gateway]
            adapter = "aggregate"
            endpoint = "https://router.example.com/v1"
            api_key_env = "DESKDIVE_ROUTER_KEY"
            "#,
        )
        .unwrap();

        let profile = &config.profiles[&config.routing.brain];
        assert_eq!(profile.adapter, "aggregate");
        assert_eq!(profile.api_key_env.as_deref(), Some("DESKDIVE_ROUTER_KEY"));
        assert_eq!(config.routing.motor, "direct");
    }

    #[test]
    fn profiles_reject_literal_keys() {
        let profile = "adapter = 'aggregate'\napi_key = 'literal'";
        assert!(toml::from_str::<ProfileConfig>(profile).is_err());
    }
}
