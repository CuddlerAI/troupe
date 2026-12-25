import { FindSlot } from "./find-bar";
import { useState, type ReactNode } from "react";
import { BrowserSettings } from "./browser-settings";
import { AppearancePage } from "./appearance-controls";
import { useConfirmDialog } from "./confirm-dialog";
import type { ControlClient } from "./control-client";
import type { DesktopUpdaterApi } from "./desktop-updater-api";
import type { Snapshot } from "./generated/contract";
import { Icon } from "./icons";
import type { DesktopFiles } from "./import-wizard";
import type { MachineApi } from "./machine-api";
import type { MachineRoutesHandle } from "./machine-routes";
import { MachinesAndModels } from "./machines-models";
import type { ModelVerification } from "./model-spec";
import { PluginPage, pluginControllerFor } from "./plugins";
import type { SettingsJumpTarget, SettingsTab } from "./settings-fleet";
import { SettingsOverview } from "./settings-overview";
import { SettingsSystem } from "./settings-system";
import { SkillPackPage, countSkillEffectiveWarnings, type SkillsStep } from "./skill-packs";
import { RolesPage } from "./templates-page";
import type { Terminals } from "./terminal-view";
import type { Notify } from "./toast-stack";

export type { SettingsJumpTarget, SettingsTab };

