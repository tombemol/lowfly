// Gemini Live over BidiGenerateContent (works with every Live model on a plain API key).
import type { Brain, BrainEvents, BrainOptions, SocketHandle, ToolResult, WsEvent } from "../shared/types.ts";
import { activeModel } from "../providers/catalog.ts";
import { base64ToPcm, level, pcmToBase64, VoiceGate } from "./pcm.ts";

const PATH = "/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent";
const MAX_RECONNECTS = 7;
/** Safety valve for extreme sessions if server-side context compression does not keep up. */
const FRESH_TOKENS = 56000;
const IDLE_MS = 2500;
/** Audio kept while a connection is replaced. */
const KEEP_AUDIO_MS = 8000;

type Json = Record<string, unknown>;
const record = (value: unknown): Json => (value && typeof value === "object" ? (value as Json) : {});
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
        automaticActivityDetection: { prefixPaddingMs: 200, silenceDurationMs: 500 },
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
  const base = (options.endpoint || "https://generativelanguage.googleapis.com").replace(/^http/, "ws").replace(/\/+$/, "");
  const url = `${base}${PATH}?key={{key:gemini}}`;

  let socket: SocketHandle | null = null;
  let ready = false;
  let closed = false;
  let handle: string | null = null;
  let reconnects = 0;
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
  const history: { user: string; did: string[]; said: string; sent: boolean }[] = [];
  const calls = new Map<string, { step: string[]; at: number }>();
  const gate = new VoiceGate();
  /** Sound the server has not reacted to yet; a new connection gets it again. */
  let unheard: Int16Array[] = [];
  const outbox: string[] = [];
  /** Calls the server still waits for. Results for anything else are dropped. */
  const open = new Set<string>();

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
    if (history.length > 8) history.shift();
  };

  const sendPcm = (pcm: Int16Array) =>
    push({ realtimeInput: { audio: { data: pcmToBase64(pcm), mimeType: "audio/pcm;rate=16000" } } });

  const finishUser = () => {
    if (!userDone) {
      userDone = true;
      const value = userText.trim();
      userText = "";
      if (userInterrupted) {
        userInterrupted = false;
        return;
      }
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

  function onServer(message: Json) {
    if ("setupComplete" in message) {
      ready = true;
      begun = true;
      lastEvent = Date.now();
      if (lastFrame) push({ realtimeInput: { video: { data: lastFrame, mimeType: "image/jpeg" } } });
      const hadQueued = history.some((entry) => !entry.sent);
      for (const body of outbox.splice(0)) socket?.send(body);
      for (const entry of history) entry.sent = true;
      if (hadQueued) busy = true;
      for (const pcm of unheard) sendPcm(pcm);
      idleTimer ??= setInterval(whenIdle, 500);
      events.ready();
    }

    const update = record(message.sessionResumptionUpdate);
    if (update.resumable === false) {
      handle = null;
    } else if (update.resumable && text(update.newHandle)) {
      handle = text(update.newHandle);
    }

    if ("serverContent" in message) {
      lastEvent = Date.now();
      const content = record(message.serverContent);
      const heard = text(record(content.inputTranscription).text);
      if (heard) {
        busy = true;
        unheard = [];
        gate.heard();
        if (userDone) {
          userDone = false;
          userText = "";
          userInterrupted = false;
        }
        userText += heard;
        events.userText(userText.trim(), false);
      }
      if (content.interrupted) {
        userInterrupted = true;
        events.interrupted();
        finishModel();
      }
      for (const part of list(record(content.modelTurn).parts)) {
        const data = text(record(part.inlineData).data);
        // A turn may open with a few zero bytes: not sound yet.
        if (data.length > 8) {
          busy = true;
          finishUser();
          events.audio(base64ToPcm(data));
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
        finishUser();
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
      lastEvent = Date.now();
      const asked = list(record(message.toolCall).functionCalls).map((call, index) => ({
        id: text(call.id) || `call-${Date.now()}-${index}`,
        name: text(call.name),
        args: record(call.args),
      }));
      for (const call of asked) {
        open.add(call.id);
        const entry = history.at(-1);
        if (!entry) continue;
        entry.did.push(`${call.name} ${JSON.stringify(call.args).slice(0, 90)}`);
        calls.set(call.id, { step: entry.did, at: entry.did.length - 1 });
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
      const steps = did.slice(-6).join("; ");
      return `- User: "${user.slice(0, 200)}"${steps ? `. You did: ${steps}` : ""}${said ? `. You said: "${said.slice(0, 160)}"` : ""}`;
    });
    if (!lines.length) return "";
    return `# Earlier in this conversation\nAll of this is over. Do not repeat it; use it only to understand words like "again", "the other one" or "that".\n${lines.join("\n")}`;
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
    for (const id of ids) open.delete(id);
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
      const audioOut = by(meta.responseTokensDetails, "AUDIO");
      const input = (audio: number, image: number, all: number) =>
        audio * (price.audioIn ?? price.textIn ?? 0) +
        image * (price.imageIn ?? price.textIn ?? 0) +
        Math.max(0, all - audio - image) * (price.textIn ?? 0);
      // Models with a cache price take 95% off every kind of token they already had.
      const cached = price.cachedIn
        ? input(
            by(meta.cacheTokensDetails, "AUDIO"),
            by(meta.cacheTokensDetails, "IMAGE") + by(meta.cacheTokensDetails, "VIDEO"),
            count(meta.cachedContentTokenCount),
          )
        : 0;
      usd =
        (input(audioIn, imageIn, inputTokens) -
          cached * 0.95 +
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
    generation += 1;
    if (idleTimer) clearInterval(idleTimer);
    idleTimer = null;
    unheard = [];
  }

  function dropCalls() {
    if (!open.size) return;
    events.toolCancelled([...open]);
    open.clear();
  }

  function reconnect(reason: "planned_renewal" | "go_away" | "socket_closed" | "error") {
    if (begun) options.onDisconnect?.(reason);
    // Discard unfinished user speech on reconnect so a partial "yes" never becomes a fabricated final transcript.
    userDone = true;
    userText = "";
    finishModel();
    const task = history.at(-1);
    // A resumed handle already contains the in-flight request. Replaying it here would
    // make Gemini act twice; only hand it over when the old context was actually lost.
    if (busy && begun && task && task.sent && !handle) {
      // The server forgets a turn that was cut: hand the request over.
      const steps = task.did.length ? ` Steps already done: ${task.did.slice(-8).join("; ")}.` : "";
      outbox.unshift(
        JSON.stringify({
          realtimeInput: {
            text: `[LowFly app] The connection dropped for a moment. The last request was: "${task.user.slice(0, 400)}".${steps} Look at the newest screen and do only what is still missing. If nothing is missing, stay silent. Do not mention the connection.`,
          },
        }),
      );
    }
    busy = false;
    context = 0;
    rounds = 1;
    generation += 1;
    reconnects += 1;
    ready = false;
    connectedAt = 0;
    leaving = false;
    dropCalls();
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
        if (!begun) continue;
        unheard.push(chunk);
        // Without a pending request only the last moments matter; while reconnecting, everything that fits.
        const keep = (ready ? 2000 : KEEP_AUDIO_MS) / ((pcm.length / 16000) * 1000 || 40);
        while (unheard.length > keep) unheard.shift();
      }
    },
    sendFrame(jpeg) {
      lastFrame = jpeg;
      if (ready) push({ realtimeInput: { video: { data: jpeg, mimeType: "image/jpeg" } } });
    },
    sendText(value) {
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
        const call = calls.get(id);
        if (call) call.step[call.at] += output.ok === false ? " (failed)" : " (ok)";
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
    interrupt() {
      // Live has no cancel message. The session drops queued playback; new input interrupts on the server.
    },
    close() {
      stop();
      socket?.close();
      socket = null;
    },
  };
}
