import assert from "node:assert/strict";
import test, { type TestContext } from "node:test";
import { ControlClient } from "../src/control-client";
import type { ProjectBoardState } from "../src/generated/contract";
import { ProjectBoardStore } from "../src/project-board-store";
import { FakeControl, FakeRpcError } from "./fake-control";

const projectId = "project:troupe";

async function fixture(t: TestContext) {
  const control = new FakeControl();
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "project", value: {
    id: projectId, hostingAccess: "unsupported", config: { name: "Troupe", repositories: [], primaryMachineId: "machine:dev" },
  } } } });
  let board: ProjectBoardState = { projectId, revision: 0, undoDepth: 0, history: [], integrationBranch: "main", managers: [], teams: [], widgets: [], layout: [], snapshots: {}, customWidgets: [], approvals: [], diagnostics: {} };
  control.handle("projectBoard.get", () => board);
  control.handle("projectBoard.close", () => null);
  const client = new ControlClient(control.open, "project-home");
  client.start();
  t.after(() => client.stop());
  await control.until(() => client.store.getState().status === "connected");
  const store = new ProjectBoardStore(client, projectId);
  return { control, client, store, setBoard(change: Partial<ProjectBoardState>) {
    board = { ...board, ...change };
    return board;
  } };
}

test("the first subscriber loads the Project, following only its board changes until the last subscriber leaves", async t => {
  const { control, store, setBoard } = await fixture(t);
  const reads = () => control.requests.filter(req => req.method === "projectBoard.get").length;
  assert.equal(reads(), 0);
  const first = store.subscribe(() => {});
  const last = store.subscribe(() => {});
  await control.until(() => store.getSnapshot().board?.integrationBranch === "main");
  assert.equal(reads(), 1);
  first();
  await new Promise(resolve => setImmediate(resolve));
  assert.ok(!control.requests.some(request => request.method === "projectBoard.close"));
  control.emit({ kind: "projectBoardChanged", projectId: "project:other", revision: 1 });
  setBoard({ revision: 1, integrationBranch: "release" });
  control.emit({ kind: "projectBoardChanged", projectId, revision: 1 });
  await control.until(() => store.getSnapshot().board?.integrationBranch === "release");
  assert.equal(reads(), 2);
  const release = control.hold("projectBoard.get");
  setBoard({ revision: 2 });
  control.emit({ kind: "projectBoardChanged", projectId, revision: 2 });
  await control.until(() => reads() === 3);
  last();
  release();
  control.emit({ kind: "projectBoardChanged", projectId, revision: 3 });
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(reads(), 3);
  assert.equal(store.getSnapshot().board, null);
  const closed = control.requests.filter(request => request.method === "projectBoard.close");
  assert.deepEqual(closed.map(request => request.params.input), [{ projectId }]);
});

test("an editor keeps its opening revision and reloads the winner after a conflicting team save", async t => {
  const { control, store, setBoard } = await fixture(t);
  control.handle("project.updateTeam", ({ expectedRevision }) => {
    assert.equal(expectedRevision, 0);
    throw new FakeRpcError("Revision conflict", 1008, { currentRevision: 2 });
  });
  t.after(store.subscribe(() => {}));
  await control.until(() => store.getSnapshot().board?.revision === 0);
  setBoard({ revision: 1 });
  control.emit({ kind: "projectBoardChanged", projectId, revision: 1 });
  await control.until(() => store.getSnapshot().board?.revision === 1);
  setBoard({ revision: 2, integrationBranch: "winner" });
  assert.equal(await store.updateTeam("manager:dev", [], 0), false);
  assert.equal(store.getSnapshot().board?.integrationBranch, "winner");
  assert.match(store.getSnapshot().error ?? "", /changed.*revision 2/i);
});

