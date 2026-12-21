import { useEffect, useMemo, useState } from "react";
import { StepDetail, StepList, WorkItemCard } from "./board-activity";
import { BoardDraft } from "./board-draft";
import { projectBoard, type BoardGroup } from "./board-projection";
import { parseBoardRev, type BoardSessionDetail, type BoardSummaryRecord } from "./board-sync";
import { boardEventMeta, eventBadgeClass } from "./chat-exec-card";
import type { ControlClient } from "./control-client";
import type {
  ArchiveRecord, ConversationEntry, Manager, Project, Session, Snapshot, Worktree,
} from "./generated/contract";
import { PcbCircuit } from "./pcb-circuit";
import { isSessionFrozen } from "./tree-context-menu";
import { resolveSessionTeam, type BrowserSplitTarget } from "./workspace-sidebar";

export type BoardRoleTarget =
  | { kind: "instance"; paneId: string }
  | { kind: "role-grid"; roleId: string }
  | { kind: "idle-role"; roleId: string };

export type BoardLinkTarget = Omit<BrowserSplitTarget, "kind" | "tabId">;

export interface TaskBoardViewProps {
  client: ControlClient;
  snapshot: Snapshot;
  session: Session;
  manager?: Manager;
  project?: Project;
  worktree?: Worktree;
  archive?: ArchiveRecord;
  entries: ConversationEntry[];
  summary?: BoardSummaryRecord;
  detail?: BoardSessionDetail;
  canSendPrompt: boolean;
  draftTeamBusy?: boolean;
  draftTeamError?: string;
  onChangeDraftTeam(teamId: string): void;
  onOpenChat(): void;
  onOpenArchive(): void;
  onOpenRole(target: BoardRoleTarget): void;
  onOpenLink(target: BoardLinkTarget): void;
  onSendQuickPrompt?(text: string): Promise<void>;
  onReloadBoard(): void;
  onLoadOlderEvents(): void;
}

interface Replay {
  through: string;
  rev: string;
  snapshot: Snapshot;
  worktree?: Worktree;
}

type GroupKey = Pick<BoardGroup, "id" | "kind">;
type GroupSelection = (GroupKey | { eventRev: string }) & { title: string };

function sameGroup(group: BoardGroup | undefined, key: GroupKey) {
  return group?.id === key.id && group.kind === key.kind;
}

export function TaskBoardView(props: TaskBoardViewProps) {
  const pruned = props.detail?.eventsPruned ?? props.archive?.boardSummary?.eventsPruned ?? false;
  return <SessionBoard key={props.session.id + "/" + pruned} {...props} pruned={pruned} />;
}

