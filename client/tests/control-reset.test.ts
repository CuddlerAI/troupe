import assert from "node:assert/strict";
import test, { type TestContext } from "node:test";
import { ControlClient } from "../src/control-client";
import { FakeControl } from "./fake-control";
import { sessionScenario } from "./session-scenario";

for (const [before, fetched, expected] of [
  ["delivered", "executing", "executing"],
  ["abandoning", "delivered", "abandoning"],
  ["archived", "abandoning", "archived"],
] as const) {
  test(`refreshSession resolves ${before} with fetched ${fetched} to ${expected}`, async t => {
    const scenario = sessionScenario();
    scenario.start();
    const session = scenario.update({ phase: before });
    scenario.control.handle("session.get", () => ({ ...session, phase: fetched }));
    const client = new ControlClient(scenario.control.open, "desktop");
    t.after(() => client.stop());
    client.start();
    await scenario.control.until(() => client.store.getState().status === "connected");
    assert.equal((await client.refreshSession(session.id))?.session.phase, expected);
    assert.equal(client.store.getState().snapshot.sessions[0].phase, expected);
  });
}

async function holdRefresh(t: TestContext, method: "session.get" | "worktree.get", fetched: { phase?: "delivered" | "executing"; worktreeId?: string } = {}) {
  const scenario = sessionScenario();
  scenario.start();
  const session = scenario.update({ phase: "delivered" });
  const { control } = scenario;
  control.handle("session.get", () => ({ ...session, ...fetched }));
  const client = new ControlClient(control.open, "desktop");
  t.after(() => client.stop());
  client.start();
  const snapshot = () => client.store.getState().snapshot;
  await control.until(() => client.store.getState().status === "connected");
  const release = control.hold(method);
  const refresh = client.refreshSession(session.id);
  await control.until(() => control.requests.some(request => request.method === method));
  return { scenario, control, client, snapshot, release, refresh };
}

for (const method of ["session.get", "worktree.get"] as const) {
  test(`refreshSession keeps a live return to executing during ${method}`, async t => {
    const { scenario, control, snapshot, release, refresh } = await holdRefresh(t, method);
    scenario.update({ phase: "executing" });
    await control.until(() => snapshot().sessions[0].phase === "executing");
    release();
    assert.equal((await refresh)?.session.phase, "executing");
    assert.equal(snapshot().sessions[0].phase, "executing");
  });
}

test("refreshSession keeps a second delivery during session.get even when the phase returns to its initial value", async t => {
  const { scenario, control, client, snapshot, release, refresh } = await holdRefresh(t, "session.get", { phase: "executing" });
  const original = snapshot().worktrees[0];
  control.handle("worktree.get", () => ({ ...original, name: "Stale" }));
  for (const phase of ["executing", "delivered"] as const) {
    scenario.update({ phase });
    await control.until(() => snapshot().sessions[0].phase === phase);
  }
  release();
  assert.equal((await refresh)?.session.phase, "delivered", "Track every phase change until the refresh finishes");
  assert.equal(snapshot().sessions[0].phase, "delivered");
  assert.equal(snapshot().worktrees[0], original, "Discard the Worktree response together with the stale Session");
  assert.equal((await client.refreshSession(snapshot().sessions[0].id))?.session.phase, "executing", "Accept a subsequent uncontested refresh");
});

test("refreshSession tracks a live Worktree update before session.get reveals the new binding", async t => {
  const worktreeId = "wt:next";
  const { scenario, control, snapshot, release, refresh } = await holdRefresh(t, "session.get", { worktreeId });
  const stale = { ...snapshot().worktrees[0], id: worktreeId };
  control.handle("worktree.get", () => stale);
  scenario.updateWorktree({ id: worktreeId, archiveProgress: { status: "running", step: "cleanup" } });
  const target = () => snapshot().worktrees.find(worktree => worktree.id === worktreeId);
  await control.until(() => target()?.archiveProgress.status === "running");
  release();
  const result = await refresh;
  assert.equal(result?.session.worktreeId, worktreeId);
  assert.equal(target()?.archiveProgress.status, "running", "Protect updates matching the fetched Worktree ID as well as the original ID");
  assert.equal(result?.worktree, target());
});

