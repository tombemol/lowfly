import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { test } from "node:test";
import { createHistoryArchive } from "../src/engine/cascade/history-archive.ts";
import { compactHistory, createLlm, type Msg } from "../src/engine/cascade/llm.ts";
import type { HttpChunk, HttpRequest, Net, ProviderId, ToolSpec } from "../src/shared/types.ts";

const image = (n: number) => `image-${n}`;
const historyWithImages = (count: number): Msg[] =>
  Array.from({ length: count }, (_, i) => ({ role: "user", text: `step ${i + 1}`, image: image(i + 1) }));
/** One action and its result, the way the engine writes them. */
const step = (n: number, name: string, screen: string | null, output: Record<string, unknown> = { ok: true }): Msg[] => [
  { role: "assistant", text: "", calls: [{ id: `c${n}`, name, args: {} }] },
  { role: "tools", results: [{ id: `c${n}`, name, output }], image: screen },
];
const screens = (history: Msg[]) => history.flatMap((m) => (m.role !== "assistant" && m.image ? [m.image] : []));

test("compactHistory keeps the prompt byte-for-byte at 3, 5 and 8 images", () => {
  for (const count of [3, 5, 8]) {
    const history = historyWithImages(count);
    const before = JSON.stringify(history);
    assert.equal(compactHistory(history), false);
    assert.equal(JSON.stringify(history), before);
  }
});

test("past eight screens only old screens go: a value read at the first step is still there", () => {
  const history: Msg[] = [
    { role: "user", text: "passa o número do pedido para a planilha", image: image(0) },
    ...step(1, "read_clipboard", image(1), { ok: true, text: "Pedido 48213" }),
  ];
  for (let n = 2; n <= 8; n++) history.push(...step(n, "click", image(n)));
  const archive = createHistoryArchive();

  assert.equal(compactHistory(history, archive), true);

  assert.deepEqual(screens(history), [image(6), image(7), image(8)]);
  assert.equal(history.length, 17);
  assert.ok(JSON.stringify(history).includes("Pedido 48213"));
  assert.ok(history.every((m) => m.role !== "assistant" || m.edited));
  assert.equal(archive.all().length, 0);
});

test("compactHistory cuts a long history in batches, never at every step", () => {
  for (const screen of [null, "screen"]) {
    const archive = createHistoryArchive();
    const history: Msg[] = [{ role: "user", text: "abra o editor", image: null }];
    let cuts = 0;
    for (let n = 0; n < 60; n++) {
      history.push(...step(n, "click", screen));
      if (compactHistory(history, archive)) cuts++;
      assert.ok(history.length <= 36);
      assert.equal(history[0]?.role, "user");
    }
    assert.ok(cuts <= 60 / 5, `${cuts} cuts in 60 steps`);
    assert.ok(archive.recall("click").length > 0);
  }
});

test("a long task keeps the question, its answer and the words before an interruption note", () => {
  const said: Msg[] = [
    { role: "user", text: "abre o relatório do mês", image: image(0) },
    { role: "assistant", text: "Achei dois relatórios. Qual deles?", calls: [] },
    { role: "user", text: "o segundo, e manda para a Ana", image: image(1) },
    { role: "user", text: "[LowFly] The user interrupted to stop or correct you. Do what the user says now.", image: image(2) },
  ];
  const words = said.map((m) => (m.role === "tools" ? "" : m.text));
  const history: Msg[] = [{ role: "user", text: "abre o navegador", image: null }, ...step(100, "open_app", null), { role: "assistant", text: "Pronto.", calls: [] }, ...said];
  for (let n = 0; n < 40; n++) {
    history.push(...step(n, "click", image(n + 3)));
    compactHistory(history);
    const kept = history.flatMap((m) => (m.role !== "tools" && words.includes(m.text) ? [m.text] : []));
    assert.deepEqual(kept, words, `after step ${n + 1}`);
  }
});

