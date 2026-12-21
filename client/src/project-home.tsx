import { useId, useMemo, useRef, useState, useSyncExternalStore, type ReactNode } from "react";
import type { ControlClient } from "./control-client";
import { editMessage } from "./conversation-drafts";
import type { Project, Snapshot } from "./generated/contract";
import { useEscapeHandler } from "./escape-stack";
import { gitBranchError, useFormValidation } from "./form-validation";
import { findMachine, machineLabel, useControlMachineId } from "./machine-label";
import { CollectorApprovals } from "./collector-approvals";
import { ProjectBoardStore } from "./project-board-store";
import { ProjectHomeTeam, type TeamDraft } from "./project-home-team";
import { buildModelOptions } from "./model-spec";
import { useRequest } from "./use-request";
import { WidgetCanvas } from "./widget-canvas";
import { WidgetLibrary } from "./widget-library";

type Editor = { kind: "branch"; value: string; revision: number } | ({ kind: "team" } & TeamDraft);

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
    <div className="field">
      <label htmlFor={id}>Integration branch</label>
      <div className="home-branch-controls">
        <input id={id} className="input mono" autoFocus required value={value} disabled={saving}
          {...validation.field("branch")} onChange={event => change(event.currentTarget.value)} />
        <button type="submit" className="btn btn-sm btn-primary" disabled={saving}>Save branch</button>
        <button type="button" className="btn btn-sm" disabled={saving} onClick={cancel}>Cancel</button>
      </div>
      {validation.error("branch") && <span className="field-error" id={validation.errorId("branch")}>{validation.error("branch")}</span>}
    </div>
  </form>;
}

