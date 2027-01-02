import type { ReactNode, RefObject } from "react";
import { BrandMark } from "../shared/BrandMark.tsx";
import { formatMs } from "../shared/format.ts";
import type { CaptureMode, Engine, EngineSnapshot, Phase } from "../shared/types.ts";
import { Meters, PhaseLed } from "./Meters.tsx";

const LABELS: Record<Phase, string> = {
  off: "LowFly",
  connecting: "Conectando",
  listening: "Ouvindo",
  thinking: "Pensando",
  speaking: "Falando",
  acting: "Agindo",
  yielding: "Você no controle",
  confirming: "Posso continuar?",
  error: "Não deu certo",
};

const KEY_NAMES: Record<string, string> = {
  space: "Espaço",
  ctrl: "Ctrl",
  control: "Ctrl",
  shift: "Shift",
  alt: "Alt",
  super: "Win",
  meta: "Win",
  win: "Win",
  enter: "Enter",
  escape: "Esc",
};

function hotkeyParts(hotkey: string): string[] {
  return hotkey
    .split("+")
    .map((part) => part.trim())
    .filter(Boolean)
    .map(
      (part) =>
        KEY_NAMES[part.toLowerCase()] ??
        (part.length === 1 ? part.toUpperCase() : part),
    );
}

function Svg({ children, size = 15 }: { children: ReactNode; size?: number }) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 16 16"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.5"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      {children}
    </svg>
  );
}

const icons = {
  mic: (
    <Svg>
      <rect x="5.75" y="1.75" width="4.5" height="8" rx="2.25" />
      <path d="M3.25 7.5a4.75 4.75 0 0 0 9.5 0M8 12.25v2" />
    </Svg>
  ),
  micOff: (
    <Svg>
      <path d="M10.25 6.2V4a2.25 2.25 0 0 0-4.2-1.1M5.75 5.9v1.6a2.25 2.25 0 0 0 3.6 1.8" />
      <path d="M3.25 7.5a4.75 4.75 0 0 0 7.7 3.7M12.75 7.5c0 .6-.1 1.1-.3 1.6M8 12.25v2M2 2l12 12" />
    </Svg>
  ),
  dictate: (
    <Svg>
      <path d="M2.5 8h1.5M5.5 5v6M8 3v10M10.5 5.5v5M12.5 8H13.5" />
    </Svg>
  ),
  keyboard: (
    <Svg>
      <rect x="1.5" y="3.75" width="13" height="8.5" rx="2" />
      <path d="M4.25 6.75h.01M6.75 6.75h.01M9.25 6.75h.01M11.75 6.75h.01M5 9.5h6" />
    </Svg>
  ),
  palette: (
    <Svg>
      <path d="M5.5 3.5a2 2 0 1 0-2 2h9a2 2 0 1 0-2-2v9a2 2 0 1 0 2-2h-9a2 2 0 1 0 2 2z" />
    </Svg>
  ),
  history: (
    <Svg>
      <path d="M2.5 8a5.5 5.5 0 1 0 1.4-3.7" />
      <path d="M2.5 2.8v2.6h2.6M8 5.2V8l2 1.2" />
    </Svg>
  ),
  settings: (
    <Svg>
      <path d="M2 4.5h6M11.5 4.5H14M2 11.5h2.5M8 11.5h6" />
      <circle cx="9.75" cy="4.5" r="1.75" />
      <circle cx="6.25" cy="11.5" r="1.75" />
    </Svg>
  ),
  play: (
    <svg width="14" height="14" viewBox="0 0 16 16" fill="currentColor" aria-hidden="true">
      <path d="M4.5 3.1 12.6 8l-8.1 4.9z" />
    </svg>
  ),
  stop: (
    <svg width="14" height="14" viewBox="0 0 16 16" fill="currentColor" aria-hidden="true">
      <rect x="4" y="4" width="8" height="8" rx="1.6" />
    </svg>
  ),
  send: (
    <Svg>
      <path d="M3 8h9.5M9 4.25 12.75 8 9 11.75" />
    </Svg>
  ),
  close: (
    <Svg>
      <path d="M4 4l8 8M12 4l-8 8" />
    </Svg>
  ),
};

