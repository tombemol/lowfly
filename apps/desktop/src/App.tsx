import { useCallback, useEffect, useState, type FormEvent } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

type EngineInfo = {
  status: "starting" | "ready" | "error";
  provider: string;
  mode: string;
  message: string;
};

type AppSnapshot = { engine: EngineInfo; activeTaskId: number | null };
type TaskStatus = "running" | "completed" | "stopped" | "error" | "interrupted";
type HistoryTask = {
  id: number;
  startedAt: string;
  status: TaskStatus;
  durationMs: number | null;
  provider: string;
  mode: string;
};
type TaskEvent = {
  taskId: number;
  status: string;
  message: string | null;
  durationMs: number | null;
};
type ProviderChoice = "demo" | "ollama" | "codex";
type OllamaModel = { name: string; sizeBytes: number | null };
type OllamaMessage = { role: "user" | "assistant"; content: string };
type ProviderStatus = "idle" | "loading" | "ready" | "unavailable";
type CodexCliStatus = { available: boolean; authenticated: boolean; version: string | null; message: string };
type FeedItem = { id: string; tone: "user" | "system" | "assistant" | "success" | "warning"; text: string };

const initialEngine: EngineInfo = {
  status: "starting",
  provider: "Demo local",
  mode: "dry-run",
  message: "Conectando ao motor local",
};

const plannedSteps = [
  { index: "01", title: "Mover para a área de trabalho", detail: "Ponto central da tela de teste", icon: "move" },
  { index: "02", title: "Simular um clique", detail: "Nenhum evento real será enviado", icon: "click" },
  { index: "03", title: "Digitar texto de exemplo", detail: "Fica no plano, sem tocar em aplicativos", icon: "type" },
];

function Icon({ name, size = 18 }: { name: string; size?: number }) {
  const paths: Record<string, string> = {
    overview: "M3 3h7v7H3z M14 3h7v5h-7z M14 12h7v9h-7z M3 14h7v7H3z",
    history: "M3 12a9 9 0 1 0 3-6.7L3 8 M3 3v5h5 M12 7v5l3 2",
    shield: "M12 22s8-4 8-11V5l-8-3-8 3v6c0 7 8 11 8 11z M9 12l2 2 4-4",
    spark: "m12 3 1.9 5.8L20 11l-6.1 2.2L12 19l-1.9-5.8L4 11l6.1-2.2L12 3z M19 14l1.1 2.9L23 18l-2.9 1.1L19 22l-1.1-2.9L15 18l2.9-1.1L19 14z",
    arrow: "M5 12h14 M13 6l6 6-6 6",
    stop: "M7 7h10v10H7z",
    chevron: "m9 18 6-6-6-6",
    send: "m22 2-7 20-4-9-9-4 20-7z M22 2 11 13",
    clock: "M12 8v4l2.5 2.5 M22 12a10 10 0 1 1-20 0 10 10 0 0 1 20 0z",
    eye: "M2 12s3.6-7 10-7 10 7 10 7-3.6 7-10 7S2 12 2 12z M12 9a3 3 0 1 0 0 6 3 3 0 0 0 0-6z",
    mic: "M12 2a3 3 0 0 0-3 3v7a3 3 0 0 0 6 0V5a3 3 0 0 0-3-3z M19 10v2a7 7 0 0 1-14 0v-2 M12 19v3 M8 22h8",
    check: "m5 12 4 4L19 6",
    lock: "M5 11h14v10H5z M8 11V7a4 4 0 0 1 8 0v4",
  };
  return (
    <svg aria-hidden="true" width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round">
      <path d={paths[name] ?? paths.spark} />
    </svg>
  );
}

function BrandMark() {
  return (
    <div className="brand-mark" aria-hidden="true">
      <span />
      <span />
      <span />
    </div>
  );
}

