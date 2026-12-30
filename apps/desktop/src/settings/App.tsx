import { useEffect, useState } from "react";
import { on } from "../shared/bridge.ts";
import { activeModel, CATALOG } from "../providers/catalog.ts";
import { ModelSection } from "./ModelSection.tsx";
import { MemorySection, ReportsSection } from "./DataSections.tsx";
import { Onboarding } from "./Onboarding.tsx";
import { AboutSection, AppearanceSection, ControlSection, VoiceSection } from "./Sections.tsx";
import { keyStatus } from "./ProviderPicker.tsx";
import { dismissSaveError, load, missingEar, refreshInfo, useStore } from "./store.ts";
import { Icon, Status, type IconName } from "./ui.tsx";

const TABS = [
  { id: "modelo", name: "Modelo e chave", icon: "key", view: ModelSection, aliases: ["model", "provider", "key", "chave", "settings"] },
  { id: "voz", name: "Voz e microfone", icon: "mic", view: VoiceSection, aliases: ["voice", "mic", "microphone", "microfone", "audio"] },
  { id: "controle", name: "Controle", icon: "pointer", view: ControlSection, aliases: ["control", "hotkey", "atalho"] },
  { id: "memoria", name: "Memória (Obsidian)", icon: "book", view: MemorySection, aliases: ["memory", "obsidian", "vault"] },
  { id: "relatorios", name: "Relatórios", icon: "report", view: ReportsSection, aliases: ["reports", "report", "historico"] },
  { id: "aparencia", name: "Aparência", icon: "display", view: AppearanceSection, aliases: ["appearance", "aparência"] },
  { id: "sobre", name: "Sobre", icon: "info", view: AboutSection, aliases: ["about"] },
] as const satisfies { id: string; name: string; icon: IconName; view: () => React.ReactNode; aliases: string[] }[];
type TabId = (typeof TABS)[number]["id"];

function LowFlyMark() {
  return (
    <svg width="24" height="24" viewBox="0 0 24 24" aria-hidden="true" focusable="false">
      <rect x="0.5" y="0.5" width="23" height="23" rx="6" fill="#0e131b" stroke="rgba(255,255,255,0.12)" />
      <path d="M3.8 14.4c.2 1.5 1.2 2.6 2.8 3.1M5.8 12.8c.4 2.4 2 4.1 4.4 4.8" fill="none" stroke="#ff7a3d" strokeWidth="1.5" strokeLinecap="round" />
      <path d="M5.2 10.8 19 5.3l-5.6 13.5-2.7-5.9-5.5-2.1Z" fill="#ff5b14" />
      <path d="m10.7 12.9 8.3-7.6-5.6 13.5-2.7-5.9Z" fill="#d94306" />
    </svg>
  );
}

function findTab(name: string | null | undefined): TabId | null {
  const wanted = name?.trim().toLowerCase();
  return TABS.find((tab) => tab.id === wanted || (tab.aliases as readonly string[]).includes(wanted ?? ""))?.id ?? null;
}

export function App() {
  const { config, secrets, loadError, saveError } = useStore();
  const [tab, setTab] = useState<TabId>(() => findTab(new URLSearchParams(location.search).get("tab")) ?? "modelo");

  useEffect(() => {
    const off = on("settings-tab", (name) => setTab((current) => findTab(name) ?? current));
    // The hotkey may have been taken or freed while this window was in the background.
    const focus = () => void refreshInfo();
    window.addEventListener("focus", focus);
    return () => {
      void off.then((stop) => stop());
      window.removeEventListener("focus", focus);
    };
  }, []);

  if (loadError) {
    return (
      <main className="blank">
        <h1>Não consegui abrir as configurações</h1>
        <p className="hint">{loadError}</p>
        <button type="button" className="primary" onClick={() => void load()}>Tentar de novo</button>
      </main>
    );
  }
  if (!config || !secrets) return <main className="blank" aria-busy="true" />;

  const banner = saveError && (
    <div className="banner">
      <Status tone="bad" live>{saveError}</Status>
      <button type="button" className="link" onClick={dismissSaveError}>Fechar</button>
    </div>
  );
  if (!config.onboarded) return <><Onboarding />{banner}</>;

  const current = TABS.find((t) => t.id === tab)!;
  const View = current.view;
  return (
    <div className="shell">
      <aside className="sidebar">
        <div className="brand"><LowFlyMark /><span>LowFly</span></div>
        <nav aria-label="Configurações">
          <p className="nav-group">Configurações</p>
          {TABS.filter((t) => t.id !== "memoria" && t.id !== "relatorios").map((t) => (
            <button key={t.id} type="button" aria-current={t.id === tab ? "page" : undefined} onClick={() => setTab(t.id)}>
              <Icon name={t.icon} />{t.name}
            </button>
          ))}
          <p className="nav-group">Dados</p>
          {TABS.filter((t) => t.id === "memoria" || t.id === "relatorios").map((t) => (
            <button key={t.id} type="button" aria-current={t.id === tab ? "page" : undefined} onClick={() => setTab(t.id)}>
              <Icon name={t.icon} />{t.name}
            </button>
          ))}
        </nav>
        {tab === "modelo"
          ? <p className="sidebar-note">Tudo é salvo na hora.</p>
          : <InUseCard onOpen={() => setTab("modelo")} />}
      </aside>
      <main className="page" key={tab}>
        <header className="page-head"><h1>{current.name}</h1></header>
        <View />
      </main>
      {banner}
    </div>
  );
}

/** On every other tab: which model is in use, one click away from changing it. */
function InUseCard({ onOpen }: { onOpen: () => void }) {
  const state = useStore();
  const provider = CATALOG[state.config!.provider];
  const status = keyStatus(state, provider);
  if (status.tone === "ok" && missingEar(state)) Object.assign(status, { tone: "bad", text: "Falta uma chave de voz" });
  const model = activeModel(state.config!);
  return (
    <button type="button" className="in-use-card" onClick={onOpen}>
      <span className="eyebrow">Em uso agora</span>
      <strong>{model.label || "Falta escolher o modelo"}</strong>
      <span className={`provider-status ${status.tone}`}><i aria-hidden="true" />{status.tone === "ok" || !status.text ? provider.name : status.text}</span>
      <span className="in-use-change">Trocar modelo</span>
    </button>
  );
}
