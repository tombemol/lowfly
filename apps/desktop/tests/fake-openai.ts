// A local stand-in for the OpenAI GA Realtime API over WebSocket. Node built-ins only.
// Shapes follow openai-node src/resources/realtime/realtime.ts (GA) and the realtime guides.
// It is strict: an unknown field, a wrong shape or a wrong order gets the `error` event.
import { createHash, randomBytes } from "node:crypto";
import http from "node:http";
import type { Duplex } from "node:stream";
import type { Net, WsEvent } from "../src/shared/types.ts";

type Json = Record<string, unknown>;
const isObject = (value: unknown): value is Json => !!value && typeof value === "object" && !Array.isArray(value);
const wait = (ms = 1) => new Promise((resolve) => setTimeout(resolve, ms));

// ---------- WebSocket framing, shared by the fake server and the test client ----------

function frame(opcode: number, payload: Buffer, mask: boolean): Buffer {
  const length = payload.length;
  const head =
    length < 126
      ? Buffer.from([0x80 | opcode, length])
      : length < 65536
        ? Buffer.from([0x80 | opcode, 126, length >> 8, length & 255])
        : Buffer.concat([Buffer.from([0x80 | opcode, 127]), (() => {
            const size = Buffer.alloc(8);
            size.writeBigUInt64BE(BigInt(length));
            return size;
          })()]);
  if (!mask) return Buffer.concat([head, payload]);
  head[1]! |= 0x80;
  const key = randomBytes(4);
  const masked = Buffer.from(payload);
  for (let i = 0; i < masked.length; i += 1) masked[i]! ^= key[i % 4]!;
  return Buffer.concat([head, key, masked]);
}

/** Feeds raw bytes, calls back once per complete message. */
function reader(onFrame: (opcode: number, payload: Buffer) => void) {
  let pending = Buffer.alloc(0);
  let parts: Buffer[] = [];
  let first = 0;
  return (chunk: Buffer) => {
    pending = Buffer.concat([pending, chunk]);
    for (;;) {
      if (pending.length < 2) return;
      const fin = (pending[0]! & 0x80) !== 0;
      const opcode = pending[0]! & 0x0f;
      const masked = (pending[1]! & 0x80) !== 0;
      let length = pending[1]! & 0x7f;
      let at = 2;
      if (length === 126) {
        if (pending.length < 4) return;
        length = pending.readUInt16BE(2);
        at = 4;
      } else if (length === 127) {
        if (pending.length < 10) return;
        length = Number(pending.readBigUInt64BE(2));
        at = 10;
      }
      const need = at + (masked ? 4 : 0) + length;
      if (pending.length < need) return;
      let payload = pending.subarray(at + (masked ? 4 : 0), need);
      if (masked) {
        const key = pending.subarray(at, at + 4);
        payload = Buffer.from(payload);
        for (let i = 0; i < payload.length; i += 1) payload[i]! ^= key[i % 4]!;
      }
      pending = pending.subarray(need);
      if (opcode >= 8) {
        onFrame(opcode, Buffer.from(payload));
        continue;
      }
      if (opcode !== 0) first = opcode;
      parts.push(Buffer.from(payload));
      if (fin) {
        onFrame(first, Buffer.concat(parts));
        parts = [];
      }
    }
  };
}

// ---------- Strict validation of client events ----------

class Refused extends Error {
  code: string | null;
  param: string | null;
  constructor(code: string | null, message: string, param: string | null = null) {
    super(message);
    this.code = code;
    this.param = param;
  }
}

function only(value: unknown, path: string, allowed: string[], required: string[] = []): Json {
  if (!isObject(value)) throw new Refused("invalid_type", `Invalid type for '${path}': expected an object.`, path);
  for (const key of Object.keys(value))
    if (!allowed.includes(key)) throw new Refused("unknown_parameter", `Unknown parameter: '${path ? `${path}.` : ""}${key}'.`, `${path ? `${path}.` : ""}${key}`);
  for (const key of required)
    if (value[key] === undefined) throw new Refused("missing_required_parameter", `Missing required parameter: '${path ? `${path}.` : ""}${key}'.`, `${path ? `${path}.` : ""}${key}`);
  return value;
}
function oneOf(value: unknown, path: string, allowed: unknown[]) {
  if (value !== undefined && !allowed.includes(value))
    throw new Refused("invalid_value", `Invalid value: '${String(value)}'. Supported values are: ${allowed.map((v) => `'${String(v)}'`).join(", ")}.`, path);
}
function kind(value: unknown, path: string, type: "string" | "number" | "boolean") {
  if (value !== undefined && typeof value !== type)
    throw new Refused("invalid_type", `Invalid type for '${path}': expected a ${type}.`, path);
}

const VOICES = ["alloy", "ash", "ballad", "coral", "echo", "sage", "shimmer", "verse", "marin", "cedar"];
const TRANSCRIBERS = ["whisper-1", "gpt-transcribe", "gpt-live-transcribe", "gpt-4o-mini-transcribe", "gpt-4o-mini-transcribe-2025-12-15", "gpt-4o-transcribe", "gpt-4o-transcribe-diarize", "gpt-realtime-whisper"];
export const REALTIME_MODELS = ["gpt-realtime", "gpt-realtime-1.5", "gpt-realtime-2", "gpt-realtime-2.1", "gpt-realtime-2.1-mini", "gpt-realtime-2025-08-28", "gpt-realtime-mini", "gpt-realtime-mini-2025-10-06", "gpt-realtime-mini-2025-12-15"];
const REASONING_MODELS = ["gpt-realtime-2", "gpt-realtime-2.1", "gpt-realtime-2.1-mini"];

