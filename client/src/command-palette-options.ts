import { searchRelevance } from "./composer-suggestions";
import type { Snapshot } from "./generated/contract";
import { closedManagerIds } from "./project-sessions";
import { pendingTargets, phaseLabels, sessionRolesAndPanes, type SessionTarget, type SessionView } from "./workspace-sidebar";

const quickActions = {
  "new-project": "New Project",
  "new-task": "New task",
  settings: "Settings",
  roles: "Settings: Roles",
  "toggle-view": "Switch to Board",
  "toggle-left": "Toggle left sidebar",
  "toggle-right": "Toggle right sidebar",
  shortcuts: "Keyboard shortcuts",
  find: "Find in view",
  "settings-browser": "Settings: Browser",
  "browser-external": "Browser: External browser",
  "browser-split": "Browser: Troupe split pane",
  "theme-light": "Theme: Light",
  "theme-dark": "Theme: Dark",
  "theme-auto": "Theme: Auto (Follow System)",
} as const;

export type QuickAction = keyof typeof quickActions;

export interface PaletteNavigation {
  onSelectProject(id: string): void;
  onSelectTarget(target: SessionTarget): void;
  activeView?: SessionView;
  actions: Partial<Record<QuickAction, () => void>>;
}

interface PaletteOption {
  id: string;
  name: string;
  detail?: string;
  badge?: string;
  select(): void;
}

interface PaletteGroup {
  label: string;
  options: PaletteOption[];
}

export function workspaceCommands(snapshot: Snapshot, { onSelectProject, onSelectTarget, activeView, actions }: PaletteNavigation): PaletteGroup[] {
  const waiting = new Map<string, PaletteOption>();
  const sessions: PaletteOption[] = [];
  const rolesAndPanes: PaletteOption[] = [];
  const closedManagers = closedManagerIds(snapshot);
  const projects = snapshot.projects.filter(project => !project.closed).map(project => ({
    id: "project:" + project.id, name: project.config.name, select: () => onSelectProject(project.id),
  }));
  const projectNames = new Map(snapshot.projects.map(project => [project.id, project.config.name]));
  const managerProjects = new Map(snapshot.managers.map(manager => [manager.id, manager.projectId]));

  for (const session of snapshot.sessions) {
    if (closedManagers.has(session.managerId)) continue;
    const projectId = managerProjects.get(session.managerId);
    const projectName = (projectId && projectNames.get(projectId)) || "Unknown Project";
    const location = projectName + " / " + session.name;
    const info = session.phase === "archived" ? undefined : sessionRolesAndPanes(snapshot, session);
    sessions.push({
      id: "session:" + session.id, name: session.name, detail: projectName, badge: phaseLabels[session.phase],
      select: () => onSelectTarget({ id: session.id, projectId, view: "chat", split: null, managerTerminal: false }),
    });
    if (!info) continue;

    for (const target of pendingTargets(snapshot, session).pending) {
      const paneId = target.split?.kind === "instance" ? target.split.paneId : undefined;
      const pane = paneId ? info.activePanes.find(item => item.id === paneId) : undefined;
      const id = pane ? "waiting-pane:" + pane.id : "waiting-session:" + session.id;
      waiting.set(id, { id, name: pane?.name ?? session.name, detail: pane ? location : projectName,
        badge: pane ? "Pane" : "Task", select: () => onSelectTarget(target) });
    }

    const instance = (paneId: string): SessionTarget => ({
      id: session.id, projectId, split: { kind: "instance", paneId, configOpen: false }, inspectorTab: "terminal", focus: "terminal",
    });
    for (const [roleId, panes] of info.rolePanes) {
      const roleName = info.roleMap.get(roleId)?.config.name ?? roleId;
      rolesAndPanes.push({
        id: "role:" + JSON.stringify([session.id, roleId]), name: roleName, detail: location, badge: "Role",
        select: () => onSelectTarget(panes.length === 1 ? instance(panes[0].id)
          : { id: session.id, projectId, split: { kind: "role-grid", roleId, configOpen: false } }),
      });
    }
    for (const pane of info.activePanes) {
      const role = pane.role && info.roleMap.get(pane.role.roleId);
      rolesAndPanes.push({
        id: "pane:" + pane.id, name: pane.name, detail: role ? location + " / " + role.config.name : location, badge: "Pane",
        select: () => onSelectTarget(instance(pane.id)),
      });
    }
  }

  const commands: PaletteOption[] = [];
  for (const key of Object.keys(quickActions) as QuickAction[]) {
    const select = actions[key];
    const name = key === "toggle-view" && activeView === "board" ? "Switch to Chat" : quickActions[key];
    if (select) commands.push({ id: "action:" + key, name, select });
  }
  return [
    { label: "Waiting for input", options: [...waiting.values()] },
    { label: "Projects", options: projects },
    { label: "Sessions / Tasks", options: sessions },
    { label: "Roles & Panes", options: rolesAndPanes },
    { label: "Quick actions", options: commands },
  ].filter(group => group.options.length > 0);
}

export function searchCommands(groups: PaletteGroup[], query: string): PaletteGroup[] {
  const terms = query.trim().toLowerCase().split(/\s+/);
  if (!terms[0]) return groups;
  return groups.map(group => {
    const matches = group.options.map(option => {
      const description = [option.detail, option.badge, group.label].filter(Boolean).join(" ");
      const score = terms.reduce((sum, term) => sum + searchRelevance({ name: option.name, description }, term), 0);
      return { option, score };
    }).filter(match => Number.isFinite(match.score)).sort((a, b) => a.score - b.score);
    return { label: group.label, options: matches.map(match => match.option), score: matches[0]?.score ?? Infinity };
  }).filter(group => group.options.length > 0).sort((a, b) => a.score - b.score);
}
