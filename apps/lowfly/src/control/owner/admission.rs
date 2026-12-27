use super::{Action, ControlError, Duration, Reason, Target, Update, Work, gate};
use crate::control::ExecutionMode;
use crate::models::{
    ModelError, RiskEscalation, RiskInput,
    motor::{is_explicit, is_explicit_query},
};

/// Points and pixel bounds refer to the frame the model saw. Descriptive
/// queries can be resolved against a fresh capture on the first turn.
pub(super) fn uses_frame_coordinates(update: &Update) -> bool {
    let explicit =
        |target: &Target| matches!(target, Target::Element { .. }) || is_explicit(target);
    match update {
        Update::SceneDelta { changes, .. } => !changes.is_empty(),
        Update::SemanticAction { intent, target, .. }
            if intent.eq_ignore_ascii_case("click") || gate::destructive(intent) =>
        {
            let query = if target.trim().is_empty() {
                intent
            } else {
                target
            };
            is_explicit_query(query)
        }
        Update::Ready(action) => match action {
            Action::Click { target, .. }
            | Action::Move { target }
            | Action::Scroll { target, .. }
            | Action::Inspect {
                target: Some(target),
            } => explicit(target),
            Action::Drag { from, to } => explicit(from) || explicit(to),
            Action::Circle { .. }
            | Action::Box { .. }
            | Action::Arrow { .. }
            | Action::Label { .. } => true,
            Action::Inspect { target: None }
            | Action::Clear
            | Action::Stop
            | Action::Wait(_)
            | Action::Key { .. }
            | Action::Text(_) => false,
        },
        Update::Block(block) => block
            .steps()
            .iter()
            .any(|step| uses_frame_coordinates(&Update::Ready(step.clone().into()))),
        _ => false,
    }
}

fn has_element_target(update: &Update) -> bool {
    let target = |target: &Target| matches!(target, Target::Element { .. });
    let action = |action: &Action| match action {
        Action::Move { target: value }
        | Action::Click { target: value, .. }
        | Action::Scroll { target: value, .. }
        | Action::Inspect {
            target: Some(value),
        } => target(value),
        Action::Drag { from, to } => target(from) || target(to),
        _ => false,
    };
    match update {
        Update::Ready(value) => action(value),
        Update::Block(block) => block
            .steps()
            .iter()
            .any(|step| action(&step.clone().into())),
        _ => false,
    }
}

fn contextual_target(target: Target, elements: &[crate::som::SomElement]) -> (Target, bool) {
    let Target::Element { id, label_hint } = target else {
        return (target, true);
    };
    let context = crate::models::decider::local::element_context(id, elements);
    let resolved = context.is_some();
    let context = context.unwrap_or_else(|| "unresolved password-sensitive element".into());
    let label_hint = Some(match label_hint {
        Some(label) if !label.trim().is_empty() => format!("{label} {context}"),
        _ => context,
    });
    (Target::Element { id, label_hint }, resolved)
}

fn contextual_action(action: Action, elements: &[crate::som::SomElement]) -> (Action, bool) {
    match action {
        Action::Move { target } => {
            let (target, resolved) = contextual_target(target, elements);
            (Action::Move { target }, resolved)
        }
        Action::Click {
            target,
            button,
            count,
        } => {
            let (target, resolved) = contextual_target(target, elements);
            (
                Action::Click {
                    target,
                    button,
                    count,
                },
                resolved,
            )
        }
        Action::Drag { from, to } => {
            let (from, from_resolved) = contextual_target(from, elements);
            let (to, to_resolved) = contextual_target(to, elements);
            (Action::Drag { from, to }, from_resolved && to_resolved)
        }
        Action::Scroll { target, delta } => {
            let (target, resolved) = contextual_target(target, elements);
            (Action::Scroll { target, delta }, resolved)
        }
        Action::Inspect { target } => {
            let (target, resolved) = target.map_or((None, true), |target| {
                let (target, resolved) = contextual_target(target, elements);
                (Some(target), resolved)
            });
            (Action::Inspect { target }, resolved)
        }
        action => (action, true),
    }
}

