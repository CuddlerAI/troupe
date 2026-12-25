import { useCallback, useId, useMemo, useRef, useState, useSyncExternalStore, type KeyboardEvent, type RefObject } from "react";
import { createPortal } from "react-dom";
import { AnchoredPopover } from "./anchored-popover";
import type { ControlClient } from "./control-client";
import { gitBranchError, useFormValidation } from "./form-validation";
import type { BranchListResult, BranchLocation, ProjectBranch } from "./generated/contract";
import { Icon } from "./icons";
import { IntegrationBranchStore } from "./integration-branch-store";
import { formatRelativeTime } from "./relative-time";

type Props = {
  client: ControlClient;
  projectId: string;
  value: string;
  open: boolean;
  disabled: boolean;
  onOpen(): void;
  onClose(): void;
  onSelect(name: string): Promise<boolean>;
  clearError?(): void;
  settings?: {
    machineId: string;
    repository: string;
    field: ReturnType<ReturnType<typeof useFormValidation>["field"]>;
  };
};

function Badge({ location }: { location: BranchLocation }) {
  return <span className={location === "origin" ? "badge badge-cyan" : "badge"}>
    {location === "both" ? "local + origin" : location}
  </span>;
}

function useBranchNavigation(count: number, select: (index: number) => void) {
  const id = useId();
  const [index, setIndex] = useState(0);
  const active = index < count ? index : 0;
  return {
    id, active, setIndex,
    input: {
      role: "combobox", "aria-autocomplete": "list" as const, "aria-expanded": true, "aria-controls": id,
      "aria-activedescendant": count ? id + active : undefined,
      onKeyDown(event: KeyboardEvent<HTMLInputElement>) {
        if (event.nativeEvent.isComposing) return;
        if (event.key === "Enter") {
          event.preventDefault();
          select(active);
        } else if (event.key === "ArrowUp" || event.key === "ArrowDown") {
          event.preventDefault();
          if (!count) return;
          const next = (active + (event.key === "ArrowDown" ? 1 : -1) + count) % count;
          setIndex(next);
          document.getElementById(id + next)?.scrollIntoView({ block: "nearest" });
        }
      },
    },
  };
}

function ManualBranch({ value, disabled, onClose, clearError, select, reason, retry, loading, settings }: Props & {
  select(name: string): void;
  reason: string;
  retry(): void;
  loading: boolean;
}) {
  const [name, setName] = useState(value);
  const id = useId();
  const validation = useFormValidation({ branch: gitBranchError(name, { required: !settings }) });
  return <form className="home-branch-editor branch-body" noValidate onSubmit={event => {
    event.preventDefault();
    event.stopPropagation();
    if (disabled) return;
    clearError?.();
    if (validation.validate(event.currentTarget)) select(name);
  }}>
    <div className="branch-notice" role="alert"><Icon name="warning" size={14} />
      <span>{reason} — branch list unavailable and existence cannot be verified.</span>
      <button type="button" className="btn btn-xs" onClick={retry} disabled={loading}>{loading ? "Retrying..." : "Retry"}</button>
    </div>
    <label htmlFor={id} className="branch-hint">Enter the branch name manually</label>
    <div className="field">
      <div className="home-branch-controls">
        <input id={id} aria-label="Integration branch" className="input mono" autoFocus required={!settings} value={name} disabled={disabled}
          {...validation.field("branch")} onChange={event => setName(event.currentTarget.value)} />
        <button type="submit" className="btn btn-sm btn-primary" disabled={disabled}>{settings ? "Use branch" : "Save branch"}</button>
        <button type="button" className="btn btn-sm" disabled={disabled} onClick={onClose}>Cancel</button>
      </div>
      {validation.error("branch")
        ? <span className="field-error" id={validation.errorId("branch")}>{validation.error("branch")}</span>
        : <span className="home-popover-hint">{settings ? "Save changes to apply this branch." : "Applies to new Worktrees and auto-saves separately from layout."}</span>}
    </div>
  </form>;
}

function matches(branch: ProjectBranch, term: string) {
  return branch.name.toLowerCase().includes(term) || branch.headSha.includes(term) ||
    (branch.location !== "local" && ("origin/" + branch.name).toLowerCase().includes(term));
}

