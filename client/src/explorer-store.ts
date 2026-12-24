import type { ControlClient } from "./control-client";
import type { ParsedFileLink } from "./file-link";
import type {
  ExplorerFileContent,
  ExplorerListResult,
  ExplorerResolvedPath,
  ExplorerRoot,
  ExplorerSearchMode,
  ExplorerSearchResult,
  FileChunk,
  Machine,
} from "./generated/contract";
import { machineLabel } from "./machine-label";
import { RpcError } from "./rpc";
import type { Notify } from "./toast-stack";

const TEXT_INITIAL_MAX_BYTES = 128 * 1024;
const TEXT_EXPANDED_MAX_BYTES = 512 * 1024;
const IMAGE_PREVIEW_MAX_BYTES = 5 * 1024 * 1024;
const ARCHIVE_IMAGE_CHUNK_BYTES = 512 * 1024;
const ARCHIVE_CANONICAL_RUN_PATH = /\/runs\/[^/]+\/[^/]+\/[0-9a-f]{16,}\/(.+)$/i;
const ARCHIVE_FALLBACK_RUN_PATH = /\/runs\/(?:[^/]+\/)*?[0-9a-f]{16,}\/(.+)$/i;

export interface Resource<T> {
  loading: boolean;
  error: string | null;
  data: T | null;
}

export type ExplorerPreviewMode = "preview" | "source";

export type ExplorerPreviewSource =
  | { kind: "file"; rootId: string }
  | { kind: "archive"; fileId: string; sizeBytes: number };

export interface ExplorerHistoryEntry {
  source: ExplorerPreviewSource;
  path: string;
  startLine?: number;
  endLine?: number;
  viewMode: ExplorerPreviewMode;
}

export type ExplorerPreview = Resource<ExplorerFileContent> & {
  source: ExplorerPreviewSource;
  path: string;
  startLine?: number;
  endLine?: number;
  lineOutsidePreview: boolean;
  viewMode: ExplorerPreviewMode;
  imageUrl?: string | null;
};

type LiveNavigationTarget =
  | { kind: "file"; rootId: string; path: string; startLine?: number; endLine?: number; viewMode?: ExplorerPreviewMode }
  | { kind: "directory"; rootId: string; path: string };

interface PreviewMeta {
  source: ExplorerPreviewSource;
  path: string;
  startLine?: number;
  endLine?: number;
  viewMode: ExplorerPreviewMode;
}

export type ExplorerNavigationTarget =
  | { kind: "file"; rootId: string; path: string; startLine?: number; endLine?: number }
  | { kind: "directory"; rootId: string; path: string }
  | { kind: "archiveFile"; fileId: string; path: string; sizeBytes: number; startLine?: number; endLine?: number };

export interface ExplorerOpenRequest {
  seq: number;
  target: ExplorerNavigationTarget;
}

export interface OpenFileOptions {
  startLine?: number;
  endLine?: number;
  viewMode?: ExplorerPreviewMode;
  clearHistory?: boolean;
}

export interface ExplorerSnapshot {
  roots: ExplorerRoot[];
  rootsLoading: boolean;
  rootsError: string | null;
  rootId: string | null;
  mode: ExplorerSearchMode;
  query: string;
  showHidden: boolean;
  expanded: ReadonlySet<string>;
  directories: ReadonlyMap<string, Resource<ExplorerListResult>>;
  revealedPath: string | null;
  search: Resource<ExplorerSearchResult>;
  preview: ExplorerPreview | null;
  history: readonly ExplorerHistoryEntry[];
}

export function isMarkdownPath(path: string): boolean {
  return /\.(?:md|markdown)$/i.test(path);
}

export function defaultPreviewMode(path: string, startLine?: number): ExplorerPreviewMode {
  return isMarkdownPath(path) && startLine === undefined ? "preview" : "source";
}

function extractArchiveSessionRelativePath(path: string): string | null {
  return path.match(ARCHIVE_CANONICAL_RUN_PATH)?.[1]
    ?? path.match(ARCHIVE_FALLBACK_RUN_PATH)?.[1]
    ?? null;
}

export function archiveDisplayPath(path: string): string {
  return extractArchiveSessionRelativePath(path) ?? path;
}

