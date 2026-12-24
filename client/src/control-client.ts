import type { ControlDiagnosticKind } from "./control-profiles";
import { compare, valid } from "semver";
import { createStore } from "zustand/vanilla";
import { CONTRACT_VERSION, type BoardEvent, type BoardItem, type ControlInfo, type ConversationEntry, type EventRecord, type RpcMethods, type Session, type Worktree } from "./generated/contract";
import {
  emptyBoardSummary,
  mergeBoardItems,
  mergeContiguousForward,
  mergeOlderEvents,
  parseBoardRev,
  validateContiguousEvents,
  type BoardSessionDetail,
} from "./board-sync";
import { clearRewoundQuote, reconcileDraftQuote } from "./conversation-drafts";
import { applyEvent, initialDomain } from "./domain-state";
import { readBoard, readHistoryPage, resume, type DecodedBoardReadResult } from "./resume";
import { RpcSession } from "./rpc-session";
import type { OpenPipe, PowerEvent } from "./stdio";

export type Status = "offline" | "connecting" | "connected";
type CreatedResource = "project" | "team" | "manager" | "session";

function initialConnection() {
  return {
    ...initialDomain(), status: "offline" as Status, detail: "",
    controlVersion: undefined as string | undefined,
    controlInfo: undefined as ControlInfo | undefined,
    requiredControlVersion: undefined as string | undefined,
    controlAhead: undefined as string | undefined,
    upgradingTo: undefined as string | undefined,
    upgradeNotice: undefined as string | undefined,
    diagnostic: undefined as ControlDiagnosticKind | undefined,
  };
}

export class ControlClient {
  readonly store = createStore(initialConnection);
  scope: string;
  private editing = false;
  private session?: RpcSession;
  private readonly pendingCreates = new Set<{ resource: CreatedResource; deleted: Set<string> }>();
  private retry?: ReturnType<typeof setTimeout>;
  private boardEpoch = 0;
  private detailTokenSeq = 0;
  private summaryLoaded = new Map<string, number>();
  private summaryInFlight = new Set<string>();
  private detailTokens = new Map<string, number>();
  private catchUpInFlight = new Map<string, number>();
  private gapRetried = new Set<string>();
  private boardWatchers = new Map<string, number>();

  constructor(private open: OpenPipe, readonly clientId: string, private retryMs = 1500, scope = "default") {
    this.scope = scope;
  }

  call<M extends keyof RpcMethods>(method: M, input: RpcMethods[NoInfer<M>]["params"]["input"]) {
    if (!this.session || this.store.getState().status !== "connected") return Promise.reject(new Error("Control plane is not connected"));
    return this.session.call(method, input);
  }

  createProject(input: RpcMethods["project.create"]["params"]["input"]) {
    return this.createEntity("project", input, "This project is no longer available.");
  }

  createTeam(input: RpcMethods["team.create"]["params"]["input"]) {
    return this.createEntity("team", input, "This project team is no longer available.");
  }

  createManager(input: RpcMethods["manager.create"]["params"]["input"]) {
    return this.createEntity("manager", input, "This Manager is no longer available.");
  }

  createSession(input: RpcMethods["session.create"]["params"]["input"]) {
    return this.createEntity("session", input, "This task is no longer available.");
  }

  private async createEntity<R extends CreatedResource>(
    resource: R, input: RpcMethods[`${R}.create`]["params"]["input"], unavailable: string,
  ): Promise<RpcMethods[`${R}.create`]["result"]> {
    const rpc = this.session;
    const pending = { resource, deleted: new Set<string>() };
    this.pendingCreates.add(pending);
    try {
      const created = await this.call(`${resource}.create`, input);
      if (rpc !== this.session || pending.deleted.has(created.id)) throw new Error(unavailable);
      const { snapshot } = this.store.getState();
      const key = `${resource}s` as const;
      const current = snapshot[key].find(item => item.id === created.id);
      if (current) return current;
      this.store.setState({ snapshot: { ...snapshot, [key]: [...snapshot[key], created] } });
      return created;
    } finally {
      this.pendingCreates.delete(pending);
    }
  }

