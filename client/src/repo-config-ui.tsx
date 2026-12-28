import { useCallback, useRef, useState } from "react";
import { useStore } from "zustand";
import type { ControlClient } from "./control-client";
import type { Project, ProjectBoardState, ProjectCommandApproval, RepoConfigStatus as Comparison, Role } from "./generated/contract";
import { Icon } from "./icons";
import { RpcError } from "./rpc";
import { repoConfigPathWarnings, repoCredentialSource, repoPathGroups, type RepoConfigEdit, type RepoPathGroup, type RepoSetting } from "./repo-config";

export { repoConfigPathWarnings, repoRoleForMember, repoRoleSyntheticId } from "./repo-config";

export function shortFingerprint(fingerprint: string) {
  return fingerprint.length > 12 ? `${fingerprint.slice(0, 12)}…` : fingerprint;
}

function approvalLabel(approval: ProjectCommandApproval) {
  return approval.kind === "prepare" ? "prepareCommand" : "cleanupCommand";
}

export function RepoCommandApprovals({
  client,
  project,
  onProject,
  compact = false,
}: {
  client: ControlClient;
  project: Project;
  onProject?(project: Project): void;
  compact?: boolean;
}) {
  const approvals = (project.commandApprovals ?? []).filter(item => item.status !== "approved");
  const [working, setWorking] = useState<string | null>(null);
  const [error, setError] = useState("");
  const rootRef = useRef<HTMLElement | null>(null);
  const projectIdRef = useRef(project.id);
  projectIdRef.current = project.id;
  const active = (projectId: string) => projectIdRef.current === projectId && rootRef.current?.isConnected === true;
  if (approvals.length === 0) return null;

  async function decide(approval: ProjectCommandApproval, approve: boolean) {
    if (working) return;
    const projectId = project.id;
    setWorking(`${approval.kind}:${approve}`);
    setError("");
    try {
      const updated = await client.call("project.decideCommandApproval", {
        projectId: project.id,
        kind: approval.kind,
        fingerprint: approval.fingerprint,
        approve,
      });
      if (active(projectId)) onProject?.(updated);
    } catch (err) {
      if (active(projectId)) {
        setError(err instanceof RpcError && err.code === 1008
          ? "This command changed on the repository. Reload .troupe/ before deciding."
          : err instanceof Error ? err.message : String(err));
      }
    } finally {
      if (active(projectId)) setWorking(null);
    }
  }

  return <section ref={node => { rootRef.current = node; }} className={`repo-command-approvals${compact ? " compact" : ""}`} aria-label="Repository command approvals">
    <div className="repo-command-approvals-head">
      <div>
        <strong>Repository command approval</strong>
        <span className="dim-copy">Commands from <code>.troupe/project.json</code> stay blocked until approved locally.</span>
      </div>
      <Icon name="shield" size={16} />
    </div>
    {error && <div className="repo-config-inline-error" role="alert">{error}</div>}
    {approvals.map(approval => <div className={`repo-command-approval ${approval.status.toLowerCase()}`} key={approval.kind}>
      <div className="repo-command-approval-copy">
        <div className="repo-command-approval-title">
          <strong>{approvalLabel(approval)}</strong>
          <span className={`badge ${approval.status === "rejected" ? "badge-red" : "badge-amber"}`}>{approval.status}</span>
        </div>
        <code>{approval.commandPreview}</code>
        <span className="dim-copy mono">SHA-256 {shortFingerprint(approval.fingerprint)}</span>
      </div>
      <div className="repo-command-approval-actions">
        <button type="button" className="btn btn-xs btn-primary" disabled={working !== null}
          onClick={() => void decide(approval, true)}>{working === `${approval.kind}:true` ? "Approving..." : "Approve locally"}</button>
        <button type="button" className="btn btn-xs" disabled={working !== null}
          onClick={() => void decide(approval, false)}>{working === `${approval.kind}:false` ? "Rejecting..." : "Reject"}</button>
      </div>
    </div>)}
  </section>;
}

function primaryRepoPath({ primaryMachineId, repositories }: Project["config"]) {
  return repositories.find(repo => repo.machineId === primaryMachineId)?.path;
}

