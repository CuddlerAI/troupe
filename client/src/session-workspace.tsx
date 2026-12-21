import { useId, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore, type CSSProperties, type ReactNode, type RefObject } from "react";
import { requiredText, useFormValidation } from "./form-validation";
import { Icon } from "./icons";
import { BrandMark } from "./brand-mark";
import { ContextMenu, type ContextMenuEntry } from "./context-menu";
import { sessionActions } from "./session-actions";
import { useConfirmDialog } from "./confirm-dialog";
import { ArchiveSummaryBar } from "./archive-record";
import { ArchiveProgressView } from "./archive-progress";
import { archiveSteps } from "./archive-steps";
import { parseBoardRev, type BoardSessionDetail, type BoardSummaryRecord } from "./board-sync";
import type { CatchUpItem } from "./catch-up";
import { CatchUpBar } from "./catch-up-bar";
import { TaskClosureStrip } from "./task-closure-strip";
import { ChatExecCard } from "./chat-exec-card";
import { useCatchUp } from "./use-catch-up";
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
  Pane,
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
import { appendFileMention, setDraftQuote } from "./conversation-drafts";
import { normalizeQueuedMessages } from "./composer-queue-data";
import { ConversationDropArea, ConversationInput, type ManagerStatus, type UnsentMessage } from "./conversation-input";
import { localConversationSuggestions } from "./conversation-suggestion-data";
import { useEscapeHandler } from "./escape-stack";
import { renderImportLinkNotice } from "./import-links";
import type { DesktopFiles } from "./import-wizard";
import { leaves } from "./layout";
import type { MachineApi } from "./machine-api";
import { useControlMachineId } from "./machine-label";
import { MachineSleepWarning } from "./machine-sleep-warning";
import { useMachineRoutes } from "./machine-routes";
import { SessionCollectorApprovals } from "./collector-approvals";
import { ProjectHome } from "./project-home";
import { useProjectActions } from "./project-actions";
import { closedManagerIds, isManagerStarting } from "./project-sessions";
import { HandoffProgress, ProfileSwitcher } from "./profile-switcher";
import { buildModelOptions, formatModelOptionText, profileMachine, profileToOption, type ModelVerification } from "./model-spec";
import { focusOfflineMove, OfflineMachineBanner } from "./offline-machine-banner";
import { Onboarding } from "./onboarding";
import { OverlayGuardContext } from "./overlay-guard";
import { CommandPalette } from "./command-palette";
import { ShortcutsModal } from "./shortcuts-modal";
import type { DesktopUpdaterApi } from "./desktop-updater-api";
import { hasCommandModifier, isMacPlatform, isViewShortcut, shortcutLabels, workspaceDialogShortcut, type WorkspaceDialog } from "./shortcut-keys";
import { ModalDialog } from "./modal-dialog";
import { useToastStack, type Notify } from "./toast-stack";
import { activityLabel } from "./pane-activity";
import { isPaneRunning, isReadyToArchive } from "./sidebar-progress";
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
import { EditProjectModal, RenameTaskModal } from "./project-task-modals";
import { canRenderSplitTarget, RightSplitPane, type InspectorTab } from "./right-split";
import { RightSidebarBar } from "./right-sidebar-bar";
import { rightSidebarShortcut, type RightSidebarTabId } from "./right-sidebar-tabs";
import type { BrowserShortcut } from "./browser-api";
import { SettingsView, type SettingsTab } from "./settings-view";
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
  resolveSessionTeam,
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

