import { setTimeout as delay } from "node:timers/promises";
import {
  CONTRACT_VERSION,
  type BoardArchiveSummary,
  type BoardEvent,
  type BoardItem,
  type BoardReadResult,
  type BoardSummary,
  type BuiltInGuide,
  type ConversationContent,
  type ConversationPage,
  type Event,
  type EventRecord,
  type ProjectBoardState,
  type ResumeData,
  type ResumePage,
  type RpcMethods,
} from "../src/generated/contract";
import { emptyBoardSummary, mergeBoardItems, parseBoardRev } from "../src/board-sync";
import { applyEvent, initialDomain } from "../src/domain-state";
import { MAX_RPC, RpcFrames, type OpenPipe } from "../src/stdio";

type Method = keyof RpcMethods;
type Incoming = { [M in Method]: { id: number; method: M; params: RpcMethods[M]["params"] } }[Method];
export class FakeRpcError extends Error {
  constructor(message: string, readonly code: number, readonly data?: unknown) { super(message); }
}

export type TranscriptRecord = { user: string } | { toolUse: string } |
  { reply: string; replyDurationMs: number } |
  Exclude<ConversationContent, { kind: "user" | "hcNotice" | "forwarded" }>;

export interface FakeBoardData {
  rev?: string;
  baselineRev?: string;
  eventsPruned?: boolean;
  items: BoardItem[];
  events: BoardEvent[];
  summary?: BoardSummary;
  archiveSummary?: BoardArchiveSummary | null;
}

export class FakeControl {
  readonly requests: Incoming[] = [];
  contractVersion: string = CONTRACT_VERSION;
  controlVersion = "test";
  buildCommit?: string;
  buildChannel?: string;
  importLinksProblem?: string;
  controlMachineId?: string;
  controlHostName?: string | null;
  builtInGuides?: BuiltInGuide[];
  pageBytes = 3 * 1024 * 1024;
  readonly managerInput: { terminal: string; text: string }[] = [];
  readonly terminalFaults = new Map<string, "ended" | "unconfirmed">();
  heldSends?: (() => void)[];
  private domain = initialDomain();
  private history: EventRecord[] = [];
  private peers = new Set<{ ended(reason: string): void; push(record: EventRecord): void }>();
  private handlers = new Map<Method, (input: never) => unknown>();
  private held = new Map<Method, (() => void)[]>();
  private heldOnce = new Map<Method, { release?: () => void }>();
  private sentTexts = new Map<string, { text: string; turnId: string }[]>();
  private turns = new Map<string, string>();
  private toolTurns = new Map<string, string | undefined>();
  private boards = new Map<string, FakeBoardData>();
  private transcribed = 0;

  handle<M extends Method>(method: M, fn: (input: RpcMethods[M]["params"]["input"]) => RpcMethods[M]["result"]) {
    this.handlers.set(method, fn);
  }

  setBoard(sessionId: string, data: FakeBoardData) {
    const rev = data.rev ?? (data.events.length ? data.events[data.events.length - 1].rev : "0");
    this.boards.set(sessionId, {
      ...data,
      rev,
      baselineRev: data.baselineRev ?? (data.eventsPruned ? rev : "0"),
      eventsPruned: data.eventsPruned ?? false,
      summary: data.summary ?? emptyBoardSummary(),
    });
  }

  appendBoardEvent(sessionId: string, event: BoardEvent, summary: BoardSummary) {
    const existing = this.boards.get(sessionId) ?? {
      rev: "0",
      baselineRev: "0",
      eventsPruned: false,
      items: [],
      events: [],
      summary: emptyBoardSummary(),
      archiveSummary: null,
    };
    const nextItems = mergeBoardItems(existing.items, [event]);
    const nextEvents = [...existing.events, event];
    this.boards.set(sessionId, {
      ...existing,
      rev: event.rev,
      items: nextItems,
      events: nextEvents,
      summary,
    });
    this.emit({ kind: "boardChanged", sessionId, rev: event.rev, summary });
  }

  hold(method: Method) {
    this.held.set(method, []);
    return () => {
      const replies = this.held.get(method) ?? [];
      this.held.delete(method);
      for (const send of replies) send();
    };
  }

  holdOnce(method: Method) {
    const slot: { release?: () => void } = {};
    this.heldOnce.set(method, slot);
    return () => {
      this.heldOnce.delete(method);
      slot.release?.();
    };
  }

  emit(event: Event) {
    const sequence = String(BigInt(this.domain.sequence ?? "0") + 1n);
    const record = { sequence, event };
    this.domain = applyEvent(this.domain, record);
    this.history.push(record);
    for (const peer of this.peers) peer.push(record);
  }

