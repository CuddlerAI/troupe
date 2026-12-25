import { Icon } from "./icons";
import { pcbPaneState } from "./board-projection";
import type { BoardSummaryRecord } from "./board-sync";
import type { BoardEventKind, Pane, Session, Worktree } from "./generated/contract";
import type { PcbRole } from "./pcb-layout";
import { isSessionFrozen } from "./tree-context-menu";

export type EventTone = "blue" | "cyan" | "green" | "amber" | "violet" | "red" | "neutral";

export interface BoardEventMeta {
  label: string;
  tone: EventTone;
  glyph: "play" | "send" | "alert" | "handoff" | "report" | "check" | "rework" | "pr" | "archive" | "item";
}

const EVENT_META: Record<BoardEventKind, BoardEventMeta> = {
  itemCreated: { label: "Item added", tone: "neutral", glyph: "item" },
  itemUpdated: { label: "Item updated", tone: "neutral", glyph: "item" },
  itemLinked: { label: "Link added", tone: "cyan", glyph: "pr" },
  itemClosed: { label: "Item done", tone: "green", glyph: "check" },
  worktreeStarted: { label: "Started", tone: "blue", glyph: "play" },
  dispatchPending: { label: "Dispatching", tone: "blue", glyph: "send" },
  dispatched: { label: "Dispatched", tone: "blue", glyph: "send" },
  dispatchUncertain: { label: "Dispatch pending", tone: "amber", glyph: "alert" },
  blocked: { label: "Blocked", tone: "amber", glyph: "alert" },
  unblocked: { label: "Unblocked", tone: "green", glyph: "check" },
  answerSent: { label: "Answered", tone: "cyan", glyph: "send" },
  answerUncertain: { label: "Answer uncertain", tone: "amber", glyph: "alert" },
  handoffStarted: { label: "Handoff", tone: "violet", glyph: "handoff" },
  handoffCompleted: { label: "Handed off", tone: "violet", glyph: "handoff" },
  handoffFailed: { label: "Handoff failed", tone: "red", glyph: "alert" },
  reported: { label: "Reported", tone: "cyan", glyph: "report" },
  reportAccepted: { label: "Report received", tone: "cyan", glyph: "report" },
  reviewApproved: { label: "Review passed", tone: "green", glyph: "check" },
  reviewChangesRequested: { label: "Changes requested", tone: "amber", glyph: "rework" },
  reviewAccepted: { label: "Accepted (legacy)", tone: "neutral", glyph: "report" },
  reworkRequested: { label: "Rework", tone: "red", glyph: "rework" },
  prUpdated: { label: "PR updated", tone: "violet", glyph: "pr" },
  delivered: { label: "Delivered", tone: "green", glyph: "check" },
  archived: { label: "Archived", tone: "neutral", glyph: "archive" },
  abandoned: { label: "Abandoned", tone: "red", glyph: "archive" },
};

const ongoingEvents: Record<BoardEventKind, boolean> = {
  itemCreated: false, itemUpdated: false, itemLinked: false, itemClosed: false,
  worktreeStarted: false, dispatchPending: true, dispatched: true, dispatchUncertain: true,
  blocked: true, unblocked: false, answerSent: false, answerUncertain: true,
  handoffStarted: true, handoffCompleted: false, handoffFailed: false, reported: false,
  reportAccepted: false, reviewApproved: false, reviewChangesRequested: false,
  reviewAccepted: false, reworkRequested: true, prUpdated: false, delivered: false,
  archived: false, abandoned: false,
};

export function isOngoingBoardEvent(kind: BoardEventKind) {
  return ongoingEvents[kind];
}

const activeRoleStates: Record<PcbRole["state"], boolean> = {
  idle: false, working: true, done: false, blocked: true, unknown: false,
  switching: true, closed: false, offline: false, standby: false,
};

export function isActiveRoleState(state: PcbRole["state"]) {
  return activeRoleStates[state];
}

export function boardEventMeta(kind?: BoardEventKind | null): BoardEventMeta {
  return kind ? EVENT_META[kind] : { label: "Running", tone: "blue", glyph: "play" };
}

export function eventBadgeClass(tone: EventTone): string {
  if (tone === "green") return "badge badge-green";
  if (tone === "amber") return "badge badge-amber";
  if (tone === "blue") return "badge badge-blue";
  if (tone === "cyan") return "badge badge-cyan";
  if (tone === "violet") return "badge badge-violet";
  if (tone === "red") return "badge badge-red";
  return "badge";
}

export function ChatExecCard({
  session,
  worktree,
  panes = [],
  summaryRecord,
  teamSummary,
  canWithdraw,
  busy = false,
  onOpenBoard,
  onWithdraw,
}: {
  session: Session;
  worktree: Worktree;
  panes?: readonly Pane[];
  summaryRecord?: BoardSummaryRecord;
  teamSummary: string;
  canWithdraw: boolean;
  busy?: boolean;
  onOpenBoard(): void;
  onWithdraw(): void;
}) {
  const latestKind = summaryRecord?.summary.latestKind;
  const live = session.phase !== "draft" && !isSessionFrozen(session, worktree) && (
    worktree.activity.kind === "working" || worktree.activity.kind === "blocked"
    || panes.some(pane => pane.role && isActiveRoleState(pcbPaneState(pane.state)))
    || (latestKind != null && latestKind !== "dispatched" && isOngoingBoardEvent(latestKind))
  );

  return <article className="chat-exec-card" data-worktree-id={worktree.id} data-board-rev={summaryRecord?.rev ?? "0"} aria-label="Task execution card">
    <button type="button" className="chat-exec-card-main" onClick={onOpenBoard} title={teamSummary || worktree.name}>
      <Icon name={live ? "spinner" : "git-branch"} size={14} className={live ? "composer-spinner" : undefined} />
      <strong>Worktree started</strong>
      {teamSummary && <span className="cec-team">{teamSummary}</span>}
      <span className="cec-cta">View board <Icon name="arrow-up-right" size={14} /></span>
    </button>
    {canWithdraw && <button type="button" className="btn btn-ghost btn-xs" disabled={busy} onClick={onWithdraw}>Withdraw</button>}
  </article>;
}
