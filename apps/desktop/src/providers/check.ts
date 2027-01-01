import type { AppConfig, HttpRequest, Net, ProviderId } from "../shared/types.ts";
import type { ModelInfo } from "./catalog.ts";
import { activeModel, CATALOG } from "./catalog.ts";
import { explainHttp, explainThrown } from "./errors.ts";

export interface CheckResult {
  ok: boolean;
  /** pt-BR, ready to show: "Chave funcionando" or what is wrong and how to fix it. */
  message: string;
  /** Models this key can use, catalog entries first. Empty when the check failed. */
  models: ModelInfo[];
  activeListed?: boolean;
}

/** Things a voice-and-screen assistant cannot use as its brain. */
const NOT_A_BRAIN =
  /embed|tts|grok-voice|speech|whisper|transcri|translate|moderation|guard|safeguard|image|imagine|banana|imagen|dall-e|sora|veo|video|lyria|music|aqa|rerank|robotics|deep-research|antigravity|decision|genie|computer-use|audio-preview|davinci|babbage/i;

export function isBrainModel(id: string): boolean {
  return !NOT_A_BRAIN.test(id);
}

function fail(message: string): CheckResult {
  return { ok: false, message, models: [] };
}

function isHttpOk(status: number): boolean {
  return status >= 200 && status < 300;
}

function hasValidJsonBody(body: string, allowSse = false): boolean {
  const trimmed = body.trim();
  if (!trimmed) return false;
  try {
    const parsed: unknown = JSON.parse(trimmed);
    return parsed !== null && typeof parsed === "object";
  } catch {
    if (!allowSse) return false;
  }
  for (const line of trimmed.split(/\r?\n/)) {
    if (!line.startsWith("data:")) continue;
    const payload = line.slice(5).trim();
    if (!payload || payload === "[DONE]") continue;
    try {
      const parsed: unknown = JSON.parse(payload);
      if (parsed !== null && typeof parsed === "object") return true;
    } catch {
      return false;
    }
  }
  return false;
}

export function baseUrl(provider: ProviderId, config: AppConfig): string {
  return (config.endpoints[provider]?.trim() || CATALOG[provider].endpoint).replace(/\/+$/, "");
}

function listRequest(provider: ProviderId, base: string, chatgpt = false): HttpRequest {
  if (provider === "gemini") {
    return { url: `${base}/v1beta/models?pageSize=1000`, headers: { "x-goog-api-key": "{{key:gemini}}" }, timeoutMs: 15000 };
  }
  if (provider === "anthropic") {
    return {
      url: `${base}/v1/models?limit=1000`,
      headers: { "x-api-key": "{{key:anthropic}}", "anthropic-version": "2023-06-01" },
      timeoutMs: 15000,
    };
  }
  const headers: Record<string, string> = {};
  if (chatgpt) headers.authorization = "Bearer {{oauth:chatgpt}}";
  // The key of the user's own server is optional: Rust drops the header when there is none.
  if (!chatgpt && (CATALOG[provider].needsKey || provider === "custom")) headers.authorization = `Bearer {{key:${provider}}}`;
  return { url: `${base}/models`, headers, timeoutMs: provider === "ollama" ? 5000 : 15000 };
}

