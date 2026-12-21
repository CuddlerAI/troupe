import { spawn, type ChildProcess } from "node:child_process";
import { writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { processPipe } from "../src/process-pipe";
import type { OpenPipe } from "../src/stdio";
import { delay, now, option, summary } from "./measure";
import { Frames, json, Peer, RPC } from "./relay-peer";

type Relay = (open: OpenPipe, start: () => ChildProcess) => OpenPipe;
const { withDesktopRelay } = require(resolve(option("relay", join(__dirname, "../src/relay")))) as { withDesktopRelay: Relay };
const RATE = Number(option("rate", String(1024 * 1024)));
const PROBES = Number(option("probes", "100"));
const JSON_OUT = option("json", "");

const links: Record<string, () => OpenPipe> = {
  pipe: () => processPipe([process.execPath, join(__dirname, "relay-peer.js"), String(RATE)], "Throttled peer"),
  sink: () => (data, ended) => {
    const queue: { bytes: Uint8Array; done?: () => void }[] = [];
    let sent = 0;
    let last = now();
    let closed = false;
    const peer = new Peer(bytes => queueMicrotask(() => { if (!closed) data(bytes); }));
    const tick = () => {
      if (closed) return;
      const at = now();
      let budget = ((at - last) * RATE) / 1000;
      last = at;
      while (queue.length && budget > 0) {
        const head = queue[0];
        const step = Math.min(budget, head.bytes.length - sent);
        sent += step;
        budget -= step;
        if (sent < head.bytes.length) break;
        queue.shift();
        sent = 0;
        head.done?.();
        peer.frames.push(head.bytes);
      }
      setTimeout(tick, 1);
    };
    tick();
    return {
      write: (bytes: Uint8Array, done?: () => void) => { if (!closed) queue.push({ bytes, done }); },
      close: () => { closed = true; ended("closed"); },
    };
  },
};

async function scenario(link: OpenPipe, bulk: number) {
  let started = 0;
  const start = () => spawn("/bin/sh", ["-c", ++started <= bulk ? "exec cat /dev/zero" : "exec cat"], { stdio: "pipe", detached: true });
  const waiting = new Map<number, (reply: { ms?: number; bulk?: number; at?: number }) => void>();
  let ended = "";
  const replies = new Frames((kind, channel, payload) => {
    if (kind !== RPC || channel !== 0) return;
    const reply = JSON.parse(new TextDecoder().decode(payload));
    waiting.get(reply.id)?.(reply);
    waiting.delete(reply.id);
  });
  const pipe = withDesktopRelay(link, start)(bytes => replies.push(bytes), reason => { ended = reason; });
  let next = 0;
  const call = (request: object) => new Promise<{ ms?: number; bulk?: number; at?: number }>((done, fail) => {
    const id = ++next;
    const timer = setTimeout(() => fail(Error(`Timed out waiting for reply ${id}${ended && ": " + ended}`)), 10_000);
    waiting.set(id, reply => { clearTimeout(timer); done(reply); });
    pipe.write(json({ ...request, id }));
  });
  const channel = bulk + 1;
  try {
    pipe.write(json({ open: channel }));
    await call({ probe: "echo", channel });
    await delay(500);
    const before = await call({ stats: true });
    const echo: number[] = [];
    for (let probe = 0; probe < PROBES; probe++) {
      echo.push((await call({ probe: "echo", channel })).ms!);
      await delay(10 + Math.random() * 20);
    }
    const rpc: number[] = [];
    for (let probe = 0; probe < PROBES; probe++) {
      const sentAt = now();
      await call({ probe: "rpc" });
      rpc.push(now() - sentAt);
      await delay(10 + Math.random() * 20);
    }
    const after = await call({ stats: true });
    const mibps = Math.round(((after.bulk! - before.bulk!) / ((after.at! - before.at!) / 1000) / 1048576) * 100) / 100;
    return { echo: summary(echo), rpc: summary(rpc), bulkMiBps: mibps };
  } finally {
    pipe.close();
    await delay(200);
  }
}

async function main() {
  const results = [];
  for (const name of option("links", "pipe,sink").split(",")) {
    for (const bulk of option("bulk", "0,1,2").split(",").map(Number)) {
      const result = { link: name, bulk, ...(await scenario(links[name](), bulk)) };
      console.log(`${name} with ${bulk} saturated channels. Echo P50 ${result.echo.p50} ms / P95 ${result.echo.p95} ms. RPC round trip P50 ${result.rpc.p50} ms / P95 ${result.rpc.p95} ms. Total throughput ${result.bulkMiBps} MiB/s`);
      results.push(result);
    }
  }
  if (JSON_OUT) writeFileSync(JSON_OUT, JSON.stringify({ rate: RATE, probes: PROBES, results }, null, 2));
  process.exit(0);
}

void main().catch(error => { console.error(error); process.exit(1); });
