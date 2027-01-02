/**
 * Compare warm whisper.cpp configurations on supplied synthetic PT-BR clips.
 * node tests/live/bench-whisper.ts <whisper-server.exe> <model.bin> <ctx,ctx,...> <a.wav> [b.wav...]
 * Loopback only. No microphone or app interaction. Prints transcripts, so use test audio.
 */
import { spawn } from "node:child_process";
import { readFile } from "node:fs/promises";
import { createServer } from "node:net";
import { once } from "node:events";
import { basename, dirname, resolve } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { buildSttPrompt } from "../../src/engine/cascade/stt.ts";

const [server, model, sizes, ...clips] = process.argv.slice(2);
if (!server || !model || !sizes || !clips.length) throw Error("Expected server, model, context sizes and WAV clips");
const contexts = sizes.split(",").map(Number);
if (!contexts.every(c => c >= 0 && c <= 1500 && Number.isInteger(c))) throw Error("Bad audio context");
const address = "127.0.0.1";
const probe = createServer().listen(0, address);
await once(probe, "listening");
const { port } = probe.address() as { port: number };
await new Promise<void>(resolve => probe.close(() => resolve()));
const url = "http://" + address + ":" + port;
const proc = spawn(resolve(server), ["-m", resolve(model), "--host", address, "--port", String(port), "-t", "6", "-l", "pt",
  "--inference-path", "/v1/audio/transcriptions"], {
  cwd: dirname(resolve(server)), windowsHide: true, stdio: ["ignore", "ignore", "pipe"],
  env: { ...process.env, VK_LOADER_LAYERS_DISABLE: "~implicit~" },
});
let log = "";
proc.stderr.on("data", (b) => { log = (log + String(b)).slice(-8192); });
const exited = once(proc, "close");
const fastDecode = process.env.LOWFLY_BENCH_GREEDY === "1";
try {
  const deadline = performance.now() + 90000;
  while (proc.exitCode === null && performance.now() < deadline) {
    if (await fetch(url + "/health", {signal: AbortSignal.timeout(1500)}).then(r => r.ok, () => false)) break;
    await delay(200);
  }
  if (proc.exitCode !== null || performance.now() >= deadline) throw Error("Startup failed. " + log.slice(-1000));
  console.log(log.split("\n").filter(line => /using .*backend|ggml_vulkan: 0|using Vulkan|found .*GPU/i.test(line)).join("\n"));
  const repeats = Math.min(30, Math.max(1, Number(process.env.LOWFLY_BENCH_REPEATS ?? 1)));
  for (let run = 1; run <= repeats; run++) {
    for (const clip of clips) {
      const bytes = await readFile(clip);
      for (const audioCtx of contexts) {
        const form = new FormData();
        const params = {
          model: "whisper-1", language: "pt", response_format: "json", temperature: "0",
          ...(fastDecode ? { temperature_inc: "0", best_of: "1", beam_size: "1" } : {}),
          prompt: buildSttPrompt("pt-BR"), audio_ctx: String(audioCtx),
        };
        for (const [key, value] of Object.entries(params)) form.set(key, value);
        form.set("file", new Blob([bytes], { type: "audio/wav" }), "audio.wav");
        const start = performance.now();
        const result = await fetch(url + "/v1/audio/transcriptions", {method: "POST", body: form, signal: AbortSignal.timeout(90000)});
        const json = await result.json() as { text?: string };
        if (!result.ok || typeof json.text !== "string") throw Error("Transcription failed. " + log.slice(-700));
        console.log(JSON.stringify({ clip: basename(clip), run, audioCtx, fastDecode, ms: Math.round(performance.now() - start),
          text: json.text.trim().slice(0, 200), length: json.text.trim().length }));
      }
    }
  }
} finally {
  if (proc.exitCode === null) proc.kill();
  await exited;
}
