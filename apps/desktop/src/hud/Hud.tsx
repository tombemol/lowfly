import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  useSyncExternalStore,
  type ReactNode,
} from "react";
import { inTauri, on, shell } from "../shared/bridge.ts";
import { CATALOG } from "../providers/catalog.ts";
import { DEFAULT_CONFIG, type AppConfig, type ConfirmRequest, type Engine, type EngineError, type Phase, type ResponseMode } from "../shared/types.ts";

// ---------------------------------------------------------------- helpers

const reducedMotion = () => globalThis.matchMedia?.("(prefers-reduced-motion: reduce)").matches ?? false;

/** Keeps a node mounted while it plays its exit animation. */
function usePresence(show: boolean, exitMs = 150) {
  const [mounted, setMounted] = useState(show);
  useEffect(() => {
    if (show) {
      setMounted(true);
      return;
    }
    const timer = setTimeout(() => setMounted(false), exitMs);
    return () => clearTimeout(timer);
  }, [show, exitMs]);
  return { mounted: show || mounted, leaving: !show };
}

/** The last non-null value, so a card can still show its content while it leaves. */
function useLast<T>(value: T | null): T | null {
  const ref = useRef<T | null>(value);
  if (value !== null) ref.current = value;
  return value ?? ref.current;
}

const RESPONSE_MODE_ORDER: readonly ResponseMode[] = ["both", "voice", "text"];
const RESPONSE_MODE_LABEL: Record<ResponseMode, string> = {
  both: "Voz + texto",
  voice: "Só voz",
  text: "Só texto",
};

function nextResponseMode(mode: ResponseMode): ResponseMode {
  const index = RESPONSE_MODE_ORDER.indexOf(mode);
  return RESPONSE_MODE_ORDER[(index + 1) % RESPONSE_MODE_ORDER.length] ?? "both";
}

function isResponseMode(value: string | null): value is ResponseMode {
  return value === "both" || value === "voice" || value === "text";
}

function responseModePatch(config: AppConfig, next: ResponseMode): Partial<AppConfig> {
  if (next === "both") {
    return {
      responseMode: "both",
      captions: true,
      ...(config.voiceReplies === "off" ? { voiceReplies: "short" as const } : {}),
    };
  }
  if (next === "voice") {
    return {
      responseMode: "voice",
      captions: false,
      ...(config.voiceReplies === "off" ? { voiceReplies: "short" as const } : {}),
    };
  }
  return { responseMode: "text", captions: true };
}

function useConfig(): [AppConfig, (next: ResponseMode) => void] {
  const [config, setConfig] = useState<AppConfig>(() => {
    if (!inTauri) {
      const param = new URLSearchParams(globalThis.location?.search ?? "").get("mode");
      if (isResponseMode(param)) {
        return { ...DEFAULT_CONFIG, ...responseModePatch(DEFAULT_CONFIG, param) };
      }
    }
    return DEFAULT_CONFIG;
  });
  const configRef = useRef(config);
  configRef.current = config;
  const pendingRef = useRef(0);
  const queueRef = useRef<Promise<unknown>>(Promise.resolve());
  const aliveRef = useRef(true);
  const sawEventRef = useRef(false);
  useEffect(() => {
    if (!inTauri) return;
    aliveRef.current = true;
    const apply = (value: AppConfig) => {
      if (!aliveRef.current || pendingRef.current > 0) return;
      sawEventRef.current = true;
      configRef.current = value;
      setConfig(value);
    };
    shell.configGet().then((value) => {
      if (!aliveRef.current || sawEventRef.current || pendingRef.current > 0) return;
      configRef.current = value;
      setConfig(value);
    }, () => {});
    const off = on("config-changed", apply);
    return () => {
      aliveRef.current = false;
      void off.then((stop) => stop());
    };
  }, []);
  const setResponseMode = useCallback((next: ResponseMode) => {
    const patch = responseModePatch(configRef.current, next);
    const merged = { ...configRef.current, ...patch };
    configRef.current = merged;
    setConfig(merged);
    if (!inTauri) return;
    pendingRef.current += 1;
    queueRef.current = queueRef.current.then(async () => {
      try {
        const saved = await shell.configSet(patch);
        pendingRef.current -= 1;
        if (aliveRef.current && pendingRef.current === 0) {
          configRef.current = saved;
          setConfig(saved);
        }
      } catch {
        pendingRef.current -= 1;
        if (aliveRef.current && pendingRef.current === 0) {
          const stored = await shell.configGet().catch(() => null);
          if (stored && aliveRef.current && pendingRef.current === 0) {
            configRef.current = stored;
            setConfig(stored);
          }
        }
      }
    });
  }, []);
  return [config, setResponseMode];
}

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
    .map((part) => KEY_NAMES[part.toLowerCase()] ?? (part.length === 1 ? part.toUpperCase() : part));
}

