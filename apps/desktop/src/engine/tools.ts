// The tools every model gets, and how a tool call becomes one Action for the hands.
import type { Action, Language, Spot, ToolSpec } from "../shared/types.ts";

const target = {
  type: "string",
  description: "Exact visible text of a labeled element, copied from the screen. Omit for unlabeled visual targets when using x, y.",
};
const x = { type: "number", description: "Horizontal centre on the latest screen image, 0 (left) to 1000 (right)." };
const y = { type: "number", description: "Vertical centre on the latest screen image, 0 (top) to 1000 (bottom)." };

const object = (properties: Record<string, unknown>, required: string[] = []) => ({
  type: "object",
  properties,
  required,
});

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
    description: "Move the mouse and click. For labeled controls, pass the exact visible target and x, y. For unlabeled icons, canvases, SVG widgets, sliders, or game board squares, omit target and pass only x, y to avoid target_not_found.",
    parameters: object(
      {
        target,
        x,
        y,
        button: { type: "string", enum: ["left", "right", "middle"] },
        double: { type: "boolean", description: "Double click, e.g. to open a desktop icon or a file." },
      },
      [],
    ),
  },
  {
    name: "type_text",
    description:
      "Type text with the keyboard. With target it first clicks that field. Without target it types where the cursor already is.",
    parameters: object(
      {
        text: { type: "string" },
        target,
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
    description: "Scroll the page or list under x, y (default: middle of the active window).",
    parameters: object(
      {
        direction: { type: "string", enum: ["up", "down", "left", "right"] },
        amount: { type: "integer", description: "Wheel notches, 1 to 30. 5 is about half a page. Default 5." },
        x,
        y,
      },
      ["direction"],
    ),
  },
  {
    name: "drag",
    description: "Drag with the left button held: move files, sliders, windows, or select text.",
    parameters: object(
      {
        from_target: target,
        from_x: x,
        from_y: y,
        to_target: target,
        to_x: x,
        to_y: y,
      },
      ["from_x", "from_y", "to_x", "to_y"],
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
    description: "Sound, media and desktop: volume in percent, mute, play or pause, tracks, lock, show desktop.",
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
      "Get a fresh screen image plus the list of visible buttons, fields and texts with their x, y. Give x, y, width, height to zoom into a small area and read small text. Use it when a target was not found or text is too small.",
    parameters: object({
      x: { type: "number", description: "Left edge of the zoom area, 0 to 1000." },
      y: { type: "number", description: "Top edge of the zoom area, 0 to 1000." },
      width: { type: "number" },
      height: { type: "number" },
      grid: { type: "boolean", description: "Draw numbered 0..1000 coordinate lines on the image for precise positioning." },
      som: { type: "boolean", description: "Overlay numbered orange Set-of-Mark badges on interactive elements and return matching id numbers. Use on dense web UIs, menus, and forms." },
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
    description: "Show the user where something is, without clicking: highlights it with a short note. Use the exact visible target and x, y for labeled controls; omit target and pass only x, y for unlabeled visual targets.",
    parameters: object({ target, x, y, note: { type: "string", description: "At most 12 words, in the user's language." } }),
  },
  {
    name: "show_guide",
    description: "Mostrar sem clicar: destaque o alvo e uma nota opcional até o usuário dispensar com X ou voz.",
    parameters: object({ target, x, y, note: { type: "string", description: "Optional short callout in the user's language." } }, ["note"]),
  },
  {
    name: "dismiss_guide",
    description: "Clear any persistent visual guide from the screen.",
    parameters: object({}),
  },
  {
    name: "read_clipboard",
    description: "Read plain text from the Windows clipboard, limited to 4000 characters.",
    parameters: object({}),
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

/** Some models answer in 0..1 fractions instead of 0..1000. Both numbers must agree to be rescaled. */
function spot(targetValue: unknown, xValue: unknown, yValue: unknown): Spot {
  const result: Spot = {};
  const label = str(targetValue);
  if (label) result.target = label;
  let px = num(xValue);
  let py = num(yValue);
  if (px === undefined || py === undefined) return result;
  if (px > 0 && py > 0 && px <= 1 && py <= 1 && !(Number.isInteger(px) && Number.isInteger(py))) {
    px *= 1000;
    py *= 1000;
  }
  result.x = clamp(px, 0, 1000);
  result.y = clamp(py, 0, 1000);
  return result;
}

const oneOf = <T extends string>(value: unknown, options: readonly T[]): T | undefined => {
  const text = str(value)?.toLowerCase().replace(/[\s-]+/g, "_");
  return options.find((option) => option === text);
};

/** Returns null for tools the session handles itself (look, recall_memory, save_memory, dismiss_guide, read_clipboard, write_clipboard) and a string when the call is unusable. */
export function toAction(name: string, args: Record<string, unknown>): Action | string | null {
  switch (name) {
    case "click": {
      const at = spot(args.target, args.x, args.y);
      if (!at.target && at.x === undefined) return "click needs a target or x and y";
      return {
        kind: "click",
        ...at,
        button: oneOf(args.button, ["left", "right", "middle"]) ?? "left",
        count: bool(args.double) ? 2 : 1,
      };
    }
    case "type_text": {
      const text = typeof args.text === "string" ? args.text : (str(args.text) ?? "");
      if (!text && !bool(args.clear) && !bool(args.submit)) return "type_text needs text";
      return {
        kind: "type",
        ...spot(args.target, args.x, args.y),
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
      return {
        kind: "scroll",
        ...spot(undefined, args.x, args.y),
        direction,
        amount: clamp(Math.round(Math.abs(num(args.amount) ?? 5)), 1, 30),
      };
    }
    case "drag": {
      const from = spot(args.from_target, args.from_x, args.from_y);
      const to = spot(args.to_target, args.to_x, args.to_y);
      if ((!from.target && from.x === undefined) || (!to.target && to.x === undefined)) return "drag needs both ends";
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
      const at = spot(args.target, args.x, args.y);
      if (!at.target && at.x === undefined) return "point_at needs a target or x and y";
      const note = str(args.note);
      return note ? { kind: "highlight", ...at, note } : { kind: "highlight", ...at };
    }
    case "show_guide": {
      const at = spot(args.target, args.x, args.y);
      if (!at.target && at.x === undefined) return "show_guide needs a target or x and y";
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
const PT: Copy = {
  click: "Clicando em {0}",
  double: "Abrindo {0}",
  right: "Botão direito em {0}",
  here: "Clicando",
  hover: "Indo até {0}",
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
  play_pause: "Tocar ou pausar",
  next_track: "Próxima faixa",
  previous_track: "Faixa anterior",
  lock: "Bloqueando o PC",
  show_desktop: "Mostrando a área de trabalho",
  task_view: "Abrindo a visão de tarefas",
  highlight: "Mostrando {0}",
  wait: "Esperando carregar",
  look: "Olhando a tela",
  recall_memory: "Consultando memória",
  save_memory: "Salvando na memória",
  show_guide: "Mostrando na tela",
  dismiss_guide: "Limpando destaque",
  read_clipboard: "Lendo área de transferência",
  write_clipboard: "Copiando texto",
};
const EN: Copy = {
  click: "Clicking {0}",
  double: "Opening {0}",
  right: "Right-clicking {0}",
  here: "Clicking",
  hover: "Moving to {0}",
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
  play_pause: "Play or pause",
  next_track: "Next track",
  previous_track: "Previous track",
  lock: "Locking the PC",
  show_desktop: "Showing the desktop",
  task_view: "Opening task view",
  highlight: "Showing {0}",
  wait: "Waiting for it to load",
  look: "Looking at the screen",
  recall_memory: "Searching memory",
  save_memory: "Saving to memory",
  show_guide: "Showing on screen",
  dismiss_guide: "Clearing highlight",
  read_clipboard: "Reading clipboard",
  write_clipboard: "Copying text",
};

const short = (text: string, max = 34) => (text.length > max ? `${text.slice(0, max - 1).trimEnd()}…` : text);

/** What the HUD shows while the hands work. */
export function describe(action: Action | "look" | "recall_memory" | "save_memory" | "show_guide" | "dismiss_guide" | "read_clipboard" | "write_clipboard", language: Language): string {
  const copy = language === "en-US" ? EN : PT;
  const say = (key: string, value = "") => (copy[key] ?? key).replace("{0}", value);
  if (action === "look" || action === "recall_memory" || action === "save_memory" || action === "show_guide" || action === "dismiss_guide" || action === "read_clipboard" || action === "write_clipboard") return say(action);
  switch (action.kind) {
    case "click":
      if (!action.target) return say("here");
      return say(action.button === "right" ? "right" : (action.count ?? 1) > 1 ? "double" : "click", short(action.target));
    case "hover":
      return say("hover", short(action.target ?? ""));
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
    case "highlight":
      return say("highlight", short(action.target ?? ""));
    case "wait":
      return say("wait");
  }
}
