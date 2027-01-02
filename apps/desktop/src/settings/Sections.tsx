import { useEffect, useId, useRef, useState } from "react";
import { formatTtsRate } from "../engine/cascade/tts.ts";
import { BrandMark } from "../shared/BrandMark.tsx";
import { inTauri, shell } from "../shared/bridge.ts";
import { RESPONSE_MODE_LABEL, RESPONSE_MODE_ORDER, responseModePatch } from "../shared/responseMode.ts";
import { applyTheme } from "../shared/theme.ts";
import type {
  CaptureMode,
  ConfirmPolicy,
  DictationStyle,
  GuardStatus,
  HudPosition,
  Language,
  Personality,
  ResponseMode,
  Speed,
  ThemeMode,
  UiDensity,
  VoiceReplies,
} from "../shared/types.ts";
import { HotkeyRecorder } from "./HotkeyRecorder.tsx";
import { MicTest } from "./MicTest.tsx";
import { VoicePicker } from "./ModelSection.tsx";
import { openExternal, pushToast, update, useStore } from "./store.ts";
import { requestUpdateCheck } from "./UpdatePromptHost.tsx";
import { Choices, Icon, Keys, Row, Segmented, Select, Status, Toggle } from "./ui.tsx";

const RESPONSE_MODE_NOTES: Record<ResponseMode, string> = {
  both: "Fala em voz alta e mostra a resposta na barra.",
  voice: "Responde só falando, sem texto na tela.",
  text: "Sem voz: responde só escrevendo na tela.",
};

const RESPONSE_MODE_OPTIONS = RESPONSE_MODE_ORDER.map((value) => ({
  value,
  label: RESPONSE_MODE_LABEL[value],
}));

const REPLIES: { value: VoiceReplies; label: string; note: string }[] = [
  { value: "normal", label: "Normal", note: "Conversa e conta o que está fazendo." },
  { value: "short", label: "Curtas", note: "Fala o mínimo e faz." },
  { value: "off", label: "Sem voz", note: "Só age. A resposta aparece escrita." },
];

const PERSONALITIES: { value: Personality; label: string; note: string }[] = [
  { value: "parceiro", label: "Parceiro", note: "Descontraído, natural e expressivo — fala como um parceiro do lado do teclado." },
  { value: "zoeiro", label: "Bem-humorado", note: "Espirituoso e com humor leve nas respostas, sem perder o foco." },
  { value: "direto", label: "Direto", note: "Ultra-objetivo e curto, foco total em velocidade." },
];

const CAPTURE_MODES: { value: CaptureMode; label: string; note: string }[] = [
  { value: "vad", label: "Contínuo (VAD)", note: "Escuta o tempo todo e percebe sozinho quando você fala." },
  { value: "ptt", label: "Segurar para falar (PTT)", note: "Só ouve enquanto você segura o atalho dedicado." },
];

const DICTATION_STYLES: { value: DictationStyle; label: string; note: string }[] = [
  { value: "message", label: "Mensagem (natural)", note: "Arruma os espaços e põe maiúscula no começo das frases." },
  { value: "literal", label: "Literal", note: "Mantém exatamente o que foi dito, sem reescrever." },
  { value: "email", label: "E-mail", note: "Pula uma linha depois da saudação e antes da despedida." },
];

const TTS_RATE_MIN = -25;
const TTS_RATE_MAX = 35;

function clampTtsRate(rate: number): number {
  return Math.max(TTS_RATE_MIN, Math.min(TTS_RATE_MAX, Math.round(rate)));
}

