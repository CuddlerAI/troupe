import assert from "node:assert/strict";
import test, { type TestContext } from "node:test";
import { ControlClient } from "../src/control-client";
import { FakeRpcError } from "./fake-control";
import { sessionScenario } from "./session-scenario";

function historyScenario(t: TestContext) {
  const { control, update } = sessionScenario();
  const add = (id: string, lastActivityAt?: string, archived = false) =>
    update({ id, name: id, lastActivityAt, phase: archived ? "archived" : "draft" });
  const client = new ControlClient(control.open, "desktop");
  const state = client.store.getState;
  t.after(() => client.stop());
  const reads = () => control.requests.flatMap(request => request.method === "conversation.read" ? [request.params.input] : []);
  return { control, add, client, state, reads };
}

test("restore non-archived Sessions newest first with stable ties, then missing activity", async t => {
  const { control, add, client, state, reads } = historyScenario(t);
  add("z");
  add("archive", "2026-12-21T08:00:00Z", true);
  add("older", "2026-12-20T12:00:00+08:00");
  add("b", "2026-12-20T08:00:00Z");
  add("a", "2026-12-20T08:00:00Z");
  add("unknown");
  client.start();
  await control.until(() => state().status === "connected" && Object.keys(state().historyCursors).length === 0);
  assert.deepEqual(reads().map(r => r.sessionId), ["a", "b", "older", "unknown", "z"]);
  assert.ok(reads().every(r => r.limit === 100 && r.cursor === null));
});

function message(sessionId: string, id: string) {
  return { sessionId, id, turnId: id, createdAt: "2026-12-22T09:00:00Z", content: { kind: "user" as const, text: id } };
}

test("open Session takes the next page, leaving an archive pauses it until the next visit", async t => {
  const { control, add, client, state, reads } = historyScenario(t);
  add("new", "2026-12-21T00:00:00Z");
  add("old");
  add("archive", undefined, true);
  add("untouched", undefined, true);
  const holds: (() => void)[] = [];
  control.handle("conversation.read", ({ sessionId, cursor }) => {
    if (cursor === null && sessionId !== "new") {
      holds.push(control.holdOnce("conversation.read"));
      return { entries: [message(sessionId, "latest")], nextCursor: "older", totalEntries: 101 };
    }
    return { entries: [message(sessionId, "first")], nextCursor: null };
  });
  client.prioritizeHistory("old");
  client.start();
  await control.until(() => holds.length === 1);
  assert.deepEqual(reads().map(r => r.sessionId), ["old"]);
  client.prioritizeHistory("archive");
  holds[0]();
  await control.until(() => holds.length === 2);
  assert.deepEqual(reads().map(r => r.sessionId), ["old", "archive"]);
  assert.equal(state().conversations.old[0].id, "latest");
  client.prioritizeHistory("new");
  holds[1]();
  await control.until(() => state().conversations.old.length === 2);
  assert.deepEqual(reads().map(r => r.sessionId), ["old", "archive", "new", "old"]);
  assert.equal(state().historyCursors.archive, "older");
  client.prioritizeHistory("archive");
  await control.until(() => state().historyCursors.archive === undefined);
  assert.deepEqual(reads().at(-1), { sessionId: "archive", limit: 100, cursor: "older" });
  assert.deepEqual(state().conversations.archive.map(e => e.id), ["first", "latest"]);
});

test("leaving an archive stops byte chunks within a large history page", async t => {
  const { control, add, client, state } = historyScenario(t);
  add("active");
  add("archive", undefined, true);
  control.transcribe("archive", { user: "Long note ".repeat(80) });
  client.start();
  await control.until(() => state().conversations.active !== undefined);
  control.pageBytes = 256;
  const chunks = () => control.requests.filter(r => r.method === "conversation.readChunk").length;
  const release = control.holdOnce("conversation.readChunk");
  client.prioritizeHistory("archive");
  await control.until(() => chunks() === 1);
  client.prioritizeHistory("active");
  release();
  await new Promise<void>(resolve => setImmediate(resolve));
  assert.equal(chunks(), 1);
  assert.equal(state().historyCursors.archive, null);
  client.prioritizeHistory("archive");
  await control.until(() => state().historyProgress.archive.status === "synced");
  assert.equal(state().conversations.archive.length, 1);
});

test("history loading drops a deleted Session's in-flight page and a newly created draft starts synced", async t => {
  const { control, add, client, state, reads } = historyScenario(t);
  add("draft");
  control.transcribe("draft", { user: "From before deletion" });
  const release = control.holdOnce("conversation.read");
  client.start();
  await control.until(() => reads().length === 1);
  control.emit({ kind: "domainChanged", change: { operation: "delete", key: { resource: "session", id: "draft" } } });
  add("draft");
  release();
  await new Promise<void>(resolve => setImmediate(resolve));
  assert.equal(state().historyProgress.draft.status, "synced");
  assert.equal(state().historyCursors.draft, undefined);
  assert.equal(state().conversations.draft, undefined);
  assert.equal(reads().length, 1);
});

test("a failed page leaves live messages and the cursor intact, Retry resumes only that Session", async t => {
  const { control, add, client, state, reads } = historyScenario(t);
  add("active");
  add("other");
  let failed = false;
  control.handle("conversation.read", ({ sessionId, cursor }) => {
    if (sessionId === "other") return { entries: [], nextCursor: null };
    if (!cursor) return { entries: [message(sessionId, "latest")], nextCursor: "before", totalEntries: 101 };
    if (!failed) {
      failed = true;
      throw new FakeRpcError("Could not read history", -32603);
    }
    return { entries: [message(sessionId, "earlier")], nextCursor: null, totalEntries: 102 };
  });
  client.start();
  await control.until(() => state().conversations.other !== undefined);
  assert.equal(state().status, "connected");
  assert.equal(state().historyProgress.active.status, "failed");
  assert.equal(state().historyCursors.active, "before");
  const live = message("active", "live");
  control.emit({ kind: "conversationAppended", entry: live });
  await control.until(() => state().conversations.active.length === 2);
  assert.equal(state().snapshot.sessions[0].lastActivityAt, live.createdAt);
  client.retryHistory("active");
  await control.until(() => state().historyCursors.active === undefined);
  assert.deepEqual(reads().map(r => r.cursor), [null, "before", null, "before"]);
  assert.deepEqual(state().conversations.active.map(e => e.id), ["earlier", "latest", "live"]);
  assert.equal(state().historyProgress.active.status, "synced");
});

test("a history timeout ignores the late reply, passes the queue on and keeps the RPC connection usable", async t => {
  const { control, add, client, state, reads } = historyScenario(t);
  add("active");
  add("other");
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const release = control.holdOnce("conversation.read");
  client.start();
  await new Promise<void>(resolve => setImmediate(resolve));
  assert.equal(reads().length, 1);
  t.mock.timers.tick(30_000);
  await new Promise<void>(resolve => setImmediate(resolve));
  assert.equal(state().historyProgress.active.status, "timeout");
  assert.deepEqual(state().conversations.other, []);
  control.handle("conversation.read", () => ({ entries: [message("active", "current")], nextCursor: null }));
  client.retryHistory("active");
  await new Promise<void>(resolve => setImmediate(resolve));
  release();
  assert.equal((await client.call("session.get", { id: "active" })).id, "active");
  assert.deepEqual(state().conversations.active.map(e => e.id), ["current"]);
  assert.equal(state().status, "connected");
});
