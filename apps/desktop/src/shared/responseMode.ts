import type { AppConfig, ResponseMode } from "./types.ts";

export const RESPONSE_MODE_ORDER: readonly ResponseMode[] = ["both", "voice", "text"];

export const RESPONSE_MODE_LABEL: Record<ResponseMode, string> = {
  both: "Voz + texto",
  voice: "Só voz",
  text: "Só texto",
};

export function nextResponseMode(mode: ResponseMode): ResponseMode {
  const index = RESPONSE_MODE_ORDER.indexOf(mode);
  return RESPONSE_MODE_ORDER[(index + 1) % RESPONSE_MODE_ORDER.length] ?? "both";
}

export function isResponseMode(value: string | null): value is ResponseMode {
  return value === "both" || value === "voice" || value === "text";
}

export function responseModePatch(config: AppConfig, next: ResponseMode): Partial<AppConfig> {
  if (next === "both") {
    return {
      responseMode: "both",
      captions: true,
      ...(config.voiceReplies === "off" ? { voiceReplies: "short" as const } : {}),
    };
  }
  if (next === "voice") {
    return {
      responseMode: "voice",
      captions: false,
      ...(config.voiceReplies === "off" ? { voiceReplies: "short" as const } : {}),
    };
  }
  return { responseMode: "text", captions: true };
}
