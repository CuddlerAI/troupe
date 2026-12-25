import assert from "node:assert/strict";
import test from "node:test";
import { foldBoardPage, projectBoard } from "../src/board-projection";
import { layoutPcb } from "../src/pcb-layout";
import { developmentPr, developmentWorkflow, mlWorkflow, researchWorkflow } from "./board-workflows";

import { emptySnapshot } from "../src/domain-state";
import type { BoardSessionDetail } from "../src/board-sync";
import type { BoardEvent, BoardArchiveSummary, Pane } from "../src/generated/contract";
import { sessionScenario } from "./session-scenario";
import { pane } from "./terminal-scenario";

test("replaying the first PR assignment stops before the report and its later review", () => {
  const history = foldBoardPage(undefined, developmentWorkflow(), "2");
  assert.equal(history.currentEvent?.kind, "dispatched");
  assert.equal(history.items.get("ENG-42")?.state, "inProgress");
  assert.equal(history.actorStates.get("pane:rd"), "working");
});

function projectionInput(events: BoardEvent[], selectedRev: string | null) {
  const scenario = sessionScenario();
  scenario.start();
  const session = scenario.update({});
  const worktree = scenario.updateWorktree({});
  const snapshot = emptySnapshot();
  const rolePane = (id: string, roleId: string): Pane => ({
    ...pane(id, id, null), role: { roleId, agent: id }, state: { kind: "unknown", reason: "offline", lastLines: [] },
  });
  snapshot.panes = [rolePane("pane:rd", "role:rd"), rolePane("pane:expert1", "role:expert"),
    rolePane("pane:expert2", "role:expert"), rolePane("pane:train", "role:train"), pane("pane:shell", "Bash", null)];
  const detail: BoardSessionDetail = {
    rev: events.at(-1)?.rev ?? "0", baselineRev: "0", eventsPruned: false,
    items: [...foldBoardPage(undefined, events).items.values()], events,
    summary: { latestTitle: "", doneCount: 0, totalCount: 0 },
    archiveSummary: null, olderCursor: null, loading: false, loadingOlder: false, error: null,
  };
  return { snapshot, session, worktree, detail, selectedRev };
}

for (const [name, workflow] of [
  ["PR rework", developmentWorkflow], ["ML experiment", mlWorkflow], ["expert research", researchWorkflow],
] as const) {
  test(name + " produces the same projection for overlapping pages and baseline replay at every revision", () => {
    const events = workflow();
    for (let i = 0; i < events.length; i++) {
      const targetRev = events[i].rev;
      const midpoint = Math.floor(i / 2);
      const first = foldBoardPage(undefined, events.slice(0, midpoint + 1));
      const before = first.events.length;
      const paged = foldBoardPage(first, events.slice(midpoint), targetRev);
      assert.deepEqual(paged, foldBoardPage(undefined, events, targetRev));
      assert.equal(paged.currentEvent?.title, events[i].title);
      assert.equal(first.events.length, before);
    }
  });
}

test("LIVE uses authoritative Pane LEDs and the frozen Team, replay uses the actors recorded at its step", () => {
  const events = researchWorkflow();
  const source = projectionInput(events, null);
  const live = projectBoard(source);
  assert.equal(live.roles.find(r => r.paneId === "pane:expert1")?.state, "offline");
  assert.ok(!live.roles.some(r => r.paneId === "pane:shell"));
  const replay = projectBoard({ ...source, selectedRev: "2" });
  assert.deepEqual(replay.signals.map(s => s.rev), ["1", "2"]);
  assert.deepEqual(replay.roles.filter(r => r.paneId).map(r => [r.paneId, r.state]), [
    ["pane:expert1", "working"], ["pane:expert2", "working"],
  ]);
  assert.deepEqual(replay.groups.map(g => [g.kind, g.events.length]), [["dispatch", 1], ["dispatch", 1]]);
  assert.ok(replay.groups.every(g => !g.links.length));
});

