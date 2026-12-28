import "./dom";
import assert from "node:assert/strict";
import test from "node:test";
import { act } from "react";
import type { Entity } from "../src/generated/contract";
import { SIDEBAR_GROUPING_KEY } from "../src/sidebar-progress";
import { sessionScenario } from "./session-scenario";
import { pane } from "./terminal-scenario";
import { button, openWorkspace, press } from "./workspace-dom";

async function filterText(sidebar: Element, value: string) {
  const input = sidebar.querySelector<HTMLInputElement>('input[aria-label="Filter projects and tasks"]');
  assert.ok(input);
  await act(async () => {
    Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value")!.set!.call(input, value);
    input.dispatchEvent(new window.Event("input", { bubbles: true }));
  });
}

function names(sidebar: Element, selector: string) {
  return [...sidebar.querySelectorAll(selector)].map(node => node.textContent);
}

function projectsWithBlockedPane() {
  const scenario = sessionScenario();
  const draft = scenario.update({ name: "Review deployment" });
  scenario.start();
  const reviewer = pane("pane:review", "Reviewer", null);
  scenario.arrange([{ ...reviewer, role: { roleId: "role:rd", agent: "reviewer" }, state: {
    kind: "known", activity: { kind: "blocked", reason: "question", message: "Deploy now?", actions: ["openTerminal"] },
  } }], { kind: "leaf", paneId: reviewer.id });
  const { control } = scenario;
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "project", value: {
    id: "project:docs", hostingAccess: "unsupported", config: { name: "Docs", primaryMachineId: "machine:primary", repositories: [] },
  } } } });
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "manager", value: {
    id: "manager:docs", projectId: "project:docs",
    config: { name: "Editor", defaultTeamId: "", cliOrder: ["cli-profile:dev"], scope: "", handbook: "" },
  } } } });
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "session", value: {
    ...draft, id: "session:guide", name: "Write guide", managerId: "manager:docs", teamId: "", managerTerminal: null,
  } } } });
  return control;
}

test("All shows only blocked tasks in Needs input and opens their Project and Session", async t => {
  const { view } = await openWorkspace(t, projectsWithBlockedPane(), undefined, "session:guide");
  const sidebar = view.querySelector("aside.sidebar")!;
  assert.deepEqual(names(sidebar, ".tree-project-name"), ["Docs"]);
  assert.equal(button(sidebar, "All projects overview").querySelector(".rail-blocked")?.textContent, "1");
  await press(sidebar, "All projects overview");
  assert.equal(button(sidebar, "All 2").getAttribute("aria-pressed"), "true");
  assert.deepEqual(new Set(names(sidebar, ".overview-project .tree-project-name")), new Set(["Docs", "Troupe"]));
  const queue = sidebar.querySelector(".overview-blocked")!;
  assert.deepEqual(names(queue, ".tree-task-name"), ["Review deployment"]);
  assert.deepEqual(names(queue, ".queue-project"), ["Troupe"]);
  const row = queue.querySelector(".tree-action-row");
  assert.ok(row, "Reserve an actions slot for each Needs input task");
  assert.ok(row.querySelector('button[aria-label="Task actions: Review deployment"]'));
  assert.equal(row.querySelector(".tree-task-row")?.hasAttribute("aria-current"), false);
  assert.equal(view.querySelector(".topbar-task")?.textContent, "Write guide");
  await press(queue, /Review deployment/);
  assert.equal(button(sidebar, "Focus project: Troupe").getAttribute("aria-current"), "true");
  assert.equal(view.querySelector(".topbar-task")?.textContent, "Review deployment");
  assert.equal(view.querySelector(".stage-split")?.getAttribute("data-active-view"), "chat");
  assert.equal(view.querySelector(".right-split"), null);
  assert.equal(button(sidebar, "Toggle Review deployment team").getAttribute("aria-expanded"), "false");
  await press(sidebar, "All projects overview");
  assert.deepEqual(names(sidebar, '.overview-blocked [aria-current="true"] .tree-task-name'), ["Review deployment"]);
  await press(sidebar.querySelector(".overview-blocked")!, "Task actions: Review deployment");
  assert.ok(document.querySelector('[role="menu"][aria-label="Tree context menu"]'));
});

