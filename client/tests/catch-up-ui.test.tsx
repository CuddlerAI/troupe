import { page } from "./dom";
import assert from "node:assert/strict";
import test from "node:test";
import { act } from "react";
import { TerminalPool, type PaneTarget } from "../src/terminal-pool";
import type { Activity, Entity, Pane } from "../src/generated/contract";
import type { StreamEvents } from "../src/hc-link";
import { pane } from "./terminal-scenario";
import { openWorkspace as open, button, press } from "./workspace-dom";
import type { Terminals } from "../src/terminal-view";
import { FakeControl } from "./fake-control";
import { offlineScenario } from "./offline-scenario";
import { sessionScenario, startingManager } from "./session-scenario";

test("a starting Manager cannot switch away from an offline Machine until startup settles", async t => {
  const task = offlineScenario();
  task.publish({ resource: "cliProfile", value: { id: "desk", config: { name: "Desk", cli: "codex",
    model: "desk", machineId: task.target.id, flags: [] } } });
  task.update({ ...startingManager, phase: "draft", worktreeId: null });
  const { view } = await open(t, task.control);
  assert.match(view.querySelector(".offline-machine-banner")!.textContent!, /Machine offline/);
  assert.ok(!view.querySelector(".tree-task-row [title='Machine recovery available']"), "Hide unavailable recovery during startup.");
  await press(view, "Since you were away");
  assert.doesNotMatch(catchUpItems(view).textContent!, /Switch Manager/, "Wait for startup before offering an offline Machine switch.");
  await press(view, "Since you were away");
  await act(async () => task.update({ managerState: { kind: "known", activity: {
    kind: "blocked", actions: ["relaunch"], message: "Connection lost", reason: "error",
  } } }));
  assert.ok(view.querySelector(".tree-task-row [title='Machine recovery available']"));
  assert.equal(button(view, "Switch CLI Profile for Manager").disabled, false);
});

test("offline Catch-up confirms a writer restart twice and takes over a Manager in one click", async t => {
  const task = offlineScenario();
  task.publish({ resource: "cliProfile", value: { id: "desk", config: { name: "Desk", cli: "codex",
    model: "desk", machineId: task.target.id, flags: [] } } });
  task.publish({ resource: "pane", value: { ...pane("pane:writer", "writer", "primary/one"),
    role: { roleId: "role:writer", agent: "writer" }, state: { kind: "unknown", reason: "offline", lastLines: [] } } });
  task.control.handle("cliProfile.switch", () => null);
  const { view } = await open(t, task.control);
  await press(view, "Since you were away");
  const list = catchUpItems(view);
  const requests = () => task.control.requests.filter(r => r.method === "cliProfile.switch").map(r => r.params.input);
  await press(list, /Reopen writer on Desk B/);
  assert.match(list.textContent!, /unsynced changes/i);
  await press(list, "I understand the risk");
  assert.deepEqual(requests(), []);
  await press(list, "Confirm restart");
  assert.deepEqual(requests(), [{ target: { kind: "pane", paneId: "pane:writer" }, profileId: "desk", restartOfflineTerminal: "primary/one" }]);
  await press(list, "Switch Manager to Desk B");
  assert.deepEqual(requests()[1], { target: { kind: "manager", sessionId: "session:demo" }, profileId: "desk" });
  assert.ok(button(view, /Reopen writer on Desk B/));
  assert.ok(button(view, "Switch reviewer to Desk B"));
  assert.equal(view.querySelectorAll("[aria-label='Move reviewer to Machine']").length, 0);
  await press(list, "Switch reviewer to Desk B");
  assert.deepEqual(requests()[2], { target: { kind: "pane", paneId: task.reviewer.id }, profileId: "desk" });
});

test("offline recovery uses the Worktree primary and hides writers without an instance", async t => {
  const task = offlineScenario();
  task.updateWorktree({ primaryMachineId: task.target.id });
  const { view } = await open(t, task.control);
  await press(view, "Since you were away");
  const list = catchUpItems(view);
  assert.ok(button(list, "Switch reviewer to Desk B"));
  assert.doesNotMatch(list.textContent!, /writer/i);
});