function normalizedRepoPath(project: Project) {
  const path = primaryRepoPath(project.config)?.trim();
  if (!path) return;
  const parts: string[] = [];
  for (const part of path.split("/")) {
    if (!part || part === ".") continue;
    if (part === ".." && parts.length && parts.at(-1) !== "..") parts.pop();
    else if (part !== ".." || !path.startsWith("/") || parts.length) parts.push(part);
  }
  return (path.startsWith("/") ? "/" : "") + parts.join("/");
}

interface ConfigTask {
  key: string;
  branch: string;
  ready: boolean;
  busy: boolean;
  missingManager: boolean;
  start(action: "init" | "update", button: HTMLButtonElement): void;
}

function ConfigComparison({ client, project, task, onExisting }: {
  client: ControlClient;
  project: Project;
  task: ConfigTask;
  onExisting?(): void;
}) {
  const [status, setStatus] = useState<Comparison>();
  const [refresh, setRefresh] = useState(0);
  const { id, config } = project;
  const path = primaryRepoPath(config);
  const machineId = config.primaryMachineId;
  const check = useCallback((node: HTMLDivElement | null) => {
    if (!node || !task.ready) return;
    let active = true;
    async function compare() {
      if (onExisting && path) {
        const probe = await client.call("project.probeDirectory", { machineId, path });
        if (!active) return;
        if (probe.hasDotTroupe) return onExisting();
      }
      const result = await client.call("project.repoConfigStatus", { projectId: id });
      if (!active) return;
      if (onExisting && (result.state === "same" || result.state === "changed")) return onExisting();
      setStatus(result);
    }
    void compare().catch(() => {
      if (active) setStatus({ state: "unavailable", changedFiles: 0 });
    });
    return () => { active = false; };
  }, [client, id, machineId, path, task.ready, onExisting]);

  const action = onExisting && status?.state === "missing" ? "init"
    : !onExisting && status?.state === "changed" ? "update" : undefined;
  const target = task.branch;
  return <div className="repo-migration-row repo-config-comparison">
    <div key={refresh} ref={check} className="repo-config-migration-copy" role="status">
      {!status && <span>Checking .troupe/ against {target}…</span>}
      {action === "init" && <strong>Share this Project’s configuration</strong>}
      {action === "update" && status && <strong>{status.changedFiles} {status.changedFiles === 1 ? "file differs" : "files differ"} from {target}</strong>}
      {action && <span>{task.missingManager ? action === "init"
        ? "Set up the Project’s first Manager and its default Team to initialize .troupe/."
        : "Configure a Manager and Team to start this task."
        : "Start a Manager task to scan the files and open a pull request for you to merge."}</span>}
      {status?.state === "same" && <span>Matches {target}</span>}
      {status?.state === "available" && <span>Sync {target} to use its existing .troupe/ configuration, then refresh.</span>}
      {status?.state === "missing" && !onExisting && <span>Local .troupe/ is missing. Restore the files and refresh.</span>}
      {status?.state === "invalid" && <span>Check .troupe/ for invalid settings or credentials. Fix the files and refresh.</span>}
      {status?.state === "unavailable" && <span>Could not compare .troupe/ with {target}. Check the repository connection and refresh.</span>}
    </div>
    <div className="repo-migration-actions">
      <button type="button" className="btn btn-ghost btn-xs" disabled={!status || task.busy}
        title="Refresh .troupe/ comparison" aria-label="Refresh .troupe/ comparison"
        onClick={() => { setStatus(undefined); setRefresh(value => value + 1); }}>
        <Icon name="refresh" size={14} />
      </button>
      {action && <button type="button" className="btn btn-sm btn-primary" disabled={task.busy || task.missingManager}
        onClick={event => task.start(action, event.currentTarget)}>
        {action === "init" ? "Initialize .troupe/" : "Update .troupe/"}
      </button>}
    </div>
  </div>;
}

interface StatusProps {
  client: ControlClient;
  project: Project;
  onProject?(project: Project): void;
  compact?: boolean;
  board?: ProjectBoardState;
  task?: ConfigTask;
}

export function RepoConfigStatus(props: StatusProps) {
  return props.project.repoConfigMode === "repo" ? <BoundStatus key={props.project.id} {...props} /> : null;
}

