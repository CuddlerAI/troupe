import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import test from "node:test";
import { WEBGL_CONTEXTS } from "../../src/terminal-tiers";
import { TerminalPool, type PaneTarget } from "../../src/terminal-pool";
import { connect, run, until } from "./fixture";
import { headlessSource } from "./headless";

const lines = "i=0; while [ $i -lt 150 ]; do echo line-$i; i=$((i+1)); done; exec cat";

function target(paneId: string, hcTerminalId: string): PaneTarget {
  return { paneId, hcMachineId: null, hcTerminalId };
}

function assertScreen(viewport: string[], read: string) {
  assert.ok(viewport.length >= 23);
  assert.deepEqual(viewport, read.replace(/\n+$/, "").split("\n").slice(-viewport.length));
}

function live(pool: TerminalPool, ...panes: string[]) {
  return until(() => panes.every(pane => pool.terminal(pane)?.status.kind === "live" && pool.terminal(pane)!.feed!.settled), "Screen attached");
}

test("Only hc answers terminal probes", async t => {
  const { link } = await connect(t);
  const out = join(process.env.HOME!, "replies.txt");
  const probe = [
    "import os, select, sys, termios, time, tty",
    "old = termios.tcgetattr(0); tty.setraw(0)",
    "time.sleep(0.6)",
    "seen = []",
    "for query in (b'\\x1b[c', b'\\x1b[>c', b'\\x1b[5n', b'\\x1b[6n', b'\\x1b[?25$p', b'\\x1b]10;?\\x07', b'\\x1b]11;?\\x07'):",
    "    os.write(1, query); time.sleep(0.3); reply = b''",
    "    while select.select([0], [], [], 0.05)[0]: reply += os.read(0, 4096)",
    "    seen.append(repr(reply))",
    "termios.tcsetattr(0, termios.TCSADRAIN, old)",
    `open(${JSON.stringify(out)}, 'w').write('\\n'.join(seen))`,
    "time.sleep(30)",
  ].join("\n");
  const address = await link.call("terminal.run", {
    argv: ["python3.11", "-c", probe], size: { cols: 80, rows: 24 }, labels: { "troupe-pane": "pane:q" }, no_notify: true,
  }).then(result => result.address);
  const { source } = headlessSource(link);
  const pool = new TerminalPool(source);
  t.after(() => pool.keep(new Set()));
  pool.show("wt:q", [target("pane:q", address)]);
  pool.terminal("pane:q")!.fitted(80, 24);
  let replies: string[] = [];
  await until(() => {
    try { replies = readFileSync(out, "utf8").split("\n"); } catch { return false; }
    return replies.length === 7;
  }, "All responses received");
  assert.deepEqual(replies, [
    "b'\\x1b[?62;22c'", "b'\\x1b[>1;10;0c'", "b'\\x1b[0n'", "b'\\x1b[1;1R'", "b'\\x1b[?25;1$y'",
    "b'\\x1b]10;rgb:ffff/ffff/ffff\\x07'", "b'\\x1b]11;rgb:2828/2c2c/3434\\x07'",
  ]);
});

test("Hidden hot Worktrees continue receiving frames and return without reconnecting", async t => {
  const { link } = await connect(t);
  const a = await run(link, "pane:a", lines);
  const b = await run(link, "pane:b", "echo other; exec cat");
  const { source, screen, attaches } = headlessSource(link);
  const pool = new TerminalPool(source);
  t.after(() => pool.keep(new Set()));
  pool.show("wt:a", [target("pane:a", a)]);
  pool.terminal("pane:a")!.fitted(80, 24);
  await live(pool, "pane:a");
  pool.show("wt:b", [target("pane:b", b)]);
  pool.terminal("pane:b")!.fitted(80, 24);
  await live(pool, "pane:b");
  assert.equal(pool.terminal("pane:a")!.tier, "hot");
  await link.call("terminal.send", { terminal: a, text: "typed-while-hidden" });
  await until(() => screen("pane:a").viewport().filter(line => line === "typed-while-hidden").length === 2, "Output while hidden");
  const read = await link.call("terminal.read", { terminal: a, lines: 0 });
  pool.show("wt:a", [target("pane:a", a)]);
  assert.equal(pool.terminal("pane:a")!.tier, "visible");
  assert.equal(attaches(), 2);
  assertScreen(screen("pane:a").viewport(), read.text);
});

