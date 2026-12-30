import assert from "node:assert/strict";
import { test } from "node:test";
import { openAiSession } from "../src/engine/openai.ts";
import { createCascadeBrain } from "../src/engine/cascade/index.ts";
import { systemPrompt } from "../src/engine/prompt.ts";
import { createEngineWith, type Deps } from "../src/engine/session.ts";
import {
  DEFAULT_CONFIG,
  type Action,
  type ActResult,
  type AppConfig,
  type Brain,
  type BrainEvents,
  type BrainOptions,
  type Net,
} from "../src/shared/types.ts";

const tick = (ms = 0) => new Promise((resolve) => setTimeout(resolve, ms));
const call = (id: string, name: string, args: Record<string, unknown> = {}) => ({ id, name, args });

const noopEvents: BrainEvents = {
  ready() {},
  userSpeaking() {},
  userText() {},
  modelText() {},
  audio() {},
  interrupted() {},
  toolCalls() {},
  toolCancelled() {},
  turnEnd() {},
  usage() {},
  failed() {},
};

function sessionRig(
  patch: Partial<AppConfig> = {},
  overrides: {
    act?: (action: Action) => Promise<ActResult> | ActResult;
    actCancel?: () => Promise<void> | void;
  } = {},
) {
  const config: AppConfig = { ...DEFAULT_CONFIG, onboarded: true, ...patch };
  const handlers = new Map<string, (payload: never) => void>();
  const reports: Record<string, unknown>[] = [];
  const results: { id: string; name: string; output: Record<string, unknown> }[][] = [];
  const brains: BrainOptions[] = [];
  const sentTexts: string[] = [];
  let enqueued = 0;
  let enqueuedEncoded = 0;
  let spoken = 0;
  let edgeCalls = 0;
  let actCancelCalls = 0;

  const deps: Deps = {
    shell: {
      configGet: async () => config,
      desktopContext: async () => ({
        foreground: null,
        windows: [],
        monitor: { width: 1000, height: 1000, scale: 1 },
        monitorCount: 1,
        browser: null,
        localTime: "",
      }),
      appInfo: async () => ({ version: "1.3.0", os: "test" }),
      vaultSummary: async () => null,
      reportSave: async (report: Record<string, unknown>) => {
        reports.push(report);
        return { id: "report-1" };
      },
      ttsEdgeSpeak: async (text: string) => {
        edgeCalls += 1;
        return { audioBase64: Buffer.from(text).toString("base64"), mime: "audio/mpeg" };
      },
      observe: async () => ({
        jpeg: "anBn",
        width: 1000,
        height: 1000,
        monitor: 0,
        changed: true,
        items: [],
      }),
      readScreen: async () => [],
      act: async (action: Action) => {
        if (overrides.act) return overrides.act(action);
        return { ok: true, detail: "done", yielded: false, changed: true, ms: 1 };
      },
      actCancel: async () => {
        actCancelCalls += 1;
        await overrides.actCancel?.();
      },
      engineState: async () => {},
      log: async () => {},
    } as unknown as Deps["shell"],
    on: (async (name: string, handler: (payload: never) => void) => {
      handlers.set(name, handler);
      return () => {};
    }) as Deps["on"],
    net: {} as Net,
    openMic: async () => ({ close() {} }),
    createPlayer: () => ({
      enqueue: () => {
        enqueued += 1;
      },
      enqueueEncoded: async () => {
        enqueuedEncoded += 1;
      },
      speak: () => {
        spoken += 1;
      },
      clear() {},
      level: () => 0,
      chime() {},
      playing: false,
      speakingLocally: false,
      onIdle() {},
    }),
    createBrain(options) {
      brains.push(options);
      const brain: Brain = {
        inputRate: 16000,
        attachesImages: true,
        connect: async () => {
          setTimeout(() => options.events.ready(), 0);
        },
        sendAudio() {},
        sendFrame() {},
        sendText(text) {
          sentTexts.push(text);
        },
        sendToolResults: (batch) => {
          results.push(batch);
        },
        interrupt() {},
        close() {},
      };
      return brain;
    },
  };

  const engine = createEngineWith(deps);
  return {
    engine,
    reports,
    results,
    brains,
    sentTexts,
    get enqueued() {
      return enqueued;
    },
    get enqueuedEncoded() {
      return enqueuedEncoded;
    },
    get spoken() {
      return spoken;
    },
    get edgeCalls() {
      return edgeCalls;
    },
    get actCancelCalls() {
      return actCancelCalls;
    },
    async start() {
      await engine.start();
      await tick(5);
    },
  };
}

