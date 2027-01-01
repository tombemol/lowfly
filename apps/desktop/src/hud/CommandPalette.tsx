import { useEffect, useId, useMemo, useRef, useState } from "react";
import { Dialog } from "../shared/Dialog.tsx";
import { RESPONSE_MODE_LABEL, nextResponseMode } from "../shared/responseMode.ts";
import type { AppConfig, Engine, EngineSnapshot, ResponseMode } from "../shared/types.ts";

interface PaletteItem {
  id: string;
  group: "Rotinas" | "Ações rápidas" | "Configurações";
  label: string;
  detail?: string;
  keywords?: string;
  disabled?: boolean;
  run: () => void;
}

const SETTINGS_TABS = [
  { id: "inicio", label: "Início", detail: "Resumo e atalhos principais" },
  { id: "modelo", label: "Modelo e chave", detail: "Provedor, modelo ativo e chaves" },
  { id: "voz", label: "Voz e microfone", detail: "Áudio, VAD, push-to-talk e ditado" },
  { id: "rotinas", label: "Rotinas", detail: "Fluxos automáticos por voz" },
  { id: "memoria", label: "Memória (Obsidian)", detail: "Notas locais e contexto persistente" },
  { id: "relatorios", label: "Relatórios", detail: "Diagnóstico das últimas sessões" },
  { id: "aparencia", label: "Aparência", detail: "Tema, densidade e posição da HUD" },
] as const;

function normalize(value: string): string {
  return value
    .normalize("NFD")
    .replace(/\p{Diacritic}/gu, "")
    .toLowerCase()
    .trim();
}

export interface CommandPaletteProps {
  open: boolean;
  onClose: () => void;
  engine: Engine;
  snap: EngineSnapshot;
  config: AppConfig;
  responseMode: ResponseMode;
  somActive: boolean;
  onCycleResponseMode: () => void;
  onToggleSom: () => void;
  onOpenSettingsTab: (tab: string) => void;
}

