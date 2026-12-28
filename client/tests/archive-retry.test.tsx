import "./dom";
import assert from "node:assert/strict";
import test from "node:test";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { ArchiveProgressView } from "../src/archive-progress";
import { ControlClient } from "../src/control-client";
import type { ArchiveProgress } from "../src/generated/contract";
import { answerConfirmation } from "./confirm-dialog";
import { FakeRpcError } from "./fake-control";
import { offlineScenario } from "./offline-scenario";
import { sessionScenario } from "./session-scenario";
import { pane } from "./terminal-scenario";
import { button, openWorkspace, press } from "./workspace-dom";

const blocker = { status: "blocked", step: "checkDirectories", reason: "/w/rd (process 123: sleep 300)", waitingMachineId: null } as const;
const running = { status: "running", step: "checkDirectories" } as const;
const pausedToast = "Archive is still paused — see blocker above";
const holder = { machineId: "machine:primary", pid: 123, cwd: "/w/rd", command: "sleep 300", started: "813492" };
const olderHolder = { machineId: "machine:primary", pid: 456, cwd: "/w/qa" };

function delivered(archiveProgress: ArchiveProgress = blocker) {
  const scenario = sessionScenario();
  scenario.start();
  scenario.update({ phase: "delivered" });
  scenario.updateWorktree({ archiveProgress });
  return scenario;
}

