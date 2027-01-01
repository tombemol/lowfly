import { useState, type KeyboardEvent } from "react";
import { refreshInfo, update, useStore } from "./store.ts";
import { keyLabel, Keys, Status } from "./ui.tsx";

const MODIFIERS = new Set(["Control", "Alt", "Shift", "Meta", "AltGraph"]);
const TAKEN = new Set([
  "Ctrl+C", "Ctrl+V", "Ctrl+X", "Ctrl+Z", "Ctrl+Y", "Ctrl+A", "Ctrl+S", "Ctrl+T", "Ctrl+W", "Ctrl+F", "Ctrl+P",
  "Ctrl+N", "Ctrl+O", "Ctrl+R", "Ctrl+Enter", "Ctrl+Home", "Ctrl+End", "Ctrl+ArrowLeft", "Ctrl+ArrowRight", "Ctrl+Alt+Delete",
  "Alt+F4", "Alt+Tab", "Ctrl+Tab", "Ctrl+Shift+Tab", "Alt+Space",
]);
const NAMED = new Set([
  "Space", "Tab", "Enter", "Insert", "Delete", "Home", "End", "PageUp", "PageDown",
  "ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight",
]);
const STANDALONE_MOD_CODES: Record<string, string> = {
  AltRight: "RightAlt",
  AltLeft: "LeftAlt",
  ControlRight: "RightCtrl",
  ControlLeft: "LeftCtrl",
  ShiftRight: "RightShift",
  ShiftLeft: "LeftShift",
};

export interface HotkeyConflict {
  label: string;
  combo: string;
}

export interface HotkeyRecorderProps {
  /** Controlled shortcut string (e.g. "Ctrl+Space" or "" when unset). Defaults to config.hotkey. */
  value?: string;
  /** Accessible name prefix for the recorder button. */
  label?: string;
  /** Show a button to clear this optional shortcut (sets value to ""). */
  allowClear?: boolean;
  /** Allow single side-specific modifier keys such as RightAlt (useful for Push-to-Talk). */
  allowModifierOnly?: boolean;
  /** Other shortcuts in LowFly to check for collisions. */
  conflictWith?: HotkeyConflict[];
  /** Explicit registration error message. Defaults to info.hotkeyError in uncontrolled mode. */
  error?: string | null;
  /** Called with the recorded shortcut string (or "" when cleared). Defaults to updating config.hotkey. */
  onChange?: (combo: string) => void | Promise<unknown>;
}

function keyName(code: string): string | null {
  const plain = /^Key([A-Z])$/.exec(code) ?? /^Digit(\d)$/.exec(code) ?? /^(F\d{1,2})$/.exec(code);
  return plain?.[1] ?? (NAMED.has(code) ? code : null);
}

function held(e: KeyboardEvent): string[] {
  return [e.ctrlKey && "Ctrl", e.altKey && "Alt", e.shiftKey && "Shift"].filter((k): k is string => !!k);
}

function formatCombo(combo: string): string {
  return combo.split("+").map((part) => {
    if (part === "RightAlt") return "Alt Direito";
    if (part === "LeftAlt") return "Alt Esquerdo";
    if (part === "RightCtrl") return "Ctrl Direito";
    if (part === "LeftCtrl") return "Ctrl Esquerdo";
    if (part === "RightShift") return "Shift Direito";
    if (part === "LeftShift") return "Shift Esquerdo";
    return keyLabel(part);
  }).join("+");
}

function findConflict(combo: string, conflictWith: HotkeyConflict[] | undefined): HotkeyConflict | null {
  if (!conflictWith?.length || !combo) return null;
  const target = combo.trim().toLowerCase();
  return conflictWith.find((item) => item.combo.trim().toLowerCase() === target) ?? null;
}

