//! Post-session reports: compact diagnostics and a private, sanitized timeline.
use serde::{Deserialize, Serialize};
use std::{fs, path::PathBuf};

use crate::{config::Provider, paths};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionEndReason {
    UserStop,
    IdleTimeout,
    PanicStop,
    ConnectionFailed,
    MicrophoneFailed,
    Reconfigured,
    AppExit,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticEventKind {
    SessionStarted,
    ProviderReady,
    ProviderFailed,
    SocketClosed,
    MicOpened,
    MicFailed,
    UserSpeechDetected,
    UserSpeechFinal,
    ModelTurnStarted,
    ModelTurnEnded,
    ActionStarted,
    ActionSucceeded,
    ActionUnverified,
    ActionFailed,
    ActionCancelled,
    ConfirmationRequested,
    ConfirmationApproved,
    ConfirmationRejected,
    UserTakeover,
    MemoryRecalled,
    MemorySaved,
    VoiceSttFinal,
    VoiceLlmFirstToken,
    VoiceTtsFirstAudio,
    VoiceFirstPlayed,
    VoiceToAction,
    LocalCommand,
    ModelRequest,
    EouCommitted,
    EouInference,
    UiaPrefetched,
    SessionEnded,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiagnosticEvent {
    pub at_ms: u64,
    pub kind: DiagnosticEventKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changed: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionReportTotals {
    pub turns: u32,
    pub actions: u32,
    pub action_failures: u32,
    pub action_cancellations: u32,
    pub point_fallbacks: u32,
    #[serde(default)]
    pub coordinate_clicks: u32,
    pub unchanged_actions: u32,
    pub confirmations: u32,
    pub confirmation_rejections: u32,
    pub takeovers: u32,
    pub disconnects: u32,
    pub memory_recalls: u32,
    pub memory_saves: u32,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub estimated_usd: Option<f64>,
    pub dropped_events: u32,
    #[serde(default)]
    pub local_commands: u32,
    #[serde(default)]
    pub local_fallbacks: u32,
    #[serde(default)]
    pub model_requests: u32,
    #[serde(default)]
    pub loop_blocked: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionReportInput {
    pub session_id: String,
    pub started_at: u64,
    pub ended_at: u64,
    pub end_reason: SessionEndReason,
    pub app_version: String,
    pub os: String,
    pub provider: Provider,
    pub model: String,
    pub totals: SessionReportTotals,
    pub events: Vec<DiagnosticEvent>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionReportSummary {
    pub id: String,
    pub started_at: u64,
    pub ended_at: u64,
    pub end_reason: SessionEndReason,
    pub provider: Provider,
    pub model: String,
    pub duration_ms: u64,
    pub actions: u32,
    pub friction_count: u32,
    pub estimated_usd: Option<f64>,
    pub md_path: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionDiagnostic {
    pub code: String,
    pub severity: String,
    pub count: u32,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionReport {
    pub schema_version: u8,
    pub summary: SessionReportSummary,
    pub totals: SessionReportTotals,
    pub diagnostics: Vec<SessionDiagnostic>,
    pub events: Vec<DiagnosticEvent>,
    pub markdown: String,
}

pub fn reports_dir() -> PathBuf {
    paths::data_dir().join("reports")
}

fn event_count(events: &[DiagnosticEvent], kind: DiagnosticEventKind) -> u32 {
    events
        .iter()
        .filter(|e| e.kind == kind)
        .count()
        .min(u32::MAX as usize) as u32
}

fn diagnostic(code: &str, severity: &str, count: u32, message: &str) -> SessionDiagnostic {
    SessionDiagnostic {
        code: code.into(),
        severity: severity.into(),
        count,
        message: message.into(),
    }
}

/// The command went out and nobody saw the result. It may well be done, so it is not a failure.
fn unanswered(code: &str) -> Option<&'static str> {
    Some(match code {
        "partly_done" => "a ação parou no meio",
        "invoke_uncertain" => "o programa não confirmou o clique",
        "launch_timeout" => "o programa demorou para abrir",
        "window_minimized_to_tray" => "a janela foi para perto do relógio em vez de fechar",
        "window_save_dialog" => "a janela fez uma pergunta antes de fechar",
        "window_close_timeout" => "a janela demorou para fechar",
        "window_state_timeout" | "window_snap_timeout" => "o Windows não confirmou a mudança da janela",
        _ => return None,
    })
}

/// Nothing was done. A code without words here stays out of the text.
fn refused(code: &str) -> Option<&'static str> {
    Some(match code {
        "target_not_found" => "o item não foi encontrado na tela",
        "stale_frame" => "a tela mudou antes da ação",
        "focus_changed" => "outra janela estava na frente",
        "elevated_target" => "a janela está aberta como administrador",
        "not_editable" => "não havia campo de texto selecionado",
        "focus_unverified" => "o Windows não informou em qual campo escrever",
        "guard_unavailable" => "o monitor de mouse e teclado estava desligado",
        "app_not_found" => "o programa não foi encontrado neste computador",
        "catalogue_unavailable" => "o Windows não mostrou a lista de programas",
        "focus_denied" => "o Windows não trouxe a janela para a frente",
        "shell_rejected" => "o Windows não abriu o programa ou o link",
        _ => return None,
    })
}

/// " Motivo: …" for the events of one kind, or nothing when no cause is known.
fn why(events: &[DiagnosticEvent], kind: DiagnosticEventKind, words: fn(&str) -> Option<&'static str>) -> String {
    let mut causes = Vec::new();
    for cause in events.iter().filter(|e| e.kind == kind).filter_map(|e| words(e.reason_code.as_deref()?)) {
        if !causes.contains(&cause) {
            causes.push(cause);
        }
    }
    if causes.is_empty() { String::new() } else { format!(" Motivo: {}.", causes.join("; ")) }
}

/// The page counts every action without a good answer as failed, also the ones whose result nobody knows.
fn settle(input: &mut SessionReportInput) {
    for event in &mut input.events {
        if event.kind == DiagnosticEventKind::ActionFailed && event.reason_code.as_deref().and_then(unanswered).is_some() {
            event.kind = DiagnosticEventKind::ActionUnverified;
            input.totals.action_failures = input.totals.action_failures.saturating_sub(1);
        }
    }
}

pub fn diagnose(input: &SessionReportInput) -> Vec<SessionDiagnostic> {
    let mut out = Vec::new();
    let ready_ms = input
        .events
        .iter()
        .find(|e| e.kind == DiagnosticEventKind::ProviderReady)
        .map(|e| e.at_ms);
    let failures = event_count(&input.events, DiagnosticEventKind::ProviderFailed);
    let mic_failures = event_count(&input.events, DiagnosticEventKind::MicFailed);
    // A provider renews a long connection by itself. Only a drop says something about the network.
    let drops = input
        .events
        .iter()
        .filter(|e| e.kind == DiagnosticEventKind::SocketClosed)
        .filter(|e| !matches!(e.code.as_deref(), Some("planned_renewal" | "go_away")))
        .count() as u32;
    if let Some(ms) = ready_ms.filter(|ms| *ms >= 5_000) {
        out.push(diagnostic("connection_delay", "warning", 1, &format!("A conexão levou {:.1} s para ficar pronta. Verifique a rede e a disponibilidade do provedor.", ms as f64 / 1000.0)));
    }
    if failures > 0 {
        out.push(diagnostic("provider_failure", "error", failures, "O provedor apresentou falha durante a sessão. Confira a conexão e as credenciais configuradas."));
    }
    if mic_failures > 0 {
        out.push(diagnostic("microphone_failure", "error", mic_failures, "O microfone não pôde ser iniciado. Confira o dispositivo selecionado e as permissões de áudio."));
    }
    if drops >= 2 {
        out.push(diagnostic(
            "frequent_disconnects",
            "warning",
            drops,
            "A conexão caiu várias vezes. Confira a estabilidade da rede.",
        ));
    }
    let action_durations: Vec<u64> = input
        .events
        .iter()
        .filter(|e| {
            e.kind == DiagnosticEventKind::ActionSucceeded
                || e.kind == DiagnosticEventKind::ActionFailed
        })
        // These take as long as the program or the page needs.
        .filter(|e| !matches!(e.code.as_deref(), Some("wait" | "open_app" | "open_url")))
        .filter_map(|e| e.duration_ms)
        .collect();
    let slow = action_durations.iter().filter(|&&d| d >= 2_500).count() as u32;
    let average = if action_durations.is_empty() {
        0
    } else {
        action_durations.iter().sum::<u64>() / action_durations.len() as u64
    };
    if slow > 0 || average >= 1_200 {
        let fact = if slow > 0 { "Uma ou mais ações levaram mais de 2,5 s." } else { "As ações levaram em média mais de 1 s." };
        let message = format!("{fact} Dizer o nome do item como ele aparece na tela pode ajudar.");
        out.push(diagnostic("slow_actions", "warning", slow.max(1), &message));
    }
    let actions = input.totals.actions;
    if input.totals.point_fallbacks >= 2
        && actions > 0
        && (input.totals.point_fallbacks as f64 / actions as f64) >= 0.40
    {
        out.push(diagnostic("point_fallback_rate", "warning", input.totals.point_fallbacks, "Muitas vezes o LowFly não achou o item pelo nome e clicou pela posição na tela. Diga o nome como ele aparece na tela."));
    }
    if input.totals.unchanged_actions >= 2 {
        out.push(diagnostic("unchanged_actions", "warning", input.totals.unchanged_actions, "Várias ações não mudaram nada visível na tela. Confira se a janela certa estava na frente."));
    }
    // A repetition that LowFly stopped was never tried.
    let failed = input
        .events
        .iter()
        .filter(|e| e.kind == DiagnosticEventKind::ActionFailed && e.reason_code.as_deref() != Some("loop_blocked"))
        .count() as u32;
    let failure_count = input.totals.action_failures.max(failed);
    let cause = why(&input.events, DiagnosticEventKind::ActionFailed, refused);
    if actions >= 3 && (failure_count as f64 / actions as f64) >= 0.25 {
        let advice = if cause.is_empty() { " Tente dividir o pedido em etapas menores." } else { &cause };
        let message = format!("Uma parte considerável das ações falhou.{advice}");
        out.push(diagnostic("action_failure_rate", "warning", failure_count, &message));
    } else if failure_count > 0 {
        let message = format!("Houve falha isolada em uma ou mais ações.{cause}");
        out.push(diagnostic("action_failure", "warning", failure_count, &message));
    }
    let unconfirmed = input.events.iter().filter_map(|e| unanswered(e.reason_code.as_deref()?)).count() as u32;
    if unconfirmed > 0 {
        let cause = why(&input.events, DiagnosticEventKind::ActionUnverified, unanswered);
        let message = format!("Uma ou mais ações ficaram sem confirmação de que deram certo.{cause}");
        out.push(diagnostic("action_unconfirmed", "info", unconfirmed, &message));
    }
    if input.totals.action_cancellations >= 2 {
        out.push(diagnostic(
            "action_cancellations",
            "info",
            input.totals.action_cancellations,
            "Algumas ações foram canceladas antes de terminar.",
        ));
    }
    if input.totals.takeovers >= 3 {
        out.push(diagnostic("repeated_user_takeover", "info", input.totals.takeovers, "Você retomou o controle várias vezes; aguarde a ação terminar ou faça pedidos menores."));
    }
    if input.totals.confirmation_rejections >= 2 {
        out.push(diagnostic("confirmation_rejections", "info", input.totals.confirmation_rejections, "Várias confirmações foram recusadas ou ficaram sem resposta. Revise o pedido para deixar claro o resultado esperado."));
    }
    let duration = input.ended_at.saturating_sub(input.started_at);
    let worked = input.totals.turns + input.totals.actions + input.totals.local_commands > 0;
    if ready_ms.is_none() || (duration < 10_000 && !worked) {
        out.push(diagnostic(
            "short_session",
            "info",
            1,
            "A sessão foi curta ou não chegou a ficar pronta; talvez valha tentar novamente.",
        ));
    }
    out
}

fn safe_code(value: &str) -> Option<&str> {
    (!value.is_empty()
        && value.len() <= 48
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'))
    .then_some(value)
}

fn safe_events(events: &[DiagnosticEvent]) -> Vec<DiagnosticEvent> {
    events
        .iter()
        .map(|e| DiagnosticEvent {
            at_ms: e.at_ms,
            kind: e.kind.clone(),
            code: e.code.as_deref().and_then(safe_code).map(str::to_owned),
            reason_code: e
                .reason_code
                .as_deref()
                .and_then(safe_code)
                .map(str::to_owned),
            source: e.source.as_deref().and_then(|s| {
                let clean: String = s.chars().filter(|c| !c.is_control()).take(48).collect();
                (!clean.trim().is_empty()).then_some(clean)
            }),
            changed: e.changed,
            duration_ms: e.duration_ms,
        })
        .collect()
}

fn reason(reason: &SessionEndReason) -> &'static str {
    match reason {
        SessionEndReason::UserStop => "user_stop",
        SessionEndReason::IdleTimeout => "idle_timeout",
        SessionEndReason::PanicStop => "panic_stop",
        SessionEndReason::ConnectionFailed => "connection_failed",
        SessionEndReason::MicrophoneFailed => "microphone_failed",
        SessionEndReason::Reconfigured => "reconfigured",
        SessionEndReason::AppExit => "app_exit",
    }
}

fn plural(count: u32, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

fn reason_label(reason: &SessionEndReason) -> &'static str {
    match reason {
        SessionEndReason::UserStop => "Parada pelo usuário",
        SessionEndReason::IdleTimeout => "Tempo ocioso",
        SessionEndReason::PanicStop => "Parada de emergência",
        SessionEndReason::ConnectionFailed => "Falha de conexão",
        SessionEndReason::MicrophoneFailed => "Falha no microfone",
        SessionEndReason::Reconfigured => "Reconfigurado",
        SessionEndReason::AppExit => "App fechado",
    }
}

fn latency_rows(events: &[DiagnosticEvent], stages: &[(&str, DiagnosticEventKind)]) -> String {
    let mut rows = String::new();
    for (label, kind) in stages {
        let mut samples: Vec<_> = events.iter()
            .filter(|e| e.kind == *kind)
            .filter_map(|e| e.duration_ms)
            .collect();
        if samples.is_empty() {
            continue;
        }
        samples.sort_unstable();
        let percentile = |p: usize| samples[(samples.len() * p).div_ceil(100) - 1];
        rows.push_str(&format!("| {label} | {} | {} ms | {} ms |\n", samples.len(), percentile(50), percentile(95)));
    }
    rows
}

pub fn render_markdown(
    input: &SessionReportInput,
    summary: &SessionReportSummary,
    diagnostics: &[SessionDiagnostic],
    events: &[DiagnosticEvent],
) -> String {
    let duration = summary.duration_ms as f64 / 1000.0;
    let started_at = format_unix_ms(input.started_at);
    let ended_at = format_unix_ms(input.ended_at);
    let cost = input
        .totals
        .estimated_usd
        .map(|v| format!("${v:.4}"))
        .unwrap_or_else(|| "Não disponível".into());
    let mut md = format!(
        "---\ntags: [lowfly, relatorio]\ntitle: Relatório de sessão {id}\nstartedAt: {start}\nendedAt: {finish}\nendReason: {end}\n---\n\n# Relatório de sessão\n\n> Resumo local da sessão. A linha do tempo contém apenas eventos técnicos; nenhum texto falado ou digitado é incluído.\n\n## Resumo\n\n| Métrica | Valor |\n|---|---:|\n| Início | {start} |\n| Fim | {finish} |\n| Duração | {duration:.1} s |\n| Encerramento | {end_label} |\n| Provedor / modelo | {provider} / {model} |\n| Versão / sistema | {version} / {os} |\n| Turnos | {turns} |\n| Ações (falhas / canceladas) | {actions} ({fails} / {cancelled}) |\n| Alternativas por ponto | {points} |\n| Cliques por coordenada | {coord_clicks} |\n| Ações sem mudança | {unchanged} |\n| Confirmações (recusadas ou sem resposta) | {confirms} ({rejects}) |\n| Retomadas de controle | {takeovers} |\n| Reconexões | {disconnects} |\n| Memórias (consultas / salvas) | {memory_recalls} / {memory_saves} |\n| Tokens (entrada / saída) | {itokens} / {otokens} |\n| Custo estimado | {cost} |\n| Eventos descartados | {dropped} |\n",
        id = summary.id,
        start = started_at,
        finish = ended_at,
        end = reason(&input.end_reason),
        end_label = reason_label(&input.end_reason),
        provider = provider_label(&input.provider),
        model = md_escape(&input.model),
        version = md_escape(&input.app_version),
        os = md_escape(&input.os),
        turns = input.totals.turns,
        actions = input.totals.actions,
        fails = input.totals.action_failures,
        cancelled = input.totals.action_cancellations,
        points = input.totals.point_fallbacks,
        coord_clicks = input.totals.coordinate_clicks,
        unchanged = input.totals.unchanged_actions,
        confirms = input.totals.confirmations,
        rejects = input.totals.confirmation_rejections,
        takeovers = input.totals.takeovers,
        disconnects = input.totals.disconnects,
        memory_recalls = input.totals.memory_recalls,
        memory_saves = input.totals.memory_saves,
        itokens = input.totals.input_tokens,
        otokens = input.totals.output_tokens,
        cost = cost,
        dropped = input.totals.dropped_events
    );
    md.push_str("\n## Pontos de melhoria detectados\n\n");
    if diagnostics.is_empty() {
        md.push_str("Nenhum atrito recorrente foi detectado nesta sessão.\n");
    }
    for d in diagnostics {
        let severity = match d.severity.as_str() {
            "error" => "Erro",
            "warning" => "Atenção",
            _ => "Aviso",
        };
        md.push_str(&format!(
            "- **{severity}** ({}): {}\n",
            plural(d.count, "ocorrência", "ocorrências"),
            d.message
        ));
    }
    let stage_summary = [
        ("Transcrição pronta", DiagnosticEventKind::VoiceSttFinal),
        ("Primeira resposta do modelo", DiagnosticEventKind::VoiceLlmFirstToken),
        ("Primeiro áudio da voz", DiagnosticEventKind::VoiceTtsFirstAudio),
        ("Primeiro som tocado", DiagnosticEventKind::VoiceFirstPlayed),
        ("Do fim da fala até a primeira ação", DiagnosticEventKind::VoiceToAction),
    ];
    let voice_rows = latency_rows(events, &stage_summary);
    if !voice_rows.is_empty() {
        md.push_str("\n## Latência de voz\n\nMetade das vezes levou até o p50; 95% das vezes, até o p95.\n\n| Etapa | Amostras | p50 | p95 |\n|---|---:|---:|---:|\n");
        md.push_str(&voice_rows);
    }
    let t = &input.totals;
    let routed: String = [
        ("No computador", t.local_commands),
        ("Enviados ao modelo", t.model_requests),
        ("Desses, tentados antes no computador", t.local_fallbacks),
    ]
    .iter()
    .filter(|(_, count)| *count > 0)
    .map(|(label, count)| format!("- {label}: {}\n", plural(*count, "pedido", "pedidos")))
    .collect();
    if !routed.is_empty() {
        md.push_str("\n## Quem resolveu cada pedido\n\n");
        md.push_str(&routed);
    }
    if t.loop_blocked > 0 {
        md.push_str(&format!("\nRepetições bloqueadas: {}\n", t.loop_blocked));
    }
    let local_rows = latency_rows(events, &[
        ("Reconhecimento do comando", DiagnosticEventKind::LocalCommand),
        ("Silêncio até fechar a fala", DiagnosticEventKind::EouCommitted),
        ("Detector de fim de fala", DiagnosticEventKind::EouInference),
        ("Leitura antecipada da janela", DiagnosticEventKind::UiaPrefetched),
    ]);
    if !local_rows.is_empty() {
        md.push_str("\n## Tempos no computador\n\n| Etapa | Amostras | p50 | p95 |\n|---|---:|---:|---:|\n");
        md.push_str(&local_rows);
    }
    md.push_str("\n## Linha do tempo técnica\n\n| Tempo | Evento | Código | Origem | Duração | Mudou a tela |\n|---:|---|---|---|---:|---|\n");
    for e in events {
        let code = match (
            e.code.as_deref().and_then(safe_code),
            e.reason_code.as_deref().and_then(safe_code),
        ) {
            (Some(c), Some(r)) => format!("{c} ({r})"),
            (Some(c), None) => c.to_owned(),
            (None, Some(r)) => r.to_owned(),
            (None, None) => "—".to_owned(),
        };
        let source = e
            .source
            .as_deref()
            .map(md_escape)
            .unwrap_or_else(|| "—".into());
        md.push_str(&format!(
            "| {:.2} s | `{}` | `{}` | {} | {} | {} |\n",
            e.at_ms as f64 / 1000.0,
            event_name(&e.kind),
            code,
            source,
            e.duration_ms
                .map(|v| format!("{v} ms"))
                .unwrap_or_else(|| "—".into()),
            e.changed
                .map(|v| if v { "Sim" } else { "Não" })
                .unwrap_or("—")
        ));
    }
    md
}

fn format_unix_ms(ms: u64) -> String {
    let seconds = ms / 1_000;
    let days = (seconds / 86_400) as i64;
    let z = days + 719_468;
    let era = (if z >= 0 { z } else { z - 146_096 }) / 146_097;
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let mut year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = month_prime + if month_prime < 10 { 3 } else { -9 };
    year += i64::from(month <= 2);
    let day_seconds = seconds % 86_400;
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02}.{:03} UTC",
        day_seconds / 3_600,
        (day_seconds / 60) % 60,
        day_seconds % 60,
        ms % 1_000
    )
}

fn md_escape(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .replace('|', "\\|")
        .replace('`', "'")
}
fn provider_label(p: &Provider) -> &'static str {
    match p {
        Provider::Gemini => "Gemini",
        Provider::Openai => "OpenAI",
        Provider::Xai => "xAI",
        Provider::Anthropic => "Anthropic",
        Provider::Openrouter => "OpenRouter",
        Provider::Groq => "Groq",
        Provider::Ollama => "Ollama",
        Provider::Custom => "Personalizado",
    }
}
fn event_name(k: &DiagnosticEventKind) -> &'static str {
    match k {
        DiagnosticEventKind::SessionStarted => "sessão iniciada",
        DiagnosticEventKind::ProviderReady => "provedor pronto",
        DiagnosticEventKind::ProviderFailed => "falha do provedor",
        DiagnosticEventKind::SocketClosed => "conexão encerrada",
        DiagnosticEventKind::MicOpened => "microfone aberto",
        DiagnosticEventKind::MicFailed => "falha do microfone",
        DiagnosticEventKind::UserSpeechDetected => "fala detectada",
        DiagnosticEventKind::UserSpeechFinal => "fala finalizada",
        DiagnosticEventKind::ModelTurnStarted => "turno iniciado",
        DiagnosticEventKind::ModelTurnEnded => "turno encerrado",
        DiagnosticEventKind::ActionStarted => "ação iniciada",
        DiagnosticEventKind::ActionSucceeded => "ação concluída",
        DiagnosticEventKind::ActionUnverified => "ação sem confirmação",
        DiagnosticEventKind::ActionFailed => "ação falhou",
        DiagnosticEventKind::ActionCancelled => "ação cancelada",
        DiagnosticEventKind::ConfirmationRequested => "confirmação solicitada",
        DiagnosticEventKind::ConfirmationApproved => "confirmação aprovada",
        DiagnosticEventKind::ConfirmationRejected => "confirmação recusada ou sem resposta",
        DiagnosticEventKind::UserTakeover => "controle retomado",
        DiagnosticEventKind::MemoryRecalled => "memória consultada",
        DiagnosticEventKind::MemorySaved => "memória salva",
        DiagnosticEventKind::VoiceSttFinal => "transcrição pronta",
        DiagnosticEventKind::VoiceLlmFirstToken => "primeira resposta do modelo",
        DiagnosticEventKind::VoiceTtsFirstAudio => "primeiro áudio da voz",
        DiagnosticEventKind::VoiceFirstPlayed => "primeiro som tocado",
        DiagnosticEventKind::VoiceToAction => "do fim da fala até a primeira ação",
        DiagnosticEventKind::LocalCommand => "comando reconhecido no computador",
        DiagnosticEventKind::ModelRequest => "pedido enviado ao modelo",
        DiagnosticEventKind::EouCommitted => "silêncio até fechar a fala",
        DiagnosticEventKind::EouInference => "detector de fim de fala",
        DiagnosticEventKind::UiaPrefetched => "janela lida antecipadamente",
        DiagnosticEventKind::SessionEnded => "sessão encerrada",
    }
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 96
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}
fn make_id(input: &SessionReportInput) -> String {
    let short: String = input
        .session_id
        .bytes()
        .filter(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-')
        .take(16)
        .map(char::from)
        .collect();
    format!(
        "{}_{}",
        input.started_at,
        if short.is_empty() { "session" } else { &short }
    )
}
static ATOMIC_WRITE_NONCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn atomic_write(path: &std::path::Path, text: &str) -> Result<(), String> {
    use std::io::Write;
    let parent = path
        .parent()
        .ok_or_else(|| "Caminho de relatório inválido.".to_owned())?;
    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let seq = ATOMIC_WRITE_NONCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = parent.join(format!(".lowfly-{}-{nanos}-{seq}.tmp", std::process::id()));
    {
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .map_err(|e| e.to_string())?;
        if let Err(e) = f.write_all(text.as_bytes()) {
            drop(f);
            let _ = fs::remove_file(&tmp);
            return Err(e.to_string());
        }
    }
    fs::rename(&tmp, path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        e.to_string()
    })
}

fn build(mut input: SessionReportInput, dir: &std::path::Path) -> Result<SessionReport, String> {
    let id = make_id(&input);
    if !valid_id(&id) {
        return Err("Identificador de sessão inválido.".into());
    }
    settle(&mut input);
    let events = safe_events(&input.events);
    let diagnostics = diagnose(&input);
    let summary = SessionReportSummary {
        id: id.clone(),
        started_at: input.started_at,
        ended_at: input.ended_at,
        end_reason: input.end_reason.clone(),
        provider: input.provider,
        model: input.model.clone(),
        duration_ms: input.ended_at.saturating_sub(input.started_at),
        actions: input.totals.actions,
        friction_count: diagnostics.len() as u32,
        estimated_usd: input.totals.estimated_usd,
        md_path: dir.join(format!("{id}.md")).to_string_lossy().into_owned(),
    };
    let markdown = render_markdown(&input, &summary, &diagnostics, &events);
    let report = SessionReport {
        schema_version: 1,
        summary,
        totals: input.totals,
        diagnostics,
        events,
        markdown,
    };
    let json = serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?;
    atomic_write(&dir.join(format!("{id}.json")), &json)?;
    atomic_write(&dir.join(format!("{id}.md")), &report.markdown)?;
    Ok(report)
}

fn should_mirror(config: &crate::config::AppConfig, vault_root: &std::path::Path) -> bool {
    config.memory_enabled
        && config.mirror_reports
        && vault_root.is_dir()
        && !crate::vault::is_broad_vault(vault_root)
}

fn mirror_report_to_vault(
    vault_root: &std::path::Path,
    id: &str,
    markdown: &str,
) -> Result<(), String> {
    if !valid_id(id) {
        return Err("Identificador de relatório inválido.".into());
    }
    let canonical_root = fs::canonicalize(vault_root).map_err(|e| e.to_string())?;
    let vault = canonical_root.join("Relatorios");
    if let Ok(meta) = fs::symlink_metadata(&vault) {
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err("Pasta de relatórios inválida.".into());
        }
    } else {
        fs::create_dir_all(&vault).map_err(|e| e.to_string())?;
    }
    let canonical_dir = fs::canonicalize(&vault).map_err(|e| e.to_string())?;
    if !canonical_dir.starts_with(&canonical_root) {
        return Err("Pasta de relatórios fora do vault.".into());
    }
    atomic_write(&canonical_dir.join(format!("{id}.md")), markdown)
}

