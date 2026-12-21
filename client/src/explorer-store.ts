import type { ControlClient } from "./control-client";
import type {
  ExplorerFileContent, ExplorerListResult, ExplorerRoot, ExplorerSearchMode, ExplorerSearchResult,
} from "./generated/contract";
import { RpcError } from "./rpc";

export interface Resource<T> {
  loading: boolean;
  error: string | null;
  data: T | null;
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
  preview: (Resource<ExplorerFileContent> & { path: string; line?: number; lineOutsidePreview: boolean }) | null;
}

function empty<T>(loading = false): Resource<T> {
  return { loading, data: null, error: null };
}

function initialState(): ExplorerSnapshot {
  return {
    roots: [], rootsLoading: true, rootsError: null, rootId: null, mode: "names", query: "",
    showHidden: false, expanded: new Set(), directories: new Map(), revealedPath: null, search: empty(), preview: null,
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
        this.state = initialState();
      }
    };
  };

  private update(change: Partial<ExplorerSnapshot>) {
    this.state = { ...this.state, ...change };
    for (const listener of this.listeners) listener();
  }

  private get root() {
    return this.state.roots.find(root => root.id === this.state.rootId);
  }

  private async loadRoots() {
    const request = ++this.rootsRequest;
    if (!this.state.rootsLoading || this.state.rootsError) this.update({ rootsLoading: true, rootsError: null });
    const response = await load(() => this.client.call("explorer.roots", { sessionId: this.sessionId }), "Could not load Explorer roots.");
    if (request !== this.rootsRequest) return;
    if (!response.data) {
      this.update({ rootsLoading: false, rootsError: response.error });
      return;
    }
    const { roots, defaultRootId } = response.data;
    const previous = this.root;
    const next = roots.find(root => root.id === this.state.rootId) ?? roots.find(root => root.id === defaultRootId) ?? roots[0];
    const changed = previous?.id !== next?.id || previous?.path !== next?.path || previous?.machineId !== next?.machineId;
    if (changed || !next?.available) clearTimeout(this.searchTimer);
    this.update({
      ...(changed ? initialState() : {}), showHidden: this.state.showHidden, rootId: next?.id ?? null,
      ...(!next?.available && { search: empty<ExplorerSearchResult>() }),
      roots, rootsLoading: false, rootsError: null,
    });
    if (next?.available) this.refreshView();
  }

  selectRoot(id: string) {
    if (this.state.rootId === id || !this.state.roots.some(root => root.id === id)) return;
    this.rootsRequest++;
    clearTimeout(this.searchTimer);
    this.update({ ...initialState(), roots: this.state.roots, rootsLoading: false, rootId: id, showHidden: this.state.showHidden });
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
      mode: "names", query: "", search: empty(), preview: null, expanded, revealedPath: path,
      showHidden: this.state.showHidden || parts.some(name => name.startsWith(".")),
    });
    for (const parent of parents) void this.loadDirectory(parent);
  }

  async openFile(path: string, line?: number) {
    const root = this.root;
    if (!root?.available) return;
    const pending = { ...empty<ExplorerFileContent>(true), path, line, lineOutsidePreview: false };
    this.update({ preview: pending, revealedPath: null });
    const input = { sessionId: this.sessionId, rootId: root.id, path };
    const read = (maxBytes?: number) => load(
      () => this.client.call("explorer.readFile", maxBytes === undefined ? input : { ...input, maxBytes }),
      "Could not preview this file.",
    );
    let result = await read();
    if (this.state.preview !== pending) return;
    if (lineBeyondPreview(result.data, line)) result = await read(512 * 1024);
    if (this.state.preview === pending) {
      this.update({ preview: { ...result, path, line, lineOutsidePreview: lineBeyondPreview(result.data, line) } });
    }
  }

  back() {
    this.update({ preview: null });
  }

  refresh() {
    void this.loadRoots();
  }

  private refreshView() {
    const { preview, mode, query, expanded } = this.state;
    if (preview) {
      void this.openFile(preview.path, preview.line);
    } else if (query.trim()) {
      this.searchFor(mode, query, false);
    } else if (mode === "names") {
      this.update({ directories: new Map() });
      for (const path of ["", ...expanded]) void this.loadDirectory(path);
    }
  }
}
