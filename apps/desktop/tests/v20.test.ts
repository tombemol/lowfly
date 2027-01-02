import assert from "node:assert/strict";
import { test } from "node:test";
import { classifyTool, createActionLoop } from "../src/engine/action-loop.ts";
import { createCascadeBrain } from "../src/engine/cascade/index.ts";
import { createLlm } from "../src/engine/cascade/llm.ts";
import { formatTtsRate, prefersLocalTts } from "../src/engine/cascade/tts.ts";
import { createDictationController, formatDictation } from "../src/engine/dictation.ts";
import { createOpenAiBrain } from "../src/engine/openai.ts";
import { matchLocalCommand } from "../src/engine/reflex.ts";
import { spokenAnswer } from "../src/engine/session.ts";
import { describeToolName, toAction, TOOLS } from "../src/engine/tools.ts";
import { activeModel, defaultChatGptModel } from "../src/providers/catalog.ts";
import { percentile } from "../src/shared/format.ts";
import { isResponseMode, nextResponseMode, responseModePatch } from "../src/shared/responseMode.ts";
import {
  DEFAULT_CONFIG,
  type AppConfig,
  type BrainEvents,
  type HttpChunk,
  type HttpRequest,
  type Net,
  type ToolCall,
  type WsEvent,
} from "../src/shared/types.ts";

const tick = (ms = 20) => new Promise((resolve) => setTimeout(resolve, ms));

// ---------------------------------------------------------------- reflex.ts

test("reflex: matches PT/EN/ES commands and enabled routines; rejects questions, negations, quotes, compounds", () => {
  const cfg: AppConfig = {
    ...DEFAULT_CONFIG,
    routines: [
      { id: "r1", name: "Modo Trabalho", trigger: "modo trabalho", enabled: true, steps: [{ kind: "open_app", name: "Code" }] },
      { id: "r2", name: "Desativada", trigger: "modo jogo", enabled: false, steps: [{ kind: "open_app", name: "Steam" }] },
    ],
  };

  assert.deepEqual(matchLocalCommand("aumenta o volume", cfg)?.kind, "action");
  assert.deepEqual(matchLocalCommand("volume up", cfg), { kind: "action", action: { kind: "system", action: "volume_up" }, label: "Aumentando o volume" });
  assert.deepEqual(matchLocalCommand("sube el volumen", cfg)?.kind, "action");
  assert.deepEqual(matchLocalCommand("pausa a música", cfg)?.kind, "action");
  assert.deepEqual(matchLocalCommand("next track", cfg)?.kind, "action");
  assert.deepEqual(matchLocalCommand("minimizar ventana", cfg)?.kind, "action");
  assert.deepEqual(matchLocalCommand("volume em 45%", cfg), {
    kind: "action",
    action: { kind: "system", action: "volume_set", value: 45 },
    label: "Volume em 45%",
  });
  assert.deepEqual(matchLocalCommand("set volume to 80", cfg)?.kind, "action");
  assert.deepEqual(matchLocalCommand("modo ditado", cfg), { kind: "dictation", active: true, label: "Iniciando ditado" });
  assert.deepEqual(matchLocalCommand("stop dictation", cfg), { kind: "dictation", active: false, label: "Parando ditado" });
  assert.deepEqual(matchLocalCommand("cancela", cfg), { kind: "cancel", label: "Cancelado" });
  assert.deepEqual(matchLocalCommand("modo trabalho", cfg)?.kind, "routine");

  for (const rejected of [
    "aumenta o volume?",
    "não aumenta o volume",
    "nao pausa",
    "never mute",
    "don't pause",
    'diz "aumenta o volume"',
    "aumenta o volume e depois pausa",
    "volume up and then skip",
    "modo jogo",
    "volume 150",
  ]) {
    assert.equal(matchLocalCommand(rejected, cfg), null, `expected null for: ${rejected}`);
  }
});

// ---------------------------------------------------------------- dictation.ts

test("dictation: in an e-mail the name stays on the line of its greeting", () => {
  assert.equal(formatDictation("Bom dia, João. Segue o contrato. Abraços, Tom", "email"), "Bom dia, João.\n\nSegue o contrato.\n\nAbraços, Tom.");
  assert.equal(formatDictation("Oi, preciso de ajuda. Obrigado", "email"), "Oi,\n\nPreciso de ajuda.\n\nObrigado.");
});

