import { useEffect, useRef, useState } from "react";
import { CATALOG } from "../providers/catalog.ts";
import type { ProviderId } from "../shared/types.ts";
import { HotkeyRecorder } from "./HotkeyRecorder.tsx";
import { CheckLine, KeyField } from "./KeyField.tsx";
import { MicTest } from "./MicTest.tsx";
import { EarKey, Server } from "./ModelSection.tsx";
import { ProviderList } from "./ProviderPicker.tsx";
import { getState, isReady, missingEar, pickVaultFolder, probeModel, providerList, refreshVault, signInChatGpt, test, update, use, useStore } from "./store.ts";
import { Icon, Keys } from "./ui.tsx";

const STEPS = ["Sua chave", "Microfone", "Pronto"];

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

  useEffect(() => {
    if (!imported || config!.provider === imported) return;
    use(imported);
    void test(imported);
    // Only once, for the key found when the window opened.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const active = CATALOG[config!.provider];
  const brain = isReady(active.id) && (checks[active.id]?.status === "ok" || (active.id === "openai" && config!.openaiAuth === "chatgpt" && chatgptAuth.signedIn));
  const working = brain && !missingEar();
  const next = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    // The key field is gone once the key works: Enter goes on.
    if (working && (!document.activeElement || document.activeElement === document.body)) next.current?.focus();
  }, [working, step]);
  const incomplete = !isReady(active.id) || !!missingEar();
  const done = (i: number) => i < step && !(i === 0 && incomplete);
  const finish = () => void update({ onboarded: true });

  return (
    <div className="shell">
      <aside className="sidebar">
        <p className="brand">LowFly</p>
        <ol className="steps">
          {STEPS.map((name, i) => (
            <li key={name} className={done(i) ? "done" : undefined} aria-current={i === step ? "step" : undefined}>
              <span className="step-number">{done(i) ? <Icon name="check" size={16} /> : i + 1}</span>{name}
            </li>
          ))}
        </ol>
      </aside>
      <main className="page" key={step}>
        {step === 0 && (
          <>
            <header className="page-head">
              <h1>Qual IA o LowFly vai usar?</h1>
              <p className="lead">Você usa a sua própria conta. Escolha uma, pegue a chave no site dela e cole aqui.</p>
            </header>
            <div className="split">
              <ProviderList selected={selected} onSelect={setSelected} recommended="gemini" />
              <div className="detail">
                <header className="detail-head">
                  <h2>{CATALOG[selected].name}</h2>
                  <p className="hint">{CATALOG[selected].blurb}</p>
                </header>
                {CATALOG[selected].needsKey
                  ? <KeyField key={selected} provider={CATALOG[selected]} />
                  : <Server key={selected} provider={CATALOG[selected]} />}
                {selected === "openai" && <section className="block auth-card"><h3>Conta ChatGPT (Plus/Pro)</h3><p className="hint">Use a cota da assinatura na Responses API. A voz ao vivo ainda precisa de uma chave de API.</p>{chatgptAuth.signedIn ? <p className="hint">Conectado como {chatgptAuth.email ?? chatgptAuth.name}</p> : <button type="button" className="primary" disabled={signingInChatGpt} onClick={() => void signInChatGpt()}>{signingInChatGpt ? "Abrindo acesso…" : "Entrar com ChatGPT"}</button>}</section>}
                {brain && selected === active.id && <EarKey key={`ear-${selected}`} />}
              </div>
            </div>
          </>
        )}
        {step === 1 && (
          <>
            <header className="page-head">
              <h1>Fale alguma coisa</h1>
              <p className="lead">A barra precisa se mexer quando você fala.</p>
            </header>
            {imported && secrets?.[imported]?.present && (
              <section className="block found">
                <div>
                  <p>Achei sua chave do {CATALOG[imported].name}{secrets[imported].hint && `, final ${secrets[imported].hint}`}. Não precisa colar de novo.</p>
                  <CheckLine provider={CATALOG[imported]} />
                </div>
                <button type="button" onClick={() => setStep(0)}>Trocar</button>
              </section>
            )}
            <section className="block"><MicTest auto /></section>
          </>
        )}
        {step === 2 && (
          <>
            <header className="page-head">
              <h1>{incomplete ? "Falta só a chave" : "Agora é só falar"}</h1>
              <p className="lead">
                {incomplete
                  ? "Sem ela o LowFly não entende você. Depois é só apertar o atalho e falar."
                  : "Aperte o atalho em qualquer programa. A barra do LowFly aparece no alto da tela."}
              </p>
            </header>
            {incomplete && <p><button type="button" className="primary" onClick={() => setStep(0)}>Colar a chave</button></p>}
            {!incomplete && <section className="launch">
              <Keys combo={config!.hotkey} large />
              <p>e diga</p>
              <p className="say">“Abre a calculadora”</p>
            </section>}
            {!incomplete && <section className="block"><h2>Teste real (opcional)</h2><p className="hint">Teste o modelo com um ping curto e sem capturar tela ou áudio. Para testar a voz, aperte o atalho e diga “Abre a calculadora”.</p><div className="action-row"><button type="button" disabled={modelProbes[active.id]?.status === "testing"} onClick={() => void probeModel(active.id)}>{modelProbes[active.id]?.status === "testing" ? "Testando…" : "Testar modelo"}</button><button type="button" onClick={finish}>Pular e começar a usar</button></div>{modelProbes[active.id] && <p className="hint" role="status">{modelProbes[active.id]?.message}{modelProbes[active.id]?.status === "fail" ? " Confira a chave ou escolha outro modelo; você também pode continuar." : ""}</p>}</section>}
            {info?.hotkeyError && <section className="block"><HotkeyRecorder /></section>}
            {!incomplete && <p className="shortcut-line"><Keys combo="Esc" /> duas vezes para tudo na hora.</p>}
            <section className="block vault-onboarding"><h2>Sua Vault do Obsidian</h2><p className="hint">O LowFly preparou uma pasta para guardar sua memória persistente: <span className="path">{vault?.path ?? config?.vaultPath ?? "Documentos\\LowFly Vault"}</span></p><div className="action-row"><button type="button" onClick={() => void refreshVault()}>Manter esta Vault</button><button type="button" onClick={() => void pickVaultFolder()}>Escolher outra pasta</button></div></section>
          </>
        )}
        <footer className="page-foot">
          {step > 0 && <button type="button" onClick={() => setStep(step - 1)}>Voltar</button>}
          <span className="spacer" />
          {step === 0 && !working && (
            <button type="button" className="link" onClick={() => setStep(1)}>{isReady(active.id) ? "Continuar assim mesmo" : "Fazer isso depois"}</button>
          )}
          {step < 2 ? (
            <button ref={next} type="button" className="primary" disabled={step === 0 && !working} onClick={() => setStep(step + 1)}>Continuar</button>
          ) : (
            <button ref={next} type="button" className={incomplete ? undefined : "primary"} onClick={finish}>Concluir</button>
          )}
        </footer>
      </main>
    </div>
  );
}
