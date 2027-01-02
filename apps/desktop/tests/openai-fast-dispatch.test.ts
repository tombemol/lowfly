import assert from "node:assert/strict";
import { test } from "node:test";
import { createOpenAiBrain } from "../src/engine/openai.ts";
import { DEFAULT_CONFIG, type BrainEvents, type Net, type ToolCall, type WsEvent } from "../src/shared/types.ts";

type Json = Record<string, unknown>;

function rig() {
  const sent: Json[] = [];
  const calls: ToolCall[] = [];
  const cancellations: string[][] = [];
  const seen: string[] = [];
  const links = { opened: 0, closed: 0 };
  let emit: (event: WsEvent) => void = () => {};
  const say = (message: Json) => emit({ type: "message", text: JSON.stringify(message) });
  const net = {
    async socket(_address: string, _init: { headers?: Record<string, string> }, onEvent: (event: WsEvent) => void) {
      emit = onEvent;
      links.opened += 1;
      setTimeout(() => say({ type: "session.created", session: { id: "sess_fast" } }), 0);
      return {
        send(raw: string) {
          const message = JSON.parse(raw) as Json;
          sent.push(message);
          if (message.type === "session.update") setTimeout(() => say({ type: "session.updated", session: {} }), 0);
        },
        close() {
          links.closed += 1;
        },
      };
    },
  } as unknown as Net;
  const events = new Proxy({} as BrainEvents, {
    get: (_target, name: string) => (value: unknown) => {
      if (name === "toolCalls") calls.push(...(value as ToolCall[]));
      if (name === "toolCancelled") cancellations.push([...(value as string[])]);
      if (name === "modelText") seen.push(`modelText:${String(value)}`);
      else seen.push(name);
    },
  });
  const brain = createOpenAiBrain({
    provider: "openai",
    model: "gpt-realtime-2.1",
    voice: "marin",
    endpoint: null,
    language: "pt-BR",
    systemPrompt: "prompt",
    tools: [{ name: "click", description: "d", parameters: { type: "object", properties: {} } }],
    events,
    net,
    config: { ...DEFAULT_CONFIG, provider: "openai" },
  });
  const of = (type: string) => sent.filter((message) => message.type === type);
  return { brain, calls, cancellations, seen, links, say, of, emit: (event: WsEvent) => emit(event) };
}

async function ready() {
  const value = rig();
  await value.brain.connect();
  const until = Date.now() + 1500;
  while (!value.seen.includes("ready") && Date.now() < until) await new Promise((resolve) => setTimeout(resolve, 2));
  assert.ok(value.seen.includes("ready"));
  return value;
}

const begin = (say: (message: Json) => void, id = "resp_fast") => say({ type: "response.created", response: { id, status: "in_progress" } });
const end = (say: (message: Json) => void, status = "completed", id = "resp_fast") => say({ type: "response.done", response: { id, status, output: [] } });
const callItem = (id: string, arguments_ = '{"target":"OK"}', name = "click") => ({
  type: "response.output_item.done",
  item: { type: "function_call", status: "completed", call_id: id, name, arguments: arguments_ },
});
const done = (id: string, name = "click") => [{ id, name, output: { ok: true } }];
const added = (item: Json) => ({ type: "conversation.item.added", item });
/** As developers report it from the live API: no code, and no id of the refused event. */
const activeResponse = { type: "error", error: { type: "invalid_request_error", code: null, message: "Conversation already has an active response", param: null, event_id: null } };
const speech = (say: (message: Json) => void, item: string) => {
  say({ type: "input_audio_buffer.speech_stopped", item_id: item });
  say({ type: "input_audio_buffer.committed", item_id: item });
  say(added({ id: item, type: "message", role: "user", content: [{ type: "input_audio" }] }));
};
const outputs = (r: { of: (type: string) => Json[] }) =>
  r.of("conversation.item.create").map((message) => message.item as Json).filter((item) => item.type === "function_call_output");
