import { useEffect, useLayoutEffect, useRef, type RefObject } from "react";

type FocusKey = Pick<KeyboardEvent, "key" | "defaultPrevented" | "metaKey" | "ctrlKey" | "altKey" | "isComposing" | "keyCode">;

export function isComposerTypingKey(event: FocusKey) {
  return !event.defaultPrevented && !event.metaKey && !event.ctrlKey && !event.altKey
    && !event.isComposing && event.keyCode !== 229 && [...event.key].length === 1 && !/[\s\p{Cc}]/u.test(event.key);
}

const reservedTarget = [
  'input, textarea, select, [contenteditable], [role="textbox"]',
  'button, a[href], summary, [role="button"], [role="menuitem"], [role="option"], [role="tab"]',
  '[data-find-bar], .xterm, .browser-split, [popover], dialog, [role="dialog"], [role="alertdialog"], [role="menu"], [role="listbox"]',
].join(", ");

export function useComposerFocus(input: RefObject<HTMLTextAreaElement | null>, enabled: boolean, onTextChange: (text: string) => void) {
  const append = useRef(onTextChange);
  useLayoutEffect(() => { append.current = onTextChange; }, [onTextChange]);
  useEffect(() => {
    const field = input.current;
    if (!enabled || !field) return;
    const doc = field.ownerDocument;
    const onKeyDown = (event: KeyboardEvent) => {
      if (!isComposerTypingKey(event) || field.disabled || field.readOnly || !field.isConnected || field.closest("[inert], [hidden]")) return;
      if (event.composedPath().some(node => node instanceof window.Element && node.matches(reservedTarget))) return;
      if (doc.querySelector('dialog[open], [role="dialog"]:not(dialog):not([hidden]), [popover]:popover-open')) return;
      field.focus();
      if (doc.activeElement !== field) return;
      event.preventDefault();
      field.setSelectionRange(field.value.length, field.value.length);
      append.current(field.value + event.key);
    };
    doc.addEventListener("keydown", onKeyDown);
    return () => doc.removeEventListener("keydown", onKeyDown);
  }, [enabled, input]);
}
