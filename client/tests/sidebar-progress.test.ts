import assert from "node:assert/strict";
import test from "node:test";
import { emptySnapshot } from "../src/domain-state";
import type { Activity, DeliveryBranch, Manager, Pane } from "../src/generated/contract";
import {
  hasOpenPrCiFailed, hasOpenPrCiRunning, isDraftTask, isReadyToArchive, loadSidebarGrouping, primaryDeliveryPr, projectMonogram, projectProgressSummary,
  saveSidebarGrouping, SIDEBAR_GROUPING_KEY, sortWaitingTasks, taskBlockedBadge, taskProgressKind,
  taskSidebarLane, workspaceProgressSummary, type SidebarTaskStatus,
} from "../src/sidebar-progress";
import { sessionScenario } from "./session-scenario";
import { pane } from "./terminal-scenario";

const blocked: Activity = { kind: "blocked", reason: "question", message: "Continue?", actions: [] };

function activeTask() {
  const scenario = sessionScenario();
  scenario.start();
  return { session: scenario.update({}), worktree: scenario.updateWorktree({ activity: { kind: "idle" } }) };
}

function knownPane(activity: Activity, id: string = activity.kind): Pane {
  return { ...pane(id, id, null), state: { kind: "known", activity } };
}

test("paused archive, Pane, Worktree or Manager blocks take precedence over delivery and work", () => {
  const { session, worktree } = activeTask();
  session.phase = "delivered";
  const working = knownPane({ kind: "working" });
  assert.equal(taskProgressKind(session, { ...worktree, archiveProgress: {
    status: "blocked", step: "checkDirectories", reason: "Folder in use",
  } }, [working]), "blocked");
  assert.equal(taskProgressKind(session, worktree, [working, knownPane(blocked)]), "blocked");
  assert.equal(taskProgressKind(session, { ...worktree, activity: blocked }, [working]), "blocked");
  session.managerState = { kind: "known", activity: blocked };
  assert.equal(taskProgressKind(session, worktree, [working]), "blocked");
});

test("completed Panes do not count as delivery while the Session is executing", () => {
  const { session, worktree } = activeTask();
  const done = [knownPane({ kind: "done" }, "rd"), knownPane({ kind: "done" }, "reviewer")];
  session.managerState = { kind: "known", activity: { kind: "idle" } };
  for (const kind of ["idle", "done"] as const) {
    worktree.activity = { kind };
    assert.equal(taskProgressKind(session, worktree, done), "idle", "Only a delivered Session can be Done");
  }
  worktree.activity = { kind: "working" };
  assert.equal(taskProgressKind(session, worktree, done), "working");
  assert.equal(taskProgressKind(session, worktree, []), "working");
  session.phase = "delivered";
  assert.equal(taskProgressKind(session, worktree, done), "done");
  assert.equal(taskProgressKind(session, worktree, []), "done");
  assert.equal(taskProgressKind(session, worktree, [knownPane({ kind: "idle" })]), "done");
});

const switching: Pane["state"] = { kind: "switching", cause: "manual", from: "cli-profile:a", to: "cli-profile:b" };

for (const phase of ["executing", "delivered"] as const) {
  test(`${phase} tasks resume when a Pane works or switches`, () => {
    const { session, worktree } = activeTask();
    session.phase = phase;
    const rd = knownPane({ kind: "working" });
    assert.equal(taskProgressKind(session, worktree, [rd]), "working");
    assert.equal(taskProgressKind(session, worktree, [{ ...rd, state: switching }]), "working");
  });

  test(`${phase} tasks with all Panes done run during archive cleanup`, () => {
    const { session, worktree } = activeTask();
    session.phase = phase;
    const done = [knownPane({ kind: "done" })];
    assert.equal(taskProgressKind(session, { ...worktree, archiveProgress: { status: "running", step: "cleanup" } }, done), "working");
  });
}

for (const phase of ["draft", "executing", "delivered"] as const) {
  test(`Manager activity alone keeps ${phase} tasks ${phase === "delivered" ? "done" : "working"}`, () => {
    const { session, worktree } = activeTask();
    session.phase = phase;
    const panes = phase === "draft" ? [] : [knownPane({ kind: "done" })];
    const bound = phase === "draft" ? undefined : worktree;
    if (phase === "delivered") worktree.activity = { kind: "working" };
    const expected = phase === "delivered" ? "done" : "working";
    assert.equal(taskProgressKind({ ...session, conversationState: { kind: "replying" } }, bound, panes), expected);
    assert.equal(taskProgressKind({ ...session, managerState: { kind: "known", activity: { kind: "working" } } }, bound, panes), expected);
    assert.equal(taskProgressKind({ ...session, managerState: switching }, bound, panes), expected);
  });
}

