import assert from "node:assert/strict";
import { test } from "node:test";
import { createStt } from "../src/engine/cascade/stt.ts";
import { DEFAULT_CONFIG, type AppConfig, type HttpRequest, type Net } from "../src/shared/types.ts";

type Reply = { status?: number; text?: string; error?: unknown };

function setup(reply: (sentCtx: string | undefined, n: number) => Reply, config: Partial<AppConfig> = {}) {
  const sent: (string | undefined)[] = [];
  const net = {
    async request(request: HttpRequest) {
      const body = Buffer.from(request.bodyBase64!, "base64").toString("latin1");
      const ctx = /name="audio_ctx"\r\n\r\n(\d+)/.exec(body)?.[1];
      sent.push(ctx);
      const { status = 200, text = "abra a calculadora", error } = reply(ctx, sent.length);
      return { status, body: JSON.stringify(error ? { error } : { text }), headers: {} };
    },
  } as unknown as Net;
  const stt = createStt({ net, config: { ...DEFAULT_CONFIG, stt: "local", ...config }, provider: "custom", language: "pt-BR" });
  return { stt, sent };
}
const clip = (seconds: number) => new Int16Array(Math.round(seconds * 16000)).fill(3000);

test("a short clip on this computer uses the trimmed context", async () => {
  const { stt, sent } = setup(() => ({}));
  await stt.transcribe(clip(3));
  await stt.transcribe(clip(15));
  assert.deepEqual(sent, ["1024", "1024"]);
});

test("a long clip keeps the full context", async () => {
  const { stt, sent } = setup(() => ({}));
  await stt.transcribe(clip(15.1));
  assert.deepEqual(sent, [undefined]);
});

test("a server elsewhere and a cloud engine never get the field", async () => {
  const lan = setup(() => ({}), { sttEndpoint: "http://192.168.0.10:8080/v1" });
  await lan.stt.transcribe(clip(2));
  const cloud = setup(() => ({}), { stt: "groq" });
  await cloud.stt.transcribe(clip(2));
  assert.deepEqual([...lan.sent, ...cloud.sent], [undefined, undefined]);
});

for (const status of [400, 422, 500]) {
  test(`a server that answers ${status} to the field is retried without it, once per session`, async () => {
    const { stt, sent } = setup((ctx) => (ctx ? { status } : {}));
    assert.equal(await stt.transcribe(clip(2)), "abra a calculadora");
    await stt.transcribe(clip(2));
    assert.deepEqual(sent, ["1024", undefined, undefined]);
  });
}

test("an error that stays without the field does not give up the speed", async () => {
  const { stt, sent } = setup((_, n) => (n <= 2 ? { status: 400 } : {}));
  await assert.rejects(stt.transcribe(clip(2)));
  await stt.transcribe(clip(2));
  assert.deepEqual(sent, ["1024", undefined, "1024"]);
});

test("an error that comes with status 200 is still an error: LM Studio has no transcription", async () => {
  const { stt } = setup(() => ({ error: "Unexpected endpoint or method. (POST /v1/audio/transcriptions)" }));
  await assert.rejects(stt.transcribe(clip(2)), /O Whisper local em .* respondeu com erro\. O endereço costuma terminar em/);
});

test("a server that is still loading its model is asked again", async () => {
  const { stt } = setup((_, n) => (n === 1 ? { status: 503, error: { code: 503, message: "Loading model" } } : {}));
  assert.equal(await stt.transcribe(clip(2)), "abra a calculadora");
});

test("the automatic choice waits longer for a longer clip: 30 s of dictation are not thrown away", async () => {
  const net = {
    async request({ timeoutMs = 0 }: HttpRequest) {
      if (timeoutMs < 4000) throw "api.groq.com não respondeu a tempo. Tente de novo.";
      return { status: 200, body: '{"text":"trinta segundos de texto"}', headers: {} };
    },
  } as unknown as Net;
  const stt = createStt({ net, config: { ...DEFAULT_CONFIG, stt: "auto" }, provider: "groq", language: "pt-BR" });
  assert.equal(await stt.transcribe(clip(30)), "trinta segundos de texto");
});

for (const looped of [
  "Não apaga\n Cancela\n Cancela",
  "Clica em salvar\n Clica em salvar\n Clica em",
  "Abre o bloco de notas. Abre o bloco de notas.",
  "sim sim sim sim sim sim sim sim",
]) {
  test(`repeated text is transcribed again at full context: ${JSON.stringify(looped)}`, async () => {
    const { stt, sent } = setup((ctx) => ({ text: ctx ? looped : "texto inteiro" }));
    assert.equal(await stt.transcribe(clip(3)), "texto inteiro");
    assert.deepEqual(sent, ["1024", undefined]);
  });
}

for (const spoken of [
  "Não, não, não.",
  "Mais, mais, mais!",
  "não não não não não",
  "para baixo, para baixo",
  "Não apaga.\n Cancela.",
  "sobe um pouco e depois sobe mais um pouco",
]) {
  test(`real repetition is kept: ${JSON.stringify(spoken)}`, async () => {
    const { stt, sent } = setup(() => ({ text: spoken }));
    await stt.transcribe(clip(3));
    assert.deepEqual(sent, ["1024"]);
  });
}
