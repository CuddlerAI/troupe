import "./dom";
import assert from "node:assert/strict";
import test from "node:test";
import { act } from "react";
import { controlStorage } from "../src/control-storage";
import type { Entity, Event, Project } from "../src/generated/contract";
import { creationScenario } from "./board-creation";
import { FakeRpcError } from "./fake-control";
import { fill } from "./dom";
import { sessionScenario, startingManager } from "./session-scenario";
import { button, openWorkspace, press } from "./workspace-dom";

const RESET_PROJECT_TARGETS = "Clear selected and creatingForManagerId on Project close to prevent stale navigation or dialogs on reopen";
const UNARCHIVED_TASK = "Project has an unarchived Session 'New task'. Archive all tasks before closing or removing the Project.";

function setup(name = "Troupe") {
  const scenario = sessionScenario();
  const { control, projectId } = scenario;
  const publish = (entity: Entity) => control.emit({ kind: "domainChanged", change: { operation: "upsert", entity } });
  const project: Project = { id: projectId, hostingAccess: "ready",
    config: { name, primaryMachineId: "machine:primary", repositories: [], integrationBranch: "release" } };
  function setClosed(closed: boolean) {
    const value = { ...project, closed };
    publish({ resource: "project", value });
    return value;
  }
  function remove() {
    control.emit({ kind: "domainChanged", change: { operation: "delete", key: { resource: "project", id: projectId } } });
    return null;
  }
  control.handle("project.close", () => setClosed(true));
  control.handle("project.reopen", () => setClosed(false));
  control.handle("project.delete", remove);
  const requests = (method: string) => control.requests.filter(item => item.method === method).map(item => item.params.input);
  return { ...scenario, project, publish, setClosed, remove, requests };
}

async function action(view: Element, label: string, trigger = "Project actions: Troupe") {
  await press(view, trigger);
  await press(document.querySelector('[role="menu"]')!, label);
}

async function expandClosed(view: Element) {
  const group = view.querySelector<HTMLDetailsElement>("details.closed-projects");
  assert.ok(group);
  assert.equal(group.open, false);
  await act(async () => group.querySelector("summary")!.click());
  await act(async () => group.querySelector<HTMLButtonElement>(".closed-project-row")!.click());
  return group;
}

function assertPaletteTargets(view: Element, expected: string[]) {
  const palette = view.querySelector(".palette-results")!;
  const targets = palette.querySelectorAll('[role="group"]:not([aria-label="Quick actions"]) [role="option"]');
  assert.deepEqual([...targets].map(item => item.textContent), expected);
  assert.ok(palette.querySelector('[aria-label="Quick actions"] [title="Browser: Troupe split pane"]'),
    "Closing the Troupe Project must keep the global Browser command available");
  return palette;
}

async function submitProject(view: Element, name = "notes") {
  const form = view.querySelector("dialog[open]")!;
  await fill(form.querySelector("#project-folder-input")!, "/workspace/" + name);
  await press(form, "Create & Start Chat");
}

for (const existing of [false, true]) {
  test(`creating the ${existing ? "second" : "first"} Project keeps Main thread when domainChanged follows session.create`, async t => {
    const control = creationScenario();
    const storage = controlStorage(window.localStorage, "late-project-" + existing);
    const { view, client } = await openWorkspace(t, control, undefined, undefined, { storage });
    if (existing) {
      await submitProject(view, "previous");
      assert.equal(view.querySelector(".tree-project-name")?.textContent, "previous");
      await press(view, "New project");
    }
    const emit = control.emit.bind(control);
    const delayed: Event[] = [];
    control.emit = event => { delayed.push(event); };
    await submitProject(view);
    control.emit = emit;
    assert.deepEqual(delayed.map(event => event.kind === "domainChanged" && event.change.operation === "upsert"
      && event.change.entity.resource), ["project", "team", "manager", "session"]);
    const selection = () => ({
      project: view.querySelector(".tree-project-name")?.textContent,
      breadcrumb: view.querySelector(".topbar-project")?.getAttribute("title"),
      task: view.querySelector(".topbar-task")?.textContent,
      empty: !!view.querySelector(".empty-workspace"),
    });
    const before = selection();
    const selectedBefore = storage.getItem("troupe.selectedSession");
    const snapshot = client.store.getState().snapshot;
    await act(async () => delayed.forEach(emit));
    const expected = { project: "notes", breadcrumb: "notes", task: "Main thread", empty: false };
    assert.deepEqual([before, selection()], [expected, expected],
      "When Project domainChanged follows the session.create reply, keep the new Session selected instead of showing an empty workspace or falling back.");
    const project = snapshot.projects.find(item => item.config.name === "notes");
    const manager = snapshot.managers.find(item => item.projectId === project?.id);
    const session = snapshot.sessions.find(item => item.managerId === manager?.id);
    assert.ok(project && manager && session, "Merge the Project, Manager and Session replies before opening Main thread");
    assert.ok(snapshot.teams.some(item => item.id === session.teamId && item.projectId === manager.projectId));
    assert.equal(selectedBefore, session.id);
    assert.equal(storage.getItem("troupe.selectedSession"), session.id);
    assert.deepEqual(JSON.parse(storage.getItem("troupe.lastSessionByProject")!)[manager.projectId], [session.id]);
    for (const key of ["projects", "teams", "managers", "sessions"] as const) {
      assert.equal(client.store.getState().snapshot[key].length, snapshot[key].length, "Late pushes must not duplicate " + key);
    }
  });
}

