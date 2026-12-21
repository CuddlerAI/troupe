import { useRef, useState, type ReactNode } from "react";
import { requiredText, useFormValidation } from "./form-validation";
import type { ControlClient } from "./control-client";
import type { Role, SkillSelection, Snapshot, Team } from "./generated/contract";
import { useControlMachineId } from "./machine-label";
import { buildCliOrder, buildModelOptions, ModelCombobox, resolveProfileId } from "./model-spec";
import { Icon } from "./icons";
import { formatRoleStartup, roleStartupCounts } from "./role-startup";
import { roleAccessLabel } from "./template-access";
import { TemplateDialog } from "./template-dialog";

function EditorDialog({ title, busy, onClose, children }: { title: string; busy: boolean; onClose(): void; children: ReactNode }) {
  return <TemplateDialog title={title} className="template-editor" dismissOnBackdrop={false} onClose={() => { if (!busy) onClose(); }}>
    <header className="modal-head"><strong>{title}</strong></header>
    <div className="modal-body">{children}</div>
  </TemplateDialog>;
}

interface TemplateMemberRow {
  roleId: string;
  count: number;
  modelId: string;
  origCliOrder: string[];
  overrides: string;
  skills: SkillSelection[];
}

export function TeamTemplateEditor({
  client,
  snapshot,
  team,
  roleDefaultModels,
  onDone,
  onNotify,
}: {
  client: ControlClient;
  snapshot: Snapshot;
  team?: Team;
  roleDefaultModels: Record<string, string>;
  onDone(): void;
  onNotify?(message: string): void;
}) {
  const controlMachineId = useControlMachineId(client);
  const options = buildModelOptions(snapshot, controlMachineId);
  const fallback = options[0]?.id ?? "";
  const profileIds = new Set(snapshot.cliProfiles.map(p => p.id));
  const preferredFor = (roleId: string) => resolveProfileId([roleDefaultModels[roleId], fallback], profileIds);
  const [name, setName] = useState(team?.config.name ?? "");
  const [members, setMembers] = useState<TemplateMemberRow[]>(() =>
    team
      ? team.config.roles.map(m => ({
          roleId: m.roleId,
          count: m.count,
          modelId: resolveProfileId([...m.cliOrder, roleDefaultModels[m.roleId], fallback], profileIds),
          origCliOrder: m.cliOrder.filter(id => profileIds.has(id)),
          overrides: m.overrides,
          skills: m.skills,
        }))
      : snapshot.roles.slice(0, 2).map(r => ({
          roleId: r.id,
          count: 0,
          modelId: preferredFor(r.id),
          origCliOrder: [],
          overrides: "",
          skills: [],
        })),
  );
  const saving = useRef(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

  const rolesById = new Map(snapshot.roles.map(role => [role.id, role]));
  const resolvedMembers = members.map(member => ({
    ...member,
    modelId: resolveProfileId([member.modelId, ...member.origCliOrder, roleDefaultModels[member.roleId], fallback], profileIds),
  }));
  const errors: Record<string, string | undefined> = {
    name: requiredText(name, "Enter a template name."),
  };
  for (const member of resolvedMembers) {
    const available = rolesById.has(member.roleId);
    errors[`role-${member.roleId}`] = available ? undefined : "Remove this unavailable role before saving.";
    errors[`model-${member.roleId}`] = available && !member.modelId ? "Enable at least one model in Machines & Models first." : undefined;
  }
  const validation = useFormValidation(errors);

  function toggleRole(roleId: string) {
    setMembers(prev => prev.some(m => m.roleId === roleId)
      ? prev.filter(m => m.roleId !== roleId)
      : [...prev, { roleId, count: 0, modelId: preferredFor(roleId), origCliOrder: [], overrides: "", skills: [] }]);
  }

  async function save(event: React.FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (saving.current) return;
    setError("");
    if (!validation.validate(event.currentTarget)) return;
    const trimmed = name.trim();
    saving.current = true;
    setBusy(true);
    try {
      const roles = resolvedMembers.map(m => {
        const cliOrder = buildCliOrder(m.modelId, m.origCliOrder, profileIds);
        return { roleId: m.roleId, count: Math.max(0, m.count), cliOrder, overrides: m.overrides, skills: m.skills };
      });
      if (team) await client.call("team.update", { id: team.id, config: { name: trimmed, roles } });
      else await client.call("team.create", { projectId: null, config: { name: trimmed, roles } });
      onNotify?.(team ? `Updated template "${trimmed}"` : `Created template "${trimmed}"`);
      onDone();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      saving.current = false;
      setBusy(false);
    }
  }

  return <EditorDialog title={team ? "Edit team template" : "New team template"} busy={busy} onClose={onDone}>
    <form noValidate className="settings-group form-card" onSubmit={event => void save(event)}>
      <div className="field">
        <label htmlFor="tpl-team-name">Team template name</label>
        <input id="tpl-team-name" className="input" required {...validation.field("name")} value={name} placeholder="e.g. Standard Dev"
          onChange={event => setName(event.currentTarget.value)} />
        {validation.error("name") && <span id={validation.errorId("name")} className="field-error">{validation.error("name")}</span>}
      </div>
      <div>
        <div className="section-label">
          <span>Pick roles</span>
          <button type="button" className="btn btn-ghost btn-xs" disabled={!members.some(m => m.count > 0)}
            onClick={() => setMembers(prev => prev.map(m => ({ ...m, count: 0 })))}>Set all to on-demand</button>
        </div>
        <div className="role-strip" role="group" aria-label="Pick roles">
          {snapshot.roles.map(role => {
            const active = members.some(m => m.roleId === role.id);
            return <button key={role.id} type="button" className={active ? "role-toggle on" : "role-toggle"} aria-pressed={active}
              onClick={() => toggleRole(role.id)}><Icon name={active ? "check" : "plus"} size={14} /><span>{role.config.name}</span></button>;
          })}
          {!snapshot.roles.length && <span>No roles available.</span>}
        </div>
      </div>
      {members.length > 0 && <div className="settings-group">
        {resolvedMembers.map((member, idx) => {
          const modelKey = `model-${member.roleId}`;
          const roleKey = `role-${member.roleId}`;
          const role = rolesById.get(member.roleId);
          return <div className="member-grid-row" key={member.roleId}>
            <div className="member-role-cell">
              <strong>{role?.config.name ?? member.roleId}</strong>
              <span className="badge">{roleAccessLabel(role)}</span>
            </div>
            <div className="member-count-cell">
              <select className="input count-select" aria-label={`${role?.config.name ?? member.roleId} count`} value={member.count}
                onChange={event => {
                  const count = Number(event.currentTarget.value);
                  setMembers(prev => prev.map((item, i) => i === idx ? { ...item, count } : item));
                }}>
                {roleStartupCounts(member.count).map(n => <option key={n} value={n}>{formatRoleStartup(n)}{n === 0 && " (0)"}</option>)}
              </select>
            </div>
            <div>
              {options.length > 0 ? <ModelCombobox compact ariaLabel={`${role?.config.name ?? member.roleId} model`} value={member.modelId} options={options}
                onChange={modelId => setMembers(prev => prev.map((item, i) => i === idx ? { ...item, modelId } : item))} />
                : <button type="button" role="combobox" aria-expanded="false" className="combo-trigger compact" aria-label={`${role?.config.name ?? member.roleId} model`}
                    aria-disabled="true" {...validation.field(modelKey)}>No models enabled</button>}
              {validation.error(modelKey) && <span id={validation.errorId(modelKey)} className="field-error">{validation.error(modelKey)}</span>}
            </div>
            <button type="button" className="btn btn-ghost btn-xs dim-btn" {...validation.target(roleKey)}
              onBlur={() => validation.touch(roleKey)} onClick={() => toggleRole(member.roleId)}>Remove</button>
            {validation.error(roleKey) && <span id={validation.errorId(roleKey)} className="field-error">{validation.error(roleKey)}</span>}
          </div>;
        })}
      </div>}
      {error && <p role="alert">{error}</p>}
      <div className="form-actions">
        <button type="submit" className="btn btn-primary btn-sm" disabled={busy}>{busy ? "Saving..." : "Save template"}</button>
        <button type="button" className="btn btn-sm" disabled={busy} onClick={onDone}>Cancel</button>
      </div>
    </form>
  </EditorDialog>;
}

export function RoleTemplateEditor({
  client,
  role,
  onDone,
  onNotify,
}: {
  client: ControlClient;
  role?: Role;
  onDone(): void;
  onNotify?(message: string): void;
}) {
  const [name, setName] = useState(role?.config.name ?? "");
  const [instructions, setInstructions] = useState(role?.config.instructions ?? "");
  const [writesCode, setWritesCode] = useState(role?.config.writesCode ?? true);
  const saving = useRef(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

  const validation = useFormValidation({ name: requiredText(name, "Enter a role name.") });

  async function save(event: React.FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (saving.current) return;
    setError("");
    if (!validation.validate(event.currentTarget)) return;
    const trimmed = name.trim();
    saving.current = true;
    setBusy(true);
    try {
      const config = { name: trimmed, instructions, writesCode };
      if (role) await client.call("role.update", { id: role.id, config });
      else await client.call("role.create", config);
      onNotify?.(role ? `Updated role "${trimmed}"` : `Created role "${trimmed}"`);
      onDone();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      saving.current = false;
      setBusy(false);
    }
  }

  return <EditorDialog title={role ? "Edit role" : "New role"} busy={busy} onClose={onDone}>
    <form noValidate className="settings-group form-card" onSubmit={event => void save(event)}>
      <div className="field">
        <label htmlFor="tpl-role-name">Role name</label>
        <input id="tpl-role-name" className="input" autoFocus required {...validation.field("name")} value={name} placeholder="e.g. Reviewer"
          onChange={event => setName(event.currentTarget.value)} />
        {validation.error("name") && <span id={validation.errorId("name")} className="field-error">{validation.error("name")}</span>}
      </div>
      <label className="checkbox-inline">
        <input type="checkbox" checked={writesCode} onChange={event => setWritesCode(event.currentTarget.checked)} />
        <span>Writes code (uncheck for read-only roles)</span>
      </label>
      <div className="field">
        <label htmlFor="tpl-role-instructions">Role instructions</label>
        <textarea id="tpl-role-instructions" className="input" rows={4} value={instructions}
          placeholder="Describe this role's responsibilities and review standards..."
          onChange={event => setInstructions(event.currentTarget.value)} />
      </div>
      {error && <p role="alert">{error}</p>}
      <div className="form-actions">
        <button type="submit" className="btn btn-primary btn-sm" disabled={busy}>{busy ? "Saving..." : "Save role"}</button>
        <button type="button" className="btn btn-sm" disabled={busy} onClick={onDone}>Cancel</button>
      </div>
    </form>
  </EditorDialog>;
}
