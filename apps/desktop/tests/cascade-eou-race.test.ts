import assert from "node:assert/strict";
import { test } from "node:test";
import { createCascadeBrain, hasTrailingConnector, type CascadeOptions } from "../src/engine/cascade/index.ts";
import { DEFAULT_CONFIG, type AppConfig, type BrainEvents, type HttpChunk, type HttpRequest, type HttpResponse, type Net, type ProviderId } from "../src/shared/types.ts";

const wait = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

async function until(check: () => boolean, label: string): Promise<void> {
  for (let i = 0; i < 500; i++) {
    if (check()) return;
    await wait(2);
  }
  throw new Error(`timed out waiting for ${label}`);
}

function tone(ms: number, amplitude = 6500, hz = 220): Int16Array {
  const pcm = new Int16Array((16000 * ms) / 1000);
  for (let i = 0; i < pcm.length; i++) pcm[i] = Math.round(Math.sin((2 * Math.PI * hz * i) / 16000) * amplitude);
  return pcm;
}

function noise(ms: number, amplitude = 20): Int16Array {
  const pcm = new Int16Array((16000 * ms) / 1000);
  let seed = 9981;
  for (let i = 0; i < pcm.length; i++) {
    seed = (seed * 1103515245 + 12345) & 0x7fffffff;
    pcm[i] = Math.round(((seed / 0x7fffffff) * 2 - 1) * amplitude);
  }
  return pcm;
}

function feed(brain: { sendAudio(pcm: Int16Array): void }, pcm: Int16Array): void {
  for (let i = 0; i < pcm.length; i += 320) brain.sendAudio(pcm.subarray(i, i + 320));
}

function fakeNet(sttDelayMs = 0, transcript = "abre a janela", modelBody?: string) {
  const requests: HttpRequest[] = [];
  let cancelled = 0;
  const net: Net = {
    async socket() {
      throw new Error("cascade does not use a socket");
    },
    async request(req): Promise<HttpResponse> {
      if (req.method === "GET") return { status: 404, headers: {}, body: "" }; // only opens the connection
      requests.push(req);
      if (req.url.includes("/audio/transcriptions")) {
        if (sttDelayMs) await wait(sttDelayMs);
        return { status: 200, headers: {}, body: JSON.stringify({ text: transcript }) };
      }
      throw new Error(`unexpected request: ${req.url}`);
    },
    async stream(req, onChunk: (chunk: HttpChunk) => void) {
      requests.push(req);
      const body = modelBody ?? `data: ${JSON.stringify({ choices: [{ index: 0, delta: { content: "Resposta antiga." } }] })}\n\ndata: [DONE]\n\n`;
      let stopped = false;
      setTimeout(() => {
        if (stopped) return;
        onChunk({ type: "head", status: 200 });
        onChunk({ type: "chunk", text: body });
        onChunk({ type: "end" });
      }, 0);
      return {
        cancel() {
          stopped = true;
          cancelled++;
        },
      };
    },
  };
  return { net, requests, cancelled: () => cancelled };
}

