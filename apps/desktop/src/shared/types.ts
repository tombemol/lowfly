// Contracts shared by the engine, the three windows and the Rust shell.
// Rust mirrors these with serde(rename_all = "camelCase"). See ARCHITECTURE.md.

// ---------------------------------------------------------------- config

export const PROVIDERS = [
  "gemini",
  "openai",
  "xai",
  "anthropic",
  "openrouter",
  "groq",
  "ollama",
  "custom",
] as const;
export type ProviderId = (typeof PROVIDERS)[number];

export type Language = "pt-BR" | "en-US" | "es-ES";
export type Speed = "calm" | "balanced" | "fast";
/** never: just act. countdown: risky actions wait 3 s and go on. ask: risky actions need a yes. */
export type ConfirmPolicy = "never" | "countdown" | "ask";
export type HudPosition = "left" | "center" | "right";
export type VoiceReplies = "normal" | "short" | "off";
export type ResponseMode = "both" | "voice" | "text";
export type Personality = "parceiro" | "direto" | "zoeiro";
export type ThemeMode = "system" | "dark" | "light";
export type UiDensity = "comfortable" | "compact";
export type CaptureMode = "vad" | "ptt";
export type DictationStyle = "literal" | "message" | "email";

export interface VoiceRoutine {
  id: string;
  name: string;
  trigger: string;
  enabled: boolean;
  steps: Record<string, unknown>[];
}

export interface AppRule {
  process: string;
  confirmOverride?: ConfirmPolicy | null;
  disableHotkey?: boolean;
  preferDictation?: boolean;
  dictationStyle?: DictationStyle | null;
}

export interface AppConfig {
  version: 1;
  /** false until the user finished the first-run screen. */
  onboarded: boolean;
  provider: ProviderId;
  /** Chosen model per provider. Missing means the catalog default. */
  models: Partial<Record<ProviderId, string>>;
  voices: Partial<Record<ProviderId, string>>;
  /** Base URL override. Required for "custom", optional elsewhere. */
  endpoints: Partial<Record<ProviderId, string>>;
  /** Cascade only: who turns speech into text. "auto" picks whatever has a key. */
  stt: "auto" | "gemini" | "openai" | "groq" | "local";
  /** Cascade only: base URL of a local OpenAI-compatible Whisper server. */
  sttEndpoint: string;
  /** Cascade only: neural TTS voice id ("auto", "pt-BR-ThalitaMultilingualNeural", ..., or "windows"). */
  ttsVoice: string;
  language: Language;
  speed: Speed;
  confirm: ConfirmPolicy;
  voiceReplies: VoiceReplies;
  /** Output mode: "both" (voz + texto), "voice" (só voz, sem texto na tela), "text" (só texto na tela, sem voz). */
  responseMode: ResponseMode;
  personality: Personality;
  micDeviceId: string | null;
  hotkey: string;
  autostart: boolean;
  /** Start a session as soon as the app opens. */
  startOnLaunch: boolean;
  /** Free text appended to the system prompt, e.g. "meu navegador é o Opera". */
  instructions: string;
  captions: boolean;
  glow: boolean;
  /** Where the pill sits on the top edge of the screen. */
  hudPosition: HudPosition;
  /** Stop the session after this many minutes without speech or actions. 0 = never. */
  idleMinutes: number;
  /** Custom Obsidian Vault path; null uses %USERPROFILE%\Documents\LowFly Vault. */
  vaultPath: string | null;
  /** Allow LowFly to read and write persistent memories in the Obsidian Vault. */
  memoryEnabled: boolean;
  /** OpenAI authentication mode: paid API key or Sign in with ChatGPT (OAuth). */
  openaiAuth: "key" | "chatgpt";
  theme: ThemeMode;
  density: UiDensity;
  captureMode: CaptureMode;
  semanticEou: boolean;
  pttHotkey: string;
  vadThresholdDb: number;
  dictationHotkey: string;
  dictationStyle: DictationStyle;
  dictationPaste: boolean;
  paletteHotkey: string;
  ttsRate: number;
  routines: VoiceRoutine[];
  appRules: AppRule[];
  pinnedNotes: string[];
  mirrorReports: boolean;
  somOverlayPreview: boolean;
  localOnly: boolean;
  /** Remembered OpenAI model for ChatGPT OAuth sessions, separate from API-key models.openai. */
  openaiChatgptModel: string | null;
}