test("a closed Project archive stays in All when switching views and opening its archive", async t => {
  const scenario = sessionScenario();
  scenario.update({ name: "Earlier release" });
  scenario.start();
  scenario.archive({ outcome: "merged", files: [], prs: [], pending: [], leftovers: [], screens: [], summary: [] });
  for (const [id, name] of [[scenario.projectId, "Legacy"], ["project:docs", "Docs"]]) {
    scenario.control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "project", value: {
      id, closed: id === scenario.projectId, hostingAccess: "ready", config: { name, primaryMachineId: "machine:primary", repositories: [] },
    } } } });
  }
  const { view } = await openWorkspace(t, scenario.control);
  const sidebar = view.querySelector("aside.sidebar")!;
  await press(sidebar, "All projects overview");
  await filterText(sidebar, "earlier");
  await press(sidebar.querySelector(".closed-projects")!, /^Earlier release/);
  const header = view.querySelector(".topbar")!;
  for (const label of ["Board", "Chat", "Task actions"]) {
    await press(header, label);
    if (label === "Task actions") {
      await press(document.querySelector('[role="menu"]')!, "View archive");
      assert.ok(view.querySelector('[aria-label="Archive record"]'));
    } else {
      assert.equal(button(header, label).getAttribute("aria-pressed"), "true");
    }
    assert.deepEqual(names(sidebar, ".closed-projects .tree-task-name"), ["Earlier release"], "Keep Closed Projects visible on " + label);
    assert.equal(button(sidebar, "All projects overview").getAttribute("aria-current"), "true");
    assert.equal(sidebar.querySelector("input")?.value, "earlier");
  }
});

test("palette navigation to a multi-instance Role reveals and scrolls to the grid through both filters", async t => {
  const scenario = sessionScenario();
  scenario.update({ name: "Review changes" });
  scenario.start();
  const panes = ["rd", "rd2"].map(agent => ({
    ...pane("pane:" + agent, agent, "primary/" + agent), role: { roleId: "role:rd", agent },
  }));
  scenario.arrange(panes, { kind: "split", direction: "horizontal", ratio: 0.5,
    first: { kind: "leaf", paneId: panes[0].id }, second: { kind: "leaf", paneId: panes[1].id } });
  const { view } = await openWorkspace(t, scenario.control);
  const sidebar = view.querySelector("aside.sidebar")!;
  await press(sidebar, "Toggle Running tasks");
  await press(sidebar, "Done 0");
  await filterText(sidebar, "hidden");
  await press(sidebar, "Search workspace");
  const role = view.querySelector<HTMLElement>('[role="option"] .palette-option-name[title="RD frontend"]');
  assert.ok(role);
  const scroll = t.mock.method(window.HTMLElement.prototype, "scrollIntoView", () => {});
  await act(async () => role.click());
  assert.deepEqual({
    keyword: sidebar.querySelector("input")?.value,
    filter: sidebar.querySelector('.progress-filters [aria-pressed="true"]')?.getAttribute("aria-label"),
    tasks: names(sidebar, ".tree-task-row .tree-task-name"),
    teams: sidebar.querySelectorAll(".tree-team-block").length,
  }, { keyword: "", filter: "All 1", tasks: ["Review changes"], teams: 1 });
  const grid = button(sidebar, "Open RD frontend terminals grid");
  assert.equal(grid.getAttribute("aria-current"), "true");
  assert.equal(scroll.mock.calls.filter(call => call.this === grid).length, 1, "Scroll the selected grid into view once");
});

test("the active Session view switch keeps both sidebar filters and the Team drawer state", async t => {
  const { view } = await openWorkspace(t, projectsWithBlockedPane(), undefined, "session:demo");
  const sidebar = view.querySelector("aside.sidebar")!;
  const header = view.querySelector(".topbar")!;
  await press(sidebar, "Done 0");
  await filterText(sidebar, "hidden");
  for (const label of ["Board", "Chat"]) {
    await press(header, label);
    assert.equal(button(header, label).getAttribute("aria-pressed"), "true");
    assert.equal(sidebar.querySelector("input")?.value, "hidden");
    assert.equal(button(sidebar, "Done 0").getAttribute("aria-pressed"), "true");
    assert.equal(sidebar.querySelectorAll(".tree-task-row").length, 0);
  }
  await press(sidebar, "Clear filter");
  assert.equal(sidebar.querySelectorAll(".tree-team-block").length, 0);
});

