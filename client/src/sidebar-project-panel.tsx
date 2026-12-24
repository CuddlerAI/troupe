import { useContext, type ReactNode, type RefObject } from "react";
import type { ControlClient } from "./control-client";
import type { Health, Project } from "./generated/contract";
import { Icon } from "./icons";
import { sortWaitingTasks, taskSidebarLane, type SidebarGroupingMode, type SidebarTaskLane, type SidebarTaskStatus } from "./sidebar-progress";
import type { RailProject, ProgressSummary } from "./sidebar-project-rail";
import { TreeMenuButton, TreeMenus } from "./sidebar-tree-menu";
import { useRequest } from "./use-request";

const hostingLabels: Record<Health, string> = {
  ready: "Authorized",
  loginRequired: "gh / glab not signed in",
  missing: "gh / glab missing",
  failed: "Cannot list PRs",
  unsupported: "Unsupported host",
  unknown: "Not checked",
  outdated: "Outdated",
};

function hostingWarning(project: Project) {
  return project.hostingAccess !== "ready" && project.hostingAccess !== "unsupported";
}

function HostingAccess({ client, project }: { client: Pick<ControlClient, "call">; project: Project }) {
  const { busy, error, run } = useRequest();
  if (!hostingWarning(project)) return null;
  return <div className="tree-hosting-row">
    <span title={hostingLabels[project.hostingAccess]}>Hosting · {hostingLabels[project.hostingAccess]}</span>
    <button
      type="button"
      className="btn btn-ghost btn-xs"
      disabled={busy}
      aria-label={`Check hosting access for ${project.config.name}`}
      onClick={() => void run(() => client.call("project.checkHosting", { id: project.id }))}
    >
      {busy ? "Checking..." : "Check"}
    </button>
    {error && <p role="alert">{error}</p>}
  </div>;
}

export type StatusFilter = SidebarTaskLane | "all";

const filters = [["wait", "Wait"], ["working", "Run"], ["done", "Done"], ["all", "All"]] as const;
const lanes = [["wait", "Waiting"], ["working", "Running"], ["done", "Done"]] as const;
const progressSegments = ["blocked", "idle", "working", "done"] as const;

function waitToneClass(hasBlocked: boolean) {
  return hasBlocked ? "progress-blocked" : "progress-wait-calm";
}

function ProgressBar({ summary }: { summary: ProgressSummary }) {
  const { wait, blocked, idle, working, done } = summary;
  return <div className="sidebar-progress-bar" role="img"
    aria-label={`${wait} waiting (${blocked} needing input, ${idle} waiting for you), ${working} running, ${done} done`}>
    {progressSegments.map(kind => summary[kind] > 0 && <span key={kind} className={`progress-${kind}`}
      style={{ flexGrow: summary[kind] }} />)}
  </div>;
}

function ProjectHeader({ target, machine, selected, onSelectProject }: {
  target: RailProject["target"]; machine: string; selected: boolean; onSelectProject(id: string): void;
}) {
  const { actions } = useContext(TreeMenus)!;
  const { project, git } = target;
  const name = project.config.name;
  const branch = git ? project.config.integrationBranch || "git" : "folder";
  return <div className="project-focus-header">
    <div className="tree-project-header tree-action-row">
      <TreeMenuButton type="button" className="tree-project-row" title={name} target={target}
        aria-current={selected ? "page" : undefined} menuLabel={`Project actions: ${name}`}
        onClick={() => onSelectProject(project.id)}>
        <span className="tree-project-name">{name}</span><Icon name="arrow-up-right" size={14} />
      </TreeMenuButton>
    </div>
    <div className="project-meta mono">
      <span className="tree-project-kind" title={branch}><Icon name={git ? "git-branch" : "folder"} size={14} />{branch}</span>
      <span title={machine}><Icon name="laptop" size={14} />{machine}</span>
    </div>
    <HostingAccess key={project.id} project={project} client={actions.client} />
  </div>;
}

