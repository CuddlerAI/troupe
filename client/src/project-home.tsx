import { useCallback, useId, useMemo, useRef, useState, useSyncExternalStore, type ReactNode, type RefObject } from "react";
import type { ControlClient } from "./control-client";
import { CollectorApprovals } from "./collector-approvals";
import { useConfirmDialog } from "./confirm-dialog";
import { ContextMenu, type ContextMenuEntry } from "./context-menu";
import { editMessage } from "./conversation-drafts";
import { useEscapeHandler } from "./escape-stack";
import { gitBranchError, useFormValidation } from "./form-validation";
import type { BoardChangeKind, BoardHistoryEntry, Project, ProjectBoardState, Snapshot } from "./generated/contract";
import { Icon } from "./icons";
import { findMachine, machineLabel, useControlMachineId } from "./machine-label";
import { getTopModalDialog, subscribeModalDialogs } from "./modal-dialog";
import { buildModelOptions } from "./model-spec";
import { useOverlayPresence } from "./overlay-guard";
import { ProjectBoardStore } from "./project-board-store";
import { ProjectHomeTeam, type TeamDraft } from "./project-home-team";
import type { RepoConfigEdit } from "./repo-config";
import { RepoCommandApprovals, RepoConfigMigration, RepoConfigStatus } from "./repo-config-ui";
import type { Notify } from "./toast-stack";
import { useRequest } from "./use-request";
import { WidgetCanvas } from "./widget-canvas";
import { WidgetLibrary } from "./widget-library";

type Editor = { kind: "branch"; value: string; revision: number } | ({ kind: "team" } & TeamDraft);

const HISTORY_BADGES: Record<BoardChangeKind, { label: string; className: string }> = {
  layout: { label: "Layout", className: "badge" },
  branch: { label: "Branch", className: "badge badge-cyan" },
  team: { label: "Team", className: "badge badge-violet" },
};

function boardHistory(board: ProjectBoardState): BoardHistoryEntry[] {
  if (board.history) return board.history;
  if (!board.undoDepth) return [];
  return Array.from({ length: board.undoDepth }, (_, index) => ({
    revision: Math.max(1, board.revision - index),
    kind: "layout" as const,
    label: "Project configuration changed",
  }));
}

function formatRelativeTime(createdAt: number, now = Date.now()) {
  const diff = Math.max(0, now - createdAt);
  if (diff < 60_000) return "Just now";
  const minutes = Math.floor(diff / 60_000);
  if (minutes < 60) return `${minutes}m ago`;
  const hours = Math.floor(minutes / 60);
  if (hours < 24) return `${hours}h ago`;
  return `${Math.floor(hours / 24)}d ago`;
}

function affectedConfigScopes(entries: readonly BoardHistoryEntry[]): string[] {
  const scopes: string[] = [];
  if (entries.some(entry => entry.kind === "branch")) scopes.push("integration branch");
  if (entries.some(entry => entry.kind === "team")) scopes.push("Team");
  return scopes;
}

type HistoryTrigger = "pill" | "history";

const UNDO_BLOCKING_OVERLAYS = [
  "dialog[open]",
  '[role="dialog"]:not(dialog):not([hidden])',
  '[role="alertdialog"]:not(dialog):not([hidden])',
  '[role="menu"]',
  '[role="listbox"]',
  ".context-menu",
  ".control-menu",
  ".combo-popover",
  ".widget-target",
].join(", ");

function isEditableTarget(target: EventTarget | null) {
  if (!(target instanceof window.HTMLElement)) return false;
  if (target.closest(".xterm, dialog[open]")) return true;
  if (target.isContentEditable) return true;
  return target.tagName === "INPUT" || target.tagName === "TEXTAREA" || target.tagName === "SELECT";
}

