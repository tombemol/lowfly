import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  useSyncExternalStore,
} from "react";
import { CATALOG } from "../providers/catalog.ts";
import { inTauri, on, shell } from "../shared/bridge.ts";
import { formatUsd } from "../shared/format.ts";
import {
  isResponseMode,
  nextResponseMode,
  responseModePatch,
} from "../shared/responseMode.ts";
import { applyTheme } from "../shared/theme.ts";
import {
  DEFAULT_CONFIG,
  type AppConfig,
  type Engine,
  type ResponseMode,
  type VoiceRoutine,
} from "../shared/types.ts";
import { CommandPalette } from "./CommandPalette.tsx";
import { FlightStrip } from "./FlightStrip.tsx";
import { HistoryDrawer } from "./HistoryDrawer.tsx";
import {
  CaptionsCard,
  ConfirmCard,
  DictationDraftCard,
  ErrorCard,
  ReportErrorBanner,
  ReportToastCard,
} from "./HudCards.tsx";
import { HudChips } from "./HudChips.tsx";

// ---------------------------------------------------------------- helpers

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

/** Keeps the last non-null value so leaving cards retain content during exit. */
function useLast<T>(value: T | null): T | null {
  const ref = useRef<T | null>(value);
  if (value !== null) ref.current = value;
  return value ?? ref.current;
}

const MOCK_ROUTINES: VoiceRoutine[] = [
  { id: "focus", name: "Modo foco", trigger: "ativar modo foco", enabled: true, steps: [] },
  { id: "daily", name: "Resumo do dia", trigger: "resumo do dia", enabled: true, steps: [] },
  { id: "work", name: "Abrir workspace", trigger: "abrir workspace", enabled: true, steps: [] },
];

function useConfig(): [AppConfig, (next: ResponseMode) => void, boolean] {
  const [config, setConfig] = useState<AppConfig>(() => {
    if (!inTauri) {
      const param = new URLSearchParams(globalThis.location?.search ?? "").get("mode");
      const base: AppConfig = { ...DEFAULT_CONFIG, routines: MOCK_ROUTINES };
      if (isResponseMode(param)) {
        return { ...base, ...responseModePatch(base, param) };
      }
      return base;
    }
    return DEFAULT_CONFIG;
  });
  const [loaded, setLoaded] = useState(() => !inTauri);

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
      setLoaded(true);
    };
    shell.configGet().then(
      (value) => {
        if (!aliveRef.current || sawEventRef.current || pendingRef.current > 0) return;
        configRef.current = value;
        setConfig(value);
        setLoaded(true);
      },
      () => {},
    );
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
          setLoaded(true);
        }
      } catch {
        pendingRef.current -= 1;
        if (aliveRef.current && pendingRef.current === 0) {
          const stored = await shell.configGet().catch(() => null);
          if (stored && aliveRef.current && pendingRef.current === 0) {
            configRef.current = stored;
            setConfig(stored);
            setLoaded(true);
          }
        }
      }
    });
  }, []);

  return [config, setResponseMode, loaded];
}

// ---------------------------------------------------------------- HUD

const CAPTION_MS = 4000;
const INTRO_MS = 4500;
const REPORT_TOAST_MS = 8000;
const PALETTE_MIN_WIDTH = 476;
const PALETTE_MIN_HEIGHT = 456;

function isMockFlag(name: string): boolean {
  if (inTauri) return false;
  const value = new URLSearchParams(globalThis.location?.search ?? "").get(name);
  return value === "1" || value === "true" || value === "";
}

