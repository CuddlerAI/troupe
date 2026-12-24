import type { Cli, Role, RoleId, Session, Snapshot, Worktree } from "./generated/contract";
import { machineLabel } from "./machine-label";
import { formatModelSpecText, profileToOption } from "./model-spec";
import { frozenCliProfiles, paneProfiles } from "./pane-cli";
import { comparePanes } from "./pane-order";
import { composePrompt, promptLayers } from "./prompt-layers";
import { resolveSessionTeam } from "./project-sessions";
import { repoRoleForMember } from "./repo-config";

function templateStatus(role: Role | undefined, live: Role | undefined) {
  if (!role || !live) return "deleted";
  if (role.config.instructions !== live.config.instructions ||
    (role.config.writesCode ?? true) !== (live.config.writesCode ?? true)) return "updated";
  return "current";
}

export function resolveRoleConfigView(
  snapshot: Snapshot,
  session: Session,
  worktree: Worktree | undefined,
  roleId: RoleId,
  controlMachineId: string | null = null,
) {
  const live = snapshot.roles.find(role => role.id === roleId);
  if (session.worktreeId && !worktree) return null;
  const added = worktree?.addedRoles.find(added => added.role.id === roleId);
  const team = worktree?.frozenTeam.team ?? resolveSessionTeam(snapshot, session).team;
  const member = team?.config.roles.find(member => member.roleId === roleId) ?? added?.member;
  const frozen = worktree && member;
  const role = frozen ? worktree.frozenTeam.roles.find(role => role.id === roleId) ?? added?.role : live;
  if (!role && (!member || worktree)) return null;
  const instructions = role?.config.instructions ?? "";
  const manager = snapshot.managers.find(manager => manager.id === session.managerId);
  if (!worktree && !manager) return null;
  const project = snapshot.projects.find(project => project.id === manager?.projectId);
  const memberSource = frozen ? "Frozen" : "Live template";
  const repoRole = project ? repoRoleForMember(project, roleId) : undefined;
  const projectOnly = repoRole?.status === "projectOnly";
  const [globalRole, projectRules, projectRoleRules] = promptLayers(projectOnly ? "" : instructions, project?.config.rules ?? "", member?.overrides ?? "");
  const layers = [
    { ...globalRole, name: projectOnly ? "1 · Global role (skipped)" : globalRole.name, source: memberSource },
    { ...projectRules, source: worktree ? "Live · read on pane launch" : "Live template" },
    { ...projectRoleRules, source: memberSource },
  ];
  const tierProfiles = frozen ? frozenCliProfiles(worktree) : snapshot.cliProfiles;
  const activeProfiles = paneProfiles(worktree, snapshot.cliProfiles);
  function modelInfo(id: string, context: "tier" | "instance"): { label: string; flagsText?: string } {
    const profiles = context === "tier" ? tierProfiles : activeProfiles;
    const profile = profiles.find(profile => profile.id === id);
    if (!profile) return { label: `Deleted (${id})` };
    const option = profileToOption(profile, snapshot.machines, controlMachineId, project?.config.primaryMachineId);
    return {
      label: formatModelSpecText(context === "tier" ? option.machineName : null, option.model, option.tier),
      ...(option.flagsText && { flagsText: option.flagsText }),
    };
  }
  const tiers = (member?.cliOrder ?? manager?.config.cliOrder ?? []).map(id => ({ id, ...modelInfo(id, "tier") }));
  const activePanes = snapshot.panes
    .filter(pane => pane.worktreeId === worktree?.id && pane.role?.roleId === roleId && pane.state.kind !== "closed")
    .sort(comparePanes);
  const instances = activePanes.map(pane => {
    const current = pane.currentProfileId ? modelInfo(pane.currentProfileId, "instance") : null;
    const unconfiguredModel = pane.automaticModel ? "Not started" : "Outside configured tiers";
    return {
      id: pane.id, name: pane.name, agent: pane.role?.agent ?? pane.name,
      machine: machineLabel(snapshot.machines, controlMachineId, pane.machineId),
      model: current?.label ?? unconfiguredModel, ...(current?.flagsText && { flagsText: current.flagsText }),
      mode: pane.automaticModel ? "Auto" : "Manual",
    };
  });
  const firstPane = activePanes[0];
  const firstProfileId = firstPane?.currentProfileId ?? tiers[0]?.id;
  const firstProfile = firstProfileId ? activeProfiles.find(profile => profile.id === firstProfileId) : undefined;
  const effectiveMachineId = firstPane?.machineId
    ?? firstProfile?.config.machineId
    ?? worktree?.primaryMachineId
    ?? session.managerMachineId
    ?? project?.config.primaryMachineId
    ?? controlMachineId
    ?? null;
  const effectiveCli: Cli | null = firstProfile?.config.cli ?? null;
  const effectiveRequest = effectiveMachineId && effectiveCli ? {
    machineId: effectiveMachineId,
    cli: effectiveCli,
    ...(manager?.projectId ? { projectId: manager.projectId } : {}),
    ...(team?.id ? { teamId: team.id } : {}),
    roleId,
    sessionId: session.id,
  } : null;
  return {
    name: role?.config.name ?? roleId,
    access: role ? (role.config.writesCode === false ? "Read-only" : "Code") : null,
    description: instructions.split("\n").find(line => line.trim())?.trim().replace(/^#+\s*/, "") ?? "",
    sourceLink: (live ?? role)?.sourceLink ?? null,
    templateStatus: projectOnly ? "current" : templateStatus(role, live),
    tiers, instances, layers, composed: composePrompt(layers),
    tierSource: member ? null : "Inherited from Manager on spawn",
    skills: member?.skills ?? [],
    frozen: Boolean(frozen),
    effectiveRequest,
    draftRequest: !worktree && team && member && manager ? { roleId, teamId: team.id, projectId: manager.projectId } : null,
  };
}

export type RoleConfigView = NonNullable<ReturnType<typeof resolveRoleConfigView>>;
