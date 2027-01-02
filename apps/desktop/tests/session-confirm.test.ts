// The question before a risky action: what counts as a yes, what counts as a no, and how often it is done.
import assert from "node:assert/strict";
import { test } from "node:test";
import { spokenAnswer } from "../src/engine/session.ts";
import { rig, sleep, until, type Act } from "./session-rig.ts";

const MESSAGE = { target: "Digite uma mensagem", text: "chego em dez minutos", submit: true };
/** Typing with Enter in a messenger asks first; an approved call goes through. */
const asksToSend = (a: Act) =>
  a.kind === "type" && !a.approved ? { risk: { kind: "send", label: "Enviar mensagem", targetId: "t1" }, completedStage: "typed" } : undefined;
const sends = (acts: Act[]) => acts.filter((a) => a.kind === "type" && a.approved).length;

async function geminiAsks(config: Record<string, unknown> = {}) {
  const r = rig({ gemini: true, act: asksToSend, config });
  await r.on();
  r.server.heard("manda pra Ana que eu chego em dez minutos");
  r.server.call("g1", "type_text", MESSAGE);
  await until(() => r.snap().phase === "confirming", 1000, "the question");
  return r;
}

/** OpenAI gives every utterance an id and keeps the call open while the user talks. */
async function openaiAsks(confirm = "countdown") {
  const r = rig({ act: asksToSend, brainPatch: { usesUtteranceIds: true }, config: { confirm } });
  await r.on();
  r.events.toolCalls([{ id: "1", name: "type_text", args: MESSAGE }]);
  await until(() => r.snap().phase === "confirming", 1000, "the question");
  await sleep(300);
  return r;
}

test('"pode sim" over the question sends the message, with the countdown or with always ask', async () => {
  for (const confirm of ["countdown", "ask"]) {
    const r = await geminiAsks({ confirm });
    r.server.bargeIn(["g1"]);
    r.server.heard("pode sim");
    r.server.done();
    await sleep(80);
    r.engine.stop();
    assert.equal(sends(r.log.acts), 1, `${confirm}: ${r.log.texts.join(" ")}`);
  }
});

test("a yes counts although its final transcript takes four seconds", async () => {
  const r = await geminiAsks({ confirm: "ask" });
  r.server.bargeIn(["g1"]);
  await sleep(600);
  r.server.heard("sim, ");
  await sleep(1500);
  r.server.heard("pode mandar");
  await sleep(1900);
  r.server.done();
  await sleep(80);
  r.engine.stop();
  assert.equal(sends(r.log.acts), 1, r.log.texts.join(" "));
});

test('a "sim" transcribed just before the server reports the interruption still counts', async () => {
  const r = await geminiAsks({ confirm: "ask" });
  r.server.heard("sim");
  r.server.bargeIn(["g1"]);
  await sleep(700);
  r.server.talks("Mandado!");
  await sleep(80);
  r.engine.stop();
  assert.equal(sends(r.log.acts), 1, r.log.texts.join(" "));
});

test("one spoken yes sends one message although Gemini repeats the call it dropped", async () => {
  const r = await geminiAsks();
  r.server.bargeIn(["g1"]);
  r.server.heard("pode mandar");
  r.server.call("g2", "type_text", MESSAGE);
  await until(() => r.log.results.flat().some((x) => x.id === "g2"), 2000, "an answer for g2");
  // "Not executed" as the answer to g2 would invite a third try.
  if (!r.log.results.flat().find((x) => x.id === "g2").output.ok) {
    r.server.call("g3", "type_text", MESSAGE);
    await sleep(3500);
  }
  r.engine.stop();
  assert.equal(sends(r.log.acts), 1);
});

test('"sim, mas troca dez por quinze" does not send the old text', async () => {
  const r = await geminiAsks({ confirm: "ask" });
  r.server.raw({ serverContent: { interrupted: true } });
  r.server.raw({ toolCallCancellation: { ids: ["g1"] } });
  r.server.heard("sim, ");
  r.server.raw({ serverContent: { turnComplete: true } }); // of the turn the user cut
  await sleep(300);
  r.server.heard("mas troca dez por quinze");
  await sleep(900);
  r.server.talks("Certo, quinze.");
  await sleep(80);
  r.engine.stop();
  assert.equal(sends(r.log.acts), 0);
});

