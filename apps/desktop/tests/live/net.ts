// Net for Node: same behaviour as the Rust bridge, keys come from the environment file of the old app.
import { readFileSync } from "node:fs";
import { homedir } from "node:os";
import { join } from "node:path";
import type { HttpChunk, HttpRequest, HttpResponse, Net, WsEvent } from "../../src/shared/types.ts";

function keys(): Record<string, string> {
  const found: Record<string, string> = {};
  let file = "";
  try {
    file = readFileSync(join(homedir(), ".config", "lowfly", "env"), "utf8");
  } catch {
    // Optional: the variables may already be in the environment.
  }
  for (const line of file.split(/\r?\n/)) {
    const match = /^\s*(?:export\s+)?(\w+)_API_KEY\s*=\s*["']?([^"'\s]+)["']?/.exec(line);
    if (match) found[match[1]!.toLowerCase()] = match[2]!;
  }
  for (const [name, value] of Object.entries(process.env)) {
    const match = /^(\w+)_API_KEY$/.exec(name);
    if (match && value) found[match[1]!.toLowerCase()] = value;
  }
  return found;
}

const secrets = keys();
const fill = (value: string) =>
  value.replace(/\{\{key:(\w+)\}\}/g, (_all, name: string) => {
    const key = secrets[name];
    if (!key) throw new Error(`Falta a chave de API de ${name}. Abra Configurações e cole a chave.`);
    return key;
  });
const fillAll = (headers: Record<string, string> = {}) =>
  Object.fromEntries(Object.entries(headers).map(([name, value]) => [name, fill(value)]));

export const nodeNet: Net = {
  async socket(url, init, onEvent: (event: WsEvent) => void) {
    const ws = new WebSocket(fill(url), {
      protocols: init.protocols?.map(fill) ?? [],
      headers: fillAll(init.headers),
    } as unknown as string[]);
    ws.binaryType = "arraybuffer";
    await new Promise<void>((resolve, reject) => {
      ws.onopen = () => resolve();
      ws.onerror = () => reject(new Error("socket failed"));
    });
    ws.onmessage = (event) =>
      onEvent({
        type: "message",
        text: typeof event.data === "string" ? event.data : new TextDecoder().decode(event.data as ArrayBuffer),
      });
    ws.onerror = () => {};
    ws.onclose = (event) => onEvent({ type: "closed", code: event.code, reason: event.reason });
    return { send: (text) => ws.send(text), close: () => ws.close() };
  },
  async request(req: HttpRequest): Promise<HttpResponse> {
    const response = await fetch(fill(req.url), {
      method: req.method ?? "GET",
      headers: fillAll(req.headers),
      body: req.bodyBase64 ? Buffer.from(req.bodyBase64, "base64") : req.body,
      signal: AbortSignal.timeout(req.timeoutMs ?? 30000),
    });
    return { status: response.status, headers: Object.fromEntries(response.headers), body: await response.text() };
  },
  async stream(req, onChunk: (chunk: HttpChunk) => void) {
    const abort = new AbortController();
    void (async () => {
      try {
        const response = await fetch(fill(req.url), {
          method: req.method ?? "GET",
          headers: fillAll(req.headers),
          body: req.body,
          signal: abort.signal,
        });
        onChunk({ type: "head", status: response.status });
        const decoder = new TextDecoder();
        for await (const chunk of response.body!) onChunk({ type: "chunk", text: decoder.decode(chunk, { stream: true }) });
        onChunk({ type: "end" });
      } catch (error) {
        if (!abort.signal.aborted) onChunk({ type: "error", message: String(error) });
      }
    })();
    return { cancel: () => abort.abort() };
  },
};
