import { page } from "./dom";
import assert from "node:assert/strict";
import test from "node:test";
import { act } from "react";
import { FakeRpcError } from "./fake-control";
import { offlineScenario } from "./offline-scenario";
import { button, openWorkspace, press } from "./workspace-dom";

function banner(view: Element) {
  const region = view.querySelector("section[aria-label='Offline machines in this task']");
  assert.ok(region, "Expected the Session offline banner");
  return region;
}

test("sign-in on the unregistered control plane names the machine and copies the local login command", async t => {
  t.mock.getter(globalThis, "navigator", () => page.navigator as unknown as Navigator);
  const copy = t.mock.method(page.navigator.clipboard, "writeText", async () => {});
  const task = offlineScenario();
  task.control.controlMachineId = "machine:control";
  task.publish({ resource: "pane", value: { ...task.reviewer, machineId: task.control.controlMachineId,
    state: { kind: "known", activity: { kind: "blocked", reason: "auth", message: "Please sign in", actions: ["openTerminal"] } } } });
  const { view } = await openWorkspace(t, task.control);
  const region = banner(view);
  assert.match(region.textContent!, /Sign in on Control plane\./, "Resolve the sign-in machine through useMachineLabel");
  await press(region, "Copy login command");
  assert.deepEqual(copy.mock.calls[0].arguments, ["codex login"]);
});

test("the offline task keeps its conversation and offers a move only for its read-only Pane", async t => {
  const task = offlineScenario();
  task.transcribe({ kind: "manager", options: [], text: "Review the release notes" });
  const { view } = await openWorkspace(t, task.control);
  const region = banner(view);
  assert.match(region.textContent!, /Laptop A/);
  assert.match(region.textContent!, /writing code and QA are paused/i);
  assert.match(region.textContent!, /history, reports and the last saved terminal screen/i);
  assert.match(view.querySelector("[aria-label='Manager conversation']")!.textContent!, /Review the release notes/);
  assert.equal(region.querySelectorAll("[role=group]").length, 1);
  assert.ok(region.querySelector("[aria-label='Move reviewer to Machine']"));
  assert.ok(button(region, /Desk B.*Ready \(codex\)/));
  task.control.handle("pane.move", ({ machineId }) => {
    const moved = { ...task.reviewer, machineId, currentProfileId: "claude-profile" };
    task.publish({ resource: "pane", value: moved });
    return moved;
  });
  await press(region, /Desk B.*Ready/);
  const moves = task.control.requests.filter(request => request.method === "pane.move");
  assert.deepEqual(moves.map(request => request.params.input), [{ id: task.reviewer.id, machineId: task.target.id }]);
  assert.equal(region.querySelector("[aria-label='Move reviewer to Machine']"), null);
  assert.match(view.querySelector(".toast-item")!.textContent!, /Moved reviewer to Desk B · claude/);
});

test("offline move feedback appends launch flags for custom-named profiles", async t => {
  const task = offlineScenario();
  const flagged = {
    id: "claude-profile",
    config: { name: "Work · max", model: "claude", cli: "claude" as const, flags: ["--verbose"] },
  };
  const wt = task.updateWorktree({});
  task.updateWorktree({
    frozenTeam: {
      ...wt.frozenTeam,
      cliProfiles: wt.frozenTeam.cliProfiles.map(profile => profile.id === flagged.id ? flagged : profile),
    },
  });
  task.publish({ resource: "cliProfile", value: flagged });
  task.control.handle("pane.move", ({ machineId }) => {
    const moved = { ...task.reviewer, machineId, currentProfileId: flagged.id };
    task.publish({ resource: "pane", value: moved });
    return moved;
  });
  const { view } = await openWorkspace(t, task.control);
  await press(banner(view), /Desk B.*Ready/);
  assert.match(view.querySelector(".toast-item")!.textContent!, /Moved reviewer to Desk B · Work · max · --verbose/);
});

test("offline recovery tooltips append launch flags for custom-named profiles", async t => {
  const task = offlineScenario();
  const flagged = {
    id: "claude-profile",
    config: { name: "Work · max", model: "claude", cli: "claude" as const, machineId: task.target.id, flags: ["--verbose"] },
  };
  const wt = task.updateWorktree({});
  task.updateWorktree({
    frozenTeam: {
      ...wt.frozenTeam,
      cliProfiles: wt.frozenTeam.cliProfiles.map(profile => profile.id === flagged.id ? flagged : profile),
    },
  });
  task.publish({ resource: "cliProfile", value: flagged });
  task.publish({ resource: "machine", value: {
    ...task.target,
    cliHealth: [{ cli: "claude", versionStatus: "supported", login: "loggedIn" }],
  } });
  const { view } = await openWorkspace(t, task.control);
  const region = banner(view);
  const recovery = button(region, "Switch reviewer to Desk B");
  assert.equal(recovery.title, "Work · max · --verbose");
});

test("a rejected move leaves the Pane on its source and opens settings for the target machine", async t => {
  const task = offlineScenario();
  task.control.handle("pane.move", () => { throw new FakeRpcError("No available CLI Profile on target Machine", -32602); });
  const { view } = await openWorkspace(t, task.control);
  const region = banner(view);
  await press(region, /Desk B.*Ready/);
  assert.match(region.querySelector("[role=alert]")!.textContent!, /could not move reviewer to Desk B.*No compatible CLI profile/i);
  assert.ok(button(region, /Desk B.*Ready/));
  await press(region, /Machines & Models/);
  assert.ok(view.querySelector('[aria-label="Settings: Machines & Models"]'));
});

