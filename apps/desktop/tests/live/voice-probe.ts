// node tests/live/voice-probe.ts <world> <model> <start screen> <wav>[@delayMs] ...   Streams speech in real time to the fake PC.
// node tests/live/voice-probe.ts bench <world> <wavs> <clean|noise|talk|game> [setup patch json]   Twelve commands in one session, with scores and cost.
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { createGeminiBrain } from "../../src/engine/gemini.ts";
import { createOpenAiBrain } from "../../src/engine/openai.ts";
import { systemPrompt } from "../../src/engine/prompt.ts";
import { TOOLS } from "../../src/engine/tools.ts";
import { DEFAULT_CONFIG, type Brain, type BrainEvents } from "../../src/shared/types.ts";
import { nodeNet } from "./net.ts";
import { World } from "./world.ts";

const readPcm = (file: string) => {
  const bytes = readFileSync(file);
  const at = bytes.indexOf("data") + 8;
  return new Int16Array(new Uint8Array(bytes.subarray(at, at + ((bytes.length - at) & ~1))).buffer);
};
if (process.argv[2] === "bench") await bench(process.argv.slice(3));

const [folder, model, start, ...clips] = process.argv.slice(2);
const world = new World(folder!, start);
const out: string[] = [];
let mark = Date.now();
const say = (line: string) => out.push(`  [${((Date.now() - mark) / 1000).toFixed(2)}s] ${line}`);
const pcm = readPcm;
const queue = clips.map((clip) => {
  const [file, delay] = clip.split("@");
  return { file: file!, wait: Number(delay ?? 0), samples: pcm(file!) };
});
let playing: { samples: Int16Array; at: number } | null = null;
let nextAt = 0;
let quiet: NodeJS.Timeout | undefined;
let audioMs = 0;
const settle = () => {
  clearTimeout(quiet);
  if (!playing && !queue.length) quiet = setTimeout(() => finish("done"), 4000);
};
const finish = (why: string) => {
  console.log(`\n=== ${model}: ${clips.map((c) => c.split("/").pop()).join(" ")}\n${out.join("\n")}\n  end: ${why}, spoken ${Math.round(audioMs)} ms, screen ${world.screen}`);
  brain.close();
  process.exit(0);
};
const events: BrainEvents = {
  ready() {
    say("ready");
    brain.sendFrame(world.frame());
    nextAt = Date.now() + 500 + (queue[0]?.wait ?? 0);
    const step = brain.inputRate / 25;
    let clock = Date.now();
    setInterval(() => {
      while (Date.now() >= clock) {
        clock += 40;
        if (!playing && queue.length && Date.now() >= nextAt) {
          const clip = queue.shift()!;
          playing = { samples: clip.samples, at: 0 };
          say(`speaking ${clip.file.split("/").pop()}`);
        }
        const chunk = new Int16Array(step);
        if (playing) {
          const ratio = 16000 / brain.inputRate;
          for (let i = 0; i < step; i++) chunk[i] = playing.samples[Math.floor((playing.at + i) * ratio)] ?? 0;
          playing.at += step;
          if (playing.at * ratio >= playing.samples.length) {
            playing = null;
            say("end of speech -> clock reset");
            mark = Date.now();
            nextAt = Date.now() + (queue[0]?.wait ?? 0);
            settle();
          }
        } else for (let i = 0; i < step; i++) chunk[i] = Math.round((Math.random() - 0.5) * 30);
        brain.sendAudio(chunk);
      }
    }, 10);
  },
  userSpeaking: (on) => say(on ? "user speech detected" : "user speech ended"),
  userText: (text, final) => final && say(`heard: ${text}`),
  modelText: (text, final) => final && say(`says: ${text}`),
  audio(samples) {
    if (!audioMs) say("first audio");
    audioMs += samples.length / 24;
    settle();
  },
  interrupted: () => say("interrupted"),
  toolCalls(calls) {
    settle();
    for (const call of calls) say(`tool ${call.name} ${JSON.stringify(call.args)}`);
    const results = calls.map((call) => ({ ...world.run(call), image: world.frame() }));
    setTimeout(() => {
      brain.sendToolResults(results);
      settle();
    }, 400);
  },
  toolCancelled: (ids) => say(`cancelled ${ids.length}`),
  turnEnd: () => say("turn end"),
  usage: (u) => say(`usage in ${u.inputTokens} out ${u.outputTokens}`),
  failed: (message, info) => {
    say(`FAILED ${message} | ${info.detail}`);
    finish("failed");
  },
};
const openai = model!.startsWith("gpt");
const config = { ...DEFAULT_CONFIG, provider: openai ? ("openai" as const) : ("gemini" as const) };
const options = {
  model: model!,
  voice: openai ? "marin" : "Kore",
  endpoint: process.env.ENDPOINT ?? null,
  language: "pt-BR" as const,
  systemPrompt: systemPrompt({
    config,
    providerName: openai ? "OpenAI" : "Google Gemini",
    model: model!,
    desktop: { foreground: null, windows: [], monitor: { width: 2560, height: 1080, scale: 1 }, monitorCount: 1, browser: "Opera GX", localTime: "domingo, 27/12/2026 15:12" },
  }),
  tools: TOOLS,
  events,
  net: nodeNet,
  config,
};
const brain: Brain = openai ? createOpenAiBrain({ ...options, provider: "openai" }) : createGeminiBrain(options);
setTimeout(() => finish("timeout"), 45000);
void brain.connect();

