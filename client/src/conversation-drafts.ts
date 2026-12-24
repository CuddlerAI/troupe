import { readConversationQuote } from "./conversation-quote-data";
import { normalizeQueuedMessages } from "./composer-queue-data";
import { formatFileMention } from "./composer-suggestions";
import { createStore } from "zustand/vanilla";
import type { ControlClient } from "./control-client";
import type { ControlStorage } from "./control-storage";
import type { AttachmentId, ConversationEntry, ConversationQuote, ConversationSendMode } from "./generated/contract";
import type { PreviewAttachment } from "./attachment-preview";

export interface DraftAttachment extends PreviewAttachment {
  file: File;
  attachmentId?: AttachmentId;
  status: "uploading" | "ready" | "failed" | "removing";
  receivedBytes: number;
}

export interface UnsentMessage {
  text: string;
  quote?: ConversationQuote;
  sending: boolean;
  error: string;
  attachments: DraftAttachment[];
}

export const blankDraft: UnsentMessage = { text: "", sending: false, error: "", attachments: [] };
export const unsentMessages = createStore<Record<string, UnsentMessage>>(() => ({}));
const uploads = new Map<string, Promise<void>>();
const maxAttachments = 5;
const maxBytes = 10 * 1024 * 1024;

function restoreDraft(raw: string | null): UnsentMessage | undefined {
  if (!raw) return;
  let value: unknown;
  try { value = JSON.parse(raw); } catch { return; }
  if (!value || typeof value !== "object" || !("text" in value) || typeof value.text !== "string") return;
  const quote = "quote" in value && readConversationQuote(value.quote);
  return { ...blankDraft, text: value.text, ...(quote && { quote }) };
}

export function persistConversationDrafts(storage: ControlStorage) {
  const legacy = "troupe.conversationDraft.";
  const prefix = "troupe.conversationDraftV2.";
  const restored = new Map<string, UnsentMessage>();
  for (const key of storage.keys(legacy)) {
    const text = storage.getItem(key);
    if (text) restored.set(key.slice(legacy.length), { ...blankDraft, text });
  }
  for (const key of storage.keys(prefix)) {
    const id = key.slice(prefix.length);
    restored.set(id, restoreDraft(storage.getItem(key)) ?? restored.get(id) ?? blankDraft);
  }
  unsentMessages.setState(Object.fromEntries(restored), true);

  const pending = new Map<string, { text: string; quote?: ConversationQuote; timer?: ReturnType<typeof setTimeout> }>();
  function write(id: string) {
    const { text, quote, timer } = pending.get(id)!;
    clearTimeout(timer);
    const saved = text || quote ? storage.setItem(prefix + id, JSON.stringify({ text, quote })) : storage.removeItem(prefix + id);
    if (saved && storage.removeItem(legacy + id)) pending.delete(id);
  }
  function flush() {
    for (const id of pending.keys()) write(id);
  }
  const unsubscribe = unsentMessages.subscribe((current, previous) => {
    for (const id of new Set([...Object.keys(current), ...Object.keys(previous)])) {
      const text = current[id]?.text ?? "";
      const quote = current[id]?.quote;
      if (current[id] && text === (previous[id]?.text ?? "") && quote === previous[id]?.quote) continue;
      clearTimeout(pending.get(id)?.timer);
      const flushNow = !current[id] || (!text && !quote) || (previous[id]?.quote && !quote);
      pending.set(id, { text, quote, timer: flushNow ? undefined : setTimeout(() => write(id), 250) });
      if (flushNow) write(id);
    }
  });
  const onVisibility = () => { if (document.visibilityState === "hidden") flush(); };
  document.addEventListener("visibilitychange", onVisibility);
  return () => {
    document.removeEventListener("visibilitychange", onVisibility);
    unsubscribe();
    flush();
  };
}

function draft(sessionId: string) {
  return unsentMessages.getState()[sessionId] ?? blankDraft;
}

function change(sessionId: string, patch: Partial<UnsentMessage>) {
  unsentMessages.setState({ [sessionId]: { ...draft(sessionId), ...patch } });
}

function find(sessionId: string, id: string) {
  return draft(sessionId).attachments.find(item => item.id === id);
}

function update(sessionId: string, id: string, patch: Partial<DraftAttachment>, error?: string) {
  const current = draft(sessionId);
  if (!current.attachments.some(item => item.id === id)) return;
  change(sessionId, { error: error ?? current.error, attachments: current.attachments.map(item => item.id === id ? { ...item, ...patch } : item) });
}

export function editMessage(sessionId: string, text: string) {
  if (!draft(sessionId).sending) change(sessionId, { text });
}