export function ProjectPanel({ focus, machine, selectedProjectId, onSelectProject, summary, filter, onFilter, mac, onOpenCommandPalette,
  filterInput, keyword, onKeyword, grouping, onGrouping, children, footer }: {
  focus?: RailProject; machine: string; selectedProjectId?: string; onSelectProject(id: string): void;
  summary: ProgressSummary; filter: StatusFilter; onFilter(value: StatusFilter): void;
  mac: boolean; onOpenCommandPalette(): void; filterInput: RefObject<HTMLInputElement | null>;
  keyword: string; onKeyword(value: string): void;
  grouping: SidebarGroupingMode; onGrouping(value: SidebarGroupingMode): void; children: ReactNode; footer?: ReactNode;
}) {
  const { actions } = useContext(TreeMenus)!;
  const manager = focus?.target.manager;
  const createLabel = focus && `New task in ${focus.target.project.config.name}`;
  const shortcut = mac ? "⌘K" : "Ctrl+K";
  return <div className={focus ? "project-focus-pane tree-project-group" : "project-focus-pane"}>
    {focus ? <ProjectHeader target={focus.target} machine={machine}
      selected={selectedProjectId === focus.target.project.id} onSelectProject={onSelectProject} />
      : <h2 className="overview-heading">All Projects</h2>}
    <div className="sidebar-progress-card">
      <div className="sidebar-progress-heading">
        <span>{focus ? "Project progress" : "Workspace pulse"}</span>
        <strong className="mono">{summary.done}/{summary.total} done · {summary.donePercent}%</strong>
      </div>
      <ProgressBar summary={summary} />
      <div className="progress-filters" role="group" aria-label="Task filter">
        {filters.map(([kind, label]) => {
          const count = summary[kind === "all" ? "total" : kind];
          const isWait = kind === "wait";
          const hasBlocked = isWait && summary.blocked > 0;
          const countClass = isWait ? waitToneClass(hasBlocked) : `progress-${kind}`;
          const title = isWait
            ? `Wait: ${summary.wait} (${summary.blocked} needing input, ${summary.idle} waiting for you)`
            : undefined;
          return <button key={kind} type="button" aria-label={`${label} ${count}`} aria-pressed={filter === kind}
            title={title} onClick={() => onFilter(filter === kind ? "all" : kind)}>
            <strong className={countClass}>
              {count}
              {hasBlocked && <span className="wait-alert-dot" aria-hidden="true" />}
            </strong>
            {label}
          </button>;
        })}
      </div>
    </div>
    <div className="tree-filter">
      {manager && <button type="button" className="btn tree-new-task" title={createLabel} aria-label={createLabel}
        onClick={() => actions.onCreateSession(manager.id)}><Icon name="plus" size={14} /></button>}
      <div className="tree-filter-field">
        <button type="button" className="tree-search-trigger" aria-label="Search workspace" aria-haspopup="dialog"
          title={`Search workspace (${shortcut})`} onClick={onOpenCommandPalette}><Icon name="search" size={14} /></button>
        <input ref={filterInput} className="input" type="search" aria-label="Filter projects and tasks"
          placeholder={focus ? "Filter tasks" : "Filter projects and tasks"}
          value={keyword} onChange={event => onKeyword(event.currentTarget.value)} />
        {keyword && <button type="button" className="tree-filter-clear" aria-label="Clear search text" title="Clear search text"
          onClick={() => { onKeyword(""); filterInput.current?.focus(); }}><Icon name="close" size={14} /></button>}
      </div>
      {focus && <div className="task-grouping" role="group" aria-label="Task grouping">
        {(["grouped", "flat"] as const).map(mode => {
          const label = mode === "grouped" ? "Grouped" : "Flat";
          return <button type="button" key={mode} aria-label={label} title={label} aria-pressed={mode === grouping}
            onClick={() => onGrouping(mode)}><Icon name={mode === "grouped" ? "grouped" : "list"} size={14} /></button>;
        })}
      </div>}
    </div>
    <nav className="sidebar-body session-sidebar" aria-label="Projects and Tasks">
      {children}
    </nav>
    {footer}
  </div>;
}

export function TaskLanes<T extends { kind: SidebarTaskStatus }>({ tasks, grouping, collapsed, onToggle, renderTask }: {
  tasks: T[]; grouping: SidebarGroupingMode; collapsed: Partial<Record<SidebarTaskLane, boolean>>;
  onToggle?(lane: SidebarTaskLane): void; renderTask(task: T): ReactNode;
}) {
  if (grouping === "flat") return <>{tasks.map(renderTask)}</>;
  return <>{lanes.map(([lane, label]) => {
    const matched = tasks.filter(task => taskSidebarLane(task.kind) === lane);
    if (!matched.length) return null;
    const rows = lane === "wait" ? sortWaitingTasks(matched) : matched;
    const blockedCount = lane === "wait" ? rows.filter(task => task.kind === "blocked").length : 0;
    const headerClass = lane === "wait" ? waitToneClass(blockedCount > 0) : `progress-${lane}`;
    const showSubBadge = lane === "wait" && blockedCount > 0 && blockedCount < rows.length;
    return <section key={lane} className="task-lane">
      <div className={`task-lane-header ${headerClass}`}>
        <button type="button" className="btn btn-ghost tree-caret-btn" aria-label={`Toggle ${label} tasks`}
          aria-expanded={!collapsed[lane]} disabled={!onToggle} onClick={() => onToggle?.(lane)}>
          <Icon name={collapsed[lane] ? "chevron-right" : "chevron-down"} size={14} />
        </button>
        <span>{label}</span><span>{rows.length}</span>
        {showSubBadge && <span className="lane-sub-badge">{`${blockedCount} blocked`}</span>}
      </div>
      {!collapsed[lane] && rows.map(renderTask)}
    </section>;
  })}</>;
}

export function ProjectCard({ item, onFocus }: { item: RailProject; onFocus(id: string): void }) {
  const { target, summary } = item;
  const { project } = target;
  return <div className="overview-project tree-action-row">
    <TreeMenuButton type="button" target={target} menuLabel={`Project actions: ${project.config.name}`}
      onClick={() => onFocus(project.id)} title={project.config.name}>
      <span className="overview-project-heading">
        <strong className="tree-project-name">{project.config.name}</strong>
        <span className="mono">{summary.done}/{summary.total} ({summary.donePercent}%)</span>
      </span>
      <ProgressBar summary={summary} />
      <span className="overview-counts">
        {filters.map(([kind, label]) => {
          if (kind === "all") return null;
          if (kind === "wait") {
            const hasBlocked = summary.blocked > 0;
            return <span key={kind} className={`${waitToneClass(hasBlocked)} overview-wait-chip`}>
              {summary.wait}{hasBlocked && <span className="wait-alert-dot" aria-hidden="true" />} wait
            </span>;
          }
          return <span key={kind} className={`progress-${kind}`}>{summary[kind]} {label.toLowerCase()}</span>;
        })}
        {hostingWarning(project) && <span className="progress-blocked">Auth needed</span>}
      </span>
    </TreeMenuButton>
  </div>;
}
