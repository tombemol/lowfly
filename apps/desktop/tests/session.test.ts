import assert from "node:assert/strict";
import { test } from "node:test";
import { createEngineWith, spokenAnswer, wantsStop, type Deps } from "../src/engine/session.ts";
import {
  DEFAULT_CONFIG,
  type Action,
  type ActResult,
  type AppConfig,
  type Brain,
  type BrainOptions,
  type ToolResult,
} from "../src/shared/types.ts";

const tick = (ms = 0) => new Promise((resolve) => setTimeout(resolve, ms));
const okResult: ActResult = { ok: true, detail: "done", yielded: false, changed: true, ms: 5 };

function rig(patch: Partial<AppConfig> = {}, act: (action: Action) => Promise<ActResult> | ActResult = () => okResult) {
  let config: AppConfig = { ...DEFAULT_CONFIG, onboarded: true, ...patch };
  const handlers = new Map<string, (payload: never) => void>();
  const log = {
    acts: [] as Action[],
    results: [] as ToolResult[][],
    frames: 0,
    texts: [] as string[],
    cancels: 0,
    played: 0,
    cleared: 0,
    brains: [] as BrainOptions[],
    closed: 0,
    phases: [] as string[],
    micFails: false,
  };
  const deps: Deps = {
    shell: {
      configGet: async () => config,
      desktopContext: async () => ({
        foreground: null,
        windows: [],
        monitor: { width: 2560, height: 1080, scale: 1 },
        monitorCount: 1,
        browser: "Opera",
        localTime: "agora",
      }),
      observe: async () => ({ jpeg: "anBn", width: 1600, height: 675, monitor: 0, changed: true }),
      act: async (action: Action) => {
        log.acts.push(action);
        return act(action);
      },
      actCancel: async () => void (log.cancels += 1),
      readScreen: async () => [{ name: "OK", role: "button", x: 10, y: 20, editable: false }],
      engineState: async (phase: string) => void log.phases.push(phase),
      log: async () => {},
    } as unknown as Deps["shell"],
    on: (async (name: string, handler: (payload: never) => void) => {
      handlers.set(name, handler);
      return () => {};
    }) as Deps["on"],
    net: {} as Deps["net"],
    openMic: async () => {
      if (log.micFails) throw new Error("sem microfone");
      return { close() {} };
    },
    createPlayer: () => ({
      enqueue: () => void (log.played += 1),
      speak: () => {},
      clear: () => void (log.cleared += 1),
      level: () => 0,
      chime: () => {},
      playing: false,
      speakingLocally: false,
      onIdle: () => {},
    }),
    createBrain(options) {
      log.brains.push(options);
      const brain: Brain = {
        inputRate: 16000,
        attachesImages: true,
        connect: async () => void setTimeout(() => options.events.ready(), 1),
        sendAudio() {},
        sendFrame: () => void (log.frames += 1),
        sendText: (text) => void log.texts.push(text),
        sendToolResults: (results) => void log.results.push(results),
        interrupt() {},
        close: () => void (log.closed += 1),
      };
      return brain;
    },
  };
  const engine = createEngineWith(deps);
  return {
    engine,
    log,
    emit: (name: string, payload: unknown = null) => handlers.get(name)?.(payload as never),
    setConfig(next: Partial<AppConfig>) {
      config = { ...config, ...next };
      handlers.get("config-changed")?.(config as never);
    },
    get events() {
      return log.brains.at(-1)!.events;
    },
    async on() {
      await engine.start();
      await tick(10);
    },
  };
}

const call = (id: string, name: string, args: Record<string, unknown> = {}) => ({ id, name, args });

test("a tool call acts and returns the result with the new screen", async () => {
  const r = rig();
  await r.on();
  assert.equal(r.engine.getSnapshot().phase, "listening");
  r.events.toolCalls([call("1", "click", { target: "Biblioteca", x: 248, y: 117 })]);
  assert.equal(r.engine.getSnapshot().phase, "acting");
  assert.equal(r.engine.getSnapshot().action, "Clicando em Biblioteca");
  await tick(5);
  assert.deepEqual(r.log.acts[0], { kind: "click", target: "Biblioteca", x: 248, y: 117, button: "left", count: 1 });
  assert.equal(r.log.results[0]![0]!.image, "anBn");
  assert.equal(r.log.results[0]![0]!.output.ok, true);
  r.engine.stop();
});

