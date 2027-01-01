import { useCallback, useEffect, useRef, useState } from "react";

export interface MicProblem {
  message: string;
  /** Offer the Windows privacy page. */
  privacy: boolean;
}

export type MicResult = "idle" | "listening" | "heard" | "silent";

export interface MicDevice {
  id: string;
  label: string;
}

export const VAD_DB_MIN = -55;
export const VAD_DB_MAX = -15;
const DISPLAY_FLOOR_DB = -60;

export function clampVadDb(db: number): number {
  return Math.max(VAD_DB_MIN, Math.min(VAD_DB_MAX, Math.round(db)));
}

function explain(error: unknown): MicProblem {
  const name = error instanceof DOMException ? error.name : "";
  if (name === "NotAllowedError" || name === "SecurityError") {
    return {
      message: "O Windows bloqueou o microfone. Libere o acesso para aplicativos e teste de novo.",
      privacy: true,
    };
  }
  if (name === "NotFoundError") {
    return {
      message: "Nenhum microfone encontrado. Conecte um e clique em Testar.",
      privacy: false,
    };
  }
  if (name === "OverconstrainedError") {
    return {
      message: "Este microfone não está conectado. Conecte de novo ou escolha outro na lista.",
      privacy: false,
    };
  }
  if (name === "NotReadableError" || name === "AbortError") {
    return {
      message: "Outro programa está usando o microfone. Feche esse programa e clique em Testar.",
      privacy: false,
    };
  }
  return {
    message: "Não consegui abrir o microfone. Desconecte, conecte de novo e clique em Testar.",
    privacy: false,
  };
}

/** Maps a dBFS level onto 0..1 relative to the oscilloscope floor (-60 dBFS..0 dBFS). */
export function dbToNorm(db: number): number {
  if (!Number.isFinite(db)) return 0;
  return Math.max(0, Math.min(1, (db - DISPLAY_FLOOR_DB) / -DISPLAY_FLOOR_DB));
}

/** Converts a pointer Y offset inside the canvas back into a clamped VAD threshold in dBFS. */
export function canvasYToVadDb(y: number, height: number): number {
  const mid = height / 2;
  const usable = Math.max(12, mid - 8);
  const norm = Math.max(0, Math.min(1, Math.abs(y - mid) / usable));
  return clampVadDb(DISPLAY_FLOOR_DB + norm * -DISPLAY_FLOOR_DB);
}

interface Palette {
  bg: string;
  grid: string;
  center: string;
  text: string;
  ok: string;
  signal: string;
  signalInk: string;
  warn: string;
}

function isEffectiveLight(): boolean {
  const meta = document.querySelector<HTMLMetaElement>('meta[name="color-scheme"]');
  const content = meta?.content?.trim().toLowerCase() ?? "";
  if (content === "light") return true;
  if (content === "dark") return false;
  return window.matchMedia?.("(prefers-color-scheme: light)").matches ?? false;
}

function readPalette(canvas: HTMLCanvasElement): Palette {
  const light = isEffectiveLight();
  const suffix = light ? "light" : "dark";
  const style = getComputedStyle(document.documentElement);
  const local = getComputedStyle(canvas);
  const get = (name: string, fallback: string) => {
    const value = local.getPropertyValue(`--lf-${name}-${suffix}`).trim() || style.getPropertyValue(`--lf-${name}-${suffix}`).trim();
    return value && !value.includes("light-dark(") ? value : fallback;
  };
  return light
    ? {
        bg: get("ink-2", "#eef0f4"),
        grid: get("line", "rgba(17,22,31,0.10)"),
        center: get("line-strong", "rgba(17,22,31,0.18)"),
        text: get("text-dim", "#495466"),
        ok: get("ok", "#067647"),
        signal: get("signal", "#d44200"),
        signalInk: get("signal-ink", "#ffffff"),
        warn: get("warn", "#9a6700"),
      }
    : {
        bg: get("ink-2", "#141923"),
        grid: get("line", "rgba(255,255,255,0.09)"),
        center: get("line-strong", "rgba(255,255,255,0.18)"),
        text: get("text-dim", "#aab4c0"),
        ok: get("ok", "#3ddc97"),
        signal: get("signal", "#ff5b14"),
        signalInk: get("signal-ink", "#1a0a02"),
        warn: get("warn", "#ffc53d"),
      };
}

