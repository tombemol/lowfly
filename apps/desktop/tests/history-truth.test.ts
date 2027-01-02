// What the history and the question say while the real engine runs.
import assert from "node:assert/strict";
import { test } from "node:test";
import { rig, sleep, until } from "./session-rig.ts";

const UNKNOWN = ["partly_done", "invoke_uncertain", "launch_timeout", "window_minimized_to_tray", "window_save_dialog", "window_close_timeout", "window_state_timeout", "window_snap_timeout"];
const steps = (...list: Record<string, unknown>[]) => ({ id: "r", name: "Começar o dia", trigger: "bom dia trabalho", enabled: true, steps: list });
const minimize = (n: number) => ({ kind: "window", action: "minimize", title: `Janela ${n}` });
const statuses = (r: ReturnType<typeof rig>) => r.snap().history!.flatMap((entry) => entry.actions.map((a) => a.status));

test("an action that may have worked is not shown as failed", async () => {
  for (const reasonCode of UNKNOWN) {
    const answer = () => ({ ok: false, changed: false, reasonCode });
    const model = rig({ act: answer });
    await model.on();
    model.events.userText("fecha o Word", true);
    model.events.toolCalls([{ id: "1", name: "window", args: { action: "close", title: "Word" } }]);
    await until(() => model.log.results.length, 1000, "the result");
    model.engine.stop();
    assert.deepEqual(statuses(model), ["unverified"], `${reasonCode}, asked by the model`);

    const routine = rig({ act: answer, config: { routines: [steps(minimize(1), minimize(2))] } });
    await routine.on();
    routine.engine.runRoutine("r");
    await sleep(50);
    routine.engine.stop();
    assert.deepEqual(statuses(routine), ["unverified"], `${reasonCode}, in a routine`);
  }
});

test("an action that did not work is still shown as failed", async () => {
  const r = rig({ act: () => ({ ok: false, changed: false, reasonCode: "target_not_found" }), config: { routines: [steps(minimize(1), minimize(2))] } });
  await r.on();
  r.engine.runRoutine("r");
  await sleep(50);
  r.engine.stop();
  await sleep(5);
  assert.deepEqual(statuses(r), ["failed"]);
  assert.equal(r.log.reports[0].totals.actionFailures, 1);
});

test("the step a stop word cuts is shown as cancelled and is not a failure", async () => {
  const r = rig({ gemini: true, actMs: 150, config: { routines: [steps(minimize(1), minimize(2), minimize(3))] } });
  await r.on();
  r.engine.runRoutine("r");
  await sleep(200);
  r.server.heard("para");
  await sleep(600);
  const shown = statuses(r);
  r.engine.stop();
  await sleep(5);
  assert.deepEqual(shown, ["ok", "cancelled"]);
  const { totals } = r.log.reports[0];
  assert.deepEqual([totals.actionFailures, totals.actionCancellations], [0, 1]);
});

test("a routine replaced while it asks does not promise the step any more", async () => {
  const r = rig({
    config: { confirm: "ask", routines: [steps({ kind: "type", text: "Bom dia!", submit: true }), { ...steps(minimize(1)), id: "other", name: "Outra", trigger: "outra rotina" }] },
    act: (a) => (a.kind === "type" && !a.approved ? { risk: { kind: "send", label: "Enviar mensagem" } } : undefined),
  });
  await r.on();
  r.engine.runRoutine("r");
  await until(() => r.snap().confirm, 500, "the question");
  r.engine.runRoutine("other");
  await sleep(50);
  r.engine.answerConfirm(r.snap().confirm!.id, true);
  await sleep(50);
  const shown = statuses(r);
  const sent = r.log.acts.filter((a) => a.approved && a.kind === "type").length;
  r.engine.stop();
  assert.deepEqual([shown, sent], [["cancelled", "ok"], 0]);
});

test("a routine step says what is known about it, like an action of the model", async () => {
  const r = rig({
    config: { routines: [steps({ kind: "open_url", url: "https://exemplo.com" }, { kind: "scroll", direction: "down" }, { kind: "system", action: "play_pause" })] },
    act: () => ({ changed: false }),
  });
  await r.on();
  r.engine.runRoutine("r");
  await sleep(100);
  r.engine.stop();
  assert.deepEqual(statuses(r), ["unverified", "unchanged", "ok"]);
});

test("a countdown that became a question asks", async () => {
  const asksToSend = (a: any) => (a.kind === "type" && !a.approved ? { risk: { kind: "send", label: "Enviar mensagem", targetId: "t1" }, completedStage: "typed" } : undefined);
  const call = { id: "1", name: "type_text", args: { target: "Digite uma mensagem", text: "chego já", submit: true } };
  const talked = rig({ act: asksToSend, brainPatch: { usesUtteranceIds: true } });
  await talked.on();
  talked.events.toolCalls([call]);
  await until(() => talked.snap().confirm, 1000, "the question");
  assert.equal(talked.snap().confirm!.title, "Vou enviar");
  talked.events.userSpeaking(true, "u1");
  await sleep(300);
  talked.events.userSpeaking(false, "u1");
  talked.events.userText("troca dez por quinze", true, "u1");
  await sleep(50);
  const { autoAt, title } = talked.snap().confirm!;
  talked.engine.stop();
  assert.deepEqual([autoAt, title], [null, "Posso enviar?"], "after a remark");

  const cut = rig({ gemini: true, act: asksToSend });
  await cut.on();
  cut.server.heard("manda chego já pra Ana");
  cut.server.call("g1", "type_text", call.args);
  await until(() => cut.snap().confirm, 1000, "the question");
  cut.server.bargeIn(["g1"]);
  await sleep(50);
  const after = cut.snap().confirm;
  cut.engine.stop();
  assert.deepEqual([after?.autoAt, after?.title], [null, "Posso enviar?"], "after the model took the call back");
});

test("repeating a routine from the history runs it again", async () => {
  const r = rig({ config: { routines: [steps(minimize(1))] } });
  await r.on();
  r.engine.runRoutine("r");
  await sleep(50);
  r.engine.sendText(r.snap().history!.at(-1)!.userText);
  await sleep(50);
  r.engine.stop();
  assert.deepEqual([r.log.acts.length, r.log.texts], [2, []]);
});
