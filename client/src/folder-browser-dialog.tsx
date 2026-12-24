import { Fragment, useState } from "react";
import { createStore } from "zustand/vanilla";
import { useEscapeHandler } from "./escape-stack";
import type { ControlClient } from "./control-client";
import type { DirectoryEntry, DirectoryListResult } from "./generated/contract";
import { Icon } from "./icons";
import type { DesktopFiles } from "./import-wizard";
import { ModalDialog } from "./modal-dialog";

type FolderChoice = { path: string; kind?: DirectoryEntry["kind"]; branch?: string | null };

type InlineMode =
  | { kind: "browse" }
  | { kind: "path"; value: string }
  | { kind: "new" | "creating"; value: string };

type FolderPage = {
  path: string;
  baseListing?: DirectoryListResult;
  loading: boolean;
  loadError?: string;
  filter: string;
  search?: { kind: "pending" } | { kind: "failed"; error: string } | { kind: "done"; listing: DirectoryListResult };
};

const invalidName = "Enter a single folder name without path separators or control characters.";
function errorText(error: unknown, fallback: string) {
  return (error instanceof Error ? error.message : String(error)).trim() || fallback;
}

export function createFolderBrowser(client: ControlClient, machineId: string, initialPath: string, isOwnDesktop: boolean) {
  const pages = createStore<FolderPage | null>(() => null);
  let revision = 0;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let action: AbortController | undefined;

  function invalidate() {
    clearTimeout(timer);
    timer = undefined;
    return ++revision;
  }

  function beginAction() {
    action?.abort();
    action = new AbortController();
    return action.signal;
  }

  function close() {
    invalidate();
    action?.abort();
    pages.setState(null, true);
  }

  function setFilter(filter: string, immediate = false) {
    const page = pages.getState();
    if (!page) return;
    if (page.loading || page.loadError) {
      pages.setState({ filter });
      return;
    }
    if (immediate && page.search?.kind === "pending" && timer === undefined) return;
    const id = invalidate();
    const query = filter.trim();
    if (!query || !page.baseListing?.truncated) {
      pages.setState({ filter, search: undefined });
      return;
    }
    const path = page.baseListing.path;
    pages.setState({ filter, search: { kind: "pending" } });
    const search = async () => {
      timer = undefined;
      try {
        const listing = await client.call("project.listDirectories", { machineId, path, query });
        if (id === revision) pages.setState({ search: { kind: "done", listing } });
      } catch (error) {
        if (id !== revision) return;
        pages.setState({ search: { kind: "failed", error: errorText(error, "Could not search folders. Try again.") } });
      }
    };
    if (immediate) void search();
    else timer = setTimeout(search, 180);
  }

  async function load(path: string) {
    action?.abort();
    const id = invalidate();
    const baseListing = pages.getState()?.baseListing;
    pages.setState({ path, baseListing, loading: true, filter: "" }, true);
    try {
      const result = await client.call("project.listDirectories", { machineId, ...(path && { path }) });
      if (id !== revision) return;
      const filter = pages.getState()?.filter ?? "";
      pages.setState({ path: result.path, baseListing: result, loading: false, filter }, true);
      if (filter) setFilter(filter);
    } catch (error) {
      if (id !== revision) return;
      const loadError = errorText(error, "Could not open this folder. Check the path and your access, then retry.");
      pages.setState({ loadError, loading: false });
    }
  }

  return {
    pages, isOwnDesktop, close, load, setFilter, beginAction,
    cancelAction: () => action?.abort(),
    open: () => { void load(initialPath); },
    bindTrigger: (button: HTMLButtonElement | null) => button ? close : undefined,
    create: (parentPath: string, name: string) => client.call("project.createDirectory", { machineId, parentPath, name }),
  };
}

function showCurrentFolder(trail: HTMLElement | null) {
  if (!trail) return;
  const align = () => { trail.scrollLeft = trail.scrollWidth; };
  align();
  const observer = new window.ResizeObserver(align);
  observer.observe(trail);
  return () => observer.disconnect();
}

function revealSelection(element: HTMLButtonElement | null) {
  element?.scrollIntoView?.({ block: "nearest" });
}

