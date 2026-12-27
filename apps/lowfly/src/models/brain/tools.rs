//! Only complete function calls become control updates. No partial text or
//! provider-supplied sequence number can execute a desktop action.
use std::{sync::LazyLock, time::Duration};

use serde::Deserialize;
use serde_json::{Value, json};

use super::{BrainEvent, CoordSpace, Ctx, ModelError};
use crate::{
    control::{Action, ActionBlock, ControlError, ControlValidation, Envelope, Update},
    desktop::{MouseButton, NormPoint, Rect},
    models::Target,
    overlay::OverlayShape,
};

pub(in crate::models) const NAMES: &[&str] = &[
    "move",
    "click",
    "drag",
    "scroll",
    "key",
    "text",
    "inspect",
    "wait",
    "stop",
    "circle",
    "box",
    "arrow",
    "label",
    "annotate",
    "action_block",
    "clear",
    "semantic_action",
    "browser_tab",
    "close_window",
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::models) enum FinishOnSuccess {
    #[default]
    Never,
    OnExecuted,
    OnConfirmed,
}

impl FinishOnSuccess {
    fn for_tool(name: &str) -> Self {
        match name {
            "annotate" | "circle" | "box" | "arrow" | "label" | "clear" | "key" | "text"
            | "move" => Self::OnExecuted,
            "click" | "drag" | "scroll" => Self::OnConfirmed,
            "browser_tab" | "close_window" => Self::OnConfirmed,
            _ => Self::Never,
        }
    }
}

pub(in crate::models) fn declarations(motor: super::MotorMode) -> Vec<Value> {
    let coordinate = json!({"type":"number", "minimum":0, "maximum":1});
    let point = json!({
        "type":"object",
        "description":"Fraction of the screen from top left (0,0) to bottom right (1,1). Use [0,1] on each axis, never pixels or [0,1000].",
        "properties":{"x":coordinate,"y":coordinate},"required":["x","y"]
    });
    let string = json!({"type":"string"});
    let element_id = json!({
        "type":"integer",
        "minimum":1,
        "maximum":u32::MAX,
        "description":"Number shown in a Set-of-Mark badge on the current screenshot. Use only an ID listed in the current UI element context."
    });
    let guidance = match motor {
        super::MotorMode::Grounded => {
            r#"Provide an object with a short query naming only the visible control label (2-4 words, e.g. Issues tab, without surrounding landmarks). A grounding model locates the target. Use query only, never coordinates."#
        }
        super::MotorMode::Direct => {
            r#"Prefer an element_id from the current UI element list. Otherwise use {"point":{"x":0.75,"y":0.2}} with normalized screen coordinates for a clearly visible target."#
        }
        super::MotorMode::Unspecified => {
            r#"Choose exactly one. Prefer an element_id from the current UI element list. Use {"point":{"x":0.75,"y":0.2}} for clearly visible targets or {"query":"button label"} with a grounding model."#
        }
    };
    let target = if motor == super::MotorMode::Direct {
        json!({
            "type":"object",
            "description":format!("{guidance} Use exactly one target field. If the requested control is absent, obscured or ambiguous, explain that without acting. Never guess its position."),
            "properties":{"point":point,"element_id":element_id},
            "additionalProperties":false
        })
    } else if motor == super::MotorMode::Grounded {
        json!({
            "type":"object",
            "description":format!("{guidance} If the requested control is absent, obscured or ambiguous, explain that without acting. Never guess its position."),
            "properties":{"query":string}, "required":["query"], "additionalProperties":false
        })
    } else {
        json!({
            "type":"object",
            "description":format!("{guidance} Use exactly one target field. If the requested control is absent, obscured or ambiguous, explain that without acting. Never guess its position."),
            "properties":{"query":string,"point":point,"element_id":element_id},
            "additionalProperties":false
        })
    };
    let signed = json!({"type":"integer","minimum":i32::MIN,"maximum":i32::MAX});
    let size = json!({"type":"integer","minimum":1,"maximum":u32::MAX});
    let rect = json!({
        "type":"object",
        "properties":{
            "x":signed, "y":signed, "width":size, "height":size
        },
        "required":["x","y","width","height"]
    });
    let function = |name: &str, description: &str, properties: Value, required: &[&str]| {
        json!({"name":name,"description":description,"parameters":{
            "type":"object","properties":properties,"required":required
        }})
    };
    let drawing = |description: &str| {
        format!(
            "{description} Use at most one drawing tool call per turn. Use annotate for up to 16 shapes in one update."
        )
    };
    vec![
        function(
            "move",
            "Hover the pointer without clicking. Do not call move before click, drag, or scroll.",
            json!({"target":target}),
            &["target"],
        ),
        function(
            "click",
            "Move the pointer to a target and click it (defaults to one left click; no separate move call needed). After clicking, inspect the updated screenshot: if the requested change is now visible (even if verification reports uncertain), finish by replying briefly with no tool calls instead of clicking again.",
            json!({"target":target,
            "button":{"type":"string","enum":["left","middle","right"]},"count":{"type":"integer","minimum":1,"maximum":u8::MAX}}),
            &["target"],
        ),
        function(
            "drag",
            "Drag from one target to another. After acting, inspect the updated screenshot before repeating.",
            json!({"from":target,"to":target}),
            &["from", "to"],
        ),
        function(
            "scroll",
            "Scroll in whole mouse-wheel ticks. Positive scrolls up, negative scrolls down. Use 3 ticks for a small scroll or 8 for approximately one page. Use 1 to 20 ticks in either direction. Never use pixel distances. Inspect the updated screenshot before repeating.",
            json!({"target":target,"delta":{"type":"integer","minimum":-20,"maximum":20}}),
            &["target", "delta"],
        ),
        function(
            "key",
            r#"Press a key chord. Supply separate key names, e.g. ["Ctrl","L"]."#,
            json!({"chord":{"type":"array","items":string}}),
            &["chord"],
        ),
        function("text", "Type text", json!({"text":string}), &["text"]),
        function(
            "inspect",
            "Inspect the screen or target",
            json!({"target":target}),
            &[],
        ),
        function(
            "wait",
            "Wait for a whole number of milliseconds",
            json!({"ms":{"type":"integer","minimum":0}}),
            &["ms"],
        ),
        function(
            "stop",
            "Shut down and exit the LowFly assistant session immediately. Never call stop to complete a normal user request; finish by responding to the user with no tool calls instead.",
            json!({}),
            &[],
        ),
        function(
            "circle",
            &drawing("Draw a circle at a point in [0,1] with radius_px > 0."),
            json!({"center":point,"radius_px":{"type":"number","description":"Radius in pixels, greater than zero."}}),
            &["center", "radius_px"],
        ),
        function(
            "box",
            &drawing("Outline a rectangle in desktop pixels."),
            json!({"bounds":rect}),
            &["bounds"],
        ),
        function(
            "arrow",
            &drawing("Draw an arrow between points in [0,1]."),
            json!({"from":point,"to":point}),
            &["from", "to"],
        ),
        function(
            "label",
            &drawing("Place a text label at a point in [0,1]."),
            json!({"at":point,"text":string}),
            &["at", "text"],
        ),
        function(
            "annotate",
            "Draw up to 16 shapes in one update. Use at most one drawing tool call per turn. Points use [0,1], boxes use desktop pixels, and radius_px > 0.",
            json!({"shapes":{
                "type":"array",
                "description":"1 to 16 overlay shapes; each item supplies one of circle, box, arrow, or label.",
                "items":{"type":"object","properties":{
                    "circle":{"type":"object","properties":{
                        "center":point,"radius_px":{"type":"number"}
                    },"required":["center","radius_px"]},
                    "box":{"type":"object","properties":{"bounds":rect},"required":["bounds"]},
                    "arrow":{"type":"object","properties":{"from":point,"to":point},"required":["from","to"]},
                    "label":{"type":"object","properties":{"at":point,"text":string},"required":["at","text"]}
                }}
            }}),
            &["shapes"],
        ),
        function(
            "action_block",
            "When blocks are enabled, propose 1 to 3 sequential steps. Use exactly one action per item. A review stops the sequence.",
            json!({"steps":{"type":"array","minItems":1,"maxItems":ActionBlock::MAX_STEPS,
                "items":{"type":"object","additionalProperties":false,"properties":{
                    "move":{"type":"object","properties":{"target":target},"required":["target"]},
                    "click":{"type":"object","properties":{"target":target,
                        "button":{"type":"string","enum":["left","middle","right"]},
                        "count":{"type":"integer","minimum":1,"maximum":255}},
                        "required":["target"]},
                    "type_text":{"type":"object","properties":{"text":string},"required":["text"]},
                    "press_key":{"type":"object","properties":{"chord":{"type":"array","items":string,"minItems":1}},"required":["chord"]},
                    "scroll":{"type":"object","properties":{"target":target,"delta":{"type":"integer","minimum":-20,"maximum":20}},"required":["target","delta"]},
                    "wait":{"type":"object","properties":{"ms":{"type":"integer","minimum":0}},"required":["ms"]}
                }}
            }}),
            &["steps"],
        ),
        function("clear", &drawing("Clear the annotations."), json!({}), &[]),
        function(
            "browser_tab",
            "Control a browser tab directly. Use next or previous to switch tabs, close to close the current tab (or the numbered index), new to open a tab, and select with index 1 through 8. Optionally name the browser window.",
            json!({
                "action":{"type":"string","enum":["next","previous","close","new","select"]},
                "index":{"type":"integer","minimum":1,"maximum":8},
                "window":{"type":"string","description":"Optional browser window title, app name or exact window ID."}
            }),
            &["action"],
        ),
        function(
            "close_window",
            "Close one visible window selected by app name, window title or exact window ID. Use active for the current window. If multiple windows match, choose an exact title or ID.",
            json!({
                "target":{"type":"string","description":"App name, window title, exact window ID, or active for the current window."},
                "expected_effect":{"type":"string","description":"Optional description of the expected result."}
            }),
            &["target"],
        ),
        function(
            "semantic_action",
            "Request a native action such as focus_window, launch_app, open_url, clipboard_paste, close_window, close_tab, switch_tab, new_tab or browser_tab. Use close_window for a specific window and browser_tab for browser tab control.",
            json!({
                "intent":string,
                "target":{"type":"string","description":"Plain text such as a window title, application name, URL or paste content."},
                "expected_effect":{"type":"string","description":"Describe the expected change for verification."}
            }),
            &["intent", "target", "expected_effect"],
        ),
    ]
}

