import type { WorkspaceStorage } from "./control-storage";
import type { BlockedReason, CiStatus, DeliveryBranch, Pane, PaneState, Project, Session, Snapshot, Worktree } from "./generated/contract";
import { blockedReasonLabels } from "./pane-activity";
import { projectSessions } from "./project-sessions";

export type SidebarTaskStatus = "blocked" | "working" | "done" | "idle";
export type SidebarTaskLane = "wait" | "working" | "done";

export interface BlockedBadge {
  label: string;
  tone: "amber" | "red";
}

function blockedBadgeForReason(reason: BlockedReason): BlockedBadge {
  return { label: blockedReasonLabels[reason], tone: reason === "error" ? "red" : "amber" };
}

type TaskSession = Pick<Session, "phase" | "managerState" | "conversationState">;
type TaskWorktree = Pick<Worktree, "archiveProgress" | "deliveryBranches">;

export function hasOpenPrCiRunning(worktree?: Pick<Worktree, "deliveryBranches">) {
  return worktree?.deliveryBranches.some(pr => pr.state === "open" && pr.ciStatus === "running") ?? false;
}

export function hasOpenPrCiFailed(worktree?: Pick<Worktree, "deliveryBranches">) {
  return worktree?.deliveryBranches.some(pr => pr.state === "open" && pr.ciStatus === "failed") ?? false;
}

function isPaneStateRunning(state: PaneState) {
  return state.kind === "switching" || (state.kind === "known" && state.activity.kind === "working");
}

export function isPaneRunning(pane: Pane) {
  return isPaneStateRunning(pane.state);
}

export function isTaskRunning(
  session: TaskSession,
  worktree: TaskWorktree | undefined,
  activePanes: readonly Pane[],
) {
  if (activePanes.some(isPaneRunning)
    || hasOpenPrCiRunning(worktree)
    || session.phase === "abandoning"
    || worktree?.archiveProgress.status === "running") return true;
  if (session.phase === "delivered") return false;
  return session.conversationState.kind === "replying" || isPaneStateRunning(session.managerState);
}

export function isReadyToArchive(
  session: TaskSession,
  worktree: TaskWorktree | undefined,
  activePanes: readonly Pane[],
) {
  return session.phase === "delivered" && (!worktree || worktree.archiveProgress.status === "notStarted")
    && !isTaskRunning(session, worktree, activePanes);
}

export function taskProgressKind(
  session: TaskSession,
  worktree: TaskWorktree & Pick<Worktree, "activity"> | undefined,
  activePanes: readonly Pane[],
): SidebarTaskStatus {
  if (taskBlockedBadge(session, worktree, activePanes)) return "blocked";
  if (isTaskRunning(session, worktree, activePanes)) return "working";
  if (session.phase === "delivered") return "done";
  return worktree?.activity.kind === "working" ? "working" : "idle";
}

export function taskSidebarLane(kind: SidebarTaskStatus): SidebarTaskLane {
  return kind === "blocked" || kind === "idle" ? "wait" : kind;
}

export function sortWaitingTasks<T extends { kind: SidebarTaskStatus }>(tasks: readonly T[]): T[] {
  return [...tasks].sort((a, b) => Number(b.kind === "blocked") - Number(a.kind === "blocked"));
}

export function taskBlockedBadge(
  session: Pick<Session, "managerState">,
  worktree: Pick<Worktree, "activity" | "archiveProgress"> | undefined,
  activePanes: readonly Pane[],
): BlockedBadge | null {
  if (worktree?.archiveProgress.status === "blocked") return { label: "Archive", tone: "amber" };
  for (const pane of activePanes) {
    if (pane.state.kind === "known" && pane.state.activity.kind === "blocked") {
      return blockedBadgeForReason(pane.state.activity.reason);
    }
  }
  if (worktree?.activity.kind === "blocked") return blockedBadgeForReason(worktree.activity.reason);
  if (session.managerState.kind === "known" && session.managerState.activity.kind === "blocked") {
    return blockedBadgeForReason(session.managerState.activity.reason);
  }
  return null;
}

export function isDraftTask(session: Pick<Session, "phase" | "worktreeId">, worktree?: Worktree) {
  return session.phase === "draft" && !session.worktreeId && !worktree;
}

