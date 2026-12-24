import { useCallback, useRef, useState, useSyncExternalStore } from "react";
import { createStore, type StoreApi } from "zustand/vanilla";
import { useConfirmDialog } from "./confirm-dialog";
import type { ControlClient } from "./control-client";
import type {
  BuiltInGuide,
  Cli,
  ConversationContent,
  Machine,
  MachineProfile,
  PackSkill,
  Role,
  RpcApplicationError,
  SkillConflictInspectResult,
  SkillConflictResolveResult,
  SkillPack,
  SkillPackImport,
  SkillPackUpdatePreview,
  SkillSelection,
  SkillSync,
  Snapshot,
} from "./generated/contract";
import { Icon } from "./icons";
import { findMachine, useControlMachineId, useMachineLabel } from "./machine-label";
import { profileProblem } from "./machine-profile";
import { RpcError } from "./rpc";
import { EffectiveSkillsDrawer } from "./skills-effective-drawer";
import {
  BuiltInGuideModal,
  ConflictDialog,
  ImportSkillPackModal,
  MachineProfileModal,
  ResolveSkillConflictsModal,
  ReviewUpdateModal,
  SkillDetailModal,
  SkillSecurityBadges,
  blocked,
  canonicalSkillSource,
  conflictText,
  holderOf,
  packNameSuffix,
  pickable,
  sameSelection,
  selectionKey,
  selectionProblem,
  shortCommit,
  skillHasScripts,
  sourceLabel,
  syncLabels,
  toggled,
  unavailableLabels,
  type Outcome,
  type Retry,
  type SkillActions,
} from "./skills-modals";
import type { Notify } from "./toast-stack";

export type SkillsStep = "packs" | "profiles";
type PackFilter = "all" | "updates" | "scripts" | "conflicts";
type PackSkillSubFilter = "all" | "enabled" | "safe" | "scripts";

const MAX_PROFILE_SKILL_PREVIEW = 6;
type ImportModalDraft = {
  initialSource?: "git" | "directory";
  initialUrl?: string;
  initialName?: string;
};
type NameConflict = Extract<RpcApplicationError, { code: 1004 }>["data"];

const clis: Cli[] = ["claude", "codex", "agy"];
const roleHint = (count: number) => `${count ? `${count} selected` : "None selected — all skills synced on the machine are available"}.`;

export function countSkillEffectiveWarnings(snapshot: Snapshot): number {
  const seen = new Set<string>();
  for (const pack of snapshot.skillPacks) {
    for (const row of pack.installations) {
      if (row.status === "conflict") seen.add(`${row.machineId}\n${row.cli}\n${row.skill}`);
    }
  }
  return seen.size;
}

function packMatchesFilter(pack: SkillPack, filter: PackFilter, query: string): boolean {
  const term = query.trim().toLowerCase();
  if (term) {
    const src = sourceLabel(pack.config.source).toLowerCase();
    const hitPack = pack.config.name.toLowerCase().includes(term) || src.includes(term);
    const hitSkill = pack.skills.some(s =>
      s.name.toLowerCase().includes(term) || s.description.toLowerCase().includes(term) || s.path.toLowerCase().includes(term),
    );
    if (!hitPack && !hitSkill) return false;
  }
  if (filter === "updates") return !!pack.availableCommit;
  if (filter === "scripts") return pack.skills.some(skillHasScripts);
  if (filter === "conflicts") {
    return pack.skills.some(s => !!s.conflict) || pack.installations.some(i => i.status === "conflict");
  }
  return true;
}

function skillMatchesFilter(skill: PackSkill, pack: SkillPack, filter: PackFilter, query: string): boolean {
  const term = query.trim().toLowerCase();
  if (term) {
    const packHit = pack.config.name.toLowerCase().includes(term) || sourceLabel(pack.config.source).toLowerCase().includes(term);
    const skillHit = skill.name.toLowerCase().includes(term) || skill.description.toLowerCase().includes(term) || skill.path.toLowerCase().includes(term);
    if (!packHit && !skillHit) return false;
  }
  if (filter === "scripts") return skillHasScripts(skill);
  if (filter === "conflicts") {
    return !!skill.conflict || pack.installations.some(i => i.skill === skill.name && i.status === "conflict");
  }
  return true;
}

function Feedback({ origin, actions }: { origin: string; actions: SkillActions }) {
  const outcome = actions.outcome?.origin === origin && !actions.outcome.conflict ? actions.outcome : undefined;
  return outcome?.message ? <p role="status" className="settings-status-line">{outcome.message}</p> : null;
}

interface MachineRowSummary {
  machineId: string;
  machine?: Machine;
  skills: {
    skill: string;
    packId: string;
    packName: string;
    byCli: Partial<Record<Cli, SkillSync>>;
  }[];
  conflicts: number;
  usingLocal: number;
  outdated: number;
  missing: number;
}

function collectMachineSummaries(snapshot: Snapshot, controlMachineId: string | null): MachineRowSummary[] {
  const byMachine = new Map<string, Map<string, { packId: string; packName: string; byCli: Partial<Record<Cli, SkillSync>> }>>();
  const ensure = (id: string) => {
    let map = byMachine.get(id);
    if (!map) {
      map = new Map();
      byMachine.set(id, map);
    }
    return map;
  };
  for (const machine of snapshot.machines) ensure(machine.id);
  for (const pack of snapshot.skillPacks) {
    for (const row of pack.installations) {
      const target = findMachine(snapshot.machines, row.machineId);
      const key = target?.id ?? row.machineId;
      const skillsMap = ensure(key);
      const existing = skillsMap.get(row.skill) ?? { packId: pack.id, packName: pack.config.name, byCli: {} };
      existing.byCli[row.cli] = row.status;
      skillsMap.set(row.skill, existing);
    }
  }
  const order: string[] = snapshot.machines.map(m => m.id);
  const extras = [...byMachine.keys()].filter(id => !order.includes(id)).sort((a, b) => {
    if (a === controlMachineId) return -1;
    if (b === controlMachineId) return 1;
    return a.localeCompare(b);
  });
  return [...order, ...extras].map(machineId => {
    const machine = findMachine(snapshot.machines, machineId);
    const map = byMachine.get(machineId) ?? new Map();
    const skills = [...map.entries()]
      .sort(([a], [b]) => a.localeCompare(b))
      .map(([skill, info]) => ({ skill, packId: info.packId, packName: info.packName, byCli: info.byCli }));
    let conflicts = 0;
    let usingLocal = 0;
    let outdated = 0;
    let missing = 0;
    for (const item of skills) {
      const statuses = Object.values(item.byCli);
      if (statuses.includes("conflict")) conflicts += 1;
      else if (statuses.includes("usingLocal")) usingLocal += 1;
      else if (statuses.includes("outdated")) outdated += 1;
      else if (statuses.includes("missing")) missing += 1;
    }
    return { machineId, machine, skills, conflicts, usingLocal, outdated, missing };
  });
}

function ImportJobCard({
  job,
  highlighted,
  busy,
  onCancel,
  onRetry,
  onEditUrl,
  onDismiss,
}: {
  job: SkillPackImport;
  highlighted: boolean;
  busy: boolean;
  onCancel(): void;
  onRetry(): void;
  onEditUrl(): void;
  onDismiss(): void;
}) {
  if (job.stage === "failed") {
    return <article
      className={`skill-pack settings-surface-card skill-import-card skill-import-card-failed${highlighted ? " settings-card-highlight" : ""}`}
      aria-label={`Failed import ${job.name}`}
    >
      <div className="settings-card-head skill-pack-head">
        <div className="settings-card-head-left">
          <Icon name="alert-circle" size={14} className="skill-import-red-icon" />
          <strong className="skill-pack-name">{job.name}</strong>
          <span className="badge badge-red">Import failed</span>
        </div>
        <div className="settings-card-head-right">
          <button type="button" className="btn btn-primary btn-sm" disabled={busy} onClick={onRetry}>Retry</button>
          <button type="button" className="btn btn-sm" disabled={busy} onClick={onEditUrl}>Edit URL</button>
          <button type="button" className="btn btn-ghost btn-sm" disabled={busy} onClick={onDismiss}>Dismiss</button>
        </div>
      </div>
      <div className="skill-pack-subbar">
        <span className="skill-source mono">{sourceLabel(job.source)}</span>
      </div>
      <div className="skill-import-error-body" role="alert">
        <span>{job.error || "Import failed."}</span>
      </div>
    </article>;
  }

  const scanning = job.stage === "scanning";
  return <article
    className={`skill-pack settings-surface-card skill-import-card skill-import-card-active${highlighted ? " settings-card-highlight" : ""}`}
    aria-label={`Importing ${job.name}`}
  >
    <div className="skill-import-progress-bar" aria-hidden="true" />
    <div className="settings-card-head skill-pack-head">
      <div className="settings-card-head-left">
        <Icon name="spinner" size={14} className="skill-import-spin skill-import-blue-icon" />
        <strong className="skill-pack-name">{job.name}</strong>
        <span className="badge badge-blue">Importing...</span>
      </div>
      <div className="settings-card-head-right">
        <button type="button" className="btn btn-ghost btn-sm" disabled={busy} onClick={onCancel}>Cancel</button>
      </div>
    </div>
    <div className="skill-pack-subbar skill-import-subbar">
      <span className="skill-source mono">{sourceLabel(job.source)}</span>
      <span className="settings-xs-copy">You can keep editing other packs while this fetches.</span>
    </div>
    <div className="skill-importing-body" role="status" aria-live="polite">
      <div className="skill-importing-steps">
        <span className={`skill-importing-step ${scanning ? "done" : "active"}`}>
          <Icon name={scanning ? "check" : "dot"} size={14} />
          <span>1. Shallow clone (--depth=1)</span>
        </span>
        <span className={`skill-importing-step${scanning ? " active" : ""}`}>
          <Icon name={scanning ? "dot" : "circle-dashed"} size={14} />
          <span>2. Scan SKILL.md &amp; security audit</span>
        </span>
        <span className="skill-importing-step">
          <Icon name="circle-dashed" size={14} />
          <span>3. Pin commit &amp; expand</span>
        </span>
      </div>
      <span className="badge">Auto-expands on ready</span>
    </div>
  </article>;
}