function AnchoredPopover({
  anchorRef,
  fallbackAnchorRef,
  exemptRefs,
  align,
  preferredWidth,
  preferredHeight,
  className,
  label,
  canDismiss = true,
  focusOnOpen = false,
  onDismiss,
  children,
}: {
  anchorRef: RefObject<HTMLElement | null>;
  fallbackAnchorRef?: RefObject<HTMLElement | null>;
  exemptRefs?: readonly RefObject<HTMLElement | null>[];
  align: "left" | "right";
  preferredWidth: number;
  preferredHeight: number;
  className: string;
  label: string;
  canDismiss?: boolean;
  focusOnOpen?: boolean;
  onDismiss(): void;
  children: ReactNode;
}) {
  const dismissRef = useRef(onDismiss);
  dismissRef.current = onDismiss;
  const canDismissRef = useRef(canDismiss);
  canDismissRef.current = canDismiss;
  const fallbackRef = useRef(fallbackAnchorRef);
  fallbackRef.current = fallbackAnchorRef;
  const exemptRef = useRef(exemptRefs);
  exemptRef.current = exemptRefs;

  useEscapeHandler(true, () => {
    if (canDismissRef.current) dismissRef.current();
  });
  useOverlayPresence(true);

  const bindPopover = useCallback((node: HTMLDivElement | null) => {
    if (!node) return;
    const place = () => {
      const primary = anchorRef.current;
      const fallback = fallbackRef.current?.current ?? null;
      const anchor = primary?.isConnected ? primary : (fallback?.isConnected ? fallback : null);
      const pad = 12;
      const minTop = 44;
      const width = node.offsetWidth || preferredWidth;
      const height = node.offsetHeight || preferredHeight;
      if (anchor) {
        const rect = anchor.getBoundingClientRect();
        const desiredLeft = align === "right" ? rect.right - width : rect.left;
        const left = Math.max(pad, Math.min(desiredLeft, window.innerWidth - width - pad));
        const below = rect.bottom + 6;
        const maxTop = Math.max(minTop, window.innerHeight - height - pad);
        const top = Math.max(minTop, Math.min(below, maxTop));
        node.style.left = `${left}px`;
        node.style.top = `${top}px`;
        node.style.maxHeight = `${Math.max(120, window.innerHeight - top - pad)}px`;
      } else {
        node.style.left = `${pad}px`;
        node.style.top = `${minTop}px`;
        node.style.maxHeight = `${Math.max(120, window.innerHeight - minTop - pad)}px`;
      }
    };
    place();
    if (focusOnOpen) node.focus({ preventScroll: true });
    const onOutside = (event: PointerEvent) => {
      if (!canDismissRef.current) return;
      const target = event.target;
      if (!(target instanceof window.Node)) return;
      if (node.contains(target) || anchorRef.current?.contains(target)) return;
      if (exemptRef.current?.some(ref => ref.current?.contains(target))) return;
      const element = target instanceof window.Element ? target : target.parentElement;
      if (element?.closest("dialog[open]")) return;
      dismissRef.current();
    };
    document.addEventListener("pointerdown", onOutside, true);
    window.addEventListener("resize", place);
    window.addEventListener("scroll", place, true);
    return () => {
      document.removeEventListener("pointerdown", onOutside, true);
      window.removeEventListener("resize", place);
      window.removeEventListener("scroll", place, true);
    };
  }, [align, anchorRef, focusOnOpen, preferredHeight, preferredWidth]);

  return <div ref={bindPopover} className={`home-popover ${className}`} role="dialog" aria-label={label} tabIndex={-1}>
    {children}
  </div>;
}

function BranchEditor({ value, saving, change, clearError, save, cancel }: {
  value: string;
  saving: boolean;
  change(value: string): void;
  clearError(): void;
  save(): void;
  cancel(): void;
}) {
  const id = useId();
  const validation = useFormValidation({ branch: gitBranchError(value) });
  return <form className="home-branch-editor" noValidate onSubmit={event => {
    event.preventDefault();
    if (saving) return;
    clearError();
    if (validation.validate(event.currentTarget)) save();
  }}>
    <div className="home-popover-head">
      <label htmlFor={id} className="home-popover-title">Integration branch</label>
      <button type="button" className="btn btn-ghost btn-xs home-popover-close" aria-label="Close branch editor"
        disabled={saving} onClick={cancel}><Icon name="close" size={14} /></button>
    </div>
    <div className="home-popover-body">
      <div className="field">
        <div className="home-branch-controls">
          <input id={id} className="input mono" autoFocus required value={value} disabled={saving}
            {...validation.field("branch")} onChange={event => change(event.currentTarget.value)} />
          <button type="submit" className="btn btn-sm btn-primary" disabled={saving}>Save branch</button>
          <button type="button" className="btn btn-sm" disabled={saving} onClick={cancel}>Cancel</button>
        </div>
        {validation.error("branch")
          ? <span className="field-error" id={validation.errorId("branch")}>{validation.error("branch")}</span>
          : <span className="home-popover-hint">Applies to new Worktrees and auto-saves separately from layout.</span>}
      </div>
    </div>
  </form>;
}

