// Settings state: config, saved keys and live key checks. Every change is applied at once.
import { useSyncExternalStore } from "react";
import { activeModel, CATALOG, type ModelInfo } from "../providers/catalog.ts";
import { checkProvider, type CheckResult } from "../providers/check.ts";
import { inTauri, net, on, shell } from "../shared/bridge.ts";
import { PROVIDERS, type AppConfig, type AppInfo, type ProviderId, type SecretStatus } from "../shared/types.ts";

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
  | { status: "ok"; message: string; models: ModelInfo[] }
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
}

let state: State = { config: null, secrets: null, info: null, checks: {}, loadError: null, saveError: null };
const listeners = new Set<() => void>();
let backend: Backend;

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
      void on("secrets-changed", () => void refreshSecrets());
      // The network is back: a failed test may pass now.
      window.addEventListener("online", () => {
        const id = state.config?.provider;
        if (id && isReady(id) && state.checks[id]?.status === "fail") void test(id);
      });
    }
    const [config, secrets, info] = await Promise.all([
      backend.configGet(),
      backend.secretStatus(),
      backend.appInfo().catch(() => null),
    ]);
    set({ config, secrets, info });
    if (isReady(config.provider)) void test(config.provider);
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
  set({ config: { ...state.config, ...patch }, saveError: null });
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
  return !CATALOG[id].needsKey || !!state.secrets?.[id]?.present;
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
      ? { status: "ok", message: result.message, models: result.models }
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
