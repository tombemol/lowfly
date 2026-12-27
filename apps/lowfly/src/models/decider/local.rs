use crate::{
    control::{Action, ActionBlockStep},
    frame::FrameSignature,
    models::Target,
};

use futures::future::ready;

use super::*;

/// Inert route for existing four-role configurations.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoopDecider;

impl Decider for NoopDecider {
    fn addressability(&self, _: Ctx, _: String) -> Decision<AddressabilityVerdict> {
        Box::pin(ready(Ok(AddressabilityVerdict::Uncertain)))
    }

    fn verify_frames(&self, _: Ctx, _: VerifyFramesInput) -> Decision<Verdict> {
        Box::pin(ready(Ok(Verdict::Uncertain {
            reason: "Decider disabled".into(),
        })))
    }

    fn risk_escalation(&self, _: Ctx, _: RiskInput) -> Decision<RiskEscalation> {
        Box::pin(ready(Ok(RiskEscalation::Allow)))
    }

    fn rerank_candidates(&self, _: Ctx, _: RerankInput) -> Decision<RerankVerdict> {
        Box::pin(ready(Ok(RerankVerdict::Uncertain)))
    }
}

#[derive(Clone, Default, Debug)]
pub struct LocalDecider {
    pub wake_words: Vec<String>,
}

