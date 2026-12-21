import assert from "node:assert/strict";
import test from "node:test";
import { buildCatchUpSummary, withPaneSignIns } from "../src/catch-up";
import { emptySnapshot } from "../src/domain-state";
import type { Activity, Machine, Project, Snapshot } from "../src/generated/contract";
import { sessionScenario } from "./session-scenario";
import { pane } from "./terminal-scenario";

function activeTask() {
  const base = sessionScenario();
  base.start();
  const session = base.update({ name: "Deployment" });
  const worktree = base.updateWorktree({ name: "Deploy to staging" });
  const snapshot = { ...emptySnapshot(), sessions: [session], worktrees: [worktree] };
  return { session, worktree, snapshot };
}

function blocked(reason: "permission" | "question" | "auth" | "error", message: string): Activity {
  return { kind: "blocked", reason, message, actions: [] };
}

const emptySummary = { waiting: [], readyToArchive: [], offline: [] };

test("blocked Managers, Worktrees and Panes carry their reason, message and navigation target", () => {
  const { session, worktree, snapshot } = activeTask();
  session.managerState = { kind: "known", activity: blocked("question", "Which target?") };
  worktree.activity = { kind: "blocked", reason: "error", message: "Prepare failed", actions: ["retryPrepare", "abandon"] };
  const reviewer = pane("review", "Reviewer", "review");
  reviewer.role = { roleId: "role:review", agent: "reviewer" };
  reviewer.currentProfileId = "profile:cli";
  reviewer.state = { kind: "known", activity: blocked("auth", "Log in locally") };
  const rd = pane("rd", "RD", "rd");
  rd.state = { kind: "known", activity: blocked("permission", "Allow edit?") };
  snapshot.panes.push(reviewer, rd);
  assert.deepEqual(buildCatchUpSummary(snapshot), { ...emptySummary, waiting: [
    { id: `manager:${session.id}`, sessionId: session.id, label: "Deployment · Manager", detail: "Waiting for input / Question · Which target?" },
    { id: `worktree:${worktree.id}`, sessionId: session.id, label: "Deployment · Deploy to staging", detail: "Waiting for input / Error · Prepare failed" },
    { id: `sign-in:${reviewer.id}:${reviewer.machineId}:${reviewer.currentProfileId}`, sessionId: session.id, paneId: reviewer.id,
      label: "Deployment · Reviewer", detail: "Waiting for input / Sign in · Log in locally" },
    { id: `pane:${rd.id}`, sessionId: session.id, paneId: rd.id, label: "Deployment · RD", detail: "Waiting for input / Permission · Allow edit?" },
  ] });
  session.phase = "archived";
  assert.deepEqual(buildCatchUpSummary(snapshot), emptySummary);
});

test("Waiting for input counts the source of a Worktree block once", () => {
  const { session, worktree, snapshot } = activeTask();
  const question = blocked("question", "Which release?");
  const ids = () => buildCatchUpSummary(snapshot).waiting.map(item => item.id);
  worktree.activity = question;
  assert.deepEqual(ids(), [`worktree:${worktree.id}`], "Keep independent Worktree blocks when no Manager or Role Pane is blocked");

  session.managerState = { kind: "known", activity: question };
  assert.deepEqual(ids(), [`manager:${session.id}`], "Do not duplicate blocked Manager state mirrored onto worktree.activity");

  session.managerState = { kind: "known", activity: { kind: "idle" } };
  const reviewer = pane("pane:review", "Reviewer", "review-terminal");
  reviewer.role = { roleId: "role:review", agent: "reviewer" };
  reviewer.state = { kind: "known", activity: question };
  snapshot.panes.push(reviewer);
  assert.deepEqual(ids(), [`pane:${reviewer.id}`], "Do not duplicate blocked Pane state mirrored onto worktree.activity");
});

