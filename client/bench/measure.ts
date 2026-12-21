import { DATA, HEADER } from "../src/hc-frames";
import type { OpenPipe } from "../src/stdio";

export const LOST_MS = 2000;
const KEY = 0x78;
export const ECHO_LIMIT_MS = 16;
export const COLD_LIMIT_MS = 200;

export const flood = `import itertools, os, select, tty
tty.setraw(0)
cols, rows = os.get_terminal_size(1)
typed = 0
for frame in itertools.count():
    if select.select([0], [], [], 0)[0]:
        typed += len(os.read(0, 4096))
    lines = ["%08d %s" % (frame + i, "x" * (cols - 10)) for i in range(rows - 1)]
    os.write(1, ("\\x1b[H" + "\\r\\n".join(lines) + "\\r\\n> typed #%d#\\x1b[K" % typed).encode())
`;

export function fill(name: string, lines: number) {
  return `i=0; while [ $i -lt ${lines} ]; do echo "${name} $i ${"h".repeat(60)}"; i=$((i+1)); done; exec cat`;
}

export function option(name: string, fallback: string) {
  const prefix = `--${name}=`;
  return process.argv.find(arg => arg.startsWith(prefix))?.slice(prefix.length) ?? fallback;
}

export function now() {
  return performance.timeOrigin + performance.now();
}

export function delay(ms: number) {
  return new Promise<void>(resolve => setTimeout(resolve, ms));
}

export async function until(done: () => boolean, what: string, ms = 20_000) {
  const deadline = Date.now() + ms;
  while (!done()) {
    if (Date.now() > deadline) throw Error(`Timed out waiting for ${what}`);
    await delay(1);
  }
}

function percentile(values: number[], p: number) {
  const sorted = [...values].sort((a, b) => a - b);
  return sorted[Math.min(sorted.length - 1, Math.ceil(sorted.length * p) - 1)];
}

export function summary(values: number[]) {
  const round = (value: number) => Math.round(value * 100) / 100;
  return { p50: round(percentile(values, 0.5)), p95: round(percentile(values, 0.95)), max: round(Math.max(...values)) };
}

function contains(text: Uint8Array, marker: Uint8Array) {
  outer: for (let start = 0; start + marker.length <= text.length; start++) {
    for (let index = 0; index < marker.length; index++) if (text[start + index] !== marker[index]) continue outer;
    return true;
  }
  return false;
}

export function tapKeys(open: OpenPipe, written: (at: number) => void): OpenPipe {
  return (data, ended) => {
    const pipe = open(data, ended);
    return {
      write(bytes) {
        pipe.write(bytes);
        if (bytes.length === HEADER + 1 && bytes[4] === DATA && bytes[HEADER] === KEY) written(now());
      },
      close: () => pipe.close(),
    };
  };
}

export class TimerStall {
  private last = now();
  private worst = 0;

  constructor() {
    setInterval(() => {
      const at = now();
      this.worst = Math.max(this.worst, at - this.last);
      this.last = at;
    }, 1).unref();
  }

  reset() {
    this.worst = 0;
    this.last = now();
  }

  max() {
    return this.worst;
  }
}

export interface KeyTrace { writtenAt?: number; stalls: number[] }
export interface Typing {
  begin(): void | Promise<void>;
  type(bytes: Uint8Array): void;
  watch(seen: (chunk: Uint8Array, receivedAt: number, parsedAt: number) => boolean): void;
  end(): KeyTrace | Promise<KeyTrace>;
}

export class Keys {
  constructor(private count: number, public typed = 0, private warmMs = 2000) {}

  async run(typing: Typing) {
    let marker = new Uint8Array(0);
    let tail = new Uint8Array(0);
    let seen: { receivedAt: number; parsedAt: number } | undefined;
    typing.watch((chunk, receivedAt, parsedAt) => {
      if (!marker.length || seen) return false;
      const text = new Uint8Array(tail.length + chunk.length);
      text.set(tail);
      text.set(chunk, tail.length);
      tail = text.subarray(Math.max(0, text.length - marker.length));
      if (!contains(text, marker)) return false;
      seen = { receivedAt, parsedAt };
      return true;
    });
    await delay(this.warmMs);
    const hits: { own: number; key: number; echo: number; hc: number; stalls: number[]; parsedAt: number }[] = [];
    const totals: number[] = [];
    for (let key = 0; key < this.count; key++) {
      marker = new TextEncoder().encode(`#${++this.typed}#`);
      tail = new Uint8Array(0);
      seen = undefined;
      await typing.begin();
      const pressed = now();
      typing.type(Uint8Array.of(KEY));
      while (!seen && now() < pressed + LOST_MS) await delay(1);
      const hit = seen as { receivedAt: number; parsedAt: number } | undefined;
      const { writtenAt, stalls } = await typing.end();
      if (hit && writtenAt === undefined) throw Error("Echo received without corresponding key frame written to hc");
      if (hit && writtenAt !== undefined) {
        const parts = { key: writtenAt - pressed, echo: hit.parsedAt - hit.receivedAt, hc: hit.receivedAt - writtenAt };
        if (parts.key < -1 || parts.hc < -1) throw Error(`Inconsistent timestamps: key ${parts.key} ms, hc ${parts.hc} ms`);
        hits.push({ ...parts, stalls, parsedAt: hit.parsedAt, own: parts.key + parts.echo + stalls.reduce((sum, stall) => sum + stall, 0) });
        totals.push(hit.parsedAt - pressed);
      } else totals.push(LOST_MS);
      await delay(30 + Math.random() * 40);
    }
    const lost = this.count - hits.length;
    const of = (pick: (hit: typeof hits[number]) => number) => summary(hits.map(pick));
    return {
      keys: this.count, lost, hits, totals,
      own: summary([...hits.map(hit => hit.own), ...Array<number>(lost).fill(LOST_MS)]),
      endToEnd: summary(totals),
      parts: { key: of(hit => hit.key), echo: of(hit => hit.echo), hc: of(hit => hit.hc), stalls: (hits[0]?.stalls ?? []).map((_, index) => of(hit => hit.stalls[index])) },
    };
  }
}
