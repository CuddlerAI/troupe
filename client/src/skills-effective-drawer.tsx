import { useCallback, useState, useSyncExternalStore } from "react";
import { createStore, type StoreApi } from "zustand/vanilla";
import type { ControlClient } from "./control-client";
import type {
  Cli,
  EffectiveSkillDeliveryMode,
  EffectiveSkillItem,
  EffectiveSkillResolution,
  EffectiveSkillSource,
  EffectiveSkillsParams,
  EffectiveSkillsResult,
  Snapshot,
} from "./generated/contract";
import { Icon } from "./icons";
import { useControlMachineId, useMachineLabel } from "./machine-label";
import { ModalDialog } from "./modal-dialog";

export interface EffectiveQueryState {
  key: string | null;
  loading: boolean;
  result: EffectiveSkillsResult | null;
  error: string | null;
}

const emptyQueryState: EffectiveQueryState = {
  key: null,
  loading: false,
  result: null,
  error: null,
};

function paramsKey(params: EffectiveSkillsParams | null): string | null {
  if (!params) return null;
  return JSON.stringify([
    params.machineId,
    params.cli,
    params.projectId ?? null,
    params.teamId ?? null,
    params.roleId ?? null,
    params.sessionId ?? null,
  ]);
}

class EffectiveQueryChannel {
  private readonly store: StoreApi<EffectiveQueryState>;
  private readonly client: ControlClient;
  private seq = 0;
  private activeKey: string | null = null;

  constructor(client: ControlClient) {
    this.client = client;
    this.store = createStore<EffectiveQueryState>(() => emptyQueryState);
  }

  getSnapshot = () => this.store.getState();

  subscribe(params: EffectiveSkillsParams | null, listener: () => void): () => void {
    const key = paramsKey(params);
    if (params && key && key !== this.activeKey) {
      this.fetch(params, key, false);
    } else if (!params) {
      const current = this.store.getState();
      if (this.activeKey !== null || current !== emptyQueryState) {
        this.activeKey = null;
        this.seq += 1;
        this.store.setState(emptyQueryState);
      }
    }
    const unsubscribe = this.store.subscribe(listener);
    return () => {
      unsubscribe();
      this.seq += 1;
      this.activeKey = null;
    };
  }

  refresh(params: EffectiveSkillsParams | null) {
    const key = paramsKey(params);
    if (!params || !key) return;
    this.fetch(params, key, true);
  }

  private fetch(params: EffectiveSkillsParams, key: string, forceRefresh: boolean) {
    this.activeKey = key;
    const token = ++this.seq;
    const prev = this.store.getState();
    this.store.setState({
      key,
      loading: true,
      result: prev.key === key ? prev.result : null,
      error: null,
    });
    const request: EffectiveSkillsParams = forceRefresh ? { ...params, refresh: true } : params;
    void this.client.call("skills.effective", request).then(
      result => {
        if (this.seq !== token) return;
        this.store.setState({ key, loading: false, result, error: null });
      },
      err => {
        if (this.seq !== token) return;
        this.store.setState({
          key,
          loading: false,
          result: prev.key === key ? prev.result : null,
          error: err instanceof Error ? err.message : String(err),
        });
      },
    );
  }
}

export function useEffectiveSkills(
  client: ControlClient,
  params: EffectiveSkillsParams | null,
): EffectiveQueryState & { refresh(): void } {
  const [channelState, setChannelState] = useState(() => ({
    client,
    channel: new EffectiveQueryChannel(client),
  }));
  let channel = channelState.channel;
  if (channelState.client !== client) {
    channel = new EffectiveQueryChannel(client);
    setChannelState({ client, channel });
  }
  const machineId = params?.machineId ?? "";
  const cli = params?.cli ?? null;
  const projectId = params?.projectId;
  const teamId = params?.teamId;
  const roleId = params?.roleId;
  const sessionId = params?.sessionId;
  const buildParams = useCallback((): EffectiveSkillsParams | null => {
    if (!machineId || !cli) return null;
    return {
      machineId,
      cli,
      ...(projectId ? { projectId } : {}),
      ...(teamId ? { teamId } : {}),
      ...(roleId ? { roleId } : {}),
      ...(sessionId ? { sessionId } : {}),
    };
  }, [machineId, cli, projectId, teamId, roleId, sessionId]);
  const subscribe = useCallback(
    (listener: () => void) => channel.subscribe(buildParams(), listener),
    [channel, buildParams],
  );
  const state = useSyncExternalStore(subscribe, channel.getSnapshot, channel.getSnapshot);
  const refresh = useCallback(() => channel.refresh(buildParams()), [channel, buildParams]);
  return { ...state, refresh };
}

