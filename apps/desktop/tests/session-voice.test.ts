// Dictation, the microphone and what is sent to the model while the user talks.
import assert from "node:assert/strict";
import { test } from "node:test";
import { rig, sleep, until } from "./session-rig.ts";

async function dictating() {
  const r = rig({ gemini: true });
  await r.on();
  r.emit("dictation-toggle");
  await sleep(20);
  return r;
}
const written = (r: ReturnType<typeof rig>) => r.log.inserted.join(" | ");

test("the dictation hotkey right after the last word inserts the sentence", async () => {
  const r = await dictating();
  r.server.heard("oi Ana ");
  r.server.heard("chego em dez minutos");
  await sleep(300);
  r.emit("dictation-toggle");
  await sleep(300);
  r.engine.stop();
  assert.match(written(r), /chego em dez minutos/i);
});

test("a pause in the middle of a dictation does not lose the first half", async () => {
  const r = await dictating();
  r.server.heard("oi Ana tudo bem");
  await sleep(300);
  r.server.bargeIn(); // the user goes on before the model said anything
  r.server.heard("chego em dez minutos");
  await sleep(300);
  r.server.done();
  await sleep(20);
  r.emit("dictation-toggle");
  await sleep(60);
  r.engine.stop();
  assert.match(written(r), /oi ana tudo bem.*chego em dez minutos/i);
});

test("the text is kept as a draft when the connection dies during a dictation", async () => {
  const r = rig();
  await r.on();
  r.emit("dictation-toggle");
  await sleep(20);
  r.events.userText("um parágrafo inteiro já ditado", true);
  await sleep(20);
  r.events.failed("A conexão com o Gemini caiu.", { retryable: true, fix: "retry" });
  await sleep(50);
  const draft = r.snap().dictationDraft;
  r.engine.stop();
  assert.match(String(draft), /parágrafo inteiro/);
});

test("dictated words are text: nothing is opened and the model does not talk over them", async () => {
  const r = await dictating();
  r.server.heard("amor abre o Spotify e coloca aquela música");
  r.server.call("g1", "open_app", { name: "Spotify" });
  await sleep(80);
  r.server.talks("Fechou, abrindo o Spotify!");
  await sleep(20);
  r.engine.stop();
  assert.deepEqual(r.log.acts, []);
  assert.equal(r.log.played, 0);
});

test("the last dictated words are not carried out after the dictation ended", async () => {
  const r = await dictating();
  r.server.heard("amor abre o Spotify por favor");
  await sleep(50);
  r.emit("dictation-toggle");
  await sleep(50);
  r.server.call("g1", "open_app", { name: "Spotify" }); // the model answers half a second late
  await sleep(80);
  r.engine.stop();
  assert.deepEqual(r.log.acts, []);
});

test("a fresh command 300 ms after stopping dictation is not mistaken for dictated text", async () => {
  const r = await dictating();
  r.server.heard("oi Ana, chego em dez minutos");
  r.server.done();
  r.server.heard("parar ditado");
  r.server.done();
  await until(() => !r.snap().dictating && r.log.inserted.length === 1, 1000, "dictation to finish");
  r.events.userSpeaking(true);
  r.server.heard("abre a calculadora");
  r.server.done();
  r.server.call("g1", "open_app", { name: "Calculadora" });
  await until(() => r.log.results.length, 1000, "the command result");
  r.engine.stop();
  assert.equal(r.log.acts.filter((a) => a.kind === "open_app").length, 1);
});

test("Gemini does not load Smart Turn when semantic EOU cannot use it", async () => {
  const r = rig({ gemini: true, config: { semanticEou: true } });
  let prepares = 0;
  r.shell.prepareEou = async () => (prepares += 1, true);
  await r.on();
  await sleep(20);
  r.engine.stop();
  assert.equal(prepares, 0);
});

test("the first PTT press is committed only after its pre-ready audio is sent", async () => {
  let commits = 0;
  const r = rig({ config: { captureMode: "ptt" }, brainPatch: { connect: async () => {}, commitPtt: () => void (commits += 1) } });
  r.emit("ptt-down");
  await until(() => r.log.brains.length, 1000, "the brain to be created");
  r.mic(0.6, 5);
  r.emit("ptt-up");
  assert.equal(commits, 0, "the provider is not ready yet");
  r.events.ready();
  await sleep(10);
  r.engine.stop();
  assert.equal(commits, 1);
});

