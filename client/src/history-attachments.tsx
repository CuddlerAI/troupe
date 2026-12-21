import { useEffect, useMemo, useRef, useState } from "react";
import { useStore } from "zustand";
import { AttachmentPreview, attachmentExtension, attachmentSize, useAttachmentImage, type PreviewAttachment } from "./attachment-preview";
import type { ControlClient } from "./control-client";
import { QuoteLink } from "./composer-quote";
import { readConversationQuote } from "./conversation-quote-data";
import type { ConversationAttachment, ConversationQuote, FileChunk } from "./generated/contract";

async function readBlob(client: ControlClient, sessionId: string, item: ConversationAttachment, maxBytes: number, signal: AbortSignal) {
  const chunks: Uint8Array<ArrayBuffer>[] = [];
  const end = Math.min(item.sizeBytes, maxBytes);
  let offset = 0;
  while (offset < end) {
    signal.throwIfAborted();
    const limit = Math.min(262144, end - offset);
    const chunk: FileChunk = await client.call("conversation.readAttachment", { sessionId, attachmentId: item.id, offset, limit });
    signal.throwIfAborted();
    const bytes = Uint8Array.from(atob(chunk.base64), char => char.charCodeAt(0));
    offset += bytes.length;
    if (!bytes.length || bytes.length > limit || (chunk.nextOffset ?? item.sizeBytes) !== offset) throw Error("Invalid attachment chunk.");
    chunks.push(bytes);
  }
  return new Blob(chunks, { type: item.mimeType });
}

function storedPreview(client: ControlClient, sessionId: string, item: ConversationAttachment): PreviewAttachment & { release?(): void } {
  if (item.kind === "file") return { ...item, readFile: (limit, signal) => readBlob(client, sessionId, item, limit, signal) };
  let pending: Promise<string> | undefined;
  let controller: AbortController | undefined;
  let url: string | undefined;
  return {
    ...item,
    readImageUrl() {
      if (!pending) {
        controller = new AbortController();
        const { signal } = controller;
        pending = readBlob(client, sessionId, item, item.sizeBytes, signal).then(blob => {
          signal.throwIfAborted();
          url = URL.createObjectURL(blob);
          return url;
        }).catch(error => {
          if (!signal.aborted) pending = undefined;
          throw error;
        });
      }
      return pending;
    },
    release() {
      controller?.abort();
      pending = undefined;
      if (url) URL.revokeObjectURL(url);
      url = undefined;
    },
  };
}

function ImageTile({ item, connected, open }: { item: PreviewAttachment; connected: boolean; open(): void }) {
  const tile = useRef<HTMLButtonElement>(null);
  const [visible, setVisible] = useState(false);
  useEffect(() => {
    if (typeof IntersectionObserver === "undefined") { setVisible(true); return; }
    const target = tile.current!;
    const observer = new IntersectionObserver(entries => {
      if (entries.some(entry => entry.isIntersecting)) {
        setVisible(true);
        observer.disconnect();
      }
    }, { root: target.closest(".conversation-scroll"), rootMargin: "160px" });
    observer.observe(target);
    return () => observer.disconnect();
  }, []);
  const { url, error } = useAttachmentImage(item, visible && connected);
  return <button type="button" ref={tile} className="sent-img-tile" aria-label={`Preview ${item.name}`} title={error ?? item.name} onClick={open}>
    {url && <img alt="" src={url} />}
    <span>{item.name}</span>
  </button>;
}

export function UserMessage({ text, attachments, quote, client, sessionId }: {
  text: string; attachments?: ConversationAttachment[]; quote?: ConversationQuote | null; client: ControlClient; sessionId: string;
}) {
  const cited = readConversationQuote(quote);
  const connected = useStore(client.store, state => state.status === "connected");
  const items = useMemo(() => attachments?.map(item => storedPreview(client, sessionId, item)) ?? [], [attachments, client, sessionId]);
  useEffect(() => () => items.forEach(item => item.release?.()), [items]);
  const [opened, setOpened] = useState<string>();
  const images = items.filter(item => item.kind === "image");
  const files = items.filter(item => item.kind === "file");
  const selected = items.find(item => item.id === opened);
  return <div className="msg-user-wrap user-attachments">
    {images.length > 0 && <div className="sent-img-row">{images.map(item =>
      <ImageTile key={item.id} item={item} connected={connected} open={() => setOpened(item.id)} />)}</div>}
    {(cited || !!text.trim()) && <div className="msg-user-box conversation-bubble">
      {cited && <QuoteLink quote={cited} sessionId={sessionId} history />}
      {text.trim() && <div data-quote-text>{text}</div>}
    </div>}
    {files.length > 0 && <div className="sent-file-chips">{files.map(item =>
      <button key={item.id} type="button" className="sent-file-chip" aria-label={`Preview ${item.name}`} title={item.name} onClick={() => setOpened(item.id)}>
        <span className="sent-file-ext">{attachmentExtension(item.name)}</span>
        <span className="sent-file-name">{item.name}</span><span>{attachmentSize(item.sizeBytes)}</span>
      </button>)}</div>}
    {selected && <AttachmentPreview items={selected.kind === "image" ? images : [selected]} initialId={selected.id}
      onClose={() => setOpened(undefined)} />}
  </div>;
}