/** The server's receipt for a result: it repeats the item as the app sent it. */
const resultAdded = (r: Awaited<ReturnType<typeof ready>>, id: string) => r.say(added(outputs(r).find((item) => item.call_id === id)!));
async function until(check: () => boolean, label: string, ms = 2000) {
  const limit = Date.now() + ms;
  while (!check()) {
    if (Date.now() > limit) assert.fail(`timed out waiting for: ${label}`);
    await new Promise((resolve) => setTimeout(resolve, 5));
  }
}
/** Drops the connection and returns what the next session is told about the work that was under way. */
async function toldAfterLoss(r: Awaited<ReturnType<typeof ready>>) {
  r.emit({ type: "closed", code: 1006, reason: "" });
  const texts = () =>
    r.of("conversation.item.create").flatMap((message) => ((message.item as Json).content as Json[] | undefined) ?? []).map((part) => String(part.text)).filter((words) => words.includes("The last request was"));
  await until(() => texts().length === 1, "the request in the new session");
  return texts()[0]!;
}

test("dispatches a valid function_call before response.done while transcript deltas continue", async () => {
  const r = await ready();
  begin(r.say);
  r.say({ type: "response.output_audio_transcript.delta", delta: "Abrindo" });
  assert.deepEqual(r.calls, []);

  r.say(callItem("call_early"));
  assert.deepEqual(r.calls, [{ id: "call_early", name: "click", args: { target: "OK" } }]);
  r.say({ type: "response.output_audio_transcript.delta", delta: " agora" });
  assert.deepEqual(r.seen.filter((event) => event.startsWith("modelText:") || event === "toolCalls"), [
    "modelText:Abrindo",
    "toolCalls",
    "modelText:Abrindo agora",
  ]);
  assert.equal(r.of("response.create").length, 0);
  r.brain.close();
});

test("tool results received before response.done defer response.create until the response completes", async () => {
  const r = await ready();
  begin(r.say);
  r.say(callItem("call_before_done"));
  r.brain.sendToolResults([{ id: "call_before_done", name: "click", output: { ok: true } }]);
  assert.equal(r.of("conversation.item.create").length, 1);
  assert.equal(r.of("response.create").length, 0);

  r.say({ type: "response.done", response: { id: "resp_fast", status: "completed", output: [] } });
  assert.equal(r.of("response.create").length, 1);
  r.brain.close();
});

test("duplicate call_id items never dispatch twice", async () => {
  const r = await ready();
  begin(r.say);
  r.say(callItem("call_duplicate"));
  r.say(callItem("call_duplicate"));
  assert.equal(r.calls.length, 1);
  r.say({ type: "response.done", response: { id: "resp_fast", status: "completed", output: [] } });
  assert.equal(r.calls.length, 1);
  r.brain.close();
});

test("two separately streamed mutations in one response cannot act on the same screen", async () => {
  const r = await ready();
  begin(r.say);
  r.say(callItem("first"));
  r.brain.sendToolResults([{ id: "first", name: "click", output: { ok: true } }]);
  r.say(callItem("same_screen"));
  r.say({ type: "response.done", response: { id: "resp_fast", status: "completed" } });
  assert.deepEqual(r.calls.map(c => c.id), ["first"]);
  const outputs = r.of("conversation.item.create").map(e => e.item as Json);
  assert.equal(JSON.parse(String(outputs[1]?.output)).reason_code, "observation_stale");
  assert.equal(r.of("response.create").length, 1);
  r.brain.close();
});

