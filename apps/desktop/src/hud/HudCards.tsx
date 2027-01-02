import { useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import { inTauri, shell } from "../shared/bridge.ts";
import { formatDuration, formatUsd } from "../shared/format.ts";
import type { ConfirmRequest, EngineError, SessionReportSummary } from "../shared/types.ts";

function useReducedMotion(): boolean {
  const [reduced, setReduced] = useState(
    () => globalThis.matchMedia?.("(prefers-reduced-motion: reduce)").matches ?? false,
  );
  useEffect(() => {
    const mq = globalThis.matchMedia?.("(prefers-reduced-motion: reduce)");
    if (!mq) return;
    const onChange = (event: MediaQueryListEvent) => setReduced(event.matches);
    mq.addEventListener("change", onChange);
    return () => mq.removeEventListener("change", onChange);
  }, []);
  return reduced;
}

async function copyTextSafe(text: string): Promise<boolean> {
  try {
    await navigator.clipboard.writeText(text);
    return true;
  } catch {
    if (inTauri) {
      try {
        await shell.clipboardWrite(text);
        return true;
      } catch {
        return false;
      }
    }
    return false;
  }
}

const RISK_LABEL: Record<ConfirmRequest["kind"], string> = {
  send: "Envio",
  delete: "Exclusão",
  pay: "Pagamento",
  other: "Confirmação",
};

function Countdown({ request }: { request: ConfirmRequest }) {
  const reduced = useReducedMotion();
  const autoAt = request.autoAt ?? 0;
  const [left, setLeft] = useState(() => Math.max(0, autoAt - Date.now()));
  const [startMs] = useState(() => Math.max(0, autoAt - Date.now()));

  useEffect(() => {
    const timer = setInterval(() => setLeft(Math.max(0, autoAt - Date.now())), 200);
    return () => clearInterval(timer);
  }, [autoAt]);

  const secondsLeft = Math.ceil(left / 1000);
  if (reduced) {
    return (
      <div
        className="countdown is-static"
        role="timer"
        aria-label={`Executa automaticamente em ${secondsLeft} segundos`}
      >
        <span>{secondsLeft}s</span>
      </div>
    );
  }

  const total = Math.max(1, request.totalMs);
  const circumference = 2 * Math.PI * 13;
  const startOffset = circumference * (1 - Math.min(1, startMs / total));

  return (
    <div
      className="countdown"
      role="timer"
      aria-label={`Executa automaticamente em ${secondsLeft} segundos`}
    >
      <svg width="34" height="34" viewBox="0 0 34 34" aria-hidden="true">
        <circle className="countdown-track" cx="17" cy="17" r="13" />
        <circle
          className="countdown-arc"
          cx="17"
          cy="17"
          r="13"
          strokeDasharray={circumference}
          style={{
            ["--from" as string]: `${startOffset}`,
            ["--to" as string]: `${circumference}`,
            animationDuration: `${startMs}ms`,
          }}
        />
      </svg>
      <span>{secondsLeft}</span>
    </div>
  );
}

/** Confirmation card with reduced-motion-safe countdown ring and target details. */
export function ConfirmCard({
  request,
  muted,
  leaving,
  onAnswer,
}: {
  request: ConfirmRequest;
  muted: boolean;
  leaving: boolean;
  onAnswer: (ok: boolean) => void;
}) {
  const auto = request.autoAt !== null && request.kind !== "pay" && request.kind !== "other";
  const titleId = useId();
  return (
    <section
      className={`card confirm-card${leaving ? " is-leaving" : ""}`}
      role="alertdialog"
      aria-labelledby={titleId}
    >
      <div className="card-head">
        {auto ? (
          <Countdown key={`${request.id}-${request.autoAt}`} request={request} />
        ) : (
          <span className="card-glyph" aria-hidden="true">
            <svg width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round">
              <path d="M5.9 6a2.15 2.15 0 1 1 3.2 1.9c-.7.4-1.1.9-1.1 1.7M8 12.1h.01" />
            </svg>
          </span>
        )}
        <div className="card-copy">
          <div className="card-title-row">
            <h2 id={titleId}>{request.title}</h2>
            <span className={`risk-tag is-${request.kind}`}>
              {RISK_LABEL[request.kind]}
            </span>
          </div>
          {request.detail ? <p>{request.detail}</p> : null}
        </div>
      </div>
      <div className="card-actions">
        {auto || muted ? null : <span className="card-hint">ou diga “sim” ou “não”</span>}
        <button type="button" className="button" onClick={() => onAnswer(false)}>
          {auto ? "Cancelar" : "Não"}
          {auto ? <kbd>Esc</kbd> : null}
        </button>
        <button type="button" className="button is-primary" onClick={() => onAnswer(true)}>
          {auto ? "Fazer agora" : "Pode fazer"}
        </button>
      </div>
    </section>
  );
}

/** Recovery banner when dictation could not paste, the focus moved, or the session ended first. */
export function DictationDraftCard({
  draft,
  onRetry,
  onDismiss,
}: {
  draft: string;
  onRetry: () => Promise<void> | void;
  onDismiss: () => void;
}) {
  const [copied, setCopied] = useState(false);
  const [retrying, setRetrying] = useState(false);

  const handleCopy = async () => {
    const ok = await copyTextSafe(draft);
    if (!ok) return;
    setCopied(true);
    setTimeout(() => setCopied(false), 1600);
  };

  const handleRetry = async () => {
    setRetrying(true);
    try {
      await onRetry();
    } catch {
      // Errors are surfaced by engine snapshot state.
    } finally {
      setRetrying(false);
    }
  };

  return (
    <section className="card draft-card" role="status" aria-label="Rascunho de ditado">
      <div className="card-head">
        <span className="card-glyph is-warn" aria-hidden="true">
          <svg width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round">
            <path d="M2.5 8h1.5M5.5 5v6M8 3v10M10.5 5.5v5M12.5 8H13.5" />
          </svg>
        </span>
        <div className="card-copy">
          <h2>Rascunho do ditado</h2>
          <p className="draft-text">{draft}</p>
          <span className="draft-hint">Não consegui inserir o texto inteiro, então ele ficou aqui.</span>
        </div>
      </div>
      <div className="card-actions">
        <button type="button" className="button" onClick={onDismiss}>
          Descartar
        </button>
        <button type="button" className="button" onClick={() => void handleCopy()}>
          {copied ? "Copiado!" : "Copiar"}
        </button>
        <button
          type="button"
          className="button is-primary"
          disabled={retrying}
          onClick={() => void handleRetry()}
        >
          {retrying ? "Inserindo…" : "Inserir novamente"}
        </button>
      </div>
    </section>
  );
}

const FIX_LABEL: Record<NonNullable<EngineError["fix"]>, string> = {
  settings: "Ver modelo e chave",
  retry: "Tentar de novo",
  microphone: "Escolher microfone",
};

export function ErrorCard({
  error,
  leaving,
  onFix,
  onDismiss,
}: {
  error: EngineError;
  leaving: boolean;
  onFix: () => void;
  onDismiss: () => void;
}) {
  return (
    <section className={`card error-card${leaving ? " is-leaving" : ""}`} role="alert">
      <div className="card-head">
        <span className="card-glyph is-danger" aria-hidden="true">
          <svg width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round">
            <path d="M8 2.25 14.25 13H1.75z" />
            <path d="M8 6.5v3M8 11.2h.01" />
          </svg>
        </span>
        <div className="card-copy">
          <p className="card-message">{error.message}</p>
        </div>
      </div>
      <div className="card-actions">
        <button type="button" className="button" onClick={onDismiss}>
          Fechar
        </button>
        {error.fix ? (
          <button type="button" className="button is-primary" onClick={onFix}>
            {FIX_LABEL[error.fix]}
          </button>
        ) : null}
      </div>
    </section>
  );
}

/** Post-session report toast card with Copy Markdown, View Report, Dismiss, and 8s timeout. */
export function ReportToastCard({
  report,
  onViewReports,
  onDismiss,
  onHoverChange,
}: {
  report: SessionReportSummary;
  onViewReports: () => void;
  onDismiss: () => void;
  onHoverChange: (hovered: boolean) => void;
}) {
  const [copied, setCopied] = useState(false);

  const handleCopyMarkdown = async () => {
    let markdown = `# Relatório LowFly\n\n- Modelo: ${report.provider} / ${report.model}\n- Duração: ${formatDuration(report.durationMs)}\n- Ações: ${report.actions}\n- Pontos de melhoria: ${report.frictionCount}\n- Custo estimado: ${formatUsd(report.estimatedUsd)}\n`;
    if (inTauri) {
      try {
        const full = await shell.reportRead(report.id);
        markdown = full.markdown;
      } catch {
        setCopied(false);
        return;
      }
    }
    const ok = await copyTextSafe(markdown);
    if (!ok) return;
    setCopied(true);
    setTimeout(() => setCopied(false), 1800);
  };

  return (
    <section
      className="card report-card"
      role="status"
      onPointerEnter={() => onHoverChange(true)}
      onPointerLeave={() => onHoverChange(false)}
    >
      <div className="report-heading">
        <span className="report-mark" aria-hidden="true">
          <svg width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round">
            <path d="M3.5 8.5 6.6 11.5 12.6 4.8" />
          </svg>
        </span>
        <div className="card-copy">
          <h2>Relatório salvo</h2>
          <p>
            {formatDuration(report.durationMs)} · {report.actions}{" "}
            {report.actions === 1 ? "ação" : "ações"}
            {report.estimatedUsd !== null ? ` · ${formatUsd(report.estimatedUsd)}` : ""}
          </p>
        </div>
        <span className={`friction-badge${report.frictionCount ? " has-friction" : ""}`}>
          {report.frictionCount
            ? `${report.frictionCount} ${report.frictionCount === 1 ? "ponto" : "pontos"}`
            : "Tudo fluido"}
        </span>
      </div>
      <div className="card-actions">
        <button type="button" className="button" onClick={onDismiss}>
          Fechar
        </button>
        <button type="button" className="button" onClick={() => void handleCopyMarkdown()}>
          {copied ? "Copiado!" : "Copiar Markdown"}
        </button>
        <button type="button" className="button is-primary" onClick={onViewReports}>
          Ver relatório
        </button>
      </div>
    </section>
  );
}

export function ReportErrorBanner({
  message,
  onDismiss,
}: {
  message: string;
  onDismiss: () => void;
}) {
  return (
    <div className="report-error" role="status">
      <span className="report-error-text">{message || "Não foi possível salvar o relatório"}</span>
      <button type="button" onClick={onDismiss}>
        Fechar
      </button>
    </div>
  );
}

function CaptionLine({
  who,
  text,
  tone,
  wrap,
}: {
  who: string;
  text: string;
  tone: "user" | "model";
  wrap?: boolean;
}) {
  const clipRef = useRef<HTMLSpanElement>(null);
  useLayoutEffect(() => {
    const clip = clipRef.current;
    if (clip) clip.dataset.long = wrap ? "false" : String(clip.scrollWidth > clip.clientWidth + 1);
  }, [text, wrap]);
  return (
    <p className={`caption-line is-${tone}`}>
      <span className="caption-who">{who}</span>
      <span className="caption-clip" ref={clipRef}>
        <span className="caption-text">{text}</span>
      </span>
    </p>
  );
}

export function CaptionsCard({
  userText,
  modelText,
  textMode,
  leaving,
  onHoverChange,
}: {
  userText: string;
  modelText: string;
  textMode: boolean;
  leaving: boolean;
  onHoverChange: (hovered: boolean) => void;
}) {
  return (
    <div
      className={`captions${textMode ? " is-text-mode" : ""}${leaving ? " is-leaving" : ""}`}
      aria-live="off"
      onPointerEnter={() => onHoverChange(true)}
      onPointerLeave={() => onHoverChange(false)}
    >
      {userText ? <CaptionLine who="Você" text={userText} tone="user" wrap={textMode} /> : null}
      {modelText ? <CaptionLine who="LowFly" text={modelText} tone="model" wrap={textMode} /> : null}
    </div>
  );
}