  start() {
    if (this.session) return;
    clearTimeout(this.retry);
    this.store.setState({ status: "connecting", controlVersion: undefined, requiredControlVersion: undefined });
    const buffered: EventRecord[] = [];
    try {
      const session = new RpcSession(this.open, record => {
        if (this.session !== session) return;
        if (this.store.getState().status === "connecting") buffered.push(record);
        else {
          const before = this.store.getState();
          const next = applyEvent(before, record);
          this.store.setState(next);
          if (record.event.kind === "conversationRewound" && next !== before) {
            const id = record.event.sessionId;
            clearRewoundQuote(id, before.conversations[id] ?? [], record.event.beforeEntryId);
            if (next.historyGenerations[id] !== before.historyGenerations[id]) {
              void this.restoreHistory(session, id, next.historyGenerations[id]).catch(error => {
                if (this.session === session) this.disconnect(String(error));
              });
            }
          }
          this.handleLiveBoardRecord(record);
        }
      }, (reason, kind) => {
        if (this.session === session) this.disconnect(reason, kind);
      }, ({ targetVersion, breaking }) => {
        if (this.session !== session || !valid(targetVersion)) return;
        const update = breaking ? " Update Troupe to reconnect after the upgrade." : "";
        this.store.setState({ upgradeNotice: `The control plane is upgrading to v${targetVersion}.${update}` });
      });
      this.session = session;
      void this.bind(session, buffered).catch(error => {
        if (this.session === session) this.disconnect(String(error));
      });
    } catch (error) {
      this.disconnect(String(error));
    }
  }

  private resetBoardTracking() {
    this.boardEpoch += 1;
    this.summaryLoaded.clear();
    this.summaryInFlight.clear();
    this.detailTokens.clear();
    this.catchUpInFlight.clear();
    this.gapRetried.clear();
  }

  private isBoardWatched(sessionId: string): boolean {
    return (this.boardWatchers.get(sessionId) ?? 0) > 0;
  }

  linkItem(input: RpcMethods["board.linkItem"]["params"]["input"]) {
    return this.call("board.linkItem", input);
  }

  unlinkItem(input: RpcMethods["board.unlinkItem"]["params"]["input"]) {
    return this.call("board.unlinkItem", input);
  }

  applyBoardItem(item: BoardItem): BoardItem | undefined {
    const { boardDetails } = this.store.getState();
    const detail = boardDetails[item.sessionId];
    const current = detail?.items.find(row => row.itemId === item.itemId);
    if (!current || current.version >= item.version) return current;
    const items = detail.items.map(row => row === current ? item : row);
    this.store.setState({ boardDetails: { ...boardDetails, [item.sessionId]: { ...detail, items } } });
    void this.loadBoard(item.sessionId, { force: true });
    return item;
  }

  watchBoard(sessionId: string): () => void {
    this.boardWatchers.set(sessionId, (this.boardWatchers.get(sessionId) ?? 0) + 1);
    void this.loadBoard(sessionId);
    let released = false;
    return () => {
      if (released) return;
      released = true;
      const remaining = (this.boardWatchers.get(sessionId) ?? 1) - 1;
      if (remaining <= 0) this.boardWatchers.delete(sessionId);
      else this.boardWatchers.set(sessionId, remaining);
    };
  }

  private evictBoardDetail(sessionId: string) {
    this.detailTokens.delete(sessionId);
    this.catchUpInFlight.delete(sessionId);
    this.gapRetried.delete(sessionId);
    const state = this.store.getState();
    if (!state.boardDetails[sessionId]) return;
    const boardDetails = { ...state.boardDetails };
    delete boardDetails[sessionId];
    this.store.setState({ boardDetails });
  }

