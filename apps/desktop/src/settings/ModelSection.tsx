import { useEffect, useId, useMemo, useRef, useState } from "react";
import {
  activeModel,
  CATALOG,
  defaultChatGptModel,
  isModelCompatibleWithAuth,
  type ModelInfo,
  type ProviderInfo,
} from "../providers/catalog.ts";
import { base64ToBytes, defaultNeuralVoice, NEURAL_VOICES, resolveNeuralVoice } from "../engine/cascade/tts.ts";
import { inTauri, shell } from "../shared/bridge.ts";
import { formatMs } from "../shared/format.ts";
import type { AppConfig, ProviderId } from "../shared/types.ts";
import { CheckLine, KeyField } from "./KeyField.tsx";
import { ProviderList } from "./ProviderPicker.tsx";
import {
  isReady,
  missingEar,
  modelProbeKey,
  probeModel,
  signInChatGpt,
  signOutChatGpt,
  test,
  update,
  use,
  useStore,
  withEntry,
  type ModelProbe,
} from "./store.ts";
import { Choices, ConfirmDialog, Icon, Row, Select, Status } from "./ui.tsx";

// Single shared AudioContext for voice previews (never closed/leaked per click).
let sharedPreviewContext: AudioContext | null = null;
function getPreviewAudioContext(): AudioContext {
  if (!sharedPreviewContext || sharedPreviewContext.state === "closed") {
    sharedPreviewContext = new AudioContext();
  }
  return sharedPreviewContext;
}

function ProbeBadge({ probe }: { probe: ModelProbe | undefined }) {
  if (!probe) return <span className="probe-badge probe-badge--idle">Sem ping</span>;
  if (probe.status === "testing") return <span className="probe-badge probe-badge--busy">Ping…</span>;
  if (probe.status === "ok") return <span className="probe-badge probe-badge--ok">Ping {formatMs(probe.ms)}</span>;
  if (probe.status === "fail") return <span className="probe-badge probe-badge--bad">Falhou</span>;
  return <span className="probe-badge probe-badge--idle">Sem ping</span>;
}

export function ModelSection() {
  const { config, secrets } = useStore();
  const [selected, setSelected] = useState<ProviderId>(config!.provider);
  const split = useRef<HTMLDivElement>(null);
  const hasAnySecret = Object.values(secrets ?? {}).some((secret) => secret.present);

  // Picking a provider far down the list must not leave its key field above the visible area.
  useEffect(() => {
    if (split.current && split.current.getBoundingClientRect().top < 0) split.current.scrollIntoView({ block: "start" });
  }, [selected]);

  return (
    <>
      <InUse selected={selected} onShow={setSelected} />
      <div className="split" ref={split}>
        <div>
          <h2 className="list-title">Trocar de provedor</h2>
          <ProviderList selected={selected} onSelect={setSelected} recommended={!hasAnySecret ? "gemini" : undefined} />
        </div>
        <ProviderDetail key={selected} provider={CATALOG[selected]} />
      </div>
    </>
  );
}

/** The answer to "what is it using, and does it work?" */
function InUse({ selected, onShow }: { selected: ProviderId; onShow: (id: ProviderId) => void }) {
  const state = useStore();
  const config = state.config!;
  const provider = CATALOG[config.provider];
  const ready = isReady(provider.id);
  const model = activeModel(config);
  const compatible = isModelCompatibleWithAuth(provider.id, model.id, config.openaiAuth);
  const currentCheck = state.checks[provider.id];
  const listed = currentCheck?.status === "ok" && currentCheck.models.some((listedModel) => listedModel.id === model.id);
  const probe = state.modelProbes[modelProbeKey(provider.id, model.id)];
  const healthy = ready && !!model.id && compatible && listed && !missingEar(state);

  return (
    <section className="in-use" aria-label="Em uso agora">
      <div className="in-use-copy">
        <p className="eyebrow">Em uso agora</p>
        <p className="in-use-name">
          {model.label ? <>{model.label} <span>{provider.name}</span></> : provider.name}
          <ProbeBadge probe={probe} />
        </p>
        {ready && !model.id ? (
          <Status tone="warn">Falta escolher o modelo. Escolha ou escreva o código abaixo.</Status>
        ) : ready ? (
          <InUseCheck provider={provider} beside={selected === provider.id} compatible={compatible} listed={listed} />
        ) : (
          <Status tone="warn">
            {provider.needsKey
              ? "Falta a chave. Cole a sua para o LowFly funcionar."
              : "Falta o endereço do servidor. Preencha para o LowFly funcionar."}
          </Status>
        )}
      </div>
      {selected !== provider.id && !healthy && (
        <button type="button" onClick={() => onShow(provider.id)}>Resolver</button>
      )}
    </section>
  );
}

