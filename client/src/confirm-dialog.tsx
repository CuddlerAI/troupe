import { useCallback, useId, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { ModalDialog } from "./modal-dialog";

interface ConfirmOptions {
  title: string;
  message: string;
  confirmLabel: string;
  danger?: boolean;
}

type Action = () => void | Promise<unknown>;
export type ConfirmAction = (options: ConfirmOptions, action: Action) => void;

function ConfirmDialog({ options, action, close }: { options: ConfirmOptions; action: Action; close(): void }) {
  const pending = useRef(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const descriptionId = useId();
  function dismiss() {
    if (!pending.current) close();
  }

  async function submit(button: HTMLButtonElement) {
    if (pending.current) return;
    pending.current = true;
    button.closest("dialog")?.focus();
    setBusy(true);
    setError("");
    try {
      await action();
      close();
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause));
      setBusy(false);
      pending.current = false;
    }
  }

  return createPortal(<ModalDialog className="sm confirm-dialog" tabIndex={-1} initialFocus=".modal-foot button"
    aria-label={options.title} aria-describedby={descriptionId} onDismiss={dismiss}>
    <div className="modal-head"><strong>{options.title}</strong></div>
    <div className="modal-body">
      <p id={descriptionId}>{options.message}</p>
      {error && <p role="alert">{error}</p>}
    </div>
    <div className="modal-foot">
      <button type="button" className="btn" disabled={busy} onClick={dismiss}>Cancel</button>
      <button type="button" className={options.danger ? "btn btn-danger" : "btn btn-primary"} disabled={busy}
        onClick={event => void submit(event.currentTarget)}>{options.confirmLabel}</button>
    </div>
  </ModalDialog>, document.body);
}

export function useConfirmDialog() {
  const nextId = useRef(0);
  const [request, setRequest] = useState<{ id: number; options: ConfirmOptions; action: Action } | null>(null);
  const clear = useCallback(() => setRequest(current => current === request ? null : current), [request]);
  const confirm: ConfirmAction = (options, action) => setRequest({ id: ++nextId.current, options, action });
  const dialog = request && <ConfirmDialog key={request.id} options={request.options} action={request.action} close={clear} />;
  return { confirm, dialog, clear };
}