test("delivered Sessions are ready before archiving and wait for input when cleanup pauses", () => {
  const { session, worktree, snapshot } = activeTask();
  session.phase = "delivered";
  const ready = { ...emptySummary, readyToArchive: [
    { id: `delivered:${session.id}`, sessionId: session.id, label: session.name, detail: "Delivered" },
  ] };
  assert.deepEqual(buildCatchUpSummary(snapshot), ready);
  assert.deepEqual(buildCatchUpSummary({ ...snapshot, worktrees: [] }), ready);

  for (const phase of ["delivered", "abandoning"] as const) {
    session.phase = phase;
    worktree.archiveProgress = { status: "blocked", step: "checkDirectories", reason: "sleep 300", waitingMachineId: null };
    assert.deepEqual(buildCatchUpSummary(snapshot), { ...emptySummary, waiting: [{
      id: `archive:${worktree.id}`, label: session.name, sessionId: session.id, detail: "Archive paused · Verifying idle folders · sleep 300",
    }] });
    worktree.archiveProgress = { status: "running", step: "cleanup" };
    assert.deepEqual(buildCatchUpSummary(snapshot), emptySummary);
    worktree.archiveProgress = { status: "completed", pending: [] };
    assert.deepEqual(buildCatchUpSummary(snapshot), emptySummary);
  }
});

test("Catch up keeps delivered Sessions during Manager activity and excludes running Role Panes", () => {
  const { session, snapshot } = activeTask();
  session.phase = "delivered";
  const rd = pane("pane:rd", "rd", "primary/rd");
  rd.role = { roleId: "role:rd", agent: "rd" };
  const switching = { kind: "switching", cause: "manual", from: "cli-profile:a", to: "cli-profile:b" } as const;
  const ready = () => buildCatchUpSummary(snapshot).readyToArchive.map(item => item.sessionId);
  snapshot.panes.push(rd, { ...pane("pane:other", "other", null), worktreeId: "wt:other", sessionId: "session:other", state: switching });
  assert.deepEqual(ready(), [session.id]);
  rd.state = { kind: "known", activity: { kind: "working" } };
  assert.deepEqual(ready(), []);
  rd.state = switching;
  assert.deepEqual(ready(), []);
  rd.state = { kind: "known", activity: { kind: "done" } };
  assert.deepEqual(ready(), [session.id]);
  session.managerState = switching;
  assert.deepEqual(ready(), [session.id]);
  session.managerState = { kind: "known", activity: { kind: "working" } };
  assert.deepEqual(ready(), [session.id]);
  session.managerState = { kind: "known", activity: { kind: "idle" } };
  session.conversationState = { kind: "replying" };
  assert.deepEqual(ready(), [session.id]);
  snapshot.worktrees = [];
  assert.deepEqual(ready(), [session.id]);
  session.conversationState = { kind: "ready" };
  assert.deepEqual(ready(), [session.id]);
});

test("withPaneSignIns filters ready tasks against the latest activity, phase and archive progress", () => {
  const { session, worktree, snapshot } = activeTask();
  session.phase = "delivered";
  const baseline = buildCatchUpSummary(snapshot);
  assert.equal(baseline.readyToArchive.length, 1);
  const live = () => withPaneSignIns(baseline, snapshot);
  session.conversationState = { kind: "replying" };
  assert.deepEqual(live(), baseline, "Keep a delivered task during a Manager reply");
  const rd = pane("pane:rd", "rd", "primary/rd");
  rd.state = { kind: "known", activity: { kind: "working" } };
  snapshot.panes.push(rd);
  assert.deepEqual(live(), emptySummary, "Remove the task when a Pane starts working during the reply");
  rd.state = { kind: "closed" };
  session.conversationState = { kind: "ready" };
  session.phase = "executing";
  assert.deepEqual(live(), emptySummary, "Remove a task reopened by a new pull request");
  session.phase = "delivered";
  worktree.archiveProgress = { status: "running", step: "cleanup" };
  assert.deepEqual(live(), emptySummary, "Remove a task once archiving starts");
  assert.equal(baseline.readyToArchive.length, 1);
});

