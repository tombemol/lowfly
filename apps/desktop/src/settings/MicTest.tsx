import { useEffect, useId } from "react";
import { openExternal, update, useStore } from "./store.ts";
import { useMic } from "./mic.ts";
import { Select, Status } from "./ui.tsx";

/** Microphone choice, live level and a verdict in words. */
export function MicTest({ auto, onHeard }: { auto?: boolean; onHeard?: () => void }) {
  const { config } = useStore();
  const id = useId();
  const chosen = config!.micDeviceId;
  const mic = useMic(chosen);
  const { start, stop, result } = mic;
  const running = result !== "idle";

  // Changing the microphone while testing keeps testing, now on the new one.
  useEffect(() => {
    if (auto || running) void start();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [start, auto]);
  useEffect(() => {
    if (result === "heard") onHeard?.();
  }, [result, onHeard]);

  const devices = mic.devices ?? [];
  const gone = chosen !== null && mic.devices !== null && !devices.some((d) => d.id === chosen);
  return (
    <div className="stack">
      <label className="row-label" htmlFor={id}>Microfone</label>
      <div className="field">
        <Select
          id={id}
          value={chosen ?? ""}
          options={[
            { value: "", label: "Padrão do Windows" },
            ...(gone ? [{ value: chosen, label: "Microfone escolhido antes (desconectado)" }] : []),
            ...devices.map((d) => ({ value: d.id, label: d.label })),
          ]}
          onChange={(value) => void update({ micDeviceId: value || null })}
        />
        <button type="button" className={running ? undefined : "primary"} onClick={() => (running ? stop() : void start())}>
          {running ? "Parar" : "Testar"}
        </button>
      </div>
      <div className="meter" ref={mic.meter} role="img" aria-label="Nível do microfone"><i /></div>
      <div className="field-note">
        {mic.problem ? (
          <Status tone="bad" live>{mic.problem.message}</Status>
        ) : result === "heard" ? (
          <Status tone="ok" live>Estou ouvindo você bem.</Status>
        ) : result === "silent" ? (
          <Status tone="warn" live>Não ouvi nada. Fale mais perto, veja se ele não está mudo ou escolha outro microfone.</Status>
        ) : result === "listening" ? (
          <Status tone="busy" live>Fale alguma coisa...</Status>
        ) : (
          <span className="hint">Clique em Testar e fale. A barra se mexe com a sua voz.</span>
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