fn contextual_step(
    step: crate::control::ActionBlockStep,
    elements: &[crate::som::SomElement],
) -> (crate::control::ActionBlockStep, bool) {
    use crate::control::ActionBlockStep;
    match step {
        ActionBlockStep::Move { target } => {
            let (target, resolved) = contextual_target(target, elements);
            (ActionBlockStep::Move { target }, resolved)
        }
        ActionBlockStep::Click {
            target,
            button,
            count,
        } => {
            let (target, resolved) = contextual_target(target, elements);
            (
                ActionBlockStep::Click {
                    target,
                    button,
                    count,
                },
                resolved,
            )
        }
        ActionBlockStep::Scroll { target, delta } => {
            let (target, resolved) = contextual_target(target, elements);
            (ActionBlockStep::Scroll { target, delta }, resolved)
        }
        step => (step, true),
    }
}

fn contextual_update(update: &Update, elements: &[crate::som::SomElement]) -> (Update, bool) {
    match update {
        Update::Ready(action) => {
            let (action, resolved) = contextual_action(action.clone(), elements);
            (Update::Ready(action), resolved)
        }
        Update::Block(block) => {
            let mut resolved = true;
            let steps = block
                .steps()
                .iter()
                .cloned()
                .map(|step| {
                    let (step, found) = contextual_step(step, elements);
                    resolved &= found;
                    step
                })
                .collect();
            (
                Update::Block(
                    crate::control::ActionBlock::new(steps)
                        .expect("adding element context preserves block validity"),
                ),
                resolved,
            )
        }
        update => (update.clone(), true),
    }
}

fn requires_review_floor(update: &Update) -> bool {
    let Update::SemanticAction {
        intent,
        target,
        expected_effect,
    } = update
    else {
        return gate::requires_review(update);
    };
    if !["launch_app", "focus_window", "open_url"]
        .iter()
        .any(|routine| intent.eq_ignore_ascii_case(routine))
    {
        return gate::requires_review(update);
    }
    let without_effect = Update::SemanticAction {
        intent: intent.clone(),
        target: target.clone(),
        expected_effect: String::new(),
    };
    gate::requires_review(&without_effect)
        || crate::models::decider::local::sensitive_effect(expected_effect)
}

/// Final disposition of one step, including the repeat guard.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AdmissionDecision {
    Allow,
    Plan(crate::control::ResolvedAction),
    Review { review_id: u64 },
    Block(Reason),
    RepeatBlocked,
}

pub(super) struct SafetyAdmission {
    pub review_id: u64,
    pub repeated: bool,
    pub visual_context: bool,
}

// A risk check needs fresh evidence without replacing a caller's observation.
async fn risk_capture(work: &mut Work) -> Result<super::Observation, ControlError> {
    let request = work.capture_request.clone();
    if work.last.is_some() {
        work.capture_raw(request, None).await
    } else {
        work.capture(request).await
    }
}

