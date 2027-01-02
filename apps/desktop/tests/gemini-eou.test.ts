// When the user's speech ended, measured here because Gemini Live tells it only with its answer. The session times actions from it.
import assert from "node:assert/strict";
import { test, type TestContext } from "node:test";
import { createGeminiBrain, geminiSetup } from "../src/engine/gemini.ts";
import { pcmToBase64 } from "../src/engine/pcm.ts";
import { DEFAULT_CONFIG, type BrainEvents, type BrainOptions, type Net, type WsEvent } from "../src/shared/types.ts";

type Json = Record<string, any>;

/** A voice: loud and with pitch. */
function voice(ms: number): Int16Array {
  const pcm = new Int16Array(16 * ms);
  for (let i = 0; i < pcm.length; i += 1) pcm[i] = Math.round(Math.sin((2 * Math.PI * 220 * i) / 16000) * 6500);
  return pcm;
}

/** A room where nobody talks. */
function room(ms: number, amplitude = 20): Int16Array {
  const pcm = new Int16Array(16 * ms);
  let seed = 9981;
  for (let i = 0; i < pcm.length; i += 1) {
    seed = (seed * 1103515245 + 12345) & 0x7fffffff;
    pcm[i] = Math.round(((seed / 0x7fffffff) * 2 - 1) * amplitude);
  }
  return pcm;
}

async function rig(t: TestContext) {
  const sockets: { sent: Json[]; serve(message: unknown): void; drop(reason?: string): void }[] = [];
  const committed: [silenceMs: number, inferenceMs: number | undefined][] = [];
  const speaking: boolean[] = [];
  const cancelled: string[][] = [];
  const net = {
    async socket(_url: string, _init: unknown, onEvent: (event: WsEvent) => void) {
      const sent: Json[] = [];
      sockets.push({
        sent,
        serve: (message) => onEvent({ type: "message", text: JSON.stringify(message) }),
        drop: (reason = "dropped") => onEvent({ type: "closed", code: 1006, reason }),
      });
      onEvent({ type: "open" });
      return { send: (text: string) => void sent.push(JSON.parse(text)), close() {} };
    },
  } as unknown as Net;
  const brain = createGeminiBrain({
    model: "gemini-4-live",
    voice: null,
    endpoint: null,
    language: "pt-BR",
    systemPrompt: "test",
    tools: [],
    net,
    config: DEFAULT_CONFIG,
    onEouCommitted: (silenceMs, inferenceMs) => committed.push([silenceMs, inferenceMs]),
    events: {
      ready() {},
      userSpeaking: (on) => void speaking.push(on),
      userText() {},
      modelText() {},
      audio() {},
      interrupted() {},
      toolCalls() {},
      toolCancelled: (ids) => void cancelled.push(ids),
      turnEnd() {},
      usage() {},
      failed() {},
    } satisfies BrainEvents,
  });
  // Also when an assertion fails: the brain's idle timer would keep the process alive.
  t.after(() => brain.close());
  await brain.connect();
  sockets[0]!.serve({ setupComplete: {} });
  const hear = (...sounds: Int16Array[]) => {
    for (const pcm of sounds) for (let at = 0; at < pcm.length; at += 640) brain.sendAudio(pcm.slice(at, at + 640));
  };
  hear(room(400));
  const ends = () => sockets.flatMap((socket) => socket.sent).filter((message) => message.realtimeInput?.audioStreamEnd);
  /** The model talks for this long. */
  const talk = (ms: number) =>
    sockets.at(-1)!.serve({
      serverContent: { modelTurn: { parts: [{ inlineData: { data: pcmToBase64(new Int16Array(24 * ms).fill(900)) } }] } },
    });
  return { brain, sockets, committed, speaking, cancelled, hear, ends, talk };
}

test("the silence measured here is the one the server waits for", async (t) => {
  const r = await rig(t);
  const setup = geminiSetup({ model: "gemini-4-live", tools: [], language: "pt-BR" } as unknown as BrainOptions, null) as Json;
  const window = setup.setup.realtimeInputConfig.automaticActivityDetection.silenceDurationMs;
  r.hear(voice(900), room(window - 60));
  assert.deepEqual(r.committed, [], "still inside the window");
  r.hear(room(400));
  assert.deepEqual(r.committed, [[window, undefined]]);
  r.hear(room(3000));
  assert.equal(r.committed.length, 1, "one report per utterance");
  assert.deepEqual(r.speaking, [], "the session would cut the playback");
});

test("a speech longer than the local buffer is reported when it ends, not when it is cut", async (t) => {
  const r = await rig(t);
  for (let second = 0; second < 32; second += 1) r.hear(voice(850), room(150));
  assert.deepEqual(r.committed, []);
  r.hear(room(800));
  assert.deepEqual(r.committed, [[500, undefined]]);
});