for (const method of ["worktree.archive", "worktree.abandon"] as const) {
  test(`${method} only sends the displayed process identities after explicit confirmation`, async t => {
    const other = { machineId: "machine:remote", pid: 123, cwd: "/work/qa", started: "Wed Dec  9 15:09:03 2026" };
    const scenario = delivered({ ...blocker, holders: [holder, olderHolder, other] });
    if (method === "worktree.abandon") scenario.update({ phase: "abandoning" });
    const { control } = scenario;
    const { view, client } = await openWorkspace(t, control, undefined, "session:demo");
    const worktree = client.store.getState().snapshot.worktrees[0];
    control.handle(method, () => worktree);
    const reply = control.hold(method);
    const banner = view.querySelector(".archive-progress")!;
    const toggle = button(banner, "Stop processes & retry");
    const confirm = () => banner.querySelector('[aria-label="Confirm process stop"]');
    assert.equal(confirm(), null);
    await press(banner, "Stop processes & retry");
    assert.equal(toggle.getAttribute("aria-expanded"), "true");
    assert.match(confirm()!.textContent!, /Stop 2 processes holding these folders and retry\?/);
    const rows = [...confirm()!.querySelectorAll("li")].map(row => row.textContent!);
    assert.equal(rows.length, 2);
    assert.match(rows[0], /PID 123 · sleep 300/);
    assert.ok(rows[0].includes(holder.cwd) && rows[1].includes(other.cwd));
    assert.doesNotMatch(rows[1], /sleep|undefined|null/);
    await press(banner, "Cancel");
    assert.equal(confirm(), null);
    await press(banner, "Stop processes & retry");
    await act(async () => { document.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Escape", bubbles: true })); });
    assert.equal(confirm(), null);
    assert.equal(control.requests.filter(request => request.method === method).length, 0);
    await press(banner, "Stop processes & retry");
    await press(banner, "Confirm stop & retry");
    assert.equal(button(banner, "Stopping...").disabled, true);
    assert.equal(button(banner, "Retry archive").disabled, true);
    assert.deepEqual(control.requests.filter(request => request.method === method).map(request => request.params.input), [{
      id: worktree.id, stopHolders: [holder, other].map(({ machineId, pid, started }) => ({ machineId, pid, started })),
    }]);
    await act(async () => reply());
    assert.equal(confirm(), null);
    assert.equal(button(banner, "Retry archive").disabled, false);
  });
}

test("only directory blockers with a known start time expose process confirmation", async t => {
  const scenario = delivered();
  const { view } = await openWorkspace(t, scenario.control, undefined, "session:demo");
  const banner = view.querySelector(".archive-progress")!;
  for (const archiveProgress of [blocker, { ...blocker, holders: [] },
    { ...blocker, holders: [olderHolder, { ...holder, started: "  " }] },
    { ...blocker, step: "preflight" as const, holders: [holder] }]) {
    await act(async () => scenario.updateWorktree({ archiveProgress }));
    assert.deepEqual([...banner.querySelectorAll("button")].map(item => item.textContent), ["Retry archive"]);
  }
});

test("confirmation survives equivalent snapshots and closes on a changed blocker or process identity", async t => {
  const original = { ...blocker, holders: [holder] };
  const scenario = delivered(original);
  const { view } = await openWorkspace(t, scenario.control, undefined, "session:demo");
  const banner = view.querySelector(".archive-progress")!;
  const confirmation = () => banner.querySelector('[aria-label="Confirm process stop"]');
  for (const change of [{ ...original, reason: "A different folder is busy" },
    { ...original, holders: [{ ...holder, started: "919001" }] },
    { ...original, holders: [{ ...holder, cwd: "/w/subfolder" }] },
    { ...original, holders: [{ ...holder, command: "sleep 20" }] },
    { ...original, holders: [holder, olderHolder] }]) {
    await act(async () => scenario.updateWorktree({ archiveProgress: original }));
    await press(banner, "Stop processes & retry");
    await act(async () => scenario.updateWorktree({ archiveProgress: { ...original, holders: [{ ...holder }] } }));
    assert.match(confirmation()!.textContent!, /Stop 1 process holding these folders and retry\?/);
    await act(async () => scenario.updateWorktree({ archiveProgress: change }));
    assert.equal(confirmation(), null);
  }
  await act(async () => scenario.updateWorktree({ archiveProgress: original }));
  await press(banner, "Stop processes & retry");
  await act(async () => {
    scenario.updateWorktree({ archiveProgress: running });
    scenario.updateWorktree({ archiveProgress: original });
  });
  assert.equal(confirmation(), null, "A completed recheck requires a new confirmation even if the holders match again");
  assert.equal(scenario.control.requests.filter(request => request.method === "worktree.archive").length, 0);
});

test("same-turn running and blocked events acknowledge every retry and ignore unrelated seen updates", async t => {
  const scenario = delivered();
  const { control } = scenario;
  const { view, client } = await openWorkspace(t, control, undefined, "session:demo");
  const worktree = client.store.getState().snapshot.worktrees[0];
  control.handle("worktree.archive", () => ({ ...worktree, archiveProgress: running }));
  control.handle("client.seen", ({ at }) => {
    scenario.updateWorktree({ seenAt: at });
    return null;
  });
  const banner = view.querySelector(".archive-progress")!;
  for (let attempt = 1; attempt <= 3; attempt++) {
    const reply = control.hold("worktree.archive");
    await press(banner, "Retry archive");
    await act(async () => client.call("client.seen", { target: { kind: "worktree", worktreeId: worktree.id }, at: new Date().toISOString() }));
    assert.equal(button(banner, "Retrying...").disabled, true);
    assert.equal(view.querySelector<HTMLFieldSetElement>(".session-body")!.disabled, false);
    assert.doesNotMatch(banner.textContent!, new RegExp(`attempt ${attempt}\\)`));
    if (attempt === 2) {
      await act(async () => reply());
      assert.equal(button(banner, "Retrying...").disabled, true, "A running RPC result must wait for a new archive state");
    }
    await act(async () => {
      scenario.updateWorktree({ archiveProgress: running });
      scenario.updateWorktree({ archiveProgress: blocker });
    });
    assert.match(banner.textContent!, new RegExp(`Still paused · Checked \\d{2}:\\d{2}:\\d{2} \\(attempt ${attempt}\\)`));
    assert.equal(view.querySelector('.toast-item[role="alert"]')?.textContent, pausedToast);
    if (attempt !== 2) await act(async () => reply());
    assert.equal(button(banner, "Retry archive").disabled, false);
  }
  assert.equal(control.requests.filter(request => request.method === "worktree.archive").length, 3);
});

for (const timing of ["before", "after"] as const) {
  test(`an activity update ${timing} the running RPC reply keeps the preflight retry pending`, async t => {
    const preflight = { ...blocker, step: "preflight" } as const;
    const scenario = delivered(preflight);
    scenario.updateWorktree({ activity: { kind: "idle" } });
    const { control } = scenario;
    const { view, client } = await openWorkspace(t, control, undefined, "session:demo");
    const worktree = client.store.getState().snapshot.worktrees[0];
    const checking = { status: "running", step: "preflight" } as const;
    control.handle("worktree.archive", () => ({ ...worktree, archiveProgress: checking }));
    const reply = control.hold("worktree.archive");
    const banner = view.querySelector(".archive-progress")!;
    await press(banner, "Retry archive");
    if (timing === "after") await act(async () => reply());
    await act(async () => scenario.updateWorktree({ activity: { kind: "working" } }));
    if (timing === "before") await act(async () => reply());

    const message = "Unrelated worktree updates without an archiveProgress change must not settle an in-flight archive retry";
    const retry = banner.querySelector("button")!;
    assert.equal(retry.textContent, "Retrying...", message);
    assert.equal(retry.disabled, true, message);
    assert.doesNotMatch(banner.textContent!, /Still paused/, message);
    assert.equal(view.querySelector(".toast-item"), null, message);
    await act(async () => {
      scenario.updateWorktree({ archiveProgress: checking });
      scenario.updateWorktree({ archiveProgress: preflight });
    });
    assert.match(banner.textContent!, /Still paused · Checked \d{2}:\d{2}:\d{2} \(attempt 1\)/);
    assert.equal(view.querySelector('.toast-item[role="alert"]')?.textContent, pausedToast);
    assert.equal(button(banner, "Retry archive").disabled, false);
  });
}

test("changing worktrees closes process confirmation and replacing the client clears an in-flight retry", async t => {
  const { control } = delivered({ ...blocker, holders: [holder] });
  const previous = new ControlClient(control.open, "old-desktop");
  const next = new ControlClient(control.open, "new-desktop");
  const view = document.body.appendChild(document.createElement("div"));
  const root = createRoot(view);
  t.after(() => act(() => { root.unmount(); previous.stop(); next.stop(); view.remove(); }));
  previous.start();
  next.start();
  await control.until(() => [previous, next].every(client => client.store.getState().status === "connected"));
  const worktree = previous.store.getState().snapshot.worktrees[0];
  const notify = t.mock.fn();
  const render = (client: ControlClient, task = worktree) => act(async () => root.render(
    <ArchiveProgressView client={client} worktree={task} abandoning={false} onNotify={notify} />
  ));
  control.handle("worktree.archive", () => worktree);
  const reply = control.hold("worktree.archive");
  await render(previous, { ...worktree, archiveProgress: { status: "notStarted" } });
  assert.equal(view.querySelector(".archive-progress"), null);
  await render(previous);
  await press(view, "Stop processes & retry");
  await render(previous, { ...worktree, id: "wt:other" });
  assert.equal(view.querySelector('[aria-label="Confirm process stop"]'), null);
  await render(previous);
  await press(view, "Retry archive");
  assert.equal(button(view, "Retrying...").disabled, true);
  await render(next);
  assert.equal(view.querySelector("button")?.textContent, "Retry archive", "Clear pending retry feedback when the client changes");
  assert.equal(button(view, "Retry archive").disabled, false);
  await act(async () => reply());
  assert.equal(notify.mock.callCount(), 0);
  assert.doesNotMatch(view.textContent!, /Still paused/);
  await press(view, "Retry archive");
  assert.equal(notify.mock.callCount(), 1);
  assert.match(view.textContent!, /attempt 1/);
});

function addModel({ control }: ReturnType<typeof sessionScenario>) {
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "cliProfile", value: {
    id: "cli-profile:dev", config: { name: "Dev", cli: "codex", model: "test-model", reasoning: "high", flags: [] },
  } } } });
}