test("move targets show CLI handoff and sign-in, and a machine missing all tiers links to Machines & Models", async t => {
  const task = offlineScenario();
  const { view } = await openWorkspace(t, task.control);
  const region = banner(view);
  function scan(cliHealth: typeof task.target.cliHealth) {
    return act(async () => task.publish({ resource: "machine", value: { ...task.target, cliHealth } }));
  }
  await scan([{ cli: "codex", versionStatus: "belowBaseline", login: "unknown" },
    { cli: "claude", versionStatus: "supported", login: "loggedIn" }]);
  assert.ok(button(region, /Desk B.*Will hand off to claude/));
  await scan([{ cli: "codex", versionStatus: "supported", login: "loggedOut" }]);
  assert.ok(button(region, /Desk B.*Sign-in required \(codex\)/));
  await scan([{ cli: "codex", versionStatus: "missing", login: "unknown" },
    { cli: "claude", versionStatus: "missing", login: "unknown" }]);
  assert.equal(button(region, /Desk B.*No compatible CLI installed/).disabled, true);
  await press(region, /Machines & Models/);
  assert.ok(view.querySelector('[aria-label="Settings: Machines & Models"]'));
  assert.equal(task.control.requests.filter(r => r.method === "pane.move").length, 0);
});

test("offline read-only roles explain repository registration, disconnected targets and plain directories", async t => {
  const task = offlineScenario();
  const { view } = await openWorkspace(t, task.control);
  const region = banner(view);
  const { config } = task.project;
  await act(async () => task.publish({ resource: "project", value: { ...task.project,
    config: { ...config, repositories: [config.repositories[0]] } } }));
  assert.match(region.textContent!, /register.*repository/i);
  await press(region, "Edit project settings...");
  const dialog = view.querySelector("[role=dialog][aria-label='Edit project settings']");
  assert.ok(dialog);
  await press(dialog, "Close");
  await act(async () => {
    task.publish({ resource: "project", value: task.project });
    task.publish({ resource: "machine", value: { ...task.target, connection: "offline" } });
  });
  assert.match(region.textContent!, /no other online machine/i);
  await act(async () => task.publish({ resource: "project", value: { ...task.project, hostingAccess: "unsupported",
    config: { ...config, repository: "", integrationBranch: "", hostingUrl: "" } } }));
  assert.match(region.textContent!, /non-Git directory/i);
  assert.doesNotMatch(region.textContent!, /Edit project settings/);
});

test("after the last offline Pane moves, its sign-in actions remain available until it unblocks", async t => {
  const task = offlineScenario();
  task.update({ managerTerminal: { machineId: task.target.id, hcTerminalId: "desk/m1" } });
  task.updateWorktree({ primaryMachineId: task.target.id });
  const blocked = { ...task.reviewer, machineId: task.target.id,
    state: { kind: "known", activity: { kind: "blocked", reason: "auth", message: "Please sign in",
      actions: ["openTerminal", "nextLevel"] } } } as typeof task.reviewer;
  const { view, client } = await openWorkspace(t, task.control);
  await act(async () => {
    for (const pane of client.store.getState().snapshot.panes.filter(pane => pane.id !== blocked.id))
      task.publish({ resource: "pane", value: { ...pane, state: { kind: "closed" } } });
  });
  task.control.handle("cliProfile.switch", () => {
    task.publish({ resource: "pane", value: blocked });
    return null;
  });
  await press(banner(view), "Switch reviewer to Desk B");
  const feedback = view.querySelector("[aria-label='Move feedback']");
  assert.ok(feedback);
  assert.match(feedback.textContent!, /CLI login stays local to each machine and cannot be borrowed across machines/);
  assert.ok(button(feedback, "Open terminal"));
  assert.ok(button(feedback, "Copy login command"));
  assert.ok(button(feedback, "Switch to next tier"));
  await act(async () => task.publish({ resource: "pane", value: { ...blocked, state: { kind: "known", activity: { kind: "working" } } } }));
  assert.equal(view.querySelector("[aria-label='Move feedback']"), null);
});

for (const status of ["Closed", "Worktree archived"]) {
  test(`an offline terminal keeps its saved output and shows ${status} when it ends`, async t => {
    const task = offlineScenario();
    const { view } = await openWorkspace(t, task.control);
    await press(view, "Toggle Code review team");
    const row = view.querySelector<HTMLButtonElement>(`button[title^='${task.reviewer.name} ·']`);
    assert.ok(row);
    await act(async () => row.click());
    const split = view.querySelector("[aria-label='Pane reviewer']");
    assert.ok(split);
    assert.match(split.textContent!, /Machine offline · Last saved terminal screen/);
    await act(async () => {
      if (status === "Closed") task.publish({ resource: "pane", value: { ...task.reviewer, state: { kind: "closed" } } });
      else task.updateWorktree({ archiveProgress: { status: "completed", pending: [] } });
    });
    assert.doesNotMatch(split.textContent!, /Machine offline · Last saved terminal screen/,
      `Show ${status} when the terminal has ended, even if its machine is offline.`);
    assert.ok(split.querySelector(".terminal-wrap")?.textContent?.includes(status));
    assert.equal(split.querySelector("pre")?.textContent, task.reviewer.lastScreen);
    if (status === "Worktree archived") {
      await act(async () => task.update({ phase: "archived" }));
      assert.equal(view.querySelector("[aria-label='Pane reviewer']"), null);
      assert.match(view.querySelector("[aria-label='Roles panel']")?.textContent ?? "", /archived/i);
    }
  });
}
