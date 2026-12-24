import assert from "node:assert/strict";
import test from "node:test";
import { formatRoleCountBadge, formatRoleStartup, roleStartupCounts } from "../src/role-startup";

test("role startup labels distinguish on-demand and pre-started instances", () => {
  for (const [count, full, compact] of [
    [0, "On-demand", "×0"], [1, "Pre-start ×1", "×1"], [3, "Pre-start ×3", "×3"],
  ] as const) {
    assert.equal(formatRoleStartup(count), full);
    assert.equal(formatRoleCountBadge(count), compact);
  }
  assert.deepEqual(roleStartupCounts(0), [0, 1, 2, 3, 4, 5]);
  assert.deepEqual(roleStartupCounts(8), [0, 1, 2, 3, 4, 5, 8]);
});
