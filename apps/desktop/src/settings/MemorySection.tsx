import { useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import { inTauri } from "../shared/bridge.ts";
import { Dialog } from "../shared/Dialog.tsx";
import { formatDateTimePtBr } from "../shared/format.ts";
import type { VaultHit, VaultNote } from "../shared/types.ts";
import {
  deleteVaultNote,
  openVault,
  pickVaultFolder,
  pinVaultNote,
  readVaultNote,
  refreshVault,
  saveVaultNote,
  searchVault,
  update,
  updateVaultNote,
  useDefaultVault,
  useStore,
} from "./store.ts";
import { ConfirmDialog, Icon, Status, Toggle } from "./ui.tsx";

function StarIcon({ filled }: { filled: boolean }) {
  return (
    <svg
      className="icon"
      width="16"
      height="16"
      viewBox="0 0 24 24"
      aria-hidden="true"
      style={{
        fill: filled ? "var(--lf-signal)" : "none",
        stroke: filled ? "var(--lf-signal)" : "currentColor",
      }}
    >
      <path d="m12 3.2 2.7 5.5 6.1.9-4.4 4.3 1 6.1-5.4-2.9-5.4 2.9 1-6.1-4.4-4.3 6.1-.9Z" />
    </svg>
  );
}

interface NoteDialogProps {
  open: boolean;
  initial: VaultNote | null;
  onSave: (title: string, tags: string[], content: string) => Promise<boolean>;
  onClose: () => void;
}

function NoteDialog({ open, initial, onSave, onClose }: NoteDialogProps) {
  const titleId = useId();
  const tagsId = useId();
  const contentId = useId();
  const [title, setTitle] = useState(initial?.title ?? "");
  const [tagsRaw, setTagsRaw] = useState(initial?.tags.join(", ") ?? "");
  const [content, setContent] = useState(initial?.content ?? "");
  const [error, setError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);

  async function submit() {
    const cleanTitle = title.trim();
    const cleanContent = content.trim();
    if (!cleanTitle) return setError("Informe um título para a nota.");
    if (!cleanContent) return setError("Escreva o conteúdo em Markdown.");
    const tags = tagsRaw
      .split(",")
      .map((tag) => tag.trim().replace(/^#/, ""))
      .filter(Boolean);
    setSaving(true);
    setError(null);
    try {
      const ok = await onSave(cleanTitle, tags, content);
      if (!ok) setError("Não consegui salvar a nota na Vault.");
    } finally {
      setSaving(false);
    }
  }

  return (
    <Dialog
      open={open}
      onClose={onClose}
      title={initial ? "Editar nota" : "Nova nota"}
      subtitle={initial ? initial.relativePath : "Salva como arquivo Markdown local na sua Vault do Obsidian."}
      width="lg"
      footer={
        <>
          <button type="button" onClick={onClose}>Cancelar</button>
          <button type="button" className="primary" disabled={saving} onClick={() => void submit()}>
            {saving ? "Salvando…" : "Salvar nota"}
          </button>
        </>
      }
    >
      <div style={{ display: "grid", gap: 12 }}>
        <div style={{ display: "grid", gap: 6 }}>
          <label htmlFor={titleId} className="row-label">Título</label>
          <input
            id={titleId}
            type="text"
            placeholder="Ex.: Preferências de trabalho"
            value={title}
            onChange={(e) => { setTitle(e.target.value); setError(null); }}
          />
        </div>
        <div style={{ display: "grid", gap: 6 }}>
          <label htmlFor={tagsId} className="row-label">Tags (separadas por vírgula)</label>
          <input
            id={tagsId}
            type="text"
            placeholder="Ex.: rotina, navegador, projeto"
            value={tagsRaw}
            onChange={(e) => setTagsRaw(e.target.value)}
          />
        </div>
        <div style={{ display: "grid", gap: 6 }}>
          <label htmlFor={contentId} className="row-label">Conteúdo (Markdown)</label>
          <textarea
            id={contentId}
            rows={10}
            placeholder="Escreva lembranças, atalhos ou preferências que o LowFly deve consultar…"
            value={content}
            onChange={(e) => { setContent(e.target.value); setError(null); }}
            style={{ fontFamily: "var(--lf-font-mono)", fontSize: 13 }}
          />
        </div>
        {error && <Status tone="bad" live>{error}</Status>}
      </div>
    </Dialog>
  );
}

interface ListedNote {
  relativePath: string;
  title: string;
  snippet?: string;
  updatedAt?: number;
}

export function MemorySection() {
  const { config, vault, vaultNotes, vaultSearchStatus, vaultSearchError } = useStore();
  const vaultPath = vault?.path ?? null;
  const vaultPathRef = useRef(vaultPath);
  const vaultGeneration = useRef(0);
  const [query, setQuery] = useState("");
  const [hits, setHits] = useState<VaultHit[]>([]);
  const [selected, setSelected] = useState<VaultNote | null>(null);
  const [loadingNote, setLoadingNote] = useState(false);
  const [editor, setEditor] = useState<{ open: boolean; initial: VaultNote | null }>({ open: false, initial: null });
  const [noteToDelete, setNoteToDelete] = useState<{ relativePath: string; title: string } | null>(null);

  const pinnedSet = new Set(config?.pinnedNotes ?? []);

  useEffect(() => {
    void refreshVault();
  }, []);

  useLayoutEffect(() => {
    vaultPathRef.current = vaultPath;
    vaultGeneration.current += 1;
    setQuery("");
    setHits([]);
    setSelected(null);
    setLoadingNote(false);
    setEditor({ open: false, initial: null });
    setNoteToDelete(null);
    void searchVault("");
  }, [vaultPath]);

  useEffect(() => {
    if (!query.trim() || !inTauri) {
      setHits([]);
      void searchVault("");
      return;
    }
    let active = true;
    const timer = window.setTimeout(() => {
      void searchVault(query).then((result) => {
        if (active && result) setHits(result);
      });
    }, 180);
    return () => {
      active = false;
      window.clearTimeout(timer);
    };
  }, [query]);

  async function openPreview(relativePath: string) {
    const generation = vaultGeneration.current;
    setLoadingNote(true);
    try {
      const note = await readVaultNote(relativePath);
      if (generation !== vaultGeneration.current || vaultPathRef.current !== vaultPath) return;
      if (note) setSelected(note);
    } finally {
      if (generation === vaultGeneration.current) setLoadingNote(false);
    }
  }

  async function openEditFor(relativePath: string) {
    const generation = vaultGeneration.current;
    setLoadingNote(true);
    try {
      const note = await readVaultNote(relativePath);
      if (generation !== vaultGeneration.current || vaultPathRef.current !== vaultPath) return;
      if (note) {
        setSelected(note);
        setEditor({ open: true, initial: note });
      }
    } finally {
      if (generation === vaultGeneration.current) setLoadingNote(false);
    }
  }

  async function handleSave(title: string, tags: string[], content: string): Promise<boolean> {
    const generation = vaultGeneration.current;
    const editing = editor.initial;
    const saved = editing
      ? await updateVaultNote(editing.relativePath, title, content, tags)
      : await saveVaultNote(title, content, tags);
    if (!saved) return false;
    if (generation !== vaultGeneration.current || vaultPathRef.current !== vaultPath) return true;
    setEditor({ open: false, initial: null });
    await refreshVault();
    if (generation !== vaultGeneration.current || vaultPathRef.current !== vaultPath) return true;
    if (query.trim()) {
      const refreshed = await searchVault(query);
      if (generation !== vaultGeneration.current || vaultPathRef.current !== vaultPath) return true;
      if (refreshed) setHits(refreshed);
    }
    const freshNote = await readVaultNote(saved.relativePath);
    if (generation === vaultGeneration.current && vaultPathRef.current === vaultPath && freshNote) setSelected(freshNote);
    return true;
  }

  async function handleConfirmDelete() {
    if (!noteToDelete) return;
    const target = noteToDelete.relativePath;
    const ok = await deleteVaultNote(target);
    setNoteToDelete(null);
    if (!ok) return;
    if (selected?.relativePath === target) setSelected(null);
    await refreshVault();
    if (query.trim()) {
      const refreshed = await searchVault(query);
      if (refreshed) setHits(refreshed);
    }
  }

  async function handleTogglePin(relativePath: string) {
    const nextPinned = !pinnedSet.has(relativePath);
    await pinVaultNote(relativePath, nextPinned);
    if (selected?.relativePath === relativePath) {
      setSelected((prev) => (prev ? { ...prev, pinned: nextPinned } : prev));
    }
  }

  const displayedNotes: ListedNote[] = query.trim()
    ? hits.map((hit) => ({ relativePath: hit.relativePath, title: hit.title, snippet: hit.snippet }))
    : (vaultNotes?.recentNotes ?? []).map((note) => ({
        relativePath: note.relativePath,
        title: note.title,
        updatedAt: note.updatedAt,
      }));

  // Keep pinned notes easy to find at the top of recent notes.
  const orderedNotes = query.trim()
    ? displayedNotes
    : [...displayedNotes].sort((a, b) => Number(pinnedSet.has(b.relativePath)) - Number(pinnedSet.has(a.relativePath)));

  return (
    <>
      {vault?.isBroadFolder && (
        <section
          role="alert"
          style={{
            display: "flex",
            flexWrap: "wrap",
            alignItems: "center",
            justifyContent: "space-between",
            gap: 12,
            padding: 14,
            marginBottom: 16,
            borderRadius: "var(--lf-radius-m)",
            border: "1px solid var(--lf-warn-line)",
            background: "var(--lf-warn-soft)",
          }}
        >
          <div style={{ display: "flex", alignItems: "flex-start", gap: 10, minWidth: 0, flex: "1 1 280px" }}>
            <span style={{ color: "var(--lf-warn)", flex: "none", marginTop: 2 }}>
              <Icon name="alert" size={18} />
            </span>
            <div style={{ display: "grid", gap: 3 }}>
              <strong style={{ color: "var(--lf-text)" }}>Pasta ampla detectada</strong>
              <span className="hint" style={{ color: "var(--lf-text)" }}>
                Esta pasta ({vault.path}) pode conter arquivos pessoais fora da memória do LowFly. Recomendamos usar a pasta dedicada para evitar indexar documentos sensíveis.
              </span>
            </div>
          </div>
          <button type="button" className="primary" onClick={() => void useDefaultVault()}>
            Mudar para LowFly Vault
          </button>
        </section>
      )}

      <section className="block">
        <div className="block-head">
          <h2>Memória persistente</h2>
          <Status tone={vault?.isObsidianVault || vault?.exists ? "ok" : "idle"}>
            {vault?.isObsidianVault ? "Obsidian detectado" : vault?.exists ? "Vault ativa" : "Preparando Vault"}
          </Status>
        </div>
        <p className="hint">O LowFly guarda lembranças úteis em arquivos Markdown locais, dentro da sua Vault.</p>
        <p className="path vault-path">{vault?.path ?? config?.vaultPath ?? "Documentos\\LowFly Vault"}</p>
        <p className="hint">
          {vault?.noteCount ?? vaultNotes?.recentNotes.length ?? 0} notas · {pinnedSet.size} fixadas
        </p>
        <div className="action-row">
          <button type="button" onClick={() => void pickVaultFolder()}>Trocar pasta</button>
          <button type="button" disabled={Boolean(vault?.isDefault)} onClick={() => void useDefaultVault()}>
            Usar padrão
          </button>
          <button type="button" onClick={() => void openVault(false)}>Abrir pasta</button>
          <button type="button" onClick={() => void openVault(true)}>Abrir no Obsidian</button>
        </div>
        <div style={{ marginTop: 14 }}>
          <Toggle
            label="Memória persistente"
            hint="Permite ao LowFly consultar e salvar lembranças entre sessões."
            checked={config?.memoryEnabled ?? false}
            onChange={(memoryEnabled) => void update({ memoryEnabled })}
          />
        </div>
      </section>

      <section className="block">
        <div className="block-head">
          <h2>Notas da Vault</h2>
          <button type="button" className="primary" disabled={!inTauri} onClick={() => setEditor({ open: true, initial: null })}>
            Nova nota
          </button>
        </div>
        <label className="sr" htmlFor="vault-search">Buscar notas</label>
        <input
          id="vault-search"
          type="text"
          placeholder="Buscar por título, conteúdo ou tag…"
          value={query}
          onChange={(event) => setQuery(event.target.value)}
        />

        {query.trim() ? (
          <>
            {vaultSearchStatus === "loading" && <p className="hint search-state">Buscando…</p>}
            {vaultSearchStatus === "empty" && <p className="hint search-state">Nenhuma nota encontrada.</p>}
            {vaultSearchStatus === "error" && (
              <div className="stack" style={{ marginTop: 10 }}>
                <Status tone="bad">Erro ao buscar: {vaultSearchError}</Status>
                <div className="action-row">
                  <button type="button" onClick={() => void searchVault(query).then((result) => { if (result) setHits(result); })}>
                    Tentar novamente
                  </button>
                  <button type="button" onClick={() => void openVault(false)}>Abrir pasta</button>
                </div>
              </div>
            )}
          </>
        ) : (
          <h3 className="subhead">Notas recentes</h3>
        )}

        <ul className="data-list">
          {orderedNotes.map((note) => {
            const isPinned = pinnedSet.has(note.relativePath);
            const isSelected = selected?.relativePath === note.relativePath;
            return (
              <li
                key={note.relativePath}
                style={{
                  display: "flex",
                  alignItems: "center",
                  justifyContent: "space-between",
                  gap: 10,
                  flexWrap: "wrap",
                  border: `1px solid ${isSelected ? "var(--lf-signal-line)" : "var(--lf-line)"}`,
                  background: isSelected ? "var(--lf-ink-3)" : "var(--lf-ink-1)",
                }}
              >
                <button
                  type="button"
                  onClick={() => void openPreview(note.relativePath)}
                  style={{
                    flex: "1 1 220px",
                    minWidth: 0,
                    display: "grid",
                    justifyItems: "start",
                    gap: 2,
                    padding: "4px 6px",
                    border: 0,
                    background: "none",
                    textAlign: "left",
                    whiteSpace: "normal",
                  }}
                >
                  <strong>{note.title}</strong>
                  <span className="hint" style={{ fontSize: "var(--lf-size-s)" }}>
                    {note.relativePath}
                    {note.updatedAt !== undefined ? ` · ${formatDateTimePtBr(note.updatedAt)}` : ""}
                  </span>
                  {note.snippet && <span className="hint">{note.snippet}</span>}
                </button>
                <div style={{ display: "flex", alignItems: "center", gap: 6, flex: "none" }}>
                  <button
                    type="button"
                    aria-label={isPinned ? `Desafixar ${note.title}` : `Fixar ${note.title}`}
                    aria-pressed={isPinned}
                    onClick={() => void handleTogglePin(note.relativePath)}
                    style={{ minHeight: 32, padding: "0 8px", display: "inline-flex", alignItems: "center" }}
                  >
                    <StarIcon filled={isPinned} />
                  </button>
                  <button type="button" disabled={!inTauri} onClick={() => void openEditFor(note.relativePath)}>
                    Editar
                  </button>
                  <button
                    type="button"
                    className="danger"
                    disabled={!inTauri}
                    onClick={() => setNoteToDelete({ relativePath: note.relativePath, title: note.title })}
                  >
                    Excluir
                  </button>
                </div>
              </li>
            );
          })}
          {!orderedNotes.length && !query.trim() && (
            <li className="hint">As notas recentes aparecerão aqui.</li>
          )}
        </ul>
      </section>

      {(loadingNote || selected) && (
        <section className="block">
          {loadingNote && !selected ? (
            <Status tone="busy">Carregando nota…</Status>
          ) : selected ? (
            <div style={{ display: "grid", gap: 10 }}>
              <div className="block-head" style={{ marginBottom: 0 }}>
                <div>
                  <h2>{selected.title}</h2>
                  <p className="hint path">
                    {selected.relativePath} · {formatDateTimePtBr(selected.updatedAt)}
                  </p>
                </div>
                <div className="action-row" style={{ marginTop: 0 }}>
                  <button
                    type="button"
                    aria-pressed={pinnedSet.has(selected.relativePath)}
                    onClick={() => void handleTogglePin(selected.relativePath)}
                    className="with-icon"
                  >
                    <StarIcon filled={pinnedSet.has(selected.relativePath)} />
                    {pinnedSet.has(selected.relativePath) ? "Fixada" : "Fixar"}
                  </button>
                  <button type="button" onClick={() => setEditor({ open: true, initial: selected })}>
                    Editar
                  </button>
                  <button
                    type="button"
                    className="danger"
                    onClick={() => setNoteToDelete({ relativePath: selected.relativePath, title: selected.title })}
                  >
                    Excluir
                  </button>
                  <button type="button" className="link" onClick={() => setSelected(null)}>
                    Fechar
                  </button>
                </div>
              </div>
              {selected.tags.length > 0 && (
                <div style={{ display: "flex", flexWrap: "wrap", gap: 6 }}>
                  {selected.tags.map((tag) => (
                    <span
                      key={tag}
                      className="tag"
                      style={{
                        padding: "2px 8px",
                        borderRadius: "var(--lf-radius-pill)",
                        border: "1px solid var(--lf-line)",
                        background: "var(--lf-ink-2)",
                      }}
                    >
                      #{tag}
                    </span>
                  ))}
                </div>
              )}
              <pre className="markdown-preview" style={{ margin: 0 }}>{selected.content}</pre>
            </div>
          ) : null}
        </section>
      )}

      {editor.open && (
        <NoteDialog
          key={editor.initial?.relativePath ?? "new-note"}
          open
          initial={editor.initial}
          onSave={handleSave}
          onClose={() => setEditor({ open: false, initial: null })}
        />
      )}

      <ConfirmDialog
        open={noteToDelete !== null}
        title="Excluir nota da Vault?"
        message={
          noteToDelete
            ? `A nota “${noteToDelete.title}” será removida do disco (${noteToDelete.relativePath}).`
            : ""
        }
        confirmLabel="Excluir nota"
        cancelLabel="Cancelar"
        danger
        onConfirm={() => void handleConfirmDelete()}
        onCancel={() => setNoteToDelete(null)}
      />
    </>
  );
}