test("a mismatched Worktree and its running Pane cannot change another Session's Catch-up items", () => {
  const { session, worktree, snapshot } = activeTask();
  session.phase = "delivered";
  const ready = buildCatchUpSummary(snapshot);
  assert.equal(ready.readyToArchive.length, 1);
  worktree.sessionId = "session:other";
  worktree.archiveProgress = { status: "blocked", step: "cleanup", reason: "Other task" };
  const other = pane("pane:other", "other", null);
  other.sessionId = worktree.sessionId;
  other.state = { kind: "known", activity: { kind: "working" } };
  snapshot.panes.push(other);
  for (const worktrees of [[worktree], []]) {
    const input = { ...snapshot, worktrees };
    assert.deepEqual(buildCatchUpSummary(input), ready, "Match Worktree and Pane ownership before checking archive progress");
    assert.deepEqual(withPaneSignIns(ready, input), ready, "Ignore live activity from another Session sharing the Worktree ID");
  }
  snapshot.worktrees = [];
  snapshot.panes.push({ ...other, id: "pane:own", sessionId: session.id });
  assert.deepEqual(buildCatchUpSummary(snapshot), emptySummary, "Use the Session's own active Panes while its Worktree is missing");
});

test("PRs and Done or Working Panes create no Catch-up items", () => {
  const { worktree, snapshot } = activeTask();
  worktree.deliveryBranches = [{ branch: "deploy/fix", state: "merged", prUrl: "https://example.org/pull/12" }];
  for (const kind of ["done", "working"] as const) {
    snapshot.panes.push({ ...pane(kind, kind, kind), role: { roleId: "role:rd", agent: kind }, state: { kind: "known", activity: { kind } } });
  }
  assert.deepEqual(buildCatchUpSummary(snapshot), emptySummary);
});

function signInTask() {
  const task = activeTask();
  const reviewer = pane("pane:review", "Reviewer", "review-terminal");
  reviewer.role = { roleId: "role:review", agent: "reviewer" };
  reviewer.state = { kind: "known", activity: blocked("auth", "Log in locally") };
  task.snapshot.panes.push(reviewer);
  return { ...task, reviewer };
}

test("an initial Role sign-in request disappears when the reason changes or the Session freezes", () => {
  const { session, worktree, snapshot, reviewer } = signInTask();
  const baseline = buildCatchUpSummary(snapshot);
  const initialState = reviewer.state;
  assert.deepEqual(baseline.waiting.map(item => item.id), [`sign-in:${reviewer.id}:${reviewer.machineId}:`]);
  for (const activity of [{ kind: "working" } as const, blocked("permission", "Allow edit?")]) {
    reviewer.state = { kind: "known", activity };
    assert.deepEqual(withPaneSignIns(baseline, snapshot), emptySummary,
      "Remove the baseline sign-in request when the current Pane no longer needs authentication");
  }

  reviewer.state = initialState;
  session.phase = "abandoning";
  assert.deepEqual(withPaneSignIns(baseline, snapshot), emptySummary, "Drop the sign-in request when the Session starts abandoning");
  session.phase = "delivered";
  worktree.archiveProgress = { status: "running", step: "cleanup" };
  assert.deepEqual(withPaneSignIns(baseline, snapshot), emptySummary, "Drop the sign-in request when the Worktree starts archiving");
});

test("initial and live sign-in projections agree for active, frozen, missing-Worktree and mixed snapshots", () => {
  const { session, worktree, snapshot, reviewer } = signInTask();
  const signInId = `sign-in:${reviewer.id}:${reviewer.machineId}:`;
  function check(input: Snapshot, expected: string[], scenario: string) {
    const summary = buildCatchUpSummary(input);
    assert.deepEqual(withPaneSignIns(summary, input), summary,
      `${scenario}: buildCatchUpSummary and withPaneSignIns must agree for the same snapshot. Share their eligibility check so no sign-in is removed immediately.`);
    assert.deepEqual(summary.waiting.map(item => item.id), expected,
      `${scenario}: create sign-in items only for active Role Panes with an available Worktree.`);
  }

  check(snapshot, [signInId], "Active Session");
  check({ ...snapshot, sessions: [{ ...session, phase: "abandoning" }] }, [], "Abandoning Session");
  check({ ...snapshot, worktrees: [{ ...worktree, archiveProgress: { status: "running", step: "cleanup" } }] }, [], "Archiving Worktree");
  check({ ...snapshot, worktrees: [] }, [], "Missing Worktree");

  const abandoning = { ...session, id: "session:other", worktreeId: "wt:other", phase: "abandoning" as const };
  const permission = { ...reviewer, id: "pane:approve", state: { kind: "known" as const, activity: blocked("permission", "Allow edit?") } };
  check({
    ...snapshot, sessions: [session, abandoning], worktrees: [worktree, { ...worktree, id: abandoning.worktreeId, sessionId: abandoning.id }],
    panes: [reviewer, { ...reviewer, id: "pane:frozen", sessionId: abandoning.id, worktreeId: abandoning.worktreeId }, permission],
  }, [signInId, `pane:${permission.id}`], "Mixed Sessions");
});

