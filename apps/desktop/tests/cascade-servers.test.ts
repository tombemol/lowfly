// Local fake servers for the three chat wire formats. They validate requests the way the real
// APIs do (pairs of call/result, image shapes, signatures, unknown fields) and stream in odd pieces.
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import http from "node:http";
import type { AddressInfo } from "node:net";
import { test } from "node:test";
import { compactHistory, createLlm, LlmError, OLD_SCREEN, type LlmResult, type Msg } from "../src/engine/cascade/llm.ts";
import type { HttpChunk, Net, ProviderId, ToolSpec } from "../src/shared/types.ts";

type Json = Record<string, any>; // eslint-disable-line @typescript-eslint/no-explicit-any

const TOOLS: ToolSpec[] = [
  { name: "click", description: "Clica num ponto da tela.", parameters: { type: "object", properties: { x: { type: "number" }, y: { type: "number" }, step: { type: "number" } }, required: ["x", "y"], additionalProperties: false } },
  { name: "type_text", description: "Digita um texto.", parameters: { type: "object", properties: { text: { type: "string" }, step: { type: "number" } }, required: ["text"], additionalProperties: false } },
];
const SYSTEM = "Você controla o computador do usuário.";
const NAME = /^[a-zA-Z0-9_-]{1,64}$/;
const BASE64 = /^[A-Za-z0-9+/]+=*$/;
const img = (n: number) => Buffer.from(`jpeg-bytes-${n}`).toString("base64");

// ---------------------------------------------------------------- plumbing

/** Net over real HTTP. Key placeholders become a test key, like the Rust side does. */
function httpNet(): Net {
  return {
    socket: async () => {
      throw new Error("no sockets here");
    },
    request: async () => {
      throw new Error("not used");
    },
    async stream(req, onChunk: (chunk: HttpChunk) => void) {
      const ctrl = new AbortController();
      const headers = Object.fromEntries(Object.entries(req.headers ?? {}).map(([k, v]) => [k, v.replace(/\{\{key:(\w+)\}\}/g, "sk-test-$1")]));
      void (async () => {
        try {
          const res = await fetch(req.url, { method: req.method ?? "GET", headers, body: req.body, signal: ctrl.signal });
          onChunk({ type: "head", status: res.status });
          const decoder = new TextDecoder();
          for await (const part of res.body as unknown as AsyncIterable<Uint8Array>) onChunk({ type: "chunk", text: decoder.decode(part, { stream: true }) });
          onChunk({ type: "end" });
        } catch (error) {
          onChunk({ type: "error", message: String(error) });
        }
      })();
      return { cancel: () => ctrl.abort() };
    },
  };
}

class Reject extends Error {}
const need = (ok: unknown, message: string) => {
  if (!ok) throw new Reject(message);
};

interface Fake {
  url: string;
  /** Messages of every 400 the server answered. */
  rejected: string[];
  bodies: Json[];
  close(): Promise<void>;
}