test("the speech hints omit the title of the foreground window", async () => {
  const r = rig();
  r.screen.foreground = { title: "Resultado do exame de Ana - Opera", process: "opera.exe", hwnd: 11 };
  await r.on();
  const hints = r.options.sttHints.join(" ");
  r.engine.stop();
  assert.doesNotMatch(hints, /exame/);
});

test("a typed correction during a click reaches the model and its follow-up action runs", async () => {
  const r = rig({ actMs: 150 });
  await r.on();
  r.engine.sendText("Clica em Relatório de vendas.");
  r.events.toolCalls([{ id: "1", name: "click", args: { target: "Relatório de vendas" } }]);
  await sleep(20);
  r.engine.sendText("Não, o outro.");
  await until(() => r.log.texts.some((text) => text.includes("Não, o outro")), 1000, "the correction sent to the model");
  await until(() => r.log.results.some((batch) => batch.some((result) => result.id === "1")), 1000, "the first click to settle");
  r.events.toolCalls([{ id: "2", name: "click", args: { target: "Relatório de compras" } }]);
  await until(() => r.log.results.some((batch) => batch.some((result) => result.id === "2")), 1000, "the corrected click");
  const targets = r.log.acts.map((action) => action.target);
  r.engine.stop();
  assert.deepEqual(targets, ["Relatório de vendas", "Relatório de compras"]);
});

test("Gemini and OpenAI allow one identical retry after an action_failed with no change", async () => {
  for (const provider of ["gemini", "openai"] as const) {
    const r = rig({
      gemini: provider === "gemini",
      config: { provider },
      act: () => ({ ok: false, changed: false, reasonCode: "action_failed" }),
    });
    await r.on();
    r.events.userText("clica em OK", true);
    const args = { target: "OK" };
    for (const id of ["1", "2", "3"]) {
      r.events.toolCalls([{ id, name: "click", args }]);
      await until(() => r.log.results.flat().some((result) => result.id === id), 1000, `${provider} result ${id}`);
    }
    const results = r.log.results.flat();
    const actions = r.log.acts.length;
    r.engine.stop();
    assert.equal(actions, 2, provider);
    assert.equal(results.find((result) => result.id === "3")?.output.reason_code, "loop_blocked", provider);
  }
});

test("spoken dictation commands work although the model stays silent", async () => {
  const r = rig({ gemini: true });
  await r.on();
  const say = async (words: string) => {
    for (let i = 0; i < 25; i += 1) (r.mic(0.6), await sleep(8));
    r.server.heard(words);
    for (let i = 0; i < 60; i += 1) (r.mic(0.02), await sleep(40));
  };
  await say("modo ditado");
  assert.equal(r.snap().dictating, true, "\"modo ditado\" did not start it");
  await say("oi Ana chego em dez minutos");
  await say(" parar ditado");
  assert.equal(r.snap().dictating, false, "\"parar ditado\" did not end it");
  r.engine.stop();
});

test('"modo ditado" said while an action still runs starts the dictation', async () => {
  const r = rig({ actMs: 400 });
  await r.on();
  r.events.toolCalls([{ id: "1", name: "open_app", args: { name: "WhatsApp" } }]);
  await sleep(50);
  r.events.userText("modo ditado", true);
  await sleep(500);
  const on = r.snap().dictating;
  r.engine.stop();
  assert.equal(on, true);
});

test("releasing the push-to-talk key tells Gemini that the audio ended", async () => {
  const r = rig({ gemini: true, config: { captureMode: "ptt" } });
  await r.on();
  r.emit("ptt-down");
  r.mic(0.6, 20);
  const before = r.log.sent.length;
  r.emit("ptt-up");
  r.mic(0.02, 40); // 1.6 s of microphone after the release
  await sleep(20);
  r.engine.stop();
  const after = r.log.sent.slice(before);
  assert.ok(
    after.some((m) => m.realtimeInput?.audioStreamEnd) || after.filter((m) => m.realtimeInput?.audio).length >= 13,
    "neither audioStreamEnd nor the silence that ends the speech",
  );
});

