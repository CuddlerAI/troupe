import { useId, useLayoutEffect, useMemo, useRef, useState, type FormEvent, type ReactNode } from "react";
import { flushSync } from "react-dom";
import { gitBranchError, requiredPath, requiredText, useFormValidation } from "./form-validation";
import { Icon } from "./icons";
import { SettingsBranchPicker } from "./integration-branch-picker";
import { TrackerUrlField } from "./tracker-url-field";
import type { ControlClient } from "./control-client";
import type { MachineCommands, ManagerConfig, Project, ProjectConfig, RepoLocation, Session, Snapshot, TeamConfig } from "./generated/contract";
import type { DesktopFiles } from "./import-wizard";
import { findMachine, machineLabel, useControlMachineId } from "./machine-label";
import { MachineSleepWarning } from "./machine-sleep-warning";
import { ModalDialog } from "./modal-dialog";
import { buildCliOrder, buildModelOptions, ModelCombobox } from "./model-spec";
import { alignedOrder, alignedRoles, AlignmentAlert, modelConflicts } from "./plain-folder-models";
import type { ProjectAction } from "./project-actions";
import { ProjectTeamFields, resolveTeamRoles } from "./project-team-fields";
import type { RepoConfigEdit } from "./repo-config";
import { RpcError } from "./rpc";
import type { Notify } from "./toast-stack";

function EditDialog({ title, submitLabel, initialFocus, className = "", locked = false, saveBlocked = false, validate, onSave, onClose, children }: {
  title: string;
  submitLabel: string;
  initialFocus?: string;
  className?: string;
  locked?: boolean;
  saveBlocked?: boolean;
  validate(form: HTMLFormElement): boolean;
  onSave(): Promise<unknown>;
  onClose(): void;
  children: ReactNode;
}) {
  const formId = useId();
  const scrollTarget = useRef(initialFocus);
  const saving = useRef(false);
  const [submitting, setSubmitting] = useState(false);
  const busy = submitting || locked;
  const [error, setError] = useState("");

  function dismiss() {
    if (!saving.current && !locked) onClose();
  }

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (saving.current || locked || saveBlocked) return;
    setError("");
    if (!validate(event.currentTarget)) return;
    saving.current = true;
    setSubmitting(true);
    try {
      await onSave();
      onClose();
    } catch (err) {
      if (err instanceof RpcError && err.code === 1001) {
        const rule = err.data && typeof err.data === "object" && "rule" in err.data ? err.data.rule : undefined;
        setError(`Project rules cannot relax a restriction (1001 ruleLoosened). ${typeof rule === "string" ? rule : err.message}`);
      } else {
        setError(err instanceof Error ? err.message : String(err));
      }
    } finally {
      saving.current = false;
      setSubmitting(false);
    }
  }

  return <ModalDialog aria-label={title} className={className} onDismiss={dismiss} initialFocus={initialFocus ?? 'input[name="name"]'}>
    <div className="modal-head">
      <strong>{title}</strong>
      <button type="button" className="btn btn-ghost btn-sm" aria-label="Close" disabled={busy} onClick={dismiss}><Icon name="close" size={14} /></button>
    </div>
    <form id={formId} className="modal-body" noValidate onSubmit={submit} onFocus={event => {
      if (scrollTarget.current && event.target.matches(scrollTarget.current)) {
        scrollTarget.current = undefined;
        event.target.scrollIntoView({ block: "center" });
      }
    }}>
      <fieldset className="form-stack" disabled={busy}>{children}</fieldset>
    </form>
    <div className="modal-foot">
      {error && <p className="inline-alert" role="alert">{error}</p>}
      <button type="button" className="btn" disabled={busy} onClick={dismiss}>Cancel</button>
      <button type="submit" form={formId} className="btn btn-primary" disabled={busy || saveBlocked}>{submitting ? "Saving..." : submitLabel}</button>
    </div>
  </ModalDialog>;
}