impl SafetyAdmission {
    pub async fn decide(
        &self,
        update: &Update,
        work: &mut Work,
    ) -> Result<AdmissionDecision, ControlError> {
        super::ControlValidation::update(update)?;
        let mode = work.ctx.execution_mode;
        if mode == ExecutionMode::Guide {
            return Ok(AdmissionDecision::Block(
                "Desktop input is disabled in Guide mode".into(),
            ));
        }
        if mode == ExecutionMode::DryRun {
            let frame = work.before().await?;
            let action = match update {
                Update::Ready(Action::Wait(delay)) => super::ResolvedAction::wait(&frame, *delay),
                _ => work.resolve(update, &frame, frame.bounds).await?,
            };
            return Ok(AdmissionDecision::Plan(action));
        }
        if self.repeated {
            return Ok(AdmissionDecision::RepeatBlocked);
        }
        let (risk_update, element_floor) = if has_element_target(update) {
            let observation = work.before().await?;
            let elements = crate::models::som_elements(&observation);
            let (risk_update, resolved) = contextual_update(update, &elements);
            (
                risk_update,
                !resolved || gate::element_destructive(update, &observation),
            )
        } else {
            (update.clone(), false)
        };
        let floor = if mode == ExecutionMode::StepConfirm {
            true
        } else if gate::single_backspace(update) {
            !gate::editable(&work.capture(work.capture_request.clone()).await?)
        } else {
            requires_review_floor(update) || element_floor
        };
        // A decider never receives an opportunity to waive the mandatory floor.
        if !floor {
            let (editable, frame) = match update {
                Update::Ready(Action::Text(_)) if mode == ExecutionMode::Standard => {
                    // Focus evidence is optional: unavailable capture stays None (fail-closed)
                    // instead of aborting before execution or post-action verification.
                    let editable = match risk_capture(work).await {
                        Ok(obs) => Some(gate::editable(&obs)),
                        Err(ControlError::Desktop(_)) => None,
                        Err(error) => return Err(error),
                    };
                    (editable, None)
                }
                Update::Ready(Action::Click {
                    target: Target::Point(_),
                    ..
                }) if self.visual_context => (None, Some(risk_capture(work).await?.frame)),
                _ => (None, None),
            };
            let input = RiskInput {
                update: risk_update,
                frame,
            };
            match work
                .decide(|decider, ctx| decider.risk_escalation_with_focus(ctx, input, editable))
                .await
            {
                Ok(RiskEscalation::Allow) => return Ok(AdmissionDecision::Allow),
                Ok(RiskEscalation::Review) | Err(ModelError::DeadlineExceeded) => {}
                Err(ModelError::Transport(reason)) => {
                    tracing::warn!(%reason, "Risk advice unavailable, requesting review");
                }
                Err(error) => return Err(error.into()),
            }
        } else {
            work.decider_calls_saved += 1;
        }
        Ok(AdmissionDecision::Review {
            review_id: self.review_id,
        })
    }
}