function BoundStatus({ client, project, onProject, compact, board, task }: StatusProps) {
  const [action, setAction] = useState<"reload" | "detach" | "confirm" | null>(null);
  const [error, setError] = useState("");
  const root = useRef<HTMLDivElement>(null);
  const projects = useStore(client.store, state => state.snapshot.projects);
  const path = normalizedRepoPath(project);
  const shared = !project.closed && path ? 1 + projects.filter(other =>
    other.id !== project.id && !other.closed && other.repoConfigMode === "repo" &&
    other.config.primaryMachineId === project.config.primaryMachineId && normalizedRepoPath(other) === path
  ).length : 0;
  const manager = board?.managers.find(item => item.projectId === project.id);
  const teamId = manager?.config.defaultTeamId;
  const layer3 = (board?.teams ?? []).filter(team => team.id === teamId).flatMap(team => team.config.roles)
    .filter(member => member.overrides.trim()).length;
  const fileCount = 1
    + Number(Boolean(project.config.rules?.trim()))
    + Number(Boolean(manager && (manager.config.scope.trim() || manager.config.handbook.trim())))
    + layer3
    + Number(Boolean(board && (board.customWidgets.length > 0 || board.widgets.some(widget => widget.id.startsWith("custom:")))));

  const inFlight = useRef(false);
  const busy = action === "reload" || action === "detach";
  async function run(next: "reload" | "detach") {
    if (inFlight.current) return;
    inFlight.current = true;
    setAction(next);
    setError("");
    try {
      const method = next === "detach" ? "project.detachRepoConfig" : "project.reloadRepoConfig";
      const updated = await client.call(method, { projectId: project.id });
      if (root.current?.isConnected) onProject?.(updated);
    } catch (err) {
      if (root.current?.isConnected) setError(err instanceof Error ? err.message : String(err));
    } finally {
      inFlight.current = false;
      if (root.current?.isConnected) setAction(null);
    }
  }

  return <div ref={root} className={compact ? "repo-config-status compact" : "repo-config-status"}>
    <div className="repo-config-status-main">
      <span className="badge badge-cyan"><Icon name="folder" size={14} /> .troupe/</span>
      <span className="dim-copy">{fileCount} {fileCount === 1 ? "file" : "files"} active</span>
      {project.repoConfigBranchMismatch && <span className="badge badge-amber">Branch differs</span>}
    </div>
    {action === "confirm" || action === "detach" ? <>
      <span className="repo-config-status-note">
        Keep a local copy of the saved configuration. This will not modify or delete any repository .troupe/ files.
        {Boolean(project.commandApprovals?.length) && " Repository commands will run as local commands without approval."}
      </span>
      <div className="repo-migration-actions">
        <button type="button" className="btn btn-xs" disabled={busy} onClick={() => setAction(null)}>Cancel</button>
        <button type="button" className="btn btn-xs btn-primary" disabled={busy} onClick={() => void run("detach")}>
          {busy ? "Detaching..." : "Confirm detach"}
        </button>
      </div>
    </> : <div className="repo-migration-actions">
      <button type="button" className="btn btn-xs" disabled={busy || task?.busy} title="Reload local .troupe/ files into this Project" onClick={() => void run("reload")}>
        <Icon name="refresh" size={14} />{busy ? "Reloading..." : "Reload .troupe/"}
      </button>
      <button type="button" className="btn btn-xs" disabled={busy || task?.busy} onClick={() => { setError(""); setAction("confirm"); }}>Detach to local</button>
    </div>}
    {task && !action && <ConfigComparison key={task.key} client={client} project={project} task={task} />}
    {shared >= 2 && <span className="repo-config-status-note">
      {shared} Projects share this .troupe/. Changes to rules, roles and board settings affect all of them. Project names and integration branches stay independent.
    </span>}
    {!compact && project.repoConfigBranchMismatch && <span className="repo-config-status-note">The repository branch differs from this Project’s integration branch. Local debugging remains available.</span>}
    {error && <span className="repo-config-inline-error" role="alert">{error}</span>}
  </div>;
}

const scanSteps = ["Project settings & commands", "Project rules", "Role rules", "Board layout & widgets"];
const stepMs = 200;

type MigrationState =
  | { phase: "idle" }
  | { phase: "existing" | "attaching"; message?: string }
  | { phase: "scanning" | "writing"; step: number }
  | { phase: "confirm"; groups: RepoPathGroup[] }
  | { phase: "blocked"; setting: RepoSetting }
  | { phase: "error"; message: string };

