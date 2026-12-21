import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type Dispatch, type SetStateAction } from "react";
import { flushSync } from "react-dom";
import { useStore } from "zustand";
import { focusFirstInvalid, requiredPath, requiredText, useFormValidation } from "./form-validation";
import { createFolderBrowser, FolderBrowserDialog } from "./folder-browser-dialog";
import { Icon } from "./icons";
import { TrackerUrlField } from "./tracker-url-field";
import type { ControlClient } from "./control-client";
import type { CliProfile, DirectoryKind, MachineAddress, SkillSelection, Snapshot, Team } from "./generated/contract";
import { findMachine, machineLabel, useControlHostName, useControlMachineId } from "./machine-label";
import { MachineSleepWarning } from "./machine-sleep-warning";
import { buildCliOrder, buildModelOptions, ModelCombobox, resolveProfileId } from "./model-spec";
import { formatRoleCountCompact, formatRoleStartup, roleStartupCounts } from "./role-startup";
import type { Notify } from "./toast-stack";
import type { DesktopFiles } from "./import-wizard";

export interface TeamMemberDraft {
  roleId: string;
  count: number;
  modelId: string;
  useDefaultModel?: boolean;
  origCliOrder?: string[];
  overrides?: string;
  skills?: SkillSelection[];
}

export interface ProjectDraftState {
  dirPath: string;
  name: string;
  nameEdited: boolean;
  trackerUrl?: string;
  folderProbe?: { machineId: string; path: string } & FolderProbe;
  sourceMachineId: string | null;
  managerModelId: string;
  useDefaultManagerModel?: boolean;
  enableTeam: boolean;
  appliedTemplateId: string | null;
  teamMembers: TeamMemberDraft[];
}

type FolderStatus = DirectoryKind | "missing" | "unknown";

type FolderProbe = { status: FolderStatus; branch?: string | null };

const folderMessages = {
  plain: "Plain folder mode: chat and file editing work normally; Git branch features are off.",
  missing: "This folder does not exist on the selected machine. Check the path or choose another folder.",
  unknown: "Could not verify this folder on the selected machine.",
};

class MissingProjectFolder extends Error {}

async function probeFolder(client: ControlClient, machineId: string, path: string): Promise<FolderProbe> {
  try {
    const { exists, kind, branch } = await client.call("project.probeDirectory", { machineId, path });
    return exists ? { status: kind ?? "unknown", branch } : { status: "missing" };
  } catch {
    return { status: "unknown" };
  }
}

function currentFolderProbe(draft: ProjectDraftState, machineId: string) {
  const probe = draft.folderProbe;
  return probe?.machineId === machineId && probe.path === draft.dirPath.trim() ? probe : undefined;
}

function hasDirectoryKind(status?: FolderStatus) {
  return status === "git" || status === "plain";
}

export function basenameOf(path: string): string {
  const parts = path.replace(/\/+$/, "").split("/").filter(Boolean);
  return parts.at(-1) ?? "";
}

function preferredProjectProfile({ cliProfiles, machines }: Pick<Snapshot, "cliProfiles" | "machines">) {
  const boundMachine = (profile: CliProfile) => profile.config.machineId ? findMachine(machines, profile.config.machineId) : undefined;
  return cliProfiles.find(profile => boundMachine(profile)?.connection === "online")
    ?? cliProfiles.find(boundMachine)
    ?? cliProfiles.find(profile => !profile.config.machineId)
    ?? cliProfiles[0];
}

export function projectTarget(snapshot: Snapshot, draft: ProjectDraftState, controlMachineId: string | null) {
  const { sourceMachineId } = draft;
  const preferred = preferredProjectProfile(snapshot);
  const selected = draft.useDefaultManagerModel ? undefined : snapshot.cliProfiles.find(profile => profile.id === draft.managerModelId);
  const manager = selected ?? preferred;
  const machineId = sourceMachineId
    ?? snapshot.machines.find(machine => machine.connection === "online" && machine.address.kind === "control")?.id
    ?? snapshot.machines.find(machine => machine.connection === "online")?.id
    ?? controlMachineId
    ?? "machine:control";
  const machine = findMachine(snapshot.machines, machineId);
  const missingMachine = !!sourceMachineId && !machine && machineId !== (controlMachineId ?? "machine:control");
  const canProbe = machine ? machine.connection === "online" : !missingMachine && machineId === (controlMachineId ?? "machine:control");
  return { manager, machine, machineId, missingMachine, canProbe, roleFallback: preferred?.id ?? "" };
}

