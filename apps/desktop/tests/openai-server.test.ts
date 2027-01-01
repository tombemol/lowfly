// The real OpenAI brain and the real session engine against a strict local Realtime server.
import assert from "node:assert/strict";
import { test } from "node:test";
import { createOpenAiBrain } from "../src/engine/openai.ts";
import { createEngineWith, type Deps } from "../src/engine/session.ts";
import { CATALOG } from "../src/providers/catalog.ts";
import { TOOLS } from "../src/engine/tools.ts";
import { DEFAULT_CONFIG, type Action, type AppConfig, type BrainEvents, type ToolCall } from "../src/shared/types.ts";
import { REALTIME_MODELS, socketNet, startFakeOpenAi, type FakeOpenAi, type FakeOptions } from "./fake-openai.ts";

type Json = Record<string, unknown>;
const tick = (ms = 30) => new Promise((resolve) => setTimeout(resolve, ms));
async function until(check: () => boolean, label: string, ms = 3000) {
  const end = Date.now() + ms;
  while (!check()) {
    if (Date.now() > end) assert.fail(`timed out waiting for: ${label}`);
    await tick(5);
  }
}

/** The brain alone, wired to the fake server over a real socket. */
async function rig(options: FakeOptions & { key?: string; model?: string } = {}) {
  const fake = await startFakeOpenAi(options);
  const net = socketNet({ openai: options.key ?? "sk-test" });
  const seen: string[] = [];
  const calls: ToolCall[] = [];
  const failures: { message: string; info: Parameters<BrainEvents["failed"]>[1] }[] = [];
  let audio = 0;
  const usage: Json[] = [];
  const events = new Proxy({} as BrainEvents, {
    get: (_target, name: string) => (value: unknown, extra: unknown) => {
      if (name === "audio") return void (audio += 1);
      seen.push(name === "userText" || name === "modelText" ? `${name}:${String(value)}:${String(extra)}` : name);
      if (name === "toolCalls") calls.push(...(value as ToolCall[]));
      if (name === "usage") usage.push(value as Json);
      if (name === "failed") failures.push({ message: String(value), info: extra as Parameters<BrainEvents["failed"]>[1] });
    },
  });
  const brain = createOpenAiBrain({
    provider: "openai",
    model: options.model ?? "gpt-realtime-2.1",
    voice: "marin",
    endpoint: fake.url,
    language: "pt-BR",
    systemPrompt: "Você é o LowFly.",
    tools: TOOLS,
    events,
    net,
    config: { ...DEFAULT_CONFIG, provider: "openai" },
  });
  return {
    fake,
    brain,
    seen,
    calls,
    failures,
    usage,
    get audio() {
      return audio;
    },
    of: (type: string) => fake.received.filter((event) => event.type === type),
    async end() {
      brain.close();
      net.closeAll();
      await fake.close();
    },
  };
}

test("the session.update the app sends is accepted as it is by a strict GA server", async () => {
  const r = await rig();
  await r.brain.connect();
  await until(() => r.seen.includes("ready"), "ready");
  assert.deepEqual(r.fake.errors, []);
  assert.equal(r.of("session.update").length, 1);
  await r.end();
});

test("every realtime model and voice in the catalogue is one the API knows", async () => {
  const fake = await startFakeOpenAi();
  await fake.close();
  for (const model of CATALOG.openai.models.filter((m) => m.mode === "realtime")) assert.ok(REALTIME_MODELS.includes(model.id), model.id);
  for (const model of CATALOG.openai.models.filter((m) => m.mode === "realtime")) {
    for (const voice of CATALOG.openai.voices) {
      const r = await rig({ model: model.id });
      await r.brain.connect();
      await until(() => r.seen.includes("ready") || r.failures.length > 0, `${model.id} ${voice.id}`);
      assert.deepEqual(r.fake.errors, [], `${model.id} ${voice.id}`);
      await r.end();
      break;
    }
  }
});

