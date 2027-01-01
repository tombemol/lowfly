// In-memory stand-in for the Rust shell, used only when the page runs in a plain browser.
// ?mock=ok|nokey|invalid|quota|offline|hotkey|cascade|claude|nosave|noload|broad|guarderror  &onboarding=1  &tab=inicio  &theme=dark|light
import { CATALOG, type ModelInfo } from "../providers/catalog.ts";
import type { CheckResult } from "../providers/check.ts";
import { explainHttp, explainThrown } from "../providers/errors.ts";
import {
  DEFAULT_CONFIG,
  PROVIDERS,
  type AppConfig,
  type ChatGptAuthStatus,
  type ProviderId,
  type SecretStatus,
  type SessionReport,
  type SessionReportSummary,
  type ThemeMode,
  type VaultNote,
  type VaultStatus,
  type VaultSummary,
} from "../shared/types.ts";
import type { Backend } from "./store.ts";

const params = new URLSearchParams(location.search);
const scenario = params.get("mock") ?? "ok";
const themeParam = params.get("theme");
const initialTheme: ThemeMode =
  themeParam === "dark" || themeParam === "light" || themeParam === "system" ? themeParam : DEFAULT_CONFIG.theme;

let config: AppConfig = {
  ...DEFAULT_CONFIG,
  theme: initialTheme,
  onboarded: !params.has("onboarding"),
  provider: scenario === "cascade" ? "groq" : scenario === "claude" ? "anthropic" : "gemini",
  pinnedNotes: ["Perfil.md"],
  routines: [
    {
      id: "routine-morning",
      name: "Bom dia",
      trigger: "prepara meu dia",
      enabled: true,
      steps: [
        { kind: "open_app", name: "VS Code" },
        { kind: "open_url", url: "https://calendar.google.com" },
      ],
    },
    {
      id: "routine-focus",
      name: "Modo foco",
      trigger: "hora de focar",
      enabled: false,
      steps: [{ kind: "system", action: "mute" }],
    },
  ],
  appRules: [
    {
      process: "cs2.exe",
      confirmOverride: "ask",
      disableHotkey: true,
      preferDictation: false,
      dictationStyle: null,
    },
  ],
};

const secrets = Object.fromEntries(PROVIDERS.map((id) => [id, { present: false, hint: "" }])) as SecretStatus;
if (scenario === "claude") secrets.anthropic = { present: true, hint: "7fRw" };
else if (scenario !== "nokey") secrets.gemini = { present: true, hint: "x4Qa" };
if (scenario === "cascade") secrets.groq = { present: true, hint: "9dTm" };

let chatgptAuth: ChatGptAuthStatus = {
  signedIn: false,
  state: "disconnected",
  message: null,
  email: null,
  name: null,
  expiresAt: null,
};

const DEFAULT_VAULT_PATH = "C:\\Users\\voce\\Documents\\LowFly Vault";
let vaultPath = DEFAULT_VAULT_PATH;
let vaultIsDefault = true;
const now = Date.now();

let notes: VaultNote[] = [
  {
    title: "Perfil",
    relativePath: "Perfil.md",
    content: "Meu navegador padrão é o Opera GX. Prefiro respostas curtas em português e atalhos rápidos no teclado.",
    tags: ["perfil", "preferencias"],
    updatedAt: now - 35 * 60_000,
    pinned: true,
  },
  {
    title: "Atalhos do VS Code",
    relativePath: "Notas/Atalhos do VS Code.md",
    content: "Ctrl+P abre arquivos, Ctrl+Shift+P abre a paleta de comandos e Ctrl+` abre o terminal integrado.",
    tags: ["dev", "vscode"],
    updatedAt: now - 4 * 3_600_000,
    pinned: false,
  },
  {
    title: "Checklist de deploy",
    relativePath: "Trabalho/Checklist de deploy.md",
    content: "Antes de publicar: rodar typecheck, testar tema escuro e claro e conferir logs de sessão.",
    tags: ["trabalho", "release"],
    updatedAt: now - 26 * 3_600_000,
    pinned: false,
  },
  {
    title: "Preferências de áudio",
    relativePath: "Notas/Preferências de áudio.md",
    content: "Microfone de mesa principal em -42 dB. Usar voz neural em modo cascata.",
    tags: ["audio"],
    updatedAt: now - 52 * 3_600_000,
    pinned: false,
  },
];

function buildVaultStatus(): VaultStatus {
  return {
    path: vaultPath,
    exists: true,
    noteCount: notes.length,
    isObsidianVault: true,
    isDefault: vaultIsDefault,
    isBroadFolder: scenario === "broad" && vaultIsDefault,
  };
}

