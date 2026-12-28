import { Component, useId, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore, type CSSProperties, type ReactNode, type RefObject } from "react";
import { useStore } from "zustand";
import { requiredText, useFormValidation } from "./form-validation";
import { Icon } from "./icons";
import { HistoryRail, HistorySkeleton, HistoryStatus } from "./history-loading";
import { BrandMark } from "./brand-mark";
import { ContextMenu, type ContextMenuEntry } from "./context-menu";
import { sessionActions } from "./session-actions";
import { useConfirmDialog } from "./confirm-dialog";
import { ArchiveSummaryBar } from "./archive-record";
import { ArchiveProgressView } from "./archive-progress";
import { archiveSteps } from "./archive-steps";
import { parseBoardRev, type BoardSessionDetail, type BoardSummaryRecord } from "./board-sync";
import { TaskClosureStrip } from "./task-closure-strip";
import { ChatExecCard } from "./chat-exec-card";
import type { WorkspaceStorage } from "./control-storage";
import type { ControlClient, Status } from "./control-client";
import { ConnectionShell, ConnectionStatus } from "./connection-status";
import { useControlUpdates } from "./desktop-updates";
import {
  CreateProjectForm,
  initialProjectDraft,
  projectTarget,
  type ProjectDraftState,
} from "./create-project-form";
import type {
  ArchiveRecord,
  ConversationEntry,
  ConversationQuote,
  Manager,
  Project,
  Session,
  Snapshot,
  Team,
  Worktree,
} from "./generated/contract";
import {
  FlowMessage,
  FlowSteps,
  ManagerAnswered,
  ManagerTerminal,
  ReplyProgress,
  conversationFlow,
  unansweredEntries,
  type ReadManagerTerminal,
} from "./conversation-flow";
import { SelectionQuote } from "./composer-quote";
import { canEditMessage, rewindHint } from "./message-edit";
import { createMessageEditor, createPendingRewinds, MessageEditor } from "./message-editor";
import { appendFileMention, clearRewoundQuote, setDraftQuote } from "./conversation-drafts";
import { normalizeQueuedMessages } from "./composer-queue-data";
import { ConversationDropArea, ConversationInput, type ManagerStatus, type UnsentMessage } from "./conversation-input";
import { localConversationSuggestions } from "./conversation-suggestion-data";
import { useEscapeHandler } from "./escape-stack";
import { FindContext, FindSlot, useWorkspaceFind } from "./find-bar";
import { notifyResolvePathFailure, type ExplorerNavigationTarget } from "./explorer-store";
import type { ParsedFileLink } from "./file-link";
import { renderImportLinkNotice } from "./import-links";
import type { DesktopFiles } from "./import-wizard";
import { leaves } from "./layout";
import type { MachineApi } from "./machine-api";
import { machineLabel, useControlMachineId } from "./machine-label";
import { MachineSleepWarning } from "./machine-sleep-warning";
import { useMachineRoutes } from "./machine-routes";
import { SessionCollectorApprovals } from "./collector-approvals";
import { ProjectHome } from "./project-home";
import { useProjectActions } from "./project-actions";
import { loadRecentSessions, rememberSession, resolveProjectSwitchTarget, saveRecentSessions } from "./project-navigation";
import { closedManagerIds, isManagerStarting, resolveSessionTeam } from "./project-sessions";
import { HandoffProgress, ProfileSwitcher } from "./profile-switcher";
import { ManagerRecovery } from "./plain-folder-models";
import { buildCliOrder, buildModelOptions, formatModelOptionText, profileMachine, profileToOption, type ModelVerification } from "./model-spec";
import { focusOfflineMove, OfflineMachineBanner } from "./offline-machine-banner";
import { Onboarding } from "./onboarding";
import { OverlayGuardContext } from "./overlay-guard";
import { appearance } from "./appearance";
import { browserPreference } from "./browser-preference";
import { MarkdownLinks } from "./markdown-link";
import { CommandPalette } from "./command-palette";
import { ShortcutsModal } from "./shortcuts-modal";
import type { DesktopUpdaterApi } from "./desktop-updater-api";
import { hasCommandModifier, isMacPlatform, isViewShortcut, shortcutLabels, workspaceDialogShortcut, type WorkspaceDialog } from "./shortcut-keys";
import { ModalDialog } from "./modal-dialog";
import { useToastStack, type Notify } from "./toast-stack";
import { activityLabel } from "./pane-activity";
import { hasOpenPrCiRunning, isPaneRunning, isReadyToArchive } from "./sidebar-progress";
import {
  clampRightSplitWidth,
  clampSidebarWidth,
  loadRightSplitRatio,
  loadSidebarWidth,
  resolveRightSplitWidth,
  RIGHT_SPLIT_DEFAULT_RATIO,
  rightSplitBounds,
  rightSplitStageWidth,
  savePaneWidth,
  saveRightSplitRatio,
  SIDEBAR_DEFAULT_WIDTH,
  SIDEBAR_WIDTH_KEY,
  sidebarBounds,
  SPLIT_RESIZER_WIDTH,
  SplitResizer,
} from "./pane-resize";
import { ProjectTerminalStore } from "./project-terminal-store";
import { PreparationFailure, type ReadTerminal } from "./preparation-failure";
import type { RepoConfigEdit } from "./repo-config";
import { EditProjectModal, RenameTaskModal } from "./project-task-modals";
import { canRenderSplitTarget, RightSplitPane, type InspectorTab } from "./right-split";
import { RightSidebarBar } from "./right-sidebar-bar";
import { rightSidebarShortcut, type RightSidebarTabId } from "./right-sidebar-tabs";
import type { BrowserShortcut } from "./browser-api";
import { SettingsView, type SettingsJumpTarget, type SettingsTab } from "./settings-view";
import { openPluginJump } from "./plugins";
import { RightSidebarToggle, SidebarToggle, useTrafficLights } from "./sidebar-toggle";
import { SkillsUnavailable } from "./skill-packs";
import { TaskBoardView, type BoardLinkTarget, type BoardRoleTarget } from "./task-board-view";
import { archiving, type Terminals } from "./terminal-view";
import { hasNextTier, isSessionFrozen } from "./tree-context-menu";
import { useRequest } from "./use-request";
import type { WindowChrome } from "./window-chrome";
import {
  boardLinksToOptions,
  phaseLabels,
  sessionRolesAndPanes,
  WorkspaceSidebar,
  type BrowserSplitTarget,
  type ExpandSessionRequest,
  type SessionTarget,
  type SessionView,
  type SplitTarget,
  type RoleSplitTarget,
} from "./workspace-sidebar";

const openModal = 'dialog[open], :is(.modal-backdrop, .ob-overlay, [role="dialog"][aria-modal="true"]):not(dialog):not([hidden])';

function abandonmentPending(session: Session, progress?: Worktree["archiveProgress"]) {
  return session.phase === "abandoning" && (!progress || progress.status === "notStarted");
}

function managerStatus(session: Session, worktree?: Worktree): ManagerStatus {
  const { managerState: state, managerTerminal, conversationState } = session;
  const progress = worktree?.archiveProgress;
  if (progress?.status === "running") return {
    text: session.phase === "abandoning" ? "Abandoning task" : "Archiving task",
    detail: archiveSteps[progress.step], canSend: false,
  };
  if (abandonmentPending(session, progress)) return { text: "Abandoning task", canSend: false };
  if (progress?.status === "blocked" && (archiving(progress) || !managerTerminal
    || conversationState.kind === "stopped" || state.kind === "closed")) return {
    text: "Archive paused", detail: "Resolve the blocker above, then click Retry archive", canSend: false,
  };
  if (state.kind === "known" && state.activity.kind === "blocked") {
    if (conversationState.kind === "stopped" && state.activity.actions.includes("resume")) return { text: "Manager stopped", canSend: false };
    return { text: `Manager ${activityLabel(state.activity)}`, detail: state.activity.message, canSend: !!managerTerminal };
  }
  if (isManagerStarting(session)) return { text: "Starting Manager...", canSend: true, starting: true };
  if (!managerTerminal) return { text: "Manager not started", canSend: false };
  if (conversationState.kind === "stopped" || state.kind === "closed") return { text: "Manager stopped", canSend: false };
  if (state.kind === "switching") return { text: "Manager switching model", canSend: true };
  if (state.kind === "unknown" && state.reason !== "startup") return { text: "Manager status unknown", canSend: true };
  return { canSend: true };
}

function ProjectTeams({ teams, projectId }: { teams: Team[]; projectId: string }) {
  return teams.filter(team => team.projectId === projectId).map(team =>
    <option key={team.id} value={team.id}>{team.config.name}</option>);
}

function NewTaskModal({
  client,
  manager,
  snapshot,
  onCreated,
  onCancel,
}: {
  client: ControlClient;
  manager: Manager;
  snapshot: Snapshot;
  onCreated(session: Session): void;
  onCancel(): void;
}) {
  const { busy, error, run, clearError } = useRequest();
  const [name, setName] = useState("");
  const validation = useFormValidation({ name: requiredText(name, "Enter a task name.") });
  const project = snapshot.projects.find(item => item.id === manager.projectId);
  const hasDefaultTeam = snapshot.teams.some(team => team.id === manager.config.defaultTeamId && team.projectId === manager.projectId);
  return <ModalDialog aria-label={`New task for ${manager.config.name}`} className="sm" initialFocus="#new-task-name" onDismiss={onCancel} dismissOnBackdrop>
    <div className="modal-head">
      <strong>New task · {manager.config.name}</strong>
      <button type="button" className="btn btn-ghost btn-sm" aria-label="Close" onClick={onCancel}><Icon name="close" size={14} /></button>
    </div>
    <form id="new-task-form" className="modal-body" noValidate onSubmit={event => {
      event.preventDefault();
      if (busy) return;
      clearError();
      if (!validation.validate(event.currentTarget)) return;
      const form = event.currentTarget;
      const teamId = String(new FormData(form).get("teamId") ?? "") || null;
      void run(async () => {
        if (!teamId && !hasDefaultTeam) throw Error("Select a team in this project before creating a task.");
        const session = await client.createSession({ managerId: manager.id, name: name.trim(), teamId });
        if (form.isConnected) onCreated(session);
      });
    }}>
      <div className="field">
        <label htmlFor="new-task-name">Task name</label>
        <input id="new-task-name" className="input" name="name" required value={name} {...validation.field("name")}
          onChange={event => setName(event.currentTarget.value)} placeholder="e.g. Fix OAuth reconnect" />
        {validation.error("name") && <span className="field-error" id={validation.errorId("name")}>{validation.error("name")}</span>}
      </div>
      <div className="field">
        <label htmlFor="new-task-team">Team</label>
        <select id="new-task-team" className="input" name="teamId" defaultValue="">
          <option value="" disabled={!hasDefaultTeam}>{hasDefaultTeam ? "Manager default Team" : "Select a project team"}</option>
          <ProjectTeams teams={snapshot.teams} projectId={manager.projectId} />
        </select>
      </div>
      <MachineSleepWarning machines={snapshot.machines} machineId={project?.config.primaryMachineId} />
      {error && <p role="alert">{error}</p>}
    </form>
    <div className="modal-foot">
      <button type="button" className="btn" disabled={busy} onClick={onCancel}>Cancel</button>
      <button type="submit" form="new-task-form" className="btn btn-primary" disabled={busy}>{busy ? "Creating..." : "Create task"}</button>
    </div>
  </ModalDialog>;
}

function loadRoleDefaults(storage?: WorkspaceStorage): Record<string, string> {
  try {
    const raw = storage?.getItem("troupe.roleDefaultModels");
    const parsed: unknown = raw ? JSON.parse(raw) : {};
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) return {};
    const out: Record<string, string> = {};
    for (const [key, value] of Object.entries(parsed)) {
      if (typeof value === "string") out[key] = value;
    }
    return out;
  } catch {
    return {};
  }
}

function saveRoleDefaults(defaults: Record<string, string>, storage?: WorkspaceStorage) {
  try {
    storage?.setItem("troupe.roleDefaultModels", JSON.stringify(defaults));
  } catch {
  }
}