for (const resource of ["project", "team", "manager"] as const) {
  test(`a delayed ${resource}.create reply cannot revive a deleted entity or start Main thread`, async t => {
    const control = creationScenario();
    const { view, client } = await openWorkspace(t, control);
    const release = control.hold(`${resource}.create`);
    await submitProject(view);
    const rows = () => client.store.getState().snapshot[`${resource}s`];
    const { id } = rows()[0];
    await act(async () => {
      control.emit({ kind: "domainChanged", change: { operation: "delete", key: { resource, id } } });
      release();
    });
    assert.equal(rows().length, 0, "Do not reinsert a deleted " + resource + " from its create reply");
    assert.equal(control.requests.some(request => request.method === "session.create"), false, "Stop creating the task when its " + resource + " is deleted");
  });
}

test("a selected Session survives a delayed Manager and Project without falling back or saving a dangling visit", async t => {
  const { control, publish, update, project } = setup();
  const task = { ...update({ name: "Original" }), id: "session:future", managerId: "manager:future", name: "Pending owner" };
  publish({ resource: "session", value: task });
  const storage = controlStorage(window.localStorage, "pending-owner");
  const { view } = await openWorkspace(t, control, undefined, task.id, { storage });
  const owner = { ...project, id: "project:future", config: { ...project.config, name: "Future" } };
  await act(async () => publish({ resource: "manager", value: { id: task.managerId, projectId: owner.id,
    config: { name: "Manager", handbook: "", scope: "", cliOrder: ["cli-profile:dev"], defaultTeamId: task.teamId } } }));
  assert.equal(storage.getItem("troupe.lastSessionByProject"), null);
  await act(async () => publish({ resource: "project", value: owner }));
  assert.equal(view.querySelector(".topbar-task")?.textContent, task.name);
  assert.equal(view.querySelector(".tree-project-name")?.textContent, owner.config.name);
  assert.deepEqual(JSON.parse(storage.getItem("troupe.lastSessionByProject")!), { [owner.id]: [task.id] });
  await action(view, "Delete draft...", "Task actions: " + task.name);
  await press(document.querySelector(".confirm-dialog")!, "Delete draft");
  assert.ok(view.querySelector(".project-home"));
  assert.equal(view.querySelector(".tree-project-name")?.textContent, owner.config.name);
});

test("close and remove list every unfinished task across Managers and jump out of settings to the chosen task", async t => {
  const { control, projectId, update, publish, requests } = setup();
  const base = update({ name: "Plan" });
  publish({ resource: "manager", value: { id: "manager:other", projectId,
    config: { name: "Other", scope: "", handbook: "", defaultTeamId: base.teamId, cliOrder: ["cli-profile:dev"] } } });
  for (const phase of ["executing", "abandoning", "delivered", "archived"] as const) {
    publish({ resource: "session", value: { ...base, managerId: "manager:other", id: "session:" + phase, name: "Task " + phase, phase } });
  }
  const { view } = await openWorkspace(t, control);
  const choices = () => view.querySelector('[aria-label="Unarchived tasks"]')!;
  await action(view, "Close project");
  assert.deepEqual([...choices().querySelectorAll(".project-blocking-tasks button")].map(b => b.textContent).sort(),
    ["PlanDraft", "Task abandoningAbandoning", "Task deliveredDelivered", "Task executingRunning"]);
  await press(choices(), "Back");
  await action(view, "Edit project settings...");
  const danger = view.querySelector(".project-danger-zone")!;
  await press(danger, "Close project");
  await press(choices(), "Back");
  await press(danger, "Remove project...");
  assert.ok(!view.querySelector('[aria-label="Remove project"]'));
  await press(choices(), /Task delivered/);
  assert.ok(!view.querySelector("dialog"));
  assert.ok(view.querySelector('[aria-label="Session Task delivered"]'));
  for (const method of ["project.close", "project.delete", "project.update"]) assert.deepEqual(requests(method), []);
});