function rig(extra: Partial<CascadeOptions> = {}, sttDelayMs = 0, transcript = "abre a janela", modelBody?: string) {
  const log: string[] = [];
  const metrics: { kind: string; ms: number }[] = [];
  const eou: number[] = [];
  const inference: number[] = [];
  const netState = fakeNet(sttDelayMs, transcript, modelBody);
  const events: BrainEvents = {
    ready: () => log.push("ready"),
    userSpeaking: (on) => log.push(`speaking:${on}`),
    userText: (text) => log.push(`user:${text}`),
    modelText: (text, final) => {
      if (final) log.push(`model:${text}`);
    },
    audio: () => {},
    speak: () => {},
    interrupted: () => log.push("interrupted"),
    toolCalls: () => log.push("tools"),
    toolCancelled: () => log.push("tools-cancelled"),
    turnEnd: () => log.push("turnEnd"),
    usage: () => {},
    failed: (message) => log.push(`failed:${message}`),
  };
  const provider: ProviderId = "openai";
  const brain = createCascadeBrain({
    provider,
    model: "gpt-6-luna",
    voice: null,
    endpoint: null,
    language: "pt-BR",
    systemPrompt: "test",
    tools: [{ name: "click", description: "click", parameters: { type: "object", properties: {}, required: [] } }],
    events,
    net: netState.net,
    config: { ...DEFAULT_CONFIG, provider, voiceReplies: "off" } as AppConfig,
    onVoiceMetric: (kind, ms) => metrics.push({ kind, ms }),
    onEouCommitted: (ms, modelMs) => {
      eou.push(ms);
      if (modelMs !== undefined) inference.push(modelMs);
    },
    ...extra,
  });
  const sttRequests = () => netState.requests.filter((req) => req.url.includes("/audio/transcriptions"));
  const modelRequests = () => netState.requests.filter((req) => req.url.includes("/chat/completions"));
  return { brain, log, metrics, eou, inference, sttRequests, modelRequests, cancelled: netState.cancelled };
}

test("high-confidence EOU commits once and reuses STT slower than 180 ms", async () => {
  let classify!: (value: { complete: boolean; probability: number; ms: number } | null) => void;
  let calls = 0;
  const delayed = rig({
    eouClassifier: () => {
      calls++;
      return new Promise((resolve) => {
        classify = resolve;
      });
    },
  }, 240);
  feed(delayed.brain, tone(1200));
  feed(delayed.brain, noise(200));
  await until(() => calls === 1 && delayed.sttRequests().length === 1, "pause classifier and STT");
  assert.equal(delayed.modelRequests().length, 0, "no model request before EOU is resolved");
  classify({ complete: true, probability: 0.91, ms: 37 });
  await until(() => delayed.log.includes("turnEnd"), "committed answer");
  assert.equal(delayed.sttRequests().length, 1, "the slow pause transcript is reused at utterance delivery");
  assert.equal(delayed.log.filter((line) => line.startsWith("user:")).length, 1);
  assert.deepEqual(delayed.eou, [200]);
  assert.deepEqual(delayed.inference, [37]);
  const sttMetric = delayed.metrics.find((metric) => metric.kind === "voice_stt_final");
  assert.ok((sttMetric?.ms ?? 0) >= 180, `STT metric should include the slow request, got ${sttMetric?.ms}`);
});

test("a 20 ms transient does not discard the paused STT; low EOU extends to 1150 ms", async () => {
  let onset = 0;
  const r = rig({
    eouClassifier: async () => ({ complete: false, probability: 0.2, ms: 8 }),
    onSpeechOnset: () => onset++,
  });
  feed(r.brain, tone(600));
  feed(r.brain, noise(200));
  await until(() => r.sttRequests().length === 1, "paused STT");
  await wait(10);
  feed(r.brain, noise(20, 5000));
  assert.equal(onset, 1, "one transient does not look like a resumed utterance");
  feed(r.brain, noise(940));
  await until(() => r.log.includes("turnEnd"), "extended EOU commit");
  assert.equal(r.sttRequests().length, 1);
  assert.equal(r.log.filter((line) => line.startsWith("user:")).length, 1);
  assert.equal(onset, 1);
  assert.equal(r.eou.length, 1);
  assert.ok((r.eou[0] ?? 0) >= 1150 && (r.eou[0] ?? 0) <= 1180, `expected extended sample-count silence, got ${r.eou[0]}`);
});

