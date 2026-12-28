import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type Dispatch, type SetStateAction } from "react";
import { flushSync } from "react-dom";
import { useStore } from "zustand";
import { focusFirstInvalid, requiredPath, requiredText, useFormValidation } from "./form-validation";
import { createFolderBrowser, FolderBrowserDialog } from "./folder-browser-dialog";
import { Icon } from "./icons";
import { TrackerUrlField } from "./tracker-url-field";
import type { ControlClient } from "./control-client";
import type { CliProfile, DirectoryKind, DotTroupeSummary, MachineAddress, Snapshot, TeamRole } from "./generated/contract";
import { findMachine, machineLabel, useControlHostName, useControlMachineId } from "./machine-label";
import { MachineSleepWarning } from "./machine-sleep-warning";
import { buildModelOptions, cliUnavailable, closestModel, ModelCombobox, type ModelOption, resolveProfileId } from "./model-spec";
import { ProjectRolePicker } from "./project-role-picker";
import { openRepoConfigTask, repoConfigPathWarnings } from "./repo-config";
import type { Notify } from "./toast-stack";
import type { DesktopFiles } from "./import-wizard";

export interface TeamMemberDraft {
  roleId: string;
  count: number;
  modelId: string;
  useDefaultModel?: boolean;
  matchedDefault?: string;
}

export interface ProjectDraftState {
  dirPath: string;
  name: string;
  nameEdited: boolean;
  trackerUrl?: string;
  trackerUrlEdited?: boolean;
  integrationBranch?: string;
  integrationBranchEdited?: boolean;
  initializeRepoConfig?: boolean;
  folderProbe?: { machineId: string; path: string; useRepoConfig?: boolean } & FolderProbe;
  sourceMachineId: string | null;
  managerModelId: string;
  useDefaultManagerModel?: boolean;
  alignment?: "source" | "plain";
  teamMembers: TeamMemberDraft[];
}

type FolderStatus = DirectoryKind | "missing" | "unknown";

type FolderProbe = { status: FolderStatus; branch?: string | null; hasDotTroupe?: boolean; dotTroupe?: DotTroupeSummary | null };

const folderMessages = {
  missing: "This folder does not exist on the selected machine. Check the path or choose another folder.",
  unknown: "Could not verify this folder on the selected machine.",
};

class MissingProjectFolder extends Error {}

export interface CreatedProjectResources {
  projectId: string;
  sessionId: string;
}

