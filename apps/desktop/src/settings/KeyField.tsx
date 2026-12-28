import { useId, useRef, useState } from "react";
import type { ProviderInfo } from "../providers/catalog.ts";
import { cleanKey, openExternal, removeKey, saveKey, test, use, useStore } from "./store.ts";
import { Icon, Status } from "./ui.tsx";

/** Paste, test, replace and remove one provider's key. The page only ever sees the last 4 characters. */
export function KeyField({ provider, helper }: {
  provider: ProviderInfo;
  /** The key only helps the model in use: saving it does not switch providers. */
  helper?: boolean;
}) {
  const { config, secrets, checks } = useStore();
  const id = useId();
  const input = useRef<HTMLInputElement>(null);
  const [draft, setDraft] = useState("");
  const [replacing, setReplacing] = useState(false);
  const [removing, setRemoving] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);

  const saved = secrets?.[provider.id];
  const check = checks[provider.id];
  const failed = check?.status === "fail";
  // A bad key needs another one. Anything else (network, credit) needs another try.
  const refused = failed && /não foi aceita|recusou|cole/i.test(check.message);
  const editing = !saved?.present || replacing;
  const active = config?.provider === provider.id;

  async function submit(raw: string) {
    const key = cleanKey(raw);
    if (!key) {
      setProblem("O que você copiou não parece uma chave. Copie a chave inteira no site e cole de novo.");
      return;
    }
    setProblem(null);
    const failure = await saveKey(provider.id, key, !helper);
    if (failure) {
      setProblem(failure);
      return;
    }
    setDraft("");
    setReplacing(false);
  }

  async function paste() {
    try {
      await submit(await navigator.clipboard.readText());
    } catch {
      input.current?.focus();
      setProblem("O Windows não me deixou ler o que você copiou. Clique no campo e aperte Ctrl+V.");
    }
  }

  return (
    <section className="block">
      <div className="block-head">
        <h3><label htmlFor={editing ? id : undefined}>{helper ? `Chave de acesso: ${provider.name}` : provider.id === "openai" ? "Chave de API da OpenAI" : "Chave de acesso"}</label></h3>
        {provider.keyUrl && (
          <button type="button" className={saved?.present ? "link" : "with-icon"} onClick={() => openExternal(provider.keyUrl)}>
            Pegar uma chave <Icon name="external" size={16} />
          </button>
        )}
      </div>

      {editing ? (
        <form className="field" onSubmit={(e) => { e.preventDefault(); void submit(draft); }}>
          <input
            ref={input}
            id={id}
            type="password"
            autoComplete="off"
            spellCheck={false}
            placeholder={provider.keyHint}
            value={draft}
            autoFocus={replacing}
            aria-describedby={`${id}-help`}
            onChange={(e) => { setDraft(e.target.value); setProblem(null); }}
            onPaste={(e) => { e.preventDefault(); void submit(e.clipboardData.getData("text")); }}
          />
          {draft ? (
            <button type="submit" className="primary">Usar chave</button>
          ) : (
            <button type="button" className="primary" onClick={() => void paste()}>Colar</button>
          )}
          {replacing && (
            <button type="button" onClick={() => { setReplacing(false); setDraft(""); setProblem(null); }}>Cancelar</button>
          )}
        </form>
      ) : removing ? (
        <div className="field">
          <span className="saved-key">{saved.hint ? `Remover a chave final ${saved.hint}?` : "Remover esta chave?"}</span>
          <button type="button" className="danger" onClick={async () => {
            setProblem(await removeKey(provider.id));
            setRemoving(false);
          }}>Remover</button>
          <button type="button" autoFocus onClick={() => setRemoving(false)}>Cancelar</button>
        </div>
      ) : (
        <div className="field">
          <span className="saved-key"><span aria-hidden="true">••••••••</span> <span className="sr">Chave salva, final</span>{saved.hint || "salva"}</span>
          <button type="button" className={failed && !refused ? "primary" : undefined} disabled={check?.status === "testing"} onClick={() => void test(provider.id)}>Testar</button>
          <button type="button" className={refused ? "primary" : undefined} onClick={() => setReplacing(true)}>Trocar</button>
          <button type="button" onClick={() => setRemoving(true)}>Remover</button>
        </div>
      )}

      <div className="field-note" id={`${id}-help`}>
        {problem ? (
          <Status tone="bad" live>{problem}</Status>
        ) : !saved?.present ? (
          <span className="hint">
            {provider.needsKey
              ? "Crie a chave no site, copie e clique em Colar. O teste é na hora."
              : "Opcional. Cole só se o seu servidor pedir uma chave."}
          </span>
        ) : (
          <CheckLine provider={provider} />
        )}
        {provider.id === "openai" && <span className="hint">Para voz ao vivo (GPT Realtime 2.1), é preciso chave de API com saldo separado da assinatura ChatGPT.</span>}
        {check?.status === "fail" && !active && !helper && !problem && saved?.present && (
          <button type="button" className="link" onClick={() => use(provider.id)}>Usar mesmo assim</button>
        )}
      </div>
    </section>
  );
}

export function CheckLine({ provider }: { provider: ProviderInfo }) {
  const check = useStore().checks[provider.id];
  if (!check) return <Status tone="idle" live>Ainda não testada. Clique em Testar.</Status>;
  if (check.status === "testing") return <Status tone="busy" live>Testando...</Status>;
  return <Status tone={check.status === "ok" ? "ok" : "bad"} live>{check.message}</Status>;
}
