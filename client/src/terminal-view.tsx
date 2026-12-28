import { useEffect, useLayoutEffect, useRef, useState, useSyncExternalStore, type PointerEvent, type ReactNode } from "react";
import { FindSlot } from "./find-bar";
import { formatProfileName } from "./cli-flags";
import type { ControlClient } from "./control-client";
import type { ArchiveProgress, ArchiveStep, CliProfile, Layout, Machine, Pane, Project, Role, Worktree } from "./generated/contract";
import { useConfirmDialog } from "./confirm-dialog";
import { ProfileSwitcher, PaneHandoff } from "./profile-switcher";
import { paneProfiles } from "./pane-cli";
import { closePane } from "./pane-actions";
import { machineLabel, useControlMachineId } from "./machine-label";
import { activityDot, levelNote, offersAction, paneLabel, quotaReset } from "./pane-activity";
import { flip, leaves, resize, swap, type Path } from "./layout";
import type { PaneTerminal, PaneStatus, PaneTarget, TerminalPool } from "./terminal-pool";

const unfrozenSteps = new Set<ArchiveStep>(["preflight", "copyFiles", "stopManager"]);
export function archiving(progress: ArchiveProgress) {
  if (progress.status === "notStarted") return false;
  return progress.status !== "blocked" || !unfrozenSteps.has(progress.step);
}

export interface Terminals {
  pool: TerminalPool;
  mount(terminal: PaneTerminal, container: HTMLElement, handlers: { focused(): void; blurred(): void }): () => void;
  focus(terminal: PaneTerminal): void;
  storage: Pick<Storage, "getItem" | "setItem">;
}

interface LocalView { zoomed?: string; selected?: string }

const localKey = (worktreeId: string) => `troupe.terminals.${worktreeId}`;

function readLocal(storage: Terminals["storage"], worktreeId: string): LocalView {
  try {
    const value: unknown = JSON.parse(storage.getItem(localKey(worktreeId)) ?? "{}");
    return value && typeof value === "object" ? value as LocalView : {};
  } catch {
    return {};
  }
}

export function statusText(pane: Pane, status?: PaneStatus, archived = false) {
  if (archived) return "Worktree archived";
  if (!pane.terminal) {
    if (pane.state.kind === "closed") return "Closed";
    if (offersAction(pane.state, "resume")) return "Exited";
    return "Not started";
  }
  return terminalText(status);
}

export function terminalText(status?: PaneStatus) {
  if (!status || status.kind === "attaching") return "Connecting terminal...";
  if (status.kind === "waiting") return status.detail;
  if (status.kind === "live") return "";
  const { reason, exitCode } = status.end;
  if (reason === "mismatch") return "Terminal does not match this Pane";
  if (reason === "exited" || reason === "finished") return exitCode == null ? "Process exited" : `Process exited (code ${exitCode})`;
  return reason === "not_found" ? "Terminal not found" : `Disconnected (${reason})`;
}

export function canMove(pane: Pane, role: Role | undefined) {
  return !!pane.role && role?.config.writesCode === false && role.id !== "role:qa" && role.config.name.toLowerCase() !== "qa";
}

export interface MoveTarget { id: string; name: string }

export function moveTargets(pane: Pane, project: Project | undefined, machines: Machine[], primaryMachineId: string, controlMachineId: string | null): MoveTarget[] {
  return (project?.config.repositories ?? []).flatMap(({ machineId }) => {
    if (machineId === pane.machineId) return [];
    const machine = machines.find(item => item.id === machineId);
    if (machine) return machine.connection === "online" ? [{ id: machine.id, name: machine.config.name }] : [];
    return machineId === primaryMachineId ? [{ id: machineId, name: machineLabel(machines, controlMachineId, machineId) }] : [];
  });
}

function TerminalFind({ terminal, terminals }: { terminal: PaneTerminal; terminals: Terminals }) {
  return <FindSlot key={terminal.target.hcTerminalId} area="terminal" start={terminal.screen.startFind}
    selection={() => terminal.screen.selection?.() ?? ""} restore={() => terminals.focus(terminal)} />;
}

