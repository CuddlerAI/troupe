import assert from "node:assert/strict";
import { spawn, type ChildProcess } from "node:child_process";
import { EventEmitter } from "node:events";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { setTimeout as delay } from "node:timers/promises";
import { startHerdrConnect, withDesktopRelay, type StartConnect } from "../src/relay";
import type { OpenPipe } from "../src/stdio";

const OPEN = 1, STDIN = 2, STDOUT = 3, STDERR = 4, EOF = 5, EXIT = 6, CLOSE = 7, CREDIT = 8;

function frame(kind: number, channel: number, payload: Uint8Array | string = new Uint8Array(0), flags = 0) {
  const body = typeof payload === "string" ? new TextEncoder().encode(payload) : payload;
  const bytes = new Uint8Array(12 + body.length);
  const view = new DataView(bytes.buffer);
  bytes.set([1, kind, flags]);
  view.setUint32(4, channel);
  view.setUint32(8, body.length);
  bytes.set(body, 12);
  return bytes;
}
const u32 = (n: number) => { const b = new Uint8Array(4); new DataView(b.buffer).setUint32(0, n); return b; };

interface Sent { kind: number; channel: number; payload: Uint8Array }

function harness(start: StartConnect, hold = false) {
  const sent: Sent[] = [];
  const held: (() => void)[] = [];
  const rpc: Uint8Array[] = [];
  let inject!: (bytes: Uint8Array) => void;
  const state = { ended: undefined as string | undefined, closed: false };
  const open: OpenPipe = data => {
    inject = data;
    return {
      write: (bytes, written) => {
        const view = new DataView(bytes.buffer, bytes.byteOffset);
        assert.equal(bytes.length, 12 + view.getUint32(8), "relay writes whole frames");
        assert.equal(held.length, 0, "relay waits for each frame to be written");
        sent.push({ kind: bytes[1], channel: view.getUint32(4), payload: bytes.slice(12) });
        if (!written) throw Error("relay passes a written callback");
        if (hold) held.push(written);
        else written();
      },
      close: () => { state.closed = true; },
    };
  };
  const pipe = withDesktopRelay(open, start)(bytes => rpc.push(bytes), reason => { state.ended = reason; });
  const text = (channel: number, kind: number) =>
    Buffer.concat(sent.filter(f => f.channel === channel && f.kind === kind).map(f => Buffer.from(f.payload))).toString();
  const exit = (channel: number) => {
    const found = sent.find(f => f.channel === channel && f.kind === EXIT);
    return found && new DataView(found.payload.buffer).getUint32(0);
  };
  const drain = () => { while (held.length) held.shift()!(); };
  return { pipe, sent, rpc, state, text, exit, drain, send: (bytes: Uint8Array) => inject(bytes) };
}

function fakeChildren() {
  const stream = () => Object.assign(new EventEmitter(), { paused: false, pause() { this.paused = true; }, resume() { this.paused = false; } });
  const children: (EventEmitter & { stdout: ReturnType<typeof stream>; stderr: ReturnType<typeof stream> })[] = [];
  const start: StartConnect = () => {
    const child = Object.assign(new EventEmitter(), {
      stdout: stream(), stderr: stream(), stdin: Object.assign(new EventEmitter(), { write: () => true, end() {} }),
    });
    children.push(child);
    return child as unknown as ChildProcess;
  };
  return { children, start };
}

const label = (f: Sent) => `${["RPC", "OPEN", "STDIN", "STDOUT", "STDERR", "EOF", "EXIT", "CLOSE", "CREDIT"][f.kind]}${f.channel}:${f.payload.length}`;

const sh = (script: string): StartConnect => () => spawn("/bin/sh", ["-c", script], { stdio: "pipe", detached: true });

async function until(what: string, done: () => boolean, ms = 3000) {
  const deadline = Date.now() + ms;
  while (!done()) {
    if (Date.now() > deadline) throw Error(`timed out waiting for ${what}`);
    await delay(10);
  }
}

const alive = (pid: number) => { try { process.kill(pid, 0); return true; } catch { return false; } };

test("channel zero frames pass to the renderer unchanged, split across reads", () => {
  const h = harness(sh("exit 0"));
  const rpc = frame(0, 0, '{"jsonrpc":"2.0"}', 1);
  h.send(rpc.subarray(0, 5));
  h.send(rpc.subarray(5));
  assert.deepEqual(h.rpc.map(b => Buffer.from(b)), [Buffer.from(rpc)]);
  h.pipe.close();
});

