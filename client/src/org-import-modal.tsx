import { useRef, useState } from "react";
import type { ControlClient } from "./control-client";
import { ModalDialog } from "./modal-dialog";
import type { Notify } from "./toast-stack";
import type { OrgModelBinding, OrgRoleResolution, PortableTeamTemplate, Snapshot } from "./generated/contract";
import { useControlMachineId } from "./machine-label";
import { buildCliOrder, buildModelOptions, cliDisplayName, ModelCombobox, resolveProfileId } from "./model-spec";
import { findOrgRoleConflict, matchOrgModelPreferences, orgRoleNameKey } from "./org-import";
import { RpcError } from "./rpc";

const resolutionLabels = {
  reuseExisting: "Reuse existing",
  createCopy: "Create copy",
  overwriteExisting: "Overwrite existing",
} as const;

const matchLabels = { exact: "Exact", closest: "Closest", fallback: "Fallback", unmatched: "Unmatched" };

function gitSourceKey(url: string) {
  const value = url.trim();
  const repoPath = (path: string) => path.replace(/\/+$/, "").replace(/\.git$/, "");
  if (value.includes("://") && URL.canParse(value)) {
    const parsed = new URL(value);
    parsed.hostname = parsed.hostname.toLowerCase();
    parsed.pathname = repoPath(parsed.pathname);
    return parsed.href;
  }
  return repoPath(value);
}

function importError(error: unknown) {
  if (error instanceof RpcError) {
    const data = error.data && typeof error.data === "object" ? error.data : {};
    if (error.code === 1001) {
      const rule = "rule" in data && typeof data.rule === "string" ? " " + data.rule : "";
      return "Rule conflict (1001). The imported team would relax a restriction." + rule;
    }
    if (error.code === 1004) {
      const names = "names" in data && Array.isArray(data.names) ? data.names.filter(name => typeof name === "string") : [];
      return "Name conflict (1004). Review the names before importing. " + names.join(", ");
    }
  }
  return "Could not import the team. Check the connection and try again.";
}

