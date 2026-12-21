import { useState } from "react";
import type { ConfirmAction } from "./confirm-dialog";
import type { ControlClient } from "./control-client";
import type { Role, Snapshot, Team } from "./generated/contract";
import { useControlMachineId } from "./machine-label";
import { buildModelOptions, ModelCombobox, resolveProfileId } from "./model-spec";
import { ShareOrganizationModal } from "./org-share";
import { OrganizationTemplates } from "./org-templates";
import { RoleTemplateEditor, TeamTemplateEditor } from "./template-editors";
import { TemplateIcon } from "./template-icon";
import { RoleDetails, RoleGallery } from "./template-roles";
import { TeamCard, TeamDetails } from "./template-teams";
import type { Notify } from "./toast-stack";

type Selection =
  | { entity: "team"; action: "view" | "edit" | "share"; id: string }
  | { entity: "role"; action: "view" | "edit"; id: string }
  | { entity: "team" | "role"; action: "create" };

export function TemplatesPage({ confirm, client, snapshot, initialRoleId, roleDefaultModels, onRoleDefaultModelChange,
  onUseTemplate, importLinksProblem, onNotify }: {
  confirm: ConfirmAction; client: ControlClient; snapshot: Snapshot; initialRoleId?: string;
  roleDefaultModels: Record<string, string>; onRoleDefaultModelChange(roleId: string, profileId: string): void;
  onUseTemplate(team: Team): void; importLinksProblem: string | null; onNotify: Notify;
}) {
  const [collection, setCollection] = useState<"Local" | "Organization">("Local");
  const [selection, setSelection] = useState<Selection | null>(() =>
    initialRoleId ? { entity: "role", action: "edit", id: initialRoleId } : null);
  const controlMachineId = useControlMachineId(client);
  const options = buildModelOptions(snapshot, controlMachineId);
  const profileIds = new Set(options.map(option => option.id));
  const teams = snapshot.teams.filter(team => !team.projectId);
  const roles = new Map(snapshot.roles.map(role => [role.id, role]));
  const team = selection?.entity === "team" && selection.action !== "create" ? teams.find(item => item.id === selection.id) : undefined;
  const role = selection?.entity === "role" && selection.action !== "create" ? roles.get(selection.id) : undefined;
  if (selection && selection.action !== "create" && !team && !role) setSelection(null);

  const close = () => setSelection(current => current === selection ? null : current);
  const share = (item: Team) => setSelection({ entity: "team", action: "share", id: item.id });
  const modelPicker = (item: Role) => <div className="template-model">
    <ModelCombobox compact ariaLabel={`Default model for ${item.config.name}`} options={options}
      value={resolveProfileId([roleDefaultModels[item.id], options[0]?.id], profileIds)}
      onChange={id => { onRoleDefaultModelChange(item.id, id); onNotify(`Updated default model for ${item.config.name}`); }} />
  </div>;

  function deleteTeam(item: Team) {
    close();
    confirm({ title: "Delete team template", message: `Delete the team template "${item.config.name}"?`, confirmLabel: "Delete", danger: true },
      async () => { await client.call("team.delete", { id: item.id }); onNotify(`Deleted template "${item.config.name}"`); });
  }

  function deleteRole(item: Role) {
    close();
    confirm({ title: "Delete role", message: `Delete the role "${item.config.name}"?`, confirmLabel: "Delete", danger: true },
      async () => { await client.call("role.delete", { id: item.id }); onNotify(`Deleted role "${item.config.name}"`); });
  }

  return <>
    <div className="templates-scroll">
      <div className="template-tabs" role="group" aria-label="Template collection">
        {(["Local", "Organization"] as const).map(view => <button type="button" className="template-button" key={view}
          aria-pressed={collection === view} onClick={() => setCollection(view)}>
          <TemplateIcon name={view === "Local" ? "local" : "org"} size={14} />{view}
        </button>)}
      </div>
      {collection === "Organization" ? <OrganizationTemplates client={client} snapshot={snapshot} globalTeams={teams}
        onShare={share} onNotify={onNotify} /> : <>
        <section aria-label="Team templates">
          <div className="template-section-head"><h2>Teams <small>{teams.length}</small></h2>
            <button type="button" className="template-button template-create" aria-label="New team template"
              onClick={() => setSelection({ entity: "team", action: "create" })}><TemplateIcon name="plus" size={13} />New team</button>
          </div>
          <div className="template-team-grid">{teams.map(item => <TeamCard key={item.id} team={item} roles={roles}
            onView={() => setSelection({ entity: "team", action: "view", id: item.id })} onUse={() => onUseTemplate(item)} />)}</div>
          {!teams.length && <p className="template-empty">No global team templates yet. Create one here or save one while creating a project.</p>}
        </section>
        <RoleGallery roles={snapshot.roles} modelPicker={modelPicker} onView={id => setSelection({ entity: "role", action: "view", id })}
          onCreate={() => setSelection({ entity: "role", action: "create" })} />
      </>}
    </div>
    {selection?.action === "view" && team && <TeamDetails team={team} roles={roles} snapshot={snapshot} controlMachineId={controlMachineId}
      onClose={close} onEdit={() => setSelection({ entity: "team", action: "edit", id: team.id })} onDelete={() => deleteTeam(team)}
      onShare={() => share(team)} onUse={() => { close(); onUseTemplate(team); }} />}
    {selection?.action === "view" && role && <RoleDetails role={role} importLinksProblem={importLinksProblem} modelPicker={modelPicker(role)}
      onClose={close} onEdit={() => setSelection({ entity: "role", action: "edit", id: role.id })} onDelete={() => deleteRole(role)} />}
    {selection?.entity === "team" && (selection.action === "create" || (selection.action === "edit" && team)) &&
      <TeamTemplateEditor key={team?.id} client={client} snapshot={snapshot} team={team}
        roleDefaultModels={roleDefaultModels} onDone={close} onNotify={onNotify} />}
    {selection?.entity === "role" && (selection.action === "create" || (selection.action === "edit" && role)) &&
      <RoleTemplateEditor key={role?.id} client={client} role={role} onDone={close} onNotify={onNotify} />}
    {selection?.action === "share" && team && <ShareOrganizationModal client={client} snapshot={snapshot} team={team} onClose={close} />}
  </>;
}