export function FolderBrowserDialog({
  browser, page, machineName, machineType, pickFolder, onSelect,
}: {
  browser: ReturnType<typeof createFolderBrowser>;
  page: FolderPage;
  machineName: string;
  machineType: string;
  pickFolder?: DesktopFiles["pickFolder"];
  onSelect(folder: FolderChoice): void;
}) {
  const { baseListing, path, loading, loadError, filter, search } = page;
  const [selection, setSelection] = useState<DirectoryEntry>();
  const [mode, setMode] = useState<InlineMode>({ kind: "browse" });
  const [actionError, setActionError] = useState("");
  const editing = mode.kind !== "browse";
  const creating = mode.kind === "creating";

  function cancelEdit() {
    browser.cancelAction();
    setMode({ kind: "browse" });
    setActionError("");
  }

  useEscapeHandler(editing, cancelEdit);

  function load(target: string, created?: DirectoryEntry) {
    cancelEdit();
    setSelection(created);
    void browser.load(target);
  }

  function editPath() {
    setMode({ kind: "path", value: path });
  }

  async function create() {
    if (mode.kind !== "new" || !mode.value.trim()) return;
    const name = mode.value;
    if (name === "." || name === ".." || /[\p{Cc}/\\]/u.test(name)) {
      setActionError(invalidName);
      return;
    }
    const signal = browser.beginAction();
    setMode({ kind: "creating", value: name });
    setActionError("");
    try {
      const created = await browser.create(path, name);
      if (!signal.aborted) load(path, created);
    } catch (error) {
      if (signal.aborted) return;
      setMode({ kind: "new", value: name });
      setActionError(errorText(error, "Could not create this folder. Check the name and write access, then retry."));
    }
  }

  async function chooseNative() {
    const signal = browser.beginAction();
    try {
      const picked = await pickFolder?.();
      if (picked && !signal.aborted) onSelect({ path: picked.path, kind: picked.isGit ? "git" : "plain" });
    } catch (error) {
      if (!signal.aborted) setActionError(errorText(error, "Could not open the system folder picker. Try again."));
    }
  }

  const title = "Choose folder on " + machineName;
  const parts = path.split("/").filter(Boolean);
  const ready = !!baseListing && !loading && !loadError;
  const searching = search?.kind === "pending";
  const error = search?.kind === "failed" ? search.error : loadError;
  const listing = search?.kind === "done" ? search.listing : baseListing;
  const query = filter.trim().toLowerCase();
  const entries = query && !baseListing?.truncated
    ? baseListing?.entries.filter(entry => entry.name.toLowerCase().includes(query)) ?? []
    : listing?.entries ?? [];
  const selectedName = selection?.name ?? parts.at(-1) ?? "/";
  const parent = ready ? baseListing.parent : undefined;

  return <ModalDialog className="folder-browser-dialog" aria-label={title} onDismiss={browser.close} dismissOnBackdrop
    initialFocus='[aria-label="Filter folders"]'>
    <div className="modal-head">
      <span className="dot dot-green" role="img" aria-label="online" />
      <strong title={title}>{title}</strong>
      <span className="badge">{machineType}</span>
      {pickFolder && <button type="button" className="btn btn-sm" disabled={creating} onClick={() => void chooseNative()}>
        <Icon name="laptop" size={14} />System Finder...
      </button>}
      <button type="button" className="btn btn-ghost btn-sm" aria-label="Close" onClick={browser.close}><Icon name="close" /></button>
    </div>
    <div className="modal-body">
      <div className="folder-path-bar">
        <button type="button" className="btn btn-ghost btn-sm" aria-label="Parent folder" title="Parent folder"
          disabled={!parent} onClick={() => parent && load(parent)}><Icon name="arrow-up" /></button>
        {mode.kind === "path" ? <>
          <input autoFocus className="input mono" aria-label="Folder path" value={mode.value} placeholder="/path/to/folder"
            onChange={event => setMode({ kind: "path", value: event.currentTarget.value })}
            onKeyDown={event => {
              if (event.key === "Enter" && !event.nativeEvent.isComposing) {
                event.preventDefault();
                load(mode.value.trim());
              }
            }} />
          <button type="button" className="btn btn-sm" onClick={() => load(mode.value.trim())}>Go</button>
          <button type="button" className="btn btn-sm btn-ghost" onClick={cancelEdit}>Cancel</button>
        </> : <>
          <nav aria-label="Folder path" className="folder-crumbs mono" key={path} ref={showCurrentFolder}>
            <button type="button" onClick={() => load("/")}>/</button>
            {parts.map((part, index) => {
              const target = "/" + parts.slice(0, index + 1).join("/");
              return <Fragment key={target}>
                <Icon name="chevron-right" size={14} />
                <button type="button" title={target} onClick={() => load(target)}>{part}</button>
              </Fragment>;
            })}
          </nav>
          <button type="button" className="btn btn-ghost btn-sm" aria-label="Edit path" title="Edit path"
            disabled={editing} onClick={editPath}><Icon name="edit" size={14} /></button>
        </>}
      </div>
      <div className="folder-tools">
        <div className="folder-shortcuts">
          {baseListing?.shortcuts.map(shortcut => <button key={shortcut.path} type="button" className="btn btn-xs"
            title={shortcut.path} onClick={() => load(shortcut.path)}>{shortcut.label}</button>)}
          {!baseListing && loadError && <button type="button" className="btn btn-xs" onClick={() => load("")}>Home</button>}
        </div>
        <input aria-label="Filter folders" className="input" value={filter} placeholder="Filter folders..."
          disabled={mode.kind === "new" || creating}
          onChange={event => { browser.setFilter(event.currentTarget.value); setSelection(undefined); }}
          onKeyDown={event => {
            if (event.key === "Enter" && !event.nativeEvent.isComposing && event.nativeEvent.keyCode !== 229) {
              event.preventDefault();
              if (search && search.kind !== "done") browser.setFilter(filter, true);
            }
          }} />
      </div>
      {(mode.kind === "new" || creating) && <div className="folder-new-row">
        <Icon name="folder-plus" />
        <input autoFocus className="input" value={mode.value} disabled={creating} aria-label="New folder name" placeholder="New folder name"
          onChange={event => { setMode({ kind: "new", value: event.currentTarget.value }); setActionError(""); }}
          onKeyDown={event => {
            if (event.key === "Enter" && !event.nativeEvent.isComposing) {
              event.preventDefault();
              void create();
            }
          }} />
        <button type="button" className="btn btn-sm btn-primary" disabled={creating || !mode.value.trim()} onClick={() => void create()}>Create</button>
        <button type="button" className="btn btn-sm btn-ghost" onClick={cancelEdit}>Cancel</button>
      </div>}
      {actionError && <div className="field-error" role="alert">{actionError}</div>}
      <div className="folder-list" role="listbox" aria-label="Folders" aria-busy={loading || searching} key={path}>
        {loading ? <div role="status">Loading folders...</div>
          : searching ? <div role="status">Searching folders...</div>
          : error ? <div role="alert">
              <span>{error}</span>
              <button type="button" className="btn btn-sm"
                onClick={() => loadError ? load(path, selection) : browser.setFilter(filter, true)}>Retry</button>
            </div>
          : !entries.length ? <div role="status">{query ? "No matching folders." : "This folder is empty."}</div>
          : entries.map(entry => <button type="button" key={entry.path} role="option" aria-selected={selection?.path === entry.path}
              ref={entry.path === selection?.path ? revealSelection : undefined}
              title={entry.path} onClick={() => setSelection(entry)}
              onDoubleClick={() => load(entry.path)}
              onKeyDown={event => {
                if (event.key === "Enter") {
                  event.preventDefault();
                  load(entry.path);
                }
              }}>
              <Icon name={entry.kind === "git" ? "git-branch" : "folder"} />
              <span className="folder-entry-name">{entry.name}</span>
              {entry.kind === "git"
                ? <span className="badge folder-git mono" title={entry.branch ?? undefined}>Git{entry.branch && " · " + entry.branch}</span>
                : <span className="badge">Folder</span>}
              <Icon name="chevron-right" size={14} />
            </button>)}
      </div>
      {ready && !searching && !error && !editing && listing?.truncated && <span className="dim-copy folder-limit" role="status">
        Showing the first {listing.entries.length} {search
          ? "matching folders. Narrow your search or "
          : "folders. Filter to search all folders or "}
        <button type="button" onClick={editPath}>enter a path</button>.
      </span>}
    </div>
    <div className="modal-foot">
      <button type="button" className="btn btn-ghost" disabled={!ready || editing}
        onClick={() => {
          if (search && search.kind !== "done") browser.setFilter("");
          setMode({ kind: "new", value: "" });
        }}><Icon name="folder-plus" />New folder</button>
      <button type="button" className="btn" onClick={browser.close}>Cancel</button>
      <button type="button" className="btn btn-primary" disabled={!ready || editing}
        title={selection?.path ?? path} onClick={() => onSelect(selection ?? { path })}>
        <span>{ready ? 'Select "' + selectedName + '"' : "Select folder"}</span>
      </button>
    </div>
  </ModalDialog>;
}
