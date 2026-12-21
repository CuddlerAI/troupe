import assert from "node:assert/strict";
import test from "node:test";
import { Keys, TimerStall, delay, now, tapKeys, type Typing } from "../bench/measure";
import { DATA, FOCUS, encodeFrame } from "../src/hc-frames";

function typing(late: { write?: number; parse?: number; block?: number }) {
  let writtenAt: number | undefined;
  let stalled = 0;
  let watch: Parameters<Typing["watch"]>[0] = () => false;
  let typed = 0;
  const pipe = tapKeys(() => ({
    write(bytes) {
      if (bytes[4] !== DATA) return;
      const marker = new TextEncoder().encode(`#${++typed}#`);
      void delay(5).then(async () => {
        const receivedAt = now();
        await delay(late.parse ?? 0);
        watch(marker, receivedAt, now());
      });
    },
    close() {},
  }), at => { writtenAt = at; })(() => {}, () => {});
  const run: Typing = {
    begin() {
      writtenAt = undefined;
      stalled = 0;
    },
    type(bytes) {
      pipe.write(encodeFrame(7, FOCUS, Uint8Array.of(1)));
      stalled = late.block ?? 0;
      void delay(late.write ?? 0).then(() => pipe.write(encodeFrame(7, DATA, bytes)));
    },
    watch(seen) { watch = seen; },
    end: () => ({ writtenAt, stalls: [stalled] }),
  };
  return run;
}

test("Echo benchmark includes late key writes, late echo parsing and event loop stalls", async () => {
  const measure = async (late: Parameters<typeof typing>[0]) => (await new Keys(5, 0, 0).run(typing(late)));
  const base = await measure({});
  assert.equal(base.lost, 0);
  for (const late of [{ write: 20 }, { parse: 20 }, { block: 20 }]) {
    const slow = await measure(late);
    assert.equal(slow.lost, 0);
    assert.ok(slow.own.p50 >= 19, `${JSON.stringify(late)} took ${slow.own.p50} ms`);
  }
  const written = await measure({ write: 20 });
  assert.ok(written.parts.key.p50 >= 19 && written.parts.stalls[0].p50 === 0);
  const parsed = await measure({ parse: 20 });
  assert.ok(parsed.parts.echo.p50 >= 19);
});

test("Echo benchmark uses only the matching key frame write time", () => {
  const seen: number[] = [];
  const pipe = tapKeys(() => ({ write() {}, close() {} }), at => seen.push(at))(() => {}, () => {});
  pipe.write(encodeFrame(7, FOCUS, Uint8Array.of(0x78)));
  pipe.write(encodeFrame(7, DATA, Uint8Array.of(0x78, 0x78)));
  pipe.write(encodeFrame(0, DATA, new TextEncoder().encode("{}")));
  assert.equal(seen.length, 0);
  pipe.write(encodeFrame(7, DATA, Uint8Array.of(0x78)));
  assert.equal(seen.length, 1);
});

test("Echo benchmark captures stalls immediately after reset", async () => {
  const stall = new TimerStall();
  await delay(10);
  stall.reset();
  const until = performance.now() + 20;
  while (performance.now() < until);
  await delay(5);
  assert.ok(stall.max() >= 20, `Measured ${stall.max()} ms`);
  stall.reset();
  assert.equal(stall.max(), 0);
});
