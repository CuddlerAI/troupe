import { page } from "./dom";
import assert from "node:assert/strict";
import test, { type TestContext } from "node:test";
import { act, useSyncExternalStore } from "react";
import { createRoot } from "react-dom/client";
import { ControlClient } from "../src/control-client";
import type { Entity, Layout, Machine, Pane } from "../src/generated/contract";
import { SessionWorkspace } from "../src/session-workspace";
import { TerminalPool } from "../src/terminal-pool";
import { WorktreeTerminals, type Terminals } from "../src/terminal-view";
import { answerConfirmation, confirmationDialog } from "./confirm-dialog";
import { FakeRpcError } from "./fake-control";
import { pane, scenario } from "./terminal-scenario";

function terminals(): Terminals & { saved: Map<string, string> } {
  const saved = new Map<string, string>();
  const transport = { input() {}, resize() {}, focus() {}, credit() {}, resync() {}, close() {} };
  return {
    saved, mount: () => () => {}, focus() {},
    pool: new TerminalPool({ screen: () => ({ write() {}, resize() {}, accelerate() {}, dispose() {} }), attach: () => transport }),
    storage: { getItem: key => saved.get(key) ?? null, setItem: (key, value) => { saved.set(key, value); } },
  };
}

async function open(t: TestContext, control: ReturnType<typeof scenario>["control"], id: string) {
  const client = new ControlClient(control.open, id, 5);
  t.after(() => act(async () => client.stop()));
  client.start();
  await control.until(() => client.store.getState().status === "connected");
  return client;
}

async function mount(t: TestContext, element: React.ReactNode) {
  const container = page.document.createElement("div") as unknown as HTMLElement;
  page.document.body.appendChild(container as never);
  const root = createRoot(container);
  t.after(() => act(() => root.unmount()));
  await act(async () => root.render(element));
  return container;
}

function Split({ client, view }: { client: ControlClient; view: Terminals }) {
  const { snapshot } = useSyncExternalStore(client.store.subscribe, client.store.getState);
  return <WorktreeTerminals client={client} worktree={snapshot.worktrees[0]} project={snapshot.projects[0]} panes={snapshot.panes} machines={snapshot.machines} roles={snapshot.roles} terminals={view} />;
}

function Workspace({ client, view }: { client: ControlClient; view: Terminals }) {
  const state = useSyncExternalStore(client.store.subscribe, client.store.getState);
  return <SessionWorkspace initialSessionId="session:demo" client={client} {...state} unsentMessages={{}} readTerminal={async () => ""} readManagerTerminal={async () => ""} terminals={view} />;
}

test("Resize locally during drag, save once on release, sync peers and keep zoom local", async t => {
  const { control, begin } = scenario();
  const saves: Layout[] = [];
  control.handle("worktree.update", ({ id, config }) => {
    saves.push(config.layout!);
    const value = { ...a.store.getState().snapshot.worktrees.find(worktree => worktree.id === id)!, layout: config.layout };
    control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "worktree", value } } });
    return value;
  });
  const a = await open(t, control, "desktop-a");
  const b = await open(t, control, "desktop-b");
  begin(a);
  await control.until(() => !!a.store.getState().snapshot.worktrees[0].layout && !!b.store.getState().snapshot.worktrees[0].layout);
  const view = terminals();
  const container = await mount(t, <Split client={a} view={view} />);
  const other = await mount(t, <Split client={b} view={terminals()} />);
  const divider = () => container.querySelector("[role=separator]")!;
  divider().parentElement!.getBoundingClientRect = () => ({ left: 0, top: 0, width: 1000, height: 500 }) as DOMRect;
  const pointer = (type: string, clientX: number) => new page.PointerEvent(type, { bubbles: true, cancelable: true, clientX, clientY: 10 });

  await act(async () => { divider().dispatchEvent(pointer("pointerdown", 500) as unknown as Event); });
  await act(async () => { page.dispatchEvent(pointer("pointermove", 300)); });
  assert.equal(divider().getAttribute("aria-valuenow"), "30");
  assert.equal(saves.length, 0);
  assert.equal(other.querySelector("[role=separator]")!.getAttribute("aria-valuenow"), "50");

  await act(async () => {
    page.dispatchEvent(pointer("pointerup", 300));
    await control.until(() => [a, b].every(client => (client.store.getState().snapshot.worktrees[0].layout as { ratio?: number }).ratio === 0.3));
  });
  assert.equal(saves.length, 1);
  assert.equal((saves[0] as { ratio: number }).ratio, 0.3);
  assert.equal(other.querySelector("[role=separator]")!.getAttribute("aria-valuenow"), "30");

  const zoom = [...container.querySelectorAll("button")].find(button => button.textContent === "Zoom")!;
  await act(async () => { zoom.dispatchEvent(new page.MouseEvent("click", { bubbles: true }) as unknown as Event); });
  assert.equal(container.querySelectorAll(".pane-leaf").length, 1);
  assert.equal(other.querySelectorAll(".pane-leaf").length, 2);
  assert.equal(saves.length, 1);
  assert.deepEqual(JSON.parse(view.saved.get("troupe.terminals.wt:demo")!), { zoomed: "pane:rd", selected: "pane:rd" });
});