interface MigrationProps {
  client: ControlClient;
  project: Project;
  roles?: Role[];
  onPending?(project: Project | null): void;
  onProject?(project: Project): void;
  onEdit?(edit: RepoConfigEdit): void;
  onError?(message: string): void;
  task?: ConfigTask;
}

export function RepoConfigMigration(props: MigrationProps) {
  const { id, config, repoConfigMode } = props.project;
  const key = JSON.stringify([id, config.primaryMachineId, primaryRepoPath(config)]);
  return repoConfigMode === "repo" ? null : <MigrationBanner key={key} {...props} />;
}

function MigrationBanner({ client, project, roles = [], onPending, onProject, onEdit, onError, task }: MigrationProps) {
  const [state, setState] = useState<MigrationState>({ phase: "idle" });
  const cancelScan = useRef<(() => void) | null>(null);
  const root = useRef<HTMLElement | null>(null);
  const path = primaryRepoPath(project.config);
  const machineId = project.config.primaryMachineId;
  const git = !!task;
  const showExisting = useCallback(() => setState({ phase: "existing" }), []);
  const attach = useCallback((node: HTMLElement | null) => {
    if (!node) return;
    root.current = node;
    let active = true;
    if (path && !git) {
      void client.call("project.probeDirectory", { machineId, path }).then(result => {
        if (active && result.hasDotTroupe) {
          setState(current => current.phase === "idle" ? { phase: "existing" } : current);
        }
      }, () => {});
    }
    return () => {
      active = false;
      root.current = null;
      cancelScan.current?.();
      cancelScan.current = null;
    };
  }, [client, machineId, path, git]);

  async function useExisting() {
    if (!root.current?.isConnected || cancelScan.current) return;
    onPending?.(project);
    cancelScan.current = () => onPending?.(null);
    setState({ phase: "attaching" });
    try {
      const updated = await client.call("project.attachRepoConfig", { projectId: project.id });
      if (root.current?.isConnected) onProject?.(updated);
    } catch (err) {
      if (!root.current?.isConnected) return;
      const message = err instanceof Error ? err.message : String(err);
      setState({ phase: "existing", message });
      onError?.(message);
    } finally {
      cancelScan.current?.();
      cancelScan.current = null;
    }
  }

  async function initialize(write = false) {
    if (!root.current?.isConnected || cancelScan.current) return;
    if (client.store.getState().snapshot.projects.find(item => item.id === project.id)?.repoConfigMode === "repo") return;
    onPending?.(project);
    setState({ phase: write ? "writing" : "scanning", step: 0 });
    const minimum = new Promise<void>(resolve => {
      const timers: ReturnType<typeof setTimeout>[] = [];
      if (!write) {
        for (let step = 1; step < scanSteps.length; step++) {
          timers.push(setTimeout(() => setState({ phase: "scanning", step }), step * stepMs));
        }
      }
      timers.push(setTimeout(resolve, write ? stepMs : scanSteps.length * stepMs));
      cancelScan.current = () => {
        timers.forEach(clearTimeout);
        resolve();
        onPending?.(null);
      };
    });
    const request = client.call("project.initRepoConfig", {
      projectId: project.id,
      ...(write ? { confirmRepoConfigPaths: true } : {}),
    }).then(updated => ({ updated }), (err: unknown) => ({ err }));
    const [result] = await Promise.all([request, minimum]);
    if (!root.current?.isConnected) return;
    cancelScan.current = null;
    onPending?.(null);
    if ("updated" in result) {
      setState({ phase: "idle" });
      onProject?.(result.updated);
      return;
    }
    const { err } = result;
    const message = err instanceof Error ? err.message : String(err);
    const data = err instanceof RpcError ? err.data : null;
    if ((data && typeof data === "object" && "hasDotTroupe" in data && data.hasDotTroupe === true)
      || /\.troupe.*already exists/i.test(message)) {
      setState({ phase: "existing" });
      return;
    }
    const warnings = repoConfigPathWarnings(err);
    const groups = warnings && repoPathGroups(warnings, roles);
    const setting = repoCredentialSource(message, roles);
    if (setting) setState({ phase: "blocked", setting });
    else if (groups) setState({ phase: "confirm", groups });
    else {
      setState({ phase: "error", message });
      if (!warnings) onError?.(message);
    }
  }

  function edit(setting: RepoSetting) {
    onEdit?.({ setting, onSaved: () => void initialize() });
  }

  const { phase } = state;
  const busy = phase === "scanning" || phase === "writing";
  const progress = phase === "scanning" ? Math.round(100 * (state.step + 1) / scanSteps.length) : 100;
  const existing = phase === "existing" || phase === "attaching";
  const failed = phase === "blocked" || phase === "error" || (existing && Boolean(state.message));
  if (task && !existing) return <section ref={attach} className="repo-config-migration" aria-label="Initialize repository configuration">
    <ConfigComparison key={task.key} client={client} project={project} task={task} onExisting={showExisting} />
  </section>;
  return <section ref={attach} className="repo-config-migration" data-phase={phase} aria-label={existing ? "Use existing repository configuration" : "Initialize repository configuration"}>
    <div className="repo-migration-row">
      <Icon name={busy ? "spinner" : failed ? "alert-circle" : phase === "confirm" ? "check-circle" : "folder"}
        size={18} className={busy ? "home-save-spinner" : undefined} />
      <div className="repo-config-migration-copy" role={failed ? "alert" : "status"}>
        {existing && <>
          <strong>Use the configuration already in this repository</strong>
          <span>Adopt shared rules, roles, commands and board settings. Keep this Project’s name and integration branch.</span>
          {state.message && <span className="repo-config-inline-error">{state.message}</span>}
        </>}
        {phase === "idle" && <>
          <strong>Keep this Project configuration in the repository</strong>
          <span>Initialize <code>.troupe/</code> to share rules, Roles and board layout without committing or pushing automatically.</span>
        </>}
        {busy && <>
          <strong>Preparing <code>.troupe/</code> <span>{phase === "writing" ? "Writing .troupe/ files..." : `Checking ${scanSteps[state.step]}`}</span></strong>
          <span>{phase === "writing" ? "Writing settings without committing or pushing." : `Checking for secrets and personal folders (${state.step + 1}/${scanSteps.length})`}</span>
        </>}
        {phase === "confirm" && <>
          <strong>Scan complete <span className="badge badge-green">No secrets found</span></strong>
          <span>These paths point to folders on this computer and may break on other machines. Edit them before sharing, or write now and clean up before committing.</span>
        </>}
        {phase === "blocked" && <>
          <strong>Cannot share yet <span className="badge badge-red">Secret detected</span></strong>
          <span>Remove credentials from <b>{state.setting.name}</b> ({state.setting.location}) before sharing. Nothing was written.</span>
        </>}
        {phase === "error" && <><strong>Could not initialize .troupe/</strong><span>{state.message}</span></>}
      </div>
      {existing ? <button type="button" className="btn btn-sm btn-primary" disabled={phase === "attaching"} onClick={() => void useExisting()}>
        {phase === "attaching" ? "Attaching..." : "Use existing .troupe/"}
      </button> : busy ? <span className="badge badge-blue mono">{phase === "writing" ? "Writing" : `${progress}%`}</span> :
        <div className="repo-migration-actions">
          {phase !== "idle" && <button type="button" className="btn btn-sm btn-ghost" onClick={() => setState({ phase: "idle" })}>Cancel</button>}
          {phase === "blocked" ? <button type="button" className="btn btn-sm btn-primary" onClick={() => edit(state.setting)}>
            <Icon name="edit" size={14} />Edit {state.setting.name}
          </button> : <button type="button" className="btn btn-sm btn-primary" onClick={() => void initialize(phase === "confirm")}>
            {phase === "confirm" ? "Write anyway" : phase === "error" ? "Retry" : "Initialize .troupe/"}
          </button>}
        </div>}
    </div>
    {busy && <div className="repo-scan-progress" style={{ width: `${progress}%` }} />}
    {phase === "confirm" && <PersonalPaths groups={state.groups} edit={edit} />}
  </section>;
}

