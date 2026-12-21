import assert from "node:assert/strict";
import test from "node:test";
import { ControlClient } from "../src/control-client";
import type { BoardEvent, BoardItem, BoardSummary, Session } from "../src/generated/contract";
import { FakeControl, FakeRpcError } from "./fake-control";

function session(id: string, name = "Task"): Session {
  return {
    id,
    managerId: "manager:1",
    managerShortId: "m1",
    name,
    phase: "executing",
    teamId: "team:1",
    worktreeId: "wt:1",
    cliSessions: [],
    conversationState: { kind: "ready" },
    managerState: { kind: "known", activity: { kind: "idle" } },
    managerTerminal: { machineId: "machine:1", hcTerminalId: "t1" },
  };
}

function summary(title: string, doneCount: number, totalCount: number, extra: Partial<BoardSummary> = {}): BoardSummary {
  return { latestTitle: title, doneCount, totalCount, ...extra };
}

function item(sessionId: string, itemId: string, position: number, state: BoardItem["state"], title = itemId): BoardItem {
  return {
    sessionId,
    itemId,
    position,
    title,
    state,
    version: 1,
    links: [],
    meta: {},
    createdAt: "2026-12-08T10:00:00Z",
    updatedAt: "2026-12-08T10:00:00Z",
  };
}

function boardEvent(sessionId: string, rev: string, title: string, extra: Partial<BoardEvent> = {}): BoardEvent {
  return {
    sessionId,
    rev,
    recordedAt: "2026-12-08T10:00:00Z",
    kind: "dispatched",
    title,
    inputs: [],
    outputs: [],
    ...extra,
  };
}

test("boardChanged updates summary cache monotonically and session deletion clears both summary and detail cache", async t => {
  const control = new FakeControl();
  const s1 = session("session:1");
  const s2 = session("session:2");
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "session", value: s1 } } });
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "session", value: s2 } } });
  const client = new ControlClient(control.open, "desktop-1");
  t.after(() => client.stop());
  client.start();
  await control.until(() => client.store.getState().status === "connected");

  control.emit({ kind: "boardChanged", sessionId: s1.id, rev: "3", summary: summary("Rev 3", 1, 2) });
  control.emit({ kind: "boardChanged", sessionId: s2.id, rev: "1", summary: summary("Other", 0, 1) });
  await control.until(() => client.store.getState().boardSummaries[s2.id]?.rev === "1");

  control.emit({ kind: "boardChanged", sessionId: s1.id, rev: "2", summary: summary("Stale rev 2", 0, 2) });
  control.emit({ kind: "boardChanged", sessionId: s1.id, rev: "3", summary: summary("Duplicate rev 3", 0, 2) });
  await control.until(() => client.store.getState().sequence === "6");

  assert.equal(client.store.getState().boardSummaries[s1.id]?.rev, "3");
  assert.equal(client.store.getState().boardSummaries[s1.id]?.summary.latestTitle, "Rev 3");
  assert.equal(client.store.getState().boardSummaries[s2.id]?.summary.latestTitle, "Other");

  control.emit({ kind: "domainChanged", change: { operation: "delete", key: { resource: "session", id: s1.id } } });
  await control.until(() => client.store.getState().boardSummaries[s1.id] === undefined);
  assert.equal(client.store.getState().boardDetails[s1.id], undefined);
  assert.equal(client.store.getState().boardSummaries[s2.id]?.rev, "1");
});

