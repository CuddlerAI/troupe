import { useEffect, useRef } from "react";
import type { BoardGroup } from "./board-projection";
import { boardEventMeta, eventBadgeClass } from "./chat-exec-card";
import type { BoardEvent, BoardLink, BoardReference } from "./generated/contract";
import type { BoardLinkTarget } from "./task-board-view";
import { boardLinksToOptions } from "./workspace-sidebar";

const itemStates: Record<NonNullable<BoardGroup["state"]>, [string, string]> = {
  planned: ["Planned", "badge"], inProgress: ["In progress", "badge badge-blue"],
  blocked: ["Blocked", "badge badge-amber"], done: ["Done", "badge badge-green"],
  closed: ["Closed", "badge"], unknown: ["Unknown", "badge badge-amber"],
};

export function WorkItemState({ state }: { state: BoardGroup["state"] }) {
  const [label, cls] = state ? itemStates[state] : ["Unassigned", "badge badge-amber"];
  return <span className={cls}>{label}</span>;
}

export function WorkItemCard({ group, selected, pruned, partial, onSelect }: {
  group: BoardGroup; selected: boolean; pruned: boolean; partial: boolean; onSelect(target: BoardLinkTarget): void;
}) {
  const links = boardLinksToOptions(group.links);
  function open(chosen?: BoardLink) {
    const link = chosen ?? links[0];
    onSelect({
      itemId: group.kind === "item" ? group.id : undefined,
      title: group.title, url: link?.url ?? "", linkLabel: link?.label, provider: link?.provider,
      externalId: link?.externalId, linkKind: link?.kind, relatedLinks: chosen ? undefined : links, keepRelatedTab: !chosen,
      missingReason: link ? undefined : [group.description, "No ticket, PR, or report URL is linked to this item yet."].filter(Boolean).join(" · "),
    });
  }
  return <div className="board-item">
    <button type="button" className="board-item-card" aria-current={selected ? "true" : undefined} onClick={() => open()}>
      <span className="board-item-top">
        <strong className="board-item-title">{group.title}</strong>
        <WorkItemState state={group.state} />
      </span>
      <span className="board-item-meta dim-copy">{[
        group.kind === "item" && group.id,
        !links.length && "No linked page",
        !pruned && `${group.events.length}${partial ? "+" : ""} step${group.events.length === 1 && !partial ? "" : "s"}`,
      ].filter(Boolean).join(" · ")}</span>
      {group.description && <span className="board-item-meta dim-copy">{group.description}</span>}
      {group.kind === "ambiguous" && group.events.map(event =>
        event.binding?.kind === "ambiguous" && <span className="board-item-meta" key={event.rev}>
          #{event.rev} · Candidate dispatches: {event.binding.candidates.join(", ")}
        </span>)}
    </button>
    {links.length > 0 && <div className="board-item-links">
      {links.map(link => <button key={link.url} type="button" className="badge board-link-pill" title={link.url}
        onClick={() => open(link)}>{link.label}</button>)}
    </div>}
  </div>;
}

function References({ label, refs }: { label: string; refs: BoardReference[] }) {
  return <div className="board-step-refs">
    <strong>{label}</strong>
    {refs.length ? <ul>{refs.map((ref, index) => <li key={index}>
      <span>{ref.label}</span>{ref.value !== ref.label && <code>{ref.value}</code>}
      <div className="dim-copy">Source: {ref.source} · {ref.available ? "Available" : "Unavailable"}</div>
    </li>)}</ul> : <span className="dim-copy">None recorded</span>}
  </div>;
}

export function StepDetail({ event, selected }: { event: BoardEvent; selected: boolean }) {
  const card = useRef<HTMLElement>(null);
  useEffect(() => {
    if (selected) card.current?.scrollIntoView({ block: "nearest" });
  }, [event.rev, selected]);
  const meta = boardEventMeta(event.kind);
  return <article ref={card} className="board-ready-card board-step-detail" aria-label="Step inputs and outputs">
    <div className="board-event-head"><span className="mono dim-copy">#{event.rev}</span>
      <span className={eventBadgeClass(meta.tone)}>{meta.label}</span></div>
    <strong>{event.title}</strong>
    {(event.from || event.to) && <span className="dim-copy mono">{[event.from, event.to].filter(Boolean).join(" → ")}</span>}
    {event.packet && <span>{event.packet}</span>}
    {event.detail && <p>{event.detail}</p>}
    {event.binding?.kind === "ambiguous" && <p>Awaiting association · Candidate dispatches: {event.binding.candidates.join(", ")}</p>}
    <References label="Inputs" refs={event.inputs} />
    <References label="Outputs" refs={event.outputs} />
  </article>;
}

export function StepList({ events, selectedRev, onSelect }: {
  events: readonly BoardEvent[]; selectedRev: string | null; onSelect(rev: string): void;
}) {
  return <div className="board-event-list" aria-label="Step history">
    {[...events].reverse().map(event => {
      const meta = boardEventMeta(event.kind);
      return <button key={event.rev} type="button" className="board-event-row" onClick={() => onSelect(event.rev)}
        aria-current={selectedRev === event.rev ? "step" : undefined}>
        <span className="board-event-head"><span className="mono dim-copy">#{event.rev}</span>
          <span className={eventBadgeClass(meta.tone)}>{meta.label}</span>
          <strong className="board-event-title">{event.title}</strong></span>
      </button>;
    })}
  </div>;
}
