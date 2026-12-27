import { useCallback, useEffect, useRef, useState } from "react";

export interface MicProblem {
  message: string;
  /** Offer the Windows privacy page. */
  privacy: boolean;
}

export type MicResult = "idle" | "listening" | "heard" | "silent";

function explain(error: unknown): MicProblem {
  const name = error instanceof DOMException ? error.name : "";
  if (name === "NotAllowedError" || name === "SecurityError") {
    return { message: "O Windows bloqueou o microfone. Libere o acesso para aplicativos e teste de novo.", privacy: true };
  }
  if (name === "NotFoundError") {
    return { message: "Nenhum microfone encontrado. Conecte um e clique em Testar.", privacy: false };
  }
  if (name === "OverconstrainedError") {
    return { message: "Este microfone não está conectado. Conecte de novo ou escolha outro na lista.", privacy: false };
  }
  if (name === "NotReadableError" || name === "AbortError") {
    return { message: "Outro programa está usando o microfone. Feche esse programa e clique em Testar.", privacy: false };
  }
  return { message: "Não consegui abrir o microfone. Desconecte, conecte de novo e clique em Testar.", privacy: false };
}

export interface MicDevice {
  id: string;
  label: string;
}

/** Device list plus a live test. The level goes straight to the DOM through meter, without rendering. */
export function useMic(deviceId: string | null) {
  const [devices, setDevices] = useState<MicDevice[] | null>(null);
  const [problem, setProblem] = useState<MicProblem | null>(null);
  const [result, setResult] = useState<MicResult>("idle");
  const meter = useRef<HTMLDivElement>(null);
  const cleanup = useRef<(() => void) | null>(null);
  const run = useRef(0);

  const refresh = useCallback(async () => {
    try {
      const all = await navigator.mediaDevices.enumerateDevices();
      const inputs = all.filter((d) => d.kind === "audioinput");
      setDevices(
        inputs
          .filter((d) => d.deviceId && d.deviceId !== "default" && d.deviceId !== "communications")
          .map((d, i) => ({ id: d.deviceId, label: d.label || `Microfone ${i + 1}` })),
      );
      if (inputs.length === 0) setProblem(explain(new DOMException("", "NotFoundError")));
      else setProblem((p) => (p?.message.startsWith("Nenhum microfone") ? null : p));
    } catch {
      setDevices([]);
    }
  }, []);

  const release = useCallback(() => {
    run.current++;
    cleanup.current?.();
    cleanup.current = null;
    meter.current?.style.setProperty("--level", "0");
  }, []);

  const stop = useCallback(() => {
    release();
    setResult("idle");
  }, [release]);

  const start = useCallback(async () => {
    release();
    const mine = run.current;
    setProblem(null);
    setResult("listening");
    try {
      const stream = await navigator.mediaDevices.getUserMedia({
        audio: deviceId ? { deviceId: { exact: deviceId } } : true,
      });
      if (run.current !== mine) {
        for (const track of stream.getTracks()) track.stop();
        return;
      }
      const context = new AudioContext();
      const analyser = context.createAnalyser();
      analyser.fftSize = 1024;
      context.createMediaStreamSource(stream).connect(analyser);
      void context.resume();
      const samples = new Float32Array(analyser.fftSize);
      const began = performance.now();
      let voiced = 0;
      let shown = 0;
      let last = began;
      let verdict: MicResult = "listening";
      let frame = 0;
      const tick = (now: number) => {
        analyser.getFloatTimeDomainData(samples);
        let sum = 0;
        for (const s of samples) sum += s * s;
        const db = 20 * Math.log10(Math.sqrt(sum / samples.length) + 1e-6);
        const level = Math.min(1, Math.max(0, (db + 60) / 50));
        shown = Math.max(level, shown - (now - last) / 600);
        if (db > -42) voiced += now - last;
        last = now;
        meter.current?.style.setProperty("--level", shown.toFixed(3));
        const next: MicResult = voiced > 350 ? "heard" : now - began > 6000 ? "silent" : "listening";
        if (next !== verdict) setResult((verdict = next));
        frame = requestAnimationFrame(tick);
      };
      frame = requestAnimationFrame(tick);
      const lost = () => {
        release();
        setResult("idle");
        setProblem(explain(new DOMException("", "OverconstrainedError")));
      };
      stream.getAudioTracks()[0]?.addEventListener("ended", lost);
      cleanup.current = () => {
        cancelAnimationFrame(frame);
        for (const track of stream.getTracks()) track.stop();
        void context.close();
      };
      // Names are only visible after the microphone was opened once.
      void refresh();
    } catch (error) {
      if (run.current !== mine) return;
      setResult("idle");
      setProblem(explain(error));
    }
  }, [deviceId, refresh, release]);

  useEffect(() => {
    void refresh();
    const media = navigator.mediaDevices;
    const changed = () => void refresh();
    media?.addEventListener("devicechange", changed);
    return () => media?.removeEventListener("devicechange", changed);
  }, [refresh]);

  useEffect(() => release, [release]);

  return { devices, problem, result, meter, start, stop };
}