test("a long active turn retains its request, the last tool result and no raw clipboard in recall", () => {
  const archive = createHistoryArchive();
  const history: Msg[] = [{ role: "user", text: "abra o editor", image: "initial" }];
  for (let i = 0; i < 40; i++) {
    history.push(
      { role: "assistant", text: "", calls: [{ name: "read_clipboard", id: String(i), args: {} }] },
      { role: "tools", image: image(i), results: [{ name: "read_clipboard", id: String(i), output: { ok: true, text: "secret123" } }] },
    );
    compactHistory(history, archive);
    assert.ok(history.length <= 36);
    assert.ok(history.some(m => m.role === "user" && m.text === "abra o editor"));
    assert.ok(history.filter(m => m.role === "user" && m.compacted).length <= 1);
    const tail = history.at(-1);
    assert.ok(tail?.role === "tools" && tail.results[0]?.id === String(i));
    assert.equal(history.at(-2)?.role, "assistant");
  }
  assert.ok(archive.recall("read_clipboard").length > 0);
  assert.ok(archive.all().every((record) => record.role !== "tools" || record.hadImage));
  assert.equal(archive.recall("secret123").length, 0);
  assert.equal(archive.recall("compactado").length, 0);
});

test("history archive recall folds Portuguese accents and favors recent matches", () => {
  const archive = createHistoryArchive(8);
  archive.append({ step: 1, atMs: 10, role: "user", text: "Ajuste as Configurações de rede", toolNames: [], hadImage: false });
  archive.append({ step: 2, atMs: 20, role: "assistant", text: "As configurações foram salvas", toolNames: [], hadImage: false });
  archive.append({ step: 3, atMs: 30, role: "tools", text: "Outro resultado", toolNames: ["click"], hadImage: false });

  const matches = archive.recall("configuracoes");

  assert.deepEqual(matches.map((record) => record.step), [2, 1]);
});

type Json = Record<string, any>; // eslint-disable-line @typescript-eslint/no-explicit-any

const history: Msg[] = [{ role: "user", text: "hello", image: null }];

function successfulSse(provider: ProviderId): string {
  if (["openai", "openrouter", "groq", "xai"].includes(provider)) {
    return `data: ${JSON.stringify({ choices: [{ delta: { content: "ok" }, finish_reason: "stop" }] })}\n\n`;
  }
  if (provider === "anthropic") {
    const events = [
      { type: "content_block_start", index: 0, content_block: { type: "text", text: "" } },
      { type: "content_block_delta", index: 0, delta: { type: "text_delta", text: "ok" } },
      { type: "content_block_stop", index: 0 },
      { type: "message_delta", delta: { stop_reason: "end_turn" }, usage: { output_tokens: 1 } },
      { type: "message_stop" },
    ];
    return events.map((event) => `event: ${event.type}\ndata: ${JSON.stringify(event)}\n\n`).join("");
  }
  return `data: ${JSON.stringify({ candidates: [{ content: { role: "model", parts: [{ text: "ok" }] }, finishReason: "STOP" }] })}\n\n`;
}

/** What a server answers: its status and its events (or its error). */
const reply = (status: number, ...events: Json[]): HttpChunk[] => [
  { type: "head", status },
  { type: "chunk", text: events.map((e) => (status === 200 ? `data: ${JSON.stringify(e)}\n\n` : JSON.stringify(e))).join("") },
  { type: "end" },
];

/** Sends `replies` first, then a plain "ok" to every request. */
function recordingNet(provider: ProviderId, replies: HttpChunk[][] = []): { net: Net; requests: HttpRequest[] } {
  const requests: HttpRequest[] = [];
  const net: Net = {
    socket: async () => {
      throw new Error("no sockets in these tests");
    },
    request: async () => {
      throw new Error("request() is not used by the cascade LLM");
    },
    async stream(request, onChunk) {
      const usual: HttpChunk[] = [{ type: "head", status: 200 }, { type: "chunk", text: successfulSse(provider) }, { type: "end" }];
      for (const chunk of replies[requests.push(request) - 1] ?? usual) onChunk(chunk);
      return { cancel: () => {} };
    },
  };
  return { net, requests };
}

function requestBody(request: HttpRequest): Json {
  return JSON.parse(request.body ?? "{}") as Json;
}

function llmFor(provider: ProviderId, model: string, replies?: HttpChunk[][], chatgptAuth = false) {
  const recording = recordingNet(provider, replies);
  const llm = createLlm({
    provider,
    model,
    endpoint: "https://example.test/v1",
    systemPrompt: "system",
    tools: [],
    net: recording.net,
    sleep: async () => {},
    chatgptAuth,
  });
  return { ...recording, llm };
}

const effortOf = (body: Json): unknown =>
  body.output_config?.effort ?? body.reasoning?.effort ?? body.reasoning_effort ?? body.generationConfig?.thinkingConfig?.thinkingLevel;

