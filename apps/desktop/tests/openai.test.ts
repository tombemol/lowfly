import assert from "node:assert/strict";
import { test } from "node:test";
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
  // P0-07: calls are buffered until response.done (status: "completed").
  assert.deepEqual(s.calls, []);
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