function PersonalPaths({ groups, edit }: {
  groups: RepoPathGroup[];
  edit(setting: RepoSetting): void;
}) {
  const [open, setOpen] = useState(false);
  const count = groups.reduce((sum, group) => sum + group.paths.length, 0);
  return <>
    <div className="repo-path-summary">
      <span><Icon name="warning" size={14} />{count} personal folder {count === 1 ? "path" : "paths"} found</span>
      {groups.map(({ file, setting, paths }) => <button type="button" className="btn btn-xs" key={file} onClick={() => edit(setting)}>
        <Icon name="edit" size={14} />{setting.name} ({paths.length})
      </button>)}
      <button type="button" className="btn btn-xs btn-ghost" aria-expanded={open} onClick={() => setOpen(!open)}>
        {open ? "Hide details" : "Show paths"}<Icon name={open ? "chevron-up" : "chevron-down"} size={14} />
      </button>
    </div>
    {open && <div className="repo-path-details">
      {groups.map(({ file, setting, paths }) => <div className="repo-path-group" key={file}>
        <div><strong>{setting.name}</strong><span>{setting.location}</span>
          {paths.map(path => <code key={path}>{path}</code>)}
        </div>
        <button type="button" className="btn btn-xs" aria-label={`Edit ${setting.name}`} onClick={() => edit(setting)}><Icon name="edit" size={14} />Edit</button>
      </div>)}
      <span>Use relative paths or <code>$HOME</code>, then save to scan again automatically.</span>
    </div>}
  </>;
}

