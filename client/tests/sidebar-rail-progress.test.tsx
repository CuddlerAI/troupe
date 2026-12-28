import "./dom";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import test, { type TestContext } from "node:test";
import { act } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { controlStorage } from "../src/control-storage";
import type { Entity, Pane, Project, Session } from "../src/generated/contract";
import { Icon } from "../src/icons";
import { offlineScenario } from "./offline-scenario";
import { click, fill } from "./dom";
import { sessionScenario, startingManager } from "./session-scenario";
import { pane } from "./terminal-scenario";
import { button, openWorkspace, press } from "./workspace-dom";

function projects() {
  const scenario = sessionScenario();
  const publish = (entity: Entity) => scenario.control.emit({ kind: "domainChanged", change: { operation: "upsert", entity } });
  const draft = scenario.update({ name: "Review" });
  const docs: Project = { id: "project:docs", hostingAccess: "ready",
    config: { name: "Docs", primaryMachineId: "machine:primary", repositories: [] } };
  publish({ resource: "project", value: docs });
  publish({ resource: "manager", value: { id: "manager:docs", projectId: docs.id,
    config: { name: "Editor", scope: "", handbook: "", defaultTeamId: "", cliOrder: ["cli-profile:dev"] } } });
  const guide: Session = { ...draft, id: "session:guide", managerId: "manager:docs", name: "Release guide", teamId: "",
    managerTerminal: null, managerState: { kind: "closed" }, conversationState: { kind: "stopped" } };
  publish({ resource: "session", value: guide });
  return { ...scenario, publish, docs, draft, guide };
}

function taskNames(sidebar: Element) {
  return [...sidebar.querySelectorAll(".sidebar-task .tree-task-name")].map(item => item.textContent);
}

function checkDrawer(sidebar: Element, name: string, expanded: boolean) {
  const toggle = button(sidebar, `Toggle ${name} team`);
  assert.ok(toggle.matches(".tree-task-header .tree-caret-btn"));
  assert.equal(toggle.getAttribute("aria-expanded"), String(expanded), name + " Team toggle");
  assert.equal(!!toggle.closest(".sidebar-task")!.querySelector(".tree-team-block"), expanded, name + " Team drawer");
}

function checkFocus(sidebar: Element, project: string | null, count: number) {
  assert.equal(sidebar.querySelector(".project-rail [aria-current=true]")?.getAttribute("aria-label"),
    project ? "Focus project: " + project : "All projects overview");
  assert.equal(sidebar.querySelector(".project-focus-header .tree-project-name")?.textContent ?? null, project);
  assert.equal(button(sidebar, "All " + count).getAttribute("aria-pressed"), "true", "Reset the status filter on Project changes");
}

test("the filter toolbar creates tasks for the Project selected on the rail", async t => {
  const { control, draft } = projects();
  const { view } = await openWorkspace(t, control, undefined, draft.id);
  const sidebar = view.querySelector("aside.sidebar")!;
  await press(sidebar, "Focus project: Docs");
  assert.equal(view.querySelector(".topbar-task")?.textContent, "Release guide");
  const create = button(sidebar, "New task in Docs");
  assert.ok(create.matches(".tree-filter > :first-child"), "Place New task first in the filter toolbar");
  assert.equal(create.title, "New task in Docs");
  assert.equal(sidebar.querySelectorAll('.project-focus-header [aria-label^="New task in "]').length, 0);
  assert.ok(button(sidebar.querySelector(".project-focus-header")!, "Project actions: Docs"));
  await click(create);
  assert.ok(view.querySelector('dialog[aria-label="New task for Editor"]'), "Use the Docs Manager");
});

const recentKey = "troupe.lastSessionByProject";

async function deleteTask(view: Element, task: Session) {
  const archived = task.phase === "archived";
  await press(view, "Task actions: " + task.name);
  await press(document.querySelector('[role="menu"]')!, archived ? "Delete archived task..." : "Delete draft...");
  await press(document.querySelector(".confirm-dialog")!, archived ? "Delete archived session" : "Delete draft");
}

test("deleting the selected draft restores the last visit in the same Project before a blocked task", async t => {
  const { control, guide, publish, docs } = projects();
  const notes = { ...guide, id: "session:notes", name: "Notes" };
  publish({ resource: "session", value: notes });
  publish({ resource: "session", value: { ...guide, id: "session:blocked", name: "Blocked",
    managerState: { kind: "known", activity: { kind: "blocked", reason: "question", message: "Ready?", actions: [] } } } });
  const storage = controlStorage(window.localStorage, "delete-recent");
  const { view } = await openWorkspace(t, control, undefined, notes.id, { storage });
  await press(view, /^Release guide/);
  assert.equal(view.querySelector(".topbar-task")?.textContent, guide.name);
  await deleteTask(view, guide);
  assert.equal(view.querySelector(".topbar-task")?.textContent, notes.name);
  checkFocus(view, "Docs", 2);
  assert.equal(JSON.parse(storage.getItem(recentKey)!)[docs.id][0], notes.id);
  await deleteTask(view, notes);
  assert.equal(view.querySelector(".topbar-task")?.textContent, "Blocked");
  checkFocus(view, "Docs", 1);
});

test("immediately deleting the initial draft uses cold priority within its Project", async t => {
  const { control, guide, publish } = projects();
  publish({ resource: "session", value: { ...guide, id: "session:idle", name: "Idle" } });
  publish({ resource: "session", value: { ...guide, id: "session:running", name: "Running", conversationState: { kind: "replying" } } });
  const storage = controlStorage(window.localStorage, "delete-cold");
  const { view } = await openWorkspace(t, control, undefined, guide.id, { storage });
  assert.equal(view.querySelector(".topbar-task")?.textContent, guide.name);
  await deleteTask(view, guide);
  assert.equal(view.querySelector(".topbar-task")?.textContent, "Running");
  checkFocus(view, "Docs", 2);
});

for (const phase of ["draft", "archived"] as const) {
  test(`deleting the selected ${phase} task opens its Project Home when only archives remain`, async t => {
    const { control, draft, guide, publish } = projects();
    const selected = { ...guide, phase };
    publish({ resource: "session", value: selected });
    publish({ resource: "session", value: { ...guide, id: "session:old", name: "Old", phase: "archived" } });
    const { view } = await openWorkspace(t, control, undefined, draft.id);
    await press(view, "Focus project: Docs");
    if (phase === "archived") await press(view, /^Release guide/);
    assert.equal(view.querySelector(".topbar-task")?.textContent, guide.name);
    await deleteTask(view, selected);
    assert.ok(view.querySelector(".project-home"));
    assert.ok(view.querySelector('.tree-project-row[aria-current="page"]'));
    checkFocus(view, "Docs", 0);
  });
}

test("deleting a selected archive returns to its Project's active task without a visit for the archive", async t => {
  const { control, guide, publish } = projects();
  const archived: Session = { ...guide, id: "session:old", name: "Old", phase: "archived" };
  publish({ resource: "session", value: archived });
  const storage = controlStorage(window.localStorage, "delete-archive");
  const { view } = await openWorkspace(t, control, undefined, archived.id, { storage });
  assert.equal(storage.getItem(recentKey), null);
  await deleteTask(view, archived);
  assert.equal(view.querySelector(".topbar-task")?.textContent, guide.name);
  checkFocus(view, "Docs", 1);
});

for (const hasTasks of [true, false]) {
  test(`reloading a deleted Session restores its open Project with ${hasTasks ? "a remaining task" : "no tasks and another closed Project"}`, async t => {
    const { control, draft, docs, guide, publish } = projects();
    const storage = controlStorage(window.localStorage, "deleted-on-reload-" + hasTasks);
    storage.setItem(recentKey, JSON.stringify({ [docs.id]: ["session:deleted", guide.id] }));
    if (!hasTasks) {
      for (const { id } of [draft, guide]) {
        control.emit({ kind: "domainChanged", change: { operation: "delete", key: { resource: "session", id } } });
      }
      publish({ resource: "project", value: { ...docs, id: "project:old", closed: true, config: { ...docs.config, name: "Old" } } });
    }
    const { view } = await openWorkspace(t, control, undefined, "session:deleted", { storage });
    if (hasTasks) assert.equal(view.querySelector(".topbar-task")?.textContent, guide.name);
    else assert.ok(view.querySelector(".project-home"));
    checkFocus(view, "Docs", hasTasks ? 1 : 0);
  });
}