  private handleLiveBoardRecord(record: EventRecord) {
    if (record.event.kind === "domainChanged") {
      if (record.event.change.operation === "delete" && "id" in record.event.change.key) {
        const { resource, id } = record.event.change.key;
        for (const pending of this.pendingCreates) {
          if (pending.resource === resource) pending.deleted.add(id);
        }
      }
      if (record.event.change.operation === "delete" && record.event.change.key.resource === "session") {
        const id = record.event.change.key.id;
        this.summaryLoaded.delete(id);
        this.summaryInFlight.delete(id);
        this.detailTokens.delete(id);
        this.catchUpInFlight.delete(id);
        this.gapRetried.delete(id);
        return;
      }
      if (record.event.change.operation === "upsert") {
        const entity = record.event.change.entity;
        if (entity.resource === "archive") {
          const id = entity.value.sessionId;
          const detail = this.store.getState().boardDetails[id];
          if (detail?.eventsPruned) return;
          if (this.isBoardWatched(id)) {
            void this.loadBoard(id, { force: true });
          } else {
            this.evictBoardDetail(id);
          }
          return;
        }
        if (entity.resource === "session" && entity.value.phase === "archived") {
          const id = entity.value.id;
          const detail = this.store.getState().boardDetails[id];
          if (detail?.eventsPruned) return;
          if (this.isBoardWatched(id)) {
            if (!detail || !detail.archiveSummary) {
              void this.loadBoard(id, { force: true });
            }
          } else {
            this.evictBoardDetail(id);
          }
          return;
        }
      }
      return;
    }
    if (record.event.kind !== "boardChanged") return;
    const { sessionId, rev } = record.event;
    if (!this.isBoardWatched(sessionId)) return;
    const detail = this.store.getState().boardDetails[sessionId];
    if (!detail || detail.error) {
      void this.loadBoard(sessionId, { force: true });
      return;
    }
    if (detail.loading || detail.eventsPruned) return;
    if (parseBoardRev(rev) > parseBoardRev(detail.rev)) {
      void this.catchUpBoard(sessionId);
    }
  }

  private isCurrent(session: RpcSession, epoch: number, sessionId?: string): boolean {
    if (this.session !== session || this.boardEpoch !== epoch || this.store.getState().status !== "connected") return false;
    if (sessionId && !this.store.getState().snapshot.sessions.some(item => item.id === sessionId)) return false;
    return true;
  }

  async ensureBoardSummary(sessionId: string): Promise<void> {
    const session = this.session;
    const state = this.store.getState();
    if (!session || state.status !== "connected") return;
    if (!state.snapshot.sessions.some(item => item.id === sessionId)) return;
    if (this.summaryLoaded.get(sessionId) === state.snapshotVersion) return;
    if (state.boardSummaries[sessionId] !== undefined) {
      this.summaryLoaded.set(sessionId, state.snapshotVersion);
      return;
    }
    if (this.summaryInFlight.has(sessionId)) return;
    const epoch = this.boardEpoch;
    const snapshotVersion = state.snapshotVersion;
    this.summaryInFlight.add(sessionId);
    try {
      const result = await readBoard(session, { mode: "summary", sessionId });
      if (!this.isCurrent(session, epoch, sessionId)) return;
      this.summaryLoaded.set(sessionId, snapshotVersion);
      const current = this.store.getState();
      const existing = current.boardSummaries[sessionId];
      if (!existing || parseBoardRev(result.rev) > parseBoardRev(existing.rev)) {
        this.store.setState({
          boardSummaries: {
            ...current.boardSummaries,
            [sessionId]: { rev: result.rev, summary: result.summary },
          },
        });
      }
    } catch {
    } finally {
      if (this.boardEpoch === epoch) this.summaryInFlight.delete(sessionId);
    }
  }

