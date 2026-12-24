import "./dom";
import assert from "node:assert/strict";
import test, { type TestContext } from "node:test";
import { act } from "react";
import type { Activity, Entity, Pane } from "../src/generated/contract";
import type { StreamEvents } from "../src/hc-link";
import { TerminalPool } from "../src/terminal-pool";
import type { Terminals } from "../src/terminal-view";
import { FakeControl, FakeRpcError } from "./fake-control";
import { offlineScenario } from "./offline-scenario";
import { sessionScenario, startingManager } from "./session-scenario";
import { pane } from "./terminal-scenario";
import { button, openWorkspace, press } from "./workspace-dom";

function banner(view: Element) {
  const region = view.querySelector("section[aria-label='Offline machines in this task']");
  assert.ok(region, "Expected the Session offline banner");
  return region;
}

function mockClipboard(t: TestContext) {
  const copied: string[] = [];
  const previous = Object.getOwnPropertyDescriptor(navigator, "clipboard");
  Object.defineProperty(navigator, "clipboard", {
    configurable: true,
    value: { writeText: async (text: string) => { copied.push(text); } },
  });
  t.after(() => {
    if (previous) Object.defineProperty(navigator, "clipboard", previous);
    else Reflect.deleteProperty(navigator, "clipboard");
  });
  return copied;
}

test("sign-in on the unregistered control plane names the machine and copies the local login command", async t => {
  const copied = mockClipboard(t);
  const task = offlineScenario();
  task.control.controlMachineId = "machine:control";
  task.publish({ resource: "pane", value: { ...task.reviewer, machineId: task.control.controlMachineId,
    state: { kind: "known", activity: { kind: "blocked", reason: "auth", message: "Please sign in", actions: ["openTerminal"] } } } });
  const { view } = await openWorkspace(t, task.control);
  const region = banner(view);
  assert.match(region.textContent!, /Sign in on Control plane\./, "Resolve the sign-in machine through useMachineLabel");
  await press(region, "Copy login command");
  assert.deepEqual(copied, ["codex login"]);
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
  task.control.handle("pane.resume", () => blocked);
  await press(feedback, "Retry after sign-in");
  assert.deepEqual(
    task.control.requests.filter(r => r.method === "pane.resume").map(r => r.params.input),
    [{ id: blocked.id }],
  );
  assert.equal(task.control.requests.some(r => r.method === "pane.relaunch"), false);
  await act(async () => task.publish({ resource: "pane", value: { ...blocked, state: { kind: "known", activity: { kind: "working" } } } }));
  assert.ok(!view.querySelector("[aria-label='Move feedback']"), "Hide Move feedback once the moved Pane unblocks");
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

function publish(control: FakeControl, entity: Entity) {
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity } });
}

function rolePane(name: string, activity: Activity): Pane {
  return { ...pane("pane:" + name, name, "primary/" + name), role: { roleId: "role:rd", agent: name },
    state: { kind: "known", activity } };
}

function terminalView() {
  const streams = new Map<string, StreamEvents>();
  const screens = new Map<string, HTMLTextAreaElement>();
  const terminals: Terminals = {
    pool: new TerminalPool({
      screen: () => ({ write() {}, resize() {}, accelerate() {}, dispose() {} }),
      attach(target, _cols, _rows, _history, events) {
        streams.set(target.paneId, events);
        return { input() {}, resize() {}, focus() {}, credit() {}, resync() {}, close() {} };
      },
    }),
    storage: window.localStorage,
    mount(terminal, container, handlers) {
      const input = container.appendChild(document.createElement("textarea"));
      screens.set(terminal.target.paneId, input);
      input.addEventListener("focus", handlers.focused);
      input.addEventListener("blur", handlers.blurred);
      terminal.fitted(80, 24);
      return () => { screens.delete(terminal.target.paneId); input.remove(); };
    },
    focus(terminal) { screens.get(terminal.target.paneId)?.focus(); },
  };
  return { terminals, streams };
}