test("closing Project home releases the subscription without a last refresh and reopening restores its archives", async t => {
  const { control, update, requests, projectId } = setup();
  update({ name: "Previous", phase: "archived" });
  const { view, client } = await openWorkspace(t, control);
  await act(async () => view.querySelector<HTMLButtonElement>(".tree-project-row")!.click());
  assert.ok(view.querySelector(".project-home"));
  const reads = requests("projectBoard.get").length;
  assert.ok(reads > 0);
  await action(view, "Close project");
  assert.deepEqual(requests("project.close"), [{ id: projectId }]);
  assert.deepEqual(requests("projectBoard.close"), [{ projectId }]);
  assert.equal(requests("projectBoard.get").length, reads);
  assert.ok(!view.querySelector(".project-home, .session-detail, .archived-sessions, [aria-label^='Focus project:'], dialog"));
  assert.match(view.querySelector(".toast-item")!.textContent!, /closed/);
  assert.match(view.querySelector(".session-sidebar")!.textContent!, /All projects are closed/);
  const closed = await expandClosed(view);
  assert.match(closed.textContent!, /1 archived/);
  await press(closed, "Reopen project: Troupe");
  assert.deepEqual(requests("project.reopen"), [{ id: projectId }]);
  assert.ok(!view.querySelector(".closed-projects, .project-home, .session-detail"), RESET_PROJECT_TARGETS);
  await press(view, "Focus project: Troupe");
  assert.ok(view.querySelector(".project-home"));
  assert.equal(view.querySelector(".tree-project-name")?.textContent, "Troupe");
  assert.equal(view.querySelector(".archived-sessions .tree-task-name")?.textContent, "Previous");
  assert.equal(client.store.getState().snapshot.projects[0].config.integrationBranch, "release");
});

test("reopening Alpha leaves Beta active after closing Alpha from a selected archive", async t => {
  const { project, control, update, setClosed, publish } = setup("Alpha");
  setClosed(false);
  const archived = update({ name: "Alpha Archived", phase: "archived" });
  publish({ resource: "project", value: { ...project, id: "project:beta", config: { ...project.config, name: "Beta" } } });
  publish({ resource: "manager", value: { id: "manager:beta", projectId: "project:beta",
    config: { name: "Beta Manager", scope: "", handbook: "", defaultTeamId: "team:other", cliOrder: ["cli-profile:dev"] } } });
  publish({ resource: "session", value: { ...archived, id: "session:beta", managerId: "manager:beta", name: "Beta Active", phase: "draft" } });
  const { view } = await openWorkspace(t, control);
  await press(view, "Focus project: Alpha");
  await press(view, /^Alpha Archived/);
  assert.equal(view.querySelector(".topbar-task")?.textContent, "Alpha Archived");
  await action(view, "Close project", "Project actions: Alpha");
  assert.equal(view.querySelector(".topbar-task")?.textContent, "Beta Active", RESET_PROJECT_TARGETS);
  await press(view, "All projects overview");
  await expandClosed(view);
  await press(view, "Reopen project: Alpha");
  assert.equal(view.querySelector(".topbar-task")?.textContent, "Beta Active", RESET_PROJECT_TARGETS);
  assert.equal(button(view, "All projects overview").getAttribute("aria-current"), "true");
  await press(view, "Focus project: Alpha");
  assert.ok(view.querySelector('[aria-label="New task in Alpha"]'));
  assert.ok(view.querySelector(".project-home"));
  assert.equal(view.querySelector(".topbar-task"), null, RESET_PROJECT_TARGETS);
});

