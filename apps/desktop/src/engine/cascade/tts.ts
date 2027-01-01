import type { AppConfig, Language, Net, TtsAudio } from "../../shared/types.ts";
import { CATALOG } from "../../providers/catalog.ts";

export interface NeuralVoiceOption {
  id: string;
  label: string;
  language: Language;
  gender: "female" | "male";
}

export const NEURAL_VOICES: NeuralVoiceOption[] = [
  { id: "pt-BR-ThalitaMultilingualNeural", label: "Thalita Neural (natural, pt-BR)", language: "pt-BR", gender: "female" },
  { id: "pt-BR-AntonioNeural", label: "Antonio Neural (masculina, pt-BR)", language: "pt-BR", gender: "male" },
  { id: "pt-BR-FranciscaNeural", label: "Francisca Neural (calorosa, pt-BR)", language: "pt-BR", gender: "female" },
  { id: "en-US-AvaMultilingualNeural", label: "Ava Neural (natural, en-US)", language: "en-US", gender: "female" },
  { id: "en-US-AndrewMultilingualNeural", label: "Andrew Neural (masculina, en-US)", language: "en-US", gender: "male" },
  { id: "es-ES-ElviraNeural", label: "Elvira Neural (natural, es-ES)", language: "es-ES", gender: "female" },
];

export function defaultNeuralVoice(language: Language): string {
  if (language === "en-US") return "en-US-AvaMultilingualNeural";
  if (language === "es-ES") return "es-ES-ElviraNeural";
  return "pt-BR-ThalitaMultilingualNeural";
}

export function resolveNeuralVoice(ttsVoice: string | undefined, language: Language): string {
  return !ttsVoice || ttsVoice === "auto" ? defaultNeuralVoice(language) : ttsVoice;
}

