import assert from "node:assert/strict";
import { fileURLToPath } from "node:url";
import { test } from "node:test";
import { createElement, type FunctionComponent } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { runnerImport, type Plugin } from "vite";
import { DEFAULT_CONFIG, type SessionDiagnostic } from "../src/shared/types.ts";
import { createMockEngine } from "../src/hud/mock.ts";

const totals = {
  turns: 3, actions: 2, actionFailures: 0, actionCancellations: 0, pointFallbacks: 0, unchangedActions: 0,
  confirmations: 0, confirmationRejections: 0, takeovers: 0, disconnects: 0, memoryRecalls: 0, memorySaves: 0,
  inputTokens: 0, outputTokens: 0, estimatedUsd: null, droppedEvents: 0,
};

// A screen is rendered to HTML with a fake store, so no app, window or backend is needed.
async function screen(file: string, name: string, props: object = {}, state: object = {}): Promise<string> {
  const store: Plugin = {
    name: "fake-store",
    enforce: "pre",
    resolveId: (id) => (id === "./store.ts" ? "\0store" : null),
    load: (id) => id !== "\0store" ? null : `
      export const useStore = () => (${JSON.stringify(state)});
      export const closeReport = 0, loadReportDetails = 0, openReportsDir = 0, pushToast = 0, readReport = 0, refreshReports = 0;
      export const isReady = () => true, missingEar = () => null, modelProbeKey = () => "", keyStatus = () => ({ tone: "ok", text: "" });`,
  };
  const { module } = await runnerImport<Record<string, FunctionComponent>>(
    fileURLToPath(new URL(`../src/${file}.tsx`, import.meta.url)),
    { configFile: false, logLevel: "error", plugins: [store], oxc: { jsx: { runtime: "automatic" } } },
  );
  return renderToStaticMarkup(createElement(module[name]!, props));
}

function render(extra: Record<string, number>, rest: object = {}): Promise<string> {
  const summary = {
    id: "1_a", startedAt: 1, endedAt: 2000, endReason: "user_stop", provider: "gemini", model: "m",
    durationMs: 1999, actions: 2, frictionCount: 0, estimatedUsd: null, mdPath: "",
  };
  const report = { schemaVersion: 1, summary, totals: { ...totals, ...extra }, diagnostics: [], events: [], markdown: "", ...rest };
  return screen("settings/ReportsSection", "ReportsSection", {}, { reports: [summary], report });
}

test("a report shows who solved each request, without zero entries", async () => {
  const html = await render({ localCommands: 1, localFallbacks: 0, modelRequests: 4, loopBlocked: 2 });
  assert.match(html, /Quem resolveu cada pedido/);
  assert.match(html, /No computador<\/span><strong[^>]*>1 pedido</);
  assert.match(html, /Enviados ao modelo<\/span><strong[^>]*>4 pedidos</);
  assert.match(html, /Repetições bloqueadas<\/span><strong[^>]*>2</);
  assert.doesNotMatch(html, /tentados antes/);
});

test("a request handed to the model is shown as part of what went to the model", async () => {
  const html = await render({ localCommands: 1, localFallbacks: 2, modelRequests: 4 });
  assert.match(html, /Enviados ao modelo<.*>4 pedidos<.*Desses, tentados antes no computador<[^]*?>2 pedidos</);
});

test("a report does not call an unknown result a success, a failure or a refusal", async () => {
  const event = (kind: string) => ({ atMs: 1, kind });
  const html = await render({ disconnects: 2 }, { events: [event("action_unverified"), event("confirmation_rejected")] });
  assert.match(html, /Ação sem confirmação</);
  assert.match(html, /Confirmação recusada ou sem resposta</);
  assert.match(html, /Reconexões</);
  assert.doesNotMatch(html, /Taxa de sucesso|Desconexões/);
});

test("a v2.1.0 report opens with no routing block and no empty latency rows", async () => {
  const html = await render({});
  assert.match(html, /Sessão de /);
  assert.doesNotMatch(html, /Quem resolveu/);
  assert.doesNotMatch(html, /Sem amostras/);
  assert.match(html, /Sem medições de tempo/);
});

test("a report with a failed action, or with a cause this version does not know, still opens", async () => {
  const knownCodes: SessionDiagnostic["code"][] = ["action_failure", "action_unconfirmed"];
  for (const code of [...knownCodes, "from_a_newer_version"]) {
    const html = await render({}, { diagnostics: [{ code, severity: "warning", count: 1, message: "Uma ação falhou." }] });
    assert.match(html, /Uma ação falhou\./);
  }
});