function parseIds(provider: ProviderId, body: string, chatgpt = false): { id: string; label: string }[] | null {
  let json: unknown;
  try {
    json = JSON.parse(body);
  } catch {
    return null;
  }
  const root = json as { models?: unknown; data?: unknown };
  const out: { id: string; label: string }[] = [];
  if (provider === "gemini") {
    if (!Array.isArray(root.models)) return null;
    for (const m of root.models as { name?: string; displayName?: string; supportedGenerationMethods?: string[] }[]) {
      const id = (m.name ?? "").replace(/^models\//, "");
      const methods = m.supportedGenerationMethods ?? [];
      const usable = methods.includes("generateContent") || methods.includes("bidiGenerateContent");
      const known = CATALOG.gemini.models.some((c) => c.id === id);
      if (id && (usable || known)) out.push({ id, label: m.displayName ?? id });
    }
    return out;
  }
  const list = Array.isArray(root.data) ? root.data : Array.isArray(json) ? json : Array.isArray(root.models) ? root.models : null;
  if (!list) return null;
  for (const m of list as { id?: string; name?: string; display_name?: string; visibility?: string }[]) {
    if (chatgpt && m.visibility !== undefined && m.visibility !== "list") continue;
    const id = m.id ?? m.name ?? "";
    if (id) out.push({ id, label: m.display_name ?? id });
  }
  return out;
}

/** Lists the provider's models with the stored key. Cheap: never generates tokens. */
export async function checkProvider(net: Net, provider: ProviderId, config: AppConfig): Promise<CheckResult> {
  const info = CATALOG[provider];
  const base = baseUrl(provider, config);
  if (!base) return fail("Informe o endereço do servidor, por exemplo http://127.0.0.1:1234/v1.");
  if (!/^https?:\/\//i.test(base)) return fail("O endereço precisa começar com http:// ou https://.");

  try {
    // OpenRouter lists models without a key, so the key is checked on its own endpoint first.
    if (provider === "openrouter") {
      const auth = await net.request({ url: `${base}/key`, headers: { authorization: "Bearer {{key:openrouter}}" }, timeoutMs: 15000 });
      if (!isHttpOk(auth.status)) {
        if (auth.status >= 400) return fail(explainHttp(provider, auth.status, auth.body).message);
        return fail(`${base} respondeu com redirecionamento ou status inesperado (HTTP ${auth.status}). Confira o endereço em Configurações.`);
      }
      if (!hasValidJsonBody(auth.body)) {
        return fail(`${base} respondeu sem um JSON válido ao verificar a chave. Confira o endereço em Configurações.`);
      }
    }
    const chatgpt = provider === "openai" && config.openaiAuth === "chatgpt";
    const res = await net.request(listRequest(provider, base, chatgpt));
    if (!isHttpOk(res.status)) {
      if (res.status >= 400) {
        if (provider === "custom" && (res.status === 404 || res.status === 405)) {
          return fail(`Este endereço respondeu, mas não tem a lista de modelos (erro ${res.status}). Ele costuma terminar em /v1.`);
        }
        return fail(explainHttp(provider, res.status, res.body).message);
      }
      return fail(`${base} respondeu com redirecionamento ou status inesperado (HTTP ${res.status}). Confira o endereço em Configurações.`);
    }
    if (!res.body.trim()) {
      return fail(`${base} respondeu, mas não parece uma API de modelos. Confira o endereço, ele costuma terminar em /v1.`);
    }
    const listed = parseIds(provider, res.body, chatgpt);
    if (!listed) {
      return fail(`${base} respondeu, mas não parece uma API de modelos. Confira o endereço, ele costuma terminar em /v1.`);
    }
    const usable = listed.filter((m) => isBrainModel(m.id) && (!chatgpt || !/realtime/i.test(m.id)));
    if (usable.length === 0) {
      if (provider === "ollama") {
        return fail(`O Ollama está rodando, mas sem nenhum modelo. Instale um com: ollama pull ${info.defaultModel}`);
      }
      return fail(`A chave funciona, mas ${info.name} não liberou nenhum modelo de conversa para ela.`);
    }
    const stripLatest = (id: string) => (provider === "ollama" ? id.replace(/:latest$/, "") : id);
    const ids = new Set(usable.map((m) => m.id));
    // Ollama lists "qwen4:latest" for the catalog's "qwen4".
    const has = (id: string) => ids.has(id) || ids.has(`${id}:latest`);
    const fromCatalog = info.models.filter((m) => has(m.id) && (!chatgpt || !/realtime/i.test(m.id))).map((m) => chatgpt ? { ...m, mode: "cascade" as const } : m);
    const catalogIds = new Set(info.models.flatMap((m) => [m.id, `${m.id}:latest`]));
    const others: ModelInfo[] = usable
      .filter((m) => !catalogIds.has(m.id))
      .map((m) => ({
        id: m.id,
        label: m.label,
        note: "",
        mode: chatgpt ? "cascade" : /live|realtime|native-audio/i.test(m.id) ? "realtime" : "cascade",
      }));
    const count = fromCatalog.length + others.length;
    const message = chatgpt ? "Conectado com sua conta ChatGPT." : info.needsKey
      ? `Chave funcionando. ${count} ${count === 1 ? "modelo disponível" : "modelos disponíveis"}.`
      : `Conectado. ${count} ${count === 1 ? "modelo disponível" : "modelos disponíveis"}.`;
    const activeId = activeModel(config).id;
    const normalizedUsableIds = new Set(usable.map((m) => stripLatest(m.id)));
    const activeListed = Boolean(activeId) && normalizedUsableIds.has(stripLatest(activeId));
    return { ok: true, message, models: [...fromCatalog, ...others], activeListed };
  } catch (error) {
    return fail(explainThrown(provider, error, base).message);
  }
}

/** Sends one short text prompt to the selected model. This does not access a microphone or screen. */
export async function probeActiveModel(net: Net, provider: ProviderId, config: AppConfig): Promise<{ ok: boolean; message: string; ms: number }> {
  const started = Date.now();
  const model = activeModel(config);
  const done = (ok: boolean, message: string) => ({ ok, message, ms: Date.now() - started });
  if (!model.id) return done(false, "Escolha um modelo antes de testar.");
  if (provider === "openai" && config.openaiAuth === "chatgpt" && /realtime/i.test(model.id)) {
    return done(false, "Este modelo exige chave de API paga; escolha um modelo compatível com o login ChatGPT.");
  }
  if ((provider === "openai" || provider === "xai" || provider === "openrouter" || provider === "groq" || provider === "ollama" || provider === "custom") && /realtime/i.test(model.id)) {
    return done(true, "Modelo de voz ao vivo listado; será validado ao abrir a sessão.");
  }
  if (provider === "gemini" && /live|realtime/i.test(model.id)) return done(true, "Modelo Live listado; pronto para testar por voz.");
  const base = baseUrl(provider, config);
  const headers: Record<string, string> = { "content-type": "application/json" };
  let request: HttpRequest;
  if (provider === "openai" && config.openaiAuth === "chatgpt") {
    headers.authorization = "Bearer {{oauth:chatgpt}}";
    request = { url: `${base}/responses`, method: "POST", headers, timeoutMs: 15000, body: JSON.stringify({ model: model.id, input: "Responda apenas OK.", stream: true, store: false, max_output_tokens: 16 }) };
  } else if (provider === "anthropic") {
    headers["x-api-key"] = "{{key:anthropic}}";
    headers["anthropic-version"] = "2023-06-01";
    request = { url: `${base}/v1/messages`, method: "POST", headers, timeoutMs: 15000, body: JSON.stringify({ model: model.id, max_tokens: 8, messages: [{ role: "user", content: "Responda apenas OK." }] }) };
  } else if (provider === "gemini") {
    headers["x-goog-api-key"] = "{{key:gemini}}";
    request = { url: `${base}/v1beta/models/${encodeURIComponent(model.id)}:generateContent`, method: "POST", headers, timeoutMs: 15000, body: JSON.stringify({ contents: [{ parts: [{ text: "Responda apenas OK." }] }], generationConfig: { maxOutputTokens: 8 } }) };
  } else {
    if (provider === "openai") headers.authorization = "Bearer {{key:openai}}";
    else if (CATALOG[provider].needsKey || provider === "custom") headers.authorization = `Bearer {{key:${provider}}}`;
    request = { url: `${base}/chat/completions`, method: "POST", headers, timeoutMs: 15000, body: JSON.stringify({ model: model.id, max_tokens: 8, messages: [{ role: "user", content: "Responda apenas OK." }] }) };
  }
  try {
    const response = await net.request(request);
    if (!isHttpOk(response.status)) {
      if (response.status >= 400) return done(false, explainHttp(provider, response.status, response.body).message);
      return done(false, `O servidor respondeu com redirecionamento ou status inesperado (HTTP ${response.status}).`);
    }
    if (!hasValidJsonBody(response.body, provider === "openai" && config.openaiAuth === "chatgpt")) {
      return done(false, "O servidor respondeu sem um JSON válido para o modelo.");
    }
    return done(true, "Modelo respondeu ao ping curto.");
  } catch (error) {
    return done(false, explainThrown(provider, error, base).message);
  }
}