#[tauri::command]
pub fn report_save(
    shell: tauri::State<'_, crate::Shell>,
    input: SessionReportInput,
) -> Result<SessionReportSummary, String> {
    let report = build(input, &reports_dir())?;
    // Mirror only into an existing, non-broad vault when both memory and report mirroring are enabled.
    let config = shell.config();
    if let Some(vault_root) = crate::vault::resolve_vault_root(&config)
        && should_mirror(&config, &vault_root)
    {
        let _ = mirror_report_to_vault(&vault_root, &report.summary.id, &report.markdown);
    }
    Ok(report.summary)
}

fn filename_timestamp(name: &str) -> u64 {
    name.split('_')
        .next()
        .and_then(|prefix| prefix.parse::<u64>().ok())
        .unwrap_or(0)
}

fn list_reports_dir(dir: &std::path::Path, limit: usize) -> Result<Vec<SessionReportSummary>, String> {
    let mut entries = Vec::new();
    if !dir.exists() || limit == 0 {
        return Ok(entries);
    }
    let mut candidates = Vec::new();
    for item in fs::read_dir(dir).map_err(|e| e.to_string())? {
        let item = item.map_err(|e| e.to_string())?;
        let path = item.path();
        if path.extension().and_then(|v| v.to_str()) != Some("json") {
            continue;
        }
        let name = path
            .file_name()
            .and_then(|v| v.to_str())
            .unwrap_or_default()
            .to_owned();
        let mtime = item
            .metadata()
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_nanos());
        candidates.push((filename_timestamp(&name), mtime, name, path));
    }
    candidates.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)).then_with(|| b.2.cmp(&a.2)));
    for (_, _, _, path) in candidates {
        if entries.len() >= limit {
            break;
        }
        if let Ok(text) = fs::read_to_string(path)
            && let Ok(report) = serde_json::from_str::<SessionReport>(&text)
            && valid_id(&report.summary.id)
        {
            entries.push(report.summary);
        }
    }
    entries.sort_by(|a, b| {
        b.started_at
            .cmp(&a.started_at)
            .then_with(|| b.id.cmp(&a.id))
    });
    entries.truncate(limit);
    Ok(entries)
}

