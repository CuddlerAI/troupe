import { Fragment, useId, useMemo, useRef, useState } from "react";
import type { ControlClient } from "./control-client";
import type {
  ImportLink,
  Manager,
  Project,
  ProjectBoardState,
  Role,
  SkillSelection,
  Snapshot,
  Team,
  TeamRole,
} from "./generated/contract";
import { Icon } from "./icons";
import { machineLabel } from "./machine-label";
import { alignedOrder, alignedRoles, AlignmentAlert, alignManagerModels, hasLockedModel, modelConflicts } from "./plain-folder-models";
import { ModalDialog } from "./modal-dialog";
import {
  buildModelOptions,
  closestModel,
  customProfileName,
  ModelCombobox,
  ProfileModelSpec,
  resolveProfileId,
  type ModelOption,
} from "./model-spec";
import { composePrompt, promptLayers, ruleConflict } from "./prompt-layers";
import { formatRoleCountBadge, formatRoleStartup, roleStartupCounts } from "./role-startup";
import { RpcError } from "./rpc";
import { RepoCommandApprovals, RepoConfigStatus, RepoRoleResolution, repoConfigPathWarnings, repoRoleForMember } from "./repo-config-ui";
import { SkillPicker } from "./skill-packs";
import type { Notify } from "./toast-stack";

type DetailTab = "instructions" | "models" | "skills";
type InstructionStep = (typeof instructionSteps)[number];

const detailTabs: readonly DetailTab[] = ["instructions", "models", "skills"];
const instructionSteps = ["role", "project", "projectRole", "final"] as const;

export interface RoleUsage {
  projects: Project[];
  total: number;
}

export function computeRoleUsage(roleId: string, snapshot: Snapshot): RoleUsage {
  const projectIds = new Set(snapshot.teams
    .filter(team => team.projectId && team.config.roles.some(member => member.roleId === roleId))
    .map(team => team.projectId));
  const projects = snapshot.projects.filter(project => projectIds.has(project.id));
  return { projects, total: projects.length };
}

export function formatRoleUsageBrief(usage: RoleUsage): string {
  if (usage.total === 0) return "Unused";
  return usage.total === 1 ? "1 project" : String(usage.total) + " projects";
}

export interface PendingRoleSync {
  role?: { from: Role; expected: Role };
  defaultModel?: string;
}

export interface RoleDraftEntry<TDraft> {
  draft: TDraft;
  baseline: TDraft;
  pendingSync?: PendingRoleSync;
}

export function sameRoleConfig(a: Role, b: Role): boolean {
  return a.config.name === b.config.name
    && (a.config.writesCode !== false) === (b.config.writesCode !== false)
    && a.config.instructions === b.config.instructions;
}

export function buildPendingRoleSync(
  previous: PendingRoleSync | undefined,
  update: { role?: { from: Role; expected: Role }; defaultModel?: string },
): PendingRoleSync | undefined {
  const role = update.role ?? previous?.role;
  const defaultModel = update.defaultModel ?? previous?.defaultModel;
  return role || defaultModel !== undefined ? { role, defaultModel } : undefined;
}

export function isPendingRoleSynced(
  pendingSync: PendingRoleSync | undefined,
  liveRole: Role,
  liveDefault: string,
): boolean {
  if (!pendingSync) return true;
  const roleSynced = !pendingSync.role || (
    liveRole !== pendingSync.role.from
    && (sameRoleConfig(liveRole, pendingSync.role.expected)
      || !sameRoleConfig(liveRole, pendingSync.role.from))
  );
  const defaultSynced = pendingSync.defaultModel === undefined
    || liveDefault === pendingSync.defaultModel;
  return roleSynced && defaultSynced;
}

export function shouldDropRoleDraftEntry<TDraft>(
  entry: RoleDraftEntry<TDraft>,
  liveRole: Role | undefined,
  liveDefault: string,
  liveDraft: TDraft | undefined,
  isDirty: (draft: TDraft, baseline: TDraft) => boolean,
  sameRaw: (a: TDraft, b: TDraft) => boolean,
): boolean {
  if (!liveRole || !liveDraft) return true;
  if (isDirty(entry.draft, entry.baseline)) return false;
  if (entry.pendingSync) return isPendingRoleSynced(entry.pendingSync, liveRole, liveDefault);
  return !sameRaw(entry.baseline, liveDraft);
}

export function discardRoleDraftEntry<TDraft>(
  entry: RoleDraftEntry<TDraft>,
): RoleDraftEntry<TDraft> | null {
  if (!entry.pendingSync) return null;
  return { ...entry, draft: entry.baseline };
}

interface RoleInlineState {
  writesCode: boolean;
  defaultModel: string;
  instructions: string;
}

type RoleInlineDraftEntry = RoleDraftEntry<RoleInlineState>;

interface ProjectRulesEdit {
  draft: string;
  baseline: string;
  pendingLiveRules?: { from: string; expected: string };
}

function sameRoleInline(a: RoleInlineState, b: RoleInlineState) {
  return a.writesCode === b.writesCode && a.defaultModel === b.defaultModel && a.instructions === b.instructions;
}

function sameOrder(a: readonly string[], b: readonly string[]) {
  return a.length === b.length && a.every((item, index) => item === b[index]);
}

function sameSkills(a: readonly SkillSelection[], b: readonly SkillSelection[]) {
  if (a.length !== b.length) return false;
  const keys = new Set(a.map(item => `${item.packId}\n${item.skill}`));
  return b.every(item => keys.has(`${item.packId}\n${item.skill}`));
}

function sameMember(a: TeamRole, b: TeamRole) {
  return a.count === b.count
    && a.overrides === b.overrides
    && sameOrder(a.cliOrder, b.cliOrder)
    && sameSkills(a.skills, b.skills);
}

export function countTextLines(text: string) {
  const trimmed = text.trim();
  return trimmed ? trimmed.split("\n").length : 0;
}

function isCliOrder(items: string[]): items is TeamRole["cliOrder"] {
  return items.length > 0;
}

function formatCompactProfile(option: ModelOption) {
  return [option.model, option.tier, option.flagsText, customProfileName(option)].filter(Boolean).join(" · ");
}

function formatSaveError(err: unknown) {
  if (err instanceof RpcError && err.code === 1001) {
    const rule = err.data && typeof err.data === "object" && "rule" in err.data ? err.data.rule : null;
    return `Rule conflict (1001). Cannot relax a prohibited action${typeof rule === "string" ? `: ${rule}` : "."}`;
  }
  return err instanceof Error ? err.message : String(err);
}

function sourceLinkBadgeClass(link: ImportLink) {
  return link.status === "intact" ? "badge-cyan" : "badge-amber";
}

async function copyComposedPrompt(text: string, onNotify?: Notify) {
  try {
    await navigator.clipboard.writeText(text);
    onNotify?.("Prompt copied.", "success");
  } catch {
    onNotify?.("Clipboard unavailable. Select the prompt to copy it manually.", "error", text);
  }
}

