import "./dom";
import assert from "node:assert/strict";
import test, { type TestContext } from "node:test";
import { act, useState, type ReactNode } from "react";
import { createRoot } from "react-dom/client";
import { ControlClient } from "../src/control-client";
import { CreateProjectForm, initialProjectDraft } from "../src/create-project-form";
import { emptySnapshot } from "../src/domain-state";
import { buildModelOptions } from "../src/model-spec";
import type { Manager, Project, ProjectBoardState, Role, RpcMethods, Team, TeamRole } from "../src/generated/contract";
import { RepoCommandApprovals, RepoConfigMigration, RepoConfigStatus, RepoRoleResolution, repoRoleForMember, repoRoleSyntheticId } from "../src/repo-config-ui";
import { ProjectHome } from "../src/project-home";
import { EditProjectModal } from "../src/project-task-modals";
import type { RepoConfigEdit } from "../src/repo-config";
import { TeamConfigDialog } from "../src/team-config-dialog";
import { creationScenario } from "./board-creation";
import { FakeControl, FakeRpcError } from "./fake-control";
import { button, click, fill, page } from "./dom";

Object.assign(globalThis, { HTMLFormElement: page.HTMLFormElement });

function project(): Project {
  return {
    id: "project:repo-ui",
    hostingAccess: "ready",
    repoConfigMode: "repo",
    repoRoles: [{ role: "review", name: "Reviewer", writesCode: false, status: "projectOnly", roleId: null }],
    commandApprovals: [{ kind: "prepare", fingerprint: "abcdef1234567890", commandPreview: "pnpm test", status: "pending", updatedAt: "now" }],
    config: { name: "Repository UI", primaryMachineId: "machine:local", repositories: [] },
  };
}

async function mount(t: TestContext, render: (client: ControlClient) => ReactNode, control: FakeControl) {
  const client = new ControlClient(control.open, "repo-ui-test");
  const host = document.body.appendChild(document.createElement("div"));
  const root = createRoot(host);
  t.after(() => act(() => { root.unmount(); client.stop(); host.remove(); }));
  client.start();
  await new Promise(resolve => setImmediate(resolve));
  await act(async () => root.render(render(client)));
  return host;
}

function dialogFixture() {
  const machine = { id: "machine:local", config: { name: "Local", canSleep: false, profileId: null }, address: { kind: "control" as const }, connection: "online" as const, setup: { kind: "ready" as const }, hcVersionStatus: "supported" as const, toolHealth: [], cliHealth: [] };
  const role: Role = { id: "role:rd", config: { name: "RD", instructions: "Global instructions", writesCode: true } };
  const profile = { id: "profile:local", config: { name: "Local", machineId: machine.id, cli: "codex" as const, model: "gpt-6.3-astra", reasoning: "max", flags: [] } };
  const projectValue: Project = {
    ...project(),
    id: "project:dialog",
    repoConfigFingerprint: "old-fingerprint",
    config: { ...project().config, name: "Dialog Project", primaryMachineId: machine.id, rules: "Saved rules", repositories: [{ machineId: machine.id, path: "/workspace/dialog" }] },
  };
  const teamRole: TeamRole = { roleId: role.id, count: 0, cliOrder: [profile.id], overrides: "Saved overrides", skills: [] };
  const team: Team = { id: "team:dialog", projectId: projectValue.id, config: { name: "Dialog Team", roles: [teamRole] } };
  const manager: Manager = { id: "manager:dialog", projectId: projectValue.id, config: { name: "Manager", defaultTeamId: team.id, cliOrder: [profile.id], scope: "Scope", handbook: "Handbook" } };
  const snapshot = { ...emptySnapshot(), projects: [projectValue], roles: [role], machines: [machine], cliProfiles: [profile], teams: [team], managers: [manager] };
  const board: ProjectBoardState = { projectId: projectValue.id, revision: 1, undoDepth: 0, integrationBranch: "main", managers: [manager], teams: [team], customWidgets: [], diagnostics: {}, approvals: [], widgets: [], layout: [], snapshots: {} };
  return { project: projectValue, role, profile, teamRole, team, manager, snapshot, board };
}

function CreationForm({ client, roleDefaultModels, onCreated = () => {} }: {
  client: ControlClient;
  roleDefaultModels?: Record<string, string>;
  onCreated?(id: string): void;
}) {
  const { snapshot } = client.store.getState();
  const [draft, setDraft] = useState(() => initialProjectDraft(snapshot));
  const [busy, setBusy] = useState(false);
  return <>
    <CreateProjectForm formId="new-project" client={client} snapshot={snapshot} draft={draft} onChange={setDraft}
      busy={busy} setBusy={setBusy} roleDefaultModels={roleDefaultModels} onCreated={onCreated} />
    <button form="new-project" type="submit">Create</button>
  </>;
}

