// One streaming request per model step, for three wire formats:
// OpenAI chat completions, Anthropic Messages and Gemini generateContent.
import type { HttpRequest, Net, ProviderId, ToolCall, ToolResult, ToolSpec } from "../../shared/types.ts";
import { CATALOG } from "../../providers/catalog.ts";
import { explainHttp, explainThrown, type Explained } from "../../providers/errors.ts";
import type { HistoryArchive } from "./history-archive.ts";

export type Wire = "openai" | "anthropic" | "gemini";

/** "fast" is the usual request. "reflect" raises the effort of one request, after an action that failed. */
export type LlmMode = "fast" | "reflect";

export interface LlmRunOptions {
  mode?: LlmMode;
}

export function wireOf(provider: ProviderId): Wire {
  return provider === "anthropic" ? "anthropic" : provider === "gemini" ? "gemini" : "openai";
}

export type Msg =
  | { role: "user"; text: string; image: string | null; stale?: boolean; compacted?: boolean }
  /** raw: the provider's own content blocks/parts, sent back untouched (thinking signatures). */
  | { role: "assistant"; text: string; calls: ToolCall[]; raw?: unknown[]; edited?: boolean }
  | { role: "tools"; results: ToolResult[]; image: string | null; stale?: boolean };

export const OLD_SCREEN = "[tela antiga]";
const SCREEN_NOW = "Tela agora:";

/** Nothing changes until one of these is passed... */
const MAX_IMAGES = 8;
const MAX_MESSAGES = 36;
/** ...then one edit trims well below both: every edit throws away the provider's prompt cache. */
const KEEP_IMAGES = 3;
const KEEP_MESSAGES = 16;
/** An edit made for the screens also cuts steps above this, or a second edit would follow right away. */
const CUT_MESSAGES = 28;
/** Older words, the user's and the model's answers, that stay when the steps between them go. */
const KEEP_WORDS = 6;

/** The user's own server: Ollama opens a model with 4k to 32k tokens. Our text takes 5k and a screen 1k. */
export const smallContext = (provider: ProviderId) => provider === "ollama" || provider === "custom";

const imagesIn = (history: Msg[]) => history.reduce((n, m) => n + (m.role !== "assistant" && m.image ? 1 : 0), 0);

/**
 * Old screens lose only the image: what a step said and read is cheap to keep and may still be needed.
 * Steps leave only from a long history, call and result together, and go to the archive.
 * True when something changed.
 */
export function compactHistory(history: Msg[], archive?: HistoryArchive, small = false): boolean {
  const [maxImages, keepImages] = small ? [4, 2] : [MAX_IMAGES, KEEP_IMAGES];
  let images = imagesIn(history);
  if (images <= maxImages && history.length <= MAX_MESSAGES) return false;
  for (const m of history) {
    if (images <= keepImages) break;
    if (m.role === "assistant" || !m.image) continue;
    m.image = null;
    m.stale = true;
    images--;
  }
  if (history.length > CUT_MESSAGES) {
    const start = history.length - KEEP_MESSAGES;
    const old = history.splice(0, history[start]?.role === "tools" ? start - 1 : start).filter((m) => m.role !== "user" || !m.compacted);
    // The request, a question and its answer can all be older than the steps that stay.
    const words = old.filter((m) => m.role === "user" || (m.role === "assistant" && m.text && m.calls.length === 0)).slice(-KEEP_WORDS);
    if (words[0]?.role === "assistant") words.shift(); // the first message has to be the user's
    const gone = old.filter((m) => !words.includes(m));
    archive?.appendFromMessages(gone);
    history.unshift(...words, {
      role: "user", compacted: true, image: null,
      text: `[Histórico compactado: ${gone.length} mensagens antigas removidas, com os passos já feitos dos pedidos acima.]`,
    });
  }
  for (const m of history) if (m.role === "assistant") m.edited = true;
  return true;
}

export interface LlmResult {
  text: string;
  calls: ToolCall[];
  raw?: unknown[];
  tokens: { input: number; cached: number; output: number };
  /** Why the model stopped, when it was not a normal end. */
  stop?: Stop;
}

export type Stop = "length" | "refusal" | "filter" | "malformed";

export class LlmError extends Error {
  explained: Explained;
  constructor(explained: Explained) {
    super(explained.message);
    this.explained = explained;
  }
}

export class Cancelled extends Error {
  constructor() {
    super("cancelled");
  }
}

export interface LlmOptions {
  provider: ProviderId;
  model: string;
  /** Base URL, already resolved. */
  endpoint: string;
  systemPrompt: string;
  tools: ToolSpec[];
  net: Net;
  sleep?: (ms: number) => Promise<void>;
  chatgptAuth?: boolean;
}

export interface Llm {
  run(history: Msg[], onText: (delta: string) => void, opts?: LlmRunOptions): { done: Promise<LlmResult>; cancel(): void };
  /** Opens the connection, or has Ollama load the model. */
  warmUp(): Promise<unknown>;
  /** True once the model said it cannot read images. */
  readonly textOnly: boolean;
}

const TEXT_ONLY_NOTE =
  "\n\nEste modelo não recebe imagens. Você NÃO vê a tela: antes de agir, leia a tela com a ferramenta que lista os itens visíveis e use os nomes e as coordenadas dessa lista.";

// ---------------------------------------------------------------- SSE

