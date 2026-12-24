import { page } from "./dom";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import test, { type TestContext } from "node:test";
import { act } from "react";
import { createRoot } from "react-dom/client";
import type { BoardPlacement, ProjectBoardState } from "../src/generated/contract";
import { WidgetCanvas } from "../src/widget-canvas";
import { fitsBoard, readingOrder, reorderPlacement } from "../src/widget-placement";
import { menuHeaderContrast } from "./menu-header-contrast";

const coverage: BoardPlacement = { widgetId: "coverage", x: 1, y: 1, w: 2, h: 1, mode: "kpi" };

async function canvas(t: TestContext, layout: BoardPlacement[], extra: Partial<ProjectBoardState> = {}) {
  const board: ProjectBoardState = {
    projectId: "project:board", revision: 3, undoDepth: 1, integrationBranch: "main", managers: [], teams: [], customWidgets: [],
    diagnostics: {}, snapshots: {}, approvals: [], layout,
    widgets: layout.map(({ widgetId }) => ({ id: widgetId, title: widgetId, modes: ["kpi", "line"] })),
    ...extra,
  };
  const store = {
    setLayout: t.mock.fn(async (_layout: BoardPlacement[], _revision: number, _label?: string) => true),
    setPinned: t.mock.fn(async (_id: string, _pinned: boolean, _revision: number) => true),
    refreshWidget: t.mock.fn(async (_id: string) => {}),
  };
  const view = document.body.appendChild(document.createElement("div"));
  const root = createRoot(view);
  t.after(() => act(() => { root.unmount(); view.remove(); }));
  const render = (next: BoardPlacement[]) => act(() => root.render(<WidgetCanvas board={board} store={store} layout={next} saving={false} />));
  await render(layout);
  const trigger = view.querySelector<HTMLButtonElement>('[aria-label="Widget actions: coverage"]')!;
  const open = () => act(() => trigger.click());
  function item(label: string) {
    const action = [...document.querySelectorAll<HTMLButtonElement>('[role="menuitem"]')].find(button => button.textContent === label);
    assert.ok(action, `Expected Widget action "${label}"`);
    return action;
  }
  return { store, open, trigger, item, view, render };
}

test("a pending scroll keeps the Widget menu at its anchor until the button actually moves", async t => {
  const { trigger, open, view } = await canvas(t, [coverage]);
  let top = 10;
  t.mock.method(trigger, "getBoundingClientRect", () => new window.DOMRect(20, top, 24, 24));
  await open();
  await act(() => { view.dispatchEvent(new window.Event("scroll")); });
  assert.equal(trigger.getAttribute("aria-expanded"), "true");
  top += 12;
  await act(() => { view.dispatchEvent(new window.Event("scroll")); });
  assert.equal(trigger.getAttribute("aria-expanded"), "false");
});

test("keyboard and click actions move or resize by one grid unit and describe the undo operation", async t => {
  const { trigger, open, item, store } = await canvas(t, [coverage]);
  await act(() => { trigger.focus(); trigger.dispatchEvent(new window.KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true })); });
  assert.equal(document.activeElement, item("Move up"));
  await act(() => { item("Move up").dispatchEvent(new window.KeyboardEvent("keydown", { key: "Enter", bubbles: true })); });
  assert.deepEqual(store.setLayout.mock.calls[0].arguments, [[{ ...coverage, y: 0 }], 3, 'Moved "coverage"']);
  assert.equal(document.activeElement, trigger);
  for (const [label, patch, operation] of [
    ["Move down", { y: 2 }, "Moved"], ["Move left", { x: 0 }, "Moved"], ["Move right", { x: 2 }, "Moved"],
    ["Narrower", { w: 1 }, "Resized"], ["Wider", { w: 3 }, "Resized"], ["Taller", { h: 2 }, "Resized"],
  ] as const) {
    await open();
    assert.equal(item(label).disabled, false);
    await act(() => item(label).click());
    assert.deepEqual(store.setLayout.mock.calls.at(-1)?.arguments, [[{ ...coverage, ...patch }], 3, `${operation} "coverage"`]);
  }
  await open();
  assert.ok(item("Shorter").disabled);
  assert.equal(trigger.getAttribute("aria-description"), "Row 2, column 2 · 2 × 1");
  const header = document.querySelector('.context-menu-header[role="presentation"]');
  assert.equal(header?.textContent, "Row 2, column 2 · 2 × 1");
  assert.equal(header?.closest("button, [role=menuitem]"), null);
});

test("the non-interactive menu summary meets 4.5:1 contrast against the menu background", async t => {
  const { open } = await canvas(t, [coverage]);
  const styles = document.createElement("style");
  styles.textContent = readFileSync(resolve(__dirname, "../../src/style.css"), "utf8").replace(/^@(import|tailwind).*$/gm, "");
  document.head.appendChild(styles);
  t.after(() => styles.remove());
  await open();
  const summary = document.querySelector(".context-menu-header");
  assert.ok(summary && menuHeaderContrast(summary) >= 4.5);
});

