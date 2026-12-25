import { useCallback, useRef, type ReactNode, type RefObject } from "react";
import { useEscapeHandler } from "./escape-stack";
import { useOverlayPresence } from "./overlay-guard";

export function AnchoredPopover({
  anchorRef,
  fallbackAnchorRef,
  exemptRefs,
  align,
  preferredWidth,
  preferredHeight,
  className,
  label,
  canDismiss = true,
  focusOnOpen = false,
  onDismiss,
  onEscape,
  children,
}: {
  anchorRef: RefObject<HTMLElement | null>;
  fallbackAnchorRef?: RefObject<HTMLElement | null>;
  exemptRefs?: readonly RefObject<HTMLElement | null>[];
  align: "left" | "right";
  preferredWidth: number;
  preferredHeight: number;
  className: string;
  label: string;
  canDismiss?: boolean;
  focusOnOpen?: boolean;
  onDismiss(): void;
  onEscape?(): void;
  children: ReactNode;
}) {
  const dismissRef = useRef(onDismiss);
  dismissRef.current = onDismiss;
  const canDismissRef = useRef(canDismiss);
  canDismissRef.current = canDismiss;
  const fallbackRef = useRef(fallbackAnchorRef);
  fallbackRef.current = fallbackAnchorRef;
  const exemptRef = useRef(exemptRefs);
  exemptRef.current = exemptRefs;

  useEscapeHandler(true, () => {
    if (canDismissRef.current) (onEscape ?? dismissRef.current)();
  });
  useOverlayPresence(true);

  const bindPopover = useCallback((node: HTMLDivElement | null) => {
    if (!node) return;
    const place = () => {
      const primary = anchorRef.current;
      const fallback = fallbackRef.current?.current ?? null;
      const anchor = primary?.isConnected ? primary : (fallback?.isConnected ? fallback : null);
      const pad = 12;
      const minTop = 44;
      const width = node.offsetWidth || preferredWidth;
      if (anchor) {
        const rect = anchor.getBoundingClientRect();
        const desiredLeft = align === "right" ? rect.right - width : rect.left;
        const left = Math.max(pad, Math.min(desiredLeft, window.innerWidth - width - pad));
        const bottom = window.innerHeight - pad;
        const above = rect.top - 6 - minTop;
        const below = bottom - rect.bottom - 6;
        const up = above > below && below < 270;
        const minHeight = anchor.closest("dialog") ? Math.min(preferredHeight, 388) : 120;
        const available = Math.min(bottom - minTop, Math.max(minHeight, up ? above : below));
        node.style.maxHeight = `${available}px`;
        const height = node.offsetHeight || preferredHeight;
        const desiredTop = up ? rect.top - 6 - height : rect.bottom + 6;
        const top = Math.max(minTop, Math.min(desiredTop, bottom - height));
        node.style.left = `${left}px`;
        node.style.top = `${top}px`;
      } else {
        node.style.left = `${pad}px`;
        node.style.top = `${minTop}px`;
        node.style.maxHeight = `${Math.max(120, window.innerHeight - minTop - pad)}px`;
      }
    };
    place();
    const resize = new window.ResizeObserver(place);
    resize.observe(node);
    if (focusOnOpen) node.focus({ preventScroll: true });
    const onOutside = (event: PointerEvent) => {
      if (!canDismissRef.current) return;
      const target = event.target;
      if (!(target instanceof window.Node)) return;
      if (node.contains(target) || anchorRef.current?.contains(target)) return;
      if (exemptRef.current?.some(ref => ref.current?.contains(target))) return;
      const element = target instanceof window.Element ? target : target.parentElement;
      const modal = element?.closest("dialog[open]");
      if (modal && !modal.contains(node)) return;
      dismissRef.current();
    };
    document.addEventListener("pointerdown", onOutside, true);
    window.addEventListener("resize", place);
    window.addEventListener("scroll", place, true);
    return () => {
      resize.disconnect();
      document.removeEventListener("pointerdown", onOutside, true);
      window.removeEventListener("resize", place);
      window.removeEventListener("scroll", place, true);
    };
  }, [align, anchorRef, focusOnOpen, preferredHeight, preferredWidth]);

  return <div ref={bindPopover} className={`home-popover ${className}`} role="dialog" aria-label={label} tabIndex={-1}>
    {children}
  </div>;
}