for (const choice of ["shared", "local", "invalid", "immediate"]) {
  test("CreateProjectForm chooses " + choice + " repository configuration without losing local edits", async t => {
    t.mock.timers.enable({ apis: ["setTimeout"] });
    const control = creationScenario();
    control.handle("project.probeDirectory", () => ({ exists: true, kind: "git", hasDotTroupe: true, dotTroupe: {
      error: choice === "invalid" ? "Bad manifest" : null,
      name: "Suggested", integrationBranch: "release", roles: [], roleCount: 0,
      hasRules: true, hasManager: false, hasDashboard: false, pendingCommandsCount: 0,
    } }));
    const host = await mount(t, client => <CreationForm client={client} />, control);
    await fill(host.querySelector("#project-folder-input")!, "/work/local");
    const name = host.querySelector<HTMLInputElement>("#project-name-input")!;
    if (choice === "local") await fill(name, "My name");
    await click(button(host, "RD"));
    if (choice === "immediate") {
      await click(button(host, "Create"));
      assert.ok(!control.requests.some(r => r.method === "project.create"));
      assert.match(host.textContent!, /Review the detected/);
    } else {
      await tick(t);
    }
    const toggle = host.querySelector<HTMLInputElement>(".repo-config-init-toggle input")!;
    assert.equal(toggle?.checked, true);
    assert.match(toggle.closest("label")!.textContent!, /Use repository \.troupe\/ configuration/);
    const branch = host.querySelector<HTMLInputElement>("#project-branch-input")!;
    if (choice !== "invalid") {
      assert.equal(name.value, choice === "local" ? "My name" : "Suggested");
      assert.equal(branch.value, "release");
    } else {
      await click(button(host, "Create"));
      assert.match(host.textContent!, /Bad manifest/);
      assert.ok(!control.requests.some(r => r.method === "project.create"));
    }
    await fill(branch, "private");
    if (choice !== "shared") {
      await click(toggle);
      assert.doesNotMatch(host.textContent!, /Bad manifest/);
    }
    await click(button(host, "Create"));
    const created = control.requests.find(r => r.method === "project.create")!.params.input;
    assert.equal(created.useRepoConfig, choice === "shared");
    assert.equal(created.integrationBranch, "private");
    assert.equal(created.name, name.value);
    assert.equal(control.requests.find(r => r.method === "team.create")!.params.input.config.roles[0].roleId, "role:rd");
    assert.ok(!control.requests.some(r => r.method === "project.initRepoConfig"));
  });
}

test("CreateProjectForm keeps the local draft when a second probe finds repaired repository settings", async t => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const control = creationScenario();
  let probes = 0;
  control.handle("project.probeDirectory", () => ({ exists: true, kind: "git", hasDotTroupe: true, dotTroupe: {
    error: ++probes === 1 ? "Bad manifest" : null,
    name: "Suggested", integrationBranch: "release", trackerUrl: "https://tracker.example.org",
    roles: [{ role: "rd", hasGlobalRole: true, matchedRoleId: "role:rd", writesCode: true }], roleCount: 1,
    hasRules: true, hasManager: false, hasDashboard: false, pendingCommandsCount: 0,
  } }));
  function Harness({ client }: { client: ControlClient }) {
    const [defaults, setDefaults] = useState<Record<string, string>>({});
    return <>
      <CreationForm client={client} roleDefaultModels={defaults} />
      <button onClick={() => setDefaults({ "role:rd": "cli-profile:p1" })}>Refresh defaults</button>
    </>;
  }
  const host = await mount(t, client => <Harness client={client} />, control);
  await fill(host.querySelector("#project-folder-input")!, "/work/local");
  await tick(t);
  assert.match(host.textContent!, /Bad manifest/);
  await click(host.querySelector<HTMLInputElement>(".repo-config-init-toggle input")!);
  await click(button(host, "Refresh defaults"));
  await tick(t);
  assert.equal(probes, 2);
  assert.equal(host.querySelector<HTMLInputElement>(".repo-config-init-toggle input")!.checked, false);
  await click(button(host, "Create"));
  const created = control.requests.find(r => r.method === "project.create")!.params.input;
  assert.equal(created.useRepoConfig, false);
  assert.equal(created.name, "local");
  assert.equal(created.integrationBranch, undefined);
  assert.equal(created.trackerUrl, undefined);
  assert.deepEqual(control.requests.find(r => r.method === "team.create")!.params.input.config.roles, []);
});

for (const method of ["project.reloadRepoConfig", "project.detachRepoConfig"] as const) {
  test("repository status sends one " + method + " request for two clicks in the same frame", async t => {
    const control = new FakeControl();
    const release = control.holdOnce(method);
    const current = project();
    control.handle(method, () => method === "project.detachRepoConfig" ? local : current);
    const host = await mount(t, client => <RepoConfigStatus client={client} project={current} />, control);
    if (method === "project.detachRepoConfig") await click(button(host, "Detach to local"));
    const action = button(host, method === "project.detachRepoConfig" ? "Confirm detach" : "Reload .troupe/");
    await act(async () => {
      action.click();
      action.click();
    });
    assert.equal(control.requests.filter(r => r.method === method).length, 1);
    assert.ok(action.disabled);
    await act(async () => release());
    assert.ok(!button(host, "Reload .troupe/").disabled);
  });
}