test("dictation: formatDictation styles, protected tokens, and focus-guarded insertion", async () => {
  const tokens = "https://lowfly.dev/v2?ok=1 Ana.Silva@Example.COM C:\\Users\\Ada\\notes.txt `myFunc_v2` camelCaseVar snake_case_id 42.5";
  const literal = formatDictation(`  oi   ${tokens}  `, "literal");
  assert.equal(literal, `oi ${tokens}`);

  const message = formatDictation(`oi   ${tokens} , tudo bem ?   vamos testar .`, "message");
  assert.equal(message, `Oi ${tokens}, tudo bem? Vamos testar.`);

  const email = formatDictation(
    "oi Ana, segue o link https://lowfly.dev/v2 e o arquivo C:\\Temp\\a.txt. obrigado João",
    "email",
  );
  assert.match(email, /^Oi Ana,\n\nSegue o link https:\/\/lowfly\.dev\/v2 e o arquivo C:\\Temp\\a\.txt\.\n\nObrigado João\.$/);

  let currentHwnd = 101;
  const insertedCalls: { text: string; paste: boolean; expectedHwnd: number | null }[] = [];
  const ctrl = createDictationController({
    foregroundHwnd: async () => currentHwnd,
    dictateInsert: async (text, paste, expectedHwnd) => {
      insertedCalls.push({ text, paste, expectedHwnd });
      return { ok: true, inserted: true, focusedWindow: "Notepad", reason: null };
    },
  });

  await ctrl.begin();
  currentHwnd = 202;
  const blocked = await ctrl.finish("olá mundo", "message", true);
  assert.deepEqual(blocked, { ok: false, inserted: false, text: "Olá mundo", focusedWindow: null, reason: "focus_changed" });
  assert.equal(insertedCalls.length, 0);

  await ctrl.begin();
  const ok = await ctrl.finish("olá mundo", "message", true);
  assert.deepEqual(ok, { ok: true, inserted: true, text: "Olá mundo", focusedWindow: "Notepad", reason: null });
  assert.equal(insertedCalls.length, 1);

  currentHwnd = 0;
  assert.equal(await ctrl.begin(), null);
  currentHwnd = 303;
  const noTarget = await ctrl.finish("não inserir sem alvo", "literal", true);
  assert.deepEqual(noTarget, { ok: false, inserted: false, text: "não inserir sem alvo", focusedWindow: null, reason: "no_target" });
  assert.equal(insertedCalls.length, 1);

  const retry = await ctrl.insertDraft(noTarget.text, true);
  assert.deepEqual(retry, { ok: true, inserted: true, text: "não inserir sem alvo", focusedWindow: "Notepad", reason: null });
  assert.equal(insertedCalls[1]?.expectedHwnd, 303);
});

// ---------------------------------------------------------------- responseMode.ts

test("responseMode: cycling, type guard, and config patches", () => {
  assert.equal(nextResponseMode("both"), "voice");
  assert.equal(nextResponseMode("voice"), "text");
  assert.equal(nextResponseMode("text"), "both");

  assert.equal(isResponseMode("both"), true);
  assert.equal(isResponseMode("voice"), true);
  assert.equal(isResponseMode("text"), true);
  assert.equal(isResponseMode("audio"), false);
  assert.equal(isResponseMode(null), false);

  const offVoice: AppConfig = { ...DEFAULT_CONFIG, voiceReplies: "off" };
  assert.deepEqual(responseModePatch(offVoice, "both"), { responseMode: "both", captions: true, voiceReplies: "short" });
  assert.deepEqual(responseModePatch(offVoice, "voice"), { responseMode: "voice", captions: false, voiceReplies: "short" });
  assert.deepEqual(responseModePatch(offVoice, "text"), { responseMode: "text", captions: true });
});

// ---------------------------------------------------------------- tools.ts