const turn = (...actions: object[]) => [{ id: "1", atMs: 0, userText: "abre o site", modelText: "", actions }];

test("the history never says an action was done, or will be done, when that is not so", async () => {
  const history = turn(...["failed", "cancelled", "pending"].map((status) => ({ label: "Abrir o site", status })));
  const live = await screen("hud/HistoryDrawer", "HistoryDrawer", { history, running: true });
  assert.doesNotMatch(live, />Fiz</);
  assert.match(live, /Falhou.*Cancelado.*Vou fazer/);
  const over = await screen("hud/HistoryDrawer", "HistoryDrawer", { history, running: false });
  assert.match(over, /Falhou.*Cancelado.*Não confirmado/);
});

test("the history shows what changed in words", async () => {
  const evidence = ["frame_diff", "browser_url_verified", "from_a_newer_version"];
  const html = await screen("hud/HistoryDrawer", "HistoryDrawer", {
    history: turn({ label: "Abrir o site", status: "ok", evidence }), running: true,
  });
  assert.match(html, /a tela mudou<.*o endereço abriu</);
  for (const tag of evidence) assert.ok(!html.includes(tag), tag);
});

const snap = (extra: object) => ({ phase: "listening", muted: false, confirm: null, history: [], usage: {}, ...extra });
const strip = (extra: object, props: object = {}) =>
  screen("hud/FlightStrip", "FlightStrip", { engine: {}, snap: snap(extra), hotkey: "Ctrl+Space", paletteHotkey: "", ...props });

test("the strip says it is listening only while the microphone is open", async () => {
  const held = { captureMode: "ptt" };
  assert.match(await strip({}, { captureMode: "vad" }), />Ouvindo</);
  assert.match(await strip({ pttActive: true }, held), />Ouvindo</);
  const html = await strip({}, held);
  assert.match(html, />Segure para falar</);
  assert.doesNotMatch(html, /Ouvindo/);
});

test("the strip asks only when LowFly waits for an answer", async () => {
  const confirm = { id: "1", kind: "send", title: "Posso enviar?", detail: "Oi", autoAt: null, totalMs: 3000 };
  assert.match(await strip({ phase: "confirming", confirm }), />Posso continuar\?</);
  const counting = await strip({ phase: "confirming", confirm: { ...confirm, autoAt: Date.now() + 3000 } });
  assert.match(counting, />Vou continuar</);
  for (const kind of ["pay", "other"] as const) {
    const neverAuto = await strip({ phase: "confirming", confirm: { ...confirm, kind, autoAt: Date.now() + 3000 } });
    assert.match(neverAuto, />Posso continuar\?</);
  }
});

test("a question says which answers count, and asks for none by voice when the microphone is off", async () => {
  const request = { id: "1", kind: "pay", title: "Posso pagar?", detail: "Comprar", autoAt: null, totalMs: 3000 };
  const card = (props: object) => screen("hud/HudCards", "ConfirmCard", { request, leaving: false, ...props });
  assert.match(await card({ muted: false }), /ou diga “sim” ou “não”/);
  assert.doesNotMatch(await card({ muted: true }), /diga|falando/);
  for (const kind of ["pay", "other"] as const) {
    const neverAuto = await card({ muted: false, request: { ...request, kind, autoAt: Date.now() + 3000 } });
    assert.match(neverAuto, /ou diga “sim” ou “não”/);
    assert.doesNotMatch(neverAuto, /Executa automaticamente/);
    assert.equal(createMockEngine(`?state=confirming&kind=${kind}`).getSnapshot().confirm?.autoAt, null);
  }
});

const chips = (extra: object, config: object = {}, responseMode = "both") =>
  screen("hud/HudChips", "HudChips", { snap: snap(extra), config: { ...DEFAULT_CONFIG, ...config }, modelName: "m", responseMode, somActive: false });

test("the chips say that LowFly does not hear while the Windows voice speaks", async () => {
  const windowsVoice = { provider: "ollama" };
  assert.match(await chips({ aecActive: true }, windowsVoice), /É assim com a voz do Windows\..*>Não ouve enquanto fala</);
  const hears = [chips({}), chips({}, { provider: "groq" }), chips({}, windowsVoice, "text"), chips({ phase: "off" }, windowsVoice)];
  for (const html of await Promise.all(hears)) assert.doesNotMatch(html, /Não ouve/);
});