pub(in crate::models) fn normalize_coordinate_value(
    value: &mut Value,
    inferred: CoordSpace,
    sent_size: Option<(u32, u32)>,
    canonicalize_shorthands: bool,
) {
    fn is_flat_point(value: &Value) -> bool {
        value.as_object().is_some_and(|fields| {
            fields.len() == 2
                && fields.get("x").and_then(Value::as_f64).is_some()
                && fields.get("y").and_then(Value::as_f64).is_some()
        })
    }

    fn normalize_point(value: &mut Value, inferred: CoordSpace, sent_size: Option<(u32, u32)>) {
        let Some(point) = value.as_object_mut() else {
            return;
        };
        let (Some(x), Some(y)) = (
            point.get("x").and_then(Value::as_f64),
            point.get("y").and_then(Value::as_f64),
        ) else {
            return;
        };
        if let Some((x, y)) = CoordSpace::Auto.normalize(x, y, sent_size, inferred) {
            point.insert("x".into(), json!(x));
            point.insert("y".into(), json!(y));
        }
    }

    fn visit(
        value: &mut Value,
        inferred: CoordSpace,
        sent_size: Option<(u32, u32)>,
        canonicalize_shorthands: bool,
        action_args: bool,
    ) {
        match value {
            Value::Object(fields) => {
                if canonicalize_shorthands
                    && action_args
                    && !fields.contains_key("target")
                    && fields.get("point").is_some_and(is_flat_point)
                {
                    let point = fields.remove("point").expect("checked point field");
                    fields.insert("target".into(), json!({"point":point}));
                }

                for key in ["target", "from", "to"] {
                    if !fields.get(key).is_some_and(is_flat_point) {
                        continue;
                    }
                    if let Some(point) = fields.get_mut(key) {
                        normalize_point(point, inferred, sent_size);
                    }
                    if canonicalize_shorthands {
                        let point = fields.remove(key).expect("checked shorthand field");
                        fields.insert(key.into(), json!({"point":point}));
                    }
                }

                for key in ["point", "center", "at"] {
                    if let Some(point) = fields.get_mut(key) {
                        normalize_point(point, inferred, sent_size);
                    }
                }
                for (key, child) in fields {
                    let action_args = matches!(
                        key.as_str(),
                        "click" | "inspect" | "move" | "observe" | "scroll"
                    );
                    visit(
                        child,
                        inferred,
                        sent_size,
                        canonicalize_shorthands,
                        action_args,
                    );
                }
            }
            Value::Array(items) => {
                for child in items {
                    visit(child, inferred, sent_size, canonicalize_shorthands, false);
                }
            }
            _ => {}
        }
    }

    visit(value, inferred, sent_size, canonicalize_shorthands, true);
}

