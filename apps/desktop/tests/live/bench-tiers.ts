/**
 * Synthetic policy checks. Each entry has {id,category,language,utterance,expected}.
 * From 301 on, `group` says why the phrase is there: null means that the model has to decide.
 * "held_out" was written before the grammar was rewritten, "after" when it was finished.
 * spoken_answer carries a risk kind. reflex may include an explicit test githubLogin.
 * uia_pick has an ordered list of {id,name} and expects one id or null. side_talk
 * expects whether an utterance is directly actionable locally, not speaker identity.
 * risky_name runs against the production Rust function, never a JS approximation.
 * No desktop changes or provider requests. Times exclude I/O, heap setup and Rust.
 */
import { readFileSync } from "node:fs";
import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import assert from "node:assert/strict";
import { DEFAULT_CONFIG, type Language, type ScreenItem } from "../../src/shared/types.ts";
import { hasClipboardIntent, spokenAnswer, wantsStop } from "../../src/engine/session.ts";
import { decideLocal, type LocalCommand } from "../../src/engine/reflex.ts";

interface Case {
  id: number;
  category: "reflex" | "wants_stop" | "spoken_answer" | "clipboard_intent" | "side_talk" | "uia_pick" | "risky_name";
  language: Language;
  utterance: string;
  risk?: "send" | "delete" | "pay" | "other";
  githubLogin?: string;
  items?: { id: number; name: string }[];
  group?: string;
  expected: string | boolean | number | null;
}

function canonical(hit: LocalCommand | null): string | null {
  if (!hit) return null;
  if (hit.kind === "dictation") return hit.active ? "dictation:start" : "dictation:stop";
  if (hit.kind !== "action") return hit.kind;
  const a = hit.action;
  switch (a.kind) {
    case "open_url": return "open_url:" + a.url;
    case "open_app": return "open_app:" + a.name;
    case "key": return "key:" + a.keys;
    case "scroll": return "scroll:" + a.direction;
    case "system": return [a.kind, a.action, a.value].filter(v => v !== undefined).join(":");
    case "window": return "window:" + a.action;
    default: return a.kind;
  }
}

const cases: Case[] = JSON.parse(readFileSync(new URL("./eval-decision-300.json", import.meta.url), "utf8"));
assert.deepEqual(cases.map(c => c.id), cases.map((_, i) => i + 1));

const checks = cases.filter(c => c.category !== "risky_name").map(c => {
  const config = { ...DEFAULT_CONFIG, localOnly: true, language: c.language };
  const items: ScreenItem[] | undefined = c.items?.map(({id, name}) => ({ id, name, x: id * 10, y: 200, role: "button", editable: false }));
  const ctx = { githubLogin: c.githubLogin, items, frameId: 7 };
  const run = () => {
    switch (c.category) {
      case "spoken_answer": return spokenAnswer(c.utterance, c.risk);
      case "clipboard_intent": return hasClipboardIntent(c.utterance);
      case "wants_stop": return wantsStop(c.utterance);
      case "side_talk": return !!decideLocal(c.utterance, config, ctx);
      case "reflex": return canonical(decideLocal(c.utterance, config, ctx));
      case "uia_pick": {
        const hit = decideLocal(c.utterance, config, ctx);
        if (hit === null) return null;
        return hit.kind === "action" && hit.action.kind === "click" && hit.action.frameId === 7 ? hit.action.id : "unexpected";
      }
    }
  };
  return { c, run };
});
const results = checks.map(({c, run}) => ({ c, actual: run() }));
const failed = results.filter(({c, actual}) => actual !== c.expected);
for (const {c, actual} of failed) console.error(JSON.stringify({id: c.id, group: c.group, text: c.utterance, expected: c.expected, actual}));
/** null and false: nothing is done here, and the model decides. */
const quiet = (value: unknown) => value === null || value === false;
const shouldBeQuiet = results.filter(({c}) => quiet(c.expected));
const timings: number[] = [];
for (let repeat = 0; repeat < 50; repeat++) {
  for (const { run } of checks) {
    const start = performance.now();
    run();
    timings.push((performance.now() - start) * 1000);
  }
}
timings.sort((a,b) => a - b);
const percentile = (q: number) => +timings[Math.ceil(timings.length * q) - 1]!.toFixed(2);
console.log(JSON.stringify({
  cases: checks.length, passed: checks.length - failed.length,
  falsePositives: shouldBeQuiet.filter(({actual}) => !quiet(actual)).length, outOf: shouldBeQuiet.length,
  otherAction: failed.filter(({c, actual}) => !quiet(c.expected) && !quiet(actual)).length,
  missed: failed.filter(({actual}) => quiet(actual)).length,
  unit: "us", p50: percentile(.5), p95: percentile(.95),
}));
if (failed.length) process.exitCode = 1;
if (!process.argv.includes("--ts-only")) {
  const result = spawnSync("cargo", ["test", "--manifest-path", "src-tauri/Cargo.toml", "--locked", "--lib", "decision_fixture_risky_names", "--", "--nocapture"], {
    cwd: fileURLToPath(new URL("../../", import.meta.url)), encoding: "utf8", windowsHide: true,
  });
  if (result.status !== 0 || !result.stdout.includes("1 passed")) {
    console.error(result.error ?? "", result.stderr.slice(-1800), result.stdout.slice(-600));
    process.exitCode = 1;
  } else console.log("Rust risky_name: 35/35");
}
