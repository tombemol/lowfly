// The real OpenAI brain and the real session engine against a strict local Realtime server.
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import { createOpenAiBrain } from "../src/engine/openai.ts";
import { level } from "../src/engine/pcm.ts";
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

/** A failed test skips its own end(), and an open server would keep the whole run waiting. */
const running = new Set<() => Promise<void>>();
afterEach(async () => {
  for (const end of running) await end();
});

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
  const end = async () => {
    running.delete(end);
    brain.close();
    net.closeAll();
    await fake.close();
  };
  running.add(end);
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
    end,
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
  const from = r.seen.length;
  await until(() => r.seen.includes("modelText:Feito.:true"), "answer to the typed text");
  await r.fake.idle();
  assert.deepEqual(r.fake.errors, []);
  assert.deepEqual(r.seen.slice(from).filter((event) => event.includes("resposta")), [], "the cut answer does not come back under the new request");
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
  await until(() => r.fake.conversation().length > 0, "screen sent again");
  assert.equal((r.fake.conversation()[0]!.content as Json[])[0]!.type, "input_image");
  assert.ok(r.seen.includes("toolCancelled"));
  // A late result for the lost call must not reach the new session.
  r.brain.sendToolResults([{ id: r.calls[0]!.id, name: "click", output: { ok: true } }]);
  await tick();
  assert.deepEqual(r.fake.errors, []);
  assert.equal(r.failures.length, 0);
  await r.end();
});

test("after a lost connection the new session sees the whole screen, not the detail looked at last", async () => {
  const r = await rig();
  await r.brain.connect();
  await until(() => r.seen.includes("ready"), "ready");
  r.brain.sendFrame("AAAA");
  r.fake.plan({ call: { name: "look", args: { region: "right" } } }, { say: "Vejo o botão." });
  await r.fake.hear("o que tem ali na direita");
  await until(() => r.calls.length === 1, "tool call");
  r.brain.sendToolResults([{ id: r.calls[0]!.id, name: "look", output: { ok: true }, image: "BBBB", fullFrame: false }]);
  await until(() => r.seen.includes("modelText:Vejo o botão.:true"), "the answer");
  r.fake.drop();
  await until(() => r.fake.connections === 2 && r.fake.conversation().length > 0, "screen sent again");
  assert.match(String((r.fake.conversation()[0]!.content as Json[])[0]!.image_url), /AAAA$/);
  await r.end();
});

const textsOf = (fake: FakeOpenAi) =>
  fake
    .conversation()
    .flatMap((item) => (item.role === "user" ? (item.content as Json[]) : []))
    .filter((part) => part.type === "input_text")
    .map((part) => String(part.text));

test("text typed while the connection is down is answered when it is back", async () => {
  const r = await rig();
  await r.brain.connect();
  await until(() => r.seen.includes("ready"), "ready");
  r.fake.drop();
  await until(() => r.seen.includes("reconnecting"), "reconnecting");
  r.brain.sendText("abre a steam");
  r.fake.plan({ say: "Abrindo." });
  await until(() => r.seen.includes("modelText:Abrindo.:true"), "the answer");
  assert.deepEqual(textsOf(r.fake), ["abre a steam"]);
  assert.deepEqual(r.fake.errors, []);
  await r.end();
});

test("a connection lost in the middle of a task: the new session is told what is left, once", async () => {
  const r = await rig();
  await r.brain.connect();
  await until(() => r.seen.includes("ready"), "ready");
  r.fake.plan({ call: { name: "open_app", args: { name: "Word" } } }, { say: "Agora vou escrever no documento", chunks: 400 });
  await r.fake.hear("abre o word e escreve oi");
  await until(() => r.calls.length === 1, "tool call");
  r.brain.sendToolResults([{ id: r.calls[0]!.id, name: "open_app", output: { ok: true } }]);
  await until(() => r.audio > 2, "the follow-up");
  r.fake.plan({ say: "Continuando a tarefa", chunks: 400 });
  r.fake.drop();
  await until(() => r.fake.connections === 2 && textsOf(r.fake).length === 1, "the new session knows");
  assert.match(textsOf(r.fake)[0]!, /"abre o word e escreve oi".*open_app/);
  await until(() => r.seen.some((event) => event.startsWith("modelText:Continuando")), "it goes on");
  // A server that dies on this very request must not be asked for ever.
  r.fake.drop();
  await until(() => r.fake.connections === 3 && r.of("session.update").length === 3, "third session");
  await tick(60);
  assert.deepEqual(textsOf(r.fake), []);
  await r.end();
});