test("confirmed speech resumption invalidates an outstanding EOU result", async () => {
  let resolveFirst!: (value: { complete: boolean; probability: number; ms: number } | null) => void;
  let classifierCalls = 0;
  let onset = 0;
  const r = rig({
    eouClassifier: () => {
      classifierCalls++;
      if (classifierCalls === 1) {
        return new Promise((resolve) => {
          resolveFirst = resolve;
        });
      }
      return Promise.resolve(null);
    },
    onSpeechOnset: () => onset++,
  });
  feed(r.brain, tone(600));
  feed(r.brain, noise(200));
  await until(() => classifierCalls === 1 && r.sttRequests().length === 1, "first pause");
  feed(r.brain, tone(200));
  assert.equal(onset, 2, "speech resumption is reported after confirmation");
  resolveFirst({ complete: true, probability: 0.99, ms: 1 });
  await wait(10);
  assert.deepEqual(r.eou, [], "the obsolete classification cannot commit the utterance");
  feed(r.brain, noise(520));
  await until(() => r.log.includes("turnEnd"), "resumed utterance commit");
  assert.equal(classifierCalls, 2);
  assert.equal(r.sttRequests().length, 2, "a genuinely longer utterance gets one new final transcription");
  assert.equal(r.log.filter((line) => line.startsWith("user:")).length, 1);
  assert.deepEqual(r.eou, [520]);
});

test("quiet for 200 ms is transcribed, for 340 ms asked, for 520 ms answered: with no classifier, a silent one or a broken one", async () => {
  for (const eouClassifier of [undefined, async () => null, () => Promise.reject(new Error("ipc"))]) {
    const r = rig({ eouClassifier });
    feed(r.brain, tone(600));
    feed(r.brain, noise(180));
    assert.equal(r.sttRequests().length, 0);
    feed(r.brain, noise(20));
    assert.equal(r.sttRequests().length, 1);
    await wait(10);
    feed(r.brain, noise(120));
    assert.equal(r.modelRequests().length, 0);
    feed(r.brain, noise(20));
    assert.equal(r.modelRequests().length, 1);
    await wait(10);
    feed(r.brain, noise(160));
    assert.ok(!r.log.some((line) => line.startsWith("user:") || line.startsWith("model:")), "nothing is seen before the end");
    feed(r.brain, noise(20));
    assert.ok(r.log.includes("turnEnd"));
    assert.deepEqual(r.eou, [520]);
  }
});

test("only a sure classifier ends the pause early, and only after enough speech; an open sentence waits longer", async () => {
  for (const [said, speechMs, probability, endMs] of [
    ["abre a janela", 900, 0.91, 200],
    ["abre a janela", 900, 0.85, 520],
    ["abre a janela", 500, 0.99, 520],
    ["abre a janela", 900, 0.3, 1160],
    ["abre a pasta de", 900, 0.99, 1160],
  ] as const) {
    const r = rig({ eouClassifier: async () => ({ complete: true, probability, ms: 1 }) }, 0, said);
    feed(r.brain, noise(420));
    feed(r.brain, tone(speechMs));
    feed(r.brain, noise(200));
    await wait(10);
    feed(r.brain, noise(1000));
    assert.deepEqual(r.eou, [endMs], `"${said}", ${speechMs} ms, ${probability}`);
  }
});

test("an answer that started too early leaves no trace: what the user says next gets the same screen", async () => {
  for (const typed of [false, true]) {
    const r = rig();
    r.brain.sendFrame("SCREEN");
    feed(r.brain, tone(600));
    feed(r.brain, noise(200));
    await wait(10);
    feed(r.brain, noise(140));
    assert.equal(r.modelRequests().length, 1, "the hidden request");
    if (typed) r.brain.sendText("abre a porta");
    else {
      feed(r.brain, tone(400));
      feed(r.brain, noise(520));
    }
    await until(() => r.log.includes("turnEnd"), "the answer");
    const asked = JSON.parse(r.modelRequests().at(-1)?.body ?? "{}").messages.filter((m: { role: string }) => m.role === "user");
    assert.equal(asked.length, 1);
    assert.match(JSON.stringify(asked), typed ? /abre a porta.*SCREEN/ : /abre a janela.*SCREEN/);
    assert.equal(r.log.filter((line) => line.startsWith("model:")).length, 1);
  }
});

