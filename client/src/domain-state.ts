import type { Change, ConversationEntry, Event, EventRecord, Snapshot } from "./generated/contract";
import { parseBoardRev, type BoardSessionDetail, type BoardSummaryRecord } from "./board-sync";

export function emptySnapshot(): Snapshot {
  return {
    projects: [], managers: [], sessions: [], worktrees: [], panes: [], machines: [], teams: [],
    roles: [], cliProfiles: [], skillPacks: [], skillPackImports: [], machineProfiles: [], plugins: [], archives: [],
    projectTerminals: [], unrecognizedTerminals: [], builtInGuides: [],
  };
}

export interface HistoryProgress {
  status: "idle" | "loading" | "synced" | "failed" | "timeout";
  pages: number;
  loaded: number;
  totalEntries?: number;
  promoted?: boolean;
}

export const waitingHistory: HistoryProgress = { status: "loading", pages: 0, loaded: 0 };

export interface DomainState {
  sequence?: string;
  snapshotVersion: number;
  snapshot: Snapshot;
  historyCursors: Record<string, string | null>;
  historyGenerations: Record<string, string>;
  historyProgress: Record<string, HistoryProgress>;
  conversations: Record<string, ConversationEntry[]>;
  boardSummaries: Record<string, BoardSummaryRecord>;
  projectWidgetSequences: Record<string, string>;
  projectBoardRevisions: Record<string, number>;
  boardDetails: Record<string, BoardSessionDetail>;
  notices: Extract<Event, { kind: "notification" }>[];
  importLinksProblem: string | null;
  controlMachineId: string | null;
  controlHostName: string | null;
}

export function initialDomain(snapshotVersion = 0): DomainState {
  return {
    snapshotVersion,
    snapshot: emptySnapshot(),
    historyCursors: {},
    historyGenerations: {},
    historyProgress: {},
    conversations: {},
    boardSummaries: {},
    projectBoardRevisions: {},
    projectWidgetSequences: {},
    boardDetails: {},
    notices: [],
    importLinksProblem: null,
    controlMachineId: null,
    controlHostName: null,
  };
}

function entityId(row: { id: string } | { sessionId: string }): string {
  return "id" in row ? row.id : row.sessionId;
}

function changeEntity(snapshot: Snapshot, change: Change): Snapshot {
  const entity = change.operation === "upsert" ? change.entity : change.key;
  const collection = `${entity.resource}s` as const;
  const current = snapshot[collection] ?? [];
  if (!("value" in entity)) {
    const id = entityId(entity);
    return { ...snapshot, [collection]: current.filter(row => entityId(row) !== id) };
  }
  const value = entity.value;
  const id = entityId(value);
  const rows = [...current];
  const index = rows.findIndex(row => entityId(row) === id);
  if (index < 0) rows.push(value);
  else rows[index] = value;
  return { ...snapshot, [collection]: rows };
}