for (const operation of ["close", "delete"]) {
  test(`${operation} of the selected archive uses the first open Project's remembered task`, async t => {
    const { project, control, update, publish, setClosed, remove } = setup("Alpha");
    setClosed(false);
    const archived = update({ name: "Alpha Archived", phase: "archived" });
    for (const name of ["Beta", "Gamma"]) {
      const projectId = "project:" + name;
      publish({ resource: "project", value: { ...project, id: projectId, config: { ...project.config, name } } });
      publish({ resource: "manager", value: { id: "manager:" + name, projectId,
        config: { name, scope: "", handbook: "", defaultTeamId: "", cliOrder: ["cli-profile:dev"] } } });
    }
    for (const [id, manager] of [["gamma", "Gamma"], ["beta", "Beta"], ["recent", "Beta"]]) {
      publish({ resource: "session", value: { ...archived, id: "session:" + id, managerId: "manager:" + manager,
        name: manager + " " + id, phase: "draft", teamId: "" } });
    }
    const storage = controlStorage(window.localStorage, operation);
    storage.setItem("troupe.lastSessionByProject", JSON.stringify({ "project:Beta": ["session:recent"] }));
    const { view } = await openWorkspace(t, control, undefined, archived.id, { storage });
    assert.equal(view.querySelector(".topbar-task")?.textContent, "Alpha Archived");
    if (operation === "close") {
      await act(async () => { setClosed(true); });
    } else {
      await act(async () => control.emit({ kind: "domainChanged", change: { operation: "delete", key: { resource: "session", id: archived.id } } }));
      await act(async () => { remove(); });
    }
    assert.equal(view.querySelector(".tree-project-name")?.textContent, "Beta");
    assert.equal(view.querySelector(".topbar-task")?.textContent, "Beta recent");
    assert.equal(storage.getItem("troupe.selectedSession"), "session:recent");
  });
}

test("external close and reopen cannot restore a discarded New task dialog", async t => {
  const { control, setClosed, update } = setup("Alpha");
  setClosed(false);
  update({ phase: "archived" });
  const { view } = await openWorkspace(t, control);
  const dialog = () => view.querySelector('dialog[aria-label^="New task for"]');
  await press(view, "New task in Alpha");
  assert.ok(dialog());
  await act(async () => { setClosed(true); });
  assert.ok(!dialog(), RESET_PROJECT_TARGETS);
  await act(async () => { setClosed(false); });
  assert.ok(!dialog(), RESET_PROJECT_TARGETS);
});

for (const first of ["reply", "ready", "queued", "deleted"]) {
  test(`new task opens immediately and respects earlier events when ${first} arrives first`, async t => {
    const { control, update, publish } = setup();
    const previous = update({ name: "Existing" });
    const ready = { ...previous, id: "session:new", name: "New task" };
    const created = { ...ready, ...startingManager };
    control.handle("session.create", () => {
      if (first === "ready") publish({ resource: "session", value: ready });
      if (first === "queued") publish({ resource: "session", value: { ...created, queuedMessages: [
        { id: "q1", text: "Keep this", attachments: [], createdAt: "2026-12-07T01:00:00Z" },
      ] } });
      if (first === "deleted") {
        publish({ resource: "session", value: created });
        control.emit({ kind: "domainChanged", change: { operation: "delete", key: { resource: "session", id: created.id } } });
      }
      return created;
    });
    const storage = controlStorage(window.localStorage, "create-" + first);
    const { view, client } = await openWorkspace(t, control, undefined, previous.id, { storage });
    const original = globalThis.FormData;
    t.after(() => { globalThis.FormData = original; });
    globalThis.FormData = window.FormData;
    await press(view, "New task in Troupe");
    await fill(view.querySelector("#new-task-name")!, created.name);
    await press(view, "Create task");
    assert.deepEqual(JSON.parse(storage.getItem("troupe.lastSessionByProject") ?? "{}")["project:troupe"],
      first === "deleted" ? [previous.id] : [created.id, previous.id]);
    if (first === "deleted") {
      assert.equal(client.store.getState().snapshot.sessions.some(session => session.id === created.id), false, "Never revive a deleted task from a late create reply.");
      assert.equal(view.querySelector(".topbar-task")?.textContent, previous.name);
      return;
    }
    assert.ok(!view.querySelector("#new-task-name"));
    assert.equal(view.querySelector(".topbar-task")?.textContent, created.name, "Select the task on creation without waiting for events.push.");
    assert.equal(view.querySelector(".manager-status")?.textContent, first === "ready" ? undefined : "Starting Manager...");
    if (first === "queued") assert.equal(view.querySelector(".queue-preview")?.textContent, "Keep this");
    await act(async () => publish({ resource: "session", value: ready }));
    assert.equal(view.querySelector(".manager-status"), null);
    assert.equal(client.store.getState().snapshot.sessions.filter(session => session.id === created.id).length, 1);
  });
}