function NewProjectModal({
  client,
  snapshot,
  roleDefaultModels,
  desktopFiles,
  onCreated,
  onClose,
  onNotify,
  onGoToModels,
}: {
  client: ControlClient;
  snapshot: Snapshot;
  roleDefaultModels: Record<string, string>;
  desktopFiles?: DesktopFiles;
  onCreated(sessionId: string): void;
  onClose(): void;
  onNotify: Notify;
  onGoToModels(): void;
}) {
  const formId = useId();
  const [draft, setDraft] = useState<ProjectDraftState>(() => initialProjectDraft(snapshot));
  const [busy, setBusy] = useState(false);

  const controlMachineId = useControlMachineId(client);
  const { manager, machineId, plain } = projectTarget(snapshot, draft, controlMachineId);
  const option = manager && profileToOption(manager, snapshot.machines, controlMachineId, machineId);
  const name = draft.name.trim();
  const summary = !draft.dirPath.trim() ? "Choose a folder to continue"
    : !name ? "Enter a project name" : [name, option?.model, option?.flagsText].filter(Boolean).join(" · ");

  return <ModalDialog className="new-project-dialog" aria-label="Create Project & Team" onDismiss={onClose} dismissOnBackdrop>
    <div className="modal-head">
      <strong>Create Project &amp; Team</strong>
      <button type="button" className="btn btn-ghost btn-sm" aria-label="Close" onClick={onClose}><Icon name="close" size={14} /></button>
    </div>
    <div className="modal-body">
      <CreateProjectForm
        formId={formId}
        busy={busy}
        setBusy={setBusy}
        onCreated={onCreated}
        client={client}
        snapshot={snapshot}
        draft={draft}
        onChange={setDraft}
        roleDefaultModels={roleDefaultModels}
        desktopFiles={desktopFiles}
        onNotify={onNotify}
        onGoToModels={onGoToModels}
      />
    </div>
    <div className="modal-foot">
      <span className="project-summary" title={summary}>{summary}</span>
      <button type="button" className="btn" disabled={busy} onClick={onClose}>Cancel</button>
      <button type="submit" form={formId} className="btn btn-primary" disabled={busy || (plain && !manager)}>
        {busy ? "Creating..." : "Create & Start Chat"}
      </button>
    </div>
  </ModalDialog>;
}

function useObservedReplyStarts(sessions: Session[]) {
  const [starts, setStarts] = useState<Record<string, string>>({});
  useLayoutEffect(() => {
    setStarts(previous => {
      const next: Record<string, string> = {};
      for (const session of sessions) {
        if (session.conversationState.kind === "replying" && !session.replyStartedAt)
          next[session.id] = previous[session.id] ?? new Date().toISOString();
      }
      const ids = Object.keys(next);
      return ids.length === Object.keys(previous).length && ids.every(id => next[id] === previous[id]) ? previous : next;
    });
  }, [sessions]);
  return starts;
}

function hasSidebarRole(info: ReturnType<typeof sessionRolesAndPanes>, roleId: string) {
  return info.configuredRoleIds.includes(roleId) || info.extraRoleIds.includes(roleId);
}

function resolveRoleQuickTarget(session: Session, info: ReturnType<typeof sessionRolesAndPanes>, lastRoleSplit?: RoleSplitTarget): RoleSplitTarget | null {
  if (session.phase === "archived") return null;
  if (lastRoleSplit) {
    if (lastRoleSplit.kind === "instance" && info.activePanes.some(p => p.id === lastRoleSplit.paneId)) {
      return lastRoleSplit;
    }
    if (lastRoleSplit.kind === "role-grid" && (info.rolePanes.get(lastRoleSplit.roleId)?.length ?? 0) > 0) {
      return lastRoleSplit;
    }
    if (lastRoleSplit.kind === "idle-role" && hasSidebarRole(info, lastRoleSplit.roleId)) {
      const panes = info.rolePanes.get(lastRoleSplit.roleId) ?? [];
      if (panes.length === 1) return { kind: "instance", paneId: panes[0].id };
      if (panes.length > 1) return { kind: "role-grid", roleId: lastRoleSplit.roleId };
      return lastRoleSplit;
    }
  }
  if (info.activePanes.length > 0) return { kind: "instance", paneId: info.activePanes[0].id };
  if (info.idleRoleIds.length > 0) return { kind: "idle-role", roleId: info.idleRoleIds[0] };
  return null;
}

function resolveBrowserQuickTarget(session: Session, lastBrowserSplit?: BrowserSplitTarget, boardDetail?: BoardSessionDetail,
  project?: Project, worktree?: Worktree, archive?: ArchiveRecord): BrowserSplitTarget {
  if (lastBrowserSplit && (lastBrowserSplit.tabId || lastBrowserSplit.url || lastBrowserSplit.itemId)) return lastBrowserSplit;
  const linkedItem = boardDetail?.items.find(item => item.links.length > 0);
  if (linkedItem) {
    const [first] = boardLinksToOptions(linkedItem.links);
    return {
      kind: "browser",
      url: first.url,
      title: linkedItem.title,
      itemId: linkedItem.itemId,
      linkLabel: first.label,
      provider: first.provider,
      externalId: first.externalId,
      linkKind: first.kind,
    };
  }
  const firstPr = (archive?.deliveryPrs ?? archive?.prs ?? worktree?.deliveryBranches)?.[0];
  if (firstPr) {
    return {
      kind: "browser",
      url: firstPr.prUrl,
      title: firstPr.branch ?? firstPr.prUrl,
      linkKind: "pr",
    };
  }
  const projectUrl = project?.config.trackerUrl || project?.config.hostingUrl;
  if (projectUrl) {
    return { kind: "browser", url: projectUrl, title: project?.config.name ?? session.name };
  }
  return lastBrowserSplit ?? { kind: "browser", url: "", title: session.name };
}

function tabForSplit(target: SplitTarget): RightSidebarTabId {
  switch (target.kind) {
    case "instance":
    case "idle-role":
    case "role-grid": return "roles";
    default: return target.kind;
  }
}

function TaskMenuButton({ items }: { items: ContextMenuEntry[] }) {
  const [menu, setMenu] = useState<{ trigger: HTMLButtonElement; x: number; y: number } | null>(null);
  const close = useCallback(() => setMenu(null), []);
  return <>
    <button type="button" className="task-menu-trigger" aria-label="Task actions" title="Task actions"
      aria-haspopup="menu" aria-expanded={!!menu} onClick={event => {
        if (menu) return close();
        const trigger = event.currentTarget;
        const { left, bottom } = trigger.getBoundingClientRect();
        setMenu({ trigger, x: left, y: bottom });
      }}><Icon name="more" /></button>
    {menu && <ContextMenu {...menu} toggleTrigger label="Task actions" items={items} onClose={close} />}
  </>;
}

type ReadingAnchor = { element: Element; top: number };
type ChatHistoryProps = {
  entries: ConversationEntry[];
  scroll: RefObject<HTMLElement | null>;
  beforePrepend: RefObject<ReadingAnchor[] | null>;
  children: ReactNode;
};

class ChatHistory extends Component<ChatHistoryProps> {
  override getSnapshotBeforeUpdate(previous: ChatHistoryProps) {
    const first = previous.entries[0]?.id;
    const { entries, scroll } = this.props;
    const view = scroll.current;
    if (!view || !first || first === entries[0]?.id || !entries.some(entry => entry.id === first)) return null;
    const bounds = view.getBoundingClientRect();
    const rows = view.firstElementChild!.children;
    let low = 0, high = rows.length;
    while (low < high) {
      const middle = (low + high) >>> 1;
      if (rows[middle].getBoundingClientRect().bottom <= bounds.top) low = middle + 1;
      else high = middle;
    }
    const anchors: ReadingAnchor[] = [];
    for (let i = low; i < rows.length; ++i) {
      const element = rows[i];
      const rect = element.getBoundingClientRect();
      if (rect.top >= bounds.bottom) break;
      if (rect.height && !element.matches(".history-skeleton, .reply-progress")) {
        anchors.push({ element, top: rect.top - bounds.top });
      }
    }
    return anchors;
  }

  override componentDidUpdate(_previous: ChatHistoryProps, _state: unknown, anchors: ReadingAnchor[] | null) {
    this.props.beforePrepend.current = anchors;
  }

  override render() {
    return <div className="chat-inner">{this.props.children}</div>;
  }
}

