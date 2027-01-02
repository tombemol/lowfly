// Soak test of the session engine: a seeded random driver, a scripted fake provider, fake hands and a fake clock.
// Each seed is one random life of a session. A failure prints the seed and the last steps.
// More runs: LOWFLY_FUZZ_RUNS=20000 node --test tests/session-fuzz.test.ts   One seed: LOWFLY_FUZZ_SEED=123
// In parallel: another LOWFLY_FUZZ_FROM, the first seed, for each process.
import assert from "node:assert/strict";
import { test } from "node:test";
import { createEngineWith, type Deps } from "../src/engine/session.ts";
import {
  DEFAULT_CONFIG,
  type Action,
  type ActResult,
  type AppConfig,
  type Brain,
  type BrainOptions,
  type ConfirmRequest,
  type ToolCall,
} from "../src/shared/types.ts";

const realImmediate = setImmediate;
const realTimers = {
  setTimeout: globalThis.setTimeout,
  clearTimeout: globalThis.clearTimeout,
  setInterval: globalThis.setInterval,
  clearInterval: globalThis.clearInterval,
  now: Date.now,
};
/** Lets every pending promise step run. */
const flush = () => new Promise<void>((resolve) => realImmediate(resolve));

interface Timer {
  at: number;
  run: () => void;
  every: number;
  /** true: belongs to the fake world (hands, provider, speaker), not to the engine. */
  world: boolean;
}

class Clock {
  now = 1_800_000_000_000;
  private seq = 0;
  private items = new Map<number, Timer>();
  add(run: () => void, ms: unknown, every: number, world: boolean) {
    const id = ++this.seq;
    this.items.set(id, { at: this.now + Math.max(0, Number(ms) || 0), run, every, world });
    return id;
  }
  remove(id: unknown) {
    this.items.delete(id as number);
  }
  /** One-shot timers the engine still holds. */
  engineTimeouts() {
    return [...this.items.values()].filter((item) => !item.world && !item.every).length;
  }
  worldBusy() {
    return [...this.items.values()].some((item) => item.world);
  }
  async advance(ms: number) {
    const target = this.now + ms;
    await flush();
    for (;;) {
      let nextId = 0;
      let next: Timer | null = null;
      for (const [id, item] of this.items) {
        if (item.at <= target && (!next || item.at < next.at)) {
          next = item;
          nextId = id;
        }
      }
      if (!next) break;
      this.now = Math.max(this.now, next.at);
      if (next.every) next.at += next.every;
      else this.items.delete(nextId);
      next.run();
      await flush();
    }
    this.now = target;
  }
}

function install(clock: Clock) {
  const g = globalThis as unknown as Record<string, unknown>;
  g.setTimeout = (run: () => void, ms?: number) => clock.add(run, ms, 0, false);
  g.clearTimeout = (id: unknown) => clock.remove(id);
  g.setInterval = (run: () => void, ms?: number) => clock.add(run, ms, Math.max(1, Number(ms) || 1), false);
  g.clearInterval = (id: unknown) => clock.remove(id);
  Date.now = () => clock.now;
}

function restore() {
  const g = globalThis as unknown as Record<string, unknown>;
  g.setTimeout = realTimers.setTimeout;
  g.clearTimeout = realTimers.clearTimeout;
  g.setInterval = realTimers.setInterval;
  g.clearInterval = realTimers.clearInterval;
  Date.now = realTimers.now;
}