test("a late response from a dismissed task form cannot replace a reopened form", async t => {
  const { control, update } = setup();
  const previous = update({ name: "Existing" });
  control.handle("session.create", () => ({ ...previous, ...startingManager, id: "session:first", name: "First" }));
  const { view } = await openWorkspace(t, control);
  const original = globalThis.FormData;
  t.after(() => { globalThis.FormData = original; });
  globalThis.FormData = window.FormData;
  const release = control.hold("session.create");
  await press(view, "New task in Troupe");
  await fill(view.querySelector("#new-task-name")!, "First");
  await press(view, "Create task");
  await press(view.querySelector('dialog[aria-label^="New task for"]')!, "Close");
  assert.ok(!view.querySelector("#new-task-name"));
  await press(view, "New task in Troupe");
  await fill(view.querySelector("#new-task-name")!, "Second");
  await act(async () => release());
  assert.equal(view.querySelector<HTMLInputElement>("#new-task-name")?.value, "Second", "Ignore the dismissed form's late navigation.");
  assert.equal(view.querySelector(".topbar-task")?.textContent, previous.name);
});

test("a closed archive needs explicit selection and still offers conversation, files, frozen replay and single deletion", async t => {
  const { control, setClosed, update, archive, transcribe, requests } = setup();
  const session = update({ name: "Earlier release" });
  transcribe({ user: "Previous question" });
  const boardSummary = { finalRev: "2", archivedAt: "2026-10-01T00:00:00Z", eventsPruned: true, roleFinalStates: [],
    keyMilestones: [{ rev: "1", kind: "itemCreated" as const, recordedAt: "2026-10-01T00:00:00Z", title: "Frozen milestone" }],
    summary: { latestTitle: "Archived", doneCount: 1, totalCount: 1 } };
  archive({ outcome: "merged", files: [{ id: "file", path: "result.md", copied: true, byteSize: "6" }],
    prs: [], pending: [], leftovers: [], screens: [], summary: [], boardSummary });
  control.setBoard(session.id, { rev: "2", eventsPruned: true, items: [], events: [], archiveSummary: boardSummary });
  control.handle("archive.readFile", () => ({ base64: btoa("Result") }));
  setClosed(true);
  const { view } = await openWorkspace(t, control, undefined, session.id);
  assert.ok(!view.querySelector(".session-detail, dialog"));
  const closed = await expandClosed(view);
  await press(closed, /^Earlier release/);
  assert.match(view.querySelector(".topbar-project")!.textContent!, /Closed/);
  assert.ok(!view.querySelector("button.topbar-project, .composer"));
  assert.match(view.querySelector(".session-detail")!.textContent!, /Previous question/);
  await press(view, "Details");
  const record = view.querySelector('[aria-label="Archive record"]')!;
  await press(record, "Open");
  assert.equal(record.querySelector("pre.archive-file")?.textContent, "Result");
  await press(record, "View board replay");
  assert.match(view.querySelector(".session-detail")!.textContent!, /Frozen milestone/);
  await press(view, "Search workspace");
  const palette = assertPaletteTargets(view, []);
  assert.doesNotMatch(palette.textContent!, /New task/);
  await press(view, "Close command palette");
  assert.deepEqual(requests("projectBoard.get"), []);
  await action(view, "Delete archived task...", "Task actions: Earlier release");
  await press(document.querySelector(".confirm-dialog")!, "Delete archived session");
  assert.deepEqual(requests("session.delete"), [{ id: session.id }]);
  assert.ok(!view.querySelector(".session-detail"));
  assert.match(closed.textContent!, /0 archived/);
  await act(async () => { update({ phase: "archived" }); });
  assert.ok(!view.querySelector(".session-detail"), RESET_PROJECT_TARGETS);
});

test("the danger zone closes and reopens without submitting settings and reports a concurrent close rejection", async t => {
  const { control, requests, projectId, update, setClosed } = setup();
  update({ phase: "archived" });
  const { view } = await openWorkspace(t, control);
  await action(view, "Edit project settings...");
  const zone = view.querySelector(".project-danger-zone")!;
  for (const b of zone.querySelectorAll("button")) assert.equal(b.type, "button");
  control.handle("project.close", () => { throw new FakeRpcError(UNARCHIVED_TASK, -32602); });
  await press(zone, "Close project");
  assert.match(view.querySelector('.toast-item[role="alert"]')!.textContent!, /Could not close project.*unarchived Session.*New task/);
  control.handle("project.close", () => setClosed(true));
  const release = control.hold("project.close");
  await press(zone, "Close project");
  assert.equal(button(zone, "Reopen project").disabled, true);
  assert.equal(button(view, "Save changes").disabled, true);
  await act(async () => release());
  assert.deepEqual(requests("project.close"), [{ id: projectId }, { id: projectId }]);
  assert.ok(!view.querySelector(".session-detail, dialog"));
  await expandClosed(view);
  await action(view, "Edit project settings...");
  await press(view.querySelector(".project-danger-zone")!, "Reopen project");
  assert.deepEqual(requests("project.reopen"), [{ id: projectId }]);
  assert.deepEqual(requests("project.update"), []);
  assert.ok(button(view, "Focus project: Troupe"));
});

