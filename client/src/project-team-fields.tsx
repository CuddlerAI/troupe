import type { useFormValidation } from "./form-validation";
import { Icon } from "./icons";
import type { Snapshot, TeamConfig, TeamRole } from "./generated/contract";
import { buildCliOrder, buildModelOptions, ModelCombobox, resolveProfileId } from "./model-spec";
import { formatRoleCountCompact, formatRoleStartup, roleStartupCounts } from "./role-startup";
import { SkillPicker } from "./skill-packs";

export function resolveTeamRoles(roles: TeamRole[], profileIds: Set<string>, roleDefaultModels: Record<string, string>): TeamRole[] {
  const defaultProfile = profileIds.values().next().value;
  return roles.map(member => {
    const primary = resolveProfileId([...member.cliOrder, roleDefaultModels[member.roleId], defaultProfile], profileIds);
    return { ...member, cliOrder: buildCliOrder(primary, member.cliOrder, profileIds) };
  });
}

export function ProjectTeamFields({ validation, snapshot, config, onChange, controlId, roleDefaultModels, profileIds, primaryMachineId }: {
  validation: Pick<ReturnType<typeof useFormValidation<string>>, "field" | "error" | "errorId">;
  snapshot: Snapshot;
  config: TeamConfig;
  onChange(config: TeamConfig): void;
  controlId: string | null;
  primaryMachineId: string;
  roleDefaultModels: Record<string, string>;
  profileIds: Set<string>;
}) {
  const templates = snapshot.teams.filter(team => !team.projectId);
  const options = buildModelOptions(snapshot, controlId, primaryMachineId);
  const roleById = (id: string) => snapshot.roles.find(role => role.id === id);
  const changeRoles = (roles: TeamRole[]) => onChange({ ...config, roles });
  const removeRole = (id: string) => changeRoles(config.roles.filter(member => member.roleId !== id));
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
    {templates.length > 0 && <div>
      <div className="sub-label">Quick templates</div>
      <div className="tpl-grid">{templates.map(template =>
        <button type="button" key={template.id} className="tpl-card"
          onClick={() => changeRoles(resolveTeamRoles(template.config.roles, profileIds, roleDefaultModels))}>
          <strong>{template.config.name}</strong>
          <span className="dim-copy">{template.config.roles.map(member =>
            `${roleById(member.roleId)?.config.name ?? member.roleId} ${formatRoleCountCompact(member.count)}`).join(" · ") || "Manager only"}</span>
        </button>)}</div>
    </div>}
    <div>
      <div className="section-label">
        <span>Pick roles</span>
        <button type="button" className="btn btn-ghost btn-xs" disabled={!config.roles.some(member => member.count > 0)}
          onClick={() => changeRoles(config.roles.map(member => ({ ...member, count: 0 })))}>Set all to on-demand</button>
      </div>
      {snapshot.roles.length === 0 && <p className="dim-copy">No roles defined yet. Add roles in Settings → Templates.</p>}
      <div className="role-strip">{snapshot.roles.map(role => {
        const active = config.roles.some(member => member.roleId === role.id);
        return <button key={role.id} type="button" className={active ? "role-toggle on" : "role-toggle"}
          aria-label={role.config.name} aria-pressed={active} onClick={() => {
            if (active) return removeRole(role.id);
            const model = resolveProfileId([roleDefaultModels[role.id], options[0]?.id], profileIds);
            changeRoles([...config.roles, { roleId: role.id, count: 0, cliOrder: [model], overrides: "", skills: [] }]);
          }}>
          <Icon name={active ? "check" : "plus"} size={14} />
          <span>{role.config.name}</span>
        </button>;
      })}</div>
    </div>
    {config.roles.length === 0 && <p className="dim-copy">Manager only</p>}
    {config.roles.map(member => {
      const role = roleById(member.roleId);
      const name = role?.config.name ?? member.roleId;
      return <div key={member.roleId} className="project-team-role settings-group">
        <div className="member-grid-row">
          <div className="member-role-cell">
            <strong>{name}</strong>
            <span className="badge">{role?.config.writesCode !== false ? "Code" : "Read-only"}</span>
          </div>
          <select className="input count-select" aria-label={`${name} startup`} value={member.count}
            onChange={event => changeMember(member.roleId, { count: Number(event.currentTarget.value) })}>
            {roleStartupCounts(member.count).map(n => <option key={n} value={n}>{formatRoleStartup(n)}{n === 0 && " (0)"}</option>)}
          </select>
          <ModelCombobox compact ariaLabel={`${name} model`} value={member.cliOrder[0]} options={options}
            onChange={model => changeMember(member.roleId, {
              cliOrder: buildCliOrder(resolveProfileId([model], profileIds), member.cliOrder.slice(1), profileIds),
            })} />
          <button type="button" className="btn btn-ghost btn-xs" onClick={() => removeRole(member.roleId)}>Remove</button>
        </div>
        <details>
          <summary>Overrides &amp; skills</summary>
          <div className="form-stack">
            <label className="field">Team overrides
              <textarea className="input" aria-label={`${name} overrides`} rows={3} value={member.overrides}
                onChange={event => changeMember(member.roleId, { overrides: event.currentTarget.value })} />
            </label>
            <SkillPicker packs={snapshot.skillPacks} selected={member.skills}
              change={skills => changeMember(member.roleId, { skills })} deletedHint="Remove selections from deleted packs before saving." />
          </div>
        </details>
      </div>;
    })}
    <p className="dim-copy">Applies to new tasks. Running Worktrees keep their frozen team.</p>
  </div>;
}