export function LivePaneScreen({
  pane,
  terminals,
  autoFocus = false,
  concealed = false,
  onSelect,
}: {
  pane: Pick<Pane, "id" | "role">;
  terminals: Terminals;
  autoFocus?: boolean | (() => boolean);
  concealed?: boolean;
  onSelect?(): void;
}) {
  const container = useRef<HTMLDivElement>(null);
  useSyncExternalStore(terminals.pool.subscribe, terminals.pool.version, () => 0);
  const terminal = terminals.pool.terminal(pane.id);
  const select = useRef(onSelect);
  select.current = onSelect;
  useEffect(() => {
    if (!terminal || !container.current) return;
    return terminals.mount(terminal, container.current, {
      focused: () => { terminals.pool.focus(pane.id); select.current?.(); },
      blurred: () => terminals.pool.blur(pane.id),
    });
  }, [terminal, terminals, pane.id]);
  useEffect(() => {
    if (terminal && (typeof autoFocus === "function" ? autoFocus() : autoFocus)) terminals.focus(terminal);
  }, [terminal, terminals, autoFocus]);
  return <div className="pane-screen" inert={concealed} data-pane-input={pane.id} data-shell-input={pane.role ? undefined : true} ref={container} onPointerDown={() => select.current?.()}>
    {terminal && <TerminalFind terminal={terminal} terminals={terminals} />}
  </div>;
}

function PaneLeaf({ pane, profiles, machineName, roleName, switched, terminals, selected, zoomed, archived, editable, parent, switcher, handoff, onSelect, onZoom, onEdit, onRelaunch, onNextLevel, onClose, onResume, onResumeAutomatic }: {
  pane: Pane; profiles: CliProfile[]; machineName: string; roleName?: string; switched?: string; terminals: Terminals; selected: boolean; zoomed: boolean; archived: boolean; editable: boolean; parent?: Path; switcher?: ReactNode; handoff?: ReactNode;
  onClose?: () => void; onResume(): void; onResumeAutomatic(): void; onNextLevel(): void; onRelaunch(): void; onSelect(): void; onZoom(): void; onEdit(edit: (layout: Layout, path: Path) => Layout, path: Path): void;
}) {
  const terminal = terminals.pool.terminal(pane.id);
  const profile = profiles.find(item => item.id === pane.currentProfileId);
  const profileName = profile ? formatProfileName(profile) : pane.currentProfileId;
  const note = statusText(pane, terminal?.status, archived);
  const size = terminal?.size;
  const manual = pane.role && !pane.automaticModel && !archived && pane.state.kind !== "closed";
  return <section className="pane-leaf" aria-label={`Pane ${pane.name}`} aria-current={selected || undefined}>
    <header className="pane-title">
      <strong className="pane-name" title={roleName ?? pane.name}><i aria-hidden="true" className={`status-dot ${activityDot(pane.state.kind === "known" ? pane.state.activity.kind : undefined)}`} />
        {pane.name}</strong>
      {roleName && roleName !== pane.name && <span className="pane-role" title={roleName}>{roleName}</span>}
      {switcher ?? <span className="pane-location" title={machineName}>{machineName}</span>}
      {!switcher && profileName && <span className="pane-profile" title={profileName}>{profileName}</span>}
      {pane.role && !archived && <span className={pane.state.kind === "unknown" ? "pane-unknown" : undefined}>
        {paneLabel(pane.state, profiles)}{manual && " · Manual"}
        {pane.state.kind === "known" && pane.state.activity.kind === "blocked" && pane.state.activity.message && ` · ${pane.state.activity.message}`}
        {pane.state.kind === "known" && quotaReset(pane.state.activity) && ` · ${quotaReset(pane.state.activity)}`}
        {switched && ` · ${switched}`}
      </span>}
      {size && <small>{size.cols}×{size.rows}</small>}
      {note && <span role="status">{note}</span>}
      <span className="pane-actions">
        {editable && manual && <button type="button" onClick={onResumeAutomatic}>Return to auto</button>}
        {onClose && <button type="button" onClick={onClose}>Close pane</button>}
        {editable && offersAction(pane.state, "resume") && <button type="button" onClick={onResume}>Resume</button>}
        {editable && offersAction(pane.state, "relaunch") && <button type="button" onClick={onRelaunch}>Relaunch</button>}
        {editable && offersAction(pane.state, "nextLevel") && <button type="button" onClick={onNextLevel}>Next tier</button>}
        {parent && !zoomed && <button type="button" onClick={() => onEdit(swap, parent)} aria-label={`Swap ${pane.name}`}>Swap</button>}
        {parent && !zoomed && <button type="button" onClick={() => onEdit(flip, parent)} aria-label={`Flip split for ${pane.name}`}>Flip</button>}
        <button type="button" aria-pressed={zoomed} onClick={onZoom}>{zoomed ? "Restore" : "Zoom"}</button>
      </span>
    </header>
    {handoff}
    {pane.state.kind === "unknown" && pane.state.lastLines.length > 0 && <details>
      <summary>Last screen output</summary><pre>{pane.state.lastLines.join("\n")}</pre>
    </details>}
    <LivePaneScreen pane={pane} terminals={terminals} autoFocus={selected} onSelect={onSelect} />
  </section>;
}

