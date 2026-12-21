import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import test from "node:test";
import { setTimeout as delay } from "node:timers/promises";
import { checkAttach } from "../../src/pane-streams";
import type { HcLink } from "../../src/hc-link";
import { Capture, connect, dropLine, remoteEnv, request, run, until } from "./fixture";

const flood = "i=0; while [ $i -lt 150 ]; do echo line-$i; i=$((i+1)); done; exec cat";
const ticker = "exec python3.11 -u -c 'import itertools, time\nfor i in itertools.count():\n print(\"tick-%d\" % i)\n time.sleep(0.1)'";

function waitOutputOn(machine: string, address: string, text: RegExp) {
  const terminal = address.split("/").at(-1)!;
  const deadline = Date.now() + 10_000;
  while (!text.test(execFileSync("hc", ["read", terminal, "--lines", "50"], { env: remoteEnv(machine) }).toString())) {
    if (Date.now() > deadline) throw Error(`Timed out waiting for ${text} on ${machine}`);
    Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 20);
  }
}

async function waitScreen(link: HcLink, terminal: string, line: string) {
  const deadline = Date.now() + 10_000;
  while (!(await link.call("terminal.read", { terminal, lines: 0 })).text.split("\n").includes(line)) {
    if (Date.now() > deadline) throw Error(`Timed out waiting for terminal line ${line}`);
    await delay(20);
  }
}

test("Initial Pane frame includes screen and history, ends in mode 9001 and echoes input", async t => {
  const { link } = await connect(t);
  const address = await run(link, "pane:a", flood);
  await waitScreen(link, address, "line-149");
  const seen = new Capture();
  const stream = link.attach(request(address, "pane:a", 50), seen);
  await until(() => seen.text().includes("\x1b[?9001l"), "Initial frame");
  assert.deepEqual(seen.paints, [[80, 24]]);
  const paint = seen.text();
  const firstFrame = paint.slice(0, paint.indexOf("\x1b[?9001l"));
  assert.ok(paint.startsWith("\x18\x1b[!p"));
  assert.match(firstFrame, /line-149/);
  assert.match(firstFrame, /line-80\r\n/);
  assert.doesNotMatch(paint, /line-70\r\n/);
  stream.input(Buffer.from("typed-here\r"));
  await until(() => seen.text().split("typed-here").length === 3, "Echo");
  stream.close();
});

test("Refuse streams with mismatched troupe-pane labels", async t => {
  const { link } = await connect(t);
  const address = await run(link, "pane:a", "echo secret; exec cat");
  const seen = new Capture();
  link.attach(request(address, "pane:other"), seen);
  await until(() => !!seen.end, "Denied");
  assert.deepEqual(seen.end, { reason: "mismatch" });
  assert.equal(seen.bytes, 0);
});

test("Project Shell verifies its own label before accepting input or painting output", async t => {
  const { link } = await connect(t);
  const { address } = await link.call("terminal.run", {
    argv: ["sh", "-c", "echo project-here; exec cat"], size: { cols: 80, rows: 24 }, no_notify: true,
    labels: { "troupe-project-terminal": "pterm:demo", "troupe-project": "project:one" },
  });
  const target = checkAttach({ paneId: "pterm:demo", label: "troupe-project-terminal", hcMachineId: null,
    hcTerminalId: address, cols: 80, rows: 24, history: 0 });
  const seen = new Capture();
  const valid = { ...request(address, target.paneId), label: target.label };
  const stream = link.attach(valid, seen);
  await until(() => seen.text().includes("project-here"));
  stream.input(Buffer.from("from-project\r"));
  await until(() => seen.text().split("from-project").length === 3);
  stream.close();
  for (const wrong of [{ ...valid, paneId: "pterm:wrong" }, request(address, target.paneId)]) {
    const refused = new Capture();
    link.attach(wrong, refused);
    await until(() => !!refused.end);
    assert.deepEqual(refused.end, { reason: "mismatch" });
    assert.equal(refused.bytes, 0);
  }
});

test("Plugin login streams require matching troupe-plugin labels even if the Pane matches", async t => {
  const { link } = await connect(t);
  const { address } = await link.call("terminal.run", {
    argv: ["sh", "-c", "echo login-here; exec cat"], size: { cols: 80, rows: 24 }, labels: { "troupe-plugin": "plugin:linear" }, no_notify: true,
  });
  const seen = new Capture();
  const stream = link.attach({ ...request(address, "plugin:linear"), label: "troupe-plugin" }, seen);
  await until(() => seen.text().includes("login-here"), "Initial frame");
  stream.close();
  for (const wrong of [{ ...request(address, "plugin:other"), label: "troupe-plugin" as const }, request(address, "plugin:linear")]) {
    const refused = new Capture();
    link.attach(wrong, refused);
    await until(() => !!refused.end, "Denied");
    assert.deepEqual(refused.end, { reason: "mismatch" });
    assert.equal(refused.bytes, 0);
  }
});

test("Manager streams and input require a matching troupe-session label even if the Pane matches", async t => {
  const { link } = await connect(t);
  const { address } = await link.call("terminal.run", {
    argv: ["sh", "-c", "echo manager-here; exec cat"], size: { cols: 80, rows: 24 }, labels: { "troupe-session": "session:demo" }, no_notify: true,
  });
  const seen = new Capture();
  const stream = link.attach({ ...request(address, "session:demo"), label: "troupe-session" }, seen);
  await until(() => seen.text().includes("manager-here"), "Initial frame");
  stream.input(Buffer.from("answer-1\r"));
  await until(() => seen.text().split("answer-1").length === 3, "Echo");
  stream.close();
  for (const wrong of [{ ...request(address, "session:other"), label: "troupe-session" as const }, request(address, "session:demo")]) {
    const refused = new Capture();
    link.attach(wrong, refused);
    await until(() => !!refused.end, "Denied");
    assert.deepEqual(refused.end, { reason: "mismatch" });
    assert.equal(refused.bytes, 0);
  }
});