test("offline impact counts distinct active tasks and movable read-only Panes including hc machine references", () => {
  const { session, worktree, snapshot } = activeTask();
  const offline: Machine = { id: "machine:desk", hcMachineId: "core", config: { name: "Desk", canSleep: true },
    address: { kind: "ssh", host: "desk" }, connection: "offline", setup: { kind: "ready" }, cliHealth: [], toolHealth: [], hcVersionStatus: "supported" };
  snapshot.machines = [offline, { ...offline, id: "unused", hcMachineId: null }, { ...offline, connection: "online", id: "online", hcMachineId: null }];
  const project: Project = { id: "project:deploy", hostingAccess: "ready",
    config: { name: "Deploy", primaryMachineId: offline.id, repository: "deploy", repositories: [{ machineId: "online", path: "/deploy" }] } };
  snapshot.projects.push(project);
  snapshot.managers.push({ id: session.managerId, projectId: project.id,
    config: { name: "Manager", scope: "", handbook: "", defaultTeamId: session.teamId, cliOrder: ["cli-profile:dev"] } });
  worktree.primaryMachineId = offline.id;
  const helper = { ...session, id: "session:helper", worktreeId: "wt:helper", name: "Check release" };
  snapshot.sessions.push(helper, { ...session, id: "archived", phase: "archived", worktreeId: "old" });
  const helperTree = { ...worktree, id: "wt:helper", sessionId: helper.id, primaryMachineId: "online" };
  snapshot.worktrees.push(helperTree, { ...worktree, id: "old", sessionId: "archived" });
  for (const [name, writesCode] of [["Reviewer", false], ["QA", false], ["RD", true]] as const) {
    const id = `role:${name}`;
    helperTree.frozenTeam.roles.push({ id, config: { name, writesCode, instructions: "" } });
    snapshot.panes.push({ ...pane(name, name, name), role: { roleId: id, agent: name }, machineId: "machine:core",
      worktreeId: helperTree.id, sessionId: helper.id });
  }
  snapshot.panes.push({ ...snapshot.panes[0], id: "closed", state: { kind: "closed" } },
    { ...snapshot.panes[0], id: "archived-pane", sessionId: "archived", worktreeId: "old" });
  const { offline: items } = buildCatchUpSummary(snapshot);
  assert.equal(items.length, 1);
  assert.equal(items[0].label, "Desk");
  assert.equal(items[0].detail, "2 affected tasks · 1 movable read-only Pane");
  assert.ok([session.id, helper.id].includes(items[0].sessionId));

  const impactDetail = (controlMachineId?: string) => buildCatchUpSummary(snapshot, controlMachineId).offline[0].detail;
  project.config.repositories = [{ machineId: offline.id, path: "/deploy" }];
  assert.equal(impactDetail(), "2 affected tasks · 0 movable read-only Panes");

  snapshot.machines = snapshot.machines.filter(machine => machine.id !== "online");
  project.config.repositories = [{ machineId: "online", path: "/deploy" }];
  assert.equal(impactDetail(), "2 affected tasks · 0 movable read-only Panes");
  assert.equal(impactDetail("online"), "2 affected tasks · 1 movable read-only Pane");
  project.hostingAccess = "unsupported";
  delete project.config.repository;
  assert.equal(impactDetail("online"), "2 affected tasks · 0 movable read-only Panes");
});