test("tools: describeToolName never undefined, hover & SoM validation, coordinate guards, read_clipboard cap", () => {
  for (const name of ["click", "hover", "type", "key", "press", "highlight", "unknown_xyz", ""]) {
    const pt = describeToolName(name, "pt-BR");
    const en = describeToolName(name, "en-US");
    assert.equal(typeof pt, "string");
    assert.ok(pt.length > 0);
    assert.equal(typeof en, "string");
    assert.ok(en.length > 0);
  }

  assert.deepEqual(toAction("hover", { id: 4, frame_id: 2, monitor: 1 }), { kind: "hover", id: 4, frameId: 2, monitor: 1 });
  assert.deepEqual(toAction("click", { id: 7, frame_id: 3, monitor: 0 }), { kind: "click", id: 7, frameId: 3, monitor: 0, button: "left", count: 1 });

  assert.equal(typeof toAction("click", { x: 100 }), "string");
  assert.equal(typeof toAction("hover", { y: 200 }), "string");
  assert.equal(typeof toAction("click", { x: 1001, y: 10 }), "string");
  assert.equal(typeof toAction("click", { x: -1, y: 10 }), "string");

  const clipboardTool = TOOLS.find((t) => t.name === "read_clipboard");
  assert.ok(clipboardTool);
  assert.match(clipboardTool.description, /4000/);
  const maxCharsDesc = ((clipboardTool.parameters.properties as Record<string, { description?: string }>).max_chars?.description ?? "");
  assert.match(maxCharsDesc, /4000/);
});

// ---------------------------------------------------------------- action-loop.ts

test("action-loop: point_at is guide, canonical key ordering, 5-step ring, evidence postconditions", () => {
  assert.equal(classifyTool("point_at"), "guide");
  assert.equal(classifyTool("show_guide"), "guide");
  assert.equal(classifyTool("dismiss_guide"), "guide");

  const loop = createActionLoop();
  loop.setGoal("test");
  const k1 = loop.actionKey({ id: "1", name: "click", args: { b: 2, a: { y: 1, x: 2 } } }, "Win", "f1");
  const k2 = loop.actionKey({ id: "2", name: "click", args: { a: { x: 2, y: 1 }, b: 2 } }, "Win", "f1");
  assert.equal(k1, k2);

  for (let i = 0; i < 5; i++) {
    assert.equal(loop.checkBefore({ id: `c${i}`, name: "click", args: { x: i, y: i } }, "Win", "f1").allowed, true);
  }
  const blocked = loop.checkBefore({ id: "dup", name: "click", args: { x: 0, y: 0 } }, "Win", "f1");
  assert.equal(blocked.allowed, false);
  if (!blocked.allowed) assert.equal(blocked.reasonCode, "loop_blocked");

  assert.equal(loop.checkBefore({ id: "c5", name: "click", args: { x: 5, y: 5 } }, "Win", "f1").allowed, true);
  assert.equal(loop.checkBefore({ id: "c0-again", name: "click", args: { x: 0, y: 0 } }, "Win", "f1").allowed, true);

  const uia = loop.buildVerification({ ok: true, detail: "ok", yielded: false, changed: false, ms: 10, evidence: ["uia_value_changed"] });
  assert.deepEqual(uia.evidence, ["uia"]);
  assert.equal(uia.postcondition, "met");

  const diffOnly = loop.buildVerification({ ok: true, detail: "ok", yielded: false, changed: true, ms: 10 });
  assert.deepEqual(diffOnly.evidence, ["frame_diff"]);
  assert.equal(diffOnly.postcondition, "unknown");

  const noEvidence = loop.buildVerification({ ok: true, detail: "ok", yielded: false, changed: false, ms: 10 });
  assert.equal(noEvidence.postcondition, "not_met");

  const openedDifferentWindow = loop.buildVerification(
    { ok: true, detail: "opened link", yielded: false, changed: false, ms: 10, evidence: ["window_changed"] },
    undefined,
    undefined,
    "open_url",
  );
  assert.equal(openedDifferentWindow.postcondition, "unknown");
  assert.deepEqual(openedDifferentWindow.evidence, ["focus"]);
});

test("action-loop: one failed unchanged action grants one retry of the same key", () => {
  const loop = createActionLoop();
  loop.setGoal("click the save button");
  const first = loop.checkBefore({ id: "1", name: "click", args: { target: "Save" } }, "Editor", "f1");
  assert.equal(first.allowed, true);
  if (!first.allowed) return;

  loop.allowOneRetry(first.key);
  const retry = loop.checkBefore({ id: "2", name: "click", args: { target: "Save" } }, "Editor", "f1");
  assert.equal(retry.allowed, true);
  if (!retry.allowed) return;

  loop.allowOneRetry(retry.key); // a second action_failed cannot grant another retry
  const third = loop.checkBefore({ id: "3", name: "click", args: { target: "Save" } }, "Editor", "f1");
  assert.equal(third.allowed, false);
  if (!third.allowed) assert.equal(third.reasonCode, "loop_blocked");
});