test("early abandonment blockers keep live Manager replies and attachments available without model switching", async t => {
  const scenario = delivered({ ...blocker, step: "preflight" });
  addModel(scenario);
  scenario.update({ managerState: { kind: "known", activity: { kind: "idle" } } });
  scenario.transcribe({ kind: "manager", text: "Check delivery PRs?", options: ["Check PRs"] });
  const { control } = scenario;
  control.handle("conversation.send", () => null);
  const { view } = await openWorkspace(t, control, undefined, "session:demo");
  const composer = view.querySelector(".conversation-input")!;
  assert.equal(button(composer, "Manager model").disabled, false);
  await act(async () => scenario.update({ phase: "abandoning" }));
  for (const step of ["preflight", "copyFiles", "stopManager"] as const) {
    await act(async () => scenario.updateWorktree({ archiveProgress: { ...blocker, step } }));
    assert.equal(composer.querySelector("textarea")!.disabled, false, step);
    assert.equal(button(composer, "Attach file").disabled, false, step);
    assert.equal(button(view, "Check PRs").disabled, false, step);
    assert.equal(button(composer, "Manager model").disabled, true, step);
  }
  await press(view, "Check PRs");
  assert.deepEqual(control.requests.filter(r => r.method === "conversation.send").map(r => r.params.input),
    [{ sessionId: "session:demo", text: "Check PRs" }]);
  await act(async () => scenario.updateWorktree({ archiveProgress: { ...blocker, step: "readConversation" } }));
  assert.equal(composer.querySelector("textarea")!.disabled, true);
  assert.equal(button(view, "Check PRs").disabled, true);
});