test("status and text filters temporarily reveal matches in a collapsed lane", async t => {
  const { view } = await openWorkspace(t, projectsWithBlockedPane(), undefined, "session:demo");
  const sidebar = view.querySelector("aside.sidebar")!;
  const tasks = () => names(sidebar, ".tree-task-row .tree-task-name");
  await press(sidebar, "Toggle Waiting tasks");
  assert.deepEqual(tasks(), []);
  await press(sidebar, "Wait 1");
  assert.deepEqual(tasks(), ["Review deployment"], "Show matches under the status filter");
  assert.equal(button(sidebar, "Toggle Waiting tasks").disabled, true, "Keep the saved collapse state while filtering");
  await press(sidebar, "Wait 1");
  assert.deepEqual(tasks(), []);
  await filterText(sidebar, "deploy");
  assert.deepEqual(tasks(), ["Review deployment"], "Show matches under the text filter");
  await press(sidebar, "Clear search text");
  assert.equal(button(sidebar, "Toggle Waiting tasks").disabled, false);
  assert.equal(button(sidebar, "Toggle Waiting tasks").getAttribute("aria-expanded"), "false");
  assert.deepEqual(tasks(), []);
});

test("filtering an empty Project by its own name offers Clear filter", async t => {
  const scenario = sessionScenario();
  const id = scenario.update({}).id;
  scenario.control.emit({ kind: "domainChanged", change: { operation: "delete", key: { resource: "session", id } } });
  const { view } = await openWorkspace(t, scenario.control);
  const sidebar = view.querySelector("aside.sidebar")!;
  await filterText(sidebar, "Troupe");
  const empty = sidebar.querySelector(".tree-filter-empty");
  assert.ok(empty, "Show an empty state even when the Project name matches");
  await press(empty, "Clear filter");
  assert.equal(sidebar.querySelector("input")?.value, "");
  assert.deepEqual(names(sidebar, ".tree-empty"), ["No active tasks"]);
});

test("the waiting shortcut reveals a blocked Pane across Projects through a collapsed lane and both filters", async t => {
  const { view } = await openWorkspace(t, projectsWithBlockedPane(), undefined, "session:guide");
  const sidebar = view.querySelector("aside.sidebar")!;
  await press(sidebar, "Focus project: Troupe");
  await press(sidebar, "Toggle Waiting tasks");
  assert.equal(sidebar.querySelector(".tree-task-row"), null);
  await press(sidebar, "Focus project: Docs");
  await press(sidebar, "Done 0");
  await filterText(sidebar, "guide");
  assert.ok(sidebar.querySelector(".tree-filter-empty"));
  await press(sidebar, "1 waiting");
  assert.deepEqual(names(sidebar, ".tree-project-name"), ["Troupe"]);
  assert.equal(button(sidebar, "All 1").getAttribute("aria-pressed"), "true");
  assert.equal(sidebar.querySelector<HTMLInputElement>('[aria-label="Filter projects and tasks"]')?.value, "");
  assert.equal(button(sidebar, "Toggle Waiting tasks").getAttribute("aria-expanded"), "true");
  assert.equal(button(sidebar, "Toggle Review deployment team").getAttribute("aria-expanded"), "true");
  assert.ok(sidebar.querySelector('.role-strip-main[data-activity="blocked"][aria-current="true"]'));
  assert.equal(view.querySelector("section.right-split")?.getAttribute("aria-label"), "Pane Reviewer");
});

test("task grouping loads from the window preference and writes both modes without changing the selected task", async t => {
  const scenario = sessionScenario();
  scenario.update({ name: "Review deployment" });
  const values = new Map<string, string>([[SIDEBAR_GROUPING_KEY, "flat"]]);
  const windowStorage = {
    getItem: (key: string) => values.get(key) ?? null,
    setItem(key: string, value: string) { values.set(key, value); },
  };
  const { view } = await openWorkspace(t, scenario.control, undefined, undefined, { windowStorage });
  const sidebar = view.querySelector("aside.sidebar")!;
  assert.equal(button(sidebar, "Flat").getAttribute("aria-pressed"), "true");
  assert.equal(sidebar.querySelector(".task-lane"), null);
  await press(sidebar, "Grouped");
  assert.equal(values.get(SIDEBAR_GROUPING_KEY), "grouped");
  assert.equal(button(sidebar, "Toggle Waiting tasks").getAttribute("aria-expanded"), "true");
  await press(sidebar, "Flat");
  assert.equal(values.get(SIDEBAR_GROUPING_KEY), "flat");
  assert.deepEqual(names(sidebar, '.tree-task-row[aria-current="true"] .tree-task-name'), ["Review deployment"]);
});