fn normalized(text: &str) -> String {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

impl LocalDecider {
    fn classify(&self, transcript: &str, lines: &[String]) -> AddressabilityVerdict {
        use AddressabilityVerdict::*;
        let text = normalized(transcript);
        let mut phrase = text.as_str();
        if !self.wake_words.is_empty() {
            let Some(rest) = self.wake_words.iter().find_map(|word| {
                let word = normalized(word);
                let rest = text.strip_prefix(&word)?;
                (!word.is_empty() && (rest.is_empty() || rest.starts_with(' ') || !word.is_ascii()))
                    .then_some(rest.trim_start())
            }) else {
                return Ignore;
            };
            phrase = rest;
        }
        for prefix in [
            "could you ",
            "can you ",
            "please ",
            "você pode ",
            "voce pode ",
            "pode ",
            "por favor ",
            "请",
            "帮我",
            "можешь ",
            "пожалуйста ",
        ] {
            phrase = phrase.strip_prefix(prefix).unwrap_or(phrase).trim_start();
        }
        if chatter(phrase) {
            return Ignore;
        }
        if instruction(phrase)
            || ((phrase == "again" || phrase == "de novo")
                && lines
                    .last()
                    .is_some_and(|line| instruction(&normalized(line))))
        {
            return Command;
        }
        Uncertain
    }
}

fn chatter(phrase: &str) -> bool {
    matches!(
        phrase,
        "" | "uh"
            | "um"
            | "hmm"
            | "ok"
            | "okay"
            | "thanks"
            | "thank you"
            | "hello"
            | "yeah"
            | "oi"
            | "olá"
            | "ola"
            | "obrigado"
            | "obrigada"
            | "valeu"
            | "beleza"
            | "tá"
            | "ta"
            | "嗯"
            | "好的"
            | "谢谢"
            | "привет"
            | "спасибо"
            | "хорошо"
            | "ладно"
            | "угу"
    ) || [
        "i ",
        "we ",
        "he ",
        "she ",
        "they ",
        "did you ",
        "background ",
        "hey guys",
        "how are you",
        "good morning",
        "nice weather",
        "the weather ",
        "我在",
        "他说",
        "她说",
    ]
    .iter()
    .any(|prefix| phrase.starts_with(prefix))
}

fn instruction(phrase: &str) -> bool {
    let verbs = [
        "click",
        "open",
        "close",
        "launch",
        "scroll",
        "type",
        "press",
        "paste",
        "copy",
        "select",
        "switch",
        "drag",
        "move",
        "save",
        "delete",
        "stop",
        "cancel",
        "minimize",
        "maximize",
        "focus",
        "clica",
        "clique",
        "clicar",
        "abre",
        "abra",
        "abrir",
        "inicia",
        "inicie",
        "iniciar",
        "fecha",
        "feche",
        "fechar",
        "digita",
        "digite",
        "digitar",
        "escreve",
        "escreva",
        "escrever",
        "rola",
        "role",
        "rolar",
        "arrasta",
        "arraste",
        "arrastar",
        "foca",
        "foque",
        "focar",
        "minimiza",
        "minimize",
        "minimizar",
        "maximiza",
        "maximize",
        "maximizar",
        "salva",
        "salve",
        "salvar",
        "apaga",
        "apague",
        "apagar",
        "exclui",
        "exclua",
        "excluir",
        "tira",
        "tire",
        "tirar",
        "manda",
        "mande",
        "mandar",
        "mostra",
        "mostre",
        "mostrar",
        "cria",
        "crie",
        "criar",
        "parar",
        "pare",
        "cancela",
        "cancele",
        "cancelar",
        "copia",
        "copie",
        "copiar",
        "cola",
        "cole",
        "colar",
        "seleciona",
        "selecione",
        "selecionar",
        "нажми",
        "кликни",
        "открой",
        "закрой",
        "введи",
        "напечатай",
        "прокрути",
        "переключи",
        "сохрани",
        "удали",
        "стоп",
        "отмени",
        "скопируй",
        "вставь",
        "перетащи",
    ];
    phrase
        .split_whitespace()
        .next()
        .is_some_and(|verb| verbs.contains(&verb))
        || [
            "double click ",
            "right click ",
            "点击",
            "打开",
            "关闭",
            "输入",
            "按下",
            "滚动",
            "切换",
            "保存",
            "删除",
            "停止",
            "复制",
            "粘贴",
        ]
        .iter()
        .any(|v| phrase.starts_with(v))
}

impl Decider for LocalDecider {
    fn addressability(&self, ctx: Ctx, transcript: String) -> Decision<AddressabilityVerdict> {
        self.addressability_with_context(ctx, transcript, Vec::new())
    }
    fn addressability_with_context(
        &self,
        ctx: Ctx,
        transcript: String,
        lines: Vec<String>,
    ) -> Decision<AddressabilityVerdict> {
        let local = self.clone();
        Box::pin(async move {
            cancellable(&ctx, async {
                Ok(local.classify(&transcript, &recent(lines)))
            })
            .await
        })
    }
    fn assess_condition(&self, _: Ctx, _: ConditionInput) -> Decision<ConditionVerdict> {
        Box::pin(ready(Ok(ConditionVerdict::Uncertain {
            reason: "Local frame comparison cannot evaluate a visual condition".into(),
        })))
    }
    fn verify_frames(&self, ctx: Ctx, input: VerifyFramesInput) -> Decision<Verdict> {
        Box::pin(async move {
            cancellable(&ctx, async {
                tokio::task::spawn_blocking(move || compare(&input.before, &input.after))
                    .await
                    .map_err(|_| ModelError::Unavailable("Frame comparison stopped".into()))
            })
            .await
        })
    }
    fn risk_escalation(&self, ctx: Ctx, input: RiskInput) -> Decision<RiskEscalation> {
        Box::pin(async move {
            cancellable(&ctx, async {
                ctx.check_budget()?;
                Ok(if risky(&input) {
                    RiskEscalation::Review
                } else {
                    RiskEscalation::Allow
                })
            })
            .await
        })
    }
    fn rerank_candidates(&self, ctx: Ctx, input: RerankInput) -> Decision<RerankVerdict> {
        Box::pin(async move { cancellable(&ctx, async { Ok(rank(&input)) }).await })
    }
}

fn rank(input: &RerankInput) -> RerankVerdict {
    let query = normalized(&input.query);
    let subject = query.strip_prefix("the ").unwrap_or(&query);
    let subject = subject.strip_suffix(" button").unwrap_or(subject);
    let mut best = 0;
    let mut winner = RerankVerdict::Uncertain;
    for (index, label) in input.candidates.iter().enumerate() {
        let label = normalized(label);
        if label.is_empty() {
            continue;
        }
        let score = if label == query {
            2
        } else if label == subject {
            1
        } else {
            continue;
        };
        if score > best {
            best = score;
            winner = RerankVerdict::Selected { index };
        } else if score == best {
            winner = RerankVerdict::Uncertain;
        }
    }
    winner
}

fn compare(before: &RgbaImage, after: &RgbaImage) -> Verdict {
    if before.dimensions() != after.dimensions() || before.is_empty() {
        return Verdict::Uncertain {
            reason: "Incompatible frame geometry".into(),
        };
    }
    let a = FrameSignature::new(before);
    let b = FrameSignature::new(after);
    let changes: Vec<u8> = a
        .luma
        .iter()
        .zip(b.luma.iter())
        .map(|(a, b)| a.abs_diff(*b))
        .collect();
    let changed = changes.iter().filter(|delta| **delta >= 12).count();
    let total_change: u64 = changes.iter().map(|delta| u64::from(*delta)).sum();
    let mean = total_change as f64 / changes.len() as f64;
    let changed_mean = if changed == 0 {
        0.0
    } else {
        changes
            .iter()
            .filter(|delta| **delta >= 12)
            .map(|delta| f64::from(*delta))
            .sum::<f64>()
            / changed as f64
    };
    let mut left = 256;
    let mut top = 160;
    let mut right = 0;
    let mut bottom = 0;
    for (index, delta) in changes.iter().enumerate() {
        if *delta >= 12 {
            let x = index % 256;
            let y = index / 256;
            left = left.min(x);
            top = top.min(y);
            right = right.max(x + 1);
            bottom = bottom.max(y + 1);
        }
    }
    let region_width = right.saturating_sub(left);
    let region_height = bottom.saturating_sub(top);
    let reason = format!(
        "Mean luminance change {mean:.2}; {changed} changed cells ({region_width}x{region_height} region)"
    );
    // A real UI change is usually localized. Require a substantial changed
    // region instead of an almost impossible full-frame luminance average.
    if changed >= 64 && region_width >= 8 && region_height >= 8 && changed_mean >= 40.0 {
        Verdict::Confirmed { reason }
    } else if changed == 0 {
        Verdict::Contradicted { reason }
    } else {
        Verdict::Uncertain { reason }
    }
}

pub(crate) fn element_context(id: u32, elements: &[crate::som::SomElement]) -> Option<String> {
    elements
        .iter()
        .find(|element| element.id == id)
        .map(|element| format!("{} {}", element.role, element.name))
}

fn normalized_identifier(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    let mut prev_lower_or_digit = false;
    let mut prev_upper = false;
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if !ch.is_alphanumeric() {
            if !out.ends_with(' ') {
                out.push(' ');
            }
            prev_lower_or_digit = false;
            prev_upper = false;
            continue;
        }
        let next_is_lower = chars.peek().is_some_and(|next| next.is_lowercase());
        if ch.is_uppercase()
            && !out.is_empty()
            && !out.ends_with(' ')
            && (prev_lower_or_digit || (prev_upper && next_is_lower))
        {
            out.push(' ');
        }
        for lower in ch.to_lowercase() {
            out.push(lower);
        }
        prev_lower_or_digit = ch.is_lowercase() || ch.is_numeric();
        prev_upper = ch.is_uppercase();
    }
    out.trim().to_owned()
}