function checkFormat(value: unknown, path: string) {
  if (value === undefined) return;
  const format = only(value, path, ["type", "rate"]);
  oneOf(format.type, `${path}.type`, ["audio/pcm", "audio/pcmu", "audio/pcma"]);
  if (format.type === "audio/pcm") oneOf(format.rate, `${path}.rate`, [24000]);
  else if (format.rate !== undefined) throw new Refused("unknown_parameter", `Unknown parameter: '${path}.rate'.`, `${path}.rate`);
}

function checkSession(value: unknown, model: string) {
  const s = only(
    value,
    "session",
    ["type", "audio", "include", "instructions", "max_output_tokens", "model", "output_modalities", "parallel_tool_calls", "prompt", "reasoning", "tool_choice", "tools", "tracing", "truncation"],
    ["type"],
  );
  oneOf(s.type, "session.type", ["realtime"]);
  kind(s.instructions, "session.instructions", "string");
  if (s.model !== undefined && s.model !== model)
    throw new Refused("invalid_value", "Cannot update a conversation's model after it has been created.", "session.model");
  if (s.output_modalities !== undefined) {
    const list = s.output_modalities;
    if (!Array.isArray(list)) throw new Refused("invalid_type", "Invalid type for 'session.output_modalities': expected an array.", "session.output_modalities");
    list.forEach((item, index) => oneOf(item, `session.output_modalities[${index}]`, ["text", "audio"]));
    // The GA API takes one or the other, not both.
    if (list.length !== 1)
      throw new Refused("invalid_value", "Invalid modalities: ['text', 'audio']. Supported combinations are: ['text'] and ['audio'].", "session.output_modalities");
  }
  if (s.audio !== undefined) {
    const audio = only(s.audio, "session.audio", ["input", "output"]);
    if (audio.input !== undefined) {
      const input = only(audio.input, "session.audio.input", ["format", "noise_reduction", "transcription", "turn_detection"]);
      checkFormat(input.format, "session.audio.input.format");
      if (input.noise_reduction != null) {
        const noise = only(input.noise_reduction, "session.audio.input.noise_reduction", ["type"], ["type"]);
        oneOf(noise.type, "session.audio.input.noise_reduction.type", ["near_field", "far_field"]);
      }
      if (input.transcription != null) {
        const path = "session.audio.input.transcription";
        const t = only(input.transcription, path, ["delay", "keywords", "language", "languages", "model", "prompt"]);
        oneOf(t.model, `${path}.model`, TRANSCRIBERS);
        kind(t.language, `${path}.language`, "string");
        if (t.language !== undefined && t.languages !== undefined)
          throw new Refused("invalid_value", "Send either 'language' or 'languages', not both.", `${path}.languages`);
        if (t.languages !== undefined) {
          if (!["gpt-transcribe", "gpt-live-transcribe"].includes(String(t.model)))
            throw new Refused("invalid_value", `'languages' is not supported by '${String(t.model)}'. Use 'language'.`, `${path}.languages`);
          if (!Array.isArray(t.languages) || t.languages.some((code) => typeof code !== "string" || !/^[a-z]{2}$/.test(code)))
            throw new Refused("invalid_value", "Invalid language: expected ISO-639-1 codes.", `${path}.languages`);
        }
        if (t.model === "gpt-live-transcribe")
          throw new Refused("invalid_value", "'gpt-live-transcribe' is only available in transcription sessions.", `${path}.model`);
      }
      if (input.turn_detection != null) {
        const path = "session.audio.input.turn_detection";
        const type = isObject(input.turn_detection) ? input.turn_detection.type : undefined;
        oneOf(type ?? null, `${path}.type`, ["server_vad", "semantic_vad"]);
        const vad =
          type === "semantic_vad"
            ? only(input.turn_detection, path, ["type", "create_response", "eagerness", "interrupt_response"])
            : only(input.turn_detection, path, ["type", "create_response", "idle_timeout_ms", "interrupt_response", "prefix_padding_ms", "silence_duration_ms", "threshold"]);
        oneOf(vad.eagerness, `${path}.eagerness`, ["low", "medium", "high", "auto"]);
        kind(vad.create_response, `${path}.create_response`, "boolean");
        kind(vad.interrupt_response, `${path}.interrupt_response`, "boolean");
      }
    }
    if (audio.output !== undefined) {
      const output = only(audio.output, "session.audio.output", ["format", "speed", "voice"]);
      checkFormat(output.format, "session.audio.output.format");
      if (typeof output.voice === "string") oneOf(output.voice, "session.audio.output.voice", VOICES);
      else if (output.voice !== undefined) only(output.voice, "session.audio.output.voice", ["id"], ["id"]);
    }
  }
  if (s.tools !== undefined) {
    if (!Array.isArray(s.tools)) throw new Refused("invalid_type", "Invalid type for 'session.tools': expected an array.", "session.tools");
    s.tools.forEach((tool, index) => {
      const path = `session.tools[${index}]`;
      const t = only(tool, path, ["type", "name", "description", "parameters"], ["type", "name"]);
      oneOf(t.type, `${path}.type`, ["function"]);
      if (typeof t.name !== "string" || !/^[a-zA-Z0-9_-]{1,64}$/.test(t.name))
        throw new Refused("invalid_value", `Invalid '${path}.name': expected a string matching ^[a-zA-Z0-9_-]+$.`, `${path}.name`);
      if (t.parameters !== undefined && (!isObject(t.parameters) || t.parameters.type !== "object"))
        throw new Refused("invalid_function_parameters", `Invalid schema for function '${t.name}': schema must be a JSON Schema of 'type: "object"'.`, `${path}.parameters`);
    });
  }
  if (typeof s.tool_choice === "string") oneOf(s.tool_choice, "session.tool_choice", ["none", "auto", "required"]);
  else if (s.tool_choice !== undefined) only(s.tool_choice, "session.tool_choice", ["type", "name", "server_label"], ["type"]);
  kind(s.parallel_tool_calls, "session.parallel_tool_calls", "boolean");
  if (s.reasoning !== undefined) {
    const reasoning = only(s.reasoning, "session.reasoning", ["effort"]);
    oneOf(reasoning.effort, "session.reasoning.effort", ["minimal", "low", "medium", "high", "xhigh"]);
  }
  // Only the reasoning models take these two.
  if (!REASONING_MODELS.includes(model))
    for (const key of ["reasoning", "parallel_tool_calls"])
      if (s[key] !== undefined)
        throw new Refused("unsupported_parameter", `Unsupported parameter: 'session.${key}' is not supported with the '${model}' model.`, `session.${key}`);
  if (s.max_output_tokens !== undefined && s.max_output_tokens !== "inf") kind(s.max_output_tokens, "session.max_output_tokens", "number");
  if (typeof s.truncation === "string") oneOf(s.truncation, "session.truncation", ["auto", "disabled"]);
  else if (s.truncation !== undefined) {
    const t = only(s.truncation, "session.truncation", ["type", "retention_ratio", "token_limits"], ["type", "retention_ratio"]);
    oneOf(t.type, "session.truncation.type", ["retention_ratio"]);
    if (typeof t.retention_ratio !== "number" || t.retention_ratio < 0 || t.retention_ratio > 1)
      throw new Refused("invalid_value", "Invalid 'session.truncation.retention_ratio': expected a number between 0 and 1.", "session.truncation.retention_ratio");
    if (t.token_limits !== undefined) {
      const limits = only(t.token_limits, "session.truncation.token_limits", ["post_instructions"]);
      kind(limits.post_instructions, "session.truncation.token_limits.post_instructions", "number");
    }
  }
}

