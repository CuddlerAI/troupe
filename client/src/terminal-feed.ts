import { PAINT } from "./hc-frames";

export interface Screen {
  write(data: Uint8Array, parsed: () => void): void;
  resize(cols: number, rows: number): void;
}

export interface Transport {
  input(bytes: Uint8Array): void;
  resize(cols: number, rows: number): void;
  focus(on: boolean): void;
  credit(count: number): void;
  resync(): void;
  close(): void;
}

export type Priority = "focused" | "visible" | "hidden";
export type Probe = (chunk: Uint8Array, receivedAt: number, parsedAt: number) => void;

export const ACK_BATCH = 32 * 1024;
export const ACK_DELAY_MS = 25;
const FOCUSED_CHUNK = 64 * 1024;
const ROUND_TARGET_MS = 4;
const ROUND_MIN = 16 * 1024;
const ROUND_MAX = 512 * 1024;
const HIDDEN_SHARE = 0.25;
const RESET = Uint8Array.of(0x1b, 0x63);
const PAINT_END = [0x1b, 0x5b, 0x3f, 0x39, 0x30, 0x30, 0x31];
const RESTORE_MS = 500;

interface Chunk { bytes: Uint8Array; receivedAt: number; credit: boolean }
interface Round { begin(): void; end(): void }

function now() {
  return performance.timeOrigin + performance.now();
}

function ends(bytes: Uint8Array) {
  outer: for (let start = bytes.length - PAINT_END.length; start >= 0; start--) {
    for (let index = 0; index < PAINT_END.length; index++) if (bytes[start + index] !== PAINT_END[index]) continue outer;
    return true;
  }
  return false;
}

export class Feed {
  priority: Priority = "hidden";
  probe?: Probe;
  gapped = false;
  private queue: Chunk[] = [];
  private inflight = new Set<() => void>();
  private repaint?: { cols: number; rows: number };
  private restoring = 0;
  private painting = false;
  private seam = new Uint8Array(0);
  private epoch = 0;
  private writing = 0;
  private parsed = 0;
  private timer?: ReturnType<typeof setTimeout>;
  private closed = false;

  constructor(private scheduler: Scheduler, private screen: Screen, private transport: Transport) {
    scheduler.feeds.add(this);
  }

  get waiting() {
    return this.queue.length > 0;
  }

  get settled() {
    return !this.painting && this.queue.length === 0 && this.inflight.size === 0;
  }

  paint(cols: number, rows: number) {
    this.epoch++;
    this.writing = 0;
    this.parsed = 0;
    clearTimeout(this.timer);
    this.timer = undefined;
    this.queue = [];
    this.gapped = false;
    this.repaint = { cols, rows };
    this.restoring = performance.now() + RESTORE_MS;
    this.painting = true;
    this.seam = new Uint8Array(0);
  }

  push(bytes: Uint8Array, receivedAt: number) {
    if (this.closed) return;
    if (this.repaint) {
      this.screen.resize(this.repaint.cols, this.repaint.rows);
      this.repaint = undefined;
      this.queue.push({ bytes: RESET, receivedAt, credit: false });
    } else if (PAINT.every((byte, index) => bytes[index] === byte)) this.gapped = true;
    this.queue.push({ bytes, receivedAt, credit: true });
    if (this.painting && this.finishes(bytes)) this.painting = false;
    const direct = this.restoring > 0 && this.priority !== "hidden";
    if (!this.painting || performance.now() > this.restoring) this.restoring = 0;
    if (direct) this.take(Infinity);
    else this.pump();
  }

  setPriority(priority: Priority) {
    this.priority = priority;
    this.pump();
  }

  take(limit: number, round?: Round): number {
    let taken = 0;
    while (taken < limit && this.queue.length) {
      const chunk = this.queue[0];
      const room = limit - taken;
      if (chunk.bytes.length <= room) {
        this.queue.shift();
        this.write(chunk, round);
        taken += chunk.bytes.length;
      } else {
        this.queue[0] = { ...chunk, bytes: chunk.bytes.subarray(room) };
        this.write({ ...chunk, bytes: chunk.bytes.subarray(0, room) }, round);
        taken += room;
      }
    }
    return taken;
  }

