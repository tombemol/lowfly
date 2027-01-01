import assert from "node:assert/strict";
import { test } from "node:test";
import { createActionLoop } from "../src/engine/action-loop.ts";
import { createStt } from "../src/engine/cascade/stt.ts";
import { createNeuralTts } from "../src/engine/cascade/tts.ts";
import { DEFAULT_CONFIG, type ActResult, type HttpRequest, type HttpResponse, type Net, type ToolCall } from "../src/shared/types.ts";
import { isModelCompatibleWithAuth } from "../src/providers/catalog.ts";
import { checkProvider } from "../src/providers/check.ts";

const call = (id: string, name: string, args: Record<string, unknown> = {}): ToolCall => ({ id, name, args });
const tick = (ms = 0) => new Promise((resolve) => setTimeout(resolve, ms));

test("action loop runs reads and guides before at most one mutation", () => {
  const loop = createActionLoop();
  const calls = [call("m1", "click"), call("r", "look"), call("g", "show_guide"), call("m2", "type"), call("m3", "press")];
  const { run, skipped } = loop.splitBatch(calls);
  assert.deepEqual(run.map((item) => item.id), ["r", "g", "m1"]);
  assert.deepEqual(skipped.map((item) => item.id), ["m2", "m3"]);
});

test("action loop blocks identical mutations for a window and frame tag, with reset and new frame retries", () => {
  const loop = createActionLoop();
  const action = call("a", "click", { target: "Save" });
  loop.setGoal("Save the document");
  assert.equal(loop.checkBefore(action, "Editor", "frame-1").allowed, true);
  const blocked = loop.checkBefore(action, "Editor", "frame-1");
  assert.equal(blocked.allowed, false);
  if (!blocked.allowed) assert.equal(blocked.reasonCode, "loop_blocked");
  loop.resetLastAction();
  assert.equal(loop.checkBefore(action, "Editor", "frame-1").allowed, true);
  assert.equal(loop.checkBefore(action, "Editor", "frame-2").allowed, true);
});

test("action loop verifies visible effects and rejects risky dispatches", () => {
  const loop = createActionLoop();
  const result: ActResult = { ok: true, detail: "done", yielded: false, changed: false, ms: 1 };
  assert.equal(loop.buildVerification(result).postcondition, "not_met");
  assert.equal(loop.buildVerification({ ...result, ok: false, risk: { kind: "send", label: "Send message" } }).dispatch, "rejected");
});

test("ChatGPT OAuth rejects realtime models while Terra and API key mode remain compatible", () => {
  assert.equal(isModelCompatibleWithAuth("openai", "gpt-realtime-2.1", "chatgpt"), false);
  assert.equal(isModelCompatibleWithAuth("openai", "gpt-6.1-terra", "chatgpt"), true);
  assert.equal(isModelCompatibleWithAuth("openai", "gpt-realtime-2.1", "api-key"), true);
});

test("provider check marks a saved model missing from the model list", async () => {
  const net = {
    request: async (): Promise<HttpResponse> => ({ status: 200, headers: {}, body: JSON.stringify({ data: [{ id: "gpt-6-luna" }] }) }),
  } as Net;
  const config = { ...DEFAULT_CONFIG, provider: "openai" as const, models: { ...DEFAULT_CONFIG.models, openai: "gpt-6.1-terra" } };
  const checked = await checkProvider(net, "openai", config);
  assert.equal(checked.ok, true);
  assert.equal(checked.activeListed, false);
});

test("STT auto shares a deadline across slow providers", async () => {
  const requests: HttpRequest[] = [];
  const net = {
    request: async (request: HttpRequest): Promise<HttpResponse> => {
      requests.push(request);
      // Model a transport that honors the shrinking timeout supplied by the shared deadline.
      await new Promise((_, reject) => setTimeout(() => reject(new Error("request timed out")), Math.min(900, request.timeoutMs ?? 900)));
      return { status: 200, headers: {}, body: '{"text":"unexpected"}' };
    },
  } as Net;
  const stt = createStt({ net, config: { ...DEFAULT_CONFIG, stt: "auto" }, provider: "groq", language: "en-US" });
  const started = performance.now();
  await assert.rejects(stt.transcribe(new Int16Array([1000, -1000])));
  const elapsed = performance.now() - started;
  assert.ok(requests.length >= 2, "the auto chain tried more than one provider");
  assert.ok(elapsed < 2200, `shared deadline elapsed ${elapsed.toFixed(0)}ms`);
});

test("TTS deadline ends hanging Edge synthesis and clear cancels pending audio", async () => {
  const played: string[] = [];
  const hanging = createNeuralTts({
    config: { ...DEFAULT_CONFIG, language: "en-US", ttsVoice: "auto" },
    net: {} as Net,
    ttsEdgeSpeak: async () => await new Promise<never>(() => {}),
    player: { enqueue() {}, enqueueEncoded: async () => { played.push("encoded"); }, speak: () => { played.push("local"); }, clear: () => { played.push("clear"); } },
  });
  const started = performance.now();
  hanging.speak("A sentence.");
  await new Promise((resolve) => setTimeout(resolve, 2600));
  assert.ok(performance.now() - started < 2700);
  assert.deepEqual(played, ["local"]);

  let release!: (audio: { audioBase64: string; mime: string }) => void;
  const cancelled = createNeuralTts({
    config: { ...DEFAULT_CONFIG, language: "en-US", ttsVoice: "auto" },
    net: {} as Net,
    ttsEdgeSpeak: async () => await new Promise((resolve) => { release = resolve; }),
    player: { enqueue() {}, enqueueEncoded: async () => { played.push("late encoded"); }, speak: () => { played.push("late local"); }, clear: () => { played.push("clear"); } },
  });
  cancelled.speak("Cancel me.");
  await tick(0);
  cancelled.clear();
  release({ audioBase64: Buffer.from("late").toString("base64"), mime: "audio/mpeg" });
  await tick(10);
  assert.deepEqual(played, ["local", "clear"]);
});

test("TTS onFirstAudio fires once when remote audio resolves", async () => {
  const firstAudio: number[] = [];
  const played: string[] = [];
  const tts = createNeuralTts({
    config: { ...DEFAULT_CONFIG, language: "en-US", ttsVoice: "auto" },
    net: {} as Net,
    ttsEdgeSpeak: async (text) => ({ audioBase64: Buffer.from(text).toString("base64"), mime: "audio/mpeg" }),
    onFirstAudio: (ms) => firstAudio.push(ms),
    player: { enqueue() {}, enqueueEncoded: async (bytes) => { played.push(Buffer.from(bytes).toString("utf8")); }, speak() {}, clear() {} },
  });
  tts.speak("First.");
  tts.speak("Second.");
  await tick(20);
  assert.deepEqual(played, ["First.", "Second."]);
  assert.equal(firstAudio.length, 1);
});
