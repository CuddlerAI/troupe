import type { Role, Snapshot, Team } from "./generated/contract";
import { Icon } from "./icons";
import { ProfileModelSpec } from "./model-spec";
import { formatRoleStartup } from "./role-startup";
import { RoleAccess } from "./template-access";
import { TemplateDialog } from "./template-dialog";
import { TemplateIcon } from "./template-icon";

function roleCount(team: Team) {
  const count = team.config.roles.length;
  return `${count} ${count === 1 ? "role" : "roles"}`;
}

export function TeamCard({ team, roles, onView, onUse }: {
  team: Team; roles: ReadonlyMap<string, Role>; onView(): void; onUse(): void;
}) {
  const { name, roles: members } = team.config;
  const onDemand = members.length > 0 && members.every(member => member.count === 0);
  return <article className="template-team-card">
    <button type="button" className="template-team-open" aria-label={`View team ${name}`} aria-haspopup="dialog" onClick={onView}>
      <span className="template-team-heading"><TemplateIcon name="team" size={20} />
        <span><strong>{name}</strong><small>{roleCount(team)}{onDemand && "  ·  On-demand"}</small></span>
      </span>
      <span className="template-team-tags">{members.map(member => <span key={member.roleId}>
        {roles.get(member.roleId)?.config.name ?? member.roleId}{member.count > 0 && <b title={formatRoleStartup(member.count)}><Icon name="instances" size={14} label="Pre-start count" />{member.count}</b>}
      </span>)}{members.length === 0 && <span>Manager only</span>}</span>
    </button>
    <button type="button" className="template-button template-use" aria-label={`Use ${name} in new project`} onClick={onUse}>
      Use<TemplateIcon name="right" size={11} />
    </button>
  </article>;
}

export function TeamDetails({ team, roles, snapshot, controlMachineId, onClose, onEdit, onDelete, onShare, onUse }: {
  team: Team; roles: ReadonlyMap<string, Role>; snapshot: Snapshot; controlMachineId: string | null;
  onClose(): void; onEdit(): void; onDelete(): void; onShare(): void; onUse(): void;
}) {
  return <TemplateDialog className="template-team-details" title={team.config.name} onClose={onClose}>
    <header className="template-detail-heading">
      <div><h2>{team.config.name}</h2><small>{roleCount(team)}</small></div>
      <button type="button" className="template-button" aria-label="Close team details" onClick={onClose}><TemplateIcon name="close" /></button>
    </header>
    <div className="template-members">
      {team.config.roles.length === 0 ? <p className="template-empty">Manager only</p> : <table aria-label="Team members">
        <thead><tr><th scope="col">Role</th><th scope="col">Startup</th><th scope="col">Model preferences</th></tr></thead>
        <tbody>{team.config.roles.map(member => {
          const role = roles.get(member.roleId);
          return <tr key={member.roleId}>
            <th scope="row"><strong>{role?.config.name ?? member.roleId}</strong>{role
              ? <RoleAccess role={role} />
              : <small>Unknown access</small>}</th>
            <td className="template-startup">{formatRoleStartup(member.count)}</td>
            <td><ol>{(member.cliOrder.length ? member.cliOrder : [null]).map((id, index) => <li key={index} className="template-model">
              <ProfileModelSpec profileId={id} profiles={snapshot.cliProfiles} machines={snapshot.machines} controlMachineId={controlMachineId} />
            </li>)}</ol></td>
          </tr>;
        })}</tbody>
      </table>}
    </div>
    <footer className="template-detail-actions">
      <button type="button" className="template-button template-delete" onClick={onDelete}>Delete team</button>
      <button type="button" className="template-button" onClick={onEdit}>Edit team</button>
      <button type="button" className="template-button" aria-label="Share to organization" onClick={onShare}><TemplateIcon name="share" size={14} />Share</button>
      <button type="button" className="template-button template-primary" onClick={onUse}>Use in new project</button>
    </footer>
  </TemplateDialog>;
}
