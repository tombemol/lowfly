import { useEffect, useId, useMemo, useRef, useState } from "react";
import { activeModel, CATALOG, type ModelInfo, type ProviderInfo } from "../providers/catalog.ts";
import type { AppConfig, ProviderId } from "../shared/types.ts";
import { CheckLine, KeyField } from "./KeyField.tsx";
import { ProviderList } from "./ProviderPicker.tsx";
import { isReady, missingEar, signInChatGpt, signOutChatGpt, test, update, use, useStore, withEntry } from "./store.ts";
import { Choices, Icon, Row, Select, Status } from "./ui.tsx";

export function ModelSection() {
  const { config } = useStore();
  const [selected, setSelected] = useState<ProviderId>(config!.provider);
  const split = useRef<HTMLDivElement>(null);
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
          <ProviderList selected={selected} onSelect={setSelected} recommended={!Object.values(useStore().secrets ?? {}).some((secret) => secret.present) ? "gemini" : undefined} />
        </div>
        <ProviderDetail key={selected} provider={CATALOG[selected]} />
      </div>
    </>
  );
}

/** The answer to "what is it using, and does it work?" */
function InUse({ selected, onShow }: { selected: ProviderId; onShow: (id: ProviderId) => void }) {
  const { config, checks } = useStore();
  const provider = CATALOG[config!.provider];
  const ready = isReady(provider.id);
  const model = activeModel(config!);
  const healthy = ready && !!model.id && !missingEar() && checks[provider.id]?.status !== "fail";
  return (
    <section className="in-use" aria-label="Em uso agora">
      <div>
        <p className="eyebrow">Em uso agora</p>
        <p className="in-use-name">{model.label ? <>{model.label} <span>{provider.name}</span></> : provider.name}</p>
        {ready && !model.id ? (
          <Status tone="warn">Falta escolher o modelo. Escolha ou escreva o código abaixo.</Status>
        ) : ready ? (
          <InUseCheck provider={provider} beside={selected === provider.id} />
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

/** The full message is next to the key. Here it is only repeated when the key is out of sight. */
function InUseCheck({ provider, beside }: { provider: ProviderInfo; beside: boolean }) {
  const check = useStore().checks[provider.id];
  if (check?.status === "ok" && missingEar()) return <Status tone="warn">Falta uma chave para ele entender sua voz. Veja abaixo.</Status>;
  if (check?.status === "ok") return <Status tone="ok">Pronto para usar</Status>;
  if (check?.status === "fail" && beside) return <Status tone="bad">Não está funcionando. Veja o motivo abaixo.</Status>;
  return <CheckLine provider={provider} />;
}

function ProviderDetail({ provider }: { provider: ProviderInfo }) {
  const { config, checks, chatgptAuth, signingInChatGpt } = useStore();
  const active = config!.provider === provider.id;
  const endpointFirst = provider.id === "custom" || provider.id === "ollama";
  const forProvider = { ...config!, provider: provider.id };
  const model = activeModel(forProvider);
  const ready = isReady(provider.id);
  // A working key steps aside for the models. It never moves while the user is dealing with it.
  const failed = checks[provider.id]?.status === "fail";
  const [keyFirst, setKeyFirst] = useState(!ready || failed);
  if (failed && !keyFirst) setKeyFirst(true);
  // Same for the key that lets a model without its own voice hear the user.
  const ear = active && missingEar() !== null;
  const [earFirst, setEarFirst] = useState(ear);
  if (ear && !earFirst) setEarFirst(true);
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
              : `Por enquanto o LowFly continua no ${CATALOG[config!.provider].name}.`}
        </p>
      </header>

      {endpointFirst && <Server provider={provider} />}

      {provider.id === "openai" && <section className="block auth-card">
        <h3>Conta ChatGPT (Plus/Pro)</h3>
        <p className="hint">Usa a cota da sua assinatura ChatGPT na Responses API (GPT-6.1 Terra / GPT-6 Luna) sem precisar comprar créditos de API separados.</p>
        {chatgptAuth.signedIn ? <div className="field-note"><span className="value">Conectado como {chatgptAuth.email ?? chatgptAuth.name ?? "sua conta"}</span><button type="button" onClick={() => void update({ openaiAuth: "key" })}>Trocar para chave de API</button><button type="button" onClick={() => void signOutChatGpt()}>Sair</button></div> : <button type="button" className="primary" disabled={signingInChatGpt} onClick={() => void signInChatGpt()}>{signingInChatGpt ? "Abrindo acesso…" : "Entrar com ChatGPT"}</button>}
      </section>}

      {keyFirst && key}
      {active && ready && !failed && earFirst && <section className="block"><EarKey /></section>}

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
  if (activeModel(config).mode !== "realtime" || provider.voices.length === 0) {
    return <Row label="Voz" hint="O modelo em uso não tem voz própria."><span className="value">Voz do Windows</span></Row>;
  }
  const value = config.voices[provider.id] ?? provider.defaultVoice ?? provider.voices[0]!.id;
  const known = provider.voices.some((voice) => voice.id === value);
  return (
    <Row label="Voz" hint={`A voz do ${activeModel(config).label}.`} htmlFor={id}>
      <Select
        id={id}
        value={value}
        options={[...(known ? [] : [{ value, label: value }]), ...provider.voices.map((v) => ({ value: v.id, label: v.label }))]}
        onChange={(voice) => void update({ voices: withEntry(config.voices, provider.id, voice) })}
      />
    </Row>
  );
}

function Endpoint({ provider }: { provider: ProviderInfo }) {
  const { config } = useStore();
  const id = useId();
  const stored = config!.endpoints[provider.id] ?? "";
  const [draft, setDraft] = useState(stored);
  const [problem, setProblem] = useState<string | null>(null);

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
        if (nextHost !== officialHost && !window.confirm(`Sua chave de ${provider.name} será enviada para ${nextHost}. Tem certeza?`)) {
          setDraft(stored);
          return;
        }
      } catch {
        setProblem("Endereço inválido.");
        return;
      }
    }
    setProblem(null);
    if (!(await update({ endpoints: withEntry(config!.endpoints, provider.id, value) }))) return;
    if (isReady(provider.id)) void test(provider.id, provider.id === "custom" || provider.id === "ollama");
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
    </div>
  );
}