/** Feeds raw stream text, calls back once per complete `data:` payload. Chunks may split anywhere. */
export function createSse(onData: (data: string) => void): (text: string) => void {
  let buffer = "";
  return (text: string) => {
    buffer += text;
    for (;;) {
      const match = /\r?\n\r?\n/.exec(buffer);
      if (!match) break;
      const block = buffer.slice(0, match.index);
      buffer = buffer.slice(match.index + match[0].length);
      const data = block
        .split(/\r?\n/)
        .filter((line) => line.startsWith("data:"))
        .map((line) => line.slice(5).replace(/^ /, ""))
        .join("\n");
      if (data && data !== "[DONE]") onData(data);
    }
  };
}

function parseArgsStrict(json: string): Record<string, unknown> | null {
  const trimmed = json.trim();
  if (!trimmed) return {};
  try {
    const value: unknown = JSON.parse(trimmed);
    return value !== null && typeof value === "object" && !Array.isArray(value) ? (value as Record<string, unknown>) : null;
  } catch {
    return null;
  }
}

interface Parser {
  feed(data: string): void;
  finish(): LlmResult;
  /** Error reported inside a 200 stream. */
  error: string | null;
  /** True once at least one valid JSON response event was parsed. */
  readonly hasEvents: boolean;
}

function stopError(provider: ProviderId, stop: Stop): Explained {
  const name = CATALOG[provider].name;
  if (stop === "length") return { kind: "other", message: `${name} cortou a resposta no meio. Tente de novo com um pedido mais curto.`, fix: "retry", retryable: true };
  if (stop === "malformed") return { kind: "server", message: `${name} montou um comando com defeito. Tente de novo.`, fix: "retry", retryable: true };
  return { kind: "other", message: `${name} não quis responder a esse pedido. Tente pedir de outro jeito.`, fix: null, retryable: false };
}

/** The prompt does not fit, and only the user can change that. */
function noRoom(provider: ProviderId, error: string): Explained | null {
  if (!smallContext(provider) || !/context (?:size|length)|exceed_context/i.test(error)) return null;
  const where = provider === "ollama" ? "Nas configurações do Ollama (Context length)" : "No programa do seu servidor";
  return { kind: "model", message: `O modelo abriu com pouco espaço para a tela e os comandos. ${where}, aumente o contexto para 16k ou mais e tente de novo.`, fix: "retry", retryable: false };
}

type Json = Record<string, any>; // eslint-disable-line @typescript-eslint/no-explicit-any

// ---------------------------------------------------------------- OpenAI chat completions

function openaiParser(onText: (delta: string) => void): Parser {
  let text = "";
  const calls: { id: string; name: string; args: string }[] = [];
  const tokens = { input: 0, cached: 0, output: 0 };
  let finish = "";
  let sawEvent = false;
  /** OpenRouter reasoning items, merged by index. They go back untouched with the tool results. */
  const reasoning: Json[] = [];
  const parser: Parser = {
    error: null,
    get hasEvents() {
      return sawEvent;
    },
    feed(data) {
      const json = JSON.parse(data) as Json;
      if (!json || typeof json !== "object") return;
      sawEvent = true;
      if (json.error) {
        parser.error = typeof json.error === "string" ? json.error : (json.error.message ?? "erro");
        return;
      }
      const choice = json.choices?.[0];
      if (typeof choice?.finish_reason === "string") finish = choice.finish_reason;
      // Some gateways report a mid-stream failure on the choice itself.
      if (choice?.error) parser.error = choice.error.message ?? "erro";
      if (json.usage) {
        tokens.input = json.usage.prompt_tokens ?? tokens.input;
        tokens.output = json.usage.completion_tokens ?? tokens.output;
        tokens.cached = json.usage.prompt_tokens_details?.cached_tokens ?? tokens.cached;
      }
      const delta = json.choices?.[0]?.delta;
      if (!delta) return;
      if (typeof delta.content === "string" && delta.content) {
        text += delta.content;
        onText(delta.content);
      }
      // A refusal comes in its own field; it is what the model has to say.
      if (typeof delta.refusal === "string" && delta.refusal) {
        text += delta.refusal;
        onText(delta.refusal);
      }
      for (const item of (Array.isArray(delta.reasoning_details) ? delta.reasoning_details : []) as Json[]) {
        const at = typeof item.index === "number" ? item.index : reasoning.length;
        const slot = reasoning[at];
        if (!slot || slot.type !== item.type) {
          reasoning[at] = { ...item };
          continue;
        }
        for (const [key, value] of Object.entries(item)) {
          if ((key === "text" || key === "summary" || key === "data") && typeof value === "string" && typeof slot[key] === "string") slot[key] += value;
          else if (value !== null && value !== undefined) slot[key] = value;
        }
      }
      for (const tc of (delta.tool_calls ?? []) as Json[]) {
        let slot = typeof tc.index === "number" ? calls[tc.index] : undefined;
        if (!slot && typeof tc.index !== "number" && !tc.id) slot = calls[calls.length - 1];
        if (!slot) {
          slot = { id: "", name: "", args: "" };
          if (typeof tc.index === "number") calls[tc.index] = slot;
          else calls.push(slot);
        }
        if (tc.id) slot.id = tc.id;
        if (tc.function?.name) slot.name = tc.function.name;
        const args = tc.function?.arguments;
        if (typeof args === "string") slot.args += args;
        else if (args && typeof args === "object") slot.args = JSON.stringify(args);
      }
    },
    finish() {
      const cut = finish === "length";
      const details = reasoning.filter(Boolean);
      const validCalls: ToolCall[] = [];
      let malformed = false;
      if (!cut) {
        calls.forEach((c, i) => {
          if (!c || !c.name) return;
          const args = parseArgsStrict(c.args);
          if (args === null) {
            malformed = true;
            return;
          }
          validCalls.push({ id: c.id || `call_${Date.now().toString(36)}_${i}`, name: c.name, args });
        });
      }
      const result: LlmResult = {
        text,
        calls: validCalls,
        tokens,
      };
      if (details.length > 0) result.raw = [{ reasoning_details: details }];
      if (cut) result.stop = "length";
      else if (finish === "content_filter") result.stop = "filter";
      else if (malformed) result.stop = "malformed";
      return result;
    },
  };
  return parser;
}

