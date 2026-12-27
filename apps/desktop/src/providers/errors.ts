// Turns HTTP, socket and network failures into short pt-BR text that says what to do next.
import type { EngineError, ProviderId } from "../shared/types.ts";
import { CATALOG } from "./catalog.ts";

export interface Explained {
  kind: "key" | "permission" | "credit" | "rate" | "region" | "endpoint" | "model" | "server" | "offline" | "other";
  message: string;
  fix: EngineError["fix"];
  retryable: boolean;
}

export function errorText(error: unknown): string {
  if (error instanceof Error) return error.message;
  return typeof error === "string" ? error : JSON.stringify(error);
}

/** The human sentence inside an API error body, whatever the provider's shape. */
export function apiMessage(body: string): string {
  try {
    const parsed: unknown = JSON.parse(body);
    const root = Array.isArray(parsed) ? parsed[0] : parsed;
    const err = (root as { error?: unknown })?.error;
    if (typeof err === "string") return err;
    const msg = (err as { message?: unknown })?.message ?? (root as { message?: unknown })?.message;
    if (typeof msg === "string") return msg;
  } catch {
    // not JSON
  }
  return body.replace(/<[^>]+>/g, " ").replace(/\s+/g, " ").trim().slice(0, 200);
}

function isLocal(provider: ProviderId, endpoint: string): boolean {
  return provider === "ollama" || /\/\/(127\.0\.0\.1|localhost|\[::1\])/.test(endpoint);
}

const REGION =
  /unsupported_country|country, region|location is not supported|not available in your (?:region|country)|not supported in your (?:region|country)|access denied\. please check your network|request not allowed/;
const BAD_KEY =
  /api key not valid|api_key_invalid|invalid.api.key|incorrect api key|api key expired|key.{0,20}leaked|invalid x-api-key|authentication_error|no auth credentials|missing authentication|missing bearer|user not found/;
const NO_CREDIT =
  /insufficient_quota|credit_balance|credit balance|insufficient credits|insufficient balance|any credits|available credits|purchase credits|more credits|payment.required|billing_error|billing details|spend(?:ing)?.(?:limit|cap)|usage limits|usage_limit_exceeded|exceeded your current quota/;
/** The model answers, but cannot see the screen or call the tools that move the mouse. */
const NO_HANDS =
  /does not support (?:tools|image|vision|function)|support (?:tool use|image input)|tool.{0,30}not supported|image.{0,40}not supported/;
const NO_MODEL =
  /model_not_found|model_decommissioned|decommissioned|model.{0,80}deprecated|no longer (?:available|supported)|model.{0,120}(?:not found|not exist|not available|not supported)|is not a valid model|not_found_error|no endpoints found/;