test("every provider is asked for little effort, and reflect raises it for one request only", async () => {
  const cases: [ProviderId, string, string, string, boolean?][] = [
    ["anthropic", "claude-sonnet-5-6", "low", "medium"],
    ["gemini", "gemini-3.8-flash", "low", "medium"],
    ["openrouter", "anthropic/claude-sonnet-5.6", "minimal", "medium"],
    ["openai", "gpt-6.1-terra", "low", "medium", true], // ChatGPT login: the model's own default is "medium"
    ["openai", "gpt-6-luna", "none", "none"], // Chat Completions takes tools with nothing but "none"
    ["groq", "qwen/qwen3.8-27b", "none", "none"],
    ["xai", "grok-4.7", "low", "low"], // its own default is "high"
  ];
  for (const [provider, model, usual, raised, chatgptAuth] of cases) {
    const { llm, requests } = llmFor(provider, model, undefined, chatgptAuth);
    for (const mode of [undefined, "fast", "reflect", undefined] as const) await llm.run(history, () => {}, { mode }).done;
    assert.deepEqual(requests.map((r) => effortOf(requestBody(r))), [usual, usual, raised, usual], `${provider} ${model}`);
  }
});

test("the services that cache a conversation only when asked are asked: Claude on OpenRouter and Grok", async () => {
  const sent = async (provider: ProviderId, model: string) => {
    const { llm, requests } = llmFor(provider, model);
    for (let i = 0; i < 2; i++) await llm.run(history, () => {}).done;
    return requests.map((r) => [requestBody(r).cache_control?.type, r.headers?.["x-grok-conv-id"]]);
  };
  assert.deepEqual(await sent("openrouter", "anthropic/claude-sonnet-5.6"), [["ephemeral", undefined], ["ephemeral", undefined]]);
  assert.deepEqual(await sent("openrouter", "openai/gpt-6.1-terra"), [[undefined, undefined], [undefined, undefined]]);
  const [first, second] = await sent("xai", "grok-4.7");
  assert.match(String(first?.[1]), /^[\da-f-]{36}$/);
  assert.deepEqual(second, first, "the same server for the whole session");
  assert.notDeepEqual((await sent("xai", "grok-4.7"))[0], first);
});

test("a refused reflect goes back to the usual request at once, whatever the error says", async () => {
  for (const [provider, model] of [["anthropic", "claude-sonnet-5-6"], ["gemini", "gemini-3.8-flash"], ["openrouter", "openai/gpt-6.1-terra"]] as const) {
    for (const complaint of ["Invalid value for effort, thinking or reasoning", "Bad request"]) {
      const usual = llmFor(provider, model);
      await usual.llm.run(history, () => {}).done;
      const { llm, requests } = llmFor(provider, model, [reply(400, { error: { message: complaint } })]);
      await llm.run(history, () => {}, { mode: "reflect" }).done;
      await llm.run(history, () => {}, { mode: "reflect" }).done;
      assert.deepEqual(requests.slice(1).map(requestBody), [requestBody(usual.requests[0]!), requestBody(usual.requests[0]!)], `${provider}: ${complaint}`);
    }
  }
});

test("a broken tool call is asked for again, once, and the error that quotes it changes nothing else", async () => {
  const error = {
    message: "Failed to call a function. Please adjust your prompt. See 'failed_generation' for more details.",
    code: "tool_use_failed",
    failed_generation: '{"name": "click", "arguments": {"target": "Imagem de fundo"',
  };
  for (const [provider, model, broken] of [
    ["groq", "qwen/qwen3.8-27b", reply(400, { error })],
    ["groq", "qwen/qwen3.8-27b", reply(200, { error })],
    ["gemini", "gemini-3.8-flash", reply(200, { candidates: [{ finishReason: "MALFORMED_FUNCTION_CALL" }] })],
  ] as const) {
    const once = llmFor(provider, model, [broken]);
    assert.equal((await once.llm.run(historyWithImages(1), () => {}).done).text, "ok");
    assert.equal(once.requests.length, 2);
    assert.equal(once.requests[1]?.body, once.requests[0]?.body);

    const twice = llmFor(provider, model, [broken, broken]);
    await assert.rejects(twice.llm.run(historyWithImages(1), () => {}).done);
    assert.equal(twice.requests.length, 2);
  }
});

