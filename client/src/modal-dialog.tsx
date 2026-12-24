import { useLayoutEffect, useRef, type DialogHTMLAttributes, type MouseEvent } from "react";
import { consumeOverlayEscape, useEscapeHandler } from "./escape-stack";
import { useOverlayPresence } from "./overlay-guard";

const dialogs: HTMLDialogElement[] = [];
const listeners = new Set<() => void>();

export function getTopModalDialog() {
  return dialogs.at(-1) ?? null;
}

export function subscribeModalDialogs(listener: () => void) {
  listeners.add(listener);
  return () => { listeners.delete(listener); };
}

function notifyDialogChange() {
  for (const listener of listeners) listener();
}

function onBackdrop(event: MouseEvent<HTMLDialogElement>) {
  if (event.target !== event.currentTarget) return false;
  const { left, right, top, bottom } = event.currentTarget.getBoundingClientRect();
  return event.clientX < left || event.clientX >= right || event.clientY < top || event.clientY >= bottom;
}

type ModalDialogProps = Pick<DialogHTMLAttributes<HTMLDialogElement>,
  "className" | "children" | "aria-label" | "aria-labelledby" | "aria-describedby" | "onKeyDown" | "tabIndex"> & {
  onDismiss(): void;
  dismissOnBackdrop?: boolean;
  busy?: boolean;
  initialFocus?: string;
  unstyled?: boolean;
};

export function ModalDialog({ onDismiss, dismissOnBackdrop = false, busy = false, initialFocus, unstyled, className = "", ...props }: ModalDialogProps) {
  const ref = useRef<HTMLDialogElement>(null);
  const openingFocus = useRef(initialFocus);
  const pressedBackdrop = useRef(false);
  useOverlayPresence(true);
  useEscapeHandler(true, () => {
    if (busy) return true;
    onDismiss();
  });
  useLayoutEffect(() => {
    const dialog = ref.current!;
    const trigger = document.activeElement;
    dialog.showModal();
    dialogs.push(dialog);
    notifyDialogChange();
    if (openingFocus.current) dialog.querySelector<HTMLElement>(openingFocus.current)?.focus({ preventScroll: true });
    return () => {
      const wasTop = getTopModalDialog() === dialog;
      dialogs.splice(dialogs.indexOf(dialog), 1);
      dialog.close();
      notifyDialogChange();
      if (wasTop && trigger instanceof window.HTMLElement && trigger.isConnected) trigger.focus({ preventScroll: true });
    };
  }, []);

  return <dialog {...props} ref={ref} role="dialog" aria-modal="true" className={unstyled ? className : `modal-card ${className}`.trim()}
    onCancel={event => {
      event.preventDefault();
      event.stopPropagation();
      if (busy) return;
      if (!consumeOverlayEscape()) onDismiss();
    }}
    onPointerDown={event => {
      pressedBackdrop.current = !busy && dismissOnBackdrop && event.button === 0 && !event.defaultPrevented && onBackdrop(event)
        && !event.currentTarget.querySelector('[aria-haspopup][aria-expanded="true"]');
    }}
    onPointerCancel={() => { pressedBackdrop.current = false; }}
    onClick={event => {
      const dismiss = !busy && pressedBackdrop.current && onBackdrop(event);
      pressedBackdrop.current = false;
      if (dismiss) onDismiss();
    }} />;
}