function selectCompatibleOpenAiModel(config: AppConfig) {
  const fallback = defaultChatGptModel();
  if (config.openaiAuth === "chatgpt") {
    return update({ openaiChatgptModel: fallback });
  }
  return update({ models: withEntry(config.models, "openai", fallback) });
}

/** The full message is next to the key. Here it is only repeated when the key is out of sight. */
function InUseCheck({
  provider,
  beside,
  compatible,
  listed,
}: {
  provider: ProviderInfo;
  beside: boolean;
  compatible: boolean;
  listed: boolean;
}) {
  const state = useStore();
  const config = state.config!;
  const check = state.checks[provider.id];
  const model = activeModel(config);
  const probe = state.modelProbes[modelProbeKey(provider.id, model.id)];

  if (!compatible) {
    return (
      <div className="stack">
        <Status tone="bad">Modelo incompatível com este tipo de acesso. Troque para um modelo de chat.</Status>
        <button type="button" onClick={() => void selectCompatibleOpenAiModel(config)}>
          Trocar para {CATALOG.openai.models.find((m) => m.id === defaultChatGptModel())?.label ?? defaultChatGptModel()}
        </button>
      </div>
    );
  }
  if (check?.status === "ok" && missingEar(state)) {
    return <Status tone="warn">Falta uma chave para ele entender sua voz. Veja abaixo.</Status>;
  }
  if (probe?.status === "testing") return <Status tone="busy">Testando o modelo…</Status>;
  if (probe?.status === "ok") return <Status tone="ok">Testado agora ({formatMs(probe.ms)}): {probe.message}</Status>;
  if (probe?.status === "fail") {
    return (
      <div className="stack">
        <Status tone="bad">Teste falhou: {probe.message}</Status>
        <button type="button" onClick={() => void probeModel(provider.id)}>Testar novamente</button>
      </div>
    );
  }
  if (check?.status === "ok" && !listed) {
    return (
      <div className="stack">
        <Status tone="warn">Não listado na conta</Status>
        <button type="button" onClick={() => void probeModel(provider.id)}>Testar modelo</button>
        <span className="hint">Envia um ping curto (sem tela/áudio)</span>
      </div>
    );
  }
  if (check?.status === "ok" && listed) {
    return (
      <div className="stack">
        <Status tone="ok">Modelo compatível e listado</Status>
        <div className="action-row compact-actions">
          <button type="button" onClick={() => void probeModel(provider.id)}>Testar modelo</button>
          <span className="hint">Ping curto (sem tela/áudio)</span>
        </div>
      </div>
    );
  }
  if (check?.status === "fail" && beside) {
    return <Status tone="bad">Não está funcionando. Veja o motivo abaixo.</Status>;
  }
  return <CheckLine provider={provider} />;
}

