import { useId } from "react";
import type { Manager, Role, Team, TeamRole } from "./generated/contract";
import { buildCliOrder, ModelCombobox, resolveProfileId, type ModelOption } from "./model-spec";
import { formatRoleStartup, roleStartupCounts } from "./role-startup";

function ProfileOrder({ member, name, profiles, profileIds, preferredMachineId, disabled, change }: {
  member: TeamRole;
  name: string;
  profiles: ModelOption[];
  profileIds: Set<string>;
  preferredMachineId?: string;
  disabled: boolean;
  change(order: TeamRole["cliOrder"]): void;
}) {
  const order = member.cliOrder;
  const available = profiles.filter(profile => !order.includes(profile.id));
  function sameOrder(a: readonly string[], b: readonly string[]) {
    return a.length === b.length && a.every((item, index) => item === b[index]);
  }
  function setOrder(candidates: string[]) {
    const primary = resolveProfileId(candidates, profileIds);
    const next = buildCliOrder(primary, candidates, profileIds);
    if (!sameOrder(next, order)) change(next);
  }
  function select(index: number, id: string) {
    if (order[index] === id) return;
    const next = [...order];
    const previous = next.indexOf(id);
    if (previous >= 0) next[previous] = order[index];
    next[index] = id;
    setOrder(next);
  }
  return <div className="home-profile-order">
    {order.map((id, index) => {
      const missing = !profileIds.has(id);
      return <div className="field home-profile-slot" key={index}>
        <label>{index === 0 ? "Primary model" : `Fallback ${index}`}</label>
        <div className="home-profile-slot-row">
          <ModelCombobox
            compact
            preferredMachineId={preferredMachineId}
            ariaLabel={`${name} model ${index + 1}`}
            value={missing ? "" : id}
            placeholder={missing ? "Unavailable profile" : undefined}
            options={profiles}
            disabled={disabled}
            onChange={nextId => select(index, nextId)}
          />
          {index > 0 && <button type="button" className="btn btn-ghost btn-xs" aria-label={`Remove ${name} fallback ${index}`}
            onClick={() => setOrder(order.filter((_, i) => i !== index))}>Remove</button>}
        </div>
      </div>;
    })}
    {available.length > 0 && order.length < 5 && <ModelCombobox
      compact
      preferredMachineId={preferredMachineId}
      ariaLabel={`Add ${name} fallback model`}
      value=""
      placeholder="Add fallback model..."
      options={available}
      disabled={disabled}
      onChange={nextId => setOrder([...order, nextId])}
    />}
  </div>;
}

export interface TeamDraft {
  managerId: string;
  team: Team;
  revision: number;
  roles: TeamRole[];
}

export function ProjectHomeTeam({ draft, managers, teams, roleDefaultModels, catalog, profiles, preferredMachineId, saving, change, selectManager, close, save }: {
  draft: TeamDraft;
  managers: Manager[];
  teams: ReadonlyMap<string, Team>;
  roleDefaultModels: Record<string, string>;
  catalog: Role[];
  profiles: ModelOption[];
  preferredMachineId?: string;
  saving: boolean;
  change(roles: TeamRole[]): void;
  selectManager(id: string): void;
  close(): void;
  save(): void;
}) {
  const idPrefix = useId();
  const { team, roles } = draft;
  const profileIds = new Set(profiles.map(profile => profile.id));
  const available = catalog.filter(role => !roles.some(member => member.roleId === role.id));
  const invalid = roles.some(member => !catalog.some(role => role.id === member.roleId)
    || member.cliOrder.some(id => !profileIds.has(id)));
  function update(id: string, patch: Partial<TeamRole>) {
    change(roles.map(member => member.roleId === id ? { ...member, ...patch } : member));
  }

  return <section className="home-team-panel" role="dialog" aria-label="Edit project team">
    <form onSubmit={event => { event.preventDefault(); save(); }}>
      <fieldset disabled={saving} className="form-stack">
        <div className="home-team-heading">
          <strong>{team.config.name}</strong>
          {managers.length > 1 && <label className="field">Manager
            <select className="input" value={draft.managerId} onChange={event => selectManager(event.currentTarget.value)}>
              {managers.map(manager => {
                const missing = !teams.has(manager.config.defaultTeamId);
                return <option key={manager.id} value={manager.id} disabled={missing}>
                  {manager.config.name}{missing && " (team unavailable)"}
                </option>;
              })}
            </select>
          </label>}
        </div>
        {!team.projectId && <p className="home-team-notice">Saving creates a private team for this project. Other projects keep the shared team.</p>}
        {roles.map((member, roleIndex) => {
          const name = catalog.find(role => role.id === member.roleId)?.config.name ?? member.roleId;
          const startupId = `${idPrefix}-startup-${roleIndex}`;
          return <div className="home-team-member" key={member.roleId}>
            <div className="home-team-heading"><strong>{name}</strong>
              <button type="button" className="btn btn-ghost btn-xs" aria-label={`Remove ${name}`}
                onClick={() => change(roles.filter(role => role.roleId !== member.roleId))}>Remove</button>
            </div>
            <div className="home-team-options">
              <div className="field">
                <label htmlFor={startupId}>Startup</label>
                <select id={startupId} className="input" aria-label={`${name} startup`} value={member.count}
                  onChange={event => update(member.roleId, { count: Number(event.currentTarget.value) })}>
                  {roleStartupCounts(member.count).map(count => <option key={count} value={count}>{formatRoleStartup(count)}</option>)}
                </select>
              </div>
              <ProfileOrder name={name} member={member} profiles={profiles} profileIds={profileIds}
                preferredMachineId={preferredMachineId} disabled={saving}
                change={cliOrder => update(member.roleId, { cliOrder })} />
            </div>
          </div>;
        })}
        {roles.length === 0 && <p className="dim-copy">Manager only</p>}
        {available.length > 0 && <div className="role-strip" aria-label="Available roles">
          {available.map(role => <button key={role.id} type="button" className="role-toggle" disabled={!profiles.length}
            aria-label={`Add ${role.config.name}`} onClick={() => change([...roles, {
              roleId: role.id, count: 0, overrides: "", skills: [],
              cliOrder: [resolveProfileId([roleDefaultModels[role.id], profiles[0]?.id], profileIds)],
            }])}>+ {role.config.name}</button>)}
        </div>}
        {!profiles.length && <p className="dim-copy">Register a CLI Profile in Settings to add roles.</p>}
        <div className="form-actions">
          <button type="button" className="btn btn-sm" onClick={close}>Cancel</button>
          <button type="submit" className="btn btn-sm btn-primary" disabled={invalid || roles === team.config.roles}>Save team</button>
        </div>
      </fieldset>
    </form>
  </section>;
}