test("repository team saves forward path warnings and repository conflicts", async t => {
  const { control, store } = await fixture(t);
  t.after(store.subscribe(() => {}));
  await control.until(() => store.getSnapshot().board !== null);
  control.handle("project.updateTeam", () => {
    throw new FakeRpcError("Confirm paths", -32602, { warnings: ["/Users/alice/.config/troupe"] });
  });
  await assert.rejects(store.updateTeam("manager:dev", [], 0), error => error && typeof error === "object" && "code" in error && error.code === -32602);
  control.handle("project.updateTeam", () => {
    throw new FakeRpcError("Repository configuration changed. Reload .troupe before saving.", 1008, { currentRevision: 0 });
  });
  await assert.rejects(store.updateTeam("manager:dev", [], 0), error => error && typeof error === "object" && "code" in error && error.code === 1008);
});

test("saving a branch and undoing it use consecutive revisions while retaining the undo depth", async t => {
  const { control, store, setBoard } = await fixture(t);
  control.handle("project.updateIntegrationBranch", input => {
    assert.deepEqual(input, { projectId, expectedRevision: 0, integrationBranch: "release" });
    return setBoard({
      revision: 1, undoDepth: 1, integrationBranch: "release",
      history: [{ revision: 1, kind: "branch", label: "Changed branch to release" }],
    });
  });
  control.handle("projectBoard.undo", input => {
    assert.deepEqual(input, { projectId, expectedRevision: 1 });
    return setBoard({ revision: 2, undoDepth: 0, history: [], integrationBranch: "main" });
  });
  t.after(store.subscribe(() => {}));
  await control.until(() => store.getSnapshot().board !== null);
  assert.equal(store.getSnapshot().lastSaved, null);
  const release = control.hold("projectBoard.get");
  const pending = store.refresh();
  await control.until(() => control.requests.filter(r => r.method === "projectBoard.get").length === 2);
  assert.equal(await store.updateBranch("release", 0), true);
  release();
  await pending;
  assert.equal(store.getSnapshot().board?.integrationBranch, "release");
  assert.equal(store.getSnapshot().board?.undoDepth, 1);
  assert.deepEqual(store.getSnapshot().lastSaved, { revision: 1, kind: "branch", label: "Changed branch to release" });
  assert.equal(await store.undo(), true);
  assert.equal(store.getSnapshot().board?.integrationBranch, "main");
  assert.equal(store.getSnapshot().board?.undoDepth, 0);
  assert.equal(store.getSnapshot().lastSaved, null);
});

test("a failed reload after a conflict disables stale edits and a retry restores the current board", async t => {
  const { control, store, setBoard } = await fixture(t);
  t.after(store.subscribe(() => {}));
  await control.until(() => store.getSnapshot().board?.revision === 0);
  control.handle("project.updateIntegrationBranch", () => {
    throw new FakeRpcError("Revision conflict", 1008, { currentRevision: 1 });
  });
  control.handle("projectBoard.get", () => { throw new FakeRpcError("Unavailable", -32603); });
  assert.equal(await store.updateBranch("stale", 0), false);
  assert.equal(store.getSnapshot().board, null);
  assert.match(store.getSnapshot().error ?? "", /load/i);
  control.handle("projectBoard.get", () => setBoard({ revision: 1, integrationBranch: "release" }));
  await store.refresh();
  assert.equal(store.getSnapshot().board?.integrationBranch, "release");
  assert.equal(store.getSnapshot().error, null);
});

const INVALIDATE_READ = "Project close or delete must invalidate pending projectBoard.get and exit loading in ProjectBoardStore.refresh()";

