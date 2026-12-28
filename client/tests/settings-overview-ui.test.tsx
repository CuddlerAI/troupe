import { page } from "./dom";
import { answerConfirmation, confirmationDialog } from "./confirm-dialog";
import { localApi, uninstalled } from "./local-control-fixture";
import assert from "node:assert/strict";
import test, { type TestContext } from "node:test";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { ControlConnectionsContext, type ControlConnections } from "../src/connection-status";
import { ControlWorkspace, type DesktopBridge } from "../src/control-workspace";
import type { ControlState } from "../src/control-profiles";
import type { DesktopRelease, DesktopUpdaterApi, DesktopUpdateState } from "../src/desktop-updater-api";
import type { Machine, Plugin, SkillPack } from "../src/generated/contract";
import { SettingsSystem } from "../src/settings-system";
import { TerminalPool } from "../src/terminal-pool";
import type { Terminals } from "../src/terminal-view";
import { FakeRpcError } from "./fake-control";
import { sessionScenario } from "./session-scenario";
import { button, openWorkspace, press } from "./workspace-dom";

const release: DesktopRelease = {
  version: "1.4.0",
  tag: "v1.4.0",
  channel: "stable",
  publishedAt: "2026-12-20T09:00:00Z",
  notes: "New Fleet Overview and Control Plane settings.",
  contractVersion: "sha256:0123456789abcdef",
  asset: { filename: "Troupe-1.4.0-darwin-arm64.dmg", size: 2048, sha256: "a".repeat(64) },
  downloadUrl: "https://example.org/app.dmg",
  releaseUrl: "https://example.org/releases/v1.4.0",
};

function createUpdater(t: TestContext, initial: DesktopUpdateState) {
  let state = initial;
  const listeners = new Set<(next: DesktopUpdateState) => void>();
  const publish = (next: DesktopUpdateState) => {
    state = next;
    for (const listener of listeners) listener(state);
    return state;
  };
  const downloadUpdate = t.mock.fn(async () => publish({
    currentVersion: initial.currentVersion,
    status: "downloading",
    update: release,
    progress: { receivedBytes: 1024, totalBytes: 2048, percent: 50 },
  }));
  const updater: DesktopUpdaterApi = {
    getState: async () => state,
    subscribe(listener) {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    checkForUpdates: t.mock.fn(async () => publish({ currentVersion: initial.currentVersion, status: "upToDate", manualCheck: true })),
    downloadUpdate,
    cancelDownload: t.mock.fn(async () => publish({ currentVersion: initial.currentVersion, status: "available", update: release })),
    openInstaller: t.mock.fn(async () => {}),
    revealInstaller: t.mock.fn(async () => {}),
    openReleasePage: t.mock.fn(async () => {}),
  };
  return { updater, publish, downloadUpdate };
}

function populateFleet(scenario: ReturnType<typeof sessionScenario>) {
  const { control } = scenario;
  const dev: Machine = {
    id: "machine:dev",
    hcMachineId: "hc-dev-01",
    config: { name: "dev-linux-01", canSleep: false, profileId: "mp:linux" },
    address: { kind: "control" },
    connection: "online",
    hcVersion: "0.1.22",
    hcVersionStatus: "supported",
    trpVersion: "1.0.0",
    trpManaged: true,
    setup: { kind: "ready" },
    toolHealth: [],
    cliHealth: [
      {
        cli: "codex",
        version: "0.39.0",
        versionStatus: "supported",
        login: "loggedIn",
        models: [{ model: "gpt-5.4", levels: ["medium", "high"] }],
      },
      {
        cli: "claude",
        version: "1.0.48",
        versionStatus: "supported",
        login: "loggedIn",
        models: [{ model: "claude-sonnet-4-6", levels: ["high"] }],
      },
    ],
  };
  const gpu: Machine = {
    id: "machine:gpu",
    hcMachineId: "hc-gpu-02",
    config: { name: "gpu-box-02", canSleep: false, profileId: null },
    address: { kind: "ssh", host: "gpu-02" },
    connection: "online",
    hcVersion: "0.1.22",
    hcVersionStatus: "supported",
    trpVersion: "0.9.0",
    trpManaged: true,
    setup: { kind: "confirmInstall", tools: [{ tool: "trp", minimumVersion: "1.0.0", currentVersion: "0.9.0" }] },
    toolHealth: [],
    cliHealth: [
      {
        cli: "codex",
        version: "0.38.0",
        versionStatus: "supported",
        login: "loggedOut",
        models: [],
      },
      {
        cli: "claude",
        version: "1.0.32",
        versionStatus: "belowBaseline",
        login: "loggedIn",
        models: [],
      },
    ],
  };
  const pack: SkillPack = {
    id: "pack:eng",
    config: {
      name: "troupe-engineering",
      source: { kind: "git", url: "https://github.com/CuddlerAI/troupe-skills.git" },
      enabledSkills: ["tdd"],
      lockedCommit: "1111111",
    },
    availableCommit: "2222222",
    skills: [{ name: "tdd", description: "", path: "skills/tdd/SKILL.md", enabled: true, manualOnly: false, fileCount: 1, totalBytes: 64, scriptPaths: [], executablePaths: [], externalRefs: [] }],
    installations: [],
    teamIds: [],
  };
  const linear: Plugin = {
    id: "plugin:linear",
    config: {
      name: "Linear",
      endpoint: { kind: "http", url: "https://mcp.linear.app/mcp", headerEnv: {} },
      auth: { kind: "oauth" },
      roles: { kind: "all" },
    },
    checks: [
      { machineId: "machine:dev", cli: "claude", status: "ready", loggedIn: true },
      { machineId: "machine:dev", cli: "codex", status: "ready", loggedIn: true },
      { machineId: "machine:dev", cli: "agy", status: "unsupported" },
      { machineId: "machine:gpu", cli: "claude", status: "loginRequired" },
      { machineId: "machine:gpu", cli: "codex", status: "ready", loggedIn: true },
      { machineId: "machine:gpu", cli: "agy", status: "unsupported" },
    ],
  };

  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "machineProfile", value: { id: "mp:linux", config: { name: "Dev Linux", skills: [{ packId: "pack:eng", skill: "tdd" }] } } } } });
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "machine", value: dev } } });
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "machine", value: gpu } } });
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "cliProfile", value: { id: "cli:dev-gpt", config: { name: "dev-linux-01 · gpt-5.4 · high", machineId: "machine:dev", cli: "codex", model: "gpt-5.4", reasoning: "high", flags: ["-p", "work"] } } } } });
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "skillPack", value: pack } } });
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "plugin", value: linear } } });
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "role", value: { id: "role:rd", config: { name: "RD", instructions: "Write code", writesCode: true } } } } });
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "team", value: { id: "team:core", projectId: null, config: { name: "Core Engineering", roles: [] } } } } });

  const machinesById = new Map<string, Machine>([[dev.id, dev], [gpu.id, gpu]]);
  const packsById = new Map<string, SkillPack>([[pack.id, pack]]);

  control.handle("machine.check", ({ id }) => machinesById.get(id) ?? dev);
  control.handle("machine.install", ({ machineId }) => {
    const existing = machinesById.get(machineId)!;
    const updated: Machine = { ...existing, setup: { kind: "ready" }, trpVersion: "1.0.0" };
    machinesById.set(machineId, updated);
    control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "machine", value: updated } } });
    return updated;
  });
  control.handle("machine.testModel", () => ({ ok: true, latencyMs: 320, detail: null }));
  control.handle("machine.syncSkills", ({ machineId, profileId }) => {
    const existing = machinesById.get(machineId)!;
    const updated: Machine = { ...existing, config: { ...existing.config, profileId } };
    machinesById.set(machineId, updated);
    control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "machine", value: updated } } });
    return updated;
  });
  control.handle("skillPack.update", ({ id, config }) => {
    const existing = packsById.get(id)!;
    if (JSON.stringify(existing.config.source) !== JSON.stringify(config.source) || existing.config.lockedCommit !== config.lockedCommit) {
      throw new FakeRpcError("Source and pinned commit are read-only. Update with skillPack.pin.", -32602);
    }
    const updated: SkillPack = { ...existing, config };
    packsById.set(id, updated);
    control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "skillPack", value: updated } } });
    return updated;
  });
  control.handle("skillPack.pin", ({ packId, commit }) => {
    const existing = packsById.get(packId)!;
    const updated: SkillPack = {
      ...existing,
      config: { ...existing.config, lockedCommit: commit },
      availableCommit: null,
    };
    packsById.set(packId, updated);
    control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "skillPack", value: updated } } });
    return updated;
  });

  return { dev, gpu, linear, machinesById };
}