const modeTag = (model: ModelInfo) => (model.mode === "realtime" ? "Voz ao vivo" : "Sem voz própria");
/** Only where the models differ and the note does not say it already. */
const choiceTag = (model: ModelInfo, all: ModelInfo[]) =>
  /voz/i.test(model.note) || all.every((m) => m.mode === model.mode) ? undefined : modeTag(model);

function ModelPicker({ provider, config, model }: { provider: ProviderInfo; config: AppConfig; model: ModelInfo }) {
  const check = useStore().checks[provider.id];
  const id = useId();
  const [query, setQuery] = useState("");
  const listed = check?.status === "ok" ? check.models : [];
  const inCatalog = provider.models.some((m) => m.id === model.id);
  const main = inCatalog || !model.id ? provider.models : [model, ...provider.models];

  const others = useMemo(
    () => listed.filter((m) => !provider.models.some((known) => known.id === m.id)),
    [listed, provider],
  );
  const needle = query.trim().toLowerCase();
  const found = others.filter((m) => `${m.id} ${m.label}`.toLowerCase().includes(needle));
  const exact = [...others, ...provider.models].some((m) => m.id.toLowerCase() === needle);
  const pick = (value: string) => {
    void update({ models: withEntry(config.models, provider.id, value) });
    setQuery("");
  };
  const missing = listed.length > 0 && !!model.id && !listed.some((m) => m.id === model.id);

  return (
    <section className="block">
      <div className="block-head"><h3>Modelo</h3></div>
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
  const [shown, setShown] = useState<ProviderId | null>(missing);
  if (missing && missing !== shown) setShown(missing);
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
  return (
    <section className="block">
      <p className="hint">Este modelo não tem voz própria: o LowFly transcreve sua fala e lê a resposta.</p>
      <Row label="Quem transcreve" htmlFor={id} hint={stt === "auto" ? "Usa a chave que você já tiver." : undefined}>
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
