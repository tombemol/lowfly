// Settings state: config, saved keys, live key checks, Vault memory, reports and toasts. Every change is applied at once.
import { useSyncExternalStore } from "react";
import { activeModel, CATALOG, type ModelInfo } from "../providers/catalog.ts";
import { checkProvider, probeActiveModel, type CheckResult } from "../providers/check.ts";
import { inTauri, net, on, shell } from "../shared/bridge.ts";
import { applyTheme } from "../shared/theme.ts";
import type { ToastItem } from "../shared/ToastStack.tsx";
import {
  PROVIDERS,
  type AppConfig,
  type AppInfo,
  type ChatGptAuthStatus,
  type GuardStatus,
  type ProviderId,
  type SecretStatus,
  type SessionReport,
  type SessionReportSummary,
  type ThemeMode,
  type VaultHit,
  type VaultNote,
  type VaultSaved,
  type VaultStatus,
  type VaultSummary,
} from "../shared/types.ts";

export type Info = AppInfo & { hotkeyError?: string | null };

export interface Backend {
  configGet(): Promise<AppConfig>;
  configSet(patch: Partial<AppConfig>): Promise<AppConfig>;
  secretSet(provider: ProviderId, key: string): Promise<void>;
  secretDelete(provider: ProviderId): Promise<void>;
  secretStatus(): Promise<SecretStatus>;
  appInfo(): Promise<Info>;
  openExternal(url: string): Promise<void>;
  check(provider: ProviderId, config: AppConfig): Promise<CheckResult>;
  chatgptAuthStatus(): Promise<ChatGptAuthStatus>;
  chatgptSignIn(): Promise<ChatGptAuthStatus>;
  chatgptSignOut(): Promise<void>;
  guardStatus(): Promise<GuardStatus | null>;
  vaultInit(): Promise<VaultStatus>;
  vaultStatus(): Promise<VaultStatus>;
  vaultPickFolder(): Promise<VaultStatus | null>;
  vaultOpen(openObsidian?: boolean): Promise<void>;
  vaultUseDefault(): Promise<VaultStatus>;
  vaultSummary(): Promise<VaultSummary>;
  vaultRecall(query: string, limit?: number): Promise<VaultHit[]>;
  vaultRead(relativePath: string): Promise<VaultNote>;
  vaultRemember(title: string, content: string, tags?: string[], folder?: string): Promise<VaultSaved>;
  vaultUpdate(relativePath: string, title: string, content: string, tags?: string[]): Promise<VaultSaved>;
  vaultDelete(relativePath: string): Promise<void>;
  vaultPin(relativePath: string, pinned: boolean): Promise<AppConfig>;
  reportList(limit?: number): Promise<SessionReportSummary[]>;
  reportRead(id: string): Promise<SessionReport>;
  openReportsDir(): Promise<void>;
}

export type Check =
  | { status: "testing" }
  | { status: "ok"; message: string; models: ModelInfo[]; activeListed?: boolean }
  | { status: "fail"; message: string };

export interface ModelProbe {
  status: "idle" | "testing" | "ok" | "fail";
  message: string;
  modelId: string;
  ms?: number;
}

export const modelProbeKey = (provider: ProviderId, modelId: string) => `${provider}:${modelId}`;

export interface State {
  config: AppConfig | null;
  secrets: SecretStatus | null;
  info: Info | null;
  guard: GuardStatus | null;
  checks: Partial<Record<ProviderId, Check>>;
  /** The app data could not be read at all. */
  loadError: string | null;
  /** The last change was not saved. */
  saveError: string | null;
  toasts: ToastItem[];
  chatgptAuth: ChatGptAuthStatus;
  vault: VaultStatus | null;
  vaultNotes: VaultSummary | null;
  reports: SessionReportSummary[];
  signingInChatGpt: boolean;
  report: SessionReport | null;
  /** Keyed by `${provider}:${modelId}` so switching models never leaks stale probes. */
  modelProbes: Partial<Record<string, ModelProbe>>;
  vaultSearchStatus: "idle" | "loading" | "results" | "empty" | "error";
  vaultSearchError: string | null;
}

