// Settings state: config, saved keys and live key checks. Every change is applied at once.
import { useSyncExternalStore } from "react";
import { activeModel, CATALOG, type ModelInfo } from "../providers/catalog.ts";
import { checkProvider, probeActiveModel, type CheckResult } from "../providers/check.ts";
import { inTauri, net, on, shell } from "../shared/bridge.ts";
import { PROVIDERS, type AppConfig, type AppInfo, type ChatGptAuthStatus, type ProviderId, type SecretStatus, type SessionReport, type SessionReportSummary, type VaultStatus, type VaultSummary } from "../shared/types.ts";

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
}

export type Check =
  | { status: "testing" }
  | { status: "ok"; message: string; models: ModelInfo[]; activeListed?: boolean }
  | { status: "fail"; message: string };

export interface State {
  config: AppConfig | null;
  secrets: SecretStatus | null;
  info: Info | null;
  checks: Partial<Record<ProviderId, Check>>;
  /** The app data could not be read at all. */
  loadError: string | null;
  /** The last change was not saved. */
  saveError: string | null;
  chatgptAuth: ChatGptAuthStatus;
  vault: VaultStatus | null;
  vaultNotes: VaultSummary | null;
  reports: SessionReportSummary[];
  signingInChatGpt: boolean;
  report: SessionReport | null;
  modelProbes: Partial<Record<ProviderId, { status: "idle" | "testing" | "ok" | "fail"; message: string; modelId: string; ms?: number }>>;
  vaultSearchStatus: "idle" | "loading" | "results" | "empty" | "error";
  vaultSearchError: string | null;
}

const signedOut: ChatGptAuthStatus = { signedIn: false, state: "disconnected", message: null, email: null, name: null, expiresAt: null };
let state: State = { config: null, secrets: null, info: null, checks: {}, loadError: null, saveError: null, chatgptAuth: signedOut, vault: null, vaultNotes: null, reports: [], signingInChatGpt: false, report: null, modelProbes: {}, vaultSearchStatus: "idle", vaultSearchError: null };
const listeners = new Set<() => void>();
let backend: Backend;
const modelProbeRuns: Partial<Record<ProviderId, number>> = {};
let vaultSearchRun = 0;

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

const text = (error: unknown) => (error instanceof Error ? error.message : String(error));

let listening = false;

export async function load() {
  set({ loadError: null });
  try {
    backend = inTauri
      ? { ...shell, check: (provider, config) => checkProvider(net, provider, config) }
      : (await import("./mock.ts")).mock;
    if (!listening) {
      listening = true;
      void on("config-changed", (config) => {
        // Our own queued changes are newer than what this event carries.
        if (pending === 0) set({ config });
      });
      void on("secrets-changed", () => { for (const id of PROVIDERS) modelProbeRuns[id] = (modelProbeRuns[id] ?? 0) + 1; set({ modelProbes: {} }); void refreshSecrets(); });
      void on("chatgpt-auth-changed", (chatgptAuth) => set({ chatgptAuth }));
      // The network is back: a failed test may pass now.
      window.addEventListener("online", () => {
        const id = state.config?.provider;
        if (id && isReady(id) && state.checks[id]?.status === "fail") void test(id);
      });
    }
    const [config, secrets, info, chatgptAuth, vault, vaultNotes, reports] = await Promise.all([
      backend.configGet(),
      backend.secretStatus(),
      backend.appInfo().catch(() => null),
      inTauri ? shell.chatgptAuthStatus().catch(() => signedOut) : Promise.resolve(signedOut),
      inTauri ? shell.vaultInit().catch(() => shell.vaultStatus().catch(() => null)) : Promise.resolve(null),
      inTauri ? shell.vaultSummary().catch(() => null) : Promise.resolve(null),
      inTauri ? shell.reportList().catch(() => []) : Promise.resolve([]),
    ]);
    set({ config, secrets, info, chatgptAuth, vault, vaultNotes, reports });
    if (isReady(config.provider) && !(config.provider === "openai" && config.openaiAuth === "chatgpt" && chatgptAuth.signedIn)) void test(config.provider);
  } catch (error) {
    set({ loadError: text(error) });
  }
}

async function refreshSecrets() {
  try {
    set({ secrets: await backend.secretStatus() });
  } catch (error) {
    set({ saveError: text(error) });
  }
}

export async function refreshInfo() {
  try {
    set({ info: await backend.appInfo() });
  } catch {
    // The version and the hotkey state are informative only.
  }
}

let pending = 0;
let queue: Promise<unknown> = Promise.resolve();