function formatCost(usd: number | null, tokens: number): string {
  if (usd === null) {
    if (tokens <= 0) return "sem custo ainda";
    return tokens >= 1000 ? `${(tokens / 1000).toFixed(1).replace(".", ",")} mil tokens` : `${tokens} tokens`;
  }
  if (usd > 0 && usd < 0.01) return "menos de US$ 0,01";
  return `US$ ${usd.toFixed(2).replace(".", ",")}`;
}

const LABELS: Record<Phase, string> = {
  off: "",
  connecting: "Conectando",
  listening: "Ouvindo",
  thinking: "Pensando",
  speaking: "Falando",
  acting: "Agindo",
  yielding: "Você está no controle",
  confirming: "Posso continuar?",
  error: "Não deu certo",
};

// ---------------------------------------------------------------- icons

function Icon({ children, size = 16 }: { children: ReactNode; size?: number }) {
  return (
    <svg width={size} height={size} viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      {children}
    </svg>
  );
}

/** The LowFly mark: the trace from the app icon. */
export function Mark({ size = 18 }: { size?: number }) {
  return (
    <svg width={size} height={size} viewBox="181 186 160 140" fill="none" stroke="currentColor" strokeWidth="17" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="M191 256h37l22-55 38 110 23-55h20" />
    </svg>
  );
}

const icons = {
  mic: (
    <Icon>
      <rect x="5.75" y="1.75" width="4.5" height="8" rx="2.25" />
      <path d="M3.25 7.5a4.75 4.75 0 0 0 9.5 0M8 12.25v2" />
    </Icon>
  ),
  micOff: (
    <Icon>
      <path d="M10.25 6.2V4a2.25 2.25 0 0 0-4.2-1.1M5.75 5.9v1.6a2.25 2.25 0 0 0 3.6 1.8" />
      <path d="M3.25 7.5a4.75 4.75 0 0 0 7.7 3.7M12.75 7.5c0 .6-.1 1.1-.3 1.6M8 12.25v2M2 2l12 12" />
    </Icon>
  ),
  keyboard: (
    <Icon>
      <rect x="1.5" y="3.75" width="13" height="8.5" rx="2" />
      <path d="M4.25 6.75h.01M6.75 6.75h.01M9.25 6.75h.01M11.75 6.75h.01M5 9.5h6" />
    </Icon>
  ),
  settings: (
    <Icon>
      <path d="M2 4.5h6M11.5 4.5H14M2 11.5h2.5M8 11.5h6" />
      <circle cx="9.75" cy="4.5" r="1.75" />
      <circle cx="6.25" cy="11.5" r="1.75" />
    </Icon>
  ),
  stop: (
    <Icon>
      <rect x="3.75" y="3.75" width="8.5" height="8.5" rx="1.75" fill="currentColor" stroke="none" />
    </Icon>
  ),
  close: (
    <Icon>
      <path d="M4 4l8 8M12 4l-8 8" />
    </Icon>
  ),
  send: (
    <Icon>
      <path d="M3 8h9.5M9 4.25 12.75 8 9 11.75" />
    </Icon>
  ),
  pointer: (
    <svg width="16" height="16" viewBox="0 0 16 16" fill="currentColor" aria-hidden="true">
      <path d="M3.2 1.9 13 7.1 8.6 8.5l-1.5 4.6z" />
    </svg>
  ),
  hold: (
    <svg width="16" height="16" viewBox="0 0 16 16" fill="currentColor" aria-hidden="true">
      <rect x="4" y="3.5" width="2.75" height="9" rx="1" />
      <rect x="9.25" y="3.5" width="2.75" height="9" rx="1" />
    </svg>
  ),
  alert: (
    <Icon>
      <path d="M8 2.25 14.25 13H1.75z" />
      <path d="M8 6.5v3M8 11.2h.01" />
    </Icon>
  ),
  ask: (
    <Icon>
      <path d="M5.9 6a2.15 2.15 0 1 1 3.2 1.9c-.7.4-1.1.9-1.1 1.7M8 12.1h.01" />
    </Icon>
  ),
  modeBoth: (
    <Icon size={13}>
      <path d="M2 6h2.2L7.2 3.5v9L4.2 10H2z" />
      <path d="M10 5.5h4M10 8h4M10 10.5h2.5" />
    </Icon>
  ),
  modeVoice: (
    <Icon size={13}>
      <path d="M2.25 6h2.25l3-2.5v9l-3-2.5H2.25z" />
      <path d="M10.25 5.6a3.4 3.4 0 0 1 0 4.8M12.25 3.8a6 6 0 0 1 0 8.4" />
    </Icon>
  ),
  modeText: (
    <Icon size={13}>
      <rect x="2" y="2.75" width="12" height="10.5" rx="2" />
      <path d="M4.75 6.25h6.5M4.75 9.25h4.25" />
    </Icon>
  ),
};

