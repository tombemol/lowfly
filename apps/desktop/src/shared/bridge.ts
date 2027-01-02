// Typed access to the Rust shell. Every window talks to Rust through this file only.
import { Channel, invoke } from "@tauri-apps/api/core";
import { emit, listen, type UnlistenFn } from "@tauri-apps/api/event";
import type {
  Action,
  ActResult,
  AppConfig,
  AppInfo,
  ChatGptAuthStatus,
  ClipboardResult,
  DesktopContext,
  DictateResult,
  Frame,
  GuardStatus,
  HttpChunk,
  HttpRequest,
  HttpResponse,
  Net,
  ObserveOptions,
  OverlayEvent,
  Phase,
  ProviderId,
  ScreenItem,
  SecretStatus,
  SessionReport,
  SessionReportInput,
  SessionReportSummary,
  ThemeMode,
  TtsAudio,
  TtsStreamEvent,
  UpdateCheck,
  UiaSnapshot,
  VaultHit,
  VaultNote,
  VaultSaved,
  VaultStatus,
  VaultSummary,
  WsEvent,
} from "./types.ts";

export const inTauri = "__TAURI_INTERNALS__" in globalThis;

export const shell = {
  configGet: () => invoke<AppConfig>("config_get"),
  configSet: (patch: Partial<AppConfig>) => invoke<AppConfig>("config_set", { patch }),
  secretSet: (provider: ProviderId, key: string) => invoke<void>("secret_set", { provider, key }),
  secretDelete: (provider: ProviderId) => invoke<void>("secret_delete", { provider }),
  secretStatus: () => invoke<SecretStatus>("secret_status"),
  chatgptAuthStatus: () => invoke<ChatGptAuthStatus>("chatgpt_auth_status"),
  chatgptSignIn: () => invoke<ChatGptAuthStatus>("chatgpt_sign_in"),
  chatgptSignOut: () => invoke<void>("chatgpt_sign_out"),
  vaultInit: () => invoke<VaultStatus>("vault_init"),
  vaultStatus: () => invoke<VaultStatus>("vault_status"),
  vaultPickFolder: () => invoke<VaultStatus | null>("vault_pick_folder"),
  vaultOpen: (openObsidian = false) => invoke<void>("vault_open", { openObsidian }),
  vaultRecall: (query: string, limit = 8) => invoke<VaultHit[]>("vault_recall", { query, limit }),
  vaultRemember: (title: string, content: string, tags?: string[], folder?: string) =>
    invoke<VaultSaved>("vault_remember", { title, content, tags: tags ?? null, folder: folder ?? null }),
  vaultSummary: () => invoke<VaultSummary>("vault_summary"),
  vaultRead: (relativePath: string) => invoke<VaultNote>("vault_read", { relativePath }),
  vaultUpdate: (relativePath: string, title: string, content: string, tags?: string[]) =>
    invoke<VaultSaved>("vault_update", { relativePath, title, content, tags: tags ?? null }),
  vaultDelete: (relativePath: string) => invoke<void>("vault_delete", { relativePath }),
  vaultPin: (relativePath: string, pinned: boolean) => invoke<AppConfig>("vault_pin", { relativePath, pinned }),
  vaultUseDefault: () => invoke<VaultStatus>("vault_use_default"),
  reportSave: (input: SessionReportInput) => invoke<SessionReportSummary>("report_save", { input }),
  reportList: (limit = 50) => invoke<SessionReportSummary[]>("report_list", { limit }),
  reportRead: (id: string) => invoke<SessionReport>("report_read", { id }),
  openReportsDir: () => invoke<void>("open_reports_dir"),
  ttsEdgeSpeak: (text: string, voice: string, language: string, rate?: string) =>
    invoke<TtsAudio>("tts_edge_speak", { text, voice, language, rate: rate ?? null }),
  ttsEdgeStream: (
    streamId: string,
    text: string,
    voice: string,
    language: string,
    rate: string | undefined,
    onEvent: (event: TtsStreamEvent) => void,
  ) => {
    const channel = new Channel<TtsStreamEvent>();
    channel.onmessage = onEvent;
    return invoke<void>("tts_edge_stream", {
      streamId,
      text,
      voice,
      language,
      rate: rate ?? null,
      onEvent: channel,
    });
  },
  ttsEdgeCancel: (streamId: string) => invoke<void>("tts_edge_cancel", { streamId }),
  clipboardRead: (maxChars = 4000) => invoke<ClipboardResult>("clipboard_read", { maxChars }),
  clipboardWrite: (text: string) => invoke<void>("clipboard_write", { text }),
  dictateInsert: (text: string, paste: boolean, expectedHwnd: number | null) =>
    invoke<DictateResult>("dictate_insert", { text, paste, expectedHwnd }),
  foregroundHwnd: () => invoke<number>("foreground_hwnd"),
  observe: (opts: ObserveOptions = {}) => invoke<Frame>("observe", { opts }),
  snapshotUia: () => invoke<UiaSnapshot>("snapshot_uia", { maxItems: 80 }),
  prepareEou: () => invoke<boolean>("prepare_eou"),
  classifyEou: (pcm: Int16Array) => {
    const tail = pcm.subarray(-8 * 16_000);
    return invoke<{ complete: boolean; probability: number; ms: number } | null>(
      "classify_eou", new Uint8Array(tail.buffer, tail.byteOffset, tail.byteLength),
    );
  },
  actAndObserve: (action: Action, opts: Pick<ObserveOptions, "maxWidth" | "quality">) =>
    invoke<ActResult>("act_and_observe", {
      action: { ...action, includeFrame: true, frameMaxWidth: opts.maxWidth, frameQuality: opts.quality },
    }),
  act: (action: Action) => invoke<ActResult>("act", { action }),
  actCancel: () => invoke<void>("act_cancel"),
  readScreen: (maxItems = 80) => invoke<ScreenItem[]>("read_screen", { maxItems }),
  desktopContext: () => invoke<DesktopContext>("desktop_context"),
  engineState: (phase: Phase, label: string) => invoke<void>("engine_state", { phase, label }),
  hudResize: (width: number, height: number) => invoke<void>("hud_resize", { width, height }),
  hudTyping: (on: boolean) => invoke<void>("hud_typing", { on }),
  openSettings: (tab?: string) => invoke<void>("open_settings", { tab: tab ?? null }),
  windowSetTheme: (theme: ThemeMode) => invoke<void>("window_set_theme", { theme }),
  guardStatus: () => invoke<GuardStatus>("guard_status"),
  quit: () => invoke<void>("quit_app"),
  appInfo: () => invoke<AppInfo>("app_info"),
  updateCheck: (manual = false) => invoke<UpdateCheck>("check_for_update", { manual }),
  updateDismiss: (version: string) => invoke<void>("dismiss_update", { version }),
  updateInstall: (version: string) => invoke<void>("install_update", { version }),
  openExternal: (url: string) => invoke<void>("open_external", { url }),
  log: (level: "info" | "warn" | "error", message: string) =>
    inTauri ? invoke<void>("log_line", { level, message }).catch(() => {}) : Promise.resolve(),
};