export const DEFAULT_CONFIG: AppConfig = {
  version: 1,
  onboarded: false,
  provider: "gemini",
  models: {},
  voices: {},
  endpoints: {},
  stt: "auto",
  sttEndpoint: "http://127.0.0.1:8080/v1",
  ttsVoice: "auto",
  language: "pt-BR",
  speed: "balanced",
  confirm: "countdown",
  voiceReplies: "short",
  responseMode: "both",
  personality: "parceiro",
  micDeviceId: null,
  hotkey: "Ctrl+Space",
  autostart: false,
  startOnLaunch: false,
  instructions: "",
  captions: true,
  glow: true,
  hudPosition: "center",
  idleMinutes: 10,
  vaultPath: null,
  memoryEnabled: true,
  openaiAuth: "key",
  theme: "system",
  density: "comfortable",
  captureMode: "vad",
  semanticEou: false,
  pttHotkey: "RightAlt",
  vadThresholdDb: -42,
  dictationHotkey: "Ctrl+Shift+Space",
  dictationStyle: "message",
  dictationPaste: true,
  paletteHotkey: "Ctrl+Shift+K",
  ttsRate: 6,
  routines: [],
  appRules: [],
  pinnedNotes: [],
  mirrorReports: true,
  somOverlayPreview: false,
  localOnly: false,
  openaiChatgptModel: null,
};

export type SecretStatus = Record<ProviderId, { present: boolean; hint: string }>;

export type ChatGptAuthState =
  | "disconnected"
  | "checking"
  | "connected"
  | "expired"
  | "reconnect_required"
  | "temporary_failure";

export interface ChatGptAuthStatus {
  signedIn: boolean;
  state?: ChatGptAuthState;
  message?: string | null;
  email: string | null;
  name: string | null;
  expiresAt: number | null;
}

export interface ClipboardResult {
  text: string;
  truncated: boolean;
}

export interface DictateResult {
  ok: boolean;
  inserted: boolean;
  focusedWindow: string | null;
  reason: string | null;
}

export interface GuardStatus {
  hooked: boolean;
  lastError: string | null;
}

export interface AppInfo {
  version: string;
  os: string;
  elevated: boolean;
  configPath: string;
  logPath: string;
  hotkeyError?: string | null;
}

export interface UpdateInfo {
  version: string;
  notes: string;
  releaseUrl: string;
  installerName: string;
  installerSize: number;
}

export interface UpdateCheck {
  currentVersion: string;
  update: UpdateInfo | null;
}

export interface TtsAudio {
  audioBase64: string;
  mime: "audio/mpeg" | "audio/pcm";
  sampleRate?: number;
}

export type TtsStreamEvent =
  | { type: "chunk"; seq: number; audioBase64: string; mime: string }
  | { type: "done" }
  | { type: "error"; message: string };

// ---------------------------------------------------------------- obsidian vault memory

export interface VaultStatus {
  path: string;
  exists: boolean;
  noteCount: number;
  isObsidianVault: boolean;
  isDefault: boolean;
  isBroadFolder?: boolean;
}

export interface VaultNote {
  title: string;
  relativePath: string;
  content: string;
  tags: string[];
  updatedAt: number;
  pinned: boolean;
}

export interface VaultHit {
  title: string;
  relativePath: string;
  snippet: string;
  tags: string[];
  score: number;
}

export interface VaultSaved {
  title: string;
  relativePath: string;
  updated: string;
}

export interface VaultRecentNote {
  title: string;
  relativePath: string;
  updatedAt: number;
}

export interface VaultSummary {
  profileExcerpt: string;
  recentNotes: VaultRecentNote[];
  /** Compact, capped text ready for the system prompt. */
  text: string;
}

// ---------------------------------------------------------------- post-session diagnostic reports

export type SessionEndReason =
  | "user_stop"
  | "idle_timeout"
  | "panic_stop"
  | "connection_failed"
  | "microphone_failed"
  | "reconfigured"
  | "app_exit";

export type DiagnosticEventKind =
  | "session_started"
  | "provider_ready"
  | "provider_failed"
  | "socket_closed"
  | "mic_opened"
  | "mic_failed"
  | "user_speech_detected"
  | "user_speech_final"
  | "model_turn_started"
  | "model_turn_ended"
  | "action_started"
  | "action_succeeded"
  | "action_unverified"
  | "action_failed"
  | "action_cancelled"
  | "confirmation_requested"
  | "confirmation_approved"
  | "confirmation_rejected"
  | "user_takeover"
  | "memory_recalled"
  | "memory_saved"
  | "voice_stt_final"
  | "voice_llm_first_token"
  | "voice_tts_first_audio"
  | "voice_first_played"
  | "voice_to_action"
  | "local_command"
  | "model_request"
  | "uia_prefetched"
  | "eou_committed"
  | "eou_inference"
  | "session_ended";