test("Release cached terminals immediately after Worktree archival", async t => {
  const { control, begin } = scenario();
  const a = await open(t, control, "desktop-a");
  begin(a);
  await control.until(() => !!a.store.getState().snapshot.worktrees[0].layout);
  const view = terminals();
  view.pool.show("wt:demo", [{ paneId: "pane:rd", hcMachineId: null, hcTerminalId: "primary/t3" }]);
  view.pool.conceal("wt:demo");
  await mount(t, <Workspace client={a} view={view} />);
  assert.ok(view.pool.terminal("pane:rd"));
  await act(async () => {
    await a.call("worktree.withdraw", { id: "wt:demo" });
    await control.until(() => a.store.getState().snapshot.worktrees[0].archiveProgress.status === "completed");
  });
  assert.ok(!view.pool.terminal("pane:rd"));
});

test("Select a Role instance to open the terminal split and collapse the right sidebar", async t => {
  const { control, begin } = scenario();
  const a = await open(t, control, "desktop-a");
  begin(a);
  upsert(control, { resource: "pane", value: { ...pane("pane:rd", "rd", "primary/t3"), role: { roleId: "role:rd", agent: "rd" } } });
  await control.until(() => !!a.store.getState().snapshot.worktrees[0].layout && !!a.store.getState().snapshot.panes.find(p => p.role));
  const view = terminals();
  const container = await mount(t, <Workspace client={a} view={view} />);
  assert.equal(container.querySelectorAll(".right-split").length, 0);
  await press(container.querySelector<HTMLButtonElement>('[aria-label="Toggle Workspace team"]')!);
  const inst = container.querySelector<HTMLButtonElement>("button[title^='rd ·']")!;
  await act(async () => { inst.click(); });
  assert.equal(container.querySelectorAll('.right-split[aria-label="Pane rd"]').length, 1);
  const close = container.querySelector<HTMLButtonElement>('[aria-label="Hide right sidebar"]')!;
  await act(async () => { close.click(); });
  assert.equal(container.querySelectorAll(".right-split").length, 0);
});

const upsert = (control: ReturnType<typeof scenario>["control"], entity: Entity) =>
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity } });
const buttons = (view: HTMLElement, text: string) =>
  [...view.querySelectorAll<HTMLButtonElement>("button")].filter(button => button.textContent === text);
const press = (button: HTMLButtonElement) => act(async () => { button.click(); });
async function choose(select: HTMLSelectElement, value: string) {
  await act(async () => {
    select.value = value;
    select.dispatchEvent(new page.Event("change", { bubbles: true }) as never);
  });
}
async function until(view: HTMLElement, condition: () => boolean) {
  const deadline = Date.now() + 5000;
  for (;;) {
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 5)); });
    if (condition()) return;
    if (Date.now() > deadline) throw Error("Timed out waiting for UI: " + view.textContent);
  }
}
const reviewer = { id: "role:reviewer", config: { name: "Reviewer", instructions: "", writesCode: false } };

