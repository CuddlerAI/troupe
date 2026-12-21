import assert from "node:assert/strict";
import test from "node:test";
import { layoutPcb, routePcbTrace, type PcbRole } from "../src/pcb-layout";

const roles = (count: number): PcbRole[] => Array.from({ length: count }, (_, index) => ({
  roleId: "role-" + index, roleName: "Role " + index, paneId: "pane-" + index, state: "idle",
}));

test("the User and Manager lead an ordered two- or three-column Role grid at every density", () => {
  for (const count of [2, 6, 12, 15]) {
    const board = layoutPcb(roles(count));
    const [user, manager, ...workers] = board.chips;
    assert.ok(user.x < manager.x && manager.x < workers[0].x);
    assert.equal(user.y, manager.y);
    assert.equal(new Set(workers.map(chip => chip.x)).size, count <= 6 ? 2 : 3);
    assert.deepEqual(workers.map(chip => chip.target), roles(count).map(role => ({ kind: "instance", paneId: role.paneId })));
    for (const chip of board.chips) {
      assert.ok(chip.x >= 0 && chip.y >= 0 && chip.x + chip.width <= board.width && chip.y + chip.height <= board.height);
      for (const other of board.chips.filter(other => other !== chip)) {
        assert.ok(chip.x + chip.width <= other.x || other.x + other.width <= chip.x
          || chip.y + chip.height <= other.y || other.y + other.height <= chip.y);
      }
    }
  }
  assert.ok(layoutPcb(roles(12)).height > layoutPcb(roles(6)).height);
});

test("crowded boards fold three instances of the same Role into one grid and retain standby slots", () => {
  const workers = roles(15);
  for (const index of [2, 4, 8]) workers[index] = { ...workers[index], roleId: "lab", roleName: "Lab", state: index === 8 ? "blocked" : "working" };
  const draftSlot: PcbRole = { roleId: "audit", roleName: "Audit", count: 2, state: "standby" };
  const expanded = layoutPcb(workers.slice(0, 12)).chips;
  assert.equal(expanded.filter(chip => chip.target?.kind === "instance").length, 12);
  const board = layoutPcb([...workers, draftSlot]);
  const cluster = board.chips.find(chip => chip.target?.kind === "role-grid");
  assert.equal(cluster?.name, "Lab ×3");
  assert.equal(cluster.state, "blocked");
  assert.equal(cluster.members.filter(pane => pane.state === "working").length, 2);
  assert.deepEqual(cluster.target, { kind: "role-grid", roleId: "lab" });
  assert.equal(board.chips.length, 16);
  const slot = board.chips.at(-1)!;
  assert.equal(slot.name, "Audit ×2");
  assert.deepEqual(slot.target, { kind: "idle-role", roleId: "audit" });
});

for (const laneCount of [1, 2, 3, 6, 9, 12]) {
  test(`routes with ${laneCount} parallel signals fit the canvas and clear every chip, including local Handoffs`, () => {
    const { chips, width, height } = layoutPcb(roles(12));
    for (const from of chips) {
      for (const to of chips) {
        const paths = new Set<string>();
        for (let lane = 0; lane < laneCount; lane++) {
          const points = routePcbTrace(from, to, lane, laneCount);
          const trace = `${from.id} to ${to.id}, lane ${lane + 1}/${laneCount}`;
          paths.add(JSON.stringify(points));
          for (const { x, y } of points) {
            assert.ok(Number.isInteger(x) && Number.isInteger(y), trace);
            assert.ok(x >= 4 && x <= width - 4 && y >= 4 && y <= height - 4,
              `${trace} leaves insufficient packet clearance at (${x}, ${y})`);
          }
          for (let i = 1; i < points.length; i++) {
            const [a, b] = [points[i - 1], points[i]];
            const dx = b.x - a.x, dy = b.y - a.y;
            assert.ok(dx === 0 || dy === 0 || Math.abs(dx) === Math.abs(dy), trace);
            const length = Math.max(Math.abs(dx), Math.abs(dy));
            for (let step = 0.5; step < length; step++) {
              const x = a.x + Math.sign(dx) * step, y = a.y + Math.sign(dy) * step;
              const crossed = chips.find(chip => x > chip.x && x < chip.x + chip.width && y > chip.y && y < chip.y + chip.height);
              if (crossed) assert.fail(`${trace} enters ${crossed.id} at (${x}, ${y})`);
            }
          }
          if (from === to) {
            assert.ok(points.some(p => p.y < from.y) && points.some(p => p.y > from.y + from.height), trace);
            assert.ok(points.every(p => Math.abs(p.x - (from.x + from.width / 2)) < from.width), trace);
          }
        }
        assert.equal(paths.size, laneCount, `Overlapping lanes between ${from.id} and ${to.id}`);
      }
    }
  });
}