function drawFrame(
  canvas: HTMLCanvasElement,
  samples: Float32Array | null,
  thresholdDb: number,
  active: boolean,
  aboveThreshold: boolean,
) {
  const ctx = canvas.getContext("2d");
  if (!ctx) return;
  const dpr = Math.max(1, Math.min(3, window.devicePixelRatio || 1));
  const width = canvas.clientWidth;
  const height = canvas.clientHeight;
  if (width <= 0 || height <= 0) return;

  const targetW = Math.round(width * dpr);
  const targetH = Math.round(height * dpr);
  if (canvas.width !== targetW || canvas.height !== targetH) {
    canvas.width = targetW;
    canvas.height = targetH;
  }

  ctx.save();
  ctx.scale(dpr, dpr);

  const colors = readPalette(canvas);
  const mid = height / 2;
  const usable = Math.max(12, mid - 8);

  // Background
  ctx.fillStyle = colors.bg;
  ctx.fillRect(0, 0, width, height);

  // Subtle horizontal dB guides
  ctx.strokeStyle = colors.grid;
  ctx.lineWidth = 1;
  ctx.setLineDash([]);
  for (const refDb of [-45, -30, -15]) {
    const offset = dbToNorm(refDb) * usable;
    for (const sign of [-1, 1]) {
      const y = Math.round(mid + sign * offset) + 0.5;
      ctx.beginPath();
      ctx.moveTo(0, y);
      ctx.lineTo(width, y);
      ctx.stroke();
    }
  }

  // Zero-crossing center baseline
  ctx.strokeStyle = colors.center;
  ctx.beginPath();
  ctx.moveTo(0, Math.round(mid) + 0.5);
  ctx.lineTo(width, Math.round(mid) + 0.5);
  ctx.stroke();

  // Waveform trace (symmetric dB-scaled so peaks visually match the VAD threshold line)
  if (samples && samples.length > 1) {
    ctx.beginPath();
    const step = width / (samples.length - 1);
    for (let i = 0; i < samples.length; i++) {
      const s = samples[i] ?? 0;
      const abs = Math.abs(s);
      const db = 20 * Math.log10(abs + 1e-6);
      const norm = dbToNorm(db);
      const x = i * step;
      const y = mid - Math.sign(s) * norm * usable;
      if (i === 0) ctx.moveTo(x, y);
      else ctx.lineTo(x, y);
    }
    ctx.strokeStyle = aboveThreshold ? colors.signal : colors.ok;
    ctx.lineWidth = active ? 1.75 : 1.2;
    ctx.lineJoin = "round";
    ctx.stroke();
  }

  // Symmetric VAD threshold lines (draggable)
  const thrOffset = dbToNorm(thresholdDb) * usable;
  const topY = Math.round(mid - thrOffset) + 0.5;
  const botY = Math.round(mid + thrOffset) + 0.5;

  ctx.save();
  ctx.strokeStyle = colors.signal;
  ctx.lineWidth = 1.25;
  ctx.setLineDash([5, 4]);
  for (const y of [topY, botY]) {
    ctx.beginPath();
    ctx.moveTo(0, y);
    ctx.lineTo(width, y);
    ctx.stroke();
  }
  ctx.restore();

  // Right-aligned threshold readout tag
  const label = `${Math.round(thresholdDb)} dB`;
  ctx.font = '600 11px "Cascadia Mono", Consolas, monospace';
  const textW = ctx.measureText(label).width;
  const padX = 5;
  const tagH = 16;
  const tagW = textW + padX * 2;
  const tagX = width - tagW - 6;
  const tagY = Math.max(3, topY - tagH - 3);
  ctx.fillStyle = colors.signal;
  ctx.beginPath();
  ctx.roundRect(tagX, tagY, tagW, tagH, 4);
  ctx.fill();
  ctx.fillStyle = colors.signalInk;
  ctx.textBaseline = "middle";
  ctx.fillText(label, tagX + padX, tagY + tagH / 2 + 0.5);

  // Quiet reference label on the left
  ctx.fillStyle = colors.text;
  ctx.font = '10px "Cascadia Mono", Consolas, monospace';
  ctx.textBaseline = "top";
  ctx.fillText("0 dBFS", 6, 4);

  ctx.restore();
}