function ProviderDetail({ provider }: { provider: ProviderInfo }) {
  const state = useStore();
  const config = state.config!;
  const { checks, chatgptAuth, signingInChatGpt } = state;
  const active = config.provider === provider.id;
  const endpointFirst = provider.id === "custom" || provider.id === "ollama";
  const forProvider = { ...config, provider: provider.id };
  const model = activeModel(forProvider);
  const ready = isReady(provider.id);
  const failed = checks[provider.id]?.status === "fail";

  // Keep the key section pinned once shown so it never jumps away mid-edit (no render-phase setState).
  const [keyPinned, setKeyPinned] = useState(!ready || failed);
  useEffect(() => {
    if (!ready || failed) setKeyPinned(true);
  }, [ready, failed]);
  const keyFirst = keyPinned || !ready || failed;

  const ear = active && missingEar(state) !== null;
  const [earPinned, setEarPinned] = useState(ear);
  useEffect(() => {
    if (ear) setEarPinned(true);
  }, [ear]);
  const earFirst = earPinned || ear;

  const key = provider.id !== "ollama" && <KeyField provider={provider} />;

  return (
    <div className="detail">
      <header className="detail-head">
        <h2>{provider.name}</h2>
        <p className="hint">
          {active
            ? "O que você muda aqui vale na hora."
            : ready
              ? "Passa a ser usado assim que o teste der certo."
              : `Por enquanto o LowFly continua no ${CATALOG[config.provider].name}.`}
        </p>
      </header>

      {endpointFirst && <Server provider={provider} />}

      {provider.id === "openai" && (
        <section className="block auth-card">
          <h3>Conta ChatGPT (Plus/Pro)</h3>
          <p className="hint">
            Usa a cota da sua assinatura ChatGPT (GPT-6.1 Terra e GPT-6 Luna) com voz neural integrada. O modo GPT Realtime ao vivo da OpenAI exige chave de API paga.
          </p>
          {config.localOnly && (
            <Status tone="warn">Modo Somente local ativo. Desative-o para entrar ou reconectar com ChatGPT.</Status>
          )}
          {chatgptAuth.state === "connected" && (
            <Status tone="ok">Conectado como {chatgptAuth.email ?? chatgptAuth.name ?? "sua conta"}</Status>
          )}
          {chatgptAuth.state === "expired" && (
            <div className="stack">
              <Status tone="bad">A sessão expirou. Entre novamente para continuar.</Status>
              <button type="button" className="primary" disabled={signingInChatGpt || config.localOnly} onClick={() => void signInChatGpt()}>
                Entrar novamente
              </button>
            </div>
          )}
          {chatgptAuth.state === "reconnect_required" && (
            <div className="stack">
              <Status tone="bad">É preciso reconectar sua conta ChatGPT.</Status>
              <button type="button" className="primary" disabled={signingInChatGpt || config.localOnly} onClick={() => void signInChatGpt()}>
                Reconectar ChatGPT
              </button>
            </div>
          )}
          {chatgptAuth.state === "temporary_failure" && (
            <Status tone="warn">O serviço de login falhou temporariamente. Tente novamente em instantes.</Status>
          )}
          {(!chatgptAuth.state || chatgptAuth.state === "disconnected") && (
            <button type="button" className="primary" disabled={signingInChatGpt || config.localOnly} onClick={() => void signInChatGpt()}>
              {signingInChatGpt ? "Abrindo acesso…" : "Entrar com ChatGPT"}
            </button>
          )}
          {chatgptAuth.signedIn && (
            <div className="field-note">
              <button type="button" onClick={() => void update({ openaiAuth: "key" })}>Trocar para chave de API</button>
              <button type="button" onClick={() => void signOutChatGpt()}>Sair</button>
            </div>
          )}
        </section>
      )}

      {keyFirst && key}
      {active && ready && !failed && earFirst && (
        <section className="block">
          <EarKey />
        </section>
      )}

      <ModelPicker provider={provider} config={forProvider} model={model} />
      {active && model.id && model.mode === "cascade" && <Transcription />}

      {!keyFirst && key}

      {!endpointFirst && (
        <details className="block">
          <summary><Icon name="chevron" size={16} />Avançado</summary>
          <Endpoint provider={provider} />
        </details>
      )}
    </div>
  );
}

/** Address and test of a provider that runs on the user's own server. */
export function Server({ provider }: { provider: ProviderInfo }) {
  const { config, checks } = useStore();
  const check = checks[provider.id];
  return (
    <section className="block">
      <Endpoint provider={provider} />
      {isReady(provider.id) && (
        <div className="field-note">
          {check ? <CheckLine provider={provider} /> : <Status tone="idle">Ainda não testado.</Status>}
          <button type="button" disabled={check?.status === "testing"} onClick={() => void test(provider.id, true)}>Testar</button>
          {check?.status === "fail" && config!.provider !== provider.id && (
            <button type="button" className="link" onClick={() => use(provider.id)}>Usar mesmo assim</button>
          )}
        </div>
      )}
    </section>
  );
}