test("a local model that opened with too little context says what to change, at the first refusal", async () => {
  const message = "request (7213 tokens) exceeds the available context size (4096 tokens), try increasing it";
  for (const provider of ["ollama", "custom"] as const) {
    for (const status of [400, 200]) {
      const { llm, requests } = llmFor(provider, "mimo-v2.6", [reply(status, { error: { code: 400, message, type: "exceed_context_size_error" } })]);
      await assert.rejects(llm.run(history, () => {}).done, /aumente o contexto/i);
      assert.equal(requests.length, 1, `${provider} ${status}`);
    }
  }
});

test("Responses API: an overload is tried again, a refusal is said and a cut answer is explained", async () => {
  const hear = async (...replies: Json[][]): Promise<string> => {
    let said = "";
    const { llm } = llmFor("openai", "gpt-6.1-terra", replies.map((events) => reply(200, ...events)), true);
    await llm.run(history, (delta) => (said += delta)).done;
    return said;
  };
  const words = (type: string, ...deltas: string[]): Json[] => [...deltas.map((delta) => ({ type, delta })), { type: "response.completed", response: {} }];
  const cut = (reason: string): Json[] => [{ type: "response.incomplete", response: { incomplete_details: { reason } } }];

  const overload = { type: "error", code: "server_error", message: "The server is overloaded. Please try again.", param: null };
  assert.equal(await hear([overload], words("response.output_text.delta", "Pronto.")), "Pronto.");
  assert.equal(await hear(words("response.refusal.delta", "Não posso ", "ajudar com isso.")), "Não posso ajudar com isso.");
  await assert.rejects(hear(cut("content_filter")), /não quis responder/);
  await assert.rejects(hear(cut("max_output_tokens")), /cortou a resposta/);
});

test("omitting run options preserves the existing OpenAI, Gemini and Anthropic request bodies", async () => {
  const openai = llmFor("openai", "gpt-6.1-terra");
  await openai.llm.run(history, () => {}).done;
  assert.deepEqual(requestBody(openai.requests[0]!), {
    model: "gpt-6.1-terra",
    stream: true,
    messages: [{ role: "system", content: "system" }, { role: "user", content: "hello" }],
    stream_options: { include_usage: true },
    reasoning_effort: "none",
  });

  const gemini = llmFor("gemini", "gemini-3.8-flash");
  await gemini.llm.run(history, () => {}).done;
  assert.deepEqual(requestBody(gemini.requests[0]!), {
    systemInstruction: { parts: [{ text: "system" }] },
    contents: [{ role: "user", parts: [{ text: "hello" }] }],
    generationConfig: { thinkingConfig: { thinkingLevel: "low" } },
  });

  const anthropic = llmFor("anthropic", "claude-sonnet-5-6");
  await anthropic.llm.run(history, () => {}).done;
  assert.deepEqual(requestBody(anthropic.requests[0]!), {
    model: "claude-sonnet-5-6",
    max_tokens: 16000,
    stream: true,
    system: [{ type: "text", text: "system", cache_control: { type: "ephemeral" } }],
    messages: [{ role: "user", content: [{ type: "text", text: "hello" }] }],
    output_config: { effort: "low" },
    cache_control: { type: "ephemeral" },
  });
});

// ---------------------------------------------------------------- strict servers

const TOOLS: ToolSpec[] = ["click", "type_text"].map((name) => ({ name, description: name, parameters: { type: "object", properties: {}, required: [] } }));

class Refused extends Error {}
const need = (ok: unknown, message: string) => {
  if (!ok) throw new Refused(message);
};
const digest = (value: unknown) => createHash("sha256").update(JSON.stringify(value)).digest("base64");
/** Claude signs its thinking together with everything that came before it. */
const signature = (messages: Json[], at: number) =>
  digest(messages.slice(0, at).map((m) => [m.role, m.tool_calls, Array.isArray(m.content) ? m.content.filter((b: Json) => b.type !== "thinking") : m.content]));
const SIGNED = "Invalid `signature` in `thinking` block. The block is bound to a different conversation.";