test("early abandonment freezes standby dispatch and spawning even with a live Manager", async t => {
  const scenario = delivered({ ...blocker, step: "preflight" });
  addModel(scenario);
  const { view } = await openWorkspace(t, scenario.control, undefined, "session:demo");
  await press(view, "Toggle Workspace team");
  await press(view, "On call (1)");
  await press(view, "RD frontend");
  const dispatch = view.querySelector(".dispatch-form")!;
  assert.equal(dispatch.querySelector("input")!.disabled, false);
  assert.equal(button(dispatch, "Spawn RD frontend pane directly").disabled, false);
  await act(async () => scenario.update({ phase: "abandoning" }));
  assert.equal(dispatch.querySelector("input")!.disabled, true);
  assert.equal(dispatch.querySelector("input")!.placeholder, "Dispatch paused");
  assert.equal(button(dispatch, "Dispatch").disabled, true);
  assert.equal(button(view, "Default model for RD frontend").disabled, true);
  assert.doesNotMatch(dispatch.textContent!, /Spawn/);
  assert.match(dispatch.textContent!, /Archive paused/);
});

test("early abandonment leaves the Role grid and Pane available for inspection only", async t => {
  const scenario = delivered({ ...blocker, step: "preflight" });
  addModel(scenario);
  const rd = { ...pane("pane:rd", "rd", null), role: { roleId: "role:rd", agent: "rd" }, automaticModel: false };
  const other = { ...pane("pane:rd2", "rd2", "primary/t2"), role: { roleId: "role:rd", agent: "rd2" } };
  scenario.arrange([{ ...rd, state: { kind: "known", activity: { kind: "blocked", reason: "error", message: "Exited",
    actions: ["resume", "relaunch", "nextLevel"] } } }, other], {
    kind: "split", direction: "horizontal", ratio: 0.5, first: { kind: "leaf", paneId: rd.id }, second: { kind: "leaf", paneId: other.id },
  });
  const { view } = await openWorkspace(t, scenario.control, undefined, "session:demo");
  await press(view, "Toggle Workspace team");
  await press(view, "Open RD frontend terminals grid");
  const grid = view.querySelector(".right-split")!;
  assert.equal(button(grid, "+ Add").disabled, false);
  assert.equal(button(grid, "Switch CLI Profile for rd").disabled, false);
  await act(async () => scenario.update({ phase: "abandoning" }));
  assert.doesNotMatch(grid.textContent!, /\+ Add/);
  assert.equal(button(grid, "Switch CLI Profile for rd").disabled, true);
  await press(grid, "Focus");
  const instance = view.querySelector('[aria-label="Pane rd"]')!;
  assert.equal(button(instance, "Switch CLI Profile for rd").disabled, true);
  assert.doesNotMatch(instance.textContent!, /\+ Add|Resume|Relaunch|Return to auto|Close/);
  await press(instance, "Model");
  assert.doesNotMatch(instance.textContent!, /Switch to next tier|Return to automatic/);
});