/** The voice of the model in use. */
export function VoicePicker() {
  const config = useStore().config!;
  const provider = CATALOG[config.provider];
  const id = useId();
  const model = activeModel(config);
  if (model.mode === "cascade") return <CascadeVoicePicker config={config} />;
  if (model.mode !== "realtime" || provider.voices.length === 0) {
    return <Row label="Voz" hint="O modelo em uso não tem voz própria."><span className="value">Voz do Windows</span></Row>;
  }
  const value = config.voices[provider.id] ?? provider.defaultVoice ?? provider.voices[0]!.id;
  const known = provider.voices.some((voice) => voice.id === value);
  return (
    <Row label="Voz" hint={`A voz do ${model.label}.`} htmlFor={id}>
      <Select
        id={id}
        value={value}
        options={[...(known ? [] : [{ value, label: value }]), ...provider.voices.map((v) => ({ value: v.id, label: v.label }))]}
        onChange={(voice) => void update({ voices: withEntry(config.voices, provider.id, voice) })}
      />
    </Row>
  );
}

function CascadeVoicePicker({ config }: { config: AppConfig }) {
  const id = useId();
  const [playing, setPlaying] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const sourceRef = useRef<AudioBufferSourceNode | null>(null);
  const runIdRef = useRef(0);
  const mountedRef = useRef(true);

  const voices = [
    ...NEURAL_VOICES.filter((voice) => voice.language === config.language),
    ...NEURAL_VOICES.filter((voice) => voice.language !== config.language),
  ];
  const options = [
    { value: "auto", label: "Automática (recomendada)" },
    ...voices.map((voice) => ({ value: voice.id, label: voice.label })),
    { value: "windows", label: "Voz do Windows (offline)" },
  ];

  function stopPlayback() {
    runIdRef.current++;
    if (sourceRef.current) {
      sourceRef.current.onended = null;
      try {
        sourceRef.current.stop();
      } catch {
        // Playback may already have ended.
      }
      sourceRef.current.disconnect();
      sourceRef.current = null;
    }
    window.speechSynthesis?.cancel();
    if (mountedRef.current) setPlaying(false);
  }

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      runIdRef.current++;
      if (sourceRef.current) {
        sourceRef.current.onended = null;
        try {
          sourceRef.current.stop();
        } catch {
          // Ignore already stopped source.
        }
        sourceRef.current.disconnect();
        sourceRef.current = null;
      }
      window.speechSynthesis?.cancel();
    };
  }, []);

  async function togglePreview() {
    if (playing) {
      stopPlayback();
      return;
    }
    const run = ++runIdRef.current;
    setPlaying(true);
    setError(null);
    try {
      const samples = {
        "pt-BR": "Oi! Eu sou o LowFly. Essa é a minha voz neural.",
        "en-US": "Hi! I'm LowFly. This is my neural voice.",
        "es-ES": "¡Hola! Soy LowFly. Esta es mi voz neural.",
      };
      if (config.localOnly || config.ttsVoice === "windows" || !inTauri) {
        if (!window.speechSynthesis) {
          if (run === runIdRef.current && mountedRef.current) {
            setError(
              config.localOnly
                ? "Modo Somente local ativo: nenhuma voz offline do Windows está disponível neste computador."
                : "Não foi possível testar a voz. Tente novamente.",
            );
          }
          return;
        }
        const utterance = new SpeechSynthesisUtterance(samples[config.language]);
        utterance.lang = config.language;
        if (config.localOnly) {
          const langLower = config.language.toLowerCase();
          const langPrefix = langLower.slice(0, 2);
          const localVoices = window.speechSynthesis
            .getVoices()
            .filter(
              (voice) =>
                voice.localService === true &&
                voice.lang.replace("_", "-").toLowerCase().startsWith(langPrefix),
            );
          const chosen =
            localVoices.find((voice) => voice.lang.replace("_", "-").toLowerCase() === langLower) ??
            localVoices[0];
          if (!chosen) {
            if (run === runIdRef.current && mountedRef.current) {
              setError("Modo Somente local ativo: nenhuma voz offline do Windows está disponível para este idioma.");
            }
            return;
          }
          utterance.voice = chosen;
        }
        await new Promise<void>((resolve, reject) => {
          utterance.onend = () => resolve();
          utterance.onerror = () => reject(new Error("Speech synthesis failed"));
          window.speechSynthesis.speak(utterance);
        });
        return;
      }
      const rate = `${config.ttsRate >= 0 ? "+" : ""}${Math.round(config.ttsRate)}%`;
      const result = await shell.ttsEdgeSpeak(
        samples[config.language],
        resolveNeuralVoice(config.ttsVoice, config.language),
        config.language,
        rate,
      );
      if (run !== runIdRef.current || !mountedRef.current) return;
      const audioContext = getPreviewAudioContext();
      if (audioContext.state === "suspended") await audioContext.resume();
      const bytes = base64ToBytes(result.audioBase64);
      const buffer = await audioContext.decodeAudioData(bytes.slice().buffer as ArrayBuffer);
      if (run !== runIdRef.current || !mountedRef.current) return;
      const player = audioContext.createBufferSource();
      sourceRef.current = player;
      player.buffer = buffer;
      player.connect(audioContext.destination);
      await new Promise<void>((resolve) => {
        player.onended = () => resolve();
        player.start();
      });
    } catch {
      if (run === runIdRef.current && mountedRef.current) {
        setError("Não foi possível testar a voz. Tente novamente.");
      }
    } finally {
      if (sourceRef.current) {
        sourceRef.current.onended = null;
        sourceRef.current.disconnect();
        sourceRef.current = null;
      }
      if (run === runIdRef.current && mountedRef.current) setPlaying(false);
    }
  }

  return (
    <>
      <Row
        label="Voz neural"
        hint={
          config.localOnly
            ? "Modo Somente local ativo: usa apenas voz offline do Windows (nenhum áudio é enviado para fora)."
            : "Voz neural natural via Edge (grátis, sem chave). Funciona com ChatGPT, Claude, Grok e Ollama."
        }
        htmlFor={id}
      >
        <div className="voice-row-controls">
          <Select
            id={id}
            value={config.ttsVoice || defaultNeuralVoice(config.language)}
            options={options}
            onChange={(ttsVoice) => void update({ ttsVoice })}
          />
          <button type="button" className="with-icon" onClick={() => void togglePreview()}>
            <Icon name={playing ? "stop" : "play"} size={14} />
            {playing ? "Parar" : "Testar voz"}
          </button>
        </div>
      </Row>
      {error && <Status tone="bad" live>{error}</Status>}
    </>
  );
}