for (const state of ["closed", "deleted"]) {
  for (const reply of ["success", "failure"]) {
    test(`a ${state} Project ignores a delayed projectBoard.get ${reply}`, async t => {
      const { control, client, store } = await fixture(t);
      if (reply === "failure") control.handle("projectBoard.get", () => { throw new FakeRpcError("Late failure", -32602); });
      const release = control.hold("projectBoard.get");
      t.after(store.subscribe(() => {}));
      await control.until(() => control.requests.some(req => req.method === "projectBoard.get"));
      assert.ok(store.getSnapshot().loading);
      const project = client.store.getState().snapshot.projects[0];
      control.emit({ kind: "domainChanged", change: state === "closed"
        ? { operation: "upsert", entity: { resource: "project", value: { ...project, closed: true } } }
        : { operation: "delete", key: { resource: "project", id: projectId } } });
      await control.until(() => {
        const current = client.store.getState().snapshot.projects[0];
        return state === "closed" ? current?.closed === true : !current;
      });
      const waiting = store.getSnapshot().loading;
      release();
      await new Promise(resolve => setImmediate(resolve));
      const { board, error, loading } = store.getSnapshot();
      assert.equal(error, null, INVALIDATE_READ);
      assert.equal(board, null, INVALIDATE_READ);
      assert.equal(loading, false, INVALIDATE_READ);
      assert.equal(waiting, false, INVALIDATE_READ);
    });
  }
}

test("a subscription started after closure exits loading without requesting a board", async t => {
  const { control, client, store } = await fixture(t);
  const project = client.store.getState().snapshot.projects[0];
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "project", value: { ...project, closed: true } } } });
  await control.until(() => client.store.getState().snapshot.projects[0].closed === true);
  t.after(store.subscribe(() => {}));
  assert.equal(store.getSnapshot().loading, false, INVALIDATE_READ);
  assert.ok(!control.requests.some(req => req.method === "projectBoard.get"), INVALIDATE_READ);
});

test("only observers may refresh a closed Project board and deletion stops all reads", async t => {
  const { control, client, store } = await fixture(t);
  const observer = new ProjectBoardStore(client, projectId, true);
  t.after(store.subscribe(() => {}));
  t.after(observer.subscribe(() => {}));
  await control.until(() => !!store.getSnapshot().board && !!observer.getSnapshot().board);
  const reads = () => control.requests.filter(req => req.method === "projectBoard.get").map(req => req.params.input);
  const initial = reads().length;
  const project = client.store.getState().snapshot.projects[0];
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "project", value: { ...project, closed: true } } } });
  await control.until(() => reads().length > initial);
  assert.deepEqual(reads().slice(initial), [{ projectId, observeOnly: true }]);
  control.emit({ kind: "domainChanged", change: { operation: "delete", key: { resource: "project", id: projectId } } });
  await control.until(() => !client.store.getState().snapshot.projects.length);
  await Promise.all([store.refresh(), observer.refresh()]);
  assert.equal(reads().length, initial + 1);
});

test("a change to the Project in Settings refreshes the open board", async t => {
  const { control, store, setBoard } = await fixture(t);
  t.after(store.subscribe(() => {}));
  await control.until(() => store.getSnapshot().board?.revision === 0);
  setBoard({ revision: 1, integrationBranch: "configured-elsewhere" });
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "project", value: {
    id: projectId, hostingAccess: "unsupported", config: {
      name: "Troupe", repositories: [], primaryMachineId: "machine:dev", integrationBranch: "configured-elsewhere",
    },
  } } } });
  await control.until(() => store.getSnapshot().board?.integrationBranch === "configured-elsewhere");
});