const missingMachineMessage = "The selected machine is no longer registered. Select another machine to create this project.";
const machineTypes: Record<MachineAddress["kind"], string> = { control: "Control server", ssh: "SSH", desktop: "Desktop" };

function roleModelDraft(
  configured: (string | undefined)[],
  profileIds: Set<string>,
  fallback: string,
) {
  const id = resolveProfileId(configured, profileIds);
  return { modelId: id || fallback, useDefaultModel: !id };
}

function teamRolesFromDraft(members: TeamMemberDraft[], profileIds: Set<string>, fallback: string) {
  return members.filter(member => member.roleId).map(member => {
    const primary = resolveProfileId([member.useDefaultModel ? null : member.modelId, fallback], profileIds);
    return {
      roleId: member.roleId,
      count: Math.max(0, member.count),
      cliOrder: buildCliOrder(primary, member.origCliOrder, profileIds),
      overrides: member.overrides ?? "",
      skills: member.skills ?? [],
    };
  });
}

export function initialProjectDraft(
  snapshot: Pick<Snapshot, "cliProfiles" | "machines" | "roles" | "teams">,
  template?: Team,
  roleDefaultModels?: Record<string, string>,
): ProjectDraftState {
  const defaultModel = preferredProjectProfile(snapshot)?.id ?? "";
  const profileIds = new Set(snapshot.cliProfiles.map(p => p.id));
  if (template) {
    return {
      dirPath: "",
      name: "",
      nameEdited: false,
      sourceMachineId: null,
      managerModelId: defaultModel,
      useDefaultManagerModel: true,
      enableTeam: true,
      appliedTemplateId: template.id,
      teamMembers: template.config.roles.map(member => ({
        roleId: member.roleId,
        count: Math.max(0, member.count),
        ...roleModelDraft([...member.cliOrder, roleDefaultModels?.[member.roleId]], profileIds, defaultModel),
        origCliOrder: member.cliOrder.filter(id => profileIds.has(id)),
        overrides: member.overrides,
        skills: member.skills,
      })),
    };
  }
  const initialRoles = snapshot.roles.slice(0, 2);
  return {
    dirPath: "",
    name: "",
    nameEdited: false,
    sourceMachineId: null,
    managerModelId: defaultModel,
    useDefaultManagerModel: true,
    enableTeam: false,
    appliedTemplateId: null,
    teamMembers: initialRoles.map(role => ({
      roleId: role.id,
      count: 0,
      ...roleModelDraft([roleDefaultModels?.[role.id]], profileIds, defaultModel),
    })),
  };
}

