import { useState, type KeyboardEvent } from "react";
import { refreshInfo, update, useStore } from "./store.ts";
import { keyLabel, Keys, Status } from "./ui.tsx";

const MODIFIERS = ["Control", "Alt", "Shift", "Meta", "AltGraph"];
const TAKEN = new Set([
  "Ctrl+C", "Ctrl+V", "Ctrl+X", "Ctrl+Z", "Ctrl+Y", "Ctrl+A", "Ctrl+S", "Ctrl+T", "Ctrl+W", "Ctrl+F", "Ctrl+P",
  "Ctrl+N", "Ctrl+O", "Ctrl+R", "Ctrl+Enter", "Ctrl+Home", "Ctrl+End", "Ctrl+ArrowLeft", "Ctrl+ArrowRight", "Ctrl+Alt+Delete",
  "Alt+F4", "Alt+Tab", "Ctrl+Tab", "Ctrl+Shift+Tab", "Alt+Space",
]);
const NAMED = new Set([
  "Space", "Tab", "Enter", "Insert", "Delete", "Home", "End", "PageUp", "PageDown",
  "ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight",
]);

function keyName(code: string): string | null {
  const plain = /^Key([A-Z])$/.exec(code) ?? /^Digit(\d)$/.exec(code) ?? /^(F\d{1,2})$/.exec(code);
  return plain?.[1] ?? (NAMED.has(code) ? code : null);
}

function held(e: KeyboardEvent): string[] {
  return [e.ctrlKey && "Ctrl", e.altKey && "Alt", e.shiftKey && "Shift"].filter((k): k is string => !!k);
}

export function HotkeyRecorder() {
  const { config, info } = useStore();
  const [recording, setRecording] = useState(false);
  const [partial, setPartial] = useState("");
  const [problem, setProblem] = useState<string | null>(null);

  async function onKeyDown(e: KeyboardEvent) {
    if (!recording) return;
    // Plain Tab leaves the field, as everywhere else.
    if (e.key === "Tab" && !e.ctrlKey && !e.altKey) return;
    e.preventDefault();
    e.stopPropagation();
    if (e.repeat) return;
    if (e.key === "Escape") return finish();
    const mods = held(e);
    setPartial(mods.join("+"));
    if (e.metaKey) return setProblem("A tecla Windows é reservada pelo sistema. Use Ctrl, Alt ou Shift.");
    if (MODIFIERS.includes(e.key)) return;
    const key = keyName(e.code);
    if (!key) return setProblem("Essa tecla não serve. Tente uma letra, um número, Espaço ou F1 a F12.");
    if (!/^F\d/.test(key) && !mods.some((m) => m !== "Shift")) {
      return setProblem("Segure Ctrl ou Alt junto, senão o atalho dispara enquanto você digita.");
    }
    const combo = [...mods, key].join("+");
    if (TAKEN.has(combo)) return setProblem(`${combo.split("+").map(keyLabel).join("+")} já faz outra coisa no Windows. Tente outra combinação.`);
    finish();
    if (await update({ hotkey: combo })) await refreshInfo();
  }

  function finish() {
    setRecording(false);
    setPartial("");
    setProblem(null);
  }

  return (
    <div className="hotkey">
      <button
        type="button"
        className={recording ? "recorder on" : "recorder"}
        aria-label={recording ? "Aperte a nova combinação. Esc cancela." : `Atalho: ${config!.hotkey.split("+").map(keyLabel).join("+")}. Trocar.`}
        onClick={() => setRecording(true)}
        onKeyDown={(e) => void onKeyDown(e)}
        onKeyUp={(e) => recording && setPartial(held(e).join("+"))}
        onBlur={finish}
      >
        {recording ? (
          partial ? <><Keys combo={partial} /> <span>+ ...</span></> : <span>Aperte a combinação</span>
        ) : (
          <><Keys combo={config!.hotkey} /><span className="recorder-action">Trocar</span></>
        )}
      </button>
      {recording && !problem && <p className="hint">Esc cancela.</p>}
      {problem && <Status tone="warn" live>{problem}</Status>}
      {!recording && info?.hotkeyError && (
        <Status tone="bad" live>{info.hotkeyError}</Status>
      )}
    </div>
  );
}