async function until(view: HTMLElement, condition: () => boolean) {
  const deadline = Date.now() + 5000;
  for (;;) {
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 5)); });
    if (condition()) return;
    if (Date.now() > deadline) throw Error("Timed out waiting for UI: " + view.textContent);
  }
}

async function typeInto(input: HTMLInputElement, value: string) {
  await act(async () => {
    Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value")!.set!.call(input, value);
    input.dispatchEvent(new page.Event("input", { bubbles: true }) as never);
    input.dispatchEvent(new page.Event("change", { bubbles: true }) as never);
  });
}

test("Settings Overview shows grouped sidebar, cross-entity search with Escape isolation, triage actions and all-clear state", async t => {
  const scenario = sessionScenario();
  const { updater, publish, downloadUpdate } = createUpdater(t, { currentVersion: "1.3.0", status: "available", update: release });
  const { view } = await openWorkspace(t, scenario.control, undefined, undefined, { updater });
  let fleet!: ReturnType<typeof populateFleet>;
  await act(async () => { fleet = populateFleet(scenario); });

  await press(view, "Settings");
  const nav = view.querySelector<HTMLElement>('aside[aria-label="Settings navigation"]')!;
  assert.ok(nav);
  assert.equal(nav.querySelectorAll(".settings-nav-item").length, 8);
  const infraGroup = [...nav.querySelectorAll(".settings-nav-group")]
    .find(group => group.querySelector(".settings-nav-heading")?.textContent === "Infrastructure");
  assert.ok(infraGroup);
  assert.deepEqual(
    [...infraGroup.querySelectorAll(".settings-nav-item .settings-nav-label")].map(el => el.textContent),
    ["Control Plane", "Machines & Models"],
  );
  const settingsFoot = nav.querySelector<HTMLElement>(".sidebar-foot")!;
  assert.equal(settingsFoot.querySelectorAll("button").length, 1);
  assert.equal(settingsFoot.querySelectorAll(".settings-foot-row").length, 1);
  assert.doesNotMatch(settingsFoot.textContent ?? "", /Setup guide/);
  assert.ok(view.querySelector('[aria-label="Settings: Overview"]'));
  assert.equal(nav.querySelector(".settings-updates"), null);
  assert.ok(nav.querySelectorAll(".sr-only").length >= 4);

  const searchInput = nav.querySelector<HTMLInputElement>('input[aria-label="Search settings"]')!;
  assert.equal(searchInput.getAttribute("role"), "combobox");
  assert.equal(searchInput.getAttribute("aria-expanded"), "false");

  await typeInto(searchInput, "nope-missing-xyz");
  const emptyListbox = nav.querySelector('[role="listbox"][aria-label="Search results"]')!;
  assert.match(emptyListbox.textContent!, /No matching Machine/);
  assert.equal(searchInput.getAttribute("aria-expanded"), "true");
  assert.equal(searchInput.getAttribute("aria-controls"), emptyListbox.id);

  await act(async () => {
    page.document.dispatchEvent(new page.KeyboardEvent("keydown", { key: "Escape", bubbles: true }) as never);
  });
  assert.equal(nav.querySelector('[role="listbox"]'), null);
  assert.equal(searchInput.value, "");
  assert.ok(view.querySelector('aside[aria-label="Settings navigation"]'));

  await typeInto(searchInput, "gpu-box-02");
  const gpuListbox = nav.querySelector('[role="listbox"][aria-label="Search results"]')!;
  assert.ok(searchInput.getAttribute("aria-activedescendant"));
  const gpuOption = [...gpuListbox.querySelectorAll<HTMLButtonElement>('[role="option"]')].find(el => el.textContent?.includes("gpu-box-02"))!;
  await act(async () => gpuOption.click());
  const machinesPage = view.querySelector<HTMLElement>('[aria-label="Settings: Machines & Models"]')!;
  assert.ok(machinesPage);
  const selectedTab = machinesPage.querySelector<HTMLButtonElement>('.host-tab.machine-card[aria-selected="true"]')!;
  assert.match(selectedTab.textContent!, /gpu-box-02/);
  assert.ok(machinesPage.querySelector(".setup-banner.setup-banner-amber svg"));

  const devTab = [...machinesPage.querySelectorAll<HTMLButtonElement>(".host-tab.machine-card")].find(el => el.textContent?.includes("dev-linux-01"))!;
  await act(async () => devTab.click());
  assert.match(machinesPage.querySelector(".machine-identity-card")?.textContent ?? "", /Control plane/);
  assert.doesNotMatch(machinesPage.querySelector(".machine-identity-card")?.textContent ?? "", /Control server/);

  await act(async () => selectedTab.click());
  const codexToggle = [...machinesPage.querySelectorAll<HTMLButtonElement>(".cli-collapse-btn")].find(el => el.textContent?.includes("Codex"))!;
  assert.equal(codexToggle.getAttribute("aria-expanded"), "true");
  await act(async () => codexToggle.click());
  assert.equal(codexToggle.getAttribute("aria-expanded"), "false");
  await act(async () => codexToggle.click());
  assert.equal(codexToggle.getAttribute("aria-expanded"), "true");

  await typeInto(searchInput, "RD");
  const rdOption1 = [...nav.querySelectorAll<HTMLButtonElement>('[role="option"]')].find(el => el.textContent?.includes("RD"))!;
  await act(async () => rdOption1.click());
  assert.ok(view.querySelector('[aria-label="Settings: Roles"]'));
  assert.ok(view.querySelector('input[value="RD"]'));

  await press(nav, /Overview/);
  await typeInto(searchInput, "RD");
  const rdOption2 = [...nav.querySelectorAll<HTMLButtonElement>('[role="option"]')].find(el => el.textContent?.includes("RD"))!;
  await act(async () => rdOption2.click());
  assert.ok(view.querySelector('[aria-label="Settings: Roles"]'));
  assert.ok(view.querySelector('input[value="RD"]'));

  await press(nav, /Overview/);
  const overview = view.querySelector<HTMLElement>('[aria-label="Settings: Overview"]')!;
  assert.ok(overview);

  await press(overview, "Rescan all");
  assert.ok(scenario.control.requests.some(req => req.method === "machine.check"));

  await press(overview, "Verify all models");
  assert.ok(scenario.control.requests.some(req => req.method === "machine.testModel"));

  const filterList = overview.querySelector('[role="tablist"][aria-label="Filter notices by domain"]')!;
  await press(filterList, /Skills/);
  const skillRows = [...overview.querySelectorAll(".fleet-triage-row")];
  assert.ok(skillRows.length >= 2);
  assert.ok(skillRows.every(row => row.textContent?.includes("Skills")));

  await press(overview, "Pin update");
  const pinRequest = scenario.control.requests.find(req => req.method === "skillPack.pin");
  assert.deepEqual(pinRequest?.params, { input: { packId: "pack:eng", commit: "2222222" } });
  assert.equal(scenario.control.requests.some(req => req.method === "skillPack.update"), false);

  const assignBtn = button(overview, /Assign Dev Linux/);
  await act(async () => assignBtn.click());
  assert.ok(scenario.control.requests.some(req => req.method === "machine.syncSkills"));

  await press(filterList, /System/);
  await press(overview, "Download");
  assert.equal(downloadUpdate.mock.callCount(), 1);

  await press(filterList, /Machines/);
  const beforeBelowBaselineChecks = scenario.control.requests.filter(req => req.method === "machine.check").length;
  const belowBaselineRow = [...overview.querySelectorAll(".fleet-triage-row")].find(row => row.textContent?.includes("Version below baseline"))!;
  assert.ok(belowBaselineRow);
  await press(belowBaselineRow, "Rescan");
  const afterBelowBaselineChecks = scenario.control.requests.filter(req => req.method === "machine.check");
  assert.equal(afterBelowBaselineChecks.length, beforeBelowBaselineChecks + 1);
  assert.deepEqual(afterBelowBaselineChecks.at(-1)?.params, { input: { id: "machine:gpu" } });

  await press(overview, "Confirm install");
  const confirmDialog = document.querySelector<HTMLDialogElement>("dialog.confirm-dialog[open]")!;
  assert.ok(confirmDialog);
  await press(confirmDialog, "Confirm install");
  assert.ok(scenario.control.requests.some(req => req.method === "machine.install"));

  await act(async () => {
    const healthyGpu: Machine = {
      ...fleet.machinesById.get("machine:gpu")!,
      config: { ...fleet.machinesById.get("machine:gpu")!.config, profileId: "mp:linux" },
      setup: { kind: "ready" },
      trpVersion: "1.0.0",
      cliHealth: [
        { cli: "codex", version: "0.39.0", versionStatus: "supported", login: "loggedIn", models: [] },
        { cli: "claude", version: "1.0.48", versionStatus: "supported", login: "loggedIn", models: [] },
      ],
    };
    fleet.machinesById.set("machine:gpu", healthyGpu);
    scenario.control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "machine", value: healthyGpu } } });
    scenario.control.emit({
      kind: "domainChanged",
      change: {
        operation: "upsert",
        entity: {
          resource: "plugin",
          value: {
            ...fleet.linear,
            checks: fleet.linear.checks.map(check => (check.status === "loginRequired" ? { ...check, status: "ready", loggedIn: true } : check)),
          },
        },
      },
    });
    publish({ currentVersion: "1.4.0", status: "upToDate" });
  });

  assert.match(overview.textContent!, /All clear/);
  assert.match(overview.textContent!, /Your Troupe fleet is healthy/);
  assert.ok(nav.querySelector(".settings-nav-pill-green"));
  assert.equal(nav.querySelector(".settings-nav-pill-amber"), null);
  const sweepBefore = scenario.control.requests.filter(req => req.method === "machine.testModel").length;
  await press(overview, /Run verification sweep/);
  assert.equal(scenario.control.requests.filter(req => req.method === "machine.testModel").length, sweepBefore + 1);
});

