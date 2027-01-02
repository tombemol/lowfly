import { useEffect, useMemo, useState } from "react";
import { shell } from "../shared/bridge.ts";
import { formatDateTimePtBr, formatDuration, formatMs, formatUsd, percentile } from "../shared/format.ts";
import type { DiagnosticEventKind, SessionDiagnostic, SessionEndReason, SessionReport } from "../shared/types.ts";
import type { SectionId } from "./App.tsx";
import { closeReport, loadReportDetails, openReportsDir, pushToast, readReport, refreshReports, useStore } from "./store.ts";
import { Icon, Status } from "./ui.tsx";

const END_REASON_LABELS: Record<SessionEndReason, string> = {
  user_stop: "Parada pelo usuário",
  idle_timeout: "Tempo ocioso",
  panic_stop: "Parada de emergência",
  connection_failed: "Falha de conexão",
  microphone_failed: "Falha no microfone",
  reconfigured: "Reconfigurado",
  app_exit: "App fechado",
};

const EVENT_LABELS: Record<DiagnosticEventKind, string> = {
  session_started: "Sessão iniciada",
  provider_ready: "Provedor pronto",
  provider_failed: "Provedor falhou",
  socket_closed: "Conexão fechada",
  mic_opened: "Microfone aberto",
  mic_failed: "Microfone falhou",
  user_speech_detected: "Fala detectada",
  user_speech_final: "Fala finalizada",
  model_turn_started: "Turno da IA iniciado",
  model_turn_ended: "Turno da IA concluído",
  action_started: "Ação iniciada",
  action_succeeded: "Ação concluída",
  action_unverified: "Ação sem confirmação",
  action_failed: "Ação falhou",
  action_cancelled: "Ação cancelada",
  confirmation_requested: "Confirmação pedida",
  confirmation_approved: "Confirmação aprovada",
  confirmation_rejected: "Confirmação recusada ou sem resposta",
  user_takeover: "Usuário assumiu",
  memory_recalled: "Memória consultada",
  memory_saved: "Memória salva",
  voice_stt_final: "Transcrição pronta",
  voice_llm_first_token: "Primeira resposta do modelo",
  voice_tts_first_audio: "Primeiro áudio da voz",
  voice_first_played: "Primeiro som tocado",
  voice_to_action: "Do fim da fala até a primeira ação",
  local_command: "Comando reconhecido no computador",
  model_request: "Enviado ao modelo",
  uia_prefetched: "Janela lida antecipadamente",
  eou_committed: "Silêncio até fechar a fala",
  eou_inference: "Detector de fim de fala",
  session_ended: "Sessão encerrada",
};

function diagnosticTarget(code: SessionDiagnostic["code"]): { tab: SectionId; label: string } {
  switch (code) {
    case "microphone_failure":
      return { tab: "voz", label: "Abrir Voz & Ditado" };
    case "connection_delay":
    case "frequent_disconnects":
    case "provider_failure":
      return { tab: "modelo", label: "Ver Modelo" };
    case "short_session":
      return { tab: "inicio", label: "Ver Início" };
    // The action codes, and any code a newer version writes.
    default:
      return { tab: "controle", label: "Abrir Controle" };
  }
}

type Scope = "local" | "remote" | "total";

const SCOPE_BADGES: Record<Scope, string> = { local: "Local", remote: "Rede/IA", total: "Total" };

interface MetricSummary {
  key: string;
  label: string;
  scope: Scope;
  count: number;
  p50: number | null;
  p95: number | null;
}

function PerfBarRow({ metric, scaleMax }: { metric: MetricSummary; scaleMax: number }) {
  const p50Pct = metric.p50 !== null && scaleMax > 0 ? Math.min(100, Math.max(2, (metric.p50 / scaleMax) * 100)) : 0;
  const p95Pct = metric.p95 !== null && scaleMax > 0 ? Math.min(100, Math.max(p50Pct, (metric.p95 / scaleMax) * 100)) : 0;
  return (
    <div className="perf-row">
      <div className="perf-row-head">
        <span className="perf-row-label">
          <span>{metric.label}</span>
          <span className={`badge ${metric.scope === "local" ? "badge--ok" : "badge--guide"}`}>
            {SCOPE_BADGES[metric.scope]}
          </span>
          <span className="hint perf-n">n={metric.count}</span>
        </span>
        <span className="perf-row-values kpi-num">
          p50 <strong>{formatMs(metric.p50)}</strong> · p95 <strong>{formatMs(metric.p95)}</strong>
        </span>
      </div>
      <div className="perf-bar" aria-hidden="true">
        <span className="perf-bar-p95" style={{ width: `${p95Pct}%` }} />
        <span
          className={`perf-bar-p50 perf-bar-p50--${metric.scope === "local" ? "local" : "remote"}`}
          style={{ width: `${p50Pct}%` }}
        />
      </div>
    </div>
  );
}