test("a starting Manager cannot switch away from an offline Machine until startup settles", async t => {
  const task = offlineScenario();
  task.publish({ resource: "cliProfile", value: { id: "desk", config: { name: "Desk", cli: "codex",
    model: "desk", machineId: task.target.id, flags: [] } } });
  task.update({ ...startingManager, phase: "draft", worktreeId: null });
  const { view } = await openWorkspace(t, task.control);
  const region = banner(view);
  assert.match(region.textContent!, /Machine offline/);
  assert.doesNotMatch(region.textContent!, /Switch Manager/, "Wait for startup before offering an offline Machine switch.");
  assert.ok(!view.querySelector(".tree-task-row [title='Machine recovery available']"), "Hide unavailable recovery during startup.");
  assert.equal(button(view, "Switch CLI Profile for Manager").disabled, true);
  await act(async () => task.update({ managerState: { kind: "known", activity: {
    kind: "blocked", actions: ["relaunch"], message: "Connection lost", reason: "error",
  } } }));
  assert.ok(view.querySelector(".tree-task-row [title='Machine recovery available']"));
  assert.equal(button(view, "Switch CLI Profile for Manager").disabled, false);
});

test("offline banner confirms a writer restart twice and switches Manager and reviewer in one click", async t => {
  const task = offlineScenario();
  task.publish({ resource: "cliProfile", value: { id: "desk", config: { name: "Desk", cli: "codex",
    model: "desk", machineId: task.target.id, flags: [] } } });
  task.publish({ resource: "pane", value: { ...pane("pane:writer", "writer", "primary/one"),
    role: { roleId: "role:writer", agent: "writer" }, state: { kind: "unknown", reason: "offline", lastLines: [] } } });
  task.control.handle("cliProfile.switch", () => null);
  const { view } = await openWorkspace(t, task.control);
  const region = banner(view);
  assert.ok(button(region, /Reopen writer on Desk B/));
  assert.ok(button(region, "Switch reviewer to Desk B"));
  assert.equal(view.querySelectorAll("[aria-label='Move reviewer to Machine']").length, 0);
  const requests = () => task.control.requests.filter(r => r.method === "cliProfile.switch").map(r => r.params.input);
  await press(region, /Reopen writer on Desk B/);
  assert.match(region.textContent!, /unsynced changes/i);
  await press(region, "I understand the risk");
  assert.deepEqual(requests(), []);
  await press(region, "Confirm restart");
  assert.deepEqual(requests(), [{ target: { kind: "pane", paneId: "pane:writer" }, profileId: "desk", restartOfflineTerminal: "primary/one" }]);
  await press(region, "Switch Manager to Desk B");
  assert.deepEqual(requests()[1], { target: { kind: "manager", sessionId: "session:demo" }, profileId: "desk" });
  await press(region, "Switch reviewer to Desk B");
  assert.deepEqual(requests()[2], { target: { kind: "pane", paneId: task.reviewer.id }, profileId: "desk" });
});

test("offline recovery uses the Worktree primary and hides writers without an instance", async t => {
  const task = offlineScenario();
  task.updateWorktree({ primaryMachineId: task.target.id });
  const { view } = await openWorkspace(t, task.control);
  const region = banner(view);
  assert.ok(button(region, "Switch reviewer to Desk B"));
  assert.doesNotMatch(region.textContent!, /writer/i);
});

test("LeftoverRecovery inspects and deletes a retained checkout and PaneHandoff opens source or retries", async t => {
  const task = offlineScenario();
  task.publish({ resource: "machine", value: { ...task.source, connection: "online" } });
  task.publish({ resource: "pane", value: { ...task.reviewer, transferProgress: {
    sourceMachineId: task.source.id, targetMachineId: task.target.id, targetProfileId: "desk",
    stage: "transferChanges", pauseReason: "Untracked files exceed 50 MiB" } } });
  task.updateWorktree({ wakeLeftovers: [{ id: "kept", path: "/rd.leftover", branch: "troupe/kept",
    machineId: task.source.id, canDelete: true }] });
  task.control.handle("explorer.list", input => ({ rootId: input.rootId!, path: "", truncated: false,
    entries: [{ name: "draft.txt", path: "draft.txt", kind: "file", hidden: false }] }));
  task.control.handle("worktree.deleteLeftover", () => null);
  task.control.handle("cliProfile.switch", () => null);
  task.control.handle("pane.create", () => task.reviewer);
  const { view } = await openWorkspace(t, task.control);
  assert.ok(view.querySelector(".tree-task-row [title='Machine recovery available']"));
  const region = view.querySelector(".offline-machine-banner")!;
  await press(region, "View leftover");
  assert.match(region.textContent!, /draft\.txt/);
  await press(region, "Delete leftover");
  assert.ok(!task.control.requests.some(r => r.method === "worktree.deleteLeftover"));
  await press(region, "Confirm deletion");
  await press(view, "Toggle Code review team");
  const row = view.querySelector<HTMLButtonElement>(`button[title^='${task.reviewer.name} ·']`);
  assert.ok(row);
  await act(async () => row.click());
  const split = view.querySelector('[aria-label="Pane reviewer"]')!;
  await press(split, "Retry Handoff");
  await press(split, "Open source terminal");
  const deleteRequest = task.control.requests.find(r => r.method === "worktree.deleteLeftover");
  const switchRequest = task.control.requests.find(r => r.method === "cliProfile.switch");
  const createRequest = task.control.requests.find(r => r.method === "pane.create");
  assert.deepEqual(deleteRequest?.params.input, { sessionId: "session:demo", leftoverId: "kept" });
  assert.deepEqual(switchRequest?.params.input, { target: { kind: "pane", paneId: task.reviewer.id }, profileId: "desk" });
  assert.equal(createRequest?.params.input.sourcePaneId, task.reviewer.id);
});

