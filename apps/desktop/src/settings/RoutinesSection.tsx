import { useId, useState } from "react";
import { Dialog } from "../shared/Dialog.tsx";
import type { AppRule, ConfirmPolicy, DictationStyle, VoiceRoutine } from "../shared/types.ts";
import { pushToast, update, useStore } from "./store.ts";
import { ConfirmDialog, Row, Select, Status, Toggle } from "./ui.tsx";

const MAX_ROUTINE_STEPS = 20;

type StepType = "open_app" | "open_url" | "key" | "system" | "window" | "wait";

type SystemAction =
  | "volume_set"
  | "volume_up"
  | "volume_down"
  | "mute"
  | "unmute"
  | "play"
  | "pause"
  | "play_pause"
  | "next_track"
  | "previous_track"
  | "lock"
  | "show_desktop"
  | "task_view";

type WindowAction = "focus" | "close" | "minimize" | "maximize" | "restore" | "snap_left" | "snap_right";

interface EditableStep {
  uid: string;
  type: StepType;
  appName: string;
  url: string;
  keys: string;
  repeat: number;
  systemAction: SystemAction;
  volume: number;
  windowAction: WindowAction;
  windowTitle: string;
  waitMs: number;
}

const STEP_TYPE_OPTIONS: { value: StepType; label: string }[] = [
  { value: "open_app", label: "Abrir aplicativo" },
  { value: "open_url", label: "Abrir URL" },
  { value: "key", label: "Pressionar atalho" },
  { value: "system", label: "Comando do sistema" },
  { value: "window", label: "Gerenciar janela" },
  { value: "wait", label: "Esperar" },
];

const SYSTEM_ACTION_OPTIONS: { value: SystemAction; label: string }[] = [
  { value: "volume_set", label: "Definir volume (%)" },
  { value: "volume_up", label: "Aumentar volume" },
  { value: "volume_down", label: "Diminuir volume" },
  { value: "mute", label: "Silenciar" },
  { value: "unmute", label: "Ativar som" },
  { value: "play", label: "Reproduzir mídia" },
  { value: "pause", label: "Pausar mídia" },
  { value: "play_pause", label: "Alternar reproduzir / pausar" },
  { value: "next_track", label: "Próxima faixa" },
  { value: "previous_track", label: "Faixa anterior" },
  { value: "show_desktop", label: "Mostrar área de trabalho" },
  { value: "task_view", label: "Visão de tarefas" },
  { value: "lock", label: "Bloquear tela" },
];

const WINDOW_ACTION_OPTIONS: { value: WindowAction; label: string }[] = [
  { value: "focus", label: "Trazer para frente" },
  { value: "minimize", label: "Minimizar" },
  { value: "maximize", label: "Maximizar" },
  { value: "restore", label: "Restaurar" },
  { value: "snap_left", label: "Encaixar à esquerda" },
  { value: "snap_right", label: "Encaixar à direita" },
  { value: "close", label: "Fechar" },
];

const CONFIRM_OVERRIDE_OPTIONS: { value: "" | ConfirmPolicy; label: string }[] = [
  { value: "", label: "Usar padrão global" },
  { value: "never", label: "Nunca perguntar" },
  { value: "countdown", label: "Contagem de 3 segundos" },
  { value: "ask", label: "Sempre perguntar" },
];

const DICTATION_STYLE_OPTIONS: { value: "" | DictationStyle; label: string }[] = [
  { value: "", label: "Usar padrão global" },
  { value: "message", label: "Mensagem (natural)" },
  { value: "literal", label: "Literal" },
  { value: "email", label: "E-mail" },
];

function makeId(prefix: string): string {
  return `${prefix}-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 7)}`;
}

function blankStep(type: StepType = "open_app"): EditableStep {
  return {
    uid: makeId("step"),
    type,
    appName: "",
    url: "https://",
    keys: "Ctrl+Shift+M",
    repeat: 1,
    systemAction: "volume_set",
    volume: 40,
    windowAction: "maximize",
    windowTitle: "",
    waitMs: 1000,
  };
}