function SessionDetail({
  connected,
  sidebarToggle,
  client,
  snapshot,
  session,
  observedReplyStart,
  manager,
  project,
  worktree,
  archive,
  readTerminal,
  readManagerTerminal,
  storage,
  unsent,
  pendingRewinds,
  terminals,
  projectTerminals,
  managerTerminals,
  navigation,
  onNavigated,
  activeView,
  hasBoard,
  onSelectView,
  onRenameTask,
  onOpenArchive,
  splitTarget,
  mac,
  stage,
  onToggleRight,
  onSelectTab,
  onBrowserTab,
  inspectorTab,
  onInspectorTab,
  onSelectSplit,
  onOpenRole,
  onOpenLink,
  onEditProject,
  onOpenModels,
  onEditRole,
  roleDefaultModels,
  onRoleDefaultModelChange,
  onNotify,
  boardSummary,
  boardDetail,
  snapshotVersion,
  overlayCount,
  isDraggingSplit,
  rightSplitWidth,
  rightSplitDefaultWidth,
  rightSplitMin,
  rightSplitMax,
  onRightSplitWidthChange,
  onRightSplitWidthReset,
  onRightDraggingChange,
}: {
  connected: boolean;
  sidebarToggle: ReactNode;
  client: ControlClient;
  snapshot: Snapshot;
  session: Session;
  observedReplyStart?: string;
  manager?: Manager;
  project?: Project;
  worktree?: Worktree;
  archive?: ArchiveRecord;
  readTerminal: ReadTerminal;
  readManagerTerminal: ReadManagerTerminal;
  storage?: WorkspaceStorage;
  unsent?: UnsentMessage;
  pendingRewinds: ReturnType<typeof createPendingRewinds>;
  terminals?: Terminals;
  projectTerminals: ProjectTerminalStore;
  managerTerminals?: Terminals;
  navigation: SessionTarget | null;
  onNavigated(): void;
  activeView: SessionView;
  hasBoard: boolean;
  onSelectView(view: SessionView, focus?: "composer"): void;
  onRenameTask(): void;
  onOpenArchive(): void;
  splitTarget: SplitTarget | null;
  mac: boolean;
  stage: RefObject<HTMLElement | null>;
  onToggleRight(): void;
  onSelectTab(tab: RightSidebarTabId): void;
  onBrowserTab(tabId: string, url: string): void;
  inspectorTab: InspectorTab;
  onInspectorTab(tab: InspectorTab): void;
  onSelectSplit(next: SplitTarget | null): void;
  onOpenRole(target: BoardRoleTarget): void;
  onOpenLink(target: BoardLinkTarget): void;
  onEditProject(): void;
  onOpenModels(): void;
  onEditRole(roleId: string): void;
  roleDefaultModels: Record<string, string>;
  onRoleDefaultModelChange(roleId: string, profileId: string): void;
  onNotify: Notify;
  boardSummary?: BoardSummaryRecord;
  boardDetail?: BoardSessionDetail;
  snapshotVersion: number;
  overlayCount: number;
  isDraggingSplit: boolean;
  rightSplitWidth: number;
  rightSplitDefaultWidth: number;
  rightSplitMin: number;
  rightSplitMax: number;
  onRightSplitWidthChange(next: number): void;
  onRightSplitWidthReset(): void;
  onRightDraggingChange(dragging: boolean): void;
}) {
  const { confirm, dialog } = useConfirmDialog();
  const actions = sessionActions(client, confirm, session);
  const controlMachineId = useControlMachineId(client);
  const { busy, error, run } = useRequest();
  const [switchingModel, setSwitchingModel] = useState(false);
  const [switchError, setSwitchError] = useState("");
  const [draftTeamBusy, setDraftTeamBusy] = useState(false);
  const [draftTeamError, setDraftTeamError] = useState("");
  const [terminalOpened, setTerminalOpened] = useState(false);
  const [sessionGuard] = useState(() => {
    const guard = {
      fileLinkSeq: 0,
      active: false,
      sessionId: session.id,
      subscribe: () => {
        guard.active = true;
        return () => {
          guard.active = false;
          guard.fileLinkSeq++;
        };
      },
      snapshot: () => 0,
    };
    return guard;
  });
  useSyncExternalStore(sessionGuard.subscribe, sessionGuard.snapshot, sessionGuard.snapshot);
  const needsBoardItems = activeView === "board" || (splitTarget?.kind === "browser" && !!splitTarget.itemId);

  useEffect(() => {
    if (needsBoardItems) return client.watchBoard(session.id);
    void client.ensureBoardSummary(session.id);
  }, [client, session.id, needsBoardItems, snapshotVersion]);

  useEffect(() => {
    if (!navigation || navigation.id !== session.id) return;
    if (navigation.managerTerminal !== undefined) setTerminalOpened(navigation.managerTerminal);
    if (navigation.managerTerminal === false || navigation.focus === "composer") {
      stage.current?.querySelector<HTMLElement>("[data-manager-input]:not(:disabled)")?.focus();
    }
    if (navigation.focus === "terminal" && navigation.split?.kind === "instance") {
      const terminal = terminals?.pool.terminal(navigation.split.paneId);
      if (terminals && terminal) terminals.focus(terminal);
    } else if (navigation.focus === "offline-move" && navigation.split?.kind === "instance") {
      focusOfflineMove(navigation.split.paneId);
    } else if (navigation.focus && navigation.focus !== "composer") {
      stage.current?.querySelector<HTMLElement>(`[data-menu-focus="${navigation.focus}"]`)?.focus();
    }
    onNavigated();
  }, [navigation, session.id, activeView, terminals, onNavigated, stage]);

  const worktreeId = worktree?.id;
  useEffect(() => {
    if (!worktreeId) return;
    const seen = () => {
      if (!document.hidden && document.hasFocus())
        void client.call("client.seen", { target: { kind: "worktree", worktreeId }, at: new Date().toISOString() }).catch(() => {});
    };
    seen();
    window.addEventListener("focus", seen);
    return () => window.removeEventListener("focus", seen);
  }, [client, worktreeId, session.phase]);

  const draft = session.phase === "draft" && !session.worktreeId;
  const archived = session.phase === "archived";
  const readEntries = () => client.store.getState().conversations[session.id];
  const entries = useSyncExternalStore(client.store.subscribe, readEntries, readEntries);
  const readProgress = () => client.store.getState().historyProgress[session.id];
  const history = useSyncExternalStore(client.store.subscribe, readProgress, readProgress);
  const loadingHistory = history?.status === "loading" || history?.status === "idle";
  const progress = archived ? undefined : worktree?.archiveProgress;
  const conversationFrozen = archived || (!!progress && archiving(progress)) || abandonmentPending(session, progress);
  const frozen = isSessionFrozen(session, worktree);
  const active = !!worktree && !frozen;
  const resolvedDraftTeam = resolveSessionTeam(snapshot, session);
  const scroll = useRef<HTMLElement>(null);
  const atEnd = useRef(true);
  const beforePrepend = useRef<ReadingAnchor[] | null>(null);
  const lastScroll = useRef({ top: 0, height: 0, viewport: 0, contentHeight: 0 });
  const scrollInputUntil = useRef(0);
  const [leftAt, setLeftAt] = useState<{ message?: string } | null>(null);
  const replying = session.conversationState.kind === "replying";
  const fallbackReason = session.conversationState.kind === "terminalFallback" ? session.conversationState.reason : undefined;
  useEffect(() => {
    if (!session.managerTerminal) setTerminalOpened(false);
  }, [session.managerTerminal]);
  const terminal = session.managerTerminal && (terminalOpened || fallbackReason !== undefined) ? session.managerTerminal : undefined;
  const chatVisible = connected && activeView === "chat" && !terminal;
  const { items, steps, compacting, answered } = useMemo(
    () => conversationFlow(entries ?? [], replying, session.replyStartedAt),
    [entries, replying, session.replyStartedAt],
  );
  const arrived = entries ?? [];
  const lastMessage = items.filter(item => "entry" in item).at(-1)?.key;
  const unanswered = unansweredEntries(arrived);
  const authBlock = !isSessionFrozen(session, worktree) && session.managerState.kind === "known"
    && session.managerState.activity.kind === "blocked" && session.managerState.activity.reason === "auth"
    ? session.managerState.activity : undefined;
  const recovery = !conversationFrozen
    && session.managerState.kind === "known" && session.managerState.activity.kind === "blocked"
    ? session.managerState.activity.actions.find(action => action === "resume" || action === "relaunch") : undefined;

  const plainRecovery = project?.directoryKind === "plain" && manager && !frozen
    && session.managerState.kind === "known" && session.managerState.activity.kind === "blocked"
    && session.managerState.activity.reason === "error"
    && session.managerState.activity.message.includes("Cross-Machine execution requires a Git repository");
  const status = managerStatus(session, worktree);
  const [editor] = useState(createMessageEditor);
  const draftId = useStore(editor, state => state.draft?.entryId);
  const editingId = draftId && !archived && arrived.some(entry => entry.id === draftId) ? draftId : undefined;
  const rewinding = useStore(pendingRewinds, state => !!state[session.id]);
  const editable = canEditMessage(session, snapshot, project?.config.primaryMachineId, controlMachineId, {
    connected: chatVisible, frozen, switchingModel, busy: rewinding || !!unsent?.sending,
  });
  function finishEdit(entryId: string) {
    clearRewoundQuote(session.id, arrived, entryId);
    if (!scroll.current) return;
    jumpToLatest();
    window.requestAnimationFrame(() => {
      if (!scroll.current || editor.getState().draft || document.activeElement !== document.body) return;
      stage.current?.querySelector<HTMLTextAreaElement>("[data-manager-input]")?.focus({ preventScroll: true });
    });
  }
  const replyToEntry = useCallback((quote: ConversationQuote) => {
    setDraftQuote(session.id, quote);
    stage.current?.querySelector<HTMLTextAreaElement>("[data-manager-input]")?.focus();
  }, [session.id, stage]);
  const canWrite = connected && !conversationFrozen && status.canSend && !rewinding;
  const canEditDraft = canWrite && !unsent?.sending;
  const onQuote = chatVisible && canEditDraft ? replyToEntry : undefined;
  const onMention = canEditDraft
    ? (path: string) => {
      appendFileMention(session.id, path);
      onSelectView("chat", "composer");
    } : undefined;
  const queuedMessages = useMemo(() => normalizeQueuedMessages(session.queuedMessages), [session.queuedMessages]);
  const send = canWrite
    ? (text: string) => void run(() => client.call("conversation.send", { sessionId: session.id, text })) : undefined;

  const onSendQuickPrompt = canWrite
    ? async (text: string) => { await client.call("conversation.send", { sessionId: session.id, text }); }
    : undefined;

  async function handleOpenFileLink(link: ParsedFileLink) {
    if (!sessionGuard.active || sessionGuard.sessionId !== session.id) return;
    const targetSessionId = session.id;
    const seq = ++sessionGuard.fileLinkSeq;
    try {
      const resolved = await client.call("explorer.resolvePath", {
        sessionId: targetSessionId,
        target: link.target,
      });
      if (!sessionGuard.active || sessionGuard.sessionId !== targetSessionId || seq !== sessionGuard.fileLinkSeq) return;
      if (resolved.status === "file" || resolved.status === "directory" || resolved.status === "archiveFile") {
        let target: ExplorerNavigationTarget;
        if (resolved.status === "file") {
          target = {
            kind: "file",
            rootId: resolved.rootId,
            path: resolved.path,
            startLine: link.startLine,
            endLine: link.endLine,
          };
        } else if (resolved.status === "directory") {
          target = { kind: "directory", rootId: resolved.rootId, path: resolved.path };
        } else {
          target = {
            kind: "archiveFile",
            fileId: resolved.fileId,
            path: resolved.path,
            sizeBytes: resolved.sizeBytes,
            startLine: link.startLine,
            endLine: link.endLine,
          };
        }
        onSelectSplit({ kind: "explorer", request: { seq, target } });
        return;
      }
      notifyResolvePathFailure(
        resolved,
        snapshot.machines,
        controlMachineId,
        onNotify,
        () => { void handleOpenFileLink(link); },
      );
    } catch (err) {
      if (!sessionGuard.active || sessionGuard.sessionId !== targetSessionId || seq !== sessionGuard.fileLinkSeq) return;
      onNotify(err instanceof Error ? err.message : "Could not open path.", "error", undefined, {
        copyPath: link.target,
      });
    }
  }

  function syncScroll(view: HTMLElement, top?: number) {
    if (top !== undefined) view.scrollTop = top;
    lastScroll.current = { top: view.scrollTop, height: view.scrollHeight, viewport: view.clientHeight,
      contentHeight: view.firstElementChild?.getBoundingClientRect().height ?? 0 };
  }

  function markScrollInput(event: { target: EventTarget }) {
    if (!chatVisible || (event.target instanceof window.Element && event.target.closest(".step-list"))) return;
    scrollInputUntil.current = performance.now() + 350;
  }

  function userScrollPending(view: HTMLElement) {
    return performance.now() < scrollInputUntil.current && view.scrollTop !== lastScroll.current.top;
  }

  function findingConversation(view: HTMLElement) {
    return view.previousElementSibling?.querySelector("[data-find-bar]");
  }

  useLayoutEffect(() => {
    const view = scroll.current;
    const anchors = beforePrepend.current;
    beforePrepend.current = null;
    if (!view || !chatVisible) {
      scrollInputUntil.current = 0;
      setLeftAt(null);
      return;
    }
    if (editingId || findingConversation(view)) return;
    const pending = userScrollPending(view);
    if (anchors && (!atEnd.current || pending)) {
      const content = view.firstElementChild as HTMLElement;
      const remaining = anchors.filter(anchor => content.contains(anchor.element));
      const anchor = remaining.find(anchor => anchor.element.hasAttribute("data-entry-id")) ?? remaining[0];
      const padding = parseFloat(content.style.paddingTop) || 0;
      const delta = anchor
        ? anchor.element.getBoundingClientRect().top - view.getBoundingClientRect().top - anchor.top - padding
        : content.getBoundingClientRect().height - padding - lastScroll.current.contentHeight;
      content.style.paddingTop = (Math.ceil(delta) - delta) + "px";
      syncScroll(view, view.scrollTop + (anchor ? Math.ceil(delta) : view.scrollHeight - lastScroll.current.height));
    } else if (!pending) {
      syncScroll(view, atEnd.current ? view.scrollHeight : lastScroll.current.top);
    }
    if (!atEnd.current) setLeftAt(previous => previous ?? { message: lastMessage });
  }, [entries, replying, chatVisible, recovery, lastMessage, editingId]);

  useLayoutEffect(() => {
    const view = scroll.current;
    const content = view?.firstElementChild;
    if (!view || !content || !chatVisible || !window.ResizeObserver) return;
    let topEdge = Math.round(view.getBoundingClientRect().top);
    const observer = new window.ResizeObserver(() => {
      const nextEdge = Math.round(view.getBoundingClientRect().top);
      const shift = nextEdge - topEdge;
      topEdge = nextEdge;
      if (editingId || userScrollPending(view) || findingConversation(view)) return;
      const targetTop = Math.max(0, view.scrollTop + shift);
      if (!atEnd.current && view.scrollHeight - view.clientHeight - targetTop <= 64) {
        atEnd.current = true;
        setLeftAt(null);
      }
      syncScroll(view, atEnd.current ? view.scrollHeight : shift ? targetTop : undefined);
    });
    observer.observe(view);
    observer.observe(content);
    return () => observer.disconnect();
  }, [chatVisible, editingId]);

  function jumpToLatest() {
    scrollInputUntil.current = 0;
    atEnd.current = true;
    setLeftAt(null);
    if (scroll.current) syncScroll(scroll.current, scroll.current.scrollHeight);
  }

  function onConversationScroll(view: HTMLElement) {
    if (!chatVisible) return;
    const resized = view.scrollHeight !== lastScroll.current.height || view.clientHeight !== lastScroll.current.viewport;
    const nearEnd = view.scrollHeight - view.clientHeight - view.scrollTop <= 64;
    const followResize = !findingConversation(view) && !editingId && !nearEnd && atEnd.current && resized && performance.now() >= scrollInputUntil.current;
    atEnd.current = nearEnd || followResize;
    syncScroll(view, followResize ? view.scrollHeight : undefined);
    if (atEnd.current) setLeftAt(null);
    else setLeftAt(previous => previous ?? { message: lastMessage });
  }

  const info = sessionRolesAndPanes(snapshot, session);
  const workingCount = info.activePanes.filter(isPaneRunning).length;
  const readyToArchive = !!worktree && isReadyToArchive(session, worktree, info.activePanes);
  const activeManagerProfileId = session.currentProfileId ?? manager?.config.cliOrder[0] ?? "";
  const localSuggestions = useMemo(() => localConversationSuggestions(snapshot, session, activeManagerProfileId, controlMachineId),
    [snapshot, session, activeManagerProfileId, controlMachineId]);
  const modelOptions = buildModelOptions(snapshot, controlMachineId, project?.config.primaryMachineId, project?.directoryKind);

  async function handleChangeDraftTeam(teamId: string) {
    if (draftTeamBusy) return;
    setDraftTeamBusy(true);
    setDraftTeamError("");
    try {
      await client.call("session.update", { id: session.id, config: { teamId } });
    } catch (err) {
      const refreshed = await client.refreshSession(session.id).catch(() => null);
      const latestStore = client.store.getState().snapshot;
      const latestSession = refreshed?.session ?? latestStore.sessions.find(item => item.id === session.id);
      const latestWorktree = refreshed?.worktree
        ?? (latestSession?.worktreeId ? latestStore.worktrees.find(item => item.id === latestSession.worktreeId) : undefined);
      if (latestSession && (latestSession.phase !== "draft" || latestSession.worktreeId)) {
        const message = latestSession.phase === "archived" && !latestSession.worktreeId
          ? "Draft was archived. Team can no longer be changed."
          : (() => {
              const frozenName = latestWorktree?.frozenTeam.team.config.name
                ?? resolveSessionTeam(latestStore, latestSession).team?.config.name;
              return frozenName
                ? `Work already started. Team is locked to ${frozenName}.`
                : "Work already started. Team is locked.";
            })();
        setDraftTeamError(message);
        onNotify(message, "error");
      } else {
        setDraftTeamError(err instanceof Error ? err.message : String(err));
      }
    } finally {
      setDraftTeamBusy(false);
    }
  }

  async function handleSwitchManagerModel(targetProfileId: string, updateDefault = false, signal?: AbortSignal) {
    if (!manager || switchingModel || status.starting) return;
    setSwitchingModel(true);
    setSwitchError("");
    try {
      const chosen = modelOptions.find(o => o.id === targetProfileId);
      if (!chosen || chosen.lockReason) throw Error(chosen?.lockReason ?? "This CLI Profile is no longer available.");
      if (updateDefault) {
        const allowed = new Set(modelOptions.filter(option => !option.lockReason).map(option => option.id));
        const cliOrder = buildCliOrder(targetProfileId, manager.config.cliOrder, allowed);
        await client.call("manager.update", { id: manager.id, config: { ...manager.config, cliOrder } });
        if (signal?.aborted) return;
      }
      await client.call("cliProfile.switch", { target: { kind: "manager", sessionId: session.id }, profileId: targetProfileId });
      if (sessionGuard.active) onNotify(`Manager switched to ${formatModelOptionText(chosen)}`, "success");
    } catch (err) {
      if (sessionGuard.active) setSwitchError(err instanceof Error ? err.message : String(err));
    } finally {
      if (sessionGuard.active) setSwitchingModel(false);
    }
  }

  const rightSplitVisible = canRenderSplitTarget(snapshot, session, splitTarget);
  const archiveSplitOpen = rightSplitVisible && splitTarget?.kind === "archive";
  const toggleArchive = () => onSelectSplit(archiveSplitOpen ? null : { kind: "archive" });
  const activeTab = rightSplitVisible && splitTarget ? tabForSplit(splitTarget) : null;
  const closing = progress?.status === "running" || progress?.status === "blocked" || session.phase === "abandoning";
  const showingTerminal = activeView === "chat" && !!terminal;
  const showClosureStrip = connected && !showingTerminal && !archived && !closing && (draft || hasBoard || !!worktree);
  const openChat = () => onSelectView("chat", "composer");
  const closureSummary = boardDetail && boardSummary && parseBoardRev(boardSummary.rev) > parseBoardRev(boardDetail.rev)
    ? boardSummary.summary : boardDetail?.summary ?? boardSummary?.summary;
  const viewShortcut = shortcutLabels(mac).command + "\\";
  const taskItems: ContextMenuEntry[] = [];
  function addDangerAction(id: string, label: string, onSelect: () => void) {
    if (taskItems.length) taskItems.push({ id: "task-danger", separator: true });
    taskItems.push({ id, label, onSelect, danger: true, disabled: busy });
  }
  if (!frozen) taskItems.push({ id: "rename", label: "Rename task...", onSelect: onRenameTask });
  if (session.managerTerminal) {
    taskItems.push({
      id: "manager-terminal", label: showingTerminal ? "Return to conversation" : "Open Manager terminal",
      disabled: showingTerminal && fallbackReason !== undefined,
      onSelect: () => {
        setTerminalOpened(!showingTerminal);
        onSelectView("chat", showingTerminal ? "composer" : undefined);
      },
    });
  }
  if (draft) {
    taskItems.push({ id: "archive-draft", label: "Archive draft", disabled: busy, onSelect: actions.archiveDraft });
    addDangerAction("delete-draft", "Delete draft...", actions.deleteDraft);
  }
  if (archived) {
    if (archive) taskItems.push({ id: "view-archive", label: "View archive", onSelect: onOpenArchive });
    addDangerAction("delete-archived", "Delete archived task...", actions.deleteArchived);
  }
  if (active && !(worktree.activity.kind === "blocked" && worktree.activity.actions.includes("retryPrepare") && worktree.activity.actions.includes("abandon"))) {
    addDangerAction("abandon", "Abandon task...", () => actions.abandonTask(worktree.id));
  }

  const managerMachineId = session.managerTerminal?.machineId ?? session.managerMachineId
    ?? modelOptions.find(option => option.id === activeManagerProfileId)?.machineId ?? project?.config.primaryMachineId;
  if (!connected && splitTarget?.kind !== "browser") return null;
  const header = <header className="topbar session-topbar">
    {chatVisible && history && <HistoryRail progress={history} />}
    <div className="topbar-left">
      {sidebarToggle}
      <div className="topbar-crumb">
        {project?.closed ? <strong className="topbar-project closed-project-crumb" title={`${project.config.name} · Closed project`}>
          <span className="closed-project-name">{project.config.name}</span>
          <span className="closed-project-label">Closed</span>
        </strong> : project ? <strong className="topbar-project" title={project.config.name}>
          {project.config.name}
        </strong> : <strong className="topbar-project">{manager?.config.name ?? "Troupe"}</strong>}
        <span className="topbar-sep" aria-hidden="true">/</span>
        <span className="topbar-task" title={session.name}>{session.name}</span>
      </div>
    </div>
    <div className="topbar-right">
      {hasBoard && <div className="session-view-switch" role="group" aria-label="Session view">
        {(["chat", "board"] as const).map(view => <button key={view} type="button" value={view}
          title={"Switch to " + (view === "chat" ? "Chat" : "Board") + " (" + viewShortcut + ")"}
          aria-pressed={activeView === view}
          onClick={() => {
            setTerminalOpened(false);
            if (view === "chat" && !archived) onSelectView("chat", "composer");
            else onSelectView(view);
          }}
          onKeyDown={event => {
            if (event.key !== "ArrowLeft" && event.key !== "ArrowRight") return;
            event.preventDefault();
            const otherView = view === "board" ? "chat" : "board";
            const next = event.currentTarget.parentElement?.querySelector<HTMLButtonElement>(`button[value="${otherView}"]`);
            setTerminalOpened(false);
            onSelectView(otherView);
            next?.focus();
          }}>{view === "board" ? "Board" : "Chat"}</button>)}
      </div>}
      {managerMachineId && <ProfileSwitcher project={project} client={client} owner="Manager" target={{ kind: "manager", sessionId: session.id }}
        machineId={managerMachineId} fallbackMachineId={project?.config.primaryMachineId} machines={snapshot.machines}
        profiles={snapshot.cliProfiles} current={activeManagerProfileId} manual={!!session.manualProfileId} disabled={frozen || status.starting || switchingModel} />}
      {!showClosureStrip && (archived ? <span className="badge">{phaseLabels.archived}</span>
        : progress?.status === "blocked" ? <span className="badge badge-amber">Archive paused</span>
        : progress?.status === "running" ? <span className="badge badge-blue">{session.phase === "abandoning" ? "Abandoning" : "Archiving"}</span>
        : readyToArchive ? <span className="badge badge-green">Delivered</span>
        : workingCount === 0 && hasOpenPrCiRunning(worktree) ? <span className="badge badge-blue">CI running</span>
        : info.activePanes.length > 0 ? <span className="badge badge-blue">{workingCount}/{info.activePanes.length} running</span>
        : <span className="badge">{info.hasTeam ? phaseLabels[session.phase] : "Manager only"}</span>)}

      {!showClosureStrip && active && readyToArchive && <button type="button" className="btn btn-primary btn-xs" disabled={busy}
        onClick={() => actions.archiveTask(worktree.id, onNotify)}>Archive</button>}
      {taskItems.length > 0 && <TaskMenuButton items={taskItems} />}
      {!activeTab && <RightSidebarToggle open={false} mac={mac} onToggle={onToggleRight} />}
    </div>
  </header>;
  const mainColumn = <div className="session-main-column">
    {dialog}
    {session.transferProgress && <HandoffProgress progress={session.transferProgress} machines={snapshot.machines} controlId={controlMachineId} />}
    {session.phase !== "archived" && <OfflineMachineBanner client={client} snapshot={snapshot} session={session} project={project} worktree={worktree}
      panes={info.activePanes} roles={info.roleMap} editable={active} onNotify={onNotify} onEditProject={onEditProject} onOpenModels={onOpenModels}
      onOpenTerminal={pane => { onSelectSplit({ kind: "instance", paneId: pane.id }); onInspectorTab("terminal"); }} />}
    {worktree?.activity.kind === "blocked" && active && <PreparationFailure key={worktree.id}
      worktree={worktree} activity={worktree.activity} readTerminal={readTerminal}
      retry={() => void run(() => client.call("worktree.retryPrepare", { id: worktree.id }))}
      abandon={() => actions.abandonTask(worktree.id)} />}
    {showClosureStrip && <TaskClosureStrip disabled={busy} session={session} info={info} summary={closureSummary}
      onOpenBoard={hasBoard ? () => onSelectView("board") : undefined}
      onBackToChat={activeView === "board" ? openChat : undefined}
      viewShortcut={viewShortcut} onOpenLink={onOpenLink} onOpenRole={onOpenRole}
      onArchive={active && readyToArchive ? () => actions.archiveTask(worktree.id, onNotify) : undefined}
      onArchiveDraft={actions.archiveDraft}
      onReply={status.canSend && !frozen ? openChat : undefined}>
      {draft && manager && <label className="draft-controls" data-view={activeView}>
        <span className="draft-team-label">Draft Team</span>
        <span className="btn btn-xs draft-compact" aria-hidden="true">Team<Icon name="caret-down" size={14} /></span>
        <select className="input" aria-label="Draft Team" value={resolvedDraftTeam.effectiveTeamId} disabled={draftTeamBusy}
          title={resolvedDraftTeam.team?.config.name ?? resolvedDraftTeam.effectiveTeamId}
          onChange={event => void handleChangeDraftTeam(event.currentTarget.value)}>
          {resolvedDraftTeam.isMissing && <option value={resolvedDraftTeam.effectiveTeamId} disabled>
            {snapshot.teams.some(team => team.id === resolvedDraftTeam.effectiveTeamId)
              ? "Team unavailable" : "Deleted Team (" + resolvedDraftTeam.effectiveTeamId + ")"}
          </option>}
          <ProjectTeams teams={snapshot.teams} projectId={manager.projectId} />
        </select>
      </label>}
    </TaskClosureStrip>}
    {connected && draftTeamError && <p role="alert" className="inline-alert">{draftTeamError}</p>}
    <div className="stage-split" data-active-view={activeView}>
      {!connected ? null : activeView === "board" ? <TaskBoardView
        client={client}
        snapshot={snapshot}
        session={session}
        project={project}
        worktree={worktree}
        archive={archive}
        entries={arrived}
        summary={boardSummary}
        detail={boardDetail}
        canSendPrompt={!!onSendQuickPrompt}
        onOpenChat={openChat}
        onOpenArchive={onOpenArchive}
        onOpenRole={onOpenRole}
        onOpenLink={onOpenLink}
        onSendQuickPrompt={onSendQuickPrompt && (async text => {
          await onSendQuickPrompt(text);
          onSelectView("chat", "composer");
        })}
        onReloadBoard={() => void client.loadBoard(session.id, { force: true })}
        onLoadOlderEvents={() => void client.loadOlderBoardEvents(session.id)}
      /> : <ConversationDropArea client={client} sessionId={session.id} enabled={canEditDraft}>
        <fieldset disabled={busy} className="session-body">
          {closing && worktree && <ArchiveProgressView
            key={worktree.id} client={client} worktree={worktree} abandoning={session.phase === "abandoning"} onNotify={onNotify} />}
          {authBlock && <div className="info-strip" role="status">
            <span>{authBlock.message}</span>
            {!session.managerTerminal && <button type="button" className="btn btn-sm" disabled={busy}
              onClick={() => void run(() => client.call("session.relaunch", { id: session.id }))}>Retry after sign-in</button>}
            {authBlock.actions.includes("nextLevel") && hasNextTier(manager?.config.cliOrder, session.currentProfileId) && <button type="button" className="btn btn-sm" disabled={busy}
              onClick={() => void run(() => client.call("session.nextLevel", { id: session.id }))}>Switch to next tier</button>}
          </div>}
          {archive && <ArchiveSummaryBar session={session} record={archive} archiveSplitOpen={archiveSplitOpen} onToggle={toggleArchive} />}

          {chatVisible && history && <HistoryStatus progress={history} archived={archived} retry={() => client.retryHistory(session.id)} />}
          {!terminal && <FindSlot area="conversation" />}
          <section className={terminal ? "conversation-scroll showing-terminal" : "conversation-scroll"} aria-label="Manager conversation" ref={scroll}
            aria-busy={chatVisible && loadingHistory}
            onScroll={event => onConversationScroll(event.currentTarget)}
            onWheel={event => { if (!event.ctrlKey && event.deltaY !== 0) markScrollInput(event); }}
            onTouchMove={markScrollInput}
            onKeyDown={event => {
              const pageKey = ["ArrowUp", "ArrowDown", "PageUp", "PageDown", "Home", "End"].includes(event.key);
              if (!event.defaultPrevented && (pageKey || (event.key === " " && event.target === event.currentTarget)))
                markScrollInput(event);
            }}
            onPointerDown={event => {
              const view = event.currentTarget;
              if (event.target !== view || event.button !== 0) return;
              const x = event.clientX - view.getBoundingClientRect().left;
              if (x < view.clientLeft || x >= view.clientLeft + view.clientWidth) markScrollInput(event);
            }}>
            {terminal ? <ManagerTerminal
              terminal={terminal}
              sessionId={session.id}
              machines={snapshot.machines}
              terminals={managerTerminals}
              notice={fallbackReason}
              close={fallbackReason === undefined ? () => setTerminalOpened(false) : undefined}
            /> : <ChatHistory entries={arrived} scroll={scroll} beforePrepend={beforePrepend}>
              {loadingHistory && !history.pages && <HistorySkeleton />}
              {history?.status === "synced" && draft && !replying && arrived.length === 0 && <p className="conversation-empty">Tell Manager what you want to work on.</p>}
              {items.map(item => {
                if ("steps" in item) return <FlowSteps key={item.key} steps={item.steps} durationMs={item.durationMs} />;
                const { content } = item.entry;
                if (content.kind === "skillsUnavailable")
                  return <SkillsUnavailable key={item.key} content={content} roles={worktree?.frozenTeam.roles ?? []} packs={snapshot.skillPacks} />;
                if (content.kind === "managerAnswered") {
                  const pane = snapshot.panes.find(candidate => candidate.id === content.paneId && candidate.sessionId === session.id);
                  const canOpen = !archived && !!terminals && !!worktree && !!pane && pane.state.kind !== "closed"
                    && (leaves(worktree.layout).includes(pane.id) || !!pane.terminal);
                  return <ManagerAnswered key={item.key} content={content} createdAt={item.entry.createdAt} pane={pane} archived={archived}
                    roles={worktree ? [...worktree.frozenTeam.roles, ...worktree.addedRoles.map(added => added.role)] : []}
                    open={canOpen ? () => { onSelectSplit({ kind: "instance", paneId: pane.id }); onInspectorTab("terminal"); } : undefined} />;
                }
                if (content.kind === "worktreeStarted" && worktree?.id === content.worktreeId) {
                  const teamSummary = worktree.frozenTeam.team.config.roles
                    .map(m => {
                      const name = worktree.frozenTeam.roles.find(r => r.id === m.roleId)?.config.name ?? m.roleId;
                      return m.count === 0 ? `${name} (on-demand)` : `${name} × ${m.count}`;
                    })
                    .join(" · ");
                  return <ChatExecCard
                    key={item.key}
                    session={session}
                    worktree={worktree}
                    panes={archived ? [] : info.activePanes}
                    summaryRecord={boardSummary}
                    teamSummary={teamSummary}
                    canWithdraw={active}
                    busy={busy}
                    onOpenBoard={() => onSelectView("board")}
                    onWithdraw={() => actions.withdrawWorktree(worktree.id)}
                  />;
                }
                return <FlowMessage
                  key={item.key}
                  client={client}
                  sessionId={session.id}
                  entryId={item.entry.id}
                  createdAt={item.entry.createdAt}
                  onEdit={editable && content.kind === "user" ? () => editor.setState({
                    draft: { entryId: item.entry.id, text: content.text, files: [...(content.attachments ?? [])] },
                  }) : undefined}
                  editor={editingId === item.entry.id && content.kind === "user"
                    ? <MessageEditor client={client} sessionId={session.id} hint={rewindHint(arrived, editingId, queuedMessages.length)}
                        editor={editor} pending={pendingRewinds} allowed={editable} onSent={finishEdit} />
                    : undefined}
                  content={content}
                  send={unanswered.has(item.entry.id) ? send : undefined}
                  openTerminal={session.managerTerminal ? () => setTerminalOpened(true) : undefined}
                  managerMeta={{
                    profileId: activeManagerProfileId,
                    profiles: snapshot.cliProfiles,
                    machines: snapshot.machines,
                    controlMachineId,
                    machineId: managerMachineId,
                  }}
                  panes={archived ? [] : info.activePanes}
                  onOpenPane={paneId => {
                    onSelectSplit({ kind: "instance", paneId });
                    onInspectorTab("terminal");
                  }}
                  onOpenFileLink={link => { void handleOpenFileLink(link); }}
                />;
              })}
              {project && !archived && <SessionCollectorApprovals client={client} projectId={project.id} sessionId={session.id} />}
              {plainRecovery && project ? <ManagerRecovery key={project.config.primaryMachineId + (session.currentProfileId ?? "")}
                machineName={machineLabel(snapshot.machines, controlMachineId, project.config.primaryMachineId)}
                options={modelOptions} current={activeManagerProfileId} onOpenModels={onOpenModels}
                busy={switchingModel} onRecover={handleSwitchManagerModel} />
                : recovery && !(authBlock && !session.managerTerminal) && <div className="manager-relaunch">
                <button type="button" className="btn btn-primary btn-sm"
                  onClick={() => void run(() => client.call(recovery === "resume" ? "session.resume" : "session.relaunch", { id: session.id }))}>
                  {recovery === "resume" ? "Resume conversation" : "Relaunch Manager"}
                </button>
              </div>}
              {replying && !answered && !archived && <ReplyProgress key={session.replyStartedAt ?? session.id} terminal={session.managerTerminal?.hcTerminalId}
                sessionId={session.id} read={readManagerTerminal} steps={steps} compacting={compacting}
                replyStartedAt={session.replyStartedAt ?? observedReplyStart} />}
            </ChatHistory>}
          </section>
          <SelectionQuote scroll={scroll} syncedScroll={lastScroll} onQuote={overlayCount === 0 ? onQuote : undefined} />
        </fieldset>

        {chatVisible && leftAt && <div className="jump-dock">
          <button type="button" className="jump-to-latest" onMouseDown={event => event.preventDefault()} onClick={jumpToLatest}>
            <svg aria-hidden="true" width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.6"
              strokeLinecap="round" strokeLinejoin="round"><path d="M8 2.5v10M3.5 8.5 8 13l4.5-4.5" /></svg>
            Jump to latest{replying ? <span> · Replying</span> : lastMessage !== leftAt.message && <span> · New messages</span>}
          </button>
        </div>}
        {(error || switchError) && <p role="alert" className="inline-alert">{error || switchError}</p>}

        {session.phase !== "archived" && <ConversationInput
          client={client}
          sessionId={session.id}
          entries={entries}
          storage={storage}
          active={chatVisible && overlayCount === 0 && !editingId}
          unsent={unsent}
          replying={replying}
          mac={mac}
          queuedMessages={queuedMessages}
          queuePaused={session.queuePaused === true}
          contextUsage={session.contextUsage}
          quotaLimit={session.quotaLimit}
          onOpenManagerTerminal={session.managerTerminal ? () => setTerminalOpened(true) : undefined}
          onInterrupt={() => client.call("conversation.interrupt", { sessionId: session.id })}
          status={plainRecovery ? { ...status, detail: undefined } : status}
          frozen={conversationFrozen || rewinding}
          disableModelSwitch={frozen}
          placeholder={progress?.status === "blocked" && !status.canSend
            ? "Archive paused — resolve the blocker above, then click Retry archive."
            : conversationFrozen ? "Archiving in progress..." : undefined}
          managerModelId={activeManagerProfileId}
          localSuggestions={localSuggestions}
          modelOptions={modelOptions}
          modelMachine={managerMachineId
            ? profileMachine(snapshot.machines, controlMachineId, managerMachineId, project?.config.primaryMachineId, modelOptions)
            : undefined}
          switchingModel={switchingModel}
          onSwitchManagerModel={id => void handleSwitchManagerModel(id)}
        />}
      </ConversationDropArea>}
    </div>
  </div>;

  return <MarkdownLinks.Provider value={{ onSelectSplit, notify: onNotify }}>
    {header}
    {mainColumn}
    {activeTab && splitTarget && <>
      <SplitResizer
        side="right"
        value={rightSplitWidth}
        min={rightSplitMin}
        max={rightSplitMax}
        defaultValue={rightSplitDefaultWidth}
        label="Resize right panel"
        onChange={onRightSplitWidthChange}
        onReset={onRightSplitWidthReset}
        onDraggingChange={onRightDraggingChange}
      />
      <aside className="right-sidebar" aria-label="Right sidebar" style={{ width: rightSplitWidth }}>
        <RightSidebarBar activeTab={activeTab} hasArchive={!!archive} mac={mac} onSelect={onSelectTab} onToggle={onToggleRight} />
        <div className="right-sidebar-panel" role="tabpanel" id="right-sidebar-panel" aria-labelledby={`right-sidebar-tab-${activeTab}`}>
          <RightSplitPane
            client={client}
            snapshot={snapshot}
            session={session}
            project={project}
            worktree={worktree}
            entries={arrived}
            archive={archive}
            terminals={terminals}
            projectTerminals={projectTerminals}
            splitTarget={splitTarget}
            inspectorTab={inspectorTab}
            onInspectorTab={onInspectorTab}
            onSelectSplit={onSelectSplit}
            onBrowserTab={onBrowserTab}
            onSendQuickPrompt={onSendQuickPrompt}
            onEditRole={onEditRole}
            onClose={() => onSelectSplit(null)}
            onViewBoardReplay={() => { onSelectSplit(null); onSelectView("board"); }}
            roleDefaultModels={roleDefaultModels}
            onRoleDefaultModelChange={onRoleDefaultModelChange}
            onNotify={onNotify}
            boardDetail={boardDetail}
            onMention={onMention}
            onOpenFileLink={link => { void handleOpenFileLink(link); }}
            overlayCount={overlayCount}
            isDraggingSplit={isDraggingSplit}
          />
        </div>
      </aside>
    </>}
  </MarkdownLinks.Provider>;
}