test("an offline Pane shows its saved screen until the attached terminal is live", async t => {
  const task = sessionScenario();
  task.start();
  const worker = { ...rolePane("reader", { kind: "blocked", reason: "permission", message: "Approve the review", actions: [] }),
    lastScreen: "Review is ready for handoff." };
  task.arrange([worker], { kind: "leaf", paneId: worker.id });
  publish(task.control, { resource: "machine", value: {
    id: worker.machineId, config: { name: "Laptop A", canSleep: true }, address: { kind: "ssh", host: "laptop" },
    setup: { kind: "ready" }, connection: "offline", cliHealth: [], toolHealth: [], hcVersionStatus: "supported",
  } });
  const { terminals, streams } = terminalView();
  const { view } = await openWorkspace(t, task.control, terminals);
  await press(view, "Toggle Workspace team");
  const row = view.querySelector<HTMLButtonElement>("button[title^='reader ·']");
  assert.ok(row);
  await act(async () => row.click());
  const split = view.querySelector('[aria-label="Pane reader"]')!;
  assert.match(split.textContent!, /Machine offline · Last saved terminal screen/);
  assert.equal(split.querySelector("pre")?.textContent, worker.lastScreen);
  assert.ok(split.querySelector("[data-pane-input][inert]"), "the saved screen must not accept terminal input");
  assert.doesNotMatch(split.textContent!, /Connecting terminal/);

  await act(async () => publish(task.control, { resource: "pane", value: {
    ...worker, machineId: "machine:another", lastScreen: null,
    state: { kind: "unknown", reason: "offline", lastLines: ["Recent output", "Awaiting approval"] },
  } }));
  assert.equal(split.querySelector("pre")?.textContent, "Recent output\nAwaiting approval");
  const stream = streams.get(worker.id);
  assert.ok(stream, "the terminal can receive a live screen while the saved screen is visible");
  await act(async () => stream.paint(80, 24));
  assert.doesNotMatch(split.textContent!, /Last saved terminal screen|Awaiting approval/);
  assert.ok(split.querySelector("[data-pane-input]:not([inert])"));
});