test("abandoning takes precedence over completed Panes", () => {
  const { session, worktree } = activeTask();
  assert.equal(taskProgressKind({ ...session, phase: "abandoning" }, worktree, []), "working");
  assert.equal(taskProgressKind({ ...session, phase: "abandoning" }, worktree, [knownPane({ kind: "done" })]), "working");
});

test("idle includes empty or partially finished tasks, but only unbound draft Sessions are drafts", () => {
  const { session, worktree } = activeTask();
  session.managerState = { kind: "unknown", reason: "offline", lastKnown: blocked, lastLines: [] };
  assert.equal(taskProgressKind(session, worktree, []), "idle");
  assert.equal(taskProgressKind(session, worktree, [knownPane({ kind: "done" }), knownPane({ kind: "idle" })]), "idle");
  const draft = sessionScenario().update({});
  assert.equal(taskProgressKind(draft, undefined, []), "idle");
  assert.equal(isDraftTask(draft, undefined), true);
  assert.equal(isDraftTask(draft, worktree), false);
  assert.equal(isDraftTask({ ...draft, worktreeId: worktree.id }, undefined), false);
  assert.equal(isDraftTask({ ...session, worktreeId: null }, undefined), false);
});

const github: DeliveryBranch = { branch: "rd/feature", state: "open", prUrl: "https://github.com/example/app/pull/327/files" };
const gitlab: DeliveryBranch = { branch: "rd/docs", state: "merged", prUrl: "https://gitlab.com/example/app/-/merge_requests/42" };
const next: DeliveryBranch = { branch: "rd/next", state: "open", prUrl: "https://github.com/example/app/pull/328" };
const closed: DeliveryBranch = { branch: "rd/old", state: "closed", prUrl: "https://github.com/example/app/pull/300" };

test("open PR CI runs before delivery, keeps archive hidden and never makes failure a block", () => {
  const { session, worktree } = activeTask();
  session.managerState = { kind: "known", activity: { kind: "idle" } };
  for (const phase of ["executing", "delivered"] as const) {
    session.phase = phase;
    worktree.deliveryBranches = [{ ...github, ciStatus: "running" }];
    assert.equal(taskProgressKind(session, worktree, []), "working");
    assert.equal(isReadyToArchive(session, worktree, []), false);
    assert.equal(taskProgressKind(session, worktree, [knownPane(blocked)]), "blocked");
    for (const ciStatus of ["failed", "passed", undefined] as const) {
      worktree.deliveryBranches = [{ ...closed, ciStatus: "running" }, { ...gitlab, ciStatus: "running" }, { ...github, ciStatus }];
      assert.equal(taskProgressKind(session, worktree, []), phase === "delivered" ? "done" : "idle");
      assert.equal(taskBlockedBadge(session, worktree, []), null);
      assert.equal(isReadyToArchive(session, worktree, []), phase === "delivered");
      assert.equal(taskProgressKind(session, worktree, [knownPane({ kind: "working" })]), "working");
    }
  }
});

test("open PR CI selects running before failed, then other open and merged PRs", () => {
  const branches: DeliveryBranch[] = [
    { ...gitlab, ciStatus: "running" }, { ...closed, ciStatus: "failed" },
    { ...github, ciStatus: "passed" }, { ...next, ciStatus: "failed" },
    { ...github, prUrl: "https://github.com/example/app/pull/329", ciStatus: "running" },
  ];
  const worktree = { deliveryBranches: branches };
  assert.deepEqual(primaryDeliveryPr(worktree), { label: "#329", url: branches[4].prUrl, state: "open", ciStatus: "running" });
  assert.ok(hasOpenPrCiRunning(worktree));
  assert.ok(hasOpenPrCiFailed(worktree));
  branches.pop();
  assert.equal(hasOpenPrCiRunning(worktree), false);
  assert.deepEqual(primaryDeliveryPr(worktree), { label: "#328", url: next.prUrl, state: "open", ciStatus: "failed" });
  branches.pop();
  assert.equal(hasOpenPrCiFailed(worktree), false);
  assert.deepEqual(primaryDeliveryPr(worktree), { label: "#327", url: github.prUrl, state: "open", ciStatus: "passed" });
  branches.pop();
  assert.deepEqual(primaryDeliveryPr(worktree), { label: "!42", url: gitlab.prUrl, state: "merged" });
});

