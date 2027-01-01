// Deterministic local reflex & routine matcher (0 LLM tokens, < 5 ms).
import type { Action, AppConfig, Language, VoiceRoutine } from "../shared/types.ts";
import { describe } from "./tools.ts";

export type LocalCommand =
  | { kind: "action"; action: Action; label: string }
  | { kind: "routine"; routine: VoiceRoutine; label: string }
  | { kind: "dictation"; active: boolean; label: string }
  | { kind: "cancel"; label: string };

const STRIP_ACCENTS = /[\u0300-\u036f]/g;
const QUOTE_CHARS = /["“”'‘’`«»]/;
const NEGATION = /(?:^|[\s,;:.!?])(?:nao|nunca|never|dont)(?=$|[\s,;:.!?])|\bno\s+/;
const COMPOUND = /(?:^|\s)(?:e\s+depois|and\s+then|e\s+tambem|y\s+despues|y\s+tambien|depois\s+|then\s+)|,\s*(?:e|and|y)\s+|;/;
const EDGE_PUNCT = /^[\s.,!;:—–]+|[\s.,!;:—–]+$/g;
const VOLUME_SET_RE = /^(?:volume|volumen|vol)\s+(?:em\s+|a\s+|para\s+|at\s+|to\s+)?(\d{1,3})\s*%?$/;
const VOLUME_SET_VERB_RE =
  /^(?:coloca|colocar|poe|por|bota|botar|define|definir|ajusta|ajustar|set|pon|poner)\s+(?:o\s+|el\s+|the\s+)?(?:volume|volumen)\s+(?:em|a|para|at|to)\s+(\d{1,3})\s*%?$/;

function stripAccentsLower(text: string): string {
  return text.normalize("NFD").replace(STRIP_ACCENTS, "").toLowerCase();
}

function normalizePhrase(text: string): string {
  return stripAccentsLower(text).replace(EDGE_PUNCT, "").replace(/\s+/g, " ").trim();
}

function hasDisallowedPattern(raw: string, lowered: string): boolean {
  if (raw.includes("?")) return true;
  if (QUOTE_CHARS.test(raw)) return true;
  if (NEGATION.test(lowered)) return true;
  if (COMPOUND.test(lowered)) return true;
  return false;
}

const ACTION_ALIASES: ReadonlyArray<readonly [Action, readonly string[]]> = [
  [
    { kind: "system", action: "volume_up" },
    [
      "aumenta o volume",
      "aumentar volume",
      "aumenta volume",
      "aumentar o volume",
      "sobe o volume",
      "subir volume",
      "subir o volume",
      "mais volume",
      "volume mais",
      "volume up",
      "turn up the volume",
      "turn volume up",
      "increase volume",
      "louder",
      "subir volumen",
      "sube el volumen",
      "subir el volumen",
      "aumentar volumen",
      "mas volumen",
    ],
  ],
  [
    { kind: "system", action: "volume_down" },
    [
      "diminui o volume",
      "diminuir volume",
      "diminui volume",
      "diminuir o volume",
      "abaixa o volume",
      "abaixar volume",
      "abaixar o volume",
      "baixa o volume",
      "baixar volume",
      "baixar o volume",
      "menos volume",
      "volume menos",
      "volume down",
      "turn down the volume",
      "turn volume down",
      "decrease volume",
      "quieter",
      "softer",
      "bajar volumen",
      "baja el volumen",
      "bajar el volumen",
      "disminuir volumen",
      "menos volumen",
    ],
  ],
  [
    { kind: "system", action: "mute" },
    [
      "mutar",
      "muta",
      "mudo",
      "silenciar",
      "tira o som",
      "tirar o som",
      "sem som",
      "coloca no mudo",
      "deixa mudo",
      "mute",
      "mute audio",
      "mute sound",
      "silence",
      "mutear",
      "sin sonido",
      "quitar sonido",
      "quitar el sonido",
    ],
  ],
  [
    { kind: "system", action: "unmute" },
    [
      "desmutar",
      "desmuta",
      "tirar do mudo",
      "tira do mudo",
      "volta o som",
      "voltar o som",
      "ativa o som",
      "ativar o som",
      "liga o som",
      "ligar o som",
      "unmute",
      "unmute audio",
      "unmute sound",
      "restore sound",
      "activar sonido",
      "activar el sonido",
      "desmutear",
      "volver el sonido",
      "quitar silencio",
    ],
  ],
  [
    { kind: "system", action: "play_pause" },
    [
      "pausa",
      "pausar",
      "pausa a musica",
      "pausar a musica",
      "toca",
      "tocar",
      "tocar pausar",
      "tocar/pausar",
      "play pause",
      "play/pause",
      "continua",
      "continuar musica",
      "despausa",
      "despausar",
      "retoma",
      "retomar",
      "pause",
      "resume",
      "play",
      "pause music",
      "resume music",
      "reproducir",
      "reproducir pausar",
      "reproducir/pausar",
      "continuar",
      "reanudar",
    ],
  ],
  [
    { kind: "system", action: "next_track" },
    [
      "proxima faixa",
      "proxima musica",
      "proxima",
      "pula",
      "pula a musica",
      "pular musica",
      "pular faixa",
      "avancar faixa",
      "avanca faixa",
      "next track",
      "next song",
      "skip",
      "skip track",
      "skip song",
      "siguiente pista",
      "siguiente cancion",
      "siguiente",
      "saltar cancion",
      "saltar pista",
    ],
  ],
  [
    { kind: "system", action: "previous_track" },
    [
      "faixa anterior",
      "musica anterior",
      "volta a musica",
      "voltar musica",
      "voltar faixa",
      "anterior",
      "previous track",
      "previous song",
      "last song",
      "prev track",
      "pista anterior",
      "cancion anterior",
    ],
  ],
  [
    { kind: "window", action: "minimize" },
    [
      "minimizar",
      "minimiza",
      "minimizar janela",
      "minimiza janela",
      "minimizar a janela",
      "minimiza a janela",
      "esconder janela",
      "minimize",
      "minimise",
      "minimize window",
      "minimise window",
      "minimize the window",
      "minimizar ventana",
      "minimizar la ventana",
    ],
  ],
  [
    { kind: "window", action: "maximize" },
    [
      "maximizar",
      "maximiza",
      "maximizar janela",
      "maximiza janela",
      "maximizar a janela",
      "maximiza a janela",
      "maximize",
      "maximise",
      "maximize window",
      "maximise window",
      "maximize the window",
      "maximizar ventana",
      "maximizar la ventana",
    ],
  ],
  [
    { kind: "window", action: "restore" },
    [
      "restaurar",
      "restaura",
      "restaurar janela",
      "restaura janela",
      "restaurar a janela",
      "restaura a janela",
      "restore",
      "restore window",
      "restore the window",
      "restaurar ventana",
      "restaurar la ventana",
    ],
  ],
  [
    { kind: "system", action: "show_desktop" },
    [
      "mostrar area de trabalho",
      "mostra area de trabalho",
      "mostrar a area de trabalho",
      "mostra a area de trabalho",
      "area de trabalho",
      "ir para area de trabalho",
      "show desktop",
      "show the desktop",
      "go to desktop",
      "mostrar escritorio",
      "mostrar el escritorio",
      "ir al escritorio",
    ],
  ],
  [
    { kind: "system", action: "task_view" },
    [
      "visao de tarefas",
      "abrir visao de tarefas",
      "abre visao de tarefas",
      "mostrar visao de tarefas",
      "todas as janelas",
      "task view",
      "show task view",
      "open task view",
      "vista de tareas",
      "abrir vista de tareas",
      "mostrar vista de tareas",
    ],
  ],
];

const DICTATION_START = new Set([
  "modo ditado",
  "iniciar ditado",
  "comecar ditado",
  "ativar ditado",
  "ligar ditado",
  "start dictation",
  "dictation mode",
  "enable dictation",
  "begin dictation",
  "modo dictado",
  "iniciar dictado",
  "activar dictado",
  "empezar dictado",
]);

const DICTATION_STOP = new Set([
  "parar ditado",
  "encerrar ditado",
  "desativar ditado",
  "desligar ditado",
  "sair do ditado",
  "fim do ditado",
  "stop dictation",
  "end dictation",
  "disable dictation",
  "exit dictation",
  "parar dictado",
  "detener dictado",
  "desactivar dictado",
  "salir del dictado",
]);

const CANCEL_ALIASES = new Set([
  "para",
  "parar",
  "pare",
  "cancela",
  "cancelar",
  "chega",
  "quieto",
  "silencio",
  "stop",
  "cancel",
  "abort",
  "nevermind",
  "never mind",
  "detener",
  "detente",
]);

const ACTION_MAP = new Map<string, Action>();
for (const [action, aliases] of ACTION_ALIASES) {
  for (const alias of aliases) {
    ACTION_MAP.set(alias, action);
  }
}

function dictationLabel(active: boolean, language: Language): string {
  if (language === "en-US") return active ? "Starting dictation" : "Stopping dictation";
  if (language === "es-ES") return active ? "Iniciando dictado" : "Deteniendo dictado";
  return active ? "Iniciando ditado" : "Parando ditado";
}

function cancelLabel(language: Language): string {
  if (language === "en-US") return "Cancelled";
  if (language === "es-ES") return "Cancelado";
  return "Cancelado";
}

/** Matches exact safe local commands and enabled user routines without calling an LLM. */
export function matchLocalCommand(text: string, config: AppConfig): LocalCommand | null {
  const raw = text.trim();
  if (!raw) return null;

  const lowered = stripAccentsLower(raw);
  if (hasDisallowedPattern(raw, lowered)) return null;

  const clean = lowered.replace(EDGE_PUNCT, "").replace(/\s+/g, " ").trim();
  if (!clean) return null;

  // Match enabled user routines by exact normalized trigger first.
  const routines = Array.isArray(config.routines) ? config.routines : [];
  for (const routine of routines) {
    if (!routine.enabled) continue;
    const trigger = normalizePhrase(routine.trigger);
    if (trigger && trigger === clean) {
      return {
        kind: "routine",
        routine,
        label: routine.name.trim() || routine.trigger.trim(),
      };
    }
  }

  if (DICTATION_START.has(clean)) {
    return { kind: "dictation", active: true, label: dictationLabel(true, config.language) };
  }
  if (DICTATION_STOP.has(clean)) {
    return { kind: "dictation", active: false, label: dictationLabel(false, config.language) };
  }
  if (CANCEL_ALIASES.has(clean)) {
    return { kind: "cancel", label: cancelLabel(config.language) };
  }

  const volumeMatch = VOLUME_SET_RE.exec(clean) ?? VOLUME_SET_VERB_RE.exec(clean);
  if (volumeMatch) {
    const value = Number(volumeMatch[1]);
    if (Number.isInteger(value) && value >= 0 && value <= 100) {
      const action: Action = { kind: "system", action: "volume_set", value };
      return { kind: "action", action, label: describe(action, config.language) };
    }
    return null;
  }

  const action = ACTION_MAP.get(clean);
  if (action) {
    return { kind: "action", action, label: describe(action, config.language) };
  }

  return null;
}
