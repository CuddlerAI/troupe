import { useEffect, useRef, useState } from "react";
import type { WorkspaceStorage } from "./control-storage";
import { useOverlayPresence } from "./overlay-guard";

export const SIDEBAR_DEFAULT_WIDTH = 308;
export const SIDEBAR_MIN_WIDTH = 200;
export const SIDEBAR_MAX_WIDTH = 420;
export const SPLIT_RESIZER_WIDTH = 6;
export const RIGHT_SPLIT_DEFAULT_RATIO = 0.42;
export const RIGHT_SPLIT_MIN_WIDTH = 320;
export const RIGHT_SPLIT_MAX_RATIO = 0.55;
export const RIGHT_SPLIT_MIN_CENTER_WIDTH = 360;
const COMPACT_CENTER_WIDTH = 208;
export const BOARD_STACK_BREAKPOINT = 680;
export const RESIZE_KEY_STEP = 16;
export const RESIZE_KEY_LARGE_STEP = 48;

export const SIDEBAR_WIDTH_KEY = "troupe.layout.sidebarWidth";
export const RIGHT_SPLIT_RATIO_KEY = "troupe.layout.rightSplitRatio";

function readNumber(storage: WorkspaceStorage | undefined, key: string, fallback: number): number {
  try {
    const raw = storage?.getItem(key);
    if (!raw) return fallback;
    const parsed = Number(raw);
    return Number.isFinite(parsed) && parsed > 0 ? parsed : fallback;
  } catch {
    return fallback;
  }
}

export function loadSidebarWidth(storage?: WorkspaceStorage): number {
  return Math.round(Math.min(SIDEBAR_MAX_WIDTH, Math.max(SIDEBAR_MIN_WIDTH, readNumber(storage, SIDEBAR_WIDTH_KEY, SIDEBAR_DEFAULT_WIDTH))));
}

export function loadRightSplitRatio(storage?: WorkspaceStorage): number {
  const ratio = readNumber(storage, RIGHT_SPLIT_RATIO_KEY, RIGHT_SPLIT_DEFAULT_RATIO);
  return ratio < 1 ? ratio : RIGHT_SPLIT_DEFAULT_RATIO;
}

export function saveRightSplitRatio(storage: WorkspaceStorage | undefined, ratio: number) {
  try {
    storage?.setItem(RIGHT_SPLIT_RATIO_KEY, ratio.toFixed(4));
  } catch {
  }
}

export function savePaneWidth(storage: WorkspaceStorage | undefined, key: string, value: number) {
  try {
    storage?.setItem(key, String(Math.round(value)));
  } catch {
  }
}

export function sidebarBounds(windowWidth: number, rightOpen: boolean): { min: number; max: number } {
  const viewportMax = rightOpen
    ? Math.max(SIDEBAR_MIN_WIDTH, windowWidth - RIGHT_SPLIT_MIN_WIDTH - COMPACT_CENTER_WIDTH - 2 * SPLIT_RESIZER_WIDTH)
    : Math.max(SIDEBAR_MIN_WIDTH, windowWidth - 240);
  return {
    min: SIDEBAR_MIN_WIDTH,
    max: Math.max(SIDEBAR_MIN_WIDTH, Math.min(SIDEBAR_MAX_WIDTH, viewportMax)),
  };
}

export function clampSidebarWidth(width: number, windowWidth: number, rightOpen: boolean): number {
  const { min, max } = sidebarBounds(windowWidth, rightOpen);
  return Math.round(Math.min(max, Math.max(min, width)));
}

export function rightSplitStageWidth(windowWidth: number, leftSidebarInset: number): number {
  const leftWidth = leftSidebarInset > 0 ? leftSidebarInset + SPLIT_RESIZER_WIDTH : 0;
  return Math.max(0, windowWidth - leftWidth - SPLIT_RESIZER_WIDTH);
}

export function rightSplitBounds(windowWidth: number, leftSidebarInset: number): { min: number; max: number } {
  const stageWidth = rightSplitStageWidth(windowWidth, leftSidebarInset);
  const max = Math.min(Math.floor(stageWidth * RIGHT_SPLIT_MAX_RATIO), stageWidth - RIGHT_SPLIT_MIN_CENTER_WIDTH);
  return {
    min: RIGHT_SPLIT_MIN_WIDTH,
    max: Math.max(RIGHT_SPLIT_MIN_WIDTH, max),
  };
}

