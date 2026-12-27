// Drives the real app through its debug port: types commands (or plays a WAV as the microphone) and prints
// what the HUD shows. It moves the real mouse. Usage:
//   node tests/live/app.ts <exe> <dataDir> "command one" "command two" ...
//   A command that starts with js: runs in the HUD page (I = invoke), e.g. "js:return await I('app_info')".
//   env: LOWFLY_CAPTURABLE=1 lets screenshots show the pill and the overlay, WAV=file.wav (fake microphone), LIMIT=seconds per command, SHOT=folder for screenshots, KEEP=1
import { spawn } from "node:child_process";
import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { attach, sleep } from "./devtools.ts";

const [exe, dataDir, ...commands] = process.argv.slice(2);
if (!exe || !dataDir) throw new Error("usage: app.ts <exe> <dataDir> [command...]");
const port = process.env.PORT ?? "9337";
const limit = Number(process.env.LIMIT ?? 25) * 1000;
const shots = process.env.SHOT;
const args = process.env.WAV
  ? `--use-fake-device-for-media-stream --use-file-for-fake-audio-capture=${process.env.WAV}%noloop`
  : "";
const child = spawn(exe, [], {
  env: { ...process.env, LOWFLY_DATA_DIR: dataDir, LOWFLY_DEBUG_PORT: port, LOWFLY_BROWSER_ARGS: args },
  stdio: "ignore",
});
const started = Date.now();
const stamp = () => `${((Date.now() - started) / 1000).toFixed(1).padStart(5)}s`;
const say = (...parts: unknown[]) => console.log(stamp(), ...parts);

type Json = Record<string, any>;
const invoke = "const I=window.__TAURI_INTERNALS__.invoke;";
let failed = false;
try {
  const hud = await attach(port, "hud", (text) => say("PAGE ERROR", text));
  await hud.js("for(let i=0;i<50&&!globalThis.lowfly;i++)await new Promise(r=>setTimeout(r,100));");
  say("HUD ready");
  const snapshot = () =>
    hud.js("const s=lowfly.getSnapshot();return {...s,confirm:s.confirm&&{...s.confirm}}") as Promise<Json>;
  const shot = async (name: string) => {
    if (!shots) return;
    mkdirSync(shots, { recursive: true });
    const jpeg = (await hud.js(`${invoke}return (await I('observe',{opts:{maxWidth:1680}})).jpeg`)) as string;
    writeFileSync(join(shots, `${name}-tela.jpg`), Buffer.from(jpeg, "base64"));
    const page = await hud.send("Page.captureScreenshot", { format: "png" });
    if (page.result) writeFileSync(join(shots, `${name}-hud.png`), Buffer.from(page.result.data, "base64"));
  };
  await hud.js("globalThis.lowflyTrace=[];");
  const trace = async () => {
    for (const item of (await hud.js("return lowflyTrace.splice(0)")) as Json[])
      say(`      ${item.name} ${JSON.stringify(item.args)} -> ${JSON.stringify({ ...item.output, items: undefined }).slice(0, 420)}`);
  };
  let last = "";
  const show = (s: Json) => {
    const line = [
      s.phase,
      s.action ?? "",
      s.confirm ? `CONFIRM ${s.confirm.title}: ${s.confirm.detail} auto=${s.confirm.autoAt !== null}` : "",
      s.userText ? `user="${s.userText}"` : "",
      s.modelText ? `model="${s.modelText}"` : "",
      s.error ? `ERROR ${s.error.message} (${s.error.fix})` : "",
    ].join(" | ");
    if (line !== last) say(line);
    last = line;
  };
  if (process.env.WAV) commands.unshift("");
  let index = 0;
  for (const command of commands) {
    index += 1;
    say(`>>> ${command || "(voz)"}`);
    if (command.startsWith("js:")) {
      say("      ", JSON.stringify(await hud.js(invoke + command.slice(3)).catch((e) => String(e))));
      await shot(String(index));
      continue;
    }
    if (command) await hud.js(`lowfly.sendText(${JSON.stringify(command)});`);
    else await hud.js("await lowfly.start();");
    const from = Date.now();
    let quietSince = 0;
    let busy = false;
    while (Date.now() - from < limit) {
      await trace();
      const s = await snapshot();
      show(s);
      if (["acting", "thinking", "speaking", "confirming", "yielding"].includes(s.phase)) busy = true;
      const quiet = s.phase === "listening" && (busy || Date.now() - from > (command ? 9000 : limit));
      if (!quiet) quietSince = 0;
      else if (!quietSince) quietSince = Date.now();
      if (quietSince && Date.now() - quietSince > (command ? 2200 : 6000)) break;
      if (s.phase === "error") break;
      await sleep(80);
    }
    const s = await snapshot();
    say(`<<< ${((Date.now() - from) / 1000).toFixed(1)}s tokens=${s.usage.inputTokens}+${s.usage.outputTokens} usd=${s.usage.usd}`);
    await shot(String(index));
  }
  await hud.js("lowfly.stop();");
  await sleep(300);
  if (!process.env.KEEP) await hud.js(`${invoke}void I('quit_app');`).catch(() => {});
} catch (error) {
  failed = true;
  say("FAILED", error);
}
if (!process.env.KEEP) {
  await Promise.race([new Promise((done) => child.on("exit", done)), sleep(2500)]);
  if (child.exitCode === null) child.kill();
}
process.exit(failed ? 1 : 0);