test("sidebar text matches Projects or their Tasks without expanding a Team or changing Project focus", async t => {
  const scenario = sessionScenario();
  const session = scenario.update({ name: "Ship toolbar" });
  scenario.control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "session",
    value: { ...session, id: "session:next", name: "Inspect focus" } } } });
  scenario.control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "session",
    value: { ...session, id: "session:arch", name: "Previous toolbar", phase: "archived" } } } });
  const { view, client } = await openWorkspace(t, scenario.control);
  const sidebar = view.querySelector("aside.sidebar")!;
  const project = client.store.getState().snapshot.projects[0];
  await act(async () => {
    scenario.control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "project",
      value: { ...project, id: "project:other", config: { ...project.config, name: "Documentation" } } } } });
    await scenario.control.until(() => client.store.getState().snapshot.projects.length === 2);
  });
  assert.equal(button(sidebar, "Toggle Ship toolbar team").getAttribute("aria-expanded"), "false");
  assert.equal(button(sidebar, "Grouped").getAttribute("aria-pressed"), "true");
  await press(sidebar, "Toggle Waiting tasks");
  assert.deepEqual(names(sidebar, ".tree-task-header .tree-task-name"), []);
  await press(sidebar, "Toggle Waiting tasks");
  await filterText(sidebar, "  TOOLbAr  ");
  assert.deepEqual(names(sidebar, ".tree-project-name"), ["Troupe"]);
  assert.deepEqual(names(sidebar, ".tree-task-header .tree-task-name"), ["Ship toolbar"]);
  assert.equal(button(sidebar, "Toggle Ship toolbar team").getAttribute("aria-expanded"), "false");
  assert.equal(sidebar.querySelector("details.archived-sessions")?.hasAttribute("open"), true);
  assert.deepEqual(names(sidebar, ".archived-sessions .tree-task-name"), ["Previous toolbar"]);
  await filterText(sidebar, "troupe");
  assert.deepEqual(new Set(names(sidebar, ".tree-task-header .tree-task-name")), new Set(["Ship toolbar", "Inspect focus"]));
  await press(sidebar, "Clear search text");
  assert.equal(document.activeElement, sidebar.querySelector('[aria-label="Filter projects and tasks"]'));
  assert.equal(button(sidebar, "Toggle Ship toolbar team").getAttribute("aria-expanded"), "false");
  await press(sidebar, "Flat");
  assert.equal(button(sidebar, "Flat").getAttribute("aria-pressed"), "true");
  assert.equal(sidebar.querySelector('[aria-label="Toggle Waiting tasks"]'), null);
  assert.deepEqual(new Set(names(sidebar, ".tree-task-header .tree-task-name")), new Set(["Ship toolbar", "Inspect focus"]));
  await press(sidebar, "Focus project: Documentation");
  assert.deepEqual(names(sidebar, ".tree-project-name"), ["Documentation"]);
  await press(sidebar, "Focus project: Troupe");
  assert.deepEqual(names(sidebar, ".tree-project-name"), ["Troupe"]);
});