function managerStatus(session: Session, worktree?: Worktree): ManagerStatus {
  const { managerState: state, managerTerminal, conversationState } = session;
  const progress = worktree?.archiveProgress;
  if (progress?.status === "running") return {
    text: session.phase === "abandoning" ? "Abandoning task" : "Archiving task",
    detail: archiveSteps[progress.step], canSend: false,
  };
  if (progress?.status === "blocked" && archiving(progress)) return {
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
  return teams.filter(team => !team.projectId || team.projectId === projectId).map(team =>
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
      const data = new FormData(form);
      void run(async () => {
        const session = await client.createSession({
          managerId: manager.id, name: name.trim(), teamId: String(data.get("teamId")) || null,
        });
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
          <option value="">Manager default Team</option>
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
  initialTemplate,
  roleDefaultModels,
  desktopFiles,
  onCreated,
  onClose,
  onNotify,
  onGoToModels,
}: {
  client: ControlClient;
  snapshot: Snapshot;
  initialTemplate?: Team;
  roleDefaultModels: Record<string, string>;
  desktopFiles?: DesktopFiles;
  onCreated(sessionId: string): void;
  onClose(): void;
  onNotify: Notify;
  onGoToModels(): void;
}) {
  const formId = useId();
  const [draft, setDraft] = useState<ProjectDraftState>(() => initialProjectDraft(snapshot, initialTemplate, roleDefaultModels));
  const [busy, setBusy] = useState(false);

  const controlMachineId = useControlMachineId(client);
  const { manager, machineId } = projectTarget(snapshot, draft, controlMachineId);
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
      <button type="submit" form={formId} className="btn btn-primary" disabled={busy}>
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
  const firstPr = worktree?.deliveryBranches[0] ?? archive?.prs[0];
  if (firstPr) {
    return {
      kind: "browser",
      url: firstPr.prUrl,
      title: firstPr.branch,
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
  entries,
  storage,
  unsent,
  terminals,
  projectTerminals,
  managerTerminals,
  navigation,
  onNavigated,
  activeView,
  hasBoard,
  onSelectView,
  onOpenProject,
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
  entries?: ConversationEntry[];
  storage?: WorkspaceStorage;
  unsent?: UnsentMessage;
  terminals?: Terminals;
  projectTerminals: ProjectTerminalStore;
  managerTerminals?: Terminals;
  navigation: SessionTarget | null;
  onNavigated(): void;
  activeView: SessionView;
  hasBoard: boolean;
  onSelectView(view: SessionView, focus?: "composer"): void;
  onOpenProject(id: string): void;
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
  const progress = archived ? undefined : worktree?.archiveProgress;
  const archiveFrozen = !!progress && archiving(progress);
  const frozen = isSessionFrozen(session, worktree);
  const active = !!worktree && !frozen;
  const resolvedDraftTeam = resolveSessionTeam(snapshot, session);
  const scroll = useRef<HTMLElement>(null);
  const atEnd = useRef(true);
  const lastScroll = useRef({ top: 0, height: 0, viewport: 0 });
  const scrollInputUntil = useRef(0);
  const [leftAt, setLeftAt] = useState<{ message?: string } | null>(null);
  const replying = session.conversationState.kind === "replying";
  const fallbackReason = session.conversationState.kind === "terminalFallback" ? session.conversationState.reason : undefined;
  useEffect(() => {
    if (!session.managerTerminal) setTerminalOpened(false);
  }, [session.managerTerminal]);
  const terminal = session.managerTerminal && (terminalOpened || fallbackReason !== undefined) ? session.managerTerminal : undefined;
  const chatVisible = connected && activeView === "chat" && !terminal;
  const { items, steps, compacting } = useMemo(
    () => conversationFlow(entries ?? [], replying, session.replyStartedAt),
    [entries, replying, session.replyStartedAt],
  );
  const arrived = entries ?? [];
  const lastMessage = items.filter(item => "entry" in item).at(-1)?.key;
  const unanswered = unansweredEntries(arrived);
  const authBlock = !isSessionFrozen(session, worktree) && session.managerState.kind === "known"
    && session.managerState.activity.kind === "blocked" && session.managerState.activity.reason === "auth"
    ? session.managerState.activity : undefined;
  const recovery = session.phase !== "archived" && !archiveFrozen
    && session.managerState.kind === "known" && session.managerState.activity.kind === "blocked"
    ? session.managerState.activity.actions.find(action => action === "resume" || action === "relaunch") : undefined;

  const status = managerStatus(session, worktree);
  const replyToEntry = useCallback((quote: ConversationQuote) => {
    setDraftQuote(session.id, quote);
    stage.current?.querySelector<HTMLTextAreaElement>("[data-manager-input]")?.focus();
  }, [session.id, stage]);
  const onQuote = chatVisible && status.canSend && !archived && !archiveFrozen && !unsent?.sending ? replyToEntry : undefined;
  const onMention = connected && status.canSend && !isSessionFrozen(session, worktree) && !unsent?.sending
    ? (path: string) => {
      appendFileMention(session.id, path);
      onSelectView("chat", "composer");
    } : undefined;
  const queuedMessages = useMemo(() => normalizeQueuedMessages(session.queuedMessages), [session.queuedMessages]);
  const send = session.phase !== "archived" && status.canSend
    ? (text: string) => void run(() => client.call("conversation.send", { sessionId: session.id, text })) : undefined;

  const onSendQuickPrompt = connected && !frozen && status.canSend
    ? async (text: string) => { await client.call("conversation.send", { sessionId: session.id, text }); }
    : undefined;

  function syncScroll(view: HTMLElement, top?: number) {
    if (top !== undefined) view.scrollTop = top;
    lastScroll.current = { top: view.scrollTop, height: view.scrollHeight, viewport: view.clientHeight };
  }

  function markScrollInput(event: { target: EventTarget }) {
    if (!chatVisible || (event.target instanceof window.Element && event.target.closest(".step-list"))) return;
    scrollInputUntil.current = performance.now() + 350;
  }

  function userScrollPending(view: HTMLElement) {
    return performance.now() < scrollInputUntil.current && view.scrollTop !== lastScroll.current.top;
  }

  useLayoutEffect(() => {
    const view = scroll.current;
    if (!view || !chatVisible) {
      scrollInputUntil.current = 0;
      setLeftAt(null);
      return;
    }
    if (userScrollPending(view)) return;
    syncScroll(view, atEnd.current ? view.scrollHeight : lastScroll.current.top);
    if (!atEnd.current) setLeftAt(previous => previous ?? { message: lastMessage });
  }, [entries, replying, chatVisible, recovery, lastMessage]);

  useLayoutEffect(() => {
    const view = scroll.current;
    const content = view?.firstElementChild;
    if (!view || !content || !chatVisible || !window.ResizeObserver) return;
    const observer = new window.ResizeObserver(() => {
      if (userScrollPending(view)) return;
      if (!atEnd.current && view.scrollHeight - view.clientHeight - view.scrollTop <= 64) {
        atEnd.current = true;
        setLeftAt(null);
      }
      syncScroll(view, atEnd.current ? view.scrollHeight : undefined);
    });
    observer.observe(view);
    observer.observe(content);
    return () => observer.disconnect();
  }, [chatVisible]);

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
    const followResize = !nearEnd && atEnd.current && resized && performance.now() >= scrollInputUntil.current;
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
  const modelOptions = buildModelOptions(snapshot, controlMachineId, project?.config.primaryMachineId);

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
                ?? latestStore.teams.find(team => team.id === latestSession.teamId)?.config.name;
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

  async function handleSwitchManagerModel(targetProfileId: string) {
    if (!manager || switchingModel || status.starting) return;
    setSwitchingModel(true);
    setSwitchError("");
    try {
      await client.call("cliProfile.switch", { target: { kind: "manager", sessionId: session.id }, profileId: targetProfileId });
      const chosen = modelOptions.find(o => o.id === targetProfileId);
      onNotify(chosen ? `Manager switched to ${formatModelOptionText(chosen)}` : "Updated Manager model", "success");
    } catch (err) {
      setSwitchError(err instanceof Error ? err.message : String(err));
    } finally {
      setSwitchingModel(false);
    }
  }

  const rightSplitVisible = canRenderSplitTarget(snapshot, session, splitTarget);
  const archiveSplitOpen = rightSplitVisible && splitTarget?.kind === "archive";
  const toggleArchive = () => onSelectSplit(archiveSplitOpen ? null : { kind: "archive" });
  const activeTab = rightSplitVisible && splitTarget ? tabForSplit(splitTarget) : null;
  const closing = progress?.status === "running" || progress?.status === "blocked" || session.phase === "abandoning";
  const showClosureStrip = chatVisible && !archived && !closing && (draft || hasBoard || !!worktree);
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
    const showingTerminal = activeView === "chat" && !!terminal;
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
  const header = <header className="topbar session-topbar">
    <div className="topbar-left">
      {sidebarToggle}
      <div className="topbar-crumb">
        {project?.closed ? <strong className="topbar-project closed-project-crumb" title={`${project.config.name} · Closed project`}>
          <span className="closed-project-name">{project.config.name}</span>
          <span className="closed-project-label">Closed</span>
        </strong> : project ? <button type="button" className="topbar-project" title={project.config.name} onClick={() => onOpenProject(project.id)}>
          {project.config.name}
        </button> : <strong className="topbar-project">{manager?.config.name ?? "Troupe"}</strong>}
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
      {managerMachineId && <ProfileSwitcher client={client} owner="Manager" target={{ kind: "manager", sessionId: session.id }}
        machineId={managerMachineId} fallbackMachineId={project?.config.primaryMachineId} machines={snapshot.machines}
        profiles={snapshot.cliProfiles} current={activeManagerProfileId} manual={!!session.manualProfileId} disabled={frozen || status.starting} />}
      {!showClosureStrip && (archived ? <span className="badge">{phaseLabels.archived}</span>
        : progress?.status === "blocked" ? <span className="badge badge-amber">Archive paused</span>
        : progress?.status === "running" ? <span className="badge badge-blue">{session.phase === "abandoning" ? "Abandoning" : "Archiving"}</span>
        : readyToArchive ? <span className="badge badge-green">Delivered</span>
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
    <div className="stage-split" data-active-view={activeView}>
      {!connected ? null : activeView === "board" ? <TaskBoardView
        client={client}
        snapshot={snapshot}
        session={session}
        manager={manager}
        project={project}
        worktree={worktree}
        archive={archive}
        entries={arrived}
        summary={boardSummary}
        detail={boardDetail}
        canSendPrompt={!!onSendQuickPrompt}
        draftTeamBusy={draftTeamBusy}
        draftTeamError={draftTeamError}
        onChangeDraftTeam={teamId => void handleChangeDraftTeam(teamId)}
        onOpenChat={() => onSelectView("chat", "composer")}
        onOpenArchive={onOpenArchive}
        onOpenRole={onOpenRole}
        onOpenLink={onOpenLink}
        onSendQuickPrompt={onSendQuickPrompt && (async text => {
          await onSendQuickPrompt(text);
          onSelectView("chat", "composer");
        })}
        onReloadBoard={() => void client.loadBoard(session.id, { force: true })}
        onLoadOlderEvents={() => void client.loadOlderBoardEvents(session.id)}
      /> : <ConversationDropArea client={client} sessionId={session.id} enabled={!!send && !unsent?.sending}>
        <fieldset disabled={busy} className="session-body">
          {showClosureStrip && <TaskClosureStrip session={session} info={info} summary={closureSummary}
            onOpenBoard={hasBoard ? () => onSelectView("board") : undefined}
            viewShortcut={viewShortcut} onOpenLink={onOpenLink} onOpenRole={onOpenRole}
            onArchive={active && readyToArchive ? () => actions.archiveTask(worktree.id, onNotify) : undefined}
            onArchiveDraft={actions.archiveDraft}
            onReply={status.canSend && !frozen ? () => stage.current?.querySelector<HTMLElement>("[data-manager-input]")?.focus() : undefined}>
            {draft && manager && <label className="draft-controls"><span>Draft Team</span>
              <select className="input" aria-label="Draft Team" value={resolvedDraftTeam.effectiveTeamId} disabled={draftTeamBusy}
                onChange={event => void handleChangeDraftTeam(event.currentTarget.value)}>
                {resolvedDraftTeam.isMissing && <option value={resolvedDraftTeam.effectiveTeamId}>Deleted Team ({resolvedDraftTeam.effectiveTeamId})</option>}
                <ProjectTeams teams={snapshot.teams} projectId={manager.projectId} />
              </select>
            </label>}
          </TaskClosureStrip>}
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

          <section className={terminal ? "conversation-scroll showing-terminal" : "conversation-scroll"} aria-label="Manager conversation" ref={scroll}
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
            /> : <div className="chat-inner">
              {draft && !replying && arrived.length === 0 && <p className="conversation-empty">Tell Manager what you want to work on.</p>}
              {items.map(item => {
                if ("steps" in item) return <FlowSteps key={item.key} steps={item.steps} />;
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
                  onQuote={onQuote}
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
                />;
              })}
              {project && !archived && <SessionCollectorApprovals client={client} projectId={project.id} sessionId={session.id} />}
              {recovery && !(authBlock && !session.managerTerminal) && <div className="manager-relaunch">
                <button type="button" className="btn btn-primary btn-sm"
                  onClick={() => void run(() => client.call(recovery === "resume" ? "session.resume" : "session.relaunch", { id: session.id }))}>
                  {recovery === "resume" ? "Resume conversation" : "Relaunch Manager"}
                </button>
              </div>}
              {replying && !archived && <ReplyProgress key={session.replyStartedAt ?? session.id} terminal={session.managerTerminal?.hcTerminalId}
                sessionId={session.id} read={readManagerTerminal} steps={steps} compacting={compacting}
                replyStartedAt={session.replyStartedAt ?? observedReplyStart} />}
            </div>}
          </section>
          <SelectionQuote scroll={scroll} onQuote={overlayCount === 0 ? onQuote : undefined} />
        </fieldset>

        {chatVisible && leftAt && <div className="jump-dock">
          <button type="button" className="jump-to-latest" onMouseDown={event => event.preventDefault()} onClick={jumpToLatest}>
            <svg aria-hidden="true" width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.6"
              strokeLinecap="round" strokeLinejoin="round"><path d="M8 2.5v10M3.5 8.5 8 13l4.5-4.5" /></svg>
            Jump to latest{replying ? <span> · Replying</span> : lastMessage !== leftAt.message && <span> · New messages</span>}
          </button>
        </div>}
        {(error || switchError || draftTeamError) && <p role="alert" className="inline-alert">{error || switchError || draftTeamError}</p>}

        {session.phase !== "archived" && <ConversationInput
          client={client}
          sessionId={session.id}
          entries={entries}
          storage={storage}
          active={chatVisible && overlayCount === 0}
          unsent={unsent}
          replying={replying}
          mac={mac}
          queuedMessages={queuedMessages}
          queuePaused={session.queuePaused === true}
          contextUsage={session.contextUsage}
          quotaLimit={session.quotaLimit}
          onOpenManagerTerminal={session.managerTerminal ? () => setTerminalOpened(true) : undefined}
          onInterrupt={() => client.call("conversation.interrupt", { sessionId: session.id })}
          status={status}
          frozen={archiveFrozen}
          placeholder={archiveFrozen ? progress?.status === "blocked"
            ? "Archive paused — resolve the blocker above, then click Retry archive." : "Archiving in progress..." : undefined}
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

  return <>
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
            overlayCount={overlayCount}
            isDraggingSplit={isDraggingSplit}
          />
        </div>
      </aside>
    </>}
  </>;
}

const SETUP_CHECKLIST_DISMISSED_KEY = "troupe.setupChecklistDismissed";

export function SessionWorkspace({
  client,
  snapshot,
  conversations,
  unsentMessages,
  readTerminal,
  readManagerTerminal,
  terminals,
  projectTerminals,
  managerTerminals,
  initialSessionId,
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
  conversations: Record<string, ConversationEntry[]>;
  unsentMessages: Record<string, UnsentMessage>;
  readTerminal: ReadTerminal;
  readManagerTerminal: ReadManagerTerminal;
  terminals?: Terminals;
  projectTerminals?: Terminals;
  managerTerminals?: Terminals;
  initialSessionId?: string | null;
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
  const [settings, setSettings] = useState<{ editRoleId?: string } | null>(null);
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
  const [settingsTab, setSettingsTab] = useState<SettingsTab>("machines");
  const [selected, setSelected] = useState<{ kind: "session"; id: string | null } | { kind: "project" | "closedArchive"; id: string }>({
    kind: "session", id: initialSessionId ?? null,
  });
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
  const [newProjectModal, setNewProjectModal] = useState<{ open: boolean; template?: Team }>({ open: false });
  const [creatingForManagerId, setCreatingForManagerId] = useState<string | null>(null);
  const [treeEditor, setTreeEditor] = useState<{ kind: "project" | "task"; id: string } | null>(null);
  const [verifications, setVerifications] = useState<Record<string, ModelVerification>>({});
  const [roleDefaultModels, setRoleDefaultModels] = useState<Record<string, string>>(() => loadRoleDefaults(storage));
  const { notify, toastStack } = useToastStack();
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

  const catchUp = useCatchUp(client, snapshot);
  const connected = status === "connected";
  const closedManagers = closedManagerIds(snapshot);
  const candidate = snapshot.sessions.find(item => item.id === selected.id);
  const inClosedProject = candidate && closedManagers.has(candidate.managerId);
  const selectedSession = !inClosedProject || (selected.kind === "closedArchive" && candidate.phase === "archived")
    ? candidate : undefined;
  if (connected && ((selected.kind === "project" && !homeProject)
    || (selected.kind === "session" && inClosedProject)
    || (selected.kind === "closedArchive" && !selectedSession))) {
    setSelected({ kind: "session", id: null });
  } else if (connected && selected.kind === "closedArchive" && selectedSession && !inClosedProject) {
    setSelected({ kind: "session", id: selectedSession.id });
  }
  const activeSession = homeProject ? undefined : selectedSession
    ?? snapshot.sessions.find(item => item.phase !== "archived" && !closedManagers.has(item.managerId))
    ?? snapshot.sessions.find(item => !closedManagers.has(item.managerId));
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
  const rememberBrowserTab = useCallback((tabId: string, url: string) => {
    if (!activeSessionId || selectedSplit?.kind !== "browser") return;
    setLastBrowserSplitBySession(previous => previous[activeSessionId]?.tabId === tabId && previous[activeSessionId].url === url
      ? previous : { ...previous, [activeSessionId]: { ...selectedSplit, relatedLinks: undefined, tabId, url } });
  }, [activeSessionId, selectedSplit]);
  const activeSessionPhase = activeSession?.phase;
  const activeHasTeam = activeSessionInfo?.hasTeam;
  useEffect(() => {
    if (!activeSessionId || activeSessionPhase === "archived") return;
    if (activeHasTeam === false && viewBySession[activeSessionId] === "board") {
      setViewBySession(prev => (prev[activeSessionId] === "board" ? { ...prev, [activeSessionId]: "chat" } : prev));
    }
  }, [activeSessionId, activeSessionPhase, activeHasTeam, viewBySession]);
  const owner = snapshot.managers.find(item => item.id === activeSession?.managerId);
  const activeProject = snapshot.projects.find(item => item.id === owner?.projectId);
  const openProjects = useMemo(() => new Set(snapshot.projects.filter(project => !project.closed).map(project => project.id)), [snapshot.projects]);
  const availableManagers = snapshot.managers.filter(manager => openProjects.has(manager.projectId));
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
    && !newProjectModal.open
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

  useEscapeHandler(mode === "settings", () => setSettings(null));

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
        setSettings(prev => prev ? null : {});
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
    if (!closed) storage?.setItem("troupe.selectedSession", target.id);
    setSelected({ kind: closed ? "closedArchive" : "session", id: target.id });
    if (target.view !== undefined) {
      const resolvedView: SessionView = target.view === "board" && targetSession && targetSession.phase !== "archived" && !targetHasTeam
        ? "chat"
        : target.view;
      setViewBySession(prev => ({ ...prev, [target.id]: resolvedView }));
    }
    const paneTarget = target.split?.kind === "instance" || target.split?.kind === "role-grid" || target.split?.kind === "idle-role";
    if (source === "created" || (source === "external" && (target.view || paneTarget))) {
      revealSession(target.id, target.projectId, source === "created" || paneTarget);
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
    setSettings(null);
  }

  function openCatchUpItem(item: CatchUpItem, terminalPane?: Pane) {
    catchUp.markReviewed(item.id);
    const session = snapshot.sessions.find(candidate => candidate.id === item.sessionId);
    if (!session) return notify("This task is no longer available.", "error");
    const pane = terminalPane ?? (item.paneId && snapshot.panes.find(candidate => candidate.id === item.paneId &&
      candidate.sessionId === session.id && candidate.state.kind !== "closed"));
    selectTarget(pane
      ? { id: session.id, split: { kind: "instance", paneId: pane.id }, inspectorTab: "terminal", focus: "terminal" }
      : { id: session.id, view: "chat", split: null, managerTerminal: false });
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

  function openOnboarding(step?: 1 | 2) {
    const next = step ?? (snapshot.cliProfiles.length === 0 ? 1 : snapshot.projects.length === 0 ? 2 : 1);
    setOnboardingStep(next);
    setOnboardingManual(true);
  }

  const connectionScreen = !connected && <ConnectionShell>
    <ConnectionStatus status={status} detail={detail} onNotify={notify} updater={updater} {...controlUpdates} />
  </ConnectionShell>;
  if (!connected && (effectiveSplitTarget?.kind !== "browser" || mode === "settings")) return <>{connectionScreen}{toastStack}</>;

  const importNotice = renderImportLinkNotice(snapshot, importLinksProblem);
  const round = catchUp.round?.mode === "dismissed" ? null : catchUp.round;
  const notices = <>
    {connected && round && <CatchUpBar {...round} client={client} snapshot={snapshot} onModeChange={catchUp.setMode} onSelect={openCatchUpItem} />}
    {importNotice}
  </>;
  const sidebarToggle = <SidebarToggle collapsed={sidebarCollapsed} mac={mac} onToggle={toggleSidebar} />;
  const shellStyle = {
    "--split-resizer-width": `${SPLIT_RESIZER_WIDTH}px`,
    "--sidebar-width": `${effectiveSidebarWidth}px`,
  } as CSSProperties;

  return <OverlayGuardContext.Provider value={overlayGuard}>
    {connectionScreen}
    <div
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
        onSettingsTab={setSettingsTab}
        onEnterSettings={() => {
          setOnboardingManual(false);
          setSettings({});
        }}
        onExitSettings={() => setSettings(null)}
        selectedProjectId={homeProject?.id}
        onSelectProject={id => setSelected({ kind: "project", id })}
        selectedSessionId={activeSession?.id}
        expandSessionRequest={expandSessionRequest}
        splitTarget={effectiveSplitTarget}
        onSelectTarget={target => selectTarget(target, "sidebar")}
        onProjectAction={onProjectAction}
        projectBusy={projectBusy}
        onOpenNewProject={() => setNewProjectModal({ open: true })}
        onCreateSession={managerId => setCreatingForManagerId(managerId)}
        onEditProject={project => setTreeEditor({ kind: "project", id: project.id })}
        onRenameTask={session => setTreeEditor({ kind: "task", id: session.id })}
        onNotify={notify}
        checklistDismissed={checklistDismissed}
        onDismissChecklist={dismissChecklist}
        onOpenOnboarding={() => openOnboarding()}
        onReopenCatchUp={catchUp.reopen}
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
        initialRoleId={settings?.editRoleId}
        verifications={verifications}
        onVerified={(key, result) => setVerifications(prev => ({ ...prev, [key]: result }))}
        roleDefaultModels={roleDefaultModels}
        onRoleDefaultModelChange={updateRoleDefaultModel}
        onUseTemplate={template => {
          setSettings(null);
          setNewProjectModal({ open: true, template });
        }}
        importLinksProblem={importLinksProblem}
        desktop={desktop}
        routes={routes}
        onNotify={notify}
      /> : homeProject ? <ProjectHome key={homeProject.id} client={client} project={homeProject} snapshot={snapshot}
        roleDefaultModels={roleDefaultModels} sidebarToggle={sidebarCollapsed && sidebarToggle} notices={notices}
        openSession={id => selectTarget({ id, projectId: homeProject.id, view: "chat", split: null, managerTerminal: false, focus: "composer" })} /> : <main className="main">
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
            entries={conversations[activeSession.id]}
            unsent={unsentMessages[activeSession.id]}
            terminals={terminals}
            projectTerminals={projectShells}
            managerTerminals={managerTerminals}
            navigation={navigation}
            onNavigated={() => setNavigation(null)}
            activeView={activeView}
            hasBoard={hasBoard}
            onSelectView={handleSelectViewForActive}
            onOpenProject={id => setSelected({ kind: "project", id })}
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
            onOpenModels={() => { setSettingsTab("machines"); setSettings({}); }}
            onEditRole={roleId => {
              setSettingsTab("templates");
              setSettings({ editRoleId: roleId });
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
              <button type="button" className="btn btn-primary" onClick={() => setNewProjectModal({ open: true })}>Create Project &amp; Team</button>
              <button type="button" className="btn" onClick={() => openOnboarding()}>Open Setup guide</button>
            </div>
          </div>
        </div>}
      </main>}

      {connected && workspaceDialog === "palette" && <CommandPalette snapshot={snapshot} activeView={activeView}
        onDismiss={() => setWorkspaceDialog(null)}
        onSelectProject={id => { setSettings(null); setSelected({ kind: "project", id }); }}
        onSelectTarget={selectTarget}
        actions={{
          "new-project": () => setNewProjectModal({ open: true }),
          "new-task": newTaskManager && (() => setCreatingForManagerId(newTaskManager.id)),
          settings: () => setSettings({}),
          "toggle-view": toggleView,
          "toggle-left": toggleSidebar,
          "toggle-right": mode === "session" && activeSession ? toggleRightSidebar : undefined,
          shortcuts: () => setWorkspaceDialog("shortcuts"),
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

      {connected && newProjectModal.open && <NewProjectModal
        key={newProjectModal.template?.id ?? "blank"}
        client={client}
        snapshot={snapshot}
        initialTemplate={newProjectModal.template}
        roleDefaultModels={roleDefaultModels}
        desktopFiles={desktop?.files}
        onCreated={sessionId => {
          setNewProjectModal({ open: false });
          setOnboardingDismissed(true);
          selectTarget({ id: sessionId, view: "chat", split: null, managerTerminal: false, focus: "composer" }, "created");
        }}
        onClose={() => setNewProjectModal({ open: false })}
        onNotify={notify}
        onGoToModels={() => {
          setNewProjectModal({ open: false });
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

      {connected && editingProject && <EditProjectModal key={editingProject.id} client={client} project={editingProject}
        snapshot={snapshot} roleDefaultModels={roleDefaultModels} onNotify={notify}
        onProjectAction={onProjectAction} projectBusy={projectBusy}
        desktopFiles={desktop?.files} onClose={() => setTreeEditor(null)} />}
      {connected && projectDialog}
      {connected && renamingTask && <RenameTaskModal key={renamingTask.id} client={client} session={renamingTask}
        onClose={() => setTreeEditor(null)} />}

    </div>
    {toastStack}
  </OverlayGuardContext.Provider>;
}
