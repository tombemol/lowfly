// Voice routines, typed commands, and what the session report counts.
import assert from "node:assert/strict";
import { test } from "node:test";
import { rig, sleep, until } from "./session-rig.ts";

// Saved the way RoutinesSection.tsx writes the steps.
const music = {
  id: "r1", name: "Hora da música", trigger: "hora da música", enabled: true,
  steps: [{ name: "open_app", args: { name: "Spotify" } }, { kind: "system", action: "volume_set", value: 40 }, { kind: "system", action: "play_pause" }],
};
const long = {
  id: "r2", name: "Arrumar janelas", trigger: "arruma as janelas", enabled: true,
  steps: Array.from({ length: 6 }, (_, i) => ({ kind: "window", action: "minimize", title: `Janela ${i + 1}` })),
};
const names = (r: ReturnType<typeof rig>) => r.log.acts.map((a) => a.action ?? a.name ?? a.target);

test("a routine phrase is carried out once, not by the routine and again by the model", async () => {
  const r = rig({ gemini: true, config: { routines: [music] }, actMs: 30 });
  await r.on();
  r.server.heard("hora da música");
  r.server.call("g1", "open_app", { name: "Spotify" });
  await until(() => r.log.results.flat().some((x) => x.id === "g1"), 1000, "the result of g1");
  r.server.call("g2", "system", { action: "play_pause" });
  await sleep(400);
  r.engine.stop();
  assert.deepEqual(names(r), ["Spotify", "volume_set", "play_pause"]);
});

test("a routine starts at once although the model stays silent", async () => {
  const r = rig({ gemini: true, config: { routines: [music] } });
  await r.on();
  for (let i = 0; i < 25; i += 1) (r.mic(0.6), await sleep(8));
  r.server.heard("hora da música");
  const quiet = setInterval(() => r.mic(0.02), 40);
  await until(() => r.log.acts.length, 3000, "the first step");
  clearInterval(quiet);
  r.engine.stop();
});

test("a stop word over a running routine stops it", async () => {
  for (const word of ["para", "para tudo", "não, espera"]) {
    const r = rig({ gemini: true, config: { routines: [long] }, actMs: 150 });
    await r.on();
    r.engine.runRoutine("r2");
    await sleep(200);
    r.server.heard(word);
    await sleep(1200);
    r.engine.stop();
    assert.ok(r.log.acts.length <= 3, `"${word}" during step 2: ${r.log.acts.length} of 6 steps ran`);
  }
});

test("a routine phrase said while an action still runs is not lost", async () => {
  const r = rig({ config: { routines: [music] }, actMs: 300 });
  await r.on();
  r.events.toolCalls([{ id: "1", name: "click", args: { target: "OK" } }]);
  await sleep(50);
  r.events.userText("hora da música", true);
  await sleep(1500);
  r.engine.stop();
  assert.ok(names(r).includes("Spotify"), `ran: ${names(r)}`);
});

test("a routine run while LowFly is off, with a step that needs a yes, asks or says it did not send", async () => {
  const hello = { id: "r3", name: "Bom dia", trigger: "bom dia família", enabled: true, steps: [{ kind: "type", text: "Bom dia!", submit: true }] };
  const r = rig({ config: { routines: [hello] }, act: (a) => (a.approved ? undefined : { risk: { kind: "send", label: "Enviar mensagem" } }) });
  await sleep(10);
  r.engine.runRoutine("r3");
  await sleep(3400);
  const { confirm, error } = r.snap();
  r.engine.stop();
  assert.ok(r.log.acts.some((a) => a.approved) || confirm || error, "not sent, and nothing told the user");
});

test("a typed stop word cuts the running action and is told to the model", async () => {
  for (const word of ["para", "para tudo", "não, espera"]) {
    const r = rig({ actMs: 600 });
    await r.on();
    r.events.userText("baixa os três arquivos", true);
    r.events.toolCalls([{ id: "1", name: "click", args: { target: "Baixar 1" } }]);
    await sleep(50);
    r.engine.sendText(word);
    await until(() => r.log.results.length, 1000, "the tool result");
    await sleep(50);
    r.engine.stop();
    assert.ok(r.log.cancels > 0, `"${word}": the hands kept going`);
    const told = JSON.stringify([r.log.results.flat().map(({ output }) => [output.detail, output.user]), r.log.texts]);
    assert.ok(/stop or correct/i.test(told) || told.includes(`"${word}"`), told);
  }
});

test("a command typed while LowFly refused to start does not run in a later session", async () => {
  const r = rig({ config: { localOnly: true } });
  await sleep(10);
  r.engine.sendText("manda bom dia pro grupo da família");
  await sleep(50);
  assert.ok(r.snap().error, "local-only mode refuses Gemini");
  r.setConfig({ localOnly: false });
  await r.engine.start();
  await until(() => r.snap().phase === "listening");
  await sleep(50);
  r.engine.stop();
  assert.deepEqual(r.log.texts, []);
});