test("Add role and Split shell each call pane.create once and identify the failed step", async t => {
  const { control, begin } = scenario();
  const created: unknown[] = [];
  control.handle("pane.create", input => {
    created.push(input);
    if (input.role === null) throw new FakeRpcError("Worktree not prepared yet", -32602);
    return pane("pane:reviewer", "reviewer", null);
  });
  const a = await open(t, control, "desktop-a");
  begin(a);
  upsert(control, { resource: "role", value: reviewer });
  await control.until(() => !!a.store.getState().snapshot.worktrees[0].layout && a.store.getState().snapshot.roles.length === 1);
  const view = await mount(t, <Split client={a} view={terminals()} />);
  const select = view.querySelector<HTMLSelectElement>("select[aria-label='Role to add']")!;
  assert.deepEqual([...select.options].map(option => option.textContent), ["Select role", "RD frontend", "Reviewer"]);
  assert.equal(buttons(view, "Add role")[0].disabled, true);
  await choose(select, "role:reviewer");
  await press(buttons(view, "Add role")[0]);
  await until(view, () => created.length === 1 && !buttons(view, "Add role")[0].disabled);
  assert.equal(view.querySelectorAll("[role=alert]").length, 0);
  await press(buttons(view, "Split shell")[0]);
  await until(view, () => !!view.querySelector("[role=alert]"));
  assert.equal(view.querySelector("[role=alert]")!.textContent, "Failed to split shell: Worktree not prepared yet");
  assert.deepEqual(created, [
    { worktreeId: "wt:demo", role: "role:reviewer", name: "", machineId: null },
    { worktreeId: "wt:demo", role: null, name: "", machineId: null },
  ]);
  await act(async () => { await a.call("worktree.withdraw", { id: "wt:demo" }); });
  await until(view, () => view.querySelectorAll("[role=toolbar]").length === 0);
});

test("Handoff panel confirms working Pane Role changes and retries with confirmWorking", async t => {
  const { control, begin } = scenario();
  const working: Pane = { ...pane("pane:rd", "rd", "primary/t3"), role: { roleId: "role:rd", agent: "rd" }, state: { kind: "known", activity: { kind: "working" } } };
  const changes: unknown[] = [];
  control.handle("pane.changeRole", input => {
    changes.push(input);
    if (!input.confirmWorking) {
      const reason = "rd is working. Changing Role will stop it.";
      throw new FakeRpcError(reason, 1003, { target: { resource: "pane", id: input.paneId }, reason });
    }
    const next: Pane = { ...pane("pane:reviewer", "reviewer", null), role: { roleId: "role:reviewer", agent: "reviewer" } };
    upsert(control, { resource: "pane", value: { ...working, state: { kind: "closed" }, terminal: null } });
    upsert(control, { resource: "pane", value: next });
    return { replacedPaneId: input.paneId, pane: next, layout: { kind: "leaf", paneId: next.id } };
  });
  const a = await open(t, control, "desktop-a");
  begin(a);
  upsert(control, { resource: "pane", value: working });
  upsert(control, { resource: "role", value: reviewer });
  await control.until(() => a.store.getState().snapshot.roles.length === 1 && a.store.getState().snapshot.panes.some(p => p.role));
  const view = await mount(t, <Workspace client={a} view={terminals()} />);
  await press(view.querySelector<HTMLButtonElement>('[aria-label="Toggle Workspace team"]')!);
  await press(view.querySelector<HTMLButtonElement>("button[title^='rd ·']")!);
  await press(buttons(view, "Handoff")[0]);
  const select = view.querySelector<HTMLSelectElement>("select[aria-label='Change role for rd']")!;
  await choose(select, "role:reviewer");
  await press(buttons(view, "Change role")[0]);
  assert.match(confirmationDialog().textContent!, /Reassigning rd will stop its running CLI process/);
  await answerConfirmation(false);
  assert.deepEqual(changes, [{ paneId: "pane:rd", roleId: "role:reviewer" }]);
  assert.equal(select.value, "role:reviewer");
  await press(buttons(view, "Change role")[0]);
  await answerConfirmation(true);
  await until(view, () => changes.length === 3);
  assert.deepEqual(changes, [
    { paneId: "pane:rd", roleId: "role:reviewer" },
    { paneId: "pane:rd", roleId: "role:reviewer" },
    { paneId: "pane:rd", roleId: "role:reviewer", confirmWorking: true },
  ]);
});

test("Confirm working Role closure and allow retry after cancel", async t => {
  const { control, begin } = scenario();
  const requests: boolean[] = [];
  control.handle("pane.close", input => {
    requests.push(input.confirmWorking);
    if (!input.confirmWorking) throw new FakeRpcError("rd is working", 1003);
    return null;
  });
  const client = await open(t, control, "desktop-close");
  begin(client);
  upsert(control, { resource: "pane", value: { ...pane("pane:rd", "rd", "primary/t3"),
    role: { roleId: "role:rd", agent: "rd" }, state: { kind: "known", activity: { kind: "working" } } } });
  await control.until(() => !!client.store.getState().snapshot.panes.find(p => p.role));
  const container = await mount(t, <Split client={client} view={terminals()} />);
  const close = buttons(container, "Close pane")[0];
  assert.ok(close);
  await press(close);
  assert.match(confirmationDialog().textContent!, /Closing rd will stop its running CLI process/);
  await answerConfirmation(false);
  assert.deepEqual(requests, [false]);
  await press(close);
  await answerConfirmation(true);
  await until(container, () => requests.length === 3);
  assert.deepEqual(requests, [false, false, true]);
});