export interface DiagnosticEvent {
  /** Milliseconds since session start. */
  atMs: number;
  kind: DiagnosticEventKind;
  /** Allowlisted enum/tool name only. Never free-form user text. */
  code?: string;
  reasonCode?: string;
  source?: "uia" | "ocr" | "point" | "-";
  changed?: boolean;
  durationMs?: number;
}

export interface SessionReportTotals {
  turns: number;
  actions: number;
  actionFailures: number;
  actionCancellations: number;
  pointFallbacks: number;
  coordinateClicks?: number;
  unchangedActions: number;
  loopBlocked?: number;
  confirmations: number;
  confirmationRejections: number;
  takeovers: number;
  disconnects: number;
  memoryRecalls: number;
  memorySaves: number;
  inputTokens: number;
  outputTokens: number;
  estimatedUsd: number | null;
  droppedEvents: number;
  /** Requests finished on this computer without asking a model. */
  localCommands?: number;
  /** Local commands that could not be done here and went to the model instead. */
  localFallbacks?: number;
  modelRequests?: number;
}

export interface SessionReportInput {
  sessionId: string;
  startedAt: number;
  endedAt: number;
  endReason: SessionEndReason;
  appVersion: string;
  os: string;
  provider: ProviderId;
  model: string;
  totals: SessionReportTotals;
  events: DiagnosticEvent[];
}

export interface SessionReportSummary {
  id: string;
  startedAt: number;
  endedAt: number;
  endReason: SessionEndReason;
  provider: ProviderId;
  model: string;
  durationMs: number;
  actions: number;
  frictionCount: number;
  estimatedUsd: number | null;
  mdPath: string;
}

export interface SessionDiagnostic {
  code:
    | "connection_delay"
    | "provider_failure"
    | "microphone_failure"
    | "frequent_disconnects"
    | "slow_actions"
    | "point_fallback_rate"
    | "unchanged_actions"
    | "action_failure_rate"
    | "action_failure"
    | "action_unconfirmed"
    | "action_cancellations"
    | "repeated_user_takeover"
    | "confirmation_rejections"
    | "short_session";
  severity: "info" | "warning" | "error";
  count: number;
  message: string;
}

export interface SessionReport {
  schemaVersion: 1;
  summary: SessionReportSummary;
  totals: SessionReportTotals;
  diagnostics: SessionDiagnostic[];
  events: DiagnosticEvent[];
  markdown: string;
}

// ---------------------------------------------------------------- eyes

export interface ObserveOptions {
  /** Longest edge of the JPEG. Default 1280. */
  maxWidth?: number;
  /** 1..100, default 72. */
  quality?: number;
  /** Return jpeg = null when nothing visible changed since the last frame returned. */
  ifChanged?: boolean;
  /** Zoom into part of the monitor at native resolution, normalised 0..1000. */
  region?: { x: number; y: number; width: number; height: number };
  /** Draw a subtle 0..1000 coordinate grid on the image to improve spatial precision. */
  grid?: boolean;
  /** Draw numbered orange Set-of-Mark badges matching Frame.items. */
  som?: boolean;
  /** Monitor index to capture instead of the active/last monitor. */
  monitor?: number;
}

export interface Frame {
  jpeg: string | null;
  width: number;
  height: number;
  monitor: number;
  frameId?: number;
  changed: boolean;
  items?: ScreenItem[];
}

export interface UiaSnapshot {
  frameId: number;
  items: ScreenItem[];
}

export interface ScreenItem {
  /** 1-based badge id when returned by observe({ som: true }). */
  id?: number;
  name: string;
  role: string;
  /** Centre, normalised 0..1000 on the active monitor. */
  x: number;
  y: number;
  editable: boolean;
  value?: string | null;
}

export interface DesktopContext {
  foreground: { title: string; process: string } | null;
  windows: { title: string; process: string }[];
  monitor: { width: number; height: number; scale: number };
  monitorCount: number;
  browser: string | null;
  localTime: string;
}

// ---------------------------------------------------------------- hands

/** Points are normalised 0..1000 on the last frame. target is the visible label of the element. */
export interface Spot {
  target?: string;
  x?: number;
  y?: number;
  id?: number;
  frameId?: number;
  monitor?: number;
}