export function HotkeyRecorder({
  value,
  label = "Atalho",
  allowClear = false,
  allowModifierOnly = false,
  conflictWith,
  error,
  onChange,
}: HotkeyRecorderProps) {
  const { config, info } = useStore();
  const controlled = value !== undefined || onChange !== undefined;
  const current = (value ?? config?.hotkey ?? "").trim();
  const shownError = controlled ? error ?? null : (error ?? info?.hotkeyError ?? null);

  const [recording, setRecording] = useState(false);
  const [partial, setPartial] = useState("");
  const [pendingSoloMod, setPendingSoloMod] = useState<string | null>(null);
  const [problem, setProblem] = useState<string | null>(null);

  async function commit(combo: string) {
    finish();
    if (onChange) {
      await onChange(combo);
      return;
    }
    if (await update({ hotkey: combo })) await refreshInfo();
  }

  function finish() {
    setRecording(false);
    setPartial("");
    setPendingSoloMod(null);
    setProblem(null);
  }

  function checkAndCommit(combo: string) {
    if (TAKEN.has(combo)) {
      setProblem(`${formatCombo(combo)} já é usado pelo Windows. Escolha outra combinação.`);
      return;
    }
    const conflict = findConflict(combo, conflictWith);
    if (conflict) {
      setProblem(`${formatCombo(combo)} já está em uso em "${conflict.label}". Escolha outro atalho.`);
      return;
    }
    void commit(combo);
  }

  function onKeyDown(e: KeyboardEvent) {
    if (!recording) return;
    // Plain Tab leaves the field, as everywhere else.
    if (e.key === "Tab" && !e.ctrlKey && !e.altKey) return;
    e.preventDefault();
    e.stopPropagation();
    if (e.repeat) return;
    if (e.key === "Escape") {
      finish();
      return;
    }

    const mods = held(e);
    setPartial(mods.join("+"));
    if (e.metaKey) {
      setPendingSoloMod(null);
      setProblem("A tecla Windows é reservada pelo sistema. Use Ctrl, Alt ou Shift.");
      return;
    }
    if (MODIFIERS.has(e.key)) {
      const solo = allowModifierOnly ? STANDALONE_MOD_CODES[e.code] ?? null : null;
      setPendingSoloMod(solo && mods.length === 1 ? solo : null);
      setProblem(null);
      return;
    }

    setPendingSoloMod(null);
    const key = keyName(e.code);
    if (!key) {
      setProblem("Essa tecla não serve. Tente uma letra, número, Espaço ou F1 a F12.");
      return;
    }
    if (!/^F\d/.test(key) && !mods.some((m) => m !== "Shift")) {
      setProblem("Segure Ctrl ou Alt junto, senão o atalho dispara enquanto você digita.");
      return;
    }
    checkAndCommit([...mods, key].join("+"));
  }

  function onKeyUp(e: KeyboardEvent) {
    if (!recording) return;
    if (pendingSoloMod && STANDALONE_MOD_CODES[e.code] === pendingSoloMod) {
      const solo = pendingSoloMod;
      setPendingSoloMod(null);
      checkAndCommit(solo);
      return;
    }
    setPartial(held(e).join("+"));
  }

  const passiveConflict = !recording && current ? findConflict(current, conflictWith) : null;

  return (
    <div className="hotkey">
      <div style={{ display: "inline-flex", alignItems: "center", gap: 6, flexWrap: "wrap", justifyContent: "flex-end" }}>
        <button
          type="button"
          className={recording ? "recorder on" : "recorder"}
          aria-label={
            recording
              ? `Gravando ${label}. Aperte a nova combinação. Esc cancela.`
              : current
                ? `${label}: ${formatCombo(current)}. Trocar.`
                : `${label}: sem atalho definido. Definir.`
          }
          onClick={() => {
            setProblem(null);
            setPendingSoloMod(null);
            setPartial("");
            setRecording(true);
          }}
          onKeyDown={onKeyDown}
          onKeyUp={onKeyUp}
          onBlur={finish}
        >
          {recording ? (
            partial ? <><Keys combo={partial} /> <span>+ …</span></> : <span>Aperte a combinação</span>
          ) : current ? (
            <>
              <Keys combo={formatCombo(current)} />
              <span className="recorder-action">Trocar</span>
            </>
          ) : (
            <span className="recorder-action">Sem atalho · Definir</span>
          )}
        </button>
        {allowClear && current && !recording && (
          <button
            type="button"
            className="link"
            aria-label={`Limpar ${label}`}
            onClick={() => void commit("")}
          >
            Limpar
          </button>
        )}
      </div>
      {recording && !problem && (
        <p className="hint">
          {allowModifierOnly ? "Aperte uma combinação ou solte Alt/Ctrl/Shift direito. Esc cancela." : "Esc cancela."}
        </p>
      )}
      {problem && <Status tone="warn" live>{problem}</Status>}
      {!recording && !problem && passiveConflict && (
        <Status tone="warn" live>Conflita com “{passiveConflict.label}”.</Status>
      )}
      {!recording && shownError && (
        <Status tone="bad" live>{shownError}</Status>
      )}
    </div>
  );
}