function PackCard({
  pack,
  snapshot,
  actions,
  expanded,
  highlighted,
  justImported,
  filter,
  searchQuery,
  onToggleExpand,
  onClearJustImported,
  onReviewUpdate,
  onInspectSkill,
  onDeletePack,
}: {
  pack: SkillPack;
  snapshot: Snapshot;
  actions: SkillActions;
  expanded: boolean;
  highlighted: boolean;
  justImported: boolean;
  filter: PackFilter;
  searchQuery: string;
  onToggleExpand(): void;
  onClearJustImported(): void;
  onReviewUpdate(): void;
  onInspectSkill(skill: PackSkill): void;
  onDeletePack(): void;
}) {
  const [subFilter, setSubFilter] = useState<PackSkillSubFilter>("all");
  const [localSearch, setLocalSearch] = useState("");
  const [renaming, setRenaming] = useState(false);
  const [renameDraft, setRenameDraft] = useState(pack.config.name);

  const available = pack.availableCommit;
  const scriptCount = pack.skills.filter(s => (s.scriptPaths ?? []).length > 0).length;
  const execCount = pack.skills.reduce((sum, s) => sum + (s.executablePaths ?? []).length, 0);
  const refCount = pack.skills.reduce((sum, s) => sum + (s.externalRefs ?? []).length, 0);
  const safeSkills = pack.skills.filter(s => !s.conflict && !skillHasScripts(s));

  const localTerm = localSearch.trim().toLowerCase();
  const visibleSkills = pack.skills.filter(skill => {
    if (!skillMatchesFilter(skill, pack, filter, searchQuery)) return false;
    if (subFilter === "enabled" && !pack.config.enabledSkills.includes(skill.name)) return false;
    if (subFilter === "safe" && (skill.conflict || skillHasScripts(skill))) return false;
    if (subFilter === "scripts" && !skillHasScripts(skill)) return false;
    if (localTerm) {
      const hit = skill.name.toLowerCase().includes(localTerm)
        || skill.description.toLowerCase().includes(localTerm)
        || skill.path.toLowerCase().includes(localTerm);
      if (!hit) return false;
    }
    return true;
  });
  const teamsForSkill = (skillName: string) => snapshot.teams
    .filter(team => team.projectId && team.config.roles.some(role => role.skills.some(sel => sel.packId === pack.id && sel.skill === skillName)))
    .map(team => team.config.name);

  function commitRename() {
    const trimmed = renameDraft.trim();
    setRenaming(false);
    if (!trimmed || trimmed === pack.config.name) {
      setRenameDraft(pack.config.name);
      return;
    }
    void actions.save(pack.id, {
      id: pack.id,
      config: { ...pack.config, name: trimmed },
    });
  }

  return <article
    className={`skill-pack settings-surface-card${justImported ? " skill-pack-just-imported" : ""}${highlighted ? " settings-card-highlight" : ""}`}
    aria-label={`Skill Pack ${pack.config.name}`}
  >
    <div className="settings-card-head skill-pack-head">
      <div className="settings-card-head-left">
        {renaming ? (
          <input
            type="text"
            className="input skill-pack-rename-input"
            aria-label={`Rename ${pack.config.name}`}
            autoFocus
            value={renameDraft}
            onChange={event => setRenameDraft(event.currentTarget.value)}
            onBlur={commitRename}
            onKeyDown={event => {
              if (event.key === "Enter" && !event.nativeEvent.isComposing) {
                event.preventDefault();
                commitRename();
              } else if (event.key === "Escape") {
                event.preventDefault();
                setRenameDraft(pack.config.name);
                setRenaming(false);
              }
            }}
          />
        ) : (
          <button type="button" className="skill-pack-toggle" aria-expanded={expanded} onClick={onToggleExpand}>
            <Icon name={expanded ? "chevron-down" : "chevron-right"} size={14} />
            <Icon name="package" size={14} />
            <strong className="skill-pack-name">{pack.config.name}</strong>
          </button>
        )}
        <span className="badge">{pack.config.enabledSkills.length}/{pack.skills.length} enabled</span>
        <span className="badge badge-mono">@{shortCommit(pack.config.lockedCommit)}</span>
        {available
          ? <span className="badge badge-blue">Update @{shortCommit(available)}</span>
          : <span className="badge badge-green">Pinned</span>}
        {justImported && <span className="badge badge-green">Just imported · Select skills below</span>}
      </div>
      <div className="settings-card-head-right">
        {available && <button type="button" className="btn btn-secondary btn-sm" disabled={actions.busy} onClick={onReviewUpdate}>
          Review update
        </button>}
        <button
          type="button"
          className="btn btn-ghost btn-sm"
          aria-label={`Rename pack ${pack.config.name}`}
          disabled={actions.busy}
          onClick={() => {
            setRenameDraft(pack.config.name);
            setRenaming(true);
          }}
        >
          <Icon name="edit" size={14} />
        </button>
        <button
          type="button"
          className="btn btn-ghost btn-sm"
          aria-label={`Delete pack ${pack.config.name}`}
          disabled={actions.busy}
          onClick={onDeletePack}
        >
          <Icon name="trash" size={14} />
        </button>
      </div>
    </div>

    <div className="skill-pack-subbar skill-pack-subbar-split">
      <span className="skill-source mono">{sourceLabel(pack.config.source)}</span>
      {!expanded && <button type="button" className="btn btn-ghost btn-xs" onClick={onToggleExpand}>
        Select skills
      </button>}
    </div>

    {!expanded && actions.outcome?.origin === pack.id && !actions.outcome.conflict && actions.outcome.message && (
      <div className="skill-pack-collapsed-feedback">
        <Feedback origin={pack.id} actions={actions} />
      </div>
    )}

    {expanded && <div className="settings-card-body skill-pack-body">
      {(scriptCount > 0 || execCount > 0 || refCount > 0) && <div className="settings-banner settings-banner-amber" role="status">
        <div className="settings-banner-left">
          <Icon name="shield" size={16} className="settings-banner-icon" />
          <div className="settings-banner-copy">
            <div className="settings-banner-title">Security audit notices</div>
            <div className="dim-copy">
              {[
                scriptCount > 0 && `${scriptCount} skill${scriptCount === 1 ? " bundles" : "s bundle"} scripts`,
                execCount > 0 && `${execCount} executable file${execCount === 1 ? "" : "s"}`,
                refCount > 0 && `${refCount} parent-path (../) reference${refCount === 1 ? "" : "s"}`,
              ].filter(Boolean).join(" · ")}. Review before enabling.
            </div>
          </div>
        </div>
      </div>}

      <div className="skill-selection-toolbar">
        <div className="skill-selection-toolbar-left">
          <strong className="skill-selection-count">{pack.config.enabledSkills.length} / {pack.skills.length} enabled</strong>
          <div className="skill-subfilter-pills" role="group" aria-label={`Filter skills in ${pack.config.name}`}>
            {([
              ["all", "All"],
              ["enabled", "Enabled"],
              ["safe", `Safe (${safeSkills.length})`],
              ["scripts", "Scripts"],
            ] as [PackSkillSubFilter, string][]).map(([key, label]) => <button
              key={key}
              type="button"
              className={subFilter === key ? "skills-filter-pill skills-subfilter-pill active" : "skills-filter-pill skills-subfilter-pill"}
              aria-pressed={subFilter === key}
              onClick={() => setSubFilter(key)}
            >
              {label}
            </button>)}
          </div>
        </div>
        <div className="skill-selection-toolbar-right">
          <input
            type="search"
            className="input skill-pack-local-search"
            aria-label={`Search skills in ${pack.config.name}`}
            placeholder="Filter skills in pack..."
            value={localSearch}
            onChange={event => setLocalSearch(event.currentTarget.value)}
          />
          <button
            type="button"
            className="btn btn-secondary btn-xs"
            disabled={actions.busy || safeSkills.length === 0}
            onClick={() => {
              onClearJustImported();
              void actions.save(pack.id, {
                id: pack.id,
                config: { ...pack.config, enabledSkills: safeSkills.map(s => s.name) },
              });
            }}
          >
            Select safe ({safeSkills.length})
          </button>
          <button
            type="button"
            className="btn btn-ghost btn-xs"
            disabled={actions.busy || pack.config.enabledSkills.length === 0}
            onClick={() => {
              onClearJustImported();
              void actions.save(pack.id, {
                id: pack.id,
                config: { ...pack.config, enabledSkills: [] },
              });
            }}
          >
            Clear
          </button>
        </div>
      </div>

      {visibleSkills.length === 0 ? (
        <p className="dim-copy">No skills in this pack match the active filter.</p>
      ) : <div className="skill-grid-2">
        {visibleSkills.map(skill => {
          const isEnabled = pack.config.enabledSkills.includes(skill.name);
          const isBlocked = blocked(skill.conflict);
          const refTeams = teamsForSkill(skill.name);
          const hasInstallConflict = pack.installations.some(i => i.skill === skill.name && i.status === "conflict");
          const cardClass = isBlocked
            ? "skill-item-card skill-item-blocked"
            : skill.conflict || hasInstallConflict
              ? "skill-item-card skill-item-warn"
              : isEnabled
                ? "skill-item-card skill-item-on"
                : "skill-item-card";
          return <div key={skill.path} className={cardClass}>
            <div className="skill-item-top">
              <div className="skill-item-title-row">
                <strong className="skill-item-name mono">{skill.name}</strong>
                {skill.manualOnly && <span className="badge">Manual only</span>}
              </div>
              <div className="skill-item-controls">
                <button
                  type="button"
                  className="btn btn-ghost btn-xs"
                  aria-label={`Inspect skill ${skill.name}`}
                  onClick={() => onInspectSkill(skill)}
                >
                  <Icon name="eye" size={14} />
                </button>
                <label className="skill-switch" aria-label={`Enable ${skill.name}`}>
                  <input
                    type="checkbox"
                    checked={isEnabled}
                    disabled={actions.busy || isBlocked}
                    onChange={() => {
                      onClearJustImported();
                      void actions.save(pack.id, {
                        id: pack.id,
                        config: { ...pack.config, enabledSkills: toggled(pack.config.enabledSkills, skill.name, pack.skills) },
                      });
                    }}
                  />
                  <span className="skill-switch-track" aria-hidden="true" />
                </label>
              </div>
            </div>

            <p className="skill-item-desc" title={skill.description || skill.path}>
              {skill.description || skill.path}
            </p>

            <div className="skill-item-foot">
              <SkillSecurityBadges skill={skill} />
              {hasInstallConflict && !skill.conflict && <span className="badge badge-amber">User clash</span>}
              {refTeams.map(teamName => <span key={teamName} className="badge">{teamName}</span>)}
              {skill.conflict && <span className="skill-conflict">{conflictText(skill.conflict, actions.packs)}</span>}
            </div>
          </div>;
        })}
      </div>}
      <Feedback origin={pack.id} actions={actions} />
    </div>}
  </article>;
}