export function roleChoices(worktree: Worktree, roles: Role[]) {
  const choices = new Map<string, Role>();
  for (const role of [...worktree.frozenTeam.roles, ...worktree.addedRoles.map(added => added.role), ...roles]) if (!choices.has(role.id)) choices.set(role.id, role);
  return [...choices.values()];
}

function PaneAdder({ choices, add }: { choices: Role[]; add(role: string | null): Promise<void> }) {
  const [roleId, setRoleId] = useState("");
  const [busy, setBusy] = useState(false);
  function run(role: string | null) {
    setBusy(true);
    void add(role).finally(() => setBusy(false));
  }
  return <div className="pane-toolbar" role="toolbar" aria-label="Add Pane">
    <select className="input" aria-label="Role to add" value={roleId} onChange={event => setRoleId(event.currentTarget.value)}>
      <option value="">Select role</option>
      {choices.map(role => <option key={role.id} value={role.id}>{role.config.name}</option>)}
    </select>
    <button type="button" className="btn btn-sm" disabled={busy || !roleId} onClick={() => run(roleId)}>Add role</button>
    <button type="button" className="btn btn-sm" disabled={busy} onClick={() => run(null)}>Split shell</button>
  </div>;
}

export function usePaneTargets(targets: PaneTarget[]) {
  const key = JSON.stringify(targets);
  const [previous, setPrevious] = useState({ key, targets });
  if (previous.key === key) return previous.targets;
  setPrevious({ key, targets });
  return targets;
}

function useWorktreePanes({ client, worktree, panes, machines, terminals }: WorktreeTerminalProps) {
  const { pool } = terminals;
  useSyncExternalStore(pool.subscribe, pool.version, () => 0);
  const notices = useSyncExternalStore(client.store.subscribe, () => client.store.getState().notices, () => client.store.getState().notices);
  const controlMachineId = useControlMachineId(client);
  const mine = panes.filter(pane => pane.worktreeId === worktree.id);
  const readPhase = () => client.store.getState().snapshot.sessions.find(s => s.id === worktree.sessionId)?.phase;
  const phase = useSyncExternalStore(client.store.subscribe, readPhase, readPhase);
  const archived = phase === "archived" || worktree.archiveProgress.status === "completed";
  const editable = !archived && phase !== "abandoning" && !archiving(worktree.archiveProgress);
  const targets: PaneTarget[] = mine.flatMap(pane => pane.terminal && !archived ? [{
    paneId: pane.id, hcTerminalId: pane.terminal.hcTerminalId,
    hcMachineId: machines.find(machine => machine.id === pane.terminal!.machineId)?.hcMachineId ?? null,
  }] : []);
  const paneTargets = usePaneTargets(targets);
  useLayoutEffect(() => pool.show(worktree.id, paneTargets), [pool, worktree.id, paneTargets]);
  useConcealPanePool(pool, worktree.id);
  return { mine, archived, editable, notices, controlMachineId };
}