function archiveBaseContext(path: string, roots: readonly ExplorerRoot[]): { baseRootId: string; basePath: string } {
  if (!path.startsWith("/")) return { baseRootId: "session", basePath: path };
  for (const root of roots) {
    if (root.kind !== "session") continue;
    const prefix = root.path.endsWith("/") ? root.path : `${root.path}/`;
    if (path.startsWith(prefix)) {
      return { baseRootId: root.id, basePath: path.slice(prefix.length) };
    }
  }
  const sessionRel = extractArchiveSessionRelativePath(path);
  if (sessionRel) return { baseRootId: "session", basePath: sessionRel };
  const basename = path.split("/").at(-1) || path.replace(/^\/+/, "");
  return { baseRootId: "session", basePath: basename };
}

export function notifyResolvePathFailure(
  resolved: Extract<ExplorerResolvedPath, { status: "outsideRoots" | "missing" | "archivedUnavailable" | "offline" }>,
  machines: Machine[] | undefined,
  controlMachineId: string | null,
  onNotify: Notify,
  onRetry?: () => void,
) {
  switch (resolved.status) {
    case "outsideRoots":
      onNotify("Outside session directories. This path is outside the allowed roots.", "error", undefined, {
        copyPath: resolved.path,
      });
      return;
    case "missing":
      onNotify("File not found.", "error", undefined, {
        copyPath: resolved.displayPath || resolved.path,
      });
      return;
    case "archivedUnavailable":
      onNotify(resolved.reason, "error", undefined, {
        copyPath: resolved.path,
      });
      return;
    case "offline": {
      const label = resolved.machineId && machines
        ? machineLabel(machines, controlMachineId, resolved.machineId)
        : null;
      onNotify(
        label ? `Machine ${label} is offline.` : "The target Machine is offline.",
        "error",
        undefined,
        {
          copyPath: resolved.displayPath || resolved.path,
          onRetry,
        },
      );
    }
  }
}

function empty<T>(loading = false): Resource<T> {
  return { loading, data: null, error: null };
}

function initialState(): ExplorerSnapshot {
  return {
    roots: [], rootsLoading: true, rootsError: null, rootId: null, mode: "names", query: "",
    showHidden: false, expanded: new Set(), directories: new Map(), revealedPath: null, search: empty(), preview: null,
    history: [],
  };
}

function lineBeyondPreview(file: ExplorerFileContent | null, line?: number): boolean {
  if (!line || !file?.truncated || file.binary) return false;
  let start = 0;
  for (let current = 1; current < line; current++) {
    const end = file.content.indexOf("\n", start);
    if (end === -1) return true;
    start = end + 1;
  }
  return start === file.content.length;
}

function detectRasterImageMime(bytes: Uint8Array): string | null {
  if (bytes.length >= 8
    && bytes[0] === 0x89 && bytes[1] === 0x50 && bytes[2] === 0x4e && bytes[3] === 0x47
    && bytes[4] === 0x0d && bytes[5] === 0x0a && bytes[6] === 0x1a && bytes[7] === 0x0a) {
    return "image/png";
  }
  if (bytes.length >= 3 && bytes[0] === 0xff && bytes[1] === 0xd8 && bytes[2] === 0xff) {
    return "image/jpeg";
  }
  if (bytes.length >= 6
    && bytes[0] === 0x47 && bytes[1] === 0x49 && bytes[2] === 0x46 && bytes[3] === 0x38
    && (bytes[4] === 0x37 || bytes[4] === 0x39) && bytes[5] === 0x61) {
    return "image/gif";
  }
  if (bytes.length >= 12
    && bytes[0] === 0x52 && bytes[1] === 0x49 && bytes[2] === 0x46 && bytes[3] === 0x46
    && bytes[8] === 0x57 && bytes[9] === 0x45 && bytes[10] === 0x42 && bytes[11] === 0x50) {
    return "image/webp";
  }
  return null;
}

function decodeBase64(base64: string): Uint8Array | null {
  try {
    const raw = atob(base64);
    const bytes = new Uint8Array(raw.length);
    for (let i = 0; i < raw.length; i++) bytes[i] = raw.charCodeAt(i);
    return bytes;
  } catch {
    return null;
  }
}