export function clampRightSplitWidth(width: number, windowWidth: number, sidebarWidth: number): number {
  const { min, max } = rightSplitBounds(windowWidth, sidebarWidth);
  return Math.round(Math.min(max, Math.max(min, width)));
}

export function resolveRightSplitWidth(ratio: number, windowWidth: number, leftSidebarInset: number): number {
  const stageWidth = rightSplitStageWidth(windowWidth, leftSidebarInset);
  return clampRightSplitWidth(stageWidth * ratio, windowWidth, leftSidebarInset);
}

export function SplitResizer({
  side,
  value,
  min,
  max,
  defaultValue,
  label,
  onChange,
  onReset,
  onDraggingChange,
}: {
  side: "left" | "right";
  value: number;
  min: number;
  max: number;
  defaultValue: number;
  label: string;
  onChange(next: number): void;
  onReset(): void;
  onDraggingChange?(dragging: boolean): void;
}) {
  const [dragging, setDragging] = useState(false);
  const drag = useRef<{ pointerId: number; startX: number; startWidth: number } | null>(null);
  const handleRef = useRef<HTMLDivElement>(null);
  const changeRef = useRef(onChange);
  const dragChangeRef = useRef(onDraggingChange);
  changeRef.current = onChange;
  dragChangeRef.current = onDraggingChange;

  useOverlayPresence(dragging);

  useEffect(() => {
    dragChangeRef.current?.(dragging);
  }, [dragging]);

  useEffect(() => () => {
    dragChangeRef.current?.(false);
  }, []);

  function finishDrag(pointerId?: number) {
    const current = drag.current;
    if (!current) return;
    if (pointerId !== undefined && current.pointerId !== pointerId) return;
    const el = handleRef.current;
    if (el && el.hasPointerCapture?.(current.pointerId)) {
      try {
        el.releasePointerCapture(current.pointerId);
      } catch {
      }
    }
    drag.current = null;
    setDragging(false);
  }

  useEffect(() => {
    if (!dragging) return;
    document.body.classList.add("is-resizing");
    const onMove = (event: PointerEvent) => {
      const current = drag.current;
      if (!current || event.pointerId !== current.pointerId) return;
      const delta = event.clientX - current.startX;
      const next = side === "left" ? current.startWidth + delta : current.startWidth - delta;
      changeRef.current(next);
    };
    const onEnd = (event: PointerEvent) => finishDrag(event.pointerId);
    const onBlur = () => finishDrag();
    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", onEnd);
    window.addEventListener("pointercancel", onEnd);
    window.addEventListener("blur", onBlur);
    return () => {
      document.body.classList.remove("is-resizing");
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onEnd);
      window.removeEventListener("pointercancel", onEnd);
      window.removeEventListener("blur", onBlur);
    };
  }, [dragging, side]);

  return <div
    ref={handleRef}
    role="separator"
    tabIndex={0}
    aria-orientation="vertical"
    aria-label={label}
    aria-valuemin={min}
    aria-valuemax={max}
    aria-valuenow={value}
    title={`${label} (double-click to reset)`}
    className={dragging ? `split-resizer split-resizer-${side} dragging` : `split-resizer split-resizer-${side}`}
    onDoubleClick={event => {
      event.preventDefault();
      onReset();
    }}
    onPointerDown={event => {
      if (event.button !== 0) return;
      event.preventDefault();
      drag.current = { pointerId: event.pointerId, startX: event.clientX, startWidth: value };
      try {
        event.currentTarget.setPointerCapture?.(event.pointerId);
      } catch {
      }
      setDragging(true);
    }}
    onLostPointerCapture={event => finishDrag(event.pointerId)}
    onKeyDown={event => {
      const step = event.shiftKey ? RESIZE_KEY_LARGE_STEP : RESIZE_KEY_STEP;
      if (event.key === "ArrowLeft") {
        event.preventDefault();
        onChange(side === "left" ? value - step : value + step);
      } else if (event.key === "ArrowRight") {
        event.preventDefault();
        onChange(side === "left" ? value + step : value - step);
      } else if (event.key === "Home") {
        event.preventDefault();
        onChange(min);
      } else if (event.key === "End") {
        event.preventDefault();
        onChange(max);
      } else if (event.key === "Enter" || event.key === "0") {
        event.preventDefault();
        onReset();
      }
    }}
    data-default-width={defaultValue}
  />;
}
