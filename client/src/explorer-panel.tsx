import { FindSlot } from "./find-bar";
import { useCallback, useMemo, useState, useSyncExternalStore, type ReactNode } from "react";
import { ContextMenu } from "./context-menu";
import type { ControlClient } from "./control-client";
import {
  archiveDisplayPath,
  ExplorerStore,
  isMarkdownPath,
  type ExplorerOpenRequest,
} from "./explorer-store";
import type { ExplorerContentMatch, ExplorerEntryKind, ExplorerRoot, Machine } from "./generated/contract";
import { Icon as SharedIcon } from "./icons";
import { machineLabel } from "./machine-label";
import { Markdown } from "./markdown";
import type { Notify } from "./toast-stack";

type State = ReturnType<ExplorerStore["getSnapshot"]>;
interface ExplorerPanelProps {
  rpc: Pick<ControlClient, "call">;
  sessionId: string;
  machines?: Machine[];
  controlMachineId?: string | null;
  openRequest?: ExplorerOpenRequest;
  onMention?(path: string): void;
  onNotify: Notify;
}

const ZOOM_STEPS = [50, 75, 100, 125, 150, 175, 200, 225, 250] as const;

const icons = {
  collapse: "m2 3 2 2-2 2m0 2 2 2-2 2M7 5h7M7 11h7",
  refresh: "M14 2v4h-4M2 14v-4h4M13.7 6a6 6 0 0 0-10.9-1M2.3 10a6 6 0 0 0 10.9 1",
  more: "M2.5 8h.8M7.6 8h.8M12.7 8h.8",
  filter: "M1 3h14M3.5 8h9M6.5 13h3",
  clear: "m4 4 8 8M12 4l-8 8",
  folder: "M1.5 4a1 1 0 0 1 1-1H6l1.5 2h6a1 1 0 0 1 1 1v6a1 1 0 0 1-1 1h-11a1 1 0 0 1-1-1Z",
  file: "M4 1.5h5l3.5 3.5v8.5a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1v-11a1 1 0 0 1 1-1ZM8.5 2v4h3.5M5.5 8.5h4.5M5.5 11h4.5",
  symlink: "M7 4.5 9 2.5a3.2 3.2 0 0 1 4.5 4.5L11 9.5M9 11.5l-2 2A3.2 3.2 0 0 1 2.5 9L5 6.5M5.5 10.5l5-5",
  chevron: "m6 4 4 4-4 4",
};

function TreeIcon({ name }: { name: keyof typeof icons }) {
  return <svg width="15" height="15" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth={name === "more" ? 2.4 : 1.4}
    strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><path d={icons[name]} /></svg>;
}

function EntryIcon({ kind }: { kind: ExplorerEntryKind }) {
  return <TreeIcon name={kind === "directory" ? "folder" : kind} />;
}

function Notice({ children }: { children: ReactNode }) {
  return <p className="explorer-notice" role="status">{children}</p>;
}

function Failure({ message, retry }: { message: string; retry(): void }) {
  return <div className="explorer-error" role="alert"><span>{message}</span>
    <button type="button" className="btn btn-xs" onClick={retry}>Retry</button></div>;
}

export async function copyPath(path: string, onNotify: Notify) {
  try {
    await navigator.clipboard.writeText(path);
    onNotify("Path copied.", "success");
  } catch {
    onNotify("Clipboard unavailable. Copy the path manually.", "error", path);
  }
}

function formatFileSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KiB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MiB`;
}

function imageFormatLabel(mime: string): string {
  const normalized = mime.toLowerCase();
  if (normalized === "image/png") return "PNG";
  if (normalized === "image/jpeg") return "JPEG";
  if (normalized === "image/gif") return "GIF";
  if (normalized === "image/webp") return "WEBP";
  return mime.toUpperCase();
}

function rootMachineName(
  root: ExplorerRoot,
  machines?: Machine[],
  controlMachineId: string | null = null,
): string | null {
  if (!machines || !root.machineId) return null;
  return machineLabel(machines, controlMachineId, root.machineId);
}

export function formatRootLabel(
  root: ExplorerRoot,
  machines?: Machine[],
  controlMachineId: string | null = null,
): string {
  const name = root.kind === "project"
    ? `${root.label} (Project)`
    : root.kind === "session"
      ? (root.label || "Session")
      : root.label;
  const machine = rootMachineName(root, machines, controlMachineId);
  const parts = [name, machine, root.branch].filter(Boolean).join(" · ");
  return root.available ? parts : `${parts} (Offline)`;
}

function Toolbar({ state, store, root, machines, controlMachineId, onNotify }: {
  state: State; store: ExplorerStore; root?: ExplorerRoot; machines?: Machine[]; controlMachineId?: string | null; onNotify: Notify;
}) {
  const [menu, setMenu] = useState<{ trigger: HTMLButtonElement; x: number; y: number } | null>(null);
  const closeMenu = useCallback(() => setMenu(null), []);
  return <header className="explorer-header">
    {root && state.roots.length > 1
      ? <select aria-label="Root directory" title={root.path} className="explorer-root"
          data-offline={!root.available || undefined} value={root.id}
          onChange={event => store.selectRoot(event.currentTarget.value)}>
          {state.roots.map(item => <option key={item.id} value={item.id} disabled={!item.available}
            data-offline={!item.available || undefined}>
            {formatRootLabel(item, machines, controlMachineId)}
          </option>)}
        </select>
      : <strong className="explorer-root" data-offline={root && !root.available ? true : undefined} title={root?.path}>
          {root ? formatRootLabel(root, machines, controlMachineId) : "Explorer"}
        </strong>}
    <div className="explorer-actions">
      <button type="button" aria-label="Collapse all" title="Collapse all" disabled={!state.expanded.size}
        onClick={() => store.collapseAll()}><TreeIcon name="collapse" /></button>
      <button type="button" aria-label="Refresh" title="Refresh" onClick={() => store.refresh()}><TreeIcon name="refresh" /></button>
      <button type="button" aria-label="More" title="More" aria-haspopup="menu" aria-expanded={!!menu}
        onClick={event => {
          if (menu) return closeMenu();
          const trigger = event.currentTarget;
          const { right, bottom } = trigger.getBoundingClientRect();
          setMenu({ trigger, x: right, y: bottom });
        }}><TreeIcon name="more" /></button>
    </div>
    {menu && <ContextMenu {...menu} toggleTrigger label="Explorer options" onClose={closeMenu} items={[
      { id: "hidden", label: state.showHidden ? "Hide hidden files" : "Show hidden files", disabled: !root, onSelect: () => store.toggleHidden() },
      { id: "copy", label: "Copy root path", disabled: !root, onSelect: () => root && copyPath(root.path, onNotify) },
    ]} />}
  </header>;
}

function SearchBox({ state, store }: { state: State; store: ExplorerStore }) {
  const placeholder = state.mode === "names" ? "Find files" : "Search in files";
  return <div className="explorer-controls">
    <div className="explorer-modes" role="group" aria-label="Search mode">
      {(["names", "contents"] as const).map(mode => <button type="button" key={mode} aria-pressed={state.mode === mode}
        onClick={() => store.setMode(mode)}>{mode === "names" ? "Names" : "Contents"}</button>)}
    </div>
    <div className="explorer-search"><TreeIcon name="filter" />
      <input aria-label={placeholder} placeholder={placeholder} value={state.query} spellCheck={false}
        onChange={event => store.setQuery(event.currentTarget.value)} />
      {state.query && <button type="button" aria-label="Clear search" title="Clear search" onClick={() => store.setQuery("")}><TreeIcon name="clear" /></button>}
    </div>
  </div>;
}

function revealRow(node: HTMLElement | null) {
  node?.scrollIntoView({ block: "nearest", inline: "nearest" });
}

function Directory({ path, state, store, depth = 0 }: { path: string; state: State; store: ExplorerStore; depth?: number }) {
  const resource = state.directories.get(path);
  if (resource?.error) return <Failure message={resource.error} retry={() => store.retryDirectory(path)} />;
  if (!resource?.data) return <Notice>Loading directory…</Notice>;
  const { entries, truncated } = resource.data;
  const visible = entries.filter(entry => state.showHidden || !entry.hidden);
  return <ul className="explorer-list" aria-label={path || "Root entries"}>
    {visible.map(entry => {
      const directory = entry.kind === "directory";
      const open = directory && state.expanded.has(entry.path);
      const revealed = entry.path === state.revealedPath;
      return <li key={entry.path}>
        <button type="button" className="explorer-entry" title={entry.path} aria-label={entry.path}
          aria-expanded={directory ? open : undefined} aria-current={revealed ? "true" : undefined}
          ref={revealed ? revealRow : undefined}
          style={{ paddingInlineStart: 4 + Math.min(depth, 6) * 10 }}
          onClick={() => directory ? store.toggleDirectory(entry.path) : store.openFile(entry.path)}>
          <span className="explorer-disclosure" data-open={open}>{directory && <TreeIcon name="chevron" />}</span>
          <EntryIcon kind={entry.kind} /><span className="explorer-ellipsis">{entry.name}</span>
        </button>
        {open && <Directory path={entry.path} depth={depth + 1} state={state} store={store} />}
      </li>;
    })}
    {!visible.length && <li><Notice>{entries.length ? "No visible entries." : "Empty directory."}</Notice></li>}
    {truncated && <li><Notice>Directory listing truncated.</Notice></li>}
  </ul>;
}

function HighlightedLine({ matches, query }: { matches: ExplorerContentMatch[]; query: string }) {
  const characters = Array.from(matches[0].text);
  const needleLength = query.toLowerCase().length;
  const parts: ReactNode[] = [];
  let end = 0;
  for (const { column } of matches) {
    const start = column - 1;
    if (start < end || start >= characters.length) continue;
    parts.push(characters.slice(end, start).join(""));
    end = start;
    let length = 0;
    while (length < needleLength && end < characters.length) length += characters[end++].toLowerCase().length;
    parts.push(<mark key={start}>{characters.slice(start, end).join("")}</mark>);
  }
  const beyondSnippet = matches.some(hit => hit.column > characters.length);
  return <>{parts}{characters.slice(end).join("")}{beyondSnippet && <> … <mark>{query}</mark></>}</>;
}

function ContentMatches({ matches, query, store }: { matches: ExplorerContentMatch[]; query: string; store: ExplorerStore }) {
  const groups = new Map<string, Map<number, ExplorerContentMatch[]>>();
  for (const match of matches) {
    const lines = groups.get(match.path) ?? new Map<number, ExplorerContentMatch[]>();
    const sameLine = lines.get(match.line) ?? [];
    sameLine.push(match);
    lines.set(match.line, sameLine);
    groups.set(match.path, lines);
  }
  return <>{Array.from(groups, ([path, lines]) => <section className="explorer-group" key={path} aria-label={path}>
    <h3 title={path}><TreeIcon name="file" /><span className="explorer-ellipsis">{path}</span></h3>
    {Array.from(lines, ([line, hits]) => <button type="button" key={line} className="explorer-match" title={hits[0].text}
      aria-label={`${path}, line ${line}`} onClick={() => store.openFile(path, line)}>
      <span className="explorer-line-number">{line}</span><span className="explorer-snippet"><HighlightedLine matches={hits} query={query} /></span>
    </button>)}
  </section>)}</>;
}

function Results({ state, store }: { state: State; store: ExplorerStore }) {
  if (!state.query.trim()) return state.mode === "names" ? <Directory path="" state={state} store={store} /> : <Notice>Type to search file contents.</Notice>;
  if (state.search.error) return <Failure message={state.search.error} retry={() => store.refresh()} />;
  const results = state.search.data;
  if (!results || state.search.loading) return <Notice>Searching…</Notice>;
  return <>
    {results.files.map(file => <button type="button" className="explorer-name-result" key={file.path} aria-label={file.path} title={file.path}
      onClick={() => file.kind === "directory" ? store.revealDirectory(file.path) : store.openFile(file.path)}>
      <EntryIcon kind={file.kind} /><span><strong className="explorer-ellipsis">{file.path.split("/").pop()}</strong><small className="explorer-ellipsis">{file.path}</small></span>
    </button>)}
    {results.matches.length > 0 && <ContentMatches matches={results.matches} query={results.query} store={store} />}
    {!results.matches.length && !results.files.length && <Notice>No matches found.</Notice>}
    {results.truncated && <Notice>Search results truncated.</Notice>}
  </>;
}

function centerLine(node: HTMLElement | null) {
  node?.scrollIntoView({ block: "center", inline: "nearest" });
}

function fitsNarrowPreview(line: string) {
  return line.length <= 16 && line.replaceAll("\t", "    ").length <= 16;
}

function SourceLines({ content, startLine, endLine }: { content: string; startLine?: number; endLine?: number }) {
  const lines = useMemo(() => content.split(/\r?\n/), [content]);
  const grouped = lines.length > 2000;
  const rangeStart = startLine;
  const rangeEnd = startLine !== undefined ? Math.max(startLine, endLine ?? startLine) : undefined;
  const inRange = (lineNo: number) => rangeStart !== undefined && rangeEnd !== undefined && lineNo >= rangeStart && lineNo <= rangeEnd;
  const rows: ReactNode[] = [];
  for (let start = 0; start < lines.length;) {
    const first = start + 1;
    const highlighted = inRange(first);
    const anchor = first === rangeStart;
    let end = start + 1;
    if (grouped && !highlighted && fitsNarrowPreview(lines[start])) {
      while (end < lines.length && end - start < 128 && !inRange(end + 1) && fitsNarrowPreview(lines[end])) end++;
    }
    const chunk = lines.slice(start, end);
    rows.push(<div className="explorer-source-line" key={first} data-line={first}
      ref={anchor ? centerLine : undefined} aria-current={highlighted ? "location" : undefined}>
      <span className="explorer-line-number" aria-hidden="true">{chunk.map((_, i) => first + i).join("\n")}</span>
      <code>{chunk.join("\n")}</code>
    </div>);
    start = end;
  }
  return <div className="explorer-source" aria-label="File contents" tabIndex={0} data-grouped={grouped}>{rows}</div>;
}

function ImageViewer({ mime, src, sizeBytes, alt }: {
  mime: string; src: string; sizeBytes: number; alt: string;
}) {
  const [zoom, setZoom] = useState<"fit" | number>("fit");
  const [dims, setDims] = useState<{ width: number; height: number } | null>(null);
  const effectiveZoom = zoom === "fit" ? 100 : zoom;
  const format = imageFormatLabel(mime);

  function stepZoom(delta: -1 | 1) {
    const current = zoom === "fit" ? 100 : zoom;
    const index = ZOOM_STEPS.findIndex(step => step >= current);
    const baseIndex = index === -1 ? ZOOM_STEPS.length - 1 : index;
    const nextIndex = Math.max(0, Math.min(ZOOM_STEPS.length - 1, baseIndex + delta));
    setZoom(ZOOM_STEPS[nextIndex]);
  }

  return <>
    <div className="explorer-image-toolbar">
      <span className="explorer-image-meta mono" title={`${dims ? `${dims.width} × ${dims.height} · ` : ""}${format} · ${formatFileSize(sizeBytes)}`}>
        {dims ? `${dims.width} × ${dims.height} · ` : ""}{format} · {formatFileSize(sizeBytes)}
      </span>
      <div className="explorer-image-controls" role="group" aria-label="Image zoom controls">
        <button type="button" aria-label="Zoom out" title="Zoom out" disabled={effectiveZoom <= ZOOM_STEPS[0]}
          onClick={() => stepZoom(-1)}><SharedIcon name="minus" size={14} /></button>
        <button type="button" className="explorer-zoom-readout mono" aria-label="Actual size (100%)" title="Actual size (100%)"
          onClick={() => setZoom(100)}>{effectiveZoom}%</button>
        <button type="button" aria-label="Zoom in" title="Zoom in" disabled={effectiveZoom >= ZOOM_STEPS[ZOOM_STEPS.length - 1]}
          onClick={() => stepZoom(1)}><SharedIcon name="plus" size={14} /></button>
        <button type="button" className="explorer-zoom-fit" aria-pressed={zoom === "fit"}
          onClick={() => setZoom("fit")}>Fit</button>
      </div>
    </div>
    <div className={zoom === "fit" ? "explorer-image-stage is-fit" : "explorer-image-stage"}
      data-zoom={zoom === "fit" ? "fit" : String(zoom)} tabIndex={0} aria-label="Image preview">
      <img
        src={src}
        alt={alt}
        style={zoom !== "fit" && dims
          ? { width: Math.round(dims.width * zoom / 100), height: Math.round(dims.height * zoom / 100) }
          : undefined}
        onLoad={event => {
          const { naturalWidth, naturalHeight } = event.currentTarget;
          if (naturalWidth > 0 && naturalHeight > 0) setDims({ width: naturalWidth, height: naturalHeight });
        }}
      />
    </div>
  </>;
}

function Viewer({ preview, store, machines, controlMachineId, onMention, onNotify }: Pick<ExplorerPanelProps, "machines" | "controlMachineId" | "onMention" | "onNotify"> & {
  preview: NonNullable<State["preview"]>; store: ExplorerStore;
}) {
  const { path, data, error, startLine, endLine, source, viewMode } = preview;
  const isArchive = source.kind === "archive";
  const displayPath = isArchive ? archiveDisplayPath(path) : path;
  const markdown = isMarkdownPath(path);
  const showMarkdownSwitch = markdown && !data?.binary && !data?.imageMime;
  const mentionEnabled = Boolean(onMention) && !isArchive;
  const previewBytes = useMemo(() => data?.truncated && !data.binary ? new TextEncoder().encode(data.content).length : null, [data]);
  return <>
    {isArchive && <div className="explorer-archive-banner" role="status">
      <span className="badge badge-violet"><SharedIcon name="archive" size={14} />Archived copy</span>
      <span>Read only</span>
    </div>}
    <div className="explorer-preview-header" data-markdown={showMarkdownSwitch ? "true" : undefined}>
      <button type="button" className="explorer-back-btn" aria-label="Back" title="Back" onClick={() => store.back()}>
        <SharedIcon name="arrow-left" size={14} /><span>Back</span>
      </button>
      <strong title={path} className="explorer-ellipsis explorer-preview-path">{displayPath}</strong>
      {showMarkdownSwitch && <div className="session-view-switch explorer-preview-modes" role="group" aria-label="Markdown view mode">
        <button type="button" aria-pressed={viewMode === "preview"} onClick={() => store.setPreviewMode("preview")}>Preview</button>
        <button type="button" aria-pressed={viewMode === "source"} onClick={() => store.setPreviewMode("source")}>Source</button>
      </div>}
      <button type="button" className="explorer-copy-btn" aria-label="Copy path" title="Copy path" onClick={() => void copyPath(path, onNotify)}>
        <SharedIcon name="copy" size={14} /><span className="explorer-action-label">Copy path</span>
      </button>
      <button type="button" className="explorer-mention-btn" aria-label="@ Mention" title="@ Mention" disabled={!mentionEnabled} onClick={() => onMention?.(path)}>
        <span className="explorer-at" aria-hidden="true">@</span><span className="explorer-action-label">Mention</span>
      </button>
    </div>
    {error ? <Failure message={error} retry={() => store.refresh()} />
      : !data || preview.loading ? <Notice>Loading file…</Notice>
      : data.imageMime ? (preview.imageUrl
        ? <ImageViewer key={`${source.kind}:${path}:${preview.imageUrl}`} mime={data.imageMime} src={preview.imageUrl} sizeBytes={data.sizeBytes} alt={displayPath} />
        : data.truncated
          ? <Notice>Image exceeds 5 MiB preview limit ({formatFileSize(data.sizeBytes)}).</Notice>
          : <Notice>Image preview is unavailable.</Notice>)
      : data.binary ? <Notice>Binary file preview is not supported. ({data.sizeBytes.toLocaleString("en-US")} bytes)</Notice>
      : <>
        {previewBytes !== null && <Notice>Preview truncated to first {previewBytes.toLocaleString("en-US")} bytes.</Notice>}
        {preview.lineOutsidePreview && <Notice>Line {startLine} is beyond the preview limit.</Notice>}
        {data.sizeBytes > 0 && <FindSlot key={path} area="file" />}
        {!data.sizeBytes ? <Notice>Empty file</Notice>
          : markdown && viewMode === "preview"
            ? <div className="explorer-markdown" tabIndex={0} aria-label="Markdown preview">
                <Markdown
                  text={data.content}
                  onOpenFileLink={link => {
                    void store.openNestedLink(link, { machines, controlMachineId, onNotify });
                  }}
                />
              </div>
            : <SourceLines
                content={data.content}
                startLine={preview.lineOutsidePreview ? undefined : startLine}
                endLine={preview.lineOutsidePreview ? undefined : endLine}
              />}
      </>}
  </>;
}

export function ExplorerPanel({
  rpc,
  sessionId,
  machines,
  controlMachineId = null,
  openRequest,
  onMention,
  onNotify,
}: ExplorerPanelProps) {
  const store = useMemo(() => new ExplorerStore(rpc, sessionId), [rpc, sessionId]);
  const state = useSyncExternalStore(store.subscribe, store.getSnapshot, store.getSnapshot);
  const subscribeOpenRequest = useCallback(() => {
    if (openRequest) store.applyOpenRequest(openRequest);
    return () => {};
  }, [store, openRequest]);
  const requestSeq = () => openRequest?.seq ?? -1;
  useSyncExternalStore(subscribeOpenRequest, requestSeq, requestSeq);

  const root = state.roots.find(item => item.id === state.rootId);
  const offlineMachine = root && !root.available ? rootMachineName(root, machines, controlMachineId) : null;
  let body: ReactNode;
  if (state.preview?.source.kind === "archive") {
    body = <Viewer store={store} preview={state.preview} machines={machines} controlMachineId={controlMachineId}
      onMention={onMention} onNotify={onNotify} />;
  } else if (state.rootsError) body = <Failure message={state.rootsError} retry={() => store.refresh()} />;
  else if (!root) body = <Notice>{state.rootsLoading ? "Loading directories…" : "No directory is associated with this session."}</Notice>;
  else if (!root.available) body = <Failure
    message={offlineMachine ? `Machine ${offlineMachine} is offline.` : "The target Machine is offline."}
    retry={() => store.refresh()} />;
  else if (state.preview) body = <Viewer store={store} preview={state.preview} machines={machines} controlMachineId={controlMachineId}
    onMention={onMention} onNotify={onNotify} />;
  else body = <><SearchBox store={store} state={state} /><FindSlot area="explorer" /><div className="explorer-results"><Results state={state} store={store} /></div></>;
  return <section className="stage-pane right-split explorer-panel" aria-label="Explorer panel">
    <Toolbar key={JSON.stringify([sessionId, state.rootId])} store={store} state={state} root={root}
      machines={machines} controlMachineId={controlMachineId} onNotify={onNotify} />
    {body}
  </section>;
}
