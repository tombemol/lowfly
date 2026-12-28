// Stand-in engine: used until src/engine/index.ts exists and when the page is opened in a
// plain browser. `?phase=acting` picks a state, `?demo=1` walks through all of them.
import type { ConfirmRequest, Engine, EngineSnapshot, Phase } from "../shared/types.ts";

const PHASES: Phase[] = [
  "off",
  "connecting",
  "listening",
  "thinking",
  "speaking",
  "acting",
  "yielding",
  "confirming",
  "error",
];

const LONG = {
  user:
    "abre a biblioteca da Steam, procura aquele jogo de corrida que eu baixei ontem à noite e me diz quanto falta para terminar de atualizar antes de eu sair de casa",
  model:
    "Achei o jogo na sua biblioteca. A atualização está em sessenta e dois por cento e deve terminar em uns quinze minutos, então dá tempo de sobra.",
  action: "Clicando em Configurações avançadas de compartilhamento da rede doméstica",
  title: "Enviar mensagem para o grupo Família Oliveira e Amigos do Condomínio no WhatsApp",
  detail:
    "Para o grupo: “Pessoal, vou chegar uns quarenta minutos atrasado porque o trânsito na marginal está completamente parado. Podem ir pedindo a comida sem mim, eu como o que sobrar. Alguém consegue guardar um lugar perto da janela?”",
  error:
    "A conexão com o Gemini caiu três vezes seguidas e eu não consegui voltar. Veja se a internet está funcionando e se a chave ainda tem crédito, depois tente de novo.",
};

function confirmFor(auto: boolean, kind: ConfirmRequest["kind"], long: boolean): ConfirmRequest {
  if (kind === "pay") {
    return {
      id: "mock-pay",
      kind,
      title: "Pagar R$ 249,90 na Steam",
      detail: "Forza Horizon 5, no cartão com final 4821.",
      autoAt: null,
      totalMs: 0,
    };
  }
  if (long) {
    return { id: "mock-long", kind, title: LONG.title, detail: LONG.detail, autoAt: auto ? Date.now() + 3000 : null, totalMs: 3000 };
  }
  return {
    id: "mock-1",
    kind,
    title: "Enviar mensagem no WhatsApp",
    detail: "Para Marina: “Chego em dez minutos, pode ir pedindo.”",
    autoAt: auto ? Date.now() + 3000 : null,
    totalMs: 3000,
  };
}

export function createMockEngine(search = globalThis.location?.search ?? ""): Engine {
  const params = new URLSearchParams(search);
  const wanted = params.get("phase") as Phase | null;
  const initial: Phase = wanted && PHASES.includes(wanted) ? wanted : "off";
  const long = params.has("long");
  const kind = (params.get("kind") as ConfirmRequest["kind"] | null) ?? "send";
  const listeners = new Set<() => void>();

  const base: EngineSnapshot = {
    phase: "off",
    provider: "gemini",
    providerName: "Gemini",
    model: "gemini-live-1",
    muted: params.has("muted"),
    typing: params.has("typing"),
    userText: "",
    modelText: "",
    action: null,
    confirm: null,
    error: null,
    usage: { inputTokens: 0, outputTokens: 0, usd: null, startedAt: null },
    lastReport: params.has("report")
      ? {
          id: "mock-report",
          startedAt: Date.now() - 125_000,
          endedAt: Date.now(),
          endReason: "user_stop",
          provider: "gemini",
          model: "gemini-live-1",
          durationMs: 125_000,
          actions: 7,
          frictionCount: params.has("friction") ? 2 : 0,
          estimatedUsd: 0.03,
          mdPath: "mock-report.md",
        }
      : null,
    reportError: params.has("report-error") ? "Falha simulada ao salvar" : null,
  };

  function forPhase(phase: Phase, previous: EngineSnapshot): EngineSnapshot {
    const running = phase !== "off" && phase !== "error";
    const talked = phase !== "off" && phase !== "connecting" && phase !== "error";
    return {
      ...previous,
      phase,
      userText: talked ? (long ? LONG.user : "abre a biblioteca da Steam e procura aquele jogo de corrida que eu baixei ontem") : "",
      modelText: phase === "speaking" || phase === "acting" ? (long ? LONG.model : "Abrindo a biblioteca agora.") : "",
      action: phase === "acting" ? (long ? LONG.action : "Clicando em Biblioteca") : null,
      confirm: phase === "confirming" ? confirmFor(params.get("confirm") !== "ask", kind, long) : null,
      error:
        phase === "error"
          ? {
              message:
                long
                  ? LONG.error
                  : params.get("fix") === "microphone"
                  ? "Não consegui ouvir o microfone. Escolha outro e tente de novo."
                  : "A chave do Gemini foi recusada. Confira a chave nas configurações.",
              fix: (params.get("fix") as "settings" | "retry" | "microphone" | null) ?? "settings",
            }
          : null,
      usage: running
        ? { inputTokens: 18400, outputTokens: 2100, usd: 0.03, startedAt: Date.now() - 42000 }
        : previous.usage,
    };
  }

  let snapshot = forPhase(initial, base);
  let timer: ReturnType<typeof setTimeout> | undefined;

  const set = (next: EngineSnapshot) => {
    snapshot = next;
    for (const listener of listeners) listener();
  };
  const go = (phase: Phase) => set(forPhase(phase, snapshot));

  if (params.has("demo")) {
    let index = 0;
    const walk = () => {
      go(PHASES[index % PHASES.length] ?? "off");
      index += 1;
      timer = setTimeout(walk, 2600);
    };
    timer = setTimeout(walk, 600);
  }

  // Levels come from the clock, so nothing runs unless somebody reads them.
  // `?silent=1`: a quiet room, to check that the meter stops drawing.
  const silent = params.has("silent");
  const wobble = (speed: number) => {
    if (silent) return 0;
    const t = performance.now() / 1000;
    const syllable = Math.max(0, Math.sin(t * speed) * 0.6 + Math.sin(t * speed * 2.7 + 1) * 0.4);
    const phrase = Math.sin(t * 0.9) > -0.5 ? 1 : 0.05;
    return Math.min(1, syllable * phrase * 0.95);
  };

  return {
    getSnapshot: () => snapshot,
    subscribe(listener) {
      listeners.add(listener);
      return () => void listeners.delete(listener);
    },
    levels: {
      get mic() {
        return snapshot.phase === "listening" && !snapshot.muted ? wobble(7.3) : 0;
      },
      get out() {
        return snapshot.phase === "speaking" ? wobble(9.1) : 0;
      },
    },
    async start() {
      clearTimeout(timer);
      go("connecting");
      timer = setTimeout(() => go("listening"), 900);
    },
    stop() {
      clearTimeout(timer);
      set({ ...forPhase("off", snapshot), typing: false });
    },
    toggle() {
      if (snapshot.phase === "off" || snapshot.phase === "error") void this.start();
      else this.stop();
    },
    setMuted(muted) {
      set({ ...snapshot, muted });
    },
    setTyping(open) {
      set({ ...snapshot, typing: open });
    },
    sendText(text) {
      set({ ...snapshot, userText: text, phase: "thinking" });
      clearTimeout(timer);
      timer = setTimeout(() => go("acting"), 900);
    },
    answerConfirm(_id, ok) {
      go(ok ? "acting" : "listening");
    },
  };
}