test("Wait stays selected as blocked tasks become idle, dims at zero and clears both filters", async t => {
  const scenario = sessionScenario();
  const session = scenario.update({ name: "Review interface", managerState: { kind: "known",
    activity: { kind: "blocked", reason: "question", message: "Approve changes?", actions: ["openTerminal"] } } });
  const idleSession = { ...session, id: "session:idle", name: "Inspect focus",
    managerState: { kind: "known" as const, activity: { kind: "idle" as const } } };
  scenario.control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "session", value: idleSession } } });
  const { view, client } = await openWorkspace(t, scenario.control);
  const sidebar = view.querySelector("aside.sidebar")!;
  await press(sidebar, "Wait 2");
  assert.equal(button(sidebar, "Wait 2").getAttribute("aria-pressed"), "true");
  assert.equal(button(sidebar, "Wait 2").title, "Wait: 2");
  assert.equal(button(sidebar, "Wait 2").querySelector("strong.progress-wait")?.childElementCount, 0);
  assert.equal(sidebar.querySelector(".pending-pill")?.textContent, "1 waiting");
  assert.deepEqual(names(sidebar, ".tree-task-name"), ["Review interface", "Inspect focus"]);
  await filterText(sidebar, "focus");
  assert.deepEqual(names(sidebar, ".tree-task-name"), ["Inspect focus"]);
  await filterText(sidebar, "missing");
  assert.equal(sidebar.querySelector(".tree-filter-empty [role='status']")?.textContent, "No matching projects or tasks.");
  await press(sidebar, "Clear search text");
  assert.deepEqual(names(sidebar, ".tree-task-name"), ["Review interface", "Inspect focus"]);
  await act(async () => {
    scenario.update({ managerState: { kind: "known", activity: { kind: "idle" } } });
    await scenario.control.until(() => {
      const state = client.store.getState().snapshot.sessions.find(item => item.id === session.id)?.managerState;
      return state?.kind === "known" && state.activity.kind === "idle";
    });
  });
  assert.equal(button(sidebar, "Wait 2").getAttribute("aria-pressed"), "true");
  assert.equal(button(sidebar, "Wait 2").title, "Wait: 2");
  assert.ok(button(sidebar, "Wait 2").querySelector("strong.progress-wait"));
  assert.equal(sidebar.querySelectorAll(".rail-blocked, .pending-pill, .task-reason-chip, .row-blocked-tint").length, 0);
  await act(async () => {
    scenario.update({ conversationState: { kind: "replying" } });
    scenario.control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "session",
      value: { ...idleSession, conversationState: { kind: "replying" } } } } });
    await scenario.control.until(() => client.store.getState().snapshot.sessions.every(item => item.conversationState.kind === "replying"));
  });
  assert.equal(button(sidebar, "Wait 0").getAttribute("aria-pressed"), "true");
  assert.ok(button(sidebar, "Wait 0").querySelector("strong.progress-zero"));
  assert.ok(button(sidebar, "Run 2").querySelector("strong.progress-working"));
  assert.equal(sidebar.querySelector(".tree-filter-empty [role='status']")?.textContent, "No waiting tasks.");
  await press(sidebar, "Wait 0");
  assert.equal(button(sidebar, "All 2").getAttribute("aria-pressed"), "true");
  await press(sidebar, "Wait 0");
  await filterText(sidebar, "missing");
  await press(sidebar, "Clear filter");
  assert.equal(document.activeElement, sidebar.querySelector('[aria-label="Filter projects and tasks"]'));
  assert.equal(button(sidebar, "All 2").getAttribute("aria-pressed"), "true");
  assert.equal(sidebar.querySelector("input")?.value, "");
  assert.deepEqual(new Set(names(sidebar, ".tree-task-name")), new Set(["Review interface", "Inspect focus"]));
});

test("Closed Projects filters archives separately, omits empty results and stays out of Waiting", async t => {
  const scenario = sessionScenario();
  const session = scenario.update({ name: "Active task", conversationState: { kind: "replying" } });
  const { view, client } = await openWorkspace(t, scenario.control);
  const sidebar = view.querySelector("aside.sidebar")!;
  const { projects: [project], managers: [manager] } = client.store.getState().snapshot;
  const closed = { ...project, id: "project:old", closed: true, config: { ...project.config, name: "Legacy" } };
  const archived = { ...session, id: "session:old", name: "Previous release", phase: "archived" as const };
  await act(async () => {
    const { control } = scenario;
    control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "project", value: closed } } });
    control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "manager",
      value: { ...manager, id: "manager:old", projectId: closed.id } } } });
    control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "session", value: archived } } });
    for (const name of ["Migration", "Design"]) {
      control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "session",
        value: { ...archived, id: "session:" + name, name, managerId: "manager:old" } } } });
    }
    await control.until(() => client.store.getState().snapshot.sessions.length === 4);
  });
  assert.deepEqual(names(sidebar, ".tree-project-name"), ["Troupe"]);
  assert.deepEqual(names(sidebar, ".archived-sessions > summary"), ["Archived (1)"]);
  assert.deepEqual(names(sidebar, ".archived-sessions .tree-task-name"), ["Previous release"]);
  assert.equal(sidebar.querySelector(".closed-projects"), null);
  await press(sidebar, "All projects overview");
  assert.deepEqual(names(sidebar, ".closed-projects > summary"), ["Closed Projects (1)"]);
  assert.equal(sidebar.querySelector("details.closed-projects")?.hasAttribute("open"), false);
  await press(sidebar, "Focus project: Troupe");
  await filterText(sidebar, "migration");
  await press(sidebar, "Matches in other projects (1) · Show in All");
  assert.equal(sidebar.querySelector("input")?.value, "migration");
  assert.equal(sidebar.querySelector(".tree-filter-empty"), null);
  assert.equal(sidebar.querySelector("details.closed-projects")?.hasAttribute("open"), true);
  assert.deepEqual(names(sidebar, ".closed-projects .tree-task-name"), ["Migration"]);
  assert.deepEqual(names(sidebar, ".closed-projects .tree-project-kind"), ["2 archived"]);
  await filterText(sidebar, "legacy");
  assert.deepEqual(new Set(names(sidebar, ".closed-projects .tree-task-name")), new Set(["Migration", "Design"]));
  await filterText(sidebar, "release");
  assert.equal(sidebar.querySelector(".closed-projects"), null);
  await press(sidebar, "Clear search text");
  await press(sidebar, "Wait 0");
  assert.equal(sidebar.querySelector(".closed-projects"), null);
  assert.equal(sidebar.querySelector(".archived-sessions"), null);
  assert.equal(sidebar.querySelector(".tree-filter-empty [role='status']")?.textContent, "No waiting tasks.");
});