function parseStep(raw: Record<string, unknown>): EditableStep {
  const base = blankStep("open_app");
  // Handle both { name: "open_app", args: { name } } and { kind: "...", ... }.
  const args =
    raw.args && typeof raw.args === "object" && !Array.isArray(raw.args)
      ? (raw.args as Record<string, unknown>)
      : raw;
  const kind =
    typeof raw.kind === "string"
      ? raw.kind
      : raw.name === "press_keys"
        ? "key"
        : typeof raw.name === "string"
          ? raw.name
          : "open_app";

  if (kind === "open_app") {
    const app = typeof args.name === "string" ? args.name : typeof args.app === "string" ? args.app : "";
    return { ...base, type: "open_app", appName: app };
  }
  if (kind === "open_url") {
    return { ...base, type: "open_url", url: typeof args.url === "string" ? args.url : "" };
  }
  if (kind === "key") {
    const rep = Number(args.repeat ?? 1);
    return {
      ...base,
      type: "key",
      keys: typeof args.keys === "string" ? args.keys : "",
      repeat: Number.isFinite(rep) ? Math.max(1, Math.min(50, Math.round(rep))) : 1,
    };
  }
  if (kind === "system") {
    const action = typeof args.action === "string" ? (args.action as SystemAction) : "volume_set";
    const vol = Number(args.value ?? 40);
    return {
      ...base,
      type: "system",
      systemAction: SYSTEM_ACTION_OPTIONS.some((o) => o.value === action) ? action : "volume_set",
      volume: Number.isFinite(vol) ? Math.max(0, Math.min(100, Math.round(vol))) : 40,
    };
  }
  if (kind === "window") {
    const action = typeof args.action === "string" ? (args.action as WindowAction) : "maximize";
    return {
      ...base,
      type: "window",
      windowAction: WINDOW_ACTION_OPTIONS.some((o) => o.value === action) ? action : "maximize",
      windowTitle: typeof args.title === "string" ? args.title : "",
    };
  }
  if (kind === "wait") {
    const ms = Number(args.ms ?? 1000);
    return {
      ...base,
      type: "wait",
      waitMs: Number.isFinite(ms) ? Math.max(200, Math.min(10000, Math.round(ms))) : 1000,
    };
  }
  return base;
}

/**
 * Serializes a step to match `session.ts`'s `routineStepToAction`.
 * Note: `open_app` MUST use `{ name: "open_app", args: { name } }` because `routineStepToAction`
 * inspects `typeof step.name === "string"` before `step.kind`.
 */
function serializeStep(step: EditableStep): Record<string, unknown> | string {
  switch (step.type) {
    case "open_app": {
      const name = step.appName.trim();
      if (!name) return "Informe o nome do aplicativo.";
      return { name: "open_app", args: { name } };
    }
    case "open_url": {
      const url = step.url.trim();
      if (!/^https?:\/\/\S+$/i.test(url)) return "Informe uma URL válida começando com http:// ou https://.";
      return { kind: "open_url", url };
    }
    case "key": {
      const keys = step.keys.trim();
      if (!keys) return "Informe o atalho de teclado (ex.: Ctrl+Shift+M).";
      const repeat = Math.max(1, Math.min(50, Math.round(step.repeat || 1)));
      return { kind: "key", keys, repeat };
    }
    case "system": {
      if (step.systemAction === "volume_set") {
        const value = Math.max(0, Math.min(100, Math.round(step.volume || 0)));
        return { kind: "system", action: step.systemAction, value };
      }
      return { kind: "system", action: step.systemAction };
    }
    case "window": {
      const title = step.windowTitle.trim();
      return title
        ? { kind: "window", action: step.windowAction, title }
        : { kind: "window", action: step.windowAction };
    }
    case "wait": {
      const ms = Math.max(200, Math.min(10000, Math.round(step.waitMs || 1000)));
      return { kind: "wait", ms };
    }
  }
}

function summarizeStep(raw: Record<string, unknown>): string {
  const s = parseStep(raw);
  switch (s.type) {
    case "open_app": return `Abrir ${s.appName || "app"}`;
    case "open_url": return `Abrir ${s.url || "URL"}`;
    case "key": return `Teclas ${s.keys}${s.repeat > 1 ? ` ×${s.repeat}` : ""}`;
    case "system": {
      const label = SYSTEM_ACTION_OPTIONS.find((o) => o.value === s.systemAction)?.label ?? s.systemAction;
      return s.systemAction === "volume_set" ? `Volume ${s.volume}%` : label;
    }
    case "window": {
      const label = WINDOW_ACTION_OPTIONS.find((o) => o.value === s.windowAction)?.label ?? s.windowAction;
      return s.windowTitle ? `${label} (${s.windowTitle})` : label;
    }
    case "wait": return `Esperar ${s.waitMs} ms`;
  }
}

