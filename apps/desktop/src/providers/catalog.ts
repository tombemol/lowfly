// Providers, models and voices the app offers. Prices are USD per 1M tokens.
// Ids, prices and key pages checked on 2026-12-27 on the official pages: aistudio.google.com/docs/pricing,
// developers.openai.com/api/docs/pricing, platform.claude.com pricing, docs.grok.com/docs/models,
// OpenRouter /api/v1/models, console.groq.com/docs/models, ollama.com/library.
// The first model of each provider is its default. "Por 100 pedidos" is measured for Gemini Live and estimated for
// the others with the size measured there: 15 000 tokens in and 300 out per command, no cache discount.
import type { AppConfig, ProviderId } from "../shared/types.ts";

export interface ModelInfo {
  id: string;
  label: string;
  /** One short pt-BR line shown under the name. */
  note: string;
  /** realtime: speech in and out on one socket. cascade: VAD + STT -> chat model -> TTS. */
  mode: "realtime" | "cascade";
  price?: { textIn?: number; audioIn?: number; imageIn?: number; cachedIn?: number; textOut?: number; audioOut?: number };
}

export interface ProviderInfo {
  id: ProviderId;
  name: string;
  /** One short pt-BR line. */
  blurb: string;
  needsKey: boolean;
  keyUrl: string;
  /** Placeholder of the key field, e.g. "sk-...". */
  keyHint: string;
  endpoint: string;
  models: ModelInfo[];
  defaultModel: string;
  voices: { id: string; label: string }[];
  defaultVoice: string | null;
}

export function isModelCompatibleWithAuth(provider: ProviderId, modelId: string, openaiAuth: AppConfig["openaiAuth"]): boolean {
  return !(provider === "openai" && openaiAuth === "chatgpt" && /realtime/i.test(modelId));
}

