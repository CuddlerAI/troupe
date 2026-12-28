import type { BoardRead, BoardReadResult, ConversationPage, ResumeData, ResumePage, Session } from "./generated/contract";
import { applyEvent, initialDomain, waitingHistory, type DomainState } from "./domain-state";
import type { RpcSession } from "./rpc-session";

async function readChunks<T>(first: string, read: (cursor: string) => Promise<ResumePage>): Promise<T> {
  const decoder = new TextDecoder("utf-8", { fatal: true });
  const text: string[] = [];
  const seen = new Set<string>();
  let cursor: string | null | undefined = first;
  do {
    if (!cursor || seen.has(cursor)) throw Error("Invalid byte page cursor");
    seen.add(cursor);
    const page: ResumePage = await read(cursor);
    if (page.base64.length > 4 * 1024 * 1024) throw Error("Byte page exceeds 3 MiB");
    const binary = atob(page.base64);
    const bytes = new Uint8Array(binary.length);
    for (let i = 0; i < binary.length; i++) bytes[i] = binary.charCodeAt(i);
    text.push(decoder.decode(bytes, { stream: true }));
    cursor = page.nextCursor;
  } while (cursor != null);
  text.push(decoder.decode());
  return JSON.parse(text.join(""));
}

export const historyPageSize = 100;

export function byRecentActivity(a: Session, b: Session) {
  const time = (s: Session) => {
    const ms = Date.parse(s.lastActivityAt ?? "");
    return Number.isFinite(ms) ? ms : -Infinity;
  };
  return time(b) - time(a) || a.id.localeCompare(b.id);
}

export class HistoryPaused extends Error {}

export async function readHistoryPage(
  session: RpcSession, sessionId: string, cursor: string | null, canContinue: () => boolean,
): Promise<ConversationPage> {
  const result = await session.call("conversation.read", { sessionId, limit: historyPageSize, cursor });
  if (!("mode" in result)) return result;
  return readChunks(result.cursor, cursor => {
    if (!canContinue()) throw new HistoryPaused();
    return session.call("conversation.readChunk", { cursor });
  });
}

export type DecodedBoardReadResult = Exclude<BoardReadResult, { mode: "paged" }>;

export async function readBoard<M extends BoardRead["mode"]>(
  session: RpcSession,
  input: Extract<BoardRead, { mode: M }>,
): Promise<Extract<DecodedBoardReadResult, { mode: M }>> {
  const result = await session.call("board.read", input);
  const decoded: BoardReadResult = result.mode === "paged"
    ? await readChunks(result.cursor, cursor => session.call("board.readChunk", { cursor }))
    : result;
  if (decoded.mode !== input.mode) throw Error(`Unexpected board read mode: ${decoded.mode}`);
  return decoded as Extract<DecodedBoardReadResult, { mode: M }>;
}

export async function resume(session: RpcSession, previous: DomainState): Promise<DomainState> {
  const lastSequence = previous.sequence;
  const result = await session.call("events.resume", lastSequence === undefined ? {} : { lastSequence });
  const data: ResumeData = result.mode === "paged"
    ? await readChunks(result.cursor, cursor => session.call("events.resumePage", { cursor }))
    : result;
  if (data.latest !== result.latest || !/^(0|[1-9]\d*)$/.test(data.latest)) throw Error("Resume watermark mismatch");
  if (data.mode === "delta") {
    const next = data.events.reduce(applyEvent, previous);
    if (next.sequence !== data.latest) throw Error("Delta sequence mismatch");
    return { ...next, importLinksProblem: data.importLinksProblem ?? null, controlMachineId: data.controlMachineId ?? null };
  }
  if (data.mode !== "snapshot") throw Error("Invalid event resume mode");
  const next = {
    ...initialDomain(previous.snapshotVersion + 1),
    sequence: data.latest,
    snapshot: data.snapshot,
    importLinksProblem: data.importLinksProblem ?? null,
    controlMachineId: data.controlMachineId ?? null,
  };
  for (const item of data.snapshot.sessions) {
    if (item.phase === "archived") next.historyProgress[item.id] = { ...waitingHistory, status: "idle" };
    else {
      next.historyCursors[item.id] = null;
      next.historyProgress[item.id] = waitingHistory;
    }
  }
  return next;
}
