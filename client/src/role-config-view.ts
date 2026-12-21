import type { Role, RoleId, Session, Snapshot, Worktree } from "./generated/contract";
import { machineLabel } from "./machine-label";
import { formatModelSpecText, profileToOption } from "./model-spec";
import { frozenCliProfiles, paneProfiles } from "./pane-cli";
import { comparePanes } from "./pane-order";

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
  const team = worktree?.frozenTeam.team ?? snapshot.teams.find(team => team.id === session.teamId);
  const member = team?.config.roles.find(member => member.roleId === roleId) ?? added?.member;
  const frozen = worktree && member;
  const role = frozen ? worktree.frozenTeam.roles.find(role => role.id === roleId) ?? added?.role : live;
  if (!role && (!member || worktree)) return null;
  const instructions = role?.config.instructions ?? "";
  const manager = snapshot.managers.find(manager => manager.id === session.managerId);
  if (!worktree && !manager) return null;
  const project = snapshot.projects.find(project => project.id === manager?.projectId);
  const memberSource = frozen ? "Frozen" : "Live template";
  const layers = [
    { name: "Role instructions", source: memberSource, text: instructions },
    { name: "Team overrides", source: memberSource, text: member?.overrides ?? "" },
    { name: "Project rules", source: worktree ? "Live · read on pane launch" : "Live template", text: project?.config.rules ?? "" },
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
  const instances = snapshot.panes.flatMap(pane => {
    if (pane.worktreeId !== worktree?.id || pane.role?.roleId !== roleId || pane.state.kind === "closed") return [];
    const current = pane.currentProfileId ? modelInfo(pane.currentProfileId, "instance") : null;
    const unconfiguredModel = pane.automaticModel ? "Not started" : "Outside configured tiers";
    return [{
      id: pane.id, name: pane.name, agent: pane.role.agent,
      machine: machineLabel(snapshot.machines, controlMachineId, pane.machineId),
      model: current?.label ?? unconfiguredModel, ...(current?.flagsText && { flagsText: current.flagsText }),
      mode: pane.automaticModel ? "Auto" : "Manual",
    }];
  }).sort(comparePanes);
  return {
    name: role?.config.name ?? roleId,
    access: role ? (role.config.writesCode === false ? "Read-only" : "Code") : null,
    description: instructions.split("\n").find(line => line.trim())?.trim().replace(/^#+\s*/, "") ?? "",
    sourceLink: (live ?? role)?.sourceLink ?? null,
    templateStatus: templateStatus(role, live),
    tiers, instances, layers, composed: layers.map(layer => layer.text).filter(Boolean).join("\n\n"),
    tierSource: member ? null : "Inherited from Manager on spawn",
    skills: member?.skills ?? [],
    draftRequest: !worktree && member && manager ? { roleId, teamId: session.teamId, projectId: manager.projectId } : null,
  };
}

export type RoleConfigView = NonNullable<ReturnType<typeof resolveRoleConfigView>>;