test("malformed arguments are refused without blocking a valid early call", async () => {
  const r = await ready();
  begin(r.say);
  r.say(callItem("call_valid"));
  r.say(callItem("call_malformed", '{"target":'));
  assert.deepEqual(r.calls.map((call) => call.id), ["call_valid"]);

  r.say({ type: "response.done", response: { id: "resp_fast", status: "completed", output: [] } });
  assert.equal(r.of("response.create").length, 0, "the valid call still runs");
  const badOutput = r.of("conversation.item.create").map((message) => message.item as Json).find((item) => item.call_id === "call_malformed");
  assert.ok(badOutput);
  assert.equal(JSON.parse(String(badOutput.output)).reason_code, "malformed_arguments");
  assert.equal(r.calls.length, 1);

  r.brain.sendToolResults([{ id: "call_valid", name: "click", output: { ok: true } }]);
  assert.equal(r.of("response.create").length, 1);
  r.brain.close();
});

test("close cancels any still-open early call exactly once", async () => {
  const r = await ready();
  begin(r.say);
  r.say(callItem("call_close"));
  r.brain.close();
  assert.deepEqual(r.cancellations, [["call_close"]]);
  r.brain.sendToolResults([{ id: "call_close", name: "click", output: { ok: true } }]);
  assert.equal(r.of("conversation.item.create").length, 0);
});

test("a result is answered even when the server starts its own answer to the voice first", async () => {
  const r = await ready();
  begin(r.say, "resp_1");
  r.say(callItem("call_1"));
  end(r.say, "completed", "resp_1");
  r.say({ type: "input_audio_buffer.speech_started", item_id: "voice" });
  speech(r.say, "voice");
  // The result leaves before the server's own answer is announced, so that answer never saw it.
  r.brain.sendToolResults(done("call_1"));
  begin(r.say, "resp_2");
  resultAdded(r, "call_1");
  r.say(activeResponse);
  assert.equal(r.of("response.create").length, 1);
  end(r.say, "completed", "resp_2");
  assert.equal(r.of("response.create").length, 2);
  begin(r.say, "resp_3");
  end(r.say, "completed", "resp_3");
  assert.equal(r.of("response.create").length, 2, "answered once");
  r.brain.close();
});

for (const [shape, error] of [
  ["without a code", activeResponse.error],
  ["with the code", { type: "invalid_request_error", code: "conversation_already_has_active_response", message: "Wait until the response is finished.", param: null, event_id: null }],
  ["for another reason, with the id of the event", null],
] as const)
  test(`a response.create refused ${shape} is sent again when no response is running`, async () => {
    const r = await ready();
    begin(r.say);
    r.say(callItem("call_fast"));
    r.brain.sendToolResults(done("call_fast"));
    end(r.say);
    assert.equal(r.of("response.create").length, 1);
    r.say({ type: "error", error: error ?? { type: "server_error", code: null, message: "Try again.", param: null, event_id: r.of("response.create")[0]!.event_id } });
    await until(() => r.of("response.create").length === 2, "the second try");
    begin(r.say, "resp_2");
    end(r.say, "completed", "resp_2");
    r.brain.sendText("abre a steam");
    assert.equal(r.of("response.create").length, 3, "typed text still gets an answer");
    r.brain.close();
  });

test("speaking right after an early call keeps the result, and the new answer goes on", async () => {
  const r = await ready();
  begin(r.say, "resp_1");
  r.say(callItem("call_ran"));
  r.say({ type: "input_audio_buffer.speech_started", item_id: "voice" });
  end(r.say, "cancelled", "resp_1");
  speech(r.say, "voice");
  begin(r.say, "resp_2");
  r.brain.sendToolResults(done("call_ran"));
  resultAdded(r, "call_ran");
  assert.deepEqual(r.cancellations, [], "the server never takes back a finished call");
  assert.deepEqual(outputs(r).map((item) => item.call_id), ["call_ran"]);
  assert.equal(r.of("response.cancel").length, 0);
  assert.equal(r.of("response.create").length, 0);
  end(r.say, "completed", "resp_2");
  assert.equal(r.of("response.create").length, 1);
  r.brain.close();
});