test("stdout and stderr stay separate and the exit status follows both streams", async () => {
  const h = harness(sh("printf out; printf err >&2; printf more; exit 7"));
  h.send(frame(OPEN, 1));
  await until("exit", () => h.exit(1) !== undefined);
  assert.equal(h.text(1, STDOUT), "outmore");
  assert.equal(h.text(1, STDERR), "err");
  assert.equal(h.exit(1), 7);
  const last = h.sent.filter(f => f.channel === 1).at(-1);
  assert.equal(last?.kind, EXIT);
  assert.equal(h.sent.filter(f => f.kind === EXIT).length, 1);
  h.send(frame(CLOSE, 1));
  h.send(frame(CREDIT, 1, u32(3)));
  assert.equal(h.state.ended, undefined);
  h.pipe.close();
});

test("input reaches the process, its end closes stdin, and consumed input returns credit", async () => {
  const h = harness(sh("cat; echo done >&2"));
  h.send(frame(OPEN, 1));
  h.send(frame(STDIN, 1, "hello "));
  h.send(frame(STDIN, 1, "world", 2));
  h.send(frame(EOF, 1));
  await until("exit", () => h.exit(1) !== undefined);
  assert.equal(h.text(1, STDOUT), "hello world");
  assert.equal(h.text(1, STDERR), "done\n");
  assert.equal(h.exit(1), 0);
  await until("credit", () => h.sent.some(f => f.kind === CREDIT));
  const credit = h.sent.filter(f => f.kind === CREDIT).reduce((n, f) => n + new DataView(f.payload.buffer).getUint32(0), 0);
  assert.equal(credit, 11);
  h.pipe.close();
});

test("a signal exit is reported as 128 plus the signal number", async () => {
  const h = harness(sh("kill -TERM $$"));
  h.send(frame(OPEN, 1));
  await until("exit", () => h.exit(1) !== undefined);
  assert.equal(h.exit(1), 143);
  h.pipe.close();
});

test("several channels run at once without mixing their output", async () => {
  const h = harness(sh("cat"));
  for (const n of [1, 2, 3]) h.send(frame(OPEN, n));
  for (const n of [3, 1, 2]) h.send(frame(STDIN, n, `channel ${n}`));
  for (const n of [2, 3, 1]) h.send(frame(EOF, n));
  await until("exits", () => [1, 2, 3].every(n => h.exit(n) !== undefined));
  for (const n of [1, 2, 3]) {
    assert.equal(h.text(n, STDOUT), `channel ${n}`);
    assert.equal(h.exit(n), 0);
  }
  h.pipe.close();
});

test("output waits for credit beyond the 64 KiB window", async () => {
  const h = harness(sh("head -c 100000 /dev/zero"));
  h.send(frame(OPEN, 1));
  await until("window filled", () => h.text(1, STDOUT).length === 65536);
  await delay(100);
  assert.equal(h.text(1, STDOUT).length, 65536);
  assert.equal(h.exit(1), undefined);
  h.send(frame(CREDIT, 1, u32(65536)));
  await until("exit", () => h.exit(1) !== undefined);
  assert.equal(h.text(1, STDOUT).length, 100000);
  assert.ok(h.sent.every(f => f.payload.length <= 16384));
  h.pipe.close();
});

test("closing a channel kills its whole process group", async () => {
  const h = harness(sh("sleep 30 & echo $!; wait"));
  h.send(frame(OPEN, 1));
  await until("child pid", () => h.text(1, STDOUT).includes("\n"));
  const pid = Number(h.text(1, STDOUT).trim());
  assert.ok(alive(pid));
  h.send(frame(CLOSE, 1));
  await until("group killed", () => !alive(pid));
  h.send(frame(STDIN, 1, "late"));
  assert.equal(h.state.ended, undefined);
  h.pipe.close();
});

test("losing the control connection kills every relayed process group", async () => {
  let ended!: (reason: string) => void;
  let inject!: (bytes: Uint8Array) => void;
  const open: OpenPipe = (data, end) => { inject = data; ended = end; return { write: () => {}, close: () => {} }; };
  let reason = "";
  withDesktopRelay(open, sh("sleep 30"))(() => {}, r => { reason = r; });
  const pids: number[] = [];
  const start = sh("sleep 30");
  const pipe2 = withDesktopRelay(open, () => { const child = start(); pids.push(child.pid!); return child; })(() => {}, r => { reason = r; });
  inject(frame(OPEN, 1));
  inject(frame(OPEN, 2));
  await until("started", () => pids.length === 2 && pids.every(alive));
  ended("Control plane connection closed");
  assert.equal(reason, "Control plane connection closed");
  await until("groups killed", () => !pids.some(alive));
  pipe2.close();
});

