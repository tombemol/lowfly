// The real session.ts (and, when asked, the real gemini.ts) on a fake Windows that behaves like the Rust side,
// on a virtual clock: countdowns and pauses take no real time, and a busy machine changes nothing.
import assert from "node:assert/strict";
import { afterEach, beforeEach, mock } from "node:test";
import { createGeminiBrain } from "../src/engine/gemini.ts";
import { createEngineWith } from "../src/engine/session.ts";
import { DEFAULT_CONFIG } from "../src/shared/types.ts";

beforeEach(() => mock.timers.enable({ apis: ["setTimeout", "setInterval", "Date"], now: 1_000_000 }));
afterEach(() => mock.timers.reset());

export async function sleep(ms: number) {
  let left = ms;
  do {
    mock.timers.tick(Math.min(5, left));
    await new Promise((resolve) => setImmediate(resolve));
  } while ((left -= 5) > 0);
}

export async function until(check: () => unknown, ms = 2000, what = "condition") {
  for (let waited = 0; !check(); waited += 5) {
    if (waited >= ms) assert.fail(`timeout: ${what}`);
    await sleep(5);
  }
}

export type Act = Record<string, any> & { kind: string };
interface RigOptions {
  config?: Record<string, unknown>;
  /** What the hands answer, on top of a normal success. */
  act?: (action: Act) => Record<string, unknown> | undefined;
  /** How long each action takes. */
  actMs?: number;
  /** The real Gemini brain, with the test as the server. Otherwise the test emits the brain events. */
  gemini?: boolean;
  brainPatch?: Record<string, unknown>;
  windows?: { title: string; process: string }[];
}