for (const status of ["incomplete", "failed"])
  test(`a response that ends ${status} after its call ran still gets the result and a follow-up`, async () => {
    const r = await ready();
    begin(r.say);
    r.say(callItem("call_ran"));
    end(r.say, status);
    assert.deepEqual(r.cancellations, []);
    assert.equal(r.of("response.create").length, 0);
    r.brain.sendToolResults(done("call_ran"));
    assert.deepEqual(outputs(r).map((item) => item.call_id), ["call_ran"]);
    assert.equal(r.of("response.create").length, 1);
    r.brain.close();
  });

for (const [who, cut] of [
  ["typed text", (r: Awaited<ReturnType<typeof ready>>) => r.brain.sendText("nao, abre o Word")],
  ["speech", (r: Awaited<ReturnType<typeof ready>>) => r.say({ type: "input_audio_buffer.speech_started", item_id: "voice" })],
] as const)
  test(`a call that arrives after ${who} cut its response does not run`, async () => {
    const r = await ready();
    begin(r.say);
    cut(r);
    r.say(callItem("call_late"));
    end(r.say, "cancelled");
    assert.deepEqual(r.calls, []);
    assert.deepEqual(outputs(r).map((item) => [item.call_id, JSON.parse(String(item.output)).ok]), [["call_late", false]], "the model knows it did not run");
    assert.equal(r.of("response.create").length, who === "typed text" ? 1 : 0, "speech is answered by the server");
    r.brain.close();
  });

test("words said while a response was already running are answered after it", async () => {
  const r = await ready();
  begin(r.say, "resp_1");
  r.say(callItem("call_1"));
  end(r.say, "completed", "resp_1");
  r.brain.sendToolResults(done("call_1"));
  // The speech and the request cross: the server starts resp_2 during the speech.
  r.say({ type: "input_audio_buffer.speech_started", item_id: "voice" });
  resultAdded(r, "call_1");
  begin(r.say, "resp_2");
  // It makes no answer of its own while resp_2 runs.
  speech(r.say, "voice");
  assert.equal(r.of("response.create").length, 1);
  end(r.say, "completed", "resp_2");
  assert.equal(r.of("response.create").length, 2);
  r.brain.close();
});

test("a server that does answer those words by itself is not asked twice", async () => {
  const r = await ready();
  r.say({ type: "input_audio_buffer.speech_started", item_id: "voice" });
  r.brain.sendText("[LowFly] contexto");
  begin(r.say, "resp_1");
  speech(r.say, "voice");
  end(r.say, "cancelled", "resp_1");
  begin(r.say, "resp_2");
  r.say(activeResponse);
  const asked = r.of("response.create").length;
  end(r.say, "completed", "resp_2");
  assert.equal(r.of("response.create").length, asked);
  assert.equal(r.seen.at(-1), "turnEnd");
  r.brain.close();
});

test("a plain voice turn never sends response.create", async () => {
  const r = await ready();
  for (const id of ["resp_1", "resp_2"]) {
    r.say({ type: "input_audio_buffer.speech_started", item_id: `voice_${id}` });
    speech(r.say, `voice_${id}`);
    begin(r.say, id);
    end(r.say, "completed", id);
  }
  assert.equal(r.of("response.create").length, 0);
  assert.equal(r.seen.filter((event) => event === "turnEnd").length, 2);
  r.brain.close();
});

test("typed text is answered at once although an older action still runs", async () => {
  const r = await ready();
  begin(r.say, "resp_1");
  r.say(callItem("call_slow"));
  end(r.say, "completed", "resp_1");
  begin(r.say, "resp_2");
  r.brain.sendText("deixa, abre o Word");
  end(r.say, "cancelled", "resp_2");
  assert.equal(r.of("response.create").length, 1);
  r.brain.close();
});