pub(in crate::models) fn normalize_coordinate_arguments(
    arguments: &str,
    inferred: CoordSpace,
    sent_size: Option<(u32, u32)>,
) -> String {
    let Ok(mut value) = serde_json::from_str::<Value>(arguments) else {
        return arguments.to_owned();
    };
    let canonicalize_shorthands = matches!(inferred, CoordSpace::Norm1000 | CoordSpace::SentPixels);
    normalize_coordinate_value(&mut value, inferred, sent_size, canonicalize_shorthands);
    value.to_string()
}

pub(in crate::models) fn allow_finish_on_success(tools: &mut [Value]) {
    for tool in tools {
        if FinishOnSuccess::for_tool(tool["name"].as_str().unwrap_or_default())
            != FinishOnSuccess::Never
        {
            tool["parameters"]["properties"]["finish_on_success"] = json!({
                "type":"boolean",
                "description":"Set true when this single action completes the user's request and no further step or written answer is needed."
            });
        }
    }
}

// Gemini's Schema protobuf rejects additionalProperties.
pub(in crate::models) fn strip_additional_properties(value: &mut Value) {
    match value {
        Value::Object(map) => {
            map.remove("additionalProperties");
            for child in map.values_mut() {
                strip_additional_properties(child);
            }
        }
        Value::Array(items) => {
            for item in items {
                strip_additional_properties(item);
            }
        }
        _ => {}
    }
}

const TARGET_ERROR: &str = r#"TARGET_MODE_MISMATCH: Use query only, e.g. {"query":"Save"}, or a current UI element ID, e.g. {"element_id":2}, for each target or drag endpoint. Omit coordinates."#;
const DIRECT_TARGET_ERROR: &str = r#"TARGET_MODE_MISMATCH: Direct mode requires a current UI element_id or a normalized point such as {"point":{"x":0.5,"y":0.5}}."#;

const TARGET_MODE_MISMATCH: &str = "TARGET_MODE_MISMATCH";

pub(in crate::models) struct ToolError {
    pub error: ModelError,
    code: &'static str,
}

impl ToolError {
    pub(in crate::models) fn is_target_mismatch(&self) -> bool {
        self.code == TARGET_MODE_MISMATCH
    }
}

impl From<ModelError> for ToolError {
    fn from(error: ModelError) -> Self {
        Self {
            error,
            code: "INVALID_TOOL_ARGUMENTS",
        }
    }
}

pub(in crate::models) fn feedback<T>(result: &Result<T, ToolError>) -> Value {
    match result {
        Err(failure) => {
            json!({"status":"failed","code":failure.code,"error":failure.error.to_string()})
        }
        Ok(_) => {
            json!({"status":"skipped","error":"Skipped due to another invalid call. Retry the corrected batch."})
        }
    }
}

pub(in crate::models) struct RejectedBatch {
    pub error: ModelError,
    pub responses: Vec<Value>,
}

/// Stage all calls in provider order. Even skipped siblings need a tool result.
pub(in crate::models) fn batch<'a>(
    motor: super::MotorMode,
    calls: impl Iterator<Item = &'a super::chat::Call>,
    chat: bool,
) -> Result<(Vec<Update>, FinishOnSuccess), RejectedBatch> {
    let results: Vec<_> = calls
        .map(|call| checked(motor, &call.name, call.args()?, chat))
        .collect();
    let mut finish = FinishOnSuccess::Never;
    let mut updates = Vec::with_capacity(results.len());
    if let Some(index) = results.iter().position(Result::is_err) {
        let responses = results.iter().map(feedback).collect();
        let mut results = results;
        let failure = results.swap_remove(index).unwrap_err();
        return Err(RejectedBatch {
            error: failure.error,
            responses,
        });
    }
    if let [Ok((_, rule))] = results.as_slice() {
        finish = *rule;
    }
    updates.extend(results.into_iter().flatten().map(|(update, _)| update));
    Ok((updates, finish))
}

fn serialized_coordinates(text: &str) -> bool {
    serde_json::from_str::<Value>(text.trim()).is_ok_and(|v| {
        v.as_object().is_some_and(|o| {
            o.contains_key("bounds")
                || o.contains_key("point")
                || o.contains_key("x")
                || o.contains_key("y")
        })
    })
}

fn valid_query_str(text: &str) -> bool {
    let trimmed = text.trim();
    let query = trimmed
        .get(..6)
        .filter(|prefix| prefix.eq_ignore_ascii_case("query:"))
        .map_or(trimmed, |prefix| {
            let _ = prefix;
            trimmed[6..].trim()
        });
    !query.is_empty() && !serialized_coordinates(query) && !coordinate_pair(query)
}

fn query_only(value: &Value) -> bool {
    value.as_str().is_some_and(valid_query_str)
        || (value.as_object().is_some_and(|o| o.len() == 1)
            && value["query"].as_str().is_some_and(valid_query_str))
}

fn element_only(value: &Value) -> bool {
    value.as_object().is_some_and(|fields| {
        fields.len() == 1
            && fields.get("element_id").is_some_and(|id| {
                integer::<u32>(id, "element_id must be a positive 32-bit unsigned integer")
                    .is_ok_and(|id| id > 0)
            })
    })
}

fn grounded_target(value: &Value) -> bool {
    query_only(value) || element_only(value)
}

fn descriptive_query(value: &Value) -> bool {
    let query = value.as_str().or_else(|| {
        value
            .as_object()
            .filter(|fields| fields.len() == 1)
            .and_then(|_| value["query"].as_str())
    });
    query.is_some_and(|query| !crate::models::motor::is_explicit_query(query))
}

fn check_block_mode(motor: super::MotorMode, steps: &Value) -> Result<(), ToolError> {
    let Some(steps) = steps.as_array() else {
        return Ok(());
    };
    for step in steps {
        for name in ["move", "click", "scroll"] {
            if let Some(args) = step.get(name) {
                check_mode(motor, name, args)?;
            }
        }
    }
    Ok(())
}