for (const lastScreen of ["last screen output\ndelivered", undefined]) {
  test(lastScreen ? "Expand replaced Pane to read final screen" : "Explain missing final screens when expanding old Panes", async t => {
    const { control, begin } = scenario();
    const client = await open(t, control, "desktop-a");
    begin(client);
    const replaced = { ...pane("pane:old", "Previous RD", null), state: { kind: "closed" } as const, lastScreen };
    upsert(control, { resource: "pane", value: replaced });
    await control.until(() => client.store.getState().snapshot.panes.some(item => item.id === replaced.id));
    const view = await mount(t, <Split client={client} view={terminals()} />);
    const summary = [...view.querySelectorAll("summary")].find(el => el.textContent === "Previous RD · Closed");
    assert.ok(summary);
    const details = summary.closest("details")!;
    assert.equal(details.open, false);
    summary.click();
    assert.equal(details.open, true);
    assert.equal(details.querySelector("pre")?.textContent, lastScreen ?? "Terminal unavailable; no saved screen");
  });
}

async function moveStage(t: TestContext, controlMachineId?: string) {
  const { control, begin } = scenario();
  control.controlMachineId = controlMachineId;
  const a = await open(t, control, "desktop-a");
  begin(a);
  await control.until(() => !!a.store.getState().snapshot.worktrees[0].layout);
  const machine = (id: string, name: string, connection: Machine["connection"]): Machine => ({ id, config: { name, canSleep: false, profileId: null },
    address: { kind: "ssh", host: name }, hcMachineId: name, hcVersion: "0.1.22", hcVersionStatus: "supported", setup: { kind: "ready" },
    connection, cliHealth: [], toolHealth: [] });
  for (const value of [machine("machine:primary", "primary", "online"), machine("machine:spare", "spare", "online"),
    machine("machine:laptop", "laptop", "offline"), machine("machine:lab", "lab", "online")]) upsert(control, { resource: "machine", value });
  upsert(control, { resource: "cliProfile", value: { id: "profile:spare", config: { name: "Spare", cli: "codex",
    flags: [], model: "preview", machineId: "machine:spare" } } });
  const project = a.store.getState().snapshot.projects[0];
  upsert(control, { resource: "project", value: { ...project, config: { ...project.config, repositories: [
    { machineId: "machine:primary", path: "/repo" }, { machineId: "machine:spare", path: "/repo" }, { machineId: "machine:laptop", path: "/repo" }] } } });
  upsert(control, { resource: "role", value: { id: "role:reviewer", config: { name: "Reviewer", instructions: "", writesCode: false } } });
  const reviewerPane: Pane = { ...pane("pane:reviewer", "reviewer", "primary/t5"), role: { roleId: "role:reviewer", agent: "reviewer" },
    state: { kind: "known", activity: { kind: "idle" } } };
  upsert(control, { resource: "pane", value: { ...pane("pane:rd", "rd", "primary/t3"), role: { roleId: "role:rd", agent: "rd" } } });
  upsert(control, { resource: "pane", value: reviewerPane });
  await a.call("worktree.update", { id: "wt:demo", config: { name: "feature", layout: { kind: "split", direction: "horizontal", ratio: 0.5,
    first: { kind: "leaf", paneId: "pane:rd" }, second: { kind: "leaf", paneId: "pane:reviewer" } } } });
  await control.until(() => a.store.getState().snapshot.machines.length === 4 && a.store.getState().snapshot.panes.length === 3);
  const container = await mount(t, <Split client={a} view={terminals()} />);
  const leaf = (name: string) => container.querySelector<HTMLElement>(`[aria-label="Pane ${name}"]`)!;
  const entry = (name: string) => leaf(name).querySelector<HTMLButtonElement>(`[aria-label="Switch CLI Profile for ${name}"]`)!;
  const option = () => [...document.querySelectorAll<HTMLButtonElement>("[role=option]")].find(button => button.textContent!.includes("Spare"))!;
  return { control, a, reviewer: reviewerPane, container, leaf, entry, option };
}