test('a "sim" said in the room before the question appears does not approve it', async () => {
  const r = rig({ gemini: true, config: { confirm: "ask" }, actMs: 350, act: asksToSend });
  await r.on();
  r.mic(0.05, 10);
  r.server.heard("manda oi pra Ana");
  r.server.call("g1", "type_text", MESSAGE);
  await sleep(200); // the hands still look for the field
  r.mic(0.6, 6);
  await until(() => r.snap().phase === "confirming");
  r.server.bargeIn(["g1"]);
  r.server.heard("sim");
  r.server.done();
  await sleep(450);
  r.engine.stop();
  assert.equal(sends(r.log.acts), 0);
});

test("a refusal in everyday words over the countdown keeps the message from going out", async () => {
  for (const words of ["esquece", "pode parar", "chega", "calma"]) {
    const r = await openaiAsks();
    r.events.userSpeaking(true, "u1");
    await sleep(250);
    r.events.userText(words, false, "u1");
    await sleep(150);
    r.events.userSpeaking(false, "u1");
    r.events.userText(words, true, "u1");
    await sleep(3400);
    r.engine.stop();
    assert.equal(sends(r.log.acts), 0, words);
  }
  // Gemini may keep the call open instead of withdrawing it.
  const r = await geminiAsks();
  await sleep(300);
  r.server.heard("esquece");
  await sleep(400);
  r.server.done();
  await sleep(3400);
  r.engine.stop();
  assert.equal(sends(r.log.acts), 0, "Gemini");
});

test("a correction over the question drops the old message and asks about the new one", async () => {
  for (const confirm of ["countdown", "ask"]) {
    const r = await openaiAsks(confirm);
    const first = r.snap().confirm!.id;
    r.events.userSpeaking(true, "u1");
    await sleep(300);
    r.events.userSpeaking(false, "u1");
    r.events.userText("troca dez por quinze", true, "u1");
    await sleep(700);
    const again = (id: string) => r.events.toolCalls([{ id, name: "type_text", args: { ...MESSAGE, text: "chego em quinze minutos" } }]);
    again("2");
    await sleep(200);
    // "Look at the screen again first": the model does, and repeats the call.
    if (r.log.results.flat().some((x) => x.id === "2" && x.output.reason_code === "observation_stale")) again("3");
    await sleep(200);
    const asksNew = r.snap().confirm !== null && r.snap().confirm!.id !== first;
    await sleep(5500);
    r.engine.stop();
    const sent = r.log.acts.filter((a) => a.approved).map((a) => a.text);
    assert.ok(!sent.includes(MESSAGE.text), `${confirm}: sent ${sent}`);
    assert.ok(asksNew, `${confirm}: the new message waits behind the old question`);
  }
});

test("a typed correction over the question sends nothing and reaches the model", async () => {
  const r = await openaiAsks();
  r.engine.sendText("não, manda pra Maria");
  await sleep(60);
  r.engine.stop();
  assert.equal(sends(r.log.acts), 0);
  assert.ok(r.log.texts.some((t) => t.includes("Maria")), `${r.log.texts}`);
});

test("a cough over the question is not reported to the model as a refusal", async () => {
  const r = await geminiAsks();
  r.server.bargeIn(["g1"]);
  await until(() => r.log.texts.length, 4500, "the report to the model");
  r.engine.stop();
  assert.ok(sends(r.log.acts) === 1 || !/user cancelled/i.test(r.log.texts.join(" ")), r.log.texts.join(" "));
});

test("the countdown ends although music plays in the room", async () => {
  const r = rig({ act: asksToSend });
  await r.on();
  const music = setInterval(() => r.mic(0.5), 40);
  await sleep(400);
  r.events.toolCalls([{ id: "1", name: "type_text", args: MESSAGE }]);
  await until(() => r.snap().phase === "confirming");
  await until(() => r.snap().phase !== "confirming", 11900, "the end of the countdown");
  clearInterval(music);
  r.engine.stop();
});