test("early abandonment blockers explain paused chat when the Manager is missing or stopped", async t => {
  const scenario = delivered({ ...blocker, step: "preflight" });
  const live = scenario.update({ phase: "abandoning", managerState: { kind: "known", activity: { kind: "idle" } } });
  const { view } = await openWorkspace(t, scenario.control, undefined, "session:demo");
  const composer = view.querySelector(".conversation-input")!;
  for (const change of [{ managerTerminal: null }, { managerState: { kind: "closed" } }, { conversationState: { kind: "stopped" } }] as const) {
    await act(async () => scenario.update({ ...live, ...change }));
    assert.equal(composer.querySelector("textarea")!.disabled, true);
    assert.equal(composer.querySelector("textarea")!.placeholder, "Archive paused — resolve the blocker above, then click Retry archive.");
    assert.equal(composer.querySelector(".manager-status")?.textContent, "Archive paused · Resolve the blocker above, then click Retry archive");
  }
});

test("abandonment waiting to start shows progress without an action", async t => {
  const scenario = delivered({ status: "notStarted" });
  scenario.update({ phase: "abandoning" });
  const { view } = await openWorkspace(t, scenario.control, undefined, "session:demo");
  const banner = view.querySelector(".archive-progress");
  assert.equal(banner?.textContent, "Abandoning task");
  assert.equal(banner.querySelector("button"), null);
  const composer = view.querySelector(".conversation-input")!;
  assert.equal(composer.querySelector(".manager-status")?.textContent, "Abandoning task");
  assert.equal(composer.querySelector("textarea")!.disabled, true);
  assert.equal(composer.querySelector("textarea")!.placeholder, "Archiving in progress...");
});

test("Archive acknowledges a direct preflight block and displays a later RPC failure below the blocker", async t => {
  const noHosting = { ...blocker, step: "preflight", reason: "No hosting authorization" } as const;
  const scenario = delivered({ status: "notStarted" });
  const { control } = scenario;
  const { view, client } = await openWorkspace(t, control, undefined, "session:demo");
  control.handle("worktree.archive", () => scenario.updateWorktree({ archiveProgress: noHosting }));
  await press(view.querySelector(".closure-strip")!, "Archive");
  await answerConfirmation(true);
  const banner = view.querySelector(".archive-progress")!;
  assert.match(banner.textContent!, /No hosting authorization/);
  assert.equal(view.querySelector('.toast-item[role="alert"]')?.textContent, "Archive paused — see the blocker in the conversation");
  control.handle("worktree.archive", () => client.store.getState().snapshot.worktrees[0]);
  await press(banner, "Retry archive");
  assert.match(banner.textContent!, /Still paused · Checked \d{2}:\d{2}:\d{2} \(attempt 1\)/);
  control.handle("worktree.archive", () => { throw new FakeRpcError("Request rejected", -32602); });
  await press(banner, "Retry archive");
  assert.match(banner.querySelector("[role=alert]")?.textContent ?? "", /Request rejected/);
  assert.equal(button(banner, "Retry archive").disabled, false);
  assert.match(banner.textContent!, /attempt 1/);
});

