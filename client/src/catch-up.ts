import type { Activity, Pane, Session, Snapshot, Worktree } from "./generated/contract";
import { archiveSteps } from "./archive-steps";
import { recoveryTargets } from "./machine-recovery";
import { findMachine } from "./machine-label";
import { canMove, moveTargets, roleChoices } from "./terminal-view";
import { activityLabel } from "./pane-activity";
import { activePanesByWorktree, isReadyToArchive } from "./sidebar-progress";
import { isSessionFrozen } from "./tree-context-menu";
import { isGitProject } from "./workspace-sidebar";

export interface CatchUpItem {
  id: string;
  label: string;
  detail: string;
  sessionId: string;
  paneId?: string;
}

export interface CatchUpSummary {
  waiting: CatchUpItem[];
  readyToArchive: CatchUpItem[];
  offline: CatchUpItem[];
}

function counted(count: number, label: string) {
  return `${count} ${label}${count === 1 ? "" : "s"}`;
}

type BlockedActivity = Extract<Activity, { kind: "blocked" }>;
const signInPrefix = "sign-in:";

function blockedDetail(activity: BlockedActivity) {
  return `${activityLabel(activity)} · ${activity.message}`;
}

function blockedPaneItem(pane: Pane, session: Session, worktree: Worktree | undefined, activity: BlockedActivity) {
  const signIn = pane.role && activity.reason === "auth";
  if (signIn && (!worktree || isSessionFrozen(session, worktree))) return;
  const id = signIn
    ? `${signInPrefix}${pane.id}:${pane.machineId}:${pane.currentProfileId ?? ""}` : `pane:${pane.id}`;
  return { id, label: `${session.name} · ${pane.name}`, sessionId: session.id, paneId: pane.id, detail: blockedDetail(activity) };
}

function catchUpIndex(snapshot: Snapshot) {
  const sessions = new Map(snapshot.sessions.filter(session => session.phase !== "archived").map(session => [session.id, session]));
  const worktrees = new Map(snapshot.worktrees.map(worktree => [worktree.id, worktree]));
  const panes = activePanesByWorktree(snapshot);
  function boundWorktree(session: Session, pane?: Pane) {
    if (pane && pane.worktreeId !== session.worktreeId) return;
    const bound = session.worktreeId ? worktrees.get(session.worktreeId) : undefined;
    return bound?.sessionId === session.id ? bound : undefined;
  }
  function readyToArchive(session: Session | undefined) {
    if (!session) return false;
    const worktree = boundWorktree(session);
    const activePanes = worktree
      ? panes.get(worktree.id)?.filter(pane => pane.sessionId === session.id) ?? []
      : snapshot.panes.filter(pane => pane.sessionId === session.id && pane.state.kind !== "closed");
    return isReadyToArchive(session, worktree, activePanes);
  }
  return { sessions, boundWorktree, readyToArchive };
}

export function withPaneSignIns(summary: CatchUpSummary, snapshot: Snapshot): CatchUpSummary {
  const { sessions, boundWorktree, readyToArchive } = catchUpIndex(snapshot);
  const active = new Map<string, NonNullable<ReturnType<typeof blockedPaneItem>>>();
  for (const pane of snapshot.panes) {
    if (!pane.role || pane.state.kind !== "known") continue;
    const activity = pane.state.activity;
    if (activity.kind !== "blocked" || activity.reason !== "auth") continue;
    const session = sessions.get(pane.sessionId);
    if (!session) continue;
    const item = blockedPaneItem(pane, session, boundWorktree(session, pane), activity);
    if (item) active.set(pane.id, item);
  }
  const waiting: CatchUpItem[] = [];
  for (const item of summary.waiting) {
    const current = item.paneId && active.get(item.paneId);
    if (current) {
      waiting.push(current);
      active.delete(current.paneId);
    } else if (!item.id.startsWith(signInPrefix)) {
      waiting.push(item);
    }
  }
  return { ...summary, waiting: [...waiting, ...active.values()],
    readyToArchive: summary.readyToArchive.filter(item => readyToArchive(sessions.get(item.sessionId))) };
}