  transcribe(sessionId: string, ...records: TranscriptRecord[]) {
    for (const record of records) {
      let content: ConversationContent | undefined;
      if ("user" in record) {
        const sentTexts = this.sentTexts.get(sessionId) ?? [];
        const sent = sentTexts.findIndex(input => input.text === record.user.trim());
        if (sent >= 0) this.turns.set(sessionId, sentTexts.splice(sent, 1)[0].turnId);
        else {
          this.turns.set(sessionId, `turn:record:${++this.transcribed}`);
          const tag = record.user.trimStart();
          content = { kind: /^<hc[ >]/.test(tag) ? "hcNotice" : /^<troupe[ >]/.test(tag) ? "forwarded" : "user", text: record.user };
        }
      } else if ("toolUse" in record) this.toolTurns.set(record.toolUse, this.turns.get(sessionId));
      else if ("reply" in record) content = { kind: "manager", text: record.reply, options: [] };
      else content = record;
      const started = content?.kind === "command" ? this.toolTurns.get(content.stepId) : undefined;
      if (content) this.emit({ kind: "conversationAppended", entry: { id: `entry:record:${++this.transcribed}`,
        ...("reply" in record ? { replyDurationMs: record.replyDurationMs } : {}),
        turnId: started ?? this.turns.get(sessionId) ?? `turn:record:${this.transcribed}`, sessionId, createdAt: new Date().toISOString(), content } });
    }
  }

  expireHistory() { this.history = []; }
  disconnect() { for (const peer of this.peers) peer.ended("Connection lost"); }

  private resume(cursor?: string | null): ResumeData {
    const latest = this.domain.sequence ?? "0";
    const floor = this.history.length ? BigInt(this.history[0].sequence) - 1n : BigInt(latest);
    if (cursor != null && BigInt(cursor) >= floor && BigInt(cursor) <= BigInt(latest))
      return { mode: "delta", events: this.history.filter(e => BigInt(e.sequence) > BigInt(cursor)), latest, importLinksProblem: this.importLinksProblem,
        controlMachineId: this.controlMachineId };
    const snapshot = this.builtInGuides
      ? { ...this.domain.snapshot, builtInGuides: this.builtInGuides }
      : this.domain.snapshot;
    return { mode: "snapshot", snapshot, latest, importLinksProblem: this.importLinksProblem, controlMachineId: this.controlMachineId };
  }

  private download(result: ResumeData | ConversationPage | BoardReadResult, id: number, pages: Map<string, ResumePage>) {
    const bytes = Buffer.from(JSON.stringify(result));
    const envelopeBytes = Buffer.byteLength(JSON.stringify({ jsonrpc: "2.0", id, result: null })) - 4;
    const forcePaging = this.pageBytes < 3 * 1024 * 1024 && bytes.length > this.pageBytes;
    if (!forcePaging && envelopeBytes + bytes.length <= MAX_RPC) return null;

    const prefix = `bytes:${id}:`;
    for (let offset = 0; offset < bytes.length; offset += this.pageBytes) {
      const end = Math.min(bytes.length, offset + this.pageBytes);
      pages.set(prefix + offset, {
        base64: bytes.subarray(offset, end).toString("base64"),
        nextCursor: end < bytes.length ? prefix + end : null,
      });
    }
    return prefix + "0";
  }