  async loadBoard(sessionId: string, options?: { force?: boolean }): Promise<void> {
    const session = this.session;
    const state = this.store.getState();
    if (!session || state.status !== "connected") return;
    const targetSession = state.snapshot.sessions.find(item => item.id === sessionId);
    if (!targetSession) return;
    const existing = state.boardDetails[sessionId];
    if (!options?.force && existing) {
      if (existing.loading) return;
      const needsArchiveRefresh = targetSession.phase === "archived" && !existing.eventsPruned;
      if (!needsArchiveRefresh && !existing.error) {
        const summary = state.boardSummaries[sessionId];
        if (!existing.eventsPruned && summary && parseBoardRev(summary.rev) > parseBoardRev(existing.rev)) {
          await this.catchUpBoard(sessionId);
        }
        return;
      }
    }
    const epoch = this.boardEpoch;
    const token = ++this.detailTokenSeq;
    this.detailTokens.set(sessionId, token);
    const placeholder: BoardSessionDetail = existing
      ? { ...existing, loading: true, error: null }
      : {
          rev: "0",
          baselineRev: "0",
          eventsPruned: false,
          items: [],
          summary: state.boardSummaries[sessionId]?.summary ?? emptyBoardSummary(),
          events: [],
          olderCursor: null,
          archiveSummary: null,
          loading: true,
          loadingOlder: false,
          error: null,
        };
    this.store.setState({
      boardDetails: { ...state.boardDetails, [sessionId]: placeholder },
    });
    try {
      const result = await readBoard(session, { mode: "current", sessionId });
      if (!this.isCurrent(session, epoch, sessionId) || this.detailTokens.get(sessionId) !== token) return;
      const rev = parseBoardRev(result.rev);
      if (!validateContiguousEvents(result.events, rev, result.eventsPruned)) {
        const latest = this.store.getState();
        this.store.setState({
          boardDetails: {
            ...latest.boardDetails,
            [sessionId]: { ...placeholder, loading: false, error: "Board history had a non-contiguous revision sequence." },
          },
        });
        return;
      }
      const latest = this.store.getState();
      const detail: BoardSessionDetail = {
        rev: result.rev,
        baselineRev: result.baselineRev,
        eventsPruned: result.eventsPruned,
        items: [...result.items],
        summary: result.summary,
        events: [...result.events],
        olderCursor: result.nextCursor,
        archiveSummary: result.archiveSummary ?? null,
        loading: false,
        loadingOlder: false,
        error: null,
      };
      const currentSummary = latest.boardSummaries[sessionId];
      const nextSummaries = !currentSummary || rev > parseBoardRev(currentSummary.rev)
        ? { ...latest.boardSummaries, [sessionId]: { rev: result.rev, summary: result.summary } }
        : latest.boardSummaries;
      this.summaryLoaded.set(sessionId, latest.snapshotVersion);
      this.store.setState({
        boardDetails: { ...latest.boardDetails, [sessionId]: detail },
        boardSummaries: nextSummaries,
      });
      const summaryAfter = this.store.getState().boardSummaries[sessionId];
      if (!detail.eventsPruned && summaryAfter && parseBoardRev(summaryAfter.rev) > rev) {
        await this.catchUpBoard(sessionId, token);
      } else {
        this.gapRetried.delete(sessionId);
      }
    } catch (error) {
      if (!this.isCurrent(session, epoch, sessionId) || this.detailTokens.get(sessionId) !== token) return;
      const latest = this.store.getState();
      this.store.setState({
        boardDetails: {
          ...latest.boardDetails,
          [sessionId]: { ...placeholder, loading: false, error: error instanceof Error ? error.message : String(error) },
        },
      });
    }
  }