test("a typed shortcut that could not be done reaches the model once, although somebody talks in the room", async () => {
  for (const reasonCode of ["target_not_found", "app_not_found", "catalogue_unavailable", "focus_denied", "shell_rejected"]) {
    const r = rig({ actMs: 200, act: () => ({ ok: false, changed: false, reasonCode }) });
    await r.on();
    r.engine.sendText("abre o Notion");
    await sleep(50);
    r.events.userText("mãe, a janta tá pronta?", true);
    await sleep(400);
    r.engine.stop();
    assert.equal(r.log.texts.filter((t) => t.includes("Notion")).length, 1, reasonCode);
  }
});

test("a typed shortcut that may still take effect is not handed to the model, which would do it twice", async () => {
  for (const reasonCode of ["launch_timeout", "window_state_timeout"]) {
    const r = rig({ act: () => ({ ok: false, changed: false, reasonCode }) });
    await r.on();
    r.engine.sendText("abre o Notion");
    await sleep(100);
    r.engine.stop();
    assert.equal(r.log.acts.length, 1);
    assert.deepEqual(r.log.texts, [], reasonCode);
  }
});

test("an action that was taken back or stopped is reported as cancelled, not as failed", async () => {
  for (const cut of [(r: ReturnType<typeof rig>) => r.events.toolCancelled(["1"]), (r: ReturnType<typeof rig>) => r.events.userText("para", false)]) {
    const r = rig({ actMs: 500 });
    await r.on();
    r.events.toolCalls([{ id: "1", name: "wait", args: { seconds: 2 } }]);
    await sleep(5);
    cut(r);
    await sleep(20);
    r.engine.stop();
    await sleep(5);
    const { totals, events } = r.log.reports[0];
    assert.deepEqual([totals.actionFailures, totals.actionCancellations], [0, 1]);
    assert.deepEqual(events.map((e: any) => e.kind).filter((k: string) => /^action_(failed|cancelled)$/.test(k)), ["action_cancelled"]);
  }
});

test("voice_to_action is measured only for a request somebody spoke", async () => {
  const samples = (r: ReturnType<typeof rig>) => r.log.reports[0].events.filter((e: any) => e.kind === "voice_to_action").length;

  const palette = rig({ config: { routines: [music] } });
  await palette.on();
  palette.options.onEouCommitted(500); // a noise that got no answer
  await sleep(1500);
  palette.engine.runRoutine("r1");
  await sleep(50);
  palette.engine.stop();
  assert.equal(samples(palette), 0, "a routine picked in the palette answered an old noise");

  const steps = rig({ actMs: 200 });
  await steps.on();
  steps.options.onEouCommitted(500);
  steps.events.userText("abre o Chrome e entra no YouTube", true);
  steps.events.toolCalls([{ id: "1", name: "open_app", args: { name: "Chrome" } }]);
  await sleep(50);
  steps.options.onEouCommitted(500); // a cough
  await until(() => steps.log.results.length === 1);
  steps.events.toolCalls([{ id: "2", name: "open_url", args: { url: "https://youtube.com" } }]);
  await until(() => steps.log.results.length === 2);
  steps.engine.stop();
  assert.equal(samples(steps), 1, "a cough during step 1 became the request behind step 2");
});

test("a pause with no player open does not end the routine", async () => {
  const meeting = { id: "r3", name: "Reunião", trigger: "modo reunião", enabled: true, steps: [{ kind: "system", action: "pause" }, { name: "open_app", args: { name: "Teams" } }] };
  const r = rig({ config: { routines: [meeting] }, act: (a) => a.action === "pause" ? { ok: false, reasonCode: "action_failed", detail: "Não sei se algo está tocando" } : undefined });
  await r.on();
  r.engine.runRoutine("r3");
  await sleep(600);
  r.engine.stop();
  assert.deepEqual(names(r), ["pause", "Teams"]);
});

test("a music stop command over a running action does not stop its task", async () => {
  for (const [said, cancels] of [["Stop the music", 0], ["para aí a música", 0], ["stop", 1], ["para aí", 1]] as const) {
    const r = rig({ actMs: 600 });
    await r.on();
    r.events.userText("download the three files", true);
    r.events.toolCalls([{ id: "1", name: "click", args: { target: "Download 1" } }]);
    await sleep(50);
    r.engine.sendText(said);
    await sleep(100);
    const n = r.log.cancels;
    r.engine.stop();
    assert.equal(Math.min(n, 1), cancels, said);
  }
});
