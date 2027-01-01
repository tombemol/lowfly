import { activeModel } from "../providers/catalog.ts";
import { net, on, shell } from "../shared/bridge.ts";
import type { Brain, BrainOptions, Engine, ProviderId } from "../shared/types.ts";
import { openMic, Player } from "./audio.ts";
import { createCascadeBrain } from "./cascade/index.ts";
import { createGeminiBrain } from "./gemini.ts";
import { createOpenAiBrain } from "./openai.ts";
import { createEngineWith } from "./session.ts";

export function createBrain(
  options: BrainOptions & {
    provider: ProviderId;
    vadThresholdDb?: number;
    onLocalReflex?: (text: string) => boolean;
  },
): Brain {
  const cascadeOptions = {
    ...options,
    vadThresholdDb: options.vadThresholdDb ?? options.config.vadThresholdDb,
    ...(options.onLocalReflex ? { onLocalReflex: options.onLocalReflex } : {}),
  };
  if (options.provider === "openai" && options.config.openaiAuth === "chatgpt") {
    return createCascadeBrain(cascadeOptions);
  }
  if (activeModel(options.config).mode === "cascade") {
    return createCascadeBrain(cascadeOptions);
  }
  return options.provider === "gemini" ? createGeminiBrain(options) : createOpenAiBrain(options);
}

export function createEngine(): Engine {
  return createEngineWith({ shell, on, net, openMic, createPlayer: () => new Player(), createBrain });
}
