export interface ToastItem {
  id: string;
  tone: "info" | "ok" | "warn" | "error";
  message: string;
  action?: { label: string; onClick: () => void };
}

export interface ToastStackProps {
  items: readonly ToastItem[];
  onDismiss: (id: string) => void;
}

function ToastGlyph({ tone }: { tone: ToastItem["tone"] }) {
  switch (tone) {
    case "ok":
      return (
        <svg width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
          <circle cx="8" cy="8" r="6" />
          <path d="m5.5 8.1 1.7 1.7 3.3-3.6" />
        </svg>
      );
    case "warn":
      return (
        <svg width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
          <path d="M8 2.25 14 13H2z" />
          <path d="M8 6.4v3M8 11.2h.01" />
        </svg>
      );
    case "error":
      return (
        <svg width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
          <circle cx="8" cy="8" r="6" />
          <path d="M8 5.2v3.3M8 10.9h.01" />
        </svg>
      );
    case "info":
      return (
        <svg width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
          <circle cx="8" cy="8" r="6" />
          <path d="M8 7.2v3.6M8 5h.01" />
        </svg>
      );
  }
}

export function ToastStack({ items, onDismiss }: ToastStackProps) {
  return (
    <div
      className="lf-toast-stack"
      role="region"
      aria-label="Notificações"
      aria-live="polite"
      aria-relevant="additions text"
    >
      {items.map((item) => (
        <div
          key={item.id}
          className={`lf-toast lf-toast--${item.tone}`}
          role={item.tone === "error" ? "alert" : "status"}
        >
          <span className="lf-toast-glyph">
            <ToastGlyph tone={item.tone} />
          </span>
          <span className="lf-toast-message">{item.message}</span>
          {item.action ? (
            <button type="button" className="lf-toast-action" onClick={item.action.onClick}>
              {item.action.label}
            </button>
          ) : null}
          <button
            type="button"
            className="lf-toast-dismiss"
            aria-label="Dispensar notificação"
            onClick={() => onDismiss(item.id)}
          >
            <svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" aria-hidden="true">
              <path d="M4 4l8 8M12 4l-8 8" />
            </svg>
          </button>
        </div>
      ))}
    </div>
  );
}
