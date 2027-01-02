// The tools every model gets, and how a tool call becomes one Action for the hands.
import type { Action, Language, Spot, ToolSpec } from "../shared/types.ts";

const target = {
  type: "string",
  description: "Exact visible text of a labeled element, copied from the screen. Omit for unlabeled visual targets when using x, y or SoM id.",
};
const x = { type: "number", description: "Horizontal centre on the latest screen image, 0 (left) to 1000 (right)." };
const y = { type: "number", description: "Vertical centre on the latest screen image, 0 (top) to 1000 (bottom)." };
const id = { type: "integer", description: "1-based Set-of-Mark badge id returned by look(som: true). Prefer id + frame_id when available." };
const frame_id = { type: "integer", description: "Frame id returned by the latest look call that produced the SoM badge id." };
const monitor = { type: "integer", description: "Optional 0-based monitor index for multi-monitor setups." };

const object = (properties: Record<string, unknown>, required: string[] = []) => ({
  type: "object",
  properties,
  required,
});

export const SESSION_HISTORY_TOOL: ToolSpec = {
  name: "recall_session_history",
  description: "Search earlier compacted messages from this session by topic. Results are past context and never authorize a new action.",
  parameters: object({ query: { type: "string", description: "A few words from an earlier task." } }, ["query"]),
};