function HistoryPopover({
  anchorRef,
  fallbackAnchorRef,
  exemptRefs,
  board,
  entries,
  disabled,
  onUndo,
  onClose,
}: {
  anchorRef: RefObject<HTMLElement | null>;
  fallbackAnchorRef: RefObject<HTMLElement | null>;
  exemptRefs: readonly RefObject<HTMLElement | null>[];
  board: ProjectBoardState;
  entries: BoardHistoryEntry[];
  disabled: boolean;
  onUndo(steps: number): void;
  onClose(): void;
}) {
  return <AnchoredPopover
    anchorRef={anchorRef}
    fallbackAnchorRef={fallbackAnchorRef}
    exemptRefs={exemptRefs}
    align="right"
    preferredWidth={368}
    preferredHeight={340}
    className="home-history-popover"
    label="Revision history"
    focusOnOpen
    onDismiss={onClose}
  >
    <div className="home-popover-head">
      <strong className="home-popover-title">Revision history · rev {board.revision}</strong>
      <button type="button" className="btn btn-ghost btn-xs home-popover-close" aria-label="Close revision history"
        onClick={onClose}><Icon name="close" size={14} /></button>
    </div>
    <div className="home-popover-body home-history-body">
      <p className="home-history-note">All changes auto-save. Undo reverts the selected step and newer changes.</p>
      {entries.length === 0 ? <p className="home-history-empty">No recent changes to undo.</p> : <ul className="home-history-list">
        {entries.map((entry, index) => {
          const steps = index + 1;
          const badge = HISTORY_BADGES[entry.kind];
          const affected = affectedConfigScopes(entries.slice(0, steps));
          return <li key={`${entry.revision}-${index}`} className="home-history-item">
            <div className="home-history-main">
              <div className="home-history-meta-row">
                <span className={badge.className}>{badge.label}</span>
                <span className="home-history-meta mono">
                  rev {entry.revision}{typeof entry.createdAt === "number" ? ` · ${formatRelativeTime(entry.createdAt)}` : ""}
                </span>
              </div>
              <div className="home-history-label">{entry.label}</div>
              {affected.length > 0 && <div className="home-history-warn">
                <Icon name="warning" size={14} />
                <span>Reverts {affected.join(" and ")} configuration</span>
              </div>}
            </div>
            <button type="button" className="btn btn-xs home-history-undo" disabled={disabled}
              onClick={() => onUndo(steps)}>{index === 0 ? "Undo" : `Undo ${steps} steps`}</button>
          </li>;
        })}
      </ul>}
    </div>
  </AnchoredPopover>;
}