interface TrackedImportState {
  justImported: Record<string, boolean>;
  completedEntries: { id: string; seq: number }[];
}

class SkillImportTracker {
  private readonly store: StoreApi<TrackedImportState>;
  private readonly client: ControlClient;
  private readonly tracked = new Map<string, { canonical: string; seenLive: boolean }>();
  private readonly dismissedIds = new Set<string>();
  private notify?: Notify;
  private stopClient: (() => void) | null = null;
  private listeners = 0;
  private seq = 0;

  constructor(client: ControlClient) {
    this.client = client;
    this.store = createStore<TrackedImportState>(() => ({
      justImported: {},
      completedEntries: [],
    }));
  }

  getSnapshot = () => this.store.getState();

  subscribe(listener: () => void, notify?: Notify) {
    if (notify) this.notify = notify;
    this.listeners += 1;
    this.adoptActiveImports(this.client.store.getState().snapshot);
    this.ensureClientSubscribed();
    const stopStore = this.store.subscribe(listener);
    return () => {
      stopStore();
      this.listeners = Math.max(0, this.listeners - 1);
      this.maybeReleaseClient();
    };
  }

  track(job: SkillPackImport, notify?: Notify): boolean {
    if (notify) this.notify = notify;
    this.dismissedIds.delete(job.id);
    const canonical = canonicalSkillSource(job.source);
    const snapshot = this.client.store.getState().snapshot;
    const existing = snapshot.skillPacks.find(
      pack => canonicalSkillSource(pack.config.source) === canonical,
    );
    if (existing) {
      this.markCompleted([existing]);
      return true;
    }
    const seenLive = (snapshot.skillPackImports ?? []).some(item => item.id === job.id);
    this.tracked.set(job.id, { canonical, seenLive });
    this.ensureClientSubscribed();
    return false;
  }

  untrack(jobId: string) {
    this.tracked.delete(jobId);
    this.dismissedIds.add(jobId);
    this.maybeReleaseClient();
  }

  clearJustImported(packId: string) {
    const prev = this.store.getState();
    const hasBadge = !!prev.justImported[packId];
    const hasEntry = prev.completedEntries.some(entry => entry.id === packId);
    if (!hasBadge && !hasEntry) return;
    this.store.setState({
      justImported: hasBadge ? { ...prev.justImported, [packId]: false } : prev.justImported,
      completedEntries: hasEntry ? prev.completedEntries.filter(entry => entry.id !== packId) : prev.completedEntries,
    });
  }

  private ensureClientSubscribed() {
    if (this.stopClient) return;
    this.stopClient = this.client.store.subscribe(state => this.reconcile(state.snapshot));
  }

  private maybeReleaseClient() {
    if (this.listeners === 0 && this.tracked.size === 0 && this.stopClient) {
      this.stopClient();
      this.stopClient = null;
    }
  }

  private adoptActiveImports(snapshot: Snapshot) {
    for (const job of snapshot.skillPackImports ?? []) {
      if (job.stage === "failed" || this.dismissedIds.has(job.id) || this.tracked.has(job.id)) continue;
      this.tracked.set(job.id, { canonical: canonicalSkillSource(job.source), seenLive: true });
    }
  }

  private markCompleted(createdPacks: SkillPack[]) {
    if (createdPacks.length === 0) return;
    this.store.setState(prev => {
      const nextJustImported = { ...prev.justImported };
      const addedEntries: { id: string; seq: number }[] = [];
      for (const created of createdPacks) {
        nextJustImported[created.id] = true;
        this.seq += 1;
        addedEntries.push({ id: created.id, seq: this.seq });
      }
      return {
        justImported: nextJustImported,
        completedEntries: [...prev.completedEntries, ...addedEntries],
      };
    });
    for (const created of createdPacks) {
      this.notify?.(
        `"${created.config.name}" ready (${created.skills.length} skills found, 0 enabled). Select skills directly below.`,
        "success",
      );
    }
  }

  private reconcile(snapshot: Snapshot) {
    const liveImports = snapshot.skillPackImports ?? [];
    const liveById = new Map(liveImports.map(job => [job.id, job]));
    for (const id of [...this.dismissedIds]) {
      if (!liveById.has(id)) this.dismissedIds.delete(id);
    }
    const completed: SkillPack[] = [];
    for (const [jobId, info] of [...this.tracked.entries()]) {
      const created = snapshot.skillPacks.find(
        pack => canonicalSkillSource(pack.config.source) === info.canonical,
      );
      if (created) {
        this.tracked.delete(jobId);
        if (!completed.some(item => item.id === created.id)) completed.push(created);
        continue;
      }
      const live = liveById.get(jobId);
      if (live) {
        if (live.stage === "failed") this.tracked.delete(jobId);
        else info.seenLive = true;
      } else if (info.seenLive) {
        this.tracked.delete(jobId);
      }
    }
    if (this.listeners > 0) this.adoptActiveImports(snapshot);
    this.markCompleted(completed);
    this.maybeReleaseClient();
  }
}

const importTrackers = new WeakMap<ControlClient, SkillImportTracker>();

function skillImportTrackerFor(client: ControlClient): SkillImportTracker {
  let tracker = importTrackers.get(client);
  if (!tracker) {
    tracker = new SkillImportTracker(client);
    importTrackers.set(client, tracker);
  }
  return tracker;
}

