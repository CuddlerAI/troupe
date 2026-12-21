import assert from "node:assert/strict";
import test from "node:test";
import type { Layout } from "../src/generated/contract";
import { flip, leaves, resize, swap } from "../src/layout";

const leaf = (paneId: string): Layout => ({ kind: "leaf", paneId });
const tree: Layout = { kind: "split", direction: "horizontal", ratio: 0.5, first: leaf("pane:a"),
  second: { kind: "split", direction: "vertical", ratio: 0.25, first: leaf("pane:b"), second: leaf("pane:c") } };

test("List leaves left to right and top to bottom", () => {
  assert.deepEqual(leaves(tree), ["pane:a", "pane:b", "pane:c"]);
  assert.deepEqual(leaves(null), []);
});

test("Adjust only the selected split and clamp its ratio to 0.1 through 0.9", () => {
  const inner = resize(tree, ["second"], 0.6);
  assert.deepEqual(inner, { ...tree, second: { ...(tree as { second: object }).second, ratio: 0.6 } });
  assert.equal((resize(tree, [], 0.02) as { ratio: number }).ratio, 0.1);
  assert.equal((resize(tree, [], 7) as { ratio: number }).ratio, 0.9);
  assert.equal((tree as { ratio: number }).ratio, 0.5);
});

test("Swapping positions also swaps sizes", () => {
  assert.deepEqual(swap(tree, ["second"]), { ...tree,
    second: { kind: "split", direction: "vertical", ratio: 0.75, first: leaf("pane:c"), second: leaf("pane:b") } });
  assert.deepEqual(leaves(swap(tree, [])), ["pane:b", "pane:c", "pane:a"]);
});

test("Change orientation only at the selected level and preserve Panes", () => {
  const flipped = flip(tree, []);
  assert.equal((flipped as { direction: string }).direction, "vertical");
  assert.deepEqual(leaves(flipped), leaves(tree));
  assert.deepEqual(flip(flipped, []), tree);
});

test("Reject leaf targets", () => {
  assert.throws(() => resize(tree, ["first"], 0.5), /Invalid split position in layout tree/);
});