function SessionBoard(props: TaskBoardViewProps & { pruned: boolean }) {
  const { session, snapshot, manager, worktree, archive, detail, summary, pruned, onLoadOlderEvents } = props;
  const [replay, setReplay] = useState<Replay | null>(null);
  const [selectedGroup, setSelectedGroup] = useState<GroupSelection | null>(null);
  const draft = session.phase === "draft" && !session.worktreeId;
  const archived = session.phase === "archived";
  const resolvedTeam = resolveSessionTeam(snapshot, session);
  const archiveSummary = detail?.archiveSummary ?? archive?.boardSummary;
  const head = detail?.rev ?? archiveSummary?.finalRev ?? summary?.rev ?? "0";
  const through = replay?.through ?? head;
  const missingPages = !!replay && (!detail || detail.loading || !!detail.olderCursor);
  useEffect(() => {
    if ((replay || selectedGroup) && detail?.olderCursor && !detail.loading && !detail.loadingOlder && !detail.error) onLoadOlderEvents();
  }, [replay, selectedGroup, detail?.olderCursor, detail?.loading, detail?.loadingOlder, detail?.error, onLoadOlderEvents]);

  const input = useMemo(() => ({
    session, snapshot: replay?.snapshot ?? snapshot, worktree: replay?.worktree ?? worktree,
    team: resolvedTeam.team, archive, detail,
  }), [session, replay, snapshot, worktree, resolvedTeam.team, archive, detail]);
  const rev = replay?.rev ?? null;
  const projected = useMemo(() => projectBoard({ ...input, selectedRev: rev }), [input, rev]);
  const { groups, roles, signals, currentEvent } = projected;
  const activeGroup = useMemo(() => {
    if (!selectedGroup || missingPages) return undefined;
    const candidates = replay ? projectBoard({ ...input, selectedRev: replay.through }).groups : groups;
    if ("eventRev" in selectedGroup) return candidates.find(group => group.events.some(event => event.rev === selectedGroup.eventRev));
    return candidates.find(group => sameGroup(group, selectedGroup));
  }, [selectedGroup, missingPages, replay, input, groups]);
  const events = detail?.events ?? [];
  const trail = selectedGroup ? activeGroup?.events ?? []
    : replay ? events.filter(event => parseBoardRev(event.rev) <= parseBoardRev(through)) : events;
  const loadingTrail = !detail || detail.loading || detail.loadingOlder || (!!detail.olderCursor && !detail.error);
  const detailEvent = selectedGroup && !replay ? activeGroup?.events.at(-1) : currentEvent;
  const watermark = parseBoardRev(head) > parseBoardRev(summary?.rev ?? "0") ? head : summary?.rev ?? head;
  const pending = replay ? parseBoardRev(watermark) - parseBoardRev(through) : 0n;
  const step = parseBoardRev(rev ?? head);
  const baseline = parseBoardRev(detail?.baselineRev ?? "0");
  const currentSummary = detail?.summary ?? archiveSummary?.summary ?? summary?.summary;
  const total = groups.filter(group => group.kind !== "ambiguous").length;
  const done = groups.filter(group => group.state === "done").length;
  const title = draft ? (resolvedTeam.team?.config.name ?? "Team") + " standby topology"
    : replay ? (missingPages ? "Loading replay" : currentEvent?.title ?? session.name)
    : currentSummary?.latestTitle || currentEvent?.title || session.name;
  const previousDisabled = step <= baseline + 1n;
  const returnLabel = archived ? "Back to archive" : "Back to LIVE";

  function selectStep(target: string) {
    setReplay({ rev: target, through, snapshot: input.snapshot, worktree: input.worktree });
  }
  function selectGroup(group: BoardGroup, target: BoardLinkTarget) {
    props.onOpenLink(target);
    if (pruned) return;
    const last = group.events.at(-1);
    setSelectedGroup(last && group.kind !== "item" ? { eventRev: last.rev, title: group.title }
      : { id: group.id, kind: group.kind, title: group.title });
  }

  return <section className="stage-pane board-stage" aria-label={`Task board ${session.name}`}>
    {archived && <div className="board-replay-banner" role="status">
      <span>{pruned ? "Read-only archive board · Detailed steps passed the 30-day retention window" : "Read-only archive board replay"}</span>
      <button type="button" className="btn btn-ghost btn-xs" onClick={props.onOpenArchive}>Open archive</button>
    </div>}
    <div className="board-top">
      <div className="board-top-head">
        <div className="board-top-left">
          <span className={replay ? "badge badge-violet" : draft || archived ? "badge" : "badge badge-green"}>
            {draft ? "Draft preview" : replay ? `REPLAY · #${rev}/${through}` : `${archived ? "Archived" : "LIVE"} · rev #${head}`}
          </span>
          <strong className="board-top-title">{title}</strong>
        </div>
        {draft && manager && <div className="board-top-right">
          <label className="board-team-picker">Team
            <select className="input" aria-label="Board draft team" value={resolvedTeam.effectiveTeamId}
              disabled={props.draftTeamBusy} onChange={e => props.onChangeDraftTeam(e.currentTarget.value)}>
              {resolvedTeam.isMissing && <option value={resolvedTeam.effectiveTeamId}>Deleted Team ({resolvedTeam.effectiveTeamId})</option>}
              {snapshot.teams.filter(t => !t.projectId || t.projectId === manager.projectId).map(t => <option key={t.id} value={t.id}>{t.config.name}</option>)}
            </select>
          </label>
        </div>}
      </div>
      {props.draftTeamError && <p role="alert" className="inline-alert">{props.draftTeamError}</p>}
      {missingPages ? <div role="status" className="board-empty-note">Loading session history for replay…</div> :
        <PcbCircuit roles={roles} signals={draft ? [] : signals} managerId={session.managerId} draft={draft}
          frozen={!!replay || session.phase === "draft" || isSessionFrozen(session, worktree)}
          onOpenChat={props.onOpenChat} onOpenRole={archived ? undefined : props.onOpenRole} />}
      {!draft && !pruned && (events.length > 0 || replay) && <div className="board-step-controls">
        <button type="button" className="btn btn-ghost btn-xs" disabled={previousDisabled || missingPages}
          onClick={() => selectStep(String(step - 1n))}>Previous step</button>
        <button type="button" className="btn btn-ghost btn-xs" disabled={step >= parseBoardRev(through) || missingPages}
          onClick={() => selectStep(String(step + 1n))}>Next step</button>
        {replay && <>
          <button type="button" className="btn btn-primary btn-xs" onClick={() => setReplay(null)}>{returnLabel}</button>
          {pending > 0n && <span className="badge badge-blue" role="status">{String(pending)} new step{pending === 1n ? "" : "s"}</span>}
          {!archived && <span className="dim-copy">Terminals and linked pages show current data.</span>}
        </>}
      </div>}
    </div>
    {detail?.error && <div className="board-error-box" role="alert">{detail.error}
      <button type="button" className="btn btn-xs" onClick={props.onReloadBoard}>Retry</button>
    </div>}
    {draft ? <BoardDraft {...props} groups={groups} /> : <div className="board-bottom">
      <div className="board-col" aria-label="Work items">
        <div className="board-col-head"><strong>Work items</strong>
          {!missingPages && <span className={total ? "badge badge-green mono" : "badge"}>
            {total ? `${done}/${total}` : archived ? "0 items" : "Waiting for breakdown"}
          </span>}
        </div>
        <div className="board-col-body">
          {!missingPages && groups.map(group => <WorkItemCard key={group.id} group={group} pruned={pruned} partial={!!detail?.olderCursor}
            selected={sameGroup(activeGroup, group)} onSelect={target => selectGroup(group, target)} />)}
          {!missingPages && !groups.length && <div className="board-empty-note">
            {archived && !session.worktreeId ? "Archived before starting a Worktree. No board items or execution events were recorded."
              : archived ? "No work items or delivery PRs were recorded for this archived task."
              : "Waiting for task breakdown. Manager work items and linked PRs will appear here."}
          </div>}
        </div>
      </div>
      <div className="board-col" aria-label="Execution activity">
        <div className="board-col-head"><strong>Execution activity</strong>
          <span className="mono dim-copy">{detail?.loading ? "Loading..." : pruned ? "Expired (>30d)" : `${through} steps`}</span>
        </div>
        <div className="board-col-body">
          {pruned ? <div className="board-ready-card">
            <strong>Detailed step history expired</strong>
            <div className="dim-copy">Events are retained for 30 days after archiving. Permanent work items and key milestones remain available.</div>
            {!!archiveSummary?.keyMilestones.length && <ul className="board-milestone-list">{archiveSummary.keyMilestones.map(m =>
              <li key={m.rev}><span className="mono dim-copy">#{m.rev}</span>{" "}
                <span className={eventBadgeClass(boardEventMeta(m.kind).tone)}>{boardEventMeta(m.kind).label}</span> {m.title}</li>)}</ul>}
          </div> : !missingPages && <>
            {detailEvent && <StepDetail event={detailEvent} selected={!!replay} />}
            {selectedGroup && <div className="board-trail-filter">{activeGroup?.title ?? selectedGroup.title}
              <button type="button" className="btn btn-ghost btn-xs" onClick={() => setSelectedGroup(null)}>Show all steps</button>
            </div>}
            <StepList events={trail} selectedRev={rev} onSelect={selectStep} />
            {selectedGroup && !trail.length && (loadingTrail || !detail?.error) && <div className="board-empty-note">
              {loadingTrail ? "Loading earlier steps for this work item..." : "No execution steps recorded for this work item yet."}
            </div>}
            {!selectedGroup && !events.length && !detail?.loading && <div className="board-empty-note">
              {archived && !session.worktreeId ? "No execution events were recorded for this archived draft."
                : archived ? "No execution events were recorded for this archived task." : "No execution events recorded yet."}
            </div>}
            {detail?.olderCursor && <button type="button" className="btn btn-ghost btn-xs" disabled={detail.loading || detail.loadingOlder}
              onClick={onLoadOlderEvents}>{detail.loadingOlder ? "Loading earlier steps..." : "Load earlier steps"}</button>}
          </>}
        </div>
      </div>
    </div>}
  </section>;
}
