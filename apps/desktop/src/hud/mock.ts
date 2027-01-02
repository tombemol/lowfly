// Stand-in engine for plain-browser visual QA and dev preview.
// Query params:
//   ?state=off|connecting|listening|thinking|speaking|acting|yielding|confirming|error  (alias: ?phase=)
//   ?dictating=1  ?draft=1  ?history=1  ?palette=1  ?typing=1  ?guide=1
//   ?reconnecting=1  ?report=1  ?report=1&friction=1  ?report-error=1
//   ?mode=both|voice|text  ?theme=dark|light  ?ptt=1  ?aec=0  ?guard-error=1
//   ?muted=1  ?long=1  ?kind=send|delete|pay|other  ?confirm=ask  ?fix=settings|retry|microphone
//   ?demo=1  ?silent=1
import type {
  ConfirmRequest,
  Engine,
  EngineSnapshot,
  Phase,
  SessionTurnEntry,
} from "../shared/types.ts";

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
    "Abre a biblioteca da Steam, procura aquele jogo de corrida que eu baixei ontem à noite e me diz quanto falta para terminar de atualizar antes de eu sair de casa",
  model:
    "Achei o jogo na sua biblioteca. A atualização está em sessenta e dois por cento e deve terminar em uns quinze minutos, então dá tempo de sobra.",
  action: "Clicando em Configurações avançadas de compartilhamento",
  title: "Enviar mensagem para Família Oliveira no WhatsApp",
  detail:
    "Para o grupo: “Pessoal, vou chegar uns quarenta minutos atrasado porque o trânsito na marginal está completamente parado. Podem ir pedindo sem mim.”",
  error:
    "A conexão com o Gemini caiu três vezes seguidas e eu não consegui voltar. Veja se a internet está funcionando e se a chave ainda tem crédito.",
};