test("saving reports the invalid branch and the exact rule blocking a team change or undo", async t => {
  const { control, store, setBoard } = await fixture(t);
  setBoard({ revision: 1, undoDepth: 1 });
  t.after(store.subscribe(() => {}));
  await control.until(() => store.getSnapshot().board !== null);
  control.handle("project.updateIntegrationBranch", () => {
    throw new FakeRpcError("integrationBranch must be a valid Git branch name.", -32602);
  });
  assert.equal(await store.updateBranch("topic..work", 1), false);
  assert.match(store.getSnapshot().error ?? "", /valid Git branch name/);
  control.handle("project.updateIntegrationBranch", () => { throw new FakeRpcError("Project lookup failed", -32004); });
  assert.equal(await store.updateBranch("release", 1), false);
  assert.equal(store.getSnapshot().error, "Could not save the project board changes.");
  const rule = "Never force push";
  const rejectRule = () => { throw new FakeRpcError("Rule loosened", 1001, { rule }); };
  control.handle("project.updateTeam", rejectRule);
  control.handle("projectBoard.undo", rejectRule);
  await assert.rejects(store.updateTeam("manager:dev", [], 1), { code: 1001, data: { rule } });
  assert.equal(store.getSnapshot().saving, false);
  assert.equal(await store.undo(), false);
  assert.match(store.getSnapshot().error ?? "", /Never force push/);
  assert.equal(store.getSnapshot().board?.revision, 1);
});

test("moving a widget previews its position until a concurrent layout wins", async t => {
  const { control, store, setBoard } = await fixture(t);
  const widgetId = "builtin:module-heatmap";
  const tile = { widgetId, mode: "heatmap" as const, x: 0, y: 0, w: 2, h: 1 };
  const moved = { ...tile, y: 3 };
  setBoard({ layout: [tile] });
  control.handle("projectBoard.setLayout", input => {
    assert.deepEqual(input, { projectId, expectedRevision: 0, layout: [moved] });
    throw new FakeRpcError("Revision conflict", 1008, { currentRevision: 1 });
  });
  t.after(store.subscribe(() => {}));
  await control.until(() => store.getSnapshot().board?.revision === 0);
  const release = control.hold("projectBoard.setLayout");
  const pending = store.setLayout([moved], 0);
  assert.deepEqual(store.getSnapshot().optimisticLayout, [moved]);
  const winner = { ...tile, x: 2 };
  setBoard({ revision: 1, layout: [winner] });
  release();
  assert.equal(await pending, false);
  assert.equal(store.getSnapshot().optimisticLayout, null);
  assert.deepEqual(store.getSnapshot().board?.layout, [winner]);
  assert.match(store.getSnapshot().error ?? "", /changed.*revision 1/i);
});

test("a pushed widget snapshot updates an open board with the same layout revision", async t => {
  const { control, store, setBoard } = await fixture(t);
  t.after(store.subscribe(() => {}));
  await control.until(() => store.getSnapshot().board?.revision === 0);
  const widgetId = "builtin:change-locality";
  const snapshots = { [widgetId]: { status: "neutral" as const, kpi: { headline: "1.5 modules" } } };
  setBoard({ snapshots });
  control.emit({ kind: "projectWidgetSnapshotChanged", projectId, widgetId });
  await control.until(() => store.getSnapshot().board?.snapshots[widgetId]?.kpi?.headline === "1.5 modules");
  assert.equal(store.getSnapshot().board?.revision, 0);
});

test("a disconnected board releases its last subscriber locally", async t => {
  const { control, client, store } = await fixture(t);
  const leave = store.subscribe(() => {});
  await control.until(() => store.getSnapshot().board !== null);
  client.stop();
  leave();
  await new Promise(resolve => setImmediate(resolve));
  assert.ok(!control.requests.some(request => request.method === "projectBoard.close"));
});

const pendingApproval = {
  widgetId: "custom:checks", commandPreview: "/bin/checks", fingerprint: "a".repeat(64), status: "PendingApproval" as const,
};

