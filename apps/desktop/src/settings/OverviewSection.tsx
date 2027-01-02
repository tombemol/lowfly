import { useEffect, useMemo, useState } from "react";
import { activeModel, CATALOG, isModelCompatibleWithAuth } from "../providers/catalog.ts";
import { formatDateTimePtBr, formatDuration, formatMs, formatUsd, percentile } from "../shared/format.ts";
import type { AppConfig, ResponseMode, SessionReport, VoiceReplies } from "../shared/types.ts";
import type { SectionId } from "./App.tsx";
import { isReady, loadReportDetails, missingEar, modelProbeKey, probeModel, readReport, useStore, update } from "./store.ts";
import { Icon, Keys, Segmented, Status, type Tone } from "./ui.tsx";

const RESPONSE_MODES: { value: ResponseMode; label: string }[] = [
  { value: "both", label: "Voz + texto" },
  { value: "voice", label: "Só voz" },
  { value: "text", label: "Só texto" },
];

function responseModePatch(voiceReplies: VoiceReplies, next: ResponseMode): Partial<AppConfig> {
  if (next === "both") {
    return {
      responseMode: "both",
      captions: true,
      ...(voiceReplies === "off" ? { voiceReplies: "short" as const } : {}),
    };
  }
  if (next === "voice") {
    return {
      responseMode: "voice",
      captions: false,
      ...(voiceReplies === "off" ? { voiceReplies: "short" as const } : {}),
    };
  }
  return { responseMode: "text", captions: true };
}

