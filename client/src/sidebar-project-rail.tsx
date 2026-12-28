import type { ReactNode } from "react";
import { Icon } from "./icons";
import { projectMonogram, type projectProgressSummary } from "./sidebar-progress";
import { TreeMenuButton } from "./sidebar-tree-menu";
import type { TreeMenuTarget } from "./tree-context-menu";

export type ProgressSummary = ReturnType<typeof projectProgressSummary>;
export interface RailProject {
  target: Extract<TreeMenuTarget, { kind: "project" }>;
  summary: ProgressSummary;
}

function ProjectRing({ summary }: { summary: ProgressSummary }) {
  const segments = [
    ["done", summary.done, 0],
    ["working", summary.working, summary.done],
    ["wait", summary.wait, summary.done + summary.working],
  ] as const;
  return <svg className="rail-progress" viewBox="0 0 36 36" fill="none" strokeWidth={summary.total === 0 ? 1.5 : 2} aria-hidden="true">
    <circle cx={18} cy={18} r={16} stroke="var(--border)" />
    {segments.map(([kind, count, offset]) => count > 0 && <circle key={kind} cx={18} cy={18} r={16}
      pathLength={summary.total} stroke="currentColor" className={`progress-${kind}`}
      strokeDasharray={`${count} ${summary.total}`} strokeDashoffset={-offset} />)}
  </svg>;
}

function BlockedBadge({ count }: { count: number }) {
  return count > 0 ? <span className="rail-blocked">{count}</span> : null;
}

export function SidebarProjectRail({ projects, blocked, current, onFocus, onOpenNewProject, footer }: {
  projects: RailProject[];
  blocked: number;
  current: string | null;
  onFocus(id: string | null): void;
  onOpenNewProject(): void;
  footer?: ReactNode;
}) {
  const overview = blocked ? `All projects overview · ${blocked} waiting` : "All projects overview";
  return <nav className="project-rail" aria-label="Project navigation">
    <button type="button" className="project-tile" aria-label="All projects overview" title={overview}
      aria-current={current === null || undefined} onClick={() => onFocus(null)}>
      <Icon name="layers" size={16} /><BlockedBadge count={blocked} />
    </button>
    <span className="rail-sep" aria-hidden="true" />
    <div className="rail-scroll">
      <div className="rail-projects">
        {projects.map(({ target, summary }) => {
          const { id, config: { name } } = target.project;
          return <TreeMenuButton type="button" className="project-tile" key={id} target={target}
            data-empty={summary.total === 0 || undefined} data-has-wait={summary.wait > 0 || undefined}
            title={`${name} · ${summary.done}/${summary.total} done · ${summary.wait} wait`}
            aria-label={`Focus project: ${name}`} aria-current={current === id || undefined} onClick={() => onFocus(id)}>
            <ProjectRing summary={summary} />
            {projectMonogram(name)}
            <BlockedBadge count={summary.blocked} />
          </TreeMenuButton>;
        })}
      </div>
      <button type="button" className="project-tile" aria-label="New project" title="New project" onClick={onOpenNewProject}>
        <Icon name="plus" size={16} />
      </button>
    </div>
    {footer}
  </nav>;
}