function openaiMessages(system: string, history: Msg[], images: boolean, claude: boolean): Json[] {
  const out: Json[] = [{ role: "system", content: system }];
  const withImage = (text: string, image: string) => [
    { type: "text", text },
    { type: "image_url", image_url: { url: `data:image/jpeg;base64,${image}` } },
  ];
  for (const m of history) {
    if (m.role === "user") {
      if (m.image && images) out.push({ role: "user", content: withImage(m.text, m.image) });
      else out.push({ role: "user", content: m.stale && images ? `${m.text}\n${OLD_SCREEN}` : m.text });
    } else if (m.role === "assistant") {
      // The prompt asks for silence at times. Servers refuse a message with no words and no call.
      if (!m.text && m.calls.length === 0) continue;
      const msg: Json = { role: "assistant", content: m.text || null };
      if (m.calls.length > 0) {
        msg.tool_calls = m.calls.map((c) => ({ id: c.id, type: "function", function: { name: c.name, arguments: JSON.stringify(c.args) } }));
      }
      const details = (m.raw?.[0] as Json | undefined)?.reasoning_details;
      // Claude signs its reasoning on OpenRouter too: see anthropicMessages.
      if (Array.isArray(details) && details.length > 0 && !(claude && m.edited)) msg.reasoning_details = details;
      out.push(msg);
    } else {
      for (const r of m.results) out.push({ role: "tool", tool_call_id: r.id, content: JSON.stringify(r.output) });
      if (m.image && images) out.push({ role: "user", content: withImage(SCREEN_NOW, m.image) });
      else if (m.stale && images) out.push({ role: "user", content: OLD_SCREEN });
    }
  }
  return out;
}

/** Responses API uses a flat sequence of message, function_call and function_call_output items. */
function responsesInput(history: Msg[], images: boolean): Json[] {
  const out: Json[] = [];
  const userContent = (text: string, image?: string | null) => [
    { type: "input_text", text },
    ...(image ? [{ type: "input_image", image_url: `data:image/jpeg;base64,${image}` }] : []),
  ];
  for (const m of history) {
    if (m.role === "user") {
      out.push({ role: "user", content: userContent(m.stale && images ? `${m.text}\n${OLD_SCREEN}` : m.text, images ? m.image : null) });
    } else if (m.role === "assistant") {
      if (m.text) out.push({ role: "assistant", content: [{ type: "output_text", text: m.text }] });
      for (const c of m.calls) out.push({ type: "function_call", call_id: c.id, name: c.name, arguments: JSON.stringify(c.args) });
    } else {
      for (const r of m.results) out.push({ type: "function_call_output", call_id: r.id, output: JSON.stringify(r.output) });
      if (m.image && images) out.push({ role: "user", content: userContent(SCREEN_NOW, m.image) });
      else if (m.stale && images) out.push({ role: "user", content: userContent(OLD_SCREEN) });
    }
  }
  return out;
}

function responsesParser(onText: (delta: string) => void): Parser {
  let text = "";
  const calls: { id: string; name: string; args: string }[] = [];
  const byId = new Map<string, number>();
  const tokens = { input: 0, cached: 0, output: 0 };
  let sawEvent = false;
  let cut: Stop | undefined;
  const parser: Parser = {
    error: null,
    get hasEvents() {
      return sawEvent;
    },
    feed(data) {
      const ev = JSON.parse(data) as Json;
      if (!ev || typeof ev !== "object") return;
      sawEvent = true;
      const type = ev.type;
      if (type === "error" || type === "response.failed") {
        parser.error = ev.message ?? ev.error?.message ?? ev.response?.error?.message ?? "erro";
      } else if (type === "response.output_text.delta" || type === "response.refusal.delta") {
        if (typeof ev.delta === "string") { text += ev.delta; onText(ev.delta); }
      } else if (type === "response.output_item.added" || type === "response.output_item.done") {
        const item = ev.item;
        if (item?.type === "function_call") {
          const id = item.call_id ?? item.id ?? `call_${calls.length}`;
          let at = byId.get(id);
          if (at === undefined) { at = calls.length; byId.set(id, at); calls.push({ id, name: "", args: "" }); }
          const call = calls[at]!;
          if (item.name) call.name = item.name;
          if (typeof item.arguments === "string") call.args = item.arguments;
        }
      } else if (type === "response.function_call_arguments.delta") {
        const id = ev.call_id ?? ev.item_id ?? `call_${calls.length}`;
        let at = byId.get(id);
        if (at === undefined) { at = calls.length; byId.set(id, at); calls.push({ id, name: "", args: "" }); }
        calls[at]!.args += typeof ev.delta === "string" ? ev.delta : "";
      } else if (type === "response.completed" || type === "response.incomplete") {
        if (type === "response.incomplete") cut = ev.response?.incomplete_details?.reason === "content_filter" ? "filter" : "length";
        const usage = ev.response?.usage ?? {};
        tokens.input = usage.input_tokens ?? tokens.input;
        tokens.output = usage.output_tokens ?? tokens.output;
        tokens.cached = usage.input_tokens_details?.cached_tokens ?? tokens.cached;
      }
    },
    finish() {
      const validCalls: ToolCall[] = [];
      let malformed = false;
      calls.forEach((c, i) => {
        if (!c.name || cut) return;
        const args = parseArgsStrict(c.args);
        if (args === null) {
          malformed = true;
          return;
        }
        validCalls.push({ id: c.id || `call_${i}`, name: c.name, args });
      });
      const result: LlmResult = { text, calls: validCalls, tokens };
      if (cut) result.stop = cut;
      else if (malformed) result.stop = "malformed";
      return result;
    },
  };
  return parser;
}