function anthropicCheck(body: Json): void {
  need(body.thinking === undefined, '"thinking.type.enabled" is not supported for this model. Use "output_config.effort" to control thinking behavior.');
  need(["low", "medium", "high"].includes(body.output_config?.effort), "output_config.effort: invalid");
  const messages = body.messages as Json[];
  need(messages[0]?.role === "user" && messages.at(-1)?.role === "user", "messages: must start and end with the user role");
  let open: string[] = [];
  messages.forEach((m, i) => {
    const blocks = m.content as Json[];
    need(blocks.length > 0 && blocks.every((b) => b.type !== "text" || b.text.trim()), `messages.${i}: text content blocks must contain non-whitespace text`);
    assertSame(blocks.filter((b) => b.type === "tool_result").map((b) => b.tool_use_id), open, `messages.${i}: \`tool_use\` ids were found without \`tool_result\` blocks immediately after`);
    open = blocks.filter((b) => b.type === "tool_use").map((b) => b.id);
    need(blocks.at(-1)?.type !== "thinking", `messages.${i}: The final block in an assistant message cannot be \`thinking\`.`);
    for (const b of blocks) if (b.type === "thinking") need(b.signature === signature(messages, i), `messages.${i}.content.0: ${SIGNED}`);
  });
}

const assertSame = (got: unknown, want: unknown, message: string) => need(JSON.stringify(got) === JSON.stringify(want), message);

function chatCheck(provider: ProviderId, body: Json): void {
  if (provider === "openai") {
    need(!body.model.startsWith("gpt-6.1"), `Function tools are not supported for ${body.model} in /v1/chat/completions. Use /v1/responses instead.`);
    need(body.reasoning_effort === "none", `Function tools with reasoning_effort are not supported for ${body.model} in /v1/chat/completions. To use function tools, use /v1/responses or set reasoning_effort to 'none'.`);
  }
  const messages = body.messages as Json[];
  need(provider !== "groq" || JSON.stringify(messages).split('"image_url":{').length <= 4, "Too many images provided. This model supports up to 3 images");
  let open: string[] = [];
  messages.forEach((m, i) => {
    if (m.role === "tool") need(open.shift() === m.tool_call_id, "messages with role 'tool' must be a response to a preceding message with 'tool_calls'.");
    else need(open.length === 0, "An assistant message with 'tool_calls' must be followed by tool messages responding to each 'tool_call_id'.");
    if (m.role !== "assistant") return;
    need(m.content || m.tool_calls, `Invalid value for 'content': expected a string, got null. (messages.[${i}].content)`);
    open = ((m.tool_calls ?? []) as Json[]).map((c) => c.id);
    for (const d of (m.reasoning_details ?? []) as Json[]) need(d.signature === signature(messages, i), `messages.${i}.content.0: ${SIGNED}`);
  });
  need(open.length === 0, "tool_call_ids did not have response messages");
}

function responsesCheck(body: Json): void {
  // Left out, the server tries strict mode, where every optional parameter of a tool becomes required.
  need(body.tools.every((t: Json) => t.strict === false), "tools: strict");
  let open: string[] = [];
  for (const item of body.input as Json[]) {
    if (item.type === "function_call") open.push(item.call_id);
    else if (item.type === "function_call_output") need(open.shift() === item.call_id, `No tool call found for function call output with call_id ${item.call_id}.`);
    else need(open.length === 0 && item.content.length > 0, `No tool output found for function call ${open[0]}.`);
  }
  need(open.length === 0, `No tool output found for function call ${open[0]}.`);
}

function geminiCheck(body: Json): void {
  need(["low", "medium", "high"].includes(String(body.generationConfig?.thinkingConfig?.thinkingLevel).toLowerCase()), "Thinking level MINIMAL is not supported for this model.");
  const contents = body.contents as Json[];
  need(contents[0]?.role === "user" && contents.at(-1)?.role === "user", "Please ensure that function call turn comes immediately after a user turn or after a function response turn.");
  let open: string[] = [];
  for (const { parts } of contents) {
    need(parts.length > 0, "contents.parts must not be empty");
    assertSame(parts.flatMap((p: Json) => (p.functionResponse ? [p.functionResponse.name] : [])), open, "Please ensure that the number of function response parts is equal to the number of function call parts of the function call turn.");
    const calls = (parts as Json[]).filter((p) => p.functionCall);
    need(calls.length === 0 || calls[0]?.thoughtSignature, "Function call is missing a thought_signature in functionCall parts.");
    open = calls.map((p) => p.functionCall.name);
  }
}

interface Turn {
  text?: string;
  calls?: { id: string; name: string }[];
}

