import assert from "node:assert/strict";
import test from "node:test";
import { PAINT } from "../src/hc-frames";
import type { StreamEvents } from "../src/hc-link";
import { TerminalPool, type PaneSource, type PaneTarget } from "../src/terminal-pool";

function fakeSource() {
  const calls = new Map<string, string[]>();
  const events = new Map<string, StreamEvents>();
  const source: PaneSource = {
    screen: () => ({ write: (_data, parsed) => parsed(), resize() {}, accelerate() {}, dispose() {} }),
    attach: (target, _cols, _rows, _history, stream) => {
      const log: string[] = [];
      calls.set(target.paneId, log);
      events.set(target.paneId, stream);
      return {
        input() {}, resize() {}, credit() {},
        focus: on => { log.push(`focus ${on}`); },
        resync: () => { log.push("resync"); },
        close: () => { log.push("close"); },
      };
    },
  };
  return { source, calls: (paneId: string) => calls.get(paneId)!, events: (paneId: string) => events.get(paneId)! };
}

function pane(paneId: string): PaneTarget {
  return { paneId, hcMachineId: null, hcTerminalId: `term-${paneId}` };
}

function shown(pool: TerminalPool, worktreeId: string, panes: PaneTarget[]) {
  pool.show(worktreeId, panes);
  for (const target of panes) pool.terminal(target.paneId)!.fitted(80, 24);
}

const repaint = Uint8Array.from([...PAINT, 0x41]);

test("Reconnect redrawn hot Panes to recover history on return", () => {
  const { source, calls, events } = fakeSource();
  const pool = new TerminalPool(source);
  shown(pool, "wt:a", [pane("a")]);
  events("a").paint(80, 24);
  events("a").data(Uint8Array.of(0x41), 0);
  shown(pool, "wt:b", [pane("b")]);
  shown(pool, "wt:a", [pane("a")]);
  assert.deepEqual(calls("a"), [], "Keep up-to-date Panes connected");
  shown(pool, "wt:b", [pane("b")]);
  events("a").data(repaint, 0);
  shown(pool, "wt:a", [pane("a")]);
  assert.deepEqual(calls("a"), ["resync"]);
});

test("Reconnect redrawn unmounted visible Panes on display", () => {
  const { source, calls, events } = fakeSource();
  const pool = new TerminalPool(source);
  shown(pool, "wt:a", [pane("a")]);
  events("a").paint(80, 24);
  events("a").data(Uint8Array.of(0x41), 0);
  const terminal = pool.terminal("a")!;
  terminal.setDisplayed(false);
  terminal.setDisplayed(true);
  assert.deepEqual(calls("a"), []);
  terminal.setDisplayed(false);
  events("a").data(repaint, 0);
  terminal.setDisplayed(true);
  assert.deepEqual(calls("a"), ["resync"]);
});

test("Blur focused Pane when switching Worktrees", () => {
  const { source, calls } = fakeSource();
  const pool = new TerminalPool(source);
  shown(pool, "wt:a", [pane("a")]);
  pool.focus("a");
  assert.deepEqual(calls("a"), ["focus true"]);
  shown(pool, "wt:b", [pane("b")]);
  assert.deepEqual(calls("a"), ["focus true", "focus false"]);
  assert.equal(pool.terminal("a")!.focused, false);
});