const SETUP_CHECKLIST_DISMISSED_KEY = "troupe.setupChecklistDismissed";

type WorkspaceSelection =
  | { kind: "session"; id: string; projectId?: string }
  | { kind: "project" | "closedArchive"; id: string }
  | { kind: "initial"; id: string | null }
  | { kind: "empty"; id: null };

export function SessionWorkspace({
  client,
  snapshot,
  unsentMessages,
  readTerminal,
  readManagerTerminal,
  terminals,
  projectTerminals,
  managerTerminals,
  initialSessionId,
  savedSessionId,
  storage = typeof window === "undefined" ? undefined : window.localStorage,
  windowStorage = storage,
  windowChrome,
  updater,
  desktop,
  status = "connected",
  detail = "",
  importLinksProblem = null,
  onOverlayStateChange,
}: {
  client: ControlClient;
  snapshot: Snapshot;
  unsentMessages: Record<string, UnsentMessage>;
  readTerminal: ReadTerminal;
  readManagerTerminal: ReadManagerTerminal;
  terminals?: Terminals;
  projectTerminals?: Terminals;
  managerTerminals?: Terminals;
  initialSessionId?: string | null;
  savedSessionId?: string | null;
  storage?: WorkspaceStorage;
  windowStorage?: WorkspaceStorage;
  windowChrome?: WindowChrome;
  updater?: DesktopUpdaterApi;
  importLinksProblem?: string | null;
  desktop?: { machines: MachineApi; files: DesktopFiles; loginTerminals: Terminals };
  status?: Status;
  detail?: string;
  onOverlayStateChange?(state: { overlayCount: number; isDraggingSplit: boolean }): void;
}) {
  const projectShells = useMemo(() => new ProjectTerminalStore(client, projectTerminals), [client, projectTerminals]);
  const [pendingRewinds] = useState(createPendingRewinds);
  const [settings, setSettings] = useState<{ editRoleId?: string; roleSeq?: number } | null>(null);
  const [openProjectTeamRequest, setOpenProjectTeamRequest] = useState<{ projectId: string; roleId?: string; nonce: number } | null>(null);
  const [workspaceDialog, setWorkspaceDialog] = useState<WorkspaceDialog | null>(null);
  const [sidebarCollapsed, setSidebarCollapsed] = useState(() => {
    try {
      return windowStorage?.getItem("troupe.sidebarCollapsed") === "1";
    } catch {
      return false;
    }
  });
  const sessionStage = useRef<HTMLElement>(null);
  const previousSidebarCollapsed = useRef(sidebarCollapsed);
  const replyStarts = useObservedReplyStarts(snapshot.sessions);
  const hasTrafficLights = useTrafficLights(windowChrome);
  const mac = isMacPlatform(windowChrome?.platform);
  const toggleSidebar = useCallback(() => setSidebarCollapsed(value => !value), []);
  useEffect(() => {
    if (previousSidebarCollapsed.current === sidebarCollapsed) return;
    previousSidebarCollapsed.current = sidebarCollapsed;
    try {
      windowStorage?.setItem("troupe.sidebarCollapsed", sidebarCollapsed ? "1" : "0");
    } catch {
    }
  }, [windowStorage, sidebarCollapsed]);
  const [settingsTab, setSettingsTab] = useState<SettingsTab>("overview");
  const [selectedMachineId, setSelectedMachineId] = useState<string | undefined>(undefined);
  const [settingsJump, setSettingsJump] = useState<{ target: SettingsJumpTarget; seq: number } | null>(null);
  const settingsJumpSeq = useRef(0);
  const settingsOpenRef = useRef(false);
  settingsOpenRef.current = settings !== null;
  const recentByProject = useRef<ReturnType<typeof loadRecentSessions>>(null);
  const getRecent = useCallback(() => recentByProject.current ??= loadRecentSessions(storage), [storage]);
  const [selected, setSelected] = useState<WorkspaceSelection>({ kind: "initial", id: initialSessionId ?? savedSessionId ?? null });
  const homeProject = selected.kind === "project" ? snapshot.projects.find(project => project.id === selected.id && !project.closed) : undefined;
  const mode = settings ? "settings" : homeProject ? "project" : "session";
  const [viewBySession, setViewBySession] = useState<Record<string, SessionView>>({});
  const [navigation, setNavigation] = useState<SessionTarget | null>(null);
  const [splitState, setSplitState] = useState<{ sessionId: string; target: SplitTarget } | null>(null);
  const [lastRightTabBySession, setLastRightTabBySession] = useState<Record<string, RightSidebarTabId>>({});
  const [lastRoleSplitBySession, setLastRoleSplitBySession] = useState<Record<string, RoleSplitTarget>>({});
  const [lastBrowserSplitBySession, setLastBrowserSplitBySession] = useState<Record<string, BrowserSplitTarget>>({});
  const [expandSessionRequest, setExpandSessionRequest] = useState<ExpandSessionRequest | null>(null);
  const expandSeq = useRef(0);
  const [inspectorTab, setInspectorTab] = useState<InspectorTab>("terminal");
  const [onboardingDismissed, setOnboardingDismissed] = useState(false);
  const [onboardingManual, setOnboardingManual] = useState(false);
  const [onboardingStep, setOnboardingStep] = useState<1 | 2>(() => snapshot.cliProfiles.length === 0 ? 1 : 2);
  const prevAutoOpen = useRef(false);
  const [checklistDismissed, setChecklistDismissed] = useState(() => {
    try {
      return storage?.getItem(SETUP_CHECKLIST_DISMISSED_KEY) === "1";
    } catch {
      return false;
    }
  });
  const [newProjectModal, setNewProjectModal] = useState(false);
  const [creatingForManagerId, setCreatingForManagerId] = useState<string | null>(null);
  const [treeEditor, setTreeEditor] = useState<{ kind: "project" | "task"; id: string; repoEdit?: RepoConfigEdit } | null>(null);
  const [verifications, setVerifications] = useState<Record<string, ModelVerification>>({});
  const [roleDefaultModels, setRoleDefaultModels] = useState<Record<string, string>>(() => loadRoleDefaults(storage));
  const openBrowserSettings = useCallback(() => {
    setOpenProjectTeamRequest(null);
    setSettingsJump(null);
    setSettingsTab("browser");
    setSettings({});
  }, []);
  const linkNotices = useCallback((notify: Notify) => browserPreference.onOpenFailure(notify, openBrowserSettings), [openBrowserSettings]);
  const { notify, toastStack } = useToastStack(undefined, linkNotices);
  const controlUpdates = useControlUpdates(client, updater, notify);
  const routes = useMachineRoutes(desktop?.machines, snapshot.machines, status, storage);

  const [windowWidth, setWindowWidth] = useState(() => typeof window === "undefined" ? 1280 : window.innerWidth);
  const [sidebarPrefWidth, setSidebarPrefWidth] = useState(() => loadSidebarWidth(storage));
  const [rightSplitRatio, setRightSplitRatio] = useState(() => loadRightSplitRatio(storage));
  const [leftDragging, setLeftDragging] = useState(false);
  const [rightDragging, setRightDragging] = useState(false);
  const isDraggingSplit = leftDragging || rightDragging;

  const [activeOverlays, setActiveOverlays] = useState(0);
  const overlayCount = activeOverlays + Number(mode === "settings");
  const acquireOverlay = useCallback(() => {
    let released = false;
    setActiveOverlays(count => count + 1);
    return () => {
      if (released) return;
      released = true;
      setActiveOverlays(count => Math.max(0, count - 1));
    };
  }, []);
  const overlayGuard = useMemo(() => ({ acquire: acquireOverlay }), [acquireOverlay]);

  useEffect(() => {
    onOverlayStateChange?.({ overlayCount, isDraggingSplit });
  }, [overlayCount, isDraggingSplit, onOverlayStateChange]);

  useEffect(() => {
    if (typeof window === "undefined") return;
    const syncWidth = () => setWindowWidth(window.innerWidth);
    syncWidth();
    window.addEventListener("resize", syncWidth);
    return () => window.removeEventListener("resize", syncWidth);
  }, []);

  const boardSummaries = useSyncExternalStore(
    client.store.subscribe,
    () => client.store.getState().boardSummaries,
    () => client.store.getState().boardSummaries,
  );
  const boardDetails = useSyncExternalStore(
    client.store.subscribe,
    () => client.store.getState().boardDetails,
    () => client.store.getState().boardDetails,
  );
  const snapshotVersion = useSyncExternalStore(
    client.store.subscribe,
    () => client.store.getState().snapshotVersion,
    () => client.store.getState().snapshotVersion,
  );

  const connected = status === "connected";
  const closedManagers = closedManagerIds(snapshot);
  const openProjects = useMemo(() => new Set(snapshot.projects.filter(project => !project.closed).map(project => project.id)), [snapshot.projects]);
  const availableManagers = snapshot.managers.filter(manager => openProjects.has(manager.projectId));
  let candidate = selected.kind === "project" || selected.kind === "empty"
    ? undefined
    : snapshot.sessions.find(item => item.id === selected.id);
  if (selected.kind === "initial" && !initialSessionId && candidate?.phase === "archived") candidate = undefined;
  const missingInitialId = selected.kind === "initial" && !candidate ? selected.id : null;
  const rememberedProject = missingInitialId
    ? snapshot.projects.find(project => !project.closed && getRecent()[project.id]?.includes(missingInitialId))
    : undefined;
  const useInitialDefault = selected.kind === "initial" && !candidate && !rememberedProject;
  if (useInitialDefault) {
    candidate = snapshot.sessions.find(item => item.phase !== "archived" && !closedManagers.has(item.managerId));
  }
  const owner = snapshot.managers.find(item => item.id === candidate?.managerId);
  const activeProject = snapshot.projects.find(item => item.id === owner?.projectId);
  const preferredProjectId = activeProject?.id ?? (selected.kind === "session" ? selected.projectId : rememberedProject?.id);
  const unavailable = preferredProjectId && !openProjects.has(preferredProjectId);
  const activeSession = !unavailable || (selected.kind === "closedArchive" && candidate?.phase === "archived")
    ? candidate : undefined;
  if (connected && useInitialDefault && !candidate) {
    if (snapshot.projects.some(project => project.closed)) setSelected({ kind: "empty", id: null });
  } else if (connected && selected.kind !== "empty" && !homeProject && !activeSession) {
    const projectId = preferredProjectId && !unavailable ? preferredProjectId : snapshot.projects.find(project => !project.closed)?.id;
    if (projectId) {
      const target = resolveProjectSwitchTarget(snapshot, projectId, getRecent());
      setSelected(target.kind === "session" ? { ...target, projectId } : target);
    } else {
      setSelected({ kind: "empty", id: null });
    }
    setSplitState(null);
    setNavigation(null);
    setExpandSessionRequest(null);
  } else if (connected && activeSession && activeProject && !activeProject.closed
    && (selected.kind !== "session" || selected.projectId !== activeProject.id)) {
    setSelected({ kind: "session", id: activeSession.id, projectId: activeProject.id });
  }
  const activeSessionInfo = activeSession ? sessionRolesAndPanes(snapshot, activeSession) : undefined;
  const selectedSplit = activeSession && splitState?.sessionId === activeSession.id ? splitState.target : null;
  const effectiveSplitTarget = activeSession && activeSessionInfo && selectedSplit && (selectedSplit.kind === "roles"
    || ("roleId" in selectedSplit && !hasSidebarRole(activeSessionInfo, selectedSplit.roleId)))
    ? resolveRoleQuickTarget(activeSession, activeSessionInfo) ?? { kind: "roles" as const }
    : selectedSplit;
  const rawActiveView: SessionView = activeSession ? (viewBySession[activeSession.id] ?? "chat") : "chat";
  const activeView: SessionView = activeSession && activeSession.phase !== "archived" && activeSessionInfo && !activeSessionInfo.hasTeam
    ? "chat"
    : rawActiveView;

  const activeSessionId = activeSession?.id;
  const initialTarget = !connected && selected.kind === "initial" ? selected.id ?? undefined : undefined;
  const historyTarget = mode === "session" ? activeSessionId ?? initialTarget : undefined;
  const rememberBrowserTab = useCallback((tabId: string, url: string) => {
    if (!activeSessionId || selectedSplit?.kind !== "browser") return;
    setLastBrowserSplitBySession(previous => previous[activeSessionId]?.tabId === tabId && previous[activeSessionId].url === url
      ? previous : { ...previous, [activeSessionId]: { ...selectedSplit, relatedLinks: undefined, tabId, url } });
  }, [activeSessionId, selectedSplit]);
  const activeSessionPhase = activeSession?.phase;
  const activeHasTeam = activeSessionInfo?.hasTeam;
  const openProjectId = activeProject?.closed ? undefined : activeProject?.id;
  if (connected && openProjectId && activeSessionId && rawActiveView !== activeView) {
    setViewBySession({ ...viewBySession, [activeSessionId]: activeView });
  }
  useEffect(() => {
    client.prioritizeHistory(historyTarget);
    if (!connected || !openProjectId || !activeSessionId || activeSessionPhase === "archived") return;
    try {
      const key = "troupe.selectedSession";
      if (storage && storage.getItem(key) !== activeSessionId) storage.setItem(key, activeSessionId);
    } catch {
    }
    const recent = getRecent();
    const next = rememberSession(recent, openProjectId, activeSessionId);
    if (next !== recent) {
      recentByProject.current = next;
      saveRecentSessions(storage, next);
    }
  }, [client, connected, historyTarget, snapshotVersion, openProjectId, activeSessionId, activeSessionPhase, getRecent, storage]);
  const newTaskManager = homeProject ? availableManagers.find(manager => manager.projectId === homeProject.id)
    : availableManagers.find(manager => manager.id === owner?.id) ?? availableManagers[0];
  const activeArchive = snapshot.archives.find(item => item.sessionId === activeSessionId);
  const activeBoardSummary = activeSessionId ? boardSummaries[activeSessionId] : undefined;
  const activeBoardDetail = activeSessionId ? boardDetails[activeSessionId] : undefined;
  const hasBoard = !!activeHasTeam || (activeSession?.phase === "archived" && Boolean(activeArchive?.boardSummary ||
    activeBoardDetail?.archiveSummary || activeSession.worktreeId || (activeBoardSummary && activeBoardSummary.rev !== "0") || activeView === "board"));
  const toggleView = mode === "session" && hasBoard
    ? () => activeView === "chat" ? handleSelectViewForActive("board") : handleSelectViewForActive("chat", "composer")
    : undefined;
  const creatingManager = availableManagers.find(item => item.id === creatingForManagerId);
  if (connected && creatingForManagerId && !creatingManager) setCreatingForManagerId(null);
  if (openProjectTeamRequest && (mode === "settings" || homeProject?.id !== openProjectTeamRequest.projectId)) {
    setOpenProjectTeamRequest(null);
  }
  const { onProjectAction, projectBusy, dialog: projectDialog } = useProjectActions(client, snapshot, notify,
    id => setTreeEditor(current => current?.kind === "project" && current.id === id ? null : current), selectTarget);
  const editingProject = treeEditor?.kind === "project" && snapshot.projects.find(item => item.id === treeEditor.id);
  const renamingTask = treeEditor?.kind === "task" && snapshot.sessions.find(session => session.id === treeEditor.id
    && !isSessionFrozen(session, snapshot.worktrees.find(tree => tree.id === session.worktreeId && tree.sessionId === session.id)));

  const hasVisibleRightSplit = Boolean(activeSession && canRenderSplitTarget(snapshot, activeSession, effectiveSplitTarget));
  const leftBounds = sidebarBounds(windowWidth, hasVisibleRightSplit);
  const effectiveSidebarWidth = clampSidebarWidth(sidebarPrefWidth, windowWidth, hasVisibleRightSplit);
  const leftSidebarInset = sidebarCollapsed ? 0 : effectiveSidebarWidth;
  const rightBounds = rightSplitBounds(windowWidth, leftSidebarInset);
  const effectiveRightWidth = resolveRightSplitWidth(rightSplitRatio, windowWidth, leftSidebarInset);

  useEffect(() => {
    if (treeEditor?.kind === "task" && !renamingTask) setTreeEditor(null);
  }, [treeEditor, renamingTask]);

  if (connected && !onboardingDismissed && snapshot.projects.length > 0) setOnboardingDismissed(true);
  const autoOnboarding = connected
    && !onboardingDismissed
    && mode === "session"
    && !newProjectModal
    && snapshot.projects.length === 0
    && snapshot.sessions.length === 0;
  const onboardingOpen = onboardingManual || autoOnboarding;

  useEffect(() => {
    if (autoOnboarding && !prevAutoOpen.current) {
      setOnboardingStep(snapshot.cliProfiles.length === 0 ? 1 : 2);
    }
    prevAutoOpen.current = autoOnboarding;
  }, [autoOnboarding, snapshot.cliProfiles.length]);

  useEffect(() => {
    terminals?.pool.keep(new Set(snapshot.worktrees.filter(item => item.archiveProgress.status !== "completed").map(item => item.id)));
    if (!projectTerminals) return;
    const { pool } = projectTerminals;
    pool.keep(new Set((snapshot.projectTerminals ?? []).filter(shell => openProjects.has(shell.projectId) && shell.terminal
      && pool.terminal(shell.id)?.target.hcTerminalId === shell.terminal.hcTerminalId).map(shell => shell.id)));
  }, [terminals, snapshot.worktrees, projectTerminals, snapshot.projectTerminals, openProjects]);

  useEscapeHandler(mode === "settings", () => {
    setSettingsJump(null);
    setSettings(null);
  });

  const find = useWorkspaceFind(mac, JSON.stringify([connected, mode, settingsTab, homeProject?.id, activeSession?.id, activeView]));
  const browser = typeof window === "undefined" ? undefined : window.troupe?.browser;
  const runWorkspaceShortcut = useRef<(action: BrowserShortcut | "left") => boolean>(null);
  runWorkspaceShortcut.current = action => {
    if (!connected || document.querySelector(openModal)) return false;
    if (action === "palette" || action === "shortcuts") setWorkspaceDialog(action);
    else if (action === "left") toggleSidebar();
    else if (action === "toggle-view") {
      if (!toggleView) return false;
      toggleView();
    } else {
      if (!activeSession || mode !== "session") return false;
      if (action === "toggle") toggleRightSidebar();
      else openRightTab(action);
    }
    return true;
  };

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      const target = event.target as HTMLElement | null;
      if (event.isComposing || event.keyCode === 229 || target?.closest?.(".xterm, dialog[open]")) return;
      if (hasCommandModifier(event, mac) && !event.defaultPrevented && !event.repeat) {
        const action = isViewShortcut(event) ? "toggle-view"
          : !event.altKey && !event.shiftKey && event.key.toLowerCase() === "b" ? "left"
          : workspaceDialogShortcut(event.key, event.altKey, event.shiftKey) ?? rightSidebarShortcut(event.key, event.code, event.altKey, event.shiftKey);
        if (action && runWorkspaceShortcut.current?.(action)) {
          event.preventDefault();
          return;
        }
      }
      if ((event.metaKey || event.ctrlKey) && event.key === "," && !document.querySelector(openModal)) {
        event.preventDefault();
        setOnboardingManual(false);
        setOnboardingDismissed(true);
        setOpenProjectTeamRequest(null);
        if (settingsOpenRef.current) {
          setSettingsJump(null);
          setSettings(null);
        } else {
          setSettingsJump(null);
          setSettingsTab("overview");
          setSettings({});
        }
      }
    };
    const unsubscribe = browser?.onRightSidebarShortcut((action, source) => {
      if (source === "main" && document.activeElement?.closest(".xterm, dialog[open]")) return;
      runWorkspaceShortcut.current?.(action);
    });
    document.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("keydown", onKeyDown);
      unsubscribe?.();
    };
  }, [browser, mac]);

  function updateRoleDefaultModel(roleId: string, profileId: string) {
    setRoleDefaultModels(prev => {
      const next = { ...prev, [roleId]: profileId };
      saveRoleDefaults(next, storage);
      return next;
    });
  }

  function rememberSplit(sessionId: string, next: SplitTarget | null) {
    if (!next) return;
    setLastRightTabBySession(prev => ({ ...prev, [sessionId]: tabForSplit(next) }));
    if (next.kind === "archive" || next.kind === "explorer" || next.kind === "roles" || next.kind === "terminal") return;
    if (next.kind === "browser") {
      if (!next.url.trim() && !next.itemId && !next.tabId) return;
      setLastBrowserSplitBySession(prev => ({ ...prev, [sessionId]: { ...next, relatedLinks: undefined } }));
    } else {
      setLastRoleSplitBySession(prev => ({ ...prev, [sessionId]: next }));
    }
  }

  function revealSession(sessionId: string, projectId: string | undefined, expand: boolean) {
    const session = snapshot.sessions.find(item => item.id === sessionId);
    const manager = snapshot.managers.find(item => item.id === session?.managerId);
    expandSeq.current += 1;
    setExpandSessionRequest(prev => ({
      sessionId,
      projectId: projectId ?? manager?.projectId ?? (prev?.sessionId === sessionId ? prev.projectId : undefined),
      seq: expandSeq.current, expand,
    }));
  }

  function applySplitForSession(sessionId: string, next: SplitTarget | null) {
    const current = splitState?.sessionId === sessionId ? splitState.target : null;
    const resolved = next && "roleId" in next && next.configOpen === undefined
      && current && "roleId" in current && current.roleId === next.roleId && current.configOpen
      ? { ...next, configOpen: true }
      : next;
    setSplitState(resolved ? { sessionId, target: resolved } : null);
    rememberSplit(sessionId, resolved);
  }

  function openRightTab(tab: RightSidebarTabId) {
    if (!activeSession || !activeSessionInfo) return;
    const id = activeSession.id;
    if (hasVisibleRightSplit && effectiveSplitTarget && tabForSplit(effectiveSplitTarget) === tab) return;
    let target: SplitTarget;
    switch (tab) {
      case "roles":
        target = resolveRoleQuickTarget(activeSession, activeSessionInfo, lastRoleSplitBySession[id]) ?? { kind: "roles" };
        break;
      case "terminal":
        target = { kind: "terminal" };
        break;
      case "browser":
        target = resolveBrowserQuickTarget(activeSession, lastBrowserSplitBySession[id], boardDetails[id], activeProject, activeSessionInfo.worktree, activeArchive);
        break;
      case "archive":
        if (!activeArchive) return;
        target = { kind: "archive" };
        break;
      case "explorer":
        target = { kind: "explorer" };
        break;
    }
    applySplitForSession(id, target);
  }

  function toggleRightSidebar() {
    if (!activeSession || !activeSessionInfo) return;
    if (hasVisibleRightSplit) return applySplitForSession(activeSession.id, null);
    const last = lastRightTabBySession[activeSession.id];
    const fallback = activeSession.phase !== "archived" && activeSessionInfo.hasTeam ? "roles"
      : activeProject && !activeProject.closed ? "terminal" : "explorer";
    openRightTab(last && (last !== "archive" || activeArchive) ? last : fallback);
  }

  function selectTarget(target: SessionTarget, source: "external" | "created" | "sidebar" | "current" = "external") {
    const sameSession = target.id === activeSession?.id;
    const targetSession = snapshot.sessions.find(item => item.id === target.id);
    const targetHasTeam = targetSession ? sessionRolesAndPanes(snapshot, targetSession).hasTeam : true;
    const closed = targetSession && closedManagers.has(targetSession.managerId);
    if (closed && (targetSession.phase !== "archived" || (source !== "sidebar" && !sameSession))) return;
    client.prioritizeHistory(target.id);
    const projectId = snapshot.managers.find(manager => manager.id === targetSession?.managerId)?.projectId ?? target.projectId;
    setSelected(closed ? { kind: "closedArchive", id: target.id }
      : { kind: "session", id: target.id, projectId: projectId && openProjects.has(projectId) ? projectId : undefined });
    if (target.view !== undefined) {
      const resolvedView: SessionView = target.view === "board" && targetSession && targetSession.phase !== "archived" && !targetHasTeam
        ? "chat"
        : target.view;
      setViewBySession(prev => ({ ...prev, [target.id]: resolvedView }));
    }
    const paneTarget = target.split?.kind === "instance" || target.split?.kind === "role-grid" || target.split?.kind === "idle-role";
    if (source === "created" || (source === "external" && (target.view || paneTarget))) {
      revealSession(target.id, target.projectId, paneTarget);
    }
    if (!sameSession && source === "sidebar" && selectedSplit?.kind === "terminal" && !target.split) {
      applySplitForSession(target.id, selectedSplit);
    } else if (target.split !== undefined) {
      applySplitForSession(target.id, target.split);
    } else if (!sameSession) {
      setSplitState(null);
    }
    if (target.split?.kind === "instance") setInspectorTab(target.inspectorTab ?? "terminal");
    setNavigation(target.focus || target.managerTerminal !== undefined ? target : null);
    setOpenProjectTeamRequest(null);
    setSettingsJump(null);
    setSettings(null);
  }

  function openProjectHome(id: string) {
    setOpenProjectTeamRequest(null);
    setSelected({ kind: "project", id });
    setSettingsJump(null);
    setSettings(null);
  }

  function switchProject(projectId: string) {
    setExpandSessionRequest(null);
    if (activeProject?.id === projectId && activeSession && activeSession.phase !== "archived") return;
    const target = resolveProjectSwitchTarget(snapshot, projectId, getRecent());
    if (target.kind === "project") openProjectHome(projectId);
    else selectTarget({ id: target.id, projectId, managerTerminal: false }, "sidebar");
  }

  function handleSelectViewForActive(view: SessionView, focus?: "composer") {
    if (!activeSession) return;
    selectTarget({ id: activeSession.id, view, ...(focus ? { managerTerminal: false, focus } : {}) }, "current");
  }

  function handleOpenRole(roleTarget: BoardRoleTarget) {
    if (!activeSession) return;
    selectTarget({
      id: activeSession.id,
      split: roleTarget,
      ...(roleTarget.kind === "instance" ? { inspectorTab: "terminal", focus: "terminal" } : {}),
    });
  }

  function handleOpenLink(linkTarget: BoardLinkTarget) {
    if (!activeSession) return;
    selectTarget({
      id: activeSession.id,
      split: { kind: "browser", ...linkTarget },
    });
  }

  function handleSidebarResize(next: number) {
    const clamped = clampSidebarWidth(next, windowWidth, hasVisibleRightSplit);
    if (clamped !== sidebarPrefWidth) {
      setSidebarPrefWidth(clamped);
      savePaneWidth(storage, SIDEBAR_WIDTH_KEY, clamped);
    }
  }

  function handleSidebarReset() {
    setSidebarPrefWidth(SIDEBAR_DEFAULT_WIDTH);
    savePaneWidth(storage, SIDEBAR_WIDTH_KEY, SIDEBAR_DEFAULT_WIDTH);
  }

  function handleRightSplitResize(next: number) {
    const clamped = clampRightSplitWidth(next, windowWidth, leftSidebarInset);
    if (clamped === effectiveRightWidth) return;
    const stageWidth = rightSplitStageWidth(windowWidth, leftSidebarInset);
    const ratio = Number((clamped / stageWidth).toFixed(4));
    setRightSplitRatio(ratio);
    saveRightSplitRatio(storage, ratio);
  }

  function handleRightSplitReset() {
    setRightSplitRatio(RIGHT_SPLIT_DEFAULT_RATIO);
    saveRightSplitRatio(storage, RIGHT_SPLIT_DEFAULT_RATIO);
  }

  function closeOnboarding() {
    setOnboardingManual(false);
    setOnboardingDismissed(true);
  }

  function dismissChecklist() {
    setChecklistDismissed(true);
    try {
      storage?.setItem(SETUP_CHECKLIST_DISMISSED_KEY, "1");
    } catch {
    }
  }

  function selectSettingsTab(tab: SettingsTab) {
    setSettingsTab(tab);
    setSettingsJump(null);
    if (tab !== "roles") setSettings(prev => (prev?.editRoleId ? {} : prev));
  }

  function navigateSettings(target: SettingsJumpTarget) {
    settingsJumpSeq.current += 1;
    setSettingsTab(target.tab);
    if (target.machineId !== undefined) setSelectedMachineId(target.machineId);
    if (target.tab === "plugins" && target.entityId && desktop) {
      openPluginJump(client, snapshot, {
        entityId: target.entityId,
        pluginTab: target.pluginTab,
        pluginLogin: target.pluginLogin,
      });
    }
    setSettingsJump({ target, seq: settingsJumpSeq.current });
    if (target.tab === "roles" && target.roleId) {
      setSettings(prev => ({ editRoleId: target.roleId, roleSeq: (prev?.roleSeq ?? 0) + 1 }));
    } else {
      setSettings(prev => (prev ? (prev.editRoleId ? {} : prev) : {}));
    }
  }

  function openOnboarding(step?: 1 | 2) {
    const next = step ?? (snapshot.cliProfiles.length === 0 ? 1 : snapshot.projects.length === 0 ? 2 : 1);
    setOnboardingStep(next);
    setOnboardingManual(true);
  }

  const connectionScreen = !connected && <ConnectionShell>
    <ConnectionStatus status={status} detail={detail} onNotify={notify} updater={updater} {...controlUpdates} />
  </ConnectionShell>;
  if (!connected && (!activeSession || mode === "settings")) return <>{connectionScreen}{toastStack}</>;

  const notices = renderImportLinkNotice(snapshot, importLinksProblem);
  const sidebarToggle = <SidebarToggle collapsed={sidebarCollapsed} mac={mac} onToggle={toggleSidebar} />;
  const shellStyle = {
    "--split-resizer-width": `${SPLIT_RESIZER_WIDTH}px`,
    "--sidebar-width": `${effectiveSidebarWidth}px`,
  } as CSSProperties;

  return <FindContext.Provider value={find}><OverlayGuardContext.Provider value={overlayGuard}>
    {connectionScreen}
    <div
      ref={find.bind}
      className={`shell${hasTrafficLights ? " has-traffic-lights" : ""}${sidebarCollapsed ? " sidebar-collapsed" : ""}`}
      style={connected ? shellStyle : { ...shellStyle, display: "none" }}
      inert={!connected}
      data-overlay-count={overlayCount}
      data-dragging-split={isDraggingSplit ? "true" : "false"}
    >
      {connected && <WorkspaceSidebar
        updater={updater}
        storage={windowStorage}
        collapsed={sidebarCollapsed}
        sidebarToggle={sidebarToggle}
        mac={mac}
        onOpenCommandPalette={() => setWorkspaceDialog("palette")}
        onOpenShortcuts={() => setWorkspaceDialog("shortcuts")}
        client={client}
        snapshot={snapshot}
        mode={mode}
        settingsTab={settingsTab}
        onSettingsTab={selectSettingsTab}
        onNavigateSettings={navigateSettings}
        verifications={verifications}
        routes={routes}
        onEnterSettings={() => {
          setOnboardingManual(false);
          setOpenProjectTeamRequest(null);
          setSettingsJump(null);
          setSettingsTab("overview");
          setSettings({});
        }}
        onExitSettings={() => {
          setSettingsJump(null);
          setSettings(null);
        }}
        selectedProjectId={homeProject?.id}
        onSelectProject={openProjectHome}
        onSwitchProject={switchProject}
        selectedSessionId={activeSession?.id}
        expandSessionRequest={expandSessionRequest}
        splitTarget={effectiveSplitTarget}
        onSelectTarget={target => selectTarget(target, "sidebar")}
        onProjectAction={onProjectAction}
        projectBusy={projectBusy}
        onOpenNewProject={() => setNewProjectModal(true)}
        onCreateSession={managerId => setCreatingForManagerId(managerId)}
        onEditProject={project => setTreeEditor({ kind: "project", id: project.id })}
        onRenameTask={session => setTreeEditor({ kind: "task", id: session.id })}
        onNotify={notify}
        checklistDismissed={checklistDismissed}
        onDismissChecklist={dismissChecklist}
        onOpenOnboarding={() => openOnboarding()}
      />}

      {!sidebarCollapsed && <SplitResizer
        side="left"
        value={effectiveSidebarWidth}
        min={leftBounds.min}
        max={leftBounds.max}
        defaultValue={SIDEBAR_DEFAULT_WIDTH}
        label="Resize sidebar"
        onChange={handleSidebarResize}
        onReset={handleSidebarReset}
        onDraggingChange={setLeftDragging}
      />}

      {mode === "settings" ? <SettingsView
        sidebarToggle={sidebarCollapsed && sidebarToggle}
        client={client}
        snapshot={snapshot}
        tab={settingsTab}
        mac={mac}
        onOpenCommandPalette={() => setWorkspaceDialog("palette")}
        initialRoleId={settings?.editRoleId}
        roleEntrySeq={settings?.roleSeq}
        selectedMachineId={selectedMachineId}
        onSelectMachine={setSelectedMachineId}
        jumpRequest={settingsJump}
        onNavigateSettings={navigateSettings}
        onOpenOnboarding={() => openOnboarding()}
        updater={updater}
        verifications={verifications}
        onVerified={(key, result) => setVerifications(prev => ({ ...prev, [key]: result }))}
        roleDefaultModels={roleDefaultModels}
        onRoleDefaultModelChange={updateRoleDefaultModel}
        onOpenProjectTeam={(projectId, roleId) => {
          setSettingsJump(null);
          setSettings(null);
          setSelected({ kind: "project", id: projectId });
          setOpenProjectTeamRequest(prev => ({ projectId, roleId, nonce: (prev?.nonce ?? 0) + 1 }));
        }}
        importLinksProblem={importLinksProblem}
        desktop={desktop}
        routes={routes}
        onNotify={notify}
      /> : homeProject ? <ProjectHome key={homeProject.id} client={client} project={homeProject} snapshot={snapshot}
        roleDefaultModels={roleDefaultModels} onRoleDefaultModelChange={updateRoleDefaultModel}
        sidebarToggle={sidebarCollapsed && sidebarToggle} notices={notices}
        openSession={id => selectTarget({ id, projectId: homeProject.id, view: "chat", split: null, managerTerminal: false, focus: "composer" })}
        openTeamRequest={openProjectTeamRequest?.projectId === homeProject.id ? openProjectTeamRequest : undefined}
        onTeamRequestConsumed={nonce => setOpenProjectTeamRequest(prev => prev?.nonce === nonce ? null : prev)}
        onEditProject={repoEdit => setTreeEditor({ kind: "project", id: homeProject.id, repoEdit })}
        onNotify={notify} /> : <main className="main">
        {!activeSession && <><div className="main-window-bar">{sidebarCollapsed && sidebarToggle}</div>{notices}</>}
        {activeSession ? <section ref={sessionStage} data-quote-session={activeSession.id} className="session-detail" aria-label={`Session ${activeSession.name}`}>
          <div className="workspace-notices">{notices}</div>
          <SessionDetail
            connected={connected}
            sidebarToggle={sidebarCollapsed && sidebarToggle}
            key={activeSession.id}
            client={client}
            snapshot={snapshot}
            session={activeSession}
            observedReplyStart={replyStarts[activeSession.id]}
            manager={owner}
            project={activeProject}
            worktree={activeSessionInfo?.worktree}
            archive={activeArchive}
            readTerminal={readTerminal}
            readManagerTerminal={readManagerTerminal}
            storage={storage}
            unsent={unsentMessages[activeSession.id]}
            pendingRewinds={pendingRewinds}
            terminals={terminals}
            projectTerminals={projectShells}
            managerTerminals={managerTerminals}
            navigation={navigation}
            onNavigated={() => setNavigation(null)}
            activeView={activeView}
            hasBoard={hasBoard}
            onSelectView={handleSelectViewForActive}
            onRenameTask={() => setTreeEditor({ kind: "task", id: activeSession.id })}
            onOpenArchive={() => selectTarget({ id: activeSession.id, view: "chat", split: { kind: "archive" } }, "current")}
            splitTarget={effectiveSplitTarget}
            stage={sessionStage}
            mac={mac}
            onToggleRight={toggleRightSidebar}
            onSelectTab={openRightTab}
            onBrowserTab={rememberBrowserTab}
            inspectorTab={inspectorTab}
            onInspectorTab={setInspectorTab}
            onSelectSplit={next => applySplitForSession(activeSession.id, next)}
            onOpenRole={handleOpenRole}
            onOpenLink={handleOpenLink}
            onEditProject={() => owner && setTreeEditor({ kind: "project", id: owner.projectId })}
            onOpenModels={() => { setSettingsJump(null); setSettingsTab("machines"); setSettings({}); }}
            onEditRole={roleId => {
              setSettingsTab("roles");
              setSettings(prev => ({ editRoleId: roleId, roleSeq: (prev?.roleSeq ?? 0) + 1 }));
            }}
            roleDefaultModels={roleDefaultModels}
            onRoleDefaultModelChange={updateRoleDefaultModel}
            onNotify={notify}
            boardSummary={activeBoardSummary}
            boardDetail={activeBoardDetail}
            snapshotVersion={snapshotVersion}
            overlayCount={overlayCount + Number(!connected)}
            isDraggingSplit={isDraggingSplit}
            rightSplitWidth={effectiveRightWidth}
            rightSplitDefaultWidth={resolveRightSplitWidth(RIGHT_SPLIT_DEFAULT_RATIO, windowWidth, leftSidebarInset)}
            rightSplitMin={rightBounds.min}
            rightSplitMax={rightBounds.max}
            onRightSplitWidthChange={handleRightSplitResize}
            onRightSplitWidthReset={handleRightSplitReset}
            onRightDraggingChange={setRightDragging}
          />
        </section> : <div className="empty-workspace" aria-label="Empty view">
          <div className="empty-workspace-card">
            <BrandMark size="lg" />
            <h2>Ready when you are</h2>
            <p>{snapshot.projects.length > 0 && !openProjects.size
              ? "All projects are closed. Reopen a project in Closed Projects or create a new one."
              : "Connect your machines and models, then create a project from any folder to start chatting with a Manager."}</p>
            <div className="form-actions">
              <button type="button" className="btn btn-primary" onClick={() => setNewProjectModal(true)}>Create Project &amp; Team</button>
              <button type="button" className="btn" onClick={() => openOnboarding()}>Open Setup guide</button>
            </div>
          </div>
        </div>}
      </main>}

      {connected && workspaceDialog === "palette" && <CommandPalette snapshot={snapshot} activeView={activeView}
        onDismiss={() => setWorkspaceDialog(null)}
        onSelectProject={openProjectHome}
        onSelectTarget={selectTarget}
        actions={{
          "new-project": () => setNewProjectModal(true),
          "new-task": newTaskManager && (() => setCreatingForManagerId(newTaskManager.id)),
          "settings-browser": openBrowserSettings,
          "browser-external": () => browserPreference.update({ mode: "external" }, notify),
          "browser-split": () => browserPreference.update({ mode: "built-in" }, notify),
          "theme-light": () => appearance.update({ preference: "light" }),
          "theme-dark": () => appearance.update({ preference: "dark" }),
          "theme-auto": () => appearance.update({ preference: "auto" }),
          settings: () => { setOpenProjectTeamRequest(null); setSettingsJump(null); setSettingsTab("overview"); setSettings({}); },
          roles: () => { setOpenProjectTeamRequest(null); navigateSettings({ tab: "roles" }); },
          "toggle-view": toggleView,
          "toggle-left": toggleSidebar,
          "toggle-right": mode === "session" && activeSession ? toggleRightSidebar : undefined,
          shortcuts: () => setWorkspaceDialog("shortcuts"),
          find: activeSession || settings || homeProject ? () => queueMicrotask(() => find.open()) : undefined,
        }}
      />}
      {connected && workspaceDialog === "shortcuts" && <ShortcutsModal mac={mac} onClose={() => setWorkspaceDialog(null)} />}
      {connected && onboardingOpen && <Onboarding
        client={client}
        snapshot={snapshot}
        step={onboardingStep}
        onStepChange={next => setOnboardingStep(next)}
        onClose={closeOnboarding}
        onCreateStart={() => setOnboardingManual(true)}
        onCreated={sessionId => {
          setOnboardingManual(false);
          setOnboardingDismissed(true);
          selectTarget({ id: sessionId, view: "chat", split: null, managerTerminal: false, focus: "composer" }, "created");
        }}
        verifications={verifications}
        onVerified={(key, result) => setVerifications(prev => ({ ...prev, [key]: result }))}
        roleDefaultModels={roleDefaultModels}
        api={desktop?.machines}
        routes={routes}
        desktopFiles={desktop?.files}
        onNotify={notify}
      />}

      {connected && newProjectModal && <NewProjectModal
        client={client}
        snapshot={snapshot}
        roleDefaultModels={roleDefaultModels}
        desktopFiles={desktop?.files}
        onCreated={sessionId => {
          setNewProjectModal(false);
          setOnboardingDismissed(true);
          selectTarget({ id: sessionId, view: "chat", split: null, managerTerminal: false, focus: "composer" }, "created");
        }}
        onClose={() => setNewProjectModal(false)}
        onNotify={notify}
        onGoToModels={() => {
          setNewProjectModal(false);
          setSettingsJump(null);
          setSettingsTab("machines");
          setSettings({});
        }}
      />}

      {connected && creatingManager && <NewTaskModal
        key={creatingManager.id}
        client={client}
        manager={creatingManager}
        snapshot={snapshot}
        onCreated={created => {
          setCreatingForManagerId(null);
          selectTarget({ id: created.id, projectId: creatingManager.projectId, view: "chat", split: null, managerTerminal: false, focus: "composer" }, "created");
        }}
        onCancel={() => setCreatingForManagerId(null)}
      />}

      {connected && editingProject && <EditProjectModal key={"settings:" + editingProject.id} client={client} project={editingProject} repoEdit={treeEditor.repoEdit}
        snapshot={snapshot} roleDefaultModels={roleDefaultModels} onNotify={notify}
        onProjectAction={onProjectAction} projectBusy={projectBusy}
        desktopFiles={desktop?.files} onClose={() => setTreeEditor(null)} />}
      {connected && projectDialog}
      {connected && renamingTask && <RenameTaskModal key={renamingTask.id} client={client} session={renamingTask}
        onClose={() => setTreeEditor(null)} />}

    </div>
    {toastStack}
  </OverlayGuardContext.Provider></FindContext.Provider>;
}