const signedOut: ChatGptAuthStatus = {
  signedIn: false,
  state: "disconnected",
  message: null,
  email: null,
  name: null,
  expiresAt: null,
};

let state: State = {
  config: null,
  secrets: null,
  info: null,
  guard: null,
  checks: {},
  loadError: null,
  saveError: null,
  toasts: [],
  chatgptAuth: signedOut,
  vault: null,
  vaultNotes: null,
  reports: [],
  signingInChatGpt: false,
  report: null,
  modelProbes: {},
  vaultSearchStatus: "idle",
  vaultSearchError: null,
};

const listeners = new Set<() => void>();
let backend: Backend | null = null;
const modelProbeRuns = new Map<string, number>();
let probeEpoch = 0;
let vaultSearchRun = 0;
let toastSeq = 0;
const toastTimers = new Map<string, number>();
const reportCache = new Map<string, SessionReport>();

function set(patch: Partial<State>) {
  state = { ...state, ...patch };
  for (const listener of listeners) listener();
}

export const getState = () => state;

export function useStore(): State {
  return useSyncExternalStore((listener) => {
    listeners.add(listener);
    return () => listeners.delete(listener);
  }, getState);
}

const DEFAULT_OLLAMA_ENDPOINT = "http://127.0.0.1:11434";
const LOCAL_ONLY_BLOCKED_MESSAGE =
  "Modo Somente local ativo: escolha o Ollama ou um servidor loopback (localhost / 127.0.0.0/8 / [::1]) para conectar.";

function isLoopbackEndpoint(raw: string | undefined): boolean {
  if (!raw?.trim()) return false;
  try {
    const parsed = new URL(raw.trim());
    if (parsed.protocol !== "http:" && parsed.protocol !== "https:") return false;
    const host = parsed.hostname.toLowerCase().replace(/^\[|\]$/g, "");
    if (host === "localhost" || host.endsWith(".localhost") || host === "::1" || host === "0:0:0:0:0:0:0:1") {
      return true;
    }
    return /^127\.(?:25[0-5]|2[0-4]\d|1?\d?\d)\.(?:25[0-5]|2[0-4]\d|1?\d?\d)\.(?:25[0-5]|2[0-4]\d|1?\d?\d)$/.test(host);
  } catch {
    return false;
  }
}

function isLocalProviderAllowed(id: ProviderId, config: AppConfig): boolean {
  if (id === "openai" && config.openaiAuth === "chatgpt") return false;
  if (id === "ollama") {
    return isLoopbackEndpoint(config.endpoints.ollama?.trim() || DEFAULT_OLLAMA_ENDPOINT);
  }
  return isLoopbackEndpoint(config.endpoints[id]?.trim() || CATALOG[id].endpoint);
}

const text = (error: unknown) => (error instanceof Error ? error.message : String(error));

function urlThemeOverride(): ThemeMode | null {
  const param = new URLSearchParams(globalThis.location?.search ?? "").get("theme");
  return param === "dark" || param === "light" || param === "system" ? param : null;
}

function readHighContrast(): boolean {
  try {
    return globalThis.localStorage?.getItem("lowfly-contrast") === "high";
  } catch {
    return false;
  }
}

function applyConfigTheme(config: AppConfig, useUrlOverride = false) {
  const theme = useUrlOverride ? (urlThemeOverride() ?? config.theme) : config.theme;
  applyTheme(theme, config.density, readHighContrast());
}

