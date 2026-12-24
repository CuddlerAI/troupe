import "./dom";
import assert from "node:assert/strict";
import test, { type TestContext } from "node:test";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { SessionCollectorApprovals } from "../src/collector-approvals";
import { ControlClient } from "../src/control-client";
import type { Project, ProjectBoardState } from "../src/generated/contract";
import { ProjectHome } from "../src/project-home";
import { FakeControl, FakeRpcError } from "./fake-control";
import { button, click } from "./dom";

async function mount(t: TestContext, route: "home" | "session") {
  const control = new FakeControl();
  const sessionId = "session:checks";
  const project: Project = { id: "project:checks", hostingAccess: "unsupported",
    config: { name: "Checks", primaryMachineId: "machine:dev", repositories: [] } };
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "project", value: project } } });
  let board: ProjectBoardState = {
    projectId: project.id, integrationBranch: "main", revision: 1, undoDepth: 1,
    managers: [{ id: "manager:checks", projectId: project.id,
      config: { name: "Checks", handbook: "", scope: "", cliOrder: ["profile:dev"], defaultTeamId: "team:dev" } }],
    teams: [], layout: [], snapshots: {}, diagnostics: {}, customWidgets: [], widgets: [],
    approvals: ["first", "second"].map(widgetId => ({
      widgetId, sessionId, status: "PendingApproval", fingerprint: widgetId, commandPreview: widgetId,
    })),
  };
  let failed = false;
  control.handle("projectBoard.get", () => board);
  control.handle("projectBoard.close", () => null);
  control.handle("session.create", () => { throw new FakeRpcError("Task unavailable", -32603); });
  control.handle("projectBoard.decideApproval", ({ widgetId, approve }) => {
    if (failed) throw new FakeRpcError("Decision unavailable", -32603);
    board = { ...board, approvals: board.approvals.map(entry => entry.widgetId === widgetId
      ? { ...entry, status: approve ? "Approved" : "Rejected" } : entry) };
    return board;
  });
  const client = new ControlClient(control.open, "approval-client");
  const host = document.body.appendChild(document.createElement("div"));
  const root = createRoot(host);
  t.after(() => act(() => { root.unmount(); client.stop(); host.remove(); }));
  client.start();
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(client.store.getState().status, "connected");
  await act(async () => root.render(route === "session"
    ? <SessionCollectorApprovals client={client} projectId={project.id} sessionId={sessionId} />
    : <ProjectHome client={client} project={project} snapshot={client.store.getState().snapshot}
        sidebarToggle={null} notices={null} roleDefaultModels={{}} openSession={assert.fail} />));
  return {
    host, fail(next: boolean) { failed = next; },
    decide: (id: string, name: string) => click(button(host.querySelector(`[role="group"][aria-label="${id}"]`)!, name)),
    successes: () => [...host.querySelectorAll('.toast-item[role="status"][data-level="success"]')].map(el => el.textContent),
  };
}

test("Project approvals keep an existing task error visible without adding a success or saved pill entry", async t => {
  const { host, decide, successes } = await mount(t, "home");
  assert.equal(host.querySelector(".home-undo"), null);
  const pill = host.querySelector(".home-save-pill")!.textContent;
  await click(host.querySelector<HTMLButtonElement>('button[aria-label="More widget actions"]')!);
  const taskItem = [...document.querySelectorAll<HTMLButtonElement>('[role="menuitem"]')].find(el => el.textContent === "New Widget Task");
  assert.ok(taskItem);
  await click(taskItem);
  assert.match(host.querySelector('[role="alert"]')!.textContent!, /Task unavailable/);
  await decide("first", "Approve & Run");
  assert.equal(host.querySelector('[aria-label="first"]'), null);
  assert.ok(host.querySelector('[role="alert"]'));
  assert.deepEqual(successes(), []);
  assert.equal(host.querySelector(".home-save-pill")!.textContent, pill);
});

for (const route of ["home", "session"] as const) {
  test(`${route} approval feedback yields to errors and a successful retry expires after three seconds`, async t => {
    t.mock.timers.enable({ apis: ["setTimeout"] });
    const { host, decide, successes, fail } = await mount(t, route);
    let elapsed = 0;
    t.mock.method(performance, "now", () => elapsed);
    await decide("first", "Decline");
    assert.deepEqual(successes(), ["Declined collector"]);
    fail(true);
    await decide("second", "Approve & Run");
    assert.deepEqual(successes(), []);
    assert.ok(host.querySelector('[role="alert"]'));
    fail(false);
    await decide("second", "Approve & Run");
    assert.equal(host.querySelector('[role="alert"]'), null);
    assert.deepEqual(successes(), ["Approved collector"]);
    await act(async () => { elapsed = 3000; t.mock.timers.tick(elapsed); });
    assert.deepEqual(successes(), []);
  });
}