test("deleting an unselected draft preserves the current Session and its open split", async t => {
  const { control, guide, publish } = projects();
  const notes = { ...guide, id: "session:notes", name: "Notes" };
  publish({ resource: "session", value: notes });
  const { view } = await openWorkspace(t, control, undefined, guide.id);
  await press(view, "Show right sidebar");
  assert.ok(view.querySelector(".right-split"));
  await deleteTask(view, notes);
  assert.ok(view.querySelector(".right-split"));
  assert.equal(view.querySelector(".topbar-task")?.textContent, guide.name);
  checkFocus(view, "Docs", 1);
});

test("removing the selected Project falls back even if its archive is still in the snapshot", async t => {
  const { control, draft, guide, docs, publish } = projects();
  publish({ resource: "session", value: { ...guide, phase: "archived" } });
  const { view } = await openWorkspace(t, control, undefined, guide.id);
  await act(async () => control.emit({ kind: "domainChanged", change: { operation: "delete", key: { resource: "project", id: docs.id } } }));
  assert.equal(view.querySelector(".topbar-task")?.textContent, draft.name);
  checkFocus(view, "Troupe", 1);
});

for (const reopen of [false, true]) {
  test(`deleting an explicitly selected archive after ${reopen ? "reopening" : "closing"} its Project respects the current owner`, async t => {
    const { control, draft, guide, docs, publish } = projects();
    const archived: Session = { ...guide, phase: "archived" };
    publish({ resource: "session", value: archived });
    publish({ resource: "project", value: { ...docs, closed: true } });
    const { view } = await openWorkspace(t, control, undefined, draft.id);
    await press(view, "All projects overview");
    await click(view.querySelector<HTMLElement>(".closed-projects summary")!);
    await click(view.querySelector<HTMLButtonElement>(".closed-project-row")!);
    await press(view, /^Release guide/);
    assert.equal(view.querySelector(".topbar-task")?.textContent, guide.name);
    if (reopen) await act(async () => publish({ resource: "project", value: docs }));
    await deleteTask(view, archived);
    if (reopen) assert.ok(view.querySelector(".project-home"));
    else assert.equal(view.querySelector(".topbar-task")?.textContent, draft.name);
    checkFocus(view, reopen ? "Docs" : "Troupe", reopen ? 0 : 1);
  });
}

test("Project Home ignores a Session with the same ID and the rail restores the previous task", async t => {
  const { control, draft, projectId, publish } = projects();
  publish({ resource: "session", value: { ...draft, id: projectId, name: "Same ID" } });
  const storage = controlStorage(window.localStorage, "same-id");
  const { view } = await openWorkspace(t, control, undefined, draft.id, { storage });
  await click(view.querySelector<HTMLButtonElement>(".tree-project-row")!);
  assert.ok(view.querySelector(".project-home"));
  assert.equal(storage.getItem("troupe.selectedSession"), draft.id, "A Project ID must not select a matching Session on Project Home");
  assert.deepEqual(JSON.parse(storage.getItem(recentKey)!), { [projectId]: [draft.id] });
  await press(view, "Focus project: Troupe");
  assert.equal(view.querySelector(".topbar-task")?.textContent, draft.name);
});

test("rail and All cards resume each Project's task and view without opening drawers or carrying a Role split", async t => {
  const { control, draft, guide, publish } = projects();
  publish({ resource: "session", value: { ...draft, id: "session:plan", name: "Plan" } });
  publish({ resource: "session", value: { ...guide, id: "session:notes", name: "Notes" } });
  const { view } = await openWorkspace(t, control, undefined, draft.id, { storage: controlStorage(window.localStorage, "views") });
  const sidebar = view.querySelector("aside.sidebar")!;
  const check = (name: string, mode: string) => {
    assert.equal(view.querySelector(".topbar-task")?.textContent, name);
    assert.equal(view.querySelector(".stage-split")?.getAttribute("data-active-view"), mode);
  };
  await press(sidebar, /^Plan/);
  await press(view.querySelector(".topbar")!, "Board");
  await press(view, "Show right sidebar");
  assert.ok(view.querySelector(".right-split"));
  await press(sidebar, "Run 0");
  await press(sidebar, "Focus project: Troupe");
  checkFocus(sidebar, "Troupe", 2);
  check("Plan", "board");
  assert.ok(view.querySelector(".right-split"));
  await press(sidebar, "Focus project: Docs");
  check("Release guide", "chat");
  assert.equal(view.querySelector(".right-split"), null);
  await press(sidebar, /^Notes/);
  await press(sidebar, "All projects overview");
  check("Notes", "chat");
  await click(sidebar.querySelector<HTMLButtonElement>('.overview-project button[title="Troupe"]')!);
  checkFocus(sidebar, "Troupe", 2);
  check("Plan", "board");
  checkDrawer(sidebar, "Plan", false);
  await press(sidebar, "Focus project: Docs");
  check("Notes", "chat");
  await press(sidebar, "Focus project: Troupe");
  check("Plan", "board");
});

test("archive, static breadcrumb, sidebar header and command palette preserve the last active task", async t => {
  const { control, draft, projectId, publish } = projects();
  const plan = { ...draft, id: "session:plan", name: "Plan" };
  publish({ resource: "session", value: plan });
  publish({ resource: "session", value: { ...draft, id: "session:old", name: "Old", phase: "archived" } });
  const storage = controlStorage(window.localStorage, "visits");
  const { view } = await openWorkspace(t, control, undefined, plan.id, { storage });
  const sidebar = view.querySelector("aside.sidebar")!;
  const initial = JSON.stringify({ [projectId]: [plan.id] });
  assert.equal(storage.getItem(recentKey), initial);
  await click(sidebar.querySelector<HTMLButtonElement>(".archived-sessions .tree-task-row")!);
  assert.equal(view.querySelector(".topbar-task")?.textContent, "Old");
  assert.equal(storage.getItem(recentKey), initial);
  await press(sidebar, "Focus project: Troupe");
  assert.equal(view.querySelector(".topbar-task")?.textContent, "Plan");
  await click(view.querySelector<HTMLElement>(".topbar-project")!);
  assert.equal(view.querySelector(".topbar-task")?.textContent, "Plan");
  assert.equal(storage.getItem(recentKey), initial);
  await click(sidebar.querySelector<HTMLButtonElement>(".tree-project-row")!);
  assert.ok(view.querySelector(".project-home"));
  assert.equal(storage.getItem(recentKey), initial);
  await press(sidebar, "Focus project: Troupe");
  assert.equal(view.querySelector(".topbar-task")?.textContent, "Plan");
  await press(sidebar, "Focus project: Docs");
  await act(async () => { document.dispatchEvent(new window.KeyboardEvent("keydown", { key: "k", ctrlKey: true, bubbles: true })); });
  await click(view.querySelector<HTMLElement>('.palette-group[aria-label="Projects"] [title="Troupe"]')!);
  assert.ok(view.querySelector(".project-home"));
  checkFocus(sidebar, "Troupe", 2);
  await press(sidebar, "Focus project: Troupe");
  assert.equal(view.querySelector(".topbar-task")?.textContent, "Plan");
});

test("switching skips an archived last task, then opens Project Home when the last active task is gone", async t => {
  const { control, draft, guide, publish, update } = projects();
  const plan = { ...draft, id: "session:plan", name: "Plan" };
  publish({ resource: "session", value: plan });
  const { view } = await openWorkspace(t, control, undefined, plan.id, { storage: controlStorage(window.localStorage, "archive") });
  const sidebar = view.querySelector("aside.sidebar")!;
  await press(sidebar, /^Review/);
  await act(async () => { update({ phase: "archived" }); });
  const waiting: Session = { ...draft, id: "session:waiting", name: "Urgent",
    managerState: { kind: "known", activity: { kind: "blocked", reason: "question", message: "Ready?", actions: [] } } };
  await act(async () => publish({ resource: "session", value: waiting }));
  await press(sidebar, "Focus project: Docs");
  assert.equal(view.querySelector(".topbar-task")?.textContent, guide.name);
  await press(sidebar, "Focus project: Troupe");
  assert.equal(view.querySelector(".topbar-task")?.textContent, "Plan", "Use prior history before the Waiting lane");
  await press(sidebar, "Focus project: Docs");
  await act(async () => {
    publish({ resource: "session", value: { ...plan, phase: "archived" } });
    publish({ resource: "session", value: { ...waiting, phase: "archived" } });
  });
  await press(sidebar, "Focus project: Troupe");
  assert.ok(view.querySelector(".project-home"));
  assert.ok(sidebar.querySelector('.tree-project-row[aria-current="page"]'));
  await press(sidebar, "Focus project: Troupe");
  assert.ok(view.querySelector(".project-home"));
});