export function pushToast(tone: ToastItem["tone"], message: string, action?: ToastItem["action"]): void {
  const id = `toast-${++toastSeq}`;
  const item: ToastItem = { id, tone, message, ...(action ? { action } : {}) };
  const next = [...state.toasts.slice(-4), item];
  set({ toasts: next });
  if (tone !== "error") {
    const ms = tone === "warn" ? 6000 : 4200;
    const timer = window.setTimeout(() => dismissToast(id), ms);
    toastTimers.set(id, timer);
  }
}

export function dismissToast(id: string): void {
  const timer = toastTimers.get(id);
  if (timer !== undefined) {
    window.clearTimeout(timer);
    toastTimers.delete(id);
  }
  if (!state.toasts.some((t) => t.id === id)) return;
  set({ toasts: state.toasts.filter((t) => t.id !== id) });
}

function reportError(message: string) {
  set({ saveError: message });
  pushToast("error", message);
}

function clearProbes() {
  probeEpoch++;
  modelProbeRuns.clear();
  set({ modelProbes: {} });
}

let listening = false;
let themeOverrideActive = urlThemeOverride() !== null;

function createTauriBackend(): Backend {
  return {
    configGet: shell.configGet,
    configSet: shell.configSet,
    secretSet: shell.secretSet,
    secretDelete: shell.secretDelete,
    secretStatus: shell.secretStatus,
    appInfo: shell.appInfo,
    openExternal: shell.openExternal,
    check: (provider, config) => checkProvider(net, provider, config),
    chatgptAuthStatus: shell.chatgptAuthStatus,
    chatgptSignIn: shell.chatgptSignIn,
    chatgptSignOut: shell.chatgptSignOut,
    guardStatus: () => shell.guardStatus().catch(() => null),
    vaultInit: shell.vaultInit,
    vaultStatus: shell.vaultStatus,
    vaultPickFolder: shell.vaultPickFolder,
    vaultOpen: (openObsidian = false) => shell.vaultOpen(openObsidian),
    vaultUseDefault: shell.vaultUseDefault,
    vaultSummary: shell.vaultSummary,
    vaultRecall: (query, limit = 8) => shell.vaultRecall(query, limit),
    vaultRead: shell.vaultRead,
    vaultRemember: shell.vaultRemember,
    vaultUpdate: shell.vaultUpdate,
    vaultDelete: shell.vaultDelete,
    vaultPin: shell.vaultPin,
    reportList: (limit = 50) => shell.reportList(limit),
    reportRead: shell.reportRead,
    openReportsDir: shell.openReportsDir,
  };
}

export async function load() {
  set({ loadError: null });
  try {
    backend = inTauri ? createTauriBackend() : (await import("./mock.ts")).mock;
    if (!listening) {
      listening = true;
      void on("config-changed", (config) => {
        // Our own queued changes are newer than what this event carries.
        if (pending === 0) {
          set({ config });
          applyConfigTheme(config, false);
        }
      });
      void on("secrets-changed", () => {
        clearProbes();
        void refreshSecrets();
      });
      void on("chatgpt-auth-changed", (chatgptAuth) => set({ chatgptAuth }));
      // The network is back: a failed test may pass now.
      window.addEventListener("online", () => {
        const cfg = state.config;
        const id = cfg?.provider;
        if (!cfg || !id || !isReady(id) || state.checks[id]?.status !== "fail") return;
        if (cfg.localOnly && !isLocalProviderAllowed(id, cfg)) return;
        void test(id);
      });
    }
    const activeBackend = backend;
    const [config, secrets, info, chatgptAuth, vault, vaultNotes, reports, guard] = await Promise.all([
      activeBackend.configGet(),
      activeBackend.secretStatus(),
      activeBackend.appInfo().catch(() => null),
      activeBackend.chatgptAuthStatus().catch(() => signedOut),
      activeBackend.vaultInit().catch(() => activeBackend.vaultStatus().catch(() => null)),
      activeBackend.vaultSummary().catch(() => null),
      activeBackend.reportList().catch(() => []),
      activeBackend.guardStatus().catch(() => null),
    ]);
    reportCache.clear();
    applyConfigTheme(config, themeOverrideActive);
    themeOverrideActive = false;
    set({ config, secrets, info, chatgptAuth, vault, vaultNotes, reports, guard });
    if (isReady(config.provider) && !(config.provider === "openai" && config.openaiAuth === "chatgpt" && chatgptAuth.signedIn)) {
      if (config.localOnly && !isLocalProviderAllowed(config.provider, config)) {
        setCheck(config.provider, { status: "fail", message: LOCAL_ONLY_BLOCKED_MESSAGE });
      } else {
        void test(config.provider);
      }
    }
  } catch (error) {
    set({ loadError: text(error) });
  }
}