function archiveScenario(scenario = sessionScenario()) {
  const { control, update, managerId } = scenario;
  const base = update({ name: "Active task" });
  const publish = (entity: Entity) => control.emit({ kind: "domainChanged", change: { operation: "upsert", entity } });
  function addProject(name: string, closed: boolean) {
    const projectId = "project:" + name;
    const id = "manager:" + name;
    publish({ resource: "project", value: { id: projectId, closed, hostingAccess: "ready",
      config: { name, primaryMachineId: "machine:primary", repositories: [] } } });
    publish({ resource: "manager", value: { id, projectId,
      config: { name: "Editor", defaultTeamId: "", cliOrder: ["cli-profile:dev"], scope: "", handbook: "" } } });
    return id;
  }
  function add(name: string, archivedAt?: string, owner = managerId) {
    const id = "session:" + name;
    publish({ resource: "session", value: { ...base, id, name, managerId: owner, phase: "archived", managerTerminal: null } });
    publish({ resource: "archive", value: { sessionId: id, archivedAt, outcome: "merged",
      pending: [], leftovers: [], files: [], prs: [], screens: [], summary: [] } });
  }
  return { control, add, addProject, activeId: base.id };
}

test("archive buckets merge open Projects by time and keep Closed Projects flat and sorted", async t => {
  t.mock.timers.enable({ apis: ["Date"], now: new Date(2026, 11, 17, 16) });
  const { control, add, addProject, activeId } = archiveScenario();
  const docs = addProject("Docs", false);
  const legacy = addProject("Legacy", true);
  const earlier = new Date(2026, 11, 17, 8, 5).toISOString();
  const later = new Date(2026, 11, 17, 15, 47).toISOString();
  const yesterday = new Date(2026, 11, 16, 12, 10).toISOString();
  add("Alpha", earlier);
  add("Zebra", later, docs);
  add("Old");
  add("Beta", yesterday, docs);
  add("Closed older", yesterday, legacy);
  add("Closed newest", later, legacy);
  add("Closed legacy", undefined, legacy);
  const { view } = await openWorkspace(t, control, undefined, activeId);
  const sidebar = view.querySelector("aside.sidebar")!;
  assert.equal(sidebar.querySelector(".archived-project-tag"), null);
  await press(sidebar, "All projects overview");
  const archive = sidebar.querySelector(".archived-sessions")!;
  assert.deepEqual(names(archive, ".archive-bucket-head"), ["Today2", "Yesterday1", "Older1"]);
  assert.deepEqual(names(archive, ".tree-task-name"), ["Zebra", "Alpha", "Beta", "Old"]);
  assert.deepEqual(names(archive, ".archived-project-tag"), ["Docs", "Troupe", "Docs", "Troupe"]);
  assert.deepEqual(names(archive, "time.archived-time"), ["15:47", "08:05", "12:10", "No date"]);
  assert.equal(archive.querySelector("time")?.getAttribute("datetime"), later);
  assert.equal(archive.querySelector("time")?.title, "Dec 17, 2026, 15:47");
  await press(archive, "Task actions: Zebra");
  assert.ok(document.querySelector('[role="menu"][aria-label="Tree context menu"]'));
  await press(archive, "Task actions: Zebra");
  await press(sidebar, /Legacy3 archived/);
  const closed = sidebar.querySelector(".closed-projects")!;
  assert.deepEqual(names(closed, ".tree-task-name"), ["Closed newest", "Closed older", "Closed legacy"]);
  assert.deepEqual(names(closed, "time.archived-time"), ["15:47", "Yest", "No date"]);
  assert.equal(closed.querySelector(".archive-bucket, .archived-project-tag"), null);
});