// ---------------------------------------------------------------- Anthropic Messages

function anthropicParser(onText: (delta: string) => void): Parser {
  const blocks: Json[] = [];
  const partial: string[] = [];
  const tokens = { input: 0, cached: 0, output: 0 };
  let stopReason = "";
  let sawEvent = false;
  const parser: Parser = {
    error: null,
    get hasEvents() {
      return sawEvent;
    },
    feed(data) {
      const ev = JSON.parse(data) as Json;
      if (!ev || typeof ev !== "object") return;
      sawEvent = true;
      if (ev.type === "error") {
        parser.error = ev.error?.message ?? "erro";
      } else if (ev.type === "message_start") {
        const u = ev.message?.usage ?? {};
        tokens.cached = u.cache_read_input_tokens ?? 0;
        tokens.input = (u.input_tokens ?? 0) + tokens.cached + (u.cache_creation_input_tokens ?? 0);
        tokens.output = u.output_tokens ?? 0;
      } else if (ev.type === "content_block_start") {
        blocks[ev.index] = { ...ev.content_block };
        partial[ev.index] = "";
      } else if (ev.type === "content_block_delta") {
        const block = blocks[ev.index];
        const d = ev.delta ?? {};
        if (!block) return;
        if (d.type === "text_delta") {
          block.text = (block.text ?? "") + d.text;
          onText(d.text);
        } else if (d.type === "input_json_delta") {
          partial[ev.index] = (partial[ev.index] ?? "") + (d.partial_json ?? "");
        } else if (d.type === "thinking_delta") {
          block.thinking = (block.thinking ?? "") + d.thinking;
        } else if (d.type === "signature_delta") {
          block.signature = (block.signature ?? "") + d.signature;
        }
      } else if (ev.type === "content_block_stop") {
        const block = blocks[ev.index];
        if (block?.type === "tool_use") {
          const parsed = parseArgsStrict(partial[ev.index] ?? "");
          block.input = parsed;
        }
      } else if (ev.type === "message_delta") {
        if (ev.usage?.output_tokens !== undefined) tokens.output = ev.usage.output_tokens;
        if (typeof ev.delta?.stop_reason === "string") stopReason = ev.delta.stop_reason;
      }
    },
    finish() {
      // Tool calls only count when the model stopped to use them: a cut or refused answer may carry half a call.
      const runTools = !["max_tokens", "refusal", "schema_enforcement_failed", "model_context_window_exceeded"].includes(stopReason);
      let malformed = false;
      const raw = blocks.filter((b, i) => {
        if (!b) return false;
        if (b.type === "text") return b.text?.trim();
        if (b.type !== "tool_use") return true;
        if (!runTools) return false;
        const parsed = parseArgsStrict(partial[i] ?? "");
        if (parsed === null) {
          malformed = true;
          return false;
        }
        b.input = parsed;
        return true;
      });
      // A silent answer is nothing but a thought, and the API takes back no message that ends in one.
      while (/thinking/.test(raw.at(-1)?.type)) raw.pop();
      const result: LlmResult = {
        text: raw.filter((b) => b.type === "text").map((b) => b.text ?? "").join(""),
        calls: raw.filter((b) => b.type === "tool_use").map((b) => ({ id: b.id, name: b.name, args: b.input })),
        raw,
        tokens,
      };
      if (stopReason === "refusal") result.stop = "refusal";
      else if (stopReason === "max_tokens" || stopReason === "model_context_window_exceeded") result.stop = "length";
      else if (stopReason === "schema_enforcement_failed" || malformed) result.stop = "malformed";
      return result;
    },
  };
  return parser;
}

