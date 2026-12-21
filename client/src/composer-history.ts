import type { ConversationEntry } from "./generated/contract";

export interface HistoryItem {
  id: string;
  text: string;
}

export function composerHistory(entries: readonly ConversationEntry[]): HistoryItem[] {
  const messages = entries.flatMap(({ id, content, createdAt }) =>
    content.kind === "user" && content.text.trim() ? [{ id, text: content.text, time: Date.parse(createdAt) }] : []
  ).sort((a, b) => a.time - b.time);
  const history: HistoryItem[] = [];
  for (const { id, text } of messages) {
    if (history.at(-1)?.text === text) history.pop();
    history.push({ id, text });
  }
  return history;
}

export function recallHistory(
  history: readonly HistoryItem[], recalled: HistoryItem | null, draft: string, start: number, end: number, key: string,
): { text: string; recalled: HistoryItem | null } | null {
  if ((key !== "ArrowUp" && key !== "ArrowDown") || start !== end || !history.length) return null;
  if (!recalled || draft !== recalled.text) {
    if (draft !== "" || key !== "ArrowUp") return null;
    const latest = history[history.length - 1];
    return { text: latest.text, recalled: latest };
  }
  const index = history.findIndex(item => item.id === recalled.id);
  if (index === -1) return null;
  const older = key === "ArrowUp";
  const toEdge = older ? draft.slice(0, start) : draft.slice(end);
  if (toEdge.includes("\n")) return null;
  const next = older ? history[Math.max(0, index - 1)] : history[index + 1];
  return { text: next?.text ?? "", recalled: next ?? null };
}