async function refreshSecrets() {
  if (!backend) return;
  try {
    set({ secrets: await backend.secretStatus() });
  } catch (error) {
    reportError(text(error));
  }
}

export async function refreshInfo() {
  if (!backend) return;
  try {
    const [info, guard] = await Promise.all([
      backend.appInfo(),
      backend.guardStatus().catch(() => null),
    ]);
    set({ info, guard });
  } catch {
    // The version, hotkey state and guard status are informative only.
  }
}

let pending = 0;
const pendingKeys = new Map<keyof AppConfig, number>();
let queue: Promise<unknown> = Promise.resolve();

/** Shows the change at once, saves it in order and rolls back only failed keys on error. */
export function update(patch: Partial<AppConfig>): Promise<boolean> {
  if (!state.config || !backend) return Promise.resolve(false);
  const activeBackend = backend;
  const keys = Object.keys(patch) as (keyof AppConfig)[];
  const previous: Partial<AppConfig> = {};
  for (const key of keys) {
    (previous as Record<string, unknown>)[key] = state.config[key];
    pendingKeys.set(key, (pendingKeys.get(key) ?? 0) + 1);
  }
  const invalidateProbes =
    patch.openaiAuth !== undefined ||
    patch.endpoints !== undefined;
  if (invalidateProbes) clearProbes();
  let nextChecks = state.checks;
  if (patch.endpoints !== undefined) {
    const prevEndpoints = state.config.endpoints;
    const nextEndpoints = patch.endpoints;
    for (const id of PROVIDERS) {
      const prevUrl = prevEndpoints[id]?.trim() ?? "";
      const nextUrl = nextEndpoints[id]?.trim() ?? "";
      if (prevUrl !== nextUrl) {
        runs[id] = (runs[id] ?? 0) + 1;
        if (nextChecks === state.checks) nextChecks = { ...state.checks };
        delete nextChecks[id];
      }
    }
  }
  const nextConfig = { ...state.config, ...patch };
  set({
    config: nextConfig,
    saveError: null,
    ...(nextChecks !== state.checks ? { checks: nextChecks } : {}),
  });
  if (patch.theme !== undefined || patch.density !== undefined) {
    applyConfigTheme(nextConfig, false);
  }
  pending++;
  const job = queue.then(async () => {
    try {
      const saved = await activeBackend.configSet(patch);
      pending--;
      for (const key of keys) {
        const count = (pendingKeys.get(key) ?? 1) - 1;
        if (count <= 0) pendingKeys.delete(key);
        else pendingKeys.set(key, count);
      }
      if (pending === 0) {
        set({ config: saved });
        applyConfigTheme(saved, false);
      } else if (state.config) {
        const reconciled: Partial<AppConfig> = {};
        for (const key of keys) {
          if (!pendingKeys.has(key)) {
            (reconciled as Record<string, unknown>)[key] = saved[key];
          }
        }
        if (Object.keys(reconciled).length > 0) {
          const merged = { ...state.config, ...reconciled };
          set({ config: merged });
          if (reconciled.theme !== undefined || reconciled.density !== undefined) {
            applyConfigTheme(merged, false);
          }
        }
      }
      return true;
    } catch (error) {
      pending--;
      for (const key of keys) {
        const count = (pendingKeys.get(key) ?? 1) - 1;
        if (count <= 0) pendingKeys.delete(key);
        else pendingKeys.set(key, count);
      }
      const stored = await activeBackend.configGet().catch(() => null);
      if (state.config) {
        const rollback: Partial<AppConfig> = {};
        for (const key of keys) {
          if (!pendingKeys.has(key)) {
            (rollback as Record<string, unknown>)[key] = stored ? stored[key] : previous[key];
          }
        }
        const merged = { ...state.config, ...rollback };
        set({ config: merged });
        if (rollback.theme !== undefined || rollback.density !== undefined) {
          applyConfigTheme(merged, false);
        }
      }
      reportError(`A mudança não foi salva. ${text(error)}`);
      return false;
    }
  });
  queue = job;
  return job;
}