export function buildCatchUpSummary(snapshot: Snapshot, controlMachineId: string | null = null): CatchUpSummary {
  const summary: CatchUpSummary = { waiting: [], readyToArchive: [], offline: [] };
  const { sessions, boundWorktree, readyToArchive } = catchUpIndex(snapshot);
  const offlineMachines = snapshot.machines.filter(machine => machine.connection === "offline");
  const impacts = new Map<string, { name: string; firstSessionId: string; sessions: Set<string>; movable: number }>();
  function recordImpact(machineId: string, sessionId: string) {
    const machine = findMachine(offlineMachines, machineId);
    if (!machine) return;
    let impact = impacts.get(machine.id);
    if (!impact) {
      impact = { name: machine.config.name, firstSessionId: sessionId, sessions: new Set(), movable: 0 };
      impacts.set(machine.id, impact);
    }
    impact.sessions.add(sessionId);
    return impact;
  }
  function canMoveOfflinePane(pane: Pane, session: Session, worktree: Worktree | undefined) {
    if (!worktree || !pane.role || isSessionFrozen(session, worktree)) return false;
    const role = roleChoices(worktree, snapshot.roles).find(role => role.id === pane.role?.roleId);
    if (!canMove(pane, role)) return false;
    const manager = snapshot.managers.find(manager => manager.id === session.managerId);
    const project = snapshot.projects.find(project => project.id === manager?.projectId);
    if (!project || !isGitProject(project, worktree.deliveryBranches.length > 0)) return false;
    const targets = moveTargets(pane, project, snapshot.machines, worktree.primaryMachineId, controlMachineId);
    return targets.some(target => target.id === controlMachineId || snapshot.machines.some(machine => machine.id === target.id));
  }
  for (const session of sessions.values()) {
    const worktree = boundWorktree(session);
    const progress = worktree?.archiveProgress;
    for (const item of worktree?.wakeLeftovers ?? []) {
      summary.waiting.push({ id: `leftover:${item.id}`, sessionId: session.id, label: session.name,
        detail: "Offline checkout preserved · Review local changes" });
    }
    const managerMachine = session.managerTerminal?.machineId ?? session.managerMachineId;
    if (managerMachine && recordImpact(managerMachine, session.id) && recoveryTargets(snapshot, session, worktree).length) {
      summary.waiting.push({ id: `switch:${session.id}`, sessionId: session.id, label: session.name, detail: "Manager paused · Machine offline" });
    }
    if (worktree && progress?.status === "blocked") {
      summary.waiting.push({ id: `archive:${worktree.id}`, sessionId: session.id, label: session.name,
        detail: `Archive paused · ${archiveSteps[progress.step]} · ${progress.reason}` });
    } else if (readyToArchive(session)) {
      summary.readyToArchive.push({ id: `delivered:${session.id}`, label: session.name, detail: "Delivered", sessionId: session.id });
    }
    if (session.managerState.kind === "known" && session.managerState.activity.kind === "blocked") {
      summary.waiting.push({ id: `manager:${session.id}`, label: `${session.name} · Manager`, sessionId: session.id,
        detail: blockedDetail(session.managerState.activity) });
    }
  }
  const blockedRoleWorktrees = new Set(snapshot.panes
    .filter(pane => pane.role && pane.state.kind === "known" && pane.state.activity.kind === "blocked")
    .map(pane => pane.worktreeId));
  for (const wt of snapshot.worktrees) {
    const session = sessions.get(wt.sessionId);
    if (!session) continue;
    recordImpact(wt.primaryMachineId, session.id);
    if (wt.activity.kind === "blocked") {
      const blockedManager = session.managerState.kind === "known" && session.managerState.activity.kind === "blocked";
      if (wt.activity.actions.includes("retryPrepare") || (!blockedManager && !blockedRoleWorktrees.has(wt.id))) {
        summary.waiting.push({ id: `worktree:${wt.id}`, label: `${session.name} · ${wt.name}`, sessionId: session.id,
          detail: blockedDetail(wt.activity) });
      }
    }
  }
  for (const pane of snapshot.panes) {
    const session = sessions.get(pane.sessionId);
    if (!session || pane.state.kind === "closed") continue;
    const impact = recordImpact(pane.machineId, session.id);
    if (pane.transferProgress?.pauseReason) {
      summary.waiting.push({ id: `handoff:${pane.id}`, sessionId: session.id, paneId: pane.id,
        label: `${session.name} · ${pane.name}`, detail: "Handoff paused" });
    }
    const worktree = boundWorktree(session, pane);
    if (impact && recoveryTargets(snapshot, session, worktree, pane).length) {
      summary.waiting.push({ id: `switch:${pane.id}`, sessionId: session.id, paneId: pane.id,
        label: `${session.name} · ${pane.name}`, detail: "Role paused · Machine offline" });
    }
    if (impact && canMoveOfflinePane(pane, session, worktree)) impact.movable++;
    if (pane.state.kind === "known" && pane.state.activity.kind === "blocked") {
      const item = blockedPaneItem(pane, session, worktree, pane.state.activity);
      if (item) summary.waiting.push(item);
    }
  }
  for (const [id, impact] of impacts) {
    summary.offline.push({ id: `machine:${id}`, label: impact.name, sessionId: impact.firstSessionId,
      detail: `${counted(impact.sessions.size, "affected task")} · ${counted(impact.movable, "movable read-only Pane")}` });
  }
  return summary;
}
