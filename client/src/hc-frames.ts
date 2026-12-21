export const DATA = 0;
export const CREDIT = 1;
export const CLOSE = 2;
export const RESIZE = 3;
export const FOCUS = 4;
export const HEADER = 9;
export const MAX_PAYLOAD = 16 * 1024 * 1024;
export const PAINT = [0x18, 0x1b, 0x5b, 0x21, 0x70];

export function encodeFrame(channel: number, kind: number, payload: Uint8Array): Uint8Array {
  const bytes = new Uint8Array(HEADER + payload.length);
  const view = new DataView(bytes.buffer);
  view.setUint32(0, channel, true);
  bytes[4] = kind;
  view.setUint32(5, payload.length, true);
  bytes.set(payload, HEADER);
  return bytes;
}

export function u32(value: number): Uint8Array {
  const bytes = new Uint8Array(4);
  new DataView(bytes.buffer).setUint32(0, value, true);
  return bytes;
}

export function size(cols: number, rows: number): Uint8Array {
  const bytes = new Uint8Array(4);
  const view = new DataView(bytes.buffer);
  view.setUint16(0, cols, true);
  view.setUint16(2, rows, true);
  return bytes;
}

export class FrameReader {
  private readonly header = new Uint8Array(HEADER);
  private headerUsed = 0;
  private payload?: Uint8Array;
  private payloadUsed = 0;

  constructor(private readonly frame: (channel: number, kind: number, payload: Uint8Array) => void) {}

  push(bytes: Uint8Array) {
    let offset = 0;
    while (offset < bytes.length) {
      if (!this.payload) {
        const take = Math.min(HEADER - this.headerUsed, bytes.length - offset);
        this.header.set(bytes.subarray(offset, offset + take), this.headerUsed);
        this.headerUsed += take;
        offset += take;
        if (this.headerUsed < HEADER) return;
        const length = new DataView(this.header.buffer).getUint32(5, true);
        if (length > MAX_PAYLOAD) throw Error("hc frame exceeds 16 MiB");
        this.payload = new Uint8Array(length);
        this.payloadUsed = 0;
      }
      const take = Math.min(this.payload.length - this.payloadUsed, bytes.length - offset);
      this.payload.set(bytes.subarray(offset, offset + take), this.payloadUsed);
      this.payloadUsed += take;
      offset += take;
      if (this.payloadUsed < this.payload.length) return;
      const payload = this.payload;
      this.payload = undefined;
      this.headerUsed = 0;
      this.frame(new DataView(this.header.buffer).getUint32(0, true), this.header[4], payload);
    }
  }
}
