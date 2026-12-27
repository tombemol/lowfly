// node tests/live/gemini-probe.ts <world folder> <model> <text...>   One live task against the fake PC.
import { createGeminiBrain } from "../../src/engine/gemini.ts";
import { systemPrompt } from "../../src/engine/prompt.ts";
import { TOOLS } from "../../src/engine/tools.ts";
import { DEFAULT_CONFIG, type BrainEvents } from "../../src/shared/types.ts";
import { nodeNet } from "./net.ts";
import { World } from "./world.ts";

const [folder, model, start, ...words] = process.argv.slice(2);
const world = new World(folder!, start);
const began = Date.now();
let asked = 0;
const at = () => `${((Date.now() - (asked || began)) / 1000).toFixed(2)}s`;
const out: string[] = [];
const say = (line: string) => out.push(`  [${at()}] ${line}`);
let audioMs = 0;
let turns = 0;
let quiet: NodeJS.Timeout | undefined;
const finish = (why: string) => {
  console.log(`\n=== ${model} [${process.env.MODE ?? "frame"}]: ${words.join(" ")}\n${out.join("\n")}\n  end: ${why}, audio ${Math.round(audioMs)} ms, screen ${world.screen}`);
  brain.close();
  process.exit(0);
};
const events: BrainEvents = {
  ready() {
    say("ready");
    brain.sendFrame(world.frame());
    setTimeout(() => {
      asked = Date.now();
      brain.sendText(words.join(" "));
    }, 300);
  },
  userSpeaking() {},
  userText: (text, final) => final && say(`user: ${text}`),
  modelText: (text, final) => final && say(`model: ${text}`),
  audio: (pcm) => {
    if (!audioMs) say("first audio");
    audioMs += pcm.length / 24;
  },
  interrupted: () => say("interrupted"),
  toolCalls(calls) {
    clearTimeout(quiet);
    for (const call of calls) say(`tool ${call.name} ${JSON.stringify(call.args)}`);
    const results = calls.map((call) => world.run(call));
    const mode = process.env.MODE ?? "frame";
    if (mode.includes("list")) for (const result of results) result.output.screen = world.items();
    setTimeout(() => {
      if (mode.includes("frame")) brain.sendFrame(world.frame());
      if (mode.includes("parts")) for (const result of results) (result as { image?: string }).image = world.frame();
      setTimeout(() => brain.sendToolResults(results), 60);
    }, 350);
  },
  toolCancelled: (ids) => say(`cancelled ${ids.length}`),
  turnEnd() {
    turns += 1;
    say("turn end");
    clearTimeout(quiet);
    quiet = setTimeout(() => finish("done"), 2500);
  },
  usage: (u) => say(`usage in ${u.inputTokens} out ${u.outputTokens}`),
  failed: (message, info) => {
    say(`FAILED ${message} | ${info.detail}`);
    finish("failed");
  },
};
const config = { ...DEFAULT_CONFIG };
const brain = createGeminiBrain({
  model: model!,
  voice: "Kore",
  endpoint: null,
  language: "pt-BR",
  systemPrompt: systemPrompt({
    config,
    providerName: "Google Gemini",
    model: model!,
    desktop: { foreground: null, windows: [], monitor: { width: 2560, height: 1080, scale: 1 }, monitorCount: 1, browser: "Opera GX", localTime: "domingo, 27/12/2026 15:12" },
  }),
  tools: TOOLS,
  events,
  net: nodeNet,
  config,
});
setTimeout(() => finish("timeout"), 28000);
void brain.connect();