test("an all-on-demand Team projects a named standby chip for every Role before any Pane starts", () => {
  const source = projectionInput([], null);
  source.snapshot.panes = [];
  const frozen = source.worktree.frozenTeam;
  frozen.roles.push({ id: "role:qa", config: { name: "QA", instructions: "" } });
  const member = frozen.team.config.roles[0];
  frozen.team.config.roles = frozen.roles.map(role => ({ ...member, roleId: role.id, count: 0 }));
  const { roles } = projectBoard(source);
  assert.deepEqual(roles, [
    { roleId: "role:rd", roleName: "RD frontend", count: 0, state: "standby" },
    { roleId: "role:qa", roleName: "QA", count: 0, state: "standby" },
  ]);
  const chips = layoutPcb(roles).chips.filter(chip => chip.kind === "role");
  assert.deepEqual(chips.map(chip => [chip.name, chip.target]), [
    ["RD frontend", { kind: "idle-role", roleId: "role:rd" }],
    ["QA", { kind: "idle-role", roleId: "role:qa" }],
  ]);
});

test("ML re-dispatch keeps the original task and the selected round's evaluation file", () => {
  const source = projectionInput(mlWorkflow(), "5");
  const result = projectBoard(source);
  assert.equal(result.groups.length, 1);
  assert.equal(result.groups[0].title, "Train baseline");
  assert.deepEqual(result.groups[0].events.map(s => s.rev), ["1", "2", "3", "4", "5"]);
  assert.equal(result.currentEvent?.outputs[0].value, "runs/b/eval.json");
  assert.equal(projectBoard({ ...source, selectedRev: "2" }).currentEvent?.outputs[0].value, "runs/a/eval.json");
});

test("an ambiguous report on one Pane preserves both assignments and its candidate list", () => {
  const events = researchWorkflow().slice(0, 2);
  events[1] = { ...events[1], to: events[0].to };
  const candidates = events.map(e => e.dispatchId!);
  events.push({ ...events[1], rev: "3", from: events[0].to, to: events[0].from, kind: "reported", title: "Unattributed report",
    dispatchId: null, binding: { kind: "ambiguous", candidates } });
  const result = projectBoard(projectionInput(events, "3"));
  assert.deepEqual(result.groups.map(g => [g.kind, g.events.map(e => e.rev)]),
    [["dispatch", ["1"]], ["dispatch", ["2"]], ["ambiguous", ["3"]]]);
  assert.deepEqual(result.groups[2].events[0].binding, { kind: "ambiguous", candidates });
  assert.equal(result.roles.find(r => r.paneId === events[0].to)?.state, "working");
});

test("known PR identity groups dispatch and delivery while replay cannot expose a later branch URL", () => {
  const events = researchWorkflow().slice(0, 1);
  events[0] = { ...events[0], inputs: [{ kind: "pr", available: true, label: "Pull request", source: "GitHub", value: "Example/App#42" }] };
  events.push({ ...events[0], kind: "prUpdated", title: "PR merged", rev: "2", dispatchId: null, detail: "merged", inputs: [],
    outputs: [{ kind: "pr", available: true, label: "feature", source: "delivery", value: developmentPr }] });
  const source = projectionInput(events, "1");
  source.worktree.deliveryBranches = [{ branch: "feature", prUrl: developmentPr, state: "merged" }];
  assert.deepEqual(projectBoard(source).groups[0].links, []);
  const current = projectBoard({ ...source, selectedRev: null }).groups;
  assert.equal(current.length, 1);
  assert.deepEqual(current[0].events.map(ev => ev.rev), ["1", "2"]);
  assert.equal(current[0].links[0].url, developmentPr);
  assert.equal(current[0].state, "done");
});

test("a pruned archive projects permanent items, links and final Role states with zero signals", () => {
  const source = projectionInput(developmentWorkflow(), null);
  const archiveSummary: BoardArchiveSummary = {
    finalRev: "9", summary: source.detail.summary, archivedAt: "2026-12-01T10:00:00Z", eventsPruned: true,
    keyMilestones: [], roleFinalStates: [{ paneId: "pane:rd", roleId: "role:rd", state: "done" }],
  };
  const result = projectBoard({ ...source, session: { ...source.session, phase: "archived" },
    detail: { ...source.detail, events: [], eventsPruned: true, archiveSummary } });
  assert.equal(result.roles.find(role => role.paneId === "pane:rd")?.state, "done");
  assert.deepEqual(result.groups.map(group => [group.state, group.links[0].url]), [["done", developmentPr]]);
  assert.deepEqual(result.signals, []);
  assert.equal(result.currentEvent, undefined);
});

