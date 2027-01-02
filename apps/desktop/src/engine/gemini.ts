// Gemini Live over BidiGenerateContent (works with every Live model on a plain API key).
import type { Brain, BrainEvents, BrainOptions, SocketHandle, ToolResult, WsEvent } from "../shared/types.ts";
import { activeModel } from "../providers/catalog.ts";
import { createVad } from "./cascade/vad.ts";
import { base64ToPcm, level, pcmToBase64, VoiceGate } from "./pcm.ts";

const PATH = "/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent";
const MAX_RECONNECTS = 7;
/** Safety valve for extreme sessions if server-side context compression does not keep up. */
const FRESH_TOKENS = 56000;
const IDLE_MS = 2500;
/** Audio kept while a connection is replaced. */
const KEEP_AUDIO_MS = 8000;
/** Give an interrupted desktop action time to report back before asking Gemini to continue. */
const ACTION_HANDOFF_WAIT_MS = 4500;
/** Silence after which the server ends the user's turn. */
const SILENCE_MS = 500;

type Json = Record<string, unknown>;
type EventsExt = BrainEvents & { reconnecting?: () => void; resumed?: () => void };
type StepStatus = "requested" | "verified" | "failed" | "cancelled";
interface HistoryStep {
  label: string;
  status: StepStatus;
}
const record = (value: unknown): Json =>
  value !== null && typeof value === "object" && !Array.isArray(value) ? (value as Json) : {};
const strictArgs = (value: unknown): Json | null => {
  if (value === undefined) return {};
  return value !== null && typeof value === "object" && !Array.isArray(value) ? (value as Json) : null;
};
const list = (value: unknown): Json[] => (Array.isArray(value) ? value.map(record) : []);
const text = (value: unknown): string => (typeof value === "string" ? value : "");
const count = (value: unknown): number => (typeof value === "number" && Number.isFinite(value) ? value : 0);

