import { CLOSE, CREDIT, DATA, FOCUS, FrameReader, PAINT, RESIZE, encodeFrame, size, u32 } from "./hc-frames";
import type { StreamEnd, StreamEvents, TerminalLabel } from "./ipc-types";
import type { OpenPipe, Pipe } from "./stdio";
export type { StreamEnd, StreamEvents, TerminalLabel } from "./ipc-types";
export type LinkState = "connecting" | "connected" | "disconnected";
export const terminalLabels = ["troupe-pane", "troupe-plugin", "troupe-session", "troupe-project-terminal"] as const satisfies readonly TerminalLabel[];
export interface AttachRequest {
  terminal: string; paneId: string; label?: TerminalLabel; cols: number; rows: number; history: number;
}
export interface HcRoute { id: string; name: string; state: string }

interface HcTerminal {
  address: string;
  cols?: number;
  rows?: number;
  labels?: Record<string, string>;
}

interface HcResults {
  "machine.list": { machines: (HcRoute & { session?: string | null; target: string; via?: boolean })[] };
  "events.subscribe": { channel: number; terminals?: HcTerminal[] };
  "terminal.attach": { channel: number; terminal: HcTerminal };
  "terminal.get": HcTerminal;
  "terminal.run": { address: string };
  "terminal.read": { text: string };
}

export class HcError extends Error {
  constructor(readonly kind: string, message: string) { super(message); }
}

const encoder = new TextEncoder();
const RESYNC_BEHIND = 64 * 1024;
const RESYNC_MIN_MS = 2000;
const EVENT_CREDIT = 32 * 1024;
const SILENCE_MS = 45_000;
const EARLY_FRAMES = 256;
const TYPED_LIMIT = 64 * 1024;
const TYPED_KEEP_MS = 2000;
const FINAL = new Set(["finished", "not_found", "invalid_params"]);

function now() {
  return performance.timeOrigin + performance.now();
}

export class Typed {
  private parts: Uint8Array[] = [];
  private since = 0;

  add(bytes: Uint8Array) {
    if (!this.parts.length) this.since = now();
    if (this.parts.reduce((total, part) => total + part.length, bytes.length) <= TYPED_LIMIT) this.parts.push(bytes);
  }

  take() {
    const parts = this.parts;
    this.parts = [];
    return now() - this.since <= TYPED_KEEP_MS ? parts : [];
  }
}

export class HcStream {
  channel?: number;
  address?: string;
  received = 0;
  credited = 0;
  attachedAt = 0;
  fresh = false;
  ended = false;
  focused = false;
  typed = new Typed();
  cols: number;
  rows: number;
  actual: { cols: number; rows: number };
  retry?: ReturnType<typeof setTimeout>;

  constructor(private link: HcLink, readonly request: AttachRequest, readonly events: StreamEvents) {
    this.cols = request.cols;
    this.rows = request.rows;
    this.actual = { cols: request.cols, rows: request.rows };
  }

  input(bytes: Uint8Array) {
    if (!bytes.length || this.ended) return;
    if (this.channel !== undefined) return this.link.send(this.channel, DATA, bytes);
    if (this.link.connected || !this.attachedAt) this.typed.add(bytes);
  }

  resize(cols: number, rows: number) {
    this.cols = cols;
    this.rows = rows;
    if (this.channel !== undefined) this.link.send(this.channel, RESIZE, size(cols, rows));
  }

  focus(on: boolean) {
    this.focused = on;
    if (this.channel !== undefined) this.link.send(this.channel, FOCUS, Uint8Array.of(on ? 1 : 0));
  }

  credit(count: number) {
    if (this.channel === undefined || count <= 0) return;
    this.credited += count;
    this.link.send(this.channel, CREDIT, u32(count));
  }

  resync() {
    if (!this.ended) this.link.reopen(this);
  }

  close() {
    this.link.release(this);
  }
}