test("ensureBoardSummary fetches once per snapshot epoch and never requests events", async t => {
  const control = new FakeControl();
  const s1 = session("session:1");
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "session", value: s1 } } });
  control.setBoard(s1.id, {
    items: [item(s1.id, "ENG-1", 0, "inProgress", "Build shell")],
    events: [boardEvent(s1.id, "1", "Started")],
    summary: summary("Started", 0, 1, { latestKind: "worktreeStarted" }),
  });
  const client = new ControlClient(control.open, "desktop-1", 5);
  t.after(() => client.stop());
  client.start();
  await control.until(() => client.store.getState().status === "connected");

  await client.ensureBoardSummary(s1.id);
  await client.ensureBoardSummary(s1.id);
  assert.equal(client.store.getState().boardSummaries[s1.id]?.rev, "1");
  assert.equal(control.requests.filter(r => r.method === "board.read" && r.params.input.mode === "summary").length, 1);
  assert.equal(control.requests.filter(r => r.method === "board.read" && r.params.input.mode === "events").length, 0);

  control.emit({ kind: "boardChanged", sessionId: s1.id, rev: "2", summary: summary("Dispatched RD", 0, 1, { latestKind: "dispatched" }) });
  await control.until(() => client.store.getState().boardSummaries[s1.id]?.rev === "2");
  await client.ensureBoardSummary(s1.id);
  assert.equal(control.requests.filter(r => r.method === "board.read" && r.params.input.mode === "summary").length, 1);
  assert.equal(control.requests.filter(r => r.method === "board.read" && r.params.input.mode === "events").length, 0);

  control.disconnect();
  control.emit({ kind: "boardChanged", sessionId: s1.id, rev: "3", summary: summary("Offline event", 1, 1, { latestKind: "reviewAccepted" }) });
  control.expireHistory();
  await control.until(() => client.store.getState().status === "connected" && client.store.getState().snapshotVersion === 2);
  assert.equal(client.store.getState().boardSummaries[s1.id], undefined);
  await client.ensureBoardSummary(s1.id);
  assert.equal(client.store.getState().boardSummaries[s1.id]?.rev, "3");
  assert.equal(control.requests.filter(r => r.method === "board.read" && r.params.input.mode === "summary").length, 2);
  assert.equal(control.requests.filter(r => r.method === "board.read" && r.params.input.mode === "events").length, 0);
});

test("loadBoard reads current at R, catches up (R, T] from concurrent boardChanged, and decodes paged chunks", async t => {
  const control = new FakeControl();
  control.pageBytes = 128;
  const s1 = session("session:1");
  const s2 = session("session:2");
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "session", value: s1 } } });
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "session", value: s2 } } });
  const item1 = item(s1.id, "ENG-1", 0, "inProgress", "Shell");
  control.setBoard(s1.id, {
    items: [item1],
    events: [boardEvent(s1.id, "1", "Started"), boardEvent(s1.id, "2", "Dispatched")],
    summary: summary("Dispatched", 0, 1),
  });
  const client = new ControlClient(control.open, "desktop-1");
  t.after(() => client.stop());
  client.start();
  await control.until(() => client.store.getState().status === "connected");

  const releaseCurrent = control.hold("board.read");
  const loading = client.loadBoard(s1.id);
  await control.until(() => control.requests.some(r => r.method === "board.read" && r.params.input.mode === "current"));

  const doneItem: BoardItem = { ...item1, state: "done", version: 2 };
  control.appendBoardEvent(s1.id, boardEvent(s1.id, "3", "Reported", { itemId: "ENG-1" }), summary("Reported", 0, 1));
  control.emit({ kind: "boardChanged", sessionId: s2.id, rev: "9", summary: summary("Interleaved other session", 1, 1) });
  control.appendBoardEvent(s1.id, boardEvent(s1.id, "4", "Accepted", { itemId: "ENG-1", itemAfter: doneItem }), summary("Accepted", 1, 1));
  await control.until(() => client.store.getState().boardSummaries[s1.id]?.rev === "4");

  releaseCurrent();
  await loading;

  const detail = client.store.getState().boardDetails[s1.id]!;
  assert.equal(detail.rev, "4");
  assert.deepEqual(detail.events.map(e => e.rev), ["1", "2", "3", "4"]);
  assert.equal(detail.items[0].state, "done");
  assert.equal(detail.summary.doneCount, 1);
  assert.equal(client.store.getState().boardDetails[s2.id], undefined);
  assert.equal(client.store.getState().boardSummaries[s2.id]?.rev, "9");
  assert.ok(control.requests.some(r => r.method === "board.readChunk"));
  const eventReq = control.requests.find(r => r.method === "board.read" && r.params.input.mode === "events");
  assert.ok(eventReq && eventReq.method === "board.read" && eventReq.params.input.mode === "events");
  assert.equal(eventReq.params.input.afterRev, "2");
  assert.equal(eventReq.params.input.throughRev, "4");
});