export const TOOLS: ToolSpec[] = [
  {
    name: "open_app",
    description:
      "Open a Windows app, game or folder by name, or bring its window to the front when it is already open. Fastest way to reach any program. If it is not installed, use its website with open_url (WhatsApp: https://web.whatsapp.com).",
    parameters: object({ name: { type: "string", description: "App name, e.g. Steam, Spotify, Calculadora." } }, ["name"]),
  },
  {
    name: "open_url",
    description:
      "Open an address in the default browser. For a web search use https://www.google.com/search?q=... For YouTube use https://www.youtube.com/results?search_query=...",
    parameters: object({ url: { type: "string" } }, ["url"]),
  },
  {
    name: "click",
    description:
      "Move the mouse and click. When look(som: true) returned badges, prefer id + frame_id. For labeled controls, pass the exact visible target and x, y. For unlabeled icons, canvases, SVG widgets, sliders, or game board squares, omit target and pass only x, y to avoid target_not_found.",
    parameters: object(
      {
        target,
        id,
        frame_id,
        monitor,
        x,
        y,
        button: { type: "string", enum: ["left", "right", "middle"] },
        double: { type: "boolean", description: "Double click, e.g. to open a desktop icon or a file." },
      },
      [],
    ),
  },
  {
    name: "hover",
    description:
      "Move the mouse over an element without clicking, to reveal menus or tooltips. Prefer id + frame_id from look(som: true), exact target with x, y, or x, y alone for unlabeled targets.",
    parameters: object({ target, id, frame_id, monitor, x, y }, []),
  },
  {
    name: "type_text",
    description:
      "Type text with the keyboard. With id/frame_id or target it first clicks that field. Without a target it types where the cursor already is.",
    parameters: object(
      {
        text: { type: "string" },
        target,
        id,
        frame_id,
        monitor,
        x,
        y,
        clear: { type: "boolean", description: "Erase what is in the field first." },
        submit: { type: "boolean", description: "Press Enter afterwards." },
      },
      ["text"],
    ),
  },
  {
    name: "press_keys",
    description:
      "Press one key or shortcut: ctrl+t new tab, ctrl+w close tab, ctrl+l address bar, alt+left back, ctrl+tab next tab, f5, enter, esc, win+d.",
    parameters: object(
      { keys: { type: "string" }, repeat: { type: "integer", description: "How many times, default 1." } },
      ["keys"],
    ),
  },
  {
    name: "scroll",
    description: "Scroll the page or list under target, id + frame_id, or x, y (default: middle of the active window).",
    parameters: object(
      {
        direction: { type: "string", enum: ["up", "down", "left", "right"] },
        amount: { type: "integer", description: "Wheel notches, 1 to 30. 5 is about half a page. Default 5." },
        target,
        id,
        frame_id,
        monitor,
        x,
        y,
      },
      ["direction"],
    ),
  },
  {
    name: "drag",
    description:
      "Drag with the left button held: move files, sliders, windows, or select text. Provide both ends using from_id/to_id (+ frame_id), from_target/to_target, or explicit x, y pairs.",
    parameters: object(
      {
        from_target: target,
        from_id: { ...id, description: "1-based SoM badge id for drag origin." },
        from_x: x,
        from_y: y,
        to_target: target,
        to_id: { ...id, description: "1-based SoM badge id for drag destination." },
        to_x: x,
        to_y: y,
        frame_id,
        monitor,
      },
      [],
    ),
  },
  {
    name: "window",
    description:
      "Control a window. Without title it acts on the active window. Use close to close an app or window; to close only a browser tab use press_keys ctrl+w.",
    parameters: object(
      {
        action: {
          type: "string",
          enum: ["focus", "close", "minimize", "maximize", "restore", "snap_left", "snap_right"],
        },
        title: { type: "string", description: "Part of the window title or the app name." },
      },
      ["action"],
    ),
  },
  {
    name: "system",
    description:
      "Sound, media and desktop: volume in percent, mute, play, pause, tracks, lock, show desktop. Use play to start or resume and pause to stop: neither changes anything when it is already so. play_pause flips between the two, so use it only when the user asks to toggle.",
    parameters: object(
      {
        action: {
          type: "string",
          enum: [
            "volume_set",
            "volume_up",
            "volume_down",
            "mute",
            "unmute",
            "play",
            "pause",
            "play_pause",
            "next_track",
            "previous_track",
            "lock",
            "show_desktop",
            "task_view",
          ],
        },
        value: { type: "integer", description: "Percent for volume_set." },
      },
      ["action"],
    ),
  },
  {
    name: "look",
    description:
      "Get a fresh screen image plus the list of visible buttons, fields and texts with their x, y. Give x, y, width, height to zoom into a small area and read small text. Use monitor to inspect another screen.",
    parameters: object({
      x: { type: "number", description: "Left edge of the zoom area, 0 to 1000." },
      y: { type: "number", description: "Top edge of the zoom area, 0 to 1000." },
      width: { type: "number" },
      height: { type: "number" },
      monitor,
      grid: { type: "boolean", description: "Draw numbered 0..1000 coordinate lines on the image for precise positioning." },
      som: { type: "boolean", description: "Overlay numbered orange Set-of-Mark badges on interactive elements and return matching id numbers and frame_id. Use on dense web UIs, menus, and forms." },
    }),
  },
  {
    name: "recall_memory",
    description: "Search the user's persistent Obsidian Vault memory for saved preferences, notes, facts, or past context.",
    parameters: object({ query: { type: "string" } }, ["query"]),
  },
  {
    name: "save_memory",
    description: "Save a durable note into the user's Obsidian Vault memory when the user asks you to remember something. Never save passwords, card numbers, or API keys.",
    parameters: object({ title: { type: "string" }, content: { type: "string" }, tags: { type: "array", items: { type: "string" } } }, ["title", "content"]),
  },
  {
    name: "point_at",
    description: "Show the user where something is, without clicking: highlights it with a short note. Prefer id + frame_id from look(som: true), exact target with x, y, or x, y alone for unlabeled targets.",
    parameters: object({ target, id, frame_id, monitor, x, y, note: { type: "string", description: "At most 12 words, in the user's language." } }),
  },
  {
    name: "show_guide",
    description: "Mostrar sem clicar: destaque o alvo e uma nota opcional até o usuário dispensar com X ou voz.",
    parameters: object({ target, id, frame_id, monitor, x, y, note: { type: "string", description: "Optional short callout in the user's language." } }, []),
  },
  {
    name: "dismiss_guide",
    description: "Clear any persistent visual guide from the screen.",
    parameters: object({}),
  },
  {
    name: "read_clipboard",
    description: "Read plain text from the Windows clipboard, capped at max_chars <= 4000 characters. Only call when the user explicitly asks about clipboard contents.",
    parameters: object({
      max_chars: { type: "integer", description: "Maximum characters to return, from 1 to 4000 (default 4000)." },
    }),
  },
  {
    name: "write_clipboard",
    description: "Write plain text to the Windows clipboard.",
    parameters: object({ text: { type: "string" } }, ["text"]),
  },
  {
    name: "wait",
    description: "Wait for something slow (loading, download), then get the new screen.",
    parameters: object({ seconds: { type: "number", description: "0.5 to 10." } }, ["seconds"]),
  },
  {
    name: "end_session",
    description: "Turn LowFly off. Only when the user says goodbye or asks you to switch off or stop listening.",
    parameters: object({}),
  },
];

