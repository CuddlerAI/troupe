import assert from "node:assert/strict";
import test from "node:test";
import { profileDisplayName } from "../src/cli-flags";
import { ControlClient } from "../src/control-client";
import { emptySnapshot } from "../src/domain-state";
import type { ArchiveProgress, Manager, Pane, Project, Role } from "../src/generated/contract";
import { buildTreeMenuItems, type TreeMenuActions, type TreeMenuTarget } from "../src/tree-context-menu";
import { sessionScenario, startingManager } from "./session-scenario";
import { pane } from "./terminal-scenario";

function fixture() {
  const base = sessionScenario();
  base.start();
  const session = base.update({});
  const worktree = base.updateWorktree({});
  const role: Role = { id: "role:review", config: { name: "Reviewer", instructions: "", writesCode: false } };
  const instance = { ...pane("pane:rev", "Reviewer-1", "primary/t2"), role: { roleId: role.id, agent: "reviewer-1" },
    currentProfileId: "cli:first" };
  worktree.frozenTeam.team.config.roles = [{ roleId: role.id, count: 1, overrides: "", skills: [], cliOrder: ["cli:first", "cli:next"] }];
  const actions: TreeMenuActions = {
    confirm: () => assert.fail(),
    client: new ControlClient(base.control.open, "test"), snapshot: emptySnapshot(), controlMachineId: null,
    onSelectTarget: () => assert.fail(), onCreateSession: () => assert.fail(),
    onEditProject: () => assert.fail(), onRenameTask: () => assert.fail(),
    projectBusy: false, onProjectAction: () => assert.fail(),
    onToggleProject: () => assert.fail(), onNotify: assert.fail,
  };
  function choices(target: TreeMenuTarget) {
    return buildTreeMenuItems(target, actions).flatMap(item => "label" in item && !item.disabled ? [item.label] : []);
  }
  const project: Project = { id: base.projectId, hostingAccess: "ready", config: { name: "Project", primaryMachineId: instance.machineId,
    repositories: [{ machineId: instance.machineId, path: "/repo" }] } };
  const manager: Manager = { id: session.managerId, projectId: project.id, config: { name: "Manager", handbook: "",
    scope: "project", defaultTeamId: session.teamId, cliOrder: ["cli:first", "cli:next"] } };
  return { session, worktree, instance, role, actions, choices, project, manager };
}

test("a role pane with a next frozen tier offers a switch without waiting for a blocked action", () => {
  const { session, worktree, instance, role, choices } = fixture();
  const target = { kind: "role-pane" as const, session, worktree, pane: instance, role };
  assert.ok(choices(target).includes("Switch to next tier"));
  assert.ok(!choices({ ...target, pane: { ...instance, currentProfileId: "cli:next" } }).includes("Switch to next tier"));
});

test("project actions follow its manager, repository type, tasks and registered paths", () => {
  const { choices, project, manager } = fixture();
  assert.deepEqual(choices({ kind: "project", project, manager, git: true, hasTasks: true }), [
    "New task", "Edit project settings...", "Check PR access", "Expand all tasks", "Collapse all tasks", "Copy path", "Close project",
  ]);
  assert.deepEqual(choices({ kind: "project", project: { ...project, config: { ...project.config, repositories: [] } },
    git: false, hasTasks: false }), ["Edit project settings...", "Close project"]);
});

test("project lifecycle menus separate close and restrict closed projects to reopen, settings and removal", async () => {
  const { choices, project, manager, actions } = fixture();
  const active = { kind: "project" as const, project, manager, git: true, hasTasks: true };
  const closed = { ...active, project: { ...project, closed: true } };
  assert.deepEqual(choices(closed), ["Reopen project", "Edit project settings...", "Remove project..."]);
  const calls: [Project, string][] = [];
  actions.onProjectAction = (target, action) => calls.push([target, action]);
  const menu = buildTreeMenuItems(active, actions);
  const separator = menu.at(-2);
  assert.ok(separator && "separator" in separator);
  for (const [target, label] of [[active, "Close project"], [closed, "Reopen project"], [closed, "Remove project..."]] as const) {
    const item = buildTreeMenuItems(target, actions).find(entry => "label" in entry && entry.label === label);
    assert.ok(item && "label" in item && item.onSelect);
    assert.equal(!!item.danger, label === "Remove project...");
    await item.onSelect();
  }
  assert.deepEqual(calls, [[project, "close"], [closed.project, "reopen"], [closed.project, "remove"]]);
  actions.projectBusy = true;
  assert.ok(!choices(active).includes("Close project"));
  assert.ok(!choices(closed).includes("Reopen project") && !choices(closed).includes("Remove project..."));
});

