/**
 * In-popup alerts (upstream `.alert`): a scrim over the popup and a small card with a title, a
 * message and its actions. Escape and the scrim cancel; Cancel starts focused so Enter never
 * confirms a destructive action by accident.
 */
import { useLayoutEffect, useRef, useSyncExternalStore, type ReactNode } from "react";
import { closeMenu } from "./menu";
import { hideTooltip } from "./tooltip";

export interface DialogAction {
  label: string;
  role?: "cancel" | "destructive" | "default";
  onSelect?: () => void;
}

export interface DialogRequest {
  title: string;
  message?: ReactNode;
  actions: DialogAction[];
}

let request: DialogRequest | null = null;
let holds = 0;
const listeners = new Set<() => void>();

function emit(): void {
  for (const listener of listeners) listener();
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

function snapshot(): DialogRequest | null {
  return request;
}

export function openDialog(next: DialogRequest): void {
  hideTooltip();
  closeMenu();
  const previous = request;
  request = next;
  previous?.actions.find((action) => action.role === "cancel")?.onSelect?.();
  emit();
}

export function closeDialog(): void {
  if (!request) return;
  choose(request.actions.find((action) => action.role === "cancel"));
}

function choose(action: DialogAction | undefined): void {
  request = null;
  emit();
  action?.onSelect?.();
}

export function isDialogOpen(): boolean {
  return request !== null || holds > 0;
}

/** Another layer's dialog (the update dialog) is showing: `isDialogOpen` stays true until released. */
export function holdDialog(): () => void {
  holds += 1;
  let released = false;
  return () => {
    if (released) return;
    released = true;
    holds -= 1;
  };
}

/** Whether a dialog opened with `openDialog` is showing. */
export function useDialogRequest(): boolean {
  return useSyncExternalStore(subscribe, () => request !== null, () => request !== null);
}

/**
 * Ask to confirm an action; resolves `true` only when the user confirms. The confirm button is
 * destructive by default; `tone: "default"` suits an action the user can take back.
 */
export function confirmAction(options: {
  title: string;
  message: string;
  confirmLabel: string;
  cancelLabel: string;
  tone?: "destructive" | "default";
}): Promise<boolean> {
  return new Promise((resolve) => {
    openDialog({
      title: options.title,
      message: options.message,
      actions: [
        { label: options.cancelLabel, role: "cancel", onSelect: () => resolve(false) },
        { label: options.confirmLabel, role: options.tone ?? "destructive", onSelect: () => resolve(true) },
      ],
    });
  });
}

export function DialogLayer() {
  const req = useSyncExternalStore(subscribe, snapshot, snapshot);
  if (!req) return null;
  return <DialogCard request={req} />;
}

export function useDialogFocus(onCancel: () => void, identity: unknown) {
  const card = useRef<HTMLDivElement>(null);
  const preferred = useRef<HTMLButtonElement>(null);
  const cancel = useRef(onCancel);
  useLayoutEffect(() => { cancel.current = onCancel; });
  useLayoutEffect(() => {
    const opener = document.activeElement;
    return () => {
      if (opener instanceof HTMLElement && opener.isConnected) opener.focus({ preventScroll: true });
    };
  }, []);
  useLayoutEffect(() => {
    const targets = () => Array.from(card.current?.querySelectorAll<HTMLElement>(
      'button:not(:disabled),a[href],input:not(:disabled),textarea:not(:disabled),select:not(:disabled),[tabindex="0"]',
    ) ?? []);
    (preferred.current ?? targets()[0] ?? card.current)?.focus();
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.preventDefault();
        event.stopImmediatePropagation();
        cancel.current();
      } else if (event.key === "Tab") {
        const elements = targets();
        const index = elements.findIndex((element) => element === document.activeElement);
        if (index < 0 || (event.shiftKey ? index === 0 : index === elements.length - 1)) {
          event.preventDefault();
          (event.shiftKey ? elements.at(-1) : elements[0])?.focus();
        }
      }
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [identity]);
  return { card, preferred };
}

function DialogCard({ request: req }: { request: DialogRequest }) {
  const cancel = req.actions.find((action) => action.role === "cancel");
  const { card, preferred } = useDialogFocus(closeDialog, req);

  return (
    <div className="uc-dialog-scrim" onPointerDown={(event) => event.target === event.currentTarget && choose(cancel)}>
      <div ref={card} tabIndex={-1} className="uc-dialog" role="alertdialog" aria-modal="true" aria-labelledby="uc-dialog-title">
        <h2 id="uc-dialog-title" className="uc-dialog-title">
          {req.title}
        </h2>
        {req.message ? <div className="uc-dialog-message">{req.message}</div> : null}
        <div className={`uc-dialog-actions${req.actions.length > 2 ? " is-stacked" : ""}`}>
          {req.actions.map((action) => (
            <button
              key={action.label}
              ref={action.role === "cancel" ? preferred : undefined}
              type="button"
              className={`uc-button ${action.role === "destructive" ? "is-destructive" : action.role === "default" ? "is-prominent" : "is-bordered"}`}
              onClick={() => choose(action)}
            >
              {action.label}
            </button>
          ))}
        </div>
      </div>
    </div>
  );
}