impl ActionBlock {
    /// Experimental opt-in decoder. Never run this on streamed text fragments.
    /// Each argument is a JSON string. Separate complete steps with semicolons.
    pub fn parse_terse(line: &str, motor: super::MotorMode) -> Result<Self, ModelError> {
        let syntax = || invalid("Expected a complete click, type or key proposal");
        if line.contains(['\r', '\n']) {
            return Err(syntax());
        }
        let mut rest = line.trim();
        let mut steps = Vec::new();
        loop {
            if steps.len() == Self::MAX_STEPS {
                return Err(invalid("Expected 1 to 3 steps"));
            }
            let (verb, arg) = rest.split_once(' ').ok_or_else(syntax)?;
            let (field, raw) = arg.trim_start().split_once('=').ok_or_else(syntax)?;
            let grounded = verb == "click" && motor == super::MotorMode::Grounded;
            if grounded
                && (matches!(field, "x" | "y" | "point" | "bounds")
                    || raw.starts_with(['{', '['])
                    || coordinate_pair(raw))
            {
                return Err(invalid(TARGET_ERROR));
            }
            let mut values = serde_json::Deserializer::from_str(raw).into_iter::<String>();
            let value = values.next().and_then(Result::ok).ok_or_else(syntax)?;
            let step = match (verb, field) {
                ("click", "target") => {
                    json!({"click":{"target":{"query":value},"button":"left","count":1}})
                }
                ("type", "text") => json!({"type_text":{"text":value}}),
                ("key", "name") => {
                    json!({"press_key":{"chord":value.split('+').map(str::trim).collect::<Vec<_>>()}})
                }
                _ => return Err(syntax()),
            };
            steps.push(step);
            rest = raw[values.byte_offset()..].trim_start();
            if rest.is_empty() {
                break;
            }
            rest = rest.strip_prefix(';').ok_or_else(syntax)?.trim_start();
        }
        let (Update::Block(block), _) =
            checked(motor, "action_block", json!({"steps":steps}), false)
                .map_err(|failure| failure.error)?
        else {
            unreachable!()
        };
        Ok(block)
    }
}

fn coordinate_pair(query: &str) -> bool {
    let mut parts = query
        .trim_matches([' ', '(', ')', '[', ']'])
        .split([',', ' '])
        .filter(|v| !v.is_empty());
    (0..2).all(|_| parts.next().is_some_and(|v| v.parse::<f64>().is_ok())) && parts.next().is_none()
}

fn check_mode(motor: super::MotorMode, name: &str, args: &Value) -> Result<(), ToolError> {
    if motor == super::MotorMode::Grounded {
        let valid = match name {
            "action_block" => {
                check_block_mode(motor, &args["steps"])?;
                true
            }
            "semantic_action" => !args["target"].as_str().is_some_and(serialized_coordinates),
            "drag" => {
                query_only(&args["from"])
                    && query_only(&args["to"])
                    && args.get("point").is_none()
                    && args.get("bounds").is_none()
                    && args.get("target").is_none()
            }
            "click" | "move" | "scroll" | "inspect" => {
                (name == "inspect" && args.is_object() && args["target"].is_null()
                    || grounded_target(&args["target"]))
                    && ["point", "bounds", "from", "to"]
                        .iter()
                        .all(|key| args.get(key).is_none())
            }
            _ => true,
        };
        if !valid {
            return Err(ToolError {
                error: invalid(TARGET_ERROR),
                code: TARGET_MODE_MISMATCH,
            });
        }
    } else if motor == super::MotorMode::Direct {
        let has_descriptive_query = match name {
            "action_block" => {
                check_block_mode(motor, &args["steps"])?;
                false
            }
            "drag" => descriptive_query(&args["from"]) || descriptive_query(&args["to"]),
            "click" | "move" | "scroll" | "inspect" => descriptive_query(&args["target"]),
            _ => false,
        };
        if has_descriptive_query {
            return Err(ToolError {
                error: invalid(DIRECT_TARGET_ERROR),
                code: TARGET_MODE_MISMATCH,
            });
        }
    }
    Ok(())
}

fn check_fields(name: &str, args: &Value, chat: bool) -> Result<(), ModelError> {
    // Top-level keys do not vary with motor mode.
    static SCHEMAS: LazyLock<Vec<Value>> =
        LazyLock::new(|| declarations(super::MotorMode::Unspecified));
    let schema = SCHEMAS
        .iter()
        .find(|tool| tool["name"] == name)
        .ok_or_else(|| invalid("Unknown desktop tool"))?;
    if args.as_object().is_some_and(|args| {
        args.keys().any(|key| {
            !(chat && key == "finish_on_success")
                && schema["parameters"]["properties"].get(key).is_none()
        })
    }) {
        return Err(invalid(
            "Unexpected tool argument. Use only declared fields.",
        ));
    }
    Ok(())
}

/// A typed gateway action is externally tagged. Check the original fields
/// before serde can discard an extra coordinate next to a valid target.
pub(in crate::models) fn gateway_update(
    motor: super::MotorMode,
    value: Value,
) -> Result<Update, ToolError> {
    if let Some(steps) = value.get("block") {
        check_block_mode(motor, steps)?;
    }
    if let Some(args) = value.get("semantic_action") {
        check_mode(motor, "semantic_action", args)?;
    }
    if let Some(action) = value["ready"].as_object() {
        for (name, args) in action {
            check_mode(motor, name, args)?;
            // Typed text and wait carry a string and a Duration, respectively.
            if !matches!(name.as_str(), "text" | "wait") {
                check_fields(name, args, false)?;
            }
        }
    }
    validated(serde_json::from_value(value).map_err(|_| super::transport::invalid_response())?)
        .map_err(Into::into)
}

/// Check the raw object before the permissive legacy target parser can discard fields.
pub(in crate::models) fn checked(
    motor: super::MotorMode,
    name: &str,
    args: Value,
    chat: bool,
) -> Result<(Update, FinishOnSuccess), ToolError> {
    let validate = || -> Result<_, ToolError> {
        check_mode(motor, name, &args)?;
        let finish = match args.get("finish_on_success") {
            None | Some(Value::Null | Value::Bool(false)) => FinishOnSuccess::Never,
            Some(Value::Bool(true)) => FinishOnSuccess::for_tool(name),
            Some(_) => return Err(invalid("finish_on_success must be a boolean").into()),
        };
        let update = parse(motor, name, &args).and_then(validated)?;
        check_fields(name, &args, chat)?;
        Ok((update, finish))
    };
    validate().inspect_err(|failure| warn_rejected(name, &args, &failure.error))
}

// Only declared field names and numbers in numeric fields are safe to show.
// The schema also bounds recursion and output size regardless of the payload.
fn sanitized(args: &Value, schema: &Value) -> Value {
    match args {
        Value::Object(fields) => {
            let mut summary = serde_json::Map::new();
            if let Some(properties) = schema["properties"].as_object() {
                for (key, property) in properties {
                    if let Some(value) = fields.get(key) {
                        summary.insert(key.clone(), sanitized(value, property));
                    }
                }
            }
            if fields.len() > summary.len() {
                summary.insert("extra_fields".into(), json!(fields.len() - summary.len()));
            }
            Value::Object(summary)
        }
        Value::Number(_) if matches!(schema["type"].as_str(), Some("number" | "integer")) => {
            args.clone()
        }
        Value::Number(_) => json!("<number>"),
        Value::String(_) => json!("<string>"),
        Value::Array(items) => json!({"items":items.len()}),
        Value::Bool(_) | Value::Null => args.clone(),
    }
}