test("occupied neighbors may exchange positions while blocked resizes and coordinates outside the board are disabled", async t => {
  const tile = { ...coverage, x: 0, y: 0, w: 1 };
  const { open, item, store } = await canvas(t, [tile, { ...tile, widgetId: "right", x: 1 }, { ...tile, widgetId: "below", y: 1 }]);
  await open();
  for (const label of ["Move up", "Move left", "Wider", "Taller", "Narrower", "Shorter"]) {
    assert.ok(item(label).disabled, label);
    await act(() => item(label).click());
  }
  assert.equal(store.setLayout.mock.callCount(), 0);
  await act(() => item("Move right").click());
  assert.deepEqual(store.setLayout.mock.calls[0].arguments[0].map(({ widgetId, x, y }) => [widgetId, x, y]),
    [["coverage", 1, 0], ["right", 0, 0], ["below", 0, 1]]);
  await open();
  await act(() => item("Move down").click());
  assert.deepEqual(store.setLayout.mock.calls[1].arguments[0].map(({ widgetId, x, y }) => [widgetId, x, y]),
    [["coverage", 0, 1], ["right", 1, 0], ["below", 0, 0]]);
});

test("a full-width, two-row Widget can shrink while its right edge and maximum size are enforced", async t => {
  const tile = { ...coverage, x: 0, w: 4, h: 2 };
  const { open, item, store } = await canvas(t, [tile]);
  await open();
  assert.equal(document.querySelector(".context-menu-header")?.textContent, "Row 2, column 1 · 4 × 2");
  for (const label of ["Move right", "Wider", "Taller"]) assert.ok(item(label).disabled, label);
  assert.equal(item("Narrower").disabled, false);
  await act(() => item("Shorter").click());
  assert.deepEqual(store.setLayout.mock.calls[0].arguments, [[{ ...tile, h: 1 }], 3, 'Resized "coverage"']);
});

test("the same menu can switch mode, refresh an approved collector and remove the Widget", async t => {
  const { open, item, store } = await canvas(t, [coverage], { approvals: [
    { widgetId: coverage.widgetId, status: "Approved", fingerprint: "metric", sessionId: "session:metric", commandPreview: "metric" },
  ] });
  await open();
  await act(() => item("Display mode").click());
  assert.ok(item("Show kpi").disabled);
  await act(() => item("Show line").click());
  assert.deepEqual(store.setLayout.mock.calls[0].arguments, [[{ ...coverage, mode: "line" }], 3, 'Changed "coverage" view']);
  await open();
  await act(() => item("Refresh").click());
  assert.deepEqual(store.refreshWidget.mock.calls[0].arguments, [coverage.widgetId]);
  await open();
  assert.ok(item("Remove from board").classList.contains("danger"));
  assert.equal(item("Remove from board").previousElementSibling?.getAttribute("role"), "separator");
  await act(() => item("Remove from board").click());
  assert.deepEqual(store.setPinned.mock.calls[0].arguments, [coverage.widgetId, false, 3]);
});

test("each health status renders a single distinct linear icon with an accessible name and drag grip", async t => {
  const statuses = ["ok", "warn", "error", "neutral"] as const;
  const layout = statuses.map((status, x) => ({ ...coverage, x, y: 0, w: 1, widgetId: status }));
  const { view } = await canvas(t, layout, { snapshots: Object.fromEntries(statuses.map(status => [status, { status }])) });
  const indicators = [...view.querySelectorAll('.widget-card header [role="img"]')];
  assert.deepEqual(indicators.map(el => el.getAttribute("aria-label")), ["Healthy", "Warning", "Unhealthy", "Neutral"]);
  assert.equal(view.querySelectorAll(".widget-status-dot").length, 0);
  assert.ok(indicators.every(el => el.querySelectorAll("svg").length === 1 && el.querySelector("svg path")));
  assert.equal(new Set(indicators.map(el => el.querySelector("path")?.getAttribute("d"))).size, 4);
  assert.equal(view.querySelectorAll(".widget-card header .widget-grip svg path").length, 4);
  await act(() => view.querySelector<HTMLButtonElement>('[aria-label="Widget actions: ok"]')!.click());
  assert.ok(![...document.querySelectorAll('[role="menuitem"]')].some(action => action.textContent === "Refresh"));
});

test("the two default 2-by-2 charts exchange places in a single save above the hosting widgets", async t => {
  const heatmap = { ...coverage, x: 0, y: 0, w: 2, h: 2, mode: "heatmap" as const };
  const locality = { ...heatmap, widgetId: "builtin:change-locality", x: 2, mode: "line" as const };
  const ci = { ...coverage, widgetId: "builtin:ci-health", x: 0, y: 2, w: 1 };
  const firstPass = { ...ci, widgetId: "builtin:pr-first-pass", x: 1 };
  const { open, store, item } = await canvas(t, [heatmap, locality, ci, firstPass]);
  await open();
  await act(() => item("Move right").click());
  assert.equal(store.setLayout.mock.callCount(), 1);
  assert.deepEqual(store.setLayout.mock.calls[0].arguments[0], [{ ...heatmap, x: 2 }, { ...locality, x: 0 }, ci, firstPass]);
});

