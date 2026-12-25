import { useContext, useEffect, useId, useRef, useState, type ReactNode } from "react";
import { useStore } from "zustand";
import { archiveBucketOf, archiveTimestampOf, formatBucketArchiveTime, formatCompactArchiveTime, formatFullArchiveTime,
  groupArchivedByTimeBucket, recordArchiveTime, sortArchivedSessions, type ArchiveBucketKey } from "./archive-time";
import type { WorkspaceStorage } from "./control-storage";
import { AppearanceNavItem } from "./appearance-controls";
import { BrowserNavItem } from "./browser-settings";
import { browserPreference } from "./browser-preference";
import { SidebarProjectRail, type RailProject } from "./sidebar-project-rail";
import { ProjectPanel, ProjectCard, TaskLanes, type StatusFilter } from "./sidebar-project-panel";
import { loadSidebarGrouping, primaryDeliveryPr, projectProgressSummary, saveSidebarGrouping, taskBlockedBadge, taskProgressKind,
  taskSidebarLane, workspaceProgressSummary, type SidebarTaskLane } from "./sidebar-progress";
import { TreeMenuButton, TreeMenus, type OpenTreeMenu } from "./sidebar-tree-menu";
import { Icon } from "./icons";
import { safeBrowserUrl } from "./browser-url";
import type { ControlClient } from "./control-client";
import { ConnectionStatus, ControlConnectionsContext } from "./connection-status";
import type { DesktopUpdaterApi } from "./desktop-updater-api";
import { DesktopUpdates, useDesktopUpdateState } from "./desktop-updates";
import { useEscapeHandler } from "./escape-stack";
import type { BoardLink, BoardLinkKind, Pane, Project, Role, Session, Snapshot, Worktree } from "./generated/contract";
import { leaves } from "./layout";
import { findMachine, useControlMachineId, useMachineLabel } from "./machine-label";
import type { MachineRoutesHandle } from "./machine-routes";
import type { ModelVerification } from "./model-spec";
import { ProgressRing, setupProgress } from "./onboarding";
import { useOverlayPresence } from "./overlay-guard";
import { activityDot, activityLabel, activityLabels, aggregatePaneActivity, paneActivityKind } from "./pane-activity";
import { comparePanes } from "./pane-order";
import { closedManagerIds, isManagerStarting, projectSessions, resolveSessionTeam } from "./project-sessions";
import type { ExplorerOpenRequest } from "./explorer-store";
import type { InspectorTab } from "./right-split";
import {
  computeFleetKpis,
  computeNeedsAttention,
  groupSearchHits,
  searchSettingsEntities,
  type FleetContext,
  type SettingsJumpTarget,
  type SettingsTab,
} from "./settings-fleet";
import { isSessionFrozen, type TreeMenuActions } from "./tree-context-menu";
import { useConfirmDialog } from "./confirm-dialog";
import { useRequest } from "./use-request";
import type { Notify } from "./toast-stack";

export type SessionView = "board" | "chat";

function preferLinkLabel(link: BoardLink, previous: BoardLink) {
  const hasPrState = (item: BoardLink) => item.kind === "pr" && / \((?:open|closed|merged)\)$/.test(item.label);
  const withState = hasPrState(link);
  return withState !== hasPrState(previous) ? withState : link.label.length > previous.label.length;
}

export function boardLinksToOptions(links: BoardLink[]): BoardLink[] {
  const options = new Map<string, BoardLink>();
  for (const link of links) {
    const url = safeBrowserUrl(link.url) ?? link.url;
    const label = link.label.trim() || link.externalId || link.kind;
    const previous = options.get(url);
    const option = { ...link, label, url };
    if (!previous || preferLinkLabel(option, previous)) options.set(url, option);
  }
  return [...options.values()];
}

export interface BrowserSplitTarget {
  kind: "browser";
  tabId?: string;
  url: string;
  title?: string;
  itemId?: string;
  linkLabel?: string;
  provider?: string;
  externalId?: string;
  linkKind?: BoardLinkKind;
  relatedLinks?: BoardLink[];
  keepRelatedTab?: boolean;
  missingReason?: string;
}

export type RoleSplitTarget =
  | { kind: "instance"; paneId: string; configOpen?: boolean }
  | { kind: "role-grid"; roleId: string; configOpen?: boolean; page?: number }
  | { kind: "idle-role"; roleId: string; configOpen?: boolean };

export type ArchiveSplitTarget = { kind: "archive" };

export type ExplorerSplitTarget = { kind: "explorer"; request?: ExplorerOpenRequest };

export type SplitTarget = RoleSplitTarget | { kind: "roles" } | BrowserSplitTarget | ArchiveSplitTarget | { kind: "terminal" } | ExplorerSplitTarget;

export interface ExpandSessionRequest {
  sessionId: string;
  projectId?: string;
  seq: number;
  expand?: boolean;
}

export interface SessionTarget {
  id: string;
  projectId?: string;
  view?: SessionView;
  split?: SplitTarget | null;
  inspectorTab?: InspectorTab;
  managerTerminal?: boolean;
  focus?: "reassign" | "dispatch" | "terminal" | "offline-move" | "composer";
}

export const phaseLabels = {
  draft: "Draft",
  executing: "Running",
  abandoning: "Abandoning",
  delivered: "Delivered",
  archived: "Archived",
};

export function isGitProject(project: Project, hasDeliveryBranch = false): boolean {
  if (project.directoryKind != null) return project.directoryKind === "git";
  return Boolean(
    project.config.integrationBranch?.trim()
    || project.config.hostingUrl?.trim()
    || project.config.repository?.trim()
    || project.hostingAccess !== "unsupported"
    || hasDeliveryBranch,
  );
}

export function sessionRolesAndPanes(snapshot: Snapshot, session: Session) {
  const worktree = snapshot.worktrees.find(item => item.id === session.worktreeId && item.sessionId === session.id);
  const activePanes = worktree
    ? snapshot.panes.filter(pane => pane.worktreeId === worktree.id && pane.state.kind !== "closed").sort(comparePanes)
    : [];
  const team = worktree?.frozenTeam.team ?? resolveSessionTeam(snapshot, session).team;
  const roleMap = new Map<string, Role>();
  if (worktree) {
    for (const role of worktree.frozenTeam.roles) roleMap.set(role.id, role);
    for (const added of worktree.addedRoles) roleMap.set(added.role.id, added.role);
  }
  for (const role of snapshot.roles) if (!roleMap.has(role.id)) roleMap.set(role.id, role);

  const configuredRoleIds: string[] = [];
  const addRoleId = (id: string) => {
    if (!configuredRoleIds.includes(id)) configuredRoleIds.push(id);
  };
  for (const member of team?.config.roles ?? []) addRoleId(member.roleId);
  if (worktree) for (const added of worktree.addedRoles) addRoleId(added.role.id);
  for (const pane of activePanes) if (pane.role) addRoleId(pane.role.roleId);

  const rolePanes = new Map<string, Pane[]>();
  const shellPanes: Pane[] = [];
  for (const pane of activePanes) {
    if (pane.role) {
      const list = rolePanes.get(pane.role.roleId) ?? [];
      list.push(pane);
      rolePanes.set(pane.role.roleId, list);
    } else {
      shellPanes.push(pane);
    }
  }

  const activeRoleIds = configuredRoleIds.filter(rid => (rolePanes.get(rid)?.length ?? 0) > 0);
  const idleRoleIds = configuredRoleIds.filter(rid => (rolePanes.get(rid)?.length ?? 0) === 0);
  const extraRoleIds = worktree && !isSessionFrozen(session, worktree)
    ? snapshot.roles.map(role => role.id).filter(id => !configuredRoleIds.includes(id))
    : [];
  const hasTeam = configuredRoleIds.length > 0 || activePanes.length > 0;
  return { worktree, activePanes, roleMap, configuredRoleIds, rolePanes, shellPanes, activeRoleIds, idleRoleIds, extraRoleIds, hasTeam };
}