const CONFIRM_LABELS: Record<ConfirmPolicy, string> = {
  never: "Nunca confirma",
  countdown: "Contagem 3 s",
  ask: "Sempre pergunta",
};

const DICTATION_LABELS: Record<DictationStyle, string> = {
  literal: "Ditado literal",
  message: "Ditado natural",
  email: "Ditado e-mail",
};

interface RoutineDialogProps {
  open: boolean;
  initial: VoiceRoutine | null;
  onSave: (routine: VoiceRoutine) => Promise<void>;
  onClose: () => void;
}

function RoutineDialog({ open, initial, onSave, onClose }: RoutineDialogProps) {
  const nameId = useId();
  const triggerId = useId();
  const [name, setName] = useState(initial?.name ?? "");
  const [trigger, setTrigger] = useState(initial?.trigger ?? "");
  const [enabled, setEnabled] = useState(initial?.enabled ?? true);
  const [steps, setSteps] = useState<EditableStep[]>(() =>
    initial?.steps?.length ? initial.steps.map(parseStep) : [blankStep("open_app")],
  );
  const [error, setError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);

  function updateStep(uid: string, patch: Partial<EditableStep>) {
    setSteps((prev) => prev.map((step) => (step.uid === uid ? { ...step, ...patch } : step)));
    setError(null);
  }

  function moveStep(index: number, delta: -1 | 1) {
    setSteps((prev) => {
      const target = index + delta;
      if (target < 0 || target >= prev.length) return prev;
      const next = [...prev];
      const [item] = next.splice(index, 1);
      if (item) next.splice(target, 0, item);
      return next;
    });
  }

  async function submit() {
    const cleanName = name.trim();
    const cleanTrigger = trigger.trim();
    if (!cleanName) return setError("Dê um nome para a rotina.");
    if (!cleanTrigger) return setError("Informe a frase falada que dispara a rotina.");
    if (steps.length === 0) return setError("Adicione pelo menos um passo.");

    const serialized: Record<string, unknown>[] = [];
    for (let i = 0; i < steps.length; i++) {
      const out = serializeStep(steps[i]!);
      if (typeof out === "string") {
        setError(`Passo ${i + 1}: ${out}`);
        return;
      }
      serialized.push(out);
    }

    setSaving(true);
    try {
      await onSave({
        id: initial?.id || makeId("routine"),
        name: cleanName,
        trigger: cleanTrigger,
        enabled,
        steps: serialized,
      });
    } finally {
      setSaving(false);
    }
  }

  return (
    <Dialog
      open={open}
      onClose={onClose}
      title={initial ? "Editar rotina de voz" : "Nova rotina de voz"}
      subtitle="Executa os passos neste computador, sem gastar tokens de IA."
      width="lg"
      footer={
        <>
          <button type="button" onClick={onClose}>Cancelar</button>
          <button type="button" className="primary" disabled={saving} onClick={() => void submit()}>
            {saving ? "Salvando…" : "Salvar rotina"}
          </button>
        </>
      }
    >
      <div style={{ display: "grid", gap: 14 }}>
        <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: 12 }}>
          <div style={{ display: "grid", gap: 6 }}>
            <label htmlFor={nameId} className="row-label">Nome</label>
            <input
              id={nameId}
              type="text"
              placeholder="Ex.: Modo foco"
              value={name}
              onChange={(e) => { setName(e.target.value); setError(null); }}
            />
          </div>
          <div style={{ display: "grid", gap: 6 }}>
            <label htmlFor={triggerId} className="row-label">Frase gatilho</label>
            <input
              id={triggerId}
              type="text"
              placeholder="Ex.: modo foco"
              value={trigger}
              onChange={(e) => { setTrigger(e.target.value); setError(null); }}
            />
          </div>
        </div>

        <Toggle
          label="Rotina ativa"
          hint="Desligada, a frase não dispara nenhum passo."
          checked={enabled}
          onChange={setEnabled}
        />

        <div style={{ display: "grid", gap: 8 }}>
          <div className="block-head" style={{ marginBottom: 0 }}>
            <h3>Passos ({steps.length}/{MAX_ROUTINE_STEPS})</h3>
            <button
              type="button"
              disabled={steps.length >= MAX_ROUTINE_STEPS}
              onClick={() => setSteps((prev) => [...prev, blankStep("open_app")])}
            >
              + Adicionar passo
            </button>
          </div>

          <div style={{ display: "grid", gap: 8 }}>
            {steps.map((step, index) => (
              <div
                key={step.uid}
                style={{
                  display: "grid",
                  gap: 8,
                  padding: 10,
                  border: "1px solid var(--lf-line-strong)",
                  borderRadius: "var(--lf-radius-s)",
                  background: "var(--lf-ink-2)",
                }}
              >
                <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                  <span className="tag" style={{ fontFamily: "var(--lf-font-mono)" }}>#{index + 1}</span>
                  <div style={{ flex: 1, minWidth: 160 }}>
                    <Select<StepType>
                      label={`Tipo do passo ${index + 1}`}
                      value={step.type}
                      options={STEP_TYPE_OPTIONS}
                      onChange={(type) => updateStep(step.uid, { type })}
                    />
                  </div>
                  <button
                    type="button"
                    aria-label={`Mover passo ${index + 1} para cima`}
                    disabled={index === 0}
                    onClick={() => moveStep(index, -1)}
                    style={{ minHeight: 32, padding: "0 8px" }}
                  >
                    ↑
                  </button>
                  <button
                    type="button"
                    aria-label={`Mover passo ${index + 1} para baixo`}
                    disabled={index === steps.length - 1}
                    onClick={() => moveStep(index, 1)}
                    style={{ minHeight: 32, padding: "0 8px" }}
                  >
                    ↓
                  </button>
                  <button
                    type="button"
                    aria-label={`Remover passo ${index + 1}`}
                    disabled={steps.length <= 1}
                    onClick={() => setSteps((prev) => prev.filter((item) => item.uid !== step.uid))}
                    style={{ minHeight: 32, padding: "0 10px" }}
                  >
                    Remover
                  </button>
                </div>

                {step.type === "open_app" && (
                  <input
                    type="text"
                    placeholder="Nome do app (ex.: Spotify, code, calculadora)"
                    aria-label={`Aplicativo do passo ${index + 1}`}
                    value={step.appName}
                    onChange={(e) => updateStep(step.uid, { appName: e.target.value })}
                  />
                )}
                {step.type === "open_url" && (
                  <input
                    type="url"
                    placeholder="https://..."
                    aria-label={`URL do passo ${index + 1}`}
                    value={step.url}
                    onChange={(e) => updateStep(step.uid, { url: e.target.value })}
                  />
                )}
                {step.type === "key" && (
                  <div style={{ display: "grid", gridTemplateColumns: "1fr 110px", gap: 8 }}>
                    <input
                      type="text"
                      placeholder="Ex.: Ctrl+Shift+M"
                      aria-label={`Atalho do passo ${index + 1}`}
                      value={step.keys}
                      onChange={(e) => updateStep(step.uid, { keys: e.target.value })}
                    />
                    <input
                      type="number"
                      min={1}
                      max={50}
                      aria-label={`Repetições do passo ${index + 1}`}
                      value={step.repeat}
                      onChange={(e) => updateStep(step.uid, { repeat: Number(e.target.value) })}
                      style={{
                        minHeight: 36,
                        padding: "0 10px",
                        border: "1px solid var(--lf-line-strong)",
                        borderRadius: "var(--lf-radius-s)",
                        background: "var(--lf-ink-1)",
                      }}
                    />
                  </div>
                )}
                {step.type === "system" && (
                  <div style={{ display: "grid", gridTemplateColumns: step.systemAction === "volume_set" ? "1fr 110px" : "1fr", gap: 8 }}>
                    <Select<SystemAction>
                      label={`Ação do sistema no passo ${index + 1}`}
                      value={step.systemAction}
                      options={SYSTEM_ACTION_OPTIONS}
                      onChange={(systemAction) => updateStep(step.uid, { systemAction })}
                    />
                    {step.systemAction === "volume_set" && (
                      <input
                        type="number"
                        min={0}
                        max={100}
                        aria-label={`Volume (%) no passo ${index + 1}`}
                        value={step.volume}
                        onChange={(e) => updateStep(step.uid, { volume: Number(e.target.value) })}
                        style={{
                          minHeight: 36,
                          padding: "0 10px",
                          border: "1px solid var(--lf-line-strong)",
                          borderRadius: "var(--lf-radius-s)",
                          background: "var(--lf-ink-1)",
                        }}
                      />
                    )}
                  </div>
                )}
                {step.type === "window" && (
                  <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: 8 }}>
                    <Select<WindowAction>
                      label={`Ação da janela no passo ${index + 1}`}
                      value={step.windowAction}
                      options={WINDOW_ACTION_OPTIONS}
                      onChange={(windowAction) => updateStep(step.uid, { windowAction })}
                    />
                    <input
                      type="text"
                      placeholder="Título opcional (ex.: Chrome)"
                      aria-label={`Título da janela no passo ${index + 1}`}
                      value={step.windowTitle}
                      onChange={(e) => updateStep(step.uid, { windowTitle: e.target.value })}
                    />
                  </div>
                )}
                {step.type === "wait" && (
                  <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                    <input
                      type="number"
                      min={200}
                      max={10000}
                      step={100}
                      aria-label={`Tempo de espera em ms no passo ${index + 1}`}
                      value={step.waitMs}
                      onChange={(e) => updateStep(step.uid, { waitMs: Number(e.target.value) })}
                      style={{
                        width: 140,
                        minHeight: 36,
                        padding: "0 10px",
                        border: "1px solid var(--lf-line-strong)",
                        borderRadius: "var(--lf-radius-s)",
                        background: "var(--lf-ink-1)",
                      }}
                    />
                    <span className="hint">ms (200 a 10.000)</span>
                  </div>
                )}
              </div>
            ))}
          </div>
        </div>

        {error && <Status tone="bad" live>{error}</Status>}
      </div>
    </Dialog>
  );
}