test("catch-up ignores duplicate pages and triggers full current re-read when a revision gap occurs", async t => {
  const control = new FakeControl();
  const s1 = session("session:1");
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "session", value: s1 } } });

  let currentCalls = 0;
  let eventsCalls = 0;
  control.handle("board.read", input => {
    if (input.mode === "current") {
      currentCalls += 1;
      if (currentCalls === 1) {
        return {
          mode: "current",
          rev: "2",
          baselineRev: "0",
          eventsPruned: false,
          items: [],
          summary: summary("Rev 2", 0, 0),
          events: [boardEvent(s1.id, "1", "One"), boardEvent(s1.id, "2", "Two")],
          nextCursor: null,
          archiveSummary: null,
        };
      }
      return {
        mode: "current",
        rev: "5",
        baselineRev: "0",
        eventsPruned: false,
        items: [],
        summary: summary("Rev 5", 1, 1),
        events: [
          boardEvent(s1.id, "1", "One"),
          boardEvent(s1.id, "2", "Two"),
          boardEvent(s1.id, "3", "Three"),
          boardEvent(s1.id, "4", "Four"),
          boardEvent(s1.id, "5", "Five"),
        ],
        nextCursor: null,
        archiveSummary: null,
      };
    }
    if (input.mode === "events") {
      eventsCalls += 1;
      if (eventsCalls === 1) {
        return {
          mode: "events",
          throughRev: "4",
          eventsPruned: false,
          events: [boardEvent(s1.id, "2", "Duplicate Two"), boardEvent(s1.id, "3", "Three")],
          nextCursor: "page-2",
        };
      }
      if (eventsCalls === 2) {
        return {
          mode: "events",
          throughRev: "4",
          eventsPruned: false,
          events: [boardEvent(s1.id, "3", "Duplicate Three"), boardEvent(s1.id, "4", "Four")],
          nextCursor: null,
        };
      }
      return {
        mode: "events",
        throughRev: "5",
        eventsPruned: false,
        events: [boardEvent(s1.id, "5", "Gap missing 4")],
        nextCursor: null,
      };
    }
    return { mode: "summary", rev: "2", summary: summary("Rev 2", 0, 0) };
  });

  const client = new ControlClient(control.open, "desktop-1");
  t.after(() => client.stop());
  client.start();
  await control.until(() => client.store.getState().status === "connected");

  const unwatch = client.watchBoard(s1.id);
  t.after(unwatch);
  await control.until(() => client.store.getState().boardDetails[s1.id]?.rev === "2");
  assert.deepEqual(client.store.getState().boardDetails[s1.id]?.events.map(e => e.rev), ["1", "2"]);

  control.emit({ kind: "boardChanged", sessionId: s1.id, rev: "4", summary: summary("Rev 4", 0, 1) });
  await control.until(() => client.store.getState().boardDetails[s1.id]?.rev === "4");
  assert.deepEqual(client.store.getState().boardDetails[s1.id]?.events.map(e => e.rev), ["1", "2", "3", "4"]);
  assert.equal(currentCalls, 1);

  control.handle("board.read", input => {
    if (input.mode === "events") {
      return {
        mode: "events",
        throughRev: "6",
        eventsPruned: false,
        events: [boardEvent(s1.id, "6", "Skipped 5")],
        nextCursor: null,
      };
    }
    currentCalls += 1;
    return {
      mode: "current",
      rev: "6",
      baselineRev: "0",
      eventsPruned: false,
      items: [],
      summary: summary("Rev 6", 1, 1),
      events: ["1", "2", "3", "4", "5", "6"].map(r => boardEvent(s1.id, r, `Step ${r}`)),
      nextCursor: null,
      archiveSummary: null,
    };
  });
  control.emit({ kind: "boardChanged", sessionId: s1.id, rev: "6", summary: summary("Rev 6", 1, 1) });
  await control.until(() => client.store.getState().boardDetails[s1.id]?.rev === "6");
  assert.equal(currentCalls, 2);
  assert.deepEqual(client.store.getState().boardDetails[s1.id]?.events.map(e => e.rev), ["1", "2", "3", "4", "5", "6"]);
});