for (const approve of [true, false]) {
  const status = approve ? "Approved" : "Rejected";
  test(`an approval reply immediately shows ${status} and supersedes an earlier board read`, async t => {
    const { control, store, setBoard } = await fixture(t);
    const { widgetId, fingerprint } = pendingApproval;
    setBoard({ approvals: [pendingApproval] });
    control.handle("projectBoard.decideApproval", input => {
      assert.deepEqual(input, { projectId, widgetId, fingerprint, approve, expectedRevision: 0 });
      return setBoard({ approvals: [{ ...pendingApproval, status }] });
    });
    t.after(store.subscribe(() => {}));
    await control.until(() => store.getSnapshot().board?.approvals[0].status === "PendingApproval");
    const release = control.hold("projectBoard.get");
    const earlier = store.refresh();
    await control.until(() => control.requests.filter(req => req.method === "projectBoard.get").length === 2);
    assert.equal(await store.decideApproval(widgetId, fingerprint, approve, 0), true);
    assert.equal(store.getSnapshot().board?.approvals[0].status, status);
    release();
    await earlier;
    assert.equal(store.getSnapshot().board?.approvals[0].status, status);
    assert.equal(store.getSnapshot().loading, false);
    assert.equal(store.getSnapshot().lastSaved, null);
  });
}

test("a pushed approval refresh and its snapshot take precedence over a delayed decision reply", async t => {
  const { control, store, setBoard } = await fixture(t);
  const { widgetId, fingerprint } = pendingApproval;
  setBoard({ approvals: [pendingApproval] });
  control.handle("projectBoard.decideApproval", () => setBoard({ approvals: [{ ...pendingApproval, status: "Approved" }] }));
  t.after(store.subscribe(() => {}));
  await control.until(() => store.getSnapshot().board?.approvals[0].status === "PendingApproval");
  const release = control.hold("projectBoard.decideApproval");
  const decision = store.decideApproval(widgetId, fingerprint, true, 0);
  await control.until(() => control.requests.some(req => req.method === "projectBoard.decideApproval"));
  const snapshots = { [widgetId]: { status: "ok" as const, kpi: { headline: "24" } } };
  setBoard({ snapshots });
  control.emit({ kind: "projectCollectorApprovalChanged", projectId, widgetId });
  await control.until(() => store.getSnapshot().board?.approvals[0].status === "Approved");
  release();
  assert.equal(await decision, true);
  assert.deepEqual(store.getSnapshot().board?.snapshots, snapshots);
});

test("manual widget refresh targets the selected Project and Widget", async t => {
  const { control, store } = await fixture(t);
  const { widgetId } = pendingApproval;
  control.handle("projectBoard.refreshWidget", () => null);
  await store.refreshWidget(widgetId);
  assert.deepEqual(control.requests.filter(req => req.method === "projectBoard.refreshWidget").map(req => req.params.input), [
    { projectId, widgetId },
  ]);
});

test("superseded saves do not overwrite newer remote snapshots or trigger stale lastSaved notices", async t => {
  const { control, store, setBoard } = await fixture(t);
  const id = "builtin:ci-health";
  const snapshots = { [id]: { status: "ok" as const, badge: "Updated" } };
  setBoard({ widgets: [{ id, title: "CI Health", modes: ["kpi"] }] });
  control.handle("projectBoard.setPinned", () => setBoard({
    revision: 1, undoDepth: 1, history: [{ revision: 1, kind: "layout", label: 'Added "CI Health"' }],
  }));
  t.after(store.subscribe(() => {}));
  await control.until(() => store.getSnapshot().board?.revision === 0);
  const release = control.hold("projectBoard.setPinned");
  const saving = store.setPinned(id, true, 0);
  await control.until(() => control.requests.some(r => r.method === "projectBoard.setPinned"));
  setBoard({
    revision: 2, undoDepth: 2, snapshots,
    history: [
      { revision: 2, kind: "branch", label: "Changed branch to release" },
      { revision: 1, kind: "layout", label: 'Added "CI Health"' },
    ],
  });
  control.emit({ kind: "projectBoardChanged", projectId, revision: 2 });
  await control.until(() => store.getSnapshot().board?.revision === 2);
  release();
  assert.equal(await saving, true);
  assert.deepEqual(store.getSnapshot().board?.snapshots, snapshots);
  assert.equal(store.getSnapshot().lastSaved, null);
  assert.equal(store.getSnapshot().board?.history?.[0]?.label, "Changed branch to release");
});

