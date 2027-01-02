/** A small chronological archive for history removed from the active model context. */
export interface HistoryRecord {
  step: number;
  atMs: number;
  role: "user" | "assistant" | "tools";
  text: string;
  toolNames: string[];
  hadImage: boolean;
}

type ArchiveMessage =
  | { role: "user"; text: string; image: string | null; stale?: boolean }
  | { role: "assistant"; text: string; calls: { name: string }[]; raw?: unknown[]; edited?: boolean }
  | { role: "tools"; results: { name: string; output: Record<string, unknown> }[]; image: string | null; stale?: boolean };

export interface HistoryArchive {
  append(record: HistoryRecord): void;
  appendFromMessages(messages: ArchiveMessage[], nowMs?: number): void;
  recall(query: string, limit?: number): HistoryRecord[];
  all(): HistoryRecord[];
  clear(): void;
}

function cloneRecord(record: HistoryRecord): HistoryRecord {
  return { ...record, toolNames: [...record.toolNames] };
}

function fold(value: string): string {
  return value.normalize("NFKD").replace(/\p{M}/gu, "").toLocaleLowerCase("pt-BR");
}

/**
 * Keeps a bounded in-memory chronological archive. Recall uses only deterministic string
 * matching, so looking up compacted turns never calls a model or consumes prompt tokens.
 */
export function createHistoryArchive(maxEntries = 64): HistoryArchive {
  const capacity = Math.max(0, Math.floor(maxEntries));
  const records: HistoryRecord[] = [];

  const append = (record: HistoryRecord) => {
    if (capacity === 0) return;
    records.push({ ...cloneRecord(record), text: record.text.slice(0, 640) });
    if (records.length > capacity) records.splice(0, records.length - capacity);
  };

  return {
    append,
    appendFromMessages(messages, nowMs = Date.now()) {
      let step = (records.at(-1)?.step ?? 0) + 1;
      for (const message of messages) {
        if (message.role === "user") {
          append({ step: step++, atMs: nowMs, role: "user", text: message.text, toolNames: [], hadImage: message.image !== null || !!message.stale });
        } else if (message.role === "assistant") {
          append({
            step: step++,
            atMs: nowMs,
            role: "assistant",
            text: message.text,
            toolNames: message.calls.map((call) => call.name),
            hadImage: false,
          });
        } else {
          append({
            step: step++,
            atMs: nowMs,
            role: "tools",
            // Keep only status. A tool output can contain clipboard text, fields or images.
            text: message.results.map(({ name, output }) => name + (output.ok === true ? " ✓" : " —")).join("\n"),
            toolNames: message.results.map((result) => result.name),
            hadImage: message.image !== null || !!message.stale,
          });
        }
      }
    },
    recall(query, limit = 6) {
      const take = Math.max(0, Math.floor(limit));
      if (take === 0 || records.length === 0) return [];
      const normalizedQuery = fold(query).trim();
      const queryTokens = [...new Set(normalizedQuery.split(/[^\p{L}\p{N}]+/u).filter(Boolean))];
      if (!normalizedQuery || queryTokens.length === 0) return records.slice(-take).reverse().map(cloneRecord);

      const matches = records.flatMap((record, index) => {
        const haystack = fold([record.text, ...record.toolNames].join(" "));
        let score = haystack.includes(normalizedQuery) ? 4 : 0;
        for (const token of queryTokens) {
          if (haystack.split(/[^\p{L}\p{N}]+/u).includes(token)) score += 2;
          else if (haystack.includes(token)) score += 1;
        }
        if (score === 0) return [];
        // Prefer newer records when relevance is otherwise similar, while retaining score order.
        const recency = 1 + (index + 1) / records.length;
        return [{ record, score: score * recency, index }];
      });
      matches.sort((a, b) => b.score - a.score || b.index - a.index);
      return matches.slice(0, take).map(({ record }) => cloneRecord(record));
    },
    all() {
      return records.map(cloneRecord);
    },
    clear() {
      records.length = 0;
    },
  };
}
