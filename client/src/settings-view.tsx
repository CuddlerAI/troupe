import { useState, type ReactNode } from "react";
import { useConfirmDialog } from "./confirm-dialog";
import type { ControlClient } from "./control-client";
import type { MachineProfile, SkillSelection, Snapshot, Team } from "./generated/contract";
import { ImportWizard, type DesktopFiles } from "./import-wizard";
import type { MachineApi } from "./machine-api";
import type { MachineRoutesHandle } from "./machine-routes";
import { MachinesAndModels } from "./machines-models";
import type { ModelVerification } from "./model-spec";
import { TemplatesPage } from "./templates-page";
import { PluginPage } from "./plugins";
import { SkillPackPage, SkillPicker } from "./skill-packs";
import type { Terminals } from "./terminal-view";
import type { Notify } from "./toast-stack";

export type SettingsTab = "machines" | "templates" | "skills" | "plugins";

function MachineProfilesSection({ client, snapshot, onNotify }: {
  client: ControlClient; snapshot: Snapshot; onNotify?: Notify;
}) {
  const { confirm, dialog } = useConfirmDialog();
  const [editing, setEditing] = useState<MachineProfile | "new" | null>(null);
  const [name, setName] = useState("");
  const [skills, setSkills] = useState<SkillSelection[]>([]);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

  function openNew() {
    setEditing("new");
    setName("");
    setSkills([]);
    setError("");
  }

  function openEdit(profile: MachineProfile) {
    setEditing(profile);
    setName(profile.config.name);
    setSkills(profile.config.skills);
    setError("");
  }

  async function save(event: React.FormEvent) {
    event.preventDefault();
    const trimmed = name.trim();
    if (!trimmed) return setError("Enter a Machine Profile name.");
    setBusy(true);
    setError("");
    try {
      const config = { name: trimmed, skills };
      if (editing && editing !== "new") await client.call("machineProfile.update", { id: editing.id, config });
      else await client.call("machineProfile.create", config);
      onNotify?.(`Saved Machine Profile "${trimmed}"`);
      setEditing(null);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  }

  function remove(profile: MachineProfile) {
    confirm({
      title: "Delete Machine Profile", message: `Delete the Machine Profile "${profile.config.name}"?`,
      confirmLabel: "Delete", danger: true,
    }, async () => {
      setError("");
      await client.call("machineProfile.delete", { id: profile.id });
      onNotify?.(`Deleted Machine Profile "${profile.config.name}"`);
    });
  }

  return <section aria-label="Machine Profiles">
    {dialog}
    <div className="section-label">
      <span>Machine Profiles ({snapshot.machineProfiles.length})</span>
      <button type="button" className="btn btn-ghost btn-xs" onClick={openNew}>+ New Machine Profile</button>
    </div>
    {editing && <form className="settings-group form-card" onSubmit={event => void save(event)}>
      <div className="field">
        <label htmlFor="mp-name">Profile name</label>
        <input id="mp-name" className="input" required value={name} placeholder="e.g. Dev Linux"
          onChange={event => setName(event.currentTarget.value)} />
      </div>
      <SkillPicker packs={snapshot.skillPacks} selected={skills} change={setSkills}
        deletedHint="Remove selections from deleted packs before saving."
        hint={count => `${count ? `${count} selected` : "None selected — machines using this profile do not sync skills"}.`} />
      {error && <p role="alert">{error}</p>}
      <div className="form-actions">
        <button type="submit" className="btn btn-primary btn-sm" disabled={busy}>{busy ? "Saving..." : "Save profile"}</button>
        <button type="button" className="btn btn-sm" disabled={busy} onClick={() => setEditing(null)}>Cancel</button>
      </div>
    </form>}
    <div className="settings-group">
      {snapshot.machineProfiles.length === 0
        ? <div className="settings-row"><span className="dim-copy">No Machine Profiles yet. Create one to sync shared Skill Packs onto machines.</span></div>
        : snapshot.machineProfiles.map(profile => <div className="settings-row" key={profile.id}>
            <div>
              <div className="row-title">{profile.config.name}</div>
              <div className="dim-copy">{profile.config.skills.length} {profile.config.skills.length === 1 ? "skill" : "skills"}</div>
            </div>
            <div className="host-actions">
              <button type="button" className="btn btn-sm" onClick={() => openEdit(profile)}>Edit</button>
              <button type="button" className="btn btn-ghost btn-sm" disabled={busy} onClick={() => remove(profile)}>Delete</button>
            </div>
          </div>)}
    </div>
    {!editing && error && <p role="alert" className="inline-alert">{error}</p>}
  </section>;
}

export function SettingsView({
  sidebarToggle,
  client,
  snapshot,
  tab,
  initialRoleId,
  verifications,
  onVerified,
  roleDefaultModels,
  onRoleDefaultModelChange,
  onUseTemplate,
  importLinksProblem,
  desktop,
  routes,
  onNotify,
}: {
  sidebarToggle?: ReactNode;
  client: ControlClient;
  snapshot: Snapshot;
  tab: SettingsTab;
  initialRoleId?: string;
  verifications: Record<string, ModelVerification>;
  onVerified(key: string, result: ModelVerification): void;
  roleDefaultModels: Record<string, string>;
  onRoleDefaultModelChange(roleId: string, profileId: string): void;
  onUseTemplate(template: Team): void;
  importLinksProblem: string | null;
  desktop?: { machines: MachineApi; files: DesktopFiles; loginTerminals: Terminals };
  routes?: MachineRoutesHandle;
  onNotify: Notify;
}) {
  const { confirm, dialog } = useConfirmDialog();
  const [roleEntry, setRoleEntry] = useState<{ consumedId?: string; editorId?: string }>({});
  if (initialRoleId !== roleEntry.consumedId && (tab === "templates" || !initialRoleId)) {
    setRoleEntry({ consumedId: initialRoleId, editorId: initialRoleId });
  } else if (tab !== "templates" && roleEntry.editorId) {
    setRoleEntry({ consumedId: roleEntry.consumedId });
  }
  function topbar(title: string, description?: string) {
    return <div className="topbar">
      <div className="topbar-left">{sidebarToggle}<strong className="topbar-project">{title}</strong></div>
      {description && <span className="dim-copy">{description}</span>}
    </div>;
  }

  if (tab === "machines") {
    return <div className="main" aria-label="Settings: Machines & Models">
      {dialog}
      {topbar("Machines & Models", "Auto-detected CLIs per machine · enable & test inline")}
      <div className="scroll-pane">
        <div className="content-max">
          <MachinesAndModels
            client={client}
            snapshot={snapshot}
            api={desktop?.machines}
            routes={routes}
            verifications={verifications}
            onVerified={onVerified}
            onNotify={onNotify}
          />
        </div>
      </div>
    </div>;
  }

  if (tab === "templates") {
    return <div className="main templates-page" aria-label="Settings: Templates">
      {dialog}
      {topbar("Templates")}
      <TemplatesPage confirm={confirm} key={initialRoleId} client={client} snapshot={snapshot}
        initialRoleId={roleEntry.editorId}
        roleDefaultModels={roleDefaultModels} onRoleDefaultModelChange={onRoleDefaultModelChange}
        onUseTemplate={onUseTemplate} importLinksProblem={importLinksProblem} onNotify={onNotify} />
    </div>;
  }

  if (tab === "plugins") {
    return <div className="main" aria-label="Settings: Plugins">
      {dialog}
      {topbar("Plugins", "External MCP tools and machine health checks")}
      <div className="scroll-pane">
        <div className="content-max">
          {desktop
            ? <PluginPage client={client} snapshot={snapshot} loginTerminals={desktop.loginTerminals} />
            : <div className="settings-group"><div className="settings-row"><span className="dim-copy">Plugins require the desktop terminal runtime.</span></div></div>}
        </div>
      </div>
    </div>;
  }

  return <div className="main" aria-label="Settings: Skills & Import">
    {dialog}
    {topbar("Skills & Import", "Manage Skill Packs, Machine Profiles, and Markdown imports")}
    <div className="scroll-pane">
      <div className="content-max">
        <SkillPackPage client={client} snapshot={snapshot} />
        <MachineProfilesSection client={client} snapshot={snapshot} onNotify={onNotify} />
        {desktop && <ImportWizard client={client} snapshot={snapshot} problem={importLinksProblem} desktop={desktop.files} />}
      </div>
    </div>
  </div>;
}