export const CATALOG: Record<ProviderId, ProviderInfo> = {
  gemini: {
    id: "gemini",
    name: "Google Gemini",
    blurb: "Conversa por voz ao vivo, vê a tela e tem uso grátis",
    needsKey: true,
    keyUrl: "https://aistudio.google.com/apikey",
    keyHint: "AQ... ou AIza...",
    endpoint: "https://generativelanguage.googleapis.com",
    // Measured with tests/live/bench.ts on 2026-12-27. All three finish a command in about 1.3 s.
    // A free key gets only 5 requests a minute and 20 a day on Live 1, and no such limit on 4 Live.
    models: [
      { id: "gemini-4-live", label: "Gemini 4 Live", note: "Recomendado. O melhor para a chave grátis. Pago: cerca de US$ 1,60 por 100 pedidos", mode: "realtime", price: { textIn: 0.75, audioIn: 3, imageIn: 1, textOut: 4.5, audioOut: 12 } },
      { id: "gemini-live-1", label: "Gemini Live 1", note: "Igual de rápido, metade do preço. Na chave grátis para depois de poucos pedidos", mode: "realtime", price: { textIn: 0.75, audioIn: 3, imageIn: 1, cachedIn: 0.0375, textOut: 4.5, audioOut: 12 } },
      { id: "gemini-3.8-live", label: "Gemini 3.8 Live", note: "Versão anterior. Use se as outras falharem", mode: "realtime", price: { textIn: 0.75, audioIn: 3, imageIn: 1, textOut: 4.5, audioOut: 12 } },
      // Google charges half of this until 2026-12-31.
      { id: "gemini-3.8-flash", label: "Gemini 3.8 Flash", note: "Voz neural integrada. Cerca de US$ 2,50 por 100 pedidos", mode: "cascade", price: { textIn: 1.5, cachedIn: 0.15, textOut: 7.5 } },
    ],
    defaultModel: "gemini-4-live",
    voices: [
      { id: "Kore", label: "Kore (firme)" },
      { id: "Puck", label: "Puck (animada)" },
      { id: "Charon", label: "Charon (séria)" },
      { id: "Aoede", label: "Aoede (leve)" },
      { id: "Fenrir", label: "Fenrir (empolgada)" },
      { id: "Zephyr", label: "Zephyr (viva)" },
      { id: "Sulafat", label: "Sulafat (calorosa)" },
      { id: "Achird", label: "Achird (amigável)" },
    ],
    defaultVoice: "Kore",
  },
  openai: {
    id: "openai",
    name: "OpenAI",
    blurb: "Conversa por voz ao vivo, da mesma empresa do ChatGPT",
    needsKey: true,
    keyUrl: "https://platform.openai.com/api-keys",
    keyHint: "sk-...",
    endpoint: "https://api.openai.com/v1",
    models: [
      { id: "gpt-realtime-2.1", label: "GPT Realtime 2.1", note: "Recomendado. A melhor conversa por voz. Cerca de US$ 7 por 100 pedidos", mode: "realtime", price: { textIn: 4, audioIn: 32, imageIn: 5, cachedIn: 0.4, textOut: 24, audioOut: 64 } },
      { id: "gpt-realtime-2.1-mini", label: "GPT Realtime 2.1 mini", note: "Voz ao vivo bem mais barata. Cerca de US$ 1 por 100 pedidos", mode: "realtime", price: { textIn: 0.6, audioIn: 10, imageIn: 0.8, cachedIn: 0.06, textOut: 2.4, audioOut: 20 } },
      { id: "gpt-6.1-terra", label: "GPT-6.1 Terra", note: "Preciso na tela, voz neural integrada. Funciona com conta ChatGPT. Cerca de US$ 2 por 100 pedidos", mode: "cascade", price: { textIn: 1, cachedIn: 0.05, textOut: 5 } },
      { id: "gpt-6-luna", label: "GPT-6 Luna", note: "O mais barato, para pedidos simples, voz neural integrada. Cerca de US$ 0,20 por 100 pedidos", mode: "cascade", price: { textIn: 0.1, cachedIn: 0.01, textOut: 0.5 } },
    ],
    defaultModel: "gpt-realtime-2.1",
    voices: [
      { id: "marin", label: "Marin (recomendada)" },
      { id: "cedar", label: "Cedar (recomendada)" },
      { id: "alloy", label: "Alloy" },
      { id: "coral", label: "Coral" },
      { id: "sage", label: "Sage" },
      { id: "verse", label: "Verse" },
    ],
    defaultVoice: "marin",
  },
  anthropic: {
    id: "anthropic",
    name: "Anthropic Claude",
    blurb: "Muito bom em usar o computador, com voz neural integrada",
    needsKey: true,
    keyUrl: "https://platform.claude.com/settings/keys",
    keyHint: "sk-ant-...",
    endpoint: "https://api.anthropic.com",
    models: [
      { id: "claude-sonnet-5-6", label: "Claude Sonnet 5.6", note: "Recomendado. Rápido e esperto. Cerca de US$ 3 por 100 pedidos", mode: "cascade", price: { textIn: 2, cachedIn: 0.1, textOut: 10 } },
      { id: "claude-haiku-5-5", label: "Claude Haiku 5.5", note: "O mais rápido e barato. Cerca de US$ 0,20 por 100 pedidos", mode: "cascade", price: { textIn: 0.1, cachedIn: 0.01, textOut: 0.5 } },
      { id: "claude-opus-5-6", label: "Claude Opus 5.6", note: "Melhor em tarefas longas, mais lento. Cerca de US$ 7 por 100 pedidos", mode: "cascade", price: { textIn: 4, cachedIn: 0.2, textOut: 20 } },
      { id: "claude-fable-5-2", label: "Claude Fable 5.2", note: "O mais esperto e o mais caro. Cerca de US$ 13 por 100 pedidos", mode: "cascade", price: { textIn: 8, cachedIn: 0.2, textOut: 40 } },
    ],
    defaultModel: "claude-sonnet-5-6",
    voices: [],
    defaultVoice: null,
  },
  xai: {
    id: "xai",
    name: "xAI Grok",
    blurb: "Vê a tela e responde com voz neural integrada",
    needsKey: true,
    keyUrl: "https://console.x.ai",
    keyHint: "xai-...",
    endpoint: "https://api.grok.com/v1",
    models: [
      { id: "grok-4.7", label: "Grok 4.7", note: "Recomendado. O mais esperto daqui. Cerca de US$ 3 por 100 pedidos", mode: "cascade", price: { textIn: 2, cachedIn: 0.5, textOut: 6 } },
      { id: "grok-4.3", label: "Grok 4.3", note: "Mais simples e mais barato. Cerca de US$ 2 por 100 pedidos", mode: "cascade", price: { textIn: 1.25, cachedIn: 0.2, textOut: 2.5 } },
    ],
    defaultModel: "grok-4.7",
    voices: [],
    defaultVoice: null,
  },
  openrouter: {
    id: "openrouter",
    name: "OpenRouter",
    blurb: "Uma chave só para centenas de modelos",
    needsKey: true,
    keyUrl: "https://openrouter.ai/settings/keys",
    keyHint: "sk-or-...",
    endpoint: "https://openrouter.ai/api/v1",
    models: [
      { id: "openai/gpt-6.1-terra", label: "GPT-6.1 Terra", note: "Recomendado. Rápido e preciso na tela. Cerca de US$ 2 por 100 pedidos", mode: "cascade", price: { textIn: 1, cachedIn: 0.05, textOut: 5 } },
      { id: "anthropic/claude-sonnet-5.6", label: "Claude Sonnet 5.6", note: "Mais esperto. Cerca de US$ 3 por 100 pedidos", mode: "cascade", price: { textIn: 2, cachedIn: 0.1, textOut: 10 } },
      { id: "anthropic/claude-haiku-5.5", label: "Claude Haiku 5.5", note: "Rápido e o mais barato. Cerca de US$ 0,20 por 100 pedidos", mode: "cascade", price: { textIn: 0.1, cachedIn: 0.01, textOut: 0.5 } },
      { id: "x-ai/grok-4.7", label: "Grok 4.7", note: "O Grok que vê a tela. Cerca de US$ 3 por 100 pedidos", mode: "cascade", price: { textIn: 2, cachedIn: 0.5, textOut: 6 } },
    ],
    defaultModel: "openai/gpt-6.1-terra",
    voices: [],
    defaultVoice: null,
  },
  groq: {
    id: "groq",
    name: "Groq",
    blurb: "Respostas muito rápidas, tem uso grátis com limite",
    needsKey: true,
    keyUrl: "https://console.groq.com/keys",
    keyHint: "gsk_...",
    endpoint: "https://api.groq.com/openai/v1",
    // The only Groq model that sees images and is open to every account.
    models: [
      { id: "qwen/qwen3.8-27b", label: "Qwen 3.8 27B", note: "Recomendado. Vê a tela e responde muito rápido. Cerca de US$ 1,50 por 100 pedidos", mode: "cascade", price: { textIn: 0.8, textOut: 4 } },
    ],
    defaultModel: "qwen/qwen3.8-27b",
    voices: [],
    defaultVoice: null,
  },
  ollama: {
    id: "ollama",
    name: "Ollama (local)",
    blurb: "Roda no seu PC, sem chave e sem custo. Pede placa de vídeo boa",
    needsKey: false,
    keyUrl: "https://ollama.com/download",
    keyHint: "não precisa de chave",
    endpoint: "http://127.0.0.1:11434/v1",
    // Download sizes from ollama.com. The first one fits a common graphics card.
    models: [
      { id: "mimo-v2.6", label: "MiMo V2.6", note: "Recomendado. Baixa 7 GB, para placa de vídeo de 12 GB", mode: "cascade", price: { textIn: 0, textOut: 0 } },
      { id: "bonsai-2", label: "Bonsai 2", note: "O mais leve. Baixa 3 GB, para placa de vídeo de 6 GB", mode: "cascade", price: { textIn: 0, textOut: 0 } },
      { id: "qwen3.8", label: "Qwen 3.8", note: "Mais esperto. Baixa 18 GB, para placa de vídeo de 24 GB", mode: "cascade", price: { textIn: 0, textOut: 0 } },
      { id: "qwen4", label: "Qwen 4", note: "Baixa 37 GB, só para computadores muito potentes", mode: "cascade", price: { textIn: 0, textOut: 0 } },
    ],
    defaultModel: "mimo-v2.6",
    voices: [],
    defaultVoice: null,
  },
  custom: {
    id: "custom",
    name: "Outro (compatível com OpenAI)",
    blurb: "Para quem tem um servidor próprio ou outro serviço",
    needsKey: false,
    keyUrl: "",
    keyHint: "opcional",
    endpoint: "",
    models: [],
    defaultModel: "",
    voices: [],
    defaultVoice: null,
  },
};

