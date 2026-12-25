import "./dom";
import assert from "node:assert/strict";
import test, { type TestContext } from "node:test";
import { SearchAddon } from "@xterm/addon-search";
import { TerminalPool } from "../src/terminal-pool";
import { XtermScreen } from "../src/xterm-screen";

function terminalFixture(t: TestContext) {
  Object.assign(globalThis, { ResizeObserver: window.ResizeObserver });
  t.after(() => { Reflect.deleteProperty(globalThis, "ResizeObserver"); });
  const style = document.documentElement.style;
  style.setProperty("--terminal-find-current", "#61420b");
  style.setProperty("--terminal-selection", "#3e5072");
  const pool = new TerminalPool({
    screen: pane => new XtermScreen(pane),
    attach: () => { throw Error("No live transport needed"); },
  });
  pool.show("work", [{ paneId: "rd", hcMachineId: null, hcTerminalId: "test" }]);
  t.after(() => pool.keep(new Set()));
  const screen = pool.terminal("rd")!.screen as XtermScreen;
  const terminal = screen.terminal;
  let selection: ReturnType<typeof terminal.getSelectionPosition>;
  t.mock.method(terminal, "select", (x: number, y: number, length: number) => {
    selection = { start: { x, y }, end: { x: x + length, y } };
  });
  t.mock.method(terminal, "clearSelection", () => { selection = undefined; });
  t.mock.method(terminal, "getSelectionPosition", () => selection);
  return { screen, terminal };
}

test("XtermScreen searches the actual buffer both ways and removes decorations and selection", async t => {
  const { terminal, screen } = terminalFixture(t);
  const clear = t.mock.method(SearchAddon.prototype, "clearDecorations");
  await new Promise<void>(resolve => terminal.write("match MATCH match", resolve));
  const counts: unknown[] = [];
  const find = screen.startFind(count => counts.push(count));
  find.search("match", false);
  assert.deepEqual(counts.at(-1), { current: 1, total: 3 });
  assert.equal(terminal.options.theme?.selectionBackground, "#61420b");
  find.search("match", false, "previous");
  assert.deepEqual(counts.at(-1), { current: 3, total: 3 });
  find.search("match", false, "next");
  assert.deepEqual(counts.at(-1), { current: 1, total: 3 });
  find.search("match", true);
  assert.deepEqual(counts.at(-1), { current: 1, total: 2 });
  assert.ok(terminal.getSelectionPosition());
  const before = clear.mock.callCount();
  find.dispose();
  assert.ok(clear.mock.callCount() > before);
  assert.equal(terminal.getSelectionPosition(), undefined);
  assert.equal(terminal.options.theme?.selectionBackground, "#3e5072");
});

test("XtermScreen wraps backwards from the first match on the last buffer row in one step", async t => {
  const { terminal, screen } = terminalFixture(t);
  await new Promise<void>(resolve => terminal.write("\r\n".repeat(terminal.rows + 4) + "retry retry", resolve));
  const counts: unknown[] = [];
  const find = screen.startFind(count => counts.push(count));
  try {
    find.search("retry", false);
    assert.deepEqual(counts.at(-1), { current: 1, total: 2 });
    assert.equal(terminal.getSelectionPosition()?.start.y, terminal.buffer.active.length - 1);
    find.search("retry", false, "previous");
    assert.deepEqual(counts.at(-1), { current: 2, total: 2 });
    assert.equal(terminal.getSelectionPosition()?.start.x, 6);
    find.search("retry", false, "previous");
    assert.deepEqual(counts.at(-1), { current: 1, total: 2 });
  } finally {
    find.dispose();
  }
});

test("XtermScreen invalidates cached matches immediately when clearing a Project Terminal", async t => {
  const { terminal, screen } = terminalFixture(t);
  await new Promise<void>(resolve => terminal.write("retry\r\nretry\r\nretry\r\n$ ", resolve));
  const counts: unknown[] = [];
  const find = screen.startFind(count => counts.push(count));
  try {
    find.search("retry", false);
    assert.deepEqual(counts.at(-1), { current: 1, total: 3 });
    screen.clear();
    assert.deepEqual(counts.at(-1), { current: 0, total: 0 });
    find.search("retry", false, "next");
    assert.equal(terminal.getSelectionPosition(), undefined);
    assert.deepEqual(counts.at(-1), { current: 0, total: 0 });
    await new Promise<void>(resolve => terminal.write("retry", resolve));
    screen.clear();
    assert.deepEqual(counts.at(-1), { current: 1, total: 1 });
  } finally {
    find.dispose();
  }
});