export type Action = (
  | ({ kind: "click"; button?: "left" | "right" | "middle"; count?: number } & Spot)
  | ({ kind: "hover" } & Spot)
  | ({ kind: "type"; text: string; clear?: boolean; submit?: boolean } & Spot)
  | { kind: "key"; keys: string; repeat?: number; browserOnly?: boolean }
  | ({ kind: "scroll"; direction: "up" | "down" | "left" | "right"; amount?: number } & Spot)
  | { kind: "drag"; from: Spot; to: Spot }
  | { kind: "open_app"; name: string }
  | { kind: "open_url"; url: string }
  | {
      kind: "window";
      action: "focus" | "close" | "minimize" | "maximize" | "restore" | "snap_left" | "snap_right";
      title?: string;
    }
  | {
      kind: "system";
      action:
        | "volume_set"
        | "volume_up"
        | "volume_down"
        | "mute"
        | "unmute"
        | "play"
        | "pause"
        | "play_pause"
        | "next_track"
        | "previous_track"
        | "lock"
        | "show_desktop"
        | "task_view";
      value?: number;
    }
  /** Point at something without clicking, with an optional note. */
  | ({ kind: "highlight"; note?: string; persist?: boolean } & Spot)
  | { kind: "wait"; ms: number }
) & {
  /** Set after the user (or the countdown) approved a risky action. */
  approved?: boolean;
  /** Binds approval to the exact risk, window/element identity, and normalized spot shown to the user. */
  approvedRisk?: {
    kind: "send" | "delete" | "pay" | "other";
    label: string;
    x?: number;
    y?: number;
    targetId?: string;
  };
  /** Key presses already completed before a mid-repeat confirmation retry. */
  skipRepeats?: number;
  /** Set when resuming a type+submit action after typing already succeeded. */
  skipTyping?: boolean;
};

export interface ActionVerification {
  dispatch: "sent" | "rejected" | "failed";
  visibleEffect: "changed" | "unchanged" | "unknown";
  postcondition: "met" | "not_met" | "unknown";
  evidence: Array<"uia" | "dom" | "focus" | "frame_diff" | "clipboard">;
  beforeFrameId?: string;
  afterFrameId?: string;
}

export interface ActResult {
  ok: boolean;
  finalFrame?: Frame;
  urlVerified?: boolean;
  /** Short plain-English outcome for the model. */
  detail: string;
  /** Optional typed reason code when an action fails or refuses fallback. */
  reasonCode?: string | null;
  /** What was really hit, normalised coordinates. */
  hit?: { name: string; role: string; source: "uia" | "ocr" | "point"; x: number; y: number } | null;
  /** Foreground window title after the action. */
  window?: string | null;
  /** Focused element after the action, e.g. `edit "Pesquisar"`. */
  focused?: string | null;
  /** Closest visible labels when the target was not found. */
  candidates?: string[];
  /** The hands waited because the user was using the mouse or keyboard. */
  yielded: boolean;
  /** The screen looks different from before the action. */
  changed: boolean;
  /** Nothing was done: this needs the user's approval first (send, delete, pay). */
  risk?: { kind: "send" | "delete" | "pay" | "other"; label: string; targetId?: string } | null;
  /** Key presses already injected before pausing on a confirmation mid-repeat. */
  completedRepeats?: number;
  completedStage?: string | null;
  evidence?: string[];
  ms: number;
}

export type OverlayEvent =
  /** The pointer is on its way. Logical px inside the overlay window. */
  | { kind: "target"; x: number; y: number; width: number; height: number; label: string; persist?: boolean; id?: string; step?: number }
  | { kind: "click"; x: number; y: number }
  | { kind: "scroll"; x: number; y: number; direction: "up" | "down" | "left" | "right"; amount?: number }
  | { kind: "type"; x: number; y: number; length: number }
  | { kind: "drag"; fromX: number; fromY: number; toX: number; toY: number }
  | { kind: "note"; x: number; y: number; text: string; persist?: boolean; id?: string; step?: number }
  | { kind: "som_preview"; items: ScreenItem[]; active: boolean }
  | { kind: "dismiss"; id?: string }
  | { kind: "phase"; phase: Phase }
  | { kind: "clear" };

// ---------------------------------------------------------------- network bridge

export type WsEvent =
  | { type: "open" }
  | { type: "message"; text: string }
  | { type: "closed"; code: number; reason: string }
  | { type: "error"; message: string; status?: number | null };