pub(in crate::models) fn warn_rejected(name: &str, args: &Value, error: &ModelError) {
    let tool = declarations(super::MotorMode::Unspecified)
        .into_iter()
        .find(|tool| tool["name"] == name)
        .unwrap_or_default();
    tracing::warn!(
        tool = tool["name"].as_str().unwrap_or("<unknown>"),
        reason = %error,
        args = %sanitized(args, &tool["parameters"]),
        "Rejected desktop tool call"
    );
}

#[cfg(test)]
pub(in crate::models) fn update(name: &str, args: Value) -> Result<Update, ModelError> {
    checked(super::MotorMode::Unspecified, name, args, false)
        .map(|(update, _)| update)
        .map_err(|failure| failure.error)
}

fn invalid(message: impl Into<String>) -> ModelError {
    ModelError::Protocol(message.into())
}

// Live can encode an integer as 1.0. Never round fractional values or
// saturate a conversion. Keep native JSON integers at their full precision.
fn integer<T: TryFrom<i128>>(value: &Value, expected: &str) -> Result<T, ModelError> {
    value
        .as_number()
        .and_then(|n| {
            n.as_i128().or_else(|| {
                let f = n.as_f64()?;
                (f.fract() == 0.0 && f.abs() < (1u64 << 53) as f64).then_some(f as i128)
            })
        })
        .and_then(|n| T::try_from(n).ok())
        .ok_or_else(|| invalid(expected))
}

fn point(value: &Value, field: &str) -> Result<NormPoint, ModelError> {
    let value = value
        .get("point")
        .filter(|point| point.is_object())
        .unwrap_or(value);
    let axis = |key: &str| {
        value[key]
            .as_f64()
            .ok_or_else(|| invalid(format!("{field}.{key} must be a number in [0,1]")))
    };
    Ok(NormPoint {
        x: axis("x")?,
        y: axis("y")?,
    })
}

fn rect(value: &Value, field: &str) -> Result<Rect, ModelError> {
    Ok(Rect {
        x: integer(
            &value["x"],
            &format!("{field}.x must be a signed 32-bit pixel coordinate"),
        )?,
        y: integer(
            &value["y"],
            &format!("{field}.y must be a signed 32-bit pixel coordinate"),
        )?,
        width: integer(
            &value["width"],
            &format!("{field}.width must be a positive 32-bit integer in pixels"),
        )?,
        height: integer(
            &value["height"],
            &format!("{field}.height must be a positive 32-bit integer in pixels"),
        )?,
    })
}

fn overlay_shape(value: &Value, index: usize) -> Result<OverlayShape, ModelError> {
    let prefix = format!("shapes[{index}]");
    let Some(entries) = value.as_object().filter(|entries| entries.len() == 1) else {
        return Err(invalid(format!(
            "{prefix} must be an object specifying exactly one of circle, box, arrow or label"
        )));
    };
    let (kind, body) = entries.iter().next().expect("checked len == 1");
    let kind = match kind.as_str() {
        "circle" | "box" | "arrow" | "label" => kind.as_str(),
        _ => {
            return Err(invalid(format!(
                "{prefix} must specify one of circle, box, arrow or label"
            )));
        }
    };
    if !body.is_object() {
        return Err(invalid(format!("{prefix}.{kind} must be a JSON object")));
    }
    match kind {
        "circle" => Ok(OverlayShape::Circle {
            center: point(&body["center"], &format!("{prefix}.circle.center"))?,
            radius_px: body["radius_px"].as_f64().ok_or_else(|| {
                invalid(format!(
                    "{prefix}.circle.radius_px must be a positive number in pixels"
                ))
            })?,
        }),
        "box" => Ok(OverlayShape::Box {
            bounds: rect(&body["bounds"], &format!("{prefix}.box.bounds"))?,
        }),
        "arrow" => Ok(OverlayShape::Arrow {
            from: point(&body["from"], &format!("{prefix}.arrow.from"))?,
            to: point(&body["to"], &format!("{prefix}.arrow.to"))?,
        }),
        "label" => Ok(OverlayShape::Label {
            at: point(&body["at"], &format!("{prefix}.label.at"))?,
            text: body["text"]
                .as_str()
                .map(String::from)
                .ok_or_else(|| invalid(format!("{prefix}.label.text must be a string")))?,
        }),
        _ => Err(invalid(format!(
            "{prefix} must specify one of circle, box, arrow or label"
        ))),
    }
}

fn target(value: &Value, field: &str, motor: super::MotorMode) -> Result<Target, ModelError> {
    if let Some(query) = value.as_str() {
        let trimmed = query.trim();
        let stripped = trimmed
            .get(..6)
            .filter(|prefix| prefix.eq_ignore_ascii_case("query:"))
            .map(|_| trimmed[6..].trim())
            .filter(|rest| !rest.is_empty());
        return Ok(Target::Query(stripped.unwrap_or(query).into()));
    }
    if let Some(fields) = value.as_object().filter(|fields| fields.len() == 1) {
        if let Some(query) = fields.get("query").and_then(Value::as_str) {
            return Ok(Target::Query(query.into()));
        }
        if let Some(p) = fields.get("point") {
            return point(p, &format!("{field}.point")).map(Target::Point);
        }
        if let Some(raw_id) = fields.get("element_id") {
            let id = integer::<u32>(
                raw_id,
                &format!("{field}.element_id must be a positive 32-bit unsigned integer"),
            )?;
            if id == 0 {
                return Err(invalid(format!(
                    "{field}.element_id must be a positive 32-bit unsigned integer"
                )));
            }
            return Ok(Target::Element {
                id,
                label_hint: None,
            });
        }
    }
    let expected = if motor == super::MotorMode::Direct {
        format!(
            r#"{field} must contain exactly one of {{"element_id":2}} or {{"point":{{"x":0.5,"y":0.5}}}} with normalized coordinates in [0,1]"#
        )
    } else {
        format!(
            r#"{field} must contain exactly one of {{"query":"label"}}, {{"element_id":2}}, or {{"point":{{"x":0.5,"y":0.5}}}} with coordinates in [0,1]"#
        )
    };
    Err(invalid(expected))
}