test("Cold Worktrees reconnect and restore screen and history", async t => {
  const { link } = await connect(t);
  const a = await run(link, "pane:a", lines);
  const b = await run(link, "pane:b", "echo other; exec cat");
  const { source, screen } = headlessSource(link);
  const pool = new TerminalPool(source, undefined, { webgl: WEBGL_CONTEXTS, hot: 0 });
  t.after(() => pool.keep(new Set()));
  pool.show("wt:a", [target("pane:a", a)]);
  pool.terminal("pane:a")!.fitted(80, 24);
  await live(pool, "pane:a");
  const first = screen("pane:a");
  pool.show("wt:b", [target("pane:b", b)]);
  assert.ok(!pool.terminal("pane:a"));
  assert.equal(first.disposed, true);
  pool.show("wt:a", [target("pane:a", a)]);
  pool.terminal("pane:a")!.fitted(80, 24);
  await live(pool, "pane:a");
  const restored = screen("pane:a");
  assert.notEqual(restored, first);
  const read = await link.call("terminal.read", { terminal: a, lines: 0 });
  assertScreen(restored.viewport(), read.text);
  assert.deepEqual(restored.lines().filter(Boolean), Array.from({ length: 150 }, (_, index) => `line-${index}`));
});

test("Follow remote resize and restore local size on focus", async t => {
  const { link } = await connect(t);
  const other = await connect(t);
  const a = await run(link, "pane:a", "exec cat");
  const mine = headlessSource(link);
  const pool = new TerminalPool(mine.source);
  t.after(() => pool.keep(new Set()));
  pool.show("wt:a", [target("pane:a", a)]);
  pool.terminal("pane:a")!.fitted(80, 24);
  await live(pool, "pane:a");
  const theirs = headlessSource(other.link);
  const theirPool = new TerminalPool(theirs.source);
  t.after(() => theirPool.keep(new Set()));
  theirPool.show("wt:a", [target("pane:a", a)]);
  theirPool.terminal("pane:a")!.fitted(120, 40);
  await until(() => mine.screen("pane:a").terminal.cols === 120 && mine.screen("pane:a").terminal.rows === 40, "Follow remote size");
  pool.focus("pane:a");
  await until(() => theirs.screen("pane:a").terminal.cols === 80 && theirs.screen("pane:a").terminal.rows === 24, "Peer follows back");
  assert.equal((await link.call("terminal.get", { terminal: a })).cols, 80);
});

test("Release removed Worktree terminals immediately and free hot capacity", async t => {
  const { link } = await connect(t);
  const a = await run(link, "pane:a", "echo gone-soon; exec cat");
  const b = await run(link, "pane:b", "echo stays; exec cat");
  const { source, screen } = headlessSource(link);
  const pool = new TerminalPool(source);
  t.after(() => pool.keep(new Set()));
  pool.show("wt:a", [target("pane:a", a)]);
  pool.terminal("pane:a")!.fitted(80, 24);
  await live(pool, "pane:a");
  pool.show("wt:b", [target("pane:b", b)]);
  pool.terminal("pane:b")!.fitted(80, 24);
  await live(pool, "pane:b");
  const hidden = screen("pane:a");
  pool.keep(new Set(["wt:b"]));
  assert.ok(!pool.terminal("pane:a"));
  assert.equal(hidden.disposed, true);
  assert.equal(pool.terminal("pane:b")!.tier, "visible");
});
