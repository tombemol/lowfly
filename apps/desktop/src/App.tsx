import { useCallback, useEffect, useRef, useState, type FormEvent } from "react";
import { invoke } from "@tauri-apps/api/core";
import { getCurrentWindow } from "@tauri-apps/api/window";

type View = "live" | "models" | "diagnostics" | "settings";
type ModelMode = "local" | "ollama" | "api" | "custom";
type WorkerStatus = {
  name: string;
  endpoint: string;
  state: "pronto" | "iniciando" | "offline";
  latencyMs: number | null;
  binaryExists: boolean;
  modelExists: boolean;
};
type ProviderInfo = {
  name: string;
  kind: string;
  model: string | null;
  endpoint: string | null;
  language: string | null;
  credentialName: string | null;
  credentialConfigured: boolean;
};
type DashboardState = {
  lowflyAvailable: boolean;
  configExists: boolean;
  daemonRunning: boolean;
  daemonStarting: boolean;
  sessionState: string;
  executionMode: string;
  muted: boolean;
  activeRoute: string | null;
  hudAnchor: string;
  hudStyle: string;
  locale: string;
  providers: ProviderInfo[];
  workers: WorkerStatus[];
  credentials: string[];
  history: { role: string; text: string; timestamp: string | null }[];
  notices: { level: string; text: string }[];
  runtimeDir: string;
  availableWhisperModels: string[];
  selectedWhisperModel: string | null;
  whisperBinaryExists: boolean;
  whisperModelExists: boolean;
  llamaBinaryExists: boolean;
  llamaModelExists: boolean;
  configPath: string;
};
type OllamaModel = { name: string; sizeBytes: number | null };
type DoctorCheck = { name: string; ok: boolean; detail: string; fix?: string | null };
type DoctorReport = { status?: string; checks?: DoctorCheck[]; nextSteps?: string[] };
type ActivityItem = { id: string; tone: "notice" | "error" | "user" | "assistant"; text: string };

const providerDefaults: Record<string, string> = {
  "gemini-live": "gemini-4-live",
  "openai-realtime": "gpt-realtime-2.1-mini",
  openai: "gpt-4.1-mini",
  anthropic: "claude-sonnet-4-5",
  deepseek: "deepseek-chat",
  openrouter: "openai/gpt-4.1-mini",
  "gemini-http": "gemini-2.5-flash",
  ollama: "",
  "openai-compat": "local-model",
};

const viewNames: Record<View, string> = {
  live: "Ao vivo",
  models: "Modelos e chaves",
  diagnostics: "Diagnóstico e histórico",
  settings: "Configurações",
};

function errorText(error: unknown) {
  return error instanceof Error ? error.message : String(error);
}

function displayState(state: DashboardState | null) {
  if (!state?.daemonRunning && state?.daemonStarting) {
    return { title: "Carregando Whisper + modelos locais...", pill: "Iniciando", className: "starting" };
  }
  if (!state?.daemonRunning) return { title: "Serviço desligado", pill: "Desligado", className: "offline" };
  const session = state.sessionState.toLowerCase();
  if (session === "paused") return { title: "Pausado — você está no controle", pill: "Pausado", className: "paused" };
  if (session === "listening" || session === "running") return { title: "Ouvindo em português", pill: "Ouvindo", className: "listening" };
  if (session === "ready") return { title: "Serviço iniciado", pill: "Pronto", className: "ready" };
  return { title: "Carregando Whisper + modelos locais...", pill: "Iniciando", className: "starting" };
}

function formatTimestamp(value: string | null) {
  if (!value) return "Agora há pouco";
  const date = new Date(/^\d+$/.test(value) ? Number(value) : value);
  return Number.isNaN(date.getTime())
    ? value
    : new Intl.DateTimeFormat("pt-BR", { hour: "2-digit", minute: "2-digit" }).format(date);
}

function formatSize(value: number | null) {
  if (!value) return "Tamanho não informado";
  const gib = value / 1024 ** 3;
  return gib >= 1 ? `${gib.toFixed(1)} GB` : `${(value / 1024 ** 2).toFixed(0)} MB`;
}

