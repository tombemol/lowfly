// OpenAI Realtime (GA wire format). Compatible servers use the same class with another URL.
import type { Brain, BrainEvents, BrainOptions, ProviderId, SocketHandle, WsEvent } from "../shared/types.ts";
import { activeModel, CATALOG } from "../providers/catalog.ts";
import { base64ToPcm, level, pcmToBase64 } from "./pcm.ts";
import { classifyTool } from "./action-loop.ts";

type Json = Record<string, unknown>;
type EventsExt = BrainEvents & { reconnecting?: () => void; resumed?: () => void };
const record = (value: unknown): Json => (value && typeof value === "object" ? (value as Json) : {});
const text = (value: unknown): string => (typeof value === "string" ? value : "");
const count = (value: unknown): number => (typeof value === "number" && Number.isFinite(value) ? value : 0);

/** Waits of 300 ms to 5 s, about 19 s in all: Wi-Fi needs a few seconds to come back. */
const MAX_RECONNECTS = 7;
const MAX_CALLED = 256;
/** Waits of 250 ms to 4 s, about 8 s in all. */
const MAX_RETRIES = 5;
/** In a noisy room the server may never hear the end of the speech. */
const SPEECH_HOLD_MS = 4000;
/** response.created follows response.create within a fraction of a second. */
const CREATE_MS = 5000;
/** A press of push to talk with less voice than this is only the key. The server refuses to commit less audio anyway. */
const MIN_VOICE_MS = 100;
/** The level where the session also draws the line between the room and a voice. */
const VOICE_LEVEL = 0.22;
/** 8 s of microphone, as much as Gemini keeps. */
const MAX_UNHEARD = 200;

function parseStrictArgs(raw: string): Json | null {
  const trimmed = raw.trim();
  if (!trimmed) return null;
  let parsed: unknown;
  try {
    parsed = JSON.parse(trimmed);
  } catch {
    return null;
  }
  return parsed !== null && typeof parsed === "object" && !Array.isArray(parsed) ? (parsed as Json) : null;
}

export function openAiSession(options: BrainOptions): Json {
  const textOnly = options.config.responseMode === "text";
  return {
    type: "session.update",
    session: {
      type: "realtime",
      instructions: options.systemPrompt,
      output_modalities: textOnly ? ["text"] : ["audio"],
      audio: {
        input: {
          format: { type: "audio/pcm", rate: 24000 },
          // With push to talk the key ends the words, not a pause in them.
          turn_detection:
            options.config.captureMode === "ptt"
              ? null
              : { type: "semantic_vad", eagerness: "medium", create_response: true, interrupt_response: true },
          transcription: { model: "gpt-transcribe", languages: [options.language.slice(0, 2)] },
          noise_reduction: { type: "near_field" },
        },
        ...(textOnly
          ? {}
          : {
              output: {
                format: { type: "audio/pcm", rate: 24000 },
                ...(options.voice ? { voice: options.voice } : {}),
              },
            }),
      },
      tools: options.tools.map((tool) => ({ type: "function", ...tool })),
      tool_choice: "auto",
      parallel_tool_calls: false,
      reasoning: { effort: "low" },
      truncation: { type: "retention_ratio", retention_ratio: 0.6, token_limits: { post_instructions: 24000 } },
    },
  };
}

/** Optional session fields. Older models and compatible servers refuse some of them. */
const OPTIONAL = [
  "reasoning",
  "parallel_tool_calls",
  "truncation",
  "audio.input.noise_reduction",
  "audio.input.transcription.languages",
  "audio.input.transcription",
  "audio.input.turn_detection.eagerness",
];

/** Removes the refused optional field from the session. false: nothing to remove, the refusal stands. */
export function withoutRefused(session: Json, param: string, message: string): boolean {
  const named = `${param} ${message}`;
  const path = OPTIONAL.find((option) => named.includes(`session.${option}`));
  if (!path) return false;
  const keys = path.split(".");
  let at: Json = session;
  for (const key of keys.slice(0, -1)) at = record(at[key]);
  const last = keys.at(-1)!;
  if (!(last in at)) return false;
  // One language is the older spelling of the same hint.
  if (last === "languages" && Array.isArray(at.languages) && typeof at.languages[0] === "string") at.language = at.languages[0];
  delete at[last];
  return true;
}