test("repository status counts open Projects on the same Machine and normalized path, and confirms detach", async t => {
  const control = new FakeControl();
  const { project: current } = dialogFixture();
  function publish(id: string, path: string, extra: Partial<Project> = {}, machineId = current.config.primaryMachineId) {
    const value = { ...current, id, config: { ...current.config, primaryMachineId: machineId, repositories: [{ machineId, path }] }, ...extra };
    control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "project", value } } });
  }
  publish(current.id, "/workspace/dialog");
  publish("project:closed", "/workspace/dialog/", { closed: true });
  publish("project:local", "/workspace/dialog", { repoConfigMode: "local" });
  publish("project:remote", "/workspace/dialog", {}, "machine:other");
  publish("project:other", "/workspace/dialog-other");
  const detached = { ...current, repoConfigMode: "local" as const };
  control.handle("project.detachRepoConfig", () => detached);
  const updates: Project[] = [];
  const host = await mount(t, client => <RepoConfigStatus client={client} project={current} compact onProject={p => updates.push(p)} />, control);
  assert.doesNotMatch(host.textContent!, /Projects share/);
  await act(async () => publish("project:shared", "/workspace//./alternate/../dialog/"));
  assert.match(host.textContent!, /2 Projects share/);
  assert.match(host.textContent!, /rules, roles and board/);
  assert.match(host.textContent!, /names and integration branches stay independent/);
  await click(button(host, "Detach to local"));
  assert.match(host.textContent!, /local copy/);
  assert.match(host.textContent!, /will not modify or delete/);
  await click(button(host, "Cancel"));
  assert.ok(!control.requests.some(r => r.method === "project.detachRepoConfig"));
  await click(button(host, "Detach to local"));
  await click(button(host, "Confirm detach"));
  assert.deepEqual(control.requests.filter(r => r.method === "project.detachRepoConfig").map(r => r.params.input), [{ projectId: current.id }]);
  assert.deepEqual(updates, [detached]);
});

test("repository status discards a pending detach after switching Projects", async t => {
  const control = new FakeControl();
  const release = control.holdOnce("project.detachRepoConfig");
  control.handle("project.detachRepoConfig", () => local);
  const updates: Project[] = [];
  function Harness({ client }: { client: ControlClient }) {
    const [id, setId] = useState(project().id);
    return <>
      <button onClick={() => setId("project:other")}>Switch</button>
      <RepoConfigStatus client={client} project={{ ...project(), id }} onProject={p => updates.push(p)} />
    </>;
  }
  const host = await mount(t, client => <Harness client={client} />, control);
  await click(button(host, "Detach to local"));
  await click(button(host, "Confirm detach"));
  await click(button(host, "Switch"));
  await act(async () => release());
  assert.deepEqual(updates, []);
  assert.ok(!button(host, "Detach to local").disabled);
});

for (const detected of [true, false]) {
  test("repository migration attaches existing .troupe/ after " + (detected ? "probing" : "an initialization conflict"), async t => {
    t.mock.timers.enable({ apis: ["setTimeout"] });
    const control = new FakeControl();
    const { project: shared } = dialogFixture();
    const current = { ...shared, repoConfigMode: "local" as const };
    const updates: Project[] = [];
    control.handle("project.probeDirectory", () => ({ exists: true, kind: "git", hasDotTroupe: detected }));
    control.handle("project.initRepoConfig", () => {
      throw new FakeRpcError("A .troupe/project.json already exists. Reload it instead of overwriting it.", -32602);
    });
    control.handle("project.attachRepoConfig", () => shared);
    const host = await mount(t, client => <RepoConfigMigration client={client} project={current} onProject={p => updates.push(p)} />, control);
    if (!detected) {
      await click(button(host, "Initialize .troupe/"));
      await tick(t);
    }
    assert.deepEqual(control.requests.find(r => r.method === "project.probeDirectory")?.params.input,
      { machineId: "machine:local", path: "/workspace/dialog" });
    assert.doesNotMatch(host.textContent!, /Initialize \.troupe\/|Reload it/);
    await click(button(host, "Use existing .troupe/"));
    assert.equal(control.requests.filter(r => r.method === "project.initRepoConfig").length, detected ? 0 : 1);
    assert.deepEqual(control.requests.find(r => r.method === "project.attachRepoConfig")?.params.input, { projectId: current.id });
    assert.deepEqual(updates, [shared]);
  });
}

test("new Git Projects initialize in their first chat without writing the checkout", async t => {
  const control = creationScenario();
  control.handle("project.probeDirectory", () => ({ exists: true, kind: "git", hasDotTroupe: false }));
  const opened: string[] = [];
  const host = await mount(t, client => <CreationForm client={client} onCreated={id => opened.push(id)} />, control);
  await fill(host.querySelector("#project-folder-input")!, "/workspace/repo");
  await click(host.querySelector<HTMLInputElement>(".repo-config-init-toggle input")!);
  await click(button(host, "Create"));
  assert.equal(opened.length, 1);
  assert.equal(control.requests.filter(r => r.method === "session.create").length, 1);
  assert.ok(!control.requests.some(r => r.method === "project.initRepoConfig"));
  assert.deepEqual(control.requests.filter(r => r.method === "conversation.send").map(r => r.params.input),
    [{ sessionId: opened[0], text: "$troupe-config init", mode: "auto" }]);
});

