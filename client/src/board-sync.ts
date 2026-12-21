import type { BoardArchiveSummary, BoardEvent, BoardItem, BoardSummary } from "./generated/contract";

export interface BoardSummaryRecord {
  rev: string;
  summary: BoardSummary;
}

export interface BoardSessionDetail {
  rev: string;
  baselineRev: string;
  eventsPruned: boolean;
  items: BoardItem[];
  summary: BoardSummary;
  events: BoardEvent[];
  olderCursor: string | null;
  archiveSummary: BoardArchiveSummary | null;
  loading: boolean;
  loadingOlder: boolean;
  error: string | null;
}

export function emptyBoardSummary(): BoardSummary {
  return { latestTitle: "", doneCount: 0, totalCount: 0 };
}

export function parseBoardRev(rev: string): bigint {
  if (!/^(0|[1-9]\d*)$/.test(rev)) throw Error(`Invalid board revision: ${rev}`);
  return BigInt(rev);
}

export function compareBoardItems(a: BoardItem, b: BoardItem): number {
  if (a.position !== b.position) return a.position - b.position;
  if (a.createdAt !== b.createdAt) return a.createdAt < b.createdAt ? -1 : 1;
  return a.itemId < b.itemId ? -1 : a.itemId > b.itemId ? 1 : 0;
}

export function mergeBoardItems(existing: BoardItem[], events: BoardEvent[]): BoardItem[] {
  let changed = false;
  const map = new Map(existing.map(item => [item.itemId, item]));
  for (const event of events) {
    if (!event.itemAfter) continue;
    map.set(event.itemAfter.itemId, event.itemAfter);
    changed = true;
  }
  return changed ? [...map.values()].sort(compareBoardItems) : existing;
}

export function validateContiguousEvents(events: BoardEvent[], expectedEndRev: bigint, eventsPruned: boolean): boolean {
  if (events.length === 0) return eventsPruned || expectedEndRev === 0n;
  let prev = parseBoardRev(events[0].rev);
  if (prev <= 0n) return false;
  for (let i = 1; i < events.length; i++) {
    const rev = parseBoardRev(events[i].rev);
    if (rev !== prev + 1n) return false;
    prev = rev;
  }
  return prev === expectedEndRev;
}

export function mergeContiguousForward(
  currentEvents: BoardEvent[],
  currentRev: bigint,
  incoming: BoardEvent[],
  throughRev: bigint,
  eventsPruned: boolean,
  hasMore: boolean,
): { kind: "ok"; events: BoardEvent[]; added: BoardEvent[]; nextRev: bigint } | { kind: "gap" } {
  let nextRev = currentRev;
  const added: BoardEvent[] = [];
  for (const event of incoming) {
    const rev = parseBoardRev(event.rev);
    if (rev <= nextRev) continue;
    if (rev !== nextRev + 1n || rev > throughRev) return { kind: "gap" };
    nextRev = rev;
    added.push(event);
  }
  if (!hasMore && !eventsPruned && nextRev !== throughRev) return { kind: "gap" };
  return {
    kind: "ok",
    events: added.length ? [...currentEvents, ...added] : currentEvents,
    added,
    nextRev,
  };
}

export function mergeOlderEvents(currentEvents: BoardEvent[], incoming: BoardEvent[]): BoardEvent[] {
  const byRev = new Map<bigint, BoardEvent>();
  for (const event of incoming) byRev.set(parseBoardRev(event.rev), event);
  for (const event of currentEvents) byRev.set(parseBoardRev(event.rev), event);
  return [...byRev.entries()]
    .sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0))
    .map(([, event]) => event);
}