export function RepoRoleResolution({
  client,
  project,
  role,
  catalog,
  onProject,
}: {
  client: ControlClient;
  project: Project;
  role: NonNullable<Project["repoRoles"]>[number];
  catalog: Role[];
  onProject?(project: Project): void;
}) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [roleId, setRoleId] = useState("");
  const rootRef = useRef<HTMLElement | null>(null);
  const identityRef = useRef({ projectId: project.id, role: role.role });
  identityRef.current = { projectId: project.id, role: role.role };
  const active = (projectId: string, roleSlug: string) => identityRef.current.projectId === projectId
    && identityRef.current.role === roleSlug && rootRef.current?.isConnected === true;
  const globals = catalog.filter(item => item.id !== role.roleId);
  async function resolve(action: "createGlobal" | "bindExisting" | "projectOnly") {
    if (busy || (action === "bindExisting" && !roleId)) return;
    const projectId = project.id;
    const roleSlug = role.role;
    setBusy(true);
    setError("");
    try {
      const updated = await client.call("project.resolveRepoRole", {
        projectId: project.id,
        role: role.role,
        action,
        ...(action === "bindExisting" ? { roleId } : {}),
      });
      if (active(projectId, roleSlug)) onProject?.(updated);
    } catch (err) {
      if (active(projectId, roleSlug)) {
        setError(err instanceof Error ? err.message : String(err));
      }
    } finally {
      if (active(projectId, roleSlug)) setBusy(false);
    }
  }
  const unresolved = role.status === "unresolved";
  if (!unresolved && role.status !== "projectOnly") return null;
  return <section ref={node => { rootRef.current = node; }} className="repo-role-resolution" aria-label={`${role.name ?? role.role} role resolution`}>
    <div className="repo-role-resolution-head">
      <div>
        <strong>{unresolved ? "No global role" : "Project-only role"}</strong>
        <span className="dim-copy">{role.name ?? role.role} · {role.writesCode ? "Code access" : "Read-only"}</span>
      </div>
      <span className={`badge ${unresolved ? "badge-amber" : "badge-cyan"}`}>{unresolved ? "No global" : "Project-only"}</span>
    </div>
    <div className="repo-role-resolution-actions">
      <button type="button" className="btn btn-xs btn-primary" disabled={busy || !unresolved && role.status !== "projectOnly"}
        onClick={() => void resolve("createGlobal")}>{busy ? "Working..." : unresolved ? "Create global role" : "Promote to Global"}</button>
      {unresolved && <>
        <select className="input input-sm" aria-label="Existing global role" value={roleId} disabled={busy}
          onChange={event => setRoleId(event.currentTarget.value)}>
          <option value="">Select existing role</option>
          {globals.map(item => <option value={item.id} key={item.id}>{item.config.name}</option>)}
        </select>
        <button type="button" className="btn btn-xs" disabled={busy || !roleId} onClick={() => void resolve("bindExisting")}>Bind existing</button>
        <button type="button" className="btn btn-xs" disabled={busy} onClick={() => void resolve("projectOnly")}>Run project-only</button>
      </>}
    </div>
    {error && <div className="repo-config-inline-error" role="alert">{error}</div>}
  </section>;
}
