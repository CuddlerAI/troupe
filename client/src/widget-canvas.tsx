import { useCallback, useRef, useState, type CSSProperties, type PointerEvent } from "react";
import { ContextMenu, type ContextMenuEntry } from "./context-menu";
import { Icon } from "./icons";
import type { BoardPlacement, BoardWidget, ProjectBoardState } from "./generated/contract";
import { useOverlayPresence } from "./overlay-guard";
import type { ProjectBoardStore } from "./project-board-store";
import { WidgetChart } from "./widget-chart";
import { fitsBoard, placementActions, readingOrder, reorderPlacement, stepPlacement } from "./widget-placement";

type Gesture = {
  kind: "move" | "resize";
  pointerId: number;
  tile: BoardPlacement;
  revision: number;
  startX: number;
  startY: number;
  dx: number;
  dy: number;
  candidate: BoardPlacement;
  valid: boolean;
};

const wideScreen = "(min-width: 900px)";
const health = {
  ok: { label: "Healthy", icon: "check-circle" },
  warn: { label: "Warning", icon: "warning" },
  error: { label: "Unhealthy", icon: "alert-circle" },
  neutral: { label: "Neutral", icon: "dot" },
} as const;

function position({ x, y, w, h }: BoardPlacement): CSSProperties {
  return { "--column": x + 1, "--row": y + 1, "--w": w, "--h": h, "--narrow-w": Math.min(w, 2) } as CSSProperties;
}

function destination(gesture: Gesture, grid: HTMLElement, event: PointerEvent, layout: BoardPlacement[]): Gesture {
  const rect = grid.getBoundingClientRect();
  const style = getComputedStyle(grid);
  const gap = parseFloat(style.columnGap);
  const dx = event.clientX - rect.left - gesture.startX;
  const dy = event.clientY - rect.top - gesture.startY;
  const columns = Math.round(dx / ((rect.width + gap) / 4));
  const rows = Math.round(dy / (parseFloat(style.gridAutoRows) + parseFloat(style.rowGap)));
  const tile = gesture.tile;
  const candidate = gesture.kind === "move"
    ? { ...tile, x: Math.max(0, Math.min(4 - tile.w, tile.x + columns)), y: Math.max(0, tile.y + rows) }
    : { ...tile, w: Math.max(1, Math.min(4 - tile.x, tile.w + columns)), h: Math.max(1, Math.min(2, tile.h + rows)) };
  const valid = event.clientX >= rect.left && event.clientX <= rect.right && event.clientY >= rect.top &&
    fitsBoard(candidate, layout);
  return { ...gesture, dx, dy, candidate, valid };
}

function WidgetActions({ asset, tile, layout, index, saving, save, refresh, remove }: {
  asset: BoardWidget;
  tile: BoardPlacement;
  layout: BoardPlacement[];
  saving: boolean;
  index: number;
  save(next: BoardPlacement[], label: string): void;
  refresh?: () => void;
  remove(): void;
}) {
  const [menu, setMenu] = useState<{ trigger: HTMLButtonElement; x: number; y: number; narrow: boolean } | null>(null);
  const closeMenu = useCallback(() => setMenu(null), []);

  function openMenu(trigger: HTMLButtonElement) {
    const { left, bottom } = trigger.getBoundingClientRect();
    setMenu({ trigger, x: left, y: bottom, narrow: !window.matchMedia(wideScreen).matches });
  }

  const menuLabel = `Widget actions: ${asset.title}`;
  const placement = `Row ${tile.y + 1}, column ${tile.x + 1} · ${tile.w} × ${tile.h}`;
  const orderSummary = `Position ${index + 1} of ${layout.length} · ${tile.w} × ${tile.h}`;
  const modes = asset.modes.map(mode => ({
    id: mode, label: `Show ${mode}`, disabled: saving || tile.mode === mode,
    onSelect: () => save(layout.map(item => item.widgetId === tile.widgetId ? { ...tile, mode } : item), `Changed "${asset.title}" view`),
  }));
  function menuItems(): ContextMenuEntry[] {
    function operation(label: string, next: BoardPlacement[] | null, verb: string) {
      return { id: label, label, disabled: saving || !next, onSelect: () => { if (next) save(next, `${verb} "${asset.title}"`); } };
    }
    const steps = placementActions.flatMap(action => {
      const move = action.field === "x" || action.field === "y";
      if (move && menu?.narrow) return [];
      return [operation(action.label, stepPlacement(tile, layout, action), move ? "Moved" : "Resized")];
    });
    const reordering = [
      operation("Move earlier", reorderPlacement(tile, layout, -1), "Moved"),
      operation("Move later", reorderPlacement(tile, layout, 1), "Moved"),
    ];
    return [
      { id: "position", header: menu?.narrow ? orderSummary : placement },
      ...(menu?.narrow ? [...reordering, ...steps] : [...steps, ...reordering]),
      { id: "divider", separator: true },
      { id: "mode", label: "Display mode", submenu: modes, disabled: saving || modes.length < 2 },
      ...(refresh ? [{ id: "refresh", label: "Refresh", onSelect: refresh, disabled: saving }] : []),
      { id: "danger-divider", separator: true },
      { id: "remove", label: "Remove from board", danger: true, onSelect: remove, disabled: saving },
    ];
  }
  return <div className="widget-actions">
    {modes.length > 1 && <div className="widget-modes" role="group" aria-label="Display mode">
      {modes.map(mode => <button key={mode.id} type="button" aria-label={mode.label} aria-pressed={mode.id === tile.mode}
        disabled={saving} onClick={() => { if (!mode.disabled) mode.onSelect(); }}>{mode.id}</button>)}
    </div>}
    <button type="button" className="widget-menu-button" aria-label={menuLabel} aria-description={placement}
      aria-haspopup="menu" aria-expanded={!!menu} onClick={event => {
        if (menu) {
          closeMenu();
          event.currentTarget.focus({ preventScroll: true });
        }
        else openMenu(event.currentTarget);
      }}
      onKeyDown={event => {
        if (event.key === "ArrowDown") {
          event.preventDefault();
          openMenu(event.currentTarget);
        }
      }}><Icon name="more" /></button>
    {menu && <ContextMenu {...menu} toggleTrigger label={menuLabel} items={menuItems()} onClose={closeMenu} />}
  </div>;
}