export function OverviewSection({ onNavigate }: { onNavigate: (tab: SectionId) => void }) {
  const state = useStore();
  const config = state.config!;
  const { vault, vaultNotes, reports, guard, modelProbes, checks } = state;

  const [sampleDetails, setSampleDetails] = useState<SessionReport[]>([]);
  const recentIds = useMemo(() => reports.slice(0, 5).map((r) => r.id), [reports]);
  const recentIdsKey = recentIds.join("|");

  useEffect(() => {
    if (recentIds.length === 0) {
      setSampleDetails([]);
      return;
    }
    let alive = true;
    void loadReportDetails(recentIds).then((details) => {
      if (alive) setSampleDetails(details);
    });
    return () => {
      alive = false;
    };
  }, [recentIdsKey]);

  const provider = CATALOG[config.provider];
  const model = activeModel(config);
  const ready = isReady(provider.id);
  const compatible = isModelCompatibleWithAuth(provider.id, model.id, config.openaiAuth);
  const earMissing = missingEar(state);
  const isChatGpt = provider.id === "openai" && config.openaiAuth === "chatgpt";
  const probe = modelProbes[modelProbeKey(provider.id, model.id)];
  const currentCheck = checks[provider.id];

  const latencies = useMemo(() => {
    const actionDurations: number[] = [];
    const voiceDurations: number[] = [];
    for (const rep of sampleDetails) {
      for (const ev of rep.events) {
        if (typeof ev.durationMs !== "number" || !Number.isFinite(ev.durationMs)) continue;
        if (ev.kind === "action_succeeded") actionDurations.push(ev.durationMs);
        if (ev.kind === "voice_first_played") voiceDurations.push(ev.durationMs);
      }
    }
    return {
      actionP50: percentile(actionDurations, 50),
      voiceP50: percentile(voiceDurations, 50),
    };
  }, [sampleDetails]);

  const hero = useMemo((): { tone: Tone; title: string; detail: string; primaryAction: { label: string; tab: SectionId } } => {
    if (guard?.lastError) {
      return {
        tone: "bad",
        title: "Monitor de mouse e teclado com erro",
        detail: "Sem ele, o LowFly não clica nem digita. Feche e abra o LowFly de novo.",
        primaryAction: { label: "Abrir Controle", tab: "controle" },
      };
    }
    if (!ready) {
      return {
        tone: "warn",
        title: "Configuração pendente",
        detail: provider.needsKey
          ? `Adicione uma chave para ${provider.name} começar a operar.`
          : `Informe o endereço do servidor de ${provider.name}.`,
        primaryAction: { label: "Configurar modelo", tab: "modelo" },
      };
    }
    if (!model.id || !compatible) {
      return {
        tone: "warn",
        title: "Escolha um modelo compatível",
        detail: !model.id
          ? `Nenhum modelo selecionado para ${provider.name}.`
          : `O modelo salvo não funciona com login ChatGPT.`,
        primaryAction: { label: "Ajustar modelo", tab: "modelo" },
      };
    }
    if (earMissing) {
      return {
        tone: "warn",
        title: "Falta chave para transcrição de voz",
        detail: `Adicione uma chave ${CATALOG[earMissing].name} ou use Whisper local para ouvir você.`,
        primaryAction: { label: "Resolver voz", tab: "modelo" },
      };
    }
    if (currentCheck?.status === "fail") {
      return {
        tone: "bad",
        title: "Falha ao validar o provedor",
        detail: currentCheck.message,
        primaryAction: { label: "Revisar chave", tab: "modelo" },
      };
    }
    if (vault?.isBroadFolder) {
      return {
        tone: "warn",
        title: "Pasta da Vault muito ampla",
        detail: "A pasta atual pode conter muitos arquivos pessoais. Escolha uma pasta dedicada para a memória.",
        primaryAction: { label: "Revisar Memória", tab: "memoria" },
      };
    }
    return {
      tone: "ok",
      title: "Pronto para operar",
      detail: `${provider.name} · ${model.label}${isChatGpt ? " (ChatGPT)" : ""}`,
      primaryAction: { label: "Abrir Relatórios", tab: "relatorios" },
    };
  }, [guard, ready, provider, model, compatible, earMissing, currentCheck, vault, isChatGpt]);

  const secondaryAlerts: { tone: Tone; text: string; actionLabel: string; tab: SectionId }[] = [];
  if (vault?.isBroadFolder && hero.primaryAction.tab !== "memoria") {
    secondaryAlerts.push({
      tone: "warn",
      text: "A Vault está apontando para uma pasta ampla. Recomendamos usar uma pasta dedicada.",
      actionLabel: "Revisar Memória",
      tab: "memoria",
    });
  }

  const noteCount = vault?.noteCount ?? vaultNotes?.recentNotes.length ?? 0;
  const activeRoutines = config.routines.filter((r) => r.enabled).length;
  const responseMode: ResponseMode = config.voiceReplies === "off" ? "text" : (config.responseMode ?? "both");

  return (
    <div className="overview-grid">
      <section className={`mc-hero mc-hero--${hero.tone}`} aria-label="Status geral do LowFly">
        <div className="mc-hero-main">
          <div className="mc-hero-heading">
            <Status tone={hero.tone} live>{hero.title}</Status>
            {hero.tone === "ok" && probe?.status === "ok" && (
              <span className="badge badge--ok">Ping {formatMs(probe.ms)}</span>
            )}
            {probe?.status === "fail" && (
              <span className="badge badge--bad">Ping falhou</span>
            )}
          </div>
          <p className="mc-hero-detail">{hero.detail}</p>
        </div>

        <div className="mc-hero-actions">
          <button
            type="button"
            className="primary with-icon"
            disabled={!ready || !model.id || probe?.status === "testing"}
            onClick={() => (ready && model.id ? void probeModel(provider.id) : onNavigate("modelo"))}
          >
            <Icon name="play" size={14} />
            {probe?.status === "testing" ? "Testando…" : "Testar modelo"}
          </button>
          <button type="button" onClick={() => onNavigate("relatorios")}>Abrir Relatórios</button>
          <button type="button" onClick={() => onNavigate("rotinas")}>Configurar Rotinas</button>
          {hero.primaryAction.tab !== "relatorios" && hero.primaryAction.tab !== "rotinas" && (
            <button type="button" className="link" onClick={() => onNavigate(hero.primaryAction.tab)}>
              {hero.primaryAction.label}
            </button>
          )}
        </div>
      </section>

      {secondaryAlerts.map((alert) => (
        <div key={alert.tab} className={`inline-alert inline-alert--${alert.tone}`}>
          <Status tone={alert.tone}>{alert.text}</Status>
          <button type="button" className="link" onClick={() => onNavigate(alert.tab)}>{alert.actionLabel}</button>
        </div>
      ))}

      <section className="kpi-grid" aria-label="Indicadores principais">
        <button type="button" className="kpi-card" onClick={() => onNavigate("modelo")}>
          <span className="kpi-label">
            <Icon name="key" size={15} />
            Provedor ativo
          </span>
          <strong className="kpi-value">{provider.name}</strong>
          <span className="kpi-meta">{model.label || "Sem modelo"}</span>
        </button>

        <button type="button" className="kpi-card" onClick={() => onNavigate("relatorios")}>
          <span className="kpi-label">
            <Icon name="chart" size={15} />
            Latência ação p50
          </span>
          <strong className="kpi-value kpi-num">{formatMs(latencies.actionP50)}</strong>
          <span className="kpi-meta">
            Voz p50: {formatMs(latencies.voiceP50)}
          </span>
        </button>

        <button type="button" className="kpi-card" onClick={() => onNavigate("memoria")}>
          <span className="kpi-label">
            <Icon name="book" size={15} />
            Memória Vault
          </span>
          <strong className="kpi-value kpi-num">{noteCount} {noteCount === 1 ? "nota" : "notas"}</strong>
          <span className="kpi-meta">
            {config.memoryEnabled
              ? vault?.isBroadFolder ? "Pasta ampla · revisar" : "Ativa · local"
              : "Desativada"}
          </span>
        </button>

        <button type="button" className="kpi-card" onClick={() => onNavigate("rotinas")}>
          <span className="kpi-label">
            <Icon name="zap" size={15} />
            Rotinas ativas
          </span>
          <strong className="kpi-value kpi-num">
            {activeRoutines} / {config.routines.length}
          </strong>
          <span className="kpi-meta">
            {config.appRules.length} {config.appRules.length === 1 ? "regra de app" : "regras de app"}
          </span>
        </button>
      </section>

      <section className="quick-bar" aria-label="Controles rápidos">
        <div className="quick-item quick-item--wide">
          <span className="quick-label">Modo de resposta</span>
          <Segmented
            label="Modo de resposta"
            value={responseMode}
            options={RESPONSE_MODES}
            onChange={(next) => void update(responseModePatch(config.voiceReplies, next))}
          />
        </div>

        <label className="quick-toggle">
          <span className="quick-label">Somente local</span>
          <input
            className="switch"
            type="checkbox"
            role="switch"
            checked={config.localOnly}
            onChange={(e) => void update({ localOnly: e.target.checked })}
          />
        </label>

        <label className="quick-toggle">
          <span className="quick-label">Prévia SoM</span>
          <input
            className="switch"
            type="checkbox"
            role="switch"
            checked={config.somOverlayPreview}
            onChange={(e) => void update({ somOverlayPreview: e.target.checked })}
          />
        </label>

        <button type="button" className="quick-hotkey" onClick={() => onNavigate("controle")}>
          <span className="quick-label">Atalho principal</span>
          <Keys combo={config.hotkey} />
        </button>
      </section>

      <section className="block overview-sessions">
        <div className="block-head">
          <h2>Sessões recentes</h2>
          {reports.length > 0 && (
            <button type="button" className="link" onClick={() => onNavigate("relatorios")}>
              Ver todos os relatórios
            </button>
          )}
        </div>

        {reports.length === 0 ? (
          <div className="empty-card">
            <p className="hint">Nenhuma sessão registrada ainda.</p>
            <p className="hint">
              Pressione <Keys combo={config.hotkey} /> em qualquer janela para começar.
            </p>
          </div>
        ) : (
          <ul className="session-mini-list">
            {reports.slice(0, 5).map((item) => (
              <li key={item.id}>
                <button
                  type="button"
                  className="session-mini-item"
                  onClick={() => {
                    void readReport(item.id);
                    onNavigate("relatorios");
                  }}
                >
                  <span className="session-mini-main">
                    <strong>{formatDateTimePtBr(item.startedAt)}</strong>
                    <span className="hint">{item.provider} / {item.model}</span>
                  </span>
                  <span className="session-mini-stats">
                    <span className="kpi-num">{formatDuration(item.durationMs)}</span>
                    <span className="kpi-num">{item.actions} {item.actions === 1 ? "ação" : "ações"}</span>
                    <span className={`badge ${item.frictionCount > 0 ? "badge--warn" : "badge--ok"}`}>
                      {item.frictionCount} {item.frictionCount === 1 ? "atrito" : "atritos"}
                    </span>
                    <span className="kpi-num value">{formatUsd(item.estimatedUsd)}</span>
                  </span>
                </button>
              </li>
            ))}
          </ul>
        )}
      </section>
    </div>
  );
}
