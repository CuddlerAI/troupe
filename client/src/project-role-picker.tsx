import type { ReactNode } from "react";
import type { Role, TeamRole } from "./generated/contract";
import { Icon } from "./icons";
import { ModelCombobox, type ModelOption } from "./model-spec";
import { RoleStartupPicker } from "./role-startup-picker";

export function ProjectRolePicker<Member extends Pick<TeamRole, "roleId" | "count">>({
  roles, members, options, preferredMachineId, action, onToggle, modelId, onModelChange, onCountChange, renderDetails,
}: {
  roles: Role[];
  members: Member[];
  options: ModelOption[];
  preferredMachineId?: string;
  action?: ReactNode;
  onToggle(roleId: string): void;
  modelId(member: Member): string;
  onModelChange(member: Member, modelId: string): void;
  onCountChange(member: Member, count: number): void;
  renderDetails?(member: Member, name: string): ReactNode;
}) {
  const prestart = members.filter(member => member.count > 0).length;
  const summary = members.length
    ? members.length + " selected · " + (prestart ? prestart + " pre-start" : "all on-demand")
    : "Optional · Manager only by default";

  return <div>
    <div className="section-label">
      <span>Pick roles</span>
      {action ?? <span>{summary}</span>}
    </div>
    <div className="settings-group project-role-picker">
      <div className="team-builder-body">
        {roles.length === 0
          ? <span className="dim-copy">No roles defined yet. Add roles in Settings → Roles.</span>
          : <div className="role-strip" role="group" aria-label="Pick roles">
            {roles.map(role => {
              const selected = members.some(member => member.roleId === role.id);
              return <button key={role.id} type="button" className={selected ? "role-toggle on" : "role-toggle"}
                aria-label={role.config.name} aria-pressed={selected} onClick={() => onToggle(role.id)}>
                <Icon name={selected ? "check" : "plus"} size={14} />
                <span>{role.config.name}</span>
              </button>;
            })}
          </div>}
      </div>
      {members.length === 0
        ? <div className="member-empty"><Icon name="users" size={14} />Manager only</div>
        : <div className="member-grid-head" aria-hidden="true">
          <span>Role</span><span>Model</span><span>Startup</span><span />
        </div>}
      {members.map(member => {
        const role = roles.find(item => item.id === member.roleId);
        const name = role?.config.name ?? member.roleId;
        const writesCode = role?.config.writesCode !== false;
        return <div key={member.roleId} className="project-team-role">
          <div className="member-grid-row">
            <div className="member-role-cell">
              <strong>{name}</strong>
              <span className="member-role-access">
                <Icon name={writesCode ? "code" : "eye"} size={14} />
                {writesCode ? "Code" : "Read-only"}
              </span>
            </div>
            <div className="combo-stacked">
              <ModelCombobox compact caret="chevron-down" preferredMachineId={preferredMachineId}
                ariaLabel={name + " model"} value={modelId(member)} options={options}
                onChange={id => onModelChange(member, id)} />
            </div>
            <RoleStartupPicker name={name} count={member.count} onChange={count => onCountChange(member, count)} />
            <button type="button" className="btn btn-danger-ghost btn-icon dim-btn" onClick={() => onToggle(member.roleId)}
              aria-label={"Remove " + name} title={"Remove " + name}>
              <Icon name="close" size={14} />
            </button>
          </div>
          {renderDetails?.(member, name)}
        </div>;
      })}
    </div>
  </div>;
}