test("the first open PR takes precedence over merged and closed deliveries", () => {
  const deliveryBranches = [closed, gitlab, github, next];
  const pr = primaryDeliveryPr({ deliveryBranches });
  assert.ok(pr);
  const state: "open" | "merged" = pr.state;
  assert.equal(state, "open");
  assert.equal(pr.label, "#327");
  assert.equal(pr.url, github.prUrl);
});

test("the first merged GitLab delivery is used only when there are no open PRs", () => {
  assert.deepEqual(primaryDeliveryPr({ deliveryBranches: [closed, gitlab, { ...github, state: "merged" }] }),
    { label: "!42", state: "merged", url: gitlab.prUrl });
  const prUrl = "https://example.org/review/123";
  assert.deepEqual(primaryDeliveryPr({ deliveryBranches: [gitlab, { ...github, prUrl }] }),
    { label: "PR", state: "open", url: prUrl });
  assert.equal(primaryDeliveryPr({ deliveryBranches: [closed] }), null);
  assert.equal(primaryDeliveryPr({ deliveryBranches: [] }), null);
  assert.equal(primaryDeliveryPr(undefined), null);
});

test("delivery numbers must occupy a complete path segment", () => {
  for (const [prUrl, label] of [
    ["https://example.com/pull/123abc", "PR"],
    ["https://gitlab.com/app/-/merge_requests/42abc", "PR"],
    ["https://example.com/pull/123?view=files", "#123"],
    ["https://example.com/merge_requests/42#note", "!42"],
  ]) assert.equal(primaryDeliveryPr({ deliveryBranches: [{ ...github, prUrl }] })?.label, label, prUrl);
});

test("GitLab merge request numbers take precedence over pull segments in the project path", () => {
  const prUrl = "https://gitlab.com/group/pull/99/-/merge_requests/42";
  assert.equal(primaryDeliveryPr({ deliveryBranches: [{ ...gitlab, prUrl }] })?.label, "!42", prUrl);
});

function projectTasks() {
  const snapshot = emptySnapshot();
  const { session, worktree } = activeTask();
  const project = { id: "project:app" };
  const manager: Manager = { id: session.managerId, projectId: project.id,
    config: { name: "RD", scope: "", handbook: "", defaultTeamId: session.teamId, cliOrder: ["cli-profile:dev"] } };
  const second = { ...manager, id: "manager:design" };
  snapshot.managers.push(manager, second);
  snapshot.sessions.push(session,
    { ...session, id: "session:draft", phase: "draft", worktreeId: null, managerId: second.id },
    { ...session, id: "session:paused", worktreeId: "wt:paused", phase: "delivered" },
    { ...session, id: "session:old", worktreeId: "wt:old", phase: "archived" });
  snapshot.worktrees.push(
    { ...worktree, deliveryBranches: [github, gitlab, next] },
    { ...worktree, id: "wt:paused", sessionId: "session:paused", deliveryBranches: [closed],
      archiveProgress: { status: "blocked", step: "preflight", reason: "Offline" } },
    { ...worktree, id: "wt:old", sessionId: "session:old", deliveryBranches: [github] });
  snapshot.panes.push(knownPane({ kind: "done" }), { ...pane("previous", "previous", null), state: { kind: "closed" } });
  return { project, snapshot, manager, session };
}

test("Project progress counts all Managers and open PRs, skips archived Sessions and ignores closed Panes", () => {
  const { snapshot, project } = projectTasks();
  assert.deepEqual(projectProgressSummary(snapshot, project),
    { total: 3, wait: 3, blocked: 1, working: 0, done: 0, idle: 2, openPrs: 2, donePercent: 0 });
  snapshot.worktrees[1].archiveProgress = { status: "running", step: "cleanup" };
  assert.deepEqual(projectProgressSummary(snapshot, project),
    { total: 3, wait: 2, blocked: 0, working: 1, done: 0, idle: 2, openPrs: 2, donePercent: 0 });
  snapshot.worktrees[1].archiveProgress = { status: "notStarted" };
  assert.deepEqual(projectProgressSummary(snapshot, project),
    { total: 3, wait: 2, blocked: 0, working: 0, done: 1, idle: 2, openPrs: 2, donePercent: 33 });
  const empty = { total: 0, wait: 0, blocked: 0, working: 0, done: 0, idle: 0, openPrs: 0, donePercent: 0 };
  assert.deepEqual(projectProgressSummary(snapshot, { ...project, closed: true }), empty);
  assert.deepEqual(projectProgressSummary(snapshot, { id: "project:empty" }), empty);
});