test("late board responses and old control scope caches are discarded on reconnectFresh or scope switch", async t => {
  const controlA = new FakeControl();
  const s1 = session("session:1");
  controlA.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "session", value: s1 } } });
  controlA.setBoard(s1.id, {
    items: [item(s1.id, "OLD-1", 0, "done", "From scope A")],
    events: [boardEvent(s1.id, "1", "From scope A")],
    summary: summary("From scope A", 1, 1),
  });

  const clientA = new ControlClient(controlA.open, "desktop-1", 5, "scope-a");
  t.after(() => clientA.stop());
  clientA.start();
  await controlA.until(() => clientA.store.getState().status === "connected");

  const releaseLate = controlA.hold("board.read");
  const pendingLoad = clientA.loadBoard(s1.id);
  await controlA.until(() => controlA.requests.some(r => r.method === "board.read"));

  clientA.reconnectFresh("scope-b");
  releaseLate();
  await pendingLoad;

  assert.equal(clientA.scope, "scope-b");
  assert.equal(clientA.store.getState().boardDetails[s1.id], undefined);
  assert.equal(clientA.store.getState().boardSummaries[s1.id], undefined);
});

test("delta reconnect catches up watched boards, unwatched boards skip events in chat, and catchUp preserves prepended older events", async t => {
  const control = new FakeControl();
  const s1 = session("session:1");
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "session", value: s1 } } });
  const eventsByRev = new Map<string, BoardEvent>([
    ["1", boardEvent(s1.id, "1", "Step 1")],
    ["2", boardEvent(s1.id, "2", "Step 2")],
    ["3", boardEvent(s1.id, "3", "Step 3")],
    ["4", boardEvent(s1.id, "4", "Step 4")],
    ["5", boardEvent(s1.id, "5", "Step 5")],
    ["6", boardEvent(s1.id, "6", "Step 6")],
  ]);
  control.handle("board.read", input => {
    if (input.mode === "current") {
      return {
        mode: "current",
        rev: "3",
        baselineRev: "0",
        eventsPruned: false,
        items: [],
        summary: summary("Step 3", 0, 1),
        events: [eventsByRev.get("2")!, eventsByRev.get("3")!],
        nextCursor: "older:1",
        archiveSummary: null,
      };
    }
    if (input.mode === "events") {
      if (input.cursor === "older:1") {
        return {
          mode: "events",
          throughRev: "3",
          eventsPruned: false,
          events: [eventsByRev.get("1")!],
          nextCursor: null,
        };
      }
      const after = BigInt(input.afterRev ?? "0");
      const through = BigInt(input.throughRev ?? "3");
      const slice = [...eventsByRev.values()].filter(ev => BigInt(ev.rev) > after && BigInt(ev.rev) <= through);
      return {
        mode: "events",
        throughRev: String(through),
        eventsPruned: false,
        events: slice,
        nextCursor: null,
      };
    }
    return { mode: "summary", rev: "3", summary: summary("Step 3", 0, 1) };
  });

  const client = new ControlClient(control.open, "desktop-1", 5);
  t.after(() => client.stop());
  client.start();
  await control.until(() => client.store.getState().status === "connected");

  const unwatch = client.watchBoard(s1.id);
  await control.until(() => client.store.getState().boardDetails[s1.id]?.rev === "3");

  control.disconnect();
  control.emit({ kind: "boardChanged", sessionId: s1.id, rev: "4", summary: summary("Step 4", 0, 1) });
  await control.until(() => client.store.getState().status === "connected" && client.store.getState().boardDetails[s1.id]?.rev === "4");
  assert.deepEqual(client.store.getState().boardDetails[s1.id]?.events.map(e => e.rev), ["2", "3", "4"]);

  const releaseHold = control.hold("board.read");
  const olderPromise = client.loadOlderBoardEvents(s1.id);
  control.emit({ kind: "boardChanged", sessionId: s1.id, rev: "5", summary: summary("Step 5", 0, 1) });
  await control.until(() => control.requests.filter(r => r.method === "board.read" && r.params.input.mode === "events").length >= 3);
  releaseHold();
  await olderPromise;
  await control.until(() => client.store.getState().boardDetails[s1.id]?.rev === "5");
  assert.deepEqual(client.store.getState().boardDetails[s1.id]?.events.map(e => e.rev), ["1", "2", "3", "4", "5"]);

  unwatch();
  const eventsBefore = control.requests.filter(r => r.method === "board.read" && r.params.input.mode === "events").length;
  control.emit({ kind: "boardChanged", sessionId: s1.id, rev: "6", summary: summary("Step 6", 1, 1) });
  await control.until(() => client.store.getState().boardSummaries[s1.id]?.rev === "6");
  assert.equal(control.requests.filter(r => r.method === "board.read" && r.params.input.mode === "events").length, eventsBefore);
  assert.equal(client.store.getState().boardDetails[s1.id]?.rev, "5");

  const unwatchAgain = client.watchBoard(s1.id);
  t.after(unwatchAgain);
  await control.until(() => client.store.getState().boardDetails[s1.id]?.rev === "6");
  assert.deepEqual(client.store.getState().boardDetails[s1.id]?.events.map(e => e.rev), ["1", "2", "3", "4", "5", "6"]);
});