/** The stream each API sends for a turn. Claude signs its thinking; Gemini signs its first call. */
function answer(provider: ProviderId, url: string, body: Json, { text = "", calls = [] }: Turn): string {
  let events: Json[];
  if (provider === "anthropic") {
    const blocks = [
      { type: "thinking", thinking: "", signature: signature(body.messages, body.messages.length) },
      ...(text ? [{ type: "text", text }] : []),
      ...calls.map((c) => ({ type: "tool_use", ...c, input: {} })),
    ];
    events = blocks.flatMap((content_block, index) => [{ type: "content_block_start", index, content_block }, { type: "content_block_stop", index }]);
    events.push({ type: "message_delta", delta: { stop_reason: calls.length ? "tool_use" : "end_turn" } });
  } else if (provider === "gemini") {
    const parts = [...(text ? [{ text }] : []), ...calls.map((c, i) => ({ functionCall: { name: c.name, args: {} }, ...(i ? {} : { thoughtSignature: "signed" }) }))];
    events = [{ candidates: [{ content: { role: "model", parts }, finishReason: "STOP" }] }];
  } else if (url.endsWith("/responses")) {
    events = [
      ...(text ? [{ type: "response.output_text.delta", delta: text }] : []),
      ...calls.map((c) => ({ type: "response.output_item.done", item: { type: "function_call", call_id: c.id, name: c.name, arguments: "{}" } })),
      { type: "response.completed", response: {} },
    ];
  } else {
    const delta = {
      content: text,
      tool_calls: calls.map((c, index) => ({ index, id: c.id, type: "function", function: { name: c.name, arguments: "{}" } })),
      ...(provider === "openrouter" ? { reasoning_details: [{ type: "reasoning.text", index: 0, text: "", signature: signature(body.messages, body.messages.length) }] } : {}),
    };
    events = [{ choices: [{ delta, finish_reason: calls.length ? "tool_calls" : "stop" }] }];
  }
  return events.map((e) => `data: ${JSON.stringify(e)}\n\n`).join("");
}

/** A model behind a server that refuses what the real one refuses. */
function strict(provider: ProviderId, model: string, chatgptAuth = false) {
  const refused: string[] = [];
  const requests: HttpRequest[] = [];
  let next: Turn = {};
  const net: Net = {
    ...recordingNet(provider).net,
    async stream(request, onChunk) {
      requests.push(request);
      const body = requestBody(request);
      let status = 200;
      let text: string;
      try {
        if (provider === "anthropic") anthropicCheck(body);
        else if (provider === "gemini") geminiCheck(body);
        else if (request.url.endsWith("/responses")) responsesCheck(body);
        else chatCheck(provider, body);
        text = answer(provider, request.url, body, next);
      } catch (error) {
        if (!(error instanceof Refused)) throw error;
        refused.push(error.message);
        status = 400;
        text = JSON.stringify({ error: { message: error.message } });
      }
      onChunk({ type: "head", status });
      onChunk({ type: "chunk", text });
      onChunk({ type: "end" });
      return { cancel: () => {} };
    },
  };
  const endpoint = provider === "openai" ? "https://api.openai.com/v1" : "https://example.test/v1";
  const llm = createLlm({ provider, model, endpoint, systemPrompt: "system", tools: TOOLS, net, sleep: async () => {}, chatgptAuth });
  return {
    llm,
    refused,
    requests,
    /** One model step, written to the history the way the engine does it. */
    async ask(history: Msg[], turn: Turn, mode?: "reflect"): Promise<void> {
      next = turn;
      const result = await llm.run(history, () => {}, { mode }).done;
      history.push({ role: "assistant", text: result.text, calls: result.calls, raw: result.raw });
    },
  };
}

test("a model that stays silent, as the prompt asks, does not spoil the next request", async () => {
  for (const [provider, model] of [["openai", "gpt-6-luna"], ["groq", "qwen/qwen3.8-27b"], ["anthropic", "claude-sonnet-5-6"], ["gemini", "gemini-3.8-flash"]] as const) {
    const server = strict(provider, model);
    const history: Msg[] = [{ role: "user", text: "amor, cadê a chave do carro?", image: null }];
    await server.ask(history, {});
    history.push({ role: "user", text: "abre o Chrome", image: null });
    await server.ask(history, { text: "Abrindo." });
    assert.deepEqual(server.refused, [], provider);
  }
});

test("Groq never gets a fourth screen, so the model never goes blind", async () => {
  const server = strict("groq", "qwen/qwen3.8-27b");
  const history = historyWithImages(6);
  await server.ask(history, { text: "ok" });
  assert.deepEqual(server.refused, []);
  assert.equal(server.llm.textOnly, false);
  assert.deepEqual(server.requests[0]?.body?.match(/image-\d/g), [image(4), image(5), image(6)]);
  assert.equal(screens(history).length, 6, "the history itself is not touched");
});

