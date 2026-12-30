import { useEffect, useId, useRef, useState } from "react";
import type { AppConfig, ConfirmPolicy, HudPosition, Language, Personality, ResponseMode, Speed, VoiceReplies } from "../shared/types.ts";
import { HotkeyRecorder } from "./HotkeyRecorder.tsx";
import { MicTest } from "./MicTest.tsx";
import { VoicePicker } from "./ModelSection.tsx";
import { update, useStore } from "./store.ts";
import { Choices, Keys, Row, Segmented, Select, Toggle } from "./ui.tsx";

const RESPONSE_MODES: { value: ResponseMode; label: string; note: string }[] = [
  { value: "both", label: "Voz + texto", note: "Fala em voz alta e mostra a resposta na barra." },
  { value: "voice", label: "Só voz", note: "Responde só falando, sem texto na tela (como no Skydive)." },
  { value: "text", label: "Só texto", note: "Sem voz: responde só escrevendo na tela." },
];

function responseModePatch(voiceReplies: VoiceReplies, next: ResponseMode): Partial<AppConfig> {
  if (next === "both") {
    return {
      responseMode: "both",
      captions: true,
      ...(voiceReplies === "off" ? { voiceReplies: "short" as const } : {}),
    };
  }
  if (next === "voice") {
    return {
      responseMode: "voice",
      captions: false,
      ...(voiceReplies === "off" ? { voiceReplies: "short" as const } : {}),
    };
  }
  return { responseMode: "text", captions: true };
}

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

export function VoiceSection() {
  const { config } = useStore();
  const id = useId();
  const responseMode: ResponseMode = config!.voiceReplies === "off" ? "text" : (config!.responseMode ?? "both");
  return (
    <>
      <section className="block"><MicTest /></section>
      <section className="block">
        <Row label="Idioma" hint="A língua em que você fala e ele responde." htmlFor={id}>
          <Select<Language>
            id={id}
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
        <Row label="Modo de resposta" hint={RESPONSE_MODES.find((m) => m.value === responseMode)?.note}>
          <Segmented
            label="Modo de resposta"
            value={responseMode}
            options={RESPONSE_MODES}
            onChange={(next) => void update(responseModePatch(config!.voiceReplies, next))}
          />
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
          <Segmented label="Personalidade" value={config!.personality} options={PERSONALITIES} onChange={(personality) => void update({ personality })} />
        </Row>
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
  { value: "never", label: "Nunca", note: "Faz tudo direto, até enviar mensagem, apagar de vez e pagar." },
  {
    value: "countdown",
    label: "Contagem de 3 segundos",
    note: "Antes de enviar mensagem ou apagar de vez, espera 3 segundos. Se você não cancelar, ele segue. Pagamento sempre espera o seu sim.",
  },
  { value: "ask", label: "Sempre perguntar", note: "Só envia mensagem, apaga de vez ou paga depois do seu sim. O resto faz direto." },
];

const IDLE = [5, 10, 20, 30, 60];

export function ControlSection() {
  const { config } = useStore();
  const id = useId();
  const minutes = config!.idleMinutes;
  const spaceBar = config!.hotkey.split("+").includes("Space");
  const idle = [...new Set([...IDLE, ...(minutes > 0 ? [minutes] : [])])].sort((a, b) => a - b);
  return (
    <>
      <section className="block">
        <Row label="Atalho para ligar e desligar" hint={spaceBar ? "Funciona em qualquer programa." : "Funciona em qualquer programa, até no meio de um jogo."}>
          <HotkeyRecorder />
        </Row>
        {spaceBar && (
          <p className="hint">
            Em jogos, atalho com Espaço fica desligado, porque Ctrl+Espaço é correr e pular. Para chamar o LowFly no meio do jogo, troque por outro, como Ctrl+Alt+L.
          </p>
        )}
        <Row label="Velocidade" hint={SPEEDS.find((s) => s.value === config!.speed)?.note}>
          <Segmented label="Velocidade" value={config!.speed} options={SPEEDS} onChange={(speed) => void update({ speed })} />
        </Row>
      </section>
      <section className="block">
        <div className="block-head"><h2>Confirmar antes de ações arriscadas</h2></div>
        <Choices label="Confirmar antes de ações arriscadas" value={config!.confirm} options={CONFIRMS} onChange={(confirm) => void update({ confirm })} />
      </section>
      <section className="block"><Instructions /></section>
      <section className="block">
        <Toggle label="Abrir com o Windows" checked={config!.autostart} onChange={(autostart) => void update({ autostart })} />
        <Toggle
          label="Já abrir ouvindo"
          hint="Começa uma conversa assim que o LowFly abre."
          checked={config!.startOnLaunch}
          onChange={(startOnLaunch) => void update({ startOnLaunch })}
        />
        <Row label="Desligar sozinho" hint="Depois desse tempo sem fala e sem ação." htmlFor={id}>
          <Select
            id={id}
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
  const [draft, setDraft] = useState(config!.instructions);
  const [saved, setSaved] = useState(false);
  const waiting = useRef<string | null>(null);

  const flush = async () => {
    const value = waiting.current;
    if (value === null) return;
    waiting.current = null;
    if (await update({ instructions: value })) setSaved(true);
  };
  useEffect(() => {
    if (waiting.current === null) return;
    // Long enough for a pause between sentences: saving restarts a conversation that is running.
    const timer = setTimeout(() => void flush(), 1500);
    return () => clearTimeout(timer);
  }, [draft]);
  useEffect(() => () => void flush(), []);

  return (
    <div className="stack">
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

const POSITIONS: { value: HudPosition; label: string }[] = [
  { value: "left", label: "Esquerda" },
  { value: "center", label: "Centro" },
  { value: "right", label: "Direita" },
];

export function AppearanceSection() {
  const { config } = useStore();
  const responseMode: ResponseMode = config!.voiceReplies === "off" ? "text" : (config!.responseMode ?? "both");
  const textOnly = responseMode === "text";
  return (
    <section className="block">
      <Row label="Posição da barra" hint="No alto da tela. Mude se ela ficar em cima de outra coisa.">
        <Segmented label="Posição da barra" value={config!.hudPosition} options={POSITIONS} onChange={(hudPosition) => void update({ hudPosition })} />
      </Row>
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
  );
}

const TRY = ["Abre a Steam e entra na biblioteca", "Fecha essa janela", "Pesquisa voos para o Rio no navegador"];

export function AboutSection() {
  const { config, info } = useStore();
  const [copied, setCopied] = useState(false);
  return (
    <>
      <section className="block">
        <div className="block-head"><h2>Experimente dizer</h2></div>
        <ul className="phrases">{TRY.map((phrase) => <li key={phrase}>“{phrase}”</li>)}</ul>
        <p className="shortcut-line"><Keys combo={config!.hotkey} /> liga e desliga.</p>
        <p className="shortcut-line"><Keys combo="Esc" /> duas vezes para tudo na hora.</p>
      </section>
      <section className="block">
        <Row label="Versão"><span className="value">{info?.version ?? "Não disponível"}</span></Row>
        {info?.logPath && (
          <Row label="Registro de erros" hint={<span className="path">{info.logPath}</span>}>
            <button type="button" onClick={() => {
              navigator.clipboard.writeText(info.logPath).then(() => setCopied(true), () => setCopied(false));
            }}>{copied ? "Copiado" : "Copiar caminho"}</button>
          </Row>
        )}
      </section>
    </>
  );
}