export function rig(options: RigOptions = {}) {
  let config = { ...DEFAULT_CONFIG, onboarded: true, memoryEnabled: false, ...options.config };
  const handlers = new Map<string, (payload: any) => void>();
  const screen = { version: 1, foreground: { title: "Google - Opera", process: "opera.exe", hwnd: 11 } };
  const log = {
    acts: [] as Act[],
    results: [] as any[][],
    texts: [] as string[],
    lines: [] as string[],
    inserted: [] as string[],
    reports: [] as any[],
    brains: [] as any[],
    sent: [] as any[],
    frames: 0,
    cancels: 0,
    played: 0,
  };
  let phase = "off";
  let frameId = 0;
  let sentVersion = 0;
  const frame = (ifChanged = false) => {
    const changed = screen.version !== sentVersion;
    const send = !ifChanged || changed;
    if (send) {
      frameId += 1;
      sentVersion = screen.version;
    }
    return { jpeg: send ? "anBn" : null, width: 1600, height: 900, monitor: 0, frameId, changed };
  };

  // act.rs: one action at a time; a cancel reaches the running and the waiting ones.
  const running = new Set<() => void>();
  let queue: Promise<unknown> = Promise.resolve();
  const cancelAll = () => running.forEach((cancel) => cancel());
  const act = (action: Act) => {
    let cancelled = false;
    let wake = () => {};
    const cancel = () => {
      cancelled = true;
      wake();
    };
    running.add(cancel);
    const mine = queue.then(async () => {
      const base = { ok: true, detail: "done", yielded: false, changed: true, ms: 5, window: screen.foreground.title, hit: null };
      const stop = { ...base, ok: false, changed: false, detail: "cancelled: nothing more was done", reasonCode: "cancelled" };
      try {
        if (cancelled) return stop;
        log.acts.push(action);
        await new Promise<void>((resolve) => {
          const timer = setTimeout(resolve, options.actMs ?? 1);
          wake = () => {
            clearTimeout(timer);
            resolve();
          };
        });
        if (cancelled) return stop;
        const own: any = options.act?.(action) ?? {};
        const result = { ...base, ...own, ...(own.risk ? { ok: false, changed: false } : {}) };
        if (result.ok && result.changed) screen.version += 1;
        return result;
      } finally {
        running.delete(cancel);
      }
    });
    queue = mine.catch(() => {});
    return mine;
  };

  const shell: Record<string, any> = {
    configGet: async () => config,
    desktopContext: async () => ({
      foreground: screen.foreground,
      windows: options.windows ?? [screen.foreground],
      monitor: { width: 1920, height: 1080, scale: 1 },
      monitorCount: 1,
      browser: "Opera",
      localTime: "agora",
    }),
    appInfo: async () => ({ version: "test", os: "test", elevated: false, configPath: "", logPath: "" }),
    observe: async (o: any) => frame(o?.ifChanged),
    act,
    actAndObserve: async (action: Act) => {
      const result: any = await act(action);
      if (result.ok && !result.yielded) result.finalFrame = frame();
      return result;
    },
    actCancel: async () => {
      log.cancels += 1;
      cancelAll();
    },
    snapshotUia: async () => ({ frameId: ++frameId, monitor: 0, width: 1920, height: 1080, items: [], ms: 1 }),
    readScreen: async () => [],
    engineState: async (next: string) => {
      phase = next;
      if (phase === "off" || phase === "error") cancelAll();
    },
    guardStatus: async () => ({ hooked: phase !== "off" && phase !== "error", lastError: null }),
    foregroundHwnd: async () => screen.foreground.hwnd,
    dictateInsert: async (text: string) => {
      log.inserted.push(text);
      return { ok: true, inserted: true, focusedWindow: screen.foreground.title, reason: null };
    },
    clipboardRead: async () => ({ text: "segredo", truncated: false }),
    clipboardWrite: async () => {},
    reportSave: async (input: any) => {
      log.reports.push(input);
      return {};
    },
    vaultSummary: async () => null,
    log: async (level: string, message: string) => void log.lines.push(`${level} ${message}`),
  };

  let server: ((event: any) => void) | null = null;
  const net = {
    socket: async (_url: string, _init: unknown, onEvent: (event: any) => void) => {
      server = onEvent;
      setTimeout(() => onEvent({ type: "open" }), 0);
      return { send: (text: string) => void log.sent.push(JSON.parse(text)), close: () => {} };
    },
    request: async () => ({ status: 200, headers: {}, body: "" }),
    stream: async () => ({ cancel() {} }),
  };

  let onChunk: (pcm: Int16Array, loudness: number) => void = () => {};
  const deps: any = {
    shell,
    on: async (name: string, handler: (payload: any) => void) => {
      handlers.set(name, handler);
      return () => {};
    },
    net,
    openMic: async (_id: unknown, _rate: number, chunk: typeof onChunk) => {
      onChunk = chunk;
      return { close() {} };
    },
    createPlayer: () => ({
      enqueue: () => void (log.played += 1),
      speak() {},
      clear() {},
      level: () => 0,
      chime() {},
      playing: false,
      speakingLocally: false,
      onIdle() {},
    }),
    createBrain(brainOptions: any) {
      log.brains.push(brainOptions);
      const brain: any = options.gemini
        ? createGeminiBrain(brainOptions)
        : {
            inputRate: 16000,
            attachesImages: true,
            connect: async () => void setTimeout(() => brainOptions.events.ready(), 1),
            sendAudio() {},
            sendFrame: () => void (log.frames += 1),
            sendText() {},
            sendToolResults() {},
            interrupt() {},
            close() {},
            ...options.brainPatch,
          };
      const { sendText, sendToolResults } = brain;
      brain.sendText = (text: string) => {
        log.texts.push(text);
        sendText(text);
      };
      brain.sendToolResults = (results: any[]) => {
        log.results.push(results);
        sendToolResults(results);
      };
      return brain;
    },
  };
  const engine = createEngineWith(deps);
  const say = (message: unknown) => server?.({ type: "message", text: JSON.stringify(message) });

  return {
    engine,
    log,
    screen,
    shell,
    snap: () => engine.getSnapshot(),
    emit: (name: string, payload: unknown = null) => handlers.get(name)?.(payload),
    setConfig(next: Record<string, unknown>) {
      config = { ...config, ...next };
      handlers.get("config-changed")?.(config);
    },
    get events() {
      return log.brains.at(-1).events;
    },
    get options() {
      return log.brains.at(-1);
    },
    async on() {
      await engine.start();
      if (options.gemini) {
        await until(() => server, 1000, "socket");
        await sleep(5);
        say({ setupComplete: {} });
      }
      await until(() => engine.getSnapshot().phase === "listening", 1000, "listening");
      await sleep(5);
    },
    /** 40 ms microphone chunks at this loudness (0..1, as the session measures it). */
    mic(loudness: number, chunks = 1) {
      const peak = Math.min(1, 10 ** ((loudness * 50 - 60) / 20) * Math.SQRT2);
      for (let i = 0; i < chunks; i += 1) {
        const pcm = new Int16Array(640).map((_, n) => Math.round(Math.sin(n * 0.35) * peak * 32767));
        onChunk(pcm, loudness);
      }
    },
    /** Messages of the Gemini Live server. */
    server: {
      raw: say,
      heard: (text: string) => say({ serverContent: { inputTranscription: { text } } }),
      call: (id: string, name: string, args: Record<string, unknown> = {}) => say({ toolCall: { functionCalls: [{ id, name, args }] } }),
      /** The user made a sound while the model waited for a tool, and the server cut its turn. */
      bargeIn(ids: string[] = []) {
        say({ serverContent: { interrupted: true } });
        if (ids.length) say({ toolCallCancellation: { ids } });
        say({ serverContent: { turnComplete: true } });
      },
      talks(text: string) {
        say({ serverContent: { modelTurn: { parts: [{ inlineData: { mimeType: "audio/pcm;rate=24000", data: "AAAAAAAAAAAAAAAA" } }] } } });
        say({ serverContent: { outputTranscription: { text } } });
      },
      done: () => say({ serverContent: { turnComplete: true } }),
      /** The socket dies; the brain dials again by itself. */
      drop: () => server?.({ type: "closed", code: 1006, reason: "" }),
    },
  };
}