test("the chips say in words that LowFly cannot hear or act", async () => {
  assert.match(await chips({ aecActive: false }), /Enquanto fala, o LowFly não ouve você\..*>Não ouve enquanto fala</);
  const blind = await chips({ guardError: "Input safety guard is unavailable." });
  assert.match(blind, /não clica nem digita.*>Ações bloqueadas</);
  assert.doesNotMatch(blind, /Input safety|Guard/);
});

const settings = (file: string, name: string, extra: object = {}) =>
  screen(`settings/${file}`, name, {}, { config: { ...DEFAULT_CONFIG, ...extra } });

test("the voice picker names the voice LowFly will really use", async () => {
  const local = await settings("ModelSection", "VoicePicker", { provider: "ollama", ttsVoice: "auto" });
  assert.match(local, /voz do Windows, sem internet/);
  const neural = { provider: "ollama", ttsVoice: "pt-BR-ThalitaMultilingualNeural" };
  assert.match(await settings("ModelSection", "VoicePicker", neural), /Voz neural natural via Edge/);
});

test("a voice setting says where it changes nothing", async () => {
  const html = await settings("Sections", "VoiceSection");
  assert.match(html, /Não muda a voz do Gemini Live, do GPT Realtime nem a do Windows/);
  assert.match(html, /O Gemini Live e o GPT Realtime não usam o limiar/);
  assert.match(html, /Ainda não vale para Gemini Live, GPT Realtime e Segurar para falar/);
  assert.doesNotMatch(html, /quando você fala acima do limiar/);
});

test("a dictation style promises only what it does to the text", async () => {
  const message = await settings("Sections", "VoiceSection", { dictationStyle: "message" });
  assert.match(message, /Arruma os espaços e põe maiúscula no começo das frases\./);
  const email = await settings("Sections", "VoiceSection", { dictationStyle: "email" });
  assert.match(email, /Pula uma linha depois da saudação e antes da despedida\./);
  assert.doesNotMatch(message + email, /pontuação|parágrafos/);
});

test("the confirmation choices promise only what LowFly does", async () => {
  const html = await settings("Sections", "ControlSection");
  assert.match(html, /Só pergunta antes de ler o que você copiou/);
  assert.match(html, /pagamento, comando \(terminal, Executar ou Explorer\), link longo, passo arriscado de rotina falada/);
  assert.match(html, /se você falar nesse tempo, ele espera o seu sim/);
  assert.match(html, /abre link longo ou roda comando no terminal, no Executar ou no Explorer/);
  assert.doesNotMatch(html, /Para pagar, ou se você falar nesse tempo/);
  assert.doesNotMatch(html, /O resto faz direto/);
});

test("the input monitor is not called broken while LowFly is off", async () => {
  const state = (lastError: string | null) => screen("settings/Sections", "GuardState", { guard: { hooked: false, lastError } });
  assert.match(await state(null), /Liga junto com o LowFly/);
  assert.match(await state("hook_install_failed"), /Inativo: hook_install_failed/);
});

test("without the input monitor the settings say that LowFly cannot act", async () => {
  const guard = { hooked: false, lastError: "hook_install_failed" };
  const state = { config: DEFAULT_CONFIG, guard, reports: [], modelProbes: {}, checks: {} };
  const overview = await screen("settings/OverviewSection", "OverviewSection", {}, state);
  assert.match(overview, /Monitor de mouse e teclado com erro.*não clica nem digita/);
  assert.match(await screen("settings/App", "LiveStatusPill", {}, state), /Ações bloqueadas/);
});

test("the privacy text matches where keys are kept and the name of the tab", async () => {
  const html = await settings("Sections", "AboutSection");
  assert.match(html, /criptografadas pelo Windows/);
  assert.match(html, /4 últimos caracteres/);
  assert.match(html, /Com “Somente local”, em Voz &amp; Ditado, o LowFly só se conecta a este computador\./);
  assert.doesNotMatch(html, /impedir qualquer envio/);
});

test("a kept dictation gives no cause that may be wrong", async () => {
  const html = await screen("hud/HudCards", "DictationDraftCard", { draft: "Oi" });
  assert.match(html, /Não consegui inserir o texto inteiro/);
  assert.doesNotMatch(html, /O foco mudou/);
});