test("cold switching picks running and then delivered tasks ahead of an idle task in Waiting", async t => {
  const { control, draft, guide, publish } = projects();
  const running: Session = { ...draft, id: "session:running", name: "Implement", conversationState: { kind: "replying" } };
  publish({ resource: "session", value: { ...draft, id: "session:done", name: "Delivered", phase: "delivered" } });
  publish({ resource: "session", value: running });
  const storage = controlStorage(window.localStorage, "cold-switch");
  const { view } = await openWorkspace(t, control, undefined, guide.id, { storage });
  const sidebar = view.querySelector("aside.sidebar")!;
  await press(sidebar, "Focus project: Troupe");
  assert.deepEqual(taskNames(sidebar), ["Review", "Implement", "Delivered"]);
  assert.equal(view.querySelector(".topbar-task")?.textContent, "Implement");
  await press(sidebar, "Wait 1");
  assert.deepEqual(taskNames(sidebar), ["Review"]);
  assert.equal(view.querySelector(".topbar-task")?.textContent, "Implement");
  await press(sidebar, "Focus project: Docs");
  await act(async () => publish({ resource: "session", value: { ...running, phase: "archived" } }));
  await press(sidebar, "Focus project: Troupe");
  assert.equal(view.querySelector(".topbar-task")?.textContent, "Delivered");
});

test("without storage, project switching prioritizes blocked tasks until a task is visited in memory", async t => {
  const { control, draft, guide, publish } = projects();
  publish({ resource: "session", value: { ...draft, id: "session:running", name: "Running", conversationState: { kind: "replying" } } });
  publish({ resource: "session", value: { ...draft, id: "session:waiting", name: "Waiting",
    managerState: { kind: "known", activity: { kind: "blocked", reason: "question", message: "Ready?", actions: [] } } } });
  const deny = () => { throw new Error("Storage unavailable"); };
  const { view } = await openWorkspace(t, control, undefined, guide.id, { storage: { getItem: deny, setItem: deny } });
  await press(view, "Focus project: Troupe");
  assert.equal(view.querySelector(".topbar-task")?.textContent, "Waiting");
  await press(view, /^Review/);
  await press(view, "Focus project: Docs");
  await press(view, "Focus project: Troupe");
  assert.equal(view.querySelector(".topbar-task")?.textContent, "Review");
});

test("rebuilding the workspace restores tasks from control storage and isolates a second control plane", async t => {
  const { control, draft, guide, projectId, docs, publish } = projects();
  const plan = { ...draft, id: "session:plan", name: "Plan" };
  const notes = { ...guide, id: "session:notes", name: "Notes" };
  for (const value of [plan, notes]) publish({ resource: "session", value });
  const windowStorage = controlStorage(window.localStorage, "preferences");
  const open = async (context: TestContext, scope: string) => {
    const storage = controlStorage(window.localStorage, scope);
    const selected = storage.getItem("troupe.selectedSession") ?? draft.id;
    return (await openWorkspace(context, control, undefined, selected, { storage, windowStorage })).view;
  };
  await t.test("visit two tasks in each Project", async context => {
    const view = await open(context, "office");
    await press(view, /^Plan/);
    await press(view, "Focus project: Docs");
    await press(view, /^Notes/);
    assert.deepEqual(JSON.parse(controlStorage(window.localStorage, "office").getItem(recentKey)!), {
      [projectId]: [plan.id, draft.id], [docs.id]: [notes.id, guide.id],
    });
  });
  await t.test("restore both remembered tasks", async context => {
    const view = await open(context, "office");
    assert.equal(view.querySelector(".topbar-task")?.textContent, "Notes");
    await press(view, "Focus project: Troupe");
    assert.equal(view.querySelector(".topbar-task")?.textContent, "Plan");
    await press(view, "Focus project: Docs");
    assert.equal(view.querySelector(".topbar-task")?.textContent, "Notes");
  });
  const view = await open(t, "home");
  await press(view, "Focus project: Docs");
  assert.equal(view.querySelector(".topbar-task")?.textContent, guide.name);
  assert.equal(JSON.parse(controlStorage(window.localStorage, "office").getItem(recentKey)!)[docs.id][0], notes.id);
  assert.equal(windowStorage.getItem(recentKey), null);
});

test("the filter field keeps workspace search and clear separate with a Manager, without one and in All", async t => {
  const { control, draft, publish } = projects();
  publish({ resource: "project", value: { id: "project:empty", hostingAccess: "ready",
    config: { name: "Empty", primaryMachineId: "machine:primary", repositories: [] } } });
  const { view } = await openWorkspace(t, control, undefined, draft.id);
  const sidebar = view.querySelector("aside.sidebar")!;
  for (const name of ["Troupe", "Empty", null]) {
    await press(sidebar, name ? "Focus project: " + name : "All projects overview");
    const toolbar = sidebar.querySelector(".tree-filter")!;
    assert.equal(sidebar.querySelectorAll('[aria-label^="New task in "]').length, name === "Troupe" ? 1 : 0);
    assert.equal(toolbar.querySelectorAll(".task-grouping").length, name ? 1 : 0);
    const field = toolbar.querySelector(".tree-filter-field")!;
    const search = button(field, "Search workspace");
    assert.equal(search.getAttribute("aria-haspopup"), "dialog");
    assert.match(search.title, /^Search workspace \((Ctrl\+K|⌘K)\)$/);
    const input = field.querySelector<HTMLInputElement>('input[aria-label="Filter projects and tasks"]')!;
    assert.equal(input.placeholder, name ? "Filter tasks" : "Filter projects and tasks");
    await fill(input, "review");
    await press(field, "Clear search text");
    assert.equal(input.value, "");
    assert.ok(document.activeElement === input);
    assert.ok(field.contains(search) && !field.querySelector('[aria-label="Clear search text"]'));
  }
});

test("open PR CI moves a quiet task between Running and Waiting without requesting input", async t => {
  const scenario = sessionScenario();
  scenario.start();
  const session = scenario.update({ name: "Review" });
  const pr = { branch: "rd/review", state: "open", prUrl: "https://example.org/pull/42" } as const;
  scenario.updateWorktree({ activity: { kind: "idle" }, deliveryBranches: [pr] });
  const { view } = await openWorkspace(t, scenario.control, undefined, session.id);
  const sidebar = view.querySelector("aside.sidebar")!;
  for (const ciStatus of ["running", "failed", "passed"] as const) {
    await act(async () => { scenario.updateWorktree({ deliveryBranches: [{ ...pr, ciStatus }] }); });
    const lane = ciStatus === "running" ? "Running" : "Waiting";
    const tag = button(sidebar, "Toggle " + lane + " tasks").closest(".task-lane")!.querySelector(".task-pr.open")!;
    assert.equal(tag.textContent, "#42");
    assert.equal(tag.getAttribute("data-ci"), ciStatus);
    assert.ok(tag.getAttribute("title")?.includes("CI " + ciStatus));
    assert.ok(tag.getAttribute("aria-label")?.includes("CI " + ciStatus));
    assert.equal(sidebar.querySelectorAll(".task-reason-chip, .pending-pill, .row-blocked-tint, .rail-blocked").length, 0);
  }
  await act(async () => { scenario.updateWorktree({ deliveryBranches: [{ ...pr, state: "merged", ciStatus: "failed" }] }); });
  assert.equal(sidebar.querySelector(".task-pr.merged")?.getAttribute("data-ci"), null);
});

test("an open PR with all Roles done stays in Waiting until delivery without a Draft / Idle lane", async t => {
  const scenario = sessionScenario();
  scenario.start();
  const session = scenario.update({ name: "Review" });
  const rd = { ...pane("pane:rd", "rd", "primary/rd"), role: { roleId: "role:rd", agent: "rd" } };
  scenario.arrange([{ ...rd, state: { kind: "known", activity: { kind: "done" } } }], { kind: "leaf", paneId: rd.id });
  scenario.updateWorktree({ activity: { kind: "done" },
    deliveryBranches: [{ branch: "rd/review", state: "open", prUrl: "https://example.org/pull/42" }] });
  const { view } = await openWorkspace(t, scenario.control, undefined, session.id);
  const sidebar = view.querySelector("aside.sidebar")!;
  const lane = button(sidebar, "Toggle Waiting tasks").closest(".task-lane")!;
  assert.ok(lane.querySelector(".task-lane-header.progress-wait"));
  const expectedIcon = document.createElement("div");
  expectedIcon.innerHTML = renderToStaticMarkup(<Icon name="circle-dashed" size={14} />);
  assert.equal(lane.querySelector(".task-status.progress-idle svg path")?.getAttribute("d"),
    expectedIcon.querySelector("path")!.getAttribute("d"), "Keep the dashed circle for ordinary Waiting");
  assert.deepEqual(taskNames(lane), ["Review"]);
  assert.equal(lane.querySelector(".task-pr.open")?.textContent, "#42");
  assert.equal(sidebar.querySelector(".sidebar-progress-heading strong")?.textContent, "0/1 done · 0%");
  assert.ok(button(sidebar, "Wait 1").querySelector("strong.progress-wait"));
  assert.ok(button(sidebar, "Done 0").querySelector("strong.progress-zero"));
  assert.ok(button(sidebar, "Run 0").querySelector("strong.progress-zero"));
});

