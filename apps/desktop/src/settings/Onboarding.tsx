import { useEffect, useRef, useState } from "react";
import { activeModel, CATALOG } from "../providers/catalog.ts";
import { BrandMark } from "../shared/BrandMark.tsx";
import { RESPONSE_MODE_LABEL, RESPONSE_MODE_ORDER, responseModePatch } from "../shared/responseMode.ts";
import type { CaptureMode, ProviderId, ResponseMode, VoiceRoutine } from "../shared/types.ts";
import { HotkeyRecorder } from "./HotkeyRecorder.tsx";
import { CheckLine, KeyField } from "./KeyField.tsx";
import { MicTest } from "./MicTest.tsx";
import { EarKey, Server } from "./ModelSection.tsx";
import { ProviderList } from "./ProviderPicker.tsx";
import {
  choose,
  getState,
  isReady,
  missingEar,
  modelProbeKey,
  pickVaultFolder,
  probeModel,
  providerList,
  signInChatGpt,
  test,
  update,
  use,
  useStore,
} from "./store.ts";
import { Icon, Keys, Row, Segmented, Status } from "./ui.tsx";

const STEPS = [
  { title: "Provedor e conexão", label: "Provedor" },
  { title: "Voz e microfone", label: "Voz" },
  { title: "Primeiro comando", label: "Pronto" },
] as const;

const FEATURED_PROVIDERS: readonly ProviderId[] = ["gemini", "openai", "groq", "ollama"];

const RESPONSE_MODE_OPTIONS = RESPONSE_MODE_ORDER.map((value) => ({
  value,
  label: RESPONSE_MODE_LABEL[value],
}));

const CAPTURE_OPTIONS: { value: CaptureMode; label: string }[] = [
  { value: "vad", label: "Contínuo (VAD)" },
  { value: "ptt", label: "Segurar para falar (PTT)" },
];

const STARTER_ROUTINES: VoiceRoutine[] = [
  {
    id: "starter-foco",
    name: "Modo foco",
    trigger: "modo foco",
    enabled: true,
    steps: [
      { kind: "system", action: "mute" },
      { kind: "window", action: "minimize" },
    ],
  },
  {
    id: "starter-area",
    name: "Limpar tela",
    trigger: "limpar tela",
    enabled: true,
    steps: [{ kind: "system", action: "show_desktop" }],
  },
  {
    id: "starter-musica",
    name: "Pausar e baixar",
    trigger: "pausar e baixar",
    enabled: true,
    steps: [
      { kind: "system", action: "volume_set", value: 25 },
      // Last: it fails when Windows knows of no player, and a routine ends at the step that fails.
      { kind: "system", action: "pause" },
    ],
  },
];

/** The key imported from the old app, if any: the provider in use wins. */
function findImported(): ProviderId | null {
  const { config, secrets } = getState();
  const has = (id: ProviderId) => !!secrets?.[id]?.present;
  if (has(config!.provider)) return config!.provider;
  return providerList().find((p) => has(p.id))?.id ?? null;
}