function random(seed: number) {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = a;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

// What the user says, by what a person means. The test does not reuse the engine's own word lists.
const STRONG_YES = ["sim", "confirmo", "Sim, pode pagar"];
const WEAK_YES = ["ok", "pode", "beleza", "manda", "vai"];
const NO = ["não", "cancela", "espera", "para", "deixa", "pode cancelar", "não, espera"];
const OTHER = ["ela que tá", "que horas são", "abre o bloco de notas", "fecha essa janela", "aumenta o volume", "clica em Salvar", "valeu"];
type Meaning = "no" | "strong" | "weak" | "other";

function meaning(text: string): Meaning {
  const words = text
    .toLowerCase()
    .replace(/[^\p{L} ]+/gu, " ")
    .split(/\s+/);
  const has = (...list: string[]) => list.some((word) => words.includes(word));
  if (has("não", "cancela", "cancelar", "espera", "para", "deixa")) return "no";
  if (has("sim", "confirmo", "pagar")) return "strong";
  if (has("ok", "pode", "beleza", "manda", "vai")) return "weak";
  return "other";
}

const plain = (text: string) => text.toLowerCase().replace(/[^\p{L}\p{N}]+/gu, " ").trim();
const okResult: ActResult = { ok: true, detail: "done", yielded: false, changed: true, ms: 5 };
const cutResult: ActResult = { ...okResult, ok: false, changed: false, detail: "cancelled, nothing more was done", reasonCode: "cancelled" };
const RISKY = /(send|delete|pay)#\d+;/;
/** Marks sound recorded while the talk key was up. */
const KEY_UP = 77;

interface FakeBrain {
  options: Parameters<Deps["createBrain"]>[0];
  closed: boolean;
  ready: boolean;
  texts: string[];
  /** Calls the model made and still waits for. */
  open: Set<string>;
}

interface Issued {
  token: string;
  kind: string;
  brain: FakeBrain;
  results: number;
  withdrawn: boolean;
}

/** What the runs really covered, so a green result means something. */
const seen: Record<string, number> = {};
const count = (name: string, by = 1) => void (seen[name] = (seen[name] ?? 0) + by);

async function life(seed: number) {
  const rng = random(seed);
  const int = (max: number) => Math.floor(rng() * max);
  const pick = <T>(list: readonly T[]): T => list[int(list.length)]!;
  const clock = new Clock();
  install(clock);

  const bad: string[] = [];
  const trace: string[] = [];
  const note = (step: string) => {
    trace.push(`${clock.now % 1_000_000} ${step}`);
    if (trace.length > 60) trace.shift();
  };

  // Gemini sends the words before its calls and withdraws calls over noise. OpenAI numbers each speech, and its words
  // can come after the calls they caused. Ollama stands for the cascade: every sentence it keeps ends the old calls.
  const provider = (["gemini", "openai", "ollama"] as const)[seed % 3]!;
  const ptt = rng() < 0.15;
  const never = rng() < 0.08;
  let config: AppConfig = {
    ...DEFAULT_CONFIG,
    provider,
    captureMode: ptt ? "ptt" : "vad",
    onboarded: true,
    confirm: never ? "never" : rng() < 0.5 ? "ask" : "countdown",
    idleMinutes: rng() < 0.2 ? 1 : 10,
  };
  const attaches = rng() < 0.5;
  const handlers = new Map<string, (payload: never) => void>();
  const brains: FakeBrain[] = [];
  const issued = new Map<string, Issued>();
  const byToken = new Map<string, Issued>();
  const ran = new Map<string, number>();
  const refused = new Set<string>();
  const yesFor = new Map<string, "strong" | "weak" | "button">();
  /** What the hands are doing, and whether they were told to stop. */
  const slow = new Set<{ asked: boolean; cancel(): void }>();
  /** Questions the countdown answered, and those the user talked over without a yes or a no. */
  const timedOut = new Set<string | undefined>();
  const unclear = new Set<string>();
  let lastConfirm: ConfirmRequest | null = null;
  let failureInjected = false;
  let micsOpen = 0;
  let chunk: ((pcm: Int16Array, loudness: number) => void) | null = null;
  let micLost: (() => void) | null = null;
  let acts = 0;
  let callSeq = 0;
  let cancels = 0;
  let speechSeq = 0;
  /** The question on screen when a speech began. It answers no later one. */
  const askedAt = new Map<string, string | undefined>();
  /** What was said or typed for a dictation, and everything that was written down. */
  const dictated: string[] = [];
  let written = "";
  /** The text a routine types, and those whose routine was stopped first. */
  let routineText = "";
  const stopped = new Set<string>();
  const speaker = { playing: false, onIdle: () => {} };

  /** One action at a time, as in act.rs. A cancel also reaches those that wait for their turn. */
  let lastAct: Promise<unknown> = Promise.resolve();
  function hands(): Promise<ActResult> {
    const before = cancels;
    const mine = lastAct.then(() => (cancels === before ? work() : cutResult));
    lastAct = mine.catch(() => {});
    return mine;
  }

  function work(): Promise<ActResult> {
    const roll = rng();
    if (roll < 0.5) return Promise.resolve(okResult);
    if (roll < 0.58) return Promise.reject(new Error("a janela sumiu"));
    if (roll < 0.66) return Promise.resolve({ ...okResult, ok: false, detail: "not found", changed: false, reasonCode: "target_not_found" });
    const stubborn = rng() < 0.3;
    return new Promise((resolve) => {
      const entry = {
        asked: false,
        cancel() {
          entry.asked = true;
          if (stubborn) return;
          clock.remove(id);
          slow.delete(entry);
          resolve(cutResult);
        },
      };
      const id = clock.add(
        () => {
          slow.delete(entry);
          resolve(okResult);
        },
        50 + int(4000),
        0,
        true,
      );
      slow.add(entry);
    });
  }

  const deps: Deps = {
    shell: {
      configGet: async () => config,
      desktopContext: async () => ({
        foreground: null,
        windows: [],
        monitor: { width: 1920, height: 1080, scale: 1 },
        monitorCount: 1,
        browser: "Edge",
        localTime: "agora",
      }),
      observe: async () => {
        if (rng() < 0.05) throw new Error("captura falhou");
        return { jpeg: "anBn", width: 1280, height: 720, monitor: 0, changed: true };
      },
      act: async (action: Action) => {
        acts += 1;
        const text = action.kind === "type" ? action.text : "";
        const call = byToken.get(text);
        if (!call) return hands();
        if (call.brain.closed) bad.push(`${call.token} reached the hands after its session ended`);
        const risky = call.kind !== "safe";
        if (risky && !action.approved) {
          if (config.confirm === "never") bad.push(`${call.token} was not approved up front with confirm=never`);
          // Finding out that an action is risky takes a moment too.
          if (rng() < 0.4) await new Promise<void>((resolve) => clock.add(resolve, 20 + int(600), 0, true));
          return { ...okResult, ok: false, detail: "needs approval", changed: false, risk: { kind: call.kind as "send", label: call.token } };
        }
        if (risky) count(`ran ${call.kind}`);
        else count("ran safe");
        if (call.withdrawn) count("ran after being withdrawn");
        if (risky && config.confirm !== "never") {
          const seen = lastConfirm;
          const yes = seen ? yesFor.get(seen.id) : undefined;
          const counted = !!seen && seen.autoAt !== null && clock.now >= seen.autoAt;
          if (!seen || !seen.detail.includes(call.token)) bad.push(`${call.token} ran without a question on screen`);
          else if (call.kind === "pay" && yes !== "strong" && yes !== "button") bad.push(`${call.token} paid without a plain yes`);
          else if (!yes && counted) {
            count("approved by countdown");
            timedOut.add(seen.id);
            if (unclear.has(seen.id)) bad.push(`${call.token} ran by itself after the user said something else`);
          }
          else if (!yes && !counted) bad.push(`${call.token} ran without a yes or a finished countdown (now=${clock.now}, autoAt=${seen?.autoAt}, title=${seen?.title}, id=${seen?.id})`);
        }
        if (refused.has(call.token)) bad.push(`${call.token} ran after the user said no`);
        if (stopped.has(call.token)) bad.push(`${call.token} ran after its routine was stopped`);
        ran.set(call.token, (ran.get(call.token) ?? 0) + 1);
        if (ran.get(call.token)! > 1) bad.push(`${call.token} ran twice`);
        note(`  hands run ${call.token}`);
        return hands();
      },
      actCancel: async () => {
        count("hands cancelled");
        cancels += 1;
        for (const entry of [...slow]) entry.cancel();
      },
      readScreen: async () => [{ name: "OK", role: "button", x: 10, y: 20, editable: false }],
      engineState: async () => {},
      log: async () => {},
      foregroundHwnd: async () => 7,
      dictateInsert: async (text: string) => {
        if (rng() < 0.2) return { ok: false, inserted: false, focusedWindow: null, reason: "focus_changed" };
        written += ` ${plain(text)} `;
        count("dictations written");
        return { ok: true, inserted: true, focusedWindow: "Bloco de notas", reason: null };
      },
    } as unknown as Deps["shell"],
    on: (async (name: string, handler: (payload: never) => void) => {
      handlers.set(name, handler);
      return () => {};
    }) as Deps["on"],
    net: {} as Deps["net"],
    openMic: async (_device, _rate, onChunk, onLost) => {
      if (rng() < 0.02) {
        failureInjected = true;
        throw new Error("sem microfone");
      }
      micsOpen += 1;
      chunk = onChunk;
      micLost = onLost;
      let closed = false;
      return {
        close() {
          if (closed) return;
          closed = true;
          micsOpen -= 1;
          if (chunk === onChunk) chunk = micLost = null;
        },
      };
    },
    createPlayer: () => ({
      enqueue() {
        if (engine.getSnapshot().dictating || engine.getSnapshot().pttActive) bad.push("LowFly talks over the user");
        speaker.playing = true;
        clock.add(
          () => {
            speaker.playing = false;
            speaker.onIdle();
          },
          100 + int(1500),
          0,
          true,
        );
      },
      speak() {},
      clear() {
        speaker.playing = false;
      },
      level: () => 0,
      chime() {},
      get playing() {
        return speaker.playing;
      },
      speakingLocally: false,
      get onIdle() {
        return speaker.onIdle;
      },
      set onIdle(value: () => void) {
        speaker.onIdle = value;
      },
    }),
    createBrain(options) {
      const fake: FakeBrain = { options, closed: false, ready: false, texts: [], open: new Set() };
      brains.push(fake);
      const brain: Brain = {
        inputRate: 16000,
        attachesImages: attaches,
        usesUtteranceIds: provider === "openai",
        connect: async () => {
          const roll = rng();
          if (roll < 0.02) {
            // Never answers: the engine must give up by itself.
            failureInjected = true;
            return;
          }
          clock.add(
            () => {
              if (fake.closed) return;
              if (roll < 0.04) {
                failureInjected = true;
                options.events.failed("A chave não foi aceita.", { retryable: false, fix: "settings" });
                return;
              }
              fake.ready = true;
              options.events.ready();
            },
            1 + int(400),
            0,
            true,
          );
        },
        sendAudio(pcm) {
          if (fake.closed) bad.push("audio sent to a closed provider");
          if (pcm[0] === KEY_UP) bad.push("the microphone leaked with the talk key up");
          if (engine.getSnapshot().muted && pcm.some((sample) => sample !== 0)) bad.push("the microphone leaked while muted");
        },
        sendFrame() {
          if (fake.closed) bad.push("screen sent to a closed provider");
        },
        sendText(text) {
          if (fake.closed) bad.push("text sent to a closed provider");
          fake.texts.push(text);
          if (provider === "ollama") halt(fake);
          if (text.startsWith("[LowFly]")) count(text.includes("stop or correct") ? "context: stopped" : "context: finished anyway");
        },
        sendToolResults(results) {
          if (fake.closed) bad.push("results sent to a closed provider");
          for (const result of results) {
            const call = issued.get(result.id);
            if (!call || call.brain !== fake) {
              bad.push(`result for a call this provider never made: ${result.id}`);
              continue;
            }
            call.results += 1;
            count("tool results");
            if (call.results > 1) bad.push(`${call.token} got two results`);
            if (call.withdrawn) bad.push(`${call.token} got a tool result after the provider withdrew it`);
            fake.open.delete(result.id);
          }
        },
        interrupt() {},
        close() {
          fake.closed = true;
          fake.ready = false;
        },
      };
      return brain;
    },
  };

  const engine = createEngineWith(deps);
  engine.subscribe(() => {
    const { confirm, dictating, dictationDraft } = engine.getSnapshot();
    if (confirm) lastConfirm = confirm;
    if (confirm && dictating) bad.push("a question during a dictation");
    if (dictationDraft) written += ` ${plain(dictationDraft)} `;
  });
  const emit = (name: string, payload: unknown = null) => handlers.get(name)?.(payload as never);
  const live = () => {
    const last = brains.at(-1);
    return last && !last.closed && last.ready ? last : null;
  };
  const phase = () => engine.getSnapshot().phase;

  /** The user answers or talks. The meaning is noted before the engine hears it. */
  function weigh(text: string, speech?: string, final = true) {
    const { confirm, dictating } = engine.getSnapshot();
    const said = meaning(text);
    if (dictating) return;
    if (said === "no" && speech && timedOut.has(askedAt.get(speech) ?? "")) bad.push(`the countdown did not wait for "${text}"`);
    if (!confirm && said === "no") stopped.add(routineText);
    if (!confirm || (speech && said !== "no" && askedAt.get(speech) !== confirm.id)) return;
    if (speech && final && said === "other" && text !== "valeu") unclear.add(confirm.id);
    const token = RISKY.exec(confirm.detail)?.[0];
    if (said === "no") token && refused.add(token);
    else if (final && (said === "strong" || (said === "weak" && yesFor.get(confirm.id) !== "strong"))) yesFor.set(confirm.id, said);
  }

  /** Packets of the microphone. Sound recorded with the talk key up is marked. */
  function mic(loudness: number, packets: number) {
    const pcm = new Int16Array(160).fill(ptt && !engine.getSnapshot().pttActive ? KEY_UP : 1200);
    for (let index = 0; index < packets; index += 1) chunk?.(pcm, loudness);
  }

  /** A speech begins, if the microphone is open to it. */
  function speak(): string | null {
    const { confirm, muted, pttActive } = engine.getSnapshot();
    if (!chunk || muted || (ptt && !pttActive)) return null;
    mic(0.02, 14);
    mic(0.7, 3);
    const speech = `u${++speechSeq}`;
    askedAt.set(speech, confirm?.id);
    return speech;
  }

  /** `during`: what the hands were doing when the speech began, and must stop when the words say so. */
  function hear(brain: FakeBrain, text: string, final: boolean, speech?: string, during = [...slow]) {
    const { confirm, dictating } = engine.getSnapshot();
    const before = cancels;
    weigh(text, speech, final);
    if (final && dictating) dictated.push(plain(text));
    brain.options.events.userText(text, final, provider === "openai" ? speech : undefined);
    if (final && provider === "ollama" && !brain.options.onLocalReflex!(text)) halt(brain);
    if (dictating && cancels > before) bad.push(`"${text}" was dictated and stopped the hands`);
    if (!dictating && !confirm && meaning(text) === "no" && during.some((act) => slow.has(act) && !act.asked))
      bad.push(`"${text}" did not stop the hands`);
  }

  function makeCalls(brain: FakeBrain): ToolCall[] {
    const calls: ToolCall[] = [];
    const count = 1 + int(4);
    for (let index = 0; index < count; index += 1) {
      const id = `c${++callSeq}`;
      const roll = rng();
      const kind = roll < 0.5 ? "safe" : roll < 0.62 ? "send" : roll < 0.7 ? "delete" : roll < 0.78 ? "pay" : "";
      let call: ToolCall;
      let token = id;
      if (kind) {
        token = `${kind}#${callSeq};`;
        call = { id, name: "type_text", args: { text: token } };
      } else if (roll < 0.86) call = { id, name: "look", args: rng() < 0.5 ? {} : { x: 100, y: 100, width: 300, height: 200 } };
      else if (roll < 0.9) call = { id, name: "wait", args: { ms: 300 } };
      else if (roll < 0.95) call = { id, name: "click", args: {} };
      else if (roll < 0.985) call = { id, name: "does_not_exist", args: {} };
      else call = { id, name: "end_session", args: {} };
      const record: Issued = { token, kind: kind || call.name, brain, results: 0, withdrawn: false };
      issued.set(id, record);
      if (kind) byToken.set(token, record);
      brain.open.add(id);
      calls.push(call);
    }
    return calls;
  }

  function withdraw(brain: FakeBrain, ids: string[]) {
    if (!ids.length) return;
    for (const id of ids) {
      issued.get(id)!.withdrawn = true;
      brain.open.delete(id);
    }
    brain.options.events.toolCancelled(ids);
  }

  /** A new turn of the cascade drops the calls of the old one. */
  function halt(brain: FakeBrain) {
    if (!brain.open.size) return;
    withdraw(brain, [...brain.open]);
    brain.options.events.interrupted();
  }

  function startRoutine(brain: FakeBrain) {
    const kind = pick(["safe", "safe", "send", "pay"]);
    routineText = `${kind}#9${++callSeq};`;
    byToken.set(routineText, { token: routineText, kind, brain, results: 0, withdrawn: false });
    const steps = [{ kind: "system", action: "volume_up" }, { kind: "type", text: routineText }, { kind: "system", action: "mute" }];
    config = { ...config, routines: [{ id: "r", name: "Música", trigger: "hora da música", enabled: true, steps }] };
    emit("config-changed", config);
    note(`routine ${routineText}`);
    if (rng() < 0.5) engine.runRoutine!("r");
    else hear(brain, "hora da música", true, `u${++speechSeq}`);
  }

  async function step() {
    const brain = live();
    if ((phase() === "off" || phase() === "error") && rng() < 0.6) {
      note("start");
      void engine.start();
      return;
    }
    if (rng() < 0.12) {
      const { dictating, pttActive } = engine.getSnapshot();
      const which = rng();
      if (which < 0.5) {
        note("dictation key");
        emit("dictation-toggle");
      } else if (which < 0.8) brain && !dictating && startRoutine(brain);
      else if (ptt) {
        note("talk key");
        emit(pttActive ? "ptt-up" : "ptt-down");
      }
      return;
    }
    const roll = rng();
    if (roll < 0.2) {
      if (!brain) return;
      const calls = makeCalls(brain);
      note(`model calls ${calls.map((call) => String(call.args.text ?? call.name)).join(" ")}`);
      brain.options.events.toolCalls(calls);
    } else if (roll < 0.36) {
      if (!brain) return;
      const confirm = engine.getSnapshot().confirm;
      const pool = confirm ? pick([STRONG_YES, WEAK_YES, NO, NO, OTHER]) : pick([OTHER, OTHER, NO, WEAK_YES]);
      const text = pick(pool);
      const words = text.split(" ");
      const during = [...slow];
      const calls = callSeq;
      const speech = speak();
      if (!speech) return;
      const id = provider === "openai" ? speech : undefined;
      note(`user says "${text}"`);
      if (provider !== "gemini") brain.options.events.userSpeaking(true, id);
      for (let index = 1; index < words.length && rng() < 0.7; index += 1) {
        if (provider === "gemini") hear(brain, words.slice(0, index).join(" "), false, speech);
        await clock.advance(rng() < 0.85 ? int(400) : 1000);
        if (brain.closed) return;
      }
      if (provider === "gemini") {
        if (rng() < 0.85) hear(brain, text, rng() < 0.8, speech);
        return mic(0.02, 14);
      }
      mic(0.02, 14);
      brain.options.events.userSpeaking(false, id);
      if (rng() < 0.1) return;
      // A lost connection takes the words with it. A call made before they arrive is the answer to them: it goes on.
      if (id) clock.add(() => askedAt.has(speech) && !brain.closed && hear(brain, text, true, speech, calls === callSeq ? during : []), int(4000), 0, true);
      else {
        await clock.advance(int(2500));
        if (!brain.closed) hear(brain, text, true, speech);
      }
    } else if (roll < 0.46) {
      if (!brain || !brain.open.size || provider !== "gemini") return;
      // The provider withdraws calls because somebody spoke. The words may come before or after.
      const ids = [...brain.open].filter(() => rng() < 0.7);
      const text = pick(rng() < 0.6 ? OTHER : NO);
      const before = rng() < 0.5;
      const speech = speak();
      if (!speech) return;
      note(`provider withdraws ${ids.join(" ")} over "${text}"`);
      if (before) hear(brain, text, false, speech);
      brain.options.events.interrupted();
      withdraw(brain, ids);
      if (!before && rng() < 0.8) {
        await clock.advance(int(600));
        if (!brain.closed) hear(brain, text, true, speech);
      }
    } else if (roll < 0.52) {
      note("mouse grabbed or released");
      emit("takeover", { active: rng() < 0.5 });
    } else if (roll < 0.57) {
      note("Esc");
      const confirm = engine.getSnapshot().confirm;
      const token = confirm && RISKY.exec(confirm.detail)?.[0];
      if (token) refused.add(token);
      emit("escape");
      if (rng() < 0.35) {
        note("Esc again");
        emit("panic-stop");
        await flush();
        if (clock.engineTimeouts()) bad.push("a timer survived Esc twice");
      }
    } else if (roll < 0.63) {
      const confirm = engine.getSnapshot().confirm;
      if (!confirm) return;
      const ok = rng() < 0.5;
      note(`button ${ok ? "yes" : "no"}`);
      const token = RISKY.exec(confirm.detail)?.[0];
      if (ok) yesFor.set(confirm.id, "button");
      else if (token) refused.add(token);
      engine.answerConfirm(confirm.id, ok);
    } else if (roll < 0.67) {
      if (!brain) return;
      note("provider reconnects");
      withdraw(brain, [...brain.open]);
      askedAt.clear();
      brain.ready = false;
      clock.add(
        () => {
          if (brain.closed) return;
          brain.ready = true;
          brain.options.events.ready();
        },
        50 + int(1500),
        0,
        true,
      );
    } else if (roll < 0.69) {
      if (!brain) return;
      note("provider error");
      failureInjected = true;
      brain.options.events.failed("O provedor caiu.", { retryable: false, fix: "retry", detail: "1011" });
    } else if (roll < 0.73) {
      note("model switch");
      const other = { gemini: "gemini-3.8-live", openai: "gpt-realtime-2.1", ollama: "qwen4:9b" }[provider];
      config = { ...config, models: config.models[provider] ? {} : { [provider]: other } };
      emit("config-changed", config);
    } else if (roll < 0.75) {
      if (never) return;
      note("confirm policy switch");
      config = { ...config, confirm: config.confirm === "ask" ? "countdown" : "ask" };
      emit("config-changed", config);
    } else if (roll < 0.79) {
      note("mute toggle");
      engine.setMuted(!engine.getSnapshot().muted);
    } else if (roll < 0.86) {
      mic(rng() < 0.6 ? 0.7 : 0.02, 3 + int(20));
    } else if (roll < 0.9) {
      const text = pick(pick([OTHER, OTHER, STRONG_YES, WEAK_YES, NO]));
      note(`user types "${text}"`);
      weigh(text);
      if (engine.getSnapshot().dictating) dictated.push(plain(text));
      engine.sendText(text);
    } else if (roll < 0.95) {
      if (!brain) return;
      brain.options.events.modelText("Pronto.", false);
      if (rng() < 0.7) brain.options.events.audio(new Int16Array(240));
      if (rng() < 0.7) brain.options.events.turnEnd();
    } else if (roll < 0.965) {
      if (!micLost) return;
      note("microphone unplugged");
      failureInjected = true;
      micLost();
    } else {
      const off = phase() === "off" || phase() === "error";
      note(off ? "start" : "stop");
      if (off) void engine.start();
      else {
        engine.stop();
        await flush();
        if (clock.engineTimeouts()) bad.push("a timer survived stop");
        if (micsOpen) bad.push("the microphone stayed open after stop");
        if (brains.some((item) => !item.closed)) bad.push("a provider connection stayed open after stop");
      }
    }
  }

  function check(when: string) {
    const snapshot = engine.getSnapshot();
    if (snapshot.phase === "confirming" && !snapshot.confirm) bad.push("confirming with no question on screen");
    if (snapshot.confirm && snapshot.phase !== "confirming") bad.push(`a question on screen while ${snapshot.phase}`);
    if ((snapshot.phase === "off" || snapshot.phase === "error") && brains.some((item) => !item.closed))
      bad.push(`${snapshot.phase} with an open provider connection`);
    if (bad.length) {
      assert.fail(`seed ${seed}, ${when}: ${[...new Set(bad)].join("; ")}\n${trace.join("\n")}`);
    }
  }

  try {
    void engine.start();
    await clock.advance(500);
    const steps = 15 + int(45);
    for (let index = 0; index < steps; index += 1) {
      await step();
      const roll = rng();
      await clock.advance(roll < 0.3 ? 0 : roll < 0.8 ? int(1500) : roll < 0.97 ? int(6000) : 70000);
      check(`step ${index}`);
    }

    // The world goes quiet: the mouse is free, nobody speaks, the hands finish.
    emit("takeover", { active: false });
    emit("ptt-up");
    if (engine.getSnapshot().dictating) {
      emit("dictation-toggle");
      await clock.advance(3100);
      if (engine.getSnapshot().dictating) bad.push("the dictation does not end");
    }
    const waiting = [...issued.values()].filter((call) => !call.brain.closed && !call.results && !call.withdrawn);
    const bound = 30000 + (waiting.length + 3) * 66000;
    const resting = () => ["listening", "off", "error"].includes(phase()) && !clock.worldBusy();
    let waited = 0;
    while (!resting() && waited < bound) {
      await clock.advance(500);
      waited += 500;
    }
    note(`quiet after ${waited} ms: ${phase()}`);
    count(`quiet in ${phase()}`);
    count("calls", issued.size);
    count("questions", new Set([...yesFor.keys()]).size);
    count("refused", refused.size);
    count("sessions", brains.length);
    if (!resting()) bad.push(`stuck in ${phase()} for ${bound} ms of silence`);
    if (phase() === "error" && !failureInjected) bad.push("an error with no cause");
    for (const text of dictated) if (!written.includes(text)) bad.push(`dictated and gone: "${text}"`);
    const end = engine.getSnapshot();
    if (end.confirm) bad.push("a question stayed on screen");
    if (end.action && phase() !== "acting") bad.push("an action label stayed on screen");
    const current = brains.at(-1);
    if (phase() === "listening" && current && !current.closed) {
      let cutAndRan = 0;
      for (const call of issued.values()) {
        if (call.brain !== current) continue;
        if (!call.withdrawn && call.results !== 1) bad.push(`${call.token} got ${call.results} results`);
        if (call.withdrawn && !call.results && ran.get(call.token)) cutAndRan += 1;
      }
      if (cutAndRan && !current.texts.some((text) => text.startsWith("[LowFly]")))
        bad.push("the model never heard that a withdrawn action ran");
    }
    if (phase() !== "listening") {
      if (clock.engineTimeouts()) bad.push(`a timer is alive while ${phase()}`);
      if (micsOpen) bad.push(`the microphone is open while ${phase()}`);
    }
    check("quiet");

    engine.stop();
    await flush();
    const actsAtStop = acts;
    if (phase() !== "off") bad.push(`${phase()} after stop`);
    if (clock.engineTimeouts()) bad.push("a timer survived the last stop");
    if (micsOpen) bad.push("the microphone stayed open after the last stop");
    await clock.advance(120000);
    if (acts !== actsAtStop) bad.push("the hands moved after stop");
    if (phase() !== "off") bad.push(`${phase()} long after stop`);
    if (clock.engineTimeouts()) bad.push("a timer appeared after stop");
    check("after stop");
  } finally {
    restore();
  }
}

test("soak: random sessions keep every promise", async (t) => {
  const only = Number(process.env.LOWFLY_FUZZ_SEED ?? Number.NaN);
  const runs = Number(process.env.LOWFLY_FUZZ_RUNS ?? 1200);
  if (Number.isFinite(only)) return life(only);
  const from = Number(process.env.LOWFLY_FUZZ_FROM ?? 1);
  for (let seed = from; seed < from + runs; seed += 1) await life(seed);
  t.diagnostic(`${runs} runs: ${Object.entries(seen).sort().map(([name, total]) => `${name}=${total}`).join(", ")}`);
  for (const must of ["dictations written", "ran pay", "ran send", "ran delete", "approved by countdown", "context: finished anyway", "context: stopped", "refused"])
    assert.ok(seen[must], `the runs never covered: ${must}`);
});