function checkItem(value: unknown): Json {
  const type = isObject(value) ? value.type : undefined;
  oneOf(type ?? null, "item.type", ["message", "function_call", "function_call_output"]);
  let item: Json;
  if (type === "function_call_output") {
    item = only(value, "item", ["id", "type", "call_id", "output", "object", "status"], ["call_id", "output"]);
    kind(item.call_id, "item.call_id", "string");
    kind(item.output, "item.output", "string");
  } else if (type === "function_call") {
    item = only(value, "item", ["id", "type", "call_id", "name", "arguments", "object", "status"], ["name", "arguments"]);
  } else {
    item = only(value, "item", ["id", "type", "role", "content", "object", "status"], ["role", "content"]);
    oneOf(item.role, "item.role", ["user", "assistant", "system"]);
    if (!Array.isArray(item.content)) throw new Refused("invalid_type", "Invalid type for 'item.content': expected an array.", "item.content");
    item.content.forEach((part, index) => {
      const path = `item.content[${index}]`;
      const p = only(part, path, ["type", "text", "audio", "transcript", "image_url", "detail"], ["type"]);
      const types = item.role === "user" ? ["input_text", "input_audio", "input_image"] : item.role === "system" ? ["input_text"] : ["output_text", "output_audio"];
      oneOf(p.type, `${path}.type`, types);
      if (p.type === "input_text" && typeof p.text !== "string")
        throw new Refused("missing_required_parameter", `Missing required parameter: '${path}.text'.`, `${path}.text`);
      if (p.type === "input_image") {
        if (typeof p.image_url !== "string" || !/^data:image\/(png|jpeg);base64,[A-Za-z0-9+/]+=*$/.test(p.image_url))
          throw new Refused("invalid_value", `Invalid '${path}.image_url'. Expected a base64-encoded data URL with an image MIME type (png or jpeg).`, `${path}.image_url`);
        oneOf(p.detail, `${path}.detail`, ["auto", "low", "high"]);
      }
    });
  }
  if (item.id !== undefined && (typeof item.id !== "string" || !item.id || item.id.length > 32))
    throw new Refused("string_above_max_length", "Invalid 'item.id': string too long. Expected a string with maximum length 32.", "item.id");
  return item;
}

// ---------- The server ----------

/** One model turn. say: spoken words. call: a function call. fail: the response fails with this error code. */
export interface Turn {
  say?: string;
  call?: { name: string; args: Json; id?: string };
  fail?: "rate_limit_exceeded" | "insufficient_quota" | "server_error";
  /** Audio chunks of 100 ms each. More chunks leave time to interrupt. */
  chunks?: number;
  /** Time between the last item and response.done. */
  tailMs?: number;
}

export interface FakeOptions {
  /** Keys the server accepts. Any other key gets HTTP 401. */
  keys?: string[];
  /** Keys that are valid but out of credit. */
  brokeKeys?: string[];
  models?: string[];
  /** How a wrong model is refused: at the HTTP upgrade, or as an error event right after it. */
  modelRefusal?: "http" | "event";
}

