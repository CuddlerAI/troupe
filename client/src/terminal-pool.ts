import type { StartFind } from "./dom-find";
import type { StreamEnd, StreamEvents, TerminalLabel } from "./ipc-types";
import { Feed, Scheduler, type Screen, type Transport } from "./terminal-feed";
import { HISTORY_LINES, HOT_TERMINALS, WEBGL_CONTEXTS, assignTiers, type Tier } from "./terminal-tiers";

export interface PaneTarget { paneId: string; hcMachineId: string | null; hcTerminalId: string; label?: TerminalLabel }
export interface PaneScreen extends Screen {
  clear?(): void;
  startFind?: StartFind;
  selection?(): string;
  accelerate(on: boolean): void;
  dispose(): void;
}
export interface PaneSource {
  screen(terminal: PaneTerminal): PaneScreen;
  attach(target: PaneTarget, cols: number, rows: number, history: number, events: StreamEvents): Transport;
}
export type PaneStatus =
  | { kind: "attaching" }
  | { kind: "live" }
  | { kind: "waiting"; detail: string }
  | { kind: "closed"; end: StreamEnd };

function same(a: PaneTarget, b: PaneTarget) {
  return a.hcMachineId === b.hcMachineId && a.hcTerminalId === b.hcTerminalId;
}

export class PaneTerminal {
  readonly screen: PaneScreen;
  feed?: Feed;
  tier: Tier = "visible";
  status: PaneStatus = { kind: "attaching" };
  focused = false;
  displayed = true;
  size?: { cols: number; rows: number };
  private fit?: { cols: number; rows: number };
  private transport?: Transport;

  constructor(private pool: TerminalPool, private source: PaneSource, readonly target: PaneTarget) {
    this.screen = source.screen(this);
  }

  fitted(cols: number, rows: number) {
    if (this.fit?.cols === cols && this.fit.rows === rows) return;
    this.fit = { cols, rows };
    if (!this.transport) return this.attach(cols, rows);
    if (this.tier === "visible") this.claim();
  }

  type(bytes: Uint8Array) {
    this.transport?.input(bytes);
  }

  setFocus(on: boolean) {
    if (this.focused === on) return;
    this.focused = on;
    this.transport?.focus(on);
    if (on) this.claim();
    this.prioritize();
  }

  setDisplayed(on: boolean) {
    if (this.displayed === on) return;
    this.displayed = on;
    this.prioritize();
    if (on && this.feed?.gapped) this.transport?.resync();
  }

  setTier(tier: Tier, webgl: boolean) {
    const shown = tier === "visible" && this.tier !== "visible";
    this.tier = tier;
    this.screen.accelerate(webgl);
    this.prioritize();
    if (shown && this.feed?.gapped) this.transport?.resync();
    if (shown) this.claim();
  }

  dispose() {
    this.feed?.close();
    this.transport?.close();
    this.screen.dispose();
  }

  private prioritize() {
    const shown = this.tier === "visible" && this.displayed;
    this.feed?.setPriority(!shown ? "hidden" : this.focused ? "focused" : "visible");
  }

  private claim() {
    const { fit, size } = this;
    if (!fit || !this.transport || (size?.cols === fit.cols && size.rows === fit.rows)) return;
    this.size = { ...fit };
    this.screen.resize(fit.cols, fit.rows);
    this.transport.resize(fit.cols, fit.rows);
  }

  private attach(cols: number, rows: number) {
    const report = (status: PaneStatus) => {
      this.status = status;
      this.pool.changed();
    };
    let feed: Feed | undefined;
    const transport = this.source.attach(this.target, cols, rows, HISTORY_LINES, {
      paint: (paintCols, paintRows) => {
        this.size = { cols: paintCols, rows: paintRows };
        feed?.paint(paintCols, paintRows);
        report({ kind: "live" });
      },
      data: (bytes, receivedAt) => feed?.push(bytes, receivedAt),
      size: (sizeCols, sizeRows) => {
        this.size = { cols: sizeCols, rows: sizeRows };
        this.screen.resize(sizeCols, sizeRows);
        this.pool.changed();
      },
      waiting: detail => report({ kind: "waiting", detail }),
      closed: end => report({ kind: "closed", end }),
    });
    feed = new Feed(this.pool.scheduler, this.screen, transport);
    this.transport = transport;
    this.feed = feed;
    this.prioritize();
  }
}

export class TerminalPool {
  private terminals = new Map<string, PaneTerminal>();
  private recent: { id: string; panes: PaneTarget[] }[] = [];
  private shown?: string;
  private listeners = new Set<() => void>();
  private changes = 0;

  constructor(
    private source: PaneSource,
    readonly scheduler = new Scheduler(),
    private limits = { webgl: WEBGL_CONTEXTS, hot: HOT_TERMINALS },
  ) {}

  show(worktreeId: string, panes: PaneTarget[]) {
    this.recent = [{ id: worktreeId, panes }, ...this.recent.filter(item => item.id !== worktreeId)];
    this.shown = worktreeId;
    this.apply();
  }

  conceal(worktreeId: string) {
    if (this.shown !== worktreeId) return;
    this.shown = undefined;
    this.apply();
  }

  keep(worktreeIds: ReadonlySet<string>) {
    const kept = this.recent.filter(item => worktreeIds.has(item.id));
    if (kept.length === this.recent.length) return;
    this.recent = kept;
    if (this.shown !== undefined && !worktreeIds.has(this.shown)) this.shown = undefined;
    this.apply();
  }

  terminal(paneId: string) {
    return this.terminals.get(paneId);
  }

  focus(paneId: string | undefined) {
    for (const [id, terminal] of this.terminals) terminal.setFocus(id === paneId && terminal.tier === "visible");
  }

  blur(paneId: string) {
    this.terminals.get(paneId)?.setFocus(false);
  }

  subscribe = (listener: () => void) => {
    this.listeners.add(listener);
    return () => { this.listeners.delete(listener); };
  };

  version = () => this.changes;

  changed() {
    this.changes++;
    for (const listener of this.listeners) listener();
  }

  private apply() {
    const order = this.shown ? this.recent : [{ id: "", panes: [] }, ...this.recent];
    const targets = new Map(this.recent.flatMap(item => item.panes).map(pane => [pane.paneId, pane]));
    const { tiers, webgl } = assignTiers(order.map(item => ({ id: item.id, panes: item.panes.map(pane => pane.paneId) })), this.limits);
    for (const [paneId, terminal] of this.terminals) {
      const target = targets.get(paneId);
      if (target && same(target, terminal.target) && tiers.get(paneId) !== "cold") continue;
      terminal.dispose();
      this.terminals.delete(paneId);
    }
    for (const [paneId, tier] of tiers) {
      let terminal = this.terminals.get(paneId);
      if (!terminal && tier === "visible") {
        terminal = new PaneTerminal(this, this.source, targets.get(paneId)!);
        this.terminals.set(paneId, terminal);
      }
      if (!terminal) continue;
      if (tier !== "visible") terminal.setFocus(false);
      terminal.setTier(tier, webgl.has(paneId));
    }
    this.changed();
  }
}