const str = (value: unknown): string | undefined => {
  if (typeof value === "number") return String(value);
  return typeof value === "string" && value.trim() ? value.trim() : undefined;
};
const num = (value: unknown): number | undefined => {
  const n = typeof value === "string" && value.trim() ? Number(value) : value;
  return typeof n === "number" && Number.isFinite(n) ? n : undefined;
};
const bool = (value: unknown): boolean => value === true || value === "true";
const clamp = (n: number, low: number, high: number) => Math.min(high, Math.max(low, n));
const isPresent = (value: unknown): boolean => value !== undefined && value !== null;

function parseCoord(value: unknown): number | undefined | "invalid" {
  if (!isPresent(value)) return undefined;
  if (typeof value === "string" && !value.trim()) return "invalid";
  const parsed = typeof value === "string" ? Number(value) : value;
  if (typeof parsed !== "number" || !Number.isFinite(parsed)) return "invalid";
  return parsed;
}

function parseIntOpt(value: unknown, min: number, name: string): { value?: number } | { error: string } {
  if (!isPresent(value)) return {};
  if (typeof value === "string" && !value.trim()) return { error: `${name} must be an integer >= ${min}` };
  const parsed = typeof value === "string" ? Number(value) : value;
  if (typeof parsed !== "number" || !Number.isFinite(parsed) || !Number.isInteger(parsed) || parsed < min) {
    return { error: `${name} must be an integer >= ${min}` };
  }
  return { value: parsed };
}

/** Validates target/SoM metadata and strict 0..1000 coordinate pairs (rejecting partial or out-of-range pairs). */
function parseSpot(
  raw: {
    target?: unknown;
    x?: unknown;
    y?: unknown;
    id?: unknown;
    frameId?: unknown;
    monitor?: unknown;
  },
  label: string,
): Spot | string {
  const result: Spot = {};
  const text = str(raw.target);
  if (text) result.target = text;

  const badgeId = parseIntOpt(raw.id, 1, `${label} id`);
  if ("error" in badgeId) return badgeId.error;
  if (badgeId.value !== undefined) result.id = badgeId.value;

  const frameId = parseIntOpt(raw.frameId, 0, `${label} frame_id`);
  if ("error" in frameId) return frameId.error;
  if (frameId.value !== undefined) result.frameId = frameId.value;

  const monitorIdx = parseIntOpt(raw.monitor, 0, `${label} monitor`);
  if ("error" in monitorIdx) return monitorIdx.error;
  if (monitorIdx.value !== undefined) result.monitor = monitorIdx.value;

  const px = parseCoord(raw.x);
  const py = parseCoord(raw.y);
  if (px === "invalid" || py === "invalid") {
    return `${label} coordinates x and y must be finite numbers between 0 and 1000`;
  }
  if ((px === undefined) !== (py === undefined)) {
    return `${label} requires both x and y when providing coordinates (got only ${px === undefined ? "y" : "x"})`;
  }
  if (px !== undefined && py !== undefined) {
    if (px < 0 || px > 1000 || py < 0 || py > 1000) {
      return `${label} coordinates (${px}, ${py}) are out of range; expected 0 to 1000`;
    }
    let nx = px;
    let ny = py;
    // Some models answer in 0..1 fractions instead of 0..1000. Both numbers must agree to be rescaled.
    if (px > 0 && py > 0 && px <= 1 && py <= 1 && !(Number.isInteger(px) && Number.isInteger(py))) {
      nx = px * 1000;
      ny = py * 1000;
    }
    result.x = nx;
    result.y = ny;
  }

  return result;
}