test("the Pane inspector offers local sign-in, a login terminal, retry after sign-in, and the next frozen tier", async t => {
  const copied = mockClipboard(t);
  const task = sessionScenario();
  task.start();
  const worker: Pane = { ...rolePane("reader", {
    kind: "blocked", reason: "auth", message: "Sign in on the worker", actions: ["openTerminal", "relaunch", "nextLevel"],
  }), terminal: null, currentProfileId: "profile:codex" };
  const machine = { id: worker.machineId, config: { name: "Worker B", canSleep: false }, address: { kind: "ssh" as const, host: "worker-b" },
    setup: { kind: "ready" as const }, connection: "online" as const, cliHealth: [], toolHealth: [], hcVersionStatus: "supported" as const };
  publish(task.control, { resource: "machine", value: machine });
  const { frozenTeam } = task.updateWorktree({});
  task.updateWorktree({ frozenTeam: { ...frozenTeam, team: { ...frozenTeam.team, config: { ...frozenTeam.team.config,
    roles: [{ ...frozenTeam.team.config.roles[0], cliOrder: ["profile:codex", "profile:claude"] }] } },
    cliProfiles: [{ id: "profile:codex", config: { name: "Local", model: "m", cli: "codex", flags: [] } }],
  } });
  task.arrange([worker], { kind: "leaf", paneId: worker.id });
  const shell = pane("pane:shell", "login-shell", "primary/shell");
  task.control.handle("pane.create", () => { publish(task.control, { resource: "pane", value: shell }); return shell; });
  task.control.handle("pane.nextLevel", () => worker);
  task.control.handle("pane.relaunch", () => worker);
  const { terminals } = terminalView();
  const { view } = await openWorkspace(t, task.control, terminals);
  await press(view, "Toggle Workspace team");
  const openReader = async () => {
    const row = view.querySelector<HTMLButtonElement>("button[title^='reader ·']");
    assert.ok(row);
    await act(async () => row.click());
  };
  await openReader();
  const split = view.querySelector('[aria-label="Pane reader"]')!;
  const guidance = /CLI login stays local to each machine and cannot be borrowed across machines/i;
  assert.match(split.textContent!, guidance);
  await press(split, "Copy login command");
  assert.deepEqual(copied, ["ssh -t worker-b codex login"]);
  await press(split, "Retry after sign-in");
  assert.ok(task.control.requests.some(r => r.method === "pane.relaunch" && r.params.input.id === worker.id));
  await press(split, "Switch to next tier");
  assert.ok(task.control.requests.some(r => r.method === "pane.nextLevel" && r.params.input.id === worker.id));
  await press(split, "Open terminal");
  assert.ok(view.querySelector('[aria-label="Pane login-shell"]'));
  assert.ok(task.control.requests.some(r => r.method === "pane.create" && r.params.input.machineId === worker.machineId
    && r.params.input.worktreeId === worker.worktreeId && r.params.input.role === null));
  await openReader();
  await press(view.querySelector('[aria-label="Pane reader"]')!, "Open terminal");
  assert.ok(view.querySelector('[aria-label="Pane login-shell"]'));
  assert.equal(task.control.requests.filter(r => r.method === "pane.create").length, 1);
  await openReader();
  await act(async () => publish(task.control, { resource: "pane", value: { ...worker, state: { kind: "known", activity: { kind: "working" } } } }));
  assert.doesNotMatch(view.querySelector('[aria-label="Pane reader"]')!.textContent!, guidance);
});

test("waiting, delivered, and offline tasks do not render Catch-up across initial connect and long reconnect while N waiting and offline banner work", async t => {
  const task = offlineScenario();
  const current = task.update({
    managerState: { kind: "known", activity: { kind: "blocked", reason: "question", message: "Approve deploy?", actions: [] } },
  });
  const delivered = { ...current, id: "session:delivered", name: "Delivered release", phase: "delivered" as const, worktreeId: "wt:delivered",
    managerState: { kind: "known" as const, activity: { kind: "idle" as const } } };
  task.publish({ resource: "session", value: delivered });
  task.publish({ resource: "worktree", value: { ...task.updateWorktree({}), id: delivered.worktreeId, sessionId: delivered.id,
    activity: { kind: "done" } } });
  const { view, client } = await openWorkspace(t, task.control, undefined, delivered.id);
  const assertNoCatchUp = () => {
    assert.ok(!view.querySelector('[aria-label="Since you were away"]'), "Catch-up region must not render");
    assert.ok(!view.querySelector(".catch-up"), "Catch-up bar must not render");
    assert.ok(!document.querySelector(".catch-up-list"), "Catch-up list portal must not render");
    const sidebarButtons = [...view.querySelectorAll("aside.sidebar button")].map(item => item.textContent?.trim());
    assert.ok(!sidebarButtons.includes("Catch up"), "Sidebar Catch up button must not render");
  };
  assertNoCatchUp();
  const head = view.querySelector("aside.sidebar header.sidebar-head")!;
  assert.ok(head);
  assert.equal(head.querySelectorAll("button").length, 1);
  await press(head, "1 waiting");
  assert.ok(view.querySelector('[aria-label="Session Code review"]'));
  const region = banner(view);
  assert.match(region.textContent!, /Laptop A/);
  assert.ok(button(region, /Desk B.*Ready/));

  let now = Date.now();
  t.mock.method(Date, "now", () => now);
  await act(async () => task.control.disconnect());
  now += 30_001;
  await act(async () => client.retryNow());
  await act(() => task.control.until(() => client.store.getState().status === "connected"));
  assertNoCatchUp();
  const reconnectedHead = view.querySelector("aside.sidebar header.sidebar-head")!;
  assert.ok(reconnectedHead);
  assert.equal(reconnectedHead.querySelectorAll("button").length, 1);
  assert.ok(button(reconnectedHead, "1 waiting"));
  const reconnectedRegion = banner(view);
  assert.match(reconnectedRegion.textContent!, /Laptop A/);
  assert.ok(button(reconnectedRegion, /Desk B.*Ready/));
});
