import { compareBoardItems, parseBoardRev, type BoardSessionDetail } from "./board-sync";
import type {
  ArchiveRecord, BoardArchiveSummary, BoardEvent, BoardItem, BoardLink, DeliveryBranch, DeliveryPr, PaneState,
  Session, Snapshot, Team, Worktree,
} from "./generated/contract";
import type { PcbRole } from "./pcb-layout";

export interface BoardGroup {
  id: string;
  title: string;
  kind: "item" | "dispatch" | "pr" | "ambiguous";
  state: BoardItem["state"] | "closed" | "unknown" | null;
  links: BoardLink[];
  description?: string;
  events: BoardEvent[];
}

interface BoardHistory {
  events: BoardEvent[];
  currentEvent?: BoardEvent;
  items: Map<string, BoardItem>;
  actorStates: Map<string, PcbRole["state"]>;
  beforeHandoff: Map<string, PcbRole["state"]>;
  initialPanes: Map<string, { roleId: string; name: string }>;
  seenActors: Set<string>;
  openSignals: Map<string, BoardEvent>;
}

export function foldBoardPage(previous: BoardHistory | undefined, page: readonly BoardEvent[], throughRev?: string | null): BoardHistory {
  const history: BoardHistory = {
    events: [...(previous?.events ?? [])], items: new Map(previous?.items), actorStates: new Map(previous?.actorStates),
    beforeHandoff: new Map(previous?.beforeHandoff),
    initialPanes: new Map(previous?.initialPanes), seenActors: new Set(previous?.seenActors),
    openSignals: new Map(previous?.openSignals), currentEvent: previous?.currentEvent,
  };
  const through = throughRev == null ? null : parseBoardRev(throughRev);
  const last = parseBoardRev(previous?.currentEvent?.rev ?? "0");
  for (const event of page) {
    const rev = parseBoardRev(event.rev);
    if (through !== null && rev > through) break;
    if (rev <= last) continue;
    history.currentEvent = event;
    history.events.push(event);
    if (event.itemAfter) history.items.set(event.itemAfter.itemId, event.itemAfter);
    if (event.from) history.seenActors.add(event.from);
    if (event.to) history.seenActors.add(event.to);
    if (event.kind === "worktreeStarted") {
      for (const ref of event.outputs) {
        if (ref.kind === "textSummary") history.initialPanes.set(ref.source, { roleId: ref.value, name: ref.label });
      }
    }
    const actor = event.kind === "reported" ? event.from : event.to ?? event.from;
    if (event.kind === "dispatched" && event.dispatchId) history.openSignals.set(event.dispatchId, event);
    if (event.dispatchId && (event.kind === "reported" || event.kind === "reviewAccepted" || event.kind === "reportAccepted"
      || event.kind === "reviewApproved" || event.kind === "reviewChangesRequested" || event.kind === "reworkRequested")) {
      history.openSignals.delete(event.dispatchId);
    }
    if (actor && event.binding?.kind !== "ambiguous") updateReplayActor(history, actor, event.kind);
    if (event.kind === "archived" || event.kind === "delivered" || event.kind === "abandoned") history.openSignals.clear();
  }
  return history;
}

function updateReplayActor(history: BoardHistory, actor: string, kind: BoardEvent["kind"]) {
  const previous = history.actorStates.get(actor) ?? "unknown";
  const hasAssignment = () => [...history.openSignals.values()].some(dispatch => dispatch.to === actor);
  switch (kind) {
    case "dispatched":
      history.actorStates.set(actor, "working");
      break;
    case "blocked":
      history.actorStates.set(actor, "blocked");
      break;
    case "unblocked":
      history.actorStates.set(actor, hasAssignment() ? "working" : "unknown");
      break;
    case "handoffStarted":
      history.beforeHandoff.set(actor, previous);
      history.actorStates.set(actor, "switching");
      break;
    case "handoffCompleted":
    case "handoffFailed":
      if (previous === "switching") history.actorStates.set(actor, history.beforeHandoff.get(actor) ?? "unknown");
      history.beforeHandoff.delete(actor);
      break;
    case "reviewChangesRequested":
    case "reviewApproved":
      if (previous !== "switching") history.actorStates.set(actor, hasAssignment() ? "working" : kind === "reviewApproved" ? "done" : "blocked");
      break;
    case "reported":
    case "reportAccepted":
    case "reviewAccepted":
      if (previous !== "blocked" && previous !== "switching") history.actorStates.set(actor, hasAssignment() ? "working" : "done");
      break;
  }
}

