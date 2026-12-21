import type { AnnounceUpgrade, ControlInfo, Machine } from "./generated/contract";
import type { ControlDiagnosticKind } from "./control-profiles";

const HEADER = 12;
const FRAGMENT = 16_384;
const WINDOW = 65_536;
export const MAX_RPC = 16 * 1024 * 1024;
export type PowerEvent = "suspend" | "resume";
const RPC = 0;
const CREDIT = 8;
const END = 1;

export interface Pipe {
  desktopVersion?(): Promise<string | undefined>;
  handshakeComplete?(info: ControlInfo, clientId: string, desktop?: Machine): void;
  prepareUpgrade?(info: ControlInfo): Promise<AnnounceUpgrade | undefined>;
  upgradeControl?(info: ControlInfo): Promise<void>;
  write(bytes: Uint8Array, written?: () => void): void;
  close(): void;
}

export type OpenPipe = (
  data: (bytes: Uint8Array) => void,
  ended: (reason: string, kind?: ControlDiagnosticKind) => void,
) => Pipe;

function frame(kind: number, flags: number, payload: Uint8Array) {
  const bytes = new Uint8Array(HEADER + payload.length);
  bytes.set([1, kind, flags]);
  new DataView(bytes.buffer).setUint32(8, payload.length);
  bytes.set(payload, HEADER);
  return bytes;
}

export class RpcFrames {
  private readonly header = new Uint8Array(HEADER);
  private headerUsed = 0;
  private payload = new Uint8Array(0);
  private payloadUsed = 0;
  private parts: Uint8Array[] = [];
  private size = 0;
  private available = WINDOW;
  private receiving = WINDOW;
  private consumed = 0;
  private creditTimer?: ReturnType<typeof setTimeout>;
  private outgoing: Uint8Array[] = [];
  private offset = 0;
  private closed = false;

  constructor(private write: Pipe["write"], private message: (value: unknown) => void) {}

  send(message: object) {
    const bytes = new TextEncoder().encode(JSON.stringify(message));
    if (bytes.length > MAX_RPC) throw Error("RPC message exceeds 16 MiB");
    this.outgoing.push(bytes);
    this.flush();
  }

  private flush() {
    while (!this.closed && this.available && this.outgoing.length) {
      const first = this.outgoing[0];
      const part = first.subarray(this.offset, this.offset + Math.min(FRAGMENT, this.available));
      this.offset += part.length;
      this.available -= part.length;
      const end = this.offset === first.length;
      if (end) {
        this.outgoing.shift();
        this.offset = 0;
      }
      this.write(frame(RPC, end ? END : 0, part));
    }
  }

  receive(bytes: Uint8Array) {
    while (!this.closed && bytes.length) {
      if (this.headerUsed < HEADER) {
        const part = bytes.subarray(0, HEADER - this.headerUsed);
        this.header.set(part, this.headerUsed);
        this.headerUsed += part.length;
        bytes = bytes.subarray(part.length);
        if (this.headerUsed < HEADER) return;
        this.readHeader();
      }
      const part = bytes.subarray(0, this.payload.length - this.payloadUsed);
      this.payload.set(part, this.payloadUsed);
      this.payloadUsed += part.length;
      bytes = bytes.subarray(part.length);
      if (this.payloadUsed === this.payload.length) {
        this.headerUsed = 0;
        this.payloadUsed = 0;
        this.deliver();
      }
    }
  }

  private readHeader() {
    const [version, kind, flags, reserved] = this.header;
    const fields = new DataView(this.header.buffer);
    const length = fields.getUint32(8);
    if (version !== 1 || reserved || fields.getUint32(4) !== 0) throw Error("Invalid control channel frame header");
    if (kind === RPC) {
      if ((flags & ~3) || !length || length > FRAGMENT || length > this.receiving ||
          this.size + length > MAX_RPC) throw Error("Invalid RPC frame length, flags, or credit");
      this.receiving -= length;
    } else if (kind !== CREDIT || flags || length !== 4) {
      throw Error("Invalid control channel frame");
    }
    this.payload = new Uint8Array(length);
  }

  private deliver() {
    if (this.header[1] === CREDIT) {
      const credit = new DataView(this.payload.buffer).getUint32(0);
      if (!credit || this.available + credit > WINDOW) throw Error("Invalid CREDIT frame");
      this.available += credit;
      this.flush();
      return;
    }
    this.parts.push(this.payload);
    this.size += this.payload.length;
    this.consumed += this.payload.length;
    if (this.consumed >= FRAGMENT) this.returnCredit();
    else this.creditTimer ??= setTimeout(() => this.returnCredit(), 10);
    if (this.header[2] & END) {
      const bytes = new Uint8Array(this.size);
      let offset = 0;
      for (const part of this.parts) {
        bytes.set(part, offset);
        offset += part.length;
      }
      this.parts = [];
      this.size = 0;
      this.message(JSON.parse(new TextDecoder("utf-8", { fatal: true }).decode(bytes)));
    }
  }

  private returnCredit() {
    clearTimeout(this.creditTimer);
    this.creditTimer = undefined;
    const bytes = new Uint8Array(4);
    new DataView(bytes.buffer).setUint32(0, this.consumed);
    this.receiving += this.consumed;
    this.consumed = 0;
    this.write(frame(CREDIT, 0, bytes));
  }

  close() {
    this.closed = true;
    clearTimeout(this.creditTimer);
    this.outgoing = [];
    this.parts = [];
  }
}