// ---------------------------------------------------------------- level meters

const TRACE_BARS = 18;
const VOICE_BARS = 7;
/** Below this the level is drawn as nothing. */
const SILENCE = 0.02;
/** How often the level is looked at while nothing is being drawn. */
const IDLE_POLL_MS = 80;

/**
 * Live level meter. Writes transforms straight to the DOM from requestAnimationFrame:
 * no React state, no layout. The loop only exists while `live` is true, draws at most 30
 * times a second, and in silence drops to a slow timer that asks for no frames at all.
 * trace: thin bars scrolling right to left (somebody is being heard).
 * voice: thick bars swelling from the centre (LowFly is talking).
 */
function Meter({ engine, kind, live }: { engine: Engine; kind: "trace" | "voice"; live: boolean }) {
  const ref = useRef<HTMLDivElement>(null);
  const count = kind === "trace" ? TRACE_BARS : VOICE_BARS;

  useEffect(() => {
    const host = ref.current;
    if (!host) return;
    const bars = Array.from(host.children) as HTMLElement[];
    const rest = kind === "trace" ? 0.1 : 0.16;
    if (!live) {
      for (const bar of bars) bar.style.transform = `scaleY(${rest})`;
      return;
    }
    const history = new Float32Array(bars.length);
    const drawn: string[] = bars.map(() => "");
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
    const put = (i: number, scale: number) => {
      const bar = bars[i];
      const value = `scaleY(${scale.toFixed(2)})`;
      if (!bar || drawn[i] === value) return;
      drawn[i] = value;
      bar.style.transform = value;
    };
    // Silence: no frames, just a cheap look at the level a few times a second.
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
        for (let i = 0; i < bars.length; i += 1) put(i, rest + (1 - rest) * (history[i] ?? 0));
      } else {
        for (let i = 0; i < bars.length; i += 1) {
          const distance = Math.abs(i - middle) / middle;
          const shape = 1 - 0.7 * distance * distance;
          const flutter = 0.8 + 0.2 * Math.sin(now / 70 + i * 1.9);
          put(i, rest + (1 - rest) * smooth * shape * flutter);
        }
      }
      // Every bar is back at rest once the silence has crossed the whole trace.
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
    <div ref={ref} className={`meter meter-${kind}`} aria-hidden="true">
      {Array.from({ length: count }, (_, i) => (
        <i key={i} />
      ))}
    </div>
  );
}

function Viz({ engine, phase, muted }: { engine: Engine; phase: Phase; muted: boolean }) {
  switch (phase) {
    case "connecting":
      return (
        <div className="viz viz-sweep" aria-hidden="true">
          <i />
        </div>
      );
    case "listening":
      return (
        <div className={`viz${muted ? " viz-muted" : ""}`}>
          <Meter engine={engine} kind="trace" live={!muted} />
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
        <div className="viz">
          <Meter engine={engine} kind="voice" live />
        </div>
      );
    default:
      return null;
  }
}