test("a delivered task stays Done during Manager activity and runs for Role work or archiving", async t => {
  const scenario = sessionScenario();
  scenario.start();
  const session = scenario.update({ phase: "delivered", name: "Review" });
  const rd = { ...pane("pane:rd", "rd", "primary/rd"), role: { roleId: "role:rd", agent: "rd" } };
  const updatePane = (state: Pane["state"]) => scenario.arrange([{ ...rd, state }], { kind: "leaf", paneId: rd.id });
  updatePane({ kind: "known", activity: { kind: "done" } });
  const { view } = await openWorkspace(t, scenario.control, undefined, session.id);
  const sidebar = view.querySelector("aside.sidebar")!;
  const check = (lane: "Done" | "Running") => {
    const done = lane === "Done" ? 1 : 0;
    assert.deepEqual(taskNames(button(sidebar, `Toggle ${lane} tasks`).closest(".task-lane")!), ["Review"]);
    assert.ok(button(sidebar, "Run " + (1 - done)));
    assert.ok(button(sidebar, "Done " + done));
    assert.equal(sidebar.querySelector(".sidebar-progress-heading strong")?.textContent, `${done}/1 done · ${done * 100}%`);
    assert.ok(!view.querySelector(".catch-up"), "Catch-up bar must not render");
  };
  const switching = { kind: "switching", cause: "manual", from: "cli-profile:a", to: "cli-profile:b" } as const;
  check("Done");
  await act(async () => { scenario.update({ conversationState: { kind: "replying" } }); });
  check("Done");
  await act(async () => {
    scenario.update({ conversationState: { kind: "ready" }, managerState: { kind: "known", activity: { kind: "working" } } });
  });
  check("Done");
  await act(async () => { scenario.update({ managerState: switching }); });
  check("Done");
  await act(async () => { scenario.update({ managerState: { kind: "known", activity: { kind: "idle" } } }); });
  await act(async () => updatePane({ kind: "known", activity: { kind: "working" } }));
  check("Running");
  await press(sidebar, "Run 1");
  await act(async () => updatePane(switching));
  check("Running");
  await act(async () => updatePane({ kind: "known", activity: { kind: "done" } }));
  assert.deepEqual(taskNames(sidebar), []);
  await press(sidebar, "All 1");
  check("Done");
  await act(async () => {
    scenario.updateWorktree({ archiveProgress: { status: "running", step: "cleanup" } });
  });
  check("Running");
});

test("Project and task names navigate without toggling drawers, only task carets and Project menu commands change expansion", async t => {
  const { control, draft, publish } = projects();
  publish({ resource: "session", value: { ...draft, id: "session:plan", name: "Plan", managerTerminal: null, managerState: { kind: "closed" } } });
  const { view } = await openWorkspace(t, control, undefined, draft.id);
  const sidebar = view.querySelector("aside.sidebar")!;
  const project = () => click(sidebar.querySelector<HTMLButtonElement>(".tree-project-row")!);
  const plan = () => click(sidebar.querySelector<HTMLSpanElement>('.tree-task-row .tree-task-name[title="Plan"]')!);
  const menu = async (action: string) => {
    await press(sidebar, "Project actions: Troupe");
    await press(document.querySelector('[role="menu"][aria-label="Tree context menu"]')!, action);
  };
  await project();
  assert.ok(view.querySelector(".project-home"));
  checkDrawer(sidebar, "Review", false);
  checkDrawer(sidebar, "Plan", false);
  await plan();
  assert.equal(view.querySelector(".topbar-task")?.textContent, "Plan");
  checkDrawer(sidebar, "Plan", false);
  await project();
  await press(sidebar, "Toggle Plan team");
  assert.ok(view.querySelector(".project-home"), "The caret must not select the Session");
  checkDrawer(sidebar, "Review", false);
  checkDrawer(sidebar, "Plan", true);
  await plan();
  assert.equal(view.querySelector(".topbar-task")?.textContent, "Plan");
  checkDrawer(sidebar, "Plan", true);
  await project();
  checkDrawer(sidebar, "Plan", true);
  await press(sidebar, "Toggle Plan team");
  checkDrawer(sidebar, "Plan", false);
  await menu("Expand all tasks");
  for (const name of ["Review", "Plan"]) checkDrawer(sidebar, name, true);
  await menu("Collapse all tasks");
  for (const name of ["Review", "Plan"]) checkDrawer(sidebar, name, false);
  assert.ok(view.querySelector(".project-home"));
});

test("lane labels do not collapse tasks and each Project remembers its own caret state", async t => {
  const { control, draft, publish } = projects();
  publish({ resource: "session", value: { ...draft, id: "session:build", name: "Build", conversationState: { kind: "replying" } } });
  const { view } = await openWorkspace(t, control, undefined, draft.id);
  const sidebar = view.querySelector("aside.sidebar")!;
  const caret = () => button(sidebar, "Toggle Waiting tasks");
  assert.ok(caret().matches(".task-lane-header .tree-caret-btn"));
  await click(caret().parentElement!.querySelector("span")!);
  assert.deepEqual(taskNames(sidebar), ["Review", "Build"]);
  await click(caret());
  assert.equal(caret().getAttribute("aria-expanded"), "false");
  assert.deepEqual(taskNames(sidebar), ["Build"]);
  await press(sidebar, "Focus project: Docs");
  assert.equal(caret().getAttribute("aria-expanded"), "true");
  assert.deepEqual(taskNames(sidebar), ["Release guide"]);
  await press(sidebar, "Focus project: Troupe");
  assert.deepEqual(taskNames(sidebar), ["Build"]);
  await click(caret());
  assert.deepEqual(taskNames(sidebar), ["Review", "Build"]);
});

for (const operation of ["close", "delete"]) {
  test(`rail focus falls back to an open Project then All on ${operation}`, async t => {
    const scenario = sessionScenario();
    const { control, projectId } = scenario;
    const docs: Project = { id: "project:docs", hostingAccess: "ready",
      config: { name: "Docs", primaryMachineId: "machine:primary", repositories: [] } };
    control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "project", value: docs } } });
    const { view, client } = await openWorkspace(t, control);
    const sidebar = view.querySelector("aside.sidebar")!;
    const troupe = client.store.getState().snapshot.projects.find(item => item.id === projectId)!;
    await press(sidebar, "Wait 0");
    await press(sidebar, "Focus project: Docs");
    checkFocus(sidebar, "Docs", 0);
    for (const project of [docs, troupe]) {
      await press(sidebar, "Run 0");
      await act(async () => {
        control.emit({ kind: "domainChanged", change: operation === "close"
          ? { operation: "upsert", entity: { resource: "project", value: { ...project, closed: true } } }
          : { operation: "delete", key: { resource: "project", id: project.id } } });
      });
      checkFocus(sidebar, project === docs ? "Troupe" : null, 0);
      assert.ok(view.querySelector(project === docs ? ".project-home" : ".empty-workspace"));
    }
    assert.equal(sidebar.querySelector(".overview-heading")?.textContent, "All Projects");
    assert.equal(sidebar.querySelectorAll(".rail-projects button").length, 0);
  });
}