fn sensitive(text: &str) -> bool {
    let text = normalized_identifier(text);
    let terms = [
        "delete",
        "del",
        "erase",
        "remove",
        "wipe",
        "format",
        "send",
        "submit",
        "transfer",
        "pay",
        "purchase",
        "buy",
        "confirm",
        "password",
        "overwrite",
        "uninstall",
        "shutdown",
        "unknown",
        "rm",
        "payment",
        "checkout",
        "authorize",
        "discard",
        "destroy",
        "publish",
        "trash",
        "reset",
        "excluir",
        "exclui",
        "exclua",
        "apagar",
        "apaga",
        "apague",
        "deletar",
        "deleta",
        "remover",
        "remova",
        "limpar",
        "limpe",
        "pagar",
        "paga",
        "pague",
        "pagamento",
        "comprar",
        "compra",
        "compre",
        "enviar",
        "envia",
        "envie",
        "confirmar",
        "confirma",
        "confirme",
        "autorizar",
        "autorize",
        "senha",
        "transferir",
        "transfere",
        "transfira",
        "publicar",
        "publica",
        "publique",
        "sobrescrever",
        "sobrescreva",
        "desinstalar",
        "desinstale",
        "desligar",
        "desligue",
        "reiniciar",
        "reinicie",
        "formatar",
        "formate",
        "удалить",
        "отправить",
        "оплатить",
        "очистить",
        "купить",
        "подтвердить",
        "разрешить",
        "перевести",
        "опубликовать",
        "перезаписать",
    ];
    text.split_whitespace().any(|word| terms.contains(&word))
        || [
            "删除", "清空", "支付", "转账", "发送", "确认", "提交", "覆盖",
        ]
        .iter()
        .any(|word| text.contains(word))
}

