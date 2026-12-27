import { nodeNet } from "./net.ts";
const base = "wss://generativelanguage.googleapis.com/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent";
for (const [name, url, headers] of [
  ["query", `${base}?key={{key:gemini}}`, {}],
  ["header", base, { "x-goog-api-key": "{{key:gemini}}" }],
] as const) {
  await new Promise<void>(async (resolve) => {
    const done = (line: string) => { console.log(name, line.replace(/AQ\.[\w.-]+|AIza[\w-]+/g, "<key>").slice(0, 400)); resolve(); };
    try {
      const s = await nodeNet.socket(url, { headers }, (e) => {
        if (e.type === "message") { done("message " + e.text); s.close(); }
        if (e.type === "closed") done(`closed ${e.code} ${e.reason}`);
      });
      s.send(JSON.stringify({ setup: { model: "models/gemini-live-1", generationConfig: { responseModalities: ["AUDIO"] } } }));
    } catch (error) { done("error " + String(error)); }
    setTimeout(() => done("timeout"), 8000);
  });
}
const r = await nodeNet.request({ url: "https://generativelanguage.googleapis.com/v1beta/models?pageSize=200", headers: { "x-goog-api-key": "{{key:gemini}}" } });
const models = r.status === 200 ? (JSON.parse(r.body).models as { name: string; supportedGenerationMethods?: string[] }[]) : [];
console.log("models", r.status, models.length ? models.filter((m) => m.supportedGenerationMethods?.includes("bidiGenerateContent")).map((m) => m.name).join(" ") : r.body.slice(0, 400));
process.exit(0);