function candidateError(name: string, list: BranchListResult) {
  return gitBranchError(name) || (list.branches.some(branch =>
    branch.name === name || (branch.location !== "local" && "origin/" + branch.name === name))
    ? "This branch already exists. Select it from the list." : undefined);
}

function BranchChoices({ list, value, disabled, loading, fetching, missing, refresh, select, create, query, setQuery, settings }: {
  list: BranchListResult;
  value: string;
  disabled: boolean;
  loading: boolean;
  fetching: boolean;
  missing: boolean;
  refresh(): void;
  select(name: string): void;
  create(name: string): void;
  query: string;
  setQuery(value: string): void;
  settings: boolean;
}) {
  const search = useRef<HTMLInputElement>(null);
  const current = list.branches.find(branch => branch.name === value);
  const sorted = current ? [current, ...list.branches.filter(item => item !== current)] : list.branches;
  const found = sorted.filter(branch => matches(branch, query.toLowerCase()));
  const error = !found.length && query && gitBranchError(query);
  const canCreate = !!query && !candidateError(query, list);
  const nav = useBranchNavigation(found.length, index => {
    if (disabled || loading) return;
    if (found[index]) select(found[index].name);
    else if (canCreate) create(query);
  });
  const active = found[nav.active];
  function filter(text: string) {
    setQuery(text);
    nav.setIndex(0);
  }
  return <>
    {missing && <div className="branch-notice branch-missing" role="alert">
      <Icon name="warning" size={14} />
      <span><strong title={value}>Missing: {value}</strong>Choose below or create this branch.</span>
      <button type="button" className="btn btn-xs" aria-label={"Create " + value + (settings ? " and select" : " and switch")}
        disabled={disabled || loading || !!gitBranchError(value)} onClick={() => create(value)}>{settings ? "Create & select" : "Create & switch"}</button>
    </div>}
    <div className="branch-controls">
      <div className="branch-line">
        <div className="branch-search">
          <Icon name="search" size={14} />
          <input {...nav.input} className="input" ref={search} autoFocus aria-label="Search branches"
            placeholder="Filter or create a branch..." value={query} autoComplete="off" spellCheck={false}
            aria-invalid={!!error} aria-describedby={error ? nav.id + "-error" : undefined}
            onChange={event => filter(event.currentTarget.value)} />
          {query && <button type="button" className="btn btn-ghost btn-xs" aria-label="Clear search"
            onClick={() => { filter(""); search.current?.focus(); }}><Icon name="close" size={14} /></button>}
        </div>
        <button type="button" className="btn btn-sm" disabled={!list.hasOrigin || loading || disabled}
          title={list.hasOrigin ? "Fetch branches from origin" : "No origin configured"} onClick={refresh}>
          <Icon name="refresh" size={14} className={loading ? "home-save-spinner" : undefined} />Fetch
        </button>
      </div>
      <div className="branch-line branch-hint">
        <span>{found.length} {found.length === 1 ? "branch" : "branches"}</span>
        <span>{!list.hasOrigin ? "Local only · no origin" : fetching ? "Fetching origin..."
          : list.syncedAt == null ? "Not fetched yet" : "Last sync · " + formatRelativeTime(list.syncedAt)}</span>
      </div>
    </div>
    <div className="branch-options" id={nav.id} role="listbox" aria-label="Integration branches">
      {found.map((branch, index) => <button key={branch.name} type="button" role="option" tabIndex={-1}
        id={nav.id + index} aria-selected={value === branch.name} disabled={disabled || loading}
        className={"branch-choice" + (index === nav.active ? " active" : "")}
        title={branch.name + " · " + branch.headSha} onMouseEnter={() => nav.setIndex(index)}
        onClick={() => select(branch.name)}>
        <Icon name={value === branch.name ? "check" : "git-branch"} size={14} />
        <span className="branch-info">
          <code className="branch-name">{branch.name}</code>
          <span className="branch-meta"><code>{branch.headSha}</code>{formatRelativeTime(branch.committedAt)}
            {branch.location === "origin" && <span>Remote only</span>}
          </span>
        </span>
        <Badge location={branch.location} />
      </button>)}
      {!found.length && <div className="combo-empty">No matching branches</div>}
    </div>
    {active && <div className="branch-detail">
      <Icon name={active.location === "origin" ? "globe" : "git-branch"} size={14} />
      {active.location === "origin"
        ? <span>New Worktrees start from <code>origin/{active.name}</code> automatically. No local branch needed.</span>
        : <span>New Worktrees start from <code>{active.name}</code> on the primary machine.</span>}
    </div>}
    {(error || canCreate) && <div className="branch-new">
      {error ? <span id={nav.id + "-error"} className="field-error">{error}</span>
        : <button type="button" className="btn btn-ghost btn-sm" disabled={disabled || loading} onClick={() => create(query)}>
          <Icon name="plus" size={14} /><span title={query}>Create branch "{query}"…</span>
        </button>}
    </div>}
  </>;
}

