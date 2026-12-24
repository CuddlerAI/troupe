import type { Session, Snapshot, Team } from "./generated/contract";

export function isManagerStarting(session: Session) {
  return session.phase !== "archived" && !session.managerTerminal
    && session.managerState.kind === "unknown" && session.managerState.reason === "startup";
}

export function canDispatchToManager(session: Session) {
  return isManagerStarting(session) || (!!session.managerTerminal && session.conversationState.kind !== "stopped");
}

export function resolveSessionTeam(snapshot: Snapshot, session: Session): { effectiveTeamId: string; team?: Team; isMissing: boolean } {
  const manager = snapshot.managers.find(item => item.id === session.managerId);
  const effectiveTeamId = session.teamId || manager?.config.defaultTeamId || "";
  const team = manager && effectiveTeamId ? snapshot.teams.find(item => item.id === effectiveTeamId && item.projectId === manager.projectId) : undefined;
  return { effectiveTeamId, team, isMissing: Boolean(effectiveTeamId && !team) };
}

export function projectSessions(snapshot: Snapshot, projectId: string) {
  const managers = new Set(snapshot.managers.filter(manager => manager.projectId === projectId).map(manager => manager.id));
  return snapshot.sessions.filter(session => managers.has(session.managerId));
}

export function closedManagerIds(snapshot: Snapshot) {
  const closed = new Set(snapshot.projects.filter(project => project.closed).map(project => project.id));
  return new Set(snapshot.managers.filter(manager => closed.has(manager.projectId)).map(manager => manager.id));
}
