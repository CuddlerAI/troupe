import "./dom";
import assert from "node:assert/strict";
import test, { type TestContext } from "node:test";
import { act } from "react";
import type { ProjectTerminal, ProjectTerminalRoot } from "../src/generated/contract";
import type { StreamEvents } from "../src/ipc-types";
import { TerminalPool, type PaneTarget } from "../src/terminal-pool";
import type { Terminals } from "../src/terminal-view";
import { FakeRpcError } from "./fake-control";
import { sessionScenario } from "./session-scenario";
import { button, openWorkspace, press } from "./workspace-dom";

const primary: ProjectTerminalRoot = { id: "project:machine:primary", kind: "project", label: "Main",
  path: "/repo", machineId: "machine:primary", available: true };
const backup: ProjectTerminalRoot = { ...primary, id: "project:machine:backup", label: "Worker",
  path: "/worker", machineId: "machine:backup" };
const checkout: ProjectTerminalRoot = { ...primary, id: "agent:rd", kind: "worktree", label: "RD", path: "/rd" };

function fixture(roots = [primary, checkout]) {
  const task = sessionScenario();
  const { control, projectId } = task;
  const session = task.update({ name: "First task" });
  const items = new Map<string, ProjectTerminal>();
  let n = 0;
  function save(id: string, root = primary, project = projectId) {
    const row = { id, name: "shell " + id.split(":")[1], projectId: project, machineId: root.machineId, createdAt: id,
      rootId: root.id, cwd: root.path, terminal: { machineId: root.machineId, hcTerminalId: "t" + ++n } };
    items.set(id, row);
    control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "projectTerminal", value: row } } });
    return row;
  }
  control.handle("projectTerminal.roots", () => ({ roots, defaultRootId: primary.id }));
  control.handle("projectTerminal.create", input => save("pterm:" + (n + 1), roots.find(r => r.id === input.rootId), input.projectId));
  control.handle("projectTerminal.restart", input => save(input.id, roots.find(r => r.id === (input.rootId ?? items.get(input.id)?.rootId))));
  control.handle("projectTerminal.close", ({ id }) => {
    items.delete(id);
    control.emit({ kind: "domainChanged", change: { operation: "delete", key: { resource: "projectTerminal", id } } });
    return null;
  });
  const attached: PaneTarget[] = [];
  const focused: string[] = [];
  const streams = new Map<string, StreamEvents>();
  const cleared: string[] = [];
  const pool = new TerminalPool({
    screen: terminal => ({ write() {}, resize() {}, accelerate() {}, dispose() {}, clear() { cleared.push(terminal.target.paneId); } }),
    attach(target, _cols, _rows, _history, events) {
      streams.set(target.paneId, events);
      attached.push(target);
      return { input() {}, resize() {}, focus() {}, credit() {}, resync() {}, close() {} };
    },
  });
  function machine(id = primary.machineId, connection: "online" | "offline" = "online") {
    control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "machine", value: {
      id, config: { name: id, canSleep: false }, connection, cliHealth: [], toolHealth: [],
      address: { kind: "ssh", host: "host" }, setup: { kind: "ready" }, hcVersionStatus: "supported",
    } } } });
  }
  async function open(t: TestContext, startOnRoles = false) {
    const projectTerminals: Terminals = { pool, storage: window.localStorage, focus(terminal) {
        focused.push(terminal.target.paneId);
        document.querySelector<HTMLTextAreaElement>(".project-terminal textarea")?.focus();
      },
      mount(terminal, container) {
        const input = container.appendChild(document.createElement("textarea"));
        input.className = "xterm";
        terminal.fitted(80, 24);
        return () => input.remove();
      } };
    const { view, client } = await openWorkspace(t, control, undefined, session.id, { projectTerminals });
    await press(view, "Show right sidebar");
    if (!startOnRoles) await press(view.querySelector(".right-sidebar-bar")!, "Terminal");
    return { view, client, focused };
  }
  const calls = (method: string) => control.requests.filter(r => r.method === "projectTerminal." + method).map(r => r.params.input);
  return { task, control, open, items, session, projectId, save, pool, calls, attached, cleared, streams, machine };
}

