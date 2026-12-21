import type { WorkspaceStorage } from "./control-storage";
import type { Pane, PaneState, Project, Session, Snapshot, Worktree } from "./generated/contract";
import { paneActivityKind } from "./pane-activity";
import { projectSessions } from "./project-sessions";

export type SidebarTaskStatus = "blocked" | "working" | "done" | "idle";

type TaskSession = Pick<Session, "phase" | "managerState" | "conversationState">;

function isPaneStateRunning(state: PaneState) {
  return state.kind === "switching" || (state.kind === "known" && state.activity.kind === "working");
}

export function isPaneRunning(pane: Pane) {
  return isPaneStateRunning(pane.state);
}

export function isTaskRunning(
  session: TaskSession,
  worktree: Pick<Worktree, "archiveProgress"> | undefined,
  activePanes: readonly Pane[],
) {
  if (activePanes.some(isPaneRunning)
    || session.phase === "abandoning"
    || worktree?.archiveProgress.status === "running") return true;
  if (session.phase === "delivered") return false;
  return session.conversationState.kind === "replying" || isPaneStateRunning(session.managerState);
}

export function isReadyToArchive(
  session: TaskSession,
  worktree: Pick<Worktree, "archiveProgress"> | undefined,
  activePanes: readonly Pane[],
) {
  return session.phase === "delivered" && (!worktree || worktree.archiveProgress.status === "notStarted")
    && !isTaskRunning(session, worktree, activePanes);
}

export function taskProgressKind(
  session: TaskSession,
  worktree: Pick<Worktree, "activity" | "archiveProgress"> | undefined,
  activePanes: readonly Pane[],
): SidebarTaskStatus {
  if (worktree?.archiveProgress.status === "blocked" || activePanes.some(pane => paneActivityKind(pane) === "blocked")
    || worktree?.activity.kind === "blocked"
    || (session.managerState.kind === "known" && session.managerState.activity.kind === "blocked")) return "blocked";

  if (isTaskRunning(session, worktree, activePanes)) return "working";
  if (session.phase === "delivered") return "done";
  return worktree?.activity.kind === "working" ? "working" : "idle";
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

export function primaryDeliveryPr(worktree?: Pick<Worktree, "deliveryBranches">): {
  label: string; state: "open" | "merged"; url: string;
} | null {
  const branches = worktree?.deliveryBranches;
  const open = branches?.find(branch => branch.state === "open");
  const pr = open ?? branches?.find(branch => branch.state === "merged");
  if (!pr) return null;
  return { label: deliveryPrLabel(pr.prUrl), state: open ? "open" : "merged", url: pr.prUrl };
}

type SidebarProject = Pick<Project, "id" | "closed">;

export function projectProgressSummary(snapshot: Snapshot, project: SidebarProject) {
  return workspaceProgressSummary(snapshot, [project]);
}

export function activePanesByWorktree(snapshot: Snapshot) {
  const panes = new Map<string, Pane[]>();
  for (const pane of snapshot.panes) {
    if (pane.state.kind === "closed") continue;
    const group = panes.get(pane.worktreeId) ?? [];
    group.push(pane);
    panes.set(pane.worktreeId, group);
  }
  return panes;
}

export function workspaceProgressSummary(snapshot: Snapshot, projects: readonly SidebarProject[]) {
  const summary = { total: 0, blocked: 0, working: 0, done: 0, idle: 0, openPrs: 0, donePercent: 0 };
  const sessions = projects.flatMap(project => project.closed ? [] : projectSessions(snapshot, project.id));
  const worktrees = new Map(snapshot.worktrees.map(worktree => [worktree.id, worktree]));
  const panes = activePanesByWorktree(snapshot);
  for (const session of sessions) {
    if (session.phase === "archived") continue;
    const bound = session.worktreeId ? worktrees.get(session.worktreeId) : undefined;
    const worktree = bound?.sessionId === session.id ? bound : undefined;
    const activePanes = worktree ? panes.get(worktree.id) ?? [] : [];
    summary.total++;
    summary[taskProgressKind(session, worktree, activePanes)]++;
    summary.openPrs += worktree?.deliveryBranches.filter(branch => branch.state === "open").length ?? 0;
  }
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