export const deliveryLabels: Record<EffectiveSkillDeliveryMode, string> = {
  addDirCopy: "--add-dir copy",
  promptIndex: "Mounted copy + index",
  nativeGlobal: "User global",
  nativeProject: "Project repo",
  onDemandCli: "On-demand CLI",
};

export const sourceLabels: Record<EffectiveSkillSource, string> = {
  pack: "Troupe Pack",
  user: "User Global",
  project: "Project",
  builtInGuide: "Built-in Guide",
};

export function resolutionLabel(item: EffectiveSkillItem): string {
  switch (item.resolution) {
    case "active": return "Active";
    case "activeUserWins": return "User wins";
    case "renamedToTroupePrefix": return `Renamed: troupe:${item.name}`;
    case "overridesUser": return "Overrides user";
    case "coexistsWithUser": return "Coexists with user";
    case "outdated": return "Outdated";
    case "missing": return "Missing";
  }
}

export function resolutionBadgeClass(resolution: EffectiveSkillResolution): string {
  switch (resolution) {
    case "active": return "badge badge-green";
    case "activeUserWins": return "badge badge-cyan";
    case "renamedToTroupePrefix":
    case "overridesUser":
    case "coexistsWithUser":
    case "outdated":
      return "badge badge-amber";
    case "missing":
      return "badge badge-red";
  }
}

export function sourceBadgeClass(source: EffectiveSkillSource): string {
  switch (source) {
    case "pack": return "badge badge-blue";
    case "user": return "badge badge-violet";
    case "project": return "badge badge-cyan";
    case "builtInGuide": return "badge";
  }
}

function formatCachedAt(raw: string): string {
  const parsed = Date.parse(raw);
  if (Number.isNaN(parsed)) return raw;
  return new Date(parsed).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit", second: "2-digit" });
}

type SourceFilter = "all" | EffectiveSkillSource;

const clis: { value: Cli; label: string }[] = [
  { value: "claude", label: "Claude" },
  { value: "codex", label: "Codex" },
  { value: "agy", label: "Agy" },
];