function concatBytes(chunks: Uint8Array[], total: number): Uint8Array {
  const out = new Uint8Array(total);
  let offset = 0;
  for (const chunk of chunks) {
    out.set(chunk, offset);
    offset += chunk.length;
  }
  return out;
}

function createBlobUrl(mime: string, bytes: Uint8Array): string | null {
  if (typeof URL === "undefined" || typeof URL.createObjectURL !== "function") return null;
  const copy = new Uint8Array(bytes.byteLength);
  copy.set(bytes);
  return URL.createObjectURL(new Blob([copy], { type: mime }));
}

function decodeArchiveText(bytes: Uint8Array, truncated: boolean): string | null {
  if (bytes.includes(0)) return null;
  let slice = bytes;
  if (truncated && slice.length > 0) {
    let trim = 0;
    while (trim < 3 && trim < slice.length && (slice[slice.length - 1 - trim] & 0xc0) === 0x80) trim++;
    const leadIndex = slice.length - 1 - trim;
    if (leadIndex >= 0) {
      const lead = slice[leadIndex];
      const expected = (lead & 0xe0) === 0xc0 ? 2 : (lead & 0xf0) === 0xe0 ? 3 : (lead & 0xf8) === 0xf0 ? 4 : 1;
      if (trim + 1 < expected) slice = slice.subarray(0, leadIndex);
    }
  }
  try {
    return new TextDecoder("utf-8", { fatal: true }).decode(slice);
  } catch {
    return null;
  }
}

async function load<T>(request: () => Promise<T>, message: string): Promise<Resource<T>> {
  try {
    return { loading: false, data: await request(), error: null };
  } catch (error) {
    let detail = "";
    if (error instanceof RpcError) {
      if (error.code === -32004) detail = " The requested item no longer exists.";
      else if (error.code === -32602) detail = " The path is invalid or unavailable.";
      else if (error.code !== undefined) detail = ` (RPC ${error.code})`;
    }
    return { loading: false, data: null, error: message + detail };
  }
}

export class ExplorerStore {
  private state = initialState();
  private listeners = new Set<() => void>();
  private rootsRequest = 0;
  private previewRequest = 0;
  private resolveSeq = 0;
  private appliedRequestSeq = -1;
  private imageUrl: string | null = null;
  private pendingNavigation: {
    target: LiveNavigationTarget;
    clearHistory: boolean;
  } | null = null;
  private searchTimer?: ReturnType<typeof setTimeout>;

  constructor(private readonly client: Pick<ControlClient, "call">, private readonly sessionId: string) {}

  getSnapshot = () => this.state;

  subscribe = (listener: () => void) => {
    this.listeners.add(listener);
    if (this.listeners.size === 1) void this.loadRoots();
    return () => {
      this.listeners.delete(listener);
      if (this.listeners.size === 0) {
        clearTimeout(this.searchTimer);
        this.rootsRequest++;
        this.invalidatePreview();
        this.resolveSeq++;
        this.appliedRequestSeq = -1;
        this.pendingNavigation = null;
        this.state = initialState();
      }
    };
  };

  private revokeImageUrl() {
    if (this.imageUrl && typeof URL !== "undefined" && typeof URL.revokeObjectURL === "function") {
      URL.revokeObjectURL(this.imageUrl);
    }
    this.imageUrl = null;
  }

  private invalidatePreview(): number {
    this.revokeImageUrl();
    return ++this.previewRequest;
  }

  private replaceImageUrl(next: string | null): string | null {
    this.revokeImageUrl();
    this.imageUrl = next;
    return next;
  }

  private update(change: Partial<ExplorerSnapshot>) {
    this.state = { ...this.state, ...change };
    for (const listener of this.listeners) listener();
  }

  private get root() {
    return this.state.roots.find(root => root.id === this.state.rootId);
  }

  private hasAvailableRoot(rootId: string): boolean {
    return !this.state.rootsLoading && this.state.roots.some(root => root.id === rootId && root.available);
  }

  private currentHistoryEntry(): ExplorerHistoryEntry | null {
    const current = this.state.preview;
    if (!current) return null;
    return {
      source: current.source,
      path: current.path,
      startLine: current.startLine,
      endLine: current.endLine,
      viewMode: current.viewMode,
    };
  }