test("Today stays collapsible with a selected archive and remembers its state across refresh, filtering and Project switches", async t => {
  const { control, add } = archiveScenario();
  add("Recent", new Date().toISOString());
  const { view, client } = await openWorkspace(t, control, undefined, "session:Recent");
  const sidebar = view.querySelector("aside.sidebar")!;
  const today = () => button(sidebar, "Today1");
  const selected = () => names(sidebar, '.archive-bucket [aria-current="true"] .tree-task-name');
  assert.deepEqual(selected(), ["Recent"]);
  assert.equal(today().disabled, false);
  await press(sidebar, "Today1");
  assert.equal(today().getAttribute("aria-expanded"), "false");
  assert.deepEqual(names(sidebar, ".archive-bucket .tree-task-name"), []);
  await act(async () => {
    add("Earlier");
    await control.until(() => client.store.getState().snapshot.archives.length === 2);
  });
  assert.equal(today().getAttribute("aria-expanded"), "false");
  await filterText(sidebar, "recent");
  assert.equal(today().disabled, true);
  assert.equal(today().getAttribute("aria-expanded"), "true");
  assert.deepEqual(selected(), ["Recent"]);
  await press(sidebar, "Clear search text");
  assert.equal(today().getAttribute("aria-expanded"), "false");
  assert.deepEqual(selected(), []);
  await press(sidebar, "Today1");
  assert.equal(today().getAttribute("aria-expanded"), "true");
  assert.deepEqual(selected(), ["Recent"]);
  await press(sidebar, "Today1");
  await press(sidebar, "All projects overview");
  assert.equal(today().getAttribute("aria-expanded"), "true");
  await press(sidebar, "Focus project: Troupe");
  assert.equal(today().getAttribute("aria-expanded"), "false");
  assert.deepEqual(names(sidebar, ".archive-bucket .tree-task-name"), ["Earlier"]);
  await act(async () => sidebar.querySelector<HTMLElement>(".archived-sessions summary")!.click());
  await press(sidebar, "Today1");
  assert.equal(today().getAttribute("aria-expanded"), "true");
  assert.deepEqual(names(sidebar, ".archive-bucket .tree-task-name"), ["Recent", "Earlier"]);
});

test("selecting another archive in Today from All reveals the collapsed Project bucket once", async t => {
  const { control, add } = archiveScenario();
  const now = new Date().toISOString();
  add("First", now);
  add("Second", now);
  const { view } = await openWorkspace(t, control, undefined, "session:First");
  const sidebar = view.querySelector("aside.sidebar")!;
  await press(sidebar, "Today2");
  assert.equal(button(sidebar, "Today2").getAttribute("aria-expanded"), "false");
  await press(sidebar, "All projects overview");
  await press(sidebar, /^Second/);
  assert.equal(button(sidebar, "Focus project: Troupe").getAttribute("aria-current"), "true");
  assert.equal(button(sidebar, "Today2").getAttribute("aria-expanded"), "true");
  assert.deepEqual(names(sidebar, ".archived-sessions .active .tree-task-name"), ["Second"]);
  await press(sidebar, "Today2");
  assert.equal(button(sidebar, "Today2").getAttribute("aria-expanded"), "false");
});

test("archiving the active Session reveals a collapsed Today bucket once without a selection change", async t => {
  const scenario = sessionScenario();
  const { control, add, activeId } = archiveScenario(scenario);
  scenario.start();
  const archivedAt = new Date().toISOString();
  add("Recent", archivedAt);
  const { view, client } = await openWorkspace(t, control, undefined, activeId);
  const sidebar = view.querySelector("aside.sidebar")!;
  await act(async () => sidebar.querySelector<HTMLElement>(".archived-sessions summary")!.click());
  await press(sidebar, "Today1");
  assert.equal(button(sidebar, "Today1").getAttribute("aria-expanded"), "false");
  await act(async () => {
    scenario.archive({ archivedAt, outcome: "merged", files: [], prs: [], pending: [], leftovers: [], screens: [], summary: [] });
    await control.until(() => client.store.getState().snapshot.sessions.find(item => item.id === activeId)?.phase === "archived");
  });
  assert.equal(button(sidebar, "Today2").getAttribute("aria-expanded"), "true");
  assert.deepEqual(names(sidebar, ".archived-sessions .active .tree-task-name"), ["Active task"]);
  await press(sidebar, "Today2");
  assert.equal(button(sidebar, "Today2").getAttribute("aria-expanded"), "false");
  assert.deepEqual(names(sidebar, ".archived-sessions .tree-task-name"), []);
});