test("archive freeze discards the Pane close confirmation when blocked preflight restores editing", async t => {
  const { control, a, container } = await moveStage(t);
  const worktree = a.store.getState().snapshot.worktrees[0];
  control.handle("pane.close", () => { throw new FakeRpcError("rd is working", 1003); });
  await press(buttons(container, "Close pane")[0]);
  confirmationDialog();
  await act(async () => upsert(control, { resource: "worktree", value: { ...worktree,
    archiveProgress: { status: "running", step: "preflight" } } }));
  assert.equal(buttons(container, "Close pane").length, 0);
  await act(async () => upsert(control, { resource: "worktree", value: { ...worktree,
    archiveProgress: { status: "blocked", step: "preflight", reason: "Check PRs", waitingMachineId: null } } }));
  assert.ok(buttons(container, "Close pane")[0]);
  assert.ok(!document.querySelector("dialog.confirm-dialog[open]"));
});

test("early abandonment locks Worktree terminal edits while retaining local zoom", async t => {
  const { control, a, reviewer, container, entry } = await moveStage(t);
  const { sessions, worktrees } = a.store.getState().snapshot;
  await act(async () => {
    upsert(control, { resource: "worktree", value: { ...worktrees[0], archiveProgress: {
      status: "blocked", step: "preflight", reason: "Check PRs", waitingMachineId: null,
    } } });
    upsert(control, { resource: "pane", value: { ...reviewer, automaticModel: false, state: {
      kind: "known", activity: { kind: "blocked", reason: "error", message: "Stopped", actions: ["resume", "relaunch", "nextLevel"] },
    } } });
  });
  assert.equal(entry(reviewer.name).disabled, false);
  assert.match(container.textContent!, /Return to auto/);
  assert.match(container.textContent!, /Swap/);
  const saves = () => control.requests.filter(r => r.method === "worktree.update").length;
  const before = saves();
  const divider = container.querySelector("[role=separator]")!;
  divider.parentElement!.getBoundingClientRect = () => new window.DOMRect(0, 0, 1000, 500);
  await act(async () => {
    divider.dispatchEvent(new window.PointerEvent("pointerdown", { bubbles: true, clientX: 500 }));
    window.dispatchEvent(new window.PointerEvent("pointermove", { clientX: 300 }));
  });
  assert.equal(divider.getAttribute("aria-valuenow"), "30");
  await act(async () => upsert(control, { resource: "session", value: { ...sessions[0], phase: "abandoning" } }));
  await act(async () => { window.dispatchEvent(new window.PointerEvent("pointerup")); });
  assert.equal(saves(), before);
  assert.equal(divider.getAttribute("aria-valuenow"), "50");
  assert.equal(entry(reviewer.name).disabled, true);
  assert.doesNotMatch(container.textContent!, /Add role|Split shell|Swap|Flip|Close pane|Return to auto|Resume|Relaunch|Next tier/);
  assert.equal(buttons(container, "Zoom").length, 2);
});

test("writer and reader headers select a CLI Profile by Machine", async t => {
  const { control, reviewer, leaf, entry, option } = await moveStage(t);
  control.handle("cliProfile.switch", () => null);
  for (const name of ["rd", reviewer.name]) {
    assert.equal(entry(name).textContent, "primary");
    await press(entry(name));
    assert.equal(entry(name).getAttribute("aria-expanded"), "true");
    await press(option());
    const request = control.requests.filter(r => r.method === "cliProfile.switch").at(-1)!;
    assert.deepEqual(request.params.input, { target: { kind: "pane", paneId: "pane:" + name }, profileId: "profile:spare" });
    assert.equal(leaf(name).querySelector("[role=alert]"), null);
  }
});