  private switchRoot(
    rootId: string,
    options: {
      history?: readonly ExplorerHistoryEntry[];
      cancelResolve?: boolean;
      clearPending?: boolean;
    } = {},
  ) {
    this.rootsRequest++;
    this.invalidatePreview();
    if (options.cancelResolve) this.resolveSeq++;
    if (options.clearPending) this.pendingNavigation = null;
    clearTimeout(this.searchTimer);
    this.update({
      ...initialState(),
      roots: this.state.roots,
      rootsLoading: false,
      rootId,
      showHidden: this.state.showHidden,
      history: options.history ?? [],
    });
  }

  private queueLiveNavigation(target: LiveNavigationTarget, clearHistory: boolean) {
    if (this.hasAvailableRoot(target.rootId)) {
      this.pendingNavigation = null;
      this.executeLiveNavigation(target, clearHistory);
      return;
    }
    this.pendingNavigation = { target, clearHistory };
    if (!this.state.rootsLoading || this.state.roots.length > 0) void this.loadRoots();
  }

  private finishPreview(
    meta: PreviewMeta,
    state: {
      data?: ExplorerFileContent | null;
      error?: string | null;
      imageUrl?: string | null;
    },
  ) {
    const data = state.data ?? null;
    this.update({
      preview: {
        loading: false,
        data,
        error: state.error ?? null,
        source: meta.source,
        path: meta.path,
        startLine: meta.startLine,
        endLine: meta.endLine,
        lineOutsidePreview: lineBeyondPreview(data, meta.startLine),
        viewMode: this.state.preview?.viewMode ?? meta.viewMode,
        imageUrl: state.imageUrl ?? null,
      },
    });
  }

  applyOpenRequest(request: ExplorerOpenRequest) {
    if (request.seq <= this.appliedRequestSeq) return;
    this.appliedRequestSeq = request.seq;
    this.resolveSeq++;
    clearTimeout(this.searchTimer);
    const { target } = request;
    if (target.kind === "archiveFile") {
      this.pendingNavigation = null;
      void this.openArchiveFile(target.fileId, target.path, target.sizeBytes, {
        startLine: target.startLine,
        endLine: target.endLine,
        clearHistory: true,
      });
      return;
    }
    this.queueLiveNavigation(target, true);
  }

  private executeLiveNavigation(target: LiveNavigationTarget, clearHistory: boolean) {
    const switching = this.state.rootId !== target.rootId;
    if (switching) {
      this.switchRoot(target.rootId, { history: clearHistory ? [] : this.state.history });
    } else if (clearHistory && this.state.history.length > 0) {
      this.update({ history: [] });
    }
    if (target.kind === "directory") {
      this.revealDirectory(target.path);
    } else {
      void this.openFile(target.path, {
        startLine: target.startLine,
        endLine: target.endLine,
        viewMode: target.viewMode,
      });
    }
  }

  private async loadRoots() {
    const request = ++this.rootsRequest;
    if (!this.state.rootsLoading || this.state.rootsError) this.update({ rootsLoading: true, rootsError: null });
    const response = await load(() => this.client.call("explorer.roots", { sessionId: this.sessionId }), "Could not load Explorer roots.");
    if (request !== this.rootsRequest) return;
    if (!response.data) {
      const hadPending = this.pendingNavigation !== null;
      this.pendingNavigation = null;
      if (hadPending) this.invalidatePreview();
      this.update({
        rootsLoading: false,
        rootsError: response.error,
        ...(hadPending ? { preview: null, history: [] } : {}),
      });
      return;
    }
    const { roots, defaultRootId } = response.data;
    const pending = this.pendingNavigation;
    const requestedRootId = pending?.target.rootId ?? this.state.rootId;
    const previous = this.root;
    const next = roots.find(root => root.id === requestedRootId)
      ?? roots.find(root => root.id === defaultRootId)
      ?? roots[0];
    const changed = previous?.id !== next?.id || previous?.path !== next?.path || previous?.machineId !== next?.machineId;
    const pendingFulfilled = Boolean(pending && next && next.id === pending.target.rootId && next.available);
    const archivePreview = !pending && this.state.preview?.source.kind === "archive" ? this.state.preview : null;
    const preservedHistory = pendingFulfilled && !pending!.clearHistory
      ? this.state.history
      : archivePreview ? this.state.history : [];
    const dropPreview = Boolean((changed && !archivePreview) || (pending && !pendingFulfilled));
    const clearOfflineImage = Boolean(!dropPreview && !archivePreview && !next?.available && this.state.preview);
    if (changed || !next?.available) clearTimeout(this.searchTimer);
    if (dropPreview || clearOfflineImage) this.invalidatePreview();
    this.update({
      ...(changed ? initialState() : {}),
      showHidden: this.state.showHidden,
      rootId: next?.id ?? null,
      ...(!next?.available && { search: empty<ExplorerSearchResult>() }),
      ...(archivePreview ? { preview: archivePreview, history: preservedHistory } : {}),
      ...(dropPreview ? { preview: null, history: preservedHistory } : {}),
      ...(clearOfflineImage && this.state.preview ? { preview: { ...this.state.preview, imageUrl: null } } : {}),
      ...(pendingFulfilled ? { history: preservedHistory } : {}),
      roots,
      rootsLoading: false,
      rootsError: null,
    });
    if (pending) {
      this.pendingNavigation = null;
      if (pendingFulfilled) {
        this.executeLiveNavigation(pending.target, pending.clearHistory);
        return;
      }
    }
    if (archivePreview) return;
    if (next?.available) this.refreshView();
  }

