import { useEffect, useId, useRef, type ReactNode } from "react";

export interface DialogProps {
  open: boolean;
  onClose: () => void;
  title: string;
  subtitle?: string;
  width?: "sm" | "md" | "lg";
  children: ReactNode;
  footer?: ReactNode;
  className?: string;
}

const CLOSED_BY_ATTR = { closedby: "any" } as Record<string, string>;

function isOutsideDialog(event: PointerEvent, dialog: HTMLDialogElement): boolean {
  const rect = dialog.getBoundingClientRect();
  return (
    event.clientX < rect.left ||
    event.clientX > rect.right ||
    event.clientY < rect.top ||
    event.clientY > rect.bottom
  );
}

/** Native modal <dialog> wrapper with top-layer focus/Esc handling and backdrop dismissal. */
export function Dialog({
  open,
  onClose,
  title,
  subtitle,
  width = "md",
  children,
  footer,
  className,
}: DialogProps) {
  const dialogRef = useRef<HTMLDialogElement>(null);
  const onCloseRef = useRef(onClose);
  const closingFromPropRef = useRef(false);
  const titleId = useId();

  useEffect(() => {
    onCloseRef.current = onClose;
  }, [onClose]);

  useEffect(() => {
    const dialog = dialogRef.current;
    if (!dialog) return;

    const handleClose = () => {
      dialog.returnValue = "";
      if (closingFromPropRef.current) {
        closingFromPropRef.current = false;
        return;
      }
      onCloseRef.current();
    };

    dialog.addEventListener("close", handleClose);

    if (typeof HTMLDialogElement !== "undefined" && "closedBy" in HTMLDialogElement.prototype) {
      return () => {
        dialog.removeEventListener("close", handleClose);
      };
    }

    let pressedOutside = false;
    const handlePointerDown = (event: PointerEvent) => {
      pressedOutside = event.button === 0 && dialog.open && isOutsideDialog(event, dialog);
    };
    const handlePointerUp = (event: PointerEvent) => {
      if (pressedOutside && dialog.open && isOutsideDialog(event, dialog)) {
        dialog.close();
      }
      pressedOutside = false;
    };

    dialog.addEventListener("pointerdown", handlePointerDown);
    dialog.addEventListener("pointerup", handlePointerUp);
    return () => {
      dialog.removeEventListener("close", handleClose);
      dialog.removeEventListener("pointerdown", handlePointerDown);
      dialog.removeEventListener("pointerup", handlePointerUp);
    };
  }, []);

  useEffect(() => {
    const dialog = dialogRef.current;
    if (!dialog) return;
    if (open) {
      closingFromPropRef.current = false;
      if (!dialog.open) dialog.showModal();
    } else if (dialog.open) {
      closingFromPropRef.current = true;
      dialog.close();
    }
  }, [open]);

  const classes = ["lf-dialog", `lf-dialog--${width}`, className].filter(Boolean).join(" ");

  return (
    <dialog
      ref={dialogRef}
      className={classes}
      aria-labelledby={titleId}
      {...CLOSED_BY_ATTR}
    >
      <div className="lf-dialog-head">
        <div className="lf-dialog-titles">
          <h1 id={titleId} className="lf-dialog-title">
            {title}
          </h1>
          {subtitle ? <p className="lf-dialog-subtitle">{subtitle}</p> : null}
        </div>
        <button
          type="button"
          className="lf-dialog-close"
          aria-label="Fechar"
          onClick={() => dialogRef.current?.close()}
        >
          <svg
            width="16"
            height="16"
            viewBox="0 0 16 16"
            fill="none"
            stroke="currentColor"
            strokeWidth="1.6"
            strokeLinecap="round"
            aria-hidden="true"
          >
            <path d="M4 4l8 8M12 4l-8 8" />
          </svg>
        </button>
      </div>
      <div className="lf-dialog-body">{children}</div>
      {footer ? <div className="lf-dialog-footer">{footer}</div> : null}
    </dialog>
  );
}