test("Settings Overview handles download/probe/install failures, includes offline machines in Rescan all, and blocks re-entry across navigation", async t => {
  const scenario = sessionScenario();
  const { updater, downloadUpdate, publish } = createUpdater(t, { currentVersion: "1.3.0", status: "available", update: release });
  downloadUpdate.mock.mockImplementationOnce(async () => publish({
    currentVersion: "1.3.0",
    status: "error",
    update: release,
    error: "Checksum mismatch",
  }));
  const { view } = await openWorkspace(t, scenario.control, undefined, undefined, { updater });
  let fleet!: ReturnType<typeof populateFleet>;
  await act(async () => {
    fleet = populateFleet(scenario);
    const offlineMachine: Machine = {
      id: "machine:offline",
      hcMachineId: "hc-off-03",
      config: { name: "offline-arm", canSleep: true, profileId: "mp:linux" },
      address: { kind: "ssh", host: "arm-off" },
      connection: "offline",
      hcVersion: "0.1.22",
      hcVersionStatus: "supported",
      trpVersion: "1.0.0",
      trpManaged: true,
      setup: { kind: "ready" },
      toolHealth: [],
      cliHealth: [],
    };
    fleet.machinesById.set(offlineMachine.id, offlineMachine);
    scenario.control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "machine", value: offlineMachine } } });
  });

  await press(view, "Settings");
  const nav = view.querySelector<HTMLElement>('aside[aria-label="Settings navigation"]')!;
  const overview = view.querySelector<HTMLElement>('[aria-label="Settings: Overview"]')!;

  await press(overview, "Download");
  assert.match(view.textContent!, /Checksum mismatch/);
  assert.doesNotMatch(view.textContent!, /Started downloading/);

  const checkedIds: string[] = [];
  scenario.control.handle("machine.check", ({ id }) => {
    checkedIds.push(id);
    if (id === "machine:offline") {
      return { ...fleet.machinesById.get(id)!, setup: { kind: "failed", message: "SSH refused" } };
    }
    return fleet.machinesById.get(id)!;
  });
  await press(overview, "Rescan all");
  assert.deepEqual(checkedIds, ["machine:dev", "machine:gpu", "machine:offline"]);
  assert.match(view.textContent!, /Rescanned 2\/3 machines/);
  assert.match(view.textContent!, /SSH refused/);

  scenario.control.handle("machine.check", ({ id }) => ({
    ...fleet.machinesById.get(id)!,
    setup: { kind: "failed", message: "Probe timed out" },
  }));
  const belowRow = [...overview.querySelectorAll(".fleet-triage-row")].find(row => row.textContent?.includes("Version below baseline"))!;
  await press(belowRow, "Rescan");
  assert.match(view.textContent!, /Probe timed out/);

  scenario.control.handle("machine.install", ({ machineId }) => ({
    ...fleet.machinesById.get(machineId)!,
    setup: { kind: "failed", message: "Disk full" },
  }));
  await press(overview, "Confirm install");
  const confirmDialog = document.querySelector<HTMLDialogElement>("dialog.confirm-dialog[open]")!;
  await press(confirmDialog, "Confirm install");
  assert.match(view.textContent!, /Disk full/);

  let slowCheckCalls = 0;
  scenario.control.handle("machine.check", ({ id }) => {
    slowCheckCalls++;
    return fleet.machinesById.get(id)!;
  });
  const releaseCheck = scenario.control.hold("machine.check");

  const rescanBtn = button(overview, "Rescan all");
  await act(async () => { rescanBtn.click(); });
  assert.equal(button(overview, "Scanning...").disabled, true);

  await press(nav, /Control Plane/);
  await press(nav, /Overview/);
  const overviewAfter = view.querySelector<HTMLElement>('[aria-label="Settings: Overview"]')!;
  const scanningBtn = button(overviewAfter, "Scanning...");
  assert.equal(scanningBtn.disabled, true);
  await act(async () => { scanningBtn.click(); });
  assert.equal(slowCheckCalls, 1);

  await act(async () => {
    releaseCheck();
  });
});