function statusLabel(status: TaskStatus) {
  switch (status) {
    case "completed": return "Concluída";
    case "stopped": return "Interrompida";
    case "error": return "Falhou";
    case "interrupted": return "Interrompida";
    default: return "Em andamento";
  }
}

function formatDuration(value: number | null) {
  if (value === null) return "—";
  return value < 1000 ? `${value} ms` : `${(value / 1000).toFixed(1)} s`;
}

function formatDate(value: string) {
  const parsed = new Date(value);
  if (Number.isNaN(parsed.getTime())) return "Agora há pouco";
  return new Intl.DateTimeFormat("pt-BR", { hour: "2-digit", minute: "2-digit" }).format(parsed);
}

export default function App() {
  const [engine, setEngine] = useState(initialEngine);
  const [history, setHistory] = useState<HistoryTask[]>([]);
  const [request, setRequest] = useState("");
  const [providerChoice, setProviderChoice] = useState<ProviderChoice>("demo");
  const [ollamaModels, setOllamaModels] = useState<OllamaModel[]>([]);
  const [ollamaModel, setOllamaModel] = useState("");
  const [ollamaContext, setOllamaContext] = useState<OllamaMessage[]>([]);
  const [ollamaStatus, setOllamaStatus] = useState<ProviderStatus>("idle");
  const [ollamaMessage, setOllamaMessage] = useState("");
  const [ollamaConsent, setOllamaConsent] = useState(false);
  const [codexStatus, setCodexStatus] = useState<ProviderStatus>("idle");
  const [codexMessage, setCodexMessage] = useState("");
  const [codexVersion, setCodexVersion] = useState("");
  const [taskStatus, setTaskStatus] = useState<TaskStatus | null>(null);
  const [activeTaskId, setActiveTaskId] = useState<number | null>(null);
  const [feed, setFeed] = useState<FeedItem[]>([]);
  const [view, setView] = useState<"overview" | "history">("overview");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const refreshOllamaModels = useCallback(async () => {
    setOllamaStatus("loading");
    setOllamaMessage("");
    setOllamaConsent(false);
    setOllamaContext([]);
    try {
      const models = await invoke<OllamaModel[]>("list_ollama_models");
      setOllamaModels(models);
      setOllamaModel((current) => models.some((model) => model.name === current) ? current : models[0]?.name ?? "");
      setOllamaStatus("ready");
      setOllamaMessage(models.length ? `${models.length} modelo(s) reportado(s) com pesos locais.` : "Nenhum modelo verificável com pesos locais. Modelos remotos ou sem tamanho local são omitidos.");
    } catch (reason) {
      setOllamaModels([]);
      setOllamaModel("");
      setOllamaStatus("unavailable");
      setOllamaMessage(String(reason));
    }
  }, []);

  const refreshCodexStatus = useCallback(async () => {
    setCodexStatus("loading");
    setCodexMessage("");
    setCodexVersion("");
    try {
      const status = await invoke<CodexCliStatus>("codex_cli_status");
      setCodexVersion(status.version ?? "");
      setCodexStatus(status.available && status.authenticated ? "ready" : "unavailable");
      setCodexMessage(status.message);
    } catch (reason) {
      setCodexStatus("unavailable");
      setCodexMessage(String(reason));
    }
  }, []);

  useEffect(() => {
    if (providerChoice === "ollama" && ollamaStatus === "idle") void refreshOllamaModels();
  }, [providerChoice, ollamaStatus, refreshOllamaModels]);

  useEffect(() => {
    if (providerChoice === "codex" && codexStatus === "idle") void refreshCodexStatus();
  }, [providerChoice, codexStatus, refreshCodexStatus]);

  const refresh = useCallback(async () => {
    try {
      const snapshot = await invoke<AppSnapshot>("app_snapshot");
      setEngine(snapshot.engine);
      setActiveTaskId(snapshot.activeTaskId);
      if (snapshot.activeTaskId !== null) setTaskStatus("running");
      const items = await invoke<HistoryTask[]>("list_history");
      setHistory(items);
    } catch (reason) {
      setEngine({ ...initialEngine, status: "error", message: String(reason) });
    }
  }, []);

  useEffect(() => {
    let disposed = false;
    const unlisteners: UnlistenFn[] = [];
    const attach = async () => {
      try {
        const onEngine = await listen<EngineInfo>("engine-status", (event) => setEngine(event.payload));
        if (disposed) onEngine(); else unlisteners.push(onEngine);
        const onOutput = await listen<TaskEvent>("task-output", (event) => {
          const item = event.payload;
          const message = item.message;
          if (!message) return;
          if (item.status === "error") {
            setError(message);
            return;
          }
          if (item.status === "assistant") {
            setOllamaContext((current) => {
              const last = current.at(-1);
              if (last?.role === "assistant") {
                return [...current.slice(0, -1), { ...last, content: `${last.content}${message}`.slice(0, 5_000) }];
              }
              return [...current, { role: "assistant", content: message.slice(0, 5_000) }];
            });
            setFeed((current) => {
              const id = `reply-${item.taskId}`;
              const existing = current.find((entry) => entry.id === id);
              if (existing) {
                return current.map((entry) => entry.id === id
                  ? { ...entry, text: `${entry.text}${message}`.slice(0, 16_000) }
                  : entry);
              }
              return [...current.slice(-7), { id, tone: "assistant", text: message.slice(0, 16_000) }];
            });
            return;
          }
          setFeed((current) => [...current.slice(-7), {
            id: `${item.taskId}-${Date.now()}`,
            tone: item.status === "assistant" ? "assistant" : "system",
            text: message,
          }]);
        });
        if (disposed) onOutput(); else unlisteners.push(onOutput);
        const onFinished = await listen<TaskEvent>("task-finished", (event) => {
          const item = event.payload;
          setTaskStatus(item.status as TaskStatus);
          setActiveTaskId(null);
          setBusy(false);
          if (item.status === "completed") {
            setFeed((current) => [...current.slice(-7), {
              id: `done-${item.taskId}`,
              tone: "success",
              text: providerChoice === "ollama" ? "Resposta recebida do Ollama. A conversa não foi salva." : "Simulação concluída. Nenhuma entrada foi enviada.",
            }]);
          } else if (item.status === "stopped") {
            setOllamaContext(discardPendingOllamaTurn);
            setFeed((current) => [...current.slice(-7), { id: `stop-${item.taskId}`, tone: "warning", text: providerChoice === "ollama" ? "Geração Ollama interrompida pelo TENET." : "Tarefa interrompida pelo TENET." }]);
          } else if (item.message) {
            setOllamaContext(discardPendingOllamaTurn);
            setError(item.message);
          }
          void refresh();
        });
        if (disposed) onFinished(); else unlisteners.push(onFinished);
        const onHistory = await listen("history-updated", () => void refresh());
        if (disposed) onHistory(); else unlisteners.push(onHistory);
      } catch {
        // The host status below gives a useful error when opened outside Tauri.
      }
      if (!disposed) void refresh();
    };
    void attach();
    return () => {
      disposed = true;
      unlisteners.forEach((unlisten) => unlisten());
    };
  }, [providerChoice, refresh]);

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (!request.trim() || busy) return;
    if (providerChoice === "codex") {
      setError("O chat Codex está bloqueado até o CLI oferecer isolamento de ferramentas verificável.");
      return;
    }
    const submittedText = request.trim();
    const chatMessages = providerChoice === "ollama" ? buildOllamaContext(ollamaContext, submittedText) : [];
    setBusy(true);
    setError(null);
    setTaskStatus("running");
    setFeed((current) => [...current.slice(-7), { id: `user-${Date.now()}`, tone: "user", text: submittedText }]);
    if (providerChoice === "ollama") {
      setOllamaContext([...chatMessages, { role: "assistant", content: "" }]);
    }
    setFeed((current) => [...current.slice(-7), {
      id: `plan-${Date.now()}`,
      tone: "system",
      text: providerChoice === "ollama" ? `Enviando somente texto a ${ollamaModel} via servidor Ollama…` : "Pedido enviado ao motor local. Preparando roteiro Demo…",
    }]);
    try {
      const id = providerChoice === "ollama"
        ? await invoke<number>("start_ollama_chat", { model: ollamaModel, messages: chatMessages, consent: ollamaConsent })
        : await invoke<number>("start_demo_task", { prompt: submittedText });
      setActiveTaskId(id);
      setRequest("");
      void refresh();
    } catch (reason) {
      setBusy(false);
      setTaskStatus("error");
      if (providerChoice === "ollama") setOllamaContext(discardPendingOllamaTurn);
      setError(String(reason));
    }
  }

  async function stop() {
    try {
      await invoke<boolean>("stop_task");
    } catch (reason) {
      setError(String(reason));
    }
  }

  const engineReady = engine.status === "ready";
  const canSubmit = providerChoice === "demo"
    ? engineReady
    : providerChoice === "ollama"
      ? ollamaStatus === "ready" && ollamaModels.length > 0 && Boolean(ollamaModel) && ollamaConsent
      : false;
  const selectedModelSize = ollamaModels.find((model) => model.name === ollamaModel)?.sizeBytes ?? null;
  const statusText = providerChoice === "codex"
    ? codexStatus === "loading" ? "Verificando Codex" : "Diagnóstico do Codex"
    : taskStatus === "running"
      ? providerChoice === "ollama" ? "Conversando com Ollama" : "Executando simulação"
      : taskStatus === "completed"
        ? providerChoice === "ollama" ? "Resposta recebida" : "Tarefa concluída"
        : taskStatus === "stopped" ? "Interrompido" : taskStatus === "error" ? "Ação necessária" : "Pronto para ajudar";

  return (
    <div className="app-shell">
      <aside className="sidebar">
        <div className="brand-lockup">
          <BrandMark />
          <div><strong>TENET</strong><span>DESKTOP</span></div>
        </div>
        <div className="workspace-label">ESPAÇO PESSOAL</div>
        <nav className="main-nav" aria-label="Navegação principal">
          <button className={`nav-item ${view === "overview" ? "active" : ""}`} onClick={() => setView("overview")}>
            <Icon name="overview" /><span>Visão geral</span><Icon name="chevron" size={15} />
          </button>
          <button className={`nav-item ${view === "history" ? "active" : ""}`} onClick={() => setView("history")}>
            <Icon name="history" /><span>Atividade</span><span className="nav-count">{history.length}</span>
          </button>
        </nav>
        <div className="sidebar-spacer" />
        <div className="privacy-card">
          <div className="privacy-icon"><Icon name="shield" size={16} /></div>
          <div><strong>Privacidade ativa</strong><span>Tela e microfone desligados</span></div>
          <span className="privacy-dot" />
        </div>
        <div className="profile-row">
          <div className="profile-avatar">T</div>
          <div className="profile-copy"><strong>Seu espaço</strong><span>Somente neste dispositivo</span></div>
          <span className="profile-menu" aria-hidden="true">···</span>
        </div>
      </aside>

      <main className="main-area">
        <header className="topbar">
          <div className="breadcrumb"><span>Workspace</span><Icon name="chevron" size={13} /><strong>{view === "overview" ? "Visão geral" : "Atividade"}</strong></div>
          <div className="topbar-right">
            <div className="mode-chip"><span className="mode-indicator" />{providerChoice === "demo" ? "MODO DEMO" : providerChoice === "ollama" ? "CHAT LOCAL" : "DIAGNÓSTICO"}<span className="chip-divider" />{providerChoice === "demo" ? "DRY-RUN" : providerChoice === "ollama" ? "OLLAMA" : "CODEX CLI"}</div>
            <button className="avatar-small" aria-label="Perfil local">T</button>
          </div>
        </header>

        <div className="content-scroll">
          {view === "overview" ? (
            <>
              <section className="welcome-row">
                <div>
                  <div className="eyebrow"><span className="eyebrow-line" />ASSISTENTE PESSOAL</div>
                  <h1>{statusText}<span className="title-period">.</span></h1>
                  <p className="welcome-copy">Uma nova forma de trabalhar com seus aplicativos, com você no controle.</p>
                </div>
                <div className={`engine-pill ${engineReady ? "is-ready" : engine.status === "error" ? "is-error" : ""}`}>
                  <span className="engine-pulse" />
                  <div><strong>{engineReady ? "Motor conectado" : engine.status === "error" ? "Motor indisponível" : "Conectando motor"}</strong><span>{engine.message}</span></div>
                </div>
              </section>

              <section className="hero-grid">
                <div className="hero-card">
                  <div className="hero-glow" />
                  <div className="hero-topline"><span className="live-dot" /> TENET ESTÁ PRONTO</div>
                  <div className="orb-stage" aria-hidden="true">
                    <div className="orb-orbit orbit-one" /><div className="orb-orbit orbit-two" />
                    <div className="orb-core"><span /><i /><b /></div>
                    <div className="orb-cross cross-horizontal" /><div className="orb-cross cross-vertical" />
                  </div>
                  <div className="hero-caption"><span>INTELIGÊNCIA EM ESTADO DE PRONTIDÃO</span><strong>Seu próximo passo começa aqui.</strong></div>
                  <div className="hero-corner hero-corner-a" /><div className="hero-corner hero-corner-b" />
                </div>

                <div className="compose-card">
                  <div className="card-heading">
                    <div><span className="section-kicker">01 / INICIAR</span><h2>O que vamos fazer?</h2></div>
                    <span className="local-tag"><Icon name="lock" size={13} />{providerChoice === "demo" ? "LOCAL" : providerChoice === "ollama" ? "TEXTO VIA OLLAMA" : "CODEX · DIAGNÓSTICO"}</span>
                  </div>
                  <p className="compose-description">{providerChoice === "demo" ? "Descreva uma tarefa. O Demo usa um roteiro fixo para demonstrar o planejamento e a simulação." : providerChoice === "ollama" ? "Converse com um modelo que o Ollama reporta como instalado. Neste modo, o TENET não captura a tela nem executa comandos." : "Verifique a instalação e o login do Codex CLI. O chat permanece indisponível enquanto o isolamento de ferramentas não puder ser comprovado."}</p>
                  <div className="provider-controls">
                    <label>PROVEDOR
                      <select value={providerChoice} onChange={(event) => {
                        const selected = event.target.value as ProviderChoice;
                        setProviderChoice(selected);
                        if (selected === "codex") setCodexStatus("idle");
                        setOllamaConsent(false);
                        setOllamaContext([]);
                        setError(null);
                      }} disabled={busy}>
                        <option value="demo">Demo · roteiro offline</option>
                        <option value="ollama">Ollama · servidor 127.0.0.1</option>
                        <option value="codex">Codex CLI · diagnóstico</option>
                      </select>
                    </label>
                    {providerChoice === "ollama" && <>
                      <label>MODELO INSTALADO
                        <select value={ollamaModel} onChange={(event) => {
                          setOllamaModel(event.target.value);
                          setOllamaConsent(false);
                          setOllamaContext([]);
                        }} disabled={busy || ollamaStatus !== "ready" || ollamaModels.length === 0}>
                          {ollamaModels.length === 0 && <option value="">Nenhum modelo verificável disponível</option>}
                          {ollamaModels.map((model) => <option value={model.name} key={model.name}>{model.name}{model.sizeBytes ? ` · ${formatBytes(model.sizeBytes)}` : ""}</option>)}
                        </select>
                      </label>
                      <button className="refresh-models" type="button" onClick={() => void refreshOllamaModels()} disabled={busy || ollamaStatus === "loading"} aria-label="Atualizar modelos Ollama">{ollamaStatus === "loading" ? "Consultando…" : "Atualizar"}</button>
                    </>}
                  </div>
                  {providerChoice === "ollama" && <>
                    <div className={`provider-status ${ollamaStatus === "unavailable" ? "is-error" : ""}`} role="status">{ollamaStatus === "idle" ? "Ollama ainda não foi consultado." : ollamaStatus === "loading" ? "Consultando 127.0.0.1:11434…" : ollamaMessage}</div>
                    <div className="provider-status">A lista omite modelos identificados como remotos ou sem pesos locais reportados. O TENET não verifica se o servidor encaminha pedidos à nuvem. Desative Ollama Cloud nas configurações do servidor para exigir inferência local.</div>
                    <label className="ollama-consent"><input type="checkbox" checked={ollamaConsent} onChange={(event) => setOllamaConsent(event.target.checked)} disabled={busy || ollamaStatus !== "ready" || ollamaModels.length === 0} /><span>Autorizo enviar texto e até 12 mensagens recentes ao servidor Ollama em 127.0.0.1 e entendo que ele pode encaminhar o pedido a um serviço externo se a configuração permitir.</span></label>
                  </>}
                  {providerChoice === "codex" && <>
                    <div className={`provider-status ${codexStatus === "unavailable" ? "is-error" : ""}`} role="status">{codexStatus === "idle" ? "Codex CLI ainda não foi verificado." : codexStatus === "loading" ? "Verificando instalação e login pelo Codex CLI…" : `${codexMessage}${codexVersion ? ` · ${codexVersion}` : ""}`}</div>
                    <button className="refresh-models" type="button" onClick={() => void refreshCodexStatus()} disabled={codexStatus === "loading"}>{codexStatus === "loading" ? "Verificando…" : "Verificar Codex"}</button>
                    <div className="provider-status">O TENET consulta apenas instalação e login. Nenhum prompt é enviado enquanto uma política oficial sem ferramentas não puder ser confirmada.</div>
                  </>}
                  <form onSubmit={submit} className="prompt-form">
                    <label className="sr-only" htmlFor="request">Sua solicitação</label>
                    <textarea
                      id="request"
                      value={request}
                      onChange={(event) => setRequest(event.target.value)}
                      maxLength={500}
                      placeholder={providerChoice === "demo" ? "Ex.: mostre como o TENET simularia uma tarefa…" : providerChoice === "ollama" ? "Pergunte algo ao Ollama…" : "Chat Codex indisponível até validar isolamento"}
                      disabled={!canSubmit || busy}
                    />
                    <div className="composer-footer">
                      <span>{request.length}/500 <span className="composer-separator">·</span> não é salvo no histórico</span>
                      <button className="send-button" type="submit" disabled={!canSubmit || busy || !request.trim()}>
                        <span>{busy ? "Processando" : providerChoice === "demo" ? "Simular tarefa" : providerChoice === "ollama" ? "Enviar mensagem" : "Chat indisponível"}</span><Icon name="send" size={15} />
                      </button>
                    </div>
                  </form>
                  <div className="compose-note"><Icon name="shield" size={14} /><span>{providerChoice === "demo" ? "Sem captura de tela, microfone ou comandos reais nesta demonstração." : providerChoice === "ollama" ? "Só texto segue ao Ollama. Imagens, microfone e ferramentas ficam desligados; conversas permanecem apenas na memória desta janela." : "Somente estado local de instalação/login é consultado; nenhum prompt é enviado ao Codex."}</span></div>
                </div>
              </section>

              <section className="status-grid" aria-label="Estado do assistente">
                <StatusCard icon="spark" label={providerChoice === "codex" ? "DIAGNÓSTICO" : "PROVEDOR DE IA"} value={providerChoice === "demo" ? "Freefall Demo" : providerChoice === "ollama" ? ollamaModel || "Ollama" : "Codex CLI"} meta={providerChoice === "demo" ? "Roteiro local · sem chave" : providerChoice === "ollama" ? "Texto · endpoint 127.0.0.1" : codexVersion || (codexStatus === "ready" ? "Login verificado · chat bloqueado" : "Sem envio de texto")} accent="violet" />
                <StatusCard icon="overview" label="MOTOR DE AUTOMAÇÃO" value={engineReady ? "Conectado" : engine.status === "error" ? "Desconectado" : "Iniciando"} meta="Cliente fake · sessão autenticada" accent="cyan" />
                <StatusCard icon="eye" label="CAPTURA DE TELA" value="Desativada" meta="Nenhuma imagem compartilhada" accent="muted" />
                <StatusCard icon="mic" label="MICROFONE" value="Desativado" meta="Push-to-talk será adicionado depois" accent="muted" />
              </section>

              <section className="lower-grid">
                <div className="panel plan-panel">
                  {providerChoice === "demo" ? <>
                    <div className="panel-heading"><div><span className="section-kicker">ROTEIRO FREEFALL</span><h2>O que será simulado</h2></div><span className="dry-badge">SEM EFEITOS REAIS</span></div>
                    <div className="plan-list">
                    {plannedSteps.map((step) => <div className="plan-step" key={step.index}>
                      <span className="step-index">{step.index}</span><div className="step-icon"><Icon name={step.icon} size={16} /></div>
                      <div className="step-copy"><strong>{step.title}</strong><span>{step.detail}</span></div><span className="step-state">{taskStatus === "completed" ? <Icon name="check" size={15} /> : <span />}</span>
                    </div>)}
                  </div>
                    <div className="plan-footer"><span className="plan-lock"><Icon name="lock" size={13} /> DRY-RUN PADRÃO</span><span>Etapas fixas do provedor Demo</span></div>
                  </> : <>
                    <div className="panel-heading"><div><span className="section-kicker">CHAT OLLAMA</span><h2>Conversa somente textual</h2></div><span className="dry-badge">SEM AUTOMAÇÃO</span></div>
                    <div className="local-chat-summary"><div><strong>{ollamaModel || "Nenhum modelo selecionado"}</strong><span>{selectedModelSize ? `Pesos locais reportados · ${formatBytes(selectedModelSize)}` : "O modelo precisa aparecer na lista do Ollama."}</span></div><div><Icon name="lock" size={17} /><span>images=[]<br />tools=[]</span></div></div>
                    <div className="plan-footer"><span className="plan-lock"><Icon name="shield" size={13} /> SEM CAPTURA</span><span>A resposta fica apenas nesta janela</span></div>
                  </>}
                </div>

                <div className="panel activity-panel">
                  <div className="panel-heading"><div><span className="section-kicker">SESSÃO ATUAL</span><h2>Atividade recente</h2></div><button className="text-action" onClick={() => setView("history")}>Ver tudo <Icon name="arrow" size={14} /></button></div>
                  {feed.length > 0 ? <div className="feed-list" aria-live="polite">{feed.slice(-4).map((item) => <div className={`feed-item tone-${item.tone}`} key={item.id}><span className="feed-mark">{item.tone === "assistant" ? <BrandMark /> : item.tone === "success" ? <Icon name="check" size={13} /> : <span />}</span><span>{item.tone === "user" && <strong className="feed-role">Você · </strong>}{item.text}</span></div>)}</div> : <div className="empty-feed"><div className="empty-orbit"><Icon name="clock" size={17} /></div><strong>A conversa começa com você</strong><span>Quando iniciar uma simulação, os eventos aparecem aqui.</span></div>}
                  {activeTaskId !== null && <button className="stop-button" onClick={() => void stop()}><Icon name="stop" size={16} /> PARAR TAREFA</button>}
                  {error && <div className="inline-error" role="alert">{error}<button onClick={() => setError(null)} aria-label="Fechar aviso">×</button></div>}
                </div>
              </section>

              <footer className="page-footer"><span>TENET Desktop <i /> FASE 1 · MVP OFFLINE</span><span><span className="footer-green" /> Dados permanecem neste dispositivo</span></footer>
            </>
          ) : (
            <section className="history-view">
              <div className="eyebrow"><span className="eyebrow-line" />REGISTRO LOCAL</div>
              <div className="history-heading"><div><h1>Atividade<span className="title-period">.</span></h1><p className="welcome-copy">Tarefas e chats armazenam metadados; mensagens e respostas não são salvas.</p></div><button className="return-button" onClick={() => setView("overview")}>Voltar ao painel <Icon name="arrow" size={14} /></button></div>
              <div className="panel history-table-panel">
                <div className="history-table-head"><span>SESSÃO</span><span>PROVEDOR / MODO</span><span>STATUS</span><span>DURAÇÃO</span></div>
                {history.length === 0 ? <div className="history-empty"><div className="empty-orbit"><Icon name="history" size={17} /></div><strong>Nenhuma tarefa registrada</strong><span>O histórico não guarda o texto enviado nem capturas.</span></div> : history.map((item) => <div className="history-row" key={item.id}><div className="history-session"><span className="history-icon"><Icon name="spark" size={15} /></span><div><strong>Sessão #{item.id.toString().padStart(4, "0")}</strong><span>{formatDate(item.startedAt)}</span></div></div><div className="history-provider"><strong>{item.provider}</strong><span>{item.mode.toUpperCase()}</span></div><span className={`history-status status-${item.status}`}>{statusLabel(item.status)}</span><span className="history-duration">{formatDuration(item.durationMs)}</span></div>)}
              </div>
              <div className="history-privacy"><Icon name="shield" size={16} /><span><strong>Privacidade por padrão.</strong> O banco registra horário, status, provedor, modo e duração. O texto do pedido não é salvo.</span></div>
            </section>
          )}
        </div>
      </main>
    </div>
  );
}

function StatusCard({ icon, label, value, meta, accent }: { icon: string; label: string; value: string; meta: string; accent: string }) {
  return <div className={`status-card accent-${accent}`}><div className="status-card-top"><span>{label}</span><div className="status-icon"><Icon name={icon} size={16} /></div></div><strong className="status-value">{value}</strong><span className="status-meta"><span className="tiny-status-dot" />{meta}</span></div>;
}

function buildOllamaContext(context: OllamaMessage[], prompt: string): OllamaMessage[] {
  let previous = context.filter((message) => message.content.trim()).slice(-10);
  if (previous[0]?.role === "assistant") previous = previous.slice(1);
  while (previous.at(-1)?.role === "user") previous = previous.slice(0, -1);
  while (previous.length && previous.reduce((sum, message) => sum + message.content.length, 0) + prompt.length > 11_500) {
    previous = previous.slice(2);
  }
  return [...previous, { role: "user", content: prompt }];
}

function discardPendingOllamaTurn(context: OllamaMessage[]): OllamaMessage[] {
  const last = context.at(-1);
  const previous = context.at(-2);
  if (last?.role !== "assistant" || previous?.role !== "user") return context;
  return context.slice(0, -2);
}

function formatBytes(value: number) {
  if (!Number.isFinite(value) || value <= 0) return "tamanho indisponível";
  const units = ["B", "KB", "MB", "GB", "TB"];
  let amount = value;
  let unit = 0;
  while (amount >= 1024 && unit < units.length - 1) { amount /= 1024; unit += 1; }
  return `${amount.toFixed(unit < 2 ? 0 : 1)} ${units[unit]}`;
}
