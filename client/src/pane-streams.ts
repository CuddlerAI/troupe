import { HcLink, Typed, terminalLabels, type HcStream, type LinkState, type HcRoute } from "./hc-link";
import type { PaneAttach, StreamEnd } from "./ipc-types";
import { paneRoute, type PaneRoute } from "./pane-route";
import type { OpenPipe } from "./stdio";

export type { PaneAttach } from "./ipc-types";
export type PaneEvent =
  | ["paint", number, number]
  | ["data", Uint8Array, number]
  | ["size", number, number]
  | ["waiting", string]
  | ["closed", StreamEnd];

interface Side {
  link: HcLink;
  state: LinkState;
  settled: Promise<void>;
  routes?: Promise<HcRoute[]>;
}
interface Entry {
  request: PaneAttach;
  route?: PaneRoute;
  stream?: HcStream;
  typed: Typed;
  focused: boolean;
  reroute?: ReturnType<typeof setTimeout>;
  direct?: ReturnType<typeof setInterval>;
}

function wholeNumber(value: unknown, min: number, max: number): number {
  if (typeof value !== "number" || !Number.isInteger(value) || value < min || value > max) throw Error("Invalid terminal stream parameter");
  return value;
}

function text(value: unknown): string {
  if (typeof value !== "string" || !value || value.length > 256 || /[\r\n\0]/.test(value)) throw Error("Invalid terminal stream parameter");
  return value;
}

export function checkAttach(value: unknown): PaneAttach {
  const input = value as Partial<PaneAttach> | null;
  if (!input || typeof input !== "object") throw Error("Invalid terminal stream parameter");
  if (input.label !== undefined && !terminalLabels.includes(input.label)) throw Error("Invalid terminal stream parameter");
  return {
    paneId: text(input.paneId),
    ...(input.label ? { label: input.label } : {}),
    hcMachineId: input.hcMachineId == null ? null : text(input.hcMachineId),
    hcTerminalId: text(input.hcTerminalId),
    cols: wholeNumber(input.cols, 1, 1000),
    rows: wholeNumber(input.rows, 1, 1000),
    history: wholeNumber(input.history, 0, 100_000),
  };
}

export class PaneStreams {
  private sides: { local?: Side; control?: Side } = {};
  private entries = new Map<number, Entry>();

  constructor(
    private open: { local?: OpenPipe; control?: OpenPipe },
    private emit: (id: number, event: PaneEvent) => void,
    private rerouteMs = 3000,
    private directMs = 10_000,
  ) {}

  attach(id: number, request: PaneAttach) {
    if (this.entries.has(id)) throw Error("Duplicate terminal stream id");
    const entry: Entry = { request, typed: new Typed(), focused: false };
    this.entries.set(id, entry);
    void this.place(id, entry);
  }

  input(id: number, bytes: Uint8Array) {
    const entry = this.entries.get(id);
    if (entry?.stream) entry.stream.input(bytes);
    else entry?.typed.add(bytes);
  }

  resize(id: number, cols: number, rows: number) {
    const entry = this.entries.get(id);
    if (!entry) return;
    entry.request = { ...entry.request, cols: wholeNumber(cols, 1, 1000), rows: wholeNumber(rows, 1, 1000) };
    entry.stream?.resize(cols, rows);
  }

  focus(id: number, on: boolean) {
    const entry = this.entries.get(id);
    if (!entry) return;
    entry.focused = on;
    entry.stream?.focus(on);
  }

  credit(id: number, count: number) {
    this.entries.get(id)?.stream?.credit(wholeNumber(count, 1, 16 * 1024 * 1024));
  }

  resync(id: number) {
    this.entries.get(id)?.stream?.resync();
  }

  close(id: number) {
    const entry = this.entries.get(id);
    if (!entry) return;
    this.entries.delete(id);
    clearTimeout(entry.reroute);
    clearInterval(entry.direct);
    entry.stream?.close();
  }

  resetControl() {
    for (const id of this.entries.keys()) this.close(id);
    this.sides.control?.link.stop();
    delete this.sides.control;
  }

  stop() {
    this.resetControl();
    this.sides.local?.link.stop();
    this.sides = {};
  }

  private side(name: "local" | "control"): Side | undefined {
    const open = this.open[name];
    if (!open) return undefined;
    const existing = this.sides[name];
    if (existing) return existing;
    let settle = () => {};
    const side: Side = {
      state: "connecting",
      settled: new Promise<void>(resolve => { settle = resolve; }),
      link: new HcLink(open, state => {
        side.state = state;
        side.routes = undefined;
        if (state !== "connecting") settle();
      }),
    };
    this.sides[name] = side;
    side.link.start();
    return side;
  }

  private async choose(request: PaneAttach): Promise<PaneRoute> {
    const local = this.side("local");
    await local?.settled;
    let known: { core?: string; routes: HcRoute[] } | undefined;
    if (local?.state === "connected") {
      local.routes ??= local.link.routes();
      const pending = local.routes;
      setTimeout(() => { if (local.routes === pending) local.routes = undefined; }, 500);
      known = { core: local.link.core?.id, routes: await pending.catch(() => []) };
    }
    const route = paneRoute(request.hcTerminalId, request.hcMachineId, known);
    return route.via === "control" && !this.open.control ? { via: "local", terminal: route.terminal } : route;
  }

  private async place(id: number, entry: Entry) {
    const route = await this.choose(entry.request);
    if (this.entries.get(id) !== entry) return;
    if (entry.stream && entry.route?.via === route.via && entry.route.terminal === route.terminal) return;
    entry.stream?.close();
    entry.route = route;
    clearInterval(entry.direct);
    entry.direct = route.via === "control" && this.open.local ? setInterval(() => void this.place(id, entry), this.directMs) : undefined;
    const { paneId, label, cols, rows, history } = entry.request;
    entry.stream = this.side(route.via)!.link.attach({ terminal: route.terminal, paneId, label, cols, rows, history }, {
      paint: (paintCols, paintRows) => {
        clearTimeout(entry.reroute);
        entry.reroute = undefined;
        this.emit(id, ["paint", paintCols, paintRows]);
      },
      data: (bytes, receivedAt) => this.emit(id, ["data", bytes, receivedAt]),
      size: (sizeCols, sizeRows) => this.emit(id, ["size", sizeCols, sizeRows]),
      waiting: detail => {
        this.emit(id, ["waiting", detail]);
        entry.reroute ??= setTimeout(() => {
          entry.reroute = undefined;
          void this.place(id, entry);
        }, this.rerouteMs);
      },
      closed: end => this.emit(id, ["closed", end]),
    });
    if (entry.focused) entry.stream.focus(true);
    for (const bytes of entry.typed.take()) entry.stream.input(bytes);
  }
}