function StripButton({
  label,
  onClick,
  children,
  pressed,
  expanded,
  tone,
  badge,
}: {
  label: string;
  onClick: () => void;
  children: ReactNode;
  pressed?: boolean;
  expanded?: boolean;
  tone?: "stop" | "start" | "warn" | "signal";
  badge?: number;
}) {
  return (
    <button
      type="button"
      className={`strip-btn${tone ? ` is-${tone}` : ""}`}
      title={label}
      aria-label={label}
      aria-pressed={pressed}
      aria-expanded={expanded}
      onClick={onClick}
    >
      {children}
      {badge && badge > 0 ? (
        <span className="strip-btn-badge" aria-hidden="true">
          {badge > 9 ? "9+" : badge}
        </span>
      ) : null}
    </button>
  );
}

function Keys({ hotkey }: { hotkey: string }) {
  const parts = hotkeyParts(hotkey);
  return (
    <span className="keys" aria-label={`Atalho ${parts.join(" mais ")}`}>
      {parts.map((part, i) => (
        <kbd key={i}>{part}</kbd>
      ))}
    </span>
  );
}

export interface FlightStripProps {
  engine: Engine;
  snap: EngineSnapshot;
  hotkey: string;
  paletteHotkey: string;
  captureMode: CaptureMode;
  typing: boolean;
  draft: string;
  onDraftChange: (value: string) => void;
  onSetTyping: (open: boolean) => void;
  onSubmitTyping: () => void;
  inputRef: RefObject<HTMLInputElement | null>;
  historyOpen: boolean;
  historyCount: number;
  onToggleHistory: () => void;
  onOpenPalette: () => void;
  onOpenSettings: () => void;
}