for (const abandoning of [true, false]) {
  test(`refreshSession preserves live archive progress during worktree.get ${abandoning ? "when abandoning" : "without a phase change"}`, async t => {
    const { scenario, control, snapshot, release, refresh } = await holdRefresh(t, "worktree.get");
    if (abandoning) scenario.update({ phase: "abandoning" });
    scenario.updateWorktree({ archiveProgress: { status: "running", step: "cleanup" } });
    await control.until(() => snapshot().worktrees[0].archiveProgress.status === "running");
    release();
    const result = await refresh;
    assert.equal(snapshot().sessions[0].phase, abandoning ? "abandoning" : "delivered");
    assert.equal(snapshot().worktrees[0].archiveProgress.status, "running", "Keep the Worktree received while fetching stale progress");
    assert.equal(result?.worktree, snapshot().worktrees[0]);
  });
}

test("changing control planes clears the old domain before resuming on the new pipe", async t => {
  const first = sessionScenario();
  first.control.buildCommit = "abcde0123456";
  first.control.buildChannel = "dev";
  first.update({ name: "First task" });
  first.transcribe({ user: "First conversation" });
  const second = new FakeControl();
  second.controlVersion = "2.0.0";
  const release = second.hold("control.info");
  let peer = first.control;
  const client = new ControlClient((data, end) => peer.open(data, end), "desktop");
  t.after(() => client.stop());
  client.start();
  await peer.until(() => !!client.store.getState().conversations["session:demo"]?.length);
  assert.ok(client.store.getState().sequence);
  assert.equal(client.store.getState().controlVersion, first.control.controlVersion);
  assert.equal(client.store.getState().controlInfo?.buildCommit, first.control.buildCommit);
  assert.equal(client.store.getState().controlInfo?.buildChannel, "dev");
  peer = second;
  client.reconnectFresh();
  const empty = client.store.getState();
  assert.equal(empty.controlVersion, undefined);
  assert.equal(empty.controlInfo, undefined);
  assert.equal(empty.sequence, undefined);
  assert.deepEqual(empty.snapshot.sessions, []);
  assert.deepEqual(empty.conversations, {});
  assert.deepEqual(empty.historyCursors, {});
  first.transcribe({ user: "Late output" });
  await peer.until(() => peer.requests.some(r => r.method === "control.info"));
  release();
  await peer.until(() => client.store.getState().status === "connected");
  assert.equal(client.store.getState().controlVersion, second.controlVersion);
  assert.deepEqual(peer.requests.find(r => r.method === "events.resume")?.params.input, {});
  assert.equal(client.store.getState().sequence, "0");
  assert.deepEqual(client.store.getState().conversations, {});
  assert.equal(client.store.getState().controlInfo?.controlVersion, second.controlVersion);
  second.disconnect();
  assert.equal(client.store.getState().controlInfo, undefined);
});

test("editing cancels scheduled retries until the user resumes or retries explicitly", t => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  let attempts = 0;
  const client = new ControlClient(() => { attempts++; throw Error("Offline"); }, "desktop", 50);
  t.after(() => client.stop());
  client.start();
  t.mock.timers.tick(50);
  assert.equal(attempts, 2);
  client.setEditing(true);
  t.mock.timers.tick(500);
  assert.equal(attempts, 2, "Editing must cancel the scheduled control plane retry");
  client.setEditing(false);
  t.mock.timers.tick(50);
  assert.equal(attempts, 3);
  client.setEditing(true);
  client.retryNow();
  t.mock.timers.tick(500);
  assert.equal(attempts, 4, "A failed manual retry must leave background retries paused while the draft is open");
  client.setEditing(false);
  assert.equal(attempts, 4, "An explicit reconnect must start only once when editing ends");
  t.mock.timers.tick(50);
  assert.equal(attempts, 5);
});

