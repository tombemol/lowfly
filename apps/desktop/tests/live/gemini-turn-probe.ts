// Time from the user's last word to Gemini Live's answer, for each way of ending the turn. Spends tokens.
// node tests/live/gemini-turn-probe.ts <wavs> <way>:<clip> ... [new <way>:<clip> ...]   "new" starts another session.
//   way: server (today's setup), hybrid (audioStreamEnd), manual (activityEnd), short (small silenceDurationMs),
//        app (the real gemini.ts; VERDICTS={"0":0.94} gives the classifier's probability per clip),
//        keyup and cut (push to talk: sound only while the key is down, with and without audioStreamEnd at its release).
//        Ways with a different setup cannot share a session.
//   clip: n for pt-<n>.wav (make-voice-clips.ps1), or n@ms+pause to stop talking at ms for that long and then go on.
//   env: EXE=<debug build> opens the sockets inside the app, which fills in the key; MODEL, END_MS (230), ROOM (15), SYSTEM=<prompt>, TRACE=1, OUT=<json>.
// Nothing is executed: no microphone, and every tool call gets a made-up result.
import { spawn } from "node:child_process";
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { createGeminiBrain, geminiSetup } from "../../src/engine/gemini.ts";
import { pcmToBase64 } from "../../src/engine/pcm.ts";
import { TOOLS } from "../../src/engine/tools.ts";
import { DEFAULT_CONFIG, type BrainOptions, type Net, type WsEvent } from "../../src/shared/types.ts";
import { attach, sleep } from "./devtools.ts";

type Json = Record<string, any>;
const RATE = 16;
const CHUNK = 40 * RATE;
const URL_PATH = "wss://generativelanguage.googleapis.com/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent?key={{key:gemini}}";
const PROMPT =
  process.env.SYSTEM ??
  "You control a Windows PC by voice. For every command call the right tool at once, without speaking first. " +
  "After a tool result stay silent. Speak only when the user asks a question or no tool fits.";

export interface Turn {
  way: string;
  clip: string;
  /** Milliseconds after the true end of speech. */
  signal: number | null;
  heard: number | null;
  tool: number | null;
  audio: number | null;
  text: string;
  calls: string[];
  /** Everything that happened, for the odd cases. */
  log: string[];
}

interface Way {
  detection?: Json;
  begin?: Json;
  end?: Json;
  /** Push to talk. */
  hold?: boolean;
}
const WAYS: Record<string, Way> = {
  server: {},
  hybrid: { end: { audioStreamEnd: true } },
  manual: { detection: { disabled: true }, begin: { activityStart: {} }, end: { activityEnd: {} } },
  short: { detection: { prefixPaddingMs: 200, silenceDurationMs: 230 } },
  keyup: { hold: true, end: { audioStreamEnd: true } },
  cut: { hold: true },
};
/** People let go of the key a moment after the last word. */
const RELEASE_MS = 100;
/** A made-up result takes as long as a real click. */
const ACT_MS = 400;

export function readPcm(file: string): Int16Array {
  const bytes = readFileSync(file);
  const at = bytes.indexOf("data") + 8;
  return new Int16Array(new Uint8Array(bytes.subarray(at, at + ((bytes.length - at) & ~1))).buffer);
}

/** Samples up to the last 10 ms that are louder than a quiet room: the synthesiser adds 0.8 s of silence. */
export function spoken(pcm: Int16Array): number {
  for (let at = pcm.length - 160; at > 0; at -= 160) {
    let sum = 0;
    for (const sample of pcm.subarray(at, at + 160)) sum += sample * sample;
    if (Math.sqrt(sum / 160) > 130) return at + 160;
  }
  return pcm.length;
}

/** The speech of a turn and where a wrong end would fall. */
function load(wavs: string, clip: string): { pcm: Int16Array; stopAt: number } {
  const [name, edit] = clip.split("@");
  const all = readPcm(join(wavs, `pt-${name}.wav`));
  const pcm = all.subarray(0, spoken(all));
  if (!edit) return { pcm, stopAt: pcm.length };
  const [at, pause] = edit.split("+").map((value) => Number(value) * RATE) as [number, number];
  const out = new Int16Array(pcm.length + pause);
  out.set(pcm.subarray(0, at), 0);
  out.set(pcm.subarray(at), at + pause);
  return { pcm: out, stopAt: at };
}

