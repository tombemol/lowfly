// OpenAI Realtime (GA wire format). Compatible servers use the same class with another URL.
import type { Brain, BrainEvents, BrainOptions, ProviderId, SocketHandle, WsEvent } from "../shared/types.ts";
import { activeModel, CATALOG } from "../providers/catalog.ts";
import { base64ToPcm, pcmToBase64 } from "./pcm.ts";

type Json = Record<string, unknown>;
const record = (value: unknown): Json => (value && typeof value === "object" ? (value as Json) : {});
const text = (value: unknown): string => (typeof value === "string" ? value : "");
const count = (value: unknown): number => (typeof value === "number" && Number.isFinite(value) ? value : 0);

const MAX_RECONNECTS = 3;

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
          turn_detection: { type: "semantic_vad", eagerness: "medium", create_response: true, interrupt_response: true },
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
  const name = CATALOG[provider]?.name ?? "OpenAI";
  const base = (options.endpoint || CATALOG[provider]?.endpoint || "https://api.openai.com/v1")
    .replace(/^http/, "ws")
    .replace(/\/+$/, "");
  const url = `${base}/realtime?model=${encodeURIComponent(options.model)}`;

  let socket: SocketHandle | null = null;
  let generation = 0;
  let ready = false;
  let closed = false;
  let reconnects = 0;
  /** The session as this server accepts it: refused optional fields are taken out once and stay out. */
  const setup = openAiSession(options);
  /** A response is being generated; response.create must wait for it. */
  let responding = false;
  let wantsResponse = false;
  let lastFrame: string | null = null;
  let frameSerial = 0;
  let heardItem = "";
  let heard = "";
  /** The answer the user talked over. */
  let dropped = "";
  /** Screens still in the conversation, oldest first. */
  const screens: string[] = [];
  /** Audio already received for the item being spoken, to truncate it on barge-in. */
  let speaking: { item: string; startedAt: number; ms: number } | null = null;
  let modelText = "";
  const called = new Set<string>();
  const open = new Set<string>();

  const push = (message: Json) => {
    if (socket) socket.send(JSON.stringify(message));
  };

  const respond = () => {
    if (responding) wantsResponse = true;
    else {
      responding = true;
      push({ type: "response.create" });
    }
  };

  const showFrame = (jpeg: string) => {
    const id = `screen_${Date.now().toString(36)}_${++frameSerial}`;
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
          ready = true;
          reconnects = 0;
          if (lastFrame) showFrame(lastFrame);
          events.ready();
        }
        return;
      case "input_audio_buffer.speech_started":
        events.userSpeaking(true, text(message.item_id) || undefined);
        if (speaking) {
          dropped = speaking.item;
          const rendered = options.playedMs?.(speaking.item);
          const played = rendered ?? (Date.now() - speaking.startedAt);
          // Never past the audio the server sent: it refuses that. A fully heard answer needs no cut.
          if (played < speaking.ms)
            push({ type: "conversation.item.truncate", item_id: speaking.item, content_index: 0, audio_end_ms: Math.max(0, Math.floor(played)) });
          speaking = null;
        }
        events.interrupted();
        return;
      case "input_audio_buffer.speech_stopped":
        events.userSpeaking(false);
        return;
      case "conversation.item.input_audio_transcription.delta": {
        const item = text(message.item_id);
        if (item !== heardItem) heard = "";
        heardItem = item;
        heard += text(message.delta);
        if (heard.trim()) events.userText(heard.trim(), false, item || undefined);
        return;
      }
      case "conversation.item.input_audio_transcription.completed":
        if (text(message.transcript).trim()) events.userText(text(message.transcript).trim(), true, text(message.item_id) || undefined);
        return;
      case "response.created":
        responding = true;
        modelText = "";
        return;
      case "response.output_audio.delta": {
        // The rest of an answer the user talked over.
        if (dropped && text(message.item_id) === dropped) return;
        const pcm = base64ToPcm(text(message.delta));
        const item = text(message.item_id);
        if (speaking?.item !== item) speaking = { item, startedAt: Date.now(), ms: 0 };
        speaking.ms += pcm.length / 24;
        events.audio(pcm);
        return;
      }
      case "response.output_audio_transcript.delta":
      case "response.output_text.delta":
        modelText += text(message.delta);
        events.modelText(modelText.trim(), false);
        return;
      case "response.output_audio_transcript.done":
      case "response.output_text.done":
        events.modelText((text(message.transcript) || text(message.text) || modelText).trim(), true);
        return;
      case "response.output_item.done": {
        const item = record(message.item);
        const id = text(item.call_id);
        if (text(item.type) !== "function_call" || !id || called.has(id)) return;
        called.add(id);
        open.add(id);
        let args: Json = {};
        try {
          args = record(JSON.parse(text(item.arguments) || "{}"));
        } catch {
          // The tool layer answers an unusable call with a clear message.
        }
        events.toolCalls([{ id, name: text(item.name), args }]);
        return;
      }
      case "response.done": {
        responding = false;
        const response = record(message.response);
        usage(record(response.usage));
        const status = text(response.status);
        if (status === "failed") {
          const problem = record(record(response.status_details).error);
          const [message_, info] = openAiFailure(name, `${text(problem.code)} ${text(problem.message)}`);
          if (!info.retryable) {
            closed = true;
            events.failed(message_, info);
            return;
          }
        }
        if (wantsResponse) {
          wantsResponse = false;
          respond();
        } else if (!open.size) events.turnEnd();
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
        if (!/invalid_api_key|authentication|insufficient_quota|billing|model_not_found/.test(cause)) return;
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
    const wasReady = ready;
    ready = false;
    responding = false;
    wantsResponse = false;
    speaking = null;
    socket = null;
    screens.length = 0;
    if (open.size) {
      events.toolCancelled([...open]);
      open.clear();
    }
    const [message, info] = openAiFailure(name, detail, status);
    if (info.retryable && wasReady && reconnects < MAX_RECONNECTS) {
      reconnects += 1;
      setTimeout(() => !closed && void dial(), 300 * 2 ** (reconnects - 1));
      return;
    }
    closed = true;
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
      if (ready) push({ type: "input_audio_buffer.append", audio: pcmToBase64(pcm) });
    },
    sendFrame(jpeg) {
      lastFrame = jpeg;
      if (ready) showFrame(jpeg);
    },
    sendText(value) {
      if (!ready) return;
      if (responding) push({ type: "response.cancel" });
      push({
        type: "conversation.item.create",
        item: { type: "message", role: "user", content: [{ type: "input_text", text: value }] },
      });
      respond();
    },
    sendToolResults(results) {
      let image: string | undefined;
      let sent = false;
      for (const result of results) {
        if (!open.delete(result.id)) continue;
        sent = true;
        push({
          type: "conversation.item.create",
          item: { type: "function_call_output", call_id: result.id, output: JSON.stringify(result.output) },
        });
        image = result.image ?? image;
      }
      if (!sent) return;
      // Function outputs are text only here, so the new screen follows as its own item.
      if (image) {
        lastFrame = image;
        showFrame(image);
      }
      if (!open.size) respond();
    },
    interrupt() {
      if (responding) push({ type: "response.cancel" });
      wantsResponse = false;
      speaking = null;
    },
    close() {
      closed = true;
      ready = false;
      generation += 1;
      socket?.close();
      socket = null;
    },
  };
}