test("protocol errors end the connection", async () => {
  for (const frames of [
    [frame(OPEN, 1, "rm -rf ~")],
    [frame(STDIN, 4, "x")],
    [frame(OPEN, 2), frame(OPEN, 1)],
    [frame(OPEN, 1), frame(OPEN, 1)],
    [frame(OPEN, 1), frame(STDOUT, 1, "x")],
    [frame(OPEN, 1), frame(EOF, 1), frame(STDIN, 1, "x")],
    [frame(OPEN, 1), frame(CREDIT, 1, u32(1))],
  ]) {
    const h = harness(sh("cat"));
    for (const bytes of frames) h.send(bytes);
    assert.ok(h.state.ended, "should end");
    assert.ok(h.state.closed);
    h.pipe.close();
  }
});

test("a desktop without herdr-core answers 255 without an SSH key prompt", async () => {
  const home = mkdtempSync(join(tmpdir(), "troupe-relay-"));
  try {
    const h = harness(() => startHerdrConnect({ HOME: home, PATH: join(home, "bin"), TROUPE_HC_SESSION: "tp-relay-test" }));
    h.send(frame(OPEN, 1));
    await until("exit", () => h.exit(1) !== undefined);
    assert.equal(h.exit(1), 255);
    assert.match(h.text(1, STDERR), /herdr-core is not installed/);
    assert.doesNotMatch(h.text(1, STDERR), /Permission denied/);
    h.pipe.close();
  } finally {
    rmSync(home, { recursive: true, force: true });
  }
});

test("frames go out one at a time: control frames, then channel zero RPC, then output taking turns by channel", () => {
  const { children, start } = fakeChildren();
  const h = harness(start, true);
  h.send(frame(OPEN, 1));
  h.send(frame(OPEN, 2));
  children[0].stdout.emit("data", Buffer.alloc(40000, "a"));
  children[1].stdout.emit("data", Buffer.alloc(40000, "b"));
  children[0].emit("close", 3, null);
  children[1].emit("close", 4, null);
  assert.ok(children[0].stdout.paused && children[1].stdout.paused);
  h.pipe.write(frame(0, 0, '{"a":1}', 1));
  h.pipe.write(frame(CREDIT, 0, u32(10)));
  h.pipe.write(frame(0, 0, '{"b":2}', 1));
  h.drain();
  assert.deepEqual(h.sent.map(label), [
    "STDOUT1:16384", "CREDIT0:4", "RPC0:7", "RPC0:7",
    "STDOUT2:16384", "STDOUT1:16384", "STDOUT2:16384", "STDOUT1:7232", "EXIT1:4", "STDOUT2:7232", "EXIT2:4",
  ]);
  assert.equal(h.exit(1), 3);
  assert.equal(h.exit(2), 4);
  assert.ok(!children[0].stdout.paused && !children[1].stdout.paused);
  h.pipe.close();
});

test("a channel out of credit is skipped while others keep sending", () => {
  const { children, start } = fakeChildren();
  const h = harness(start, true);
  h.send(frame(OPEN, 1));
  h.send(frame(OPEN, 2));
  children[0].stdout.emit("data", Buffer.alloc(70000, "a"));
  children[1].stdout.emit("data", Buffer.alloc(100, "b"));
  h.drain();
  assert.deepEqual(h.sent.map(label), ["STDOUT1:16384", "STDOUT2:100", "STDOUT1:16384", "STDOUT1:16384", "STDOUT1:16384"]);
  children[1].stdout.emit("data", Buffer.alloc(5, "c"));
  h.drain();
  assert.equal(h.sent.at(-1) && label(h.sent.at(-1)!), "STDOUT2:5");
  h.send(frame(CREDIT, 1, u32(10000)));
  h.drain();
  assert.equal(h.sent.at(-1) && label(h.sent.at(-1)!), "STDOUT1:4464");
  h.pipe.close();
});

test("closing a channel drops the frames it still had queued", () => {
  const { children, start } = fakeChildren();
  const h = harness(start, true);
  h.send(frame(OPEN, 1));
  h.send(frame(OPEN, 2));
  children[0].stdout.emit("data", Buffer.alloc(40000, "a"));
  children[1].stdout.emit("data", Buffer.alloc(10, "b"));
  children[0].emit("close", 0, null);
  h.send(frame(CLOSE, 1));
  h.drain();
  assert.deepEqual(h.sent.map(label), ["STDOUT1:16384", "STDOUT2:10"]);
  h.pipe.close();
});