for (const source of ["command palette Pane", "command palette Role", "waiting shortcut"]) {
  const grid = source === "command palette Role";
  test(`${source} reveals the ${grid ? "Role grid" : "exact blocked instance"} across Projects through both filters`, async t => {
    const task = projects();
    task.start();
    const panes: Pane[] = ["builder", "reviewer"].map(agent => ({
      ...pane("pane:" + agent, agent, "primary/" + agent), role: { roleId: "role:rd", agent },
      state: { kind: "known", activity: { kind: "blocked", reason: "question", message: "Resume " + agent + "?", actions: ["openTerminal"] } },
    }));
    task.arrange(panes, { kind: "split", direction: "horizontal", ratio: 0.5,
      first: { kind: "leaf", paneId: panes[0].id }, second: { kind: "leaf", paneId: panes[1].id } });
    const storage = controlStorage(window.localStorage, source);
    const { view } = await openWorkspace(t, task.control, undefined, task.guide.id, {
      storage,
      windowChrome: { platform: "darwin", isFullScreen: async () => false, onFullScreenChange: () => () => {} },
    });
    const sidebar = view.querySelector("aside.sidebar")!;
    const filter = sidebar.querySelector<HTMLInputElement>(".tree-filter input")!;
    const scroll = t.mock.method(window.HTMLElement.prototype, "scrollIntoView", () => {});
    if (source === "waiting shortcut") {
      await press(sidebar, "2 waiting");
      assert.equal(view.querySelector("section.right-split")?.getAttribute("aria-label"), "Pane builder");
      await press(sidebar, "Toggle Review team");
      await press(sidebar, "Focus project: Docs");
    }
    await press(sidebar, "Done 0");
    await fill(filter, "guide");
    assert.ok(sidebar.querySelector(".tree-filter-empty"));
    if (source !== "waiting shortcut") {
      await act(async () => { document.dispatchEvent(new window.KeyboardEvent("keydown", { key: "k", metaKey: true, bubbles: true })); });
      const title = grid ? "RD frontend" : "reviewer";
      await click(view.querySelector<HTMLElement>(`[aria-label="Roles & Panes"] .palette-option-name[title="${title}"]`)!);
    } else {
      await press(sidebar, "2 waiting");
    }
    checkFocus(sidebar, "Troupe", 1);
    assert.deepEqual(JSON.parse(storage.getItem(recentKey) ?? "{}")[task.projectId], [task.draft.id]);
    assert.equal(filter.value, "");
    checkDrawer(sidebar, "Review", true);
    const current = sidebar.querySelector(grid ? '.role-grid-button[aria-current="true"]' : '.instance-pill[aria-current="true"]');
    assert.match(current?.getAttribute("aria-label") ?? "", grid ? /^Open RD frontend terminals grid$/ : /^reviewer \(Blocked/);
    assert.equal(view.querySelector("section.right-split")?.getAttribute("aria-label"), grid ? "RD frontend Terminals Grid" : "Pane reviewer");
    assert.ok(sidebar.querySelector('.role-summary-pill[aria-current="true"]'));
    assert.ok(scroll.mock.calls.some(call => call.this === current), "Scroll the selected Role or Pane into view");
  });
}

function progressTasks() {
  const { control, draft, publish } = projects();
  const statuses: Record<string, Partial<Session>> = {
    Wait: { managerState: { kind: "known", activity: { kind: "blocked", reason: "permission", message: "Allow?", actions: [] } } },
    Run: { conversationState: { kind: "replying" } },
    Done: { phase: "delivered" },
  };
  for (const [label, state] of Object.entries(statuses)) {
    for (const prefix of ["API", "Web"]) {
      publish({ resource: "session", value: { ...draft, ...state, id: "session:" + prefix + label, name: prefix + " " + label } });
    }
  }
  return { control, draft, statuses };
}

test("the ring and progress bar include ordinary and blocked tasks in one proportional Wait segment", async t => {
  const { control, draft } = progressTasks();
  const { view } = await openWorkspace(t, control, undefined, draft.id);
  const tile = button(view, "Focus project: Troupe");
  assert.deepEqual([...tile.querySelectorAll("circle[stroke-dasharray]")].map(arc =>
    [arc.getAttribute("class"), arc.getAttribute("stroke-dasharray"), arc.getAttribute("stroke-dashoffset")]), [
    ["progress-done", "2 7", "0"], ["progress-working", "2 7", "-2"], ["progress-wait", "3 7", "-4"],
  ]);
  assert.equal(tile.querySelector(".rail-blocked")?.textContent, "2");
  const bar = view.querySelector(".sidebar-progress-bar")!;
  assert.equal(bar.getAttribute("aria-label"), "3 waiting, 2 running, 2 done");
  assert.deepEqual([...bar.querySelectorAll("span")].map(segment => [segment.className, segment.style.flexGrow]), [
    ["progress-wait", "3"], ["progress-working", "2"], ["progress-done", "2"],
  ]);
});

test("Wait, Run and Done intersect a keyword and toggle back to All without losing the keyword", async t => {
  const { control, draft } = progressTasks();
  const { view } = await openWorkspace(t, control, undefined, draft.id);
  const sidebar = view.querySelector("aside.sidebar")!;
  const input = sidebar.querySelector<HTMLInputElement>(".tree-filter input")!;
  await fill(input, "api");
  for (const [label, count] of [["Wait", 3], ["Run", 2], ["Done", 2]] as const) {
    const tile = button(sidebar, `${label} ${count}`);
    await click(tile);
    assert.equal(tile.getAttribute("aria-pressed"), "true");
    assert.deepEqual(taskNames(sidebar), ["API " + label]);
    await click(tile);
    assert.equal(input.value, "api");
    assert.equal(button(sidebar, "All 7").getAttribute("aria-pressed"), "true");
    assert.deepEqual(taskNames(sidebar), ["API Wait", "API Run", "API Done"]);
  }
  await press(sidebar, "Run 2");
  await press(sidebar, "All 7");
  assert.deepEqual(taskNames(sidebar), ["API Wait", "API Run", "API Done"]);
});

test("grouping survives blocked storage reads and quota errors on both writes", async t => {
  const { control, draft } = projects();
  const attempts: string[] = [];
  const windowStorage = {
    getItem(key: string) {
      if (key !== "troupe.sidebar.taskGrouping") return null;
      attempts.push("read");
      throw new DOMException("Storage denied", "SecurityError");
    },
    setItem(key: string, value: string) {
      if (key !== "troupe.sidebar.taskGrouping") return;
      attempts.push(value);
      throw new DOMException("Storage full", "QuotaExceededError");
    },
  };
  const { view } = await openWorkspace(t, control, undefined, draft.id, { windowStorage });
  const sidebar = view.querySelector("aside.sidebar")!;
  assert.equal(button(sidebar, "Grouped").getAttribute("aria-pressed"), "true");
  await press(sidebar, "Flat");
  assert.equal(button(sidebar, "Flat").getAttribute("aria-pressed"), "true");
  assert.equal(sidebar.querySelector(".task-lane"), null);
  assert.deepEqual(taskNames(sidebar), ["Review"]);
  await press(sidebar, "Grouped");
  assert.ok(sidebar.querySelector(".task-lane"));
  assert.deepEqual(attempts, ["read", "flat", "grouped"]);
});

test("Hosting warnings track the focused Project and Check revalidates only that Project", async t => {
  const { control, docs, publish, guide } = projects();
  control.handle("project.checkHosting", () => {
    publish({ resource: "project", value: docs });
    return docs;
  });
  const { view } = await openWorkspace(t, control, undefined, guide.id);
  const sidebar = view.querySelector("aside.sidebar")!;
  assert.equal(sidebar.querySelector(".tree-hosting-row"), null);
  for (const [hostingAccess, label] of [["loginRequired", "gh / glab not signed in"], ["failed", "Cannot list PRs"]] as const) {
    await act(async () => publish({ resource: "project", value: { ...docs, hostingAccess } }));
    const row = sidebar.querySelector(".tree-hosting-row");
    assert.ok(row, `Show a Hosting warning for ${hostingAccess}`);
    assert.equal(row.querySelector("span")?.textContent, "Hosting · " + label);
    assert.equal(button(row, "Check hosting access for Docs").textContent, "Check");
  }
  await press(sidebar, "Check hosting access for Docs");
  assert.deepEqual(control.requests.filter(r => r.method === "project.checkHosting").map(r => r.params.input), [{ id: docs.id }]);
  assert.equal(sidebar.querySelector(".tree-hosting-row"), null);
});

test("collapsed tasks retain paused archive, recovery and starting Manager indicators", async t => {
  const task = offlineScenario();
  task.update({ phase: "delivered" });
  task.updateWorktree({ archiveProgress: { status: "blocked", step: "preflight", waitingMachineId: task.source.id, reason: "Offline" } });
  task.publish({ resource: "session", value: { ...task.update({}), ...startingManager,
    id: "session:new", name: "Next task", teamId: "team:other", phase: "draft", worktreeId: null } });
  const { view } = await openWorkspace(t, task.control);
  const sidebar = view.querySelector("aside.sidebar")!;
  for (const name of ["Code review", "Next task"]) checkDrawer(sidebar, name, false);
  const paused = button(sidebar, /Code review/);
  assert.ok(paused.querySelector('[title="Archive paused"]'));
  assert.ok(paused.querySelector('[title="Machine recovery available"]'));
  const starting = button(sidebar, /Next task/);
  assert.ok(starting.querySelector('[role=status][title="Starting Manager..."][aria-label="Starting Manager..."]'));
  assert.equal(starting.querySelector('[title="Machine recovery available"]'), null);
});

test("matching tasks in another open Project link to All without changing the active Session or search text", async t => {
  const { control, draft, guide, publish } = projects();
  publish({ resource: "session", value: { ...guide, id: "session:notes", name: "Release notes" } });
  const { view } = await openWorkspace(t, control, undefined, draft.id);
  const sidebar = view.querySelector("aside.sidebar")!;
  const input = sidebar.querySelector<HTMLInputElement>(".tree-filter input")!;
  await fill(input, "Release");
  await press(sidebar, "Matches in other projects (1) · Show in All");
  checkFocus(sidebar, null, 3);
  assert.equal(input.value, "Release");
  assert.deepEqual([...sidebar.querySelectorAll(".overview-project .tree-project-name")].map(node => node.textContent), ["Docs"]);
  assert.equal(view.querySelector(".topbar-task")?.textContent, "Review");
});

function railStyles(t: TestContext) {
  const styles = document.head.appendChild(document.createElement("style"));
  t.after(() => styles.remove());
  styles.textContent = readFileSync(resolve(__dirname, "../../src/workspace-sidebar-rail.css"), "utf8");
  return [...styles.sheet!.cssRules];
}

const chevrons = { right: "m9 6 6 6-6 6", down: "M6 9l6 6 6-6", up: "M6 15l6-6 6 6" };

test("chevron-left mirrors the 12×6 open chevron-right", () => {
  const container = document.createElement("div");
  container.innerHTML = renderToStaticMarkup(<Icon name="chevron-left" />);
  assert.equal(container.querySelector("svg path")?.getAttribute("d"), "m15 6-6 6 6 6",
    "Keep chevron-left symmetric with chevron-right");
});

for (const [name, selector, initial, toggled] of [
  ["lane", ".task-lane-header .tree-caret-btn", "down", "right"],
  ["task", ".tree-task-header .tree-caret-btn", "right", "down"],
  ["On call", ".tree-team-block .bench-toggle", "down", "up"],
  ["closed Project", ".closed-project-row", "right", "down"],
] as const) {
  test(`${name} uses an open chevron in both states`, async t => {
    const task = projects();
    task.start();
    if (name === "closed Project") {
      task.publish({ resource: "session", value: { ...task.guide, phase: "archived" } });
      task.publish({ resource: "project", value: { ...task.docs, closed: true } });
    }
    const { view } = await openWorkspace(t, task.control, undefined, task.draft.id);
    const sidebar = view.querySelector("aside.sidebar")!;
    if (name === "On call") await press(sidebar, "Toggle Review team");
    if (name === "closed Project") {
      await press(sidebar, "All projects overview");
      await click(sidebar.querySelector<HTMLElement>(".closed-projects > summary")!);
    }
    function check(direction: keyof typeof chevrons) {
      const toggle = sidebar.querySelector<HTMLButtonElement>(selector);
      assert.ok(toggle, `Missing ${name} toggle`);
      if (name === "On call") assert.match(toggle.textContent!, /^On call/);
      assert.equal(toggle.getAttribute("aria-expanded"), String(direction === (name === "On call" ? "up" : "down")));
      const icon = toggle.querySelector(":scope > svg.troupe-icon");
      const path = icon?.querySelector("path")?.getAttribute("d");
      const message = `Use chevron-${direction} for ${name}, avoid closed caret-* triangles`;
      assert.ok(path, message);
      assert.doesNotMatch(path, /z/i, message);
      assert.equal(path, chevrons[direction], message);
      assert.equal(icon?.getAttribute("stroke-width"), "1.5");
      return toggle;
    }
    await click(check(initial));
    check(toggled);
  });
}

test("sidebar summaries show a single icon and suppress native disclosure markers", async t => {
  const { control, docs, draft, guide, publish } = projects();
  publish({ resource: "session", value: { ...draft, phase: "archived" } });
  publish({ resource: "session", value: { ...guide, phase: "archived" } });
  publish({ resource: "project", value: { ...docs, closed: true } });
  control.emit({ kind: "unrecognizedTerminalsChanged", terminals: [{
    terminal: { machineId: "machine:primary", hcTerminalId: "primary/t1" }, label: "orphan", createdMs: 1,
  }] });
  const { view } = await openWorkspace(t, control);
  await press(view, "All projects overview");
  const rules = railStyles(t);
  const marker = "::-webkit-details-marker";
  const expected = document.createElement("div");
  for (const [section, label, name] of [
    ["archived-sessions", "Archived (1)", "archive"],
    ["closed-projects", "Closed Projects (1)", "folder"],
    ["tree-unrecognized", "Unrecognized terminals · 1", "warning"],
  ] as const) {
    const summary = view.querySelector(`.project-focus-pane .${section} > summary`);
    assert.ok(summary, label);
    assert.equal(summary.textContent, label);
    expected.innerHTML = renderToStaticMarkup(<Icon name={name} size={14} />);
    const icons = summary.querySelectorAll(':scope > svg.troupe-icon[width="14"][aria-hidden="true"] path');
    assert.equal(icons.length, 1, `Render one decorative icon for ${label}`);
    assert.equal(icons[0].getAttribute("d"), expected.querySelector("path")!.getAttribute("d"), `Use ${name} for ${label}`);
    assert.equal(window.getComputedStyle(summary).listStyle, "none", `Hide the native marker for ${label} with list-style: none`);
    const hidden = rules.some(rule => rule instanceof window.CSSStyleRule &&
      rule.selectorText.endsWith(marker) && rule.style.display === "none" && summary.matches(rule.selectorText.slice(0, -marker.length)));
    assert.ok(hidden, `Hide the WebKit details marker for ${label} with display: none`);
  }
});

test("lane chevrons inherit their status heading color in all three lanes", async t => {
  const { control, draft } = progressTasks();
  const { view } = await openWorkspace(t, control, undefined, draft.id);
  const rules = railStyles(t);
  assert.deepEqual([...view.querySelectorAll(".task-lane-header > span:first-of-type")].map(el => el.textContent),
    ["Waiting", "Running", "Done"]);
  for (const [label, status] of [["Waiting", "wait"], ["Running", "working"], ["Done", "done"]]) {
    const toggle = button(view, `Toggle ${label} tasks`);
    assert.ok(toggle.matches(`.task-lane-header.progress-${status} > .tree-caret-btn`), `Keep the ${label} toggle inside its status heading`);
    assert.ok(rules.some(rule => rule instanceof window.CSSStyleRule && rule.style.color === "inherit" &&
      toggle.matches(rule.selectorText)), `Inherit the ${label} heading color on the lane toggle`);
    assert.equal(toggle.querySelector("svg.troupe-icon")?.getAttribute("stroke"), "currentColor", `Use currentColor for the ${label} chevron`);
  }
  await press(view, "Focus project: Docs");
  assert.ok(button(view, "Toggle Waiting tasks").matches(".task-lane-header.progress-wait > .tree-caret-btn"));
});

test("ordinary waiting uses the same Wait count across Projects without Draft tags, rail badges or Needs input", async t => {
  const { control, draft, publish } = projects();
  publish({ resource: "session", value: { ...draft, id: "session:plan", name: "Plan scope" } });
  publish({ resource: "session", value: { ...draft, id: "session:run", name: "Build", conversationState: { kind: "replying" } } });
  publish({ resource: "session", value: { ...draft, id: "session:done", name: "Ship", phase: "delivered" } });
  const { view } = await openWorkspace(t, control, undefined, draft.id);
  const sidebar = view.querySelector("aside.sidebar")!;
  const waitTile = button(sidebar, "Wait 2");
  assert.equal(waitTile.querySelector("strong.progress-wait")?.childElementCount, 0);
  assert.equal(waitTile.title, "Wait: 2");
  const bar = sidebar.querySelector(".sidebar-progress-bar")!;
  assert.equal(bar.querySelectorAll(".progress-blocked, .progress-idle").length, 0);
  assert.ok(bar.querySelector(".progress-wait"));
  assert.equal(bar.getAttribute("aria-label"), "2 waiting, 1 running, 1 done");
  assert.deepEqual([...sidebar.querySelectorAll(".task-lane-header > span:first-of-type")].map(el => el.textContent),
    ["Waiting", "Running", "Done"]);
  const waitingHeader = button(sidebar, "Toggle Waiting tasks").closest(".task-lane-header")!;
  assert.ok(waitingHeader.classList.contains("progress-wait"));
  assert.equal(sidebar.querySelector(".row-blocked-tint"), null);
  assert.equal(sidebar.querySelector(".task-reason-chip"), null);
  assert.equal([...sidebar.querySelectorAll(".task-indicators span")].some(el => el.textContent === "Draft"), false);
  assert.equal(sidebar.querySelector(".rail-blocked"), null);
  assert.equal(sidebar.querySelector(".pending-pill"), null);
  await press(sidebar, "All projects overview");
  assert.equal(sidebar.querySelector(".overview-blocked"), null);
  assert.deepEqual([...sidebar.querySelectorAll(".overview-counts .progress-wait")].map(el => el.textContent),
    ["2 wait", "1 wait"]);
});

test("mixed waiting state pins blocked tasks with tint and reason chips, keeps Flat order, and limits badges to blocked", async t => {
  const scenario = projects();
  const { control, draft, publish } = scenario;
  publish({ resource: "session", value: { ...draft, id: "session:idle-second", name: "Idle second" } });
  publish({ resource: "session", value: {
    ...draft, id: "session:perm", name: "Permission task",
    managerState: { kind: "known", activity: { kind: "blocked", reason: "permission", message: "Approve?", actions: [] } },
  } });
  publish({ resource: "session", value: {
    ...draft, id: "session:err", name: "Error task", worktreeId: "wt:err", phase: "executing",
  } });
  publish({ resource: "worktree", value: {
    ...scenario.updateWorktree({}), id: "wt:err", sessionId: "session:err",
    activity: { kind: "idle" }, archiveProgress: { status: "notStarted" },
  } });
  publish({ resource: "pane", value: {
    ...pane("pane:err", "rd-err", "primary/err"), sessionId: "session:err", worktreeId: "wt:err",
    role: { roleId: "role:rd", agent: "rd-err" },
    state: { kind: "known", activity: { kind: "blocked", reason: "error", message: "Exit 1", actions: [] } },
  } });
  publish({ resource: "session", value: { ...draft, id: "session:run", name: "Run task", conversationState: { kind: "replying" } } });
  publish({ resource: "project", value: { id: "project:ship", hostingAccess: "ready",
    config: { name: "Ship", primaryMachineId: "machine:primary", repositories: [] } } });
  publish({ resource: "manager", value: { id: "manager:ship", projectId: "project:ship",
    config: { name: "Release", scope: "", handbook: "", defaultTeamId: "", cliOrder: ["cli-profile:dev"] } } });
  publish({ resource: "session", value: { ...draft, id: "session:shipped", managerId: "manager:ship", name: "Shipped task",
    teamId: "", phase: "delivered", managerTerminal: null, managerState: { kind: "closed" }, conversationState: { kind: "stopped" } } });
  const { view } = await openWorkspace(t, control, undefined, draft.id);
  const sidebar = view.querySelector("aside.sidebar")!;

  const waitTile = button(sidebar, "Wait 4");
  assert.equal(waitTile.querySelector("strong.progress-wait")?.childElementCount, 0);
  assert.equal(waitTile.title, "Wait: 4");
  const waitingLane = button(sidebar, "Toggle Waiting tasks").closest(".task-lane")!;
  assert.deepEqual([...waitingLane.querySelectorAll(".task-lane-header.progress-wait > span")].map(el => el.textContent),
    ["Waiting", "4"], "Only show the total Waiting count");
  assert.deepEqual(taskNames(waitingLane), ["Permission task", "Error task", "Review", "Idle second"]);

  const permRow = button(waitingLane, /Permission task/).closest(".sidebar-task")!;
  assert.ok(permRow.classList.contains("row-blocked-tint"));
  assert.equal(permRow.querySelector(".task-reason-chip")?.textContent, "Permission");
  assert.equal(permRow.querySelector(".task-reason-chip.is-error"), null);

  const errRow = button(waitingLane, /Error task/).closest(".sidebar-task")!;
  assert.ok(errRow.classList.contains("row-blocked-tint"));
  assert.equal(errRow.querySelector(".task-reason-chip.is-error")?.textContent, "Error");
  assert.equal(errRow.querySelector(".mini-role-dots"), null, "Replace mini-role-dots with reason chip on blocked rows");

  const idleRow = button(waitingLane, /Review/).closest(".sidebar-task")!;
  assert.equal(idleRow.classList.contains("row-blocked-tint"), false);
  assert.equal(idleRow.querySelector(".task-reason-chip"), null);
  assert.equal([...idleRow.querySelectorAll(".task-indicators span")].some(el => el.textContent === "Draft"), false);

  assert.equal(button(sidebar, "Focus project: Troupe").querySelector(".rail-blocked")?.textContent, "2");
  assert.equal(button(sidebar, "Focus project: Docs").querySelector(".rail-blocked"), null);
  assert.equal(button(sidebar, "All projects overview").querySelector(".rail-blocked")?.textContent, "2");
  assert.equal(sidebar.querySelector(".pending-pill")?.textContent, "2 waiting");

  await click(waitTile);
  assert.deepEqual(taskNames(sidebar), ["Permission task", "Error task", "Review", "Idle second"]);
  await click(waitTile);

  await press(sidebar, "Flat");
  assert.deepEqual(taskNames(sidebar), ["Review", "Idle second", "Permission task", "Error task", "Run task"]);
  await press(sidebar, "Grouped");

  await press(sidebar, "All projects overview");
  assert.deepEqual([...sidebar.querySelectorAll(".overview-blocked .tree-task-name")].map(el => el.textContent),
    ["Permission task", "Error task"]);
  const list = sidebar.querySelector(".session-sidebar")!;
  const troupeCard = button(list, /^Troupe/).closest(".overview-project")!;
  const docsCard = button(list, /^Docs/).closest(".overview-project")!;
  const shipCard = button(list, /^Ship/).closest(".overview-project")!;
  assert.equal(troupeCard.querySelector(".overview-counts .progress-wait")?.textContent, "4 wait");
  assert.equal(troupeCard.querySelector(".overview-counts .progress-wait")?.childElementCount, 0);
  assert.equal(docsCard.querySelector(".overview-counts .progress-wait")?.textContent, "1 wait");
  assert.deepEqual([...docsCard.querySelectorAll(".overview-counts .progress-zero")].map(el => el.textContent),
    ["0 run", "0 done"]);
  assert.equal(shipCard.querySelector(".overview-counts .progress-zero")?.textContent, "0 wait");
  assert.equal(shipCard.querySelector(".overview-counts .progress-done")?.textContent, "1 done");
  assert.deepEqual([...list.querySelectorAll(".overview-project .tree-project-name")].map(el => el.textContent),
    ["Troupe", "Docs", "Ship"]);
  const overviewWaitTile = button(sidebar, "Wait 5");
  await click(overviewWaitTile);
  assert.equal(overviewWaitTile.getAttribute("aria-pressed"), "true");
  assert.equal(overviewWaitTile.querySelector("strong.progress-wait")?.childElementCount, 0);
  assert.deepEqual([...list.querySelectorAll(".overview-project .tree-project-name")].map(el => el.textContent),
    ["Troupe", "Docs"]);
  assert.deepEqual([...sidebar.querySelectorAll(".overview-blocked .tree-task-name")].map(el => el.textContent),
    ["Permission task", "Error task"]);
});

test("an all-blocked Waiting lane uses the same heading and keeps the row reason", async t => {
  const { control, draft } = projects();
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: {
    resource: "session",
    value: { ...draft, managerState: { kind: "known", activity: { kind: "blocked", reason: "auth", message: "Sign in", actions: [] } } },
  } } });
  const { view } = await openWorkspace(t, control, undefined, draft.id);
  const sidebar = view.querySelector("aside.sidebar")!;
  assert.equal(button(sidebar, "Wait 1").querySelector("strong.progress-wait")?.childElementCount, 0);
  const waitingHeader = button(sidebar, "Toggle Waiting tasks").closest(".task-lane-header")!;
  assert.ok(waitingHeader.classList.contains("progress-wait"));
  assert.deepEqual([...waitingHeader.querySelectorAll("span")].map(el => el.textContent), ["Waiting", "1"]);
  assert.equal(sidebar.querySelector(".task-reason-chip")?.textContent, "Sign in");
});