test("urgent barge-in still commits immediately when EOU confidence is low", async () => {
  const r = rig({ eouClassifier: async () => ({ complete: false, probability: 0.1, ms: 5 }) }, 0, "para tudo");
  feed(r.brain, tone(600));
  feed(r.brain, noise(200));
  await until(() => r.log.includes("turnEnd"), "urgent utterance commit");
  assert.equal(r.sttRequests().length, 1);
  assert.equal(r.log.filter((line) => line === "user:para tudo").length, 1);
  assert.ok((r.eou[0] ?? 1000) < 300, `urgent text must not wait for extended silence, got ${r.eou[0]}`);
});

test("a hidden tool call waits out a low EOU and is dispatched once, without asking the model again", async () => {
  let resolveClassifier!: (value: { complete: boolean; probability: number; ms: number } | null) => void;
  const toolBody = `data: ${JSON.stringify({ choices: [{ index: 0, delta: { tool_calls: [{ index: 0, id: "spec", type: "function", function: { name: "click", arguments: "{}" } }] } }] })}\n\ndata: [DONE]\n\n`;
  const r = rig({
    eouClassifier: () => new Promise((resolve) => {
      resolveClassifier = resolve;
    }),
  }, 0, "abre a janela", toolBody);
  feed(r.brain, tone(600));
  feed(r.brain, noise(200));
  await until(() => r.sttRequests().length === 1, "pause transcription");
  feed(r.brain, noise(140));
  await until(() => r.modelRequests().length === 1, "speculative tool response");
  await wait(10);
  assert.equal(r.log.filter((line) => line === "tools").length, 0, "tools are not dispatched before EOU commit");
  resolveClassifier({ complete: false, probability: 0.2, ms: 10 });
  await wait(10);
  assert.equal(r.log.filter((line) => line === "tools").length, 0, "incomplete EOU keeps the tool response hidden");
  feed(r.brain, noise(960));
  await until(() => r.log.filter((line) => line === "tools").length === 1, "tool dispatch after committed utterance");
  assert.equal(r.modelRequests().length, 1, "the answer that was ready is used, not paid again");
});

test("local reflex preflight skips speculative LLM and commits the existing reflex once", async () => {
  let preflight = 0;
  let reflex = 0;
  const r = rig({
    canLocalReflex: (text) => {
      preflight++;
      return text === "abre a janela";
    },
    onLocalReflex: (text) => {
      reflex++;
      return text === "abre a janela";
    },
  });
  feed(r.brain, tone(600));
  feed(r.brain, noise(340));
  await until(() => preflight === 1, "local reflex preflight");
  assert.equal(r.modelRequests().length, 0);
  feed(r.brain, noise(180));
  await until(() => r.log.includes("turnEnd"), "local reflex commit");
  assert.equal(preflight, 1);
  assert.equal(reflex, 1);
  assert.equal(r.modelRequests().length, 0);
  assert.equal(r.log.filter((line) => line.startsWith("user:")).length, 1);
});

test("written text goes straight to the model: the session already tried it as a local command", async () => {
  const r = rig({ onLocalReflex: () => assert.fail("a failed shortcut would be tried forever") });
  r.brain.sendText("abre a janela");
  await until(() => r.modelRequests().length === 1, "model request");
  assert.equal(r.log.filter((line) => line.startsWith("user:")).length, 0, "the caption and the turn belong to the session");
});

test("interrupt and close discard stale EOU results and held model answers", async () => {
  for (const action of ["interrupt", "close"] as const) {
    let resolveClassifier!: (value: { complete: boolean; probability: number; ms: number } | null) => void;
    const r = rig({
      eouClassifier: () => new Promise((resolve) => {
        resolveClassifier = resolve;
      }),
    });
    feed(r.brain, tone(600));
    feed(r.brain, noise(200));
    await until(() => r.sttRequests().length === 1, `${action} setup`);
    if (action === "interrupt") r.brain.interrupt();
    else r.brain.close();
    resolveClassifier({ complete: true, probability: 0.99, ms: 3 });
    await wait(20);
    assert.deepEqual(r.eou, [], `${action} invalidates the classifier`);
    assert.equal(r.modelRequests().length, 0);
    assert.equal(r.log.filter((line) => line.startsWith("user:")).length, 0);
  }

  const stale = rig({ eouClassifier: async () => null });
  feed(stale.brain, tone(600));
  feed(stale.brain, noise(340));
  await until(() => stale.modelRequests().length === 1, "speculative model request");
  stale.brain.interrupt();
  stale.brain.close();
  await wait(20);
  assert.equal(stale.log.filter((line) => line.startsWith("model:")).length, 0, "held answer cannot escape after interrupt");
  assert.equal(stale.log.filter((line) => line.startsWith("user:")).length, 0);
});