#[tauri::command]
pub fn report_list(limit: Option<u32>) -> Result<Vec<SessionReportSummary>, String> {
    list_reports_dir(&reports_dir(), limit.unwrap_or(100).min(100) as usize)
}

#[tauri::command]
pub fn report_read(id: String) -> Result<SessionReport, String> {
    if !valid_id(&id) {
        return Err("Identificador de relatório inválido.".into());
    }
    let text = fs::read_to_string(reports_dir().join(format!("{id}.json")))
        .map_err(|e| format!("Não consegui ler o relatório: {e}"))?;
    let report: SessionReport =
        serde_json::from_str(&text).map_err(|e| format!("Relatório inválido: {e}"))?;
    if report.summary.id != id {
        return Err("Identificador do relatório não corresponde ao arquivo.".into());
    }
    Ok(report)
}

#[tauri::command]
pub fn open_reports_dir() -> Result<(), String> {
    let dir = reports_dir();
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    crate::win32::shell_open(&dir.to_string_lossy())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> SessionReportInput {
        SessionReportInput {
            session_id: "abc-123".into(),
            started_at: 1000,
            ended_at: 21_000,
            end_reason: SessionEndReason::UserStop,
            app_version: "1.0".into(),
            os: "Windows".into(),
            provider: Provider::Gemini,
            model: "flash".into(),
            totals: SessionReportTotals {
                turns: 2,
                actions: 4,
                action_failures: 1,
                action_cancellations: 2,
                point_fallbacks: 2,
                coordinate_clicks: 1,
                unchanged_actions: 2,
                confirmations: 2,
                confirmation_rejections: 2,
                takeovers: 3,
                disconnects: 2,
                memory_recalls: 0,
                memory_saves: 0,
                input_tokens: 10,
                output_tokens: 20,
                estimated_usd: Some(0.01),
                dropped_events: 0,
                local_commands: 0,
                local_fallbacks: 0,
                model_requests: 0,
                loop_blocked: 0,
            },
            events: vec![
                DiagnosticEvent {
                    at_ms: 8000,
                    kind: DiagnosticEventKind::ProviderReady,
                    code: None,
                    reason_code: None,
                    source: None,
                    changed: None,
                    duration_ms: None,
                },
                DiagnosticEvent {
                    at_ms: 9000,
                    kind: DiagnosticEventKind::ActionSucceeded,
                    code: Some("click".into()),
                    reason_code: None,
                    source: Some("uia".into()),
                    changed: Some(true),
                    duration_ms: Some(3000),
                },
            ],
        }
    }
    fn event(kind: DiagnosticEventKind, code: &str, reason_code: Option<&str>) -> DiagnosticEvent {
        DiagnosticEvent {
            at_ms: 10_000,
            kind,
            code: Some(code.into()),
            reason_code: reason_code.map(str::to_owned),
            source: None,
            changed: Some(false),
            duration_ms: Some(500),
        }
    }
    fn message(diagnostics: &[SessionDiagnostic], code: &str) -> Option<String> {
        diagnostics.iter().find(|d| d.code == code).map(|d| d.message.clone())
    }
    #[test]
    fn legacy_totals_default_to_zero() {
        let mut legacy = serde_json::to_value(fixture()).unwrap();
        for key in ["localCommands", "localFallbacks", "modelRequests"] {
            legacy["totals"].as_object_mut().unwrap().remove(key).unwrap();
        }
        let input: SessionReportInput = serde_json::from_value(legacy).unwrap();
        assert_eq!(input.totals, fixture().totals);
    }

    #[test]
    fn routing_metrics_use_nearest_rank_without_command_text() {
        let mut input = fixture();
        let event = input.events[0].clone();
        input.totals.local_commands = 3;
        for ms in [7, 30, 2] {
            input.events.push(DiagnosticEvent {
                kind: DiagnosticEventKind::LocalCommand,
                duration_ms: Some(ms),
                ..event.clone()
            });
        }
        let dir = std::env::temp_dir().join(format!("lowfly-routing-{}", std::process::id()));
        let report = build(input, &dir).unwrap();
        assert!(report.markdown.contains("## Quem resolveu cada pedido"));
        assert!(report.markdown.contains("| Reconhecimento do comando | 3 | 7 ms | 30 ms |"));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn loop_blocks_are_kept() {
        let mut value = serde_json::to_value(fixture()).unwrap();
        value["totals"]["loopBlocked"] = 2.into();
        let input: SessionReportInput = serde_json::from_value(value).unwrap();
        assert_eq!(serde_json::to_value(input).unwrap()["totals"]["loopBlocked"], 2);
    }

    #[test]
    fn routing_section_is_plain_portuguese_without_zeros() {
        let dir = std::env::temp_dir().join(format!("lowfly-plain-{}", std::process::id()));
        let mut input = fixture();
        input.totals.local_commands = 1;
        input.totals.model_requests = 4;
        let markdown = build(input.clone(), &dir).unwrap().markdown;
        assert!(markdown.contains("- No computador: 1 pedido\n- Enviados ao modelo: 4 pedidos\n\n"));
        input.totals.local_fallbacks = 2;
        let markdown = build(input.clone(), &dir).unwrap().markdown;
        assert!(markdown.contains("- Enviados ao modelo: 4 pedidos\n- Desses, tentados antes no computador: 2 pedidos\n"));
        assert!(markdown.contains("| Encerramento | Parada pelo usuário |"));

        input.totals.local_commands = 0;
        input.totals.local_fallbacks = 0;
        input.totals.model_requests = 0;
        input.events.push(DiagnosticEvent {
            kind: DiagnosticEventKind::EouInference,
            duration_ms: Some(12),
            ..input.events[0].clone()
        });
        let markdown = build(input, &dir).unwrap().markdown;
        assert!(!markdown.contains("Quem resolveu"));
        assert!(markdown.contains("## Tempos no computador"));
        assert!(markdown.contains("| Detector de fim de fala | 1 | 12 ms | 12 ms |"));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn diagnostics_use_plain_words_and_plurals() {
        let input = fixture();
        let dir = std::env::temp_dir().join(format!("lowfly-plural-{}", std::process::id()));
        let report = build(input.clone(), &dir).unwrap();
        let lines = |count| {
            render_markdown(&input, &report.summary, &[diagnostic("slow_actions", "warning", count, "Lento.")], &[])
        };
        assert!(lines(1).contains("- **Atenção** (1 ocorrência): Lento."));
        assert!(lines(3).contains("- **Atenção** (3 ocorrências): Lento."));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn percentiles_for_zero_one_and_two_samples() {
        let stage = [("x", DiagnosticEventKind::LocalCommand)];
        let sample = |ms| DiagnosticEvent {
            kind: DiagnosticEventKind::LocalCommand,
            duration_ms: Some(ms),
            ..fixture().events[0].clone()
        };
        assert_eq!(latency_rows(&[], &stage), "");
        assert_eq!(latency_rows(&[sample(5)], &stage), "| x | 1 | 5 ms | 5 ms |\n");
        assert_eq!(latency_rows(&[sample(900), sample(100)], &stage), "| x | 2 | 100 ms | 900 ms |\n");
    }

    #[test]
    fn validates_ids() {
        assert!(valid_id("20261227-211500_abc-123"));
        assert!(!valid_id("../secret"));
        assert!(!valid_id(""));
    }
    #[test]
    fn makes_diagnostics() {
        let mut input = fixture();
        input.events.push(event(DiagnosticEventKind::SocketClosed, "socket_closed", None));
        input.events.push(event(DiagnosticEventKind::SocketClosed, "error", None));
        let d = diagnose(&input);
        let codes: Vec<_> = d.iter().map(|v| v.code.as_str()).collect();
        assert!(codes.contains(&"connection_delay"));
        assert!(codes.contains(&"frequent_disconnects"));
        assert!(codes.contains(&"slow_actions"));
        assert!(codes.contains(&"point_fallback_rate"));
        assert!(codes.contains(&"action_cancellations"));
    }
    #[test]
    fn wait_does_not_trigger_slow_actions() {
        let mut input = fixture();
        input.events = vec![DiagnosticEvent {
            at_ms: 1000,
            kind: DiagnosticEventKind::ActionSucceeded,
            code: Some("wait".into()),
            reason_code: None,
            source: None,
            changed: None,
            duration_ms: Some(3084),
        }];
        assert!(!diagnose(&input)
            .iter()
            .any(|diagnostic| diagnostic.code == "slow_actions"));

        input.events[0].code = Some("click".into());
        input.events[0].duration_ms = Some(3000);
        assert!(diagnose(&input)
            .iter()
            .any(|diagnostic| diagnostic.code == "slow_actions"));
    }
    #[test]
    fn opening_a_program_or_a_page_is_not_a_slow_action() {
        let mut input = fixture();
        input.events = vec![event(DiagnosticEventKind::ActionSucceeded, "open_app", None)];
        input.events[0].duration_ms = Some(3000);
        assert_eq!(message(&diagnose(&input), "slow_actions"), None);
    }
    #[test]
    fn one_slow_action_is_not_hidden_behind_a_quick_average() {
        let mut input = fixture();
        input.events = vec![event(DiagnosticEventKind::ActionSucceeded, "click", None); 21];
        for (i, event) in input.events.iter_mut().enumerate() {
            event.duration_ms = Some(if i == 7 { 2600 } else { 200 });
        }
        let text = message(&diagnose(&input), "slow_actions").unwrap();
        assert!(text.starts_with("Uma ou mais ações levaram mais de 2,5 s."), "{text}");
    }
    #[test]
    fn a_failure_is_explained_in_words() {
        let mut input = fixture();
        for reason in ["target_not_found", "target_not_found", "elevated_target", "from_a_newer_version"] {
            input.events.push(event(DiagnosticEventKind::ActionFailed, "click", Some(reason)));
        }
        let why = " Motivo: o item não foi encontrado na tela; a janela está aberta como administrador.";
        for (actions, code) in [(40, "action_failure"), (4, "action_failure_rate")] {
            input.totals.actions = actions;
            let text = message(&diagnose(&input), code).unwrap();
            assert!(text.ends_with(why), "{text}");
        }
    }
    #[test]
    fn an_action_nobody_saw_finish_is_not_a_failure() {
        let dir = std::env::temp_dir().join(format!("lowfly-unknown-{}", std::process::id()));
        let mut input = fixture();
        input.totals.actions = 2;
        input.totals.action_failures = 2;
        for reason in ["window_save_dialog", "app_not_found"] {
            input.events.push(event(DiagnosticEventKind::ActionFailed, "window", Some(reason)));
        }
        let report = build(input, &dir).unwrap();
        assert_eq!(report.totals.action_failures, 1);
        let failed = message(&report.diagnostics, "action_failure").unwrap();
        assert!(failed.ends_with("Motivo: o programa não foi encontrado neste computador."), "{failed}");
        let unknown = message(&report.diagnostics, "action_unconfirmed").unwrap();
        assert!(unknown.ends_with("sem confirmação de que deram certo. Motivo: a janela fez uma pergunta antes de fechar."), "{unknown}");
        assert!(report.markdown.contains("| `ação sem confirmação` | `window (window_save_dialog)` |"));
        let _ = fs::remove_dir_all(dir);
    }
    #[test]
    fn a_blocked_repetition_is_not_a_failed_action() {
        let mut input = fixture();
        input.totals.action_failures = 0;
        for _ in 0..3 {
            input.events.push(event(DiagnosticEventKind::ActionFailed, "loop_blocked", Some("loop_blocked")));
        }
        assert!(!diagnose(&input).iter().any(|d| d.code.starts_with("action_failure")));
    }
    #[test]
    fn a_connection_renewed_on_purpose_is_not_a_drop() {
        let mut input = fixture();
        input.totals.disconnects = 3;
        input.events.push(event(DiagnosticEventKind::SocketClosed, "planned_renewal", None));
        input.events.push(event(DiagnosticEventKind::SocketClosed, "go_away", None));
        input.events.push(event(DiagnosticEventKind::SocketClosed, "socket_closed", None));
        assert_eq!(message(&diagnose(&input), "frequent_disconnects"), None);
    }
    #[test]
    fn a_quick_session_that_worked_is_no_problem() {
        let mut input = fixture();
        input.ended_at = input.started_at + 9_000;
        assert_eq!(message(&diagnose(&input), "short_session"), None);
        input.totals.turns = 0;
        input.totals.actions = 0;
        assert!(message(&diagnose(&input), "short_session").is_some());
    }
    #[test]
    fn mirror_respects_flags_and_broad_folders() {
        let dir = std::env::temp_dir().join(format!("lowfly-mirror-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let mut cfg = crate::config::AppConfig::default();
        assert!(should_mirror(&cfg, &dir));
        cfg.mirror_reports = false;
        assert!(!should_mirror(&cfg, &dir));
        cfg.mirror_reports = true;
        cfg.memory_enabled = false;
        assert!(!should_mirror(&cfg, &dir));
        cfg.memory_enabled = true;
        assert!(!should_mirror(&cfg, std::path::Path::new("C:\\")));
        let _ = fs::remove_dir_all(dir);
    }
    #[test]
    fn renders_sanitized_markdown() {
        let input = fixture();
        let d = diagnose(&input);
        let safe = safe_events(&input.events);
        let summary = SessionReportSummary {
            id: make_id(&input),
            started_at: input.started_at,
            ended_at: input.ended_at,
            end_reason: input.end_reason.clone(),
            provider: input.provider,
            model: input.model.clone(),
            duration_ms: 20_000,
            actions: input.totals.actions,
            friction_count: d.len() as u32,
            estimated_usd: input.totals.estimated_usd,
            md_path: "x.md".into(),
        };
        let md = render_markdown(&input, &summary, &d, &safe);
        assert!(md.contains("tags: [lowfly, relatorio]"));
        assert!(md.contains("| Cliques por coordenada | 1 |"));
        assert!(md.contains("Pontos de melhoria detectados"));
        assert!(!md.contains("transcript"));
    }
    #[test]
    fn deserializes_legacy_totals_without_coordinate_clicks() {
        let legacy = r#"{
            "turns": 1,
            "actions": 2,
            "actionFailures": 0,
            "actionCancellations": 0,
            "pointFallbacks": 1,
            "unchangedActions": 0,
            "confirmations": 0,
            "confirmationRejections": 0,
            "takeovers": 0,
            "disconnects": 0,
            "memoryRecalls": 0,
            "memorySaves": 0,
            "inputTokens": 10,
            "outputTokens": 20,
            "estimatedUsd": null,
            "droppedEvents": 0
        }"#;
        let totals: SessionReportTotals = serde_json::from_str(legacy).unwrap();
        assert_eq!(totals.coordinate_clicks, 0);
        assert_eq!(totals.point_fallbacks, 1);
    }
    #[test]
    fn deserializes_legacy_event_without_reason_code() {
        let legacy = r#"{"atMs": 500, "kind": "action_failed", "code": "click"}"#;
        let event: DiagnosticEvent = serde_json::from_str(legacy).unwrap();
        assert_eq!(event.reason_code, None);
        assert_eq!(event.code.as_deref(), Some("click"));
    }
    #[test]
    fn save_list_read_roundtrip_temp_dir() {
        let dir = std::env::temp_dir().join(format!("lowfly-reports-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let report = build(fixture(), &dir).unwrap();
        let mut second_input = fixture();
        second_input.session_id = "def-456".into();
        second_input.started_at = 2000;
        let second = build(second_input, &dir).unwrap();
        let text = fs::read_to_string(dir.join(format!("{}.json", report.summary.id))).unwrap();
        let loaded: SessionReport = serde_json::from_str(&text).unwrap();
        assert_eq!(loaded.summary, report.summary);
        assert_eq!(loaded.markdown, report.markdown);
        let listed = list_reports_dir(&dir, 1).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, second.summary.id);
        assert_eq!(list_reports_dir(&dir, 100).unwrap().len(), 2);
        let _ = fs::remove_dir_all(&dir);
    }
    #[test]
    fn atomic_write_uses_exclusive_temp_and_mirrors_contained() {
        let dir = std::env::temp_dir().join(format!("lowfly-atomic-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let target = dir.join("123_abc.md");
        let legacy_tmp = dir.join("123_abc.md.tmp");
        fs::write(&legacy_tmp, "keep-untouched").unwrap();
        atomic_write(&target, "novo conteudo").unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), "novo conteudo");
        assert_eq!(fs::read_to_string(&legacy_tmp).unwrap(), "keep-untouched");
        let leftover_lowfly_tmp = fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .any(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                name.starts_with(".lowfly-") && name.ends_with(".tmp")
            });
        assert!(!leftover_lowfly_tmp);

        mirror_report_to_vault(&dir, "123_abc", "# Relatorio").unwrap();
        assert_eq!(
            fs::read_to_string(dir.join("Relatorios").join("123_abc.md")).unwrap(),
            "# Relatorio"
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