test("close preserves unrelated validation details instead of reporting new tasks", async t => {
  const { control, update } = setup();
  update({ phase: "archived" });
  control.handle("project.close", () => { throw new FakeRpcError("Invalid repository path", -32602); });
  const { view } = await openWorkspace(t, control);
  await action(view, "Close project");
  const message = view.querySelector('.toast-item[role="alert"]')!.textContent!;
  assert.match(message, /Could not close project.*Invalid repository path/);
  assert.doesNotMatch(message, /unarchived Session/);
});

test("blank project errors show a retry message", async t => {
  const { control, update } = setup();
  update({ phase: "archived" });
  control.handle("project.close", () => { throw new FakeRpcError("  ", -32602); });
  const { view } = await openWorkspace(t, control);
  await action(view, "Close project");
  assert.match(view.querySelector('.toast-item[role="alert"]')!.textContent!, /Could not close project.*Please try again\.$/);
});

test("failed removal keeps confirmation open and reports the reason in English", async t => {
  const { control, update } = setup();
  update({ phase: "archived" });
  const { view } = await openWorkspace(t, control);
  await action(view, "Edit project settings...");
  await press(view, "Remove project...");
  const confirm = view.querySelector('dialog[aria-label="Remove project"]')!;
  for (const reason of [UNARCHIVED_TASK, "Repository path cannot be empty"]) {
    control.handle("project.delete", () => { throw new FakeRpcError(reason, -32602); });
    await press(confirm, "Remove project");
    assert.ok(confirm.isConnected && confirm.hasAttribute("open"));
    assert.ok(!button(confirm, "Remove project").disabled);
    const message = confirm.querySelector('.toast-item[role="alert"]')!.textContent!;
    assert.match(message, /Could not remove project/);
    assert.ok(message.includes(reason), message);
    await press(confirm, "Dismiss notification");
  }
});

test("removal confirms the current archive count, can cancel, and disables repeated destructive requests", async t => {
  const { publish, projectId, update, control, requests, remove } = setup();
  const first = update({ phase: "archived" });
  const { view } = await openWorkspace(t, control);
  await action(view, "Edit project settings...");
  const zone = view.querySelector(".project-danger-zone")!;
  await press(zone, "Remove project...");
  const confirm = () => view.querySelector('dialog[aria-label="Remove project"]')!;
  for (const text of [/cannot be undone/, /project configuration/, /Managers/, /project-specific Teams/, /quality board/,
    /managed repository caches/, /1 archived task,/, /local repositories will not be deleted/]) assert.match(confirm().textContent!, text);
  await press(confirm(), "Cancel");
  assert.deepEqual(requests("project.delete"), []);
  await press(zone, "Remove project...");
  const second = { ...first, id: "session:second" };
  await act(async () => publish({ resource: "session", value: second }));
  assert.match(confirm().textContent!, /2 archived tasks/);
  const release = control.hold("project.delete");
  control.handle("project.delete", () => null);
  const submit = button(confirm(), "Remove project");
  await act(async () => { submit.click(); submit.click(); });
  assert.ok(submit.disabled && button(confirm(), "Cancel").disabled);
  await act(async () => {
    for (const id of [first.id, second.id]) control.emit({ kind: "domainChanged", change: { operation: "delete", key: { resource: "session", id } } });
    remove();
    release();
  });
  assert.deepEqual(requests("project.delete"), [{ id: projectId }]);
  assert.deepEqual(requests("project.update"), []);
  assert.ok(!view.querySelector(".session-detail, .project-settings-modal, .confirm-dialog, .closed-projects"));
  assert.match(view.querySelector(".toast-item")!.textContent!, /removed/);
});

test("a closed Project with no archives can be removed directly from its menu", async t => {
  const { control, setClosed, requests, projectId } = setup();
  control.emit({ kind: "domainChanged", change: { operation: "delete", key: { resource: "session", id: "session:demo" } } });
  setClosed(true);
  const { view } = await openWorkspace(t, control);
  assert.ok(!view.querySelector("dialog"));
  await expandClosed(view);
  await action(view, "Remove project...");
  const confirm = view.querySelector('dialog[aria-label="Remove project"]')!;
  assert.match(confirm.textContent!, /no archived tasks/);
  await press(confirm, "Remove project");
  assert.deepEqual(requests("project.delete"), [{ id: projectId }]);
  assert.ok(!view.querySelector(".closed-projects"));
  assert.ok(view.querySelector(".empty-workspace"));
  assert.ok(!view.querySelector("dialog.ob-dialog"), "Removing the last Project must leave the empty workspace visible without onboarding.");
});