async function probeFolder(client: ControlClient, machineId: string, path: string): Promise<FolderProbe> {
  try {
    const result = await client.call("project.probeDirectory", { machineId, path });
    return result.exists ? { status: result.kind ?? "unknown", branch: result.branch, hasDotTroupe: result.hasDotTroupe, dotTroupe: result.dotTroupe } : { status: "missing" };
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

function defaultSource(machines: Snapshot["machines"]) {
  return machines.find(machine => machine.connection === "online" && machine.address.kind === "control")
    ?? machines.find(machine => machine.connection === "online");
}

function preferredProjectProfile({ cliProfiles, machines }: Pick<Snapshot, "cliProfiles" | "machines">, sourceId = defaultSource(machines)?.id ?? "machine:control", plain = false) {
  const source = findMachine(machines, sourceId);
  const boundMachine = (profile: CliProfile) => profile.config.machineId ? findMachine(machines, profile.config.machineId) : undefined;
  const candidates = plain ? cliProfiles.filter(profile => !cliUnavailable(source, profile.config.cli)) : cliProfiles;
  const same = candidates.find(profile => source
    ? source.connection === "online" && boundMachine(profile) === source
    : profile.config.machineId === sourceId);
  const unbound = candidates.find(profile => !profile.config.machineId);
  if (plain) return same ?? unbound;
  return same ?? unbound
    ?? cliProfiles.find(profile => boundMachine(profile)?.connection === "online")
    ?? cliProfiles.find(boundMachine)
    ?? cliProfiles[0];
}

function alignProjectDraft(draft: ProjectDraftState, options: ModelOption[], reason: "plain" | "source", defaults?: Record<string, string>) {
  function aligned(id: string) {
    const option = options.find(item => item.id === id);
    if (!option?.lockReason && !option?.unavailableReason) return id;
    return closestModel(options, id)?.id ?? (reason === "source" ? id : "");
  }
  const managerModelId = aligned(draft.managerModelId);
  const teamMembers = draft.teamMembers.map(member => {
    const modelId = aligned(member.modelId);
    if (member.modelId === modelId) return member;
    const matchedDefault = modelId && defaults?.[member.roleId] === member.modelId ? member.modelId : undefined;
    return { ...member, modelId, useDefaultModel: false, matchedDefault };
  });
  if (managerModelId === draft.managerModelId && teamMembers.every((member, index) => member === draft.teamMembers[index])) return draft;
  return { ...draft, managerModelId, teamMembers, alignment: reason,
    useDefaultManagerModel: managerModelId === draft.managerModelId && draft.useDefaultManagerModel };
}

export function projectTarget(snapshot: Snapshot, draft: ProjectDraftState, controlMachineId: string | null) {
  const { sourceMachineId } = draft;
  const machineId = sourceMachineId ?? defaultSource(snapshot.machines)?.id ?? controlMachineId ?? "machine:control";
  const machine = findMachine(snapshot.machines, machineId);
  const missingMachine = !!sourceMachineId && !machine && machineId !== (controlMachineId ?? "machine:control");
  const canProbe = machine ? machine.connection === "online" : !missingMachine && machineId === (controlMachineId ?? "machine:control");
  const plain = currentFolderProbe(draft, machineId)?.status === "plain";
  const preferred = plain && !canProbe ? undefined : preferredProjectProfile(snapshot, machineId, plain);
  const selected = draft.useDefaultManagerModel ? undefined : snapshot.cliProfiles.find(profile => profile.id === draft.managerModelId);
  const manager = plain && !preferred ? undefined : selected ?? preferred;
  return { manager, machine, machineId, missingMachine, canProbe, plain, roleFallback: preferred?.id ?? "" };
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

function teamRolesFromDraft(members: TeamMemberDraft[], profileIds: Set<string>, fallback: string): TeamRole[] {
  return members.map(member => {
    const primary = resolveProfileId([member.useDefaultModel ? null : member.modelId, fallback], profileIds);
    return {
      roleId: member.roleId,
      count: Math.max(0, member.count),
      cliOrder: [primary],
      overrides: "",
      skills: [],
    };
  });
}

export function initialProjectDraft(snapshot: Pick<Snapshot, "cliProfiles" | "machines">): ProjectDraftState {
  return {
    dirPath: "",
    name: "",
    nameEdited: false,
    initializeRepoConfig: false,
    sourceMachineId: null,
    managerModelId: preferredProjectProfile(snapshot)?.id ?? "",
    useDefaultManagerModel: true,
    teamMembers: [],
  };
}

export async function submitCreateProject(
  client: ControlClient,
  snapshot: Snapshot,
  controlMachineId: string | null,
  draft: ProjectDraftState,
  onFolderChecked?: (result: NonNullable<ProjectDraftState["folderProbe"]>) => void,
  confirmRepoConfigPaths = false,
  onResourcesCreated?: (resources: CreatedProjectResources) => void,
): Promise<CreatedProjectResources & { startInitTask?: boolean }> {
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

  let checkedProbe = currentFolderProbe(draft, primaryMachineId);
  let status = checkedProbe?.status;
  if (canProbe && (!hasDirectoryKind(status) || checkedProbe?.hasDotTroupe === undefined)) {
    const priorProbe = checkedProbe;
    const probe = await probeFolder(client, primaryMachineId, dirPath);
    status = hasDirectoryKind(status) && probe.status === "unknown" ? status : probe.status;
    checkedProbe = hasDirectoryKind(status) && probe.status === "unknown"
      ? { ...priorProbe!, hasDotTroupe: probe.hasDotTroupe, dotTroupe: probe.dotTroupe }
      : { machineId: primaryMachineId, path: dirPath, ...probe };
    onFolderChecked?.(checkedProbe);
  }
  if (canProbe && status === "missing") throw new MissingProjectFolder(folderMessages.missing);
  if (draft.initializeRepoConfig && !hasDirectoryKind(status)) {
    throw Error("Check the folder on the selected machine before initializing .troupe/.");
  }
  const useRepoConfig = checkedProbe?.hasDotTroupe && checkedProbe.useRepoConfig !== false;
  if (useRepoConfig && checkedProbe?.dotTroupe?.error) throw Error(`The repository configuration cannot be loaded: ${checkedProbe.dotTroupe.error}`);
  const latest = client.store.getState().snapshot;
  const { roles } = latest;
  const teamRoles = teamRolesFromDraft(draft.teamMembers, profileIds, roleFallback);
  if (status === "plain") {
    const options = buildModelOptions(latest, controlMachineId, primaryMachineId, "plain");
    if (!closestModel(options)) throw Error("Enable a model on the source Machine in Machines & Models or change the source Machine.");
    const allowed = new Set(options.filter(option => !option.lockReason && !option.unavailableReason).map(option => option.id));
    if (!allowed.has(managerModelId) || teamRoles.some(member => member.cliOrder.some(id => !allowed.has(id)))) {
      throw Error("Cross-Machine execution requires a Git repository. Review the models on the source Machine before creating this Project.");
    }
  }
  if (draft.teamMembers.some(member => !roles.some(role => role.id === member.roleId))) {
    throw Error("Remove deleted roles before creating this project.");
  }
  const project = await client.createProject({
    name,
    ...(checkedProbe?.hasDotTroupe ? { useRepoConfig } : {}),
    ...(draft.trackerUrl?.trim() ? { trackerUrl: draft.trackerUrl.trim() } : {}),
    ...(draft.integrationBranch?.trim() ? { integrationBranch: draft.integrationBranch.trim() } : {}),
    ...(status === "git" ? { repository: name } : {}),
    primaryMachineId,
    repositories: [{ machineId: primaryMachineId, path: dirPath }],
  });

  const team = await client.createTeam({
    projectId: project.id,
    config: {
      name: draft.teamMembers.length ? `${name} Team` : "Manager Only",
      roles: teamRoles,
    },
  });

  const manager = await client.createManager({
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

  const resources = { projectId: project.id, sessionId: session.id };
  if (draft.initializeRepoConfig && !checkedProbe?.hasDotTroupe) {
    if (status === "git") return { ...resources, startInitTask: true };
    onResourcesCreated?.(resources);
    await client.call("project.initRepoConfig", {
      projectId: project.id,
      ...(confirmRepoConfigPaths ? { confirmRepoConfigPaths: true } : {}),
    });
  }

  return resources;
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
  const profileIds = useMemo(() => new Set(snapshot.cliProfiles.map(p => p.id)), [snapshot.cliProfiles]);
  const { manager, machine, machineId, missingMachine, canProbe, plain, roleFallback } = projectTarget(snapshot, draft, controlMachineId);
  const options = useMemo(() => buildModelOptions(snapshot, controlMachineId, machineId, plain ? "plain" : undefined),
    [snapshot, controlMachineId, machineId, plain]);
  const [dismissed, setDismissed] = useState(false);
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
  const [pathConfirmationRequired, setPathConfirmationRequired] = useState(false);
  const [createdResources, setCreatedResources] = useState<CreatedProjectResources | null>(null);
  const hasThisDesktop = snapshot.machines.some(item => item.address.kind === "desktop" && item.address.clientId === client.clientId);
  const applyProbe = useCallback((current: ProjectDraftState, result: FolderProbe, checkedPath: string): ProjectDraftState => {
    const previous = currentFolderProbe(current, machineId);
    const folderProbe = { machineId, path: checkedPath, ...result, useRepoConfig: previous?.useRepoConfig };
    if (previous?.useRepoConfig === false || (previous?.hasDotTroupe && !previous.dotTroupe?.error)) {
      return { ...current, folderProbe };
    }
    const summary = result.hasDotTroupe ? result.dotTroupe : null;
    const next = { ...current, folderProbe };
    if (!summary || summary.error) return next;
    if (!current.nameEdited && summary.name) next.name = summary.name;
    if (!current.trackerUrlEdited && summary.trackerUrl) next.trackerUrl = summary.trackerUrl;
    if (!current.integrationBranchEdited && summary.integrationBranch) next.integrationBranch = summary.integrationBranch;
    if (next.teamMembers.length === 0) {
      const ids = summary.roles.map(role => role.matchedRoleId).filter((id): id is string => Boolean(id));
      next.teamMembers = ids.filter((id, index) => ids.indexOf(id) === index && snapshot.roles.some(role => role.id === id))
        .map(roleId => ({ roleId, count: 0, ...roleModelDraft([roleDefaultModels?.[roleId]], profileIds, roleFallback) }));
    }
    return next;
  }, [machineId, profileIds, roleDefaultModels, roleFallback, snapshot.roles]);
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

  async function submit(form: HTMLFormElement, confirmPaths = false) {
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
      if (createdResources) {
        const updated = await client.call("project.initRepoConfig", {
          projectId: createdResources.projectId,
          ...(confirmPaths ? { confirmRepoConfigPaths: true } : {}),
        });
        if (!controller.signal.aborted) {
          setPathConfirmationRequired(false);
          setCreatedResources(null);
          onNotify?.("Initialized .troupe/.", "success");
          onCreated(createdResources.sessionId);
        }
        void updated;
        return;
      }
      const { sessionId, startInitTask } = await submitCreateProject(client, snapshot, controlMachineId, draft, folderProbe => {
        controller.signal.throwIfAborted();
        onChange(current => applyProbe(current, folderProbe, folderProbe.path));
        if (folderProbe.hasDotTroupe && !folderProbe.dotTroupe?.error) {
          throw Error("Review the detected .troupe/ configuration before creating this Project.");
        }
      }, false, resources => {
        setCreatedResources(resources);
      });
      if (!controller.signal.aborted) {
        setCreatedResources(null);
        onNotify?.(`Created project "${draft.name || draft.dirPath}"`, "success");
        if (startInitTask) openRepoConfigTask(client, sessionId, "init", onCreated);
        else onCreated(sessionId);
      }
    } catch (err) {
      if (controller.signal.aborted) return;
      if (err instanceof MissingProjectFolder) {
        flushSync(() => {
          validation.touch("path");
          setBusy(false);
        });
        focusFirstInvalid(form, { path: err.message });
      } else if (repoConfigPathWarnings(err)) {
        setPathConfirmationRequired(true);
        setError(`The exported repository configuration contains local absolute paths. ${repoConfigPathWarnings(err)!.join(" ")}`);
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
        return applyProbe(current, result, path);
      });
    }, 250);
    return () => {
      controller.abort();
      clearTimeout(timer);
    };
  }, [client, canProbe, machineId, path, pathRequired, onChange, browsing, applyProbe]);

  useEffect(() => {
    const managerId = manager?.id ?? "";
    const members = draft.teamMembers.map(member => ({
      ...member,
      ...roleModelDraft([member.useDefaultModel ? undefined : member.modelId, roleDefaultModels?.[member.roleId]], profileIds, roleFallback),
    }));
    const next = { ...draft, managerModelId: managerId,
      useDefaultManagerModel: draft.useDefaultManagerModel || !profileIds.has(draft.managerModelId), teamMembers: members };
    const aligned = plain ? alignProjectDraft(next, options, "plain", roleDefaultModels) : next;
    if (draft.managerModelId !== aligned.managerModelId || aligned.teamMembers.some((member, i) => member.modelId !== draft.teamMembers[i].modelId)) {
      if (aligned !== next) setDismissed(false);
      onChange(aligned);
    }
  }, [draft, manager, profileIds, roleDefaultModels, roleFallback, onChange, options, plain]);

  function toggleRole(roleId: string) {
    const exists = draft.teamMembers.some(member => member.roleId === roleId);
    const model = roleModelDraft([roleDefaultModels?.[roleId]], profileIds, roleFallback);
    const nextMembers = exists
      ? draft.teamMembers.filter(member => member.roleId !== roleId)
      : [...draft.teamMembers, { roleId, count: 0, ...model }];
    onChange({ ...draft, teamMembers: nextMembers });
  }

  function changeMember(member: TeamMemberDraft, patch: Partial<TeamMemberDraft>) {
    onChange({ ...draft, teamMembers: draft.teamMembers.map(item => item === member ? { ...item, ...patch } : item) });
  }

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
              const sourceMachineId = event.currentTarget.value;
              setDismissed(false);
              setError("");
              onChange(alignProjectDraft({ ...draft, sourceMachineId, folderProbe: undefined, alignment: undefined },
                buildModelOptions(snapshot, controlMachineId, sourceMachineId, "plain"), "source", roleDefaultModels));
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
                  alignment: undefined,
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
            {plain ? <Icon name="lock" size={14} /> : <span className={`dot ${folderStatus === "git" ? "dot-green" : "dot-dim"}`} aria-hidden="true" />}
            <span>{folderStatus === "git"
              ? `Git repository detected${probe?.branch ? " (" + probe.branch + ")" : ""}. Branch isolation and diff views enabled automatically.`
              : folderStatus === "plain" ? `Plain folder mode · Locked to ${machineName}. Git branches and cross-Machine execution are off.`
              : folderStatus ? folderMessages[folderStatus] : canProbe
                ? "Checking this folder on the selected machine..."
                : "Connect the selected machine to check this folder."}</span>
          </div>}
        </div>
        <div className="field">
          <div className="field-label">
            <label htmlFor="project-name-input">Project name</label>
            <span className="field-label-aux">{draft.nameEdited ? "Custom name" : probe?.dotTroupe?.name === draft.name ? "Suggested by .troupe/" : "Auto-filled from folder name"}</span>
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
        <TrackerUrlField value={draft.trackerUrl ?? ""} onChange={event => onChange({ ...draft, trackerUrl: event.currentTarget.value, trackerUrlEdited: true })} />
        {probe?.hasDotTroupe && <div className="field">
          <div className="field-label"><label htmlFor="project-branch-input">Integration branch</label><span className="field-label-aux">Optional</span></div>
          <input id="project-branch-input" className="input mono" value={draft.integrationBranch ?? ""} placeholder="main"
            onChange={event => onChange({ ...draft, integrationBranch: event.currentTarget.value, integrationBranchEdited: true })} />
        </div>}
        {probe?.hasDotTroupe ? <label className="repo-config-init-toggle">
          <input type="checkbox" checked={probe.useRepoConfig !== false} onChange={event => {
            setError("");
            onChange({ ...draft, folderProbe: { ...probe, useRepoConfig: event.currentTarget.checked } });
          }} />
          <span><strong>Use repository .troupe/ configuration</strong>
            <span className="dim-copy">{probe.useRepoConfig === false
              ? "Keep your selected roles and settings local to this Project."
              : "Share rules, roles and board settings. Your Project name and integration branch stay local."}</span>
          </span>
        </label> : <label className="repo-config-init-toggle">
          <input type="checkbox" checked={Boolean(draft.initializeRepoConfig)} onChange={event => onChange({ ...draft, initializeRepoConfig: event.currentTarget.checked })} />
          <span><strong>Initialize .troupe/ after creation</strong><span className="dim-copy">{folderStatus === "git"
            ? "Start a Manager task in the first chat to scan the files and open a pull request for you to merge."
            : "Keep this Project configuration in the repository."}</span></span>
        </label>}
        <MachineSleepWarning machines={snapshot.machines} machineId={machineId} />
      </div>
    </div>
    {probe?.hasDotTroupe && probe.useRepoConfig !== false && <section className="dot-troupe-preview" aria-label="Detected .troupe configuration">
      <div className="dot-troupe-preview-head"><strong>.troupe/ detected</strong><span className="badge badge-cyan">Repository configuration</span></div>
      {probe.dotTroupe?.error ? <p className="repo-config-inline-error" role="alert">{probe.dotTroupe.error}</p> : probe.dotTroupe && <>
        <p className="dim-copy">{probe.dotTroupe.roleCount} roles · {probe.dotTroupe.pendingCommandsCount} {probe.dotTroupe.pendingCommandsCount === 1 ? "command approval" : "command approvals"} pending</p>
        <div className="dot-troupe-preview-files">
          <span className={`badge ${probe.dotTroupe.hasRules ? "badge-green" : "badge"}`}>rules.md</span>
          <span className={`badge ${probe.dotTroupe.hasManager ? "badge-green" : "badge"}`}>manager.md</span>
          <span className={`badge ${probe.dotTroupe.hasDashboard ? "badge-green" : "badge"}`}>dashboard.json</span>
        </div>
        {probe.dotTroupe.roles.filter(role => !role.hasGlobalRole).map(role => <span className="badge badge-amber" key={role.role}>No global · {role.name ?? role.role}</span>)}
      </>}
    </section>}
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
            onChange={managerModelId => onChange({ ...draft, managerModelId, useDefaultManagerModel: false, alignment: undefined })}
          />
          {draft.alignment && manager && <div className="alignment-notice dim-copy" role="status" aria-hidden={dismissed}>
            <span>{draft.alignment === "plain" ? "Plain folder detected" : "Source Machine changed"}. Models aligned to {machineName}.</span>
            <button type="button" className="btn btn-ghost btn-xs" aria-label="Dismiss alignment notice" disabled={dismissed} onClick={() => setDismissed(true)}><Icon name="close" size={14} /></button>
          </div>}
          {!manager && !missingMachine && <div className="dim-copy" role="status">
            {plain ? `No models enabled on ${machineName}. Enable a CLI Profile in Machines & Models or change the source Machine. `
              : "Enable a model in Machines & Models to create this project. "}{onGoToModels &&
              <button type="button" className="btn btn-ghost btn-xs" onClick={onGoToModels}>Configure models</button>}
          </div>}
          {manager?.config.machineId && findMachine(snapshot.machines, manager.config.machineId) !== machine &&
            <MachineSleepWarning machines={snapshot.machines} machineId={manager.config.machineId} />}
        </div>
      </div>
    </div>

    <ProjectRolePicker roles={snapshot.roles} members={draft.teamMembers} options={options}
      preferredMachineId={machine?.id ?? machineId} onToggle={toggleRole} modelId={member => member.modelId}
      onModelChange={(member, modelId) => changeMember(member, { modelId, useDefaultModel: false, matchedDefault: undefined })}
      renderDetails={member => {
        const from = options.find(option => option.id === member.matchedDefault && option.lockReason);
        return from && <div className="role-match-note dim-copy">Global default on {from.machineName} matched to {machineName} for this plain folder.</div>;
      }}
      onCountChange={(member, count) => changeMember(member, { count })} />
    {error && <p role="alert" className="inline-alert">{error}
      {pathConfirmationRequired && <button type="button" className="btn btn-xs btn-primary" onClick={() => { const form = document.getElementById(formId); if (form instanceof HTMLFormElement) void submit(form, true); }}>Confirm repository paths</button>}
      {createdResources && <button type="button" className="btn btn-xs" onClick={() => { const sessionId = createdResources.sessionId; setCreatedResources(null); setPathConfirmationRequired(false); onCreated(sessionId); }}>Open created Project</button>}
    </p>}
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
        alignment: undefined,
        name: current.nameEdited ? current.name : basenameOf(folder.path),
        folderProbe: folder.kind
          ? { machineId, path: folder.path.trim(), status: folder.kind, branch: folder.branch }
          : path === folder.path.trim() ? probe : undefined,
      }));
      onNotify?.(`Selected folder: ${folder.path}`);
    }}
  />}</>;
}