test("the prompt names provider and model so the user can ask which one is running", async () => {
  const r = rig({ models: { gemini: "gemini-4-live" } });
  await r.on();
  assert.match(r.log.brains[0]!.systemPrompt, /Google Gemini, model "[^"]*gemini-4-live/);
  r.engine.stop();
});

test("the user taking the mouse never stops the session", async () => {
  let release = () => {};
  const r = rig({}, () => new Promise<ActResult>((resolve) => (release = () => resolve({ ...okResult, yielded: true }))));
  await r.on();
  r.events.toolCalls([call("1", "click", { target: "A" })]);
  await tick(2);
  r.emit("takeover", { active: true });
  assert.equal(r.engine.getSnapshot().phase, "yielding");
  r.emit("takeover", { active: false });
  assert.equal(r.engine.getSnapshot().phase, "acting");
  release();
  await tick(5);
  assert.equal(r.log.results.length, 1);
  r.engine.stop();
});

const risky = (action: Action): ActResult =>
  action.approved ? okResult : { ...okResult, ok: false, risk: { kind: "send", label: "Enviar" } };

test("risky action: the countdown goes on by itself", async () => {
  const r = rig({ confirm: "countdown" }, risky);
  await r.on();
  r.events.toolCalls([call("1", "click", { target: "Enviar" })]);
  await tick(5);
  const { confirm, phase } = r.engine.getSnapshot();
  assert.equal(phase, "confirming");
  assert.ok(confirm!.autoAt! > Date.now());
  await tick(3100);
  assert.equal(r.log.acts.length, 2);
  assert.equal(r.log.acts[1]!.approved, true);
  assert.equal(r.log.results[0]![0]!.output.ok, true);
  r.engine.stop();
});

test("risky action with ask: spoken yes works even after the server withdrew the call, and runs once", async () => {
  const r = rig({ confirm: "ask" }, risky);
  await r.on();
  r.events.toolCalls([call("1", "click", { target: "Enviar" })]);
  await tick(5);
  assert.equal(r.engine.getSnapshot().confirm!.autoAt, null);
  // Barge-in: the server cancels the blocking call, then the transcript arrives.
  r.events.interrupted();
  r.events.toolCancelled(["1"]);
  assert.ok(r.engine.getSnapshot().confirm, "the question stays on screen");
  r.events.userText("pode mandar", true);
  await tick(5);
  assert.equal(r.log.acts.length, 2);
  assert.equal(r.log.results.length, 0, "a withdrawn call gets no result");
  // The model asks again for the same thing: it must not be sent twice.
  r.events.toolCalls([call("2", "click", { target: "Enviar" })]);
  await tick(5);
  assert.equal(r.log.acts.length, 2);
  assert.match(String(r.log.results[0]![0]!.output.detail), /Already done/);
  r.engine.stop();
});

test("spoken no cancels, and payments never run on their own", async () => {
  const r = rig({ confirm: "countdown" }, (action) =>
    action.approved ? okResult : { ...okResult, ok: false, risk: { kind: "pay", label: "Comprar" } },
  );
  await r.on();
  r.events.toolCalls([call("1", "click", { target: "Comprar" })]);
  await tick(5);
  assert.equal(r.engine.getSnapshot().confirm!.autoAt, null);
  r.events.userText("não, espera", true);
  await tick(5);
  assert.equal(r.log.acts.length, 1);
  assert.match(String(r.log.results[0]![0]!.output.detail), /cancelled/);
  r.engine.stop();
});

test("buttons answer the confirmation too", async () => {
  const r = rig({ confirm: "ask" }, risky);
  await r.on();
  r.events.toolCalls([call("1", "click", { target: "Enviar" })]);
  await tick(5);
  r.engine.answerConfirm(r.engine.getSnapshot().confirm!.id, true);
  await tick(5);
  assert.equal(r.log.acts.length, 2);
  r.engine.stop();
});

test("Esc twice stops everything and the next start is clean", async () => {
  const r = rig({}, () => new Promise<ActResult>(() => {}));
  await r.on();
  r.events.toolCalls([call("1", "wait", { seconds: 5 })]);
  await tick(2);
  r.emit("panic-stop");
  assert.equal(r.engine.getSnapshot().phase, "off");
  assert.ok(r.log.cancels > 0);
  await r.on();
  assert.equal(r.engine.getSnapshot().phase, "listening");
  r.engine.stop();
});