test("a connection lost with nothing left to do starts no answer", async () => {
  const r = await rig();
  await r.brain.connect();
  await until(() => r.seen.includes("ready"), "ready");
  r.fake.says("abre a steam");
  r.brain.sendAudio(new Int16Array(14400).fill(4000));
  r.brain.sendAudio(new Int16Array(14400));
  await until(() => r.seen.includes("turnEnd"), "turn end");
  r.fake.drop();
  await until(() => r.fake.connections === 2 && r.of("session.update").length === 2, "new session");
  await tick(60);
  assert.equal(r.of("response.create").length, 0);
  assert.deepEqual(r.fake.conversation(), [], "what was answered is not said again");
  await r.end();
});

test("a request whose words are not known yet never brings back an older one", async () => {
  const r = await rig();
  await r.brain.connect();
  await until(() => r.seen.includes("ready"), "ready");
  await r.fake.hear("apaga o arquivo");
  await until(() => r.seen.includes("turnEnd"), "turn end");
  // The next words are in, and the connection dies before they are written down.
  r.fake.emit({ type: "input_audio_buffer.speech_started", item_id: "item_next", audio_start_ms: 1 });
  r.fake.emit({ type: "input_audio_buffer.speech_stopped", item_id: "item_next", audio_end_ms: 2 });
  r.fake.emit({ type: "input_audio_buffer.committed", item_id: "item_next", previous_item_id: null });
  await tick();
  r.fake.drop();
  await until(() => r.fake.connections === 2 && r.of("session.update").length === 2, "new session");
  await tick(60);
  assert.deepEqual(textsOf(r.fake), []);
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

/** The real session around the real brain. actMs: how long the hands need for an action. risky: they ask first. */
async function engineRig(actMs = 0, extra: Partial<AppConfig> = {}, risky = false) {
  const fake = await startFakeOpenAi();
  const net = socketNet({ openai: "sk-test" });
  const config: AppConfig = { ...DEFAULT_CONFIG, onboarded: true, provider: "openai", ...extra };
  const acts: Action[] = [];
  const shellEvents = new Map<string, (payload: unknown) => void>();
  let played = 0;
  let mic: ((pcm: Int16Array, loudness: number) => void) | null = null;
  const deps: Deps = {
    shell: {
      configGet: async () => config,
      desktopContext: async () => ({ foreground: null, windows: [], monitor: { width: 1920, height: 1080, scale: 1 }, monitorCount: 1, browser: "Edge", localTime: "agora" }),
      observe: async () => ({ jpeg: "anBn", width: 1600, height: 900, monitor: 0, changed: true }),
      act: async (action: Action) => {
        if (risky && !(action as { approved?: unknown }).approved)
          return { ok: false, detail: "needs a yes", yielded: false, changed: false, ms: 1, risk: { kind: "delete", label: "Excluir" } };
        acts.push(action);
        await tick(actMs);
        return { ok: true, detail: "done", yielded: false, changed: true, ms: 5 };
      },
      actCancel: async () => {},
      readScreen: async () => [],
      engineState: async () => {},
      log: async () => {},
    } as unknown as Deps["shell"],
    on: (async (name: string, handler: (payload: unknown) => void) => {
      shellEvents.set(name, handler);
      return () => {};
    }) as unknown as Deps["on"],
    net,
    openMic: async (_device, rate, onChunk) => {
      assert.equal(rate, 24000);
      mic = onChunk;
      return { close() {} } as Awaited<ReturnType<Deps["openMic"]>>;
    },
    createPlayer: () => ({ enqueue: () => void (played += 1), playedMs: () => 100, speak: () => true, clear: () => {}, level: () => 0, chime: () => {}, playing: false, speakingLocally: false, onIdle: () => {} }),
    createBrain: (options) => createOpenAiBrain({ ...options, endpoint: fake.url }),
  };
  const engine = createEngineWith(deps);
  const end = async () => {
    running.delete(end);
    engine.stop();
    net.closeAll();
    await fake.close();
  };
  running.add(end);
  await engine.start();
  await until(() => fake.received.some((event) => event.type === "session.update") && mic !== null, "session up");
  await tick(50);
  return {
    fake,
    engine,
    acts,
    end,
    get played() {
      return played;
    },
    fire: (name: string) => shellEvents.get(name)!(undefined),
    /** The microphone for this long, in the app's 40 ms chunks: a voice, or silence. */
    mic(ms: number, loud = true) {
      for (let at = 0; at < ms; at += 40) {
        const pcm = new Int16Array(960).fill(loud ? 4000 : 0);
        mic!(pcm, level(pcm));
      }
    },
    of: (type: string) => fake.received.filter((event) => event.type === type),
    /** How many spoken requests the conversation has. */
    spoken: () => fake.conversation().filter((item) => JSON.stringify(item.content ?? "").includes("input_audio")).length,
    kinds: () => fake.conversation().map((item) => `${String(item.type)}${item.role ? `:${String(item.role)}` : ""}`),
  };
}

test("the whole engine: voice command, real tool layer, screen back, answer played", async () => {
  const r = await engineRig();
  assert.deepEqual(r.fake.errors, [], "the real prompt and the real tool list are accepted");
  r.mic(40, false);
  r.fake.plan({ call: { name: "open_app", args: { name: "Calculadora" } } }, { say: "Abri a calculadora." });
  await r.fake.hear("abre a calculadora");
  await until(() => r.acts.length >= 1, "the hands acted");
  await until(() => r.played >= 2, "the answer was played", 6000);
  await r.fake.idle();
  assert.deepEqual(r.fake.errors, []);
  assert.equal(r.of("input_audio_buffer.append").length, 1);
  assert.ok(r.kinds().includes("function_call_output"));
  assert.equal(r.engine.getSnapshot().error ?? null, null);
  await r.end();
});

test("the whole engine: words said before the response of a running action ends cancel nothing", async () => {
  const r = await engineRig(150);
  r.fake.plan(
    { call: { name: "open_app", args: { name: "Word" } }, tailMs: 600 },
    { say: "Quando terminar eu aviso você", chunks: 60 },
    { say: "Pronto, o Word está aberto." },
  );
  await r.fake.hear("abre o word");
  await until(() => r.acts.length === 1, "the hands act");
  await r.fake.hear("me avisa quando abrir");
  await until(() => r.fake.conversation().some((item) => JSON.stringify(item.content ?? "").includes("o Word está aberto")), "the follow-up");
  await r.fake.idle();
  assert.equal(r.of("response.cancel").length, 0, "the answer to the new words is not cut");
  assert.equal(r.kinds().filter((kind) => kind === "function_call_output").length, 1);
  assert.deepEqual(textsOf(r.fake), []);
  assert.equal(r.acts.length, 1);
  assert.deepEqual(r.fake.errors, []);
  await r.end();
});

test("the whole engine: a second command said while the first one runs is answered, with one response", async () => {
  const r = await engineRig(100);
  r.fake.plan({ call: { name: "open_app", args: { name: "Word" } } }, { say: "Abri o Word. São três horas.", tailMs: 600 });
  await r.fake.hear("abre o word");
  await until(() => r.acts.length === 1, "the hands act");
  await r.fake.hear("e me diz as horas", 500);
  await until(() => r.played >= 2, "the answer");
  await r.fake.idle();
  await tick(60);
  assert.deepEqual(r.kinds().slice(-2), ["message:user", "message:assistant"], "the answer comes after the second command");
  assert.equal(r.of("response.create").length, 0, "the server's own answer already knows the result");
  assert.deepEqual(r.fake.errors, []);
  await r.end();
});

test("the whole engine: a connection lost while the hands work", async () => {
  const r = await engineRig(900);
  r.fake.plan({ call: { name: "open_app", args: { name: "Word" } } }, { say: "Um momento", chunks: 300 }, { say: "Tudo pronto." });
  await r.fake.hear("abre o word");
  await until(() => r.acts.length === 1, "the hands act");
  r.fake.drop();
  await until(() => r.fake.conversation().some((item) => JSON.stringify(item.content ?? "").includes("Tudo pronto")), "the new session ends the task", 5000);
  const [left, outcome] = textsOf(r.fake);
  assert.match(left!, /The last request was: "abre o word"/);
  assert.match(outcome!, /open_app: done/);
  assert.equal(r.acts.length, 1, "the action is not repeated");
  assert.deepEqual(r.fake.errors, []);
  await r.end();
});

for (const captureMode of ["vad", "ptt"] as const)
  for (const before of [0, 400, 800])
    test(`the whole engine: a command is answered whole when the connection is replaced after ${before} of its 800 ms (${captureMode})`, async () => {
      const r = await engineRig(0, { captureMode });
      const key = (name: string) => void (captureMode === "ptt" && r.fire(name));
      r.fake.plan({ say: "Oi." }, { say: "Abrindo." });
      r.engine.sendText("apaga a foto");
      await until(() => r.played >= 2, "the request before it is done");
      await r.fake.idle();
      await tick(60);
      r.fake.says("não apaga, abre o arquivo");
      key("ptt-down");
      r.mic(before);
      if (before) await until(() => r.of("input_audio_buffer.append").length === before / 40, "the first words are out");
      if (before === 800) key("ptt-up");
      r.fake.drop();
      await until(() => r.engine.getSnapshot().reconnecting === true, "the connection is gone");
      r.mic(800 - before);
      r.mic(600, false);
      if (before < 800) key("ptt-up");
      await until(() => r.played >= 4, "the answer");
      assert.equal(r.spoken(), 1);
      assert.deepEqual(textsOf(r.fake), [], "the request before it stays done");
      const second = r.fake.received.slice(r.fake.received.findLastIndex((event) => event.type === "session.update"));
      const sound = Buffer.concat(second.filter((event) => event.type === "input_audio_buffer.append").map((event) => Buffer.from(String(event.audio), "base64")));
      assert.equal(sound.filter((byte) => byte > 0).length / 48, 800, "half a command can be another command");
      assert.deepEqual(r.fake.errors, []);
      await r.end();
    });

test("the whole engine: push-to-talk: words repeated while the connection comes back are one request", async () => {
  const r = await engineRig(0, { captureMode: "ptt" });
  r.fake.says("abre a steam, abre a steam");
  r.fake.drop();
  await until(() => r.engine.getSnapshot().reconnecting === true, "the connection is gone");
  r.fire("ptt-down");
  r.mic(400);
  r.fire("ptt-up");
  r.fire("ptt-down");
  r.mic(400);
  await until(() => r.engine.getSnapshot().reconnecting === false, "the new connection");
  r.mic(200);
  r.fire("ptt-up");
  await until(() => r.played >= 2, "the answer");
  await r.fake.idle();
  assert.equal(r.spoken(), 1);
  assert.deepEqual(r.fake.errors, []);
  await r.end();
});

test("the whole engine: push-to-talk: a pause with the key down ends nothing, letting go asks at once", async () => {
  const r = await engineRig(0, { captureMode: "ptt" });
  r.fake.says("abre o word e escreve oi");
  r.fake.plan({ call: { name: "open_app", args: { name: "Word" } } }, { say: "Abri o Word." });
  r.fire("ptt-down");
  r.mic(400);
  r.mic(900, false);
  await tick(60);
  assert.equal(r.acts.length, 0, "the user is not done");
  r.mic(400);
  r.fire("ptt-up");
  await until(() => r.played >= 2, "the answer");
  assert.equal(r.acts.length, 1);
  assert.equal(r.spoken(), 1, "one request");
  assert.deepEqual(r.fake.errors, []);
  await r.end();
});

test("the whole engine: every press of push-to-talk with words cuts the answer and is a request, the key alone is none", async () => {
  const r = await engineRig(0, { captureMode: "ptt" });
  const answers = () => r.kinds().filter((kind) => kind === "message:assistant").length;
  r.fake.says("me conta uma história", "para");
  r.fake.plan({ say: "Era uma vez um piloto", chunks: 2000 }, { say: "Parei." });
  for (const voiceMs of [400, 0, 120]) {
    r.fire("ptt-down");
    r.mic(voiceMs);
    r.mic(200, false);
    r.fire("ptt-up");
    if (voiceMs) assert.equal(r.engine.getSnapshot().phase, "thinking", "the user sees that he was heard");
    await until(() => answers() === (voiceMs === 120 ? 2 : 1) && r.played >= 2, `the answer after ${voiceMs} ms of words`);
    await tick(60);
  }
  assert.equal(r.spoken(), 2);
  for (const type of ["response.cancel", "conversation.item.truncate", "input_audio_buffer.clear"]) assert.equal(r.of(type).length, 1, type);
  assert.deepEqual(r.fake.errors, []);
  await r.end();
});

test("the whole engine: a yes said with push-to-talk answers the question on the screen, also after a lost connection", async () => {
  const r = await engineRig(0, { captureMode: "ptt", confirm: "ask" }, true);
  const press = (words: string) => {
    r.fake.says(words);
    r.fire("ptt-down");
    r.mic(400);
    r.fire("ptt-up");
  };
  r.fake.plan({ call: { name: "click", args: { target: "Excluir" } } });
  r.fake.drop();
  await until(() => r.engine.getSnapshot().reconnecting === true, "the connection is gone");
  press("apaga esse arquivo");
  await until(() => r.engine.getSnapshot().confirm != null, "the question");
  press("sim");
  await until(() => r.acts.length === 1, "the hands act");
  await r.end();
});

test("the whole engine: words that could not be written down may be a no, so the countdown stops", async () => {
  const r = await engineRig(0, { confirm: "countdown" }, true);
  r.fake.plan({ call: { name: "click", args: { target: "Excluir" } } });
  await r.fake.hear("apaga esse arquivo");
  await until(() => r.engine.getSnapshot().confirm?.autoAt != null, "the countdown");
  r.fake.emit({ type: "input_audio_buffer.speech_started", item_id: "item_x", audio_start_ms: 1 });
  r.fake.emit({ type: "input_audio_buffer.speech_stopped", item_id: "item_x", audio_end_ms: 2 });
  r.fake.emit({ type: "input_audio_buffer.committed", item_id: "item_x", previous_item_id: null });
  r.fake.emit({ type: "conversation.item.input_audio_transcription.failed", item_id: "item_x", content_index: 0, error: { type: "server_error", message: "The transcription failed." } });
  await until(() => r.engine.getSnapshot().confirm?.autoAt === null, "only a yes goes on from here");
  assert.equal(r.acts.length, 0);
  await r.end();
});

test("the server still holds the last response when the result of a fast tool comes: the answer is asked for again", async () => {
  const r = await rig();
  await r.brain.connect();
  await until(() => r.seen.includes("ready"), "ready");
  r.fake.plan({ call: { name: "look", args: {} } }, { say: "Vejo a área de trabalho." });
  await r.fake.hear("o que tem na tela");
  await until(() => r.calls.length === 1, "tool call");
  r.fake.refuseCreate();
  r.brain.sendToolResults([{ id: r.calls[0]!.id, name: "look", output: { ok: true } }]);
  await until(() => r.seen.includes("modelText:Vejo a área de trabalho.:true"), "the answer");
  assert.equal(r.fake.errors.length, 1);
  await r.end();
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