export class HcLink {
  core?: { id: string; name: string };
  private pipe?: Pipe;
  private state: LinkState = "disconnected";
  private stopped = true;
  private generation = 0;
  private hello = new Uint8Array(0);
  private reader?: FrameReader;
  private nextId = 1;
  private pending = new Map<number, { resolve(value: unknown): void; reject(error: Error): void }>();
  private streams = new Set<HcStream>();
  private channels = new Map<number, HcStream>();
  private early = new Map<number, [number, Uint8Array, number][]>();
  private closing = new Set<number>();
  private readAt = 0;
  private events?: { channel: number; text: string; decoder: TextDecoder; consumed: number };
  private retry?: ReturnType<typeof setTimeout>;
  private silence?: ReturnType<typeof setTimeout>;

  constructor(
    private open: OpenPipe,
    private status: (state: LinkState, detail: string) => void = () => {},
    private retryMs = 1500,
  ) {}

  start() {
    this.stopped = false;
    if (this.pipe) return;
    clearTimeout(this.retry);
    const generation = ++this.generation;
    this.hello = new Uint8Array(0);
    this.reader = undefined;
    this.setState("connecting", "");
    try {
      this.pipe = this.open(bytes => {
        if (generation !== this.generation) return;
        try { this.receive(bytes); }
        catch (error) { this.lost(String(error)); }
      }, reason => {
        if (generation === this.generation) this.lost(reason);
      });
      this.pipe.write(encoder.encode(
        JSON.stringify({ jsonrpc: "2.0", id: 0, method: "hello", params: { framed: true, generation: 1 } }) + "\n"));
      this.watch();
    } catch (error) {
      this.lost(String(error));
    }
  }

  stop() {
    this.stopped = true;
    clearTimeout(this.retry);
    this.drop("hc connection closed");
    this.setState("disconnected", "");
  }

  get connected() {
    return this.state === "connected";
  }

  attach(request: AttachRequest, events: StreamEvents): HcStream {
    const stream = new HcStream(this, request, events);
    this.streams.add(stream);
    if (this.state === "connected") void this.openStream(stream, false);
    else events.waiting("Connecting to hc");
    return stream;
  }

  call<M extends keyof HcResults>(method: M, params: unknown): Promise<HcResults[M]>;
  call(method: string, params: unknown): Promise<unknown>;
  call(method: string, params: unknown): Promise<unknown> {
    if (this.state !== "connected") return Promise.reject(new HcError("unavailable", "hc is not connected"));
    const id = this.nextId++;
    return new Promise((resolve, reject) => {
      this.pending.set(id, { resolve, reject });
      this.send(0, DATA, encoder.encode(JSON.stringify({ jsonrpc: "2.0", id, method, params })));
    });
  }

  async routes(): Promise<HcRoute[]> {
    return (await this.call("machine.list", {})).machines;
  }

  send(channel: number, kind: number, payload: Uint8Array) {
    this.pipe?.write(encodeFrame(channel, kind, payload));
  }

  reopen(stream: HcStream) {
    this.detach(stream);
    if (this.state === "connected") void this.openStream(stream, true);
  }

  release(stream: HcStream) {
    stream.ended = true;
    this.detach(stream);
    this.streams.delete(stream);
  }

  private detach(stream: HcStream) {
    clearTimeout(stream.retry);
    if (stream.channel === undefined) return;
    this.shut(stream.channel);
    stream.channel = undefined;
  }

  private shut(channel: number) {
    this.channels.delete(channel);
    this.early.delete(channel);
    this.closing.add(channel);
    this.send(channel, CLOSE, new Uint8Array(0));
  }

  private setState(state: LinkState, detail: string) {
    this.state = state;
    this.status(state, detail);
  }

  private watch() {
    clearTimeout(this.silence);
    this.silence = setTimeout(() => this.lost("hc connection timed out after 45s of silence"), SILENCE_MS);
  }