test("a dense mixed-width row rotates within its footprint in both directions", async t => {
  const tile = { ...coverage, x: 0, y: 0 };
  const right = { ...coverage, widgetId: "small", x: 2, y: 0, w: 1 };
  const end = { ...right, widgetId: "end", x: 3 };
  const lower = { ...right, widgetId: "lower", x: 0, y: 1, w: 4, h: 2 };
  const layout = [tile, right, end, lower];
  const { open, store, item, render } = await canvas(t, layout);
  await open();
  await act(() => item("Move right").click());
  const swapped = store.setLayout.mock.calls[0].arguments[0];
  assert.deepEqual(swapped, [{ ...tile, x: 1 }, { ...right, x: 0 }, end, lower]);
  await render(swapped);
  await open();
  await act(() => item("Move left").click());
  assert.deepEqual(store.setLayout.mock.calls[1].arguments[0], layout);
});

test("narrow menus move through the displayed reading order of different sized Widgets", async t => {
  const width = page.innerWidth;
  page.happyDOM.setViewport({ width: 800 });
  t.after(() => page.happyDOM.setViewport({ width }));
  const tile = { ...coverage, x: 0, y: 0 };
  const small = { ...tile, widgetId: "small", x: 2, w: 1 };
  const end = { ...small, widgetId: "end", x: 3 };
  const lower = { ...tile, widgetId: "lower", y: 1, w: 4, h: 2 };
  const layout = [tile, small, end, lower];
  const { open, store, item, render, trigger, view } = await canvas(t, layout);
  await open();
  assert.equal(document.querySelector(".context-menu-header")?.textContent, "Position 1 of 4 · 2 × 1");
  for (const direction of ["Move up", "Move down", "Move left", "Move right"]) {
    assert.ok(![...document.querySelectorAll('[role="menuitem"]')].some(button => button.textContent === direction));
  }
  assert.ok(item("Move earlier").disabled);
  await act(() => item("Move later").click());
  const swapped = store.setLayout.mock.calls[0].arguments[0];
  assert.deepEqual(swapped, [{ ...tile, x: 1 }, { ...small, x: 0 }, end, lower]);
  await render(swapped);
  assert.deepEqual([...view.querySelectorAll("article")].map(card => card.dataset.widgetId), ["small", "coverage", "end", "lower"]);
  await open();
  assert.equal(document.querySelector(".context-menu-header")?.textContent, "Position 2 of 4 · 2 × 1");
  await act(() => trigger.click());
  assert.equal(trigger.getAttribute("aria-expanded"), "false");
  assert.equal(document.activeElement, trigger);
});

test("successive reorders cross full-width and tall Widgets with legal four-column placements", () => {
  const first = { ...coverage, x: 0, y: 0, w: 4 };
  const second = { ...coverage, widgetId: "small", x: 0, y: 1, w: 1, h: 2 };
  const third = { ...coverage, widgetId: "other", x: 1, y: 1, w: 3 };
  const last = { ...coverage, widgetId: "last", x: 1, y: 14 };
  let layout = [first, second, third, last];
  const order = layout.map(tile => tile.widgetId);
  for (const direction of [1, 1, -1, -1] as const) {
    const moved = layout.find(tile => tile.widgetId === first.widgetId)!;
    const index = order.indexOf(moved.widgetId);
    [order[index], order[index + direction]] = [order[index + direction], order[index]];
    const next = reorderPlacement(moved, layout, direction);
    assert.ok(next);
    assert.deepEqual(readingOrder(next).map(tile => tile.widgetId), order);
    assert.ok(next.every(tile => fitsBoard(tile, next)));
    assert.equal(next.find(tile => tile.widgetId === last.widgetId), last);
    layout = next;
  }
});

test("reordering tries unused cells on both sides before displacing an unrelated Widget", () => {
  const a = { ...coverage, x: 1, y: 1, w: 3, h: 2 };
  const b = { ...coverage, widgetId: "next", x: 0, y: 3, w: 1, h: 2 };
  const before = { ...coverage, widgetId: "before", x: 0, y: 0, w: 1 };
  const after = { ...coverage, widgetId: "after", x: 2, y: 3, w: 1, h: 2 };
  const layout = [before, a, b, after];
  const reordered = reorderPlacement(a, layout, 1);
  assert.ok(reordered);
  assert.deepEqual(readingOrder(reordered).map(tile => tile.widgetId), ["before", "next", "coverage", "after"]);
  assert.ok(reordered.every(tile => fitsBoard(tile, reordered)));
  assert.equal(reordered[0], before);
  assert.equal(reordered[3], after);
  assert.equal(reorderPlacement(after, layout, 1), null);
});