export function ReportsSection({ onNavigate }: { onNavigate?: (tab: SectionId) => void }) {
  const { reports, report } = useStore();
  const [details, setDetails] = useState<SessionReport[]>([]);
  const [loadingDetails, setLoadingDetails] = useState(false);
  const [query, setQuery] = useState("");
  const [onlyFriction, setOnlyFriction] = useState(false);
  const [copied, setCopied] = useState(false);
  const [showAllEvents, setShowAllEvents] = useState(false);

  useEffect(() => {
    void refreshReports();
  }, []);

  const topIds = useMemo(() => reports.slice(0, 15).map((r) => r.id), [reports]);
  const topIdsKey = topIds.join("|");

  useEffect(() => {
    if (topIds.length === 0) {
      setDetails([]);
      return;
    }
    let alive = true;
    setLoadingDetails(true);
    void loadReportDetails(topIds).then((loaded) => {
      if (alive) {
        setDetails(loaded);
        setLoadingDetails(false);
      }
    });
    return () => {
      alive = false;
    };
  }, [topIdsKey]);

  useEffect(() => {
    setShowAllEvents(false);
    setCopied(false);
  }, [report?.summary.id]);

  const navigate = (tab: SectionId) => {
    if (onNavigate) onNavigate(tab);
    else void shell.openSettings(tab);
  };

  const aggregates = useMemo(() => {
    let totalActions = 0;
    let totalFailures = 0;
    let totalUsd = 0;
    let hasUsd = false;
    let totalFriction = 0;
    for (const item of reports) {
      totalFriction += item.frictionCount;
      if (item.estimatedUsd !== null && Number.isFinite(item.estimatedUsd)) {
        totalUsd += item.estimatedUsd;
        hasUsd = true;
      }
    }
    const localActionMs: number[] = [];
    const recognizeMs: number[] = [];
    const silenceMs: number[] = [];
    const detectorMs: number[] = [];
    const prefetchMs: number[] = [];
    const toActionMs: number[] = [];
    const sttMs: number[] = [];
    const llmMs: number[] = [];
    const ttsMs: number[] = [];
    const firstPlayedMs: number[] = [];

    for (const rep of details) {
      totalActions += rep.totals.actions;
      totalFailures += rep.totals.actionFailures;
      for (const ev of rep.events) {
        if (typeof ev.durationMs !== "number" || !Number.isFinite(ev.durationMs)) continue;
        switch (ev.kind) {
          case "action_succeeded":
          case "action_failed":
          case "action_unverified":
            localActionMs.push(ev.durationMs);
            break;
          case "local_command":
            recognizeMs.push(ev.durationMs);
            break;
          case "eou_committed":
            silenceMs.push(ev.durationMs);
            break;
          case "eou_inference":
            detectorMs.push(ev.durationMs);
            break;
          case "uia_prefetched":
            prefetchMs.push(ev.durationMs);
            break;
          case "voice_to_action":
            toActionMs.push(ev.durationMs);
            break;
          case "voice_stt_final":
            sttMs.push(ev.durationMs);
            break;
          case "voice_llm_first_token":
            llmMs.push(ev.durationMs);
            break;
          case "voice_tts_first_audio":
            ttsMs.push(ev.durationMs);
            break;
          case "voice_first_played":
            firstPlayedMs.push(ev.durationMs);
            break;
          default:
            break;
        }
      }
    }

    const toMetric = (key: string, label: string, scope: Scope, samples: number[]): MetricSummary => ({
      key,
      label,
      scope,
      count: samples.length,
      p50: percentile(samples, 50),
      p95: percentile(samples, 95),
    });

    const measured = (metrics: MetricSummary[]) => metrics.filter((m) => m.count > 0);
    const localMetrics = measured([
      toMetric("action", "Ações executadas", "local", localActionMs),
      toMetric("recognize", "Reconhecimento do comando", "local", recognizeMs),
      toMetric("silence", "Silêncio até fechar a fala", "local", silenceMs),
      toMetric("detector", "Detector de fim de fala", "local", detectorMs),
      toMetric("prefetch", "Leitura antecipada da janela", "local", prefetchMs),
    ]);
    const remoteMetrics = measured([
      toMetric("stt", "Transcrição pronta", "remote", sttMs),
      toMetric("llm", "Primeira resposta do modelo", "remote", llmMs),
      toMetric("tts", "Primeiro áudio da voz", "remote", ttsMs),
      toMetric("played", "Primeiro som tocado", "remote", firstPlayedMs),
    ]);
    // Spans both: the silence wait, then either this computer or a model.
    const totalMetrics = measured([toMetric("to-action", "Do fim da fala até a primeira ação", "total", toActionMs)]);

    const successRate =
      totalActions > 0 ? Math.max(0, Math.min(100, ((totalActions - totalFailures) / totalActions) * 100)) : null;
    const maxP95 = Math.max(
      100,
      ...[...totalMetrics, ...localMetrics, ...remoteMetrics].map((m) => m.p95 ?? 0),
    );

    return {
      totalActions,
      successRate,
      totalUsd: hasUsd ? totalUsd : null,
      totalFriction,
      groups: [
        { title: "Do começo ao fim", metrics: totalMetrics },
        { title: "Neste computador", metrics: localMetrics },
        { title: "Rede / modelo de IA", metrics: remoteMetrics },
      ].filter((group) => group.metrics.length > 0),
      maxP95,
    };
  }, [reports, details]);

  const filteredReports = useMemo(() => {
    const q = query.trim().toLowerCase();
    return reports.filter((item) => {
      if (onlyFriction && item.frictionCount === 0) return false;
      if (!q) return true;
      const reason = END_REASON_LABELS[item.endReason] ?? item.endReason;
      return `${item.provider} ${item.model} ${reason}`.toLowerCase().includes(q);
    });
  }, [reports, query, onlyFriction]);

  async function copyMarkdown() {
    if (!report) return;
    try {
      await navigator.clipboard.writeText(report.markdown);
      setCopied(true);
      pushToast("ok", "Relatório copiado em Markdown.");
      window.setTimeout(() => setCopied(false), 1800);
    } catch {
      setCopied(false);
      pushToast("error", "Não consegui copiar o relatório para a área de transferência.");
    }
  }

  const visibleEvents = report
    ? showAllEvents ? report.events : report.events.slice(0, 80)
    : [];

  const requests = (n: number) => `${n} ${n === 1 ? "pedido" : "pedidos"}`;
  const routed = (
    [
      ["No computador", report?.totals.localCommands, requests],
      ["Enviados ao modelo", report?.totals.modelRequests, requests],
      ["Desses, tentados antes no computador", report?.totals.localFallbacks, requests],
      ["Repetições bloqueadas", report?.totals.loopBlocked, String],
    ] as const
  ).flatMap(([label, n, text]) => (n ? [{ label, value: text(n) }] : []));

  return (
    <div className="reports-layout">
      <section className="reports-kpi-grid" aria-label="Métricas agregadas">
        <div className="kpi-card kpi-card--static">
          <span className="kpi-label">Sessões</span>
          <strong className="kpi-value kpi-num">{reports.length}</strong>
          <span className="kpi-meta">{details.length} analisadas em detalhe</span>
        </div>
        <div className="kpi-card kpi-card--static">
          <span className="kpi-label">Ações sem falha</span>
          <strong className="kpi-value kpi-num">
            {aggregates.successRate !== null ? `${aggregates.successRate.toFixed(0)}%` : "—"}
          </strong>
          <span className="kpi-meta">{aggregates.totalActions} ações avaliadas</span>
        </div>
        <div className="kpi-card kpi-card--static">
          <span className="kpi-label">Custo estimado</span>
          <strong className="kpi-value kpi-num">{formatUsd(aggregates.totalUsd)}</strong>
          <span className="kpi-meta">Acumulado no histórico</span>
        </div>
        <div className="kpi-card kpi-card--static">
          <span className="kpi-label">Atritos</span>
          <strong className={`kpi-value kpi-num ${aggregates.totalFriction > 0 ? "text-warn" : "text-ok"}`}>
            {aggregates.totalFriction}
          </strong>
          <span className="kpi-meta">Ocorrências detectadas</span>
        </div>
      </section>

      <section className="perf-panel" aria-label="Distribuição de latência p50 e p95">
        <div className="block-head">
          <h2>Latência p50 / p95</h2>
          <div className="perf-legend">
            <span className="legend-chip"><i className="legend-p50" />p50</span>
            <span className="legend-chip"><i className="legend-p95" />p95</span>
            {loadingDetails && <span className="hint">Atualizando…</span>}
          </div>
        </div>
        <p className="hint">
          O p50 é o tempo típico: metade das vezes levou até ali. O p95 mostra os casos lentos: 95% levaram até ali.
        </p>

        {aggregates.groups.length === 0 ? (
          <p className="hint">Sem medições de tempo nas sessões analisadas.</p>
        ) : (
          <div className="perf-groups">
            {aggregates.groups.map((group) => (
              <div key={group.title} className="perf-group">
                <h3>{group.title}</h3>
                {group.metrics.map((metric) => (
                  <PerfBarRow key={metric.key} metric={metric} scaleMax={aggregates.maxP95} />
                ))}
              </div>
            ))}
          </div>
        )}
      </section>

      <section className="block">
        <div className="block-head">
          <h2>Sessões recentes</h2>
          <div className="action-row compact-actions">
            <button type="button" className="with-icon" onClick={() => void refreshReports()}>
              <Icon name="refresh" size={14} />
              Atualizar
            </button>
            <button type="button" className="with-icon" onClick={() => void openReportsDir()}>
              <Icon name="folder" size={14} />
              Abrir pasta
            </button>
          </div>
        </div>

        <div className="reports-toolbar">
          <label className="sr" htmlFor="reports-search">Filtrar relatórios</label>
          <input
            id="reports-search"
            type="text"
            placeholder="Filtrar por provedor, modelo ou motivo…"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
          />
          <button
            type="button"
            className={onlyFriction ? "filter-chip is-active" : "filter-chip"}
            aria-pressed={onlyFriction}
            onClick={() => setOnlyFriction((prev) => !prev)}
          >
            Com atritos
          </button>
        </div>

        {filteredReports.length === 0 ? (
          <div className="empty-card">
            <p className="hint">
              {reports.length === 0
                ? "Ainda não há relatórios de sessão."
                : "Nenhuma sessão corresponde ao filtro atual."}
            </p>
          </div>
        ) : (
          <ul className="report-list">
            {filteredReports.map((item) => {
              const selected = report?.summary.id === item.id;
              return (
                <li key={item.id}>
                  <button
                    type="button"
                    className="report-item"
                    aria-pressed={selected}
                    onClick={() => void readReport(item.id)}
                  >
                    <span className="report-item-top">
                      <strong>{formatDateTimePtBr(item.startedAt)}</strong>
                      <span className={`badge ${item.frictionCount > 0 ? "badge--warn" : "badge--ok"}`}>
                        {item.frictionCount} {item.frictionCount === 1 ? "atrito" : "atritos"}
                      </span>
                    </span>
                    <span className="report-item-meta">
                      <span>{item.provider} / {item.model}</span>
                      <span>{END_REASON_LABELS[item.endReason] ?? item.endReason}</span>
                    </span>
                    <span className="report-item-foot kpi-num">
                      <span>{formatDuration(item.durationMs)}</span>
                      <span>{item.actions} {item.actions === 1 ? "ação" : "ações"}</span>
                      <span>{formatUsd(item.estimatedUsd)}</span>
                    </span>
                  </button>
                </li>
              );
            })}
          </ul>
        )}
      </section>

      {report && (
        <section className="block report-detail" aria-label="Detalhe do relatório selecionado">
          <div className="block-head">
            <div>
              <h2>Sessão de {formatDateTimePtBr(report.summary.startedAt)}</h2>
              <p className="hint">
                {report.summary.provider} / {report.summary.model} · {END_REASON_LABELS[report.summary.endReason] ?? report.summary.endReason} · {formatDuration(report.summary.durationMs)}
              </p>
            </div>
            <div className="action-row compact-actions">
              <button type="button" className="primary with-icon" onClick={() => void copyMarkdown()}>
                <Icon name={copied ? "check" : "copy"} size={14} />
                {copied ? "Copiado!" : "Copiar relatório (Markdown)"}
              </button>
              <button type="button" className="with-icon" aria-label="Fechar relatório" onClick={closeReport}>
                <Icon name="x" size={14} />
                Fechar
              </button>
            </div>
          </div>

          <div className="totals-strip">
            <div><span>Turnos</span><strong className="kpi-num">{report.totals.turns}</strong></div>
            <div><span>Ações</span><strong className="kpi-num">{report.totals.actions}</strong></div>
            <div><span>Falhas</span><strong className="kpi-num">{report.totals.actionFailures}</strong></div>
            <div><span>Sem mudança</span><strong className="kpi-num">{report.totals.unchangedActions}</strong></div>
            <div><span>Reconexões</span><strong className="kpi-num">{report.totals.disconnects}</strong></div>
            <div><span>Custo</span><strong className="kpi-num">{formatUsd(report.totals.estimatedUsd)}</strong></div>
          </div>

          {routed.length > 0 && (
            <>
              <h3>Quem resolveu cada pedido</h3>
              <div className="totals-strip">
                {routed.map((item) => (
                  <div key={item.label}><span>{item.label}</span><strong className="kpi-num">{item.value}</strong></div>
                ))}
              </div>
            </>
          )}

          {report.diagnostics.length > 0 && (
            <div className="diagnostics">
              <h3>Pontos de melhoria detectados</h3>
              <div className="diag-grid">
                {report.diagnostics.map((item, index) => {
                  const target = diagnosticTarget(item.code);
                  return (
                    <article key={`${item.code}-${index}`} className={`diag-card diag-card--${item.severity}`}>
                      <Status
                        tone={item.severity === "error" ? "bad" : item.severity === "warning" ? "warn" : "idle"}
                      >
                        {item.message}
                      </Status>
                      <div className="diag-card-actions">
                        <button type="button" onClick={() => navigate(target.tab)}>
                          {target.label}
                        </button>
                        <button type="button" className="link" onClick={() => void openReportsDir()}>
                          Abrir pasta
                        </button>
                      </div>
                    </article>
                  );
                })}
              </div>
            </div>
          )}

          <div className="timeline-section">
            <h3>Linha do tempo ({report.events.length} eventos)</h3>
            {report.events.length === 0 ? (
              <p className="hint">Nenhum evento registrado nesta sessão.</p>
            ) : (
              <>
                <div className="timeline-wrap">
                  <table className="timeline-table">
                    <thead>
                      <tr>
                        <th>Tempo</th>
                        <th>Evento</th>
                        <th>Detalhe</th>
                        <th className="num-col">Duração</th>
                      </tr>
                    </thead>
                    <tbody>
                      {visibleEvents.map((ev, index) => {
                        const meta = [
                          ev.code,
                          ev.reasonCode,
                          ev.source && ev.source !== "-" ? ev.source.toUpperCase() : null,
                          ev.changed === false ? "sem mudança" : null,
                        ]
                          .filter(Boolean)
                          .join(" · ");
                        return (
                          <tr key={`${ev.atMs}-${ev.kind}-${index}`}>
                            <td className="kpi-num">{formatMs(ev.atMs)}</td>
                            <td>{EVENT_LABELS[ev.kind] ?? ev.kind}</td>
                            <td className="hint">{meta || "—"}</td>
                            <td className="num-col kpi-num">{formatMs(ev.durationMs)}</td>
                          </tr>
                        );
                      })}
                    </tbody>
                  </table>
                </div>
                {report.events.length > 80 && !showAllEvents && (
                  <button type="button" className="link more-events" onClick={() => setShowAllEvents(true)}>
                    Mostrar todos os {report.events.length} eventos
                  </button>
                )}
              </>
            )}
          </div>

          <details className="more markdown-details">
            <summary><Icon name="chevron" size={16} />Ver Markdown bruto</summary>
            <pre className="markdown-preview">{report.markdown}</pre>
          </details>
        </section>
      )}
    </div>
  );
}