interface AppRuleDialogProps {
  open: boolean;
  initial: AppRule | null;
  existingProcesses: string[];
  onSave: (rule: AppRule) => Promise<void>;
  onClose: () => void;
}

function AppRuleDialog({ open, initial, existingProcesses, onSave, onClose }: AppRuleDialogProps) {
  const processId = useId();
  const confirmId = useId();
  const styleId = useId();
  const [process, setProcess] = useState(initial?.process ?? "");
  const [confirmOverride, setConfirmOverride] = useState<"" | ConfirmPolicy>(initial?.confirmOverride ?? "");
  const [disableHotkey, setDisableHotkey] = useState(Boolean(initial?.disableHotkey));
  const [preferDictation, setPreferDictation] = useState(Boolean(initial?.preferDictation));
  const [dictationStyle, setDictationStyle] = useState<"" | DictationStyle>(initial?.dictationStyle ?? "");
  const [error, setError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);

  async function submit() {
    const clean = process.trim();
    if (!clean) return setError("Informe o nome do processo (ex.: code.exe ou valorant.exe).");
    const lower = clean.toLowerCase();
    const editingLower = initial?.process.toLowerCase();
    if (existingProcesses.some((p) => p.toLowerCase() === lower && p.toLowerCase() !== editingLower)) {
      return setError("Já existe uma regra para esse aplicativo.");
    }
    setSaving(true);
    try {
      await onSave({
        process: clean,
        confirmOverride: confirmOverride || null,
        disableHotkey,
        preferDictation,
        dictationStyle: dictationStyle || null,
      });
    } finally {
      setSaving(false);
    }
  }

  return (
    <Dialog
      open={open}
      onClose={onClose}
      title={initial ? `Editar regra: ${initial.process}` : "Nova regra por aplicativo"}
      subtitle="Personaliza confirmação, atalhos e ditado quando este programa estiver em foco."
      width="md"
      footer={
        <>
          <button type="button" onClick={onClose}>Cancelar</button>
          <button type="button" className="primary" disabled={saving} onClick={() => void submit()}>
            {saving ? "Salvando…" : "Salvar regra"}
          </button>
        </>
      }
    >
      <div style={{ display: "grid", gap: 14 }}>
        <div style={{ display: "grid", gap: 6 }}>
          <label htmlFor={processId} className="row-label">Executável / processo</label>
          <input
            id={processId}
            type="text"
            placeholder="Ex.: code.exe, outlook.exe, valorant.exe"
            value={process}
            onChange={(e) => { setProcess(e.target.value); setError(null); }}
          />
        </div>
        <Row label="Confirmação" htmlFor={confirmId}>
          <Select<"" | ConfirmPolicy>
            id={confirmId}
            value={confirmOverride}
            options={CONFIRM_OVERRIDE_OPTIONS}
            onChange={setConfirmOverride}
          />
        </Row>
        <Toggle
          label="Desativar atalho neste app"
          hint="Evita disparar o LowFly enquanto este programa estiver em primeiro plano."
          checked={disableHotkey}
          onChange={setDisableHotkey}
        />
        <Toggle
          label="Preferir ditado neste app"
          hint="Facilita ditar direto em editores de texto, chats ou e-mail."
          checked={preferDictation}
          onChange={setPreferDictation}
        />
        <Row label="Estilo de ditado" htmlFor={styleId}>
          <Select<"" | DictationStyle>
            id={styleId}
            value={dictationStyle}
            options={DICTATION_STYLE_OPTIONS}
            onChange={setDictationStyle}
          />
        </Row>
        {error && <Status tone="bad" live>{error}</Status>}
      </div>
    </Dialog>
  );
}

