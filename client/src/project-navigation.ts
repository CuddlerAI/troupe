import type { WorkspaceStorage } from "./control-storage";
import type { Snapshot } from "./generated/contract";
import { projectSessions } from "./project-sessions";
import { taskProgressLookup, type SidebarTaskStatus } from "./sidebar-progress";

type RecentSessions = Record<string, string[]>;
const recentKey = "troupe.lastSessionByProject";
const maxRecent = 10;
const coldStartPriority: readonly SidebarTaskStatus[] = ["blocked", "working", "done", "idle"];

export function loadRecentSessions(storage?: Pick<WorkspaceStorage, "getItem">): RecentSessions {
  try {
    const raw = storage?.getItem(recentKey);
    const value: unknown = raw && JSON.parse(raw);
    if (!value || typeof value !== "object" || Array.isArray(value)) return {};
    return Object.fromEntries(Object.entries(value).flatMap(([projectId, ids]) => {
      if (!Array.isArray(ids)) return [];
      const valid = ids.filter((id): id is string => typeof id === "string");
      return [[projectId, [...new Set(valid)].slice(0, maxRecent)]];
    }));
  } catch {
    return {};
  }
}

export function saveRecentSessions(storage: Pick<WorkspaceStorage, "setItem"> | undefined, recent: RecentSessions) {
  try {
    storage?.setItem(recentKey, JSON.stringify(recent));
  } catch {
  }
}

export function rememberSession(recent: RecentSessions, projectId: string, sessionId: string): RecentSessions {
  const ids = recent[projectId] ?? [];
  if (ids[0] === sessionId) return recent;
  return { ...recent, [projectId]: [sessionId, ...ids.filter(id => id !== sessionId)].slice(0, maxRecent) };
}

export function resolveProjectSwitchTarget(snapshot: Snapshot, projectId: string, recentByProject: RecentSessions) {
  const sessions = projectSessions(snapshot, projectId).filter(session => session.phase !== "archived");
  if (!sessions.length) return { kind: "project", id: projectId } as const;
  for (const id of recentByProject[projectId] ?? []) {
    if (sessions.some(session => session.id === id)) return { kind: "session", id } as const;
  }

  const progress = taskProgressLookup(snapshot);
  const first = new Map<SidebarTaskStatus, string>();
  for (const session of sessions) {
    const { kind } = progress(session);
    if (!first.has(kind)) first.set(kind, session.id);
  }
  for (const kind of coldStartPriority) {
    const id = first.get(kind);
    if (id) return { kind: "session", id } as const;
  }
  return { kind: "project", id: projectId } as const;
}