test("Control Plane page renders profiles, pairing code, updates, override footer, and resets onEditing on unmount", async t => {
  page.localStorage.clear();
  const scenario = sessionScenario();
  const { updater } = createUpdater(t, { currentVersion: "1.2.0", status: "idle" });
  const profiles = [
    { id: "lab", name: "troupe-lab", host: "dev-linux-01.internal", user: "dev" },
    { id: "stage", name: "staging-control", host: "stage-01.internal", user: "ops", proxyJump: "bastion" },
  ];
  let currentId = "lab";
  const makeState = (id: string, override: ControlState["override"] = null): ControlState => ({
    profiles,
    activeProfileId: id,
    override,
    target: profiles.find(p => p.id === id)!,
    scope: id,
  });
  const selectProfile = t.mock.fn(async (id: string) => {
    currentId = id;
    return makeState(id);
  });
  const bridge: DesktopBridge = {
    open: scenario.control.open,
    control: {
      ...localApi,
      getState: async () => makeState(currentId),
      listLocalSshHosts: async () => [],
      listTailscalePeers: async () => ({ status: "notInstalled" }),
      saveProfile: async () => makeState(currentId),
      deleteProfile: async () => makeState(currentId),
      selectProfile,
      interactiveLogin: () => ({ write() {}, close() {} }),
    },
    updater,
    readPreparation: async () => "",
    readManagerTerminal: async () => "",
    machines: {
      localHc: async () => ({ supported: true, version: "0.1.22" }),
      localName: async () => "Studio",
      installLocalHc: async () => {},
      register: async () => ({ kind: "ready", id: "local" }),
      remove: async () => {},
      login: () => ({ write() {}, close() {} }),
    },
    files: { pick: async () => ({ files: [], skipped: [] }), pickFolder: async () => null },
    panes: { attach: () => { throw Error("Unexpected"); } },
  };

  const host = document.body.appendChild(document.createElement("div"));
  const root = createRoot(host);
  t.after(() => {
    act(() => root.unmount());
    host.remove();
  });
  await act(async () => root.render(<ControlWorkspace clientId="desktop" bridge={bridge} profiles={makeState("lab", "TROUPE_CONTROL_HOST")} />));
  await act(() => scenario.control.until(() => Boolean(host.querySelector('[aria-label="App sidebar"]'))));

  await press(host, "Settings");
  const nav = host.querySelector<HTMLElement>('aside[aria-label="Settings navigation"]')!;
  assert.match(nav.querySelector(".sidebar-foot")?.textContent ?? "", /troupe-lab/);
  assert.match(nav.querySelector(".sidebar-foot")?.textContent ?? "", /Override/);
  await press(nav, /Control Plane/);

  const systemPage = host.querySelector<HTMLElement>('[aria-label="Settings: Control Plane & Updates"]')!;
  assert.ok(systemPage);
  assert.match(systemPage.textContent!, /troupe-lab/);
  assert.match(systemPage.textContent!, /dev@dev-linux-01\.internal/);
  assert.doesNotMatch(systemPage.textContent!, /Control host/);
  assert.ok(button(systemPage, /Copy pairing code/));
  assert.ok(button(systemPage, /Manage connections/));
  assert.match(systemPage.textContent!, /1\. Connect Machines & enable CLI Profiles/);
  assert.match(systemPage.textContent!, /2\. Create Project & assign Team/);

  const editingCalls: boolean[] = [];
  const isolated = await openWorkspace(t, sessionScenario().control);
  const isolatedHost = document.body.appendChild(document.createElement("div"));
  const isolatedRoot = createRoot(isolatedHost);
  t.after(() => {
    act(() => isolatedRoot.unmount());
    isolatedHost.remove();
  });
  const controlCtx: ControlConnections = {
    api: bridge.control!,
    state: makeState("lab"),
    controlHostName: "dev-linux-01",
    onChanged() {},
    onRetry() {},
    onEditing(editing) { editingCalls.push(editing); },
  };
  await act(async () => {
    isolatedRoot.render(
      <ControlConnectionsContext.Provider value={controlCtx}>
        <SettingsSystem
          client={isolated.client}
          snapshot={isolated.client.store.getState().snapshot}
          updater={updater}
          onNotify={() => {}}
        />
      </ControlConnectionsContext.Provider>,
    );
  });
  assert.match(isolatedHost.textContent!, /Control plane machine/);
  assert.doesNotMatch(isolatedHost.textContent!, /Control host/);
  await press(isolatedHost, "Switch to staging-control");
  assert.equal(selectProfile.mock.callCount(), 1);
  assert.deepEqual(selectProfile.mock.calls[0].arguments, ["stage"]);

  await press(isolatedHost, /Manage connections/);
  assert.deepEqual(editingCalls, [true]);
  await act(async () => isolatedRoot.unmount());
  assert.deepEqual(editingCalls, [true, false]);

  const degraded = await openWorkspace(t, sessionScenario().control);
  await press(degraded.view, "Settings");
  await press(degraded.view, /Control Plane/);
  const degradedPage = degraded.view.querySelector<HTMLElement>('[aria-label="Settings: Control Plane & Updates"]')!;
  assert.match(degradedPage.textContent!, /available in the desktop app/i);
});