export function RoutinesSection() {
  const { config } = useStore();
  const routines = config!.routines ?? [];
  const appRules = config!.appRules ?? [];

  const [routineDialog, setRoutineDialog] = useState<{ open: boolean; initial: VoiceRoutine | null }>({
    open: false,
    initial: null,
  });
  const [routineToDelete, setRoutineToDelete] = useState<VoiceRoutine | null>(null);

  const [ruleDialog, setRuleDialog] = useState<{ open: boolean; initial: AppRule | null }>({
    open: false,
    initial: null,
  });
  const [ruleToDelete, setRuleToDelete] = useState<AppRule | null>(null);

  async function saveRoutine(next: VoiceRoutine) {
    const exists = routines.some((item) => item.id === next.id);
    const updated = exists ? routines.map((item) => (item.id === next.id ? next : item)) : [...routines, next];
    if (await update({ routines: updated })) {
      setRoutineDialog({ open: false, initial: null });
      pushToast("ok", exists ? "Rotina atualizada." : "Rotina criada.");
    }
  }

  async function confirmDeleteRoutine() {
    if (!routineToDelete) return;
    const updated = routines.filter((item) => item.id !== routineToDelete.id);
    if (await update({ routines: updated })) {
      pushToast("ok", `Rotina “${routineToDelete.name}” excluída.`);
    }
    setRoutineToDelete(null);
  }

  async function saveRule(next: AppRule) {
    const target = ruleDialog.initial?.process.toLowerCase();
    const exists = target !== undefined;
    const updated = exists
      ? appRules.map((item) => (item.process.toLowerCase() === target ? next : item))
      : [...appRules, next];
    if (await update({ appRules: updated })) {
      setRuleDialog({ open: false, initial: null });
      pushToast("ok", exists ? "Regra atualizada." : "Regra adicionada.");
    }
  }

  async function confirmDeleteRule() {
    if (!ruleToDelete) return;
    const updated = appRules.filter((item) => item.process !== ruleToDelete.process);
    if (await update({ appRules: updated })) {
      pushToast("ok", `Regra para ${ruleToDelete.process} excluída.`);
    }
    setRuleToDelete(null);
  }

  return (
    <>
      <section className="block">
        <div className="block-head">
          <h2>Rotinas de voz (sem IA)</h2>
          <button type="button" className="primary" onClick={() => setRoutineDialog({ open: true, initial: null })}>
            Nova rotina
          </button>
        </div>
        <p className="hint">
          Frases exatas que disparam sequências locais instantaneamente, sem chamar o modelo de IA.
        </p>

        {!routines.length ? (
          <div className="auth-card" style={{ marginTop: 12 }}>
            <p className="hint">Nenhuma rotina criada ainda. Crie uma para abrir apps, ajustar volume e janelas com uma frase curta.</p>
          </div>
        ) : (
          <ul className="data-list">
            {routines.map((routine) => (
              <li
                key={routine.id}
                style={{
                  display: "flex",
                  alignItems: "center",
                  justifyContent: "space-between",
                  gap: 12,
                  flexWrap: "wrap",
                  border: "1px solid var(--lf-line)",
                }}
              >
                <div style={{ display: "grid", gap: 3, minWidth: 0, flex: "1 1 240px" }}>
                  <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
                    <strong>{routine.name}</strong>
                    <span className="tag">“{routine.trigger}”</span>
                    <span className="tag">{routine.steps.length} {routine.steps.length === 1 ? "passo" : "passos"}</span>
                  </div>
                  <span className="hint">
                    {routine.steps.map(summarizeStep).join(" → ")}
                  </span>
                </div>
                <div style={{ display: "flex", alignItems: "center", gap: 8, flex: "none" }}>
                  <input
                    className="switch"
                    type="checkbox"
                    role="switch"
                    aria-label={`Ativar rotina ${routine.name}`}
                    checked={routine.enabled}
                    onChange={(e) => {
                      const next = routines.map((item) =>
                        item.id === routine.id ? { ...item, enabled: e.target.checked } : item,
                      );
                      void update({ routines: next });
                    }}
                  />
                  <button type="button" onClick={() => setRoutineDialog({ open: true, initial: routine })}>
                    Editar
                  </button>
                  <button type="button" className="danger" onClick={() => setRoutineToDelete(routine)}>
                    Excluir
                  </button>
                </div>
              </li>
            ))}
          </ul>
        )}
      </section>

      <section className="block">
        <div className="block-head">
          <h2>Regras por aplicativo</h2>
          <button type="button" onClick={() => setRuleDialog({ open: true, initial: null })}>
            Nova regra
          </button>
        </div>
        <p className="hint">
          Sobrescreve confirmação, atalhos e estilo de ditado quando um programa específico estiver em foco.
        </p>

        {!appRules.length ? (
          <div className="auth-card" style={{ marginTop: 12 }}>
            <p className="hint">Nenhuma regra configurada. Ex.: desativar atalho em jogos ou preferir ditado de e-mail no Outlook.</p>
          </div>
        ) : (
          <ul className="data-list">
            {appRules.map((rule) => {
              const badges = [
                rule.confirmOverride ? CONFIRM_LABELS[rule.confirmOverride] : null,
                rule.disableHotkey ? "Atalho desativado" : null,
                rule.preferDictation ? "Prefere ditado" : null,
                rule.dictationStyle ? DICTATION_LABELS[rule.dictationStyle] : null,
              ].filter((b): b is string => !!b);
              return (
                <li
                  key={rule.process}
                  style={{
                    display: "flex",
                    alignItems: "center",
                    justifyContent: "space-between",
                    gap: 12,
                    flexWrap: "wrap",
                    border: "1px solid var(--lf-line)",
                  }}
                >
                  <div style={{ display: "grid", gap: 3, minWidth: 0, flex: "1 1 240px" }}>
                    <strong className="path">{rule.process}</strong>
                    <span className="hint">
                      {badges.length ? badges.join(" · ") : "Usa todas as configurações globais."}
                    </span>
                  </div>
                  <div style={{ display: "flex", alignItems: "center", gap: 8, flex: "none" }}>
                    <button type="button" onClick={() => setRuleDialog({ open: true, initial: rule })}>
                      Editar
                    </button>
                    <button type="button" className="danger" onClick={() => setRuleToDelete(rule)}>
                      Excluir
                    </button>
                  </div>
                </li>
              );
            })}
          </ul>
        )}
      </section>

      {routineDialog.open && (
        <RoutineDialog
          key={routineDialog.initial?.id ?? "new-routine"}
          open
          initial={routineDialog.initial}
          onSave={saveRoutine}
          onClose={() => setRoutineDialog({ open: false, initial: null })}
        />
      )}

      {ruleDialog.open && (
        <AppRuleDialog
          key={ruleDialog.initial?.process ?? "new-rule"}
          open
          initial={ruleDialog.initial}
          existingProcesses={appRules.map((item) => item.process)}
          onSave={saveRule}
          onClose={() => setRuleDialog({ open: false, initial: null })}
        />
      )}

      <ConfirmDialog
        open={routineToDelete !== null}
        title="Excluir rotina?"
        message={
          routineToDelete
            ? `A rotina “${routineToDelete.name}” e seus passos serão removidos.`
            : ""
        }
        confirmLabel="Excluir"
        cancelLabel="Cancelar"
        danger
        onConfirm={() => void confirmDeleteRoutine()}
        onCancel={() => setRoutineToDelete(null)}
      />

      <ConfirmDialog
        open={ruleToDelete !== null}
        title="Excluir regra por aplicativo?"
        message={
          ruleToDelete
            ? `A regra para ${ruleToDelete.process} será removida e voltará ao comportamento padrão.`
            : ""
        }
        confirmLabel="Excluir"
        cancelLabel="Cancelar"
        danger
        onConfirm={() => void confirmDeleteRule()}
        onCancel={() => setRuleToDelete(null)}
      />
    </>
  );
}