test("split Pane titles show the current CLI Profile once and keep its label without a switcher", async t => {
  const { control, a, reviewer, leaf, entry } = await moveStage(t);
  const currentProfileId = "profile:active";
  await act(async () => {
    upsert(control, { resource: "cliProfile", value: { id: currentProfileId, config: {
      name: "Active", cli: "codex", model: "gpt-6.3-astra", reasoning: "ultra", flags: [],
    } } });
    upsert(control, { resource: "pane", value: { ...reviewer, currentProfileId } });
    await control.until(() => a.store.getState().snapshot.panes.some(p => p.currentProfileId === currentProfileId));
  });
  assert.equal(entry(reviewer.name).querySelector(".model-id")?.textContent, "gpt-6.3-astra");
  assert.equal(entry(reviewer.name).querySelector(".tier-chip")?.textContent, "ultra");
  assert.equal(leaf(reviewer.name).querySelector(".pane-profile"), null);
  await act(async () => {
    upsert(control, { resource: "pane", value: { ...reviewer, currentProfileId, role: null } });
    await control.until(() => a.store.getState().snapshot.panes.some(p => p.id === reviewer.id && !p.role));
  });
  assert.equal(leaf(reviewer.name).querySelector(".pane-profile")?.textContent, "Active");
  const flaggedProfileId = "profile:flagged";
  await act(async () => {
    upsert(control, { resource: "cliProfile", value: { id: flaggedProfileId, config: {
      name: "Work · max", cli: "codex", model: "gpt-6.3-astra", reasoning: "max", flags: ["-p", "custom"],
    } } });
    upsert(control, { resource: "pane", value: { ...reviewer, currentProfileId: flaggedProfileId, role: null } });
    await control.until(() => a.store.getState().snapshot.panes.some(p => p.id === reviewer.id && p.currentProfileId === flaggedProfileId));
  });
  const badge = leaf(reviewer.name).querySelector<HTMLElement>(".pane-profile")!;
  assert.equal(badge.textContent, "Work · max · -p custom");
  assert.equal(badge.title, "Work · max · -p custom");
});

test("pane reports synchronization stages and a paused Handoff offers recovery on the source Machine", async t => {
  const { control, a, reviewer, leaf, entry } = await moveStage(t);
  const progress = { sourceMachineId: reviewer.machineId, targetMachineId: "machine:spare", targetProfileId: "profile:spare" };
  for (const [stage, label] of [
    ["syncRepository", "Synchronizing repository"], ["transferChanges", "Transferring changes"], ["verifyTarget", "Verifying target"],
    ["startTarget", "Starting target CLI"], ["cleanupSource", "Cleaning up source worktree"],
  ] as const) {
    await act(async () => {
      upsert(control, { resource: "pane", value: { ...reviewer, transferProgress: { ...progress, stage } } });
      await control.until(() => a.store.getState().snapshot.panes.find(p => p.id === reviewer.id)?.transferProgress?.stage === stage);
    });
    assert.match(leaf("reviewer").textContent!, new RegExp(label));
  }
  await act(async () => {
    upsert(control, { resource: "pane", value: { ...reviewer, transferProgress: { ...progress, stage: "transferChanges", pauseReason: "Dirty Git submodule" } } });
    await control.until(() => !!a.store.getState().snapshot.panes.find(p => p.id === reviewer.id)?.transferProgress?.pauseReason);
  });
  assert.ok(leaf("reviewer").textContent!.includes("Handoff paused · Dirty Git submodule"));
  control.handle("cliProfile.switch", () => null);
  await press(buttons(leaf("reviewer"), "Retry Handoff")[0]);
  assert.deepEqual(control.requests.filter(r => r.method === "cliProfile.switch").at(-1)?.params.input, {
    target: { kind: "pane", paneId: reviewer.id }, profileId: progress.targetProfileId });
  control.handle("pane.create", () => pane("pane:shell", "source", "source/terminal"));
  await press(buttons(leaf("reviewer"), "Open source terminal")[0]);
  assert.deepEqual(control.requests.filter(r => r.method === "pane.create").at(-1)?.params.input,
    { worktreeId: reviewer.worktreeId, role: null, machineId: reviewer.machineId, sourcePaneId: reviewer.id, name: "" });
  assert.equal(entry("reviewer").textContent, "primary");
});

test("machine badge identifies the control host and unregistered Machines", async t => {
  const local = "machine:control";
  const { control, a, reviewer, entry } = await moveStage(t, local);
  for (const [machineId, label] of [[local, "Control plane"], ["machine:other", "Unregistered machine machine:other"]]) {
    await act(async () => {
      upsert(control, { resource: "pane", value: { ...reviewer, machineId } });
      await control.until(() => a.store.getState().snapshot.panes.find(item => item.id === reviewer.id)!.machineId === machineId);
    });
    assert.equal(entry("reviewer").textContent, label);
  }
});

test("profile switch failures keep the source Machine visible", async t => {
  const { control, leaf, entry, option } = await moveStage(t);
  control.handle("cliProfile.switch", () => { throw new FakeRpcError("CLI Profile unavailable", -32602); });
  await press(entry("reviewer"));
  await press(option());
  assert.equal(leaf("reviewer").querySelector("[role=alert]")?.textContent, "CLI Profile unavailable");
  assert.equal(entry("reviewer").textContent, "primary");
});
