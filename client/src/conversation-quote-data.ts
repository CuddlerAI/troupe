import type { ConversationQuote } from "./generated/contract";

export function normalizeQuoteExcerpt(text: string) {
  return Array.from(text.trim().replace(/\r\n?/g, "\n")).slice(0, 2000).join("").trimEnd();
}

export function isConversationQuote(value: unknown): value is ConversationQuote {
  return value !== null && typeof value === "object"
    && "author" in value && typeof value.author === "string" && value.author.trim().length > 0
    && "excerpt" in value && typeof value.excerpt === "string" && value.excerpt.trim().length > 0
    && (!("entryId" in value) || value.entryId == null || (typeof value.entryId === "string" && value.entryId.trim().length > 0));
}

export function readConversationQuote(value: unknown): ConversationQuote | undefined {
  if (!isConversationQuote(value)) return;
  return { author: value.author.trim(), excerpt: normalizeQuoteExcerpt(value.excerpt), ...(value.entryId && { entryId: value.entryId }) };
}