  selectRoot(id: string) {
    if (this.state.rootId === id || !this.state.roots.some(root => root.id === id)) return;
    this.switchRoot(id, { cancelResolve: true, clearPending: true });
    void this.loadDirectory("");
  }

  private setDirectory(path: string, resource: Resource<ExplorerListResult>) {
    this.update({ directories: new Map(this.state.directories).set(path, resource) });
  }

  private async loadDirectory(path: string, force = false) {
    const root = this.root;
    const cached = this.state.directories.get(path);
    if (!root?.available || (!force && (cached?.loading || cached?.data))) return;
    const pending = empty<ExplorerListResult>(true);
    this.setDirectory(path, pending);
    const result = await load(() => this.client.call("explorer.list", { sessionId: this.sessionId, rootId: root.id, path }), "Could not load this directory.");
    if (this.state.directories.get(path) === pending) this.setDirectory(path, result);
  }

  retryDirectory(path: string) {
    void this.loadDirectory(path, true);
  }

  toggleDirectory(path: string) {
    const expanded = new Set(this.state.expanded);
    const opening = !expanded.delete(path);
    if (opening) expanded.add(path);
    this.update({ expanded, revealedPath: null });
    if (opening) void this.loadDirectory(path);
  }

  collapseAll() {
    this.update({ expanded: new Set(), revealedPath: null });
  }

  toggleHidden() {
    this.update({ showHidden: !this.state.showHidden });
  }

  setMode(mode: ExplorerSearchMode) {
    if (this.state.mode !== mode) this.searchFor(mode, this.state.query, false);
  }

  setQuery(query: string) {
    if (this.state.query !== query) this.searchFor(this.state.mode, query, true);
  }

  private searchFor(mode: ExplorerSearchMode, query: string, debounce: boolean) {
    clearTimeout(this.searchTimer);
    const root = this.root;
    const pending = empty<ExplorerSearchResult>(Boolean(root?.available && query.trim()));
    this.update({ query, mode, search: pending, revealedPath: null });
    if (root?.available && pending.loading) {
      const fetch = async () => {
        const result = await load(() => this.client.call("explorer.search", { sessionId: this.sessionId, rootId: root.id, mode, query }), "Could not search this directory.");
        if (this.state.search === pending) this.update({ search: result });
      };
      if (debounce) this.searchTimer = setTimeout(() => void fetch(), 180);
      else void fetch();
    } else if (mode === "names" && !query.trim()) {
      void this.loadDirectory("");
    }
  }

  revealDirectory(path: string) {
    clearTimeout(this.searchTimer);
    this.invalidatePreview();
    const expanded = new Set(this.state.expanded);
    const parents = [""];
    const parts = path.split("/").filter(Boolean);
    for (const part of parts) {
      const parent = parents[parents.length - 1];
      const child = parent ? `${parent}/${part}` : part;
      parents.push(child);
      expanded.add(child);
    }
    this.update({
      mode: "names", query: "", search: empty(), preview: null, history: [], expanded, revealedPath: path || null,
      showHidden: this.state.showHidden || parts.some(name => name.startsWith(".")),
    });
    for (const parent of parents) void this.loadDirectory(parent);
  }