  async catchUpBoard(sessionId: string, expectedToken?: number): Promise<void> {
    const session = this.session;
    if (!session || this.store.getState().status !== "connected") return;
    const epoch = this.boardEpoch;
    let token = expectedToken ?? this.detailTokens.get(sessionId);
    if (token === undefined) {
      if (!this.store.getState().boardDetails[sessionId]) return;
      token = ++this.detailTokenSeq;
      this.detailTokens.set(sessionId, token);
    }
    if (this.catchUpInFlight.get(sessionId) === token) return;
    this.catchUpInFlight.set(sessionId, token);
    const setGapError = () => {
      const latest = this.store.getState();
      const freshDetail = latest.boardDetails[sessionId];
      if (!freshDetail) return;
      this.store.setState({
        boardDetails: {
          ...latest.boardDetails,
          [sessionId]: {
            ...freshDetail,
            error: "Board history could not be synchronized after a revision gap.",
          },
        },
      });
    };
    const triggerForceReload = async () => {
      if (this.catchUpInFlight.get(sessionId) === token) this.catchUpInFlight.delete(sessionId);
      await this.loadBoard(sessionId, { force: true });
    };
    try {
      while (this.isCurrent(session, epoch, sessionId) && this.detailTokens.get(sessionId) === token) {
        const state = this.store.getState();
        const detail = state.boardDetails[sessionId];
        const latestSummary = state.boardSummaries[sessionId];
        if (!detail || detail.loading || detail.eventsPruned || !latestSummary) return;
        if (detail.error) {
          await triggerForceReload();
          return;
        }
        const fromRev = parseBoardRev(detail.rev);
        const targetRev = parseBoardRev(latestSummary.rev);
        if (targetRev <= fromRev) {
          this.gapRetried.delete(sessionId);
          return;
        }
        const seenCursors = new Set<string>();
        let cursor: string | null = null;
        let accumulatedAdded: BoardEvent[] = [];
        let currentItems = detail.items;
        let appliedRev = fromRev;
        let needsReload = false;
        let prunedReload = false;
        while (this.isCurrent(session, epoch, sessionId) && this.detailTokens.get(sessionId) === token) {
          const page: Extract<DecodedBoardReadResult, { mode: "events" }> = await readBoard(session, cursor
            ? { mode: "events", sessionId, cursor }
            : { mode: "events", sessionId, afterRev: String(fromRev), throughRev: String(targetRev) });
          if (!this.isCurrent(session, epoch, sessionId) || this.detailTokens.get(sessionId) !== token) return;
          if (page.eventsPruned) {
            prunedReload = true;
            break;
          }
          if (parseBoardRev(page.throughRev) !== targetRev) {
            needsReload = true;
            break;
          }
          if (page.nextCursor !== null) {
            if (seenCursors.has(page.nextCursor)) {
              needsReload = true;
              break;
            }
            seenCursors.add(page.nextCursor);
          }
          const merged = mergeContiguousForward(
            accumulatedAdded,
            appliedRev,
            page.events,
            targetRev,
            page.eventsPruned,
            page.nextCursor !== null,
          );
          if (merged.kind === "gap") {
            needsReload = true;
            break;
          }
          accumulatedAdded = merged.events;
          currentItems = mergeBoardItems(currentItems, merged.added);
          appliedRev = merged.nextRev;
          cursor = page.nextCursor;
          if (cursor === null) break;
        }
        if (!this.isCurrent(session, epoch, sessionId) || this.detailTokens.get(sessionId) !== token) return;
        if (prunedReload) {
          await triggerForceReload();
          return;
        }
        if (!needsReload && appliedRev <= fromRev) {
          needsReload = true;
        }
        if (needsReload) {
          if (!this.gapRetried.has(sessionId)) {
            this.gapRetried.add(sessionId);
            await triggerForceReload();
            return;
          }
          setGapError();
          return;
        }
        const latest = this.store.getState();
        const freshDetail = latest.boardDetails[sessionId];
        if (!freshDetail) return;
        const freshEvents = mergeContiguousForward(
          freshDetail.events,
          parseBoardRev(freshDetail.rev),
          accumulatedAdded,
          appliedRev,
          false,
          false,
        );
        if (freshEvents.kind !== "ok") {
          if (!this.gapRetried.has(sessionId)) {
            this.gapRetried.add(sessionId);
            await triggerForceReload();
            return;
          }
          setGapError();
          return;
        }
        const summaryRecord = latest.boardSummaries[sessionId];
        const nextSummary = summaryRecord && parseBoardRev(summaryRecord.rev) === appliedRev
          ? summaryRecord.summary
          : freshDetail.summary;
        this.gapRetried.delete(sessionId);
        this.store.setState({
          boardDetails: {
            ...latest.boardDetails,
            [sessionId]: {
              ...freshDetail,
              rev: String(appliedRev),
              events: freshEvents.events,
              items: currentItems,
              summary: nextSummary,
              error: null,
            },
          },
        });
      }
    } catch (error) {
      if (!this.isCurrent(session, epoch, sessionId) || this.detailTokens.get(sessionId) !== token) return;
      const latest = this.store.getState();
      const freshDetail = latest.boardDetails[sessionId];
      if (!freshDetail) return;
      this.store.setState({
        boardDetails: {
          ...latest.boardDetails,
          [sessionId]: { ...freshDetail, error: error instanceof Error ? error.message : String(error) },
        },
      });
    } finally {
      if (this.boardEpoch === epoch && this.catchUpInFlight.get(sessionId) === token) {
        this.catchUpInFlight.delete(sessionId);
      }
    }
  }

