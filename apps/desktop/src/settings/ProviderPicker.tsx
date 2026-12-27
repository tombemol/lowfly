import type { ProviderInfo } from "../providers/catalog.ts";
import type { ProviderId } from "../shared/types.ts";
import { choose, isReady, providerList, useStore, type State } from "./store.ts";
import type { Tone } from "./ui.tsx";

export function keyStatus(state: State, provider: ProviderInfo): { tone: Tone; text: string } {
  const check = state.checks[provider.id];
  if (!isReady(provider.id)) {
    return { tone: "idle", text: provider.needsKey ? "Falta a chave" : "Falta o endereço" };
  }
  if (check?.status === "testing") return { tone: "busy", text: "Testando" };
  if (check?.status === "ok") return { tone: "ok", text: "Funcionando" };
  if (check?.status === "fail") return { tone: "bad", text: "Com problema" };
  return provider.needsKey ? { tone: "idle", text: "Chave salva" } : { tone: "idle", text: "Não testado" };
}

export function ProviderList({ selected, onSelect, recommended }: {
  selected: ProviderId;
  onSelect: (id: ProviderId) => void;
  /** First run: where to start when the user does not know any of them. */
  recommended?: ProviderId;
}) {
  const state = useStore();
  return (
    <ul className="providers" aria-label="Provedores">
      {providerList().map((provider) => {
        const status = keyStatus(state, provider);
        const ready = isReady(provider.id);
        const active = state.config?.provider === provider.id && ready;
        // A provider the user never set up says nothing: six times "no key" is noise.
        const quiet = !ready || (!provider.needsKey && !active && !state.checks[provider.id]);
        return (
          <li key={provider.id}>
            <button
              type="button"
              className="provider"
              aria-pressed={selected === provider.id}
              onClick={() => {
                onSelect(provider.id);
                choose(provider.id);
              }}
            >
              <span className="provider-name">
                {provider.name}
                {!quiet ? (
                  <span className={`provider-status ${status.tone}`}>
                    <i aria-hidden="true" />{active && status.tone !== "bad" ? "Em uso" : status.text}
                  </span>
                ) : provider.id === recommended && <span className="provider-status">Recomendado</span>}
              </span>
              <span className="provider-blurb">{provider.blurb}</span>
            </button>
          </li>
        );
      })}
    </ul>
  );
}
