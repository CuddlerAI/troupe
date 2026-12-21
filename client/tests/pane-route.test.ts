import assert from "node:assert/strict";
import test from "node:test";
import { paneRoute } from "../src/pane-route";
import { checkAttach } from "../src/pane-streams";

const routes = [
  { id: "core-builder", name: "builder-box", state: "connected" },
  { id: "core-gpu", name: "gpu", state: "unreachable" },
];

test("Use local hc terminal IDs for terminals on this desktop", () => {
  assert.deepEqual(paneRoute("desktop/t7", "core-desktop", { core: "core-desktop", routes }), { via: "local", terminal: "t7" });
});

test("Connect directly using the desktop alias when desktop hc reaches the Machine", () => {
  assert.deepEqual(paneRoute("builder/t3", "core-builder", { core: "core-desktop", routes }), { via: "local", terminal: "builder-box/t3" });
  assert.deepEqual(paneRoute("t3", "core-builder", { core: "core-desktop", routes }), { via: "local", terminal: "builder-box/t3" });
});

test("Relay via control plane address and hc for unreachable, unregistered or unavailable local hc", () => {
  assert.deepEqual(paneRoute("gpu/t9", "core-gpu", { core: "core-desktop", routes }), { via: "control", terminal: "gpu/t9" });
  assert.deepEqual(paneRoute("lab/t2", "core-lab", { core: "core-desktop", routes }), { via: "control", terminal: "lab/t2" });
  assert.deepEqual(paneRoute("lab/t2", null, { core: "core-desktop", routes }), { via: "control", terminal: "lab/t2" });
  assert.deepEqual(paneRoute("builder/t3", "core-builder"), { via: "control", terminal: "builder/t3" });
});

test("Reject malformed UI connection parameters", () => {
  const good = { paneId: "pane:a", hcMachineId: null, hcTerminalId: "t1", cols: 80, rows: 24, history: 3000 };
  assert.deepEqual(checkAttach(good), good);
  const plugin = { ...good, paneId: "plugin:linear", label: "troupe-plugin" };
  assert.deepEqual(checkAttach(plugin), plugin);
  const shell = { ...good, paneId: "pterm:one", label: "troupe-project-terminal" };
  assert.deepEqual(checkAttach(shell), shell);
  for (const bad of [null, "x", { ...good, paneId: "" }, { ...good, hcTerminalId: "t1\nt2" }, { ...good, cols: 0 },
    { ...good, rows: 1.5 }, { ...good, history: -1 }, { ...good, hcMachineId: 7 }, { ...good, label: "troupe-worktree" }, { ...good, label: 1 }])
    assert.throws(() => checkAttach(bad), /Invalid terminal stream parameter/);
});
