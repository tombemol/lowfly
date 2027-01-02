// Speech to text for the cascade path. The brain cannot see which keys exist, so "auto"
// finds a working engine by trying and remembers it.
import type { AppConfig, EngineError, HttpRequest, Language, Net, ProviderId } from "../../shared/types.ts";
import { CATALOG } from "../../providers/catalog.ts";
import { errorText, explainHttp, explainThrown } from "../../providers/errors.ts";

export type SttEngine = "groq" | "openai" | "gemini" | "local";
/** For all the engines "auto" tries, plus a tenth of the length of the clip. */
const AUTO_DEADLINE_MS = 2000;
const ORDER: SttEngine[] = ["groq", "openai", "gemini", "local"];

export class SttError extends Error {
  fix: EngineError["fix"];
  retryable: boolean;
  constructor(message: string, fix: EngineError["fix"], retryable = false) {
    super(message);
    this.fix = fix;
    this.retryable = retryable;
  }
}

export function bytesToBase64(bytes: Uint8Array): string {
  let binary = "";
  for (let i = 0; i < bytes.length; i += 0x8000) {
    binary += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  }
  return btoa(binary);
}

export function wavBytes(pcm: Int16Array, sampleRate = 16000): Uint8Array {
  const bytes = new Uint8Array(44 + pcm.length * 2);
  const view = new DataView(bytes.buffer);
  const ascii = (offset: number, text: string) => {
    for (let i = 0; i < text.length; i++) view.setUint8(offset + i, text.charCodeAt(i));
  };
  ascii(0, "RIFF");
  view.setUint32(4, 36 + pcm.length * 2, true);
  ascii(8, "WAVE");
  ascii(12, "fmt ");
  view.setUint32(16, 16, true);
  view.setUint16(20, 1, true);
  view.setUint16(22, 1, true);
  view.setUint32(24, sampleRate, true);
  view.setUint32(28, sampleRate * 2, true);
  view.setUint16(32, 2, true);
  view.setUint16(34, 16, true);
  ascii(36, "data");
  view.setUint32(40, pcm.length * 2, true);
  for (let i = 0; i < pcm.length; i++) view.setInt16(44 + i * 2, pcm[i] ?? 0, true);
  return bytes;
}

export function normalizePcm(pcm: Int16Array): Int16Array {
  let peak = 0;
  for (const sample of pcm) peak = Math.max(peak, Math.abs(sample));
  if (peak < 500 || peak >= 18000) return pcm;
  const gain = Math.min(22000 / peak, 4);
  const normalized = new Int16Array(pcm.length);
  for (let i = 0; i < pcm.length; i++) {
    normalized[i] = Math.max(-32768, Math.min(32767, Math.round((pcm[i] ?? 0) * gain)));
  }
  return normalized;
}

export function multipart(fields: Record<string, string>, file: { name: string; type: string; bytes: Uint8Array }, boundary: string): Uint8Array {
  const encoder = new TextEncoder();
  let head = "";
  for (const [name, value] of Object.entries(fields)) {
    head += `--${boundary}\r\nContent-Disposition: form-data; name="${name}"\r\n\r\n${value}\r\n`;
  }
  head += `--${boundary}\r\nContent-Disposition: form-data; name="file"; filename="${file.name}"\r\nContent-Type: ${file.type}\r\n\r\n`;
  const start = encoder.encode(head);
  const end = encoder.encode(`\r\n--${boundary}--\r\n`);
  const out = new Uint8Array(start.length + file.bytes.length + end.length);
  out.set(start, 0);
  out.set(file.bytes, start.length);
  out.set(end, start.length + file.bytes.length);
  return out;
}

/** Sentences Whisper invents when it hears silence or noise. */
const ALWAYS_HALLUCINATIONS = [
  /amara\.?org/,
  /^legendas? (pela|por|da|de|em)\b/,
  /^(muito )?obrigad[oa]( a todos)? por (assistir|ver|assistirem)/,
  /^por assistir/,
  /^(e )?(ate|nos vemos) (a proxima|o proximo video)$/,
  /inscreva se( no canal)?/,
  /^(thanks?|thank you)( so much)? for watching/,
  /^subtitles? (by|made by)/,
  /^subtitulos? (por|realizados)/,
  /^gracias por ver( el video)?/,
  /^(\.+|musica|music|aplausos|silencio)$/,
  /^transcri(cao|ption) (por|by)/,
];