function buildVaultSummary(): VaultSummary {
  const sorted = [...notes].sort((a, b) => Number(b.pinned) - Number(a.pinned) || b.updatedAt - a.updatedAt);
  const profile = sorted.find((note) => note.relativePath === "Perfil.md");
  return {
    profileExcerpt: profile?.content ?? "",
    recentNotes: sorted.map((note) => ({
      title: note.title,
      relativePath: note.relativePath,
      updatedAt: note.updatedAt,
    })),
    text: sorted
      .filter((note) => note.pinned)
      .map((note) => `# ${note.title}\n${note.content}`)
      .join("\n\n"),
  };
}

function makeReport(input: Omit<SessionReport, "schemaVersion" | "markdown">): SessionReport {
  const lines = [
    `# Relatório de sessão — ${new Date(input.summary.startedAt).toLocaleString("pt-BR")}`,
    "",
    `- **Provedor / Modelo:** ${input.summary.provider} / ${input.summary.model}`,
    `- **Duração:** ${Math.round(input.summary.durationMs / 1000)} s`,
    `- **Encerramento:** ${input.summary.endReason}`,
    `- **Ações:** ${input.totals.actions} (falhas: ${input.totals.actionFailures}, sem mudança: ${input.totals.unchangedActions})`,
    `- **Atritos:** ${input.summary.frictionCount}`,
    `- **Custo estimado:** ${input.summary.estimatedUsd === null ? "—" : `US$ ${input.summary.estimatedUsd.toFixed(4)}`}`,
    "",
    "## Diagnósticos",
    ...(input.diagnostics.length
      ? input.diagnostics.map((d) => `- **[${d.severity}]** ${d.message}`)
      : ["- Nenhum atrito relevante detectado."]),
    "",
    "## Eventos principais",
    ...input.events.slice(0, 12).map((ev) => `- \`${ev.atMs} ms\` · \`${ev.kind}\`${ev.durationMs !== undefined ? ` (${ev.durationMs} ms)` : ""}`),
  ];
  return { schemaVersion: 1, ...input, markdown: lines.join("\n") };
}