export function VoiceSection() {
  const { config } = useStore();
  const langId = useId();
  const rateId = useId();
  const savedRate = clampTtsRate(config!.ttsRate ?? 6);
  const [draftRate, setDraftRate] = useState<number | null>(null);
  const rateTimerRef = useRef<number | null>(null);
  const activeRate = draftRate ?? savedRate;
  const responseMode: ResponseMode = config!.voiceReplies === "off" ? "text" : (config!.responseMode ?? "both");

  useEffect(() => {
    return () => {
      if (rateTimerRef.current !== null) window.clearTimeout(rateTimerRef.current);
    };
  }, []);

  function commitRate(next: number) {
    if (rateTimerRef.current !== null) {
      window.clearTimeout(rateTimerRef.current);
      rateTimerRef.current = null;
    }
    const clamped = clampTtsRate(next);
    setDraftRate(null);
    if (clamped !== savedRate) void update({ ttsRate: clamped });
  }

  function scheduleRate(next: number) {
    const clamped = clampTtsRate(next);
    setDraftRate(clamped);
    if (rateTimerRef.current !== null) window.clearTimeout(rateTimerRef.current);
    rateTimerRef.current = window.setTimeout(() => commitRate(clamped), 140);
  }

  const shortcutConflicts = [
    { label: "Ligar e desligar", combo: config!.hotkey },
    { label: "Paleta de comandos", combo: config!.paletteHotkey },
  ];

  return (
    <>
      <section className="block">
        <MicTest />
      </section>

      <section className="block">
        <div className="block-head"><h2>Voz e respostas</h2></div>
        <Row label="Modo de resposta" hint={RESPONSE_MODE_NOTES[responseMode]}>
          <Segmented
            label="Modo de resposta"
            value={responseMode}
            options={RESPONSE_MODE_OPTIONS}
            onChange={(next) => void update(responseModePatch(config!, next))}
          />
        </Row>
        <Row label="Idioma" hint="A língua em que você fala e ele responde." htmlFor={langId}>
          <Select<Language>
            id={langId}
            value={config!.language}
            options={[
              { value: "pt-BR", label: "Português (Brasil)" },
              { value: "en-US", label: "Inglês" },
              { value: "es-ES", label: "Espanhol" },
            ]}
            onChange={(language) => void update({ language })}
          />
        </Row>
        <VoicePicker />
        <Row
          label="Velocidade da voz"
          hint="Só muda a voz neural (padrão +6%). Não muda a voz do Gemini Live, do GPT Realtime nem a do Windows."
          htmlFor={rateId}
        >
          <div style={{ display: "grid", gap: 4, width: 220, maxWidth: "100%" }}>
            <div style={{ display: "flex", justifyContent: "space-between", fontSize: "var(--lf-size-s)", color: "var(--lf-text-dim)" }}>
              <span>{TTS_RATE_MIN}%</span>
              <span style={{ fontFamily: "var(--lf-font-mono)", fontWeight: 600, color: "var(--lf-text)", fontVariantNumeric: "tabular-nums" }}>
                {formatTtsRate(activeRate)}
              </span>
              <span>+{TTS_RATE_MAX}%</span>
            </div>
            <input
              id={rateId}
              type="range"
              min={TTS_RATE_MIN}
              max={TTS_RATE_MAX}
              step={1}
              value={activeRate}
              aria-valuetext={formatTtsRate(activeRate)}
              onChange={(e) => scheduleRate(Number(e.target.value))}
              onPointerUp={(e) => commitRate(Number(e.currentTarget.value))}
              onBlur={(e) => commitRate(Number(e.currentTarget.value))}
              style={{ width: "100%", margin: 0 }}
            />
          </div>
        </Row>
        <Row label="Respostas" hint={REPLIES.find((r) => r.value === config!.voiceReplies)?.note}>
          <Segmented
            label="Respostas"
            value={config!.voiceReplies}
            options={REPLIES}
            onChange={(voiceReplies) =>
              void update(
                voiceReplies === "off"
                  ? { voiceReplies, responseMode: "text", captions: true }
                  : responseMode === "text"
                    ? { voiceReplies, responseMode: "both", captions: true }
                    : { voiceReplies },
              )
            }
          />
        </Row>
        <Row label="Personalidade" hint={PERSONALITIES.find((p) => p.value === config!.personality)?.note}>
          <Segmented
            label="Personalidade"
            value={config!.personality}
            options={PERSONALITIES}
            onChange={(personality) => void update({ personality })}
          />
        </Row>
      </section>

      <section className="block">
        <div className="block-head"><h2>Modo de captura</h2></div>
        <Row label="Ativação do microfone" hint={CAPTURE_MODES.find((m) => m.value === config!.captureMode)?.note}>
          <Segmented
            label="Ativação do microfone"
            value={config!.captureMode}
            options={CAPTURE_MODES}
            onChange={(captureMode) => void update({ captureMode })}
          />
        </Row>
        <Toggle
          label="Perceber quando você terminou de falar"
          hint="Um modelo neste computador (Smart Turn) avalia se a frase acabou. Ainda não vale para Gemini Live, GPT Realtime e Segurar para falar. Precisa de arquivos que não vêm no instalador (setup-local-voice.ps1 -DecisionOnly, no GitHub); sem eles, o LowFly espera só o silêncio."
          checked={config!.semanticEou}
          onChange={(semanticEou) => void update({ semanticEou })}
        />
        <Row
          label="Atalho Segurar para falar (PTT)"
          hint={
            config!.captureMode === "ptt"
              ? "Segure enquanto fala e solte para enviar o comando."
              : "Ativo quando você muda para Segurar para falar (PTT)."
          }
        >
          <HotkeyRecorder
            label="Atalho PTT"
            value={config!.pttHotkey}
            allowModifierOnly
            conflictWith={[...shortcutConflicts, { label: "Ditado", combo: config!.dictationHotkey }]}
            onChange={(pttHotkey) => void update({ pttHotkey })}
          />
        </Row>
      </section>

      <section className="block">
        <div className="block-head"><h2>Estúdio de ditado</h2></div>
        <Row label="Atalho de ditado" hint="Inicia e encerra o ditado direto no campo em foco.">
          <HotkeyRecorder
            label="Atalho de ditado"
            value={config!.dictationHotkey}
            allowClear
            conflictWith={[...shortcutConflicts, { label: "PTT", combo: config!.pttHotkey }]}
            onChange={(dictationHotkey) => void update({ dictationHotkey })}
          />
        </Row>
        <Row label="Estilo do ditado" hint={DICTATION_STYLES.find((s) => s.value === config!.dictationStyle)?.note}>
          <Segmented
            label="Estilo do ditado"
            value={config!.dictationStyle}
            options={DICTATION_STYLES}
            onChange={(dictationStyle) => void update({ dictationStyle })}
          />
        </Row>
        <Toggle
          label="Colar via área de transferência"
          hint="Ligado: cola o texto inteiro instantaneamente. Desligado: digita tecla por tecla."
          checked={config!.dictationPaste}
          onChange={(dictationPaste) => void update({ dictationPaste })}
        />
      </section>

      <section className="block">
        <div className="block-head"><h2>Privacidade de voz e IA</h2></div>
        <Toggle
          label="Somente local — bloqueia nuvem"
          hint="Bloqueia provedores, transcrição e voz na nuvem. Use com Ollama, Whisper local e voz do Windows."
          checked={config!.localOnly}
          onChange={(localOnly) => void update({ localOnly })}
        />
      </section>
    </>
  );
}