export const dismissSaveError = () => set({ saveError: null });

/** Has a key, or does not need one. */
export function isReady(id: ProviderId): boolean {
  if (id === "custom" && !state.config?.endpoints.custom) return false;
  if (id === "openai" && state.config?.openaiAuth === "chatgpt") {
    return !!state.chatgptAuth.signedIn && state.chatgptAuth.state !== "expired" && state.chatgptAuth.state !== "reconnect_required";
  }
  if (id === "openai" && state.secrets?.openai?.present) return true;
  return !CATALOG[id].needsKey || !!state.secrets?.[id]?.present;
}

export async function probeModel(id: ProviderId) {
  if (!state.config) return;
  const forProvider = { ...state.config, provider: id };
  const modelId = activeModel(forProvider).id;
  const key = modelProbeKey(id, modelId);
  if (forProvider.localOnly && !isLocalProviderAllowed(id, forProvider)) {
    const run = (modelProbeRuns.get(key) ?? 0) + 1;
    modelProbeRuns.set(key, run);
    set({
      modelProbes: {
        ...state.modelProbes,
        [key]: { status: "fail", message: LOCAL_ONLY_BLOCKED_MESSAGE, modelId },
      },
    });
    return;
  }
  const epoch = probeEpoch;
  const run = (modelProbeRuns.get(key) ?? 0) + 1;
  modelProbeRuns.set(key, run);
  set({
    modelProbes: {
      ...state.modelProbes,
      [key]: { status: "testing", message: "Enviando ping curto…", modelId },
    },
  });
  try {
    const result = inTauri
      ? await probeActiveModel(net, id, forProvider)
      : await mockProbe(id, modelId);
    if (epoch !== probeEpoch || modelProbeRuns.get(key) !== run) return;
    set({
      modelProbes: {
        ...state.modelProbes,
        [key]: { status: result.ok ? "ok" : "fail", message: result.message, modelId, ms: result.ms },
      },
    });
  } catch (error) {
    if (epoch !== probeEpoch || modelProbeRuns.get(key) !== run) return;
    set({
      modelProbes: {
        ...state.modelProbes,
        [key]: { status: "fail", message: text(error), modelId },
      },
    });
  }
}

async function mockProbe(id: ProviderId, modelId: string): Promise<{ ok: boolean; message: string; ms: number }> {
  await new Promise((resolve) => setTimeout(resolve, 420));
  if (!modelId) return { ok: false, message: "Escolha um modelo antes de testar.", ms: 0 };
  if (state.checks[id]?.status === "fail") {
    return { ok: false, message: state.checks[id]?.message ?? "Falha ao conectar.", ms: 185 };
  }
  return { ok: true, message: "Modelo respondeu ao ping curto.", ms: 148 };
}