interface Connection {
  socket: Duplex;
  model: string;
  key: string;
  items: Map<string, Json>;
  order: string[];
  active: { id: string; cancelled: string | null } | null;
  audioBytes: number;
  session: Json;
  vad: Json | null;
  /** The item of the speech the voice detection hears, and the silence since its last sound. */
  speech: string;
  quietMs: number;
  alive: boolean;
}

export interface FakeOpenAi {
  /** Base URL to give the engine as the endpoint. */
  url: string;
  /** Every client event, in order, over all connections. */
  received: Json[];
  /** Every `error` event the server had to send. An empty list means the client spoke correct GA. */
  errors: Json[];
  connections: number;
  /** Queue what the model does on the next responses. */
  plan(...turns: Turn[]): void;
  /** The user says something: VAD events, transcription, then the model answers when the session says so. */
  hear(words: string, speechMs?: number): Promise<void>;
  /** What the next turns of real microphone audio will be written down as. */
  says(...words: string[]): void;
  /** Only the start of speech, as when the user talks over the answer. */
  bargeIn(): void;
  /** Resolves when no response is running. */
  idle(): Promise<void>;
  /** Refuses the next response.create although nothing runs, as developers report from the live API. */
  refuseCreate(): void;
  /** Send any server event to the live connection. */
  emit(event: Json): void;
  /** The connection dies without a close frame. */
  drop(): void;
  /** The 60 minute limit: an error event, then a clean close. */
  expire(): void;
  /** The key is revoked or the credit ends while connected. */
  failNow(code: "invalid_api_key" | "insufficient_quota" | "model_not_found"): void;
  conversation(): Json[];
  close(): Promise<void>;
}