/** Device list plus a live HiDPI oscilloscope test and AEC detection. */
export function useMic(deviceId: string | null, thresholdDb = -42) {
  const [devices, setDevices] = useState<MicDevice[] | null>(null);
  const [problem, setProblem] = useState<MicProblem | null>(null);
  const [result, setResult] = useState<MicResult>("idle");
  const [aecActive, setAecActive] = useState<boolean | null>(null);

  const canvas = useRef<HTMLCanvasElement | null>(null);
  const peakReadout = useRef<HTMLSpanElement | null>(null);
  const thresholdRef = useRef(thresholdDb);
  const runningRef = useRef(false);
  const lastPeakTextRef = useRef("— dBFS");
  const cleanup = useRef<(() => void) | null>(null);
  const run = useRef(0);

  thresholdRef.current = thresholdDb;

  const paintIdle = useCallback(() => {
    if (!canvas.current || runningRef.current) return;
    drawFrame(canvas.current, null, thresholdRef.current, false, false);
  }, []);

  const refresh = useCallback(async () => {
    try {
      const media = navigator.mediaDevices;
      if (!media?.enumerateDevices) {
        setDevices([]);
        return;
      }
      const all = await media.enumerateDevices();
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
    runningRef.current = false;
    cleanup.current?.();
    cleanup.current = null;
    if (peakReadout.current) peakReadout.current.textContent = "— dBFS";
    lastPeakTextRef.current = "— dBFS";
    paintIdle();
  }, [paintIdle]);

  const stop = useCallback(() => {
    release();
    setAecActive(null);
    setResult("idle");
  }, [release]);

  const start = useCallback(async () => {
    release();
    const mine = run.current;
    setProblem(null);
    setAecActive(null);
    setResult("listening");

    try {
      if (!navigator.mediaDevices?.getUserMedia) {
        throw new DOMException("getUserMedia unavailable", "NotFoundError");
      }
      const audio: MediaTrackConstraints = {
        echoCancellation: true,
        noiseSuppression: true,
        autoGainControl: true,
        ...(deviceId ? { deviceId: { exact: deviceId } } : {}),
      };
      const stream = await navigator.mediaDevices.getUserMedia({ audio });
      if (run.current !== mine) {
        for (const track of stream.getTracks()) track.stop();
        return;
      }

      const track = stream.getAudioTracks()[0];
      let context: AudioContext | null = null;
      let analyser: AnalyserNode;
      try {
        const settings = track?.getSettings?.();
        setAecActive(typeof settings?.echoCancellation === "boolean" ? settings.echoCancellation : null);

        context = new AudioContext();
        analyser = context.createAnalyser();
        analyser.fftSize = 1024;
        analyser.smoothingTimeConstant = 0;
        context.createMediaStreamSource(stream).connect(analyser);
      } catch (initError) {
        for (const t of stream.getTracks()) t.stop();
        void context?.close().catch(() => {});
        throw initError;
      }
      const activeContext = context;
      void activeContext.resume().catch(() => {});

      const samples = new Float32Array(analyser.fftSize);
      const began = performance.now();
      let voiced = 0;
      let peakHold = -60;
      let last = began;
      let verdict: MicResult = "listening";
      let frame = 0;
      let lastPeakUpdate = 0;
      runningRef.current = true;

      const tick = (now: number) => {
        if (run.current !== mine) return;
        analyser.getFloatTimeDomainData(samples);
        let sum = 0;
        let maxAbs = 0;
        for (let i = 0; i < samples.length; i++) {
          const s = samples[i] ?? 0;
          sum += s * s;
          const abs = Math.abs(s);
          if (abs > maxAbs) maxAbs = abs;
        }
        const rmsDb = 20 * Math.log10(Math.sqrt(sum / samples.length) + 1e-6);
        const peakDb = 20 * Math.log10(maxAbs + 1e-6);
        const dt = Math.max(0, now - last);
        last = now;

        const currentThreshold = thresholdRef.current;
        const above = rmsDb >= currentThreshold || peakDb >= currentThreshold + 3;
        if (rmsDb >= currentThreshold) voiced += dt;

        // Smooth decay on the numeric readout so it stays legible.
        peakHold = Math.max(peakDb, peakHold - dt * 0.025);
        if (peakReadout.current && now - lastPeakUpdate >= 70) {
          lastPeakUpdate = now;
          const clamped = Math.max(-60, Math.min(0, peakHold));
          const formatted = `${clamped.toFixed(1).replace(".", ",")} dBFS`;
          if (formatted !== lastPeakTextRef.current) {
            peakReadout.current.textContent = formatted;
            lastPeakTextRef.current = formatted;
          }
        }

        if (canvas.current) {
          drawFrame(canvas.current, samples, currentThreshold, true, above);
        }

        const next: MicResult = voiced > 350 ? "heard" : now - began > 6000 ? "silent" : "listening";
        if (next !== verdict) setResult((verdict = next));
        frame = requestAnimationFrame(tick);
      };
      frame = requestAnimationFrame(tick);

      const lost = () => {
        if (run.current !== mine) return;
        release();
        setAecActive(null);
        setResult("idle");
        setProblem(explain(new DOMException("", "OverconstrainedError")));
      };
      track?.addEventListener("ended", lost);

      cleanup.current = () => {
        cancelAnimationFrame(frame);
        track?.removeEventListener("ended", lost);
        for (const t of stream.getTracks()) t.stop();
        void activeContext.close().catch(() => {});
      };

      // Device labels are only exposed after microphone access is granted once.
      void refresh();
    } catch (error) {
      if (run.current !== mine) return;
      setAecActive(null);
      setResult("idle");
      setProblem(explain(error));
    }
  }, [deviceId, refresh, release]);

  // Keep idle oscilloscope crisp on resize, threshold drag, or DPR changes.
  useEffect(() => {
    paintIdle();
  }, [thresholdDb, paintIdle]);

  useEffect(() => {
    const el = canvas.current;
    if (!el || typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(() => paintIdle());
    observer.observe(el);
    return () => observer.disconnect();
  }, [paintIdle]);

  useEffect(() => {
    const meta = document.querySelector<HTMLMetaElement>('meta[name="color-scheme"]');
    const mo = meta && typeof MutationObserver !== "undefined" ? new MutationObserver(() => paintIdle()) : null;
    if (meta && mo) mo.observe(meta, { attributes: true, attributeFilter: ["content"] });
    const mq = window.matchMedia?.("(prefers-color-scheme: light)");
    const onScheme = () => paintIdle();
    mq?.addEventListener?.("change", onScheme);
    return () => {
      mo?.disconnect();
      mq?.removeEventListener?.("change", onScheme);
    };
  }, [paintIdle]);

  useEffect(() => {
    void refresh();
    const media = navigator.mediaDevices;
    const changed = () => void refresh();
    media?.addEventListener?.("devicechange", changed);
    return () => media?.removeEventListener?.("devicechange", changed);
  }, [refresh]);

  useEffect(() => release, [release]);

  return { devices, problem, result, aecActive, canvas, peakReadout, start, stop, redraw: paintIdle };
}
