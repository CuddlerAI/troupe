import type { ControlClient } from "./control-client";
import type { CliProfile, InputTarget, Machine, Pane, Project, TransferProgress } from "./generated/contract";
import { machineLabel, useControlMachineId } from "./machine-label";
import { buildModelOptions, ModelCombobox, profileMachine } from "./model-spec";
import { useRequest } from "./use-request";

type ProfileClient = Pick<ControlClient, "call" | "store">;

export function ProfileSwitcher({ client, owner, project, target, machineId, fallbackMachineId, machines, profiles, current, manual, disabled }: {
  client: ProfileClient; owner: string; project?: Project; target: InputTarget; machineId: string; fallbackMachineId?: string;
  machines: Machine[]; profiles: CliProfile[]; current?: string | null; manual: boolean; disabled?: boolean;
}) {
  const controlId = useControlMachineId(client);
  const { busy, error, run } = useRequest();
  const source = project?.directoryKind === "plain" ? project.config.primaryMachineId : fallbackMachineId;
  const options = buildModelOptions({ cliProfiles: profiles, machines }, controlId, source, project?.directoryKind);
  return <div className="profile-switcher" onClick={event => event.stopPropagation()}>
    <ModelCombobox compact value={current ?? ""} options={options} disabled={busy || disabled} align="right"
      ariaLabel={`Switch CLI Profile for ${owner}`}
      profile {...profileMachine(machines, controlId, machineId, fallbackMachineId, options)}
      onChange={profileId => void run(() => client.call("cliProfile.switch", { target, profileId }))}
      returnToAuto={manual ? () => void run(() => target.kind === "pane"
        ? client.call("pane.resumeAutomatic", { id: target.paneId })
        : client.call("session.resumeAutomatic", { id: target.sessionId })) : undefined} />
    {error && <span role="alert">{error}</span>}
  </div>;
}

const stages = {
  syncRepository: "Synchronizing repository", transferChanges: "Transferring changes",
  verifyTarget: "Verifying target", startTarget: "Starting target CLI", cleanupSource: "Cleaning up source worktree",
} satisfies Record<TransferProgress["stage"], string>;

export function HandoffProgress({ progress, machines, controlId }: {
  progress: TransferProgress; machines: Machine[]; controlId: string | null;
}) {
  return <div role="status" className="handoff-progress">
    {machineLabel(machines, controlId, progress.sourceMachineId)} → {machineLabel(machines, controlId, progress.targetMachineId)}
    {" · "}{progress.pauseReason ? `Handoff paused · ${progress.pauseReason}` : stages[progress.stage]}
  </div>;
}

export function PaneHandoff({ client, pane, machines, onOpenTerminal }: {
  client: ProfileClient; pane: Pane; machines: Machine[]; onOpenTerminal(pane: Pane): void;
}) {
  const controlId = useControlMachineId(client);
  const { busy, error, run } = useRequest();
  const progress = pane.transferProgress;
  if (!progress) return null;
  async function openSource(machineId: string) {
    const source = await client.call("pane.create", { worktreeId: pane.worktreeId, role: null, machineId, sourcePaneId: pane.id, name: "" });
    onOpenTerminal(source);
  }
  const profileId = progress.targetProfileId;
  return <div className="pane-handoff">
    <HandoffProgress progress={progress} machines={machines} controlId={controlId} />
    {progress.pauseReason && <div className="form-actions">
      <button type="button" className="btn btn-xs" disabled={busy}
        onClick={() => void run(() => openSource(progress.sourceMachineId))}>Open source terminal</button>
      {profileId && <button type="button" className="btn btn-xs" disabled={busy}
        onClick={() => void run(() => client.call("cliProfile.switch", { target: { kind: "pane", paneId: pane.id }, profileId }))}>Retry Handoff</button>}
    </div>}
    {error && <span role="alert">{error}</span>}
  </div>;
}