export function geminiSetup(options: BrainOptions, handle: string | null, recap = ""): Json {
  const model = options.model.replace(/^models\//, "");
  // 3.8 Live rejects thinkingConfig; the others think at "minimal" for the fastest first action.
  const thinks = !/^gemini-3\.\d+-live$/.test(model);
  return {
    setup: {
      model: `models/${model}`,
      generationConfig: {
        responseModalities: ["AUDIO"],
        mediaResolution: "MEDIA_RESOLUTION_MEDIUM",
        speechConfig: {
          languageCode: options.language,
          ...(options.voice ? { voiceConfig: { prebuiltVoiceConfig: { voiceName: options.voice } } } : {}),
        },
        ...(thinks ? { thinkingConfig: { thinkingLevel: "MINIMAL" } } : {}),
      },
      systemInstruction: { parts: [{ text: recap ? `${options.systemPrompt}\n\n${recap}` : options.systemPrompt }] },
      tools: [
        {
          // Blocking: the model waits for the result and the new screen before it goes on.
          functionDeclarations: options.tools.map((tool) => ({ ...tool, behavior: "BLOCKING" })),
        },
      ],
      realtimeInputConfig: {
        automaticActivityDetection: { prefixPaddingMs: 200, silenceDurationMs: SILENCE_MS },
        activityHandling: "START_OF_ACTIVITY_INTERRUPTS",
      },
      inputAudioTranscription: { languageCodes: [options.language] },
      outputAudioTranscription: {},
      sessionResumption: handle ? { handle } : {},
      contextWindowCompression: { triggerTokens: "48000", slidingWindow: { targetTokens: "24000" } },
    },
  };
}

/** Friendly pt-BR text for the ways a Gemini session ends. */
export function geminiFailure(detail: string, status?: number | null): Parameters<BrainEvents["failed"]> {
  const all = detail.toLowerCase();
  if (detail.includes("Falta a chave")) return [detail, { retryable: false, fix: "settings" }];
  if (status === 401 || status === 403 || /api key|api_key|unauthenticated|permission|credential/.test(all))
    return ["O Google recusou a chave de API. Confira a chave nas configurações.", { retryable: false, fix: "settings" }];
  if (status === 429 || /quota|resource_exhausted|rate limit|billing|credit/.test(all))
    return [
      "A cota da sua chave do Gemini acabou por agora. Espere um pouco, troque de modelo ou use outra chave.",
      { retryable: false, fix: "settings" },
    ];
  if (status === 404 || /not found|not supported|is not available|unsupported model/.test(all))
    return ["Esse modelo do Gemini não está disponível para a sua chave. Escolha outro.", { retryable: false, fix: "settings" }];
  if (/inactivity/.test(all)) return ["A sessão fechou por falta de uso.", { retryable: true, fix: "retry" }];
  return [`A conexão com o Gemini caiu${detail ? `: ${detail.slice(0, 160)}` : ""}.`, { retryable: true, fix: "retry" }];
}

export function createGeminiBrain(options: BrainOptions): Brain {
  const { events, net } = options;
  const eventsExt = events as EventsExt;
  const base = (options.endpoint || "https://generativelanguage.googleapis.com").replace(/^http/, "ws").replace(/\/+$/, "");
  const url = `${base}${PATH}?key={{key:gemini}}`;

  let socket: SocketHandle | null = null;
  let ready = false;
  let closed = false;
  let handle: string | null = null;
  let reconnects = 0;
  let reconnecting = false;
  let generation = 0;
  let lastFrame: string | null = null;
  let userText = "";
  let modelText = "";
  let userDone = true;
  let modelDone = true;
  let userInterrupted = false;
  /** The server announced that it will close this socket. */
  let leaving = false;
  /** The first session is up: from here on a lost connection is repaired in silence. */
  let begun = false;
  /** The current WebSocket's lifetime, separate from when setup finished. */
  let connectedAt = 0;
  /** Tokens of one model call, estimated from the last turn. */
  let context = 0;
  let rounds = 1;
  /** A request is being worked on. */
  let busy = false;
  let lastEvent = 0;
  let lastLoud = 0;
  let noise = 0.1;
  let idleTimer: ReturnType<typeof setInterval> | null = null;
  /** Told to a session that starts without the history of the previous one. */
  let recap = "";
  const history: { user: string; did: HistoryStep[]; said: string; sent: boolean }[] = [];
  const calls = new Map<string, HistoryStep>();
  const gate = new VoiceGate();
  /** Sound the server has not reacted to yet; a new connection gets it again. */
  let unheard: Int16Array[] = [];
  const outbox: string[] = [];
  /** Calls the server still waits for. Results for anything else are dropped. */
  const open = new Set<string>();
  /** When the model's voice stops coming out of the speakers. */
  let voiceUntil = 0;
  /** What is being said may be the model's echo, or the model already answered it. */
  let notOurs = false;
  /** Audio for a genuine utterance remains replayable until Gemini acknowledges it. */
  let pendingUserAudio = false;
  /** PTT boundaries sent without a server acknowledgement must accompany replayed audio. */
  let pendingAudioEnds = 0;
  let forcePttEou = false;
  /** null until the detector hears this user: before that its silence means nothing. */
  let talking: boolean | null = null;
  let closing: ReturnType<typeof setTimeout> | undefined;
  let handoffTimer: ReturnType<typeof setTimeout> | null = null;
  let pendingHandoffTask: (typeof history)[number] | null = null;
  let pendingHandoffBody: string | null = null;
  let pendingHandoffSent = false;
  /** The server closes a transcript only when the model reacts. When it stays silent, the user's own silence does. */
  const closeSoon = () => {
    clearTimeout(closing);
    if (talking === false) closing = setTimeout(() => finishUser(), 700);
  };
  /** The server never says when the user stopped talking, so the end of speech is measured here. */
  const vad = createVad(
    {
      speaking(on) {
        if (on) {
          notOurs = Date.now() < voiceUntil;
          if (!notOurs) pendingUserAudio = true;
        }
        talking = on;
        closeSoon();
      },
      utterance(_pcm, silenceMs = 0) {
        const pttEnded = forcePttEou;
        forcePttEou = false;
        // Without that silence it was only cut for its length.
        if (!notOurs && (pttEnded || silenceMs >= SILENCE_MS)) options.onEouCommitted?.(silenceMs);
      },
    },
    { silenceMs: SILENCE_MS },
  );

  const push = (message: Json): boolean => {
    const body = JSON.stringify(message);
    if (ready && socket) {
      socket.send(body);
      return true;
    }
    if (outbox.length < 200) {
      outbox.push(body);
      return true;
    }
    return false;
  };

  const remember = (user: string, sent = true) => {
    history.push({ user, did: [], said: "", sent });
    if (history.length > 8) {
      const removed = history.shift();
      if (removed) {
        for (const [id, step] of calls) {
          if (removed.did.includes(step)) calls.delete(id);
        }
      }
    }
  };

  const sendPcm = (pcm: Int16Array) =>
    push({ realtimeInput: { audio: { data: pcmToBase64(pcm), mimeType: "audio/pcm;rate=16000" } } });

  const finishUser = () => {
    if (!userDone) {
      userDone = true;
      notOurs = true;
      const value = userText.trim();
      userText = "";
      if (value) remember(value);
      events.userText(value, true);
    }
  };
  const finishModel = () => {
    if (!modelDone) {
      modelDone = true;
      const entry = history.at(-1);
      if (entry) entry.said = modelText.trim();
      events.modelText(modelText.trim(), true);
    }
  };

  function cancelDeferredHandoff() {
    if (handoffTimer) clearTimeout(handoffTimer);
    handoffTimer = null;
    if (pendingHandoffBody) {
      const index = outbox.indexOf(pendingHandoffBody);
      if (index >= 0) outbox.splice(index, 1);
    }
    pendingHandoffTask = null;
    pendingHandoffBody = null;
    pendingHandoffSent = false;
  }

  function queueHandoff(task: (typeof history)[number], pending = false): boolean {
    const recent = task.did.slice(-8);
    const verified = recent.filter((step) => step.status === "verified").map((step) => step.label);
    const unfinished = recent
      .filter((step) => step.status !== "verified")
      .map((step) => `${step.label} (${step.status === "requested" ? "interrupted/unverified" : step.status})`);
    const steps =
      (verified.length ? ` Verified steps already completed: ${verified.join("; ")}.` : "") +
      (unfinished.length ? ` Unverified/failed/cancelled steps (do NOT assume done): ${unfinished.join("; ")}.` : "");
    const body = JSON.stringify({
      realtimeInput: {
        text: `[LowFly app] The connection dropped for a moment. The last request was: "${task.user.slice(0, 400)}".${steps} Look at the newest screen and do only what is still missing. If nothing is missing, stay silent. Do not mention the connection.`,
      },
    });
    if (ready && socket) {
      socket.send(body);
      busy = begun;
      if (pending && task === pendingHandoffTask) pendingHandoffSent = true;
      return true;
    }
    if (outbox.length >= 200) return false;
    outbox.unshift(body);
    busy = begun;
    if (pending && task === pendingHandoffTask) pendingHandoffBody = body;
    return true;
  }

  function deferHandoff(task: (typeof history)[number]) {
    cancelDeferredHandoff();
    pendingHandoffTask = task;
    handoffTimer = setTimeout(() => {
      handoffTimer = null;
      if (pendingHandoffTask === task) queueHandoff(task, true);
    }, ACTION_HANDOFF_WAIT_MS);
  }

  function onServer(message: Json) {
    if ("setupComplete" in message) {
      const wasReconnecting = reconnecting;
      ready = true;
      begun = true;
      reconnecting = false;
      lastEvent = Date.now();
      if (lastFrame) push({ realtimeInput: { video: { data: lastFrame, mimeType: "image/jpeg" } } });
      const hadQueued = history.some((entry) => !entry.sent);
      for (const body of outbox.splice(0)) {
        socket?.send(body);
        if (body === pendingHandoffBody) {
          pendingHandoffBody = null;
          pendingHandoffSent = true;
        }
      }
      for (const entry of history) entry.sent = true;
      if (hadQueued) busy = true;
      for (const pcm of unheard) sendPcm(pcm);
      for (let end = pendingAudioEnds; end > 0; end -= 1) push({ realtimeInput: { audioStreamEnd: true } });
      idleTimer ??= setInterval(whenIdle, 500);
      events.ready();
      if (wasReconnecting) eventsExt.resumed?.();
    }

    const update = record(message.sessionResumptionUpdate);
    if ("sessionResumptionUpdate" in message) {
      const nextHandle = text(update.newHandle);
      handle = update.resumable === false ? null : nextHandle || null;
    }

    if ("serverContent" in message) {
      lastEvent = Date.now();
      const content = record(message.serverContent);
      const heard = text(record(content.inputTranscription).text);
      if (heard) {
        busy = true;
        unheard = [];
        pendingUserAudio = false;
        pendingAudioEnds = 0;
        gate.heard();
        if (userDone) {
          userDone = false;
          userText = "";
        }
        userText += heard;
        events.userText(userText.trim(), false);
        closeSoon();
      }
      if (content.interrupted) {
        userInterrupted = true;
        notOurs = false;
        voiceUntil = 0;
        if (vad.speaking) pendingUserAudio = true;
        events.interrupted();
        finishModel();
      }
      for (const part of list(record(content.modelTurn).parts)) {
        const data = text(record(part.inlineData).data);
        // A turn may open with a few zero bytes: not sound yet.
        if (data.length > 8) {
          busy = true;
          finishUser();
          const pcm = base64ToPcm(data);
          voiceUntil = Math.max(Date.now(), voiceUntil) + pcm.length / 24;
          events.audio(pcm);
        }
      }
      const said = text(record(content.outputTranscription).text);
      if (said) {
        finishUser();
        if (modelDone) {
          modelDone = false;
          modelText = "";
        }
        modelText += said;
        events.modelText(modelText.trim(), false);
      }
      if (content.turnComplete) {
        // The end of a turn the user cut. What they are saying now goes on.
        if (!userInterrupted) finishUser();
        else if (!userDone) userText += " ";
        userInterrupted = false;
        pendingAudioEnds = 0;
        pendingUserAudio = false;
        finishModel();
        busy = open.size > 0;
        events.turnEnd();
        if (leaving && !busy) renew(handle, "go_away");
      }
      cancelled(record(content.toolCallCancellation));
    }

    if ("toolCall" in message) {
      finishUser();
      busy = true;
      rounds += 1;
      unheard = [];
      pendingUserAudio = false;
      pendingAudioEnds = 0;
      lastEvent = Date.now();
      const rawCalls = list(record(message.toolCall).functionCalls);
      const asked: { id: string; name: string; args: Json }[] = [];
      const rejected: { id: string; name: string }[] = [];
      for (let index = 0; index < rawCalls.length; index += 1) {
        const call = rawCalls[index]!;
        const id = text(call.id) || `call-${Date.now()}-${index}`;
        const fnName = text(call.name);
        const args = strictArgs(call.args);
        if (!fnName || args === null) {
          rejected.push({ id, name: fnName });
          continue;
        }
        asked.push({ id, name: fnName, args });
      }
      if (rejected.length) {
        push({
          toolResponse: {
            functionResponses: rejected.map(({ id, name: fnName }) => ({
              id,
              name: fnName,
              response: {
                ok: false,
                reason_code: "malformed_arguments",
                detail: "Malformed tool call arguments: expected a valid JSON object.",
              },
            })),
          },
        });
      }
      for (const call of asked) {
        open.add(call.id);
        const entry = history.at(-1);
        if (!entry) continue;
        const step: HistoryStep = {
          label: `${call.name} ${JSON.stringify(call.args).slice(0, 90)}`,
          status: "requested",
        };
        entry.did.push(step);
        calls.set(call.id, step);
      }
      if (asked.length) events.toolCalls(asked);
    }
    cancelled(record(message.toolCallCancellation));

    if ("usageMetadata" in message) usage(record(message.usageMetadata));
    if ("goAway" in message && !leaving) {
      // The server gives notice some seconds before it closes: finish the sentence or the action first.
      leaving = true;
      const left = Number.parseFloat(text(record(message.goAway).timeLeft)) || 7;
      const mine = generation;
      if (!busy) renew(handle, "go_away");
      else
        setTimeout(
          () => leaving && !closed && mine === generation && reconnect("go_away"),
          Math.max(1000, left * 1000 - 3000),
        );
    }
  }

  /** What a session without history has to know. */
  function recall(): string {
    const lines = history.filter((entry) => entry.sent).slice(-6).map(({ user, did, said }) => {
      const recent = did.slice(-6);
      const verified = recent.filter((step) => step.status === "verified").map((step) => step.label).join("; ");
      const unverified = recent
        .filter((step) => step.status !== "verified")
        .map((step) => `${step.label} (${step.status === "requested" ? "interrupted/unverified" : step.status})`)
        .join("; ");
      return `- User: "${user.slice(0, 200)}"${verified ? `. Verified actions: ${verified}` : ""}${unverified ? `. Not verified/incomplete: ${unverified}` : ""}${said ? `. You said: "${said.slice(0, 160)}"` : ""}`;
    });
    if (!lines.length) return "";
    return `# Earlier in this conversation\nOnly verified actions completed; never assume interrupted, cancelled, or failed actions happened. Use this only to understand words like "again", "the other one" or "that".\n${lines.join("\n")}`;
  }

  /** Nobody is talking and nothing runs: the moment to swap a heavy session for a light one. */
  function whenIdle() {
    const now = Date.now();
    // Talk that was not for the app may end without any answer.
    if (busy && !open.size && now - lastEvent > 15000) {
      busy = false;
      finishUser();
      finishModel();
    }
    if (!ready || busy || open.size || !userDone || !modelDone || context < FRESH_TOKENS) return;
    if (now - lastEvent < IDLE_MS) return;
    // In a loud room the pause never comes; at twice the safety threshold any quiet moment will do.
    if (now - lastLoud < 1200 && context < FRESH_TOKENS * 2) return;
    renew(null, "planned_renewal");
  }

  /** A planned new connection; starting fresh replaces the old context with a short recap. */
  function renew(resume: string | null, reason: "planned_renewal" | "go_away" = "planned_renewal") {
    handle = resume;
    if (!resume) recap = recall();
    reconnects = 0;
    reconnect(reason);
  }

  function cancelled(value: Json) {
    const ids = Array.isArray(value.ids) ? value.ids.map(String) : [];
    if (!ids.length) return;
    for (const id of ids) {
      open.delete(id);
      const step = calls.get(id);
      if (step && step.status === "requested") step.status = "cancelled";
      calls.delete(id);
    }
    events.toolCancelled(ids);
  }

  function usage(meta: Json) {
    const price = activeModel(options.config).price;
    const inputTokens = count(meta.promptTokenCount) + count(meta.toolUsePromptTokenCount);
    const outputTokens = count(meta.responseTokenCount) + count(meta.thoughtsTokenCount);
    if (count(meta.promptTokenCount)) context = count(meta.promptTokenCount) / rounds;
    rounds = 1;
    let usd: number | null = null;
    if (price) {
      const by = (value: unknown, modality: string) =>
        list(value)
          .filter((item) => text(item.modality).toUpperCase() === modality)
          .reduce((sum, item) => sum + count(item.tokenCount), 0);
      const audioIn = by(meta.promptTokensDetails, "AUDIO");
      const imageIn = by(meta.promptTokensDetails, "IMAGE") + by(meta.promptTokensDetails, "VIDEO");
      const textIn = Math.max(0, inputTokens - audioIn - imageIn);
      const audioOut = by(meta.responseTokensDetails, "AUDIO");
      let inputCost =
        audioIn * (price.audioIn ?? price.textIn ?? 0) +
        imageIn * (price.imageIn ?? price.textIn ?? 0) +
        textIn * (price.textIn ?? 0);
      if (price.cachedIn !== undefined) {
        const cachedAudioRaw = by(meta.cacheTokensDetails, "AUDIO");
        const cachedImageRaw = by(meta.cacheTokensDetails, "IMAGE") + by(meta.cacheTokensDetails, "VIDEO");
        const cachedTotal = Math.max(count(meta.cachedContentTokenCount), cachedAudioRaw + cachedImageRaw);
        let uncachedAudio = Math.max(0, audioIn - Math.min(audioIn, cachedAudioRaw));
        let uncachedImage = Math.max(0, imageIn - Math.min(imageIn, cachedImageRaw));
        const cachedTextRaw = Math.max(0, cachedTotal - Math.min(audioIn, cachedAudioRaw) - Math.min(imageIn, cachedImageRaw));
        const cachedText = Math.min(textIn, cachedTextRaw);
        const uncachedText = Math.max(0, textIn - cachedText);
        let overflow = Math.max(0, cachedTextRaw - cachedText);
        if (overflow > 0) {
          const takeImage = Math.min(uncachedImage, overflow);
          uncachedImage -= takeImage;
          overflow -= takeImage;
        }
        if (overflow > 0) {
          const takeAudio = Math.min(uncachedAudio, overflow);
          uncachedAudio -= takeAudio;
        }
        inputCost =
          uncachedAudio * (price.audioIn ?? price.textIn ?? 0) +
          uncachedImage * (price.imageIn ?? price.textIn ?? 0) +
          uncachedText * (price.textIn ?? 0) +
          Math.min(inputTokens, cachedTotal) * price.cachedIn;
      }
      usd =
        (inputCost +
          audioOut * (price.audioOut ?? price.textOut ?? 0) +
          Math.max(0, outputTokens - audioOut) * (price.textOut ?? 0)) /
        1e6;
    }
    events.usage({ inputTokens, outputTokens, usd });
  }

  function onSocket(mine: number, event: WsEvent) {
    if (mine !== generation || closed) return;
    switch (event.type) {
      case "message": {
        let message: Json;
        try {
          message = record(JSON.parse(event.text));
        } catch {
          return;
        }
        onServer(message);
        return;
      }
      case "closed":
        lost(event.reason, null);
        return;
      case "error":
        lost(event.message, event.status);
        return;
      case "open":
        return;
    }
  }

  function lost(detail: string, status?: number | null) {
    const wasReady = ready;
    ready = false;
    socket = null;
    if (wasReady && connectedAt && Date.now() - connectedAt > 10000) reconnects = 0;
    let [message, info] = geminiFailure(detail, status);
    if (!wasReady && handle && reconnects > 3) handle = null;
    if (!wasReady && handle && /not found|invalid|expired|handle|session/i.test(detail) && !/api.?key/i.test(detail)) {
      // The server no longer knows the old session: start a new one with the recap.
      handle = null;
      info = { retryable: true, fix: "retry" };
    }
    if (!wasReady && !handle) recap = recall();
    // Right after a drop the old session may still count against the limit of the key.
    if (begun && !wasReady && /quota|exhausted/i.test(detail)) info = { ...info, retryable: true };
    if (info.retryable && reconnects < (begun ? MAX_RECONNECTS : 1)) {
      reconnect(status ? "error" : "socket_closed");
      return;
    }
    stop();
    events.failed(message, { ...info, detail: `${status ?? ""} ${detail}`.trim() });
  }

  function stop() {
    closed = true;
    ready = false;
    reconnecting = false;
    generation += 1;
    if (idleTimer) clearInterval(idleTimer);
    idleTimer = null;
    clearTimeout(closing);
    cancelDeferredHandoff();
    unheard = [];
  }

  function clearPendingCalls(emitCancelled: boolean) {
    for (const step of calls.values()) {
      if (step.status === "requested") step.status = "cancelled";
    }
    calls.clear();
    if (!open.size) return;
    const ids = [...open];
    open.clear();
    if (emitCancelled) events.toolCancelled(ids);
  }

  function reconnect(reason: "planned_renewal" | "go_away" | "socket_closed" | "error") {
    if (begun) {
      options.onDisconnect?.(reason);
      if ((reason === "socket_closed" || reason === "error") && !reconnecting) {
        reconnecting = true;
        eventsExt.reconnecting?.();
      }
    }
    // Discard unfinished user speech on reconnect so a partial "yes" never becomes a fabricated final transcript.
    userDone = true;
    userText = "";
    finishModel();
    const task = history.at(-1);
    const actionOpen = open.size > 0;
    // A resumed handle already contains the in-flight request. Replaying it here would
    // make Gemini act twice; only hand it over when the old context was actually lost.
    if (busy && begun && task && task.sent && !handle) {
      if (actionOpen) deferHandoff(task);
      else {
        cancelDeferredHandoff();
        queueHandoff(task);
      }
    }
    busy = false;
    context = 0;
    rounds = 1;
    generation += 1;
    reconnects += 1;
    ready = false;
    connectedAt = 0;
    leaving = false;
    clearPendingCalls(true);
    const previous = socket;
    socket = null;
    previous?.close();
    const delay = reconnects === 1 ? 0 : Math.min(5000, 400 * 2 ** (reconnects - 2));
    setTimeout(() => {
      if (!closed) void dial();
    }, delay);
  }

  async function dial() {
    const mine = ++generation;
    try {
      const next = await net.socket(url, {}, (event) => {
        if (event.type === "open") {
          connectedAt = Date.now();
          return;
        }
        onSocket(mine, event);
      });
      if (closed || mine !== generation) {
        next.close();
        return;
      }
      socket = next;
      next.send(JSON.stringify(geminiSetup(options, handle, recap)));
    } catch (error) {
      if (mine === generation && !closed) lost(String(error instanceof Error ? error.message : error));
    }
  }

  return {
    inputRate: 16000,
    attachesImages: true,
    connect: dial,
    sendAudio(pcm) {
      const loudness = level(pcm);
      if (loudness > noise + 0.14) lastLoud = Date.now();
      noise += (loudness - noise) * (loudness < noise ? 0.2 : 0.01);
      for (const chunk of gate.pass(pcm)) {
        if (ready) sendPcm(chunk);
        vad.push(chunk);
        if (!begun) continue;
        unheard.push(chunk);
        // Keep the whole command, up to the reconnect bound, until Gemini acknowledges it.
        const keep = (ready && !pendingUserAudio ? 2000 : KEEP_AUDIO_MS) / ((pcm.length / 16000) * 1000 || 40);
        while (unheard.length > keep) unheard.shift();
      }
    },
    sendFrame(jpeg) {
      lastFrame = jpeg;
      if (ready) push({ realtimeInput: { video: { data: jpeg, mimeType: "image/jpeg" } } });
    },
    sendText(value) {
      if (pendingHandoffTask && value.startsWith("[LowFly]")) {
        const task = pendingHandoffTask;
        const unresolved = task.did.filter((step) => step.status === "requested" || step.status === "cancelled");
        for (const [, name, result] of value.matchAll(/(?:^|\s)([^\s:]+):\s*(not done|done)\b/g)) {
          const index = unresolved.findIndex((step) => step.label.startsWith(`${name} `));
          if (index < 0) continue;
          const [step] = unresolved.splice(index, 1);
          if (step) step.status = result === "done" ? "verified" : "failed";
        }
        const alreadySent = pendingHandoffSent;
        cancelDeferredHandoff();
        if (!alreadySent) queueHandoff(task);
        lastEvent = Date.now();
        return;
      }
      if (value.startsWith("[LowFly")) cancelDeferredHandoff();
      finishUser();
      const sentNow = Boolean(ready && socket);
      if (push({ realtimeInput: { text: value } })) {
        remember(value, sentNow);
        if (sentNow) busy = begun;
      }
      lastEvent = Date.now();
    },
    sendToolResults(results: ToolResult[]) {
      const live = results.filter((result) => open.delete(result.id));
      if (!live.length) return;
      lastEvent = Date.now();
      for (const { id, output, image, name, fullFrame } of live) {
        const step = calls.get(id);
        if (step) step.status = output.ok === false ? "failed" : "verified";
        calls.delete(id);
        // A new connection must show the newest full screen, including full-screen SoM/look, but never zoomed crops.
        if (image && (name !== "look" || fullFrame)) lastFrame = image;
      }
      push({
        toolResponse: {
          functionResponses: live.map(({ id, name, output, image }) => ({
            id,
            name,
            response: output,
            ...(image ? { parts: [{ inlineData: { mimeType: "image/jpeg", data: image } }] } : {}),
          })),
        },
      });
    },
    commitPtt() {
      // The key stops the stream, so the server never hears the silence that ends a turn.
      const genuineSpeech = vad.speaking && !notOurs;
      if (genuineSpeech) {
        forcePttEou = true;
        pendingUserAudio = true;
      }
      if (vad.speaking) vad.end();
      pendingAudioEnds += 1;
      if (ready) push({ realtimeInput: { audioStreamEnd: true } });
    },
    interrupt() {
      // Live has no cancel message. The session drops queued playback; new input interrupts on the server.
    },
    close() {
      stop();
      clearPendingCalls(false);
      socket?.close();
      socket = null;
    },
  };
}