async function waitForResults(rig: ReturnType<typeof sessionRig>, expectedCount: number) {
  for (let i = 0; i < 100 && rig.results.length < expectedCount; i += 1) await tick(1);
  assert.ok(rig.results.length >= expectedCount, `expected at least ${expectedCount} tool result batches, got ${rig.results.length}`);
}

test("DEFAULT_CONFIG defaults responseMode to both", () => {
  assert.equal(DEFAULT_CONFIG.responseMode, "both");
});

test("openAiSession sets output_modalities to text in text mode and audio in both and voice modes", () => {
  const optionsFor = (responseMode: AppConfig["responseMode"]): BrainOptions => ({
    model: "gpt-realtime-2.1",
    voice: null,
    endpoint: null,
    language: "pt-BR",
    systemPrompt: "Test prompt",
    tools: [],
    events: noopEvents,
    net: {} as Net,
    config: { ...DEFAULT_CONFIG, responseMode },
  });

  const textSession = openAiSession(optionsFor("text")).session as {
    output_modalities: string[];
    audio: { output?: unknown };
  };
  const bothSession = openAiSession(optionsFor("both")).session as {
    output_modalities: string[];
    audio: { output?: unknown };
  };
  const voiceSession = openAiSession(optionsFor("voice")).session as {
    output_modalities: string[];
    audio: { output?: unknown };
  };

  assert.deepEqual(textSession.output_modalities, ["text"]);
  assert.equal(textSession.audio.output, undefined);
  assert.deepEqual(bothSession.output_modalities, ["audio"]);
  assert.ok(bothSession.audio.output);
  assert.deepEqual(voiceSession.output_modalities, ["audio"]);
  assert.ok(voiceSession.audio.output);
});

test("systemPrompt includes distinct guidance for text-only and voice-only response modes", () => {
  const bothPrompt = systemPrompt({
    config: { ...DEFAULT_CONFIG, responseMode: "both" },
    providerName: "Gemini",
    model: "live",
    desktop: null,
  });
  const textPrompt = systemPrompt({
    config: { ...DEFAULT_CONFIG, responseMode: "text" },
    providerName: "Gemini",
    model: "live",
    desktop: null,
  });
  const voicePrompt = systemPrompt({
    config: { ...DEFAULT_CONFIG, responseMode: "voice" },
    providerName: "Gemini",
    model: "live",
    desktop: null,
  });

  assert.notEqual(textPrompt, bothPrompt);
  assert.notEqual(voicePrompt, bothPrompt);
  assert.notEqual(textPrompt, voicePrompt);

  const bothLines = new Set(bothPrompt.split("\n"));
  const textDelta = textPrompt
    .split("\n")
    .filter((line) => !bothLines.has(line))
    .join("\n");
  const voiceDelta = voicePrompt
    .split("\n")
    .filter((line) => !bothLines.has(line))
    .join("\n");

  assert.match(textDelta, /text|written|silent|quiet|no voice|no audio/i);
  assert.match(voiceDelta, /voice|spoken|audio|speak/i);
  assert.notEqual(textDelta, voiceDelta);
});