export function pcbPaneState(state: PaneState): PcbRole["state"] {
  if (state.kind === "known") return state.activity.kind;
  if (state.kind === "unknown" && state.reason === "offline") return "offline";
  return state.kind;
}

interface BoardInput {
  snapshot: Snapshot;
  session: Session;
  worktree?: Worktree;
  team?: Team;
  archive?: ArchiveRecord;
  detail?: BoardSessionDetail;
  selectedRev: string | null;
}

function boardRoles(input: BoardInput, history: BoardHistory, final?: BoardArchiveSummary | null): PcbRole[] {
  const { snapshot, session, worktree, team, selectedRev } = input;
  const names = new Map(snapshot.roles.map(role => [role.id, role.config.name]));
  for (const role of worktree?.frozenTeam.roles ?? []) names.set(role.id, role.config.name);
  for (const added of worktree?.addedRoles ?? []) names.set(added.role.id, added.role.config.name);
  const configured = worktree?.frozenTeam.team.config.roles ?? team?.config.roles ?? [];
  const counts = new Map(configured.map(member => [member.roleId, member.count]));
  const instances = new Map<string, PcbRole>();
  const put = (roleId: string, paneId: string, name: string | undefined, state: PcbRole["state"]) => {
    if (!counts.has(roleId)) counts.set(roleId, 1);
    instances.set(paneId, { roleId, roleName: names.get(roleId) ?? roleId, paneId, name, state });
  };
  const panes = snapshot.panes.filter(pane => pane.sessionId === session.id && pane.worktreeId === session.worktreeId && pane.role);
  if (final) {
    for (const role of final.roleFinalStates) put(role.roleId, role.paneId, undefined, role.state);
  } else if (selectedRev !== null) {
    for (const [id, role] of history.initialPanes) {
      put(role.roleId, id, role.name, history.actorStates.get(id) ?? "unknown");
    }
    for (const pane of panes) {
      if (!instances.has(pane.id) && history.seenActors.has(pane.id)) {
        put(pane.role!.roleId, pane.id, pane.name, history.actorStates.get(pane.id) ?? "unknown");
      }
    }
  } else if (session.worktreeId) {
    for (const added of worktree?.addedRoles ?? []) counts.set(added.role.id, added.member.count);
    for (const pane of panes) {
      if (pane.state.kind !== "closed") put(pane.role!.roleId, pane.id, pane.name, pcbPaneState(pane.state));
    }
  }
  const byRole = new Map<string, PcbRole[]>();
  for (const role of [...instances.values()].sort((a, b) => a.paneId!.localeCompare(b.paneId!))) {
    const peers = byRole.get(role.roleId) ?? [];
    peers.push(role);
    byRole.set(role.roleId, peers);
  }
  return [...counts].flatMap(([roleId, count]) =>
    byRole.get(roleId) ?? [{ roleId, roleName: names.get(roleId) ?? roleId, count, state: "standby" }]);
}

