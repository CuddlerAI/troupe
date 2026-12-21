import { useLayoutEffect, useRef, useState, type ReactNode, type RefObject } from "react";
import { createPortal } from "react-dom";
import { useOverlayPresence } from "./overlay-guard";

export function ComposerPanel({ label, id, activeId, input, children }: { label: string; id: string; activeId?: string; input: RefObject<HTMLTextAreaElement | null>; children: ReactNode }) {
  const [placement, setPlacement] = useState<"inline" | { left: number; width: number; bottom: number; maxHeight: number }>();
  const panel = useRef<HTMLDivElement>(null);
  useOverlayPresence(true);
  useLayoutEffect(() => {
    const box = input.current?.closest(".composer-box");
    if (!box) return;
    const shell = box.closest(".composer-shell");
    const position = (event?: Event) => {
      if (event?.target instanceof window.Node && panel.current?.contains(event.target)) return;
      if (shell?.querySelector(".composer-quota-limit, .composer-quote-bar")) {
        setPlacement("inline");
        return;
      }
      const rect = box.getBoundingClientRect();
      const left = Math.max(0, rect.left);
      const queue = shell?.querySelector(".composer-queue");
      const top = Math.min(queue?.getBoundingClientRect().top ?? rect.top, window.innerHeight);
      setPlacement({ left, width: Math.max(0, Math.min(rect.right, window.innerWidth) - left),
        bottom: window.innerHeight - top + 6, maxHeight: Math.max(0, Math.min(280, window.innerHeight * .4, top - 12)) });
    };
    position();
    const observer = window.ResizeObserver ? new window.ResizeObserver(() => position()) : null;
    observer?.observe(box);
    if (shell) observer?.observe(shell);
    window.addEventListener("resize", position);
    window.addEventListener("scroll", position, true);
    return () => {
      observer?.disconnect();
      window.removeEventListener("resize", position);
      window.removeEventListener("scroll", position, true);
    };
  }, [input]);
  const inline = placement === "inline";
  const scrollHeight = inline ? placement : placement?.maxHeight;
  useLayoutEffect(() => {
    if (activeId) document.getElementById(activeId)?.scrollIntoView({ block: "nearest" });
  }, [activeId, scrollHeight]);
  const menu = <div ref={panel} id={id} role="listbox" aria-label={label} className="composer-suggestions"
    onMouseDown={event => event.preventDefault()} style={inline ? undefined : (placement ?? { visibility: "hidden" })}>{children}</div>;
  return inline ? menu : createPortal(menu, document.body);
}
