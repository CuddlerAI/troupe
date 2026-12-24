import { useRef, useState } from "react";
import type { ConfirmAction } from "./confirm-dialog";
import type { ControlClient } from "./control-client";
import { requiredText, useFormValidation } from "./form-validation";
import type { ImportLink, Role, Snapshot } from "./generated/contract";
import { Icon } from "./icons";
import { LinkState } from "./import-links";
import { ModalDialog } from "./modal-dialog";
import { FlagChip, ModelCombobox, resolveProfileId, type ModelOption } from "./model-spec";
import {
  buildPendingRoleSync,
  computeRoleUsage,
  countTextLines,
  discardRoleDraftEntry,
  formatRoleUsageBrief,
  shouldDropRoleDraftEntry,
  type RoleDraftEntry,
  type RoleUsage,
} from "./team-config-dialog";
import type { Notify } from "./toast-stack";

export { computeRoleUsage, formatRoleUsageBrief, type RoleUsage };

const accessFilters = ["All", "Code", "Read-only"] as const;
const rosterFilters: ReadonlyArray<{ value: typeof accessFilters[number]; label: string; ariaLabel: string; title: string }> = [
  { value: "All", label: "All", ariaLabel: "Filter all roles", title: "All roles" },
  { value: "Code", label: "Code", ariaLabel: "Filter code roles", title: "Code roles" },
  { value: "Read-only", label: "RO", ariaLabel: "Filter read-only roles", title: "Read-only roles" },
];

export type RoleModalInitialMode =
  | { kind: "create" }
  | { kind: "edit"; roleId?: string };

interface RoleModalDraft {
  name: string;
  writesCode: boolean;
  defaultModel: string;
  instructions: string;
}

type RoleModalDraftEntry = RoleDraftEntry<RoleModalDraft>;

function sameRawDraft(a: RoleModalDraft, b: RoleModalDraft) {
  return a.name === b.name
    && a.writesCode === b.writesCode
    && a.defaultModel === b.defaultModel
    && a.instructions === b.instructions;
}

function roleDraftDiffs(draft: RoleModalDraft, baseline: RoleModalDraft): string[] {
  const diffs: string[] = [];
  if (draft.name.trim() !== baseline.name) diffs.push("Name");
  if (draft.writesCode !== baseline.writesCode) diffs.push("Access");
  if (draft.defaultModel !== baseline.defaultModel) diffs.push("Default CLI");
  if (draft.instructions !== baseline.instructions) diffs.push("Instructions");
  return diffs;
}

function linkBadgeText(link: ImportLink, compact: boolean) {
  if (link.status === "intact") return compact ? "Linked" : "Linked file";
  if (link.status === "broken") return compact ? "Broken" : "Broken link";
  return compact ? "Replaced" : "Replaced file";
}

