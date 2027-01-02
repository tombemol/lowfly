// The brain for every model without a realtime speech socket:
// local VAD -> speech to text -> chat model with tools and screenshots -> sentences for the Windows voices.
import type { Brain, BrainOptions, ProviderId, ResponseMode, ToolCall, ToolResult } from "../../shared/types.ts";
import { CATALOG, estimateUsd } from "../../providers/catalog.ts";
import { matchLocalCommand } from "../reflex.ts";
import { Cancelled, compactHistory, createLlm, LlmError, smallContext, type Msg } from "./llm.ts";
import { createHistoryArchive } from "./history-archive.ts";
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

/** Quiet this long may be the end of a command: the transcription starts. */
const PAUSE_MS = 200;
/** Quiet this long probably is: the answer starts too, unseen. */
const ANSWER_MS = 340;
/** Quiet this long is the end... */
const END_MS = 520;
/** ...or this long, when the words or the classifier say that the sentence goes on. */
const EXTENDED_END_MS = 1150;
/** The optional end-of-utterance classifier calls short sentences finished too easily: below 700 ms of speech (plus the lead-in and the pause) the silence decides. */
const EOU_MIN_SAMPLES = 16 * (700 + 420 + PAUSE_MS);
/** Cuts 3% of unfinished sentences. At 0.72 it was 40%. */
const EOU_SURE = 0.9;
/** Windows voices at our rate, a little faster than real so a reply is never taken for an echo. */
const SPOKEN_MS_PER_CHAR = 52;

