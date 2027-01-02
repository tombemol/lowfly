import assert from "node:assert/strict";
import { test, type TestContext } from "node:test";
import { openMic } from "../src/engine/audio.ts";
import { createOpenAiBrain, openAiFailure } from "../src/engine/openai.ts";
import { DEFAULT_CONFIG, type BrainEvents, type Net, type ToolCall, type WsEvent } from "../src/shared/types.ts";

type Json = Record<string, unknown>;

/** A strict stand-in for the GA Realtime server: rejects what the real one rejects. */
function server({ refuse = false } = {}) {
  const sent: Json[] = [];
  const seen: string[] = [];
  const calls: ToolCall[] = [];
  let emit: (event: WsEvent) => void = () => {};
  let url = "";
  let headers: Record<string, string> = {};
  let busy = false;
  const errors: string[] = [];
  const say = (message: Json) => emit({ type: "message", text: JSON.stringify(message) });
  const net = {
    async socket(address: string, init: { headers?: Record<string, string> }, onEvent: (event: WsEvent) => void) {
      url = address;
      headers = init.headers ?? {};
      emit = onEvent;
      setTimeout(() => say({ type: "session.created", session: { id: "sess_1" } }), 1);
      return {
        send(text: string) {
          const message = JSON.parse(text) as Json;
          sent.push(message);
          if (message.type === "session.update")
            setTimeout(
              () =>
                refuse
                  ? say({ type: "error", error: { code: "unknown_parameter", message: "Unknown parameter: 'session.x'." } })
                  : say({ type: "session.updated", session: {} }),
              1,
            );
          if (message.type === "response.create") {
            if (busy) errors.push("conversation_already_has_active_response");
            busy = true;
            setTimeout(() => say({ type: "response.created", response: { id: "resp", status: "in_progress" } }), 1);
          }
        },
        close() {},
      };
    },
  } as unknown as Net;
  const events = new Proxy({} as BrainEvents, {
    get: (_target, name: string) => (value: unknown) => {
      seen.push(name === "userText" ? `user:${String(value)}` : name === "failed" ? `failed:${String(value)}` : name);
      if (name === "toolCalls") calls.push(...(value as ToolCall[]));
    },
  });
  const brain = createOpenAiBrain({
    provider: "openai",
    model: "gpt-realtime-2.1",
    voice: "marin",
    endpoint: null,
    language: "pt-BR",
    systemPrompt: "prompt",
    tools: [{ name: "click", description: "d", parameters: { type: "object", properties: {} } }],
    events,
    net,
    config: { ...DEFAULT_CONFIG, provider: "openai" },
  });
  return {
    brain,
    sent,
    seen,
    calls,
    errors,
    say,
    done: (extra: Json = {}) => {
      busy = false;
      say({ type: "response.done", response: { id: "resp", status: "completed", output: [], ...extra } });
    },
    begin: () => {
      busy = true;
      say({ type: "response.created", response: { id: "resp" } });
    },
    drop: (reason: string) => emit({ type: "closed", code: 1006, reason }),
    get url() {
      return url;
    },
    get headers() {
      return headers;
    },
    of: (type: string) => sent.filter((message) => message.type === type),
  };
}
const tick = (ms = 40) => new Promise((resolve) => setTimeout(resolve, ms));

test("handshake uses the GA session shape and the stored key placeholder", async () => {
  const s = server();
  await s.brain.connect();
  await tick();
  assert.equal(s.url, "wss://api.openai.com/v1/realtime?model=gpt-realtime-2.1");
  assert.equal(s.headers.Authorization, "Bearer {{key:openai}}");
  const session = s.of("session.update")[0]!.session as Json;
  assert.equal(session.type, "realtime");
  assert.deepEqual(session.output_modalities, ["audio"]);
  assert.equal(((session.tools as Json[])[0] as Json).type, "function");
  assert.ok(s.seen.includes("ready"));
});

test("tool call: output, new screen, then exactly one response.create, only after the response is done", async () => {
  const s = server();
  await s.brain.connect();
  await tick();
  s.brain.sendFrame("one");
  s.begin();
  s.say({
    type: "response.output_item.done",
    item: { type: "function_call", call_id: "c1", name: "click", arguments: '{"target":"Biblioteca"}' },
  });
  // Dispatch happens as soon as the completed function_call item arrives.
  assert.deepEqual(s.calls, [{ id: "c1", name: "click", args: { target: "Biblioteca" } }]);
  assert.equal(s.of("response.create").length, 0);
  s.done();
  await tick();
  assert.deepEqual(s.calls, [{ id: "c1", name: "click", args: { target: "Biblioteca" } }]);
  s.brain.sendToolResults([{ id: "c1", name: "click", output: { ok: true }, image: "two" }]);
  await tick();
  assert.equal(s.of("response.create").length, 1);
  assert.deepEqual(s.errors, []);
  const items = s.of("conversation.item.create").map((m) => m.item as Json);
  assert.deepEqual(
    items.map((item) => item.type),
    ["message", "function_call_output", "message"],
  );
  assert.equal(((items[2]!.content as Json[])[0] as Json).image_url, "data:image/jpeg;base64,two");
});