  private drop(reason: string) {
    this.generation++;
    clearTimeout(this.silence);
    const pipe = this.pipe;
    this.pipe = undefined;
    pipe?.close();
    this.events = undefined;
    this.channels.clear();
    this.early.clear();
    this.closing.clear();
    for (const call of this.pending.values()) call.reject(new HcError("unavailable", reason));
    this.pending.clear();
    for (const stream of this.streams) {
      clearTimeout(stream.retry);
      stream.channel = undefined;
      if (stream.attachedAt) stream.typed.take();
      stream.events.waiting(reason);
    }
  }

  private lost(reason: string) {
    if (this.stopped) return;
    this.drop(reason);
    this.setState("disconnected", reason);
    this.retry = setTimeout(() => this.start(), this.retryMs);
  }

  private receive(bytes: Uint8Array) {
    this.readAt = now();
    this.watch();
    if (this.reader) return this.reader.push(bytes);
    const joined = new Uint8Array(this.hello.length + bytes.length);
    joined.set(this.hello);
    joined.set(bytes, this.hello.length);
    const end = joined.indexOf(10);
    if (end < 0) {
      if (joined.length > 1024 * 1024) throw Error("hc handshake response too large");
      this.hello = joined;
      return;
    }
    const reply = JSON.parse(new TextDecoder().decode(joined.subarray(0, end)));
    if (reply.error) throw Error(`hc handshake failed: ${reply.error.message}`);
    if (reply.result?.framed !== true || !reply.result.features?.includes("attach")) throw Error("Local hc does not support screen streaming");
    this.core = reply.result.core;
    this.reader = new FrameReader((channel, kind, payload) => this.frame(channel, kind, payload, this.readAt));
    this.setState("connected", "");
    void this.subscribe();
    for (const stream of this.streams) void this.openStream(stream, stream.attachedAt > 0);
    this.reader.push(joined.subarray(end + 1));
  }

  private async subscribe() {
    const generation = this.generation;
    try {
      const result = await this.call("events.subscribe", {});
      if (generation !== this.generation) return;
      this.events = { channel: result.channel, text: "", decoder: new TextDecoder(), consumed: 0 };
      for (const terminal of result.terminals ?? []) this.resized(terminal.address, terminal);
      this.flush(result.channel);
    } catch (error) {
      if (generation === this.generation) this.lost(String(error));
    }
  }

  private flush(channel: number) {
    const frames = this.early.get(channel);
    this.early.delete(channel);
    for (const [kind, payload, readAt] of frames ?? []) this.frame(channel, kind, payload, readAt);
  }

  private async openStream(stream: HcStream, resumed: boolean) {
    const generation = this.generation;
    clearTimeout(stream.retry);
    const { request } = stream;
    try {
      const result = await this.call("terminal.attach", {
        terminal: request.terminal, cols: stream.cols, rows: stream.rows, history: request.history, resumed,
      });
      const channel: number = result.channel;
      if (generation !== this.generation) return;
      if (stream.ended || stream.channel !== undefined) return this.shut(channel);
      if (result.terminal?.labels?.[request.label ?? "troupe-pane"] !== request.paneId) {
        this.shut(channel);
        this.streams.delete(stream);
        stream.ended = true;
        stream.events.closed({ reason: "mismatch" });
        return;
      }
      stream.channel = channel;
      stream.address = result.terminal.address;
      if (typeof result.terminal.cols === "number" && typeof result.terminal.rows === "number")
        stream.actual = { cols: result.terminal.cols, rows: result.terminal.rows };
      stream.received = 0;
      stream.credited = 0;
      stream.fresh = true;
      stream.attachedAt = now();
      this.channels.set(channel, stream);
      if (stream.focused) this.send(channel, FOCUS, Uint8Array.of(1));
      for (const bytes of stream.typed.take()) this.send(channel, DATA, bytes);
      this.flush(channel);
    } catch (error) {
      if (generation !== this.generation || stream.ended) return;
      const kind = error instanceof HcError ? error.kind : "unknown";
      if (FINAL.has(kind)) {
        this.streams.delete(stream);
        stream.ended = true;
        stream.events.closed({ reason: kind });
        return;
      }
      stream.events.waiting(error instanceof Error ? error.message : String(error));
      stream.retry = setTimeout(() => {
        if (!stream.ended && stream.channel === undefined && this.state === "connected") void this.openStream(stream, resumed);
      }, this.retryMs);
    }
  }