export function cleanForSpeech(text: string): string {
  return text
    .replace(/\[([^\]]+)\]\([^)]+\)/g, "$1")
    .replace(/https?:\/\/\S+/gi, "")
    .replace(/^\s{0,3}#{1,6}\s+/gm, "")
    .replace(/\*\*|__/g, "")
    .replace(/[*`]/g, "")
    .replace(/\s+/g, " ")
    .trim();
}

export function base64ToBytes(b64: string): Uint8Array {
  const value = b64.replace(/\s/g, "");
  const decode = globalThis.atob;
  if (typeof decode === "function") {
    const binary = decode(value);
    const bytes = new Uint8Array(binary.length);
    for (let i = 0; i < binary.length; i++) bytes[i] = binary.charCodeAt(i);
    return bytes;
  }
  const alphabet = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
  const out: number[] = [];
  let bits = 0;
  let count = 0;
  for (const char of value.replace(/=+$/, "")) {
    const digit = alphabet.indexOf(char);
    if (digit < 0) throw new Error("Invalid base64 audio data");
    bits = (bits << 6) | digit;
    count += 6;
    if (count >= 8) {
      count -= 8;
      out.push((bits >> count) & 0xff);
    }
  }
  return new Uint8Array(out);
}

export function base64ToPcm16(b64: string): Int16Array {
  const bytes = base64ToBytes(b64);
  const length = Math.floor(bytes.length / 2);
  const pcm = new Int16Array(length);
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  for (let i = 0; i < length; i++) pcm[i] = view.getInt16(i * 2, true);
  return pcm;
}

export interface TtsStreamEvent {
  type: "chunk" | "done" | "error";
  seq?: number;
  audioBase64?: string;
  mime?: string;
  message?: string;
}

export function formatTtsRate(rate: number | undefined): string {
  const numeric = typeof rate === "number" && Number.isFinite(rate) ? Math.round(rate) : 6;
  const clamped = Math.max(-99, Math.min(99, numeric));
  return `${clamped >= 0 ? "+" : ""}${clamped}%`;
}

export interface NeuralTtsPlayer {
  enqueue(pcm: Int16Array): void;
  enqueueEncoded?: (bytes: Uint8Array) => Promise<void>;
  beginStream?: (mime?: string) => string | null;
  pushStreamChunk?: (streamId: string, bytes: Uint8Array) => void;
  endStream?: (streamId: string) => Promise<void>;
  cancelStream?: (streamId?: string) => void;
  speak(text: string, language: string, localOnly?: boolean, onError?: (reason: string) => void): boolean | void;
  clear(): void;
  readonly playing?: boolean;
}

export interface NeuralTtsOptions {
  config: AppConfig;
  net: Net;
  player: NeuralTtsPlayer;
  ttsEdgeSpeak?: (text: string, voice: string, language: string, rate?: string) => Promise<TtsAudio>;
  ttsEdgeStream?: (
    streamId: string,
    text: string,
    voice: string,
    language: string,
    rate: string | undefined,
    onEvent: (event: TtsStreamEvent) => void,
  ) => Promise<void>;
  ttsEdgeCancel?: (streamId: string) => Promise<void> | void;
  onLog?: (message: string) => void;
  onFirstAudio?: (ttfbMs: number) => void;
}

export interface NeuralTts {
  speak(text: string): void;
  clear(): void;
  readonly busy: boolean;
}

type Synthesis =
  | { kind: "streamed" }
  | { kind: "encoded"; bytes: Uint8Array }
  | { kind: "pcm"; pcm: Int16Array }
  | { kind: "local" }
  | { kind: "cancelled" };

function isLoopbackUrl(raw: string | undefined): boolean {
  if (!raw?.trim()) return false;
  try {
    const host = new URL(raw).hostname.toLowerCase().replace(/^\[|\]$/g, "");
    if (host === "localhost" || host.endsWith(".localhost") || host === "::1" || host === "0:0:0:0:0:0:0:1") return true;
    return /^127\.(?:25[0-5]|2[0-4]\d|1?\d?\d)\.(?:25[0-5]|2[0-4]\d|1?\d?\d)\.(?:25[0-5]|2[0-4]\d|1?\d?\d)$/.test(host);
  } catch {
    return false;
  }
}

type ConfigExt = AppConfig & { localOnly?: boolean; ttsRate?: number };

/** Local-only setups stay offline by default unless the user explicitly selects a cloud neural voice. */
export function prefersLocalTts(config: AppConfig): boolean {
  if ((config as ConfigExt).localOnly) return true;
  if (config.ttsVoice === "windows") return true;
  if (config.ttsVoice && config.ttsVoice !== "auto") return false;
  return config.provider === "ollama" || config.stt === "local" || (config.provider === "custom" && isLoopbackUrl(config.endpoints.custom));
}

export function createNeuralTts(options: NeuralTtsOptions): NeuralTts {
  const { config, net, player } = options;
  const configExt = config as ConfigExt;
  let gen = 0;
  let pending = 0;
  let chain: Promise<void> = Promise.resolve();
  let streamSerial = 0;
  let activeStreamId: string | null = null;
  let firstAudioReported = false;
  let turnStartedAt = 0;
  const cooldownUntil = new Map<string, number>();
  const base = (provider: "gemini") => (config.endpoints[provider]?.trim() || CATALOG[provider].endpoint).replace(/\/+$/, "");

  function failed(provider: string, duration = 60_000): void {
    cooldownUntil.set(provider, Date.now() + duration);
  }

  function reportFirstAudio(): void {
    if (firstAudioReported) return;
    firstAudioReported = true;
    options.onFirstAudio?.(performance.now() - turnStartedAt);
  }

  function speakLocal(clean: string): void {
    const ok = player.speak(clean, config.language, true, (reason) => {
      options.onLog?.(`Local Windows TTS error: ${reason}`);
    });
    if (ok === false) options.onLog?.("Nenhuma voz local offline disponível neste Windows.");
  }

  async function synthesize(clean: string, myGen: number): Promise<Synthesis> {
    const deadline = performance.now() + 2500;
    const remaining = () => Math.max(0, deadline - performance.now());
    const raced = async <T>(promise: Promise<T>, timeoutMs: number): Promise<T> => {
      let timer: ReturnType<typeof setTimeout> | undefined;
      try {
        return await Promise.race([
          promise,
          new Promise<T>((_, reject) => {
            timer = setTimeout(() => reject(new Error("TTS deadline exceeded")), timeoutMs);
          }),
        ]);
      } finally {
        if (timer !== undefined) clearTimeout(timer);
      }
    };
    const canTry = (provider: string) => (cooldownUntil.get(provider) ?? 0) <= Date.now();
    const rate = formatTtsRate(configExt.ttsRate);
    const voiceId = resolveNeuralVoice(config.ttsVoice, config.language);
    if (myGen !== gen) return { kind: "cancelled" };

    let edgeTimedOut = false;
    if (
      options.ttsEdgeStream &&
      player.beginStream &&
      player.pushStreamChunk &&
      player.endStream &&
      canTry("edge")
    ) {
      const ms = remaining();
      if (ms > 0) {
        const streamId = `tts-${myGen}-${++streamSerial}-${Date.now().toString(36)}`;
        const playerStreamId = player.beginStream("audio/mpeg");
        if (playerStreamId) {
          activeStreamId = streamId;
          let gotBytes = false;
          let streamError: string | null = null;
          let ttfbTimer: ReturnType<typeof setTimeout> | undefined;
          const ttfbGate = new Promise<never>((_, reject) => {
            ttfbTimer = setTimeout(() => {
              edgeTimedOut = true;
              reject(new Error("Edge TTS stream TTFB deadline exceeded"));
            }, ms);
          });
          const clearTtfb = () => {
            if (ttfbTimer !== undefined) {
              clearTimeout(ttfbTimer);
              ttfbTimer = undefined;
            }
          };
          try {
            const runStream = options.ttsEdgeStream(streamId, clean, voiceId, config.language, rate, (event) => {
              if (myGen !== gen || event.type === "done") return;
              if (event.type === "error") {
                streamError = event.message || "Edge TTS stream error";
                clearTtfb();
                return;
              }
              if (event.type === "chunk" && event.audioBase64) {
                try {
                  const bytes = base64ToBytes(event.audioBase64);
                  if (!bytes.length) return;
                  if (!gotBytes) {
                    gotBytes = true;
                    clearTtfb();
                    reportFirstAudio();
                  }
                  player.pushStreamChunk!(playerStreamId, bytes);
                } catch (error) {
                  streamError = String(error);
                  options.onLog?.(`Edge TTS stream chunk decode error: ${streamError}`);
                }
              }
            });
            await Promise.race([runStream, ttfbGate]);
            clearTtfb();
            if (activeStreamId === streamId) activeStreamId = null;
            if (myGen !== gen) {
              player.cancelStream?.(playerStreamId);
              return { kind: "cancelled" };
            }
            if (streamError || !gotBytes) {
              throw new Error(streamError ?? "Edge TTS stream returned no audio");
            }
            try {
              await player.endStream(playerStreamId);
            } catch (error) {
              options.onLog?.(`TTS stream decode/playback error: ${String(error)}`);
              return { kind: "local" };
            }
            return { kind: "streamed" };
          } catch (error) {
            clearTtfb();
            if (activeStreamId === streamId) activeStreamId = null;
            player.cancelStream?.(playerStreamId);
            if (edgeTimedOut) {
              void Promise.resolve(options.ttsEdgeCancel?.(streamId)).catch((err) => {
                options.onLog?.(`Edge TTS cancel failed: ${String(err)}`);
              });
            }
            if (myGen !== gen) return { kind: "cancelled" };
            if (edgeTimedOut) failed("edge");
            options.onLog?.(`Edge Neural TTS stream failed: ${String(error)}`);
          }
        }
      }
    }

    if (myGen !== gen) return { kind: "cancelled" };
    if (!edgeTimedOut && options.ttsEdgeSpeak && player.enqueueEncoded && canTry("edge")) {
      try {
        const ms = remaining();
        if (ms <= 0) return { kind: "local" };
        const audio = await raced(options.ttsEdgeSpeak(clean, voiceId, config.language, rate), ms);
        if (myGen !== gen) return { kind: "cancelled" };
        if (audio.audioBase64) return { kind: "encoded", bytes: base64ToBytes(audio.audioBase64) };
        throw new Error("Edge TTS returned no audio");
      } catch (error) {
        if (myGen !== gen) return { kind: "cancelled" };
        failed("edge");
        options.onLog?.(`Edge Neural TTS failed: ${String(error)}`);
      }
    }

    if (myGen !== gen) return { kind: "cancelled" };
    if (!prefersLocalTts(config) && !configExt.localOnly && net?.request && canTry("gemini")) {
      const voice = NEURAL_VOICES.find((item) => item.id === voiceId);
      const geminiVoice = voice?.gender === "male" ? "Puck" : "Aoede";
      const endpoint = base("gemini");
      for (const model of ["gemini-3.8-flash-tts", "gemini-3.8-flash-lite-tts"]) {
        if (myGen !== gen) return { kind: "cancelled" };
        const ms = remaining();
        if (ms <= 0) break;
        try {
          const response = await net.request({
            url: `${endpoint}/v1beta/models/${model}:generateContent`,
            method: "POST",
            headers: { "content-type": "application/json", "x-goog-api-key": "{{key:gemini}}" },
            body: JSON.stringify({
              contents: [{ role: "user", parts: [{ text: clean }] }],
              generationConfig: {
                responseModalities: ["AUDIO"],
                speechConfig: { voiceConfig: { prebuiltVoiceConfig: { voiceName: geminiVoice } } },
              },
            }),
            timeoutMs: Math.max(1, Math.floor(Math.min(2500, ms))),
          });
          if (myGen !== gen) return { kind: "cancelled" };
          if (performance.now() >= deadline) return { kind: "local" };
          if (response.status === 401 || response.status === 403 || /missing.*api.?key|api.?key.*(missing|required|invalid)|falta a chave de api/i.test(response.body)) {
            failed("gemini", 10 * 60_000);
            break;
          }
          if (response.status < 200 || response.status >= 300) throw new Error(`Gemini TTS HTTP ${response.status}: ${response.body}`);
          const json = JSON.parse(response.body) as {
            candidates?: { content?: { parts?: { inlineData?: { data?: string } }[] } }[];
          };
          const data = json.candidates?.[0]?.content?.parts?.find((part) => part.inlineData?.data)?.inlineData?.data;
          if (data) return { kind: "pcm", pcm: base64ToPcm16(data) };
          throw new Error("Gemini TTS returned no inline audio");
        } catch (error) {
          if (myGen !== gen) return { kind: "cancelled" };
          if ((cooldownUntil.get("gemini") ?? 0) > Date.now()) break;
          options.onLog?.(`Gemini Neural TTS failed (${model}): ${String(error)}`);
          if (model === "gemini-3.8-flash-lite-tts") failed("gemini");
        }
      }
    }

    return myGen !== gen ? { kind: "cancelled" } : { kind: "local" };
  }

  return {
    get busy() {
      return pending > 0 || Boolean(player.playing);
    },
    speak(rawText) {
      const clean = cleanForSpeech(rawText);
      if (!clean) return;
      if (prefersLocalTts(config) || configExt.localOnly) {
        speakLocal(clean);
        return;
      }
      const myGen = gen;
      if (pending === 0 && !player.playing) {
        firstAudioReported = false;
        turnStartedAt = 0;
      }
      if (!turnStartedAt) turnStartedAt = performance.now();
      pending += 1;
      // Bounded synthesis concurrency = 1: wait for prior sentence before opening the next socket/request.
      chain = chain
        .then(async () => {
          if (myGen !== gen) return;
          const result = await synthesize(clean, myGen);
          if (myGen !== gen || result.kind === "cancelled" || result.kind === "streamed") return;
          if (result.kind === "encoded" && result.bytes.length > 0 && player.enqueueEncoded) {
            reportFirstAudio();
            try {
              await player.enqueueEncoded(result.bytes);
            } catch (error) {
              options.onLog?.(`TTS audio decode error: ${String(error)}`);
              if (myGen === gen) speakLocal(clean);
            }
          } else if (result.kind === "pcm" && result.pcm.length > 0) {
            reportFirstAudio();
            player.enqueue(result.pcm);
          } else {
            speakLocal(clean);
          }
        })
        .catch((error) => {
          options.onLog?.(`TTS playback error: ${String(error)}`);
        })
        .finally(() => {
          if (myGen === gen) pending = Math.max(0, pending - 1);
        });
    },
    clear() {
      gen += 1;
      if (activeStreamId) {
        const id = activeStreamId;
        activeStreamId = null;
        void Promise.resolve(options.ttsEdgeCancel?.(id)).catch((error) => {
          options.onLog?.(`Edge TTS cancel failed: ${String(error)}`);
        });
      }
      firstAudioReported = false;
      turnStartedAt = 0;
      pending = 0;
      chain = Promise.resolve();
      player.clear();
    },
  };
}