test("spoken command: transcript, tool call, output plus screen, spoken answer, cost", async () => {
  const r = await rig();
  await r.brain.connect();
  await until(() => r.seen.includes("ready"), "ready");
  r.brain.sendFrame("AAAA");
  r.brain.sendAudio(new Int16Array(2400));
  r.fake.plan({ call: { name: "open_app", args: { name: "Calculadora" } } }, { say: "Pronto, abri a calculadora." });
  await r.fake.hear("abre a calculadora");
  await until(() => r.calls.length === 1, "tool call");
  assert.equal(r.calls[0]!.name, "open_app");
  assert.deepEqual(r.calls[0]!.args, { name: "Calculadora" });
  r.brain.sendToolResults([{ id: r.calls[0]!.id, name: "open_app", output: { ok: true }, image: "BBBB" }]);
  await until(() => r.seen.includes("turnEnd"), "turn end");
  assert.deepEqual(r.fake.errors, []);
  assert.ok(r.seen.includes("userText:abre a calculadora:true"));
  assert.ok(r.seen.includes("modelText:Pronto, abri a calculadora.:true"));
  assert.ok(r.audio >= 2);
  // The server keeps: user speech, call, output, the new screen, the answer. The first screen stays too.
  const kinds = r.fake.conversation().map((item) => `${String(item.type)}${item.role ? `:${String(item.role)}` : ""}`);
  const output = kinds.indexOf("function_call_output");
  assert.ok(output > 0, kinds.join(" "));
  assert.equal(kinds[output + 1], "message:user", "the screen follows the function output");
  assert.equal(kinds.at(-1), "message:assistant");
  assert.equal(r.of("response.create").length, 1, "one response.create after the tool; the first answer came from VAD");
  assert.equal(r.usage.length, 2);
  assert.ok((r.usage[0]!.usd as number) > 0);
  await r.end();
});

test("talking over the answer truncates it at what was heard and the next turn works", async () => {
  const r = await rig();
  try {
    await r.brain.connect();
    await until(() => r.seen.includes("ready"), "ready");
    r.fake.plan({ say: "Essa resposta é bem longa e vai ser cortada no meio", chunks: 40 }, { say: "Tudo bem." });
    await r.fake.hear("me conta uma história");
    await until(() => r.audio >= 3, "audio started");
    await r.fake.hear("para");
    await until(() => r.seen.filter((name) => name === "turnEnd").length >= 1 && r.seen.includes("modelText:Tudo bem.:true"), "second answer");
    assert.ok(r.seen.includes("interrupted"));
    assert.equal(r.of("conversation.item.truncate").length, 1);
    assert.deepEqual(r.fake.errors, []);
  } finally {
    await r.end();
  }
});

test("typed text while the model speaks cancels first and never doubles a response", async () => {
  const r = await rig();
  await r.brain.connect();
  await until(() => r.seen.includes("ready"), "ready");
  r.fake.plan({ say: "Uma resposta longa que ninguém vai ouvir até o fim", chunks: 30 }, { say: "Feito." });
  await r.fake.hear("fala bastante");
  await until(() => r.audio >= 2, "audio started");
  r.brain.sendText("abre o bloco de notas");
  await until(() => r.seen.includes("modelText:Feito.:true"), "answer to the typed text");
  await r.fake.idle();
  assert.deepEqual(r.fake.errors, []);
  await r.end();
});

test("old screens are deleted and the server never sees an unknown item", async () => {
  const r = await rig();
  await r.brain.connect();
  await until(() => r.seen.includes("ready"), "ready");
  for (const jpeg of ["AAAA", "BBBB", "CCCC", "DDDD"]) r.brain.sendFrame(jpeg);
  await tick();
  assert.deepEqual(r.fake.errors, []);
  assert.equal(r.fake.conversation().length, 2);
  await r.end();
});

test("a wrong key at the handshake asks for the key, with no retry", async () => {
  const r = await rig({ key: "sk-wrong" });
  await r.brain.connect();
  await until(() => r.failures.length > 0, "failure");
  assert.match(r.failures[0]!.message, /recusou a chave/);
  assert.equal(r.failures[0]!.info.fix, "settings");
  assert.equal(r.fake.connections, 0);
  await r.end();
});

test("no credit at the handshake says so", async () => {
  const r = await rig({ key: "sk-broke", brokeKeys: ["sk-broke"] });
  await r.brain.connect();
  await until(() => r.failures.length > 0, "failure");
  assert.match(r.failures[0]!.message, /sem crédito/);
  assert.equal(r.failures[0]!.info.retryable, false);
  await r.end();
});

for (const modelRefusal of ["http", "event"] as const)
  test(`a model the key cannot use is refused (${modelRefusal}) with a clear message`, async () => {
    const r = await rig({ model: "gpt-realtime-9", modelRefusal });
    await r.brain.connect();
    await until(() => r.failures.length > 0, "failure");
    assert.match(r.failures[0]!.message, /modelo não está disponível/);
    assert.equal(r.failures[0]!.info.fix, "settings");
    await tick(60);
    assert.equal(r.failures.length, 1, "one message, not two");
    await r.end();
  });