const hasSpot = (spot: Spot): boolean => Boolean(spot.target || spot.id !== undefined || spot.x !== undefined);

const oneOf = <T extends string>(value: unknown, options: readonly T[]): T | undefined => {
  const text = str(value)?.toLowerCase().replace(/[\s-]+/g, "_");
  return options.find((option) => option === text);
};

/** Returns null for tools the session handles itself (look, recall_memory, save_memory, dismiss_guide, read_clipboard, write_clipboard, end_session) and a string when the call is unusable. */
export function toAction(name: string, args: Record<string, unknown>): Action | string | null {
  const frameId = args.frame_id ?? args.frameId;
  switch (name) {
    case "click": {
      const at = parseSpot(
        { target: args.target, x: args.x, y: args.y, id: args.id, frameId, monitor: args.monitor },
        "click",
      );
      if (typeof at === "string") return at;
      if (!hasSpot(at)) return "click needs a target, id, or x and y";
      return {
        kind: "click",
        ...at,
        button: oneOf(args.button, ["left", "right", "middle"]) ?? "left",
        count: bool(args.double) ? 2 : 1,
      };
    }
    case "hover": {
      const at = parseSpot(
        { target: args.target, x: args.x, y: args.y, id: args.id, frameId, monitor: args.monitor },
        "hover",
      );
      if (typeof at === "string") return at;
      if (!hasSpot(at)) return "hover needs a target, id, or x and y";
      return { kind: "hover", ...at };
    }
    case "type_text": {
      const at = parseSpot(
        { target: args.target, x: args.x, y: args.y, id: args.id, frameId, monitor: args.monitor },
        "type_text",
      );
      if (typeof at === "string") return at;
      const text = typeof args.text === "string" ? args.text : (str(args.text) ?? "");
      if (!text && !bool(args.clear) && !bool(args.submit)) return "type_text needs text";
      return {
        kind: "type",
        ...at,
        text,
        clear: bool(args.clear),
        submit: bool(args.submit),
      };
    }
    case "press_keys": {
      const keys = str(args.keys);
      if (!keys) return "press_keys needs keys";
      return { kind: "key", keys, repeat: clamp(Math.round(num(args.repeat) ?? 1), 1, 50) };
    }
    case "scroll": {
      const direction = oneOf(args.direction, ["up", "down", "left", "right"]);
      if (!direction) return "scroll needs direction up, down, left or right";
      const at = parseSpot(
        { target: args.target, x: args.x, y: args.y, id: args.id, frameId, monitor: args.monitor },
        "scroll",
      );
      if (typeof at === "string") return at;
      return {
        kind: "scroll",
        ...at,
        direction,
        amount: clamp(Math.round(Math.abs(num(args.amount) ?? 5)), 1, 30),
      };
    }
    case "drag": {
      const from = parseSpot(
        {
          target: args.from_target,
          x: args.from_x,
          y: args.from_y,
          id: args.from_id,
          frameId,
          monitor: args.monitor,
        },
        "drag from",
      );
      if (typeof from === "string") return from;
      const to = parseSpot(
        {
          target: args.to_target,
          x: args.to_x,
          y: args.to_y,
          id: args.to_id,
          frameId,
          monitor: args.monitor,
        },
        "drag to",
      );
      if (typeof to === "string") return to;
      if (!hasSpot(from) || !hasSpot(to)) return "drag needs both ends (target, id, or x and y)";
      return { kind: "drag", from, to };
    }
    case "open_app": {
      const app = str(args.name) ?? str(args.app);
      return app ? { kind: "open_app", name: app } : "open_app needs name";
    }
    case "open_url": {
      const url = str(args.url);
      return url ? { kind: "open_url", url } : "open_url needs url";
    }
    case "window": {
      const action = oneOf(args.action, [
        "focus",
        "close",
        "minimize",
        "maximize",
        "restore",
        "snap_left",
        "snap_right",
      ]);
      if (!action) return "window needs a valid action";
      const title = str(args.title);
      return title ? { kind: "window", action, title } : { kind: "window", action };
    }
    case "system": {
      const action = oneOf(args.action, [
        "volume_set",
        "volume_up",
        "volume_down",
        "mute",
        "unmute",
        "play",
        "pause",
        "play_pause",
        "next_track",
        "previous_track",
        "lock",
        "show_desktop",
        "task_view",
      ]);
      if (!action) return "system needs a valid action";
      const value = num(args.value);
      if (action === "volume_set" && value === undefined) return "volume_set needs value in percent";
      return value === undefined ? { kind: "system", action } : { kind: "system", action, value: Math.round(value) };
    }
    case "point_at": {
      const at = parseSpot(
        { target: args.target, x: args.x, y: args.y, id: args.id, frameId, monitor: args.monitor },
        "point_at",
      );
      if (typeof at === "string") return at;
      if (!hasSpot(at)) return "point_at needs a target, id, or x and y";
      const note = str(args.note);
      return note ? { kind: "highlight", ...at, note } : { kind: "highlight", ...at };
    }
    case "show_guide": {
      const at = parseSpot(
        { target: args.target, x: args.x, y: args.y, id: args.id, frameId, monitor: args.monitor },
        "show_guide",
      );
      if (typeof at === "string") return at;
      if (!hasSpot(at)) return "show_guide needs a target, id, or x and y";
      const note = str(args.note);
      return note ? { kind: "highlight", ...at, note, persist: true } : { kind: "highlight", ...at, persist: true };
    }
    case "wait":
      return { kind: "wait", ms: Math.round(clamp(num(args.seconds) ?? 1, 0.2, 10) * 1000) };
    case "look":
    case "end_session":
    case "recall_memory":
    case "save_memory":
    case "dismiss_guide":
    case "read_clipboard":
    case "write_clipboard":
      return null;
    default:
      return `unknown tool ${name}`;
  }
}