function Icon({ name, size = 18 }: { name: string; size?: number }) {
  const paths: Record<string, string> = {
    live: "M3 12h3l2-6 4 12 2-6h7",
    models: "M4 5h16v14H4z M8 9h8 M8 13h5",
    diagnostics: "M4 19V5 M4 19h16 M7 15l3-4 3 2 5-7",
    settings: "M12 8.5a3.5 3.5 0 1 0 0 7 3.5 3.5 0 0 0 0-7z M19.4 15a1.7 1.7 0 0 0 .34 1.87l.06.06-1.7 2.94-.08-.02a1.7 1.7 0 0 0-1.75.26l-.07.05h-3.4l-.04-.08a1.7 1.7 0 0 0-1.5-.9 1.7 1.7 0 0 0-1.5.9l-.04.08h-3.4l-.07-.05a1.7 1.7 0 0 0-1.75-.26l-.08.02-1.7-2.94.06-.06A1.7 1.7 0 0 0 3.1 15l-.08-.04v-3.4l.08-.04a1.7 1.7 0 0 0 .34-1.87l-.06-.06 1.7-2.94.08.02a1.7 1.7 0 0 0 1.75-.26l.07-.05h3.4l.04.08a1.7 1.7 0 0 0 1.5.9 1.7 1.7 0 0 0 1.5-.9l.04-.08h3.4l.07.05a1.7 1.7 0 0 0 1.75.26l.08-.02 1.7 2.94-.06.06A1.7 1.7 0 0 0 19.9 12l.08.04v3.4z",
    play: "M7 4v16l13-8z",
    pause: "M7 5h4v14H7z M15 5h4v14h-4z",
    stop: "M6 6h12v12H6z",
    mic: "M12 3a3 3 0 0 0-3 3v5a3 3 0 0 0 6 0V6a3 3 0 0 0-3-3z M19 10v1a7 7 0 0 1-14 0v-1 M12 18v3 M8 21h8",
    send: "m22 2-7 20-4-9-9-4 20-7z M22 2 11 13",
    shield: "M12 22s8-4 8-11V5l-8-3-8 3v6c0 7 8 11 8 11z M9 12l2 2 4-4",
    minimize: "M5 12h14",
    refresh: "M20 7v5h-5 M4 17v-5h5 M5.6 9A7 7 0 0 1 18 6l2 6 M4 12l2 6a7 7 0 0 0 12.4-3",
    key: "M21 2l-2 2m-7.6 7.6a5 5 0 1 1-7.1 7.1 5 5 0 0 1 7.1-7.1z M15.5 7.5l3 3L16 13l-3-3z",
    check: "m5 12 4 4L19 6",
    warning: "M12 3 2.8 19h18.4L12 3z M12 9v4 M12 16h.01",
    lock: "M5 11h14v10H5z M8 11V7a4 4 0 0 1 8 0v4",
    plus: "M12 5v14 M5 12h14",
    desktop: "M4 4h16v12H4z M9 20h6 M12 16v4",
    close: "m6 6 12 12 M18 6 6 18",
  };
  return (
    <svg aria-hidden="true" width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round">
      <path d={paths[name] ?? paths.live} />
    </svg>
  );
}

function BrandMark() {
  return <span className="brand-mark" aria-hidden="true"><i /><i /><i /></span>;
}

