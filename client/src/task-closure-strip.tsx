import { useState, type ReactNode } from "react";
import { safeBrowserUrl } from "./browser-url";
import { ContextMenu, type ContextMenuItem } from "./context-menu";
import type { BoardLink, BoardSummary, Session } from "./generated/contract";
import { Icon } from "./icons";
import { paneActivityKind } from "./pane-activity";
import { deliveryPrLabel, deliveryPrPriority, isDraftTask, isPaneRunning, taskProgressKind } from "./sidebar-progress";
import type { BoardLinkTarget, BoardRoleTarget } from "./task-board-view";
import type { sessionRolesAndPanes } from "./workspace-sidebar";

type TaskInfo = ReturnType<typeof sessionRolesAndPanes>;

const statuses = {
  done: { icon: "check-circle", label: "Delivered" },
  blocked: { icon: "warning", label: "Waiting for input" },
  working: { icon: "spinner", label: "Running" },
  draft: { icon: "circle-dashed", label: "Draft" },
  idle: { icon: "circle-dashed", label: "Idle" },
} as const;

export function projectClosure(session: Session, { worktree, activePanes, roleMap }: TaskInfo) {
  const progress = taskProgressKind(session, worktree, activePanes);
  const state: keyof typeof statuses = isDraftTask(session, worktree) ? "draft" : progress;
  const roles = activePanes.flatMap(pane => {
    const blocked = paneActivityKind(pane) === "blocked";
    if (!pane.role || (!blocked && !isPaneRunning(pane))) return [];
    const name = roleMap.get(pane.role.roleId)?.config.name ?? pane.role.roleId;
    return [{ paneId: pane.id, name, instance: pane.name, blocked }];
  }).sort((a, b) => Number(b.blocked) - Number(a.blocked));
  const branches = [...(worktree?.deliveryBranches ?? [])].sort((a, b) => deliveryPrPriority(a) - deliveryPrPriority(b));
  const prs = branches.map(({ prUrl, state, ciStatus }) => {
    const url = safeBrowserUrl(prUrl);
    const host = url && new URL(url).hostname;
    const number = deliveryPrLabel(url ?? prUrl);
    const ci = state === "open" ? ciStatus ?? undefined : undefined;
    const detail = ci ? " · CI " + ci : " " + state;
    const label = (number === "PR" ? number : "PR " + number) + detail;
    const provider = host === "github.com" ? "github" : host === "gitlab.com" ? "gitlab" : "";
    const link: BoardLink = { url: url ?? prUrl, label, kind: "pr", externalId: number, provider };
    return { number, state, ciStatus: ci, detail, link };
  });
  const noMerged = state === "idle" && prs.length > 0 && prs.every(pr => pr.state === "closed");
  const managerBlocked = session.managerState.kind === "known" && session.managerState.activity.kind === "blocked";
  return { state, roles, prs, noMerged, managerBlocked };
}

function MoreFacts({ items, group }: { items: ContextMenuItem[]; group?: "PR" | "Role" }) {
  const [menu, setMenu] = useState<{ trigger: HTMLButtonElement; x: number; y: number } | null>(null);
  const label = group ? items.length + " more " + group + (items.length === 1 ? "" : "s") : "Task details";
  return <>
    <button type="button" className={group ? "closure-fact" : "closure-fact closure-details"}
      aria-label={label} title={label} aria-haspopup="menu" aria-expanded={!!menu}
      onClick={event => {
        if (menu) return setMenu(null);
        const trigger = event.currentTarget;
        const { left, bottom } = trigger.getBoundingClientRect();
        setMenu({ trigger, x: left, y: bottom });
      }}>
      {group ? "+" + items.length : <Icon name="more" size={14} />}
    </button>
    {menu && items.length > 0 && <ContextMenu {...menu} toggleTrigger
      label={label} items={items} onClose={() => setMenu(null)} />}
  </>;
}

interface TaskClosureStripProps {
  disabled: boolean;
  session: Session;
  info: TaskInfo;
  summary?: BoardSummary;
  viewShortcut: string;
  children?: ReactNode;
  onOpenBoard?(): void;
  onBackToChat?(): void;
  onOpenLink(target: BoardLinkTarget): void;
  onOpenRole(target: BoardRoleTarget): void;
  onArchive?(): void;
  onArchiveDraft(): void;
  onReply?(): void;
}