export async function startFakeOpenAi(options: FakeOptions = {}): Promise<FakeOpenAi> {
  const keys = options.keys ?? ["sk-test"];
  const broke = options.brokeKeys ?? [];
  const models = options.models ?? REALTIME_MODELS;
  const received: Json[] = [];
  const errors: Json[] = [];
  const turns: Turn[] = [];
  const spoken: string[] = [];
  const sockets = new Set<Duplex>();
  let live: Connection | null = null;
  let connections = 0;
  let refusals = 0;
  let serial = 0;
  const id = (prefix: string) => `${prefix}_${(++serial).toString(36).padStart(6, "0")}`;

  const send = (c: Connection, event: Json) => {
    if (!c.alive) return;
    if (event.type === "error") errors.push(event);
    c.socket.write(frame(1, Buffer.from(JSON.stringify({ event_id: id("event"), ...event })), false));
  };
  const refuse = (c: Connection, problem: Refused, clientEvent: unknown) =>
    send(c, {
      type: "error",
      error: { type: "invalid_request_error", code: problem.code, message: problem.message, param: problem.param, event_id: typeof clientEvent === "string" ? clientEvent : null },
    });

  const addItem = (c: Connection, item: Json) => {
    const itemId = String(item.id);
    const previous = c.order.at(-1) ?? null;
    c.items.set(itemId, item);
    c.order.push(itemId);
    send(c, { type: "conversation.item.added", previous_item_id: previous, item });
    send(c, { type: "conversation.item.done", previous_item_id: previous, item });
  };

  const commit = (c: Connection, item: string) => {
    send(c, { type: "input_audio_buffer.committed", previous_item_id: c.order.at(-1) ?? null, item_id: item });
    c.audioBytes = 0;
    addItem(c, { id: item, object: "realtime.item", type: "message", status: "completed", role: "user", content: [{ type: "input_audio", transcript: null }] });
  };

  const transcribe = async (c: Connection, item: string, words: string) => {
    if (!isObject(c.session.audio) || !isObject(c.session.audio.input) || !c.session.audio.input.transcription) return;
    for (const [n, word] of words.split(" ").entries()) {
      send(c, { type: "conversation.item.input_audio_transcription.delta", item_id: item, content_index: 0, delta: (n ? " " : "") + word });
      await wait();
    }
    send(c, { type: "conversation.item.input_audio_transcription.completed", item_id: item, content_index: 0, transcript: words, usage: { type: "tokens", total_tokens: 30, input_tokens: 20, output_tokens: 10 } });
  };

  const startSpeech = (c: Connection) => {
    const item = id("item");
    send(c, { type: "input_audio_buffer.speech_started", audio_start_ms: 320, item_id: item });
    // The server cancels the running answer by itself.
    if (c.active && c.vad?.interrupt_response !== false) c.active.cancelled = "turn_detected";
    return item;
  };
  const endSpeech = async (c: Connection, item: string, words: string) => {
    send(c, { type: "input_audio_buffer.speech_stopped", audio_end_ms: 1800, item_id: item });
    commit(c, item);
    // The answer and the transcription run side by side, as on the real service.
    while (c.active?.cancelled) await wait();
    // create_response "may fail to create a response if the model is already responding":
    // a response that began during the speech was not cancelled by it.
    if (c.vad?.create_response !== false && c.alive && !c.active) void respond(c);
    await transcribe(c, item, words);
  };

  /** Voice detection on the audio itself: loud is speech, half a second of quiet ends it. */
  const listen = (c: Connection, audio: Buffer) => {
    for (let at = 0; c.vad && at < audio.length; at += 960) {
      const part = audio.subarray(at, at + 960);
      let peak = 0;
      for (let n = 0; n + 1 < part.length; n += 2) peak = Math.max(peak, Math.abs(part.readInt16LE(n)));
      c.quietMs = peak > 1000 ? 0 : c.quietMs + part.length / 48;
      if (!c.quietMs) c.speech ||= startSpeech(c);
      else if (c.speech && c.quietMs >= 500) {
        void endSpeech(c, c.speech, spoken.shift() ?? "");
        c.speech = "";
      }
    }
  };

  async function respond(c: Connection) {
    const turn = turns.shift() ?? { say: "Certo." };
    const response = { id: id("resp"), cancelled: null as string | null };
    c.active = response;
    const base = { object: "realtime.response", id: response.id, conversation_id: "conv_1", output_modalities: ["audio"], max_output_tokens: "inf", audio: { output: { format: { type: "audio/pcm", rate: 24000 }, voice: "marin" } } };
    send(c, { type: "response.created", response: { ...base, status: "in_progress", status_details: null, output: [], usage: null } });
    send(c, { type: "rate_limits.updated", rate_limits: [{ name: "requests", limit: 5000, remaining: 4999, reset_seconds: 0.012 }, { name: "tokens", limit: 400000, remaining: 399000, reset_seconds: 0.15 }] });
    const output: Json[] = [];
    const finish = (status: string, details: Json | null) => {
      if (c.active !== response) return;
      c.active = null;
      const usage = status === "failed" ? { total_tokens: 0, input_tokens: 0, output_tokens: 0 } : {
        total_tokens: 1300,
        input_tokens: 1200,
        output_tokens: 100,
        input_token_details: { text_tokens: 300, audio_tokens: 100, image_tokens: 800, cached_tokens: 200, cached_tokens_details: { text_tokens: 200, audio_tokens: 0, image_tokens: 0 } },
        output_token_details: { text_tokens: 20, audio_tokens: 80 },
      };
      send(c, { type: "response.done", response: { ...base, status, status_details: details, output, usage } });
    };
    await wait();
    if (turn.fail) {
      const message =
        turn.fail === "insufficient_quota"
          ? "You exceeded your current quota, please check your plan and billing details."
          : turn.fail === "rate_limit_exceeded"
            ? "Rate limit reached for gpt-realtime in organization org-x on tokens per min. Please try again in 6.2s."
            : "The server had an error while processing your request.";
      return finish("failed", { type: "failed", error: { type: turn.fail === "server_error" ? "server_error" : turn.fail, code: turn.fail, message } });
    }
    const stopped = () => !c.alive || response.cancelled !== null;
    const cancelled = () => finish("cancelled", { type: "cancelled", reason: response.cancelled });
    let index = 0;
    if (turn.say) {
      const item: Json = { id: id("item"), object: "realtime.item", type: "message", status: "in_progress", role: "assistant", content: [] };
      send(c, { type: "response.output_item.added", response_id: response.id, output_index: index, item });
      send(c, { type: "conversation.item.added", previous_item_id: c.order.at(-1) ?? null, item });
      c.items.set(String(item.id), item);
      c.order.push(String(item.id));
      const at = { response_id: response.id, item_id: item.id, output_index: index, content_index: 0 };
      send(c, { type: "response.content_part.added", ...at, part: { type: "output_audio", transcript: "" } });
      const words = turn.say.split(" ");
      const chunks = turn.chunks ?? 2;
      let said = "";
      let ms = 0;
      for (let n = 0; n < Math.max(chunks, words.length) && !stopped(); n += 1) {
        if (n < words.length) {
          const delta = (n ? " " : "") + words[n];
          said += delta;
          send(c, { type: "response.output_audio_transcript.delta", ...at, delta });
        }
        if (n < chunks) {
          send(c, { type: "response.output_audio.delta", ...at, delta: Buffer.alloc(4800).toString("base64") });
          ms += 100;
          item.audio_ms = ms;
        }
        await wait();
      }
      // "Also emitted when a Response is interrupted, incomplete, or cancelled", with what there is of it.
      const cut = stopped();
      item.status = cut ? "incomplete" : "completed";
      item.content = [{ type: "output_audio", transcript: said }];
      send(c, { type: "response.output_audio.done", ...at });
      send(c, { type: "response.output_audio_transcript.done", ...at, transcript: said });
      send(c, { type: "response.content_part.done", ...at, part: { type: "output_audio", transcript: said } });
      send(c, { type: "response.output_item.done", response_id: response.id, output_index: index, item });
      send(c, { type: "conversation.item.done", previous_item_id: null, item });
      output.push(item);
      if (cut) return cancelled();
      index += 1;
    }
    if (turn.call) {
      if (stopped()) return cancelled();
      const args = JSON.stringify(turn.call.args);
      const item: Json = { id: id("item"), object: "realtime.item", type: "function_call", status: "in_progress", name: turn.call.name, call_id: turn.call.id ?? id("call"), arguments: "" };
      send(c, { type: "response.output_item.added", response_id: response.id, output_index: index, item });
      send(c, { type: "conversation.item.added", previous_item_id: c.order.at(-1) ?? null, item });
      c.items.set(String(item.id), item);
      c.order.push(String(item.id));
      const at = { response_id: response.id, item_id: item.id, output_index: index, call_id: item.call_id };
      const half = Math.ceil(args.length / 2);
      send(c, { type: "response.function_call_arguments.delta", ...at, delta: args.slice(0, half) });
      await wait();
      const cut = stopped();
      if (!cut) send(c, { type: "response.function_call_arguments.delta", ...at, delta: args.slice(half) });
      item.status = cut ? "incomplete" : "completed";
      item.arguments = cut ? args.slice(0, half) : args;
      send(c, { type: "response.function_call_arguments.done", ...at, name: turn.call.name, arguments: item.arguments });
      send(c, { type: "response.output_item.done", response_id: response.id, output_index: index, item });
      send(c, { type: "conversation.item.done", previous_item_id: null, item });
      output.push(item);
      if (cut) return cancelled();
    }
    const closes = Date.now() + (turn.tailMs ?? 0);
    do await wait();
    while (Date.now() < closes && !stopped());
    if (stopped()) return cancelled();
    finish("completed", { type: "completed" });
  }

  function onClient(c: Connection, raw: string) {
    let event: unknown;
    try {
      event = JSON.parse(raw);
    } catch {
      return refuse(c, new Refused("invalid_json", "Could not parse the event as JSON."), null);
    }
    if (isObject(event)) received.push(event);
    const eventId = isObject(event) ? event.event_id : null;
    try {
      if (!isObject(event) || typeof event.type !== "string")
        throw new Refused("missing_required_parameter", "Missing required parameter: 'type'.", "type");
      switch (event.type) {
        case "session.update": {
          only(event, "", ["type", "event_id", "session"], ["session"]);
          checkSession(event.session, c.model);
          const session = event.session as Json;
          const input = isObject(session.audio) && isObject(session.audio.input) ? session.audio.input : {};
          if ("turn_detection" in input) c.vad = isObject(input.turn_detection) ? input.turn_detection : null;
          c.session = { ...c.session, ...session };
          return send(c, { type: "session.updated", session: c.session });
        }
        case "input_audio_buffer.append": {
          only(event, "", ["type", "event_id", "audio"], ["audio"]);
          if (typeof event.audio !== "string" || !/^[A-Za-z0-9+/]*=*$/.test(event.audio))
            throw new Refused("invalid_value", "Invalid 'audio'. Expected base64-encoded audio bytes (mono PCM16 at 24kHz) but got an invalid value.", "audio");
          const audio = Buffer.from(event.audio, "base64");
          c.audioBytes += audio.length;
          return listen(c, audio);
        }
        case "input_audio_buffer.commit":
          only(event, "", ["type", "event_id"]);
          if (c.audioBytes < 4800)
            throw new Refused("input_audio_buffer_commit_empty", `Error committing input audio buffer: buffer too small. Expected at least 100ms of audio, but buffer only has ${(c.audioBytes / 48).toFixed(2)}ms of audio.`);
          commit(c, id("item"));
          return void transcribe(c, c.order.at(-1)!, spoken.shift() ?? "");
        case "input_audio_buffer.clear":
          only(event, "", ["type", "event_id"]);
          c.audioBytes = 0;
          return send(c, { type: "input_audio_buffer.cleared" });
        case "output_audio_buffer.clear":
          only(event, "", ["type", "event_id"]);
          return;
        case "conversation.item.create": {
          only(event, "", ["type", "event_id", "item", "previous_item_id"], ["item"]);
          const item = { ...checkItem(event.item) };
          if (item.type === "function_call_output" && ![...c.items.values()].some((other) => other.type === "function_call" && other.call_id === item.call_id))
            throw new Refused(null, `Tool call ID '${String(item.call_id)}' not found in conversation.`);
          if (item.id === undefined) item.id = id("item");
          if (c.items.has(String(item.id)))
            throw new Refused("item_create_invalid_item_id", `Error adding item: the item with id '${String(item.id)}' already exists.`, "item.id");
          return addItem(c, { object: "realtime.item", status: "completed", ...item });
        }
        case "conversation.item.retrieve":
        case "conversation.item.delete": {
          only(event, "", ["type", "event_id", "item_id"], ["item_id"]);
          const itemId = String(event.item_id);
          if (!c.items.has(itemId))
            throw new Refused(event.type === "conversation.item.delete" ? "item_delete_invalid_item_id" : "item_retrieve_invalid_item_id", `Error ${event.type === "conversation.item.delete" ? "deleting" : "retrieving"} item: the item with id '${itemId}' does not exist.`, "item_id");
          if (event.type === "conversation.item.retrieve") return send(c, { type: "conversation.item.retrieved", item: c.items.get(itemId) });
          c.items.delete(itemId);
          c.order = c.order.filter((other) => other !== itemId);
          return send(c, { type: "conversation.item.deleted", item_id: itemId });
        }
        case "conversation.item.truncate": {
          only(event, "", ["type", "event_id", "item_id", "content_index", "audio_end_ms"], ["item_id", "content_index", "audio_end_ms"]);
          const item = c.items.get(String(event.item_id));
          if (!item) throw new Refused("item_truncate_invalid_item_id", `Error truncating item: the item with id '${String(event.item_id)}' does not exist.`, "item_id");
          if (item.type !== "message" || item.role !== "assistant")
            throw new Refused("invalid_value", "Only assistant message items with audio can be truncated.", "item_id");
          if (event.content_index !== 0) throw new Refused("invalid_value", "Invalid 'content_index'.", "content_index");
          if (typeof event.audio_end_ms !== "number" || !Number.isInteger(event.audio_end_ms) || event.audio_end_ms < 0)
            throw new Refused("invalid_type", "Invalid type for 'audio_end_ms': expected an integer.", "audio_end_ms");
          if (event.audio_end_ms > Number(item.audio_ms ?? 0))
            throw new Refused("invalid_value", `Audio content of ${Number(item.audio_ms ?? 0)}ms is already shorter than ${event.audio_end_ms}ms`, "audio_end_ms");
          item.audio_ms = event.audio_end_ms;
          return send(c, { type: "conversation.item.truncated", item_id: event.item_id, content_index: 0, audio_end_ms: event.audio_end_ms });
        }
        case "response.create":
          only(event, "", ["type", "event_id", "response"]);
          if (event.response !== undefined)
            only(event.response, "response", ["audio", "conversation", "input", "instructions", "max_output_tokens", "metadata", "output_modalities", "parallel_tool_calls", "prompt", "reasoning", "tool_choice", "tools"]);
          if (refusals > 0) {
            refusals -= 1;
            return refuse(c, new Refused(null, "Conversation already has an active response"), null);
          }
          if (c.active)
            throw new Refused("conversation_already_has_active_response", `Conversation already has an active response in progress: ${c.active.id}. Wait until the response is finished before creating a new one.`);
          return void respond(c);
        case "response.cancel":
          only(event, "", ["type", "event_id", "response_id"]);
          if (!c.active) throw new Refused("response_cancel_not_active", "Cancellation failed: no active response found.");
          c.active.cancelled = "client_cancelled";
          return;
        default:
          throw new Refused("unknown_event", `Invalid value: '${event.type}'. Unknown event type.`, "type");
      }
    } catch (problem) {
      if (problem instanceof Refused) return refuse(c, problem, eventId);
      throw problem;
    }
  }

  const httpError = (socket: Duplex, status: number, text: string, error: Json) => {
    const body = JSON.stringify({ error });
    socket.end(`HTTP/1.1 ${status} ${text}\r\nContent-Type: application/json\r\nContent-Length: ${Buffer.byteLength(body)}\r\nConnection: close\r\n\r\n${body}`);
  };

  const server = http.createServer((_request, response) => {
    response.writeHead(426).end();
  });
  server.on("upgrade", (request, socket) => {
    sockets.add(socket);
    socket.on("close", () => sockets.delete(socket));
    socket.on("error", () => {});
    const address = new URL(request.url ?? "/", "http://localhost");
    const key = String(request.headers.authorization ?? "").replace(/^Bearer\s+/i, "");
    const model = address.searchParams.get("model") ?? "";
    if (address.pathname !== "/v1/realtime") return httpError(socket, 404, "Not Found", { message: `Invalid URL (GET ${address.pathname})`, type: "invalid_request_error", param: null, code: null });
    if (!key)
      return httpError(socket, 401, "Unauthorized", { message: "Missing bearer or basic authentication in header", type: "invalid_request_error", param: null, code: null });
    if (!keys.includes(key) && !broke.includes(key))
      return httpError(socket, 401, "Unauthorized", { message: `Incorrect API key provided: ${key.slice(0, 3)}****. You can find your API key at https://platform.openai.com/account/api-keys.`, type: "invalid_request_error", param: null, code: "invalid_api_key" });
    if (broke.includes(key))
      return httpError(socket, 429, "Too Many Requests", { message: "You exceeded your current quota, please check your plan and billing details.", type: "insufficient_quota", param: null, code: "insufficient_quota" });
    const known = models.includes(model);
    if (!known && (options.modelRefusal ?? "http") === "http")
      return httpError(socket, 404, "Not Found", { message: `The model \`${model}\` does not exist or you do not have access to it.`, type: "invalid_request_error", param: null, code: "model_not_found" });
    const accept = createHash("sha1").update(`${String(request.headers["sec-websocket-key"])}258EAFA5-E914-47DA-95CA-C5AB0DC85B11`).digest("base64");
    socket.write(`HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: ${accept}\r\n\r\n`);
    connections += 1;
    const c: Connection = {
      socket,
      model,
      key,
      items: new Map(),
      order: [],
      active: null,
      audioBytes: 0,
      speech: "",
      quietMs: 0,
      vad: { type: "server_vad", create_response: true, interrupt_response: true },
      alive: true,
      session: {
        type: "realtime",
        object: "realtime.session",
        id: id("sess"),
        model,
        output_modalities: ["audio"],
        instructions: "Your knowledge cutoff is 2023-10. You are a helpful, witty, and friendly AI.",
        tools: [],
        tool_choice: "auto",
        max_output_tokens: "inf",
        tracing: null,
        truncation: "auto",
        prompt: null,
        expires_at: Math.floor(Date.now() / 1000) + 3600,
        audio: {
          input: { format: { type: "audio/pcm", rate: 24000 }, transcription: null, noise_reduction: null, turn_detection: { type: "server_vad", threshold: 0.5, prefix_padding_ms: 300, silence_duration_ms: 200, idle_timeout_ms: null, create_response: true, interrupt_response: true } },
          output: { format: { type: "audio/pcm", rate: 24000 }, voice: "alloy", speed: 1 },
        },
        include: null,
      },
    };
    live = c;
    socket.on("close", () => {
      c.alive = false;
      if (live === c) live = null;
    });
    socket.on(
      "data",
      reader((opcode, payload) => {
        if (opcode === 1) onClient(c, payload.toString("utf8"));
        else if (opcode === 8) {
          if (c.alive) socket.write(frame(8, payload.subarray(0, 2), false));
          c.alive = false;
          socket.end();
        } else if (opcode === 9) socket.write(frame(10, payload, false));
      }),
    );
    if (!known) {
      send(c, { type: "error", error: { type: "invalid_request_error", code: "model_not_found", message: `The model \`${model}\` does not exist or you do not have access to it.`, param: null, event_id: null } });
      const reason = Buffer.concat([Buffer.from([0x0b, 0xb8]), Buffer.from("invalid_request_error.model_not_found")]);
      socket.write(frame(8, reason, false));
      c.alive = false;
      return void socket.end();
    }
    send(c, { type: "session.created", session: c.session });
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const port = (server.address() as { port: number }).port;

  const need = (): Connection => {
    if (!live) throw new Error("fake OpenAI: no client is connected");
    return live;
  };
  const closeWith = (c: Connection, code: number, reason: string) => {
    const payload = Buffer.concat([Buffer.from([code >> 8, code & 255]), Buffer.from(reason)]);
    c.socket.write(frame(8, payload, false));
    c.alive = false;
    c.socket.end();
  };

  return {
    url: `http://127.0.0.1:${port}/v1`,
    received,
    errors,
    get connections() {
      return connections;
    },
    plan: (...next) => void turns.push(...next),
    bargeIn: () => void startSpeech(need()),
    async hear(words, speechMs = 3) {
      const c = need();
      if (!c.vad) throw new Error("fake OpenAI: turn detection is off, the client must commit by itself");
      const item = startSpeech(c);
      await wait(speechMs);
      await endSpeech(c, item, words);
    },
    says: (...words) => void spoken.push(...words),
    async idle() {
      for (let n = 0; n < 2000 && live?.active; n += 1) await wait();
    },
    refuseCreate: () => void (refusals += 1),
    emit: (event) => send(need(), event),
    drop: () => {
      const c = need();
      c.alive = false;
      c.socket.destroy();
    },
    expire() {
      const c = need();
      send(c, { type: "error", error: { type: "invalid_request_error", code: "session_expired", message: "Your session hit the maximum duration of 60 minutes.", param: null, event_id: null } });
      closeWith(c, 1001, "session_expired");
    },
    failNow(code) {
      const c = need();
      const message =
        code === "invalid_api_key"
          ? "Incorrect API key provided. You can find your API key at https://platform.openai.com/account/api-keys."
          : code === "insufficient_quota"
            ? "You exceeded your current quota, please check your plan and billing details."
            : `The model \`${c.model}\` does not exist or you do not have access to it.`;
      send(c, { type: "error", error: { type: code === "insufficient_quota" ? "insufficient_quota" : "invalid_request_error", code, message, param: null, event_id: null } });
      closeWith(c, 3000, `invalid_request_error.${code}`);
    },
    conversation: () => (live ? live.order.map((itemId) => live!.items.get(itemId)!) : []),
    async close() {
      for (const socket of sockets) socket.destroy();
      server.closeAllConnections();
      await new Promise<void>((resolve) => server.close(() => resolve()));
    },
  };
}

// ---------- A real WebSocket client behind the app's Net interface ----------

/** Same contract as the Rust bridge: fills "{{key:x}}", reports a refused handshake as error + status. */
export function socketNet(keys: Record<string, string>): Net & { closeAll(): void } {
  const all = new Set<Duplex>();
  const fill = (value: string) => value.replace(/\{\{key:([a-z0-9_-]+)\}\}/gi, (_m, name: string) => keys[name] ?? "");
  return {
    closeAll: () => all.forEach((socket) => socket.destroy()),
    request: async () => {
      throw new Error("not used");
    },
    stream: async () => {
      throw new Error("not used");
    },
    socket(url, init, onEvent: (event: WsEvent) => void) {
      return new Promise((resolve) => {
        const headers: Record<string, string> = {};
        for (const [name, value] of Object.entries(init.headers ?? {})) headers[name] = fill(value);
        const request = http.request(url.replace(/^ws/, "http"), {
          agent: false,
          headers: { ...headers, Connection: "Upgrade", Upgrade: "websocket", "Sec-WebSocket-Version": "13", "Sec-WebSocket-Key": randomBytes(16).toString("base64") },
        });
        let open = false;
        const handle = {
          send: (_text: string) => {},
          close: () => request.destroy(),
        };
        request.on("response", (response) => {
          let body = "";
          response.on("data", (chunk: Buffer) => (body += chunk.toString("utf8")));
          response.on("end", () =>
            onEvent({ type: "error", message: `O servidor recusou a conexão (HTTP ${response.statusCode}). ${body}`, status: response.statusCode ?? null }),
          );
        });
        request.on("error", (error) => {
          if (!open) onEvent({ type: "error", message: error.message, status: null });
        });
        request.on("upgrade", (_response, socket, head) => {
          open = true;
          all.add(socket);
          let done = false;
          const end = (code: number, reason: string) => {
            if (done) return;
            done = true;
            all.delete(socket);
            onEvent({ type: "closed", code, reason });
          };
          const feed = reader((opcode, payload) => {
            if (opcode === 1) onEvent({ type: "message", text: payload.toString("utf8") });
            else if (opcode === 8) {
              const code = payload.length >= 2 ? payload.readUInt16BE(0) : 1005;
              socket.end();
              end(code, payload.subarray(2).toString("utf8"));
            }
          });
          socket.on("data", feed);
          socket.on("error", () => end(1006, "connection reset"));
          socket.on("close", () => end(1006, ""));
          handle.send = (text) => {
            if (!done && socket.writable) socket.write(frame(1, Buffer.from(text), true));
          };
          handle.close = () => {
            if (done) return;
            done = true;
            all.delete(socket);
            if (socket.writable) socket.write(frame(8, Buffer.from([0x03, 0xe8]), true));
            socket.end();
          };
          onEvent({ type: "open" });
          if (head.length) feed(head);
        });
        request.end();
        resolve(handle);
      });
    },
  };
}
