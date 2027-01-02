import { useEffect, useState } from "react";
import { Dialog } from "../shared/Dialog.tsx";
import { inTauri, shell } from "../shared/bridge.ts";
import type { UpdateInfo } from "../shared/types.ts";
import { pushToast } from "./store.ts";

const CHECK_EVENT = "lowfly:check-updates";

export function requestUpdateCheck() {
  window.dispatchEvent(new Event(CHECK_EVENT));
}

function errorText(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

function readableNotes(markdown: string): string {
  const notes = markdown
    .replace(/^\s*#{1,6}\s*/gm, "")
    .replace(/^\s*[-*]\s+/gm, "• ")
    .replace(/`([^`]+)`/g, "$1")
    .trim();
  return notes || "Esta versão não trouxe notas de lançamento.";
}

export function UpdatePromptHost() {
  const [currentVersion, setCurrentVersion] = useState("");
  const [update, setUpdate] = useState<UpdateInfo | null>(null);
  const [installing, setInstalling] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (!inTauri) return;
    let alive = true;

    async function check(manual: boolean) {
      try {
        const result = await shell.updateCheck(manual);
        if (!alive) return;
        setCurrentVersion(result.currentVersion);
        setError(null);
        if (result.update) {
          setUpdate(result.update);
        } else if (manual) {
          pushToast("ok", `Você já está na versão mais recente (${result.currentVersion}).`);
        }
      } catch (cause) {
        if (!alive) return;
        const message = errorText(cause);
        if (manual) pushToast("error", `Não consegui verificar atualizações: ${message}`);
        else if (!message.includes("Somente local")) void shell.log("warn", `update check: ${message}`);
      }
    }

    void check(false);
    const onManualCheck = () => void check(true);
    window.addEventListener(CHECK_EVENT, onManualCheck);
    return () => {
      alive = false;
      window.removeEventListener(CHECK_EVENT, onManualCheck);
    };
  }, []);

  async function ignoreVersion() {
    if (!update) return;
    try {
      await shell.updateDismiss(update.version);
      setUpdate(null);
      setError(null);
    } catch (cause) {
      setError(errorText(cause));
    }
  }

  async function install() {
    if (!update || installing) return;
    setInstalling(true);
    setError(null);
    try {
      await shell.updateInstall(update.version);
    } catch (cause) {
      setInstalling(false);
      setError(errorText(cause));
    }
  }

  return (
    <Dialog
      open={update !== null}
      onClose={() => {
        setUpdate(null);
        setError(null);
      }}
      title={`Nova versão: ${update?.version ?? ""}`}
      subtitle={`Você está na versão ${currentVersion || "atual"}. Quer instalar a versão mais recente?`}
      width="lg"
      className="update-dialog"
      footer={
        <>
          <button type="button" className="link" disabled={installing} onClick={() => void ignoreVersion()}>
            Ignorar esta versão
          </button>
          <button type="button" disabled={installing} onClick={() => setUpdate(null)}>
            Depois
          </button>
          <button type="button" className="primary" disabled={installing} onClick={() => void install()}>
            {installing ? "Baixando instalador…" : "Baixar e instalar"}
          </button>
        </>
      }
    >
      {update && (
        <>
          <p className="update-installer-note">
            O instalador oficial ({(update.installerSize / (1024 * 1024)).toFixed(1)} MB) será conferido por SHA-256 antes de abrir.
            O LowFly fechará para concluir a instalação.
          </p>
          <h2 className="update-notes-title">O que mudou</h2>
          <div className="update-notes" role="document" aria-label={`Notas da versão ${update.version}`}>
            {readableNotes(update.notes)}
          </div>
          {installing && <p className="update-progress" role="status">Baixando e conferindo o instalador oficial…</p>}
          {error && <p className="update-error" role="alert">{error}</p>}
          <button type="button" className="link update-release-link" onClick={() => void shell.openExternal(update.releaseUrl)}>
            Ver notas completas no GitHub
          </button>
        </>
      )}
    </Dialog>
  );
}