export function ProjectHome({ client, project, snapshot, roleDefaultModels, sidebarToggle, notices, openSession }: {
  client: ControlClient;
  project: Project;
  snapshot: Snapshot;
  roleDefaultModels: Record<string, string>;
  sidebarToggle: ReactNode;
  notices: ReactNode;
  openSession(id: string): void;
}) {
  const store = useMemo(() => new ProjectBoardStore(client, project.id), [client, project.id]);
  const { board, optimisticLayout, error, loading, saving, undoHistory } = useSyncExternalStore(store.subscribe, store.getSnapshot, store.getSnapshot);
  const creation = useRequest();
  const [editor, setEditor] = useState<Editor | null>(null);
  const [libraryOpen, setLibraryOpen] = useState(false);
  const [managerId, setManagerId] = useState("");
  const branchButton = useRef<HTMLButtonElement>(null);
  const teamButton = useRef<HTMLButtonElement>(null);
  const teams = new Map(board?.teams.map(team => [team.id, team]));
  const editableManagers = board?.managers.filter(manager => teams.has(manager.config.defaultTeamId));
  const manager = editableManagers?.find(item => item.id === managerId) ?? editableManagers?.[0];
  const team = manager && teams.get(manager.config.defaultTeamId);
  const { primaryMachineId, repositories } = project.config;
  const controlId = useControlMachineId(client);
  const machine = findMachine(snapshot.machines, primaryMachineId);
  const connection = machine?.connection ?? (primaryMachineId === controlId ? "online" : "unknown");
  const path = repositories.find(location => location.machineId === primaryMachineId)?.path;
  const branch = board?.integrationBranch ?? project.config.integrationBranch;

  const taskManager = board?.managers.find(item => item.id === managerId) ?? board?.managers[0];
  const newWidgetTask = <button type="button" className="btn btn-xs" disabled={!taskManager || creation.busy}
    onClick={({ currentTarget }) => {
      if (!taskManager) return;
      void creation.run(async () => {
        const draft = await client.createSession({ managerId: taskManager.id, name: "Widget task" });
        if (!currentTarget.isConnected) return;
        editMessage(draft.id, "Help me update this project's quality board. The widget I want is ");
        openSession(draft.id);
      });
    }}>+ New Widget Task</button>;

  function closeEditor() {
    (editor?.kind === "team" ? teamButton : branchButton).current?.focus();
    setEditor(null);
  }
  useEscapeHandler(!!editor, () => { if (!saving) closeEditor(); });

  function editTeam(id: string) {
    if (!board) return;
    const selected = board.managers.find(item => item.id === id);
    const target = selected && teams.get(selected.config.defaultTeamId);
    if (!target) return;
    setManagerId(id);
    setEditor({ kind: "team", managerId: id, team: target, roles: target.config.roles, revision: board.revision });
  }

  async function save() {
    if (!editor || saving) return;
    const saved = editor.kind === "branch"
      ? await store.updateBranch(editor.value.trim(), editor.revision)
      : await store.updateTeam(editor.managerId, editor.roles, editor.revision);
    if (saved || store.getSnapshot().board?.revision !== editor.revision) closeEditor();
  }

  return <main className="main project-home" aria-label="Project home">
    <header className="home-header">
      <div className="main-window-bar home-titlebar">
        {sidebarToggle}
        <h1 title={project.config.name}>{project.config.name}</h1>
        <span className="home-machine" title={`Primary machine: ${machineLabel(snapshot.machines, controlId, primaryMachineId)} (${connection})`}>
          <i className={`dot ${connection === "online" ? "dot-green" : connection === "connecting" ? "dot-amber" : "dot-dim"}`} aria-hidden="true" />
          {machineLabel(snapshot.machines, controlId, primaryMachineId)} · {connection}
        </span>
      </div>
      <div className="home-info">
        <code className="home-path" title={path}>{path || "No repository on primary machine"}</code>
        <button type="button" className="btn btn-xs home-branch-tag mono" ref={branchButton} aria-label="Edit integration branch"
          aria-expanded={editor?.kind === "branch"} disabled={!board || saving} onClick={() => {
            if (editor?.kind === "branch") closeEditor();
            else if (board) setEditor({ kind: "branch", value: board.integrationBranch, revision: board.revision });
          }}>{branch || "Set branch"}</button>
        <button type="button" className="btn btn-xs home-team-tag" ref={teamButton} aria-label="Edit team"
          aria-expanded={editor?.kind === "team"} disabled={!team || saving} onClick={() => {
            if (editor?.kind === "team") closeEditor();
            else if (manager) editTeam(manager.id);
          }}>{team ? `Team · ${team.config.name}` : "No team"}</button>
        {board?.widgets.some(widget => widget.id === "builtin:ci-health") &&
          <button type="button" className="btn btn-xs" onClick={() => void store.refreshHostingMetrics()}>Refresh hosting metrics</button>}
        <button type="button" className="btn btn-xs home-add-widget" aria-haspopup="dialog"
          disabled={!board} onClick={() => setLibraryOpen(true)}>+ Add Widget</button>
        {newWidgetTask}
      </div>
    </header>
    {notices}
    {creation.error && !libraryOpen && <div className="home-feedback" role="alert">{creation.error}</div>}
    {error && <div className="home-feedback" role="alert">{error}
      {!board && <button type="button" className="btn btn-xs" disabled={loading} onClick={() => void store.refresh()}>Retry</button>}
    </div>}
    {board && board.undoDepth > 0 && <div className="home-undo">
      <span role="status">{undoHistory.at(-1)?.label ?? "Project configuration changed"} · {board.undoDepth} {board.undoDepth === 1 ? "step" : "steps"} available</span>
      <button type="button" className="btn btn-xs" disabled={saving || !!editor} onClick={() => void store.undo()}>Undo ({board.undoDepth})</button>
    </div>}
    <div className="home-content">
      {editor?.kind === "branch" && <BranchEditor value={editor.value} saving={saving}
        change={value => setEditor({ ...editor, value })} clearError={() => store.clearError()} save={() => void save()} cancel={closeEditor} />}
      {editor?.kind === "team" && board && <ProjectHomeTeam draft={editor} managers={board.managers}
        teams={teams} roleDefaultModels={roleDefaultModels} catalog={snapshot.roles}
        profiles={buildModelOptions(snapshot, controlId, primaryMachineId)}
        preferredMachineId={machine?.id ?? primaryMachineId}
        saving={saving} change={roles => setEditor({ ...editor, roles })}
        selectManager={editTeam} close={closeEditor} save={() => void save()} />}
      {board && <CollectorApprovals board={board} store={store} saving={saving} hasError={Boolean(error || creation.error)} />}
      {board ? <WidgetCanvas board={board} layout={optimisticLayout ?? board.layout} store={store} saving={saving} />
        : loading && <p role="status">Loading project board...</p>}
      {libraryOpen && board && <WidgetLibrary board={board} store={store} saving={saving} taskAction={newWidgetTask} taskError={creation.error} boardError={error}
        pin={(id, pinned) => void store.setPinned(id, pinned, board.revision)}
        close={() => setLibraryOpen(false)} />}
    </div>
  </main>;
}