function flag(params: URLSearchParams, name: string): boolean {
  const value = params.get(name);
  return value === "1" || value === "true" || value === "";
}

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
  if (kind === "other") {
    return {
      id: "mock-other",
      kind,
      title: "Posso continuar?",
      detail: "Executar comando no Terminal",
      autoAt: null,
      totalMs: 0,
    };
  }
  if (kind === "delete") {
    return {
      id: "mock-delete",
      kind,
      title: "Apagar pasta “Capturas antigas”",
      detail: "42 arquivos serão enviados para a Lixeira.",
      autoAt: auto ? Date.now() + 3000 : null,
      totalMs: 3000,
    };
  }
  if (long) {
    return {
      id: "mock-long",
      kind,
      title: LONG.title,
      detail: LONG.detail,
      autoAt: auto ? Date.now() + 3000 : null,
      totalMs: 3000,
    };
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

function createSampleHistory(): SessionTurnEntry[] {
  return [
    {
      id: "turn-1",
      atMs: 8_400,
      userText: "Abre o Spotify e aumenta o volume",
      actions: [
        {
          label: "Focar janela Spotify",
          status: "ok",
          detail: "Janela trazida para frente",
          evidence: ["window_changed", "frame_diff"],
        },
        {
          label: "Aumentar volume para 70%",
          status: "ok",
          detail: "Controle de mídia atualizado",
        },
      ],
      modelText: "Pronto, trouxe o Spotify para frente e subi o volume para 70%.",
    },
    {
      id: "turn-2",
      atMs: 26_100,
      userText: "Mostra o botão de exportar relatório",
      actions: [
        {
          label: "Destacar “Exportar Markdown”",
          status: "unchanged",
          detail: "Elemento destacado sem clicar",
        },
      ],
      modelText: "Destaquei o botão “Exportar Markdown” no canto superior direito.",
    },
    {
      id: "turn-3",
      atMs: 41_900,
      userText: "Fecha a aba antiga do Grafana",
      actions: [
        {
          label: "Fechar aba “Grafana — staging”",
          status: "failed",
          detail: "Janela mudou antes do clique",
        },
      ],
      modelText: "Não consegui fechar porque o Chrome trocou de aba antes do clique.",
    },
  ];
}

export function createMockEngine(search = globalThis.location?.search ?? ""): Engine {
  const params = new URLSearchParams(search);
  const rawState = params.get("state") ?? params.get("phase");
  const initial: Phase = rawState && PHASES.includes(rawState as Phase) ? (rawState as Phase) : "off";
  const long = flag(params, "long");
  const kindParam = params.get("kind");
  const kind: ConfirmRequest["kind"] =
    kindParam === "pay" || kindParam === "delete" || kindParam === "other" ? kindParam : "send";
  const aecOff = params.get("aec") === "0" || flag(params, "aec-off");
  const listeners = new Set<() => void>();

  const base: EngineSnapshot = {
    phase: "off",
    provider: "gemini",
    providerName: "Gemini",
    model: "gemini-live-1",
    muted: flag(params, "muted"),
    typing: flag(params, "typing"),
    userText: "",
    modelText: "",
    action: null,
    guideActive: flag(params, "guide"),
    overlayMode: flag(params, "guide") ? "show" : "act",
    history: flag(params, "history") ? createSampleHistory() : [],
    confirm: null,
    error: null,
    usage: { inputTokens: 0, outputTokens: 0, usd: null, startedAt: null },
    lastReport: flag(params, "report")
      ? {
          id: "mock-report",
          startedAt: Date.now() - 125_000,
          endedAt: Date.now(),
          endReason: "user_stop",
          provider: "gemini",
          model: "gemini-live-1",
          durationMs: 125_000,
          actions: 7,
          frictionCount: flag(params, "friction") ? 2 : 0,
          estimatedUsd: 0.03,
          mdPath: "mock-report.md",
        }
      : null,
    reportError: flag(params, "report-error")
      ? "Não foi possível salvar o relatório"
      : null,
    dictating: flag(params, "dictating"),
    pttActive: flag(params, "ptt"),
    dictationDraft: flag(params, "draft")
      ? "Oi Marina, já estou saindo de casa e chego em uns quinze minutos. Pode ir escolhendo a mesa!"
      : null,
    reconnecting: flag(params, "reconnecting"),
    activeProfile: null,
    lastActionMs: null,
    guardError: flag(params, "guard-error")
      ? "Gancho de teclado indisponível neste momento"
      : null,
    aecActive: aecOff ? false : true,
  };

  function forPhase(phase: Phase, previous: EngineSnapshot): EngineSnapshot {
    const running = phase !== "off" && phase !== "error";
    const talked = phase !== "off" && phase !== "connecting" && phase !== "error";
    const fixParam = params.get("fix");
    const fix =
      fixParam === "retry" || fixParam === "microphone" || fixParam === "settings"
        ? fixParam
        : "settings";

    return {
      ...previous,
      phase,
      userText: talked
        ? long
          ? LONG.user
          : "Abre o Spotify e aumenta o volume"
        : "",
      modelText:
        phase === "speaking" || phase === "acting"
          ? long
            ? LONG.model
            : "Abrindo o Spotify e aumentando o volume para 70%."
          : "",
      action:
        phase === "acting"
          ? long
            ? LONG.action
            : "Aumentando volume do Spotify"
          : null,
      activeProfile: running || previous.dictating ? "Chrome" : null,
      lastActionMs:
        running && (phase === "acting" || phase === "listening" || phase === "speaking")
          ? 38
          : null,
      confirm:
        phase === "confirming"
          ? confirmFor(params.get("confirm") !== "ask", kind, long)
          : null,
      error:
        phase === "error"
          ? {
              message: long
                ? LONG.error
                : fix === "microphone"
                  ? "Não consegui ouvir o microfone. Escolha outro e tente de novo."
                  : "A chave do Gemini foi recusada. Confira a chave nas configurações.",
              fix,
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

  if (flag(params, "demo")) {
    let index = 0;
    const walk = () => {
      go(PHASES[index % PHASES.length] ?? "off");
      index += 1;
      timer = setTimeout(walk, 2600);
    };
    timer = setTimeout(walk, 600);
  }

  const silent = flag(params, "silent");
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
        return (snapshot.phase === "listening" || snapshot.dictating) && !snapshot.muted
          ? wobble(7.3)
          : 0;
      },
      get out() {
        return snapshot.phase === "speaking" ? wobble(9.1) : 0;
      },
    },
    async start() {
      clearTimeout(timer);
      go("connecting");
      timer = setTimeout(() => go("listening"), 850);
    },
    stop() {
      clearTimeout(timer);
      set({ ...forPhase("off", snapshot), typing: false, dictating: false, reconnecting: false });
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
      const nextEntry: SessionTurnEntry = {
        id: `turn-${Date.now()}`,
        atMs: Date.now() - (snapshot.usage.startedAt ?? Date.now()),
        userText: text,
        actions: [{ label: "Processando pedido", status: "pending" }],
        modelText: "",
      };
      set({
        ...snapshot,
        userText: text,
        phase: "thinking",
        history: [...(snapshot.history ?? []), nextEntry],
      });
      clearTimeout(timer);
      timer = setTimeout(() => {
        const updated = (snapshot.history ?? []).map((entry) =>
          entry.id === nextEntry.id
            ? {
                ...entry,
                actions: [
                  {
                    label: "Executar comando na tela",
                    status: "ok" as const,
                    evidence: ["window_changed", "frame_diff"],
                  },
                ],
                modelText: `Feito: “${text}”.`,
              }
            : entry,
        );
        set({
          ...forPhase("acting", snapshot),
          userText: text,
          modelText: `Feito: “${text}”.`,
          history: updated,
        });
      }, 900);
    },
    answerConfirm(_id, ok) {
      go(ok ? "acting" : "listening");
    },
    dismissGuide() {
      set({ ...snapshot, guideActive: false, overlayMode: "act" });
    },
    clearHistory() {
      set({ ...snapshot, history: [] });
    },
    startDictation() {
      set({ ...snapshot, dictating: true, activeProfile: snapshot.activeProfile ?? "Chrome" });
    },
    stopDictation() {
      set({ ...snapshot, dictating: false });
    },
    runRoutine(id) {
      const label = `Rotina “${id}”`;
      set({
        ...forPhase("acting", snapshot),
        action: `Executando ${label}`,
        lastActionMs: 38,
      });
    },
    dismissDictationDraft() {
      set({ ...snapshot, dictationDraft: null });
    },
    async retryDictationDraft() {
      set({ ...snapshot, dictationDraft: null, lastActionMs: 24 });
    },
    async triggerSomPreview(_on) {
      // Visual overlay preview is driven by the desktop shell when inside Tauri.
    },
  };
}
