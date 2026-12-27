// In-memory stand-in for the Rust shell, used only when the page runs in a plain browser.
// ?mock=ok|nokey|invalid|quota|offline|hotkey|cascade|claude|nosave|noload  &onboarding=1  &tab=voz
import { CATALOG, type ModelInfo } from "../providers/catalog.ts";
import type { CheckResult } from "../providers/check.ts";
import { explainHttp, explainThrown } from "../providers/errors.ts";
import { DEFAULT_CONFIG, PROVIDERS, type AppConfig, type ProviderId, type SecretStatus } from "../shared/types.ts";
import type { Backend } from "./store.ts";

const params = new URLSearchParams(location.search);
const scenario = params.get("mock") ?? "ok";

let config: AppConfig = {
  ...DEFAULT_CONFIG,
  onboarded: !params.has("onboarding"),
  provider: scenario === "cascade" ? "groq" : scenario === "claude" ? "anthropic" : "gemini",
};
const secrets = Object.fromEntries(PROVIDERS.map((id) => [id, { present: false, hint: "" }])) as SecretStatus;
if (scenario === "claude") secrets.anthropic = { present: true, hint: "7fRw" };
else if (scenario !== "nokey") secrets.gemini = { present: true, hint: "x4Qa" };
if (scenario === "cascade") secrets.groq = { present: true, hint: "9dTm" };

const wait = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

const FAILURES: Record<string, (provider: ProviderId) => string> = {
  invalid: (p) => explainHttp(p, 401, "").message,
  quota: (p) => explainHttp(p, 402, "").message,
  offline: (p) => explainThrown(p, new Error("network"), "").message,
};

async function check(provider: ProviderId): Promise<CheckResult> {
  await wait(scenario === "testing" ? 1e8 : 500);
  const failure = FAILURES[scenario]?.(provider);
  if (failure) return { ok: false, message: failure, models: [] };
  const extra: ModelInfo[] = Array.from({ length: 14 }, (_, i) => ({
    id: `${provider}-exemplo-${i + 1}`,
    label: `${provider}-exemplo-${i + 1}`,
    note: "",
    mode: "cascade",
  }));
  return { ok: true, message: "Chave funcionando", models: [...(CATALOG[provider]?.models ?? []), ...extra] };
}

export const mock: Backend = {
  configGet: async () => {
    if (scenario === "noload") throw new Error("O arquivo de configurações não abriu.");
    return config;
  },
  configSet: async (patch) => {
    if (scenario === "nosave") throw new Error("O disco está cheio.");
    return (config = { ...config, ...patch });
  },
  secretSet: async (provider, key) => {
    secrets[provider] = { present: true, hint: key.slice(-4) };
  },
  secretDelete: async (provider) => {
    secrets[provider] = { present: false, hint: "" };
  },
  secretStatus: async () => ({ ...secrets }),
  appInfo: async () => ({
    version: "0.1.0",
    os: "Windows 11",
    elevated: false,
    configPath: "C:\\Users\\voce\\AppData\\Roaming\\LowFly\\config.json",
    logPath: "C:\\Users\\voce\\AppData\\Local\\LowFly\\logs\\lowfly.log",
    hotkeyError: scenario === "hotkey" ? "O atalho Ctrl+Space não pôde ser usado: outro programa já usa ou ele é inválido. Escolha outro." : null,
  }),
  openExternal: async (url) => void window.open(url, "_blank", "noopener"),
  check,
};