export function OrgImportModal({ client, snapshot, registryId, template, onClose, onNotify }: {
  client: ControlClient;
  snapshot: Snapshot;
  registryId: string;
  template: PortableTeamTemplate;
  onClose(): void;
  onNotify: Notify;
}) {
  const controlMachineId = useControlMachineId(client);
  const [name, setName] = useState(template.name);
  const [projectId, setProjectId] = useState("");
  const [resolutions, setResolutions] = useState(new Map<string, OrgRoleResolution>());
  const [orders, setOrders] = useState(new Map<string, string[]>());
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const saving = useRef(false);

  const options = buildModelOptions(snapshot, controlMachineId);
  const available = new Set(options.map(opt => opt.id));
  const roles = template.roles.map(member => {
    const slug = member.roleSlug;
    const role = template.roleDefinitions.find(definition => definition.slug === slug)!;
    const existing = findOrgRoleConflict(role.name, snapshot.roles);
    const decision = resolutions.get(slug);
    const resolution = existing && (decision?.kind === "createCopy" || decision?.roleId === existing.id) ? decision : undefined;
    const matches = matchOrgModelPreferences(member.modelPreferences, snapshot.cliProfiles, controlMachineId);
    const candidates = orders.get(slug) ?? matches.flatMap(match => match.profileId ? [match.profileId] : []);
    const order = buildCliOrder(resolveProfileId(candidates, available), candidates, available);
    const skills = member.skills.map(skill => {
      const sourceKey = gitSourceKey(skill.sourceUrl);
      const pack = snapshot.skillPacks.find(item => item.config.source.kind === "git"
        && gitSourceKey(item.config.source.url) === sourceKey
        && item.skills.some(entry => entry.name === skill.skill && entry.enabled && !entry.conflict));
      return { skill, pack };
    });
    return { slug, role, existing, member, resolution, matches, order, skills };
  });

  function nameTaken(name: string, slug: string) {
    const key = orgRoleNameKey(name);
    return !!findOrgRoleConflict(name, snapshot.roles) || roles.some(row => row.slug !== slug
      && orgRoleNameKey(row.resolution?.kind === "createCopy" ? row.resolution.newName : row.role.name) === key);
  }

  function saveResolution(resolution: OrgRoleResolution) {
    setResolutions(current => new Map(current).set(resolution.roleSlug, resolution));
  }

  function chooseResolution(row: typeof roles[number], kind: OrgRoleResolution["kind"]) {
    if (kind === "createCopy") {
      let suffix = 1;
      let newName = row.role.name.trim() + " (copy)";
      while (nameTaken(newName, row.slug)) newName = row.role.name.trim() + " (copy " + ++suffix + ")";
      saveResolution({ kind, roleSlug: row.slug, newName });
    } else if (row.existing) {
      saveResolution({ kind, roleSlug: row.slug, roleId: row.existing.id });
    }
  }

  function setOrder(slug: string, order: string[]) {
    setOrders(current => new Map(current).set(slug, order));
  }

  function selectModel(row: typeof roles[number], rank: number, id: string) {
    const next = [...row.order];
    const previousRank = next.indexOf(id);
    if (previousRank !== -1) next[previousRank] = next[rank];
    next[rank] = id;
    setOrder(row.slug, next);
  }

  const valid = !!name.trim() && (!projectId || snapshot.projects.some(project => project.id === projectId))
    && roles.every(row => (!row.existing || row.resolution)
      && (row.resolution?.kind !== "createCopy" || (!!row.resolution.newName.trim() && !nameTaken(row.resolution.newName, row.slug)))
      && !!row.order[0]);

  async function submit() {
    if (!valid || saving.current) return;
    saving.current = true;
    setBusy(true);
    setError("");
    try {
      const result = await client.call("orgRegistry.importTeam", {
        registryId, teamSlug: template.slug, targetTeamName: name.trim(), projectId: projectId || null,
        roleResolutions: roles.flatMap(({ resolution }) => {
          if (!resolution) return [];
          return [resolution.kind === "createCopy" ? { ...resolution, newName: resolution.newName.trim() } : resolution];
        }),
        modelBindings: roles.map(({ slug, order }): OrgModelBinding => ({ roleSlug: slug, cliOrder: order })),
        skillBindings: roles.flatMap(({ slug, skills }) => skills.map(({ skill, pack }) =>
          ({ roleSlug: slug, sourceUrl: skill.sourceUrl, skill: skill.skill, packId: pack?.id ?? null }))),
      });
      const missing = result.missingSkills.map(skill => skill.skill).join(", ");
      onNotify(`Imported "${result.team.config.name}".` + (missing ? " Missing skills: " + missing : ""), "success");
      onClose();
    } catch (error) {
      setError(importError(error));
    } finally {
      saving.current = false;
      setBusy(false);
    }
  }

  return (
    <ModalDialog className="org-modal" aria-label="Import team" onDismiss={() => { if (!saving.current) onClose(); }}
      initialFocus='input[name="targetTeamName"]'>
      <div className="modal-head"><strong>Import team</strong></div>
      <div className="modal-body">
        <label className="field">Team name
          <input className="input" name="targetTeamName" value={name} disabled={busy} onChange={event => setName(event.currentTarget.value)} />
        </label>
        <label className="field">Scope
          <select className="input" name="projectId" value={projectId} disabled={busy} onChange={event => setProjectId(event.currentTarget.value)}>
            <option value="">Global</option>
            {snapshot.projects.map(project => <option key={project.id} value={project.id}>Project · {project.config.name}</option>)}
          </select>
        </label>
        {!options.length && <p className="inline-alert">Enable a model in Settings → Machines &amp; Models before importing.</p>}
        {roles.map(row => <section key={row.slug} className="form-stack" aria-label={row.role.name}>
          <h3>{row.role.name}</h3>
          {row.existing && <fieldset className="form-stack" disabled={busy}>
            <legend>A local role named {row.existing.config.name.trim()} already exists</legend>
            <div className="form-actions">
              {(Object.keys(resolutionLabels) as OrgRoleResolution["kind"][]).map(kind => <label key={kind}>
                <input type="radio" name={"resolution-" + row.slug} value={kind} checked={row.resolution?.kind === kind}
                  onChange={() => chooseResolution(row, kind)} /> {resolutionLabels[kind]}
              </label>)}
            </div>
            {row.resolution?.kind === "createCopy" && <label className="field">New role name
              <input className="input" aria-label={"Copy name for " + row.role.name} value={row.resolution.newName}
                onChange={event => saveResolution({ kind: "createCopy", roleSlug: row.slug, newName: event.currentTarget.value })} />
              {(!row.resolution.newName.trim() || nameTaken(row.resolution.newName, row.slug)) &&
                <span className="inline-alert">Enter a unique, nonempty role name.</span>}
            </label>}
            {row.resolution?.kind === "overwriteExisting" && <p>New tasks use the updated role. Running Worktrees keep their frozen copy.</p>}
          </fieldset>}
          <div>
            <strong>Organization preferences</strong>
            <ol>{row.member.modelPreferences.map((pref, rank) => <li key={rank}>
              {cliDisplayName(pref.cli)} · {pref.model}{pref.reasoning && " · " + pref.reasoning} <span className="badge">{matchLabels[row.matches[rank].status]}</span>
            </li>)}</ol>
          </div>
          <strong>Local model order</strong>
          {row.order.map((id, rank) => <div className="form-stack" key={rank}>
            <label>Rank {rank + 1}</label>
            <ModelCombobox compact ariaLabel={row.role.name + " model " + (rank + 1)} placeholder="Choose a local model"
              value={id} options={options} disabled={busy} onChange={value => selectModel(row, rank, value)} />
            {row.order.length > 1 && <button type="button" className="btn btn-ghost btn-xs" disabled={busy}
              aria-label={"Remove " + row.role.name + " model " + (rank + 1)}
              onClick={() => setOrder(row.slug, row.order.filter((_, index) => rank !== index))}>Remove model</button>}
          </div>)}
          {row.order.length < 5 && options.some(opt => !row.order.includes(opt.id)) && <div><button type="button" className="btn btn-sm"
            disabled={busy || row.order.includes("")} onClick={() => setOrder(row.slug, [...row.order, options.find(opt => !row.order.includes(opt.id))!.id])}>
            Add model</button></div>}
          {!!row.skills.length && <div>
            <strong>Git skills</strong>
            <ul>{row.skills.map(({ skill, pack }, index) => <li key={index}>
              <strong>{skill.skill}</strong> · {pack ? "Matched · " + pack.config.name : "Missing · skipped on import"} <span className="dim-copy">{skill.sourceUrl}</span>
            </li>)}</ul>
            {row.skills.some(({ pack }) => !pack) && <p>Install missing skills later in Skills &amp; Import.</p>}
          </div>}
        </section>)}
        {error && <p className="inline-alert" role="alert">{error}</p>}
      </div>
      <div className="modal-foot">
        <button type="button" className="btn" disabled={busy} onClick={onClose}>Cancel</button>
        <button type="button" className="btn btn-primary" disabled={!valid || busy} onClick={() => void submit()}>{busy ? "Importing..." : "Import team"}</button>
      </div>
    </ModalDialog>
  );
}