test("Catch-up opens the Handoff source, retries the guard and inspects a retained checkout before deletion", async t => {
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
  const { view } = await open(t, task.control);
  assert.ok(view.querySelector(".tree-task-row [title='Machine recovery available']"));
  await press(view, "Since you were away");
  const list = catchUpItems(view);
  await press(list, "View leftover");
  assert.match(list.textContent!, /draft.txt/);
  await press(list, "Delete leftover");
  assert.ok(!task.control.requests.some(r => r.method === "worktree.deleteLeftover"));
  await press(list, "Confirm deletion");
  await press(list, "Retry Handoff");
  await press(list, "Open source terminal");
  const input = (method: string) => task.control.requests.find(r => r.method === method)?.params.input;
  assert.deepEqual(input("worktree.deleteLeftover"), { sessionId: "session:demo", leftoverId: "kept" });
  assert.deepEqual(input("cliProfile.switch"), { target: { kind: "pane", paneId: task.reviewer.id }, profileId: "desk" });
  assert.equal((input("pane.create") as {sourcePaneId: string}).sourcePaneId, task.reviewer.id);
});

test("Catch-up retries archive after the writing Machine returns", async t => {
  const task = offlineScenario();
  task.update({ phase: "delivered" });
  task.updateWorktree({ archiveProgress: { status: "blocked", step: "preflight", waitingMachineId: task.source.id, reason: "Offline" } });
  const { view } = await open(t, task.control);
  await press(view, "Since you were away");
  await act(async () => task.publish({ resource: "machine", value: { ...task.source, connection: "online" } }));
  await press(catchUpItems(view), "Retry archive");
  assert.ok(task.control.requests.some(r => r.method === "worktree.archive"));
});

test("Catch-up shows waiting items before conversation history loads and preserves Reviewed when it arrives", async t => {
  const task = sessionScenario();
  task.start();
  task.update({ managerState: { kind: "known", activity: {
    kind: "blocked", reason: "permission", message: "Approve this release", actions: [],
  } } });
  task.transcribe({ kind: "manager", options: [], text: "The release build passed" });
  const release = task.control.hold("conversation.read");
  const { view } = await open(t, task.control);
  assert.ok(task.control.requests.some(r => r.method === "conversation.read"));
  await press(view, "Since you were away");
  await press(catchUpItems(view), /Approve this release/);
  await act(async () => release());
  assert.match(view.querySelector('[aria-label="Manager conversation"]')!.textContent!, /The release build passed/);
  assert.match(button(catchUpItems(view), /Approve this release/).textContent!, /Reviewed/);
  await press(bar(view), "Dismiss");
  assert.doesNotMatch(view.textContent!, /Since you were away|Catch up/);
});

function bar(view: Element) {
  const region = view.querySelector("section[aria-label='Since you were away']");
  assert.ok(region, "Expected the Catch-up region");
  return region;
}

function catchUpItems(view: Element) {
  const id = button(bar(view), "Since you were away").getAttribute("aria-controls");
  assert.ok(id, "The expanded Catch-up button must identify its list");
  const list = document.getElementById(id);
  assert.ok(list, "The expanded Catch-up list must be accessible");
  return list;
}

function assertCatchUpHidden(view: Element, message: string) {
  assert.doesNotMatch(view.textContent!, /Since you were away|Catch up/, message);
  assert.equal(Boolean(document.querySelector('[aria-label="Catch-up items"]')), false, message);
}

function publish(control: FakeControl, entity: Entity) {
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity } });
}

function rolePane(name: string, activity: Activity): Pane {
  return { ...pane("pane:" + name, name, "primary/" + name), role: { roleId: "role:rd", agent: name },
    state: { kind: "known", activity } };
}