/** A microphone that never stops: 40 ms chunks of room noise, each delivered when its time has passed. */
function openMic(room: number, onChunk: (pcm: Int16Array, endsAt: number) => void) {
  const start = Date.now();
  let position = 0;
  let clip: { pcm: Int16Array; at: number } | null = null;
  const timer = setInterval(() => {
    while (Date.now() >= start + (position + CHUNK) / RATE) {
      const chunk = new Int16Array(CHUNK);
      for (let i = 0; i < CHUNK; i += 1) {
        const voice = clip ? (clip.pcm[position + i - clip.at] ?? 0) : 0;
        chunk[i] = Math.max(-32768, Math.min(32767, Math.round((Math.random() - 0.5) * 2 * room) + voice));
      }
      position += CHUNK;
      onChunk(chunk, start + position / RATE);
    }
  }, 5);
  return {
    /** Returns the time at which the given sample of the clip is spoken. */
    say(pcm: Int16Array): (sample: number) => number {
      const at = position + CHUNK;
      clip = { pcm, at };
      return (sample) => start + (at + sample) / RATE;
    },
    close: () => clearInterval(timer),
  };
}

const median = (values: number[]) => values.sort((a, b) => a - b)[values.length >> 1];

/** One session: its turns in order, with a steady microphone between them. Finished turns go to `done` at once. */
export async function session(net: Net, wavs: string, model: string, turns: [way: string, clip: string][], done: Turn[] = []): Promise<Turn[]> {
  const endMs = Number(process.env.END_MS ?? 230);
  const app = turns[0]![0] === "app";
  const verdicts = JSON.parse(process.env.VERDICTS ?? "{}") as Record<string, number>;
  let turn: Turn | null = null;
  let endAt = 0;
  let clip = "";
  let complete = 0;
  let isReady = () => {};
  const ready = new Promise<void>((resolve) => (isReady = resolve));
  const since = () => Math.round(Date.now() - endAt);
  const note = (text: string) => turn?.log.push(`${since()} ${text}`);
  const heard = (text: string) => {
    if (!turn) return;
    turn.heard = since();
    turn.text += text;
    note(`heard "${text}"`);
  };
  const toolCall = (calls: { name: string; args: unknown }[]) => {
    if (!turn) return;
    turn.tool ??= since();
    for (const call of calls) turn.calls.push(`${call.name} ${JSON.stringify(call.args)}`);
    note(`tool ${calls.map((call) => call.name).join(" ")}`);
  };
  const audio = () => {
    if (!turn || turn.audio !== null) return;
    turn.audio = since();
    note("audio");
  };
  const result = { ok: true, detail: "Done. Nothing else to do." };
  const cancelled = new Set<string>();
  const options: BrainOptions = {
    model,
    voice: "Aoede",
    endpoint: null,
    language: "pt-BR",
    systemPrompt: PROMPT,
    tools: TOOLS,
    net,
    config: { ...DEFAULT_CONFIG, provider: "gemini" },
    canClassifyEou: () => true,
    eouClassifier: async () => {
      await sleep(31);
      const probability = verdicts[clip.split("@")[0]!] ?? 0;
      return { complete: probability > 0.5, probability, ms: 31 };
    },
    onEouCommitted: (silence, inference) => note(`committed after ${silence} ms, classifier ${inference ?? "-"} ms`),
    events: {
      ready: () => isReady(),
      userSpeaking: () => {},
      userText: (text, final) => (final ? note(`user "${text}"`) : turn && ((turn.heard = since()), (turn.text = text))),
      modelText: (text, final) => final && text && note(`says "${text}"`),
      audio,
      interrupted: () => note("interrupted"),
      toolCalls(calls) {
        toolCall(calls);
        setTimeout(() => brain!.sendToolResults(calls.map(({ id, name }) => ({ id, name, output: result }))), ACT_MS);
      },
      toolCancelled: (ids) => note(`cancelled ${ids.length}`),
      turnEnd: () => {
        complete = Date.now();
        note("turn complete");
      },
      usage: () => {},
      failed: (message, info) => {
        throw new Error(`${message} ${info.detail ?? ""}`);
      },
    },
  };

  const brain = app ? createGeminiBrain(options) : null;
  let socket: Awaited<ReturnType<Net["socket"]>> | null = null;
  const send = (input: Json) => socket?.send(JSON.stringify(input));
  const onEvent = (event: WsEvent) => {
    if (event.type === "closed" || event.type === "error") throw new Error(`socket ${JSON.stringify(event)}`);
    if (event.type !== "message") return;
    const message = JSON.parse(event.text) as Json;
    const content = (message.serverContent ?? {}) as Json;
    if (message.setupComplete) isReady();
    if (content.inputTranscription?.text) heard(content.inputTranscription.text);
    if (content.interrupted) note("interrupted");
    if (content.modelTurn?.parts?.some((part: Json) => (part.inlineData?.data?.length ?? 0) > 8)) audio();
    if (content.outputTranscription?.text) note(`says "${content.outputTranscription.text}"`);
    if (message.toolCallCancellation) {
      for (const id of message.toolCallCancellation.ids ?? []) cancelled.add(id);
      note(`cancelled ${message.toolCallCancellation.ids?.length}`);
    }
    for (const key of ["voiceActivity", "goAway"]) if (message[key]) note(`${key} ${JSON.stringify(message[key])}`);
    if (message.toolCall) {
      const calls = message.toolCall.functionCalls as Json[];
      toolCall(calls as { name: string; args: unknown }[]);
      setTimeout(() => {
        const live = calls.filter(({ id }) => !cancelled.has(id));
        if (live.length) send({ toolResponse: { functionResponses: live.map(({ id, name }) => ({ id, name, response: result })) } });
      }, ACT_MS);
    }
    if (content.turnComplete) {
      complete = Date.now();
      note("turn complete");
    }
  };
  if (brain) await brain.connect();
  else {
    socket = await net.socket(URL_PATH, {}, onEvent);
    const setup = geminiSetup(options, null) as Json;
    const detection = WAYS[turns[0]![0]]!.detection;
    if (detection) setup.setup.realtimeInputConfig.automaticActivityDetection = detection;
    send(setup);
  }
  await ready;

  /** Sent once when the microphone passes this moment. */
  let signal: { at: number; input: Json } | null = null;
  /** When the microphone is heard: always, or only while the key is down. */
  let keyDown = -Infinity;
  let keyUp = WAYS[turns[0]![0]]?.hold ? -Infinity : Infinity;
  const mic = openMic(Number(process.env.ROOM ?? 15), (pcm, endsAt) => {
    if (endsAt > keyDown && endsAt <= keyUp) {
      if (brain) brain.sendAudio(pcm);
      else send({ realtimeInput: { audio: { data: pcmToBase64(pcm), mimeType: "audio/pcm;rate=16000" } } });
    }
    if (signal && endsAt >= signal.at) {
      send({ realtimeInput: signal.input });
      if (turn) turn.signal = since();
      signal = null;
    }
  });
  try {
    await sleep(1200);
    for (const [way, name] of turns) {
      const { begin, end, hold } = WAYS[way] ?? {};
      const { pcm, stopAt: cutAt } = load(wavs, name);
      clip = name;
      if (begin) send({ realtimeInput: begin });
      const timeOf = mic.say(pcm);
      endAt = timeOf(pcm.length);
      complete = 0;
      turn = { way, clip: name, signal: null, heard: null, tool: null, audio: null, text: "", calls: [], log: [] };
      if (cutAt < pcm.length) turn.log.push(`${Math.round(timeOf(cutAt) - endAt)} stops talking until ${Math.round(timeOf(cutAt) - endAt + Number(name.split("+")[1]))}`);
      if (hold) {
        keyDown = timeOf(0) - 200;
        keyUp = endAt + RELEASE_MS;
      }
      if (end) signal = { at: hold ? keyUp : timeOf(cutAt) + endMs, input: end };
      const limit = endAt + (hold ? 15000 : 9000);
      // The turn is over when the model said so and stayed quiet: a late tool call belongs to it.
      while (Date.now() < limit && !(complete > endAt && Date.now() - complete > 900)) await sleep(20);
      done.push(turn);
      turn = null;
      await sleep(600);
    }
  } finally {
    mic.close();
    brain?.close();
    socket?.close();
  }
  return done;
}