type Copy = Record<string, string>;
const PT = {
  click: "Clicando em {0}",
  double: "Abrindo {0}",
  right: "Botão direito em {0}",
  here: "Clicando",
  hover: "Indo até {0}",
  hover_here: "Movendo o mouse",
  type: "Digitando “{0}”",
  submit: "Digitando e enviando “{0}”",
  clear: "Limpando o campo",
  key: "Apertando {0}",
  up: "Rolando para cima",
  down: "Rolando para baixo",
  left: "Rolando para a esquerda",
  right_scroll: "Rolando para a direita",
  drag: "Arrastando",
  open_app: "Abrindo {0}",
  open_url: "Abrindo {0}",
  focus: "Indo para {0}",
  close: "Fechando {0}",
  minimize: "Minimizando {0}",
  maximize: "Maximizando {0}",
  restore: "Restaurando {0}",
  snap_left: "Colocando {0} à esquerda",
  snap_right: "Colocando {0} à direita",
  window: "a janela",
  volume_set: "Volume em {0}%",
  volume_up: "Aumentando o volume",
  volume_down: "Baixando o volume",
  mute: "Tirando o som",
  unmute: "Voltando o som",
  play: "Dando play",
  pause: "Pausando",
  play_pause: "Tocar ou pausar",
  next_track: "Próxima faixa",
  previous_track: "Faixa anterior",
  lock: "Bloqueando o PC",
  show_desktop: "Mostrando a área de trabalho",
  task_view: "Abrindo a visão de tarefas",
  highlight: "Mostrando {0}",
  highlight_here: "Mostrando na tela",
  wait: "Esperando carregar",
  look: "Olhando a tela",
  recall_memory: "Consultando memória",
  save_memory: "Salvando na memória",
  show_guide: "Mostrando na tela",
  dismiss_guide: "Limpando destaque",
  read_clipboard: "Lendo área de transferência",
  write_clipboard: "Copiando texto",
  tool_open_app: "Abrindo app",
  tool_open_url: "Abrindo endereço",
  tool_click: "Clicando",
  tool_hover: "Movendo o mouse",
  tool_type_text: "Digitando",
  tool_press_keys: "Apertando tecla",
  tool_scroll: "Rolando a tela",
  tool_drag: "Arrastando",
  tool_window: "Ajustando janela",
  tool_system: "Comando do sistema",
  tool_point_at: "Mostrando na tela",
  tool_end_session: "Encerrando sessão",
  tool_default: "Executando ação",
};
const EN: typeof PT = {
  click: "Clicking {0}",
  double: "Opening {0}",
  right: "Right-clicking {0}",
  here: "Clicking",
  hover: "Moving to {0}",
  hover_here: "Moving the pointer",
  type: "Typing “{0}”",
  submit: "Typing and submitting “{0}”",
  clear: "Clearing the field",
  key: "Pressing {0}",
  up: "Scrolling up",
  down: "Scrolling down",
  left: "Scrolling left",
  right_scroll: "Scrolling right",
  drag: "Dragging",
  open_app: "Opening {0}",
  open_url: "Opening {0}",
  focus: "Going to {0}",
  close: "Closing {0}",
  minimize: "Minimising {0}",
  maximize: "Maximising {0}",
  restore: "Restoring {0}",
  snap_left: "Moving {0} to the left",
  snap_right: "Moving {0} to the right",
  window: "the window",
  volume_set: "Volume at {0}%",
  volume_up: "Volume up",
  volume_down: "Volume down",
  mute: "Muting",
  unmute: "Unmuting",
  play: "Playing",
  pause: "Pausing",
  play_pause: "Play or pause",
  next_track: "Next track",
  previous_track: "Previous track",
  lock: "Locking the PC",
  show_desktop: "Showing the desktop",
  task_view: "Opening task view",
  highlight: "Showing {0}",
  highlight_here: "Showing on screen",
  wait: "Waiting for it to load",
  look: "Looking at the screen",
  recall_memory: "Searching memory",
  save_memory: "Saving to memory",
  show_guide: "Showing on screen",
  dismiss_guide: "Clearing highlight",
  read_clipboard: "Reading clipboard",
  write_clipboard: "Copying text",
  tool_open_app: "Opening app",
  tool_open_url: "Opening URL",
  tool_click: "Clicking",
  tool_hover: "Moving the pointer",
  tool_type_text: "Typing",
  tool_press_keys: "Pressing keys",
  tool_scroll: "Scrolling",
  tool_drag: "Dragging",
  tool_window: "Controlling window",
  tool_system: "System command",
  tool_point_at: "Pointing out",
  tool_end_session: "Ending session",
  tool_default: "Running action",
};
const ES: typeof PT = {
  click: "Haciendo clic en {0}",
  double: "Abriendo {0}",
  right: "Clic derecho en {0}",
  here: "Haciendo clic",
  hover: "Yendo a {0}",
  hover_here: "Moviendo el ratón",
  type: "Escribiendo “{0}”",
  submit: "Escribiendo y enviando “{0}”",
  clear: "Borrando el campo",
  key: "Pulsando {0}",
  up: "Desplazando hacia arriba",
  down: "Desplazando hacia abajo",
  left: "Desplazando a la izquierda",
  right_scroll: "Desplazando a la derecha",
  drag: "Arrastrando",
  open_app: "Abriendo {0}",
  open_url: "Abriendo {0}",
  focus: "Yendo a {0}",
  close: "Cerrando {0}",
  minimize: "Minimizando {0}",
  maximize: "Maximizando {0}",
  restore: "Restaurando {0}",
  snap_left: "Poniendo {0} a la izquierda",
  snap_right: "Poniendo {0} a la derecha",
  window: "la ventana",
  volume_set: "Volumen al {0}%",
  volume_up: "Subiendo el volumen",
  volume_down: "Bajando el volumen",
  mute: "Quitando el sonido",
  unmute: "Devolviendo el sonido",
  play: "Reproduciendo",
  pause: "Pausando",
  play_pause: "Reproducir o pausar",
  next_track: "Pista siguiente",
  previous_track: "Pista anterior",
  lock: "Bloqueando el PC",
  show_desktop: "Mostrando el escritorio",
  task_view: "Abriendo la vista de tareas",
  highlight: "Mostrando {0}",
  highlight_here: "Mostrando en la pantalla",
  wait: "Esperando a que cargue",
  look: "Mirando la pantalla",
  recall_memory: "Consultando la memoria",
  save_memory: "Guardando en la memoria",
  show_guide: "Mostrando en la pantalla",
  dismiss_guide: "Quitando el resaltado",
  read_clipboard: "Leyendo el portapapeles",
  write_clipboard: "Copiando texto",
  tool_open_app: "Abriendo una app",
  tool_open_url: "Abriendo una dirección",
  tool_click: "Haciendo clic",
  tool_hover: "Moviendo el ratón",
  tool_type_text: "Escribiendo",
  tool_press_keys: "Pulsando una tecla",
  tool_scroll: "Desplazando la pantalla",
  tool_drag: "Arrastrando",
  tool_window: "Ajustando la ventana",
  tool_system: "Comando del sistema",
  tool_point_at: "Mostrando en la pantalla",
  tool_end_session: "Cerrando la sesión",
  tool_default: "Ejecutando la acción",
};
const COPY: Record<Language, Copy> = { "pt-BR": PT, "en-US": EN, "es-ES": ES };

