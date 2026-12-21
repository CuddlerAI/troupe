import { createStore } from "zustand/vanilla";
import type { ControlClient } from "./control-client";
import type { ProjectTerminal, ProjectTerminalRoot, ProjectTerminalRoots, Snapshot } from "./generated/contract";
import { findMachine } from "./machine-label";
import type { Terminals } from "./terminal-view";

export const shellLimit = 8;

interface Scope { projectId: string; sessionId: string }
interface State {
  roots: ProjectTerminalRoot[];
  preferred?: ProjectTerminalRoot;
  selected?: string;
  loading: boolean;
  busy: boolean;
  error?: string;
}

const empty: State = { roots: [], loading: true, busy: false };

function preferred({ roots, defaultRootId }: ProjectTerminalRoots) {
  const online = roots.filter(root => root.kind === "project" && root.available);
  return online.find(root => root.id === defaultRootId) ?? online[0];
}

function rootInputs(snapshot: Snapshot, scope: Scope) {
  const project = snapshot.projects.find(item => item.id === scope.projectId);
  const session = snapshot.sessions.find(item => item.id === scope.sessionId);
  if (!project || project.closed || !session) return;
  const { primaryMachineId, repositories, repository } = project.config;
  const machines = new Set([primaryMachineId, ...repositories.map(repo => repo.machineId)]);
  const worktree = session.phase !== "archived" && session.worktreeId
    ? snapshot.worktrees.find(item => item.id === session.worktreeId) : undefined;
  if (worktree) machines.add(worktree.primaryMachineId);
  const panes = worktree && snapshot.panes.filter(pane => pane.worktreeId === worktree.id).map(pane => {
    machines.add(pane.machineId);
    return [pane.id, pane.machineId, pane.role?.agent, pane.state.kind === "closed"];
  });
  const routes = Array.from(machines, id => {
    const machine = findMachine(snapshot.machines, id);
    return [id, machine?.id, machine?.hcMachineId, machine?.connection];
  });
  return JSON.stringify([primaryMachineId, repositories, repository, routes, session.phase, session.worktreeId,
    worktree?.primaryMachineId, worktree?.archiveProgress.status, worktree?.activity.kind, panes]);
}

export class ProjectTerminalStore {
  private state = createStore<State>(() => empty);
  private scope?: Scope;
  private selected = new Map<string, string>();
  private pending = new Set<string>();
  private probe = 0;
  private opening = false;

  constructor(private client: ControlClient, readonly terminals?: Terminals) {}

  getSnapshot = () => this.state.getState();

  subscribe(projectId: string, sessionId: string, listener: () => void) {
    const scope = this.scope = { projectId, sessionId };
    let inputs = rootInputs(this.client.store.getState().snapshot, scope);
    this.state.setState({ ...empty, selected: this.selected.get(projectId), busy: this.pending.has(projectId) }, true);
    const unsubscribe = this.state.subscribe(listener);
    const stop = this.client.store.subscribe(({ snapshot }, previous) => {
      if (scope !== this.scope || snapshot === previous.snapshot) return;
      if (this.opening && this.shells(projectId)?.length) this.opening = false;
      const next = rootInputs(snapshot, scope);
      if (inputs === next) return;
      inputs = next;
      if (inputs) void this.refresh(true);
      else this.probe++;
    });
    if (inputs) void this.refresh();
    return () => {
      stop();
      unsubscribe();
      if (this.scope !== scope) return;
      this.scope = undefined;
      this.state.setState(empty, true);
    };
  }

  private shells(projectId: string) {
    const { snapshot } = this.client.store.getState();
    if (!snapshot.projects.some(project => project.id === projectId && !project.closed)) return;
    return (snapshot.projectTerminals ?? []).filter(shell => shell.projectId === projectId);
  }

  async refresh(background = false) {
    const scope = this.scope;
    if (!scope) return;
    const probe = ++this.probe;
    if (!background) {
      this.opening = !this.pending.has(scope.projectId) && this.shells(scope.projectId)?.length === 0;
      this.state.setState({ loading: true, error: undefined });
    }
    try {
      const result = await this.client.call("projectTerminal.roots", scope);
      if (scope !== this.scope || probe !== this.probe) return;
      const root = preferred(result);
      this.state.setState({ loading: false, roots: result.roots, preferred: root });
      if (this.opening && root && this.shells(scope.projectId)?.length === 0) this.create(root);
    } catch {
      if (scope === this.scope && probe === this.probe && (!background || this.getSnapshot().loading)) {
        this.state.setState({ loading: false, error: "Could not load terminal directories." });
      }
    } finally {
      if (scope === this.scope && probe === this.probe) this.opening = false;
    }
  }

  select(id: string) {
    if (!this.scope) return;
    this.selected.set(this.scope.projectId, id);
    this.state.setState({ selected: id, error: undefined });
  }

  create(root: ProjectTerminalRoot) {
    void this.run(scope => this.client.call("projectTerminal.create", { ...scope, rootId: root.id }), true);
  }

  restart(id: string, rootId?: string) {
    void this.run(({ sessionId }) => this.client.call("projectTerminal.restart", { id, sessionId, rootId }));
  }

  close(id: string) {
    void this.run(() => this.client.call("projectTerminal.close", { id }));
  }

  private async run(action: (scope: Scope) => Promise<ProjectTerminal | null>, selectNew = false) {
    const scope = this.scope;
    if (!scope || this.pending.has(scope.projectId) || !this.shells(scope.projectId)) return;
    this.opening = false;
    const previous = this.getSnapshot().selected;
    this.pending.add(scope.projectId);
    this.state.setState({ busy: true, error: undefined });
    try {
      const shell = await action(scope);
      if (selectNew && this.scope?.projectId === scope.projectId && shell?.projectId === scope.projectId && this.getSnapshot().selected === previous) {
        this.select(shell.id);
      }
    } catch {
      if (this.scope?.projectId === scope.projectId) this.state.setState({ error: "Terminal request failed. Check the Machine and directory." });
    } finally {
      this.pending.delete(scope.projectId);
      if (this.scope?.projectId === scope.projectId) this.state.setState({ busy: false });
    }
  }
}