export async function searchVault(query: string) {
  const run = ++vaultSearchRun;
  const value = query.trim();
  if (!value || !backend) {
    set({ vaultSearchStatus: "idle", vaultSearchError: null });
    return [];
  }
  set({ vaultSearchStatus: "loading", vaultSearchError: null });
  try {
    const hits = await backend.vaultRecall(value);
    if (run !== vaultSearchRun) return null;
    set({ vaultSearchStatus: hits.length ? "results" : "empty", vaultSearchError: null });
    return hits;
  } catch (error) {
    if (run !== vaultSearchRun) return null;
    set({ vaultSearchStatus: "error", vaultSearchError: text(error) });
    return null;
  }
}

export async function signInChatGpt() {
  if (!backend) return;
  if (state.config?.localOnly) {
    pushToast("warn", "Modo Somente local ativo. Desative-o para entrar com ChatGPT.");
    return;
  }
  set({ signingInChatGpt: true, saveError: null });
  try {
    const chatgptAuth = await backend.chatgptSignIn();
    set({ chatgptAuth });
    if (chatgptAuth.signedIn) {
      setCheck("openai", undefined);
      await update({ openaiAuth: "chatgpt", provider: "openai" });
      pushToast("ok", "Conectado com sua conta ChatGPT.");
    }
  } catch (error) {
    reportError(`Não consegui entrar com ChatGPT. ${text(error)}`);
  } finally {
    set({ signingInChatGpt: false });
  }
}

export async function signOutChatGpt() {
  if (!backend) return;
  try {
    await backend.chatgptSignOut();
    clearProbes();
    set({ chatgptAuth: signedOut });
    pushToast("info", "Você saiu da conta ChatGPT.");
  } catch (error) {
    reportError(`Não consegui sair da conta ChatGPT. ${text(error)}`);
  }
}

export async function refreshVault() {
  if (!backend) return;
  try {
    const [vault, vaultNotes] = await Promise.all([backend.vaultStatus(), backend.vaultSummary()]);
    set({ vault, vaultNotes });
  } catch (error) {
    reportError(`Não consegui atualizar a Vault. ${text(error)}`);
  }
}

export async function pickVaultFolder() {
  if (!backend) return;
  try {
    const vault = await backend.vaultPickFolder();
    if (!vault) return;
    const vaultNotes = await backend.vaultSummary().catch(() => null);
    set({ vault, vaultNotes, vaultSearchStatus: "idle", vaultSearchError: null });
    pushToast("ok", "Pasta da Vault atualizada.");
  } catch (error) {
    reportError(`Não consegui escolher a pasta. ${text(error)}`);
  }
}

export async function useDefaultVault(): Promise<void> {
  if (!backend) return;
  try {
    const vault = await backend.vaultUseDefault();
    const vaultNotes = await backend.vaultSummary().catch(() => null);
    set({ vault, vaultNotes, vaultSearchStatus: "idle", vaultSearchError: null });
    pushToast("ok", "Vault padrão restaurada.");
  } catch (error) {
    reportError(`Não consegui restaurar a Vault padrão. ${text(error)}`);
  }
}

export async function openVault(openObsidian = false) {
  if (!backend) return;
  try {
    await backend.vaultOpen(openObsidian);
  } catch (error) {
    reportError(`Não consegui abrir a Vault. ${text(error)}`);
  }
}

export async function readVaultNote(relativePath: string): Promise<VaultNote | null> {
  if (!backend) return null;
  try {
    return await backend.vaultRead(relativePath);
  } catch (error) {
    reportError(`Não consegui ler a nota. ${text(error)}`);
    return null;
  }
}

export async function saveVaultNote(title: string, content: string, tags?: string[]): Promise<VaultSaved | null> {
  if (!backend) return null;
  try {
    const saved = await backend.vaultRemember(title, content, tags);
    await refreshVault();
    pushToast("ok", "Nota salva na Vault.");
    return saved;
  } catch (error) {
    reportError(`Não consegui salvar a nota. ${text(error)}`);
    return null;
  }
}

