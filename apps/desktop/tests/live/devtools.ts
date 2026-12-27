// The few DevTools protocol calls the live tools need.
type Json = Record<string, any>;

export const sleep = (ms: number) => new Promise((done) => setTimeout(done, ms));

/** Connects to the first page whose address contains `match`. */
export async function attach(port: string, match: string, onError: (text: string) => void = () => {}) {
  for (let i = 0; i < 60; i++) {
    try {
      const pages = (await (await fetch(`http://127.0.0.1:${port}/json`)).json()) as Json[];
      const page = pages.find((p) => p.type === "page" && String(p.url).includes(match));
      if (page) {
        const ws = new WebSocket(page.webSocketDebuggerUrl);
        await new Promise((done) => (ws.onopen = done));
        let serial = 0;
        const waiting = new Map<number, (m: Json) => void>();
        ws.onmessage = (event) => {
          const message = JSON.parse(String(event.data)) as Json;
          if (message.method === "Runtime.exceptionThrown")
            onError(message.params?.exceptionDetails?.exception?.description ?? "");
          waiting.get(message.id)?.(message);
        };
        const send = (method: string, params: Json = {}) =>
          new Promise<Json>((done) => {
            serial += 1;
            waiting.set(serial, done);
            ws.send(JSON.stringify({ id: serial, method, params }));
          });
        await send("Runtime.enable");
        const js = async (expression: string) => {
          const reply = await send("Runtime.evaluate", {
            expression: `(async()=>{${expression}})()`,
            awaitPromise: true,
            returnByValue: true,
          });
          const thrown = reply.result?.exceptionDetails;
          if (thrown) throw new Error(String(thrown.exception?.description ?? thrown.exception?.value ?? thrown.text));
          return reply.result?.result?.value;
        };
        return { send, js };
      }
    } catch {}
    await sleep(200);
  }
  throw new Error(`page ${match} never opened`);
}