/** Starts a server. The handler validates (throwing Reject) and returns the SSE text to stream. */
async function serve(errorBody: (message: string) => unknown, handler: (req: { path: string; headers: http.IncomingHttpHeaders; body: Json; n: number }) => string): Promise<Fake> {
  const rejected: string[] = [];
  const bodies: Json[] = [];
  const server = http.createServer((req, res) => {
    const parts: Buffer[] = [];
    req.on("data", (c: Buffer) => parts.push(c));
    req.on("end", () => {
      let out: string;
      try {
        need(req.method === "POST", "method must be POST");
        need(/^application\/json/.test(req.headers["content-type"] ?? ""), "content-type must be application/json");
        const body = JSON.parse(Buffer.concat(parts).toString("utf8")) as Json;
        bodies.push(body);
        out = handler({ path: req.url ?? "", headers: req.headers, body, n: bodies.length });
      } catch (error) {
        const message = error instanceof Error ? error.message : String(error);
        rejected.push(message);
        res.writeHead(400, { "content-type": "application/json" });
        res.end(JSON.stringify(errorBody(message)));
        return;
      }
      res.writeHead(200, { "content-type": "text/event-stream" });
      // Odd sizes: events and even accented letters get cut in the middle.
      const bytes = Buffer.from(out, "utf8");
      for (let i = 0; i < bytes.length; i += 29) res.write(bytes.subarray(i, i + 29));
      res.end();
    });
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const port = (server.address() as AddressInfo).port;
  return { url: `http://127.0.0.1:${port}`, rejected, bodies, close: () => new Promise((resolve) => server.close(() => resolve())) };
}

/** The engine's loop: trim, ask, run the tools, attach the new screen. */
async function drive(llm: ReturnType<typeof createLlm>, first = "abre a calculadora e soma dois mais dois") {
  const history: Msg[] = [{ role: "user", text: first, image: img(0) }];
  const results: LlmResult[] = [];
  let spoken = "";
  for (let step = 1; step < 60; step++) {
    compactHistory(history);
    const result = await llm.run(history, (delta) => (spoken += delta)).done;
    results.push(result);
    history.push({ role: "assistant", text: result.text, calls: result.calls, raw: result.raw });
    if (result.calls.length === 0) break;
    history.push({ role: "tools", results: result.calls.map((c) => ({ id: c.id, name: c.name, output: { ok: true, feito: c.name } })), image: img(step) });
  }
  return { history, results, spoken };
}

const ROUNDS = 18;
const countImages = (body: Json) => (JSON.stringify(body).match(/anBlZy1ieXRlcy/g) ?? []).length; // base64 of "jpeg-bytes-"

function llmFor(provider: ProviderId, model: string, endpoint: string) {
  return createLlm({ provider, model, endpoint, systemPrompt: SYSTEM, tools: TOOLS, net: httpNet(), sleep: async () => {} });
}

// ---------------------------------------------------------------- Anthropic Messages

const anthropicError = (message: string) => ({ type: "error", error: { type: "invalid_request_error", message }, request_id: "req_test" });

function anthropicCheck(req: { path: string; headers: http.IncomingHttpHeaders; body: Json }): void {
  const { body } = req;
  need(req.path === "/v1/messages", `unknown path ${req.path}`);
  need(req.headers["x-api-key"] === "sk-test-anthropic", "invalid x-api-key");
  need(req.headers["anthropic-version"] === "2023-06-01", "anthropic-version header is required");
  for (const key of Object.keys(body)) need(["model", "max_tokens", "stream", "system", "messages", "tools", "output_config", "cache_control", "thinking"].includes(key), `${key}: Extra inputs are not permitted`);
  need(typeof body.model === "string" && body.model, "model: Field required");
  need(Number.isInteger(body.max_tokens) && body.max_tokens > 0 && body.max_tokens <= 128000, "max_tokens: invalid");
  need(body.stream === true, "this fake only streams");
  need(body.thinking === undefined || body.thinking.type === "adaptive", "thinking.type: only adaptive is supported for this model");
  need(body.output_config === undefined || ["low", "medium", "high", "xhigh", "max"].includes(body.output_config.effort), "output_config.effort: invalid");
  need(Array.isArray(body.system) && body.system.every((b: Json) => b.type === "text" && b.text), "system: invalid");
  for (const t of (body.tools ?? []) as Json[]) {
    need(NAME.test(t.name), `tools: invalid name ${t.name}`);
    need(t.input_schema?.type === "object", "tools.input_schema.type: must be object");
  }
  const marks = (JSON.stringify(body).match(/"cache_control"/g) ?? []).length;
  need(marks <= 4, "A maximum of 4 blocks with cache_control may be provided");
  const messages = body.messages as Json[];
  need(Array.isArray(messages) && messages.length > 0 && messages[0]?.role === "user", "messages: first message must use the user role");
  let pending: string[] = [];
  messages.forEach((m, i) => {
    need(m.role === "user" || m.role === "assistant", `messages.${i}.role: invalid`);
    need(Array.isArray(m.content) && m.content.length > 0, `messages.${i}.content: must not be empty`);
    const blocks = m.content as Json[];
    if (m.role === "assistant") {
      need(pending.length === 0, `messages.${i}: tool_use ids were found without tool_result blocks immediately after`);
      blocks.forEach((b, j) => {
        need(["text", "thinking", "redacted_thinking", "tool_use"].includes(b.type), `messages.${i}.content.${j}.type: invalid`);
        if (b.type === "text") need(typeof b.text === "string" && b.text.trim(), `messages.${i}.content.${j}: text content blocks must be non-empty`);
        if (b.type === "tool_use") need(typeof b.id === "string" && NAME.test(b.name) && b.input && typeof b.input === "object", `messages.${i}.content.${j}: invalid tool_use`);
        if (b.type === "thinking") {
          need(b.signature === anthropicSignature(body, i), `messages.${i}.content.${j}: Invalid \`signature\` in \`thinking\` block. The block is bound to a different conversation. Remove the block, or set \`thinking.block_binding.prefix_mismatch_behavior\` to "drop_block".`);
        }
      });
      pending = blocks.filter((b) => b.type === "tool_use").map((b) => b.id);
    } else {
      const results = blocks.filter((b) => b.type === "tool_result");
      need(blocks.slice(0, results.length).every((b) => b.type === "tool_result"), `messages.${i}: tool_result blocks must come first in the content`);
      need(results.length === pending.length && results.every((b) => pending.includes(b.tool_use_id)), `messages.${i}: each tool_use must have a single tool_result in the next message`);
      pending = [];
      blocks.forEach((b, j) => {
        need(["text", "image", "tool_result"].includes(b.type), `messages.${i}.content.${j}.type: invalid`);
        if (b.type === "text") need(typeof b.text === "string" && b.text.trim(), `messages.${i}.content.${j}: text content blocks must be non-empty`);
        if (b.type === "image") need(b.source?.type === "base64" && b.source.media_type === "image/jpeg" && BASE64.test(b.source.data), `messages.${i}.content.${j}.source: invalid image`);
        if (b.type === "tool_result") need(typeof b.content === "string" || Array.isArray(b.content), `messages.${i}.content.${j}.content: invalid`);
      });
    }
  });
  need(messages[messages.length - 1]?.role === "user", "This model does not support assistant message prefill. The conversation must end with a user message.");
}

/** What a thinking block at message `index` is bound to: system, tools and every earlier message, minus thinking. */
function anthropicSignature(body: Json, index: number): string {
  const earlier = (body.messages as Json[]).slice(0, index).map((m) => ({ role: m.role, content: (m.content as Json[]).filter((b) => b.type !== "thinking" && b.type !== "redacted_thinking") }));
  const prefix = { system: (body.system as Json[]).map((b) => b.text), tools: ((body.tools ?? []) as Json[]).map((t) => [t.name, t.input_schema]), earlier };
  return createHash("sha256").update(JSON.stringify(prefix)).digest("base64");
}

interface Turn {
  thinking?: boolean;
  text?: string;
  calls?: { id: string; name: string; args: Json | string }[];
  stop: string;
}

function anthropicStream(body: Json, turn: Turn, usage: Json): string {
  const events: Json[] = [{ type: "message_start", message: { id: "msg_test", type: "message", role: "assistant", model: body.model, content: [], stop_reason: null, usage: { ...usage, output_tokens: 1 } } }, { type: "ping" }];
  let index = 0;
  if (turn.thinking) {
    events.push({ type: "content_block_start", index, content_block: { type: "thinking", thinking: "", signature: "" } });
    events.push({ type: "content_block_delta", index, delta: { type: "signature_delta", signature: anthropicSignature(body, body.messages.length) } });
    events.push({ type: "content_block_stop", index: index++ });
  }
  if (turn.text) {
    events.push({ type: "content_block_start", index, content_block: { type: "text", text: "" } });
    for (let i = 0; i < turn.text.length; i += 5) events.push({ type: "content_block_delta", index, delta: { type: "text_delta", text: turn.text.slice(i, i + 5) } });
    events.push({ type: "content_block_stop", index: index++ });
  }
  for (const call of turn.calls ?? []) {
    const json = typeof call.args === "string" ? call.args : JSON.stringify(call.args);
    events.push({ type: "content_block_start", index, content_block: { type: "tool_use", id: call.id, name: call.name, input: {} } });
    events.push({ type: "content_block_delta", index, delta: { type: "input_json_delta", partial_json: "" } });
    for (let i = 0; i < json.length; i += 7) events.push({ type: "content_block_delta", index, delta: { type: "input_json_delta", partial_json: json.slice(i, i + 7) } });
    events.push({ type: "content_block_stop", index: index++ });
  }
  events.push({ type: "message_delta", delta: { stop_reason: turn.stop, stop_sequence: null }, usage: { output_tokens: 42 } }, { type: "message_stop" });
  return events.map((e) => `event: ${e.type}\ndata: ${JSON.stringify(e)}\n\n`).join("");
}

test("anthropic: 18 rounds of thinking + parallel tools + screenshots pass strict validation and keep the cache", async () => {
  /** Request prefixes seen so far, as lists of blocks, to work out what a real cache would hit. */
  const seen: string[][] = [];
  const cachedBlocks: number[] = [];
  const fake = await serve(anthropicError, (req) => {
    anthropicCheck(req);
    const { body, n } = req;
    need(body.cache_control?.type === "ephemeral", "this test expects automatic caching of the conversation");
    const flat = [JSON.stringify(body.tools), JSON.stringify(body.system), ...(body.messages as Json[]).map((m) => JSON.stringify(m))];
    let hit = 0;
    for (const old of seen) {
      let same = 0;
      while (same < old.length && same < flat.length && old[same] === flat[same]) same++;
      hit = Math.max(hit, same);
    }
    seen.push(flat);
    cachedBlocks.push(hit);
    const usage = { input_tokens: (flat.length - hit) * 100, cache_read_input_tokens: hit * 100, cache_creation_input_tokens: 0 };
    if (n > ROUNDS) return anthropicStream(body, { thinking: true, text: "Pronto, deu quatro.", stop: "end_turn" }, usage);
    return anthropicStream(body, {
      thinking: true,
      text: `Passo ${n}, clicando no botão.`,
      calls: [
        { id: `toolu_${n}a`, name: "click", args: { x: n, y: 2, step: n } },
        { id: `toolu_${n}b`, name: "type_text", args: { text: "ação", step: n } },
      ],
      stop: "tool_use",
    }, usage);
  });
  try {
    const { results, spoken, history } = await drive(llmFor("anthropic", "claude-sonnet-5-6", fake.url));
    assert.deepEqual(fake.rejected, [], "no request was refused");
    assert.equal(results.length, ROUNDS + 1);
    assert.deepEqual(results[2]?.calls, [
      { id: "toolu_3a", name: "click", args: { x: 3, y: 2, step: 3 } },
      { id: "toolu_3b", name: "type_text", args: { text: "ação", step: 3 } },
    ]);
    assert.ok(spoken.endsWith("Pronto, deu quatro."));
    assert.ok(history.length <= 36);
    for (const body of fake.bodies) assert.ok(countImages(body) <= 8, "at most eight screenshots per request");
    const last = fake.bodies[fake.bodies.length - 1] as Json;
    assert.ok(JSON.stringify(last).includes(OLD_SCREEN));
    assert.equal(last.messages[last.messages.length - 1].content.at(-1).source.data, img(ROUNDS), "the newest screen is in the request");
    // Thinking written after the last rewrite is still sent back, signature intact.
    assert.ok(fake.bodies.some((b) => JSON.stringify(b.messages).includes('"type":"thinking"')));
    // Cache: tools + system always hit after the first request, and most requests also reuse the conversation.
    assert.ok(cachedBlocks.slice(1).every((c) => c >= 2), "system and tools stay cached");
    const deep = cachedBlocks.filter((c, i) => i > 0 && c >= (seen[i - 1]?.length ?? 99)).length;
    assert.ok(deep >= ROUNDS / 2, `the whole previous request was reused in ${deep} of ${ROUNDS} follow-ups`);
    assert.equal(results[1]?.tokens.cached, (cachedBlocks[1] ?? 0) * 100);
  } finally {
    await fake.close();
  }
});

test("anthropic: refusal and a call cut by max_tokens never run tools", async () => {
  const fake = await serve(anthropicError, (req) => {
    anthropicCheck(req);
    const usage = { input_tokens: 10, cache_read_input_tokens: 0, cache_creation_input_tokens: 0 };
    if (req.n === 1) return anthropicStream(req.body, { stop: "refusal" }, usage);
    if (req.n === 2) return anthropicStream(req.body, { text: "Vou clicar.", calls: [{ id: "toolu_cut", name: "click", args: '{"x": 10, "y"' }], stop: "max_tokens" }, usage);
    return anthropicStream(req.body, { calls: [{ id: "toolu_cut2", name: "click", args: '{"x": 1' }], stop: "max_tokens" }, usage);
  });
  try {
    const llm = llmFor("anthropic", "claude-sonnet-5-6", fake.url);
    const history: Msg[] = [{ role: "user", text: "faz uma coisa", image: null }];
    await assert.rejects(llm.run(history, () => {}).done, (e: unknown) => e instanceof LlmError && /não quis responder/.test(e.message) && !e.explained.retryable);
    const cut = await llm.run(history, () => {}).done;
    assert.equal(cut.text, "Vou clicar.");
    assert.deepEqual(cut.calls, []);
    assert.equal(cut.stop, "length");
    assert.ok(!JSON.stringify(cut.raw).includes("tool_use"), "the half call is not sent back later");
    await assert.rejects(llm.run(history, () => {}).done, (e: unknown) => e instanceof LlmError && /cortou a resposta/.test(e.message));
    assert.deepEqual(fake.rejected, []);
  } finally {
    await fake.close();
  }
});

// ---------------------------------------------------------------- OpenAI-compatible chat completions

const openaiError = (message: string) => ({ error: { message, type: "invalid_request_error", param: null, code: null } });

function openaiCheck(req: { path: string; headers: http.IncomingHttpHeaders; body: Json }, key: string): void {
  const { body } = req;
  need(req.path === "/v1/chat/completions", `unknown path ${req.path}`);
  need(req.headers.authorization === `Bearer ${key}`, "Incorrect API key provided");
  for (const k of Object.keys(body)) need(["model", "stream", "messages", "tools", "stream_options", "parallel_tool_calls", "reasoning_effort", "reasoning"].includes(k), `Unrecognized request argument supplied: ${k}`);
  need(body.stream === true && body.stream_options?.include_usage === true, "this fake wants stream with include_usage");
  for (const t of (body.tools ?? []) as Json[]) {
    need(t.type === "function" && NAME.test(t.function?.name), "Invalid 'tools[].function.name'");
    need(t.function.parameters?.type === "object", "Invalid schema for function: schema must be a JSON Schema of 'type: \"object\"'");
  }
  const messages = body.messages as Json[];
  need(Array.isArray(messages) && messages[0]?.role === "system" && typeof messages[0].content === "string", "messages[0] must be the system message here");
  let pending: string[] = [];
  messages.forEach((m, i) => {
    if (m.role !== "tool") need(pending.length === 0, `An assistant message with 'tool_calls' must be followed by tool messages responding to each 'tool_call_id'. The following tool_call_ids did not have response messages: ${pending.join(", ")}`);
    if (m.role === "tool") {
      need(pending.includes(m.tool_call_id), `Invalid parameter: messages with role 'tool' must be a response to a preceeding message with 'tool_calls'. (messages[${i}])`);
      need(typeof m.content === "string", `messages[${i}].content: tool content must be a string`);
      pending = pending.filter((id) => id !== m.tool_call_id);
    } else if (m.role === "assistant") {
      need(m.content === null || typeof m.content === "string", `messages[${i}].content: invalid`);
      need(m.content || m.tool_calls?.length, `messages[${i}]: assistant message needs content or tool_calls`);
      for (const tc of (m.tool_calls ?? []) as Json[]) {
        need(tc.type === "function" && typeof tc.id === "string" && NAME.test(tc.function?.name) && typeof tc.function.arguments === "string", `messages[${i}].tool_calls: invalid`);
        JSON.parse(tc.function.arguments);
      }
      pending = ((m.tool_calls ?? []) as Json[]).map((tc) => tc.id);
    } else if (m.role === "user") {
      if (typeof m.content !== "string") {
        need(Array.isArray(m.content) && m.content.length > 0, `messages[${i}].content: invalid`);
        for (const part of m.content as Json[]) {
          need(part.type === "text" ? typeof part.text === "string" && part.text : part.type === "image_url" && /^data:image\/jpeg;base64,[A-Za-z0-9+/]+=*$/.test(part.image_url?.url ?? ""), `messages[${i}].content: invalid part`);
        }
      } else need(m.content, `messages[${i}].content: empty`);
    } else need(m.role === "system" && i === 0, `messages[${i}].role: invalid`);
  });
  need(pending.length === 0, "tool_call_ids did not have response messages");
}

function openaiStream(body: Json, turn: { text?: string; calls?: { id: string; name: string; args: string }[]; finish: string }, cached: number): string {
  const chunk = (delta: Json, finish: string | null = null) => ({ id: "chatcmpl-test", object: "chat.completion.chunk", model: body.model, choices: [{ index: 0, delta, finish_reason: finish }] });
  const events: Json[] = [chunk({ role: "assistant", content: "" })];
  for (let i = 0; i < (turn.text ?? "").length; i += 6) events.push(chunk({ content: (turn.text ?? "").slice(i, i + 6) }));
  const calls = turn.calls ?? [];
  calls.forEach((c, index) => events.push(chunk({ tool_calls: [{ index, id: c.id, type: "function", function: { name: c.name, arguments: "" } }] })));
  // Arguments of the parallel calls arrive interleaved.
  for (let at = 0; calls.some((c) => at < c.args.length); at += 4) {
    calls.forEach((c, index) => {
      if (at < c.args.length) events.push(chunk({ tool_calls: [{ index, function: { arguments: c.args.slice(at, at + 4) } }] }));
    });
  }
  events.push(chunk({}, turn.finish));
  events.push({ id: "chatcmpl-test", object: "chat.completion.chunk", model: body.model, choices: [], usage: { prompt_tokens: 1000, completion_tokens: 30, total_tokens: 1030, prompt_tokens_details: { cached_tokens: cached } } });
  return events.map((e) => `data: ${JSON.stringify(e)}\n\n`).join("") + "data: [DONE]\n\n";
}

test("openai-compatible: 18 rounds with parallel calls and screenshots, a rejected knob, a cut call", async () => {
  let refusedNone = 0;
  const fake = await serve(openaiError, (req) => {
    openaiCheck(req, "sk-test-groq");
    const { body } = req;
    if (body.reasoning_effort === "none") {
      refusedNone++;
      throw new Reject("`reasoning_effort` must be one of `low`, `medium`, `high`");
    }
    const n = req.n - refusedNone;
    if (n > ROUNDS) return openaiStream(body, { text: "Pronto, deu quatro.", finish: "stop" }, 800);
    return openaiStream(body, {
      text: n % 2 ? `Passo ${n}.` : "",
      calls: [
        { id: `call_${n}a`, name: "click", args: JSON.stringify({ x: n, y: 2, step: n }) },
        { id: `call_${n}b`, name: "type_text", args: JSON.stringify({ text: "coração", step: n }) },
      ],
      finish: "tool_calls",
    }, n === 1 ? 0 : 800);
  });
  try {
    const { results, spoken } = await drive(llmFor("groq", "qwen/qwen3.8-27b", `${fake.url}/v1`));
    assert.equal(refusedNone, 1, "the knob is lowered once and stays lowered");
    assert.equal(fake.rejected.length, 1, "nothing else was refused");
    assert.equal(results.length, ROUNDS + 1);
    assert.deepEqual(results[4]?.calls, [
      { id: "call_5a", name: "click", args: { x: 5, y: 2, step: 5 } },
      { id: "call_5b", name: "type_text", args: { text: "coração", step: 5 } },
    ]);
    assert.deepEqual(results[1]?.tokens, { input: 1000, cached: 800, output: 30 });
    assert.ok(spoken.endsWith("Pronto, deu quatro."));
    for (const body of fake.bodies) assert.ok(countImages(body) <= 4);
    const last = fake.bodies[fake.bodies.length - 1] as Json;
    assert.ok(JSON.stringify(last).includes(OLD_SCREEN));
    assert.ok(last.messages.at(-1).content.some((p: Json) => p.image_url?.url.endsWith(img(ROUNDS))), "the newest screen follows the tool results");
  } finally {
    await fake.close();
  }

  const cut = await serve(openaiError, (req) => {
    openaiCheck(req, "sk-test-xai");
    return openaiStream(req.body, { text: "Vou digitar.", calls: [{ id: "call_cut", name: "type_text", args: '{"text": "um texto que nao ter' }], finish: "length" }, 0);
  });
  try {
    const result = await llmFor("xai", "grok-4.7", `${cut.url}/v1`).run([{ role: "user", text: "digita", image: null }], () => {}).done;
    assert.deepEqual(result.calls, [], "a call with half its arguments is not run");
    assert.equal(result.stop, "length");
    assert.deepEqual(cut.rejected, []);
  } finally {
    await cut.close();
  }
});

// ---------------------------------------------------------------- Gemini generateContent

const geminiError = (message: string) => ({ error: { code: 400, message, status: "INVALID_ARGUMENT" } });

function geminiCheck(req: { path: string; headers: http.IncomingHttpHeaders; body: Json }): void {
  const { body } = req;
  need(/^\/v1beta\/models\/[\w.-]+:streamGenerateContent\?alt=sse$/.test(req.path), `unknown path ${req.path}`);
  need(req.headers["x-goog-api-key"] === "sk-test-gemini", "API key not valid. Please pass a valid API key.");
  for (const k of Object.keys(body)) need(["systemInstruction", "contents", "tools", "generationConfig", "toolConfig"].includes(k), `Invalid JSON payload received. Unknown name "${k}": Cannot find field.`);
  need(body.systemInstruction?.parts?.[0]?.text, "systemInstruction is empty");
  const level = body.generationConfig?.thinkingConfig?.thinkingLevel;
  need(level === undefined || ["minimal", "low", "medium", "high"].includes(level), "Invalid thinking level");
  const banned = (schema: unknown): boolean => !!schema && typeof schema === "object" && (Array.isArray(schema) ? schema.some(banned) : Object.entries(schema as Json).some(([k, v]) => k === "additionalProperties" || k === "$schema" || banned(v)));
  for (const decl of (body.tools?.[0]?.functionDeclarations ?? []) as Json[]) {
    need(NAME.test(decl.name), "Invalid function name");
    need(!banned(decl.parameters), `Invalid JSON payload received. Unknown name "additionalProperties" at 'tools[0].function_declarations[0].parameters': Cannot find field.`);
  }
  const contents = body.contents as Json[];
  need(Array.isArray(contents) && contents[0]?.role === "user", "contents must start with a user turn");
  let calls: Json[] = [];
  contents.forEach((c, i) => {
    need(c.role === "user" || c.role === "model", `contents[${i}].role: invalid`);
    need(i === 0 || c.role !== contents[i - 1]?.role || c.role === "user", `contents[${i}]: two model turns in a row`);
    const parts = c.parts as Json[];
    need(Array.isArray(parts) && parts.length > 0, `contents[${i}].parts: must not be empty`);
    for (const p of parts) {
      const kinds = ["text", "inlineData", "functionCall", "functionResponse"].filter((k) => p[k] !== undefined);
      need(kinds.length === 1, `contents[${i}].parts: required oneof field 'data' must have one initialized field`);
      if (p.inlineData) need(p.inlineData.mimeType === "image/jpeg" && BASE64.test(p.inlineData.data), `contents[${i}]: invalid inlineData`);
    }
    if (c.role === "model") {
      need(calls.length === 0, `contents[${i}]: function call turn must be followed by its function responses`);
      calls = parts.filter((p) => p.functionCall).map((p) => p.functionCall);
      const firstCall = parts.find((p) => p.functionCall);
      if (firstCall) need(firstCall.thoughtSignature === `sig-${firstCall.functionCall.args.step}`, `Function call is missing a thought_signature in functionCall parts. This is required for tools to work correctly. contents[${i}]`);
    } else {
      const responses = parts.filter((p) => p.functionResponse).map((p) => p.functionResponse);
      need(responses.length === calls.length, `Please ensure that the number of function response parts is equal to the number of function call parts of the function call turn. contents[${i}]`);
      responses.forEach((r, j) => {
        need(r.name === calls[j]?.name, `contents[${i}]: function response name does not match the call`);
        need(r.response && typeof r.response === "object" && !Array.isArray(r.response), `contents[${i}]: functionResponse.response must be an object`);
        need(r.id === undefined, `contents[${i}]: unknown function response id`);
      });
      need(parts.slice(0, responses.length).every((p) => p.functionResponse), `contents[${i}]: function responses must come first`);
      calls = [];
    }
  });
  need(contents[contents.length - 1]?.role === "user", "the last turn must be the user's");
}

function geminiStream(chunks: Json[][], finish: string, cached: number): string {
  const events = chunks.map((parts, i) => ({
    candidates: [{ content: { role: "model", parts }, index: 0, ...(i === chunks.length - 1 ? { finishReason: finish } : {}) }],
    usageMetadata: { promptTokenCount: 2000, cachedContentTokenCount: cached, candidatesTokenCount: 20, thoughtsTokenCount: 15, totalTokenCount: 2035 },
    modelVersion: "gemini-test",
  }));
  return events.map((e) => `data: ${JSON.stringify(e)}\r\n\r\n`).join("");
}

test("gemini: 18 rounds with thought signatures, parallel calls and screenshots; malformed call is explained", async () => {
  const fake = await serve(geminiError, (req) => {
    geminiCheck(req);
    const n = req.n;
    if (n > ROUNDS) return geminiStream([[{ text: "Pronto, " }], [{ text: "deu quatro." }]], "STOP", 1500);
    return geminiStream(
      [
        [{ text: "pensando", thought: true }],
        [{ text: `Passo ${n}.` }],
        [{ functionCall: { name: "click", args: { x: n, y: 2, step: n } }, thoughtSignature: `sig-${n}` }],
        [{ functionCall: { name: "type_text", args: { text: "maçã", step: n } } }],
      ],
      "STOP",
      n === 1 ? 0 : 1500,
    );
  });
  try {
    const { results, spoken } = await drive(llmFor("gemini", "gemini-3.8-flash", fake.url));
    assert.deepEqual(fake.rejected, []);
    assert.equal(results.length, ROUNDS + 1);
    assert.deepEqual(results[6]?.calls.map((c) => [c.name, c.args]), [
      ["click", { x: 7, y: 2, step: 7 }],
      ["type_text", { text: "maçã", step: 7 }],
    ]);
    assert.ok(!spoken.includes("pensando"), "thoughts are not spoken");
    assert.deepEqual(results[1]?.tokens, { input: 2000, cached: 1500, output: 35 });
    for (const body of fake.bodies) assert.ok(countImages(body) <= 8);
    const last = fake.bodies[fake.bodies.length - 1] as Json;
    assert.ok(JSON.stringify(last).includes(OLD_SCREEN));
    assert.equal(last.contents.at(-1).parts.at(-1).inlineData.data, img(ROUNDS));
  } finally {
    await fake.close();
  }

  const bad = await serve(geminiError, (req) => {
    geminiCheck(req);
    return geminiStream([[]], "MALFORMED_FUNCTION_CALL", 0);
  });
  try {
    const job = llmFor("gemini", "gemini-3.8-flash", bad.url).run([{ role: "user", text: "clica ali", image: img(1) }], () => {});
    await assert.rejects(job.done, (e: unknown) => e instanceof LlmError && /comando com defeito/.test(e.message) && e.explained.retryable);
    assert.deepEqual(bad.rejected, []);
  } finally {
    await bad.close();
  }
});