export function RenameTaskModal({ client, session, onClose }: {
  client: ControlClient;
  session: Session;
  onClose(): void;
}) {
  const [name, setName] = useState(session.name);
  const validation = useFormValidation({ name: requiredText(name, "Enter a task name.") });
  return <EditDialog title="Rename task" submitLabel="Rename task" className="sm" validate={validation.validate} onClose={onClose} onSave={async () => {
    await client.call("session.update", { id: session.id, config: { name: name.trim() } });
  }}>
    <div className="field">
      <label htmlFor="rename-task-name">Task name</label>
      <input id="rename-task-name" className="input" name="name" required value={name} {...validation.field("name")}
        onChange={event => setName(event.currentTarget.value)} />
      {validation.error("name") && <span className="field-error" id={validation.errorId("name")}>{validation.error("name")}</span>}
    </div>
  </EditDialog>;
}

const projectFields = {
  integrationBranch: "Integration branch", hostingUrl: "Hosting URL", trackerUrl: "Tracker URL",
  worktreeRoot: "Worktree root", prepareCommand: "Prepare command", cleanupCommand: "Cleanup command",
} as const;

function projectTeamSettings(snapshot: Snapshot, project: Project, profileIds: Set<string>, roleDefaultModels: Record<string, string>) {
  const manager = snapshot.managers.find(item => item.projectId === project.id);
  const team = snapshot.teams.find(item => item.id === manager?.config.defaultTeamId && item.projectId === project.id)
    ?? snapshot.teams.find(item => item.projectId === project.id);
  return {
    managerId: manager?.id,
    teamId: team?.id,
    config: {
      name: team?.config.name ?? `${project.config.name} Team`,
      roles: resolveTeamRoles(team?.config.roles ?? [], profileIds, roleDefaultModels),
    },
  };
}

function teamDraftError(config: TeamConfig, profileIds: Set<string>) {
  if (config.roles.length && !profileIds.size) return "Enable at least one model in Machines & Models first.";
  if (config.roles.some(member => !profileIds.has(member.cliOrder[0]))) return "Select a model for every role before saving.";
}

