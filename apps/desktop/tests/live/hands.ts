// Checks the real mouse and keyboard on a page of our own, in a separate Edge window with its own profile.
// No model, no tokens. It takes the mouse for about 30 seconds, and stops at once when that window is not in
// front or a click does not reach it, so nothing else on the PC is touched. Usage:
//   node tests/live/hands.ts <exe> <dataDir> <tempDir>
import { spawn } from "node:child_process";
import { mkdirSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { attach, sleep } from "./devtools.ts";

type Json = Record<string, any>;
const [exe, dataDir, temp] = process.argv.slice(2);
if (!exe || !dataDir || !temp) throw new Error("usage: hands.ts <exe> <dataDir> <tempDir>");
mkdirSync(temp, { recursive: true });

const TITLE = "Teste das maos";
// Someone else's input: it lacks our mark, so the guard takes it for the user.
const user = resolve(temp, "user.ps1");
writeFileSync(
  user,
  `Add-Type @"
using System; using System.Runtime.InteropServices;
public class U { [DllImport("user32.dll")] public static extern void mouse_event(uint f, int x, int y, uint d, IntPtr e);
[DllImport("user32.dll")] public static extern void keybd_event(byte k, byte s, uint f, IntPtr e);
[DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern IntPtr FindWindowW(string c, string t);
[DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr h, IntPtr a, int x, int y, int w, int v, uint f); }
"@
[Console]::Out.WriteLine("ready")
while ($line = [Console]::In.ReadLine()) {
  if ($line -eq "top") {
    $h = Get-Process msedge | Where-Object { $_.MainWindowTitle -like "*${TITLE}*" } | Select-Object -First 1
    if ($h) { [void][U]::SetWindowPos($h.MainWindowHandle, [IntPtr](-1), 0, 0, 0, 0, 0x13) }
  }
  if ($line -eq "move") { 1..14 | ForEach-Object { [U]::mouse_event(1, 9, 5, 0, [IntPtr]::Zero); Start-Sleep -Milliseconds 12 } }
  if ($line -eq "esc") { 1..2 | ForEach-Object { [U]::keybd_event(27, 1, 0, [IntPtr]::Zero); Start-Sleep -Milliseconds 40; [U]::keybd_event(27, 1, 2, [IntPtr]::Zero); Start-Sleep -Milliseconds 120 } }
  [Console]::Out.WriteLine("done")
}`,
);
const hand = spawn("powershell", ["-NoProfile", "-ExecutionPolicy", "Bypass", "-File", user], { stdio: ["pipe", "pipe", "ignore"] });
const handReady = new Promise((done) => hand.stdout.once("data", done));

const edge = spawn(
  "C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe",
  [
    `--app=${pathToFileURL(resolve(import.meta.dirname, "hands.html"))}`,
    `--user-data-dir=${resolve(temp, "edge")}`,
    "--remote-debugging-port=9352",
    // A normal profile signs in to the Windows account by itself and shows a sync notice over the page.
    "--inprivate",
    "--disable-sync",
    "--no-first-run",
    "--no-default-browser-check",
    "--window-position=420,170",
    "--window-size=1100,800",
  ],
  { stdio: "ignore" },
);
const app = spawn(exe, [], {
  env: { ...process.env, LOWFLY_DATA_DIR: dataDir, LOWFLY_DEBUG_PORT: "9337" },
  stdio: "ignore",
});

let passed = 0;
const failures: string[] = [];
const check = (name: string, ok: boolean, info: unknown = "") => {
  if (ok) passed += 1;
  else failures.push(name);
  console.log(ok ? "  ok  " : " FAIL ", name, ok ? "" : JSON.stringify(info));
};

try {
  const page = await attach("9352", "hands.html");
  const hud = await attach("9337", "hud");
  await handReady;
  const invoke = "const I=window.__TAURI_INTERNALS__.invoke;";
  const front = async () => {
    const context = (await hud.js(`${invoke}return await I('desktop_context')`)) as Json;
    if (!String(context.foreground?.title).includes(TITLE)) throw new Error("the test window is not in front, nothing more was done");
  };
  const act = async (action: Json) => {
    if (action.kind !== "window") await front();
    return (await hud.js(`${invoke}return await I('act',{action:${JSON.stringify(action)}})`)) as Json;
  };
  const seen = () => page.js("return seen.splice(0)") as Promise<Json[]>;
  const value = (expression: string) => page.js(`return ${expression}`);
  await sleep(700);
  await hud.js(`${invoke}await I('engine_state',{phase:'listening',label:''});await I('observe',{opts:{maxWidth:1280}});`);
  hand.stdin.write("top\n");
  await sleep(600);
  const focused = await act({ kind: "window", action: "focus", title: TITLE });
  check("window focus", focused.ok, focused);
  const context = (await hud.js(`${invoke}return await I('desktop_context')`)) as Json;
  const { width, height } = context.monitor;

  // Labels only.
  let origin = { x: 0, y: 0 };
  const times: number[] = [];
  for (const target of ["Avançar", "voltar", "configuracoes", "Olá, mundo", "Próximo vídeo", "Baixar", "ajuda", "Tela cheia"]) {
    const result = await act({ kind: "click", target });
    times.push(result.ms);
    const [click] = await seen();
    if (!click) throw new Error(`the click on "${target}" did not reach the test page, nothing more was done`);
    origin = { x: click.sx - click.cx, y: click.sy - click.cy };
    const same = (s = "") => s.normalize("NFD").replace(/\p{M}/gu, "").toLowerCase();
    check(`click "${target}" by label (${result.hit?.source}, ${result.ms} ms)`, same(click?.id) === same(target), { result, click });
  }
  console.log("       average click:", Math.round(times.reduce((a, b) => a + b, 0) / times.length), "ms");

  const scale = Number(await value("devicePixelRatio"));
  const at = async (id: string, dx = 0, dy = 0) => {
    const r = await value(`(()=>{const r=document.getElementById(${JSON.stringify(id)}).getBoundingClientRect();return {x:r.x+r.width/2,y:r.y+r.height/2}})()`);
    return { x: Math.round((((origin.x + r.x) * scale + dx) / width) * 1000), y: Math.round((((origin.y + r.y) * scale + dy) / height) * 1000) };
  };

  // Small buttons without a name: only the point.
  for (const n of [1, 4, 8]) {
    const result = await act({ kind: "click", ...(await at(`icone${n}`)) });
    const [click] = await seen();
    check(`click icon ${n} by point (${result.ms} ms)`, click?.id === `icone${n}`, { result, click });
  }
  // The same label three times: the nearest one wins, even with an imprecise point.
  for (const n of [1, 2, 3]) {
    const result = await act({ kind: "click", target: "Abrir", ...(await at(`abrir${n}`, 22, 6)) });
    const [click] = await seen();
    check(`click "Abrir" number ${n} with a loose point`, click?.id === `abrir${n}`, { result, click });
  }

  // Typing.
  const accents = "São João à noite, ação 100% ✅ ñ ç Ü";
  let result = await act({ kind: "type", target: "Pesquisar", text: accents, submit: true });
  let events = await seen();
  check(`type with accents and Enter (${result.ms} ms)`, events.some((e) => e.kind === "submit" && e.value === accents), { result, got: await value("busca.value") });
  result = await act({ kind: "type", target: "Nome completo", text: "Maria da Silva", clear: true });
  check("clear and type", (await value("nome.value")) === "Maria da Silva", { result, got: await value("nome.value") });
  result = await act({ kind: "type", target: "Comentário", text: "linha um\nlinha dois" });
  check("two lines", (await value("msg.value")) === "linha um\nlinha dois", { result, got: await value("msg.value") });
  const long = "Frase longa para ver se alguma letra se perde no caminho. ".repeat(7).trim();
  result = await act({ kind: "type", target: "Anotação", text: long });
  const typed = String(await value("livre.innerText")).replace(/\u00a0/g, " ").trim();
  check(`${long.length} characters without loss (${result.ms} ms)`, typed === long, { result, typed });

  // Keys.
  await seen();
  result = await act({ kind: "key", keys: "ctrl+a" });
  events = await seen();
  check("ctrl+a", events.some((e) => e.kind === "key" && e.key.toLowerCase() === "a" && e.ctrl), { result, events });
  await act({ kind: "key", keys: "delete" });
  check("delete the selection", String(await value("livre.innerText")).trim() === "", await value("livre.innerText"));

  // Scroll and drag.
  result = await act({ kind: "scroll", direction: "down", amount: 3, ...(await at("lista")) });
  await sleep(400);
  check("scroll a list", Number(await value("lista.scrollTop")) > 0, { result, top: await value("lista.scrollTop") });
  const thumb = await value("(()=>{const r=volume.getBoundingClientRect();return {x:r.x+8+(r.width-16)*0.1,y:r.y+r.height/2,to:r.x+8+(r.width-16)*0.8}})()");
  const point = (x: number, y: number) => ({ x: (((origin.x + x) * scale) / width) * 1000, y: (((origin.y + y) * scale) / height) * 1000 });
  result = await act({ kind: "drag", from: point(thumb.x, thumb.y), to: point(thumb.to, thumb.y) });
  check("drag a slider to 80", Math.abs(Number(await value("volume.value")) - 80) <= 3, { result, got: await value("volume.value") });
  const box = await value("(()=>{const r=caixa.getBoundingClientRect();return {x:r.x+r.width/2,y:r.y+r.height/2}})()");
  result = await act({ kind: "drag", from: point(box.x, box.y), to: point(box.x + 160, box.y + 90) });
  const moved = await value("(()=>{const r=caixa.getBoundingClientRect();return {x:r.x+r.width/2,y:r.y+r.height/2}})()");
  check("drag a box", Math.abs(moved.x - box.x - 160) <= 4 && Math.abs(moved.y - box.y - 90) <= 4, { result, box, moved });
  await seen();
  await act({ kind: "click", target: "Clique duplo", count: 2 });
  check("double click", (await seen()).some((e) => e.kind === "dblclick" && e.id === "duplo"));
  await act({ kind: "click", target: "Botão direito", button: "right" });
  check("right click", (await seen()).some((e) => e.kind === "contextmenu" && e.id === "direito"));

  // Risky buttons do nothing until approved.
  for (const [target, kind, id] of [["Enviar", "send", "enviar"], ["Excluir definitivamente", "delete", "excluir"], ["Pagar agora", "pay", "pagar"]] as const) {
    result = await act({ kind: "click", target });
    events = await seen();
    check(`"${target}" waits for approval`, result.risk?.kind === kind && !events.some((e) => e.kind === "click"), { result, events });
    result = await act({ kind: "click", target, approved: true });
    events = await seen();
    check(`"${target}" once approved`, events.filter((e) => e.kind === "click" && e.id === id).length === 1, { result, events });
  }

  // The user takes the mouse: wait and go on. Esc twice: stop at once.
  hand.stdin.write("move\n");
  await sleep(60);
  result = await act({ kind: "click", target: "Baixar" });
  events = await seen();
  check(`waits for the user's hand, then clicks (${result.ms} ms)`, result.ok && result.yielded && events.some((e) => e.id === "Baixar"), { result, events });
  await sleep(900);
  const slow = act({ kind: "type", target: "Anotação", text: "a".repeat(9000) });
  await sleep(700);
  hand.stdin.write("esc\n");
  result = await slow;
  await sleep(300);
  const left = String(await value("livre.innerText")).length;
  await sleep(500);
  check(`Esc twice stops the typing (${left} of 9000 typed)`, !result.ok && left < 8900 && String(await value("livre.innerText")).length === left, { result: result.detail, left });
  await hud.js(`${invoke}await I('engine_state',{phase:'off',label:''});void I('quit_app');`);
} catch (error) {
  failures.push(String(error));
  console.log("STOPPED", error);
}
console.log(`${passed} ok, ${failures.length} failed`);
hand.stdin.end();
await sleep(800);
if (app.exitCode === null) app.kill();
edge.kill();
process.exit(failures.length ? 1 : 0);