  async openFile(path: string, lineOrOptions?: number | OpenFileOptions) {
    const root = this.root;
    if (!root?.available) return;
    const req = this.invalidatePreview();
    const options: OpenFileOptions = typeof lineOrOptions === "number" ? { startLine: lineOrOptions } : (lineOrOptions ?? {});
    const startLine = options.startLine;
    const endLine = options.endLine;
    const viewMode = options.viewMode ?? defaultPreviewMode(path, startLine);
    const checkLine = endLine ?? startLine;
    const meta: PreviewMeta = {
      source: { kind: "file", rootId: root.id },
      path,
      startLine,
      endLine,
      viewMode,
    };
    const pending: ExplorerPreview = {
      ...empty<ExplorerFileContent>(true),
      ...meta,
      lineOutsidePreview: false,
    };
    this.update({
      preview: pending,
      revealedPath: null,
      ...(options.clearHistory ? { history: [] } : {}),
    });
    const input = { sessionId: this.sessionId, rootId: root.id, path };
    const read = (maxBytes?: number) => load(
      () => this.client.call("explorer.readFile", maxBytes === undefined ? input : { ...input, maxBytes }),
      "Could not preview this file.",
    );
    let result = await read();
    if (req !== this.previewRequest) return;
    if (lineBeyondPreview(result.data, checkLine)) result = await read(TEXT_EXPANDED_MAX_BYTES);
    if (req === this.previewRequest) {
      if (result.data?.imageMime && result.data.imageBase64) {
        const bytes = decodeBase64(result.data.imageBase64);
        if (!bytes) {
          this.finishPreview(meta, { error: "Could not preview this file." });
          return;
        }
        const imageUrl = this.replaceImageUrl(createBlobUrl(result.data.imageMime, bytes));
        this.finishPreview(meta, { data: result.data, imageUrl });
        return;
      }
      this.finishPreview(meta, { data: result.data, error: result.error });
    }
  }