for (const confirmPaths of [true, false]) {
  const retry = confirmPaths ? "Confirm repository paths" : "Create & Start Chat";
  test(`CreateProjectForm retries only initialization via ${retry} and opens the original Session`, async t => {
    const control = creationScenario();
    const opened: string[] = [];
    const warning = "Check local absolute path /Users/alice/dev in .troupe/rules.md";
    const offline = "Cannot read .troupe: Primary Machine is not connected";
    control.handle("project.probeDirectory", () => ({ exists: true, kind: "plain", hasDotTroupe: false }));
    let attempts = 0;
    control.handle("project.initRepoConfig", ({ projectId }) => {
      if (++attempts === 1) {
        if (confirmPaths) throw new FakeRpcError("Confirm local absolute paths before writing .troupe", -32602, { warnings: [warning] });
        throw new FakeRpcError(offline, -32602);
      }
      return { ...project(), id: projectId };
    });
    function Form({ client }: { client: ControlClient }) {
      const { snapshot } = client.store.getState();
      const [draft, setDraft] = useState(() => initialProjectDraft(snapshot));
      const [busy, setBusy] = useState(false);
      return <>
        <CreateProjectForm formId="create-repo" client={client} snapshot={snapshot} draft={draft} onChange={setDraft}
          busy={busy} setBusy={setBusy} onCreated={id => opened.push(id)} />
        <button form="create-repo" type="submit" disabled={busy}>Create &amp; Start Chat</button>
      </>;
    }
    let client: ControlClient;
    const host = await mount(t, value => {
      client = value;
      return <Form client={value} />;
    }, control);
    await fill(host.querySelector("#project-folder-input")!, "/workspace/repo");
    await click(host.querySelector<HTMLInputElement>(".repo-config-init-toggle input")!);
    await click(button(host, "Create & Start Chat"));
    const alert = host.querySelector(".inline-alert")?.textContent ?? "";
    assert.ok(alert.includes(confirmPaths ? warning : offline), alert);
    assert.equal(alert.includes("Confirm repository paths"), confirmPaths);
    assert.deepEqual(opened, []);
    const { projects, sessions } = client!.store.getState().snapshot;
    const projectId = projects[0].id;
    const sessionId = sessions[0].id;
    await click(button(host, retry));
    assert.deepEqual(control.requests.filter(r => r.method.endsWith(".create")).map(r => r.method),
      ["project.create", "team.create", "manager.create", "session.create"]);
    assert.deepEqual(control.requests.filter(r => r.method === "project.initRepoConfig").map(r => r.params.input), [
      { projectId },
      { projectId, ...(confirmPaths ? { confirmRepoConfigPaths: true } : {}) },
    ]);
    assert.deepEqual(opened, [sessionId]);
  });
}

test("repository command approvals expose the command fingerprint and forward a local decision", async t => {
  const control = new FakeControl();
  const calls: unknown[] = [];
  control.handle("project.decideCommandApproval", input => {
    calls.push(input);
    return { ...project(), commandApprovals: [{ ...project().commandApprovals![0], status: "approved" }] };
  });
  const current = project();
  const host = await mount(t, client => <RepoCommandApprovals client={client} project={current} />, control);
  assert.match(host.textContent ?? "", /Approve locally/);
  assert.match(host.textContent ?? "", /abcdef123456/);
  await click(host.querySelector<HTMLButtonElement>("button.btn-primary")!);
  assert.deepEqual(calls, [{ projectId: current.id, kind: "prepare", fingerprint: "abcdef1234567890", approve: true }]);
});

test("repository command approval surfaces the real repository conflict payload", async t => {
  const control = new FakeControl();
  control.handle("project.decideCommandApproval", () => {
    throw new FakeRpcError("Repository configuration changed. Reload .troupe before saving.", 1008, { currentRevision: 0 });
  });
  const host = await mount(t, client => <RepoCommandApprovals client={client} project={project()} />, control);
  await click(host.querySelector<HTMLButtonElement>("button.btn-primary")!);
  await new Promise(resolve => setImmediate(resolve));
  assert.match(host.textContent ?? "", /Reload \.troupe/);
});

const local = { ...project(), repoConfigMode: "local" as const, commandApprovals: [] };
const pathWarning = (path: string, file: string) => `Check local absolute path ${path} in .troupe/${file}`;

function confirmPaths(warnings: string[]): never {
  throw new FakeRpcError("Confirm local absolute paths before writing .troupe", -32602, { warnings });
}

async function tick(t: TestContext, ms = 1000) {
  await act(async () => { t.mock.timers.tick(ms); });
}

