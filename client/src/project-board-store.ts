import type { ControlClient } from "./control-client";
import type { BoardChangeKind, BoardPlacement, BoardTemplate, ProjectBoardState, Snapshot, TeamRole, TemplateConflict } from "./generated/contract";
import { RpcError } from "./rpc";

const LAST_SAVED_MS = 7000;

export interface LastSavedNotice {
  revision: number;
  label: string;
  kind: BoardChangeKind;
}

interface ProjectBoardSnapshot {
  board: ProjectBoardState | null;
  optimisticLayout: BoardPlacement[] | null;
  loading: boolean;
  saving: boolean;
  error: string | null;
  lastSaved: LastSavedNotice | null;
}

const empty: ProjectBoardSnapshot = {
  board: null, optimisticLayout: null, loading: true, saving: false, error: null, lastSaved: null,
};

function resolveSavedNotice(
  board: ProjectBoardState,
  fallback?: { label: string; kind: BoardChangeKind },
): LastSavedNotice | null {
  const entry = board.history?.find(item => item.revision === board.revision);
  if (entry) return { revision: entry.revision, label: entry.label, kind: entry.kind };
  if (fallback) return { revision: board.revision, label: fallback.label, kind: fallback.kind };
  return null;
}

function projectConfigChanged(previous: Snapshot, next: Snapshot, projectId: string) {
  if (previous.projects !== next.projects &&
      previous.projects.find(p => p.id === projectId) !== next.projects.find(p => p.id === projectId)) return true;
  if (previous.managers === next.managers && previous.teams === next.teams) return false;
  const managers = next.managers.filter(m => m.projectId === projectId);
  if (previous.managers !== next.managers) {
    const before = previous.managers.filter(m => m.projectId === projectId);
    if (before.length !== managers.length || managers.some(m => !before.includes(m))) return true;
  }
  return previous.teams !== next.teams && managers.some(manager => {
    const teamId = manager.config.defaultTeamId;
    return previous.teams.find(t => t.id === teamId) !== next.teams.find(t => t.id === teamId);
  });
}

export class ProjectBoardStore {
  private state = empty;
  private listeners = new Set<() => void>();
  private disconnect?: () => void;
  private epoch = 0;
  private requestSequence = 0;
  private latestRead = 0;
  private acceptedRequest = 0;
  private lastSavedTimer?: ReturnType<typeof setTimeout>;

  constructor(private client: Pick<ControlClient, "call" | "store">, private projectId: string, private observeOnly = false) {}

  getSnapshot = () => this.state;

  subscribe = (listener: () => void) => {
    this.listeners.add(listener);
    if (this.listeners.size === 1) {
      this.disconnect = this.client.store.subscribe((next, previous) => {
        if (next.status !== "connected") {
          if (previous.status === "connected") {
            this.epoch++;
            this.latestRead = 0;
            this.clearLastSavedTimer();
            this.update({ ...empty, loading: false, error: "Control plane disconnected." });
          }
          return;
        }
        if (previous.status !== "connected" || next.snapshotVersion !== previous.snapshotVersion ||
            next.projectBoardRevisions[this.projectId] !== previous.projectBoardRevisions[this.projectId] ||
            next.projectWidgetSequences[this.projectId] !== previous.projectWidgetSequences[this.projectId] ||
            projectConfigChanged(previous.snapshot, next.snapshot, this.projectId)) {
          void this.refresh();
        }
      });
      void this.refresh();
    }
    return () => {
      if (this.listeners.delete(listener) && this.listeners.size === 0) {
        this.disconnect?.();
        if (!this.observeOnly && this.client.store.getState().status === "connected") {
          void this.client.call("projectBoard.close", { projectId: this.projectId }).catch(() => {});
        }
        this.epoch++;
        this.latestRead = 0;
        this.clearLastSavedTimer();
        this.state = empty;
      }
    };
  };

  private update(change: Partial<ProjectBoardSnapshot>) {
    this.state = { ...this.state, ...change };
    for (const listener of this.listeners) listener();
  }

  private clearLastSavedTimer() {
    if (this.lastSavedTimer !== undefined) {
      clearTimeout(this.lastSavedTimer);
      this.lastSavedTimer = undefined;
    }
  }

