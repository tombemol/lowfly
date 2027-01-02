import { prefersLocalTts } from "../engine/cascade/tts.ts";
import { activeModel } from "../providers/catalog.ts";
import { RESPONSE_MODE_LABEL } from "../shared/responseMode.ts";
import type { AppConfig, EngineSnapshot, ResponseMode } from "../shared/types.ts";

function ModeIcon({ mode }: { mode: ResponseMode }) {
  return (
    <svg
      width="12"
      height="12"
      viewBox="0 0 16 16"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.5"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      {mode === "both" ? (
        <>
          <path d="M2 6h2.2L7.2 3.5v9L4.2 10H2z" />
          <path d="M10 5.5h4M10 8h4M10 10.5h2.5" />
        </>
      ) : mode === "voice" ? (
        <>
          <path d="M2.25 6h2.25l3-2.5v9l-3-2.5H2.25z" />
          <path d="M10.25 5.6a3.4 3.4 0 0 1 0 4.8M12.25 3.8a6 6 0 0 1 0 8.4" />
        </>
      ) : (
        <>
          <rect x="2" y="2.75" width="12" height="10.5" rx="2" />
          <path d="M4.75 6.25h6.5M4.75 9.25h4.25" />
        </>
      )}
    </svg>
  );
}

export interface HudChipsProps {
  snap: EngineSnapshot;
  config: AppConfig;
  modelName: string;
  responseMode: ResponseMode;
  somActive: boolean;
  onOpenModelSettings: () => void;
  onCycleResponseMode: () => void;
  onDismissGuide: () => void;
  onToggleSom: () => void;
}

/** Single merged telemetry & quick-control chip row rendered beneath the FlightStrip. */
export function HudChips({
  snap,
  config,
  modelName,
  responseMode,
  somActive,
  onOpenModelSettings,
  onCycleResponseMode,
  onDismissGuide,
  onToggleSom,
}: HudChipsProps) {
  const running = snap.phase !== "off" && snap.phase !== "error";
  const showModel = running;
  const showMode = running;
  const showProfile = Boolean(snap.activeProfile) && (running || Boolean(snap.dictating));
  const showGuide = Boolean(snap.guideActive);
  const windowsVoice =
    running && responseMode !== "text" && activeModel(config).mode === "cascade" && prefersLocalTts(config);
  // The engine closes the microphone while it speaks in both cases, or it would hear itself.
  const showDeaf = windowsVoice || snap.aecActive === false;
  const showGuardError = Boolean(snap.guardError);
  const showSom = running || somActive;

  if (
    !showModel &&
    !showMode &&
    !showProfile &&
    !showGuide &&
    !showDeaf &&
    !showGuardError &&
    !showSom
  ) {
    return null;
  }

  return (
    <div className="hud-chips" role="toolbar" aria-label="Status e atalhos rápidos">
      {showModel ? (
        <button
          type="button"
          className="hud-chip is-model"
          onClick={onOpenModelSettings}
          title={`Modelo ativo: ${snap.providerName} · ${modelName}. Abrir configurações de modelo.`}
          aria-label={`Modelo ativo: ${modelName}. Abrir configurações de modelo`}
        >
          <span className="meta-dot" aria-hidden="true" />
          <span className="hud-chip-text">{modelName}</span>
        </button>
      ) : null}

      {showMode ? (
        <button
          type="button"
          className="hud-chip is-mode"
          data-mode={responseMode}
          onClick={onCycleResponseMode}
          title={`Modo de resposta: ${RESPONSE_MODE_LABEL[responseMode]}. Clique para alternar.`}
          aria-label={`Modo de resposta: ${RESPONSE_MODE_LABEL[responseMode]}. Clique para alternar.`}
        >
          <ModeIcon mode={responseMode} />
          <span>{RESPONSE_MODE_LABEL[responseMode]}</span>
        </button>
      ) : null}

      {showProfile ? (
        <span
          className="hud-chip is-profile"
          title={`Perfil ativo: ${snap.activeProfile}`}
        >
          <span className="chip-dot is-profile" aria-hidden="true" />
          <span className="hud-chip-text">{snap.activeProfile}</span>
        </span>
      ) : null}

      {showGuide ? (
        <button
          type="button"
          className="hud-chip is-guide"
          onClick={onDismissGuide}
          title="Dispensar guia persistente na tela"
          aria-label="Guia ativo. Dispensar guia"
        >
          <span className="chip-dot is-guide" aria-hidden="true" />
          <span>Guia ativo · ×</span>
        </button>
      ) : null}

      {showDeaf ? (
        <span
          className="hud-chip is-warn"
          title={`Enquanto fala, o LowFly não ouve você. ${windowsVoice ? "É assim com a voz do Windows." : "Este microfone está sem cancelamento de eco."}`}
        >
          Não ouve enquanto fala
        </span>
      ) : null}

      {showGuardError ? (
        <span
          className="hud-chip is-danger"
          role="status"
          title="O monitor de mouse e teclado não ligou, e sem ele o LowFly não clica nem digita. Feche e abra o LowFly de novo."
        >
          Ações bloqueadas
        </span>
      ) : null}

      {showSom ? (
        <button
          type="button"
          className="hud-chip is-som"
          aria-pressed={somActive}
          onClick={onToggleSom}
          title={somActive ? "Desativar prévia de marcação visual (SoM)" : "Ativar prévia de marcação visual (SoM)"}
        >
          SoM
        </button>
      ) : null}
    </div>
  );
}