export interface HttpRequest {
  url: string;
  method?: "GET" | "POST" | "DELETE";
  headers?: Record<string, string>;
  body?: string;
  /** Raw body, used for multipart uploads. Wins over body. */
  bodyBase64?: string;
  timeoutMs?: number;
}

export interface HttpResponse {
  status: number;
  headers: Record<string, string>;
  body: string;
}

export type HttpChunk =
  | { type: "head"; status: number }
  | { type: "chunk"; text: string }
  | { type: "end" }
  | { type: "error"; message: string };

// ---------------------------------------------------------------- engine

export type Phase =
  | "off"
  | "connecting"
  | "listening"
  | "thinking"
  | "speaking"
  | "acting"
  /** The user is using the mouse or keyboard; the hands wait and resume alone. */
  | "yielding"
  | "confirming"
  | "error";

export interface ConfirmRequest {
  id: string;
  kind: "send" | "delete" | "pay" | "other";
  /** e.g. `Enviar mensagem no WhatsApp` */
  title: string;
  detail: string;
  /** Countdown policy: goes on by itself at this Date.now() value. null = needs a yes. */
  autoAt: number | null;
  /** Total countdown length in ms, for the progress ring. */
  totalMs: number;
}

export interface EngineError {
  message: string;
  /** Button to offer next to the message. */
  fix: "settings" | "retry" | "microphone" | null;
}

export interface SessionTurnAction {
  label: string;
  status: "pending" | "ok" | "unchanged" | "unverified" | "failed" | "cancelled";
  detail?: string;
  evidence?: string[];
}

export interface SessionTurnEntry {
  id: string;
  atMs: number;
  userText: string;
  actions: SessionTurnAction[];
  modelText: string;
}

export interface EngineSnapshot {
  phase: Phase;
  provider: ProviderId;
  providerName: string;
  model: string;
  muted: boolean;
  /** HUD text box is open. */
  typing: boolean;
  userText: string;
  modelText: string;
  /** What the hands are doing, in the user's language: "Clicando em Biblioteca". */
  action: string | null;
  /** Active persistent guide note on overlay ("Mostrar sem clicar"). */
  guideActive?: boolean;
  /** Explicit interaction mode hint shown on HUD. */
  overlayMode?: "act" | "show";
  /** In-memory session turn log for "Ouvi -> Vou fazer -> Fiz/Falhou" (cleared on new session). */
  history?: SessionTurnEntry[];
  confirm: ConfirmRequest | null;
  error: EngineError | null;
  usage: { inputTokens: number; outputTokens: number; usd: number | null; startedAt: number | null };
  /** Most recently saved post-session diagnostic report (shown briefly on HUD after stop). */
  lastReport?: SessionReportSummary | null;
  reportError?: string | null;
  dictating?: boolean;
  pttActive?: boolean;
  dictationDraft?: string | null;
  reconnecting?: boolean;
  activeProfile?: string | null;
  lastActionMs?: number | null;
  guardError?: string | null;
  aecActive?: boolean | null;
}

/** What the HUD renders and calls. Works with useSyncExternalStore. */
export interface Engine {
  getSnapshot(): EngineSnapshot;
  subscribe(listener: () => void): () => void;
  /** Live audio levels 0..1, read once per animation frame. */
  readonly levels: { mic: number; out: number };
  start(): Promise<void>;
  stop(): void;
  toggle(): void;
  setMuted(muted: boolean): void;
  setTyping(open: boolean): void;
  sendText(text: string): void;
  answerConfirm(id: string, ok: boolean): void;
  dismissGuide?(): void;
  clearHistory?(): void;
  startDictation?(): void;
  stopDictation?(): void;
  runRoutine?(id: string): void;
  dismissDictationDraft?(): void;
  retryDictationDraft?(): Promise<void>;
  triggerSomPreview?(on: boolean): Promise<void>;
}

// ---------------------------------------------------------------- brains (one per wire protocol)

export interface ToolCall {
  id: string;
  name: string;
  args: Record<string, unknown>;
}

export interface ToolResult {
  id: string;
  name: string;
  /** Small JSON object the model reads. */
  output: Record<string, unknown>;
  /** Screen after the action, JPEG base64. Brains that cannot attach it use the last sendFrame instead. */
  image?: string;
  /** true when `image` is a full-screen frame (including full-screen `look`/`som`) rather than a zoomed crop. */
  fullFrame?: boolean;
}