test("Terminal opens a focused shell, switches roots, restarts exited shells and releases deleted buffers", async t => {
  const f = fixture();
  const { view, focused } = await f.open(t);
  assert.deepEqual(f.calls("roots"), [{ sessionId: f.session.id, projectId: f.projectId }]);
  assert.equal(f.calls("create").length, 1);
  assert.deepEqual(f.attached, [{ paneId: "pterm:1", label: "troupe-project-terminal", hcMachineId: null, hcTerminalId: "t1" }]);
  const first = f.pool.terminal("pterm:1")!;
  assert.deepEqual(focused, ["pterm:1"]);
  t.mock.getter(globalThis, "navigator", () => window.navigator);
  const copied = t.mock.method(window.navigator.clipboard, "writeText", async () => {});
  await press(view.querySelector(".project-terminal")!, "Copy path");
  assert.deepEqual(copied.mock.calls.at(-1)?.arguments, [primary.path]);
  await press(view, "Clear terminal");
  assert.deepEqual(f.cleared, ["pterm:1"]);
  await press(view, "New project shell");
  assert.equal(button(view, "shell 2").getAttribute("aria-selected"), "true");
  await press(view, "shell 1");
  const select = view.querySelector<HTMLSelectElement>('select[aria-label="Terminal working directory"]')!;
  await act(async () => { select.value = checkout.id; select.dispatchEvent(new window.Event("change", { bubbles: true })); });
  assert.deepEqual(f.calls("restart"), [{ id: "pterm:1", sessionId: f.session.id, rootId: checkout.id }]);
  assert.notEqual(f.pool.terminal("pterm:1"), first);
  await act(async () => f.streams.get("pterm:1")!.closed({ reason: "exited", exitCode: 17 }));
  assert.match(view.textContent!, /Process exited \(code 17\)/);
  await press(view, "Restart");
  assert.equal(f.calls("restart").length, 2);
  await press(view, "Close shell 1");
  assert.equal(f.pool.terminal("pterm:1"), undefined);
  assert.equal(f.pool.terminal("pterm:2")?.tier, "visible");
  await press(view, "Close shell 2");
  assert.equal(f.items.size, 0, "Closing the last tab must not immediately recreate a shell");
});

test("Project terminal tabs survive Roles and Session changes, enforce the limit and isolate other Projects", async t => {
  const f = fixture();
  f.control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "session",
    value: { ...f.session, id: "session:two", name: "Second task", managerShortId: "def" } } } });
  for (let i = 1; i <= 8; i++) f.save("pterm:" + i);
  f.save("pterm:other", primary, "project:other");
  const { view } = await f.open(t);
  assert.equal(view.querySelectorAll(".project-terminal .browser-tab-item").length, 8);
  assert.ok(button(view, "New project shell").disabled);
  assert.match(button(view, "New project shell").title, /8/);
  await press(view, "shell 4");
  const screen = f.pool.terminal("pterm:4");
  await press(view.querySelector(".right-sidebar-bar")!, "Roles");
  assert.equal(screen?.tier, "hot");
  await press(view.querySelector(".right-sidebar-bar")!, "Terminal");
  await press(view.querySelector("aside.sidebar")!, /Second task/);
  assert.equal(button(view, "shell 4").getAttribute("aria-selected"), "true");
  assert.equal(f.pool.terminal("pterm:4"), screen);
  assert.deepEqual(f.calls("roots").at(-1), { projectId: f.projectId, sessionId: "session:two" });
  assert.equal(f.calls("create").length, 0);
});

test("an offline Machine offers a registered fallback without replacing the offline shell", async t => {
  const f = fixture([{ ...primary, available: false }, backup]);
  f.save("pterm:1");
  const { view } = await f.open(t);
  assert.equal(f.calls("create").length, 0);
  await press(view, /Open on /);
  assert.deepEqual(f.calls("create"), [{ projectId: f.projectId, sessionId: f.session.id, rootId: backup.id }]);
  assert.equal(f.items.size, 2);
  assert.equal(button(view, "shell 2").getAttribute("aria-selected"), "true");
});

test("no online root waits for Retry and a failed restart preserves the live screen", async t => {
  const roots = [{ ...primary, available: false }];
  const f = fixture(roots);
  const { view } = await f.open(t);
  assert.equal(f.calls("create").length, 0);
  roots[0].available = true;
  await press(view, "Retry");
  assert.equal(f.calls("create").length, 1);
  const screen = f.pool.terminal("pterm:1");
  f.control.handle("projectTerminal.restart", () => { throw new FakeRpcError("offline", -32602); });
  await press(view, "Restart shell");
  assert.equal(f.pool.terminal("pterm:1"), screen);
  assert.equal(f.items.size, 1);
  assert.ok(view.querySelector(".project-terminal [role=alert]"));
});