test("lastSaved ignores no-op writes and resets on dismiss, reopen, conflict or disconnect", async t => {
  const { control, client, store, setBoard } = await fixture(t);
  control.handle("project.updateTeam", () => setBoard({
    revision: 1, undoDepth: 1,
    history: [{ revision: 1, kind: "team", label: 'Updated Team "Platform"' }],
  }));
  const leave = store.subscribe(() => {});
  await control.until(() => store.getSnapshot().board?.revision === 0);
  assert.equal(store.getSnapshot().lastSaved, null);

  assert.equal(await store.updateTeam("manager:dev", [], 0), true);
  assert.deepEqual(store.getSnapshot().lastSaved, { revision: 1, kind: "team", label: 'Updated Team "Platform"' });

  control.handle("projectBoard.importTemplate", () => setBoard({}));
  assert.equal(await store.importTemplate({ schemaVersion: 1, widgets: [] }, 1, "skip"), true);
  assert.deepEqual(store.getSnapshot().lastSaved, { revision: 1, kind: "team", label: 'Updated Team "Platform"' });

  control.handle("projectBoard.decideApproval", () => setBoard({ revision: 2, undoDepth: 2 }));
  assert.equal(await store.decideApproval("custom:checks", pendingApproval.fingerprint, true, 1), true);
  assert.equal(store.getSnapshot().lastSaved, null);

  control.handle("projectBoard.setLayout", () => setBoard({
    revision: 3, undoDepth: 3,
    history: [{ revision: 3, kind: "layout", label: 'Resized "CI Health" to 2×2' }],
  }));
  assert.equal(await store.setLayout([], 2), true);
  store.dismissLastSaved();
  assert.equal(store.getSnapshot().lastSaved, null);

  control.handle("projectBoard.setLayout", () => setBoard({
    revision: 4, undoDepth: 4,
    history: [{ revision: 4, kind: "layout", label: 'Moved "CI Health"' }],
  }));
  assert.equal(await store.setLayout([], 3), true);
  leave();
  const rejoin = store.subscribe(() => {});
  t.after(rejoin);
  await control.until(() => store.getSnapshot().board?.revision === 4);
  assert.equal(store.getSnapshot().lastSaved, null);

  control.handle("projectBoard.setLayout", () => setBoard({
    revision: 5, undoDepth: 5,
    history: [{ revision: 5, kind: "layout", label: 'Moved "CI Health"' }],
  }));
  assert.equal(await store.setLayout([], 4), true);
  assert.notEqual(store.getSnapshot().lastSaved, null);
  setBoard({ revision: 6, undoDepth: 0, history: [] });
  control.handle("projectBoard.setLayout", () => { throw new FakeRpcError("Conflict", 1008, { currentRevision: 6 }); });
  assert.equal(await store.setLayout([], 5), false);
  assert.equal(store.getSnapshot().lastSaved, null);

  control.handle("projectBoard.setLayout", () => setBoard({
    revision: 7, undoDepth: 1,
    history: [{ revision: 7, kind: "layout", label: 'Moved "CI Health"' }],
  }));
  assert.equal(await store.setLayout([], 6), true);
  assert.notEqual(store.getSnapshot().lastSaved, null);
  client.stop();
  assert.equal(store.getSnapshot().lastSaved, null);
});