function rewindHistory(t: TestContext) {
  const scenario = sessionScenario();
  const { control } = scenario;
  const sessionId = scenario.update({}).id;
  const client = new ControlClient(control.open, "desktop");
  t.after(() => client.stop());
  const entry = (id: string) => ({
    sessionId, id, turnId: id, createdAt: "2026-12-01T00:00:00Z", content: { kind: "user" as const, text: id },
  });
  const append = (id: string) => control.emit({ kind: "conversationAppended", entry: entry(id) });
  const rewind = () => {
    control.emit({ kind: "conversationRewound", sessionId, beforeEntryId: "target" });
    append("replacement");
  };
  const ids = () => client.store.getState().conversations[sessionId]?.map(item => item.id);
  const reads = () => control.requests.flatMap(r => r.method === "conversation.read" ? [r.params.input.cursor] : []);
  return { client, control, entry, append, rewind, ids, reads };
}

test("conversationRewound buffered during the handshake keeps the first history fetch", async t => {
  const { client, control, append, rewind, ids, reads } = rewindHistory(t);
  append("retained");
  append("target");
  const release = control.holdOnce("events.resume");
  client.start();
  await control.until(() => control.requests.some(r => r.method === "events.resume"));
  rewind();
  release();
  await control.until(() => client.store.getState().status === "connected");
  assert.deepEqual(reads(), [null], "Fetch the retained prefix after applying the buffered rewind");
  assert.deepEqual(ids(), ["retained", "replacement"]);
});

for (const stale of ["first", "older"] as const) {
  test(`conversationRewound discards the in-flight ${stale} page and reloads the retained prefix`, async t => {
    const { client, control, entry, rewind, ids, reads } = rewindHistory(t);
    let release: (() => void) | undefined;
    let reload: (() => void) | undefined;
    control.handle("conversation.read", ({ cursor }) => {
      if (release) {
        reload = control.holdOnce("conversation.read");
        return { entries: [entry("retained"), entry("replacement")], nextCursor: null };
      }
      if (stale === "older" && !cursor) return { entries: [entry("later")], nextCursor: "older" };
      release = control.holdOnce("conversation.read");
      return { entries: [entry("retained"), entry("target")], nextCursor: null };
    });
    client.start();
    await control.until(() => !!release);
    rewind();
    await control.until(() => !!ids()?.includes("replacement"));
    assert.ok(release);
    release();
    await new Promise<void>(resolve => setImmediate(resolve));
    assert.deepEqual(reads(), stale === "older" ? [null, "older", null] : [null, null],
      "Restart from the newest page after a rewind invalidates an in-flight response");
    assert.deepEqual(ids(), ["replacement"], "Reject stale pages even when both cursors are null");
    assert.ok(reload);
    reload();
    await control.until(() => !!ids()?.includes("retained"));
    assert.deepEqual(ids(), ["retained", "replacement"]);
  });
}

test("conversationRewound keeps each reloaded page in order when the target is already in partial history", async t => {
  const { client, control, entry, rewind, ids, reads } = rewindHistory(t);
  let releaseOld: (() => void) | undefined;
  control.handle("conversation.read", ({ cursor }) => {
    if (cursor === null) return { entries: [entry("target")], nextCursor: "target" };
    if (cursor === "target") return { entries: [entry("e1"), entry("e2")], nextCursor: "older" };
    releaseOld = control.holdOnce("conversation.read");
    return { entries: [entry("e0")], nextCursor: null };
  });
  client.start();
  await control.until(() => !!releaseOld);
  assert.deepEqual(reads(), [null, "target", "older"]);
  assert.deepEqual(ids(), ["e1", "e2", "target"]);

  let releaseNext: (() => void) | undefined;
  control.handle("conversation.read", ({ cursor }) => {
    if (cursor === null) return { entries: [entry("e2"), entry("replacement")], nextCursor: "e2" };
    releaseNext = control.holdOnce("conversation.read");
    return { entries: [entry("e0"), entry("e1")], nextCursor: null };
  });
  rewind();
  await control.until(() => !!releaseNext);
  assert.deepEqual(reads().slice(-2), [null, "e2"]);
  assert.deepEqual(ids(), ["e2", "replacement"], "Do not append older entries from partial history after the replacement");
  assert.ok(releaseOld);
  releaseOld();
  assert.ok(releaseNext);
  releaseNext();
  await control.until(() => !!ids()?.includes("e1"));
  assert.deepEqual(ids(), ["e0", "e1", "e2", "replacement"]);
});
