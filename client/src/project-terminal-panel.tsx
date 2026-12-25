import { useCallback, useSyncExternalStore } from "react";
import { flushSync } from "react-dom";
import { copyPath } from "./explorer-panel";
import type { Project, ProjectTerminal, ProjectTerminalRoot, Session, Snapshot } from "./generated/contract";
import { Icon } from "./icons";
import { findMachine, machineLabel } from "./machine-label";
import { shellLimit, type ProjectTerminalStore } from "./project-terminal-store";
import type { PaneStatus } from "./terminal-pool";
import { LivePaneScreen, terminalText } from "./terminal-view";
import type { Notify } from "./toast-stack";

const noSubscription = () => () => {};
const initialVersion = () => 0;
const canFocusShell = () => !document.activeElement?.closest('[role="tablist"], [data-find-bar]');

function revealTab(tab: HTMLButtonElement | null) {
  tab?.scrollIntoView?.({ block: "nearest", inline: "nearest" });
}

function shellState(shell: ProjectTerminal, status: PaneStatus | undefined, offline: boolean) {
  if (!shell.terminal || status?.kind === "closed") return "Exited";
  return offline || status?.kind === "waiting" ? "Offline" : "Online";
}

export function ProjectTerminalPanel({ store, project, session, snapshot, controlMachineId, onNotify }: {
  store: ProjectTerminalStore;
  project: Project;
  session: Session;
  snapshot: Snapshot;
  controlMachineId: string | null;
  onNotify: Notify;
}) {
  const { terminals } = store;
  const subscribe = useCallback((listener: () => void) => project.closed
    ? noSubscription() : store.subscribe(project.id, session.id, listener), [store, project.id, project.closed, session.id]);
  const { roots, preferred, selected, loading, busy, error } = useSyncExternalStore(subscribe, store.getSnapshot, store.getSnapshot);
  const { machines } = snapshot;
  const pool = terminals?.pool;
  const shells = (snapshot.projectTerminals ?? []).filter(item => item.projectId === project.id && !project.closed);
  const current = shells.find(item => item.id === selected) ?? shells[0];
  const machineName = (id: string) => machineLabel(machines, controlMachineId, id);
  const id = current?.id;
  const address = current?.terminal?.hcTerminalId;
  const core = current?.terminal && findMachine(machines, current.terminal.machineId)?.hcMachineId || null;
  const subscribePool = useCallback((listener: () => void) => {
    if (!pool) return noSubscription();
    const unsubscribe = pool.subscribe(listener);
    if (id && address) pool.show(id, [{ paneId: id, hcMachineId: core, hcTerminalId: address, label: "troupe-project-terminal" }]);
    return () => {
      unsubscribe();
      if (id && address) pool.conceal(id);
    };
  }, [pool, id, address, core]);
  useSyncExternalStore(subscribePool, pool?.version ?? initialVersion, initialVersion);

  if (project.closed) return <section className="stage-pane right-split project-terminal sidebar-empty" aria-label="Terminal panel">
    <h2>Project is closed</h2><p>Reopen this Project to start a shell.</p>
  </section>;

  function offline(shell: ProjectTerminal) {
    const root = roots.find(r => r.kind === "project" && r.machineId === shell.machineId);
    return root ? !root.available : findMachine(machines, shell.machineId)?.connection === "offline";
  }
  function rootName(root: ProjectTerminalRoot) {
    const label = root.kind === "project" ? "Project" : root.label;
    return [label, machineName(root.machineId), root.branch, root.path].filter(Boolean).join(" · ")
      + (root.available ? "" : " (Offline)");
  }

  const terminal = id ? pool?.terminal(id) : undefined;
  const status = terminal?.status;
  const currentState = current && shellState(current, status, offline(current));
  const disconnected = current ? currentState === "Offline" : !preferred && !loading;
  const unavailable = !current && !roots.length ? "No registered directories."
    : "Offline · " + machineName(current?.machineId ?? project.config.primaryMachineId);
  const fallback = current && roots.find(r => r.kind === "project" && r.available && r.machineId !== current.machineId);
  const limit = shells.length >= shellLimit;
  const newTitle = limit ? `Limit of ${shellLimit} shells per Project` : "New project shell";
  const root = current && roots.find(r => r.id === current.rootId && r.path === current.cwd && r.machineId === current.machineId);
  const restart = () => id && store.restart(id);

  return <section className="stage-pane right-split project-terminal" aria-label="Terminal panel">
    <div className="browser-tabbar">
      <div className="browser-tabs" role="tablist" aria-label="Project terminal tabs">
        {shells.map((shell, index) => {
          const active = shell.id === id;
          const state = shellState(shell, pool?.terminal(shell.id)?.status, offline(shell));
          const dot = state === "Exited" ? "dim" : state === "Offline" ? "amber" : "green";
          return <div key={shell.id} className="browser-tab-item" data-active={active}>
            <button type="button" ref={active ? revealTab : undefined} role="tab" aria-selected={active}
              tabIndex={active ? 0 : -1} title={`${shell.name} · ${state} · ${machineName(shell.machineId)} · ${shell.cwd}`}
              aria-description={state} onClick={event => {
                event.currentTarget.blur();
                store.select(shell.id);
                if (active && terminal) terminals?.focus(terminal);
              }}
              onKeyDown={event => {
                if (event.key !== "ArrowLeft" && event.key !== "ArrowRight") return;
                event.preventDefault();
                const next = (index + (event.key === "ArrowLeft" ? -1 : 1) + shells.length) % shells.length;
                const tabs = event.currentTarget.closest('[role="tablist"]')?.querySelectorAll<HTMLButtonElement>('[role="tab"]');
                flushSync(() => store.select(shells[next].id));
                tabs?.[next]?.focus();
              }}>
              <span className={`dot dot-${dot}`} aria-hidden="true" />
              <span className="browser-tab-label">{shell.name}</span>
            </button>
            <button type="button" className="browser-tab-close" disabled={busy} aria-label={`Close ${shell.name}`}
              title={`Close ${shell.name}`} onClick={() => store.close(shell.id)}><Icon name="close" size={14} /></button>
          </div>;
        })}
      </div>
      <button type="button" className="browser-tab-new btn btn-ghost btn-xs" aria-label="New project shell" title={newTitle}
        disabled={limit || busy || loading || !preferred} onClick={() => preferred && store.create(preferred)}>
        <Icon name="plus" size={14} />
      </button>
    </div>
    {current && <header className="explorer-header">
      <select className="explorer-root" aria-label="Terminal working directory" value={root?.id ?? ""}
        title={root ? rootName(root) : current.cwd} disabled={loading || busy || !roots.length}
        onChange={event => store.restart(current.id, event.currentTarget.value)}>
        {!root && <option disabled value="">{machineName(current.machineId)} · {current.cwd}</option>}
        {roots.map(item => <option key={item.id} value={item.id} disabled={!item.available}>{rootName(item)}</option>)}
      </select>
      <div className="explorer-actions">
        <button type="button" aria-label="Copy path" title={`Copy path (${current.cwd})`}
          onClick={() => void copyPath(current.cwd, onNotify)}><Icon name="copy" size={14} /></button>
        <button type="button" aria-label="Clear terminal" title="Clear terminal" disabled={!terminal}
          onClick={() => terminal?.screen.clear?.()}><Icon name="trash" size={14} /></button>
        <button type="button" aria-label="Restart shell" title="Restart shell" disabled={busy || loading || offline(current)}
          onClick={restart}><Icon name="refresh" size={14} /></button>
      </div>
    </header>}
    {error ? <div role="alert" className="explorer-error"><span>{error}</span>
      <button type="button" className="btn btn-xs" disabled={busy} onClick={() => void store.refresh()}>{current && preferred ? "Refresh directories" : "Retry"}</button>
    </div> : disconnected ? <div role="status" className="shell-recovery">
      <span title={unavailable}>{unavailable}</span>
      {fallback ? <button type="button" className="btn btn-xs" disabled={busy || limit} title={limit ? newTitle : machineName(fallback.machineId)}
        onClick={() => store.create(fallback)}>Open on {machineName(fallback.machineId)}</button>
        : <button type="button" className="btn btn-xs" disabled={busy || loading} onClick={() => void store.refresh()}>Retry</button>}
    </div> : currentState === "Exited" ? <div role="status" className="shell-recovery">
      <span>{status?.kind === "closed" && status.end.reason === "mismatch" ? "Terminal identity changed."
        : address ? terminalText(status) : "Process exited"}</span>
      <button type="button" className="btn btn-xs" disabled={busy} onClick={restart}>Restart</button>
    </div> : !current && <p className="explorer-notice" role="status">{loading ? "Loading directories…" : busy ? "Opening shell…" : "No open shells."}</p>}
    {current && address && terminals && <LivePaneScreen key={current.id} pane={current} terminals={terminals} autoFocus={canFocusShell} />}
  </section>;
}