  open: OpenPipe = (data, ended) => {
    const pages = new Map<string, ResumePage>();
    const historyPages = new Map<string, ResumePage>();
    const boardPages = new Map<string, ResumePage>();
    const boardCursors = new Map<string, { sessionId: string; itemId: string | null; after: bigint; through: bigint; end: bigint; position: bigint }>();
    let boardCursorSeq = 0;
    const queued: EventRecord[] = [];
    let binding: "new" | "bound" | "checked" = "new";
    let subscription: "none" | "paging" | "live" = "none";
    const push = (record: EventRecord) => {
      if (subscription === "paging") queued.push(record);
      if (subscription === "live") {
        const notification = { jsonrpc: "2.0", method: "events.push", params: { record } };
        if (Buffer.byteLength(JSON.stringify(notification)) > MAX_RPC) ended("Event exceeds 16 MiB");
        else frames.send(notification);
      }
    };
    const frames = new RpcFrames(bytes => queueMicrotask(() => data(bytes)), value => {
      const incoming = value as Incoming;
      this.requests.push(incoming);
      const response = (result: unknown) => ({ jsonrpc: "2.0", id: incoming.id, result });
      const deliver = (frame: object) => {
        const once = this.heldOnce.get(incoming.method);
        if (once) {
          this.heldOnce.delete(incoming.method);
          once.release = () => frames.send(frame);
          return;
        }
        const replies = this.held.get(incoming.method);
        if (replies) replies.push(() => frames.send(frame));
        else frames.send(frame);
      };
      const reply = (result: unknown) => deliver(response(result));
      const reject = (code: number, message: string, data?: unknown) =>
        deliver({ jsonrpc: "2.0", id: incoming.id, error: { code, message, data } });
      if ((binding === "new" && incoming.method !== "client.hello") ||
          (binding === "bound" && incoming.method !== "control.info")) return reject(-32600, "Invalid handshake order");
      const handler = this.handlers.get(incoming.method);
      if (handler) {
        try { return reply(handler(incoming.params.input as never)); }
        catch (error) {
          if (error instanceof FakeRpcError) return reject(error.code, error.message, error.data);
          throw error;
        }
      }
      switch (incoming.method) {
        case "client.hello":
          binding = "bound";
          return reply(null);
        case "control.info":
          binding = "checked";
          return reply({ contractVersion: this.contractVersion, controlVersion: this.controlVersion, importLinksProblem: this.importLinksProblem,
            buildCommit: this.buildCommit, buildChannel: this.buildChannel,
            controlMachineId: this.controlMachineId, controlHostName: this.controlHostName });
        case "events.resume": {
          const result = this.resume(incoming.params.input.lastSequence);
          const cursor = this.download(result, incoming.id, pages);
          if (cursor) {
            subscription = "paging";
            return reply({ mode: "paged", latest: result.latest, cursor });
          }
          subscription = "live";
          return reply(result);
        }
        case "events.resumePage": {
          const page = pages.get(incoming.params.input.cursor);
          if (!page) return reject(-32602, "Unknown cursor");
          reply(page);
          if (!page.nextCursor) {
            subscription = "live";
            queued.splice(0).forEach(push);
          }
          return;
        }
        case "projectBoard.get": {
          const { projectId } = incoming.params.input;
          const { projects, managers, teams } = this.domain.snapshot;
          const project = projects.find(item => item.id === projectId);
          if (!project) return reject(-32602, "Unknown project");
          return reply({ projectId, revision: 0, undoDepth: 0, integrationBranch: project.config.integrationBranch ?? "",
            managers: managers.filter(manager => manager.projectId === projectId), teams: teams.filter(team => !team.projectId || team.projectId === projectId),
            widgets: [], layout: [], snapshots: {}, customWidgets: [], approvals: [], diagnostics: {} } satisfies ProjectBoardState);
        }
        case "projectBoard.close":
          return reply(null);
        case "explorer.roots":
          return reply({ roots: [], defaultRootId: null });
        case "explorer.list": {
          const { rootId, path } = incoming.params.input;
          return reply({ rootId: rootId ?? "project", path: path ?? "", entries: [], truncated: false });
        }
        case "explorer.search": {
          const { rootId, mode, query } = incoming.params.input;
          return reply({ rootId: rootId ?? "project", mode, query, files: [], matches: [], truncated: false });
        }
        case "explorer.readFile":
          return reject(-32004, "File not found");
        case "explorer.resolvePath": {
          const { target } = incoming.params.input;
          return reply({ status: "missing", rootId: null, path: target, displayPath: target });
        }
        case "board.read": {
          const input = incoming.params.input;
          if (!this.domain.snapshot.sessions.some(s => s.id === input.sessionId)) {
            return reject(-32602, "Unknown session");
          }
          const data = this.boards.get(input.sessionId);
          const summaryRecord = this.domain.boardSummaries[input.sessionId];
          const dataRev = data?.rev ?? "0";
          const useSummaryRecord = Boolean(summaryRecord && parseBoardRev(summaryRecord.rev) > parseBoardRev(dataRev));
          const rev = useSummaryRecord ? summaryRecord!.rev : dataRev;
          const summary = useSummaryRecord ? summaryRecord!.summary : (data?.summary ?? summaryRecord?.summary ?? emptyBoardSummary());
          const eventsPruned = data?.eventsPruned ?? false;
          const allEvents = eventsPruned ? [] : (data?.events ?? []);
          let result: BoardReadResult;
          if (input.mode === "summary") {
            result = { mode: "summary", rev, summary };
          } else if (input.mode === "current") {
            const limit = input.limit ?? 100;
            const start = Math.max(0, allEvents.length - limit);
            const slice = allEvents.slice(start);
            let nextCursor: string | null = null;
            if (start > 0) {
              const token = `board-cursor:${++boardCursorSeq}`;
              const earliest = parseBoardRev(slice[0].rev);
              boardCursors.set(token, {
                sessionId: input.sessionId,
                itemId: null,
                after: 0n,
                through: parseBoardRev(rev),
                end: earliest - 1n,
                position: 0n,
              });
              nextCursor = token;
            }
            result = {
              mode: "current",
              rev,
              baselineRev: data?.baselineRev ?? (eventsPruned ? rev : "0"),
              eventsPruned,
              items: data?.items ?? [],
              summary,
              events: slice,
              nextCursor,
              archiveSummary: data?.archiveSummary ?? null,
            };
          } else {
            const limit = input.limit ?? 100;
            const range = input.cursor
              ? boardCursors.get(input.cursor)
              : {
                  sessionId: input.sessionId,
                  itemId: input.itemId ?? null,
                  after: parseBoardRev(input.afterRev ?? "0"),
                  through: parseBoardRev(input.throughRev ?? rev),
                  end: parseBoardRev(input.throughRev ?? rev),
                  position: parseBoardRev(input.afterRev ?? "0"),
                };
            if (!range || range.sessionId !== input.sessionId) return reject(-32602, "Invalid board cursor");
            const filtered = allEvents.filter(ev => {
              const r = parseBoardRev(ev.rev);
              return r > range.position && r <= range.end && (!range.itemId || ev.itemId === range.itemId);
            });
            const slice = filtered.slice(0, limit);
            let nextCursor: string | null = null;
            if (filtered.length > limit) {
              const token = `board-cursor:${++boardCursorSeq}`;
              boardCursors.set(token, { ...range, position: parseBoardRev(slice[slice.length - 1].rev) });
              nextCursor = token;
            }
            result = {
              mode: "events",
              throughRev: String(range.through),
              eventsPruned,
              events: slice,
              nextCursor,
            };
          }
          const bytesCursor = this.download(result, incoming.id, boardPages);
          return reply(bytesCursor ? { mode: "paged", cursor: bytesCursor } : result);
        }
        case "board.readChunk": {
          const page = boardPages.get(incoming.params.input.cursor);
          return page ? reply(page) : reject(-32602, "Unknown board chunk cursor");
        }
        case "session.get": {
          const found = this.domain.snapshot.sessions.find(s => s.id === incoming.params.input.id);
          return found ? reply(found) : reject(-32602, "Unknown session");
        }
        case "worktree.get": {
          const found = this.domain.snapshot.worktrees.find(w => w.id === incoming.params.input.id);
          return found ? reply(found) : reject(-32602, "Unknown worktree");
        }
        case "conversation.read": {
          const { sessionId, cursor, limit } = incoming.params.input;
          const entries = this.domain.conversations[sessionId] ?? [];
          const end = cursor == null ? entries.length : entries.findIndex(entry => entry.id === cursor);
          if (end < 0 || limit < 1) return reject(-32602, "Invalid history page parameters");
          const start = Math.max(0, end - limit);
          const page = { entries: entries.slice(start, end), nextCursor: start > 0 ? entries[start].id : null, totalEntries: entries.length };
          const bytesCursor = this.download(page, incoming.id, historyPages);
          return reply(bytesCursor ? { mode: "paged", cursor: bytesCursor } : page);
        }
        case "conversation.send": {
          const { sessionId, text } = incoming.params.input;
          const session = this.domain.snapshot.sessions.find(item => item.id === sessionId);
          if (!session) return reject(-32602, "Unknown Session");
          if (session.phase === "archived") return reject(-32602, "Archived Sessions are read-only");
          const terminal = session.managerTerminal?.hcTerminalId;
          if (!terminal) return reject(-32602, "Manager has not started");
          const fault = this.terminalFaults.get(terminal);
          if (fault === "ended") return reject(-32602, "Manager stopped");
          this.managerInput.push({ terminal, text });
          const turnId = `turn:user:${this.managerInput.length}`;
          const id = `entry:user:${this.managerInput.length}`;
          const createdAt = new Date().toISOString();
          this.sentTexts.set(sessionId, [...this.sentTexts.get(sessionId) ?? [], { text: text.trim(), turnId }]);
          const finish = () => {
            if (fault) reject(-32000, "Delivery uncertain. Check the Manager terminal.");
            else reply(null);
            this.emit({ kind: "conversationAppended", entry: { id, turnId, sessionId, createdAt, content: { kind: "user", text } } });
          };
          if (this.heldSends) this.heldSends.push(finish);
          else finish();
          return;
        }
        case "conversation.readChunk": {
          const page = historyPages.get(incoming.params.input.cursor);
          return page ? reply(page) : reject(-32602, "Unknown cursor");
        }
        default: return reject(-32601, "Unknown method");
      }
    });
    const connection = { ended, push };
    this.peers.add(connection);
    return {
      write: bytes => queueMicrotask(() => frames.receive(bytes)),
      close: () => {
        this.peers.delete(connection);
        frames.close();
      },
    };
  };

  async until(condition: () => boolean) {
    const deadline = Date.now() + 5000;
    while (!condition()) {
      if (Date.now() >= deadline) throw Error("Timed out waiting for control plane event");
      await delay(2);
    }
  }
}