test("the command palette reveals a collapsed bucket even when selecting the same archive again", async t => {
  const { control, add } = archiveScenario();
  add("Recent", new Date().toISOString());
  const { view } = await openWorkspace(t, control, undefined, "session:Recent");
  const sidebar = view.querySelector("aside.sidebar")!;
  await press(sidebar, "Today1");
  assert.equal(button(sidebar, "Today1").getAttribute("aria-expanded"), "false");
  await press(sidebar, "Search workspace");
  const option = view.querySelector<HTMLElement>('[role="option"] .palette-option-name[title="Recent"]');
  assert.ok(option);
  await act(async () => option.click());
  assert.equal(button(sidebar, "Today1").getAttribute("aria-expanded"), "true");
  assert.deepEqual(names(sidebar, ".archived-sessions .active .tree-task-name"), ["Recent"]);
  await press(sidebar, "Today1");
  assert.equal(button(sidebar, "Today1").getAttribute("aria-expanded"), "false");
});

test("Older collapses above 15 mixed archives, remembers per view, and reveals matches and selection", async t => {
  const { control, add, activeId } = archiveScenario();
  for (let i = 1; i <= 15; i++) add("Legacy " + i);
  add("Recent", new Date().toISOString());
  const { view } = await openWorkspace(t, control, undefined, activeId);
  const sidebar = view.querySelector("aside.sidebar")!;
  const expanded = () => button(sidebar, /^Older/).getAttribute("aria-expanded");
  assert.equal(expanded(), "false");
  assert.deepEqual(names(sidebar, ".archived-sessions .tree-task-name"), ["Recent"]);
  await press(sidebar, /^Older/);
  assert.equal(expanded(), "true");
  await press(sidebar, "All projects overview");
  assert.equal(expanded(), "false");
  await press(sidebar, "Focus project: Troupe");
  assert.equal(expanded(), "true");
  await press(sidebar, /^Older/);
  await filterText(sidebar, "legacy 12");
  assert.equal(expanded(), "true");
  assert.equal(button(sidebar, /^Older/).disabled, true);
  assert.deepEqual(names(sidebar, ".archived-sessions .tree-task-name"), ["Legacy 12"]);
  await press(sidebar, "Clear search text");
  assert.equal(expanded(), "false");
  async function selectLegacy() {
    await filterText(sidebar, "legacy 12");
    await press(sidebar, /^Legacy 12/);
    await press(sidebar, "Clear search text");
    assert.equal(expanded(), "true");
    assert.equal(button(sidebar, /^Older/).disabled, false);
    assert.deepEqual(names(sidebar, ".archived-sessions .active .tree-task-name"), ["Legacy 12"]);
  }
  await selectLegacy();
  await press(sidebar, /Active task/);
  assert.equal(expanded(), "false", "Return to the default collapse after leaving Older");
  await selectLegacy();
  await press(sidebar, /^Older/);
  assert.equal(expanded(), "false");
  assert.deepEqual(names(sidebar, ".archived-sessions .tree-task-name"), ["Recent"]);
  await press(sidebar, /^Older/);
  assert.equal(expanded(), "true");
  assert.deepEqual(names(sidebar, ".archived-sessions .active .tree-task-name"), ["Legacy 12"]);
  await press(sidebar, /^Legacy 11/);
  await press(sidebar, /Active task/);
  assert.equal(expanded(), "true", "Keep an explicit expansion after leaving Older");
});

test("Older stays expanded for exactly 15 mixed archives or for a large undated history", async t => {
  const { control, add, addProject, activeId } = archiveScenario();
  const docs = addProject("Docs", false);
  for (let i = 0; i < 16; i++) {
    if (i < 14) add("Old " + i);
    add("Guide " + i, undefined, docs);
  }
  add("Recent", new Date().toISOString());
  const { view } = await openWorkspace(t, control, undefined, activeId);
  const sidebar = view.querySelector("aside.sidebar")!;
  assert.equal(button(sidebar, "Older14").getAttribute("aria-expanded"), "true");
  await press(sidebar, "Focus project: Docs");
  assert.equal(button(sidebar, "Older16").getAttribute("aria-expanded"), "true");
});
