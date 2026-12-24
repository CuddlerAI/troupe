import assert from "node:assert/strict";
import test from "node:test";
import { emptySnapshot } from "../src/domain-state";
import type { CliProfile, Role, TeamRole } from "../src/generated/contract";
import { resolveRoleConfigView } from "../src/role-config-view";
import { repoRoleSyntheticId } from "../src/repo-config";
import { sessionScenario } from "./session-scenario";
import { pane } from "./terminal-scenario";

const role: Role = {
  id: "role:review", config: { name: "Reviewer", writesCode: false, instructions: "\n  ## Review changes\nKeep the evidence." },
  sourceLink: { originalPath: "/roles/review.md", status: "intact" },
};
const member: TeamRole = {
  roleId: role.id, count: 2, cliOrder: ["cli:one", "cli:missing"], overrides: "Keep raw logs.",
  skills: [{ packId: "pack:delivery", skill: "review" }],
};
const profile: CliProfile = { id: "cli:one", config: {
  cli: "codex", name: "Review CLI", model: "model-at-launch", reasoning: "high", flags: [],
} };

function configScenario() {
  const base = sessionScenario();
  const session = base.update({});
  const snapshot = emptySnapshot();
  const worktree = base.updateWorktree({ frozenTeam: {
    roles: [role], cliProfiles: [profile],
    team: { id: session.teamId, projectId: base.projectId, config: { name: "Delivery", roles: [member] } },
  } });
  snapshot.roles = [role];
  snapshot.managers = [{ id: base.managerId, projectId: base.projectId, config: {
    name: "Manager", scope: "", defaultTeamId: session.teamId, cliOrder: ["cli:one"], handbook: "",
  } }];
  snapshot.projects = [{ id: base.projectId, hostingAccess: "ready", config: {
    name: "Project", primaryMachineId: worktree.primaryMachineId, repositories: [], rules: "Today's project rules.",
  } }];
  return { snapshot, session, worktree };
}

test("a running task shows its frozen role and model order with live project rules", () => {
  const { snapshot, session, worktree } = configScenario();
  snapshot.roles = [{ ...role, config: { ...role.config, instructions: "New template" },
    sourceLink: { originalPath: "/roles/review.md", status: "broken" } }];
  snapshot.cliProfiles = [{ ...profile, id: "cli:missing" }];
  const view = resolveRoleConfigView(snapshot, session, worktree, role.id);
  assert.ok(view);
  assert.equal(view.name, "Reviewer");
  assert.equal(view.access, "Read-only");
  assert.equal(view.description, "Review changes");
  assert.deepEqual(view.sourceLink, { originalPath: "/roles/review.md", status: "broken" });
  assert.equal(view.templateStatus, "updated");
  assert.deepEqual(view.tiers, [
    { id: "cli:one", label: "machine:primary · model-at-launch · high" },
    { id: "cli:missing", label: "Deleted (cli:missing)" },
  ]);
  assert.deepEqual(view.layers, [
    { name: "1 · Global role", source: "Frozen", text: role.config.instructions },
    { name: "2 · Project rules", source: "Live · read on pane launch", text: "Today's project rules." },
    { name: "3 · Project role rules", source: "Frozen", text: "Keep raw logs." },
  ]);
  assert.equal(view.composed, "\n  ## Review changes\nKeep the evidence.\n\nToday's project rules.\n\nKeep raw logs.");
  assert.deepEqual(view.skills, [{ packId: "pack:delivery", skill: "review" }]);
  assert.equal(view.draftRequest, null);
});

test("a frozen project-only role skips Layer 1 without reporting a deleted global role", () => {
  const { snapshot, session, worktree } = configScenario();
  const synthetic = repoRoleSyntheticId("project:troupe", "review");
  const projectOnlyRole = { ...role, id: synthetic };
  const projectOnlyMember = { ...member, roleId: synthetic, overrides: "Project-specific review rules." };
  worktree.frozenTeam.roles = [projectOnlyRole];
  worktree.frozenTeam.team.config.roles = [projectOnlyMember];
  snapshot.roles = [projectOnlyRole];
  snapshot.projects[0].repoRoles = [{ role: "review", name: "Reviewer", writesCode: false, status: "projectOnly", roleId: null }];
  const view = resolveRoleConfigView(snapshot, session, worktree, synthetic);
  assert.ok(view);
  assert.equal(view.templateStatus, "current");
  assert.equal(view.layers[0].text, "");
  assert.deepEqual(view.layers.map(layer => layer.text), ["", "Today's project rules.", "Project-specific review rules."]);
});

