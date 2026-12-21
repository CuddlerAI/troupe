import { useCallback, useEffect, useId, useLayoutEffect, useRef, useState, type CSSProperties } from "react";
import type { ContextUsage, QuotaLimitNotice } from "./generated/contract";
import { formatQuotaReset, formatTokens, readContextUsage, readQuotaLimitNotice } from "./composer-context-usage-data";
import { consumeOverlayEscape } from "./escape-stack";

function usagePlacement(element: HTMLElement): CSSProperties {
  const anchor = element.getBoundingClientRect();
  const stage = element.closest(".stage-pane")?.getBoundingClientRect();
  const bounds = element.closest(".composer-box")?.getBoundingClientRect() ?? stage;
  const leftEdge = Math.max(0, bounds?.left ?? 0) + 4;
  const rightEdge = Math.min(window.innerWidth, bounds?.right ?? window.innerWidth) - 4;
  const width = Math.max(0, Math.min(286, rightEdge - leftEdge));
  const left = Math.max(leftEdge, Math.min(anchor.right, rightEdge) - width);
  const topEdge = Math.max(0, stage?.top ?? 0) + 4;
  return { width, left: left - anchor.left, maxHeight: Math.max(0, anchor.top - 8 - topEdge) };
}

export function useContextUsage(sessionId: string, usage: ContextUsage | null | undefined, {
  onCompact, closeHigherLayer, blocked = false, dismissInputPanels,
}: { onCompact?(): Promise<unknown>; closeHigherLayer?(): boolean; blocked?: boolean; dismissInputPanels?(): void } = {}) {
  const sample = readContextUsage(usage);
  const higherLayer = useRef(closeHigherLayer);
  higherLayer.current = closeHigherLayer;
  const wrapper = useRef<HTMLDivElement>(null);
  const trigger = useRef<HTMLButtonElement>(null);
  const attempt = useRef<symbol | null>(null);
  const [display, setDisplay] = useState<"closed" | "preview" | "pinned">("closed");
  const [pending, setPending] = useState(false);
  const [error, setError] = useState("");
  const [placement, setPlacement] = useState<CSSProperties>();
  const detailId = useId();
  const available = !!sample;
  const open = available && !blocked && display !== "closed";
  useLayoutEffect(() => {
    setDisplay("closed");
    setPending(false);
    setError("");
    return () => { attempt.current = null; };
  }, [sessionId]);
  useLayoutEffect(() => { if (!available || blocked) setDisplay("closed"); }, [available, blocked]);
  const dismiss = useCallback(() => {
    if (!open) return false;
    if (wrapper.current?.contains(document.activeElement)) trigger.current?.focus();
    setDisplay("closed");
    return true;
  }, [open]);
  useLayoutEffect(() => {
    const element = wrapper.current;
    if (!open || !element) return;
    const update = () => setPlacement(usagePlacement(element));
    const onScroll = (event: Event) => {
      if (event.target instanceof window.Element && event.target.closest(".context-usage-details")) return;
      update();
    };
    const observer = window.ResizeObserver ? new window.ResizeObserver(update) : null;
    observer?.observe(element);
    const box = element.closest(".composer-box");
    if (box) observer?.observe(box);
    update();
    window.addEventListener("resize", update);
    window.addEventListener("scroll", onScroll, true);
    return () => {
      observer?.disconnect();
      window.removeEventListener("resize", update);
      window.removeEventListener("scroll", onScroll, true);
    };
  }, [open]);
  useEffect(() => {
    if (!open) return;
    const outside = (event: Event) => {
      if (event.target instanceof window.Node && !wrapper.current?.contains(event.target)) setDisplay("closed");
    };
    const focusOutside = (event: FocusEvent) => {
      if (event.target instanceof window.Element && event.target.matches("[data-manager-input]")
        && wrapper.current?.closest(".composer-shell")?.contains(event.target)) return;
      outside(event);
    };
    const mouseMove = (event: MouseEvent) => {
      const element = wrapper.current;
      if (display !== "preview" || !element || element.contains(document.activeElement)) return;
      if (event.target instanceof window.Node && element.contains(event.target)) return;
      const panel = element.querySelector('[role="dialog"]')?.getBoundingClientRect();
      const anchor = element.getBoundingClientRect();
      if (panel && event.clientY >= panel.bottom && event.clientY <= anchor.bottom &&
        event.clientX >= Math.min(panel.left, anchor.left) && event.clientX <= Math.max(panel.right, anchor.right)) return;
      setDisplay("closed");
    };
    const escape = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || event.defaultPrevented || event.isComposing || event.keyCode === 229) return;
      if (event.target instanceof window.Element && event.target.closest("[data-manager-input], .xterm")) return;
      if (event.repeat) {
        event.preventDefault();
        event.stopPropagation();
        return;
      }
      if (!consumeOverlayEscape() && !higherLayer.current?.()) dismiss();
      event.preventDefault();
      event.stopPropagation();
    };
    document.addEventListener("pointerdown", outside);
    document.addEventListener("mousemove", mouseMove);
    document.addEventListener("focusin", focusOutside);
    document.addEventListener("keydown", escape);
    return () => {
      document.removeEventListener("pointerdown", outside);
      document.removeEventListener("mousemove", mouseMove);
      document.removeEventListener("focusin", focusOutside);
      document.removeEventListener("keydown", escape);
    };
  }, [open, display, dismiss]);
  async function compact() {
    if (attempt.current || !onCompact) return;
    const token = Symbol();
    attempt.current = token;
    setPending(true);
    setError("");
    dismiss();
    try {
      await onCompact();
    } catch {
      if (attempt.current === token) setError("Could not compact context. Try again.");
    } finally {
      if (attempt.current === token) {
        attempt.current = null;
        setPending(false);
      }
    }
  }
  let indicator = null;
  if (sample) {
    const { used, percent, windowSize, breakdown } = sample;
    const tone = percent === undefined || percent < 75 ? "normal" : percent < 90 ? "warning" : "critical";
    const percentage = percent === undefined ? undefined : percent + "%";
    const usedText = formatTokens(used);
    const preview = () => {
      if (!blocked) setDisplay(current => current === "closed" ? "preview" : current);
    };
    indicator = <div className="composer-context-usage" ref={wrapper} onMouseEnter={preview}>
      <button type="button" ref={trigger} aria-label="Context usage" aria-haspopup="dialog" aria-expanded={open}
        aria-controls={open ? detailId : undefined} aria-describedby={detailId + "-amount"} data-tone={tone} onFocus={preview}
        onPointerDown={event => { if (event.button === 0) dismissInputPanels?.(); }}
        onClick={() => { if (!blocked) setDisplay(current => current === "pinned" ? "closed" : "pinned"); }}
        onKeyDown={event => {
          if ((event.key !== "Enter" && event.key !== " ") || event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229) return;
          event.preventDefault();
          if (!event.repeat && !blocked) setDisplay(open ? "closed" : "pinned");
        }}>
        <svg width="16" height="16" viewBox="0 0 16 16" aria-hidden="true">
          <circle cx="8" cy="8" r="6" className="usage-track" />
          {percent !== undefined && <circle cx="8" cy="8" r="6" pathLength="100" strokeDasharray={percent + " 100"} transform="rotate(-90 8 8)" />}
        </svg>
        <span id={detailId + "-amount"}>{percentage ?? usedText + " used"}</span>
      </button>
      {open && <section role="dialog" aria-label="Context usage details" id={detailId} className="context-usage-details" style={placement}>
        <header><strong>Context usage</strong>
          <p>{usedText}{windowSize ? " / " + formatTokens(windowSize) : " tokens"}{percentage && " · " + percentage}</p>
        </header>
        <dl>{breakdown.map(([label, tokens]) => tokens !== undefined && <div key={label}><dt>{label}</dt><dd>{formatTokens(tokens)}</dd></div>)}</dl>
        <button type="button" className="btn btn-secondary btn-sm" disabled={!onCompact || pending} onClick={() => void compact()}>Compact context</button>
      </section>}
    </div>;
  }
  return { indicator, open, dismiss, error, clearError: () => setError("") };
}

export function UsageLimitCard({ notice, onSwitchModel, onOpenTerminal }: {
  notice: QuotaLimitNotice | null | undefined; onSwitchModel?: () => void; onOpenTerminal?: () => void;
}) {
  const data = readQuotaLimitNotice(notice);
  if (!data) return null;
  const { summary, windowLabel, reset } = data;
  return <section aria-label="Usage limit" className="composer-quota-limit">
    <div className="usage-limit-copy"><div className="usage-limit-heading">
      <strong>Usage limit</strong>{windowLabel && <small title={windowLabel}>{windowLabel}</small>}
    </div>
      <p title={summary}>{summary}</p>
      {reset && <time dateTime={reset.toISOString()}>Resets {formatQuotaReset(reset)}</time>}
    </div>
    <div className="usage-limit-actions">
      {onSwitchModel && <button type="button" onClick={onSwitchModel}>Switch model</button>}
      {onOpenTerminal && <button type="button" onClick={onOpenTerminal}>Open terminal</button>}
    </div>
  </section>;
}
