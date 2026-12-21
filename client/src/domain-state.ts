import type { Change, ConversationEntry, Event, EventRecord, Snapshot } from "./generated/contract";
import { parseBoardRev, type BoardSessionDetail, type BoardSummaryRecord } from "./board-sync";

export function emptySnapshot(): Snapshot {
  return {
    projects: [], managers: [], sessions: [], worktrees: [], panes: [], machines: [], teams: [],
    roles: [], cliProfiles: [], skillPacks: [], machineProfiles: [], orgRegistries: [], plugins: [], archives: [],
    projectTerminals: [], unrecognizedTerminals: [],
  };
}

export interface DomainState {
  sequence?: string;
  snapshotVersion: number;
  snapshot: Snapshot;
  historyCursors: Record<string, string | null>;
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
  const resource = change.operation === "upsert" ? change.entity.resource : change.key.resource;
  const collection = resource === "orgRegistry" ? "orgRegistries" : `${resource}s` as const;
  const current = snapshot[collection] ?? [];
  if (change.operation === "delete") {
    const id = entityId(change.key);
    return { ...snapshot, [collection]: current.filter(row => entityId(row) !== id) };
  }
  const value = change.entity.value;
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
    case "importLinksProblemChanged":
      next.importLinksProblem = event.problem;
      break;
    case "controlMachineChanged":
      next.controlMachineId = event.controlMachineId ?? null;
      break;
    case "conversationAppended": {
      const entry = event.entry;
      const entries = state.conversations[entry.sessionId] ?? [];
      if (!entries.some(e => e.id === entry.id))
        next.conversations = { ...state.conversations, [entry.sessionId]: [...entries, entry] };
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