export function SkillPackPage({
  client,
  snapshot,
  step: controlledStep,
  onStepChange,
  importRequestSeq,
  newProfileRequestSeq,
  previewRequestSeq,
  highlightPackId,
  highlightProfileId,
  highlightSeq,
  onNotify,
}: {
  client: ControlClient;
  snapshot: Snapshot;
  step?: SkillsStep;
  onStepChange?(next: SkillsStep): void;
  importRequestSeq?: number;
  newProfileRequestSeq?: number;
  previewRequestSeq?: number;
  highlightPackId?: string;
  highlightProfileId?: string;
  highlightSeq?: number;
  onNotify?: Notify;
}) {
  const { confirm, dialog } = useConfirmDialog();
  const controlMachineId = useControlMachineId(client);
  const machineName = useMachineLabel(client, snapshot.machines);
  const packs = snapshot.skillPacks;
  const imports = snapshot.skillPackImports ?? [];
  const activeImports = imports.filter(job => job.stage !== "failed");
  const builtInGuides = snapshot.builtInGuides ?? [];

  const [internalStep, setInternalStep] = useState<SkillsStep>("packs");
  const activeStep = controlledStep ?? internalStep;
  const setStep = (next: SkillsStep) => {
    setInternalStep(next);
    onStepChange?.(next);
  };

  const [busy, setBusy] = useState(false);
  const [outcome, setOutcome] = useState<Outcome>();
  const [searchQuery, setSearchQuery] = useState("");
  const [searchCollapsed, setSearchCollapsed] = useState<Record<string, boolean>>({});
  const [filter, setFilter] = useState<PackFilter>("all");
  const [expandedPacks, setExpandedPacks] = useState<Record<string, boolean>>({});
  const [trackedClient, setTrackedClient] = useState(client);
  const [consumedCompletedSeq, setConsumedCompletedSeq] = useState(0);
  if (trackedClient !== client) {
    setTrackedClient(client);
    setConsumedCompletedSeq(0);
  }
  const importTracker = skillImportTrackerFor(client);
  const subscribeTracked = useCallback(
    (listener: () => void) => importTracker.subscribe(listener, onNotify),
    [importTracker, onNotify],
  );
  const trackedState = useSyncExternalStore(
    subscribeTracked,
    importTracker.getSnapshot,
    importTracker.getSnapshot,
  );
  const justImportedPacks = trackedState.justImported;
  const [guidesExpanded, setGuidesExpanded] = useState(false);
  const [expandedMachines, setExpandedMachines] = useState<Record<string, boolean>>({});
  const [expandedProfileSkills, setExpandedProfileSkills] = useState<Record<string, boolean>>({});
  const syncingMachinesRef = useRef<Set<string>>(new Set());
  const [syncingMachineIds, setSyncingMachineIds] = useState<Set<string>>(() => new Set());
  const [machineFeedback, setMachineFeedback] = useState<Record<string, string>>({});
  const [machineReceipts, setMachineReceipts] = useState<Record<string, SkillConflictResolveResult>>({});
  const restoringMachinesRef = useRef<Set<string>>(new Set());
  const [restoringMachineIds, setRestoringMachineIds] = useState<Set<string>>(() => new Set());
  const [importJobBusyIds, setImportJobBusyIds] = useState<Set<string>>(() => new Set());
  const checkingUpdateIdsRef = useRef<Set<string>>(new Set());

  const [importModal, setImportModal] = useState<ImportModalDraft | null>(null);
  const [profileModal, setProfileModal] = useState<MachineProfile | "new" | null>(null);
  const [previewDrawer, setPreviewDrawer] = useState<{ open: boolean; machineId?: string }>({ open: false });
  const [detailSkill, setDetailSkill] = useState<{ pack: SkillPack; skill: PackSkill } | null>(null);
  const [detailGuide, setDetailGuide] = useState<BuiltInGuide | null>(null);

  const conflictSeqRef = useRef(0);
  const [conflictState, setConflictState] = useState<{
    machineId: string;
    skills?: string[];
    focusSkill?: string;
    loading: boolean;
    inspect: SkillConflictInspectResult | null;
    error: string | null;
  } | null>(null);

  const reviewSeqRef = useRef(0);
  const [reviewState, setReviewState] = useState<{
    pack: SkillPack;
    loading: boolean;
    preview: SkillPackUpdatePreview | null;
    error: string | null;
  } | null>(null);

  const [consumedImportSeq, setConsumedImportSeq] = useState(importRequestSeq ?? 0);
  const [consumedProfileSeq, setConsumedProfileSeq] = useState(newProfileRequestSeq ?? 0);
  const [consumedPreviewSeq, setConsumedPreviewSeq] = useState(previewRequestSeq ?? 0);
  const [consumedHighlightSeq, setConsumedHighlightSeq] = useState(0);
  const [highlightedPackId, setHighlightedPackId] = useState<string | undefined>(undefined);
  const [highlightedProfileId, setHighlightedProfileId] = useState<string | undefined>(undefined);

  if (importRequestSeq !== undefined && importRequestSeq !== consumedImportSeq) {
    setConsumedImportSeq(importRequestSeq);
    if (importRequestSeq > 0) {
      setImportModal({});
      setOutcome(undefined);
    }
  }
  if (newProfileRequestSeq !== undefined && newProfileRequestSeq !== consumedProfileSeq) {
    setConsumedProfileSeq(newProfileRequestSeq);
    if (newProfileRequestSeq > 0) {
      setProfileModal("new");
    }
  }
  if (previewRequestSeq !== undefined && previewRequestSeq !== consumedPreviewSeq) {
    setConsumedPreviewSeq(previewRequestSeq);
    if (previewRequestSeq > 0) {
      setPreviewDrawer({ open: true });
    }
  }
  if (highlightSeq && highlightSeq !== consumedHighlightSeq) {
    setConsumedHighlightSeq(highlightSeq);
    if (highlightPackId) {
      setHighlightedPackId(highlightPackId);
      setExpandedPacks(prev => ({ ...prev, [highlightPackId]: true }));
    }
    if (highlightProfileId) {
      setHighlightedProfileId(highlightProfileId);
    }
  }

  const unconsumedCompletions = trackedState.completedEntries.filter(
    entry => entry.seq > consumedCompletedSeq,
  );
  if (unconsumedCompletions.length > 0) {
    const latest = unconsumedCompletions[unconsumedCompletions.length - 1];
    setConsumedCompletedSeq(latest.seq);
    setExpandedPacks(prev => {
      const next = { ...prev };
      for (const entry of unconsumedCompletions) next[entry.id] = true;
      return next;
    });
    setHighlightedPackId(latest.id);
  }

  function updateSearchQuery(next: string) {
    setSearchQuery(next);
    setSearchCollapsed({});
  }

  async function run(origin: string, work: () => Promise<string>, retry?: Retry) {
    if (busy) return;
    setBusy(true);
    setOutcome(undefined);
    try {
      const message = await work();
      setOutcome({ origin, message });
      if (message) onNotify?.(message, "success");
      retry?.done?.();
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error);
      const names = error instanceof RpcError && error.code === 1004 ? (error.data as NameConflict).names : undefined;
      setOutcome({ origin, message, conflict: names && retry ? { ...retry, names } : undefined });
    } finally {
      setBusy(false);
    }
  }

  async function store({ config, id, commit }: Retry, closed: string[] = []): Promise<string> {
    const currentPack = packs.find(pack => pack.id === id);
    const dropped = currentPack
      ? currentPack.config.enabledSkills.filter(name => !config.enabledSkills.includes(name))
      : [];
    if (!commit || dropped.length) await client.call("skillPack.update", { id, config });
    if (!commit) return "";
    closed.push(...dropped.map(name => `${name} in "${config.name}"`));
    await client.call("skillPack.pin", { packId: id, commit });
    return `Updated to ${shortCommit(commit)}`;
  }

  const actions: SkillActions = {
    busy,
    outcome,
    packs,
    run: (origin, work) => run(origin, work),
    save: (origin, retry) => run(origin, () => store(retry), retry),
    resolve(origin, conflict, choices) {
      const kept = conflict.names.filter(name => choices[name] === "here" && holderOf(packs, name, conflict.id));
      const config = {
        ...conflict.config,
        enabledSkills: conflict.config.enabledSkills.filter(name => !conflict.names.includes(name) || kept.includes(name)),
      };
      const retry = { ...conflict, config };
      const holders = new Map<SkillPack, string[]>();
      for (const name of kept) {
        const holder = holderOf(packs, name, conflict.id)!;
        holders.set(holder, [...holders.get(holder) ?? [], name]);
      }
      void run(origin, async () => {
        const closed: string[] = [];
        try {
          for (const [holder, names] of holders) {
            await client.call("skillPack.update", {
              id: holder.id,
              config: {
                ...holder.config,
                enabledSkills: holder.config.enabledSkills.filter(name => !names.includes(name)),
              },
            });
            closed.push(...names.map(name => `${name} in "${holder.config.name}"`));
          }
          return await store(retry, closed);
        } catch (error) {
          if (closed.length && error instanceof Error) error.message = `Disabled ${closed.join(", ")}; ${error.message}`;
          throw error;
        }
      }, retry);
    },
    dismiss: () => setOutcome(undefined),
  };

  function openReviewUpdate(pack: SkillPack) {
    const token = ++reviewSeqRef.current;
    setOutcome(prev => (prev?.origin === pack.id ? undefined : prev));
    setReviewState({ pack, loading: true, preview: null, error: null });
    void client.call("skillPack.previewUpdate", { packId: pack.id }).then(
      preview => {
        if (reviewSeqRef.current !== token) return;
        setReviewState({ pack, loading: false, preview, error: null });
      },
      err => {
        if (reviewSeqRef.current !== token) return;
        setReviewState({
          pack,
          loading: false,
          preview: null,
          error: err instanceof Error ? err.message : String(err),
        });
      },
    );
  }

  function closeReviewUpdate() {
    if (busy) return;
    reviewSeqRef.current += 1;
    setReviewState(null);
  }

  function openConflictResolver(machineId: string, options?: { skills?: string[]; focusSkill?: string }) {
    const token = ++conflictSeqRef.current;
    setConflictState({
      machineId,
      skills: options?.skills,
      focusSkill: options?.focusSkill,
      loading: true,
      inspect: null,
      error: null,
    });
    void client.call("skillConflict.inspect", {
      machineId,
      ...(options?.skills?.length ? { skills: options.skills } : {}),
    }).then(
      inspect => {
        if (conflictSeqRef.current !== token) return;
        setConflictState(prev => (prev ? { ...prev, loading: false, inspect, error: null } : null));
      },
      err => {
        if (conflictSeqRef.current !== token) return;
        setConflictState(prev => (prev ? {
          ...prev,
          loading: false,
          inspect: null,
          error: err instanceof Error ? err.message : String(err),
        } : null));
      },
    );
  }

  function closeConflictResolver() {
    conflictSeqRef.current += 1;
    setConflictState(null);
  }

  function handleConflictApplied(result: SkillConflictResolveResult) {
    conflictSeqRef.current += 1;
    setConflictState(null);
    setMachineFeedback(prev => ({ ...prev, [result.machineId]: "" }));
    setMachineReceipts(prev => ({ ...prev, [result.machineId]: result }));
    const parts: string[] = [];
    if (result.syncedGlobal.length) parts.push(`${result.syncedGlobal.length} synced globally`);
    if (result.troupeOnly.length) parts.push(`${result.troupeOnly.length} Troupe-only`);
    if (result.keptLocal.length) parts.push(`${result.keptLocal.length} kept local`);
    if (result.removedFromProfile.length) parts.push(`${result.removedFromProfile.length} removed from profile`);
    onNotify?.(`Applied on ${machineName(result.machineId)}: ${parts.join(" · ")}.`, "success");
  }

  async function restoreMachineBackup(machineId: string, backupId: string) {
    if (restoringMachinesRef.current.has(machineId)) return;
    restoringMachinesRef.current.add(machineId);
    setRestoringMachineIds(prev => {
      const next = new Set(prev);
      next.add(machineId);
      return next;
    });
    setMachineFeedback(prev => ({ ...prev, [machineId]: "" }));
    try {
      const restored = await client.call("skillConflict.restoreBackup", { machineId, backupId });
      setMachineReceipts(prev => {
        const next = { ...prev };
        delete next[machineId];
        return next;
      });
      onNotify?.(
        `Restored ${restored.restoredPaths.length} backed-up path${restored.restoredPaths.length === 1 ? "" : "s"} on ${machineName(machineId)}.`,
        "success",
      );
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      setMachineFeedback(prev => ({ ...prev, [machineId]: msg }));
      onNotify?.(msg, "error");
    } finally {
      restoringMachinesRef.current.delete(machineId);
      setRestoringMachineIds(prev => {
        const next = new Set(prev);
        next.delete(machineId);
        return next;
      });
    }
  }

  function requestDeletePack(pack: SkillPack) {
    const teams = pack.teamIds.map(id => snapshot.teams.find(team => team.id === id)?.config.name ?? id);
    const impact = teams.length
      ? `Referenced by Teams: ${teams.join(", ")}. Removing this pack invalidates those selections. `
      : "No Team references skills in this pack. ";
    confirm({
      title: `Delete "${pack.config.name}"`,
      message: `${impact}Running Worktrees keep their frozen copies unaffected.`,
      confirmLabel: "Delete pack",
      danger: true,
    }, async () => {
      await client.call("skillPack.delete", { id: pack.id });
      onNotify?.(`Deleted Skill Pack "${pack.config.name}"`, "success");
    });
  }

  function requestDeleteProfile(profile: MachineProfile) {
    const using = snapshot.machines.filter(m => m.config.profileId === profile.id).map(m => machineName(m.id));
    const impact = using.length ? ` Currently assigned to: ${using.join(", ")}.` : "";
    confirm({
      title: "Delete Machine Profile",
      message: `Delete the Machine Profile "${profile.config.name}"?${impact}`,
      confirmLabel: "Delete",
      danger: true,
    }, async () => {
      await client.call("machineProfile.delete", { id: profile.id });
      onNotify?.(`Deleted Machine Profile "${profile.config.name}"`, "success");
    });
  }

  async function assignMachineProfile(machine: Machine, profileId: string) {
    if (syncingMachinesRef.current.has(machine.id)) return;
    syncingMachinesRef.current.add(machine.id);
    setSyncingMachineIds(prev => {
      const next = new Set(prev);
      next.add(machine.id);
      return next;
    });
    setMachineFeedback(prev => ({ ...prev, [machine.id]: "" }));
    try {
      if (!profileId) {
        await client.call("machine.update", { id: machine.id, config: { ...machine.config, profileId: null } });
        onNotify?.(`Cleared Machine Profile on ${machineName(machine.id)}`, "success");
      } else {
        await client.call("machine.syncSkills", { machineId: machine.id, profileId });
        const profileName = snapshot.machineProfiles.find(p => p.id === profileId)?.config.name ?? profileId;
        const msg = machine.connection === "offline"
          ? `Assigned "${profileName}" to ${machineName(machine.id)} (syncs on reconnect)`
          : `Synced "${profileName}" to ${machineName(machine.id)}`;
        onNotify?.(msg, "success");
      }
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      setMachineFeedback(prev => ({ ...prev, [machine.id]: msg }));
      onNotify?.(msg, "error");
    } finally {
      syncingMachinesRef.current.delete(machine.id);
      setSyncingMachineIds(prev => {
        const next = new Set(prev);
        next.delete(machine.id);
        return next;
      });
    }
  }

  function trackStartedImport(job: SkillPackImport) {
    setImportModal(null);
    setStep("packs");
    setFilter("all");
    updateSearchQuery("");
    if (importTracker.track(job, onNotify)) return;
    setHighlightedPackId(job.id);
    onNotify?.(`Importing "${job.name}" in the background.`, "info");
  }

  async function withImportJobBusy(jobId: string, work: () => Promise<void>) {
    setImportJobBusyIds(prev => {
      const next = new Set(prev);
      next.add(jobId);
      return next;
    });
    try {
      await work();
    } catch (error) {
      onNotify?.(error instanceof Error ? error.message : String(error), "error");
    } finally {
      setImportJobBusyIds(prev => {
        const next = new Set(prev);
        next.delete(jobId);
        return next;
      });
    }
  }

  async function cancelOrDismissImport(job: SkillPackImport) {
    importTracker.untrack(job.id);
    await withImportJobBusy(job.id, async () => {
      await client.call("skillPack.cancelImport", { id: job.id });
    });
  }

  async function retryFailedImport(job: SkillPackImport) {
    await withImportJobBusy(job.id, async () => {
      const restarted = await client.call("skillPack.startImport", {
        name: job.name,
        source: job.source,
      });
      importTracker.untrack(job.id);
      trackStartedImport(restarted);
      await client.call("skillPack.cancelImport", { id: job.id }).catch(() => {});
    });
  }

  async function editFailedImportUrl(job: SkillPackImport) {
    importTracker.untrack(job.id);
    await withImportJobBusy(job.id, async () => {
      await client.call("skillPack.cancelImport", { id: job.id });
      setImportModal({
        initialSource: job.source.kind,
        initialUrl: job.source.kind === "git" ? job.source.url : job.source.path,
        initialName: job.name,
      });
    });
  }

  function jumpToExistingPack(packId: string) {
    setImportModal(null);
    setStep("packs");
    setFilter("all");
    updateSearchQuery("");
    setExpandedPacks(prev => ({ ...prev, [packId]: true }));
    setHighlightedPackId(packId);
  }

  function jumpToExistingImport(importId: string) {
    setImportModal(null);
    setStep("packs");
    setFilter("all");
    updateSearchQuery("");
    setHighlightedPackId(importId);
  }

  async function checkUpdatesForExistingPack(packId: string) {
    jumpToExistingPack(packId);
    if (checkingUpdateIdsRef.current.has(packId)) return;
    checkingUpdateIdsRef.current.add(packId);
    try {
      const refreshed = await client.call("skillPack.checkUpdates", { packId });
      if (refreshed.availableCommit) {
        onNotify?.(
          `Checked "${refreshed.config.name}": update @${shortCommit(refreshed.availableCommit)} available.`,
          "success",
        );
      } else {
        onNotify?.(`"${refreshed.config.name}" is already up to date.`, "info");
      }
    } catch (error) {
      onNotify?.(error instanceof Error ? error.message : String(error), "error");
    } finally {
      checkingUpdateIdsRef.current.delete(packId);
    }
  }

  async function syncMachineNow(machine: Machine) {
    const profileId = machine.config.profileId;
    if (!profileId || syncingMachinesRef.current.has(machine.id)) return;
    await assignMachineProfile(machine, profileId);
  }

  const totalEnabledSkills = packs.reduce((sum, p) => sum + p.config.enabledSkills.length, 0);
  const totalUpdates = packs.filter(p => !!p.availableCommit).length;
  const totalConflicts = countSkillEffectiveWarnings(snapshot);
  const machineSummaries = collectMachineSummaries(snapshot, controlMachineId);
  const profiledMachines = snapshot.machines.filter(m => !profileProblem(m, snapshot.machineProfiles)).length;
  const step2Issues = machineSummaries.reduce((sum, m) => sum + m.conflicts + m.outdated + m.missing, 0);

  const visiblePacks = packs.filter(pack => packMatchesFilter(pack, filter, searchQuery));
  const standaloneBar = importRequestSeq === undefined;

  return <section className="skill-packs" aria-label="Skills">
    {dialog}

    {standaloneBar && <div className="settings-subbar">
      <span className="dim-copy">Pin Skill Packs, assign Machine Profiles, and inspect merged skills per CLI.</span>
      <div className="settings-subbar-actions">
        <button type="button" className="btn btn-sm" onClick={() => setPreviewDrawer({ open: true })}>
          <Icon name="eye" size={14} /> Preview Effective
          {totalConflicts > 0 && <span className="badge badge-amber">{totalConflicts}</span>}
        </button>
        <button type="button" className="btn btn-sm" onClick={() => setProfileModal("new")}>
          <Icon name="sliders" size={14} /> New Profile
        </button>
        <button type="button" className="btn btn-primary btn-sm" onClick={() => { setOutcome(undefined); setImportModal({}); }}>
          + Import Pack
        </button>
      </div>
    </div>}

    <div className="skills-pipeline-bar" role="tablist" aria-label="Skills configuration steps">
      <button
        type="button"
        role="tab"
        aria-selected={activeStep === "packs"}
        className={activeStep === "packs" ? "skills-pipe-step active" : "skills-pipe-step"}
        onClick={() => setStep("packs")}
      >
        <div className="skills-pipe-head">
          <strong className="skills-pipe-title">1. Skill Packs</strong>
          <div className="skills-pipe-badges">
            {activeImports.length > 0 && <span className="badge badge-blue">
              <Icon name="spinner" size={14} className="skill-import-spin" /> {activeImports.length} importing
            </span>}
            <span className="badge">{packs.length} {packs.length === 1 ? "pack" : "packs"}</span>
            {totalUpdates > 0 && <span className="badge badge-blue">{totalUpdates} update{totalUpdates === 1 ? "" : "s"}</span>}
          </div>
        </div>
        <p className="skills-pipe-desc">
          Import Git or local packs, pin commits, audit scripts, and enable skills ({totalEnabledSkills} enabled).
        </p>
      </button>

      <button
        type="button"
        role="tab"
        aria-selected={activeStep === "profiles"}
        className={activeStep === "profiles" ? "skills-pipe-step active" : "skills-pipe-step"}
        onClick={() => setStep("profiles")}
      >
        <div className="skills-pipe-head">
          <strong className="skills-pipe-title">2. Machines &amp; Profiles</strong>
          <div className="skills-pipe-badges">
            <span className="badge">{profiledMachines}/{snapshot.machines.length} machines</span>
            <span className="badge">{snapshot.machineProfiles.length} profiles</span>
            {step2Issues > 0 && <span className="badge badge-amber">{step2Issues} attention</span>}
          </div>
        </div>
        <p className="skills-pipe-desc">
          Bind Machine Profiles inline, sync read-only copies to targets, and inspect per-CLI health.
        </p>
      </button>
    </div>

    {activeStep === "packs" && <div className="skills-step-body" aria-label="Skill Packs">
      {packs.length === 0 && imports.length === 0 ? <section className="skills-onboarding settings-surface-card" aria-label="Skill Packs getting started">
        <div className="skills-onboarding-head">
          <div>
            <strong className="row-title">No Skill Packs imported yet</strong>
            <p className="dim-copy">Pin reusable instructions and workflows once, then distribute isolated copies across Claude, Codex, and Agy.</p>
          </div>
          <button
            type="button"
            className="btn btn-primary btn-sm"
            onClick={() => { setOutcome(undefined); setImportModal({}); }}
          >
            + Import your first Skill Pack
          </button>
        </div>
        <div className="skills-onboarding-steps">
          <div className="skills-onboard-step">
            <div className="skills-onboard-num">Step 1</div>
            <strong>Import &amp; Pin</strong>
            <p className="settings-xs-copy">Fetch a Git repo or Control plane folder, audit scripts and executables, and pin an immutable commit.</p>
          </div>
          <div className="skills-onboard-step">
            <div className="skills-onboard-num">Step 2</div>
            <strong>Assign to Machines</strong>
            <p className="settings-xs-copy">Bundle enabled skills into Machine Profiles and sync read-only copies onto each registered Machine.</p>
          </div>
          <div className="skills-onboard-step">
            <div className="skills-onboard-num">Step 3</div>
            <strong>Mount per Role</strong>
            <p className="settings-xs-copy">Worktrees freeze Role skills at launch without polluting user-global CLI directories.</p>
          </div>
        </div>
      </section> : <>
        {packs.length > 0 && <div className="skills-toolbar">
          <label className="skills-search-box">
            <Icon name="search" size={14} />
            <input
              type="search"
              aria-label="Search skill packs"
              placeholder="Search packs, skills, or descriptions..."
              value={searchQuery}
              onChange={event => updateSearchQuery(event.currentTarget.value)}
            />
          </label>
          <div className="skills-filter-pills" role="group" aria-label="Filter skill packs">
            {([
              ["all", "All"],
              ["updates", "Updates"],
              ["scripts", "Has scripts"],
              ["conflicts", "Reserved / Conflicts"],
            ] as [PackFilter, string][]).map(([key, label]) => <button
              key={key}
              type="button"
              className={filter === key ? "skills-filter-pill active" : "skills-filter-pill"}
              aria-pressed={filter === key}
              onClick={() => setFilter(key)}
            >
              {label}
            </button>)}
          </div>
        </div>}

        <div className="skill-pack-list">
          {imports.map(job => <ImportJobCard
            key={job.id}
            job={job}
            highlighted={highlightedPackId === job.id}
            busy={importJobBusyIds.has(job.id)}
            onCancel={() => void cancelOrDismissImport(job)}
            onRetry={() => void retryFailedImport(job)}
            onEditUrl={() => void editFailedImportUrl(job)}
            onDismiss={() => void cancelOrDismissImport(job)}
          />)}

          {packs.length > 0 && visiblePacks.length === 0 ? <div className="settings-surface-card">
            <div className="settings-row">
              <span className="dim-copy">No Skill Packs match the current search or filter.</span>
              <button type="button" className="btn btn-sm" onClick={() => { updateSearchQuery(""); setFilter("all"); }}>Reset filters</button>
            </div>
          </div> : visiblePacks.map(pack => {
            const hasSearch = searchQuery.trim().length > 0;
            const isExpanded = hasSearch ? !searchCollapsed[pack.id] : !!expandedPacks[pack.id];
            return <PackCard
              key={pack.id}
              pack={pack}
              snapshot={snapshot}
              actions={actions}
              expanded={isExpanded}
              highlighted={highlightedPackId === pack.id}
              justImported={!!justImportedPacks[pack.id]}
              filter={filter}
              searchQuery={searchQuery}
              onToggleExpand={() => {
                importTracker.clearJustImported(pack.id);
                if (hasSearch) {
                  setSearchCollapsed(prev => ({ ...prev, [pack.id]: !prev[pack.id] }));
                } else {
                  setExpandedPacks(prev => ({ ...prev, [pack.id]: !prev[pack.id] }));
                }
              }}
              onClearJustImported={() => importTracker.clearJustImported(pack.id)}
              onReviewUpdate={() => openReviewUpdate(pack)}
              onInspectSkill={skill => setDetailSkill({ pack, skill })}
              onDeletePack={() => requestDeletePack(pack)}
            />;
          })}
        </div>
      </>}

      {builtInGuides.length > 0 && <section className="skills-guides-panel settings-surface-card" aria-label="Built-in Troupe Guides">
        <button
          type="button"
          className="skills-guides-toggle"
          aria-expanded={guidesExpanded}
          onClick={() => setGuidesExpanded(prev => !prev)}
        >
          <span className="skills-guides-toggle-left">
            <Icon name={guidesExpanded ? "chevron-down" : "chevron-right"} size={14} />
            <Icon name="book" size={14} />
            <strong>Built-in Troupe Guides</strong>
            <span className="badge">{builtInGuides.length} topics</span>
            <span className="badge">Read-only</span>
          </span>
          <span className="settings-xs-copy">On-demand via <code>trp guide</code></span>
        </button>

        {guidesExpanded && <div className="skills-guides-body">
          <p className="settings-xs-copy">
            Bundled collaboration references maintained by the control plane. Agents load specific sections on demand with <code>trp guide get</code> without consuming startup prompt space.
          </p>
          <div className="skill-grid-2">
            {builtInGuides.map(guide => <div key={guide.topic} className="skill-item-card">
              <div className="skill-item-top">
                <div className="skill-item-title-row">
                  <strong className="skill-item-name">{guide.title}</strong>
                  <span className="badge badge-mono">{guide.topic}</span>
                </div>
                <button
                  type="button"
                  className="btn btn-ghost btn-xs"
                  aria-label={`View guide ${guide.title}`}
                  onClick={() => setDetailGuide(guide)}
                >
                  <Icon name="eye" size={14} />
                </button>
              </div>
              <p className="skill-item-desc" title={guide.summary}>{guide.summary}</p>
              <div className="skill-item-foot">
                <span className="badge">{guide.references.length} reference{guide.references.length === 1 ? "" : "s"}</span>
                <code className="settings-xs-copy">trp guide get {guide.topic}</code>
              </div>
            </div>)}
          </div>
        </div>}
      </section>}
    </div>}

    {activeStep === "profiles" && <div className="skills-step2-grid" aria-label="Machines and Profiles">
      <section className="skills-machines-panel settings-surface-card" aria-label="Registered Machines and Sync Health">
        <div className="settings-card-head">
          <div className="settings-card-head-left">
            <Icon name="server" size={14} />
            <strong>Registered Machines &amp; Sync Health</strong>
            <span className="badge">{machineSummaries.length}</span>
          </div>
        </div>

        <div className="skills-machines-list">
          {machineSummaries.length === 0 ? (
            <p className="dim-copy">No Machines registered yet. Register a Machine in Machines &amp; Models to sync skills.</p>
          ) : machineSummaries.map(row => {
            const machine = row.machine;
            const isExpanded = !!expandedMachines[row.machineId];
            const isSyncing = syncingMachineIds.has(row.machineId);
            const problem = machine ? profileProblem(machine, snapshot.machineProfiles) : null;
            const profileValue = machine?.config.profileId && snapshot.machineProfiles.some(p => p.id === machine.config.profileId)
              ? machine.config.profileId
              : "";
            const totalSkills = row.skills.length;
            const labelText = machineName(row.machineId);

            return <article key={row.machineId} className="skills-machine-card" aria-label={`Machine ${labelText}`}>
              <div className="skills-machine-head">
                <div className="skills-machine-id">
                  <span
                    className={`dot ${machine ? (machine.connection === "offline" ? "dot-dim" : "dot-green") : "dot-cyan"}`}
                    aria-hidden="true"
                  />
                  <strong className="skills-machine-name">{labelText}</strong>
                  {machine?.connection === "offline" && <span className="badge">Offline · syncs on reconnect</span>}
                  {row.usingLocal > 0 && <span className="badge badge-cyan">{row.usingLocal} using local</span>}
                  {!machine && <span className="badge">All enabled skills</span>}
                </div>

                <div className="skills-machine-controls">
                  {machine && <>
                    <select
                      className="input skills-machine-profile-select"
                      aria-label={`Machine Profile for ${labelText}`}
                      value={profileValue}
                      disabled={isSyncing}
                      onChange={event => void assignMachineProfile(machine, event.currentTarget.value)}
                    >
                      <option value="">No Machine Profile</option>
                      {snapshot.machineProfiles.map(profile => (
                        <option key={profile.id} value={profile.id}>{profile.config.name}</option>
                      ))}
                    </select>
                    <button
                      type="button"
                      className="btn btn-sm"
                      disabled={isSyncing || !profileValue || machine.connection === "offline"}
                      onClick={() => void syncMachineNow(machine)}
                    >
                      <Icon name="refresh" size={14} /> {isSyncing ? "Syncing..." : "Sync now"}
                    </button>
                  </>}
                  <button
                    type="button"
                    className="btn btn-ghost btn-sm"
                    aria-label={`Preview effective skills on ${labelText}`}
                    onClick={() => setPreviewDrawer({ open: true, machineId: row.machineId })}
                  >
                    <Icon name="eye" size={14} />
                  </button>
                </div>
              </div>

              {problem && <div className="skills-machine-problem settings-xs-copy">{problem}</div>}
              {machineFeedback[row.machineId] && <p className="inline-alert" role="alert">{machineFeedback[row.machineId]}</p>}

              <div className="skills-machine-disclosure">
                <button
                  type="button"
                  className="skills-machine-expand-btn"
                  aria-expanded={isExpanded}
                  onClick={() => setExpandedMachines(prev => ({ ...prev, [row.machineId]: !prev[row.machineId] }))}
                >
                  <Icon name={isExpanded ? "chevron-down" : "chevron-right"} size={14} />
                  <span>{isExpanded ? `Hide ${totalSkills} synced skill${totalSkills === 1 ? "" : "s"}` : `Show ${totalSkills} synced skill${totalSkills === 1 ? "" : "s"}`}</span>
                </button>
                <div className="skills-machine-summary-badges">
                  {row.conflicts > 0 && <>
                    <span className="badge badge-amber">{row.conflicts} conflict{row.conflicts === 1 ? "" : "s"}</span>
                    <button
                      type="button"
                      className="btn btn-xs skills-btn-amber"
                      disabled={machine?.connection === "offline"}
                      onClick={() => openConflictResolver(row.machineId)}
                    >
                      Resolve {row.conflicts} conflict{row.conflicts === 1 ? "" : "s"}
                    </button>
                  </>}
                  {row.outdated > 0 && <span className="badge badge-amber">{row.outdated} outdated</span>}
                  {row.missing > 0 && <span className="badge badge-red">{row.missing} {machine?.connection === "offline" ? "queued" : "missing"}</span>}
                  {totalSkills > 0 && row.conflicts === 0 && row.outdated === 0 && row.missing === 0 && (
                    <span className="badge badge-green">All synced</span>
                  )}
                </div>
              </div>

              {machineReceipts[row.machineId] && (() => {
                const receipt = machineReceipts[row.machineId];
                const isRestoring = restoringMachineIds.has(row.machineId);
                return <div className="skills-receipt-banner" role="status">
                  <div className="skills-receipt-copy">
                    <strong>Conflicts resolved on {labelText}</strong>
                    {receipt.syncedGlobal.length > 0 && <span> · {receipt.syncedGlobal.length} synced globally</span>}
                    {receipt.troupeOnly.length > 0 && <span> · {receipt.troupeOnly.length} Troupe-only</span>}
                    {receipt.keptLocal.length > 0 && <span> · {receipt.keptLocal.length} kept local</span>}
                    {receipt.removedFromProfile.length > 0 && <span> · {receipt.removedFromProfile.length} removed</span>}
                    {receipt.backupPath && <span> · Backup: <code className="mono">{receipt.backupPath}</code></span>}
                  </div>
                  <div className="skills-receipt-actions">
                    {receipt.backupId && <button
                      type="button"
                      className="btn btn-xs"
                      disabled={isRestoring || machine?.connection === "offline"}
                      onClick={() => void restoreMachineBackup(row.machineId, receipt.backupId!)}
                    >
                      <Icon name="undo" size={14} /> {isRestoring ? "Restoring..." : "Restore backup"}
                    </button>}
                    <button
                      type="button"
                      className="btn btn-xs btn-ghost"
                      disabled={isRestoring}
                      onClick={() => setMachineReceipts(prev => {
                        const next = { ...prev };
                        delete next[row.machineId];
                        return next;
                      })}
                    >
                      Dismiss
                    </button>
                  </div>
                </div>;
              })()}

              {isExpanded && <div className="skills-machine-table-wrap">
                {row.skills.length === 0 ? (
                  <p className="settings-xs-copy">No skills currently assigned to this Machine.</p>
                ) : <table className="skills-machine-table" aria-label={`Synced skills on ${labelText}`}>
                  <thead>
                    <tr>
                      <th>Skill</th>
                      <th>Pack</th>
                      {clis.map(c => <th key={c}>{c}</th>)}
                      <th className="skills-machine-action-col">Action</th>
                    </tr>
                  </thead>
                  <tbody>
                    {row.skills.map(item => {
                      const pack = snapshot.skillPacks.find(p => p.id === item.packId);
                      const skill = pack?.skills.find(s => s.name === item.skill);
                      const statuses = Object.values(item.byCli);
                      const hasConflict = statuses.includes("conflict");
                      const canChange = statuses.includes("usingLocal") || statuses.includes("syncedGlobal");
                      return <tr key={item.skill}>
                        <td className="mono">
                          {pack && skill ? <button
                            type="button"
                            className="skills-table-link mono"
                            onClick={() => setDetailSkill({ pack, skill })}
                          >
                            {item.skill}
                          </button> : item.skill}
                        </td>
                        <td className="dim-copy">{item.packName}</td>
                        {clis.map(c => {
                          const st = item.byCli[c];
                          if (!st) return <td key={c}>—</td>;
                          if (st === "conflict") {
                            return <td key={c}>
                              <button
                                type="button"
                                className="skills-status-conflict-btn"
                                disabled={machine?.connection === "offline"}
                                onClick={() => openConflictResolver(row.machineId, { focusSkill: item.skill })}
                              >
                                <span>Conflict</span>
                                <Icon name="chevron-right" size={14} />
                              </button>
                            </td>;
                          }
                          if (st === "syncedGlobal") {
                            return <td key={c} className="sync-syncedGlobal">
                              <span className="skills-status-global">
                                <span>Synced</span>
                                <span className="badge skills-global-tag">global</span>
                              </span>
                            </td>;
                          }
                          return <td key={c} className={`sync-${st}`}>
                            {syncLabels[st]}
                          </td>;
                        })}
                        <td className="skills-machine-action-col">
                          {hasConflict ? <button
                            type="button"
                            className="btn btn-xs skills-btn-amber"
                            disabled={machine?.connection === "offline"}
                            onClick={() => openConflictResolver(row.machineId, { focusSkill: item.skill })}
                          >
                            Resolve
                          </button> : canChange ? <button
                            type="button"
                            className="btn btn-xs btn-ghost"
                            disabled={machine?.connection === "offline"}
                            onClick={() => openConflictResolver(row.machineId, { skills: [item.skill], focusSkill: item.skill })}
                          >
                            Change
                          </button> : <span className="dim-copy">—</span>}
                        </td>
                      </tr>;
                    })}
                  </tbody>
                </table>}
              </div>}
            </article>;
          })}
        </div>

        <div className="skills-cli-footer">
          <Icon name="layers" size={14} />
          <span>
            Delivery per CLI: <strong>Claude</strong> uses <code>--add-dir</code> copies (user collisions rename to <code>troupe:&lt;name&gt;</code>) · <strong>Codex</strong> mounts isolated copies + 12,000-char prompt index (coexists with user global) · <strong>Agy</strong> uses <code>--add-dir</code> copies (overrides user global).
          </span>
        </div>
      </section>

      <section className="mp-section settings-surface-card" aria-label="Machine Profiles">
        <div className="settings-card-head">
          <div className="settings-card-head-left">
            <Icon name="sliders" size={14} />
            <strong>Machine Profiles</strong>
            <span className="badge">{snapshot.machineProfiles.length}</span>
          </div>
          <button type="button" className="btn btn-sm" onClick={() => setProfileModal("new")}>
            <Icon name="plus" size={14} /> New Profile
          </button>
        </div>

        <div className="skills-profiles-body">
          {snapshot.machineProfiles.length === 0 ? <div className="skills-profiles-empty">
            <div className="row-title">No Machine Profiles yet</div>
            <p className="dim-copy">Create a profile to pick which Skill Pack skills sync onto your Machines.</p>
            <button type="button" className="btn btn-primary btn-sm" onClick={() => setProfileModal("new")}>+ New Profile</button>
          </div> : <div className="mp-grid">
            {snapshot.machineProfiles.map(profile => {
              const assigned = snapshot.machines.filter(machine => machine.config.profileId === profile.id);
              const allSkills = profile.config.skills;
              const hasOverflow = allSkills.length > MAX_PROFILE_SKILL_PREVIEW;
              const skillsExpanded = !!expandedProfileSkills[profile.id];
              const visibleSkills = hasOverflow && !skillsExpanded
                ? allSkills.slice(0, MAX_PROFILE_SKILL_PREVIEW)
                : allSkills;
              const remainingCount = allSkills.length - MAX_PROFILE_SKILL_PREVIEW;
              return <article
                key={profile.id}
                className={`mp-card${highlightedProfileId === profile.id ? " settings-card-highlight" : ""}`}
                aria-label={`Machine Profile ${profile.config.name}`}
              >
                <div className="mp-card-main">
                  <div className="mp-card-title-row">
                    <strong className="row-title">{profile.config.name}</strong>
                    <span className="badge">{allSkills.length} {allSkills.length === 1 ? "skill" : "skills"}</span>
                  </div>
                  <div className="mp-card-meta">
                    <span className="settings-xs-copy">Machines:</span>
                    {assigned.length > 0
                      ? assigned.map(machine => <span key={machine.id} className="badge badge-mono">{machineName(machine.id)}</span>)
                      : <span className="dim-copy">None assigned</span>}
                  </div>
                  {allSkills.length > 0 && <div className="mp-card-skills">
                    {visibleSkills.map(sel => (
                      <span key={`${sel.packId}:${sel.skill}`} className="badge badge-mono" title={sel.skill}>{sel.skill}</span>
                    ))}
                    {hasOverflow && <button
                      type="button"
                      className="mp-card-skills-toggle"
                      aria-expanded={skillsExpanded}
                      aria-label={skillsExpanded
                        ? `Show fewer skills in ${profile.config.name}`
                        : `Show all ${allSkills.length} skills in ${profile.config.name}`}
                      onClick={() => setExpandedProfileSkills(prev => ({ ...prev, [profile.id]: !prev[profile.id] }))}
                    >
                      {skillsExpanded ? "Show less" : `+${remainingCount} more`}
                    </button>}
                  </div>}
                </div>
                <div className="host-actions">
                  <button type="button" className="btn btn-sm" onClick={() => setProfileModal(profile)}>Edit</button>
                  <button type="button" className="btn btn-ghost btn-sm" disabled={busy} onClick={() => requestDeleteProfile(profile)}>Delete</button>
                </div>
              </article>;
            })}
          </div>}
        </div>
      </section>
    </div>}

    {importModal && <ImportSkillPackModal
      client={client}
      packs={packs}
      imports={imports}
      initialSource={importModal.initialSource}
      initialUrl={importModal.initialUrl}
      initialName={importModal.initialName}
      onStarted={trackStartedImport}
      onOpenExistingPack={jumpToExistingPack}
      onOpenExistingImport={jumpToExistingImport}
      onCheckUpdates={packId => void checkUpdatesForExistingPack(packId)}
      onClose={() => setImportModal(null)}
    />}

    {reviewState && <ReviewUpdateModal
      pack={reviewState.pack}
      preview={reviewState.preview}
      loading={reviewState.loading}
      error={reviewState.error}
      pinError={outcome?.origin === reviewState.pack.id && !outcome.conflict ? outcome.message || null : null}
      packs={packs}
      busy={busy}
      onRetry={() => openReviewUpdate(reviewState.pack)}
      onConfirmPin={commit => void actions.save(reviewState.pack.id, {
        id: reviewState.pack.id,
        config: reviewState.pack.config,
        commit,
        done: () => setReviewState(null),
      })}
      onClose={closeReviewUpdate}
    />}

    {detailSkill && <SkillDetailModal
      client={client}
      pack={detailSkill.pack}
      skill={detailSkill.skill}
      snapshot={snapshot}
      onClose={() => setDetailSkill(null)}
    />}

    {detailGuide && <BuiltInGuideModal
      guide={detailGuide}
      onClose={() => setDetailGuide(null)}
    />}

    {profileModal && <MachineProfileModal
      client={client}
      snapshot={snapshot}
      editing={profileModal}
      onSaved={(profileId, savedName, syncWarning) => {
        setProfileModal(null);
        setStep("profiles");
        setHighlightedProfileId(profileId);
        onNotify?.(
          syncWarning
            ? `Saved Machine Profile "${savedName}", but sync reported: ${syncWarning}`
            : `Saved Machine Profile "${savedName}"`,
          syncWarning ? "error" : "success",
        );
      }}
      onClose={() => setProfileModal(null)}
    />}

    {previewDrawer.open && <EffectiveSkillsDrawer
      client={client}
      snapshot={snapshot}
      initialMachineId={previewDrawer.machineId}
      onClose={() => setPreviewDrawer({ open: false })}
    />}

    {conflictState && <ResolveSkillConflictsModal
      key={`${conflictState.machineId}:${conflictState.focusSkill ?? ""}:${(conflictState.skills ?? []).join(",")}`}
      client={client}
      machineId={conflictState.machineId}
      machineLabel={machineName(conflictState.machineId)}
      focusSkill={conflictState.focusSkill}
      loading={conflictState.loading}
      inspect={conflictState.inspect}
      error={conflictState.error}
      onRetry={() => openConflictResolver(conflictState.machineId, {
        skills: conflictState.skills,
        focusSkill: conflictState.focusSkill,
      })}
      onApplied={handleConflictApplied}
      onNotify={onNotify}
      onClose={closeConflictResolver}
    />}

    {outcome?.conflict && <ConflictDialog
      key={outcome.conflict.names.join("\n")}
      origin={outcome.origin}
      conflict={outcome.conflict}
      actions={actions}
    />}
  </section>;
}