fn parse(motor: super::MotorMode, name: &str, args: &Value) -> Result<Update, ModelError> {
    if !args.is_object() {
        return Err(invalid("Tool arguments must be a JSON object"));
    }
    let string = |key: &str| {
        args[key]
            .as_str()
            .map(String::from)
            .ok_or_else(|| invalid(format!("{key} must be a string")))
    };
    let action = match name {
        "action_block" => {
            let mut steps = args["steps"].clone();
            if let Some(items) = steps.as_array_mut() {
                for item in items {
                    let Some(map) = item.as_object_mut() else {
                        continue;
                    };
                    for variant in ["move", "click", "scroll"] {
                        if let Some(body) = map.get_mut(variant).and_then(Value::as_object_mut)
                            && let Some(raw) = body.get("target")
                            && raw.is_string()
                            && let Ok(Target::Query(q)) = target(raw, "target", motor)
                        {
                            body.insert("target".into(), json!({"query": q}));
                        }
                    }
                }
            }
            return serde_json::from_value(steps)
                .map(Update::Block)
                .map_err(|_| invalid("Expected 1 to 3 complete action steps"));
        }
        "annotate" => {
            let shapes = match args.get("shapes") {
                Some(Value::Array(shapes)) if !shapes.is_empty() && shapes.len() <= 16 => shapes,
                _ => {
                    return Err(invalid(
                        "shapes must contain a non-empty array of 1 to 16 overlay shapes",
                    ));
                }
            };
            let changes = shapes
                .iter()
                .enumerate()
                .map(|(i, shape)| overlay_shape(shape, i))
                .collect::<Result<Vec<_>, _>>()?;
            return Ok(Update::SceneDelta {
                base_revision: 0,
                changes,
            });
        }
        "semantic_action" => {
            return Ok(Update::SemanticAction {
                intent: string("intent")?,
                target: string("target")?,
                expected_effect: string("expected_effect")?,
            });
        }
        "browser_tab" => {
            let action = string("action")?;
            if !matches!(
                action.as_str(),
                "next" | "previous" | "close" | "new" | "select"
            ) {
                return Err(invalid(
                    "action must be next, previous, close, new or select",
                ));
            }
            let index = match args.get("index") {
                None | Some(Value::Null) => None,
                Some(value) => {
                    let index: u8 = integer(value, "index must be an integer in [1,8]")?;
                    if !(1..=8).contains(&index) {
                        return Err(invalid("index must be an integer in [1,8]"));
                    }
                    Some(index)
                }
            };
            if action == "select" && index.is_none() {
                return Err(invalid("index is required when action is select"));
            }
            if index.is_some() && !matches!(action.as_str(), "select" | "close") {
                return Err(invalid("index is only supported for select or close"));
            }
            let window = match args.get("window") {
                None | Some(Value::Null) => None,
                Some(Value::String(window)) if !window.trim().is_empty() => Some(window.clone()),
                _ => return Err(invalid("window must be a nonblank string")),
            };
            let target = json!({"action":action,"index":index,"window":window}).to_string();
            return Ok(Update::SemanticAction {
                intent: "browser_tab".into(),
                target,
                expected_effect: format!("Browser tab {action}"),
            });
        }
        "close_window" => {
            return Ok(Update::SemanticAction {
                intent: "close_window".into(),
                target: string("target")?,
                expected_effect: match args.get("expected_effect") {
                    None => "Close the selected window".into(),
                    Some(Value::String(effect)) if !effect.trim().is_empty() => effect.clone(),
                    _ => return Err(invalid("expected_effect must be a nonblank string")),
                },
            });
        }
        "text" => Action::Text(string("text")?),
        "wait" => Action::Wait(Duration::from_millis(integer(
            &args["ms"],
            "ms must be a nonnegative integer in milliseconds",
        )?)),
        "stop" => Action::Stop,
        "clear" => Action::Clear,
        "move" => Action::Move {
            target: target(&args["target"], "target", motor)?,
        },
        "click" => Action::Click {
            target: target(&args["target"], "target", motor)?,
            button: match args.get("button") {
                None | Some(Value::Null) => MouseButton::Left,
                Some(value) => match value.as_str() {
                    Some("left") => MouseButton::Left,
                    Some("middle") => MouseButton::Middle,
                    Some("right") => MouseButton::Right,
                    _ => return Err(invalid("button must be left, middle or right")),
                },
            },
            count: match args.get("count") {
                None | Some(Value::Null) => 1,
                Some(n) => integer(n, "count must be an integer in [1,255]")?,
            },
        },
        "drag" => Action::Drag {
            from: target(&args["from"], "from", motor)?,
            to: target(&args["to"], "to", motor)?,
        },
        "scroll" => Action::Scroll {
            target: target(&args["target"], "target", motor)?,
            delta: integer(&args["delta"], "delta must be a signed 32-bit integer")?,
        },
        "key" => Action::Key {
            chord: Vec::<String>::deserialize(&args["chord"]).map_err(|_| {
                invalid(r#"chord must be an array of key names, e.g. ["Ctrl","L"]"#)
            })?,
        },
        "inspect" => Action::Inspect {
            target: args
                .get("target")
                .filter(|v| !v.is_null())
                .map(|v| target(v, "target", motor))
                .transpose()?,
        },
        "circle" => Action::Circle {
            center: point(&args["center"], "center")?,
            radius_px: args["radius_px"]
                .as_f64()
                .ok_or_else(|| invalid("radius_px must be a positive number in pixels"))?,
        },
        "box" => Action::Box {
            bounds: rect(&args["bounds"], "bounds")?,
        },
        "arrow" => Action::Arrow {
            from: point(&args["from"], "from")?,
            to: point(&args["to"], "to")?,
        },
        "label" => Action::Label {
            at: point(&args["at"], "at")?,
            text: string("text")?,
        },
        _ => {
            return Err(invalid(
                "Unknown desktop tool. Use a declared function name.",
            ));
        }
    };
    Ok(Update::Ready(action))
}

pub fn valid_point(p: NormPoint) -> bool {
    (0.0..=1.0).contains(&p.x) && (0.0..=1.0).contains(&p.y)
}

fn validated(update: Update) -> Result<Update, ModelError> {
    ControlValidation::update(&update).map_err(|error| match error {
        ControlError::InvalidRequest(reason) => invalid(reason),
        other => invalid(other.to_string()),
    })?;
    Ok(update)
}

#[derive(Default, Clone, Copy)]
pub(in crate::models) struct Scene {
    pub observation_id: Option<u64>,
    pub revision: u64,
}

impl Scene {
    pub fn event(
        self,
        ctx: &Ctx,
        seq: &mut u64,
        command_id: String,
        mut update: Update,
    ) -> BrainEvent {
        *seq += 1;
        if let Update::SceneDelta { base_revision, .. } = &mut update {
            *base_revision = self.revision;
        }
        BrainEvent::Update {
            envelope: Envelope {
                session_id: ctx.session_id.clone(),
                generation_id: ctx.generation_id,
                seq: *seq,
                command_id,
                observation_id: self.observation_id,
                scene_revision: self.revision,
            },
            update,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_and_window_controls_are_first_class_checked_tools() {
        let (update, finish) = checked(
            super::super::MotorMode::Unspecified,
            "browser_tab",
            json!({"action":"close","index":3,"window":"Opera","finish_on_success":true}),
            true,
        )
        .unwrap_or_else(|failure| panic!("{}", failure.error));
        assert_eq!(finish, FinishOnSuccess::OnConfirmed);
        let Update::SemanticAction {
            intent,
            target,
            expected_effect,
        } = update
        else {
            panic!("browser_tab must map to SemanticAction")
        };
        assert_eq!(intent, "browser_tab");
        assert_eq!(expected_effect, "Browser tab close");
        assert_eq!(
            serde_json::from_str::<Value>(&target).unwrap(),
            json!({"action":"close","index":3,"window":"Opera"})
        );

        let (update, _) = checked(
            super::super::MotorMode::Unspecified,
            "close_window",
            json!({"target":"active"}),
            false,
        )
        .unwrap_or_else(|failure| panic!("{}", failure.error));
        assert!(matches!(
            update,
            Update::SemanticAction { intent, target, expected_effect }
                if intent == "close_window" && target == "active" && !expected_effect.is_empty()
        ));

        for args in [
            json!({"action":"select"}),
            json!({"action":"close","index":9}),
            json!({"action":"next","index":1}),
            json!({"action":"unknown"}),
        ] {
            assert!(
                checked(
                    super::super::MotorMode::Unspecified,
                    "browser_tab",
                    args,
                    false
                )
                .is_err()
            );
        }
        assert!(
            checked(
                super::super::MotorMode::Unspecified,
                "close_window",
                json!({}),
                false,
            )
            .is_err()
        );
        for name in ["browser_tab", "close_window"] {
            assert!(NAMES.contains(&name));
            assert!(
                declarations(super::super::MotorMode::Unspecified)
                    .iter()
                    .any(|tool| tool["name"] == name)
            );
        }
    }

    #[test]
    fn block_schema_and_gateway_enforce_the_same_grounded_targets() {
        let mode = super::super::MotorMode::Grounded;
        let steps = json!([{"wait":{"ms":1}},{"move":{"target":{"point":{"x":0.2,"y":0.4}}}}]);
        let args = json!({"steps":steps});
        assert!(
            checked(mode, "action_block", args.clone(), false)
                .unwrap_err()
                .is_target_mismatch()
        );
        assert!(
            gateway_update(mode, json!({"block":steps}))
                .unwrap_err()
                .is_target_mismatch()
        );
        assert!(matches!(update("action_block", args), Ok(Update::Block(_))));
        assert!(update("action_block", json!({"steps":steps,"extra":1})).is_err());
        assert!(
            update(
                "action_block",
                json!({"steps":[{"wait":{"ms":1,"extra":1}}]})
            )
            .is_err()
        );
    }

    #[test]
    fn annotate_requires_one_to_sixteen_shapes() {
        let shape = json!({"circle":{"center":{"x":0.5,"y":0.5},"radius_px":0.5}});
        for count in [0, 16, 17] {
            let args = json!({"shapes":vec![shape.clone(); count]});
            assert_eq!(update("annotate", args).is_ok(), count == 16, "{count}");
        }
        assert!(update("annotate", json!({})).is_err());
        assert!(update("annotate", json!({"shapes":shape})).is_err());
    }

    #[test]
    fn annotate_reuses_strict_field_parsers_and_reports_indexed_paths() {
        assert_eq!(
            update(
                "annotate",
                json!({"shapes":[
                    {"box":{"bounds":{"x":-5.0,"y":0,"width":8.0,"height":1}}}
                ]})
            )
            .unwrap(),
            Update::SceneDelta {
                base_revision: 0,
                changes: vec![OverlayShape::Box {
                    bounds: Rect {
                        x: -5,
                        y: 0,
                        width: 8,
                        height: 1,
                    },
                }],
            }
        );

        let err = update(
            "annotate",
            json!({"shapes":[{"circle":{"center":[0.5, 0.5],"radius_px":12}}]}),
        )
        .unwrap_err();
        assert!(
            err.to_string().contains("shapes[0].circle.center.x"),
            "{err}"
        );

        let err = update(
            "annotate",
            json!({"shapes":[
                {"label":{"at":{"x":0.1,"y":0.2},"text":"ok"}},
                {"circle":{"center":{"x":0.5,"y":0.5},"radius_px":null}}
            ]}),
        )
        .unwrap_err();
        assert!(
            err.to_string().contains("shapes[1].circle.radius_px"),
            "{err}"
        );

        let err = update(
            "annotate",
            json!({"shapes":[
                {"circle":{"center":{"x":0.5,"y":0.5},"radius_px":4},"clear":{}}
            ]}),
        )
        .unwrap_err();
        assert!(err.to_string().contains("shapes[0]"), "{err}");

        let err = update("annotate", json!({"shapes":["bad"]})).unwrap_err();
        assert!(err.to_string().contains("shapes[0]"), "{err}");

        let err = update("annotate", json!({"shapes":[{"PRIVATE":null}]})).unwrap_err();
        assert!(
            err.to_string().contains("shapes[0]") && !err.to_string().contains("PRIVATE"),
            "{err}"
        );
    }

    #[test]
    fn grounded_mode_accepts_plain_string_labels_and_defaulted_action_block_clicks() {
        for (name, args) in [
            ("click", json!({"target":"COUNT"})),
            ("move", json!({"target":"query: NEXT"})),
            ("scroll", json!({"target":"List","delta":-3})),
            ("drag", json!({"from":"File","to":"Bin"})),
            (
                "action_block",
                json!({"steps":[
                    {"click":{"target":"COUNT"}},
                    {"click":{"target":{"query":"NEXT"}}},
                    {"type_text":{"text":"ok"}}
                ]}),
            ),
        ] {
            let parsed = checked(super::super::MotorMode::Grounded, name, args, true)
                .unwrap_or_else(|e| panic!("{name} failed: {}", e.error));
            if name == "action_block"
                && let (Update::Block(block), _) = parsed
            {
                assert_eq!(block.steps().len(), 3);
                assert!(matches!(
                    &block.steps()[0],
                    crate::control::ActionBlockStep::Click {
                        target: Target::Query(q),
                        button: MouseButton::Left,
                        count: 1,
                    } if q == "COUNT"
                ));
            }
        }

        for bad in [
            json!({"target":""}),
            json!({"target":"0.3,0.4"}),
            json!({"target":"query: 0.3,0.4"}),
            json!({"target":"{\"point\":{\"x\":0,\"y\":1}}"}),
            json!({"target":{"query":"Save","point":{"x":0,"y":1}}}),
        ] {
            let err = checked(super::super::MotorMode::Grounded, "click", bad, true)
                .expect_err("coordinates must fail TARGET_MODE_MISMATCH");
            assert!(err.is_target_mismatch(), "{}", err.error);
        }

        assert!(
            checked(
                super::super::MotorMode::Grounded,
                "action_block",
                json!({"steps":[{"click":{"target":"0.2,0.5"}}]}),
                true,
            )
            .is_err()
        );
        assert!(
            checked(
                super::super::MotorMode::Grounded,
                "action_block",
                json!({"steps":[
                    {"type_text":{"text":"1"}},
                    {"type_text":{"text":"2"}},
                    {"type_text":{"text":"3"}},
                    {"type_text":{"text":"4"}}
                ]}),
                true,
            )
            .is_err()
        );
    }

    #[test]
    fn element_ids_are_valid_targets_in_direct_and_grounded_modes() {
        for motor in [
            super::super::MotorMode::Direct,
            super::super::MotorMode::Grounded,
        ] {
            let (parsed, _) = checked(motor, "click", json!({"target":{"element_id":7}}), false)
                .unwrap_or_else(|error| panic!("{}", error.error));
            assert!(matches!(
                parsed,
                Update::Ready(Action::Click {
                    target: Target::Element {
                        id: 7,
                        label_hint: None
                    },
                    ..
                })
            ));
        }
        let declarations = declarations(super::super::MotorMode::Direct);
        assert_eq!(
            declarations[1]["parameters"]["properties"]["target"]["properties"]["element_id"]["type"],
            "integer"
        );
        assert!(update("click", json!({"target":{"element_id":4294967296_u64}})).is_err());
    }

    #[test]
    fn element_ids_accept_integral_floats_and_reject_invalid_values() {
        let (parsed, _) = checked(
            super::super::MotorMode::Direct,
            "click",
            json!({"target":{"element_id":2.0}}),
            false,
        )
        .unwrap_or_else(|failure| panic!("{}", failure.error));
        assert!(matches!(
            parsed,
            Update::Ready(Action::Click {
                target: Target::Element { id: 2, .. },
                ..
            })
        ));

        for element_id in [json!(2.5), json!(-1), json!(4294967296_u64), json!(0)] {
            assert!(
                checked(
                    super::super::MotorMode::Direct,
                    "click",
                    json!({"target":{"element_id":element_id}}),
                    false,
                )
                .is_err(),
                "accepted element_id {element_id}"
            );
        }
    }

    #[test]
    fn coordinate_normalization_uses_provider_convention_and_sent_dimensions() {
        let normalized = |arguments, inferred, size| {
            let value: Value =
                serde_json::from_str(&normalize_coordinate_arguments(arguments, inferred, size))
                    .unwrap();
            (
                value["target"]["point"]["x"].as_f64().unwrap(),
                value["target"]["point"]["y"].as_f64().unwrap(),
            )
        };
        assert_eq!(
            normalized(
                r#"{"target":{"point":{"x":500,"y":250}}}"#,
                CoordSpace::Norm1000,
                Some((160, 90)),
            ),
            (0.5, 0.25)
        );
        assert_eq!(
            normalized(
                r#"{"target":{"point":{"x":80,"y":22.5}}}"#,
                CoordSpace::SentPixels,
                Some((160, 90)),
            ),
            (0.5, 0.25)
        );
        assert_eq!(
            normalized(
                r#"{"target":{"point":{"x":0.5,"y":0.25}}}"#,
                CoordSpace::Norm1000,
                Some((160, 90)),
            ),
            (0.5, 0.25)
        );
        assert_eq!(
            normalized(
                r#"{"target":{"point":{"x":161,"y":10}}}"#,
                CoordSpace::SentPixels,
                Some((160, 90)),
            ),
            (161.0, 10.0)
        );
    }

    #[test]
    fn coordinate_normalization_covers_overlay_points_and_gemini_shorthands() {
        let mut action = json!({
            "target":{"x":500,"y":250},
            "from":{"x":100,"y":250},
            "to":{"x":700,"y":750}
        });
        normalize_coordinate_value(&mut action, CoordSpace::Norm1000, None, true);
        assert_eq!(action["target"]["point"]["x"], 0.5);
        assert_eq!(action["target"]["point"]["y"], 0.25);
        assert_eq!(action["from"]["point"]["x"], 0.1);
        assert_eq!(action["from"]["point"]["y"], 0.25);
        assert_eq!(action["to"]["point"]["x"], 0.7);
        assert_eq!(action["to"]["point"]["y"], 0.75);

        let mut overlays = json!({
            "center":{"x":500,"y":250},
            "at":{"x":100,"y":250},
            "shapes":[
                {"circle":{"center":{"x":700,"y":750},"radius_px":8}},
                {"arrow":{"from":{"x":300,"y":400},"to":{"x":900,"y":800}}},
                {"label":{"at":{"x":250,"y":600},"text":"target"}}
            ]
        });
        normalize_coordinate_value(&mut overlays, CoordSpace::Norm1000, None, false);
        assert_eq!(overlays["center"]["x"], 0.5);
        assert_eq!(overlays["center"]["y"], 0.25);
        assert_eq!(overlays["at"]["x"], 0.1);
        assert_eq!(overlays["shapes"][0]["circle"]["center"]["x"], 0.7);
        assert_eq!(overlays["shapes"][1]["arrow"]["from"]["y"], 0.4);
        assert_eq!(overlays["shapes"][1]["arrow"]["to"]["x"], 0.9);
        assert_eq!(overlays["shapes"][2]["label"]["at"]["y"], 0.6);

        let mut top_level = json!({"point":{"x":250,"y":750}});
        normalize_coordinate_value(&mut top_level, CoordSpace::Norm1000, None, true);
        assert_eq!(top_level["target"]["point"]["x"], 0.25);
        assert_eq!(top_level["target"]["point"]["y"], 0.75);
    }
}