/** Main single-row cockpit FlightStrip pill with live telemetry, VU meters and action buttons. */
export function FlightStrip({
  engine,
  snap,
  hotkey,
  paletteHotkey,
  captureMode,
  typing,
  draft,
  onDraftChange,
  onSetTyping,
  onSubmitTyping,
  inputRef,
  historyOpen,
  historyCount,
  onToggleHistory,
  onOpenPalette,
  onOpenSettings,
}: FlightStripProps) {
  const { phase } = snap;
  const running = phase !== "off" && phase !== "error";
  const dictating = Boolean(snap.dictating);
  const reconnecting = Boolean(snap.reconnecting);
  const pttActive = Boolean(snap.pttActive);
  const hasActionMs =
    typeof snap.lastActionMs === "number" && Number.isFinite(snap.lastActionMs);

  const counting =
    Boolean(snap.confirm?.autoAt) &&
    snap.confirm?.kind !== "pay" &&
    snap.confirm?.kind !== "other";

  const label =
    phase === "acting"
      ? (snap.action ?? LABELS.acting)
      : phase === "confirming" && counting
        ? "Vou continuar"
        : phase === "listening" && snap.muted
          ? "Mic desligado"
          : phase === "listening" && captureMode === "ptt" && !pttActive
            ? "Segure para falar"
            : phase === "off" && dictating
              ? "Ditando…"
              : LABELS[phase];

  const idleMinimal =
    phase === "off" && !dictating && !reconnecting && !pttActive;

  const toggleDictation = () => {
    if (dictating) engine.stopDictation?.();
    else engine.startDictation?.();
  };

  const toggleRun = () => {
    if (running) engine.stop();
    else void engine.start();
  };

  return (
    <div
      className={`flight-strip${idleMinimal && !typing ? " is-idle" : ""}`}
      data-phase={phase}
      data-muted={snap.muted || undefined}
      data-dictating={dictating || undefined}
      data-reconnecting={reconnecting || undefined}
      data-typing={typing || undefined}
    >
      <div className="strip-brand">
        <PhaseLed
          phase={phase}
          muted={snap.muted}
          dictating={dictating}
          reconnecting={reconnecting}
        />
        <BrandMark size={18} className="strip-mark" />
      </div>

      {typing ? (
        <form
          className="type-box"
          onSubmit={(event) => {
            event.preventDefault();
            onSubmitTyping();
          }}
        >
          <input
            ref={inputRef}
            value={draft}
            onChange={(event) => onDraftChange(event.target.value)}
            placeholder="Escreva um comando para o LowFly…"
            aria-label="Escreva um comando para o LowFly"
            spellCheck={false}
            autoComplete="off"
          />
          <button
            type="submit"
            className="strip-btn is-signal"
            title="Enviar (Enter)"
            aria-label="Enviar comando"
          >
            {icons.send}
          </button>
          <button
            type="button"
            className="strip-btn"
            title="Cancelar (Esc)"
            aria-label="Fechar caixa de texto"
            onClick={() => onSetTyping(false)}
          >
            {icons.close}
          </button>
        </form>
      ) : idleMinimal ? (
        <button
          type="button"
          className="runway runway-start"
          onClick={() => void engine.start()}
          title={`Começar a ouvir (${hotkey})`}
          aria-label="Começar a ouvir"
        >
          <span className="strip-name">LowFly</span>
          <Keys hotkey={hotkey} />
        </button>
      ) : (
        <div className="runway" role="status" aria-live="polite">
          <div className="runway-copy">
            <span className="status-label" title={label}>
              {label}
            </span>
            {reconnecting ? (
              <span className="runway-badge is-warn">Reconectando…</span>
            ) : null}
            {dictating && phase !== "off" ? (
              <span className="runway-badge is-signal is-pulse">Ditando…</span>
            ) : null}
            {pttActive ? (
              <span className="runway-badge is-ptt">PTT</span>
            ) : null}
            {hasActionMs && !reconnecting && !dictating && phase !== "off" ? (
              <span
                className="telemetry-chip"
                title="Tempo da última ação"
              >
                {formatMs(snap.lastActionMs)}
              </span>
            ) : null}
          </div>
          {phase === "acting" ? (
            <span className="runway-track" aria-hidden="true" />
          ) : null}
        </div>
      )}

      {!typing && (running || dictating) ? (
        <Meters
          engine={engine}
          phase={phase}
          muted={snap.muted}
          dictating={dictating}
        />
      ) : null}

      <div className="strip-actions">
        {!typing ? (
          <>
            <StripButton
              label={snap.muted ? "Ligar microfone" : "Desligar microfone"}
              pressed={snap.muted}
              tone={snap.muted ? "warn" : undefined}
              onClick={() => engine.setMuted(!snap.muted)}
            >
              {snap.muted ? icons.micOff : icons.mic}
            </StripButton>
            <StripButton
              label={dictating ? "Parar ditado" : "Iniciar ditado"}
              pressed={dictating}
              tone={dictating ? "signal" : undefined}
              onClick={toggleDictation}
            >
              {icons.dictate}
            </StripButton>
            <StripButton
              label="Digitar comando"
              pressed={typing}
              onClick={() => onSetTyping(true)}
            >
              {icons.keyboard}
            </StripButton>
            <StripButton
              label={`Paleta de comandos (${paletteHotkey || "Ctrl+K"})`}
              onClick={onOpenPalette}
            >
              {icons.palette}
            </StripButton>
            <StripButton
              label={historyOpen ? "Fechar histórico" : "Abrir histórico"}
              expanded={historyOpen}
              badge={historyCount}
              onClick={onToggleHistory}
            >
              {icons.history}
            </StripButton>
          </>
        ) : null}
        <StripButton label="Configurações" onClick={onOpenSettings}>
          {icons.settings}
        </StripButton>
        {!typing ? (
          <StripButton
            label={running ? "Parar sessão" : phase === "error" ? "Tentar de novo" : "Iniciar sessão"}
            tone={running ? "stop" : "start"}
            onClick={toggleRun}
          >
            {running ? icons.stop : icons.play}
          </StripButton>
        ) : null}
      </div>
    </div>
  );
}
