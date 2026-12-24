import { useState } from "react";
import { ProjectInputs, projectConfig } from "./config-editor";
import type { ControlClient } from "./control-client";
import type { DesktopPick, PickKind } from "./ipc-types";
import type { ImportCandidate, ImportMode, ImportSource, ImportTarget, Snapshot } from "./generated/contract";
import { Icon } from "./icons";
import { useMachineLabel } from "./machine-label";

export type DesktopFiles = {
  pick(kind: PickKind): Promise<DesktopPick | null>;
  pickFolder?: () => Promise<{ path: string; isGit: boolean } | null>;
};

type Choice = "role" | "projectRules" | "newProject" | "skip";
type Item = {
  candidate: ImportCandidate; choice: Choice; roleName: string; projectId: string; mode: ImportMode;
  replacements: Record<string, string | undefined>; content?: string; created?: { id: string; name: string }; done?: string; error?: string;
};

function message(error: unknown) {
  return error instanceof Error ? error.message : String(error);
}

function replacements(item: Item) {
  const chosen: Record<string, string> = {};
  for (const [from, to] of Object.entries(item.replacements)) {
    if (to === undefined) continue;
    if (!to.trim()) throw Error(`Enter replacement path for ${from}`);
    if (to !== from) chosen[from] = to.trim();
  }
  return chosen;
}

function Candidate({ item, index, snapshot, problem, change }: {
  item: Item; index: number; snapshot: Snapshot; problem: string | null; change: (next: Partial<Item>) => void;
}) {
  const { candidate } = item;
  const prefix = `${index}:`;
  return <fieldset className="import-candidate" aria-label={candidate.source.path} disabled={!!item.done}>
    <legend className="mono">{candidate.source.path}</legend>
    <div className="import-candidate-grid">
      <label>Import as<select value={item.choice} onChange={event => change({ choice: event.target.value as Choice })}>
        <option value="role">Role</option>
        <option value="projectRules" disabled={!!problem}>Existing Project rules</option>
        <option value="newProject" disabled={!!problem}>New Project &amp; rules</option>
        <option value="skip">Skip</option>
      </select></label>
      {item.choice === "role" && <label>Role name<input value={item.roleName} required onChange={event => change({ roleName: event.target.value })} /></label>}
      {item.choice === "projectRules" && <label>Project<select value={item.projectId} required onChange={event => change({ projectId: event.target.value })}>
        <option value="">Select</option>
        {snapshot.projects.map(project => <option key={project.id} value={project.id}>{project.config.name}</option>)}
      </select></label>}
    </div>
    {problem && <p className="import-blocked">Linking and project rules import are disabled: {problem}</p>}
    {item.choice === "newProject" && (item.created
      ? <p className="dim-copy">Created Project "{item.created.name}"; click Import again to attach rules</p>
      : <fieldset className="import-project"><legend>New Project (prefilled from file)</legend>
        <label>Project name<input name={prefix + "name"} required defaultValue={candidate.projectFields.name ?? ""} /></label>
        <ProjectInputs values={candidate.projectFields} machines={snapshot.machines} prefix={prefix} />
      </fieldset>)}
    {item.choice !== "skip" && <>
      <fieldset className="import-mode"><legend>Import mode</legend>
        <div className="import-mode-pills">
          <label className={item.mode === "copy" ? "import-mode-pill active" : "import-mode-pill"}>
            <input type="radio" name={`${prefix}mode`} checked={item.mode === "copy"} onChange={() => change({ mode: "copy" })} />Copy
          </label>
          {candidate.linkAllowed
            ? <label className={item.mode === "link" ? "import-mode-pill active" : "import-mode-pill"}>
                <input type="radio" name={`${prefix}mode`} checked={item.mode === "link"} disabled={!!problem} onChange={() => change({ mode: "link" })} />Replace with symlink
              </label>
            : <p className="dim-copy">Remote files can only be copied</p>}
        </div>
      </fieldset>
      {candidate.absolutePaths.length > 0 && <fieldset className="import-paths"><legend>Hardcoded absolute paths (check to replace)</legend>
        <ul>{candidate.absolutePaths.map(path => <li key={path}><code>{path}</code>
          <label><input type="checkbox" checked={item.replacements[path] !== undefined}
            onChange={event => change({ replacements: { ...item.replacements, [path]: event.target.checked ? path : undefined } })} />Replace</label>
          <label>With<input value={item.replacements[path] ?? path} disabled={item.replacements[path] === undefined}
            onChange={event => change({ replacements: { ...item.replacements, [path]: event.target.value } })} /></label>
        </li>)}</ul>
      </fieldset>}
    </>}
    {item.done && <p role="status">{item.done}</p>}
    {item.error && <p role="alert">{item.error}</p>}
  </fieldset>;
}