test("external closure and deletion exit Project home and New task targets only an open Project", async t => {
  const { project, publish, setClosed, update, control, requests, remove } = setup();
  update({ phase: "archived" });
  const { view } = await openWorkspace(t, control);
  await act(async () => view.querySelector<HTMLButtonElement>(".tree-project-row")!.click());
  await act(async () => {
    setClosed(true);
    publish({ resource: "project", value: { ...project, id: "project:next", config: { ...project.config, name: "Next" } } });
    publish({ resource: "manager", value: { id: "manager:next", projectId: "project:next",
      config: { name: "Next Manager", scope: "", handbook: "", defaultTeamId: "team:other", cliOrder: ["cli-profile:dev"] } } });
  });
  assert.ok(view.querySelector(".project-home"));
  assert.equal(view.querySelector(".session-detail"), null);
  assert.equal(view.querySelector(".tree-project-name")?.textContent, "Next");
  await press(view, "All projects overview");
  await expandClosed(view);
  await press(view, /WorkspaceNo date/);
  await press(view, "Search workspace");
  const palette = assertPaletteTargets(view, ["Next"]);
  const next = [...palette.querySelectorAll<HTMLElement>('[role="option"]')].find(item => item.textContent === "New task")!;
  await act(async () => next.click());
  assert.ok(view.querySelector('[aria-label="New task for Next Manager"]'));
  await press(view, "Cancel");
  await action(view, "Reopen project");
  await act(async () => setClosed(true));
  assert.ok(!view.querySelector(".session-detail"));
  await act(async () => setClosed(false));
  await press(view, "Focus project: Troupe");
  await act(async () => [...view.querySelectorAll<HTMLButtonElement>(".tree-project-row")].find(row => row.textContent!.includes("Troupe"))!.click());
  assert.ok(view.querySelector(".project-home"));
  await act(async () => remove());
  assert.ok(view.querySelector(".project-home"));
  assert.equal(view.querySelector('.tree-project-row[aria-current="page"]')?.textContent, "Next");
  assert.deepEqual(requests("projectBoard.close"), [
    { projectId: project.id }, { projectId: "project:next" }, { projectId: "project:next" }, { projectId: project.id },
  ]);
});

test("Project settings refresh the mounted Home branch tag after creating and saving on the same target", async t => {
  const { control, publish, project, update } = setup();
  project.config.repositories = [{ machineId: "machine:primary", path: "/one" }];
  publish({ resource: "project", value: project });
  update({});
  const branches = [{ name: "release", location: "local" as const, headSha: "1234abc", committedAt: 1 }];
  control.handle("project.listBranches", () => ({ hasOrigin: false, defaultBaseRef: "release", branches: [...branches] }));
  control.handle("project.createBranch", ({ name }) => {
    branches.push({ ...branches[0], name });
    return { createdLocally: true, pushed: false };
  });
  control.handle("project.update", ({ config }) => {
    const value = { ...project, config };
    publish({ resource: "project", value });
    return value;
  });
  const { view } = await openWorkspace(t, control);
  await act(async () => view.querySelector<HTMLButtonElement>(".tree-project-row")!.click());
  const tag = view.querySelector(".home-branch-tag")!;
  assert.equal(tag.textContent, "release");
  await action(view, "Edit project settings...");
  const dialog = view.querySelector("dialog.project-settings-modal")!;
  await press(dialog, "Integration branch");
  await fill(dialog.querySelector('[aria-label="Search branches"]')!, "release-next");
  await press(dialog, 'Create branch "release-next"…');
  await press(dialog, "Create & select");
  assert.equal(tag.textContent, "release");
  const homeReads = () => control.requests.filter(req => req.method === "project.listBranches" && !req.params.input.machineId).length;
  const before = homeReads();
  const release = control.holdOnce("project.listBranches");
  await press(dialog, "Save changes");
  assert.equal(tag.textContent, "release-next");
  assert.equal(tag.classList.contains("problem"), false);
  assert.equal(homeReads(), before + 1);
  await act(async () => release());
  assert.equal(tag.classList.contains("problem"), false);
});

