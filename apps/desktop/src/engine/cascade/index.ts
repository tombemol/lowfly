// The brain for every model without a realtime speech socket:
// local VAD -> speech to text -> chat model with tools and screenshots -> sentences for the Windows voices.
import type { Brain, BrainOptions, ProviderId, ResponseMode, ToolCall, ToolResult } from "../../shared/types.ts";
import { CATALOG, estimateUsd } from "../../providers/catalog.ts";
import { Cancelled, createLlm, LlmError, trimHistory, type Msg } from "./llm.ts";
import { createStt, SttError } from "./stt.ts";
import { createVad } from "./vad.ts";

export interface CascadeOptions extends BrainOptions {
  provider: ProviderId;
  /** Tests replace the retry delay. */
  sleep?: (ms: number) => Promise<void>;
  /** Optional VAD threshold override in dBFS (e.g. from Settings oscilloscope slider). */
  vadThresholdDb?: number;
  /** Exact local reflex hook: return true when handled locally to skip the LLM completely. */
  onLocalReflex?: (text: string) => boolean;
}

/** The dot after these does not end a sentence: "Sr. João", "1. Abra o menu". */
const NOT_AN_END = /^\s*\d{1,2}\.$|(?:^|\s)(?:sr|sra|srs|dr|dra|prof|av|ex|p\.?\s?ex|etc|vs|n[ºo]|mr|mrs|ms)\.$/i;
/** A first sentence longer than this starts being spoken at a comma. */
const LONG_START = 36;