test("lastSaved auto-clears after seven seconds and cancels its timer on unsubscribe", async t => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const scheduled = t.mock.method(globalThis, "setTimeout");
  const canceled = t.mock.method(globalThis, "clearTimeout");
  const control = new FakeControl();
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "project", value: {
    id: projectId, hostingAccess: "unsupported", config: { name: "Troupe", repositories: [], primaryMachineId: "machine:dev" },
  } } } });
  let board: ProjectBoardState = {
    projectId, revision: 0, undoDepth: 0, history: [], integrationBranch: "main",
    managers: [], teams: [], widgets: [], layout: [], snapshots: {}, customWidgets: [], approvals: [], diagnostics: {},
  };
  control.handle("projectBoard.get", () => board);
  control.handle("projectBoard.close", () => null);
  control.handle("projectBoard.setLayout", ({ expectedRevision }) => {
    const revision = expectedRevision + 1;
    board = { ...board, revision, undoDepth: 1, history: [{ revision, kind: "layout", label: 'Moved "CI Health"' }] };
    return board;
  });
  const client = new ControlClient(control.open, "project-home-timer");
  client.start();
  t.after(() => client.stop());
  await new Promise(resolve => setImmediate(resolve));
  const store = new ProjectBoardStore(client, projectId);
  const leave = store.subscribe(() => {});
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(store.getSnapshot().lastSaved, null);

  assert.equal(await store.setLayout([], 0), true);
  assert.deepEqual(store.getSnapshot().lastSaved, { revision: 1, kind: "layout", label: 'Moved "CI Health"' });
  t.mock.timers.tick(6999);
  assert.notEqual(store.getSnapshot().lastSaved, null);
  t.mock.timers.tick(1);
  assert.equal(store.getSnapshot().lastSaved, null);

  assert.equal(await store.setLayout([], 1), true);
  const timer = scheduled.mock.calls.filter(call => call.arguments[1] === 7000).at(-1)?.result;
  assert.ok(timer);
  leave();
  assert.ok(canceled.mock.calls.some(call => call.arguments[0] === timer));
});

test("multi-step undo omits steps for single-step calls, forwards steps when greater than one and guards bounds", async t => {
  const { control, store, setBoard } = await fixture(t);
  setBoard({
    revision: 4, undoDepth: 3,
    history: [
      { revision: 4, kind: "layout", label: 'Moved "Heatmap"' },
      { revision: 3, kind: "branch", label: "Changed branch to release" },
      { revision: 2, kind: "team", label: 'Updated Team "Platform"' },
    ],
  });
  control.handle("projectBoard.undo", input => {
    const steps = input.steps ?? 1;
    const remaining = (store.getSnapshot().board?.history ?? []).slice(steps);
    return setBoard({ revision: input.expectedRevision + 1, undoDepth: remaining.length, history: remaining });
  });
  t.after(store.subscribe(() => {}));
  await control.until(() => store.getSnapshot().board?.revision === 4);

  assert.equal(await store.undo(0), false);
  assert.equal(await store.undo(4), false);
  assert.equal(control.requests.filter(req => req.method === "projectBoard.undo").length, 0);

  assert.equal(await store.undo(2), true);
  assert.equal(await store.undo(), true);
  assert.deepEqual(
    control.requests.filter(req => req.method === "projectBoard.undo").map(req => req.params.input),
    [
      { projectId, expectedRevision: 4, steps: 2 },
      { projectId, expectedRevision: 5 },
    ],
  );
  assert.equal(store.getSnapshot().board?.undoDepth, 0);
  assert.deepEqual(store.getSnapshot().board?.history, []);
});

test("resolveSavedNotice matches board.revision strictly and falls back rather than labeling a stale history entry", async t => {
  const { control, store, setBoard } = await fixture(t);
  control.handle("projectBoard.setLayout", () => setBoard({
    revision: 2,
    undoDepth: 1,
    history: [{ revision: 1, kind: "branch", label: "Changed branch to legacy" }],
  }));
  t.after(store.subscribe(() => {}));
  await control.until(() => store.getSnapshot().board?.revision === 0);

  assert.equal(await store.setLayout([], 0, 'Moved "CI Health"'), true);
  assert.deepEqual(store.getSnapshot().lastSaved, {
    revision: 2,
    kind: "layout",
    label: 'Moved "CI Health"',
  });
});