function paneSummary(pane: Pane): string {
  if (pane.state.kind === "known") {
    if (pane.state.activity.kind === "blocked" && pane.state.activity.message) return `Blocked: ${pane.state.activity.message}`;
    return activityLabel(pane.state.activity);
  }
  if (pane.state.kind === "switching") return "Switching";
  if (pane.state.kind === "closed") return "Closed";
  return pane.state.reason === "offline" ? "Offline" : "Starting";
}

function UnknownTerminals({ client, snapshot }: { client: ControlClient; snapshot: Snapshot }) {
  const request = useRequest();
  const { confirm, dialog } = useConfirmDialog();
  const machineName = useMachineLabel(client, snapshot.machines);
  return <details className="tree-unrecognized">
    <summary><Icon name="warning" size={14} />Unrecognized terminals · {snapshot.unrecognizedTerminals.length}</summary>
    {dialog}
    <section aria-label="Unrecognized terminals">
      {snapshot.unrecognizedTerminals.map(({ terminal, label, createdMs }) => <div className="tree-unrecognized-row" key={JSON.stringify(terminal)}>
        <span>{machineName(terminal.machineId)} · {terminal.hcTerminalId} {label}</span>
        <div className="tree-unrecognized-actions">
          <button type="button" className="btn btn-xs" disabled={request.busy}
            onClick={() => void request.run(() => client.call("terminal.resolve", { terminal, createdMs, decision: "keep" }))}>Keep</button>
          <button type="button" className="btn btn-xs" disabled={request.busy}
            onClick={() => confirm({
              title: "End unrecognized terminal", confirmLabel: "End terminal", danger: true,
              message: `End terminal ${terminal.hcTerminalId} on ${machineName(terminal.machineId)}? Its running process will stop.`,
            }, () => client.call("terminal.resolve", { terminal, createdMs, decision: "end" }))}>End</button>
        </div>
      </div>)}
    </section>
    {request.error && <p role="alert">{request.error}</p>}
  </details>;
}

export function pendingTargets(snapshot: Snapshot, session: Session): { session: Session; worktree?: Worktree; pending: SessionTarget[] } {
  const worktree = snapshot.worktrees.find(item => item.id === session.worktreeId && item.sessionId === session.id);
  const managerActivity = session.managerState.kind === "known" ? session.managerState.activity : undefined;
  const pending: SessionTarget[] = [];
  if (session.phase !== "archived") {
    if (worktree) {
      const visiblePanes = new Set(leaves(worktree.layout));
      for (const pane of snapshot.panes) {
        if (pane.worktreeId !== worktree.id || pane.state.kind !== "known" || pane.state.activity.kind !== "blocked") continue;
        const canOpenPane = visiblePanes.has(pane.id) || Boolean(pane.terminal);
        pending.push(canOpenPane
          ? { id: session.id, split: { kind: "instance", paneId: pane.id }, inspectorTab: "terminal", focus: "terminal" }
          : { id: session.id, view: "chat", split: null, managerTerminal: false });
      }
    }
    if (managerActivity?.kind === "blocked" || (!pending.length && worktree?.activity.kind === "blocked")) {
      pending.push({ id: session.id, view: "chat", split: null, managerTerminal: false });
    }
  }
  return { session, worktree, pending };
}

function SpawnRoleButton({ worktree, roleId, roleName, standby = false }: {
  worktree: Worktree; roleId: string; roleName: string; standby?: boolean;
}) {
  const { actions, pendingSpawns, setPendingSpawns } = useContext(TreeMenus)!;
  const key = JSON.stringify([worktree.id, roleId]);
  const busy = pendingSpawns.includes(key);
  async function createPane() {
    setPendingSpawns(prev => [...prev, key]);
    try {
      const pane = await actions.client.call("pane.create", { worktreeId: worktree.id, role: roleId, name: "", machineId: null });
      actions.onSelectTarget({ id: worktree.sessionId, split: { kind: "instance", paneId: pane.id, configOpen: false } });
      actions.onNotify(`Started ${pane.name}.`, "success");
    } catch (error) {
      actions.onNotify(error instanceof Error ? error.message : String(error), "error");
    } finally {
      setPendingSpawns(prev => prev.filter(id => id !== key));
    }
  }
  const label = standby ? `Start ${roleName}` : `Add ${roleName} pane`;
  return <button type="button" className={standby ? "bench-start" : "role-add"} disabled={busy}
    title={label} aria-label={label} onClick={() => void createPane()}>{standby ? "Start" : <Icon name="plus" size={14} />}</button>;
}

function ActiveRoleStrip({ session, worktree, project, role, roleId, panes, selected }: {
  session: Session; worktree: Worktree; project: Project; role?: Role; roleId: string; panes: Pane[]; selected: SplitTarget | null;
}) {
  const { actions } = useContext(TreeMenus)!;
  const roleName = role?.config.name ?? roleId;
  const gridActive = selected?.kind === "role-grid" && selected.roleId === roleId;
  const paneActive = (pane: Pane) => selected?.kind === "instance" && selected.paneId === pane.id;
  const active = gridActive || panes.some(paneActive);
  const openGrid = () => actions.onSelectTarget({ id: session.id, split: { kind: "role-grid", roleId, configOpen: false } });
  const single = panes.length === 1;
  const groupActivity = aggregatePaneActivity(panes);
  const overflow = panes.slice(4);
  const blockedOverflow = overflow.filter(pane => paneActivityKind(pane) === "blocked").length;
  const blocked = panes.filter(pane => paneActivityKind(pane) === "blocked").length;
  const gridLabel = `Open ${roleName} terminals grid · ${panes.length} instances${blocked ? ` · ${blocked} waiting for input` : ""}`;
  const menuLabel = `Role actions: ${roleName}`;
  const add = !isSessionFrozen(session, worktree) && <SpawnRoleButton worktree={worktree} roleId={roleId} roleName={roleName} />;
  function instanceButton(pane: Pane, index: number) {
    const kind = paneActivityKind(pane);
    const dot = <span className={`dot ${activityDot(kind)}`} aria-hidden="true" />;
    const summary = paneSummary(pane);
    const compact = kind === "blocked" ? "Wait" : kind === "working" ? "Run" : undefined;
    return <TreeMenuButton key={pane.id} type="button"
      menuLabel={single ? menuLabel : undefined} controls={single && add}
      className={single ? "role-strip-main" : "instance-pill"} data-activity={kind} aria-current={paneActive(pane) || undefined}
      title={`${pane.name} · ${summary}`} aria-label={single ? undefined : `${pane.name} (${summary})`}
      target={{ kind: "role-pane", session, pane, worktree, role, project }}
      onClick={() => actions.onSelectTarget({ id: session.id, split: { kind: "instance", paneId: pane.id, configOpen: false } })}>
      {single ? <>
        <span className="tree-rail-slot">{dot}</span>
        <span className="tree-role-name">{roleName}</span>
        <span className="role-strip-status">{compact ? <>
          <span className="role-status-full">{summary}</span>
          <span className="role-status-compact">{compact}</span>
        </> : summary}</span>
      </> : <>{dot}{index + 1}</>}
    </TreeMenuButton>;
  }
  return <div className={`role-strip-row tree-action-row${active ? " active" : ""}`}>
    {single ? instanceButton(panes[0], 0) :
      <TreeMenuButton type="button" className="role-strip-main tree-role-row" title={`${roleName} · ${activityLabels[groupActivity]}`}
        aria-description={activityLabels[groupActivity]}
        menuLabel={menuLabel} target={{ kind: "role-group", session, roleId, roleName, worktree }} onClick={openGrid}
        controls={<>
          <div className="inline-pills">
            {panes.slice(0, 4).map(instanceButton)}
            {overflow.length > 0 && <button type="button" className="instance-pill" data-activity={blockedOverflow ? "blocked" : undefined}
              aria-current={overflow.some(paneActive) || undefined}
              title={`Open all ${panes.length} instances${blockedOverflow ? ` (${blockedOverflow} waiting for input)` : ""}`}
              onClick={openGrid}>+{overflow.length}</button>}
          </div>
          <button type="button" className="role-grid-button" aria-current={gridActive || undefined}
            aria-label={`Open ${roleName} terminals grid`} title={`Open ${roleName} terminals grid`} onClick={openGrid}><Icon name="grid" size={14} /></button>
          <button type="button" className="role-summary-pill" data-activity={blocked ? "blocked" : undefined}
            aria-current={active || undefined} aria-label={gridLabel} title={gridLabel} onClick={openGrid}>
            {blocked > 0 && <Icon name="warning" size={12} />}{panes.length}
          </button>
          {add}
        </>}>
        <span className="tree-rail-slot" aria-hidden="true">
          <span className={`dot aggregate-dot ${activityDot(groupActivity)}`} data-activity={groupActivity} />
        </span>
        <span className="tree-role-name">{roleName}</span>
      </TreeMenuButton>}
  </div>;
}

