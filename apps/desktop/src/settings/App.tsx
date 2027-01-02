import { useEffect, useState } from "react";
import { activeModel, CATALOG } from "../providers/catalog.ts";
import { on } from "../shared/bridge.ts";
import { BrandMark } from "../shared/BrandMark.tsx";
import { ToastStack } from "../shared/ToastStack.tsx";
import { MemorySection } from "./MemorySection.tsx";
import { ModelSection } from "./ModelSection.tsx";
import { Onboarding } from "./Onboarding.tsx";
import { OverviewSection } from "./OverviewSection.tsx";
import { keyStatus } from "./ProviderPicker.tsx";
import { ReportsSection } from "./ReportsSection.tsx";
import { RoutinesSection } from "./RoutinesSection.tsx";
import { AboutSection, AppearanceSection, ControlSection, VoiceSection } from "./Sections.tsx";
import { dismissToast, load, missingEar, refreshInfo, useStore } from "./store.ts";
import { Icon, type IconName } from "./ui.tsx";

export type SectionId =
  | "inicio"
  | "modelo"
  | "voz"
  | "rotinas"
  | "controle"
  | "memoria"
  | "relatorios"
  | "aparencia"
  | "sobre";

interface TabDef {
  id: SectionId;
  name: string;
  subtitle: string;
  icon: IconName;
  group: "principal" | "sistema";
  aliases: readonly string[];
}

const TABS: readonly TabDef[] = [
  {
    id: "inicio",
    name: "Início",
    subtitle: "Status geral, latência e atalhos rápidos do LowFly.",
    icon: "home",
    group: "principal",
    aliases: ["home", "overview", "dashboard", "start"],
  },
  {
    id: "modelo",
    name: "Modelo",
    subtitle: "Provedor, conta, chaves de API e diagnóstico do modelo ativo.",
    icon: "key",
    group: "principal",
    aliases: ["ia", "ai", "model", "provider", "key", "chave", "settings"],
  },
  {
    id: "voz",
    name: "Voz & Ditado",
    subtitle: "Microfone, voz neural, ditado rápido e personalidade.",
    icon: "mic",
    group: "principal",
    aliases: ["voice", "mic", "microphone", "microfone", "audio", "dictation", "ditado"],
  },
  {
    id: "rotinas",
    name: "Rotinas & Apps",
    subtitle: "Comandos rápidos por voz e regras por aplicativo.",
    icon: "zap",
    group: "principal",
    aliases: ["routines", "routine", "apps", "rules", "regras"],
  },
  {
    id: "controle",
    name: "Controle",
    subtitle: "Atalhos globais, segurança de ações e comportamento no Windows.",
    icon: "pointer",
    group: "sistema",
    aliases: ["control", "hotkey", "atalho", "keyboard", "teclado"],
  },
  {
    id: "memoria",
    name: "Memória",
    subtitle: "Notas locais persistentes e integração com a Vault do Obsidian.",
    icon: "book",
    group: "sistema",
    aliases: ["memory", "obsidian", "vault"],
  },
  {
    id: "relatorios",
    name: "Relatórios",
    subtitle: "Latência p50/p95, atritos detectados e histórico de sessões.",
    icon: "chart",
    group: "sistema",
    aliases: ["reports", "report", "historico", "history", "perf", "performance"],
  },
  {
    id: "aparencia",
    name: "Aparência",
    subtitle: "Tema, densidade, contraste e posição da barra flutuante.",
    icon: "palette",
    group: "sistema",
    aliases: ["appearance", "aparência", "theme", "tema"],
  },
  {
    id: "sobre",
    name: "Sobre",
    subtitle: "Versão do aplicativo, atalhos úteis e diagnóstico local.",
    icon: "info",
    group: "sistema",
    aliases: ["about"],
  },
];

function findTab(name: string | null | undefined): SectionId | null {
  const wanted = name?.trim().toLowerCase();
  if (!wanted) return null;
  return TABS.find((tab) => tab.id === wanted || tab.aliases.includes(wanted))?.id ?? null;
}