export function useConcealPanePool(pool?: TerminalPool, worktreeId?: string) {
  useEffect(() => {
    if (pool && worktreeId) return () => pool.conceal(worktreeId);
  }, [pool, worktreeId]);
}

interface WorktreeTerminalProps {
  client: Pick<ControlClient, "call" | "store">; worktree: Worktree; project?: Project; panes: Pane[]; machines: Machine[]; roles: Role[]; terminals: Terminals;
}

export function WorktreeTerminals(props: WorktreeTerminalProps) {
  const { client, worktree, project, machines, roles, terminals } = props;
  const { storage } = terminals;
  const { mine, archived, editable, notices, controlMachineId } = useWorktreePanes(props);
  const { confirm, dialog, clear } = useConfirmDialog();
  const [local, setLocal] = useState(() => readLocal(storage, worktree.id));
  const [draft, setDraft] = useState<Layout>();
  const [error, setError] = useState("");
  const saved = JSON.stringify(worktree.layout);
  const clearFrozenDialog = editable ? undefined : clear;
  const cancelDrag = useRef<() => void>(undefined);
  useEffect(() => {
    setDraft(undefined);
    clearFrozenDialog?.();
    return () => cancelDrag.current?.();
  }, [saved, worktree.id, clearFrozenDialog]);

  function remember(change: LocalView) {
    const next = { ...local, ...change };
    setLocal(next);
    storage.setItem(localKey(worktree.id), JSON.stringify(next));
  }
  function save(layout: Layout) {
    setDraft(layout);
    setError("");
    client.call("worktree.update", { id: worktree.id, config: { name: worktree.name, layout } }).catch((reason: unknown) => {
      setDraft(undefined);
      setError(`Failed to save layout: ${reason instanceof Error ? reason.message : String(reason)}`);
    });
  }

  function add(role: string | null) {
    setError("");
    return client.call("pane.create", { worktreeId: worktree.id, role, name: "", machineId: null }).then(() => {}, (reason: unknown) =>
      setError(`Failed to ${role ? "add role" : "split shell"}: ${reason instanceof Error ? reason.message : String(reason)}`));
  }

  async function handleClosePane(pane: Pane) {
    setError("");
    try {
      await closePane(client, pane, confirm);
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause));
    }
  }

  const layout = draft ?? worktree.layout;
  const zoomed = leaves(layout).includes(local.zoomed ?? "") ? local.zoomed : undefined;

  const profiles = paneProfiles(worktree, client.store.getState().snapshot.cliProfiles);
  const choices = roleChoices(worktree, roles);
  function leaf(paneId: string, parent?: Path) {
    const pane = mine.find(item => item.id === paneId);
    if (!pane) return <section className="pane-leaf" key={paneId}><p className="pane-missing">Syncing Pane {paneId}...</p></section>;
    const role = choices.find(item => item.id === pane.role?.roleId);
    const machineName = machineLabel(machines, controlMachineId, pane.machineId);
    return <PaneLeaf key={paneId} pane={pane} profiles={profiles} machineName={machineName} roleName={role?.config.name} switched={levelNote(pane, notices, profiles)} terminals={terminals} selected={local.selected === paneId}
      zoomed={zoomed === paneId} archived={archived} editable={editable} parent={editable ? parent : undefined}
      switcher={pane.role && <ProfileSwitcher project={project} client={client} owner={pane.name} target={{ kind: "pane", paneId }}
        machineId={pane.machineId} machines={machines} fallbackMachineId={worktree.primaryMachineId} profiles={profiles}
        current={pane.currentProfileId} manual={!pane.automaticModel} disabled={!editable || pane.state.kind === "closed"} />}
      handoff={editable && <PaneHandoff client={client} pane={pane} machines={machines} onOpenTerminal={target => remember({ zoomed: target.id, selected: target.id })} />}
      onClose={editable ? () => void handleClosePane(pane) : undefined}
      onResume={() => { setError(""); void client.call("pane.resume", { id: paneId }).catch((e: Error) => setError(e.message)); }}
      onResumeAutomatic={() => { setError(""); void client.call("pane.resumeAutomatic", { id: paneId }).catch((e: Error) => setError(`Return to auto failed: ${e.message}`)); }}
      onNextLevel={() => { setError(""); void client.call("pane.nextLevel", { id: paneId }).catch((e: Error) => setError(`Switch failed: ${e.message}`)); }}
      onRelaunch={() => { setError(""); void client.call("pane.relaunch", { id: paneId }).catch((e: Error) => setError(`Relaunch failed: ${e.message}`)); }}
      onSelect={() => { if (local.selected !== paneId) remember({ selected: paneId }); }}
      onZoom={() => remember({ zoomed: zoomed === paneId ? undefined : paneId, selected: paneId })}
      onEdit={(edit, path) => layout && save(edit(layout, path))} />;
  }
  function drag(event: PointerEvent<HTMLDivElement>, path: Path, direction: "horizontal" | "vertical") {
    const box = event.currentTarget.parentElement!.getBoundingClientRect();
    const start = layout!;
    let latest = start;
    const move = (at: globalThis.PointerEvent) => {
      const ratio = direction === "horizontal" ? (at.clientX - box.left) / box.width : (at.clientY - box.top) / box.height;
      latest = resize(start, path, ratio);
      setDraft(latest);
    };
    const cancel = () => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", done);
      cancelDrag.current = undefined;
    };
    const done = () => {
      cancel();
      if (latest !== start) save(latest);
    };
    cancelDrag.current = cancel;
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", done);
    event.preventDefault();
  }
  function tree(node: Layout, path: Path, parent?: Path): ReactNode {
    if (node.kind === "leaf") return leaf(node.paneId, parent);
    return <div className={`pane-split pane-split-${node.direction}`} key={path.join("/") || "root"}>
      <div className="pane-branch" style={{ flexGrow: node.ratio }}>{tree(node.first, [...path, "first"], path)}</div>
      <div className="pane-divider" role="separator" aria-orientation={node.direction === "horizontal" ? "vertical" : "horizontal"}
        aria-valuenow={Math.round(node.ratio * 100)} onPointerDown={editable ? event => drag(event, path, node.direction) : undefined} />
      <div className="pane-branch" style={{ flexGrow: 1 - node.ratio }}>{tree(node.second, [...path, "second"], path)}</div>
    </div>;
  }

  return <section className="pane-layout" aria-label={`Worktree ${worktree.name} terminals`}>
    {editable && dialog}
    {editable && <PaneAdder choices={choices} add={add} />}
    {mine.filter(pane => pane.state.kind === "closed").map(pane => <details key={pane.id}>
      <summary>{pane.name} · Closed</summary><pre>{pane.lastScreen ?? "Terminal unavailable; no saved screen"}</pre>
    </details>)}
    {error && <p role="alert">{error}</p>}
    {!layout ? <p className="pane-missing">No panes in this Worktree yet.</p> : zoomed ? leaf(zoomed) : tree(layout, [])}
  </section>;
}

export function TerminalLeaf({ terminals, id, title }: { terminals: Terminals; id: string; title: string }) {
  const container = useRef<HTMLDivElement>(null);
  useSyncExternalStore(terminals.pool.subscribe, terminals.pool.version, () => 0);
  const terminal = terminals.pool.terminal(id);
  useEffect(() => {
    if (!terminal || !container.current) return;
    return terminals.mount(terminal, container.current, {
      focused: () => terminals.pool.focus(id),
      blurred: () => terminals.pool.blur(id),
    });
  }, [terminal, terminals, id]);
  useEffect(() => {
    if (terminal) terminals.focus(terminal);
  }, [terminal, terminals]);
  const note = terminalText(terminal?.status);
  const size = terminal?.size;
  return <section className="pane-leaf" aria-label={title}>
    <header className="pane-title">
      <strong>{title}</strong>
      {size && <small>{size.cols}×{size.rows}</small>}
      {note && <span role="status">{note}</span>}
    </header>
    <div className="pane-screen" ref={container}>
      {terminal && <TerminalFind terminal={terminal} terminals={terminals} />}
    </div>
  </section>;
}