test("revealing an idle task clears conflicting filters and expands a collapsed Waiting lane", async t => {
  const { control, guide } = projects();
  const { view } = await openWorkspace(t, control, undefined, guide.id, {
    windowChrome: { platform: "darwin", isFullScreen: async () => false, onFullScreenChange: () => () => {} },
  });
  const sidebar = view.querySelector("aside.sidebar")!;
  await press(sidebar, "Focus project: Troupe");
  await press(sidebar, "Toggle Waiting tasks");
  assert.deepEqual(taskNames(sidebar), []);
  await press(sidebar, "Done 0");
  await fill(sidebar.querySelector<HTMLInputElement>(".tree-filter input")!, "missing");
  await act(async () => {
    document.dispatchEvent(new window.KeyboardEvent("keydown", { key: "k", metaKey: true, bubbles: true }));
  });
  await click(view.querySelector<HTMLElement>('[aria-label="Sessions / Tasks"] .palette-option-name[title="Review"]')!);
  assert.equal(button(sidebar, "All 1").getAttribute("aria-pressed"), "true");
  assert.equal(sidebar.querySelector<HTMLInputElement>(".tree-filter input")?.value, "");
  assert.equal(button(sidebar, "Toggle Waiting tasks").getAttribute("aria-expanded"), "true");
  assert.deepEqual(taskNames(sidebar), ["Review"]);
});