export function Onboarding() {
  const { config, secrets, checks, info, chatgptAuth, signingInChatGpt, vault, modelProbes } = useStore();
  const [imported] = useState(findImported);
  const [step, setStep] = useState(() => {
    const asked = Number(new URLSearchParams(location.search).get("step"));
    return asked >= 1 && asked <= 3 ? asked - 1 : imported ? 1 : 0;
  });
  const [selected, setSelected] = useState<ProviderId>(imported ?? config!.provider);
  const [showAllProviders, setShowAllProviders] = useState(
    () => !FEATURED_PROVIDERS.includes(imported ?? config!.provider),
  );

  useEffect(() => {
    if (!imported || config!.provider === imported) return;
    use(imported);
    void test(imported);
    // Only once, for the key found when the window opened.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const active = CATALOG[config!.provider];
  const activeReady = isReady(active.id);
  const brainOk =
    activeReady &&
    (checks[active.id]?.status === "ok" ||
      (active.id === "openai" && config!.openaiAuth === "chatgpt" && chatgptAuth.signedIn));
  const working = brainOk && !missingEar();
  const incomplete = !activeReady || !!missingEar();
  const responseMode: ResponseMode = config!.voiceReplies === "off" ? "text" : (config!.responseMode ?? "both");

  const nextRef = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    if (working && (!document.activeElement || document.activeElement === document.body)) {
      nextRef.current?.focus();
    }
  }, [working, step]);

  const done = (i: number) => i < step && !(i === 0 && incomplete);
  const finish = () => void update({ onboarded: true });

  function selectProvider(id: ProviderId) {
    setSelected(id);
    choose(id);
  }

  function toggleStarter(starter: VoiceRoutine) {
    const existing = config!.routines ?? [];
    const has = existing.some((r) => r.id === starter.id);
    const next = has ? existing.filter((r) => r.id !== starter.id) : [...existing, starter];
    void update({ routines: next });
  }

  const selectedModelId = activeModel({ ...config!, provider: selected }).id;
  const probe = modelProbes[modelProbeKey(selected, selectedModelId)];
  const selectedReady = isReady(selected);

  return (
    <div className="shell">
      <aside className="sidebar">
        <div className="brand">
          <BrandMark size={22} />
          <span>LowFly</span>
        </div>
        <ol className="steps">
          {STEPS.map((item, i) => (
            <li key={item.label} className={done(i) ? "done" : undefined} aria-current={i === step ? "step" : undefined}>
              <span className="step-number">{done(i) ? <Icon name="check" size={16} /> : i + 1}</span>
              <span>{item.label}</span>
            </li>
          ))}
        </ol>
      </aside>

      <main className="page" key={step}>
        {step === 0 && (
          <>
            <header className="page-head">
              <h1>Provedor e conexão</h1>
              <p className="lead">Escolha a IA que vai controlar seu PC com a sua própria conta.</p>
            </header>

            <div
              style={{
                display: "grid",
                gridTemplateColumns: "repeat(auto-fit, minmax(170px, 1fr))",
                gap: 8,
                marginBottom: 16,
              }}
              role="group"
              aria-label="Provedores principais"
            >
              {FEATURED_PROVIDERS.map((id) => {
                const provider = CATALOG[id];
                const isSelected = selected === id;
                const ready = isReady(id);
                const label = id === "openai" ? "OpenAI / ChatGPT" : provider.name;
                return (
                  <button
                    key={id}
                    type="button"
                    aria-pressed={isSelected}
                    onClick={() => selectProvider(id)}
                    style={{
                      display: "grid",
                      justifyItems: "start",
                      gap: 4,
                      padding: 12,
                      textAlign: "left",
                      whiteSpace: "normal",
                      borderRadius: "var(--lf-radius-m)",
                      borderColor: isSelected ? "var(--lf-signal)" : "var(--lf-line-strong)",
                      background: isSelected ? "var(--lf-ink-3)" : "var(--lf-ink-1)",
                      boxShadow: isSelected ? "var(--lf-bevel)" : undefined,
                    }}
                  >
                    <strong style={{ fontSize: 14 }}>{label}</strong>
                    <span className="hint" style={{ fontSize: "var(--lf-size-xs)" }}>
                      {id === "gemini"
                        ? "Voz ao vivo · recomendado"
                        : id === "openai"
                          ? "Assinatura ou chave API"
                          : id === "groq"
                            ? "Whisper rápido e grátis"
                            : "100% local neste PC"}
                    </span>
                    {ready && <Status tone={checks[id]?.status === "fail" ? "bad" : "ok"}>Configurado</Status>}
                  </button>
                );
              })}
            </div>

            <details
              className="more"
              open={showAllProviders || undefined}
              onToggle={(e) => setShowAllProviders(e.currentTarget.open)}
              style={{ marginBottom: 16 }}
            >
              <summary>
                <Icon name="chevron" size={16} />
                Ver outros provedores
              </summary>
              <div style={{ marginTop: 8 }}>
                <ProviderList selected={selected} onSelect={selectProvider} recommended="gemini" />
              </div>
            </details>

            <section className="auth-card">
              <div className="block-head" style={{ marginBottom: 0 }}>
                <h2>{CATALOG[selected].name}</h2>
                {selectedReady && (
                  <button
                    type="button"
                    disabled={probe?.status === "testing" || checks[selected]?.status === "testing"}
                    onClick={() => {
                      use(selected);
                      void test(selected, true);
                      void probeModel(selected);
                    }}
                  >
                    {probe?.status === "testing" || checks[selected]?.status === "testing" ? "Testando…" : "Testar conexão"}
                  </button>
                )}
              </div>
              <p className="hint">{CATALOG[selected].blurb}</p>

              {selected === "openai" && (
                <div
                  style={{
                    display: "flex",
                    flexWrap: "wrap",
                    alignItems: "center",
                    justifyContent: "space-between",
                    gap: 10,
                    padding: 12,
                    borderRadius: "var(--lf-radius-s)",
                    border: "1px solid var(--lf-line)",
                    background: "var(--lf-ink-2)",
                  }}
                >
                  <div style={{ display: "grid", gap: 2, minWidth: 0, flex: "1 1 220px" }}>
                    <strong>Conta ChatGPT (Plus/Pro)</strong>
                    <span className="hint">
                      {config!.localOnly
                        ? "Modo Somente local ativo. Desative-o para entrar com ChatGPT."
                        : chatgptAuth.signedIn
                        ? `Conectado como ${chatgptAuth.email ?? chatgptAuth.name ?? "sua conta"}.`
                        : "Use sua assinatura sem colar chave de API."}
                    </span>
                  </div>
                  {!chatgptAuth.signedIn && (
                    <button
                      type="button"
                      className="primary"
                      disabled={signingInChatGpt || config!.localOnly}
                      onClick={() => void signInChatGpt()}
                    >
                      {signingInChatGpt ? "Abrindo acesso…" : "Entrar com ChatGPT"}
                    </button>
                  )}
                </div>
              )}

              {CATALOG[selected].needsKey ? (
                <KeyField key={selected} provider={CATALOG[selected]} />
              ) : (
                <Server key={selected} provider={CATALOG[selected]} />
              )}

              {probe && (
                <Status tone={probe.status === "ok" ? "ok" : probe.status === "fail" ? "bad" : "busy"} live>
                  {probe.message}
                  {probe.ms !== undefined ? ` (${probe.ms} ms)` : ""}
                </Status>
              )}

              {brainOk && selected === active.id && <EarKey key={`ear-${selected}`} />}
            </section>
          </>
        )}

        {step === 1 && (
          <>
            <header className="page-head">
              <h1>Voz e microfone</h1>
              <p className="lead">Confira o osciloscópio, ajuste o limiar de voz e escolha como responder.</p>
            </header>

            {imported && secrets?.[imported]?.present && (
              <section className="block found">
                <div>
                  <p>
                    Chave do {CATALOG[imported].name} encontrada
                    {secrets[imported].hint ? `, final ${secrets[imported].hint}` : ""}.
                  </p>
                  <CheckLine provider={CATALOG[imported]} />
                </div>
                <button type="button" onClick={() => setStep(0)}>Trocar</button>
              </section>
            )}

            <section className="block">
              <MicTest auto compact />
            </section>

            <section className="block">
              <Row label="Modo de resposta">
                <Segmented
                  label="Modo de resposta"
                  value={responseMode}
                  options={RESPONSE_MODE_OPTIONS}
                  onChange={(next) => void update(responseModePatch(config!, next))}
                />
              </Row>
              <Row label="Ativação do microfone">
                <Segmented
                  label="Ativação do microfone"
                  value={config!.captureMode}
                  options={CAPTURE_OPTIONS}
                  onChange={(captureMode) => void update({ captureMode })}
                />
              </Row>
              {config!.captureMode === "ptt" && (
                <Row label="Atalho Segurar para falar">
                  <HotkeyRecorder
                    label="Atalho PTT"
                    value={config!.pttHotkey}
                    allowModifierOnly
                    onChange={(pttHotkey) => void update({ pttHotkey })}
                  />
                </Row>
              )}
            </section>
          </>
        )}

        {step === 2 && (
          <>
            <header className="page-head">
              <h1>{incomplete ? "Falta conectar a IA" : "Primeiro comando"}</h1>
              <p className="lead">
                {incomplete
                  ? "Você pode concluir agora e colar sua chave depois em Configurações."
                  : "Confirme o atalho, ative rotinas instantâneas se quiser e comece a falar."}
              </p>
            </header>

            {incomplete && (
              <section className="block">
                <button type="button" className="primary" onClick={() => setStep(0)}>Voltar e conectar</button>
              </section>
            )}

            <section className="block">
              <Row label="Atalho principal" hint="Aperte em qualquer programa para abrir a barra do LowFly.">
                <HotkeyRecorder label="Atalho principal" />
              </Row>
              {!incomplete && (
                <div className="launch" style={{ margin: "18px 0 6px" }}>
                  <Keys combo={config!.hotkey} large />
                  <p>e diga <strong className="say" style={{ fontSize: 22 }}>“Abre a calculadora”</strong></p>
                </div>
              )}
              <p className="shortcut-line"><Keys combo="Esc" /> duas vezes para tudo na hora.</p>
              {info?.hotkeyError && (
                <div style={{ marginTop: 10 }}>
                  <Status tone="bad" live>{info.hotkeyError}</Status>
                </div>
              )}
            </section>

            <section className="block">
              <div className="block-head"><h2>Rotinas iniciais (opcional, 0 tokens)</h2></div>
              <div style={{ display: "grid", gridTemplateColumns: "repeat(auto-fit, minmax(210px, 1fr))", gap: 8 }}>
                {STARTER_ROUTINES.map((starter) => {
                  const activeStarter = (config!.routines ?? []).some((r) => r.id === starter.id);
                  return (
                    <button
                      key={starter.id}
                      type="button"
                      aria-pressed={activeStarter}
                      onClick={() => toggleStarter(starter)}
                      style={{
                        display: "grid",
                        justifyItems: "start",
                        gap: 3,
                        padding: 12,
                        textAlign: "left",
                        whiteSpace: "normal",
                        borderRadius: "var(--lf-radius-m)",
                        borderColor: activeStarter ? "var(--lf-signal-line)" : "var(--lf-line)",
                        background: activeStarter ? "var(--lf-signal-soft)" : "var(--lf-ink-1)",
                      }}
                    >
                      <strong>{starter.name}</strong>
                      <span className="hint">Diga “{starter.trigger}”</span>
                    </button>
                  );
                })}
              </div>
            </section>

            <section className="block">
              <div className="block-head">
                <h2>Memória local (Obsidian)</h2>
                <button type="button" onClick={() => void pickVaultFolder()}>Trocar pasta</button>
              </div>
              <p className="hint path">{vault?.path ?? config?.vaultPath ?? "Documentos\\LowFly Vault"}</p>
            </section>
          </>
        )}

        <footer className="page-foot">
          {step > 0 && <button type="button" onClick={() => setStep(step - 1)}>Voltar</button>}
          <span className="spacer" />
          {step === 0 && !working && (
            <button type="button" className="link" onClick={() => setStep(1)}>
              {activeReady ? "Continuar assim mesmo" : "Configurar depois"}
            </button>
          )}
          {step < 2 ? (
            <button
              ref={nextRef}
              type="button"
              className="primary"
              disabled={step === 0 && !working}
              onClick={() => setStep(step + 1)}
            >
              Continuar
            </button>
          ) : (
            <button
              ref={nextRef}
              type="button"
              className={incomplete ? undefined : "primary"}
              onClick={finish}
            >
              Concluir
            </button>
          )}
        </footer>
      </main>
    </div>
  );
}