impl super::ResolvedAction {
    pub(super) fn wait(frame: &super::Observation, delay: Duration) -> Self {
        Self {
            observation_id: frame.observation_id,
            bounds: frame.bounds,
            step: super::ResolvedStep::Wait(delay),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::Decider;

    struct NoopDesktop;

    impl crate::desktop::DesktopBackend for NoopDesktop {
        fn observe(
            &self,
            _: crate::desktop::CaptureRequest,
        ) -> futures::future::BoxFuture<
            '_,
            Result<crate::desktop::Observation, crate::desktop::DesktopError>,
        > {
            Box::pin(async {
                Err(crate::desktop::DesktopError::Unavailable(
                    "unexpected test capture".into(),
                ))
            })
        }

        fn apply(
            &self,
            _: u64,
            _: crate::desktop::Primitive,
            _: tokio_util::sync::CancellationToken,
        ) -> futures::future::BoxFuture<
            '_,
            Result<crate::desktop::Receipt, crate::desktop::DesktopError>,
        > {
            Box::pin(async {
                Err(crate::desktop::DesktopError::Unavailable(
                    "unexpected test input".into(),
                ))
            })
        }

        fn events(
            &self,
        ) -> futures::stream::BoxStream<
            'static,
            Result<crate::desktop::InputEvent, crate::desktop::DesktopError>,
        > {
            Box::pin(futures::stream::empty())
        }

        fn release_all_inputs(
            &self,
        ) -> futures::future::BoxFuture<'_, Result<(), crate::desktop::DesktopError>> {
            Box::pin(async { Ok(()) })
        }

        fn capabilities(&self) -> crate::desktop::Capabilities {
            crate::desktop::Capabilities::default()
        }
    }

    struct NoopMotor;
    impl crate::models::Motor for NoopMotor {
        fn run(
            &self,
            _: crate::models::Ctx,
            _: crate::models::MotorGoal,
            _: crate::models::Input<crate::desktop::Observation>,
        ) -> crate::models::Output<crate::models::MotorEvent> {
            Box::pin(futures::stream::empty())
        }
    }

    struct NoopVerify;
    impl crate::models::Verify for NoopVerify {
        fn assess(
            &self,
            _: crate::models::Ctx,
            _: crate::models::Check,
        ) -> futures::future::BoxFuture<
            'static,
            Result<crate::models::Verdict, crate::models::ModelError>,
        > {
            Box::pin(async {
                Err(crate::models::ModelError::Unavailable(
                    "unexpected test verification".into(),
                ))
            })
        }
    }

    fn som_element(id: u32, name: &str) -> crate::som::SomElement {
        crate::som::SomElement {
            id,
            uia_key: format!("button:{id}"),
            role: "button".into(),
            name: name.into(),
            bounds: crate::desktop::Rect {
                x: 0,
                y: 0,
                width: 100,
                height: 40,
            },
            interactive: true,
            enabled: true,
            focused: false,
            editable: None,
        }
    }

    fn ui_element(name: &str, password: bool) -> crate::desktop::UiElement {
        crate::desktop::UiElement {
            name: Some(name.into()),
            control_type: Some(50000),
            bounds: Some(crate::desktop::Rect {
                x: 0,
                y: 0,
                width: 100,
                height: 40,
            }),
            is_password: Some(password),
            is_enabled: Some(true),
            ..Default::default()
        }
    }

    fn work(observation: crate::desktop::Observation) -> Work {
        Work {
            ctx: crate::models::Ctx {
                budget: None,
                memory: Default::default(),
                execution_mode: ExecutionMode::Standard,
                command_origin: None,
                session_id: "admission-test".into(),
                generation_id: 1,
                deadline: tokio::time::Instant::now() + Duration::from_secs(5),
                cancellation_token: tokio_util::sync::CancellationToken::new(),
            },
            pacing: crate::control::ActionPacing::Standard,
            desktop: std::sync::Arc::new(NoopDesktop),
            verify: std::sync::Arc::new(NoopVerify),
            motor: std::sync::Arc::new(NoopMotor),
            decider: std::sync::Arc::new(crate::models::LocalDecider::default()),
            decider_calls_saved: 0,
            continuous: false,
            marker: None,
            location: None,
            overlay: std::sync::Arc::new(crate::overlay::NoopOverlay::new()),
            capture_request: Default::default(),
            client_frame: false,
            last: Some(observation),
        }
    }

    fn observation(ui_elements: Vec<crate::desktop::UiElement>) -> crate::desktop::Observation {
        let bounds = crate::desktop::Rect {
            x: -20,
            y: 10,
            width: 640,
            height: 480,
        };
        crate::desktop::Observation {
            observation_id: 1,
            captured_at: tokio::time::Instant::now(),
            bounds,
            frame: std::sync::Arc::new(image::RgbaImage::new(64, 48)),
            monitors: Vec::new(),
            active_window: None,
            pointer: None,
            ui_elements,
            redacted_regions: Vec::new(),
        }
    }

    fn element_click() -> Update {
        Update::Ready(Action::Click {
            target: Target::Element {
                id: 1,
                label_hint: None,
            },
            button: crate::desktop::MouseButton::Left,
            count: 1,
        })
    }

    #[test]
    fn element_targets_gain_the_observed_name_and_role_and_missing_ids_fail_closed() {
        for label in ["Library", "BIBLIOTECA", "Pay", "Excluir"] {
            let (target, resolved) = contextual_target(
                Target::Element {
                    id: 1,
                    label_hint: None,
                },
                &[som_element(1, label)],
            );
            assert!(resolved, "{label}");
            assert_eq!(
                target,
                Target::Element {
                    id: 1,
                    label_hint: Some(format!("button {label}")),
                },
                "{label}"
            );
        }

        let (target, resolved) = contextual_target(
            Target::Element {
                id: 2,
                label_hint: None,
            },
            &[som_element(1, "Library")],
        );
        assert!(!resolved);
        assert!(matches!(
            target,
            Target::Element {
                label_hint: Some(label),
                ..
            } if label.contains("password")
        ));
    }

    #[test]
    fn routine_semantic_effect_prose_ignores_generic_words_but_keeps_destructive_floors() {
        for intent in ["launch_app", "focus_window", "open_url"] {
            assert!(!requires_review_floor(&Update::SemanticAction {
                intent: intent.into(),
                target: "Calculator".into(),
                expected_effect: "Confirm access, allow an unknown app, or reset preferences"
                    .into(),
            }));
        }
        for effect in [
            "enter the password",
            "delete the file",
            "pay the invoice",
            "send the message",
            "publish the page",
        ] {
            assert!(
                requires_review_floor(&Update::SemanticAction {
                    intent: "launch_app".into(),
                    target: "Calculator".into(),
                    expected_effect: effect.into(),
                }),
                "{effect}"
            );
        }
    }

    #[tokio::test]
    async fn resolved_safe_names_allow_while_payment_password_and_missing_elements_review() {
        let decider = crate::models::LocalDecider::default();
        let ctx = crate::models::Ctx {
            budget: None,
            memory: Default::default(),
            execution_mode: ExecutionMode::Standard,
            command_origin: None,
            session_id: "element-context".into(),
            generation_id: 1,
            deadline: tokio::time::Instant::now() + Duration::from_secs(5),
            cancellation_token: tokio_util::sync::CancellationToken::new(),
        };
        for label in ["Library", "BIBLIOTECA"] {
            let (target, resolved) = contextual_target(
                Target::Element {
                    id: 1,
                    label_hint: None,
                },
                &[som_element(1, label)],
            );
            assert!(resolved);
            assert_eq!(
                decider
                    .risk_escalation(
                        ctx.clone(),
                        RiskInput {
                            update: Update::Ready(Action::Click {
                                target,
                                button: crate::desktop::MouseButton::Left,
                                count: 1,
                            }),
                            frame: None,
                        },
                    )
                    .await
                    .unwrap(),
                RiskEscalation::Allow,
                "{label}"
            );
        }
        for label in ["Pay", "Excluir"] {
            let (target, resolved) = contextual_target(
                Target::Element {
                    id: 1,
                    label_hint: None,
                },
                &[som_element(1, label)],
            );
            assert!(resolved);
            assert_eq!(
                decider
                    .risk_escalation(
                        ctx.clone(),
                        RiskInput {
                            update: Update::Ready(Action::Click {
                                target,
                                button: crate::desktop::MouseButton::Left,
                                count: 1,
                            }),
                            frame: None,
                        },
                    )
                    .await
                    .unwrap(),
                RiskEscalation::Review,
                "{label}"
            );
        }
        let (target, resolved) = contextual_target(
            Target::Element {
                id: 2,
                label_hint: None,
            },
            &[som_element(1, "Library")],
        );
        assert!(!resolved);
        assert_eq!(
            decider
                .risk_escalation(
                    ctx,
                    RiskInput {
                        update: Update::Ready(Action::Click {
                            target,
                            button: crate::desktop::MouseButton::Left,
                            count: 1,
                        }),
                        frame: None,
                    },
                )
                .await
                .unwrap(),
            RiskEscalation::Review
        );
    }

    #[tokio::test]
    async fn standard_admission_allows_observed_library_buttons_and_reviews_pay_excluir_and_password()
     {
        for label in ["Library", "BIBLIOTECA"] {
            let mut work = work(observation(vec![ui_element(label, false)]));
            assert_eq!(
                SafetyAdmission {
                    review_id: 7,
                    repeated: false,
                    visual_context: false,
                }
                .decide(&element_click(), &mut work)
                .await
                .unwrap(),
                AdmissionDecision::Allow,
                "{label}"
            );
        }
        for (label, password) in [("Pay", false), ("Excluir", false), ("Password", true)] {
            let mut work = work(observation(vec![ui_element(label, password)]));
            assert_eq!(
                SafetyAdmission {
                    review_id: 7,
                    repeated: false,
                    visual_context: false,
                }
                .decide(&element_click(), &mut work)
                .await
                .unwrap(),
                AdmissionDecision::Review { review_id: 7 },
                "{label}"
            );
        }
    }
}