const TRAILING_CONNECTORS = new Set([
  "e", "ou", "mas", "que", "para", "pra", "pro", "por", "pelo", "pela", "com", "de", "em",
  "o", "a", "os", "as", "à", "às", "no", "na", "nos", "nas", "do", "da", "dos", "das", "ao", "aos", "num", "numa",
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

/** The last word as it was written: "o que é", "Ctrl+A", "coluna A" and "youtube.com" are complete. */
export const hasTrailingConnector = (text: string): boolean => {
  const last = /(^|\s)(\p{L}+)[^\p{L}\p{N}]*$/u.exec(text.trim().normalize("NFC"));
  return !!last && TRAILING_CONNECTORS.has(last.index === 0 ? last[2]!.toLowerCase() : last[2]!);
};

/** Full commands in one or two words. They do not wait for the end of the pause. */
const URGENT =
  /^(nao|para|pare|parar|chega|cancela|cancelar|cancele|espera|perai|deixa|stop|wait|cancel|no|sim|pode|confirmo|confirma|yes|si|alto)( (nao|para|pare|cancela|tudo|isso|ai|agora|por favor|sim|pode|now|it))*$/;
export const isUrgent = (text: string) => URGENT.test(words(text).join(" "));

/** Our voice stops as soon as sound comes in. With the lead-in and the tail, what lasts longer than this is the user. */
const ECHO_SAMPLES = 16 * 1300;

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
  const archive = createHistoryArchive();
  let frame: string | null = null;
  let frameFresh = false;
  let running: { cancel(): void } | null = null;
  let pending: { gen: number; calls: ToolCall[]; ids: Set<string>; stop?: string } | null = null;
  let generation = 0;
  let closed = false;
  let transcribing: Promise<void> = Promise.resolve();
  /** Utterances whose words are not known yet. */
  let waiting = 0;
  /** The user talked over an answer, or over the step that comes next: if it was only noise, it starts over. */
  let cut = false;
  let misses = 0;
  /** What the voices are saying, to tell our own echo from the user. */
  let spoken = "";
  let spokenUntil = 0;
  let heardFrom = 0;
  let llmStartedAt = 0;
  let llmMetricReported = false;
  let warmedAt = -Infinity;

  /** The command so far, transcribed during a pause that may not be the end. */
  interface Early {
    job: Promise<string>;
    samples: number;
    startedAt: number;
    sttMs: number | null;
    text: string;
    /** Set when the answer already started. Nothing of it is seen until the pause becomes the end. */
    turn: Msg | null;
    frame: boolean;
    /** Quiet for long enough to start the answer. */
    due: boolean;
    /** The sentence goes on, or is surely over. */
    open: boolean;
    sure: boolean;
    eouMs?: number;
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

  const isOurVoice = (text: string, samples: number, from: number) => samples < ECHO_SAMPLES && from <= spokenUntil && isEcho(text, spoken);

  /** Idle connections close after 90 s and take up to 0.4 s to open again; Ollama drops an idle model after 5 minutes. Both can happen while the user still speaks. */
  function warmUp(): void {
    if (Date.now() - warmedAt < 60_000) return;
    warmedAt = Date.now();
    void Promise.allSettled([llm.warmUp(), stt.warmUp()]);
  }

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

  /** With push to talk the key ends the command. A pause only starts the answer ahead of time. */
  function endAfter(silenceMs: number): void {
    vad.setSilenceMs(config.captureMode === "ptt" ? Infinity : silenceMs);
  }

  function expectMore(mine: Early): void {
    mine.open = true;
    endAfter(EXTENDED_END_MS);
  }

  /** Something new is known about the pause: end it, or start the answer ahead of time. */
  function weigh(mine: Early): void {
    if (closed || early !== mine || !mine.text || mine.open) return;
    if (mine.sure) return vad.end();
    if (!mine.due || mine.turn || waiting || running || pending || isOurVoice(mine.text, mine.samples, heardFrom)) return;
    if (options.canLocalReflex?.(mine.text)) return;
    held = [];
    Object.assign(mine, begin(mine.text));
  }

  function discardSpeculation(mine: Early): void {
    if (!mine.turn) return;
    generation++;
    running?.cancel();
    running = null;
    held = null;
    const at = history.lastIndexOf(mine.turn);
    if (at >= 0) history.splice(at);
    if (mine.frame) frameFresh = true;
    mine.turn = null;
    mine.frame = false;
  }

  function runModel(): void {
    if (closed) return;
    compactHistory(history, archive, smallContext(provider));
    const last = history.at(-1);
    const retry = last?.role === "tools" && last.results.some(({ output }) => {
      // A stale call was never tried: another one in the same answer had already changed the screen.
      if (output.ok === false) return output.reason_code !== "observation_stale";
      const verification = output.verification as { postcondition?: string; visibleEffect?: string } | undefined;
      return verification?.visibleEffect === "unchanged" && verification.postcondition !== "met";
    });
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
    }, { mode: retry ? "reflect" : "fast" });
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
    if (early) discardSpeculation(early);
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
    // A hidden answer gives way. The transcription of the words after this text goes on.
    if (early) discardSpeculation(early);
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
    if (text && !isOurVoice(text, pcm.length, from)) {
      misses = 0;
      vad.accepted();
      events.userText(text, true);
      if (options.onLocalReflex?.(text)) doneLocally(text);
      else startTurn(text);
      return;
    }
    if (!text) vad.rejected(pcm);
    nothingSaid(false);
  }

  /** The session did it without the model. What the words cut goes on after it, unless they were "para". */
  function doneLocally(text: string): void {
    const last = history.at(-1);
    if (matchLocalCommand(text, config)?.kind === "cancel") {
      cut = false;
      if (pending) pending.stop = text;
      else {
        if (last && last.role !== "assistant") halt("Interrompido pelo usuário.");
        // Without these words the next request would bring the stopped one back.
        history.push({ role: "user", text, image: null });
      }
    }
    if (cut && last && last.role !== "assistant") return nothingSaid();
    cut = false;
    events.turnEnd();
  }

  /** Noise or a lost transcription: go on with what was happening. */
  function nothingSaid(emitTurnEnd = true): void {
    if (running || pending || vad.speaking) return;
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
        if (on) {
          heardFrom = Date.now();
          warmUp();
          options.onSpeechOnset?.();
        }
        endAfter(END_MS);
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
        const mine: Early = { job: stt.transcribe(pcm), samples: pcm.length, startedAt: performance.now(), sttMs: null, text: "", turn: null, frame: false, due: false, open: false, sure: false };
        early = mine;
        mine.job.then(
          (text) => {
            mine.sttMs = performance.now() - mine.startedAt;
            if (closed || early !== mine) return;
            mine.text = text;
            if (isUrgent(text)) vad.end();
            else if (hasTrailingConnector(text)) expectMore(mine);
            else weigh(mine);
          },
          () => {}, // utterance() reports it, or asks again.
        );
        options.eouClassifier?.(pcm).then(
          (result) => {
            if (closed || early !== mine || !result) return;
            mine.eouMs = result.ms;
            if (result.probability < 0.35) expectMore(mine);
            else mine.sure = result.probability >= EOU_SURE && pcm.length >= EOU_MIN_SAMPLES;
            weigh(mine);
          },
          () => {}, // The silence decides.
        );
      },
      resume() {
        endAfter(END_MS);
        forgetEarly();
        options.onSpeechOnset?.();
      },
      utterance(pcm, silenceMs = 0) {
        endAfter(END_MS);
        const mine = early;
        const from = heardFrom;
        const deliveredAt = performance.now();
        options.onEouCommitted?.(silenceMs, mine?.eouMs);
        if (mine?.turn) {
          const sttMs = mine.sttMs ?? Math.max(0, performance.now() - mine.startedAt);
          options.onVoiceMetric?.("voice_stt_final", sttMs);
          events.userText(mine.text, true);
          if (closed || early !== mine) return;
          if (options.onLocalReflex?.(mine.text)) {
            forgetEarly();
            misses = 0;
            vad.accepted();
            doneLocally(mine.text);
            return;
          }
          // The answer is on its way or ready: let it out.
          const effects = held ?? [];
          early = null;
          held = null;
          misses = 0;
          cut = false;
          vad.accepted();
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
    recallSessionHistory(query) {
      return closed ? [] : archive.recall(query.slice(0, 200), 5);
    },
    async connect(): Promise<void> {
      if (!endpoint) {
        events.failed("Informe o endereço do servidor em Configurações, por exemplo http://127.0.0.1:1234/v1.", { retryable: false, fix: "settings" });
        return;
      }
      if (!options.model) {
        events.failed("Escolha um modelo em Configurações.", { retryable: false, fix: "settings" });
        return;
      }
      warmUp();
      events.ready();
    },
    sendAudio(pcm: Int16Array): void {
      if (closed) return;
      vad.push(pcm);
      if (early && !early.due && vad.quietMs >= ANSWER_MS) {
        early.due = true;
        weigh(early);
      }
    },
    sendFrame(jpeg: string): void {
      frame = jpeg;
      frameFresh = true;
    },
    sendText(text: string): void {
      // The session wrote this text and already tried it as a local command: trying again here would loop on a failure.
      const clean = text.trim();
      if (!closed && clean) startTurn(clean);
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
      if (active.stop) history.push({ role: "user", text: active.stop, image: null });
      // The user is talking over the task: their words decide the next step.
      if (vad.speaking || waiting) cut = true;
      else runModel();
    },
    commitPtt(): void {
      if (!closed) vad.end();
    },
    interrupt(): void {
      forgetEarly();
      const calls = pending?.calls;
      const stopped = halt("Interrompido pelo usuário.");
      if (calls) events.toolCancelled(calls.map((call) => call.id));
      hush();
      events.interrupted();
      cut = false;
      if (stopped) runModel();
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
      history.length = 0;
      archive.clear();
      frame = null;
    },
  };
}