function Endpoint({ provider }: { provider: ProviderInfo }) {
  const { config } = useStore();
  const id = useId();
  const stored = config!.endpoints[provider.id] ?? "";
  const [draft, setDraft] = useState(stored);
  const [problem, setProblem] = useState<string | null>(null);
  const [pendingHostChange, setPendingHostChange] = useState<{ value: string; nextHost: string } | null>(null);

  useEffect(() => {
    setDraft(stored);
  }, [stored]);

  async function commitEndpoint(value: string) {
    setProblem(null);
    if (!(await update({ endpoints: withEntry(config!.endpoints, provider.id, value) }))) return;
    if (isReady(provider.id)) void test(provider.id, provider.id === "custom" || provider.id === "ollama");
  }

  async function save() {
    const value = draft.trim().replace(/\/+$/, "");
    if (value === stored) return;
    if (value && !/^https?:\/\/\S+$/i.test(value)) {
      setProblem("O endereço precisa começar com http:// ou https://");
      return;
    }
    const official = provider.id !== "custom" && provider.id !== "ollama";
    if (value && official) {
      try {
        const nextHost = new URL(value).host;
        const officialHost = new URL(provider.endpoint).host;
        if (nextHost !== officialHost) {
          setPendingHostChange({ value, nextHost });
          return;
        }
      } catch {
        setProblem("Endereço inválido.");
        return;
      }
    }
    await commitEndpoint(value);
  }

  return (
    <div className="stack">
      <label className="row-label" htmlFor={id}>Endereço do servidor</label>
      <input
        id={id}
        type="url"
        spellCheck={false}
        placeholder={provider.endpoint || "https://meu-servidor.com/v1"}
        value={draft}
        onChange={(e) => { setDraft(e.target.value); setProblem(null); }}
        onBlur={() => void save()}
        onKeyDown={(e) => { if (e.key === "Enter") void save(); }}
      />
      {problem ? <Status tone="bad" live>{problem}</Status> : (
        <p className="hint">
          {provider.id === "custom"
            ? "Serve qualquer servidor compatível com a API da OpenAI."
            : provider.id === "ollama"
              ? "O Ollama precisa estar aberto neste computador. Deixe vazio para usar o endereço normal."
              : "Deixe vazio para usar o endereço oficial."}
        </p>
      )}
      <ConfirmDialog
        open={pendingHostChange !== null}
        title="Confirmar endereço alternativo"
        message={
          pendingHostChange
            ? `Sua chave de ${provider.name} será enviada para ${pendingHostChange.nextHost}. Tem certeza que deseja continuar?`
            : ""
        }
        confirmLabel="Usar este endereço"
        cancelLabel="Manter atual"
        danger
        onConfirm={() => {
          const target = pendingHostChange;
          setPendingHostChange(null);
          if (target) void commitEndpoint(target.value);
        }}
        onCancel={() => {
          setPendingHostChange(null);
          setDraft(stored);
        }}
      />
    </div>
  );
}