  async openArchiveFile(fileId: string, path: string, sizeBytes: number, options: OpenFileOptions = {}) {
    const req = this.invalidatePreview();
    const startLine = options.startLine;
    const endLine = options.endLine;
    const viewMode = options.viewMode ?? defaultPreviewMode(path, startLine);
    const checkLine = endLine ?? startLine;
    const source: ExplorerPreviewSource = { kind: "archive", fileId, sizeBytes };
    const meta: PreviewMeta = { source, path, startLine, endLine, viewMode };
    const pending: ExplorerPreview = {
      ...empty<ExplorerFileContent>(true),
      ...meta,
      lineOutsidePreview: false,
    };
    this.update({
      preview: pending,
      revealedPath: null,
      ...(options.clearHistory ? { history: [] } : {}),
    });

    const chunks: Uint8Array[] = [];
    let total = 0;
    let nextOffset: number | null = 0;

    const readChunk = async (limit: number): Promise<Resource<FileChunk>> => load(
      () => this.client.call("archive.readFile", { sessionId: this.sessionId, fileId, offset: nextOffset!, limit }),
      "Could not preview this archived copy.",
    );

    const first = await readChunk(TEXT_INITIAL_MAX_BYTES);
    if (req !== this.previewRequest) return;
    if (!first.data) {
      this.finishPreview(meta, { error: first.error });
      return;
    }

    const firstBytes = decodeBase64(first.data.base64);
    if (!firstBytes) {
      this.finishPreview(meta, { error: "Could not preview this archived copy." });
      return;
    }
    chunks.push(firstBytes);
    total += firstBytes.length;
    nextOffset = first.data.nextOffset ?? null;

    const imageMime = detectRasterImageMime(firstBytes);
    if (imageMime) {
      const oversizedImageData = (): ExplorerFileContent => ({
        rootId: "archive",
        path,
        content: "",
        binary: true,
        sizeBytes: Math.max(sizeBytes, total),
        truncated: true,
        imageMime,
        imageBase64: null,
      });
      if (sizeBytes > IMAGE_PREVIEW_MAX_BYTES || total > IMAGE_PREVIEW_MAX_BYTES) {
        this.finishPreview(meta, { data: oversizedImageData() });
        return;
      }
      while (nextOffset !== null) {
        const remaining = IMAGE_PREVIEW_MAX_BYTES + 1 - total;
        const next = await readChunk(Math.min(ARCHIVE_IMAGE_CHUNK_BYTES, remaining));
        if (req !== this.previewRequest) return;
        if (!next.data) {
          this.finishPreview(meta, { error: next.error });
          return;
        }
        const bytes = decodeBase64(next.data.base64);
        if (!bytes) {
          this.finishPreview(meta, { error: "Could not preview this archived copy." });
          return;
        }
        chunks.push(bytes);
        total += bytes.length;
        nextOffset = next.data.nextOffset ?? null;
        if (total > IMAGE_PREVIEW_MAX_BYTES) {
          this.finishPreview(meta, { data: oversizedImageData() });
          return;
        }
      }
      const allBytes = concatBytes(chunks, total);
      const imageUrl = this.replaceImageUrl(createBlobUrl(imageMime, allBytes));
      this.finishPreview(meta, {
        data: {
          rootId: "archive",
          path,
          content: "",
          binary: true,
          sizeBytes: Math.max(sizeBytes, total),
          truncated: false,
          imageMime,
          imageBase64: null,
        },
        imageUrl,
      });
      return;
    }

    const readTextUpTo = async (limitBytes: number): Promise<string | null> => {
      while (nextOffset !== null && total < limitBytes) {
        const next = await readChunk(Math.min(TEXT_INITIAL_MAX_BYTES, limitBytes - total));
        if (req !== this.previewRequest) return null;
        if (!next.data) {
          this.finishPreview(meta, { error: next.error });
          return null;
        }
        const bytes = decodeBase64(next.data.base64);
        if (!bytes) {
          this.finishPreview(meta, { error: "Could not preview this archived copy." });
          return null;
        }
        chunks.push(bytes);
        total += bytes.length;
        nextOffset = next.data.nextOffset ?? null;
      }
      return "ok";
    };

    const buildTextContent = (): ExplorerFileContent => {
      const combined = concatBytes(chunks, total);
      const truncated = nextOffset !== null;
      const decoded = decodeArchiveText(combined, truncated);
      if (decoded === null) {
        return {
          rootId: "archive",
          path,
          content: "",
          binary: true,
          sizeBytes: Math.max(sizeBytes, total),
          truncated: false,
        };
      }
      return {
        rootId: "archive",
        path,
        content: decoded,
        binary: false,
        sizeBytes: Math.max(sizeBytes, total),
        truncated,
      };
    };

    if ((await readTextUpTo(TEXT_INITIAL_MAX_BYTES)) === null) return;
    if (req !== this.previewRequest) return;
    let content = buildTextContent();
    if (lineBeyondPreview(content, checkLine)) {
      if ((await readTextUpTo(TEXT_EXPANDED_MAX_BYTES)) === null) return;
      if (req !== this.previewRequest) return;
      content = buildTextContent();
    }
    this.finishPreview(meta, { data: content });
  }

  setPreviewMode(viewMode: ExplorerPreviewMode) {
    if (!this.state.preview || this.state.preview.viewMode === viewMode) return;
    this.update({ preview: { ...this.state.preview, viewMode } });
  }

  async openNestedLink(
    link: ParsedFileLink,
    options: { machines?: Machine[]; controlMachineId?: string | null; onNotify: Notify },
  ) {
    const current = this.state.preview;
    if (!current) return;
    const base = current.source.kind === "archive"
      ? archiveBaseContext(current.path, this.state.roots)
      : { baseRootId: current.source.rootId, basePath: current.path };
    await this.resolveNestedLink(link, base, options);
  }