test("running Role config skips blank layers without trimming the frozen instructions or role rules", () => {
  const { snapshot, session, worktree } = configScenario();
  snapshot.projects[0].config.rules = " \n\t ";
  const frozen = { ...member };
  worktree.frozenTeam.team.config.roles = [frozen];
  frozen.overrides = "  Keep the indentation.\n";
  assert.equal(resolveRoleConfigView(snapshot, session, worktree, role.id)?.composed,
    role.config.instructions + "\n\n  Keep the indentation.\n");
  frozen.overrides = "   ";
  assert.equal(resolveRoleConfigView(snapshot, session, worktree, role.id)?.composed, role.config.instructions);
});

test("role instances retain their own machine, current model and selection mode", () => {
  const { snapshot, session, worktree } = configScenario();
  snapshot.machines = [{ id: "machine:primary", config: { name: "Primary", canSleep: false },
    address: { kind: "control" }, hcVersionStatus: "supported", setup: { kind: "ready" }, connection: "online",
    cliHealth: [], toolHealth: [] }];
  const first = { ...pane("pane:1", "Review one", "one"), role: { roleId: role.id, agent: "reviewer-1" },
    currentProfileId: "cli:one" };
  const second = { ...first, id: "pane:2", name: "Review two", role: { ...first.role, agent: "reviewer-2" },
    machineId: "machine:other", currentProfileId: "cli:two", automaticModel: false };
  worktree.frozenTeam.cliProfiles.push({ id: "cli:two", config: { ...profile.config, model: "second-model" } });
  snapshot.panes = [
    first, second, { ...first, id: "pane:3", currentProfileId: "cli:gone" },
    { ...first, id: "pane:4", currentProfileId: null },
    { ...second, id: "manual-outside-order", currentProfileId: null, state: { kind: "known", activity: { kind: "working" } } },
    { ...first, id: "closed", state: { kind: "closed" } },
    { ...first, id: "shell", role: null }, { ...first, id: "other-task", worktreeId: "other" },
  ];
  const view = resolveRoleConfigView(snapshot, session, worktree, role.id, "machine:other");
  assert.ok(view);
  assert.deepEqual(view.instances.map(({ id, model }) => [id, model]), [
    ["pane:1", "model-at-launch · high"], ["pane:3", "Deleted (cli:gone)"], ["pane:4", "Not started"],
    ["manual-outside-order", "Outside configured tiers"], ["pane:2", "second-model · high"],
  ]);
  assert.deepEqual(view.instances.filter(instance => instance.id === first.id || instance.id === second.id), [
    { id: "pane:1", name: "Review one", agent: "reviewer-1", machine: "Primary", model: "model-at-launch · high", mode: "Auto" },
    { id: "pane:2", name: "Review two", agent: "reviewer-2", machine: "Control plane", model: "second-model · high", mode: "Manual" },
  ]);
});

test("a deleted template added after launch keeps its frozen prompt and model order", () => {
  const { snapshot, session, worktree } = configScenario();
  const addedRole = { id: "role:expert", config: { name: "Expert", instructions: "Review the design." } };
  worktree.addedRoles = [{
    role: addedRole, member: { ...member, roleId: addedRole.id, overrides: "", cliOrder: ["cli:added", "cli:one"] },
    cliProfiles: [
      { id: "cli:added", config: { ...profile.config, model: "expert-model", reasoning: null } },
      { id: "cli:one", config: { ...profile.config, model: "changed-after-launch" } },
    ],
  }];
  const view = resolveRoleConfigView(snapshot, session, worktree, addedRole.id);
  assert.ok(view);
  assert.equal(view.access, "Code");
  assert.equal(view.templateStatus, "deleted");
  assert.equal(view.composed, "Review the design.\n\nToday's project rules.");
  assert.deepEqual(view.tiers.map(tier => tier.label), ["machine:primary · expert-model", "machine:primary · model-at-launch · high"]);
  assert.deepEqual(view.instances, []);
});

test("an on-call role outside the team previews live instructions and the manager's current tier order", () => {
  const { snapshot, session, worktree } = configScenario();
  const expert = { id: "role:expert", config: { name: "Expert", instructions: "Inspect incidents." } };
  snapshot.roles.push(expert);
  snapshot.cliProfiles = [{ ...profile, config: { ...profile.config, model: "current-model" } }];
  const view = resolveRoleConfigView(snapshot, session, worktree, expert.id);
  assert.ok(view);
  assert.equal(view.templateStatus, "current");
  assert.deepEqual(view.layers, [
    { name: "1 · Global role", source: "Live template", text: "Inspect incidents." },
    { name: "2 · Project rules", source: "Live · read on pane launch", text: "Today's project rules." },
    { name: "3 · Project role rules", source: "Live template", text: "" },
  ]);
  assert.equal(view.tierSource, "Inherited from Manager on spawn");
  assert.deepEqual(view.tiers, [{ id: "cli:one", label: "machine:primary · current-model · high" }]);
  assert.deepEqual(view.skills, []);
  assert.equal(view.draftRequest, null);
});