const modeTag = (model: ModelInfo) => (model.mode === "realtime" ? "Voz ao vivo" : "Sem voz própria");
/** Only where the models differ and the note does not say it already. */
const choiceTag = (model: ModelInfo, all: ModelInfo[]) =>
  /voz/i.test(model.note) || all.every((m) => m.mode === model.mode) ? undefined : modeTag(model);

function ModelPicker({ provider, config, model }: { provider: ProviderInfo; config: AppConfig; model: ModelInfo }) {
  const { checks, modelProbes } = useStore();
  const check = checks[provider.id];
  const probe = modelProbes[modelProbeKey(provider.id, model.id)];
  const id = useId();
  const [query, setQuery] = useState("");
  const isChatGpt = provider.id === "openai" && config.openaiAuth === "chatgpt";
  const listed = check?.status === "ok" ? check.models : [];
  const compatible = (choice: ModelInfo) =>
    !isChatGpt || isModelCompatibleWithAuth(provider.id, choice.id, config.openaiAuth);
  const inCatalog = provider.models.some((m) => m.id === model.id);
  const main = (inCatalog || !model.id ? provider.models : [model, ...provider.models]).filter(compatible);

  const others = useMemo(
    () => listed.filter((m) => compatible(m) && !provider.models.some((known) => known.id === m.id)),
    [listed, provider, isChatGpt, config.openaiAuth],
  );
  const needle = query.trim().toLowerCase();
  const found = others.filter((m) => `${m.id} ${m.label}`.toLowerCase().includes(needle));
  const exact = [...others, ...provider.models].some((m) => m.id.toLowerCase() === needle);
  const pick = (value: string) => {
    if (!compatible({ id: value, label: value, note: "", mode: /realtime/i.test(value) ? "realtime" : "cascade" })) return;
    if (isChatGpt) {
      void update({ openaiChatgptModel: value });
    } else {
      void update({ models: withEntry(config.models, provider.id, value) });
    }
    setQuery("");
  };
  const missing = listed.length > 0 && !!model.id && !listed.some((m) => m.id === model.id);
  const fallbackChatGptModel = defaultChatGptModel();
  const fallbackLabel = CATALOG.openai.models.find((m) => m.id === fallbackChatGptModel)?.label ?? fallbackChatGptModel;

  return (
    <section className="block">
      <div className="block-head">
        <h3>Modelo</h3>
        <ProbeBadge probe={probe} />
      </div>
      {isChatGpt && (
        <p className="hint model-scope-hint">
          A escolha para conta ChatGPT fica salva separada do modelo da chave de API.
        </p>
      )}
      {!compatible(model) && (
        <div className="stack">
          <Status tone="bad">
            O modelo salvo ({model.id}) exige chave de API paga e não roda no login ChatGPT.
          </Status>
          <button type="button" className="primary" onClick={() => pick(fallbackChatGptModel)}>
            Trocar para {fallbackLabel}
          </button>
        </div>
      )}
      {main.length > 0 && (
        <Choices
          label="Modelo"
          value={model.id}
          options={main.map((m) => ({ value: m.id, label: m.label, note: m.note || undefined, tag: choiceTag(m, main) }))}
          onChange={pick}
        />
      )}
      {missing && <Status tone="warn">Sua chave não mostrou este modelo. Se der erro ao falar, escolha outro.</Status>}
      <details className="more" open={main.length === 0 || undefined}>
        <summary>
          <Icon name="chevron" size={16} />
          {others.length > 0 ? `Outros modelos desta chave (${others.length})` : main.length > 0 ? "Usar outro modelo" : "Escolher o modelo"}
        </summary>
        <label className="sr" htmlFor={id}>Buscar ou escrever o código de um modelo</label>
        <input
          id={id}
          type="text"
          spellCheck={false}
          autoComplete="off"
          placeholder="Buscar ou escrever o código do modelo"
          value={query}
          onChange={(e) => setQuery(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Enter" && needle) pick(found.length === 1 ? found[0]!.id : query.trim());
          }}
        />
        {(found.length > 0 || (needle && !exact)) && (
          <ul className="model-list">
            {needle && !exact && (
              <li><button type="button" onClick={() => pick(query.trim())}><span>Usar <strong>{query.trim()}</strong></span></button></li>
            )}
            {found.slice(0, 200).map((m) => (
              <li key={m.id}>
                <button type="button" aria-pressed={m.id === model.id} onClick={() => pick(m.id)}>
                  <span>{m.label}</span><span className="tag">{modeTag(m)}</span>
                </button>
              </li>
            ))}
          </ul>
        )}
      </details>
    </section>
  );
}

