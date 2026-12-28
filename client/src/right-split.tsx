import { useEffect, useLayoutEffect, useRef, useState, useSyncExternalStore, type ReactNode } from "react";
import { Icon } from "./icons";
import type { BoardSessionDetail } from "./board-sync";
import { ArchiveSplitPane } from "./archive-record";
import { BrowserSplitPane } from "./browser-split-pane";
import { ExplorerPanel } from "./explorer-panel";
import type { ParsedFileLink } from "./file-link";
import { useConfirmDialog } from "./confirm-dialog";
import type { ControlClient } from "./control-client";
import type {
  ArchiveRecord,
  ConversationEntry,
  Machine,
  Pane,
  Project,
  Role,
  Session,
  Snapshot,
  Worktree,
} from "./generated/contract";
import { findMachine, useControlMachineId } from "./machine-label";
import { Markdown } from "./markdown";
import {
  buildCliOrder,
  buildModelOptions,
  ModelCombobox,
  ProfileModelSpec,
  resolveProfileId,
} from "./model-spec";
import { activityDot, activityLabel, levelNote, offersAction, paneLabel, quotaReset } from "./pane-activity";
import { focusOfflineMove } from "./offline-machine-banner";
import { recoveryTargets } from "./machine-recovery";
import { PaneHandoff, ProfileSwitcher } from "./profile-switcher";
import { canDispatchToManager, isManagerStarting, resolveSessionTeam } from "./project-sessions";
import { frozenCliOrder, paneProfiles } from "./pane-cli";
import { PaneSignIn } from "./pane-sign-in";
import { RoleConfigDrawer } from "./role-config-drawer";
import { changePaneRole, closePane } from "./pane-actions";
import type { PaneTarget } from "./terminal-pool";
import { isSessionFrozen } from "./tree-context-menu";
import {
  canMove,
  LivePaneScreen,
  roleChoices,
  useConcealPanePool,
  usePaneTargets,
  statusText,
  type Terminals,
} from "./terminal-view";
import type { ProjectTerminalStore } from "./project-terminal-store";
import { ProjectTerminalPanel } from "./project-terminal-panel";
import { isGitProject, sessionRolesAndPanes, type SplitTarget } from "./workspace-sidebar";
import type { Notify } from "./toast-stack";

export type InspectorTab = "terminal" | "handoff" | "model";

function roleShort(name: string): string {
  const trimmed = name.trim();
  if (!trimmed) return "R";
  if (trimmed.toLowerCase().startsWith("rev")) return "V";
  return trimmed[0].toUpperCase();
}

function StatusBadge({ pane }: { pane: Pane }) {
  if (pane.state.kind === "known") {
    const kind = pane.state.activity.kind;
    if (kind === "working") return <span className="badge badge-blue"><span className="dot dot-blue pulse" />Working</span>;
    if (kind === "done") return <span className="badge badge-green"><span className="dot dot-green" />Done</span>;
    if (kind === "blocked") return <span className="badge badge-amber"><span className="dot dot-amber pulse" />{activityLabel(pane.state.activity)}</span>;
    return <span className="badge"><span className="dot-ring" />Idle</span>;
  }
  if (pane.state.kind === "switching") return <span className="badge badge-blue"><span className="dot dot-blue pulse" />Switching</span>;
  if (pane.state.kind === "closed") return <span className="badge">Closed</span>;
  return <span className="badge">Unknown</span>;
}

function useLivePool(
  terminals: Terminals | undefined,
  worktree: Worktree | undefined,
  panes: Pane[],
  machines: Machine[],
) {
  const archived = worktree?.archiveProgress.status === "completed";
  const targets: PaneTarget[] = worktree && !archived
    ? panes
        .filter(p => p.worktreeId === worktree.id && p.terminal && p.state.kind !== "closed")
        .map(p => ({
          paneId: p.id,
          hcTerminalId: p.terminal!.hcTerminalId,
          hcMachineId: machines.find(m => m.id === p.terminal!.machineId)?.hcMachineId ?? null,
        }))
        .sort((a, b) => a.paneId < b.paneId ? -1 : a.paneId > b.paneId ? 1 : 0)
    : [];
  const paneTargets = usePaneTargets(targets);
  const worktreeId = worktree?.id;
  useLayoutEffect(() => {
    if (!terminals || !worktreeId || paneTargets.length === 0) return;
    terminals.pool.show(worktreeId, paneTargets);
  }, [terminals, worktreeId, paneTargets]);
  useConcealPanePool(terminals?.pool, worktreeId);
}

function usePaneDialog(editable: boolean) {
  const { confirm, dialog, clear } = useConfirmDialog();
  useEffect(() => {
    if (!editable) clear();
  }, [editable, clear]);
  return { confirm, dialog: editable && dialog };
}