export interface ToolSpec {
  name: string;
  description: string;
  /** Plain JSON Schema: type object, properties, required. */
  parameters: Record<string, unknown>;
}

export interface Usage {
  inputTokens: number;
  outputTokens: number;
  /** Estimated cost of this turn, null when the price is unknown. */
  usd: number | null;
}

export interface BrainEvents {
  /** The session is configured and accepts audio. */
  ready(): void;
  /** User speech began (server or local voice detection). */
  userSpeaking(on: boolean, utteranceId?: string): void;
  userText(text: string, final: boolean, utteranceId?: string): void;
  modelText(text: string, final: boolean): void;
  /** 24 kHz mono PCM16 to play. */
  audio(pcm: Int16Array, itemId?: string): void;
  /** Local speech synthesis (cascade): speak this instead of audio(). */
  speak?(text: string): void;
  /** The connection dropped and is reconnecting transparently. */
  reconnecting?(): void;
  /** The connection resumed after a transient drop. */
  resumed?(): void;
  /** The user barged in: drop queued playback now. */
  interrupted(): void;
  toolCalls(calls: ToolCall[]): void;
  toolCancelled(ids: string[]): void;
  turnEnd(): void;
  usage(usage: Usage): void;
  /** Terminal. message is ready to show in pt-BR. retryable: reconnecting may help. */
  failed(message: string, info: { retryable: boolean; fix: EngineError["fix"]; detail?: string }): void;
}

export interface BrainOptions {
  model: string;
  voice: string | null;
  endpoint: string | null;
  language: Language;
  systemPrompt: string;
  tools: ToolSpec[];
  events: BrainEvents;
  /** Opens a socket through Rust (or natively in tests). "{{key:gemini}}" is filled in there. */
  net: Net;
  config: AppConfig;
  /** Optional vocabulary hints (open app names, etc.) to sharpen Cascade STT recognition. */
  sttHints?: string[];
  onSpeechOnset?: () => void;
  canLocalReflex?: (text: string) => boolean;
  canClassifyEou?: () => boolean;
  onEouCommitted?: (silenceMs: number, inferenceMs?: number) => void;
  eouClassifier?: (pcm: Int16Array) => Promise<{ complete: boolean; probability: number; ms: number } | null>;
  /** Returns actually rendered milliseconds for an OpenAI Realtime audio item (from AudioContext cursor). */
  playedMs?: (itemId: string) => number | null;
  /** Reports voice pipeline stage durations for p50/p95 telemetry (no transcript or PCM). */
  onVoiceMetric?: (kind: "voice_stt_final" | "voice_llm_first_token" | "voice_tts_first_audio" | "voice_first_played", durationMs: number, code?: string) => void;
  onDisconnect?: (reason: "planned_renewal" | "go_away" | "socket_closed" | "error") => void;
}

export interface Brain {
  /** Sample rate the microphone must deliver, mono PCM16. */
  readonly inputRate: 16000 | 24000;
  /** true: ToolResult.image is attached to the result. Otherwise it arrives through sendFrame first. */
  readonly attachesImages?: boolean;
  /** true: speech_started/delta/completed carry per-utterance IDs bound to confirmations. */
  readonly usesUtteranceIds?: boolean;
  connect(): Promise<void>;
  sendAudio(pcm: Int16Array): void;
  /** Latest screen, JPEG base64. The brain keeps only what it needs. */
  sendFrame(jpeg: string): void;
  sendText(text: string): void;
  /** The frame showing the result was already sent through sendFrame. */
  sendToolResults(results: ToolResult[]): void;
  /** Stop the current answer. */
  interrupt(): void;
  /** Live update for response output mode without dropping session history. */
  setResponseMode?(mode: ResponseMode): void;
  /** Finalizes the buffered push-to-talk audio turn when the key is released. */
  commitPtt?(): void;
  /** Only the current Cascade session. No screenshots, tool arguments or saved memory. */
  recallSessionHistory?(query: string): ReadonlyArray<{ text: string; role: string; step: number; toolNames: string[] }>;
  close(): void;
}

export interface SocketHandle {
  send(text: string): void;
  close(): void;
}

export interface Net {
  socket(
    url: string,
    init: { headers?: Record<string, string>; protocols?: string[] },
    onEvent: (event: WsEvent) => void,
  ): Promise<SocketHandle>;
  request(req: HttpRequest): Promise<HttpResponse>;
  stream(req: HttpRequest, onChunk: (chunk: HttpChunk) => void): Promise<{ cancel(): void }>;
}