  async loadOlderBoardEvents(sessionId: string): Promise<void> {
    const session = this.session;
    const state = this.store.getState();
    const detail = state.boardDetails[sessionId];
    if (!session || state.status !== "connected" || !detail || !detail.olderCursor || detail.loading || detail.loadingOlder || detail.eventsPruned) return;
    const epoch = this.boardEpoch;
    const token = this.detailTokens.get(sessionId);
    const cursor = detail.olderCursor;
    this.store.setState({
      boardDetails: { ...state.boardDetails, [sessionId]: { ...detail, loadingOlder: true } },
    });
    try {
      const page = await readBoard(session, { mode: "events", sessionId, cursor });
      if (!this.isCurrent(session, epoch, sessionId) || this.detailTokens.get(sessionId) !== token) return;
      if (page.eventsPruned) {
        await this.loadBoard(sessionId, { force: true });
        return;
      }
      const latest = this.store.getState();
      const fresh = latest.boardDetails[sessionId];
      if (!fresh) return;
      this.store.setState({
        boardDetails: {
          ...latest.boardDetails,
          [sessionId]: {
            ...fresh,
            events: mergeOlderEvents(fresh.events, page.events),
            olderCursor: page.nextCursor === cursor ? null : page.nextCursor,
            loadingOlder: false,
          },
        },
      });
    } catch (error) {
      if (!this.isCurrent(session, epoch, sessionId) || this.detailTokens.get(sessionId) !== token) return;
      const latest = this.store.getState();
      const fresh = latest.boardDetails[sessionId];
      if (!fresh) return;
      this.store.setState({
        boardDetails: {
          ...latest.boardDetails,
          [sessionId]: { ...fresh, loadingOlder: false, error: error instanceof Error ? error.message : String(error) },
        },
      });
    }
  }

  async refreshSession(sessionId: string): Promise<{ session: Session; worktree?: Worktree } | null> {
    const rpc = this.session;
    const epoch = this.boardEpoch;
    if (!rpc || this.store.getState().status !== "connected") return null;
    const before = this.store.getState().snapshot.sessions.find(item => item.id === sessionId);
    let phaseChanged = false;
    const changedWorktrees = new Set<string>();
    const unsubscribe = this.store.subscribe(({ snapshot }, previous) => {
      if (snapshot.sessions !== previous.snapshot.sessions && !phaseChanged) {
        phaseChanged = snapshot.sessions.find(item => item.id === sessionId)?.phase !== before?.phase;
      }
      if (snapshot.worktrees === previous.snapshot.worktrees) return;
      const prior = new Map(previous.snapshot.worktrees.map(item => [item.id, item]));
      for (const worktree of snapshot.worktrees) {
        if (prior.get(worktree.id) !== worktree) changedWorktrees.add(worktree.id);
        prior.delete(worktree.id);
      }
      for (const id of prior.keys()) changedWorktrees.add(id);
    });
    let fetchedSession: Session;
    let fetchedWorktree: Worktree | undefined;
    try {
      fetchedSession = await rpc.call("session.get", { id: sessionId });
      if (!this.isCurrent(rpc, epoch, sessionId)) return null;
      if (fetchedSession.worktreeId) {
        fetchedWorktree = await rpc.call("worktree.get", { id: fetchedSession.worktreeId });
        if (!this.isCurrent(rpc, epoch, sessionId)) return null;
      }
    } finally {
      unsubscribe();
    }
    const state = this.store.getState();
    const current = state.snapshot.sessions.find(item => item.id === fetchedSession.id);
    if (!current) return null;
    const phaseRank: Record<Session["phase"], number> = { draft: 0, executing: 1, delivered: 2, abandoning: 3, archived: 4 };
    const terminalRollback = (current.phase === "abandoning" || current.phase === "archived")
      && phaseRank[current.phase] > phaseRank[fetchedSession.phase];
    if (terminalRollback || phaseChanged) {
      const worktree = state.snapshot.worktrees.find(item => item.id === current.worktreeId && item.sessionId === sessionId);
      return { session: current, worktree };
    }
    const worktreeChanged = (before?.worktreeId && changedWorktrees.has(before.worktreeId))
      || (fetchedSession.worktreeId && changedWorktrees.has(fetchedSession.worktreeId));
    const sessions = state.snapshot.sessions.map(item => (item.id === sessionId ? fetchedSession : item));
    const worktrees = !worktreeChanged && fetchedWorktree && fetchedSession.worktreeId === fetchedWorktree.id
      ? state.snapshot.worktrees.some(item => item.id === fetchedWorktree.id)
        ? state.snapshot.worktrees.map(item => (item.id === fetchedWorktree.id ? fetchedWorktree : item))
        : [...state.snapshot.worktrees, fetchedWorktree]
      : state.snapshot.worktrees;
    this.store.setState({ snapshot: { ...state.snapshot, sessions, worktrees } });
    return { session: fetchedSession, worktree: worktrees.find(item => item.id === fetchedSession.worktreeId && item.sessionId === sessionId) };
  }