export function SkillPicker({ packs, selected, change, hint = roleHint, deletedHint = "Remove selections from deleted packs before changing role." }: {
  packs: SkillPack[];
  selected: SkillSelection[];
  change: (next: SkillSelection[]) => void;
  hint?: (count: number) => string;
  deletedHint?: string;
}) {
  const invalid = selected.flatMap(selection => {
    const reason = selectionProblem(packs, selection);
    return reason ? [{ selection, reason }] : [];
  });
  return <fieldset className="skill-picker"><legend>Skills</legend>
    <p className="dim-copy">{hint(selected.length)}</p>
    {packs.map(pack => {
      const usable = pack.skills.filter(pickable);
      return usable.length > 0 && <div key={pack.id} className="skill-picker-pack"><span>{pack.config.name}</span>
        {usable.map(skill => {
          const selection = { packId: pack.id, skill: skill.name };
          const checked = selected.some(sameSelection(selection));
          return <label key={skill.name}><input type="checkbox" checked={checked} onChange={() =>
            change(checked ? selected.filter(item => !sameSelection(selection)(item)) : [...selected, selection])} />{skill.name}</label>;
        })}</div>;
    })}
    {invalid.length > 0 && <ul aria-label="Invalid skill selections" className="skill-invalid">{invalid.map(({ selection, reason }) =>
      <li key={selectionKey(selection)}>Invalid: {selection.skill}{packNameSuffix(packs, selection.packId)}: {unavailableLabels[reason]}
        <button type="button" className="btn btn-ghost btn-xs" onClick={() => change(selected.filter(item => !sameSelection(selection)(item)))}>Remove</button></li>)}
      {invalid.some(({ reason }) => reason === "packDeleted") && <li>{deletedHint}</li>}</ul>}
  </fieldset>;
}

export function SkillsUnavailable({ content, roles, packs }: {
  content: Extract<ConversationContent, { kind: "skillsUnavailable" }>;
  roles: Role[];
  packs: SkillPack[];
}) {
  const role = roles.find(item => item.id === content.roleId)?.config.name ?? content.roleId;
  return <aside className="conversation-card skills-unavailable"><strong>Skills unavailable</strong>
    {" "}{content.skills.length} selected {content.skills.length === 1 ? "skill" : "skills"} could not be attached for {role}:
    <ul>{content.skills.map(item => <li key={selectionKey(item)}>
      {item.skill}{packNameSuffix(packs, item.packId)}: {unavailableLabels[item.reason]}</li>)}</ul>
  </aside>;
}