test("open PR CI hides Archive task in the tree menu until checks finish", () => {
  const { session, worktree, choices } = fixture();
  session.phase = "delivered";
  const target = { kind: "session" as const, session, worktree };
  worktree.deliveryBranches = [{ branch: "rd/fix", prUrl: "https://example.org/pull/42", state: "open", ciStatus: "running" }];
  assert.ok(!choices(target).includes("Archive task"));
  worktree.deliveryBranches[0].ciStatus = "failed";
  assert.ok(choices(target).includes("Archive task"));
});

test("Archive task stays available during Manager activity but hides for Role work and archiving", () => {
  const { session, worktree, instance, actions } = fixture();
  session.phase = "delivered";
  const target = { kind: "session" as const, session, worktree, activePanes: [instance] };
  const offersArchive = () => buildTreeMenuItems(target, actions).some(item => "label" in item && item.label === "Archive task");
  const switching = { kind: "switching", cause: "manual", from: "cli:first", to: "cli:next" } as const;
  const working = { kind: "known", activity: { kind: "working" } } as const;
  for (const state of [working, switching]) {
    instance.state = state;
    assert.equal(offersArchive(), false, "Use live Pane states to hide Archive task during work and switches");
    instance.state = { kind: "known", activity: { kind: "done" } };
    assert.equal(offersArchive(), true);
    session.managerState = state;
    assert.equal(offersArchive(), true, "Keep Archive task while only the Manager works or switches");
    session.managerState = { kind: "known", activity: { kind: "idle" } };
    assert.equal(offersArchive(), true);
  }
  session.conversationState = { kind: "replying" };
  assert.equal(offersArchive(), true, "Keep Archive task while only the Manager replies");
  session.conversationState = { kind: "ready" };
  assert.equal(offersArchive(), true);
  worktree.archiveProgress = { status: "running", step: "preflight" };
  assert.equal(offersArchive(), false);
});

test("task actions distinguish drafts, preparation failures, delivered work and archive records", () => {
  const { session, worktree, choices } = fixture();
  assert.deepEqual(choices({ kind: "session", session: { ...session, phase: "draft", worktreeId: null }, hasTeam: true }),
    ["Open conversation", "Open task board", "Rename task...", "Archive draft", "Delete draft..."]);
  assert.deepEqual(choices({ kind: "session", session: { ...session, phase: "draft", worktreeId: null }, hasTeam: false }),
    ["Open conversation", "Rename task...", "Archive draft", "Delete draft..."]);
  assert.deepEqual(choices({ kind: "session", session }), ["Open conversation"], "A bound task needs its Worktree before it can be edited");
  assert.deepEqual(choices({ kind: "session", session, worktree }), ["Open conversation", "Open task board", "Rename task...", "Abandon task..."]);
  assert.deepEqual(choices({ kind: "session", session, worktree: { ...worktree, activity: {
    kind: "blocked", actions: ["retryPrepare", "abandon"], reason: "error", message: "Failed",
  } } }), ["Open conversation", "Open task board", "Rename task...", "Retry preparation", "Abandon task..."]);
  assert.deepEqual(choices({ kind: "session", session: { ...session, phase: "delivered" }, worktree }),
    ["Open conversation", "Open task board", "Rename task...", "Archive task", "Abandon task..."]);
  assert.deepEqual(choices({ kind: "session", session: { ...session, phase: "archived" } }), ["Open conversation"]);
  assert.deepEqual(choices({ kind: "archived-session", session: { ...session, phase: "archived" } }),
    ["View archive", "View board replay", "Delete archived task..."]);
});

test("manager terminal, recovery and next tier require matching session state", () => {
  const { session, worktree, manager, choices } = fixture();
  const target = { kind: "manager" as const, session, worktree, manager };
  assert.deepEqual(choices(target), ["Focus conversation", "Open Manager terminal", "Switch to next model tier"]);
  assert.deepEqual(choices({ ...target, session: { ...session, managerTerminal: null, currentProfileId: "cli:next",
    managerState: { kind: "known", activity: { kind: "blocked", reason: "error", message: "Stopped", actions: ["relaunch"] } } } }),
    ["Focus conversation", "Relaunch Manager"]);
  assert.deepEqual(choices({ ...target, session: { ...session, managerTerminal: null, currentProfileId: "cli:next",
    managerState: { kind: "known", activity: { kind: "blocked", reason: "auth", message: "Log in", actions: ["resume"] } } } }),
    ["Focus conversation", "Resume conversation"]);
});