test("the words of one utterance do not throw away the transcription already running for the next", async () => {
  for (const shortcut of [false, true]) {
    const r = rig({ onLocalReflex: () => shortcut }, 60);
    feed(r.brain, tone(600));
    feed(r.brain, noise(520));
    feed(r.brain, tone(600));
    feed(r.brain, noise(340));
    const heard = () => r.log.filter((line) => line.startsWith("user:")).length;
    await until(() => heard() === 1, "the first utterance, while the second one pauses");
    feed(r.brain, noise(180));
    await until(() => heard() === 2, "the second utterance");
    assert.equal(r.sttRequests().length, 2, `each utterance is paid once (shortcut: ${shortcut})`);
  }
});

test("words are answered in the order they were said, even when the first ones take longer to transcribe", async () => {
  const { net } = fakeNet();
  const replies = [{ text: "abre o bloco", ms: 80 }, { text: "e escreve oi", ms: 0 }];
  const requests: HttpRequest[] = [];
  const r = rig({
    net: {
      ...net,
      async request(req) {
        if (req.method === "GET") return net.request(req);
        const { text, ms } = replies.shift()!;
        await wait(ms);
        return { status: 200, headers: {}, body: JSON.stringify({ text }) };
      },
      stream(req, onChunk) {
        requests.push(req);
        return net.stream(req, onChunk);
      },
    },
  });
  feed(r.brain, tone(600));
  feed(r.brain, noise(520));
  feed(r.brain, tone(600));
  feed(r.brain, noise(200));
  await wait(10);
  feed(r.brain, noise(320));
  await until(() => r.log.includes("turnEnd"), "the answer");
  assert.deepEqual(r.log.filter((line) => line.startsWith("user:")), ["user:abre o bloco", "user:e escreve oi"]);
  assert.deepEqual(userWords(requests.at(-1)), ["abre o bloco", "e escreve oi"]);
});

test("push to talk: a pause with the key held does not send half of the command", async () => {
  for (const transcript of ["abre a janela", "abre a pasta de"]) {
    const config = { ...DEFAULT_CONFIG, provider: "openai", voiceReplies: "off", captureMode: "ptt" } as AppConfig;
    const r = rig({ config }, 0, transcript);
    feed(r.brain, tone(600));
    feed(r.brain, noise(400));
    await until(() => r.sttRequests().length === 1, "transcription during the pause");
    await wait(10);
    feed(r.brain, noise(1600));
    await wait(10);
    assert.deepEqual(r.eou, [], "the key is still down");
    feed(r.brain, tone(600));
    r.brain.commitPtt();
    await until(() => r.log.includes("turnEnd"), "the answer once the key is up");
    assert.equal(r.log.filter((line) => line.startsWith("user:")).length, 1);
  }
});

const CLICK = `data: ${JSON.stringify({ choices: [{ index: 0, delta: { tool_calls: [{ index: 0, id: "c", type: "function", function: { name: "click", arguments: "{}" } }] } }] })}\n\ndata: [DONE]\n\n`;
const clicked = [{ id: "c", name: "click", output: { ok: true } }];
const userWords = (req?: HttpRequest): string[] =>
  JSON.parse(req?.body ?? "{}").messages.flatMap((m: { role: string; content: string }) => (m.role === "user" && typeof m.content === "string" ? [m.content] : []));

