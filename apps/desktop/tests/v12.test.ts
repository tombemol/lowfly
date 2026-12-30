import assert from "node:assert/strict";
import { test } from "node:test";
import { createEngineWith, type Deps } from "../src/engine/session.ts";
import { createGeminiBrain, geminiSetup } from "../src/engine/gemini.ts";
import { systemPrompt } from "../src/engine/prompt.ts";
import { TOOLS, toAction } from "../src/engine/tools.ts";
import {
  DEFAULT_CONFIG,
  type Brain,
  type BrainEvents,
  type BrainOptions,
  type Net,
} from "../src/shared/types.ts";

const tick = (ms = 0) => new Promise((resolve) => setTimeout(resolve, ms));

type DisconnectReason = "planned_renewal" | "go_away" | "socket_closed" | "error";
type BrainOptionsWithDisconnect = BrainOptions & { onDisconnect?: (reason: DisconnectReason) => void };

interface FakeSocket {
  sent: string[];
  closeCount: number;
  message(value: unknown): void;
}

function geminiRig() {
  const sockets: FakeSocket[] = [];
  const disconnects: DisconnectReason[] = [];
  const net = {
    socket: async (_url: string, _init: { headers?: Record<string, string>; protocols?: string[] }, onEvent: (event: Parameters<Parameters<Net["socket"]>[2]>[0]) => void) => {
      const socket: FakeSocket = {
        sent: [],
        closeCount: 0,
        message(value) {
          onEvent({ type: "message", text: JSON.stringify(value) });
        },
      };
      const handle = {
        send: (body: string) => socket.sent.push(body),
        close: () => { socket.closeCount += 1; },
      };
      sockets.push(socket);
      onEvent({ type: "open" });
      return handle;
    },
  } as Net;
  const events: BrainEvents = {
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
  const options = {
    model: "gemini-3.8-live",
    voice: null,
    endpoint: null,
    language: "en-US",
    systemPrompt: "Test prompt",
    tools: [],
    events,
    net,
    config: DEFAULT_CONFIG,
    onDisconnect: (reason: DisconnectReason) => disconnects.push(reason),
  } as BrainOptionsWithDisconnect;
  const brain = createGeminiBrain(options);
  return { brain, options, sockets, disconnects };
}

async function settleMicrotasks() {
  for (let i = 0; i < 6; i += 1) await Promise.resolve();
}

async function readyGemini(rig: ReturnType<typeof geminiRig>) {
  await rig.brain.connect();
  rig.sockets[0]!.message({ setupComplete: {} });
}

function setupOf(socket: FakeSocket) {
  const message = JSON.parse(socket.sent[0]!) as { setup: Record<string, unknown> };
  return message.setup;
}

test("Gemini setup uses medium resolution and the 48k/24k compression window", () => {
  const rig = geminiRig();
  const setup = geminiSetup(rig.options, "h-keep").setup as {
    generationConfig: { mediaResolution: string };
    contextWindowCompression: { triggerTokens: string; slidingWindow: { targetTokens: string } };
  };
  assert.equal(setup.generationConfig.mediaResolution, "MEDIA_RESOLUTION_MEDIUM");
  assert.deepEqual(setup.contextWindowCompression, {
    triggerTokens: "48000",
    slidingWindow: { targetTokens: "24000" },
  });
  rig.brain.close();
});

test("Gemini does not reconnect at 30k tokens, renews fresh at 60k, and resumes the handle on goAway", async (t) => {
  t.mock.timers.enable({ apis: ["setInterval", "setTimeout", "Date"] });

  const belowCeiling = geminiRig();
  await readyGemini(belowCeiling);
  belowCeiling.sockets[0]!.message({ sessionResumptionUpdate: { resumable: true, newHandle: "h-keep" } });
  belowCeiling.sockets[0]!.message({ usageMetadata: { promptTokenCount: 30000 } });
  t.mock.timers.tick(6000);
  await settleMicrotasks();
  assert.equal(belowCeiling.sockets.length, 1, "30k tokens must not reconnect while idle");
  assert.deepEqual(belowCeiling.disconnects, []);
  belowCeiling.brain.close();

  const aboveCeiling = geminiRig();
  await readyGemini(aboveCeiling);
  aboveCeiling.sockets[0]!.message({ sessionResumptionUpdate: { resumable: true, newHandle: "h-keep" } });
  aboveCeiling.sockets[0]!.message({ usageMetadata: { promptTokenCount: 60000 } });
  t.mock.timers.tick(6000);
  await settleMicrotasks();
  assert.equal(aboveCeiling.sockets.length, 2, "60k tokens should cause one planned renewal");
  assert.deepEqual(aboveCeiling.disconnects, ["planned_renewal"]);
  const freshSetup = setupOf(aboveCeiling.sockets[1]!);
  assert.equal(Object.hasOwn(freshSetup.sessionResumption as object, "handle"), false, "planned renewal starts without the old handle");
  aboveCeiling.brain.close();

  const goAway = geminiRig();
  await readyGemini(goAway);
  goAway.sockets[0]!.message({ sessionResumptionUpdate: { resumable: true, newHandle: "h-keep" } });
  goAway.sockets[0]!.message({ goAway: { timeLeft: "7s" } });
  t.mock.timers.tick(1);
  await settleMicrotasks();
  assert.deepEqual(goAway.disconnects, ["go_away"]);
  assert.equal(goAway.sockets.length, 2);
  const resumedSetup = setupOf(goAway.sockets[1]!);
  assert.deepEqual(resumedSetup.sessionResumption, { handle: "h-keep" });
  goAway.brain.close();
});

test("click and point_at allow coordinate-only targeting, and look exposes SoM and grid flags", () => {
  const click = TOOLS.find((tool) => tool.name === "click")!;
  const pointAt = TOOLS.find((tool) => tool.name === "point_at")!;
  const look = TOOLS.find((tool) => tool.name === "look")!;
  assert.deepEqual(click.parameters.required, []);
  assert.deepEqual(pointAt.parameters.required, []);
  assert.deepEqual(toAction("click", { x: 500, y: 500 }), {
    kind: "click",
    x: 500,
    y: 500,
    button: "left",
    count: 1,
  });
  const properties = look.parameters.properties as Record<string, { type?: string }>;
  assert.equal(properties.som?.type, "boolean");
  assert.equal(properties.grid?.type, "boolean");
});

test("system prompt explains targetless canvas clicks, SoM for dense UIs, and grid coordinates", () => {
  const prompt = systemPrompt({ config: DEFAULT_CONFIG, providerName: "Gemini", model: "live", desktop: null });
  assert.match(prompt, /unlabel(?:ed|led).{0,120}(?:omit|without|skip|leave out|do not|don't).{0,60}target/i);
  assert.match(prompt, /(?:canvas|board).{0,140}(?:omit|without|skip|leave out|do not|don't).{0,60}target/i);
  assert.match(prompt, /dense.{0,100}som\s*:\s*true/i);
  const gridInstruction = prompt.split("\n").find((line) => /grid\s*:\s*true/i.test(line));
  assert.ok(gridInstruction);
  assert.match(gridInstruction, /(?:x,\s*y|coordinate|0\.\.1000)/i);
});

function sessionRig() {
  let config = { ...DEFAULT_CONFIG, onboarded: true };
  const handlers = new Map<string, (payload: never) => void>();
  const reports: Record<string, unknown>[] = [];
  const observations: Record<string, unknown>[] = [];
  const results: { id: string; name: string; output: Record<string, unknown> }[][] = [];
  const brains: BrainOptionsWithDisconnect[] = [];
  let reads = 0;
  const deps: Deps = {
    shell: {
      configGet: async () => config,
      desktopContext: async () => ({ foreground: null, windows: [], monitor: { width: 100, height: 100, scale: 1 }, monitorCount: 1, browser: null, localTime: "" }),
      appInfo: async () => ({ version: "1.2.0", os: "test" }),
      vaultSummary: async () => null,
      reportSave: async (report: Record<string, unknown>) => { reports.push(report); return { id: "report-1" }; },
      observe: async (options: unknown) => {
        observations.push((options ?? {}) as Record<string, unknown>);
        return {
          jpeg: "anBn",
          width: 100,
          height: 100,
          monitor: 0,
          changed: false,
          items: [{ id: 1, role: "button", name: "Save", x: 50, y: 50, editable: false }],
        };
      },
      readScreen: async () => {
        reads += 1;
        return [{ role: "button", name: "Save", x: 50, y: 50, editable: false }];
      },
      act: async () => ({ ok: true, detail: "done", yielded: false, changed: true, ms: 1 }),
      actCancel: async () => {},
      engineState: async () => {},
      log: async () => {},
    } as unknown as Deps["shell"],
    on: (async (name: string, handler: (payload: never) => void) => { handlers.set(name, handler); return () => {}; }) as Deps["on"],
    net: {} as Net,
    openMic: async () => ({ close() {} }),
    createPlayer: () => ({ enqueue() {}, speak() {}, clear() {}, level: () => 0, chime() {}, playing: false, speakingLocally: false, onIdle() {} }),
    createBrain(options) {
      brains.push(options as BrainOptionsWithDisconnect);
      const brain: Brain = {
        inputRate: 16000,
        attachesImages: true,
        connect: async () => { setTimeout(() => options.events.ready(), 0); },
        sendAudio() {},
        sendFrame() {},
        sendText() {},
        sendToolResults: (batch) => { results.push(batch); },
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
    observations,
    results,
    brains,
    get reads() { return reads; },
    async start() { await engine.start(); await tick(5); },
  };
}

const call = (id: string, name: string, args: Record<string, unknown> = {}) => ({ id, name, args });

test("look with som observes and formats the frame items without reading the screen separately", async () => {
  const rig = sessionRig();
  await rig.start();
  rig.brains[0]!.events.toolCalls([call("look-1", "look", { som: true })]);
  for (let i = 0; i < 100 && rig.results.length === 0; i += 1) await tick(1);

  assert.ok(rig.observations.some((options) => options.som === true));
  assert.equal(rig.reads, 0);
  const items = rig.results[0]?.[0]?.output.items;
  assert.ok(Array.isArray(items));
  assert.match(String(items[0]), /^\[1\]/);
  assert.match(String(items[0]), /Save/);
  rig.engine.stop();
});

test("brain disconnect callback is saved as disconnect telemetry", async () => {
  const rig = sessionRig();
  await rig.start();
  const onDisconnect = rig.brains[0]!.onDisconnect;
  assert.equal(typeof onDisconnect, "function");
  onDisconnect?.("planned_renewal");
  rig.engine.stop();
  await tick(0);

  const report = rig.reports[0]!;
  const totals = report.totals as Record<string, number>;
  const events = report.events as { kind: string; code?: string }[];
  assert.equal(totals.disconnects, 1);
  assert.ok(events.some((event) => event.kind === "socket_closed" && event.code === "planned_renewal"));
});
