import { useEffect, useState } from "react";
import type { BoardEvent, BoardEventKind } from "./generated/contract";
import { boardEventMeta, isActiveRoleState, isOngoingBoardEvent } from "./chat-exec-card";
import { layoutPcb, routePcbTrace, type PcbChip, type PcbRole } from "./pcb-layout";
import { botFrames, botHeads, type BotPose } from "./pixel-bots";
import type { BoardRoleTarget } from "./task-board-view";

interface CircuitProps {
  roles: readonly PcbRole[];
  signals: readonly BoardEvent[];
  managerId?: string;
  draft?: boolean;
  frozen?: boolean;
  onOpenChat(): void;
  onOpenRole?(target: BoardRoleTarget): void;
}

function activeRole(role: PcbRole) {
  return isActiveRoleState(role.state);
}

const poses: Record<BoardEventKind, BotPose> = {
  itemCreated: "typing", itemUpdated: "typing", itemLinked: "carrying", itemClosed: "done",
  worktreeStarted: "discussing", dispatchPending: "discussing", dispatched: "typing", dispatchUncertain: "blocked",
  blocked: "blocked", unblocked: "typing", answerSent: "discussing", answerUncertain: "blocked",
  handoffStarted: "handoff", handoffCompleted: "handoff", handoffFailed: "blocked", reported: "carrying",
  reportAccepted: "done", reviewApproved: "done", reviewChangesRequested: "rework",
  reviewAccepted: "done", reworkRequested: "rework", prUpdated: "inspecting", delivered: "done",
  archived: "done", abandoned: "idle",
};

function PixelBot({ chip, event }: { chip: PcbChip; event?: BoardEvent }) {
  const fallback: Partial<Record<PcbRole["state"], BotPose>> = { working: "typing", blocked: "blocked", done: "done", switching: "handoff" };
  const pose = event ? poses[event.kind] : fallback[chip.state] ?? "idle";
  const role = chip.members[0]?.roleName.toLowerCase() ?? "";
  const head = chip.kind !== "role" ? chip.kind : role.includes("review") ? "review" : role.includes("expert") ? "expert" : "rd";
  const strokes = (paths: Record<string, string>) => Object.entries(paths).map(([part, d]) =>
    <path key={part} stroke={`var(--pcb-bot-${part})`} d={d} />);
  return <g transform="translate(41 12) scale(3) translate(0 .5)" shapeRendering="crispEdges" fill="none" aria-hidden="true">
    {pose !== "blocked" && strokes(botHeads[head])}
    {botFrames[pose].map((frame, i) => <g key={i} className={i ? "pcb-frame-two" : "pcb-frame-one"}>{strokes(frame)}</g>)}
  </g>;
}

function tracePath(from: PcbChip, to: PcbChip, lane?: number, count?: number) {
  return "M" + routePcbTrace(from, to, lane, count).map(point => point.x + " " + point.y).join("L");
}

function clip(text: string, limit: number) {
  return text.length > limit ? text.slice(0, limit - 1) + "…" : text;
}