test("Machines & Models keeps a newly added Machine selected until its snapshot update arrives", async t => {
  const scenario = sessionScenario();
  const { view } = await openWorkspace(t, scenario.control);
  await act(async () => populateFleet(scenario));

  const added: Machine = {
    id: "machine:delayed",
    hcMachineId: "hc-delayed-99",
    config: { name: "delayed-worker", canSleep: false, profileId: null },
    address: { kind: "ssh", host: "delayed-host" },
    connection: "online",
    hcVersion: "0.1.22",
    hcVersionStatus: "supported",
    trpVersion: "1.0.0",
    trpManaged: true,
    setup: { kind: "ready" },
    toolHealth: [],
    cliHealth: [],
  };
  scenario.control.handle("machine.create", () => added);

  await press(view, "Settings");
  const nav = view.querySelector<HTMLElement>('aside[aria-label="Settings navigation"]')!;
  await press(nav, /Machines & Models/);
  const machinesPage = view.querySelector<HTMLElement>('[aria-label="Settings: Machines & Models"]')!;
  await press(machinesPage, "+ Add machine");
  const modal = document.querySelector<HTMLDialogElement>('dialog[open][aria-label="Add machine"]')!;
  assert.ok(modal);
  await press(modal, "Manual SSH");
  const hostInput = modal.querySelector<HTMLInputElement>("input#manual-machine-host")!;
  await typeInto(hostInput, "delayed-host");
  await press(modal, /Connect & Scan/);

  await act(async () => {
    scenario.control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "machine", value: added } } });
  });

  const activeCard = machinesPage.querySelector('.host-tab.machine-card[aria-selected="true"]')!;
  assert.match(activeCard.textContent!, /delayed-worker/);
});