export function openAiFailure(name: string, detail: string, status?: number | null): Parameters<BrainEvents["failed"]> {
  const all = detail.toLowerCase();
  if (detail.includes("Falta a chave")) return [detail, { retryable: false, fix: "settings" }];
  if (status === 401 || /invalid_api_key|incorrect api key|unauthorized|authentication/.test(all))
    return [`${name} recusou a chave de API. Confira a chave nas configurações.`, { retryable: false, fix: "settings" }];
  if (/insufficient_quota|exceeded your current quota|billing|credit/.test(all))
    return [`Sua conta ${name} está sem crédito de API. Adicione crédito ou use outro provedor.`, { retryable: false, fix: "settings" }];
  if (status === 429 || /rate_limit|too many/.test(all))
    return [`${name} pediu para esperar um pouco: muitas chamadas seguidas.`, { retryable: true, fix: "retry" }];
  if (status === 403 || status === 404 || /model_not_found|does not exist|do not have access|not supported/.test(all))
    return [`Esse modelo não está disponível para a sua chave ${name}. Escolha outro.`, { retryable: false, fix: "settings" }];
  return [`A conexão com ${name} caiu${detail ? `: ${detail.slice(0, 160)}` : ""}.`, { retryable: true, fix: "retry" }];
}

export function createOpenAiBrain(options: BrainOptions & { provider: ProviderId }): Brain {
  const { events, net, provider } = options;
  const eventsExt = events as EventsExt;
  const name = CATALOG[provider]?.name ?? "OpenAI";
  const base = (options.endpoint || CATALOG[provider]?.endpoint || "https://api.openai.com/v1")
    .replace(/^http/, "ws")
    .replace(/\/+$/, "");
  const url = `${base}/realtime?model=${encodeURIComponent(options.model)}`;

  let socket: SocketHandle | null = null;
  let generation = 0;
  let ready = false;
  let begun = false;
  let reconnecting = false;
  let closed = false;
  let reconnects = 0;
  /** The session as this server accepts it: refused optional fields are taken out once and stay out. */
  const setup = openAiSession(options);
  /** A response is being generated; response.create must wait for it. */
  let responding = false;
  /** What no response has seen yet: words of the user, and tool results, which wait for the calls still open. */
  let asked = false;
  let reported = false;
  /** The response.create the server has not acted on. */
  let creating = "";
  let retries = 0;
  /** When to look again at what is still unanswered. */
  let timer: ReturnType<typeof setTimeout> | undefined;
  let lastFrame: string | null = null;
  let serial = 0;
  let heardItem = "";
  let heard = "";
  /** Speech that has not ended, as the server hears it or, with push to talk, as the key and the microphone tell. */
  let hearing = false;
  const ptt = options.config.captureMode === "ptt";
  /** Voice since the key went down. */
  let voiceMs = 0;
  /** The name of a press for the session, which needs one before the server gives the words an item. */
  let press = "";
  /** Presses that ended and whose words the server has not taken yet. */
  const presses: string[] = [];
  const pressOf = new Map<string, string>();
  /** For the next connection: text typed while there was none, and what was left to do. */
  const unsent: string[] = [];
  /** Also for the next connection: what the microphone heard since the last words the server took. */
  const unheard: Int16Array[] = [];
  /** The user's last request, the item it was spoken in and its calls. A new session knows nothing of the old one. */
  let request = "";
  let requestItem = "";
  const steps = new Map<string, string>();
  /** Screens still in the conversation, oldest first. */
  const screens: string[] = [];
  /** Audio already received for the item being spoken, to truncate it on barge-in. */
  let speaking: { item: string; startedAt: number; ms: number } | null = null;
  let modelText = "";
  const called = new Set<string>();
  const open = new Set<string>();
  let dispatchedMutation = false;
  /** The user cut this response: what still comes of it is neither played, shown nor run. */
  let interrupted = false;

  const rememberCalled = (id: string): boolean => {
    if (called.has(id)) return false;
    called.add(id);
    while (called.size > MAX_CALLED) {
      const oldest = called.values().next().value;
      if (oldest === undefined) break;
      called.delete(oldest);
    }
    return true;
  };

  const push = (message: Json) => {
    if (socket) socket.send(JSON.stringify(message));
  };
  const hear = (pcm: Int16Array) => push({ type: "input_audio_buffer.append", audio: pcmToBase64(pcm) });

  /** Only a lost session takes its calls back. One that ran in a cancelled response still gets its result. */
  const cancelOpen = () => {
    const cancelled = [...open];
    open.clear();
    if (cancelled.length) events.toolCancelled(cancelled);
  };

  const later = (next: () => void, ms: number) => {
    clearTimeout(timer);
    timer = setTimeout(next, ms);
  };

  const respond = (held = false) => {
    if (!ready || responding || !(asked || (reported && !open.size))) return;
    // The server answers the user by itself when the speech ends, and that answer knows the results too.
    if (hearing && !asked && !held) return later(() => respond(true), SPEECH_HOLD_MS);
    responding = true;
    creating = `create_${++serial}`;
    push({ type: "response.create", event_id: creating });
    later(refused, CREATE_MS);
  };

  const retry = (): boolean => {
    if (retries >= MAX_RETRIES) return false;
    later(respond, 250 * 2 ** retries++);
    return true;
  };

  /** No response came of it. Without another try nothing is said until the user speaks again. */
  const refused = () => {
    creating = "";
    responding = false;
    retry();
  };

  const itemId = (kind: "screen" | "text" | "result") => `${kind}_${Date.now().toString(36)}_${++serial}`;

  const ask = (words: string[]) => {
    for (const value of words)
      push({
        type: "conversation.item.create",
        item: { id: itemId("text"), type: "message", role: "user", content: [{ type: "input_text", text: value }] },
      });
    asked ||= words.length > 0;
    respond();
  };

  const giveOutput = (call: string, output: Json) => {
    push({
      type: "conversation.item.create",
      item: { id: itemId("result"), type: "function_call_output", call_id: call, output: JSON.stringify(output) },
    });
    reported = true;
  };

  const newRequest = (words: string, item = "") => {
    request = words;
    requestItem = item;
    steps.clear();
  };

  const cut = () => {
    interrupted = true;
    if (!speaking) return;
    const played = options.playedMs?.(speaking.item) ?? Date.now() - speaking.startedAt;
    // Never past the audio the server sent: it refuses that. A fully heard answer needs no cut.
    if (played < speaking.ms)
      push({ type: "conversation.item.truncate", item_id: speaking.item, content_index: 0, audio_end_ms: Math.max(0, Math.floor(played)) });
    speaking = null;
  };

  /** Push to talk: the words are complete. */
  const endPress = () => {
    push({ type: "input_audio_buffer.commit" });
    presses.push(press);
    newRequest("");
    asked = true;
  };

  const startSpeech = (id: string) => {
    events.userSpeaking(true, id || undefined);
    hearing = true;
    cut();
    events.interrupted();
  };

  const showFrame = (jpeg: string) => {
    const id = itemId("screen");
    push({
      type: "conversation.item.create",
      item: {
        id,
        type: "message",
        role: "user",
        content: [{ type: "input_image", image_url: `data:image/jpeg;base64,${jpeg}`, detail: "high" }],
      },
    });
    screens.push(id);
    // Old screens only confuse the model and cost tokens.
    while (screens.length > 2) push({ type: "conversation.item.delete", item_id: screens.shift() });
  };

  function onServer(message: Json) {
    switch (text(message.type)) {
      case "session.created":
        push(setup);
        return;
      case "session.updated":
        if (!ready) {
          const wasReconnecting = reconnecting;
          ready = true;
          begun = true;
          reconnecting = false;
          reconnects = 0;
          if (lastFrame) showFrame(lastFrame);
          const ended = presses.splice(0).length > 0;
          if (unheard.length) {
            // In one piece: the bridge holds only 128 messages. And once: a server that dies on these words would hear them for ever.
            hear(Int16Array.from(unheard.splice(0).flatMap((pcm) => [...pcm])));
            if (ended && !hearing) endPress();
          }
          events.ready();
          if (wasReconnecting) eventsExt.resumed?.();
          ask(unsent.splice(0));
        }
        return;
      case "input_audio_buffer.speech_started":
        startSpeech(text(message.item_id));
        return;
      case "input_audio_buffer.speech_stopped":
        hearing = false;
        events.userSpeaking(false);
        return;
      case "input_audio_buffer.committed":
        // The server answers by itself, except when a response that began during the speech is still running.
        asked = true;
        unheard.length = 0;
        newRequest("", text(message.item_id));
        if (ptt) pressOf.set(requestItem, presses.shift() ?? "");
        return;
      case "conversation.item.added": {
        // Comes before any response that knows the item, so a running one does not.
        const id = text(record(message.item).id);
        if (id.startsWith("text_")) asked = true;
        else if (id.startsWith("result_")) reported = true;
        else return;
        respond();
        return;
      }
      case "conversation.item.input_audio_transcription.delta": {
        const item = text(message.item_id);
        if (item !== heardItem) heard = "";
        heardItem = item;
        heard += text(message.delta);
        if (heard.trim()) events.userText(heard.trim(), false, pressOf.get(item) || item || undefined);
        return;
      }
      case "conversation.item.input_audio_transcription.completed":
      case "conversation.item.input_audio_transcription.failed": {
        const words = text(message.transcript).trim();
        const item = text(message.item_id);
        // No words are only a noise, but words that could not be written down may be a no.
        if (!words && !message.error) return;
        // The words can become known after the user already asked for something else.
        if (item === requestItem) request = words;
        events.userText(words, true, pressOf.get(item) || item || undefined);
        return;
      }
      case "response.created":
        clearTimeout(timer);
        responding = true;
        asked = reported = false;
        creating = "";
        interrupted = false;
        dispatchedMutation = false;
        modelText = "";
        return;
      case "response.output_audio.delta": {
        if (interrupted) return;
        const pcm = base64ToPcm(text(message.delta));
        const item = text(message.item_id);
        if (speaking?.item !== item) speaking = { item, startedAt: Date.now(), ms: 0 };
        speaking.ms += pcm.length / 24;
        (events.audio as (pcm: Int16Array, itemId?: string) => void)(pcm, item || undefined);
        return;
      }
      case "response.output_audio_transcript.delta":
      case "response.output_text.delta":
        if (interrupted) return;
        modelText += text(message.delta);
        events.modelText(modelText.trim(), false);
        return;
      case "response.output_audio_transcript.done":
      case "response.output_text.done":
        // A cut answer ends with this too, when the screen already shows the new request.
        if (interrupted) return;
        events.modelText((text(message.transcript) || text(message.text) || modelText).trim(), true);
        return;
      case "response.output_item.done": {
        const item = record(message.item);
        if (item.status && item.status !== "completed") return;
        const id = text(item.call_id);
        const fnName = text(item.name);
        if (text(item.type) !== "function_call" || !id || !rememberCalled(id)) return;
        if (interrupted) {
          giveOutput(id, { ok: false, reason_code: "interrupted", detail: "Not executed: you were interrupted first. If the user asked for something else, do that. Otherwise call it again." });
          return;
        }
        const args = parseStrictArgs(text(item.arguments));
        if (!fnName || args === null) {
          giveOutput(id, { ok: false, reason_code: "malformed_arguments", detail: "Malformed tool call arguments: expected a valid JSON object." });
          return;
        }
        if (classifyTool(fnName) === "mutate") {
          if (dispatchedMutation) {
            giveOutput(id, { ok: false, reason_code: "observation_stale", detail: "Screen may have changed. Recheck before acting again." });
            return;
          }
          dispatchedMutation = true;
        }
        open.add(id);
        steps.set(id, `${fnName} ${text(item.arguments).slice(0, 90)}`);
        events.toolCalls([{ id, name: fnName, args }]);
        return;
      }
      case "response.done": {
        const response = record(message.response);
        responding = false;
        usage(record(response.usage));
        const status = text(response.status);
        if (status !== "failed") retries = 0;
        else {
          const problem = record(record(response.status_details).error);
          const [message_, info] = openAiFailure(name, `${text(problem.code)} ${text(problem.message)}`);
          if (!info.retryable) {
            closed = true;
            events.failed(message_, info);
            return;
          }
        }
        respond();
        if (responding || open.size) return;
        // Nothing ran and nobody was answered: the user would only hear silence.
        if (status === "failed" && retry()) reported = true;
        else events.turnEnd();
        return;
      }
      case "error": {
        const problem = record(message.error);
        const code = text(problem.code);
        if (!ready) {
          // An optional field this model or server does not take: go on without it.
          if (withoutRefused(record(setup.session), text(problem.param), text(problem.message))) {
            push(setup);
            return;
          }
          // The session was refused; without this the HUD would connect for ever.
          const [reason, info] = openAiFailure(name, `${code} ${text(problem.message)}`);
          closed = true;
          socket?.close();
          socket = null;
          events.failed(
            info.retryable ? `${name} recusou a configuração da sessão: ${text(problem.message).slice(0, 160)}` : reason,
            { retryable: false, fix: info.fix ?? "settings", detail: `${code} ${text(problem.param)}`.trim() },
          );
          return;
        }
        // Only the key, the credit and the model end a live session. The rest are harmless races
        // (cancelling a finished answer, cutting or deleting an item already gone), and their
        // messages can read like a missing model ("the item ... does not exist"), so the code decides.
        const cause = `${code} ${text(problem.type)}`;
        if (!/invalid_api_key|authentication|insufficient_quota|billing|model_not_found/.test(cause)) {
          // The server can still hold the last response for a moment after its response.done,
          // and it does not always name the event it refused.
          if (creating && (problem.event_id === creating || /already.has.(an.)?active.response/i.test(`${code} ${text(problem.message)}`))) refused();
          return;
        }
        closed = true;
        socket?.close();
        socket = null;
        const [detail, info] = openAiFailure(name, cause);
        events.failed(detail, { ...info, retryable: false, detail: `${cause} ${text(problem.message)}`.trim().slice(0, 200) });
        return;
      }
    }
  }

  function usage(meta: Json) {
    const inputTokens = count(meta.input_tokens);
    const outputTokens = count(meta.output_tokens);
    if (!inputTokens && !outputTokens) return;
    const price = activeModel(options.config).price;
    let usd: number | null = null;
    if (price) {
      const input = record(meta.input_token_details);
      const cached = record(input.cached_tokens_details);
      const output = record(meta.output_token_details);
      const audioCached = count(cached.audio_tokens);
      const imageCached = count(cached.image_tokens);
      const textCached = count(cached.text_tokens);
      usd =
        ((count(input.audio_tokens) - audioCached) * (price.audioIn ?? 0) +
          (count(input.image_tokens) - imageCached) * (price.imageIn ?? 0) +
          (count(input.text_tokens) - textCached) * (price.textIn ?? 0) +
          (audioCached + imageCached + textCached) * (price.cachedIn ?? 0) +
          count(output.audio_tokens) * (price.audioOut ?? 0) +
          count(output.text_tokens) * (price.textOut ?? 0)) /
        1e6;
    }
    events.usage({ inputTokens, outputTokens, usd });
  }

  function lost(detail: string, status?: number | null) {
    if (request && (responding || asked || reported || open.size)) {
      const ran = [...steps].filter(([id]) => !open.has(id)).map(([, step]) => step);
      unsent.unshift(
        `[LowFly app] The connection dropped for a moment. The last request was: "${request.slice(0, 400)}".${ran.length ? ` Steps that already ran: ${ran.join("; ")}.` : ""} Look at the newest screen and do only what is still missing. If nothing is missing, stay silent. Do not mention the connection.`,
      );
      // Once: a server that dies on this very request would be asked for ever.
      newRequest("");
    }
    clearTimeout(timer);
    // A send that fails ends the connection here while it is still open there, and its own end is reported later.
    generation += 1;
    socket?.close();
    socket = null;
    ready = false;
    responding = false;
    asked = reported = false;
    creating = "";
    // A dropped socket has no server-side buffer, but the user's PTT key may still be down.
    // Keep the active press so its release can commit the audio replayed by the next session.
    if (!ptt) hearing = false;
    speaking = null;
    screens.length = 0;
    cancelOpen();
    if (begun) options.onDisconnect?.(status ? "error" : "socket_closed");
    const [message, info] = openAiFailure(name, detail, status);
    if (info.retryable && begun && reconnects < MAX_RECONNECTS) {
      if (!reconnecting) {
        reconnecting = true;
        eventsExt.reconnecting?.();
      }
      reconnects += 1;
      setTimeout(() => !closed && void dial(), Math.min(5000, 300 * 2 ** (reconnects - 1)));
      return;
    }
    closed = true;
    reconnecting = false;
    events.failed(message, { ...info, detail: `${status ?? ""} ${detail}`.trim() });
  }

  async function dial() {
    const mine = ++generation;
    const onEvent = (event: WsEvent) => {
      if (mine !== generation || closed) return;
      if (event.type === "message") {
        let message: Json;
        try {
          message = record(JSON.parse(event.text));
        } catch {
          return;
        }
        onServer(message);
      } else if (event.type === "closed") lost(event.reason);
      else if (event.type === "error") lost(event.message, event.status);
    };
    try {
      const next = await net.socket(url, { headers: { Authorization: `Bearer {{key:${provider}}}` } }, onEvent);
      if (closed || mine !== generation) {
        next.close();
        return;
      }
      socket = next;
    } catch (error) {
      if (mine === generation && !closed) lost(String(error instanceof Error ? error.message : error));
    }
  }

  return {
    inputRate: 24000,
    attachesImages: true,
    usesUtteranceIds: true,
    connect: dial,
    sendAudio(pcm) {
      if (ready) hear(pcm);
      // Also with a connection: if it is lost now, the next one needs the whole command. Half of it can be another command.
      if (unheard.push(pcm) > MAX_UNHEARD) unheard.shift();
      if (!ptt || hearing) return;
      if (level(pcm) > VOICE_LEVEL) voiceMs += pcm.length / 24;
      if (voiceMs < MIN_VOICE_MS) return;
      startSpeech((press = `press_${++serial}`));
      if (responding) push({ type: "response.cancel" });
    },
    sendFrame(jpeg) {
      lastFrame = jpeg;
      if (ready) showFrame(jpeg);
    },
    sendText(value) {
      if (!value.startsWith("[LowFly")) newRequest(value);
      if (!ready) {
        unsent.push(value);
        return;
      }
      if (responding) {
        cut();
        push({ type: "response.cancel" });
      }
      ask([value]);
    },
    sendToolResults(results) {
      let image: string | undefined;
      let sent = false;
      for (const result of results) {
        if (!open.delete(result.id)) continue;
        sent = true;
        giveOutput(result.id, result.output);
        if (result.output.ok === false && steps.has(result.id)) steps.set(result.id, `${steps.get(result.id)} (failed)`);
        image = result.image ?? image;
        // A zoomed detail is no screen to start a new session with.
        if (result.image && (result.name !== "look" || result.fullFrame)) lastFrame = result.image;
      }
      if (!sent) return;
      // Function outputs are text only here, so the new screen follows as its own item.
      if (image) showFrame(image);
      respond();
    },
    commitPtt() {
      voiceMs = 0;
      // The key alone asks nothing, and what it recorded does not belong to the next request.
      if (!hearing) return push({ type: "input_audio_buffer.clear" });
      hearing = false;
      events.userSpeaking(false);
      if (ready) endPress();
      else presses.push(press);
      respond();
    },
    interrupt() {
      cut();
      if (responding) push({ type: "response.cancel" });
      asked = reported = false;
    },
    close() {
      closed = true;
      clearTimeout(timer);
      ready = false;
      reconnecting = false;
      generation += 1;
      cancelOpen();
      called.clear();
      socket?.close();
      socket = null;
    },
  };
}