test("a draft on-call role uses the current team, role and profiles for a project-scoped preview", () => {
  const { snapshot, session, worktree } = configScenario();
  snapshot.roles = [{ ...role, config: { ...role.config, name: "Updated reviewer", instructions: "Review live changes." } }];
  snapshot.teams = [{ ...worktree.frozenTeam.team, config: { name: "Delivery", roles: [
    { ...member, overrides: "Check live deployments.", cliOrder: ["cli:one"] },
  ] } }];
  snapshot.cliProfiles = [{ ...profile, config: { ...profile.config, model: "live-model" } }];
  const view = resolveRoleConfigView(snapshot, session, undefined, role.id);
  assert.ok(view);
  assert.equal(view.name, "Updated reviewer");
  assert.equal(view.templateStatus, "current");
  assert.deepEqual(view.tiers, [{ id: "cli:one", label: "machine:primary · live-model · high" }]);
  assert.deepEqual(view.instances, []);
  assert.deepEqual(view.layers, [
    { name: "1 · Global role", source: "Live template", text: "Review live changes." },
    { name: "2 · Project rules", source: "Live template", text: "Today's project rules." },
    { name: "3 · Project role rules", source: "Live template", text: "Check live deployments." },
  ]);
  assert.deepEqual(view.draftRequest, { teamId: session.teamId, projectId: "project:troupe", roleId: role.id });
});

test("draft role previews exclude legacy and foreign Teams without changing frozen membership", () => {
  const { snapshot, session, worktree } = configScenario();
  snapshot.cliProfiles = [profile];
  for (const projectId of [null, "project:other"]) {
    snapshot.teams = [{ ...worktree.frozenTeam.team, projectId }];
    const view = resolveRoleConfigView(snapshot, session, undefined, role.id);
    assert.ok(view);
    assert.equal(view.draftRequest, null);
    assert.equal(view.effectiveRequest?.teamId, undefined);
    assert.deepEqual(view.skills, []);
    assert.equal(resolveRoleConfigView(snapshot, session, worktree, role.id)?.frozen, true);
  }
});

test("a missing draft template still exposes the team's layers and authoritative preview request", () => {
  const { snapshot, session, worktree } = configScenario();
  snapshot.teams = [worktree.frozenTeam.team];
  snapshot.roles = [];
  const view = resolveRoleConfigView(snapshot, session, undefined, role.id);
  assert.ok(view);
  assert.equal(view.name, role.id);
  assert.equal(view.access, null);
  assert.equal(view.templateStatus, "deleted");
  assert.deepEqual(view.layers.map(layer => layer.text), ["", "Today's project rules.", "Keep raw logs."]);
  assert.deepEqual(view.draftRequest, { teamId: session.teamId, projectId: "project:troupe", roleId: role.id });
});

test("role tier order and active instances show their own frozen flags even after a live edit", () => {
  const { snapshot, session, worktree } = configScenario();
  const profiles = Array.from({ length: 5 }, (_, i) => ({
    id: "cli:" + i, config: { ...profile.config, flags: ["-p", "work" + i] },
  }));
  worktree.frozenTeam.cliProfiles = profiles;
  worktree.frozenTeam.team.config.roles = [{ ...member, cliOrder: ["cli:0", "cli:1", "cli:2", "cli:3", "cli:4"] }];
  snapshot.cliProfiles = [
    { ...profile, id: "cli:0" },
    { id: "cli:5", config: { ...profile.config, flags: ["--verbose"] } },
  ];
  snapshot.panes = [0, 4, 5].map(i => ({ ...pane("pane:" + i, "Review " + i, "agent" + i),
    role: { roleId: role.id, agent: "agent" + i }, currentProfileId: "cli:" + i }));
  const view = resolveRoleConfigView(snapshot, session, worktree, role.id)!;
  assert.deepEqual(view.tiers.map(tier => tier.flagsText), profiles.map(p => p.config.flags.join(" ")));
  assert.deepEqual(view.instances.map(instance => instance.flagsText), ["-p work0", "-p work4", "--verbose"]);
});