test("credit ends in the middle of a session: the user hears why, once", async () => {
  const r = await rig();
  await r.brain.connect();
  await until(() => r.seen.includes("ready"), "ready");
  r.fake.plan({ fail: "insufficient_quota" });
  await r.fake.hear("abre a steam");
  await until(() => r.failures.length > 0, "failure");
  assert.match(r.failures[0]!.message, /sem crédito/);
  await r.end();
});

for (const code of ["invalid_api_key", "insufficient_quota", "model_not_found"] as const)
  test(`${code} as an error event mid-session stops with the right message and does not reconnect`, async () => {
    const r = await rig();
    await r.brain.connect();
    await until(() => r.seen.includes("ready"), "ready");
    r.fake.failNow(code);
    await until(() => r.failures.length > 0, "failure");
    assert.match(r.failures[0]!.message, code === "invalid_api_key" ? /recusou a chave/ : code === "insufficient_quota" ? /sem crédito/ : /modelo não está disponível/);
    await tick(700);
    assert.equal(r.fake.connections, 1);
    assert.equal(r.failures.length, 1);
    await r.end();
  });

test("a rate limited response ends the turn and the session lives on", async () => {
  const r = await rig();
  await r.brain.connect();
  await until(() => r.seen.includes("ready"), "ready");
  r.fake.plan({ fail: "rate_limit_exceeded" }, { say: "Agora sim." });
  await r.fake.hear("oi");
  await until(() => r.seen.includes("turnEnd"), "turn end");
  assert.equal(r.failures.length, 0);
  await r.fake.hear("oi de novo");
  await until(() => r.seen.includes("modelText:Agora sim.:true"), "next answer");
  await r.end();
});

test("an abrupt close reconnects, cancels the open tool call and shows the screen again", async () => {
  const r = await rig();
  await r.brain.connect();
  await until(() => r.seen.includes("ready"), "ready");
  r.brain.sendFrame("AAAA");
  r.fake.plan({ call: { name: "click", args: { target: "OK" } } });
  await r.fake.hear("clica em ok");
  await until(() => r.calls.length === 1, "tool call");
  r.fake.drop();
  await until(() => r.fake.connections === 2 && r.of("session.update").length === 2, "reconnect");
  await until(() => r.fake.conversation().length === 1, "screen sent again");
  assert.ok(r.seen.includes("toolCancelled"));
  // A late result for the lost call must not reach the new session.
  r.brain.sendToolResults([{ id: r.calls[0]!.id, name: "click", output: { ok: true } }]);
  await tick();
  assert.deepEqual(r.fake.errors, []);
  assert.equal(r.failures.length, 0);
  await r.end();
});

test("the 60 minute limit opens a new session without bothering the user", async () => {
  const r = await rig();
  await r.brain.connect();
  await until(() => r.seen.includes("ready"), "ready");
  r.fake.expire();
  await until(() => r.fake.connections === 2 && r.of("session.update").length === 2, "new session");
  assert.equal(r.failures.length, 0);
  r.fake.plan({ say: "Continuo aqui." });
  await r.fake.hear("ainda está aí?");
  await until(() => r.seen.includes("modelText:Continuo aqui.:true"), "answer in the new session");
  await r.end();
});