export function ProjectHome({
  client,
  project,
  snapshot,
  roleDefaultModels,
  onRoleDefaultModelChange,
  sidebarToggle,
  notices,
  openSession,
  openTeamRequest,
  onTeamRequestConsumed,
  onEditProject,
  onNotify,
}: {
  client: ControlClient;
  project: Project;
  snapshot: Snapshot;
  roleDefaultModels: Record<string, string>;
  onRoleDefaultModelChange?(roleId: string, profileId: string): void;
  sidebarToggle: ReactNode;
  notices: ReactNode;
  openSession(id: string): void;
  openTeamRequest?: { roleId?: string; nonce: number };
  onTeamRequestConsumed?(nonce: number): void;
  onEditProject?(edit?: RepoConfigEdit): void;
  onNotify?: Notify;
}) {
  const store = useMemo(() => new ProjectBoardStore(client, project.id), [client, project.id]);
  const { board, optimisticLayout, error, loading, saving, lastSaved } = useSyncExternalStore(store.subscribe, store.getSnapshot, store.getSnapshot);
  const { confirm, dialog: confirmDialog } = useConfirmDialog();
  const creation = useRequest();
  const [initializing, setInitializing] = useState<Project | null>(null);
  const [repoProject, setRepoProjectState] = useState<{ from: Project; value: Project } | null>(null);
  const [editor, setEditor] = useState<Editor | null>(null);
  const [library, setLibrary] = useState<{ onSaved?(): void } | null>(null);
  const [historySource, setHistorySource] = useState<HistoryTrigger | null>(null);
  const [splitMenu, setSplitMenu] = useState<{ trigger: HTMLButtonElement; x: number; y: number } | null>(null);
  const [managerId, setManagerId] = useState("");
  const mainRef = useRef<HTMLElement | null>(null);
  const [handledOpenNonce, setHandledOpenNonce] = useState<number | null>(null);
  const consumedNonceRef = useRef<number | null>(null);
  const branchButton = useRef<HTMLButtonElement>(null);
  const savePillButton = useRef<HTMLButtonElement>(null);
  const historyButton = useRef<HTMLButtonElement>(null);
  const pendingFocusUnsub = useRef<(() => void) | null>(null);
  const historyOpen = historySource !== null;
  const currentProject = repoProject?.from === project ? repoProject.value : project;
  const migrationProject = initializing?.id === project.id ? initializing : currentProject;
  const teams = new Map(board?.teams.map(team => [team.id, team]));
  const editableManagers = board?.managers.filter(manager => teams.has(manager.config.defaultTeamId));
  const manager = editableManagers?.find(item => item.id === managerId) ?? editableManagers?.[0];
  const team = manager && teams.get(manager.config.defaultTeamId);

  function managerForRole(roleId?: string) {
    if (!roleId) return manager;
    return editableManagers?.find(item => teams.get(item.config.defaultTeamId)?.config.roles.some(member => member.roleId === roleId)) ?? manager;
  }

  if (openTeamRequest && openTeamRequest.nonce !== handledOpenNonce && board) {
    const { nonce, roleId } = openTeamRequest;
    setHandledOpenNonce(nonce);
    if (consumedNonceRef.current !== nonce) {
      consumedNonceRef.current = nonce;
      queueMicrotask(() => onTeamRequestConsumed?.(nonce));
    }
    const targetManager = managerForRole(roleId);
    const targetTeam = targetManager && teams.get(targetManager.config.defaultTeamId);
    if (targetManager && targetTeam) {
      setManagerId(targetManager.id);
      setEditor({
        kind: "team",
        managerId: targetManager.id,
        team: targetTeam,
        roles: targetTeam.config.roles,
        revision: board.revision,
        initialRoleId: roleId,
      });
    }
  }
  const { primaryMachineId, repositories } = project.config;
  const controlId = useControlMachineId(client);
  const machine = findMachine(snapshot.machines, primaryMachineId);
  const connection = machine?.connection ?? (primaryMachineId === controlId ? "online" : "unknown");
  const machineName = machineLabel(snapshot.machines, controlId, primaryMachineId);
  const path = repositories.find(location => location.machineId === primaryMachineId)?.path;
  const branch = board?.integrationBranch ?? project.config.integrationBranch;
  const entries = board ? boardHistory(board) : [];

  const taskManager = board?.managers.find(item => item.id === managerId) ?? board?.managers[0];
  function startWidgetTask(guardElement: Element | null) {
    if (!taskManager || creation.busy) return;
    void creation.run(async () => {
      const draft = await client.createSession({ managerId: taskManager.id, name: "Widget task" });
      if (!guardElement?.isConnected) return;
      editMessage(draft.id, "Help me update this project's quality board. The widget I want is ");
      openSession(draft.id);
    });
  }
  const newWidgetTask = <button type="button" className="btn btn-xs" disabled={!taskManager || creation.busy}
    onClick={({ currentTarget }) => startWidgetTask(currentTarget)}>+ New Widget Task</button>;

  async function copyPath(targetPath: string) {
    try {
      await navigator.clipboard.writeText(targetPath);
      onNotify?.(`Copied path: ${targetPath}`, "success");
    } catch {
      onNotify?.("Clipboard unavailable. Copy the repository path manually.", "error", targetPath);
    }
  }

  function closeEditor() {
    if (editor?.kind === "branch") branchButton.current?.focus();
    if (editor?.kind === "team" && board) store.clearError();
    setEditor(null);
  }

  function focusHistoryTrigger(source: HistoryTrigger | null) {
    const primary = source === "pill" ? savePillButton.current : historyButton.current;
    const target = primary?.isConnected ? primary : (historyButton.current?.isConnected ? historyButton.current : null);
    target?.focus({ preventScroll: true });
  }

  function scheduleHistoryFocus(source: HistoryTrigger) {
    pendingFocusUnsub.current?.();
    pendingFocusUnsub.current = null;
    const focusLater = () => queueMicrotask(() => {
      if (!mainRef.current?.isConnected) return;
      focusHistoryTrigger(source);
    });
    if (getTopModalDialog()) {
      const unsubscribe = subscribeModalDialogs(() => {
        if (!getTopModalDialog()) {
          unsubscribe();
          if (pendingFocusUnsub.current === unsubscribe) pendingFocusUnsub.current = null;
          focusLater();
        }
      });
      pendingFocusUnsub.current = unsubscribe;
      return;
    }
    focusLater();
  }

  function closeHistory(restoreFocus = false, targetSource: HistoryTrigger | null = historySource) {
    setHistorySource(null);
    if (restoreFocus) focusHistoryTrigger(targetSource);
  }

  function toggleHistory(source: HistoryTrigger) {
    if (!board) return;
    if (historyOpen) {
      closeHistory(true, source);
      return;
    }
    setSplitMenu(null);
    if (editor?.kind === "branch") setEditor(null);
    setHistorySource(source);
  }

  async function performUndo(
    steps: number,
    confirmedRevision: number,
    confirmedSlice: readonly BoardHistoryEntry[],
    focusSource: HistoryTrigger | null,
  ) {
    const undone = await store.undo(steps, confirmedRevision);
    if (!undone) return;
    setHistorySource(null);
    if (focusSource) scheduleHistoryFocus(focusSource);
    const nextRevision = store.getSnapshot().board?.revision;
    const summary = steps === 1 && confirmedSlice[0]
      ? `Undid "${confirmedSlice[0].label}"`
      : `Reverted ${steps} ${steps === 1 ? "change" : "changes"}`;
    onNotify?.(nextRevision !== undefined ? `${summary} (rev ${nextRevision})` : summary, "success");
  }

  function requestUndo(steps: number, focusSource: HistoryTrigger | null = null) {
    if (!board || saving || editor || steps < 1 || steps > board.undoDepth) return;
    const confirmedRevision = board.revision;
    const confirmedSlice = entries.slice(0, steps);
    const scopes = affectedConfigScopes(confirmedSlice);
    if (scopes.length === 0 && steps === 1 && lastSaved && (lastSaved.kind === "branch" || lastSaved.kind === "team")) {
      scopes.push(lastSaved.kind === "branch" ? "integration branch" : "Team");
    }
    if (scopes.length > 0) {
      const scopeText = scopes.join(" and ");
      const stepText = steps === 1 ? "the latest change" : `the last ${steps} changes`;
      confirm({
        title: steps === 1 ? "Undo configuration change?" : `Undo ${steps} changes?`,
        message: `This will revert ${stepText}, including ${scopeText} configuration. Continue?`,
        confirmLabel: steps === 1 ? "Undo" : `Undo ${steps} steps`,
      }, () => performUndo(steps, confirmedRevision, confirmedSlice, focusSource));
      return;
    }
    void performUndo(steps, confirmedRevision, confirmedSlice, focusSource);
  }

  const shortcutRef = useRef<(event: KeyboardEvent) => void>(null);
  shortcutRef.current = event => {
    if (event.defaultPrevented || event.isComposing || event.keyCode === 229 || event.repeat) return;
    if (!(event.metaKey || event.ctrlKey) || event.altKey || event.shiftKey || event.key.toLowerCase() !== "z") return;
    if (isEditableTarget(event.target) || isEditableTarget(document.activeElement)) return;
    if (editor || library || historyOpen || splitMenu || !board || board.undoDepth <= 0 || saving) return;
    if (document.querySelector(UNDO_BLOCKING_OVERLAYS)) return;
    event.preventDefault();
    requestUndo(1);
  };

  const bindMain = useCallback((node: HTMLElement | null) => {
    mainRef.current = node;
    if (!node) return;
    const onKeyDown = (event: KeyboardEvent) => shortcutRef.current?.(event);
    document.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("keydown", onKeyDown);
      pendingFocusUnsub.current?.();
      pendingFocusUnsub.current = null;
    };
  }, []);

  function syncTeamDraft(
    latestBoard: ProjectBoardState,
    currentManagerId: string,
    currentTeamId: string,
    syncRoles = false,
  ) {
    const latestManager = latestBoard.managers.find(item => item.id === currentManagerId);
    const latestTeam = (latestManager && latestBoard.teams.find(item => item.id === latestManager.config.defaultTeamId))
      ?? latestBoard.teams.find(item => item.id === currentTeamId);
    setEditor(prev => prev && prev.kind === "team" && prev.managerId === currentManagerId
      ? {
        ...prev,
        revision: latestBoard.revision,
        team: latestTeam ?? prev.team,
        roles: syncRoles && latestTeam ? latestTeam.config.roles : prev.roles,
      }
      : prev);
  }

  async function applyRepoProject(updated: Project, syncRoles = false) {
    setRepoProjectState({ from: project, value: updated });
    await store.refresh();
    const latestBoard = store.getSnapshot().board;
    const current = editor;
    if (syncRoles && latestBoard && current?.kind === "team") {
      syncTeamDraft(latestBoard, current.managerId, current.team.id, true);
    }
  }

  function editTeam(id: string, initialRoleId?: string, onSaved?: () => void) {
    if (!board) return;
    const selected = board.managers.find(item => item.id === id);
    const target = selected && teams.get(selected.config.defaultTeamId);
    if (!target) return;
    store.clearError();
    setManagerId(id);
    setEditor({ kind: "team", managerId: id, team: target, roles: target.config.roles, revision: board.revision, initialRoleId, onSaved });
  }

  function editRepoSetting(edit: RepoConfigEdit) {
    const { setting, onSaved } = edit;
    if (setting.kind === "role") {
      const target = managerForRole(setting.roleId);
      if (target) editTeam(target.id, setting.roleId, onSaved);
    } else if (setting.kind === "widgets") {
      setLibrary({ onSaved: () => { setLibrary(null); onSaved(); } });
    } else {
      onEditProject?.(edit);
    }
  }

  async function retryBoard() {
    if (saving || loading) return;
    const current = editor;
    await store.refresh();
    const latestBoard = store.getSnapshot().board;
    if (latestBoard && current?.kind === "team") {
      syncTeamDraft(latestBoard, current.managerId, current.team.id);
    }
  }

  async function saveBranch() {
    if (!editor || editor.kind !== "branch" || !board || saving) return;
    const saved = await store.updateBranch(editor.value.trim(), editor.revision);
    if (saved || store.getSnapshot().board?.revision !== editor.revision) closeEditor();
  }

  async function saveTeam(confirmRepoConfigPaths = false): Promise<boolean> {
    if (!editor || editor.kind !== "team" || !board || saving) return false;
    const current = editor;
    const saved = await store.updateTeam(current.managerId, current.roles, current.revision,
      confirmRepoConfigPaths ? { confirmRepoConfigPaths: true } : {});
    const latestBoard = store.getSnapshot().board;
    if (saved) {
      if (latestBoard) syncTeamDraft(latestBoard, current.managerId, current.team.id, true);
      return true;
    }
    if (latestBoard && latestBoard.revision !== current.revision) {
      syncTeamDraft(latestBoard, current.managerId, current.team.id);
    }
    return false;
  }

  const splitMenuItems: ContextMenuEntry[] = [
    { id: "library", label: "Browse widget library", onSelect: () => setLibrary({}) },
    {
      id: "task",
      label: "New Widget Task",
      disabled: !taskManager || creation.busy,
      onSelect: () => startWidgetTask(mainRef.current),
    },
    ...(onEditProject ? [
      { id: "settings-divider", separator: true as const },
      { id: "settings", label: "Project settings", onSelect: onEditProject },
    ] : []),
  ];

  const teamManagers = board?.managers ?? snapshot.managers.filter(item => item.projectId === project.id);
  const teamMap = board ? teams : new Map(snapshot.teams.map(item => [item.id, item]));
  if (editor?.kind === "team" && !teamMap.has(editor.team.id)) teamMap.set(editor.team.id, editor.team);

  return <main ref={bindMain} className="main project-home" aria-label="Project home">
    <header className="home-header">
      <div className="main-window-bar home-titlebar">
        <div className="home-titlebar-left">
          {sidebarToggle}
          <h1 title={currentProject.config.name}>{currentProject.config.name}</h1>
          <span className="home-machine" title={`Primary machine: ${machineName} (${connection})`}>
            <i className={`dot ${connection === "online" ? "dot-green" : connection === "connecting" ? "dot-amber" : "dot-dim"}`} aria-hidden="true" />
            <span className="home-machine-label">{machineName} · {connection}</span>
          </span>
        </div>
        <div className="home-header-right">
          {board && (saving ? <div className="home-save-pill is-saving" role="status">
            <Icon name="spinner" size={14} className="home-save-spinner" />
            <span className="home-save-pill-text">Saving...</span>
          </div> : lastSaved ? <div className="home-save-pill just-saved" role="status">
            <button type="button" ref={savePillButton} className="home-save-pill-btn" aria-haspopup="dialog" aria-expanded={historyOpen}
              title={`Saved · ${lastSaved.label}. Click to view revision history.`}
              onClick={() => toggleHistory("pill")}>
              <Icon name="check" size={14} />
              <span className="home-save-pill-text">Saved · {lastSaved.label}</span>
            </button>
            <button type="button" className="btn btn-secondary btn-xs home-save-pill-undo" disabled={saving || !!editor || !board.undoDepth}
              title="Undo last change" onClick={() => requestUndo(1, "pill")}>
              <Icon name="undo" size={14} />
              <span>Undo</span>
            </button>
          </div> : <div className="home-save-pill" role="status">
            <button type="button" ref={savePillButton} className="home-save-pill-btn" aria-haspopup="dialog" aria-expanded={historyOpen}
              title="All changes auto-save. Click to view revision history."
              onClick={() => toggleHistory("pill")}>
              <Icon name="check" size={14} />
              <span className="home-save-pill-text">All saved · rev {board.revision}</span>
            </button>
          </div>)}
          <button type="button" ref={historyButton} className="btn btn-ghost btn-xs home-history-btn"
            aria-haspopup="dialog" aria-expanded={historyOpen} disabled={!board}
            title={board ? `Revision history (${board.undoDepth})` : "Revision history"}
            onClick={() => toggleHistory("history")}>
            <Icon name="clock" size={14} />
            <span>History</span>
            {board && board.undoDepth > 0 && <span className="home-history-count">{board.undoDepth}</span>}
          </button>
        </div>
      </div>
      <div className="home-info">
        <div className="home-info-left">
          {path ? <button type="button" className="home-path-btn mono" title={`Copy repository path: ${path}`}
            aria-label={`Copy repository path: ${path}`} onClick={() => void copyPath(path)}>
            <Icon name="folder-open" size={14} />
            <span>{path}</span>
          </button> : <span className="home-path-empty">
            <Icon name="folder-open" size={14} />
            <span>No repository on primary machine</span>
          </span>}
          <span className="home-info-sep" aria-hidden="true" />
          <button type="button" className="home-chip home-branch-tag mono" ref={branchButton}
            aria-label="Edit integration branch" aria-haspopup="dialog" aria-expanded={editor?.kind === "branch"}
            disabled={!board || saving} title={branch ? `Integration branch: ${branch}` : "Set integration branch"}
            onClick={() => {
              if (editor?.kind === "branch") closeEditor();
              else if (board) {
                setHistorySource(null);
                setSplitMenu(null);
                setEditor({ kind: "branch", value: board.integrationBranch, revision: board.revision });
              }
            }}>
            <Icon name="git-branch" size={14} />
            <span>{branch || "Set branch"}</span>
            <Icon name="chevron-down" size={14} />
          </button>
          <button type="button" className="home-chip home-team-tag" aria-label="Edit roles"
            aria-haspopup="dialog" aria-expanded={editor?.kind === "team"} disabled={!team || saving}
            title={team ? `${project.config.name} Roles` : "Roles unavailable"}
            onClick={() => {
              if (editor?.kind === "team") closeEditor();
              else if (manager) {
                setHistorySource(null);
                setSplitMenu(null);
                editTeam(manager.id);
              }
            }}>
            <Icon name="users" size={14} />
            <span>Roles</span>
            <Icon name="chevron-down" size={14} />
          </button>
        </div>
        <div className="home-info-right">
          {board?.widgets.some(widget => widget.id === "builtin:ci-health") &&
            <button type="button" className="btn btn-ghost btn-xs home-refresh-btn" aria-label="Refresh hosting metrics"
              title="Refresh hosting metrics" onClick={() => void store.refreshHostingMetrics()}>
              <Icon name="refresh" size={14} />
              <span className="home-refresh-label">Refresh</span>
            </button>}
          <div className="home-split-btn">
            <button type="button" className="btn btn-xs home-add-widget" aria-haspopup="dialog"
              disabled={!board} onClick={() => {
                setHistorySource(null);
                setSplitMenu(null);
                setLibrary({});
              }}>
              <Icon name="plus" size={14} />
              <span>Add widget</span>
            </button>
            <button type="button" className="btn btn-xs home-split-caret" aria-label="More widget actions"
              aria-haspopup="menu" aria-expanded={!!splitMenu} disabled={!board}
              onClick={event => {
                if (splitMenu) {
                  setSplitMenu(null);
                  event.currentTarget.focus({ preventScroll: true });
                } else {
                  setHistorySource(null);
                  const rect = event.currentTarget.getBoundingClientRect();
                  setSplitMenu({ trigger: event.currentTarget, x: rect.right, y: rect.bottom + 4 });
                }
              }}>
              <Icon name="chevron-down" size={14} />
            </button>
          </div>
        </div>
      </div>
      {migrationProject.repoConfigMode === "repo" && <RepoConfigStatus client={client} project={currentProject} board={board ?? undefined} onProject={updated => { void applyRepoProject(updated, true); }} />}
    </header>
    {notices}
    <RepoConfigMigration client={client} project={migrationProject} roles={snapshot.roles} onEdit={editRepoSetting} onPending={setInitializing}
      onProject={updated => { void applyRepoProject(updated, true); }} />
    {migrationProject.repoConfigMode === "repo" && <RepoCommandApprovals client={client} project={currentProject} onProject={updated => { void applyRepoProject(updated, false); }} compact />}
    {creation.error && !library && <div className="home-feedback" role="alert">{creation.error}</div>}
    {error && editor?.kind !== "team" && <div className="home-feedback" role="alert">{error}
      {!board && <button type="button" className="btn btn-xs" disabled={loading} onClick={() => void store.refresh()}>Retry</button>}
    </div>}
    <div className="home-content">
      {board && <CollectorApprovals board={board} store={store} saving={saving} hasError={Boolean(error || creation.error)} />}
      {board ? <WidgetCanvas board={board} layout={optimisticLayout ?? board.layout} store={store} saving={saving} />
        : loading && <p role="status">Loading project board...</p>}
      {library && board && <WidgetLibrary board={board} store={store} saving={saving} taskAction={newWidgetTask} taskError={creation.error} boardError={error}
        onSaved={library.onSaved} close={() => setLibrary(null)} />}
    </div>
    {editor?.kind === "branch" && <AnchoredPopover
      anchorRef={branchButton}
      align="left"
      preferredWidth={420}
      preferredHeight={148}
      className="home-branch-popover"
      label="Edit integration branch"
      canDismiss={!saving}
      onDismiss={closeEditor}
    >
      <BranchEditor value={editor.value} saving={saving}
        change={value => setEditor({ ...editor, value })} clearError={() => store.clearError()} save={() => void saveBranch()} cancel={closeEditor} />
    </AnchoredPopover>}
    {historySource && board && <HistoryPopover
      anchorRef={historySource === "pill" ? savePillButton : historyButton}
      fallbackAnchorRef={historyButton}
      exemptRefs={[savePillButton, historyButton]}
      board={board}
      entries={entries}
      disabled={saving || !!editor}
      onUndo={steps => requestUndo(steps, historySource)}
      onClose={() => closeHistory(true)}
    />}
    {editor?.kind === "team" && <ProjectHomeTeam
      client={client}
      draft={editor}
      project={currentProject}
      snapshot={snapshot}
      controlMachineId={controlId}
      managers={teamManagers}
      teams={teamMap}
      roleDefaultModels={roleDefaultModels}
      onRoleDefaultModelChange={onRoleDefaultModelChange}
      catalog={snapshot.roles}
      profiles={buildModelOptions(snapshot, controlId, primaryMachineId)}
      preferredMachineId={machine?.id ?? primaryMachineId}
      boardReady={Boolean(board)}
      retrying={loading}
      saving={saving}
      error={error}
      change={roles => setEditor({ ...editor, roles })}
      selectManager={editTeam}
      clearError={() => store.clearError()}
      onRetryBoard={() => void retryBoard()}
      close={closeEditor}
      saveTeam={saveTeam}
      onRepoProjectUpdated={applyRepoProject}
      board={board ?? undefined}
      onNotify={onNotify}
    />}
    {splitMenu && <ContextMenu {...splitMenu} toggleTrigger label="More widget actions" items={splitMenuItems} onClose={() => setSplitMenu(null)} />}
    {confirmDialog}
  </main>;
}
