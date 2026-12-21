import { useId, useLayoutEffect, useRef } from "react";
import { createPortal } from "react-dom";
import { Icon } from "./icons";
import type { ControlClient } from "./control-client";
import type { Pane, Snapshot } from "./generated/contract";
import { PaneSignIn } from "./pane-sign-in";
import { LeftoverRecovery, MachineRecovery, RetryOfflineArchive } from "./machine-recovery";
import { PaneHandoff } from "./profile-switcher";
import { useEscapeHandler } from "./escape-stack";
import { useOverlayPresence } from "./overlay-guard";
import type { CatchUpItem, CatchUpSummary } from "./catch-up";

export type CatchUpMode = "collapsed" | "expanded" | "dismissed";

interface Props {
  client: ControlClient;
  snapshot: Snapshot;
  summary: CatchUpSummary;
  mode: CatchUpMode;
  reviewed: ReadonlySet<string>;
  onModeChange: (mode: CatchUpMode) => void;
  onSelect: (item: CatchUpItem, terminalPane?: Pane) => void;
}

const sections = [
  { key: "waiting", title: "Waiting for input", short: "waiting" },
  { key: "readyToArchive", title: "Ready to archive", short: "ready to archive" },
  { key: "offline", title: "Offline machines", short: "offline" },
] as const;

export function CatchUpBar({ client, snapshot, summary, mode, reviewed, onModeChange, onSelect }: Props) {
  const id = useId();
  const toggle = useRef<HTMLButtonElement>(null);
  const list = useRef<HTMLElement>(null);
  const space = useRef<HTMLDivElement>(null);
  const groups = sections.filter(section => summary[section.key].length > 0);
  const visible = groups.length > 0 && mode !== "dismissed";
  const expanded = visible && mode === "expanded";
  useEscapeHandler(expanded, () => {
    onModeChange("collapsed");
    toggle.current?.focus();
  });
  useOverlayPresence(expanded);
  useLayoutEffect(() => {
    const items = list.current;
    const reserve = space.current;
    if (!expanded || !items || !reserve) return;
    const fit = () => { reserve.style.height = items.offsetHeight + "px"; };
    fit();
    items.querySelector("button")?.focus({ preventScroll: true });
    const observer = new window.ResizeObserver(fit);
    observer.observe(items);
    return () => observer.disconnect();
  }, [expanded]);

  if (!visible) return null;

  const counts = groups.map(({ key, short }) => `${summary[key].length} ${short}`).join(" · ");
  return <section className="catch-up" aria-label="Since you were away">
    <div className="catch-up-head">
      <button ref={toggle} type="button" className="catch-up-toggle" aria-label="Since you were away" aria-expanded={expanded}
        aria-controls={expanded ? id : undefined} aria-describedby={id + "-counts"}
        onClick={() => onModeChange(expanded ? "collapsed" : "expanded")}>
        <Icon name={expanded ? "caret-down" : "caret-right"} size={14} className="tree-caret" />
        <strong>Since you were away</strong>
        <span className="catch-up-counts" id={id + "-counts"}>{counts}</span>
      </button>
      <button type="button" className="btn btn-ghost btn-xs" onClick={() => onModeChange("dismissed")}>Dismiss</button>
    </div>
    {expanded && <div ref={space} aria-hidden="true" />}
    {expanded && createPortal(<section ref={list} className="catch-up-list" aria-label="Catch-up items" id={id}>
      {groups.map(({ key, title }) => <div key={key}>
        <h3>{title} <span>{summary[key].length}</span></h3>
        <ul>{summary[key].map(item => {
          const pane = key === "waiting" && item.paneId && snapshot.panes.find(pane => pane.id === item.paneId);
          const session = snapshot.sessions.find(s => s.id === item.sessionId);
          const worktree = snapshot.worktrees.find(w => w.id === session?.worktreeId);
          const leftover = worktree?.wakeLeftovers?.find(row => item.id === "leftover:" + row.id);
          return <li key={item.id}>
            <button type="button" className="catch-up-item" onClick={() => onSelect(item)}>
              <span><strong>{item.label}</strong> <span className="catch-up-detail">{item.detail}</span></span>
              {reviewed.has(item.id) && <span className="catch-up-reviewed">Reviewed</span>}
            </button>
            {leftover && <LeftoverRecovery client={client} sessionId={item.sessionId} item={leftover} />}
            {item.id.startsWith("archive:") && session && worktree && <RetryOfflineArchive {...{ client, session, worktree }} />}
            {item.id.startsWith("handoff:") && pane && <PaneHandoff client={client} pane={pane} machines={snapshot.machines}
              onOpenTerminal={target => onSelect(item, target)} />}
            {item.id.startsWith("switch:") && session && (!item.paneId || pane) &&
              <MachineRecovery {...{ client, snapshot, session, worktree }} pane={pane || undefined} />}
            {pane && <PaneSignIn pane={pane} client={client} snapshot={snapshot}
              onOpenTerminal={target => onSelect(item, target)} />}
          </li>;
        })}</ul>
      </div>)}
    </section>, document.body)}
  </section>;
}