test("repository migration scans inline, groups personal paths separately from secrets and writes only on confirmation", async t => {
  const control = new FakeControl();
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const errors: string[] = [];
  const saved: Project[] = [];
  control.handle("project.initRepoConfig", ({ confirmRepoConfigPaths }) => {
    if (!confirmRepoConfigPaths) confirmPaths([
      pathWarning("/Users/alice/.config/troupe", "rules.md"),
      pathWarning("/home/bob/work", "project.json"),
      pathWarning("/home/bob/tool", "rules.md"),
      pathWarning("/home/bob/tool", "rules.md"),
    ]);
    return project();
  });
  const host = await mount(t, client => <RepoConfigMigration client={client} project={local}
    onProject={value => saved.push(value)} onError={message => errors.push(message)} />, control);
  await click(button(host, "Initialize .troupe/"));
  assert.match(host.textContent!, /Checking Project settings & commands/);
  assert.equal(host.querySelector(".badge-blue")?.textContent, "25%");
  await tick(t, 200);
  assert.match(host.textContent!, /Checking Project rules/);
  await tick(t, 200);
  assert.match(host.textContent!, /Checking Role rules/);
  await tick(t, 200);
  assert.match(host.textContent!, /Checking Board layout & widgets/);
  await tick(t);
  assert.deepEqual(errors, []);
  assert.ok(!host.querySelector('[role="alert"]'));
  assert.equal(host.querySelector(".badge-green")?.textContent, "No secrets found");
  assert.match(host.textContent!, /3 personal folder paths/);
  button(host, "Project rules (2)");
  button(host, "Prepare \/ Cleanup command (1)");
  assert.doesNotMatch(host.textContent!, /Initialize \.troupe|alice|bob/);
  assert.equal(button(host, "Show paths").getAttribute("aria-expanded"), "false");
  await click(button(host, "Show paths"));
  assert.match(host.textContent!, /Project settings → General/);
  assert.deepEqual([...host.querySelectorAll("code")].map(item => item.textContent).filter(item => item?.startsWith("/")),
    ["/Users/alice/.config/troupe", "/home/bob/tool", "/home/bob/work"]);
  await click(button(host, "Hide details"));
  assert.doesNotMatch(host.textContent!, /alice|bob/);
  await click(button(host, "Write anyway"));
  assert.match(host.textContent!, /Writing \.troupe/);
  await tick(t);
  assert.deepEqual(saved, [project()]);
  assert.deepEqual(control.requests.filter(r => r.method === "project.initRepoConfig").map(r => r.params.input), [
    { projectId: local.id },
    { projectId: local.id, confirmRepoConfigPaths: true },
  ]);
});

test("repository migration cancels cleanly, retries ordinary errors and ignores late replies after switching Projects", async t => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const control = new FakeControl();
  const updates: Project[] = [];
  const errors: string[] = [];
  let attempt = 0;
  control.handle("project.initRepoConfig", () => {
    if (++attempt === 1) throw new FakeRpcError("Machine disconnected", -32603);
    if (attempt === 2) confirmPaths([pathWarning("/home/bob", "rules.md")]);
    return project();
  });
  function Harness({ client }: { client: ControlClient }) {
    const [id, setId] = useState(local.id);
    return <>
      <button onClick={() => setId(id === local.id ? "project:other" : local.id)}>Switch</button>
      <RepoConfigMigration client={client} project={{ ...local, id }} onProject={value => updates.push(value)} onError={error => errors.push(error)} />
    </>;
  }
  const host = await mount(t, client => <Harness client={client} />, control);
  await click(button(host, "Initialize .troupe/"));
  await tick(t);
  assert.match(host.querySelector('[role="alert"]')!.textContent!, /Machine disconnected/);
  await click(button(host, "Retry"));
  await tick(t);
  await click(button(host, "Show paths"));
  await click(button(host, "Cancel"));
  assert.doesNotMatch(host.textContent!, /bob|Write anyway/);
  const release = control.holdOnce("project.initRepoConfig");
  await click(button(host, "Initialize .troupe/"));
  await click(button(host, "Switch"));
  await tick(t);
  button(host, "Initialize .troupe/");
  await click(button(host, "Switch"));
  await act(async () => release());
  await tick(t);
  assert.deepEqual(updates, []);
  assert.deepEqual(errors, ["Machine disconnected"]);
  button(host, "Initialize .troupe/");
});

async function migrationHome(t: TestContext, file: string, secret = false) {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const control = new FakeControl();
  const { project, snapshot, board, manager, team, role } = dialogFixture();
  project.directoryKind = "plain";
  project.repoConfigMode = "local";
  project.repoRoles = [];
  project.commandApprovals = [];
  const other = { ...role, id: "role:other", config: { ...role.config, name: "Other" } };
  snapshot.roles.unshift(other);
  team.config.roles.unshift({ ...team.config.roles[0], roleId: other.id, overrides: "Other rules" });
  board.widgets = [{ id: "builtin:ci-health", title: "CI health", modes: ["kpi"] }];
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "project", value: project } } });
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "manager", value: manager } } });
  control.handle("projectBoard.get", () => board);
  control.handle("projectBoard.close", () => null);
  control.handle("project.update", ({ config }) => ({ ...project, config }));
  control.handle("manager.update", ({ config }) => ({ ...manager, config }));
  control.handle("project.updateTeam", () => ({ ...board, revision: 2 }));
  control.handle("projectBoard.setPinned", () => ({ ...board, revision: 2 }));
  let scans = 0;
  control.handle("project.initRepoConfig", () => {
    if (++scans > 1) return { ...project, repoConfigMode: "repo" };
    if (secret) throw new FakeRpcError(`Invalid .troupe configuration: Remove credentials from .troupe/${file}`, -32602);
    confirmPaths([pathWarning("/Users/alice/data", file)]);
  });
  function Home({ client }: { client: ControlClient }) {
    const [repoEdit, setRepoEdit] = useState<RepoConfigEdit>();
    return <>
      <ProjectHome client={client} project={project} snapshot={snapshot} roleDefaultModels={{}} sidebarToggle={null} notices={null}
        openSession={() => {}} onEditProject={setRepoEdit} />
      {repoEdit && <EditProjectModal client={client} project={project} snapshot={snapshot} repoEdit={repoEdit}
        roleDefaultModels={{}} onNotify={() => {}} onProjectAction={() => {}} projectBusy={false} onClose={() => setRepoEdit(undefined)} />}
    </>;
  }
  const host = await mount(t, client => <Home client={client} />, control);
  await click(button(host, "Initialize .troupe/"));
  await tick(t);
  return { host, control, scans: () => scans };
}

