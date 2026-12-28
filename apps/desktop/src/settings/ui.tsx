import { useId, type ReactNode } from "react";

const PATHS = {
  key: "M12 12a3.5 3.5 0 1 1-7 0 3.5 3.5 0 0 1 7 0ZM12 12h7.5v3.2M16 12v2.6",
  mic: "M12 4a2.2 2.2 0 0 0-2.2 2.2v5a2.2 2.2 0 0 0 4.4 0v-5A2.2 2.2 0 0 0 12 4ZM6.8 11a5.2 5.2 0 0 0 10.4 0M12 16.2V20",
  pointer: "M6.5 5.2 18 11l-5 1.7-2 5L6.5 5.2Z",
  display: "M4.5 6h15v10h-15zM9 19h6M12 16v3",
  info: "M12 4.5a7.5 7.5 0 1 0 0 15 7.5 7.5 0 0 0 0-15ZM12 11v5M12 8.2h.01",
  check: "m6.5 12.5 3.6 3.6 7.4-8",
  alert: "M12 5 4.5 18.5h15L12 5ZM12 10.5v3.6M12 16.4h.01",
  external: "M13 5.5h5.5V11M18.2 5.8 11 13M9.5 6.5h-4v12h12v-4",
  chevron: "m9 6 6 6-6 6",
  book: "M4.5 5.5A2.5 2.5 0 0 1 7 3h12.5v16H7a2.5 2.5 0 0 0-2.5 2V5.5ZM4.5 5.5H17M8 7.5h7M8 11h7",
  report: "M6 3.5h8l4 4V20H6zM14 3.5V8h4M9 12h6M9 15h6",
} as const;
export type IconName = keyof typeof PATHS;

export function Icon({ name, size = 20 }: { name: IconName; size?: number }) {
  return (
    <svg className="icon" width={size} height={size} viewBox="0 0 24 24" aria-hidden="true">
      <path d={PATHS[name]} />
    </svg>
  );
}

export type Tone = "ok" | "bad" | "warn" | "busy" | "idle";

export function Status({ tone, children, live }: { tone: Tone; children: ReactNode; live?: boolean }) {
  return (
    <span className={`status ${tone}`} role={live ? "status" : undefined}>
      <span className="status-mark" aria-hidden="true">
        {tone === "ok" ? <Icon name="check" size={16} /> : tone === "bad" || tone === "warn" ? <Icon name="alert" size={16} /> : <i />}
      </span>
      <span>{children}</span>
    </span>
  );
}

/** One setting: name and explanation on the left, control on the right (or below when wide). */
export function Row({ label, hint, htmlFor, wide, children }: {
  label: string;
  hint?: ReactNode;
  htmlFor?: string;
  wide?: boolean;
  children: ReactNode;
}) {
  return (
    <div className={wide ? "row wide" : "row"}>
      <div className="row-text">
        {htmlFor ? <label className="row-label" htmlFor={htmlFor}>{label}</label> : <span className="row-label">{label}</span>}
        {hint && <p className="hint">{hint}</p>}
      </div>
      <div className="row-control">{children}</div>
    </div>
  );
}

export function Toggle({ label, hint, checked, onChange }: {
  label: string;
  hint?: ReactNode;
  checked: boolean;
  onChange: (on: boolean) => void;
}) {
  const id = useId();
  return (
    <Row label={label} hint={hint} htmlFor={id}>
      <input id={id} className="switch" type="checkbox" role="switch" checked={checked} onChange={(e) => onChange(e.target.checked)} />
    </Row>
  );
}

interface Option<T extends string> {
  value: T;
  label: string;
}

export function Segmented<T extends string>({ label, value, options, onChange }: {
  label: string;
  value: T;
  options: Option<T>[];
  onChange: (value: T) => void;
}) {
  const name = useId();
  return (
    <div className="segmented" role="radiogroup" aria-label={label}>
      {options.map((option) => (
        <label key={option.value}>
          <input type="radio" name={name} checked={option.value === value} onChange={() => onChange(option.value)} />
          <span>{option.label}</span>
        </label>
      ))}
    </div>
  );
}

export function Select<T extends string>({ id, label, value, options, onChange }: {
  id?: string;
  label?: string;
  value: T;
  options: Option<T>[];
  onChange: (value: T) => void;
}) {
  return (
    <select id={id} aria-label={label} value={value} onChange={(e) => onChange(e.target.value as T)}>
      {options.map((option) => (
        <option key={option.value} value={option.value}>{option.label}</option>
      ))}
    </select>
  );
}

/** Radio list where every choice explains itself. */
export function Choices<T extends string>({ label, value, options, onChange }: {
  label: string;
  value: T;
  options: (Option<T> & { note?: ReactNode; tag?: string })[];
  onChange: (value: T) => void;
}) {
  const name = useId();
  return (
    <div className="choices" role="radiogroup" aria-label={label}>
      {options.map((option) => (
        <label key={option.value} className="choice">
          <input type="radio" name={name} checked={option.value === value} onChange={() => onChange(option.value)} />
          <span className="choice-text">
            <span className="choice-head">
              <span className="choice-label">{option.label}</span>
              {option.tag && <span className="tag">{option.tag}</span>}
            </span>
            {option.note && <span className="hint">{option.note}</span>}
          </span>
        </label>
      ))}
    </div>
  );
}

const KEY_NAMES: Record<string, string> = {
  Space: "Espaço", Super: "Win", Up: "↑", Down: "↓", Left: "←", Right: "→",
  ArrowUp: "↑", ArrowDown: "↓", ArrowLeft: "←", ArrowRight: "→",
  Delete: "Del", PageUp: "Page Up", PageDown: "Page Down",
};

export const keyLabel = (key: string) => KEY_NAMES[key] ?? key;

export function Keys({ combo, large }: { combo: string; large?: boolean }) {
  return (
    <span className={large ? "keys large" : "keys"}>
      {combo.split("+").map((key, i) => (
        <kbd key={i}>{keyLabel(key)}</kbd>
      ))}
    </span>
  );
}