const sampleReports: SessionReport[] = [
  makeReport({
    summary: {
      id: "rep-2026-12-28-01",
      startedAt: now - 45 * 60_000,
      endedAt: now - 40 * 60_000,
      endReason: "user_stop",
      provider: "gemini",
      model: "gemini-4-live",
      durationMs: 312_000,
      actions: 14,
      frictionCount: 0,
      estimatedUsd: 0.042,
      mdPath: "C:\\Users\\voce\\AppData\\Local\\LowFly\\reports\\rep-2026-12-28-01.md",
    },
    totals: {
      turns: 9,
      actions: 14,
      actionFailures: 0,
      actionCancellations: 0,
      pointFallbacks: 1,
      coordinateClicks: 1,
      unchangedActions: 0,
      loopBlocked: 0,
      confirmations: 1,
      confirmationRejections: 0,
      takeovers: 0,
      disconnects: 0,
      memoryRecalls: 2,
      memorySaves: 1,
      inputTokens: 48_200,
      outputTokens: 1_940,
      estimatedUsd: 0.042,
      droppedEvents: 0,
    },
    diagnostics: [],
    events: [
      { atMs: 0, kind: "session_started" },
      { atMs: 420, kind: "provider_ready", durationMs: 420 },
      { atMs: 560, kind: "mic_opened", durationMs: 140 },
      { atMs: 2_100, kind: "user_speech_final" },
      { atMs: 2_310, kind: "voice_stt_final", durationMs: 210 },
      { atMs: 2_760, kind: "voice_llm_first_token", durationMs: 450 },
      { atMs: 3_080, kind: "voice_tts_first_audio", durationMs: 320 },
      { atMs: 3_220, kind: "voice_first_played", durationMs: 140 },
      { atMs: 3_950, kind: "action_started", code: "open_app" },
      { atMs: 4_065, kind: "action_succeeded", code: "open_app", source: "uia", changed: true, durationMs: 115 },
      { atMs: 12_400, kind: "voice_stt_final", durationMs: 185 },
      { atMs: 12_890, kind: "voice_llm_first_token", durationMs: 490 },
      { atMs: 13_230, kind: "voice_tts_first_audio", durationMs: 340 },
      { atMs: 13_380, kind: "voice_first_played", durationMs: 150 },
      { atMs: 14_100, kind: "action_succeeded", code: "click", source: "uia", changed: true, durationMs: 74 },
      { atMs: 18_700, kind: "memory_recalled", durationMs: 18 },
      { atMs: 24_200, kind: "action_succeeded", code: "type", source: "uia", changed: true, durationMs: 92 },
      { atMs: 312_000, kind: "session_ended" },
    ],
  }),
  makeReport({
    summary: {
      id: "rep-2026-12-27-02",
      startedAt: now - 19 * 3_600_000,
      endedAt: now - 19 * 3_600_000 + 485_000,
      endReason: "idle_timeout",
      provider: "openai",
      model: "gpt-6.1-terra",
      durationMs: 485_000,
      actions: 11,
      frictionCount: 2,
      estimatedUsd: 0.084,
      mdPath: "C:\\Users\\voce\\AppData\\Local\\LowFly\\reports\\rep-2026-12-27-02.md",
    },
    totals: {
      turns: 7,
      actions: 11,
      actionFailures: 1,
      actionCancellations: 0,
      pointFallbacks: 3,
      coordinateClicks: 3,
      unchangedActions: 2,
      loopBlocked: 0,
      confirmations: 2,
      confirmationRejections: 0,
      takeovers: 1,
      disconnects: 1,
      memoryRecalls: 1,
      memorySaves: 0,
      inputTokens: 61_500,
      outputTokens: 2_380,
      estimatedUsd: 0.084,
      droppedEvents: 0,
    },
    diagnostics: [
      {
        code: "unchanged_actions",
        severity: "warning",
        count: 2,
        message: "2 cliques não alteraram a tela. Revise velocidade e alvo nas opções de Controle.",
      },
      {
        code: "connection_delay",
        severity: "warning",
        count: 1,
        message: "A conexão inicial levou mais de 3 s. Confira o provedor ou o endpoint configurado.",
      },
    ],
    events: [
      { atMs: 0, kind: "session_started" },
      { atMs: 3_420, kind: "provider_ready", durationMs: 3_420 },
      { atMs: 5_200, kind: "voice_stt_final", durationMs: 340 },
      { atMs: 6_180, kind: "voice_llm_first_token", durationMs: 980 },
      { atMs: 6_740, kind: "voice_tts_first_audio", durationMs: 560 },
      { atMs: 6_980, kind: "voice_first_played", durationMs: 240 },
      { atMs: 7_400, kind: "action_succeeded", code: "click", source: "point", changed: false, durationMs: 196 },
      { atMs: 15_600, kind: "socket_closed", reasonCode: "transient" },
      { atMs: 18_100, kind: "voice_stt_final", durationMs: 290 },
      { atMs: 19_010, kind: "voice_llm_first_token", durationMs: 910 },
      { atMs: 19_500, kind: "voice_tts_first_audio", durationMs: 490 },
      { atMs: 19_720, kind: "voice_first_played", durationMs: 220 },
      { atMs: 20_450, kind: "action_unverified", code: "click", source: "point", changed: false, durationMs: 280 },
      { atMs: 24_900, kind: "action_succeeded", code: "key", source: "uia", changed: true, durationMs: 48 },
      { atMs: 485_000, kind: "session_ended" },
    ],
  }),
  makeReport({
    summary: {
      id: "rep-2026-12-26-03",
      startedAt: now - 42 * 3_600_000,
      endedAt: now - 42 * 3_600_000 + 178_000,
      endReason: "microphone_failed",
      provider: "anthropic",
      model: "claude-sonnet-5-6",
      durationMs: 178_000,
      actions: 6,
      frictionCount: 2,
      estimatedUsd: 0.051,
      mdPath: "C:\\Users\\voce\\AppData\\Local\\LowFly\\reports\\rep-2026-12-26-03.md",
    },
    totals: {
      turns: 4,
      actions: 6,
      actionFailures: 2,
      actionCancellations: 1,
      pointFallbacks: 2,
      unchangedActions: 0,
      confirmations: 0,
      confirmationRejections: 0,
      takeovers: 1,
      disconnects: 0,
      memoryRecalls: 0,
      memorySaves: 1,
      inputTokens: 32_100,
      outputTokens: 1_120,
      estimatedUsd: 0.051,
      droppedEvents: 0,
    },
    diagnostics: [
      {
        code: "microphone_failure",
        severity: "error",
        count: 1,
        message: "O microfone perdeu sinal durante a sessão. Teste o dispositivo em Voz & Ditado.",
      },
      {
        code: "action_failure_rate",
        severity: "error",
        count: 2,
        message: "2 de 6 ações falharam ao localizar o alvo na janela ativa.",
      },
    ],
    events: [
      { atMs: 0, kind: "session_started" },
      { atMs: 680, kind: "provider_ready", durationMs: 680 },
      { atMs: 4_300, kind: "voice_stt_final", durationMs: 265 },
      { atMs: 5_110, kind: "voice_llm_first_token", durationMs: 810 },
      { atMs: 5_540, kind: "voice_tts_first_audio", durationMs: 430 },
      { atMs: 5_750, kind: "voice_first_played", durationMs: 210 },
      { atMs: 6_250, kind: "action_failed", code: "click", reasonCode: "target_missing", source: "ocr", durationMs: 360 },
      { atMs: 11_400, kind: "action_succeeded", code: "window", source: "uia", changed: true, durationMs: 88 },
      { atMs: 176_000, kind: "mic_failed", reasonCode: "device_lost" },
      { atMs: 178_000, kind: "session_ended" },
    ],
  }),
  makeReport({
    summary: {
      id: "rep-2026-12-25-04",
      startedAt: now - 68 * 3_600_000,
      endedAt: now - 68 * 3_600_000 + 124_000,
      endReason: "user_stop",
      provider: "groq",
      model: "qwen/qwen3.8-27b",
      durationMs: 124_000,
      actions: 5,
      frictionCount: 0,
      estimatedUsd: 0.008,
      mdPath: "C:\\Users\\voce\\AppData\\Local\\LowFly\\reports\\rep-2026-12-25-04.md",
    },
    totals: {
      turns: 4,
      actions: 5,
      actionFailures: 0,
      actionCancellations: 0,
      pointFallbacks: 0,
      unchangedActions: 0,
      confirmations: 0,
      confirmationRejections: 0,
      takeovers: 0,
      disconnects: 0,
      memoryRecalls: 1,
      memorySaves: 0,
      inputTokens: 9_800,
      outputTokens: 420,
      estimatedUsd: 0.008,
      droppedEvents: 0,
    },
    diagnostics: [],
    events: [
      { atMs: 0, kind: "session_started" },
      { atMs: 290, kind: "provider_ready", durationMs: 290 },
      { atMs: 1_900, kind: "voice_stt_final", durationMs: 145 },
      { atMs: 2_210, kind: "voice_llm_first_token", durationMs: 310 },
      { atMs: 2_490, kind: "voice_tts_first_audio", durationMs: 280 },
      { atMs: 2_610, kind: "voice_first_played", durationMs: 120 },
      { atMs: 2_980, kind: "action_succeeded", code: "open_url", source: "uia", changed: true, durationMs: 62 },
      { atMs: 124_000, kind: "session_ended" },
    ],
  }),
];

