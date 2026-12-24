import { useState } from "react";
import type { ConfirmAction } from "./confirm-dialog";
import type { ControlClient } from "./control-client";
import type { Snapshot } from "./generated/contract";
import { Icon } from "./icons";
import { ImportWizard, type DesktopFiles } from "./import-wizard";
import { useControlMachineId } from "./machine-label";
import { ModalDialog } from "./modal-dialog";
import { buildModelOptions } from "./model-spec";
import { RoleConfigModal, RoleGallery, type RoleModalInitialMode } from "./template-roles";
import type { Notify } from "./toast-stack";

export function RolesPage({
  confirm,
  client,
  snapshot,
  initialRoleId,
  importOpen,
  onCloseImport,
  desktopFiles,
  roleDefaultModels,
  onRoleDefaultModelChange,
  onOpenProjectTeam,
  importLinksProblem,
  onNotify,
}: {
  confirm: ConfirmAction;
  client: ControlClient;
  snapshot: Snapshot;
  initialRoleId?: string;
  importOpen: boolean;
  onCloseImport(): void;
  desktopFiles?: DesktopFiles;
  roleDefaultModels: Record<string, string>;
  onRoleDefaultModelChange(roleId: string, profileId: string): void;
  onOpenProjectTeam?(projectId: string, roleId: string): void;
  importLinksProblem: string | null;
  onNotify: Notify;
}) {
  const [mode, setMode] = useState<RoleModalInitialMode | null>(() =>
    initialRoleId ? { kind: "edit", roleId: initialRoleId } : null);
  const controlMachineId = useControlMachineId(client);
  const options = buildModelOptions(snapshot, controlMachineId);
  return <>
    <div className="templates-scroll">
      <RoleGallery
        roles={snapshot.roles}
        snapshot={snapshot}
        options={options}
        roleDefaultModels={roleDefaultModels}
        onOpen={roleId => setMode({ kind: "edit", roleId })}
        onCreate={() => setMode({ kind: "create" })}
      />
    </div>

    {mode && <RoleConfigModal
      key={mode.kind === "create" ? "role-create" : "role-edit:" + mode.roleId}
      client={client}
      confirm={confirm}
      snapshot={snapshot}
      initialMode={mode}
      options={options}
      roleDefaultModels={roleDefaultModels}
      importLinksProblem={importLinksProblem}
      onRoleDefaultModelChange={onRoleDefaultModelChange}
      onOpenProjectTeam={onOpenProjectTeam ? (projectId, roleId) => { setMode(null); onOpenProjectTeam(projectId, roleId); } : undefined}
      onDone={() => setMode(null)}
      onNotify={onNotify}
    />}

    {importOpen && <ModalDialog
      aria-label="Import Markdown"
      className="template-import-dialog"
      dismissOnBackdrop
      onDismiss={onCloseImport}
    >
      <div className="modal-head">
        <strong>Import Markdown</strong>
        <button type="button" className="btn btn-ghost btn-sm" aria-label="Close" onClick={onCloseImport}>
          <Icon name="close" size={14} />
        </button>
      </div>
      <div className="modal-body">
        {desktopFiles
          ? <ImportWizard client={client} snapshot={snapshot} problem={importLinksProblem} desktop={desktopFiles} embedded />
          : <div className="settings-surface-card"><div className="settings-row"><span className="dim-copy">Markdown import requires the desktop file picker runtime.</span></div></div>}
      </div>
    </ModalDialog>}
  </>;
}