function ProfileOrder({ member, name, profiles, profileIds, preferredMachineId, disabled, change }: {
  member: TeamRole;
  name: string;
  profiles: ModelOption[];
  profileIds: Set<string>;
  preferredMachineId?: string;
  disabled: boolean;
  change(order: TeamRole["cliOrder"]): void;
}) {
  const order = member.cliOrder;
  const available = profiles.filter(profile => !order.includes(profile.id));
  function commitOrder(candidates: string[]) {
    const trimmed = candidates.slice(0, 5);
    if (!isCliOrder(trimmed) || sameOrder(trimmed, order)) return;
    change(trimmed);
  }
  function select(index: number, id: string) {
    if (order[index] === id) return;
    const next = [...order];
    const previous = next.indexOf(id);
    if (previous >= 0) {
      if (!profileIds.has(order[index])) {
        next[index] = id;
        next.splice(previous, 1);
      } else {
        next[previous] = order[index];
        next[index] = id;
      }
      commitOrder(next);
      return;
    }
    next[index] = id;
    commitOrder(next);
  }
  function move(index: number, delta: -1 | 1) {
    const target = index + delta;
    if (target < 0 || target >= order.length) return;
    const next = [...order];
    const current = next[index];
    next[index] = next[target];
    next[target] = current;
    commitOrder(next);
  }
  function remove(index: number) {
    if (index <= 0) return;
    commitOrder(order.filter((_, i) => i !== index));
  }
  function add(nextId: string) {
    if (order.length >= 5 || order.includes(nextId)) return;
    commitOrder([...order, nextId]);
  }
  const hasMissing = order.some(id => !profileIds.has(id));
  return <div className="home-profile-order combo-stacked">
    {order.map((id, index) => {
      const missing = !profileIds.has(id);
      return <div className="home-profile-slot" key={index}>
        <span className={`home-team-tier-label${index === 0 ? " primary" : ""}`}>
          {index === 0 ? "Primary" : `Fallback ${index}`}
        </span>
        <div className="home-profile-slot-row">
          <ModelCombobox
            compact
            preferredMachineId={preferredMachineId}
            ariaLabel={`${name} model ${index + 1}`}
            value={missing ? "" : id}
            placeholder={missing ? "Unavailable profile" : undefined}
            options={profiles}
            disabled={disabled}
            onChange={nextId => select(index, nextId)}
          />
          <div className={`home-team-slot-actions${order.length > 1 ? " multi" : ""}`}>
            {order.length > 1 && <>
              <button
                type="button"
                className="btn btn-ghost btn-icon-xs"
                disabled={disabled || index === 0}
                aria-label={`Move ${name} model ${index + 1} up`}
                onClick={() => move(index, -1)}
              >
                <Icon name="arrow-up" size={14} />
              </button>
              <button
                type="button"
                className="btn btn-ghost btn-icon-xs"
                disabled={disabled || index === order.length - 1}
                aria-label={`Move ${name} model ${index + 1} down`}
                onClick={() => move(index, 1)}
              >
                <Icon name="arrow-down" size={14} />
              </button>
            </>}
            {index > 0 && <button
              type="button"
              className="btn btn-danger-ghost btn-icon-xs"
              disabled={disabled}
              aria-label={`Remove ${name} fallback ${index}`}
              onClick={() => remove(index)}
            >
              <Icon name="close" size={14} />
            </button>}
          </div>
        </div>
      </div>;
    })}
    {available.length > 0 && order.length < 5 && <div className="home-profile-slot home-profile-slot-add">
      <span className="home-team-tier-label">+ Tier {order.length + 1}</span>
      <div className="home-profile-slot-row">
        <ModelCombobox
          compact
          preferredMachineId={preferredMachineId}
          ariaLabel={`Add ${name} fallback model`}
          value=""
          placeholder="Add fallback model..."
          options={available}
          disabled={disabled}
          onChange={nextId => add(nextId)}
        />
        <div className={`home-team-slot-actions${order.length > 1 ? " multi" : ""}`} aria-hidden="true" />
      </div>
    </div>}
    {hasMissing && <p className="home-team-inline-warn">
      <Icon name="warning" size={14} />
      <span>Replace unavailable profiles before saving.</span>
    </p>}
  </div>;
}

export interface TeamConfigDialogProps {
  client: ControlClient;
  initialRoleId?: string | null;
  snapshot: Snapshot;
  controlMachineId: string | null;
  roleDefaultModels: Record<string, string>;
  onRoleDefaultModelChange?(roleId: string, profileId: string): void;
  catalog: Role[];
  profiles: ModelOption[];
  preferredMachineId?: string;
  roles: TeamRole[];
  savedRoles: TeamRole[];
  saving: boolean;
  error: string | null;
  onChangeRoles(roles: TeamRole[]): void;
  onClearError?(): void;
  onDiscard(): void;
  onClose(): void;
  onSaved?(): void;
  onSaveTeam(confirmRepoConfigPaths?: boolean): Promise<boolean>;
  onNotify?: Notify;
  revision: number;
  project: Project;
  managers: Manager[];
  selectedManagerId: string;
  teams: ReadonlyMap<string, Team>;
  boardReady: boolean;
  retrying: boolean;
  onSelectManager(id: string): void;
  onRetryBoard(): void;
  onRepoProjectUpdated?(project: Project, syncRoles?: boolean): Promise<void> | void;
  board?: ProjectBoardState;
}