test("talking over a task holds its next step: para ends it, noise and local commands let it go on", async () => {
  for (const [said, local, steps] of [["para", true, 1], ["aumenta o volume", true, 2], ["", false, 2], ["clica no outro", false, 2]] as const) {
    const r = rig({ onLocalReflex: () => local }, 0, said, CLICK);
    const clicks = () => r.log.filter((line) => line === "tools").length;
    r.brain.sendText("organiza as pastas");
    await until(() => clicks() === 1, "the first step");
    feed(r.brain, tone(400));
    r.brain.sendToolResults(clicked);
    await wait(10);
    assert.equal(r.modelRequests().length, 1, `"${said}": nothing starts while the user is still talking`);
    feed(r.brain, noise(520));
    await until(() => r.log.includes("speaking:false") && r.sttRequests().length === 1, "the end of speech");
    await wait(20);
    assert.equal(clicks(), steps, `"${said}"`);
    if (said && !local) assert.deepEqual(userWords(r.modelRequests().at(-1)), ["organiza as pastas", said]);
  }
});

test("words said over a running action cut it, and the model gets its result before them", async () => {
  const r = rig({}, 0, "clica no outro", CLICK);
  r.brain.sendText("organiza as pastas");
  await until(() => r.log.includes("tools"), "the action");
  feed(r.brain, tone(400));
  feed(r.brain, noise(200));
  await wait(10);
  feed(r.brain, noise(320));
  await until(() => r.modelRequests().length === 2, "the next request");
  assert.ok(r.log.includes("tools-cancelled"));
  assert.deepEqual(JSON.parse(r.modelRequests()[1]!.body!).messages.map((m: { role: string }) => m.role), ["system", "user", "assistant", "tool", "user"]);
});

test("a result that arrives while the words are still being transcribed waits for them", async () => {
  const r = rig({}, 40, "clica no outro", CLICK);
  r.brain.sendText("organiza as pastas");
  await until(() => r.log.includes("tools"), "the action");
  feed(r.brain, tone(400));
  feed(r.brain, noise(520));
  r.brain.sendToolResults(clicked);
  assert.equal(r.modelRequests().length, 1);
  await until(() => r.modelRequests().length === 2, "the next request");
  assert.deepEqual(userWords(r.modelRequests()[1]), ["organiza as pastas", "clica no outro"]);
});

test("para reaches the model with the result of the action it cut", async () => {
  const r = rig({ onLocalReflex: () => true }, 0, "para", CLICK);
  r.brain.sendText("organiza as pastas");
  await until(() => r.log.includes("tools"), "the first step");
  feed(r.brain, tone(400));
  feed(r.brain, noise(520));
  await until(() => r.log.includes("user:para"), "the stop word");
  r.brain.sendToolResults([{ id: "c", name: "click", output: { ok: false, detail: "cancelled, nothing more was done" } }]);
  assert.deepEqual(userWords(r.modelRequests().at(-1)), ["organiza as pastas", "para"]);
});

test("para stops an answer that began while it was being said, and the next request does not bring it back", async () => {
  const r = rig({ onLocalReflex: () => true }, 0, "para", CLICK);
  feed(r.brain, tone(400));
  r.brain.sendText("organiza as pastas");
  feed(r.brain, noise(520));
  await until(() => r.log.includes("user:para"), "the stop word");
  await wait(20);
  assert.equal(r.log.includes("tools"), false);
  r.brain.sendText("que horas são");
  assert.deepEqual(userWords(r.modelRequests().at(-1)), ["organiza as pastas", "para", "que horas são"]);
});

test("a local stop before the first model request stays in the next request's history", async () => {
  const r = rig({ onLocalReflex: (text) => text === "para" }, 0, "para");
  feed(r.brain, tone(400));
  feed(r.brain, noise(520));
  await until(() => r.log.includes("turnEnd"), "the local stop");

  r.brain.sendText("continua a tarefa");

  await until(() => r.modelRequests().length === 1, "the next request");
  assert.deepEqual(userWords(r.modelRequests()[0]), ["para", "continua a tarefa"]);
});