test("P1: eventsPruned bypasses gapRetried, multi-page second gap keeps intact state, error recovers via current, offline watch reloads on delta reconnect, and concurrent loads deduplicate", async t => {
  const control = new FakeControl();
  const s1 = session("session:1");
  const sGap = session("session:gap");
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "session", value: s1 } } });
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "session", value: sGap } } });

  let modeScenario: "failFirst" | "healthy" | "gap1" | "awaitPrunedEvents" | "prunedCurrent" = "failFirst";
  let currentCount = 0;
  let eventsCount = 0;
  let gapPage2Count = 0;
  control.handle("board.read", input => {
    if (input.sessionId === sGap.id) {
      if (input.mode === "current") {
        return {
          mode: "current",
          rev: "2",
          baselineRev: "0",
          eventsPruned: false,
          items: [item(sGap.id, "G-1", 0, "inProgress", "Intact item")],
          summary: summary("Step 2", 0, 1),
          events: [boardEvent(sGap.id, "1", "Step 1"), boardEvent(sGap.id, "2", "Step 2")],
          nextCursor: null,
          archiveSummary: null,
        };
      }
      if (input.mode === "events") {
        if (input.cursor === "p2") {
          gapPage2Count += 1;
          return {
            mode: "events",
            throughRev: "4",
            eventsPruned: false,
            events: [boardEvent(sGap.id, "99", "Broken page 2")],
            nextCursor: null,
          };
        }
        return {
          mode: "events",
          throughRev: input.throughRev ?? "4",
          eventsPruned: false,
          events: [boardEvent(sGap.id, "3", "Page 1 valid", {
            itemId: "G-1",
            itemAfter: { ...item(sGap.id, "G-1", 0, "done", "Mutated page 1"), version: 2 },
          })],
          nextCursor: "p2",
        };
      }
      return { mode: "summary", rev: "2", summary: summary("Step 2", 0, 1) };
    }
    if (input.mode === "current") {
      currentCount += 1;
      if (modeScenario === "failFirst") {
        throw new FakeRpcError("Temporary read failure", -32000);
      }
      if (modeScenario === "prunedCurrent") {
        return {
          mode: "current",
          rev: "6",
          baselineRev: "6",
          eventsPruned: true,
          items: [item(s1.id, "ENG-1", 0, "done", "Archived item")],
          summary: summary("Archived", 1, 1, { latestKind: "archived" }),
          events: [],
          nextCursor: null,
          archiveSummary: {
            finalRev: "6",
            archivedAt: "2026-11-01T00:00:00Z",
            eventsPruned: true,
            roleFinalStates: [{ paneId: "pane:1", roleId: "role:rd", state: "done" }],
            keyMilestones: [{ rev: "6", kind: "archived", recordedAt: "2026-11-01T00:00:00Z", title: "Archived" }],
            summary: summary("Archived", 1, 1, { latestKind: "archived" }),
          },
        };
      }
      return {
        mode: "current",
        rev: "2",
        baselineRev: "0",
        eventsPruned: false,
        items: [item(s1.id, "ENG-1", 0, "inProgress", "Live item")],
        summary: summary("Step 2", 0, 1),
        events: [boardEvent(s1.id, "1", "Step 1"), boardEvent(s1.id, "2", "Step 2")],
        nextCursor: null,
        archiveSummary: null,
      };
    }
    if (input.mode === "events") {
      eventsCount += 1;
      if (modeScenario === "gap1") {
        modeScenario = "awaitPrunedEvents";
        return {
          mode: "events",
          throughRev: input.throughRev ?? "6",
          eventsPruned: false,
          events: [boardEvent(s1.id, "99", "First gap")],
          nextCursor: null,
        };
      }
      if (modeScenario === "awaitPrunedEvents") {
        modeScenario = "prunedCurrent";
        return { mode: "events", throughRev: "6", eventsPruned: true, events: [], nextCursor: null };
      }
      return { mode: "events", throughRev: input.throughRev ?? "2", eventsPruned: false, events: [], nextCursor: null };
    }
    return { mode: "summary", rev: "2", summary: summary("Step 2", 0, 1) };
  });

  const client = new ControlClient(control.open, "desktop-1", 5);
  t.after(() => client.stop());
  client.start();
  await control.until(() => client.store.getState().status === "connected");

  const unwatch = client.watchBoard(s1.id);
  t.after(unwatch);
  await control.until(() => Boolean(client.store.getState().boardDetails[s1.id]?.error));
  assert.equal(eventsCount, 0);

  modeScenario = "healthy";
  const releaseConcurrent = control.hold("board.read");
  control.emit({ kind: "boardChanged", sessionId: s1.id, rev: "2", summary: summary("Step 2", 0, 1) });
  await control.until(() => currentCount === 2);
  await client.loadBoard(s1.id);
  assert.equal(currentCount, 2);
  releaseConcurrent();
  await control.until(() => client.store.getState().boardDetails[s1.id]?.rev === "2" && !client.store.getState().boardDetails[s1.id]?.loading);
  assert.equal(eventsCount, 0);
  assert.equal(client.store.getState().boardDetails[s1.id]?.items[0]?.title, "Live item");

  modeScenario = "gap1";
  control.emit({ kind: "boardChanged", sessionId: s1.id, rev: "6", summary: summary("Archived", 1, 1, { latestKind: "archived" }) });
  await control.until(() => client.store.getState().boardDetails[s1.id]?.eventsPruned === true);
  assert.equal(eventsCount, 2);
  assert.equal(client.store.getState().boardDetails[s1.id]?.error, null);
  assert.equal(client.store.getState().boardDetails[s1.id]?.archiveSummary?.finalRev, "6");

  const unwatchGap = client.watchBoard(sGap.id);
  t.after(unwatchGap);
  await control.until(() => client.store.getState().boardDetails[sGap.id]?.rev === "2");
  control.emit({ kind: "boardChanged", sessionId: sGap.id, rev: "4", summary: summary("Step 4", 0, 1) });
  await control.until(() => Boolean(client.store.getState().boardDetails[sGap.id]?.error));
  assert.equal(gapPage2Count, 2);
  assert.equal(client.store.getState().boardDetails[sGap.id]?.rev, "2");
  assert.deepEqual(client.store.getState().boardDetails[sGap.id]?.events.map(e => e.rev), ["1", "2"]);
  assert.equal(client.store.getState().boardDetails[sGap.id]?.items[0]?.title, "Intact item");

  const s2 = session("session:2");
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "session", value: s2 } } });
  await control.until(() => client.store.getState().snapshot.sessions.some(item => item.id === s2.id));
  control.disconnect();
  await control.until(() => client.store.getState().status !== "connected");
  modeScenario = "healthy";
  const unwatchS2 = client.watchBoard(s2.id);
  t.after(unwatchS2);
  await control.until(() => client.store.getState().status === "connected" && client.store.getState().boardDetails[s2.id]?.rev === "2");
  assert.equal(client.store.getState().boardDetails[s2.id]?.items[0]?.title, "Live item");
});