test("each task keeps its progress status on the drawer across grouping and expansion", async t => {
  const { control, draft } = progressTasks();
  const { view } = await openWorkspace(t, control, undefined, draft.id, { windowStorage: { getItem: () => null, setItem() {} } });
  const sidebar = view.querySelector("aside.sidebar")!;
  const tasks = { "API Wait": "blocked", "API Run": "working", "API Done": "done", Review: "idle" };
  for (const [name, status] of Object.entries(tasks)) {
    const toggle = button(sidebar, `Toggle ${name} team`);
    assert.equal(toggle.closest(".sidebar-task")?.getAttribute("data-status"), status, name);
    await click(toggle);
  }
  await press(sidebar, "Flat");
  for (const [name, status] of Object.entries(tasks)) {
    const task = button(sidebar, `Toggle ${name} team`).closest(".sidebar-task.expanded");
    assert.equal(task?.getAttribute("data-status"), status, name);
    assert.ok(task?.querySelector(`.task-status.progress-${status}`), "Match the rail to the task icon");
  }
});

test("Grouped and expanded Flat tasks reserve space for a borderless status rail", async t => {
  const { control, draft } = projects();
  const { view } = await openWorkspace(t, control, undefined, draft.id);
  const rules = railStyles(t);
  const task = view.querySelector(".task-lane > .sidebar-task");
  assert.ok(task, "Nest grouped tasks under the lane heading");
  assert.equal(window.getComputedStyle(task).paddingLeft, "8px", "Indent grouped tasks by 8px");
  const narrow = rules.some(rule => rule instanceof window.CSSContainerRule &&
    rule.conditionText === "sidebar-workspace (width < 260px)" && [...rule.cssRules].some(child =>
      child instanceof window.CSSStyleRule && child.style.paddingLeft === "4px" &&
      child.selectorText.includes(".task-lane") && task.matches(child.selectorText)));
  assert.ok(narrow, "Below 260px sidebar width, indent grouped tasks by 4px");
  await press(view, "Flat");
  assert.equal(view.querySelector(".task-lane"), null);
  const flat = view.querySelector(".session-sidebar > .sidebar-task");
  assert.ok(flat, "Keep the task visible outside lanes in Flat mode");
  assert.equal(window.getComputedStyle(flat).paddingLeft || "0px", "0px", "Remove lane indentation in Flat mode");
  await press(view, "Toggle Review team");
  const expanded = window.getComputedStyle(flat);
  assert.equal(expanded.paddingLeft, "8px", "Leave room for the rail when a Flat task expands");
  assert.equal(expanded.backgroundColor || "transparent", "transparent");
  assert.equal(expanded.boxShadow || "none", "none");
  assert.ok(rules.some(rule => rule instanceof window.CSSStyleRule && rule.selectorText === ".sidebar-task.expanded::before"
    && rule.style.width === "2px" && rule.style.position === "absolute"), "Draw a 2px rail outside the task row");
  await press(view, "Toggle Review team");
  assert.equal(window.getComputedStyle(flat).paddingLeft || "0px", "0px");
  await press(view, "Grouped");
});

