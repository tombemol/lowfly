// Words, calls and keys that arrive in an awkward order, and what each one may still change.
import assert from "node:assert/strict";
import { test } from "node:test";
import { rig, sleep, until, type Act } from "./session-rig.ts";

type Rig = ReturnType<typeof rig>;
const IDS = { usesUtteranceIds: true };
const call = (id: string, name: string, args: Record<string, unknown> = {}) => ({ id, name, args });
const approved = (r: Rig) => r.log.acts.filter((a) => a.approved).length;
const asksToSend = (a: Act) => (a.approved ? undefined : { risk: { kind: "send", label: "Enviar" } });

async function asking(config: Record<string, unknown>, brainPatch = {}) {
  const r = rig({ config, brainPatch, act: asksToSend });
  await r.on();
  r.events.toolCalls([call("1", "type_text", { text: "chego em dez minutos", submit: true })]);
  await until(() => r.snap().phase === "confirming", 1000, "the question");
  return r;
}
/** The cascade hands over the words, then asks if they still need the model. */
function heardByCascade(r: Rig, text: string): boolean {
  r.events.userText(text, true);
  return !r.options.onLocalReflex(text);
}
async function microphone(r: Rig, loudness: number, ms: number) {
  for (let t = 0; t < ms; t += 40) (r.mic(loudness), await sleep(40));
}

test("cascade: a refusal that also says what to do instead goes to the model, a plain answer does not", async () => {
  for (const [words, toModel, sent] of [["não, manda pra Maria", true, 0], ["não, espera", false, 0], ["sim", false, 1]] as const) {
    const r = await asking({ provider: "ollama", confirm: "ask" });
    assert.equal(heardByCascade(r, words), toModel, words);
    await sleep(20);
    r.engine.stop();
    assert.equal(approved(r), sent, words);
  }
});

test('cascade: "valeu" over the countdown is not a new request, which would drop the message', async () => {
  const r = await asking({ provider: "ollama", confirm: "countdown" });
  assert.equal(heardByCascade(r, "valeu"), false);
  await sleep(3200);
  r.engine.stop();
  assert.equal(approved(r), 1);
});

test('the countdown does not beat a "não" whose words take seconds to arrive', async () => {
  // OpenAI ends the speech up to four seconds after the last word. A local model ends it soon and transcribes slowly.
  for (const [provider, speech, transcription] of [["openai", 7000, 500], ["ollama", 700, 2700]] as const) {
    const ids = provider === "openai";
    const r = await asking({ provider, confirm: "countdown" }, ids ? IDS : {});
    r.events.userSpeaking(true, ids ? "u1" : undefined);
    await sleep(speech);
    r.events.userSpeaking(false);
    await sleep(transcription);
    r.events.userText("não, espera", true, ids ? "u1" : undefined);
    await sleep(6000);
    r.engine.stop();
    assert.equal(approved(r), 0, provider);
  }
});

test("OpenAI: a speech that a restart or a lost connection cut short does not hold the next countdown", async () => {
  for (const restart of [true, false]) {
    const r = rig({ config: { provider: "openai" }, brainPatch: IDS, act: asksToSend });
    await r.on();
    r.events.userSpeaking(true, "u1");
    if (restart) {
      r.engine.stop();
      await r.on();
    } else {
      r.events.reconnecting();
      r.events.resumed();
    }
    r.events.toolCalls([call("1", "type_text", { text: "chego em dez minutos", submit: true })]);
    await sleep(3200);
    r.engine.stop();
    assert.equal(approved(r), 1, restart ? "restart" : "reconnect");
  }
});

test("a cough over the clipboard question is not reported to the model as a refusal", async () => {
  const r = rig({ gemini: true });
  await r.on();
  r.server.heard("resume esse texto pra mim");
  r.server.call("c1", "read_clipboard");
  await until(() => r.snap().phase === "confirming", 1000, "the question");
  r.server.bargeIn(["c1"]);
  await until(() => r.log.texts.length, 4500, "the report to the model");
  r.engine.stop();
  assert.doesNotMatch(r.log.texts.join(" "), /declined/);
});

