// The live session: connects ears, brain, hands and HUD. One rule above all: it never gets stuck.
import { activeModel, activeVoice, CATALOG } from "../providers/catalog.ts";
import type { shell as realShell, on as realOn } from "../shared/bridge.ts";
import {
  DEFAULT_CONFIG,
  type Action,
  type ActResult,
  type AppConfig,
  type AppRule,
  type Brain,
  type BrainOptions,
  type ConfirmRequest,
  type DesktopContext,
  type DiagnosticEvent,
  type Engine,
  type EngineSnapshot,
  type Net,
  type ObserveOptions,
  type Phase,
  type ProviderId,
  type SessionEndReason,
  type SessionReportTotals,
  type SessionTurnEntry,
  type ToolCall,
  type ToolResult,
} from "../shared/types.ts";
import { classifyTool, createActionLoop } from "./action-loop.ts";
import type { Mic, Player } from "./audio.ts";
import { isLoopbackEndpoint } from "./cascade/stt.ts";
import { createNeuralTts, type NeuralTts } from "./cascade/tts.ts";
import { createDictationController } from "./dictation.ts";
import { systemPrompt } from "./prompt.ts";
import { matchLocalCommand, type LocalCommand } from "./reflex.ts";
import { describe, describeToolName, toAction, TOOLS } from "./tools.ts";

export interface Deps {
  shell: typeof realShell;
  on: typeof realOn;
  net: Net;
  openMic(
    deviceId: string | null,
    rate: number,
    onChunk: (pcm: Int16Array, loudness: number) => void,
    onLost: () => void,
  ): Promise<Mic>;
  createPlayer(): Pick<
    Player,
    "speak" | "clear" | "level" | "chime" | "playing" | "speakingLocally" | "onIdle"
  > & {
    enqueue: (pcm: Int16Array, itemId?: string) => void;
    playedMs?: (itemId: string) => number | null;
    enqueueEncoded?: (bytes: Uint8Array) => Promise<void>;
    beginStream?: Player["beginStream"];
    pushStreamChunk?: Player["pushStreamChunk"];
    endStream?: Player["endStream"];
    cancelStream?: Player["cancelStream"];
    onFirstPlayed?: (atMs: number) => void;
  };
  createBrain(
    options: BrainOptions & {
      provider: ProviderId;
      sttHints: string[];
      vadThresholdDb?: number;
      onLocalReflex?: (text: string) => boolean;
    },
  ): Brain;
}

/** Tool calls in a row without a word from the user before LowFly stops and asks. */
const MAX_STEPS = 60;
const COUNTDOWN_MS = 3000;
/** A question nobody answers is dropped, so the session can go idle. */
const QUESTION_MS = 60000;
const CONNECT_MS = 15000;
/** The action label stays this long after a step, so chained steps do not flicker. */
const LINGER_MS = 1500;
const PRE_READY_MAX = 25;
const WITHDRAWN_MAX = 256;
const MAX_ROUTINE_STEPS = 20;
const MAX_CLIPBOARD_CHARS = 4000;

