import { useEffect, useRef } from "react";

type EscapeEntry = { handle(): boolean };

const stack: EscapeEntry[] = [];
let attached = false;

function dispatch(event: KeyboardEvent) {
  if (event.key !== "Escape" || event.defaultPrevented || event.isComposing || event.keyCode === 229) return;
  const target = event.target as HTMLElement | null;
  if (target?.closest?.(".xterm")) return;
  if (event.repeat || consumeOverlayEscape()) {
    event.preventDefault();
    event.stopPropagation();
  }
}

export function consumeOverlayEscape() {
  for (let i = stack.length - 1; i >= 0; i -= 1) {
    if (stack[i].handle()) return true;
  }
  return false;
}

function syncListener() {
  if (typeof document === "undefined") return;
  if (stack.length > 0 && !attached) {
    document.addEventListener("keydown", dispatch);
    attached = true;
  } else if (stack.length === 0 && attached) {
    document.removeEventListener("keydown", dispatch);
    attached = false;
  }
}

export function useEscapeHandler(active: boolean, onEscape: () => boolean | void) {
  const fn = useRef(onEscape);
  fn.current = onEscape;
  useEffect(() => {
    if (!active) return;
    const entry: EscapeEntry = {
      handle() {
        const result = fn.current();
        return result !== false;
      },
    };
    stack.push(entry);
    syncListener();
    return () => {
      const idx = stack.indexOf(entry);
      if (idx >= 0) stack.splice(idx, 1);
      syncListener();
    };
  }, [active]);
}
