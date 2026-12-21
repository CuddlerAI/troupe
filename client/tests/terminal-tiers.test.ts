import assert from "node:assert/strict";
import test from "node:test";
import { HOT_TERMINALS, WEBGL_CONTEXTS, assignTiers } from "../src/terminal-tiers";

const panes = (prefix: string, count: number) => Array.from({ length: count }, (_, index) => `${prefix}${index}`);

test("Show all active Worktree Panes and limit WebGL to the first 16", () => {
  const { tiers, webgl } = assignTiers([{ id: "a", panes: panes("a", 18) }]);
  assert.ok(panes("a", 18).every(pane => tiers.get(pane) === "visible"));
  assert.equal(WEBGL_CONTEXTS, 16);
  assert.deepEqual([...webgl], panes("a", 16));
});

test("Keep recent Worktrees hot until the memory budget is exhausted", () => {
  const { tiers, webgl } = assignTiers(
    [{ id: "a", panes: panes("a", 6) }, { id: "b", panes: panes("b", 6) }, { id: "c", panes: panes("c", 6) }, { id: "d", panes: panes("d", 1) }],
    { webgl: 16, hot: 8 });
  assert.equal(tiers.get("a0"), "visible");
  assert.ok(panes("b", 6).every(pane => tiers.get(pane) === "hot"));
  assert.ok(panes("c", 6).every(pane => tiers.get(pane) === "cold"));
  assert.equal(tiers.get("d0"), "cold");
  assert.deepEqual([...webgl], panes("a", 6));
});

test("Release WebGL without an active Worktree", () => {
  const { tiers, webgl } = assignTiers([{ id: "", panes: [] }, { id: "a", panes: panes("a", 2) }]);
  assert.deepEqual([...tiers.values()], ["hot", "hot"]);
  assert.equal(webgl.size, 0);
});

test("Keep up to 32 hot terminals under default budget", () => {
  assert.equal(HOT_TERMINALS, 32);
});