function renderSection(tab: SectionId, onNavigate: (next: SectionId) => void) {
  switch (tab) {
    case "inicio":
      return <OverviewSection onNavigate={onNavigate} />;
    case "modelo":
      return <ModelSection />;
    case "voz":
      return <VoiceSection />;
    case "rotinas":
      return <RoutinesSection />;
    case "controle":
      return <ControlSection />;
    case "memoria":
      return <MemorySection />;
    case "relatorios":
      return <ReportsSection onNavigate={onNavigate} />;
    case "aparencia":
      return <AppearanceSection />;
    case "sobre":
      return <AboutSection />;
  }
}

export function App() {
  const { config, secrets, loadError, toasts } = useStore();
  const [tab, setTab] = useState<SectionId>(
    () => findTab(new URLSearchParams(location.search).get("tab")) ?? "inicio",
  );
  const forceOnboarding = new URLSearchParams(location.search).has("onboarding");

  useEffect(() => {
    const off = on("settings-tab", (name) => {
      const target = findTab(name);
      if (target) setTab(target);
    });
    // The hotkey or guard status may have changed while this window was in the background.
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
        <ToastStack items={toasts} onDismiss={dismissToast} />
      </main>
    );
  }
  if (!config || !secrets) return <main className="blank" aria-busy="true" />;

  if (!config.onboarded || forceOnboarding) {
    return (
      <>
        <Onboarding />
        <ToastStack items={toasts} onDismiss={dismissToast} />
      </>
    );
  }

  const current = TABS.find((entry) => entry.id === tab) ?? TABS[0]!;
  const principal = TABS.filter((entry) => entry.group === "principal");
  const sistema = TABS.filter((entry) => entry.group === "sistema");

  return (
    <div className="shell">
      <aside className="sidebar">
        <div className="brand" title="LowFly Mission Control">
          <BrandMark size={22} />
          <span className="brand-name">LowFly</span>
          <span className="brand-tag">v2</span>
        </div>

        <nav aria-label="Configurações">
          <p className="nav-group">Principal</p>
          {principal.map((entry) => (
            <button
              key={entry.id}
              type="button"
              aria-current={entry.id === tab ? "page" : undefined}
              aria-label={entry.name}
              title={entry.name}
              onClick={() => setTab(entry.id)}
            >
              <Icon name={entry.icon} size={18} />
              <span className="nav-label">{entry.name}</span>
            </button>
          ))}

          <p className="nav-group">Sistema</p>
          {sistema.map((entry) => (
            <button
              key={entry.id}
              type="button"
              aria-current={entry.id === tab ? "page" : undefined}
              aria-label={entry.name}
              title={entry.name}
              onClick={() => setTab(entry.id)}
            >
              <Icon name={entry.icon} size={18} />
              <span className="nav-label">{entry.name}</span>
            </button>
          ))}
        </nav>

        <LiveStatusPill onOpen={() => setTab("modelo")} />
      </aside>

      <main className="page" key={tab}>
        <header className="page-head">
          <h1>{current.name}</h1>
          <p className="lead">{current.subtitle}</p>
        </header>
        {renderSection(tab, setTab)}
      </main>

      <ToastStack items={toasts} onDismiss={dismissToast} />
    </div>
  );
}

/** Persistent footer pill showing active provider/model health without mutating status objects. */
export function LiveStatusPill({ onOpen }: { onOpen: () => void }) {
  const state = useStore();
  const config = state.config!;
  const provider = CATALOG[config.provider];
  const baseStatus = keyStatus(state, provider);
  const status =
    baseStatus.tone === "ok" && missingEar(state)
      ? { tone: "bad" as const, text: "Falta voz" }
      : state.guard?.lastError
        ? { tone: "bad" as const, text: "Ações bloqueadas" }
        : baseStatus;
  const model = activeModel(config);
  const label = model.label || "Sem modelo";
  const statusText = status.tone === "ok" || !status.text ? provider.name : status.text;

  return (
    <button
      type="button"
      className="in-use-card"
      title={`${label} — ${statusText}`}
      aria-label={`Modelo ativo: ${label}. Status: ${statusText}. Abrir configurações de modelo.`}
      onClick={onOpen}
    >
      <span className={`live-dot ${status.tone}`} aria-hidden="true" />
      <span className="in-use-body">
        <span className="eyebrow">Em uso agora</span>
        <strong>{label}</strong>
        <span className={`provider-status ${status.tone}`}>
          <i aria-hidden="true" />
          {statusText}
        </span>
      </span>
    </button>
  );
}