test("global progress uses task totals, excludes closed Projects and respects Session and Worktree bindings", () => {
  const { snapshot, project, manager, session } = projectTasks();
  const docs = { id: "project:docs" };
  const old = { id: "project:old", closed: true };
  snapshot.managers.push({ ...manager, id: "manager:docs", projectId: docs.id },
    { ...manager, id: "manager:old", projectId: old.id });
  const writing = { ...session, id: "session:writing", managerId: "manager:docs", worktreeId: "wt:writing" };
  snapshot.sessions.push(writing,
    { ...writing, id: "session:delivered", phase: "delivered", worktreeId: "wt:stale" },
    { ...session, id: "session:closed", managerId: "manager:old", worktreeId: "wt:closed" });
  const { worktree } = activeTask();
  snapshot.worktrees.push({ ...worktree, id: writing.worktreeId, sessionId: writing.id, deliveryBranches: [github] },
    { ...worktree, id: "wt:stale", sessionId: "session:other", activity: blocked, deliveryBranches: [github] },
    { ...worktree, id: "wt:closed", sessionId: "session:closed", activity: blocked, deliveryBranches: [github] });
  snapshot.panes.push({ ...knownPane({ kind: "working" }), worktreeId: writing.worktreeId, sessionId: writing.id });
  const all = workspaceProgressSummary(snapshot, [project, docs, old]);
  assert.deepEqual(all, { total: 5, wait: 3, blocked: 1, working: 1, done: 1, idle: 2, openPrs: 3, donePercent: 20 });
  assert.equal(all.wait, all.blocked + all.idle);
  assert.equal(all.wait + all.working + all.done, all.total);
  const docsOnly = workspaceProgressSummary(snapshot, [docs]);
  assert.deepEqual(docsOnly, { total: 2, wait: 0, blocked: 0, working: 1, done: 1, idle: 0, openPrs: 1, donePercent: 50 });
  assert.equal(docsOnly.wait + docsOnly.working + docsOnly.done, docsOnly.total);
  assert.equal(workspaceProgressSummary(snapshot, []).donePercent, 0);
});

test("taskSidebarLane maps blocked and idle to wait while preserving working and done", () => {
  assert.equal(taskSidebarLane("blocked"), "wait");
  assert.equal(taskSidebarLane("idle"), "wait");
  assert.equal(taskSidebarLane("working"), "working");
  assert.equal(taskSidebarLane("done"), "done");
});

test("sortWaitingTasks stably pins blocked tasks before idle tasks without mutating input", () => {
  const input: { id: string; kind: SidebarTaskStatus }[] = [
    { id: "idle-1", kind: "idle" },
    { id: "blocked-1", kind: "blocked" },
    { id: "idle-2", kind: "idle" },
    { id: "blocked-2", kind: "blocked" },
    { id: "idle-3", kind: "idle" },
  ];
  const sorted = sortWaitingTasks(input);
  assert.deepEqual(sorted.map(item => item.id), ["blocked-1", "blocked-2", "idle-1", "idle-2", "idle-3"]);
  assert.deepEqual(input.map(item => item.id), ["idle-1", "blocked-1", "idle-2", "blocked-2", "idle-3"]);
  assert.deepEqual(sortWaitingTasks([]), []);
});

