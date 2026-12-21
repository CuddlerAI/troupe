import { spawn, type ChildProcess } from "node:child_process";
import { constants } from "node:os";
import { desktopHcEnv } from "./hc-session";
import type { OpenPipe } from "./stdio";

const HEADER = 12;
const FRAGMENT = 16_384;
const WINDOW = 65_536;
const OPEN = 1, STDIN = 2, STDOUT = 3, STDERR = 4, EOF = 5, EXIT = 6, CLOSE = 7, CREDIT = 8;
const KEY = 2;

export type StartConnect = () => ChildProcess;

export function startHerdrConnect(env: NodeJS.ProcessEnv): ChildProcess {
  const line = 'p=$(command -v herdr-core) || p=$HOME/.local/bin/herdr-core; [ -x "$p" ] || { echo "herdr-core is not installed on this desktop" >&2; exit 255; }; exec "$p" connect';
  return spawn("/bin/sh", ["-c", line], { env: desktopHcEnv(env), stdio: "pipe", detached: true });
}

function frame(kind: number, channel: number, payload: Uint8Array = new Uint8Array(0)) {
  const bytes = new Uint8Array(HEADER + payload.length);
  const view = new DataView(bytes.buffer);
  bytes.set([1, kind]);
  view.setUint32(4, channel);
  view.setUint32(8, payload.length);
  bytes.set(payload, HEADER);
  return bytes;
}

function u32(value: number) {
  const bytes = new Uint8Array(4);
  new DataView(bytes.buffer).setUint32(0, value);
  return bytes;
}

interface Channel {
  child: ChildProcess;
  credit: number;
  output: { kind: number; bytes: Uint8Array }[];
  inflight: number;
  consumed: number;
  timer?: ReturnType<typeof setTimeout>;
  eof: boolean;
  exit?: number;
  exitSent: boolean;
}

class Relay {
  private channels = new Map<number, Channel>();
  private highest = 0;
  private control: Uint8Array[] = [];
  private rpc: Uint8Array[] = [];
  private turn = 0;
  private writing = false;

  constructor(private write: (bytes: Uint8Array, written: () => void) => void, private start: StartConnect) {}

  send(bytes: Uint8Array) {
    (bytes[1] === CREDIT ? this.control : this.rpc).push(bytes);
    this.pump();
  }

  private pump() {
    while (!this.writing) {
      const bytes = this.next();
      if (!bytes) return;
      this.writing = true;
      let inline = true;
      this.write(bytes, () => {
        this.writing = false;
        if (!inline) this.pump();
      });
      inline = false;
    }
  }

  private next() {
    const bytes = this.control.shift() ?? this.rpc.shift();
    if (bytes) return bytes;
    const ready = [...this.channels].filter(([, ch]) => ch.output.length && ch.credit > 0);
    const [channel, ch] = ready.find(([id]) => id > this.turn) ?? ready[0] ?? [];
    if (!ch) return;
    this.turn = channel;
    const first = ch.output[0];
    const part = first.bytes.subarray(0, Math.min(FRAGMENT, ch.credit));
    ch.credit -= part.length;
    if (part.length === first.bytes.length) ch.output.shift();
    else first.bytes = first.bytes.subarray(part.length);
    this.settle(channel, ch);
    return frame(first.kind, channel, part);
  }

  private settle(channel: number, ch: Channel) {
    if (this.channels.get(channel) !== ch) return;
    const blocked = ch.output.length > 0;
    for (const stream of [ch.child.stdout, ch.child.stderr]) {
      if (blocked) stream?.pause();
      else stream?.resume();
    }
    if (!blocked && ch.exit !== undefined && !ch.exitSent) {
      ch.exitSent = true;
      this.control.push(frame(EXIT, channel, u32(ch.exit)));
    }
  }

  receive(kind: number, flags: number, channel: number, payload: Uint8Array) {
    if (kind === OPEN) {
      if (flags || payload.length) throw Error("Invalid OPEN frame");
      if (channel <= this.highest) throw Error("Duplicate or out-of-order relay channel");
      this.highest = channel;
      this.open(channel);
      return;
    }
    if (channel > this.highest) throw Error("Unopened relay channel");
    const valid =
      (kind === STDIN && !(flags & ~KEY) && payload.length > 0 && payload.length <= FRAGMENT) ||
      ((kind === EOF || kind === CLOSE) && !flags && !payload.length) ||
      (kind === CREDIT && !flags && payload.length === 4);
    if (!valid) throw Error("Invalid relay frame");
    const ch = this.channels.get(channel);
    if (!ch) return;
    if (kind === STDIN) {
      if (ch.eof) throw Error("Received input after EOF");
      if (ch.inflight + payload.length > WINDOW) throw Error("Control plane exceeded relay credit");
      ch.inflight += payload.length;
      ch.child.stdin?.write(payload, () => this.consumed(channel, ch, payload.length));
    } else if (kind === EOF) {
      ch.eof = true;
      ch.child.stdin?.end();
    } else if (kind === CLOSE) {
      this.release(channel);
    } else {
      const credit = new DataView(payload.buffer, payload.byteOffset, 4).getUint32(0);
      if (!credit || ch.credit + credit > WINDOW) throw Error("Invalid relay credit");
      ch.credit += credit;
      this.pump();
    }
  }

