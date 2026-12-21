import { useEffect, useState } from "react";
import { createPortal } from "react-dom";
import { Icon } from "./icons";
import { ModalDialog } from "./modal-dialog";

export interface PreviewAttachment {
  id: string;
  kind: "image" | "file";
  name: string;
  sizeBytes: number;
  mimeType: string;
  file?: File;
  url?: string;
  readImageUrl?: () => Promise<string>;
  readFile?: (limit: number, signal: AbortSignal) => Promise<Blob>;
}

export function attachmentExtension(name: string) {
  const dot = name.lastIndexOf(".");
  if (dot < 0 || dot === name.length - 1) return "FILE";
  return Array.from(name.slice(dot + 1).toUpperCase()).slice(0, 6).join("");
}

export function attachmentSize(bytes: number) {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${Number((bytes / 1024).toFixed(1))} KiB`;
  return `${Number((bytes / (1024 * 1024)).toFixed(1))} MiB`;
}

function isText({ name, mimeType }: PreviewAttachment) {
  return /^text\/|(?:json|xml|javascript|yaml|toml)(?:$|;)/i.test(mimeType)
    || /\.(?:txt|md|log|csv|tsv|diff|patch|jsonl?|ya?ml|toml|ini|conf|sql|[cm]?[jt]sx?|rs|py|go|java|[ch](?:pp)?|css|html?|sh)$/i.test(name);
}

export function useAttachmentImage({ file, url, readImageUrl }: PreviewAttachment, active: boolean) {
  const [loaded, setLoaded] = useState<{ url?: string; error?: string }>({});
  useEffect(() => {
    if (!active || url) return;
    let cancelled = false;
    let localUrl: string | undefined;
    async function load() {
      const imageUrl = file ? (localUrl = URL.createObjectURL(file)) : await readImageUrl!();
      if (!cancelled) setLoaded({ url: imageUrl });
    }
    setLoaded({});
    void load().catch(() => { if (!cancelled) setLoaded({ error: "Image could not be loaded." }); });
    return () => {
      cancelled = true;
      if (localUrl) URL.revokeObjectURL(localUrl);
    };
  }, [file, url, readImageUrl, active]);
  return url ? { url } : loaded;
}

function PreviewImage({ item, zoom }: { item: PreviewAttachment; zoom: number }) {
  const { url, error } = useAttachmentImage(item, true);
  const [dimensions, setDimensions] = useState<{ width: number; height: number }>();
  const width = dimensions && `min(${zoom * dimensions.width}px, ${zoom * 100}%, ${zoom * 66 * dimensions.width / dimensions.height}vh)`;
  return <div className="attachment-image-stage">
    {url ? <img alt={item.name} src={url} style={width ? { width, maxWidth: "none", maxHeight: "none" } : undefined}
      onLoad={event => {
        const { naturalWidth, naturalHeight } = event.currentTarget;
        if (naturalHeight) setDimensions({ width: naturalWidth, height: naturalHeight });
      }} /> :
      <p role={error ? "alert" : "status"}>{error ?? "Loading image..."}</p>}
  </div>;
}

const pageLines = 200;

function NumberedText({ text }: { text: string }) {
  const [offsets, setOffsets] = useState([0]);
  const offset = offsets[offsets.length - 1];
  let end = offset;
  let count = 0;
  do {
    end = text.indexOf("\n", end) + 1;
    count++;
  } while (end > 0 && end < text.length && count < pageLines);
  const hasNext = end > 0 && end < text.length;
  const first = (offsets.length - 1) * pageLines + 1;
  const numbers = Array.from({ length: count }, (_, index) => first + index).join("\n");
  return <>
    <pre className="attachment-text-page" key={offset}>
      <span className="attachment-line-numbers" aria-hidden="true">{numbers}</span>
      <code>{text.slice(offset, hasNext ? end - 1 : undefined)}</code>
    </pre>
    {(count === pageLines || offsets.length > 1) && <footer className="modal-foot">
      <button type="button" className="btn btn-xs" disabled={offsets.length === 1}
        onClick={() => setOffsets(offsets.slice(0, -1))}>Previous lines</button>
      <span>Lines {first}–{first + count - 1}</span>
      <button type="button" className="btn btn-xs" disabled={!hasNext}
        onClick={() => setOffsets([...offsets, end])}>Next lines</button>
    </footer>}
  </>;
}

export const MAX_PREVIEW_BYTES = 256 * 1024;

function FileMetadata({ item }: { item: PreviewAttachment }) {
  return <div className="modal-body"><p>No inline preview for this file type.</p>
    <p>{item.mimeType || "Unknown type"} · {attachmentSize(item.sizeBytes)}</p></div>;
}

function PreviewText({ item }: { item: PreviewAttachment }) {
  const { file, readFile, sizeBytes } = item;
  const [preview, setPreview] = useState<{ text: string } | "binary" | "failed">();
  const truncated = sizeBytes > MAX_PREVIEW_BYTES;
  useEffect(() => {
    const controller = new AbortController();
    const { signal } = controller;
    async function load() {
      const blob = file ? file.slice(0, MAX_PREVIEW_BYTES) : await readFile!(MAX_PREVIEW_BYTES, signal);
      const bytes = new Uint8Array(await blob.arrayBuffer());
      if (!signal.aborted) setPreview(bytes.includes(0) ? "binary" : { text: new TextDecoder().decode(bytes, { stream: truncated }) });
    }
    void load().catch(() => { if (!signal.aborted) setPreview("failed"); });
    return () => controller.abort();
  }, [file, readFile, truncated]);
  if (!preview) return <p className="modal-body" role="status">Loading file...</p>;
  if (preview === "failed") return <p className="modal-body" role="alert">File could not be loaded.</p>;
  if (preview === "binary") return <FileMetadata item={item} />;
  return <>
    {truncated && <p className="attachment-preview-limit">Preview truncated to the first {attachmentSize(MAX_PREVIEW_BYTES)} of {attachmentSize(sizeBytes)}.</p>}
    <NumberedText text={preview.text} />
  </>;
}

export function AttachmentPreview({ items, initialId, onClose }: {
  items: PreviewAttachment[]; initialId: string; onClose(): void;
}) {
  const [selectedId, setSelectedId] = useState(initialId);
  const [zoom, setZoom] = useState(1);
  const index = Math.max(0, items.findIndex(item => item.id === selectedId));
  const item = items[index];
  const canSwitch = item?.kind === "image" && items.length > 1;
  function move(delta: number) {
    setSelectedId(items[(index + delta + items.length) % items.length].id);
    setZoom(1);
  }
  if (!item) return null;
  return createPortal(<ModalDialog className="attachment-dialog" onDismiss={onClose} dismissOnBackdrop
    aria-label={item.kind === "image" ? "Image preview" : "File preview"}
    onKeyDown={event => {
      if (canSwitch && (event.key === "ArrowLeft" || event.key === "ArrowRight")) {
        event.preventDefault();
        move(event.key === "ArrowLeft" ? -1 : 1);
      }
    }}>
    <header className="modal-head">
      <div className="attachment-dialog-title"><strong title={item.name}>{item.name}</strong>
        <span>{attachmentSize(item.sizeBytes)}{canSwitch && ` · ${index + 1} / ${items.length}`}</span></div>
      <div className="attachment-actions">
        {canSwitch && <>
          <button type="button" className="btn btn-sm" aria-label="Previous image" onClick={() => move(-1)}><Icon name="chevron-left" size={14} /></button>
          <button type="button" className="btn btn-sm" aria-label="Next image" onClick={() => move(1)}><Icon name="chevron-right" size={14} /></button>
        </>}
        {item.kind === "image" && <>
          <button type="button" className="btn btn-sm" aria-label="Zoom out" disabled={zoom <= 0.5} onClick={() => setZoom(zoom - 0.25)}><Icon name="minus" size={14} /></button>
          <span>{Math.round(zoom * 100)}%</span>
          <button type="button" className="btn btn-sm" aria-label="Zoom in" disabled={zoom >= 2.5} onClick={() => setZoom(zoom + 0.25)}><Icon name="plus" size={14} /></button>
        </>}
        <button type="button" className="btn btn-ghost btn-sm" aria-label="Close preview" onClick={onClose}><Icon name="close" size={14} /></button>
      </div>
    </header>
    {item.kind === "image" ? <PreviewImage key={item.id} item={item} zoom={zoom} />
      : isText(item) ? <PreviewText key={item.id} item={item} />
      : <FileMetadata item={item} />}
  </ModalDialog>, document.body);
}