  private async resolveNestedLink(
    link: ParsedFileLink,
    base: { baseRootId: string; basePath: string },
    options: { machines?: Machine[]; controlMachineId?: string | null; onNotify: Notify },
  ) {
    if (this.listeners.size === 0) return;
    const seq = ++this.resolveSeq;
    try {
      const resolved = await this.client.call("explorer.resolvePath", {
        sessionId: this.sessionId,
        target: link.target,
        baseRootId: base.baseRootId,
        basePath: base.basePath,
      });
      if (seq !== this.resolveSeq || this.listeners.size === 0) return;
      if (resolved.status === "file") {
        const entry = this.currentHistoryEntry();
        const nextHistory = entry ? [...this.state.history, entry] : [];
        this.update({ history: nextHistory });
        const nav: LiveNavigationTarget = {
          kind: "file",
          rootId: resolved.rootId,
          path: resolved.path,
          startLine: link.startLine,
          endLine: link.endLine,
        };
        this.queueLiveNavigation(nav, false);
        return;
      }
      if (resolved.status === "archiveFile") {
        const entry = this.currentHistoryEntry();
        const nextHistory = entry ? [...this.state.history, entry] : [];
        this.update({ history: nextHistory });
        void this.openArchiveFile(resolved.fileId, resolved.path, resolved.sizeBytes, {
          startLine: link.startLine,
          endLine: link.endLine,
          clearHistory: false,
        });
        return;
      }
      if (resolved.status === "directory") {
        const nav: LiveNavigationTarget = {
          kind: "directory",
          rootId: resolved.rootId,
          path: resolved.path,
        };
        this.queueLiveNavigation(nav, true);
        return;
      }
      notifyResolvePathFailure(
        resolved,
        options.machines,
        options.controlMachineId ?? null,
        options.onNotify,
        () => {
          if (this.listeners.size === 0) return;
          void this.resolveNestedLink(link, base, options);
        },
      );
    } catch (error) {
      if (seq !== this.resolveSeq || this.listeners.size === 0) return;
      options.onNotify(error instanceof Error ? error.message : "Could not open path.", "error", undefined, {
        copyPath: link.target,
      });
    }
  }

  back() {
    this.resolveSeq++;
    this.pendingNavigation = null;
    const { history } = this.state;
    if (history.length > 0) {
      const previous = history[history.length - 1];
      const remaining = history.slice(0, -1);
      if (previous.source.kind === "archive") {
        this.update({ history: remaining });
        void this.openArchiveFile(previous.source.fileId, previous.path, previous.source.sizeBytes, {
          startLine: previous.startLine,
          endLine: previous.endLine,
          viewMode: previous.viewMode,
          clearHistory: false,
        });
        return;
      }
      const targetRootId = previous.source.rootId;
      const nav: LiveNavigationTarget = {
        kind: "file",
        rootId: targetRootId,
        path: previous.path,
        startLine: previous.startLine,
        endLine: previous.endLine,
        viewMode: previous.viewMode,
      };
      if (!this.hasAvailableRoot(targetRootId)) {
        this.invalidatePreview();
        this.update({ preview: null, history: remaining });
        this.pendingNavigation = { target: nav, clearHistory: false };
        void this.loadRoots();
        return;
      }
      if (this.state.rootId !== targetRootId) {
        this.switchRoot(targetRootId, { history: remaining });
      } else {
        this.update({ history: remaining });
      }
      void this.openFile(previous.path, {
        startLine: previous.startLine,
        endLine: previous.endLine,
        viewMode: previous.viewMode,
      });
      return;
    }
    this.invalidatePreview();
    this.update({ preview: null });
    if (this.root?.available && !this.state.query.trim() && this.state.mode === "names" && !this.state.directories.has("")) {
      void this.loadDirectory("");
    }
  }

  refresh() {
    if (this.state.preview?.source.kind === "archive") {
      const { source, path, startLine, endLine, viewMode } = this.state.preview;
      void this.openArchiveFile(source.fileId, path, source.sizeBytes, {
        startLine,
        endLine,
        viewMode,
        clearHistory: false,
      });
      return;
    }
    void this.loadRoots();
  }

  private refreshView() {
    const { preview, mode, query, expanded } = this.state;
    if (preview && preview.source.kind === "file") {
      void this.openFile(preview.path, {
        startLine: preview.startLine,
        endLine: preview.endLine,
        viewMode: preview.viewMode,
      });
    } else if (query.trim()) {
      this.searchFor(mode, query, false);
    } else if (mode === "names") {
      this.update({ directories: new Map() });
      for (const path of ["", ...expanded]) void this.loadDirectory(path);
    }
  }
}