export async function submitCreateProject(
  client: ControlClient,
  snapshot: Snapshot,
  controlMachineId: string | null,
  draft: ProjectDraftState,
  onFolderChecked?: (result: NonNullable<ProjectDraftState["folderProbe"]>) => void,
): Promise<{ projectId: string; sessionId: string }> {
  const pathError = requiredPath(draft.dirPath, "Choose or enter a project folder.");
  if (pathError) throw Error(pathError);
  const dirPath = draft.dirPath.trim();
  const name = draft.nameEdited ? draft.name.trim() : draft.name.trim() || basenameOf(dirPath);
  if (!name) throw Error("Enter a project name.");
  const profileIds = new Set(snapshot.cliProfiles.map(p => p.id));
  const { manager: managerProfile, machineId: primaryMachineId, missingMachine, canProbe, roleFallback } = projectTarget(snapshot, draft, controlMachineId);
  if (missingMachine) throw Error(missingMachineMessage);
  const managerModelId = managerProfile?.id;
  if (!managerModelId) throw Error("Enable a model in Machines & Models first.");

  let status = currentFolderProbe(draft, primaryMachineId)?.status;
  if (canProbe && !hasDirectoryKind(status)) {
    const probe = await probeFolder(client, primaryMachineId, dirPath);
    status = probe.status;
    onFolderChecked?.({ machineId: primaryMachineId, path: dirPath, ...probe });
  }
  if (canProbe && status === "missing") throw new MissingProjectFolder(folderMessages.missing);
  const project = await client.call("project.create", {
    name,
    ...(draft.trackerUrl?.trim() ? { trackerUrl: draft.trackerUrl.trim() } : {}),
    ...(status === "git" ? { repository: name } : {}),
    primaryMachineId,
    repositories: [{ machineId: primaryMachineId, path: dirPath }],
  });

  const team = await client.call("team.create", {
    projectId: project.id,
    config: {
      name: draft.enableTeam ? `${name} Team` : "Manager Only",
      roles: draft.enableTeam ? teamRolesFromDraft(draft.teamMembers, profileIds, roleFallback) : [],
    },
  });

  const manager = await client.call("manager.create", {
    projectId: project.id,
    config: {
      name: "Manager",
      scope: name,
      defaultTeamId: team.id,
      cliOrder: [managerModelId],
      handbook: "",
    },
  });

  const session = await client.createSession({
    managerId: manager.id,
    name: "Main thread",
    teamId: team.id,
  });

  return { projectId: project.id, sessionId: session.id };
}