pub(crate) fn sensitive_effect(text: &str) -> bool {
    let text = normalized(text);
    let filtered = text
        .split_whitespace()
        .filter(|word| {
            !matches!(
                *word,
                "confirm" | "confirmar" | "confirma" | "confirme" | "unknown" | "reset"
            )
        })
        .collect::<Vec<_>>()
        .join(" ");
    sensitive(&filtered)
}

fn closes_browser_tab(target: &str) -> bool {
    if target.trim().eq_ignore_ascii_case("close") {
        return true;
    }
    serde_json::from_str::<serde_json::Value>(target)
        .ok()
        .and_then(|request| {
            request
                .get("action")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        })
        .is_some_and(|action| action.eq_ignore_ascii_case("close"))
}

fn risky(input: &RiskInput) -> bool {
    let target_risk = |target: &Target| match target {
        Target::Query(q) => q.trim().is_empty() || sensitive(q),
        Target::Point(p) => !(0.0..=1.0).contains(&p.x) || !(0.0..=1.0).contains(&p.y),
        // Admission fills an absent hint from the observed role and name. A
        // remaining None means the element was unavailable in that frame.
        Target::Element { label_hint, .. } => label_hint.as_deref().map_or(true, sensitive),
    };
    let blank = || {
        input.frame.as_ref().is_some_and(|frame| {
            let luma = FrameSignature::new(frame).luma;
            luma.first()
                .is_some_and(|first| luma.iter().all(|value| value == first))
        })
    };
    match &input.update {
        Update::SemanticAction {
            intent,
            target,
            expected_effect,
        } => {
            let intent_key = intent.to_ascii_lowercase();
            let expected_effect_is_sensitive = match intent.to_ascii_lowercase().as_str() {
                "launch_app" | "focus_window" | "open_url" => sensitive_effect(expected_effect),
                _ => sensitive(expected_effect),
            };
            let blank_is_sensitive = !matches!(
                intent.to_ascii_lowercase().as_str(),
                "launch_app" | "focus_window" | "open_url"
            ) && blank();
            target.trim().is_empty()
                || matches!(intent_key.as_str(), "close_window" | "close_tab")
                || (intent_key == "browser_tab" && closes_browser_tab(target))
                || sensitive(intent)
                || sensitive(target)
                || expected_effect_is_sensitive
                || blank_is_sensitive
        }
        Update::Ready(action @ (Action::Move { target } | Action::Scroll { target, .. })) => {
            target_risk(target) || crate::control::ControlValidation::action(action).is_err()
        }
        Update::Ready(Action::Click { target, .. }) => target_risk(target) || blank(),
        Update::Ready(Action::Drag { from, to }) => target_risk(from) || target_risk(to) || blank(),
        Update::Ready(Action::Key { chord }) => chord.iter().any(|key| sensitive(key)),
        Update::Ready(Action::Text(text)) => sensitive(text),
        Update::Block(block) => match block.steps() {
            [ActionBlockStep::Click { target, .. }] => target_risk(target) || blank(),
            [ActionBlockStep::PressKey { chord }] => chord.iter().any(|key| sensitive(key)),
            [ActionBlockStep::TypeText { text }] => sensitive(text),
            [_] => false,
            _ => true,
        },
        _ => false,
    }
}