function anthropicMessages(history: Msg[], images: boolean): Json[] {
  const out: Json[] = [];
  const picture = (image: string) => ({ type: "image", source: { type: "base64", media_type: "image/jpeg", data: image } });
  for (const m of history) {
    if (m.role === "user") {
      const content: Json[] = [{ type: "text", text: m.stale && images ? `${m.text}\n${OLD_SCREEN}` : m.text }];
      if (m.image && images) content.push(picture(m.image));
      out.push({ role: "user", content });
    } else if (m.role === "assistant") {
      // Blocks from another wire (a provider switch) are useless here: rebuild from text and calls.
      const own = Array.isArray(m.raw) && (m.raw as Json[]).every((b) => typeof b?.type === "string") ? (m.raw as Json[]) : null;
      let content: Json[] = own ?? [
        ...(m.text ? [{ type: "text", text: m.text }] : []),
        ...m.calls.map((c) => ({ type: "tool_use", id: c.id, name: c.name, input: c.args })),
      ];
      // A thinking block is signed together with everything before it. Once older messages
      // changed, the API refuses it, so it goes; thinking made after the change stays.
      if (m.edited) content = content.filter((b) => b.type !== "thinking" && b.type !== "redacted_thinking");
      if (content.length > 0) out.push({ role: "assistant", content });
    } else {
      const content: Json[] = m.results.map((r) => ({ type: "tool_result", tool_use_id: r.id, content: JSON.stringify(r.output) }));
      if (m.image && images) content.push({ type: "text", text: SCREEN_NOW }, picture(m.image));
      else if (m.stale && images) content.push({ type: "text", text: OLD_SCREEN });
      out.push({ role: "user", content });
    }
  }
  return out;
}

// ---------------------------------------------------------------- Gemini generateContent

function geminiParser(onText: (delta: string) => void): Parser {
  const parts: Json[] = [];
  let text = "";
  const calls: ToolCall[] = [];
  const tokens = { input: 0, cached: 0, output: 0 };
  let finish = "";
  let sawEvent = false;
  let malformed = false;
  const parser: Parser = {
    error: null,
    get hasEvents() {
      return sawEvent;
    },
    feed(data) {
      const parsed = JSON.parse(data) as Json;
      const json = (Array.isArray(parsed) ? parsed[0] : parsed) as Json;
      if (!json || typeof json !== "object") return;
      sawEvent = true;
      if (json.error) {
        parser.error = json.error.message ?? "erro";
        return;
      }
      if (typeof json.promptFeedback?.blockReason === "string") finish = "BLOCKED";
      if (typeof json.candidates?.[0]?.finishReason === "string") finish = json.candidates[0].finishReason;
      const u = json.usageMetadata;
      if (u) {
        tokens.input = u.promptTokenCount ?? tokens.input;
        tokens.cached = u.cachedContentTokenCount ?? tokens.cached;
        tokens.output = (u.candidatesTokenCount ?? 0) + (u.thoughtsTokenCount ?? 0);
      }
      for (const part of (json.candidates?.[0]?.content?.parts ?? []) as Json[]) {
        if (part.functionCall) {
          const fc = part.functionCall;
          const rawArgs: unknown = fc.args;
          if (rawArgs !== undefined && (rawArgs === null || typeof rawArgs !== "object" || Array.isArray(rawArgs))) {
            malformed = true;
            continue;
          }
          calls.push({ id: fc.id || `${fc.name}_${calls.length}_${Date.now().toString(36)}`, name: fc.name, args: (rawArgs ?? {}) as Record<string, unknown> });
          parts.push(part);
        } else if (typeof part.text === "string") {
          if (part.thought) {
            if (part.thoughtSignature) parts.push(part);
            continue;
          }
          if (part.text) {
            text += part.text;
            onText(part.text);
          }
          const last = parts[parts.length - 1];
          if (last && typeof last.text === "string" && !last.thought && !last.thoughtSignature && !part.thoughtSignature) last.text += part.text;
          else if (part.text || part.thoughtSignature) parts.push({ ...part });
        } else if (part.thoughtSignature) {
          parts.push(part);
        }
      }
    },
    finish() {
      const result: LlmResult = { text, calls, raw: parts, tokens };
      if (finish === "MAX_TOKENS") result.stop = "length";
      else if (finish === "MALFORMED_FUNCTION_CALL" || finish === "UNEXPECTED_TOOL_CALL" || malformed) result.stop = "malformed";
      else if (finish && finish !== "STOP" && finish !== "FINISH_REASON_UNSPECIFIED") result.stop = "filter";
      return result;
    },
  };
  return parser;
}

/** Gemini's `parameters` takes an OpenAPI subset: drop the JSON Schema keys it rejects. */
function geminiSchema(schema: unknown): unknown {
  if (Array.isArray(schema)) return schema.map(geminiSchema);
  if (!schema || typeof schema !== "object") return schema;
  const out: Json = {};
  for (const [key, value] of Object.entries(schema as Json)) {
    if (key === "additionalProperties" || key === "$schema" || key === "$id" || key === "default") continue;
    out[key] = key === "properties" && value && typeof value === "object"
      ? Object.fromEntries(Object.entries(value as Json).map(([k, v]) => [k, geminiSchema(v)]))
      : geminiSchema(value);
  }
  return out;
}

function geminiContents(history: Msg[], images: boolean): Json[] {
  const out: Json[] = [];
  const picture = (image: string) => ({ inlineData: { mimeType: "image/jpeg", data: image } });
  /** id -> the real id Gemini sent, if any (ours are made up and must not be echoed). */
  const realIds = new Set<string>();
  for (const m of history) {
    if (m.role === "user") {
      const parts: Json[] = [{ text: m.stale && images ? `${m.text}\n${OLD_SCREEN}` : m.text }];
      if (m.image && images) parts.push(picture(m.image));
      out.push({ role: "user", parts });
    } else if (m.role === "assistant") {
      const own = Array.isArray(m.raw) && (m.raw as Json[]).every((p) => p && typeof p.type !== "string" && !p.reasoning_details) ? (m.raw as Json[]) : null;
      const parts: Json[] = own ?? [...(m.text ? [{ text: m.text }] : []), ...m.calls.map((c) => ({ functionCall: { name: c.name, args: c.args } }))];
      for (const p of parts) if (p.functionCall?.id) realIds.add(p.functionCall.id);
      if (parts.length > 0) out.push({ role: "model", parts });
    } else {
      const parts: Json[] = m.results.map((r) => ({
        functionResponse: { ...(realIds.has(r.id) ? { id: r.id } : {}), name: r.name, response: r.output },
      }));
      if (m.image && images) parts.push({ text: SCREEN_NOW }, picture(m.image));
      else if (m.stale && images) parts.push({ text: OLD_SCREEN });
      out.push({ role: "user", parts });
    }
  }
  return out;
}