test("Settings deep-links Overview OAuth sign-in into Plugins drawer and drives 2-step Skills and Roles Markdown import flows", async t => {
  const scenario = sessionScenario();
  const loginTerminals: Terminals = {
    pool: new TerminalPool({
      screen: () => ({ write() {}, resize() {}, accelerate() {}, dispose() {} }),
      attach: () => ({ input() {}, resize() {}, focus() {}, credit() {}, resync() {}, close() {} }),
    }),
    mount: terminal => {
      terminal.fitted(80, 24);
      return () => {};
    },
    focus() {},
    storage: { getItem: () => null, setItem() {} },
  };
  const desktop = {
    machines: {
      localHc: async () => ({ supported: true, version: "0.1.22" }),
      localName: async () => "Studio",
      installLocalHc: async () => {},
      register: async () => ({ kind: "ready" as const, id: "local" }),
      remove: async () => {},
      login: () => ({ write() {}, close() {} }),
    },
    files: { pick: async () => ({ files: [], skipped: [] }), pickFolder: async () => null },
    loginTerminals,
  };
  const { view } = await openWorkspace(t, scenario.control, undefined, undefined, { desktop });
  await act(async () => { populateFleet(scenario); });

  const loginRequests: unknown[] = [];
  const closeLoginRequests: unknown[] = [];
  scenario.control.handle("plugin.login", input => {
    loginRequests.push(input);
    return { machineId: input.machineId, hcTerminalId: `${input.machineId}/t1` };
  });
  scenario.control.handle("plugin.closeLogin", input => {
    closeLoginRequests.push(input);
    return null;
  });
  scenario.control.handle("machineProfile.create", input => {
    const created = { id: "mp:created", config: input };
    scenario.control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "machineProfile", value: created } } });
    return created;
  });
  scenario.control.handle("machineProfile.update", ({ id, config }) => {
    const updated = { id, config };
    scenario.control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "machineProfile", value: updated } } });
    return updated;
  });

  await press(view, "Settings");
  const nav = view.querySelector<HTMLElement>('aside[aria-label="Settings navigation"]')!;
  const overview = view.querySelector<HTMLElement>('[aria-label="Settings: Overview"]')!;

  const oauthRow = [...overview.querySelectorAll(".fleet-triage-row")].find(row => row.textContent?.includes("OAuth sign-in required"))!;
  assert.ok(oauthRow);
  await press(oauthRow, "Sign in");

  await until(view, () => Boolean(view.querySelector("dialog.settings-drawer[open] [aria-label='Sign-in terminal']")));
  assert.ok(view.querySelector('[aria-label="Settings: Plugins"]'));
  const pluginDrawer = view.querySelector<HTMLDialogElement>("dialog.settings-drawer[open]")!;
  assert.ok(pluginDrawer);
  assert.match(pluginDrawer.getAttribute("aria-label") ?? "", /Inspect Plugin Linear/);
  assert.ok(pluginDrawer.querySelector("[aria-label='Sign-in terminal']"));
  assert.deepEqual(loginRequests, [{ pluginId: "plugin:linear", machineId: "machine:gpu", cli: "claude" }]);

  await press(pluginDrawer, "Close drawer");
  await until(view, () => closeLoginRequests.length === 1 && view.querySelector("dialog.settings-drawer[open]") === null);
  assert.deepEqual(closeLoginRequests, [{ pluginId: "plugin:linear", machineId: "machine:gpu", cli: "claude" }]);

  await press(nav, /Overview/);
  await press(nav, /Plugins/);
  assert.equal(view.querySelector("dialog.settings-drawer[open]"), null);

  const searchInput = nav.querySelector<HTMLInputElement>('input[aria-label="Search settings"]')!;
  await typeInto(searchInput, "Linear");
  const linearHit = [...nav.querySelectorAll<HTMLButtonElement>('[role="option"]')].find(el => el.textContent?.includes("Linear"))!;
  await act(async () => linearHit.click());
  const configDrawer = view.querySelector<HTMLDialogElement>("dialog.settings-drawer[open]")!;
  assert.ok(configDrawer.querySelector("form.plugin-form"));
  await press(configDrawer, "Close drawer");

  await typeInto(searchInput, "Dev Linux");
  const mpHit = [...nav.querySelectorAll<HTMLButtonElement>('[role="option"]')].find(el => el.textContent?.includes("Dev Linux"))!;
  await act(async () => mpHit.click());
  const skillsPage = view.querySelector<HTMLElement>('[aria-label="Settings: Skills"]')!;
  assert.ok(skillsPage);
  assert.ok(skillsPage.querySelector(".topbar-right")?.textContent?.includes("New Profile"));
  assert.ok(skillsPage.querySelector(".topbar-right")?.textContent?.includes("+ Import Pack"));
  assert.ok(skillsPage.querySelector(".topbar-right")?.textContent?.includes("Preview Effective"));
  const mpCard = skillsPage.querySelector<HTMLElement>(".mp-card")!;
  assert.match(mpCard.textContent ?? "", /dev-linux-01/);
  assert.equal(skillsPage.textContent?.includes("hc-dev-01"), false);
  assert.equal(skillsPage.textContent?.includes("hc-gpu-02"), false);
  assert.match(skillsPage.querySelector(".skills-machines-panel")?.textContent ?? "", /gpu-box-02/);

  await press(skillsPage.querySelector(".topbar-right")!, "New Profile");
  const mpModal = view.querySelector<HTMLDialogElement>('dialog[open][aria-label="New Machine Profile"]')!;
  assert.ok(mpModal);
  const mpNameInput = mpModal.querySelector<HTMLInputElement>("#mp-name")!;
  scenario.control.handle("machineProfile.create", () => {
    throw new FakeRpcError("Profile name already exists", -32602);
  });
  await typeInto(mpNameInput, "Duplicate");
  await press(mpModal, "Save profile");
  await until(view, () => Boolean(mpModal.querySelector("[role='alert']")));
  assert.match(mpModal.querySelector("[role='alert']")!.textContent ?? "", /Profile name already exists/);
  await press(mpModal, "Cancel");
  assert.equal(view.querySelector('dialog[open][aria-label="New Machine Profile"]'), null);
  assert.equal(skillsPage.querySelector("[role='alert']"), null);

  scenario.control.handle("machineProfile.create", input => {
    const created = { id: "mp:created", config: input };
    scenario.control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "machineProfile", value: created } } });
    return created;
  });
  const releaseCreateProfile = scenario.control.hold("machineProfile.create");
  await press(skillsPage.querySelector(".topbar-right")!, "New Profile");
  const mpModal2 = view.querySelector<HTMLDialogElement>('dialog[open][aria-label="New Machine Profile"]')!;
  await typeInto(mpModal2.querySelector<HTMLInputElement>("#mp-name")!, "GPU Compute");
  await press(mpModal2, "Save profile");
  await until(view, () => scenario.control.requests.some(r => r.method === "machineProfile.create" && (r.params as { input?: { name?: string } })?.input?.name === "GPU Compute"));
  await act(async () => {
    page.document.dispatchEvent(new page.KeyboardEvent("keydown", { key: "Escape", bubbles: true }) as never);
  });
  assert.ok(view.querySelector('dialog[open][aria-label="New Machine Profile"]'));
  assert.ok(view.querySelector('aside[aria-label="Settings navigation"]'));
  await act(async () => releaseCreateProfile());
  await until(view, () => view.querySelector('dialog[open][aria-label="New Machine Profile"]') === null);
  assert.match(skillsPage.textContent ?? "", /GPU Compute/);

  await typeInto(searchInput, "markdown");
  const mdHit = [...nav.querySelectorAll<HTMLButtonElement>('[role="option"]')].find(el => el.textContent?.includes("Import Markdown"))!;
  await act(async () => mdHit.click());
  const rolesPage = view.querySelector<HTMLElement>('[aria-label="Settings: Roles"]')!;
  assert.ok(rolesPage);
  const importMdModal = view.querySelector<HTMLDialogElement>('dialog[open][aria-label="Import Markdown"]')!;
  assert.ok(importMdModal.querySelector('[aria-label="Import roles and project rules"]'));
  await press(importMdModal, "Close");

  await typeInto(searchInput, "RD");
  const roleHit = [...nav.querySelectorAll<HTMLButtonElement>('[role="option"]')].find(el => el.textContent?.includes("RD"))!;
  await act(async () => roleHit.click());
  const roleEditor = view.querySelector<HTMLDialogElement>('dialog[open][aria-label="Global Roles"]')!;
  assert.ok(roleEditor);
  assert.equal(view.querySelector('dialog[open][aria-label="Import Markdown"]'), null);
  await press(roleEditor, "Close");

  await typeInto(searchInput, "troupe-engineering");
  const packHit = [...nav.querySelectorAll<HTMLButtonElement>('[role="option"]')].find(el => el.textContent?.includes("troupe-engineering"))!;
  await act(async () => packHit.click());
  const skillsPageAfterSearch = view.querySelector<HTMLElement>('[aria-label="Settings: Skills"]')!;
  const packCard = skillsPageAfterSearch.querySelector<HTMLElement>('article[aria-label="Skill Pack troupe-engineering"]')!;
  assert.ok(packCard);
  assert.ok(packCard.className.includes("settings-card-highlight"));
  assert.ok(skillsPageAfterSearch.querySelector(".topbar-right")?.textContent?.includes("+ Import Pack"));

  await press(nav, /Overview/);
  await press(nav, /^Skills/);
  const skillsPageAgain = view.querySelector<HTMLElement>('[aria-label="Settings: Skills"]')!;
  const packCardAgain = skillsPageAgain.querySelector<HTMLElement>('article[aria-label="Skill Pack troupe-engineering"]')!;
  assert.equal(packCardAgain.className.includes("settings-card-highlight"), false);
});