test("changing the model in settings applies to the running session at once", async () => {
  const r = rig();
  await r.on();
  r.setConfig({ models: { gemini: "gemini-3.8-live" } });
  await tick(15);
  assert.equal(r.log.brains.length, 2);
  assert.equal(r.log.brains[1]!.model, "gemini-3.8-live");
  assert.equal(r.engine.getSnapshot().phase, "listening");
  r.setConfig({ speed: "fast" });
  await tick(5);
  assert.equal(r.log.brains.length, 2, "speed does not reconnect");
  r.engine.stop();
});

test("typing a command turns LowFly on and works without a microphone", async () => {
  const r = rig();
  r.log.micFails = true;
  r.engine.sendText("abre a calculadora");
  await tick(20);
  assert.deepEqual(r.log.texts, ["abre a calculadora"]);
  assert.equal(r.engine.getSnapshot().error, null);
  r.engine.stop();
});

test("errors carry a fix and never leave a half-open session", async () => {
  const r = rig();
  await r.on();
  r.events.failed("O Google recusou a chave de API.", { retryable: false, fix: "settings" });
  assert.deepEqual(r.engine.getSnapshot().error, { message: "O Google recusou a chave de API.", fix: "settings" });
  assert.equal(r.engine.getSnapshot().phase, "error");
  assert.equal(r.log.closed, 1);
  r.emit("secrets-changed", {});
  assert.equal(r.engine.getSnapshot().phase, "off");
});

test("unusable calls are answered, not dropped", async () => {
  const r = rig();
  await r.on();
  r.events.toolCalls([call("1", "click", {}), call("2", "nope", {})]);
  await tick(5);
  assert.deepEqual(
    r.log.results[0]!.map((x) => x.output.ok),
    [false, false],
  );
  r.engine.stop();
});

test("half a sentence never approves: 'pode... cancelar'", async () => {
  const r = rig({ confirm: "ask" }, risky);
  await r.on();
  r.events.toolCalls([call("1", "click", { target: "Enviar" })]);
  await tick(5);
  r.events.userText("pode", false);
  r.events.userText("pode cancelar", false);
  r.events.userText("pode cancelar", true);
  await tick(950);
  assert.equal(r.log.acts.filter((a) => a.approved).length, 0);
  assert.match(String(r.log.results[0]![0]!.output.detail), /cancelled/);
  r.engine.stop();
});

test("a payment needs a plain yes, and Esc in any window says no", async () => {
  const pay = (action: Action): ActResult =>
    action.approved ? okResult : { ...okResult, ok: false, changed: false, risk: { kind: "pay", label: "Pagar" } };
  const r = rig({}, pay);
  await r.on();
  r.events.toolCalls([call("1", "click", { target: "Pagar" })]);
  await tick(5);
  assert.equal(r.engine.getSnapshot().confirm?.autoAt, null);
  r.events.userText("ok, isso", true);
  assert.notEqual(r.engine.getSnapshot().confirm, null, "small talk is not a yes to money");
  r.emit("escape");
  await tick(5);
  assert.equal(r.engine.getSnapshot().confirm, null);
  assert.equal(r.log.acts.filter((a) => a.approved).length, 0);
  assert.equal(r.engine.getSnapshot().phase === "off", false, "one Esc does not end the session");
  r.engine.stop();
});

test("the same call right after an approval is not done twice", async () => {
  const r = rig({ confirm: "ask" }, risky);
  await r.on();
  r.events.toolCalls([call("1", "click", { target: "Enviar" })]);
  await tick(5);
  r.events.userText("sim", true);
  await tick(5);
  r.events.toolCalls([call("2", "click", { target: "Enviar" })]);
  await tick(5);
  assert.equal(r.log.acts.filter((a) => a.approved).length, 1);
  assert.equal(r.engine.getSnapshot().confirm, null);
  assert.match(String(r.log.results[1]![0]!.output.detail), /Already done/);
  r.engine.stop();
});