test("Project Home edits Project rules from the drawer and rescans only after a successful save", async t => {
  const { host, control, scans } = await migrationHome(t, "rules.md");
  await click(button(host, "Project rules (1)"));
  const modal = () => host.querySelector('dialog[aria-label="Edit project settings"]')!;
  await click(button(modal(), "Cancel"));
  assert.equal(scans(), 1);
  await click(button(host, "Show paths"));
  await click(button(host, "Edit Project rules"));
  assert.equal(document.activeElement?.getAttribute("name"), "rules");
  await fill(modal().querySelector('[name="rules"]')!, "Use $HOME/data");
  control.handle("project.update", () => { throw new FakeRpcError("Failed save", -32603); });
  await click(button(modal(), "Save changes"));
  assert.match(modal().textContent!, /Failed save/);
  assert.equal(scans(), 1);
  control.handle("project.update", ({ config }) => ({ ...local, config }));
  await click(button(modal(), "Save changes"));
  assert.equal(scans(), 2);
  assert.match(host.textContent!, /Checking Project settings/);
  await tick(t);
  assert.ok(!host.querySelector(".repo-config-migration"));
});

test("Project Home opens command settings and cancels without rescanning", async t => {
  const { host, scans } = await migrationHome(t, "project.json");
  await click(button(host, "Prepare / Cleanup command (1)"));
  assert.equal(document.activeElement?.getAttribute("name"), "prepareCommand");
  await click(button(host.querySelector("dialog")!, "Cancel"));
  await tick(t);
  assert.equal(scans(), 1);
  button(host, "Write anyway");
});

test("Project Home blocks secrets and opens the Manager handbook before rescanning", async t => {
  const { host, scans, control } = await migrationHome(t, "manager.md", true);
  assert.equal(host.querySelector(".badge-red")?.textContent, "Secret detected");
  assert.match(host.querySelector('[role="alert"]')!.textContent!, /Cannot share yet.*Manager handbook.*Project settings/);
  assert.doesNotMatch(host.textContent!, /Write anyway|No secrets found|Remove credentials from .troupe/);
  await click(button(host, "Edit Manager handbook"));
  await fill(host.querySelector('dialog [name="handbook"]')!, "Public handbook");
  await click(button(host, "Save changes"));
  const update = control.requests.find(r => r.method === "manager.update");
  assert.equal(update?.params.input.config.handbook, "Public handbook");
  assert.equal(update?.params.input.config.scope, "Scope");
  assert.equal(scans(), 2);
});

test("Project Home preselects the affected Role and rescans after saving the override", async t => {
  const { host, scans } = await migrationHome(t, "roles/rd.md");
  await click(button(host, "RD role rules (1)"));
  const field = host.querySelector<HTMLTextAreaElement>('textarea[aria-label="Project role rules"]')!;
  assert.equal(field.value, "Saved overrides");
  await fill(field, "Use $HOME/data");
  await click(button(host, "Save roles"));
  assert.equal(scans(), 2);
});

test("Project Home opens Board widgets and rescans only when a Widget change succeeds", async t => {
  const { host, scans } = await migrationHome(t, "dashboard.json");
  await click(button(host, "Board widgets (1)"));
  await click(button(host, "Close widget library"));
  assert.equal(scans(), 1);
  await click(button(host, "Board widgets (1)"));
  await click(button(host, "Add CI health"));
  assert.equal(scans(), 2);
});

test("Project Home keeps the short scan visible if the control plane publishes repository mode before the reply", async t => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const control = new FakeControl();
  const { project, snapshot, board } = dialogFixture();
  project.directoryKind = "plain";
  project.repoConfigMode = "local";
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "project", value: project } } });
  control.handle("projectBoard.get", () => board);
  control.handle("projectBoard.close", () => null);
  let publish: (project: Project) => void;
  control.handle("project.initRepoConfig", () => {
    const updated = { ...project, repoConfigMode: "repo" as const };
    publish(updated);
    return updated;
  });
  function Home({ client }: { client: ControlClient }) {
    const [current, setCurrent] = useState(project);
    publish = setCurrent;
    return <ProjectHome client={client} project={current} snapshot={snapshot} roleDefaultModels={{}}
      sidebarToggle={null} notices={null} openSession={() => {}} />;
  }
  const host = await mount(t, client => <Home client={client} />, control);
  await click(button(host, "Initialize .troupe/"));
  assert.match(host.textContent!, /Checking Project settings/);
  assert.ok(!host.querySelector(".repo-config-status"));
  await tick(t);
  assert.ok(host.querySelector(".repo-config-status"));
  assert.ok(!host.querySelector(".repo-config-migration"));
});