export function Hud({ engine }: { engine: Engine }) {
  const subscribe = useCallback((listener: () => void) => engine.subscribe(listener), [engine]);
  const snap = useSyncExternalStore(subscribe, () => engine.getSnapshot());
  const [config, setResponseMode, configLoaded] = useConfig();

  const responseMode: ResponseMode =
    config.voiceReplies === "off" ? "text" : (config.responseMode ?? "both");
  const textOnly = responseMode === "text";
  const { phase } = snap;
  const running = phase !== "off" && phase !== "error";

  const [historyOpen, setHistoryOpen] = useState(() => isMockFlag("history"));
  const [paletteOpen, setPaletteOpen] = useState(() => isMockFlag("palette"));
  const [somActive, setSomActive] = useState(() => Boolean(config.somOverlayPreview));
  const history = snap.history ?? [];

  useEffect(() => {
    setSomActive(Boolean(config.somOverlayPreview));
  }, [config.somOverlayPreview]);

  // Keep Tauri HUD window theme & density synced with live config.
  useEffect(() => {
    if (!inTauri || !configLoaded) return;
    applyTheme(config.theme, config.density);
  }, [config.theme, config.density, configLoaded]);

  // ---- window resize follows content (coalesced with rAF to avoid per-frame IPC spam)
  const stageRef = useRef<HTMLDivElement>(null);
  const paletteOpenRef = useRef(paletteOpen);
  paletteOpenRef.current = paletteOpen;

  useLayoutEffect(() => {
    const stage = stageRef.current;
    if (!stage) return;
    let lastW = 0;
    let lastH = 0;
    let raf = 0;

    const flush = () => {
      raf = 0;
      const rect = stage.getBoundingClientRect();
      const baseW = Math.ceil(rect.width);
      const baseH = Math.ceil(rect.height);
      const width = paletteOpenRef.current ? Math.max(baseW, PALETTE_MIN_WIDTH) : baseW;
      const height = paletteOpenRef.current ? Math.max(baseH, PALETTE_MIN_HEIGHT) : baseH;
      if (width === lastW && height === lastH) return;
      lastW = width;
      lastH = height;
      if (inTauri) void shell.hudResize(width, height).catch(() => {});
    };

    const schedule = () => {
      if (raf) return;
      raf = requestAnimationFrame(flush);
    };

    const observer = new ResizeObserver(schedule);
    observer.observe(stage);
    flush();
    return () => {
      observer.disconnect();
      if (raf) cancelAnimationFrame(raf);
    };
  }, [paletteOpen]);

  // ---- typing & focus management (unified for typing bar + command palette)
  const inputRef = useRef<HTMLInputElement>(null);
  const [draft, setDraft] = useState("");
  const typing = snap.typing && phase !== "error";
  const wantsFocus = typing || paletteOpen;
  const focusedRef = useRef(false);

  useEffect(() => {
    if (!inTauri) return;
    if (wantsFocus === focusedRef.current) return;
    focusedRef.current = wantsFocus;
    void shell.hudTyping(wantsFocus).catch(() => {});
  }, [wantsFocus]);

  useEffect(() => {
    return () => {
      if (inTauri && focusedRef.current) {
        focusedRef.current = false;
        void shell.hudTyping(false).catch(() => {});
      }
    };
  }, []);

  const setTyping = useCallback(
    (open: boolean) => {
      engine.setTyping(open);
      if (!open) setDraft("");
    },
    [engine],
  );

  // Focus input on the next animation frame when typing mode opens (no swallowed keystrokes).
  useEffect(() => {
    if (!typing || paletteOpen) return;
    const raf = requestAnimationFrame(() => inputRef.current?.focus({ preventScroll: true }));
    return () => cancelAnimationFrame(raf);
  }, [typing, paletteOpen]);

  // Close typing cleanly if a running session ends unexpectedly.
  const wasRunning = useRef(false);
  useEffect(() => {
    if (wasRunning.current && !running && snap.typing) setTyping(false);
    wasRunning.current = running;
  }, [snap.typing, running, setTyping]);

  const submitTyping = useCallback(() => {
    const text = draft.trim();
    if (text) engine.sendText(text);
    setTyping(false);
  }, [draft, engine, setTyping]);

  // ---- global shell events & keyboard shortcuts
  useEffect(() => {
    const off = on("palette-toggle", () => setPaletteOpen((open) => !open));
    return () => {
      void off.then((stop) => stop());
    };
  }, []);

  const confirm = snap.confirm;
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "k") {
        event.preventDefault();
        setPaletteOpen((open) => !open);
        return;
      }
      // Native <Dialog> handles Escape while the Command Palette is open.
      if (paletteOpen) return;
      if (event.key !== "Escape") return;
      if (typing) setTyping(false);
      else if (historyOpen) setHistoryOpen(false);
      else if (confirm) engine.answerConfirm(confirm.id, false);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [paletteOpen, typing, historyOpen, confirm, engine, setTyping]);

  // ---- captions timeout & hover pause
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

  // ---- hover/intro metadata pill (idle info + session cost)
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
    !historyOpen &&
    (responseMode === "text" || (responseMode === "both" && config.captions));
  const lastTextOnlyRef = useRef(textOnly);
  if (showCaptions) lastTextOnlyRef.current = textOnly;
  const captionTextMode = showCaptions ? textOnly : lastTextOnlyRef.current;

  const showMeta =
    !historyOpen &&
    !paletteOpen &&
    !showConfirm &&
    !typing &&
    (phase === "off" ? hover : running && (hover || (intro && !showCaptions)));

  useEffect(() => {
    if (showCaptions || showConfirm) setIntro(false);
  }, [showCaptions, showConfirm]);

  const meta = usePresence(showMeta);
  const captions = usePresence(showCaptions, 200);
  const confirmCard = usePresence(showConfirm);
  const errorCard = usePresence(showError);
  const lastConfirm = useLast(confirm);
  const lastError = useLast(snap.error);

  // ---- post-session diagnostic report toast (8 s auto-timeout, pauses on hover)
  const [reportDismissed, setReportDismissed] = useState(false);
  const [reportHovered, setReportHovered] = useState(false);
  const [reportErrorDismissed, setReportErrorDismissed] = useState(false);
  const reportKey = snap.lastReport ? `${snap.lastReport.id}:${snap.lastReport.endedAt}` : "";

  useEffect(() => {
    if (!snap.lastReport || phase !== "off") return;
    setReportDismissed(false);
    if (reportHovered) return;
    const timer = setTimeout(() => setReportDismissed(true), REPORT_TOAST_MS);
    return () => clearTimeout(timer);
  }, [reportKey, phase, reportHovered, snap.lastReport]);

  useEffect(() => {
    if (snap.reportError) setReportErrorDismissed(false);
  }, [snap.reportError]);

  const reportVisible =
    phase === "off" && Boolean(snap.lastReport) && !snap.reportError && !reportDismissed;
  const reportErrorVisible =
    phase === "off" && Boolean(snap.reportError) && !reportErrorDismissed;

  // ---- actions
  const openSettingsTab = useCallback((tab?: string) => {
    if (inTauri) void shell.openSettings(tab).catch(() => {});
  }, []);

  const fixError = () => {
    const fix = snap.error?.fix;
    if (fix === "retry") void engine.start();
    else openSettingsTab(fix === "microphone" ? "voz" : "modelo");
  };

  const toggleSom = useCallback(() => {
    setSomActive((prev) => {
      const next = !prev;
      void engine.triggerSomPreview?.(next)?.catch?.(() => {});
      return next;
    });
  }, [engine]);

  const cycleResponseMode = useCallback(() => {
    setResponseMode(nextResponseMode(responseMode));
  }, [responseMode, setResponseMode]);

  const modelName =
    CATALOG[snap.provider]?.models.find((m) => m.id === snap.model)?.label ?? snap.model;
  const totalTokens = snap.usage.inputTokens + snap.usage.outputTokens;
  const costText =
    snap.usage.usd !== null
      ? formatUsd(snap.usage.usd)
      : totalTokens <= 0
        ? "sem custo ainda"
        : totalTokens >= 1000
          ? `${(totalTokens / 1000).toFixed(1).replace(".", ",")} mil tokens`
          : `${totalTokens} tokens`;
  const metaText =
    phase === "off"
      ? `${snap.providerName} · ${modelName}`
      : `${snap.providerName} · ${modelName} · ${costText}`;

  return (
    <div className="hud-stage" ref={stageRef}>
      <div
        className="hud"
        data-phase={phase}
        data-muted={snap.muted || undefined}
        onPointerEnter={() => setHover(true)}
        onPointerLeave={() => setHover(false)}
        onFocus={() => setHover(true)}
        onBlur={(event) => {
          if (!event.currentTarget.contains(event.relatedTarget as Node | null)) {
            setHover(false);
          }
        }}
      >
        <FlightStrip
          engine={engine}
          snap={snap}
          hotkey={config.hotkey}
          paletteHotkey={config.paletteHotkey}
          captureMode={config.captureMode}
          typing={typing}
          draft={draft}
          onDraftChange={setDraft}
          onSetTyping={setTyping}
          onSubmitTyping={submitTyping}
          inputRef={inputRef}
          historyOpen={historyOpen}
          historyCount={history.length}
          onToggleHistory={() => setHistoryOpen((open) => !open)}
          onOpenPalette={() => setPaletteOpen(true)}
          onOpenSettings={() => openSettingsTab()}
        />

        {!typing ? (
          <HudChips
            snap={snap}
            config={config}
            modelName={modelName}
            responseMode={responseMode}
            somActive={somActive}
            onOpenModelSettings={() => openSettingsTab("modelo")}
            onCycleResponseMode={cycleResponseMode}
            onDismissGuide={() => engine.dismissGuide?.()}
            onToggleSom={toggleSom}
          />
        ) : null}

        {snap.dictationDraft ? (
          <DictationDraftCard
            draft={snap.dictationDraft}
            onRetry={() => engine.retryDictationDraft?.()}
            onDismiss={() => engine.dismissDictationDraft?.()}
          />
        ) : null}

        {historyOpen ? (
          <HistoryDrawer
            history={history}
            running={running}
            onRetry={(userText) => {
              engine.sendText(userText);
              setHistoryOpen(false);
            }}
            onClear={() => engine.clearHistory?.()}
            onClose={() => setHistoryOpen(false)}
          />
        ) : null}

        {captions.mounted ? (
          <CaptionsCard
            userText={snap.userText}
            modelText={snap.modelText}
            textMode={captionTextMode}
            leaving={captions.leaving}
            onHoverChange={setCaptionsHovered}
          />
        ) : null}

        {confirmCard.mounted && lastConfirm ? (
          <ConfirmCard
            request={lastConfirm}
            muted={snap.muted}
            leaving={confirmCard.leaving}
            onAnswer={(ok) => engine.answerConfirm(lastConfirm.id, ok)}
          />
        ) : null}

        {errorCard.mounted && lastError ? (
          <ErrorCard
            error={lastError}
            leaving={errorCard.leaving}
            onFix={fixError}
            onDismiss={() => engine.stop()}
          />
        ) : null}

        {reportVisible && snap.lastReport ? (
          <ReportToastCard
            report={snap.lastReport}
            onViewReports={() => openSettingsTab("relatorios")}
            onDismiss={() => setReportDismissed(true)}
            onHoverChange={setReportHovered}
          />
        ) : null}

        {reportErrorVisible && snap.reportError ? (
          <ReportErrorBanner
            message={snap.reportError}
            onDismiss={() => setReportErrorDismissed(true)}
          />
        ) : null}

        {meta.mounted && !(meta.leaving && (showCaptions || showConfirm)) ? (
          <div className={`meta${meta.leaving ? " is-leaving" : ""}`} title="Provedor, modelo e custo desta sessão">
            <span className="meta-dot" aria-hidden="true" />
            {metaText}
          </div>
        ) : null}
      </div>

      <CommandPalette
        open={paletteOpen}
        onClose={() => setPaletteOpen(false)}
        engine={engine}
        snap={snap}
        config={config}
        responseMode={responseMode}
        somActive={somActive}
        onCycleResponseMode={cycleResponseMode}
        onToggleSom={toggleSom}
        onOpenSettingsTab={(tab) => openSettingsTab(tab)}
      />
    </div>
  );
}