  private setLastSaved(lastSaved: LastSavedNotice) {
    this.clearLastSavedTimer();
    this.update({ lastSaved });
    const epoch = this.epoch;
    this.lastSavedTimer = setTimeout(() => {
      this.lastSavedTimer = undefined;
      if (epoch === this.epoch && this.state.lastSaved) this.update({ lastSaved: null });
    }, LAST_SAVED_MS);
  }

  dismissLastSaved() {
    this.clearLastSavedTimer();
    if (this.state.lastSaved) this.update({ lastSaved: null });
  }

  clearError() {
    if (this.state.error) this.update({ error: null });
  }

  private accept(board: ProjectBoardState, request: number) {
    const current = this.state.board;
    if (current && board.revision < current.revision) return;
    if (current?.revision === board.revision && request < this.acceptedRequest) return;
    this.acceptedRequest = request;
    if (this.state.lastSaved && board.revision > this.state.lastSaved.revision) {
      this.clearLastSavedTimer();
      this.update({ board, lastSaved: null });
      return;
    }
    this.update({ board });
  }

  async refresh() {
    const project = this.client.store.getState().snapshot.projects.find(item => item.id === this.projectId);
    if (!project || (project.closed && !this.observeOnly)) {
      this.latestRead = ++this.requestSequence;
      if (this.state.loading) this.update({ loading: false });
      return;
    }
    const read = ++this.requestSequence;
    this.latestRead = read;
    this.update({ loading: true, error: null });
    try {
      const board = await this.client.call("projectBoard.get", { projectId: this.projectId, ...(this.observeOnly && { observeOnly: true }) });
      if (read === this.latestRead) this.accept(board, read);
    } catch {
      if (read === this.latestRead && read > this.acceptedRequest) this.update({ error: "Could not load this project board." });
    } finally {
      if (read === this.latestRead) this.update({ loading: false });
    }
  }

  async refreshHostingMetrics() {
    const epoch = this.epoch;
    this.update({ error: null });
    try {
      await this.client.call("projectBoard.refresh", { projectId: this.projectId });
    } catch {
      if (epoch === this.epoch) this.update({ error: "Could not request a hosting metrics refresh." });
    }
  }

  private async save(
    write: () => Promise<ProjectBoardState>,
    fallback?: { label: string; kind: BoardChangeKind },
    options: {
      invalidInput?: string;
      optimisticLayout?: BoardPlacement[];
      isUndo?: boolean;
      skipLastSaved?: boolean;
    } = {},
  ): Promise<boolean> {
    const before = this.state;
    if (!before.board || before.saving) return false;
    const beforeRevision = before.board.revision;
    const epoch = this.epoch;
    const request = ++this.requestSequence;
    this.update({ saving: true, error: null, optimisticLayout: options.optimisticLayout ?? null });
    try {
      const board = await write();
      if (epoch !== this.epoch) return false;
      const current = this.state.board;
      const superseded = current !== null && board.revision < current.revision;
      this.accept(board, request);
      if (options.isUndo) {
        this.dismissLastSaved();
      } else if (!options.skipLastSaved && !superseded && board.revision > beforeRevision) {
        const notice = resolveSavedNotice(board, fallback);
        if (notice) this.setLastSaved(notice);
      }
      return true;
    } catch (error) {
      if (epoch !== this.epoch) return false;
      const pathWarnings = error instanceof RpcError && error.code === -32602
        && error.data && typeof error.data === "object" && Array.isArray((error.data as { warnings?: unknown }).warnings)
        && (error.data as { warnings: unknown[] }).warnings.length > 0;
      const repositoryConflict = error instanceof RpcError && error.code === 1008 && (
        error.message.includes(".troupe")
        || error.message.includes("Repository configuration changed")
        || !(error.data && typeof error.data === "object" && "currentRevision" in error.data)
      );
      if (fallback?.kind === "team" && (pathWarnings || repositoryConflict)) {
        throw error;
      }
      if (error instanceof RpcError && error.code === 1008) {
        const revision = error.data && typeof error.data === "object" && "currentRevision" in error.data
          ? error.data.currentRevision : null;
        this.clearLastSavedTimer();
        this.update({ board: null, optimisticLayout: null, lastSaved: null });
        await this.refresh();
        if (epoch !== this.epoch || !this.state.board) return false;
        const detail = typeof revision === "number" ? ` (revision ${revision})` : "";
        this.update({ error: `This project board changed${detail}. Review the latest settings before saving again.` });
      } else if (error instanceof RpcError && error.code === 1001) {
        if (fallback?.kind === "team") throw error;
        const rule = error.data && typeof error.data === "object" && "rule" in error.data ? error.data.rule : null;
        this.update({ error: typeof rule === "string" ? `Project rules cannot relax this restriction: ${rule}` : "Project rules cannot relax a restriction." });
      } else if (error instanceof RpcError && error.code === -32602 && options.invalidInput) {
        this.update({ error: options.invalidInput });
      } else {
        this.update({ error: "Could not save the project board changes." });
      }
      return false;
    } finally {
      if (epoch === this.epoch) this.update({ saving: false, optimisticLayout: null });
    }
  }