  private open(channel: number) {
    let child: ChildProcess;
    try {
      child = this.start();
    } catch (error) {
      this.control.push(frame(STDERR, channel, new TextEncoder().encode(`Failed to start herdr-core: ${String(error)}\n`)));
      this.control.push(frame(EXIT, channel, u32(255)));
      this.pump();
      return;
    }
    const ch: Channel = { child, credit: WINDOW, output: [], inflight: 0, consumed: 0, eof: false, exitSent: false };
    this.channels.set(channel, ch);
    child.stdin?.on("error", () => {});
    for (const [stream, kind] of [[child.stdout, STDOUT], [child.stderr, STDERR]] as const) {
      stream?.on("data", (bytes: Buffer) => {
        ch.output.push({ kind, bytes: new Uint8Array(bytes) });
        this.settle(channel, ch);
        this.pump();
      });
    }
    child.once("error", error => {
      if (this.channels.get(channel) !== ch || ch.exit !== undefined) return;
      ch.output.push({ kind: STDERR, bytes: new TextEncoder().encode(`Failed to start herdr-core: ${error.message}\n`) });
      ch.exit = 255;
      this.settle(channel, ch);
      this.pump();
    });
    child.once("close", (code, signal) => {
      if (ch.exit === undefined) ch.exit = code ?? 128 + (signal ? constants.signals[signal] ?? 0 : 0);
      this.settle(channel, ch);
      this.pump();
    });
  }

  private consumed(channel: number, ch: Channel, size: number) {
    if (this.channels.get(channel) !== ch) return;
    ch.consumed += size;
    const give = () => {
      clearTimeout(ch.timer);
      ch.timer = undefined;
      if (this.channels.get(channel) !== ch || !ch.consumed) return;
      ch.inflight -= ch.consumed;
      this.control.push(frame(CREDIT, channel, u32(ch.consumed)));
      ch.consumed = 0;
      this.pump();
    };
    if (ch.consumed >= FRAGMENT) give();
    else ch.timer ??= setTimeout(give, 10);
  }

  private release(channel: number) {
    const ch = this.channels.get(channel);
    if (!ch) return;
    this.channels.delete(channel);
    this.control = this.control.filter(bytes => new DataView(bytes.buffer, bytes.byteOffset).getUint32(4) !== channel);
    clearTimeout(ch.timer);
    if (ch.child.pid) {
      try {
        process.kill(-ch.child.pid, "SIGKILL");
      } catch {}
    }
  }

  closeAll() {
    for (const channel of [...this.channels.keys()]) this.release(channel);
  }
}

class Frames {
  private header = new Uint8Array(HEADER);
  private headerUsed = 0;
  private payload = new Uint8Array(0);
  private payloadUsed = 0;

  constructor(private rpc: (bytes: Uint8Array) => void, private relay: Relay) {}

  push(bytes: Uint8Array) {
    while (bytes.length) {
      if (this.headerUsed < HEADER) {
        const part = bytes.subarray(0, HEADER - this.headerUsed);
        this.header.set(part, this.headerUsed);
        this.headerUsed += part.length;
        bytes = bytes.subarray(part.length);
        if (this.headerUsed < HEADER) return;
        const length = new DataView(this.header.buffer).getUint32(8);
        if (this.header[0] !== 1 || this.header[3] || length > FRAGMENT) throw Error("Invalid frame header");
        this.payload = new Uint8Array(length);
        this.payloadUsed = 0;
      }
      const part = bytes.subarray(0, this.payload.length - this.payloadUsed);
      this.payload.set(part, this.payloadUsed);
      this.payloadUsed += part.length;
      bytes = bytes.subarray(part.length);
      if (this.payloadUsed === this.payload.length) {
        this.headerUsed = 0;
        const channel = new DataView(this.header.buffer).getUint32(4);
        if (channel === 0) {
          const whole = new Uint8Array(HEADER + this.payload.length);
          whole.set(this.header);
          whole.set(this.payload, HEADER);
          this.rpc(whole);
        } else {
          this.relay.receive(this.header[1], this.header[2], channel, this.payload);
        }
      }
    }
  }
}

export function withDesktopRelay(open: OpenPipe, start: StartConnect): OpenPipe {
  return (data, ended) => {
    let finished = false;
    let relay: Relay | undefined;
    let frames: Frames | undefined;
    const finish: typeof ended = (reason, kind) => {
      if (finished) return;
      finished = true;
      relay?.closeAll();
      ended(reason, kind);
    };
    const pipe = open(bytes => {
      if (finished || !frames) return;
      try {
        frames.push(bytes);
      } catch (error) {
        finish(String(error));
        pipe.close();
      }
    }, finish);
    relay = new Relay((bytes, written) => { if (!finished) pipe.write(bytes, written); }, start);
    frames = new Frames(data, relay);
    return {
      write: bytes => relay.send(bytes),
      close: () => {
        finished = true;
        relay?.closeAll();
        pipe.close();
      },
    };
  };
}