const SPEEDS: { value: Speed; label: string; note: string }[] = [
  { value: "calm", label: "Calmo", note: "O cursor anda devagar e dá para acompanhar." },
  { value: "balanced", label: "Equilibrado", note: "Rápido, mas você ainda vê para onde ele vai." },
  { value: "fast", label: "Rápido", note: "Vai direto ao ponto, quase sem movimento." },
];

const CONFIRMS: { value: ConfirmPolicy; label: string; note: string }[] = [
  { value: "never", label: "Nunca", note: "Faz tudo direto, até enviar mensagem, apagar de vez e pagar. Só pergunta antes de ler o que você copiou." },
  {
    value: "countdown",
    label: "Contagem de 3 segundos",
    note: "Antes de enviar mensagem ou apagar de vez, espera 3 segundos e segue, se você não cancelar. Em pagamento, comando (terminal, Executar ou Explorer), link longo, passo arriscado de rotina falada, ou se você falar nesse tempo, ele espera o seu sim.",
  },
  { value: "ask", label: "Sempre perguntar", note: "Só envia mensagem, apaga de vez, paga, abre link longo ou roda comando no terminal, no Executar ou no Explorer depois do seu sim." },
];

const IDLE = [5, 10, 20, 30, 60];

/** The monitor runs only during a session, so without an error "not hooked" is just LowFly being off. */
export function GuardState({ guard }: { guard: GuardStatus | null }) {
  if (guard === null) return <Status tone="busy">Verificando…</Status>;
  if (guard.hooked) return <Status tone="ok">Ativo</Status>;
  if (guard.lastError) return <Status tone="bad">{`Inativo: ${guard.lastError}`}</Status>;
  return <Status tone="idle">Liga junto com o LowFly</Status>;
}

