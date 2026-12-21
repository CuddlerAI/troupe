import { now } from "./measure";

const HEADER = 12;
export const RPC = 0, OPEN = 1, STDIN = 2, STDOUT = 3, STDERR = 4, CREDIT = 8, END = 1;

export function frame(kind: number, channel: number, payload: Uint8Array = new Uint8Array(0), flags = 0) {
  const bytes = new Uint8Array(HEADER + payload.length);
  const view = new DataView(bytes.buffer);
  bytes.set([1, kind, flags]);
  view.setUint32(4, channel);
  view.setUint32(8, payload.length);
  bytes.set(payload, HEADER);
  return bytes;
}

export const u32 = (value: number) => { const bytes = new Uint8Array(4); new DataView(bytes.buffer).setUint32(0, value); return bytes; };
export const json = (value: unknown) => frame(RPC, 0, new TextEncoder().encode(JSON.stringify(value)), END);

export class Frames {
  private buffer = new Uint8Array(0);

  constructor(private each: (kind: number, channel: number, payload: Uint8Array) => void) {}

  push(bytes: Uint8Array) {
    const joined = new Uint8Array(this.buffer.length + bytes.length);
    joined.set(this.buffer);
    joined.set(bytes, this.buffer.length);
    let offset = 0;
    while (joined.length - offset >= HEADER) {
      const view = new DataView(joined.buffer, offset);
      const size = view.getUint32(8);
      if (joined.length - offset < HEADER + size) break;
      this.each(joined[offset + 1], view.getUint32(4), joined.slice(offset + HEADER, offset + HEADER + size));
      offset += HEADER + size;
    }
    this.buffer = joined.slice(offset);
  }
}

export class Peer {
  private bulk = 0;
  private echo?: { channel: number; marker: string; text: string; sentAt: number; id: number };
  readonly frames = new Frames((kind, channel, payload) => this.receive(kind, channel, payload));

  constructor(private send: (bytes: Uint8Array) => void) {}

  private receive(kind: number, channel: number, payload: Uint8Array) {
    if (kind === STDOUT || kind === STDERR) {
      this.send(frame(CREDIT, channel, u32(payload.length)));
      const echo = this.echo;
      if (echo?.channel !== channel) {
        this.bulk += payload.length;
        return;
      }
      echo.text = (echo.text + new TextDecoder().decode(payload)).slice(-64);
      if (!echo.text.includes(echo.marker)) return;
      this.echo = undefined;
      this.send(json({ id: echo.id, ms: now() - echo.sentAt }));
    } else if (kind === RPC) {
      this.send(frame(CREDIT, 0, u32(payload.length)));
      const request = JSON.parse(new TextDecoder().decode(payload));
      if (request.open) for (let channel = 1; channel <= request.open; channel++) this.send(frame(OPEN, channel));
      if (request.probe === "rpc") this.send(json({ id: request.id }));
      if (request.probe === "echo") {
        this.echo = { channel: request.channel, marker: `#${request.id}#`, text: "", sentAt: now(), id: request.id };
        this.send(frame(STDIN, request.channel, new TextEncoder().encode(this.echo.marker)));
      }
      if (request.stats) this.send(json({ id: request.id, bulk: this.bulk, at: now() }));
    }
  }
}

if (require.main === module) {
  const rate = Number(process.argv[2]);
  const peer = new Peer(bytes => process.stdout.write(bytes));
  const stdin = process.stdin;
  let last = now();
  const pace = () => {
    const at = now();
    let budget = Math.floor(((at - last) * rate) / 1000);
    last = at;
    while (budget > 0 && stdin.readableLength > 0) {
      const chunk: Buffer | null = stdin.read(Math.min(budget, stdin.readableLength));
      if (!chunk) break;
      budget -= chunk.length;
      peer.frames.push(chunk);
    }
    setTimeout(pace, 1);
  };
  stdin.once("end", () => process.exit(0));
  stdin.on("readable", () => {});
  pace();
}