test("the first push-to-talk command is kept when the key goes up before the session is ready", async () => {
  const r = rig({ gemini: true, config: { captureMode: "ptt" } });
  r.emit("ptt-down");
  await sleep(60);
  r.mic(0.6, 20);
  r.emit("ptt-up");
  r.mic(0.02, 3);
  r.server.raw({ setupComplete: {} });
  await sleep(60);
  r.engine.stop();
  const kinds = r.log.sent.map((m) => Object.keys(m.realtimeInput ?? m)[0]);
  assert.ok(kinds.includes("audio"), "the words said while connecting");
  assert.ok(kinds.indexOf("audioStreamEnd") > kinds.lastIndexOf("audio"), "and then their end");
});

test("with a video playing and nobody speaking, the screen is not sent again and again", async () => {
  const r = rig();
  await r.on();
  const video = setInterval(() => (r.screen.version += 1), 100);
  const sound = setInterval(() => r.mic(0.35), 40);
  await sleep(7000);
  const before = r.log.frames;
  await sleep(9000);
  clearInterval(video);
  clearInterval(sound);
  r.engine.stop();
  assert.ok(r.log.frames - before <= 2, `${r.log.frames - before} screenshots in nine seconds`);
});

test("a memory that was read while the room made a noise still reaches the model", async () => {
  const r = rig({ gemini: true, config: { memoryEnabled: true } });
  r.shell.vaultRecall = async () => {
    await new Promise((resolve) => setTimeout(resolve, 150));
    return [{ title: "Carro", snippet: "placa ABC1D23", relativePath: "", tags: [], score: 1 }];
  };
  await r.on();
  r.server.heard("qual é a placa do meu carro");
  r.server.call("m1", "recall_memory", { query: "placa carro" });
  await sleep(50);
  r.server.bargeIn(["m1"]);
  await until(() => r.log.texts.length, 1000, "the report to the model");
  r.engine.stop();
  assert.match(r.log.texts.join(" "), /ABC1D23|Call it again/);
});

test("the same click that changes nothing is stopped after a few tries", async () => {
  const r = rig({ act: () => ({ changed: false }) });
  await r.on();
  r.events.userText("abre o menu", true);
  for (let i = 1; i <= 10; i += 1) {
    r.events.toolCalls([{ id: `c${i}`, name: "click", args: { x: 500, y: 300 } }]);
    await until(() => r.log.results.length === i, 1000, `result ${i}`);
  }
  r.engine.stop();
  assert.ok(r.log.acts.length <= 3, `${r.log.acts.length} identical clicks ran`);
});

test("a spoken shortcut on Gemini runs once: the model's call, not a local one as well", async () => {
  const r = rig({ gemini: true });
  await r.on();
  r.server.heard("pausa a música");
  r.server.call("g1", "system", { action: "play_pause" });
  await until(() => r.log.results.length);
  await sleep(50);
  r.engine.stop();
  assert.equal(r.log.acts.length, 1);
});

test("an action that throws gives the model an error and the next one still runs", async () => {
  const r = rig();
  const real = r.shell.actAndObserve;
  let calls = 0;
  r.shell.actAndObserve = (a: any) => (++calls === 1 ? Promise.reject(new Error("A ação falhou")) : real(a));
  await r.on();
  for (const id of ["1", "2"]) {
    r.events.toolCalls([{ id, name: "click", args: { target: id } }]);
    await until(() => r.log.results.length === Number(id), 1000, `result ${id}`);
  }
  r.engine.stop();
  assert.deepEqual(r.log.results.map((batch) => batch[0].output.ok), [false, true]);
});

test("text typed while Gemini reconnects is sent once, on the new connection", async () => {
  const r = rig({ gemini: true });
  await r.on();
  const typed = () => r.log.sent.filter((m) => m.realtimeInput?.text?.includes("resumo da reunião")).length;
  r.server.drop();
  await sleep(30);
  r.engine.sendText("escreve um resumo da reunião");
  await sleep(60);
  r.server.raw({ setupComplete: {} });
  await sleep(60);
  r.engine.stop();
  assert.equal(r.log.sent.filter((m) => m.setup).length, 2, "it did not reconnect");
  assert.equal(typed(), 1);
});