test("local Control Plane settings require confirmation and explain data retention before uninstall", async t => {
  const { client } = await openWorkspace(t, sessionScenario().control);
  const host = document.body.appendChild(document.createElement("div"));
  const root = createRoot(host);
  t.after(() => act(() => { root.unmount(); host.remove(); }));
  const state: ControlState = { profiles: [], activeProfileId: "local", override: null, scope: "local",
    target: { kind: "local", id: "local", name: "This machine", host: "studio" } };
  const changes: string[] = [];
  const control: ControlConnections = {
    state, controlHostName: "studio", onChanged() {}, onRetry() {}, onEditing() {},
    api: {
      ...localApi,
      getState: async () => state, listLocalSshHosts: async () => [],
      listTailscalePeers: async () => ({ status: "stopped" }),
      saveProfile: async () => state, deleteProfile: async () => state, selectProfile: async () => state,
      interactiveLogin: () => { throw Error("Unexpected login"); },
      getLocalStatus: async () => ({ ...uninstalled, installed: true, running: true, hcRunning: true }),
      restartLocalControl: async () => { changes.push("restart"); return { ok: true, state }; },
      uninstallLocalControl: async () => { changes.push("uninstall"); return { ok: true, state }; },
    },
  };
  await act(async () => root.render(<ControlConnectionsContext.Provider value={control}>
    <SettingsSystem client={client} snapshot={client.store.getState().snapshot} onNotify={() => {}} />
  </ControlConnectionsContext.Provider>));
  assert.match(host.textContent!, /Direct local.*studio.*Running.*LaunchAgent.*herdr-core/);
  assert.doesNotMatch(host.textContent!, /SSH endpoint|Copy pairing code/);
  await press(host, "Restart");
  await answerConfirmation(false);
  assert.deepEqual(changes, []);
  await press(host, "Restart");
  await answerConfirmation(true);
  await press(host, "Uninstall");
  assert.match(confirmationDialog().textContent!, /Project and Session data/);
  assert.ok(confirmationDialog().querySelector(".btn-danger"));
  await answerConfirmation(true);
  assert.deepEqual(changes, ["restart", "uninstall"]);
});