test("a starting Manager allows queued dispatch and draft actions but no profile switch or terminal", () => {
  const { session, manager, role, choices } = fixture();
  const draft = { ...session, ...startingManager, phase: "draft" as const, worktreeId: null };
  assert.deepEqual(choices({ kind: "manager", session: draft, manager }), ["Focus conversation"],
    "Do not offer a CLI Profile switch before the Manager starts.");
  assert.deepEqual(choices({ kind: "idle-role", roleId: role.id, roleName: role.config.name, session: draft }), ["Dispatch task...", "View role config"]);
  assert.deepEqual(choices({ kind: "session", session: draft, hasTeam: true }),
    ["Open conversation", "Open task board", "Rename task...", "Archive draft", "Delete draft..."]);
});

test("destructive tree actions carry the danger style", () => {
  const { session, worktree, instance, actions } = fixture();
  function dangerLabels(target: TreeMenuTarget) {
    return buildTreeMenuItems(target, actions).flatMap(item => "label" in item && item.danger ? [item.label] : []);
  }
  assert.deepEqual(dangerLabels({ kind: "session", session, worktree }), ["Abandon task..."]);
  assert.deepEqual(dangerLabels({ kind: "session", session: { ...session, phase: "draft", worktreeId: null } }), ["Delete draft..."]);
  assert.deepEqual(dangerLabels({ kind: "archived-session", session: { ...session, phase: "archived" } }), ["Delete archived task..."]);
  assert.deepEqual(dangerLabels({ kind: "shell-pane", session, worktree, pane: { ...instance, role: null } }), ["Close pane..."]);
});

test("the Manager menu starts at the second tier when its current profile is missing from the revised order", () => {
  const { session, worktree, manager, choices } = fixture();
  const target = { kind: "manager" as const, session: { ...session, currentProfileId: "cli:removed" }, worktree, manager };
  assert.ok(choices(target).includes("Switch to next model tier"), "The revised order has a second tier");
  const singleTier: Manager = { ...manager, config: { ...manager.config, cliOrder: ["cli:first"] } };
  assert.ok(!choices({ ...target, manager: singleTier }).includes("Switch to next model tier"), "A single-tier order has no fallback");
});

test("role groups offer the grid, another pane and configuration, and on-call roles can dispatch before the worktree starts", () => {
  const { session, role, worktree, choices } = fixture();
  const group = { kind: "role-group" as const, session, worktree, roleId: role.id, roleName: role.config.name };
  assert.deepEqual(choices(group), ["Open terminals grid", "Add Reviewer pane", "View role config"]);
  const idle = { kind: "idle-role" as const, roleId: role.id, roleName: role.config.name, session };
  assert.deepEqual(choices({ ...idle, worktree }), ["Dispatch task...", "Spawn Reviewer pane directly", "View role config"]);
  assert.deepEqual(choices({ ...idle, session: { ...session, phase: "draft", worktreeId: null } }), ["Dispatch task...", "View role config"]);
});

test("all role panes can select a CLI Profile bound to another Machine", () => {
  const { session, worktree, instance, project, role, actions } = fixture();
  const profile = { id: "remote", config: { name: "Remote model", machineId: "machine:remote", model: "remote", cli: "codex" as const, flags: [] } };
  actions.snapshot.cliProfiles = [profile];
  for (const config of [role.config, { ...role.config, writesCode: true }, { ...role.config, name: "QA" }]) {
    const target = { kind: "role-pane" as const, session, worktree, pane: instance, project, role: { ...role, config } };
    const item = buildTreeMenuItems(target, actions).find(item => item.id === "profile");
    assert.ok(item && "submenu" in item);
    assert.ok(item.submenu?.some(entry => entry.id === profile.id && entry.label.includes("Remote model")));
  }
});