test('OpenAI: a "cancela" transcribed after the model began to act on it does not stop that action', async () => {
  const r = rig({ config: { provider: "openai" }, brainPatch: IDS, actMs: 150 });
  await r.on();
  r.events.userSpeaking(true, "u1");
  r.events.userSpeaking(false);
  r.events.toolCalls([call("1", "press_keys", { keys: "esc" })]);
  await sleep(30);
  r.events.userText("cancela", true, "u1");
  await until(() => r.log.results.length, 1000, "the result");
  // Said over the action, the same word does stop it.
  r.events.toolCalls([call("2", "press_keys", { keys: "esc" })]);
  await sleep(30);
  r.events.userSpeaking(true, "u2");
  r.events.userSpeaking(false);
  r.events.userText("cancela", true, "u2");
  await until(() => r.log.results.length === 2, 1000, "the second result");
  r.engine.stop();
  assert.deepEqual(r.log.results.map(([result]) => result.output.ok), [true, false]);
});

test('OpenAI: "para" stops the action although the user goes on talking before it is transcribed', async () => {
  const r = rig({ config: { provider: "openai" }, brainPatch: IDS, actMs: 3000 });
  await r.on();
  r.events.toolCalls([call("1", "click", { target: "Baixar" })]);
  await sleep(50);
  for (const id of ["u1", "u2"]) {
    r.events.userSpeaking(true, id);
    r.events.userSpeaking(false);
  }
  r.events.userText("para", true, "u1");
  await sleep(50);
  const { cancels } = r.log;
  r.engine.stop();
  assert.equal(cancels, 1);
});

const windows = {
  id: "r1", name: "Janelas", trigger: "janelas", enabled: true,
  steps: Array.from({ length: 4 }, (_, i) => ({ kind: "window", action: "minimize", title: `Janela ${i}` })),
};

test('OpenAI: "para" ends a routine although the model began to act on the word before it was transcribed', async () => {
  const r = rig({ config: { provider: "openai", routines: [windows] }, brainPatch: IDS, actMs: 150 });
  await r.on();
  r.engine.runRoutine!("r1");
  r.events.userSpeaking(true, "u1");
  r.events.userSpeaking(false);
  r.events.toolCalls([call("1", "press_keys", { keys: "esc" })]);
  await sleep(30);
  r.events.userText("para", true, "u1");
  await sleep(1000);
  r.engine.stop();
  assert.deepEqual(r.log.acts.map((a) => a.kind), ["window", "key"]);
});

test('"para" stops an action that is still waiting to learn which app rule applies', async () => {
  const r = rig({ config: { appRules: [{ process: "slack.exe", confirmOverride: "ask" }] } });
  await r.on();
  const { desktopContext } = r.shell;
  r.shell.desktopContext = async () => (await new Promise((resolve) => setTimeout(resolve, 60)), desktopContext());
  r.events.toolCalls([call("1", "click", { target: "Salvar" })]);
  await sleep(20);
  r.events.userText("para", true);
  await sleep(200);
  r.engine.stop();
  assert.deepEqual(r.log.acts, []);
});

test("dictated words are written down and do not stop a routine that still runs", async () => {
  const r = rig({ config: { routines: [windows] }, actMs: 150 });
  await r.on();
  r.engine.runRoutine!("r1");
  r.emit("dictation-toggle");
  await sleep(50);
  r.events.userText("não esquece do pão", true);
  r.emit("dictation-toggle");
  await sleep(1000);
  r.engine.stop();
  assert.equal(r.log.acts.length, 4);
  assert.deepEqual(r.log.inserted, ["Não esquece do pão"]);
});

test("OpenAI: the command after a routine is carried out although its call comes before its words", async () => {
  const music = { id: "r1", name: "Música", trigger: "hora da música", enabled: true, steps: [{ kind: "system", action: "play_pause" }] };
  const r = rig({ config: { provider: "openai", routines: [music] }, brainPatch: IDS });
  await r.on();
  r.events.userSpeaking(true, "u1");
  r.events.userSpeaking(false);
  r.events.userText("hora da música", true, "u1");
  r.events.toolCalls([call("1", "system", { action: "play_pause" })]);
  await sleep(50);
  r.events.userSpeaking(true, "u2");
  r.events.userSpeaking(false);
  r.events.toolCalls([call("2", "open_app", { name: "Chrome" })]);
  await sleep(50);
  r.engine.stop();
  assert.deepEqual(r.log.acts.map((a) => a.kind), ["system", "open_app"]);
});