function localBase(name: string) {
  return /^(origin\/|refs\/heads\/)/.test(name) ? "refs/heads/" + name : name;
}

function BasePicker({ list, value, disabled, choose }: {
  list: BranchListResult;
  value: string;
  disabled: boolean;
  choose(ref: string): void;
}) {
  const anchor = useRef<HTMLButtonElement>(null);
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState("");
  const bases = [
    ...list.branches.filter(b => b.location !== "origin").map(b => ({ ref: localBase(b.name), location: "local" as const })),
    ...list.branches.filter(b => b.location !== "local").map(b => ({ ref: "origin/" + b.name, location: "origin" as const })),
  ].filter(b => b.ref.toLowerCase().includes(query.toLowerCase()));
  function close() {
    setOpen(false);
    anchor.current?.focus({ preventScroll: true });
  }
  function pick(index: number) {
    if (!bases[index]) return;
    choose(bases[index].ref);
    close();
  }
  const nav = useBranchNavigation(bases.length, pick);
  return <div className="field">
    <label htmlFor={nav.id + "-trigger"}>Base branch</label>
    <button ref={anchor} type="button" id={nav.id + "-trigger"} className="combo-trigger" title={value}
      aria-label="Base branch" aria-expanded={open} aria-haspopup="dialog" disabled={disabled || !value}
      onClick={() => { setOpen(!open); setQuery(""); nav.setIndex(0); }}>
      <Icon name="git-branch" size={14} /><span className="branch-name mono">{value || "No base branch available"}</span>
      <Icon name="chevron-down" size={14} />
    </button>
    {open && <AnchoredPopover anchorRef={anchor} align="left" preferredWidth={370} preferredHeight={248}
      className="combo-popover branch-bases" label="Choose base branch" onDismiss={close}>
      <input autoFocus {...nav.input} className="combo-search" aria-label="Search base branches"
        placeholder="Search base branches..." value={query} autoComplete="off" spellCheck={false}
        onChange={event => { setQuery(event.currentTarget.value); nav.setIndex(0); }} />
      <div id={nav.id} className="combo-list" role="listbox" aria-label="Base branch">
        {bases.map(({ ref, location }, index) => <button key={ref} id={nav.id + index} type="button" role="option"
          tabIndex={-1} aria-selected={value === ref} className={"combo-item" + (index === nav.active ? " active" : "")}
          title={ref} onMouseEnter={() => nav.setIndex(index)} onClick={() => pick(index)}>
          <Icon name={value === ref ? "check" : "git-branch"} size={14} />
          <code className="branch-name">{ref}</code><Badge location={location} />
        </button>)}
        {!bases.length && <div className="combo-empty">No matching branches</div>}
      </div>
    </AnchoredPopover>}
  </div>;
}