test("a shell has only its own operations and archive freezing keeps views and copies available", () => {
  const { session, worktree, instance, role, manager, choices } = fixture();
  const shell = { kind: "shell-pane" as const, session, worktree, pane: { ...instance, role: null } };
  assert.deepEqual(choices(shell), ["Focus terminal", "Copy pane name", "Close pane..."]);
  const blockedPane: Pane = { ...instance, automaticModel: false, state: { kind: "known", activity: {
    kind: "blocked", actions: ["resume", "relaunch", "nextLevel"], reason: "error", message: "Stopped",
  } } };
  const target = { kind: "role-pane" as const, session, worktree, pane: blockedPane, role };
  assert.deepEqual(choices(target), ["Focus terminal", "Inspect handoff & reports", "Model & tier order", "View role config", "Add Reviewer pane", "Switch to next tier",
    "Return to automatic tier", "Resume", "Relaunch", "Reassign role...", "Copy pane name", "Close pane..."]);
  const progressStates: ArchiveProgress[] = [{ status: "running", step: "preflight" },
    { status: "blocked", step: "readConversation", reason: "Unavailable" }, { status: "completed", pending: [] }];
  for (const archiveProgress of progressStates) {
    const frozen = { ...worktree, archiveProgress };
    assert.deepEqual(choices({ ...target, worktree: frozen }), ["Focus terminal", "Inspect handoff & reports", "Model & tier order",
      ...(archiveProgress.status === "completed" ? [] : ["View role config"]), "Copy pane name"]);
    assert.deepEqual(choices({ ...shell, worktree: frozen }), ["Focus terminal", "Copy pane name"]);
    assert.deepEqual(choices({ kind: "session", session, worktree: frozen }), ["Open conversation", "Open task board"]);
    assert.deepEqual(choices({ kind: "manager", session, manager, worktree: frozen }), ["Focus conversation", "Open Manager terminal"]);
    assert.deepEqual(choices({ kind: "idle-role", session, roleId: role.id, roleName: "Reviewer", worktree: frozen }), ["View role config"]);
  }
  assert.deepEqual(choices({ ...target, session: { ...session, phase: "abandoning" } }),
    ["Focus terminal", "Inspect handoff & reports", "Model & tier order", "View role config", "Copy pane name"]);
  assert.deepEqual(choices({ kind: "session", session: { ...session, phase: "abandoning" }, worktree }), ["Open conversation", "Open task board"]);
});

test("Switch CLI Profile submenu distinguishes default, auto-named flagged and custom-labeled profiles without duplicating machine names", () => {
  const { session, worktree, instance, project, role, actions } = fixture();
  const gpuBox = {
    id: "machine:gpu", config: { name: "gpu-box-01", canSleep: false }, address: { kind: "ssh" as const, host: "gpu-box-01" },
    connection: "online" as const, setup: { kind: "ready" as const }, hcVersionStatus: "supported" as const, toolHealth: [], cliHealth: [],
  };
  const worker = { ...gpuBox, id: "machine:worker", config: { name: "worker", canSleep: false } };
  actions.snapshot.machines = [gpuBox, worker];
  const base = { machineId: gpuBox.id, cli: "codex" as const, model: "gpt-6.3-astra", reasoning: "max" };
  actions.snapshot.cliProfiles = [
    { id: "p-simple", config: { name: "fast-model", machineId: worker.id, cli: "codex", model: "fast-model", flags: [] } },
    { id: "p-default", config: { ...base, name: "gpu-box-01 · gpt-6.3-astra · max", flags: [] } },
    { id: "p-auto", config: { ...base, flags: ["-p", "custom"], name: profileDisplayName("gpu-box-01", { ...base, flags: ["-p", "custom"] }) } },
    { id: "p-work", config: { ...base, flags: ["-p", "custom"], name: "Work · max" } },
    { id: "p-custom", config: { ...base, flags: ["-p", "custom"], name: "custom · max" } },
  ];
  const target = { kind: "role-pane" as const, session, worktree, pane: instance, project, role };
  const item = buildTreeMenuItems(target, actions).find(entry => entry.id === "profile");
  assert.ok(item && "submenu" in item && item.submenu);
  const labels = item.submenu.map(entry => entry.label);
  assert.deepEqual(labels, [
    "worker · fast-model",
    "gpu-box-01 · gpt-6.3-astra · max",
    "gpu-box-01 · gpt-6.3-astra · max · -p custom",
    "gpu-box-01 · gpt-6.3-astra · max · -p custom · Work",
    "gpu-box-01 · gpt-6.3-astra · max · -p custom · custom",
  ]);
  assert.equal(new Set(labels).size, 5);
  assert.ok(labels.every(label => !label.includes("gpu-box-01 · gpu-box-01")));
});

test("Plain folder Pane context menu keeps remote CLI Profiles visible and disabled", () => {
  const { session, worktree, instance, project, role, actions } = fixture();
  actions.snapshot.cliProfiles = [
    { id: "local", config: { name: "Local model", cli: "codex", model: "local", flags: [] } },
    { id: "remote", config: { name: "Remote model", machineId: "machine:remote", cli: "codex", model: "remote", flags: [] } },
  ];
  const menu = buildTreeMenuItems({ kind: "role-pane", session, worktree, pane: instance, role, project: { ...project, directoryKind: "plain" } }, actions);
  const item = menu.find(item => item.id === "profile");
  assert.ok(item && "submenu" in item);
  const remote = item.submenu?.find(entry => entry.id === "remote");
  assert.equal(remote?.disabled, true);
  assert.match(remote.label, /Requires Git/);
  assert.equal(item.submenu?.find(entry => entry.id === "local")?.disabled, false);
});
