import "./dom";
import assert from "node:assert/strict";
import test, { type TestContext } from "node:test";
import { act, useState } from "react";
import { createRoot } from "react-dom/client";
import { CommandPalette } from "../src/command-palette";
import { searchCommands, workspaceCommands, type PaletteNavigation } from "../src/command-palette-options";
import { ControlClient } from "../src/control-client";
import type { Pane } from "../src/generated/contract";
import type { SessionTarget } from "../src/workspace-sidebar";
import { sessionScenario } from "./session-scenario";
import { pane } from "./terminal-scenario";

async function workspace(t: TestContext) {
  const scenario = sessionScenario();
  scenario.start();
  scenario.update({ name: "Review navigation" });
  const reviewer: Pane = {
    ...pane("pane:review", "Review-1", "review-1"), role: { roleId: "role:rd", agent: "rd" },
    state: { kind: "known", activity: { kind: "blocked", reason: "question", message: "Choose a target", actions: [] } },
  };
  const second: Pane = { ...reviewer, id: "pane:other", name: "Review-2", state: { kind: "known", activity: { kind: "working" } } };
  const closed: Pane = { ...reviewer, id: "pane:closed", name: "Retired", state: { kind: "closed" } };
  scenario.arrange([reviewer, second, closed], { kind: "leaf", paneId: reviewer.id });
  const client = new ControlClient(scenario.control.open, "desk", 120_000);
  t.after(() => client.stop());
  client.start();
  await scenario.control.until(() => client.store.getState().status === "connected");
  const snapshot = client.store.getState().snapshot;
  const archived = { ...snapshot.sessions[0], id: "session:archive", name: "Previous release", phase: "archived" as const };
  return { ...snapshot, sessions: [...snapshot.sessions, archived] };
}

function navigation() {
  const sessions: SessionTarget[] = [];
  const projects: string[] = [];
  const calls: string[] = [];
  const handlers: PaletteNavigation = {
    onSelectProject: id => projects.push(id), onSelectTarget: target => sessions.push(target),
    actions: {
      "new-project": () => calls.push("project"), "new-task": () => calls.push("task"), settings: () => calls.push("settings"),
      "toggle-left": () => calls.push("left"), "toggle-right": () => calls.push("right"), shortcuts: () => calls.push("shortcuts"),
    },
  };
  return { sessions, projects, calls, handlers };
}

test("workspace commands prioritize pending items and route archived tasks, role grids and individual terminals", async t => {
  const snapshot = await workspace(t);
  const { handlers, projects, sessions, calls } = navigation();
  const groups = workspaceCommands(snapshot, handlers);
  assert.deepEqual(groups.map(group => group.label), ["Waiting for input", "Projects", "Sessions / Tasks", "Roles & Panes", "Quick actions"]);
  const [waiting, project, tasks, terminals, actions] = groups;
  assert.deepEqual(waiting.options.map(row => row.name), ["Review-1"]);
  waiting.options[0].select();
  assert.deepEqual(sessions.pop(), { id: "session:demo", split: { kind: "instance", paneId: "pane:review" }, inspectorTab: "terminal", focus: "terminal" });
  project.options[0].select();
  assert.deepEqual(projects, ["project:troupe"]);
  tasks.options.find(row => row.name === "Review navigation")!.select();
  assert.deepEqual(sessions.pop(), { id: "session:demo", projectId: "project:troupe", view: "chat", split: null, managerTerminal: false });
  const archived = tasks.options.find(row => row.badge === "Archived")!;
  assert.equal(archived.detail, "Troupe");
  archived.select();
  assert.equal(sessions.at(-1)?.id, "session:archive");
  assert.equal(sessions.at(-1)?.view, "chat");
  terminals.options.find(row => row.name === "RD frontend")!.select();
  assert.deepEqual(sessions.pop()?.split, { kind: "role-grid", roleId: "role:rd", configOpen: false });
  terminals.options.find(row => row.name === "Review-2")!.select();
  assert.deepEqual(sessions.pop()?.split, { kind: "instance", paneId: "pane:other", configOpen: false });
  assert.ok(!terminals.options.some(row => row.name === "Retired"));
  actions.options.forEach(row => row.select());
  assert.deepEqual(calls, ["project", "task", "settings", "left", "right", "shortcuts"]);
});

test("command palette opens Settings Roles and excludes retired libraries", async t => {
  const snapshot = await workspace(t);
  const { handlers, calls } = navigation();
  handlers.actions.roles = () => calls.push("roles");
  const groups = workspaceCommands(snapshot, handlers);
  const entries = searchCommands(groups, "settings roles").flatMap(group => group.options);
  assert.deepEqual(entries.map(item => item.name), ["Settings: Roles"]);
  entries[0].select();
  assert.deepEqual(calls, ["roles"]);
  for (const query of ["templates", "organization"]) assert.deepEqual(searchCommands(groups, query), []);
});