function OnCallRoles({ session, info, editable, extraRoleIds, expanded, onToggle, selected }: {
  session: Session; info: ReturnType<typeof sessionRolesAndPanes>; editable?: Worktree; extraRoleIds: string[];
  expanded: boolean; onToggle(): void; selected: SplitTarget | null;
}) {
  const { actions } = useContext(TreeMenus)!;
  const [query, setQuery] = useState("");
  const [showOthers, setShowOthers] = useState(false);
  const { idleRoleIds, roleMap, worktree } = info;
  const nameOf = (id: string) => roleMap.get(id)?.config.name ?? id;
  const hasIdleTeamRoles = idleRoleIds.length > 0;
  const candidates = hasIdleTeamRoles && !showOthers ? idleRoleIds : [...idleRoleIds, ...extraRoleIds];
  const search = query.trim().toLowerCase();
  const visible = candidates.filter(id => {
    const description = roleMap.get(id)?.config.instructions.trimStart().split("\n", 1)[0] ?? "";
    return `${nameOf(id)} ${description}`.toLowerCase().includes(search);
  });
  return <div className="bench-bar">
    <button type="button" className="bench-toggle" aria-expanded={expanded} onClick={onToggle}>
      <span className="tree-rail-slot"><Icon name="plus" size={14} /></span>
      <span className="bench-label">{hasIdleTeamRoles ? `On call (${idleRoleIds.length})` : "Add role"}</span>
      <Icon name={expanded ? "chevron-up" : "chevron-down"} size={14} />
    </button>
    {expanded && <div className="bench-panel">
      <input className="input bench-search" type="search" placeholder="Filter roles..." aria-label="Filter roles"
        value={query} onChange={event => setQuery(event.currentTarget.value)} />
      <div className="bench-list">
        {visible.map(roleId => {
          const roleName = nameOf(roleId);
          const active = selected?.kind === "idle-role" && selected.roleId === roleId;
          return <div className="bench-item tree-action-row" key={roleId}>
            <TreeMenuButton type="button" className="tree-idle-chip" aria-current={active || undefined}
              menuLabel={`Role actions: ${roleName}`}
              controls={editable && <SpawnRoleButton worktree={editable} roleId={roleId} roleName={roleName} standby />}
              target={{ kind: "idle-role", session, roleId, roleName, worktree }}
              onClick={() => actions.onSelectTarget({ id: session.id, split: { kind: "idle-role", roleId, configOpen: false } })}>
              <span className="dot-ring" aria-hidden="true" />
              <span className="tree-role-name">{roleName}</span>
              {extraRoleIds.includes(roleId) && <span className="dim-copy">Extra</span>}
            </TreeMenuButton>
          </div>;
        })}
        {!visible.length && <span className="dim-copy">No matching roles</span>}
      </div>
      {hasIdleTeamRoles && extraRoleIds.length > 0 && <button type="button" className="btn btn-ghost btn-xs bench-other"
        onClick={() => setShowOthers(!showOthers)}>{showOthers ? "Team roles only" : `+ Show other roles (${extraRoleIds.length})`}</button>}
    </div>}
  </div>;
}