export function CreateProjectForm({
  formId,
  busy,
  setBusy,
  onCreateStart,
  onCreated,
  client,
  snapshot,
  draft,
  onChange,
  roleDefaultModels,
  desktopFiles,
  onNotify,
  onGoToModels,
}: {
  formId: string;
  busy: boolean;
  setBusy(value: boolean): void;
  onCreateStart?(): void;
  onCreated(sessionId: string): void;
  client: ControlClient;
  snapshot: Snapshot;
  draft: ProjectDraftState;
  onChange: Dispatch<SetStateAction<ProjectDraftState>>;
  roleDefaultModels?: Record<string, string>;
  desktopFiles?: DesktopFiles;
  onNotify?: Notify;
  onGoToModels?(): void;
}) {
  const controlMachineId = useControlMachineId(client);
  const controlHostName = useControlHostName(client);
  const [savingTemplate, setSavingTemplate] = useState(false);
  const [templateError, setTemplateError] = useState("");
  const profileIds = useMemo(() => new Set(snapshot.cliProfiles.map(p => p.id)), [snapshot.cliProfiles]);
  const globalTemplates = snapshot.teams.filter(team => !team.projectId);
  const { manager, machine, machineId, missingMachine, canProbe, roleFallback } = projectTarget(snapshot, draft, controlMachineId);
  const options = buildModelOptions(snapshot, controlMachineId, machineId);
  const isOwnDesktop = machine?.address.kind === "desktop" && machine.address.clientId === client.clientId;
  const isControl = machine?.address.kind === "control" || (!machine && machineId === (controlMachineId ?? "machine:control"));
  const machineName = !machine && isControl ? controlHostName : machineLabel(snapshot.machines, controlMachineId, machineId);
  const canBrowse = canProbe && (!!machine || (controlMachineId != null && machineId === controlMachineId));
  const warnLocalPath = machine?.address.kind !== "desktop" && draft.dirPath.trimStart().startsWith("/Users/");
  const path = draft.dirPath.trim();
  const probe = currentFolderProbe(draft, machineId);
  const folderStatus = probe?.status;
  const pathRequired = requiredPath(draft.dirPath, "Choose or enter a project folder.");
  const nameRequired = requiredText(draft.name, "Enter a project name.");
  const validation = useFormValidation({
    path: pathRequired ?? (canProbe && folderStatus === "missing" ? folderMessages.missing : undefined),
    name: nameRequired,
  });
  const showFolderStatus = !pathRequired && !(folderStatus === "missing" && validation.error("path"));
  const browser = useMemo(() => createFolderBrowser(client, machineId, path, isOwnDesktop), [client, machineId, path, isOwnDesktop]);
  const page = useStore(browser.pages);
  const browsing = canBrowse && !busy && page !== null;
  const submission = useRef<AbortController | null>(null);
  const backgroundProbe = useRef<AbortController | null>(null);
  const [error, setError] = useState("");
  const hasThisDesktop = snapshot.machines.some(item => item.address.kind === "desktop" && item.address.clientId === client.clientId);
  const formRef = useCallback((node: HTMLFormElement | null) => {
    if (!node) return;
    return () => {
      if (submission.current) {
        submission.current.abort();
        submission.current = null;
        setBusy(false);
      }
    };
  }, [setBusy]);

  async function submit(form: HTMLFormElement) {
    if (submission.current) return;
    setError("");
    if ((pathRequired || nameRequired) && !validation.validate(form)) return;
    const controller = new AbortController();
    submission.current = controller;
    browser.close();
    backgroundProbe.current?.abort();
    setBusy(true);
    onCreateStart?.();
    try {
      const { sessionId } = await submitCreateProject(client, snapshot, controlMachineId, draft, folderProbe => {
        controller.signal.throwIfAborted();
        onChange(current => ({ ...current, folderProbe }));
      });
      if (!controller.signal.aborted) {
        onNotify?.(`Created project "${draft.name || draft.dirPath}"`, "success");
        onCreated(sessionId);
      }
    } catch (err) {
      if (controller.signal.aborted) return;
      if (err instanceof MissingProjectFolder) {
        flushSync(() => {
          validation.touch("path");
          setBusy(false);
        });
        focusFirstInvalid(form, { path: err.message });
      } else {
        setError(err instanceof Error ? err.message : String(err));
      }
    } finally {
      if (submission.current === controller) {
        submission.current = null;
        setBusy(false);
      }
    }
  }

  useLayoutEffect(() => {
    if (browsing || pathRequired || !canProbe) return;
    const controller = new AbortController();
    backgroundProbe.current = controller;
    const timer = setTimeout(async () => {
      if (controller.signal.aborted) return;
      const result = await probeFolder(client, machineId, path);
      if (controller.signal.aborted) return;
      onChange(current => {
        if (current.dirPath.trim() !== path) return current;
        if (result.status === "unknown" && hasDirectoryKind(currentFolderProbe(current, machineId)?.status)) return current;
        return { ...current, folderProbe: { machineId, path, ...result } };
      });
    }, 250);
    return () => {
      controller.abort();
      clearTimeout(timer);
    };
  }, [client, canProbe, machineId, path, pathRequired, onChange, browsing]);

  useEffect(() => {
    const managerId = manager?.id ?? "";
    const members = draft.teamMembers.map(member => ({
      ...member,
      ...roleModelDraft([member.useDefaultModel ? undefined : member.modelId, roleDefaultModels?.[member.roleId]], profileIds, roleFallback),
    }));
    if (draft.managerModelId !== managerId || members.some((member, i) => member.modelId !== draft.teamMembers[i].modelId)) {
      onChange({
        ...draft,
        managerModelId: managerId,
        useDefaultManagerModel: draft.useDefaultManagerModel || !profileIds.has(draft.managerModelId),
        teamMembers: members,
      });
    }
  }, [draft, manager, profileIds, roleDefaultModels, roleFallback, onChange]);

  function applyTemplate(template: Team) {
    onChange({
      ...draft,
      enableTeam: true,
      appliedTemplateId: template.id,
      teamMembers: template.config.roles.map(member => ({
        roleId: member.roleId,
        count: Math.max(0, member.count),
        ...roleModelDraft([...member.cliOrder, roleDefaultModels?.[member.roleId]], profileIds, roleFallback),
        origCliOrder: member.cliOrder.filter(id => profileIds.has(id)),
        overrides: member.overrides,
        skills: member.skills,
      })),
    });
  }

  function toggleRole(roleId: string) {
    const exists = draft.teamMembers.some(member => member.roleId === roleId);
    const model = roleModelDraft([roleDefaultModels?.[roleId]], profileIds, roleFallback);
    const nextMembers = exists
      ? draft.teamMembers.filter(member => member.roleId !== roleId)
      : [...draft.teamMembers, { roleId, count: 0, ...model }];
    onChange({ ...draft, appliedTemplateId: null, teamMembers: nextMembers });
  }

  async function saveAsTemplate() {
    if (savingTemplate || draft.teamMembers.length === 0) return;
    setSavingTemplate(true);
    setTemplateError("");
    try {
      if (!roleFallback) throw Error("Enable at least one model before saving a template.");
      const taken = new Set(globalTemplates.map(t => t.config.name));
      let index = globalTemplates.length + 1;
      while (taken.has(`Custom Team ${index}`)) index += 1;
      const templateName = `Custom Team ${index}`;
      await client.call("team.create", {
        projectId: null,
        config: {
          name: templateName,
          roles: teamRolesFromDraft(draft.teamMembers, profileIds, roleFallback),
        },
      });
      onNotify?.(`Saved to Templates: ${templateName}`);
    } catch (err) {
      setTemplateError(err instanceof Error ? err.message : String(err));
    } finally {
      setSavingTemplate(false);
    }
  }

  const roleById = (id: string) => snapshot.roles.find(role => role.id === id);

  return <><form ref={formRef} id={formId} noValidate onSubmit={event => {
    event.preventDefault();
    void submit(event.currentTarget);
  }}><fieldset className="create-project-form" disabled={busy}>
    <div>
      <div className="section-label">
        <span>Project Source</span>
        <span>Any folder works — Git is optional</span>
      </div>
      <div className="settings-group form-card">
        <div className="field">
          <div className="field-label">
            <label htmlFor="run-machine-select">Source machine</label>
            {!hasThisDesktop && onGoToModels && <button type="button" className="btn btn-ghost btn-xs" onClick={onGoToModels}>
              <Icon name="plus" size={14} />Connect "This desktop"
            </button>}
          </div>
          <select
            id="run-machine-select"
            className="input"
            value={machine?.id ?? machineId}
            aria-invalid={missingMachine || undefined}
            aria-describedby={missingMachine ? "project-machine-hint" : undefined}
            disabled={snapshot.machines.length + Number(!machine) <= 1}
            onChange={event => {
              browser.close();
              onChange({ ...draft, sourceMachineId: event.currentTarget.value });
            }}
          >
            {!machine && <option value={machineId} disabled={missingMachine}>{machineName}</option>}
            {snapshot.machines.map(item => <option key={item.id} value={item.id}>
              {item.config.name} · {machineTypes[item.address.kind]} · {item.connection}
            </option>)}
          </select>
          {missingMachine && <span className="dim-copy" id="project-machine-hint" role="status">{missingMachineMessage}</span>}
        </div>
        <div className="field">
          <div className="field-label">
            <label htmlFor="project-folder-input">Project folder</label>
            <span className="field-label-aux" title={"on " + machineName}>on {machineName}</span>
          </div>
          <div className="folder-input-row">
            <Icon name="folder" />
            <input
              id="project-folder-input"
              className="input mono"
              value={draft.dirPath}
              placeholder={isOwnDesktop ? "/path/to/folder" : "/home/user/workspace/my-project"}
              required
              {...validation.field("path", [
                warnLocalPath && "project-folder-hint",
                showFolderStatus && "project-folder-status",
              ].filter(Boolean).join(" ") || undefined)}
              onChange={event => {
                const dirPath = event.currentTarget.value;
                onChange({
                  ...draft,
                  sourceMachineId: machineId,
                  dirPath,
                  folderProbe: path === dirPath.trim() ? draft.folderProbe : undefined,
                  name: draft.nameEdited ? draft.name : basenameOf(dirPath),
                });
              }}
            />
            <button type="button" className="btn" disabled={!canBrowse}
              ref={canBrowse && !busy ? browser.bindTrigger : undefined} onClick={browser.open}
              title={canBrowse ? "Browse folders on " + machineName : "Connect this machine to browse folders."}>
              <Icon name="folder-open" size={14} />Browse...
            </button>
          </div>
          {validation.error("path") && <span className="field-error" id={validation.errorId("path")}>{validation.error("path")}</span>}
          {warnLocalPath && <span id="project-folder-hint" className="dim-copy" role="status">
            This path looks like a local macOS folder, but the project source is on {machineName}.
          </span>}
          {showFolderStatus && <div id="project-folder-status" className={folderStatus === "git" ? "info-strip git" : "info-strip"} role="status">
            <span className={`dot ${folderStatus === "git" ? "dot-green" : "dot-dim"}`} aria-hidden="true" />
            <span>{folderStatus === "git"
              ? `Git repository detected${probe?.branch ? " (" + probe.branch + ")" : ""}. Branch isolation and diff views enabled automatically.`
              : folderStatus ? folderMessages[folderStatus] : canProbe
                ? "Checking this folder on the selected machine..."
                : "Connect the selected machine to check this folder."}</span>
          </div>}
        </div>
        <div className="field">
          <div className="field-label">
            <label htmlFor="project-name-input">Project name</label>
            <span className="field-label-aux">{draft.nameEdited ? "Custom name" : "Auto-filled from folder name"}</span>
          </div>
          <input
            id="project-name-input"
            className="input"
            required
            {...validation.field("name")}
            value={draft.name}
            placeholder="Defaults to folder name"
            onChange={event => onChange({ ...draft, name: event.currentTarget.value, nameEdited: true })}
          />
          {validation.error("name") && <span className="field-error" id={validation.errorId("name")}>{validation.error("name")}</span>}
        </div>
        <TrackerUrlField value={draft.trackerUrl ?? ""} onChange={event => onChange({ ...draft, trackerUrl: event.currentTarget.value })} />
        <MachineSleepWarning machines={snapshot.machines} machineId={machineId} />
      </div>
    </div>
    <div>
      <div className="section-label"><span>Manager</span><span>Required to start chatting</span></div>
      <div className="settings-group form-card">
        <div className="field">
          <div className="field-label">
            <label>Manager model</label>
            <span className="field-label-aux">CLI Profile</span>
          </div>
          <ModelCombobox
            preferredMachineId={machine?.id ?? machineId}
            ariaLabel="Manager model"
            value={manager?.id ?? ""}
            options={options}
            onChange={managerModelId => onChange({ ...draft, managerModelId, useDefaultManagerModel: false })}
          />
          {!manager && !missingMachine && <div className="dim-copy" role="status">
            Enable a model in Machines &amp; Models to create this project. {onGoToModels &&
              <button type="button" className="btn btn-ghost btn-xs" onClick={onGoToModels}>Configure models</button>}
          </div>}
          {manager?.config.machineId && findMachine(snapshot.machines, manager.config.machineId) !== machine &&
            <MachineSleepWarning machines={snapshot.machines} machineId={manager.config.machineId} />}
        </div>
      </div>
    </div>

    <div>
      <div className="section-label">
        <span>Create team (optional · 1 team per project)</span>
        {draft.enableTeam && draft.teamMembers.length > 0 && <button
          type="button"
          className="btn btn-ghost btn-xs"
          disabled={savingTemplate}
          onClick={() => void saveAsTemplate()}
        >
          {savingTemplate ? "Saving..." : "+ Save as template"}
        </button>}
      </div>
      <div className="settings-group">
        <div className="settings-row">
          <div>
            <div className="row-title">Configure a team for this project</div>
            <div className="dim-copy">
              {draft.enableTeam
                ? "Apply a template or toggle roles, and assign a machine & model per role."
                : "Off by default — chat directly with Manager now, or add a team anytime."}
            </div>
          </div>
          <button
            type="button"
            className="switch"
            role="switch"
            aria-label="Configure a team for this project"
            aria-checked={draft.enableTeam}
            onClick={() => onChange({ ...draft, enableTeam: !draft.enableTeam })}
          >
            <span className="switch-thumb" />
          </button>
        </div>

        {draft.enableTeam && <>
          <div className="team-builder-body">
            {globalTemplates.length > 0 && <div>
              <div className="sub-label">Quick templates</div>
              <div className="tpl-grid">
                {globalTemplates.map(template => {
                  const summary = template.config.roles
                    .map(m => `${roleById(m.roleId)?.config.name ?? m.roleId} ${formatRoleCountCompact(m.count)}`)
                    .join(" · ") || "Manager only";
                  return <button
                    key={template.id}
                    type="button"
                    className={draft.appliedTemplateId === template.id ? "tpl-card applied" : "tpl-card"}
                    onClick={() => applyTemplate(template)}
                  >
                    <strong>{template.config.name}</strong>
                    <span className="dim-copy">{summary}</span>
                  </button>;
                })}
              </div>
            </div>}

            <div>
              <div className="sub-label">Or pick roles</div>
              {snapshot.roles.length === 0
                ? <span className="dim-copy">No roles defined yet. Add roles in Settings → Templates.</span>
                : <div className="role-strip">
                    {snapshot.roles.map(role => {
                      const inTeam = draft.teamMembers.some(member => member.roleId === role.id);
                      return <button
                        key={role.id}
                        type="button"
                        className={inTeam ? "role-toggle on" : "role-toggle"}
                        aria-pressed={inTeam}
                        onClick={() => toggleRole(role.id)}
                      >
                        <Icon name={inTeam ? "check" : "plus"} size={14} />
                        <span>{role.config.name}</span>
                      </button>;
                    })}
                  </div>}
            </div>
          </div>

          {draft.teamMembers.length > 0 && <div>
            {draft.teamMembers.map((member, idx) => {
              const role = roleById(member.roleId);
              const writesCode = role?.config.writesCode !== false;
              return <div className="member-grid-row" key={member.roleId}>
                <div className="member-role-cell">
                  <strong>{role?.config.name ?? member.roleId}</strong>
                  <span className="badge">{writesCode ? "Code" : "Read-only"}</span>
                </div>
                <div className="member-count-cell">
                  <select
                    aria-label={`${role?.config.name ?? member.roleId} count`}
                    className="input count-select"
                    value={member.count}
                    onChange={event => {
                      const count = Number(event.currentTarget.value);
                      const next = draft.teamMembers.map((item, i) => i === idx ? { ...item, count } : item);
                      onChange({ ...draft, appliedTemplateId: null, teamMembers: next });
                    }}
                  >
                    {roleStartupCounts(member.count).map(n => <option key={n} value={n}>{formatRoleStartup(n)}</option>)}
                  </select>
                </div>
                <div>
                  <ModelCombobox
                    compact
                    preferredMachineId={machine?.id ?? machineId}
                    ariaLabel={`${role?.config.name ?? member.roleId} model`}
                    value={member.modelId}
                    options={options}
                    onChange={modelId => {
                      const next = draft.teamMembers.map((item, i) => i === idx ? { ...item, modelId, useDefaultModel: false } : item);
                      onChange({ ...draft, appliedTemplateId: null, teamMembers: next });
                    }}
                  />
                </div>
                <button
                  type="button"
                  className="btn btn-ghost btn-xs dim-btn"
                  onClick={() => toggleRole(member.roleId)}
                >
                  Remove
                </button>
              </div>;
            })}
          </div>}
        </>}
      </div>
      {templateError && <p role="alert" className="inline-alert">{templateError}</p>}
    </div>
    {error && <p role="alert" className="inline-alert">{error}</p>}
  </fieldset></form>
  {browsing && <FolderBrowserDialog
    browser={browser}
    page={page}
    machineName={machineName}
    machineType={machine ? machineTypes[machine.address.kind] : "Control server"}
    pickFolder={browser.isOwnDesktop ? desktopFiles?.pickFolder : undefined}
    onSelect={folder => {
      browser.close();
      onChange(current => ({
        ...current,
        sourceMachineId: machineId,
        dirPath: folder.path,
        name: current.nameEdited ? current.name : basenameOf(folder.path),
        folderProbe: folder.kind
          ? { machineId, path: folder.path.trim(), status: folder.kind, branch: folder.branch }
          : path === folder.path.trim() ? probe : undefined,
      }));
      onNotify?.(`Selected folder: ${folder.path}`);
    }}
  />}</>;
}