/** Shows the change at once, saves it in order and goes back to the stored value when saving fails. */
export function update(patch: Partial<AppConfig>): Promise<boolean> {
  if (!state.config) return Promise.resolve(false);
  const invalidate = patch.provider !== undefined || patch.models !== undefined || patch.openaiAuth !== undefined;
  if (invalidate) for (const id of PROVIDERS) modelProbeRuns[id] = (modelProbeRuns[id] ?? 0) + 1;
  set({ config: { ...state.config, ...patch }, saveError: null, ...(invalidate ? { modelProbes: {} } : {}) });
  pending++;
  const job = queue.then(async () => {
    try {
      const saved = await backend.configSet(patch);
      pending--;
      if (pending === 0) set({ config: saved });
      return true;
    } catch (error) {
      pending--;
      const stored = await backend.configGet().catch(() => null);
      set({ saveError: `A mudança não foi salva. ${text(error)}`, ...(stored ? { config: stored } : {}) });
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
  if (id === "openai" && state.config?.openaiAuth === "chatgpt") return !!state.chatgptAuth.signedIn && state.chatgptAuth.state !== "expired" && state.chatgptAuth.state !== "reconnect_required";
  if (id === "openai" && state.secrets?.openai?.present) return true;
  return !CATALOG[id].needsKey || !!state.secrets?.[id]?.present;
}

export async function probeModel(id: ProviderId) {
  if (!state.config) return;
  const modelId = activeModel({ ...state.config, provider: id }).id;
  const run = (modelProbeRuns[id] ?? 0) + 1;
  modelProbeRuns[id] = run;
  set({ modelProbes: { ...state.modelProbes, [id]: { status: "testing", message: "Enviando ping curto…", modelId } } });
  try {
    const result = await probeActiveModel(net, id, { ...state.config, provider: id });
    if (modelProbeRuns[id] !== run || activeModel({ ...state.config!, provider: id }).id !== modelId) return;
    set({ modelProbes: { ...state.modelProbes, [id]: { status: result.ok ? "ok" : "fail", message: result.message, modelId, ms: result.ms } } });
  } catch (error) {
    if (modelProbeRuns[id] !== run) return;
    set({ modelProbes: { ...state.modelProbes, [id]: { status: "fail", message: text(error), modelId } } });
  }
}

export async function searchVault(query: string) {
  const run = ++vaultSearchRun;
  const value = query.trim();
  if (!value || !inTauri) { set({ vaultSearchStatus: "idle", vaultSearchError: null }); return []; }
  set({ vaultSearchStatus: "loading", vaultSearchError: null });
  try {
    const hits = await shell.vaultRecall(value);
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
  set({ signingInChatGpt: true, saveError: null });
  try {
    const chatgptAuth = await shell.chatgptSignIn();
    set({ chatgptAuth });
    if (chatgptAuth.signedIn) {
      setCheck("openai", undefined);
      await update({ openaiAuth: "chatgpt", provider: "openai" });
    }
  } catch (error) { set({ saveError: `Não consegui entrar com ChatGPT. ${text(error)}` }); }
  finally { set({ signingInChatGpt: false }); }
}

export async function signOutChatGpt() {
  try { await shell.chatgptSignOut(); modelProbeRuns.openai = (modelProbeRuns.openai ?? 0) + 1; set({ chatgptAuth: signedOut, modelProbes: {} }); }
  catch (error) { set({ saveError: `Não consegui sair da conta ChatGPT. ${text(error)}` }); }
}

export async function refreshVault() {
  if (!inTauri) return;
  try { const [vault, vaultNotes] = await Promise.all([shell.vaultStatus(), shell.vaultSummary()]); set({ vault, vaultNotes }); }
  catch (error) { set({ saveError: `Não consegui atualizar a Vault. ${text(error)}` }); }
}
export async function pickVaultFolder() {
  if (!inTauri) return;
  try { const vault = await shell.vaultPickFolder(); if (vault) set({ vault }); }
  catch (error) { set({ saveError: `Não consegui escolher a pasta. ${text(error)}` }); }
}
export async function openVault(openObsidian = false) {
  if (!inTauri) return;
  try { await shell.vaultOpen(openObsidian); }
  catch (error) { set({ saveError: `Não consegui abrir a Vault. ${text(error)}` }); }
}
export async function refreshReports() {
  if (!inTauri) { set({ reports: [] }); return; }
  try { set({ reports: await shell.reportList() }); }
  catch (error) { set({ saveError: `Não consegui atualizar os relatórios. ${text(error)}` }); }
}
export async function readReport(id: string) {
  if (!inTauri) return;
  try { set({ report: await shell.reportRead(id) }); }
  catch (error) { set({ saveError: `Não consegui abrir o relatório. ${text(error)}` }); }
}
export async function openReportsDir() {
  if (!inTauri) return;
  try { await shell.openReportsDir(); }
  catch (error) { set({ saveError: `Não consegui abrir a pasta de relatórios. ${text(error)}` }); }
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
  if (activate) wanted = id;
  const run = (runs[id] ?? 0) + 1;
  runs[id] = run;
  setCheck(id, { status: "testing" });
  await queue;
  let check: Check;
  try {
    const result = await backend.check(id, state.config!);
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
  if (!known.needsKey && first && !state.config?.models[id] && !check.models.some((m) => m.id === known.defaultModel)) {
    void update({ models: withEntry(state.config!.models, id, first.id) });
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
  try {
    await backend.secretSet(id, key);
  } catch (error) {
    return `A chave não foi salva. ${text(error)}`;
  }
  modelProbeRuns[id] = (modelProbeRuns[id] ?? 0) + 1;
  set({ modelProbes: {} });
  await refreshSecrets();
  void test(id, activate);
  return null;
}

export async function removeKey(id: ProviderId): Promise<string | null> {
  try {
    await backend.secretDelete(id);
  } catch (error) {
    return `A chave não foi removida. ${text(error)}`;
  }
  runs[id] = (runs[id] ?? 0) + 1;
  modelProbeRuns[id] = (modelProbeRuns[id] ?? 0) + 1;
  set({ modelProbes: {} });
  setCheck(id, undefined);
  await refreshSecrets();
  return null;
}

export function openExternal(url: string) {
  backend.openExternal(url).catch((error) => set({ saveError: `Não consegui abrir o link. ${text(error)}` }));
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