/** Native modal <Dialog> quick launcher for routines, HUD toggles, and settings tabs. */
export function CommandPalette({
  open,
  onClose,
  engine,
  snap,
  config,
  responseMode,
  somActive,
  onCycleResponseMode,
  onToggleSom,
  onOpenSettingsTab,
}: CommandPaletteProps) {
  const [query, setQuery] = useState("");
  const [activeIndex, setActiveIndex] = useState(0);
  const listId = useId();
  const inputRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    if (!open) return;
    setQuery("");
    setActiveIndex(0);
    const raf = requestAnimationFrame(() => inputRef.current?.focus({ preventScroll: true }));
    return () => cancelAnimationFrame(raf);
  }, [open]);

  const items = useMemo<PaletteItem[]>(() => {
    const enabledRoutines: PaletteItem[] = config.routines
      .filter((routine) => routine.enabled)
      .map((routine) => ({
        id: `routine:${routine.id}`,
        group: "Rotinas",
        label: routine.name,
        detail: routine.trigger ? `Gatilho: ${routine.trigger}` : "Executar rotina",
        keywords: `${routine.name} ${routine.trigger} rotina`,
        run: () => engine.runRoutine?.(routine.id),
      }));

    const nextMode = nextResponseMode(responseMode);
    const historyCount = snap.history?.length ?? 0;

    const quickActions: PaletteItem[] = [
      {
        id: "action:dictation",
        group: "Ações rápidas",
        label: snap.dictating ? "Parar ditado" : "Iniciar ditado",
        detail: snap.dictating
          ? "Finalizar captura de voz para texto"
          : "Ditar texto direto na janela em foco",
        keywords: "ditado voz microfone texto escrever",
        run: () => {
          if (snap.dictating) engine.stopDictation?.();
          else engine.startDictation?.();
        },
      },
      {
        id: "action:som",
        group: "Ações rápidas",
        label: somActive ? "Desativar prévia SoM" : "Ativar prévia SoM",
        detail: "Alternar etiquetas numéricas Set-of-Mark no overlay",
        keywords: "som overlay preview marcacao tela badges",
        run: onToggleSom,
      },
      {
        id: "action:response-mode",
        group: "Ações rápidas",
        label: "Alternar modo de resposta",
        detail: `${RESPONSE_MODE_LABEL[responseMode]} → ${RESPONSE_MODE_LABEL[nextMode]}`,
        keywords: "modo resposta voz texto legenda audio",
        run: onCycleResponseMode,
      },
      {
        id: "action:clear-history",
        group: "Ações rápidas",
        label: "Limpar histórico da sessão",
        detail:
          historyCount > 0
            ? `${historyCount} ${historyCount === 1 ? "turno registrado" : "turnos registrados"}`
            : "Nenhum turno no histórico",
        keywords: "limpar apagar historico turnos",
        disabled: historyCount === 0,
        run: () => engine.clearHistory?.(),
      },
      {
        id: "action:dismiss-guide",
        group: "Ações rápidas",
        label: "Dispensar guia na tela",
        detail: snap.guideActive
          ? "Remover destaque persistente do overlay"
          : "Nenhum guia ativo no momento",
        keywords: "dispensar fechar guia overlay destaque",
        disabled: !snap.guideActive,
        run: () => engine.dismissGuide?.(),
      },
    ];

    const settingsItems: PaletteItem[] = SETTINGS_TABS.map((tab) => ({
      id: `settings:${tab.id}`,
      group: "Configurações",
      label: `Abrir ${tab.label}`,
      detail: tab.detail,
      keywords: `configuracoes settings ${tab.id} ${tab.label} ${tab.detail}`,
      run: () => onOpenSettingsTab(tab.id),
    }));

    return [...enabledRoutines, ...quickActions, ...settingsItems];
  }, [
    config.routines,
    engine,
    onCycleResponseMode,
    onOpenSettingsTab,
    onToggleSom,
    responseMode,
    snap.dictating,
    snap.guideActive,
    snap.history?.length,
    somActive,
  ]);

  const filtered = useMemo(() => {
    const q = normalize(query);
    if (!q) return items;
    return items.filter((item) =>
      normalize(`${item.group} ${item.label} ${item.detail ?? ""} ${item.keywords ?? ""}`).includes(q),
    );
  }, [items, query]);

  const clampedIndex = filtered.length === 0 ? -1 : Math.min(activeIndex, filtered.length - 1);

  const runItem = (item: PaletteItem) => {
    if (item.disabled) return;
    onClose();
    item.run();
  };

  const groups = useMemo(() => {
    const grouped: { group: PaletteItem["group"]; entries: { item: PaletteItem; index: number }[] }[] = [];
    let runningIndex = 0;
    for (const item of filtered) {
      let bucket = grouped.find((g) => g.group === item.group);
      if (!bucket) {
        bucket = { group: item.group, entries: [] };
        grouped.push(bucket);
      }
      bucket.entries.push({ item, index: runningIndex });
      runningIndex += 1;
    }
    return grouped;
  }, [filtered]);

  const activeOptionId =
    clampedIndex >= 0 && filtered[clampedIndex]
      ? `${listId}-opt-${filtered[clampedIndex].id}`
      : undefined;

  useEffect(() => {
    if (!open || !activeOptionId) return;
    document.getElementById(activeOptionId)?.scrollIntoView({ block: "nearest" });
  }, [open, activeOptionId]);

  return (
    <Dialog
      open={open}
      onClose={onClose}
      title="Paleta de comandos"
      subtitle="Execute rotinas, alterne modos ou abra uma seção"
      width="sm"
      className="lf-palette-dialog"
      footer={
        <div className="palette-hints">
          <span><kbd>↑</kbd><kbd>↓</kbd> navegar</span>
          <span><kbd>Enter</kbd> executar</span>
          <span><kbd>Esc</kbd> fechar</span>
        </div>
      }
    >
      <div className="palette-shell">
        <div className="palette-search">
          <svg
            width="14"
            height="14"
            viewBox="0 0 16 16"
            fill="none"
            stroke="currentColor"
            strokeWidth="1.6"
            strokeLinecap="round"
            aria-hidden="true"
          >
            <circle cx="7" cy="7" r="4.5" />
            <path d="m10.5 10.5 3 3" />
          </svg>
          <input
            ref={inputRef}
            type="search"
            autoFocus
            value={query}
            onChange={(event) => {
              setQuery(event.target.value);
              setActiveIndex(0);
            }}
            onKeyDown={(event) => {
              if (event.key === "ArrowDown") {
                event.preventDefault();
                setActiveIndex((prev) =>
                  filtered.length === 0 ? 0 : (prev + 1) % filtered.length,
                );
              } else if (event.key === "ArrowUp") {
                event.preventDefault();
                setActiveIndex((prev) =>
                  filtered.length === 0
                    ? 0
                    : (prev - 1 + filtered.length) % filtered.length,
                );
              } else if (event.key === "Enter" && clampedIndex >= 0) {
                const chosen = filtered[clampedIndex];
                if (chosen && !chosen.disabled) {
                  event.preventDefault();
                  runItem(chosen);
                }
              }
            }}
            placeholder="Buscar rotina, ação ou configuração…"
            aria-label="Buscar comando"
            role="combobox"
            aria-autocomplete="list"
            aria-expanded={open}
            aria-controls={listId}
            aria-activedescendant={activeOptionId}
            autoComplete="off"
            spellCheck={false}
          />
        </div>

        <div id={listId} className="palette-list" role="listbox" aria-label="Comandos disponíveis">
          {groups.length === 0 ? (
            <p className="palette-empty">
              Nenhum comando encontrado para “{query}”.
            </p>
          ) : (
            groups.map(({ group, entries }) => (
              <div className="palette-group" key={group}>
                <p className="palette-group-label">{group}</p>
                {entries.map(({ item, index }) => {
                  const selected = index === clampedIndex;
                  return (
                    <button
                      key={item.id}
                      id={`${listId}-opt-${item.id}`}
                      type="button"
                      tabIndex={-1}
                      role="option"
                      aria-selected={selected}
                      aria-disabled={item.disabled || undefined}
                      disabled={item.disabled}
                      className={`palette-item${selected ? " is-active" : ""}`}
                      onPointerEnter={() => setActiveIndex(index)}
                      onClick={() => runItem(item)}
                    >
                      <span className="palette-item-main">
                        <span className="palette-item-label">{item.label}</span>
                        {item.detail ? (
                          <span className="palette-item-detail">{item.detail}</span>
                        ) : null}
                      </span>
                      <span className="palette-item-tag">
                        {item.group === "Rotinas"
                          ? "Rotina"
                          : item.group === "Configurações"
                            ? "Abrir"
                            : "Executar"}
                      </span>
                    </button>
                  );
                })}
              </div>
            ))
          )}
        </div>
      </div>
    </Dialog>
  );
}
