import assert from "node:assert/strict";
import { setTimeout as delay } from "node:timers/promises";
import test from "node:test";
import { PAINT } from "../src/hc-frames";
import { ACK_BATCH, ACK_DELAY_MS, Feed, Scheduler, type Priority } from "../src/terminal-feed";

function setup() {
  const steps: (() => void)[] = [];
  const scheduler = new Scheduler(step => { steps.push(step); });
  function feed(priority: Priority) {
    const writes: { data: Uint8Array; parsed(): void }[] = [];
    const sizes: [number, number][] = [];
    const credits: number[] = [];
    const feed = new Feed(scheduler, {
      write: (data, parsed) => { writes.push({ data, parsed }); },
      resize: (cols, rows) => { sizes.push([cols, rows]); },
    }, { input() {}, resize() {}, focus() {}, resync() {}, close() {}, credit: count => { credits.push(count); } });
    feed.setPriority(priority);
    const finish = () => { for (const write of writes.splice(0)) write.parsed(); };
    return { feed, writes, sizes, credits, finish, written: () => writes.reduce((total, write) => total + write.data.length, 0) };
  }
  return { scheduler, feed, round: () => steps.shift()?.() };
}

const bytes = (length: number) => new Uint8Array(length).fill(0x61);

test("Return credit after parsing 32 KiB or waiting 25 ms", async () => {
  const { feed } = setup();
  const pane = feed("focused");
  pane.feed.push(bytes(20 * 1024), 0);
  pane.finish();
  assert.deepEqual(pane.credits, []);
  pane.feed.push(bytes(20 * 1024), 0);
  assert.deepEqual(pane.credits, []);
  pane.finish();
  assert.deepEqual(pane.credits, [40 * 1024]);
  assert.ok(40 * 1024 >= ACK_BATCH);
  pane.feed.push(bytes(100), 0);
  pane.finish();
  assert.deepEqual(pane.credits, [40 * 1024]);
  await delay(ACK_DELAY_MS + 15);
  assert.deepEqual(pane.credits, [40 * 1024, 100]);
});

test("Write focused bytes immediately and batch background work within budget", () => {
  const { scheduler, feed, round } = setup();
  const focused = feed("focused");
  const noisy = [feed("visible"), feed("visible")];
  focused.feed.push(bytes(500), 0);
  assert.equal(focused.written(), 500);
  for (const pane of noisy) pane.feed.push(bytes(1024 * 1024), 0);
  assert.equal(noisy[0].written() + noisy[1].written(), 0);
  round();
  assert.equal(noisy[0].written(), scheduler.budget / 2);
  assert.equal(noisy[1].written(), scheduler.budget / 2);
  focused.finish();
  focused.feed.push(bytes(700), 0);
  assert.equal(focused.written(), 700);
});

test("Finish parsing background frame before next batch", () => {
  const { feed, round } = setup();
  const pane = feed("visible");
  pane.feed.push(bytes(1024 * 1024), 0);
  round();
  const first = pane.written();
  round();
  assert.equal(pane.written(), first);
  pane.finish();
  round();
  assert.ok(pane.written() > 0);
});

test("Limit hidden hot terminals to a quarter while visible Panes stream", () => {
  const { scheduler, feed, round } = setup();
  const visible = feed("visible");
  const hidden = feed("hidden");
  visible.feed.push(bytes(1024 * 1024), 0);
  hidden.feed.push(bytes(1024 * 1024), 0);
  round();
  assert.equal(visible.written(), scheduler.budget * 0.75);
  assert.equal(hidden.written(), scheduler.budget * 0.25);
});

test("Clear screen on reconnect and discard pending credit from old screen", () => {
  const { feed } = setup();
  const pane = feed("focused");
  pane.feed.push(bytes(40 * 1024), 0);
  const stale = pane.writes.splice(0);
  pane.feed.paint(120, 40);
  pane.feed.push(bytes(10), 0);
  assert.deepEqual(pane.sizes, [[120, 40]]);
  assert.deepEqual([...pane.writes[0].data], [0x1b, 0x63]);
  assert.equal(pane.writes[1].data.length, 10);
  for (const write of stale) write.parsed();
  assert.deepEqual(pane.credits, []);
});

test("Record screen gap on midstream hc redraw", () => {
  const { feed } = setup();
  const pane = feed("hidden");
  pane.feed.paint(80, 24);
  pane.feed.push(Uint8Array.from([...PAINT, 0x61]), 0);
  assert.equal(pane.feed.gapped, false);
  pane.feed.push(Uint8Array.from([...PAINT, 0x62]), 0);
  assert.equal(pane.feed.gapped, true);
  pane.feed.paint(80, 24);
  assert.equal(pane.feed.gapped, false);
});

test("Write initial full screen immediately then resume batching", () => {
  const { feed, round } = setup();
  const pane = feed("visible");
  pane.feed.paint(80, 24);
  pane.feed.push(bytes(300 * 1024), 0);
  pane.feed.push(Uint8Array.from([...bytes(100 * 1024), 0x1b, 0x5b, 0x3f, 0x39, 0x30, 0x30, 0x31, 0x6c]), 0);
  assert.equal(pane.written(), 2 + 400 * 1024 + 8);
  pane.finish();
  pane.feed.push(bytes(1024 * 1024), 0);
  assert.equal(pane.written(), 0);
  round();
  assert.ok(pane.written() > 0 && pane.written() < 1024 * 1024);
});

test("Batch full screens when hidden hot terminals reconnect", () => {
  const { feed, round } = setup();
  const pane = feed("hidden");
  pane.feed.paint(80, 24);
  pane.feed.push(bytes(300 * 1024), 0);
  assert.equal(pane.written(), 0);
  round();
  assert.ok(pane.written() > 0 && pane.written() < 300 * 1024);
});

test("Finish recovery after parsing the full screen including split end markers", () => {
  const { feed } = setup();
  const pane = feed("visible");
  pane.feed.paint(80, 24);
  assert.equal(pane.feed.settled, false);
  pane.feed.push(Uint8Array.from([...bytes(100), 0x1b, 0x5b, 0x3f]), 0);
  pane.finish();
  assert.equal(pane.feed.settled, false);
  pane.feed.push(Uint8Array.from([0x39, 0x30, 0x30, 0x31, 0x6c]), 0);
  assert.equal(pane.feed.settled, false);
  pane.finish();
  assert.equal(pane.feed.settled, true);
});
