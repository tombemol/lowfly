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

pub fn diagnose(input: &SessionReportInput) -> Vec<SessionDiagnostic> {
    let mut out = Vec::new();
    let ready_ms = input
        .events
        .iter()
        .find(|e| e.kind == DiagnosticEventKind::ProviderReady)
        .map(|e| e.at_ms);
    let failures = event_count(&input.events, DiagnosticEventKind::ProviderFailed);
    let mic_failures = event_count(&input.events, DiagnosticEventKind::MicFailed);
    let disconnects = input.totals.disconnects.max(event_count(
        &input.events,
        DiagnosticEventKind::SocketClosed,
    ));
    if let Some(ms) = ready_ms.filter(|ms| *ms >= 5_000) {
        out.push(diagnostic("connection_delay", "warning", 1, &format!("A conexão levou {:.1} s para ficar pronta. Verifique a rede e a disponibilidade do provedor.", ms as f64 / 1000.0)));
    }
    if failures > 0 {
        out.push(diagnostic("provider_failure", "error", failures, "O provedor apresentou falha durante a sessão. Confira a conexão e as credenciais configuradas."));
    }
    if mic_failures > 0 {
        out.push(diagnostic("microphone_failure", "error", mic_failures, "O microfone não pôde ser iniciado. Confira o dispositivo selecionado e as permissões de áudio."));
    }
    if disconnects >= 2 {
        out.push(diagnostic(
            "frequent_disconnects",
            "warning",
            disconnects,
            "A conexão caiu ou foi reconectada várias vezes. Confira a estabilidade da rede e o tamanho da sessão.",
        ));
    }
    let action_durations: Vec<u64> = input
        .events
        .iter()
        .filter(|e| {
            e.kind == DiagnosticEventKind::ActionSucceeded
                || e.kind == DiagnosticEventKind::ActionFailed
        })
        .filter(|e| e.code.as_deref() != Some("wait"))
        .filter_map(|e| e.duration_ms)
        .collect();
    let slow = action_durations.iter().filter(|&&d| d >= 2_500).count() as u32;
    let average = if action_durations.is_empty() {
        0
    } else {
        action_durations.iter().sum::<u64>() / action_durations.len() as u64
    };
    if slow > 0 || average >= 1_200 {
        out.push(diagnostic(
            "slow_actions",
            "warning",
            slow.max(1),
            &format!(
                "As ações levaram em média {:.1} s. Alvos mais claros na tela podem ajudar.",
                average as f64 / 1000.0
            ),
        ));
    }
    let actions = input.totals.actions;
    if input.totals.point_fallbacks >= 2
        && actions > 0
        && (input.totals.point_fallbacks as f64 / actions as f64) >= 0.40
    {
        out.push(diagnostic("point_fallback_rate", "warning", input.totals.point_fallbacks, "Muitas ações com rótulo caíram em coordenadas da tela. Descreva o alvo com mais precisão ou use look com SoM."));
    }
    if input.totals.unchanged_actions >= 2 {
        out.push(diagnostic("unchanged_actions", "warning", input.totals.unchanged_actions, "Várias ações não produziram uma mudança visível. Confira se o alvo e o estado da janela estão corretos (ou use look com zoom/SoM)."));
    }
    let failure_count = input
        .totals
        .action_failures
        .max(event_count(&input.events, DiagnosticEventKind::ActionFailed));
    if actions >= 3 && (failure_count as f64 / actions as f64) >= 0.25 {
        out.push(diagnostic(
            "action_failure_rate",
            "warning",
            failure_count,
            "Uma parte considerável das ações falhou. Tente dividir o pedido em etapas menores.",
        ));
    } else if failure_count > 0 {
        let mut unique_reasons = Vec::new();
        for reason_code in input
            .events
            .iter()
            .filter(|e| e.kind == DiagnosticEventKind::ActionFailed)
            .filter_map(|e| e.reason_code.as_deref().and_then(safe_code))
        {
            if !unique_reasons.contains(&reason_code) {
                unique_reasons.push(reason_code);
            }
        }
        let message = if unique_reasons.is_empty() {
            "Houve falha isolada em uma ou mais ações durante a sessão.".into()
        } else {
            format!(
                "Houve falha isolada em uma ou mais ações (motivo: {}).",
                unique_reasons.join(", ")
            )
        };
        out.push(diagnostic("action_failure", "warning", failure_count, &message));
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
        out.push(diagnostic("confirmation_rejections", "info", input.totals.confirmation_rejections, "Várias confirmações foram recusadas. Revise o pedido para deixar claro o resultado esperado."));
    }
    let duration = input.ended_at.saturating_sub(input.started_at);
    if duration < 10_000 || ready_ms.is_none() {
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
        "---\ntags: [lowfly, relatorio]\ntitle: Relatório de sessão {id}\nstartedAt: {start}\nendedAt: {finish}\nendReason: {end}\n---\n\n# Relatório de sessão\n\n> Resumo local da sessão. A linha do tempo contém apenas eventos técnicos; nenhum texto falado ou digitado é incluído.\n\n## Resumo\n\n| Métrica | Valor |\n|---|---:|\n| Início | {start} |\n| Fim | {finish} |\n| Duração | {duration:.1} s |\n| Encerramento | `{end}` |\n| Provedor / modelo | {provider} / {model} |\n| Versão / sistema | {version} / {os} |\n| Turnos | {turns} |\n| Ações (falhas / canceladas) | {actions} ({fails} / {cancelled}) |\n| Alternativas por ponto | {points} |\n| Cliques por coordenada | {coord_clicks} |\n| Ações sem mudança | {unchanged} |\n| Confirmações (recusadas) | {confirms} ({rejects}) |\n| Retomadas de controle | {takeovers} |\n| Desconexões | {disconnects} |\n| Memórias (consultas / salvas) | {memory_recalls} / {memory_saves} |\n| Tokens (entrada / saída) | {itokens} / {otokens} |\n| Custo estimado | {cost} |\n| Eventos descartados | {dropped} |\n",
        id = summary.id,
        start = started_at,
        finish = ended_at,
        end = reason(&input.end_reason),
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
        md.push_str(&format!(
            "- **{}** ({}, {} ocorrência(s)): {}\n",
            d.code, d.severity, d.count, d.message
        ));
    }
    let stage_summary = [
        ("STT final", DiagnosticEventKind::VoiceSttFinal),
        ("1º token LLM", DiagnosticEventKind::VoiceLlmFirstToken),
        ("1º áudio TTS", DiagnosticEventKind::VoiceTtsFirstAudio),
        ("1ª amostra tocada", DiagnosticEventKind::VoiceFirstPlayed),
    ];
    let mut voice_rows = Vec::new();
    for (label, kind) in stage_summary {
        let mut samples: Vec<u64> = events
            .iter()
            .filter(|e| e.kind == kind)
            .filter_map(|e| e.duration_ms)
            .collect();
        if !samples.is_empty() {
            samples.sort_unstable();
            let p50 = samples[samples.len() / 2];
            let p95_idx = ((samples.len() * 95) / 100).min(samples.len() - 1);
            let p95 = samples[p95_idx];
            voice_rows.push(format!("| {label} | {} | {p50} ms | {p95} ms |\n", samples.len()));
        }
    }
    if !voice_rows.is_empty() {
        md.push_str("\n## Latência de voz (p50 / p95)\n\n| Etapa | Amostras | p50 | p95 |\n|---|---:|---:|---:|\n");
        for row in voice_rows {
            md.push_str(&row);
        }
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
        DiagnosticEventKind::ActionUnverified => "ação sem mudança",
        DiagnosticEventKind::ActionFailed => "ação falhou",
        DiagnosticEventKind::ActionCancelled => "ação cancelada",
        DiagnosticEventKind::ConfirmationRequested => "confirmação solicitada",
        DiagnosticEventKind::ConfirmationApproved => "confirmação aprovada",
        DiagnosticEventKind::ConfirmationRejected => "confirmação recusada",
        DiagnosticEventKind::UserTakeover => "controle retomado",
        DiagnosticEventKind::MemoryRecalled => "memória consultada",
        DiagnosticEventKind::MemorySaved => "memória salva",
        DiagnosticEventKind::VoiceSttFinal => "STT finalizado",
        DiagnosticEventKind::VoiceLlmFirstToken => "1º token LLM",
        DiagnosticEventKind::VoiceTtsFirstAudio => "1º áudio TTS",
        DiagnosticEventKind::VoiceFirstPlayed => "1ª amostra tocada",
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

fn build(input: SessionReportInput, dir: &std::path::Path) -> Result<SessionReport, String> {
    let id = make_id(&input);
    if !valid_id(&id) {
        return Err("Identificador de sessão inválido.".into());
    }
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
    #[test]
    fn validates_ids() {
        assert!(valid_id("20261227-211500_abc-123"));
        assert!(!valid_id("../secret"));
        assert!(!valid_id(""));
    }
    #[test]
    fn makes_diagnostics() {
        let d = diagnose(&fixture());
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
    fn isolated_action_failure_surfaces_reason_code() {
        let mut input = fixture();
        input.totals.actions = 10;
        input.totals.action_failures = 1;
        input.events.push(DiagnosticEvent {
            at_ms: 10_000,
            kind: DiagnosticEventKind::ActionFailed,
            code: Some("click".into()),
            reason_code: Some("target_not_found".into()),
            source: Some("uia".into()),
            changed: Some(false),
            duration_ms: Some(500),
        });
        let diag = diagnose(&input);
        let failure = diag.iter().find(|d| d.code == "action_failure").unwrap();
        assert_eq!(failure.count, 1);
        assert!(failure.message.contains("target_not_found"));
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