export function WidgetCanvas({ board, layout, store, saving }: {
  board: ProjectBoardState;
  layout: BoardPlacement[];
  store: Pick<ProjectBoardStore, "setLayout" | "refreshWidget" | "setPinned">;
  saving: boolean;
}) {
  const grid = useRef<HTMLElement>(null);
  const [gesture, setGesture] = useState<Gesture | null>(null);
  useOverlayPresence(!!gesture);

  function start(event: PointerEvent, tile: BoardPlacement) {
    const target = event.target;
    if (!grid.current || !(target instanceof Element) || target.closest("button, [tabindex]") || gesture ||
        saving || event.button !== 0 || !event.isPrimary || !matchMedia(wideScreen).matches) return;
    const resizeHandle = target.closest(".widget-resize");
    const moveHandle = target.closest("header");
    if (!resizeHandle && !moveHandle) return;
    const rect = grid.current.getBoundingClientRect();
    grid.current.setPointerCapture(event.pointerId);
    event.preventDefault();
    setGesture({
      kind: resizeHandle ? "resize" : "move",
      tile, revision: board.revision, pointerId: event.pointerId,
      startX: event.clientX - rect.left, startY: event.clientY - rect.top,
      dx: 0, dy: 0, candidate: tile, valid: true,
    });
  }

  function track(event: PointerEvent<HTMLElement>, finish: boolean) {
    if (!gesture || gesture.pointerId !== event.pointerId) return;
    if (!matchMedia(wideScreen).matches) {
      setGesture(null);
      return;
    }
    const next = destination(gesture, event.currentTarget, event, layout);
    if (!finish) {
      setGesture(next);
      return;
    }
    setGesture(null);
    const { tile, candidate, valid } = next;
    if (valid && (tile.x !== candidate.x || tile.y !== candidate.y || tile.w !== candidate.w || tile.h !== candidate.h)) {
      const title = board.widgets.find(widget => widget.id === tile.widgetId)?.title;
      if (title !== undefined) savePlacement(candidate, gesture.revision, `${gesture.kind === "move" ? "Moved" : "Resized"} "${title}"`);
    }
  }

  function savePlacement(next: BoardPlacement, revision: number, label: string) {
    void store.setLayout(layout.map(item => item.widgetId === next.widgetId ? next : item), revision, label);
  }

  const sorted = readingOrder(layout);
  const assets = new Map(board.widgets.map(widget => [widget.id, widget]));
  return <section className="home-canvas" aria-label="Widget canvas" ref={grid}
    onPointerMove={event => track(event, false)} onPointerUp={event => track(event, true)}
    onPointerCancel={event => { if (event.pointerId === gesture?.pointerId) setGesture(null); }}
    onLostPointerCapture={event => { if (event.pointerId === gesture?.pointerId) setGesture(null); }}>
    {!layout.length && <p className="widget-board-empty">No widgets on this board yet.</p>}
    {sorted.map((tile, index) => {
      const asset = assets.get(tile.widgetId);
      if (!asset) return null;
      const payload = board.snapshots[asset.id];
      const status = health[payload?.status ?? "neutral"];
      const active = gesture?.tile.widgetId === tile.widgetId ? gesture : null;
      const placement = active?.kind === "resize" && active.valid ? active.candidate : tile;
      const style = position(placement);
      if (active?.kind === "move") style.transform = `translate(${active.dx}px, ${active.dy}px)`;
      return <article key={tile.widgetId} data-widget-id={tile.widgetId} data-h={placement.h} data-status={payload?.status ?? "neutral"} aria-label={asset.title}
        className={`widget-card${active ? " widget-active" : ""}`} style={style} onPointerDown={event => start(event, tile)}>
        <header>
          <span className="widget-head-left">
            <span className="widget-grip" title="Drag to move" aria-hidden="true"><Icon name="grip" size={14} /></span>
            <span className="widget-health" role="img" aria-label={status.label} title={status.label}>
              <Icon name={status.icon} size={14} />
            </span>
          </span>
          <h2 title={asset.title}>{asset.title}</h2>
          <WidgetActions tile={tile} asset={asset} layout={layout} index={index} saving={saving}
            save={(next, label) => void store.setLayout(next, board.revision, label)}
            refresh={board.approvals.some(a => a.widgetId === asset.id && a.status === "Approved")
              ? () => void store.refreshWidget(asset.id) : undefined}
            remove={() => void store.setPinned(asset.id, false, board.revision)} />
        </header>
        <WidgetChart mode={tile.mode} payload={payload} />
        <span className="widget-resize" title="Resize widget" aria-hidden="true" />
      </article>;
    })}
    {gesture && <div className="widget-target" data-valid={gesture.valid} style={position(gesture.candidate)} aria-hidden="true">
      {gesture.kind === "resize" && <span>{gesture.candidate.w} × {gesture.candidate.h}</span>}
    </div>}
  </section>;
}