  private async bind(session: RpcSession, buffered: EventRecord[]) {
    await session.call("client.hello", { clientId: this.clientId });
    const info = await session.call("control.info", {});
    if (this.session !== session) return;
    const desktop = valid(await session.desktopVersion());
    if (this.session !== session) return;
    const remote = valid(info.controlVersion);
    const order = desktop && remote ? compare(desktop, remote) : undefined;
    const compatible = info.contractVersion === CONTRACT_VERSION;
    if (desktop && order === 1) {
      this.store.setState({ detail: "", diagnostic: undefined });
      try {
        await session.upgradeControl(info, () => this.store.setState({ upgradingTo: desktop }));
        if (this.session === session) this.retryNow();
      } catch (error) {
        if (this.session !== session) return;
        this.stop();
        this.store.setState({ diagnostic: compatible ? "other" : "contractMismatch",
          detail: error instanceof Error ? error.message : String(error) });
      }
      return;
    }
    const controlAhead = remote && order === -1 ? remote : undefined;
    if (!compatible) {
      this.stop();
      const detail = controlAhead ? `Update Troupe to v${controlAhead} to connect to this control plane.`
        : `Client contract ${CONTRACT_VERSION}, control plane ${info.controlVersion} uses contract ${info.contractVersion}. Update the desktop client or the control plane to a matching version.`;
      this.store.setState({ diagnostic: "contractMismatch", detail, controlVersion: info.controlVersion, requiredControlVersion: controlAhead });
      return;
    }
    session.watchSubscription();
    const previous = this.store.getState();
    const restored = await resume(session, previous);
    if (this.session !== session) return;
    if (restored.snapshotVersion !== previous.snapshotVersion) this.resetBoardTracking();
    const next = buffered.reduce(applyEvent, restored);
    session.handshakeComplete(info, this.clientId, next.snapshot.machines.find(machine =>
      machine.address.kind === "desktop" && machine.address.clientId === this.clientId));
    const reloadAfterReconnect = new Set<string>();
    const cleanedDetails: Record<string, BoardSessionDetail> = {};
    for (const [sessionId, detail] of Object.entries(next.boardDetails)) {
      const sessionRecord = next.snapshot.sessions.find(item => item.id === sessionId);
      if (!sessionRecord) continue;
      const needsArchiveRefresh = sessionRecord.phase === "archived" && !detail.eventsPruned;
      if (detail.loading || needsArchiveRefresh) {
        if (this.isBoardWatched(sessionId)) reloadAfterReconnect.add(sessionId);
        continue;
      }
      cleanedDetails[sessionId] = detail.loadingOlder ? { ...detail, loadingOlder: false } : detail;
      this.detailTokens.set(sessionId, ++this.detailTokenSeq);
    }
    this.store.setState({
      ...next,
      boardDetails: cleanedDetails,
      status: "connected",
      detail: "",
      diagnostic: undefined,
      controlHostName: info.controlHostName ?? null,
      controlInfo: info,
      controlVersion: info.controlVersion,
      controlAhead,
      requiredControlVersion: undefined,
    });
    for (const sessionId of this.boardWatchers.keys()) {
      const sessionRecord = next.snapshot.sessions.find(item => item.id === sessionId);
      if (!sessionRecord) continue;
      const detail = cleanedDetails[sessionId];
      if (!detail || detail.error || reloadAfterReconnect.has(sessionId)) {
        void this.loadBoard(sessionId, { force: true });
        continue;
      }
      const summary = next.boardSummaries[sessionId];
      if (!detail.eventsPruned && summary && parseBoardRev(summary.rev) > parseBoardRev(detail.rev)) {
        void this.catchUpBoard(sessionId);
      }
    }
    for (const [id, before] of Object.entries(previous.conversations)) {
      const entries = next.conversations[id];
      if (entries && entries !== before && next.historyCursors[id] === undefined) reconcileDraftQuote(id, entries, before);
    }
    for (const sessionId of Object.keys(next.historyCursors)) {
      await this.restoreHistory(session, sessionId, next.historyGenerations[sessionId], previous.conversations[sessionId]);
    }
  }