test("the Project rail shows a full Wait ring for a draft and only a faint track after archiving it", async t => {
  const { control, draft, guide, publish } = projects();
  const { view } = await openWorkspace(t, control, undefined, draft.id);
  const docs = button(view, "Focus project: Docs");
  const ring = docs.querySelector(".rail-progress")!;
  const arc = ring.querySelector("circle.progress-wait");
  assert.ok(arc, "Show ordinary Waiting even when no task needs input");
  assert.equal(arc.getAttribute("stroke-dasharray"), "1 1");
  assert.equal(arc.getAttribute("pathLength"), "1");
  assert.equal(docs.title, "Docs · 0/1 done · 1 wait");
  assert.equal(docs.querySelectorAll(".rail-blocked").length, 0);

  await act(async () => publish({ resource: "session", value: { ...guide, phase: "archived" } }));
  const empty = docs.querySelector(".rail-progress")!;
  assert.equal(empty.childElementCount, 1);
  assert.equal(empty.firstElementChild?.getAttribute("stroke"), "var(--border)");
  assert.equal(empty.getAttribute("stroke-width"), "1.5");
});

test("the rail separates the 16px All icon from open Projects and scrolls New project directly after them", async t => {
  const { control, docs, draft, publish } = projects();
  publish({ resource: "project", value: { ...docs, id: "project:old", closed: true, config: { ...docs.config, name: "Old" } } });
  const { view } = await openWorkspace(t, control, undefined, draft.id);
  const rail = view.querySelector(".project-rail")!;
  const all = button(rail, "All projects overview");
  assert.ok(all.querySelector(':scope > svg.troupe-icon[width="16"][height="16"]'), "Use a 16px All icon");
  const separator = all.nextElementSibling;
  assert.ok(separator && separator.matches(".rail-sep"), "Separate All from the scrolling Project list");
  const rows = rail.querySelector(".rail-scroll > .rail-projects");
  assert.ok(rows, "Place the open Projects inside the rail scroll area");
  assert.ok(separator.nextElementSibling === rows.parentElement, "Start the scroll area after the separator");
  assert.deepEqual([...rows.querySelectorAll("button")].map(item => item.getAttribute("aria-label")),
    ["Focus project: Troupe", "Focus project: Docs"], "Keep only open Projects in the rail list");
  assert.ok(rows.nextElementSibling === button(rail, "New project"), "Scroll New project immediately after the open Projects");
});

test("the rail owns Settings and keyboard shortcuts while Setup guide stays in the panel and Settings keeps its footer", async t => {
  const { control, draft } = projects();
  const { view } = await openWorkspace(t, control, undefined, draft.id);
  const sidebar = view.querySelector('aside[aria-label="App sidebar"]')!;
  const footer = sidebar.querySelector(".project-rail > .sidebar-app-foot");
  assert.ok(footer, "Put the app footer inside the Project rail");
  assert.equal(sidebar.querySelectorAll(".sidebar-app-foot").length, 1);
  const settings = button(footer, "Settings");
  assert.equal(settings.getAttribute("aria-label"), "Settings");
  assert.equal(settings.title, "Settings");
  assert.equal(settings.textContent, "Settings");
  const keyboard = button(footer, "Keyboard shortcuts");
  assert.equal(keyboard.title, "Keyboard shortcuts");
  assert.equal(keyboard.getAttribute("aria-haspopup"), "dialog");
  const guide = sidebar.querySelector(".project-focus-pane > nav.session-sidebar + .checklist-entry .checklist-entry-btn");
  assert.match(guide?.textContent ?? "", /Setup guide/, "Place Setup guide after the task list in the focus panel");
  await click(settings);
  const navigation = view.querySelector('aside[aria-label="Settings navigation"]');
  assert.ok(navigation, "Open Settings from the rail");
  assert.equal(navigation.querySelector(".project-rail, .sidebar-app-foot"), null);
  const infraGroup = [...navigation.querySelectorAll(".settings-nav-group")]
    .find(group => group.querySelector(".settings-nav-heading")?.textContent === "Infrastructure");
  assert.deepEqual(
    [...(infraGroup?.querySelectorAll(".settings-nav-item .settings-nav-label") ?? [])].map(el => el.textContent),
    ["Control Plane", "Machines & Models"],
  );
  const settingsFoot = navigation.querySelector(".sidebar-foot");
  assert.equal(settingsFoot?.querySelectorAll("button").length, 1);
  assert.ok(settingsFoot?.querySelector(".settings-foot-row"));
  assert.doesNotMatch(settingsFoot?.textContent ?? "", /Setup guide/);
  await press(navigation, "Back to app");
  assert.ok(view.querySelector(".project-rail > .sidebar-app-foot"), "Restore the rail footer on return to the app");
});