export function EffectiveSkillsDrawer({
  client,
  snapshot,
  initialMachineId,
  onClose,
}: {
  client: ControlClient;
  snapshot: Snapshot;
  initialMachineId?: string;
  onClose(): void;
}) {
  const controlMachineId = useControlMachineId(client);
  const machineName = useMachineLabel(client, snapshot.machines);

  const machineOptions: { id: string; label: string; offline: boolean }[] = snapshot.machines.map(machine => ({
    id: machine.id,
    label: `${machineName(machine.id)}${machine.connection === "offline" ? " (offline)" : ""}`,
    offline: machine.connection === "offline",
  }));
  if (controlMachineId && !snapshot.machines.some(m => m.id === controlMachineId || `machine:${m.hcMachineId}` === controlMachineId)) {
    machineOptions.push({ id: controlMachineId, label: "Control plane", offline: false });
  }

  const defaultMachineId = (initialMachineId && machineOptions.some(m => m.id === initialMachineId))
    ? initialMachineId
    : machineOptions[0]?.id ?? "";

  const [machineId, setMachineId] = useState(defaultMachineId);
  const [cli, setCli] = useState<Cli>("claude");
  const [projectId, setProjectId] = useState("");
  const [roleScope, setRoleScope] = useState("");
  const [sourceFilter, setSourceFilter] = useState<SourceFilter>("all");
  const [showCodexPreview, setShowCodexPreview] = useState(false);

  const activeMachineId = machineOptions.some(m => m.id === machineId) ? machineId : (machineOptions[0]?.id ?? "");

  const scopeOptions: { value: string; label: string; teamId?: string; roleId?: string }[] = [
    { value: "", label: "All machine skills" },
    { value: "manager", label: "Manager (all machine skills)", roleId: "role:manager" },
  ];
  for (const team of snapshot.teams) {
    if (!team.projectId || (projectId && team.projectId !== projectId)) continue;
    for (const member of team.config.roles) {
      const role = snapshot.roles.find(r => r.id === member.roleId);
      const roleTitle = role?.config.name ?? member.roleId;
      scopeOptions.push({
        value: `${team.id}\n${member.roleId}`,
        label: `${team.config.name} · ${roleTitle}`,
        teamId: team.id,
        roleId: member.roleId,
      });
    }
  }
  const activeScope = scopeOptions.find(opt => opt.value === roleScope) ?? scopeOptions[0];

  const queryParams: EffectiveSkillsParams | null = activeMachineId ? {
    machineId: activeMachineId,
    cli,
    ...(projectId ? { projectId } : {}),
    ...(activeScope.teamId ? { teamId: activeScope.teamId } : {}),
    ...(activeScope.roleId ? { roleId: activeScope.roleId } : {}),
  } : null;

  const { loading, result, error, refresh } = useEffectiveSkills(client, queryParams);

  const allItems = result?.items ?? [];
  const counts: Record<SourceFilter, number> = {
    all: allItems.length,
    pack: allItems.filter(i => i.source === "pack").length,
    user: allItems.filter(i => i.source === "user").length,
    project: allItems.filter(i => i.source === "project").length,
    builtInGuide: allItems.filter(i => i.source === "builtInGuide").length,
  };
  const visibleItems = sourceFilter === "all" ? allItems : allItems.filter(i => i.source === sourceFilter);

  const codexIndex = result?.codexIndex ?? null;
  const budgetPct = codexIndex && codexIndex.budgetChars > 0
    ? Math.min(100, Math.round((codexIndex.usedChars / codexIndex.budgetChars) * 100))
    : 0;
  const budgetTone = !codexIndex
    ? "ok"
    : codexIndex.truncatedCount > 0
      ? "danger"
      : budgetPct >= 75
        ? "warn"
        : "ok";

  return <ModalDialog
    unstyled
    className="settings-drawer skills-effective-drawer"
    dismissOnBackdrop
    onDismiss={onClose}
    initialFocus=".settings-drawer-close"
    aria-label="Preview Effective Skills"
  >
    <div className="settings-drawer-head">
      <div className="settings-drawer-head-left">
        <span className="plugin-card-ico" aria-hidden="true"><Icon name="eye" size={16} /></span>
        <div className="skills-drawer-title-group">
          <strong className="settings-drawer-title">Preview Effective Skills</strong>
          <span className="settings-xs-copy">Merged Pack, user global, Project &amp; built-in guide layers</span>
        </div>
      </div>
      <button type="button" className="btn btn-ghost btn-sm settings-drawer-close" aria-label="Close drawer" onClick={onClose}>
        <Icon name="close" size={14} />
      </button>
    </div>

    <div className="settings-drawer-body">
      {machineOptions.length === 0 ? <div className="settings-surface-card">
        <div className="settings-row">
          <span className="dim-copy">Register a Machine first to preview effective skills.</span>
        </div>
      </div> : <>
        <div className="skills-eff-controls">
          <div className="skills-eff-row">
            <label className="skills-eff-field">
              <span>Machine</span>
              <select className="input" aria-label="Preview machine" value={activeMachineId} onChange={event => setMachineId(event.currentTarget.value)}>
                {machineOptions.map(opt => <option key={opt.id} value={opt.id}>{opt.label}</option>)}
              </select>
            </label>
            <div className="skills-eff-field">
              <span>CLI</span>
              <div className="settings-seg-tabs" role="tablist" aria-label="Preview CLI">
                {clis.map(item => <button
                  key={item.value}
                  type="button"
                  role="tab"
                  aria-selected={cli === item.value}
                  className={cli === item.value ? "settings-seg-tab active" : "settings-seg-tab"}
                  onClick={() => setCli(item.value)}
                >
                  {item.label}
                </button>)}
              </div>
            </div>
          </div>

          <div className="skills-eff-row">
            <label className="skills-eff-field">
              <span>Project (optional)</span>
              <select className="input" aria-label="Preview project" value={projectId} onChange={event => setProjectId(event.currentTarget.value)}>
                <option value="">None</option>
                {snapshot.projects.map(project => <option key={project.id} value={project.id}>{project.config.name}</option>)}
              </select>
            </label>
            <label className="skills-eff-field">
              <span>Team &amp; Role (optional)</span>
              <select className="input" aria-label="Preview team and role" value={activeScope.value} onChange={event => setRoleScope(event.currentTarget.value)}>
                {scopeOptions.map(opt => <option key={opt.value} value={opt.value}>{opt.label}</option>)}
              </select>
            </label>
          </div>

          <div className="skills-eff-meta-bar">
            <div className="skills-eff-meta-left">
              {result && <span className={result.frozen ? "badge badge-cyan" : "badge"}>
                {result.frozen ? "Frozen Worktree snapshot" : "Live configuration"}
              </span>}
              {result && <span className="settings-xs-copy">Scanned {formatCachedAt(result.cachedAt)}</span>}
              {loading && <span className="settings-xs-copy" role="status">Refreshing...</span>}
            </div>
            <button type="button" className="btn btn-sm" disabled={loading || !queryParams} onClick={refresh}>
              <Icon name="refresh" size={14} /> Refresh
            </button>
          </div>
        </div>

        {error && <div className="settings-banner settings-banner-amber" role="alert">
          <div className="settings-banner-left">
            <Icon name="warning" size={16} className="settings-banner-icon" />
            <div className="settings-banner-copy">
              <div className="settings-banner-title">Could not inspect effective skills</div>
              <div className="dim-copy">{error}</div>
            </div>
          </div>
        </div>}

        {result?.scanWarning && <div className="settings-banner settings-banner-amber" role="status">
          <div className="settings-banner-left">
            <Icon name="warning" size={16} className="settings-banner-icon" />
            <div className="settings-banner-copy">
              <div className="settings-banner-title">Partial scan</div>
              <div className="dim-copy">{result.scanWarning}</div>
            </div>
          </div>
        </div>}

        {codexIndex && <section className="skills-codex-budget settings-surface-card" aria-label="Codex prompt index budget">
          <div className="skills-codex-budget-head">
            <div className="skills-codex-budget-title">
              <strong>Codex Skill Index Budget</strong>
              <span className="badge badge-mono">{codexIndex.usedChars.toLocaleString()} / {codexIndex.budgetChars.toLocaleString()} chars</span>
            </div>
            <div className="skills-codex-budget-counts">
              <span className="badge">{codexIndex.autoCount} auto</span>
              <span className="badge">{codexIndex.manualCount} manual</span>
              {codexIndex.truncatedCount > 0 && <span className="badge badge-red">{codexIndex.truncatedCount} truncated</span>}
            </div>
          </div>
          <div className="skills-budget-track" aria-hidden="true">
            <div className={`skills-budget-fill tone-${budgetTone}`} style={{ width: `${budgetPct}%` }} />
          </div>
          <div className="skills-codex-budget-foot">
            <span className="settings-xs-copy">Exact prompt block appended to Codex developer instructions at launch.</span>
            {codexIndex.previewText && <button
              type="button"
              className="btn btn-ghost btn-xs"
              aria-expanded={showCodexPreview}
              onClick={() => setShowCodexPreview(prev => !prev)}
            >
              <Icon name={showCodexPreview ? "chevron-down" : "chevron-right"} size={14} />
              <span>{showCodexPreview ? "Hide prompt preview" : "Show prompt preview"}</span>
            </button>}
          </div>
          {showCodexPreview && codexIndex.previewText && <pre className="skills-codex-preview">{codexIndex.previewText}</pre>}
        </section>}

        <div className="skills-filter-pills" role="group" aria-label="Filter effective skills by source">
          {([
            ["all", "All"],
            ["pack", "Troupe Packs"],
            ["user", "User Global"],
            ["project", "Project"],
            ["builtInGuide", "Built-in Guides"],
          ] as [SourceFilter, string][]).map(([value, label]) => <button
            key={value}
            type="button"
            className={sourceFilter === value ? "skills-filter-pill active" : "skills-filter-pill"}
            aria-pressed={sourceFilter === value}
            onClick={() => setSourceFilter(value)}
          >
            {label} <span className="skills-filter-cnt">{counts[value]}</span>
          </button>)}
        </div>

        {loading && !result ? <div className="settings-surface-card">
          <div className="settings-row"><span className="dim-copy" role="status">Scanning effective skills...</span></div>
        </div> : visibleItems.length === 0 ? <div className="settings-surface-card">
          <div className="settings-row"><span className="dim-copy">No effective skills in this layer for the selected target.</span></div>
        </div> : <ul className="skills-eff-list" aria-label="Effective skills list">
          {visibleItems.map(item => {
            const scripts = item.scriptPaths ?? [];
            const execs = item.executablePaths ?? [];
            const refs = item.externalRefs ?? [];
            return <li key={`${item.source}:${item.packId ?? ""}:${item.name}:${item.sourceDetail}`} className="skills-eff-item settings-surface-card">
              <div className="skills-eff-item-head">
                <div className="skills-eff-item-title">
                  <strong className="mono">{item.name}</strong>
                  {item.manualOnly && <span className="badge">Manual only</span>}
                  <span className={sourceBadgeClass(item.source)}>{sourceLabels[item.source]}</span>
                  <span className="badge badge-mono">{deliveryLabels[item.deliveryMode]}</span>
                </div>
                <span className={resolutionBadgeClass(item.resolution)}>{resolutionLabel(item)}</span>
              </div>
              {item.description && <p className="skills-eff-item-desc">{item.description}</p>}
              <div className="skills-eff-item-meta">
                <span className="mono settings-xs-copy">{item.sourceDetail}</span>
                {scripts.length > 0 && <span className="badge badge-amber"><Icon name="code" size={14} /> {scripts.length} script{scripts.length === 1 ? "" : "s"}</span>}
                {execs.length > 0 && <span className="badge badge-red"><Icon name="shield" size={14} /> {execs.length} executable</span>}
                {refs.length > 0 && <span className="badge badge-amber"><Icon name="warning" size={14} /> {refs.length} external ref</span>}
              </div>
              {(item.note || item.conflictsWith) && <div className="skills-eff-item-note">
                {item.note && <span>{item.note}</span>}
                {item.conflictsWith && <span className="mono"> ({item.conflictsWith})</span>}
              </div>}
            </li>;
          })}
        </ul>}
      </>}
    </div>
  </ModalDialog>;
}