test("Claude on OpenRouter gets no signed reasoning back once the history was compacted", async () => {
  const server = strict("openrouter", "anthropic/claude-sonnet-5.6");
  const history = historyWithImages(8);
  await server.ask(history, { calls: [{ id: "c1", name: "click" }] });
  history.push({ role: "tools", results: [{ id: "c1", name: "click", output: { ok: true } }], image: image(9) });
  assert.ok(compactHistory(history));
  await server.ask(history, { calls: [{ id: "c2", name: "click" }] });
  history.push({ role: "tools", results: [{ id: "c2", name: "click", output: { ok: true } }], image: null });
  await server.ask(history, { text: "Pronto." });
  assert.deepEqual(server.refused, []);
  assert.match(server.requests[2]?.body ?? "", /reasoning_details/, "what it thought after the cut still goes back");
});

test("GPT-6.1 Terra starts on the Responses API, the only one where it takes tools; another model moves there and stays", async () => {
  for (const [model, paths] of [
    ["gpt-6.1-terra", ["/responses", "/responses"]],
    ["gpt-6.1-sol", ["/chat/completions", "/responses", "/responses"]],
  ] as const) {
    const server = strict("openai", model);
    const history: Msg[] = [{ role: "user", text: "abre o Chrome", image: null }];
    await server.ask(history, { text: "Abrindo." });
    history.push({ role: "user", text: "fecha", image: null });
    await server.ask(history, { text: "Fechei." });
    assert.deepEqual(server.requests.map((r) => r.url.split("/v1")[1]), paths);
    assert.equal(server.requests.at(-1)?.headers?.authorization, "Bearer {{key:openai}}");
    assert.equal(history.at(-1)?.role === "assistant" && history.at(-1)?.text, "Fechei.");
  }
  // A proxy may not have that API.
  const proxy = recordingNet("openai");
  await createLlm({ provider: "openai", model: "gpt-6.1-terra", endpoint: "https://proxy.test/v1", systemPrompt: "system", tools: TOOLS, net: proxy.net }).run([{ role: "user", text: "oi", image: null }], () => {}).done;
  assert.equal(proxy.requests[0]?.url, "https://proxy.test/v1/chat/completions");
});

/** Requests, silence, parallel calls, failures and interruptions for long enough to compact many times. */
for (const [provider, model, chatgptAuth] of [
  ["openai", "gpt-6-luna", false],
  ["openai", "gpt-6.1-terra", true],
  ["openrouter", "anthropic/claude-sonnet-5.6", false],
  ["groq", "qwen/qwen3.8-27b", false],
  ["anthropic", "claude-sonnet-5-6", false],
  ["gemini", "gemini-3.8-flash", false],
] as const) {
  test(`${provider} ${model}: no request of a long session is refused`, async () => {
    const server = strict(provider, model, chatgptAuth);
    const archive = createHistoryArchive();
    const history: Msg[] = [];
    let seed = 11;
    const chance = (p: number) => (seed = (seed * 16807) % 2147483647) / 2147483647 < p;
    for (let n = 0; n < 200; n++) {
      if (history.at(-1)?.role !== "tools" || chance(0.1)) history.push({ role: "user", text: `pedido ${n}`, image: chance(0.8) ? image(n) : null });
      compactHistory(history, archive);
      const calls = [{ id: `a${n}`, name: "click" }, { id: `b${n}`, name: "type_text" }].slice(0, chance(0.3) ? 2 : 1);
      const turn = chance(0.1) ? {} : chance(0.1) ? { text: `Resposta ${n}.` } : { text: chance(0.3) ? `Passo ${n}.` : "", calls };
      await server.ask(history, turn, chance(0.2) ? "reflect" : undefined);
      const last = history.at(-1);
      if (last?.role === "assistant" && last.calls.length) {
        history.push({ role: "tools", results: last.calls.map((c) => ({ id: c.id, name: c.name, output: { ok: true } })), image: chance(0.7) ? image(n) : null });
      }
    }
    assert.deepEqual(server.refused, []);
    assert.equal(server.requests.length, 200);
    assert.equal(server.llm.textOnly, false);
    assert.ok(archive.all().length > 0);
  });
}