export interface ShellEvents {
  "hotkey-toggle": null;
  "ptt-down": null;
  "ptt-up": null;
  "dictation-toggle": null;
  "palette-toggle": null;
  "hotkey-error": string | null;
  "app-exit": null;
  "panic-stop": null;
  /** Esc once, pressed in any window. */
  escape: null;
  takeover: { active: boolean };
  "config-changed": AppConfig;
  "secrets-changed": SecretStatus;
  "chatgpt-auth-changed": ChatGptAuthStatus;
  "settings-tab": string;
  overlay: OverlayEvent;
}

export function on<K extends keyof ShellEvents>(
  name: K,
  handler: (payload: ShellEvents[K]) => void,
): Promise<UnlistenFn> {
  if (!inTauri) return Promise.resolve(() => {});
  return listen<ShellEvents[K]>(name, (event) => handler(event.payload));
}

export const sendOverlay = (event: OverlayEvent) => emit("overlay", event);

/** Sockets and HTTP go through Rust: custom headers, no CORS, and keys never reach the page. */
export const net: Net = {
  async socket(url, init, onEvent) {
    const channel = new Channel<WsEvent>();
    let closed = false;
    channel.onmessage = (event) => {
      if (event.type === "closed" || event.type === "error") closed = true;
      onEvent(event);
    };
    const id = await invoke<number>("ws_open", {
      url,
      headers: init.headers ?? {},
      protocols: init.protocols ?? [],
      onEvent: channel,
    });
    return {
      send: (text) => {
        void invoke<void>("ws_send", { id, text }).catch((error: unknown) => {
          if (closed) return;
          closed = true;
          const message = error instanceof Error ? error.message : String(error);
          void shell.log("warn", `ws_send failed: ${message}`);
          onEvent({ type: "error", message, status: null });
        });
      },
      close: () => {
        closed = true;
        void invoke("ws_close", { id }).catch(() => {});
      },
    };
  },
  request: (req: HttpRequest) => invoke<HttpResponse>("http_request", { req }),
  async stream(req, onChunk) {
    const channel = new Channel<HttpChunk>();
    channel.onmessage = onChunk;
    const id = await invoke<number>("http_stream", { req, onChunk: channel });
    return { cancel: () => void invoke("http_cancel", { id }).catch(() => {}) };
  },
};