export function ControlSection() {
  const { config } = useStore();
  const idleId = useId();
  const [guard, setGuard] = useState<GuardStatus | null>(null);
  const [checkingGuard, setCheckingGuard] = useState(false);

  const minutes = config!.idleMinutes;
  const spaceBar = config!.hotkey.split("+").includes("Space");
  const idle = [...new Set([...IDLE, ...(minutes > 0 ? [minutes] : [])])].sort((a, b) => a - b);

  async function refreshGuard() {
    if (!inTauri) {
      setGuard(null);
      return;
    }
    setCheckingGuard(true);
    try {
      setGuard(await shell.guardStatus());
    } catch (error) {
      setGuard({ hooked: false, lastError: error instanceof Error ? error.message : String(error) });
    } finally {
      setCheckingGuard(false);
    }
  }

  useEffect(() => {
    void refreshGuard();
    const onFocus = () => void refreshGuard();
    window.addEventListener("focus", onFocus);
    return () => window.removeEventListener("focus", onFocus);
  }, []);

  return (
    <>
      <section className="block">
        <Row label="Atalho para ligar e desligar" hint={spaceBar ? "Funciona em qualquer programa." : "Funciona em qualquer programa, até no meio de um jogo."}>
          <HotkeyRecorder
            label="Ligar e desligar"
            conflictWith={[
              { label: "Paleta de comandos", combo: config!.paletteHotkey },
              { label: "Ditado", combo: config!.dictationHotkey },
              { label: "PTT", combo: config!.pttHotkey },
            ]}
          />
        </Row>
        {spaceBar && (
          <p className="hint">
            Em jogos, atalho com Espaço fica desligado, porque Ctrl+Espaço é correr e pular. Para chamar o LowFly no meio do jogo, troque por outro, como Ctrl+Alt+L.
          </p>
        )}
        <Row label="Atalho da paleta de comandos" hint="Abre a busca rápida de rotinas e ações.">
          <HotkeyRecorder
            label="Paleta de comandos"
            value={config!.paletteHotkey}
            allowClear
            conflictWith={[
              { label: "Ligar e desligar", combo: config!.hotkey },
              { label: "Ditado", combo: config!.dictationHotkey },
              { label: "PTT", combo: config!.pttHotkey },
            ]}
            onChange={(paletteHotkey) => void update({ paletteHotkey })}
          />
        </Row>
        <Row label="Velocidade" hint={SPEEDS.find((s) => s.value === config!.speed)?.note}>
          <Segmented label="Velocidade" value={config!.speed} options={SPEEDS} onChange={(speed) => void update({ speed })} />
        </Row>
      </section>

      <section className="block">
        <div className="block-head"><h2>Confirmar antes de ações arriscadas</h2></div>
        <Choices label="Confirmar antes de ações arriscadas" value={config!.confirm} options={CONFIRMS} onChange={(confirm) => void update({ confirm })} />
      </section>

      <section className="block">
        <div className="block-head">
          <h2>Visão e proteção de entrada</h2>
          {inTauri ? (
            <button type="button" disabled={checkingGuard} onClick={() => void refreshGuard()}>
              {checkingGuard ? "Verificando…" : "Verificar monitor"}
            </button>
          ) : null}
        </div>
        <Toggle
          label="Mostrar etiquetas laranja SoM ao vivo"
          hint="Exibe na tela os números de cada elemento detectado durante a captura."
          checked={config!.somOverlayPreview}
          onChange={(somOverlayPreview) => void update({ somOverlayPreview })}
        />
        <Row
          label="Monitor de mouse e teclado (Guard)"
          hint="Com o LowFly ligado, ele espera quando você mexe no mouse ou digita."
        >
          {inTauri ? <GuardState guard={guard} /> : <Status tone="idle">Disponível no app Windows</Status>}
        </Row>
      </section>

      <section className="block">
        <Instructions />
      </section>

      <section className="block">
        <Toggle label="Abrir com o Windows" checked={config!.autostart} onChange={(autostart) => void update({ autostart })} />
        <Toggle
          label="Já abrir ouvindo"
          hint="Começa uma conversa assim que o LowFly abre."
          checked={config!.startOnLaunch}
          onChange={(startOnLaunch) => void update({ startOnLaunch })}
        />
        <Row label="Desligar sozinho" hint="Depois desse tempo sem fala e sem ação." htmlFor={idleId}>
          <Select
            id={idleId}
            value={String(minutes)}
            options={[...idle.map((m) => ({ value: String(m), label: `${m} minutos` })), { value: "0", label: "Nunca" }]}
            onChange={(value) => void update({ idleMinutes: Number(value) })}
          />
        </Row>
      </section>
    </>
  );
}