// ---------------------------------------------------------------- small parts

function IconButton(props: {
  label: string;
  onClick: () => void;
  children: ReactNode;
  pressed?: boolean;
  tone?: "stop" | "warn";
}) {
  return (
    <button
      type="button"
      className={`icon-button${props.tone ? ` is-${props.tone}` : ""}`}
      title={props.label}
      aria-label={props.label}
      aria-pressed={props.pressed}
      onClick={props.onClick}
    >
      {props.children}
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

/** One caption line. When the text is too long the end stays visible, unless wrapping is on. */
function CaptionLine({ who, text, tone, wrap }: { who: string; text: string; tone: "user" | "model"; wrap?: boolean }) {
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

function Countdown({ request }: { request: ConfirmRequest }) {
  const autoAt = request.autoAt ?? 0;
  const [left, setLeft] = useState(() => Math.max(0, autoAt - Date.now()));
  // Fixed on mount so the ring animation is not restarted by the seconds ticking.
  const [startMs] = useState(() => Math.max(0, autoAt - Date.now()));
  useEffect(() => {
    const timer = setInterval(() => setLeft(Math.max(0, autoAt - Date.now())), 200);
    return () => clearInterval(timer);
  }, [autoAt]);
  const total = Math.max(1, request.totalMs);
  const circumference = 2 * Math.PI * 13;
  const startOffset = circumference * (1 - Math.min(1, startMs / total));
  return (
    <div className="countdown" role="timer" aria-label={`Faz sozinho em ${Math.ceil(left / 1000)} segundos`}>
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
      <span>{Math.ceil(left / 1000)}</span>
    </div>
  );
}

function ConfirmCard({ request, leaving, onAnswer }: { request: ConfirmRequest; leaving: boolean; onAnswer: (ok: boolean) => void }) {
  const auto = request.autoAt !== null;
  return (
    <section className={`card confirm-card${leaving ? " is-leaving" : ""}`} role="alertdialog" aria-label={request.title}>
      <div className="card-head">
        {auto ? <Countdown key={`${request.id}-${request.autoAt}`} request={request} /> : <span className="card-glyph">{icons.ask}</span>}
        <div className="card-copy">
          <h2>{request.title}</h2>
          {request.detail ? <p>{request.detail}</p> : null}
        </div>
      </div>
      <div className="card-actions">
        {auto ? null : <span className="card-hint">ou responda falando</span>}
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

const FIX_LABEL: Record<NonNullable<EngineError["fix"]>, string> = {
  settings: "Ver modelo e chave",
  retry: "Tentar de novo",
  microphone: "Escolher microfone",
};

function ErrorCard({ error, leaving, onFix, onDismiss }: { error: EngineError; leaving: boolean; onFix: () => void; onDismiss: () => void }) {
  return (
    <section className={`card error-card${leaving ? " is-leaving" : ""}`} role="alert">
      <div className="card-head">
        <span className="card-glyph is-danger">{icons.alert}</span>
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

// ---------------------------------------------------------------- HUD

/** Room around the content for the shadow. Keep in sync with .hud-stage in hud.css. */
const CAPTION_MS = 4000;
const INTRO_MS = 4500;
const REPORT_TOAST_MS = 8000;

function formatDuration(ms: number): string {
  const seconds = Math.max(0, Math.round(ms / 1000));
  return seconds >= 60 ? `${Math.floor(seconds / 60)} min ${seconds % 60} s` : `${seconds} s`;
}

export function Hud({ engine }: { engine: Engine }) {
  const subscribe = useCallback((listener: () => void) => engine.subscribe(listener), [engine]);
  const snap = useSyncExternalStore(subscribe, () => engine.getSnapshot());
  const [config, setResponseMode] = useConfig();
  const responseMode: ResponseMode = config.voiceReplies === "off" ? "text" : (config.responseMode ?? "both");
  const textOnly = responseMode === "text";
  const { phase } = snap;
  const running = phase !== "off" && phase !== "error";
  const [historyOpen, setHistoryOpen] = useState(false);
  const history = snap.history ?? [];
  const showHistoryToggle = running || history.length > 0;
  const actionStatus: Record<string, string> = {
    pending: "Vou fazer",
    ok: "Fiz",
    unchanged: "Sem mudança",
    failed: "Falhou",
    cancelled: "Cancelado",
  };

  // ---- window size follows the content
  const stageRef = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    const stage = stageRef.current;
    if (!stage) return;
    let lastW = 0;
    let lastH = 0;
    const report = () => {
      const rect = stage.getBoundingClientRect();
      const width = Math.ceil(rect.width);
      const height = Math.ceil(rect.height);
      if (width === lastW && height === lastH) return;
      lastW = width;
      lastH = height;
      if (inTauri) void shell.hudResize(width, height).catch(() => {});
    };
    const observer = new ResizeObserver(report);
    observer.observe(stage);
    report();
    return () => observer.disconnect();
  }, []);

  // ---- typing
  const inputRef = useRef<HTMLInputElement>(null);
  const [draft, setDraft] = useState("");
  const setTyping = useCallback(
    (open: boolean) => {
      engine.setTyping(open);
      if (inTauri) void shell.hudTyping(open).catch(() => {});
      if (!open) setDraft("");
    },
    [engine],
  );
  const typing = snap.typing && phase !== "error";
  useEffect(() => {
    if (!typing) return;
    const timer = setTimeout(() => inputRef.current?.focus(), 40);
    return () => clearTimeout(timer);
  }, [typing]);
  // The session ended while the box was open: give the focus back.
  const wasRunning = useRef(false);
  useEffect(() => {
    if (wasRunning.current && !running && snap.typing) setTyping(false);
    wasRunning.current = running;
  }, [snap.typing, running, setTyping]);

  const submit = () => {
    const text = draft.trim();
    if (text) engine.sendText(text);
    setTyping(false);
  };

  // ---- Esc: close the text box, else refuse what is being asked
  const confirm = snap.confirm;
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== "Escape") return;
      if (typing) setTyping(false);
      else if (confirm) engine.answerConfirm(confirm.id, false);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [typing, confirm, engine, setTyping]);

  // ---- captions: fade after the last change, longer for longer or text-only replies; pause on hover in text mode
  const [captionsOn, setCaptionsOn] = useState(false);
  const [captionsHovered, setCaptionsHovered] = useState(false);
  useEffect(() => {
    if (!snap.userText && !snap.modelText) {
      setCaptionsOn(false);
      return;
    }
    setCaptionsOn(true);
    if (textOnly && captionsHovered) return;
    const duration = textOnly
      ? Math.max(8000, snap.modelText.length * 90)
      : Math.max(CAPTION_MS, snap.modelText.length * 70);
    const timer = setTimeout(() => setCaptionsOn(false), duration);
    return () => clearTimeout(timer);
  }, [snap.userText, snap.modelText, textOnly, captionsHovered]);

  // ---- provider, model and cost: on hover, on keyboard focus, and by itself when a session starts
  const [hover, setHover] = useState(false);
  const [intro, setIntro] = useState(false);
  useEffect(() => {
    if (!running) {
      setIntro(false);
      return;
    }
    setIntro(true);
    const timer = setTimeout(() => setIntro(false), INTRO_MS);
    return () => clearTimeout(timer);
  }, [running]);

  const showConfirm = confirm !== null && running;
  const showError = phase === "error" && snap.error !== null;
  const showCaptions =
    captionsOn &&
    running &&
    !showConfirm &&
    !typing &&
    (responseMode === "text" || (responseMode === "both" && config.captions));
  const lastTextOnlyRef = useRef(textOnly);
  if (showCaptions) lastTextOnlyRef.current = textOnly;
  const captionTextMode = showCaptions ? textOnly : lastTextOnlyRef.current;
  // By itself only while nothing else is under the pill. On hover it goes below the captions, and on idle too.
  const showMeta = (phase === "off" ? hover && !typing : running && (hover || (intro && !showCaptions))) && !showConfirm;
  // Once something else has taken the place, the introduction is over for this session.
  useEffect(() => {
    if (showCaptions || showConfirm) setIntro(false);
  }, [showCaptions, showConfirm]);

  const meta = usePresence(showMeta);
  const captions = usePresence(showCaptions, 220);
  const confirmCard = usePresence(showConfirm);
  const errorCard = usePresence(showError);
  const lastConfirm = useLast(confirm);
  const lastError = useLast(snap.error);

  const fixError = () => {
    const fix = snap.error?.fix;
    if (fix === "retry") void engine.start();
    else if (inTauri) void shell.openSettings(fix === "microphone" ? "microphone" : "modelo").catch(() => {});
  };
  const openSettings = () => {
    if (inTauri) void shell.openSettings().catch(() => {});
  };

  const label = phase === "acting" ? (snap.action ?? LABELS.acting) : phase === "listening" && snap.muted ? "Microfone desligado" : LABELS[phase];
  const sub = phase === "yielding" ? "volto quando soltar" : phase === "confirming" && confirm ? (confirm.autoAt !== null ? "faço sozinho em instantes" : "responda sim ou não") : null;
  const glyph =
    phase === "acting" ? icons.pointer : phase === "yielding" ? icons.hold : phase === "confirming" ? icons.ask : phase === "error" ? icons.alert : <Mark />;
  const modelName = CATALOG[snap.provider].models.find((m) => m.id === snap.model)?.label ?? snap.model;
  const [reportDismissed, setReportDismissed] = useState(false);
  const [reportHovered, setReportHovered] = useState(false);
  const [copied, setCopied] = useState(false);
  const [reportErrorDismissed, setReportErrorDismissed] = useState(false);
  const reportKey = snap.lastReport ? `${snap.lastReport.id}:${snap.lastReport.endedAt}` : "";
  useEffect(() => {
    if (!snap.lastReport || phase !== "off") return;
    setReportDismissed(false);
    setCopied(false);
    const timer = setTimeout(() => {
      if (!reportHovered) setReportDismissed(true);
    }, REPORT_TOAST_MS);
    return () => clearTimeout(timer);
  }, [reportKey, phase, reportHovered, snap.lastReport]);
  useEffect(() => {
    if (snap.reportError) setReportErrorDismissed(false);
  }, [snap.reportError]);
  const reportVisible = phase === "off" && !!snap.lastReport && !snap.reportError && !reportDismissed;
  const reportErrorVisible = phase === "off" && !!snap.reportError && !reportErrorDismissed;
  const copyReport = async () => {
    if (!snap.lastReport || !inTauri) return;
    try {
      const report = await shell.reportRead(snap.lastReport.id);
      await navigator.clipboard.writeText(report.markdown);
      setCopied(true);
    } catch {
      setCopied(false);
    }
  };
  const metaText =
    phase === "off"
      ? `${snap.providerName} · ${modelName}`
      : `${snap.providerName} · ${modelName} · ${formatCost(snap.usage.usd, snap.usage.inputTokens + snap.usage.outputTokens)}`;

  return (
    <div className="hud-stage" ref={stageRef}>
      <div
        className="hud"
        data-phase={phase}
        data-muted={snap.muted || undefined}
        onPointerEnter={() => setHover(true)}
        onPointerLeave={() => setHover(false)}
        onFocus={() => setHover(true)}
        onBlur={() => setHover(false)}
      >
        {phase === "off" && !typing ? (
          <div className="pill pill-off" key="off">
            <button type="button" className="pill-start" onClick={() => void engine.start()} title="Começar a ouvir" aria-label="Começar a ouvir">
              <span className="glyph">
                <Mark size={16} />
              </span>
              <span className="pill-name">LowFly</span>
              <Keys hotkey={config.hotkey} />
            </button>
            <IconButton label="Digitar" onClick={() => setTyping(true)}>
              {icons.keyboard}
            </IconButton>
            <IconButton label="Configurações" onClick={openSettings}>
              {icons.settings}
            </IconButton>
          </div>
        ) : (
          <div className="pill pill-live" key="live">
            <span className="glyph">{glyph}</span>
            {typing ? (
              <form
                className="type-box"
                onSubmit={(event) => {
                  event.preventDefault();
                  submit();
                }}
              >
                <input
                  ref={inputRef}
                  value={draft}
                  onChange={(event) => setDraft(event.target.value)}
                  placeholder="Escreva o que fazer"
                  aria-label="Escreva o que fazer"
                  spellCheck={false}
                  autoComplete="off"
                />
                <IconButton label="Enviar (Enter)" onClick={submit}>
                  {icons.send}
                </IconButton>
              </form>
            ) : (
              <div className="status" role="status" aria-live="polite" key={phase}>
                <Viz engine={engine} phase={phase} muted={snap.muted} />
                <div className="status-copy">
                  <span className="status-label" title={label}>
                    {label}
                  </span>
                  {sub ? <span className="status-sub">{sub}</span> : null}
                </div>
              </div>
            )}
            <div className="pill-buttons">
              {running ? (
                <>
                  <IconButton
                    label={snap.muted ? "Ligar o microfone" : "Desligar o microfone"}
                    pressed={snap.muted}
                    tone={snap.muted ? "warn" : undefined}
                    onClick={() => engine.setMuted(!snap.muted)}
                  >
                    {snap.muted ? icons.micOff : icons.mic}
                  </IconButton>
                  <IconButton label={typing ? "Fechar o texto (Esc)" : "Digitar"} pressed={typing} onClick={() => setTyping(!typing)}>
                    {typing ? icons.close : icons.keyboard}
                  </IconButton>
                </>
              ) : null}
              <IconButton label="Configurações" onClick={openSettings}>
                {icons.settings}
              </IconButton>
              {running ? (
                <IconButton label="Parar" tone="stop" onClick={() => engine.stop()}>
                  {icons.stop}
                </IconButton>
              ) : (
                <IconButton label="Fechar" onClick={() => (typing ? setTyping(false) : engine.stop())}>
                  {icons.close}
                </IconButton>
              )}
            </div>
            {phase === "acting" ? <span className="runway" aria-hidden="true" /> : null}
          </div>
        )}

        {(running && !typing) || snap.guideActive ? (
          <div className="hud-chips">
            {running && !typing ? (
              <>
                <button type="button" className="model-chip" onClick={() => inTauri && void shell.openSettings("modelo").catch(() => {})} title="Trocar modelo" aria-label={`Modelo ativo: ${modelName}. Abrir configurações de modelo`}>
                  <span className="meta-dot" aria-hidden="true" />
                  <span>{modelName}</span>
                </button>
                <button
                  type="button"
                  className="mode-chip"
                  data-mode={responseMode}
                  onClick={() => setResponseMode(nextResponseMode(responseMode))}
                  title={`Modo de resposta: ${RESPONSE_MODE_LABEL[responseMode]}. Clique para alternar.`}
                  aria-label={`Modo de resposta: ${RESPONSE_MODE_LABEL[responseMode]}. Clique para alternar.`}
                >
                  {responseMode === "both" ? icons.modeBoth : responseMode === "voice" ? icons.modeVoice : icons.modeText}
                  <span>{RESPONSE_MODE_LABEL[responseMode]}</span>
                </button>
              </>
            ) : null}
            {snap.guideActive ? (
              <div className="guide-chip" role="status" aria-label="Guia persistente ativo">
                <span className="guide-chip-label">Mostrando na tela</span>
                <button type="button" className="guide-dismiss" onClick={() => engine.dismissGuide?.()} aria-label="Dispensar guia" title="Dispensar guia">
                  X
                </button>
              </div>
            ) : null}
          </div>
        ) : null}

        {showHistoryToggle ? (
          <section className={`history${historyOpen ? " is-open" : ""}`}>
            <button
              type="button"
              className="history-toggle"
              aria-expanded={historyOpen}
              aria-controls="session-history"
              onClick={() => setHistoryOpen((open) => !open)}
            >
              <span>Histórico</span>
              <span className="history-count" aria-label={`${history.length} turnos`}>{history.length}</span>
              <span className="history-chevron" aria-hidden="true">{historyOpen ? "−" : "+"}</span>
            </button>
            {historyOpen ? (
              <div className="history-panel" id="session-history" aria-label="Histórico desta sessão">
                {history.length ? (
                  <ol className="history-list">
                    {history.map((entry) => (
                      <li className="history-entry" key={entry.id}>
                        {entry.userText ? <div className="history-row"><span className="history-label">Ouvi</span><p>{entry.userText}</p></div> : null}
                        {entry.actions.length ? (
                          <div className="history-row">
                            <span className="history-label">Ações</span>
                            <div className="history-actions">
                              {entry.actions.map((action, index) => (
                                <span className={`history-action is-${action.status}`} key={`${entry.id}-${index}`} title={action.detail || undefined}>
                                  <span>{actionStatus[action.status] ?? action.status}</span>
                                  <span>{action.label}</span>
                                </span>
                              ))}
                            </div>
                          </div>
                        ) : null}
                        {entry.modelText ? <div className="history-row"><span className="history-label">Resposta</span><p>{entry.modelText}</p></div> : null}
                      </li>
                    ))}
                  </ol>
                ) : <p className="history-empty">O histórico desta sessão aparecerá aqui.</p>}
                <div className="history-footer">
                  <button type="button" className="history-clear" onClick={() => engine.clearHistory?.()} disabled={!history.length}>Limpar</button>
                </div>
              </div>
            ) : null}
          </section>
        ) : null}

        {captions.mounted ? (
          <div
            className={`captions${captionTextMode ? " is-text-mode" : ""}${captions.leaving ? " is-leaving" : ""}`}
            aria-live="off"
            onPointerEnter={() => setCaptionsHovered(true)}
            onPointerLeave={() => setCaptionsHovered(false)}
          >
            {snap.userText ? <CaptionLine who="Você" text={snap.userText} tone="user" wrap={captionTextMode} /> : null}
            {snap.modelText ? <CaptionLine who="LowFly" text={snap.modelText} tone="model" wrap={captionTextMode} /> : null}
          </div>
        ) : null}

        {confirmCard.mounted && lastConfirm ? (
          <ConfirmCard request={lastConfirm} leaving={confirmCard.leaving} onAnswer={(ok) => engine.answerConfirm(lastConfirm.id, ok)} />
        ) : null}

        {errorCard.mounted && lastError ? (
          <ErrorCard error={lastError} leaving={errorCard.leaving} onFix={fixError} onDismiss={() => engine.stop()} />
        ) : null}

        {reportVisible && snap.lastReport ? (
          <section className="card report-card" role="status" onPointerEnter={() => setReportHovered(true)} onPointerLeave={() => setReportHovered(false)}>
            <div className="report-heading">
              <span className="report-mark" aria-hidden="true">✓</span>
              <div className="card-copy">
                <h2>Relatório salvo</h2>
                <p>{formatDuration(snap.lastReport.durationMs)} · {snap.lastReport.actions} {snap.lastReport.actions === 1 ? "ação" : "ações"}</p>
              </div>
              <span className={`friction-badge${snap.lastReport.frictionCount ? " has-friction" : ""}`}>
                {snap.lastReport.frictionCount ? `${snap.lastReport.frictionCount} ${snap.lastReport.frictionCount === 1 ? "ponto" : "pontos"} de melhoria` : "Tudo fluido"}
              </span>
            </div>
            <div className="card-actions">
              <button type="button" className="button" onClick={() => void copyReport()}>{copied ? "Copiado!" : "Copiar"}</button>
              <button type="button" className="button is-primary" onClick={() => inTauri && void shell.openSettings("relatorios").catch(() => {})}>Ver relatórios</button>
              <button type="button" className="button report-close" onClick={() => setReportDismissed(true)}>Fechar</button>
            </div>
          </section>
        ) : null}
        {reportErrorVisible ? (
          <div className="report-error" role="status">
            <span>Não foi possível salvar o relatório</span>
            <button type="button" onClick={() => setReportErrorDismissed(true)}>Fechar</button>
          </div>
        ) : null}

        {/* Leaves at once when the captions take its place, so the two are never stacked by surprise. */}
        {meta.mounted && !(meta.leaving && (showCaptions || showConfirm)) ? (
          <div className={`meta${meta.leaving ? " is-leaving" : ""}`} title="Provedor, modelo e custo desta sessão">
            <span className="meta-dot" aria-hidden="true" />
            {metaText}
          </div>
        ) : null}
      </div>
    </div>
  );
}