/** The name the user knows, e.g. "Gemini 4 Live" instead of "gemini-4-live". */
function modelName(provider: ProviderId, model: string): string {
  const id = model.replace(/^models\//, "");
  return CATALOG[provider].models.find((m) => m.id === id)?.label ?? id;
}

/** Google words every limit as "check your plan and billing", even the per-minute one of a free key. */
function googleLimit(low: string, name: string): Explained {
  if (/prepay|prepaid|depleted|spend(?:ing)?.(?:limit|cap)|dunning/.test(low)) return noCredit(name);
  if (/limit: 0\b/.test(low)) {
    return { kind: "credit", message: "Este modelo não tem uso grátis na sua chave do Google. Escolha outro modelo ou ative o pagamento no Google AI Studio.", fix: "settings", retryable: false };
  }
  if (/per.?day|daily/.test(low)) {
    return { kind: "rate", message: "O uso grátis de hoje deste modelo do Google acabou. Escolha outro modelo em Configurações ou ative o pagamento no Google AI Studio.", fix: "settings", retryable: false };
  }
  return { kind: "rate", message: `Limite de uso de ${name} atingido. Espere um minuto ou escolha outro modelo em Configurações.`, fix: "retry", retryable: true };
}

function noCredit(name: string): Explained {
  return { kind: "credit", message: `Sem crédito em ${name}. Adicione saldo na sua conta de lá ou escolha outro provedor em Configurações.`, fix: "settings", retryable: false };
}

function noModel(provider: ProviderId, model: string | undefined): Explained {
  const name = CATALOG[provider].name;
  if (!model) return { kind: "model", message: `Esse modelo não está disponível em ${name}. Escolha outro em Configurações.`, fix: "settings", retryable: false };
  if (provider === "ollama") {
    return { kind: "model", message: `O modelo ${modelName(provider, model)} não está instalado no Ollama. Instale com: ollama pull ${model}`, fix: "settings", retryable: false };
  }
  return { kind: "model", message: `O modelo ${modelName(provider, model)} não existe mais em ${name} ou não está liberado para a sua chave. Escolha outro em Configurações.`, fix: "settings", retryable: false };
}

/** What the words of the error say, whatever the status. null: the words say nothing we know. */
function fromWords(provider: ProviderId, low: string, status: number | null, model?: string): Explained | null {
  const name = CATALOG[provider].name;
  if (REGION.test(low)) {
    return { kind: "region", message: `${name} não atende a região da sua conexão. Desligue a VPN, se usar uma, ou escolha outro provedor em Configurações.`, fix: "settings", retryable: false };
  }
  if (/leaked/.test(low)) {
    return { kind: "key", message: `Esta chave de ${name} foi bloqueada porque vazou na internet. Crie uma chave nova e cole em Configurações.`, fix: "settings", retryable: false };
  }
  if (/more system memory|out of memory|insufficient memory/.test(low)) {
    return { kind: "model", message: "Este modelo é grande demais para a memória do seu PC. Escolha um menor em Configurações.", fix: "settings", retryable: false };
  }
  if (BAD_KEY.test(low)) return badKey(provider);
  if (NO_HANDS.test(low)) {
    return { kind: "model", message: `${model ? `O modelo ${modelName(provider, model)}` : "Esse modelo"} não consegue ver a tela ou usar o mouse. Escolha outro em Configurações.`, fix: "settings", retryable: false };
  }
  // A per-minute limit can mention billing pages too, so the limit words go first.
  if (/rate limit reached|rate_limit_exceeded|rate limit exceeded/.test(low) && !/insufficient_quota|credit/.test(low)) return tooFast(name, low, status);
  if (provider === "gemini" && status !== 402 && /quota|resource_exhausted/.test(low)) return googleLimit(low, name);
  if (NO_CREDIT.test(low)) return noCredit(name);
  if ((status === null || status === 400 || status === 403 || status === 404 || status === 410) && NO_MODEL.test(low) && (model || status !== 404)) {
    return noModel(provider, model);
  }
  return null;
}

function badKey(provider: ProviderId): Explained {
  const fresh = provider === "gemini" ? " Se acabou de criar a chave, espere um minuto." : "";
  return { kind: "key", message: `A chave de ${CATALOG[provider].name} não foi aceita. Copie a chave inteira e cole de novo em Configurações.${fresh}`, fix: "settings", retryable: false };
}

function tooFast(name: string, low: string, status: number | null): Explained {
  // One request alone is bigger than the plan allows: waiting never helps.
  if (status === 413 || /request too large/.test(low)) {
    return { kind: "rate", message: `O plano da sua conta de ${name} é pequeno para mandar a tela. Mude de plano lá ou escolha outro modelo em Configurações.`, fix: "settings", retryable: false };
  }
  if (/per day|\((?:rpd|tpd)\)|free-models-per-day/.test(low)) {
    return { kind: "rate", message: `O limite de hoje de ${name} acabou. Tente amanhã ou escolha outro modelo em Configurações.`, fix: "settings", retryable: false };
  }
  return { kind: "rate", message: `Limite de uso de ${name} atingido. Espere um minuto ou escolha outro modelo em Configurações.`, fix: "retry", retryable: true };
}

export function explainHttp(provider: ProviderId, status: number, body: string, model?: string): Explained {
  const name = CATALOG[provider].name;
  const text = apiMessage(body);
  const low = body.toLowerCase();

  if (status < 500 || provider === "ollama") {
    const known = fromWords(provider, low, status, model);
    if (known) return known;
  }
  if (status === 401) return badKey(provider);
  if (status === 402) return noCredit(name);
  if (status === 403) {
    return { kind: "permission", message: `Sua conta de ${name} não tem permissão para ${model ? `usar o modelo ${modelName(provider, model)}` : "isso"}. Libere o acesso no site deles ou escolha outro modelo em Configurações.`, fix: "settings", retryable: false };
  }
  if (status === 429 || status === 413) return tooFast(name, low, status);
  if (status === 404) {
    return { kind: "endpoint", message: `O endereço de ${name} está errado. Confira em Configurações, ele costuma terminar em /v1.`, fix: "settings", retryable: false };
  }
  if (status >= 500 || status === 408) {
    return provider === "ollama"
      ? { kind: "server", message: "O Ollama não conseguiu responder. Feche e abra o Ollama e tente de novo.", fix: "retry", retryable: true }
      : { kind: "server", message: `${name} está fora do ar ou sobrecarregado. Tente de novo em instantes ou escolha outro provedor.`, fix: "retry", retryable: true };
  }
  return { kind: "other", message: `${name} recusou o pedido. Tente de novo ou escolha outro modelo em Configurações. (erro ${status}${text ? `: ${text.slice(0, 160)}` : ""})`, fix: status === 400 ? "settings" : "retry", retryable: false };
}

/** A realtime socket closed or answered with an error event. detail is the close reason or the error text. */
export function explainSocket(provider: ProviderId, detail: string, status?: number | null, model?: string): Explained {
  if (status && status >= 400) return explainHttp(provider, status, detail, model);
  const known = /falta a chave de api/i.test(detail) ? explainThrown(provider, detail, CATALOG[provider].endpoint) : fromWords(provider, detail.toLowerCase(), null, model);
  if (known) return known;
  return { kind: "offline", message: `A conversa com ${CATALOG[provider].name} caiu. Confira a internet e tente de novo.`, fix: "retry", retryable: true };
}

/** net.request / net.stream threw or reported a transport error. */
export function explainThrown(provider: ProviderId, error: unknown, endpoint: string): Explained {
  const name = CATALOG[provider].name;
  const text = errorText(error);
  if (/falta a chave de api/i.test(text)) {
    return { kind: "key", message: `Falta a chave de API de ${name}. Cole a chave em Configurações.`, fix: "settings", retryable: false };
  }
  if (/host.*permitido|not allowed|não permitido|não pode ser enviada/i.test(text)) {
    return { kind: "endpoint", message: text, fix: "settings", retryable: false };
  }
  if (provider === "ollama") {
    return { kind: "offline", message: "O Ollama não está rodando. Abra o Ollama e tente de novo.", fix: "retry", retryable: true };
  }
  if (isLocal(provider, endpoint)) {
    return { kind: "offline", message: `Nada respondeu em ${endpoint}. Ligue o servidor local ou corrija o endereço em Configurações.`, fix: "settings", retryable: true };
  }
  if (/não respondeu a tempo|timed? ?out/i.test(text)) {
    return { kind: "offline", message: `${name} demorou demais para responder. Confira a internet e tente de novo.`, fix: "retry", retryable: true };
  }
  // With the official address a failed lookup means no internet, not a wrong address.
  const official = endpoint.replace(/\/+$/, "") === CATALOG[provider].endpoint;
  if (!official && /dns|resolve|not known|invalid url|builder error|relative url|unsupported|certificate|não consegui conectar/i.test(text)) {
    return { kind: "endpoint", message: `Não achei o servidor de ${name} (${endpoint}). Confira o endereço em Configurações e a sua internet.`, fix: "settings", retryable: true };
  }
  return { kind: "offline", message: `Sem conexão com ${name}. Confira a internet e tente de novo.`, fix: "retry", retryable: true };
}