/** Asks for the key that lets a model without its own voice hear the user. Stays put once shown. */
export function EarKey() {
  const missing = missingEar(useStore());
  const [lastMissing, setLastMissing] = useState<ProviderId | null>(missing);
  useEffect(() => {
    if (missing) setLastMissing(missing);
  }, [missing]);
  const shown = missing ?? lastMissing;
  if (!shown) return null;
  const helper = CATALOG[shown];
  return (
    <div className="ear">
      {missing
        ? <Status tone="warn">{`Este modelo não entende voz sozinho. Cole também uma chave do serviço ${helper.name}${shown === "groq" ? ", que é grátis," : ""} para falar com ele.`}</Status>
        : <Status tone="ok" live>Agora ele entende sua voz.</Status>}
      <KeyField key={shown} provider={helper} helper />
    </div>
  );
}

const STT: { value: AppConfig["stt"]; label: string }[] = [
  { value: "auto", label: "Automático" },
  { value: "gemini", label: "Google Gemini" },
  { value: "openai", label: "OpenAI" },
  { value: "groq", label: "Groq" },
  { value: "local", label: "Whisper neste computador" },
];

function Transcription() {
  const { config } = useStore();
  const id = useId();
  const stt = config!.stt;
  const [endpoint, setEndpoint] = useState(config!.sttEndpoint);
  useEffect(() => {
    setEndpoint(config!.sttEndpoint);
  }, [config!.sttEndpoint]);
  return (
    <section className="block">
      <p className="hint">Este modelo usa voz neural integrada para falar e transcrição para ouvir você.</p>
      <Row
        label="Quem transcreve"
        htmlFor={id}
        hint={stt === "auto" ? "Para melhor reconhecimento em português, cole uma chave grátis da Groq (Whisper v3 Turbo) ou use Gemini/OpenAI." : undefined}
      >
        <Select id={id} value={stt} options={STT} onChange={(value) => void update({ stt: value })} />
      </Row>
      {stt === "local" && (
        <div className="stack">
          <label className="row-label" htmlFor={`${id}-url`}>Endereço do Whisper</label>
          <input
            id={`${id}-url`}
            type="url"
            spellCheck={false}
            value={endpoint}
            onChange={(e) => setEndpoint(e.target.value)}
            onBlur={() => {
              const value = endpoint.trim();
              if (value && value !== config!.sttEndpoint) void update({ sttEndpoint: value });
            }}
          />
        </div>
      )}
    </section>
  );
}