test("a turn the model answered before the room went quiet reports no end: it would time the next action", async (t) => {
  const r = await rig(t);
  r.hear(voice(900));
  r.sockets[0]!.serve({ serverContent: { inputTranscription: { text: "abre a calculadora" } } });
  r.sockets[0]!.serve({ toolCall: { functionCalls: [{ id: "c1", name: "open_app", args: { name: "calc" } }] } });
  r.hear(voice(300), room(800));
  assert.deepEqual(r.committed, []);
  r.hear(voice(900), room(800));
  assert.deepEqual(r.committed, [[500, undefined]], "the next command counts again");
});

test("noise without a voice reports nothing", async (t) => {
  const r = await rig(t);
  r.hear(room(1500, 4000), room(1000));
  assert.deepEqual(r.committed, []);
});

test("the model's own voice in the microphone is not a command", async (t) => {
  const r = await rig(t);
  r.talk(4000);
  r.hear(voice(900), room(800));
  assert.deepEqual(r.committed, []);
});

test("the user who really interrupts the model is heard normally", async (t) => {
  const r = await rig(t);
  r.talk(4000);
  r.hear(voice(400));
  r.sockets[0]!.serve({ serverContent: { interrupted: true } });
  r.hear(voice(600), room(800));
  assert.deepEqual(r.committed, [[500, undefined]]);
});

test("speech over a running action is reported too", async (t) => {
  const r = await rig(t);
  r.sockets[0]!.serve({ toolCall: { functionCalls: [{ id: "c1", name: "click", args: {} }] } });
  r.hear(voice(900), room(800));
  assert.deepEqual(r.committed, [[500, undefined]]);
});

test("two commands in a row are reported one by one", async (t) => {
  const r = await rig(t);
  for (let n = 1; n <= 2; n += 1) {
    r.hear(voice(900), room(1000));
    assert.equal(r.committed.length, n);
  }
});

test("push to talk: the released key ends the turn, because no silence reaches the server after it", async (t) => {
  const r = await rig(t);
  for (let n = 1; n <= 2; n += 1) {
    r.hear(voice(900), room(100));
    assert.equal(r.ends().length, n - 1);
    r.brain.commitPtt?.();
    assert.equal(r.ends().length, n);
    assert.equal(r.committed.length, n, "the release is the end of speech");
  }
});

test("push to talk: a command the server never answered is sent again with its end when the connection is back", async (t) => {
  for (const release of ["before the drop", "after the drop"]) {
    const r = await rig(t);
    r.hear(voice(900), room(100));
    if (release === "before the drop") r.brain.commitPtt?.();
    r.sockets[0]!.serve({ goAway: { timeLeft: "0s" } });
    await new Promise((resolve) => setTimeout(resolve, 20));
    assert.equal(r.sockets.length, 2);
    if (release === "after the drop") r.brain.commitPtt?.();
    r.sockets[1]!.serve({ setupComplete: {} });
    const kinds = r.sockets[1]!.sent.map((message) => Object.keys(message.realtimeInput ?? message)[0]);
    assert.ok(kinds.includes("audio"), release);
    assert.equal(kinds.at(-1), "audioStreamEnd", release);
  }
});

test("reconnect during an in-flight tool call waits for its outcome before handing off, avoiding a double action", async (t) => {
  const r = await rig(t);
  r.brain.sendFrame("BEFORE_OPEN");
  r.brain.sendText("Abre o bloco de notas, escreve oi pessoal e salva.");
  r.sockets[0]!.serve({ toolCall: { functionCalls: [{ id: "g1", name: "open_app", args: { name: "Bloco de notas" } }] } });

  // Connection drops while open_app is still running on the desktop.
  r.sockets[0]!.drop();
  assert.deepEqual(r.cancelled, [["g1"]]);
  await new Promise((resolve) => setTimeout(resolve, 20));
  assert.equal(r.sockets.length, 2);

  // New socket completes setup BEFORE open_app finishes.
  r.sockets[1]!.serve({ setupComplete: {} });
  const textsBeforeOutcome = r.sockets[1]!.sent
    .map((m) => m.realtimeInput?.text as string | undefined)
    .filter((value): value is string => typeof value === "string");
  assert.deepEqual(textsBeforeOutcome, [], "must not send a stale handoff while open_app is still running");

  // Now open_app finishes, observes the fresh screen, and session reports the cut action.
  r.brain.sendFrame("AFTER_OPEN");
  r.brain.sendText(
    "[LowFly] You were interrupted by sound while acting, and these actions still ran to the end: open_app: done. Do not repeat what is done. If the user asked for something else, do that. Otherwise continue the task from the current screen.",
  );

  const inputs = r.sockets[1]!.sent.filter((m) => m.realtimeInput).map((m) => m.realtimeInput as Json);
  const frameIndex = inputs.findIndex((item) => item.video?.data === "AFTER_OPEN");
  const texts = inputs.map((item) => item.text as string | undefined).filter((value): value is string => typeof value === "string");
  assert.ok(frameIndex >= 0, "fresh post-action frame was sent");
  assert.equal(texts.length, 1, "one atomic handoff message, no duplicate/separate prompt");
  const textIndex = inputs.findIndex((item) => item.text === texts[0]);
  assert.ok(frameIndex < textIndex, "fresh frame must arrive before the handoff prompt");
  assert.match(texts[0]!, /The last request was: "Abre o bloco de notas, escreve oi pessoal e salva\."/);
  assert.match(texts[0]!, /Verified steps already completed: open_app/);
  assert.doesNotMatch(texts[0]!, /Unverified\/failed\/cancelled/);
});