test("another command is not a yes to sharing the clipboard", async () => {
  const r = rig({ gemini: true });
  let read = 0;
  r.shell.clipboardRead = async () => (read++, { text: "senha123", truncated: false });
  await r.on();
  r.server.heard("resume esse texto pra mim");
  r.server.call("c1", "read_clipboard");
  await until(() => r.snap().phase === "confirming", 1000, "the question");
  r.server.bargeIn(["c1"]);
  r.server.heard("vai para o Chrome");
  r.server.done();
  await sleep(80);
  r.engine.stop();
  assert.equal(read, 0);
});

test("a spoken yes gives the model the clipboard text and is not asked for again", async () => {
  const r = rig({ gemini: true });
  await r.on();
  r.server.heard("resume esse texto pra mim");
  r.server.call("c1", "read_clipboard");
  await until(() => r.snap().phase === "confirming", 1000, "the question");
  r.server.bargeIn(["c1"]);
  r.server.heard("pode");
  r.server.call("c2", "read_clipboard");
  await sleep(120);
  const asksAgain = r.snap().phase === "confirming";
  r.engine.stop();
  assert.match(JSON.stringify([r.log.texts, r.log.results]), /segredo/);
  assert.equal(asksAgain, false);
});

test("stopping LowFly while a question waits sends nothing", async () => {
  const r = await openaiAsks();
  r.engine.stop();
  await sleep(3300);
  assert.equal(sends(r.log.acts), 0);
});

test("a long risky command shows its risk and both ends of the typed text", async () => {
  const command = `${"echo harmless; ".repeat(14)}echo the final action is publish.exe --finish-here`;
  const r = rig({ config: { confirm: "ask" }, act: (a) => (a.approved ? undefined : { risk: { kind: "other", label: "Executar comando no PowerShell", targetId: "hwnd:1" }, completedStage: "typed" }) });
  await r.on();
  r.events.toolCalls([{ id: "1", name: "type_text", args: { text: command, submit: true } }]);
  await until(() => r.snap().confirm, 1000, "the question");
  const detail = r.snap().confirm!.detail;
  r.engine.stop();
  assert.match(detail, /Executar comando no PowerShell/);
  assert.match(detail, /--finish-here/);
  assert.ok(detail.length <= 141, `${detail.length}: ${detail}`);
});

test("a long risky link shows the host and the end of the address", async () => {
  const label = `Abrir link: https://example.evil/?id=${"abcdefgh".repeat(14)}-the-end`;
  const r = rig({ config: { confirm: "ask" }, act: () => ({ risk: { kind: "other", label, targetId: "url:1" } }) });
  await r.on();
  r.events.toolCalls([{ id: "1", name: "open_url", args: { url: "https://short.example" } }]);
  await until(() => r.snap().confirm, 1000, "the question");
  const detail = r.snap().confirm!.detail;
  r.engine.stop();
  assert.match(detail, /example\.evil/);
  assert.match(detail, /-the-end$/);
  assert.ok(detail.length <= 141, `${detail.length}: ${detail}`);
});

test("an unrelated utterance turns the countdown into a question without its old timer approving", async () => {
  const r = await openaiAsks("countdown");
  r.events.userSpeaking(true, "u1");
  await sleep(250);
  r.events.userSpeaking(false, "u1");
  r.events.userText("Você quer café?", true, "u1");
  await sleep(6000);
  const confirm = r.snap().confirm;
  const approved = sends(r.log.acts);
  r.engine.stop();
  assert.equal(approved, 0);
  assert.deepEqual([confirm?.autoAt, confirm?.title], [null, "Posso enviar?"]);
});

test("ordinary acknowledgements do not approve, but a yes with one still does", () => {
  for (const words of ["isso", "exato", "perfeito", "aham", "ta bom", "ta certo"]) {
    assert.equal(spokenAnswer(words, "send"), null, words);
    assert.equal(spokenAnswer(words, "other"), null, words);
    assert.equal(spokenAnswer(`sim, ${words}`, "send"), true, `sim, ${words}`);
  }
  assert.equal(spokenAnswer("isso, pode mandar", "send"), true);
});