export function appendFileMention(sessionId: string, path: string) {
  const { text } = draft(sessionId);
  const separator = text && !/\s$/.test(text) ? " " : "";
  editMessage(sessionId, `${text}${separator}${formatFileMention(path)} `);
}

export function setDraftQuote(sessionId: string, quote?: ConversationQuote) {
  if (!draft(sessionId).sending) change(sessionId, { quote: readConversationQuote(quote) });
}

export function clearRewoundQuote(sessionId: string, entries: ConversationEntry[], beforeEntryId: string) {
  const source = draft(sessionId).quote?.entryId;
  if (!source) return;
  const target = entries.findIndex(entry => entry.id === beforeEntryId);
  if (source === beforeEntryId || (target >= 0 && entries.findIndex(entry => entry.id === source) >= target)) {
    setDraftQuote(sessionId);
  }
}

export function reconcileDraftQuote(sessionId: string, completeHistory: ConversationEntry[], previous?: ConversationEntry[]) {
  const source = draft(sessionId).quote?.entryId;
  if (!source || (previous && !previous.some(entry => entry.id === source))) return;
  if (!completeHistory.some(entry => entry.id === source)) setDraftQuote(sessionId);
}

export function dismissDraftError(sessionId: string) {
  change(sessionId, { error: "" });
}

export function canSendDraft({ text, sending, attachments }: UnsentMessage) {
  return !sending && (!!text.trim() || attachments.length > 0) && attachments.every(item => item.status === "ready" && !!item.attachmentId);
}

function attachmentInUse(client: ControlClient, sessionId: string, id: AttachmentId) {
  const { conversations, snapshot } = client.store.getState();
  const session = snapshot.sessions.find(item => item.id === sessionId);
  return normalizeQueuedMessages(session?.queuedMessages).some(message => message.attachments.some(attachment => attachment.id === id))
    || conversations[sessionId]?.some(({ content }) => content.kind === "user" && content.attachments?.some(attachment => attachment.id === id));
}

export async function sendMessage(client: ControlClient, sessionId: string, mode: ConversationSendMode = "auto") {
  const current = draft(sessionId);
  if (!canSendDraft(current)) return;
  const attachmentIds = current.attachments.map(item => item.attachmentId!);
  if (attachmentIds.some(id => attachmentInUse(client, sessionId, id))) {
    change(sessionId, { error: "An attachment already appears in the conversation or queue. Check its message and remove it from this draft before sending again." });
    return;
  }
  change(sessionId, { sending: true, error: "" });
  const pending = draft(sessionId);
  const before = client.store.getState().conversations[sessionId];
  try {
    await client.call("conversation.send", { sessionId, mode, text: current.text, ...(current.quote && { quote: current.quote }), ...(attachmentIds.length ? { attachmentIds } : {}) });
    if (draft(sessionId) === pending) unsentMessages.setState({ [sessionId]: blankDraft });
  } catch (error) {
    if (draft(sessionId) !== pending) return;
    const state = client.store.getState();
    change(sessionId, { sending: false, error: state.status !== "connected"
      ? "Connection interrupted — this message may have reached Manager and appear later. Verify before resending."
      : mode === "queue" ? "Could not queue the message. Check the queue before retrying."
      : mode === "steer" ? "Could not send the message now. Check the conversation before retrying."
      : error instanceof Error ? error.message : String(error) });
    const entries = state.conversations[sessionId];
    if (before && entries && entries !== before && state.historyCursors[sessionId] === undefined) {
      reconcileDraftQuote(sessionId, entries, before);
    }
  }
}

function base64Chunk(blob: Blob): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new window.FileReader();
    reader.onload = () => {
      const result = reader.result as string;
      resolve(result.slice(result.lastIndexOf(",") + 1));
    };
    reader.onerror = () => reject(reader.error ?? Error("Unable to read file."));
    reader.readAsDataURL(blob);
  });
}