function roleExcerpt(instructions: string) {
  const cleaned = instructions.replace(/^#+\s*/gm, "").replace(/\s+/g, " ").trim();
  return cleaned || "No base instructions yet.";
}

export function RoleGallery({
  roles,
  snapshot,
  options,
  roleDefaultModels,
  onOpen,
  onCreate,
}: {
  roles: Role[];
  snapshot: Snapshot;
  options: ModelOption[];
  roleDefaultModels: Record<string, string>;
  onOpen(id: string): void;
  onCreate(): void;
}) {
  const [query, setQuery] = useState("");
  const [access, setAccess] = useState<typeof accessFilters[number]>("All");
  const term = query.trim().toLowerCase();
  const profileMap = new Map(options.map(option => [option.id, option]));
  const profileIds = new Set(profileMap.keys());
  const visible = roles.filter(role => {
    const writesCode = role.config.writesCode !== false;
    if (access === "Code" && !writesCode) return false;
    if (access === "Read-only" && writesCode) return false;
    if (!term) return true;
    return role.config.name.toLowerCase().includes(term) || role.config.instructions.toLowerCase().includes(term);
  });

  return <section aria-label="Global Roles">
    <div className="template-section-head">
      <h2>Global Roles <small aria-live="polite">{visible.length}</small></h2>
      <div className="template-role-filters">
        <label className="template-search">
          <Icon name="search" size={14} />
          <input
            type="search"
            aria-label="Search roles"
            placeholder="Search roles..."
            value={query}
            onChange={event => setQuery(event.currentTarget.value)}
          />
        </label>
        <div className="seg-tabs" role="group" aria-label="Role access">
          {accessFilters.map(value => <button
            type="button"
            className={`seg-tab${access === value ? " active" : ""}`}
            key={value}
            aria-pressed={access === value}
            onClick={() => setAccess(value)}
          >
            {value !== "All" && <span className={`dot ${value === "Code" ? "dot-green" : "dot-dim"}`} aria-hidden="true" />}
            <span>{value}</span>
          </button>)}
        </div>
        <button type="button" className="btn btn-sm" onClick={onCreate}>
          <Icon name="plus" size={14} />
          <span>New role</span>
        </button>
      </div>
    </div>

    <div className="template-role-grid">
      {visible.map(role => {
        const writesCode = role.config.writesCode !== false;
        const defaultId = resolveProfileId([roleDefaultModels[role.id], options[0]?.id], profileIds);
        const defaultOption = defaultId ? profileMap.get(defaultId) : undefined;
        const usage = computeRoleUsage(role.id, snapshot);
        return <article key={role.id} className="template-role-card">
          <button
            type="button"
            className="template-role-card-btn"
            aria-label={`Edit role ${role.config.name}`}
            aria-haspopup="dialog"
            onClick={() => onOpen(role.id)}
          >
            <div className="template-role-card-top">
              <strong title={role.config.name}>{role.config.name}</strong>
              <div className="template-role-card-badges">
                {role.sourceLink && <span
                  className={`badge ${role.sourceLink.status === "intact" ? "badge-cyan" : "badge-amber"}`}
                  title={role.sourceLink.originalPath}
                >
                  <Icon name="link" size={14} />
                  <span>{linkBadgeText(role.sourceLink, true)}</span>
                </span>}
                <span className="template-access-chip">
                  <span className={`dot ${writesCode ? "dot-green" : "dot-dim"}`} aria-hidden="true" />
                  <span>{writesCode ? "Code" : "Read-only"}</span>
                </span>
              </div>
            </div>
            <p className="template-role-excerpt">{roleExcerpt(role.config.instructions)}</p>
            <div className="template-role-foot">
              <div className="template-role-model">
                {defaultOption ? <>
                  <span className="template-role-model-name" title={defaultOption.model}>{defaultOption.model}</span>
                  {defaultOption.tier && <span className="tier-chip">{defaultOption.tier}</span>}
                  <FlagChip text={defaultOption.flagsText} />
                </> : <span className="dim-copy">No model</span>}
              </div>
              <span className={`badge ${usage.total > 0 ? "badge-cyan" : ""}`}>
                {formatRoleUsageBrief(usage)}
              </span>
            </div>
          </button>
        </article>;
      })}
    </div>

    {visible.length === 0 && <p className="template-empty">{roles.length ? "No matching roles." :
      "No roles yet. Create a role or import Markdown role definitions using Import Markdown above."}</p>}
  </section>;
}

export function RoleConfigModal({
  client,
  confirm,
  snapshot,
  initialMode,
  options,
  roleDefaultModels,
  importLinksProblem,
  onRoleDefaultModelChange,
  onOpenProjectTeam,
  onDone,
  onNotify,
}: {
  client: ControlClient;
  confirm: ConfirmAction;
  snapshot: Snapshot;
  initialMode: RoleModalInitialMode;
  options: ModelOption[];
  roleDefaultModels: Record<string, string>;
  importLinksProblem: string | null;
  onRoleDefaultModelChange(roleId: string, profileId: string): void;
  onOpenProjectTeam?(projectId: string, roleId: string): void;
  onDone(): void;
  onNotify?: Notify;
}) {
  const profileMap = new Map(options.map(option => [option.id, option]));
  const profileIds = new Set(profileMap.keys());
  const defaultFallbackModel = resolveProfileId([options[0]?.id], profileIds);
  const liveDefaultModel = (roleId: string) => resolveProfileId([roleDefaultModels[roleId], options[0]?.id], profileIds);
  const liveRoleDraft = (role: Role): RoleModalDraft => ({
    name: role.config.name,
    writesCode: role.config.writesCode !== false,
    defaultModel: liveDefaultModel(role.id),
    instructions: role.config.instructions,
  });

  const [pendingCreated, setPendingCreated] = useState<Role | null>(null);
  const [deletedIds, setDeletedIds] = useState<string[]>([]);
  const [activeMode, setActiveMode] = useState<{ kind: "create" } | { kind: "edit"; id: string }>(() => {
    if (initialMode.kind === "create") return { kind: "create" };
    if (initialMode.roleId && snapshot.roles.some(item => item.id === initialMode.roleId)) {
      return { kind: "edit", id: initialMode.roleId };
    }
    const first = snapshot.roles[0];
    return first ? { kind: "edit", id: first.id } : { kind: "create" };
  });
  const [knownRoleIds, setKnownRoleIds] = useState<string[]>(() => snapshot.roles.map(item => item.id));
  const [query, setQuery] = useState("");
  const [accessFilter, setAccessFilter] = useState<typeof accessFilters[number]>("All");
  const [drafts, setDrafts] = useState<Record<string, RoleModalDraftEntry>>({});
  const [createDraft, setCreateDraft] = useState<RoleModalDraft>(() => ({
    name: "",
    writesCode: true,
    defaultModel: defaultFallbackModel,
    instructions: "",
  }));
  const savingRef = useRef(false);
  const closingRef = useRef(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  if (pendingCreated && snapshot.roles.some(item => item.id === pendingCreated.id)) {
    setPendingCreated(null);
  }
  const activeDeletedIds = deletedIds.filter(id => snapshot.roles.some(item => item.id === id));
  if (activeDeletedIds.length !== deletedIds.length) {
    setDeletedIds(activeDeletedIds);
  }
  const pendingCreatedRef = useRef<Role | null>(pendingCreated);
  pendingCreatedRef.current = pendingCreated;
  const deletedIdsRef = useRef<string[]>(activeDeletedIds);
  deletedIdsRef.current = activeDeletedIds;

  const allRoles = [
    ...snapshot.roles,
    ...(pendingCreated && !snapshot.roles.some(item => item.id === pendingCreated.id) ? [pendingCreated] : []),
  ].filter(item => !activeDeletedIds.includes(item.id));
  const roleById = new Map(allRoles.map(item => [item.id, item]));
  const currentRoleIds = allRoles.map(item => item.id);

  const creating = activeMode.kind === "create";
  const activeRole = !creating ? (roleById.get(activeMode.id) ?? allRoles[0]) : undefined;

  function effectiveDraft(role: Role): RoleModalDraft {
    return drafts[role.id]?.draft ?? liveRoleDraft(role);
  }

  function isRoleEntryDirty(roleId: string) {
    const entry = drafts[roleId];
    return Boolean(entry && roleById.has(roleId) && roleDraftDiffs(entry.draft, entry.baseline).length > 0);
  }

  const activeDraft: RoleModalDraft = creating
    ? createDraft
    : (activeRole ? effectiveDraft(activeRole) : createDraft);
  const validation = useFormValidation({ name: requiredText(activeDraft.name, "Enter a role name.") });

  if (currentRoleIds.length !== knownRoleIds.length || currentRoleIds.some((id, index) => id !== knownRoleIds[index])) {
    if (activeMode.kind === "edit" && !roleById.has(activeMode.id)) {
      if (allRoles.length > 0) {
        const prevIndex = knownRoleIds.indexOf(activeMode.id);
        const neighbor = allRoles[prevIndex >= 0 ? Math.min(prevIndex, allRoles.length - 1) : 0];
        setActiveMode({ kind: "edit", id: neighbor.id });
        setError(null);
        validation.reset();
      } else if (!closingRef.current) {
        closingRef.current = true;
        queueMicrotask(() => onDone());
      }
    }
    setKnownRoleIds(currentRoleIds);
  }

  const staleDraftIds = Object.entries(drafts)
    .filter(([roleId, entry]) => {
      const liveRole = roleById.get(roleId);
      return shouldDropRoleDraftEntry(
        entry,
        liveRole,
        liveDefaultModel(roleId),
        liveRole ? liveRoleDraft(liveRole) : undefined,
        (draft, baseline) => roleDraftDiffs(draft, baseline).length > 0,
        sameRawDraft,
      );
    })
    .map(([roleId]) => roleId);
  if (staleDraftIds.length > 0) {
    const nextDrafts = { ...drafts };
    for (const id of staleDraftIds) delete nextDrafts[id];
    setDrafts(nextDrafts);
  }

  if (activeMode.kind === "edit" && allRoles.length === 0) {
    if (!closingRef.current) {
      closingRef.current = true;
      queueMicrotask(() => onDone());
    }
    return null;
  }

  const term = query.trim().toLowerCase();
  const visibleRoles = allRoles.filter(role => {
    const state = effectiveDraft(role);
    if (accessFilter === "Code" && !state.writesCode) return false;
    if (accessFilter === "Read-only" && state.writesCode) return false;
    if (!term) return true;
    return state.name.toLowerCase().includes(term)
      || role.config.name.toLowerCase().includes(term)
      || state.instructions.toLowerCase().includes(term);
  });

  const activeBaseline: RoleModalDraft | undefined = !creating && activeRole
    ? (drafts[activeRole.id]?.baseline ?? liveRoleDraft(activeRole))
    : undefined;
  const activeDiffs = !creating && activeBaseline ? roleDraftDiffs(activeDraft, activeBaseline) : [];
  const createDirty = createDraft.name.trim().length > 0
    || !createDraft.writesCode
    || createDraft.instructions.length > 0
    || createDraft.defaultModel !== defaultFallbackModel;
  const currentDirty = creating ? createDirty : activeDiffs.length > 0;

  const otherDirtyNames = allRoles
    .filter(role => role.id !== activeRole?.id && isRoleEntryDirty(role.id))
    .map(role => effectiveDraft(role).name.trim() || role.config.name);
  const anyDirty = (creating && createDirty) || activeDiffs.length > 0 || otherDirtyNames.length > 0;

  const activeUsage: RoleUsage = !creating && activeRole
    ? computeRoleUsage(activeRole.id, snapshot)
    : { projects: [], total: 0 };
  const lines = countTextLines(activeDraft.instructions);
  const usedByPlugin = !creating && activeRole && snapshot.plugins.some(
    plugin => plugin.config.roles.kind === "selected" && plugin.config.roles.roleIds.includes(activeRole.id),
  );
  const references = [activeUsage.total > 0 && "all projects", usedByPlugin && "Plugins"].filter(Boolean);
  const blockReason = references.length ? `Remove this role from ${references.join(" and ")} before deleting it.` : undefined;
  const deleteBlocked = Boolean(blockReason);
  const displayName = activeDraft.name.trim() || activeRole?.config.name || "role";

  function dismiss() {
    if (!busy) onDone();
  }

  function focusNameField() {
    queueMicrotask(() => {
      const input = document.getElementById("tpl-role-name");
      if (input instanceof window.HTMLInputElement) input.focus();
    });
  }

  function selectRole(roleId: string) {
    if (busy) return;
    setError(null);
    validation.reset();
    setActiveMode({ kind: "edit", id: roleId });
  }

  function startNewRole() {
    if (busy || creating) {
      if (!busy) focusNameField();
      return;
    }
    setError(null);
    validation.reset();
    setCreateDraft({
      name: "",
      writesCode: true,
      defaultModel: defaultFallbackModel,
      instructions: "",
    });
    setActiveMode({ kind: "create" });
    focusNameField();
  }

  function updateActiveDraft(patch: Partial<RoleModalDraft>) {
    if (creating) {
      setCreateDraft(prev => ({ ...prev, ...patch }));
      return;
    }
    if (!activeRole) return;
    const currentEntry = drafts[activeRole.id];
    const baseline = currentEntry?.baseline ?? liveRoleDraft(activeRole);
    const current = currentEntry?.draft ?? baseline;
    const next: RoleModalDraft = { ...current, ...patch };
    setDrafts(prev => {
      if (sameRawDraft(next, baseline) && !currentEntry?.pendingSync) {
        if (!(activeRole.id in prev)) return prev;
        const copy = { ...prev };
        delete copy[activeRole.id];
        return copy;
      }
      return {
        ...prev,
        [activeRole.id]: {
          draft: next,
          baseline,
          pendingSync: currentEntry?.pendingSync,
        },
      };
    });
  }

  function discardCurrent() {
    setError(null);
    validation.reset();
    if (!activeRole) return;
    setDrafts(prev => {
      const currentEntry = prev[activeRole.id];
      if (!currentEntry) return prev;
      const nextEntry = discardRoleDraftEntry(currentEntry);
      if (nextEntry) return { ...prev, [activeRole.id]: nextEntry };
      const copy = { ...prev };
      delete copy[activeRole.id];
      return copy;
    });
  }

  async function saveCurrent(event: React.FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (savingRef.current || busy) return;
    setError(null);
    if (!validation.validate(event.currentTarget)) return;
    if (!creating && !currentDirty) return;
    const trimmed = activeDraft.name.trim();
    savingRef.current = true;
    setBusy(true);
    try {
      const config = {
        name: trimmed,
        instructions: activeDraft.instructions,
        writesCode: activeDraft.writesCode,
      };
      if (creating) {
        const created = await client.call("role.create", config);
        if (activeDraft.defaultModel) {
          onRoleDefaultModelChange(created.id, activeDraft.defaultModel);
        }
        onNotify?.(`Created role "${trimmed}"`);
        setPendingCreated(created);
        setCreateDraft({
          name: "",
          writesCode: true,
          defaultModel: defaultFallbackModel,
          instructions: "",
        });
        validation.reset();
        setActiveMode({ kind: "edit", id: created.id });
      } else if (activeRole && activeBaseline) {
        const configChanged = trimmed !== activeBaseline.name
          || activeDraft.writesCode !== activeBaseline.writesCode
          || activeDraft.instructions !== activeBaseline.instructions;
        const modelChanged = Boolean(activeDraft.defaultModel)
          && activeDraft.defaultModel !== activeBaseline.defaultModel;
        let updatedRole: Role | undefined;
        if (configChanged) {
          updatedRole = await client.call("role.update", { id: activeRole.id, config });
        }
        if (modelChanged) {
          onRoleDefaultModelChange(activeRole.id, activeDraft.defaultModel);
        }
        const savedDraft: RoleModalDraft = {
          name: updatedRole ? updatedRole.config.name : trimmed,
          writesCode: updatedRole ? updatedRole.config.writesCode !== false : activeDraft.writesCode,
          defaultModel: modelChanged ? activeDraft.defaultModel : activeBaseline.defaultModel,
          instructions: updatedRole ? updatedRole.config.instructions : activeDraft.instructions,
        };
        const pendingSync = buildPendingRoleSync(drafts[activeRole.id]?.pendingSync, {
          role: updatedRole ? { from: activeRole, expected: updatedRole } : undefined,
          defaultModel: modelChanged ? savedDraft.defaultModel : undefined,
        });
        setDrafts(prev => ({
          ...prev,
          [activeRole.id]: {
            draft: savedDraft,
            baseline: savedDraft,
            pendingSync,
          },
        }));
        validation.reset();
        onNotify?.(`Updated role "${savedDraft.name}"`);
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      savingRef.current = false;
      setBusy(false);
    }
  }

  function handleDelete(target: Role) {
    const fallbackIndex = allRoles.findIndex(item => item.id === target.id);
    confirm({
      title: "Delete role",
      message: `Delete the role "${target.config.name}"?${target.sourceLink ? " Its linked Markdown file on disk will be detached and kept intact." : ""}`,
      confirmLabel: "Delete role",
      danger: true,
    }, async () => {
      await client.call("role.delete", { id: target.id });
      const latestSnapshotRoles = client.store.getState().snapshot.roles;
      const latestPending = pendingCreatedRef.current;
      const prevDeleted = deletedIdsRef.current;
      const nextDeleted = prevDeleted.includes(target.id) ? prevDeleted : [...prevDeleted, target.id];
      const latestRoles = [
        ...latestSnapshotRoles,
        ...(latestPending && !latestSnapshotRoles.some(item => item.id === latestPending.id) ? [latestPending] : []),
      ].filter(item => !prevDeleted.includes(item.id));
      const liveIndex = latestRoles.findIndex(item => item.id === target.id);
      const index = liveIndex >= 0 ? liveIndex : Math.max(0, fallbackIndex);
      const remaining = latestRoles.filter(item => !nextDeleted.includes(item.id));
      onNotify?.(`Deleted role "${target.config.name}"`);
      setError(null);
      validation.reset();
      setDrafts(prev => {
        if (!(target.id in prev)) return prev;
        const copy = { ...prev };
        delete copy[target.id];
        return copy;
      });
      if (latestPending?.id === target.id) setPendingCreated(null);
      setDeletedIds(prev => prev.includes(target.id) ? prev : [...prev, target.id]);
      if (remaining.length === 0) {
        closingRef.current = true;
        onDone();
        return;
      }
      const neighbor = remaining[index] ?? remaining[index - 1] ?? remaining[0];
      setActiveMode({ kind: "edit", id: neighbor.id });
    });
  }

  return <ModalDialog
    className="home-team-dialog role-config-dialog"
    aria-label="Global Roles"
    busy={busy}
    initialFocus="#tpl-role-name"
    dismissOnBackdrop={!busy && !anyDirty && !creating}
    onDismiss={dismiss}
  >
    <form noValidate className="home-team-form" onSubmit={event => void saveCurrent(event)}>
      <fieldset disabled={busy} className="home-team-fieldset">
        <header className="home-team-head">
          <div className="home-team-head-left">
            <h2>Global Roles</h2>
            <span className="badge badge-green">1 · Base definitions</span>
            <span className="dim-copy home-team-head-summary">
              {allRoles.length} {allRoles.length === 1 ? "role" : "roles"} · Shared across projects
            </span>
          </div>
          <div className="home-team-head-right">
            <button
              type="button"
              className="btn btn-ghost btn-icon"
              disabled={busy}
              aria-label="Close role editor"
              onClick={dismiss}
            >
              <Icon name="close" size={16} />
            </button>
          </div>
        </header>

        <div className="home-team-body">
          <aside className="home-team-roster" aria-label="Global roles roster">
            <div className="role-roster-top">
              <div className="role-roster-top-row">
                <span className="home-team-roster-title">Roles ({visibleRoles.length})</span>
                <span className="dim-copy">Global base</span>
              </div>
              <label className="role-roster-search">
                <Icon name="search" size={14} />
                <input
                  type="search"
                  aria-label="Filter roles"
                  placeholder="Filter roles..."
                  value={query}
                  onChange={event => setQuery(event.currentTarget.value)}
                />
              </label>
              <div className="role-mini-filters" role="group" aria-label="Filter roles by access">
                {rosterFilters.map(item => <button
                  key={item.value}
                  type="button"
                  className={`role-mini-pill${accessFilter === item.value ? " active" : ""}`}
                  aria-pressed={accessFilter === item.value}
                  aria-label={item.ariaLabel}
                  title={item.title}
                  onClick={() => setAccessFilter(item.value)}
                >
                  {item.label}
                </button>)}
              </div>
            </div>

            <div className="home-team-roster-list" role="listbox" aria-label="Global roles">
              {visibleRoles.map((item, index) => {
                const state = effectiveDraft(item);
                const dirty = isRoleEntryDirty(item.id);
                const brokenLink = Boolean(item.sourceLink && item.sourceLink.status !== "intact");
                const usage = computeRoleUsage(item.id, snapshot);
                const modelOption = state.defaultModel ? profileMap.get(state.defaultModel) : undefined;
                const modelText = modelOption
                  ? [modelOption.model, modelOption.tier].filter(Boolean).join(" · ")
                  : "No model";
                const selected = !creating && activeRole?.id === item.id;
                const rowLabel = state.name.trim() || item.config.name;
                return <button
                  key={item.id}
                  type="button"
                  role="option"
                  aria-selected={selected}
                  className="home-team-role-btn"
                  onClick={() => selectRole(item.id)}
                  onKeyDown={event => {
                    let nextIndex = -1;
                    if (event.key === "ArrowDown") nextIndex = (index + 1) % visibleRoles.length;
                    else if (event.key === "ArrowUp") nextIndex = (index - 1 + visibleRoles.length) % visibleRoles.length;
                    else if (event.key === "Home") nextIndex = 0;
                    else if (event.key === "End") nextIndex = visibleRoles.length - 1;
                    if (nextIndex < 0) return;
                    event.preventDefault();
                    selectRole(visibleRoles[nextIndex].id);
                    const opts = event.currentTarget.parentElement?.querySelectorAll<HTMLButtonElement>('[role="option"]');
                    opts?.[nextIndex]?.focus();
                  }}
                >
                  <div className="home-team-role-row1">
                    <span className="home-team-role-name">
                      <span className={`dot ${state.writesCode ? "dot-green" : "dot-dim"}`} aria-hidden="true" />
                      <span className="home-team-role-label" title={rowLabel}>{rowLabel}</span>
                      {(dirty || brokenLink) && <span
                        className="dot dot-amber"
                        title={dirty && brokenLink ? "Unsaved changes · Broken link" : dirty ? "Unsaved changes" : "Broken link"}
                        aria-hidden="true"
                      />}
                    </span>
                    <span className={`badge${usage.total > 0 ? " badge-cyan" : ""} role-roster-count`}>{usage.total}</span>
                  </div>
                  <div className="home-team-role-row2">
                    <span className="home-team-role-model" title={modelText}>{modelText}</span>
                    <span className="home-team-role-startup">{state.writesCode ? "Code" : "Read-only"}</span>
                  </div>
                </button>;
              })}
              {visibleRoles.length === 0 && <p className="dim-copy home-team-roster-empty">
                {allRoles.length > 0 ? "No matching roles." : "No roles yet."}
              </p>}
            </div>

            <div className="home-team-roster-foot">
              <button
                type="button"
                className="btn btn-sm home-team-add-toggle"
                disabled={busy || creating}
                onClick={startNewRole}
              >
                <Icon name="plus" size={14} />
                <span>New role</span>
              </button>
            </div>
          </aside>

          <section className="home-team-detail" aria-label="Role editor">
            <div className="home-team-detail-head">
              <div className="role-modal-detail-title">
                <div className="role-modal-name-field">
                  <input
                    id="tpl-role-name"
                    className="input template-name-input"
                    aria-label="Role name"
                    placeholder="e.g. Reviewer"
                    required
                    disabled={busy}
                    value={activeDraft.name}
                    {...validation.field("name")}
                    onChange={event => updateActiveDraft({ name: event.currentTarget.value })}
                  />
                  {validation.error("name") && <span id={validation.errorId("name")} className="field-error">{validation.error("name")}</span>}
                </div>
                <span className="badge badge-green">1 · Global role</span>
                {!creating && activeRole?.sourceLink && <span
                  className={`badge ${activeRole.sourceLink.status === "intact" ? "badge-cyan" : "badge-amber"}`}
                  title={activeRole.sourceLink.originalPath}
                >
                  <Icon name="link" size={14} />
                  <span>{linkBadgeText(activeRole.sourceLink, false)}</span>
                </span>}
              </div>
              {!creating && activeRole && <button
                type="button"
                className="btn btn-danger-ghost btn-xs"
                disabled={busy || deleteBlocked}
                title={blockReason}
                onClick={() => handleDelete(activeRole)}
              >
                <Icon name="trash" size={14} />
                <span>Delete role</span>
              </button>}
            </div>

            <div className="home-team-detail-scroll">
              <div className="home-team-scope-banner green">
                <Icon name="globe" size={14} />
                <span>
                  {creating
                    ? "Global base role · Available to all projects once saved."
                    : activeUsage.total > 0
                      ? `Global base role · Currently used by ${formatRoleUsageBrief(activeUsage)}. Edits apply to all of them.`
                      : "Global base role · Not referenced by any project yet."}
                </span>
              </div>

              {!creating && activeRole && (activeRole.sourceLink || importLinksProblem) && <div
                className={`template-link-box${!activeRole.sourceLink || activeRole.sourceLink.status !== "intact" ? " warn" : ""}`}
              >
                <Icon name={!activeRole.sourceLink || activeRole.sourceLink.status !== "intact" ? "warning" : "link"} size={14} />
                <LinkState problem={importLinksProblem} link={activeRole.sourceLink} />
              </div>}

              <div className="template-role-settings">
                <div className="template-setting-box">
                  <span className="template-setting-label">Workspace access</span>
                  <div className="template-setting-control">
                    <div className="seg-tabs template-access-tabs" role="group" aria-label="Workspace access">
                      <button
                        type="button"
                        className={`seg-tab${activeDraft.writesCode ? " active" : ""}`}
                        aria-pressed={activeDraft.writesCode}
                        onClick={() => updateActiveDraft({ writesCode: true })}
                      >
                        <span className="dot dot-green" aria-hidden="true" />
                        <span>Code</span>
                      </button>
                      <button
                        type="button"
                        className={`seg-tab${!activeDraft.writesCode ? " active" : ""}`}
                        aria-pressed={!activeDraft.writesCode}
                        onClick={() => updateActiveDraft({ writesCode: false })}
                      >
                        <span className="dot dot-dim" aria-hidden="true" />
                        <span>Read-only</span>
                      </button>
                    </div>
                  </div>
                  <p className="dim-copy">
                    {activeDraft.writesCode
                      ? "Allowed to edit code, run tests and open PRs."
                      : "Read-only review or analysis; cannot edit repository files."}
                  </p>
                </div>

                <div className="template-setting-box">
                  <span className="template-setting-label">Default CLI Profile</span>
                  <div className="template-setting-control">
                    <div className="role-modal-combo combo-stacked">
                      <ModelCombobox
                        compact
                        ariaLabel={`Default model for ${displayName}`}
                        options={options}
                        value={activeDraft.defaultModel}
                        disabled={busy}
                        onChange={nextId => updateActiveDraft({ defaultModel: nextId })}
                      />
                    </div>
                  </div>
                  <p className="dim-copy">Pre-selected whenever you add this role to a project.</p>
                </div>
              </div>

              <div className="home-team-layer-card">
                <div className="home-team-layer-head">
                  <label htmlFor="tpl-role-instructions" className="home-team-layer-title">
                    <span>1 · Global role</span>
                    <span className="badge">Global base</span>
                    {lines > 0 && <span className="badge">{lines} {lines === 1 ? "line" : "lines"}</span>}
                  </label>
                  <span className="dim-copy">Markdown supported</span>
                </div>
                <div className="home-team-layer-body">
                  <textarea
                    id="tpl-role-instructions"
                    className="input template-role-textarea"
                    rows={10}
                    value={activeDraft.instructions}
                    placeholder="Define responsibilities, workflow standards and ## Prohibited actions..."
                    onChange={event => updateActiveDraft({ instructions: event.currentTarget.value })}
                  />
                  <p className="dim-copy home-team-layer-note">
                    Applied before 2 · Project rules and 3 · Project role rules. Rules under <code className="mono">## Prohibited actions</code> cannot be relaxed downstream.
                  </p>
                </div>
              </div>

              {!creating && activeRole && <section className="template-usage-card" aria-label="Role references">
                <div className="home-team-section-head">
                  <h4>Used by ({activeUsage.total})</h4>
                  {deleteBlocked
                    ? <span className="dim-copy">{blockReason}</span>
                    : <span className="badge badge-green">Safe to delete</span>}
                </div>
                {activeUsage.total === 0 ? <p className="dim-copy">Not used by any project yet.</p>
                  : <div className="template-ref-items">
                    {activeUsage.projects.map(project => onOpenProjectTeam && !project.closed ? <button
                      key={project.id}
                      type="button"
                      className="btn btn-xs"
                      onClick={() => onOpenProjectTeam(project.id, activeRole.id)}
                    >
                      <Icon name="folder" size={14} />
                      <span>{project.config.name}</span>
                      <Icon name="arrow-up-right" size={14} />
                    </button> : <span key={project.id} className="badge">{project.config.name}</span>)}
                  </div>}
              </section>}
            </div>
          </section>
        </div>

        {error && <div className="home-team-alert" role="alert">
          <Icon name="warning" size={14} />
          <span className="home-team-alert-text">{error}</span>
        </div>}

        <footer className="home-team-foot">
          <div className={`home-team-dirty${!creating && currentDirty ? " changed" : ""}`}>
            <span
              className={`dot ${(!creating && currentDirty) || otherDirtyNames.length > 0 ? "dot-amber" : creating ? "dot-dim" : "dot-green"}`}
              aria-hidden="true"
            />
            <span>
              {!creating && currentDirty
                ? `Unsaved changes (${displayName}): ${activeDiffs.join(" · ")}`
                : creating
                  ? "New global role"
                  : "Saved · Shared across projects"}
            </span>
            {otherDirtyNames.length > 0 && <span className="badge badge-amber">
              Also edited: {otherDirtyNames.join(", ")}
            </span>}
          </div>
          <div className="home-team-foot-actions">
            {!creating && currentDirty && <button type="button" className="btn btn-ghost btn-sm" disabled={busy} onClick={discardCurrent}>Discard</button>}
            <button type="button" className="btn btn-sm" disabled={busy} onClick={dismiss}>Close</button>
            <button type="submit" className="btn btn-sm btn-primary" disabled={busy || (!creating && !currentDirty)}>
              {busy ? "Saving..." : "Save role"}
            </button>
          </div>
        </footer>
      </fieldset>
    </form>
  </ModalDialog>;
}
