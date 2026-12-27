import assert from "node:assert/strict";
import { test } from "node:test";
import { activeModel, CATALOG, estimateUsd } from "../src/providers/catalog.ts";
import { checkProvider, isBrainModel } from "../src/providers/check.ts";
import { DEFAULT_CONFIG, PROVIDERS } from "../src/shared/types.ts";
import type { HttpRequest, HttpResponse, Net } from "../src/shared/types.ts";

function netOf(handler: (req: HttpRequest) => { status?: number; body?: string } | Error) {
  const requests: HttpRequest[] = [];
  const net: Net = {
    socket: async () => {
      throw new Error("unused");
    },
    async request(req): Promise<HttpResponse> {
      requests.push(req);
      const reply = handler(req);
      if (reply instanceof Error) throw reply.message;
      return { status: reply.status ?? 200, headers: {}, body: reply.body ?? "" };
    },
    stream: async () => {
      throw new Error("the check never generates tokens");
    },
  };
  return { net, requests };
}

test("catalog: every provider is complete and consistent", () => {
  for (const id of PROVIDERS) {
    const p = CATALOG[id];
    assert.equal(p.id, id);
    assert.ok(p.name && p.blurb, id);
    if (id === "custom") continue;
    assert.ok(p.models.length >= 1 && p.models.length <= 4, `${id} has 1-4 models`);
    assert.ok(p.models.some((m) => m.id === p.defaultModel), `${id} default is listed`);
    assert.ok(/^https?:\/\//.test(p.endpoint), id);
    for (const m of p.models) assert.ok(m.note.length > 0 && m.note.length < 100, `${id}/${m.id} note`);
    if (p.defaultVoice) assert.ok(p.voices.some((v) => v.id === p.defaultVoice));
  }
  assert.equal(activeModel({ ...DEFAULT_CONFIG, provider: "anthropic" }).mode, "cascade");
  assert.equal(activeModel({ ...DEFAULT_CONFIG, provider: "openai", models: { openai: "gpt-realtime-9" } }).mode, "realtime");
  assert.equal(estimateUsd("openai", "gpt-6.1-terra", { input: 1e6, cached: 0, output: 1e6 }), 6);
  assert.equal(estimateUsd("groq", "qwen/qwen3.8-27b", { input: 1e6, cached: 0, output: 1e6 }), 4.8);
  assert.equal(estimateUsd("custom", "local-model", { input: 10, cached: 0, output: 10 }), null);
});

test("check: gemini lists chat and live models only, catalog first, key in header", async () => {
  const body = JSON.stringify({
    models: [
      { name: "models/gemini-embedding-2", displayName: "Embedding", supportedGenerationMethods: ["embedContent"] },
      { name: "models/gemini-3.8-flash-tts", displayName: "TTS", supportedGenerationMethods: ["generateContent"] },
      { name: "models/gemini-nano-banana-3", displayName: "Nano Banana 3", supportedGenerationMethods: ["generateContent"] },
      { name: "models/gemini-helium", displayName: "Gemini Helium", supportedGenerationMethods: ["generateContent"] },
      { name: "models/gemini-3.8-flash", displayName: "Gemini 3.8 Flash", supportedGenerationMethods: ["generateContent"] },
      { name: "models/gemini-4-live", displayName: "Gemini 4 Live", supportedGenerationMethods: ["bidiGenerateContent"] },
      { name: "models/gemini-live-1", displayName: "Gemini Live 1", supportedGenerationMethods: [] },
      { name: "models/gemini-transcribe-1", displayName: "Transcribe", supportedGenerationMethods: ["generateContent"] },
    ],
  });
  const { net, requests } = netOf(() => ({ body }));
  const result = await checkProvider(net, "gemini", DEFAULT_CONFIG);
  assert.equal(result.ok, true);
  assert.match(result.message, /Chave funcionando/);
  assert.deepEqual(result.models.map((m) => m.id), ["gemini-4-live", "gemini-live-1", "gemini-3.8-flash", "gemini-helium"]);
  assert.equal(result.models[3]?.mode, "cascade");
  assert.equal(requests.length, 1);
  assert.equal(requests[0]?.method ?? "GET", "GET");
  assert.equal(requests[0]?.headers?.["x-goog-api-key"], "{{key:gemini}}");
  assert.ok(!requests[0]?.url.includes("key="));
});

test("check: openai-style list drops embeddings, tts, image and moderation", async () => {
  const ids = ["gpt-6.1-terra", "gpt-realtime-2.1", "text-embedding-4-large", "tts-2", "gpt-image-3", "omni-moderation-latest", "whisper-1", "gpt-transcribe", "gpt-6.2-sol"];
  const { net } = netOf(() => ({ body: JSON.stringify({ object: "list", data: ids.map((id) => ({ id, object: "model" })) }) }));
  const result = await checkProvider(net, "openai", { ...DEFAULT_CONFIG, provider: "openai" });
  assert.deepEqual(result.models.map((m) => m.id), ["gpt-realtime-2.1", "gpt-6.1-terra", "gpt-6.2-sol"]);
  assert.ok(isBrainModel("meta-llama/llama-3.3-70b-instruct"));
  assert.ok(!isBrainModel("openai/gpt-oss-safeguard-20b"));
  assert.ok(!isBrainModel("grok-voice-3.0"), "it cannot see the screen");
});

test("check: each failure says what to do", async () => {
  const expectFail = async (provider: Parameters<typeof checkProvider>[1], reply: { status?: number; body?: string } | Error, pattern: RegExp, config = DEFAULT_CONFIG) => {
    const { net } = netOf(() => reply);
    const result = await checkProvider(net, provider, { ...config, provider });
    assert.equal(result.ok, false);
    assert.deepEqual(result.models, []);
    assert.match(result.message, pattern, result.message);
  };
  // wrong key, in each provider's own shape
  await expectFail("openai", { status: 401, body: '{"error":{"message":"Incorrect API key provided: sk-abc","code":"invalid_api_key"}}' }, /chave de OpenAI não foi aceita/);
  await expectFail("gemini", { status: 400, body: '{"error":{"code":400,"message":"API key not valid. Please pass a valid API key.","status":"INVALID_ARGUMENT"}}' }, /chave de Google Gemini não foi aceita/);
  await expectFail("anthropic", { status: 401, body: '{"type":"error","error":{"type":"authentication_error","message":"invalid x-api-key"}}' }, /chave de Anthropic Claude não foi aceita/);
  // no permission
  await expectFail("xai", { status: 403, body: '{"error":"The API key does not have permission"}' }, /não tem permissão/);
  // no credit, quota
  await expectFail("openrouter", { status: 402, body: '{"error":{"message":"Insufficient credits"}}' }, /Sem crédito em OpenRouter/);
  await expectFail("openai", { status: 429, body: '{"error":{"code":"insufficient_quota","message":"You exceeded your current quota"}}' }, /Sem crédito/);
  await expectFail("groq", { status: 429, body: '{"error":{"message":"Rate limit reached"}}' }, /Limite de uso de Groq/);
  // missing key, offline
  await expectFail("groq", new Error("Falta a chave de API de Groq."), /Falta a chave de API de Groq/);
  await expectFail("anthropic", new Error("error sending request: operation timed out"), /Anthropic Claude demorou demais para responder\. Confira a internet/);
  // wrong endpoint
  await expectFail("openai", { status: 404, body: "<html>Not Found</html>" }, /endereço de OpenAI está errado/, { ...DEFAULT_CONFIG, endpoints: { openai: "https://api.openai.com/v2" } });
  await expectFail("custom", { body: "<html>hello</html>" }, /não parece uma API de modelos/, { ...DEFAULT_CONFIG, endpoints: { custom: "http://192.168.0.5:1234" } });
  await expectFail("custom", { body: "{}" }, /Informe o endereço/);
  await expectFail("openai", new Error("dns error: failed to lookup address"), /Não achei o servidor/, { ...DEFAULT_CONFIG, endpoints: { openai: "https://api.opnai.com/v1" } });
  // Ollama
  await expectFail("ollama", new Error("error sending request: connection refused"), /Ollama não está rodando/);
  await expectFail("ollama", { body: '{"object":"list","data":[]}' }, /ollama pull mimo-v2\.6/);
});

test("check: ollama tags match the catalog; openrouter verifies the key before the public list", async () => {
  const ollama = netOf(() => ({ body: JSON.stringify({ object: "list", data: [{ id: "qwen4:latest" }, { id: "nomic-embed-text:latest" }, { id: "llava:13b" }] }) }));
  const local = await checkProvider(ollama.net, "ollama", { ...DEFAULT_CONFIG, provider: "ollama" });
  assert.equal(local.ok, true);
  assert.match(local.message, /Conectado/);
  assert.deepEqual(local.models.map((m) => m.id), ["qwen4", "llava:13b"]);
  assert.equal(ollama.requests[0]?.url, "http://127.0.0.1:11434/v1/models");
  assert.equal(ollama.requests[0]?.headers?.authorization, undefined);

  const or = netOf((req) => (req.url.endsWith("/key") ? { status: 401, body: '{"error":{"message":"No auth credentials found","code":401}}' } : { body: '{"data":[{"id":"openai/gpt-6.1-terra"}]}' }));
  const bad = await checkProvider(or.net, "openrouter", { ...DEFAULT_CONFIG, provider: "openrouter" });
  assert.equal(bad.ok, false);
  assert.match(bad.message, /chave de OpenRouter não foi aceita/);
  assert.equal(or.requests.length, 1);
});