function terminalView() {
  const attached: PaneTarget[] = [];
  const streams = new Map<string, StreamEvents>();
  const screens = new Map<string, HTMLTextAreaElement>();
  const terminals: Terminals = {
    pool: new TerminalPool({
      screen: () => ({ write() {}, resize() {}, accelerate() {}, dispose() {} }),
      attach(target, _cols, _rows, _history, events) {
        attached.push(target);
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
  return { terminals, attached, streams };
}

test("Catch-up opens the target terminal, keeps the other items after client.seen, and returns to a Manager conversation", async t => {
  t.mock.method(document, "hasFocus", () => true);
  const task = sessionScenario();
  const { control } = task;
  task.start();
  const session = task.update({ name: "Deployment" });
  const other = { ...session, id: "session:planning", name: "Planning", phase: "delivered" as const, worktreeId: "wt:planning" };
  publish(control, { resource: "session", value: other });
  publish(control, { resource: "worktree", value: { ...task.updateWorktree({}), id: other.worktreeId, sessionId: other.id } });
  const blocked = rolePane("builder", { kind: "blocked", reason: "auth", message: "Log in on the worker", actions: ["openTerminal"] });
  task.arrange([blocked], { kind: "leaf", paneId: blocked.id });
  publish(control, { resource: "machine", value: {
    id: "machine:spare", config: { name: "Spare worker", canSleep: true }, address: { kind: "ssh", host: "spare" },
    setup: { kind: "ready" }, connection: "offline", cliHealth: [], toolHealth: [], hcVersionStatus: "supported",
  } });
  publish(control, { resource: "pane", value: { ...pane("pane:spare", "spare", null), machineId: "machine:spare" } });
  control.handle("client.seen", ({ target, at }) => {
    if (target.kind === "worktree") task.updateWorktree({ seenAt: at });
    return null;
  });
  const { terminals, attached } = terminalView();
  const { view } = await open(t, control, terminals, other.id);
  assert.match(bar(view).textContent!, /1 waiting · 1 ready to archive · 1 offline/);
  await press(view, "Since you were away");
  const region = catchUpItems(view);
  assert.ok(region.parentElement === document.body, "The Catch-up list should be in the document body Portal");
  assert.deepEqual([...region.querySelectorAll("h3")].map(heading => heading.textContent),
    ["Waiting for input 1", "Ready to archive 1", "Offline machines 1"]);
  assert.ok(button(region, /Spare worker.*1 affected task/));
  assert.ok(!attached.some(item => item.paneId === blocked.id));
  const summary = bar(view);
  const message = "Keep CatchUpBar mounted at workspace level across activeSession changes";
  region.scrollTop = 120;
  const sidebar = view.querySelector("nav[aria-label='Projects and Tasks']")!;
  const targetRow = button(sidebar, /Deployment/);
  await act(async () => { targetRow.focus(); targetRow.click(); });
  assert.ok(view.querySelector('[aria-label="Session Deployment"]'));
  assert.equal(region.isConnected, true, message);
  assert.ok(catchUpItems(view) === region && bar(view) === summary, message);
  assert.equal(region.scrollTop, 120, message);
  assert.ok(document.activeElement === view.querySelector("[data-manager-input]"), "Opening a task focuses its Manager conversation");

  await press(sidebar, /Planning/);
  await press(region, /Log in on the worker/);
  assert.ok(region.isConnected && catchUpItems(view) === region, message);
  assert.ok(attached.some(item => item.paneId === blocked.id && item.hcTerminalId === "primary/builder"));
  const split = view.querySelector('[aria-label="Pane builder"]')!;
  assert.equal(split.querySelector('[role=tab][aria-selected=true]')?.textContent, "Terminal");
  assert.ok(document.activeElement?.closest('[data-pane-input="pane:builder"]'));
  assert.ok(control.requests.some(r => r.method === "client.seen" && r.params.input.target.kind === "worktree"
    && r.params.input.target.worktreeId === "wt:demo"));
  assert.match(button(region, /Log in on the worker/).textContent!, /Reviewed/);
  const delivered = /Planning.*Delivered/;
  assert.doesNotMatch(button(region, delivered).textContent!, /Reviewed/);
  await press(bar(view), "Dismiss");
  assert.equal(view.querySelector("section[aria-label='Since you were away']"), null);
  const sidebarHeader = view.querySelector("aside[aria-label='App sidebar'] header");
  assert.ok(sidebarHeader);
  assert.ok(button(view, "Catch up").closest("header") === sidebarHeader,
    "Dismiss must move Catch up into the sidebar header and free the workspace row");
  await press(sidebarHeader, "Catch up");
  assert.match(button(catchUpItems(view), /Log in on the worker/).textContent!, /Reviewed/);
  await press(catchUpItems(view), delivered);
  assert.equal(view.querySelector('[aria-label="Pane builder"]'), null);
  assert.equal(document.activeElement?.getAttribute("data-manager-input"), other.id);
  assert.match(button(catchUpItems(view), delivered).textContent!, /Reviewed/);
});

test("selecting a delivered task opens its Manager conversation and archive action from another Session", async t => {
  const task = sessionScenario();
  task.start();
  const delivered = task.update({ name: "Release v2", phase: "delivered" });
  task.transcribe({ kind: "manager", text: "The release is ready to archive.", options: [] });
  const other = { ...delivered, id: "session:planning", name: "Planning", phase: "draft" as const, worktreeId: null };
  publish(task.control, { resource: "session", value: other });
  const { view } = await open(t, task.control, undefined, other.id);
  assert.ok(view.querySelector('[aria-label="Session Planning"]'));
  await press(view, "Since you were away");
  await press(catchUpItems(view), /Release v2.*Delivered/);
  const target = view.querySelector('[aria-label="Session Release v2"]');
  assert.ok(target);
  assert.match(target.querySelector('[aria-label="Manager conversation"]')?.textContent ?? "", /The release is ready to archive/);
  assert.ok(button(target, "Archive"));
});

test("a short disconnect preserves the dismissed round and a disconnect over thirty seconds shows the new items", async t => {
  const task = sessionScenario();
  task.start();
  const oldPane = rolePane("old-worker", { kind: "blocked", reason: "question", message: "Choose a branch", actions: [] });
  publish(task.control, { resource: "pane", value: oldPane });
  const { view, client } = await open(t, task.control);
  await press(view, "Dismiss");
  let now = Date.now();
  t.mock.method(Date, "now", () => now);
  async function reconnectAfter(ms: number) {
    await act(async () => task.control.disconnect());
    now += ms;
    await act(async () => client.retryNow());
  }
  await reconnectAfter(30_000);
  assert.ok(button(view, "Catch up"));
  await act(async () => {
    publish(task.control, { resource: "pane", value: { ...oldPane, state: { kind: "closed" } } });
    publish(task.control, { resource: "pane", value: rolePane("night-worker", {
      kind: "blocked", reason: "permission", message: "Approve the build", actions: [],
    }) });
  });
  await reconnectAfter(30_001);
  await press(view, "Since you were away");
  assert.match(catchUpItems(view).textContent!, /night-worker/);
  assert.doesNotMatch(catchUpItems(view).textContent!, /old-worker/);
});

test("an empty control plane offers onboarding without a Catch-up entry", async t => {
  const { view } = await open(t, new FakeControl());
  assert.ok(view.querySelector('[aria-label="Empty view"]'));
  assert.doesNotMatch(view.textContent!, /Since you were away|Catch up/);
});

test("PR branches, done and working Role Panes, and conversation history leave both Catch-up entries hidden", async t => {
  const task = sessionScenario();
  task.start();
  task.updateWorktree({ deliveryBranches: [{ branch: "release-check", prUrl: "https://example.com/pull/17", state: "open" }] });
  for (const value of [rolePane("builder", { kind: "working" }), rolePane("tester", { kind: "done" })])
    publish(task.control, { resource: "pane", value });
  task.transcribe({ user: "Run the build" }, { kind: "manager", text: "Starting the build", options: [] },
    { kind: "roleReport", paneId: "pane:tester", fileIds: [], text: "Build passed" },
    { kind: "managerAnswered", paneId: "pane:tester", prompt: "Review the result?", option: "Yes" },
    { kind: "divider", reason: "handoff" });
  const { view } = await open(t, task.control);
  assert.match(view.querySelector('[aria-label="Manager conversation"]')!.textContent!, /Starting the build/);
  assert.doesNotMatch(view.textContent!, /Since you were away|Catch up/);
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
  const { view } = await open(t, task.control, terminals);
  await press(view, "Since you were away");
  await press(catchUpItems(view), /reader/);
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

test("Catch-up and the Pane inspector offer local sign-in, a login terminal, and the next frozen tier", async t => {
  t.mock.getter(globalThis, "navigator", () => page.navigator as unknown as Navigator);
  const copy = t.mock.method(page.navigator.clipboard, "writeText", async () => {});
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
  const { view } = await open(t, task.control, terminals);
  await press(view, "Since you were away");
  const list = catchUpItems(view);
  const guidance = /CLI login stays local to each machine and cannot be borrowed across machines/i;
  assert.match(list.textContent!, guidance);
  await press(list, "Copy login command");
  assert.deepEqual(copy.mock.calls[0].arguments, ["ssh -t worker-b codex login"]);
  await press(list, "Open terminal");
  assert.ok(view.querySelector('[aria-label="Pane login-shell"]'));
  assert.ok(task.control.requests.some(r => r.method === "pane.create" && r.params.input.machineId === worker.machineId
    && r.params.input.worktreeId === worker.worktreeId && r.params.input.role === null));

  await press(list, /Sign in on the worker/);
  const split = view.querySelector('[aria-label="Pane reader"]')!;
  assert.match(split.textContent!, guidance);
  await press(split, "Copy login command");
  assert.deepEqual(copy.mock.calls[1].arguments, ["ssh -t worker-b codex login"]);
  await press(split, "Retry after sign-in");
  assert.ok(task.control.requests.some(r => r.method === "pane.relaunch" && r.params.input.id === worker.id));
  await press(split, "Switch to next tier");
  assert.ok(task.control.requests.some(r => r.method === "pane.nextLevel" && r.params.input.id === worker.id));
  await press(split, "Open terminal");
  assert.ok(view.querySelector('[aria-label="Pane login-shell"]'));
  assert.equal(task.control.requests.filter(r => r.method === "pane.create").length, 1);
  await act(async () => publish(task.control, { resource: "pane", value: { ...worker, state: { kind: "known", activity: { kind: "working" } } } }));
  assertCatchUpHidden(view, "End the expanded Catch-up round and remove its Portal when the last sign-in clears");
});

async function checkLaterSignIn(task: ReturnType<typeof sessionScenario>, view: Element, clearFirst?: () => void) {
  const composer = view.querySelector<HTMLTextAreaElement>("[data-manager-input]");
  assert.ok(composer);
  await act(async () => composer.focus());
  assert.ok(document.activeElement === composer);
  const later = rolePane("second", { kind: "blocked", reason: "auth", message: "Sign in again", actions: ["openTerminal"] });
  await act(async () => {
    clearFirst?.();
    task.arrange([later], { kind: "leaf", paneId: later.id });
  });
  assert.ok(view.querySelector('button[title="second · Blocked: Sign in again"]'), "Deliver the second login request to the active Session");
  assertCatchUpHidden(view, "Discard empty Catch-up rounds so a later sign-in cannot restore their bar, sidebar entry or Portal");
  assert.ok(document.activeElement === composer, "Keep focus in the composer when a new sign-in arrives without an active Catch-up round");
}

for (const transition of ["working", "switching", "archiving", "executing", "archived"] as const) {
  test(`a later sign-in cannot revive a ready-only Catch-up round after the task changes to ${transition}`, async t => {
    const task = sessionScenario();
    task.start();
    const session = task.update({ name: "Active" });
    const other = { ...session, id: "session:review", worktreeId: "wt:review", name: "Review", phase: "delivered" as const };
    publish(task.control, { resource: "session", value: other });
    const worktree = { ...task.updateWorktree({}), id: other.worktreeId, sessionId: other.id };
    publish(task.control, { resource: "worktree", value: worktree });
    const { view } = await open(t, task.control, undefined, session.id);
    assert.equal(bar(view).querySelector(".catch-up-counts")?.textContent, "1 ready to archive");
    await press(view, "Toggle Active team");
    await act(async () => {
      if (transition === "working" || transition === "switching") {
        const rd = rolePane("rd", { kind: "working" });
        if (transition === "switching") rd.state = { kind: "switching", cause: "manual", from: "a", to: "b" };
        publish(task.control, { resource: "pane", value: { ...rd, sessionId: other.id, worktreeId: worktree.id } });
      } else if (transition === "archiving") {
        publish(task.control, { resource: "worktree", value: { ...worktree, archiveProgress: { status: "running", step: "cleanup" } } });
      } else {
        publish(task.control, { resource: "session", value: { ...other, phase: transition } });
      }
    });
    assertCatchUpHidden(view, "End the current round as soon as no task is ready to archive");
    await checkLaterSignIn(task, view);
  });
}

test("Manager activity keeps the expanded Catch-up round until a Role resumes, then it stays closed", async t => {
  const task = sessionScenario();
  task.start();
  task.update({ phase: "delivered", name: "Review" });
  const { view } = await open(t, task.control);
  await press(view, "Since you were away");
  assert.ok(button(catchUpItems(view), /Review.*Delivered/));
  for (const change of [
    { conversationState: { kind: "replying" } },
    { conversationState: { kind: "ready" }, managerState: { kind: "known", activity: { kind: "working" } } },
    { managerState: { kind: "switching", cause: "manual", from: "a", to: "b" } },
  ] as const) {
    await act(async () => { task.update(change); });
    assert.equal(bar(view).querySelector(".catch-up-counts")?.textContent, "1 ready to archive");
    assert.ok(button(catchUpItems(view), /Review.*Delivered/));
  }
  const setActivity = (kind: "working" | "done") => {
    const rd = rolePane("rd", { kind });
    task.arrange([rd], { kind: "leaf", paneId: rd.id });
  };
  await act(async () => setActivity("working"));
  assertCatchUpHidden(view, "Close the expanded list when its last task resumes");
  const composer = view.querySelector<HTMLTextAreaElement>("[data-manager-input]")!;
  await act(async () => composer.focus());
  assert.ok(document.activeElement === composer);
  await act(async () => setActivity("done"));
  assert.ok(button(view.querySelector(".closure-strip")!, "Archive"));
  assertCatchUpHidden(view, "Discard the empty round instead of reopening it after the rerun");
  assert.ok(document.activeElement === composer, "Keep focus in the composer after the task finishes");
});

for (const connection of ["while connected", "on reconnect after exactly thirty seconds"]) {
  test(`an expanded Catch-up round ends when its only sign-in clears ${connection}`, async t => {
    const task = sessionScenario();
    task.start();
    const first = rolePane("first", { kind: "blocked", reason: "auth", message: "Sign in first", actions: ["openTerminal"] });
    task.arrange([first], { kind: "leaf", paneId: first.id });
    const { view, client } = await open(t, task.control);
    await press(view, "Toggle Workspace team");
    await press(view, "Since you were away");
    assert.ok(button(catchUpItems(view), /Sign in first/));
    const clearFirst = () => publish(task.control, { resource: "pane", value: { ...first, state: { kind: "known", activity: { kind: "working" } } } });
    if (connection === "while connected") {
      await checkLaterSignIn(task, view, clearFirst);
    } else {
      let now = Date.now();
      t.mock.method(Date, "now", () => now);
      await act(async () => task.control.disconnect());
      clearFirst();
      now += 30_000;
      await act(async () => client.retryNow());
      assertCatchUpHidden(view, "On a short reconnect, end the round if its last sign-in cleared while offline");
      await press(view, "Toggle Workspace team");
      await checkLaterSignIn(task, view);
    }
  });
}

test("a frozen Session's initial sign-in cannot start Catch-up for a later sign-in in an active Session", async t => {
  const task = sessionScenario();
  task.start();
  const session = task.update({ name: "Active" });
  const worktree = task.updateWorktree({});
  const frozen = { ...session, phase: "abandoning" as const, id: "session:frozen", name: "Frozen", worktreeId: "wt:frozen" };
  const first = { ...rolePane("first", { kind: "blocked", reason: "auth", message: "Sign in first", actions: ["openTerminal"] }),
    sessionId: frozen.id, worktreeId: frozen.worktreeId };
  publish(task.control, { resource: "session", value: frozen });
  publish(task.control, { resource: "worktree", value: { ...worktree, id: frozen.worktreeId, sessionId: frozen.id,
    layout: { kind: "leaf", paneId: first.id } } });
  publish(task.control, { resource: "pane", value: first });
  const { view } = await open(t, task.control, undefined, session.id);
  assertCatchUpHidden(view, "Filter the frozen sign-in before deciding whether to start a Catch-up round");
  await press(view, "Toggle Active team");
  await checkLaterSignIn(task, view);
});

test("a live sign-in request leaves Catch-up hidden when the initial summary was empty", async t => {
  const task = sessionScenario();
  task.start();
  const { view } = await open(t, task.control);
  assert.doesNotMatch(view.textContent!, /Since you were away|Catch up/);
  await press(view, "Toggle Workspace team");

  const worker = rolePane("active-reader", { kind: "blocked", reason: "auth", message: "Sign in now", actions: ["openTerminal"] });
  await act(async () => task.arrange([worker], { kind: "leaf", paneId: worker.id }));
  assert.ok(view.querySelector('button[title="active-reader · Blocked: Sign in now"]'));
  assert.doesNotMatch(view.textContent!, /Since you were away|Catch up/,
    "An empty initial summary must not start a Catch-up round for a later sign-in request");
});

test("a moved Role that needs sign-in can reopen a reviewed Catch-up round until unblocked", async t => {
  const task = offlineScenario();
  const { view } = await open(t, task.control);
  await press(view, "Since you were away");
  await press(catchUpItems(view), /Laptop A/);
  await press(bar(view), "Dismiss");
  assert.doesNotMatch(view.textContent!, /Since you were away|Catch up/);
  const moved = { ...task.reviewer, machineId: task.target.id, terminal: null };
  task.control.handle("pane.move", () => {
    task.publish({ resource: "pane", value: moved });
    return moved;
  });
  await press(view.querySelector("[aria-label='Offline machines in this task']")!, /Desk B.*Ready/);
  const setActivity = (activity: Activity) => act(async () =>
    task.publish({ resource: "pane", value: { ...moved, state: { kind: "known", activity } } }));
  await setActivity({ kind: "blocked", reason: "auth", message: "Sign in after moving", actions: ["openTerminal", "nextLevel"] });
  await press(view, "Catch up");
  const list = catchUpItems(view);
  assert.match(button(list, /Laptop A/).textContent!, /Reviewed/);
  assert.match(bar(view).textContent!, /1 waiting/);
  assert.match(list.textContent!, /Sign in on Desk B/);
  for (const label of ["Open terminal", "Copy login command", "Switch to next tier"]) assert.ok(button(list, label));
  task.control.handle("pane.resume", () => moved);
  await press(list, "Retry after sign-in");
  assert.ok(task.control.requests.some(r => r.method === "pane.resume" && r.params.input.id === moved.id));
  await setActivity({ kind: "working" });
  assert.doesNotMatch(list.textContent!, /Waiting for input|Copy login command|Sign in after moving/);
  assert.match(button(list, /Laptop A/).textContent!, /Reviewed/);
});