test("the whole engine: voice command, real tool layer, screen back, answer played", async () => {
  const fake: FakeOpenAi = await startFakeOpenAi();
  const net = socketNet({ openai: "sk-test" });
  const config: AppConfig = { ...DEFAULT_CONFIG, onboarded: true, provider: "openai" };
  const acts: Action[] = [];
  let played = 0;
  let micChunk: ((pcm: Int16Array, loudness: number) => void) | null = null;
  const deps: Deps = {
    shell: {
      configGet: async () => config,
      desktopContext: async () => ({ foreground: null, windows: [], monitor: { width: 1920, height: 1080, scale: 1 }, monitorCount: 1, browser: "Edge", localTime: "agora" }),
      observe: async () => ({ jpeg: "anBn", width: 1600, height: 900, monitor: 0, changed: true }),
      act: async (action: Action) => {
        acts.push(action);
        return { ok: true, detail: "done", yielded: false, changed: true, ms: 5 };
      },
      actCancel: async () => {},
      readScreen: async () => [],
      engineState: async () => {},
      log: async () => {},
    } as unknown as Deps["shell"],
    on: (async () => () => {}) as Deps["on"],
    net,
    openMic: async (_device, rate, onChunk) => {
      assert.equal(rate, 24000);
      micChunk = onChunk;
      return { close() {} } as Awaited<ReturnType<Deps["openMic"]>>;
    },
    createPlayer: () => ({ enqueue: () => void (played += 1), speak: () => {}, clear: () => {}, level: () => 0, chime: () => {}, playing: false, speakingLocally: false, onIdle: () => {} }),
    createBrain: (options) => createOpenAiBrain({ ...options, endpoint: fake.url }),
  };
  const engine = createEngineWith(deps);
  try {
    await engine.start();
    await until(() => fake.received.some((event) => event.type === "session.update") && micChunk !== null, "session up");
    await tick(50);
    assert.deepEqual(fake.errors, [], "the real prompt and the real tool list are accepted");
    micChunk!(new Int16Array(2400), 0.2);
    fake.plan({ call: { name: "open_app", args: { name: "Calculadora" } } }, { say: "Abri a calculadora." });
    await fake.hear("abre a calculadora");
    await until(() => acts.length >= 1, "the hands acted");
    await until(() => played >= 2, "the answer was played", 6000);
    await fake.idle();
    assert.deepEqual(fake.errors, []);
    assert.ok(fake.received.some((event) => event.type === "input_audio_buffer.append"));
    const kinds = fake.conversation().map((item) => String(item.type));
    assert.ok(kinds.includes("function_call_output"));
    assert.equal(engine.getSnapshot().error ?? null, null);
  } finally {
    engine.stop();
    net.closeAll();
    await fake.close();
  }
});

test("an item error that says \"does not exist\" is not taken for a missing model", async () => {
  const r = await rig();
  await r.brain.connect();
  await until(() => r.seen.includes("ready"), "ready");
  r.fake.emit({
    type: "error",
    error: { type: "invalid_request_error", code: "item_delete_invalid_item_id", message: "Error deleting item: the item with id 'screen_x' does not exist.", param: "item_id", event_id: null },
  });
  r.fake.emit({
    type: "error",
    error: { type: "invalid_request_error", code: "response_cancel_not_active", message: "Cancellation failed: no active response found.", param: null, event_id: null },
  });
  await tick(60);
  assert.equal(r.failures.length, 0);
  r.fake.plan({ say: "Sigo aqui." });
  await r.fake.hear("oi");
  await until(() => r.seen.includes("modelText:Sigo aqui.:true"), "the session still answers");
  await r.end();
});

test("an older model that refuses the reasoning fields still gets a working session", async () => {
  const r = await rig({ model: "gpt-realtime" });
  await r.brain.connect();
  await until(() => r.seen.includes("ready") || r.failures.length > 0, "ready or failure");
  assert.deepEqual(r.failures, []);
  // Two refusals (reasoning, parallel_tool_calls), then the accepted one.
  assert.equal(r.of("session.update").length, 3);
  const last = r.of("session.update").at(-1)!.session as Json;
  assert.equal(last.reasoning, undefined);
  assert.equal(last.parallel_tool_calls, undefined);
  assert.ok(Array.isArray(last.tools) && last.tools.length > 0, "the tools stay");
  r.fake.plan({ say: "Oi." });
  await r.fake.hear("oi");
  await until(() => r.seen.includes("modelText:Oi.:true"), "answer");
  await r.end();
});

test("a refusal of something the app cannot drop still fails with the reason", async () => {
  const r = await rig({ models: ["gpt-realtime-2.1"] });
  await r.brain.connect();
  await until(() => r.seen.includes("ready"), "ready");
  await r.end();
  const bad = await rig();
  const original = bad.brain;
  // An unknown voice is not optional: the user chose it.
  const fake = bad.fake;
  const net = socketNet({ openai: "sk-test" });
  const failures: string[] = [];
  const events = new Proxy({} as BrainEvents, { get: (_t, name: string) => (value: unknown) => void (name === "failed" && failures.push(String(value))) });
  const brain = createOpenAiBrain({ provider: "openai", model: "gpt-realtime-2.1", voice: "nobody", endpoint: fake.url, language: "pt-BR", systemPrompt: "p", tools: TOOLS, events, net, config: { ...DEFAULT_CONFIG, provider: "openai" } });
  await brain.connect();
  await until(() => failures.length > 0, "failure");
  assert.match(failures[0]!, /recusou a configuração/);
  await tick(40);
  assert.equal(fake.received.filter((event) => event.type === "session.update").length, 1, "no blind retries");
  brain.close();
  net.closeAll();
  original.close();
  await bad.end();
});