export function TeamConfigDialog(props: TeamConfigDialogProps) {
  const {
    client,
    initialRoleId,
    revision,
    project,
    managers,
    selectedManagerId,
    teams,
    boardReady,
    retrying,
    board,
    onSelectManager,
    onRetryBoard,
    snapshot,
    controlMachineId,
    roleDefaultModels,
    onRoleDefaultModelChange,
    catalog,
    profiles,
    preferredMachineId,
    roles,
    savedRoles,
    saving,
    error,
    onChangeRoles,
    onClearError,
    onDiscard,
    onClose,
    onSaveTeam,
    onNotify,
  } = props;
  const idPrefix = useId();
  const closeButtonRef = useRef<HTMLButtonElement>(null);
  const savingRef = useRef(false);
  const [alignManager, setAlignManager] = useState(false);
  const [selectedRoleId, setSelectedRoleId] = useState<string | null>(() => initialRoleId ?? null);
  const [activeTab, setActiveTab] = useState<DetailTab>("instructions");
  const [activeStep, setActiveStep] = useState<InstructionStep>("projectRole");
  const [addOpen, setAddOpen] = useState(false);
  const [roleDrafts, setRoleDrafts] = useState<Record<string, RoleInlineDraftEntry>>({});
  const [projectRulesEdit, setProjectRulesEdit] = useState<ProjectRulesEdit | null>(null);
  const [inlineSaving, setInlineSaving] = useState(false);
  const [inlineError, setInlineError] = useState<{ message: string; kind: "ruleConflict" | "repoConflict" | "error" } | null>(null);
  const [repoProject, setRepoProjectState] = useState<{ from: Project; value: Project } | null>(null);
  const [repoRoleBusy, setRepoRoleBusy] = useState(false);
  const [repoRoleError, setRepoRoleError] = useState("");
  const [confirmRepoConfigPaths, setConfirmRepoConfigPaths] = useState(false);
  const [repoConfigWarnings, setRepoConfigWarnings] = useState<string[]>([]);

  const currentProject = repoProject?.from === project ? repoProject.value : project;
  async function setRepoProject(updated: Project, syncRoles = true) {
    const selectedRepoRole = selectedRoleId ? repoRoleForMember(currentProject, selectedRoleId) : undefined;
    const updatedRepoRole = selectedRepoRole && updated.repoRoles?.find(item => item.role === selectedRepoRole.role);
    if (updatedRepoRole?.roleId) setSelectedRoleId(updatedRepoRole.roleId);
    setRepoProjectState({ from: project, value: updated });
    await props.onRepoProjectUpdated?.(updated, syncRoles);
  }

  async function applyRepoReload(updated: Project) {
    setProjectRulesEdit(null);
    setRoleDrafts({});
    setInlineError(null);
    setConfirmRepoConfigPaths(false);
    setRepoConfigWarnings([]);
    setRepoRoleError("");
    onClearError?.();
    await setRepoProject(updated, true);
  }

  async function reloadRepoConfig() {
    if (repoRoleBusy) return;
    setRepoRoleBusy(true);
    setRepoRoleError("");
    try {
      const updated = await client.call("project.reloadRepoConfig", { projectId: project.id });
      await applyRepoReload(updated);
    } catch (err) {
      setRepoRoleError(err instanceof Error ? err.message : String(err));
    } finally {
      setRepoRoleBusy(false);
    }
  }

  const catalogMap = useMemo(() => new Map(catalog.map(role => [role.id, role])), [catalog]);
  const profileMap = new Map(profiles.map(profile => [profile.id, profile]));
  const profileIds = new Set(profileMap.keys());
  const packIds = new Set(snapshot.skillPacks.map(pack => pack.id));
  const savedRoleMap = new Map(savedRoles.map(item => [item.roleId, item]));
  const roleName = (roleId: string) => catalogMap.get(roleId)?.config.name ?? roleId;
  const liveDefaultModel = (roleId: string) => resolveProfileId([roleDefaultModels[roleId], profiles[0]?.id], profileIds);
  const liveRoleState = (role: Role): RoleInlineState => ({
    writesCode: role.config.writesCode !== false,
    defaultModel: liveDefaultModel(role.id),
    instructions: role.config.instructions,
  });

  const staleRoleDraftIds = Object.entries(roleDrafts)
    .filter(([roleId, entry]) => {
      const liveRole = catalogMap.get(roleId);
      return shouldDropRoleDraftEntry(
        entry,
        liveRole,
        liveDefaultModel(roleId),
        liveRole ? liveRoleState(liveRole) : undefined,
        (draft, baseline) => !sameRoleInline(draft, baseline),
        sameRoleInline,
      );
    })
    .map(([roleId]) => roleId);
  if (staleRoleDraftIds.length > 0) {
    const nextDrafts = { ...roleDrafts };
    for (const id of staleRoleDraftIds) delete nextDrafts[id];
    setRoleDrafts(nextDrafts);
  }

  const liveProjectRules = currentProject.config.rules ?? "";
  if (
    projectRulesEdit
    && projectRulesEdit.draft === projectRulesEdit.baseline
    && (projectRulesEdit.pendingLiveRules !== undefined
      ? (liveProjectRules === projectRulesEdit.pendingLiveRules.expected
        || liveProjectRules !== projectRulesEdit.pendingLiveRules.from)
      : liveProjectRules !== projectRulesEdit.baseline)
  ) {
    setProjectRulesEdit(null);
  }

  function effectiveRoleState(role: Role): RoleInlineState {
    return roleDrafts[role.id]?.draft ?? liveRoleState(role);
  }

  function isRoleInlineDirty(roleId: string) {
    const entry = roleDrafts[roleId];
    return Boolean(entry && catalogMap.has(roleId) && !sameRoleInline(entry.draft, entry.baseline));
  }

  function isMemberRowDirty(item: TeamRole) {
    const saved = savedRoleMap.get(item.roleId);
    return !saved || !sameMember(saved, item);
  }

  function updateRoleDraft(role: Role, patch: Partial<RoleInlineState>) {
    if ("instructions" in patch) setInlineError(null);
    const effectivePatch = !onRoleDefaultModelChange && "defaultModel" in patch
      ? { ...patch, defaultModel: undefined }
      : patch;
    const currentEntry = roleDrafts[role.id];
    const baseline = currentEntry?.baseline ?? liveRoleState(role);
    const current = currentEntry?.draft ?? baseline;
    const next: RoleInlineState = {
      writesCode: effectivePatch.writesCode ?? current.writesCode,
      defaultModel: effectivePatch.defaultModel ?? current.defaultModel,
      instructions: effectivePatch.instructions ?? current.instructions,
    };
    setRoleDrafts(prev => {
      if (sameRoleInline(next, baseline) && !currentEntry?.pendingSync) {
        if (!(role.id in prev)) return prev;
        const copy = { ...prev };
        delete copy[role.id];
        return copy;
      }
      return {
        ...prev,
        [role.id]: {
          draft: next,
          baseline,
          pendingSync: currentEntry?.pendingSync,
        },
      };
    });
  }

  function updateProjectRules(nextValue: string) {
    setInlineError(null);
    const baseline = projectRulesEdit?.baseline ?? liveProjectRules;
    if (nextValue === baseline && projectRulesEdit?.pendingLiveRules === undefined) {
      setProjectRulesEdit(null);
      return;
    }
    setProjectRulesEdit({
      draft: nextValue,
      baseline,
      pendingLiveRules: projectRulesEdit?.pendingLiveRules,
    });
  }

  const availableRoles = catalog.filter(role => !roles.some(member => member.roleId === role.id));
  const member = roles.find(item => item.roleId === selectedRoleId) ?? roles[0] ?? null;
  const memberRepoRole = member ? repoRoleForMember(currentProject, member.roleId) : undefined;
  const memberRole = member ? catalogMap.get(member.roleId) : undefined;
  const memberName = memberRepoRole?.name ?? (member ? roleName(member.roleId) : "");
  const memberRoleState = memberRole ? effectiveRoleState(memberRole) : undefined;
  const memberWritesCode = memberRepoRole ? memberRepoRole.writesCode : memberRoleState ? memberRoleState.writesCode : true;
  const projectOnly = memberRepoRole?.status === "projectOnly";
  const memberRoleInstructions = projectOnly ? "" : memberRoleState?.instructions ?? "";
  const memberRoleLines = countTextLines(memberRoleInstructions);
  const memberOverrideLines = member ? countTextLines(member.overrides) : 0;
  const effectiveProjectRules = projectRulesEdit ? projectRulesEdit.draft : liveProjectRules;
  const projectRulesLines = countTextLines(effectiveProjectRules);

  const missingRole = roles.some(item => !catalogMap.has(item.roleId) && !repoRoleForMember(currentProject, item.roleId));
  const missingProfile = roles.some(item => item.cliOrder.some(id => !profileIds.has(id)));
  const deletedSkillPack = roles.some(item => item.skills.some(sel => !packIds.has(sel.packId)));
  const manager = snapshot.managers.find(item => item.id === selectedManagerId) ?? managers.find(item => item.id === selectedManagerId);
  const managerOrder = alignManager && manager ? alignedOrder(profiles, manager.config.cliOrder) : manager?.config.cliOrder;
  const { managerLocked, teamLocked, subject } = modelConflicts(profiles, managerOrder, roles);
  const invalid = missingRole || missingProfile || deletedSkillPack || managerLocked || teamLocked;
  const validationIssue = missingProfile ? "Replace unavailable profiles before saving."
    : deletedSkillPack ? "Remove skills from deleted packs before saving."
    : missingRole ? "Remove deleted roles before saving."
    : null;

  const dirtyRoles = catalog.filter(role => isRoleInlineDirty(role.id));
  const teamDirty = roles.length !== savedRoles.length || roles.some(isMemberRowDirty);
  const projectRulesDirty = Boolean(projectRulesEdit && projectRulesEdit.draft !== projectRulesEdit.baseline);
  const anyDirty = dirtyRoles.length > 0 || teamDirty || projectRulesDirty || alignManager;

  const selectedRoleDirty = memberRole ? isRoleInlineDirty(memberRole.id) : false;
  const selectedMemberSavedOverrides = member ? (savedRoleMap.get(member.roleId)?.overrides ?? "") : "";
  const selectedMemberOverrideDirty = member ? member.overrides !== selectedMemberSavedOverrides : false;
  const memberUsage = memberRole ? computeRoleUsage(memberRole.id, snapshot) : null;

  const customizedCount = roles.filter(item => item.overrides.trim().length > 0).length;
  const hasPrestart = roles.some(item => item.count > 0);
  const hasPickableSkills = snapshot.skillPacks.some(pack => pack.skills.some(skill => skill.enabled && !skill.conflict));

  const conflict = useMemo(() => {
    for (const item of roles) {
      const role = catalogMap.get(item.roleId);
      const instructions = roleDrafts[item.roleId]?.draft.instructions ?? role?.config.instructions ?? "";
      const repoRole = repoRoleForMember(currentProject, item.roleId);
      const issue = ruleConflict(promptLayers(repoRole?.status === "projectOnly" ? "" : instructions, effectiveProjectRules, item.overrides));
      if (issue) return `Rule conflict (1001) for ${repoRole?.name ?? role?.config.name ?? item.roleId}. ${issue}`;
    }
    return null;
  }, [roles, catalogMap, roleDrafts, effectiveProjectRules, currentProject]);
  const busy = saving || inlineSaving;
  const displayError = conflict ?? inlineError?.message ?? error;
  const saveDisabled = busy || !boardReady || invalid || !anyDirty || Boolean(conflict || inlineError?.kind === "ruleConflict" || inlineError?.kind === "repoConflict");

  function dismiss() {
    if (!busy) onClose();
  }

  function updateMember(roleId: string, patch: Partial<TeamRole>) {
    if ("overrides" in patch) setInlineError(null);
    onChangeRoles(roles.map(item => item.roleId === roleId ? { ...item, ...patch } : item));
  }

  function addRole(roleId: string) {
    if (busy || !profiles.length) return;
    setInlineError(null);
    const preferredDefault = roleDrafts[roleId]?.draft.defaultModel ?? roleDefaultModels[roleId];
    const preferred = resolveProfileId([preferredDefault, profiles[0]?.id], profileIds);
    const primary = profileMap.get(preferred)?.lockReason ? closestModel(profiles, preferred)?.id ?? preferred : preferred;
    onChangeRoles([...roles, { roleId, count: 0, overrides: "", skills: [], cliOrder: [primary] }]);
    setSelectedRoleId(roleId);
    setAddOpen(false);
  }

  function removeRole(roleId: string) {
    setInlineError(null);
    const index = roles.findIndex(item => item.roleId === roleId);
    const next = roles.filter(item => item.roleId !== roleId);
    if (next.length === 0) closeButtonRef.current?.focus();
    onChangeRoles(next);
    if (member?.roleId === roleId) {
      const neighbor = next[index] ?? next[index - 1] ?? null;
      setSelectedRoleId(neighbor?.roleId ?? null);
    }
  }

  function setAllOnDemand() {
    if (!hasPrestart) return;
    onChangeRoles(roles.map(item => item.count === 0 ? item : { ...item, count: 0 }));
  }

  function handleDiscard() {
    setAlignManager(false);
    setAddOpen(false);
    setInlineError(null);
    setRoleDrafts(prev => {
      const retained: Record<string, RoleInlineDraftEntry> = {};
      for (const [roleId, entry] of Object.entries(prev)) {
        const nextEntry = discardRoleDraftEntry(entry);
        if (nextEntry) retained[roleId] = nextEntry;
      }
      return retained;
    });
    setProjectRulesEdit(prev => prev?.pendingLiveRules !== undefined ? { ...prev, draft: prev.baseline } : null);
    onDiscard();
    if (selectedRoleId && !savedRoles.some(item => item.roleId === selectedRoleId)) {
      setSelectedRoleId(savedRoles[0]?.roleId ?? null);
    }
  }

  function handleSelectManager(nextId: string) {
    if (!boardReady || busy) return;
    setSelectedRoleId(null);
    setAddOpen(false);
    setInlineError(null);
    setAlignManager(false);
    onSelectManager(nextId);
  }

  async function saveAll(confirmPaths = false) {
    if (savingRef.current || saveDisabled) return;

    savingRef.current = true;
    setInlineSaving(true);
    setInlineError(null);
    onClearError?.();

    const savedRoleNames: string[] = [];
    let savedTeam = false;
    let savedRules = false;
    try {
      for (const role of dirtyRoles) {
        const entry = roleDrafts[role.id];
        if (!entry || sameRoleInline(entry.draft, entry.baseline)) continue;
        const configChanged = entry.draft.instructions !== entry.baseline.instructions
          || entry.draft.writesCode !== entry.baseline.writesCode;
        const modelChanged = Boolean(onRoleDefaultModelChange && entry.draft.defaultModel && entry.draft.defaultModel !== entry.baseline.defaultModel);
        let updatedRole: Role | undefined;
        if (configChanged) {
          updatedRole = await client.call("role.update", {
            id: role.id,
            config: {
              name: role.config.name,
              instructions: entry.draft.instructions,
              writesCode: entry.draft.writesCode,
            },
          });
        }
        if (modelChanged) {
          onRoleDefaultModelChange?.(role.id, entry.draft.defaultModel);
        }
        const savedState: RoleInlineState = {
          writesCode: updatedRole ? updatedRole.config.writesCode !== false : entry.draft.writesCode,
          defaultModel: modelChanged ? entry.draft.defaultModel : entry.baseline.defaultModel,
          instructions: updatedRole ? updatedRole.config.instructions : entry.draft.instructions,
        };
        const pendingSync = buildPendingRoleSync(entry.pendingSync, {
          role: updatedRole ? { from: role, expected: updatedRole } : undefined,
          defaultModel: modelChanged ? savedState.defaultModel : undefined,
        });
        setRoleDrafts(prev => ({
          ...prev,
          [role.id]: {
            draft: savedState,
            baseline: savedState,
            pendingSync,
          },
        }));
        savedRoleNames.push(updatedRole?.config.name ?? role.config.name);
      }

      if (teamDirty) {
        const ok = await onSaveTeam(confirmPaths);
        if (!ok) return;
        savedTeam = true;
      }

      if (alignManager) {
        await alignManagerModels(client, selectedManagerId, profiles);
        setAlignManager(false);
      }

      if (projectRulesDirty) {
        const latestProject = savedTeam && currentProject.repoConfigMode === "repo"
          ? await client.call("project.get", { id: project.id })
          : client.store.getState().snapshot.projects.find(item => item.id === project.id) ?? currentProject;
        const updatedProject = await client.call("project.update", {
          id: project.id,
          config: { ...latestProject.config, rules: effectiveProjectRules },
          ...(currentProject.repoConfigMode === "repo" && latestProject.repoConfigFingerprint
            ? { expectedRepoConfigFingerprint: latestProject.repoConfigFingerprint }
            : {}),
          ...(confirmPaths ? { confirmRepoConfigPaths: true } : {}),
        });
        const savedRulesValue = updatedProject.config.rules ?? effectiveProjectRules;
        setProjectRulesEdit({
          draft: savedRulesValue,
          baseline: savedRulesValue,
          pendingLiveRules: { from: liveProjectRules, expected: savedRulesValue },
        });
        savedRules = true;
      }

      if (savedRoleNames.length > 0 || savedRules) {
        const parts: string[] = [];
        if (savedRoleNames.length > 0) parts.push(`Global role (${savedRoleNames.join(", ")})`);
        if (savedTeam) parts.push("Project roles");
        if (savedRules) parts.push("Project rules");
        if (parts.length === 1 && savedRoleNames.length === 1) {
          onNotify?.(`Updated role "${savedRoleNames[0]}"`);
        } else if (parts.length === 1 && savedRules) {
          onNotify?.(`Updated project rules for "${currentProject.config.name}"`);
        } else {
          onNotify?.(`Saved ${parts.join(" + ")}`);
        }
      }
      props.onSaved?.();
      onClose();
    } catch (err) {
      const pathWarnings = repoConfigPathWarnings(err);
      const kind = err instanceof RpcError && err.code === 1001 ? "ruleConflict"
        : err instanceof RpcError && err.code === 1008 ? "repoConflict" : "error";
      const message = kind === "repoConflict"
        ? "The repository configuration changed. Reload .troupe/ before saving."
        : pathWarnings
          ? `The export contains local absolute paths. ${pathWarnings.join(" ")}`
          : formatSaveError(err);
      if (pathWarnings) setConfirmRepoConfigPaths(true);
      setRepoConfigWarnings(pathWarnings ?? []);
      setInlineError({ message, kind });
    } finally {
      savingRef.current = false;
      setInlineSaving(false);
    }
  }

  const layers = promptLayers(memberRoleInstructions, effectiveProjectRules, member?.overrides ?? "");
  const composedDisplayLayers = layers.filter(layer => layer.text.trim());
  const composedCopyText = composePrompt(layers);
  const steps = [
    { key: "role", tone: "green", sub: projectOnly ? "Skipped for Project-only role" : "Shared across projects", lines: memberRoleLines, dirty: selectedRoleDirty },
    { key: "project", tone: "cyan", sub: `Optional · All roles in ${currentProject.config.name}${currentProject.repoConfigMode === "repo" ? " · .troupe/rules.md" : ""}`, lines: projectRulesLines, dirty: projectRulesDirty },
    { key: "projectRole", tone: "violet", sub: `Optional · Only ${memberName} in ${currentProject.config.name}${currentProject.repoConfigMode === "repo" ? ` · .troupe/roles/${memberRepoRole?.role ?? member?.roleId}.md` : ""}`, lines: memberOverrideLines, dirty: selectedMemberOverrideDirty },
  ] as const;

  const rulesIndex = activeStep === "project" ? 1 : 2;
  const rulesLayer = layers[rulesIndex];
  const rulesTone = steps[rulesIndex].tone;
  function changeRules(value: string) {
    if (activeStep === "project") updateProjectRules(value);
    else if (member) updateMember(member.roleId, { overrides: value });
  }

  const primaryOption = member ? profileMap.get(member.cliOrder[0]) : undefined;
  const primaryCustomLabel = primaryOption ? customProfileName(primaryOption) : null;
  const selectedHasInvalidProfile = member ? member.cliOrder.some(id => !profileIds.has(id)) : false;
  const selectedHasDeletedPack = member ? member.skills.some(sel => !packIds.has(sel.packId)) : false;

  const startupId = `${idPrefix}-startup`;
  const roleInstId = `${idPrefix}-role-inst`;
  const rulesId = `${idPrefix}-rules`;
  const dialogLabel = `${currentProject.config.name} Roles`;

  function handleStepKeyDown(event: React.KeyboardEvent<HTMLButtonElement>, index: number) {
    let nextIndex = -1;
    if (event.key === "ArrowRight") nextIndex = (index + 1) % instructionSteps.length;
    else if (event.key === "ArrowLeft") nextIndex = (index - 1 + instructionSteps.length) % instructionSteps.length;
    else if (event.key === "Home") nextIndex = 0;
    else if (event.key === "End") nextIndex = instructionSteps.length - 1;
    if (nextIndex < 0) return;
    event.preventDefault();
    setActiveStep(instructionSteps[nextIndex]);
    const tabs = event.currentTarget.parentElement?.querySelectorAll<HTMLButtonElement>('[role="tab"]');
    tabs?.[nextIndex]?.focus();
  }

  return <ModalDialog
    className="home-team-dialog"
    aria-label={dialogLabel}
    busy={busy}
    initialFocus={'.home-team-role-btn[aria-selected="true"]'}
    dismissOnBackdrop={!busy && !anyDirty}
    onDismiss={dismiss}
  >
    <form className="home-team-form" onSubmit={event => {
      event.preventDefault();
      void saveAll();
    }}>
      <fieldset disabled={busy} className="home-team-fieldset">
        <header className="home-team-head">
          <div className="home-team-head-left">
            <h2 title={dialogLabel}>{dialogLabel}</h2>
            <span className="dim-copy home-team-head-summary">
              {roles.length} {roles.length === 1 ? "role" : "roles"} · {customizedCount} with project role rules
            </span>
          </div>
          <div className="home-team-head-right">
            {managers.length > 1 && <label className="home-team-manager">
              <span>Manager</span>
              <select className="input home-team-select" value={selectedManagerId} disabled={busy || !boardReady}
                onChange={event => handleSelectManager(event.currentTarget.value)}>
                {managers.map(manager => {
                  const missing = !teams.has(manager.config.defaultTeamId);
                  return <option key={manager.id} value={manager.id} disabled={missing}>
                    {manager.config.name}{missing && " (roles unavailable)"}
                  </option>;
                })}
              </select>
            </label>}
            <button type="button" ref={closeButtonRef} className="btn btn-ghost btn-icon" disabled={busy} aria-label="Close roles editor" onClick={dismiss}>
              <Icon name="close" size={16} />
            </button>
          </div>
        </header>

        <div className="home-team-scroll-area">
          {subject && <AlignmentAlert options={profiles} subject={subject} busy={busy}
            machineName={machineLabel(snapshot.machines, controlMachineId, currentProject.config.primaryMachineId)}
            onAlign={() => {
              if (managerLocked) setAlignManager(true);
              if (teamLocked) onChangeRoles(alignedRoles(profiles, roles));
            }} />}
          {currentProject.repoConfigMode === "repo" && <RepoConfigStatus
            client={client}
            project={currentProject}
            board={board}
            compact
            onProject={applyRepoReload}
          />}
          {currentProject.repoConfigMode === "repo" && <RepoCommandApprovals
            client={client}
            project={currentProject}
            compact
            onProject={updated => setRepoProject(updated, false)}
          />}
          {repoRoleError && <div className="home-team-alert" role="alert"><Icon name="warning" size={14} /><span className="home-team-alert-text">{repoRoleError}</span></div>}

          {(displayError || (!boardReady && !busy)) && <div className="home-team-alert" role={displayError ? "alert" : "status"}>
            <Icon name="warning" size={14} />
            <span className="home-team-alert-text">{displayError ?? "Reloading project board..."}</span>
            {inlineError?.kind === "repoConflict" && currentProject.repoConfigMode === "repo" && <button type="button" className="btn btn-xs home-team-alert-action" disabled={busy || repoRoleBusy} onClick={() => void reloadRepoConfig()}>Reload .troupe/</button>}
            {confirmRepoConfigPaths && <>
              {repoConfigWarnings.length > 0 && <ul className="repo-config-warning-list">{repoConfigWarnings.map(warning => <li key={warning}>{warning}</li>)}</ul>}
              <button type="button" className="btn btn-xs home-team-alert-action" disabled={busy} onClick={() => { setConfirmRepoConfigPaths(false); void saveAll(true); }}>Confirm repository paths</button>
            </>}
            {!boardReady && <button type="button" className="btn btn-xs home-team-alert-action" disabled={busy || retrying} onClick={onRetryBoard}>
              {retrying ? "Retrying..." : "Retry"}
            </button>}
          </div>}

        <div className="home-team-body">
          <aside className="home-team-roster" aria-label="Project roles">
            <div className="home-team-roster-top">
              <span className="home-team-roster-title">Roles ({roles.length})</span>
              <button type="button" className="btn btn-ghost btn-xs" disabled={busy || !hasPrestart} onClick={setAllOnDemand}>
                All on-demand
              </button>
            </div>
            <div className="home-team-roster-list" role="listbox" aria-label="Configured roles">
              {roles.map((item, index) => {
                const role = catalogMap.get(item.roleId);
                const repoRole = repoRoleForMember(currentProject, item.roleId);
                const name = repoRole?.name ?? roleName(item.roleId);
                const writesCode = repoRole?.writesCode ?? (role ? effectiveRoleState(role).writesCode : true);
                const active = member?.roleId === item.roleId;
                const hasOverrides = item.overrides.trim().length > 0;
                const rowDirty = isRoleInlineDirty(item.roleId) || isMemberRowDirty(item);
                const fallbacks = item.cliOrder.length - 1;
                const primary = profileMap.get(item.cliOrder[0]);
                const itemMissingPrimary = !primary;
                const itemMissingFallback = item.cliOrder.some(id => !profileIds.has(id));
                const itemDeletedPack = item.skills.some(sel => !packIds.has(sel.packId));
                const itemMissingRole = !role && !repoRole;
                const issueLabel = itemMissingPrimary ? "Unavailable profile"
                  : hasLockedModel(profiles, item.cliOrder) ? "Requires Git"
                  : itemMissingFallback ? "Fallback unavailable"
                  : itemDeletedPack ? "Deleted skill pack"
                  : itemMissingRole ? "Role removed"
                  : null;
                const modelSummary = primary ? formatCompactProfile(primary) : "";
                const modelWithFallbacks = fallbacks > 0 ? `${modelSummary} +${fallbacks}` : modelSummary;
                return <button
                  key={item.roleId}
                  type="button"
                  role="option"
                  aria-selected={active}
                  className="home-team-role-btn"
                  onClick={() => setSelectedRoleId(item.roleId)}
                  onKeyDown={event => {
                    let nextIndex = -1;
                    if (event.key === "ArrowDown") nextIndex = (index + 1) % roles.length;
                    else if (event.key === "ArrowUp") nextIndex = (index - 1 + roles.length) % roles.length;
                    else if (event.key === "Home") nextIndex = 0;
                    else if (event.key === "End") nextIndex = roles.length - 1;
                    if (nextIndex < 0) return;
                    event.preventDefault();
                    setSelectedRoleId(roles[nextIndex].roleId);
                    const options = event.currentTarget.parentElement?.querySelectorAll<HTMLButtonElement>('[role="option"]');
                    options?.[nextIndex]?.focus();
                  }}
                >
                <div className="home-team-role-row1">
                    <span className="home-team-role-name">
                      <span className={`dot ${writesCode ? "dot-green" : "dot-dim"}`} aria-hidden="true" />
                      <span className="home-team-role-label" title={name}>{name}</span>
                    </span>
                  {item.count > 0 && <span className="badge badge-blue home-team-role-count">{formatRoleCountBadge(item.count)}</span>}
                </div>
                <div className="home-team-role-tags">
                  {repoRole?.status === "unresolved" && <span className="badge badge-amber">No global</span>}
                  {repoRole?.status === "projectOnly" && <span className="badge badge-cyan">Project-only</span>}
                  {hasOverrides && <span className="badge badge-violet">+Rule</span>}
                  {item.skills.length > 0 && <span className="badge badge-cyan home-team-hide-narrow">
                    {item.skills.length} {item.skills.length === 1 ? "skill" : "skills"}
                  </span>}
                  {rowDirty && <span className="dot dot-amber" title="Unsaved changes" aria-hidden="true" />}
                  </div>
                  <div className="home-team-role-row2">
                    {issueLabel ? <span className="home-team-role-model invalid" title={issueLabel}>
                      <Icon name="warning" size={14} />
                      <span>{issueLabel}</span>
                    </span> : <span className="home-team-role-model" title={modelWithFallbacks}>
                      {modelWithFallbacks}
                    </span>}
                    <span className="home-team-role-startup">
                      {item.count === 0 ? "On-demand" : `${item.count} start`}
                    </span>
                  </div>
                </button>;
              })}
              {roles.length === 0 && <p className="dim-copy home-team-roster-empty">No roles configured.</p>}
            </div>
            <div className="home-team-roster-foot">
              <button
                type="button"
                className="btn btn-sm home-team-add-toggle"
                aria-expanded={addOpen}
                disabled={busy || availableRoles.length === 0 || profiles.length === 0}
                onClick={() => setAddOpen(open => !open)}
              >
                <Icon name="plus" size={14} />
                <span>Add role</span>
              </button>
              {!profiles.length && <p className="dim-copy">Register a CLI Profile in Settings to add roles.</p>}
              {addOpen && availableRoles.length > 0 && <div className="home-team-add-menu" role="group" aria-label="Add role from catalog">
                {availableRoles.map(role => <button
                  key={role.id}
                  type="button"
                  className="btn btn-xs"
                  disabled={!profiles.length}
                  aria-label={`Add ${role.config.name}`}
                  onClick={() => addRole(role.id)}
                >
                  <Icon name="plus" size={14} />
                  <span>{role.config.name}</span>
                </button>)}
              </div>}
            </div>
          </aside>

          <section className="home-team-detail" aria-label="Role details">
            {member ? <>
              {memberRepoRole && <RepoRoleResolution
                key={memberRepoRole.role}
                client={client}
                project={currentProject}
                role={memberRepoRole}
                catalog={snapshot.roles}
                onProject={setRepoProject}
              />}
              <div className="home-team-detail-head">
                <div className="home-team-detail-title">
                  <h3 title={memberName}>{memberName}</h3>
                  <span className={`home-team-access ${memberWritesCode ? "code" : "ro"}`}>
                    <span className={`dot ${memberWritesCode ? "dot-green" : "dot-dim"}`} aria-hidden="true" />
                    {memberWritesCode ? "Code" : "Read-only"}
                  </span>
                </div>
                <div className="home-team-detail-actions">
                  <div className="seg-tabs" role="tablist" aria-label="Role detail section">
                    {detailTabs.map((tab, tabIndex) => <button
                      key={tab}
                      type="button"
                      role="tab"
                      className={`seg-tab${activeTab === tab ? " active" : ""}`}
                      aria-selected={activeTab === tab}
                      onClick={() => setActiveTab(tab)}
                      onKeyDown={event => {
                        if (event.key !== "ArrowLeft" && event.key !== "ArrowRight") return;
                        event.preventDefault();
                        const nextIndex = (tabIndex + (event.key === "ArrowRight" ? 1 : -1) + detailTabs.length) % detailTabs.length;
                        setActiveTab(detailTabs[nextIndex]);
                        const buttons = event.currentTarget.parentElement?.querySelectorAll<HTMLButtonElement>('[role="tab"]');
                        buttons?.[nextIndex]?.focus();
                      }}
                    >
                      {tab === "instructions" && <>
                        <span>Instructions</span>
                        {memberOverrideLines > 0 && <span className="badge badge-violet home-team-tab-count">{memberOverrideLines}</span>}
                      </>}
                      {tab === "models" && <>
                        {selectedHasInvalidProfile && <Icon name="warning" size={14} className="home-team-tab-warn" />}
                        <span>Models ({member.cliOrder.length})</span>
                      </>}
                      {tab === "skills" && <>
                        {selectedHasDeletedPack && <Icon name="warning" size={14} className="home-team-tab-warn" />}
                        <span>Skills ({member.skills.length})</span>
                      </>}
                    </button>)}
                  </div>
                  <button
                    type="button"
                    className="btn btn-danger-ghost btn-xs"
                    aria-label={`Remove ${memberName}`}
                    onClick={() => removeRole(member.roleId)}
                  >
                    <Icon name="trash" size={14} />
                    <span>Remove</span>
                  </button>
                </div>
              </div>

              <div className="home-team-detail-scroll">
                {activeTab === "instructions" && <>
                  <div className="home-team-pipe" role="tablist" aria-label="Instruction layers">
                    {steps.map((step, index) => <Fragment key={step.key}>
                      {index > 0 && <span className="home-team-pipe-arrow" aria-hidden="true"><Icon name="arrow-right" size={14} /></span>}
                      <button
                        type="button"
                        role="tab"
                        aria-selected={activeStep === step.key}
                        className={`home-team-pipe-step${activeStep === step.key ? ` active-${index + 1}` : ""}`}
                        onClick={() => setActiveStep(step.key)}
                        onKeyDown={event => handleStepKeyDown(event, index)}
                      >
                        <span className="home-team-pipe-top">
                          <span className="home-team-pipe-name">
                            <span className={`dot dot-${step.tone}`} aria-hidden="true" />
                            {layers[index].name}
                          </span>
                          <span className={`badge badge-${step.dirty ? "amber" : step.tone}`}>
                            {step.lines || index === 0 ? `${step.lines}L` : "Empty"}
                          </span>
                        </span>
                        <span className="home-team-pipe-sub">{step.sub}</span>
                      </button>
                    </Fragment>)}
                    <button
                      type="button"
                      role="tab"
                      aria-selected={activeStep === "final"}
                      className={`home-team-pipe-step final${activeStep === "final" ? " active-final" : ""}`}
                      onClick={() => setActiveStep("final")}
                      onKeyDown={event => handleStepKeyDown(event, 3)}
                    >
                      <span className="home-team-pipe-name">
                        <Icon name="eye" size={14} />
                        <span>Final prompt</span>
                      </span>
                      <span className="home-team-pipe-sub">{projectOnly ? "2 → 3" : "1 → 2 → 3"}</span>
                    </button>
                  </div>

                  <div className="home-team-runtime-bar">
                    <div className="home-team-runtime-content">
                      <span className="home-team-runtime-item">
                        <span className="dim-copy">Startup:</span>
                        <strong>{formatRoleStartup(member.count)}</strong>
                      </span>
                      <span className="home-team-runtime-item home-team-runtime-primary">
                        <span className="dim-copy">Primary:</span>
                        {primaryOption ? <span className="home-team-primary-spec">
                          <ProfileModelSpec
                            profileId={member.cliOrder[0]}
                            profiles={snapshot.cliProfiles}
                            machines={snapshot.machines}
                            controlMachineId={controlMachineId}
                            fallbackMachineId={preferredMachineId}
                          />
                          {primaryCustomLabel && <span className="badge">{primaryCustomLabel}</span>}
                        </span> : <span className="home-team-invalid-text">
                          <Icon name="warning" size={14} />
                          <span>Unavailable profile</span>
                        </span>}
                        {member.cliOrder.length > 1 && <span className="dim-copy">
                          (+{member.cliOrder.length - 1} fallback)
                        </span>}
                      </span>
                    </div>
                    <button
                      type="button"
                      className="btn btn-ghost btn-xs home-team-edit-runtime"
                      onClick={() => setActiveTab("models")}
                    >
                      <span>Edit runtime</span>
                      <Icon name="chevron-right" size={14} />
                    </button>
                  </div>

                  {activeStep === "role" && (memberRole && memberRoleState ? <div className="home-team-stage scope-1">
                    <div className="home-team-stage-head">
                      <div className="home-team-stage-title">
                        <label htmlFor={roleInstId}>{layers[0].name}</label>
                        <span className="badge badge-green">{projectOnly ? "Skipped" : "Shared"}</span>
                        {memberRole.sourceLink && <span
                          className={`badge ${sourceLinkBadgeClass(memberRole.sourceLink)} home-team-link-badge`}
                          title={memberRole.sourceLink.originalPath}
                        >
                          <Icon name="link" size={14} />
                          <span className="home-team-link-path">{memberRole.sourceLink.originalPath}</span>
                        </span>}
                      </div>
                      <span className="dim-copy">{memberRoleLines} {memberRoleLines === 1 ? "line" : "lines"} · Injected first</span>
                    </div>
                    <div className="home-team-scope-banner green">
                      <Icon name="globe" size={14} />
                      <span>
                        {memberUsage && memberUsage.total > 0
                          ? `Edits apply to every project using this global role (${formatRoleUsageBrief(memberUsage)}).`
                          : "This global role is shared across projects."}
                      </span>
                    </div>
                    <div className="home-team-stage-meta">
                      <div className="home-team-stage-meta-item">
                        <span className="dim-copy">Access:</span>
                        <div className="seg-tabs" role="group" aria-label="Role workspace access">
                          <button
                            type="button"
                            className={`seg-tab${memberRoleState.writesCode ? " active" : ""}`}
                            aria-pressed={memberRoleState.writesCode}
                            onClick={() => updateRoleDraft(memberRole, { writesCode: true })}
                          >
                            <span className="dot dot-green" aria-hidden="true" />
                            <span>Code</span>
                          </button>
                          <button
                            type="button"
                            className={`seg-tab${!memberRoleState.writesCode ? " active" : ""}`}
                            aria-pressed={!memberRoleState.writesCode}
                            onClick={() => updateRoleDraft(memberRole, { writesCode: false })}
                          >
                            <span className="dot dot-dim" aria-hidden="true" />
                            <span>Read-only</span>
                          </button>
                        </div>
                      </div>
                      <div className="home-team-stage-meta-cli combo-stacked">
                        <span className="dim-copy">Default CLI:</span>
                        <ModelCombobox
                          compact
                          preferredMachineId={preferredMachineId}
                          ariaLabel={`Default model for ${memberName}`}
                          options={buildModelOptions(snapshot, controlMachineId)}
                          value={memberRoleState.defaultModel}
                          disabled={busy || !onRoleDefaultModelChange}
                          onChange={nextId => updateRoleDraft(memberRole, { defaultModel: nextId })}
                        />
                      </div>
                    </div>
                    <textarea
                      id={roleInstId}
                      className="input home-team-stage-textarea"
                      rows={8}
                      aria-label="Global role"
                      value={memberRoleState.instructions}
                      placeholder="Define responsibilities, workflow standards and ## Prohibited actions..."
                      onChange={event => updateRoleDraft(memberRole, { instructions: event.currentTarget.value })}
                    />
                  </div> : <div className="home-team-stage placeholder">
                    <Icon name="warning" size={18} />
                    <strong>{memberRepoRole?.status === "projectOnly" ? "Layer 1 skipped" : "No global role bound"}</strong>
                    <p className="dim-copy">{memberRepoRole?.status === "projectOnly"
                      ? "This Project-only role composes Project rules and Project role rules only."
                      : "Choose Create global role, Bind existing, or Run project-only above."}</p>
                  </div>)}

                  {(activeStep === "project" || activeStep === "projectRole") && <div
                    key={activeStep}
                    className={`home-team-stage scope-${rulesIndex + 1}`}
                  >
                    <div className="home-team-stage-head">
                      <div className="home-team-stage-title">
                        <label htmlFor={rulesId}>{rulesLayer.name}</label>
                        <span className={`badge badge-${rulesTone}`}>Optional</span>
                      </div>
                      {rulesLayer.text.length > 0 && <button
                        type="button"
                        className="btn btn-ghost btn-xs"
                        onClick={() => changeRules("")}
                      >{currentProject.repoConfigMode === "repo" ? "Clear (omit file)" : "Clear"}</button>}
                    </div>
                    <div className={`home-team-scope-banner ${rulesTone}`}>
                      <Icon name="folder" size={14} />
                      <span>{activeStep === "project"
                        ? `Optional. Applies to the Manager and all roles in ${currentProject.config.name}. Cannot relax prohibitions in layer 1.`
                        : `Optional. Appended last for ${memberName} in ${currentProject.config.name} only. Cannot relax prohibitions in layers 1 or 2.`}</span>
                    </div>
                    <textarea
                      id={rulesId}
                      className="input home-team-stage-textarea"
                      rows={8}
                      aria-label={activeStep === "project" ? "Project rules" : "Project role rules"}
                      value={rulesLayer.text}
                      placeholder={activeStep === "project" ? "Add shared project rules..." : `Add rules for ${memberName} in this project...`}
                      onChange={event => changeRules(event.currentTarget.value)}
                    />
                  </div>}

                  {activeStep === "final" && <div className="home-team-composed-box">
                    <div className="home-team-composed-bar">
                      <span>{projectOnly ? "Final prompt · 2 → 3" : "Final prompt · 1 → 2 → 3"}</span>
                      <button
                        type="button"
                        className="btn btn-xs"
                        disabled={!composedCopyText}
                        onClick={() => void copyComposedPrompt(composedCopyText, onNotify)}
                      >
                        <Icon name="copy" size={14} />
                        <span>Copy</span>
                      </button>
                    </div>
                    {composedDisplayLayers.length > 0 ? <pre className="home-team-composed-pre">
                      {composedDisplayLayers.map((layer, index) => <span key={layer.name}>
                        {index > 0 && "\n\n"}
                        <span className="home-team-composed-marker">[{layer.name}]</span>
                        {`\n${layer.text}`}
                      </span>)}
                    </pre> : <p className="dim-copy home-team-composed-empty">No prompt instructions configured across any layer.</p>}
                  </div>}
                </>}

                {activeTab === "models" && <>
                  <div className="field home-team-startup-field">
                    <label className="field-label" htmlFor={startupId}>Startup policy</label>
                    <select
                      id={startupId}
                      className="input home-team-select"
                      aria-label={`${memberName} startup`}
                      value={member.count}
                      onChange={event => updateMember(member.roleId, { count: Number(event.currentTarget.value) })}
                    >
                      {roleStartupCounts(member.count).map(count => (
                        <option key={count} value={count}>{formatRoleStartup(count)}</option>
                      ))}
                    </select>
                  </div>
                  <div className="home-team-models-section">
                    <div className="home-team-section-head">
                      <h4>Model fallback order (1–5)</h4>
                      <span className="dim-copy">Automatic failover on rate limit or offline machine</span>
                    </div>
                    <ProfileOrder
                      name={memberName}
                      member={member}
                      profiles={profiles}
                      profileIds={profileIds}
                      preferredMachineId={preferredMachineId}
                      disabled={busy}
                      change={cliOrder => updateMember(member.roleId, { cliOrder })}
                    />
                  </div>
                </>}

                {activeTab === "skills" && <div className="home-team-skills">
                  <div className="home-team-section-head">
                    <h4>Mounted skills</h4>
                    <span className="dim-copy">{member.skills.length} selected</span>
                  </div>
                  <SkillPicker
                    packs={snapshot.skillPacks}
                    selected={member.skills}
                    change={skills => updateMember(member.roleId, { skills })}
                    deletedHint="Remove selections from deleted packs before saving."
                  />
                  {!hasPickableSkills && <p className="dim-copy home-team-skills-empty">
                    No enabled Skill Packs available. Import and enable skills in Settings → Skills.
                  </p>}
                </div>}
              </div>
            </> : <div className="home-team-detail-scroll">
              <p className="dim-copy">Manager only. Add a role from the roster on the left.</p>
            </div>}
          </section>
        </div>
        </div>

        <footer className="home-team-foot">
          <div className={`home-team-dirty${validationIssue ? " invalid" : anyDirty ? " changed" : ""}`}>
            {validationIssue ? <>
              <Icon name="warning" size={14} />
              <span>{validationIssue}</span>
            </> : anyDirty ? <>
              <span className="dot dot-amber" aria-hidden="true" />
              <span className="home-team-dirty-lead">Will update:</span>
              {dirtyRoles.length > 0 && <span className="badge badge-green">
                Global role: {dirtyRoles.map(role => role.config.name).join(", ")}
              </span>}
              {projectRulesDirty && <span className="badge badge-cyan">Project rules</span>}
              {teamDirty && <span className="badge badge-violet">Project roles</span>}
            </> : <>
              <span className="dot dot-green" aria-hidden="true" />
              <span>Saved · rev {revision} · Changes apply to new tasks</span>
            </>}
          </div>
          <div className="home-team-foot-actions">
            {anyDirty && <button type="button" className="btn btn-ghost btn-sm" disabled={busy} onClick={handleDiscard}>Discard</button>}
            <button type="button" className="btn btn-sm" disabled={busy} onClick={dismiss}>Close</button>
            <button type="submit" className="btn btn-sm btn-primary" disabled={saveDisabled}>
              {busy ? "Saving..." : currentProject.repoConfigMode === "repo" ? "Save to .troupe/" : "Save roles"}
            </button>
          </div>
        </footer>
        {currentProject.repoConfigMode === "repo" && <p className="repo-config-save-note">Troupe never auto-commits or pushes.</p>}
      </fieldset>
    </form>
  </ModalDialog>;
}