/** Short farewells/courtesies Whisper hallucinates on silence, but valid when clearly voiced. */
const SHORT_COURTESY_HALLUCINATIONS = [
  /^(muito )?obrigad[oa]( a todos)?$/,
  /^(e )?(ate|nos vemos) (mais|logo)$/,
  /^tchau( tchau)?$/,
  /^(thanks?|thank you)( so much)?$/,
  /^gracias$/,
  /^(you|bye)$/,
];

function isClearlyVoiced(pcm: Int16Array): boolean {
  if (pcm.length < 3200) return false;
  let peak = 0;
  let sum = 0;
  for (let i = 0; i < pcm.length; i++) {
    const sample = pcm[i] ?? 0;
    const abs = Math.abs(sample);
    if (abs > peak) peak = abs;
    sum += sample * sample;
  }
  const rms = Math.sqrt(sum / pcm.length);
  return peak >= 1200 && rms >= 250;
}

export function cleanTranscript(text: string, opts?: { voiced?: boolean }): string {
  let trimmed = text.replace(/\s+/g, " ").trim();
  if ((trimmed.startsWith('"') && trimmed.endsWith('"')) || (trimmed.startsWith("«") && trimmed.endsWith("»"))) {
    trimmed = trimmed.slice(1, -1).trim();
  }
  const plain = trimmed
    .toLowerCase()
    .normalize("NFD")
    .replace(/[\u0300-\u036f]/g, "")
    .replace(/[\[\]().,!?¡¿"'♪*-]+/g, " ")
    .replace(/\s+/g, " ")
    .trim();
  if (!plain) return "";
  if (ALWAYS_HALLUCINATIONS.some((pattern) => pattern.test(plain))) return "";
  if (!opts?.voiced && SHORT_COURTESY_HALLUCINATIONS.some((pattern) => pattern.test(plain))) return "";
  return trimmed;
}

const LANGUAGE_NAME: Record<Language, string> = { "pt-BR": "português do Brasil", "en-US": "English", "es-ES": "español" };
const STT_VOCABULARY: Record<Language, string> = {
  "pt-BR": "LowFly, Obsidian, ChatGPT, Windows, Chrome, Edge, WhatsApp, Steam, Spotify, YouTube, VS Code, abrir, fechar, clicar, pesquisar",
  "en-US": "LowFly, Obsidian, ChatGPT, Windows, Chrome, Edge, WhatsApp, Steam, Spotify, YouTube, VS Code, open, close, click, search",
  "es-ES": "LowFly, Obsidian, ChatGPT, Windows, Chrome, Edge, WhatsApp, Steam, Spotify, YouTube, VS Code, abrir, cerrar, hacer clic, buscar",
};

export function buildSttPrompt(language: Language, hints: string[] = []): string {
  let prompt = STT_VOCABULARY[language];
  const seen = new Set(prompt.split(", ").map((term) => term.toLocaleLowerCase()));
  let appended = 0;
  for (const hint of hints) {
    if (appended >= 8) break;
    const term = hint.replace(/[\u0000-\u001f\u007f-\u009f]/g, " ").replace(/\s+/g, " ").trim().slice(0, 24).trim();
    const key = term.toLocaleLowerCase();
    if (!term || seen.has(key)) continue;
    if (prompt.length + 2 + term.length > 240) continue;
    seen.add(key);
    prompt += `, ${term}`;
    appended++;
  }
  return prompt;
}

/** Dedicated models first (about 0.8 s for a command). Flash Lite is the net for keys without them. */
export const GEMINI_STT_MODELS = ["gemini-transcribe-1", "gemini-3.5-transcribe", "gemini-3.5-flash-lite"];

// whisper.cpp spends 50 audio_ctx steps per second. 1024 covers 20.48 s, so 15 s leaves a clear margin.
const SHORT_AUDIO_CTX = 1024;
const SHORT_CLIP_SECONDS = 15;

/**
 * A trimmed audio context can make whisper loop: the same segment again, or the same phrase.
 * A word or two said over and over ("não, não, não") is how people talk, up to a point.
 */
function looksRepeated(text: string): boolean {
  const plain = text.toLowerCase().replace(/[^\p{L}\p{N}\n]+/gu, " ");
  const lines = plain.split("\n").map((line) => line.trim()).filter(Boolean);
  if (lines.some((line, i) => line === lines[i - 1])) return true;
  const words = plain.split(/\s+/).filter(Boolean).join(" ");
  return /(?<!\S)(\S+)(?: \1){5}(?!\S)/.test(words) || /(?<!\S)(?!(\S+)(?: \1)+ )(\S+(?: \S+){2,}) \2(?!\S)/.test(words);
}

function whisperText(body: string): string {
  try {
    return (JSON.parse(body) as { text?: string }).text ?? "";
  } catch {
    return body;
  }
}

export interface SttOptions {
  net: Net;
  config: AppConfig;
  provider: ProviderId;
  language: Language;
  hints?: string[];
}

export interface Stt {
  transcribe(pcm: Int16Array): Promise<string>;
  /** Opens the connection the next transcription will use. */
  warmUp(): Promise<void>;
  /** Engine that worked last, for diagnostics. */
  readonly engine: SttEngine | null;
}

export function isLoopbackEndpoint(raw: string | undefined): boolean {
  if (!raw?.trim()) return false;
  try {
    const url = new URL(raw.trim());
    if (url.protocol !== "http:" && url.protocol !== "https:") return false;
    const host = url.hostname.toLowerCase().replace(/^\[|\]$/g, "");
    if (host === "localhost" || host.endsWith(".localhost") || host === "::1" || host === "0:0:0:0:0:0:0:1") return true;
    return /^127\.(?:25[0-5]|2[0-4]\d|1?\d?\d)\.(?:25[0-5]|2[0-4]\d|1?\d?\d)\.(?:25[0-5]|2[0-4]\d|1?\d?\d)$/.test(host);
  } catch {
    return false;
  }
}

export function createStt(options: SttOptions): Stt {
  const { net, config } = options;
  const lang = options.language.slice(0, 2);
  const sttPrompt = buildSttPrompt(options.language, options.hints);
  const localOnly = config.localOnly || config.provider === "ollama" || config.stt === "local";
  let working: SttEngine | null = null;
  const unavailable = new Set<SttEngine>();
  let geminiModel = 0;
  let rejectsAudioCtx = false;

  const base = (id: ProviderId) => (config.endpoints[id]?.trim() || CATALOG[id].endpoint).replace(/\/+$/, "");

  function whisperRequest(engine: "groq" | "openai" | "local", wav: Uint8Array, audioCtx?: number): HttpRequest {
    const boundary = `----lowfly${Math.random().toString(36).slice(2)}${Date.now().toString(36)}`;
    // gpt-transcribe takes a list of languages and no temperature; Whisper takes one language.
    const fields: Record<string, string> =
      engine === "openai"
        ? { model: "gpt-transcribe", "languages[]": lang, response_format: "json", prompt: sttPrompt }
        : { model: engine === "groq" ? "whisper-large-v3-turbo" : "whisper-1", language: lang, response_format: "json", temperature: "0", prompt: sttPrompt };
    if (audioCtx !== undefined) fields.audio_ctx = String(audioCtx);
    const body = multipart(fields, { name: "audio.wav", type: "audio/wav", bytes: wav }, boundary);
    const headers: Record<string, string> = { "content-type": `multipart/form-data; boundary=${boundary}` };
    if (engine !== "local") headers.authorization = `Bearer {{key:${engine}}}`;
    const root = engine === "local" ? config.sttEndpoint.trim().replace(/\/+$/, "") : base(engine);
    return { url: `${root}/audio/transcriptions`, method: "POST", headers, bodyBase64: bytesToBase64(body), timeoutMs: engine === "local" ? 30000 : timeoutFor(wav) };
  }

  /** A command takes about a second to transcribe. Waiting 30 s would look like a deaf app. */
  const timeoutFor = (wav: Uint8Array) => 8000 + Math.round(wav.length / 64);

  async function run(engine: SttEngine, wav: Uint8Array, timeoutMs?: number, deadline?: number): Promise<string> {
    const provider: ProviderId = engine === "local" ? "custom" : engine;
    const where = engine === "local" ? config.sttEndpoint : base(provider);
    if (engine === "local" && !/^https?:\/\//i.test(config.sttEndpoint.trim())) {
      throw new SttError("O endereço do Whisper local está vazio ou errado. Corrija em Configurações.", "settings");
    }
    if (engine === "local" && config.localOnly && !isLoopbackEndpoint(config.sttEndpoint)) {
      throw new SttError(
        "Modo somente local ativo: o endereço do Whisper local precisa apontar para este computador (localhost, 127.0.0.1 ou [::1]). Corrija em Configurações.",
        "settings",
      );
    }
    let res;
    try {
      if (engine === "gemini") {
        for (;;) {
          const remaining = deadline === undefined ? timeoutMs ?? timeoutFor(wav) : deadline - performance.now();
          if (remaining <= 100) throw new SttError("A transcrição excedeu o prazo.", "retry", true);
          const model = GEMINI_STT_MODELS[geminiModel]!;
          res = await net.request({
            url: `${where}/v1beta/models/${model}:generateContent`,
            method: "POST",
            headers: { "content-type": "application/json", "x-goog-api-key": "{{key:gemini}}" },
            body: JSON.stringify({
              contents: [
                {
                  role: "user",
                  parts: [
                    { text: `Transcreva fielmente este comando de voz em ${LANGUAGE_NAME[options.language]}. Responda SOMENTE com a transcrição exata, sem aspas, sem pontuação inventada e sem comentários. Termos comuns: ${sttPrompt}. Se não houver fala humana clara, responda vazio.` },
                    { inlineData: { mimeType: "audio/wav", data: bytesToBase64(wav) } },
                  ],
                },
              ],
              // Without the language a short "não" comes back as Afrikaans "nou".
              generationConfig: model.includes("transcribe")
                ? { temperature: 0, audioTranscriptionConfig: { languageCodes: [options.language] } }
                : { temperature: 0 },
            }),
            timeoutMs: Math.max(1, Math.floor(Math.min(timeoutMs ?? timeoutFor(wav), remaining))),
          });
          // The dedicated transcription model may not be enabled for every key: go down the list.
          if ((res.status === 400 || res.status === 403 || res.status === 404) && geminiModel < GEMINI_STT_MODELS.length - 1 && !/api key|api_key/i.test(res.body)) {
            geminiModel++;
            continue;
          }
          break;
        }
      } else {
        const send = (audioCtx?: number) => {
          const request = whisperRequest(engine, wav, audioCtx);
          const limit = deadline === undefined ? timeoutMs : Math.min(timeoutMs ?? Infinity, deadline - performance.now());
          return net.request(limit === undefined ? request : { ...request, timeoutMs: Math.max(1, Math.floor(limit)) });
        };
        const short =
          engine === "local" && !rejectsAudioCtx && isLoopbackEndpoint(config.sttEndpoint) && wav.length <= 44 + SHORT_CLIP_SECONDS * 32000;
        res = await send(short ? SHORT_AUDIO_CTX : undefined);
        if (short && [400, 422, 500].includes(res.status)) {
          res = await send();
          // Only a success without the field shows that the field was the problem.
          rejectsAudioCtx = res.status >= 200 && res.status < 300;
        } else if (short && res.status >= 200 && res.status < 300 && looksRepeated(whisperText(res.body))) {
          res = await send();
        }
      }
    } catch (error) {
      if (engine === "local") {
        throw new SttError(`O Whisper local não respondeu em ${config.sttEndpoint}. Ligue o servidor ou escolha outra transcrição em Configurações.`, "settings", true);
      }
      if (/falta a chave de api/i.test(errorText(error))) throw new SttError(errorText(error), "settings");
      const e = explainThrown(provider, error, where);
      throw new SttError(`Transcrição: ${e.message}`, e.fix, e.retryable);
    }
    if (deadline !== undefined && performance.now() >= deadline) throw new SttError("A transcrição excedeu o prazo.", "retry", true);
    // LM Studio answers 200 to an address it does not have: only the body tells.
    const ok = res.status >= 200 && res.status < 300;
    if (!ok || (engine === "local" && /^\s*\{\s*"error"/.test(res.body))) {
      if (engine === "local") {
        throw new SttError(`O Whisper local em ${config.sttEndpoint} respondeu ${ok ? "com erro" : `erro ${res.status}`}. O endereço costuma terminar em /v1.`, "settings", res.status >= 500);
      }
      if (res.status >= 300 && res.status < 400) {
        throw new SttError(`Transcrição: redirecionamento inesperado (HTTP ${res.status}).`, "settings", false);
      }
      const e = explainHttp(provider, res.status, res.body);
      throw new SttError(`Transcrição: ${e.message}`, e.fix, e.retryable);
    }
    if (engine !== "gemini") return whisperText(res.body);
    try {
      const json = JSON.parse(res.body) as { candidates?: { content?: { parts?: { text?: string; thought?: boolean }[] } }[] };
      return (json.candidates?.[0]?.content?.parts ?? []).filter((p) => !p.thought).map((p) => p.text ?? "").join("");
    } catch {
      return res.body;
    }
  }

  function autoOrder(): SttEngine[] {
    if (options.provider === "openai" && config.openaiAuth === "chatgpt") {
      return (["groq", "gemini", "openai", "local"] as SttEngine[]).filter((e) => !unavailable.has(e));
    }
    const first = ORDER.find((e) => e === options.provider);
    const order = first ? [first, ...ORDER.filter((e) => e !== first)] : [...ORDER];
    return order.filter((e) => !unavailable.has(e));
  }

  /** The engine that worked goes first. If it has a hiccup the others with a key take this one. */
  const inOrder = () => (working ? [working, ...autoOrder().filter((e) => e !== working)] : autoOrder());

  return {
    get engine() {
      return working;
    },
    async warmUp(): Promise<void> {
      if (localOnly) return;
      for (const engine of config.stt === "auto" ? inOrder() : [config.stt]) {
        if (engine === "local") return;
        // The app refuses this before it connects when the key is missing: nobody hears from a user who did not choose them.
        const headers: Record<string, string> = engine === "gemini" ? { "x-goog-api-key": "{{key:gemini}}" } : { authorization: `Bearer {{key:${engine}}}` };
        try {
          await net.request({ url: base(engine), method: "GET", headers, timeoutMs: 5000 });
          return;
        } catch {} // The next one may have a key.
      }
    },
    async transcribe(pcm: Int16Array): Promise<string> {
      const voiced = isClearlyVoiced(pcm);
      const wav = wavBytes(normalizePcm(pcm), 16000);
      const started = Date.now();
      const deadline = performance.now() + AUTO_DEADLINE_MS + pcm.length / 160;
      /** A blip on the network must not cost the user a repeated command. */
      const again = async (engine: SttEngine, error: unknown, useDeadline = true): Promise<string> => {
        if (!(error instanceof SttError) || !error.retryable || Date.now() - started > 5000) throw error;
        const waitMs = useDeadline ? Math.min(250, Math.max(0, deadline - performance.now())) : 250;
        await new Promise((resolve) => setTimeout(resolve, waitMs));
        if (useDeadline) {
          const remaining = deadline - performance.now();
          if (remaining <= 100) throw error;
          return run(engine, wav, Math.max(1, Math.floor(Math.min(timeoutFor(wav), remaining))), deadline);
        }
        return run(engine, wav);
      };
      if (localOnly) {
        const text = await run("local", wav).catch((error: unknown) => again("local", error, false));
        working = "local";
        return cleanTranscript(text, { voiced });
      }
      if (config.stt !== "auto") {
        const chosen = config.stt;
        const text = await run(chosen, wav).catch((error: unknown) => again(chosen, error, false));
        working = config.stt;
        return cleanTranscript(text, { voiced });
      }
      let firstReal: { engine: SttEngine; error: SttError } | null = null;
      for (const engine of inOrder()) {
        const remaining = deadline - performance.now();
        if (remaining <= 100) break;
        try {
          const text = await run(engine, wav, Math.max(1, Math.floor(Math.min(timeoutFor(wav), remaining))), deadline);
          // A refused key stays refused: remember the one that works. A hiccup does not change the order.
          if (!firstReal?.error.retryable) working = engine;
          return cleanTranscript(text, { voiced });
        } catch (error) {
          const e = error instanceof SttError ? error : new SttError(errorText(error), "retry", true);
          const noKey = /falta a chave de api/i.test(e.message);
          if (noKey || engine === "local") unavailable.add(engine);
          else firstReal ??= { engine, error: e };
        }
      }
      if (firstReal) {
        if (firstReal.error.retryable && deadline - performance.now() > 100) {
          return cleanTranscript(await again(firstReal.engine, firstReal.error), { voiced });
        }
        throw firstReal.error;
      }
      unavailable.clear();
      throw new SttError(
        `Para falar com este modelo falta um serviço de transcrição. Em Configurações, cole uma chave da Groq (grátis), da OpenAI ou do Gemini, ou ligue um Whisper local em ${config.sttEndpoint}. Digitar funciona sem isso.`,
        "settings",
      );
    },
  };
}