test("only the two newest screens stay in the conversation", async () => {
  const s = server();
  await s.brain.connect();
  await tick();
  for (const frame of ["a", "b", "c", "d"]) s.brain.sendFrame(frame);
  assert.equal(s.of("conversation.item.delete").length, 2);
  const first = (s.of("conversation.item.create")[0]!.item as Json).id;
  assert.equal(s.of("conversation.item.delete")[0]!.item_id, first);
});

test("barge-in truncates what was not heard and drops playback", async () => {
  const s = server();
  await s.brain.connect();
  await tick();
  s.begin();
  s.say({ type: "response.output_audio.delta", item_id: "item_9", delta: Buffer.alloc(48000).toString("base64") });
  await tick(20);
  s.say({ type: "input_audio_buffer.speech_started" });
  const cut = s.of("conversation.item.truncate")[0]!;
  assert.equal(cut.item_id, "item_9");
  assert.ok((cut.audio_end_ms as number) < 1000);
  assert.ok(s.seen.includes("interrupted"));
});

test("typed text interrupts a running answer and asks for a new one", async () => {
  const s = server();
  await s.brain.connect();
  await tick();
  s.begin();
  s.brain.sendText("abre a steam");
  assert.equal(s.of("response.cancel").length, 1);
  s.done({ status: "cancelled" });
  await tick();
  assert.equal(s.of("response.create").length, 1);
  assert.deepEqual(s.errors, []);
});

test("captions grow piece by piece, and late audio of a cut answer is dropped", async () => {
  const s = server();
  await s.brain.connect();
  await tick();
  s.say({ type: "conversation.item.input_audio_transcription.delta", item_id: "u1", delta: "pode" });
  s.say({ type: "conversation.item.input_audio_transcription.delta", item_id: "u1", delta: " cancelar" });
  assert.ok(s.seen.includes("user:pode cancelar"), s.seen.join(","));
  const audio = Buffer.from(new Int16Array(2400).buffer).toString("base64");
  s.begin();
  s.say({ type: "response.output_audio.delta", item_id: "a1", delta: audio });
  s.say({ type: "input_audio_buffer.speech_started" });
  const before = s.seen.filter((e) => e === "audio").length;
  s.say({ type: "response.output_audio.delta", item_id: "a1", delta: audio });
  assert.equal(s.seen.filter((e) => e === "audio").length, before);
});

test("a refused session is an error with a way out, not an endless 'connecting'", async () => {
  const s = server({ refuse: true });
  await s.brain.connect();
  await tick();
  assert.equal(s.errors.length, 0, s.errors.join());
  assert.ok(s.seen.some((e) => e.startsWith("failed:OpenAI recusou a configuração")), s.seen.join(","));
});

test("failures are explained in Portuguese with the right button", () => {
  assert.equal(openAiFailure("OpenAI", "Incorrect API key provided", 401)[1].fix, "settings");
  assert.match(openAiFailure("OpenAI", "insufficient_quota You exceeded your current quota")[0], /sem crédito/);
  assert.match(openAiFailure("OpenAI", "model_not_found")[0], /não está disponível/);
  assert.equal(openAiFailure("OpenAI", "")[1].retryable, true);
});

test("push to talk: releasing the key right after a disconnect still commits the buffered audio on reconnect", async () => {
  const sent: Json[] = [];
  let emit: (event: WsEvent) => void = () => {};
  let dials = 0;
  const net = {
    async socket(_address: string, _init: unknown, onEvent: (event: WsEvent) => void) {
      dials += 1;
      emit = onEvent;
      setTimeout(() => onEvent({ type: "message", text: JSON.stringify({ type: "session.created", session: { id: `s_${dials}` } }) }), 1);
      return {
        send(raw: string) {
          const message = JSON.parse(raw) as Json;
          sent.push(message);
          if (message.type === "session.update") {
            setTimeout(() => onEvent({ type: "message", text: JSON.stringify({ type: "session.updated", session: {} }) }), 1);
          }
        },
        close() {},
      };
    },
  } as unknown as Net;
  const events = new Proxy({} as BrainEvents, { get: () => () => {} });
  const brain = createOpenAiBrain({
    provider: "openai",
    model: "gpt-realtime-2.1",
    voice: "marin",
    endpoint: null,
    language: "pt-BR",
    systemPrompt: "prompt",
    tools: [],
    events,
    net,
    config: { ...DEFAULT_CONFIG, provider: "openai", captureMode: "ptt" },
  });
  try {
    await brain.connect();
    await tick(30);
    // Speak 200ms while holding PTT.
    for (let i = 0; i < 5; i += 1) brain.sendAudio(new Int16Array(960).fill(5000));
    // Connection drops, then user releases PTT without speaking more.
    emit({ type: "closed", code: 1006, reason: "dropped" });
    brain.commitPtt?.();
    await tick(450);
    assert.equal(dials, 2);
    const afterReconnect = sent.slice(sent.findLastIndex((m) => m.type === "session.update"));
    assert.ok(afterReconnect.some((m) => m.type === "input_audio_buffer.append"), "buffered audio replayed");
    assert.ok(afterReconnect.some((m) => m.type === "input_audio_buffer.commit"), "PTT release committed after reconnect");
  } finally {
    brain.close();
  }
});

