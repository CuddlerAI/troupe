import type { ArchiveRecord, ConversationEntry, Entity, Layout, Pane, Session, Team, Worktree } from "../src/generated/contract";
import { FakeControl, type TranscriptRecord } from "./fake-control";

export const startingManager: Pick<Session, "managerTerminal" | "conversationState" | "managerState" | "managerMachineId" | "currentProfileId"> = {
  managerTerminal: null, conversationState: { kind: "stopped" }, managerState: { kind: "unknown", reason: "startup", lastLines: [] },
  managerMachineId: "machine:primary", currentProfileId: "cli-profile:dev",
};

export function replyingHistory() {
  const task = sessionScenario();
  const replyStartedAt = "2026-12-22T07:00:00Z";
  const { id: sessionId } = task.update({ conversationState: { kind: "replying" }, replyStartedAt,
    currentProfileId: "cli-profile:dev", managerMachineId: "machine:primary" });
  const entry = (id: string, turnId: string, content: ConversationEntry["content"], createdAt = replyStartedAt): ConversationEntry =>
    ({ id, sessionId, turnId, content, createdAt });
  const before = "2026-12-22T06:59:00Z";
  const older = [
    entry("older", "old", { kind: "user", text: "Check the logs." }, before),
    entry("delegate", "old", { kind: "subagent", stepId: "logs", text: "Read logs" }, before),
  ];
  const latest = Array.from({ length: 100 }, (_, i) =>
    entry("relay:" + i, "current", { kind: "manager", text: "Relay " + i + " is online.", options: [] }));
  latest[0] = entry("request", "current", { kind: "user", text: "Run the checks." });
  latest[50] = entry("late", "old", { kind: "subagentResult", stepId: "logs", head: "Logs read", truncated: false, omittedBytes: 0 });
  latest[99] = entry("running", "current", { kind: "command", stepId: "checks", command: "cargo test", running: true,
    head: "", truncated: false, omittedBytes: 0 });
  let release: (() => void) | undefined;
  task.control.handle("conversation.read", ({ cursor }) => {
    if (cursor) release = task.control.holdOnce("conversation.read");
    return { entries: cursor ? older : latest, totalEntries: latest.length + older.length, nextCursor: cursor ? null : "older" };
  });
  return { ...task, latest, older, replyStartedAt, async prepend() {
    await task.control.until(() => !!release);
    release!();
  } };
}

export function sessionScenario(control = new FakeControl()) {
  const publish = (entity: Entity) => control.emit({ kind: "domainChanged", change: { operation: "upsert", entity } });
  const projectId = "project:troupe";
  const managerId = "manager:rd";
  const team: Team = { id: "team:launch", projectId, config: { name: "Engineering team", roles: [
    { roleId: "role:rd", count: 2, cliOrder: ["cli-profile:dev"], overrides: "", skills: [] },
  ] } };
  publish({ resource: "project", value: { id: projectId, hostingAccess: "ready", config: { name: "Troupe",
    repository: "troupe", hostingUrl: "", integrationBranch: "main", primaryMachineId: "machine:primary",
    worktreeRoot: "/worktrees", rules: "", repositories: [] } } });
  publish({ resource: "manager", value: { id: managerId, projectId, config: { name: "Engineering Manager",
    handbook: "", scope: "Engineering", cliOrder: ["cli-profile:dev"], defaultTeamId: team.id } } });
  publish({ resource: "team", value: team });
  publish({ resource: "team", value: { ...team, id: "team:other", config: { ...team.config, name: "Backup group" } } });
  const launched: Pick<Session, "managerTerminal" | "conversationState" | "managerState"> = {
    managerTerminal: { machineId: "machine:primary", hcTerminalId: "primary/m1" },
    conversationState: { kind: "ready" }, managerState: { kind: "unknown", reason: "startup", lastLines: [] } };
  let session: Session = { id: "session:demo", managerId, managerShortId: "abc", name: "Workspace", phase: "draft",
    cliSessions: [], teamId: team.id, ...launched };
  let worktree: Worktree = { id: "wt:demo", sessionId: session.id, name: "feature", primaryMachineId: "machine:primary",
    frozenTeam: { team, roles: [{ id: "role:rd", config: { name: "RD frontend", instructions: "" } }], cliProfiles: [] },
    addedRoles: [],
    activity: { kind: "working" }, archiveProgress: { status: "notStarted" }, deliveryBranches: [] };
  function saveSession(value: Session) {
    session = value;
    publish({ resource: "session", value });
    return value;
  }
  function saveWorktree(value: Worktree) {
    worktree = value;
    publish({ resource: "worktree", value });
    return value;
  }
  function finish() {
    saveSession({ ...session, phase: "archived" });
    return saveWorktree({ ...worktree, archiveProgress: { status: "completed", pending: [] } });
  }
  control.handle("session.create", input => {
    saveSession({ ...session, managerId: input.managerId, name: input.name, teamId: input.teamId ?? team.id,
      managerTerminal: null, conversationState: { kind: "stopped" }, managerState: { kind: "closed" } });
    return saveSession({ ...session, ...launched });
  });
  control.handle("session.update", ({ config }) => saveSession({ ...session, name: config.name ?? session.name, teamId: config.teamId ?? session.teamId }));
  control.handle("session.archive", () => saveSession({ ...session, phase: "archived" }));
  control.handle("session.delete", ({ id }) => {
    control.emit({ kind: "domainChanged", change: { operation: "delete", key: { resource: "session", id } } });
    return null;
  });
  control.handle("session.relaunch", () => saveSession({ ...session,
    managerTerminal: { machineId: "machine:primary", hcTerminalId: "primary/m2" }, conversationState: { kind: "ready" },
    managerState: { kind: "known", activity: { kind: "idle" } } }));
  control.handle("worktree.retryPrepare", () => saveWorktree({ ...worktree, activity: { kind: "working" }, prepareTerminal: null }));
  control.handle("worktree.abandon", finish);
  control.handle("worktree.withdraw", finish);
  control.handle("worktree.archive", () => saveWorktree({ ...worktree, archiveProgress: { status: "running", step: "preflight" } }));
  return { control, managerId, projectId, update(change: Partial<Session>) {
    return saveSession({ ...session, ...change });
  }, updateWorktree(change: Partial<Worktree>) {
    return saveWorktree({ ...worktree, ...change });
  }, transcribe(...records: TranscriptRecord[]) {
    control.transcribe(session.id, ...records);
  }, start() {
    saveSession({ ...session, phase: "executing", worktreeId: worktree.id, teamId: team.id });
    saveWorktree(worktree);
    control.emit({ kind: "conversationAppended", entry: { id: "entry:launch", turnId: "turn:1", sessionId: session.id,
      createdAt: "2026-11-29T08:00:00Z", content: { kind: "worktreeStarted", worktreeId: worktree.id } } });
    publish({ resource: "team", value: { ...team, config: { name: "Renamed", roles: [] } } });
  }, arrange(panes: Pane[], layout: Layout) {
    for (const value of panes) publish({ resource: "pane", value });
    saveWorktree({ ...worktree, layout });
  }, archive(record: Omit<ArchiveRecord, "sessionId">) {
    publish({ resource: "archive", value: { ...record, sessionId: session.id } });
    return finish();
  }, fail() {
    saveWorktree({ ...worktree, prepareTerminal: { machineId: "machine:primary", hcTerminalId: "primary/t1" },
      activity: { kind: "blocked", reason: "error", message: "Setup command exited with code 19", actions: ["openTerminal", "retryPrepare", "abandon"] } });
  } };
}