test("an explicit item with the same identifier as an inferred group keeps its own history", () => {
  const source = projectionInput(researchWorkflow(), null);
  source.detail.items = ["unassigned:ambiguous", "dispatch:docs"].map((itemId, i) => ({
    ...developmentWorkflow()[0].itemAfter!, itemId, position: i,
  }));
  source.detail.events.push({ ...source.detail.events[3], rev: "5", dispatchId: null,
    binding: { kind: "ambiguous", candidates: ["dispatch:docs", "dispatch:survey"] } });
  const groups = projectBoard(source).groups;
  assert.deepEqual(groups.filter(g => g.kind === "item").map(g => [g.id, g.events.length]), [
    ["unassigned:ambiguous", 0], ["dispatch:docs", 0],
  ]);
  assert.deepEqual(groups.find(g => g.kind === "ambiguous")?.events.map(e => e.rev), ["5"]);
});

test("Handoff and answer steps preserve the recorded block until an unblock edge arrives", () => {
  const dispatch = developmentWorkflow()[1];
  const self = { ...dispatch, from: dispatch.to, dispatchId: null, itemAfter: null, itemId: null };
  const events: BoardEvent[] = [
    { ...dispatch, rev: "1" },
    { ...self, rev: "2", kind: "blocked" },
    { ...dispatch, rev: "3", kind: "answerSent", dispatchId: null },
    { ...self, rev: "4", kind: "handoffStarted" },
    { ...self, rev: "5", kind: "handoffCompleted" },
    { ...self, rev: "6", kind: "unblocked" },
  ];
  for (const [rev, expected] of [["3", "blocked"], ["4", "switching"], ["5", "blocked"], ["6", "working"]]) {
    assert.equal(foldBoardPage(undefined, events, rev).actorStates.get("pane:rd"), expected);
  }
  const rework = foldBoardPage(undefined, developmentWorkflow(), "4");
  assert.equal(rework.actorStates.get("pane:rd"), "done");
});

test("LIVE drops assignment packets when a Pane is offline or done, while history retains that dispatch", () => {
  const events = researchWorkflow().slice(0, 2);
  const source = projectionInput(events, null);
  source.snapshot.panes.find(p => p.id === "pane:expert2")!.state = { kind: "known", activity: { kind: "working" } };
  assert.deepEqual(projectBoard(source).signals.map(e => e.rev), ["2"]);
  source.snapshot.panes.find(p => p.id === "pane:expert2")!.state = { kind: "known", activity: { kind: "done" } };
  assert.deepEqual(projectBoard(source).signals.map(e => e.rev), []);
  assert.deepEqual(projectBoard({ ...source, selectedRev: "2" }).signals.map(e => e.rev), ["1", "2"]);
});

test("Session delivery and a PR update left unbound by the control plane keep their original scope", () => {
  const item = developmentWorkflow().at(-1)!.itemAfter!;
  const unbound: BoardEvent = { ...developmentWorkflow()[7], itemId: null, itemAfter: null };
  const events: BoardEvent[] = [
    { ...unbound, rev: "1" }, { ...unbound, rev: "2", kind: "delivered", outputs: [
      ...unbound.outputs, { ...unbound.outputs[0], value: "https://github.com/example/app/pull/41" },
    ] },
  ];
  const source = projectionInput(events, null);
  source.detail.items = [item];
  const result = projectBoard(source);
  assert.deepEqual(result.groups.find(g => g.kind === "item")?.events, []);
  assert.deepEqual(result.groups.find(g => g.kind === "pr")?.events.map(e => e.rev), ["1"]);
  assert.equal(result.currentEvent?.kind, "delivered");
});

