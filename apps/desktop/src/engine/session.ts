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
  type SessionTurnAction,
  type SessionTurnEntry,
  type ToolCall,
  type ToolResult,
  type UiaSnapshot,
} from "../shared/types.ts";
import { classifyTool, createActionLoop } from "./action-loop.ts";
import type { Mic, Player } from "./audio.ts";
import { isLoopbackEndpoint } from "./cascade/stt.ts";
import { createNeuralTts, type NeuralTts } from "./cascade/tts.ts";
import { createDictationController, formatDictation } from "./dictation.ts";
import { systemPrompt } from "./prompt.ts";
import { clickLabel, decideLocal, matchLocalCommand, normalizeGithubProfileUrl, type LocalCommand } from "./reflex.ts";
import { describe, describeToolName, SESSION_HISTORY_TOOL, toAction, TOOLS } from "./tools.ts";

export interface Deps {
  shell: typeof realShell;
  on: typeof realOn;
  net: Net;
  openMic(
    deviceId: string | null,
    rate: number,
    onChunk: (pcm: Int16Array, loudness: number) => void,
    onLost: () => void,
    onAecChange?: (active: boolean | undefined) => void,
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
const NO_ANSWER = "Not done: the question got no clear answer. Ask the user in a few words if they still want it.";
/** Native codes that mean nothing was done, so the model may try the same request another way. */
const NOT_DONE = new Set([
  "action_failed", "elevated_target", "focus_changed", "stale_frame", "target_not_found",
  "app_not_found", "catalogue_unavailable", "focus_denied", "shell_rejected",
]);

/** Native codes that mean it may have worked. */
const UNANSWERED = new Set([
  "partly_done", "invoke_uncertain", "launch_timeout", "window_minimized_to_tray", "window_save_dialog",
  "window_close_timeout", "window_state_timeout", "window_snap_timeout",
]);

/** What the history says about an action that ended. */
function endOf(action: Action, result: ActResult): SessionTurnAction["status"] {
  if (!result.ok) {
    if (result.reasonCode === "cancelled") return "cancelled";
    return UNANSWERED.has(String(result.reasonCode)) ? "unverified" : "failed";
  }
  if (action.kind === "open_url") return result.urlVerified ? "ok" : "unverified";
  return result.changed || ["highlight", "wait", "system"].includes(action.kind) ? "ok" : "unchanged";
}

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

// An affirmative embedded in a quotation or an unrelated sentence is not approval.
const YES =
  /^(?:(?:sim|pode|pode ser|confirmo|confirma|confirmar|manda|manda ver|manda bala|mandar|envia|enviar|vai|vai em frente|segue|continua|adelante|quero|claro|ok|okay|ta ok|beleza|bora|faz|faca|yes|yeah|yep|sure|go ahead|do it|si|dale)(?: (?:manda|mandar|envia|enviar|faz|fazer|pode|ir|seguir|continuar|ler|abrir|usar|confirmo|confirma|isso|mesmo|la|ai|por favor|please))?|para (?:o |a )?\p{L}+ sim|(?:pode )?(?:manda|mandar|envia|enviar) (?:para|pra|pro|no|na) (?:a |o )?\p{L}+)$/u;

/** Irreversible actions (send, delete, pay) require standalone anchored affirmative phrases. */
const YES_SEND =
  /^(?:sim|pode|pode mandar|pode enviar|pode ir|manda|mandar|envia|enviar|confirmo|confirma|confirmar|ok|okay|beleza|bora|claro|com certeza|vai|vai la|yes|yeah|yep|sure|confirm|approve|go ahead|send|send it|do it|si|dale)(?: (?:pode mandar|pode enviar|manda|mandar|envia|enviar|confirmo|confirma|confirm|approve|send it|it|isso|mesmo))?(?: (?:por favor|please|agora|now|ai|a mensagem|(?:pra|para) (?:ele|ela)))?$/;
const YES_DELETE =
  /^(?:sim|pode|pode apagar|pode excluir|pode deletar|apaga|apagar|exclui|excluir|deleta|deletar|confirmo|confirma|confirmar|ok|okay|beleza|bora|claro|vai|yes|yeah|yep|sure|confirm|approve|go ahead|delete|delete it|do it|si|dale)(?: (?:pode apagar|pode excluir|pode deletar|apaga|apagar|exclui|excluir|deleta|deletar|confirmo|confirma|confirm|approve|delete it|it|isso))?(?: (?:por favor|please|agora|now))?$/;
const YES_PAY =
  /^(?:sim|confirmo|confirma|confirmar|yes|confirm|approve|go ahead)(?: (?:pode pagar|confirmo|confirma|confirm|approve|pay|it|isso))?(?: (?:por favor|please|agora|now))?$|^(?:pode pagar|pagar agora)(?: (?:por favor|please|agora|now))?$/;
const YES_IRREVERSIBLE = { send: YES_SEND, delete: YES_DELETE, pay: YES_PAY } as const;

/** Said in the same breath as the text. "para o ditado" is left out: in a sentence it means "for the dictation". */
const STOP_DICTATION =
  /(?:^|[\s,.;:!?]+)(?:(?:(?:pode )?parar|pare|encerr(?:a|ar|e)|termin(?:a|ar|e)|desativ(?:a|ar|e)|deslig(?:a|ar|ue)|sair do|fim do) (?:o )?(?:modo )?ditado|(?:stop|end|exit|disable) (?:the )?dictation(?: mode)?|(?:parar|detener|termina(?:r)?|desactivar|salir del) (?:el )?dictado)[\s.!]*$/i;

/** Words that correct the command instead of stopping it. */
const FIX = /\b(errado|errei|na verdade|quer dizer|melhor nao|volta|corrige|outra coisa|wrong|actually|i mean)\b/;

const CLIPBOARD_INTENT =
  /\b(clipboard|area de transferencia|portapapeles|copiei|copiado|copiada|paste|colar|cola isso|copied)\b/;

const CLIPBOARD_NEGATION =
  /\b(?:nao|nem|nunca|jamais|jamas|sem|never|without|sin|stop|evite|evita|evitar|abster|proibido|avoid|don't|dont|do not|cannot|can't|cant|won't|wont|o que e|como funciona|what is|how does|que es)\b|\bno (?:leia|ler|leas|leer|cole|colar|pegues|pegar|pegue|uses|usar|use|acesse|acessar|access|read|paste|copy|copie|olhe|ver|mira|check|share|compartilhe|envie|mande)\b/;

export function hasClipboardIntent(text: string): boolean {
  const said = plain(text);
  if (!said || NO.test(said) || CLIPBOARD_NEGATION.test(said)) return false;
  return CLIPBOARD_INTENT.test(said);
}

/** A no or a stop only when nothing else is said: "chega aqui" is for somebody else. */
const DROP =
  /^(?:(?:opa|ei|lowfly) )?(?:(?:segura|calma|pera|chega|esquece|aborta)(?: ai| um pouco| isso)?|(?:pode|ja pode) parar|negativo|nem pensar|nada disso|(?:de )?jeito nenhum|para todo|detente|no era ese|no es ese|basta|abort|forget it)$/;

/** Neither a yes nor a no: the countdown goes on. */
const THANKS = /^(?:valeu|(?:muito )?o?brigad[oa]|legal|show|certo|ta(?: bom| certo)?|uhum|aham|isso(?: mesmo)?|exato|perfeito|thanks|thank you)$/;

/** true: what was said over a running action means "stop" or "not that". Room noise and other talk are false. */
export function wantsStop(text: string): boolean {
  const said = plain(text);
  if (DROP.test(said)) return true;
  // Do not treat reported speech, preferences or UI labels as imperative verbs.
  // Explicit stop and correction fragments still win over incidental chatter.
  const command = said
    .replace(/\b(?:nao gost[oa]|nao gostam|don't like|doesn't like|no me gusta)\b/g, "")
    .replace(/\b(?:botao (?:de )?cancelar|stop sign|cancel button)\b/g, "")
    .replace(/\b(?:falaram|falando|falou) de outra coisa\b/g, "")
    .trim();
  return NO.test(command) || FIX.test(command);
}

const saidCancelOnly = (text: string): boolean => {
  const said = plain(text);
  return said !== "" && (NO.test(said) || FIX.test(said) || DROP.test(said));
};

/** Spoken answer to a confirmation. null = the user is talking about something else. */
export function spokenAnswer(text: string, kind: ConfirmRequest["kind"] = "other"): boolean | null {
  const said = plain(text);
  if (!said) return null;
  if (saidCancelOnly(text)) return false;
  if (/[?¿？"“”«»]/.test(text)) return null;
  // "pode sim", "sim, pode sim", "claro que sim", "tá, pode": the yes may come first, last or twice.
  const rest = said.replace(/(?:\bque )?\bsim?\b/g, " ").replace(/\s+/g, " ").trim();
  // These acknowledgements are affirmative only when paired with "sim".
  if (rest !== said && (!rest || THANKS.test(rest))) return true;
  const core = rest.replace(/^(?:(?:ta(?: bom| certo)?|ok|okay|beleza|claro|isso|exato|perfeito|aham|e|entao|yes|yeah|sure) )+/, "");
  const yes = kind === "other" ? [YES, YES_SEND] : [YES_IRREVERSIBLE[kind]];
  return said === "i confirm" || yes.some((words) => words.test(said) || words.test(core)) ? true : null;
}

/** "não, manda pra Maria" also says what to do instead, so the model has to hear it. */
const onlyAnswers = (text: string, said: boolean | null) => said === true || (said === false && plain(text).split(" ").length < 3);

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
  /** The title once it waits for a yes, also after a countdown that the user talked over. */
  question: string;
  callId: string;
  toolName: string;
  /** The server withdrew the call because the user spoke. We still wait to understand what they said. */
  withdrawn: boolean;
  /** Words that were neither yes nor no came over it. */
  talkedOver?: boolean;
  timer: ReturnType<typeof setTimeout> | null;
  /** null: it ended without a yes or a no (noise, other talk, nobody there). */
  settle(answer: boolean | null): void;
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
  /** The routine that is running, as long as it equals routineGen. */
  let routineRunning = -1;
  /** The turn whose words started a routine. A realtime model heard them too. */
  let routineTurn = -1;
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
  /** Being said and not final yet. */
  let dictationPartial = "";
  let dictationEndedAt = 0;
  /** The user asked to end it, but the last words have not arrived yet. */
  let dictationEnding: ReturnType<typeof setTimeout> | undefined;
  const takeDictation = () => {
    const text = [...dictationBuffers, dictationPartial].join(" ").trim();
    dictationBuffers = [];
    dictationPartial = "";
    clearTimeout(dictationEnding);
    dictationEnding = undefined;
    return text;
  };
  /** The words are text for another app. The model hears them too, and its late answer is about them. */
  const dictated = () => dictation.active() || Date.now() - dictationEndedAt < 1500;
  /** With a Windows voice or without echo cancellation, LowFly cannot hear the user while it talks. */
  const mayTalk = () => speakEnabled(config) && !dictated() && !pttActive;
  const hush = () => (tts ? tts.clear() : player?.clear());
  let dictationDraft: string | null = null;
  let dictationDraftGen = 0;
  let pttActive = false;
  let activeUserText = "";
  let activeUserTurnId = 0;
  /** The latest typed request. Talk in the room does not replace it. */
  let typedTurn = -1;
  /** The turn in which the user allowed sharing the clipboard. */
  let clipboardTurn = -1;
  let scanTicket = 0;
  let prefetched: { frame: UiaSnapshot; started: number } | null = null;
  let githubLogin: string | null = null;
  let speechEndedAt: number | null = null;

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
      localCommands: 0,
      localFallbacks: 0,
      modelRequests: 0,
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
    if (kind === "action_started" && speechEndedAt !== null) {
      const durationMs = Math.round(performance.now() - speechEndedAt);
      speechEndedAt = null;
      record("voice_to_action", undefined, { durationMs });
    }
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
  /** The running action was cut by a stop word or a correction. */
  let stopAsked = false;
  /** The utterance being said now, and those heard since the running action began. Only with providers that number them. */
  let talkingId = "";
  const over = new Set<string>();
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
    // Windows numbers every picture it sends, changed or not.
    if (!frame.changed) return;
    loop.resetLastAction();
    if (typeof frame.frameId === "number" && Number.isFinite(frame.frameId) && frame.frameId > 0) {
      currentFrameTag = `f${frame.frameId}`;
    } else {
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
    // Without echo cancellation the microphone hears every voice LowFly plays, not only the Windows ones.
    const echo = player?.speakingLocally || (snapshot.aecActive === false && player?.playing);
    const deaf = snapshot.muted || echo || (pttMode && !pttActive);
    micLevel = snapshot.muted || (pttMode && !pttActive) ? 0 : loudness;
    if (pttMode && !pttActive) {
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
      // Nobody talks four seconds without a gap: this is music or a TV.
      if (loudChunks > 100) noise += (loudness - noise) * 0.05;
    } else {
      noise += (loudness - noise) * (loudness < noise ? 0.2 : 0.01);
      loudChunks = 0;
      quietChunks += 1;
    }
    if (!voice && loudChunks >= 3) {
      voice = true;
      // What was dictated ends here: new words are for the app again.
      dictationEndedAt = 0;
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
    // OpenAI ends a speech up to four seconds after the last word. Until then it may still be a "não".
    item.timer = setTimeout(() => (talkingId ? schedule(item, 1000) : item.settle(true)), ms);
    set({ confirm: item.request });
  }

  /** From here on only a yes goes ahead. Without an answer in time the question is dropped. */
  function awaitAnswer(item: Pending, ms: number) {
    if (item.timer) clearTimeout(item.timer);
    if (item.request.autoAt !== null) item.request = { ...item.request, autoAt: null };
    item.timer = setTimeout(() => item.settle(null), ms);
    set({ confirm: item.request });
  }

  function confirm(
    call: ToolCall,
    risk: NonNullable<ActResult["risk"]>,
    action: Action,
    forceAsk = false,
  ): Promise<boolean | null> {
    // The next words are text for another app, not an answer.
    if (dictation.active()) return Promise.resolve(null);
    const english = config.language === "en-US";
    const asks = forceAsk || effectiveConfirm() === "ask" || risk.kind === "pay" || risk.kind === "other";
    const title = (asks: boolean) => (english
      ? {
          send: asks ? "Send this?" : "About to send",
          delete: asks ? "Delete for good?" : "About to delete",
          pay: "Go ahead with payment?",
          other: "Go ahead?",
        }
      : {
          send: asks ? "Posso enviar?" : "Vou enviar",
          delete: asks ? "Posso apagar de vez?" : "Vou apagar de vez",
          pay: "Posso pagar?",
          other: "Posso continuar?",
        })[risk.kind];
    const ends = (value: string, max: number) => (value.length > max ? `${value.slice(0, max / 2)} \u2026 ${value.slice(-max / 2)}` : value);
    const text = action.kind === "type" ? (action.text ?? "").trim() : "";
    const label = risk.label.slice(0, 64);
    const detail = text && !risk.label.includes(text) ? `${label}: \u201c${ends(text, 120 - label.length)}\u201d` : ends(risk.label, 130);
    return new Promise((resolve) => {
      const item: Pending = {
        request: {
          id: `${call.id}-${Date.now()}`,
          kind: risk.kind,
          title: title(forceAsk || effectiveConfirm() === "ask"),
          detail,
          autoAt: null,
          totalMs: COUNTDOWN_MS,
        },
        question: title(true),
        callId: call.id,
        toolName: call.name,
        withdrawn: false,
        timer: null,
        settle(answer) {
          if (pending !== item) return;
          if (item.timer) clearTimeout(item.timer);
          pending = null;
          set({ confirm: null });
          refresh();
          resolve(answer);
        },
      };
      pending?.settle(false);
      pending = item;
      if (!asks && effectiveConfirm() === "countdown") schedule(item, COUNTDOWN_MS);
      else awaitAnswer(item, QUESTION_MS);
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
    hush();
    takeDictation();
    dictationDraftGen += 1;
    dictationDraft = null;
    set({ dictating: true, dictationDraft: null });
    void dictation.begin();
    if (!brain) void start();
  }

  /** Words arrive about a second after they were said, so a key pressed right after the last one waits for them. */
  function stopDictation() {
    if (dictation.active() && turnInFlight && !dictationPartial && !dictationEnding) dictationEnding = later(finishDictation, 3000);
    else finishDictation();
  }

  function finishDictation() {
    if (!dictation.active()) return;
    const mine = epoch;
    const draftToken = ++dictationDraftGen;
    const raw = takeDictation();
    dictationEndedAt = Date.now();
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

  /** Runs a command understood here. One that could not be done goes to the model, as if no shortcut existed. */
  async function executeLocalAction(action: Action, mine: number, said: string) {
    const name = action.kind === "key" ? "press_keys" : action.kind;
    const turn = activeUserTurnId;
    const call = { id: `local-${turn}`, name, args: { ...action } };
    stopAsked = false;
    // A typed shortcut may run while disconnected. It must not hold a future session's queue.
    if (brain) {
      working = true;
      runningId = call.id;
      runningToolName = name;
    }
    let notDone = false;
    try {
      // Local actions share native target validation, risk binding and cancellation with tools.
      const { output } = await perform(call, action);
      if (output.ok !== false) totals.localCommands = (totals.localCommands ?? 0) + 1;
      notDone = NOT_DONE.has(String(output.reason_code));
    } finally {
      if (mine === epoch) {
        working = false;
        runningId = null;
        runningToolName = null;
        runningKind = null;
        lingerUntil = Date.now() + LINGER_MS;
        set({ history: [...history] });
        refresh();
        if (queue.length) void pump();
        if (notDone && !stopAsked && !pending && (turn === activeUserTurnId || turn === typedTurn)) {
          totals.localFallbacks = (totals.localFallbacks ?? 0) + 1;
          askModel(said);
        }
      }
    }
  }

  function runRoutine(id: string, spoken = false) {
    const routine = (config.routines ?? []).find((item) => item.id === id);
    if (!routine || !routine.enabled) return;
    const myEpoch = epoch;
    const myRoutine = ++routineGen;
    routineRunning = myRoutine;
    stopAsked = false;
    const label = routine.name.trim() || routine.trigger.trim() || id;
    // Repeating a routine from history sends its trigger phrase again.
    const entry = ensureTurnEntry(routine.trigger.trim() || label);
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
          // The user wrote this address in the settings: a long one is no surprise.
          const sure = action.kind === "open_url" || effectiveConfirm() === "never";
          let result = await shell.act(sure ? { ...action, approved: true } : action);
          if (myEpoch !== epoch) return;
          if (result.reasonCode === "guard_unavailable") void checkGuardHealth(myEpoch);
          set({ lastActionMs: Math.round(result.ms) });
          if (result.window) updateForegroundFromWindow(result.window, myEpoch);
          let attempts = 0;
          let typedAlready = result.completedStage === "typed";
          while (result.risk) {
            if (!brain || attempts >= 3 || myEpoch !== epoch || myRoutine !== routineGen) {
              historyAction.status = "cancelled";
              set({ history: [...history] });
              if (!brain) {
                set({ error: { message: `Ligue o LowFly e rode "${label}" de novo: um passo precisa da sua confirmação.`, fix: null } });
                refresh();
              }
              return;
            }
            attempts += 1;
            totals.confirmations += 1;
            record("confirmation_requested");
            const syntheticCall: ToolCall = { id: `routine-${id}-${i}-${attempts}`, name: action.kind, args: step };
            const yes = await confirm(syntheticCall, result.risk, action, spoken);
            if (myEpoch !== epoch) return;
            if (!yes || myRoutine !== routineGen) {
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
            if (myEpoch !== epoch) return;
            if (result.completedStage === "typed") typedAlready = true;
            if (result.reasonCode === "guard_unavailable") void checkGuardHealth(myEpoch);
            set({ lastActionMs: Math.round(result.ms) });
            if (result.window) updateForegroundFromWindow(result.window, myEpoch);
            if (!result.risk) record("confirmation_approved");
          }
          if (result.evidence?.length) historyAction.evidence = result.evidence;
          historyAction.status = endOf(action, result);
          set({ history: [...history] });
          if (!result.ok) {
            const cut = result.reasonCode === "cancelled";
            if (cut) totals.actionCancellations += 1;
            else totals.actionFailures += 1;
            record(cut ? "action_cancelled" : "action_failed", action.kind, {
              source: result.hit?.source ?? "-",
              durationMs: Math.round(result.ms),
              changed: result.changed,
              ...(result.reasonCode ? { reasonCode: result.reasonCode } : {}),
            });
            if (action.kind === "system" && action.action === "pause" && !cut) continue;
            break;
          }
          record("action_succeeded", action.kind, {
            source: result.hit?.source ?? "-",
            durationMs: Math.round(result.ms),
            changed: result.changed,
          });
        }
      } catch (error) {
        log("warn", `routine ${id} failed: ${String(error)}`);
      } finally {
        if (routineRunning === myRoutine) routineRunning = -1;
        if (myEpoch === epoch && myRoutine === routineGen) {
          lingerUntil = Date.now() + LINGER_MS;
          refresh();
        }
      }
    })();
  }

  /** A stop word or a correction cuts the running action and ends the routine. Late words spare the action they began. */
  function cutHands(text: string, late = false) {
    const routine = routineRunning === routineGen;
    if (pending || stopAsked || dictation.active() || !(runningId || routine) || !wantsStop(text)) return;
    if (matchLocalCommand(text, config)?.kind === "action") return;
    if (routine) routineGen += 1;
    if (late) return;
    stopAsked = true;
    void shell.actCancel().catch(() => {});
  }

  /** A wait only holds the answer to what comes next. Ending it does not stop the task. */
  function cutWait() {
    if (runningKind === "wait" && !stopAsked) void shell.actCancel().catch(() => {});
  }

  function applyLocalCommand(cmd: LocalCommand, said: string, modelHeard = false): boolean {
    const mine = epoch;
    if (cmd.kind === "dictation") {
      if (cmd.active) startDictation();
      return true;
    }
    if (cmd.kind === "cancel") {
      for (const entry of queue) entry.cancelled = true;
      routineGen += 1;
      if (!working || !stopAsked) {
        stopAsked = true;
        void shell.actCancel().catch(() => {});
      }
      hush();
      set({ action: cmd.label });
      lingerUntil = Date.now() + LINGER_MS;
      refresh();
      if (queue.length) void pump();
      return true;
    }
    if (cmd.kind === "routine") {
      if (modelHeard) routineTurn = activeUserTurnId;
      // Anyone near the microphone can say the phrase, so silence is not a yes.
      runRoutine(cmd.routine.id, activeUserTurnId !== typedTurn);
      return true;
    }
    if (cmd.kind === "action") {
      const action = cmd.action;
      void executeLocalAction(
        action.kind === "key" && action.keys !== "alt+tab" ? { ...action, browserOnly: true } : action,
        mine,
        said,
      );
      return true;
    }
    return false;
  }

  function scanForeground(mine: number): Promise<void> {
    const ticket = ++scanTicket;
    prefetched = null;
    if (!shell.snapshotUia || working || pending || dictation.active()) return Promise.resolve();
    const started = performance.now();
    return shell.snapshotUia().then((frame) => {
      if (mine !== epoch || ticket !== scanTicket || !ready || !frame.items.length) return;
      prefetched = { frame, started };
      record("uia_prefetched", undefined, { durationMs: Math.round(performance.now() - started) });
    }).catch(() => { /* Optional local shortcut. The planner can still inspect the screen. */ });
  }

  function localCommand(text: string): LocalCommand | null {
    if (dictation.active()) return matchLocalCommand(text, config);
    const view = prefetched && performance.now() - prefetched.started < 4000 ? prefetched.frame : null;
    return decideLocal(text, config, { githubLogin, items: view?.items, frameId: view?.frameId });
  }

  /** `modelHeard`: a realtime model received the same audio and acts on it by itself. */
  function handleLocalReflex(text: string, modelHeard = false): boolean {
    const started = performance.now();
    const cmd = modelHeard ? matchLocalCommand(text, config) : localCommand(text);
    ++scanTicket;
    prefetched = null;
    if (dictation.active()) {
      dictationPartial = "";
      const kept = cmd?.kind === "dictation" && !cmd.active ? "" : text.replace(STOP_DICTATION, "").trim();
      if (kept) dictationBuffers.push(kept);
      if (kept !== text.trim() || dictationEnding) finishDictation();
      return true;
    }
    if (!cmd || pending || (working && cmd.kind === "action")) return false;
    // Doing it here as well would do it twice: "próxima música" would skip two.
    if (modelHeard && cmd.kind === "action") return false;
    if (cmd.kind !== "action") totals.localCommands = (totals.localCommands ?? 0) + 1;
    record("local_command", cmd.kind, { durationMs: Math.round(performance.now() - started) });
    return applyLocalCommand(cmd, text, modelHeard);
  }

  function recordModelRequest() {
    totals.modelRequests = (totals.modelRequests ?? 0) + 1;
    record("model_request");
  }

  /** Hands a written request to the model with the screen as it is now, connecting first when needed. */
  function askModel(text: string) {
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
    recordModelRequest();
    awaitingUntil = Date.now() + 6000;
    refresh();
    const mine = epoch;
    void showScreen().then(() => {
      if (mine === epoch && brain) brain.sendText(text);
    });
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
          // The server dropped the call when the user said yes, so the model asked again while the first one ran.
          if (justDone?.turnId === activeUserTurnId && justDone.key === JSON.stringify(toAction(entry.call.name, entry.call.args))) {
            const { output } = justDone;
            results.push({ id: entry.call.id, name: entry.call.name, output: { ...output, detail: `Already done after the user approved it: ${String(output.detail)}` } });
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
          over.clear();
          over.add(talkingId);
          stopAsked = false;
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
          live.length > 0 && live.every((result) => classifyTool(result.name) === "memory");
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
    const lines = cut.map(({ name, output }) => {
      // A reading was lost with its call, so "do not repeat" would leave the model without it.
      if (output.ok && (classifyTool(name) === "read" || name.startsWith("recall_")))
        return `${name}: its result never reached you. Call it again if you still need it.`;
      // The detail of a desktop action holds names from the screen. A page must not speak in LowFly's own message.
      return `${name}: ${output.ok ? "done" : "not done"}.${output.verification ? "" : ` ${String(output.detail ?? "")}`}`;
    });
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
        : `[LowFly] You were interrupted by sound while acting, and these actions still ran to the end: ${lines.join(" ")} Do not repeat what is done. If the user asked for something else, do that. Otherwise continue the task from the current screen.`,
    );
  }

  async function perform(call: ToolCall, localAction?: Action): Promise<ToolResult> {
    const answer = (output: Record<string, unknown>, image?: string, fullFrame?: boolean): ToolResult =>
      image
        ? { id: call.id, name: call.name, output, image, ...(fullFrame ? { fullFrame: true } : {}) }
        : { id: call.id, name: call.name, output };
    steps += 1;
    lastActivity = Date.now();
    if (steps > MAX_STEPS) {
      return answer({ ok: false, detail: "Too many steps in a row. Stop now and tell the user in one sentence where you are." });
    }

    if (call.name === SESSION_HISTORY_TOOL.name) {
      const query = typeof call.args.query === "string" ? call.args.query.trim() : "";
      if (!query || !brain?.recallSessionHistory) return answer({ ok: false, detail: "Missing topic or session archive." });
      return answer({ ok: true, results: brain.recallSessionHistory(query) });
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
      if (!hasClipboardIntent(activeUserText) && clipboardTurn !== activeUserTurnId) {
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
          return answer({ ok: false, detail: yes === null ? NO_ANSWER : "The user declined sharing clipboard contents. Do not retry it." });
        }
        record("confirmation_approved");
        clipboardTurn = activeUserTurnId;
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

    const action = localAction ?? toAction(call.name, call.args);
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

    // Keys, scrolling and volume are repeated on purpose, and a moved highlight is too small to count as a change.
    let acceptedLoopKey: string | null = null;
    if (!["wait", "system", "key", "scroll"].includes(action.kind) && !justDoneMatched) {
      const check = loop.checkBefore(call, desktop?.foreground?.title ?? null, currentFrameTag);
      if (!check.allowed) {
        totals.loopBlocked = (totals.loopBlocked ?? 0) + 1;
        record("action_failed", "loop_blocked", { reasonCode: "loop_blocked" });
        if (currentTurn) currentTurn.actions.push({ label: describe(action, config.language), status: "failed" });
        return answer({ ok: false, reason_code: check.reasonCode, detail: check.detail });
      }
      acceptedLoopKey = check.key;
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
    const wantsFrame = !localAction && action.kind !== "highlight" && action.kind !== "wait";
    const dispatch = (next: Action) => wantsFrame && shell.actAndObserve
      ? shell.actAndObserve(next, frameOptions()) : shell.act(next);
    try {
      if (config.appRules?.length) {
        // The rule belongs to the window in front now. The user may have switched since the last action.
        const now = await shell.desktopContext().catch(() => null);
        if (mine !== epoch) return answer({ ok: false, detail: "The session ended." });
        if (now) desktop = now;
        updateActiveProfile();
      }
      // A stop word said during that lookup had nothing to cancel yet.
      let result: ActResult = stopAsked
        ? { ok: false, detail: "cancelled, nothing was done", reasonCode: "cancelled", yielded: false, changed: false, ms: 0 }
        : await dispatch(effectiveConfirm() === "never" ? { ...action, approved: true } : action);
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
        // No model judged whether the words of a shortcut were meant for LowFly, so silence is not a yes.
        const yes = await confirm(call, risk, action, Boolean(localAction));
        if (mine !== epoch) return answer({ ok: false, detail: "The session ended." });
        if (!yes) {
          totals.confirmationRejections += 1;
          record("confirmation_rejected");
          confirmRejected = true;
          historyAction.status = "cancelled";
          return answer({
            ok: false,
            detail: yes === null ? NO_ANSWER : "The user cancelled this action. Do not retry it. Wait for what they want next.",
          });
        }
        const skipTyping = action.kind === "type" && (typedAlready || result.completedStage === "typed");
        result = await dispatch({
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
      const cut = result.reasonCode === "cancelled";
      // toolCancelled already counted a call the provider took back.
      if (!cut || !withdrawn.has(call.id)) {
        if (cut) totals.actionCancellations += 1;
        else if (!result.ok) totals.actionFailures += 1;
        record(result.ok ? "action_succeeded" : cut ? "action_cancelled" : "action_failed", toolCode, {
          source: result.hit?.source ?? "-",
          durationMs: Math.round(result.ms),
          changed: result.changed,
          ...(result.reasonCode ? { reasonCode: result.reasonCode } : {}),
        });
      }
      // Volume and media keys have no place on the screen to check.
      const expectsChange = !["highlight", "wait", "system"].includes(action.kind);
      if (result.ok && !result.changed && expectsChange) totals.unchangedActions += 1;
      if (call.name === "show_guide" && result.ok) set({ guideActive: true, overlayMode: "show" });
      if (result.evidence?.length) historyAction.evidence = result.evidence;
      historyAction.status = endOf(action, result);
      if (result.ok && expectsChange && (call.name === "open_url" ? !result.urlVerified : !result.changed)) record("action_unverified", toolCode);

      // The check near the click sees what the picture of the whole screen misses: a counter going from 1 to 2.
      if (result.changed) loop.resetLastAction();
      else if (acceptedLoopKey && !result.ok && result.reasonCode === "action_failed" && result.changed === false) {
        loop.allowOneRetry(acceptedLoopKey);
      }
      let postImage: string | undefined;
      let postFullFrame = false;
      if (wantsFrame) {
        try {
          const frame = result.finalFrame ?? await shell.observe(frameOptions());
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
      if (stopAsked) output.user = "interrupted to stop or correct you: do not continue the old task, do what they say now";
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
    if (result.ok && !result.changed && actionName !== "system") output.note = "the screen looks the same as before";
    if (result.yielded) output.user = "the user was using the mouse just now; check the new screen first";
    return output;
  }

  async function look(
    call: ToolCall,
    answer: (output: Record<string, unknown>, image?: string, fullFrame?: boolean) => ToolResult,
  ): Promise<ToolResult> {
    const mine = epoch;
    const started = performance.now();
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
      log("info", `look ok=true ms=${Math.round(performance.now() - started)}`);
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
    stopAsked = false;
    talkingId = "";
    activeUserText = "";
    // The marks that point to an older turn go stale.
    activeUserTurnId += 1;
    ++scanTicket;
    prefetched = null;
    githubLogin = null;
    speechEndedAt = null;
    pttActive = false;
    if (dictation.active()) {
      dictation.cancel();
      const text = formatDictation(takeDictation(), effectiveDictationStyle());
      if (text) set({ dictationDraft: (dictationDraft = text) });
    }
    dictationEndedAt = 0;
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
      fail(message, "settings");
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
    // Accept a single explicit profile field, never the first arbitrary repository in the vault.
    const profiles = [...(vaultSummary?.profileExcerpt ?? "").matchAll(/^\s*(?:[-*]\s*)?github\s*:\s*(\S+)\s*$/gim)];
    githubLogin = profiles.length === 1 ? normalizeGithubProfileUrl(profiles[0]![1]!) : null;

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
      ...(desktop?.foreground ? [desktop.foreground.process] : []),
      ...[...new Set((desktop?.windows ?? []).map((window) => window.process).filter(Boolean))].slice(0, 6),
    ];

    brainUsesCascadeReflex = model.mode === "cascade" || (provider === "openai" && effectiveConfig.openaiAuth === "chatgpt");
    const useEou = brainUsesCascadeReflex && effectiveConfig.semanticEou && effectiveConfig.captureMode !== "ptt";
    let eouReady = false;
    const canClassifyEou = () => eouReady && mine === epoch && !pending && !dictation.active();
    let handledConfirmation = false;
    if (useEou && shell.prepareEou) {
      void shell.prepareEou().then((ok) => {
        if (mine !== epoch) return;
        eouReady = ok;
        if (!ok) log("info", "Smart Turn unavailable, using silence detection");
      }).catch(() => { /* silence detection remains active */ });
    }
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
      tools: brainUsesCascadeReflex ? [...TOOLS, SESSION_HISTORY_TOOL] : TOOLS,
      net,
      config: effectiveConfig,
      sttHints,
      vadThresholdDb: effectiveConfig.vadThresholdDb,
      onSpeechOnset: () => { if (mine === epoch) void scanForeground(mine); },
      canClassifyEou,
      eouClassifier: useEou ? async (pcm) => (canClassifyEou() ? shell.classifyEou(pcm) : null) : undefined,
      canLocalReflex: (text) => mine === epoch && (dictation.active() || !!pending || (!working && !!localCommand(text))),
      onEouCommitted: (silenceMs, inferenceMs) => {
        if (mine !== epoch) return;
        // The speech ended before the silence that proved it. That wait is part of the time to the first action.
        speechEndedAt = pending || working ? null : performance.now() - silenceMs;
        record("eou_committed", undefined, { durationMs: Math.round(silenceMs) });
        if (inferenceMs !== undefined) record("eou_inference", undefined, { durationMs: Math.round(inferenceMs) });
      },
      onLocalReflex: (text) => {
        if (mine !== epoch) return false;
        if (handledConfirmation) return true;
        const handled = handleLocalReflex(text);
        if (!handled) recordModelRequest();
        return handled;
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
            // The key went up while connecting, so nobody told the provider that the speech ended.
            if (buffered.length && !pttActive && config.captureMode === "ptt") brain?.commitPtt?.();
            void checkGuardHealth(mine);
          }
          record("provider_ready");
          log("info", `session ready provider=${provider} model=${model.id}`);
          if (first) {
            player?.chime("on");
            void showScreen(true).then(() => {
              if (mine !== epoch || !brain) return;
              for (const text of waitingTexts.splice(0)) {
                recordModelRequest();
                brain.sendText(text);
              }
            });
          }
          refresh();
        },
        reconnecting() {
          if (mine !== epoch) return;
          talkingId = "";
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
          speechEndedAt = speaking || pending ? null : performance.now();
          lastActivity = Date.now();
          talkingId = speaking ? (utteranceId ?? "") : "";
          if (speaking) {
            if (dictationEndedAt && Date.now() - dictationEndedAt < 1500) dictationEndedAt = 0;
            if (utteranceId) {
              if (runningId) over.add(utteranceId);
              // A call for these words can come before the words, and it is not the routine's.
              routineTurn = -1;
              // The server answers only after the results of its calls, so a long wait would hold the new request.
              cutWait();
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
            record("user_speech_detected");
            if (tts?.busy || player?.playing) hush();
          }
          // A local model may take three seconds to write down what was said.
          if (pending?.request.autoAt) schedule(pending, Math.max(pending.request.autoAt - Date.now(), 5000));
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
          // OpenAI's words for a command can come after its action began: "volta a página" must not stop itself.
          const late = Boolean(runningId && utteranceId && !over.has(utteranceId)) && !dictation.active();
          cutHands(text, late);
          if (!final && dictation.active() && !brainUsesCascadeReflex) {
            dictationPartial = text;
            if (STOP_DICTATION.test(text)) handleLocalReflex(text, true);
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
          if (final) handledConfirmation = false;
          if (pending && boundConfirmId === pending.request.id) {
            const item = pending;
            const said = bareNoPartial ? null : spokenAnswer(text, item.request.kind);
            const thanks = THANKS.test(plain(text));
            if (final) handledConfirmation = thanks || onlyAnswers(text, said);
            // Spoken cancellations fire immediately; spoken approvals always require a final transcript
            // bound to the confirmation that was already active when this utterance began.
            if (said === false || (said === true && final)) item.settle(said);
            else if (final && item.withdrawn) item.settle(null);
            else if (final && !thanks) {
              // Maybe a correction. From here on only a yes sends it.
              item.talkedOver = true;
              if (item.request.autoAt !== null) {
                if (item.timer) clearTimeout(item.timer);
                item.request = { ...item.request, autoAt: null, title: item.question };
                item.timer = setTimeout(() => item.settle(null), QUESTION_MS);
                set({ confirm: item.request });
              }
            }
          } else if (pending && !bareNoPartial && saidCancelOnly(text)) {
            pending.settle(false);
          } else if (pending && final && pending.withdrawn) {
            pending.settle(null);
          }
          // Still answering: the time to understand starts after the last word.
          if (!final && pending?.withdrawn) awaitAnswer(pending, 3500);
          if (!final && pending && pending.request.autoAt !== null && !pending.withdrawn) {
            schedule(pending, Math.max(pending.request.autoAt - Date.now(), 2600));
          }
          if (final) {
            steps = 0;
            if (!brainUsesCascadeReflex && !pending) {
              if ((late && wantsStop(text)) || !handleLocalReflex(text, true)) recordModelRequest();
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
          if (!mayTalk()) return;
          player?.enqueue(pcm, itemId);
          refresh();
        },
        speak(text) {
          if (mine !== epoch) return;
          awaitingUntil = 0;
          lastActivity = Date.now();
          if (mayTalk()) {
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
          hush();
          refresh();
        },
        toolCalls(calls) {
          if (mine !== epoch) return;
          awaitingUntil = 0;
          // A new call while a confirmation waits means the model moved on.
          if (pending?.withdrawn || pending?.talkedOver) pending.settle(false);
          if (calls.length > 0 && dictated()) {
            const detail = "Not executed: the user is dictating text into another app, not talking to you. Stay silent.";
            brain?.sendToolResults(calls.map(({ id, name }) => ({ id, name, output: { ok: false, detail } })));
            return;
          }
          if (calls.length > 0) {
            if (activeUserTurnId === routineTurn) {
              const detail = "Already handled: these words start one of the user's own routines. Do nothing and stay silent.";
              brain?.sendToolResults(calls.map(({ id, name }) => ({ id, name, output: { ok: true, detail } })));
              return;
            }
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
            item.request = { ...item.request, autoAt: null, title: item.question };
            set({ confirm: item.request });
            if (item.timer) clearTimeout(item.timer);
            item.timer = setTimeout(() => item.settle(null), 3500);
            return;
          }
          // Room noise also interrupts the model. A harmless action that already began runs to the end;
          // only a stop word or a correction cuts it.
          if (runningId && freshIds.includes(runningId)) cutWait();
        },
        turnEnd() {
          if (mine !== epoch) return;
          speechEndedAt = null;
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
      }, (active) => {
        if (mine === epoch) set({ aecActive: typeof active === "boolean" ? active : null });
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
    // While LowFly talks the microphone may be closed, and the key means the user wants to talk now.
    hush();
    if (!brain) void start();
    else if (ready && !working) void showScreen();
  });
  void on("ptt-up", () => {
    if (!pttActive) return;
    pttActive = false;
    set({ pttActive: false });
    if (ready) brain?.commitPtt?.();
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
        c.semanticEou ?? false,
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
      speechEndedAt = null;
      prefetched = null;
      ++scanTicket;
      lastActivity = Date.now();
      steps = 0;
      activeUserText = text;
      activeUserTurnId += 1;
      typedTurn = activeUserTurnId;
      loop.setGoal(text);
      loop.resetLastAction();
      ensureTurnEntry(text);
      if (pending) {
        const said = spokenAnswer(text, pending.request.kind);
        pending.settle(said === true);
        if (onlyAnswers(text, said)) return;
      }
      set({ userText: text, modelText: "" });
      // "não, espera" stops. "escreve que eu não vou" is a request.
      if (text.split(/\s+/).length < 5) cutHands(text);
      // The hands stop here. The model has to hear it too, or it goes on with the task.
      const stop = Boolean(brain && ready) && !dictation.active() && matchLocalCommand(text, config)?.kind === "cancel";
      if (handleLocalReflex(text) && !stop) return;
      if (brain && ready) {
        hush();
        // Speech reads the screen while the user talks. A typed click has to read it now.
        if (clickLabel(text) && !working) {
          awaitingUntil = Date.now() + 6000;
          refresh();
          const mine = epoch;
          const turn = activeUserTurnId;
          void scanForeground(mine).then(() => {
            if (mine !== epoch || turn !== typedTurn) return;
            if (!handleLocalReflex(text)) askModel(text);
          });
          return;
        }
      }
      askModel(text);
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
    runRoutine(id) {
      speechEndedAt = null;
      runRoutine(id);
    },
    dismissDictationDraft,
    retryDictationDraft,
    triggerSomPreview,
  };
  return engine;
}