export function deliveryPrLabel(url: string) {
  const gitlab = url.match(/\/-\/merge_requests\/(\d+)(?=$|[/?#])/);
  if (gitlab) return "!" + gitlab[1];
  const match = url.match(/\/(pull|merge_requests)\/(\d+)(?=$|[/?#])/);
  return match ? (match[1] === "pull" ? "#" : "!") + match[2] : "PR";
}

export function deliveryPrPriority(pr: DeliveryBranch) {
  if (pr.state !== "open") return pr.state === "merged" ? 3 : 4;
  return pr.ciStatus === "running" ? 0 : pr.ciStatus === "failed" ? 1 : 2;
}

export function primaryDeliveryPr(worktree?: Pick<Worktree, "deliveryBranches">): {
  label: string; state: "open" | "merged"; url: string; ciStatus?: CiStatus;
} | null {
  let pr: DeliveryBranch | undefined;
  for (const branch of worktree?.deliveryBranches ?? []) {
    if (!pr || deliveryPrPriority(branch) < deliveryPrPriority(pr)) pr = branch;
  }
  if (!pr || pr.state === "closed") return null;
  return { label: deliveryPrLabel(pr.prUrl), state: pr.state, url: pr.prUrl,
    ...(pr.state === "open" && pr.ciStatus ? { ciStatus: pr.ciStatus } : {}) };
}

type SidebarProject = Pick<Project, "id" | "closed">;

export function projectProgressSummary(snapshot: Snapshot, project: SidebarProject) {
  return workspaceProgressSummary(snapshot, [project]);
}

function activePanesByWorktree(snapshot: Snapshot) {
  const panes = new Map<string, Pane[]>();
  for (const pane of snapshot.panes) {
    if (pane.state.kind === "closed") continue;
    const group = panes.get(pane.worktreeId) ?? [];
    group.push(pane);
    panes.set(pane.worktreeId, group);
  }
  return panes;
}

export function taskProgressLookup(snapshot: Snapshot) {
  const worktrees = new Map(snapshot.worktrees.map(worktree => [worktree.id, worktree]));
  const panes = activePanesByWorktree(snapshot);
  return (session: Session) => {
    const bound = session.worktreeId ? worktrees.get(session.worktreeId) : undefined;
    const worktree = bound?.sessionId === session.id ? bound : undefined;
    const activePanes = worktree ? panes.get(worktree.id) ?? [] : [];
    return { worktree, kind: taskProgressKind(session, worktree, activePanes) };
  };
}

export function workspaceProgressSummary(snapshot: Snapshot, projects: readonly SidebarProject[]) {
  const summary = { total: 0, wait: 0, blocked: 0, working: 0, done: 0, idle: 0, openPrs: 0, donePercent: 0 };
  const sessions = projects.flatMap(project => project.closed ? [] : projectSessions(snapshot, project.id));
  const progress = taskProgressLookup(snapshot);
  for (const session of sessions) {
    if (session.phase === "archived") continue;
    const { kind, worktree } = progress(session);
    summary.total++;
    summary[kind]++;
    summary.openPrs += worktree?.deliveryBranches.filter(branch => branch.state === "open").length ?? 0;
  }
  summary.wait = summary.blocked + summary.idle;
  if (summary.total) summary.donePercent = Math.round((summary.done / summary.total) * 100);
  return summary;
}

export function projectMonogram(name: string) {
  const parts = name.split(/[-_/\s]+|(?<=\p{Ll})(?=\p{Lu})|(?<=\p{Lu})(?=\p{Lu}\p{Ll})/u).filter(Boolean);
  const [first, second] = parts;
  if (!first) return "?";
  const text = second && /^\p{Script=Latin}/u.test(first)
    ? Array.from(first)[0] + Array.from(second)[0]
    : parts.join("");
  return Array.from(text.toUpperCase()).slice(0, 2).join("");
}

export type SidebarGroupingMode = "grouped" | "flat";
export const SIDEBAR_GROUPING_KEY = "troupe.sidebar.taskGrouping";

export function loadSidebarGrouping(storage?: Pick<WorkspaceStorage, "getItem">): SidebarGroupingMode {
  try {
    return storage?.getItem(SIDEBAR_GROUPING_KEY) === "flat" ? "flat" : "grouped";
  } catch {
    return "grouped";
  }
}

export function saveSidebarGrouping(storage: Pick<WorkspaceStorage, "setItem"> | undefined, mode: SidebarGroupingMode) {
  try {
    storage?.setItem(SIDEBAR_GROUPING_KEY, mode);
  } catch {
  }
}