test("the first result waits for a second call of the same response", async () => {
  const r = await ready();
  begin(r.say);
  r.say(callItem("call_first"));
  r.brain.sendToolResults(done("call_first"));
  r.say(callItem("call_look", "{}", "look"));
  end(r.say);
  assert.deepEqual(r.calls.map((call) => call.id), ["call_first", "call_look"]);
  assert.equal(r.of("response.create").length, 0);
  r.brain.sendToolResults(done("call_look", "look"));
  assert.equal(r.of("response.create").length, 1);
  r.brain.close();
});

test("a result that comes while the user speaks is answered together with the words", async () => {
  const r = await ready();
  begin(r.say, "resp_1");
  r.say(callItem("call_1"));
  end(r.say, "completed", "resp_1");
  r.say({ type: "input_audio_buffer.speech_started", item_id: "voice" });
  r.brain.sendToolResults(done("call_1"));
  resultAdded(r, "call_1");
  assert.equal(outputs(r).length, 1, "the result itself does not wait");
  speech(r.say, "voice");
  begin(r.say, "resp_2");
  end(r.say, "completed", "resp_2");
  assert.equal(r.of("response.create").length, 0);
  r.brain.close();
});

test("noise that never ends does not hold a result for ever", async (t) => {
  const r = await ready();
  t.mock.timers.enable({ apis: ["setTimeout"] });
  begin(r.say);
  r.say(callItem("call_1"));
  end(r.say);
  r.say({ type: "input_audio_buffer.speech_started", item_id: "noise" });
  r.brain.sendToolResults(done("call_1"));
  t.mock.timers.tick(3000);
  assert.equal(r.of("response.create").length, 0);
  t.mock.timers.tick(1500);
  assert.equal(r.of("response.create").length, 1);
  r.brain.close();
});

test("a response.create that gets no reaction at all does not silence the app", async (t) => {
  const r = await ready();
  t.mock.timers.enable({ apis: ["setTimeout"] });
  r.brain.sendText("abre a steam");
  t.mock.timers.tick(5000);
  t.mock.timers.tick(250);
  assert.equal(r.of("response.create").length, 2);
  // Late, not lost: the server takes the first and refuses the second.
  begin(r.say);
  r.say(activeResponse);
  end(r.say);
  t.mock.timers.tick(60_000);
  assert.equal(r.of("response.create").length, 2);
  r.brain.close();
});

test("a server that keeps refusing is asked a few times, and the next request still goes out", async (t) => {
  const r = await ready();
  t.mock.timers.enable({ apis: ["setTimeout"] });
  r.brain.sendText("abre a steam");
  for (let n = 0; n < 20; n += 1) {
    r.say(activeResponse);
    t.mock.timers.tick(5000);
  }
  assert.equal(r.of("response.create").length, 6);
  r.brain.sendText("abre a steam");
  assert.equal(r.of("response.create").length, 7);
  r.brain.close();
});

test("a follow-up that fails on the server is asked for again, then the turn ends", async (t) => {
  const r = await ready();
  t.mock.timers.enable({ apis: ["setTimeout"] });
  begin(r.say);
  r.say(callItem("call_1"));
  end(r.say);
  r.brain.sendToolResults(done("call_1"));
  resultAdded(r, "call_1");
  for (let asked = 1; asked < 20 && !r.seen.includes("turnEnd"); asked += 1) {
    assert.equal(r.of("response.create").length, asked);
    begin(r.say, `resp_${asked}`);
    end(r.say, "failed", `resp_${asked}`);
    t.mock.timers.tick(5000);
  }
  assert.equal(r.of("response.create").length, 6, "the first and five more");
  // An answer that works gives the next request its tries back.
  for (const status of ["completed", "failed"]) {
    r.brain.sendText("abre o Word");
    begin(r.say);
    end(r.say, status);
  }
  t.mock.timers.tick(5000);
  assert.equal(r.of("response.create").length, 9);
  r.brain.close();
});

