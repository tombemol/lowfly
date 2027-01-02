import { useEffect, useId, useRef, useState, type PointerEvent } from "react";
import { openExternal, update, useStore } from "./store.ts";
import { canvasYToVadDb, clampVadDb, useMic, VAD_DB_MAX, VAD_DB_MIN } from "./mic.ts";
import { Select, Status } from "./ui.tsx";

export interface MicTestProps {
  auto?: boolean;
  compact?: boolean;
  onHeard?: () => void;
}

/** Microphone picker, live HiDPI oscilloscope, peak dBFS readout, AEC badge and draggable VAD threshold. */
export function MicTest({ auto, compact, onHeard }: MicTestProps) {
  const { config } = useStore();
  const selectId = useId();
  const sliderId = useId();
  const chosen = config!.micDeviceId;
  const savedThreshold = clampVadDb(config!.vadThresholdDb ?? -42);

  const [draftThreshold, setDraftThreshold] = useState<number | null>(null);
  const draggingRef = useRef(false);
  const saveTimerRef = useRef<number | null>(null);

  const activeThreshold = draftThreshold ?? savedThreshold;
  const mic = useMic(chosen, activeThreshold);
  const { start, stop, result } = mic;
  const running = result !== "idle";

  // Changing the microphone while testing restarts on the newly chosen device.
  useEffect(() => {
    if (auto || running) void start();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [start, auto]);

  useEffect(() => {
    if (result === "heard") onHeard?.();
  }, [result, onHeard]);

  useEffect(() => {
    return () => {
      if (saveTimerRef.current !== null) window.clearTimeout(saveTimerRef.current);
    };
  }, []);

  function commitThreshold(nextDb: number) {
    if (saveTimerRef.current !== null) {
      window.clearTimeout(saveTimerRef.current);
      saveTimerRef.current = null;
    }
    const clamped = clampVadDb(nextDb);
    setDraftThreshold(null);
    if (clamped !== savedThreshold) {
      void update({ vadThresholdDb: clamped });
    }
  }

  function scheduleThresholdSave(nextDb: number) {
    const clamped = clampVadDb(nextDb);
    setDraftThreshold(clamped);
    if (saveTimerRef.current !== null) window.clearTimeout(saveTimerRef.current);
    saveTimerRef.current = window.setTimeout(() => commitThreshold(clamped), 140);
  }

  function updateFromPointer(event: PointerEvent<HTMLCanvasElement>): number {
    const rect = event.currentTarget.getBoundingClientRect();
    return canvasYToVadDb(event.clientY - rect.top, rect.height);
  }

  function onCanvasPointerDown(event: PointerEvent<HTMLCanvasElement>) {
    if (event.button !== 0) return;
    draggingRef.current = true;
    event.currentTarget.setPointerCapture(event.pointerId);
    setDraftThreshold(updateFromPointer(event));
  }

  function onCanvasPointerMove(event: PointerEvent<HTMLCanvasElement>) {
    if (!draggingRef.current) return;
    setDraftThreshold(updateFromPointer(event));
  }

  function onCanvasPointerEnd(event: PointerEvent<HTMLCanvasElement>) {
    if (!draggingRef.current) return;
    draggingRef.current = false;
    if (event.currentTarget.hasPointerCapture(event.pointerId)) {
      event.currentTarget.releasePointerCapture(event.pointerId);
    }
    commitThreshold(updateFromPointer(event));
  }

  const devices = mic.devices ?? [];
  const gone = chosen !== null && mic.devices !== null && !devices.some((d) => d.id === chosen);
  const canvasHeight = compact ? 76 : 104;

  return (
    <div className="stack" style={{ width: "100%", justifyItems: "stretch", gap: 10 }}>
      <label className="row-label" htmlFor={selectId}>Microfone</label>
      <div className="field">
        <Select
          id={selectId}
          value={chosen ?? ""}
          options={[
            { value: "", label: "Padrão do Windows" },
            ...(gone ? [{ value: chosen, label: "Microfone escolhido antes (desconectado)" }] : []),
            ...devices.map((d) => ({ value: d.id, label: d.label })),
          ]}
          onChange={(value) => void update({ micDeviceId: value || null })}
        />
        <button
          type="button"
          className={running ? undefined : "primary"}
          onClick={() => (running ? stop() : void start())}
        >
          {running ? "Parar" : "Testar"}
        </button>
      </div>

      <div
        style={{
          border: "1px solid var(--lf-line-strong)",
          borderRadius: "var(--lf-radius-m)",
          overflow: "hidden",
          background: "var(--lf-ink-2)",
        }}
      >
        <canvas
          ref={mic.canvas}
          role="img"
          aria-label={`Osciloscópio do microfone com limiar VAD em ${activeThreshold} dBFS`}
          onPointerDown={onCanvasPointerDown}
          onPointerMove={onCanvasPointerMove}
          onPointerUp={onCanvasPointerEnd}
          onPointerCancel={onCanvasPointerEnd}
          style={{
            display: "block",
            width: "100%",
            height: canvasHeight,
            cursor: "ns-resize",
            touchAction: "none",
          }}
        />
        <div
          style={{
            display: "flex",
            flexWrap: "wrap",
            alignItems: "center",
            justifyContent: "space-between",
            gap: "6px 14px",
            padding: "6px 10px",
            borderTop: "1px solid var(--lf-line)",
            background: "var(--lf-ink-1)",
            fontSize: "var(--lf-size-s)",
          }}
        >
          <span style={{ color: "var(--lf-text-dim)", fontVariantNumeric: "tabular-nums" }}>
            Pico:{" "}
            <span
              ref={mic.peakReadout}
              style={{ color: "var(--lf-text)", fontFamily: "var(--lf-font-mono)", fontWeight: 600 }}
            >
              — dBFS
            </span>
          </span>
          <span style={{ display: "inline-flex", alignItems: "center", gap: 6 }}>
            {mic.aecActive === true ? (
              <Status tone="ok">Cancelamento de eco ativo</Status>
            ) : mic.aecActive === false ? (
              <Status tone="warn">Sem cancelamento de eco</Status>
            ) : (
              <span className="hint" style={{ fontSize: "var(--lf-size-s)" }}>
                Arraste a linha laranja para ajustar o limiar
              </span>
            )}
          </span>
        </div>
      </div>

      <div style={{ display: "grid", gap: 4 }}>
        <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 12 }}>
          <label htmlFor={sliderId} className="hint" style={{ fontWeight: 600, color: "var(--lf-text)" }}>
            Limiar de detecção de voz (VAD)
          </label>
          <span
            style={{
              fontFamily: "var(--lf-font-mono)",
              fontSize: "var(--lf-size-s)",
              fontVariantNumeric: "tabular-nums",
              color: "var(--lf-text-dim)",
            }}
          >
            {activeThreshold} dB
          </span>
        </div>
        <input
          id={sliderId}
          type="range"
          min={VAD_DB_MIN}
          max={VAD_DB_MAX}
          step={1}
          value={activeThreshold}
          aria-valuetext={`${activeThreshold} decibéis`}
          onChange={(e) => scheduleThresholdSave(Number(e.target.value))}
          onPointerUp={(e) => commitThreshold(Number(e.currentTarget.value))}
          onBlur={(e) => commitThreshold(Number(e.currentTarget.value))}
          style={{ width: "100%", margin: 0 }}
        />
        <div style={{ display: "flex", justifyContent: "space-between", fontSize: "var(--lf-size-xs)", color: "var(--lf-text-faint)" }}>
          <span>Mais sensível ({VAD_DB_MIN} dB)</span>
          <span>Mais filtro de ruído ({VAD_DB_MAX} dB)</span>
        </div>
      </div>

      <div className="field-note" style={{ marginTop: 0 }}>
        {mic.problem ? (
          <Status tone="bad" live>{mic.problem.message}</Status>
        ) : result === "heard" ? (
          <Status tone="ok" live>Estou ouvindo você bem.</Status>
        ) : result === "silent" ? (
          <Status tone="warn" live>Não ouvi nada. Fale mais perto, reduza o limiar ou escolha outro microfone.</Status>
        ) : result === "listening" ? (
          <Status tone="busy" live>Fale alguma coisa…</Status>
        ) : (
          <span className="hint">Clique em Testar e fale. O traçado fica laranja quando passa do limiar. O Gemini Live e o GPT Realtime não usam o limiar.</span>
        )}
        {mic.problem?.privacy && (
          <button type="button" className="link" onClick={() => openExternal("ms-settings:privacy-microphone")}>
            Abrir a permissão no Windows
          </button>
        )}
      </div>
    </div>
  );
}