test("a startup reference establishes Pane identity before its first activity is observed", () => {
  const [dispatch] = researchWorkflow();
  const started: BoardEvent = { sessionId: dispatch.sessionId, rev: "1", recordedAt: dispatch.recordedAt,
    kind: "worktreeStarted", title: "Team started", inputs: [],
    outputs: [{ kind: "textSummary", source: "pane:expert1", value: "role:expert", label: "Expert", available: true }] };
  const input = projectionInput([started, { ...dispatch, rev: "2" }], "1");
  assert.equal(projectBoard(input).roles.find(role => role.paneId === "pane:expert1")?.state, "unknown");
  assert.equal(projectBoard({ ...input, selectedRev: "2" }).roles.find(role => role.paneId === "pane:expert1")?.state, "working");
});

test("receiving review reports leaves a PR blocked or awaiting merge, even when the first PR reference arrives with the verdict", () => {
  const [dispatch] = researchWorkflow();
  const pr = { kind: "pr", available: true, value: "Example/App#42", label: "Pull request", source: "GitHub" } as const;
  const events: BoardEvent[] = [
    dispatch,
    { ...dispatch, rev: "2", kind: "reportAccepted" },
    { ...dispatch, rev: "3", kind: "reviewChangesRequested", inputs: [pr] },
    { ...dispatch, rev: "4", kind: "reportAccepted" },
    { ...dispatch, rev: "5", kind: "reviewApproved", inputs: [pr] },
    { ...dispatch, rev: "6", kind: "prUpdated", dispatchId: null, detail: "merged", outputs: [{ ...pr, value: developmentPr }] },
  ];
  const state = (rev: string) => projectBoard(projectionInput(events, rev)).groups;
  assert.equal(state("2")[0].state, "inProgress");
  assert.equal(state("3")[0].kind, "pr");
  assert.equal(state("3")[0].state, "blocked");
  assert.equal(state("4")[0].state, "blocked");
  assert.equal(state("5")[0].state, "inProgress");
  assert.deepEqual(state("6").map(group => [group.state, group.events.length]), [["done", 6]]);
  assert.equal(foldBoardPage(undefined, events, "2").openSignals.size, 0);
  assert.equal(foldBoardPage(undefined, events, "3").actorStates.get(dispatch.to!), "blocked");
  assert.equal(foldBoardPage(undefined, events, "5").actorStates.get(dispatch.to!), "done");
  const unrelated = { ...pr, value: "example/app#409" };
  const reported: BoardEvent = { ...dispatch, rev: "1", kind: "reported", outputs: [unrelated] };
  const groups = projectBoard(projectionInput([reported, ...events.slice(1)], "3")).groups;
  assert.equal(groups[0].title, pr.value);
  const legacy: BoardEvent = { ...dispatch, rev: "2", kind: "reviewAccepted" };
  assert.equal(projectBoard(projectionInput([{ ...dispatch, inputs: [pr] }, legacy], null)).groups[0].state, "inProgress");
  assert.equal(projectBoard(projectionInput([dispatch, legacy], null)).groups[0].state, "done");
});

test("an archived board prefers verified delivery PRs over stale Worktree snapshots without leaking future merges into replay", () => {
  const [dispatch] = researchWorkflow();
  const source = projectionInput([{ ...dispatch, inputs: [{ kind: "pr", label: "Pull request", value: "example/app#42", source: "review", available: true }] }], null);
  source.worktree.deliveryBranches = [{ branch: "old", state: "open", prUrl: developmentPr }];
  const board = { ...source, session: { ...source.session, phase: "archived" as const }, archive: {
    sessionId: dispatch.sessionId, outcome: "merged" as const, files: [], pending: [], prs: [], leftovers: [], screens: [], summary: [],
    deliveryPrs: [{ repository: "example/app", number: 42, prUrl: developmentPr, state: "merged" as const }],
  } };
  assert.equal(projectBoard(board).groups[0].state, "done");
  assert.equal(projectBoard({ ...board, selectedRev: "1" }).groups[0].state, "inProgress");
  for (const state of ["closed", "unknown"] as const) {
    const archive = { ...board.archive, deliveryPrs: [{ ...board.archive.deliveryPrs[0], state }] };
    assert.equal(projectBoard({ ...board, archive }).groups[0].state, state);
    assert.equal(projectBoard({ ...board, archive, selectedRev: "1" }).groups[0].state, "inProgress");
  }
});