function CreateBranch({ list, value, initialName, busy, back, create, settings }: {
  list: BranchListResult;
  value: string;
  initialName: string;
  busy: boolean;
  settings: boolean;
  back(): void;
  create(name: string, base: string, push: boolean): void;
}) {
  const id = useId();
  const [name, setName] = useState(initialName);
  const current = list.branches.find(b => b.name === value);
  const [base, setBase] = useState(current ? (current.location === "origin" ? "origin/" + value : localBase(value)) : list.defaultBaseRef ?? "");
  const [push, setPush] = useState(list.hasOrigin);
  const error = candidateError(name, list);
  return <form className="branch-body" onSubmit={event => {
    event.preventDefault();
    event.stopPropagation();
    if (!busy && !error && base) create(name, base, push);
  }}>
    <div className="field">
      <label htmlFor={id}>Branch name</label>
      <input autoFocus className="input mono" id={id} aria-label="Branch name" spellCheck={false} autoComplete="off"
        aria-invalid={!!error} aria-describedby={error ? id + "-error" : undefined} value={name} disabled={busy}
        onChange={event => setName(event.currentTarget.value)} />
      {error && <span className="field-error" id={id + "-error"}>{error}</span>}
    </div>
    <BasePicker list={list} value={base} disabled={busy} choose={setBase} />
    {!base && <span className="branch-hint">Create the first commit in this repository before creating branches.</span>}
    <label className="branch-push"><input type="checkbox" checked={push} disabled={busy || !list.hasOrigin}
      onChange={event => setPush(event.currentTarget.checked)} />Push to origin</label>
    {!list.hasOrigin && <div className="branch-hint">No origin configured. The branch will be created locally only.</div>}
    {settings && <div className="branch-hint">Git changes happen now. Save settings to switch.</div>}
    <div className="branch-actions">
      <button type="button" className="btn" disabled={busy} onClick={back}>Cancel</button>
      <button className="btn btn-primary" type="submit" disabled={busy || !!error || !base}>
        {busy ? "Creating..." : settings ? "Create & select" : "Create & switch"}
      </button>
    </div>
  </form>;
}

function BranchPopup({ anchorRef, store, ...props }: Props & {
  anchorRef: RefObject<HTMLButtonElement | null>;
  store: IntegrationBranchStore;
}) {
  const { list, loading, fetch, missing, manual, error } = store.getSnapshot();
  const { value, disabled, onClose, onSelect } = props;
  const [query, setQuery] = useState("");
  const [creating, setCreating] = useState("");
  const [busy, setBusy] = useState(false);
  const [failure, setFailure] = useState("");
  const [created, setCreated] = useState<{ name: string; pushError?: string | null }>();
  const mounted = useRef<HTMLButtonElement>(null);
  const writing = useRef(false);
  const locked = busy || disabled;
  function back() {
    setCreating("");
    setFailure("");
  }
  async function select(name: string) {
    if (disabled) return;
    if ((name === value || await onSelect(name)) && mounted.current) onClose();
  }
  async function write(name: string, baseRef?: string, push = false) {
    if (locked || writing.current) return;
    writing.current = true;
    setBusy(true);
    setFailure("");
    try {
      const target = { ...store.target, name };
      const result = baseRef ? await store.client.call("project.createBranch", { ...target, baseRef, push })
        : await store.client.call("project.pushBranch", target);
      if (!mounted.current) return;
      setCreated({ name, pushError: result.pushError });
      store.created();
      if (!result.pushError) await select(name);
    } catch (err) {
      setFailure(err instanceof Error ? err.message : "Git operation failed.");
    } finally {
      writing.current = false;
      setBusy(false);
    }
  }
  return <AnchoredPopover anchorRef={anchorRef} align="left" preferredWidth={396} preferredHeight={420}
    className="home-branch-popover" label="Edit integration branch" canDismiss={!disabled} onDismiss={onClose}
    onEscape={creating && !created && !busy ? back : onClose}>
    <div className="home-popover-head">
      {creating && !created && <button type="button" className="btn btn-xs btn-ghost" disabled={locked} onClick={back}>
        <Icon name="arrow-left" size={14} />Back</button>}
      <strong className="home-popover-title">{creating && !created ? "Create branch" : "Integration branch"}</strong>
      <button ref={mounted} type="button" className="btn btn-ghost btn-xs home-popover-close" aria-label="Close branch editor"
        disabled={disabled} onClick={onClose}><Icon name="close" size={14} /></button>
    </div>
    {(error || failure) && <div className="branch-line branch-error" role="alert">
      <span className="field-error">{error || failure}</span>
      {error && <button type="button" className="btn btn-xs" disabled={locked} onClick={() => void store.load(fetch)}>Retry</button>}
    </div>}
    {created ? <div className="branch-body">
      {created.pushError ? <>
        <div className="branch-notice" role="alert"><Icon name="warning" size={14} />
          <div><strong>Created locally. Push to origin failed.</strong>
            <p>{created.pushError} The integration branch has not changed.</p></div>
        </div>
        <span className="branch-hint">Using <code>{created.name}</code> keeps it on this machine only.</span>
        <div className="branch-actions">
          <button type="button" className="btn btn-sm" disabled={locked}
            onClick={() => void select(created.name)}>Use local branch anyway</button>
          <button type="button" className="btn btn-primary btn-sm" disabled={locked}
            onClick={() => void write(created.name)}><Icon name="refresh" size={14} />Retry push</button>
        </div>
      </> : <button type="button" className="btn" disabled={locked} onClick={() => void select(created.name)}>Use created branch</button>}
    </div> : manual ? <ManualBranch {...props} reason={manual} loading={loading} retry={() => void store.load()} select={select} />
      : list && creating ? <CreateBranch settings={!!props.settings} list={list} value={value} initialName={creating} busy={locked} back={back} create={write} />
      : list ? <BranchChoices list={list} query={query} setQuery={setQuery} loading={loading} value={value} disabled={disabled}
        fetching={loading && !!fetch} missing={!!value && value === missing} settings={!!props.settings}
        refresh={() => void store.load(true)} select={select} create={setCreating} />
      : loading && <div className="branch-body" role="status">Loading branches...</div>}
  </AnchoredPopover>;
}

