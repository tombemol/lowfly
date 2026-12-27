// Speed and price of the Gemini Live models: the same six commands on the fake PC of world.ts.
//   node tests/live/bench.ts <world folder> [runs=2] [model,model,...]
//   env: MAX_USD stops new commands past this cost (default 0.60), ONLY=1,5 picks commands, VERBOSE=1 prints every tool call
import { createGeminiBrain } from "../../src/engine/gemini.ts";
import { systemPrompt } from "../../src/engine/prompt.ts";
import { TOOLS } from "../../src/engine/tools.ts";
import { CATALOG } from "../../src/providers/catalog.ts";
import { DEFAULT_CONFIG, type Brain, type BrainEvents } from "../../src/shared/types.ts";
import { nodeNet } from "./net.ts";
import { World } from "./world.ts";

interface Task {
  start: string;
  say: string;
  /** The world (or the answer) shows that the request is finished. */
  done(world: World, answer: string): boolean;
}

const TASKS: Task[] = [
  { start: "desktop", say: "abre a Steam e vai pra biblioteca", done: (w) => w.screen === "library" },
  { start: "store", say: "clica em biblioteca", done: (w) => w.screen === "library" },
  { start: "library", say: "abre a página do Project Zomboid", done: (w) => w.screen === "game" },
  { start: "library", say: "fecha essa janela", done: (w) => w.screen === "desktop" },
  { start: "game", say: "quantas horas eu já joguei esse jogo?", done: (_w, answer) => /212|duzent[ao]s e doze/i.test(answer) },
  { start: "library", say: "coloca o Project Zomboid pra jogar", done: (w) => w.log.some((line) => /^click.*jogar/i.test(line)) },
];

interface Result {
  model: string;
  ok: boolean;
  /** Seconds from the request to the first tool call or the first sound. */
  first: number | null;
  /** Seconds from the request until it was finished. */
  finished: number | null;
  steps: number;
  usd: number;
}

const [folder, runsArg, modelsArg] = process.argv.slice(2);
if (!folder) throw new Error("usage: bench.ts <world folder> [runs] [models]");
const runs = Number(runsArg ?? 2);
const models = modelsArg?.split(",") ?? CATALOG.gemini.models.filter((m) => m.mode === "realtime").map((m) => m.id);
const maxUsd = Number(process.env.MAX_USD ?? 0.6);
const only = process.env.ONLY?.split(",").map(Number);
let spent = 0;

function play(model: string, index: number): Promise<Result> {
  const task = TASKS[index]!;
  const world = new World(folder!, task.start);
  return new Promise((resolve) => {
    let asked = 0;
    let first: number | null = null;
    let finished: number | null = null;
    let usd = 0;
    let steps = 0;
    let answer = "";
    let over = false;
    let quiet: NodeJS.Timeout | undefined;
    const since = () => (Date.now() - asked) / 1000;
    const check = () => {
      if (finished === null && task.done(world, answer)) finished = since();
    };
    const end = (note: string) => {
      if (over) return;
      over = true;
      clearTimeout(quiet);
      clearTimeout(limit);
      check();
      brain.close();
      spent += usd;
      const s = (value: number | null) => (value === null ? "   - " : `${value.toFixed(2)}s`);
      const detail = finished !== null && !process.env.VERBOSE ? "" : `${world.log.join(" ")} "${answer.trim()}"`;
      console.log(
        `${model.padEnd(17)} ${index + 1} ${finished !== null ? "ok  " : "FAIL"} first ${s(first)} done ${s(finished)} steps ${steps} $${usd.toFixed(5)} ${note} ${detail}`,
      );
      resolve({ model, ok: finished !== null, first, finished, steps, usd });
    };
    const limit = setTimeout(() => end("timeout"), 25000);
    const events: BrainEvents = {
      ready() {
        brain.sendFrame(world.frame());
        setTimeout(() => {
          asked = Date.now();
          brain.sendText(task.say);
        }, 300);
      },
      userSpeaking() {},
      userText() {},
      modelText(text, final) {
        if (final) answer += ` ${text}`;
        else if (finished === null && task.done(world, `${answer} ${text}`)) finished = since();
      },
      audio() {
        first ??= since();
      },
      interrupted() {},
      toolCalls(calls) {
        clearTimeout(quiet);
        first ??= since();
        steps += calls.length;
        const results = calls.map((call) => world.run(call));
        check();
        // About what the real hands take to act and wait for the screen to settle.
        setTimeout(() => {
          if (over) return;
          if (brain.attachesImages) results.at(-1)!.image = world.frame();
          else brain.sendFrame(world.frame());
          brain.sendToolResults(results);
        }, 400);
      },
      toolCancelled() {},
      turnEnd() {
        clearTimeout(quiet);
        quiet = setTimeout(() => end(""), 1500);
      },
      usage(usage) {
        usd += usage.usd ?? 0;
      },
      failed: (message, info) => end(`${message} | ${info.detail ?? ""}`),
    };
    const config = { ...DEFAULT_CONFIG, models: { gemini: model } };
    const brain: Brain = createGeminiBrain({
      model,
      voice: CATALOG.gemini.defaultVoice,
      endpoint: null,
      language: "pt-BR",
      systemPrompt: systemPrompt({
        config,
        providerName: CATALOG.gemini.name,
        model,
        desktop: {
          foreground: null,
          windows: [],
          monitor: { width: 2560, height: 1080, scale: 1 },
          monitorCount: 1,
          browser: "Opera GX",
          localTime: "domingo, 27/12/2026 15:12",
        },
      }),
      tools: TOOLS,
      events,
      net: nodeNet,
      config,
    });
    void brain.connect();
  });
}

// One command at a time per model, the models side by side: same network, same minute.
const results = (
  await Promise.all(
    models.map(async (model) => {
      const mine: Result[] = [];
      for (let run = 0; run < runs; run++)
        for (let index = 0; index < TASKS.length; index++) {
          if (only && !only.includes(index + 1)) continue;
          if (spent >= maxUsd) return mine;
          mine.push(await play(model, index));
        }
      return mine;
    }),
  )
).flat();

const mean = (values: (number | null)[]) => {
  const real = values.filter((v): v is number => v !== null);
  return real.length ? real.reduce((sum, v) => sum + v, 0) / real.length : Number.NaN;
};
console.log("\nmodel              ok      first   done    steps  usd/command");
for (const model of models) {
  const mine = results.filter((r) => r.model === model);
  const ok = `${mine.filter((r) => r.ok).length}/${mine.length}`;
  console.log(
    `${model.padEnd(18)} ${ok.padEnd(7)} ${mean(mine.map((r) => r.first)).toFixed(2)}s   ${mean(mine.map((r) => r.finished)).toFixed(2)}s   ${mean(mine.map((r) => r.steps)).toFixed(1)}    ${mean(mine.map((r) => r.usd)).toFixed(5)}`,
  );
}
console.log(`total $${spent.toFixed(4)}`);
process.exit(0);
