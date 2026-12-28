import type { useFormValidation } from "./form-validation";
import type { Snapshot, TeamConfig, TeamRole } from "./generated/contract";
import { buildCliOrder, closestModel, type ModelOption, resolveProfileId } from "./model-spec";
import { ProjectRolePicker } from "./project-role-picker";
import { SkillPicker } from "./skill-packs";

export function resolveTeamRoles(roles: TeamRole[], profileIds: Set<string>, roleDefaultModels: Record<string, string>): TeamRole[] {
  const defaultProfile = profileIds.values().next().value;
  return roles.map(member => {
    const primary = resolveProfileId([...member.cliOrder, roleDefaultModels[member.roleId], defaultProfile], profileIds);
    return { ...member, cliOrder: buildCliOrder(primary, member.cliOrder, profileIds) };
  });
}

export function ProjectTeamFields({ validation, snapshot, config, onChange, options, roleDefaultModels, profileIds, primaryMachineId }: {
  validation: Pick<ReturnType<typeof useFormValidation<string>>, "field" | "error" | "errorId">;
  snapshot: Snapshot;
  config: TeamConfig;
  onChange(config: TeamConfig): void;
  options: ModelOption[];
  primaryMachineId?: string;
  roleDefaultModels: Record<string, string>;
  profileIds: Set<string>;
}) {
  const changeRoles = (roles: TeamRole[]) => onChange({ ...config, roles });
  function toggleRole(roleId: string) {
    if (config.roles.some(member => member.roleId === roleId)) {
      return changeRoles(config.roles.filter(member => member.roleId !== roleId));
    }
    const preferred = resolveProfileId([roleDefaultModels[roleId], options[0]?.id], profileIds);
    const model = options.find(option => option.id === preferred)?.lockReason ? closestModel(options, preferred)?.id ?? preferred : preferred;
    changeRoles([...config.roles, { roleId, count: 0, cliOrder: [model], overrides: "", skills: [] }]);
  }

  function changeMember(id: string, patch: Partial<TeamRole>) {
    changeRoles(config.roles.map(member => member.roleId === id ? { ...member, ...patch } : member));
  }

  return <div className="project-team-fields form-stack">
    <div className="field">
      <label htmlFor="edit-project-team-name">Team name</label>
      <input id="edit-project-team-name" className="input" name="teamName" value={config.name} required {...validation.field("teamName")}
        onChange={event => onChange({ ...config, name: event.currentTarget.value })} />
      {validation.error("teamName") && <span className="field-error" id={validation.errorId("teamName")}>{validation.error("teamName")}</span>}
    </div>
    <ProjectRolePicker roles={snapshot.roles} members={config.roles} options={options} preferredMachineId={primaryMachineId}
      action={<button type="button" className="btn btn-ghost btn-xs" disabled={!config.roles.some(member => member.count > 0)}
        onClick={() => changeRoles(config.roles.map(member => ({ ...member, count: 0 })))}>Set all to on-demand</button>}
      onToggle={toggleRole} modelId={member => member.cliOrder[0]}
      onModelChange={(member, model) => changeMember(member.roleId, {
        cliOrder: buildCliOrder(resolveProfileId([model], profileIds), member.cliOrder.slice(1), profileIds),
      })}
      onCountChange={(member, count) => changeMember(member.roleId, { count })}
      renderDetails={(member, name) => <details>
        <summary>Project role rules &amp; skills</summary>
        <div className="form-stack">
          <label className="field">Project role rules
            <textarea className="input" aria-label={`${name} project role rules`} rows={3} value={member.overrides}
              onChange={event => changeMember(member.roleId, { overrides: event.currentTarget.value })} />
          </label>
          <SkillPicker packs={snapshot.skillPacks} selected={member.skills}
            change={skills => changeMember(member.roleId, { skills })} deletedHint="Remove selections from deleted packs before saving." />
        </div>
      </details>} />
    <p className="dim-copy">Applies to new tasks. Running Worktrees keep their frozen team.</p>
  </div>;
}