test("goAway during a multi-step task waits for the running action to report done instead of replaying it", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout", "setInterval", "Date"] });
  const r = await rig(t);
  r.brain.sendFrame("FRAME_0");
  r.sockets[0]!.serve({ serverContent: { inputTranscription: { text: "Abre o bloco de notas, escreve oi pessoal e salva." } } });
  r.sockets[0]!.serve({ toolCall: { functionCalls: [{ id: "g1", name: "open_app", args: { name: "Bloco de notas" } }] } });
  r.sockets[0]!.serve({ goAway: { timeLeft: "4s" } });
  r.brain.sendToolResults([{ id: "g1", name: "open_app", output: { ok: true }, image: "FRAME_1", fullFrame: true }]);
  r.sockets[0]!.serve({ toolCall: { functionCalls: [{ id: "g2", name: "type_text", args: { text: "oi pessoal" } }] } });

  // goAway timer fires (max(1000, 4000 - 3000) = 1000ms) while type_text is still in flight.
  t.mock.timers.tick(1050);
  await Promise.resolve();
  assert.equal(r.sockets.length, 2);
  r.sockets[1]!.serve({ setupComplete: {} });

  const beforeOutcome = r.sockets[1]!.sent.filter((m) => m.realtimeInput?.text !== undefined);
  assert.equal(beforeOutcome.length, 0, "handoff waits for in-flight type_text");

  r.brain.sendFrame("FRAME_2");
  r.brain.sendText(
    "[LowFly] You were interrupted by sound while acting, and these actions still ran to the end: type_text: done. Do not repeat what is done. If the user asked for something else, do that. Otherwise continue the task from the current screen.",
  );

  const texts = r.sockets[1]!.sent
    .map((m) => m.realtimeInput?.text as string | undefined)
    .filter((value): value is string => typeof value === "string");
  assert.equal(texts.length, 1);
  assert.match(texts[0]!, /Verified steps already completed: open_app .*; type_text /);
  assert.doesNotMatch(texts[0]!, /Unverified\/failed\/cancelled/);
});

test("empty sessionResumptionUpdate clears stale handle and deferred handoff still falls back if no outcome arrives", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout", "setInterval", "Date"] });
  const r = await rig(t);
  r.sockets[0]!.serve({ sessionResumptionUpdate: { newHandle: "h1", resumable: true } });
  r.brain.sendText("Abre o bloco de notas.");
  // Proto3 JSON omits boolean false, sending {}.
  r.sockets[0]!.serve({ sessionResumptionUpdate: {} });
  r.sockets[0]!.serve({ toolCall: { functionCalls: [{ id: "g1", name: "open_app", args: { name: "Bloco de notas" } }] } });

  r.sockets[0]!.drop();
  t.mock.timers.tick(10);
  await Promise.resolve();
  assert.equal(r.sockets.length, 2);
  assert.equal(r.sockets[1]!.sent[0]!.setup.sessionResumption.handle, undefined, "stale handle cleared by empty update");

  r.sockets[1]!.serve({ setupComplete: {} });
  assert.equal(r.sockets[1]!.sent.filter((m) => m.realtimeInput?.text !== undefined).length, 0);

  // If the caller never reports back (e.g. skipped queued call), the safety timeout still sends the handoff.
  t.mock.timers.tick(4500);
  const texts = r.sockets[1]!.sent
    .map((m) => m.realtimeInput?.text as string | undefined)
    .filter((value): value is string => typeof value === "string");
  assert.equal(texts.length, 1);
  assert.match(texts[0]!, /The last request was: "Abre o bloco de notas\."/);
});

test("long spoken command over 2s is preserved in full when the connection drops mid-speech", async (t) => {
  const r = await rig(t);
  // 3.5 seconds of continuous speech while ready (must not be truncated to 2s).
  r.hear(voice(3500));
  r.sockets[0]!.drop();
  await new Promise((resolve) => setTimeout(resolve, 20));
  assert.equal(r.sockets.length, 2);
  r.sockets[1]!.serve({ setupComplete: {} });
  const replayedSamples = r.sockets[1]!.sent
    .filter((m) => m.realtimeInput?.audio?.data)
    .reduce((sum, m) => sum + Buffer.from(m.realtimeInput.audio.data as string, "base64").byteLength / 2, 0);
  assert.ok(replayedSamples >= 16 * 3400, `expected >= 3400ms replayed audio, got ${replayedSamples / 16}ms`);
});