test("a local command said while the model is still thinking does not lose the request before it", async () => {
  const r = rig({ onLocalReflex: () => true }, 0, "aumenta o volume");
  r.brain.sendText("pesquisa o preço do dólar");
  feed(r.brain, tone(400));
  feed(r.brain, noise(520));
  await until(() => r.log.includes("user:aumenta o volume"), "the local command");
  await until(() => r.log.includes("model:Resposta antiga."), "the answer to the first request");
  assert.deepEqual(userWords(r.modelRequests().at(-1)), ["pesquisa o preço do dólar"]);
});

test("our own voice in the microphone is no request; the user's answer with the same words is", async (t) => {
  const question = `data: ${JSON.stringify({ choices: [{ index: 0, delta: { content: "Quer o Bloco de notas ou o Word?" } }] })}\n\ndata: [DONE]\n\n`;
  const config = { ...DEFAULT_CONFIG, provider: "openai" } as AppConfig;
  // The clock may or may not move between two lines of code.
  for (const tick of [0, 1]) {
    let now = 1_800_000_000_000;
    t.mock.method(Date, "now", () => (now += tick));
    // The voice stops as soon as sound comes in, so an echo of it is short.
    for (const [said, ms, laterMs, turns] of [["Quer o bloco", 300, 0, 0], ["O bloco de notas", 900, 0, 1], ["O bloco de notas", 300, 9000, 1]] as const) {
      const r = rig({ config }, 0, said, question);
      r.brain.sendText("abre um editor");
      await until(() => r.log.includes("turnEnd"), "the question");
      now += laterMs;
      feed(r.brain, noise(420));
      feed(r.brain, tone(ms));
      feed(r.brain, noise(520));
      await until(() => r.sttRequests().length === 1, "the transcription");
      await wait(20);
      assert.equal(r.log.filter((line) => line === `user:${said}`).length, turns, `"${said}" after ${laterMs} ms, ${tick} ms a step`);
    }
  }
});

test("connections open and Ollama loads its model before the last word, and a service without a key hears nothing", async (t) => {
  t.mock.timers.enable({ apis: ["Date"] });
  const { net } = fakeNet();
  const opened: string[] = [];
  const start = async (provider: ProviderId, model: string) => {
    const { brain } = rig({
      provider,
      model,
      config: { ...DEFAULT_CONFIG, provider } as AppConfig,
      net: {
        ...net,
        async request(req) {
          // The app says so before it connects.
          if (req.headers?.authorization === "Bearer {{key:groq}}") throw new Error("Falta a chave de API da Groq.");
          if (!req.url.endsWith("/transcriptions")) opened.push(`${req.method} ${req.url}${req.body ?? ""}`);
          return net.request(req);
        },
      },
    });
    await brain.connect();
    await wait(5);
    return brain;
  };
  const both = ["GET https://api.anthropic.com", "GET https://api.openai.com/v1"];
  const brain = await start("anthropic", "claude-sonnet-5-6");
  assert.deepEqual(opened.splice(0), both, "as soon as the session starts");
  feed(brain, tone(400));
  feed(brain, noise(600));
  await wait(5);
  assert.deepEqual(opened.splice(0), [], "still open");
  t.mock.timers.tick(61_000);
  feed(brain, tone(400));
  await wait(5);
  assert.deepEqual(opened.splice(0), both, "idle for a minute: again, while the user speaks");
  await start("ollama", "mimo-v2.6");
  assert.deepEqual(opened, ['POST http://127.0.0.1:11434/api/generate{"model":"mimo-v2.6"}']);
});

test("only a word that leaves the sentence open makes the silence longer", () => {
  for (const open of ["abre a pasta de", "Abre o Chrome e...", "pesquisa por.", "E", "vai pra", "rola até a"]) assert.ok(hasTrailingConnector(open), open);
  for (const done of ["abre youtube.com", "aperta Ctrl+A", "vai para a coluna A", "o que é", "quanto dá?", "manda pra nós", "fazer o quê", "abre o Chrome", ""])
    assert.ok(!hasTrailingConnector(done), done);
});
