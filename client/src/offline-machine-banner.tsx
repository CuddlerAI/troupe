import { useState } from "react";
import { formatProfileName } from "./cli-flags";
import type { ControlClient } from "./control-client";
import type { Pane, Project, Role, Session, Snapshot, Worktree } from "./generated/contract";
import { LeftoverRecovery, MachineRecovery, recoveryTargets } from "./machine-recovery";
import { findMachine, useControlMachineId } from "./machine-label";
import { frozenCliOrder, frozenCliProfiles, predictMoveCli } from "./pane-cli";
import { PaneSignIn } from "./pane-sign-in";
import { RpcError } from "./rpc";
import { canMove, moveTargets, type MoveTarget } from "./terminal-view";
import { isGitProject } from "./workspace-sidebar";

interface Props {
  client: ControlClient;
  snapshot: Snapshot;
  session: Session;
  project?: Project;
  worktree?: Worktree;
  panes: Pane[];
  roles: Map<string, Role>;
  editable: boolean;
  onNotify(message: string): void;
  onEditProject(): void;
  onOpenModels(): void;
  onOpenTerminal(pane: Pane): void;
}

export function focusOfflineMove(paneId: string) {
  document.getElementById("offline-move-" + paneId)?.focus();
}

export function OfflineMachineBanner({ client, snapshot, session, project, worktree, panes, roles, editable, onNotify, onEditProject, onOpenModels, onOpenTerminal }: Props) {
  const controlMachineId = useControlMachineId(client);
  const [busy, setBusy] = useState(false);
  const [failure, setFailure] = useState<{ message: string; checkModels: boolean } | null>(null);
  const [moved, setMoved] = useState<string[]>([]);
  const { machines } = snapshot;
  const primaryId = worktree?.primaryMachineId ?? project?.config.primaryMachineId;
  const machineIds = new Set(panes.map(pane => findMachine(machines, pane.machineId)?.id));
  if (primaryId) machineIds.add(findMachine(machines, primaryId)?.id);
  const managerMachine = session.managerTerminal?.machineId ?? session.managerMachineId;
  if (managerMachine) machineIds.add(findMachine(machines, managerMachine)?.id);
  const offline = machines.filter(machine => machine.connection === "offline" && machineIds.has(machine.id));
  const signIns = editable ? panes.filter(pane => (offline.length > 0 || moved.includes(pane.id)) &&
    pane.state.kind === "known" && pane.state.activity.kind === "blocked" && pane.state.activity.reason === "auth") : [];
  const leftovers = worktree?.wakeLeftovers ?? [];
  if (!offline.length && !signIns.length && !leftovers.length) return null;
  const movable = panes.filter(pane => findMachine(offline, pane.machineId) && canMove(pane, roles.get(pane.role?.roleId ?? "")));
  const git = project && isGitProject(project, !!worktree?.deliveryBranches.length);
  const profiles = frozenCliProfiles(worktree);
  function rememberMove(id: string) {
    setMoved(previous => previous.includes(id) ? previous : [...previous, id]);
  }
  async function move(pane: Pane, target: MoveTarget) {
    if (busy) return;
    setBusy(true);
    setFailure(null);
    try {
      const movedPane = await client.call("pane.move", { id: pane.id, machineId: target.id });
      rememberMove(pane.id);
      const profile = profiles.find(item => item.id === movedPane.currentProfileId);
      onNotify(`Moved ${pane.name} to ${target.name}${profile ? ` · ${formatProfileName(profile)}` : ""}`);
    } catch (error) {
      const checkModels = error instanceof RpcError && error.code === -32602 && error.message.includes("CLI Profile");
      const reason = checkModels ? "No compatible CLI profile is available on the target machine."
        : error instanceof Error ? error.message : String(error);
      setFailure({ message: `Could not move ${pane.name} to ${target.name}. ${reason}`, checkModels });
    } finally {
      setBusy(false);
    }
  }
  return <section className="offline-machine-banner" aria-label={offline.length ? "Offline machines in this task" : "Move feedback"}>
    {offline.length > 0 && <>
      <strong>Machine offline · {offline.map(machine => machine.config.name).join(", ")}</strong>
      <p>Conversation history, reports and the last saved terminal screen are still readable.
        Roles writing code and QA are paused on the offline machine until it reconnects.</p>
    </>}
    {editable && <MachineRecovery {...{ client, snapshot, session, worktree }} />}
    {leftovers.map(item => <LeftoverRecovery key={item.id} {...{ client, item }} sessionId={session.id} />)}
    {editable && panes.map(pane => <MachineRecovery key={pane.id} {...{ client, snapshot, session, worktree, pane }} onMoved={rememberMove} />)}
    {editable && worktree && movable.map(pane => {
      const direct = recoveryTargets(snapshot, session, worktree, pane);
      const targets = git ? moveTargets(pane, project, machines, worktree.primaryMachineId, controlMachineId)
        .filter(target => !direct.some(choice => choice.machine.id === target.id))
        .filter(target => target.id === controlMachineId || findMachine(machines, target.id)?.connection === "online") : [];
      if (direct.length && !targets.length) return null;
      const order = frozenCliOrder(worktree, pane.role?.roleId);
      const choices = targets.map(target => ({ ...target,
        ...predictMoveCli(findMachine(machines, target.id)?.cliHealth ?? [], profiles, order, pane.currentProfileId) }));
      return <div key={pane.id} id={direct.length ? undefined : "offline-move-" + pane.id} tabIndex={-1} className="offline-move-row" role="group" aria-label={`Move ${pane.name} to Machine`}>
        <strong>{pane.name}</strong>
        {targets.length > 0 && <span>Move to Machine</span>}
        {!git && <span>A read-only role in a non-Git directory cannot move to another machine.</span>}
        {git && !targets.length && <span>No other online machine has this repository registered.</span>}
        {git && !targets.length && (machines.some(machine => machine.connection === "online") ||
          !project.config.repositories.some(location => location.machineId !== pane.machineId)) && <>
          <span>Register the repository on an online machine to move this role.</span>
          <button type="button" className="btn btn-xs" onClick={onEditProject}>Edit project settings...</button>
        </>}
        {choices.map(target => <button type="button" key={target.id} className="btn btn-xs" disabled={!target.available || busy}
          onClick={() => void move(pane, target)}>{target.name} · {target.label}</button>)}
        {choices.some(target => !target.available) && <button type="button" className="btn btn-xs" onClick={onOpenModels}>
          Settings → Machines &amp; Models</button>}
      </div>;
    })}
    {signIns.map(pane => <div key={pane.id}>
      <strong>{pane.name}</strong>
      <PaneSignIn client={client} snapshot={snapshot} pane={pane} onOpenTerminal={onOpenTerminal} />
    </div>)}
    {failure && <div role="alert">{failure.message}
      {failure.checkModels && <button type="button" className="btn btn-xs" onClick={onOpenModels}>Settings → Machines &amp; Models</button>}
    </div>}
  </section>;
}