export function SettingsView({
  sidebarToggle,
  client,
  snapshot,
  tab,
  initialRoleId,
  roleEntrySeq,
  selectedMachineId,
  onSelectMachine,
  jumpRequest,
  onNavigateSettings,
  onOpenOnboarding,
  mac,
  onOpenCommandPalette,
  updater,
  verifications,
  onVerified,
  roleDefaultModels,
  onRoleDefaultModelChange,
  onOpenProjectTeam,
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
  roleEntrySeq?: number;
  selectedMachineId?: string;
  onSelectMachine?(machineId: string): void;
  jumpRequest?: { target: SettingsJumpTarget; seq: number } | null;
  onNavigateSettings?(target: SettingsJumpTarget): void;
  onOpenOnboarding?(): void;
  mac?: boolean;
  onOpenCommandPalette?(): void;
  updater?: DesktopUpdaterApi;
  verifications: Record<string, ModelVerification>;
  onVerified(key: string, result: ModelVerification): void;
  roleDefaultModels: Record<string, string>;
  onRoleDefaultModelChange(roleId: string, profileId: string): void;
  onOpenProjectTeam?(projectId: string, roleId: string): void;
  importLinksProblem: string | null;
  desktop?: { machines: MachineApi; files: DesktopFiles; loginTerminals: Terminals };
  routes?: MachineRoutesHandle;
  onNotify: Notify;
}) {
  const { confirm, dialog } = useConfirmDialog();
  const [addMachineSeq, setAddMachineSeq] = useState(0);
  const [importPackSeq, setImportPackSeq] = useState(0);
  const [newProfileSeq, setNewProfileSeq] = useState(0);
  const [previewEffectiveSeq, setPreviewEffectiveSeq] = useState(0);
  const [importMarkdownOpen, setImportMarkdownOpen] = useState(false);
  const [skillsStep, setSkillsStep] = useState<SkillsStep>("packs");
  const [consumedJumpSeq, setConsumedJumpSeq] = useState(0);
  const [skillsHighlight, setSkillsHighlight] = useState<{ step: SkillsStep; entityId?: string; seq: number } | null>(null);
  const roleKey = initialRoleId ? `${initialRoleId}:${roleEntrySeq ?? 0}` : undefined;
  const [roleEntry, setRoleEntry] = useState<{ consumedKey?: string; editorId?: string }>({});
  if (roleKey !== roleEntry.consumedKey && (tab === "roles" || !roleKey)) {
    setRoleEntry({ consumedKey: roleKey, editorId: initialRoleId });
  } else if (tab !== "roles" && roleEntry.editorId) {
    setRoleEntry({ consumedKey: roleEntry.consumedKey });
  }

  if (jumpRequest && jumpRequest.seq !== consumedJumpSeq) {
    if (tab === "skills" && jumpRequest.target.tab === "skills") {
      setConsumedJumpSeq(jumpRequest.seq);
      const nextStep: SkillsStep = jumpRequest.target.skillsSub === "profiles" ? "profiles" : "packs";
      setSkillsStep(nextStep);
      setSkillsHighlight({ step: nextStep, entityId: jumpRequest.target.entityId, seq: jumpRequest.seq });
    } else if (tab === "roles" && jumpRequest.target.tab === "roles" && jumpRequest.target.openImport) {
      setConsumedJumpSeq(jumpRequest.seq);
      setImportMarkdownOpen(true);
    }
  }
  if (tab !== "skills" && skillsHighlight) {
    setSkillsHighlight(null);
  }
  if (tab !== "roles" && importMarkdownOpen) {
    setImportMarkdownOpen(false);
  }

  function topbar(title: string, description?: string, actions?: ReactNode) {
    return <>
      <div className="topbar">
        <div className="topbar-left">
          {sidebarToggle}
          <strong className="topbar-project">{title}</strong>
          {description && <span className="settings-topbar-sub">{description}</span>}
        </div>
        {actions && <div className="topbar-right">{actions}</div>}
      </div>
      <FindSlot area="settings" />
    </>;
  }

  if (tab === "overview") {
    return <SettingsOverview
      sidebarToggle={sidebarToggle}
      client={client}
      snapshot={snapshot}
      verifications={verifications}
      onVerified={onVerified}
      routes={routes}
      machineApi={desktop?.machines}
      updater={updater}
      onNavigate={target => onNavigateSettings?.(target)}
      onNotify={onNotify}
    />;
  }

  if (tab === "machines") {
    const topbarAdd = snapshot.machines.length > 0
      ? <button type="button" className="btn btn-primary btn-sm" onClick={() => setAddMachineSeq(seq => seq + 1)}>+ Add machine</button>
      : undefined;
    return <div className="main" aria-label="Settings: Machines & Models">
      {dialog}
      {topbar("Machines & Models", "Auto-detected CLIs per machine · enable & test inline", topbarAdd)}
      <div className="scroll-pane">
        <div className="content-max settings-content-max">
          <MachinesAndModels
            client={client}
            snapshot={snapshot}
            api={desktop?.machines}
            routes={routes}
            verifications={verifications}
            onVerified={onVerified}
            onNotify={onNotify}
            selectedMachineId={selectedMachineId}
            onSelectMachine={onSelectMachine}
            addRequestSeq={addMachineSeq}
          />
        </div>
      </div>
    </div>;
  }

  if (tab === "appearance") {
    return <div className="main" aria-label="Settings: Appearance">
      {dialog}
      {topbar("Appearance", "Color theme & light-mode surface preferences for this device")}
      <div key="appearance" className="scroll-pane">
        <div className="content-max settings-content-max">
          <AppearancePage mac={mac} onOpenCommandPalette={onOpenCommandPalette} />
        </div>
      </div>
    </div>;
  }

  if (tab === "browser") {
    return <div className="main" aria-label="Settings: Browser">
      {dialog}
      {topbar("Browser", "Link opening preferences for this device")}
      <div key="browser" className="scroll-pane">
        <div className="content-max settings-content-max">
          <BrowserSettings mac={mac} onNotify={onNotify} onOpenCommandPalette={onOpenCommandPalette} />
        </div>
      </div>
    </div>;
  }

  if (tab === "system") {
    return <div className="main" aria-label="Settings: Control Plane & Updates">
      {dialog}
      {topbar("Control Plane & Updates", "Connection profiles, desktop updates & setup guide")}
      <div className="scroll-pane">
        <div className="content-max settings-content-max">
          <SettingsSystem
            client={client}
            snapshot={snapshot}
            updater={updater}
            onOpenOnboarding={onOpenOnboarding}
            onNotify={onNotify}
          />
        </div>
      </div>
    </div>;
  }

  if (tab === "roles") {
    const importAction = <button
      type="button"
      className="btn btn-sm"
      onClick={() => setImportMarkdownOpen(true)}
    >
      <Icon name="upload" size={14} /> Import Markdown
    </button>;
    return <div className="main" aria-label="Settings: Roles">
      {dialog}
      {topbar("Roles", "Global role definitions, default CLI profiles & Markdown import", importAction)}
      <RolesPage
        confirm={confirm}
        key={roleKey ?? "roles"}
        client={client}
        snapshot={snapshot}
        initialRoleId={roleEntry.editorId}
        importOpen={importMarkdownOpen}
        onCloseImport={() => setImportMarkdownOpen(false)}
        desktopFiles={desktop?.files}
        roleDefaultModels={roleDefaultModels}
        onRoleDefaultModelChange={onRoleDefaultModelChange}
        onOpenProjectTeam={onOpenProjectTeam}
        importLinksProblem={importLinksProblem}
        onNotify={onNotify}
      />
    </div>;
  }

  if (tab === "plugins") {
    const topbarNewPlugin = desktop
      ? <button type="button" className="btn btn-primary btn-sm" onClick={() => pluginControllerFor(client).openNewModal()}>+ New Plugin</button>
      : undefined;
    return <div className="main" aria-label="Settings: Plugins">
      {dialog}
      {topbar("Plugins", "External MCP tools, credentials & machine health", topbarNewPlugin)}
      <div className="scroll-pane">
        <div className="content-max settings-content-max">
          {desktop
            ? <PluginPage
                client={client}
                snapshot={snapshot}
                loginTerminals={desktop.loginTerminals}
                showNewButton={false}
                onNotify={onNotify}
              />
            : <div className="settings-surface-card"><div className="settings-row"><span className="dim-copy">Plugins require the desktop terminal runtime.</span></div></div>}
        </div>
      </div>
    </div>;
  }

  const skillConflictCount = countSkillEffectiveWarnings(snapshot);
  const skillsActions = <div className="skills-topbar-actions">
    <button
      type="button"
      className="btn btn-sm"
      onClick={() => setPreviewEffectiveSeq(seq => seq + 1)}
    >
      <Icon name="eye" size={14} />
      <span>Preview Effective</span>
      {skillConflictCount > 0 && <span className="badge badge-amber">{skillConflictCount}</span>}
    </button>
    <button
      type="button"
      className="btn btn-sm"
      onClick={() => setNewProfileSeq(seq => seq + 1)}
    >
      <Icon name="sliders" size={14} />
      <span>New Profile</span>
    </button>
    <button
      type="button"
      className="btn btn-primary btn-sm"
      onClick={() => setImportPackSeq(seq => seq + 1)}
    >
      + Import Pack
    </button>
  </div>;

  return <div className="main" aria-label="Settings: Skills">
    {dialog}
    {topbar("Skills", "Skill Packs, Machine Profiles & effective CLI preview", skillsActions)}
    <div className="scroll-pane">
      <div className="content-max settings-content-max">
        <div className="settings-skills-view">
          <SkillPackPage
            client={client}
            snapshot={snapshot}
            step={skillsStep}
            onStepChange={next => { setSkillsStep(next); setSkillsHighlight(null); }}
            importRequestSeq={importPackSeq}
            newProfileRequestSeq={newProfileSeq}
            previewRequestSeq={previewEffectiveSeq}
            highlightPackId={skillsHighlight?.step === "packs" ? skillsHighlight.entityId : undefined}
            highlightProfileId={skillsHighlight?.step === "profiles" ? skillsHighlight.entityId : undefined}
            highlightSeq={skillsHighlight?.seq}
            onNotify={onNotify}
          />
        </div>
      </div>
    </div>
  </div>;
}