// ---------------------------------------------------------------- providers/catalog.ts

test("catalog: chatgpt activeModel uses openaiChatgptModel / defaultChatGptModel without leaking models.openai", () => {
  const base: AppConfig = {
    ...DEFAULT_CONFIG,
    provider: "openai",
    openaiAuth: "chatgpt",
    models: { ...DEFAULT_CONFIG.models, openai: "gpt-realtime-2.1" },
    openaiChatgptModel: null,
  };
  assert.equal(activeModel(base).id, defaultChatGptModel());
  assert.equal(activeModel({ ...base, models: { openai: "gpt-6-luna" }, openaiChatgptModel: null }).id, defaultChatGptModel());
  assert.equal(activeModel({ ...base, openaiChatgptModel: "gpt-6-luna" }).id, "gpt-6-luna");
  assert.equal(activeModel({ ...base, openaiChatgptModel: "gpt-realtime-2.1" }).id, defaultChatGptModel());
  assert.equal(activeModel({ ...base, openaiAuth: "key", models: { openai: "gpt-realtime-2.1" }, openaiChatgptModel: "gpt-6-luna" }).id, "gpt-realtime-2.1");
});

// ---------------------------------------------------------------- engine/openai.ts (P0-07)

test("openai (P0-07): malformed function_call arguments not dispatched on response.done and emit malformed_arguments", async () => {
  const sent: Record<string, unknown>[] = [];
  const calls: ToolCall[] = [];
  let onEvent: (e: WsEvent) => void = () => {};
  const say = (msg: Record<string, unknown>) => onEvent({ type: "message", text: JSON.stringify(msg) });

  const net = {
    async socket(_url: string, _init: unknown, handler: (e: WsEvent) => void) {
      onEvent = handler;
      setTimeout(() => say({ type: "session.created", session: { id: "s1" } }), 1);
      return {
        send(raw: string) {
          const msg = JSON.parse(raw) as Record<string, unknown>;
          sent.push(msg);
          if (msg.type === "session.update") setTimeout(() => say({ type: "session.updated", session: {} }), 1);
        },
        close() {},
      };
    },
  } as unknown as Net;

  const events = new Proxy({} as BrainEvents, {
    get: (_t, name: string) => (val: unknown) => {
      if (name === "toolCalls") calls.push(...(val as ToolCall[]));
    },
  });

  const brain = createOpenAiBrain({
    provider: "openai",
    model: "gpt-realtime-2.1",
    voice: "marin",
    endpoint: null,
    language: "pt-BR",
    systemPrompt: "sys",
    tools: [],
    events,
    net,
    config: { ...DEFAULT_CONFIG, provider: "openai" },
  });

  await brain.connect();
  await tick();
  say({ type: "response.created", response: { id: "r1" } });
  say({
    type: "response.output_item.done",
    item: { type: "function_call", call_id: "bad_1", name: "click", arguments: '{"target":' },
  });
  say({ type: "response.done", response: { id: "r1", status: "completed", output: [] } });
  await tick();

  assert.deepEqual(calls, []);
  const created = sent.filter((m) => m.type === "conversation.item.create").map((m) => m.item as Record<string, unknown>);
  const badOutput = created.find((item) => item.type === "function_call_output" && item.call_id === "bad_1");
  assert.ok(badOutput);
  assert.equal(JSON.parse(String(badOutput.output)).reason_code, "malformed_arguments");
  assert.equal(sent.filter((m) => m.type === "response.create").length, 1);
  brain.close();
});

// ---------------------------------------------------------------- engine/cascade/llm.ts (P0-07 / P1-38)