function InstanceSplitPane({
  client,
  snapshot,
  project,
  worktree,
  pane,
  config,
  activePanes,
  entries,
  archive,
  terminals,
  inspectorTab,
  onInspectorTab,
  onOpenTerminal,
  editable,
  onClose,
  onNotify,
  onOpenFileLink,
}: {
  client: ControlClient;
  snapshot: Snapshot;
  project?: Project;
  worktree?: Worktree;
  pane: Pane;
  config?: RolePanelConfig;
  activePanes: Pane[];
  entries: ConversationEntry[];
  archive?: ArchiveRecord;
  terminals?: Terminals;
  inspectorTab: InspectorTab;
  onInspectorTab(tab: InspectorTab): void;
  onOpenTerminal(pane: Pane): void;
  editable: boolean;
  onClose(): void;
  onNotify: Notify;
  onOpenFileLink?: (link: ParsedFileLink) => void;
}) {
  const controlMachineId = useControlMachineId(client);
  const notices = useSyncExternalStore(
    client.store.subscribe,
    () => client.store.getState().notices,
    () => client.store.getState().notices,
  );
  useSyncExternalStore(
    terminals?.pool.subscribe ?? (() => () => {}),
    terminals?.pool.version ?? (() => 0),
    () => 0,
  );

  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [nextRoleId, setNextRoleId] = useState("");
  const { confirm, dialog } = usePaneDialog(editable);

  const allProfiles = paneProfiles(worktree, snapshot.cliProfiles);
  const choices = worktree ? roleChoices(worktree, snapshot.roles) : snapshot.roles;
  const roleId = pane.role?.roleId;
  const role = choices.find(r => r.id === roleId);
  const roleName = role?.config.name ?? roleId ?? "Shell";
  const archived = worktree?.archiveProgress.status === "completed";
  const terminal = terminals?.pool.terminal(pane.id);
  const machineOffline = findMachine(snapshot.machines, pane.machineId)?.connection === "offline";
  const owner = snapshot.sessions.find(s => s.id === pane.sessionId);
  const canRecover = machineOffline && (canMove(pane, role) ||
    (owner && pane.terminal && recoveryTargets(snapshot, owner, worktree, pane).length > 0));
  const offline = machineOffline
    || (pane.state.kind === "unknown" && pane.state.reason === "offline");
  const savedScreen = !archived && pane.state.kind !== "closed" && offline && terminal?.status.kind !== "live"
    ? pane.lastScreen || (pane.state.kind === "unknown" && pane.state.lastLines.join("\n"))
    : null;
  const note = savedScreen ? "" : statusText(pane, terminal?.status, archived);
  const switched = levelNote(pane, notices, allProfiles);
  const manual = !!pane.role && !pane.automaticModel && !archived && pane.state.kind !== "closed";
  const memberOrder = frozenCliOrder(worktree, pane.role?.roleId);
  const currentIdx = pane.currentProfileId ? memberOrder.indexOf(pane.currentProfileId) : 0;
  const nextProfileId = currentIdx >= 0 && memberOrder.length > currentIdx + 1 ? memberOrder[currentIdx + 1] : undefined;
  const canNextTier = editable && !!pane.role && pane.state.kind !== "closed" && (offersAction(pane.state, "nextLevel") || !!nextProfileId);

  const reports = entries.filter(
    (entry): entry is ConversationEntry & { content: Extract<ConversationEntry["content"], { kind: "roleReport" }> } =>
      entry.content.kind === "roleReport" && entry.content.paneId === pane.id,
  );
  const branch = worktree?.deliveryBranches.find(b => b.branch.includes(pane.name) || b.branch.includes(pane.role?.agent ?? ""))
    ?? worktree?.deliveryBranches[0];

  async function runAction(work: () => Promise<void>) {
    if (busy) return;
    setBusy(true);
    setError("");
    try {
      await work();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  }

  function handleClosePane() {
    return runAction(() => closePane(client, pane, confirm, () => {
      onNotify(`Closed ${pane.name}`);
      onClose();
    }));
  }

  function handleChangeRole() {
    if (!nextRoleId) return;
    return runAction(() => changePaneRole(client, pane, nextRoleId, confirm, () => {
      setNextRoleId("");
      onNotify(`Changed role for ${pane.name}`);
    }));
  }

  return <RolePanel label={`Pane ${pane.name}`} config={config}
    title={<>
      <span className="role-avatar" aria-hidden="true">{roleShort(roleName)}</span>
      <strong className="mono">{pane.name}</strong>
      <StatusBadge pane={pane} />
      {pane.role && <ProfileSwitcher project={project} client={client} owner={pane.name} target={{ kind: "pane", paneId: pane.id }}
        machineId={pane.machineId} fallbackMachineId={worktree?.primaryMachineId} machines={snapshot.machines} profiles={allProfiles}
        current={pane.currentProfileId} manual={manual} disabled={!editable || pane.state.kind === "closed"} />}
    </>}
    tabs={<div className="seg-tabs" role="tablist" aria-label="Inspector tabs">
      <button type="button" role="tab" aria-selected={inspectorTab === "terminal"}
        className={inspectorTab === "terminal" ? "seg-tab active" : "seg-tab"} onClick={() => onInspectorTab("terminal")}>Terminal</button>
      <button type="button" role="tab" aria-selected={inspectorTab === "handoff"}
        className={inspectorTab === "handoff" ? "seg-tab active" : "seg-tab"} onClick={() => onInspectorTab("handoff")}>Handoff</button>
      <button type="button" role="tab" aria-selected={inspectorTab === "model"}
        className={inspectorTab === "model" ? "seg-tab active" : "seg-tab"} onClick={() => onInspectorTab("model")}>Model</button>
    </div>}
    actions={editable && worktree && roleId && <button type="button" className="btn btn-ghost btn-xs" disabled={busy}
      onClick={() => void runAction(async () => {
        await client.call("pane.create", { worktreeId: worktree.id, role: roleId, name: "", machineId: null });
        onNotify(`Spawned ${roleName} pane`);
      })}>+ Add</button>}>
    {dialog}
    <div className="terminal-wrap">
      <div className="terminal-meta-row">
        {inspectorTab === "terminal" && !archived && <span className="badge badge-green">Current / Live</span>}
        <ProfileModelSpec
          profileId={pane.currentProfileId}
          profiles={allProfiles}
          machines={snapshot.machines}
          controlMachineId={controlMachineId}
          fallbackMachineId={pane.machineId}
        />
        <div className="host-actions">
          {project && isGitProject(project, Boolean(worktree?.deliveryBranches.length)) && branch && <span className="badge mono">{branch.branch}</span>}
          {editable && offersAction(pane.state, "resume") && <button type="button" className="btn btn-xs" disabled={busy}
            onClick={() => void runAction(async () => { await client.call("pane.resume", { id: pane.id }); })}>Resume</button>}
          {editable && offersAction(pane.state, "relaunch") && <button type="button" className="btn btn-xs" disabled={busy}
            onClick={() => void runAction(async () => { await client.call("pane.relaunch", { id: pane.id }); })}>Relaunch</button>}
          {editable && manual && <button type="button" className="btn btn-xs" disabled={busy}
            onClick={() => void runAction(async () => { await client.call("pane.resumeAutomatic", { id: pane.id }); })}>Return to auto</button>}
          {editable && <button type="button" className="btn btn-ghost btn-xs" disabled={busy} onClick={() => void handleClosePane()}>Close</button>}
        </div>
      </div>

      {(note || switched || (pane.state.kind === "known" && pane.state.activity.kind === "blocked")) && <div className="dim-copy">
        {paneLabel(pane.state, allProfiles)}
        {manual && " · Manual"}
        {pane.state.kind === "known" && pane.state.activity.kind === "blocked" && pane.state.activity.message && ` · ${pane.state.activity.message}`}
        {pane.state.kind === "known" && quotaReset(pane.state.activity) && ` · ${quotaReset(pane.state.activity)}`}
        {switched && ` · ${switched}`}
        {note && ` · ${note}`}
      </div>}

      {editable && <PaneHandoff client={client} pane={pane} machines={snapshot.machines} onOpenTerminal={onOpenTerminal} />}
      {inspectorTab === "terminal" && <PaneSignIn pane={pane} client={client} snapshot={snapshot} onOpenTerminal={onOpenTerminal} />}
      {error && <p role="alert">{error}</p>}

      {inspectorTab === "terminal" && <div className="terminal-host-box">
        {terminals && pane.terminal && !archived
          ? <LivePaneScreen pane={pane} terminals={terminals} autoFocus={!savedScreen} concealed={!!savedScreen} />
          : !savedScreen && <pre className="terminal-fallback-pre">{pane.lastScreen || note || "Terminal output is unavailable."}</pre>}
        {savedScreen && <>
          <div className="saved-screen-status" role="status">Machine offline · Last saved terminal screen</div>
          <pre className="terminal-fallback-pre">{savedScreen}</pre>
        </>}
      </div>}

      {inspectorTab === "handoff" && <div className="standby-scroll">
        <div className="standby-card">
          <strong>{pane.name} Handoff &amp; Reports</strong>
          {reports.length === 0
            ? <div className="muted-copy">No handoff report recorded yet for {pane.name}.</div>
            : reports.map(report => <div key={report.id} className="muted-copy">
                <Markdown text={report.content.text} panes={activePanes} onOpenPane={onOpenTerminal} onOpenFileLink={onOpenFileLink} />
                {report.content.fileIds.length > 0 && <div className="dim-copy mono">{report.content.fileIds.join(", ")}</div>}
              </div>)}
        </div>

        {worktree && worktree.deliveryBranches.length > 0 && <div className="standby-card">
          <strong>Delivery PRs</strong>
          {worktree.deliveryBranches.map(pr => <div key={pr.prUrl} className="tier-row delivery-pr">
            <a href={pr.prUrl} className="mono">{pr.branch}</a>
            <span className="badge">{pr.state}</span>
            {pr.state === "open" && pr.ciStatus && <span
              className={`badge badge-${pr.ciStatus === "running" ? "blue" : pr.ciStatus === "failed" ? "red" : "green"}`}>
              CI {pr.ciStatus}
            </span>}
          </div>)}
        </div>}

        {pane.handoffHistory.length > 0 && <div className="standby-card">
          <strong>CLI Handoff History ({pane.handoffHistory.length})</strong>
          {pane.handoffHistory.map((item, idx) => <div key={idx} className="dim-copy mono">
            {item.cli} · {item.sessionId}
          </div>)}
        </div>}

        {archive && archive.summary.length > 0 && <div className="standby-card">
          <strong>Archived Summary</strong>
          {archive.summary.map((line, idx) => <div key={idx} className="muted-copy">{line}</div>)}
        </div>}

        {editable && pane.role && <div className="standby-card">
          <strong>Reassign role</strong>
          <div className="dispatch-row">
            <select className="input" data-menu-focus="reassign" aria-label={`Change role for ${pane.name}`} value={nextRoleId}
              onChange={event => setNextRoleId(event.currentTarget.value)}>
              <option value="">Select role...</option>
              {choices.filter(r => r.id !== pane.role?.roleId).map(r => <option key={r.id} value={r.id}>{r.config.name}</option>)}
            </select>
            <button type="button" className="btn btn-sm" disabled={busy || !nextRoleId} onClick={() => void handleChangeRole()}>Change role</button>
          </div>
        </div>}
      </div>}

      {inspectorTab === "model" && <div className="standby-scroll">
        <div className="standby-card">
          <strong>Active model for {pane.name}</strong>
          {editable && canRecover && <button type="button" className="btn btn-sm"
            onClick={() => focusOfflineMove(pane.id)}>View offline recovery</button>}
          <div className="tier-row">
            <ProfileModelSpec
              profileId={pane.currentProfileId}
              profiles={allProfiles}
              machines={snapshot.machines}
              controlMachineId={controlMachineId}
              fallbackMachineId={pane.machineId}
            />
            <span className="badge">{manual ? "Manual" : "Auto"}</span>
          </div>
          {nextProfileId && <div className="tier-row">
            <span className="dim-copy">Next tier</span>
            <ProfileModelSpec
              profileId={nextProfileId}
              profiles={allProfiles}
              machines={snapshot.machines}
              controlMachineId={controlMachineId}
              fallbackMachineId={pane.machineId}
            />
          </div>}
          <div className="form-actions">
            {canNextTier && <button
              type="button"
              className="btn btn-primary btn-sm"
              disabled={busy}
              onClick={() => void runAction(async () => {
                await client.call("pane.nextLevel", { id: pane.id });
                onNotify(`Switched ${pane.name} to next tier`);
              })}
            >Switch to next tier</button>}
            {editable && manual && <button type="button" className="btn btn-sm" disabled={busy}
              onClick={() => void runAction(async () => {
                await client.call("pane.resumeAutomatic", { id: pane.id });
                onNotify(`${pane.name} returned to automatic tier`);
              })}>Return to automatic</button>}
          </div>
          <div className="dim-copy">Frozen tier order applies to this running Worktree. Edit future defaults in Settings → Roles.</div>
        </div>

        {memberOrder.length > 0 && <div className="standby-card">
          <strong>Configured tier order</strong>
          <div className="tier-list">
            {memberOrder.map((profileId, idx) => <div className="tier-row" key={profileId}>
              <span className="dim-copy">Tier {idx + 1}</span>
              <ProfileModelSpec profileId={profileId} profiles={allProfiles} machines={snapshot.machines} controlMachineId={controlMachineId} fallbackMachineId={pane.machineId} />
              {profileId === pane.currentProfileId && <span className="badge badge-green">Active</span>}
            </div>)}
          </div>
        </div>}


      </div>}
    </div>
  </RolePanel>;
}

interface RolePanelConfig {
  toggle: ReactNode;
  drawer: ReactNode;
}

function RolePanel({ label, title, tabs, actions, config, children }: {
  label: string;
  title: ReactNode;
  tabs?: ReactNode;
  actions?: ReactNode;
  config?: RolePanelConfig;
  children: ReactNode;
}) {
  return <section className="stage-pane right-split" aria-label={label}>
    <div className="view-subbar">
      <div className="subbar-left">{title}</div>
      <div className="subbar-right">
        {tabs}
        {config?.toggle}
        {actions}
      </div>
    </div>
    <div className="role-panel-content">
      <div className="role-panel-surface" inert={Boolean(config?.drawer)}>{children}</div>
      {config?.drawer}
    </div>
  </section>;
}

function RoleGridSplitPane({
  project,
  client,
  snapshot,
  worktree,
  editable,
  role,
  roleId,
  config,
  panes,
  terminals,
  onFocusPane,
  pageIndex,
  onPage,
  onNotify,
}: {
  project?: Project;
  client: ControlClient;
  snapshot: Snapshot;
  worktree?: Worktree;
  editable: boolean;
  role?: Role;
  roleId: string;
  config: RolePanelConfig;
  panes: Pane[];
  terminals?: Terminals;
  onFocusPane(paneId: string): void;
  pageIndex: number;
  onPage(index: number): void;
  onNotify: Notify;
}) {
  const pageCount = Math.ceil(panes.length / 4);
  const page = Math.min(pageIndex, pageCount - 1);
  const firstTile = useRef<HTMLButtonElement>(null);
  useLayoutEffect(() => firstTile.current?.focus(), []);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const roleName = role?.config.name ?? roleId;
  const working = panes.filter(p => p.state.kind === "known" && p.state.activity.kind === "working").length;
  const done = panes.filter(p => p.state.kind === "known" && p.state.activity.kind === "done").length;

  async function spawnAnother() {
    if (!worktree || busy) return;
    setBusy(true);
    setError("");
    try {
      await client.call("pane.create", { worktreeId: worktree.id, role: roleId, name: "", machineId: null });
      onNotify(`Spawned ${roleName} pane`);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  }

  return <RolePanel label={`${roleName} Terminals Grid`} config={config}
    title={<>
      <strong>{roleName} Terminals ({panes.length})</strong>
      <span className="badge badge-blue">{working} working</span>
      <span className="badge badge-green">{done} done</span>
    </>}
    actions={editable && <button type="button" className="btn btn-ghost btn-xs" disabled={busy} onClick={() => void spawnAnother()}>+ Add</button>}>
    {error && <p role="alert" className="inline-alert">{error}</p>}

    <div className="grid-navigation">
      <span className="badge badge-green">Current / Live</span>
      {pageCount > 1 && <div role="group" aria-label="Terminal pages">
        <button type="button" className="btn btn-ghost btn-xs" disabled={page === 0}
          onClick={() => onPage(page - 1)}>Previous</button>
        <span aria-live="polite">Page {page + 1} of {pageCount}</span>
        <button type="button" className="btn btn-ghost btn-xs" disabled={page + 1 === pageCount}
          onClick={() => onPage(page + 1)}>Next</button>
      </div>}
    </div>
    <div className="mosaic-grid">
      {panes.slice(page * 4, page * 4 + 4).map((pane, index) => {
        const kind = pane.state.kind === "known" ? pane.state.activity.kind : "idle";
        return <div
          className="mosaic-tile"
          key={pane.id}
          onClick={() => onFocusPane(pane.id)}
        >
          <div className="mosaic-head">
            <span className="mosaic-head-left">
              <span className={`dot ${activityDot(kind)}`} aria-hidden="true" />
              <strong className="mono">{pane.name}</strong>
              <ProfileSwitcher project={project} client={client} owner={pane.name} target={{ kind: "pane", paneId: pane.id }}
                machineId={pane.machineId} fallbackMachineId={worktree?.primaryMachineId} machines={snapshot.machines}
                profiles={paneProfiles(worktree, snapshot.cliProfiles)} current={pane.currentProfileId} manual={!pane.automaticModel} disabled={!editable} />
            </span>
            <button
              ref={index === 0 ? firstTile : undefined}
              type="button"
              aria-label="Focus"
              className="btn btn-ghost btn-xs"
              onClick={event => {
                event.stopPropagation();
                onFocusPane(pane.id);
              }}
            ><span>Focus</span><Icon name="arrow-right" size={14} /></button>
          </div>
          <div className="mosaic-body">
            {terminals && pane.terminal
              ? <LivePaneScreen pane={pane} terminals={terminals} />
              : <pre className="terminal-fallback-pre">{pane.lastScreen || "Waiting for terminal..."}</pre>}
          </div>
        </div>;
      })}
    </div>
  </RolePanel>;
}

function IdleRoleSplitPane({
  client,
  snapshot,
  session,
  worktree,
  role,
  roleId,
  config,
  defaultModelId,
  project,
  onDefaultModelChange,
  onNotify,
}: {
  client: ControlClient;
  snapshot: Snapshot;
  session: Session;
  worktree?: Worktree;
  role?: Role;
  roleId: string;
  config: RolePanelConfig;
  defaultModelId?: string;
  project?: Project;
  onDefaultModelChange(profileId: string): void;
  onNotify: Notify;
}) {
  const controlMachineId = useControlMachineId(client);
  const [taskText, setTaskText] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const roleName = role?.config.name ?? roleId;
  const description = role?.config.instructions.split("\n").find(line => line.trim())?.replace(/^#+\s*/, "")
    || `Ready to take delegated tasks as ${roleName}`;
  const options = buildModelOptions(snapshot, controlMachineId, project?.config.primaryMachineId, project?.directoryKind);
  const profileIds = new Set(options.filter(option => !option.lockReason).map(option => option.id));
  const liveTeam = resolveSessionTeam(snapshot, session).team;
  const teamMember = liveTeam?.config.roles.find(m => m.roleId === roleId);
  const frozenMember = worktree?.frozenTeam.team.config.roles.find(m => m.roleId === roleId)
    ?? worktree?.addedRoles.find(a => a.role.id === roleId)?.member;
  const canUpdateLiveTeam = !worktree && !!teamMember;
  const selectedModel = canUpdateLiveTeam
    ? resolveProfileId([...(teamMember?.cliOrder ?? []), defaultModelId, options[0]?.id], profileIds)
    : resolveProfileId([defaultModelId, ...(frozenMember?.cliOrder ?? []), ...(teamMember?.cliOrder ?? []), options[0]?.id], profileIds);
  const taskOpen = !isSessionFrozen(session, worktree);
  const canSend = taskOpen && canDispatchToManager(session);
  const editable = !!worktree && taskOpen;

  async function updateModel(profileId: string) {
    onDefaultModelChange(profileId);
    if (!canUpdateLiveTeam || !liveTeam) {
      onNotify(`Updated default model for ${roleName}`);
      return;
    }
    setError("");
    try {
      const roles = liveTeam.config.roles.map(m => {
        if (m.roleId === roleId) {
          return { ...m, cliOrder: buildCliOrder(profileId, m.cliOrder, profileIds) };
        }
        const fallback = resolveProfileId([...m.cliOrder, profileId, options[0]?.id], profileIds);
        return fallback ? { ...m, cliOrder: buildCliOrder(fallback, m.cliOrder, profileIds) } : m;
      });
      await client.call("team.update", { id: liveTeam.id, config: { ...liveTeam.config, roles } });
      onNotify(`Updated ${roleName} model`);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  }

  async function dispatch(text: string) {
    const trimmed = text.trim();
    if (!canSend || !trimmed || busy) return;
    setBusy(true);
    setError("");
    try {
      await client.call("conversation.send", {
        sessionId: session.id,
        text: `Dispatch to ${roleName}: ${trimmed}`,
      });
      setTaskText("");
      onNotify(isManagerStarting(session) ? `Queued task for ${roleName}` : `Forwarded task to Manager for ${roleName}`);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  }

  async function spawnPane() {
    if (!worktree || busy) return;
    setBusy(true);
    setError("");
    try {
      await client.call("pane.create", { worktreeId: worktree.id, role: roleId, name: "", machineId: null });
      onNotify(`Spawned ${roleName} pane`);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  }

  return <RolePanel label={`${roleName} standby`} config={config}
    title={<>
      <span className="role-avatar" aria-hidden="true">{roleShort(roleName)}</span>
      <strong>{roleName}</strong>
      <span className="badge"><span className="dot-ring" />Idle · 0 active</span>
    </>}>
    <div className="standby-scroll">
      <div className="standby-card">
        <div>
          <strong>{roleName} is on call (no terminal running)</strong>
          <div className="muted-copy">{description}.{taskOpen && ` Dispatch a task below to ask Manager to spin up ${roleName}.`}</div>
        </div>

        <div className="field">
          <label>Default machine &amp; model</label>
          <ModelCombobox
            compact
            ariaLabel={`Default model for ${roleName}`}
            value={selectedModel}
            options={options}
            disabled={!taskOpen}
            onChange={id => void updateModel(id)}
          />
          {worktree && frozenMember && <span className="dim-copy">This Worktree keeps its frozen Team. Changes apply when you add this role to a project.</span>}
        </div>

        <form className="dispatch-form" onSubmit={event => {
          event.preventDefault();
          void dispatch(taskText);
        }}>
          <div className="dispatch-row">
            <input
              className="input"
              data-menu-focus="dispatch"
              value={taskText}
              disabled={!canSend || busy}
              placeholder={taskOpen ? `Dispatch a task to ${roleName}...` : "Dispatch paused"}
              aria-label={`Dispatch a task to ${roleName}`}
              onChange={event => setTaskText(event.currentTarget.value)}
            />
            <button type="submit" className="btn btn-primary btn-sm" disabled={!canSend || busy || !taskText.trim()}>
              {busy ? "Sending..." : "Dispatch"}
            </button>
          </div>
          {!canSend && <span className="dim-copy">{!taskOpen
            ? worktree?.archiveProgress.status === "blocked" ? "Archive paused — resolve the blocker in the conversation view." : "Archiving is in progress; task dispatch is paused."
            : "Manager must be active to forward a task."}</span>}
          {editable && <div className="form-actions">
            <button type="button" className="btn btn-sm" disabled={busy} onClick={() => void spawnPane()}>
              Spawn {roleName} pane directly
            </button>
          </div>}
        </form>

        {error && <p role="alert">{error}</p>}
      </div>
    </div>
  </RolePanel>;
}

export function canRenderSplitTarget(snapshot: Snapshot, session: Session, splitTarget: SplitTarget | null): boolean {
  if (!splitTarget) return false;
  if (splitTarget.kind === "terminal") {
    const owner = snapshot.managers.find(manager => manager.id === session.managerId);
    return snapshot.projects.some(project => project.id === owner?.projectId);
  }
  if (splitTarget.kind === "archive") return snapshot.archives.some(record => record.sessionId === session.id);
  if (session.phase === "archived" || splitTarget.kind !== "instance") return true;
  const info = sessionRolesAndPanes(snapshot, session);
  return Boolean(snapshot.panes.find(p => p.id === splitTarget.paneId) ?? info.activePanes[0]);
}

export function RightSplitPane({
  client,
  snapshot,
  session,
  project,
  worktree,
  entries,
  archive,
  terminals,
  projectTerminals,
  splitTarget,
  inspectorTab,
  onInspectorTab,
  onSelectSplit,
  onBrowserTab,
  onSendQuickPrompt,
  onEditRole,
  onClose,
  onViewBoardReplay,
  roleDefaultModels,
  onRoleDefaultModelChange,
  onNotify,
  boardDetail,
  onMention,
  onOpenFileLink,
  overlayCount = 0,
  isDraggingSplit = false,
}: {
  client: ControlClient;
  snapshot: Snapshot;
  session: Session;
  project?: Project;
  worktree?: Worktree;
  entries: ConversationEntry[];
  archive?: ArchiveRecord;
  terminals?: Terminals;
  projectTerminals: ProjectTerminalStore;
  splitTarget: SplitTarget;
  inspectorTab: InspectorTab;
  onInspectorTab(tab: InspectorTab): void;
  onSelectSplit(next: SplitTarget | null): void;
  onBrowserTab(tabId: string, url: string): void;
  onSendQuickPrompt?(text: string): Promise<void>;
  onEditRole(roleId: string): void;
  onClose(): void;
  onViewBoardReplay?(): void;
  roleDefaultModels: Record<string, string>;
  onRoleDefaultModelChange(roleId: string, profileId: string): void;
  onNotify: Notify;
  boardDetail?: BoardSessionDetail;
  onMention?(path: string): void;
  onOpenFileLink?: (link: ParsedFileLink) => void;
  overlayCount?: number;
  isDraggingSplit?: boolean;
}) {
  const controlMachineId = useControlMachineId(client);
  const info = sessionRolesAndPanes(snapshot, session);
  const usePool = session.phase !== "archived" && (splitTarget.kind === "instance" || splitTarget.kind === "role-grid");
  useLivePool(usePool ? terminals : undefined, worktree, snapshot.panes, snapshot.machines);

  const toggleRef = useRef<HTMLButtonElement>(null);
  if (splitTarget.kind === "archive") {
    return archive ? <ArchiveSplitPane key={session.id} client={client} session={session} record={archive}
      panes={snapshot.panes} machines={snapshot.machines} onViewBoardReplay={onViewBoardReplay} /> : null;
  }
  if (splitTarget.kind === "browser") {
    const item = boardDetail?.items.find(candidate => candidate.sessionId === session.id && candidate.itemId === splitTarget.itemId);
    return <BrowserSplitPane
      key={JSON.stringify([client.scope, session.id])}
      linkClient={isSessionFrozen(session, worktree) ? undefined : client}
      onSendQuickPrompt={onSendQuickPrompt}
      target={splitTarget}
      item={item}
      scope={client.scope}
      onActiveTab={onBrowserTab}
      overlayCount={overlayCount}
      isDraggingSplit={isDraggingSplit}
      onSelectTarget={next => onSelectSplit(next)}
    />;
  }
  if (splitTarget.kind === "explorer") {
    return <ExplorerPanel key={session.id} rpc={client} sessionId={session.id}
      machines={snapshot.machines} controlMachineId={controlMachineId}
      openRequest={splitTarget.request}
      onMention={onMention} onNotify={onNotify} />;
  }
  if (splitTarget.kind === "terminal") {
    return project ? <ProjectTerminalPanel key={project.id} project={project} session={session}
      snapshot={snapshot} store={projectTerminals} controlMachineId={controlMachineId} onNotify={onNotify} /> : null;
  }
  if (splitTarget.kind === "roles" || session.phase === "archived") {
    return <section className="stage-pane right-split sidebar-empty" aria-label="Roles panel">
      <h2>Roles</h2><p>{session.phase === "archived"
        ? "Roles are unavailable for archived sessions."
        : "There are no active or standby roles in this session."}</p>
    </section>;
  }
  const editable = !!worktree && !isSessionFrozen(session, worktree);
  const { configOpen = false } = splitTarget;
  const roleConfig = (roleId: string): RolePanelConfig => ({
    toggle: <button type="button" ref={toggleRef} className="btn btn-ghost btn-xs" aria-expanded={configOpen}
      onClick={() => onSelectSplit({ ...splitTarget, configOpen: !configOpen })}>Role config</button>,
    drawer: configOpen && <RoleConfigDrawer key={roleId}
      client={client} snapshot={snapshot} session={session} worktree={worktree} roleId={roleId}
      onClose={() => {
        onSelectSplit({ ...splitTarget, configOpen: false });
        toggleRef.current?.focus();
      }}
      onEditRole={onEditRole} onNotify={onNotify} />,
  });
  if (splitTarget.kind !== "instance") {
    const { roleId } = splitTarget;
    const role = info.roleMap.get(roleId);
    const panes = info.rolePanes.get(roleId) ?? [];
    const config = roleConfig(roleId);
    if (splitTarget.kind === "role-grid" && panes.length) {
      return <RoleGridSplitPane
        project={project}
        key={roleId}
        client={client}
        snapshot={snapshot}
        worktree={worktree}
        editable={editable}
        role={role}
        roleId={roleId}
        config={config}
        panes={panes}
        pageIndex={splitTarget.page ?? 0}
        onPage={page => onSelectSplit({ ...splitTarget, page })}
        terminals={terminals}
        onFocusPane={paneId => {
          onSelectSplit({ kind: "instance", paneId });
          onInspectorTab("terminal");
        }}
        onNotify={onNotify}
      />;
    }
    return <IdleRoleSplitPane
      key={roleId}
      client={client}
      snapshot={snapshot}
      session={session}
      worktree={worktree}
      role={role}
      roleId={roleId}
      config={config}
      project={project}
      defaultModelId={roleDefaultModels[roleId]}
      onDefaultModelChange={profileId => onRoleDefaultModelChange(roleId, profileId)}
      onNotify={onNotify}
    />;
  }

  const pane = snapshot.panes.find(p => p.id === splitTarget.paneId) ?? info.activePanes[0];
  if (!pane) return null;
  return <InstanceSplitPane
    key={pane.id}
    client={client}
    snapshot={snapshot}
    project={project}
    worktree={worktree}
    pane={pane}
    config={pane.role && worktree?.archiveProgress.status !== "completed"
      ? roleConfig(pane.role.roleId) : undefined}
    activePanes={info.activePanes}
    entries={entries}
    archive={archive}
    terminals={terminals}
    inspectorTab={inspectorTab}
    onInspectorTab={tab => {
      if (configOpen) onSelectSplit({ ...splitTarget, configOpen: false });
      onInspectorTab(tab);
    }}
    editable={editable}
    onOpenTerminal={target => {
      onSelectSplit({ kind: "instance", paneId: target.id });
      onInspectorTab("terminal");
      const terminal = terminals?.pool.terminal(target.id);
      if (terminal) terminals?.focus(terminal);
    }}
    onClose={onClose}
    onNotify={onNotify}
    onOpenFileLink={onOpenFileLink}
  />;
}