export function ImportWizard({ client, snapshot, problem, desktop, embedded = false }: {
  client: ControlClient; snapshot: Snapshot; problem: string | null; desktop: DesktopFiles; embedded?: boolean;
}) {
  const [source, setSource] = useState("control");
  const [paths, setPaths] = useState("");
  const [items, setItems] = useState<Item[]>([]);
  const [report, setReport] = useState("");
  const [busy, setBusy] = useState(false);
  const sshMachines = snapshot.machines.filter(machine => machine.address.kind === "ssh");
  const machineName = useMachineLabel(client, snapshot.machines);
  const update = (index: number, next: Partial<Item>) => setItems(rows => rows.map((row, i) => i === index ? { ...row, ...next } : row));

  async function preview(sources: { input: ImportSource; content?: string }[], failed: string[]) {
    const found: Item[] = [];
    for (const { input, content } of sources) {
      try {
        for (const candidate of await client.call("config.previewImport", input))
          if (!found.some(item => item.candidate.source.path === candidate.source.path)) found.push({ candidate, content, choice: "role", mode: "copy", replacements: {}, projectId: "",
            roleName: candidate.suggestedTarget?.kind === "role" ? candidate.suggestedTarget.name : "" });
      } catch (error) {
        failed.push(`${input.path}: ${message(error)}`);
      }
    }
    setItems(found);
    setReport(failed.join("\n") || (found.length ? "" : "No Markdown files found"));
  }

  async function previewPaths() {
    setBusy(true);
    setReport("");
    const lines = paths.split("\n").map(line => line.trim()).filter(Boolean);
    await preview(lines.map(path => ({ input: source === "control" ? { path } : { machineId: source, path } })), []);
    setBusy(false);
  }

  async function previewDesktop(kind: PickKind) {
    setBusy(true);
    setReport("");
    try {
      const picked = await desktop.pick(kind);
      if (picked) await preview(picked.files.map(({ path, content }) => ({ input: { path, content }, content })),
        picked.skipped.map(({ path, reason }) => `${path}: ${reason}`));
    } catch (error) {
      setReport(message(error));
    }
    setBusy(false);
  }

  async function importOne(item: Item, index: number, form: FormData) {
    const pathReplacements = replacements(item);
    const text = (key: string) => String(form.get(`${index}:${key}`) ?? "").trim();
    let target: ImportTarget;
    let done: string;
    if (item.choice === "role") {
      target = { kind: "role", name: item.roleName.trim() };
      done = `Imported as Role "${target.name}"`;
    } else {
      let project = item.choice === "projectRules"
        ? { id: item.projectId, name: snapshot.projects.find(row => row.id === item.projectId)?.config.name ?? item.projectId }
        : item.created;
      if (!project) {
        const created = await client.call("project.create", { name: text("name"), ...projectConfig(text), rules: "" });
        project = { id: created.id, name: created.config.name };
        update(index, { created: project });
      }
      target = { kind: "projectRules", projectId: project.id };
      done = `Imported as Project "${project.name}" rules`;
    }
    const importSource = item.content === undefined ? item.candidate.source : { ...item.candidate.source, content: item.content };
    await client.call("config.import", { source: importSource, target, mode: item.mode, pathReplacements });
    update(index, { done, error: undefined });
  }

  async function apply(form: FormData) {
    setBusy(true);
    for (const [index, item] of items.entries()) {
      if (item.choice === "skip" || item.done) continue;
      try { await importOne(item, index, form); } catch (error) { update(index, { error: message(error) }); }
    }
    setBusy(false);
  }

  const sourceForm = <>
    <form className="import-source-form" onSubmit={event => { event.preventDefault(); void previewPaths(); }}>
      <label>Source<select value={source} disabled={busy} onChange={event => { setSource(event.target.value); setItems([]); setReport(""); }}>
        <option value="control">Control plane machine</option>
        {sshMachines.map(machine => <option key={machine.id} value={machine.id}>
          SSH Machine: {machineName(machine.id)}{machine.connection === "online" ? "" : " (offline)"}</option>)}
        <option value="desktop">Files on this desktop</option>
      </select></label>
      {source === "desktop" ? <div className="import-desktop">
        <button type="button" className="btn btn-sm" disabled={busy} onClick={() => void previewDesktop("files")}>Select files...</button>
        <button type="button" className="btn btn-sm" disabled={busy} onClick={() => void previewDesktop("directory")}>Select folder...</button>
      </div> : <>
        <label>Files or folders (one absolute path per line on {source === "control" ? "control plane" : machineName(source)})
          <textarea value={paths} placeholder="/home/user/.agents/team" onChange={event => setPaths(event.target.value)} required /></label>
        <button type="submit" className="btn btn-primary btn-sm" disabled={busy}>Scan Markdown</button>
      </>}
    </form>
    {report && <p role="alert" className="import-report">{report}</p>}
  </>;

  return <section className="import-wizard" aria-label="Import roles and project rules">
    {embedded ? <>
      <p className="dim-copy">Scan ~/.agents/team or any folder into Roles or Project rules.</p>
      {sourceForm}
    </> : <div className="settings-surface-card">
      <div className="settings-card-head">
        <div className="settings-card-head-left">
          <Icon name="upload" size={14} />
          <strong>Import Markdown</strong>
        </div>
        <span className="settings-xs-copy">Scan ~/.agents/team or any folder into Roles or Project rules</span>
      </div>
      <div className="settings-card-body">
        {sourceForm}
      </div>
    </div>}

    {items.length > 0 && <div className="settings-surface-card">
      <div className="settings-card-head">
        <div className="settings-card-head-left">
          <strong>Detected Markdown Files</strong>
          <span className="badge badge-mono">{items.length}</span>
        </div>
        <span className="settings-xs-copy">Choose target, import mode, and path replacements</span>
      </div>
      <div className="settings-card-body">
        <form className="import-candidates-form" onSubmit={event => { event.preventDefault(); void apply(new FormData(event.currentTarget)); }}>
          {items.map((item, index) => <Candidate key={item.candidate.source.path} item={item} index={index} snapshot={snapshot} problem={problem}
            change={next => update(index, next)} />)}
          <div className="form-actions">
            <button type="submit" className="btn btn-primary btn-sm" disabled={busy}>Import selected files</button>
          </div>
        </form>
      </div>
    </div>}
  </section>;
}
