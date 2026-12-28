import { page } from "./dom";
import assert from "node:assert/strict";
import test, { type TestContext } from "node:test";
import { act, useSyncExternalStore } from "react";
import { createRoot } from "react-dom/client";
import { ControlClient } from "../src/control-client";
import { initialProjectDraft, submitCreateProject } from "../src/create-project-form";
import type { DesktopFiles } from "../src/import-wizard";
import type { MachineApi } from "../src/machine-api";
import { useMachineRoutes, type MachineRoutesHandle } from "../src/machine-routes";
import { Onboarding } from "../src/onboarding";
import { SessionWorkspace } from "../src/session-workspace";
import { TerminalPool, type PaneTarget } from "../src/terminal-pool";
import type { Terminals } from "../src/terminal-view";
import type {
  CliProfile,
  DirectoryEntry,
  DirectoryListResult,
  Entity,
  EntityKey,
  Machine,
  Manager,
  Pane,
  Project,
  ProjectBoardState,
  Role,
  Session,
  SshConfigHost,
  Team,
  Worktree,
} from "../src/generated/contract";
import { answerConfirmation, confirmationDialog } from "./confirm-dialog";
import { FakeControl, FakeRpcError } from "./fake-control";
import { openRoleDetails } from "./roles-dom";
import { sessionScenario, startingManager } from "./session-scenario";
import { pane } from "./terminal-scenario";

Object.assign(globalThis, { FormData: page.FormData, localStorage: page.localStorage });
const limit = { timeout: 10_000 };

function createTerminals() {
  const attached: PaneTarget[] = [];
  const mounted: string[] = [];
  const terminals: Terminals = {
    pool: new TerminalPool({
      screen: () => ({ write() {}, resize() {}, accelerate() {}, dispose() {} }),
      attach: target => {
        attached.push(target);
        return { input() {}, resize() {}, focus() {}, credit() {}, resync() {}, close() {} };
      },
    }),
    mount: terminal => {
      mounted.push(terminal.target.hcTerminalId);
      terminal.fitted(80, 24);
      return () => {};
    },
    focus() {},
    storage: { getItem: () => null, setItem() {} },
  };
  return { terminals, attached, mounted };
}

function createDesktop(
  pickedFolder: { path: string; isGit: boolean } | null = null,
  hcStatus: { supported: boolean; version?: string } = { supported: true, version: "0.1.22" },
) {
  const loginTerminals = createTerminals().terminals;
  const machines: MachineApi = {
    localHc: async () => hcStatus,
    localName: async () => "MacBook Pro",
    installLocalHc: async () => {},
    register: async () => ({ kind: "ready", id: "local" }),
    remove: async () => {},
    login: () => ({ write() {}, close() {} }),
  };
  const files: DesktopFiles = {
    pick: async () => ({ files: [], skipped: [] }),
    pickFolder: async () => pickedFolder,
  };
  return { machines, files, loginTerminals };
}

function v2Scenario() {
  const control = new FakeControl();
  const publish = (entity: Entity) => control.emit({ kind: "domainChanged", change: { operation: "upsert", entity } });
  const remove = (key: EntityKey) =>
    control.emit({ kind: "domainChanged", change: { operation: "delete", key } });

  let seq = 0;
  const nextId = (prefix: string) => `${prefix}:new${++seq}`;
  const sshHosts: SshConfigHost[] = [
    { host: "gpu-box-01", hostname: "10.0.0.11", user: "dev" },
    { host: "mac-studio", hostname: "10.0.0.12", user: "me" },
  ];
  const testResults = new Map<string, { ok: boolean; latencyMs: number; detail?: string | null }>();
  const machines = new Map<string, Machine>();
  const profiles = new Map<string, CliProfile>();
  const projects = new Map<string, Project>();
  const teams = new Map<string, Team>();
  const roles = new Map<string, Role>();
  const managers = new Map<string, Manager>();
  const sessions = new Map<string, Session>();
  const panes = new Map<string, Pane>();
  const worktrees = new Map<string, Worktree>();
  const unavailableProfiles = new Set<string>();
  let failManagerNextLevel: string | null = null;

  const storeMachine = (m: Machine) => { machines.set(m.id, m); publish({ resource: "machine", value: m }); };
  const storeProfile = (p: CliProfile) => { profiles.set(p.id, p); publish({ resource: "cliProfile", value: p }); };
  const storeProject = (p: Project) => { projects.set(p.id, p); publish({ resource: "project", value: p }); };
  const storeTeam = (t: Team) => { teams.set(t.id, t); publish({ resource: "team", value: t }); };
  const storeRole = (r: Role) => { roles.set(r.id, r); publish({ resource: "role", value: r }); };
  const storeManager = (m: Manager) => { managers.set(m.id, m); publish({ resource: "manager", value: m }); };
  const storeSession = (s: Session) => { sessions.set(s.id, s); publish({ resource: "session", value: s }); };
  const storePane = (p: Pane) => { panes.set(p.id, p); publish({ resource: "pane", value: p }); };
  const storeWorktree = (w: Worktree) => { worktrees.set(w.id, w); publish({ resource: "worktree", value: w }); };

  control.handle("machine.listSshConfig", () => sshHosts);
  control.handle("machine.create", input => {
    const id = nextId("machine");
    const m: Machine = {
      id,
      config: input.config,
      address: input.address,
      hcMachineId: input.config.name,
      hcVersion: "0.1.22",
      hcVersionStatus: "supported",
      setup: { kind: "ready" },
      connection: "online",
      cliHealth: [
        { cli: "codex", version: "0.98.0", versionStatus: "supported", login: "loggedIn", models: [{ model: "gpt-5.4", levels: ["high", "medium"] }] },
      ],
      toolHealth: [],
    };
    storeMachine(m);
    return m;
  });
  control.handle("machine.check", ({ id }) => machines.get(id)!);
  control.handle("machine.delete", ({ id }) => {
    machines.delete(id);
    remove({ resource: "machine", id });
    return { paths: [] };
  });
  control.handle("machine.testModel", input => {
    const key = `${input.machineId}:${input.cli}:${input.model}:${input.reasoning ?? ""}`;
    return testResults.get(key) ?? { ok: true, latencyMs: 380, detail: null };
  });
  control.handle("cliProfile.list", () => [...profiles.values()]);
  control.handle("cliProfile.create", config => {
    const p: CliProfile = { id: nextId("cli-profile"), config };
    storeProfile(p);
    return p;
  });
  control.handle("cliProfile.update", input => {
    storeProfile(input);
    return input;
  });
  control.handle("cliProfile.delete", ({ id }) => {
    profiles.delete(id);
    remove({ resource: "cliProfile", id });
    return null;
  });
  control.handle("project.listDirectories", ({ path }) => directoryListing(path ?? "/home/dev"));
  control.handle("project.probeDirectory", () => ({ exists: true, kind: "plain" }));
  control.handle("project.create", config => {
    const p: Project = { id: nextId("project"), config, hostingAccess: "unsupported" };
    storeProject(p);
    return p;
  });
  const assertValidCliOrder = (cliOrder: string[]) => {
    if (cliOrder.length < 1 || cliOrder.length > 5) {
      throw new FakeRpcError("CLI order must have 1 to 5 items", -32602);
    }
    for (const id of cliOrder) {
      if (!profiles.has(id)) {
        throw new FakeRpcError(`Missing CliProfile ${id} in cliOrder; filter deleted profile IDs via buildCliOrder before saving.`, -32602);
      }
    }
  };

  control.handle("team.create", ({ projectId, config }) => {
    for (const member of config.roles) assertValidCliOrder(member.cliOrder);
    const t: Team = { id: nextId("team"), projectId: projectId ?? null, config };
    storeTeam(t);
    return t;
  });
  control.handle("team.update", ({ id, config }) => {
    for (const member of config.roles) assertValidCliOrder(member.cliOrder);
    const cur = teams.get(id)!;
    const t: Team = { ...cur, config };
    storeTeam(t);
    return t;
  });
  control.handle("team.delete", ({ id }) => {
    teams.delete(id);
    remove({ resource: "team", id });
    return null;
  });
  control.handle("role.create", config => {
    const r: Role = { id: nextId("role"), config };
    storeRole(r);
    return r;
  });
  control.handle("role.update", ({ id, config }) => {
    const r: Role = { id, config };
    storeRole(r);
    return r;
  });
  control.handle("role.delete", ({ id }) => {
    roles.delete(id);
    remove({ resource: "role", id });
    return null;
  });
  control.handle("manager.create", ({ projectId, config }) => {
    assertValidCliOrder(config.cliOrder);
    const m: Manager = { id: nextId("manager"), projectId, config };
    storeManager(m);
    return m;
  });
  control.handle("manager.update", ({ id, config }) => {
    assertValidCliOrder(config.cliOrder);
    const cur = managers.get(id)!;
    const m: Manager = { ...cur, config };
    storeManager(m);
    return m;
  });
  control.handle("session.create", input => {
    const m = managers.get(input.managerId)!;
    const s: Session = {
      id: nextId("session"),
      managerId: input.managerId,
      managerShortId: "mgr1",
      name: input.name,
      phase: "draft",
      cliSessions: [],
      teamId: input.teamId ?? m.config.defaultTeamId,
      worktreeId: null,
      managerTerminal: { machineId: "machine:dev", hcTerminalId: "dev/m1" },
      currentProfileId: m.config.cliOrder[0],
      conversationState: { kind: "ready" },
      managerState: { kind: "known", activity: { kind: "idle" } },
    };
    storeSession(s);
    return s;
  });
  control.handle("cliProfile.switch", ({ target, profileId }) => {
    if (failManagerNextLevel) throw new FakeRpcError(failManagerNextLevel, -32602);
    if (unavailableProfiles.has(profileId)) throw new FakeRpcError("Selected CLI Profile is unavailable", -32602);
    if (target.kind === "pane") {
      const cur = panes.get(target.paneId)!;
      storePane({ ...cur, currentProfileId: profileId, automaticModel: false, machineId: profiles.get(profileId)?.config.machineId ?? cur.machineId });
    } else {
      const cur = sessions.get(target.sessionId)!;
      const machineId = profiles.get(profileId)?.config.machineId ?? cur.managerTerminal?.machineId;
      storeSession({ ...cur, currentProfileId: profileId, manualProfileId: profileId,
        managerTerminal: cur.managerTerminal && machineId ? { ...cur.managerTerminal, machineId } : cur.managerTerminal });
    }
    return null;
  });
  control.handle("session.resumeAutomatic", ({ id }) => {
    const value = { ...sessions.get(id)!, manualProfileId: null };
    storeSession(value);
    return value;
  });
  control.handle("session.nextLevel", ({ id }) => {
    if (failManagerNextLevel) throw new FakeRpcError(failManagerNextLevel, -32602);
    const cur = sessions.get(id)!;
    const m = managers.get(cur.managerId)!;
    const pos = cur.currentProfileId ? m.config.cliOrder.indexOf(cur.currentProfileId) : -1;
    const start = pos >= 0 ? pos + 1 : 1;
    const nextIdCandidate = m.config.cliOrder.slice(start).find(pid => profiles.has(pid) && !unavailableProfiles.has(pid));
    if (!nextIdCandidate) throw new FakeRpcError("No available CLI Profile in the remaining tiers", -32602);
    const updated: Session = { ...cur, currentProfileId: nextIdCandidate };
    storeSession(updated);
    return updated;
  });
  control.handle("conversation.send", () => null);
  control.handle("pane.create", input => {
    const p: Pane = {
      id: nextId("pane"),
      shortId: "pnew",
      sessionId: "session:1",
      worktreeId: input.worktreeId,
      name: input.name || "RD-3",
      machineId: input.machineId ?? "machine:dev",
      role: input.role ? { roleId: input.role, agent: "rd-3" } : null,
      terminal: { machineId: input.machineId ?? "machine:dev", hcTerminalId: "dev/rd3" },
      currentProfileId: "cli-profile:p1",
      automaticModel: true,
      handoffHistory: [],
      state: { kind: "known", activity: { kind: "working" } },
      lastScreen: "",
    };
    storePane(p);
    return p;
  });
  control.handle("pane.nextLevel", ({ id }) => {
    const cur = panes.get(id)!;
    const wt = worktrees.get(cur.worktreeId)!;
    const member = wt.frozenTeam.team.config.roles.find(r => r.roleId === cur.role?.roleId)!;
    const curIdx = cur.currentProfileId ? member.cliOrder.indexOf(cur.currentProfileId) : 0;
    const nextProfileId = member.cliOrder[curIdx + 1];
    if (!nextProfileId) throw new FakeRpcError("No next tier in frozenTeam", -32602);
    const next: Pane = { ...cur, currentProfileId: nextProfileId };
    storePane(next);
    return next;
  });
  control.handle("pane.resumeAutomatic", ({ id }) => panes.get(id)!);
  control.handle("pane.move", ({ id }) => panes.get(id)!);
  control.handle("pane.changeRole", ({ paneId }) => ({ pane: panes.get(paneId)!, replacedPaneId: paneId, layout: { kind: "leaf", paneId } }));
  control.handle("client.seen", () => null);

  return {
    control,
    publish,
    storeMachine,
    storeProfile,
    storeProject,
    storeTeam,
    storeRole,
    storeManager,
    storeSession,
    storePane,
    panes,
    storeWorktree,
    managers,
    profiles,
    sessions,
    roles,
    teams,
    testResults,
    unavailableProfiles,
    setFailManagerNextLevel(msg: string | null) { failManagerNextLevel = msg; },
    requests: (method: string) => control.requests.filter(r => r.method === method).map(r => r.params.input),
  };
}

function Harness({ client, terminals, desktop }: {
  client: ControlClient;
  terminals: Terminals;
  desktop: ReturnType<typeof createDesktop>;
}) {
  const state = useSyncExternalStore(client.store.subscribe, client.store.getState);
  return <SessionWorkspace
    client={client}
    {...state}
    unsentMessages={{}}
    readTerminal={async () => ""}
    readManagerTerminal={async () => ""}
    terminals={terminals}
    desktop={desktop}
  />;
}

async function mountWorkspace(
  t: TestContext,
  scenario: ReturnType<typeof v2Scenario>,
  desktop = createDesktop(),
  terminals = createTerminals().terminals,
  defaults?: Record<string, string>,
) {
  page.localStorage.clear();
  if (defaults) page.localStorage.setItem("troupe.roleDefaultModels", JSON.stringify(defaults));
  const client = new ControlClient(scenario.control.open, "desk", 5);
  t.after(() => act(async () => client.stop()));
  client.start();
  await scenario.control.until(() => client.store.getState().status === "connected");
  const view = page.document.createElement("div") as unknown as HTMLElement;
  page.document.body.appendChild(view as never);
  const root = createRoot(view);
  t.after(() => act(() => root.unmount()));
  await act(async () => root.render(<Harness client={client} terminals={terminals} desktop={desktop} />));
  return { client, view };
}

async function until(view: HTMLElement, condition: () => boolean) {
  const deadline = Date.now() + 5000;
  for (;;) {
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 5)); });
    if (condition()) return;
    if (Date.now() > deadline) throw Error("Timed out waiting for UI: " + view.textContent);
  }
}

function all<T extends HTMLElement = HTMLElement>(root: Element, selector: string, text?: string | RegExp) {
  return [...root.querySelectorAll<T>(selector)].filter(el => text === undefined ||
    (typeof text === "string" ? el.textContent?.includes(text) : text.test(el.textContent ?? "")));
}

function find<T extends HTMLElement = HTMLElement>(root: Element, selector: string, text?: string | RegExp) {
  const found = all<T>(root, selector, text);
  if (found.length !== 1) throw Error(`Found ${found.length} of ${selector} ${String(text ?? "")}`);
  return found[0];
}

async function click(element: HTMLElement) {
  await act(async () => element.click());
}

async function expandTeam(view: Element, taskName?: string) {
  const header = find(view, ".tree-task-header", taskName);
  await click(find(header, ".tree-caret-btn[aria-expanded='false']"));
}

function directoryListing(path: string, entries: DirectoryEntry[] = []): DirectoryListResult {
  return {
    path, home: "/home/dev", parent: path === "/" ? null : path.slice(0, path.lastIndexOf("/")) || "/",
    shortcuts: [{ label: "Home", path: "/home/dev" }, { label: "workspace", path: "/home/dev/workspace" }],
    entries, truncated: false,
  };
}

async function openFolderBrowser(dialog: Element, machine: string) {
  await click(find(dialog, "button", "Browse..."));
  return find(dialog, `dialog.folder-browser-dialog[open][aria-label='Choose folder on ${machine}']`);
}

async function chooseSystemFolder(dialog: Element, machine: string) {
  const browser = await openFolderBrowser(dialog, machine);
  await click(find(browser, "button", "System Finder..."));
}

function modelCheckbox(root: Element, model: string) {
  return find<HTMLInputElement>(root, `input[type='checkbox'][aria-label='${model}']`);
}

function modelRow(root: Element, model: string) {
  return modelCheckbox(root, model).closest(".model-row")!;
}

async function type(input: HTMLElement, value: string) {
  const element = input as HTMLInputElement;
  await act(async () => {
    Object.getOwnPropertyDescriptor(Object.getPrototypeOf(element), "value")!.set!.call(element, value);
    element.dispatchEvent(new page.Event(element.tagName === "SELECT" ? "change" : "input", { bubbles: true }) as never);
  });
}

const sshWorker: Machine = {
  id: "machine:ssh", config: { name: "worker", canSleep: false },
  address: { kind: "ssh", host: "worker" }, hcVersionStatus: "supported",
  connection: "online", setup: { kind: "ready" }, toolHealth: [],
  cliHealth: [{ cli: "codex", versionStatus: "supported", login: "loggedOut" }],
};

test("Onboarding opens Add machine on the control server and selects it when the Machine update arrives after the reply", limit, async t => {
  const scenario = v2Scenario();
  scenario.control.controlHostName = "gpu-box-01";
  scenario.storeMachine(sshWorker);
  const controlMachine: Machine = {
    ...sshWorker, id: "machine:control", address: { kind: "control" },
    config: { name: "gpu-box-01", canSleep: false },
  };
  scenario.control.handle("machine.create", () => controlMachine);
  const { view } = await mountWorkspace(t, scenario);
  const dialog = find(view, "dialog.ob-dialog[open]");
  await click(find(dialog, "button", "+ Add machine"));
  const modal = find(dialog, "dialog[open][aria-label='Add machine']");
  assert.equal(find(modal, "[role='tab'][aria-selected='true']").textContent, "This control server");
  assert.match(modal.textContent!, /gpu-box-01/);
  assert.match(modal.textContent!, /no SSH needed/i);
  await click(find(modal, "button", "Connect & Scan"));
  await until(view, () => !dialog.contains(modal));
  assert.deepEqual(scenario.requests("machine.create"), [{
    address: { kind: "control" },
    config: { name: "gpu-box-01", canSleep: false },
  }]);
  await act(async () => scenario.storeMachine(controlMachine));
  assert.match(find(dialog, "[role='tab'][aria-selected='true']").textContent!, /gpu-box-01/);
  assert.match(find(dialog, ".machine-panel").textContent!, /gpu-box-01 · Control server/);
});

for (const accept of [true, false]) {
  test(`first trp install after ${accept ? "accepting the prompt" : "cancelling and resuming manually"} reports a rejected download`, limit, async t => {
    const scenario = v2Scenario();
    const pending: Machine = {
      ...sshWorker,
      address: { kind: "ssh", host: "gpu-box-01" },
      config: { name: "gpu-box-01", canSleep: false },
      setup: { kind: "confirmInstall", tools: [{ tool: "trp", minimumVersion: "0.1.1" }] },
    };
    scenario.control.handle("machine.create", () => {
      scenario.storeMachine(pending);
      return pending;
    });
    const failed: Machine = { ...pending, setup: { kind: "failed", message: "trp upgrade failed: SHA-256 mismatch" } };
    scenario.control.handle("machine.install", () => {
      scenario.storeMachine(failed);
      return failed;
    });
    const { view } = await mountWorkspace(t, scenario);
    const dialog = find(view, "dialog.ob-dialog[open]");
    await click(find(dialog, ".host-bar button", "+ Add machine"));
    const add = find(dialog, "dialog[open][aria-label='Add machine']");
    await click(find(add, "[role='tab']", "Import from ~/.ssh/config"));
    await until(view, () => add.textContent!.includes("gpu-box-01"));
    await click(find(find(add, ".settings-row", "gpu-box-01"), "button", "Connect & Scan"));
    assert.match(confirmationDialog().textContent!, /trp.*gpu-box-01/);
    assert.deepEqual(scenario.requests("machine.install"), []);
    await answerConfirmation(accept);
    if (!accept) {
      assert.deepEqual(scenario.requests("machine.install"), []);
      await click(find(dialog, "button", "Confirm install"));
    }
    assert.deepEqual(scenario.requests("machine.install"), [{ machineId: pending.id, tools: ["trp"] }]);
    assert.match(find(dialog, ".below-baseline").textContent!, /SHA-256 mismatch/);
    assert.doesNotMatch(document.body.textContent!, /Installed tools on/);
  });
}

test("Onboarding selects the existing SSH Machine returned by control scan and explains its registration", limit, async t => {
  const scenario = v2Scenario();
  scenario.storeMachine({
    ...sshWorker, id: "machine:other", config: { name: "other", canSleep: false },
    address: { kind: "ssh", host: "other" },
  });
  scenario.storeMachine(sshWorker);
  scenario.control.handle("machine.create", () => sshWorker);
  const { view } = await mountWorkspace(t, scenario);
  const dialog = find(view, "dialog.ob-dialog[open]");
  await click(find(dialog, "[role='tab']", "other"));
  await click(find(dialog, "button", "+ Add machine"));
  const modal = find(dialog, "dialog[open][aria-label='Add machine']");
  await click(find(modal, "button", "Connect & Scan"));
  await until(view, () => !dialog.contains(modal));
  assert.equal(find(dialog, "[role='tab'][aria-selected='true']").textContent, "worker");
  const notice = find(view, ".toast-item[role='status']").textContent!;
  assert.match(notice, /already registered/i);
  assert.match(notice, /worker/);
  assert.match(notice, /SSH/);
});

test("Removing the selected SSH Machine clears its login command before control sign-in", limit, async t => {
  const scenario = v2Scenario();
  scenario.storeMachine(sshWorker);
  scenario.storeMachine({
    ...sshWorker, id: "machine:control", config: { name: "control-box", canSleep: false },
    address: { kind: "control" },
  });
  const { view } = await mountWorkspace(t, scenario);
  const dialog = find(view, "dialog.ob-dialog[open]");
  await click(find(dialog, "[role='tab']", "worker"));
  await click(find(dialog, "button", "Sign in via terminal"));
  assert.equal(find(dialog, "code").textContent, "ssh -t worker codex login");
  await click(find(dialog, "button", /^Remove$/));
  await answerConfirmation(true);
  assert.equal(find(dialog, "[role='tab'][aria-selected='true']").textContent, "control-box");
  assert.equal(all(dialog, "code").length, 0);
  await click(find(dialog, "button", "Sign in via terminal"));
  assert.equal(find(dialog, "code").textContent, "codex login");
});

test("Onboarding connects the control server from the empty state when its hostname is unavailable", limit, async t => {
  const scenario = v2Scenario();
  const { view } = await mountWorkspace(t, scenario);
  const empty = find(view, ".settings-group", "No machines connected yet");
  assert.ok(find(empty, "button", "+ Add machine"));
  await click(find(empty, "button", /^Connect control server$/i));
  assert.deepEqual(scenario.requests("machine.create"), [{
    address: { kind: "control" },
    config: { name: "Control server", canSleep: false },
  }]);
  assert.equal(find(view, "[role='tab'][aria-selected='true']").textContent, "Control server");
});

test("Onboarding keeps the fallback Machine selected after a control server added before the RPC reply is removed", limit, async t => {
  const scenario = v2Scenario();
  const releaseCreate = scenario.control.hold("machine.create");
  const { view } = await mountWorkspace(t, scenario);
  const dialog = find(view, "dialog.ob-dialog[open]");
  const selectedName = () => find(dialog, "[role='tab'][aria-selected='true']").textContent;
  await click(find(dialog, "button", /^Connect control server$/i));
  assert.equal(selectedName(), "Control server");
  await act(async () => releaseCreate());

  const sshBox = (name: string): Machine => ({
    ...sshWorker, id: `machine:${name}`, address: { kind: "ssh", host: name },
    config: { name, canSleep: false },
  });
  const boxA = sshBox("box-a");
  await act(async () => {
    scenario.storeMachine(boxA);
    scenario.storeMachine(sshBox("box-b"));
  });
  assert.equal(selectedName(), "Control server");
  await click(find(dialog, "button", /^Remove$/));
  await answerConfirmation(true);
  assert.equal(selectedName(), "box-a");
  await act(async () => scenario.storeMachine({ ...boxA, hcVersion: "0.1.23" }));
  assert.equal(selectedName(), "box-a", "selectedId stayed stuck on removed machine when creation domainChanged preceded machine.create reply");
});

test("Onboarding shows control server status as it changes and removes a failed registration", limit, async t => {
  const scenario = v2Scenario();
  const machine: Machine = {
    id: "machine:control",
    config: { name: "gpu-box-01", canSleep: false },
    address: { kind: "control" },
    hcVersionStatus: "supported",
    connection: "online",
    setup: { kind: "ready" },
    cliHealth: [{ cli: "codex", versionStatus: "supported", login: "loggedOut" }],
    toolHealth: [],
  };
  scenario.storeMachine(machine);
  const { view } = await mountWorkspace(t, scenario);
  const dialog = find(view, "dialog.ob-dialog[open]");
  await click(find(dialog, "button", "Sign in via terminal"));
  assert.equal(find(dialog, "code").textContent, "codex login");

  await click(find(dialog, "button", "+ Add machine"));
  const modal = find(dialog, "dialog[open][aria-label='Add machine']");
  await click(find(modal, "[role='tab']", "This control server"));
  assert.match(find(modal, ".badge").textContent!, /^(Connected|Online)$/i);
  assert.equal(find(modal, ".badge").classList.contains("badge-green"), true);
  assert.equal(all(modal, "button", "Connect & Scan").length, 0);
  await act(async () => scenario.storeMachine({ ...machine, connection: "offline" }));
  assert.match(find(modal, ".badge").textContent!, /^Offline$/i);
  assert.equal(find(modal, ".badge").classList.contains("badge-green"), false, "non-ready or offline control server badge must not carry badge-green");
  await act(async () => scenario.storeMachine({ ...machine, setup: { kind: "failed", message: "Probe failed" } }));
  assert.match(find(modal, ".badge").textContent!, /failed/i);
  assert.equal(find(modal, ".badge").classList.contains("badge-green"), false, "non-ready or offline control server badge must not carry badge-green");
  assert.equal(all(modal, "button", "Connect & Scan").length, 0);
  await click(find(modal, "button", "Cancel"));

  await click(find(dialog, "button", /^Remove$/));
  assert.match(confirmationDialog().textContent!, /Remove gpu-box-01 from the control plane\?/);
  await answerConfirmation(false);
  assert.deepEqual(scenario.requests("machine.delete"), []);
  await click(find(dialog, "button", /^Remove$/));
  await answerConfirmation(true);
  assert.deepEqual(scenario.requests("machine.delete"), [{ id: machine.id }]);
  await until(view, () => dialog.textContent!.includes("No machines connected yet"));
});

test("Settings requires confirmation for shared model, Role and Machine Profile deletion", limit, async t => {
  const scenario = v2Scenario();
  scenario.storeMachine(sshWorker);
  scenario.storeProject({
    id: "project:a", hostingAccess: "unsupported",
    config: { name: "Alpha", primaryMachineId: sshWorker.id, repositories: [{ machineId: sshWorker.id, path: "/srv/alpha" }] },
  });
  scenario.storeProfile({ id: "cli:shared", config: { name: "Shared model", model: "shared-model", cli: "codex", flags: [] } });
  scenario.storeRole({ id: "role:rd", config: { name: "Developer", instructions: "" } });
  scenario.publish({ resource: "machineProfile", value: { id: "profile:lab", config: { name: "Lab profile", skills: [] } } });
  scenario.control.handle("machineProfile.delete", () => null);

  const { view } = await mountWorkspace(t, scenario);
  await click(find(view, "button.settings-trigger", "Settings"));
  const nav = find(view, "aside[aria-label='Settings navigation']");
  for (const [tab, kind, name, action, target, method, id] of [
    ["Machines & Models", ".settings-row", "shared-model", "Remove", "Shared model", "cliProfile.delete", "cli:shared"],
    ["Roles", "role", "Developer", "Delete role", "Developer", "role.delete", "role:rd"],
    ["Skills", ".mp-card", "Lab profile", "Delete", "Lab profile", "machineProfile.delete", "profile:lab"],
  ]) {
    await click(find(nav, ".settings-nav-item", tab));
    if (tab === "Skills") {
      await click(find(view, '[role="tab"]', /2\. Machines & Profiles/));
    }
    const requestDelete = async () => {
      const item = kind === "role"
        ? await openRoleDetails(view, name)
        : find(view, kind, name);
      await click(find(item, "button", action));
    };
    await requestDelete();
    assert.ok(confirmationDialog().textContent?.includes(target));
    await answerConfirmation(false);
    assert.deepEqual(scenario.requests(method), []);
    await requestDelete();
    await answerConfirmation(true);
    assert.deepEqual(scenario.requests(method), [{ id }]);
  }
});

test("deleting a role during editing closes the last editor without falling back to creation", limit, async t => {
  const scenario = v2Scenario();
  scenario.storeMachine(sshWorker);
  scenario.storeProfile({ id: "any", config: { name: "Any", model: "any", cli: "codex", flags: [] } });
  scenario.storeProject({ id: "project:alpha", hostingAccess: "unsupported",
    config: { name: "Alpha", primaryMachineId: sshWorker.id, repositories: [] } });
  const role = { id: "role:reviewer", config: { name: "Reviewer", instructions: "" } };
  scenario.storeRole(role);
  const { view } = await mountWorkspace(t, scenario);
  await click(find(view, "button.settings-trigger", "Settings"));
  await click(find(view, ".settings-nav-item", "Roles"));
  const editor = await openRoleDetails(view, role.config.name);
  assert.equal(editor.open, true);
  await act(async () => scenario.control.emit({ kind: "domainChanged", change: { operation: "delete", key: { resource: "role", id: role.id } } }));
  assert.equal(view.querySelector("dialog[open]") === null, true);
  await act(async () => scenario.storeRole(role));
  assert.equal(view.querySelector("dialog[open]") === null, true);
});

test("Machines & Models shows one Test button per Codex model with six inline reasoning levels", limit, async t => {
  const scenario = v2Scenario();
  const models = ["gpt-5.4", "gpt-5.4-mini", "gpt-5.4-codex", "gpt-5.3", "gpt-5.3-codex"];
  const levels = ["low", "medium", "high", "xhigh", "max", "ultra"];
  scenario.storeMachine({
    ...sshWorker,
    cliHealth: [{ cli: "codex", versionStatus: "supported", login: "loggedIn",
      models: models.map(model => ({ model, levels })) }],
  });
  const { view } = await mountWorkspace(t, scenario);
  const dialog = find(view, "dialog.ob-dialog[open]");
  assert.equal(all(dialog, "button", /^Test$/).length, 5);
  for (const model of models) {
    const row = modelRow(dialog, model);
    assert.deepEqual(all(row, "button[aria-pressed='false']").map(button => button.textContent), levels);
    assert.equal(all(row, "button", /^Test$/).length, 1);
  }
});

test("Machines & Models groups the 20 discovered agy IDs and sends full IDs for every tier action", limit, async t => {
  const scenario = v2Scenario();
  const models = [
    "gemini-4-neon-high", "gemini-4-neon-xhigh", "gemini-4-neon-medium", "gemini-4-neon-low",
    "gemini-4-carbon-medium", "gemini-4-carbon-high", "gemini-4-carbon-low",
    "gemini-4-hydrogen-high", "gemini-4-hydrogen-xhigh", "gemini-4-hydrogen-medium", "gemini-4-hydrogen-low",
    "gemini-pro-orchestrator-neon", "gemini-pro-orchestrator", "gemini-pro-orchestrator-argon",
    "claude-opus-5-5-low", "claude-opus-5-5-medium", "claude-opus-5-5-high",
    "claude-sonnet-5-5-low", "claude-sonnet-5-5-medium", "claude-sonnet-5-5-high",
  ];
  scenario.storeMachine({ ...sshWorker, cliHealth: [{ cli: "agy", versionStatus: "supported", login: "loggedIn",
    models: models.map(model => ({ model, levels: [] })) }] });
  const manual = { name: "Manual", cli: "agy" as const, machineId: sshWorker.id,
    model: "gemini-4-neon-low", reasoning: "low", flags: [] };
  scenario.storeProfile({ id: "manual-low", config: manual });
  const { view } = await mountWorkspace(t, scenario);
  await click(find(view, "button[aria-label='Step 1: Machines & Models']"));
  assert.equal(all(view, ".model-row").length, 8);
  for (const base of ["gemini-4-neon", "gemini-4-hydrogen", "gemini-4-carbon", "claude-opus-5-5", "claude-sonnet-5-5"]) {
    const tiers = all(modelRow(view, base), "button[aria-pressed]").map(button => button.textContent);
    assert.deepEqual(tiers, models.includes(base + "-xhigh") ? ["low", "medium", "high", "xhigh"] : ["low", "medium", "high"]);
  }
  for (const standalone of models.filter(model => model.startsWith("gemini-pro-orchestrator"))) {
    assert.equal(all(modelRow(view, standalone), "button[aria-pressed]").length, 0);
  }
  const base = "gemini-4-neon";
  const row = modelRow(view, base);
  const checkbox = modelCheckbox(view, base);
  const testTarget = { machineId: sshWorker.id, cli: "agy", model: base + "-xhigh", reasoning: null };
  assert.equal(checkbox.checked, true);
  assert.equal(find(row, "button", /^low$/).getAttribute("aria-pressed"), "true");
  await click(find(view, "button", /^Test selected/));
  assert.deepEqual(scenario.requests("machine.testModel").at(-1), { ...testTarget, model: base + "-low" });
  await click(find(row, "button", /^xhigh$/));
  assert.deepEqual(scenario.requests("cliProfile.create").at(-1), {
    ...testTarget, flags: [], name: "worker · gemini-4-neon · xhigh",
  });
  await click(find(row, "button", /^Test$/));
  assert.deepEqual(scenario.requests("machine.testModel").at(-1), testTarget);
  assert.equal(find(row, ".verify-ok").textContent?.trim(), "380ms");
  assert.ok(find(row, '.verify-ok svg[aria-label="Verified"]'));
  await click(checkbox);
  assert.deepEqual(scenario.requests("cliProfile.delete"), [{ id: "manual-low" }, { id: "cli-profile:new1" }]);
  assert.equal(checkbox.checked, false);
  await click(checkbox);
  assert.deepEqual([...scenario.profiles.values()].map(({ config }) => [config.model, config.reasoning]), [[testTarget.model, null]]);
  await click(checkbox);
  await click(find(row, "button", /^Retest$/));
  assert.deepEqual([...scenario.profiles.values()].map(({ config }) => [config.model, config.reasoning]), [[testTarget.model, null]]);
  assert.deepEqual(scenario.requests("machine.testModel").at(-1), testTarget);
});

test("Machines & Models keeps a standalone agy ID and an equally named tier group independently selectable", limit, async t => {
  const scenario = v2Scenario();
  scenario.storeMachine({ ...sshWorker, cliHealth: [
    { cli: "agy", versionStatus: "supported", login: "loggedIn", models: [
      { model: "custom", levels: [] }, { model: "custom-ultra", levels: [] }, { model: "custom-max", levels: [] },
      { model: "custom-high", levels: ["medium"] }, { model: "-low", levels: [] }, { model: "-high", levels: [] },
    ] },
    { cli: "codex", versionStatus: "supported", login: "loggedIn",
      models: ["other-high", "other-low"].map(model => ({ model, levels: [] })) },
  ] });
  const { view } = await mountWorkspace(t, scenario);
  const rows = all(view, ".model-row").filter(row => row.querySelector(".model-id")?.textContent === "custom");
  assert.equal(rows.length, 2);
  assert.equal(rows[0].querySelector(".model-tiers"), null);
  assert.deepEqual(all(rows[1], "button[aria-pressed]").map(button => button.textContent), ["max", "ultra"]);
  assert.deepEqual(all(modelRow(view, "custom-high"), "button[aria-pressed]").map(button => button.textContent), ["medium"]);
  for (const independent of ["-low", "-high", "other-high", "other-low"]) assert.equal(all(modelRow(view, independent), ".model-tiers").length, 0);
  await click(find(rows[0], "input"));
  await click(find(rows[1], "input"));
  assert.deepEqual([...scenario.profiles.values()].map(({ config }) => [config.model, config.reasoning]), [["custom", null], ["custom-max", null]]);
  await click(find(rows[1], "input"));
  assert.deepEqual([...scenario.profiles.values()].map(({ config }) => config.model), ["custom"]);
});

test("Machines & Models toggles default tiers and keeps flagged variants when clearing the model checkbox", limit, async t => {
  const scenario = v2Scenario();
  const model = "gpt-5.4";
  scenario.storeMachine({
    ...sshWorker,
    cliHealth: [{ cli: "codex", versionStatus: "supported", login: "loggedIn",
      models: [{ model, levels: ["xhigh", "ultra"] }] }],
  });
  const config = { name: "Manual", cli: "codex" as const, machineId: sshWorker.id, model, reasoning: "xhigh", flags: ["--custom"] };
  scenario.storeProfile({ id: "cli-profile:manual-model", config: { ...config, model: "custom-codex" } });
  scenario.storeProfile({ id: "cli-profile:elsewhere", config: { ...config, machineId: "machine:other" } });
  const { view } = await mountWorkspace(t, scenario);
  const dialog = find(view, "dialog.ob-dialog[open]");
  await click(find(dialog, "button[aria-label='Step 1: Machines & Models']"));
  assert.equal(modelCheckbox(dialog, "custom-codex").checked, false, "A flagged custom model must not enable the default");
  const checkbox = modelCheckbox(dialog, model);
  const row = modelRow(dialog, model);
  const ultra = find(row, "button", /^ultra$/);
  const xhigh = find(row, "button", /^xhigh$/);
  await click(ultra);
  assert.ok(checkbox.checked);
  assert.equal(ultra.getAttribute("aria-pressed"), "true");
  assert.equal(xhigh.getAttribute("aria-pressed"), "false");
  await click(ultra);
  assert.equal(checkbox.checked, false);

  await act(async () => {
    scenario.storeProfile({ id: "cli-profile:xhigh-a", config });
    scenario.storeProfile({ id: "cli-profile:xhigh-b", config: { ...config, flags: [] } });
  });
  await click(ultra);
  assert.equal(xhigh.getAttribute("aria-pressed"), "true");
  assert.equal(ultra.getAttribute("aria-pressed"), "true");
  scenario.testResults.set("machine:ssh:codex:gpt-5.4:ultra", { ok: false, latencyMs: 9, detail: "model unavailable" });
  await click(find(row, "button", /^Test$/));
  await until(view, () => row.textContent!.includes("model unavailable"));
  assert.deepEqual(scenario.requests("machine.testModel"), [{ machineId: sshWorker.id, cli: "codex", model, reasoning: "ultra" }]);
  assert.equal(scenario.requests("cliProfile.create").length, 2);

  const releaseDelete = scenario.control.hold("cliProfile.delete");
  await click(checkbox);
  await click(checkbox);
  await act(async () => releaseDelete());
  await until(view, () => !checkbox.checked);
  assert.deepEqual(scenario.requests("cliProfile.delete").map(input => (input as { id: string }).id).sort(), [
    "cli-profile:new1", "cli-profile:new2", "cli-profile:xhigh-b",
  ]);
  assert.equal(modelCheckbox(dialog, "custom-codex").checked, false, "A flagged custom model must not enable the default");
});

test("Machines & Models labels the last tested tier when the primary tier has no result", limit, async t => {
  const scenario = v2Scenario();
  const model = "gpt-5.4";
  scenario.storeMachine({ ...sshWorker, cliHealth: [{ cli: "codex", versionStatus: "supported", login: "loggedIn",
    models: [{ model, levels: ["high", "xhigh", "ultra"] }] }] });
  const { view } = await mountWorkspace(t, scenario);
  const row = modelRow(view, model);
  await click(find(row, "button", /^high$/));
  await click(find(row, "button", /^Test$/));
  await click(find(row, "button", /^xhigh$/));
  assert.match(find(row, ".verify-ok").textContent!, /high.*380ms/);
  assert.ok(find(row, "button", /^Test$/));
  scenario.testResults.set("machine:ssh:codex:gpt-5.4:xhigh", { ok: false, latencyMs: 7, detail: "model unavailable" });
  await click(find(view, "button", /^Test selected/));
  await click(find(row, "button", /^ultra$/));
  assert.match(find(row, ".verify-fail").textContent!, /xhigh.*model unavailable/);
  await click(find(row, "button", /^ultra$/));
  await click(find(row, "button", /^xhigh$/));
  assert.equal(find(row, ".verify-ok").textContent?.trim(), "380ms");
  assert.ok(find(row, '.verify-ok svg[aria-label="Verified"]'));
});

test("Machines & Models keeps repeated enables idempotent while the profile update is in transit", limit, async t => {
  const scenario = v2Scenario();
  const model = "gpt-5.4";
  scenario.storeMachine({ ...sshWorker, cliHealth: [{ cli: "codex", versionStatus: "supported", login: "loggedIn",
    models: [{ model, levels: ["high", "xhigh"] }] }] });
  scenario.control.handle("cliProfile.create", config => {
    const profile = { id: "cli-profile:new-" + scenario.profiles.size, config };
    scenario.profiles.set(profile.id, profile);
    return profile;
  });
  const { view } = await mountWorkspace(t, scenario);
  const row = modelRow(view, model);
  await click(find(row, "button", /^high$/));
  await click(find(row, "button", /^high$/));
  await click(find(row, "button", /^Test$/));
  assert.equal(scenario.requests("cliProfile.create").length, 1);
  assert.deepEqual(scenario.requests("machine.testModel"), [{ machineId: sshWorker.id, cli: "codex", model, reasoning: "high" }]);
  await act(async () => scenario.storeProfile([...scenario.profiles.values()][0]));
  assert.equal(find(row, "button", /^high$/).getAttribute("aria-pressed"), "true");
  assert.ok(row.querySelector(".verify-ok")?.textContent?.trim() === "380ms");
  assert.ok(find(row, '.verify-ok svg[aria-label="Verified"]'));
  scenario.profiles.clear();
  await click(find(row, "button", /^Retest$/));
  assert.deepEqual([...scenario.profiles.values()].map(profile => profile.config.reasoning), ["xhigh"]);
  assert.deepEqual(scenario.requests("machine.testModel").at(-1), { machineId: sshWorker.id, cli: "codex", model, reasoning: "xhigh" });
});

test("Machines & Models keeps a pending model enable locked across onboarding steps", limit, async t => {
  const scenario = v2Scenario();
  const model = "gpt-5.4";
  scenario.storeMachine({ ...sshWorker, cliHealth: [{ cli: "codex", versionStatus: "supported", login: "loggedIn",
    models: [{ model, levels: ["high"] }] }] });
  const { view } = await mountWorkspace(t, scenario);
  const release = scenario.control.hold("cliProfile.list");
  await click(modelCheckbox(view, model));
  await click(find(view, "button[aria-label='Step 2: Create Project & Team']"));
  await click(find(view, "button[aria-label='Step 1: Machines & Models']"));
  await click(modelCheckbox(view, model));
  await act(async () => release());
  assert.equal(scenario.requests("cliProfile.create").length, 1);
  assert.ok(modelCheckbox(view, model).checked);
  assert.equal(modelCheckbox(view, model).disabled, false);
});

test("Machines & Models retains agy tier verification while the Manager model picker marks only the selection", limit, async t => {
  const scenario = v2Scenario();
  const model = "gemini-high";
  scenario.storeMachine({ ...sshWorker, cliHealth: [{ cli: "agy", versionStatus: "supported", login: "loggedIn",
    models: [{ model, levels: [] }] }] });
  scenario.storeProfile({ id: "cli-profile:legacy", config: { name: model, cli: "agy", model,
    flags: [], machineId: sshWorker.id, reasoning: "high" } });
  scenario.storeProfile({ id: "cli-profile:other", config: { name: "Other", cli: "codex", model: "gpt-5.4", flags: [] } });
  const { view } = await mountWorkspace(t, scenario);
  await click(find(view, "button[aria-label='Step 1: Machines & Models']"));
  assert.ok(modelCheckbox(view, "gemini").checked);
  const row = modelRow(view, "gemini");
  assert.equal(find(row, "button[aria-pressed='true']").textContent, "high");
  await click(find(row, "button", /^Test$/));
  assert.deepEqual(scenario.requests("machine.testModel"), [{ machineId: sshWorker.id, cli: "agy", model, reasoning: null }]);
  assert.ok(find(row, ".verify-ok svg[aria-label='Verified']"));
  await click(find(view, "button[aria-label='Step 2: Create Project & Team']"));
  await click(find(view, "button[aria-label='Manager model']"));
  const list = find(document.body, "[role='listbox'][aria-label='Manager model']");
  const option = find(list, "[role='option'][aria-selected='true']", "gemini");
  assert.equal(option.querySelector(".model-id")?.textContent, "gemini");
  assert.equal(option.querySelector(".tier-chip")?.textContent, "high");
  assert.ok(find(option, "svg.combo-selected-check"));
  assert.equal(find(list, "[role='option'][aria-selected='false']", "gpt-5.4").querySelector(".combo-selected-check"), null);
  assert.equal(list.querySelector("[aria-label='Verified'], .combo-verified"), null);
  await click(find(view, "button[aria-label='Step 1: Machines & Models']"));
  assert.ok(find(modelRow(view, "gemini"), ".verify-ok svg[aria-label='Verified']"));
});

test("Machines & Models retries only remaining profiles after a partial delete with delayed updates", limit, async t => {
  const scenario = v2Scenario();
  const model = "gpt-5.4";
  scenario.storeMachine(sshWorker);
  const config = { name: model, cli: "codex" as const, machineId: sshWorker.id, model, flags: [] };
  for (const tier of ["high", "xhigh"]) scenario.storeProfile({ id: "cli-profile:" + tier, config: { ...config, reasoning: tier } });
  let failOnce = true;
  scenario.control.handle("cliProfile.delete", ({ id }) => {
    if (id === "cli-profile:xhigh" && failOnce) {
      failOnce = false;
      throw new FakeRpcError("Could not delete xhigh", -32603);
    }
    if (!scenario.profiles.delete(id)) throw new FakeRpcError("Profile already deleted", -32602);
    return null;
  });
  const { view } = await mountWorkspace(t, scenario);
  const dialog = find(view, "dialog.ob-dialog[open]");
  await click(find(dialog, "button[aria-label='Step 1: Machines & Models']"));
  const checkbox = modelCheckbox(dialog, model);
  await click(checkbox);
  assert.match(find(dialog, "[role='alert']").textContent!, /Could not delete xhigh/);
  await click(checkbox);
  assert.deepEqual(scenario.requests("cliProfile.delete"), [
    { id: "cli-profile:high" }, { id: "cli-profile:xhigh" }, { id: "cli-profile:xhigh" },
  ]);
  assert.equal(scenario.profiles.size, 0);
});

test("Machines & Models enables an unselected model at its recommended tier before testing", limit, async t => {
  const scenario = v2Scenario();
  scenario.storeMachine({
    ...sshWorker,
    cliHealth: [
      { cli: "claude", versionStatus: "supported", login: "loggedIn", models: [
        { model: "opus", levels: ["medium", "high", "max"] }, { model: "haiku", levels: ["medium", "low"] },
      ] },
      { cli: "agy", versionStatus: "supported", login: "loggedIn", models: [{ model: "gemini-pro-orchestrator", levels: [] }] },
    ],
  });
  const { view } = await mountWorkspace(t, scenario);
  const dialog = find(view, "dialog.ob-dialog[open]");
  assert.equal(all(modelRow(dialog, "gemini-pro-orchestrator"), "button[aria-pressed]").length, 0);
  for (const [cli, model, reasoning] of [
    ["claude", "opus", "high"], ["claude", "haiku", "medium"], ["agy", "gemini-pro-orchestrator", null],
  ] as const) {
    const row = modelRow(dialog, model);
    const start = scenario.control.requests.length;
    await click(find(row, "button", /^Test$/));
    await until(view, () => row.querySelector(".verify-ok")?.textContent?.trim() === "380ms");
    assert.ok(find(row, '.verify-ok svg[aria-label="Verified"]'));
    const calls = scenario.control.requests.slice(start).filter(call =>
      call.method === "cliProfile.create" || call.method === "machine.testModel");
    assert.deepEqual(calls.map(call => call.method), ["cliProfile.create", "machine.testModel"]);
    assert.equal(calls[0].params.input.reasoning, reasoning);
    assert.deepEqual(calls[1].params.input, { machineId: sshWorker.id, cli, model, reasoning });
    assert.equal(modelCheckbox(dialog, model).checked, true);
  }
});

test("Onboarding Step 1 discovers CliHealth.models, toggles CliProfile with machineId, tests models, validates SSH login host, layers Escape cleanly, and opens only onboarding when local hc is unsupported", limit, async t => {
  const scenario = v2Scenario();
  scenario.storeMachine({
    id: "machine:dev",
    config: { name: "dev-linux", canSleep: false, profileId: null },
    address: { kind: "ssh", host: "dev-linux" },
    hcMachineId: "dev",
    hcVersion: "0.1.22",
    hcVersionStatus: "supported",
    setup: { kind: "ready" },
    connection: "online",
    cliHealth: [
      { cli: "codex", version: "0.98.0", versionStatus: "supported", login: "loggedIn", models: [{ model: "gpt-5.4", levels: ["high", "xhigh"] }] },
      { cli: "claude", version: "2.1.0", versionStatus: "supported", login: "loggedOut", models: [] },
    ],
    toolHealth: [],
  });
  scenario.storeMachine({
    id: "machine:bad",
    config: { name: "bad-host", canSleep: false, profileId: null },
    address: { kind: "ssh", host: "bad host; rm -rf /" },
    hcMachineId: "bad",
    hcVersion: "0.1.22",
    hcVersionStatus: "supported",
    setup: { kind: "ready" },
    connection: "online",
    cliHealth: [
      { cli: "claude", version: "2.1.0", versionStatus: "supported", login: "loggedOut", models: [] },
    ],
    toolHealth: [],
  });
  scenario.storeProfile({
    id: "cli-profile:unbound",
    config: { name: "shared-opus", cli: "claude", model: "opus", reasoning: null, flags: [] },
  });
  scenario.testResults.set("machine:dev:codex:gpt-5.4:xhigh", { ok: true, latencyMs: 342, detail: null });

  const { view } = await mountWorkspace(t, scenario, createDesktop(null, { supported: false, version: "0.1.20" }));

  assert.equal(view.querySelectorAll("dialog[open]").length, 1);
  const dialog = find(view, "dialog.ob-dialog[open]");
  await click(find(dialog, "button[aria-label='Step 1: Machines & Models']"));
  assert.match(dialog.textContent!, /1 of 2/);
  assert.match(dialog.textContent!, /herdr-core 0\.1\.22 or newer required/);

  const testSelectedBtn = find<HTMLButtonElement>(dialog, "button", /Test selected/);
  assert.equal(testSelectedBtn.textContent, "Test selected (0)");
  assert.equal(testSelectedBtn.disabled, true);

  t.mock.getter(globalThis, "navigator", () => page.navigator as unknown as Navigator);
  t.mock.method(page.navigator.clipboard, "writeText", async () => { throw Error("Permission denied"); });
  await click(find(dialog, "button", "Sign in via terminal"));
  assert.match(dialog.textContent!, /ssh -t dev-linux claude auth login/);
  const fallback = find<HTMLTextAreaElement>(dialog, ".toast-item[role='alert'] textarea");
  assert.equal(fallback.value, "ssh -t dev-linux claude auth login");

  await click(find(dialog, "button[role='tab']", "bad-host"));
  await click(find(dialog, "button", "Sign in via terminal"));
  assert.match(find(dialog, ".inline-alert[role='alert']").textContent!, /Invalid SSH host name/);
  assert.equal(dialog.textContent!.includes("ssh -t bad host"), false);

  await click(find(dialog, "button[role='tab']", "dev-linux"));
  const checkbox = modelCheckbox(dialog, "gpt-5.4");
  assert.equal(checkbox.checked, false);
  await click(checkbox);
  await until(view, () => checkbox.checked);
  const row = modelRow(dialog, "gpt-5.4");
  assert.equal(find(row, "button", /^xhigh$/).getAttribute("aria-pressed"), "true");
  assert.equal(find<HTMLButtonElement>(dialog, "button", /Test selected/).textContent, "Test selected (1)");
  assert.deepEqual(scenario.requests("cliProfile.create"), [{
    name: "dev-linux · gpt-5.4 · xhigh",
    cli: "codex",
    model: "gpt-5.4",
    reasoning: "xhigh",
    flags: [],
    machineId: "machine:dev",
  }]);

  await click(find(row, "button", /^Test$/));
  await until(view, () => row.querySelector(".verify-ok")?.textContent?.trim() === "342ms");
  assert.ok(find(row, '.verify-ok svg[aria-label="Verified"]'));
  assert.deepEqual(scenario.requests("machine.testModel"), [{
    machineId: "machine:dev",
    cli: "codex",
    model: "gpt-5.4",
    reasoning: "xhigh",
  }]);

  await click(find(dialog, "button", "Rescan"));
  assert.deepEqual(scenario.requests("machine.check"), [{ id: "machine:dev" }]);

  const addTrigger = find<HTMLButtonElement>(dialog, "button", "+ Add machine");
  addTrigger.focus();
  await click(addTrigger);
  const addModal = find(dialog, "dialog[open][aria-label='Add machine']");
  await act(async () => {
    page.document.dispatchEvent(new page.KeyboardEvent("keydown", { key: "Escape", bubbles: true }) as never);
  });
  assert.equal(dialog.contains(addModal), false);
  assert.equal(document.activeElement, addTrigger);
  assert.equal(view.querySelectorAll("dialog.ob-dialog[open]").length, 1);

  await click(find(dialog, "button", "+ Add machine"));
  const addModal2 = find(dialog, "dialog[open][aria-label='Add machine']");
  await click(find(addModal2, "[role='tab']", "Import from ~/.ssh/config"));
  assert.match(addModal2.textContent!, /control server's ~\/\.ssh\/config/i);
  await until(view, () => addModal2.textContent!.includes("gpu-box-01"));
  await type(find(addModal2, "input[aria-label='Filter SSH config hosts']"), "gpu");
  assert.equal(addModal2.textContent!.includes("mac-studio"), false);
  await click(find(addModal2, "button", "Connect & Scan"));
  await until(view, () => !dialog.contains(addModal2));
  assert.deepEqual(scenario.requests("machine.create"), [{
    address: { kind: "ssh", host: "gpu-box-01" },
    config: { name: "gpu-box-01", canSleep: false },
  }]);

  await click(find(dialog, "button", "Set up later"));
  assert.equal(view.querySelectorAll("dialog.ob-dialog[open]").length, 0);
  const setupBtn = find(view, ".checklist-entry-btn");
  assert.match(setupBtn.textContent!, /Setup guide/);
  assert.match(setupBtn.textContent!, /1\/2/);
  await click(setupBtn);
  assert.match(find(view, "dialog.ob-dialog[open]").textContent!, /2 of 2/);
  await click(find(view, "dialog.ob-dialog[open] button", "Set up later"));
  await click(find(view, ".checklist-entry button", "Hide"));
  assert.equal(view.querySelectorAll(".checklist-entry").length, 0);
});

function trackerInput(dialog: Element) {
  const input = find<HTMLInputElement>(dialog, 'input[name="trackerUrl"]');
  assert.equal(input.placeholder, "https://linear.app/workspace or https://github.com/org/repo/issues");
  assert.match(dialog.textContent!, /automatically link.*ticket.*work item ID/i);
  return input;
}

test("Onboarding Step 2 creates minimal plain-folder Manager-only project with zero legacy fields and empty Team roles", limit, async t => {
  const scenario = v2Scenario();
  scenario.storeProfile({
    id: "cli-profile:legacy",
    config: { name: "Legacy", cli: "agy", model: "legacy-model", flags: [] },
  });
  scenario.storeMachine({ ...sshWorker, connection: "offline" });
  scenario.storeProfile({
    id: "cli-profile:offline",
    config: { name: "Offline", cli: "codex", model: "offline-model", flags: [], machineId: sshWorker.id },
  });
  scenario.storeMachine({
    id: "machine:dev",
    config: { name: "dev-linux", canSleep: false, profileId: null },
    address: { kind: "ssh", host: "dev-linux" },
    hcMachineId: "dev",
    hcVersion: "0.1.22",
    hcVersionStatus: "supported",
    setup: { kind: "ready" },
    connection: "online",
    cliHealth: [],
    toolHealth: [],
  });
  scenario.storeProfile({
    id: "cli-profile:p1",
    config: { name: "dev-linux · gpt-5.4 · high", cli: "codex", model: "gpt-5.4", reasoning: "high", flags: [], machineId: "machine:dev" },
  });
  const { view } = await mountWorkspace(t, scenario);

  const dialog = find(view, "dialog.ob-dialog[open]");
  assert.match(dialog.textContent!, /2 of 2/);
  assert.match(find(dialog, "button[aria-label='Manager model']").textContent!, /gpt-5\.4.*dev-linux/);
  assert.ok(find(dialog, ".section-label", /Manager.*Required to start chatting/));
  assert.ok(find(dialog, ".field-label", /Manager model.*CLI Profile/));
  for (const legacy of ["Integration branch", "Worktree root", "Hosting URL", "Prepare command", "Cleanup command"])
    assert.equal(dialog.textContent!.includes(legacy), false, `Must not expose legacy field ${legacy}`);

  assert.equal(dialog.querySelectorAll(".role-toggle[aria-pressed=true]").length, 0);

  assert.equal(find(dialog, "label[for='project-folder-input']").textContent, "Project folder");
  assert.ok(find(dialog, ".field-label-aux", "on dev-linux"));
  assert.equal(find<HTMLButtonElement>(dialog, "button", "Browse...").disabled, false);
  const folder = find<HTMLInputElement>(dialog, "#project-folder-input");
  assert.equal(folder.placeholder, "/home/user/workspace/my-project");
  await type(folder, "/Users/me/notes");
  assert.match(dialog.textContent!, /looks like a local macOS folder.*dev-linux/);
  assert.equal(find<HTMLInputElement>(dialog, "#project-name-input").value, "notes");
  await until(view, () => dialog.textContent!.includes("Plain folder mode"));
  await type(trackerInput(dialog), "https://linear.app/workspace");

  await click(find(dialog, "button", "Create & Start Chat"));
  await until(view, () => view.querySelectorAll("dialog.ob-dialog[open]").length === 0);

  assert.deepEqual(scenario.requests("project.create"), [{
    name: "notes", trackerUrl: "https://linear.app/workspace",
    primaryMachineId: "machine:dev",
    repositories: [{ machineId: "machine:dev", path: "/Users/me/notes" }],
  }]);
  assert.deepEqual(scenario.requests("team.create"), [{
    projectId: "project:new1",
    config: { name: "Manager Only", roles: [] },
  }]);
  assert.match(find(view, ".sidebar").textContent!, /notes/);
  assert.match(find(view, ".sidebar").textContent!, /folder/);
  assert.equal(view.querySelectorAll(".tree-team-block").length, 0);
  assert.match(find(view, ".closure-strip").textContent!, /Draft/);
  assert.equal(view.querySelector(".session-view-switch"), null);
});

test("Returning from Machines & Models refreshes the project default and preserves explicit Manager and folder choices", limit, async t => {
  const scenario = v2Scenario();
  scenario.storeMachine({
    ...sshWorker,
    cliHealth: [{ cli: "codex", versionStatus: "supported", login: "loggedIn", models: [{ model: "new-model", levels: [] }] }],
  });
  scenario.storeProfile({ id: "legacy", config: { cli: "agy", name: "Legacy", model: "legacy-model", flags: [] } });
  scenario.storeRole({ id: "role:rd", config: { name: "RD", instructions: "", writesCode: true } });
  const { view } = await mountWorkspace(t, scenario);
  const dialog = find(view, "dialog.ob-dialog[open]");
  await type(find(dialog, "#project-folder-input"), "/srv/keep");
  await click(find(dialog, ".field-label button", 'Connect "This desktop"'));
  await click(modelCheckbox(dialog, "new-model"));
  await until(view, () => modelCheckbox(dialog, "new-model").checked);
  await click(find(dialog, "button", "Continue"));
  const manager = find(dialog, "button[aria-label='Manager model']");
  assert.match(manager.textContent!, /new-model/);
  await click(find(dialog, "button.role-toggle", "RD"));
  assert.match(find(dialog, "button[aria-label='RD model']").textContent!, /new-model/);
  assert.equal(find<HTMLInputElement>(dialog, "#project-folder-input").value, "/srv/keep");
  await click(manager);
  await click(find(page.document.body as unknown as Element, "[role='option']", "legacy-model"));
  await click(find(dialog, "button", "Back"));
  await click(find(dialog, "button", "Continue"));
  assert.match(find(dialog, "button[aria-label='Manager model']").textContent!, /legacy-model/);
  assert.equal(find<HTMLInputElement>(dialog, "#project-folder-input").value, "/srv/keep");
});

test("Project folder probes debounce edits, discard stale replies and submit Git on the selected machine", limit, async t => {
  const scenario = v2Scenario();
  const server: Machine = { ...sshWorker, id: "server", address: { kind: "control" } };
  scenario.storeMachine(server);
  scenario.storeMachine(sshWorker);
  scenario.storeProfile({ id: "any", config: { name: "Any", model: "any", cli: "codex", flags: [] } });
  scenario.control.handle("project.probeDirectory", ({ machineId, path }) => {
    if (path === "/absent") return { exists: false };
    return machineId === server.id ? { exists: true, kind: "plain" } : { exists: true, kind: "git", branch: "feature/one" };
  });
  const { view } = await mountWorkspace(t, scenario);
  const dialog = find(view, "dialog.ob-dialog[open]");
  const folder = find(dialog, "#project-folder-input");
  const target = find(dialog, "#run-machine-select");
  const probe = () => scenario.requests("project.probeDirectory");
  const hint = () => find(dialog, ".info-strip").textContent!;
  await type(target, sshWorker.id);
  const releasePath = scenario.control.hold("project.probeDirectory");
  await type(folder, "/s");
  await type(folder, "/srv");
  await type(folder, "/srv/repo");
  await until(view, () => probe().length > 0);
  assert.deepEqual(probe(), [{ machineId: sshWorker.id, path: "/srv/repo" }]);
  await type(folder, "/absent");
  await type(folder, "/srv/repo");
  await act(async () => releasePath());
  assert.match(hint(), /Checking/);
  await until(view, () => hint().includes("Git repository detected (feature/one)"));
  assert.ok(find(dialog, ".info-strip .dot-green"));
  await type(folder, "/absent");
  await until(view, () => hint().includes("does not exist"));
  assert.doesNotMatch(hint(), /Plain folder mode/);
  const releaseMachine = scenario.control.hold("project.probeDirectory");
  await type(folder, "/srv/team");
  await until(view, () => probe().length === 4);
  await type(target, server.id);
  await act(async () => releaseMachine());
  assert.match(hint(), /Checking/);
  await until(view, () => hint().includes("Plain folder mode"));
  assert.deepEqual(probe().at(-1), { machineId: server.id, path: "/srv/team" });
  await type(target, sshWorker.id);
  await type(find(dialog, "#project-name-input"), "Team");
  await click(find(dialog, "button", "Create & Start Chat"));
  await until(view, () => !view.contains(dialog));
  assert.deepEqual(scenario.requests("project.create"), [{
    name: "Team", repository: "Team", primaryMachineId: sshWorker.id,
    repositories: [{ machineId: sshWorker.id, path: "/srv/team" }],
  }]);
});

test("Onboarding browses an SSH Machine from home, filters and opens folders, then confirms a Git branch", limit, async t => {
  const scenario = v2Scenario();
  const machineId = sshWorker.id;
  const home = "/home/dev";
  const workspace = home + "/workspace";
  const repo: DirectoryEntry = { name: "Troupe", path: workspace + "/Troupe", kind: "git", branch: "feature/one" };
  const notes: DirectoryEntry = { name: "notes", path: workspace + "/notes", kind: "plain" };
  scenario.storeMachine(sshWorker);
  scenario.storeProfile({ id: "any", config: { name: "Any", model: "any", cli: "codex", flags: [] } });
  scenario.control.handle("project.listDirectories", ({ path }) => path === workspace
    ? directoryListing(workspace, [notes, repo])
    : directoryListing(path ?? home));
  scenario.control.handle("project.probeDirectory", () => ({ exists: true, kind: "git", branch: "release" }));
  const { view } = await mountWorkspace(t, scenario);
  const dialog = find(view, "dialog.ob-dialog[open]");
  const release = scenario.control.hold("project.listDirectories");
  const browser = await openFolderBrowser(dialog, "worker");
  assert.ok(find(browser, ".modal-head .dot-green[role='img'][aria-label='online']"));
  assert.equal(all(browser, "button", "System Finder...").length, 0);
  assert.deepEqual(scenario.requests("project.listDirectories"), [{ machineId }]);
  assert.match(browser.textContent!, /Loading/i);
  await act(async () => release());
  await click(find(browser, "button", /^workspace$/));
  const list = () => find(browser, "[role='listbox'][aria-label='Folders']");
  const entry = (name: string) => find(list(), "button[role='option']", name);
  assert.doesNotMatch(browser.textContent!, /Showing the first/);
  assert.ok(!list().querySelector("[role='option'][aria-label]"), "Keep the folder kind and branch in the accessible option name");
  assert.match(find(entry("Troupe"), ".mono").textContent!, /Git · feature\/one/);
  assert.match(entry("notes").textContent!, /Folder/);
  const filter = find(browser, "input[aria-label='Filter folders']");
  await type(filter, "absent");
  assert.match(browser.textContent!, /No matching folders\./);
  await type(filter, "ROU");
  await menuKey(filter, "Enter");
  assert.equal(find(list(), "[role='option'] .folder-entry-name").textContent, "Troupe");
  assert.deepEqual(scenario.requests("project.listDirectories"), [{ machineId }, { machineId, path: workspace }]);
  await type(filter, "");
  await act(async () => { entry("notes").dispatchEvent(new page.MouseEvent("dblclick", { bubbles: true }) as never); });
  assert.match(browser.textContent!, /This folder is empty\./);
  await click(find(browser, "button[aria-label='Parent folder']"));
  await click(find(browser, "button", /^dev$/));
  await click(find(browser, "button[aria-label='Edit path']"));
  const path = find<HTMLInputElement>(browser, "input[aria-label='Folder path']");
  assert.equal(path.value, home);
  await type(path, "/");
  await menuKey(path, "Enter");
  assert.ok(find<HTMLButtonElement>(browser, "button[aria-label='Parent folder']").disabled);
  await click(find(browser, "button", /^Home$/));
  await click(find(browser, "button[aria-label='Edit path']"));
  await type(find(browser, "input[aria-label='Folder path']"), workspace);
  await click(find(browser, "button", /^Go$/));
  assert.deepEqual(scenario.requests("project.listDirectories"), [
    { machineId }, ...[workspace, notes.path, workspace, home, "/", home, workspace].map(path => ({ machineId, path })),
  ]);
  await click(entry("Troupe"));
  assert.equal(entry("Troupe").getAttribute("aria-selected"), "true");
  const folder = find<HTMLInputElement>(dialog, "#project-folder-input");
  assert.equal(folder.value, "");
  const releaseProbe = scenario.control.hold("project.probeDirectory");
  await click(find(browser, "button", 'Select "Troupe"'));
  assert.ok(!browser.isConnected);
  assert.equal(folder.value, repo.path);
  assert.equal(find<HTMLInputElement>(dialog, "#project-name-input").value, "Troupe");
  assert.ok(find(dialog, ".field-label-aux", "Auto-filled from folder name"));
  const status = () => find(dialog, "#project-folder-status").textContent!;
  assert.match(status(), /Git repository detected \(feature\/one\)/);
  await until(view, () => scenario.requests("project.probeDirectory").length > 0);
  assert.deepEqual(scenario.requests("project.probeDirectory"), [{ machineId, path: repo.path }]);
  await act(async () => releaseProbe());
  assert.match(status(), /Git repository detected \(release\)/);
  const reopened = await openFolderBrowser(dialog, "worker");
  assert.deepEqual(scenario.requests("project.listDirectories").at(-1), { machineId, path: repo.path });
  await click(find(reopened, "button", 'Select "Troupe"'));
  assert.match(status(), /Git repository detected \(release\)/);
  await click(find(dialog, "button", "Create & Start Chat"));
  await until(view, () => !dialog.isConnected);
  assert.deepEqual(scenario.requests("project.create"), [{
    name: "Troupe", repository: "Troupe", primaryMachineId: machineId, repositories: [{ machineId, path: repo.path }],
  }]);
});

async function truncatedFolderBrowser(t: TestContext) {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const scenario = v2Scenario();
  scenario.storeMachine(sshWorker);
  scenario.storeProfile({ id: "any", config: { name: "Any", model: "any", cli: "codex", flags: [] } });
  const home = "/home/dev";
  const folders = (path: string, ...names: string[]) =>
    directoryListing(path, names.map(name => ({ name, path: path + "/" + name, kind: "plain" })));
  scenario.control.handle("project.listDirectories", ({ path, query }) => {
    if (path && path !== home) return folders(path, "child");
    if (!query) return { ...folders(home, "alpha", "bravo", "charlie"), truncated: true };
    if (query === "many") return { ...folders(home, "many-one", "many-two"), truncated: true };
    if (query === "none") return folders(home);
    return folders(home, "remote-" + query);
  });
  const mounting = mountWorkspace(t, scenario);
  await new Promise<void>(resolve => setImmediate(resolve));
  t.mock.timers.tick(5);
  const { view } = await mounting;
  const dialog = find(view, "dialog.ob-dialog[open]");
  const browser = await openFolderBrowser(dialog, "worker");
  const filter = find<HTMLInputElement>(browser, "input[aria-label='Filter folders']");
  const tick = (ms: number) => act(async () => t.mock.timers.tick(ms));
  const requests = () => scenario.requests("project.listDirectories");
  const names = () => all(browser, ".folder-entry-name").map(el => el.textContent);
  return { browser, dialog, filter, tick, requests, names, control: scenario.control, storeMachine: scenario.storeMachine, home };
}

test("Truncated folders debounce on the selected Machine and keep searching after a short result", limit, async t => {
  const { browser, filter, tick, requests, names, control, home } = await truncatedFolderBrowser(t);
  const machineId = sshWorker.id;
  assert.match(browser.textContent!, /Showing the first 3 folders.*search all folders/i);
  const release = control.holdOnce("project.listDirectories");
  await type(filter, "z");
  await tick(150);
  await type(filter, "  ZeB  ");
  await tick(179);
  assert.deepEqual(requests(), [{ machineId }]);
  await tick(1);
  assert.deepEqual(requests().at(-1), { machineId, path: home, query: "ZeB" });
  assert.ok(find(browser, "[role=listbox][aria-busy=true] [role=status]", /Searching folders/));
  assert.ok(document.activeElement === filter && !filter.disabled && !filter.readOnly);
  await menuKey(filter, "Enter");
  assert.equal(requests().length, 2);
  await act(async () => release());
  assert.deepEqual(names(), ["remote-ZeB"]);
  assert.doesNotMatch(browser.textContent!, /Showing the first/);
  await type(filter, "many");
  const ime = new page.KeyboardEvent("keydown", { key: "Enter", isComposing: true, bubbles: true, cancelable: true });
  await act(async () => { filter.dispatchEvent(ime as never); });
  assert.equal(ime.defaultPrevented, false);
  assert.equal(requests().length, 2);
  assert.ok((await menuKey(filter, "Enter")).defaultPrevented);
  assert.deepEqual(requests().at(-1), { machineId, path: home, query: "many" });
  assert.match(browser.textContent!, /Showing the first 2 matching folders.*narrow/i);
  await tick(200);
  assert.equal(requests().length, 3);
  await click(find(browser, "button", "enter a path"));
  assert.equal(find<HTMLInputElement>(browser, "input[aria-label='Folder path']").value, home);
  await click(find(browser, ".folder-path-bar button", "Cancel"));
  await type(filter, "none");
  await tick(180);
  assert.match(browser.textContent!, /No matching folders/);
  await type(filter, " ");
  assert.deepEqual(names(), ["alpha", "bravo", "charlie"]);
  await click(find(browser, "button", "enter a path"));
  assert.equal(find<HTMLInputElement>(browser, "input[aria-label='Folder path']").value, home);
});

test("Truncated folders discard out-of-order searches and immediately restore the cached list on clear", limit, async t => {
  const { browser, filter, tick, requests, names, control } = await truncatedFolderBrowser(t);
  const older = control.holdOnce("project.listDirectories");
  await type(filter, "old");
  await tick(180);
  await type(filter, "new");
  await tick(180);
  assert.deepEqual(names(), ["remote-new"]);
  await act(async () => older());
  assert.deepEqual(names(), ["remote-new"]);
  const release = control.holdOnce("project.listDirectories");
  await type(filter, "late");
  await tick(180);
  await type(filter, "");
  assert.deepEqual(names(), ["alpha", "bravo", "charlie"]);
  assert.ok(find(browser, "[role=listbox][aria-busy=false]"));
  await act(async () => release());
  await type(filter, "pending");
  await type(filter, "   ");
  await tick(200);
  assert.equal(requests().length, 4);
  assert.deepEqual(names(), ["alpha", "bravo", "charlie"]);
});

test("Truncated folders keep the filter and base list after search errors and retry the exact query", limit, async t => {
  const { browser, filter, tick, requests, names, control, home } = await truncatedFolderBrowser(t);
  control.handle("project.listDirectories", () => { throw new FakeRpcError("Search failed", -32603); });
  await type(filter, "lost");
  await tick(180);
  assert.ok(find(browser, "[role=listbox] [role=alert]", "Search failed"));
  assert.equal(filter.value, "lost");
  await click(find(browser, "button[aria-label='Edit path']"));
  await click(find(browser, ".folder-path-bar button", "Cancel"));
  control.handle("project.listDirectories", () => directoryListing(home, [{ name: "lost", path: home + "/lost", kind: "plain" }]));
  await click(find(browser, "[role=listbox] button", "Retry"));
  assert.deepEqual(requests().slice(1), Array(2).fill({ machineId: sshWorker.id, path: home, query: "lost" }));
  assert.deepEqual(names(), ["lost"]);
  control.handle("project.listDirectories", () => { throw new FakeRpcError("Search failed", -32603); });
  await type(filter, "other");
  await tick(180);
  await type(filter, "");
  assert.ok(!browser.querySelector("[role=alert]"));
  assert.deepEqual(names(), ["alpha", "bravo", "charlie"]);
  assert.equal(requests().length, 4);
});

test("Truncated folders cancel searches on navigation, new folder, close and reopen", limit, async t => {
  const { browser, dialog, filter, tick, requests, names, control } = await truncatedFolderBrowser(t);
  const navigate = control.holdOnce("project.listDirectories");
  await type(filter, "old");
  await tick(180);
  assert.equal(requests().length, 2);
  await click(find(browser, ".folder-shortcuts button", "workspace"));
  await act(async () => navigate());
  assert.deepEqual(names(), ["child"]);
  assert.equal(filter.value, "");
  await type(filter, "CH");
  assert.deepEqual(names(), ["child"]);
  await tick(200);
  assert.equal(requests().length, 3);
  await click(find(browser, ".folder-crumbs button", "dev"));
  await type(filter, "pending");
  await click(find(browser, "button", "New folder"));
  await tick(200);
  assert.equal(requests().length, 4);
  await click(find(browser, ".folder-new-row button", "Cancel"));
  const close = control.holdOnce("project.listDirectories");
  await type(filter, "late");
  await tick(180);
  await click(find(browser, "button[aria-label=Close]"));
  const reopened = await openFolderBrowser(dialog, "worker");
  await act(async () => close());
  assert.equal(all(reopened, "[role=option]").length, 3);
  await type(find(reopened, "input[aria-label='Filter folders']"), "pending");
  await menuKey(reopened, "Escape");
  await tick(200);
  assert.ok(!reopened.isConnected);
  assert.equal(requests().length, 6);
});

test("Truncated folders discard late results on Machine switch and cancel the timer on disconnect", limit, async t => {
  const { browser, dialog, filter, tick, requests, control, storeMachine } = await truncatedFolderBrowser(t);
  const other: Machine = { ...sshWorker, id: "machine:other", config: { name: "other", canSleep: false } };
  await act(async () => storeMachine(other));
  const release = control.holdOnce("project.listDirectories");
  await type(filter, "worker-only");
  await tick(180);
  assert.equal(requests().length, 2);
  await type(find(dialog, "#run-machine-select"), other.id);
  assert.ok(!browser.isConnected);
  const next = await openFolderBrowser(dialog, "other");
  await act(async () => release());
  assert.equal(all(next, "[role=option]").length, 3);
  await type(find(next, "input[aria-label='Filter folders']"), "other-only");
  await act(async () => storeMachine({ ...other, connection: "offline" }));
  await tick(200);
  assert.ok(!next.isConnected);
  assert.equal(requests().length, 3);
});

test("Control server browsing retries list and create errors, selects the new folder and keeps a custom Project name", limit, async t => {
  const scenario = v2Scenario();
  const machineId = "server";
  const parentPath = "/srv/team";
  scenario.storeMachine({ ...sshWorker, id: machineId, config: { name: "GPU1", canSleep: false }, address: { kind: "control" } });
  scenario.storeProfile({ id: "any", config: { name: "Any", model: "any", cli: "codex", flags: [] } });
  scenario.control.handle("project.listDirectories", () => { throw new FakeRpcError("Could not read folder", -32603); });
  const { view } = await mountWorkspace(t, scenario);
  const dialog = find(view, "dialog.ob-dialog[open]");
  const folder = find<HTMLInputElement>(dialog, "#project-folder-input");
  const name = find<HTMLInputElement>(dialog, "#project-name-input");
  await type(folder, parentPath);
  await type(name, "Custom project");
  const browser = await openFolderBrowser(dialog, "GPU1");
  assert.match(browser.textContent!, /Could not read folder/);
  const entries: DirectoryEntry[] = [];
  scenario.control.handle("project.listDirectories", () => directoryListing(parentPath, entries));
  await click(find(browser, "button", "Retry"));
  assert.match(browser.textContent!, /This folder is empty\./);
  scenario.control.handle("project.createDirectory", ({ name, parentPath }) => {
    if (name === "taken") throw new FakeRpcError("Folder already exists", -32602);
    const created: DirectoryEntry = { name, path: parentPath + "/" + name, kind: "plain" };
    entries.push(created);
    return created;
  });
  await click(find(browser, "button", "New folder"));
  const input = () => find<HTMLInputElement>(browser, "input[aria-label='New folder name']");
  await type(input(), "../bad");
  await click(find(browser, "button", /^Create$/));
  assert.match(browser.textContent!, /single folder name/);
  assert.deepEqual(scenario.requests("project.createDirectory"), []);
  await type(input(), "taken");
  await click(find(browser, "button", /^Create$/));
  assert.match(browser.textContent!, /Folder already exists/);
  assert.equal(input().value, "taken");
  await type(input(), "new");
  await click(find(browser, "button", /^Create$/));
  assert.deepEqual(scenario.requests("project.createDirectory"), [
    { machineId, parentPath, name: "taken" }, { machineId, parentPath, name: "new" },
  ]);
  assert.deepEqual(scenario.requests("project.listDirectories"), Array(3).fill({ machineId, path: parentPath }));
  assert.doesNotMatch(browser.textContent!, /Folder already exists/);
  assert.ok(find(browser, "button[role=option][aria-selected=true]", "new"));
  assert.deepEqual(scenario.requests("project.create"), []);
  await click(find(browser, "button", 'Select "new"'));
  assert.equal(folder.value, "/srv/team/new");
  assert.equal(name.value, "Custom project");
  assert.ok(find(dialog, ".field-label-aux", "Custom name"));
  assert.match(find(dialog, "#project-folder-status").textContent!, /Plain folder mode/);
});

test("Folder browsing preserves backend errors and allows retry", limit, async t => {
  const scenario = v2Scenario();
  scenario.storeMachine(sshWorker);
  scenario.storeProfile({ id: "any", config: { name: "Any", model: "any", cli: "codex", flags: [] } });
  const { view } = await mountWorkspace(t, scenario);
  const dialog = find(view, "dialog.ob-dialog[open]");
  const browser = await openFolderBrowser(dialog, "worker");
  for (const [message, code] of [
    ["Directory does not exist", -32602],
    ["Specified path is not a directory", -32602],
    ["Directory path cannot contain control characters", -32602],
    ["Machine machine:m1 is disconnected", -32602],
    ["Machine machine:m1 is not registered", -32602],
    ["Machine command failed: trp: HOME environment variable is unset", -32603],
    ["Permission denied: /home/docs", -32603],
    ["Cannot access home directory: Permission denied", -32603],
    ["Invalid directory command result", -32603],
    ["Unexpected listing error", -32603],
  ] as const) {
    scenario.control.handle("project.listDirectories", () => { throw new FakeRpcError(message, code); });
    await click(find(browser, "button", /^Home$/));
    assert.equal(find(browser, "[role=alert] > span").textContent, message);
  }
  scenario.control.handle("project.listDirectories", () => directoryListing("/home/dev"));
  await click(find(browser, "button", "Retry"));
  await click(find(browser, "button", "New folder"));
  const input = find<HTMLInputElement>(browser, "input[aria-label='New folder name']");
  await type(input, "project");
  for (const message of [
    "Target already exists",
    "Parent directory path cannot be empty or contain control characters",
    "Directory name cannot be empty or contain control characters",
    "Enter a single directory name without path separators. Avoid . and ..",
    "Unexpected creation error",
  ] as const) {
    scenario.control.handle("project.createDirectory", () => { throw new FakeRpcError(message, -32602); });
    await click(find(browser, "button", /^Create$/));
    assert.equal(find(browser, "[role=alert]").textContent, message);
    assert.equal(input.value, "project");
  }
});

test("Cancel and Escape discard inline folder edits before closing the browser", limit, async t => {
  const scenario = v2Scenario();
  scenario.storeMachine(sshWorker);
  scenario.storeProfile({ id: "any", config: { name: "Any", model: "any", cli: "codex", flags: [] } });
  const { view } = await mountWorkspace(t, scenario);
  const dialog = find(view, "dialog.ob-dialog[open]");
  const browser = await openFolderBrowser(dialog, "worker");
  for (const cancel of ["Cancel", "Escape"]) {
    await click(find(browser, "button[aria-label='Edit path']"));
    const input = find<HTMLInputElement>(browser, "input[aria-label='Folder path']");
    assert.equal(input.value, "/home/dev");
    await type(input, "/discard");
    if (cancel === "Cancel") await click(find(browser, ".folder-path-bar button", /^Cancel$/));
    else assert.ok((await menuKey(input, "Escape")).defaultPrevented);
    assert.ok(browser.isConnected && !input.isConnected);
    assert.ok(find(browser, "nav[aria-label='Folder path'] button", /^dev$/));
    assert.equal(find<HTMLButtonElement>(browser, "button", 'Select "dev"').disabled, false);
  }
  await click(find(browser, "button", "New folder"));
  const input = find(browser, "input[aria-label='New folder name']");
  await type(input, "discard");
  assert.ok((await menuKey(input, "Escape")).defaultPrevented);
  assert.ok(browser.isConnected && !input.isConnected);
  assert.equal(find<HTMLButtonElement>(browser, "button", "New folder").disabled, false);
  assert.ok((await menuKey(browser, "Escape")).defaultPrevented);
  assert.ok(!browser.isConnected && dialog.isConnected);
  assert.deepEqual(scenario.requests("project.listDirectories"), [{ machineId: sshWorker.id }]);
  assert.deepEqual(scenario.requests("project.createDirectory"), []);
  assert.equal(find<HTMLInputElement>(dialog, "#project-folder-input").value, "");
});

test("A late shortcut reply cannot replace a newer folder in the same browser", limit, async t => {
  const scenario = v2Scenario();
  scenario.storeMachine(sshWorker);
  scenario.storeProfile({ id: "any", config: { name: "Any", model: "any", cli: "codex", flags: [] } });
  const { view, client } = await mountWorkspace(t, scenario);
  const dialog = find(view, "dialog.ob-dialog[open]");
  const browser = await openFolderBrowser(dialog, "worker");
  const call = client.call.bind(client);
  let release!: () => void;
  const delay = new Promise<void>(resolve => { release = resolve; });
  t.mock.method(client, "call", async (...args: Parameters<typeof call>) => {
    const result = await call(...args);
    await delay;
    return result;
  }, { times: 1 });
  await click(find(browser, "button", /^workspace$/));
  await click(find(browser, "button", /^Home$/));
  assert.deepEqual(scenario.requests("project.listDirectories").slice(1), [
    { machineId: sshWorker.id, path: "/home/dev/workspace" }, { machineId: sshWorker.id, path: "/home/dev" },
  ]);
  assert.ok(find(browser, "button", 'Select "dev"'));
  await act(async () => release());
  await click(find(browser, "button", 'Select "dev"'));
  assert.equal(find<HTMLInputElement>(dialog, "#project-folder-input").value, "/home/dev");
});

test("A Machine switch discards a pending directory list and keeps paths editable on disconnected Machines", limit, async t => {
  const scenario = v2Scenario();
  const offline: Machine = { ...sshWorker, id: "other", config: { name: "other", canSleep: false }, connection: "offline" };
  scenario.storeMachine(sshWorker);
  scenario.storeMachine(offline);
  scenario.storeProfile({ id: "any", config: { name: "Any", model: "any", cli: "codex", flags: [] } });
  const { view } = await mountWorkspace(t, scenario);
  const dialog = find(view, "dialog.ob-dialog[open]");
  const release = scenario.control.hold("project.listDirectories");
  const browser = await openFolderBrowser(dialog, "worker");
  await type(find(dialog, "#run-machine-select"), offline.id);
  assert.ok(!browser.isConnected);
  await act(async () => release());
  assert.ok(!dialog.querySelector(".folder-browser-dialog"));
  const browse = find<HTMLButtonElement>(dialog, "button", "Browse...");
  assert.equal(browse.disabled, true);
  const folder = find<HTMLInputElement>(dialog, "#project-folder-input");
  assert.equal(folder.disabled || folder.readOnly, false);
  await type(folder, "/srv/offline");
  assert.equal(find<HTMLInputElement>(dialog, "#project-name-input").value, "offline");
  await act(async () => scenario.storeMachine({ ...offline, connection: "connecting" }));
  assert.equal(browse.disabled, true);
  await act(async () => scenario.storeMachine({ ...offline, connection: "online" }));
  assert.equal(browse.disabled, false);
  const reconnected = await openFolderBrowser(dialog, "other");
  await act(async () => scenario.storeMachine(offline));
  assert.ok(!reconnected.isConnected);
  await act(async () => scenario.storeMachine({ ...offline, connection: "online" }));
  assert.ok(!dialog.querySelector(".folder-browser-dialog"), "Reconnecting must not reopen a discarded browser");
  assert.deepEqual(scenario.requests("project.listDirectories"), [
    { machineId: sshWorker.id }, { machineId: offline.id, path: "/srv/offline" },
  ]);
});

test("Escape cancels a pending folder creation, then closes the browser and Create Project & Team in turn", limit, async t => {
  const { scenario } = roleConfigScenario();
  scenario.control.handle("project.createDirectory", ({ parentPath, name }) => ({ name, path: parentPath + "/" + name, kind: "plain" }));
  const release = scenario.control.hold("project.createDirectory");
  const { view } = await mountWorkspace(t, scenario);
  await click(find(view, "aside.sidebar button[aria-label='New project']"));
  const modal = find(view, "dialog[open][aria-label='Create Project & Team']");
  await type(find(modal, "#run-machine-select"), "machine:primary");
  const browser = await openFolderBrowser(modal, "worker");
  await click(find(browser, "button", "New folder"));
  await type(find(browser, "input[aria-label='New folder name']"), "late");
  await click(find(browser, "button", /^Create$/));
  assert.equal(scenario.requests("project.createDirectory").length, 1);
  assert.ok((await menuKey(browser, "Escape")).defaultPrevented);
  assert.ok(browser.isConnected && modal.isConnected);
  assert.ok(!browser.querySelector("input[aria-label='New folder name']"));
  assert.equal(find<HTMLButtonElement>(browser, "button", "New folder").disabled, false);
  await act(async () => release());
  assert.equal(scenario.requests("project.listDirectories").length, 1);
  assert.equal(find<HTMLButtonElement>(browser, "button", 'Select "dev"').disabled, false);
  assert.equal(find<HTMLInputElement>(modal, "#project-folder-input").value, "");
  assert.ok((await menuKey(browser, "Escape")).defaultPrevented);
  assert.ok(!browser.isConnected && modal.isConnected);
  assert.ok((await menuKey(modal, "Escape")).defaultPrevented);
  assert.ok(!modal.isConnected);
  assert.deepEqual(scenario.requests("project.create"), []);
});

for (const isGit of [true, false]) {
  test(`Browse keeps a confirmed ${isGit ? "Git" : "plain"} folder when the follow-up probe fails`, limit, async t => {
    const scenario = v2Scenario();
    const machine = { ...sshWorker, address: { kind: "desktop" as const, clientId: "desk" } };
    scenario.storeMachine(machine);
    scenario.storeProfile({ id: "any", config: { name: "Any", model: "any", cli: "codex", flags: [] } });
    const path = "/workspace/selected";
    const { view } = await mountWorkspace(t, scenario, createDesktop({ path, isGit }));
    const dialog = find(view, "dialog.ob-dialog[open]");
    scenario.control.handle("project.probeDirectory", () => { throw new FakeRpcError("Machine busy", -32000); });
    const release = scenario.control.hold("project.probeDirectory");
    await chooseSystemFolder(dialog, "worker");
    await until(view, () => scenario.requests("project.probeDirectory").length === 1);
    await act(async () => release());
    assert.match(find(dialog, ".info-strip").textContent!, isGit ? /Git repository detected/ : /Plain folder mode/);
    await click(find(dialog, "button", "Create & Start Chat"));
    await until(view, () => !view.contains(dialog));
    assert.deepEqual(scenario.requests("project.create"), [{
      name: "selected", ...(isGit ? { repository: "selected" } : {}), primaryMachineId: machine.id,
      repositories: [{ machineId: machine.id, path }],
    }]);
  });
}

for (const firstResult of ["missing", "unknown"]) {
  test(`Project creation retries the ${firstResult} folder probe and submits the newly detected Git repository`, limit, async t => {
    const scenario = v2Scenario();
    scenario.storeMachine(sshWorker);
    scenario.storeProfile({ id: "any", config: { name: "Any", model: "any", cli: "codex", flags: [] } });
    scenario.control.handle("project.probeDirectory", () => {
      if (firstResult === "missing") return { exists: false };
      throw new FakeRpcError("Machine busy", -32000);
    });
    const { view } = await mountWorkspace(t, scenario);
    const dialog = find(view, "dialog.ob-dialog[open]");
    const path = "/srv/new-repo";
    await type(find(dialog, "#project-folder-input"), path);
    const hint = firstResult === "missing" ? "does not exist" : "Could not verify";
    await until(view, () => find(dialog, ".info-strip").textContent!.includes(hint));
    scenario.control.handle("project.probeDirectory", () => ({ exists: true, kind: "git" }));
    await click(find(dialog, "button", "Create & Start Chat"));
    await until(view, () => !view.contains(dialog));
    const input = { machineId: sshWorker.id, path };
    assert.deepEqual(scenario.requests("project.probeDirectory"), [input, input]);
    assert.deepEqual(scenario.requests("project.create"), [{
      name: "new-repo", repository: "new-repo", primaryMachineId: sshWorker.id, repositories: [input],
    }]);
  });
}

test("Create Project links errors on blur, focuses the first invalid field and blocks a missing folder", limit, async t => {
  const scenario = v2Scenario();
  scenario.storeMachine(sshWorker);
  scenario.storeProfile({ id: "any", config: { name: "Any", model: "any", cli: "codex", flags: [] } });
  scenario.control.handle("project.probeDirectory", () => ({ exists: false }));
  const { view } = await mountWorkspace(t, scenario);
  const dialog = find(view, "dialog.ob-dialog[open]");
  const folder = find<HTMLInputElement>(dialog, "#project-folder-input");
  const name = find<HTMLInputElement>(dialog, "#project-name-input");
  const create = find<HTMLButtonElement>(dialog, "button", "Create & Start Chat");
  assert.equal(create.disabled, false);
  assert.ok(!dialog.querySelector(".field-error"));
  await act(async () => { folder.focus(); name.focus(); });
  assert.equal(folder.getAttribute("aria-invalid"), "true");
  assert.match(document.getElementById(folder.getAttribute("aria-describedby")!)!.textContent!, /project folder/);
  assert.equal(name.hasAttribute("aria-invalid"), false);
  await click(create);
  assert.ok(document.activeElement === folder);
  assert.equal(name.getAttribute("aria-invalid"), "true");
  await type(folder, "\t/srv/invalid");
  await click(create);
  assert.match(document.getElementById(folder.getAttribute("aria-describedby")!)!.textContent!, /control characters/i);
  assert.ok(document.activeElement === folder);
  assert.deepEqual(scenario.requests("project.probeDirectory"), []);
  assert.deepEqual(scenario.requests("project.create"), []);
  await type(folder, "/Users/me/missing");
  assert.equal(name.value, "missing");
  assert.equal(name.hasAttribute("aria-invalid"), false);
  await click(create);
  await until(view, () => folder.getAttribute("aria-invalid") === "true");
  const descriptions = folder.getAttribute("aria-describedby")!.split(" ").map(id => document.getElementById(id)!.textContent);
  assert.ok(descriptions.some(hint => hint?.includes("local macOS")));
  assert.ok(descriptions.some(hint => hint?.includes("does not exist")));
  assert.equal(document.activeElement === folder, true);
  assert.deepEqual(scenario.requests("project.create"), []);
  scenario.control.handle("project.probeDirectory", () => { throw new FakeRpcError("Probe unavailable", -32000); });
  await type(folder, "/srv/unverified");
  await type(name, "   ");
  await click(create);
  assert.ok(document.activeElement === name);
  assert.equal(folder.hasAttribute("aria-invalid"), false);
  await type(name, "  New project  ");
  assert.equal(name.hasAttribute("aria-describedby"), false);
  await click(create);
  await until(view, () => !dialog.isConnected);
  assert.deepEqual(scenario.requests("project.create"), [{
    name: "New project", primaryMachineId: sshWorker.id, repositories: [{ machineId: sshWorker.id, path: "/srv/unverified" }],
  }]);
});

test("Dismissing Create Project during its folder check cancels creation and locks the full draft while pending", limit, async t => {
  const scenario = v2Scenario();
  scenario.storeMachine(sshWorker);
  scenario.storeProfile({ id: "any", config: { name: "Any", model: "any", cli: "codex", flags: [] } });
  scenario.storeRole({ id: "role:rd", config: { name: "RD", instructions: "" } });
  const { view } = await mountWorkspace(t, scenario);
  const dialog = find(view, "dialog.ob-dialog[open]");
  const release = scenario.control.hold("project.probeDirectory");
  await type(find(dialog, "#project-folder-input"), "/srv/checking");
  await click(find(dialog, "button", "Create & Start Chat"));
  await until(view, () => scenario.requests("project.probeDirectory").length > 0);
  for (const control of ["#project-folder-input", "#project-name-input", "[aria-label='Manager model']", ".role-toggle"]) {
    assert.ok(find(dialog, control).closest("fieldset[disabled]"));
  }
  await act(async () => {
    page.document.dispatchEvent(new page.KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }) as never);
  });
  assert.ok(!dialog.isConnected);
  await act(async () => release());
  assert.deepEqual(scenario.requests("project.create"), []);
});

test("Desktop reconnects preserve pending onboarding submission, step locks and success navigation", limit, async t => {
  const scenario = v2Scenario();
  scenario.control.handle("session.create", ({ managerId, name, teamId }) => ({
    ...startingManager, id: "session:first", name, managerId, managerShortId: "first", teamId: teamId!,
    phase: "draft", cliSessions: [], currentProfileId: "any", managerMachineId: sshWorker.id,
  }));
  scenario.storeMachine(sshWorker);
  scenario.storeProfile({ id: "any", config: { name: "Any", model: "any", cli: "codex", flags: [] } });
  const { view, client } = await mountWorkspace(t, scenario);
  const dialog = find(view, "dialog.ob-dialog[open]");
  const releaseProbe = scenario.control.hold("project.probeDirectory");
  const releaseSession = scenario.control.hold("session.create");
  await type(find(dialog, "#project-folder-input"), "/srv/reconnect");
  await click(find(dialog, "button", "Create & Start Chat"));
  await until(view, () => scenario.requests("project.probeDirectory").length === 1);
  const steps = all<HTMLButtonElement>(dialog, ".ob-progress button");
  assert.equal(steps.length, 2);
  assert.ok(steps.every(button => button.disabled));
  await click(steps[0]);
  assert.equal(find(dialog, "h1").textContent, "Create Project & Team");
  await act(async () => scenario.storeMachine({ ...sshWorker, address: { kind: "desktop", clientId: client.clientId } }));
  assert.ok(find(dialog, "button", "Browse...").closest("fieldset[disabled]"));
  await act(async () => releaseProbe());
  await until(view, () => scenario.requests("session.create").length === 1);
  assert.equal(dialog.isConnected, true);
  assert.equal(find<HTMLButtonElement>(dialog, "button[type='submit']").disabled, true);
  await act(async () => scenario.storeMachine(sshWorker));
  assert.ok(find(dialog, "button", "Browse...").closest("fieldset[disabled]"));
  await act(async () => releaseSession());
  await until(view, () => !dialog.isConnected);
  assert.ok(find(view, ".toast-item[role='status']", /^Created project "reconnect"$/));
  assert.equal(find(view, ".topbar-task").textContent, "Main thread");
  assert.equal(find(view, ".manager-status").textContent, "Starting Manager...", 'Open the "Main thread" task before the Manager starts.');
  assert.equal(scenario.requests("project.create").length, 1);
});

test("Replacing an onboarding form releases its lock and late replies cannot unlock the next submission", limit, async t => {
  const scenario = v2Scenario();
  scenario.storeMachine(sshWorker);
  scenario.storeProfile({ id: "any", config: { name: "Any", model: "any", cli: "codex", flags: [] } });
  const client = new ControlClient(scenario.control.open, "desk", 5);
  t.after(() => client.stop());
  client.start();
  await scenario.control.until(() => client.store.getState().status === "connected");
  const view = document.body.appendChild(document.createElement("div"));
  const root = createRoot(view);
  t.after(() => { act(() => root.unmount()); view.remove(); });
  const created: string[] = [];
  const renderStep = (step: 1 | 2) => act(async () => root.render(<Onboarding client={client}
    snapshot={client.store.getState().snapshot} step={step} onStepChange={() => {}} onClose={() => {}}
    onCreateStart={() => {}} onCreated={id => created.push(id)} verifications={{}} onVerified={() => {}} />));
  await renderStep(2);
  const releaseProbe = scenario.control.hold("project.probeDirectory");
  const releaseCreate = scenario.control.hold("project.create");
  const submit = () => find<HTMLButtonElement>(view, "button[type='submit']");
  await type(find(view, "#project-folder-input"), "/srv/first");
  await click(submit());
  await until(view, () => scenario.requests("project.probeDirectory").length === 1);
  await renderStep(1);
  await renderStep(2);
  assert.equal(submit().disabled, false);
  await type(find(view, "#project-folder-input"), "/srv/second");
  await click(submit());
  await until(view, () => scenario.requests("project.probeDirectory").length === 2);
  await act(async () => releaseProbe());
  await until(view, () => scenario.requests("project.create").length === 1);
  assert.equal(submit().disabled, true);
  assert.deepEqual(scenario.requests("project.create"), [{ name: "second", primaryMachineId: sshWorker.id,
    repositories: [{ machineId: sshWorker.id, path: "/srv/second" }] }]);
  await act(async () => releaseCreate());
  await until(view, () => created.length === 1);
  assert.equal(submit().disabled, false);
});

function startupButton(dialog: Element, role: string) {
  return find<HTMLButtonElement>(dialog, "button[aria-label='" + role + " startup']");
}

async function pickStartup(trigger: HTMLButtonElement, count: number) {
  await click(trigger);
  await click(find(document.body, "[role='option'][value='" + count + "']"));
  assert.equal(trigger.getAttribute("aria-expanded"), "false");
  assert.ok(document.activeElement === trigger);
}

test("RoleStartupPicker navigates the Project draft without submitting or dismissing its dialog", limit, async t => {
  const { scenario } = projectSettingsScenario();
  const { view } = await mountWorkspace(t, scenario);
  await click(find(view, "aside.sidebar button[aria-label='New project']"));
  const dialog = find(view, "dialog[open][aria-label='Create Project & Team']");
  await click(find(dialog, ".role-toggle", "Reviewer"));
  const trigger = startupButton(dialog, "Reviewer");
  const menu = () => find(dialog, "[role='listbox'][aria-label='Reviewer startup']");
  const press = async (key: string) => assert.ok((await menuKey(document.activeElement!, key)).defaultPrevented);
  const focused = () => document.activeElement?.getAttribute("value");
  assert.equal(trigger.textContent, "On-demand");
  assert.ok(!trigger.classList.contains("prestart"));
  trigger.focus();
  await press("ArrowDown");
  assert.ok(menu().parentElement === dialog);
  assert.equal(trigger.getAttribute("aria-controls"), menu().id);
  assert.equal(focused(), "0");
  assert.match(find(menu(), "[aria-selected=true]").textContent!, /Spawn only when Manager dispatches/);
  assert.match(find(menu(), "[value='1']").textContent!, /Ready immediately on Worktree start/);
  await press("End");
  assert.equal(focused(), "5");
  await press("ArrowUp");
  assert.equal(focused(), "4");
  await press("Home");
  await press("ArrowDown");
  assert.equal(focused(), "1");
  await press("Escape");
  assert.equal(trigger.textContent, "On-demand");
  assert.ok(dialog.isConnected && document.activeElement === trigger);
  assert.equal(dialog.querySelector("[role='listbox']"), null);

  await press(" ");
  await press("End");
  await press("Enter");
  assert.equal(trigger.textContent, "Pre-start ×5");
  assert.ok(trigger.classList.contains("prestart"));
  assert.ok(document.activeElement === trigger);
  await press("Enter");
  assert.equal(focused(), "5");
  await press("ArrowUp");
  await press(" ");
  assert.equal(trigger.textContent, "Pre-start ×4");
  await click(trigger);
  await act(async () => {
    dialog.dispatchEvent(new page.PointerEvent("pointerdown", { bubbles: true, button: 0, clientX: -1 }) as never);
  });
  await act(async () => {
    dialog.dispatchEvent(new page.MouseEvent("click", { bubbles: true, clientX: -1 }) as never);
  });
  assert.ok(dialog.isConnected && document.activeElement === trigger);
  assert.equal(dialog.querySelector("[role='listbox']"), null);
  assert.equal(trigger.textContent, "Pre-start ×4");
  assert.deepEqual(scenario.requests("project.create"), []);
  await click(find(dialog, "button[aria-label='Remove Reviewer']"));
  assert.equal(dialog.querySelector(".member-grid-head"), null);
  assert.match(dialog.textContent!, /Optional · Manager only by default/);
  await click(find(dialog, ".role-toggle", "Reviewer"));
  assert.equal(startupButton(dialog, "Reviewer").textContent, "On-demand");
});

test("Project creation picks on-demand roles directly and creates exactly one private Team", limit, async t => {
  const scenario = v2Scenario();
  scenario.storeMachine(sshWorker);
  scenario.storeProfile({ id: "any", config: { name: "Any", cli: "codex", model: "any", flags: [] } });
  for (const name of ["RD", "QA", "Reviewer"]) {
    scenario.storeRole({ id: name, config: { name, instructions: "", writesCode: name === "RD" } });
  }
  const template: Team = { id: "legacy", config: { name: "Mixed startup", roles: [
    { roleId: "RD", count: 7, cliOrder: ["any"], overrides: "", skills: [] },
    { roleId: "QA", count: 0, cliOrder: ["any"], overrides: "", skills: [] },
  ] } };
  scenario.storeTeam(template);
  const { view, client } = await mountWorkspace(t, scenario);
  const dialog = find(view, "dialog.ob-dialog[open]");
  assert.match(dialog.textContent!, /Pick roles/);
  assert.doesNotMatch(dialog.textContent!, /Mixed startup|template/i);
  assert.equal(dialog.querySelectorAll(".member-grid-row").length, 0);
  await click(find(dialog, "button.role-toggle", "RD"));
  assert.match(dialog.textContent!, /1 selected · all on-demand/);
  const startup = startupButton(dialog, "RD");
  assert.equal(startup.textContent, "On-demand");
  await click(startup);
  assert.deepEqual(all(dialog, "[role='option']").map(option => option.getAttribute("aria-label")), [
    "On-demand", "Pre-start ×1", "Pre-start ×2", "Pre-start ×3", "Pre-start ×4", "Pre-start ×5",
  ]);
  await click(find(dialog, "[role='option']", "3 parallel instances ready"));
  await click(find(dialog, "button.role-toggle", "QA"));
  await click(find(dialog, "button.role-toggle", "Reviewer"));
  assert.equal(startupButton(dialog, "Reviewer").textContent, "On-demand");
  assert.match(dialog.textContent!, /3 selected · 1 pre-start/);
  await click(find(dialog, "button.role-toggle", "QA"));
  assert.deepEqual(scenario.requests("team.create"), []);
  await type(find(dialog, "#project-folder-input"), "/srv/mixed");
  await click(find(dialog, "button", "Create & Start Chat"));
  await until(view, () => !view.contains(dialog));
  const project = client.store.getState().snapshot.projects.find(item => item.config.name === "mixed")!;
  const team = [...scenario.teams.values()].find(item => item.projectId === project.id)!;
  assert.deepEqual(scenario.requests("team.create"), [{ projectId: project.id, config: { name: "mixed Team", roles: [
    { roleId: "RD", count: 3, cliOrder: ["any"], overrides: "", skills: [] },
    { roleId: "Reviewer", count: 0, cliOrder: ["any"], overrides: "", skills: [] },
  ] } }]);
  assert.equal([...scenario.managers.values()][0].config.defaultTeamId, team.id);
  assert.equal([...scenario.sessions.values()][0].teamId, team.id);
});

test("Project creation rejects a role deleted during the folder probe before writing a Project", limit, async t => {
  const scenario = v2Scenario();
  scenario.storeMachine(sshWorker);
  scenario.storeProfile({ id: "any", config: { name: "Any", cli: "codex", model: "any", flags: [] } });
  scenario.storeRole({ id: "role:rd", config: { name: "RD", instructions: "" } });
  const { view } = await mountWorkspace(t, scenario);
  const dialog = find(view, "dialog.ob-dialog[open]");
  await click(find(dialog, ".role-toggle", "RD"));
  const release = scenario.control.hold("project.probeDirectory");
  try {
    await type(find(dialog, "#project-folder-input"), "/srv/demo");
    await click(find(dialog, "button", "Create & Start Chat"));
    await until(view, () => scenario.requests("project.probeDirectory").length > 0);
    await act(async () => scenario.control.emit({ kind: "domainChanged", change: { operation: "delete", key: { resource: "role", id: "role:rd" } } }));
  } finally {
    await act(async () => release());
  }
  await until(view, () => dialog.textContent!.includes("Remove deleted roles"));
  assert.deepEqual(scenario.requests("project.create"), []);
  assert.deepEqual(scenario.requests("team.create"), []);
  await click(find(dialog, "button[aria-label='Remove role:rd']"));
  assert.equal(dialog.querySelectorAll(".member-grid-row").length, 0);
});

test("Project creation resolves stale Manager and Role selections against the latest Machines", limit, async t => {
  const scenario = v2Scenario();
  const legacy: CliProfile = { id: "legacy", config: { cli: "agy", name: "Legacy", model: "legacy", flags: [] } };
  const bound: CliProfile = { id: "bound", config: { cli: "codex", name: "Bound", model: "gpt", machineId: sshWorker.id, flags: [] } };
  scenario.storeMachine(sshWorker);
  scenario.storeProfile(legacy);
  scenario.storeProfile(bound);
  scenario.storeRole({ id: "role:rd", config: { name: "RD", instructions: "", writesCode: true } });
  const client = new ControlClient(scenario.control.open, "desk", 5);
  t.after(() => client.stop());
  client.start();
  await scenario.control.until(() => client.store.getState().status === "connected");
  const offline = { ...sshWorker, connection: "offline" as const };
  const cases = [
    { machines: [offline], profiles: [legacy, bound], profile: legacy.id, machineId: "machine:raw-control" },
    { machines: [sshWorker], profiles: [legacy], profile: legacy.id, machineId: sshWorker.id },
    { machines: [offline], profiles: [legacy], profile: legacy.id, machineId: "machine:raw-control" },
    { machines: [], profiles: [bound, legacy], profile: legacy.id, machineId: "machine:raw-control" },
  ];
  for (const { machines, profiles, profile, machineId } of cases) {
    const snapshot = { ...client.store.getState().snapshot, machines, cliProfiles: profiles };
    const draft = initialProjectDraft(snapshot);
    assert.equal(draft.managerModelId, profile,
      "Select the preferred profile, falling back to the first configured profile when all bound Machines are unregistered");
    assert.deepEqual(draft.teamMembers, []);
    await submitCreateProject(client, snapshot, "machine:raw-control", {
      ...draft, managerModelId: "deleted", useDefaultManagerModel: false, dirPath: "/srv/repo",
      teamMembers: [{ roleId: "role:rd", count: 1, modelId: "deleted" }],
    });
    assert.deepEqual(scenario.requests("project.create").at(-1), {
      name: "repo", primaryMachineId: machineId, repositories: [{ machineId, path: "/srv/repo" }],
    });
    assert.deepEqual([...scenario.teams.values()].at(-1)!.config.roles[0].cliOrder, [profile]);
    assert.deepEqual([...scenario.managers.values()].at(-1)!.config.cliOrder, [profile]);
  }
  const noLocal = { ...client.store.getState().snapshot, machines: [], cliProfiles: [bound] };
  const before = scenario.requests("project.create").length;
  await assert.rejects(submitCreateProject(client, noLocal, "machine:raw-control", {
    ...initialProjectDraft(noLocal), dirPath: "/srv/notes",
  }), /Cross-Machine|Machines & Models/);
  assert.equal(scenario.requests("project.create").length, before);
});

test("Project Source stays on the chosen repository machine when the Manager selects a different CLI Profile", limit, async t => {
  const scenario = v2Scenario();
  const laptop: Machine = { ...sshWorker, id: "desktop", config: { name: "Remote Mac", canSleep: true },
    address: { kind: "desktop", clientId: "other" } };
  scenario.storeMachine(sshWorker);
  scenario.storeMachine(laptop);
  for (const [machineId, model] of [[sshWorker.id, "server-model"], [laptop.id, "desktop-model"]]) {
    scenario.storeProfile({ id: model, config: { name: model, model, cli: "codex", flags: [], machineId } });
  }
  scenario.control.handle("project.probeDirectory", () => ({ exists: true, kind: "git" }));
  const { view } = await mountWorkspace(t, scenario);
  const dialog = find(view, "dialog.ob-dialog[open]");
  const picker = find<HTMLSelectElement>(dialog, "#run-machine-select");
  await type(picker, laptop.id);
  const sourceFields = picker.closest(".form-card")!;
  assert.match(sourceFields.textContent!, /This machine can sleep/);
  const manager = find(dialog, "button[aria-label='Manager model']");
  assert.match(manager.textContent!, /desktop-model/);
  await click(manager);
  const groups = () => all(dialog, "[aria-label='Manager model'] [role='group']").map(group => group.getAttribute("aria-label"));
  assert.deepEqual(groups(), ["Remote Mac (Source)", "worker"]);
  await click(manager);
  await type(picker, sshWorker.id);
  await type(find(dialog, "#project-folder-input"), "/srv/repo");
  await click(manager);
  assert.deepEqual(groups(), ["worker (Source)", "Remote Mac"]);
  const remote = () => find(dialog, "[role='group'][aria-label='Remote Mac']");
  const option = () => find(remote(), "[role='option']", "desktop-model");
  assert.ok(option().querySelector("[aria-label='Can sleep']"));
  assert.ok(remote().querySelector("[aria-label='online']"));
  await act(async () => scenario.storeMachine({ ...laptop, connection: "offline" }));
  assert.ok(remote().querySelector("[aria-label='offline']"));
  await click(option());
  assert.equal(picker.value, sshWorker.id);
  assert.match(find(dialog, "button[aria-label='Manager model']").textContent!, /desktop-model.*Remote Mac/);
  await click(find(dialog, "button", "Create & Start Chat"));
  await until(view, () => !view.contains(dialog));
  assert.deepEqual(scenario.requests("project.create"), [{
    name: "repo", repository: "repo", primaryMachineId: sshWorker.id, repositories: [{ machineId: sshWorker.id, path: "/srv/repo" }],
  }]);
  assert.deepEqual([...scenario.managers.values()][0].config.cliOrder, ["desktop-model"]);
});

test("An unbound Manager Profile on the default control machine shows an online connection", limit, async t => {
  const scenario = v2Scenario();
  scenario.storeProfile({ id: "generic", config: { name: "Generic", model: "generic", cli: "codex", flags: [] } });
  const { view } = await mountWorkspace(t, scenario);
  const chooser = find(view, "button[aria-label='Manager model']");
  assert.ok(find(chooser, "[role='img'][aria-label='online']"));
});

test("An unregistered control host can browse and create folders only with a real control Machine ID", limit, async t => {
  const scenario = v2Scenario();
  const machineId = "machine:raw-control";
  scenario.control.controlHostName = "GPU1";
  scenario.storeProfile({ id: "any", config: { name: "Any", model: "any", cli: "codex", flags: [] } });
  const { view, client } = await mountWorkspace(t, scenario);
  const dialog = find(view, "dialog.ob-dialog[open]");
  const browse = () => find<HTMLButtonElement>(dialog, "button", "Browse...");
  const setControl = (controlMachineId: string | null) =>
    act(async () => scenario.control.emit({ kind: "controlMachineChanged", controlMachineId }));
  assert.equal(client.store.getState().controlMachineId, null);
  assert.equal(find<HTMLSelectElement>(dialog, "#run-machine-select").value, "machine:control");
  assert.equal(browse().disabled, true, "A placeholder Machine ID cannot be used to browse the control host");
  await click(browse());
  assert.deepEqual(scenario.requests("project.listDirectories"), []);
  await setControl(machineId);
  assert.equal(browse().disabled, false, "Allow directory browsing on an online unregistered control plane host unless its ID is missing or Machine is offline or deleted");
  const release = scenario.control.hold("project.listDirectories");
  const stale = await openFolderBrowser(dialog, "GPU1");
  assert.deepEqual(scenario.requests("project.listDirectories"), [{ machineId }]);
  await setControl(null);
  assert.ok(!stale.isConnected);
  assert.equal(browse().disabled, true);
  await setControl(machineId);
  await act(async () => release());
  assert.ok(!dialog.querySelector(".folder-browser-dialog"));
  const entries: DirectoryEntry[] = [];
  scenario.control.handle("project.listDirectories", () => directoryListing("/home/dev", entries));
  scenario.control.handle("project.createDirectory", ({ name, parentPath }) => {
    entries.push({ name, path: parentPath + "/" + name, kind: "plain" });
    return entries[0];
  });
  const browser = await openFolderBrowser(dialog, "GPU1");
  assert.ok(find(browser, ".modal-head", "Control server"));
  assert.equal(all(browser, "button", "System Finder...").length, 0);
  await click(find(browser, "button", "New folder"));
  await type(find(browser, "input[aria-label='New folder name']"), "demo");
  await click(find(browser, "button", /^Create$/));
  assert.deepEqual(scenario.requests("project.createDirectory"), [{ machineId, parentPath: "/home/dev", name: "demo" }]);
  assert.deepEqual(scenario.requests("project.listDirectories"), [{ machineId }, { machineId }, { machineId, path: "/home/dev" }]);
  await click(find(browser, "button", 'Select "demo"'));
  assert.equal(find<HTMLInputElement>(dialog, "#project-folder-input").value, "/home/dev/demo");
});

test("Choosing an Any machine Manager model preserves the displayed Run on machine through project creation", limit, async t => {
  const scenario = v2Scenario();
  scenario.storeMachine({ ...sshWorker, id: "server", config: { name: "Workstation", canSleep: false }, address: { kind: "control" } });
  scenario.storeMachine(sshWorker);
  scenario.storeProfile({ id: "worker-model", config: { name: "Worker model", model: "worker-model", cli: "codex", flags: [], machineId: sshWorker.id } });
  scenario.storeProfile({ id: "any", config: { name: "Any", model: "any-model", cli: "codex", flags: [] } });
  const { view } = await mountWorkspace(t, scenario);
  const dialog = find(view, "dialog.ob-dialog[open]");
  const picker = find<HTMLSelectElement>(dialog, "#run-machine-select");
  assert.equal(picker.value, "server");
  await type(picker, sshWorker.id);
  await type(find(dialog, "#project-folder-input"), "/srv/demo");
  await click(find(dialog, "button[aria-label='Manager model']"));
  await click(find(page.document.body as unknown as Element, "[role='option']", "any-model"));
  assert.equal(picker.value, sshWorker.id, "Selecting an Any machine model must keep the current run machine");
  assert.ok(find(dialog, ".field-label-aux", "on worker"));
  await click(find(dialog, "button", "Create & Start Chat"));
  await until(view, () => !view.contains(dialog));
  assert.deepEqual(scenario.requests("project.create"), [{
    name: "demo", primaryMachineId: sshWorker.id, repositories: [{ machineId: sshWorker.id, path: "/srv/demo" }],
  }]);
  assert.deepEqual([...scenario.managers.values()][0].config.cliOrder, ["any"]);
});

for (const finalModel of ["control-model", "any-model"]) {
  test(`Run on machine can submit ${finalModel} after choosing an unregistered control model`, limit, async t => {
    const scenario = v2Scenario();
    const controlId = "machine:raw-control";
    scenario.control.controlMachineId = controlId;
    scenario.storeProfile({ id: "any-model", config: { name: "Any", model: "any-model", cli: "codex", flags: [] } });
    scenario.storeProfile({ id: "control-model", config: { name: "Control", model: "control-model", cli: "codex", flags: [], machineId: controlId } });
    const { view } = await mountWorkspace(t, scenario);
    const dialog = find(view, "dialog.ob-dialog[open]");
    const manager = find(dialog, "button[aria-label='Manager model']");
    const picker = find<HTMLSelectElement>(dialog, "#run-machine-select");
    const selectModel = async (name: string) => {
      await click(manager);
      await click(find(page.document.body as unknown as Element, "[role='option']", name));
    };
    await selectModel("control-model");
    if (finalModel === "any-model") await selectModel(finalModel);
    assert.equal(picker.value, controlId);
    assert.doesNotMatch(dialog.textContent!, /no longer registered/i);
    assert.equal(find<HTMLButtonElement>(dialog, "button", "Browse...").disabled, false,
      "Allow the online control machine to browse even without a Machine registration");
    await type(find(dialog, "#project-folder-input"), "/srv/demo");
    await click(find(dialog, "button", "Create & Start Chat"));
    await until(view, () => !view.contains(dialog));
    assert.deepEqual(scenario.requests("project.create"), [{
      name: "demo", primaryMachineId: controlId, repositories: [{ machineId: controlId, path: "/srv/demo" }],
    }]);
    assert.deepEqual([...scenario.managers.values()][0].config.cliOrder, [finalModel]);
  });
}

test("A removed Run on machine selection requires a new target even with an Any machine profile", limit, async t => {
  const scenario = v2Scenario();
  const laptop: Machine = { ...sshWorker, id: "laptop", config: { name: "Laptop", canSleep: true } };
  scenario.storeMachine(sshWorker);
  scenario.storeMachine(laptop);
  scenario.storeProfile({ id: "any", config: { name: "Any", model: "any-model", cli: "codex", flags: [] } });
  const { view, client } = await mountWorkspace(t, scenario);
  const dialog = find(view, "dialog.ob-dialog[open]");
  const picker = find<HTMLSelectElement>(dialog, "#run-machine-select");
  await type(picker, laptop.id);
  await type(find(dialog, "#project-folder-input"), "/srv/demo");
  await act(async () => { await client.call("machine.delete", { id: laptop.id }); });
  assert.match(dialog.textContent!, /select another machine/i);
  assert.equal(find<HTMLButtonElement>(dialog, "button", "Browse...").disabled, true);
  await click(find(dialog, "button", "Create & Start Chat"));
  assert.equal(scenario.requests("project.create").length, 0);
  assert.match(find(dialog, "[role='alert']").textContent!, /select another machine/i);
  await type(picker, sshWorker.id);
  await click(find(dialog, "button", "Create & Start Chat"));
  await until(view, () => !view.contains(dialog));
  assert.deepEqual(scenario.requests("project.create"), [{
    name: "demo", primaryMachineId: sshWorker.id, repositories: [{ machineId: sshWorker.id, path: "/srv/demo" }],
  }]);
  assert.deepEqual([...scenario.managers.values()][0].config.cliOrder, ["any"]);
});

test("Project folder browsing follows the source Machine independently of the Manager model", limit, async t => {
  const scenario = v2Scenario();
  scenario.control.controlMachineId = "machine:raw-control";
  scenario.storeMachine(sshWorker);
  scenario.storeMachine({
    ...sshWorker, id: "machine:registered-control", config: { name: "GPU1", canSleep: false }, address: { kind: "control" },
  });
  scenario.storeProfile({ id: "cli-profile:legacy", config: { cli: "agy", name: "Legacy", model: "legacy", flags: [] } });
  for (const [name, clientId] of [["MacBook", "desk"], ["Other Mac", "other"]]) {
    const machineId = `machine:${clientId}`;
    scenario.storeMachine({
      ...sshWorker, id: machineId, config: { name, canSleep: true }, address: { kind: "desktop", clientId },
    });
    scenario.storeProfile({ id: `cli-profile:${clientId}`, config: { cli: "codex", name, model: name, machineId, flags: [] } });
  }
  const desktop = createDesktop({ path: "/Users/me/work", isGit: true });
  const { view } = await mountWorkspace(t, scenario, desktop);
  const dialog = find(view, "dialog.ob-dialog[open]");
  const folderLabel = () => find(dialog, ".field-label-aux", /^on /).textContent;
  async function selectManager(model: string) {
    await click(find(dialog, "button[aria-label='Manager model']"));
    const list = find(page.document.body as unknown as Element, "[role='listbox']");
    await click(find(list, "button[role='option']", model));
  }

  assert.equal(all(dialog, "button", /Connect .*This desktop/).length, 0);
  const picker = find<HTMLSelectElement>(dialog, "#run-machine-select");
  await type(picker, "machine:desk");
  assert.ok(find(dialog, "[role=status]", /this machine can sleep/i));
  assert.equal(folderLabel(), "on MacBook");
  await chooseSystemFolder(dialog, "MacBook");
  assert.match(dialog.textContent!, /Git repository detected/);
  await selectManager("Other Mac");
  assert.equal(picker.value, "machine:desk");
  let finishPick!: (folder: { path: string; isGit: boolean }) => void;
  desktop.files.pickFolder = () => new Promise(resolve => { finishPick = resolve; });
  await chooseSystemFolder(dialog, "MacBook");
  await type(picker, "machine:other");
  assert.ok(!dialog.querySelector(".folder-browser-dialog"));
  await act(async () => finishPick({ path: "/Users/me/late", isGit: true }));
  assert.equal(folderLabel(), "on Other Mac");
  assert.equal(find<HTMLInputElement>(dialog, "#project-folder-input").value, "/Users/me/work");
  const remote = await openFolderBrowser(dialog, "Other Mac");
  assert.equal(all(remote, "button", "System Finder...").length, 0);
  assert.deepEqual(scenario.requests("project.listDirectories").at(-1), { machineId: "machine:other", path: "/Users/me/work" });
  await click(find(remote, "button", "Cancel"));
  assert.doesNotMatch(dialog.textContent!, /looks like a local macOS folder/);

  await selectManager("legacy");
  assert.equal(picker.value, "machine:other", "Switching from a bound model to Any machine must retain its target");
  assert.equal(folderLabel(), "on Other Mac");
  await type(picker, "machine:registered-control");
  assert.equal(all(dialog, "[role=status]", /this machine can sleep/i).length, 0);
  assert.equal(folderLabel(), "on GPU1");
  const control = await openFolderBrowser(dialog, "GPU1");
  assert.equal(all(control, "button", "System Finder...").length, 0);
  assert.deepEqual(scenario.requests("project.listDirectories").at(-1), { machineId: "machine:registered-control", path: "/Users/me/work" });
  await click(find(control, "button", "Cancel"));
  assert.match(dialog.textContent!, /looks like a local macOS folder.*GPU1/);
  assert.doesNotMatch(dialog.textContent!, /Git repository detected/);
  await click(find(dialog, "button", "Create & Start Chat"));
  await until(view, () => !view.contains(dialog));
  assert.deepEqual(scenario.requests("project.create"), [{
    name: "work", primaryMachineId: "machine:registered-control",
    repositories: [{ machineId: "machine:registered-control", path: "/Users/me/work" }],
  }]);
  assert.deepEqual([...scenario.managers.values()][0].config.cliOrder, ["cli-profile:legacy"]);
});

test("Sidebar Task->Team tree, collapsed Unrecognized terminals, Role Grid tile click, Instance Model tab, and cross-machine Manager CLI Profile selection", limit, async t => {
  const scenario = v2Scenario();
  const terms = createTerminals();
  scenario.storeMachine({
    id: "machine:dev",
    config: { name: "dev-linux", canSleep: false, profileId: null },
    address: { kind: "ssh", host: "dev-linux" },
    hcMachineId: "dev",
    hcVersion: "0.1.22",
    hcVersionStatus: "supported",
    setup: { kind: "ready" },
    connection: "online",
    cliHealth: [],
    toolHealth: [],
  });
  scenario.storeMachine({
    id: "machine:mac",
    config: { name: "mac-studio", canSleep: true, profileId: null },
    address: { kind: "ssh", host: "mac-studio" },
    hcMachineId: "mac",
    hcVersion: "0.1.22",
    hcVersionStatus: "supported",
    setup: { kind: "ready" },
    connection: "online",
    cliHealth: [],
    toolHealth: [],
  });
  const p1: CliProfile = { id: "cli-profile:p1", config: { name: "dev-linux · gpt-5.4 · high", cli: "codex", model: "gpt-5.4", reasoning: "high", flags: [], machineId: "machine:dev" } };
  const p2: CliProfile = { id: "cli-profile:p2", config: { name: "mac-studio · claude-opus-4-6 · high", cli: "claude", model: "claude-opus-4-6", reasoning: "high", flags: [], machineId: "machine:mac" } };
  const p3: CliProfile = { id: "cli-profile:p3", config: { name: "dev-linux · claude-sonnet-4-6 · high", cli: "claude", model: "claude-sonnet-4-6", reasoning: "high", flags: [], machineId: "machine:dev" } };
  scenario.storeProfile(p1);
  scenario.storeProfile(p2);
  scenario.storeProfile(p3);
  const p4: CliProfile = { id: "cli-profile:p4", config: { name: "dev-linux · gpt-5.4-mini · medium", cli: "codex", model: "gpt-5.4-mini", reasoning: "medium", flags: [], machineId: "machine:dev" } };
  scenario.storeProfile(p4);

  const rdRole: Role = { id: "role:rd", config: { name: "RD", instructions: "Implement code", writesCode: true } };
  const qaRole: Role = { id: "role:qa", config: { name: "QA", instructions: "Verify edge cases", writesCode: false } };
  scenario.storeRole(rdRole);
  scenario.storeRole(qaRole);

  const project: Project = {
    id: "project:troupe",
    hostingAccess: "unsupported",
    config: {
      name: "troupe",
      repository: "acme/app",
      integrationBranch: "release/next",
      hostingUrl: "https://github.com/acme/app",
      worktreeRoot: "/wt",
      primaryMachineId: "machine:dev",
      rules: "",
      repositories: [{ machineId: "machine:dev", path: "/srv/troupe" }, { machineId: "machine:mac", path: "/Users/me/troupe" }],
    },
  };
  scenario.storeProject(project);

  const team: Team = {
    id: "team:dev",
    projectId: project.id,
    config: {
      name: "Core Team",
      roles: [
        { roleId: "role:rd", count: 2, cliOrder: [p1.id, p3.id], overrides: "", skills: [] },
        { roleId: "role:qa", count: 1, cliOrder: [p2.id], overrides: "", skills: [] },
      ],
    },
  };
  scenario.storeTeam(team);

  const manager: Manager = {
    id: "manager:m1",
    projectId: project.id,
    config: { name: "Manager", scope: "troupe", defaultTeamId: team.id, cliOrder: [p1.id], handbook: "" },
  };
  scenario.storeManager(manager);

  const worktree: Worktree = {
    id: "wt:1",
    sessionId: "session:1",
    name: "feat-v2",
    primaryMachineId: "machine:dev",
    frozenTeam: { team, roles: [rdRole, qaRole], cliProfiles: [p1, p2, p3] },
    addedRoles: [],
    activity: { kind: "working" },
    archiveProgress: { status: "notStarted" },
    deliveryBranches: [{ branch: "tp/v2-ui", prUrl: "https://github.com/acme/app/pull/200", state: "open" }],
  };
  scenario.storeWorktree(worktree);

  const session: Session = {
    id: "session:1",
    managerId: manager.id,
    managerShortId: "m1",
    name: "V2 Orca UI",
    phase: "executing",
    cliSessions: [],
    teamId: team.id,
    worktreeId: worktree.id,
    managerTerminal: { machineId: "machine:dev", hcTerminalId: "dev/mgr" },
    currentProfileId: p1.id,
    conversationState: { kind: "ready" },
    managerState: { kind: "known", activity: { kind: "idle" } },
  };
  scenario.storeSession(session);

  const rd1: Pane = {
    id: "pane:rd1",
    shortId: "rd1",
    sessionId: session.id,
    worktreeId: worktree.id,
    name: "RD-1",
    machineId: "machine:dev",
    role: { roleId: "role:rd", agent: "rd-1" },
    terminal: { machineId: "machine:dev", hcTerminalId: "dev/rd1" },
    currentProfileId: p1.id,
    automaticModel: true,
    handoffHistory: [{ cli: "codex", sessionId: "sess-abc" }],
    state: { kind: "known", activity: { kind: "working" } },
    lastScreen: "running tests...",
  };
  const rd2: Pane = {
    id: "pane:rd2",
    shortId: "rd2",
    sessionId: session.id,
    worktreeId: worktree.id,
    name: "RD-2",
    machineId: "machine:dev",
    role: { roleId: "role:rd", agent: "rd-2" },
    terminal: { machineId: "machine:dev", hcTerminalId: "dev/rd2" },
    currentProfileId: p1.id,
    automaticModel: false,
    handoffHistory: [],
    state: { kind: "known", activity: { kind: "done" } },
    lastScreen: "build green",
  };
  scenario.storePane(rd1);
  scenario.storePane(rd2);
  scenario.control.emit({
    kind: "unrecognizedTerminalsChanged",
    terminals: [{ terminal: { machineId: "machine:dev", hcTerminalId: "dev/orphan" }, label: "troupe-pane=orphan", createdMs: 1 }],
  });
  scenario.control.emit({
    kind: "conversationAppended",
    entry: {
      id: "e1",
      turnId: "t1",
      sessionId: session.id,
      createdAt: "2026-12-04T10:00:00Z",
      content: { kind: "manager", text: "Dispatched styling to RD-1 and tests to RD-2.", options: [] },
    },
  });
  scenario.control.emit({
    kind: "conversationAppended",
    entry: {
      id: "e2",
      turnId: "t2",
      sessionId: session.id,
      createdAt: "2026-12-04T10:05:00Z",
      content: { kind: "roleReport", paneId: rd1.id, text: "Implemented Orca CSS tokens.", fileIds: ["client/src/style.css"] },
    },
  });

  const { view } = await mountWorkspace(t, scenario, createDesktop(), terms.terminals);

  await expandTeam(view);
  const sidebar = find(view, "aside.sidebar");
  assert.equal(find<HTMLDetailsElement>(sidebar, "details.tree-unrecognized").open, false);
  assert.deepEqual(all(sidebar, ".inline-pills button").map(chip => chip.textContent), ["1", "2"]);
  assert.equal(find(sidebar, ".bench-toggle").textContent, "On call (1)");
  assert.equal(view.querySelectorAll(".active-batch, .batch-card").length, 0);

  await click(find(view, ".msg-manager-text .inline-mention", "RD-1"));
  const split = find(view, "section.right-split");
  assert.match(split.getAttribute("aria-label") ?? "", /Pane RD-1/);
  assert.equal(terms.mounted.includes("dev/rd1"), true);

  await click(find(split, "[role='tab']", "Handoff"));
  assert.match(split.textContent!, /Implemented Orca CSS tokens\./);
  assert.match(split.textContent!, /tp\/v2-ui/);
  await act(async () => scenario.storeProject({ ...project, directoryKind: "plain" }));
  assert.equal(find(sidebar, ".tree-project-kind").textContent, "folder");
  assert.equal(all(split, ".terminal-meta-row .badge", "tp/v2-ui").length, 0);
  await act(async () => scenario.storeProject({ ...project, directoryKind: null }));
  assert.equal(find(sidebar, ".tree-project-kind").textContent, project.config.integrationBranch);
  assert.ok(find(split, ".terminal-meta-row .badge", "tp/v2-ui"));

  await click(find(split, "[role='tab']", "Model"));
  assert.match(split.textContent!, /Configured tier order/);
  assert.match(split.textContent!, /Next tier/);
  assert.equal(find(split, ".terminal-wrap").textContent!.includes("+"), false);
  await click(find(split, "button", "Switch to next tier"));
  assert.deepEqual(scenario.requests("pane.nextLevel"), [{ id: "pane:rd1" }]);
  assert.equal(scenario.requests("team.update").length, 0);

  await click(find(view, "button[aria-label='Hide right sidebar']"));
  assert.equal(view.querySelectorAll("section.right-split").length, 0);

  await click(find(sidebar, "button.tree-role-row", "RD"));
  const grid = find(view, "section[aria-label='RD Terminals Grid']");
  assert.equal(all(grid, ".mosaic-tile").length, 2);
  await click(find(grid, ".mosaic-tile", "RD-2"));
  assert.match(find(view, "section.right-split").getAttribute("aria-label") ?? "", /Pane RD-2/);

  await click(find(sidebar, ".bench-toggle"));
  await click(find(sidebar, "button.tree-idle-chip", "QA"));
  const idlePane = find(view, "section[aria-label='QA standby']");
  assert.equal(idlePane.querySelectorAll(".pane-screen").length, 0);
  await type(find(idlePane, "input[aria-label='Dispatch a task to QA']"), "Verify narrow 800x600 viewport");
  await click(find(idlePane, "button", "Dispatch"));
  assert.deepEqual(scenario.requests("conversation.send"), [{
    sessionId: "session:1",
    text: "Dispatch to QA: Verify narrow 800x600 viewport",
  }]);

  const managerCombo = find(view, ".session-topbar button[aria-label='Switch CLI Profile for Manager']");
  assert.equal(find(managerCombo, ".model-id").textContent, p1.config.model);
  assert.equal(find(managerCombo, ".tier-chip").textContent, p1.config.reasoning);
  assert.equal(find(managerCombo, ".machine-name").textContent, "dev-linux");
  await click(managerCombo);
  const popover = find(page.document.body as unknown as Element, ".combo-popover");
  assert.match(find(popover, "[role='option']", "claude-opus-4-6").textContent!, /mac-studio.*claude-opus-4-6/);
  assert.equal(popover.textContent!.includes("claude-sonnet-4-6"), true);

  scenario.setFailManagerNextLevel("Quota exhausted on sonnet");
  await click(find(popover, "[role='option']", "claude-sonnet-4-6"));
  await until(view, () => view.textContent!.includes("Quota exhausted on sonnet"));
  assert.match(find(view, "[role='alert']").textContent!, /Quota exhausted on sonnet/);
  assert.deepEqual(scenario.managers.get("manager:m1")!.config.cliOrder, [p1.id]);

  scenario.setFailManagerNextLevel(null);
  await click(managerCombo);
  const popover2 = find(page.document.body as unknown as Element, ".combo-popover");
  await type(find(popover2, "input[aria-label='Search models']"), "opus");
  await click(find(popover2, "[role='option']", "claude-opus-4-6"));
  await until(view, () => scenario.sessions.get("session:1")!.manualProfileId === p2.id
    && managerCombo.querySelector(".machine-name")?.textContent === "mac-studio");
  assert.equal(find(managerCombo, ".model-id").textContent, p2.config.model);
  assert.equal(find(managerCombo, ".tier-chip").textContent, p2.config.reasoning);
  assert.equal(find(managerCombo, ".profile-trigger").title, "mac-studio · Claude Code · claude-opus-4-6 · high");
  assert.deepEqual(scenario.managers.get("manager:m1")!.config.cliOrder, [p1.id]);

  scenario.unavailableProfiles.add(p4.id);
  await click(managerCombo);
  const popover3 = find(page.document.body as unknown as Element, ".combo-popover");
  await click(find(popover3, "[role='option']", "gpt-5.4-mini"));
  await until(view, () => view.textContent!.includes("Selected CLI Profile is unavailable"));
  assert.match(find(view, "[role='alert']").textContent!, /Selected CLI Profile is unavailable/);
  assert.deepEqual(scenario.managers.get("manager:m1")!.config.cliOrder, [p1.id]);
  assert.equal(scenario.sessions.get("session:1")!.currentProfileId, p2.id);

  await click(managerCombo);
  await click(find(page.document.body as unknown as Element, "[role='option']", "Return to automatic"));
  assert.deepEqual(scenario.requests("session.resumeAutomatic"), [{ id: "session:1" }]);
  assert.deepEqual(scenario.requests("manager.update"), []);
});

test("Settings Roles wires Role default model into + New and isolates AddMachineModal Escape from Settings", limit, async t => {
  const scenario = v2Scenario();
  scenario.storeMachine({
    id: "machine:dev",
    config: { name: "dev-linux", canSleep: false, profileId: null },
    address: { kind: "ssh", host: "dev-linux" },
    hcMachineId: "dev",
    hcVersion: "0.1.22",
    hcVersionStatus: "supported",
    setup: { kind: "ready" },
    connection: "online",
    cliHealth: [],
    toolHealth: [],
  });
  const p1: CliProfile = { id: "cli-profile:p1", config: { name: "dev-linux · gpt-5.4 · high", cli: "codex", model: "gpt-5.4", reasoning: "high", flags: [], machineId: "machine:dev" } };
  const p2: CliProfile = { id: "cli-profile:p2", config: { name: "dev-linux · opus · high", cli: "claude", model: "opus", reasoning: "high", flags: [], machineId: "machine:dev" } };
  scenario.storeProfile(p1);
  scenario.storeProfile(p2);
  scenario.storeRole({ id: "role:rd", config: { name: "RD", instructions: "Write code", writesCode: true } });
  scenario.storeRole({ id: "role:rev", config: { name: "Reviewer", instructions: "Review PRs", writesCode: false } });
  scenario.storeRole({ id: "role:qa", config: { name: "QA", instructions: "Test everything", writesCode: false } });
  scenario.storeProject({
    id: "project:a",
    hostingAccess: "unsupported",
    config: { name: "alpha", primaryMachineId: "machine:dev", repositories: [{ machineId: "machine:dev", path: "/srv/alpha" }] },
  });
  scenario.storeTeam({ id: "team:old", projectId: null, config: { name: "Standard Dev", roles: [] } });

  const { view } = await mountWorkspace(t, scenario);

  await click(find(view, "button.settings-trigger", "Settings"));
  const nav = find(view, "aside[aria-label='Settings navigation']");
  assert.equal(all(nav, ".settings-nav-item").length, 8);
  assert.equal(all(nav, ".settings-nav-item").some(el => /CLI Profile/i.test(el.textContent ?? "")), false);
  assert.ok(find(view, "[aria-label='Settings: Overview']"));

  await click(find(nav, ".settings-nav-item", "Machines & Models"));
  await click(find(view, "button", "+ Add machine"));
  const settingsMachines = find(view, "[aria-label='Settings: Machines & Models']");
  const addMachine = find(settingsMachines, "dialog[open][aria-label='Add machine']");
  await act(async () => {
    page.document.dispatchEvent(new page.KeyboardEvent("keydown", { key: "Escape", bubbles: true }) as never);
  });
  assert.equal(settingsMachines.contains(addMachine), false);
  assert.equal(view.querySelectorAll("aside[aria-label='Settings navigation']").length, 1);

  await type(find(nav, "input[aria-label='Search settings']"), "Standard Dev");
  assert.equal(nav.querySelectorAll("[role='option']").length, 0);
  await type(find(nav, "input[aria-label='Search settings']"), "");
  const rolesNav = find(nav, ".settings-nav-item", "Roles");
  assert.equal(find(rolesNav, ".settings-nav-right").textContent, "3");
  await click(rolesNav);
  const rolesMain = find(view, "[aria-label='Settings: Roles']");
  assert.doesNotMatch(rolesMain.textContent!, /Organization|Templates|Standard Dev/);
  const roleModal = await openRoleDetails(rolesMain, "QA");
  await click(find(roleModal, "button[aria-label='Default model for QA']"));
  await click(find(roleModal, "[role='listbox'][aria-label='Default model for QA'] [role='option']", "opus"));
  await click(find(roleModal, "button", "Save role"));
  assert.equal(JSON.parse(page.localStorage.getItem("troupe.roleDefaultModels") ?? "{}")["role:qa"], p2.id);
  await click(find(roleModal, "[role='listbox'][aria-label='Global roles'] [role='option']", "RD"));
  await click(find(roleModal, "button[aria-label='Default model for RD']"));
  await click(find(roleModal, "[role='listbox'][aria-label='Default model for RD'] [role='option']", "opus"));
  await click(find(roleModal, "button", "Save role"));
  assert.equal(JSON.parse(page.localStorage.getItem("troupe.roleDefaultModels") ?? "{}")["role:rd"], p2.id);
  await click(find(roleModal, "button", /^Close$/));

  await click(find(nav, "button", "Back to app"));
  assert.equal(view.querySelectorAll("aside[aria-label='App sidebar']").length, 1);

  await click(find(view, "aside.sidebar button[aria-label='New project']"));
  const modal = find(view, "[aria-label='Create Project & Team']");
  await click(find(modal, "button.role-toggle", "QA"));
  const qaModelBtn = find(modal, "button[aria-label='QA model']");
  assert.match(qaModelBtn.textContent!, /opus/);
  await click(find(modal, "button", "Cancel"));

  await act(async () => {
    page.document.dispatchEvent(new page.KeyboardEvent("keydown", { key: ",", metaKey: true, bubbles: true }) as never);
  });
  assert.equal(view.querySelectorAll("aside[aria-label='Settings navigation']").length, 1);
  await act(async () => {
    page.document.dispatchEvent(new page.KeyboardEvent("keydown", { key: "Escape", bubbles: true }) as never);
  });
  assert.equal(view.querySelectorAll("aside[aria-label='App sidebar']").length, 1);
});

test("New role validates the form, preserves edits on RPC failure, then saves and notifies", limit, async t => {
  const { scenario } = roleConfigScenario();
  const { view } = await mountWorkspace(t, scenario);
  await click(find(view, "button.settings-trigger", "Settings"));
  await click(find(view, ".settings-nav-item", "Roles"));
  await click(find(view, "button", /^New role$/));
  const form = find(view, "dialog[open] form");
  const name = find<HTMLInputElement>(form, "#tpl-role-name");
  const instructions = find<HTMLTextAreaElement>(form, "#tpl-role-instructions");
  await type(name, "  ");
  await click(find(form, "button", "Save role"));
  assert.match(find(form, ".field-error").textContent!, /Enter a role name/);
  assert.deepEqual(scenario.requests("role.create"), []);
  await type(name, "  Writer  ");
  await type(instructions, "Write the release notes.");
  await click(find(form, "button", /^Read-only$/));
  scenario.control.handle("role.create", () => { throw new FakeRpcError("Name already exists", -32602); });
  await click(find(form, "button", "Save role"));
  assert.match(find(form, "[role=alert]").textContent!, /Name already exists/);
  assert.equal(instructions.value, "Write the release notes.");
  scenario.control.handle("role.create", config => {
    const role = { id: "role:writer", config };
    scenario.storeRole(role);
    return role;
  });
  await type(name, "  Release writer ");
  await click(find(form, "button", "Save role"));
  assert.deepEqual(scenario.requests("role.create").at(-1), {
    name: "Release writer", instructions: "Write the release notes.", writesCode: false,
  });
  assert.ok(find(view, ".toast-item[role='status']", /^Created role "Release writer"$/));
  const createdModal = find(view, "dialog[open][aria-label='Global Roles']");
  assert.equal(find<HTMLInputElement>(createdModal, "#tpl-role-name").value, "Release writer");
  await click(find(createdModal, "button", /^Close$/));
  assert.ok(find(view, "button[aria-label='Edit role Release writer']"));
  assert.equal(view.querySelector("dialog[open]") === null, true);
});

test("Tracker URL guidance is available when creating a Project from the sidebar", limit, async t => {
  const { scenario } = roleConfigScenario();
  const { view } = await mountWorkspace(t, scenario);
  await click(find(view, "aside.sidebar button[aria-label='New project']"));
  assert.equal(trackerInput(find(view, "dialog[open][aria-label='Create Project & Team']")).value, "");
});

test("New Project summary prompts for missing fields and uses the Manager model without its tier suffix", limit, async t => {
  const { scenario } = roleConfigScenario();
  scenario.storeProfile({ id: "agy", config: { name: "Gemini", model: "gemini-high", cli: "agy", flags: [] } });
  scenario.storeProfile({ id: "flagged", config: {
    name: "custom · max", machineId: "machine:primary", model: "gpt-6.3-astra", reasoning: "max", cli: "codex", flags: ["-p", "custom"],
  } });
  const { view } = await mountWorkspace(t, scenario);
  await click(find(view, "aside.sidebar button[aria-label='New project']"));
  const modal = find(view, "dialog[open][aria-label='Create Project & Team']");
  const summary = () => find(modal, ".modal-foot .project-summary").textContent;
  const folder = find(modal, "#project-folder-input");
  const name = find(modal, "#project-name-input");
  const manager = find(modal, "button[aria-label='Manager model']");
  assert.equal(summary(), "Choose a folder to continue");
  await type(folder, "/");
  assert.equal(summary(), "Enter a project name");
  await type(folder, "/srv/demo");
  assert.equal(summary(), "demo · deep-model");
  await click(manager);
  await click(find(modal, "[role='option']", "-p custom"));
  assert.equal(find(manager, ".flag-chip").textContent, "-p custom");
  assert.equal(summary(), "demo · gpt-6.3-astra · -p custom");
  await click(manager);
  await click(find(modal, "[role='option']", "gemini"));
  assert.equal(find(manager, ".model-id").textContent, "gemini");
  assert.equal(summary(), "demo · gemini");
  await type(name, "   ");
  assert.equal(summary(), "Enter a project name");
  await type(name, "Custom");
  assert.equal(summary(), "Custom · gemini");
  await type(folder, "");
  assert.equal(summary(), "Choose a folder to continue");
});

test("Manager model switch notification includes launch flags and custom label", limit, async t => {
  const { scenario, session, fast, project, team } = roleConfigScenario();
  const flagged: CliProfile = {
    id: "profile:custom",
    config: {
      name: "Work · max", machineId: "machine:primary", cli: "codex", model: "gpt-6.3-astra", reasoning: "max", flags: ["-p", "custom"],
    },
  };
  scenario.storeProfile(flagged);
  scenario.storeManager({ id: session.managerId, projectId: project.id, config: {
    name: "Manager", defaultTeamId: team.id, cliOrder: [fast.id, flagged.id], scope: "", handbook: "",
  } });
  scenario.storeSession(session.update({
    managerTerminal: { machineId: "machine:primary", hcTerminalId: "primary/mgr" },
    currentProfileId: fast.id,
    conversationState: { kind: "ready" },
    managerState: { kind: "known", activity: { kind: "idle" } },
  }));
  const { view } = await mountWorkspace(t, scenario);
  await click(find(view, "button[aria-label='Manager model']"));
  const popover = find(document.body, ".combo-popover");
  await click(find(popover, "[role='option']", "-p custom"));
  await until(view, () => Boolean(view.querySelector(".toast-item")));
  assert.equal(find(view, ".toast-item").textContent, "Manager switched to worker · gpt-6.3-astra · max · -p custom · Work");
});

test("+ New project modal preserves Git flag in sidebar, resets isGit on manual path edit, and saves selected roles", limit, async t => {
  const scenario = v2Scenario();
  scenario.storeProfile({ id: "any", config: { cli: "agy", name: "Any", model: "legacy", flags: [] } });
  scenario.storeMachine({
    id: "machine:registered-desktop",
    config: { name: "MacBook", canSleep: true, profileId: null },
    address: { kind: "desktop", clientId: "desk" },
    hcMachineId: "dev",
    hcVersion: "0.1.22",
    hcVersionStatus: "supported",
    setup: { kind: "ready" },
    connection: "online",
    cliHealth: [],
    toolHealth: [],
  });
  scenario.storeProfile({
    id: "cli-profile:p1",
    config: { name: "dev-linux · gpt-5.4 · high", cli: "codex", model: "gpt-5.4", reasoning: "high", flags: [], machineId: "machine:dev" },
  });
  scenario.storeRole({ id: "role:rd", config: { name: "RD", instructions: "Write code", writesCode: true } });
  scenario.storeRole({ id: "role:rev", config: { name: "Reviewer", instructions: "Review PRs", writesCode: false } });
  const existing: Project = {
    id: "project:existing", hostingAccess: "unsupported",
    config: { name: "existing", primaryMachineId: "machine:dev", repositories: [{ machineId: "machine:dev", path: "/srv/existing" }] },
  };
  scenario.storeProject(existing);

  const desktop = createDesktop({ path: "/srv/api-service", isGit: true });
  scenario.control.handle("project.probeDirectory", ({ path }) => ({ exists: true, kind: path === "/srv/api-service" ? "git" : "plain" }));
  const { view } = await mountWorkspace(t, scenario, desktop);

  await click(find(view, "aside.sidebar button[aria-label='New project']"));
  const modal = find(view, "[aria-label='Create Project & Team']");
  assert.match(find(modal, "button[aria-label='Manager model']").textContent!, /gpt-5\.4.*MacBook/);
  assert.match(find(modal, ".modal-foot").textContent!, /Choose a folder to continue/);
  const warning = find(modal, "[role=status]", /this machine can sleep/i);
  for (const detail of [/close the lid or shut down/i, /coding roles pause/i, /another computer/i, /history and the last terminal screen/i, /always-on control plane or SSH machine/i]) {
    assert.match(warning.textContent!, detail);
  }
  assert.ok(find(modal, ".field-label-aux", "on MacBook"));
  await chooseSystemFolder(modal, "MacBook");
  await until(view, () => find<HTMLInputElement>(modal, "#project-name-input").value === "api-service");
  assert.match(modal.textContent!, /Git repository detected/);
  assert.match(find(modal, ".modal-foot").textContent!, /api-service · gpt-5\.4/);

  await type(find(modal, "#project-folder-input"), "/Users/me/plain-dir");
  assert.doesNotMatch(modal.textContent!, /looks like a local macOS folder/);
  await until(view, () => modal.textContent!.includes("Plain folder mode"));

  await chooseSystemFolder(modal, "MacBook");
  await until(view, () => find<HTMLInputElement>(modal, "#project-folder-input").value === "/srv/api-service");
  assert.match(modal.textContent!, /Git repository detected/);
  await until(view, () => scenario.control.requests.some(request =>
    request.method === "project.probeDirectory" && request.params.input.path === "/srv/api-service"));

  await click(find(modal, "button.role-toggle", "RD"));
  await click(find(modal, "button.role-toggle", "Reviewer"));
  await pickStartup(startupButton(modal, "RD"), 2);
  assert.deepEqual(scenario.requests("team.create"), []);

  await click(find(modal, "button", "Create & Start Chat"));
  await until(view, () => view.querySelectorAll("[aria-label='Create Project & Team']").length === 0);
  assert.deepEqual(scenario.requests("project.create")[0], {
    name: "api-service",
    repository: "api-service",
    primaryMachineId: "machine:registered-desktop",
    repositories: [{ machineId: "machine:registered-desktop", path: "/srv/api-service" }],
  });
  assert.ok(find(view, ".tree-project-row", "api-service"));
  assert.equal(scenario.requests("team.create").length, 1);
  for (const team of scenario.requests("team.create") as { config: Team["config"] }[]) {
    assert.deepEqual(team.config.roles.map(role => role.cliOrder), [["cli-profile:p1"], ["cli-profile:p1"]]);
  }
  assert.equal(find(view, ".tree-project-kind").textContent, "git");
  await act(async () => scenario.storeProject({ ...existing, directoryKind: "git" }));
  await click(find(view, "button[aria-label='Focus project: existing']"));
  assert.ok(find(view, ".tree-project-row", "existing"));
  assert.equal(find(view, ".tree-project-kind").textContent, "git");
  assert.ok(find(view, ".tree-project-kind svg"));
});

test("Role editors reset state across entries and stale/empty role defaults fall back cleanly without mutating frozen worktree teams", limit, async t => {
  const scenario = v2Scenario();
  scenario.storeMachine({
    id: "machine:dev",
    config: { name: "dev-linux", canSleep: false, profileId: null },
    address: { kind: "ssh", host: "dev-linux" },
    hcMachineId: "dev",
    hcVersion: "0.1.22",
    hcVersionStatus: "supported",
    setup: { kind: "ready" },
    connection: "online",
    cliHealth: [],
    toolHealth: [],
  });
  const p1: CliProfile = { id: "cli-profile:p1", config: { name: "dev-linux · gpt-5.4 · high", cli: "codex", model: "gpt-5.4", reasoning: "high", flags: [], machineId: "machine:dev" } };
  const p2: CliProfile = { id: "cli-profile:p2", config: { name: "dev-linux · opus · high", cli: "claude", model: "opus", reasoning: "high", flags: [], machineId: "machine:dev" } };
  scenario.storeProfile(p1);
  scenario.storeProfile(p2);

  const rdRole: Role = { id: "role:rd", config: { name: "RD", instructions: "Write production code", writesCode: true } };
  const revRole: Role = { id: "role:rev", config: { name: "Reviewer", instructions: "Audit diffs carefully", writesCode: false } };
  const qaRole: Role = { id: "role:qa", config: { name: "QA", instructions: "Verify edge cases", writesCode: false } };
  scenario.storeRole(rdRole);
  scenario.storeRole(revRole);
  scenario.storeRole(qaRole);

  const project: Project = {
    id: "project:p1",
    hostingAccess: "unsupported",
    config: { name: "demo", primaryMachineId: "machine:dev", repositories: [{ machineId: "machine:dev", path: "/srv/demo" }] },
  };
  scenario.storeProject(project);
  const projectTeam: Team = {
    id: "team:proj",
    projectId: project.id,
    config: {
      name: "Demo Team",
      roles: [
        { roleId: "role:rd", count: 1, cliOrder: [p1.id], overrides: "", skills: [] },
        { roleId: "role:qa", count: 1, cliOrder: ["cli-profile:deleted"], overrides: "", skills: [] },
      ],
    },
  };
  scenario.storeTeam(projectTeam);
  const manager: Manager = {
    id: "manager:m1",
    projectId: project.id,
    config: { name: "Manager", scope: "demo", defaultTeamId: projectTeam.id, cliOrder: [p1.id], handbook: "" },
  };
  scenario.storeManager(manager);
  const worktree: Worktree = {
    id: "wt:1",
    sessionId: "session:1",
    name: "wt-1",
    primaryMachineId: "machine:dev",
    frozenTeam: { team: projectTeam, roles: [rdRole, qaRole], cliProfiles: [p1, p2] },
    addedRoles: [],
    activity: { kind: "working" },
    archiveProgress: { status: "notStarted" },
    deliveryBranches: [],
  };
  scenario.storeWorktree(worktree);
  scenario.storeSession({
    id: "session:1",
    managerId: manager.id,
    managerShortId: "m1",
    name: "Main thread",
    phase: "executing",
    cliSessions: [],
    teamId: projectTeam.id,
    worktreeId: worktree.id,
    managerTerminal: { machineId: "machine:dev", hcTerminalId: "dev/m1" },
    currentProfileId: p1.id,
    conversationState: { kind: "ready" },
    managerState: { kind: "known", activity: { kind: "idle" } },
  });

  page.localStorage.setItem("troupe.roleDefaultModels", JSON.stringify({ "role:qa": "cli-profile:deleted", "role:rev": "" }));
  const { view } = await mountWorkspace(t, scenario);

  await expandTeam(view);
  await click(find(view, ".bench-toggle"));
  await click(find(view, "button.tree-idle-chip", "QA"));
  const idlePane = find(view, "section[aria-label='QA standby']");
  const idleModelBtn = find(idlePane, "button[aria-label='Default model for QA']");
  assert.match(idleModelBtn.textContent!, /gpt-5\.4/);
  await click(idleModelBtn);
  const idlePop = find(page.document.body as unknown as Element, ".combo-popover");
  await click(find(idlePop, "[role='option']", "opus"));
  assert.match(find(idlePane, "button[aria-label='Default model for QA']").textContent!, /opus/);
  assert.equal(scenario.requests("team.update").length, 0);

  await click(find(view, "button.settings-trigger", "Settings"));
  await click(find(view, "aside[aria-label='Settings navigation'] .settings-nav-item", "Roles"));
  const rolesMain = find(view, "[aria-label='Settings: Roles']");

  assert.match(find(rolesMain, "button[aria-label='Edit role Reviewer']").textContent!, /gpt-5\.4/);

  const rdDrawer = await openRoleDetails(rolesMain, "RD");
  assert.equal(find<HTMLInputElement>(rdDrawer, "#tpl-role-name").value, "RD");
  await type(find(rdDrawer, "#tpl-role-name"), "Unsaved role name");
  await click(find(rdDrawer, "button", /^Close$/));
  const revDrawer = await openRoleDetails(rolesMain, "Reviewer");
  assert.equal(find<HTMLInputElement>(revDrawer, "#tpl-role-name").value, "Reviewer");
  await type(find(revDrawer, "#tpl-role-instructions"), "Audit diffs carefully\nVerify checks");
  await click(find(revDrawer, "button", "Save role"));
  await until(view, () => scenario.requests("role.update").length === 1);
  assert.ok(find(view, ".toast-item[role='status']", /^Updated role "Reviewer"$/));
  assert.equal(scenario.roles.get("role:rev")!.config.name, "Reviewer");
  assert.equal(scenario.roles.get("role:rev")!.config.instructions, "Audit diffs carefully\nVerify checks");
  assert.equal(scenario.roles.get("role:rev")!.config.writesCode, false);
});

test("useMachineRoutes isolates per-machine register failures, clears transient routeError, and protects shared hcMachineId on delete", limit, async t => {
  page.localStorage.removeItem("troupe.machineRoutes");
  let failLocalHc = true;
  const removed: string[] = [];
  const registered: string[] = [];
  const api: MachineApi = {
    localHc: async () => {
      if (failLocalHc) throw Error("temporary hc probe error");
      return { supported: true, version: "0.1.22" };
    },
    localName: async () => "MacBook",
    installLocalHc: async () => {},
    register: async host => {
      registered.push(host);
      if (host.includes(" ")) throw Error("Invalid SSH host");
      return { kind: "ready", id: host === "good-box" ? "core:good" : "core:shared" };
    },
    remove: async id => { removed.push(id); },
    login: () => ({ write() {}, close() {} }),
  };

  const makeMachine = (id: string, host: string, hcMachineId: string | null): Machine => ({
    id,
    config: { name: id, canSleep: false, profileId: null },
    address: { kind: "ssh", host },
    hcMachineId,
    hcVersion: "0.1.22",
    hcVersionStatus: "supported",
    setup: { kind: "ready" },
    connection: "online",
    cliHealth: [],
    toolHealth: [],
  });

  const badMachine = makeMachine("machine:bad", "bad host", null);
  const goodMachine = makeMachine("machine:good", "good-box", "core:good");
  const controlMachine: Machine = {
    ...goodMachine, id: "machine:control", address: { kind: "control" }, hcMachineId: "core:control",
  };
  const sharedA = makeMachine("machine:shared-a", "shared-a", "core:shared");
  const sharedB = makeMachine("machine:shared-b", "shared-b", "core:shared");

  let latest!: MachineRoutesHandle;
  function Probe({ list }: { list: Machine[] }) {
    latest = useMachineRoutes(api, list, "connected");
    return <div data-error={latest.routeError}>{latest.desktopRegs["machine:good"]?.kind ?? ""}</div>;
  }

  const host = page.document.createElement("div");
  page.document.body.appendChild(host);
  const root = createRoot(host as unknown as Element);
  t.after(async () => {
    await act(async () => { root.unmount(); });
    host.remove();
  });

  const view = host as unknown as HTMLElement;
  await act(async () => { root.render(<Probe list={[badMachine, goodMachine, controlMachine]} />); });
  await until(view, () => latest.routeError.includes("temporary hc probe error"));

  failLocalHc = false;
  await act(async () => { latest.refreshRoutes(); });
  await until(view, () => latest.routeError === "" && latest.desktopRegs["machine:good"]?.kind === "ready");
  assert.equal(latest.desktopRegs["machine:bad"]?.kind, "failed");
  assert.deepEqual(registered, ["bad host", "good-box"]);
  await act(async () => { await latest.removeLocalRoute(controlMachine); });
  assert.equal(removed.length, 0);

  await act(async () => { root.render(<Probe list={[sharedA, sharedB]} />); });
  await act(async () => { await latest.removeLocalRoute(sharedA); });
  assert.equal(removed.includes("core:shared"), false);

  await act(async () => { root.render(<Probe list={[sharedB]} />); });
  await until(view, () => latest.desktopRegs["machine:shared-b"]?.kind === "ready");
  await act(async () => { await latest.removeLocalRoute(sharedB); });
  assert.equal(removed.filter(id => id === "core:shared").length, 1);
});

test("deleted CliProfile IDs are filtered from cliOrder across draft IdleRole update and Manager switch", limit, async t => {
  page.localStorage.removeItem("troupe.roleDefaultModels");
  const scenario = v2Scenario();
  scenario.storeMachine({
    id: "machine:dev",
    config: { name: "dev-linux", canSleep: false, profileId: null },
    address: { kind: "ssh", host: "dev-linux" },
    hcMachineId: "dev",
    hcVersion: "0.1.22",
    hcVersionStatus: "supported",
    setup: { kind: "ready" },
    connection: "online",
    cliHealth: [],
    toolHealth: [],
  });
  const p1: CliProfile = { id: "cli-profile:p1", config: { name: "dev-linux · gpt-5.4 · high", cli: "codex", model: "gpt-5.4", reasoning: "high", flags: [], machineId: "machine:dev" } };
  const p2: CliProfile = { id: "cli-profile:p2", config: { name: "dev-linux · opus · high", cli: "claude", model: "opus", reasoning: "high", flags: [], machineId: "machine:dev" } };
  scenario.storeProfile(p1);
  scenario.storeProfile(p2);

  const rdRole: Role = { id: "role:rd", config: { name: "RD", instructions: "Write code", writesCode: true } };
  const qaRole: Role = { id: "role:qa", config: { name: "QA", instructions: "Verify code", writesCode: false } };
  const revRole: Role = { id: "role:rev", config: { name: "Reviewer", instructions: "Review PRs", writesCode: false } };
  scenario.storeRole(rdRole);
  scenario.storeRole(qaRole);
  scenario.storeRole(revRole);

  const existingProject: Project = {
    id: "project:draft",
    hostingAccess: "unsupported",
    config: { name: "draft-proj", primaryMachineId: "machine:dev", repositories: [{ machineId: "machine:dev", path: "/srv/draft" }] },
  };
  scenario.storeProject(existingProject);
  const draftTeam: Team = {
    id: "team:draft",
    projectId: existingProject.id,
    config: {
      name: "Draft Team",
      roles: [
        { roleId: "role:rd", count: 1, cliOrder: ["cli-profile:deleted"], overrides: "", skills: [] },
        { roleId: "role:qa", count: 1, cliOrder: ["cli-profile:deleted", p1.id], overrides: "", skills: [] },
      ],
    },
  };
  scenario.storeTeam(draftTeam);
  const manager: Manager = {
    id: "manager:m1",
    projectId: existingProject.id,
    config: { name: "Manager", scope: "draft-proj", defaultTeamId: draftTeam.id, cliOrder: ["cli-profile:deleted", p1.id], handbook: "" },
  };
  scenario.storeManager(manager);
  scenario.storeSession({
    id: "session:1",
    managerId: manager.id,
    managerShortId: "m1",
    name: "Main thread",
    phase: "draft",
    cliSessions: [],
    teamId: draftTeam.id,
    worktreeId: null,
    managerTerminal: { machineId: "machine:dev", hcTerminalId: "dev/m1" },
    currentProfileId: "cli-profile:deleted",
    conversationState: { kind: "ready" },
    managerState: { kind: "known", activity: { kind: "idle" } },
  });

  const { view } = await mountWorkspace(t, scenario);

  await expandTeam(view);
  await click(find(view, ".bench-toggle"));
  await click(find(view, "button.tree-idle-chip", "QA"));
  const idlePane = find(view, "section[aria-label='QA standby']");
  await click(find(idlePane, "button[aria-label='Default model for QA']"));
  const idlePop = find(page.document.body as unknown as Element, ".combo-popover");
  await click(find(idlePop, "[role='option']", "opus"));
  await until(view, () => scenario.teams.get("team:draft")!.config.roles.every(r => !r.cliOrder.includes("cli-profile:deleted")));
  assert.deepEqual(scenario.teams.get("team:draft")!.config.roles.find(r => r.roleId === "role:qa")!.cliOrder, [p2.id, p1.id]);

  scenario.setFailManagerNextLevel("Transient rate limit");
  await click(find(view, "button[aria-label='Manager model']"));
  const mgrPop1 = find(page.document.body as unknown as Element, ".combo-popover");
  await click(find(mgrPop1, "[role='option']", "opus"));
  await until(view, () => view.textContent!.includes("Transient rate limit"));
  assert.deepEqual(scenario.managers.get("manager:m1")!.config.cliOrder, ["cli-profile:deleted", p1.id]);

  scenario.setFailManagerNextLevel(null);
  await click(find(view, "button[aria-label='Manager model']"));
  const mgrPop2 = find(page.document.body as unknown as Element, ".combo-popover");
  await click(find(mgrPop2, "[role='option']", "opus"));
  await until(view, () => scenario.sessions.get("session:1")!.currentProfileId === p2.id);
  assert.deepEqual(scenario.managers.get("manager:m1")!.config.cliOrder, ["cli-profile:deleted", p1.id]);
});

function roleConfigScenario() {
  const scenario = v2Scenario();
  const session = sessionScenario(scenario.control);
  const profile = (id: string, model: string, machineId: string): CliProfile => ({
    id, config: { name: model, cli: "codex", model, machineId, reasoning: "high", flags: [] },
  });
  const fast = profile("profile:fast", "fast-model", "machine:primary");
  const deep = profile("profile:deep", "deep-model", "machine:remote");
  scenario.storeMachine({ ...sshWorker, id: "machine:remote", hcMachineId: "remote", config: { name: "studio", canSleep: true } });
  scenario.storeProfile(fast);
  scenario.storeProfile(deep);
  const reviewer: Role = {
    id: "role:reviewer", config: { name: "Reviewer", instructions: "## Review changes", writesCode: false },
  };
  const team: Team = {
    id: "team:review", projectId: session.projectId, config: { name: "Review team", roles: [{
      roleId: reviewer.id, count: 2, cliOrder: ["profile:fast", "profile:missing", "profile:deep"],
      overrides: "Check error paths", skills: [{ packId: "pack:review", skill: "audit" }],
    }] },
  };
  scenario.storeMachine({ ...sshWorker, id: "machine:primary", hcMachineId: "primary" });
  const project: Project = { id: session.projectId, hostingAccess: "unsupported", config: {
    name: "Review project", primaryMachineId: "machine:primary", rules: "Require tests", repositories: [],
  } };
  scenario.storeProject(project);
  scenario.storeRole(reviewer);
  scenario.storeTeam(team);
  session.update({ teamId: team.id });
  return { scenario, session, reviewer, team, project, fast, deep };
}

test("Manager messages retain the recorded execution machine after its terminal is gone", limit, async t => {
  const { scenario, session, fast } = roleConfigScenario();
  scenario.storeProfile({ ...fast, config: { ...fast.config, machineId: null } });
  const detached = session.update({ currentProfileId: fast.id, managerTerminal: null, managerMachineId: "machine:remote" });
  scenario.control.emit({ kind: "conversationAppended", entry: { id: "entry:detached", turnId: "turn:detached",
    sessionId: detached.id, createdAt: "2026-12-04T10:00:00Z", content: { kind: "manager", text: "Review complete.", options: [] } } });
  const { view } = await mountWorkspace(t, scenario);
  assert.equal(find(view, ".msg-manager-meta .host-chip").textContent, "studio");
});

test("A Manager waiting for login can retry its only CLI Profile after signing in", limit, async t => {
  const { scenario, session, fast, project, team } = roleConfigScenario();
  scenario.storeManager({ id: session.managerId, projectId: project.id, config: {
    name: "Manager", defaultTeamId: team.id, cliOrder: [fast.id], scope: "", handbook: "",
  } });
  const paused = session.update({ managerTerminal: null, currentProfileId: fast.id, conversationState: { kind: "stopped" },
    managerState: { kind: "known", activity: { kind: "blocked", reason: "auth", message: "Sign in to Codex on worker",
      actions: ["relaunch"] } } });
  scenario.control.handle("session.relaunch", () => session.update({
    managerTerminal: { machineId: "machine:primary", hcTerminalId: "primary/mgr" },
    managerState: { kind: "known", activity: { kind: "idle" } }, conversationState: { kind: "ready" },
  }));
  const { view } = await mountWorkspace(t, scenario);
  assert.doesNotMatch(view.textContent!, /Switch to next tier/);
  await click(find(view, "button", "Retry after sign-in"));
  assert.deepEqual(scenario.requests("session.relaunch"), [{ id: paused.id }]);
  assert.doesNotMatch(view.textContent!, /Retry after sign-in/);
  assert.match(find(view, "button[aria-label='Manager model']").textContent!, /fast-model/);
});

test("A Manager waiting for login can advance to the next CLI Profile without a running terminal", limit, async t => {
  const { scenario, session, fast, deep, project, team } = roleConfigScenario();
  scenario.storeManager({ id: session.managerId, projectId: project.id, config: {
    name: "Manager", defaultTeamId: team.id, cliOrder: [fast.id, deep.id], scope: "", handbook: "",
  } });
  const paused = session.update({ managerTerminal: null, currentProfileId: fast.id, conversationState: { kind: "stopped" },
    managerState: { kind: "known", activity: { kind: "blocked", reason: "auth", message: "Sign in to Codex on worker",
      actions: ["relaunch", "nextLevel"] } } });
  scenario.control.handle("session.nextLevel", () => session.update({ currentProfileId: deep.id,
    managerState: { kind: "known", activity: { kind: "idle" } } }));
  const { view } = await mountWorkspace(t, scenario);
  assert.ok(find(view, "button", "Retry after sign-in"));
  await click(find(view, "button", "Switch to next tier"));
  assert.deepEqual(scenario.requests("session.nextLevel"), [{ id: paused.id }]);
  const trigger = find(view, "button[aria-label='Manager model']");
  assert.equal(find(trigger, ".model-id").textContent, "deep-model");
  assert.equal(find(trigger, ".machine-name").textContent, "studio");
});

test("Project home opens an available Manager team and uses the registered role default model", limit, async t => {
  const { scenario, session, project, team, fast, deep } = roleConfigScenario();
  const active: Manager = { id: session.managerId, projectId: project.id, config: {
    name: "Delivery", defaultTeamId: team.id, cliOrder: [fast.id], scope: "", handbook: "",
  } };
  const retired = { ...active, id: "manager:legacy", config: { ...active.config, name: "Legacy", defaultTeamId: "team:deleted" } };
  scenario.control.handle("projectBoard.get", () => ({
    projectId: project.id, widgets: [], layout: [], snapshots: {}, customWidgets: [], approvals: [], diagnostics: {}, managers: [retired, active], teams: [{ ...team, config: { ...team.config, roles: [] } }],
    integrationBranch: "main", revision: 1, undoDepth: 0,
  }));
  const { view } = await mountWorkspace(t, scenario);
  await click(find(view, ".settings-trigger", "Settings"));
  await click(find(view, ".settings-nav-item", "Roles"));
  const reviewerDrawer = await openRoleDetails(view, "Reviewer");
  await click(find(reviewerDrawer, "button[aria-label='Default model for Reviewer']"));
  await click(find(reviewerDrawer, "[role='option']", deep.config.model));
  await click(find(reviewerDrawer, "button", "Save role"));
  await click(find(view, "button", "Back to app"));
  await click(find(view, ".tree-project-row"));
  const edit = find<HTMLButtonElement>(view, "button[aria-label='Edit roles']");
  await until(view, () => !edit.disabled);
  await click(edit);
  const panel = find(view, "dialog.home-team-dialog");
  const managers = find<HTMLSelectElement>(panel, "select");
  assert.equal(managers.value, active.id);
  assert.ok(find<HTMLOptionElement>(managers, "option", "Legacy (roles unavailable)").disabled);
  await click(find(panel, "button", /^Add role$/));
  await click(find(panel, "button[aria-label='Add Reviewer']"));
  await click(find(panel, "[role='tab']", /^Models/));
  const model = find<HTMLButtonElement>(panel, "button[aria-label='Reviewer model 1']");
  assert.ok(model.querySelector(".dot-green[aria-label='online']"));
  assert.equal(find(model, ".model-id").textContent, "deep-model");
  assert.equal(find(model, ".tier-chip").textContent, "high");
  assert.equal(find(model, ".combo-model-caption").textContent, "Codex · studio");
  assert.ok(model.querySelector(".combo-model-secondary svg[aria-label='Can sleep']"));
});

test("Project home promotes a fallback when the primary model is no longer registered", limit, async t => {
  const { scenario, session, project, team, fast } = roleConfigScenario();
  scenario.control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: {
    resource: "skillPack",
    value: {
      id: "pack:review",
      config: { name: "Review skills", source: { kind: "directory", path: "/skills/review" }, enabledSkills: ["audit"] },
      installations: [],
      skills: [{ name: "audit", description: "", path: "audit/SKILL.md", enabled: true, manualOnly: false, fileCount: 1, totalBytes: 64, scriptPaths: [], executablePaths: [], externalRefs: [] }],
      teamIds: [team.id],
    },
  } } });
  const member = team.config.roles[0];
  member.cliOrder = ["profile:deleted", fast.id];
  const manager: Manager = { id: session.managerId, projectId: project.id, config: {
    name: "Delivery", defaultTeamId: team.id, cliOrder: [fast.id], scope: "", handbook: "",
  } };
  const board = { projectId: project.id, widgets: [], layout: [], snapshots: {}, customWidgets: [], approvals: [], diagnostics: {}, managers: [manager], teams: [team], integrationBranch: "main", revision: 1, undoDepth: 0 };
  scenario.control.handle("projectBoard.get", () => board);
  scenario.control.handle("project.updateTeam", () => ({ ...board, revision: 2 }));
  const { view } = await mountWorkspace(t, scenario);
  await click(find(view, ".tree-project-row"));
  const edit = find<HTMLButtonElement>(view, "[aria-label='Edit roles']");
  await until(view, () => !edit.disabled);
  await click(edit);
  const panel = find(view, "dialog.home-team-dialog");
  const save = find<HTMLButtonElement>(panel, "button", "Save roles");
  assert.ok(save.disabled);
  await click(find(panel, "[role='tab']", /^Models/));
  const primary = find<HTMLButtonElement>(panel, "button[aria-label='Reviewer model 1']");
  assert.equal(find(primary, ".combo-placeholder").textContent, "Unavailable profile");
  await click(primary);
  const popover = find(document.body, "[role='listbox'][aria-label='Reviewer model 1']");
  await click(find(popover, "[role='option']", "fast-model"));
  assert.equal(save.disabled, false);
  assert.equal(panel.querySelector("[aria-label='Reviewer model 2']") === null, true);
  await click(save);
  assert.deepEqual(scenario.requests("project.updateTeam"), [{
    projectId: project.id, managerId: manager.id, expectedRevision: 1, roles: [{ ...member, cliOrder: [fast.id] }],
  }]);
});

test("Clicking a Project reference in RoleConfigModal opens that Project Home team dialog with the Role pre-selected", limit, async t => {
  const { scenario, session, project, team, reviewer, fast } = roleConfigScenario();
  const rd: Role = { id: "role:rd", config: { name: "RD", instructions: "Build code", writesCode: true } };
  scenario.storeRole(rd);
  const multiRoleTeam: Team = {
    ...team,
    config: {
      ...team.config,
      roles: [
        { roleId: rd.id, count: 1, cliOrder: [fast.id], overrides: "", skills: [] },
        { roleId: reviewer.id, count: 0, cliOrder: [fast.id], overrides: "Check accessibility", skills: [] },
      ],
    },
  };
  scenario.storeTeam(multiRoleTeam);
  const manager: Manager = { id: session.managerId, projectId: project.id, config: {
    name: "Delivery", defaultTeamId: multiRoleTeam.id, cliOrder: [fast.id], scope: "", handbook: "",
  } };
  scenario.storeManager(manager);
  const board = {
    projectId: project.id, widgets: [], layout: [], snapshots: {}, customWidgets: [], approvals: [], diagnostics: {},
    managers: [manager], teams: [multiRoleTeam], integrationBranch: "main", revision: 1, undoDepth: 0,
  };
  scenario.control.handle("projectBoard.get", () => board);
  const { view } = await mountWorkspace(t, scenario);
  await click(find(view, ".settings-trigger", "Settings"));
  await click(find(view, ".settings-nav-item", "Roles"));
  const modal = await openRoleDetails(view, "Reviewer");
  await click(find(modal, "button", project.config.name));
  await until(view, () => Boolean(view.querySelector("dialog.home-team-dialog")));
  const teamDialog = find(view, "dialog.home-team-dialog");
  assert.equal(teamDialog.querySelector(".home-team-detail-title h3")?.textContent, "Reviewer",
    "Jumping from Role modal Used by Project must pre-select that Role in ProjectHomeTeam");
});

test("Navigating away while projectBoard.get is pending cancels openProjectTeamRequest so returning does not pop the Team dialog", limit, async t => {
  const { scenario, session, project, team, reviewer, fast } = roleConfigScenario();
  const multiRoleTeam: Team = {
    ...team,
    config: {
      ...team.config,
      roles: [{ roleId: reviewer.id, count: 0, cliOrder: [fast.id], overrides: "Check accessibility", skills: [] }],
    },
  };
  scenario.storeTeam(multiRoleTeam);
  const manager: Manager = { id: session.managerId, projectId: project.id, config: {
    name: "Delivery", defaultTeamId: multiRoleTeam.id, cliOrder: [fast.id], scope: "", handbook: "",
  } };
  scenario.storeManager(manager);
  const board: ProjectBoardState = {
    projectId: project.id, widgets: [], layout: [], snapshots: {}, customWidgets: [], approvals: [], diagnostics: {},
    managers: [manager], teams: [multiRoleTeam], integrationBranch: "main", revision: 1, undoDepth: 0,
  };
  let boardMode: "ready" | "empty" = "ready";
  scenario.control.handle("projectBoard.get", () => (
    boardMode === "empty" ? { ...board, managers: [], teams: [] } : board
  ));
  const releaseFirst = scenario.control.hold("projectBoard.get");

  const { view } = await mountWorkspace(t, scenario);
  await click(find(view, ".settings-trigger", "Settings"));
  await click(find(view, ".settings-nav-item", "Roles"));
  const drawer = await openRoleDetails(view, "Reviewer");
  await click(find(drawer, "button", project.config.name));
  await scenario.control.until(() => scenario.requests("projectBoard.get").length >= 1);
  assert.ok(view.querySelector("main[aria-label='Project home']"));
  assert.equal(view.querySelector("dialog.home-team-dialog") === null, true);

  await click(find(view, ".settings-trigger", "Settings"));
  await act(async () => releaseFirst());
  await click(find(view, "button", "Back to app"));
  await click(find(view, ".tree-project-row"));
  await until(view, () => !find<HTMLButtonElement>(view, "button[aria-label='Edit roles']").disabled);
  assert.equal(view.querySelector("dialog.home-team-dialog") === null, true,
    "Leaving ProjectHome before projectBoard.get resolves must clear openProjectTeamRequest");

  boardMode = "empty";
  await click(find(view, ".settings-trigger", "Settings"));
  await click(find(view, ".settings-nav-item", "Roles"));
  const drawer2 = await openRoleDetails(view, "Reviewer");
  await click(find(drawer2, "button", project.config.name));
  await until(view, () => Boolean(view.querySelector("main[aria-label='Project home']")) && !view.textContent!.includes("Loading project board..."));
  assert.equal(view.querySelector("dialog.home-team-dialog") === null, true);

  boardMode = "ready";
  await click(find(view, ".settings-trigger", "Settings"));
  await click(find(view, "button", "Back to app"));
  await click(find(view, ".tree-project-row"));
  await until(view, () => !find<HTMLButtonElement>(view, "button[aria-label='Edit roles']").disabled);
  assert.equal(view.querySelector("dialog.home-team-dialog") === null, true,
    "An unmatched openProjectTeamRequest must be consumed and not reopen on later visits");
});

test("Project home saves registered team roles against the revision at edit time", limit, async t => {
  const { scenario, session, project, team, reviewer, fast, deep } = roleConfigScenario();
  const emptyTeam = { ...team, projectId: project.id, config: { ...team.config, roles: [] } };
  const manager: Manager = { id: session.managerId, projectId: project.id, config: {
    name: "Delivery", defaultTeamId: emptyTeam.id, cliOrder: [fast.id], scope: "", handbook: "",
  } };
  let board: ProjectBoardState = { projectId: project.id, widgets: [], layout: [], snapshots: {}, customWidgets: [], approvals: [], diagnostics: {}, managers: [manager], teams: [emptyTeam],
    integrationBranch: "main", revision: 5, undoDepth: 0 };
  scenario.control.handle("projectBoard.get", () => board);
  scenario.control.handle("project.updateTeam", input => {
    if (input.expectedRevision !== board.revision) {
      throw new FakeRpcError("Revision conflict", 1008, { currentRevision: board.revision });
    }
    const updated = { ...emptyTeam, projectId: project.id, config: { ...emptyTeam.config, roles: input.roles } };
    return board = { ...board, revision: board.revision + 1, undoDepth: 1, teams: [updated] };
  });
  const { view } = await mountWorkspace(t, scenario);
  await click(find(view, ".tree-project-row"));
  const edit = find<HTMLButtonElement>(view, "button[aria-label='Edit roles']");
  await until(view, () => !edit.disabled);
  async function chooseModel(panel: Element, label: string, modelText: string) {
    await click(find(panel, `button[aria-label='${label}']`));
    const popover = find(document.body, `[role='listbox'][aria-label='${label}']`);
    await click(find(popover, "[role='option']", modelText));
  }
  async function editRole() {
    await click(edit);
    const panel = find(view, "dialog.home-team-dialog");
    assert.equal(all(panel, "label", /^Manager$/).length, 0);
    await click(find(panel, "button", /^Add role$/));
    await click(find(panel, "[aria-label='Add Reviewer']"));
    await click(find(panel, "[role='tab']", /^Models/));
    await type(find(panel, "[aria-label='Reviewer startup']"), "3");
    await chooseModel(panel, "Reviewer model 1", "fast-model");
    const addFallback = find(panel, "button[aria-label='Add Reviewer fallback model']");
    assert.equal(find(addFallback, ".combo-placeholder").textContent, "Add fallback model...");
    await chooseModel(panel, "Add Reviewer fallback model", "deep-model");
    await chooseModel(panel, "Reviewer model 1", "deep-model");
    return panel;
  }
  const first = await editRole();
  board = { ...board, revision: 6, integrationBranch: "release" };
  await act(async () => scenario.control.emit({ kind: "projectBoardChanged", projectId: project.id, revision: 6 }));
  await until(view, () => view.querySelector("[aria-label='Edit integration branch']")?.textContent === "release");
  await click(find(first, "button", "Save roles"));
  await until(view, () => first.isConnected && !!first.querySelector("[role='alert']"));
  const roles = [{ roleId: reviewer.id, count: 3, cliOrder: [deep.id, fast.id], overrides: "", skills: [] }];
  const params = { projectId: project.id, managerId: manager.id, roles };
  assert.deepEqual(scenario.requests("project.updateTeam"), [{ ...params, expectedRevision: 5 }]);
  await click(find(first, "button", "Save roles"));
  await until(view, () => !first.isConnected);
  assert.deepEqual(scenario.requests("project.updateTeam")[1], { ...params, expectedRevision: 6 });
  await click(edit);
  const saved = find(view, "dialog.home-team-dialog");
  assert.equal(find(saved, "h2").textContent, `${project.config.name} Roles`);
  await click(find(saved, "[role='tab']", /^Models/));
  assert.equal(find(find(saved, "button[aria-label='Reviewer model 1']"), ".model-id").textContent, "deep-model");
  assert.equal(find(find(saved, "button[aria-label='Reviewer model 2']"), ".model-id").textContent, "fast-model");
  assert.ok(find(saved, "button[aria-label='Remove Reviewer fallback 1']"));
  await click(find(saved, "[aria-label='Remove Reviewer']"));
  await click(find(saved, "button", /^Add role$/));
  assert.ok(find(saved, "[aria-label='Add Reviewer']"));
});

test("On call filters role names and instructions, shows extra roles and starts one instance", limit, async t => {
  const { scenario } = startRoleConfigWorktree();
  const extra = { id: "role:qa", config: { name: "QA", instructions: "Verify release builds" } };
  scenario.storeRole(extra);
  const { view } = await mountWorkspace(t, scenario);
  await expandTeam(view);
  const sidebar = find(view, "aside.sidebar");
  const toggle = find(sidebar, ".bench-toggle", /^On call \(1\)$/);
  assert.equal(toggle.getAttribute("aria-expanded"), "false");
  assert.equal(sidebar.querySelector("input[placeholder='Filter roles...']"), null);
  await click(toggle);
  const search = find(sidebar, "input[placeholder='Filter roles...']");
  await type(search, "INCIDENT");
  assert.ok(find(sidebar, "button.tree-idle-chip", "Expert"));
  await type(search, "qa");
  assert.equal(all(sidebar, ".tree-idle-chip").length, 0);
  const other = find(sidebar, "button", "+ Show other roles (1)");
  await click(other);
  assert.ok(find(sidebar, ".tree-idle-chip", "QA"));
  await click(find(sidebar, "button", "Team roles only"));
  assert.equal(all(sidebar, ".tree-idle-chip", "QA").length, 0);
  await click(other);
  await click(find(sidebar, ".tree-idle-chip", "QA"));
  const tabs = find(view, '[role="tablist"][aria-label="Right sidebar tabs"]');
  await click(find(tabs, '[aria-label="Explorer"]'));
  await click(find(tabs, '[aria-label="Roles"]'));
  const standby = find(view, "[aria-label='QA standby']");
  await click(find(standby, "button", /^Role config$/));
  const drawer = find(standby, "[aria-label='Role configuration']");
  assert.match(drawer.textContent!, /Verify release builds/);
  assert.match(drawer.textContent!, /Inherited from Manager on spawn/);
  await type(search, "release");
  const start = find<HTMLButtonElement>(sidebar, "button[aria-label='Start QA']");
  const created = { ...pane("pane:qa", "QA-1", null), role: { roleId: extra.id, agent: "qa" } };
  scenario.control.handle("pane.create", () => created);
  const release = scenario.control.hold("pane.create");
  await click(start);
  assert.ok(start.disabled);
  await click(toggle);
  await click(toggle);
  const pendingStart = find<HTMLButtonElement>(sidebar, "button[aria-label='Start QA']");
  assert.ok(pendingStart.disabled, "Keep an in-flight Start disabled when the list reopens");
  await click(pendingStart);
  assert.deepEqual(scenario.requests("pane.create"), [{ worktreeId: "wt:demo", role: extra.id, name: "", machineId: null }]);
  await act(async () => { scenario.storePane(created); release(); });
  assert.ok(find(view, "[aria-label='Pane QA-1']"));
  assert.equal(all(sidebar, ".tree-idle-chip", "QA").length, 0);
  await click(toggle);
  assert.equal(toggle.getAttribute("aria-expanded"), "false");
});

test("An editable task with all Team roles running offers the remaining global roles", limit, async t => {
  const { scenario } = startRoleConfigWorktree();
  scenario.storePane({ ...pane("pane:e", "Expert-1", null), role: { roleId: "role:expert", agent: "expert" } });
  const { view } = await mountWorkspace(t, scenario);
  await expandTeam(view);
  const sidebar = find(view, "aside.sidebar");
  assert.equal(sidebar.querySelector(".bench-toggle"), null);
  await act(async () => scenario.storeRole({ id: "role:qa", config: { name: "QA", instructions: "" } }));
  await click(find(sidebar, ".bench-toggle", /^Add role$/));
  const bench = find(sidebar, ".bench-panel");
  assert.doesNotMatch(bench.textContent!, /No matching roles|Show other roles|Team roles only/,
    "When no Team roles are on call, show extraRoleIds directly in OnCallRoles and hide the Team filter toggle.");
  assert.ok(find(bench, ".tree-idle-chip", "QA"));
  assert.ok(find(bench, "button[aria-label='Start QA']"));
  const search = find(bench, "input[placeholder='Filter roles...']");
  await type(search, "unmatched");
  assert.equal(bench.querySelector("button[aria-label='Start QA']"), null);
  await type(search, "qa");
  await click(find(bench, "button[aria-label='Start QA']"));
  assert.deepEqual(scenario.requests("pane.create"), [{ worktreeId: "wt:demo", role: "role:qa", name: "", machineId: null }]);
});

test("Draft on-call names open standby without a Start action or extra roles", limit, async t => {
  const { scenario } = roleConfigScenario();
  scenario.storeRole({ id: "role:outside", config: { name: "Outside", instructions: "" } });
  const { view } = await mountWorkspace(t, scenario);
  await expandTeam(view);
  const sidebar = find(view, "aside.sidebar");
  await click(find(sidebar, ".bench-toggle"));
  assert.equal(all(sidebar, "button", /^(Start|\+ Show other roles)/).length, 0);
  await click(find(sidebar, ".tree-idle-chip", "Reviewer"));
  assert.ok(find(view, "[aria-label='Reviewer standby']"));
});

test("Active Roles stay on one row as instances grow, shrink and return to on call", limit, async t => {
  const { scenario, reviewer } = startRoleConfigWorktree();
  const first = scenario.panes.get("pane:r1")!;
  const instances = Array.from({ length: 6 }, (_, i) => ({
    ...first, id: `pane:r${i + 1}`, name: `Reviewer-${i + 1}`, state: { kind: "known", activity: { kind: "idle" } } as const,
  }));
  const close = (p: Pane) => scenario.storePane({ ...p, state: { kind: "closed" } });
  scenario.storePane(instances[0]);
  instances.slice(1).forEach(close);
  const { view } = await mountWorkspace(t, scenario);
  await expandTeam(view);
  const sidebar = find(view, "aside.sidebar");
  const row = () => find(sidebar, ".role-strip-row");
  const single = find(row(), "button", /^ReviewerIdle$/);
  assert.equal(single.querySelector(".aggregate-dot"), null);
  assert.equal(all(row(), ".inline-pills, .role-summary-pill, [aria-expanded]:not([aria-haspopup='menu'])").length, 0);
  assert.equal(find(row(), "button.tree-more[aria-haspopup='menu']").getAttribute("aria-expanded"), "false");
  await click(single);
  assert.ok(find(view, "[aria-label='Pane Reviewer-1']"));
  await click(find(row(), "button[aria-label='Add Reviewer pane']"));
  assert.deepEqual(scenario.requests("pane.create"), [{ worktreeId: first.worktreeId, role: reviewer.id, name: "", machineId: null }]);
  assert.deepEqual(all(row(), ".inline-pills button").map(chip => chip.textContent), ["1", "2"]);
  const summary = () => find(row(), "button.role-summary-pill");
  assert.equal(summary().textContent, "2");
  assert.equal(summary().getAttribute("aria-label"), "Open Reviewer terminals grid · 2 instances");
  assert.equal(summary().querySelectorAll("svg").length, 0);
  assert.equal(summary().getAttribute("data-activity"), null);

  await act(async () => {
    close(scenario.panes.get("pane:new1")!);
    instances.slice(1).forEach(p => scenario.storePane(p));
    scenario.control.emit({ kind: "paneStateChanged", paneId: instances[1].id, state: { kind: "known", activity: {
      kind: "blocked", reason: "question", message: "Confirm DDL", actions: [],
    } } });
  });
  const chips = all(row(), ".inline-pills button[aria-label][title]");
  assert.deepEqual(chips.map(chip => chip.textContent), ["1", "2", "3", "4"]);
  assert.equal(chips[1].title, "Reviewer-2 · Blocked: Confirm DDL");
  assert.equal(chips[1].getAttribute("aria-label"), "Reviewer-2 (Blocked: Confirm DDL)");
  const aggregate = find(row(), ".tree-role-row .tree-rail-slot .aggregate-dot");
  const groupButton = find(row(), ".tree-role-row", /^Reviewer$/);
  const overflow = find(row(), ".instance-pill", /^\+2$/);
  assert.equal(summary().textContent, "6");
  assert.equal(summary().title, "Open Reviewer terminals grid · 6 instances · 1 waiting for input");
  assert.equal(summary().getAttribute("aria-label"), summary().title);
  assert.equal(summary().getAttribute("data-activity"), "blocked");
  assert.ok(summary().querySelector('svg[width="12"][aria-hidden="true"]'));
  assert.equal(summary().getAttribute("aria-current"), null);
  assert.equal(groupButton.title, "Reviewer · Waiting for input", "Include the aggregate activity label in the Role tooltip");
  assert.equal(groupButton.getAttribute("aria-description"), "Waiting for input", "Announce the blocked aggregate on the Role button");
  assert.equal(overflow.getAttribute("data-activity"), null, "Only mark overflow when a hidden Pane is blocked");
  assert.equal(overflow.title, "Open all 6 instances");
  assert.ok(aggregate.matches(".dot-amber.pulse[data-activity='blocked']"));
  assert.equal(chips[1].getAttribute("data-activity"), "blocked");
  await click(chips[1]);
  assert.equal(chips[1].getAttribute("aria-current"), "true");
  assert.equal(summary().getAttribute("aria-current"), "true");
  assert.ok(find(view, "[aria-label='Pane Reviewer-2']"));
  for (const control of [summary(), groupButton, overflow, find(row(), "button[aria-label='Open Reviewer terminals grid']")]) {
    await click(control);
    assert.ok(find(view, "[aria-label='Reviewer Terminals Grid']"));
    assert.equal(summary().getAttribute("aria-current"), "true");
    await click(chips[0]);
  }
  await act(async () => {
    scenario.storePane({ ...instances[1], state: { kind: "known", activity: { kind: "working" } } });
    scenario.storePane({ ...instances[5], state: { kind: "known", activity: {
      kind: "blocked", reason: "permission", message: "Approve access", actions: [],
    } } });
  });
  assert.ok(aggregate.matches(".dot-amber.pulse[data-activity='blocked']"), "Include instances behind the overflow button");
  assert.equal(overflow.getAttribute("data-activity"), "blocked", "Mark the overflow segment when a hidden Pane needs input");
  assert.equal(overflow.title, "Open all 6 instances (1 waiting for input)", "Include the hidden blocked Pane count in the overflow tooltip");
  await act(async () => scenario.storePane({ ...instances[4], state: scenario.panes.get(instances[5].id)!.state }));
  assert.equal(overflow.title, "Open all 6 instances (2 waiting for input)", "Count each blocked Pane beyond the first four");
  assert.equal(summary().getAttribute("aria-label"), "Open Reviewer terminals grid · 6 instances · 2 waiting for input");
  await act(async () => scenario.storePane(instances[4]));
  await act(async () => close(instances[5]));
  const working = find(row(), ".tree-role-row", /^Reviewer$/);
  assert.ok(working.querySelector(".tree-rail-slot .aggregate-dot.dot-blue.pulse[data-activity='working']"), "Recompute Role activity when the blocked Pane closes");
  assert.equal(working.title, "Reviewer · Working", "Refresh the aggregate tooltip when activity changes");
  assert.equal(working.getAttribute("aria-description"), "Working", "Refresh the accessible description when the blocked Pane closes");
  assert.equal(find(row(), ".instance-pill", /^\+1$/).title, "Open all 5 instances", "Clear the blocked count when no hidden Pane needs input");
  assert.equal(summary().title, "Open Reviewer terminals grid · 5 instances");
  assert.equal(summary().querySelectorAll("svg").length, 0);
  assert.equal(summary().getAttribute("data-activity"), null);
  await act(async () => instances.slice(1).forEach(close));
  assert.equal(row().querySelectorAll(".role-summary-pill").length, 0);
  assert.ok(find(row(), "button", /^ReviewerIdle$/));
  await act(async () => close(first));
  assert.equal(all(sidebar, ".role-strip-row").length, 0);
  await click(find(sidebar, ".bench-toggle", /^On call \(2\)$/));
  assert.deepEqual(all(sidebar, ".tree-idle-chip").map(item => item.textContent), ["Reviewer", "Expert"]);
});

function rdPane(id: string, name: string): Pane {
  return {
    ...pane(id, name, null),
    role: { roleId: "role:rd", agent: name },
    state: { kind: "known", activity: { kind: "idle" } },
  };
}

test("RD pane selection and pill numbers survive alternating pane upserts", limit, async t => {
  const scenario = v2Scenario();
  sessionScenario(scenario.control).start();
  const rd = rdPane("pane:b", "rd");
  const rd2 = rdPane("pane:a", "rd2");
  scenario.storePane(rd);
  scenario.storePane(rd2);
  const { view } = await mountWorkspace(t, scenario);
  await expandTeam(view);
  await click(find(view, ".instance-pill[aria-label='rd2 (Idle)']"));
  function checkSelection() {
    const pills = all(view, ".inline-pills button");
    assert.deepEqual(pills.map(pill => [pill.textContent, pill.getAttribute("aria-label"), pill.getAttribute("aria-current")]), [
      ["1", "rd (Idle)", null], ["2", "rd2 (Idle)", "true"],
    ]);
    assert.ok(find(view, "[aria-label='Pane rd2']"));
  }
  checkSelection();
  for (const [i, target] of [rd, rd2, rd, rd2].entries()) {
    await act(async () => scenario.storePane({ ...target, currentCliSession: { cli: "codex", sessionId: String(i) } }));
    checkSelection();
  }
});

test("RD panes from an unordered snapshot have the same natural order in pills, grid and config", limit, async t => {
  const scenario = v2Scenario();
  sessionScenario(scenario.control).start();
  for (const instance of [rdPane("pane:a", "rd10"), rdPane("pane:b", "rd2"), rdPane("pane:c", "rd")]) {
    scenario.storePane(instance);
  }
  const { view } = await mountWorkspace(t, scenario);
  await expandTeam(view);
  const names = ["rd", "rd2", "rd10"];
  assert.deepEqual(all(view, ".inline-pills button").map(pill => pill.getAttribute("aria-label")), names.map(name => `${name} (Idle)`));
  await click(find(view, "button.tree-role-row", "RD frontend"));
  const grid = find(view, "[aria-label='RD frontend Terminals Grid']");
  assert.deepEqual(all(grid, ".mosaic-head strong").map(label => label.textContent), names);
  await click(find(grid, "button", /^Role config$/));
  assert.deepEqual(all(grid, "[aria-label='Active instances'] li strong").map(label => label.textContent), names);
});

test("Role config shows draft layers and reports a rule conflict when preview is requested", limit, async t => {
  const { scenario } = roleConfigScenario();
  scenario.control.handle("team.resolveRole", () => { throw new FakeRpcError("The edit would loosen a mandatory rule.", 1001, { rule: "Never publish from a Pane" }); });
  const { view } = await mountWorkspace(t, scenario);
  await expandTeam(view);
  await click(find(view, ".bench-toggle"));
  await click(find(view, "button.tree-idle-chip", "Reviewer"));
  const standby = find(view, "section[aria-label='Reviewer standby']");
  await click(find(standby, "button", /^Role config$/));
  const drawer = find(standby, "[aria-label='Role configuration']");
  assert.equal(drawer.textContent!.match(/Live template/g)?.length, 3);
  assert.deepEqual(scenario.requests("team.resolveRole"), []);
  await click(find(drawer, "button", "Composed preview"));
  await until(view, () => /1001/.test(drawer.textContent!));
  await act(async () => {
    scenario.control.transcribe("session:demo", { kind: "manager", text: "Checking other work.", options: [] });
  });
  assert.deepEqual(scenario.requests("team.resolveRole"), [{
    projectId: "project:troupe", teamId: "team:review", roleId: "role:reviewer",
  }]);
  for (const layer of ["## Review changes", "Check error paths", "Require tests"]) {
    assert.ok(drawer.textContent!.includes(layer));
  }
});

function startRoleConfigWorktree() {
  const fixture = roleConfigScenario();
  const { scenario, session, reviewer, team, fast, deep } = fixture;
  session.start();
  session.updateWorktree({
    frozenTeam: { team, roles: [reviewer], cliProfiles: [fast, deep] },
    addedRoles: [{
      role: { id: "role:expert", config: { name: "Expert", instructions: "Investigate incidents" } },
      member: { roleId: "role:expert", count: 1, cliOrder: [deep.id], overrides: "Trace results", skills: [] },
      cliProfiles: [deep],
    }],
  });
  for (let i = 1; i <= 4; i++) {
    const machineId = i === 1 ? "machine:primary" : "machine:remote";
    scenario.storePane({
      ...pane(`pane:r${i}`, `Reviewer-${i}`, null),
      role: { roleId: reviewer.id, agent: `review-agent-${i}` },
      terminal: { machineId, hcTerminalId: `terminal:r${i}` },
      machineId, currentProfileId: i === 1 ? fast.id : deep.id, automaticModel: i === 1,
    });
  }
  return fixture;
}

test("an open Role grid keeps its terminal pool when snapshot Panes are reordered", limit, async t => {
  const { scenario } = startRoleConfigWorktree();
  const { terminals } = createTerminals();
  const show = t.mock.method(terminals.pool, "show");
  const { client, view } = await mountWorkspace(t, scenario, createDesktop(), terminals);
  await expandTeam(view);
  await click(find(view, "button.tree-role-row", "Reviewer"));
  assert.equal(show.mock.callCount(), 1);
  const { snapshot } = client.store.getState();
  await act(async () => client.store.setState({ snapshot: { ...snapshot, panes: [...snapshot.panes].reverse() } }));
  assert.equal(show.mock.callCount(), 1);
  const changed = snapshot.panes[0];
  await act(async () => scenario.storePane({ ...changed, terminal: { machineId: changed.machineId, hcTerminalId: "replacement" } }));
  assert.equal(show.mock.callCount(), 2);
});

test("Role config on an instance keeps its terminal mounted, restores focus and can add a sibling pane", limit, async t => {
  const { scenario, reviewer } = startRoleConfigWorktree();
  const terms = createTerminals();
  const { view } = await mountWorkspace(t, scenario, createDesktop(), terms.terminals);
  await expandTeam(view);
  await click(find(view, "button.tree-role-row", "Reviewer"));
  await click(find(view, ".mosaic-tile:first-child button", "Focus"));
  const split = find(view, "[aria-label='Pane Reviewer-1']");
  const toggle = find(split, "button", /^Role config$/);
  const screen = find(split, "[data-pane-input='pane:r1']");
  const before = [terms.mounted.length, terms.attached.length];
  const input = document.createElement("textarea");
  input.className = "xterm";
  screen.appendChild(input);
  const escape = () => new page.KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true });
  input.focus();
  const terminalEscape = escape();
  await act(async () => { input.dispatchEvent(terminalEscape as never); });
  assert.equal(terminalEscape.defaultPrevented, false);
  await click(toggle);
  const drawer = find(split, "[aria-label='Role configuration']");
  assert.deepEqual(all(drawer, ".role-config-layer").map(layer => [
    find(layer, "strong").textContent, find(layer, ".badge").textContent,
  ]), [
    ["1 · Global role", "Frozen"],
    ["2 · Project rules", "Live · read on pane launch"],
    ["3 · Project role rules", "Frozen"],
  ]);
  assert.ok(screen.closest("[inert]"));
  const close = find(drawer, "button[aria-label='Close role config']");
  assert.equal(document.activeElement, close);
  const drawerEscape = escape();
  await act(async () => { close.dispatchEvent(drawerEscape as never); });
  assert.equal(drawerEscape.defaultPrevented, true);
  assert.equal(document.activeElement, toggle);
  assert.equal(toggle.getAttribute("aria-expanded"), "false");
  assert.equal(screen.closest("[inert]"), null);
  assert.ok(split.contains(screen));
  assert.deepEqual([terms.mounted.length, terms.attached.length], before);

  await click(find(split, "button", /^\+ Add$/));
  assert.deepEqual(scenario.requests("pane.create"), [{ worktreeId: "wt:demo", role: reviewer.id, name: "", machineId: null }]);
});

test("Selecting an instance inspector tab closes Role config and exposes the selected tab", limit, async t => {
  const { scenario } = startRoleConfigWorktree();
  const { view } = await mountWorkspace(t, scenario);
  await expandTeam(view);
  await click(find(view, "button[title^='Reviewer-1 ·']"));
  const split = find(view, "[aria-label='Pane Reviewer-1']");
  const config = find(split, "button", /^Role config$/);
  const surface = find(split, ".role-panel-surface");
  for (const [label, content] of [
    ["Terminal", "Current / Live"],
    ["Handoff", "Reviewer-1 Handoff & Reports"],
    ["Model", "Active model for Reviewer-1"],
  ]) {
    await click(config);
    assert.ok(split.querySelector("[aria-label='Role configuration']"));
    assert.ok(surface.hasAttribute("inert"));
    const tab = find(split, "[role='tab']", label);
    await click(tab);
    const fix = `Close the instance Role config drawer when selecting ${label} so its tab content is visible and interactive.`;
    assert.ok(!split.querySelector("[aria-label='Role configuration']"), fix);
    assert.equal(config.getAttribute("aria-expanded"), "false", fix);
    assert.equal(surface.hasAttribute("inert"), false, fix);
    assert.equal(tab.getAttribute("aria-selected"), "true", fix);
    assert.ok(surface.textContent?.includes(content), `Render "${content}" when selecting the ${label} tab.`);
  }
});

test("Role config remains readable while a task is abandoning and is hidden for shell panes", limit, async t => {
  const { scenario, session } = startRoleConfigWorktree();
  const { view } = await mountWorkspace(t, scenario);
  await expandTeam(view);
  await click(find(view, "button.tree-role-row", "Reviewer"));
  await click(find(view, ".mosaic-tile:first-child button", "Focus"));
  const split = find(view, "[aria-label='Pane Reviewer-1']");
  await act(async () => { session.update({ phase: "abandoning" }); });
  assert.equal(all(split, "button", /^\+ Add$/).length, 0);
  assert.ok(find(split, "button", /^Role config$/));
  await act(async () => { scenario.storePane({ ...scenario.panes.get("pane:r1")!, role: null }); });
  assert.equal(all(split, "button", /^Role config$/).length, 0);
});

test("Role config keeps four terminals mounted, lists each current model and gives Escape to xterm", limit, async t => {
  const { scenario } = startRoleConfigWorktree();
  const terms = createTerminals();
  const { view } = await mountWorkspace(t, scenario, createDesktop(), terms.terminals);
  await expandTeam(view);
  await click(find(view, "button.tree-role-row", "Reviewer"));
  const grid = find(view, "[aria-label='Reviewer Terminals Grid']");
  const toggle = find(grid, "button", /^Role config$/);
  const screens = all(grid, "[data-pane-input]");
  assert.equal(screens.length, 4);
  for (let i = 1; i <= 4; i++) {
    assert.ok(terms.mounted.includes(`terminal:r${i}`));
    assert.ok(terms.attached.some(target => target.hcTerminalId === `terminal:r${i}`));
  }
  const mounted = terms.mounted.length;
  const attached = terms.attached.length;
  await click(toggle);
  const drawer = find(grid, "[aria-label='Role configuration']");
  assert.equal(toggle.getAttribute("aria-expanded"), "true");
  assert.match(drawer.textContent!, /Deleted \(profile:missing\)/);
  assert.match(drawer.textContent!, /audit/);
  assert.equal(drawer.textContent!.match(/Frozen/g)?.length, 2);
  assert.match(drawer.textContent!, /Live · read on pane launch/);
  for (const [name, agent, machine, model, mode] of [
    ["Reviewer-1", "review-agent-1", "worker", "fast-model", "Auto"],
    ["Reviewer-2", "review-agent-2", "studio", "deep-model", "Manual"],
  ]) {
    const row = find(drawer, "li", name);
    for (const field of [agent, machine, model, mode]) assert.ok(row.textContent!.includes(field), field);
  }
  const input = page.document.createElement("textarea") as unknown as HTMLElement;
  input.className = "xterm";
  find(view, ".stage-pane:not(.right-split)").appendChild(input);
  input.focus();
  const escape = () => new page.KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true });
  const terminalEscape = escape();
  await act(async () => { input.dispatchEvent(terminalEscape as never); });
  assert.equal(terminalEscape.defaultPrevented, false);
  assert.equal(toggle.getAttribute("aria-expanded"), "true");
  await click(find(view, "aside.sidebar button[aria-label='New project']"));
  const projectDialog = find(view, "[role='dialog'][aria-label='Create Project & Team']");
  await act(async () => { projectDialog.dispatchEvent(escape() as never); });
  assert.equal(view.contains(projectDialog), false);
  assert.equal(toggle.getAttribute("aria-expanded"), "true");
  const drawerEscape = escape();
  const preview = find(drawer, "button", "Composed preview");
  preview.focus();
  await act(async () => { preview.dispatchEvent(drawerEscape as never); });
  assert.equal(drawerEscape.defaultPrevented, true);
  assert.equal(toggle.getAttribute("aria-expanded"), "false");
  await click(toggle);
  await click(find(grid, "button[aria-label='Close role config']"));
  assert.equal(toggle.getAttribute("aria-expanded"), "false");
  await click(toggle);
  await click(toggle);
  assert.equal(grid.querySelector("[aria-label='Role configuration']"), null);
  for (const screen of screens) assert.ok(grid.contains(screen));
  assert.deepEqual([terms.mounted.length, terms.attached.length], [mounted, attached]);
});

test("Role config follows template changes and switches from a live grid to a frozen added standby Role", limit, async t => {
  const { scenario, reviewer, project } = startRoleConfigWorktree();
  const { view } = await mountWorkspace(t, scenario);
  await expandTeam(view);
  await click(find(view, ".tree-role-row", "Reviewer"));
  await click(find(view, "button", /^Role config$/));
  const drawer = find(view, "[aria-label='Role configuration']");
  await act(async () => {
    scenario.storeRole({ ...reviewer, config: { ...reviewer.config, instructions: "New instructions" } });
    scenario.storeProject({ ...project, config: { ...project.config, rules: "Latest project rules" } });
  });
  assert.match(drawer.textContent!, /Global role updated since task start/);
  await click(find(drawer, "button", "Composed preview"));
  assert.equal(find(drawer, "pre").textContent, "## Review changes\n\nLatest project rules\n\nCheck error paths");
  await click(find(view, ".session-view-switch button[value=board]"));
  await click(find(view, ".pcb-hit", "Expert"));
  const standby = find(view, "[aria-label='Expert standby']");
  assert.ok(!standby.querySelector("[aria-label='Role configuration']"), "A different role opens its standby view");
  await click(find(standby, "button", /^Role config$/));
  const addedDrawer = find(standby, "[aria-label='Role configuration']");
  await click(find(view, ".pcb-hit", "Expert"));
  assert.ok(standby.contains(addedDrawer), "Reopening the same standby role keeps its configuration open");
  assert.match(addedDrawer.textContent!, /Investigate incidents/);
  assert.match(addedDrawer.textContent!, /Trace results/);
  assert.match(addedDrawer.textContent!, /Original global role was deleted/);
  assert.equal(all(addedDrawer, "button", /Edit role/).length, 0);
  await click(find(addedDrawer, "button", "Composed preview"));
  assert.equal(find(addedDrawer, "pre").textContent, "Investigate incidents\n\nLatest project rules\n\nTrace results");
  assert.deepEqual(scenario.requests("team.resolveRole"), []);
});

test("Role config copies the resolved draft prompt and opens its role editor once", limit, async t => {
  const { scenario, team } = roleConfigScenario();
  const expert = { id: "role:expert", config: { name: "Expert", instructions: "Research incidents" } };
  scenario.storeRole(expert);
  scenario.storeTeam({ ...team, config: { ...team.config, roles: [...team.config.roles, { ...team.config.roles[0], roleId: expert.id }] } });
  const resolved = "Resolved by the control plane";
  scenario.control.handle("team.resolveRole", () => resolved);
  t.mock.getter(globalThis, "navigator", () => page.navigator as unknown as Navigator);
  const copy = t.mock.method(page.navigator.clipboard, "writeText", async () => {});
  const { view } = await mountWorkspace(t, scenario);
  await expandTeam(view);
  await click(find(view, ".bench-toggle"));
  await click(find(view, ".tree-idle-chip", "Reviewer"));
  await click(find(view, "button", /^Role config$/));
  const drawer = find(view, "[aria-label='Role configuration']");
  await click(find(drawer, "button", "Copy prompt"));
  await until(view, () => copy.mock.callCount() === 1);
  assert.match(drawer.textContent!, /Resolved by the control plane/);
  assert.deepEqual(copy.mock.calls[0].arguments, [resolved]);
  copy.mock.mockImplementation(async () => { throw new Error("Permission denied"); });
  await click(find(drawer, "button", "Copy prompt"));
  await until(view, () => !!view.querySelector('.toast-item[role="alert"] textarea'));
  assert.equal(find<HTMLTextAreaElement>(view, '.toast-item[role="alert"] textarea').value, resolved);
  assert.match(drawer.textContent!, /Changes apply to new tasks/);
  await click(find(drawer, "button", "Edit role in Settings"));
  const rolesPage = find(view, "[aria-label='Settings: Roles']");
  const name = find<HTMLInputElement>(rolesPage, "#tpl-role-name");
  assert.equal(name.value, "Reviewer");
  assert.equal(document.activeElement === name, true);
  await click(find(rolesPage, "button", /^Close$/));
  await click(find(view, ".settings-nav-item", "Machines & Models"));
  await click(find(view, ".settings-nav-item", "Roles"));
  assert.equal(view.querySelector("#tpl-role-name") === null, true, "Returning to Roles in Settings must preserve dismissal of initialRoleId");
  await click(find(view, "button", "Back to app"));
  await click(find(view, ".tree-idle-chip", "Expert"));
  await click(find(view, "button", /^Role config$/));
  await click(find(view, "button", "Edit role in Settings"));
  const nextName = find<HTMLInputElement>(view, "#tpl-role-name");
  assert.equal(nextName.value, expert.config.name);
  assert.equal(document.activeElement === nextName, true, "Focus the next Role requested from its configuration");
  await click(find(view, "button", /^Close$/));
  await click(find(view, "button", "Back to app"));
  await click(find(view, "button.settings-trigger", "Settings"));
  await click(find(view, ".settings-nav-item", "Roles"));
  assert.equal(view.querySelector("#tpl-role-name") === null, true);
});

async function treeMenu(row: HTMLElement) {
  const event = new page.MouseEvent("contextmenu", { bubbles: true, cancelable: true, button: 2, clientX: 16, clientY: 32 });
  await act(async () => { row.dispatchEvent(event as never); });
  assert.ok(event.defaultPrevented, "The tree row handles its context menu");
  const menu = find(document.body, "[role='menu']");
  assert.equal(row.closest("aside")!.contains(menu), false);
  return menu;
}

async function chooseTreeAction(row: HTMLElement, label: string) {
  await click(find(await treeMenu(row), "[role='menuitem']", label));
}

async function menuKey(target: Element, key: string, shiftKey = false) {
  const event = new page.KeyboardEvent("keydown", { key, shiftKey, bubbles: true, cancelable: true });
  await act(async () => { target.dispatchEvent(event as never); });
  return event;
}

async function checkBlurError(field: HTMLElement, next: HTMLElement, message: RegExp) {
  assert.equal(field.hasAttribute("aria-invalid"), false);
  await act(async () => { field.focus(); next.focus(); });
  assert.ok(document.activeElement === next);
  assert.equal(field.getAttribute("aria-invalid"), "true");
  const description = document.getElementById(field.getAttribute("aria-describedby")!);
  assert.ok(description && description.classList.contains("field-error"));
  assert.match(description.textContent!, message);
}

async function repeatModalSubmit(dialog: HTMLElement) {
  const form = dialog.querySelector("form") ?? dialog.closest("form");
  assert.ok(form);
  await act(async () => {
    for (let i = 0; i < 2; i++) form.dispatchEvent(new page.Event("submit", { bubbles: true, cancelable: true }) as never);
  });
  assert.ok(find<HTMLButtonElement>(dialog, "button[type='submit']").disabled);
  assert.ok(find(dialog, "[name='name']").closest(":disabled, fieldset[disabled]"));
  assert.ok((await menuKey(dialog, "Escape")).defaultPrevented);
  assert.ok(dialog.isConnected);
}

test("Edit project settings offers one control machine in both selectors before and after registration", limit, async t => {
  const { scenario, project } = roleConfigScenario();
  const controlId = "machine:core-1";
  const registered = { ...sshWorker, id: "machine:registered", hcMachineId: "core-1", address: { kind: "control" as const },
    config: { name: "devbox", canSleep: false } };
  scenario.control.controlMachineId = controlId;
  scenario.storeProject({ ...project, config: { ...project.config, repositories: [{ machineId: project.config.primaryMachineId, path: "/work" }] } });
  const { view } = await mountWorkspace(t, scenario);
  await chooseTreeAction(find(view, ".tree-project-row"), "Edit project settings...");
  const dialog = find(view, "[role='dialog']");
  function expectOption(label: string, id: string) {
    for (const field of ["primaryMachineId", "machineId"]) {
      const options = all<HTMLOptionElement>(dialog, `select[name='${field}'] option`).filter(option => option.textContent === label);
      assert.deepEqual(options.map(option => option.value), [id], `${field} must offer ${label} once with value ${id}; got ${options.map(option => option.value)}`);
    }
  }
  expectOption("Control plane", controlId);
  await act(async () => scenario.storeMachine(registered));
  expectOption("devbox", registered.id);
  const mixedConfig = { ...project.config, primaryMachineId: registered.id, repositories: [
    { machineId: registered.id, path: "/current" }, { machineId: controlId, path: "/previous" },
  ] };
  await act(async () => scenario.storeProject({ ...project, config: mixedConfig }));
  const primary = find<HTMLSelectElement>(dialog, "select[name='primaryMachineId']");
  assert.deepEqual([...primary.options].filter(option => option.textContent?.startsWith("devbox"))
    .map(option => [option.value, option.textContent]), [[registered.id, "devbox"], [controlId, `devbox (${controlId})`]]);
  const legacyConfig = { ...project.config, primaryMachineId: controlId, repositories: [{ machineId: controlId, path: "/work" }] };
  await act(async () => scenario.storeProject({ ...project, config: legacyConfig }));
  expectOption("devbox", controlId);
  scenario.control.handle("project.update", ({ config }) => ({ ...project, config }));
  await type(find(dialog, "[name='name']"), "Renamed project");
  await click(find(dialog, "button", "Save changes"));
  assert.deepEqual(scenario.requests("project.update"), [{ id: project.id, config: { ...legacyConfig, name: "Renamed project" } }]);
  assert.deepEqual(scenario.requests("team.update"), []);
  assert.deepEqual(scenario.requests("team.create"), []);
  assert.deepEqual(scenario.requests("manager.update"), []);
});

test("Edit project settings saves repository changes and keeps the draft after a rule conflict", limit, async t => {
  const { scenario, project } = roleConfigScenario();
  scenario.control.handle("project.listBranches", () => ({
    hasOrigin: true, syncedAt: Date.now(), defaultBaseRef: "integration",
    branches: ["integration", "release"].map(name => ({ name, location: "both" as const, headSha: "abc1234", committedAt: 1 })),
  }));
  const local = "machine:desk";
  scenario.storeMachine({ ...sshWorker, id: local, address: { kind: "desktop", clientId: "desk" } });
  const config = {
    ...project.config, repository: "orchard", rules: "Keep the release branch protected", integrationBranch: "integration",
    hostingUrl: "https://example.org/orchard", trackerUrl: "https://example.org/tasks", worktreeRoot: "/trees",
    prepareCommand: "make prepare\nmake verify", cleanupCommand: "make clean\nmake tidy",
    repositories: [{ machineId: "machine:primary", path: "/primary" }, { machineId: "machine:remote", path: "/remote" }],
  };
  scenario.storeProject({ ...project, config });
  scenario.control.handle("project.update", input => {
    if (input.config.rules === "Allow releases") {
      throw new FakeRpcError("The edit would loosen a mandatory rule.", 1001, { rule: "release approval" });
    }
    const updated = { ...project, config: input.config };
    scenario.storeProject(updated);
    return updated;
  });
  const { view } = await mountWorkspace(t, scenario, createDesktop({ path: "/picked folder", isGit: true }));
  const row = find(view, ".tree-project-row");
  await chooseTreeAction(row, "Edit project settings...");
  const dialog = find(view, "[role='dialog'][aria-label='Edit project settings']");
  const field = (key: string) => find<HTMLInputElement>(dialog, `[name='${key}']`);
  assert.equal(trackerInput(dialog).value, config.trackerUrl);
  assert.equal(field("name").value, config.name);
  await type(field("name"), "   ");
  await click(find(dialog, "button", "Save changes"));
  assert.deepEqual(scenario.requests("project.update"), []);
  assert.ok(dialog.isConnected);
  const edits = {
    name: "Orchard project", rules: "Allow releases", primaryMachineId: local, integrationBranch: "release",
    hostingUrl: "https://example.org/release", trackerUrl: "https://example.org/issues", worktreeRoot: "/worktrees",
    prepareCommand: "make bootstrap\nmake setup", cleanupCommand: "make cleanup\nmake prune",
  };
  for (const key of Object.keys(edits) as (keyof typeof edits)[]) {
    if (key === "integrationBranch") {
      const trigger = find(dialog, "#edit-project-integrationBranch");
      assert.equal(trigger.textContent, config[key]);
      await click(trigger);
      await click(find(dialog, ".branch-choice", edits[key]));
      continue;
    }
    if (key !== "name") assert.equal(field(key).value, config[key]);
    await type(field(key), edits[key]);
  }
  assert.deepEqual(all<HTMLInputElement>(dialog, "[name='path']").map(input => input.value), ["/primary", "/remote"]);
  assert.equal(all(dialog, "button", /browse/i).length, 0);
  await click(all(dialog, "button", /remove/i)[0]);
  await type(field("path"), "/updated remote");
  await click(find(dialog, "button", /add repository/i));
  await type(all(dialog, "[name='machineId']")[1], local);
  await click(find(dialog, "button", /browse/i));
  const repositories = [{ machineId: "machine:remote", path: "/updated remote" }, { machineId: local, path: "/picked folder" }];
  const release = scenario.control.hold("project.update");
  await repeatModalSubmit(dialog);
  assert.deepEqual(scenario.requests("project.update"), [{ id: project.id, config: { ...config, ...edits, repositories } }]);
  await act(async () => release());
  const message = find(dialog, "[role='alert']").textContent!;
  assert.match(message, /1001/);
  assert.match(message, /release approval/);
  for (const [key, value] of Object.entries(edits)) {
    assert.equal(key === "integrationBranch" ? find(dialog, "#edit-project-integrationBranch").textContent : field(key).value, value);
  }
  assert.deepEqual(all<HTMLInputElement>(dialog, "[name='path']").map(input => input.value), repositories.map(repo => repo.path));
  const rules = "Keep the release branch protected\nRequire approval";
  await act(async () => scenario.storeProject({ ...project, config: { ...config, repository: "orchard-renamed" } }));
  await type(field("rules"), rules);
  await click(find(dialog, "button", "Save changes"));
  await until(view, () => !dialog.isConnected);
  assert.deepEqual(scenario.requests("project.update")[1], { id: project.id, config: { ...config, ...edits, rules, repositories, repository: "orchard-renamed" } });
  assert.match(row.textContent!, /Orchard project/);
});

test("Project settings can override, reuse or clear commands for an execution machine", limit, async t => {
  const { scenario, project } = roleConfigScenario();
  const id = "machine:remote";
  let config: Project["config"] = { ...project.config, prepareCommand: "make prepare", cleanupCommand: "make clean" };
  scenario.storeProject({ ...project, config });
  scenario.control.handle("project.update", input => {
    config = input.config;
    scenario.storeProject({ ...project, config });
    return { ...project, config };
  });
  const { view } = await mountWorkspace(t, scenario);
  async function edit(mode: string) {
    await chooseTreeAction(find(view, ".tree-project-row"), "Edit project settings...");
    const dialog = find(view, "[aria-label='Edit project settings']");
    const field = find<HTMLSelectElement>(dialog, "[aria-label='Commands on studio']");
    assert.equal(field.value, config.machineCommands?.[id]?.kind ?? "skip");
    await type(field, mode);
    if (mode === "override") {
      await type(find(dialog, "[aria-label='Prepare command on studio']"), "./prepare-mac");
      await type(find(dialog, "[aria-label='Cleanup command on studio']"), "./clean-mac");
    }
    await click(find(dialog, "button", "Save changes"));
    await until(view, () => !dialog.isConnected);
  }
  await edit("override");
  assert.deepEqual(config.machineCommands, { [id]: { kind: "override", prepareCommand: "./prepare-mac", cleanupCommand: "./clean-mac" } });
  await edit("reusePrimary");
  assert.deepEqual(config.machineCommands, { [id]: { kind: "reusePrimary" } });
  await edit("skip");
  assert.deepEqual(config.machineCommands, {});
  assert.equal(config.prepareCommand, "make prepare");
  assert.equal(config.cleanupCommand, "make clean");
});

test("Project settings can configure an unregistered control plane and clear a removed machine's commands", limit, async t => {
  const { scenario, project } = roleConfigScenario();
  const controlId = "machine:controller";
  const removed = "machine:retired";
  scenario.control.controlMachineId = controlId;
  const config: Project["config"] = { ...project.config, machineCommands: { [removed]: { kind: "override", prepareCommand: "prepare-old" } } };
  scenario.storeProject({ ...project, config });
  scenario.control.handle("project.update", input => ({ ...project, config: input.config }));
  const { view } = await mountWorkspace(t, scenario);
  await chooseTreeAction(find(view, ".tree-project-row"), "Edit project settings...");
  const dialog = find(view, "[aria-label='Edit project settings']");
  const retired = find<HTMLSelectElement>(dialog, "[aria-label='Commands on Unregistered machine machine:retired']");
  assert.equal(retired.value, "override");
  await type(retired, "skip");
  await type(find(dialog, "[aria-label='Commands on Control plane']"), "reusePrimary");
  await click(find(dialog, "button", "Save changes"));
  assert.deepEqual(scenario.requests("project.update"), [{ id: project.id, config: {
    ...config, machineCommands: { [controlId]: { kind: "reusePrimary" } },
  } }]);
});

test("Promoting a machine removes its secondary command policy and preserves the other machines", limit, async t => {
  const { scenario, project } = roleConfigScenario();
  const config: Project["config"] = { ...project.config, machineCommands: {
    "machine:remote": { kind: "override", prepareCommand: "./prepare-mac" }, "machine:other": { kind: "reusePrimary" },
  } };
  scenario.storeProject({ ...project, config });
  scenario.control.handle("project.update", input => ({ ...project, config: input.config }));
  const { view } = await mountWorkspace(t, scenario);
  await chooseTreeAction(find(view, ".tree-project-row"), "Edit project settings...");
  const dialog = find(view, "[aria-label='Edit project settings']");
  await type(find(dialog, "[name='primaryMachineId']"), "machine:remote");
  await click(find(dialog, "button", "Save changes"));
  assert.deepEqual(scenario.requests("project.update"), [{ id: project.id, config: {
    ...config, primaryMachineId: "machine:remote", machineCommands: { "machine:other": { kind: "reusePrimary" } },
  } }]);
});

test("Edit project settings keeps repositories added while choosing a local folder", limit, async t => {
  const { scenario, project } = roleConfigScenario();
  const local = { machineId: "machine:desk", path: "/previous" };
  const remote = { machineId: "machine:remote", path: "/remote" };
  scenario.storeMachine({ ...sshWorker, id: local.machineId, address: { kind: "desktop", clientId: "desk" } });
  scenario.storeProject({ ...project, config: { ...project.config, repositories: [local] } });
  scenario.control.handle("project.update", ({ config }) => ({ ...project, config }));
  const desktop = createDesktop();
  let finishPick!: (folder: { path: string; isGit: boolean }) => void;
  desktop.files.pickFolder = () => new Promise(resolve => { finishPick = resolve; });
  const { view } = await mountWorkspace(t, scenario, desktop);
  await chooseTreeAction(find(view, ".tree-project-row"), "Edit project settings...");
  const dialog = find(view, "[role='dialog'][aria-label='Edit project settings']");
  await click(find(dialog, "button", "Browse..."));
  await act(async () => scenario.storeProject({ ...project, config: { ...project.config, repositories: [local, remote] } }));
  await act(async () => finishPick({ path: "/picked", isGit: true }));
  await click(find(dialog, "button", "Save changes"));
  assert.deepEqual(scenario.requests("project.update"), [{ id: project.id, config: {
    ...project.config, repositories: [{ machineId: local.machineId, path: "/picked" }, remote],
  } }]);
});

function projectSettingsScenario() {
  const { scenario, session, project, team, fast, deep } = roleConfigScenario();
  const spare: CliProfile = { ...fast, id: "profile:spare", config: { ...fast.config, model: "spare-model" } };
  scenario.storeProfile(spare);
  const qa: Role = { id: "role:qa", config: { name: "QA", instructions: "Test changes" } };
  scenario.storeRole(qa);
  const member = { ...team.config.roles[0], cliOrder: [fast.id, spare.id, deep.id] as [string, string, string] };
  const projectTeam = { ...team, config: { ...team.config, roles: [member] } };
  scenario.storeTeam(projectTeam);
  const manager: Manager = { id: session.managerId, projectId: project.id, config: {
    name: "Review manager", scope: "Review", handbook: "Ask for tests", defaultTeamId: team.id, cliOrder: [fast.id],
  } };
  scenario.storeManager(manager);
  scenario.publish({ resource: "skillPack", value: { id: "pack:review", config: { name: "Review skills",
    source: { kind: "directory", path: "/skills" }, enabledSkills: ["audit", "report"] },
    skills: ["audit", "report"].map(name => ({ name, description: "", path: name, enabled: true, manualOnly: false, fileCount: 1, totalBytes: 64, scriptPaths: [], executablePaths: [], externalRefs: [] })), installations: [], teamIds: [team.id] } });
  return { scenario, project, team: projectTeam, manager, member, fast, deep, spare };
}

async function openProjectSettings(t: TestContext, scenario: ReturnType<typeof v2Scenario>, name?: string) {
  const { client, view } = await mountWorkspace(t, scenario);
  if (name) await click(find(view, `button[aria-label='Focus project: ${name}']`));
  await chooseTreeAction(find(view, ".tree-project-row", name), "Edit project settings...");
  const dialog = find(view, "[role='dialog'][aria-label='Edit project settings']");
  const tab = (label: string) => click(find(dialog, "[role='tab']", label));
  const save = () => click(find(dialog, "button", "Save changes"));
  const teamName = () => find<HTMLInputElement>(dialog, "[name='teamName']");
  const startup = (role: string) => startupButton(dialog, role);
  assert.equal(find(dialog, "[role='tab'][aria-selected='true']").textContent, "General");
  return { client, view, dialog, tab, save, teamName, startup };
}

test("Edit project settings edits the Manager's project Team and preserves Role fallbacks, overrides and skills", limit, async t => {
  const { scenario, team, member, fast, spare, deep } = projectSettingsScenario();
  const other = { ...team, id: "team:launch", config: { ...team.config, name: "Other project Team" } };
  scenario.storeTeam(other);
  const primary = { ...fast, id: "profile:new", config: { ...fast.config, model: "new-model" } };
  scenario.storeProfile(primary);
  const { dialog, tab, save, teamName, startup } = await openProjectSettings(t, scenario);
  await tab("Team & roles");
  assert.equal(teamName().value, team.config.name);
  assert.match(dialog.textContent!, /Applies to new tasks\. Running Worktrees keep their frozen team\./);
  const details = find<HTMLDetailsElement>(dialog, "details", "Project role rules & skills");
  assert.equal(details.open, false);
  assert.equal(startup("Reviewer").textContent, "Pre-start ×2");
  assert.ok(details.previousElementSibling?.matches(".member-grid-row"));
  assert.ok(details.closest(".settings-group")?.querySelector(".role-strip"));
  await type(teamName(), "Review and QA");
  await pickStartup(startup("Reviewer"), 0);
  await pickStartup(startup("Reviewer"), 5);
  await click(find(dialog, "button[aria-label='QA']"));
  assert.equal(startup("QA").textContent, "On-demand");
  assert.equal(find(find(dialog, ".member-grid-row", "Reviewer"), ".member-role-access").textContent, "Read-only");
  assert.equal(find(find(dialog, ".member-grid-row", "QA"), ".member-role-access").textContent, "Code");
  await pickStartup(startup("QA"), 3);
  const reset = find<HTMLButtonElement>(dialog, "button", "Set all to on-demand");
  await click(reset);
  assert.ok(reset.disabled);
  assert.equal(startup("Reviewer").textContent, "On-demand");
  assert.equal(startup("QA").textContent, "On-demand");
  await click(find(dialog, "button[aria-label='QA']"));
  assert.equal(dialog.querySelector("[aria-label='QA startup']"), null);
  await click(find(dialog, "button[aria-label='Reviewer model']"));
  await click(find(document.body, "[role='option']", "new-model"));
  await click(find(details, "summary"));
  const overrides = find<HTMLTextAreaElement>(details, "[aria-label='Reviewer project role rules']");
  assert.equal(overrides.value, member.overrides);
  await type(overrides, "Check retries too");
  assert.ok(find<HTMLInputElement>(find(details, "label", "audit"), "input").checked);
  await click(find(find(details, "label", "report"), "input"));
  await tab("General");
  await tab("Team & roles");
  assert.equal(teamName().value, "Review and QA");
  assert.equal(startup("Reviewer").textContent, "On-demand");
  assert.match(find(dialog, "button[aria-label='Reviewer model']").textContent!, /new-model/);
  await click(find(dialog, "button[aria-label='QA']"));
  await save();
  assert.ok(!dialog.isConnected);
  const [saved] = scenario.requests("team.update") as { id: string; config: Team["config"] }[];
  assert.equal(scenario.requests("team.update").length, 1);
  assert.equal(saved.id, team.id);
  assert.deepEqual(scenario.teams.get(other.id), other);
  assert.deepEqual(saved.config, { name: "Review and QA", roles: [{ ...member, count: 0, cliOrder: [primary.id, spare.id, deep.id],
    overrides: "Check retries too", skills: [...member.skills, { packId: "pack:review", skill: "report" }] },
  { roleId: "role:qa", count: 0, cliOrder: [fast.id], overrides: "", skills: [] }] });
  for (const method of ["project.update", "team.create", "manager.update"]) assert.deepEqual(scenario.requests(method), []);
});

test("Edit project settings keeps an existing startup count above five until explicitly changed", limit, async t => {
  const { scenario, team, member } = projectSettingsScenario();
  scenario.storeTeam({ ...team, config: { ...team.config, roles: [{ ...member, count: 8 }] } });
  const { dialog, tab, startup } = await openProjectSettings(t, scenario);
  await tab("Team & roles");
  const trigger = startup("Reviewer");
  await click(trigger);
  const selected = find(dialog, "[role='option'][aria-selected=true]");
  assert.equal(selected.getAttribute("aria-label"), "Pre-start ×8");
  assert.ok(document.activeElement === selected);
  await menuKey(selected, "Escape");
  assert.equal(trigger.textContent, "Pre-start ×8");
  await pickStartup(trigger, 0);
  assert.equal(trigger.textContent, "On-demand");
  await click(trigger);
  assert.equal(dialog.querySelector("[role='option'][value='8']"), null);
  await tab("General");
  assert.equal(dialog.querySelector("[role='listbox']"), null);
  assert.deepEqual(scenario.requests("team.update"), []);
});

test("Edit project settings ignores a legacy global Team and saves an empty Manager-only Team", limit, async t => {
  const { scenario, team } = projectSettingsScenario();
  scenario.storeTeam({ ...team, id: "team:old", projectId: null, config: { ...team.config, name: "Shared QA" } });
  const { dialog, tab, save, teamName } = await openProjectSettings(t, scenario);
  await tab("Team & roles");
  assert.doesNotMatch(dialog.textContent!, /Shared QA|Quick templates|team copy/i);
  assert.equal(teamName().value, team.config.name);
  await click(find(dialog, "button[aria-label='Remove Reviewer']"));
  assert.equal(dialog.querySelector("button[aria-label$=' startup']"), null);
  assert.equal(dialog.querySelector("details"), null);
  assert.match(dialog.textContent!, /Manager.only/i);
  await save();
  assert.ok(!dialog.isConnected);
  assert.deepEqual(scenario.requests("team.update"), [{ id: team.id, config: { name: team.config.name, roles: [] } }]);
  assert.deepEqual(scenario.requests("team.create"), []);
});

test("Edit project settings repairs deleted model tiers in the Project Team", limit, async t => {
  const { scenario, team, member, fast, deep, spare } = projectSettingsScenario();
  const qa = { roleId: "role:qa", count: 4, overrides: "Exercise retries", skills: [] };
  scenario.storeTeam({ ...team, config: { ...team.config, roles: [
    { ...member, cliOrder: ["profile:removed-primary", spare.id, deep.id] },
    { ...qa, cliOrder: [deep.id, "profile:removed-fallback", fast.id] },
  ] } });
  const { dialog, tab, save, teamName } = await openProjectSettings(t, scenario);
  await tab("Team & roles");
  assert.match(find(dialog, "button[aria-label='Reviewer model']").textContent!, /spare-model/);
  await type(teamName(), "Updated Team");
  await save();
  assert.ok(!dialog.isConnected);
  const config = { name: "Updated Team", roles: [
    { ...member, cliOrder: [spare.id, deep.id] },
    { ...qa, cliOrder: [deep.id, fast.id] },
  ] };
  assert.deepEqual(scenario.requests("team.update"), [{ id: team.id, config }]);
  assert.deepEqual(scenario.requests("team.create"), []);
});

test("Edit project settings validates a model deleted while editing before writing either tab", limit, async t => {
  const { scenario, project, team, member, fast, spare, deep } = projectSettingsScenario();
  scenario.control.handle("project.update", ({ config }) => ({ ...project, config }));
  const { client, dialog, tab, save, startup } = await openProjectSettings(t, scenario);
  await type(find(dialog, "[name='name']"), "Renamed project");
  await tab("Team & roles");
  await pickStartup(startup("Reviewer"), 3);
  await act(async () => { await client.call("cliProfile.delete", { id: fast.id }); });
  await tab("General");
  await save();
  assert.equal(find(dialog, "[role='tab'][aria-selected='true']").textContent, "Team & roles");
  assert.match(find(dialog, "[role='alert']").textContent!, /model/i);
  assert.deepEqual(scenario.requests("project.update"), []);
  assert.deepEqual(scenario.requests("team.update"), []);
  assert.equal(startup("Reviewer").textContent, "Pre-start ×3");
  await click(find(dialog, "button[aria-label='Reviewer model']"));
  await click(find(dialog, "[role='option']", "deep-model"));
  await act(async () => { await client.call("cliProfile.delete", { id: spare.id }); });
  await save();
  assert.ok(!dialog.isConnected);
  assert.deepEqual(scenario.requests("project.update"), [{ id: project.id, config: { ...project.config, name: "Renamed project" } }]);
  assert.deepEqual(scenario.requests("team.update"), [{ id: team.id, config: { ...team.config, roles: [
    { ...member, count: 3, cliOrder: [deep.id] },
  ] } }]);
});

test("Edit project settings guides Role creation and model setup when those catalogs are empty", limit, async t => {
  const { scenario, team } = projectSettingsScenario();
  scenario.storeTeam({ ...team, config: { ...team.config, roles: [] } });
  const { client, dialog, tab, save, startup } = await openProjectSettings(t, scenario);
  await type(find(dialog, "[name='name']"), "Renamed project");
  await tab("Team & roles");
  await act(async () => {
    for (const id of [...scenario.roles.keys()]) await client.call("role.delete", { id });
    for (const id of [...scenario.profiles.keys()]) await client.call("cliProfile.delete", { id });
  });
  assert.match(dialog.textContent!, /No roles defined yet\. Add roles in Settings → Roles\./);
  assert.equal(dialog.querySelector("button.role-toggle"), null);
  await act(async () => scenario.storeRole({ id: "role:qa", config: { name: "QA", instructions: "" } }));
  await click(find(dialog, "button[aria-label='QA']"));
  await save();
  assert.equal(find(dialog, "[role='tab'][aria-selected='true']").textContent, "Team & roles");
  assert.match(find(dialog, "[role='alert']").textContent!, /Enable at least one model in Machines & Models first\./);
  assert.equal(startup("QA").textContent, "On-demand");
  assert.ok(find<HTMLButtonElement>(dialog, "button[aria-label='QA model']").disabled);
  assert.deepEqual(scenario.requests("project.update"), []);
  assert.deepEqual(scenario.requests("team.update"), []);
  await tab("General");
  assert.equal(find<HTMLInputElement>(dialog, "[name='name']").value, "Renamed project");
});

test("Edit project settings returns to invalid General fields without losing the valid Team draft", limit, async t => {
  const { scenario, team } = projectSettingsScenario();
  const { dialog, tab, save, teamName } = await openProjectSettings(t, scenario);
  const projectName = find(dialog, "[name='name']");
  await type(projectName, "  ");
  await checkBlurError(projectName, find(dialog, "button", "Save changes"), /project name/i);
  await tab("Team & roles");
  await type(teamName(), "Edited Team");
  await save();
  assert.equal(find(dialog, "[role='tab'][aria-selected='true']").textContent, "General");
  assert.equal(find<HTMLInputElement>(dialog, "[name='name']").value, "  ");
  const name = find<HTMLInputElement>(dialog, "[name='name']");
  assert.ok(document.activeElement === name);
  assert.match(document.getElementById(name.getAttribute("aria-describedby")!)!.textContent!, /project name/i);
  for (const method of ["project.update", "team.create", "team.update"]) assert.deepEqual(scenario.requests(method), []);
  await tab("Team & roles");
  assert.equal(teamName().value, "Edited Team");
  assert.deepEqual(scenario.teams.get(team.id), team);
});

test("Edit project preserves row-specific errors and validates the optional integration branch", limit, async t => {
  const { scenario, project } = projectSettingsScenario();
  scenario.storeProject({ ...project, config: { ...project.config, integrationBranch: "main" } });
  scenario.control.handle("project.listBranches", () => { throw new FakeRpcError("Offline", -32602, { kind: "machineOffline" }); });
  const { dialog, tab, save } = await openProjectSettings(t, scenario);
  const add = find(dialog, "button", "Add repository");
  async function editBranch() {
    await click(find(dialog, "#edit-project-integrationBranch"));
    return find<HTMLInputElement>(dialog, ".home-branch-editor input");
  }
  const optionalBranch = await editBranch();
  assert.equal(optionalBranch.value, "main");
  await type(optionalBranch, "   ");
  await checkBlurError(optionalBranch, find(dialog, "button", "Use branch"), /valid Git branch/i);
  await type(optionalBranch, "");
  assert.equal(optionalBranch.hasAttribute("aria-invalid"), false);
  await click(find(dialog, "button", "Use branch"));
  assert.equal(find(dialog, "#edit-project-integrationBranch").textContent, "Set branch");
  await click(add);
  await click(add);
  const paths = all<HTMLInputElement>(dialog, "input[name='path']").slice(-2);
  await act(async () => { paths[0].focus(); paths[1].focus(); });
  assert.equal(paths[0].getAttribute("aria-invalid"), "true");
  assert.equal(paths[1].hasAttribute("aria-invalid"), false);
  await tab("Team & roles");
  await save();
  const [first, second] = all<HTMLInputElement>(dialog, "input[name='path']").slice(-2);
  assert.ok(document.activeElement === first);
  assert.notEqual(first.getAttribute("aria-describedby"), second.getAttribute("aria-describedby"));
  const secondId = second.getAttribute("aria-describedby")!;
  await click(find(first.closest(".form-stack")!, "button", "Remove"));
  assert.equal(second.getAttribute("aria-describedby"), secondId);
  await type(second, "/srv/new");
  assert.equal(second.hasAttribute("aria-invalid"), false);
  const branch = await editBranch();
  await type(branch, "feature/invalid..branch");
  await click(find(dialog, "button", "Use branch"));
  assert.ok(document.activeElement === branch);
  assert.match(document.getElementById(branch.getAttribute("aria-describedby")!)!.textContent!, /valid Git branch/i);
  assert.deepEqual(scenario.requests("project.update"), []);
  await type(branch, "");
  assert.equal(branch.hasAttribute("aria-invalid"), false);
  await click(find(dialog, "button", "Use branch"));
  await save();
  assert.equal(scenario.requests("project.update").length, 1);
  assert.equal(scenario.control.requests.find(req => req.method === "project.update")?.params.input.config.integrationBranch, "");
});

test("Edit project settings validates both tabs before saving and retries only the failed Team step", limit, async t => {
  const { scenario, project, team } = projectSettingsScenario();
  scenario.control.handle("project.update", ({ config }) => ({ ...project, config }));
  scenario.control.handle("team.update", () => { throw new FakeRpcError("Team is busy.", -32602); });
  const { dialog, tab, save, teamName } = await openProjectSettings(t, scenario);
  const projectName = () => find<HTMLInputElement>(dialog, "input[name='name']");
  await type(projectName(), "New project name");
  await tab("Team & roles");
  await type(teamName(), " ");
  await checkBlurError(teamName(), find(dialog, "button", "Save changes"), /Team name/i);
  await save();
  assert.ok(dialog.isConnected);
  assert.ok(document.activeElement === teamName());
  assert.match(document.getElementById(teamName().getAttribute("aria-describedby")!)!.textContent!, /Team name/i);
  assert.deepEqual(scenario.requests("project.update"), []);
  assert.deepEqual(scenario.requests("team.update"), []);
  await type(teamName(), "New Team name");
  await tab("General");
  assert.equal(projectName().value, "New project name");
  await save();
  assert.match(find(dialog, "[role='alert']").textContent!, /General.*saved.*Team is busy/i);
  assert.deepEqual(scenario.requests("project.update"), [{ id: project.id, config: { ...project.config, name: "New project name" } }]);
  await tab("Team & roles");
  assert.equal(teamName().value, "New Team name");
  await type(teamName(), "");
  await save();
  assert.equal(dialog.querySelectorAll("[role='alert']").length, 0);
  assert.equal(teamName().getAttribute("aria-invalid"), "true");
  await type(teamName(), "New Team name");
  scenario.control.handle("team.update", ({ config }) => ({ ...team, config }));
  await save();
  assert.ok(!dialog.isConnected);
  const updates = scenario.control.requests.map(request => request.method).filter(method => ["project.update", "team.update"].includes(method));
  assert.deepEqual(updates, ["project.update", "team.update", "team.update"]);
  assert.deepEqual(scenario.requests("team.update"), Array(2).fill({ id: team.id, config: { ...team.config, name: "New Team name" } }));
});

test("Edit project settings saves General and creates a missing private Team once before retrying the Manager", limit, async t => {
  const { scenario, project, manager, team, fast } = projectSettingsScenario();
  for (const id of [team.id, "team:launch", "team:other"]) {
    scenario.control.emit({ kind: "domainChanged", change: { operation: "delete", key: { resource: "team", id } } });
  }
  scenario.control.handle("project.update", ({ config }) => ({ ...project, config }));
  scenario.control.handle("manager.update", () => { throw new FakeRpcError("Manager is busy.", -32602); });
  const { view, dialog, tab, save, teamName, startup } = await openProjectSettings(t, scenario);
  await type(find(dialog, "[name='rules']"), "Require an audit");
  await tab("Team & roles");
  assert.equal(teamName().value, project.config.name + " Team");
  await click(find(dialog, "button[aria-label='QA']"));
  assert.equal(startup("QA").textContent, "On-demand");
  await pickStartup(startup("QA"), 1);
  await save();
  assert.ok(dialog.isConnected);
  assert.match(find(dialog, "[role='alert']").textContent!, /General settings saved\. Team saved\..*Manager is busy/i);
  assert.equal(view.querySelector(".toast-item[role='status']"), null);
  assert.equal(startup("QA").textContent, "Pre-start ×1");
  const copy = [...scenario.teams.values()].find(item => item.config.name === project.config.name + " Team")!;
  const config = { name: project.config.name + " Team", roles: [{ roleId: "role:qa", count: 1, cliOrder: [fast.id], overrides: "", skills: [] }] };
  assert.deepEqual(scenario.requests("team.create"), [{ projectId: project.id, config }]);
  assert.deepEqual(copy.config, config);
  scenario.control.handle("manager.update", ({ config }) => ({ ...manager, config }));
  await save();
  assert.ok(!dialog.isConnected);
  assert.equal(find(view, ".toast-item[role='status']").textContent, "Project settings saved");
  assert.deepEqual(scenario.requests("project.update"), [{ id: project.id, config: { ...project.config, rules: "Require an audit" } }]);
  assert.equal(scenario.requests("team.create").length, 1);
  assert.deepEqual(scenario.requests("team.update"), []);
  assert.deepEqual(scenario.requests("manager.update"), Array(2).fill({ id: manager.id, config: { ...manager.config, defaultTeamId: copy.id } }));
});

test("Edit project settings can inspect a Project without a Manager or Team and close an unchanged draft", limit, async t => {
  const { scenario, project } = projectSettingsScenario();
  const empty = { ...project, id: "project:empty", config: { ...project.config, name: "Empty project" } };
  scenario.storeProject(empty);
  const { dialog, tab, save } = await openProjectSettings(t, scenario, empty.config.name);
  await tab("Team & roles");
  assert.equal(dialog.querySelector("button[aria-label$=' startup']"), null);
  await save();
  assert.ok(!dialog.isConnected);
  for (const method of ["project.update", "team.create", "team.update", "manager.update"]) assert.deepEqual(scenario.requests(method), []);
});

test("Edit project settings falls back to the first owned Team when the Manager default belongs to another Project", limit, async t => {
  const { scenario, project, manager, team } = projectSettingsScenario();
  const foreign = { ...team, id: "team:foreign", projectId: "project:other" };
  scenario.storeTeam(foreign);
  scenario.storeManager({ ...manager, config: { ...manager.config, defaultTeamId: foreign.id } });
  const owned: Team = { ...team, id: "team:launch", projectId: project.id, config: { ...team.config, name: "First owned Team" } };
  scenario.storeTeam(owned);
  const { tab, save, teamName } = await openProjectSettings(t, scenario);
  await tab("Team & roles");
  assert.equal(teamName().value, owned.config.name);
  await type(teamName(), "Updated first Team");
  await save();
  assert.deepEqual(scenario.requests("team.update"), [{ id: owned.id, config: { ...owned.config, name: "Updated first Team" } }]);
  assert.deepEqual(scenario.requests("team.create"), []);
  assert.deepEqual(scenario.requests("manager.update"), []);
  assert.deepEqual(scenario.teams.get(foreign.id), foreign);
});

test("the Project, Task, Manager, Role and Shell Pane action buttons open their row's context menu", limit, async t => {
  const { scenario } = startRoleConfigWorktree();
  scenario.storePane(pane("pane:shell", "Shell-1", "terminal:shell"));
  const { view } = await mountWorkspace(t, scenario);
  await expandTeam(view);
  for (const [selector, name] of [
    [".tree-project-row", ""], [".tree-task-row", ""], [".tree-node", "Manager"],
    [".tree-role-row", "Reviewer"], [".tree-inst-row", "Shell-1"],
  ]) {
    const row = find(view, selector, name || undefined);
    const button = find(row.closest(".tree-action-row")!, "button.tree-more");
    assert.equal(button.closest("button button"), null);
    const labels = (menu: Element) => all(menu, "[role='menuitem']").map(item => item.textContent);
    const context = await treeMenu(row);
    const expected = labels(context);
    assert.equal(button.getAttribute("aria-expanded"), "false");
    await menuKey(document.activeElement!, "Escape");
    assert.equal(document.activeElement, row);
    await click(button);
    assert.equal(button.getAttribute("aria-expanded"), "true");
    assert.deepEqual(labels(find(document.body, "[role='menu']")), expected);
    await menuKey(document.activeElement!, "Escape");
    assert.equal(document.activeElement, button);
    assert.equal(button.getAttribute("aria-expanded"), "false");
  }
});

test("a tree row's context menu transfers to its actions button and the next click dismisses it", limit, async t => {
  const { scenario } = startRoleConfigWorktree();
  const { view } = await mountWorkspace(t, scenario);
  await expandTeam(view);
  const row = find(view, ".tree-node", "Manager");
  const more = find(row.closest(".tree-action-row")!, ".tree-more");
  for (const opening of ["contextmenu", "Shift+F10"]) {
    row.focus();
    if (opening === "contextmenu") await treeMenu(row);
    else await menuKey(row, "F10", true);
    assert.ok(find(document.body, "[role='menuitem']", "Focus conversation"));
    assert.equal(more.getAttribute("aria-expanded"), "false", opening);
    await act(async () => { more.dispatchEvent(new page.PointerEvent("pointerdown", { bubbles: true }) as never); });
    await click(more);
    assert.equal(more.getAttribute("aria-expanded"), "true", opening);
    assert.equal(find(document.body, "[role='menuitem']", "Focus conversation"), document.activeElement);
    await act(async () => { more.dispatchEvent(new page.PointerEvent("pointerdown", { bubbles: true }) as never); });
    await click(more);
    assert.equal(document.querySelector("[role='menu']"), null, opening);
    assert.equal(more.getAttribute("aria-expanded"), "false", opening);
    assert.equal(document.activeElement, more);
  }
});

test("Draft Team selection lists only private Teams in this Project and sends only the Team field", limit, async t => {
  const { scenario, team } = roleConfigScenario();
  scenario.storeTeam({ ...team, id: "team:global", projectId: null });
  scenario.storeTeam({ ...team, id: "team:foreign", projectId: "project:foreign" });
  const { client, view } = await mountWorkspace(t, scenario);
  const select = find<HTMLSelectElement>(view, ".draft-controls select");
  assert.deepEqual([...select.options].map(option => option.value), ["team:launch", "team:other", team.id]);
  await type(select, "team:other");
  await until(view, () => client.store.getState().snapshot.sessions.some(session => session.teamId === "team:other"));
  assert.deepEqual(scenario.requests("session.update"), [{ id: "session:demo", config: { teamId: "team:other" } }]);
});

test("Rename task validates its name, preserves the target Team and allows a retry after an RPC failure", limit, async t => {
  const { scenario, session } = roleConfigScenario();
  const active = session.update({ name: "Current task" });
  const other = { ...active, id: "session:second", name: "Other task", teamId: "team:other" };
  scenario.storeSession(other);
  scenario.control.handle("session.update", input => {
    if (input.config.name === "First attempt") throw new FakeRpcError("Task is busy.", -32602);
    const updated = { ...other, name: input.config.name ?? other.name };
    scenario.storeSession(updated);
    return updated;
  });
  const { view } = await mountWorkspace(t, scenario);
  const row = find(view, ".tree-task-row", other.name);
  await chooseTreeAction(row, "Rename task...");
  const dialog = find(view, "[role='dialog'][aria-label='Rename task']");
  const name = find<HTMLInputElement>(dialog, "[name='name']");
  assert.equal(name.value, other.name);
  assert.ok(document.activeElement === name);
  await type(name, "   ");
  const submit = find(dialog, "button[type='submit']");
  await checkBlurError(name, submit, /task name/i);
  await click(submit);
  assert.ok(document.activeElement === name);
  const error = document.getElementById(name.getAttribute("aria-describedby")!)!;
  assert.match(error.textContent!, /task name/i);
  assert.deepEqual(scenario.requests("session.update"), []);
  await type(name, "  First attempt  ");
  assert.equal(error.isConnected, false);
  const release = scenario.control.hold("session.update");
  await repeatModalSubmit(dialog);
  assert.deepEqual(scenario.requests("session.update"), [{ id: other.id, config: { name: "First attempt" } }]);
  await act(async () => release());
  assert.match(find(dialog, "[role='alert']").textContent!, /Task is busy/);
  assert.equal(name.value, "  First attempt  ");
  await type(name, "");
  await click(submit);
  assert.equal(dialog.querySelectorAll("[role='alert']").length, 0);
  assert.equal(name.getAttribute("aria-invalid"), "true");
  await type(name, "  Revised task  ");
  await click(find(dialog, "button[type='submit']"));
  await until(view, () => !dialog.isConnected);
  assert.deepEqual(scenario.requests("session.update")[1], { id: other.id, config: { name: "Revised task" } });
  assert.match(row.textContent!, /Revised task/);
  assert.equal(find(view, ".tree-task-row[aria-current='true'] .tree-task-name").textContent, active.name);
});

test("Escape dismisses Project and Task edits and the archived task menu omits Rename task", limit, async t => {
  const { scenario, session } = roleConfigScenario();
  const { view } = await mountWorkspace(t, scenario);
  for (const [row, action] of [[".tree-project-row", "Edit project settings..."], [".tree-task-row", "Rename task..."]]) {
    await chooseTreeAction(find(view, row), action);
    const dialog = find(view, "[role='dialog']");
    const input = find(dialog, "[name='name']");
    await type(input, "Unsaved");
    assert.ok((await menuKey(input, "Escape")).defaultPrevented);
    assert.ok(!dialog.isConnected);
  }
  assert.deepEqual(scenario.requests("project.update"), []);
  assert.deepEqual(scenario.requests("session.update"), []);
  await act(async () => { session.update({ phase: "archived" }); });
  const menu = await treeMenu(find(view, ".archived-sessions .tree-task-row"));
  assert.ok(!menu.textContent!.includes("Rename task..."));
});

test("Rename task closes on archive or abandonment and an open menu drops the action when the Worktree freezes", limit, async t => {
  const { scenario, session } = startRoleConfigWorktree();
  const { view } = await mountWorkspace(t, scenario);
  const row = find(view, ".tree-task-row");
  const dialogSelector = "[role='dialog'][aria-label='Rename task']";
  const freeze = () => session.updateWorktree({ archiveProgress: { status: "running", step: "preflight" } });
  const thaw = () => session.updateWorktree({ archiveProgress: { status: "notStarted" } });

  const menu = await treeMenu(row);
  assert.ok(find(menu, "[role='menuitem']", "Rename task..."));
  await act(async () => { freeze(); });
  assert.equal(all(document.body, "[role='menuitem']", "Rename task...").length, 0,
    "Remove Rename task from the open menu as soon as archiving starts");
  await act(async () => { thaw(); });
  await chooseTreeAction(row, "Rename task...");
  await type(find(find(view, dialogSelector), "[name='name']"), "Unsaved name");
  await act(async () => { freeze(); });
  assert.equal(view.querySelector(dialogSelector), null, "Close the rename dialog when the Worktree starts archiving");
  await act(async () => { thaw(); });
  assert.equal(view.querySelector(dialogSelector), null, "Require a new menu action after the Worktree becomes editable again");

  await chooseTreeAction(row, "Rename task...");
  await act(async () => { session.update({ phase: "abandoning" }); });
  assert.equal(view.querySelector(dialogSelector), null, "Close the rename dialog when the Session begins abandonment");
  assert.equal(all(await treeMenu(row), "[role='menuitem']", "Rename task...").length, 0,
    "Hide Rename task for an abandoning Session");
  assert.deepEqual(scenario.requests("session.update"), []);
});

test("Tree menu opens the active and standby Role configuration drawers and focuses dispatch", limit, async t => {
  const { scenario, reviewer } = startRoleConfigWorktree();
  const { view } = await mountWorkspace(t, scenario);
  await expandTeam(view);
  const group = find(view, ".tree-role-row", "Reviewer");
  await click(find(view, ".bench-toggle"));
  const standby = find(view, ".tree-idle-chip", "Expert");
  await chooseTreeAction(group, "View role config");
  assert.match(find(view, "[aria-label='Reviewer Terminals Grid'] [aria-label='Role configuration']").textContent!, /Review changes/);
  const instance = find(view, "button[title^='Reviewer-1 ·']");
  await chooseTreeAction(instance, "View role config");
  assert.match(find(view, "[aria-label='Pane Reviewer-1'] [aria-label='Role configuration']").textContent!, /Review changes/);
  await click(instance);
  assert.ok(view.querySelector("[aria-label='Pane Reviewer-1']"));
  assert.equal(view.querySelector("[aria-label='Role configuration']"), null);
  await chooseTreeAction(instance, "Add Reviewer pane");
  await chooseTreeAction(standby, "View role config");
  assert.match(find(view, "[aria-label='Expert standby'] [aria-label='Role configuration']").textContent!, /Investigate incidents/);
  await chooseTreeAction(standby, "Dispatch task...");
  assert.ok(document.activeElement === find(view, "input[aria-label='Dispatch a task to Expert']"), "Dispatch focuses the task input");
  await chooseTreeAction(group, "Add Reviewer pane");
  await chooseTreeAction(standby, "Spawn Expert pane directly");
  assert.deepEqual(scenario.requests("pane.create"), [
    { worktreeId: "wt:demo", role: reviewer.id, name: "", machineId: null },
    { worktreeId: "wt:demo", role: reviewer.id, name: "", machineId: null },
    { worktreeId: "wt:demo", role: "role:expert", name: "", machineId: null },
  ]);
});

test("A single Role row opens its own instance configuration and adds another pane from the menu", limit, async t => {
  const { scenario, reviewer } = startRoleConfigWorktree();
  for (const id of ["pane:r2", "pane:r3", "pane:r4"]) {
    scenario.control.emit({ kind: "domainChanged", change: { operation: "delete", key: { resource: "pane", id } } });
  }
  const { view } = await mountWorkspace(t, scenario);
  await expandTeam(view);
  const row = find(view, "button[title^='Reviewer-1 ·']", "Reviewer");
  await chooseTreeAction(row, "View role config");
  assert.match(find(view, "[aria-label='Pane Reviewer-1'] [aria-label='Role configuration']").textContent!, /Review changes/);
  await chooseTreeAction(row, "Add Reviewer pane");
  assert.deepEqual(scenario.requests("pane.create"), [{ worktreeId: "wt:demo", role: reviewer.id, name: "", machineId: null }]);
});

test("Tree menu preserves the selected Session and Pane, replaces its target and closes on dismissal or deletion", limit, async t => {
  const { scenario, session } = startRoleConfigWorktree();
  const other = { ...session.update({}), id: "session:other", name: "Other task", phase: "draft" as const, worktreeId: null };
  scenario.storeSession(other);
  const { view } = await mountWorkspace(t, scenario);
  await expandTeam(view, "Workspace");
  const instance = find(view, "button[title^='Reviewer-1 ·']");
  const task = find(view, ".tree-task-row", "Other task");
  await click(instance);
  const selectedName = find(view, ".tree-task-row[aria-current='true'] .tree-task-name").textContent;
  const verifySelection = () => {
    assert.ok(view.querySelector("[aria-label='Pane Reviewer-1']"));
    assert.equal(find(view, ".tree-task-row[aria-current='true'] .tree-task-name").textContent, selectedName);
  };
  await treeMenu(task);
  verifySelection();
  const project = find(view, ".tree-project-row");
  const replacement = await treeMenu(project);
  await act(async () => { find(view, ".conversation-scroll").dispatchEvent(new page.Event("scroll") as never); });
  assert.ok(replacement.isConnected, "Incoming conversation updates keep the tree menu open");
  assert.ok(replacement.textContent!.includes("New task"));
  assert.ok(!replacement.textContent!.includes("Delete draft"));
  verifySelection();
  await act(async () => { document.body.dispatchEvent(new page.PointerEvent("pointerdown", { bubbles: true }) as never); });
  assert.ok(!document.querySelector("[role='menu']"));
  let rowTop = 60;
  t.mock.method(task, "getBoundingClientRect", () => new window.DOMRect(20, rowTop, 80, 24));
  await treeMenu(task);
  rowTop -= 20;
  await act(async () => { find(view, "[aria-label='Projects and Tasks']").dispatchEvent(new page.Event("scroll") as never); });
  assert.ok(!document.querySelector("[role='menu']"));
  await treeMenu(task);
  await act(async () => { page.dispatchEvent(new page.Event("blur")); });
  assert.ok(!document.querySelector("[role='menu']"));
  await treeMenu(task);
  await act(async () => {
    scenario.control.emit({ kind: "domainChanged", change: { operation: "delete", key: { resource: "session", id: other.id } } });
  });
  await until(view, () => !document.querySelector("[role='menu']"));
  verifySelection();
  assert.deepEqual(scenario.requests("session.delete"), []);
});

test("offline Model and tree actions focus the role's move options and respect missing CLI tiers", limit, async t => {
  const { scenario, project, session } = startRoleConfigWorktree();
  scenario.storeProject({ ...project, hostingAccess: "ready", config: { ...project.config, repositories: [
    { machineId: "machine:primary", path: "/src/primary" }, { machineId: "machine:remote", path: "/src/remote" },
  ] } });
  scenario.storeMachine({ ...sshWorker, id: "machine:primary", connection: "offline" });
  scenario.storeMachine({ ...sshWorker, id: "machine:remote", config: { name: "Studio", canSleep: false },
    cliHealth: [{ cli: "codex", versionStatus: "missing", login: "unknown" }] });
  scenario.storeSession({ ...session.update({}), id: "session:other", name: "Other task", phase: "draft", worktreeId: null });
  const { view } = await mountWorkspace(t, scenario);
  await expandTeam(view, "Workspace");
  const reviewer = find(view, "button[title^='Reviewer-1 ·']");
  const group = () => find(view, "[role='group'][aria-label='Move Reviewer-1 to Machine']");
  await chooseTreeAction(reviewer, "Model & tier order");
  const model = find(view, "[aria-label='Pane Reviewer-1']");
  assert.equal(all(model, "button", "Move to Studio").length, 0);
  await click(find(model, "button", "View offline recovery"));
  assert.ok(document.activeElement === group());
  assert.ok(find<HTMLButtonElement>(group(), "button", "Studio · No compatible CLI installed").disabled);
  await click(find(view, ".tree-task-row", "Other task"));
  await chooseTreeAction(reviewer, "Offline recovery");
  assert.ok(document.activeElement === group());
  assert.ok(find<HTMLButtonElement>(group(), "button", "Studio · No compatible CLI installed").disabled);
  assert.deepEqual(scenario.requests("pane.move"), []);
});

test("Profile submenu keeps hover on the parent and takes focus on keyboard or click entry", limit, async t => {
  const { scenario, project } = startRoleConfigWorktree();
  scenario.storeProject({ ...project, config: { ...project.config, repositories: [
    { machineId: "machine:primary", path: "/src/primary" }, { machineId: "machine:remote", path: "/src/remote" },
  ] } });
  const { view } = await mountWorkspace(t, scenario);
  await expandTeam(view);
  const menu = await treeMenu(find(view, "button[title^='Reviewer-1 ·']"));
  const move = find(menu, "[role='menuitem'][aria-haspopup='menu']", "Switch CLI Profile");
  const firstProfile = "worker · fast-model · high";
  function expectState(focused: string, expanded: boolean) {
    const state = { focus: document.activeElement?.textContent, submenu: move.getAttribute("aria-expanded") };
    assert.deepEqual(state, { focus: focused, submenu: String(expanded) });
  }
  async function hoverMove() {
    await act(async () => { move.dispatchEvent(new page.MouseEvent("mouseover", { bubbles: true }) as never); });
    expectState(move.textContent!, true);
  }
  await hoverMove();
  await menuKey(document.activeElement!, "ArrowDown");
  expectState("Reassign role...", false);
  await hoverMove();
  await menuKey(document.activeElement!, "ArrowLeft");
  expectState(move.textContent!, false);
  for (const key of ["ArrowRight", "Enter", " "]) {
    await hoverMove();
    await menuKey(document.activeElement!, key);
    expectState(firstProfile, true);
    await menuKey(document.activeElement!, "ArrowLeft");
    expectState(move.textContent!, false);
  }
  await hoverMove();
  await click(move);
  expectState(firstProfile, true);
  await hoverMove();
  await menuKey(document.activeElement!, "ArrowRight");
  expectState(firstProfile, true);
  assert.deepEqual(scenario.requests("pane.move"), []);
});

test("Tree menu keyboard navigation skips disabled items, keeps Escape above the drawer, and selects a CLI Profile", limit, async t => {
  const { scenario, project } = startRoleConfigWorktree();
  scenario.storeProject({ ...project, config: { ...project.config, repositories: [
    { machineId: "machine:primary", path: "/src/primary" }, { machineId: "machine:remote", path: "/src/remote" },
  ] } });
  scenario.storeProject({ ...project, id: "project:empty", hostingAccess: "ready", config: {
    ...project.config, name: "Empty project", repositories: [{ machineId: "machine:primary", path: "/src/empty" }],
  } });
  const { view } = await mountWorkspace(t, scenario);
  const empty = find(view, "button[aria-label='Focus project: Empty project']");
  await menuKey(empty, "ContextMenu");
  const emptyMenu = find(document.body, "[role='menu']");
  assert.equal(find(emptyMenu, "[role='menuitem']", "Expand all tasks").getAttribute("aria-disabled"), "true");
  assert.equal(document.activeElement?.textContent, "Edit project settings...");
  await menuKey(document.activeElement!, "ArrowDown");
  assert.equal(document.activeElement?.textContent, "Check PR access");
  await menuKey(document.activeElement!, "ArrowDown");
  assert.equal(document.activeElement?.textContent, "Copy path");
  await menuKey(document.activeElement!, "ArrowUp");
  assert.equal(document.activeElement?.textContent, "Check PR access");
  await menuKey(document.activeElement!, "Escape");
  await expandTeam(view);
  const group = find(view, ".tree-role-row", "Reviewer");
  await chooseTreeAction(group, "View role config");
  group.focus();
  assert.ok((await menuKey(group, "F10", true)).defaultPrevented);
  assert.equal(document.activeElement?.textContent, "Open terminals grid");
  await menuKey(document.activeElement!, "End");
  assert.equal(document.activeElement?.textContent, "View role config");
  await menuKey(document.activeElement!, "ArrowUp");
  assert.equal(document.activeElement?.textContent, "Add Reviewer pane");
  await menuKey(document.activeElement!, "Home");
  assert.equal(document.activeElement?.textContent, "Open terminals grid");
  await menuKey(document.activeElement!, "ArrowDown");
  assert.equal(document.activeElement?.textContent, "Add Reviewer pane");
  await menuKey(document.activeElement!, "Escape");
  assert.ok(!document.querySelector("[role='menu']"));
  assert.ok(view.querySelector("[aria-label='Role configuration']"));
  const reviewer = find(view, "button[title^='Reviewer-1 ·']");
  reviewer.focus();
  assert.ok((await menuKey(reviewer, "ContextMenu")).defaultPrevented);
  const menu = find(document.body, "[role='menu']");
  const move = find(menu, "[role='menuitem'][aria-haspopup='menu']", "Switch CLI Profile");
  const entries = all(menu, "[role='menuitem']:not([aria-disabled='true'])");
  assert.ok(entries.includes(move));
  for (let i = 0; i < entries.indexOf(move); i++) await menuKey(document.activeElement!, "ArrowDown");
  assert.ok(document.activeElement === move);
  await menuKey(move, "ArrowRight");
  assert.equal(document.activeElement?.textContent, "worker · fast-model · high");
  await menuKey(document.activeElement!, "ArrowLeft");
  assert.ok(document.activeElement === move);
  await menuKey(move, "Enter");
  await menuKey(document.activeElement!, " ");
  assert.deepEqual(scenario.requests("cliProfile.switch"), [{ target: { kind: "pane", paneId: "pane:r1" }, profileId: "profile:fast" }]);
  assert.ok(!document.querySelector("[role='menu']"));
});

test("Tree menu keeps a collapsed lane closed when collapsing its tasks and opens it when expanding them", limit, async t => {
  const { scenario } = startRoleConfigWorktree();
  const { view } = await mountWorkspace(t, scenario);
  const project = find(view, ".tree-project-row");
  const toggle = find(view, ".tree-caret-btn[aria-label='Toggle Running tasks']");
  const menu = await treeMenu(project);
  assert.equal(toggle.getAttribute("aria-expanded"), "true");
  await act(async () => {
    toggle.dispatchEvent(new page.PointerEvent("pointerdown", { button: 0, bubbles: true }) as never);
  });
  await click(toggle);
  assert.equal(menu.isConnected, false, "Left-clicking the lane caret should dismiss the Project menu");
  assert.equal(toggle.getAttribute("aria-expanded"), "false");
  await chooseTreeAction(project, "Collapse all tasks");
  assert.equal(toggle.getAttribute("aria-expanded"), "false", "Collapsing tasks must preserve a closed lane");
  await click(toggle);
  assert.equal(find(view, ".tree-task-header .tree-caret-btn[aria-expanded]").getAttribute("aria-expanded"), "false");
  await click(toggle);
  await chooseTreeAction(project, "Expand all tasks");
  assert.equal(toggle.getAttribute("aria-expanded"), "true");
  assert.equal(find(view, ".tree-task-header .tree-caret-btn[aria-expanded]").getAttribute("aria-expanded"), "true");
});

test("Tree menu checks the Project, creates tasks and confirms draft and archive deletions", limit, async t => {
  const { scenario, project, session } = roleConfigScenario();
  scenario.storeProject({ ...project, hostingAccess: "ready", config: { ...project.config,
    repositories: [{ machineId: "machine:primary", path: "/srv/troupe" }],
  } });
  scenario.control.handle("project.checkHosting", () => project);
  const { view } = await mountWorkspace(t, scenario);
  const projectRow = find(view, ".tree-project-row");
  await chooseTreeAction(projectRow, "Check PR access");
  assert.deepEqual(scenario.requests("project.checkHosting"), [{ id: project.id }]);
  await chooseTreeAction(projectRow, "New task");
  assert.ok(view.querySelector("[role='dialog'][aria-label^='New task for']"));
  const form = find(view, "#new-task-form");
  const name = find<HTMLInputElement>(form, "[name='name']");
  await type(name, " ");
  await act(async () => name.blur());
  assert.equal(name.getAttribute("aria-invalid"), "true");
  assert.match(document.getElementById(name.getAttribute("aria-describedby")!)!.textContent!, /task name/i);
  await click(find(view, "button", "Create task"));
  assert.ok(document.activeElement === name);
  assert.deepEqual(scenario.requests("session.create"), []);
  await type(name, "Menu task");
  assert.equal(name.hasAttribute("aria-invalid"), false);
  await act(async () => { form.dispatchEvent(new page.Event("submit", { bubbles: true, cancelable: true }) as never); });
  assert.deepEqual(scenario.requests("session.create"), [{ managerId: session.managerId, name: "Menu task", teamId: null }]);
  await chooseTreeAction(projectRow, "Collapse all tasks");
  assert.equal(all(view, ".bench-toggle").length, 0);
  await chooseTreeAction(projectRow, "Expand all tasks");
  assert.ok(all(view, ".bench-toggle").length > 0);
  const task = find(view, ".tree-task-row");
  await chooseTreeAction(task, "Delete draft...");
  await answerConfirmation(false);
  assert.deepEqual(scenario.requests("session.delete"), []);
  await chooseTreeAction(task, "Archive draft");
  await answerConfirmation(false);
  assert.deepEqual(scenario.requests("session.archive"), []);
  await chooseTreeAction(task, "Archive draft");
  await answerConfirmation(true);
  assert.deepEqual(scenario.requests("session.archive"), [{ id: "session:demo" }]);
  const archived = find(view, ".archived-sessions .tree-task-row");
  await chooseTreeAction(archived, "View archive");
  await chooseTreeAction(archived, "Delete archived task...");
  await answerConfirmation(false);
  assert.deepEqual(scenario.requests("session.delete"), []);
  await chooseTreeAction(archived, "Delete archived task...");
  await answerConfirmation(true);
  assert.deepEqual(scenario.requests("session.delete"), [{ id: "session:demo" }]);
  await act(async () => { session.update({ phase: "draft" }); });
  await chooseTreeAction(find(view, ".tree-task-row"), "Delete draft...");
  await answerConfirmation(true);
  assert.deepEqual(scenario.requests("session.delete"), [{ id: "session:demo" }, { id: "session:demo" }]);
});

test("Tree menu executes preparation, delivery and abandonment for the target Worktree", limit, async t => {
  const { scenario, session } = startRoleConfigWorktree();
  session.fail();
  const { view } = await mountWorkspace(t, scenario);
  const task = () => find(view, ".tree-task-row");
  await chooseTreeAction(task(), "Retry preparation");
  assert.deepEqual(scenario.requests("worktree.retryPrepare"), [{ id: "wt:demo" }]);
  await chooseTreeAction(task(), "Abandon task...");
  assert.match(confirmationDialog().textContent!, /unmerged pull requests.*uncommitted changes/i);
  await answerConfirmation(false);
  assert.deepEqual(scenario.requests("worktree.abandon"), []);
  await act(async () => { session.update({ phase: "delivered" }); });
  await chooseTreeAction(task(), "Archive task");
  await answerConfirmation(false);
  assert.deepEqual(scenario.requests("worktree.archive"), []);
  await chooseTreeAction(task(), "Archive task");
  await answerConfirmation(true);
  assert.deepEqual(scenario.requests("worktree.archive"), [{ id: "wt:demo" }]);
  const frozenProgress: Worktree["archiveProgress"][] = [{ status: "running", step: "preflight" }, { status: "completed", pending: [] }];
  await expandTeam(view);
  await click(find(view, ".bench-toggle"));
  for (const archiveProgress of frozenProgress) {
    await act(async () => { session.updateWorktree({ archiveProgress }); });
    const targetMenus = [
      { row: task(), writes: ["Retry preparation", "Archive task", "Abandon task..."] },
      { row: find(view, ".tree-role-row", "Reviewer"), writes: ["Add Reviewer pane"] },
      { row: find(view, "button[title^='Reviewer-2 ·']"), writes: ["Add Reviewer pane", "Return to automatic tier", "Reassign role...", "Close pane..."] },
      { row: find(view, ".tree-idle-chip", "Expert"), writes: ["Dispatch task...", "Spawn Expert pane directly"] },
    ];
    for (const { row, writes } of targetMenus) {
      const menu = await treeMenu(row);
      const enabled = all(menu, "[role='menuitem']:not([aria-disabled='true']):not(:disabled)").map(item => item.textContent);
      for (const action of writes) assert.ok(!enabled.includes(action), action);
    }
  }
  await act(async () => { session.updateWorktree({ archiveProgress: { status: "notStarted" } }); });
  await chooseTreeAction(task(), "Abandon task...");
  await answerConfirmation(true);
  assert.deepEqual(scenario.requests("worktree.abandon"), [{ id: "wt:demo" }]);
});

function settingsShortcut(modifier: "ctrlKey" | "metaKey") {
  return act(async () => {
    document.body.dispatchEvent(new page.KeyboardEvent("keydown", { key: ",", bubbles: true, cancelable: true, [modifier]: true }) as never);
  });
}

test("Sidebar preserves a pending Abandon confirmation across shortcuts, collapse and Settings navigation", limit, async t => {
  const { scenario } = startRoleConfigWorktree();
  scenario.control.handle("worktree.abandon", () => { throw new FakeRpcError("Could not stop the Manager.", -32602); });
  const release = scenario.control.hold("worktree.abandon");
  const { view } = await mountWorkspace(t, scenario);
  await chooseTreeAction(find(view, ".tree-task-row"), "Abandon task...");
  const dialog = confirmationDialog();
  const cancel = find<HTMLButtonElement>(dialog, "button", "Cancel");
  await answerConfirmation(true);
  assert.ok(cancel.disabled);
  assert.deepEqual(scenario.requests("worktree.abandon"), [{ id: "wt:demo" }]);

  for (const modifier of ["ctrlKey", "metaKey"] as const) {
    await settingsShortcut(modifier);
    assert.ok(view.querySelector("aside[aria-label='App sidebar']"), "Check for an open modal before handling the Settings shortcut.");
    assert.ok(dialog.isConnected && dialog.open);
  }

  await click(find(view, "button[aria-label='Hide sidebar']"));
  assert.ok(view.querySelector("aside.sidebar[hidden]"));
  assert.ok(dialog.isConnected && dialog.open && cancel.disabled, "Keep the confirmation mounted when the sidebar collapses.");
  await click(find(view, "button[aria-label='Show sidebar']"));
  await click(find(view, "button.settings-trigger", "Settings"));
  assert.ok(view.querySelector("aside[aria-label='Settings navigation']"));
  assert.ok(dialog.isConnected && dialog.open && cancel.disabled, "Render the current confirmation in the Settings sidebar too.");
  await click(find(view, "button", "Back to app"));

  await act(async () => release());
  assert.equal(find(dialog, "[role='alert']").textContent, "Could not stop the Manager.");
  await answerConfirmation(false);
  await settingsShortcut("ctrlKey");
  assert.ok(view.querySelector("aside[aria-label='Settings navigation']"));
  await settingsShortcut("metaKey");
  assert.ok(view.querySelector("aside[aria-label='App sidebar']"));
  assert.equal(document.querySelector("dialog.confirm-dialog"), null);
  assert.deepEqual(scenario.requests("worktree.abandon"), [{ id: "wt:demo" }]);
});

test("Settings preserves the role deletion dialog while its active tab changes", limit, async t => {
  const { scenario } = roleConfigScenario();
  scenario.storeRole({ id: "role:solo", config: { name: "Solo", instructions: "" } });
  const { view } = await mountWorkspace(t, scenario);
  await click(find(view, "button.settings-trigger", "Settings"));
  const nav = find(view, "aside[aria-label='Settings navigation']");
  await click(find(nav, ".settings-nav-item", "Roles"));
  await click(find(await openRoleDetails(view, "Solo"), "button", "Delete role"));
  const dialog = confirmationDialog();
  await settingsShortcut("metaKey");
  assert.ok(nav.isConnected && dialog.open, "Check for an open modal before leaving Settings through its shortcut.");
  for (const tab of ["Machines & Models", "Skills", "Plugins"]) {
    const target = find(nav, ".settings-nav-item", tab);
    await click(target);
    assert.equal(target.getAttribute("aria-current"), "page");
    assert.ok(dialog.isConnected && dialog.open, "Keep the role deletion dialog mounted when rendering " + tab);
  }
  await answerConfirmation(false);
  await click(find(nav, ".settings-nav-item", "Roles"));
  assert.equal(document.querySelector("dialog.confirm-dialog"), null);
  assert.deepEqual(scenario.requests("role.delete"), []);
});

test("Tree menu opens the Manager terminal, switches tier and uses the offered recovery actions", limit, async t => {
  const { scenario, session, project, team, fast, deep } = startRoleConfigWorktree();
  scenario.storeManager({ id: session.managerId, projectId: project.id, config: {
    name: "Manager", scope: "", handbook: "", defaultTeamId: team.id, cliOrder: [fast.id, deep.id],
  } });
  const active = session.update({ currentProfileId: fast.id, managerState: { kind: "known",
    activity: { kind: "blocked", reason: "error", message: "Stopped", actions: ["resume", "relaunch"] },
  } });
  scenario.control.handle("session.nextLevel", () => active);
  scenario.control.handle("session.resume", () => active);
  const { view } = await mountWorkspace(t, scenario);
  await expandTeam(view);
  const manager = find(view, ".tree-node", "Manager");
  await chooseTreeAction(manager, "Open Manager terminal");
  assert.ok(view.querySelector("[aria-label='Manager terminal']"));
  await chooseTreeAction(manager, "Focus conversation");
  assert.ok(!view.querySelector(".right-split"));
  for (const [label, method] of [
    ["Switch to next model tier", "session.nextLevel"],
    ["Resume conversation", "session.resume"],
    ["Relaunch Manager", "session.relaunch"],
  ]) {
    await chooseTreeAction(manager, label);
    assert.deepEqual(scenario.requests(method), [{ id: active.id }]);
  }
});

test("Tree menu Pane controls select the inspector, run recovery, and confirm working Pane changes and Shell closure", limit, async t => {
  const { scenario } = startRoleConfigWorktree();
  const reviewer: Pane = {
    ...pane("pane:r1", "Reviewer-1", "terminal:r1"), role: { roleId: "role:reviewer", agent: "review-agent-1" },
    currentProfileId: "profile:fast", automaticModel: false,
    state: { kind: "known", activity: { kind: "blocked", reason: "error", message: "Stopped", actions: ["resume", "relaunch", "nextLevel"] } },
  };
  const shell = pane("pane:shell", "Shell-1", "terminal:shell");
  scenario.storePane(reviewer);
  scenario.storePane(shell);
  for (const method of ["pane.nextLevel", "pane.resumeAutomatic", "pane.resume", "pane.relaunch"] as const) {
    scenario.control.handle(method, () => reviewer);
  }
  scenario.control.handle("pane.changeRole", input => {
    if (!input.confirmWorking) throw new FakeRpcError("Reviewer-1 is working", 1003);
    return { pane: reviewer, replacedPaneId: reviewer.id, layout: { kind: "leaf", paneId: reviewer.id } };
  });
  scenario.control.handle("pane.close", input => {
    if (!input.confirmWorking) throw new FakeRpcError("Shell-1 is working", 1003);
    return null;
  });
  const { view } = await mountWorkspace(t, scenario);
  await expandTeam(view);
  const instance = find(view, "button[title^='Reviewer-1 ·']");
  for (const [label, tab] of [
    ["Inspect handoff & reports", "Handoff"], ["Model & tier order", "Model"], ["Focus terminal", "Terminal"],
  ]) {
    await chooseTreeAction(instance, label);
    assert.equal(find(view, ".right-split [role='tab'][aria-selected='true']").textContent, tab);
  }
  for (const [label, method] of [
    ["Switch to next tier", "pane.nextLevel"], ["Return to automatic tier", "pane.resumeAutomatic"],
    ["Resume", "pane.resume"], ["Relaunch", "pane.relaunch"],
  ]) {
    await chooseTreeAction(instance, label);
    assert.deepEqual(scenario.requests(method), [{ id: reviewer.id }]);
  }
  await chooseTreeAction(instance, "Reassign role...");
  const picker = find(view, "select[aria-label='Change role for Reviewer-1']");
  assert.ok(document.activeElement === picker);
  await type(picker, "role:expert");
  await click(find(view, "button", /^Change role$/));
  await answerConfirmation(true);
  assert.deepEqual(scenario.requests("pane.changeRole"), [
    { paneId: reviewer.id, roleId: "role:expert" },
    { paneId: reviewer.id, roleId: "role:expert", confirmWorking: true },
  ]);
  const shellRow = find(view, ".tree-inst-row", shell.name);
  await click(shellRow);
  assert.ok(shellRow.matches(".tree-action-row > .active"));
  const shellActions = find(shellRow.closest(".tree-action-row")!, "button[aria-label='Pane actions: Shell-1']");
  await click(shellActions);
  const menu = find(document.body, "[role='menu'][aria-label='Tree context menu']");
  assert.deepEqual(all(menu, "[role='menuitem']").map(item => item.textContent),
    ["Focus terminal", "Copy pane name", "Close pane..."]);
  await click(find(menu, "[role='menuitem'].danger", "Close pane..."));
  assert.match(confirmationDialog().textContent!, /Closing Shell-1/);
  await answerConfirmation(false);
  assert.deepEqual(scenario.requests("pane.close"), [{ id: shell.id, confirmWorking: false }]);
  await chooseTreeAction(shellRow, "Close pane...");
  await answerConfirmation(true);
  assert.deepEqual(scenario.requests("pane.close"), [
    { id: shell.id, confirmWorking: false }, { id: shell.id, confirmWorking: false }, { id: shell.id, confirmWorking: true },
  ]);
});

test("End identifies the unrecognized terminal and its Machine before resolving it", limit, async t => {
  const { scenario } = startRoleConfigWorktree();
  scenario.storeMachine(sshWorker);
  const terminal = { machineId: sshWorker.id, hcTerminalId: "orphan/7" };
  const createdMs = 327;
  scenario.control.emit({ kind: "unrecognizedTerminalsChanged", terminals: [{ terminal, createdMs, label: "orphan" }] });
  scenario.control.handle("terminal.resolve", () => null);
  const { view } = await mountWorkspace(t, scenario);
  await click(find(view, ".tree-unrecognized summary"));
  const end = find(view, ".tree-unrecognized button", "End");
  await click(end);
  assert.match(confirmationDialog().textContent!, /orphan\/7 on worker/);
  await answerConfirmation(false);
  assert.deepEqual(scenario.requests("terminal.resolve"), []);
  await click(end);
  await answerConfirmation(true);
  assert.deepEqual(scenario.requests("terminal.resolve"), [{ terminal, createdMs, decision: "end" }]);
});

test("Closing a working Pane in the inspector keeps the split on cancel and closes it after confirmation", limit, async t => {
  const { scenario } = startRoleConfigWorktree();
  const reviewer = scenario.panes.get("pane:r1")!;
  scenario.control.handle("pane.close", input => {
    if (!input.confirmWorking) throw new FakeRpcError("Pane is working", 1003);
    return null;
  });
  const { view } = await mountWorkspace(t, scenario);
  await expandTeam(view);
  await chooseTreeAction(find(view, `button[title^='${reviewer.name} ·']`), "Focus terminal");
  const close = find(view, ".right-split button", /^Close$/);
  await click(close);
  await answerConfirmation(false);
  assert.deepEqual(scenario.requests("pane.close"), [{ id: reviewer.id, confirmWorking: false }]);
  assert.ok(view.contains(close));
  await click(close);
  await answerConfirmation(true);
  assert.deepEqual(scenario.requests("pane.close"), [
    { id: reviewer.id, confirmWorking: false }, { id: reviewer.id, confirmWorking: false }, { id: reviewer.id, confirmWorking: true },
  ]);
  assert.equal(view.querySelector(".right-split"), null);
});

test("Tree menu offers Profile selection for writers, QA and reviewers and handles clipboard access", limit, async t => {
  const { scenario, session, project, reviewer, team, fast, deep } = startRoleConfigWorktree();
  const registered = { ...project, config: { ...project.config, repositories: [
    { machineId: "machine:primary", path: "/src/primary" }, { machineId: "machine:remote", path: "/src/remote" },
  ] } };
  scenario.storeProject(registered);
  const rd: Role = { id: "role:rd", config: { name: "RD", writesCode: true, instructions: "" } };
  const qa: Role = { id: "role:qa", config: { name: "QA", writesCode: false, instructions: "" } };
  session.updateWorktree({ frozenTeam: { team, roles: [reviewer, rd, qa], cliProfiles: [fast, deep] } });
  for (const role of [rd, qa]) {
    scenario.storePane({ ...pane(`pane:${role.id}`, role.config.name, null), role: { roleId: role.id, agent: role.config.name } });
  }
  const writes: string[] = [];
  let denied = false;
  const clipboard = Object.getOwnPropertyDescriptor(navigator, "clipboard");
  Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText: async (value: string) => {
    if (denied) throw Error("Clipboard permission denied");
    writes.push(value);
  } } });
  t.after(() => {
    if (clipboard) Object.defineProperty(navigator, "clipboard", clipboard);
    else Reflect.deleteProperty(navigator, "clipboard");
  });
  const { view } = await mountWorkspace(t, scenario);
  await expandTeam(view);
  for (const name of ["RD", "QA"]) {
    assert.ok((await treeMenu(find(view, `button[title^='${name} ·']`))).textContent!.includes("Switch CLI Profile"));
  }
  const reviewerRow = find(view, "button[title^='Reviewer-1 ·']");
  assert.ok((await treeMenu(reviewerRow)).textContent!.includes("Switch CLI Profile"));
  await chooseTreeAction(reviewerRow, "Copy pane name");
  const projectRow = find(view, ".tree-project-row");
  await chooseTreeAction(projectRow, "Copy path");
  assert.deepEqual(writes, ["Reviewer-1", "/src/primary"]);
  assert.ok(document.activeElement === projectRow, "Copy returns focus to its tree row");
  denied = true;
  await chooseTreeAction(projectRow, "Copy path");
  assert.equal(find<HTMLTextAreaElement>(view, '.toast-item[role="alert"] textarea').value, "/src/primary");
});

test("switching control planes cancels pending machine route deletion", limit, async t => {
  const first = { ...sshWorker, id: "machine:first", hcMachineId: "core:first" };
  const shared = { ...sshWorker, id: "machine:shared", hcMachineId: "core:shared" };
  const recorded = JSON.stringify({ [first.id]: first.hcMachineId, [shared.id]: shared.hcMachineId });
  window.localStorage.setItem("troupe.machineRoutes", recorded);
  const removed: string[] = [];
  let release!: () => void;
  const gate = new Promise<void>(resolve => { release = resolve; });
  const api: MachineApi = {
    localHc: async () => ({ supported: false }),
    localName: async () => "Desktop",
    installLocalHc: async () => {},
    register: async () => ({ kind: "ready", id: shared.hcMachineId }),
    remove: async id => { removed.push(id); await gate; },
    login: () => ({ write() {}, close() {} }),
  };
  let routes!: MachineRoutesHandle;
  function Probe({ list }: { list: Machine[] }) {
    routes = useMachineRoutes(api, list, "connected");
    return null;
  }
  const host = document.body.appendChild(document.createElement("div"));
  const root = createRoot(host);
  t.after(() => { act(() => root.unmount()); host.remove(); window.localStorage.removeItem("troupe.machineRoutes"); });
  await act(async () => root.render(<Probe key="old" list={[first, shared]} />));
  const pending = [routes.removeLocalRoute(first), routes.removeLocalRoute(shared)];
  await until(host, () => removed.length === 1);
  await act(async () => root.render(<Probe key="new" list={[shared]} />));
  await act(async () => { release(); await Promise.all(pending); });
  assert.deepEqual(removed, ["core:first"]);
  assert.equal(window.localStorage.getItem("troupe.machineRoutes"), recorded);
});

test("Editing the primary machine updates the sleep warning and permits saving a sleep-capable target", limit, async t => {
  const { scenario, project } = roleConfigScenario();
  scenario.control.handle("project.update", ({ config }) => ({ ...project, config }));
  const { view } = await mountWorkspace(t, scenario);
  await chooseTreeAction(find(view, ".tree-project-row"), "Edit project settings...");
  const dialog = find(view, "[aria-label='Edit project settings']");
  const select = find<HTMLSelectElement>(dialog, "[name='primaryMachineId']");
  const warnings = () => all(dialog, "[role=status]", /this machine can sleep/i);
  assert.equal(warnings().length, 0);
  await type(select, "machine:remote");
  assert.equal(warnings().length, 1);
  await type(select, project.config.primaryMachineId);
  assert.equal(warnings().length, 0);
  await type(select, "machine:remote");
  await click(find(dialog, "button", "Save changes"));
  assert.deepEqual(scenario.requests("project.update"), [{ id: project.id, config: { ...project.config, primaryMachineId: "machine:remote" } }]);
});

test("New task and Draft reject a legacy default until a project Team is chosen", limit, async t => {
  const { scenario, session, team } = roleConfigScenario();
  scenario.storeTeam({ ...team, id: "team:launch", projectId: null, config: { ...team.config, name: "Retired roster" } });
  session.update({ teamId: "team:launch" });
  const { view } = await mountWorkspace(t, scenario);
  const draft = find<HTMLSelectElement>(view, ".draft-controls select");
  assert.equal(draft.selectedOptions[0].disabled, true);
  assert.equal(draft.selectedOptions[0].text, "Team unavailable");
  await chooseTreeAction(find(view, ".tree-project-row"), "New task");
  const dialog = find(view, "[aria-label^='New task for']");
  const picker = find<HTMLSelectElement>(dialog, "#new-task-team");
  assert.doesNotMatch(picker.textContent!, /Manager default Team|Retired roster/);
  await type(find(dialog, "input[name=name]"), "Review");
  await click(find(dialog, "button", "Create task"));
  assert.match(dialog.textContent!, /Select a team in this project/);
  assert.deepEqual(scenario.requests("session.create"), []);
  await type(picker, team.id);
  await click(find(dialog, "button", "Create task"));
  assert.deepEqual(scenario.requests("session.create"), [{ managerId: session.managerId, teamId: team.id, name: "Review" }]);
});

test("New task follows its project's primary machine and can start with the sleep warning visible", limit, async t => {
  const { scenario, session, project } = roleConfigScenario();
  const { view } = await mountWorkspace(t, scenario);
  await chooseTreeAction(find(view, ".tree-project-row"), "New task");
  const dialog = find(view, "[aria-label^='New task for']");
  const warnings = () => all(dialog, "[role=status]", /this machine can sleep/i);
  assert.equal(warnings().length, 0);
  const selectPrimary = (primaryMachineId: string) => act(async () =>
    scenario.storeProject({ ...project, config: { ...project.config, primaryMachineId } }));
  await selectPrimary("machine:remote");
  assert.equal(warnings().length, 1);
  await selectPrimary(project.config.primaryMachineId);
  assert.equal(warnings().length, 0);
  await selectPrimary("machine:remote");
  await type(find(dialog, "input[name=name]"), "Audit diffs");
  await click(find(dialog, "button", "Create task"));
  assert.deepEqual(scenario.requests("session.create"), [{ managerId: session.managerId, teamId: null, name: "Audit diffs" }]);
});

test("Create Project keeps the folder and name when project.create fails after validation", limit, async t => {
  const scenario = v2Scenario();
  scenario.storeMachine(sshWorker);
  scenario.storeProfile({ id: "any", config: { name: "Any", model: "any", cli: "codex", flags: [] } });
  scenario.control.handle("project.probeDirectory", () => ({ exists: true, kind: "plain" }));
  scenario.control.handle("project.create", () => { throw new FakeRpcError("Project registration denied", -32000); });
  const { view } = await mountWorkspace(t, scenario);
  const dialog = find(view, "dialog.ob-dialog[open]");
  const folder = find<HTMLInputElement>(dialog, "#project-folder-input");
  const name = find<HTMLInputElement>(dialog, "#project-name-input");
  await type(folder, "/srv/review");
  await type(name, "Review");
  await click(find(dialog, "button", "Create & Start Chat"));
  await until(view, () => dialog.querySelector('[role="alert"]')?.textContent === "Project registration denied");
  assert.equal(folder.value, "/srv/review");
  assert.equal(name.value, "Review");
  assert.equal(dialog.querySelector('[aria-invalid="true"]'), null);
  assert.equal(scenario.requests("team.create").length, 0);
  await type(name, "");
  await click(find(dialog, "button", "Create & Start Chat"));
  assert.equal(dialog.querySelectorAll("[role='alert']").length, 0);
  assert.equal(name.getAttribute("aria-invalid"), "true");
  assert.equal(scenario.requests("project.create").length, 1);
});

test("New task keeps its name and displays session.create errors after validation", limit, async t => {
  const { scenario } = roleConfigScenario();
  scenario.control.handle("session.create", () => { throw new FakeRpcError("Manager is busy", -32000); });
  const { view } = await mountWorkspace(t, scenario);
  await chooseTreeAction(find(view, ".tree-project-row"), "New task");
  const dialog = find(view, "[aria-label^='New task for']");
  const name = find<HTMLInputElement>(dialog, "#new-task-name");
  await type(name, "Review deployment");
  await click(find(dialog, "button", "Create task"));
  await until(view, () => dialog.querySelector('[role="alert"]')?.textContent === "Manager is busy");
  assert.equal(name.value, "Review deployment");
  assert.equal(name.hasAttribute("aria-invalid"), false);
  const submit = find<HTMLButtonElement>(dialog, "button", "Create task");
  assert.equal(submit.disabled, false);
  await type(name, " ");
  await act(async () => submit.focus());
  assert.ok(document.activeElement === submit);
  await click(submit);
  assert.ok(document.activeElement === name);
  assert.equal(dialog.querySelectorAll("[role='alert']").length, 0);
  assert.equal(name.getAttribute("aria-invalid"), "true");
  assert.equal(scenario.requests("session.create").length, 1);
});

const relayTarget = "aarch64-unknown-linux-musl";
const uploadLabel = "Upload from this computer & retry";

async function machineSyncSettings(t: TestContext, warm: (target: string) => Promise<void>) {
  const scenario = v2Scenario();
  scenario.control.controlVersion = "1.0.0";
  scenario.control.buildChannel = "dev";
  scenario.control.buildCommit = "123456789abc";
  const expected = "1.0.0+123456789abc.dev." + scenario.control.contractVersion.slice(7);
  const ready = { ...sshWorker, hcMachineId: "worker", trpManaged: true, trpVersion: expected };
  const message = "trp upgrade failed: could not download trp-" + relayTarget + ". Retry the Machine check.";
  const failed: Machine = { ...ready, trpVersion: "0.9.0", setup: { kind: "failed", message } };
  scenario.storeMachine(ready);
  scenario.storeProject({ id: "project:a", hostingAccess: "unsupported",
    config: { name: "Alpha", primaryMachineId: ready.id, repositories: [{ machineId: ready.id, path: "/srv/alpha" }] } });
  scenario.storeProfile({ id: "cli:one", config: { name: "Model", machineId: ready.id, model: "opus", cli: "claude", flags: [] } });
  const desktop = createDesktop();
  desktop.machines.warmControlTrpCache = warm;
  const { client, view } = await mountWorkspace(t, scenario, desktop);
  await click(find(view, "button.settings-trigger", "Settings"));
  await click(find(view, "aside[aria-label='Settings navigation'] .settings-nav-item", "Machines & Models"));
  const update = (value: Machine) => act(async () => scenario.storeMachine(value));
  return { client, view, scenario, expected, ready, failed, update };
}

test("Machine sync compares full fingerprints, marks pending updates and only offers uploads for download failures", limit, async t => {
  const { view, expected, ready, failed, update } = await machineSyncSettings(t, assert.fail);
  const status = () => find(view, ".machine-trp");
  assert.equal(status().title, expected);
  assert.equal(status().textContent, "trp 1.0.0");
  await update({ ...ready, trpVersion: expected.replace("123456789abc", "123456789abd") });
  assert.match(status().textContent!, /trp 1.0.0 · Update pending/);
  await update({ ...ready, trpVersion: "0.9.0", connection: "offline" });
  assert.match(status().textContent!, /trp 0.9.0 · Syncs on reconnect/);
  await update({ ...ready, address: { kind: "control" }, trpVersion: null });
  assert.equal(status().textContent, "trp 1.0.0");
  for (const message of ["trp upgrade failed: SHA-256 mismatch", "could not download trp-x86_64-apple-darwin.damaged"]) {
    await update({ ...failed, setup: { kind: "failed", message } });
    assert.ok(find(view, ".setup-banner", message));
    assert.ok(find(view, "button", /^Retry$/));
    assert.equal(all(view, "button", uploadLabel).length, 0);
  }
});

test("Machine sync does not promise a reconnect update for failed registration or missing hc identity", limit, async t => {
  const { view, failed, ready, update } = await machineSyncSettings(t, assert.fail);
  await update({ ...failed, connection: "offline", setup: { kind: "failed", message: "Registration failed" } });
  assert.equal(find(view, ".machine-trp").textContent, "trp 0.9.0");
  await update({ ...ready, trpVersion: "0.9.0", connection: "offline", hcMachineId: null });
  assert.equal(find(view, ".machine-trp").textContent, "trp 0.9.0");
});

for (const destination of ["another Machine", "Roles"]) {
  test("Machine sync keeps one upload and retries the original Machine after visiting " + destination, limit, async t => {
    let finish!: () => void;
    const uploads: string[] = [];
    const { scenario, view, failed, update } = await machineSyncSettings(t, target => {
      uploads.push(target);
      return new Promise<void>(resolve => { finish = resolve; });
    });
    await update(failed);
    await update({ ...failed, id: "machine:other", hcMachineId: "other", config: { name: "other", canSleep: true } });
    const switchMachine = destination === "another Machine";
    const leave = () => click(switchMachine ? find(view, ".host-tab", /^other/) : find(view, ".settings-nav-item", "Roles"));
    const back = () => click(switchMachine ? find(view, ".host-tab", /^worker/) : find(view, ".settings-nav-item", "Machines & Models"));
    const releaseCheck = scenario.control.hold("machine.check");
    scenario.control.handle("machine.check", () => failed);
    await click(find(view, "button", uploadLabel));
    await leave();
    if (switchMachine) assert.equal(find<HTMLButtonElement>(view, "button", uploadLabel).disabled, false);
    else assert.equal(view.querySelector(".machines-models"), null);
    await back();
    const upload = find<HTMLButtonElement>(view, ".setup-banner .btn-primary");
    assert.ok(upload.disabled, "Keep the upload locked across Machine tabs and Settings remounts");
    assert.equal(upload.textContent, "Uploading...");
    assert.ok(find<HTMLButtonElement>(view, "button", /^Retry$/).disabled);
    assert.ok(find<HTMLButtonElement>(view, "button", "Rescan").disabled);
    await click(upload);
    assert.deepEqual(uploads, [relayTarget]);
    assert.deepEqual(scenario.requests("machine.check"), []);
    await leave();
    await act(async () => finish());
    assert.deepEqual(scenario.requests("machine.check"), [{ id: failed.id }], "Retry the original Machine even while its panel is unmounted");
    await back();
    assert.ok(find<HTMLButtonElement>(view, "button", "Scanning...").disabled);
    assert.ok(find<HTMLButtonElement>(view, "button", uploadLabel).disabled);
    await act(async () => releaseCheck());
    assert.equal(find<HTMLButtonElement>(view, "button", uploadLabel).disabled, false);
  });
}

test("Machine sync retries only the original failed Machine when another upload finishes first", limit, async t => {
  const finish: Array<() => void> = [];
  const { scenario, view, failed, ready, update } = await machineSyncSettings(t,
    () => new Promise<void>(resolve => finish.push(resolve)));
  const other = { ...ready, id: "machine:other", hcMachineId: "other", config: { name: "other", canSleep: true } };
  scenario.control.handle("machine.check", () => ready);
  await update(failed);
  await update({ ...other, setup: failed.setup });
  await click(find(view, "button", uploadLabel));
  await click(find(view, ".host-tab", "other"));
  await click(find(view, "button", uploadLabel));
  assert.equal(finish.length, 2);
  await update(other);
  await act(async () => finish[1]());
  assert.deepEqual(scenario.requests("machine.check"), [], "Skip the Machine that already recovered");
  await act(async () => finish[0]());
  assert.deepEqual(scenario.requests("machine.check"), [{ id: failed.id }], "Keep the pending retry when switching Machine tabs");
});

test("Machine sync keeps the upload error after a domainChanged refresh during upload", limit, async t => {
  let interrupt!: () => void;
  const { client, view, ready, failed, update } = await machineSyncSettings(t,
    () => new Promise<void>((_, reject) => { interrupt = () => reject(Error("Upload interrupted")); }));
  const worker = () => client.store.getState().snapshot.machines.find(m => m.id === failed.id);
  await update(failed);
  await click(find(view, "button", uploadLabel));
  const before = worker();
  await update({ ...failed, hcVersion: "0.1.23" });
  assert.notStrictEqual(worker(), before);
  assert.equal(worker()?.setup.kind, "failed");
  await act(async () => interrupt());
  assert.equal(view.querySelector("[role=alert]")?.textContent, "Upload interrupted",
    "Keep the upload error for the same Machine ID after a snapshot refresh");
  await update(ready);
  assert.equal(view.querySelector("[role=alert]"), null);
});

test("Machine sync keeps the upload error when another Machine rescans", limit, async t => {
  const { scenario, view, ready, failed, update } = await machineSyncSettings(t, async () => { throw Error("Worker upload failed"); });
  const other: Machine = { ...ready, id: "machine:other", hcMachineId: "other", address: { kind: "ssh", host: "other" },
    config: { name: "other", canSleep: true } };
  await update(failed);
  await update(other);
  await click(find(view, "button", uploadLabel));
  assert.equal(find(view, "[role=alert]").textContent, "Worker upload failed");
  await click(find(view, ".host-tab", "other"));
  assert.equal(view.querySelector("[role=alert]"), null);
  await click(find(view, "button", "Rescan"));
  assert.deepEqual(scenario.requests("machine.check"), [{ id: other.id }]);
  await click(find(view, ".host-tab", "worker"));
  assert.equal(view.querySelector("[role=alert]")?.textContent, "Worker upload failed",
    "Only clear the error for the Machine being rescanned");
  await click(find(view, "button", /^Retry$/));
  assert.equal(view.querySelector("[role=alert]"), null);
});

test("Machine sync uploads before retry, reports errors and clears the failure after machine.check", limit, async t => {
  const targets: string[] = [];
  let done!: () => void;
  const { scenario, view, ready, failed, update } = await machineSyncSettings(t, async target => {
    targets.push(target);
    if (targets.length === 1) throw Error("Upload interrupted");
    return new Promise<void>(resolve => { done = resolve; });
  });
  scenario.control.handle("machine.check", () => { scenario.storeMachine(ready); return ready; });
  await update(failed);
  await click(find(view, "button", uploadLabel));
  assert.match(find(view, "[role=alert]").textContent!, /Upload interrupted/);
  await click(find(view, "button", uploadLabel));
  assert.ok(find<HTMLButtonElement>(view, "button", /Uploading/).disabled);
  assert.ok(find<HTMLButtonElement>(view, "button", /^Retry$/).disabled);
  assert.deepEqual(targets, [relayTarget, relayTarget]);
  assert.deepEqual(scenario.requests("machine.check"), []);
  await act(async () => done());
  await until(view, () => !view.querySelector(".setup-banner"));
  assert.deepEqual(scenario.requests("machine.check"), [{ id: ready.id }]);
  assert.equal(find(view, ".machine-trp").textContent, "trp 1.0.0");
});

test("Machine sync never retries against a reconnected control plane", limit, async t => {
  let done!: () => void;
  const { client, scenario, view, failed, update } = await machineSyncSettings(t,
    () => new Promise<void>(resolve => { done = resolve; }));
  await update(failed);
  await click(find(view, "button", uploadLabel));
  await act(async () => client.retryNow());
  await scenario.control.until(() => client.store.getState().status === "connected");
  await act(async () => done());
  assert.deepEqual(scenario.requests("machine.check"), []);
  assert.equal(all(view, "button", /Uploading/).length, 0);
});

test("Machines & Models isolates flagged tests, default tier toggles and variant removal", limit, async t => {
  const scenario = v2Scenario();
  const target = { machineId: sshWorker.id, cli: "codex" as const, model: "gpt", reasoning: "high" };
  const flags = ["-p", "acme-lab"];
  scenario.storeMachine({ ...sshWorker, cliHealth: [{ cli: "codex", versionStatus: "supported", login: "loggedIn",
    models: [{ model: target.model, levels: ["high"] }], profiles: ["acme-lab"] }] });
  scenario.storeProfile({ id: "default", config: { ...target, name: "Default", flags: [] } });
  scenario.storeProfile({ id: "work", config: { ...target, name: "Work", flags } });
  const { view } = await mountWorkspace(t, scenario);
  await click(find(view, "button[aria-label='Step 1: Machines & Models']"));
  const row = modelRow(view, target.model);
  await click(find(row, "button", /^high$/));
  assert.deepEqual(scenario.requests("cliProfile.delete"), [{ id: "default" }], "Only remove the unflagged tier");
  assert.equal(modelCheckbox(view, target.model).checked, false);
  await click(find(view, "button", /^Test selected/));
  assert.deepEqual(scenario.requests("machine.testModel"), [{ ...target, flags }]);
  const variant = find(view, ".variant-subrow");
  assert.ok(variant.querySelector(".verify-ok"));
  assert.equal(row.querySelector(".verify-ok"), null);
  await click(find(row, "button", /^Test$/));
  assert.deepEqual(scenario.requests("machine.testModel").at(-1), target);
  assert.equal(scenario.requests("cliProfile.create").length, 1);
  scenario.testResults.set("machine:ssh:codex:gpt:high", { ok: false, latencyMs: 4, detail: "Profile missing" });
  await click(find(variant, "button", /^Retest$/));
  assert.deepEqual(scenario.requests("machine.testModel").at(-1), { ...target, flags });
  assert.ok(find(variant, ".verify-fail", /Profile missing/));
  assert.ok(find(view, ".toast-item[role=alert]", "Verification failed: Profile missing"), "Report variant test failures like default models");
  assert.ok(row.querySelector(".verify-ok"));
  const remove = find(variant, "button[aria-label='Remove Work']");
  await click(remove);
  await click(find(document.body, ".confirm-dialog button", /^Cancel$/));
  assert.equal(scenario.requests("cliProfile.delete").length, 1);
  await click(remove);
  await click(find(document.body, ".confirm-dialog .btn-danger"));
  assert.deepEqual(scenario.requests("cliProfile.delete").at(-1), { id: "work" });
});

test("Machines & Models validates launch flags before RPC and locks a pending save until rejection", limit, async t => {
  const scenario = v2Scenario();
  scenario.storeMachine({ ...sshWorker, cliHealth: [{ cli: "claude", versionStatus: "supported", login: "loggedIn" }] });
  scenario.control.handle("cliProfile.create", () => { throw new FakeRpcError("Profile name taken", -32602); });
  const { view } = await mountWorkspace(t, scenario);
  const open = find(view, "button", /Add with flags/);
  await click(open);
  const dialog = find(view, ".cli-profile-editor");
  const model = find(dialog, "[data-validation-field=model]");
  const flags = find(dialog, "[data-validation-field=flags]");
  assert.equal(dialog.querySelector(".profile-presets"), null);
  await type(model, "  custom  ");
  for (const invalid of ['--label ""', '--label "unfinished', "--model=x", "-r=task"]) {
    await type(flags, invalid);
    assert.equal(flags.getAttribute("aria-invalid"), "true", invalid);
    await click(find(dialog, "button[type=submit]"));
    assert.ok(find(dialog, ".profile-errors a"));
    assert.equal(scenario.requests("cliProfile.create").length, 0);
  }
  await click(find(dialog, "[data-validation-field=levels] button", /^high$/));
  await click(find(dialog, "[data-validation-field=levels] button", /^CLI default$/));
  await type(flags, '--label "two words"');
  assert.equal(dialog.querySelector(".field-error"), null);
  const release = scenario.control.hold("cliProfile.create");
  const form = find(dialog, "form");
  await act(async () => {
    for (let i = 0; i < 2; i++) form.dispatchEvent(new page.Event("submit", { bubbles: true, cancelable: true }) as never);
  });
  assert.ok(find<HTMLButtonElement>(dialog, "button[type=submit]").disabled);
  await act(async () => release());
  assert.deepEqual(scenario.requests("cliProfile.create"), [{
    cli: "claude", model: "custom", machineId: sshWorker.id, flags: ["--label", "two words"], reasoning: null,
    name: "worker · custom (--label 'two words')",
  }]);
  assert.equal(find(dialog, ".profile-errors", /Profile name taken/), document.activeElement);
  assert.equal((flags as HTMLInputElement).value, '--label "two words"');
  await click(find(dialog, "button", /^Cancel$/));
  await click(open);
  assert.equal(find<HTMLInputElement>(view, "[data-validation-field=flags]").value, "");
  assert.equal(view.querySelector(".profile-errors"), null);
});

for (const action of ["create", "update"] as const) {
  test("CLI Profile rejects empty launch flags before " + action + " without a hidden default", limit, async t => {
    const scenario = v2Scenario();
    const target = { machineId: sshWorker.id, cli: "codex" as const, model: "gpt", reasoning: null };
    scenario.storeMachine({ ...sshWorker, cliHealth: [{ cli: "codex", versionStatus: "supported", login: "loggedIn",
      models: [{ model: target.model, levels: [] }], profiles: ["acme-lab"] }] });
    scenario.storeProfile({ id: "default", config: { ...target, name: "Default", flags: [] } });
    scenario.storeProfile({ id: "work", config: { ...target, name: "Work", flags: ["-p", "acme-lab"] } });
    scenario.control.handle("cliProfile.update", input => input);
    const { view } = await mountWorkspace(t, scenario);
    await click(find(view, "button[aria-label='Step 1: Machines & Models']"));
    await click(action === "create" ? find(view, "button", /Add with flags/) : find(view, ".variant-subrow button", /^Edit$/));
    const dialog = find(view, ".cli-profile-editor");
    const flags = find<HTMLInputElement>(dialog, "[data-validation-field=flags]");
    if (action === "create") await click(find(dialog, "button", "-p acme-lab"));
    assert.equal(flags.value, "-p acme-lab");
    if (action === "create") await click(find(dialog, "button", /^None$/));
    else await type(flags, "   ");
    const submit = find(dialog, "button[type=submit]");
    await act(async () => submit.focus());
    const focus: EventTarget[] = [];
    dialog.addEventListener("focusin", event => focus.push(event.target!));
    await click(submit);
    assert.deepEqual(scenario.requests(action === "create" ? "cliProfile.create" : "cliProfile.update"), [],
      "An empty flags submission must not create a hidden duplicate default CLI Profile");
    const summary = find(dialog, ".profile-errors[role=alert][tabindex='-1']");
    assert.equal(document.activeElement, summary);
    assert.ok(focus.length === 1 && focus[0] === summary, "Focus the summary directly without jumping to invalid fields first");
    const message = "Enter at least one launch flag.";
    const error = find(dialog, ".field-error", message);
    assert.ok(flags.getAttribute("aria-describedby")?.split(" ").includes(error.id));
    await click(find(summary, "a", message));
    assert.equal(document.activeElement, flags);
    await type(flags, "--verbose");
    assert.equal(dialog.querySelector(".profile-errors, .field-error"), null);
  });
}

test("CLI Profile discards pending edits when switching Machines or reconnecting", limit, async t => {
  const scenario = v2Scenario();
  scenario.storeMachine({ ...sshWorker, cliHealth: [{ cli: "codex", versionStatus: "supported", login: "loggedIn",
    models: [{ model: "gpt", levels: [] }], profiles: ["acme-lab"] }] });
  scenario.storeMachine({ ...sshWorker, id: "machine:other", config: { name: "other", canSleep: false } });
  scenario.control.handle("cliProfile.create", () => { throw new FakeRpcError("Old save failed", -32602); });
  const { client, view } = await mountWorkspace(t, scenario);
  const open = () => click(find(view, "button", /Add with flags/));
  await open();
  await click(find(view, ".host-tab", "other"));
  await click(find(view, ".host-tab", "worker"));
  assert.equal(view.querySelectorAll(".cli-profile-editor").length, 0, "Do not reopen discarded drafts when returning to a Machine");
  await open();
  await click(find(view, ".profile-presets button", "-p acme-lab"));
  const release = scenario.control.hold("cliProfile.create");
  await click(find(view, ".cli-profile-editor button[type=submit]"));
  assert.equal(scenario.requests("cliProfile.create").length, 1);
  const info = client.store.getState().controlInfo!;
  await act(async () => client.store.setState({ controlInfo: { ...info } }));
  assert.equal(view.querySelectorAll(".cli-profile-editor").length, 0, "Discard drafts from a previous control connection");
  await open();
  await act(async () => release());
  assert.ok(find(view, ".cli-profile-editor"));
  assert.equal(view.querySelector(".profile-errors"), null, "Ignore late failures from an unmounted editor");
});

function multiLevelScenario(scanned: string[] = ["dev", "qa"]) {
  const scenario = v2Scenario();
  scenario.storeMachine({ ...sshWorker, cliHealth: [{ cli: "codex", versionStatus: "supported", login: "loggedIn",
    models: [{ model: "gpt", levels: ["low", "medium", "high", "xhigh", "max", "ultra"] }], profiles: scanned }] });
  return scenario;
}

const devProfile = { cli: "codex" as const, machineId: sshWorker.id, model: "gpt", flags: ["-p", "dev"] };
const editorLevels = "[data-validation-field=levels] button";

test("CLI Profile thinking levels show scan sources, validate selection, and update matching IDs on add", limit, async t => {
  const scenario = multiLevelScenario();
  const { view } = await mountWorkspace(t, scenario);
  const badge = find(view, ".cli-head-left .badge-cyan", "~/.codex: dev, qa");
  assert.equal(badge.title, "Auto-scanned from ~/.codex/*.config.toml on worker: dev.config.toml, qa.config.toml");
  const open = () => click(find(view, "button", /Add with flags/));
  await open();
  const editor = find(view, ".cli-profile-editor");
  assert.ok(find(editor, ".field-label-aux", "Scanned from ~/.codex/*.config.toml on worker"));
  const preset = find(editor, ".profile-presets button", "-p dev");
  assert.equal(preset.title, "From ~/.codex/dev.config.toml on worker");
  const flags = find<HTMLInputElement>(editor, "[data-validation-field=flags]");
  assert.equal(flags.value, "");
  assert.equal(flags.placeholder, "e.g. -p my-profile --sandbox workspace-write",
    "Keep the Codex launch example generic even when scanned profiles are available");
  await type(flags, "--verbose");
  await click(preset);
  assert.equal(flags.value, "-p dev --verbose");
  await click(find(editor, ".profile-presets button", "None"));
  assert.equal(flags.value, "--verbose");
  await type(flags, "-p dev");
  await click(find(editor, "button", "Select all"));
  assert.equal(all(editor, editorLevels + "[aria-pressed=true]").length, 6);
  await click(find(editor, "button", "Reset"));
  await click(find(editor, editorLevels, /^high$/));
  await click(find(editor, "button[type=submit]", "Add (0)"));
  assert.deepEqual(scenario.requests("cliProfile.create"), []);
  const summary = find(editor, ".profile-errors[role=alert]");
  assert.equal(document.activeElement, summary);
  await click(find(summary, "a", "Select at least one thinking level."));
  const group = find(editor, "[data-validation-field=levels]");
  assert.equal(document.activeElement, group);
  assert.equal(group.hasAttribute("aria-invalid"), false, "Use form.target for the non-input thinking levels group");
  assert.equal(group.getAttribute("aria-describedby"), find(editor, ".field-error", "Select at least one thinking level.").id,
    "Keep the validation error associated with the thinking levels group");
  await click(find(editor, editorLevels, "profile default"));
  await click(find(editor, editorLevels, "ultra"));
  assert.ok(find(editor, ".modal-foot", "Will save 2 CLI Profiles"));
  assert.match(find(editor, "pre").textContent!, /model_reasoning_effort="ultra"/);
  await click(find(editor, ".command-context button", "default"));
  assert.doesNotMatch(find(editor, "pre").textContent!, /model_reasoning_effort/);
  await click(find(editor, "button[type=submit]", "Add (2)"));
  assert.deepEqual(scenario.requests("cliProfile.create"), [
    { ...devProfile, reasoning: null, name: "worker · gpt (dev)" },
    { ...devProfile, reasoning: "ultra", name: "worker · gpt · ultra (dev)" },
  ]);
  assert.equal(find(view, ".variant-subrow").querySelector(".variant-name"), null);
  await open();
  await click(find(view, ".profile-presets button", "-p dev"));
  await click(find(view, editorLevels, /^high$/));
  await click(find(view, editorLevels, "ultra"));
  await click(find(view, ".cli-profile-editor button[type=submit]"));
  assert.equal(scenario.requests("cliProfile.create").length, 2, "Reuse exact keys instead of adding a duplicate");
  assert.deepEqual(scenario.requests("cliProfile.update"), [{ id: "cli-profile:new2",
    config: { ...devProfile, reasoning: "ultra", name: "worker · gpt · ultra (dev)" } }]);
  assert.deepEqual(scenario.requests("cliProfile.delete"), []);
});

test("CLI Profile thinking levels group, preserve bound IDs on edit and confirm last or whole group removal", limit, async t => {
  const scenario = multiLevelScenario([]);
  for (const tier of ["high", "custom", "low"]) {
    scenario.storeProfile({ id: "bound-" + tier, config: { ...devProfile, name: "Lab · " + tier, reasoning: tier } });
  }
  scenario.storeProfile({ id: "plain", config: { ...devProfile, name: "Default", flags: [], reasoning: "high" } });
  const { view } = await mountWorkspace(t, scenario);
  await click(find(view, "button[aria-label='Step 1: Machines & Models']"));
  assert.equal(view.querySelector(".cli-head-left .badge-cyan"), null);
  const row = () => find(view, ".variant-subrow");
  assert.equal(find(row(), ".variant-name").textContent, "Lab");
  await click(modelCheckbox(view, "gpt"));
  assert.deepEqual(scenario.requests("cliProfile.delete"), [{ id: "plain" }]);
  await click(find(row(), "button", /^Edit$/));
  const editor = find(view, ".cli-profile-editor");
  assert.equal(editor.querySelector(".profile-presets"), null);
  assert.equal(find<HTMLInputElement>(editor, ".grid-2 input").value, "Lab");
  assert.deepEqual(all(editor, editorLevels + "[aria-pressed=true]").map(el => el.textContent), ["low", "high", "custom"]);
  await type(find(editor, ".grid-2 input"), "Fast");
  await click(find(editor, "button", "Custom ID"));
  await type(find(editor, "[data-validation-field=model]"), "gpt-next");
  assert.deepEqual(all(editor, editorLevels + "[aria-pressed=true]").map(el => el.textContent), ["low", "high", "custom"]);
  await type(find(editor, "[data-validation-field=flags]"), "-p qa");
  await click(find(editor, editorLevels, /^low$/));
  await click(find(editor, editorLevels, "ultra"));
  await click(find(editor, "button", "Save changes (3)"));
  const qa = { ...devProfile, model: "gpt-next", flags: ["-p", "qa"] };
  assert.deepEqual(scenario.requests("cliProfile.update"), ["high", "custom"].map(reasoning => ({
    id: "bound-" + reasoning, config: { ...qa, name: "Fast · " + reasoning, reasoning },
  })));
  assert.deepEqual(scenario.requests("cliProfile.create"), [{ ...qa, name: "Fast · ultra", reasoning: "ultra" }]);
  assert.deepEqual(scenario.requests("cliProfile.delete").at(-1), { id: "bound-low" });
  await click(find(row(), "button", /^Test$/));
  assert.deepEqual(scenario.requests("machine.testModel"), [{ ...qa, reasoning: "ultra" }]);
  const toggle = (text: RegExp) => click(find(row(), ".model-tier", text));
  await toggle(/^default$/);
  assert.deepEqual(scenario.requests("cliProfile.create").at(-1), { ...qa, name: "Fast · default", reasoning: null });
  await toggle(/^high$/);
  assert.deepEqual(scenario.requests("cliProfile.delete").at(-1), { id: "bound-high" });
  await click(find(row(), "button[aria-label='Remove Fast']"));
  assert.match(confirmationDialog().textContent!, /Remove 3 CLI Profiles/);
  await answerConfirmation(false);
  assert.equal(scenario.profiles.size, 3);
  await toggle(/^custom$/);
  await toggle(/^default$/);
  await toggle(/^ultra$/);
  assert.match(confirmationDialog().textContent!, /Remove 1 CLI Profile/);
  await answerConfirmation(false);
  assert.equal(scenario.profiles.size, 1);
  await toggle(/^ultra$/);
  await answerConfirmation(true);
  assert.equal(scenario.profiles.size, 0);
  assert.equal(view.querySelector(".variant-subrow"), null);
});

test("CLI Profile thinking levels retry partial saves without duplicates and delete the whole confirmed group", limit, async t => {
  const scenario = multiLevelScenario();
  let attempt = 0;
  scenario.control.handle("cliProfile.create", config => {
    if (++attempt === 2) throw new FakeRpcError("Worker unavailable", -32602);
    const profile = { id: "saved-" + attempt, config };
    scenario.storeProfile(profile);
    return profile;
  });
  const { view } = await mountWorkspace(t, scenario);
  await click(find(view, "button", /Add with flags/));
  const editor = find(view, ".cli-profile-editor");
  await click(find(editor, ".profile-presets button", "-p dev"));
  await click(find(editor, editorLevels, /^low$/));
  const submit = find(editor, "button[type=submit]");
  await click(submit);
  assert.equal(document.activeElement, find(editor, ".profile-errors", /Saved 1 .*Worker unavailable/));
  assert.equal(scenario.profiles.size, 1);
  assert.equal(all(editor, editorLevels + "[aria-pressed=true]").length, 2);
  await click(submit);
  assert.equal(scenario.profiles.size, 2);
  assert.equal(scenario.requests("cliProfile.create").length, 3);
  assert.equal(view.querySelector(".cli-profile-editor"), null);
  await click(find(view, ".variant-subrow button[aria-label^=Remove]"));
  assert.match(confirmationDialog().textContent!, /Remove 2 CLI Profiles/);
  await answerConfirmation(true);
  assert.equal(scenario.profiles.size, 0);
});

test("CLI Profile thinking levels map Antigravity suffixes and hide empty groups on plain models", limit, async t => {
  const scenario = v2Scenario();
  scenario.storeMachine({ ...sshWorker, cliHealth: [{ cli: "agy", versionStatus: "supported", login: "loggedIn",
    models: ["gemini-low", "gemini-high", "plain"].map(model => ({ model, levels: [] })) }] });
  const { view } = await mountWorkspace(t, scenario);
  for (const model of ["gemini", "plain"]) {
    await click(find(modelRow(view, model), "button", "Flags"));
    const editor = find(view, ".cli-profile-editor");
    await type(find(editor, "[data-validation-field=flags]"), "--verbose");
    if (model === "gemini") {
      assert.deepEqual(all(editor, editorLevels).map(el => el.textContent), ["low", "high"]);
      await click(find(editor, editorLevels, "low"));
      assert.match(find(editor, "pre").textContent!, /--model gemini-low/);
    } else assert.equal(editor.querySelector("[data-validation-field=levels]"), null);
    await click(find(editor, "button[type=submit]"));
  }
  assert.deepEqual(scenario.requests("cliProfile.create"), ["gemini-high", "gemini-low", "plain"].map(model => ({
    machineId: sshWorker.id, cli: "agy", model, name: "worker · " + model + " (--verbose)", reasoning: null, flags: ["--verbose"],
  })));
  assert.equal(all(view, ".variant-subrow").length, 2);
});

test("CLI Profile thinking levels stop pending batch writes on a control change", limit, async t => {
  const scenario = multiLevelScenario();
  for (const reasoning of ["low", "high"]) {
    scenario.storeProfile({ id: reasoning, config: { ...devProfile, name: "Work · " + reasoning, reasoning } });
  }
  const { client, view } = await mountWorkspace(t, scenario);
  await click(find(view, "button[aria-label='Step 1: Machines & Models']"));
  await click(find(view, ".variant-subrow button", /^Edit$/));
  const editor = find(view, ".cli-profile-editor");
  await click(find(editor, editorLevels, /^low$/));
  await click(find(editor, editorLevels, /^ultra$/));
  const release = scenario.control.hold("cliProfile.update");
  await click(find(editor, "[type=submit]"));
  assert.equal(scenario.requests("cliProfile.update").length, 1);
  assert.ok(find<HTMLButtonElement>(editor, "button[aria-label=Close]").disabled);
  const info = client.store.getState().controlInfo!;
  await act(async () => client.store.setState({ controlInfo: { ...info } }));
  assert.equal(view.querySelector(".cli-profile-editor"), null);
  await act(async () => release());
  assert.deepEqual(scenario.requests("cliProfile.create"), [], "Do not create on a replacement control connection");
  assert.deepEqual(scenario.requests("cliProfile.delete"), [], "Do not remove a bound profile after the editor unmounts");
});

test("CLI Profile thinking levels report an external tier conflict before writing and allow retry", limit, async t => {
  const scenario = multiLevelScenario();
  scenario.storeProfile({ id: "dev", config: { ...devProfile, reasoning: "high", name: "Lab" } });
  const other = { id: "qa", config: { ...devProfile, flags: ["-p", "qa"], reasoning: "xhigh", name: "QA" } };
  scenario.storeProfile(other);
  const { view } = await mountWorkspace(t, scenario);
  await click(find(view, "button[aria-label='Step 1: Machines & Models']"));
  await click(find(find(view, ".variant-subrow", "-p dev"), "button", /^Edit$/));
  const editor = find(view, ".cli-profile-editor");
  await click(find(editor, ".profile-presets button", "-p qa"));
  await click(find(editor, editorLevels, /^xhigh$/));
  const submit = find(editor, "button[type=submit]");
  await click(submit);
  for (const method of ["cliProfile.update", "cliProfile.create", "cliProfile.delete"]) {
    assert.deepEqual(scenario.requests(method), [], "Resolve all group conflicts before sending " + method);
  }
  assert.equal(document.activeElement, find(editor, ".profile-errors", /already uses these flags at xhigh/));
  await click(find(editor, ".profile-presets button", "-p dev"));
  await click(submit);
  assert.equal(view.querySelector(".cli-profile-editor"), null);
  assert.deepEqual(scenario.profiles.get("qa"), other);
  assert.equal(scenario.profiles.get("dev")?.config.name, "Lab · high");
  assert.deepEqual(scenario.requests("cliProfile.create"), [{ ...devProfile, reasoning: "xhigh", name: "Lab · xhigh" }]);
});

test("CLI Profile thinking levels save a literal Antigravity Custom ID without a keystroke", limit, async t => {
  const scenario = v2Scenario();
  scenario.storeMachine({ ...sshWorker, cliHealth: [{ cli: "agy", versionStatus: "supported", login: "loggedIn",
    models: ["gemini-low", "gemini-high"].map(model => ({ model, levels: [] })) }] });
  const { view } = await mountWorkspace(t, scenario);
  await click(find(modelRow(view, "gemini"), "button", "Flags"));
  const editor = find(view, ".cli-profile-editor");
  assert.equal(find(editor, editorLevels + "[aria-pressed=true]").textContent, "high");
  await type(find(editor, "[data-validation-field=flags]"), "--verbose");
  await click(find(editor, "button", "Custom ID"));
  const id = find<HTMLInputElement>(editor, "input[data-validation-field=model]").value;
  assert.equal(id, "gemini");
  assert.equal(all(editor, "[data-validation-field=levels]").length, 0, "Reset suffixTiers when switching to Custom ID");
  await click(find(editor, "button[type=submit]"));
  assert.deepEqual(scenario.requests("cliProfile.create"), [{
    machineId: sshWorker.id, cli: "agy", model: id, name: "worker · gemini (--verbose)", reasoning: null, flags: ["--verbose"],
  }], "Save the literal ID displayed in Custom ID without appending a suffix");
});

async function mountVariantGroup(t: TestContext, tiers: (string | null)[] = ["low", "high"]) {
  const scenario = multiLevelScenario();
  tiers.forEach((reasoning, index) => scenario.storeProfile({ id: "tier-" + index, config: { ...devProfile, reasoning, name: "Lab" } }));
  const { view, client } = await mountWorkspace(t, scenario);
  await click(find(view, "button[aria-label='Step 1: Machines & Models']"));
  const row = find(view, ".variant-subrow");
  const switchControl = () => act(async () => client.store.setState({ controlInfo: { ...client.store.getState().controlInfo! } }));
  return { scenario, view, row, switchControl };
}

test("CLI Profile thinking levels sort and deduplicate command preview tabs", limit, async t => {
  const { row } = await mountVariantGroup(t, ["ultra", "xhigh", "high", "max", null, "medium", "low", "high"]);
  await click(find(row, ".flag-chip"));
  assert.deepEqual(all(row, ".command-context button").map(el => el.textContent),
    ["default", "low", "medium", "high", "xhigh", "max", "ultra"], "Show each level once in the standard order");
});

test("CLI Profile thinking levels hide the preview switcher for duplicate IDs at one level", limit, async t => {
  const { row } = await mountVariantGroup(t, ["high", "high"]);
  await click(find(row, ".flag-chip"));
  assert.ok(find(row, ".command-preview pre"));
  assert.equal(all(row, ".command-context .model-tiers").length, 0, "Count distinct preview levels before showing tabs");
});

test("CLI Profile thinking levels ignore a group removal confirmed after switching controls", limit, async t => {
  const { scenario, row, switchControl } = await mountVariantGroup(t);
  await click(find(row, "button[aria-label='Remove Lab']"));
  assert.match(confirmationDialog().textContent!, /Remove 2 CLI Profiles/);
  await switchControl();
  const start = scenario.control.requests.length;
  await answerConfirmation(true);
  assert.deepEqual(scenario.control.requests.slice(start).map(call => call.method).filter(method => method.startsWith("cliProfile.")), [],
    "Check controlInfo before listing or deleting profiles on a replacement control connection");
  assert.equal(scenario.profiles.size, 2);
});

test("CLI Profile thinking levels hold the row lock during confirmed group removal", limit, async t => {
  const { scenario, row, view } = await mountVariantGroup(t);
  await click(find(row, "button[aria-label='Remove Lab']"));
  const release = scenario.control.hold("cliProfile.list");
  await answerConfirmation(true);
  const locked = find<HTMLButtonElement>(row, ".model-tier", "low").disabled;
  const testDisabled = find<HTMLButtonElement>(view, "button", /^Test selected/).disabled;
  await act(async () => release());
  assert.ok(locked && testDisabled, "Lock the variant row and batch test until the group removal completes");
  assert.equal(scenario.profiles.size, 0);
});

test("CLI Profile thinking levels skip externally removed IDs until their delayed events arrive", limit, async t => {
  const { scenario, row, view } = await mountVariantGroup(t);
  scenario.profiles.delete("tier-0");
  scenario.control.handle("cliProfile.delete", () => { throw new FakeRpcError("Profile already deleted", -32602); });
  const lists = scenario.requests("cliProfile.list").length;
  await click(find(row, ".model-tier", /^low$/));
  assert.deepEqual(scenario.requests("cliProfile.delete"), [], "Filter externally removed IDs using the latest profile list before deleting");
  assert.equal(scenario.requests("cliProfile.list").length, lists + 1);
  assert.equal(view.querySelector(".inline-alert[role=alert]"), null);
  await act(async () => scenario.control.emit({ kind: "domainChanged", change: { operation: "delete", key: {
    resource: "cliProfile", id: "tier-0",
  } } }));
  assert.equal(find(row, ".model-tier", /^low$/).getAttribute("aria-pressed"), "false");
  assert.equal(find(row, ".model-tier", /^high$/).getAttribute("aria-pressed"), "true");
  assert.equal(scenario.profiles.size, 1);
});

test("CLI Profile thinking levels ignore late row errors from the previous control connection", limit, async t => {
  const { scenario, row, view, switchControl } = await mountVariantGroup(t);
  scenario.control.handle("cliProfile.list", () => { throw new FakeRpcError("Old list failed", -32603); });
  const release = scenario.control.hold("cliProfile.list");
  const level = find<HTMLButtonElement>(row, ".model-tier", /^xhigh$/);
  await click(level);
  assert.ok(level.disabled);
  await switchControl();
  await act(async () => release());
  assert.equal(all(view, ".inline-alert", /Old list failed/).length, 0, "Ignore stale row errors after controlInfo changes");
  assert.equal(level.disabled, false, "Release the row lock even after a stale request fails");
});

test("CLI Profile thinking levels still reuse matching IDs when retrying a partially completed add", limit, async t => {
  const scenario = multiLevelScenario();
  scenario.storeProfile({ id: "existing", config: { ...devProfile, reasoning: "high", name: "Lab" } });
  let attempt = 0;
  scenario.control.handle("cliProfile.create", config => {
    if (++attempt === 2) throw new FakeRpcError("Worker unavailable", -32602);
    const created = { id: "added-" + attempt, config };
    scenario.storeProfile(created);
    return created;
  });
  const { view } = await mountWorkspace(t, scenario);
  await click(find(view, "button[aria-label='Step 1: Machines & Models']"));
  await click(find(view, "button", /Add with flags/));
  const editor = find(view, ".cli-profile-editor");
  await click(find(editor, ".profile-presets button", "-p dev"));
  await click(find(editor, editorLevels, /^low$/));
  await click(find(editor, editorLevels, /^ultra$/));
  const submit = find(editor, "button[type=submit]");
  await click(submit);
  assert.ok(find(editor, ".profile-errors", /Worker unavailable/));
  await click(submit);
  assert.equal(all(view, ".cli-profile-editor").length, 0, "Retry an add as an add even after creating one tier");
  assert.deepEqual([...scenario.profiles.keys()], ["existing", "added-1", "added-3"]);
});

test("Machines & Models appends launch flags in custom-named variant test toasts and shared model removal confirmations", limit, async t => {
  const scenario = multiLevelScenario();
  scenario.storeProject({
    id: "project:a", hostingAccess: "unsupported",
    config: { name: "Alpha", primaryMachineId: sshWorker.id, repositories: [{ machineId: sshWorker.id, path: "/srv/alpha" }] },
  });
  scenario.storeProfile({
    id: "variant:work",
    config: { ...devProfile, name: "Work · max", reasoning: "high", flags: ["-p", "custom"] },
  });
  scenario.storeProfile({
    id: "cli:shared-flagged",
    config: { name: "Shared Lab", model: "shared-model", cli: "codex", flags: ["--verbose"] },
  });
  scenario.control.handle("machine.testModel", () => ({ ok: true, latencyMs: 42 }));
  const { view } = await mountWorkspace(t, scenario);
  await click(find(view, "button.settings-trigger", "Settings"));
  await click(find(view, "aside[aria-label='Settings navigation'] .settings-nav-item", "Machines & Models"));

  const variantRow = find(view, ".variant-subrow", "-p custom");
  await click(find(variantRow, "button", /^Test$/));
  await until(view, () => Boolean(view.querySelector(".toast-item")));
  assert.equal(find(view, ".toast-item").textContent, "Verified Work · max · -p custom (42ms)");

  const sharedRow = find(view, ".settings-row", "shared-model");
  await click(find(sharedRow, "button", /^Remove$/));
  assert.ok(confirmationDialog().textContent?.includes('Remove "Shared Lab · --verbose" from the shared model list?'));
  await answerConfirmation(false);
});

function plainScenario() {
  const scenario = v2Scenario();
  scenario.storeMachine(sshWorker);
  scenario.storeMachine({ ...sshWorker, id: "machine:source", hcMachineId: "alias", address: { kind: "control" }, config: { name: "Source", canSleep: false } });
  for (const [id, machineId, model, reasoning] of [
    ["worker-high", sshWorker.id, "gpt", "high"],
    ["source-low", "machine:source", "gpt", "low"],
    ["source-high", "machine:alias", "gpt", "high"],
  ]) scenario.storeProfile({ id, config: { name: id, cli: "codex", flags: [], machineId, model, reasoning } });
  scenario.storeRole({ id: "role:rd", config: { name: "RD", instructions: "" } });
  return scenario;
}

test("Plain folder keeps locked models visible, explains rejected clicks and allows Git selection", limit, async t => {
  const scenario = plainScenario();
  scenario.control.handle("project.probeDirectory", ({ path }) => ({ exists: true, kind: path === "/git" ? "git" : "plain" }));
  const { view } = await mountWorkspace(t, scenario);
  const dialog = find(view, "dialog.ob-dialog[open]");
  const folder = find(dialog, "#project-folder-input");
  await type(folder, "/notes");
  await until(view, () => dialog.textContent!.includes("Plain folder mode"));
  const manager = find(dialog, "button[aria-label='Manager model']");
  const original = manager.textContent;
  await click(manager);
  const group = find(dialog, "[role='group'][aria-label='worker']");
  assert.match(group.textContent!, /Requires Git/);
  assert.match(group.textContent!, /Plain folder on Source cannot run on worker\./);
  const locked = find(group, "[role='option'][aria-disabled='true']");
  assert.ok(locked.querySelector("svg"));
  assert.equal(dialog.querySelectorAll("[role='option']:not([aria-disabled='true'])").length, 2);
  await click(locked);
  assert.equal(manager.textContent, original);
  assert.equal(manager.getAttribute("aria-expanded"), "true");
  assert.match(find(group, "[role='status']").textContent!, /Git/);
  await click(manager);
  await type(folder, "/git");
  await until(view, () => dialog.textContent!.includes("Git repository detected"));
  await click(manager);
  assert.equal(dialog.querySelectorAll("[role='option'][aria-disabled='true']").length, 0);
  await click(find(dialog, "[role='group'][aria-label='worker'] [role='option']"));
  assert.match(manager.textContent!, /worker/);
});

test("Plain folder aligns Manager and selected Roles by model and tier on probe and source change", limit, async t => {
  const scenario = plainScenario();
  const { view } = await mountWorkspace(t, scenario);
  const dialog = find(view, "dialog.ob-dialog[open]");
  const manager = find(dialog, "button[aria-label='Manager model']");
  assert.match(manager.textContent!, /Source/);
  await click(find(dialog, ".role-toggle", "RD"));
  const rd = find(dialog, "button[aria-label='RD model']");
  for (const trigger of [manager, rd]) {
    await click(trigger);
    await click(find(dialog, "[role='group'][aria-label='worker'] [role='option']"));
  }
  await type(find(dialog, "#project-folder-input"), "/notes");
  await until(view, () => dialog.textContent!.includes("Plain folder mode"));
  for (const trigger of [manager, rd]) assert.match(trigger.textContent!, /high.*Source/);
  assert.match(dialog.textContent!, /Locked to Source/);
  const dismiss = () => find<HTMLButtonElement>(dialog, "button[aria-label='Dismiss alignment notice']");
  await click(dismiss());
  assert.equal(dismiss().closest("[role='status']")?.getAttribute("aria-hidden"), "true");
  assert.equal(dismiss().disabled, true);
  await type(find(dialog, "#run-machine-select"), sshWorker.id);
  assert.equal(dismiss().disabled, false);
  for (const trigger of [manager, rd]) assert.match(trigger.textContent!, /high.*worker/);
  await click(find(dialog, "button", "Create & Start Chat"));
  await until(view, () => scenario.requests("session.create").length === 1);
  assert.deepEqual([...scenario.managers.values()][0].config.cliOrder, ["worker-high"]);
  assert.deepEqual([...scenario.teams.values()][0].config.roles[0].cliOrder, ["worker-high"]);
});

test("Plain folder blocks both submit paths without a source model and recovers when one is enabled", limit, async t => {
  const scenario = plainScenario();
  const { view, client } = await mountWorkspace(t, scenario);
  const dialog = find(view, "dialog.ob-dialog[open]");
  await type(find(dialog, "#project-folder-input"), "/notes");
  await until(view, () => dialog.textContent!.includes("Plain folder mode"));
  const snapshot = client.store.getState().snapshot;
  const draft = { ...initialProjectDraft(snapshot), dirPath: "/notes", useDefaultManagerModel: false, managerModelId: "worker-high" };
  await assert.rejects(submitCreateProject(client, snapshot, null, draft), /Cross-Machine/);
  await assert.rejects(submitCreateProject(client, snapshot, null, { ...draft, managerModelId: "source-low",
    teamMembers: [{ roleId: "role:rd", modelId: "worker-high", count: 0 }] }), /Cross-Machine/);
  await act(async () => {
    for (const id of ["source-low", "source-high"]) await client.call("cliProfile.delete", { id });
  });
  const submit = find<HTMLButtonElement>(dialog, "button", "Create & Start Chat");
  assert.equal(submit.disabled, true);
  assert.match(dialog.textContent!, /No models enabled on Source/);
  assert.ok(find(dialog, "button", "Configure models"));
  const latest = client.store.getState().snapshot;
  await assert.rejects(submitCreateProject(client, latest, null, draft), /Machines & Models/);
  assert.deepEqual(scenario.requests("project.create"), []);
  await act(async () => scenario.storeProfile({ id: "generic", config: { cli: "codex", name: "Generic", model: "any", flags: [] } }));
  assert.equal(submit.disabled, false);
  await click(submit);
  await until(view, () => scenario.requests("session.create").length === 1);
  assert.deepEqual([...scenario.managers.values()][0].config.cliOrder, ["generic"]);
});

test("Plain folder explains a matched global Role default without changing the global setting", limit, async t => {
  const scenario = plainScenario();
  const defaults = { "role:rd": "worker-high" };
  const { view } = await mountWorkspace(t, scenario, undefined, undefined, defaults);
  const dialog = find(view, "dialog.ob-dialog[open]");
  await type(find(dialog, "#project-folder-input"), "/notes");
  await until(view, () => dialog.textContent!.includes("Plain folder mode"));
  await click(find(dialog, ".role-toggle", "RD"));
  const row = find(dialog, ".project-team-role");
  assert.match(row.textContent!, /Global default.*worker.*matched.*Source/);
  const trigger = find(row, "button[aria-label='RD model']");
  assert.match(trigger.textContent!, /high.*Source/);
  await click(trigger);
  await click(find(dialog, "[role='option']", "source-low"));
  assert.doesNotMatch(row.textContent!, /Global default/);
  assert.deepEqual(JSON.parse(page.localStorage.getItem("troupe.roleDefaultModels")!), defaults);
});

test("Plain folder settings block saving legacy Manager and Role fallback orders until aligned", limit, async t => {
  const { scenario, project, manager, member, team, deep, fast, spare } = projectSettingsScenario();
  scenario.storeProject({ ...project, directoryKind: "plain" });
  scenario.control.handle("project.update", ({ config }) => ({ ...project, directoryKind: "plain", config }));
  scenario.storeManager({ ...manager, config: { ...manager.config, cliOrder: [deep.id, spare.id] } });
  const { dialog, tab, save } = await openProjectSettings(t, scenario);
  const submit = find<HTMLButtonElement>(dialog, "button", "Save changes");
  assert.equal(submit.disabled, true);
  await type(find(dialog, "input[name='name']"), "Local");
  await save();
  assert.deepEqual(scenario.requests("project.update"), []);
  assert.match(find(dialog, "[role='alert']").textContent!, /Manager.*Team/);
  const trigger = find(dialog, "button[aria-label='Manager model']");
  assert.equal(trigger.getAttribute("aria-invalid"), "true");
  await click(trigger);
  await click(find(dialog, "[role='option'][aria-disabled=true]"));
  await click(trigger);
  await click(find(dialog, "button", "Align models to worker"));
  assert.equal(submit.disabled, false);
  await tab("Team & roles");
  const reviewer = find(dialog, "button[aria-label='Reviewer model']");
  await click(reviewer);
  assert.match(find(dialog, "[role='option'][aria-disabled=true]").textContent!, /deep-model/);
  await click(reviewer);
  await save();
  assert.deepEqual(scenario.requests("team.update"), [{ id: team.id, config: { ...team.config,
    roles: [{ ...member, cliOrder: [fast.id, spare.id] }] } }]);
  assert.deepEqual(scenario.requests("manager.update"), [{ id: manager.id, config: { ...manager.config, cliOrder: [fast.id, spare.id] } }]);
});

function plainRecoveryScenario() {
  const { scenario, session, project, team, deep, fast } = roleConfigScenario();
  const match = { id: "profile:match", config: { ...deep.config, machineId: "machine:primary" } };
  scenario.storeProfile(match);
  scenario.storeProject({ ...project, directoryKind: "plain" });
  const manager: Manager = { id: session.managerId, projectId: project.id, config: {
    name: "Manager", defaultTeamId: team.id, cliOrder: [deep.id, fast.id], scope: "Review", handbook: "Read first",
  } };
  scenario.storeManager(manager);
  const blocked = session.update({ currentProfileId: deep.id, managerMachineId: "machine:remote", managerTerminal: null,
    conversationState: { kind: "stopped" }, managerState: { kind: "known", activity: { kind: "blocked", reason: "error",
      message: "Startup failed: Cross-Machine execution requires a Git repository", actions: ["relaunch"] } } });
  scenario.storeSession(blocked);
  return { scenario, session, blocked, match, manager, fast, deep, project };
}

test("Plain folder Chat locks both switchers and updates the Manager before relaunching with the nearest model", limit, async t => {
  const { scenario, blocked, match, manager, fast } = plainRecoveryScenario();
  const { view } = await mountWorkspace(t, scenario);
  assert.doesNotMatch(view.textContent!, /Relaunch Manager/);
  const card = find(view, "[aria-label='Recover Manager']");
  assert.match(find(card, "button[aria-label='Recovery model']").textContent!, /deep-model.*worker/);
  assert.equal(find<HTMLInputElement>(card, "input[type=checkbox]").checked, true);
  for (const label of ["Switch CLI Profile for Manager", "Manager model", "Recovery model"]) {
    const trigger = find(view, "button[aria-label='" + label + "']");
    await click(trigger);
    const list = find(document.body, "[role='listbox'][aria-label='" + label + "']");
    const locked = find(list, "[role='option'][aria-disabled=true]");
    await click(locked);
    assert.equal(trigger.getAttribute("aria-expanded"), "true");
    await click(trigger);
  }
  assert.deepEqual(scenario.requests("cliProfile.switch"), []);
  const release = scenario.control.hold("manager.update");
  const recover = find<HTMLButtonElement>(card, "button", "Switch to worker & Relaunch");
  await click(recover);
  assert.equal(recover.disabled, true);
  assert.deepEqual(scenario.requests("manager.update"), [{ id: manager.id, config: { ...manager.config, cliOrder: [match.id, fast.id] } }]);
  assert.deepEqual(scenario.requests("cliProfile.switch"), []);
  await act(async () => release());
  await until(view, () => scenario.requests("cliProfile.switch").length > 0);
  assert.deepEqual(scenario.requests("cliProfile.switch"), [{ target: { kind: "manager", sessionId: blocked.id }, profileId: match.id }]);
  assert.deepEqual(scenario.requests("session.relaunch"), []);
});

test("Plain folder Chat allows a one-time model choice", limit, async t => {
  const { scenario, fast, blocked } = plainRecoveryScenario();
  const { view } = await mountWorkspace(t, scenario);
  const card = find(view, "[aria-label='Recover Manager']");
  const recover = find(card, "button", "Switch to worker & Relaunch");
  const update = find(card, "input[type=checkbox]");
  await click(find(card, "button[aria-label='Recovery model']"));
  await click(find(document.body, "[role='option']", "fast-model"));
  await click(update);
  await click(recover);
  assert.deepEqual(scenario.requests("manager.update"), []);
  assert.deepEqual(scenario.requests("cliProfile.switch"), [{ target: { kind: "manager", sessionId: blocked.id }, profileId: fast.id }]);
});

test("Plain folder Chat handles failed updates and drops obsolete switches", limit, async t => {
  const { scenario, session } = plainRecoveryScenario();
  const { view } = await mountWorkspace(t, scenario);
  const card = find(view, "[aria-label='Recover Manager']");
  const recover = find(card, "button", "Switch to worker & Relaunch");
  scenario.control.handle("manager.update", () => { throw new FakeRpcError("Configuration changed", -32602); });
  await click(recover);
  await until(view, () => view.textContent!.includes("Configuration changed"));
  assert.deepEqual(scenario.requests("cliProfile.switch"), []);
  scenario.control.handle("manager.update", ({ id, config }) => ({ id, projectId: session.projectId, config }));
  const release = scenario.control.hold("manager.update");
  await click(recover);
  await act(async () => session.update({ managerState: { kind: "known", activity: { kind: "idle" } } }));
  assert.equal(card.isConnected, false);
  await act(async () => release());
  assert.deepEqual(scenario.requests("cliProfile.switch"), []);
});

for (const outcome of ["success", "failure", "left Session"]) {
  test(`Plain folder Chat reports a switch after the recovery card unmounts: ${outcome}`, limit, async t => {
    const { scenario, session, blocked, deep, match } = plainRecoveryScenario();
    if (outcome === "left Session") scenario.storeSession({ ...blocked, id: "session:other", name: "Other task" });
    scenario.control.handle("cliProfile.switch", () => {
      if (outcome === "failure") throw new FakeRpcError("Switch failed after launch", -32602);
      return null;
    });
    const { view } = await mountWorkspace(t, scenario);
    const card = find(view, "[aria-label='Recover Manager']");
    const release = scenario.control.hold("cliProfile.switch");
    await click(find(card, "button", "Switch to worker & Relaunch"));
    await until(view, () => scenario.requests("cliProfile.switch").length === 1);
    await act(async () => session.update({ managerState: { kind: "switching", cause: "manual", from: deep.id, to: match.id } }));
    assert.equal(card.isConnected, false);
    if (outcome === "left Session") await click(find(view, ".tree-task-row", "Other task"));
    await act(async () => release());
    if (outcome === "failure") assert.equal(find(view, ".inline-alert").textContent, "Switch failed after launch");
    else if (outcome === "success") assert.match(find(view, ".toast-item").textContent!, /Manager switched to worker.*deep-model/);
    else {
      assert.ok(find(view, "[aria-label='Session Other task']"));
      assert.doesNotMatch(view.textContent!, /Manager switched to/);
    }
  });
}

test("Plain folder Chat with no local models links to Machines & Models and never retries", limit, async t => {
  const { scenario, match, fast } = plainRecoveryScenario();
  for (const id of [match.id, fast.id]) scenario.publish({ resource: "cliProfile", value: {
    id, config: { name: id, model: "test", flags: [], machineId: "machine:remote", cli: "codex" },
  } });
  const { view } = await mountWorkspace(t, scenario);
  const card = find(view, "[aria-label='Recover Manager']");
  assert.match(card.textContent!, /No models enabled on worker/);
  assert.doesNotMatch(view.textContent!, /Relaunch Manager|& Relaunch/);
  await click(find(card, "button", "Configure models"));
  assert.ok(find(view, ".machines-models[aria-label='Machines & Models']"));
  assert.deepEqual(scenario.requests("cliProfile.switch"), []);
});

test("Plain folder Chat skips an unavailable CLI and can recover a Session with no current profile", limit, async t => {
  const { scenario, session, match, fast } = plainRecoveryScenario();
  const blocked = session.update({ currentProfileId: null });
  scenario.storeSession(blocked);
  scenario.storeProfile({ ...match, config: { ...match.config, cli: "claude" } });
  scenario.storeMachine({ ...sshWorker, id: "machine:primary", hcMachineId: "primary",
    cliHealth: [{ cli: "claude", versionStatus: "missing", login: "unknown" }] });
  const { view } = await mountWorkspace(t, scenario);
  const card = find(view, "[aria-label='Recover Manager']");
  assert.match(find(card, "button[aria-label='Recovery model']").textContent!, /fast-model/);
  await click(find(card, "button", "Switch to worker & Relaunch"));
  await until(view, () => scenario.requests("cliProfile.switch").length > 0);
  assert.deepEqual(scenario.requests("cliProfile.switch"), [{ target: { kind: "manager", sessionId: blocked.id }, profileId: fast.id }]);
});

test("Plain folder Pane switchers enforce the frozen profile binding in the grid and instance", limit, async t => {
  const { scenario, project, deep } = startRoleConfigWorktree();
  scenario.storeProject({ ...project, directoryKind: "plain" });
  scenario.storeProfile({ ...deep, config: { ...deep.config, machineId: "machine:primary" } });
  const { view } = await mountWorkspace(t, scenario);
  await expandTeam(view);
  await click(find(view, "button.tree-role-row", "Reviewer"));
  async function checkSwitcher() {
    const trigger = find(view, "button[aria-label='Switch CLI Profile for Reviewer-1']");
    await click(trigger);
    const list = find(document.body, "[role='listbox'][aria-label='Switch CLI Profile for Reviewer-1']");
    await click(find(list, "[role='option'][aria-disabled=true]", "deep-model"));
    assert.equal(trigger.getAttribute("aria-expanded"), "true");
    assert.deepEqual(scenario.requests("cliProfile.switch"), []);
    await click(trigger);
  }
  await checkSwitcher();
  await click(find(view, ".mosaic-tile:first-child button", "Focus"));
  await checkSwitcher();
});

test("Plain folder accepts profiles bound to the control Machine before its inventory arrives", limit, async t => {
  const scenario = v2Scenario();
  scenario.storeProfile({ id: "remote", config: { cli: "codex", name: "Remote", model: "remote", flags: [], machineId: "machine:other" } });
  scenario.storeProfile({ id: "local", config: { cli: "codex", name: "Local", model: "local", flags: [], machineId: "machine:control" } });
  const { view } = await mountWorkspace(t, scenario);
  const dialog = find(view, "dialog.ob-dialog[open]");
  await type(find(dialog, "#project-folder-input"), "/notes");
  await until(view, () => dialog.textContent!.includes("Plain folder mode"));
  assert.equal(find<HTMLButtonElement>(dialog, "button", "Create & Start Chat").disabled, false);
  await click(find(dialog, "button", "Create & Start Chat"));
  await until(view, () => scenario.requests("session.create").length === 1);
  assert.deepEqual([...scenario.managers.values()][0].config.cliOrder, ["local"]);
});