test("frozen archive state explains disabled Manager and standby inputs, and updates the task badges", async t => {
  const scenario = delivered({ status: "notStarted" });
  const { control } = scenario;
  addModel(scenario);
  const { view } = await openWorkspace(t, control, undefined, "session:demo");
  const composer = view.querySelector(".conversation-input")!;
  const managerModel = button(composer, "Manager model");
  assert.equal(managerModel.disabled, false);
  const input = composer.querySelector("textarea")!;
  await press(view, "Toggle Workspace team");
  await press(view, "On call (1)");
  await press(view, "RD frontend");
  const dispatch = view.querySelector<HTMLFormElement>(".dispatch-form")!;
  assert.equal(dispatch.querySelector("input")!.disabled, false);
  await press(composer, "Manager model");
  assert.equal(managerModel.getAttribute("aria-expanded"), "true");
  assert.ok(document.body.querySelector(".combo-popover"));
  await act(async () => {
    scenario.update({ managerTerminal: null, managerState: { kind: "closed" }, conversationState: { kind: "stopped" } });
    scenario.updateWorktree({ archiveProgress: blocker });
  });
  assert.equal(composer.querySelector(".manager-status")?.textContent, "Archive paused · Resolve the blocker above, then click Retry archive");
  assert.equal(input.placeholder, "Archive paused — resolve the blocker above, then click Retry archive.");
  assert.equal(managerModel.disabled, true);
  assert.equal(managerModel.getAttribute("aria-expanded"), "false");
  assert.equal(document.body.querySelector(".combo-popover"), null);
  assert.equal(input.disabled, true);
  assert.equal(view.querySelector(".topbar .badge-amber")?.textContent, "Archive paused");
  assert.ok(view.querySelector('.tree-task-row .progress-blocked[title="Archive paused"] svg'));
  assert.match(dispatch.textContent!, /Archive paused — resolve the blocker in the conversation view\./);
  assert.equal(dispatch.querySelector("input")!.disabled, true);
  assert.equal(button(dispatch, "Dispatch").disabled, true);

  await act(async () => {
    scenario.update({ managerTerminal: { machineId: "machine:primary", hcTerminalId: "primary/m1" },
      managerState: { kind: "known", activity: { kind: "idle" } }, conversationState: { kind: "ready" } });
    scenario.updateWorktree({ archiveProgress: running });
  });
  assert.equal(view.querySelector(".topbar .badge-blue")?.textContent, "Archiving");
  assert.equal(composer.querySelector(".manager-status")?.textContent, "Archiving task · Verifying idle folders");
  assert.equal(managerModel.disabled, true);
  assert.equal(input.disabled, true);
  assert.equal(input.placeholder, "Archiving in progress...");
  assert.match(dispatch.textContent!, /Archiving is in progress; task dispatch is paused\./);
  assert.equal(dispatch.querySelector("input")!.disabled, true, "A Manager with a terminal cannot dispatch during archive");
  assert.equal(view.querySelector('.tree-task-row [title="Archive paused"]'), null);
  await act(async () => scenario.update({ phase: "abandoning" }));
  assert.equal(view.querySelector(".topbar .badge-blue")?.textContent, "Abandoning");
  assert.equal(composer.querySelector(".manager-status")?.textContent, "Abandoning task · Verifying idle folders");
  await act(async () => scenario.updateWorktree({ archiveProgress: { status: "completed", pending: [] } }));
  assert.equal(dispatch.querySelector("input")!.disabled, true, "Keep dispatch disabled when completion arrives before the archived Session");
  await act(async () => scenario.update({ phase: "archived" }));
  assert.equal(view.querySelector(".dispatch-form"), null);
  const terminal = view.querySelector('[aria-label="Roles panel"]');
  assert.match(terminal?.textContent ?? "", /archived/i);
  assert.doesNotMatch(terminal!.textContent!, /Archiving is in progress/);
});

test("ArchiveProgressView retries archive after the offline writing Machine comes back online", async t => {
  const task = offlineScenario();
  task.update({ phase: "delivered" });
  const worktree = task.updateWorktree({
    archiveProgress: { status: "blocked", step: "preflight", waitingMachineId: task.source.id, reason: "Offline" },
  });
  task.control.handle("worktree.archive", () => ({ ...worktree, archiveProgress: { status: "running", step: "preflight" } }));
  const { view } = await openWorkspace(t, task.control);
  const progress = view.querySelector(".archive-progress")!;
  assert.match(progress.textContent!, /Offline/);
  await act(async () => task.publish({ resource: "machine", value: { ...task.source, connection: "online" } }));
  await press(progress, "Retry archive");
  assert.deepEqual(
    task.control.requests.filter(r => r.method === "worktree.archive").map(r => r.params.input),
    [{ id: worktree.id }],
  );
});