/** Cuts streamed text into sentences as soon as each one is complete. */
export function createSentences(emit: (sentence: string) => void): { push(delta: string): void; flush(): void; clear(): void } {
  let buffer = "";
  let first = true;
  const send = (text: string) => {
    if (!text) return;
    first = false;
    emit(text);
  };
  return {
    push(delta) {
      buffer += delta;
      let from = 0;
      for (;;) {
        const pattern = /([.!?…]+["”')\]*_]*)(\s+)|(\n+)/g;
        pattern.lastIndex = from;
        const match = pattern.exec(buffer);
        if (!match) break;
        const end = match.index + (match[1]?.length ?? 0);
        const after = match.index + match[0].length;
        if (match[1] === "." && !match[2]!.includes("\n") && NOT_AN_END.test(buffer.slice(0, end))) {
          from = after;
          continue;
        }
        const sentence = buffer.slice(0, end).trim();
        buffer = buffer.slice(after);
        from = 0;
        send(sentence);
      }
      if (first && buffer.length > LONG_START) {
        const comma = /^[^]{25,}?[,;:](?=\s+\S)/.exec(buffer);
        if (comma) {
          buffer = buffer.slice(comma[0].length);
          send(comma[0].trim());
        }
      }
    },
    flush() {
      const rest = buffer.trim();
      buffer = "";
      send(rest);
      first = true;
    },
    clear() {
      buffer = "";
      first = true;
    },
  };
}

/** Silence that may be the end of a command: the transcription and the answer start here, unseen. */
const PAUSE_MS = 340;
/** Silence that is the end for a complete utterance. */
const END_MS = 520;
/** Extended silence when speculative text ends with a conjunction or preposition. */
const EXTENDED_END_MS = 1150;
/** Windows voices at our rate, a little faster than real so a reply is never taken for an echo. */
const SPOKEN_MS_PER_CHAR = 52;

const TRAILING_CONNECTORS = new Set([
  "e", "ou", "mas", "que", "para", "por", "com", "no", "na", "do", "da", "de",
  "and", "or", "but", "to", "with", "of",
  "y", "pero", "con",
]);

function stripNestedImages(value: unknown, depth = 0): unknown {
  if (depth > 8 || value === null || typeof value !== "object") return value;
  if (Array.isArray(value)) return value.map((item) => stripNestedImages(item, depth + 1));
  const out: Record<string, unknown> = {};
  for (const [key, entry] of Object.entries(value as Record<string, unknown>)) {
    if (key === "image") continue;
    out[key] = stripNestedImages(entry, depth + 1);
  }
  return out;
}

function stripResultImage(result: ToolResult): ToolResult {
  const { image: _image, fullFrame: _fullFrame, output, ...rest } = result;
  return { ...rest, output: stripNestedImages(output) as Record<string, unknown> };
}

const words = (text: string): string[] =>
  text
    .normalize("NFD")
    .replace(/\p{M}/gu, "")
    .toLowerCase()
    .match(/[\p{L}\p{N}]+/gu) ?? [];

export const hasTrailingConnector = (text: string): boolean => {
  const last = words(text).at(-1);
  return last !== undefined && TRAILING_CONNECTORS.has(last);
};

/** Full commands in one or two words. They do not wait for the end of the pause. */
const URGENT =
  /^(nao|para|pare|parar|chega|cancela|cancelar|cancele|espera|perai|deixa|stop|wait|cancel|no|sim|pode|confirmo|confirma|yes|si|alto)( (nao|para|pare|cancela|tudo|isso|ai|agora|por favor|sim|pode|now|it))*$/;
export const isUrgent = (text: string) => URGENT.test(words(text).join(" "));

/** The microphone heard our own voice: three words or more, nearly all of them in the order we said them. */
export function isEcho(heard: string, spoken: string): boolean {
  const a = words(heard);
  const b = words(spoken);
  if (a.length < 3) return false;
  let at = 0;
  let found = 0;
  for (const word of a) {
    const next = b.indexOf(word, at);
    if (next < 0 || (next - at > 4 && found > 0)) continue;
    found++;
    at = next + 1;
  }
  return found / a.length >= 0.8;
}

const SAY_AGAIN: Record<string, string> = {
  "pt-BR": "Não consegui ouvir essa. Pode repetir?",
  "en-US": "I missed that. Can you say it again?",
  "es-ES": "No te escuché bien. ¿Puedes repetirlo?",
};

export function createCascadeBrain(options: CascadeOptions): Brain & { commitPtt(): void } {
  const { events, provider, config } = options;
  let responseMode: ResponseMode = config.responseMode ?? "both";
  const endpoint = (options.endpoint?.trim() || config.endpoints[provider]?.trim() || CATALOG[provider].endpoint).replace(/\/+$/, "");
  const llm = createLlm({ provider, model: options.model, endpoint, systemPrompt: options.systemPrompt, tools: options.tools, net: options.net, sleep: options.sleep, chatgptAuth: provider === "openai" && config.openaiAuth === "chatgpt" });
  const stt = createStt({ net: options.net, config, provider, language: options.language, ...(options.sttHints?.length ? { hints: options.sttHints } : {}) });
  const vadThresholdDb = options.vadThresholdDb ?? (config as typeof config & { vadThresholdDb?: number }).vadThresholdDb;

  const history: Msg[] = [];
  let frame: string | null = null;
  let frameFresh = false;
  let running: { cancel(): void } | null = null;
  let pending: { gen: number; calls: ToolCall[]; ids: Set<string> } | null = null;
  let generation = 0;
  let closed = false;
  let transcribing: Promise<void> = Promise.resolve();
  /** Utterances whose words are not known yet. */
  let waiting = 0;
  /** Barge-in stopped an answer: if it was only noise, the answer starts over. */
  let cut = false;
  let misses = 0;
  /** What the voices are saying, to tell our own echo from the user. */
  let spoken = "";
  let spokenUntil = 0;
  let heardFrom = 0;
  let llmStartedAt = 0;
  let llmMetricReported = false;

  /** The command so far, transcribed during a pause that may not be the end. */
  interface Early {
    job: Promise<string>;
    startedAt: number;
    sttMs: number | null;
    text: string;
    /** Set when the answer already started. Nothing of it is seen until the pause becomes the end. */
    turn: Msg | null;
    frame: boolean;
  }
  let early: Early | null = null;
  let held: (() => void)[] | null = null;
  const show = (effect: () => void) => (held ? void held.push(effect) : effect());

  const sentences = createSentences((sentence) => {
    if (config.voiceReplies === "off" || responseMode === "text") return;
    const now = Date.now();
    if (now > spokenUntil) spoken = "";
    spoken += ` ${sentence}`;
    spokenUntil = Math.max(now, spokenUntil) + Math.max(3000, sentence.length * SPOKEN_MS_PER_CHAR);
    events.speak?.(sentence);
  });

  function hush(): void {
    sentences.clear();
    spokenUntil = Math.min(spokenUntil, Date.now());
  }

  function takeFrame(): string | null {
    if (!frame || !frameFresh) return null;
    frameFresh = false;
    return frame;
  }

  /** Stops the answer in progress. True when there was something to stop. */
  function halt(reason: string): boolean {
    let stopped = false;
    if (running) {
      generation++;
      running.cancel();
      running = null;
      hush();
      stopped = true;
    }
    if (pending) {
      generation++;
      // The history must stay valid: every call gets a result, even a cancelled one.
      history.push({ role: "tools", results: pending.calls.map((c) => ({ id: c.id, name: c.name, output: { ok: false, cancelled: true, detail: reason } })), image: null });
      pending = null;
      stopped = true;
    }
    return stopped;
  }

  function runModel(): void {
    if (closed) return;
    trimHistory(history);
    const mine = ++generation;
    llmStartedAt = performance.now();
    llmMetricReported = false;
    let full = "";
    const job = llm.run(history, (delta) => {
      if (mine !== generation || closed) return;
      if (!llmMetricReported) {
        llmMetricReported = true;
        options.onVoiceMetric?.("voice_llm_first_token", performance.now() - llmStartedAt);
      }
      full += delta;
      const soFar = full;
      show(() => {
        events.modelText(soFar, false);
        sentences.push(delta);
      });
    });
    running = job;
    job.done.then(
      (result) => {
        if (mine !== generation || closed) return;
        running = null;
        const seenIds = new Set<string>();
        const uniqueCalls = result.calls.filter((call) => {
          if (!call.id || seenIds.has(call.id)) return false;
          seenIds.add(call.id);
          return true;
        });
        history.push({ role: "assistant", text: result.text, calls: uniqueCalls, raw: result.raw });
        show(() => {
          sentences.flush();
          if (result.text) events.modelText(result.text, true);
          events.usage({
            inputTokens: result.tokens.input,
            outputTokens: result.tokens.output,
            usd: estimateUsd(provider, options.model, result.tokens),
          });
          if (uniqueCalls.length > 0) {
            pending = { gen: mine, calls: uniqueCalls, ids: seenIds };
            events.toolCalls(uniqueCalls);
          } else {
            events.turnEnd();
          }
        });
      },
      (error) => {
        if (error instanceof Cancelled || mine !== generation || closed) return;
        running = null;
        show(() => {
          hush();
          if (error instanceof LlmError) {
            events.failed(error.explained.message, { retryable: error.explained.retryable, fix: error.explained.fix });
          } else {
            events.failed(`Erro inesperado: ${error instanceof Error ? error.message : String(error)}`, { retryable: true, fix: "retry" });
          }
        });
      },
    );
  }

  /** The pause was not the end: forget the answer that started ahead of time. */
  function forgetEarly(): void {
    const turn = early?.turn;
    if (early && turn) {
      generation++;
      running?.cancel();
      running = null;
      held = null;
      const at = history.lastIndexOf(turn);
      if (at >= 0) history.splice(at);
      if (early.frame) frameFresh = true;
    }
    early = null;
  }

  function begin(text: string): { turn: Msg; frame: boolean } {
    const image = takeFrame();
    const turn: Msg = { role: "user", text, image };
    history.push(turn);
    runModel();
    return { turn, frame: image !== null };
  }

  function startTurn(text: string): void {
    forgetEarly();
    cut = false;
    const calls = pending?.calls ?? null;
    const answering = running !== null;
    const speakingNow = Date.now() < spokenUntil;
    const stopped = halt("O usuário falou de novo antes de isto terminar.");
    if (speakingNow) hush();
    if (stopped || speakingNow) {
      if (calls) events.toolCancelled(calls.map((c) => c.id));
      if (answering || calls || speakingNow) events.interrupted();
    }
    begin(text);
  }

  /** What to do with the words of a finished utterance. */
  function heard(text: string, pcm: Int16Array, from: number, sttStartedAt: number, measuredMs?: number | null): void {
    options.onVoiceMetric?.("voice_stt_final", measuredMs ?? performance.now() - sttStartedAt);
    const echo = from < spokenUntil && isEcho(text, spoken);
    if (text && !echo) {
      misses = 0;
      vad.accepted();
      events.userText(text, true);
      if (options.onLocalReflex?.(text)) {
        forgetEarly();
        cut = false;
        events.turnEnd();
        return;
      }
      startTurn(text);
      return;
    }
    if (!text) vad.rejected(pcm);
    nothingSaid(false);
  }

  /** Noise or a lost transcription: go on with what was happening. */
  function nothingSaid(emitTurnEnd = true): void {
    if (running || pending) return;
    const last = history.at(-1);
    if (cut && last && last.role !== "assistant") {
      cut = false;
      runModel();
    } else if (emitTurnEnd) events.turnEnd();
  }

  const vad = createVad(
    {
      speaking(on) {
        if (closed) return;
        vad.setSilenceMs(END_MS);
        if (on) heardFrom = Date.now();
        events.userSpeaking(on);
        // Barge-in: stop talking the moment the user really speaks, even if the model
        // already finished streaming text while neural audio is still playing.
        if (on && (running || Date.now() < spokenUntil)) {
          if (running) {
            generation++;
            running.cancel();
            running = null;
            cut = true;
          }
          hush();
          events.interrupted();
        }
      },
      pause(pcm) {
        if (closed) return;
        const startedAt = performance.now();
        const mine: Early = { job: stt.transcribe(pcm), startedAt, sttMs: null, text: "", turn: null, frame: false };
        early = mine;
        mine.job.then(
          (text) => {
            mine.sttMs = performance.now() - startedAt;
            if (closed || early !== mine || !text) return;
            mine.text = text;
            if (isUrgent(text)) {
              vad.end();
              return;
            }
            if (hasTrailingConnector(text)) {
              vad.setSilenceMs(EXTENDED_END_MS);
              return;
            }
            vad.setSilenceMs(END_MS);
            if (!waiting && !running && !pending && !(heardFrom < spokenUntil && isEcho(text, spoken))) {
              held = [];
              Object.assign(mine, begin(text));
            }
          },
          () => {
            mine.sttMs = performance.now() - startedAt;
          }, // utterance() reports it, or asks again.
        );
      },
      resume() {
        vad.setSilenceMs(END_MS);
        forgetEarly();
      },
      utterance(pcm) {
        vad.setSilenceMs(END_MS);
        const mine = early;
        const from = heardFrom;
        const deliveredAt = performance.now();
        if (mine?.turn) {
          const sttMs = mine.sttMs ?? Math.max(0, performance.now() - mine.startedAt);
          options.onVoiceMetric?.("voice_stt_final", sttMs);
          if (options.onLocalReflex?.(mine.text)) {
            forgetEarly();
            misses = 0;
            cut = false;
            vad.accepted();
            events.userText(mine.text, true);
            events.turnEnd();
            return;
          }
          // The answer is on its way or ready: let it out.
          const effects = held ?? [];
          early = null;
          held = null;
          misses = 0;
          cut = false;
          vad.accepted();
          events.userText(mine.text, true);
          for (const effect of effects) if (!closed) effect();
          return;
        }
        early = null;
        waiting++;
        transcribing = transcribing.then(async () => {
          const sttStartedAt = mine?.startedAt ?? deliveredAt;
          try {
            if (closed) return;
            const text = await (mine?.job ?? stt.transcribe(pcm));
            if (!closed) heard(text, pcm, from, sttStartedAt, mine?.sttMs);
          } catch (error) {
            if (closed) return;
            const known = error instanceof SttError ? error : null;
            // One lost sentence is not worth ending the session. Two in a row are.
            if ((known?.retryable ?? true) && ++misses < 2) {
              const text = SAY_AGAIN[options.language] ?? SAY_AGAIN["pt-BR"]!;
              events.modelText(text, true);
              sentences.push(text);
              sentences.flush();
              cut = false;
              nothingSaid();
            } else if (known) events.failed(known.message, { retryable: known.retryable, fix: known.fix });
            else events.failed(`A transcrição falhou: ${error instanceof Error ? error.message : String(error)}`, { retryable: true, fix: "retry" });
          } finally {
            waiting--;
          }
        });
      },
    },
    {
      pauseMs: PAUSE_MS,
      silenceMs: END_MS,
      ...(typeof vadThresholdDb === "number" && Number.isFinite(vadThresholdDb) ? { vadThresholdDb } : {}),
    },
  );

  return {
    inputRate: 16000,
    async connect(): Promise<void> {
      if (!endpoint) {
        events.failed("Informe o endereço do servidor em Configurações, por exemplo http://127.0.0.1:1234/v1.", { retryable: false, fix: "settings" });
        return;
      }
      if (!options.model) {
        events.failed("Escolha um modelo em Configurações.", { retryable: false, fix: "settings" });
        return;
      }
      events.ready();
    },
    sendAudio(pcm: Int16Array): void {
      if (!closed) vad.push(pcm);
    },
    sendFrame(jpeg: string): void {
      frame = jpeg;
      frameFresh = true;
    },
    sendText(text: string): void {
      const clean = text.trim();
      if (closed || !clean) return;
      events.userText(clean, true);
      if (options.onLocalReflex?.(clean)) {
        forgetEarly();
        cut = false;
        events.turnEnd();
        return;
      }
      startTurn(clean);
    },
    sendToolResults(results: ToolResult[]): void {
      // Only accept results matching the exact active generation and complete pending ID set.
      if (closed || !pending) return;
      const active = pending;
      if (active.gen !== generation) return;
      if (results.length !== active.ids.size) return;
      const byId = new Map<string, ToolResult>();
      for (const result of results) {
        if (!active.ids.has(result.id) || byId.has(result.id)) return;
        byId.set(result.id, result);
      }
      if (byId.size !== active.ids.size) return;
      const ordered = active.calls.map((c) => stripResultImage(byId.get(c.id)!));
      pending = null;
      history.push({ role: "tools", results: ordered, image: takeFrame() });
      runModel();
    },
    commitPtt(): void {
      if (!closed) vad.end();
    },
    interrupt(): void {
      forgetEarly();
      halt("Interrompido pelo usuário.");
    },
    setResponseMode(mode: ResponseMode): void {
      responseMode = mode;
      if (mode === "text") {
        hush();
        spoken = "";
        spokenUntil = 0;
      }
    },
    close(): void {
      forgetEarly();
      halt("Sessão encerrada.");
      closed = true;
      vad.reset();
    },
  };
}
