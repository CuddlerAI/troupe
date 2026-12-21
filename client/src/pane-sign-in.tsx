import { useState } from "react";
import type { ControlClient } from "./control-client";
import type { Pane, Snapshot } from "./generated/contract";
import { cliLoginCommand } from "./machine-api";
import { findMachine, useMachineLabel } from "./machine-label";
import { frozenCliOrder, frozenCliProfiles } from "./pane-cli";
import { isSessionFrozen } from "./tree-context-menu";
import { useRequest } from "./use-request";

interface Props {
  pane: Pane;
  client: ControlClient;
  snapshot: Snapshot;
  onOpenTerminal(pane: Pane): void;
}

export function PaneSignIn({ pane, client, snapshot, onOpenTerminal }: Props) {
  const machineName = useMachineLabel(client, snapshot.machines);
  const { busy, error, run } = useRequest();
  const [feedback, setFeedback] = useState("");
  if (pane.state.kind !== "known" || pane.state.activity.kind !== "blocked" || pane.state.activity.reason !== "auth") return null;
  const session = snapshot.sessions.find(item => item.id === pane.sessionId);
  const worktree = snapshot.worktrees.find(item => item.id === pane.worktreeId);
  if (!session || !worktree || isSessionFrozen(session, worktree)) return null;

  const machine = findMachine(snapshot.machines, pane.machineId);
  const order = frozenCliOrder(worktree, pane.role?.roleId);
  const profileId = pane.currentProfileId ?? order[0];
  const profile = frozenCliProfiles(worktree).find(item => item.id === profileId)
    ?? snapshot.cliProfiles.find(item => item.id === profileId);
  const cli = profile?.config.cli ?? pane.currentCliSession?.cli;
  const current = order.indexOf(profileId);
  const actions = pane.state.activity.actions;
  async function openTerminal() {
    setFeedback("");
    const existing = pane.terminal ? pane : snapshot.panes.find(item =>
      item.worktreeId === pane.worktreeId && item.machineId === pane.machineId && !item.role && item.terminal && item.state.kind !== "closed");
    const target = existing ?? await client.call("pane.create", { worktreeId: pane.worktreeId, machineId: pane.machineId, role: null, name: "" });
    onOpenTerminal(target);
  }
  async function copyCommand() {
    if (!cli) return;
    const command = cliLoginCommand(machine, cli);
    try {
      await navigator.clipboard.writeText(command);
      setFeedback("Login command copied.");
    } catch {
      setFeedback(`Copy this command: ${command}`);
    }
  }
  return <div className="pane-sign-in">
    <div><strong>Sign in on {machineName(pane.machineId)}.</strong> CLI login stays local to each machine and cannot be borrowed across machines.</div>
    <div className="sign-in-actions">
      {actions.includes("openTerminal") && <button type="button" className="btn btn-xs" disabled={busy}
        onClick={() => void run(openTerminal)}>Open terminal</button>}
      {cli && <button type="button" className="btn btn-xs" disabled={busy}
        onClick={() => void run(copyCommand)}>Copy login command</button>}
      {!pane.terminal && <button type="button" className="btn btn-xs" disabled={busy}
        onClick={() => void run(() => client.call(actions.includes("relaunch") ? "pane.relaunch" : "pane.resume", { id: pane.id }))}>Retry after sign-in</button>}
      {actions.includes("nextLevel") && current >= 0 && current + 1 < order.length && <button type="button" className="btn btn-xs" disabled={busy}
        onClick={() => void run(() => { setFeedback(""); return client.call("pane.nextLevel", { id: pane.id }); })}>Switch to next tier</button>}
    </div>
    {error ? <div role="alert">{error}</div> : feedback && <div role="status">{feedback}</div>}
  </div>;
}