  close() {
    this.closed = true;
    this.epoch++;
    this.queue = [];
    clearTimeout(this.timer);
    this.scheduler.feeds.delete(this);
    for (const finish of [...this.inflight]) finish();
  }

  private finishes(bytes: Uint8Array) {
    const keep = PAINT_END.length - 1;
    const joint = new Uint8Array(this.seam.length + Math.min(keep, bytes.length));
    joint.set(this.seam);
    joint.set(bytes.subarray(0, keep), this.seam.length);
    this.seam = bytes.length >= keep ? bytes.slice(-keep) : joint.slice(-keep);
    return ends(joint) || ends(bytes);
  }

  private pump() {
    if (this.closed) return;
    if (this.priority !== "focused") return this.scheduler.wake();
    if (!this.writing) this.take(FOCUSED_CHUNK);
  }

  private write(chunk: Chunk, round?: Round) {
    const epoch = this.epoch;
    this.writing++;
    round?.begin();
    const finish = () => {
      if (this.inflight.delete(finish)) round?.end();
    };
    this.inflight.add(finish);
    this.screen.write(chunk.bytes, () => {
      if (epoch === this.epoch) {
        this.writing--;
        this.probe?.(chunk.bytes, chunk.receivedAt, now());
        if (chunk.credit) this.consumed(chunk.bytes.length);
        if (this.priority === "focused" && !this.writing) this.take(FOCUSED_CHUNK);
      }
      finish();
    });
  }

  private consumed(count: number) {
    this.parsed += count;
    if (this.parsed >= ACK_BATCH) return this.acknowledge();
    this.timer ??= setTimeout(() => this.acknowledge(), ACK_DELAY_MS);
  }

  private acknowledge() {
    clearTimeout(this.timer);
    this.timer = undefined;
    if (!this.parsed || this.closed) return;
    this.transport.credit(this.parsed);
    this.parsed = 0;
  }
}

export class Scheduler implements Round {
  readonly feeds = new Set<Feed>();
  budget = 64 * 1024;
  private state: "idle" | "scheduled" | "writing" = "idle";
  private pending = 0;
  private started = 0;
  private turn = 0;

  constructor(private defer: (step: () => void) => void = step => { setTimeout(step, 0); }) {}

  wake() {
    if (this.state !== "idle") return;
    this.state = "scheduled";
    this.defer(() => this.round());
  }

  begin() {
    this.pending++;
  }

  end() {
    if (--this.pending > 0) return;
    const elapsed = performance.now() - this.started;
    if (elapsed > ROUND_TARGET_MS * 2) this.budget = Math.max(ROUND_MIN, this.budget / 2);
    else if (elapsed < ROUND_TARGET_MS) this.budget = Math.min(ROUND_MAX, this.budget * 1.25);
    this.state = "scheduled";
    this.defer(() => this.round());
  }

  private round() {
    const ready = [...this.feeds].filter(feed => feed.priority !== "focused" && feed.waiting);
    if (!ready.length) {
      this.state = "idle";
      return;
    }
    this.state = "writing";
    this.started = performance.now();
    this.turn++;
    const visible = ready.filter(feed => feed.priority === "visible");
    const hidden = ready.filter(feed => feed.priority === "hidden");
    const hiddenBudget = visible.length ? this.budget * HIDDEN_SHARE : this.budget;
    this.begin();
    this.serve(visible, hidden.length ? this.budget - hiddenBudget : this.budget);
    this.serve(hidden, hiddenBudget);
    this.end();
  }

  private serve(feeds: Feed[], budget: number) {
    if (!feeds.length) return;
    const share = Math.max(1024, Math.floor(budget / feeds.length));
    const first = this.turn % feeds.length;
    for (let index = 0; index < feeds.length; index++) feeds[(first + index) % feeds.length].take(share, this);
  }
}
