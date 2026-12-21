import { isRecord } from "./is-record";
import { isConversationQuote } from "./conversation-quote-data";
import type { ConversationAttachment, QueuedMessage } from "./generated/contract";

type QueueFields = Pick<QueuedMessage, "id" | "text" | "createdAt"> & { attachments: unknown[]; quote?: unknown };

function nonblank(value: unknown): value is string {
  return typeof value === "string" && value.trim().length > 0;
}

function hasQueueFields(value: unknown): value is QueueFields {
  return isRecord(value) && nonblank(value.id) && typeof value.text === "string" && typeof value.createdAt === "string" && Array.isArray(value.attachments);
}

function isAttachment(value: unknown): value is ConversationAttachment {
  return isRecord(value) && nonblank(value.id) && nonblank(value.name) && (value.kind === "file" || value.kind === "image")
    && typeof value.mimeType === "string" && typeof value.remotePath === "string" && typeof value.sizeBytes === "number"
    && Number.isFinite(value.sizeBytes) && value.sizeBytes >= 0;
}

function hasValidDetails(row: QueueFields): row is QueuedMessage {
  return row.attachments.every(isAttachment) && (row.quote == null || isConversationQuote(row.quote));
}

export function normalizeQueuedMessages(value: unknown): QueuedMessage[] {
  if (!Array.isArray(value)) return [];
  const candidates: unknown[] = value;
  const rows: QueuedMessage[] = [];
  const seen = new Set<string>();
  for (const candidate of candidates) {
    if (!hasQueueFields(candidate) || seen.has(candidate.id)) continue;
    const row = hasValidDetails(candidate) ? candidate : {
      ...candidate, attachments: candidate.attachments.filter(isAttachment), quote: isConversationQuote(candidate.quote) ? candidate.quote : null,
    };
    if (!row.text.trim() && !row.attachments.length) continue;
    rows.push(row);
    seen.add(row.id);
  }
  return rows;
}