test("createEngineWith in text mode suppresses both audio(pcm) and speak(text) playback", async () => {
  const textRig = sessionRig({ responseMode: "text", voiceReplies: "normal" });
  await textRig.start();
  textRig.brains[0]!.events.audio(new Int16Array([120, -120, 60]));
  textRig.brains[0]!.events.speak?.("Tudo pronto na tela.");
  await tick(20);

  assert.equal(textRig.enqueued, 0);
  assert.equal(textRig.enqueuedEncoded, 0);
  assert.equal(textRig.spoken, 0);
  assert.equal(textRig.edgeCalls, 0);
  textRig.engine.stop();

  const bothRig = sessionRig({ responseMode: "both", voiceReplies: "normal" });
  await bothRig.start();
  bothRig.brains[0]!.events.audio(new Int16Array([120, -120, 60]));
  bothRig.brains[0]!.events.speak?.("Tudo pronto na tela.");
  await tick(20);

  assert.equal(bothRig.enqueued, 1);
  assert.ok(bothRig.enqueuedEncoded + bothRig.spoken + bothRig.edgeCalls >= 1);
  bothRig.engine.stop();
});

test("createEngineWith separates coordinateClicks from pointFallbacks and excludes wait/highlight from unchangedActions", async () => {
  const rig = sessionRig({}, {
    act: (action) => {
      if (action.kind === "click" && !action.target) {
        return {
          ok: true,
          detail: "clicked coordinate",
          hit: { name: "", role: "point", source: "point", x: 400, y: 300 },
          yielded: false,
          changed: true,
          ms: 4,
        };
      }
      if (action.kind === "click" && action.target) {
        return {
          ok: true,
          detail: "fallback click",
          hit: { name: action.target, role: "button", source: "point", x: 500, y: 500 },
          yielded: false,
          changed: true,
          ms: 4,
        };
      }
      if (action.kind === "wait") {
        return { ok: true, detail: "waited", hit: null, yielded: false, changed: false, ms: 10 };
      }
      if (action.kind === "highlight") {
        return {
          ok: true,
          detail: "highlighted",
          hit: { name: "Menu", role: "button", source: "uia", x: 200, y: 200 },
          yielded: false,
          changed: false,
          ms: 4,
        };
      }
      if (action.kind === "drag") {
        return {
          ok: true,
          detail: "dragged fallback",
          hit: { name: action.from.target ?? "", role: "point", source: "point", x: 100, y: 100 },
          yielded: false,
          changed: true,
          ms: 4,
        };
      }
      return { ok: true, detail: "pressed", hit: null, yielded: false, changed: false, ms: 4 };
    },
  });

  await rig.start();
  const events = rig.brains[0]!.events;

  events.toolCalls([call("c-coord", "click", { x: 400, y: 300 })]);
  await waitForResults(rig, 1);

  events.toolCalls([call("c-fallback", "click", { target: "Enviar", x: 500, y: 500 })]);
  await waitForResults(rig, 2);

  events.toolCalls([call("w-1", "wait", { seconds: 0.5 })]);
  await waitForResults(rig, 3);

  events.toolCalls([call("h-1", "point_at", { target: "Menu", x: 200, y: 200, note: "Aqui" })]);
  await waitForResults(rig, 4);

  events.toolCalls([call("k-1", "press_keys", { keys: "enter" })]);
  await waitForResults(rig, 5);

  events.toolCalls([call("d-1", "drag", { from_target: "Arquivo", from_x: 100, from_y: 100, to_x: 300, to_y: 300 })]);
  await waitForResults(rig, 6);

  rig.engine.stop();
  await tick(0);

  const report = rig.reports[0]!;
  const totals = report.totals as Record<string, number>;
  assert.equal(totals.coordinateClicks, 1);
  assert.equal(totals.pointFallbacks, 2);
  assert.equal(totals.unchangedActions, 1);
});