test("a failed answer is not asked for again over the user, who is repeating the request", async (t) => {
  const r = await ready();
  t.mock.timers.enable({ apis: ["setTimeout"] });
  begin(r.say, "resp_1");
  end(r.say, "failed", "resp_1");
  r.say({ type: "input_audio_buffer.speech_started", item_id: "voice" });
  t.mock.timers.tick(1000);
  speech(r.say, "voice");
  begin(r.say, "resp_2");
  end(r.say, "completed", "resp_2");
  t.mock.timers.tick(60_000);
  assert.equal(r.of("response.create").length, 0);
  r.brain.close();
});

test("audio of an answer cut by typed text is not played", async () => {
  const r = await ready();
  const audio = { type: "response.output_audio.delta", item_id: "answer", delta: Buffer.alloc(4800).toString("base64") };
  begin(r.say);
  r.say(audio);
  r.brain.sendText("abre o Word");
  r.say(audio);
  assert.equal(r.seen.filter((event) => event === "audio").length, 1);
  r.brain.close();
});

test("a network that is gone for ten seconds does not end the session", async (t) => {
  const r = await ready();
  t.mock.timers.enable({ apis: ["setTimeout"] });
  r.emit({ type: "closed", code: 1006, reason: "" });
  for (let ms = 0, tried = 1; ms < 16_000; ms += 100) {
    t.mock.timers.tick(100);
    await new Promise((resolve) => setImmediate(resolve));
    if (r.links.opened > tried && ms < 10_000) r.emit({ type: "error", message: "dns error", status: null });
    tried = r.links.opened;
  }
  // Under the mocked clock the server's greeting came before the connection was handed over.
  r.say({ type: "session.created", session: { id: "sess_back" } });
  t.mock.timers.tick(1);
  assert.deepEqual(r.seen.slice(1), ["reconnecting", "ready", "resumed"]);
  r.brain.close();
});

test("a connection whose end is reported twice is closed, and replaced by one new connection", async (t) => {
  const r = await ready();
  t.mock.timers.enable({ apis: ["setTimeout"] });
  // The bridge reports the send that failed; the socket then reports its own end.
  const stalled = r.emit;
  stalled({ type: "error", message: "A fila de envio está cheia. Aguarde a conexão responder.", status: null });
  stalled({ type: "closed", code: 1006, reason: "" });
  t.mock.timers.tick(5000);
  t.mock.timers.reset();
  assert.deepEqual(r.links, { opened: 2, closed: 1 });
  r.brain.close();
});

test("after a lost connection the new session gets the newest request, not older words that became known late", async () => {
  const r = await ready();
  speech(r.say, "item_word");
  begin(r.say, "resp_word");
  r.brain.sendText("abre o Excel");
  r.say({ type: "conversation.item.input_audio_transcription.completed", item_id: "item_word", transcript: "abre o Word" });
  assert.match(await toldAfterLoss(r), /abre o Excel/);
  r.brain.close();
});

test("after a lost connection the new session is told the steps of that request only, with what they did", async () => {
  const r = await ready();
  r.brain.sendText("abre o Word");
  begin(r.say, "resp_word");
  r.say(callItem("call_word", '{"name":"Word"}', "open_app"));
  r.brain.sendText("abre o Excel e cria uma planilha");
  end(r.say, "cancelled", "resp_word");
  r.brain.sendToolResults(done("call_word", "open_app"));
  begin(r.say, "resp_excel");
  r.say(callItem("call_excel", '{"name":"Excel"}', "open_app"));
  r.brain.sendToolResults(done("call_excel", "open_app"));
  end(r.say, "completed", "resp_excel");
  begin(r.say, "resp_new");
  r.say(callItem("call_new", '{"target":"Nova"}'));
  r.brain.sendToolResults([{ id: "call_new", name: "click", output: { ok: false } }]);
  const told = await toldAfterLoss(r);
  assert.match(told, /Steps that already ran: open_app \{"name":"Excel"\}; click \{"target":"Nova"\} \(failed\)\./);
  assert.doesNotMatch(told, /Word/);
  r.brain.close();
});