export function report(turns: Turn[]): string {
  const lines = turns.map(
    (t) =>
      `${t.way.padEnd(7)}${t.clip.padEnd(12)} signal ${t.signal ?? "-"} heard ${t.heard ?? "-"} tool ${t.tool ?? "-"} audio ${t.audio ?? "-"} | ${t.text.trim()} -> ${t.calls.join(" ; ") || "no tool"}` +
      (process.env.TRACE ? t.log.map((line) => `\n         ${line}`).join("") : ""),
  );
  for (const way of new Set(turns.map((t) => t.way))) {
    const mine = turns.filter((t) => t.way === way);
    const column = (pick: (t: Turn) => number | null) => {
      const values = mine.map(pick).filter((value) => value !== null);
      return values.length ? `${median(values)} (${Math.min(...values)}..${Math.max(...values)}, n=${values.length})` : "-";
    };
    lines.push(
      `== ${way}: heard ${column((t) => t.heard)} | tool ${column((t) => t.tool)} | audio ${column((t) => t.audio)} | tool after heard ${column((t) => (t.tool !== null && t.heard !== null ? t.tool - t.heard : null))}`,
    );
  }
  return lines.join("\n");
}

/** Sockets opened by the page of a running debug build: the key stays inside the app. */
async function appNet(exe: string, port = "9341"): Promise<{ net: Net; model: string; quit(): Promise<void> }> {
  const child = spawn(exe, [], { env: { ...process.env, LOWFLY_DEBUG_PORT: port }, stdio: "ignore", windowsHide: true });
  const hud = await attach(port, "hud");
  await hud.js(`
    const { invoke, transformCallback } = window.__TAURI_INTERNALS__;
    const sockets = new Map();
    globalThis.probe = {
      invoke,
      async open(url) {
        const socket = { queue: [], wake() {} };
        // Same order rule as Tauri's Channel: big messages can overtake small ones.
        const early = {};
        let next = 0;
        const callback = transformCallback((raw) => {
          if ("end" in raw) return;
          early[raw.index] = raw.message;
          for (; next in early; next += 1) {
            socket.queue.push(early[next]);
            delete early[next];
          }
          socket.wake();
        });
        const id = await invoke("ws_open", { url, headers: {}, protocols: [], onEvent: "__CHANNEL__:" + callback });
        sockets.set(id, socket);
        return id;
      },
      async next(id) {
        const socket = sockets.get(id);
        if (!socket.queue.length) await new Promise((done) => (socket.wake = done));
        return socket.queue.splice(0);
      },
    };`);
  const config = (await hud.js("const c = await probe.invoke('config_get'); return { model: c.models.gemini ?? null };")) as Json;
  return {
    model: config.model ?? "gemini-4-live",
    net: {
      async socket(url, _init, onEvent) {
        const id = await hud.js(`return await probe.open(${JSON.stringify(url)});`);
        let open = true;
        void (async () => {
          while (open) for (const event of (await hud.js(`return await probe.next(${id});`)) as WsEvent[]) if (open) onEvent(event);
        })();
        return {
          send: (text) => void hud.js(`await probe.invoke("ws_send", { id: ${id}, text: ${JSON.stringify(text)} });`),
          close() {
            open = false;
            void hud.js(`await probe.invoke("ws_close", { id: ${id} });`);
          },
        };
      },
    } as Net,
    async quit() {
      // The page is gone before it can answer.
      void hud.js("void probe.invoke('quit_app');").catch(() => {});
      await Promise.race([new Promise((resolve) => child.on("exit", resolve)), sleep(2500)]);
      if (child.exitCode === null) child.kill();
    },
  };
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href) {
  const [wavs, ...plan] = process.argv.slice(2);
  if (!wavs || !plan.length) throw new Error("usage: gemini-turn-probe.ts <wavs> <way>:<clip> ...");
  const sessions: [string, string][][] = [[]];
  for (const item of plan) {
    if (item === "new") {
      sessions.push([]);
      continue;
    }
    const [way, clip] = item.split(":") as [string, string];
    if (way !== "app" && !WAYS[way]) throw new Error(`unknown way ${way}`);
    sessions.at(-1)!.push([way, clip]);
  }
  const app = process.env.EXE ? await appNet(process.env.EXE) : null;
  const net = app?.net ?? (await import("./net.ts")).nodeNet;
  const model = process.env.MODEL ?? app?.model ?? "gemini-4-live";
  const all: Turn[] = [];
  let over = false;
  const finish = async (error: unknown = null) => {
    if (over) return;
    over = true;
    console.log(`model ${model}\n${report(all)}`);
    if (process.env.OUT) writeFileSync(process.env.OUT, JSON.stringify(all, null, 1));
    await app?.quit();
    if (error) console.log("FAILED", String(error).slice(0, 400));
    process.exit(error ? 1 : 0);
  };
  process.on("uncaughtException", (error) => void finish(error));
  // Never leave the app open.
  setTimeout(() => void finish("took too long"), 280_000);
  try {
    for (const turns of sessions) if (turns.length) await session(net, wavs, model, turns, all);
    await finish();
  } catch (error) {
    await finish(error);
  }
}