export async function updateVaultNote(
  relativePath: string,
  title: string,
  content: string,
  tags?: string[],
): Promise<VaultSaved | null> {
  if (!backend) return null;
  try {
    const saved = await backend.vaultUpdate(relativePath, title, content, tags);
    await refreshVault();
    pushToast("ok", "Nota atualizada.");
    return saved;
  } catch (error) {
    reportError(`Não consegui atualizar a nota. ${text(error)}`);
    return null;
  }
}

export async function deleteVaultNote(relativePath: string): Promise<boolean> {
  if (!backend) return false;
  try {
    await backend.vaultDelete(relativePath);
    const nextConfig = await backend.configGet().catch(() => null);
    if (nextConfig) set({ config: nextConfig });
    await refreshVault();
    pushToast("ok", "Nota removida da Vault.");
    return true;
  } catch (error) {
    reportError(`Não consegui remover a nota. ${text(error)}`);
    return false;
  }
}

export async function pinVaultNote(relativePath: string, pinned: boolean): Promise<void> {
  if (!backend) return;
  try {
    const config = await backend.vaultPin(relativePath, pinned);
    set({ config });
    await refreshVault();
    pushToast("ok", pinned ? "Nota fixada no contexto." : "Nota desafixada.");
  } catch (error) {
    reportError(`Não consegui atualizar o destaque da nota. ${text(error)}`);
  }
}

export async function refreshReports() {
  if (!backend) return;
  try {
    const reports = await backend.reportList();
    set({ reports });
  } catch (error) {
    reportError(`Não consegui atualizar os relatórios. ${text(error)}`);
  }
}

export async function readReport(id: string) {
  if (!backend) return;
  try {
    const report = await backend.reportRead(id);
    reportCache.set(id, report);
    set({ report });
  } catch (error) {
    reportError(`Não consegui abrir o relatório. ${text(error)}`);
  }
}

export async function loadReportDetails(ids: string[]): Promise<SessionReport[]> {
  if (!backend || ids.length === 0) return [];
  const activeBackend = backend;
  const results = await Promise.all(
    ids.map(async (id) => {
      const cached = reportCache.get(id);
      if (cached) return cached;
      try {
        const loaded = await activeBackend.reportRead(id);
        reportCache.set(id, loaded);
        return loaded;
      } catch {
        return null;
      }
    }),
  );
  return results.filter((entry): entry is SessionReport => entry !== null);
}

export const closeReport = () => set({ report: null });

export async function openReportsDir() {
  if (!backend) return;
  try {
    await backend.openReportsDir();
  } catch (error) {
    reportError(`Não consegui abrir a pasta de relatórios. ${text(error)}`);
  }
}

/**
 * A model without its own voice needs a service that turns speech into text. Returns the provider whose key
 * is missing for that, or null when LowFly can hear.
 */
export function missingEar({ config, secrets, checks }: State = state): ProviderId | null {
  if (!config || config.stt === "local") return null;
  const model = activeModel(config);
  if (!model.id || model.mode === "realtime") return null;
  const works = (id: ProviderId) => !!secrets?.[id]?.present && checks[id]?.status !== "fail";
  if (config.stt !== "auto") return works(config.stt) ? null : config.stt;
  return works("groq") || works("gemini") || works("openai") ? null : "groq";
}

const runs: Partial<Record<ProviderId, number>> = {};
let wanted: ProviderId | null = null;

