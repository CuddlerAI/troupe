import { useState } from "react";
import { formatProfileName } from "./cli-flags";
import type { ControlClient } from "./control-client";
import type { ExplorerListResult, Leftover, Pane, Session, Snapshot, Worktree } from "./generated/contract";
import { findMachine } from "./machine-label";
import { frozenCliOrder, frozenCliProfiles } from "./pane-cli";
import { isManagerStarting } from "./project-sessions";
import { roleChoices } from "./terminal-view";
import { useRequest } from "./use-request";
import { isSessionFrozen } from "./tree-context-menu";
import { isGitProject } from "./workspace-sidebar";

export function LeftoverRecovery({ client, sessionId, item }: {
  client: ControlClient; sessionId: string; item: Leftover;
}) {
  const { busy, error, run } = useRequest();
  const [listing, setListing] = useState<ExplorerListResult>();
  const [confirming, setConfirming] = useState(false);
  const rootId = "leftover:" + item.id;
  return <div className="offline-move-row">
    <span>{item.path}</span>
    <button type="button" className="btn btn-xs" disabled={busy} onClick={() => void run(async () => {
      setListing(await client.call("explorer.list", { sessionId, rootId }));
    })}>View leftover</button>
    {listing && <div className="leftover-list">{listing.entries.map(entry => <div key={entry.path}>{entry.name}</div>)}
      {listing.truncated && <span>More files in Explorer</span>}
      {!listing.entries.length && <span>Empty directory</span>}</div>}
    {item.canDelete && (confirming ? <>
      <strong>Delete this checkout and its local changes permanently?</strong>
      <button type="button" className="btn btn-xs" disabled={busy} onClick={() => setConfirming(false)}>Cancel</button>
      <button type="button" className="btn btn-xs" disabled={busy}
        onClick={() => void run(() => client.call("worktree.deleteLeftover", { sessionId, leftoverId: item.id }))}>Confirm deletion</button>
    </> : <button type="button" className="btn btn-xs" onClick={() => setConfirming(true)}>Delete leftover</button>)}
    {error && <span role="alert">{error}</span>}
  </div>;
}

export function RetryOfflineArchive({ client, session, worktree }: {
  client: ControlClient; session: Session; worktree: Worktree;
}) {
  const { busy, error, run } = useRequest();
  const progress = worktree.archiveProgress;
  if (progress.status !== "blocked" || !progress.waitingMachineId || progress.step !== "preflight") return null;
  return <>
    <button type="button" className="btn btn-xs" disabled={busy} onClick={() => void run(() =>
      client.call(session.phase === "abandoning" ? "worktree.abandon" : "worktree.archive", { id: worktree.id }))}>Retry archive</button>
    {error && <span role="alert">{error}</span>}
  </>;
}

function writingRole(snapshot: Snapshot, worktree?: Worktree, pane?: Pane) {
  const role = pane && worktree && roleChoices(worktree, snapshot.roles).find(r => r.id === pane.role?.roleId);
  return role?.config.writesCode && role.id !== "role:reviewer";
}

export function recoveryTargets(snapshot: Snapshot, session: Session, worktree?: Worktree, pane?: Pane) {
  if (!pane && isManagerStarting(session)) return [];
  const machineId = pane?.machineId ?? session.managerTerminal?.machineId ?? session.managerMachineId;
  if (!machineId || findMachine(snapshot.machines, machineId)?.connection !== "offline"
    || isSessionFrozen(session, worktree) || (pane && (!pane.role || pane.state.kind === "closed"))) return [];
  const manager = snapshot.managers.find(row => row.id === session.managerId);
  const project = snapshot.projects.find(row => row.id === manager?.projectId);
  if (!project || !isGitProject(project, !!worktree?.deliveryBranches.length)) return [];
  if (!pane?.terminal && writingRole(snapshot, worktree, pane)) return [];
  const primary = (pane && worktree?.primaryMachineId) ?? project.config.primaryMachineId;
  const order = pane ? frozenCliOrder(worktree, pane.role?.roleId) : manager?.config.cliOrder ?? [];
  const profiles = [...(pane ? frozenCliProfiles(worktree) : []), ...snapshot.cliProfiles];
  const ranked = [...order.map(id => profiles.find(p => p.id === id)), ...profiles];
  return snapshot.machines.flatMap(machine => {
    if (machine.connection !== "online" || machine.setup.kind !== "ready") return [];
    const profile = ranked.find(p => p && (p.config.machineId ?? primary) === machine.id
      && !machine.cliHealth.some(h => h.cli === p.config.cli && (h.versionStatus === "missing" || h.versionStatus === "belowBaseline")));
    return profile ? [{ machine, profile }] : [];
  });
}

export function MachineRecovery({ client, snapshot, session, worktree, pane, onMoved }: {
  client: ControlClient; snapshot: Snapshot; session: Session; worktree?: Worktree; pane?: Pane; onMoved?: (id: string) => void;
}) {
  const writer = writingRole(snapshot, worktree, pane);
  const targets = recoveryTargets(snapshot, session, worktree, pane);
  const { busy, error, run } = useRequest();
  const [confirm, setConfirm] = useState<{ key: string; accepted: boolean }>();
  if (!targets.length) return null;
  return <div className="offline-move-row" id={onMoved && pane ? "offline-move-" + pane.id : undefined} tabIndex={-1}>
    {targets.map(({ machine, profile }) => {
      const key = JSON.stringify([profile.id, machine.id, pane?.terminal]);
      const label = machine.config.name;
      const select = () => void run(async () => {
        await client.call("cliProfile.switch", {
          target: pane ? { kind: "pane", paneId: pane.id } : { kind: "manager", sessionId: session.id },
          profileId: profile.id, ...(writer && { restartOfflineTerminal: pane?.terminal?.hcTerminalId }),
        });
        if (pane) onMoved?.(pane.id);
      });
      if (writer && confirm?.key === key) return <div key={key} className="offline-move-row">
        <strong>Reopen {pane?.name} on {label} from the last synced or pushed commit?</strong>
        <span>Unsynced changes may still be on the offline machine. They will stay there for review.</span>
        <button type="button" className="btn btn-xs" disabled={busy} onClick={() => setConfirm(undefined)}>Cancel</button>
        {confirm.accepted
          ? <button type="button" className="btn btn-xs" disabled={busy} onClick={select}>Confirm restart</button>
          : <button type="button" className="btn btn-xs" onClick={() => setConfirm({ key, accepted: true })}>I understand the risk</button>}
      </div>;
      return <button key={key} type="button" className="btn btn-xs" disabled={busy} title={formatProfileName(profile)}
        onClick={writer ? () => setConfirm({ key, accepted: false }) : select}>
        {writer ? `Reopen ${pane?.name} on ${label}` : `Switch ${pane?.name ?? "Manager"} to ${label}`}
      </button>;
    })}
    {error && <span role="alert">{error}</span>}
  </div>;
}