export function EditProjectModal({ client, project, repoEdit, snapshot, roleDefaultModels, desktopFiles, onNotify, onClose, onProjectAction, projectBusy }: {
  client: ControlClient;
  project: Project;
  repoEdit?: RepoConfigEdit;
  snapshot: Snapshot;
  roleDefaultModels: Record<string, string>;
  desktopFiles?: DesktopFiles;
  onNotify: Notify;
  onProjectAction(project: Project, action: ProjectAction): void;
  projectBusy: boolean;
  onClose(): void;
}) {
  const controlId = useControlMachineId(client);
  const { machines } = snapshot;
  const [tab, setTab] = useState<"General" | "Team & roles">("General");
  const profileIds = new Set(snapshot.cliProfiles.map(profile => profile.id));
  const [teamEdits, setTeamEdits] = useState<{ target: ReturnType<typeof projectTeamSettings>; draft: TeamConfig }>();
  const target = teamEdits?.target ?? projectTeamSettings(snapshot, project, profileIds, roleDefaultModels);
  const teamDraft = teamEdits?.draft ?? target.config;
  const source = repoEdit?.setting.kind;
  const manager = source === "manager" || project.directoryKind === "plain" ? snapshot.managers.find(item => item.id === target.managerId) : undefined;
  const [managerChanges, setManagerChanges] = useState<Partial<Pick<ManagerConfig, "cliOrder" | "handbook" | "scope">>>({});
  const order = managerChanges.cliOrder ?? manager?.config.cliOrder;
  const managerChanged = manager && (managerChanges.cliOrder !== undefined || managerChanges.handbook !== undefined && managerChanges.handbook !== manager.config.handbook ||
    managerChanges.scope !== undefined && managerChanges.scope !== manager.config.scope);
  const [pendingDefaultTeamId, setPendingDefaultTeamId] = useState<string>();
  const [savedGeneral, setSavedGeneral] = useState<ProjectConfig>();
  const [changes, setChanges] = useState<Partial<ProjectConfig>>({});
  const draft = { ...project.config, ...changes };
  const models = buildModelOptions(snapshot, controlId, draft.primaryMachineId, project.directoryKind);
  const { managerLocked, teamLocked, subject } = modelConflicts(models, order, teamDraft.roles);
  const registeredRows = useMemo(() => project.config.repositories.map((location, index) => ({ ...location, key: -(index + 1) })),
    [project.config.repositories]);
  const [editedRows, setRows] = useState<typeof registeredRows>();
  const rows = editedRows ?? registeredRows;
  const fieldErrors: Record<string, string | undefined> = { name: requiredText(draft.name, "Enter a project name.") };
  for (const row of rows) fieldErrors[`path-${row.key}`] = requiredPath(row.path, "Enter a folder path for this repository.");
  fieldErrors.integrationBranch = gitBranchError(draft.integrationBranch ?? "", { required: false });
  fieldErrors.teamName = (target.managerId || target.teamId) ? requiredText(teamDraft.name, "Enter a team name.") : undefined;
  const validation = useFormValidation(fieldErrors);
  const nextKey = useRef(0);
  const machineIds = new Set([draft.primaryMachineId, ...rows.map(row => row.machineId)]);
  const registeredControl = controlId ? findMachine(machines, controlId) : undefined;
  for (const machine of machines) {
    if (machine !== registeredControl || !controlId || !machineIds.has(controlId)) machineIds.add(machine.id);
  }
  if (controlId && !registeredControl) machineIds.add(controlId);
  const options = [...machineIds].map(id => {
    const label = machineLabel(machines, controlId, id);
    const alias = id === controlId && registeredControl && id !== registeredControl.id && machineIds.has(registeredControl.id);
    return <option key={id} value={id}>{alias ? `${label} (${id})` : label}</option>;
  });

  function updateRow(key: number, patch: Partial<RepoLocation>) {
    setRows(rows.map(row => row.key === key ? { ...row, ...patch } : row));
  }

  async function save() {
    const repositories = rows.map(({ machineId, path }) => ({ machineId, path }));
    const general = { ...draft, name: draft.name.trim(), repositories };
    if (general.machineCommands?.[general.primaryMachineId]) {
      general.machineCommands = { ...general.machineCommands };
      delete general.machineCommands[general.primaryMachineId];
    }
    const baseline = savedGeneral ?? project.config;
    const generalChanged = (Object.keys(changes) as (keyof ProjectConfig)[]).some(key => general[key] !== baseline[key]) ||
      (editedRows !== undefined && JSON.stringify(repositories) !== JSON.stringify(baseline.repositories));
    const teamChanged = teamEdits && (teamDraft.name.trim() !== target.config.name ||
      JSON.stringify(teamDraft.roles) !== JSON.stringify(target.config.roles));

    const teamError = teamChanged && teamDraftError(teamDraft, profileIds);
    if (teamError) {
      setTab("Team & roles");
      throw Error(teamError);
    }
    if (generalChanged) {
      try {
        await client.call("project.update", { id: project.id, config: general });
      } catch (err) {
        setTab("General");
        throw err;
      }
      setSavedGeneral(general);
    }
    const generalProgress = generalChanged || savedGeneral ? "General settings saved. " : "";
    let defaultTeamId = pendingDefaultTeamId;
    if (teamChanged) {
      const roles = teamDraft.roles.map(member => ({
        ...member, cliOrder: buildCliOrder(member.cliOrder[0], member.cliOrder, profileIds),
      }));
      const config = { name: teamDraft.name.trim(), roles };
      try {
        const team = target.teamId ? await client.call("team.update", { id: target.teamId, config })
          : await client.call("team.create", { projectId: project.id, config });
        setTeamEdits({ target: { ...target, teamId: team.id, config }, draft: { ...teamDraft, roles } });
        if (!target.teamId && target.managerId) {
          defaultTeamId = team.id;
          setPendingDefaultTeamId(team.id);
        }
      } catch (err) {
        setTab("Team & roles");
        throw Error(`${generalProgress}Could not save the team. ${err instanceof Error ? err.message : String(err)}`);
      }
    }
    if (defaultTeamId || managerChanged) {
      try {
        const latest = client.store.getState().snapshot.managers.find(item => item.id === target.managerId);
        if (!latest) throw Error("The Manager is no longer available.");
        if (managerChanged || (defaultTeamId && latest.config.defaultTeamId !== defaultTeamId)) {
          const config = { ...latest.config, ...managerChanges, defaultTeamId: defaultTeamId ?? latest.config.defaultTeamId };
          await client.call("manager.update", { id: latest.id, config });
        }
      } catch (err) {
        if (managerChanged) {
          setTab("General");
          throw err;
        }
        setTab("Team & roles");
        throw Error(`${generalProgress}Team saved. Could not switch the Manager's default team. ${err instanceof Error ? err.message : String(err)}`);
      }
    }
    if (generalChanged || teamChanged || defaultTeamId || managerChanged) {
      onNotify("Project settings saved", "success");
      repoEdit?.onSaved();
    }
  }

  function setMachineCommands(id: string, value?: MachineCommands) {
    const machineCommands = { ...draft.machineCommands };
    if (value) machineCommands[id] = value;
    else delete machineCommands[id];
    setChanges({ ...changes, machineCommands });
  }

  const primary = findMachine(machines, draft.primaryMachineId);
  const repository = rows.find(row => row.machineId === draft.primaryMachineId ||
    (primary && findMachine(machines, row.machineId) === primary))?.path ?? "";
  const commandMachineIds = new Set(machines.filter(machine => machine !== primary).map(machine => machine.id));
  if (controlId && !registeredControl) commandMachineIds.add(controlId);
  for (const id of Object.keys(draft.machineCommands ?? {})) commandMachineIds.add(id);
  commandMachineIds.delete(draft.primaryMachineId);
  const generalFields = <div role="tabpanel" aria-label="General" className="form-stack">
    <div className="grid-2">
      <div className="field">
        <label htmlFor="edit-project-name">Project name</label>
        <input id="edit-project-name" className="input" name="name" required value={draft.name} {...validation.field("name")}
          onChange={event => setChanges({ ...changes, name: event.currentTarget.value })} />
        {validation.error("name") && <span className="field-error" id={validation.errorId("name")}>{validation.error("name")}</span>}
      </div>
      <label className="field">Primary machine
        <select className="input" name="primaryMachineId" value={draft.primaryMachineId}
          onChange={event => setChanges({ ...changes, primaryMachineId: event.currentTarget.value })}>{options}</select>
      </label>
    </div>
    <MachineSleepWarning machines={machines} machineId={draft.primaryMachineId} />
    <label className="field">Project rules
      <textarea className="input" name="rules" value={draft.rules ?? ""} onChange={event => setChanges({ ...changes, rules: event.currentTarget.value })} />
    </label>
    {project.directoryKind === "plain" && manager && order && <div className="field combo-stacked">
      <div className="field-label">Manager model<span className="field-label-aux">Default for new Sessions</span></div>
      <ModelCombobox compact ariaLabel="Manager model" value={order[0]} options={models} preferredMachineId={primary?.id ?? draft.primaryMachineId}
        onChange={id => setManagerChanges({ ...managerChanges, cliOrder: buildCliOrder(id, order.slice(1), profileIds) })} />
    </div>}
    {manager && source === "manager" && <>
      <label className="field">Manager handbook
        <textarea className="input" name="handbook" value={managerChanges.handbook ?? manager.config.handbook}
          onChange={event => setManagerChanges({ ...managerChanges, handbook: event.currentTarget.value })} />
      </label>
      <label className="field">Manager scope
        <textarea className="input" name="scope" value={managerChanges.scope ?? manager.config.scope}
          onChange={event => setManagerChanges({ ...managerChanges, scope: event.currentTarget.value })} />
      </label>
    </>}
    <fieldset className="settings-group form-card">
      <legend>Repository paths</legend>
      {rows.map((row, index) => {
        const pathKey = `path-${row.key}`;
        const address = findMachine(machines, row.machineId)?.address;
        const picker = address?.kind === "desktop" && address.clientId === client.clientId ? desktopFiles?.pickFolder : undefined;
        return <div className="form-stack" key={row.key}>
          <label className="field">Machine {index + 1}
            <select className="input" name="machineId" value={row.machineId}
              onChange={event => updateRow(row.key, { machineId: event.currentTarget.value })}>{options}</select>
          </label>
          <div className="field">
            <label htmlFor={`edit-project-${pathKey}`}>Repository path {index + 1}</label>
            <input id={`edit-project-${pathKey}`} className="input mono" name="path" required value={row.path} {...validation.field(pathKey)}
              onChange={event => updateRow(row.key, { path: event.currentTarget.value })} />
            {validation.error(pathKey) && <span className="field-error" id={validation.errorId(pathKey)}>{validation.error(pathKey)}</span>}
          </div>
          <div className="form-actions">
            {picker && <FolderPicker key={JSON.stringify([row.machineId, row.path])} pick={picker}
              onPick={path => updateRow(row.key, { path })} />}
            <button type="button" className="btn btn-sm" onClick={() => setRows(rows.filter(item => item.key !== row.key))}>Remove</button>
          </div>
        </div>;
      })}
      <div className="form-actions"><button type="button" className="btn btn-sm" onClick={() => {
        const key = nextKey.current++;
        setRows([...rows, { key, machineId: draft.primaryMachineId, path: "" }]);
      }}>Add repository</button></div>
    </fieldset>
    <div className="grid-2">
      {(Object.keys(projectFields) as (keyof typeof projectFields)[]).map(field => {
        if (field === "trackerUrl") return <TrackerUrlField key={field} value={draft.trackerUrl ?? ""}
          onChange={event => setChanges({ ...changes, trackerUrl: event.currentTarget.value || null })} />;
        const command = field === "prepareCommand" || field === "cleanupCommand";
        const Input = command ? "textarea" : "input";
        return <div className="field" key={field}>
          <label htmlFor={`edit-project-${field}`}>{projectFields[field]}</label>
          {field === "integrationBranch" ? <SettingsBranchPicker key={JSON.stringify([project.id, draft.primaryMachineId, repository])}
            client={client} projectId={project.id} value={draft.integrationBranch ?? ""}
            settings={{ machineId: draft.primaryMachineId, repository, field: validation.field(field) }}
            select={integrationBranch => setChanges(current => ({ ...current, integrationBranch }))} />
          : <Input id={`edit-project-${field}`} className="input" name={field} value={draft[field] ?? ""}
            onChange={event => {
            const value = event.currentTarget.value;
            setChanges({ ...changes, [field]: !value && command ? null : value });
          }} />}
          {validation.error(field) && <span className="field-error" id={validation.errorId(field)}>{validation.error(field)}</span>}
        </div>;
      })}
    </div>
    {commandMachineIds.size > 0 && <fieldset className="settings-group form-card">
      <legend>Commands on other machines</legend>
      {[...commandMachineIds].map(id => {
        const name = machineLabel(machines, controlId, id);
        const commands = draft.machineCommands?.[id];
        return <div key={id} className="form-stack">
          <label className="field">{name}
            <select className="input" aria-label={`Commands on ${name}`} value={commands?.kind ?? "skip"}
              onChange={event => {
                const mode = event.currentTarget.value;
                setMachineCommands(id, mode === "reusePrimary" ? { kind: "reusePrimary" } : mode === "override" ? { kind: "override" } : undefined);
              }}>
              <option value="skip">Skip commands</option>
              <option value="reusePrimary">Reuse primary machine commands</option>
              <option value="override">Use custom commands</option>
            </select>
          </label>
          {commands?.kind === "override" && <div className="grid-2">
            {(["prepareCommand", "cleanupCommand"] as const).map(field => <label className="field" key={field}>{projectFields[field]}
              <textarea className="input" aria-label={`${projectFields[field]} on ${name}`} value={commands[field] ?? ""}
                onChange={event => setMachineCommands(id, { ...commands, [field]: event.currentTarget.value || null })} />
            </label>)}
          </div>}
        </div>;
      })}
    </fieldset>}
    <fieldset className="settings-group form-card project-danger-zone">
      <legend>Danger zone</legend>
      <p className="dim-copy">{project.closed
        ? "Reopen to resume monitoring and create tasks."
        : "Closing pauses monitoring and keeps the project and its archives."}</p>
      <div className="form-actions">
        <button type="button" className="btn" disabled={projectBusy}
          onClick={() => onProjectAction(project, project.closed ? "reopen" : "close")}>
          {project.closed ? "Reopen project" : "Close project"}
        </button>
        <button type="button" className="btn btn-danger" disabled={projectBusy}
          onClick={() => onProjectAction(project, "remove")}>Remove project...</button>
      </div>
    </fieldset>
  </div>;

  return <EditDialog title="Edit project settings" submitLabel="Save changes" className="project-settings-modal" onSave={save} onClose={onClose}
    initialFocus={source === "rules" ? '[name="rules"]' : source === "commands" ? '[name="prepareCommand"]' : source === "manager" ? '[name="handbook"]' : undefined}
    locked={projectBusy} saveBlocked={managerLocked || teamLocked}
    validate={form => {
      const firstError = Object.keys(fieldErrors).find(field => fieldErrors[field]);
      if (firstError) {
        const errorTab = firstError === "teamName" ? "Team & roles" : "General";
        if (errorTab !== tab) flushSync(() => setTab(errorTab));
      }
      return validation.validate(form);
    }}>
    <div className="seg-tabs" role="tablist" aria-label="Project settings">
      {(["General", "Team & roles"] as const).map(item => <button key={item} type="button" role="tab" aria-selected={tab === item}
        className={tab === item ? "seg-tab active" : "seg-tab"} onClick={() => setTab(item)}>{item}</button>)}
    </div>
    {(managerLocked || teamLocked) && <AlignmentAlert options={models}
      subject={subject}
      machineName={machineLabel(machines, controlId, draft.primaryMachineId)}
      onAlign={() => {
        if (managerLocked && order) setManagerChanges({ ...managerChanges, cliOrder: alignedOrder(models, order) });
        if (teamLocked) setTeamEdits({ target, draft: { ...teamDraft, roles: alignedRoles(models, teamDraft.roles) } });
      }} />}
    {tab === "General" ? generalFields : <div role="tabpanel" aria-label={tab} className="form-stack">
      {target.managerId || target.teamId ? <ProjectTeamFields validation={validation} snapshot={snapshot} config={teamDraft} onChange={nextTeam => setTeamEdits({ target, draft: nextTeam })}
        options={models} primaryMachineId={project.directoryKind === "plain" ? primary?.id ?? draft.primaryMachineId : undefined}
        roleDefaultModels={roleDefaultModels} profileIds={profileIds} />
        : <p className="dim-copy">This Project has no Manager or team to edit.</p>}
    </div>}
  </EditDialog>;
}

function FolderPicker({ pick, onPick }: {
  pick: NonNullable<DesktopFiles["pickFolder"]>;
  onPick(path: string): void;
}) {
  const [error, setError] = useState("");
  const applySelection = useRef<typeof onPick | null>(null);
  useLayoutEffect(() => {
    applySelection.current = onPick;
    return () => { applySelection.current = null; };
  }, [onPick]);
  return <>
    <button type="button" className="btn btn-sm" onClick={async event => {
      setError("");
      const button = event.currentTarget;
      try {
        const folder = await pick();
        if (folder && !button.matches(":disabled")) applySelection.current?.(folder.path);
      } catch {
        setError("Could not open the folder picker. Enter the path instead.");
      }
    }}>Browse...</button>
    {error && <span role="alert">{error}</span>}
  </>;
}
