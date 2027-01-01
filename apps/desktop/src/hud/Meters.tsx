import { useEffect, useRef } from "react";
import type { Engine, Phase } from "../shared/types.ts";

const TRACE_BARS = 14;
const VOICE_BARS = 7;
/** Below this the level is rendered at rest. */
const SILENCE = 0.02;
/** Polling interval while silent (no rAF requested). */
const IDLE_POLL_MS = 80;

const reducedMotion = () =>
  globalThis.matchMedia?.("(prefers-reduced-motion: reduce)").matches ?? false;

/** Compact live phase indicator LED with halo for the FlightStrip. */
export function PhaseLed({
  phase,
  muted,
  dictating,
  reconnecting,
}: {
  phase: Phase;
  muted: boolean;
  dictating?: boolean;
  reconnecting?: boolean;
}) {
  const tone = reconnecting
    ? "reconnecting"
    : dictating && phase === "off"
      ? "dictating"
      : phase === "listening" && muted
        ? "muted"
        : phase;
  return <span className={`phase-led is-${tone}`} aria-hidden="true" />;
}

/**
 * Live audio level meter writing transforms directly to the DOM from rAF (zero React state).
 * Drops back to a cheap timer during silence and scales down cleanly under reduced motion.
 */
function LevelBars({
  engine,
  kind,
  live,
}: {
  engine: Engine;
  kind: "trace" | "voice";
  live: boolean;
}) {
  const hostRef = useRef<HTMLDivElement>(null);
  const count = kind === "trace" ? TRACE_BARS : VOICE_BARS;

  useEffect(() => {
    const host = hostRef.current;
    if (!host) return;
    const bars = Array.from(host.children) as HTMLElement[];
    const rest = kind === "trace" ? 0.14 : 0.18;
    if (!live) {
      for (const bar of bars) bar.style.transform = `scaleY(${rest})`;
      return;
    }

    const history = new Float32Array(bars.length);
    const drawn = bars.map(() => "");
    const frameMs = reducedMotion() ? 160 : 33;
    const middle = (bars.length - 1) / 2;
    let raf = 0;
    let timer: ReturnType<typeof setTimeout> | undefined;
    let smooth = 0;
    let quiet = 0;

    const read = () => {
      const raw = kind === "trace" ? engine.levels.mic : engine.levels.out;
      return Math.sqrt(Math.min(1, Math.max(0, Number.isFinite(raw) ? raw : 0)));
    };
    const put = (index: number, scale: number) => {
      const bar = bars[index];
      const value = `scaleY(${scale.toFixed(2)})`;
      if (!bar || drawn[index] === value) return;
      drawn[index] = value;
      bar.style.transform = value;
    };
    const idle = () => {
      if (read() > SILENCE) raf = requestAnimationFrame(tick);
      else timer = setTimeout(idle, IDLE_POLL_MS);
    };
    const tick = (now: number) => {
      const level = read();
      smooth += (level - smooth) * (level > smooth ? 0.9 : 0.36);
      if (smooth < SILENCE) smooth = 0;

      if (kind === "trace") {
        history.copyWithin(0, 1);
        history[history.length - 1] = smooth;
        for (let i = 0; i < bars.length; i += 1) {
          put(i, rest + (1 - rest) * (history[i] ?? 0));
        }
      } else {
        for (let i = 0; i < bars.length; i += 1) {
          const distance = Math.abs(i - middle) / middle;
          const shape = 1 - 0.68 * distance * distance;
          const flutter = reducedMotion()
            ? 0.92
            : 0.8 + 0.2 * Math.sin(now / 70 + i * 1.9);
          put(i, rest + (1 - rest) * smooth * shape * flutter);
        }
      }

      quiet = smooth === 0 ? quiet + 1 : 0;
      if (quiet > bars.length) timer = setTimeout(idle, IDLE_POLL_MS);
      else timer = setTimeout(() => (raf = requestAnimationFrame(tick)), frameMs - 8);
    };

    idle();
    return () => {
      clearTimeout(timer);
      cancelAnimationFrame(raf);
    };
  }, [engine, kind, live]);

  return (
    <div ref={hostRef} className={`meter meter-${kind}`} aria-hidden="true">
      {Array.from({ length: count }, (_, i) => (
        <i key={i} />
      ))}
    </div>
  );
}

/** Compact phase visualization slot inside the FlightStrip. */
export function Meters({
  engine,
  phase,
  muted,
  dictating,
}: {
  engine: Engine;
  phase: Phase;
  muted: boolean;
  dictating?: boolean;
}) {
  if (dictating && (phase === "off" || phase === "listening")) {
    return (
      <div className={`viz${muted ? " viz-muted" : " viz-dictating"}`} aria-hidden="true">
        <LevelBars engine={engine} kind="trace" live={!muted} />
      </div>
    );
  }
  switch (phase) {
    case "connecting":
      return (
        <div className="viz viz-sweep" aria-hidden="true">
          <i />
        </div>
      );
    case "listening":
      return (
        <div className={`viz${muted ? " viz-muted" : ""}`} aria-hidden="true">
          <LevelBars engine={engine} kind="trace" live={!muted} />
        </div>
      );
    case "thinking":
      return (
        <div className="viz viz-steps" aria-hidden="true">
          <i />
          <i />
          <i />
        </div>
      );
    case "speaking":
      return (
        <div className="viz" aria-hidden="true">
          <LevelBars engine={engine} kind="voice" live />
        </div>
      );
    default:
      return null;
  }
}