test("workspace search ranks exact names above metadata, supports multiword fuzzy matches, and ignores unavailable actions", async t => {
  const snapshot = await workspace(t);
  const { handlers } = navigation();
  const groups = workspaceCommands(snapshot, handlers);
  assert.equal(searchCommands(groups, "TrOuPe")[0].label, "Projects");
  assert.equal(searchCommands(groups, "kbd shct")[0].options[0].name, "Keyboard shortcuts");
  assert.equal(searchCommands(groups, "ARCHIVED prev")[0].options[0].name, "Previous release");
  assert.deepEqual(searchCommands(groups, "unfindable"), []);
  const noActive = workspaceCommands({ ...snapshot, sessions: snapshot.sessions.filter(session => session.phase === "archived") },
    { ...handlers, actions: { settings: handlers.actions.settings } });
  assert.deepEqual(noActive.map(group => group.label), ["Projects", "Sessions / Tasks", "Quick actions"]);
  assert.deepEqual(noActive.at(-1)?.options.map(row => row.name), ["Settings"]);
});

test("palette keyboard navigation keeps focus on the combobox and exposes a real selected option before dispatch", async t => {
  const snapshot = await workspace(t);
  const { handlers, calls } = navigation();
  const host = document.body.appendChild(document.createElement("div"));
  const root = createRoot(host);
  t.after(() => act(() => { root.unmount(); host.remove(); }));
  function Example() {
    const [open, setOpen] = useState(false);
    return <><button onClick={() => setOpen(true)}>Search</button>
      {open && <CommandPalette {...handlers} snapshot={snapshot} onDismiss={() => setOpen(false)} />}</>;
  }
  await act(async () => root.render(<Example />));
  const trigger = host.querySelector("button")!;
  trigger.focus();
  await act(async () => trigger.click());
  const field = host.querySelector<HTMLInputElement>('[role="combobox"]')!;
  const list = document.getElementById(field.getAttribute("aria-controls")!)!;
  assert.equal(list.getAttribute("role"), "listbox");
  assert.equal(field.getAttribute("aria-expanded"), "true");
  assert.equal(document.activeElement, field);
  const active = () => {
    const option = document.getElementById(field.getAttribute("aria-activedescendant")!);
    assert.equal(option?.getAttribute("aria-selected"), "true");
    assert.equal(option?.getAttribute("role"), "option");
    assert.equal(list.querySelectorAll('[aria-selected="true"]').length, 1);
    return option!.textContent!;
  };
  const key = (name: string, modifiers: KeyboardEventInit = {}) => act(async () => {
    field.dispatchEvent(new window.KeyboardEvent("keydown", { key: name, ...modifiers, bubbles: true, cancelable: true }));
  });
  const search = (value: string) => act(async () => {
    Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value")!.set!.call(field, value);
    field.dispatchEvent(new window.Event("input", { bubbles: true }));
  });
  assert.match(active(), /^Review-1/);
  await key("ArrowDown");
  assert.equal(active(), "Troupe");
  for (const modifiers of [{ shiftKey: true }, { altKey: true }, { ctrlKey: true }, { metaKey: true }]) {
    await key("Home", modifiers);
    assert.equal(active(), "Troupe");
  }
  await key("Home");
  assert.match(active(), /^Review-1/);
  await key("ArrowUp");
  assert.equal(active(), "Keyboard shortcuts");
  await key("ArrowDown");
  assert.match(active(), /^Review-1/);
  await key("End");
  assert.equal(active(), "Keyboard shortcuts");
  await search("no-such-entry-93876");
  assert.ok(!field.hasAttribute("aria-activedescendant"));
  assert.equal(host.querySelector('[role="status"]')?.textContent, "No matches found.");
  await key("Enter");
  assert.ok(field.isConnected);
  await search("sttgs");
  assert.equal(active(), "Settings");
  await key("Enter", { isComposing: true });
  assert.deepEqual(calls, []);
  await key("Enter");
  assert.deepEqual(calls, ["settings"]);
  assert.equal(host.querySelector("dialog"), null);
  assert.equal(document.activeElement, trigger);
  await act(async () => trigger.click());
  const reset = host.querySelector<HTMLInputElement>('[role="combobox"]')!;
  assert.equal(reset.value, "");
  await act(async () => reset.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true })));
  assert.equal(host.querySelector("dialog"), null);
  assert.equal(document.activeElement, trigger);
});

test("a closed Project, its archives, waiting items and panes never enter command results", async t => {
  const snapshot = await workspace(t);
  const project = snapshot.projects[0];
  const { handlers } = navigation();
  const groups = workspaceCommands({ ...snapshot, projects: [
    { ...project, closed: true }, { ...project, id: "project:next", config: { ...project.config, name: "Next" } },
  ] }, handlers);
  assert.deepEqual(groups.map(group => group.label), ["Projects", "Quick actions"]);
  assert.deepEqual(groups[0].options.map(option => option.name), ["Next"]);
  assert.deepEqual(searchCommands(groups, "previous release"), []);
});