function Chip({ chip, index, animated, event, action }: { chip: PcbChip; index: number; animated: boolean; event?: BoardEvent; action?: () => void }) {
  const cluster = chip.target?.kind === "role-grid";
  const state = chip.state.toUpperCase();
  const active = chip.members.filter(member => member.state === "working" || member.state === "switching").length;
  const blocked = chip.members.filter(member => member.state === "blocked").length;
  const status = cluster ? active + " active · " + blocked + " blocked" : chip.kind === "manager" ? "Conversation" : chip.kind === "user" ? "Requester" : state;
  const actionLabel = chip.kind === "manager" ? "Open Manager conversation" : "Open " + chip.name + (cluster ? " terminal grid" : " terminal");
  const bubble = event && (event.packet || boardEventMeta(event.kind).label);
  return <g transform={`translate(${chip.x} ${chip.y})`} data-chip-id={chip.id} data-state={chip.state} data-kind={chip.kind}
    data-animated={animated} className="pcb-chip">
    <title>{chip.name} · {status}{event && " · " + event.title}</title>
    {bubble && <g className="pcb-bubble" aria-hidden="true">
      <rect x="0" y="-26" width={chip.width} height="18" rx="4" />
      <text x={chip.width / 2} y="-13">{clip(bubble, 18)}</text>
    </g>}
    <path className="pcb-pins" d="M18 -4h6m10 0h6m10 0h6m10 0h6m10 0h6m10 0h6M18 90h6m10 0h6m10 0h6m10 0h6m10 0h6m10 0h6" />
    <rect className="pcb-chip-body" width={chip.width} height={chip.height} rx="6" />
    <text className="pcb-chip-id" x="8" y="15">U{index}</text>
    <circle className="pcb-led" cx={chip.width - 12} cy="12" r="3.5" />
    <PixelBot chip={chip} event={event}/>
    <text className="pcb-chip-name" x={chip.width / 2} y="63">{clip(chip.name, 15)}</text>
    <text className="pcb-chip-state" x={chip.width / 2} y="78">{status}</text>
    {action && <foreignObject width={chip.width} height={chip.height}>
      <button className="pcb-hit" type="button" onClick={action} aria-label={actionLabel} title={chip.name + " · " + status}>{chip.name}</button>
    </foreignObject>}
  </g>;
}

export function PcbCircuit({ roles, signals, managerId, draft, frozen, onOpenChat, onOpenRole }: CircuitProps) {
  const [hidden, setHidden] = useState(() => typeof document !== "undefined" && document.hidden);
  useEffect(() => {
    const update = () => setHidden(document.hidden);
    document.addEventListener("visibilitychange", update);
    return () => document.removeEventListener("visibilitychange", update);
  }, []);
  const board = layoutPcb(roles);
  const [user, manager] = board.chips;
  const actors = new Map<string, PcbChip>([["user", user], ["USER", user], ["manager", manager], ["MANAGER", manager]]);
  if (managerId) actors.set(managerId, manager);
  for (const chip of board.chips) {
    for (const role of chip.members) {
      if (role.paneId) actors.set(role.paneId, chip);
      if (role.name) actors.set(role.name, chip);
    }
  }
  const actions = new Map<PcbChip, BoardEvent>();
  const traces = signals.flatMap(event => {
    const from = event.from && actors.get(event.from), to = event.to && actors.get(event.to);
    if (from) actions.set(from, event);
    if (to) actions.set(to, event);
    return from && to ? [{ event, from, to }] : [];
  });
  const managerAnimated = !frozen && (roles.some(activeRole) || [...actions.values()].some(event => isOngoingBoardEvent(event.kind)));
  return <div className="pcb-viewport" data-paused={Boolean(frozen || hidden)}>
    <svg className="pcb-circuit" viewBox={`0 0 ${board.width} ${board.height}`} role="group" aria-label="Team topology" data-draft={Boolean(draft)}
      style={{ maxWidth: board.width }}>
      {board.chips.slice(1).map(chip => <path key={chip.id} className="pcb-trace"
        d={tracePath(chip === manager ? user : manager, chip)} />)}
      {traces.map(({ event, from, to }, i) => {
        const d = tracePath(from, to, i, traces.length);
        const ongoing = isOngoingBoardEvent(event.kind);
        return <g key={event.rev} className="pcb-signal" data-rev={event.rev} data-tone={boardEventMeta(event.kind).tone} data-settled={!ongoing}>
          <title>{from.name} → {to.name} · {event.packet || event.title}</title>
          <path d={d} />
          {ongoing && <rect x="-3" y="-3" width="6" height="6" className="pcb-packet" style={{ offsetPath: `path("${d}")` }} />}
        </g>;
      })}
      {board.chips.map((chip, i) => <Chip key={chip.id} chip={chip} index={i} event={actions.get(chip)}
        animated={chip === manager ? managerAnimated : chip.members.some(activeRole)}
        action={chip === manager ? onOpenChat : chip.target && onOpenRole ? () => onOpenRole(chip.target!) : undefined} />)}
    </svg>
  </div>;
}