  updateBranch(integrationBranch: string, expectedRevision: number) {
    return this.save(
      () => this.client.call("project.updateIntegrationBranch", { projectId: this.projectId, integrationBranch, expectedRevision }),
      { label: `Changed branch to ${integrationBranch}`, kind: "branch" },
      { invalidInput: "Enter a valid Git branch name for the integration branch." },
    );
  }

  updateTeam(
    managerId: string,
    roles: TeamRole[],
    expectedRevision: number,
    options: { confirmRepoConfigPaths?: boolean } = {},
  ) {
    return this.save(
      () => this.client.call("project.updateTeam", {
        projectId: this.projectId,
        managerId,
        roles,
        expectedRevision,
        ...(options.confirmRepoConfigPaths !== undefined && { confirmRepoConfigPaths: options.confirmRepoConfigPaths }),
      }),
      { label: "Updated roles", kind: "team" },
    );
  }

  setLayout(layout: BoardPlacement[], expectedRevision: number, label = "Updated Widget layout") {
    return this.save(
      () => this.client.call("projectBoard.setLayout", { projectId: this.projectId, layout, expectedRevision }),
      { label, kind: "layout" },
      { invalidInput: "Choose an empty space within the four-column board.", optimisticLayout: layout },
    );
  }

  setPinned(widgetId: string, pinned: boolean, expectedRevision: number) {
    const title = this.state.board?.widgets.find(widget => widget.id === widgetId)?.title ?? widgetId;
    return this.save(
      () => this.client.call("projectBoard.setPinned", { projectId: this.projectId, widgetId, pinned, expectedRevision }),
      { label: `${pinned ? "Added" : "Removed"} "${title}"`, kind: "layout" },
    );
  }

  exportTemplate(widgetId?: string) {
    return this.client.call("projectBoard.exportTemplate", { projectId: this.projectId, widgetId });
  }

  importTemplate(template: BoardTemplate, expectedRevision: number, conflictPolicy: TemplateConflict) {
    return this.save(
      () => this.client.call("projectBoard.importTemplate", { projectId: this.projectId, template, expectedRevision, conflictPolicy }),
      { label: "Imported board template", kind: "layout" },
      { invalidInput: "This file contains an invalid widget or layout." },
    );
  }

  decideApproval(widgetId: string, fingerprint: string, approve: boolean, expectedRevision: number) {
    return this.save(() => this.client.call("projectBoard.decideApproval", {
      projectId: this.projectId, widgetId, fingerprint, approve, expectedRevision,
    }), undefined, { skipLastSaved: true });
  }

  async refreshWidget(widgetId: string) {
    const epoch = this.epoch;
    try {
      await this.client.call("projectBoard.refreshWidget", { projectId: this.projectId, widgetId });
    } catch {
      if (epoch === this.epoch) this.update({ error: "Could not refresh this widget." });
    }
  }

  async undo(steps = 1, expectedRevision?: number) {
    const board = this.state.board;
    if (!board || steps < 1) return false;
    const revision = expectedRevision ?? board.revision;
    if (revision === board.revision && (!board.undoDepth || steps > board.undoDepth)) return false;
    const input = steps > 1
      ? { projectId: this.projectId, expectedRevision: revision, steps }
      : { projectId: this.projectId, expectedRevision: revision };
    return this.save(() => this.client.call("projectBoard.undo", input), undefined, { isUndo: true });
  }
}