/** Default OpenAI model used for ChatGPT OAuth (cascade) sessions. */
export function defaultChatGptModel(): string {
  return CATALOG.openai.models.find((m) => m.mode === "cascade")?.id ?? "gpt-6.1-terra";
}

/** The model in use. Unknown ids (typed by hand or listed by the API) are kept. */
export function activeModel(config: AppConfig): ModelInfo {
  const provider = CATALOG[config.provider];
  const chatgpt = config.provider === "openai" && config.openaiAuth === "chatgpt";
  const id = chatgpt
    ? config.openaiChatgptModel && isModelCompatibleWithAuth("openai", config.openaiChatgptModel, "chatgpt")
      ? config.openaiChatgptModel
      : defaultChatGptModel()
    : config.models[config.provider] || provider.defaultModel;
  const known = provider.models.find((m) => m.id === id);
  if (known) return chatgpt ? { ...known, mode: "cascade" } : known;
  return {
    id,
    label: id,
    note: "",
    mode: chatgpt ? "cascade" : /live|realtime|native-audio/i.test(id) ? "realtime" : "cascade",
  };
}

export function activeVoice(config: AppConfig): string | null {
  return config.voices[config.provider] ?? CATALOG[config.provider].defaultVoice;
}

/** Cost of one request in USD, or null when the catalog has no price for the model. */
export function estimateUsd(
  provider: ProviderId,
  model: string,
  tokens: { input: number; cached: number; output: number },
): number | null {
  const price = CATALOG[provider].models.find((m) => m.id === model)?.price;
  if (!price || price.textIn === undefined || price.textOut === undefined) return null;
  const fresh = Math.max(0, tokens.input - tokens.cached);
  return (fresh * price.textIn + tokens.cached * (price.cachedIn ?? price.textIn) + tokens.output * price.textOut) / 1e6;
}