export function WorkspaceSidebar({
  client,
  updater,
  storage,
  snapshot,
  mode,
  collapsed,
  sidebarToggle,
  settingsTab,
  onSettingsTab,
  onNavigateSettings,
  verifications,
  routes,
  onEnterSettings,
  mac,
  onOpenCommandPalette,
  onOpenShortcuts,
  onExitSettings,
  selectedSessionId,
  selectedProjectId,
  onSelectProject,
  onSwitchProject,
  expandSessionRequest,
  splitTarget,
  onSelectTarget,
  onOpenNewProject,
  onCreateSession,
  onEditProject,
  onProjectAction,
  projectBusy,
  onRenameTask,
  onNotify,
  checklistDismissed,
  onDismissChecklist,
  onOpenOnboarding,
}: {
  client: ControlClient;
  updater?: DesktopUpdaterApi;
  snapshot: Snapshot;
  storage?: WorkspaceStorage;
  mode: "session" | "project" | "settings";
  collapsed: boolean;
  sidebarToggle: ReactNode;
  settingsTab: SettingsTab;
  onSettingsTab(tab: SettingsTab): void;
  onNavigateSettings?(target: SettingsJumpTarget): void;
  verifications?: Record<string, ModelVerification>;
  routes?: MachineRoutesHandle;
  onEnterSettings(): void;
  mac: boolean;
  onOpenCommandPalette(): void;
  onOpenShortcuts(): void;
  onExitSettings(): void;
  selectedSessionId?: string;
  selectedProjectId?: string;
  onSelectProject(id: string): void;
  onSwitchProject(id: string): void;
  expandSessionRequest?: ExpandSessionRequest | null;
  splitTarget: SplitTarget | null;
  onSelectTarget(target: SessionTarget): void;
  onOpenNewProject(): void;
  onCreateSession(managerId: string): void;
  onEditProject(project: Project): void;
  onProjectAction: TreeMenuActions["onProjectAction"];
  projectBusy: boolean;
  onRenameTask(session: Session): void;
  onNotify: Notify;
  checklistDismissed: boolean;
  onDismissChecklist(): void;
  onOpenOnboarding(): void;
}) {
  const browsers = useStore(browserPreference, state => state.installed);
  const [settingsSearch, setSettingsSearch] = useState("");
  const [searchOpen, setSearchOpen] = useState(false);
  const [searchFocused, setSearchFocused] = useState(false);
  const [searchActiveIndex, setSearchActiveIndex] = useState(0);
  const searchListboxId = useId();
  const settingsSearchInput = useRef<HTMLInputElement>(null);
  const controlConnections = useContext(ControlConnectionsContext);
  const controlInfo = useStore(client.store, state => state.controlInfo);
  const controlVersion = useStore(client.store, state => state.controlVersion);
  const updateState = useDesktopUpdateState(updater);
  const filterInput = useRef<HTMLInputElement>(null);
  const [keyword, setKeyword] = useState("");
  const [statusFilter, setStatusFilter] = useState<StatusFilter>("all");
  const [grouping, setGrouping] = useState(() => loadSidebarGrouping(storage));
  const [expandedTasks, setExpandedTasks] = useState<Record<string, boolean>>({});
  const [collapsedLanes, setCollapsedLanes] = useState<Record<string, Partial<Record<SidebarTaskLane, boolean>>>>({});
  const [closedRows, setClosedRows] = useState<Record<string, boolean>>({});
  const [collapsedBuckets, setCollapsedBuckets] = useState<Record<string, boolean>>({});
  const query = keyword.trim().toLowerCase();
  const filtering = Boolean(query) || statusFilter !== "all";
  const openProjects = snapshot.projects.filter(project => !project.closed);
  const now = new Date();
  const selectedSession = snapshot.sessions.find(item => item.id === selectedSessionId);
  function projectOf(id?: string) {
    const session = id === selectedSessionId ? selectedSession : snapshot.sessions.find(item => item.id === id);
    return snapshot.managers.find(item => item.id === session?.managerId)?.projectId;
  }
  const targetProjectId = selectedProjectId ?? projectOf(selectedSessionId);
  const selectedProject = snapshot.projects.find(project => project.id === targetProjectId);
  const selection = selectedProject?.id;
  const selectedOpenId = selectedProject?.closed ? undefined : selection;
  const [railProjectId, setRailProjectId] = useState<string | null | undefined>(selectedOpenId ?? openProjects[0]?.id);
  const focusId = railProjectId === null ? null
    : openProjects.find(project => project.id === railProjectId)?.id ?? openProjects[0]?.id;
  const [scrollToTask, setScrollToTask] = useState<string>();

  function scrollTarget(row: HTMLDivElement | null) {
    if (!row) return;
    const pane = [...row.querySelectorAll(".tree-team-block [aria-current], .tree-inst-row.active")]
      .find(node => node.checkVisibility());
    (pane ?? row).scrollIntoView?.({ block: "nearest" });
    setScrollToTask(undefined);
  }

  function focusProject(id: string | null | undefined) {
    setRailProjectId(id);
    setStatusFilter("all");
  }

  function switchProject(id: string | null) {
    focusProject(id);
    if (id !== null) onSwitchProject(id);
  }

  function revealArchiveBucket(projectId: string | null | undefined, bucket: ArchiveBucketKey) {
    const stateKey = `${projectId ?? "all"}:${bucket}`;
    setCollapsedBuckets(prev => {
      if (prev[stateKey] !== true) return prev;
      const next = { ...prev };
      delete next[stateKey];
      return next;
    });
  }

  function revealTask(sessionId: string, projectId: string, expand: boolean) {
    const targetFocusId = openProjects.some(project => project.id === projectId) ? projectId : null;
    focusProject(targetFocusId);
    setKeyword("");
    const session = snapshot.sessions.find(item => item.id === sessionId);
    if (session?.phase === "archived") {
      revealArchiveBucket(targetFocusId, archiveBucketOf(archiveTimestampOf(snapshot, sessionId), now));
    } else if (session) {
      const { worktree, activePanes } = sessionRolesAndPanes(snapshot, session);
      const lane = taskSidebarLane(taskProgressKind(session, worktree, activePanes));
      setCollapsedLanes(prev => ({ ...prev, [projectId]: { ...prev[projectId], [lane]: false } }));
      if (expand) setExpandedTasks(prev => ({ ...prev, [sessionId]: true }));
      setScrollToTask(sessionId);
    }
  }

  const [previousSelection, setPreviousSelection] = useState({ selectedProjectId, selectedSessionId, selection });
  const selectedArchiveBucket = selectedSession?.phase === "archived"
    ? archiveBucketOf(archiveTimestampOf(snapshot, selectedSession.id), now) : undefined;
  const selectedArchiveKey = selectedSession && selectedArchiveBucket ? `${selectedSession.id}:${selectedArchiveBucket}` : undefined;
  const [revealedArchiveKey, setRevealedArchiveKey] = useState(selectedArchiveKey);
  const [handledRequest, setHandledRequest] = useState<number>();
  const selectionChanged = previousSelection.selectedProjectId !== selectedProjectId || previousSelection.selectedSessionId !== selectedSessionId
    || previousSelection.selection !== selection;
  const nextFocusId = selectionChanged && selection ? (selectedOpenId ?? null) : focusId;
  if (nextFocusId !== railProjectId) focusProject(nextFocusId);
  if (selectionChanged) {
    setPreviousSelection({ selectedProjectId, selectedSessionId, selection });
  }
  if (revealedArchiveKey !== selectedArchiveKey) {
    setRevealedArchiveKey(selectedArchiveKey);
    if (selectedArchiveBucket) revealArchiveBucket(nextFocusId, selectedArchiveBucket);
  }
  if (expandSessionRequest && expandSessionRequest.seq !== handledRequest) {
    const { sessionId, projectId, expand, seq } = expandSessionRequest;
    const owner = projectOf(sessionId) ?? projectId;
    if (owner && snapshot.sessions.some(session => session.id === sessionId)) {
      setHandledRequest(seq);
      revealTask(sessionId, owner, expand !== false);
    }
  }

  const [pendingSpawns, setPendingSpawns] = useState<string[]>([]);
  const [expandedBench, setExpandedBench] = useState<Record<string, boolean>>({});
  const [lastJump, setLastJump] = useState<string>();
  const [contextMenu, setContextMenu] = useState<OpenTreeMenu>();
  const { confirm, dialog } = useConfirmDialog();
  useEffect(() => {
    if (collapsed) setContextMenu(undefined);
  }, [collapsed]);
  const controlMachineId = useControlMachineId(client);
  const machineName = useMachineLabel(client, snapshot.machines);
  const progress = setupProgress(snapshot);
  const settingsSearchActive = mode === "settings" && !collapsed && searchOpen && settingsSearch.trim().length > 0;
  useEscapeHandler(mode === "settings" && !collapsed && (searchOpen || (searchFocused && settingsSearch.length > 0)), () => {
    setSettingsSearch("");
    setSearchOpen(false);
    setSearchActiveIndex(0);
    return true;
  });
  useOverlayPresence(settingsSearchActive);

  if (collapsed) return <aside className="sidebar" hidden>{dialog}</aside>;
  const windowBar = <div className="sidebar-window-bar">
    {sidebarToggle}
    {mode === "settings"
      ? <button type="button" className="btn btn-ghost btn-sm" onClick={onExitSettings}><Icon name="arrow-left" size={14} /> Back to app</button>
      : <ConnectionStatus status="connected" detail="" onNotify={onNotify} />}
  </div>;
  if (mode === "settings") {
    const cpName = controlConnections?.state.target?.name ?? controlInfo?.controlHostName ?? "Control plane";
    const cpVersionShort = (controlVersion ?? controlInfo?.controlVersion)?.split("+")[0];
    const fleetCtx: FleetContext = {
      snapshot,
      controlMachineId,
      controlInfo,
      verifications: verifications ?? {},
      routes,
      updateState,
      controlName: cpName,
      controlVersion: controlVersion ?? controlInfo?.controlVersion,
    };
    const kpis = computeFleetKpis(fleetCtx);
    const triage = computeNeedsAttention(fleetCtx);
    const searchHits = settingsSearchActive ? searchSettingsEntities(fleetCtx, settingsSearch, browsers) : [];
    const groupedHits = groupSearchHits(searchHits);
    const clampedIndex = searchHits.length > 0 ? Math.min(searchActiveIndex, searchHits.length - 1) : 0;
    const jump = (target: SettingsJumpTarget) => {
      if (onNavigateSettings) onNavigateSettings(target);
      else onSettingsTab(target.tab);
      setSettingsSearch("");
      setSearchOpen(false);
      setSearchActiveIndex(0);
    };
    const updateDot = updateState?.status === "downloaded"
      ? "dot-green"
      : updateState?.status === "available" || updateState?.status === "downloading"
        ? "dot-blue"
        : null;
    const updateDotLabel = updateState?.status === "downloaded" ? "Update ready" : "Update available";
    const activeHitId = settingsSearchActive && searchHits[clampedIndex]
      ? `${searchListboxId}-opt-${clampedIndex}`
      : undefined;
    let flatIndex = 0;

    return <aside className="sidebar" aria-label="Settings navigation">
      {dialog}
      {windowBar}
      <div className="sidebar-search-wrap">
        <div
          className="settings-search-box"
          onBlur={event => {
            if (!event.currentTarget.contains(event.relatedTarget as Node | null)) {
              setSearchOpen(false);
              setSearchFocused(false);
            }
          }}
        >
          <span className="settings-search-ico" aria-hidden="true"><Icon name="search" size={14} /></span>
          <input
            ref={settingsSearchInput}
            type="text"
            role="combobox"
            aria-autocomplete="list"
            aria-expanded={settingsSearchActive}
            aria-controls={settingsSearchActive ? searchListboxId : undefined}
            aria-activedescendant={activeHitId}
            className="input settings-search-input"
            value={settingsSearch}
            placeholder="Search settings..."
            aria-label="Search settings"
            autoComplete="off"
            onFocus={() => {
              setSearchFocused(true);
              if (settingsSearch.trim()) setSearchOpen(true);
            }}
            onChange={event => {
              const value = event.currentTarget.value;
              setSettingsSearch(value);
              setSearchOpen(Boolean(value.trim()));
              setSearchActiveIndex(0);
            }}
            onKeyDown={event => {
              if (!settingsSearchActive || searchHits.length === 0) return;
              if (event.key === "ArrowDown") {
                event.preventDefault();
                setSearchActiveIndex(prev => (prev + 1) % searchHits.length);
              } else if (event.key === "ArrowUp") {
                event.preventDefault();
                setSearchActiveIndex(prev => (prev - 1 + searchHits.length) % searchHits.length);
              } else if (event.key === "Enter") {
                event.preventDefault();
                const hit = searchHits[clampedIndex];
                if (hit) jump(hit.target);
              }
            }}
          />
          {settingsSearch && <button
            type="button"
            className="settings-search-clear"
            aria-label="Clear search"
            onClick={() => {
              setSettingsSearch("");
              setSearchOpen(false);
              setSearchActiveIndex(0);
              settingsSearchInput.current?.focus();
            }}
          >
            <Icon name="close" size={14} />
          </button>}
          {settingsSearchActive && <div
            id={searchListboxId}
            className="settings-search-results"
            role="listbox"
            aria-label="Search results"
            onMouseDown={event => event.preventDefault()}
          >
            {searchHits.length === 0 ? <div className="settings-search-empty">
              No matching Machine, CLI Profile, Plugin, Skill Pack, or Role for &quot;{settingsSearch.trim()}&quot;.
            </div> : groupedHits.map(({ group, items }) => <div key={group}>
              <div className="settings-search-group-title">{group}</div>
              {items.map(hit => {
                const index = flatIndex++;
                return <button
                  key={hit.id}
                  id={`${searchListboxId}-opt-${index}`}
                  type="button"
                  role="option"
                  aria-selected={index === clampedIndex}
                  className="settings-search-hit"
                  onMouseEnter={() => setSearchActiveIndex(index)}
                  onClick={() => jump(hit.target)}
                >
                  <span className="settings-search-hit-left">
                    <Icon name={hit.icon} size={14} />
                    <span className="settings-search-hit-title">{hit.title}</span>
                  </span>
                  <span className="settings-search-hit-sub">{hit.sub}</span>
                </button>;
              })}
            </div>)}
          </div>}
        </div>
      </div>
      <div className="sidebar-body">
        <nav className="settings-nav-list settings-nav-groups" aria-label="Settings sections">
          <div className="settings-nav-group">
            <button
              type="button"
              className={settingsTab === "overview" ? "settings-nav-item active" : "settings-nav-item"}
              aria-current={settingsTab === "overview" ? "page" : undefined}
              onClick={() => onSettingsTab("overview")}
            >
              <span className="settings-nav-left"><Icon name="grid" size={16} /><span className="settings-nav-label">Overview</span></span>
              <span className="settings-nav-right">
                {triage.length > 0
                  ? <span className="settings-nav-pill-amber">{triage.length}</span>
                  : <span className="settings-nav-pill-green"><Icon name="check" size={14} label="All clear" /></span>}
              </span>
            </button>
          </div>
          <div className="settings-nav-group">
            <div className="settings-nav-heading">Infrastructure</div>
            <button
              type="button"
              className={settingsTab === "system" ? "settings-nav-item active" : "settings-nav-item"}
              aria-current={settingsTab === "system" ? "page" : undefined}
              onClick={() => onSettingsTab("system")}
            >
              <span className="settings-nav-left"><Icon name="download" size={16} /><span className="settings-nav-label">Control Plane</span></span>
              <span className="settings-nav-right">
                {updateDot && <>
                  <span className={`dot ${updateDot}`} title={updateDotLabel} aria-hidden="true" />
                  <span className="sr-only">{updateDotLabel}</span>
                </>}
              </span>
            </button>
            <button
              type="button"
              className={settingsTab === "machines" ? "settings-nav-item active" : "settings-nav-item"}
              aria-current={settingsTab === "machines" ? "page" : undefined}
              onClick={() => onSettingsTab("machines")}
            >
              <span className="settings-nav-left"><Icon name="server" size={16} /><span className="settings-nav-label">Machines &amp; Models</span></span>
              <span className="settings-nav-right">
                {kpis.machineNotices > 0 && <>
                  <span className="dot dot-amber" title={`${kpis.machineNotices} notices`} aria-hidden="true" />
                  <span className="sr-only">{kpis.machineNotices} {kpis.machineNotices === 1 ? "notice" : "notices"}, </span>
                </>}
                <span>{kpis.totalCliProfiles}</span>
              </span>
            </button>
          </div>
          <div className="settings-nav-group">
            <div className="settings-nav-heading">Agent Capabilities</div>
            <button
              type="button"
              className={settingsTab === "roles" ? "settings-nav-item active" : "settings-nav-item"}
              aria-current={settingsTab === "roles" ? "page" : undefined}
              onClick={() => onSettingsTab("roles")}
            >
              <span className="settings-nav-left"><Icon name="shield" size={16} /><span className="settings-nav-label">Roles</span></span>
              <span className="settings-nav-right"><span>{snapshot.roles.length}</span></span>
            </button>
            <button
              type="button"
              className={settingsTab === "skills" ? "settings-nav-item active" : "settings-nav-item"}
              aria-current={settingsTab === "skills" ? "page" : undefined}
              onClick={() => onSettingsTab("skills")}
            >
              <span className="settings-nav-left"><Icon name="package" size={16} /><span className="settings-nav-label">Skills</span></span>
              <span className="settings-nav-right">
                {kpis.skillNotices > 0 && <>
                  <span className="dot dot-amber" title={`${kpis.skillNotices} notices`} aria-hidden="true" />
                  <span className="sr-only">{kpis.skillNotices} {kpis.skillNotices === 1 ? "notice" : "notices"}, </span>
                </>}
                <span>{snapshot.skillPacks.length}</span>
              </span>
            </button>
            <button
              type="button"
              className={settingsTab === "plugins" ? "settings-nav-item active" : "settings-nav-item"}
              aria-current={settingsTab === "plugins" ? "page" : undefined}
              onClick={() => onSettingsTab("plugins")}
            >
              <span className="settings-nav-left"><Icon name="plug" size={16} /><span className="settings-nav-label">Plugins</span></span>
              <span className="settings-nav-right">
                {kpis.pluginChecksWarn > 0 && <>
                  <span className="dot dot-amber" title={`${kpis.pluginChecksWarn} checks need action`} aria-hidden="true" />
                  <span className="sr-only">{kpis.pluginChecksWarn} {kpis.pluginChecksWarn === 1 ? "check needs" : "checks need"} action, </span>
                </>}
                <span>{snapshot.plugins.length}</span>
              </span>
            </button>
          </div>
          <div className="settings-nav-group">
            <div className="settings-nav-heading">Interface</div>
            <AppearanceNavItem current={settingsTab === "appearance"} onSelect={() => onSettingsTab("appearance")} />
            <BrowserNavItem current={settingsTab === "browser"} onSelect={() => onSettingsTab("browser")} />
          </div>
        </nav>
      </div>
      <div className="sidebar-foot">
        <button type="button" className="settings-foot-row" onClick={() => onSettingsTab("system")}>
          <span className="settings-foot-left">
            <span className={`dot ${controlConnections?.state.override ? "dot-amber" : "dot-green"}`} aria-hidden="true" />
            <span className="settings-foot-name" title={cpName}>{cpName}</span>
            <span className="sr-only"> ({controlConnections?.state.override ? "Override connection" : "Connected"})</span>
          </span>
          {controlConnections?.state.override
            ? <span className="badge badge-amber settings-foot-override">Override</span>
            : cpVersionShort && <span className="settings-foot-version">v{cpVersionShort}</span>}
        </button>
      </div>
    </aside>;
  }

  const closedManagers = closedManagerIds(snapshot);
  const openSessions = snapshot.sessions.filter(session => !closedManagers.has(session.managerId));
  const pending = openSessions.flatMap(session => pendingTargets(snapshot, session).pending);
  const workspace = workspaceProgressSummary(snapshot, openProjects);
  const matches = (name: string) => name.toLowerCase().includes(query);
  const projects = openProjects.map(project => {
    const sessions = projectSessions(snapshot, project.id);
    const ids = new Set(sessions.map(session => session.id));
    const git = isGitProject(project, snapshot.worktrees.some(w => ids.has(w.sessionId) && w.deliveryBranches.length > 0));
    const manager = snapshot.managers.find(item => item.projectId === project.id);
    const summary = projectProgressSummary(snapshot, project);
    const target: RailProject["target"] = { kind: "project", project, git, manager, hasTasks: summary.total > 0 };
    const nameMatches = matches(project.config.name);
    const matching = nameMatches ? sessions : sessions.filter(session => matches(session.name));
    return { target, summary, nameMatches, matching };
  });
  const focus = projects.find(item => item.target.project.id === focusId);
  const visible = focus ? [focus] : projects;
  function taskRow(session: Session, project: Project) {
    const info = sessionRolesAndPanes(snapshot, session);
    const kind = taskProgressKind(session, info.worktree, info.activePanes);
    return { session, info, kind, project };
  }
  const groups = visible.map(item => {
    const tasks = item.matching.filter(session => session.phase !== "archived")
      .map(session => taskRow(session, item.target.project))
      .filter(task => statusFilter === "all" || taskSidebarLane(task.kind) === statusFilter);
    return { ...item, tasks };
  });
  const cards = groups.filter(item => item.tasks.length || (statusFilter === "all" && item.nameMatches));
  const blocked = groups.flatMap(item => item.tasks.filter(task => task.kind === "blocked"));
  const archivedAtBySession = new Map(snapshot.archives.map(record => [record.sessionId, recordArchiveTime(record)]));
  const archiveProjects = new Map<string, string>();
  const archived = statusFilter === "all" ? sortArchivedSessions(visible.flatMap(item => {
    const sessions = item.matching.filter(s => s.phase === "archived");
    if (!focus) for (const session of sessions) archiveProjects.set(session.id, item.target.project.config.name);
    return sessions;
  }), archivedAtBySession) : [];
  const buckets = groupArchivedByTimeBucket(archived, archivedAtBySession, now);
  const closedMatches = snapshot.projects.flatMap(project => {
    if (!project.closed) return [];
    const history = projectSessions(snapshot, project.id).filter(session => session.phase === "archived");
    const nameMatches = matches(project.config.name);
    const tasks = nameMatches ? history : history.filter(session => matches(session.name));
    return nameMatches || tasks.length ? [{ project, tasks, count: history.length }] : [];
  });
  const closedProjects = !focus && statusFilter === "all" ? closedMatches : [];
  const otherMatches = focus && query
    ? projects.filter(item => item !== focus && (item.nameMatches || item.matching.length)).length + closedMatches.length : 0;
  const empty = (focus ? groups[0].tasks.length === 0 : cards.length === 0)
    && !archived.length && !closedProjects.length && !otherMatches;

  function changeKeyword(value: string) {
    setKeyword(value);
    setClosedRows({});
  }

  function archivedTask(session: Session, bucket?: ArchiveBucketKey) {
    const active = selectedSessionId === session.id;
    const iso = archivedAtBySession.get(session.id);
    const fullTime = formatFullArchiveTime(iso);
    const shortTime = bucket ? formatBucketArchiveTime(iso, bucket, now) : formatCompactArchiveTime(iso, now);
    const project = archiveProjects.get(session.id);
    return <div key={session.id} className="tree-action-row"><TreeMenuButton
      type="button"
      className={active ? "tree-task-row active" : "tree-task-row"}
      aria-current={active || undefined} title={`${session.name} · ${fullTime}`}
      menuLabel={`Task actions: ${session.name}`}
      target={{ kind: "archived-session", session }}
      onClick={() => onSelectTarget({ id: session.id, view: "chat" })}
    >
      <span className="tree-task-name">{session.name}</span>
      {project && <span className="archived-project-tag" title={project}>{project}</span>}
      <time className="archived-time mono" dateTime={iso} title={fullTime}>{shortTime}</time>
    </TreeMenuButton></div>;
  }

  function jumpPending() {
    if (!pending.length) return;
    const keyOf = (t: SessionTarget) => `${t.id}:${t.view ?? ""}:${t.split?.kind === "instance" ? t.split.paneId : ""}`;
    const last = pending.findIndex(target => keyOf(target) === lastJump);
    const target = pending[(last + 1) % pending.length];
    const owner = projectOf(target.id);
    if (owner) revealTask(target.id, owner, true);
    setLastJump(keyOf(target));
    onSelectTarget(target);
  }

  function boundManagerMachine(project: Project, session: Session): string {
    const manager = snapshot.managers.find(m => m.id === session.managerId);
    const profileId = session.currentProfileId ?? manager?.config.cliOrder[0];
    const profile = snapshot.cliProfiles.find(p => p.id === profileId);
    const primary = project.config.primaryMachineId;
    const id = session.managerTerminal?.machineId ?? session.managerMachineId ?? profile?.config.machineId ?? primary;
    const canonical = (value: string) => findMachine(snapshot.machines, value)?.id ?? value;
    return canonical(id) === canonical(primary) ? "" : machineName(id);
  }

  const actions: TreeMenuActions = {
    confirm,
    client, snapshot, controlMachineId, onNotify, onSelectTarget, onCreateSession, onEditProject, onProjectAction, projectBusy, onRenameTask,
    onToggleProject(projectId, collapsed) {
      const tasks = projectSessions(snapshot, projectId).filter(session => session.phase !== "archived");
      setExpandedTasks(prev => ({ ...prev, ...Object.fromEntries(tasks.map(task => [task.id, !collapsed])) }));
      if (!collapsed) {
        focusProject(projectId);
        setCollapsedLanes(prev => ({ ...prev, [projectId]: {} }));
      }
    },
  };

  function renderTask({ session, info, project, kind }: ReturnType<typeof taskRow>) {
    const { worktree, extraRoleIds, activePanes } = info;
    const editable = isSessionFrozen(session, worktree) ? undefined : worktree;
    const showBench = info.idleRoleIds.length > 0 || extraRoleIds.length > 0;
    const hasChildren = info.hasTeam || showBench;
    const manager = snapshot.managers.find(item => item.id === session.managerId)!;
    const expanded = hasChildren && !!expandedTasks[session.id];
    const isThisTask = selectedSessionId === session.id;
    const archivePaused = worktree?.archiveProgress.status === "blocked";
    const starting = isManagerStarting(session);
    const managerMachine = session.managerTerminal?.machineId ?? session.managerMachineId;
    const recovery = worktree?.wakeLeftovers?.length ||
      (!starting && managerMachine && findMachine(snapshot.machines, managerMachine)?.connection === "offline") ||
      activePanes.some(p => p.transferProgress?.pauseReason || findMachine(snapshot.machines, p.machineId)?.connection === "offline");
    const pr = primaryDeliveryPr(worktree);
    const blockedBadge = taskBlockedBadge(session, worktree, activePanes);
    const statusIcon = { blocked: "warning", working: "running", done: "check-circle", idle: "circle-dashed" } as const;
    const host = boundManagerMachine(project, session);
    const taskClass = ["sidebar-task", expanded && "expanded", kind === "blocked" && "row-blocked-tint"].filter(Boolean).join(" ");
    return <div key={session.id} className={taskClass} data-status={kind}
      ref={session.id === scrollToTask ? scrollTarget : undefined}>
      <div className="tree-task-header tree-action-row">
        {hasChildren
          ? <button type="button" className="btn btn-ghost btn-xs tree-caret-btn"
              aria-label={`Toggle ${session.name} team`} aria-expanded={expanded}
              onClick={() => setExpandedTasks(prev => ({ ...prev, [session.id]: !prev[session.id] }))}>
              <Icon name={expanded ? "chevron-down" : "chevron-right"} size={14} />
            </button>
          : <span className="tree-caret-spacer" aria-hidden="true" />}
        <TreeMenuButton type="button" className={isThisTask ? "tree-task-row active" : "tree-task-row"}
          aria-current={isThisTask || undefined} menuLabel={`Task actions: ${session.name}`}
          target={{ kind: "session", session, worktree, activePanes, hasTeam: info.hasTeam }}
          onClick={() => onSelectTarget({
            id: session.id,
            view: "chat",
            managerTerminal: false,
            ...(isThisTask ? {} : { split: null }),
          })}>
          <span className={`task-status progress-${kind}`} title={archivePaused ? "Archive paused" : activityLabels[kind]}>
            <Icon name={statusIcon[kind]} size={14} />
          </span>
          <span className="tree-task-name" title={session.name}>{session.name}</span>
          <span className="task-indicators">
            {starting && <span role="status" title="Starting Manager..." aria-label="Starting Manager...">
              <Icon name="spinner" className="composer-spinner" size={14} />
            </span>}
            {recovery ? <span className="progress-blocked" title="Machine recovery available" aria-label="Machine recovery available">
              <Icon name="laptop" size={14} /></span> : null}
            {blockedBadge && <span className={blockedBadge.tone === "red" ? "task-reason-chip is-error" : "task-reason-chip"}>
              {blockedBadge.label}
            </span>}
            {pr && <span className={`task-pr mono ${pr.state}`} data-ci={pr.ciStatus}
              title={pr.ciStatus ? `${pr.url} · CI ${pr.ciStatus}` : pr.url}
              aria-label={pr.ciStatus ? `${pr.label} · CI ${pr.ciStatus}` : undefined}>{pr.label}</span>}
            {!expanded && !blockedBadge && activePanes.length > 0 && <span className="mini-role-dots"
              title={activePanes.map(pane => `${pane.name}: ${paneSummary(pane)}`).join("\n")}>
              {activePanes.slice(0, 4).map(pane => <span key={pane.id}
                className={`dot ${activityDot(pane.state.kind === "switching" ? "working" : paneActivityKind(pane))}`} />)}
              {activePanes.length > 4 && <span aria-hidden="true">+{activePanes.length - 4}</span>}
            </span>}
          </span>
        </TreeMenuButton>
      </div>
      {expanded && <div className="tree-team-block">
        {info.hasTeam && <div className="tree-action-row"><TreeMenuButton
          type="button"
          className="tree-node"
          menuLabel={`Manager actions: ${session.name}`}
          target={{ kind: "manager", session, manager, worktree: info.worktree }}
          onClick={() => onSelectTarget({
            id: session.id,
            view: "chat",
            managerTerminal: false,
            ...(isThisTask ? {} : { split: null }),
          })}
        >
          <span className="tree-node-left">
            <span className="tree-rail-slot" aria-hidden="true"><span className="role-avatar sm manager">M</span></span>
            <span>Manager</span>
          </span>
          <span className="mono tree-node-host" title={host}>{host}</span>
        </TreeMenuButton></div>}

        {worktree && info.activeRoleIds.map(roleId => <ActiveRoleStrip key={roleId}
          session={session} project={project} worktree={worktree} roleId={roleId}
          role={info.roleMap.get(roleId)} panes={info.rolePanes.get(roleId)!} selected={isThisTask ? splitTarget : null} />)}

        {info.shellPanes.map(pane => {
          const instActive = isThisTask && splitTarget?.kind === "instance" && splitTarget.paneId === pane.id;
          return <div key={pane.id} className="tree-action-row"><TreeMenuButton
            type="button"
            className={instActive ? "tree-inst-row active" : "tree-inst-row"}
            menuLabel={`Pane actions: ${pane.name}`}
            target={{ kind: "shell-pane", session, pane, worktree: info.worktree }}
            onClick={() => onSelectTarget({ id: session.id, split: { kind: "instance", paneId: pane.id } })}
          >
            <span className="tree-inst-left">
              <span className="tree-rail-slot" aria-hidden="true"><span className="dot dot-dim" /></span>
              <span className="mono tree-inst-label">{pane.name}</span>
              <span className="tree-inst-summary">Shell</span>
            </span>
          </TreeMenuButton></div>;
        })}

        {showBench && <OnCallRoles session={session} info={info} editable={editable} extraRoleIds={extraRoleIds}
          expanded={!!expandedBench[session.id]} selected={isThisTask ? splitTarget : null}
          onToggle={() => setExpandedBench(prev => ({ ...prev, [session.id]: !prev[session.id] }))} />}
      </div>}
    </div>;
  }

  const railFooter = <div className="sidebar-foot sidebar-app-foot">
    <button type="button" className="settings-trigger" aria-label="Settings" title="Settings" onClick={onEnterSettings}>
      <Icon name="settings" size={16} />
      <span className="sr-only">Settings</span>
    </button>
    {updater && <DesktopUpdates api={updater} client={client} />}
    <button type="button" className="sidebar-shortcuts" aria-label="Keyboard shortcuts" title="Keyboard shortcuts" aria-haspopup="dialog"
      onClick={onOpenShortcuts}><Icon name="keyboard" size={16} /></button>
  </div>;
  const setupGuide = !checklistDismissed && progress.done < progress.total && <div className="checklist-entry">
    <button type="button" className="checklist-entry-btn" onClick={onOpenOnboarding}>
      <ProgressRing done={progress.done} total={progress.total} />
      <span>Setup guide</span>
      <span className="checklist-count">{progress.done}/{progress.total}</span>
    </button>
    <button type="button" className="btn btn-ghost btn-xs dim-btn" onClick={onDismissChecklist}>Hide</button>
  </div>;

  return <aside className="sidebar" aria-label="App sidebar">
    {dialog}
    {windowBar}
    {pending.length > 0 && <header className="sidebar-head">
      <button type="button" className="pending-pill" onClick={jumpPending}>{pending.length} waiting</button>
    </header>}

    <TreeMenus.Provider value={{ open: contextMenu, setOpen: setContextMenu, actions, pendingSpawns, setPendingSpawns }}>
      <div className="sidebar-workspace-split">
        <SidebarProjectRail projects={projects} blocked={workspace.blocked} current={focusId ?? null} onFocus={switchProject}
          onOpenNewProject={onOpenNewProject} footer={railFooter} />
        <ProjectPanel focus={focus} machine={focus ? machineName(focus.target.project.config.primaryMachineId) : ""} footer={setupGuide}
          selectedProjectId={selectedProjectId} onSelectProject={onSelectProject} summary={focus?.summary ?? workspace}
          filter={statusFilter} onFilter={setStatusFilter} mac={mac} onOpenCommandPalette={onOpenCommandPalette}
          filterInput={filterInput} keyword={keyword} onKeyword={changeKeyword} grouping={grouping}
          onGrouping={value => { setGrouping(value); saveSidebarGrouping(storage, value); }}>
          {filtering && empty && <div className="tree-filter-empty">
            <p role="status">{!query && statusFilter === "wait" ? "No waiting tasks." : "No matching projects or tasks."}</p>
            <button type="button" className="btn btn-xs" onClick={() => {
              changeKeyword("");
              setStatusFilter("all");
              filterInput.current?.focus();
            }}>Clear filter</button>
          </div>}
          {!filtering && snapshot.projects.length === 0 && <p className="tree-empty">Create a project to start chatting with a Manager.</p>}
          {!filtering && !openProjects.length && closedProjects.length > 0 && <p className="tree-empty">
            All projects are closed. Reopen one below or create a new project.
          </p>}
          {focus && focusId ? <>
            {!filtering && !focus.summary.total && <div className="tree-empty">No active tasks</div>}
            <TaskLanes tasks={groups[0].tasks} grouping={grouping} collapsed={filtering ? {} : collapsedLanes[focusId] ?? {}}
              onToggle={filtering ? undefined : lane => setCollapsedLanes(prev => ({
                ...prev, [focusId]: { ...prev[focusId], [lane]: !prev[focusId]?.[lane] },
              }))}
              renderTask={renderTask} />
            {otherMatches > 0 && <button type="button" className="other-matches"
              onClick={() => focusProject(null)}>Matches in other projects ({otherMatches}) · Show in All</button>}
          </> : <>
            {blocked.length > 0 && <section className="overview-blocked">
              <h3 className="task-lane-header progress-blocked">Needs input</h3>
              {blocked.map(({ session, info, project }) => <div className="tree-action-row" key={session.id}>
                <TreeMenuButton type="button" className={selectedSessionId === session.id ? "tree-task-row active" : "tree-task-row"}
                  aria-current={selectedSessionId === session.id || undefined} menuLabel={`Task actions: ${session.name}`}
                  target={{ kind: "session", session, worktree: info.worktree, activePanes: info.activePanes, hasTeam: info.hasTeam }}
                  onClick={() => {
                    revealTask(session.id, project.id, false);
                    onSelectTarget({ id: session.id, view: "chat", split: null, managerTerminal: false });
                  }}>
                  <span className="progress-blocked"><Icon name="warning" size={14} /></span>
                  <span className="tree-task-name" title={session.name}>{session.name}</span>
                  <span className="queue-project" title={project.config.name}>{project.config.name}</span>
                </TreeMenuButton>
              </div>)}
            </section>}
            {cards.length > 0 && <section>
              <h3 className="task-lane-header">Projects</h3>
              {cards.map(item => <ProjectCard key={item.target.project.id} item={item} onFocus={switchProject} />)}
            </section>}
          </>}
          {archived.length > 0 && <details className="archived-sessions" open={filtering || archived.some(s => s.id === selectedSessionId)}>
            <summary><Icon name="archive" size={14} />Archived ({archived.length})</summary>
            {buckets.map(({ key, label, sessions }) => {
              const stateKey = `${focusId ?? "all"}:${key}`;
              const hasSelected = sessions.some(session => session.id === selectedSessionId);
              const defaultCollapsed = key === "older" && archived.length > 15 && buckets.length > 1 && !hasSelected;
              const collapsed = !filtering && (collapsedBuckets[stateKey] ?? defaultCollapsed);
              return <section key={key} className="archive-bucket" aria-label={label}>
                <button type="button" className="archive-bucket-head" aria-expanded={!collapsed} disabled={filtering}
                  onClick={() => setCollapsedBuckets(prev => ({ ...prev, [stateKey]: !collapsed }))}>
                  <Icon name={collapsed ? "chevron-right" : "chevron-down"} size={14} />
                  <span>{label}</span><span className="archive-bucket-count mono">{sessions.length}</span>
                </button>
                {!collapsed && <div className="archive-bucket-rows">
                  {sessions.map(session => archivedTask(session, key))}
                </div>}
              </section>;
            })}
          </details>}

          {snapshot.unrecognizedTerminals.length > 0 && <UnknownTerminals client={client} snapshot={snapshot} />}

          {closedProjects.length > 0 && <details className="closed-projects"
            open={filtering || closedProjects.some(({ tasks }) => tasks.some(session => session.id === selectedSessionId))}>
            <summary><Icon name="folder" size={14} />Closed Projects ({closedProjects.length})</summary>
            {closedProjects.map(({ project, tasks, count }) => {
              const key = `closed:${project.id}`;
              const defaultCollapsed = !filtering && !tasks.some(session => session.id === selectedSessionId);
              const expanded = !(closedRows[key] ?? defaultCollapsed);
              return <div key={project.id}>
                <div className="tree-project-header tree-action-row">
                  <TreeMenuButton type="button" className="closed-project-row" aria-expanded={expanded}
                    target={{ kind: "project", project, git: false, hasTasks: false }}
                    menuLabel={`Project actions: ${project.config.name}`}
                    controls={<button type="button" className="btn btn-ghost btn-xs" disabled={projectBusy}
                      aria-label={`Reopen project: ${project.config.name}`} onClick={() => onProjectAction(project, "reopen")}>Reopen</button>}
                    onClick={() => setClosedRows(prev => ({ ...prev, [key]: expanded }))}>
                    <Icon name={expanded ? "chevron-down" : "chevron-right"} size={14} />
                    <span className="tree-project-name" title={project.config.name}>{project.config.name}</span>
                    <span className="tree-project-kind">{count} archived</span>
                  </TreeMenuButton>
                </div>
                {expanded && <div className="tree-children">
                  {tasks.length ? sortArchivedSessions(tasks, archivedAtBySession).map(session => archivedTask(session))
                    : <div className="tree-empty">No archived tasks</div>}
                </div>}
              </div>;
            })}
          </details>}
        </ProjectPanel>
      </div>
    </TreeMenus.Provider>
  </aside>;
}