export function TaskClosureStrip({ disabled, session, info, summary, viewShortcut, children,
  onOpenBoard, onBackToChat, onOpenLink, onOpenRole, onArchive, onArchiveDraft, onReply }: TaskClosureStripProps) {
  const { state, roles, prs, noMerged, managerBlocked } = projectClosure(session, info);
  const { label, icon } = statuses[state];
  const statusLabel = label + (noMerged ? " · No merged PR" : "");
  const layout = state === "blocked" ? "blocked" : "regular";
  const progress = summary && summary.totalCount > 0 ? summary.doneCount + "/" + summary.totalCount : "0";
  const links = prs.map(({ link }) => ({
    id: link.url, label: link.label,
    onSelect: () => onOpenLink({ url: link.url, linkLabel: link.label, linkKind: link.kind, provider: link.provider,
      externalId: link.externalId, keepRelatedTab: false, relatedLinks: prs.filter(pr => pr.link.url !== link.url).map(pr => pr.link) }),
  }));
  const panes = roles.map(({ paneId, name, instance, blocked }) => ({
    id: paneId, label: name + " (" + instance + ") · " + (blocked ? "blocked" : "working"),
    onSelect: () => onOpenRole({ kind: "instance", paneId }),
  }));
  const details: ContextMenuItem[] = [...links, ...panes];
  const showZeroRunning = !roles.length && !prs.some(pr => pr.ciStatus === "running");
  if (showZeroRunning && !onBackToChat && onOpenBoard) details.push({ id: "running", label: "0 running", onSelect: onOpenBoard });
  const blockedRole = state === "blocked" && roles[0]?.blocked ? roles[0] : undefined;
  const reply = state === "blocked" && managerBlocked && onReply;

  return <fieldset className="closure-strip" disabled={disabled} aria-label="Task status and next action" data-state={state}>
    <span className="closure-label" role="status" aria-label={statusLabel} title={statusLabel}>
      <Icon name={icon} className={state === "working" ? "composer-spinner" : undefined} />
      <span>{label}</span>{noMerged && <span className="closure-extra"> · No merged PR</span>}
    </span>
    {onBackToChat ? <button type="button" className="closure-fact closure-return" onClick={onBackToChat}
      aria-label="Back to Chat" title={"Back to Chat (" + viewShortcut + ")"}>
      <Icon name="message" size={14} /><span><span className="closure-return-long">Back to </span>Chat</span>
    </button> : state !== "draft" && onOpenBoard && <button type="button" className="closure-fact" onClick={onOpenBoard}
      aria-label={progress + " items"} title={progress + " items on Board"}>
      <Icon name="list" size={14} /><span>{progress}<span className="closure-extra"> items</span></span>
    </button>}
    {state === "draft" ? <>
      <span className="closure-extra">No Worktree</span>
      {children}
    </> : <>
      <div className="closure-facts">
        {prs.slice(0, 2).map(({ link, number, state, ciStatus, detail }, index) =>
          <button key={link.url} type="button" className="closure-fact closure-pr" data-state={state} data-ci={ciStatus}
            onClick={links[index].onSelect} title={link.label} aria-label={link.label}>
            <span>{number !== "PR" && <span className="closure-extra">PR </span>}{number}<span className="closure-detail">{detail}</span></span>
          </button>)}
        {links.length > 2 && <MoreFacts key={"prs-" + layout} items={links.slice(2)} group="PR" />}
        {roles.slice(0, 2).map(({ name, paneId, blocked }, index) =>
          <button key={paneId} type="button" className="closure-fact closure-role" data-state={blocked ? "blocked" : "working"}
            onClick={panes[index].onSelect} aria-label={panes[index].label} title={panes[index].label}>
            <span>{name}<span className="closure-detail">{blocked ? " · blocked" : " · working"}</span></span>
          </button>)}
        {panes.length > 2 && <MoreFacts key={"roles-" + layout} items={panes.slice(2)} group="Role" />}
        {showZeroRunning && (onBackToChat
          ? <span className="closure-fact">0 running</span>
          : onOpenBoard && <button type="button" className="closure-fact" onClick={onOpenBoard}>0 running</button>)}
      </div>
      {details.length > 0 && <MoreFacts key={layout} items={details} />}
    </>}
    <div className="closure-actions">
      {state === "done" && onArchive && <button type="button" className="btn btn-primary btn-xs" onClick={onArchive}>
        <Icon name="archive" size={14} />Archive
      </button>}
      {state === "draft" && <button type="button" className="btn btn-secondary btn-xs" onClick={onArchiveDraft}
        aria-label="Archive draft" title="Archive draft">
        <Icon name="archive" size={14} /><span>Archive<span className="closure-draft-suffix"> draft</span></span>
      </button>}
      {blockedRole ? <button type="button" className="btn btn-primary btn-xs" onClick={panes[0].onSelect}
        aria-label={"Jump to " + blockedRole.name} title={"Jump to " + blockedRole.name + " (" + blockedRole.instance + ")"}>
        <span><span className="closure-jump">Jump to </span>{blockedRole.name}</span>
      </button> : reply && <button type="button" className="btn btn-primary btn-xs" onClick={reply}
        aria-label="Reply to Manager" title="Reply to Manager">
        <span>Reply<span className="closure-reply-suffix"> to Manager</span></span>
      </button>}
    </div>
  </fieldset>;
}