test("a typed click is carried out although somebody talks while the screen is read", async () => {
  const r = rig();
  r.shell.snapshotUia = async () => {
    await new Promise((resolve) => setTimeout(resolve, 60));
    return { frameId: 5, items: [] };
  };
  await r.on();
  r.engine.sendText("clica em Salvar");
  await sleep(20);
  r.events.userText("mãe, a janta tá pronta?", true);
  await sleep(150);
  r.engine.stop();
  assert.deepEqual(r.log.texts, ["clica em Salvar"]);
});

test("a dictation that LowFly refused to start does not swallow what is typed later", async () => {
  const r = rig({ config: { localOnly: true } });
  await sleep(10);
  r.emit("dictation-toggle");
  await sleep(50);
  assert.ok(r.snap().error, "local-only mode refuses Gemini");
  assert.equal(r.snap().dictating, false);
  r.engine.sendText("abre a calculadora");
  await sleep(50);
  r.engine.stop();
  assert.equal(r.log.acts.length, 1);
});

test("the dictation key right after the last word waits for the words, which are not a request", async () => {
  const words = "apaga a pasta de fotos antigas";
  for (const provider of ["gemini", "openai", "ollama"]) {
    const r = rig({ gemini: provider === "gemini", config: { provider }, brainPatch: provider === "openai" ? IDS : {} });
    await r.on();
    r.emit("dictation-toggle");
    await sleep(20);
    if (provider === "openai") r.events.userSpeaking(true, "u1");
    await microphone(r, 0.6, 1000);
    r.emit("dictation-toggle");
    await microphone(r, 0.02, 700);
    if (provider === "gemini") {
      // Gemini sends the whole sentence at once, 0.4 to 1.2 s after the last word, and reacts to it.
      r.server.heard(words);
      r.server.call("g1", "press_keys", { keys: "delete" });
    } else if (provider === "openai") {
      r.events.userSpeaking(false);
      r.events.userText(words, true, "u1");
    } else assert.equal(heardByCascade(r, words), false, "the sentence became a request");
    await microphone(r, 0.02, 1000);
    const { dictating } = r.snap();
    r.engine.stop();
    assert.deepEqual(r.log.inserted, ["Apaga a pasta de fotos antigas"], provider);
    assert.equal(dictating, false, provider);
    assert.deepEqual(r.log.acts, [], provider);
  }
});

test("push to talk: a short command that ends before the connection is ready still reaches the model", async () => {
  const r = rig({ gemini: true, config: { captureMode: "ptt" } });
  r.emit("ptt-down");
  await sleep(60);
  await microphone(r, 0.6, 400);
  r.emit("ptt-up");
  await microphone(r, 0.02, 200);
  r.server.raw({ setupComplete: {} });
  await sleep(60);
  r.engine.stop();
  const sent = r.log.sent.map((message) => Object.keys(message.realtimeInput ?? message)[0]);
  assert.equal(sent.filter((kind) => kind === "audio").length, 10, "only what was said with the key down");
  assert.equal(sent.lastIndexOf("audioStreamEnd"), sent.lastIndexOf("audio") + 1, "and then its end");
});

test("a noise after the last words holds the dictated text for three seconds at most", async () => {
  const r = rig();
  await r.on();
  r.emit("dictation-toggle");
  await sleep(20);
  r.events.userText("chego em dez minutos", true);
  await microphone(r, 0.6, 200);
  r.emit("dictation-toggle");
  await microphone(r, 0.02, 3100);
  r.engine.stop();
  assert.deepEqual(r.log.inserted, ["Chego em dez minutos"]);
});

test("a question that comes up during a dictation does not take the dictated words as its answer", async () => {
  const r = rig({ act: asksToSend, actMs: 200, config: { confirm: "ask" } });
  await r.on();
  r.events.toolCalls([call("1", "type_text", { text: "oi", submit: true })]);
  await sleep(50);
  r.emit("dictation-toggle");
  await sleep(300);
  r.events.userText("ok", true);
  await sleep(20);
  r.emit("dictation-toggle");
  await sleep(50);
  r.engine.stop();
  assert.equal(approved(r), 0);
  assert.deepEqual(r.log.inserted, ["Ok"]);
});
