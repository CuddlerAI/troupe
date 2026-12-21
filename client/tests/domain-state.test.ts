import assert from "node:assert/strict";
import test from "node:test";
import { applyEvent, initialDomain } from "../src/domain-state";
import type { ArchiveRecord, Change, Pane, Session } from "../src/generated/contract";
import { sessionScenario } from "./session-scenario";
import { pane } from "./terminal-scenario";

function applyChanges() {
  let state = initialDomain();
  let sequence = 0;
  return (change: Change) => {
    state = applyEvent(state, { sequence: String(++sequence), event: { kind: "domainChanged", change } });
    return state.snapshot;
  };
}

test("Pane updates retain their position, new Panes append and deleted Panes disappear", () => {
  const apply = applyChanges();
  const upsert = (value: Pane) => apply({ operation: "upsert", entity: { resource: "pane", value } }).panes;
  const first = pane("pane:1", "rd", null);
  const second = pane("pane:2", "rd2", null);
  const third = pane("pane:3", "rd3", null);
  upsert(first);
  const previous = upsert(second);
  const updated = { ...first, automaticModel: false };
  assert.deepEqual(upsert(updated), [updated, second]);
  assert.deepEqual(previous, [first, second]);
  assert.deepEqual(upsert(third), [updated, second, third]);
  assert.deepEqual(apply({ operation: "delete", key: { resource: "pane", id: second.id } }).panes, [updated, third]);
});

test("Session updates retain their position, new Sessions append and deleted Sessions disappear", () => {
  const apply = applyChanges();
  const first = sessionScenario().update({});
  const second = { ...first, id: "session:2" };
  const third = { ...first, id: "session:3" };
  const upsert = (value: Session) => apply({ operation: "upsert", entity: { resource: "session", value } }).sessions;
  upsert(first);
  upsert(second);
  const updated = { ...first, name: "Updated" };
  assert.deepEqual(upsert(updated), [updated, second]);
  assert.deepEqual(upsert(third), [updated, second, third]);
  assert.deepEqual(apply({ operation: "delete", key: { resource: "session", id: first.id } }).sessions, [second, third]);
});

test("archive updates and deletions match the Session ID", () => {
  const apply = applyChanges();
  const upsert = (value: ArchiveRecord) => apply({ operation: "upsert", entity: { resource: "archive", value } }).archives;
  const first: ArchiveRecord = { sessionId: "session:1", outcome: "merged", files: [], leftovers: [], pending: [], prs: [], screens: [], summary: [] };
  const second = { ...first, sessionId: "session:2" };
  upsert(first);
  upsert(second);
  const updated = { ...first, summary: ["Merged"] };
  assert.deepEqual(upsert(updated), [updated, second]);
  assert.deepEqual(apply({ operation: "delete", key: { resource: "archive", sessionId: first.sessionId } }).archives, [second]);
});

test("deleting a Project clears only its cached board revision", () => {
  const previous = { ...initialDomain(), projectBoardRevisions: { "project:deleted": 1, "project:kept": 3 } };
  const next = applyEvent(previous, { sequence: "1", event: {
    kind: "domainChanged", change: { operation: "delete", key: { resource: "project", id: "project:deleted" } },
  } });
  assert.deepEqual(next.projectBoardRevisions, { "project:kept": 3 });
  assert.equal(previous.projectBoardRevisions["project:deleted"], 1);
});

test("ProjectTerminal restarts replace one entry and closing removes it", () => {
  const apply = applyChanges();
  const first = { id: "pterm:1", projectId: "project:one", name: "shell 1", cwd: "/repo",
    machineId: "machine:one", createdAt: "2026-12-01T00:00:00Z" };
  const next = { ...first, terminal: { machineId: first.machineId, hcTerminalId: "second" } };
  const legacy = initialDomain();
  assert.deepEqual(legacy.snapshot.projectTerminals, []);
  delete legacy.snapshot.projectTerminals;
  const event = { kind: "domainChanged", change: { operation: "upsert", entity: { resource: "projectTerminal", value: first } } } as const;
  assert.deepEqual(applyEvent(legacy, { sequence: "1", event }).snapshot.projectTerminals, [first]);
  for (const value of [first, next]) {
    const snapshot = apply({ operation: "upsert", entity: { resource: "projectTerminal", value } });
    assert.deepEqual(snapshot.projectTerminals, [value]);
  }
  assert.deepEqual(apply({ operation: "delete", key: { resource: "projectTerminal", id: first.id } }).projectTerminals, []);
});