test("repository migration remains visible for a legacy Project without repoConfigMode", async t => {
  const control = new FakeControl();
  const current = { ...project(), repoConfigMode: undefined };
  const host = await mount(t, client => <RepoConfigMigration client={client} project={current} />, control);
  assert.match(host.textContent ?? "", /Initialize \.troupe\//);
});

test("TeamConfigDialog confirms personal paths and uses the authoritative fingerprint for a joint save", async t => {
  const fixture = dialogFixture();
  const control = new FakeControl();
  const updates: RpcMethods["project.update"]["params"]["input"][] = [];
  control.handle("project.get", () => ({ ...fixture.project, repoConfigFingerprint: "new-fingerprint", config: { ...fixture.project.config, rules: "Current rules" } }));
  control.handle("project.update", input => {
    updates.push(input);
    if (!input.confirmRepoConfigPaths) confirmPaths([pathWarning("/home/alice/scripts", "rules.md")]);
    return { ...fixture.project, repoConfigFingerprint: "saved-fingerprint", config: input.config };
  });
  const client = new ControlClient(control.open, "dialog-save-test");
  client.start();
  const host = document.body.appendChild(document.createElement("div"));
  const root = createRoot(host);
  t.after(() => act(() => { root.unmount(); client.stop(); host.remove(); }));
  function Harness() {
    const [roles, setRoles] = useState<TeamRole[]>([fixture.teamRole]);
    return <TeamConfigDialog
    client={client}
    snapshot={fixture.snapshot}
    controlMachineId={null}
    roleDefaultModels={{}}
    catalog={fixture.snapshot.roles}
    profiles={buildModelOptions(fixture.snapshot, null)}
    roles={roles}
    savedRoles={[fixture.teamRole]}
    saving={false}
    error={null}
    onChangeRoles={setRoles}
    onDiscard={() => {}}
    onClose={() => {}}
    onSaveTeam={async () => true}
    revision={fixture.board.revision}
    project={fixture.project}
    managers={fixture.board.managers}
    selectedManagerId={fixture.manager.id}
    teams={new Map(fixture.board.teams.map(team => [team.id, team]))}
    boardReady={true}
    retrying={false}
    onSelectManager={() => {}}
    onRetryBoard={() => {}}
    board={fixture.board}
    />;
  }
  await act(async () => root.render(<Harness />));
  const dialog = host.querySelector<HTMLElement>("dialog.home-team-dialog")!;
  await fill(dialog.querySelector<HTMLTextAreaElement>("textarea[aria-label='Project role rules']")!, "Layer 3 edit");
  await click([...dialog.querySelectorAll<HTMLButtonElement>("[role='tab']")].find(button => button.textContent?.includes("Project rules"))!);
  await fill(dialog.querySelector<HTMLTextAreaElement>("textarea[aria-label='Project rules']")!, "Layer 2 edit");
  await click([...dialog.querySelectorAll<HTMLButtonElement>("button")].find(button => button.textContent?.includes("Save to .troupe/"))!);
  assert.match(dialog.textContent!, /home\/alice\/scripts/);
  await click(button(dialog, "Confirm repository paths"));
  assert.equal(updates[0].expectedRepoConfigFingerprint, "new-fingerprint");
  assert.deepEqual(updates[1], { ...updates[0], confirmRepoConfigPaths: true });
});

test("TeamConfigDialog shows and clears a real repository conflict from the save action", async t => {
  const fixture = dialogFixture();
  const control = new FakeControl();
  control.handle("project.reloadRepoConfig", () => ({ ...fixture.project, repoConfigFingerprint: "reloaded", config: { ...fixture.project.config, rules: "Reloaded rules" } }));
  const client = new ControlClient(control.open, "dialog-conflict-test");
  client.start();
  const host = document.body.appendChild(document.createElement("div"));
  const root = createRoot(host);
  t.after(() => act(() => { root.unmount(); client.stop(); host.remove(); }));
  await act(async () => root.render(<TeamConfigDialog
    client={client}
    snapshot={fixture.snapshot}
    controlMachineId={null}
    roleDefaultModels={{}}
    catalog={fixture.snapshot.roles}
    profiles={buildModelOptions(fixture.snapshot, null)}
    roles={[fixture.teamRole]}
    savedRoles={[fixture.teamRole]}
    saving={false}
    error={null}
    onChangeRoles={() => {}}
    onClearError={() => {}}
    onDiscard={() => {}}
    onClose={() => {}}
    onSaveTeam={async () => { throw new FakeRpcError("Repository configuration changed. Reload .troupe before saving.", 1008, { currentRevision: 0 }); }}
    revision={fixture.board.revision}
    project={fixture.project}
    managers={fixture.board.managers}
    selectedManagerId={fixture.manager.id}
    teams={new Map(fixture.board.teams.map(team => [team.id, team]))}
    boardReady={true}
    retrying={false}
    onSelectManager={() => {}}
    onRetryBoard={() => {}}
    board={fixture.board}
  />));
  const dialog = host.querySelector<HTMLElement>("dialog.home-team-dialog")!;
  await click([...dialog.querySelectorAll<HTMLButtonElement>("[role='tab']")].find(button => button.textContent?.includes("Project rules"))!);
  await fill(dialog.querySelector<HTMLTextAreaElement>("textarea[aria-label='Project rules']")!, "Unsaved rules");
  await click([...dialog.querySelectorAll<HTMLButtonElement>("button")].find(button => button.textContent?.includes("Save to .troupe/"))!);
  assert.match(dialog.textContent ?? "", /Reload \.troupe/);
  await click([...dialog.querySelectorAll<HTMLButtonElement>("button")].find(button => button.textContent?.includes("Reload .troupe/"))!);
  assert.equal(dialog.querySelector<HTMLTextAreaElement>("textarea[aria-label='Project rules']")?.value, "Reloaded rules");
  assert.equal([...dialog.querySelectorAll<HTMLButtonElement>("button")].filter(button => button.textContent?.includes("Reload .troupe/")).length, 1);
});

test("repository role lookup uses the project-scoped synthetic ID", () => {
  const current = project();
  assert.equal(repoRoleSyntheticId(current.id, "review"), "role:repo:project_repo-ui:review");
  assert.equal(repoRoleForMember(current, repoRoleSyntheticId(current.id, "review"))?.status, "projectOnly");
});

test("repository status counts only the selected Manager Team files and reloads", async t => {
  const control = new FakeControl();
  const current = { ...project(), config: { ...project().config, rules: "Project rules" } };
  const role: Role = { id: "role:review", config: { name: "Reviewer", instructions: "", writesCode: false } };
  const board: ProjectBoardState = {
    projectId: current.id,
    revision: 1,
    undoDepth: 0,
    integrationBranch: "main",
    managers: [
      { id: "manager:one", projectId: current.id, config: { name: "One", defaultTeamId: "team:one", cliOrder: ["p-one"], scope: "scope", handbook: "handbook" } },
      { id: "manager:two", projectId: current.id, config: { name: "Two", defaultTeamId: "team:two", cliOrder: ["p-two"], scope: "scope", handbook: "handbook" } },
    ],
    teams: [
      { id: "team:one", projectId: current.id, config: { name: "One", roles: [{ roleId: role.id, count: 0, cliOrder: ["p-one"], overrides: "one", skills: [] }] } },
      { id: "team:two", projectId: current.id, config: { name: "Two", roles: [{ roleId: role.id, count: 0, cliOrder: ["p-two"], overrides: "two", skills: [] }] } },
    ],
    customWidgets: [],
    diagnostics: {},
    approvals: [],
    widgets: [],
    layout: [],
    snapshots: {},
  };
  const updates: Project[] = [];
  control.handle("project.reloadRepoConfig", () => {
    const updated = { ...current, repoConfigFingerprint: "reloaded" };
    updates.push(updated);
    return updated;
  });
  const host = await mount(t, client => <RepoConfigStatus client={client} project={current} board={board} onProject={updated => updates.push(updated)} />, control);
  assert.match(host.textContent ?? "", /4 files active/);
  await click([...host.querySelectorAll<HTMLButtonElement>("button")].find(button => button.textContent?.includes("Reload"))!);
  assert.equal(updates.at(-1)?.repoConfigFingerprint, "reloaded");
});

test("repository role resolution forwards Create global and Bind existing actions", async t => {
  const control = new FakeControl();
  const current = { ...project(), repoRoles: [{ ...project().repoRoles![0], status: "unresolved" as const }] };
  const role = current.repoRoles![0];
  const calls: unknown[] = [];
  control.handle("project.resolveRepoRole", input => {
    calls.push(input);
    return { ...current, repoRoles: [{ ...role, status: input.action === "projectOnly" ? "projectOnly" : "bound", roleId: input.roleId ?? "role:reviewer" }] };
  });
  const catalog: Role[] = [
    { id: "role:reviewer", config: { name: "Reviewer", instructions: "", writesCode: false } },
    { id: "role:qa", config: { name: "QA", instructions: "", writesCode: true } },
  ];
  const host = await mount(t, client => <RepoRoleResolution client={client} project={current} role={role} catalog={catalog} />, control);
  await click([...host.querySelectorAll<HTMLButtonElement>("button")].find(button => button.textContent?.includes("Create global"))!);
  assert.equal((calls[0] as { action: string }).action, "createGlobal");
  const select = host.querySelector<HTMLSelectElement>("select")!;
  await act(async () => {
    select.value = "role:qa";
    select.dispatchEvent(new window.Event("change", { bubbles: true }));
  });
  await click([...host.querySelectorAll<HTMLButtonElement>("button")].find(button => button.textContent?.includes("Bind existing"))!);
  assert.deepEqual(calls[1], { projectId: current.id, role: role.role, action: "bindExisting", roleId: "role:qa" });
});
