import type { Cli, CliProfile, Entity, Machine, Pane, Project, Role } from "../src/generated/contract";
import { sessionScenario } from "./session-scenario";
import { pane } from "./terminal-scenario";

export function offlineScenario() {
  const task = sessionScenario();
  const publish = (entity: Entity) => task.control.emit({ kind: "domainChanged", change: { operation: "upsert", entity } });
  const source: Machine = { id: "machine:primary", config: { name: "Laptop A", canSleep: true },
    address: { kind: "ssh", host: "laptop" }, setup: { kind: "ready" }, connection: "offline",
    cliHealth: [], toolHealth: [], hcVersionStatus: "supported" };
  const target: Machine = { ...source, id: "machine:desk", address: { kind: "ssh", host: "desk" }, connection: "online",
    config: { name: "Desk B", canSleep: false }, cliHealth: [{ cli: "codex", versionStatus: "supported", login: "loggedIn" }] };
  const project: Project = { id: task.projectId, hostingAccess: "ready", config: { name: "Product", repository: "product",
    hostingUrl: "", integrationBranch: "main", rules: "", primaryMachineId: source.id, worktreeRoot: "/worktrees",
    repositories: [source, target].map(machine => ({ machineId: machine.id, path: "/repos/product" })) } };
  const roles: Role[] = ["reviewer", "writer", "qa"].map(name => ({
    id: "role:" + name, config: { name, instructions: "", writesCode: name === "writer" },
  }));
  const profiles: CliProfile[] = (["codex", "claude"] as Cli[]).map(cli => ({
    id: cli + "-profile", config: { name: cli, model: cli, cli, flags: [] },
  }));
  const panes: Pane[] = roles.map(role => ({
    ...pane("pane:" + role.config.name, role.config.name, null), currentProfileId: profiles[0].id,
    role: { roleId: role.id, agent: role.config.name }, state: { kind: "unknown", reason: "offline", lastLines: [] },
    lastScreen: "Review complete on Laptop A",
  }));
  task.start();
  task.update({ name: "Code review" });
  const wt = task.updateWorktree({});
  task.updateWorktree({ frozenTeam: { cliProfiles: profiles, roles, team: { ...wt.frozenTeam.team, config: { name: "Delivery",
    roles: roles.map(role => ({ roleId: role.id, count: 1, cliOrder: [profiles[0].id, profiles[1].id], overrides: "", skills: [] })) } } } });
  const [reviewer] = panes;
  task.arrange(panes, { kind: "leaf", paneId: reviewer.id });
  for (const value of [source, target]) publish({ resource: "machine", value });
  for (const value of profiles) publish({ resource: "cliProfile", value });
  publish({ resource: "project", value: project });
  return { ...task, reviewer, source, target, project, publish };
}