// ---------------------------------------------------------------- bench

/** What each clip must lead to. The screen is set before the clip so one miss does not spoil the next. */
type Case = { clip: string; screen: string; want: RegExp };
function cases(): Case[] {
  return [
    { clip: "01", screen: "desktop", want: /click\(.*biblioteca/i },
    { clip: "02", screen: "library", want: /click\(.*zomboid/i },
    { clip: "03", screen: "game", want: /click\(.*jogar/i },
    { clip: "04", screen: "library", want: /click\(.*loja/i },
    { clip: "05", screen: "store", want: /window\(.*close/ },
    { clip: "06", screen: "desktop", want: /system\(.*volume_/ },
    { clip: "07", screen: "desktop", want: /open_app\(.*spotify/i },
    { clip: "08", screen: "desktop", want: /system\(.*(play|pause)/ },
    { clip: "09", screen: "desktop", want: /says:.*gemini/i },
    { clip: "10", screen: "desktop", want: /youtube/i },
    { clip: "11", screen: "store", want: /scroll\(.*down|press_keys\(.*(down|space)/i },
    { clip: "12", screen: "store", want: /window\(.*minimize/ },
  ];
}

function rms(pcm: Int16Array): number {
  let sum = 0;
  let used = 0;
  for (const s of pcm)
    if (Math.abs(s) > 200) {
      sum += s * s;
      used += 1;
    }
  return Math.sqrt(sum / Math.max(1, used));
}

/** Looping room sound at a level relative to the speech, in dB. */
function room(kind: string, folder: string, speech: number): (at: number) => number {
  const at = (db: number) => speech * 10 ** (db / 20);
  if (kind === "talk") {
    const chat = readPcm(join(folder, "chat.wav"));
    const gain = at(-12) / rms(chat);
    return (i) => chat[i % chat.length]! * gain;
  }
  if (kind === "noise") {
    // Fan and street: low-passed noise, 12 dB under the voice.
    let low = 0;
    return () => {
      low += (Math.random() - 0.5 - low) * 0.15;
      return low * at(-12) * 11;
    };
  }
  if (kind === "game") {
    // Rumble, a four-note loop and a burst of shots every 2.6 s, 8 dB under the voice.
    const notes = [220, 277, 330, 440];
    return (i) => {
      const t = i / 16000;
      const note = notes[Math.floor(t * 3) % 4]!;
      const music = Math.sin(2 * Math.PI * note * t) * 0.5 + Math.sin(2 * Math.PI * note * 2 * t) * 0.2;
      const shot = t % 2.6 < 0.9 ? (Math.random() * 2 - 1) * Math.exp(-((t % 0.15) * 30)) * 2.4 : 0;
      return (music + shot + Math.sin(2 * Math.PI * 55 * t) * 0.5) * at(-8);
    };
  }
  return () => (Math.random() - 0.5) * 30;
}

function merge(into: Record<string, any>, patch: Record<string, any>) {
  for (const [key, value] of Object.entries(patch)) {
    if (value === null) delete into[key];
    else if (value && typeof value === "object" && !Array.isArray(value)) merge((into[key] ??= {}), value);
    else into[key] = value;
  }
}

async function bench([folder, wavs, kind, patch = "{}", only = ""]: string[]) {
  const model = process.env.MODEL ?? "gemini-live-1";
  const list = cases().filter((c) => !only || only.split(",").includes(c.clip));
  const clips = list.map((c) => readPcm(join(wavs!, `${c.clip}.wav`)));
  const world = new World(folder!, list[0]!.screen);
  let picture = "";
  const frame = () => {
    try {
      picture = world.frame();
    } catch {
      // No picture for this screen: keep the last one.
    }
    return picture;
  };
  const sound = room(kind!, wavs!, rms(clips[0]!));
  const started = Date.now();
  const line = (text: string) => process.env.TRACE && console.log(`  [${((Date.now() - started) / 1000).toFixed(1)}] ${text}`);
  const stats = { interrupted: 0, cancelled: 0, extra: [] as string[], prompt: [] as number[], cached: 0, input: 0, output: 0, usd: 0, details: "", replies: 0, opened: 0, closed: 0 };
  let log: string[] = [];
  let heard = "";
  let speaking = false;
  let endAt = 0;
  let firstAction = 0;
  let firstTurn = 0;
  let lastEvent = Date.now();
  let busy = 0;
  const isReady = Promise.withResolvers<void>();
  const net: typeof nodeNet = {
    ...nodeNet,
    async socket(url, init, onEvent) {
      const handle = await nodeNet.socket(url, init, (event) => {
        if (event.type === "message") {
          const usage = JSON.parse(event.text).usageMetadata;
          if (usage) {
            stats.prompt.push(usage.promptTokenCount ?? 0);
            stats.cached += usage.cachedContentTokenCount ?? 0;
            stats.details = JSON.stringify({ prompt: usage.promptTokensDetails, cache: usage.cacheTokensDetails });
            line(`usage ${JSON.stringify(usage)}`);
          }
        } else {
          line(JSON.stringify(event));
          if (event.type === "closed") stats.closed += 1;
        }
        onEvent(event);
      });
      return {
        close: () => handle.close(),
        send(text) {
          if (!text.startsWith('{"setup"')) return handle.send(text);
          stats.opened += 1;
          const setup = JSON.parse(text);
          line(`setup, handle ${Boolean(setup.setup.sessionResumption?.handle)}`);
          merge(setup.setup, JSON.parse(patch));
          handle.send(JSON.stringify(setup));
        },
      };
    },
  };
  const config = { ...DEFAULT_CONFIG, provider: "gemini" as const };
  const brain = createGeminiBrain({
    model,
    voice: "Kore",
    endpoint: null,
    language: "pt-BR",
    systemPrompt: systemPrompt({
      config,
      providerName: "Google Gemini",
      model,
      desktop: { foreground: null, windows: [], monitor: { width: 2560, height: 1080, scale: 1 }, monitorCount: 1, browser: "Opera GX", localTime: "domingo, 27/12/2026 15:12" },
    }),
    tools: TOOLS,
    net,
    config,
    events: {
      ready: () => isReady.resolve(),
      userSpeaking() {},
      userText(text, final) {
        if (final) {
          heard += `${text} | `;
          line(`heard: ${text}`);
        }
      },
      modelText(text, final) {
        lastEvent = Date.now();
        if (final) {
          log.push(`says: ${text}`);
          line(`says: ${text}`);
        }
      },
      audio() {
        lastEvent = Date.now();
        if (!speaking && endAt) firstAction ||= Date.now();
      },
      interrupted() {
        line("interrupted");
        if (!speaking) stats.interrupted += 1;
      },
      toolCalls(calls) {
        lastEvent = Date.now();
        if (endAt && !speaking) firstTurn ||= Date.now();
        for (const call of calls) {
          log.push(`${call.name}(${JSON.stringify(call.args)})`);
          line(log.at(-1)!);
        }
        busy += 1;
        const results = calls.map((call) => ({ ...world.run(call), image: frame() }));
        setTimeout(() => {
          busy -= 1;
          lastEvent = Date.now();
          brain.sendToolResults(results);
        }, 400);
      },
      toolCancelled(ids) {
        line("cancelled");
        if (!speaking) stats.cancelled += ids.length;
      },
      turnEnd() {
        stats.replies += 1;
        lastEvent = Date.now();
      },
      usage(u) {
        stats.input += u.inputTokens;
        stats.output += u.outputTokens;
        stats.usd += u.usd ?? 0;
      },
      failed(message, info) {
        console.log(`FAILED ${message} ${info.detail}`);
        process.exit(1);
      },
    },
  });
  void brain.connect();
  await isReady.promise;
  brain.sendFrame(frame());
  // One steady 40 ms microphone; the clips are mixed into the room sound.
  let clock = Date.now();
  let position = 0;
  let clip: Int16Array | null = null;
  let clipAt = 0;
  const pumpMic = setInterval(() => {
    while (Date.now() >= clock) {
      clock += 40;
      const chunk = new Int16Array(640);
      for (let i = 0; i < 640; i++) {
        const voice = clip ? (clip[clipAt + i] ?? 0) : 0;
        chunk[i] = Math.max(-32768, Math.min(32767, Math.round(sound(position + i) + voice)));
      }
      position += 640;
      if (clip) {
        clipAt += 640;
        if (clipAt >= clip.length) {
          clip = null;
          speaking = false;
          endAt = lastEvent = Date.now();
          line("end of speech");
        }
      }
      brain.sendAudio(chunk);
    }
  }, 10);
  const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));
  await sleep(1500);
  const rows: string[] = [];
  let good = 0;
  const times: number[] = [];
  for (const [index, item] of list.entries()) {
    if (log.length) stats.extra.push(...log);
    log = [];
    heard = "";
    firstAction = firstTurn = endAt = 0;
    if (world.screen !== item.screen || index === 0) {
      world.screen = item.screen;
      brain.sendFrame(frame());
    }
    clipAt = 0;
    speaking = true;
    // Clips end with silence from the synthesiser: cut it so the clock starts at the last word.
    let last = clips[index]!.length;
    while (last > 0 && Math.abs(clips[index]![last - 1]!) < 300) last -= 1;
    clip = clips[index]!.subarray(0, last);
    line(`--- ${item.clip}`);
    while (speaking) await sleep(20);
    const limit = Date.now() + 12000;
    let doneAt = 0;
    while (Date.now() < limit) {
      await sleep(50);
      if (!doneAt && item.want.test(log.join("\n"))) doneAt = Date.now();
      if (doneAt && !busy && Date.now() - lastEvent > 1800) break;
      if (!doneAt && !busy && Date.now() - lastEvent > 6000) break;
    }
    const first = [firstTurn, firstAction].filter(Boolean).sort()[0] ?? 0;
    if (doneAt) good += 1;
    if (first) times.push((first - endAt) / 1000);
    rows.push(`    ${doneAt ? "ok  " : "MISS"} ${item.clip} ${first ? ((first - endAt) / 1000).toFixed(2) : "-"}s heard "${heard.replace(/ \| $/, "")}" -> ${log.join(" ; ").slice(0, 220)}`);
    log = [];
  }
  clearInterval(pumpMic);
  brain.close();
  times.sort((a, b) => a - b);
  console.log(
    `=== ${kind} ${patch}\n${rows.join("\n")}\n  ${good}/${list.length} ok, first action median ${times[times.length >> 1]?.toFixed(2)}s max ${times.at(-1)?.toFixed(2)}s, interruptions outside speech ${stats.interrupted}, cancelled ${stats.cancelled}, sessions ${stats.opened}, dropped ${stats.closed}\n  tokens in ${stats.input} (cached ${stats.cached}) out ${stats.output}, engine cost US$${stats.usd.toFixed(4)}, ${((Date.now() - started) / 1000).toFixed(0)}s\n  prompt sizes ${stats.prompt.join(" ")}\n  last ${stats.details}${stats.extra.length ? `\n  between commands: ${stats.extra.join(" ; ")}` : ""}`,
  );
  process.exit(0);
}