  private frame(channel: number, kind: number, payload: Uint8Array, readAt: number) {
    if (channel === 0) {
      if (kind !== DATA) return;
      const message = JSON.parse(new TextDecoder().decode(payload));
      const call = this.pending.get(message.id);
      if (!call) return;
      this.pending.delete(message.id);
      if (message.error) call.reject(new HcError(message.error.data?.kind ?? "unknown", message.error.message ?? "hc returned an error"));
      else call.resolve(message.result);
      return;
    }
    if (this.events?.channel === channel) return this.notified(kind, payload);
    const stream = this.channels.get(channel);
    if (this.closing.has(channel)) {
      if (kind === CLOSE) this.closing.delete(channel);
      return;
    }
    if (!stream) {
      const frames = this.early.get(channel) ?? [];
      if (frames.length < EARLY_FRAMES) frames.push([kind, payload, readAt]);
      this.early.set(channel, frames);
      return;
    }
    if (kind === DATA) return this.output(stream, payload, readAt);
    if (kind !== CLOSE) return;
    this.channels.delete(channel);
    stream.channel = undefined;
    let end: StreamEnd | undefined;
    if (payload.length) {
      try {
        const reason = JSON.parse(new TextDecoder().decode(payload));
        if (typeof reason?.reason === "string") end = { reason: reason.reason, exitCode: reason.exit_code };
      } catch { end = undefined; }
    }
    if (end) {
      this.streams.delete(stream);
      stream.ended = true;
      stream.events.closed(end);
      return;
    }
    stream.events.waiting("Terminal stream interrupted; reconnecting");
    stream.retry = setTimeout(() => {
      if (!stream.ended && stream.channel === undefined && this.state === "connected") void this.openStream(stream, true);
    }, this.retryMs);
  }

  private output(stream: HcStream, payload: Uint8Array, receivedAt: number) {
    if (stream.fresh) {
      stream.fresh = false;
      stream.events.paint(stream.actual.cols, stream.actual.rows);
    } else if (PAINT.every((byte, index) => payload[index] === byte)) {
      if (stream.received - stream.credited < RESYNC_BEHIND && receivedAt - stream.attachedAt > RESYNC_MIN_MS) {
        this.reopen(stream);
        return;
      }
    }
    stream.received += payload.length;
    stream.events.data(payload, receivedAt);
  }

  private notified(kind: number, payload: Uint8Array) {
    const events = this.events!;
    if (kind !== DATA) return;
    events.consumed += payload.length;
    if (events.consumed >= EVENT_CREDIT) {
      this.send(events.channel, CREDIT, u32(events.consumed));
      events.consumed = 0;
    }
    events.text += events.decoder.decode(payload, { stream: true });
    for (;;) {
      const end = events.text.indexOf("\n");
      if (end < 0) break;
      const line = events.text.slice(0, end);
      events.text = events.text.slice(end + 1);
      if (!line) continue;
      const message = JSON.parse(line);
      const params = message.params;
      if (message.method === "missed") for (const terminal of params?.terminals ?? []) this.resized(terminal.address, terminal);
      else if (message.method === "event" && params?.type === "size") this.resized(params.terminal, params.data);
    }
  }

  private resized(address: unknown, data: { cols?: unknown; rows?: unknown } | undefined) {
    if (typeof address !== "string" || typeof data?.cols !== "number" || typeof data.rows !== "number") return;
    for (const stream of this.channels.values())
      if (stream.address === address) stream.events.size(data.cols, data.rows);
  }
}