test("a late root probe after switching away cannot create a shell", async t => {
  const f = fixture();
  const release = f.control.hold("projectTerminal.roots");
  const { view } = await f.open(t);
  assert.equal(f.calls("roots").length, 1);
  await press(view.querySelector(".right-sidebar-bar")!, "Roles");
  await act(async () => release());
  assert.equal(f.calls("create").length, 0);
});

test("reopening Terminal while create is pending does not duplicate the first shell", async t => {
  const f = fixture([{ ...primary, available: false }, backup]);
  f.control.handle("projectTerminal.create", () => ({ id: "pterm:1", projectId: f.projectId, name: "shell 1",
    machineId: backup.machineId, cwd: backup.path, createdAt: "now" }));
  const release = f.control.hold("projectTerminal.create");
  const { view } = await f.open(t);
  await press(view.querySelector(".right-sidebar-bar")!, "Roles");
  await press(view.querySelector(".right-sidebar-bar")!, "Terminal");
  assert.equal(f.items.size, 0);
  await act(async () => { f.save("pterm:1", backup); release(); });
  assert.ok(!button(view, "New project shell").disabled);
  assert.deepEqual(f.calls("create"), [{ projectId: f.projectId, sessionId: f.session.id, rootId: backup.id }]);
});

test("archiving keeps a Project shell available, closing the Project releases its buffer and prevents launches", async t => {
  const f = fixture();
  f.task.update({ phase: "archived" });
  const { view, client } = await f.open(t);
  assert.equal(f.calls("create").length, 1);
  const project = client.store.getState().snapshot.projects[0];
  await act(async () => f.control.emit({ kind: "domainChanged", change: { operation: "upsert",
    entity: { resource: "project", value: { ...project, closed: true } } } }));
  assert.equal(f.pool.terminal("pterm:1"), undefined);
  await act(async () => view.querySelector<HTMLButtonElement>(".closed-project-row")!.click());
  await press(view.querySelector("aside.sidebar")!, /First task/);
  if (!view.querySelector(".right-sidebar")) await press(view, "Show right sidebar");
  await press(view.querySelector(".right-sidebar-bar")!, "Terminal");
  assert.match(view.querySelector(".project-terminal")!.textContent!, /project is closed/i);
  assert.equal(view.querySelector('[aria-label="New project shell"]'), null);
  assert.equal(f.calls("create").length, 1);
});

test("switching Projects discards the old directory probe before starting the first shell", async t => {
  const f = fixture();
  const release = f.control.hold("projectTerminal.roots");
  const { view, client } = await f.open(t);
  const { projects, managers } = client.store.getState().snapshot;
  const projectId = "project:other";
  const managerId = "manager:other";
  await act(async () => {
    f.control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "project",
      value: { ...projects[0], id: projectId, config: { ...projects[0].config, name: "Other project" } } } } });
    f.control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "manager",
      value: { ...managers[0], id: managerId, projectId } } } });
    f.control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "session",
      value: { ...f.session, id: "session:other", name: "Other task", managerId, teamId: "" } } } });
  });
  await press(view.querySelector("aside.sidebar")!, "Focus project: Other project");
  assert.equal(view.querySelector(".topbar-task")?.textContent, "Other task");
  await act(async () => release());
  assert.deepEqual(f.calls("create"), [{ projectId, sessionId: "session:other", rootId: primary.id }]);
  assert.equal(button(view, "shell 1").getAttribute("aria-selected"), "true");
});

test("a late restart response never steals focus from a more recent tab selection", async t => {
  const f = fixture();
  f.save("pterm:1");
  f.save("pterm:2");
  const { view } = await f.open(t);
  const release = f.control.hold("projectTerminal.restart");
  await press(view, "Restart shell");
  await press(view, "shell 2");
  await act(async () => release());
  assert.equal(button(view, "shell 2").getAttribute("aria-selected"), "true");
  assert.equal(f.pool.terminal("pterm:2")?.tier, "visible");
});

test("closing the last shell keeps the Project empty across Machine and Session updates", async t => {
  const f = fixture();
  const { view } = await f.open(t);
  await press(view, "Close shell 1");
  await act(async () => f.machine());
  await act(async () => { f.task.start(); });
  assert.equal(f.calls("create").length, 1);
  assert.equal(f.items.size, 0);
  assert.match(view.querySelector(".project-terminal")!.textContent!, /No open shells/);
});

test("root refresh ignores unrelated Machines and keeps current options during a linked Machine change", async t => {
  const f = fixture();
  const { view } = await f.open(t);
  await act(async () => f.machine("machine:unrelated"));
  assert.equal(f.calls("roots").length, 1);
  const release = f.control.hold("projectTerminal.roots");
  await act(async () => f.machine());
  assert.equal(f.calls("roots").length, 2);
  const select = view.querySelector<HTMLSelectElement>(".project-terminal select")!;
  assert.equal(select.options.length, 2);
  assert.equal(select.disabled, false);
  await act(async () => release());
});