test("an action with other risk needs an explicit yes even in countdown mode", async () => {
  const r = rig({ config: { confirm: "countdown" }, act: (a) => (a.approved ? undefined : { risk: { kind: "other", label: "Run the terminal command", targetId: "hwnd:1" } }) });
  await r.on();
  r.events.toolCalls([{ id: "1", name: "open_url", args: { url: "https://example.com" } }]);
  await until(() => r.snap().confirm, 1000, "the question");
  const before = r.snap().confirm!;
  await sleep(3500);
  assert.equal(r.log.acts.filter((a) => a.approved).length, 0);
  assert.equal(before.autoAt, null);
  assert.match(before.title, /\?/);
  r.engine.answerConfirm(before.id, true);
  await until(() => r.log.results.length, 1000, "the approved action");
  r.engine.stop();
  assert.equal(r.log.acts.filter((a) => a.approved).length, 1);
});

test("a spoken routine needs confirmation even when the countdown setting is selected", async () => {
  const routine = { id: "r", name: "Bom dia", trigger: "bom dia família", enabled: true, steps: [{ kind: "type", text: "Bom dia!", submit: true }] };
  const r = rig({ config: { confirm: "countdown", routines: [routine] }, act: (a) => (a.kind === "type" && !a.approved ? { risk: { kind: "send", label: "Enviar mensagem", targetId: "t1" } } : undefined) });
  await r.on();
  r.events.userText("bom dia família", true);
  await until(() => r.snap().confirm, 1000, "the question");
  const confirm = r.snap().confirm!;
  r.engine.stop();
  assert.equal(confirm.autoAt, null);
  assert.match(confirm.title, /\?/);
});

test("a cascade action still sends after an unrelated utterance and a later yes", async () => {
  const r = rig({ config: { provider: "ollama", confirm: "ask" }, act: asksToSend });
  await r.on();
  r.events.toolCalls([{ id: "1", name: "type_text", args: MESSAGE }]);
  await until(() => r.snap().confirm, 1000, "the question");
  r.events.userSpeaking(true);
  r.events.userText("Você quer café?", false);
  r.events.userSpeaking(false);
  r.events.userText("Você quer café?", true);
  await sleep(50);
  assert.equal(sends(r.log.acts), 0);
  assert.ok(r.snap().confirm, "the unrelated question does not answer the confirmation");
  r.events.userSpeaking(true);
  r.events.userText("Sim.", false);
  r.events.userSpeaking(false);
  r.events.userText("Sim.", true);
  await until(() => sends(r.log.acts) === 1, 1000, "the approved message");
  r.engine.stop();
});

test("a refused typed shortcut is not handed to the model to try another way", async () => {
  const r = rig({ config: { confirm: "ask" }, act: (a) => (a.approved ? undefined : { risk: { kind: "delete", label: "x" } }) });
  await r.on();
  r.engine.sendText("fecha essa aba");
  await until(() => r.snap().phase === "confirming");
  r.emit("escape");
  await sleep(60);
  r.engine.stop();
  assert.deepEqual(r.log.texts, []);
});

test('an "always ask" rule of an app holds after the user switched to its window', async () => {
  const appRules = [{ process: "WhatsApp.exe", confirmOverride: "ask", preferDictation: false, dictationStyle: null, disableHotkey: false }];
  for (const confirm of ["countdown", "never"]) {
    const r = rig({
      config: { confirm, appRules },
      act: asksToSend,
      windows: [{ title: "Google - Opera", process: "opera.exe" }, { title: "WhatsApp", process: "WhatsApp.exe" }],
    });
    await r.on();
    r.screen.foreground = { title: "(1) WhatsApp", process: "WhatsApp.exe", hwnd: 22 };
    r.events.toolCalls([{ id: "1", name: "type_text", args: { text: "oi", submit: true } }]);
    await sleep(3400);
    const asking = r.snap().phase === "confirming";
    r.engine.stop();
    assert.equal(sends(r.log.acts), 0, confirm);
    assert.equal(asking, true, confirm);
  }
});
