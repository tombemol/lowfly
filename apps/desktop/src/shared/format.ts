const PT_BR_DATE_TIME = new Intl.DateTimeFormat("pt-BR", {
  day: "2-digit",
  month: "2-digit",
  year: "numeric",
  hour: "2-digit",
  minute: "2-digit",
});

export function formatUsd(usd: number | null): string {
  if (usd === null || !Number.isFinite(usd)) return "—";
  if (usd === 0) return "US$ 0,00";
  if (usd > 0 && usd < 0.01) return "< US$ 0,01";
  const sign = usd < 0 ? "-" : "";
  return `${sign}US$ ${Math.abs(usd).toFixed(2).replace(".", ",")}`;
}

export function formatMs(ms: number | null | undefined): string {
  if (ms === null || ms === undefined || !Number.isFinite(ms)) return "—";
  const clamped = Math.max(0, ms);
  if (clamped >= 1000) {
    const digits = clamped >= 10_000 ? 1 : 2;
    return `${(clamped / 1000).toFixed(digits).replace(".", ",")} s`;
  }
  return `${Math.round(clamped)} ms`;
}

export function formatDateTimePtBr(ts: number): string {
  if (!Number.isFinite(ts)) return "—";
  return PT_BR_DATE_TIME.format(new Date(ts));
}

export function formatDuration(ms: number): string {
  if (!Number.isFinite(ms)) return "—";
  const totalSeconds = Math.max(0, Math.round(ms / 1000));
  if (totalSeconds >= 3600) {
    const hours = Math.floor(totalSeconds / 3600);
    const minutes = Math.floor((totalSeconds % 3600) / 60);
    return `${hours} h ${minutes} min`;
  }
  if (totalSeconds >= 60) {
    return `${Math.floor(totalSeconds / 60)} min ${totalSeconds % 60} s`;
  }
  return `${totalSeconds} s`;
}

export function percentile(values: number[], p: number): number | null {
  const finite = values.filter((value) => Number.isFinite(value));
  if (finite.length === 0) return null;
  finite.sort((a, b) => a - b);
  const clampedP = Math.min(100, Math.max(0, p));
  const pos = (clampedP / 100) * (finite.length - 1);
  const lowerIndex = Math.floor(pos);
  const upperIndex = Math.ceil(pos);
  const lower = finite[lowerIndex];
  const upper = finite[upperIndex];
  if (lower === undefined || upper === undefined) return null;
  return lower + (upper - lower) * (pos - lowerIndex);
}