test("cascade/llm: rejects malformed tool JSON and 3xx redirects", async () => {
  const malformedNet = {
    async stream(_req: HttpRequest, onChunk: (c: HttpChunk) => void) {
      setTimeout(() => {
        onChunk({ type: "head", status: 200 });
        onChunk({
          type: "chunk",
          text: `data: ${JSON.stringify({ choices: [{ index: 0, delta: { tool_calls: [{ index: 0, id: "c1", function: { name: "click", arguments: "{bad" } }] }, finish_reason: "tool_calls" }] })}\n\ndata: [DONE]\n\n`,
        });
        onChunk({ type: "end" });
      }, 0);
      return { cancel() {} };
    },
  } as unknown as Net;

  const llmMalformed = createLlm({
    provider: "openai",
    model: "gpt-6.1-terra",
    endpoint: "https://api.openai.com/v1",
    systemPrompt: "sys",
    tools: [],
    net: malformedNet,
  });
  await assert.rejects(llmMalformed.run([{ role: "user", text: "oi", image: null }], () => {}).done, (err: Error & { explained?: { fix: string | null } }) => {
    assert.match(err.message, /comando com defeito/);
    assert.equal(err.explained?.fix, "retry");
    return true;
  });

  const redirectNet = {
    async stream(_req: HttpRequest, onChunk: (c: HttpChunk) => void) {
      setTimeout(() => {
        onChunk({ type: "head", status: 302 });
        onChunk({ type: "end" });
      }, 0);
      return { cancel() {} };
    },
  } as unknown as Net;

  const llmRedirect = createLlm({
    provider: "openai",
    model: "gpt-6.1-terra",
    endpoint: "https://api.openai.com/v1",
    systemPrompt: "sys",
    tools: [],
    net: redirectNet,
  });
  await assert.rejects(llmRedirect.run([{ role: "user", text: "oi", image: null }], () => {}).done, (err: Error & { explained?: { fix: string | null } }) => {
    assert.match(err.message, /redirecionamento inesperado \(HTTP 302\)/);
    assert.equal(err.explained?.fix, "settings");
    return true;
  });
});

// ---------------------------------------------------------------- engine/cascade/tts.ts (P1-28)

test("cascade/tts: prefersLocalTts honors localOnly=true and formatTtsRate clamps -99..+99%", () => {
  assert.equal(prefersLocalTts({ ...DEFAULT_CONFIG, provider: "openai", ttsVoice: "pt-BR-ThalitaMultilingualNeural", localOnly: true }), true);
  assert.equal(prefersLocalTts({ ...DEFAULT_CONFIG, provider: "openai", ttsVoice: "auto", localOnly: false }), false);

  assert.equal(formatTtsRate(undefined), "+6%");
  assert.equal(formatTtsRate(-200), "-99%");
  assert.equal(formatTtsRate(200), "+99%");
  assert.equal(formatTtsRate(0), "+0%");
  assert.equal(formatTtsRate(-15.4), "-15%");
});

// ---------------------------------------------------------------- engine/cascade/index.ts (P1-35, P1-36)