function prKey(value: string) {
  const github = /^https:\/\/github\.com\/([^/]+\/[^/]+)\/pull\/(\d+)\/?$/i.exec(value);
  if (github) return github[1].toLowerCase() + "#" + github[2];
  return /^[^/:]+\/[^/#]+#\d+$/.test(value) ? value.toLowerCase() : value;
}

function boardGroups(history: BoardHistory, items: BoardItem[], branches: (DeliveryBranch | DeliveryPr)[], live: boolean): BoardGroup[] {
  const groups = new Map<string, BoardGroup>();
  const dispatchGroups = new Map<string, string>();
  const prGroups = new Map<string, string>();
  const itemPrs = new Set<string>();
  let ambiguousId: string | undefined;
  function unusedId(base: string): string {
    let id = base;
    while (groups.has(id)) id = "~" + id;
    return id;
  }
  const linkedBranches = new Map(branches.map(b => [prKey(b.prUrl), b]));
  for (const item of items) {
    groups.set(item.itemId, { id: item.itemId, title: item.title, kind: "item", state: item.state,
      links: item.links, description: item.meta.description ?? undefined, events: [] });
    for (const link of item.links) if (link.kind === "pr") itemPrs.add(prKey(link.url));
  }

  function groupForPr(raw: string, title: string) {
    const key = prKey(raw);
    const existing = prGroups.get(key);
    const id = existing ?? unusedId("pr:" + key);
    const branch = linkedBranches.get(key);
    const group = groups.get(id);
    const available = branch && (live || raw === branch.prUrl);
    if (group && (group.kind !== "pr" || group.links.length || !available)) return id;
    const links: BoardLink[] = available ? [{ kind: "pr", provider: "", externalId: key, label: branch.branch ?? key, url: branch.prUrl }] : [];
    if (group) group.links = links;
    else groups.set(id, { id, title, kind: "pr", state: "inProgress", links, events: [] });
    prGroups.set(key, id);
    return id;
  }

  const reference = (event: BoardEvent) => [...event.inputs, ...event.outputs].find(ref => ref.kind === "pr" && ref.available);
  const reviewed = new Map<string, BoardEvent["inputs"][number]>();
  for (const event of history.events) {
    if (!event.dispatchId || (event.kind !== "reviewApproved" && event.kind !== "reviewChangesRequested")) continue;
    const pr = reference(event);
    if (pr) reviewed.set(event.dispatchId, pr);
  }
  for (const event of history.events) {
    let id: string | undefined;
    if (event.binding?.kind === "ambiguous") {
      id = ambiguousId ??= unusedId("unassigned:ambiguous");
      if (!groups.has(id)) groups.set(id, { id, title: "Awaiting association", kind: "ambiguous", state: null, links: [], events: [] });
    } else {
      const pr = (event.dispatchId ? reviewed.get(event.dispatchId) : undefined) ?? reference(event);
      id = event.itemId ?? event.itemAfter?.itemId ?? undefined;
      if (!id && event.dispatchId) id = dispatchGroups.get(event.dispatchId);
      if (!id && pr && (event.dispatchId || event.kind === "prUpdated")) id = groupForPr(pr.value, pr.label === "Pull request" ? pr.value : pr.label);
      if (!id && event.previousDispatchId) id = dispatchGroups.get(event.previousDispatchId);
      if (!id && event.dispatchId) {
        id = unusedId(event.dispatchId);
        groups.set(id, { id, title: event.title, kind: "dispatch", state: "planned", links: [], events: [] });
      }
      if (id && event.dispatchId) dispatchGroups.set(event.dispatchId, id);
    }
    const group = id ? groups.get(id) : undefined;
    if (!group) continue;
    group.events.push(event);
    if (group.kind === "pr" || group.kind === "dispatch") {
      if (group.kind === "pr" && group.state === "done") continue;
      if (event.kind === "dispatched" || event.kind === "reviewApproved") group.state = "inProgress";
      if (event.kind === "reworkRequested" || event.kind === "blocked" || event.kind === "reviewChangesRequested") group.state = "blocked";
      if ((group.kind === "dispatch" && event.kind === "reviewAccepted") || (event.kind === "prUpdated" && event.detail === "merged")) group.state = "done";
    }
  }
  if (live) {
    for (const branch of branches) {
      const key = prKey(branch.prUrl);
      if (itemPrs.has(key) && !prGroups.has(key)) continue;
      const group = groups.get(groupForPr(branch.prUrl, branch.branch ?? key))!;
      if (branch.state === "merged") group.state = "done";
      else if ("number" in branch && branch.state === "closed") group.state = "closed";
      else if (branch.state === "unknown" && group.state === "inProgress") group.state = "unknown";
    }
  }
  return [...groups.values()];
}

export function projectBoard(input: BoardInput) {
  const { session, detail, archive, selectedRev } = input;
  const archiveSummary = detail?.archiveSummary ?? archive?.boardSummary;
  const pruned = detail?.eventsPruned ?? archiveSummary?.eventsPruned;
  const history = foldBoardPage(undefined, pruned ? [] : detail?.events ?? [], selectedRev);
  const live = selectedRev === null || !!pruned;
  const items = (live ? [...(detail?.items ?? [])] : [...history.items.values()]).sort(compareBoardItems);
  const groups = boardGroups(history, items, archive?.deliveryPrs ?? archive?.prs ?? input.worktree?.deliveryBranches ?? [], live);
  const roles = boardRoles(input, history, session.phase === "archived" && live ? archiveSummary : undefined);
  const latest = history.currentEvent;
  const activePanes = new Set(roles.filter(role => role.state === "working").map(role => role.paneId));
  const visible = (event: BoardEvent) => !live || event.kind !== "dispatched" || activePanes.has(event.to ?? undefined);
  const signals = [...history.openSignals.values()].filter(event => event.rev !== latest?.rev && visible(event));
  if (latest && visible(latest)) signals.push(latest);
  return { items, groups, roles, signals, currentEvent: history.currentEvent };
}