test("an in-flight create still selects the new shell after a Machine update", async t => {
  const f = fixture();
  const { view } = await f.open(t);
  const release = f.control.hold("projectTerminal.create");
  await press(view, "New project shell");
  await act(async () => f.machine());
  await act(async () => release());
  assert.equal(button(view, "shell 2").getAttribute("aria-selected"), "true");
});

for (const [method, label] of [["projectTerminal.create", "New project shell"],
  ["projectTerminal.restart", "Restart shell"], ["projectTerminal.close", "Close shell 1"]] as const) {
  test(method + " keeps its error through Session changes and background refreshes", async t => {
    const f = fixture();
    const { view } = await f.open(t);
    f.control.handle(method, () => { throw new FakeRpcError("offline", -32602); });
    const release = f.control.hold(method);
    await press(view, label);
    await act(async () => { f.task.start(); });
    await act(async () => release());
    assert.ok(view.querySelector(".project-terminal [role=alert]"));
    await act(async () => f.machine());
    assert.ok(view.querySelector(".project-terminal [role=alert]"));
    assert.equal(f.items.size, 1);
  });
}

test("a closed stream on an offline Machine shows one consistent exited state", async t => {
  const f = fixture([{ ...primary, available: false }, backup]);
  f.save("pterm:1");
  const { view } = await f.open(t);
  await act(async () => f.streams.get("pterm:1")!.closed({ reason: "exited", exitCode: 17 }));
  assert.equal(button(view, "shell 1").getAttribute("aria-description"), "Exited");
  assert.match(view.querySelector(".shell-recovery")!.textContent!, /Process exited \(code 17\)/);
});

async function arrow(from: HTMLElement, key: "ArrowRight" | "ArrowLeft", to: HTMLElement) {
  assert.equal(document.activeElement === from, true, "Start each arrow on the previously focused tab");
  await act(async () => { from.dispatchEvent(new window.KeyboardEvent("keydown", { key, bubbles: true, cancelable: true })); });
  assert.equal(to.getAttribute("aria-selected"), "true");
  assert.equal(document.activeElement === to, true, "Keep keyboard focus on the selected tab");
}

test("Project shell arrows keep focus in the tablist across consecutive changes", async t => {
  const f = fixture();
  for (let i = 1; i <= 3; i++) f.save("pterm:" + i);
  const { view, focused } = await f.open(t);
  const tabs = view.querySelector(".project-terminal [role=tablist]")!;
  const [first, second, third] = [1, 2, 3].map(i => button(tabs, "shell " + i));
  first.focus();
  await arrow(first, "ArrowRight", second);
  await arrow(second, "ArrowRight", third);
  await arrow(third, "ArrowLeft", second);
  await arrow(second, "ArrowLeft", first);
  assert.deepEqual(focused, ["pterm:1"]);
  second.focus();
  await press(tabs, "shell 2");
  assert.equal(document.activeElement?.className, "xterm");
});

test("right sidebar arrows move from Roles through a live Project shell to Browser without stealing focus", async t => {
  const f = fixture();
  f.save("pterm:1");
  const { view, focused } = await f.open(t, true);
  const tabs = view.querySelector(".right-sidebar-bar")!;
  const roles = button(tabs, "Roles");
  const terminal = button(tabs, "Terminal");
  roles.focus();
  await arrow(roles, "ArrowRight", terminal);
  assert.equal(f.pool.terminal("pterm:1")?.tier, "visible");
  assert.deepEqual(focused, []);
  await arrow(terminal, "ArrowRight", button(tabs, "Browser"));
});

test("Find is attached to the focused Project Terminal and switching shells releases it", async t => {
  const f = fixture();
  const { view } = await f.open(t);
  const input = view.querySelector<HTMLElement>(".project-terminal .xterm")!;
  const key = () => input.dispatchEvent(new window.KeyboardEvent("keydown", { ctrlKey: true, key: "f", bubbles: true, cancelable: true }));
  await act(async () => { key(); });
  const find = () => view.querySelector('.project-terminal .pane-screen [placeholder="Find in terminal"]');
  assert.ok(find());
  assert.equal(document.activeElement, find());
  await press(view, "Close find");
  assert.equal(document.activeElement, input);
  await act(async () => { key(); });
  await press(view, "New project shell");
  assert.equal(find(), null);
});