// ---------------------------------------------------------------- client

/** Delay the server asked for, in ms, or null when it did not say. */
export function serverDelayMs(body: string): number | null {
  const gemini = /"retryDelay"\s*:\s*"([\d.]+)s"/.exec(body);
  if (gemini?.[1]) return Math.ceil(parseFloat(gemini[1]) * 1000);
  const openai = /try again in ([\d.]+)\s*(ms|s)\b/i.exec(body);
  if (openai?.[1]) return Math.ceil(parseFloat(openai[1]) * (openai[2] === "ms" ? 1 : 1000));
  const header = /retry[-_ ]after["':\s]+([\d.]+)/i.exec(body);
  if (header?.[1]) return Math.ceil(parseFloat(header[1]) * 1000);
  return null;
}

const MAX_SERVER_DELAY_MS = 8000;
/** A fourth image in one request is an error on Groq. */
const GROQ_IMAGES = 3;
/** When not told otherwise the GPT models think at "medium", too slow for a spoken command. */
const RESPONSES_TUNING: Json = { reasoning: { effort: "low" }, parallel_tool_calls: false };
/** One step above what every session starts with. */
const RAISED: Json = { output_config: { effort: "medium" }, thinkingConfig: { thinkingLevel: "medium" }, reasoning: { effort: "medium" } };

function newestScreens(history: Msg[], max: number): Msg[] {
  let extra = imagesIn(history) - max;
  return history.map((m) => (m.role !== "assistant" && m.image && extra-- > 0 ? { ...m, image: null, stale: true } : m));
}

export function createLlm(options: LlmOptions): Llm {
  const { provider, model, net } = options;
  const wire = wireOf(provider);
  const base = options.endpoint.replace(/\/+$/, "");
  // GPT-6.1 Terra takes tools on the Responses API only. A proxy may not have it, so there the error decides.
  let responses = provider === "openai" && (options.chatgptAuth === true || (model === "gpt-6.1-terra" && options.tools.length > 0 && base === CATALOG.openai.endpoint));
  const sleep = options.sleep ?? ((ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms)));
  /** Grok keeps the cache on one server. This brings every request of the session back to it. */
  const conversation = crypto.randomUUID();
  let textOnly = false;
  let reflectRefused = false;

  // Optional tuning. Anything the server rejects by name is dropped for the rest of the session.
  let extras: Json = {};
  if (responses) {
    extras = { ...RESPONSES_TUNING };
  } else if (wire === "openai") {
    extras.stream_options = { include_usage: true };
    if (options.tools.length > 0) extras.parallel_tool_calls = false;
    if (provider === "openai" || provider === "groq" || provider === "ollama") extras.reasoning_effort = "none";
    // Grok thinks at "high" when not told otherwise, and only grok-4.3 takes "none".
    if (provider === "xai") extras.reasoning_effort = "low";
    if (provider === "openrouter") {
      extras.reasoning = { effort: "minimal" };
      // Most models cache by themselves there. Claude has to be told.
      if (/claude/i.test(model)) extras.cache_control = { type: "ephemeral" };
    }
  } else if (wire === "anthropic") {
    extras.output_config = { effort: "low" };
    // Caches the conversation so far on top of the system prompt and the tools.
    extras.cache_control = { type: "ephemeral" };
  } else {
    // Verified live on 2026-12-27: gemini-3.8-flash answers 400 to "minimal"; "low" is its lowest.
    extras.thinkingConfig = { thinkingLevel: /flash-lite/.test(model) ? "minimal" : "low" };
  }

  /** `extras` for one request. Chat Completions takes tools with no effort but "none", so `reasoning_effort` never rises. */
  function tuning(mode?: LlmMode): Json {
    const knob = mode === "reflect" && !reflectRefused && Object.keys(RAISED).find((key) => key in extras);
    return knob ? { ...extras, [knob]: RAISED[knob] } : extras;
  }

  function build(history: Msg[], mode?: LlmMode): HttpRequest {
    const system = options.systemPrompt + (textOnly ? TEXT_ONLY_NOTE : "");
    const tuned = tuning(mode);
    if (wire === "openai") {
      if (responses) {
        // Without `strict: false` the server makes every optional parameter required.
        const tools = options.tools.map((t) => ({ type: "function", name: t.name, description: t.description, parameters: t.parameters, strict: false }));
        const body: Json = { model, instructions: system, input: responsesInput(history, !textOnly), tools, store: false, stream: true, ...tuned };
        const headers = { "content-type": "application/json", accept: "text/event-stream", authorization: options.chatgptAuth ? "Bearer {{oauth:chatgpt}}" : "Bearer {{key:openai}}" };
        return { url: `${base}/responses`, method: "POST", headers, body: JSON.stringify(body), timeoutMs: 120000 };
      }
      const shown = provider === "groq" ? newestScreens(history, GROQ_IMAGES) : history;
      const body: Json = { model, stream: true, messages: openaiMessages(system, shown, !textOnly, /claude/i.test(model)), ...tuned };
      if (options.tools.length > 0) {
        body.tools = options.tools.map((t) => ({ type: "function", function: { name: t.name, description: t.description, parameters: t.parameters } }));
      } else {
        delete body.parallel_tool_calls;
      }
      const headers: Record<string, string> = { "content-type": "application/json", accept: "text/event-stream" };
      if (CATALOG[provider].needsKey || provider === "custom") headers.authorization = `Bearer {{key:${provider}}}`;
      if (provider === "openrouter") headers["x-title"] = "LowFly";
      if (provider === "xai") headers["x-grok-conv-id"] = conversation;
      return { url: `${base}/chat/completions`, method: "POST", headers, body: JSON.stringify(body), timeoutMs: 120000 };
    }
    if (wire === "anthropic") {
      const tools: Json[] = options.tools.map((t) => ({ name: t.name, description: t.description, input_schema: t.parameters }));
      const last = tools[tools.length - 1];
      if (last) last.cache_control = { type: "ephemeral" };
      const body: Json = {
        model,
        // Thinking shares this limit on the models that always think.
        max_tokens: 16000,
        stream: true,
        system: [{ type: "text", text: system, cache_control: { type: "ephemeral" } }],
        messages: anthropicMessages(history, !textOnly),
        ...tuned,
      };
      if (tools.length > 0) body.tools = tools;
      return {
        url: `${base}/v1/messages`,
        method: "POST",
        headers: { "content-type": "application/json", "x-api-key": "{{key:anthropic}}", "anthropic-version": "2023-06-01" },
        body: JSON.stringify(body),
        timeoutMs: 120000,
      };
    }
    const body: Json = {
      systemInstruction: { parts: [{ text: system }] },
      contents: geminiContents(history, !textOnly),
    };
    if (options.tools.length > 0) {
      body.tools = [{ functionDeclarations: options.tools.map((t) => ({ name: t.name, description: t.description, parameters: geminiSchema(t.parameters) })) }];
    }
    if (tuned.thinkingConfig) body.generationConfig = { thinkingConfig: tuned.thinkingConfig };
    return {
      url: `${base}/v1beta/models/${encodeURIComponent(model)}:streamGenerateContent?alt=sse`,
      method: "POST",
      headers: { "content-type": "application/json", "x-goog-api-key": "{{key:gemini}}" },
      body: JSON.stringify(body),
      timeoutMs: 120000,
    };
  }

  /** Removes or lowers the optional parameter the server complained about. False: nothing left to try. */
  function relax(body: string): boolean {
    const low = body.toLowerCase();
    const names: [string, RegExp][] = [
      ["reasoning_effort", /reasoning_effort|reasoning effort/],
      ["reasoning", /reasoning/],
      ["cache_control", /cache_control: extra|unexpected.*cache_control|cache_control.*(not permitted|not supported|unknown|unexpected)/],
      ["output_config", /output_config|effort/],
      ["thinkingConfig", /thinking/],
      ["parallel_tool_calls", /parallel_tool_calls/],
      ["stream_options", /stream_options|include_usage/],
    ];
    for (const [key, pattern] of names) {
      if (!(key in extras) || !pattern.test(low)) continue;
      // "none"/"minimal" is not accepted by every model: step down to "low" before giving the knob up.
      if (key === "reasoning_effort" && extras.reasoning_effort === "none") extras.reasoning_effort = "low";
      else if (key === "thinkingConfig" && extras.thinkingConfig.thinkingLevel === "minimal") extras.thinkingConfig = { thinkingLevel: "low" };
      else delete extras[key];
      return true;
    }
    // The error names nothing we know: send the plainest request once.
    const tunable = Object.keys(extras).filter((k) => k !== "stream_options");
    if (tunable.length === 0) return false;
    for (const key of tunable) delete extras[key];
    return true;
  }

  function run(history: Msg[], onText: (delta: string) => void, opts?: LlmRunOptions): { done: Promise<LlmResult>; cancel(): void } {
    let cancelled = false;
    let handle: { cancel(): void } | null = null;
    let abort: (() => void) | null = null;

    function once(parser: Parser): Promise<{ status: number; body: string }> {
      return new Promise((resolve, reject) => {
        let status = 0;
        let errorBody = "";
        let settled = false;
        const settle = (fn: () => void) => {
          if (settled) return;
          settled = true;
          abort = null;
          fn();
        };
        abort = () => settle(() => reject(new Cancelled()));
        const sse = createSse((data) => {
          try {
            parser.feed(data);
          } catch {
            // one broken event must not kill the answer
          }
        });
        net
          .stream(build(history, opts?.mode), (chunk) => {
            if (settled) return;
            if (chunk.type === "head") status = chunk.status;
            else if (chunk.type === "chunk") {
              if (status < 200 || status >= 300) errorBody += chunk.text;
              else sse(chunk.text);
            } else if (chunk.type === "end") {
              sse("\n\n");
              settle(() => resolve({ status, body: errorBody }));
            } else {
              settle(() => reject(new LlmError(explainThrown(provider, chunk.message, base))));
            }
          })
          .then(
            (h) => {
              handle = h;
              if (cancelled) h.cancel();
            },
            (error) => settle(() => reject(new LlmError(explainThrown(provider, error, base)))),
          );
      });
    }

    async function attempt(): Promise<LlmResult> {
      let waited = false;
      for (let tries = 0; tries < 6; tries++) {
        if (cancelled) throw new Cancelled();
        const parser = responses ? responsesParser(onText) : wire === "openai" ? openaiParser(onText) : wire === "anthropic" ? anthropicParser(onText) : geminiParser(onText);
        let res: { status: number; body: string };
        try {
          res = await once(parser);
        } catch (error) {
          // A disconnect before the first response event is safe to retry: the model could not have returned a tool call.
          if (error instanceof LlmError && error.explained.retryable && !parser.hasEvents && !waited) {
            waited = true;
            await sleep(250);
            continue;
          }
          throw error;
        }
        const tooLong = noRoom(provider, parser.error ?? res.body);
        if (tooLong) throw new LlmError(tooLong);
        if (res.status >= 200 && res.status < 300) {
          if (parser.error) {
            const result = parser.finish();
            if (!result.text && result.calls.length === 0 && !waited && /overload|unavailable|try again|internal|failed_generation/i.test(parser.error)) {
              waited = true;
              await sleep(800);
              continue;
            }
            throw new LlmError({ kind: "server", message: `${CATALOG[provider].name} interrompeu a resposta: ${parser.error}`, fix: "retry", retryable: true });
          }
          if (!parser.hasEvents) {
            if (!waited) {
              waited = true;
              await sleep(250);
              continue;
            }
            throw new LlmError({
              kind: "server",
              message: `${CATALOG[provider].name} encerrou a resposta vazia. Tente de novo.`,
              fix: "retry",
              retryable: true,
            });
          }
          const result = parser.finish();
          // A broken call is a slip of the model. Nothing ran and nothing was said: ask again, once.
          if (result.stop === "malformed" && !result.text && !waited) {
            waited = true;
            continue;
          }
          // Malformed tool arguments are rejected even if text was emitted earlier.
          if (result.stop === "malformed" || (result.stop && !result.text.trim() && result.calls.length === 0)) {
            throw new LlmError(stopError(provider, result.stop));
          }
          return result;
        }
        if (res.status >= 300 && res.status < 400) {
          throw new LlmError({
            kind: "server",
            message: `${CATALOG[provider].name} respondeu com redirecionamento inesperado (HTTP ${res.status}). Confira o endereço do servidor.`,
            fix: "settings",
            retryable: false,
          });
        }
        if (res.status < 200) {
          throw new LlmError({
            kind: "server",
            message: `${CATALOG[provider].name} não enviou um status HTTP válido (HTTP ${res.status}). Tente de novo.`,
            fix: "retry",
            retryable: true,
          });
        }
        const low = res.body.toLowerCase();
        // Groq's answer to that slip. It quotes the model, so its words say nothing about the request.
        if (low.includes("failed_generation")) {
          if (waited) throw new LlmError(stopError(provider, "malformed"));
          waited = true;
          continue;
        }
        const client = res.status === 400 || res.status === 422 || res.status === 404 || res.status === 415;
        // Another model that takes tools only on the Responses API: the error says where to go.
        if (client && provider === "openai" && !responses && /responses/.test(low)) {
          responses = true;
          extras = { ...RESPONSES_TUNING };
          continue;
        }
        if (client && !textOnly && /image|vision|multimodal|multi-modal|modalit/.test(low) && history.some((m) => m.role !== "assistant" && m.image)) {
          textOnly = true;
          // The system prompt changes with this, so older thinking blocks no longer match it.
          for (const m of history) if (m.role === "assistant") m.edited = true;
          continue;
        }
        // Anthropic refused a thinking block as written for another conversation: send the history without them.
        if (wire === "anthropic" && res.status === 400 && /signature|thinking/.test(low) && history.some((m) => m.role === "assistant" && !m.edited && m.raw)) {
          for (const m of history) if (m.role === "assistant") m.edited = true;
          continue;
        }
        if (res.status === 400 || res.status === 422) {
          // Usual requests worked until now, so the raised effort is the first thing to go.
          if (tuning(opts?.mode) !== extras) {
            reflectRefused = true;
            continue;
          }
          if (relax(res.body)) continue;
        }
        if ((res.status === 429 || res.status >= 500) && !waited) {
          const asked = serverDelayMs(res.body);
          const quota = /insufficient_quota|billing|credit/.test(low);
          if (!quota && (asked === null || asked <= MAX_SERVER_DELAY_MS)) {
            waited = true;
            await sleep(asked ?? (res.status === 429 ? 1500 : 800));
            continue;
          }
        }
        throw new LlmError(explainHttp(provider, res.status, res.body, model));
      }
      throw new LlmError({ kind: "other", message: `${CATALOG[provider].name} recusou o pedido várias vezes. Escolha outro modelo em Configurações.`, fix: "settings", retryable: false });
    }

    return {
      done: attempt(),
      cancel() {
        if (cancelled) return;
        cancelled = true;
        handle?.cancel();
        abort?.();
      },
    };
  }

  async function warmUp(): Promise<unknown> {
    if (provider === "ollama") {
      return net.request({ url: `${base.replace(/\/v1$/, "")}/api/generate`, method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify({ model }), timeoutMs: 120000 });
    }
    return base.startsWith("https:") && net.request({ url: base, method: "GET", timeoutMs: 5000 });
  }

  return {
    run,
    warmUp,
    get textOnly() {
      return textOnly;
    },
  };
}
