import { useState } from "react";
import { inTauri, shell } from "../shared/bridge.ts";
import { formatDateTimePtBr, formatDuration } from "../shared/format.ts";
import type { SessionTurnAction, SessionTurnEntry } from "../shared/types.ts";

const ACTION_STATUS_LABEL: Record<SessionTurnAction["status"], string> = {
  pending: "Vou fazer",
  ok: "Fiz",
  unchanged: "Sem mudança",
  unverified: "Não confirmado",
  failed: "Falhou",
  cancelled: "Cancelado",
};

function formatEntryTime(atMs: number): { label: string; title: string } {
  if (atMs >= 1_000_000_000_000) {
    const formatted = formatDateTimePtBr(atMs);
    return { label: formatted.slice(-5), title: formatted };
  }
  const totalSec = Math.max(0, Math.floor(atMs / 1000));
  const mins = Math.floor(totalSec / 60);
  const secs = totalSec % 60;
  return {
    label: `${String(mins).padStart(2, "0")}:${String(secs).padStart(2, "0")}`,
    title: `Aos ${formatDuration(atMs)} da sessão`,
  };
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

export interface HistoryDrawerProps {
  history: SessionTurnEntry[];
  onRetry: (userText: string) => void;
  onClear: () => void;
  onClose: () => void;
}

/** Expandable in-session timeline ("Ouvi → Fiz → Resultado") with evidence tags, copy, retry, and clear. */
export function HistoryDrawer({
  history,
  onRetry,
  onClear,
  onClose,
}: HistoryDrawerProps) {
  const [copiedId, setCopiedId] = useState<string | null>(null);

  const handleCopy = async (id: string, text: string) => {
    const ok = await copyTextSafe(text);
    if (!ok) return;
    setCopiedId(id);
    setTimeout(() => setCopiedId((curr) => (curr === id ? null : curr)), 1600);
  };

  return (
    <section
      className="history-panel"
      id="session-history"
      aria-label="Histórico desta sessão"
    >
      <header className="history-head">
        <div className="history-title-wrap">
          <h2 className="history-title">Histórico da sessão</h2>
          <span className="history-count" aria-label={`${history.length} turnos`}>
            {history.length}
          </span>
        </div>
        <div className="history-head-actions">
          <button
            type="button"
            className="history-head-btn"
            onClick={onClear}
            disabled={history.length === 0}
          >
            Limpar
          </button>
          <button
            type="button"
            className="history-close"
            onClick={onClose}
            aria-label="Fechar histórico"
            title="Fechar histórico"
          >
            <svg
              width="13"
              height="13"
              viewBox="0 0 16 16"
              fill="none"
              stroke="currentColor"
              strokeWidth="1.7"
              strokeLinecap="round"
              aria-hidden="true"
            >
              <path d="M4 4l8 8M12 4l-8 8" />
            </svg>
          </button>
        </div>
      </header>

      <div className="history-scroll">
        {history.length === 0 ? (
          <p className="history-empty">
            Os comandos e resultados desta sessão aparecerão aqui.
          </p>
        ) : (
          <ol className="history-list">
            {history.map((entry) => {
              const time = formatEntryTime(entry.atMs);
              const isCopied = copiedId === entry.id;
              return (
                <li className="history-entry" key={entry.id}>
                  <div className="history-entry-top">
                    <time className="history-time" title={time.title}>
                      {time.label}
                    </time>
                    {entry.userText ? (
                      <button
                        type="button"
                        className="history-mini-btn"
                        onClick={() => onRetry(entry.userText)}
                        title="Reenviar este pedido"
                      >
                        Repetir
                      </button>
                    ) : null}
                  </div>

                  {entry.userText ? (
                    <div className="history-row">
                      <span className="history-label">Ouvi</span>
                      <p>{entry.userText}</p>
                    </div>
                  ) : null}

                  {entry.actions.length > 0 ? (
                    <div className="history-row">
                      <span className="history-label">Fiz</span>
                      <div className="history-actions">
                        {entry.actions.map((action, index) => (
                          <div
                            className={`history-action is-${action.status}`}
                            key={`${entry.id}-act-${index}`}
                            title={action.detail || undefined}
                          >
                            <div className="history-action-main">
                              <span className="history-action-badge">
                                {ACTION_STATUS_LABEL[action.status] ?? action.status}
                              </span>
                              <span className="history-action-text">{action.label}</span>
                            </div>
                            {action.evidence && action.evidence.length > 0 ? (
                              <div className="history-evidence" aria-label="Evidências">
                                {action.evidence.map((tag, tagIdx) => (
                                  <span className="evidence-tag" key={`${tag}-${tagIdx}`}>
                                    {tag}
                                  </span>
                                ))}
                              </div>
                            ) : null}
                          </div>
                        ))}
                      </div>
                    </div>
                  ) : null}

                  {entry.modelText ? (
                    <div className="history-row">
                      <span className="history-label">Resposta</span>
                      <div className="history-reply-wrap">
                        <p>{entry.modelText}</p>
                        <button
                          type="button"
                          className="history-mini-btn"
                          onClick={() => void handleCopy(entry.id, entry.modelText)}
                        >
                          {isCopied ? "Copiado!" : "Copiar"}
                        </button>
                      </div>
                    </div>
                  ) : null}
                </li>
              );
            })}
          </ol>
        )}
      </div>
    </section>
  );
}