async function upload(client: ControlClient, sessionId: string, item: DraftAttachment) {
  const active = () => find(sessionId, item.id)?.status === "uploading";
  try {
    if (item.attachmentId) {
      await client.call("conversation.deleteAttachment", { sessionId, attachmentId: item.attachmentId });
      update(sessionId, item.id, { attachmentId: undefined });
      if (!active()) return;
    }
    const { attachmentId, chunkSize } = await client.call("conversation.beginAttachment", {
      sessionId, name: item.name, mimeType: item.mimeType, sizeBytes: item.sizeBytes,
    });
    if (!find(sessionId, item.id)) {
      await client.call("conversation.deleteAttachment", { sessionId, attachmentId });
      return;
    }
    update(sessionId, item.id, { attachmentId });
    for (let offset = 0; offset < item.file.size;) {
      if (!active()) return;
      const chunk = item.file.slice(offset, offset + chunkSize);
      if (!chunk.size) throw Error("Invalid upload chunk size.");
      const base64 = await base64Chunk(chunk);
      if (!active()) return;
      const { receivedBytes } = await client.call("conversation.appendAttachment", { sessionId, attachmentId, offset, base64 });
      if (receivedBytes !== offset + chunk.size) throw Error("Unexpected upload offset.");
      update(sessionId, item.id, { receivedBytes });
      offset = receivedBytes;
    }
    if (!active()) return;
    await client.call("conversation.finishAttachment", { sessionId, attachmentId });
    if (active()) update(sessionId, item.id, { status: "ready" });
  } catch (error) {
    if (active()) update(sessionId, item.id, { status: "failed" }, `Upload failed for "${item.name}". Retry or remove the attachment. ${error instanceof Error ? error.message : String(error)}`);
  }
}

function startUpload(client: ControlClient, sessionId: string, item: DraftAttachment) {
  uploads.set(item.id, upload(client, sessionId, item).finally(() => uploads.delete(item.id)));
}

export function retryAttachment(client: ControlClient, sessionId: string, id: string) {
  const item = find(sessionId, id);
  if (item?.status !== "failed") return;
  update(sessionId, id, { status: "uploading", receivedBytes: 0 }, "");
  startUpload(client, sessionId, item);
}

export async function removeAttachment(client: ControlClient, sessionId: string, id: string) {
  const item = find(sessionId, id);
  if (!item || item.status === "removing" || draft(sessionId).sending) return;
  if (item.status === "uploading") {
    update(sessionId, id, { status: "removing" }, "");
    await uploads.get(id);
  }
  const current = find(sessionId, id);
  if (!current) return;
  change(sessionId, { attachments: draft(sessionId).attachments.filter(attachment => attachment.id !== id), error: "" });
  if (!current.attachmentId || attachmentInUse(client, sessionId, current.attachmentId)) return;
  const remaining = draft(sessionId);
  try {
    await client.call("conversation.deleteAttachment", { sessionId, attachmentId: current.attachmentId });
  } catch (error) {
    if (draft(sessionId) === remaining) {
      change(sessionId, { error: `Removed "${item.name}" from this draft. Server cleanup failed. ${error instanceof Error ? error.message : String(error)}` });
    }
  }
}

let pastedTextNumber = 0;

export function pastedTextFile(text: string, attachments: readonly DraftAttachment[]) {
  if (new TextEncoder().encode(text).byteLength < 32 * 1024) return null;
  let name: string;
  do { name = `pasted-text-${++pastedTextNumber}.txt`; } while (attachments.some(item => item.name === name));
  return new window.File([text], name, { type: "text/plain" });
}

export function attachFiles(client: ControlClient, sessionId: string, files: File[]) {
  if (draft(sessionId).sending || !files.length) return;
  const added: DraftAttachment[] = [];
  const attachments = [...draft(sessionId).attachments];
  const errors = new Set<string>();
  for (const file of files) {
    if (attachments.length >= maxAttachments) {
      errors.add("Attach up to 5 files per message. Remove a file to add another.");
      break;
    }
    if (!file.size || file.size > maxBytes) {
      errors.add(file.size ? `"${file.name}" exceeds the 10 MiB per-file limit.` : `"${file.name}" is empty. Choose a file with content.`);
      continue;
    }
    const extension = file.name.match(/\.(png|jpe?g|gif|bmp|webp|avif|svg)$/i)?.[1].toLowerCase();
    const imageType = extension === "jpg" ? "jpeg" : extension === "svg" ? "svg+xml" : extension;
    const mimeType = file.type || (imageType ? `image/${imageType}` : "application/octet-stream");
    const kind = mimeType.startsWith("image/") ? "image" : "file";
    const subtype = mimeType.match(/^image\/([a-z0-9-]+)/i)?.[1].toLowerCase();
    const fallbackName = subtype ? `clipboard-image.${subtype === "jpeg" ? "jpg" : subtype}` : "attachment";
    const item: DraftAttachment = {
      id: crypto.randomUUID(), file, kind, name: file.name || fallbackName,
      sizeBytes: file.size, mimeType, status: "uploading", receivedBytes: 0,
    };
    attachments.push(item);
    added.push(item);
  }
  change(sessionId, { attachments, error: [...errors].join(" ") });
  for (const item of added) startUpload(client, sessionId, item);
}
