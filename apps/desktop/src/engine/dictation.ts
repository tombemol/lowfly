// Wispr-Flow-style smart dictation formatting and focus-verified insertion controller.
import type { DictationStyle } from "../shared/types.ts";

export interface DictationOutcome {
  ok: boolean;
  inserted: boolean;
  text: string;
  focusedWindow: string | null;
  reason: string | null;
}

interface TextSegment {
  protected: boolean;
  value: string;
}

// Preserves URLs, emails, Windows/POSIX paths, inline code, identifiers (camelCase/snake_case/dotted/slash), and numbers.
const PROTECTED_RE =
  /`[^`]+`|https?:\/\/[^\s,;]+|www\.[^\s,;]+|[\w.+-]+@[\w.-]+\.[A-Za-z]{2,}|[A-Za-z]:\\[^\s,;]+|(?:\/[\w.-]+){2,}|\b[A-Za-z0-9_]+(?:[._/\\-][A-Za-z0-9_]+)+\b|\b[a-z]+[A-Z][A-Za-z0-9]*\b|\b\d+(?:[.,:/-]\d+)*\b/g;

const GREETING_RE =
  /^((?:oi|ola|olá|bom dia|boa tarde|boa noite|prezado(?:a)?|caro(?:a)?|hi|hello|hey|dear|good morning|good afternoon|good evening|hola|buenos dias|buenos días|buenas tardes|buenas noches|estimado(?:a)?)[^,\n!.?:]{0,40}[,!:])[ \t]+(?=\S)/i;

/** "Bom dia, Jo?o." The name belongs to the greeting. */
const NAME_AFTER_GREETING_RE = /^([^\n]+,)\n\n(\p{Lu}[\p{L}'\u2019-]*(?: \p{Lu}[\p{L}'\u2019-]*){0,2}[,.!:])[ \t]+(?=\S)/u;

const CLOSING_RE =
  /([.!?])[ \t]+((?:obrigad[oa]|atenciosamente|abra[cç]os?|grato|best regards|kind regards|regards|thanks|thank you|sincerely|cheers|saludos|gracias|atentamente)(?:\s+[A-Za-zÀ-ÿ]+)?[,!]?)/gi;

const URL_OR_PATH_END_RE = /^(?:https?:\/\/|www\.|[A-Za-z]:\\|\/[\w.-]+\/|[\w.+-]+@[\w.-]+\.[A-Za-z]{2,})/i;

function splitProtected(input: string): TextSegment[] {
  const segments: TextSegment[] = [];
  let cursor = 0;
  PROTECTED_RE.lastIndex = 0;
  let match: RegExpExecArray | null;
  while ((match = PROTECTED_RE.exec(input)) !== null) {
    if (match.index > cursor) {
      segments.push({ protected: false, value: input.slice(cursor, match.index) });
    }
    segments.push({ protected: true, value: match[0] });
    cursor = match.index + match[0].length;
  }
  if (cursor < input.length) {
    segments.push({ protected: false, value: input.slice(cursor) });
  }
  return segments;
}

function cleanProseSpacing(text: string): string {
  return text
    .replace(/[ \t]+/g, " ")
    .replace(/ +([,.;:!?])/g, "$1")
    .replace(/([,.;:!?])([^\s\d.,;:!?)\]}"'”’])/g, "$1 $2");
}

function capitalizeSentences(segments: TextSegment[]): TextSegment[] {
  let capitalizeNext = true;
  return segments.map((segment) => {
    if (segment.protected) {
      if (capitalizeNext && segment.value.length > 0) capitalizeNext = false;
      return segment;
    }
    let out = "";
    for (let i = 0; i < segment.value.length; i += 1) {
      const ch = segment.value[i]!;
      if (capitalizeNext && /\p{L}/u.test(ch)) {
        out += ch.toUpperCase();
        capitalizeNext = false;
      } else {
        out += ch;
        if (ch === "." || ch === "!" || ch === "?" || ch === "\n") {
          capitalizeNext = true;
        }
      }
    }
    return { protected: false, value: out };
  });
}

function formatNormalizedSegments(input: string, preserveCasing: boolean): TextSegment[] {
  const normalized = input.replace(/\r\n?/g, "\n").trim();
  if (!normalized) return [];

  const segments = splitProtected(normalized).map((segment) => {
    if (segment.protected) return segment;
    const value = preserveCasing
      ? segment.value.replace(/[ \t]+/g, " ").replace(/[ \t]*\n[ \t]*/g, "\n")
      : cleanProseSpacing(segment.value).replace(/[ \t]*\n[ \t]*/g, "\n").replace(/\n{3,}/g, "\n\n");
    return { protected: false, value };
  });

  // Trim stray horizontal spaces right at the outer edges of the full string.
  const first = segments[0];
  if (first && !first.protected) first.value = first.value.replace(/^[ \t]+/, "");
  const last = segments.at(-1);
  if (last && !last.protected) last.value = last.value.replace(/[ \t]+$/, "");

  return preserveCasing ? segments : capitalizeSentences(segments);
}

/** Formats raw speech-to-text output deterministically according to the selected style. */
export function formatDictation(raw: string, style: DictationStyle): string {
  if (!raw || !raw.trim()) return "";

  if (style === "literal") {
    return formatNormalizedSegments(raw, true)
      .map((s) => s.value)
      .join("")
      .trim();
  }

  let base = formatNormalizedSegments(raw, false)
    .map((s) => s.value)
    .join("")
    .trim();
  if (!base) return "";

  if (style === "email") {
    base = base.replace(GREETING_RE, "$1\n\n").replace(NAME_AFTER_GREETING_RE, "$1 $2\n\n");
    base = base.replace(CLOSING_RE, "$1\n\n$2");
    const emailSegments = capitalizeSentences(splitProtected(base));
    const joined = emailSegments.map((s) => s.value).join("").trim();
    const tail = emailSegments.at(-1);
    const endsWithProtectedLinkOrPath = Boolean(tail?.protected && URL_OR_PATH_END_RE.test(tail.value));
    if (joined && !endsWithProtectedLinkOrPath && !/[.!?:,;]$/.test(joined)) {
      return `${joined}.`;
    }
    return joined;
  }

  return base;
}

export function createDictationController(deps: {
  foregroundHwnd(): Promise<number>;
  dictateInsert(
    text: string,
    paste: boolean,
    expectedHwnd: number | null,
  ): Promise<{ ok: boolean; inserted: boolean; focusedWindow: string | null; reason: string | null }>;
}): {
  begin(): Promise<number | null>;
  finish(raw: string, style: DictationStyle, paste: boolean): Promise<DictationOutcome>;
  insertDraft(text: string, paste: boolean): Promise<DictationOutcome>;
  cancel(): void;
  active(): boolean;
} {
  let isActive = false;
  let expectedHwnd: number | null = null;
  let gen = 0;

  async function runInsert(text: string, paste: boolean, hwnd: number | null, mine: number): Promise<DictationOutcome> {
    if (!text) {
      return { ok: true, inserted: false, text: "", focusedWindow: null, reason: "empty" };
    }
    if (mine !== gen) {
      return { ok: false, inserted: false, text, focusedWindow: null, reason: "cancelled" };
    }
    if (hwnd === null || !Number.isSafeInteger(hwnd) || hwnd <= 0) {
      return { ok: false, inserted: false, text, focusedWindow: null, reason: "no_target" };
    }
    try {
      const current = await deps.foregroundHwnd();
      if (mine !== gen) {
        return { ok: false, inserted: false, text, focusedWindow: null, reason: "cancelled" };
      }
      if (current !== hwnd) {
        return { ok: false, inserted: false, text, focusedWindow: null, reason: "focus_changed" };
      }
    } catch (error) {
      return { ok: false, inserted: false, text, focusedWindow: null, reason: String(error) };
    }
    try {
      const result = await deps.dictateInsert(text, paste, hwnd);
      return {
        ok: result.ok,
        inserted: result.inserted,
        text,
        focusedWindow: result.focusedWindow,
        reason: result.reason,
      };
    } catch (error) {
      return { ok: false, inserted: false, text, focusedWindow: null, reason: String(error) };
    }
  }

  return {
    async begin() {
      const mine = ++gen;
      isActive = true;
      expectedHwnd = null;
      try {
        const hwnd = await deps.foregroundHwnd();
        if (mine !== gen || !isActive) return null;
        expectedHwnd = Number.isFinite(hwnd) && hwnd > 0 ? hwnd : null;
      } catch {
        if (mine !== gen || !isActive) return null;
        expectedHwnd = null;
      }
      return expectedHwnd;
    },
    async finish(raw, style, paste) {
      const mine = ++gen;
      const hwnd = expectedHwnd;
      isActive = false;
      expectedHwnd = null;
      const text = formatDictation(raw, style);
      return runInsert(text, paste, hwnd, mine);
    },
    async insertDraft(text, paste) {
      const mine = ++gen;
      let hwnd = isActive ? expectedHwnd : null;
      isActive = false;
      expectedHwnd = null;
      if (hwnd === null) {
        try {
          const current = await deps.foregroundHwnd();
          if (mine !== gen) {
            return { ok: false, inserted: false, text, focusedWindow: null, reason: "cancelled" };
          }
          hwnd = Number.isSafeInteger(current) && current > 0 ? current : null;
        } catch {
          hwnd = null;
        }
      }
      return runInsert(text, paste, hwnd, mine);
    },
    cancel() {
      gen += 1;
      isActive = false;
      expectedHwnd = null;
    },
    active() {
      return isActive;
    },
  };
}