const plain = (text: string) =>
  text
    .replace(/[\u2018\u2019\u201B\u02BC]/g, "'")
    .normalize("NFD")
    .replace(/\p{M}/gu, "")
    .toLowerCase()
    .replace(/[^\p{L}\p{N}' ]+/gu, " ")
    .replace(/\s+/g, " ")
    .trim();

const NO =
  /\b(nao|cancela|cancelar|cancele|espera|perai|desiste|nunca|jamais|recuso|stop|cancel|do not|don't|dont|did not|didn't|didnt|haven't|havent|hasn't|hasnt|hadn't|hadnt|won't|wont|wouldn't|wouldnt|shouldn't|shouldnt|couldn't|couldnt|isn't|isnt|aren't|arent|not|cannot|can't|cant|never|nope|refuse|deny|decline|wait)\b|^no$|(?:\b(?:actually|wait|please|oh|ok|okay|yeah|yes|hmm|uh|um|but|and|sorry|hey)\s+no\b)|\bno (?:don't|dont|stop|wait|cancel|i|never|not|thanks|thank you|way|please|go ahead|do it|send|delete|pay|confirm|approve|yes|yeah|yep|sure|ok|okay|proceed|run|continue|sim|pode|vai|manda|envia|confirmo|confirma|confirmar|mandar|enviar|isso|si|dale|apaga|apagar|exclui|excluir|deleta|deletar|paga|pagar|borrar|ejecutar|hacerlo|gracias|beleza|claro|bora|faz|faca)\b|\bdeixa (pra la|para la|quieto|isso|assim)\b|^deixa$|^(para|pare|parar)( (tudo|isso|ai|agora|com isso|por favor))?$|\bpara (tudo|isso|ai|agora|com isso)\b/;

const YES =
  /\b(sim|pode|confirmo|confirma|confirmar|manda|mandar|envia|enviar|vai|isso|claro|ok|okay|beleza|bora|faz|faca|yes|yeah|yep|sure|go ahead|do it|si|dale)\b/;

/** Irreversible actions (send, delete, pay) require standalone anchored affirmative phrases. */
const YES_SEND =
  /^(?:sim|pode|pode mandar|pode enviar|manda|mandar|envia|enviar|confirmo|confirma|confirmar|ok|okay|beleza|bora|claro|vai|vai la|yes|yeah|yep|sure|confirm|approve|go ahead|send|send it|do it|si|dale)(?: (?:pode mandar|pode enviar|manda|mandar|envia|enviar|confirmo|confirma|confirm|approve|send it|it|isso))?(?: (?:por favor|please|agora|now))?$/;
const YES_DELETE =
  /^(?:sim|pode|pode apagar|pode excluir|pode deletar|apaga|apagar|exclui|excluir|deleta|deletar|confirmo|confirma|confirmar|ok|okay|beleza|bora|claro|vai|yes|yeah|yep|sure|confirm|approve|go ahead|delete|delete it|do it|si|dale)(?: (?:pode apagar|pode excluir|pode deletar|apaga|apagar|exclui|excluir|deleta|deletar|confirmo|confirma|confirm|approve|delete it|it|isso))?(?: (?:por favor|please|agora|now))?$/;
const YES_PAY =
  /^(?:sim|confirmo|confirma|confirmar|yes|confirm|approve|go ahead)(?: (?:pode pagar|confirmo|confirma|confirm|approve|pay|it|isso))?(?: (?:por favor|please|agora|now))?$|^(?:pode pagar|pagar agora)(?: (?:por favor|please|agora|now))?$/;
const YES_IRREVERSIBLE = { send: YES_SEND, delete: YES_DELETE, pay: YES_PAY } as const;

/** Words that correct the command instead of stopping it. */
const FIX = /\b(errado|errei|na verdade|quer dizer|melhor nao|volta|corrige|outra coisa|wrong|actually|i mean)\b/;

const CLIPBOARD_INTENT =
  /\b(clipboard|area de transferencia|copiei|copiado|copiada|ctrl\s+c|ctrl\s+v|paste|colar|cola isso|copied)\b/;

const CLIPBOARD_NEGATION =
  /\b(?:nao|nunca|jamais|sem|never|without|sin|stop|evite|evita|avoid|don't|dont|do not|cannot|can't|cant|won't|wont)\b|\bno (?:leia|ler|leas|leer|cole|colar|pegues|pegar|pegue|uses|usar|use|acesse|acessar|access|read|paste|copy|copie|olhe|ver|mira|check|share|compartilhe|envie|mande)\b/;

function hasClipboardIntent(text: string): boolean {
  const said = plain(text);
  if (!said || NO.test(said) || CLIPBOARD_NEGATION.test(said)) return false;
  return CLIPBOARD_INTENT.test(said);
}

/** true: what was said over a running action means "stop" or "not that". Room noise and other talk are false. */
export function wantsStop(text: string): boolean {
  const said = plain(text);
  return said !== "" && (NO.test(said) || FIX.test(said));
}

const saidCancelOnly = (text: string): boolean => {
  const said = plain(text);
  return said !== "" && (NO.test(said) || FIX.test(said));
};

/** Spoken answer to a confirmation. null = the user is talking about something else. */
export function spokenAnswer(text: string, kind: ConfirmRequest["kind"] = "other"): boolean | null {
  const said = plain(text);
  if (!said) return null;
  if (NO.test(said) || FIX.test(said)) return false;
  if (kind !== "other") {
    if (text.includes("?")) return null;
    return YES_IRREVERSIBLE[kind].test(said) ? true : null;
  }
  return YES.test(said) ? true : null;
}

function isLocalProvider(config: AppConfig): boolean {
  if (config.provider === "ollama") {
    const ep = config.endpoints.ollama?.trim() || CATALOG.ollama.endpoint || "http://127.0.0.1:11434";
    return isLoopbackEndpoint(ep);
  }
  if (config.provider === "custom") {
    const ep = config.endpoints.custom?.trim() || CATALOG.custom.endpoint;
    return isLoopbackEndpoint(ep);
  }
  return false;
}

function matchAppRule(config: AppConfig, ctx: DesktopContext | null): AppRule | null {
  const proc = ctx?.foreground?.process?.trim().toLowerCase();
  if (!proc || !Array.isArray(config.appRules)) return null;
  const procBase = proc.replace(/\.exe$/i, "");
  for (const rule of config.appRules) {
    const target = rule.process?.trim().toLowerCase();
    if (!target) continue;
    const targetBase = target.replace(/\.exe$/i, "");
    if (proc === target || procBase === targetBase || procBase.startsWith(`${targetBase}.`)) {
      return rule;
    }
  }
  return null;
}

function routineStepToAction(step: Record<string, unknown>): Action | string | null {
  if (typeof step.name === "string" && step.name.trim()) {
    const args =
      step.args && typeof step.args === "object" && !Array.isArray(step.args)
        ? (step.args as Record<string, unknown>)
        : Object.fromEntries(Object.entries(step).filter(([key]) => key !== "name" && key !== "args"));
    return toAction(step.name, args);
  }
  if (typeof step.kind === "string" && step.kind.trim()) {
    const kind = step.kind.trim();
    if (kind === "open_app" && typeof step.name === "string") return { kind: "open_app", name: step.name };
    if (kind === "open_url" && typeof step.url === "string") return { kind: "open_url", url: step.url };
    if (kind === "wait") {
      return { kind: "wait", ms: Math.min(10000, Math.max(200, Number(step.ms ?? 1000) || 1000)) };
    }
    if (kind === "key" && typeof step.keys === "string") {
      const repeat = Number(step.repeat ?? 1);
      return { kind: "key", keys: step.keys, repeat: Number.isFinite(repeat) ? Math.min(50, Math.max(1, Math.round(repeat))) : 1 };
    }
    if (kind === "type" && typeof step.text === "string") {
      return { kind: "type", text: step.text, clear: Boolean(step.clear), submit: Boolean(step.submit) };
    }
    if (kind === "window" || kind === "system" || kind === "click" || kind === "hover" || kind === "scroll" || kind === "drag") {
      return toAction(kind, step);
    }
    if (kind === "highlight") return toAction("point_at", step);
  }
  return "unsupported routine step";
}

function allowGlobalTrace(): boolean {
  const metaEnv = (import.meta as { env?: { DEV?: boolean } }).env;
  return Boolean(metaEnv?.DEV || (globalThis as { __LOWFLY_ALLOW_TRACE__?: boolean }).__LOWFLY_ALLOW_TRACE__);
}

interface Pending {
  request: ConfirmRequest;
  callId: string;
  toolName: string;
  /** The server withdrew the call because the user spoke. We still wait to understand what they said. */
  withdrawn: boolean;
  timer: ReturnType<typeof setTimeout> | null;
  settle(ok: boolean): void;
}

interface SessionMeta {
  sessionId: string;
  startedAt: number;
  appVersion: string;
  os: string;
  provider: ProviderId;
  model: string;
}

export function createEngineWith(deps: Deps): Engine {
  const { shell, on, net } = deps;
  const listeners = new Set<() => void>();
  let config: AppConfig = DEFAULT_CONFIG;
  let snapshot: EngineSnapshot = {
    phase: "off",
    provider: config.provider,
    providerName: CATALOG[config.provider].name,
    model: activeModel(config).id,
    muted: false,
    typing: false,
    userText: "",
    modelText: "",
    action: null,
    history: [],
    guideActive: false,
    overlayMode: "act",
    confirm: null,
    error: null,
    usage: { inputTokens: 0, outputTokens: 0, usd: null, startedAt: null },
    dictating: false,
    pttActive: false,
    dictationDraft: null,
    reconnecting: false,
    activeProfile: null,
    lastActionMs: null,
    guardError: null,
    aecActive: null,
  };

  let player: ReturnType<Deps["createPlayer"]> | null = null;
  let tts: NeuralTts | null = null;
  let brain: Brain | null = null;
  let brainUsesCascadeReflex = false;
  let mic: Mic | null = null;
  let desktop: DesktopContext | null = null;
  let activeRule: AppRule | null = null;
  /** Grows with every start and stop; stale async work compares it and gives up. */
  let epoch = 0;
  let routineGen = 0;
  let somPreviewGen = 0;
  let starting: Promise<void> | null = null;
  let ready = false;
  let preReady: Int16Array[] = [];
  const loop = createActionLoop();
  let frameCounter = 0;
  let currentFrameTag = "f0";
  let history: SessionTurnEntry[] = [];
  let currentTurn: SessionTurnEntry | null = null;
  let micLevel = 0;
  let sessionMeta: SessionMeta | null = null;
  let startedAt = 0;
  let reportFinalized = false;
  let lastTtsAudioAt = 0;
  const totals: SessionReportTotals = emptyTotals();
  let events: DiagnosticEvent[] = [];

  const dictation = createDictationController({
    foregroundHwnd: () => shell.foregroundHwnd?.() ?? Promise.resolve(0),
    dictateInsert: (text, paste, expectedHwnd) =>
      shell.dictateInsert
        ? shell.dictateInsert(text, paste, expectedHwnd)
        : Promise.resolve({ ok: false, inserted: false, focusedWindow: null, reason: "unavailable" }),
  });
  let dictationBuffers: string[] = [];
  let dictationDraft: string | null = null;
  let dictationDraftGen = 0;
  let pttActive = false;
  let activeUserText = "";
  let activeUserTurnId = 0;

  function emptyTotals(): SessionReportTotals {
    return {
      turns: 0,
      actions: 0,
      actionFailures: 0,
      actionCancellations: 0,
      pointFallbacks: 0,
      coordinateClicks: 0,
      unchangedActions: 0,
      loopBlocked: 0,
      confirmations: 0,
      confirmationRejections: 0,
      takeovers: 0,
      disconnects: 0,
      memoryRecalls: 0,
      memorySaves: 0,
      inputTokens: 0,
      outputTokens: 0,
      estimatedUsd: null,
      droppedEvents: 0,
    };
  }
  const speakEnabled = (c: AppConfig) => c.responseMode !== "text" && c.voiceReplies !== "off";
  const effectiveConfirm = () => activeRule?.confirmOverride ?? config.confirm;
  const effectiveDictationStyle = () => activeRule?.dictationStyle ?? config.dictationStyle ?? "message";

  function record(
    kind: DiagnosticEvent["kind"],
    code?: string,
    details?: Pick<DiagnosticEvent, "source" | "durationMs" | "changed" | "reasonCode">,
  ) {
    if (!startedAt) return;
    if (events.length >= 500) {
      totals.droppedEvents += 1;
      return;
    }
    events.push({ atMs: Math.max(0, Date.now() - startedAt), kind, ...(code ? { code } : {}), ...details });
  }

  function finalizeReport(reason: SessionEndReason) {
    if (reportFinalized || !sessionMeta || sessionMeta.startedAt <= 0) return;
    reportFinalized = true;
    const meta = sessionMeta;
    record("session_ended", reason);
    if (!shell.reportSave) return;
    const input = {
      sessionId: meta.sessionId,
      startedAt: meta.startedAt,
      endedAt: Date.now(),
      endReason: reason,
      appVersion: meta.appVersion,
      os: meta.os,
      provider: meta.provider,
      model: meta.model,
      totals: { ...totals },
      events: [...events],
    };
    void shell
      .reportSave(input)
      .then((lastReport) => set({ lastReport, reportError: null }))
      .catch((error) => set({ reportError: String(error) }));
  }

  interface QueuedCall {
    call: ToolCall;
    batchId: number;
    stale?: boolean;
    cancelled?: boolean;
  }
  const queue: QueuedCall[] = [];
  let nextBatchId = 0;
  const withdrawn = new Set<string>();
  function addWithdrawn(id: string) {
    if (withdrawn.has(id)) withdrawn.delete(id);
    withdrawn.add(id);
    while (withdrawn.size > WITHDRAWN_MAX) {
      const oldest = withdrawn.values().next().value;
      if (oldest === undefined) break;
      withdrawn.delete(oldest);
    }
  }

  let working = false;
  let runningId: string | null = null;
  let runningToolName: string | null = null;
  let runningKind: string | null = null;
  let pending: Pending | null = null;
  let steps = 0;
  let userActive = false;
  /** The user just clicked a confirmation button on LowFly itself: not a takeover. */
  let answeredAt = 0;
  let lingerUntil = 0;
  let awaitingUntil = 0;
  let lastActivity = 0;
  let phaseTimer: ReturnType<typeof setTimeout> | null = null;
  /** An action the user approved by voice after the server had withdrawn its call: never do it twice. */
  let justDone: { key: string; at: number; turnId: number; frameTag: string; output: Record<string, unknown> } | null = null;
  let waitingTexts: string[] = [];
  /** This session started from typed input, so a missing mic must not abort it even after waitingTexts flushes. */
  let startedTyped = false;
  /** The user explicitly rejected a confirmation in the current batch. */
  let confirmRejected = false;
  /** What the user said since the running action began. */
  let saidOver = "";
  /** The running action was cut by a stop word or a correction. */
  let stopAsked = false;
  /** An active wait was cancelled by the provider without implying the user asked to stop the task. */
  let waitCancelled = false;
  /** One-shot timers of this session. shutdown() clears them all. */
  const timers = new Set<ReturnType<typeof setTimeout>>();
  const later = (run: () => void, ms: number) => {
    const timer = setTimeout(() => {
      timers.delete(timer);
      run();
    }, ms);
    timers.add(timer);
    return timer;
  };

  // Voice detection only decides when to refresh the screen; the server decides turns.
  let noise = 0.1;
  let loudChunks = 0;
  let quietChunks = 0;
  let voice = false;
  let framing = false;
  let lastProbeAt = 0;
  let turnInFlight = false;
  let turnConfirmId: string | null = null;
  let interruptedConfirmId: string | null | undefined = undefined;
  const utteranceConfirm = new Map<string, string | null>();

  const set = (patch: Partial<EngineSnapshot>) => {
    let changed = false;
    for (const key of Object.keys(patch) as (keyof EngineSnapshot)[]) {
      if (snapshot[key] !== patch[key]) changed = true;
    }
    if (!changed) return;
    snapshot = { ...snapshot, ...patch };
    for (const listener of listeners) listener();
  };

  const log = (level: "info" | "warn" | "error", message: string) => void shell.log(level, message);

  function updateActiveProfile() {
    activeRule = matchAppRule(config, desktop);
    set({ activeProfile: activeRule?.process ?? null });
  }

  function updateForegroundFromWindow(windowTitle: string | null | undefined, mine: number) {
    if (!windowTitle || !desktop) return;
    const prevTitle = desktop.foreground?.title;
    if (prevTitle === windowTitle) return;
    const matched = desktop.windows.find((w) => w.title === windowTitle);
    desktop = {
      ...desktop,
      foreground: { title: windowTitle, process: matched?.process ?? "" },
    };
    updateActiveProfile();
    if (!matched && shell.desktopContext) {
      void shell
        .desktopContext()
        .then((ctx) => {
          if (mine !== epoch || !ctx) return;
          if (desktop?.foreground?.title === windowTitle) {
            desktop = ctx;
            updateActiveProfile();
          }
        })
        .catch(() => {});
    }
  }

  async function checkGuardHealth(mine: number) {
    if (!shell.guardStatus) return;
    try {
      const status = await shell.guardStatus();
      if (mine !== epoch) return;
      set({ guardError: status.hooked ? null : status.lastError || "Input safety guard is unavailable." });
    } catch (error) {
      if (mine !== epoch) return;
      set({ guardError: String(error) });
    }
  }

  function updateFrameTag(frame: { changed: boolean; frameId?: number }) {
    if (frame.changed) loop.resetLastAction();
    if (typeof frame.frameId === "number" && Number.isFinite(frame.frameId) && frame.frameId > 0) {
      currentFrameTag = `f${frame.frameId}`;
    } else if (frame.changed) {
      frameCounter += 1;
      currentFrameTag = `f${frameCounter}`;
    }
  }

  function emitSomPreview(items: NonNullable<Awaited<ReturnType<typeof shell.observe>>["items"]>, active: boolean) {
    if ("__TAURI_INTERNALS__" in globalThis) {
      void import("../shared/bridge.ts")
        .then((bridge) => bridge.sendOverlay({ kind: "som_preview", items, active }))
        .catch(() => {});
    }
  }

  async function triggerSomPreview(on: boolean): Promise<void> {
    const myEpoch = epoch;
    const myGen = ++somPreviewGen;
    if (!on) {
      emitSomPreview([], false);
      return;
    }
    try {
      const frame = await shell.observe({ ...frameOptions(), som: true });
      if (myEpoch !== epoch || myGen !== somPreviewGen) return;
      emitSomPreview(frame.items ?? [], true);
    } catch (error) {
      if (myEpoch !== epoch || myGen !== somPreviewGen) return;
      log("warn", `som_preview: ${String(error)}`);
    }
  }

  // ------------------------------------------------------------ phase

  function currentPhase(): Phase {
    if (snapshot.error) return "error";
    if (!brain) return "off";
    if (!ready) return "connecting";
    if (pending) return "confirming";
    const now = Date.now();
    if (working || now < lingerUntil) return userActive && working && now > answeredAt + 1500 ? "yielding" : "acting";
    if (player?.playing) return "speaking";
    if (now < awaitingUntil) return "thinking";
    return "listening";
  }

  function refresh() {
    const phase = currentPhase();
    if (phaseTimer) clearTimeout(phaseTimer);
    phaseTimer = null;
    const next = Math.max(lingerUntil, awaitingUntil) - Date.now();
    if (brain && next > 0) phaseTimer = setTimeout(refresh, next + 20);
    const before = snapshot.phase;
    set({ phase, action: phase === "acting" || phase === "yielding" ? snapshot.action : null });
    if (phase !== before) void shell.engineState(phase, snapshot.action ?? "").catch(() => {});
  }

  // ------------------------------------------------------------ screen

  function frameOptions(): ObserveOptions {
    const monitor = desktop?.monitor;
    // Ultrawide screens get a wider picture, otherwise their text shrinks too much.
    const aspect = monitor ? monitor.width / Math.max(1, monitor.height) : 16 / 9;
    return { maxWidth: Math.round(Math.min(1680, Math.max(1280, 680 * aspect))), quality: 72 };
  }

  async function showScreen(force = false) {
    if (framing || !brain) return;
    framing = true;
    const mine = epoch;
    try {
      const frame = await shell.observe({ ...frameOptions(), ifChanged: !force });
      const now = Date.now();
      lastProbeAt = now;
      if (mine !== epoch || !brain) return;
      updateFrameTag(frame);
      if (frame.jpeg) {
        brain.sendFrame(frame.jpeg);
      }
    } catch (error) {
      lastProbeAt = Date.now();
      log("warn", `observe: ${String(error)}`);
    } finally {
      if (mine === epoch) framing = false;
    }
  }

  // ------------------------------------------------------------ microphone

  function onChunk(pcm: Int16Array, loudness: number) {
    if (!brain) return;
    const pttMode = config.captureMode === "ptt";
    const deaf = snapshot.muted || player?.speakingLocally || (pttMode && !pttActive);
    micLevel = snapshot.muted || (pttMode && !pttActive) ? 0 : loudness;
    if (pttMode && !pttActive) {
      preReady = [];
      voice = false;
      return;
    }
    if (deaf) pcm = new Int16Array(pcm.length);
    if (ready) brain.sendAudio(pcm);
    else if (!deaf) {
      preReady.push(pcm);
      if (preReady.length > PRE_READY_MAX) preReady.shift();
    }
    if (deaf) {
      preReady = [];
      voice = false;
      return;
    }
    const loud = loudness > noise + 0.14 && loudness > 0.22;
    if (loud) {
      loudChunks += 1;
      quietChunks = 0;
    } else {
      noise += (loudness - noise) * (loudness < noise ? 0.2 : 0.01);
      loudChunks = 0;
      quietChunks += 1;
    }
    if (!voice && loudChunks >= 3) {
      voice = true;
      turnInFlight = true;
      turnConfirmId = pending?.request.id ?? null;
      lastActivity = Date.now();
      // The user started talking: make sure the model sees what they see. Hold a running countdown.
      if (ready && !working) void showScreen();
      if (pending?.request.autoAt !== null && pending?.request.autoAt !== undefined && !pending.withdrawn) {
        schedule(pending, Math.max(pending.request.autoAt - Date.now(), 2600));
      }
    } else if (voice && quietChunks >= 14) {
      voice = false;
      if (ready && !working && !player?.playing) {
        awaitingUntil = Date.now() + 4000;
        refresh();
      }
    } else if (voice && ready && !working && Date.now() - lastProbeAt > 1500) {
      void showScreen();
    }
    // Still talking: the countdown waits for the end of the sentence.
    if (voice && pending?.request.autoAt && !pending.withdrawn && pending.request.autoAt - Date.now() < 1200) {
      schedule(pending, 2600);
    }
  }

  // ------------------------------------------------------------ confirmations

  function schedule(item: Pending, ms: number) {
    if (item.timer) clearTimeout(item.timer);
    item.request = { ...item.request, autoAt: Date.now() + ms, totalMs: Math.max(ms, item.request.totalMs) };
    item.timer = setTimeout(() => item.settle(true), ms);
    set({ confirm: item.request });
  }

  function confirm(
    call: ToolCall,
    risk: NonNullable<ActResult["risk"]>,
    action: Action,
    forceAsk = false,
  ): Promise<boolean> {
    const english = config.language === "en-US";
    const asks = forceAsk || effectiveConfirm() === "ask";
    const titles = english
      ? {
          send: asks ? "Send this?" : "About to send",
          delete: asks ? "Delete for good?" : "About to delete",
          pay: "Go ahead with payment?",
          other: asks ? "Go ahead?" : "About to run",
        }
      : {
          send: asks ? "Posso enviar?" : "Vou enviar",
          delete: asks ? "Posso apagar de vez?" : "Vou apagar de vez",
          pay: "Posso pagar?",
          other: asks ? "Posso continuar?" : "Vou continuar",
        };
    const detail = action.kind === "type" && action.text ? `“${action.text.slice(0, 140)}”` : risk.label;
    return new Promise((resolve) => {
      const item: Pending = {
        request: {
          id: `${call.id}-${Date.now()}`,
          kind: risk.kind,
          title: titles[risk.kind],
          detail,
          autoAt: null,
          totalMs: COUNTDOWN_MS,
        },
        callId: call.id,
        toolName: call.name,
        withdrawn: false,
        timer: null,
        settle(ok) {
          if (pending !== item) return;
          if (item.timer) clearTimeout(item.timer);
          pending = null;
          set({ confirm: null });
          refresh();
          resolve(ok);
        },
      };
      pending?.settle(false);
      pending = item;
      // Payments and forced privacy confirmations never go ahead by themselves.
      if (!forceAsk && effectiveConfirm() === "countdown" && risk.kind !== "pay") schedule(item, COUNTDOWN_MS);
      else {
        item.timer = setTimeout(() => item.settle(false), QUESTION_MS);
        set({ confirm: item.request });
      }
      refresh();
    });
  }

  // ------------------------------------------------------------ dictation & local reflexes

  function ensureTurnEntry(text: string): SessionTurnEntry {
    const entry: SessionTurnEntry = {
      id: `${Date.now()}-${Math.random().toString(36).slice(2, 8)}`,
      atMs: startedAt > 0 ? Math.max(0, Date.now() - startedAt) : 0,
      userText: text,
      actions: [],
      modelText: "",
    };
    currentTurn = entry;
    history.push(entry);
    if (history.length > 20) history.shift();
    set({ history: [...history] });
    return entry;
  }

  function startDictation() {
    if (dictation.active()) return;
    pending?.settle(false);
    dictationBuffers = [];
    dictationDraftGen += 1;
    dictationDraft = null;
    set({ dictating: true, dictationDraft: null });
    void dictation.begin();
    if (!brain) void start();
  }

  function stopDictation() {
    if (!dictation.active()) return;
    const mine = epoch;
    const draftToken = ++dictationDraftGen;
    const raw = dictationBuffers.join(" ").trim();
    dictationBuffers = [];
    set({ dictating: false });
    const style = effectiveDictationStyle();
    const paste = config.dictationPaste ?? true;
    void dictation.finish(raw, style, paste).then((outcome) => {
      if (mine !== epoch || draftToken !== dictationDraftGen) return;
      if (!outcome.ok && outcome.text) {
        dictationDraft = outcome.text;
        set({ dictationDraft: outcome.text });
        log("warn", `dictation not inserted: ${outcome.reason ?? "unknown"}`);
      } else if (outcome.inserted) {
        dictationDraft = null;
        set({ dictationDraft: null });
      }
    });
  }

  function dismissDictationDraft() {
    dictationDraftGen += 1;
    dictationDraft = null;
    set({ dictationDraft: null });
  }

  async function retryDictationDraft(): Promise<void> {
    if (!dictationDraft) return;
    const mine = epoch;
    const draftToken = ++dictationDraftGen;
    const outcome = await dictation.insertDraft(dictationDraft, config.dictationPaste ?? true);
    if (mine !== epoch || draftToken !== dictationDraftGen) return;
    if (outcome.ok || outcome.inserted) {
      dictationDraft = null;
      set({ dictationDraft: null });
    } else {
      log("warn", `dictation retry failed: ${outcome.reason ?? "unknown"}`);
    }
  }

  async function executeLocalAction(action: Action, label: string, mine: number) {
    set({ action: label });
    refresh();
    totals.actions += 1;
    record("action_started", action.kind);
    const historyAction: { label: string; status: "pending" | "ok" | "unchanged" | "unverified" | "failed" | "cancelled"; evidence?: string[] } = {
      label,
      status: "pending",
    };
    if (currentTurn) currentTurn.actions.push(historyAction);
    try {
      const result = await shell.act(action);
      if (result.reasonCode === "guard_unavailable") void checkGuardHealth(mine);
      set({ lastActionMs: Math.round(result.ms) });
      if (result.window) updateForegroundFromWindow(result.window, mine);
      if (result.evidence?.length) historyAction.evidence = result.evidence;
      record(result.ok ? "action_succeeded" : "action_failed", action.kind, {
        source: result.hit?.source ?? "-",
        durationMs: Math.round(result.ms),
        changed: result.changed,
        ...(result.reasonCode ? { reasonCode: result.reasonCode } : {}),
      });
      if (!result.ok) totals.actionFailures += 1;
      historyAction.status = !result.ok ? "failed" : result.changed || action.kind === "wait" || action.kind === "highlight" ? "ok" : "unchanged";
      set({ history: [...history] });
      if (action.kind === "system" && action.action === "lock" && result.ok) {
        later(() => mine === epoch && stop(), 1200);
      }
    } catch (error) {
      totals.actionFailures += 1;
      record("action_failed", action.kind);
      historyAction.status = "failed";
      set({ history: [...history] });
      log("warn", `local reflex failed: ${String(error)}`);
    } finally {
      if (mine === epoch) {
        lingerUntil = Date.now() + LINGER_MS;
        refresh();
      }
    }
  }

  function runRoutine(id: string) {
    const routine = (config.routines ?? []).find((item) => item.id === id);
    if (!routine || !routine.enabled) return;
    const myEpoch = epoch;
    const myRoutine = ++routineGen;
    const label = routine.name.trim() || routine.trigger.trim() || id;
    const entry = ensureTurnEntry(label);
    set({ action: label });
    refresh();
    void (async () => {
      try {
        const stepsToRun = (routine.steps ?? []).slice(0, MAX_ROUTINE_STEPS);
        for (let i = 0; i < stepsToRun.length; i += 1) {
          if (myEpoch !== epoch || myRoutine !== routineGen) return;
          const step = stepsToRun[i]!;
          const action = routineStepToAction(step);
          if (!action || typeof action === "string") {
            log("warn", `routine ${id} step ${i}: ${String(action ?? "invalid")}`);
            entry.actions.push({ label: `${label} #${i + 1}`, status: "failed" });
            set({ history: [...history] });
            break;
          }
          const stepLabel = describe(action, config.language);
          const historyAction: { label: string; status: "pending" | "ok" | "unchanged" | "unverified" | "failed" | "cancelled"; evidence?: string[] } = {
            label: stepLabel,
            status: "pending",
          };
          entry.actions.push(historyAction);
          set({ action: stepLabel, history: [...history] });
          refresh();
          totals.actions += 1;
          record("action_started", action.kind);
          let result = await shell.act(effectiveConfirm() === "never" ? { ...action, approved: true } : action);
          if (myEpoch !== epoch || myRoutine !== routineGen) return;
          if (result.reasonCode === "guard_unavailable") void checkGuardHealth(myEpoch);
          set({ lastActionMs: Math.round(result.ms) });
          if (result.window) updateForegroundFromWindow(result.window, myEpoch);
          let attempts = 0;
          let typedAlready = result.completedStage === "typed";
          while (result.risk) {
            if (!brain || attempts >= 3 || myEpoch !== epoch || myRoutine !== routineGen) {
              historyAction.status = "cancelled";
              set({ history: [...history] });
              return;
            }
            attempts += 1;
            totals.confirmations += 1;
            record("confirmation_requested");
            const syntheticCall: ToolCall = { id: `routine-${id}-${i}-${attempts}`, name: action.kind, args: step };
            const yes = await confirm(syntheticCall, result.risk, action);
            if (myEpoch !== epoch || myRoutine !== routineGen) return;
            if (!yes) {
              totals.confirmationRejections += 1;
              record("confirmation_rejected");
              historyAction.status = "cancelled";
              set({ history: [...history] });
              return;
            }
            const skipTyping = action.kind === "type" && (typedAlready || result.completedStage === "typed");
            result = await shell.act({
              ...action,
              ...(action.kind === "key" && result.completedRepeats ? { skipRepeats: result.completedRepeats } : {}),
              ...(skipTyping ? { skipTyping: true } : {}),
              approved: true,
              approvedRisk: {
                kind: result.risk.kind,
                label: result.risk.label,
                ...(result.risk.targetId ? { targetId: result.risk.targetId } : {}),
                ...(!skipTyping && result.hit ? { x: result.hit.x, y: result.hit.y } : {}),
              },
            });
            if (myEpoch !== epoch || myRoutine !== routineGen) return;
            if (result.completedStage === "typed") typedAlready = true;
            if (result.reasonCode === "guard_unavailable") void checkGuardHealth(myEpoch);
            set({ lastActionMs: Math.round(result.ms) });
            if (result.window) updateForegroundFromWindow(result.window, myEpoch);
            if (!result.risk) record("confirmation_approved");
          }
          if (result.evidence?.length) historyAction.evidence = result.evidence;
          if (!result.ok) {
            totals.actionFailures += 1;
            record("action_failed", action.kind, {
              source: result.hit?.source ?? "-",
              durationMs: Math.round(result.ms),
              changed: result.changed,
              ...(result.reasonCode ? { reasonCode: result.reasonCode } : {}),
            });
            historyAction.status = "failed";
            set({ history: [...history] });
            break;
          }
          record("action_succeeded", action.kind, {
            source: result.hit?.source ?? "-",
            durationMs: Math.round(result.ms),
            changed: result.changed,
          });
          historyAction.status = "ok";
          set({ history: [...history] });
        }
      } catch (error) {
        log("warn", `routine ${id} failed: ${String(error)}`);
      } finally {
        if (myEpoch === epoch && myRoutine === routineGen) {
          lingerUntil = Date.now() + LINGER_MS;
          refresh();
        }
      }
    })();
  }

  function applyLocalCommand(cmd: LocalCommand): boolean {
    const mine = epoch;
    if (cmd.kind === "dictation") {
      if (cmd.active) startDictation();
      else stopDictation();
      return true;
    }
    if (dictation.active()) return false;
    if (pending) return false;
    if (cmd.kind === "cancel") {
      for (const entry of queue) entry.cancelled = true;
      routineGen += 1;
      if (!working || !stopAsked) {
        stopAsked = true;
        void shell.actCancel().catch(() => {});
      }
      if (tts) tts.clear();
      else player?.clear();
      set({ action: cmd.label });
      lingerUntil = Date.now() + LINGER_MS;
      refresh();
      if (queue.length) void pump();
      return true;
    }
    if (cmd.kind === "routine") {
      runRoutine(cmd.routine.id);
      return true;
    }
    if (cmd.kind === "action") {
      void executeLocalAction(cmd.action, cmd.label, mine);
      return true;
    }
    return false;
  }

  function handleLocalReflex(text: string): boolean {
    const cmd = matchLocalCommand(text, config);
    if (dictation.active()) {
      if (cmd?.kind === "dictation" && !cmd.active) {
        stopDictation();
        return true;
      }
      const trimmed = text.trim();
      if (trimmed) dictationBuffers.push(trimmed);
      return true;
    }
    if (!cmd) return false;
    return applyLocalCommand(cmd);
  }

  // ------------------------------------------------------------ hands

  async function pump() {
    if (working) return;
    working = true;
    const mine = epoch;
    try {
      while (queue.length && brain && mine === epoch) {
        const batchId = queue[0]!.batchId;
        const batchEntries: QueuedCall[] = [];
        const remaining: QueuedCall[] = [];
        for (const entry of queue) {
          if (entry.batchId === batchId) batchEntries.push(entry);
          else remaining.push(entry);
        }
        queue.length = 0;
        queue.push(...remaining);
        const cancelledEntries = batchEntries.filter((entry) => entry.cancelled);
        const staleEntries = batchEntries.filter((entry) => !entry.cancelled && entry.stale);
        const batch = batchEntries.filter((entry) => !entry.cancelled && !entry.stale).map((entry) => entry.call);
        const results: ToolResult[] = [];
        let batchAborted = false;
        const { run: runnable, skipped } = loop.splitBatch(batch);
        let ranMutation = false;
        for (const entry of cancelledEntries) {
          if (withdrawn.has(entry.call.id)) {
            if (currentTurn) {
              currentTurn.actions.push({ label: describeToolName(entry.call.name, config.language), status: "cancelled" });
            }
            continue;
          }
          results.push({
            id: entry.call.id,
            name: entry.call.name,
            output: { ok: false, detail: "The user cancelled this action." },
          });
          if (currentTurn) {
            currentTurn.actions.push({ label: describeToolName(entry.call.name, config.language), status: "cancelled" });
          }
        }
        for (const entry of staleEntries) {
          if (withdrawn.has(entry.call.id)) {
            if (currentTurn) {
              currentTurn.actions.push({ label: describeToolName(entry.call.name, config.language), status: "cancelled" });
            }
            continue;
          }
          results.push({
            id: entry.call.id,
            name: entry.call.name,
            output: {
              ok: false,
              reason_code: "observation_stale",
              detail:
                "Not executed because a previous action in this turn may have changed the screen. Check the fresh screenshot before deciding the next action.",
            },
          });
          if (currentTurn) {
            currentTurn.actions.push({ label: describeToolName(entry.call.name, config.language), status: "cancelled" });
          }
        }
        for (const call of runnable) {
          if (withdrawn.has(call.id) || mine !== epoch) {
            if (currentTurn && withdrawn.has(call.id)) {
              currentTurn.actions.push({ label: describeToolName(call.name, config.language), status: "cancelled" });
            }
            continue;
          }
          if (batchAborted) {
            results.push({
              id: call.id,
              name: call.name,
              output: { ok: false, detail: "Skipped because the user cancelled the previous action." },
            });
            if (currentTurn) {
              currentTurn.actions.push({ label: describeToolName(call.name, config.language), status: "cancelled" });
            }
            continue;
          }
          if (ranMutation && classifyTool(call.name) === "mutate") {
            skipped.push(call);
            continue;
          }
          runningId = call.id;
          runningToolName = call.name;
          runningKind = null;
          saidOver = "";
          stopAsked = false;
          waitCancelled = false;
          confirmRejected = false;
          if (classifyTool(call.name) === "mutate") ranMutation = true;
          const result = await perform(call);
          if (mine !== epoch || !brain) return;
          if (allowGlobalTrace()) {
            (globalThis as { lowflyTrace?: unknown[] }).lowflyTrace?.push({
              name: call.name,
              args: call.args,
              output: result.output,
            });
          }
          results.push(result);
          runningId = null;
          runningToolName = null;
          runningKind = null;
          if (confirmRejected) {
            batchAborted = true;
          }
        }
        if (mine !== epoch || !brain) return;
        const drainStaleMutations = () => {
          if (!ranMutation || !queue.length) return;
          for (const entry of queue) {
            if (classifyTool(entry.call.name) === "mutate") entry.stale = true;
          }
        };
        for (const call of skipped) {
          const output = {
            ok: false,
            reason_code: "observation_stale",
            detail:
              "Not executed because a previous action in this turn may have changed the screen. Check the fresh screenshot before deciding the next action.",
          };
          results.push({ id: call.id, name: call.name, output });
          if (currentTurn) {
            currentTurn.actions.push({ label: describeToolName(call.name, config.language), status: "cancelled" });
          }
        }
        drainStaleMutations();
        const cut = results.filter((result) => withdrawn.has(result.id));
        if (cut.length) await tellCut(cut, mine);
        if (mine !== epoch || !brain) return;
        drainStaleMutations();
        const live = results.filter((result) => !withdrawn.has(result.id));
        const last = live.at(-1);
        if (!last) continue;
        const memoryOnly =
          live.length > 0 && live.every((result) => result.name === "recall_memory" || result.name === "save_memory");
        if (!last.image && !memoryOnly) {
          try {
            const frame = await shell.observe(frameOptions());
            lastProbeAt = Date.now();
            if (mine !== epoch || !brain) return;
            updateFrameTag(frame);
            if (frame.jpeg) {
              last.image = frame.jpeg;
              last.fullFrame = true;
            }
          } catch (error) {
            lastProbeAt = Date.now();
            log("warn", `observe: ${String(error)}`);
          }
        }
        if (mine !== epoch || !brain) return;
        // Drain again after await shell.observe() / tellCut() so mutations arriving mid-observe never bypass the stale gate.
        drainStaleMutations();
        const finalLive = results.filter((result) => !withdrawn.has(result.id));
        if (last.image && !brain.attachesImages) brain.sendFrame(last.image);
        brain.sendToolResults(finalLive);
      }
    } finally {
      if (mine === epoch) {
        working = false;
        runningId = null;
        runningToolName = null;
        runningKind = null;
        lingerUntil = Date.now() + LINGER_MS;
        refresh();
        if (queue.length) void pump();
      }
    }
  }

  /**
   * The server withdrew these calls (the user or the room spoke over them), but the hands already ran them.
   * A withdrawn call takes no tool result, so the model hears what happened as plain context.
   */
  async function tellCut(cut: ToolResult[], mine: number) {
    const lines = cut.map(
      (result) => `${result.name}: ${result.output.ok ? "done" : "not done"}. ${String(result.output.detail ?? "")}`,
    );
    const stopped = stopAsked;
    try {
      const frame = await shell.observe(frameOptions());
      lastProbeAt = Date.now();
      if (mine !== epoch || !brain) return;
      updateFrameTag(frame);
      if (justDone && justDone.turnId === activeUserTurnId && Date.now() - justDone.at < 12000) {
        justDone.frameTag = currentFrameTag;
      }
      if (frame.jpeg) {
        brain.sendFrame(frame.jpeg);
      }
    } catch (error) {
      lastProbeAt = Date.now();
      log("warn", `observe: ${String(error)}`);
    }
    if (mine !== epoch || !brain) return;
    log("info", `interrupted calls reported as context: ${cut.map((result) => result.name).join(", ")}`);
    brain.sendText(
      stopped
        ? `[LowFly] The user interrupted to stop or correct you. State of the interrupted actions: ${lines.join(" ")} Do not continue the old task. Do what the user says now.`
        : `[LowFly] You were interrupted by sound while acting, and these actions still ran to the end: ${lines.join(" ")} Do not repeat them. If the user asked for something else, do that. Otherwise continue the task from the current screen.`,
    );
  }

  async function perform(call: ToolCall): Promise<ToolResult> {
    const answer = (output: Record<string, unknown>, image?: string, fullFrame?: boolean): ToolResult =>
      image
        ? { id: call.id, name: call.name, output, image, ...(fullFrame ? { fullFrame: true } : {}) }
        : { id: call.id, name: call.name, output };
    steps += 1;
    lastActivity = Date.now();
    if (steps > MAX_STEPS) {
      return answer({ ok: false, detail: "Too many steps in a row. Stop now and tell the user in one sentence where you are." });
    }

    if (call.name === "recall_memory" || call.name === "save_memory") {
      if (!config.memoryEnabled) return answer({ ok: false, detail: "Persistent memory is disabled in LowFly Settings." });
      const mine = epoch;
      set({ action: describeToolName(call.name, config.language) });
      refresh();
      try {
        if (call.name === "recall_memory") {
          const query = typeof call.args.query === "string" ? call.args.query.trim() : "";
          if (!query) return answer({ ok: false, detail: "recall_memory needs query" });
          const hits = await shell.vaultRecall(query);
          if (mine !== epoch) return answer({ ok: false, detail: "The session ended." });
          totals.memoryRecalls += 1;
          record("memory_recalled");
          return answer({ ok: true, results: hits });
        }
        const title = typeof call.args.title === "string" ? call.args.title.trim() : "";
        const content = typeof call.args.content === "string" ? call.args.content.trim() : "";
        const tags = Array.isArray(call.args.tags) ? call.args.tags.filter((tag): tag is string => typeof tag === "string") : undefined;
        const text = `${title}\n${content}\n${tags?.join(" ") ?? ""}`;
        const sensitive = /(?:sk-|AIza|gsk_|xai-|Bearer\s|senha\s*:|password\s*:)|(?<!\d)\d{13,19}(?!\d)/i.test(text);
        if (sensitive) return answer({ ok: false, detail: "This note looks like it contains sensitive data and was not saved." });
        if (!title || !content) return answer({ ok: false, detail: "save_memory needs title and content" });
        const saved = await shell.vaultRemember(title, content, tags);
        if (mine !== epoch) return answer({ ok: false, detail: "The session ended." });
        totals.memorySaves += 1;
        record("memory_saved");
        return answer({ ok: true, saved });
      } catch (error) {
        return answer({ ok: false, detail: String(error) });
      }
    }

    if (call.name === "dismiss_guide") {
      engine.dismissGuide?.();
      return answer({ ok: true, detail: "Guide dismissed." });
    }

    if (call.name === "read_clipboard") {
      const label = describeToolName("read_clipboard", config.language);
      set({ action: label });
      refresh();
      const historyAction: { label: string; status: "pending" | "ok" | "unchanged" | "unverified" | "failed" | "cancelled" } = {
        label,
        status: "pending",
      };
      if (currentTurn) currentTurn.actions.push(historyAction);
      record("action_started", "read_clipboard");
      const mine = epoch;
      if (!hasClipboardIntent(activeUserText)) {
        if (withdrawn.has(call.id)) {
          historyAction.status = "cancelled";
          return answer({ ok: false, detail: "Not done: reading the clipboard needs the user's approval and you were interrupted first." });
        }
        totals.confirmations += 1;
        record("confirmation_requested");
        const english = config.language === "en-US";
        const yes = await confirm(
          call,
          { kind: "other", label: english ? "Read clipboard and share with AI" : "Ler área de transferência e enviar para a IA" },
          { kind: "wait", ms: 0 },
          true,
        );
        if (mine !== epoch) return answer({ ok: false, detail: "The session ended." });
        if (!yes) {
          totals.confirmationRejections += 1;
          record("confirmation_rejected");
          confirmRejected = true;
          historyAction.status = "cancelled";
          return answer({ ok: false, detail: "The user declined sharing clipboard contents. Do not retry it." });
        }
        record("confirmation_approved");
      }
      try {
        const rawMax = Number(call.args.max_chars ?? MAX_CLIPBOARD_CHARS);
        const maxChars = Math.max(1, Math.min(MAX_CLIPBOARD_CHARS, Number.isFinite(rawMax) ? rawMax : MAX_CLIPBOARD_CHARS));
        const clipboard = await shell.clipboardRead?.(maxChars);
        if (mine !== epoch) return answer({ ok: false, detail: "The session ended." });
        if (!clipboard) {
          historyAction.status = "failed";
          record("action_failed", "read_clipboard");
          return answer({ ok: false, detail: "Clipboard unavailable." });
        }
        historyAction.status = "ok";
        record("action_succeeded", "read_clipboard");
        return answer({ ok: true, text: clipboard.text, truncated: clipboard.truncated });
      } catch (error) {
        if (mine !== epoch) return answer({ ok: false, detail: "The session ended." });
        historyAction.status = "failed";
        record("action_failed", "read_clipboard");
        return answer({ ok: false, detail: String(error) });
      }
    }

    if (call.name === "write_clipboard") {
      const mine = epoch;
      const label = describeToolName("write_clipboard", config.language);
      set({ action: label });
      refresh();
      const historyAction: { label: string; status: "pending" | "ok" | "unchanged" | "unverified" | "failed" | "cancelled" } = {
        label,
        status: "pending",
      };
      if (currentTurn) currentTurn.actions.push(historyAction);
      record("action_started", "write_clipboard");
      try {
        if (typeof call.args.text !== "string") {
          historyAction.status = "failed";
          record("action_failed", "write_clipboard");
          return answer({ ok: false, detail: "write_clipboard needs string text" });
        }
        if (!shell.clipboardWrite) {
          historyAction.status = "failed";
          record("action_failed", "write_clipboard");
          return answer({ ok: false, detail: "Clipboard unavailable." });
        }
        await shell.clipboardWrite(call.args.text);
        if (mine !== epoch) return answer({ ok: false, detail: "The session ended." });
        historyAction.status = "ok";
        record("action_succeeded", "write_clipboard");
        return answer({ ok: true, detail: "Copied to clipboard." });
      } catch (error) {
        if (mine !== epoch) return answer({ ok: false, detail: "The session ended." });
        historyAction.status = "failed";
        record("action_failed", "write_clipboard");
        return answer({ ok: false, detail: String(error) });
      }
    }

    const action = toAction(call.name, call.args);
    if (typeof action === "string") return answer({ ok: false, detail: action });
    if (action === null) {
      if (call.name === "end_session") {
        const mine = epoch;
        later(() => mine === epoch && stop(), 1800);
        return answer({ ok: true, detail: "LowFly turns off in a moment. Say goodbye in one or two words." });
      }
      return look(call, answer);
    }

    const key = JSON.stringify(action);
    const justDoneMatched = Boolean(
      justDone &&
        justDone.key === key &&
        justDone.turnId === activeUserTurnId &&
        justDone.frameTag === currentFrameTag &&
        Date.now() - justDone.at < 12000,
    );
    if (justDoneMatched && justDone) {
      const { output } = justDone;
      justDone = null;
      return answer({ ...output, detail: `Already done after the user approved it: ${String(output.detail)}` });
    }

    if (action.kind !== "wait" && !justDoneMatched) {
      const check = loop.checkBefore(call, desktop?.foreground?.title ?? null, currentFrameTag);
      if (!check.allowed) {
        totals.loopBlocked = (totals.loopBlocked ?? 0) + 1;
        record("action_failed", "loop_blocked", { reasonCode: "loop_blocked" });
        if (currentTurn) currentTurn.actions.push({ label: describe(action, config.language), status: "failed" });
        return answer({ ok: false, reason_code: check.reasonCode, detail: check.detail });
      }
    }

    set({ action: describe(action, config.language) });
    refresh();
    const mine = epoch;
    const toolCode = TOOLS.find((tool) => tool.name === call.name)?.name;
    totals.actions += 1;
    record("action_started", toolCode);
    const historyAction: { label: string; status: "pending" | "ok" | "unchanged" | "unverified" | "failed" | "cancelled"; evidence?: string[] } = {
      label: describe(action, config.language),
      status: "pending",
    };
    if (currentTurn) currentTurn.actions.push(historyAction);
    const beforeFrameId = currentFrameTag;
    const hadTarget =
      action.kind === "drag"
        ? Boolean(action.from.target?.trim())
        : "target" in action && typeof action.target === "string" && action.target.trim().length > 0;
    runningKind = action.kind;
    try {
      let result = await shell.act(effectiveConfirm() === "never" ? { ...action, approved: true } : action);
      // The session ended while the hands were busy: never ask or act for a session that is gone.
      if (mine !== epoch) return answer({ ok: false, detail: "The session ended." });
      if (result.reasonCode === "guard_unavailable") void checkGuardHealth(mine);
      set({ lastActionMs: Math.round(result.ms) });
      if (result.window) updateForegroundFromWindow(result.window, mine);
      let attempts = 0;
      let typedAlready = result.completedStage === "typed";
      let approvedNow = false;
      while (result.risk) {
        if (attempts >= 3) {
          historyAction.status = "cancelled";
          return answer({ ok: false, detail: "The target kept changing risk while confirming. Nothing was done." });
        }
        attempts += 1;
        totals.confirmations += 1;
        record("confirmation_requested");
        // The call was withdrawn before the question came up: nobody is waiting for it, so nothing risky starts.
        if (withdrawn.has(call.id)) {
          historyAction.status = "cancelled";
          return answer({
            ok: false,
            detail: "Not done: it needs the user's approval and you were interrupted first. Ask again if they still want it.",
          });
        }
        const risk = result.risk;
        const yes = await confirm(call, risk, action);
        if (mine !== epoch) return answer({ ok: false, detail: "The session ended." });
        if (!yes) {
          totals.confirmationRejections += 1;
          record("confirmation_rejected");
          confirmRejected = true;
          historyAction.status = "cancelled";
          return answer({ ok: false, detail: "The user cancelled this action. Do not retry it. Wait for what they want next." });
        }
        const skipTyping = action.kind === "type" && (typedAlready || result.completedStage === "typed");
        result = await shell.act({
          ...action,
          ...(action.kind === "key" && result.completedRepeats ? { skipRepeats: result.completedRepeats } : {}),
          ...(skipTyping ? { skipTyping: true } : {}),
          approved: true,
          approvedRisk: {
            kind: risk.kind,
            label: risk.label,
            ...(risk.targetId ? { targetId: risk.targetId } : {}),
            ...(!skipTyping && result.hit ? { x: result.hit.x, y: result.hit.y } : {}),
          },
        });
        if (mine !== epoch) return answer({ ok: false, detail: "The session ended." });
        if (result.completedStage === "typed") typedAlready = true;
        if (result.reasonCode === "guard_unavailable") void checkGuardHealth(mine);
        set({ lastActionMs: Math.round(result.ms) });
        if (result.window) updateForegroundFromWindow(result.window, mine);
        if (!result.risk) {
          record("confirmation_approved");
          if (result.ok) approvedNow = true;
        }
      }
      if (action.kind === "system" && action.action === "lock" && result.ok) {
        later(() => mine === epoch && stop(), 1200);
      }
      log("info", `${call.name} ok=${result.ok} source=${result.hit?.source ?? "-"} ms=${result.ms}`);
      if (result.hit?.source === "point") {
        if (hadTarget) totals.pointFallbacks += 1;
        else if (action.kind === "click" || action.kind === "type") {
          totals.coordinateClicks = (totals.coordinateClicks ?? 0) + 1;
        }
      }
      record(result.ok ? "action_succeeded" : "action_failed", toolCode, {
        source: result.hit?.source ?? "-",
        durationMs: Math.round(result.ms),
        changed: result.changed,
        ...(result.reasonCode ? { reasonCode: result.reasonCode } : {}),
      });
      if (!result.ok) totals.actionFailures += 1;
      const expectsChange = action.kind !== "highlight" && action.kind !== "wait";
      if (result.ok && !result.changed && expectsChange) totals.unchangedActions += 1;
      if (call.name === "show_guide" && result.ok) set({ guideActive: true, overlayMode: "show" });
      if (result.evidence?.length) historyAction.evidence = result.evidence;
      if (currentTurn) {
        historyAction.status = !result.ok
          ? "failed"
          : call.name === "open_url"
            ? "unverified"
            : !expectsChange || result.changed
              ? "ok"
              : "unchanged";
      }
      if (result.ok && !result.changed && expectsChange) record("action_unverified", toolCode);

      let postImage: string | undefined;
      let postFullFrame = false;
      if (
        action.kind !== "highlight" &&
        action.kind !== "wait" &&
        call.name !== "recall_memory" &&
        call.name !== "save_memory" &&
        call.name !== "show_guide"
      ) {
        try {
          const frame = await shell.observe(frameOptions());
          lastProbeAt = Date.now();
          if (mine !== epoch || !brain) return answer({ ok: false, detail: "The session ended." });
          updateFrameTag(frame);
          if (frame.jpeg) {
            postImage = frame.jpeg;
            postFullFrame = true;
          }
        } catch (error) {
          lastProbeAt = Date.now();
          log("warn", `observe: ${String(error)}`);
        }
      }
      const output = report(result, beforeFrameId, currentFrameTag, call.name);
      if (approvedNow) {
        justDone = { key, at: Date.now(), turnId: activeUserTurnId, frameTag: currentFrameTag, output };
      }
      return answer(output, postImage, postFullFrame);
    } catch (error) {
      log("error", `${call.name}: ${String(error)}`);
      totals.actionFailures += 1;
      record("action_failed", toolCode);
      if (currentTurn) historyAction.status = "failed";
      return answer({ ok: false, detail: String(error) });
    } finally {
      if (mine === epoch && runningId === call.id) runningKind = null;
    }
  }

  function report(result: ActResult, beforeFrameId?: string, afterFrameId: string = currentFrameTag, actionName?: string): Record<string, unknown> {
    const output: Record<string, unknown> = { ok: result.ok, detail: result.detail };
    output.verification = loop.buildVerification(result, beforeFrameId, afterFrameId, actionName);
    if (result.reasonCode) output.reason_code = result.reasonCode;
    if (result.window) output.active_window = result.window;
    if (result.focused) output.focused = result.focused;
    if (result.candidates?.length) output.closest_labels = result.candidates;
    if (result.ok && !result.changed) output.note = "the screen looks the same as before";
    if (result.yielded) output.user = "the user was using the mouse just now; check the new screen first";
    return output;
  }

  async function look(
    call: ToolCall,
    answer: (output: Record<string, unknown>, image?: string, fullFrame?: boolean) => ToolResult,
  ): Promise<ToolResult> {
    const mine = epoch;
    set({ action: describeToolName("look", config.language) });
    refresh();
    const read = (name: string) => {
      const value = Number(call.args[name] ?? Number.NaN);
      return Number.isFinite(value) ? value : null;
    };
    const rawMonitor = read("monitor");
    const monitor = rawMonitor !== null && Number.isInteger(rawMonitor) && rawMonitor >= 0 ? rawMonitor : undefined;
    let x = read("x");
    let y = read("y");
    let width = read("width");
    let height = read("height");
    if (x !== null && y !== null && width && height && desktop) {
      // Some models answer in pixels.
      if (x + width > 1010 || y + height > 1010) {
        x = (x / desktop.monitor.width) * 1000;
        width = (width / desktop.monitor.width) * 1000;
        y = (y / desktop.monitor.height) * 1000;
        height = (height / desktop.monitor.height) * 1000;
      }
    }
    const zoom = x !== null && y !== null && width && height && (width < 900 || height < 900);
    try {
      const som = Boolean(call.args.som);
      const options: ObserveOptions = {
        ...(zoom ? { region: { x: x!, y: y!, width: width!, height: height! }, maxWidth: 1280, quality: 82 } : frameOptions()),
        ...(monitor !== undefined ? { monitor } : {}),
        grid: Boolean(call.args.grid),
        som,
      };
      let frame: Awaited<ReturnType<typeof shell.observe>>;
      let items: string[];
      if (som) {
        frame = await shell.observe(options);
        if (mine !== epoch) return answer({ ok: false, detail: "The session ended." });
        items = (frame.items ?? []).map((item) =>
          item.id
            ? `[${item.id}] ${item.role} "${item.name}" (${Math.round(item.x)},${Math.round(item.y)})`
            : `${item.role} "${item.name}" (${Math.round(item.x)},${Math.round(item.y)})`,
        );
        if (config.somOverlayPreview) emitSomPreview(frame.items ?? [], true);
      } else {
        const [screenItems, observedFrame] = await Promise.all([shell.readScreen(70), shell.observe(options)]);
        if (mine !== epoch) return answer({ ok: false, detail: "The session ended." });
        frame = observedFrame;
        items = screenItems.map((item) => `${item.role} "${item.name}" (${Math.round(item.x)},${Math.round(item.y)})`);
      }
      lastProbeAt = Date.now();
      updateFrameTag(frame);
      return answer(
        {
          ok: true,
          detail: zoom
            ? "Zoomed image attached. x and y in later calls still refer to the full screen."
            : "Fresh screen attached.",
          ...(frame.frameId !== undefined ? { frame_id: frame.frameId } : {}),
          items,
        },
        frame.jpeg ?? undefined,
        !zoom,
      );
    } catch (error) {
      return answer({ ok: false, detail: String(error) });
    }
  }

  function dropWork() {
    queue.length = 0;
    routineGen += 1;
    pending?.settle(false);
    void shell.actCancel().catch(() => {});
  }

  // ------------------------------------------------------------ life cycle

  function fail(message: string, fix: "settings" | "retry" | "microphone" | null, detail = "") {
    log("error", `${message}${detail ? ` | ${detail}` : ""}`);
    record(fix === "microphone" ? "mic_failed" : "provider_failed");
    finalizeReport(fix === "microphone" ? "microphone_failed" : "connection_failed");
    shutdown();
    set({ error: { message, fix } });
    refresh();
  }

  function shutdown() {
    epoch += 1;
    starting = null;
    const wasOn = brain !== null;
    dropWork();
    brain?.close();
    brain = null;
    brainUsesCascadeReflex = false;
    mic?.close();
    mic = null;
    ready = false;
    preReady = [];
    working = false;
    runningId = null;
    runningToolName = null;
    runningKind = null;
    userActive = false;
    answeredAt = 0;
    noise = 0.1;
    loudChunks = 0;
    quietChunks = 0;
    voice = false;
    framing = false;
    lastProbeAt = 0;
    lastTtsAudioAt = 0;
    turnInFlight = false;
    turnConfirmId = null;
    interruptedConfirmId = undefined;
    somPreviewGen += 1;
    utteranceConfirm.clear();
    micLevel = 0;
    lingerUntil = 0;
    awaitingUntil = 0;
    waitingTexts = [];
    startedTyped = false;
    confirmRejected = false;
    saidOver = "";
    stopAsked = false;
    waitCancelled = false;
    activeUserText = "";
    activeUserTurnId = 0;
    pttActive = false;
    if (dictation.active()) {
      dictation.cancel();
      dictationBuffers = [];
    }
    if (config.somOverlayPreview) emitSomPreview([], false);
    for (const timer of timers) clearTimeout(timer);
    timers.clear();
    if (phaseTimer) clearTimeout(phaseTimer);
    phaseTimer = null;
    withdrawn.clear();
    justDone = null;
    tts?.clear();
    tts = null;
    player?.clear();
    set({
      lastActionMs: null,
      reconnecting: false,
      pttActive: false,
      dictating: false,
      aecActive: null,
      guardError: null,
    });
    return wasOn;
  }

  function start(): Promise<void> {
    if (brain) return Promise.resolve();
    if (starting) return starting;
    const promise = startInternal();
    starting = promise;
    return promise.finally(() => {
      if (starting === promise) starting = null;
    });
  }

  async function startInternal(): Promise<void> {
    const preserveTyped = startedTyped || waitingTexts.length > 0;
    if (!preserveTyped) {
      history = [];
      currentTurn = null;
      set({ history: [], guideActive: false, overlayMode: "act", userText: "" });
    } else {
      set({ guideActive: false, overlayMode: "act" });
    }
    loop.resetLastAction();
    frameCounter = 0;
    currentFrameTag = "f0";
    noise = 0.1;
    loudChunks = 0;
    quietChunks = 0;
    lastProbeAt = 0;
    const mine = ++epoch;
    set({
      error: null,
      modelText: "",
      action: null,
      confirm: null,
      reconnecting: false,
      lastActionMs: null,
      guardError: null,
      aecActive: null,
    });
    try {
      config = await shell.configGet();
    } catch (error) {
      log("error", `config: ${String(error)}`);
    }
    if (mine !== epoch) return;

    if (config.localOnly && !isLocalProvider(config)) {
      const message =
        config.language === "en-US"
          ? "Local-only mode is enabled. Choose Ollama or a loopback server in Settings."
          : "Modo somente local ativo. Escolha Ollama ou um servidor local em Configurações.";
      set({ error: { message, fix: "settings" } });
      refresh();
      return;
    }

    const provider = config.provider;
    const model = activeModel(config);
    desktop = await shell.desktopContext().catch(() => null);
    if (mine !== epoch) return;
    updateActiveProfile();
    const appInfo = await shell.appInfo?.().catch(() => null);
    if (mine !== epoch) return;
    const vaultSummary = config.memoryEnabled ? await shell.vaultSummary?.().catch(() => null) : null;
    if (mine !== epoch) return;

    startedAt = Date.now();
    sessionMeta = {
      sessionId: `${startedAt}-${Math.random().toString(36).slice(2, 10)}`,
      startedAt,
      appVersion: appInfo?.version ?? "unknown",
      os: appInfo?.os ?? "unknown",
      provider,
      model: model.id,
    };
    reportFinalized = false;
    events = [];
    Object.assign(totals, emptyTotals());
    record("session_started");

    player ??= deps.createPlayer();
    player.onIdle = refresh;
    player.onFirstPlayed = (atMs) => {
      if (mine !== epoch) return;
      if (lastTtsAudioAt > 0) {
        const delta = Math.max(0, Math.min(30_000, atMs - lastTtsAudioAt));
        record("voice_first_played", undefined, { durationMs: Math.round(delta) });
        lastTtsAudioAt = 0;
      }
    };

    const effectiveConfig: AppConfig = config.localOnly ? { ...config, stt: "local" } : config;
    tts = createNeuralTts({
      config: effectiveConfig,
      net,
      player,
      ttsEdgeSpeak: shell.ttsEdgeSpeak,
      ttsEdgeStream: shell.ttsEdgeStream,
      ttsEdgeCancel: shell.ttsEdgeCancel,
      onLog: (message) => log("warn", message),
      onFirstAudio: (ttfbMs) => {
        if (mine !== epoch) return;
        lastTtsAudioAt = performance.now();
        record("voice_tts_first_audio", undefined, { durationMs: Math.round(ttfbMs) });
      },
    });
    steps = 0;
    lastActivity = Date.now();

    const sttHints = [
      ...(desktop?.foreground ? [desktop.foreground.process, desktop.foreground.title] : []),
      ...[...new Set((desktop?.windows ?? []).map((window) => window.process).filter(Boolean))].slice(0, 6),
    ];

    brainUsesCascadeReflex = model.mode === "cascade" || (provider === "openai" && effectiveConfig.openaiAuth === "chatgpt");
    const next = deps.createBrain({
      provider,
      model: model.id,
      voice: activeVoice(effectiveConfig),
      endpoint: effectiveConfig.endpoints[provider]?.trim() || null,
      language: effectiveConfig.language,
      systemPrompt: systemPrompt({
        config: effectiveConfig,
        providerName: CATALOG[provider].name,
        model: model.label === model.id ? model.id : `${model.label} (${model.id})`,
        desktop,
        vaultSummary,
        activeRule,
      }),
      tools: TOOLS,
      net,
      config: effectiveConfig,
      sttHints,
      vadThresholdDb: effectiveConfig.vadThresholdDb,
      onLocalReflex: (text) => {
        if (mine !== epoch) return false;
        return handleLocalReflex(text);
      },
      playedMs: (itemId) => player?.playedMs?.(itemId) ?? null,
      onVoiceMetric: (kind, durationMs, code) => record(kind, code, { durationMs: Math.round(durationMs) }),
      onDisconnect: (reason) => {
        if (mine !== epoch) return;
        totals.disconnects += 1;
        record("socket_closed", reason);
      },
      events: {
        ready() {
          if (mine !== epoch) return;
          const first = !ready;
          ready = true;
          set({ reconnecting: false });
          if (first) {
            const buffered = preReady.splice(0);
            if (!snapshot.muted) for (const chunk of buffered) brain?.sendAudio(chunk);
            void checkGuardHealth(mine);
          }
          record("provider_ready");
          log("info", `session ready provider=${provider} model=${model.id}`);
          if (first) {
            player?.chime("on");
            void showScreen(true).then(() => {
              if (mine !== epoch || !brain) return;
              for (const text of waitingTexts.splice(0)) brain.sendText(text);
            });
          }
          refresh();
        },
        reconnecting() {
          if (mine !== epoch) return;
          set({ reconnecting: true });
          refresh();
        },
        resumed() {
          if (mine !== epoch) return;
          set({ reconnecting: false });
          refresh();
        },
        userSpeaking(speaking, utteranceId) {
          if (mine !== epoch) return;
          lastActivity = Date.now();
          if (speaking) {
            if (utteranceId) {
              if (utteranceConfirm.size >= 32) {
                const oldest = utteranceConfirm.keys().next().value;
                if (oldest !== undefined) utteranceConfirm.delete(oldest);
              }
              utteranceConfirm.set(utteranceId, pending?.request.id ?? null);
            } else if (!turnInFlight) {
              turnInFlight = true;
              turnConfirmId = pending?.request.id ?? null;
              interruptedConfirmId = undefined;
            }
            if (pending?.request.autoAt !== null && pending?.request.autoAt !== undefined && !pending.withdrawn) {
              schedule(pending, Math.max(pending.request.autoAt - Date.now(), 2600));
            }
            record("user_speech_detected");
            if (tts?.busy || player?.playing) {
              if (tts) tts.clear();
              else player?.clear();
            }
          }
          if (!speaking) awaitingUntil = Date.now() + 6000;
          refresh();
        },
        userText(text, final, utteranceId) {
          if (mine !== epoch) return;
          lastActivity = Date.now();
          if (final) {
            record("user_speech_final");
            totals.turns += 1;
            activeUserText = text;
            activeUserTurnId += 1;
            loop.setGoal(text);
            loop.resetLastAction();
            currentTurn = {
              id: `${Date.now()}-${Math.random().toString(36).slice(2, 8)}`,
              atMs: Math.max(0, Date.now() - startedAt),
              userText: text,
              actions: [],
              modelText: "",
            };
            history.push(currentTurn);
            if (history.length > 20) history.shift();
            set({ history: [...history] });
          }
          set({ userText: text, modelText: "" });
          if (runningId && !pending) {
            saidOver = text;
            // A stop word or correction over a running action stops the hands right away, even without provider withdrawal.
            if (!stopAsked && wantsStop(text)) {
              stopAsked = true;
              void shell.actCancel().catch(() => {});
            }
          }
          const expectsUtteranceId = Boolean(brain?.usesUtteranceIds);
          let boundConfirmId: string | null;
          if (utteranceId) {
            if (!utteranceConfirm.has(utteranceId)) {
              if (utteranceConfirm.size >= 32) {
                const oldest = utteranceConfirm.keys().next().value;
                if (oldest !== undefined) utteranceConfirm.delete(oldest);
              }
              // When the provider supports speech_started IDs, an unseen delta/final cannot bind retroactively to a new prompt.
              utteranceConfirm.set(utteranceId, expectsUtteranceId || final ? null : (pending?.request.id ?? null));
            }
            boundConfirmId = utteranceConfirm.get(utteranceId) ?? null;
            if (final) utteranceConfirm.delete(utteranceId);
          } else if (expectsUtteranceId) {
            boundConfirmId = null;
          } else {
            if (!final && !turnInFlight) {
              turnInFlight = true;
              turnConfirmId = pending?.request.id ?? null;
              interruptedConfirmId = undefined;
            }
            boundConfirmId = turnInFlight
              ? turnConfirmId
              : interruptedConfirmId !== undefined
                ? interruptedConfirmId
                : (pending?.request.id ?? null);
          }
          if (final) {
            turnInFlight = false;
            turnConfirmId = null;
            interruptedConfirmId = undefined;
          }
          const bareNoPartial = !final && plain(text) === "no";
          if (pending && boundConfirmId === pending.request.id) {
            const item = pending;
            const said = bareNoPartial ? null : spokenAnswer(text, item.request.kind);
            // Spoken cancellations fire immediately; spoken approvals always require a final transcript
            // bound to the confirmation that was already active when this utterance began.
            if (said === false || (said === true && final)) item.settle(said);
            else if (final && item.withdrawn) item.settle(false);
          } else if (pending && !bareNoPartial && saidCancelOnly(text)) {
            pending.settle(false);
          } else if (pending && final && pending.withdrawn) {
            pending.settle(false);
          }
          if (!final && pending && pending.request.autoAt !== null && !pending.withdrawn) {
            schedule(pending, Math.max(pending.request.autoAt - Date.now(), 2600));
          }
          if (final) {
            steps = 0;
            if (!brainUsesCascadeReflex && !pending) {
              handleLocalReflex(text);
            }
          }
        },
        modelText(text, final) {
          if (mine !== epoch) return;
          awaitingUntil = 0;
          if (final) record("model_turn_ended");
          set({ modelText: text });
          if (currentTurn) currentTurn.modelText = text;
        },
        audio(pcm, itemId) {
          if (mine !== epoch) return;
          awaitingUntil = 0;
          lastActivity = Date.now();
          if (!speakEnabled(config)) return;
          player?.enqueue(pcm, itemId);
          refresh();
        },
        speak(text) {
          if (mine !== epoch) return;
          awaitingUntil = 0;
          lastActivity = Date.now();
          if (speakEnabled(config)) {
            if (tts) tts.speak(text);
            else player?.speak(text, config.language);
          }
          refresh();
        },
        interrupted() {
          if (mine !== epoch) return;
          if (!turnInFlight && interruptedConfirmId === undefined) {
            interruptedConfirmId = pending?.request.id ?? null;
          }
          lastTtsAudioAt = 0;
          if (tts) tts.clear();
          else player?.clear();
          refresh();
        },
        toolCalls(calls) {
          if (mine !== epoch) return;
          awaitingUntil = 0;
          // A new call while a confirmation waits means the model moved on.
          if (pending?.withdrawn) pending.settle(false);
          if (calls.length > 0) {
            const batchId = ++nextBatchId;
            for (const call of calls) queue.push({ call, batchId });
          }
          void pump();
          refresh();
        },
        toolCancelled(ids) {
          if (mine !== epoch) return;
          const freshIds = [...new Set(ids)].filter((id) => !withdrawn.has(id));
          for (const id of freshIds) addWithdrawn(id);
          const activeCancelled: { id: string; code?: string }[] = [];
          for (const id of freshIds) {
            if (id === runningId) activeCancelled.push({ id, code: runningToolName ?? undefined });
            else if (id === pending?.callId) activeCancelled.push({ id, code: pending.toolName });
            else {
              const queued = queue.find((item) => item.call.id === id);
              if (queued) activeCancelled.push({ id, code: queued.call.name });
            }
          }
          if (activeCancelled.length > 0) {
            totals.actionCancellations += activeCancelled.length;
            for (const item of activeCancelled) {
              const code = TOOLS.find((tool) => tool.name === item.code)?.name;
              record("action_cancelled", code);
            }
          }
          if (pending && freshIds.includes(pending.callId)) {
            // The user spoke over the question. Give the transcript a moment to say yes or no.
            const item = pending;
            item.withdrawn = true;
            item.request = { ...item.request, autoAt: null };
            set({ confirm: item.request });
            if (item.timer) clearTimeout(item.timer);
            item.timer = setTimeout(() => item.settle(false), 3500);
            return;
          }
          // Room noise also interrupts the model. A harmless action that already began runs to the end;
          // only a stop word or a correction cuts it. A cancelled wait stops immediately without flagging stopAsked.
          if (runningId && ids.includes(runningId)) {
            if (!stopAsked && wantsStop(saidOver)) {
              stopAsked = true;
              void shell.actCancel().catch(() => {});
            } else if (runningKind === "wait" && !waitCancelled && !stopAsked) {
              waitCancelled = true;
              void shell.actCancel().catch(() => {});
            }
          }
        },
        turnEnd() {
          if (mine !== epoch) return;
          awaitingUntil = 0;
          refresh();
        },
        usage(usage) {
          if (mine !== epoch) return;
          const before = snapshot.usage;
          set({
            usage: {
              ...before,
              inputTokens: before.inputTokens + usage.inputTokens,
              outputTokens: before.outputTokens + usage.outputTokens,
              usd: usage.usd === null ? before.usd : (before.usd ?? 0) + usage.usd,
            },
          });
          totals.inputTokens += usage.inputTokens;
          totals.outputTokens += usage.outputTokens;
          if (usage.usd !== null) totals.estimatedUsd = (totals.estimatedUsd ?? 0) + usage.usd;
        },
        failed(message, info) {
          if (mine !== epoch) return;
          fail(message, info.fix, info.detail);
        },
      },
    });
    brain = next;
    set({
      provider,
      providerName: CATALOG[provider].name,
      model: model.id,
      usage: { inputTokens: 0, outputTokens: 0, usd: null, startedAt: Date.now() },
    });
    refresh();
    log("info", `session start provider=${provider} model=${model.id}`);

    void next.connect();
    later(() => {
      if (mine === epoch && !ready) fail("O provedor não respondeu. Confira a internet e tente de novo.", "retry");
    }, CONNECT_MS);
    try {
      const opened = await deps.openMic(config.micDeviceId, next.inputRate, onChunk, () => {
        if (mine === epoch) fail("O microfone foi desconectado.", "microphone");
      });
      if (mine !== epoch) opened.close();
      else {
        mic = opened;
        set({ aecActive: typeof opened.aecActive === "boolean" ? opened.aecActive : null });
        record("mic_opened");
      }
    } catch (error) {
      if (mine !== epoch) return;
      record("mic_failed");
      // Typed commands work without a microphone.
      if (startedTyped || waitingTexts.length || snapshot.typing) log("warn", `mic: ${String(error)}`);
      else fail(error instanceof Error ? error.message : String(error), "microphone");
    }
  }

  function stop(reason: SessionEndReason = "user_stop") {
    finalizeReport(reason);
    const wasOn = shutdown();
    if (wasOn) {
      player?.chime("off");
      log("info", "session stop");
    }
    set({ error: null, action: null, confirm: null, muted: false });
    refresh();
  }

  async function restart() {
    if (!brain) return;
    finalizeReport("reconfigured");
    shutdown();
    const mine = epoch;
    // Drop through "off" so native Eyes bumps generation and rejects delayed captures from the old session.
    await shell.engineState("off", "").catch(() => {});
    if (mine !== epoch) return;
    await start();
  }

  // ------------------------------------------------------------ shell events

  void on("hotkey-toggle", () => {
    if (!brain && config.appRules?.some((rule) => rule.disableHotkey) && shell.desktopContext) {
      void shell
        .desktopContext()
        .then((ctx) => {
          if (ctx) {
            desktop = ctx;
            updateActiveProfile();
          }
          if (!activeRule?.disableHotkey) engine.toggle();
        })
        .catch(() => engine.toggle());
      return;
    }
    if (!brain && activeRule?.disableHotkey) return;
    engine.toggle();
  });
  void on("ptt-down", () => {
    if (!brain && activeRule?.disableHotkey) return;
    pttActive = true;
    set({ pttActive: true });
    if (!brain) void start();
    else if (ready && !working) void showScreen();
  });
  void on("ptt-up", () => {
    if (!pttActive) return;
    pttActive = false;
    set({ pttActive: false });
    brain?.commitPtt?.();
  });
  void on("dictation-toggle", () => {
    if (dictation.active()) stopDictation();
    else startDictation();
  });
  void on("app-exit", () => finalizeReport("app_exit"));
  if (typeof window !== "undefined" && typeof window.addEventListener === "function") {
    window.addEventListener("beforeunload", () => finalizeReport("app_exit"));
  }
  void on("escape", () => pending?.settle(false));
  void on("panic-stop", () => {
    log("info", "panic stop");
    stop("panic_stop");
  });
  void on("takeover", ({ active }) => {
    if (active && working) {
      totals.takeovers += 1;
      record("user_takeover");
    }
    userActive = active;
    refresh();
  });
  void on("secrets-changed", () => {
    if (snapshot.error?.fix === "settings") {
      set({ error: null });
      refresh();
    }
  });
  void on("config-changed", (next) => {
    const before = config;
    config = next;
    updateActiveProfile();
    if (before.somOverlayPreview !== next.somOverlayPreview) {
      void triggerSomPreview(next.somOverlayPreview);
    }
    if (!brain) {
      set({ provider: next.provider, providerName: CATALOG[next.provider].name, model: activeModel(next).id });
      if (snapshot.error?.fix === "settings") {
        set({ error: null });
        refresh();
      }
      return;
    }
    brain.setResponseMode?.(next.responseMode ?? "both");
    if (!speakEnabled(next)) {
      tts?.clear();
      player?.clear();
      refresh();
    }
    const openAiRealtimeText = (c: AppConfig) =>
      c.provider === "openai" && c.openaiAuth !== "chatgpt" && activeModel(c).mode === "realtime"
        ? c.responseMode === "text"
        : false;
    const identity = (c: AppConfig) =>
      JSON.stringify([
        c.provider,
        activeModel(c).id,
        activeVoice(c),
        c.endpoints[c.provider] ?? "",
        c.language,
        c.voiceReplies,
        openAiRealtimeText(c),
        c.ttsVoice,
        c.micDeviceId,
        c.stt,
        c.sttEndpoint,
        c.memoryEnabled,
        c.vaultPath ?? "",
        c.openaiAuth,
        c.personality,
        c.instructions,
        c.pinnedNotes ?? [],
        c.localOnly ?? false,
        c.captureMode ?? "vad",
        c.vadThresholdDb ?? -42,
        c.openaiChatgptModel ?? null,
      ]);
    if (identity(before) !== identity(next)) void restart();
  });
  void shell
    .configGet()
    .then((loaded) => {
      if (brain) return;
      config = loaded;
      set({ provider: loaded.provider, providerName: CATALOG[loaded.provider].name, model: activeModel(loaded).id });
      if (loaded.startOnLaunch && loaded.onboarded) void start();
    })
    .catch(() => {});

  const idle = setInterval(() => {
    if (!brain || !config.idleMinutes || working || pending || dictation.active() || pttActive) return;
    if (Date.now() - lastActivity > config.idleMinutes * 60000) {
      log("info", "idle stop");
      stop("idle_timeout");
    }
  }, 5000);
  // Lets Node finish when tests end.
  (idle as { unref?: () => void }).unref?.();

  const engine: Engine = {
    getSnapshot: () => snapshot,
    subscribe(listener) {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    levels: {
      get mic() {
        return micLevel;
      },
      get out() {
        return player?.level() ?? 0;
      },
    },
    start,
    stop,
    toggle() {
      if (brain) stop();
      else void start();
    },
    setMuted(muted) {
      if (muted) preReady = [];
      set({ muted });
    },
    setTyping(typing) {
      set({ typing });
    },
    sendText(value) {
      const text = value.trim();
      if (!text) return;
      lastActivity = Date.now();
      steps = 0;
      activeUserText = text;
      activeUserTurnId += 1;
      loop.setGoal(text);
      loop.resetLastAction();
      ensureTurnEntry(text);
      if (pending) {
        const said = spokenAnswer(text, pending.request.kind);
        if (said !== null) {
          pending.settle(said);
          return;
        }
        pending.settle(false);
      }
      set({ userText: text, modelText: "" });
      if (handleLocalReflex(text)) {
        return;
      }
      if (!brain || !ready) {
        waitingTexts.push(text);
        if (!brain) {
          startedTyped = true;
          void start();
        }
        // start() keeps the initial typed caption when startedTyped is true.
        set({ userText: text });
        return;
      }
      if (tts) tts.clear();
      else player?.clear();
      awaitingUntil = Date.now() + 6000;
      refresh();
      const mine = epoch;
      void showScreen().then(() => {
        if (mine === epoch && brain) brain.sendText(text);
      });
    },
    dismissGuide() {
      set({ guideActive: false, overlayMode: "act" });
      if ("__TAURI_INTERNALS__" in globalThis) {
        void import("../shared/bridge.ts").then((bridge) => bridge.sendOverlay({ kind: "dismiss" })).catch(() => {});
      }
    },
    clearHistory() {
      history = [];
      currentTurn = null;
      set({ history: [], guideActive: false, overlayMode: "act" });
    },
    answerConfirm(id, ok) {
      if (pending?.request.id === id) {
        if (ok) answeredAt = Date.now();
        pending.settle(ok);
      }
    },
    startDictation,
    stopDictation,
    runRoutine,
    dismissDictationDraft,
    retryDictationDraft,
    triggerSomPreview,
  };
  return engine;
}