function App() {
  const [view, setView] = useState<View>("live");
  const [dashboard, setDashboard] = useState<DashboardState | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [prompt, setPrompt] = useState("");
  const [activity, setActivity] = useState<ActivityItem[]>([]);
  const [reply, setReply] = useState("");
  const [modelMode, setModelMode] = useState<ModelMode>("local");
  const [provider, setProvider] = useState("gemini-live");
  const [model, setModel] = useState(providerDefaults["gemini-live"]);
  const [apiKey, setApiKey] = useState("");
  const [customEndpoint, setCustomEndpoint] = useState("");
  const [keepLocalWhisper, setKeepLocalWhisper] = useState(true);
  const [whisperModel, setWhisperModel] = useState("ggml-large-v3-turbo-q5_0.bin");
  const [ttsLanguage, setTtsLanguage] = useState("pt-BR");
  const [ollamaModels, setOllamaModels] = useState<OllamaModel[]>([]);
  const [ollamaMessage, setOllamaMessage] = useState("");
  const [loadingModels, setLoadingModels] = useState(false);
  const [doctor, setDoctor] = useState<DoctorReport | null>(null);
  const [doctorBusy, setDoctorBusy] = useState(false);
  const [executionMode, setExecutionMode] = useState("standard");
  const [hudAnchor, setHudAnchor] = useState("top-right");
  const [hudStyle, setHudStyle] = useState("pill");
  const [locale, setLocale] = useState("pt-BR");
  const [micEnabled, setMicEnabled] = useState(false);
  const [micLevel, setMicLevel] = useState(0);
  const mediaRef = useRef<MediaStream | null>(null);
  const audioRef = useRef<AudioContext | null>(null);
  const animationRef = useRef<number | null>(null);

  const refresh = useCallback(async () => {
    try {
      const next = await invoke<DashboardState>("get_dashboard_state");
      setDashboard(next);
      setExecutionMode(next.executionMode);
      setHudAnchor(next.hudAnchor);
      setHudStyle(next.hudStyle);
      setLocale(next.locale);
      if (next.selectedWhisperModel) {
        setWhisperModel(next.selectedWhisperModel);
      }
      return next;
    } catch (reason) {
      setError(errorText(reason));
      return null;
    }
  }, []);

  useEffect(() => {
    void refresh();
    const intervalMs = dashboard?.daemonStarting ? 1500 : 4000;
    const timer = window.setInterval(() => void refresh(), intervalMs);
    return () => window.clearInterval(timer);
  }, [refresh, dashboard?.daemonStarting]);

  useEffect(() => {
    return () => {
      if (animationRef.current !== null) window.cancelAnimationFrame(animationRef.current);
      mediaRef.current?.getTracks().forEach((track) => track.stop());
      void audioRef.current?.close();
    };
  }, []);

  useEffect(() => {
    if (modelMode === "ollama" && ollamaModels.length === 0 && !loadingModels) void loadOllamaModels();
  }, [modelMode]);

  function addActivity(tone: ActivityItem["tone"], text: string) {
    setActivity((items) => [...items.slice(-5), { id: `${Date.now()}-${Math.random()}`, tone, text }]);
  }

  async function act(command: "start_daemon" | "stop_daemon" | "pause_session" | "resume_session" | "toggle_mute", message: string) {
    setBusy(true);
    setError(null);
    setNotice(message);
    try {
      await invoke(command);
      await refresh();
    } catch (reason) {
      setError(errorText(reason));
      setNotice(null);
    } finally {
      setBusy(false);
    }
  }

  async function submitCommand(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    const text = prompt.trim();
    if (!text || busy) return;
    setBusy(true);
    setError(null);
    setReply("");
    addActivity("user", text);
    setPrompt("");
    try {
      const result = await invoke<{ ok: boolean; reply: string }>("send_text_command", { prompt: text });
      setReply(result.reply);
      addActivity("assistant", result.reply || "Comando concluído.");
    } catch (reason) {
      setError(errorText(reason));
    } finally {
      setBusy(false);
      await refresh();
    }
  }

  async function toggleMicrophoneMeter() {
    if (mediaRef.current) {
      if (animationRef.current !== null) window.cancelAnimationFrame(animationRef.current);
      mediaRef.current.getTracks().forEach((track) => track.stop());
      mediaRef.current = null;
      await audioRef.current?.close();
      audioRef.current = null;
      setMicEnabled(false);
      setMicLevel(0);
      return;
    }
    let stream: MediaStream | null = null;
    try {
      stream = await navigator.mediaDevices.getUserMedia({ audio: true, video: false });
      const context = new AudioContext();
      const analyser = context.createAnalyser();
      analyser.fftSize = 256;
      context.createMediaStreamSource(stream).connect(analyser);
      const samples = new Uint8Array(analyser.fftSize);
      mediaRef.current = stream;
      audioRef.current = context;
      setMicEnabled(true);
      const sample = () => {
        analyser.getByteTimeDomainData(samples);
        const energy = samples.reduce((sum, value) => sum + Math.abs(value - 128), 0) / samples.length;
        setMicLevel(Math.min(100, Math.round(energy * 2.3)));
        animationRef.current = window.requestAnimationFrame(sample);
      };
      sample();
    } catch (reason) {
      stream?.getTracks().forEach((track) => track.stop());
      mediaRef.current?.getTracks().forEach((track) => track.stop());
      mediaRef.current = null;
      await audioRef.current?.close();
      audioRef.current = null;
      setError(`Não foi possível acessar o microfone: ${errorText(reason)}`);
      setMicEnabled(false);
    }
  }

  async function loadOllamaModels() {
    setLoadingModels(true);
    setOllamaMessage("");
    try {
      const models = await invoke<OllamaModel[]>("list_ollama_models");
      setOllamaModels(models);
      setModel((current) => models.some((item) => item.name === current) ? current : models[0]?.name ?? "");
      setOllamaMessage(models.length ? `${models.length} modelo(s) local(is) disponíveis.` : "Ollama respondeu, mas não informou modelos locais.");
    } catch (reason) {
      setOllamaModels([]);
      setOllamaMessage(errorText(reason));
    } finally {
      setLoadingModels(false);
    }
  }

  async function saveModelConfiguration(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    setBusy(true);
    setError(null);
    setNotice(null);
    try {
      if (modelMode === "local") {
        await invoke("save_local_rx580_config", { whisperModel, ttsLanguage });
        setNotice("RX 580, Whisper local e voz do Windows salvos. O serviço foi reiniciado quando necessário.");
      } else {
        const selectedProvider = modelMode === "ollama" ? "ollama" : modelMode === "custom" ? "openai-compat" : provider;
        const selectedModel = modelMode === "ollama" ? model : model;
        await invoke("save_api_provider_config", {
          provider: selectedProvider,
          model: selectedModel,
          apiKey: modelMode === "ollama" ? "" : apiKey,
          customEndpoint: modelMode === "custom" ? customEndpoint : null,
          keepLocalWhisper,
        });
        setApiKey("");
        setNotice("Provedor salvo. A chave foi enviada pelo canal protegido e nunca entra nos argumentos do processo.");
      }
      await refresh();
    } catch (reason) {
      setError(errorText(reason));
    } finally {
      setBusy(false);
    }
  }

  async function testConnection() {
    setDoctorBusy(true);
    setError(null);
    try {
      const report = await invoke<DoctorReport>("run_doctor", { probe: true });
      setDoctor(report);
      setView("diagnostics");
    } catch (reason) {
      setError(errorText(reason));
    } finally {
      setDoctorBusy(false);
    }
  }

  async function saveSafetySettings(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    setBusy(true);
    setError(null);
    setNotice(null);
    try {
      await invoke("save_ui_safety_settings", { mode: executionMode, hudAnchor, hudStyle, locale });
      setNotice("Preferências de segurança e HUD salvas.");
      await refresh();
    } catch (reason) {
      setError(errorText(reason));
    } finally {
      setBusy(false);
    }
  }

  async function runDoctor(probe: boolean) {
    setDoctorBusy(true);
    setError(null);
    try {
      setDoctor(await invoke<DoctorReport>("run_doctor", { probe }));
    } catch (reason) {
      setError(errorText(reason));
    } finally {
      setDoctorBusy(false);
    }
  }

  async function createShortcut() {
    setBusy(true);
    setError(null);
    try {
      const path = await invoke<string>("create_desktop_shortcut");
      setNotice(`Atalho LowFly criado em ${path}`);
    } catch (reason) {
      setError(errorText(reason));
    } finally {
      setBusy(false);
    }
  }

  async function cleanRecordings() {
    setBusy(true);
    setError(null);
    try {
      const removed = await invoke<number>("clean_partial_recordings");
      setNotice(removed ? `${removed} gravação(ões) parcial(is) removida(s).` : "Nenhuma gravação parcial encontrada.");
    } catch (reason) {
      setError(errorText(reason));
    } finally {
      setBusy(false);
    }
  }

  const status = displayState(dashboard);
  const activeProvider = dashboard?.providers.find((item) => item.name === dashboard.activeRoute) ?? dashboard?.providers[0];
  const activeWorker = dashboard?.workers.find((worker) => worker.state === "pronto");
  const speechProvider = dashboard?.providers.find((item) => item.kind.includes("transcribe") || item.kind.includes("whisper"));
  const voiceSummary = activeWorker?.name
    ?? speechProvider?.name
    ?? (activeProvider?.kind.includes("live") || activeProvider?.kind.includes("realtime")
      ? "Áudio direto em tempo real"
      : "Aguardando configuração");

  return (
    <div className="app-shell">
      <aside className="sidebar">
        <div className="brand-lockup">
          <BrandMark />
          <div><strong>LowFly</strong><span>DESKTOP</span></div>
        </div>
        <div className={`status-pill ${status.className}`}><span className="status-dot" />{status.pill}</div>
        <nav className="main-nav" aria-label="Navegação principal">
          {(["live", "models", "diagnostics", "settings"] as const).map((item) => (
            <button key={item} type="button" className={`nav-item ${view === item ? "active" : ""}`} aria-current={view === item ? "page" : undefined} onClick={() => setView(item)}>
              <Icon name={item} /><span>{viewNames[item]}</span>
              {item === "diagnostics" && dashboard?.notices.length ? <span className="nav-count">{dashboard.notices.length}</span> : null}
            </button>
          ))}
        </nav>
        <div className="sidebar-spacer" />
        <div className="privacy-card">
          <Icon name="shield" size={17} />
          <div><strong>Local / Privado</strong><span>Rotas e chaves ficam no dispositivo</span></div>
        </div>
        <div className="sidebar-footer"><span>LowFly Desktop</span><span>Windows</span></div>
      </aside>

      <main className="main-area">
        <header className="topbar">
          <div className="breadcrumb"><span>LowFly</span><span className="breadcrumb-separator">/</span><strong>{viewNames[view]}</strong></div>
          <div className="topbar-right">
            <span className="runtime-chip"><Icon name="lock" size={14} /> Execução local</span>
            <button className="icon-button" type="button" onClick={() => void getCurrentWindow().minimize()} aria-label="Minimizar janela"><Icon name="minimize" size={18} /></button>
          </div>
        </header>

        <div className="content-scroll">
          {view === "live" && (
            <section className="view-content live-view">
              <div className="page-heading">
                <div><h1>Ao vivo</h1><p>Controle de voz, estado do serviço e comandos de texto.</p></div>
                <button type="button" className="secondary-button" onClick={() => void refresh()} disabled={busy}><Icon name="refresh" size={16} />Atualizar estado</button>
              </div>

              <section className={`hero-panel state-${status.className}`} aria-live="polite">
                <div className="hero-copy">
                  <span className="service-state"><span className="status-dot" />{status.pill}</span>
                  <h2>{status.title}</h2>
                  <div className="route-line">
                    <span><small>Cérebro</small><strong>{activeProvider?.model ?? activeProvider?.name ?? "Rota não configurada"}</strong></span>
                    <span className="route-divider" />
                    <span><small>Voz / entrada</small><strong>{voiceSummary}</strong></span>
                  </div>
                </div>
                <div className="hero-actions">
                  {!dashboard?.daemonRunning ? (
                    <button type="button" className="primary-button" disabled={busy || dashboard?.daemonStarting || !dashboard?.lowflyAvailable} onClick={() => void act("start_daemon", "Iniciando serviço de voz e modelos...")}><Icon name="play" size={16} />{dashboard?.daemonStarting ? "Iniciando..." : "Iniciar LowFly"}</button>
                  ) : dashboard.sessionState.toLowerCase() === "paused" ? (
                    <button type="button" className="primary-button" disabled={busy} onClick={() => void act("resume_session", "Sessão retomada.")}><Icon name="play" size={16} />Retomar</button>
                  ) : (
                    <button type="button" className="primary-button" disabled={busy} onClick={() => void act("pause_session", "Sessão pausada.")}><Icon name="pause" size={16} />Pausar</button>
                  )}
                  {dashboard?.daemonRunning && <button type="button" className={`secondary-button ${dashboard.muted ? "is-muted" : ""}`} disabled={busy} onClick={() => void act("toggle_mute", dashboard.muted ? "Microfone ativado." : "Microfone silenciado.")}><Icon name="mic" size={16} />{dashboard.muted ? "Ativar mic" : "Silenciar mic"}</button>}
                  {dashboard?.daemonRunning && <button type="button" className="danger-button" disabled={busy} onClick={() => void act("stop_daemon", "Serviço encerrado.")}><Icon name="stop" size={15} />Encerrar</button>}
                  <button type="button" className="icon-button hero-minimize" onClick={() => void getCurrentWindow().minimize()} aria-label="Minimizar janela"><Icon name="minimize" size={17} /></button>
                </div>
              </section>

              <section className="panel mic-panel">
                <div className="mic-copy"><span className="panel-icon"><Icon name="mic" size={17} /></span><div><h3>Teste de microfone</h3><p>O medidor usa áudio apenas enquanto estiver ligado.</p></div></div>
                <div className="mic-meter" role="meter" aria-label="Nível de entrada do microfone" aria-valuemin={0} aria-valuemax={100} aria-valuenow={micLevel}><span style={{ width: `${micLevel}%` }} /></div>
                <button type="button" className={micEnabled ? "secondary-button is-muted" : "secondary-button"} onClick={() => void toggleMicrophoneMeter()}>{micEnabled ? "Parar teste" : "Testar microfone"}</button>
              </section>

              <div className="live-columns">
                <section className="panel command-panel">
                  <div className="panel-heading"><div><h3>Comando de texto</h3><p>O LowFly envia o texto à sessão ativa.</p></div><span className="local-label"><Icon name="lock" size={14} />Privado</span></div>
                  <form className="command-form" onSubmit={(event) => void submitCommand(event)}>
                    <label className="sr-only" htmlFor="command-input">Comando</label>
                    <textarea id="command-input" value={prompt} maxLength={2000} onChange={(event) => setPrompt(event.target.value)} placeholder="Digite um comando ou fale pelo microfone..." disabled={busy || !dashboard?.daemonRunning} />
                    <div className="composer-footer"><span>Enter para enviar · {prompt.length}/2.000</span><button className="primary-button send-button" type="submit" disabled={!prompt.trim() || busy || !dashboard?.daemonRunning}><Icon name="send" size={15} />{busy ? "Enviando..." : "Enviar"}</button></div>
                  </form>
                  {reply && <div className="command-reply"><strong>Resposta do LowFly</strong><p>{reply}</p></div>}
                  {!dashboard?.daemonRunning && <p className="helper-note">Inicie o LowFly para enviar comandos.</p>}
                </section>

                <section className="panel activity-panel">
                  <div className="panel-heading"><div><h3>Atividade recente</h3><p>Avisos do serviço e turnos recentes.</p></div><button type="button" className="text-button" onClick={() => setView("diagnostics")}>Abrir histórico</button></div>
                  <div className="activity-list">
                    {[...(dashboard?.notices ?? []).slice(-4).map((item, index) => ({ id: `notice-${index}`, tone: item.level === "erro" ? "error" as const : "notice" as const, text: item.text })), ...activity.slice(-4).reverse()].map((item) => (
                      <div className={`activity-item tone-${item.tone}`} key={item.id}><span className="activity-mark"><Icon name={item.tone === "error" ? "warning" : item.tone === "user" ? "send" : "check"} size={14} /></span><p>{item.text}</p></div>
                    ))}
                    {!dashboard?.notices.length && !activity.length && <div className="empty-state"><strong>Nenhum aviso recente</strong><span>Novos avisos e respostas aparecerão aqui.</span></div>}
                  </div>
                </section>
              </div>
            </section>
          )}

          {view === "models" && (
            <section className="view-content">
              <div className="page-heading"><div><h1>Modelos e chaves</h1><p>Escolha uma rota local, conecte um provedor ou configure um endpoint.</p></div><span className="config-file">{dashboard?.configExists ? "Configuração carregada" : "Configuração ainda não criada"}</span></div>
              <div className="segmented-control" role="tablist" aria-label="Tipo de configuração">
                {(["local", "ollama", "api", "custom"] as const).map((mode) => <button type="button" role="tab" aria-selected={modelMode === mode} className={modelMode === mode ? "selected" : ""} key={mode} onClick={() => setModelMode(mode)}>{mode === "local" ? "RX 580 Local + Whisper" : mode === "ollama" ? "Ollama Local" : mode === "api" ? "Chave de API" : "Endpoint personalizado"}</button>)}
              </div>

              <div className="model-layout">
                <section className="panel model-form-panel">
                  {modelMode === "local" ? (
                    <form onSubmit={(event) => void saveModelConfiguration(event)}>
                      <div className="panel-heading"><div><h3>RX 580 Local + Whisper</h3><p>llama.cpp Vulkan, transcrição local e voz do Windows.</p></div><span className="local-label"><Icon name="lock" size={14} />Local</span></div>
                      <div className="field-grid">
                        <label>Modelo Whisper<select value={whisperModel} onChange={(event) => setWhisperModel(event.target.value)}>{Array.from(new Set([...(dashboard?.availableWhisperModels ?? []), whisperModel, "ggml-large-v3-turbo-q5_0.bin", "ggml-small-q5_1.bin", "ggml-base-q5_1.bin"])).filter(Boolean).map((item) => <option key={item} value={item}>{item}</option>)}</select></label>
                        <label>Idioma da voz<select value={ttsLanguage} onChange={(event) => setTtsLanguage(event.target.value)}><option value="pt-BR">Português · pt-BR</option><option value="en-US">English · en-US</option><option value="es-ES">Español · es-ES</option></select></label>
                      </div>
                      <div className="worker-list">{dashboard?.workers.filter((worker) => worker.name !== "Ollama").map((worker) => <WorkerCard key={worker.name} worker={worker} />)}</div>
                      <p className="helper-note">Pasta de execução: <code>{dashboard?.runtimeDir ?? "E:\\lowfly-runtime"}</code></p>
                      <div className="form-actions"><button type="submit" className="primary-button" disabled={busy}>{busy ? "Salvando..." : "Salvar e ativar"}</button></div>
                    </form>
                  ) : (
                    <form onSubmit={(event) => void saveModelConfiguration(event)}>
                      <div className="panel-heading"><div><h3>{modelMode === "ollama" ? "Ollama Local" : modelMode === "custom" ? "Endpoint personalizado" : "Provedor de API"}</h3><p>Chaves ficam no armazenamento de credenciais do LowFly.</p></div><span className="local-label"><Icon name="key" size={14} />Chave protegida</span></div>
                      {modelMode === "api" && <label className="field-label">Provedor<select value={provider} onChange={(event) => { setProvider(event.target.value); setModel(providerDefaults[event.target.value] ?? ""); }}><option value="gemini-live">Gemini Live</option><option value="openai-realtime">OpenAI Realtime</option><option value="openai">OpenAI</option><option value="anthropic">Claude · Anthropic</option><option value="deepseek">DeepSeek</option><option value="openrouter">OpenRouter</option><option value="gemini-http">Gemini HTTP</option></select></label>}
                      {modelMode === "custom" && <label className="field-label">Endpoint compatível<input value={customEndpoint} onChange={(event) => setCustomEndpoint(event.target.value)} placeholder="https://api.exemplo.com/v1" required /></label>}
                      {modelMode === "ollama" ? <label className="field-label">Modelo instalado<select value={model} onChange={(event) => setModel(event.target.value)} disabled={loadingModels || !ollamaModels.length}><option value="">{loadingModels ? "Buscando modelos..." : "Selecione um modelo local"}</option>{ollamaModels.map((item) => <option key={item.name} value={item.name}>{item.name} · {formatSize(item.sizeBytes)}</option>)}</select></label> : <label className="field-label">Modelo<input value={model} onChange={(event) => setModel(event.target.value)} placeholder="Identificador do modelo" required /></label>}
                      {modelMode !== "ollama" && <label className="field-label">Chave de API<input type="password" value={apiKey} onChange={(event) => setApiKey(event.target.value)} autoComplete="new-password" placeholder="Cole a chave aqui; ela não será exibida novamente" /></label>}
                      {modelMode === "ollama" && <p className={`inline-status ${ollamaMessage && ollamaModels.length === 0 ? "status-error" : ""}`}>{ollamaMessage || "Modelos :cloud são omitidos para manter a execução local."}<button type="button" className="text-button" onClick={() => void loadOllamaModels()} disabled={loadingModels}><Icon name="refresh" size={14} />Atualizar</button></p>}
                      {modelMode !== "ollama" && <div className="credential-note"><span className="credential-symbol"><Icon name="key" size={16} /></span><div><strong>{dashboard?.providers.some((item) => item.credentialConfigured) ? "Chave configurada em env" : "Nenhuma chave identificada"}</strong><span>O conteúdo salvo nunca é carregado neste formulário.</span></div></div>}
                      <label className="check-row"><input type="checkbox" checked={keepLocalWhisper} onChange={(event) => setKeepLocalWhisper(event.target.checked)} /><span><strong>Manter Whisper local e voz WinRT pt-BR</strong><small>Usa o modelo de fala local e vozes Maria ou Daniel do Windows.</small></span></label>
                      <div className="form-actions"><button type="button" className="secondary-button" onClick={() => void testConnection()} disabled={doctorBusy}>{doctorBusy ? "Testando..." : "Testar conexão"}</button><button type="submit" className="primary-button" disabled={busy || (modelMode === "ollama" && !model)}>{busy ? "Salvando..." : "Salvar e ativar"}</button></div>
                    </form>
                  )}
                </section>

                <aside className="panel route-summary">
                  <h3>Rotas configuradas</h3><p>Endpoints e nomes de modelos não incluem valores de credenciais.</p>
                  {dashboard?.providers.length ? <div className="provider-list">{dashboard.providers.map((item) => <article className="provider-row" key={item.name}><span className="provider-state" data-ready={item.credentialConfigured || !item.credentialName} /><div><strong>{item.name}</strong><span>{item.kind}{item.model ? ` · ${item.model}` : ""}</span>{item.endpoint && <code>{item.endpoint}</code>}</div>{item.credentialName && <small>{item.credentialConfigured ? "Chave configurada" : "Chave ausente"}</small>}</article>)}</div> : <div className="empty-state"><strong>Nenhuma rota ainda</strong><span>Escolha uma opção para criar a primeira configuração.</span></div>}
                  <div className="credential-list"><strong>Chaves salvas</strong>{dashboard?.credentials.length ? dashboard.credentials.map((name) => <span className="credential-chip" key={name}>{name}</span>) : <span className="helper-note">Nenhum nome de chave encontrado.</span>}</div>
                </aside>
              </div>
            </section>
          )}

          {view === "diagnostics" && (
            <section className="view-content">
              <div className="page-heading"><div><h1>Diagnóstico e histórico</h1><p>Verificações do LowFly, serviços locais e atividade recente.</p></div><div className="heading-actions"><button type="button" className="secondary-button" disabled={doctorBusy} onClick={() => void runDoctor(false)}>{doctorBusy ? "Verificando..." : "Executar doctor"}</button><button type="button" className="primary-button" disabled={doctorBusy} onClick={() => void runDoctor(true)}>{doctorBusy ? "Testando..." : "Doctor com probe"}</button></div></div>
              <section className="panel diagnostics-panel"><div className="panel-heading"><div><h3>Verificações do sistema</h3><p>{doctor?.status === "ok" ? "Todas as verificações informadas foram concluídas." : "O probe consulta rotas configuradas e serviços locais."}</p></div><span className={`result-pill ${doctor?.status === "ok" ? "success" : doctor ? "warning" : "neutral"}`}>{doctor?.status === "ok" ? "Sem problemas" : doctor ? "Revisar itens" : "Aguardando execução"}</span></div>
                {doctor?.checks?.length ? <div className="table-wrap"><table><thead><tr><th>Verificação</th><th>Estado</th><th>Detalhe</th></tr></thead><tbody>{doctor.checks.map((check, index) => <tr key={`${check.name}-${index}`}><td>{check.name}</td><td><span className={`check-result ${check.ok ? "passed" : "failed"}`}>{check.ok ? "Pronto" : "Atenção"}</span></td><td>{check.detail}{check.fix && <small className="fix-copy">Sugestão: {check.fix}</small>}</td></tr>)}</tbody></table></div> : <div className="empty-state empty-large"><strong>Execute o diagnóstico</strong><span>Os resultados completos aparecerão em uma tabela aqui.</span></div>}
              </section>
              <div className="diagnostic-columns">
                <section className="panel"><div className="panel-heading"><div><h3>Serviços locais</h3><p>Saúde, latência e arquivos instalados.</p></div></div><div className="worker-list">{dashboard?.workers.map((worker) => <WorkerCard key={worker.name} worker={worker} />)}</div><div className="binary-summary"><span>Whisper binário/modelo <strong>{dashboard?.whisperBinaryExists ? "Encontrado" : "Ausente"} / {dashboard?.whisperModelExists ? "Encontrado" : "Ausente"}</strong></span><span>llama.cpp binário/modelo <strong>{dashboard?.llamaBinaryExists ? "Encontrado" : "Ausente"} / {dashboard?.llamaModelExists ? "Encontrado" : "Ausente"}</strong></span></div></section>
                <section className="panel log-panel"><div className="panel-heading"><div><h3>Avisos e erros recentes</h3><p>Trechos mais recentes do log do daemon.</p></div></div><div className="log-list">{dashboard?.notices.length ? dashboard.notices.map((item, index) => <article className={`log-entry ${item.level === "erro" ? "log-error" : "log-warning"}`} key={`${item.level}-${index}`}><span>{item.level === "erro" ? "Erro" : "Aviso"}</span><code>{item.text}</code></article>) : <div className="empty-state"><strong>Sem avisos no log</strong><span>O daemon ainda não registrou avisos ou erros.</span></div>}</div></section>
              </div>
              <section className="panel history-panel"><div className="panel-heading"><div><h3>Turnos recentes</h3><p>Histórico salvo localmente em telemetry.</p></div><span className="local-label"><Icon name="lock" size={14} />Somente neste dispositivo</span></div>{dashboard?.history.length ? <div className="history-list">{dashboard.history.map((turn, index) => <article className="history-row" key={`${turn.timestamp}-${index}`}><span className={`history-role role-${turn.role.toLowerCase()}`}>{turn.role === "assistant" ? "LowFly" : turn.role === "user" ? "Você" : turn.role}</span><p>{turn.text}</p><time>{formatTimestamp(turn.timestamp)}</time></article>)}</div> : <div className="empty-state"><strong>Histórico vazio</strong><span>Turnos recentes serão exibidos quando existirem arquivos de telemetria.</span></div>}</section>
            </section>
          )}

          {view === "settings" && (
            <section className="view-content settings-view">
              <div className="page-heading"><div><h1>Configurações</h1><p>Modo de execução, aparência do HUD e atalhos do Windows.</p></div></div>
              <form className="panel settings-panel" onSubmit={(event) => void saveSafetySettings(event)}>
                <div className="panel-heading"><div><h3>Segurança e execução</h3><p>O modo é aplicado à configuração LowFly e ao serviço ativo.</p></div><span className="local-label"><Icon name="shield" size={14} />Controle local</span></div>
                <div className="settings-grid">
                  <label>Modo de execução<select value={executionMode} onChange={(event) => setExecutionMode(event.target.value)}><option value="standard">Padrão</option><option value="step_confirm">Confirmar passo</option><option value="dry_run">Simulação dry-run</option><option value="guide">Somente guia</option></select></label>
                  <label>Posição do HUD<select value={hudAnchor} onChange={(event) => setHudAnchor(event.target.value)}><option value="top-left">Superior esquerda</option><option value="top-right">Superior direita</option><option value="middle-left">Centro esquerda</option><option value="middle-right">Centro direita</option><option value="bottom-left">Inferior esquerda</option><option value="bottom-right">Inferior direita</option></select></label>
                  <label>Estilo do HUD<select value={hudStyle} onChange={(event) => setHudStyle(event.target.value)}><option value="pill">Pílula</option><option value="companion">Companheiro</option><option value="tray-only">Somente bandeja</option></select></label>
                  <label>Idioma<select value={locale} onChange={(event) => setLocale(event.target.value)}><option value="pt-BR">Português · Brasil</option><option value="en-US">English · United States</option><option value="es-ES">Español · España</option></select></label>
                </div>
                <div className="form-actions"><span className="helper-note">O serviço será reiniciado se estiver ativo.</span><button type="submit" className="primary-button" disabled={busy}>{busy ? "Salvando..." : "Salvar preferências"}</button></div>
              </form>
              <div className="settings-grid-panels">
                <section className="panel shortcut-panel"><div className="setting-icon"><Icon name="desktop" size={18} /></div><div><h3>Atalho no Desktop</h3><p>Cria LowFly.lnk apontando para este aplicativo.</p><button type="button" className="secondary-button" onClick={() => void createShortcut()} disabled={busy}>Criar atalho</button></div></section>
                <section className="panel cleanup-panel"><div className="setting-icon"><Icon name="shield" size={18} /></div><div><h3>Gravações parciais</h3><p>Remove arquivos temporários órfãos da pasta de gravações.</p><button type="button" className="secondary-button" onClick={() => void cleanRecordings()} disabled={busy}>Limpar arquivos parciais</button></div></section>
              </div>
              <section className="panel config-location"><div><h3>Arquivo ativo</h3><code>{dashboard?.configPath ?? "~/.config/lowfly/lowfly.toml"}</code></div><span className={dashboard?.configExists ? "result-pill success" : "result-pill warning"}>{dashboard?.configExists ? "Encontrado" : "Será criado ao salvar"}</span></section>
            </section>
          )}

          {notice && <div className="toast toast-success" role="status"><Icon name="check" size={16} /><span>{notice}</span><button type="button" onClick={() => setNotice(null)} aria-label="Fechar aviso"><Icon name="close" size={15} /></button></div>}
          {error && <div className="toast toast-error" role="alert"><Icon name="warning" size={16} /><span>{error}</span><button type="button" onClick={() => setError(null)} aria-label="Fechar erro"><Icon name="close" size={15} /></button></div>}
        </div>
      </main>
    </div>
  );
}

function WorkerCard({ worker }: { worker: WorkerStatus }) {
  const label = worker.state === "pronto" ? "Pronto" : worker.state === "iniciando" ? "Iniciando" : "Offline";
  return <article className="worker-card"><span className={`worker-status ${worker.state}`}><i />{label}</span><div className="worker-details"><strong>{worker.name}</strong><code>{worker.endpoint.replace("http://", "")}</code></div><span className="worker-latency">{worker.latencyMs === null ? "—" : `${worker.latencyMs} ms`}</span></article>;
}

export default App;