export function applyEvent(state: DomainState, { sequence, event }: EventRecord): DomainState {
  if (!/^[1-9]\d*$/.test(sequence)) throw Error("Invalid event sequence");
  if (BigInt(sequence) <= BigInt(state.sequence ?? "0")) return state;
  if (BigInt(sequence) !== BigInt(state.sequence ?? "0") + 1n) throw Error("Non-contiguous event sequence");
  const next = { ...state, sequence };
  const snapshot = state.snapshot;
  switch (event.kind) {
    case "projectCollectorApprovalChanged":
    case "projectWidgetSnapshotChanged":
      next.projectWidgetSequences = { ...state.projectWidgetSequences, [event.projectId]: sequence };
      break;
    case "projectBoardChanged":
      next.projectBoardRevisions = { ...state.projectBoardRevisions, [event.projectId]: event.revision };
      break;
    case "boardChanged": {
      const incomingRev = parseBoardRev(event.rev);
      const existing = state.boardSummaries[event.sessionId];
      if (!existing || incomingRev > parseBoardRev(existing.rev)) {
        next.boardSummaries = {
          ...state.boardSummaries,
          [event.sessionId]: { rev: event.rev, summary: event.summary },
        };
      }
      break;
    }
    case "domainChanged":
      next.snapshot = changeEntity(snapshot, event.change);
      if (event.change.operation === "upsert" && event.change.entity.resource === "session") {
        const { id, phase } = event.change.entity.value;
        if (!state.historyProgress[id]) next.historyProgress = {
          ...state.historyProgress, [id]: { ...waitingHistory, status: phase === "archived" ? "idle" : "synced" },
        };
      }
      if (event.change.operation === "delete" && event.change.key.resource === "project") {
        next.projectBoardRevisions = { ...state.projectBoardRevisions };
        delete next.projectBoardRevisions[event.change.key.id];
        next.projectWidgetSequences = { ...state.projectWidgetSequences };
        delete next.projectWidgetSequences[event.change.key.id];
      }
      if (event.change.operation === "delete" && event.change.key.resource === "session") {
        next.conversations = { ...state.conversations };
        delete next.conversations[event.change.key.id];
        next.historyCursors = { ...state.historyCursors };
        delete next.historyCursors[event.change.key.id];
        next.historyGenerations = { ...state.historyGenerations };
        delete next.historyGenerations[event.change.key.id];
        next.historyProgress = { ...state.historyProgress };
        delete next.historyProgress[event.change.key.id];
        if (event.change.key.id in state.boardSummaries) {
          next.boardSummaries = { ...state.boardSummaries };
          delete next.boardSummaries[event.change.key.id];
        }
        if (event.change.key.id in state.boardDetails) {
          next.boardDetails = { ...state.boardDetails };
          delete next.boardDetails[event.change.key.id];
        }
      }
      break;
    case "paneStateChanged":
      next.snapshot = { ...snapshot, panes: snapshot.panes.map(p => p.id === event.paneId ? { ...p, state: event.state } : p) };
      break;
    case "machineConnection":
      next.snapshot = { ...snapshot, machines: snapshot.machines.map(m => m.id === event.machineId ? { ...m, connection: event.status } : m) };
      break;
    case "unrecognizedTerminalsChanged":
      next.snapshot = { ...snapshot, unrecognizedTerminals: event.terminals };
      break;
    case "skillPackImportsChanged":
      next.snapshot = { ...snapshot, skillPackImports: event.imports };
      break;
    case "importLinksProblemChanged":
      next.importLinksProblem = event.problem;
      break;
    case "controlMachineChanged":
      next.controlMachineId = event.controlMachineId ?? null;
      break;
    case "conversationRewound": {
      const { sessionId, beforeEntryId } = event;
      const entries = state.conversations[sessionId] ?? [];
      const index = entries.findIndex(entry => entry.id === beforeEntryId);
      const reload = index < 0 || state.historyCursors[sessionId] !== undefined;
      next.conversations = { ...state.conversations, [sessionId]: reload ? [] : entries.slice(0, index) };
      if (reload) {
        next.historyCursors = { ...state.historyCursors, [sessionId]: null };
        next.historyGenerations = { ...state.historyGenerations, [sessionId]: sequence };
        next.historyProgress = { ...state.historyProgress, [sessionId]: waitingHistory };
      }
      break;
    }
    case "conversationAppended": {
      const entry = event.entry;
      const entries = state.conversations[entry.sessionId] ?? [];
      if (!entries.some(e => e.id === entry.id))
        next.conversations = { ...state.conversations, [entry.sessionId]: [...entries, entry] };
      next.snapshot = { ...snapshot, sessions: snapshot.sessions.map(session =>
        session.id === entry.sessionId ? { ...session, lastActivityAt: entry.createdAt } : session) };
      break;
    }
    case "notification":
      next.notices = [...state.notices, event];
      break;
    default:
      throw Error("Unknown event kind");
  }
  return next;
}