function Instructions() {
  const { config } = useStore();
  const id = useId();
  const external = config!.instructions;
  const [draft, setDraft] = useState(external);
  const [saved, setSaved] = useState(false);
  const waiting = useRef<string | null>(null);
  const lastExternal = useRef(external);

  // Resync draft when config.instructions changes externally and there are no unsaved local edits.
  useEffect(() => {
    if (external !== lastExternal.current) {
      lastExternal.current = external;
      if (waiting.current === null) {
        setDraft(external);
        setSaved(false);
      }
    }
  }, [external]);

  const flush = async () => {
    const value = waiting.current;
    if (value === null) return;
    waiting.current = null;
    if (value === lastExternal.current) return;
    if (await update({ instructions: value })) {
      lastExternal.current = value;
      setSaved(true);
    }
  };

  useEffect(() => {
    if (waiting.current === null) return;
    // Wait between pauses so saving doesn't restart an active conversation mid-sentence.
    const timer = window.setTimeout(() => void flush(), 1500);
    return () => window.clearTimeout(timer);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [draft]);

  useEffect(() => {
    return () => {
      void flush();
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  return (
    <div className="stack" style={{ width: "100%", justifyItems: "stretch" }}>
      <label className="row-label" htmlFor={id}>O que o LowFly deve saber sobre você?</label>
      <textarea
        id={id}
        rows={3}
        placeholder="Ex.: meu navegador é o Opera. Minhas planilhas ficam na pasta Trabalho."
        value={draft}
        onChange={(e) => {
          waiting.current = e.target.value;
          setSaved(false);
          setDraft(e.target.value);
        }}
        onBlur={() => void flush()}
      />
      <p className="hint" role="status">{saved ? "Salvo." : "Ele lê isto no começo de cada conversa."}</p>
    </div>
  );
}

const CONTRAST_KEY = "lowfly-contrast";

function readHighContrast(): boolean {
  try {
    return window.localStorage.getItem(CONTRAST_KEY) === "high";
  } catch {
    return false;
  }
}

function writeHighContrast(on: boolean): void {
  try {
    if (on) window.localStorage.setItem(CONTRAST_KEY, "high");
    else window.localStorage.removeItem(CONTRAST_KEY);
  } catch {
    // Ignore storage errors; theme attribute still updates in memory.
  }
}

function useSystemDark(): boolean {
  const [dark, setDark] = useState(() =>
    typeof window !== "undefined" && typeof window.matchMedia === "function"
      ? window.matchMedia("(prefers-color-scheme: dark)").matches
      : true,
  );
  useEffect(() => {
    if (typeof window === "undefined" || typeof window.matchMedia !== "function") return;
    const mq = window.matchMedia("(prefers-color-scheme: dark)");
    const listener = (event: MediaQueryListEvent) => setDark(event.matches);
    mq.addEventListener("change", listener);
    return () => mq.removeEventListener("change", listener);
  }, []);
  return dark;
}

const POSITIONS: { value: HudPosition; label: string }[] = [
  { value: "left", label: "Esquerda" },
  { value: "center", label: "Centro" },
  { value: "right", label: "Direita" },
];

const THEMES: { value: ThemeMode; label: string }[] = [
  { value: "system", label: "Sistema" },
  { value: "dark", label: "Escuro" },
  { value: "light", label: "Claro" },
];

const DENSITIES: { value: UiDensity; label: string }[] = [
  { value: "comfortable", label: "Confortável" },
  { value: "compact", label: "Compacto" },
];

function HudPlacementPreview({
  position,
  onSelect,
}: {
  position: HudPosition;
  onSelect: (next: HudPosition) => void;
}) {
  const pillX = position === "left" ? 16 : position === "right" ? 176 : 96;
  return (
    <div style={{ display: "grid", gap: 8, marginTop: 12 }}>
      <div
        role="group"
        aria-label="Prévia da posição da barra na tela"
        style={{
          display: "grid",
          gridTemplateColumns: "1fr 1fr 1fr",
          gap: 6,
          position: "relative",
          maxWidth: 320,
        }}
      >
        <svg
          viewBox="0 0 280 124"
          aria-hidden="true"
          style={{
            gridColumn: "1 / -1",
            width: "100%",
            height: "auto",
            borderRadius: "var(--lf-radius-m)",
            border: "1px solid var(--lf-line-strong)",
            background: "var(--lf-ink-2)",
            display: "block",
          }}
        >
          {/* Desktop wallpaper subtle grid */}
          <rect x="0" y="0" width="280" height="108" fill="var(--lf-ink-1)" />
          <line x1="93" y1="0" x2="93" y2="108" stroke="var(--lf-line)" strokeDasharray="3 3" />
          <line x1="187" y1="0" x2="187" y2="108" stroke="var(--lf-line)" strokeDasharray="3 3" />
          {/* Ghost window cards */}
          <rect x="20" y="34" width="110" height="58" rx="6" fill="var(--lf-ink-2)" stroke="var(--lf-line)" />
          <rect x="144" y="40" width="116" height="52" rx="6" fill="var(--lf-ink-2)" stroke="var(--lf-line)" />
          {/* Taskbar */}
          <rect x="0" y="108" width="280" height="16" fill="var(--lf-ink-3)" />
          <rect x="116" y="113" width="48" height="6" rx="3" fill="var(--lf-line-strong)" />
          {/* LowFly floating pill */}
          <g style={{ transform: `translateX(${pillX}px)`, transition: "transform 180ms cubic-bezier(0.2, 0.8, 0.2, 1)" }}>
            <rect y="10" width="88" height="16" rx="8" fill="var(--lf-ink-0)" stroke="var(--lf-signal)" strokeWidth="1.5" />
            <circle cx="11" cy="18" r="3" fill="var(--lf-signal)" />
            <rect x="19" y="16" width="42" height="4" rx="2" fill="var(--lf-text-dim)" />
            <rect x="67" y="16" width="12" height="4" rx="2" fill="var(--lf-line-strong)" />
          </g>
        </svg>
        {POSITIONS.map((opt) => (
          <button
            key={opt.value}
            type="button"
            aria-pressed={position === opt.value}
            onClick={() => onSelect(opt.value)}
            style={{
              minHeight: 28,
              fontSize: "var(--lf-size-xs)",
              padding: "0 8px",
              borderColor: position === opt.value ? "var(--lf-signal-line)" : "var(--lf-line)",
              background: position === opt.value ? "var(--lf-signal-soft)" : "var(--lf-ink-2)",
              fontWeight: position === opt.value ? 600 : 400,
            }}
          >
            {opt.label}
          </button>
        ))}
      </div>
    </div>
  );
}

export function AppearanceSection() {
  const { config } = useStore();
  const [highContrast, setHighContrast] = useState(readHighContrast);
  const systemDark = useSystemDark();
  const responseMode: ResponseMode = config!.voiceReplies === "off" ? "text" : (config!.responseMode ?? "both");
  const textOnly = responseMode === "text";

  function changeTheme(theme: ThemeMode) {
    applyTheme(theme, config!.density, highContrast);
    void update({ theme });
  }

  function changeDensity(density: UiDensity) {
    applyTheme(config!.theme, density, highContrast);
    void update({ density });
  }

  function changeContrast(next: boolean) {
    setHighContrast(next);
    writeHighContrast(next);
    applyTheme(config!.theme, config!.density, next);
  }

  const themeHint =
    config!.theme === "system"
      ? `Segue o Windows (atualmente ${systemDark ? "escuro" : "claro"}).`
      : config!.theme === "dark"
        ? "Sempre escuro, independente do Windows."
        : "Sempre claro, independente do Windows.";

  return (
    <>
      <section className="block">
        <div className="block-head"><h2>Tema e densidade</h2></div>
        <Row label="Tema" hint={themeHint}>
          <Segmented
            label="Tema"
            value={config!.theme}
            options={THEMES}
            onChange={changeTheme}
          />
        </Row>
        <Row
          label="Densidade da interface"
          hint={config!.density === "compact" ? "Espaçamentos mais enxutos para telas menores." : "Espaçamento confortável padrão."}
        >
          <Segmented
            label="Densidade da interface"
            value={config!.density}
            options={DENSITIES}
            onChange={changeDensity}
          />
        </Row>
        <Toggle
          label="Alto contraste"
          hint="Reforça bordas, divisórias e textos secundários neste dispositivo."
          checked={highContrast}
          onChange={changeContrast}
        />
      </section>

      <section className="block">
        <div style={{ display: "flex", flexDirection: "column", gap: 3 }}>
          <span className="row-label">Posição da barra</span>
          <span className="hint">No alto da tela. Clique no mapa ou nos botões abaixo se ela ficar em cima de outra coisa.</span>
        </div>
        <HudPlacementPreview
          position={config!.hudPosition}
          onSelect={(hudPosition) => void update({ hudPosition })}
        />
      </section>

      <section className="block">
        <Toggle
          label="Legendas"
          hint={textOnly ? "Sempre visíveis enquanto o modo de resposta for Só texto." : "Mostra na barra o que você falou e o que ele respondeu."}
          checked={textOnly ? true : config!.captions}
          onChange={(captions) => {
            if (textOnly) return;
            void update({
              captions,
              responseMode: captions ? "both" : "voice",
              ...(config!.voiceReplies === "off" ? { voiceReplies: "short" as const } : {}),
            });
          }}
        />
        <Toggle
          label="Brilho na borda da tela"
          hint="Acende enquanto o LowFly está ligado, para você saber que ele está vendo a tela."
          checked={config!.glow}
          onChange={(glow) => void update({ glow })}
        />
      </section>
    </>
  );
}

const TRY = ["Abre a Steam e entra na biblioteca", "Fecha essa janela", "Pesquisa voos para o Rio no navegador"];

export function AboutSection() {
  const { config, info } = useStore();
  const [copiedField, setCopiedField] = useState<"config" | "log" | null>(null);

  async function copyPath(field: "config" | "log", value: string) {
    try {
      await navigator.clipboard.writeText(value);
      setCopiedField(field);
      pushToast("ok", "Caminho copiado.");
      window.setTimeout(() => setCopiedField((cur) => (cur === field ? null : cur)), 1800);
    } catch {
      pushToast("error", "Não consegui copiar o caminho.");
    }
  }

  return (
    <>
      <section className="block">
        <div style={{ display: "flex", alignItems: "center", gap: 14, marginBottom: 14 }}>
          <div
            style={{
              width: 48,
              height: 48,
              borderRadius: "var(--lf-radius-m)",
              background: "var(--lf-ink-2)",
              border: "1px solid var(--lf-line-strong)",
              display: "grid",
              placeItems: "center",
              flex: "none",
            }}
          >
            <BrandMark size={30} title="LowFly" />
          </div>
          <div>
            <h2 style={{ fontSize: 18, fontFamily: "var(--lf-font-display)" }}>LowFly</h2>
            <p className="hint">Assistente de voz e visão local para Windows.</p>
          </div>
        </div>
        <ul className="phrases">
          {TRY.map((phrase) => <li key={phrase}>“{phrase}”</li>)}
        </ul>
        <p className="shortcut-line"><Keys combo={config!.hotkey} /> liga e desliga.</p>
        {config!.paletteHotkey && (
          <p className="shortcut-line"><Keys combo={config!.paletteHotkey} /> abre a paleta de comandos.</p>
        )}
        {config!.dictationHotkey && (
          <p className="shortcut-line"><Keys combo={config!.dictationHotkey} /> ativa o ditado rápido.</p>
        )}
        <p className="shortcut-line"><Keys combo="Esc" /> duas vezes para tudo na hora.</p>
      </section>

      <section className="block">
        <div className="block-head"><h2>Sistema e diagnóstico</h2></div>
        <Row label="Versão"><span className="value">{info?.version ?? "Não disponível"}</span></Row>
        <Row label="Sistema operacional"><span className="value">{info?.os ?? "Não disponível"}</span></Row>
        <Row label="Privilégios">
          <Status tone={info?.elevated ? "warn" : "idle"}>
            {info?.elevated ? "Administrador (elevado)" : "Usuário padrão"}
          </Status>
        </Row>
        {info?.configPath && (
          <Row label="Arquivo de configuração" hint={<span className="path">{info.configPath}</span>}>
            <button type="button" onClick={() => void copyPath("config", info.configPath)}>
              {copiedField === "config" ? "Copiado" : "Copiar caminho"}
            </button>
          </Row>
        )}
        {info?.logPath && (
          <Row label="Registro de erros" hint={<span className="path">{info.logPath}</span>}>
            <button type="button" onClick={() => void copyPath("log", info.logPath)}>
              {copiedField === "log" ? "Copiado" : "Copiar caminho"}
            </button>
          </Row>
        )}
      </section>

      <section className="block">
        <div className="block-head"><h2>Privacidade</h2></div>
        <p className="hint" style={{ maxWidth: "70ch" }}>
          Suas chaves de API ficam neste computador, criptografadas pelo Windows para a sua conta. A tela só mostra os 4 últimos caracteres.
          A memória persistente é salva em arquivos Markdown locais na sua Vault do Obsidian.
          Com “Somente local”, em Voz & Ditado, o LowFly só se conecta a este computador.
        </p>
        <div className="action-row">
          <button type="button" className="with-icon" onClick={requestUpdateCheck}>
            Procurar atualizações
          </button>
          <button type="button" className="with-icon" onClick={() => openExternal("https://github.com/tombemol/lowfly")}>
            Código no GitHub <Icon name="external" size={16} />
          </button>
          <button type="button" className="with-icon" onClick={() => openExternal("https://github.com/tombemol/lowfly/releases/latest")}>
            Atualizações <Icon name="external" size={16} />
          </button>
        </div>
      </section>
    </>
  );
}
