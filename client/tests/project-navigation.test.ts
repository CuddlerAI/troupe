import assert from "node:assert/strict";
import test from "node:test";
import { emptySnapshot } from "../src/domain-state";
import type { Manager, Pane, Session } from "../src/generated/contract";
import { loadRecentSessions, rememberSession, resolveProjectSwitchTarget, saveRecentSessions } from "../src/project-navigation";
import { sessionScenario } from "./session-scenario";
import { pane } from "./terminal-scenario";

const storageKey = "troupe.lastSessionByProject";

test("recent visits move to the front once and cap each Project at ten without mutating earlier lists", () => {
  const ids = Array.from({ length: 12 }, (_, index) => "session:" + index);
  const initial = { first: [ids[0]], other: ["session:other"] };
  const recent = ids.reduce((state, id) => rememberSession(state, "first", id), initial as Record<string, string[]>);
  const next = rememberSession(recent, "first", ids[2]);
  assert.deepEqual(initial.first, [ids[0]]);
  assert.deepEqual(recent.first, ids.slice(2).reverse());
  assert.deepEqual(next.first, [ids[2], ...ids.slice(3).reverse()]);
  assert.deepEqual(next.other, initial.other);
  const values = new Map<string, string>();
  saveRecentSessions({ setItem: (key, value) => { values.set(key, value); } }, next);
  assert.equal(values.get(storageKey), JSON.stringify(next));
  assert.deepEqual(loadRecentSessions({ getItem: key => values.get(key) ?? null }), next);
});

test("recent storage ignores invalid containers and entries and survives denied reads and writes", () => {
  const read = (raw: string | null) => loadRecentSessions({ getItem: () => raw });
  for (const raw of [null, "", "{", "null", "0", '"value"', '[["bad"]]']) assert.deepEqual(read(raw), {});
  const ids = Array.from({ length: 11 }, (_, index) => "session:" + index);
  assert.deepEqual(read(JSON.stringify({
    invalid: "one", old: null, object: { id: "no" }, mixed: [42, null, "one", {}, "one", "two"], long: ids,
  })), { mixed: ["one", "two"], long: ids.slice(0, 10) });
  const deny = () => { throw new Error("Storage unavailable"); };
  assert.deepEqual(loadRecentSessions({ getItem: deny }), {});
  assert.doesNotThrow(() => saveRecentSessions({ setItem: deny }, { first: ["one"] }));
});

function tasks() {
  const scenario = sessionScenario();
  const idle = scenario.update({});
  const manager: Manager = { id: scenario.managerId, projectId: scenario.projectId,
    config: { name: "Manager", scope: "", handbook: "", defaultTeamId: "", cliOrder: ["cli-profile:dev"] } };
  const snapshot = { ...emptySnapshot(), managers: [manager, { ...manager, id: "other", projectId: "other" }] };
  const resolve = (sessions: Session[], recent: string[] = []) =>
    resolveProjectSwitchTarget({ ...snapshot, sessions }, manager.projectId, { [manager.projectId]: recent });
  return { idle, scenario, snapshot, resolve };
}

test("switching skips missing, archived and other Projects' tasks before taking the first valid visit", () => {
  const { idle, resolve } = tasks();
  const sessions: Session[] = [idle, { ...idle, id: "other", managerId: "other" },
    { ...idle, id: "old", phase: "archived" }, { ...idle, id: "plan" }];
  assert.deepEqual(resolve(sessions, ["missing", "old", "other", "plan", idle.id]), { kind: "session", id: "plan" });
  assert.deepEqual(resolve(sessions, ["missing", "old", "other"]), { kind: "session", id: idle.id });
  for (const none of [[], sessions.slice(1, 3)]) {
    assert.deepEqual(resolve(none, ["old"]), { kind: "project", id: "project:troupe" });
  }
});

test("successive deletions exhaust local visits, then use local priority and finally Project Home", () => {
  const { idle, scenario, snapshot } = tasks();
  const other = { ...idle, id: "other", managerId: "other" };
  const archived: Session = { ...idle, id: "old", phase: "archived" };
  const running: Session = { ...idle, id: "running", conversationState: { kind: "replying" } };
  const recent = rememberSession({ other: [other.id], [scenario.projectId]: [idle.id] }, scenario.projectId, "deleted");
  const resolve = (...remaining: Session[]) => resolveProjectSwitchTarget(
    { ...snapshot, sessions: [other, archived, ...remaining] }, scenario.projectId, recent);
  assert.deepEqual(resolve(running, idle), { kind: "session", id: idle.id });
  assert.deepEqual(resolve(running), { kind: "session", id: running.id });
  assert.deepEqual(resolve(), { kind: "project", id: scenario.projectId });
});

test("cold switching uses blocked, working, done, idle in stable order with only active bound Panes", () => {
  const { idle, scenario, snapshot, resolve } = tasks();
  const done: Session = { ...idle, id: "done", phase: "delivered" };
  const running: Session = { ...idle, id: "running", conversationState: { kind: "replying" } };
  const waiting: Session = { ...idle, id: "waiting",
    managerState: { kind: "known", activity: { kind: "blocked", reason: "question", message: "Ready?", actions: [] } } };
  const sessions: Session[] = [];
  for (const task of [idle, done, running, waiting]) {
    sessions.push(task, { ...task, id: task.id + "-later" });
    assert.deepEqual(resolve(sessions), { kind: "session", id: task.id });
  }
  const tree = scenario.updateWorktree({ activity: { kind: "idle" } });
  const blocked: Pane = { ...pane("pane:rd", "RD", null), state: waiting.managerState };
  snapshot.worktrees.push(tree);
  snapshot.panes.push(blocked);
  const bound = { ...idle, worktreeId: tree.id };
  assert.deepEqual(resolve([running, bound]), { kind: "session", id: bound.id });
  assert.deepEqual(resolve([running, { ...bound, id: "wrong" }]), { kind: "session", id: running.id });
  blocked.state = { kind: "closed" };
  assert.deepEqual(resolve([running, bound]), { kind: "session", id: running.id });
});