test("Project settings use the edited Machine and path, discard stale branches and stage selections until Save changes", async t => {
  const { control, requests, publish, project, projectId, update } = setup();
  project.config.repositories = [
    { machineId: "machine:primary", path: "/one" },
    { machineId: "machine:secondary", path: "/two" },
  ];
  publish({ resource: "project", value: project });
  update({});
  control.handle("project.listBranches", ({ repository }) => ({
    hasOrigin: false, syncedAt: Date.now(), defaultBaseRef: "main",
    branches: [{ name: repository === "/draft" ? "draft-main" : "main", location: "local", committedAt: 1, headSha: "1234abc" }],
  }));
  control.handle("project.createBranch", () => ({ createdLocally: true, pushed: false }));
  control.handle("project.update", ({ config }) => ({ ...project, config }));
  const { view } = await openWorkspace(t, control);
  await action(view, "Edit project settings...");
  const dialog = view.querySelector("dialog.project-settings-modal")!;
  const release = control.holdOnce("project.listBranches");
  await fill(dialog.querySelector('[name="primaryMachineId"]')!, "machine:secondary");
  await act(async () => control.until(() => control.requests.some(req =>
    req.method === "project.listBranches" && req.params.input.machineId === "machine:secondary")));
  assert.deepEqual(requests("project.listBranches").at(-1), { projectId, machineId: "machine:secondary", repository: "/two" });
  const before = requests("project.listBranches").length;
  for (const path of ["/d", "/dr", "/dra", "/draf", "/draft"]) {
    await fill(dialog.querySelector("#edit-project-path--2")!, path);
  }
  assert.equal(requests("project.listBranches").length, before);
  await press(dialog, "Integration branch");
  await act(async () => release());
  assert.deepEqual(requests("project.listBranches").at(-1), { projectId, machineId: "machine:secondary", repository: "/draft" });
  assert.equal(dialog.querySelector('[role="option"][aria-selected] code')?.textContent, "draft-main");
  await press(dialog, /^draft-main/);
  assert.equal(button(dialog, "Integration branch").textContent, "draft-main");
  assert.deepEqual(requests("project.update"), []);
  await press(dialog, "Integration branch");
  assert.equal(button(dialog, "Fetch").disabled, true);
  await fill(dialog.querySelector('[aria-label="Search branches"]')!, "new-local");
  await press(dialog, 'Create branch "new-local"…');
  assert.equal(dialog.querySelector<HTMLInputElement>('.branch-push input')?.disabled, true);
  assert.match(dialog.textContent!, /No origin configured/);
  await press(dialog, "Create & select");
  assert.deepEqual(requests("project.createBranch"), [{
    projectId, machineId: "machine:secondary", repository: "/draft", name: "new-local", baseRef: "draft-main", push: false,
  }]);
  assert.deepEqual(requests("project.update"), []);
  assert.equal(button(dialog, "Integration branch").textContent, "new-local");
  await press(dialog, "Save changes");
  assert.equal(control.requests.find(req => req.method === "project.update")?.params.input.config.integrationBranch, "new-local");
  assert.deepEqual(requests("project.updateIntegrationBranch"), []);
});

test("Project settings keep manual entry in the draft and discard a late create reply after Cancel", async t => {
  const { control, requests, project, publish, update } = setup();
  project.config.repositories = [{ machineId: "machine:primary", path: "/one" }];
  publish({ resource: "project", value: project });
  update({});
  control.handle("project.listBranches", () => { throw new FakeRpcError("Offline", -32602, { kind: "machineOffline" }); });
  const { view } = await openWorkspace(t, control);
  await action(view, "Edit project settings...");
  const dialog = view.querySelector("dialog.project-settings-modal")!;
  await press(dialog, "Integration branch");
  await fill(dialog.querySelector('.home-branch-editor input')!, "offline/new");
  await press(dialog, "Use branch");
  assert.equal(button(dialog, "Integration branch").textContent, "offline/new");
  assert.deepEqual(requests("project.update"), []);
  control.handle("project.listBranches", () => ({
    hasOrigin: true, syncedAt: 2, defaultBaseRef: "main",
    branches: [{ name: "main", location: "both", committedAt: 1, headSha: "1234abc" }],
  }));
  control.handle("project.createBranch", () => ({ createdLocally: true, pushed: true }));
  const release = control.holdOnce("project.createBranch");
  await press(dialog, "Integration branch");
  await press(dialog, "Create offline/new and select");
  await press(dialog, "Create & select");
  await press(dialog.querySelector(".modal-foot")!, "Cancel");
  await action(view, "Edit project settings...");
  await act(async () => release());
  assert.equal(button(view.querySelector("dialog.project-settings-modal")!, "Integration branch").textContent, "release");
  assert.deepEqual(requests("project.update"), []);
  assert.equal(requests("project.createBranch").length, 1);
  assert.deepEqual(requests("project.delete"), []);
});