test("spoken answers", () => {
  for (const yes of ["pode", "Sim, manda!", "isso", "Vai lá", "confirma", "ok"]) assert.equal(spokenAnswer(yes), true, yes);
  for (const no of ["não", "Não pode", "para", "para tudo", "cancela isso", "espera aí"]) assert.equal(spokenAnswer(no), false, no);
  assert.equal(spokenAnswer("manda para a Ana"), true);
  assert.equal(spokenAnswer("abre o Spotify"), null);
  for (const yes of ["sim, manda no grupo", "pode deixar", "para o João, sim"]) assert.equal(spokenAnswer(yes), true, yes);
  for (const no of ["deixa pra lá", "pode cancelar", "manda não", "faz isso não", "no"]) assert.equal(spokenAnswer(no), false, no);
  assert.equal(spokenAnswer("ok", "pay"), null);
  assert.equal(spokenAnswer("quanto vou pagar?", "pay"), null);
  assert.equal(spokenAnswer("do not pay", "pay"), false);
  assert.equal(spokenAnswer("sim, pode pagar", "pay"), true);
});

test("room noise over a running action lets it finish and tells the model as context", async () => {
  // The real case: "abre a calculadora e calcula 12 vezes 7", then people talking in the room.
  const r = rig({}, async () => {
    await tick(40);
    return okResult;
  });
  await r.on();
  r.events.toolCalls([
    call("1", "click", { target: "Calculadora", x: 100, y: 100 }),
    call("2", "click", { target: "7", x: 5, y: 5 }),
  ]);
  await tick(5);
  r.events.interrupted();
  r.events.toolCancelled(["1", "2"]);
  r.events.userText("ela que tá", true);
  await tick(90);
  assert.equal(r.log.cancels, 0, "the running action was not cut");
  assert.equal(r.log.acts.length, 1, "the queued action that had not started was dropped");
  assert.equal(r.log.results.length, 0, "a withdrawn call takes no tool result");
  assert.match(r.log.texts.at(-1) ?? "", /^\[LowFly\].*still ran to the end: click: done\./);
  r.engine.stop();
});

test("a stop word or a correction over a running action cuts it, before or after the provider withdraws it", async () => {
  for (const [words, wordsFirst] of [
    ["não, espera", false],
    ["para", true],
    ["na verdade abre o bloco de notas", false],
  ] as const) {
    const r = rig({}, async () => {
      await tick(40);
      return okResult;
    });
    await r.on();
    r.events.toolCalls([call("1", "click", { target: "Calculadora", x: 100, y: 100 })]);
    await tick(5);
    if (wordsFirst) r.events.userText(words, false);
    r.events.interrupted();
    r.events.toolCancelled(["1"]);
    if (!wordsFirst) r.events.userText(words, false);
    r.events.userText(words, true);
    await tick(90);
    assert.equal(r.log.cancels, 1, `"${words}" stops the hands once`);
    assert.equal(r.log.results.length, 0);
    assert.match(r.log.texts.at(-1) ?? "", /^\[LowFly\] The user interrupted to stop or correct you/);
    r.engine.stop();
  }
  assert.equal(wantsStop("ela que tá"), false);
  assert.equal(wantsStop("abre a calculadora e calcula 12 vezes 7"), false);
  assert.equal(wantsStop("para a direita"), false);
  assert.equal(wantsStop("deixa"), true);
  assert.equal(wantsStop("cancela"), true);
});

test("a session that ends while the hands check an action never asks or acts afterwards", async () => {
  const r = rig({}, async (action) => {
    await tick(30);
    return action.approved ? okResult : { ...okResult, ok: false, risk: { kind: "send" as const, label: "Enviar" } };
  });
  await r.on();
  r.events.toolCalls([call("1", "type_text", { text: "oi", submit: true })]);
  await tick(5);
  r.engine.stop();
  await tick(60);
  assert.equal(r.engine.getSnapshot().confirm, null);
  assert.equal(r.engine.getSnapshot().phase, "off");
  assert.equal(r.log.acts.length, 1);

  // Interrupted before the question came up: nothing risky starts, the model is told to ask again.
  await r.on();
  r.events.toolCalls([call("2", "type_text", { text: "oi", submit: true })]);
  await tick(5);
  r.events.toolCancelled(["2"]);
  await tick(60);
  assert.equal(r.engine.getSnapshot().confirm, null);
  assert.equal(r.log.acts.filter((action) => action.approved).length, 0);
  assert.match(r.log.texts.at(-1) ?? "", /type_text: not done\. Not done: it needs the user's approval/);
  r.engine.stop();
});