test("cascade/index: exact tool-result ID matching and stripResultImage on nested image keys", async () => {
  const requests: HttpRequest[] = [];
  let reqCount = 0;
  const net = {
    async stream(req: HttpRequest, onChunk: (c: HttpChunk) => void) {
      requests.push(req);
      reqCount += 1;
      const body =
        reqCount === 1
          ? `data: ${JSON.stringify({
              choices: [
                {
                  index: 0,
                  delta: {
                    tool_calls: [{ index: 0, id: "call_live_1", function: { name: "click", arguments: '{"target":"OK"}' } }],
                  },
                  finish_reason: "tool_calls",
                },
              ],
            })}\n\ndata: [DONE]\n\n`
          : `data: ${JSON.stringify({ choices: [{ index: 0, delta: { content: "Pronto." }, finish_reason: "stop" }] })}\n\ndata: [DONE]\n\n`;
      setTimeout(() => {
        onChunk({ type: "head", status: 200 });
        onChunk({ type: "chunk", text: body });
        onChunk({ type: "end" });
      }, 0);
      return { cancel() {} };
    },
  } as unknown as Net;

  const calls: ToolCall[] = [];
  let ended = false;
  const events: BrainEvents = {
    ready: () => {},
    userSpeaking: () => {},
    userText: () => {},
    modelText: () => {},
    audio: () => {},
    speak: () => {},
    interrupted: () => {},
    toolCalls: (c) => calls.push(...c),
    toolCancelled: () => {},
    turnEnd: () => {
      ended = true;
    },
    usage: () => {},
    failed: (msg) => {
      throw new Error(`unexpected failure: ${msg}`);
    },
  };

  const b = createCascadeBrain({
    provider: "openai",
    model: "gpt-6.1-terra",
    voice: null,
    endpoint: null,
    language: "pt-BR",
    systemPrompt: "sys",
    tools: [],
    events,
    net,
    config: { ...DEFAULT_CONFIG, provider: "openai" },
    sleep: async () => {},
  });

  await b.connect();
  b.sendText("clica ok");
  await tick(30);
  assert.equal(calls.length, 1);

  // Stale or extra IDs are ignored.
  b.sendToolResults([{ id: "stale_id", name: "click", output: { ok: true } }]);
  b.sendToolResults([
    { id: "call_live_1", name: "click", output: { ok: true } },
    { id: "extra_id", name: "click", output: { ok: true } },
  ]);
  await tick(20);
  assert.equal(requests.length, 1);
  assert.equal(ended, false);

  // Exact ID match proceeds and strips top-level and nested `image` keys from history.
  b.sendToolResults([
    {
      id: "call_live_1",
      name: "click",
      image: "TOP_IMAGE",
      fullFrame: "FULL_FRAME",
      output: { ok: true, nested: { image: "NESTED_IMAGE", keep: "yes" }, items: [{ image: "ARR_IMG", id: 1 }] },
    } as never,
  ]);
  await tick(30);
  assert.equal(requests.length, 2);
  assert.equal(ended, true);

  const secondReq = JSON.parse(requests[1]!.body ?? "{}") as { messages: { role: string; content?: string }[] };
  const toolMsg = secondReq.messages.find((m) => m.role === "tool");
  assert.ok(toolMsg);
  const parsedOutput = JSON.parse(toolMsg.content ?? "{}") as { ok: boolean; nested: Record<string, unknown>; items: Record<string, unknown>[] };
  assert.equal(parsedOutput.nested.keep, "yes");
  assert.equal("image" in parsedOutput.nested, false);
  assert.equal("image" in parsedOutput.items[0]!, false);
  assert.ok(!toolMsg.content?.includes("TOP_IMAGE"));
  assert.ok(!toolMsg.content?.includes("NESTED_IMAGE"));
  b.close();
});

// ---------------------------------------------------------------- engine/session.ts (P0-01)

test("session (P0-01): spokenAnswer mixed-polarity and anchored irreversible confirmations", () => {
  assert.equal(spokenAnswer("sim, mas não manda", "send"), false);
  assert.equal(spokenAnswer("no, go ahead", "send"), false);
  assert.equal(spokenAnswer("talvez sim", "send"), null);
  assert.equal(spokenAnswer("pode mandar?", "send"), null);
  assert.equal(spokenAnswer("sim pode mandar", "send"), true);

  assert.equal(spokenAnswer("apaga", "delete"), true);
  assert.equal(spokenAnswer("pode mandar", "delete"), null);
  assert.equal(spokenAnswer("não apaga", "delete"), false);

  assert.equal(spokenAnswer("confirmo", "pay"), true);
  assert.equal(spokenAnswer("pode pagar agora", "pay"), true);
  assert.equal(spokenAnswer("ok", "pay"), null);

  assert.equal(spokenAnswer("sim", "other"), true);
  assert.equal(spokenAnswer("sim mas espera", "other"), false);
});

// ---------------------------------------------------------------- shared/format.ts

test("format: percentile computes linear interpolation accurately for p50 and p95", () => {
  assert.equal(percentile([], 50), null);
  assert.equal(percentile([42], 50), 42);
  assert.equal(percentile([42], 95), 42);
  assert.equal(percentile([10, 20, 30, 40], 50), 25);
  assert.equal(percentile([10, 20, 30], 50), 20);
  const actions = [115, 74, 92, 61, 88, 130, 95, 102, 240];
  const p50 = percentile(actions, 50)!;
  const p95 = percentile(actions, 95)!;
  assert.equal(p50, 95);
  assert.ok(p95 > p50 && p95 <= 240, `expected p95 (${p95}) > p50 (${p50}) and <= 240`);
  assert.equal(Math.round(p95), 196);
});