const wait = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

const FAILURES: Record<string, (provider: ProviderId) => string> = {
  invalid: (p) => explainHttp(p, 401, "").message,
  quota: (p) => explainHttp(p, 402, "").message,
  offline: (p) => explainThrown(p, new Error("network"), "").message,
};

async function check(provider: ProviderId): Promise<CheckResult> {
  await wait(scenario === "testing" ? 1e8 : 380);
  const failure = FAILURES[scenario]?.(provider);
  if (failure) return { ok: false, message: failure, models: [] };
  const extra: ModelInfo[] = Array.from({ length: 10 }, (_, i) => ({
    id: `${provider}-exemplo-${i + 1}`,
    label: `${provider}-exemplo-${i + 1}`,
    note: "",
    mode: "cascade",
  }));
  const models = [...(CATALOG[provider]?.models ?? []), ...extra];
  return {
    ok: true,
    message: "Chave funcionando",
    models,
    activeListed: true,
  };
}

function slugPath(title: string): string {
  const safe = title.trim().replace(/[<>:"/\\|?*]+/g, "").slice(0, 64) || "Nota";
  return `Notas/${safe}.md`;
}

export const mock: Backend = {
  configGet: async () => {
    if (scenario === "noload") throw new Error("O arquivo de configurações não abriu.");
    return { ...config };
  },
  configSet: async (patch) => {
    if (scenario === "nosave") throw new Error("O disco está cheio.");
    config = { ...config, ...patch };
    return { ...config };
  },
  secretSet: async (provider, key) => {
    secrets[provider] = { present: true, hint: key.slice(-4) };
  },
  secretDelete: async (provider) => {
    secrets[provider] = { present: false, hint: "" };
  },
  secretStatus: async () => ({ ...secrets }),
  appInfo: async () => ({
    version: "2.0.0",
    os: "Windows 11",
    elevated: false,
    configPath: "C:\\Users\\voce\\AppData\\Roaming\\LowFly\\config.json",
    logPath: "C:\\Users\\voce\\AppData\\Local\\LowFly\\logs\\lowfly.log",
    hotkeyError:
      scenario === "hotkey"
        ? "O atalho Ctrl+Space não pôde ser usado: outro programa já usa ou ele é inválido. Escolha outro."
        : null,
  }),
  openExternal: async (url) => void window.open(url, "_blank", "noopener"),
  check,
  chatgptAuthStatus: async () => ({ ...chatgptAuth }),
  chatgptSignIn: async () => {
    await wait(250);
    chatgptAuth = {
      signedIn: true,
      state: "connected",
      message: null,
      email: "voce@exemplo.com",
      name: "Você",
      expiresAt: Date.now() + 7 * 86_400_000,
    };
    return { ...chatgptAuth };
  },
  chatgptSignOut: async () => {
    chatgptAuth = {
      signedIn: false,
      state: "disconnected",
      message: null,
      email: null,
      name: null,
      expiresAt: null,
    };
  },
  guardStatus: async () =>
    scenario === "guarderror"
      ? { hooked: false, lastError: "Hook de teclado não pôde ser instalado (conflito com software de proteção)." }
      : { hooked: true, lastError: null },
  vaultInit: async () => buildVaultStatus(),
  vaultStatus: async () => buildVaultStatus(),
  vaultPickFolder: async () => {
    vaultPath = "D:\\Obsidian\\LowFly-Custom";
    vaultIsDefault = false;
    return buildVaultStatus();
  },
  vaultUseDefault: async () => {
    vaultPath = DEFAULT_VAULT_PATH;
    vaultIsDefault = true;
    return buildVaultStatus();
  },
  vaultOpen: async () => {},
  vaultSummary: async () => buildVaultSummary(),
  vaultRecall: async (query, limit = 8) => {
    await wait(120);
    const q = query.trim().toLowerCase();
    if (!q) return [];
    return notes
      .filter((note) => `${note.title} ${note.content} ${note.tags.join(" ")}`.toLowerCase().includes(q))
      .slice(0, limit)
      .map((note) => ({
        title: note.title,
        relativePath: note.relativePath,
        snippet: note.content.slice(0, 140),
        tags: note.tags,
        score: note.title.toLowerCase().includes(q) ? 1 : 0.72,
      }));
  },
  vaultRead: async (relativePath) => {
    const found = notes.find((note) => note.relativePath === relativePath);
    if (!found) throw new Error(`Nota não encontrada: ${relativePath}`);
    return { ...found };
  },
  vaultRemember: async (title, content, tags = [], folder) => {
    const relativePath = folder ? `${folder}/${title.trim()}.md` : slugPath(title);
    const updatedAt = Date.now();
    const note: VaultNote = {
      title: title.trim() || "Sem título",
      relativePath,
      content,
      tags,
      updatedAt,
      pinned: false,
    };
    notes = [note, ...notes.filter((entry) => entry.relativePath !== relativePath)];
    return { title: note.title, relativePath, updated: new Date(updatedAt).toISOString() };
  },
  vaultUpdate: async (relativePath, title, content, tags = []) => {
    const index = notes.findIndex((note) => note.relativePath === relativePath);
    if (index === -1) throw new Error(`Nota não encontrada: ${relativePath}`);
    const existing = notes[index]!;
    const updatedAt = Date.now();
    const updated: VaultNote = {
      ...existing,
      title: title.trim() || existing.title,
      content,
      tags,
      updatedAt,
    };
    notes = notes.map((note, i) => (i === index ? updated : note));
    return { title: updated.title, relativePath: updated.relativePath, updated: new Date(updatedAt).toISOString() };
  },
  vaultDelete: async (relativePath) => {
    notes = notes.filter((note) => note.relativePath !== relativePath);
    config = { ...config, pinnedNotes: config.pinnedNotes.filter((path) => path !== relativePath) };
  },
  vaultPin: async (relativePath, pinned) => {
    notes = notes.map((note) => (note.relativePath === relativePath ? { ...note, pinned } : note));
    const pinnedSet = new Set(config.pinnedNotes);
    if (pinned) pinnedSet.add(relativePath);
    else pinnedSet.delete(relativePath);
    config = { ...config, pinnedNotes: [...pinnedSet] };
    return { ...config };
  },
  reportList: async (limit = 50): Promise<SessionReportSummary[]> =>
    sampleReports.slice(0, limit).map((report) => ({ ...report.summary })),
  reportRead: async (id) => {
    const found = sampleReports.find((report) => report.summary.id === id);
    if (!found) throw new Error(`Relatório não encontrado: ${id}`);
    return found;
  },
  openReportsDir: async () => {},
};