/** Tests the stored key. With activate, the provider becomes the one in use when the test passes. */
export async function test(id: ProviderId, activate = false): Promise<boolean> {
  if (!backend || !state.config) return false;
  if (state.config.localOnly && !isLocalProviderAllowed(id, state.config)) {
    runs[id] = (runs[id] ?? 0) + 1;
    setCheck(id, { status: "fail", message: LOCAL_ONLY_BLOCKED_MESSAGE });
    return false;
  }
  if (activate) wanted = id;
  const run = (runs[id] ?? 0) + 1;
  runs[id] = run;
  setCheck(id, { status: "testing" });
  await queue;
  if (!state.config || (state.config.localOnly && !isLocalProviderAllowed(id, state.config))) {
    if (runs[id] === run) {
      setCheck(id, { status: "fail", message: LOCAL_ONLY_BLOCKED_MESSAGE });
    }
    return false;
  }
  let check: Check;
  try {
    const result = await backend.check(id, state.config);
    check = result.ok
      ? { status: "ok", message: result.message, models: result.models, activeListed: result.activeListed }
      : { status: "fail", message: result.message.replace(/ em Configurações/g, "") }; // the user is already here
  } catch (error) {
    void shell.log("warn", `check ${id}: ${text(error)}`);
    check = {
      status: "fail",
      message: navigator.onLine
        ? "Não consegui fazer o teste agora. Espere um pouco e clique em Testar."
        : "Sem conexão com a internet. Confira a rede e clique em Testar.",
    };
  }
  if (runs[id] !== run) return false;
  setCheck(id, check);
  if (check.status !== "ok") return false;
  // A server of the user's own has its own models: start with one it really has.
  const first = check.models[0];
  const known = CATALOG[id];
  if (!known.needsKey && first && !state.config.models[id] && !check.models.some((m) => m.id === known.defaultModel)) {
    void update({ models: withEntry(state.config.models, id, first.id) });
  }
  if (activate && wanted === id) use(id);
  return true;
}

function setCheck(id: ProviderId, check: Check | undefined) {
  const checks = { ...state.checks };
  if (check) checks[id] = check;
  else delete checks[id];
  set({ checks });
}

/** Makes the provider the one in use. */
export function use(id: ProviderId) {
  wanted = id;
  if (state.config?.provider !== id) void update({ provider: id });
}

/** The user picked a provider in the list: switch as soon as it is known to work. */
export function choose(id: ProviderId) {
  wanted = id;
  if (state.config?.provider === id || !isReady(id)) return;
  const check = state.checks[id];
  if (check?.status === "ok") use(id);
  else void test(id, true);
}

/** Accepts what people really copy: quotes, spaces and line breaks around the key. */
export function cleanKey(raw: string): string | null {
  const key = raw.trim().replace(/^["'`]+|["'`,;]+$/g, "").trim();
  return key.length >= 8 && key.length <= 512 && /^[\x21-\x7e]+$/.test(key) ? key : null;
}

/** Saves the key, then tests it and starts using it. Returns an error to show when it could not be saved. */
export async function saveKey(id: ProviderId, key: string, activate = true): Promise<string | null> {
  if (!backend) return "Backend não inicializado.";
  try {
    await backend.secretSet(id, key);
  } catch (error) {
    return `A chave não foi salva. ${text(error)}`;
  }
  clearProbes();
  await refreshSecrets();
  void test(id, activate);
  return null;
}

export async function removeKey(id: ProviderId): Promise<string | null> {
  if (!backend) return "Backend não inicializado.";
  try {
    await backend.secretDelete(id);
  } catch (error) {
    return `A chave não foi removida. ${text(error)}`;
  }
  runs[id] = (runs[id] ?? 0) + 1;
  clearProbes();
  setCheck(id, undefined);
  await refreshSecrets();
  return null;
}

export function openExternal(url: string) {
  if (!backend) return;
  backend.openExternal(url).catch((error) => reportError(`Não consegui abrir o link. ${text(error)}`));
}

/** Copies a per-provider map with one entry changed, or removed when the value is empty. */
export function withEntry(
  map: Partial<Record<ProviderId, string>>,
  id: ProviderId,
  value: string | null,
): Partial<Record<ProviderId, string>> {
  const next = { ...map };
  if (value) next[id] = value;
  else delete next[id];
  return next;
}

export const providerList = () => PROVIDERS.filter((id) => !!CATALOG[id]).map((id) => CATALOG[id]);