#[cfg(test)]
mod ptbr_tests {
    use super::*;

    #[test]
    fn portuguese_commands_chatter_and_repeat_classify_cleanly() {
        let local = LocalDecider::default();
        assert_eq!(
            local.classify("Por favor, abra o Bloco de Notas", &[]),
            AddressabilityVerdict::Command
        );
        assert_eq!(
            local.classify("Você pode clicar em Salvar?", &[]),
            AddressabilityVerdict::Command
        );
        assert_eq!(
            local.classify("de novo", &["abra o Bloco de Notas".into()]),
            AddressabilityVerdict::Command
        );
        assert_eq!(
            local.classify("tira print", &[]),
            AddressabilityVerdict::Command
        );
        assert_eq!(
            local.classify("Obrigado!", &[]),
            AddressabilityVerdict::Ignore
        );
        assert_eq!(local.classify("Olá", &[]), AddressabilityVerdict::Ignore);
        assert!(sensitive("Excluir arquivo"));
        assert!(sensitive("Apague o arquivo"));
        assert!(sensitive("Exclua isso"));
        assert!(sensitive("Enviar pagamento"));
        assert!(sensitive("Confirme o pagamento"));
        assert!(sensitive("Envie o e-mail"));
    }
}

#[cfg(test)]
mod safety_regression_tests {
    use super::*;

    #[test]
    fn native_navigation_ignores_generic_expected_effect_words_and_loading_splashes() {
        let splash = Arc::new(RgbaImage::from_pixel(
            64,
            48,
            image::Rgba([32, 32, 32, 255]),
        ));
        for (intent, target) in [
            ("launch_app", "Notepad"),
            ("focus_window", "Editor"),
            ("open_url", "https://example.com"),
        ] {
            let input = RiskInput {
                update: Update::SemanticAction {
                    intent: intent.into(),
                    target: target.into(),
                    expected_effect:
                        "The app may ask to confirm, allow access, reset an unknown setting".into(),
                },
                frame: Some(splash.clone()),
            };
            assert!(!risky(&input), "{intent}");
        }
        for update in [
            Update::Ready(Action::Move {
                target: Target::Point(crate::desktop::NormPoint { x: 0.5, y: 0.5 }),
            }),
            Update::Ready(Action::Scroll {
                target: Target::Point(crate::desktop::NormPoint { x: 0.5, y: 0.5 }),
                delta: 1,
            }),
        ] {
            assert!(!risky(&RiskInput {
                update,
                frame: Some(splash.clone()),
            }));
        }
    }

    #[test]
    fn native_navigation_still_escalates_password_and_destructive_effects() {
        for effect in [
            "enter the password",
            "delete the selected file",
            "pay the invoice",
            "send the message",
            "publish the page",
        ] {
            assert!(
                risky(&RiskInput {
                    update: Update::SemanticAction {
                        intent: "launch_app".into(),
                        target: "Notepad".into(),
                        expected_effect: effect.into(),
                    },
                    frame: None,
                }),
                "{effect}"
            );
        }
    }

    #[test]
    fn a_changed_ui_region_confirms_without_requiring_a_full_frame_luminance_shift() {
        let before = RgbaImage::from_pixel(640, 480, image::Rgba([0, 0, 0, 255]));
        let mut after = before.clone();
        for y in 180..300 {
            for x in 220..380 {
                after.put_pixel(x, y, image::Rgba([255, 255, 255, 255]));
            }
        }
        assert!(matches!(
            compare(&before, &after),
            Verdict::Confirmed { .. }
        ));
    }

    #[test]
    fn sensitive_detects_camel_case_and_uppercase_acronym_identifiers() {
        assert!(sensitive("BuyNowButton"));
        assert!(sensitive("DeleteAccount"));
        assert!(sensitive("URLDeleteAccount"));
        assert!(sensitive("UIAPasswordField"));
        assert!(sensitive("HTTPSendRequest"));
        assert!(!sensitive("OpenLibraryTab"));
        assert!(!sensitive("URLAddressBar"));
    }
}