test("taskBlockedBadge maps archive and all four blocked reasons in priority order", () => {
  const { session, worktree } = activeTask();
  const reasonActivity = (reason: "permission" | "auth" | "error" | "question"): Activity => ({
    kind: "blocked", reason, message: "Blocked", actions: [],
  });
  const blockedManager = { ...session, managerState: { kind: "known" as const, activity: reasonActivity("question") } };
  const blockedWorktree = { ...worktree, activity: reasonActivity("auth") };
  const errorPane = knownPane(reasonActivity("error"), "pane:err");
  const permPane = knownPane(reasonActivity("permission"), "pane:perm");
  const offlineBlockedPane: Pane = {
    ...pane("pane:off", "off", null),
    state: { kind: "unknown", reason: "offline", lastKnown: reasonActivity("error"), lastLines: [] },
  };
  const pausedWorktree = {
    ...blockedWorktree,
    archiveProgress: { status: "blocked" as const, step: "preflight" as const, reason: "Offline" },
  };

  assert.deepEqual(taskBlockedBadge(blockedManager, pausedWorktree, [errorPane, permPane]), { label: "Archive", tone: "amber" });
  assert.deepEqual(taskBlockedBadge(blockedManager, blockedWorktree, [knownPane({ kind: "working" }), offlineBlockedPane, errorPane, permPane]),
    { label: "Error", tone: "red" });
  assert.deepEqual(taskBlockedBadge(blockedManager, blockedWorktree, [permPane, errorPane]),
    { label: "Permission", tone: "amber" });
  assert.deepEqual(taskBlockedBadge(blockedManager, blockedWorktree, [knownPane({ kind: "done" })]),
    { label: "Sign in", tone: "amber" });
  assert.deepEqual(taskBlockedBadge(blockedManager, worktree, [knownPane({ kind: "idle" })]),
    { label: "Question", tone: "amber" });

  for (const [reason, expected] of [
    ["permission", { label: "Permission", tone: "amber" }],
    ["auth", { label: "Sign in", tone: "amber" }],
    ["error", { label: "Error", tone: "red" }],
    ["question", { label: "Question", tone: "amber" }],
  ] as const) {
    assert.deepEqual(taskBlockedBadge(session, worktree, [knownPane(reasonActivity(reason))]), expected, "pane " + reason);
    assert.deepEqual(taskBlockedBadge(session, { ...worktree, activity: reasonActivity(reason) }, []), expected, "worktree " + reason);
    assert.deepEqual(taskBlockedBadge({ ...session, managerState: { kind: "known", activity: reasonActivity(reason) } }, undefined, []),
      expected, "manager " + reason);
  }

  const offlineManager = { ...session, managerState: { kind: "unknown" as const, reason: "offline" as const, lastKnown: blocked, lastLines: [] } };
  assert.equal(taskBlockedBadge(offlineManager, worktree, [offlineBlockedPane, knownPane({ kind: "working" })]), null);
  assert.equal(taskBlockedBadge(session, undefined, []), null);
});

test("Project monograms split Latin words and keep up to two characters for single words and supplementary Unicode letters", () => {
  for (const [name, expected] of [
    ["sample-project-demo", "SP"], ["  model__test ", "MT"], ["org/repo", "OR"], ["Task  Board", "TB"],
    ["SampleNotes", "SN"], ["ÉquipeÉtude", "ÉÉ"], ["LANViewer", "LV"], ["troupe", "TR"], ["x", "X"],
    ["Ω Δ", "ΩΔ"], ["Ä-Ö", "ÄÖ"], ["Å_É", "ÅÉ"], ["2-app", "2A"],
    ["𐐀/ΩΔ", "𐐀Ω"], ["\u{10780}-app", "\u{10780}A"],
    ["ΩΔΣΠ", "ΩΔ"], ["Ω", "Ω"], ["𐐀ΩΔ", "𐐀Ω"], ["", "?"], ["  ", "?"],
  ]) assert.equal(projectMonogram(name), expected, name);
});

test("sidebar grouping persists both modes and defaults to grouped for missing or invalid values", () => {
  const values = new Map<string, string>();
  const storage = {
    getItem: (key: string) => values.get(key) ?? null,
    setItem(key: string, value: string) { values.set(key, value); },
  };
  assert.equal(SIDEBAR_GROUPING_KEY, "troupe.sidebar.taskGrouping");
  assert.equal(loadSidebarGrouping(storage), "grouped");
  values.set(SIDEBAR_GROUPING_KEY, "other");
  assert.equal(loadSidebarGrouping(storage), "grouped");
  saveSidebarGrouping(storage, "flat");
  assert.equal(values.get(SIDEBAR_GROUPING_KEY), "flat");
  assert.equal(loadSidebarGrouping(storage), "flat");
  saveSidebarGrouping(storage, "grouped");
  assert.equal(values.get(SIDEBAR_GROUPING_KEY), "grouped");
});

test("unavailable storage, SecurityError and QuotaExceededError do not interrupt grouping", () => {
  const storage = {
    getItem(): never { throw new DOMException("Access denied", "SecurityError"); },
    setItem(): never { throw new DOMException("Storage full", "QuotaExceededError"); },
  };
  assert.equal(loadSidebarGrouping(storage), "grouped");
  assert.doesNotThrow(() => saveSidebarGrouping(storage, "flat"));
  assert.equal(loadSidebarGrouping(undefined), "grouped");
  assert.doesNotThrow(() => saveSidebarGrouping(undefined, "grouped"));
});