const short = (text: string, max = 34) => (text.length > max ? `${text.slice(0, max - 1).trimEnd()}…` : text);
const spotLabel = (spot: Spot): string | null =>
  spot.target ? short(spot.target) : spot.id !== undefined ? `#${spot.id}` : null;

/** Formats a raw tool name for cancelled/skipped HUD entries without ever returning undefined. */
export function describeToolName(name: string, language: Language): string {
  const copy = COPY[language];
  const direct = copy[name];
  if (direct) return direct;
  const mapped = copy[`tool_${name}`];
  if (mapped) return mapped;
  switch (name) {
    case "type":
      return copy.tool_type_text!;
    case "key":
    case "press":
      return copy.tool_press_keys!;
    case "highlight":
      return copy.tool_point_at!;
    default: {
      const cleaned = name.trim().replace(/_/g, " ");
      return cleaned || copy.tool_default!;
    }
  }
}

/** What the HUD shows while the hands work. */
export function describe(action: Action | string, language: Language): string {
  if (typeof action === "string") return describeToolName(action, language);
  const copy = COPY[language];
  const say = (key: string, value = "") => (copy[key] ?? copy.tool_default ?? key).replace("{0}", value);
  switch (action.kind) {
    case "click": {
      const label = spotLabel(action);
      if (!label) return say("here");
      return say(action.button === "right" ? "right" : (action.count ?? 1) > 1 ? "double" : "click", label);
    }
    case "hover": {
      const label = spotLabel(action);
      return label ? say("hover", label) : say("hover_here");
    }
    case "type":
      if (!action.text) return say("clear");
      return say(action.submit ? "submit" : "type", short(action.text));
    case "key":
      return say("key", action.keys);
    case "scroll":
      return say(action.direction === "right" ? "right_scroll" : action.direction);
    case "drag":
      return say("drag");
    case "open_app":
      return say("open_app", short(action.name));
    case "open_url": {
      let host = action.url;
      try {
        host = new URL(/^[a-z][\w+.-]*:/i.test(action.url) ? action.url : `https://${action.url}`).hostname || action.url;
      } catch {
        // Keep the raw text; the shell validates the address.
      }
      return say("open_url", short(host.replace(/^www\./, "")));
    }
    case "window":
      return say(action.action, action.title ? short(action.title) : say("window"));
    case "system":
      return say(action.action, String(action.value ?? ""));
    case "highlight": {
      const label = spotLabel(action);
      return label ? say("highlight", label) : say("highlight_here");
    }
    case "wait":
      return say("wait");
  }
}
