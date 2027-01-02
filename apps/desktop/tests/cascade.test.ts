import assert from "node:assert/strict";
import { test } from "node:test";
import { createActionLoop } from "../src/engine/action-loop.ts";
import { createCascadeBrain, createSentences } from "../src/engine/cascade/index.ts";
import { createSse, OLD_SCREEN, serverDelayMs, type Msg } from "../src/engine/cascade/llm.ts";
import { cleanTranscript, createStt, wavBytes } from "../src/engine/cascade/stt.ts";
import { createVad } from "../src/engine/cascade/vad.ts";
import { DEFAULT_CONFIG } from "../src/shared/types.ts";
import type { AppConfig, BrainEvents, HttpChunk, HttpRequest, HttpResponse, Net, ProviderId, ToolCall, ToolSpec } from "../src/shared/types.ts";

// ---------------------------------------------------------------- helpers

type Reply = { status?: number; body?: string; chunks?: string[]; hold?: boolean } | Error;

function fakeNet(handler: (req: HttpRequest, n: number) => Reply) {
  const requests: HttpRequest[] = [];
  let cancelled = 0;
  const net: Net = {
    socket: async () => {
      throw new Error("no sockets in cascade");
    },
    async request(req): Promise<HttpResponse> {
      if (req.method === "GET") return { status: 404, headers: {}, body: "" }; // only opens the connection
      requests.push(req);
      const reply = handler(req, requests.length);
      if (reply instanceof Error) throw reply.message;
      return { status: reply.status ?? 200, headers: {}, body: reply.body ?? "" };
    },
    async stream(req, onChunk: (chunk: HttpChunk) => void) {
      requests.push(req);
      const reply = handler(req, requests.length);
      if (reply instanceof Error) throw reply.message;
      let stopped = false;
      setTimeout(() => {
        onChunk({ type: "head", status: reply.status ?? 200 });
        for (const text of reply.chunks ?? (reply.body ? [reply.body] : [])) if (!stopped) onChunk({ type: "chunk", text });
        if (!reply.hold && !stopped) onChunk({ type: "end" });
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

function recorder() {
  const log: string[] = [];
  const calls: ToolCall[][] = [];
  const usage: { inputTokens: number; outputTokens: number; usd: number | null }[] = [];
  const failures: { message: string; fix: string | null }[] = [];
  const events: BrainEvents = {
    ready: () => log.push("ready"),
    userSpeaking: (on) => log.push(`speaking:${on}`),
    userText: (text) => log.push(`user:${text}`),
    modelText: (text, final) => {
      if (final) log.push(`model:${text}`);
    },
    audio: () => {},
    speak: (text) => log.push(`speak:${text}`),
    interrupted: () => log.push("interrupted"),
    toolCalls: (c) => {
      calls.push(c);
      log.push(`tools:${c.map((x) => x.name).join(",")}`);
    },
    toolCancelled: (ids) => log.push(`cancelled:${ids.length}`),
    turnEnd: () => log.push("turnEnd"),
    usage: (u) => usage.push(u),
    failed: (message, info) => {
      failures.push({ message, fix: info.fix });
      log.push("failed");
    },
  };
  return { log, calls, usage, failures, events };
}

async function until(check: () => boolean, label = "condition"): Promise<void> {
  for (let i = 0; i < 400; i++) {
    if (check()) return;
    await new Promise((r) => setTimeout(r, 2));
  }
  throw new Error(`timeout waiting for ${label}`);
}

const TOOLS: ToolSpec[] = [
  { name: "click", description: "Clica em algo", parameters: { type: "object", properties: { target: { type: "string" } }, required: ["target"], additionalProperties: false } },
  { name: "type_text", description: "Digita", parameters: { type: "object", properties: { text: { type: "string" } }, required: ["text"] } },
];

function brain(provider: ProviderId, model: string, net: Net, events: BrainEvents, config: Partial<AppConfig> = {}) {
  return createCascadeBrain({
    provider,
    model,
    voice: null,
    endpoint: null,
    language: "pt-BR",
    systemPrompt: "Você controla o computador.",
    tools: TOOLS,
    events,
    net,
    config: { ...DEFAULT_CONFIG, provider, ...config },
    sleep: async () => {},
  });
}

/** Cuts a payload into pieces that never line up with SSE event borders. */
function shred(text: string, size = 37): string[] {
  const out: string[] = [];
  for (let i = 0; i < text.length; i += size) out.push(text.slice(i, i + size));
  return out;
}

const sse = (events: unknown[], done = false) => events.map((e) => `data: ${JSON.stringify(e)}\n\n`).join("") + (done ? "data: [DONE]\n\n" : "");

function tone(ms: number, amplitude: number, hz = 220): Int16Array {
  const out = new Int16Array((16000 * ms) / 1000);
  for (let i = 0; i < out.length; i++) out[i] = Math.round(Math.sin((2 * Math.PI * hz * i) / 16000) * amplitude);
  return out;
}
function noise(ms: number, amplitude: number): Int16Array {
  const out = new Int16Array((16000 * ms) / 1000);
  let seed = 12345;
  for (let i = 0; i < out.length; i++) {
    seed = (seed * 1103515245 + 12345) & 0x7fffffff;
    out[i] = Math.round(((seed / 0x7fffffff) * 2 - 1) * amplitude);
  }
  return out;
}
function feed(vad: { push(pcm: Int16Array): void }, pcm: Int16Array, piece = 441): void {
  for (let i = 0; i < pcm.length; i += piece) vad.push(pcm.subarray(i, i + piece));
}

// ---------------------------------------------------------------- VAD

test("vad: one utterance with pre-roll, a click is ignored", () => {
  const log: string[] = [];
  const out: Int16Array[] = [];
  const vad = createVad({ speaking: (on) => log.push(String(on)), utterance: (pcm) => out.push(pcm) });
  feed(vad, noise(1000, 40));
  feed(vad, tone(100, 9000, 1800)); // mouse click
  feed(vad, noise(1000, 40));
  assert.deepEqual(log, [], "a 100 ms click is not speech");
  feed(vad, tone(1200, 6000));
  assert.deepEqual(log, ["true"]);
  feed(vad, noise(600, 40));
  assert.equal(out.length, 0, "600 ms of silence does not end it yet");
  feed(vad, noise(200, 40));
  assert.deepEqual(log, ["true", "false"]);
  assert.equal(out.length, 1);
  const ms = (out[0]?.length ?? 0) / 16;
  assert.ok(ms >= 1800 && ms <= 2000, `pre-roll + speech + tail, got ${ms} ms`);
});

test("vad: adapts to a louder room and cuts at 30 s", () => {
  const out: Int16Array[] = [];
  const log: boolean[] = [];
  const vad = createVad({ speaking: (on) => log.push(on), utterance: (pcm) => out.push(pcm) });
  feed(vad, noise(500, 30));
  feed(vad, noise(40000, 900)); // a fan starts: at most one false utterance, then it is the new floor
  const before = out.length;
  assert.ok(before <= 1);
  assert.ok(vad.noiseFloor > 300, `floor followed the fan (${vad.noiseFloor})`);
  assert.equal(vad.speaking, false);
  // 31 s of talking over the fan: words with short gaps between them.
  for (let t = 0; t < 31000; t += 330) {
    feed(vad, tone(250, 12000));
    feed(vad, noise(80, 900));
  }
  assert.equal(out.length, before + 1, "cut at the maximum length");
  const ms = (out[before]?.length ?? 0) / 16;
  assert.ok(ms > 29500 && ms <= 30000, `got ${ms}`);
});

test("vad: speech that comes back just before the end of the pause is not cut in two", () => {
  const log: string[] = [];
  const vad = createVad(
    { speaking: (on) => log.push(`speaking:${on}`), utterance: () => log.push("utterance"), resume: () => log.push("resume") },
    { pauseMs: 340, silenceMs: 520 },
  );
  feed(vad, noise(400, 30));
  feed(vad, tone(600, 6000));
  feed(vad, noise(500, 30));
  feed(vad, tone(300, 6000));
  feed(vad, noise(520, 30));
  assert.deepEqual(log, ["speaking:true", "resume", "speaking:false", "utterance"]);
});

// ---------------------------------------------------------------- pieces

test("sse: events split anywhere, CRLF, [DONE]", () => {
  const got: string[] = [];
  const push = createSse((d) => got.push(d));
  for (const piece of shred('event: x\r\ndata: {"a":1}\r\n\r\ndata: {"b":\n\ndata: [DONE]\n\ndata: {"c":3}\n\n', 3)) push(piece);
  assert.deepEqual(got, ['{"a":1}', '{"b":', '{"c":3}']);
});

test("sentences: one event per finished sentence", () => {
  const got: string[] = [];
  const s = createSentences((x) => got.push(x));
  for (const piece of ["Abri o Chro", "me. A versão é 3.", "5 agora! Quer", " mais algo"]) s.push(piece);
  s.flush();
  assert.deepEqual(got, ["Abri o Chrome.", "A versão é 3.5 agora!", "Quer mais algo"]);
});

test("server delay is read from the error body", () => {
  assert.equal(serverDelayMs('{"error":{"details":[{"@type":"x.RetryInfo","retryDelay":"3s"}]}}'), 3000);
  assert.equal(serverDelayMs("Rate limit reached. Please try again in 250ms."), 250);
  assert.equal(serverDelayMs("nope"), null);
});

// ---------------------------------------------------------------- OpenAI chat completions

test("openai wire: parallel tool calls in split chunks, results, image, usage", async () => {
  const first = sse([
    { id: "c1", choices: [{ index: 0, delta: { role: "assistant", content: "" } }] },
    { choices: [{ index: 0, delta: { content: "Vou " } }] },
    { choices: [{ index: 0, delta: { content: "abrir." } }] },
    { choices: [{ index: 0, delta: { tool_calls: [{ index: 0, id: "call_a", type: "function", function: { name: "click", arguments: "" } }] } }] },
    { choices: [{ index: 0, delta: { tool_calls: [{ index: 1, id: "call_b", type: "function", function: { name: "type_text", arguments: '{"te' } }] } }] },
    { choices: [{ index: 0, delta: { tool_calls: [{ index: 0, function: { arguments: '{"target":"Bibl' } }] } }] },
    { choices: [{ index: 0, delta: { tool_calls: [{ index: 1, function: { arguments: 'xt":"olá"}' } }] } }] },
    { choices: [{ index: 0, delta: { tool_calls: [{ index: 0, function: { arguments: 'ioteca"}' } }] } }] },
    { choices: [{ index: 0, delta: {}, finish_reason: "tool_calls" }] },
    { choices: [], usage: { prompt_tokens: 1000, completion_tokens: 20, prompt_tokens_details: { cached_tokens: 0 } } },
  ], true);
  const second = sse([
    { choices: [{ index: 0, delta: { content: "Pronto. Abri a Biblioteca." } }] },
    { choices: [{ index: 0, delta: {}, finish_reason: "stop" }] },
    { choices: [], usage: { prompt_tokens: 2000, completion_tokens: 10 } },
  ], true);
  const { net, requests } = fakeNet((_req, n) => ({ chunks: shred(n === 1 ? first : second) }));
  const r = recorder();
  const b = brain("openai", "gpt-6-luna", net, r.events);
  await b.connect();
  b.sendFrame("FRAME1");
  b.sendText("abre a biblioteca");
  await until(() => r.calls.length === 1, "tool calls");
  assert.deepEqual(r.calls[0], [
    { id: "call_a", name: "click", args: { target: "Biblioteca" } },
    { id: "call_b", name: "type_text", args: { text: "olá" } },
  ]);
  const req1 = JSON.parse(requests[0]?.body ?? "{}");
  assert.equal(requests[0]?.url, "https://api.openai.com/v1/chat/completions");
  assert.equal(requests[0]?.headers?.authorization, "Bearer {{key:openai}}");
  assert.equal(req1.stream, true);
  assert.equal(req1.reasoning_effort, "none");
  assert.equal(req1.tools.length, 2);
  assert.equal(req1.messages[1].content[1].image_url.url, "data:image/jpeg;base64,FRAME1");

  b.sendFrame("FRAME2");
  b.sendToolResults([
    { id: "call_b", name: "type_text", output: { ok: true } },
    { id: "call_a", name: "click", output: { ok: true, detail: "clicked" } },
  ]);
  await until(() => r.log.includes("turnEnd"), "turn end");
  const req2 = JSON.parse(requests[1]?.body ?? "{}");
  const roles = req2.messages.map((m: { role: string }) => m.role);
  assert.deepEqual(roles, ["system", "user", "assistant", "tool", "tool", "user"]);
  assert.equal(req2.messages[3].tool_call_id, "call_a", "results follow the order of the calls");
  assert.equal(req2.messages[5].content[1].image_url.url, "data:image/jpeg;base64,FRAME2");
  assert.deepEqual(r.log.filter((l) => l.startsWith("speak:")), ["speak:Vou abrir.", "speak:Pronto.", "speak:Abri a Biblioteca."]);
  assert.equal(r.usage.length, 2);
  assert.ok(Math.abs((r.usage[0]?.usd ?? 0) - (1000 * 0.1 + 20 * 0.5) / 1e6) < 1e-12);
  assert.equal(r.failures.length, 0);
});

test("openai wire: rejected parameter is dropped, 429 is retried, no-vision model goes text-only", async () => {
  const ok = sse([{ choices: [{ index: 0, delta: { content: "Oi." } }] }], true);
  const { net, requests } = fakeNet((req, n) => {
    const body = JSON.parse(req.body ?? "{}");
    if (n === 1) return { status: 400, body: JSON.stringify({ error: { message: "Unsupported value: 'reasoning_effort' does not support 'none' with this model.", param: "reasoning_effort" } }) };
    if (n === 2) return { status: 400, body: JSON.stringify({ error: { message: "Unknown parameter: 'reasoning_effort'." } }) };
    if (n === 3) return { status: 429, body: JSON.stringify({ error: { message: "Rate limit reached. Please try again in 120ms." } }) };
    if (n === 4) return { status: 400, body: JSON.stringify({ error: { message: "This model does not support image input." } }) };
    assert.equal(body.reasoning_effort, undefined);
    assert.equal(typeof body.messages[1].content, "string");
    assert.match(body.messages[0].content, /não recebe imagens/);
    return { chunks: [ok] };
  });
  const r = recorder();
  const b = brain("groq", "openai/gpt-oss-120b", net, r.events);
  b.sendFrame("F");
  b.sendText("oi");
  await until(() => r.log.includes("turnEnd") || r.log.includes("failed"), "end");
  assert.deepEqual(r.failures, []);
  assert.equal(requests.length, 5);
  assert.equal(JSON.parse(requests[1]?.body ?? "{}").reasoning_effort, "low");
  assert.equal(r.usage[0]?.usd, null, "no price in the catalog");
});

// ---------------------------------------------------------------- Anthropic

test("anthropic wire: streaming, prompt caching, parallel tool_use, tool_result", async () => {
  const first = [
    { type: "message_start", message: { id: "m1", role: "assistant", content: [], usage: { input_tokens: 40, cache_creation_input_tokens: 900, cache_read_input_tokens: 0, output_tokens: 1 } } },
    { type: "content_block_start", index: 0, content_block: { type: "text", text: "" } },
    { type: "ping" },
    { type: "content_block_delta", index: 0, delta: { type: "text_delta", text: "Fechando " } },
    { type: "content_block_delta", index: 0, delta: { type: "text_delta", text: "a aba." } },
    { type: "content_block_stop", index: 0 },
    { type: "content_block_start", index: 1, content_block: { type: "tool_use", id: "toolu_1", name: "click", input: {} } },
    { type: "content_block_delta", index: 1, delta: { type: "input_json_delta", partial_json: '{"tar' } },
    { type: "content_block_delta", index: 1, delta: { type: "input_json_delta", partial_json: 'get":"Fechar"}' } },
    { type: "content_block_stop", index: 1 },
    { type: "content_block_start", index: 2, content_block: { type: "tool_use", id: "toolu_2", name: "type_text", input: {} } },
    { type: "content_block_delta", index: 2, delta: { type: "input_json_delta", partial_json: "" } },
    { type: "content_block_delta", index: 2, delta: { type: "input_json_delta", partial_json: '{"text":"a"}' } },
    { type: "content_block_stop", index: 2 },
    { type: "message_delta", delta: { stop_reason: "tool_use" }, usage: { output_tokens: 55 } },
    { type: "message_stop" },
  ].map((e) => `event: ${e.type}\ndata: ${JSON.stringify(e)}\n\n`).join("");
  const second = [
    { type: "message_start", message: { usage: { input_tokens: 60, cache_read_input_tokens: 900, output_tokens: 1 } } },
    { type: "content_block_start", index: 0, content_block: { type: "text", text: "" } },
    { type: "content_block_delta", index: 0, delta: { type: "text_delta", text: "Fechei." } },
    { type: "content_block_stop", index: 0 },
    { type: "message_delta", delta: { stop_reason: "end_turn" }, usage: { output_tokens: 4 } },
  ].map((e) => `event: ${e.type}\ndata: ${JSON.stringify(e)}\n\n`).join("");
  const { net, requests } = fakeNet((_req, n) => ({ chunks: shred(n === 1 ? first : second, 23) }));
  const r = recorder();
  const b = brain("anthropic", "claude-haiku-5-5", net, r.events);
  b.sendFrame("SHOT");
  b.sendText("fecha essa aba");
  await until(() => r.calls.length === 1, "tool calls");
  assert.deepEqual(r.calls[0], [
    { id: "toolu_1", name: "click", args: { target: "Fechar" } },
    { id: "toolu_2", name: "type_text", args: { text: "a" } },
  ]);
  const req1 = JSON.parse(requests[0]?.body ?? "{}");
  assert.equal(requests[0]?.url, "https://api.anthropic.com/v1/messages");
  assert.equal(requests[0]?.headers?.["x-api-key"], "{{key:anthropic}}");
  assert.equal(requests[0]?.headers?.["anthropic-version"], "2023-06-01");
  assert.deepEqual(req1.system[0].cache_control, { type: "ephemeral" });
  assert.deepEqual(req1.tools[1].cache_control, { type: "ephemeral" });
  assert.equal(req1.tools[0].cache_control, undefined);
  assert.equal(req1.messages[0].content[1].source.data, "SHOT");
  b.sendToolResults(r.calls[0]!.map((c) => ({ id: c.id, name: c.name, output: { ok: true } })));
  await until(() => r.log.includes("turnEnd"), "turn end");
  const req2 = JSON.parse(requests[1]?.body ?? "{}");
  assert.deepEqual(req2.messages[1].content.map((c: { type: string }) => c.type), ["text", "tool_use", "tool_use"]);
  assert.deepEqual(req2.messages[2].content.map((c: { type: string }) => c.type), ["tool_result", "tool_result"]);
  assert.equal(req2.messages[2].content[0].tool_use_id, "toolu_1");
  assert.deepEqual(r.usage[0], { inputTokens: 940, outputTokens: 55, usd: (940 * 0.1 + 55 * 0.5) / 1e6 });
  assert.ok(Math.abs((r.usage[1]?.usd ?? 0) - (60 * 0.1 + 900 * 0.01 + 4 * 0.5) / 1e6) < 1e-12, "cached tokens are cheaper");
  assert.ok(r.log.includes("speak:Fechando a aba.") && r.log.includes("speak:Fechei."));
});

// ---------------------------------------------------------------- Gemini

test("gemini wire: SSE, key in header, parallel functionCall with thought signatures", async () => {
  const first = sse([
    { candidates: [{ content: { role: "model", parts: [{ text: "Abrindo " }] } }], usageMetadata: { promptTokenCount: 500 } },
    { candidates: [{ content: { role: "model", parts: [{ text: "o Spotify." }] } }] },
    { candidates: [{ content: { role: "model", parts: [{ functionCall: { name: "click", args: { target: "Spotify" } }, thoughtSignature: "SIG1" }, { functionCall: { name: "type_text", args: { text: "jazz" } } }] }, finishReason: "STOP" }], usageMetadata: { promptTokenCount: 500, candidatesTokenCount: 30, thoughtsTokenCount: 10 } },
  ]).replace(/\n\n/g, "\r\n\r\n");
  const second = sse([{ candidates: [{ content: { role: "model", parts: [{ text: "Tocando jazz." }] }, finishReason: "STOP" }], usageMetadata: { promptTokenCount: 700, candidatesTokenCount: 5 } }]);
  const { net, requests } = fakeNet((_req, n) => ({ chunks: shred(n === 1 ? first : second, 41) }));
  const r = recorder();
  const b = brain("gemini", "gemini-3.8-flash", net, r.events);
  b.sendFrame("G1");
  b.sendText("toca jazz no spotify");
  await until(() => r.calls.length === 1, "tool calls");
  assert.deepEqual(r.calls[0]?.map((c) => [c.name, c.args]), [["click", { target: "Spotify" }], ["type_text", { text: "jazz" }]]);
  assert.notEqual(r.calls[0]?.[0]?.id, r.calls[0]?.[1]?.id);
  const req1 = JSON.parse(requests[0]?.body ?? "{}");
  assert.equal(requests[0]?.url, "https://generativelanguage.googleapis.com/v1beta/models/gemini-3.8-flash:streamGenerateContent?alt=sse");
  assert.equal(requests[0]?.headers?.["x-goog-api-key"], "{{key:gemini}}");
  assert.ok(!requests[0]?.url.includes("key="));
  assert.equal(req1.tools[0].functionDeclarations[0].parameters.additionalProperties, undefined);
  assert.equal(req1.contents[0].parts[1].inlineData.data, "G1");
  assert.equal(req1.generationConfig.thinkingConfig.thinkingLevel, "low");
  b.sendFrame("G2");
  b.sendToolResults(r.calls[0]!.map((c) => ({ id: c.id, name: c.name, output: { ok: true } })));
  await until(() => r.log.includes("turnEnd"), "turn end");
  const req2 = JSON.parse(requests[1]?.body ?? "{}");
  assert.equal(req2.contents[1].role, "model");
  assert.equal(req2.contents[1].parts[0].text, "Abrindo o Spotify.");
  assert.equal(req2.contents[1].parts[1].thoughtSignature, "SIG1", "signature goes back untouched");
  assert.deepEqual(req2.contents[2].parts[0].functionResponse, { name: "click", response: { ok: true } });
  assert.equal(req2.contents[2].parts[3].inlineData.data, "G2");
  assert.deepEqual(r.usage[0], { inputTokens: 500, outputTokens: 40, usd: (500 * 1.5 + 40 * 7.5) / 1e6 });
});

// ---------------------------------------------------------------- brain behaviour

test("barge-in cancels the stream; a new request cancels pending tools; recent screens stay", async () => {
  const toolCall = sse([{ choices: [{ index: 0, delta: { tool_calls: [{ index: 0, id: "x1", function: { name: "click", arguments: "{}" } }] } }] }], true);
  const { net, requests, cancelled } = fakeNet((req, n) => {
    if (req.url.includes("/audio/transcriptions")) return { body: JSON.stringify({ text: "para tudo" }) };
    if (n === 1) return { chunks: [sse([{ choices: [{ index: 0, delta: { content: "Era uma vez uma resposta longa" } }] }])], hold: true };
    return { chunks: [toolCall] };
  });
  const r = recorder();
  const b = brain("groq", "qwen/qwen3.8-27b", net, r.events);
  b.sendFrame("A");
  b.sendText("conta uma história");
  await until(() => requests.length === 1, "first request");
  await new Promise((res) => setTimeout(res, 5));
  for (const pcm of [noise(400, 30), tone(900, 7000)]) for (let i = 0; i < pcm.length; i += 320) b.sendAudio(pcm.subarray(i, i + 320));
  assert.ok(r.log.includes("interrupted"), "interrupted as soon as speech is detected");
  assert.equal(cancelled(), 1);
  const quiet = noise(900, 30);
  for (let i = 0; i < quiet.length; i += 320) b.sendAudio(quiet.subarray(i, i + 320));
  await until(() => r.calls.length === 1, "tool call after the spoken request");
  assert.ok(r.log.includes("user:para tudo"));
  const stt = requests.find((q) => q.url.includes("/audio/transcriptions"));
  assert.equal(stt?.url, "https://api.groq.com/openai/v1/audio/transcriptions");
  const form = Buffer.from(stt?.bodyBase64 ?? "", "base64").toString("latin1");
  assert.match(form, /name="model"\r\n\r\nwhisper-large-v3-turbo/);
  assert.match(form, /name="language"\r\n\r\npt\r\n/);
  assert.match(form, /filename="audio.wav"\r\nContent-Type: audio\/wav\r\n\r\nRIFF/);

  b.sendFrame("B");
  b.sendText("esquece, abre o bloco de notas"); // tools still pending
  await until(() => r.calls.length === 2, "second tool call");
  assert.ok(r.log.includes("cancelled:1"));
  b.sendFrame("C");
  b.sendToolResults([{ id: "x1", name: "click", output: { ok: true } }]);
  await until(() => requests.filter((q) => q.url.includes("chat")).length === 4, "follow-up");
  const last = JSON.parse(requests[requests.length - 1]?.body ?? "{}");
  const flat = JSON.stringify(last.messages);
  // Three screens are still within the batch: nothing is rewritten, so the prompt cache holds.
  assert.ok(!flat.includes(OLD_SCREEN));
  assert.ok(flat.includes("base64,A") && flat.includes("base64,B") && flat.includes("base64,C"));
  const toolMsgs = last.messages.filter((m: { role: string }) => m.role === "tool");
  assert.equal(toolMsgs.length, 2, "the cancelled call got its result too");
  assert.match(toolMsgs[0].content, /cancelled/);
});

test("an interrupted Cascade request is asked again until it has an answer", async () => {
  const { net, requests, cancelled } = fakeNet((_req, n) =>
    n === 1
      ? { hold: true }
      : { chunks: [sse([{ choices: [{ index: 0, delta: { content: "Retomada." } }] }], true)] },
  );
  const r = recorder();
  const b = brain("openai", "gpt-6-luna", net, r.events);
  b.sendText("oi");
  await until(() => requests.length === 1, "the first request");

  b.interrupt();

  await until(() => requests.length === 2, "the resumed request");
  await until(() => r.log.includes("turnEnd"), "the resumed answer");
  assert.equal(cancelled(), 1);
  const users = JSON.parse(requests[1]?.body ?? "{}").messages.filter((m: { role: string }) => m.role === "user");
  assert.deepEqual(users.map((m: { content: string }) => m.content), ["oi"]);
  assert.ok(r.log.includes("model:Retomada."));
});

test("a dropped connection retries the follow-up that contains the tool result", async () => {
  const call = sse([{ choices: [{ index: 0, delta: { tool_calls: [{ index: 0, id: "net_call", function: { name: "click", arguments: "{}" } }] } }] }], true);
  const { net, requests } = fakeNet((_req, n) => {
    if (n === 1) return { chunks: [call] };
    if (n === 2) return new Error("error sending request: connection reset");
    return { chunks: [sse([{ choices: [{ index: 0, delta: { content: "Continuei." } }] }], true)] };
  });
  const r = recorder();
  const b = brain("openai", "gpt-6-luna", net, r.events);
  b.sendText("faz a tarefa");
  await until(() => r.calls.length === 1, "the tool call");
  b.sendToolResults([{ id: "net_call", name: "click", output: { ok: true } }]);

  await until(() => requests.length >= 3 || r.failures.length > 0, "the retry or failure");

  assert.equal(requests.length, 3, "the disconnected follow-up gets exactly one retry");
  await until(() => r.log.includes("turnEnd"), "the follow-up answer");
  const messages = JSON.parse(requests[2]?.body ?? "{}").messages;
  assert.deepEqual(messages.map((m: { role: string }) => m.role), ["system", "user", "assistant", "tool"]);
  assert.ok(r.log.includes("model:Continuei."));
  assert.equal(r.failures.length, 0);
});

test("a model on the user's own computer gets at most four screens: its context is small", async () => {
  for (const [provider, most] of [["ollama", 4], ["custom", 4], ["openai", 8]] as const) {
    const { net, requests } = fakeNet(() => ({ body: sse([{ choices: [{ index: 0, delta: { content: "Feito." } }] }], true) }));
    const r = recorder();
    const b = brain(provider, "some-model", net, r.events, { endpoints: { ...DEFAULT_CONFIG.endpoints, custom: "http://127.0.0.1:1234/v1" } });
    for (let i = 1; i <= 12; i++) {
      b.sendFrame(`FRAME${i}`);
      b.sendText(`pedido ${i}`);
      await until(() => r.log.filter((line) => line === "turnEnd").length === i, `answer ${i}`);
    }
    assert.equal(Math.max(...requests.map((q) => q.body?.match(/FRAME/g)?.length ?? 0)), most, provider);
  }
});

test("only a step that failed asks the model to think harder", async () => {
  /** What the session reports when the screen looks the same after the action. */
  const same = (name: string, ok = true, evidence: string[] = []) => ({ ok, verification: createActionLoop().buildVerification({ ok, detail: "", changed: false, evidence }, "1", "1", name) });
  const cases: [string, Record<string, unknown>, boolean][] = [
    ["click", same("click"), true],
    ["click", { ok: false, reason_code: "loop_blocked" }, true],
    ["click", { ok: false, reason_code: "observation_stale" }, false], // skipped: the call before it changed the screen
    ["open_url", same("open_url", true, ["browser_url_verified"]), false],
    ["wait", same("wait"), false],
    ["system", same("system"), false], // the volume
    ["point_at", same("point_at"), false],
    ["point_at", same("point_at", false), true],
  ];
  const effort = (req?: HttpRequest) => JSON.parse(req?.body ?? "{}").reasoning?.effort;
  for (const [name, output, harder] of cases) {
    const { net, requests } = fakeNet((_req, n) => ({
      chunks: [sse([{ choices: [{ index: 0, delta: n === 1 ? { tool_calls: [{ index: 0, id: "x1", function: { name, arguments: "{}" } }] } : { content: "Pronto." } }] }], true)],
    }));
    const r = recorder();
    const b = brain("openrouter", "openai/gpt-6.1-terra", net, r.events);
    b.sendText("faz isso");
    await until(() => r.calls.length === 1, "tool call");
    b.sendToolResults([{ id: "x1", name, output }]);
    await until(() => requests.length === 2, "next step");
    assert.equal(effort(requests[1]) !== effort(requests[0]), harder, `${name} ${JSON.stringify(output)}`);
  }
});

test("errors are Portuguese with the right fix; typing works without any STT", async () => {
  const cases: [number, string, RegExp, string | null][] = [
    [401, '{"error":{"message":"Incorrect API key provided"}}', /chave de OpenAI não foi aceita/, "settings"],
    [429, '{"error":{"code":"insufficient_quota","message":"You exceeded your current quota"}}', /Sem crédito/, "settings"],
    [404, '{"error":{"message":"The model `gpt-x` does not exist"}}', /modelo gpt-x não (existe|está disponível)/, "settings"],
    [503, "upstream down", /fora do ar/, "retry"],
  ];
  for (const [status, body, pattern, fix] of cases) {
    const { net } = fakeNet(() => ({ status, body }));
    const r = recorder();
    const b = brain("openai", "gpt-x", net, r.events);
    b.sendText("oi");
    await until(() => r.failures.length === 1, `failure ${status}`);
    assert.match(r.failures[0]?.message ?? "", pattern);
    assert.equal(r.failures[0]?.fix, fix);
  }
  const { net } = fakeNet(() => new Error("error sending request: connection refused"));
  const r = recorder();
  const b = brain("ollama", "qwen4", net, r.events);
  b.sendText("oi");
  await until(() => r.failures.length === 1, "ollama failure");
  assert.match(r.failures[0]?.message ?? "", /Ollama não está rodando/);
});

// ---------------------------------------------------------------- STT

test("stt auto: active provider first, then groq, openai, gemini, local; remembered", async () => {
  const { net, requests } = fakeNet((req) => {
    if (req.url.includes("groq") || req.url.includes("openai.com")) return new Error("Falta a chave de API de X. Abra Configurações.");
    return { body: JSON.stringify({ candidates: [{ content: { parts: [{ text: "abre o chrome" }] } }] }) };
  });
  const config: AppConfig = { ...DEFAULT_CONFIG, provider: "anthropic" };
  const stt = createStt({ net, config, provider: "anthropic", language: "pt-BR" });
  assert.equal(await stt.transcribe(tone(500, 5000)), "abre o chrome");
  assert.deepEqual(requests.map((q) => new URL(q.url).host), ["api.groq.com", "api.openai.com", "generativelanguage.googleapis.com"]);
  assert.equal(requests[2]?.headers?.["x-goog-api-key"], "{{key:gemini}}");
  const sent = JSON.parse(requests[2]?.body ?? "{}");
  assert.equal(sent.contents[0].parts[1].inlineData.mimeType, "audio/wav");
  await stt.transcribe(tone(500, 5000));
  assert.equal(requests.length, 4, "the working engine is remembered");
  assert.equal(stt.engine, "gemini");

  const refused = fakeNet((req) => (req.url.includes("groq") ? { status: 401 } : { body: "{}" }));
  const login = createStt({ net: refused.net, config: { ...DEFAULT_CONFIG, provider: "openai", openaiAuth: "chatgpt" }, provider: "openai", language: "pt-BR" });
  await login.transcribe(tone(500, 5000));
  await login.transcribe(tone(500, 5000));
  assert.deepEqual(refused.requests.map((q) => new URL(q.url).host.split(".").at(-2)), ["groq", "googleapis", "googleapis"], "a refused key is not tried for every command");

  const own = fakeNet(() => ({ body: '{"text":" Legendas pela comunidade Amara.org "}' }));
  const openai = createStt({ net: own.net, config: { ...DEFAULT_CONFIG, provider: "openai" }, provider: "openai", language: "pt-BR" });
  assert.equal(await openai.transcribe(tone(300, 5000)), "", "hallucination dropped");
  assert.equal(own.requests[0]?.url, "https://api.openai.com/v1/audio/transcriptions", "the active provider goes first");
  assert.match(Buffer.from(own.requests[0]?.bodyBase64 ?? "", "base64").toString("latin1"), /gpt-transcribe/);
});

test("stt auto: nothing available says exactly what to configure", async () => {
  const { net, requests } = fakeNet((req) => (req.url.includes("127.0.0.1") ? new Error("connection refused") : new Error("Falta a chave de API.")));
  const stt = createStt({ net, config: { ...DEFAULT_CONFIG, provider: "openrouter" }, provider: "openrouter", language: "pt-BR" });
  await assert.rejects(stt.transcribe(tone(300, 5000)), (e: Error & { fix?: string }) => {
    assert.match(e.message, /Groq/);
    assert.match(e.message, /OpenAI/);
    assert.match(e.message, /Gemini/);
    assert.match(e.message, /127\.0\.0\.1:8080/);
    assert.equal(e.fix, "settings");
    return true;
  });
  assert.equal(requests.length, 4);
  assert.equal(requests[3]?.url, "http://127.0.0.1:8080/v1/audio/transcriptions");
});

test("stt local-only: provider ollama and localOnly=true never hit cloud STT endpoints", async () => {
  for (const cfg of [
    { ...DEFAULT_CONFIG, provider: "ollama" as const, stt: "auto" as const },
    { ...DEFAULT_CONFIG, provider: "openai" as const, stt: "auto" as const, localOnly: true },
  ]) {
    const { net, requests } = fakeNet(() => new Error("connection refused"));
    const stt = createStt({ net, config: cfg, provider: cfg.provider, language: "pt-BR" });
    await assert.rejects(stt.transcribe(tone(300, 5000)), (e: Error & { fix?: string }) => {
      assert.equal(e.fix, "settings");
      return true;
    });
    assert.ok(requests.length >= 1);
    assert.ok(requests.every((q) => q.url === "http://127.0.0.1:8080/v1/audio/transcriptions"));
  }
});

test("stt: transcript cleaning and WAV header", () => {
  for (const junk of ["Obrigado por assistir!", "Legendas pela comunidade Amara.org", "Thank you for watching.", "  ...  ", "Obrigado.", "[Música]"]) {
    assert.equal(cleanTranscript(junk), "", junk);
  }
  assert.equal(cleanTranscript(" Obrigado, agora fecha a janela. "), "Obrigado, agora fecha a janela.");
  const wav = wavBytes(new Int16Array([1, -2, 3]));
  assert.equal(wav.length, 50);
  assert.equal(String.fromCharCode(...wav.subarray(0, 4)), "RIFF");
  const view = new DataView(wav.buffer);
  assert.equal(view.getUint32(24, true), 16000);
  assert.equal(view.getInt16(46, true), -2);
});