  private async restoreHistory(session: RpcSession, sessionId: string, generation: string | undefined, previous: ConversationEntry[] = []) {
    const seen = new Set<string | null>();
    const current = () => this.session === session && this.store.getState().historyGenerations[sessionId] === generation;
    while (current()) {
      const cursor = this.store.getState().historyCursors[sessionId];
      if (cursor === undefined) return;
      if (seen.has(cursor)) throw Error("Duplicate history page cursor");
      seen.add(cursor);
      let page;
      try {
        page = await readHistoryPage(session, sessionId, cursor);
      } catch (error) {
        if (!current() || this.store.getState().historyCursors[sessionId] !== cursor) return;
        throw error;
      }
      const state = this.store.getState();
      if (!current() || state.historyCursors[sessionId] !== cursor) return;
      const historyCursors = { ...state.historyCursors };
      if (page.nextCursor == null) delete historyCursors[sessionId];
      else historyCursors[sessionId] = page.nextCursor;

      const entries = [...page.entries, ...(state.conversations[sessionId] ?? [])];
      const merged = [...new Map(entries.map(entry => [entry.id, entry])).values()];
      this.store.setState({ historyCursors, conversations: { ...state.conversations, [sessionId]: merged } });
      if (page.nextCursor == null) reconcileDraftQuote(sessionId, merged, generation === undefined ? previous : undefined);
    }
  }

  setEditing(editing: boolean) {
    if (this.editing === editing || (editing && this.store.getState().status === "connected")) return;
    this.editing = editing;
    if (editing) this.stop();
    else if (!this.session && this.store.getState().diagnostic !== "contractMismatch") this.scheduleRetry();
  }

  retryNow() {
    this.stop();
    this.store.setState({ detail: "", diagnostic: undefined, controlVersion: undefined, requiredControlVersion: undefined });
    this.start();
  }

  powerChanged(event: PowerEvent) {
    this.stop();
    if (event === "resume" && !this.editing && this.store.getState().diagnostic !== "contractMismatch") this.start();
  }

  reconnectFresh(scope?: string) {
    if (scope !== undefined) this.scope = scope;
    this.stop();
    this.editing = false;
    this.store.setState(initialConnection(), true);
    this.start();
  }

  private disconnect(detail: string, diagnostic: ControlDiagnosticKind = "other") {
    this.stop();
    this.store.setState({ detail, diagnostic, controlVersion: undefined, requiredControlVersion: undefined });
    if (!this.editing) this.scheduleRetry();
  }

  private scheduleRetry() {
    this.retry = setTimeout(() => this.start(), this.retryMs);
  }

  stop() {
    clearTimeout(this.retry);
    const session = this.session;
    this.session = undefined;
    this.resetBoardTracking();
    session?.close();
    this.store.setState(state => ({ status: "offline", controlInfo: undefined, controlVersion: state.requiredControlVersion,
      controlAhead: undefined, upgradingTo: undefined, upgradeNotice: undefined }));
  }
}