test("createCascadeBrain supports live setResponseMode between text and voice", async () => {
  const spoken: string[] = [];
  const brain = createCascadeBrain({
    provider: "ollama",
    model: "test-model",
    voice: null,
    endpoint: "http://127.0.0.1:11434/v1",
    language: "pt-BR",
    systemPrompt: "Test",
    tools: [],
    net: {
      socket: async () => { throw new Error("unexpected socket"); },
      request: async () => ({ status: 200, headers: {}, body: "{}" }),
      stream: async (_req, onChunk) => {
        setTimeout(() => {
          onChunk({ type: "head", status: 200 });
          onChunk({ type: "chunk", text: `data: ${JSON.stringify({ choices: [{ delta: { content: "Pronto na tela." } }] })}\n\n` });
          onChunk({ type: "chunk", text: "data: [DONE]\n\n" });
          onChunk({ type: "end" });
        }, 0);
        return { cancel() {} };
      },
    },
    config: { ...DEFAULT_CONFIG, provider: "ollama", responseMode: "both" },
    events: { ...noopEvents, speak: (text) => { spoken.push(text); } },
  });
  await brain.connect();
  brain.setResponseMode?.("text");
  brain.sendText("teste");
  await tick(20);
  assert.equal(spoken.length, 0);

  brain.setResponseMode?.("both");
  brain.sendText("teste dois");
  await tick(20);
  assert.equal(spoken.length, 1);
  brain.close();
});

test("createEngineWith deduplicates active toolCancelled IDs and avoids stop-correction phrasing for cancelled wait", async () => {
  let resolveWait: ((result: ActResult) => void) | null = null;
  const rig = sessionRig({}, {
    act: (action) => {
      if (action.kind === "wait") {
        return new Promise<ActResult>((resolve) => {
          resolveWait = resolve;
        });
      }
      return { ok: true, detail: "clicked", yielded: false, changed: true, ms: 2 };
    },
    actCancel: () => {
      resolveWait?.({ ok: false, detail: "cancelled", yielded: false, changed: false, ms: 5 });
      resolveWait = null;
    },
  });
  await rig.start();
  const events = rig.brains[0]!.events;
  events.toolCalls([call("wait-dup", "wait", { seconds: 5 })]);
  for (let i = 0; i < 50 && !resolveWait; i += 1) await tick(1);
  events.toolCancelled(["wait-dup", "wait-dup"]);
  events.toolCancelled(["wait-dup"]);
  assert.equal(rig.actCancelCalls, 1);
  await tick(10);
  rig.engine.stop();
  await tick(0);
  const report = rig.reports[0]!;
  const totals = report.totals as Record<string, number>;
  assert.equal(totals.actionCancellations, 1);
  assert.ok(rig.sentTexts.some((text) => text.includes("interrupted by sound")), "expected neutral tellCut message");
  assert.ok(!rig.sentTexts.some((text) => text.includes("interrupted to stop")), "must not claim user asked to stop");
});

test("createEngineWith cancels an active wait immediately on toolCancelled and ignores stale cancellation IDs", async () => {
  let resolveWait: ((result: ActResult) => void) | null = null;
  const rig = sessionRig({}, {
    act: (action) => {
      if (action.kind === "wait") {
        return new Promise<ActResult>((resolve) => {
          resolveWait = resolve;
        });
      }
      return { ok: true, detail: "clicked", yielded: false, changed: true, ms: 2 };
    },
    actCancel: () => {
      resolveWait?.({ ok: false, detail: "cancelled", yielded: false, changed: false, ms: 5 });
      resolveWait = null;
    },
  });

  await rig.start();
  const events = rig.brains[0]!.events;

  events.toolCalls([call("wait-active", "wait", { seconds: 5 })]);
  for (let i = 0; i < 50 && !resolveWait; i += 1) await tick(1);
  assert.ok(resolveWait, "wait action should be active before toolCancelled");

  events.toolCancelled(["wait-active"]);
  assert.equal(rig.actCancelCalls, 1);
  await tick(10);

  events.toolCalls([call("click-done", "click", { target: "OK", x: 100, y: 100 })]);
  await waitForResults(rig, 1);

  events.toolCancelled(["click-done", "stale-unknown-id"]);
  await tick(5);
  assert.equal(rig.actCancelCalls, 1);

  rig.engine.stop();
  await tick(0);

  const report = rig.reports[0]!;
  const totals = report.totals as Record<string, number>;
  assert.equal(totals.actionCancellations, 1);
});