test("hc pauses after 256 KiB and resumes on credit", async t => {
  const { link } = await connect(t);
  const address = await run(link, "pane:a", "exec yes 0123456789012345678901234567890123456789");
  const seen = new Capture();
  const stream = link.attach(request(address, "pane:a"), seen);
  await until(() => seen.bytes >= 256 * 1024, "Full window");
  const stalled = seen.bytes;
  await new Promise(resolve => setTimeout(resolve, 300));
  assert.equal(seen.bytes, stalled);
  assert.ok(stalled <= 256 * 1024 + 16 * 1024);
  stream.credit(64 * 1024);
  await until(() => seen.bytes >= stalled + 48 * 1024, "Resumed sending");
  await new Promise(resolve => setTimeout(resolve, 300));
  assert.ok(seen.bytes <= stalled + 64 * 1024);
  stream.close();
});

test("Local hc reconnect restores screen and history", async t => {
  const { link, states, cut } = await connect(t);
  const address = await run(link, "pane:a", flood);
  await waitScreen(link, address, "line-149");
  const seen = new Capture();
  link.attach(request(address, "pane:a", 3000), seen);
  await until(() => seen.text().includes("\x1b[?9001l"), "Initial frame");
  cut();
  await until(() => seen.paints.length === 2 && seen.text().includes("\x1b[?9001l"), "First frame after reconnect");
  assert.deepEqual(states.slice(-3), ["disconnected", "connecting", "connected"]);
  assert.ok(seen.waits.length >= 1);
  assert.match(seen.text(), /line-0\r\n/);
  assert.match(seen.text(), /line-149/);
});

test("Remote route recovery restores history from the outage", async t => {
  const { link } = await connect(t);
  const address = await run(link, "pane:r", ticker, "worker");
  assert.equal(address.split("/")[0], "worker");
  const seen = new Capture();
  link.attach(request(address, "pane:r", 3000), seen);
  await until(() => /tick-25\r\n/.test(seen.text()), "Output before outage");
  const next = Math.max(...[...seen.text().matchAll(/tick-(\d+)/g)].map(match => Number(match[1]))) + 1;
  dropLine("worker");
  waitOutputOn("worker", address, new RegExp(`tick-${next}\\b`));
  await until(() => seen.paints.length === 2 && seen.text().includes("\x1b[?9001l"), "First frame after route recovery");
  const restored = seen.text();
  const ticks = [...restored.matchAll(/tick-(\d+)/g)].map(match => Number(match[1]));
  assert.equal(ticks[0], 0);
  assert.ok(ticks.length > next, `Worker reached tick-${next} while offline but restored frame ends at tick-${ticks.at(-1)}`);
  assert.deepEqual(ticks, ticks.map((_, index) => index));
  assert.doesNotMatch(restored, /line to worker lost/);
});

test("Terminal stream closes with the program exit code", async t => {
  const { link } = await connect(t);
  const address = await run(link, "pane:a", "read line; exit 3");
  const seen = new Capture();
  const stream = link.attach(request(address, "pane:a"), seen);
  await until(() => seen.paints.length === 1, "Initial frame");
  stream.input(Buffer.from("go\r"));
  await until(() => !!seen.end, "Finished");
  assert.deepEqual(seen.end, { reason: "exited", exitCode: 3 });
});

test("Remote viewer resize updates local rows and columns", async t => {
  const { link } = await connect(t);
  const other = await connect(t);
  const address = await run(link, "pane:a", "exec cat");
  const seen = new Capture();
  link.attach(request(address, "pane:a"), seen);
  await until(() => seen.paints.length === 1, "Initial frame");
  const theirs = new Capture();
  other.link.attach(request(address, "pane:a", 0, 120, 40), theirs);
  await until(() => seen.sizes.some(([cols, rows]) => cols === 120 && rows === 40), "Resize");
  assert.deepEqual(theirs.paints, [[120, 40]]);
});

test("Replay input typed during reconnect", async t => {
  const { link } = await connect(t);
  const address = await run(link, "pane:a", "exec cat");
  const seen = new Capture();
  const stream = link.attach(request(address, "pane:a"), seen);
  await until(() => seen.paints.length === 1, "Initial frame");
  stream.resync();
  stream.input(Buffer.from("typed-while-reattaching\r"));
  await until(() => seen.paints.length === 2 && seen.text().includes("typed-while-reattaching"), "Replayed input echoed");
  stream.close();
});

test("Resend focus to hc after reconnect and release late frames from closed channels", async t => {
  const { link } = await connect(t);
  const address = await run(link, "pane:a", "printf '\\033[?1004h'; exec cat -v");
  const seen = new Capture();
  const stream = link.attach(request(address, "pane:a"), seen);
  await until(() => seen.paints.length === 1, "Initial frame");
  const focusIns = async (count: number) => {
    const deadline = Date.now() + 10_000;
    while ((await link.call("terminal.read", { terminal: address, lines: 0 })).text.split("^[[I").length - 1 < count) {
      if (Date.now() > deadline) throw Error(`Timed out waiting for focus event ${count}`);
      await new Promise(resolve => setTimeout(resolve, 20));
    }
  };
  stream.focus(true);
  await focusIns(1);
  stream.resync();
  await until(() => seen.paints.length === 2, "Reconnected");
  await focusIns(2);
  stream.close();
  await until(() => (link as unknown as { closing: Set<number>; early: Map<number, unknown> }).closing.size === 0, "hc confirmed closure");
  assert.equal((link as unknown as { early: Map<number, unknown> }).early.size, 0);
});