export function IntegrationBranchPicker(props: Props) {
  const { client, projectId, value, disabled, open, onOpen, onClose, settings } = props;
  const anchor = useRef<HTMLButtonElement>(null);
  const [dialog, setDialog] = useState<HTMLDialogElement | null>(null);
  const machineId = settings?.machineId;
  const repository = settings?.repository;
  const store = useMemo(() => new IntegrationBranchStore(client, { projectId, machineId, repository }), [client, projectId, machineId, repository]);
  const subscribe = useCallback((listener: () => void) => store.subscribe(value, listener), [store, value]);
  const { missing: missingName } = useSyncExternalStore(subscribe, store.getSnapshot);
  const missing = !!value && value === missingName;
  function close() {
    store.dismiss();
    onClose();
    anchor.current?.focus({ preventScroll: true });
  }
  const popup = open && <BranchPopup {...props} anchorRef={anchor} store={store} onClose={close} />;
  const trigger = settings ? "combo-trigger branch-trigger mono" : "home-chip home-branch-tag mono";
  return <>
    <button type="button" className={trigger + (missing ? " problem" : "")} ref={anchor}
      {...settings?.field} id={settings && "edit-project-integrationBranch"}
      aria-label={settings ? "Integration branch" : "Edit integration branch"} aria-haspopup="dialog" aria-expanded={open}
      disabled={disabled} title={missing ? "Missing branch: " + value : value ? "Integration branch: " + value : "Set integration branch"}
      onClick={open ? close : event => {
        if (settings) setDialog(event.currentTarget.closest("dialog"));
        void store.load();
        onOpen();
      }}>
      <Icon name={missing ? "warning" : "git-branch"} size={14} />
      <span>{value || "Set branch"}</span>
      <Icon name="chevron-down" size={14} />
    </button>
    {dialog && popup ? createPortal(popup, dialog) : popup}
  </>;
}

export function SettingsBranchPicker({ client, projectId, value, settings, select }: Pick<Props, "client" | "projectId" | "value" | "settings"> & {
  select(name: string): void;
}) {
  const [open, setOpen] = useState(false);
  return <IntegrationBranchPicker client={client} projectId={projectId} value={value} settings={settings}
    open={open} disabled={false} onOpen={() => setOpen(true)} onClose={() => setOpen(false)}
    onSelect={async name => { select(name); return true; }} />;
}