test("P2 & B1: archive invalidates active cache, silent 30-day prune refreshes on re-entry, and archived concurrent loads deduplicate", async t => {
  const control = new FakeControl();
  const s1 = session("session:1");
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "session", value: s1 } } });
  control.setBoard(s1.id, {
    rev: "2",
    items: [item(s1.id, "ENG-1", 0, "inProgress", "Active work")],
    events: [boardEvent(s1.id, "1", "Started"), boardEvent(s1.id, "2", "Dispatched")],
    summary: summary("Dispatched", 0, 1),
  });
  const client = new ControlClient(control.open, "desktop-1", 5);
  t.after(() => client.stop());
  client.start();
  await control.until(() => client.store.getState().status === "connected");

  const unwatch = client.watchBoard(s1.id);
  await control.until(() => client.store.getState().boardDetails[s1.id]?.rev === "2");
  assert.equal(client.store.getState().boardDetails[s1.id]?.archiveSummary, null);
  unwatch();

  control.setBoard(s1.id, {
    rev: "3",
    eventsPruned: false,
    items: [item(s1.id, "ENG-1", 0, "done", "Active work")],
    events: [boardEvent(s1.id, "1", "Started"), boardEvent(s1.id, "2", "Dispatched"), boardEvent(s1.id, "3", "Archived", { kind: "archived" })],
    summary: summary("Archived", 1, 1, { latestKind: "archived" }),
    archiveSummary: {
      finalRev: "3",
      archivedAt: "2026-12-08T12:00:00Z",
      eventsPruned: false,
      roleFinalStates: [{ paneId: "pane:rd1", roleId: "role:rd", state: "done" }],
      keyMilestones: [{ rev: "3", kind: "archived", recordedAt: "2026-12-08T12:00:00Z", title: "Archived" }],
      summary: summary("Archived", 1, 1, { latestKind: "archived" }),
    },
  });
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "session", value: { ...s1, phase: "archived" } } } });
  control.emit({
    kind: "domainChanged",
    change: {
      operation: "upsert",
      entity: {
        resource: "archive",
        value: { sessionId: s1.id, outcome: "merged", files: [], prs: [], pending: [], leftovers: [], screens: [], summary: [] },
      },
    },
  });
  await control.until(() => client.store.getState().boardDetails[s1.id] === undefined);

  const currentCallsBefore = control.requests.filter(r => r.method === "board.read" && r.params.input.mode === "current").length;
  const releaseArchiveLoad = control.hold("board.read");
  const unwatchReplay = client.watchBoard(s1.id);
  await control.until(() => control.requests.filter(r => r.method === "board.read" && r.params.input.mode === "current").length === currentCallsBefore + 1);
  await client.loadBoard(s1.id);
  assert.equal(control.requests.filter(r => r.method === "board.read" && r.params.input.mode === "current").length, currentCallsBefore + 1);
  releaseArchiveLoad();
  await control.until(() => client.store.getState().boardDetails[s1.id]?.archiveSummary?.finalRev === "3" && !client.store.getState().boardDetails[s1.id]?.loading);
  assert.deepEqual(client.store.getState().boardDetails[s1.id]?.archiveSummary?.roleFinalStates, [{ paneId: "pane:rd1", roleId: "role:rd", state: "done" }]);
  assert.equal(client.store.getState().boardDetails[s1.id]?.eventsPruned, false);
  unwatchReplay();

  control.setBoard(s1.id, {
    rev: "3",
    eventsPruned: true,
    items: [item(s1.id, "ENG-1", 0, "done", "Active work")],
    events: [],
    summary: summary("Archived", 1, 1, { latestKind: "archived" }),
    archiveSummary: {
      finalRev: "3",
      archivedAt: "2026-12-08T12:00:00Z",
      eventsPruned: true,
      roleFinalStates: [{ paneId: "pane:rd1", roleId: "role:rd", state: "done" }],
      keyMilestones: [{ rev: "3", kind: "archived", recordedAt: "2026-12-08T12:00:00Z", title: "Archived" }],
      summary: summary("Archived", 1, 1, { latestKind: "archived" }),
    },
  });
  const unwatchPruned = client.watchBoard(s1.id);
  await control.until(() => client.store.getState().boardDetails[s1.id]?.eventsPruned === true);
  assert.equal(client.store.getState().boardDetails[s1.id]?.events.length, 0);
  unwatchPruned();

  const callsAfterPruned = control.requests.filter(r => r.method === "board.read" && r.params.input.mode === "current").length;
  const unwatchCached = client.watchBoard(s1.id);
  t.after(unwatchCached);
  await client.loadBoard(s1.id);
  assert.equal(control.requests.filter(r => r.method === "board.read" && r.params.input.mode === "current").length, callsAfterPruned);
});