test("openMic keeps aecActive fresh across devicechange, track end, close, and string echoCancellation modes", async (t: TestContext) => {
  const savedNavigator = Object.getOwnPropertyDescriptor(globalThis, "navigator");
  const savedAudioContext = Object.getOwnPropertyDescriptor(globalThis, "AudioContext");
  const savedWorkletNode = Object.getOwnPropertyDescriptor(globalThis, "AudioWorkletNode");
  const savedCreateObjectURL = URL.createObjectURL;
  const savedRevokeObjectURL = URL.revokeObjectURL;

  const deviceListeners = new Set<() => void>();
  const trackListeners = new Map<string, Set<() => void>>();
  let currentSetting: boolean | string | undefined = true;
  let trackState: "live" | "ended" = "live";
  let onended: (() => void) | null = null;
  let lostCount = 0;

  const track = {
    get readyState() {
      return trackState;
    },
    get onended() {
      return onended;
    },
    set onended(fn: (() => void) | null) {
      onended = fn;
    },
    getSettings: () => ({ echoCancellation: currentSetting }),
    addEventListener(type: string, fn: () => void) {
      if (!trackListeners.has(type)) trackListeners.set(type, new Set());
      trackListeners.get(type)!.add(fn);
    },
    removeEventListener(type: string, fn: () => void) {
      trackListeners.get(type)?.delete(fn);
    },
    stop() {
      trackState = "ended";
    },
  };
  const stream = { getAudioTracks: () => [track], getTracks: () => [track] };
  const mediaDevices = {
    getUserMedia: async () => stream,
    addEventListener(type: string, fn: () => void) {
      if (type === "devicechange") deviceListeners.add(fn);
    },
    removeEventListener(type: string, fn: () => void) {
      if (type === "devicechange") deviceListeners.delete(fn);
    },
  };

  Object.defineProperty(globalThis, "navigator", { value: { mediaDevices }, configurable: true });
  Object.defineProperty(globalThis, "AudioContext", {
    value: class {
      audioWorklet = { addModule: async () => {} };
      createMediaStreamSource = () => ({ connect() {}, disconnect() {} });
      resume = async () => {};
      close = async () => {};
    },
    configurable: true,
  });
  Object.defineProperty(globalThis, "AudioWorkletNode", {
    value: class {
      port = { onmessage: null };
      disconnect() {}
    },
    configurable: true,
  });
  URL.createObjectURL = () => "blob:test";
  URL.revokeObjectURL = () => {};

  t.after(() => {
    if (savedNavigator) Object.defineProperty(globalThis, "navigator", savedNavigator);
    else delete (globalThis as Record<string, unknown>).navigator;
    if (savedAudioContext) Object.defineProperty(globalThis, "AudioContext", savedAudioContext);
    else delete (globalThis as Record<string, unknown>).AudioContext;
    if (savedWorkletNode) Object.defineProperty(globalThis, "AudioWorkletNode", savedWorkletNode);
    else delete (globalThis as Record<string, unknown>).AudioWorkletNode;
    URL.createObjectURL = savedCreateObjectURL;
    URL.revokeObjectURL = savedRevokeObjectURL;
  });

  const changes: (boolean | undefined)[] = [];
  const mic = await (openMic as unknown as (
    deviceId: string | null,
    rate: number,
    onChunk: (pcm: Int16Array, loudness: number) => void,
    onLost: () => void,
    onAecChange?: (active: boolean | undefined) => void,
  ) => Promise<{ close(): void; readonly aecActive?: boolean }>)(
    null,
    16000,
    () => {},
    () => {
      lostCount += 1;
    },
    (active) => changes.push(active),
  );

  assert.equal(mic.aecActive, true);
  assert.ok(deviceListeners.size > 0, "subscribes to mediaDevices devicechange");

  // Audio device changes and AEC turns off on the live track.
  currentSetting = false;
  for (const fn of deviceListeners) fn();
  assert.equal(mic.aecActive, false, "aecActive refreshes on devicechange");
  assert.deepEqual(changes, [false]);

  // Modern Chromium string mode ("remote-only" / "all") counts as AEC active.
  currentSetting = "remote-only";
  for (const fn of deviceListeners) fn();
  assert.equal(mic.aecActive, true, "remote-only mode counts as AEC active");
  assert.deepEqual(changes, [false, true]);

  // Track ending clears aecActive instead of staying stale true.
  trackState = "ended";
  onended?.();
  assert.equal(lostCount, 1);
  assert.equal(mic.aecActive, undefined, "ended track clears aecActive");
  assert.deepEqual(changes, [false, true, undefined]);

  mic.close();
  assert.equal(deviceListeners.size, 0, "close removes devicechange listener");
});
