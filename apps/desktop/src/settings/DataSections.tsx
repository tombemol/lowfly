import { useEffect, useState } from "react";
import { inTauri, shell } from "../shared/bridge.ts";
import type { VaultHit } from "../shared/types.ts";
import { openReportsDir, openVault, pickVaultFolder, readReport, refreshReports, refreshVault, searchVault, update, useStore } from "./store.ts";
import { Status, Toggle } from "./ui.tsx";

const dateTime = (value: number) => new Date(value).toLocaleString("pt-BR", { day: "2-digit", month: "2-digit", hour: "2-digit", minute: "2-digit" });
const reportCost = (value: number | null) => value === null ? "Custo indisponível" : new Intl.NumberFormat("pt-BR", { style: "currency", currency: "USD" }).format(value);
const duration = (ms: number) => ms < 60_000 ? `${Math.round(ms / 1000)} s` : `${Math.floor(ms / 60_000)} min`;

export function MemorySection() {
  const { config, vault, vaultNotes, vaultSearchStatus, vaultSearchError } = useStore();
  const [query, setQuery] = useState("");
  const [hits, setHits] = useState<VaultHit[]>([]);
  useEffect(() => { void refreshVault(); }, []);
  useEffect(() => {
    if (!query.trim() || !inTauri) { setHits([]); void searchVault(""); return; }
    let active = true;
    const timer = window.setTimeout(() => void searchVault(query).then((result) => { if (active && result) setHits(result); }), 180);
    return () => { active = false; window.clearTimeout(timer); };
  }, [query]);
  return <>
    <section className="block">
      <div className="block-head"><h2>Memória persistente</h2><Status tone={vault?.isObsidianVault ? "ok" : vault?.exists ? "ok" : "idle"}>{vault?.isObsidianVault ? "Obsidian detectado" : vault?.exists ? "Vault ativa" : "Preparando Vault"}</Status></div>
      <p className="hint">O LowFly guarda lembranças úteis em arquivos Markdown locais, dentro da sua Vault.</p>
      <p className="path vault-path">{vault?.path ?? config?.vaultPath ?? "Documentos\\LowFly Vault"}</p>
      <p className="hint">{vault?.noteCount ?? vaultNotes?.recentNotes.length ?? 0} notas</p>
      <div className="action-row"><button type="button" onClick={() => void pickVaultFolder()}>Escolher pasta da Vault</button><button type="button" onClick={() => void openVault(false)}>Abrir pasta</button><button type="button" onClick={() => void openVault(true)}>Abrir no Obsidian</button></div>
      <Toggle label="Memória persistente" hint="Permite ao LowFly consultar e salvar lembranças entre sessões." checked={config?.memoryEnabled ?? false} onChange={(memoryEnabled) => void update({ memoryEnabled })} />
    </section>
    <section className="block">
      <div className="block-head"><h2>Buscar na memória</h2></div>
      <label className="sr" htmlFor="vault-search">Buscar notas</label>
      <input id="vault-search" type="text" placeholder="Buscar uma lembrança…" value={query} onChange={(event) => setQuery(event.target.value)} />
      {query.trim() ? <>{vaultSearchStatus === "loading" && <p className="hint search-state">Carregando&#x2026;</p>}{vaultSearchStatus === "empty" && <p className="hint">Nenhuma nota encontrada.</p>}{vaultSearchStatus === "error" && <div className="stack"><Status tone="bad">Erro ao buscar: {vaultSearchError}</Status><div className="action-row"><button type="button" onClick={() => void searchVault(query).then((result) => { if (result) setHits(result); })}>Tentar novamente</button><button type="button" onClick={() => void openVault(false)}>Abrir pasta</button></div></div>}{vaultSearchStatus === "results" && <ul className="data-list">{hits.map((hit) => <li key={hit.relativePath}><strong>{hit.title}</strong><span className="hint">{hit.relativePath}</span><p>{hit.snippet}</p></li>)}</ul>}</> : <><h3 className="subhead">Notas recentes</h3><ul className="data-list">{vaultNotes?.recentNotes.map((note) => <li key={note.relativePath}><strong>{note.title}</strong><span className="hint">{note.relativePath} · {dateTime(note.updatedAt)}</span></li>)}{!vaultNotes?.recentNotes.length && <li className="hint">As notas recentes aparecerão aqui.</li>}</ul></>}
    </section>
  </>;
}

export function ReportsSection() {
  const { reports, report } = useStore();
  const [copied, setCopied] = useState(false);
  useEffect(() => { void refreshReports(); }, []);
  async function copyMarkdown() {
    if (!report) return;
    try { await navigator.clipboard.writeText(report.markdown); setCopied(true); window.setTimeout(() => setCopied(false), 1800); }
    catch { setCopied(false); }
  }
  return <>
    <section className="block">
      <div className="block-head"><h2>Sessões recentes</h2><div className="action-row"><button type="button" onClick={() => void refreshReports()}>Atualizar</button><button type="button" onClick={() => void openReportsDir()}>Abrir pasta</button></div></div>
      {!reports.length ? <p className="hint">Ainda não há relatórios de sessão.</p> : <ul className="data-list report-list">{reports.map((item) => <li key={item.id}><button type="button" className="report-item" aria-pressed={report?.summary.id === item.id} onClick={() => void readReport(item.id)}><strong>{dateTime(item.startedAt)}</strong><span>{item.provider} / {item.model}</span><span>{duration(item.durationMs)} · {item.actions} ações</span><span className={item.frictionCount ? "friction" : "hint"}>{item.frictionCount} atritos</span><span>{reportCost(item.estimatedUsd)}</span></button></li>)}</ul>}
    </section>
    {report && <section className="block report-detail">
      <div className="block-head"><h2>Relatório da sessão</h2><button type="button" className="primary" onClick={() => void copyMarkdown()}>{copied ? "Copiado!" : "Copiar relatório (Markdown)"}</button></div>
      {report.diagnostics.length > 0 && <div className="diagnostics"><h3>Pontos de melhoria detectados</h3><ul className="data-list">
        {([["Ações sem mudança", ["unchanged_actions", "slow_actions", "action_cancellations"]], ["Falhas de janela/alvo", ["action_failure_rate", "point_fallback_rate"]], ["Desconexões", ["provider_failure", "frequent_disconnects", "connection_delay"]], ["Quedas de voz", ["microphone_failure"]]] as const).map(([title, codes]) => {
          const items = report.diagnostics.filter((item) => (codes as readonly string[]).includes(item.code));
          if (!items.length) return null;
          return <li key={title}><h4>{title}</h4>{items.map((item, index) => <p key={`${item.code}-${index}`}><Status tone={item.severity === "error" ? "bad" : item.severity === "warning" ? "warn" : "idle"}>{item.message}</Status></p>)}<div className="action-row">{title === "Quedas de voz" ? <button type="button" onClick={() => void shell.openSettings("voz")}>Abrir Voz e microfone</button> : <button type="button" onClick={() => void shell.openSettings("modelo")}>Ver Modelo e chave</button>}<button type="button" onClick={() => void openReportsDir()}>Abrir pasta</button></div></li>;
        })}
        {report.diagnostics.filter((item) => !["unchanged_actions", "slow_actions", "action_cancellations", "action_failure_rate", "point_fallback_rate", "provider_failure", "frequent_disconnects", "connection_delay", "microphone_failure"].includes(item.code)).map((item, index) => <li key={`${item.code}-${index}`}><Status tone={item.severity === "error" ? "bad" : item.severity === "warning" ? "warn" : "idle"}>{item.message}</Status></li>)}
      </ul></div>}
      <pre className="markdown-preview">{report.markdown}</pre>
    </section>}
  </>;
}
