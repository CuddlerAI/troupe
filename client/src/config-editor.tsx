import { useId, useRef, useState } from "react";
import { TrackerUrlField } from "./tracker-url-field";
import { formatProfileName } from "./cli-flags";
import type { ControlClient } from "./control-client";
import type { CliProfile, ProjectConfig, SkillPack, SkillSelection, Snapshot, TeamRole } from "./generated/contract";
import { LinkState } from "./import-links";
import { SkillPicker } from "./skill-packs";

const titles = { team: "Team", project: "Project", manager: "Manager", role: "Role", machineProfile: "Machine Profile" };
type Kind = keyof typeof titles;
export type ConfigTarget = { kind: Kind; id?: string; projectId?: string };
const defaultTarget: ConfigTarget = { kind: "team" };
const descriptions: Record<Kind, string> = {
  team: "Configure role composition, counts, and model tier order for a reusable team.",
  project: "Register repository paths and rules for a project.",
  manager: "Assign project scope, default team, and model tier order for a Manager.",
  role: "Define role instructions and code-write permissions.",
  machineProfile: "Select shared skills to sync onto machines using this profile.",
};
type Template = Snapshot["teams" | "projects" | "managers" | "roles" | "machineProfiles"][number];
type Named = { id: string; config: { name: string } };
type NonCliProfileNamed = Named & { config: { flags?: never } };

function Options({ rows, value, placeholder = "Select" }: {
  rows: NonCliProfileNamed[]; value?: string | null; placeholder?: string;
}) {
  return <><option value="">{placeholder}</option>
    {value && !rows.some(r => r.id === value) && <option value={value}>Deleted ({value})</option>}
    {rows.map(row => <option key={row.id} value={row.id}>{row.config.name}</option>)}</>;
}

function Members({ roles, snapshot }: { roles: TeamRole[]; snapshot: Snapshot }) {
  const [members, setMembers] = useState(() => roles.map((data, key) => ({ key, data })));
  const [next, setNext] = useState(roles.length);
  const [profile] = snapshot.cliProfiles;
  const [role] = snapshot.roles;
  return <fieldset><legend>Team members</legend>{members.map(({ key, data }, i) =>
    <fieldset key={key}><legend>Member {i + 1}</legend>
      <label>Role<select name="roleId" required defaultValue={data.roleId}><Options rows={snapshot.roles} value={data.roleId} /></select></label>
      <label>Count<input type="number" min="0" max="65535" name="count" defaultValue={data.count} required /></label>
      <Order profiles={snapshot.cliProfiles} order={data.cliOrder} name={`order-${key}`} />
      <input type="hidden" name="memberKey" value={key} />
      <label>Team overrides<textarea name="overrides" defaultValue={data.overrides} /></label>
      <input type="hidden" name="skills" value={JSON.stringify(data.skills)} />
      <SkillPicker packs={snapshot.skillPacks} selected={data.skills} change={skills =>
        setMembers(members.map(m => m.key === key ? { key, data: { ...data, skills } } : m))} />
      <button type="button" className="btn btn-ghost btn-sm" onClick={() => setMembers(members.filter(m => m.key !== key))}>Remove role</button>
    </fieldset>)}
    <button type="button" className="btn btn-sm" onClick={() => {
      setMembers([...members, { key: next, data: { roleId: role?.id ?? "", count: 0, cliOrder: [profile?.id ?? ""], overrides: "", skills: [] } }]);
      setNext(next + 1);
    }}>Add role</button>
  </fieldset>;
}

function ProfileSkills({ skills, packs }: { skills: SkillSelection[]; packs: SkillPack[] }) {
  const [selected, setSelected] = useState(skills);
  return <><input type="hidden" name="skills" value={JSON.stringify(selected)} />
    <SkillPicker packs={packs} selected={selected} change={setSelected} deletedHint="Remove selections from deleted packs before saving."
      hint={count => `${count ? `${count} selected` : "None selected — machines with this Machine Profile will not sync skills"}. All CLIs receive the selected skills.`} /></>;
}

function Order({ profiles, order, name }: { profiles: CliProfile[]; order: string[]; name: string }) {
  return <fieldset><legend>Model tier order (1–5)</legend>{Array.from({ length: 5 }, (_, i) =>
    <label key={i}>Tier {i + 1}<select name={name} required={i === 0} defaultValue={order[i] ?? ""}>
      <option value="">Select</option>
      {order[i] && !profiles.some(profile => profile.id === order[i]) && <option value={order[i]}>Deleted ({order[i]})</option>}
      {profiles.map(profile => <option key={profile.id} value={profile.id}>{formatProfileName(profile)}</option>)}
    </select></label>)}</fieldset>;
}

const projectFields = {
  repository: "Repository", integrationBranch: "Integration branch", hostingUrl: "Hosting URL",
  worktreeRoot: "Worktree root", primaryMachineId: "Primary machine ID", prepareCommand: "Prepare command", cleanupCommand: "Cleanup command",
};
const optional = new Set(["repository", "integrationBranch", "hostingUrl", "worktreeRoot", "prepareCommand", "cleanupCommand"]);
type ProjectValues = Partial<Record<keyof typeof projectFields, string | null>> & Partial<Pick<ProjectConfig, "trackerUrl" | "repositories">>;
export function ProjectInputs({ values, machines, prefix = "" }: { values?: ProjectValues; machines: Named[]; prefix?: string }) {
  const machineList = useId();
  const machineId = values?.primaryMachineId || machines[0]?.id || "machine:dev";
  const input = (field: keyof typeof projectFields) => <label key={field}>{projectFields[field]}
    <input name={prefix + field} defaultValue={values?.[field] ?? ""} required={!optional.has(field)}
      list={field === "primaryMachineId" ? machineList : undefined} /></label>;
  return <>
    <fieldset className="project-fields"><legend>Repository</legend>
      {input("repository")}{input("integrationBranch")}{input("hostingUrl")}
      <TrackerUrlField name={prefix + "trackerUrl"} defaultValue={values?.trackerUrl ?? ""} />
    </fieldset>
    <fieldset className="project-fields"><legend>Machine &amp; folders</legend>
      {input("primaryMachineId")}{input("worktreeRoot")}
      <datalist id={machineList}>{machines.map(machine => <option key={machine.id} value={machine.id}>{machine.config.name}</option>)}</datalist>
      {!machines.length && <p className="dim-copy">Connect a machine in Settings → Machines &amp; Models, or enter a Machine ID.</p>}
      <label className="repository-paths">Machine folder paths (one per line: Machine ID + space + path)
        <textarea name={prefix + "repositories"} required placeholder={machineId + " /work/project"}
          defaultValue={values?.repositories?.map(r => `${r.machineId} ${r.path}`).join("\n")} /></label>
    </fieldset>
    <fieldset className="project-fields"><legend>Hooks (optional)</legend>
      {input("prepareCommand")}{input("cleanupCommand")}
    </fieldset>
  </>;
}

export function projectConfig(text: (key: string) => string): Omit<ProjectConfig, "name" | "rules"> {
  const repositories = text("repositories").split("\n").filter(Boolean).map(line => {
    const parts = /^(\S+)\s+(.+)$/.exec(line.trim());
    if (!parts) throw Error("Enter each repository location as: machineId /path/to/folder");
    return { machineId: parts[1], path: parts[2] };
  });
  return { repository: text("repository"), integrationBranch: text("integrationBranch"), hostingUrl: text("hostingUrl"),
    trackerUrl: text("trackerUrl") || null, worktreeRoot: text("worktreeRoot"), primaryMachineId: text("primaryMachineId"),
    prepareCommand: text("prepareCommand") || null, cleanupCommand: text("cleanupCommand") || null, repositories };
}

function Fields({ kind, row, snapshot }: { kind: Kind; row?: Template; snapshot: Snapshot }) {
  const cfg = row?.config;
  if (kind === "team") return <Members snapshot={snapshot} roles={cfg && "roles" in cfg ? cfg.roles : []} />;
  if (kind === "project") {
    const p = cfg && "repositories" in cfg ? cfg : undefined;
    return <><ProjectInputs values={p} machines={snapshot.machines} />
      <label>Project rules<textarea name="rules" defaultValue={p?.rules} /></label></>;
  }
  if (kind === "manager") {
    const m = cfg && "scope" in cfg ? cfg : undefined;
    return <><label>Scope<input name="scope" defaultValue={m?.scope} required /></label>
      <label>Default Team<select name="defaultTeamId" required defaultValue={m?.defaultTeamId ?? ""}><Options rows={snapshot.teams} value={m?.defaultTeamId} /></select></label>
      <Order profiles={snapshot.cliProfiles} order={m?.cliOrder ?? []} name="cliOrder" />
      <label>Handbook<textarea name="handbook" defaultValue={m?.handbook} /></label></>;
  }
  if (kind === "role") {
    const r = cfg && "instructions" in cfg ? cfg : undefined;
    return <><label>Instructions<textarea name="instructions" defaultValue={r?.instructions} /></label>
      <label><input type="checkbox" name="writesCode" defaultChecked={r?.writesCode ?? true} /> Writes code</label></>;
  }
  return <ProfileSkills packs={snapshot.skillPacks} skills={cfg && "skills" in cfg ? cfg.skills : []} />;
}

async function save(client: ControlClient, kind: Kind, id: string | undefined, form: FormData) {
  const text = (key: string) => String(form.get(key) ?? "");
  const all = (key: string) => form.getAll(key).map(String);
  const order = (key: string): [string, ...string[]] => {
    const [first, ...rest] = all(key).filter(Boolean);
    if (!first) throw Error("Select at least one model");
    return [first, ...rest];
  };
  const name = text("name");
  const projectId = text("projectId");
  switch (kind) {
    case "team": {
      const roles = all("memberKey").map((key, i) => ({
        roleId: all("roleId")[i], count: Number(all("count")[i]), cliOrder: order(`order-${key}`),
        overrides: all("overrides")[i], skills: JSON.parse(all("skills")[i]),
      }));
      const config = { name, roles };
      return id ? client.call("team.update", { id, config }) : client.call("team.create", { projectId: projectId || null, config });
    }
    case "role": {
      const config = { name, instructions: text("instructions"), writesCode: form.has("writesCode") };
      return id ? client.call("role.update", { id, config }) : client.call("role.create", config);
    }
    case "machineProfile": {
      const config = { name, skills: JSON.parse(text("skills")) as SkillSelection[] };
      return id ? client.call("machineProfile.update", { id, config }) : client.call("machineProfile.create", config);
    }
    case "project": {
      const config = { name, ...projectConfig(text), rules: text("rules") };
      return id ? client.call("project.update", { id, config }) : client.call("project.create", config);
    }
    case "manager": {
      const config = { name, scope: text("scope"), defaultTeamId: text("defaultTeamId"), cliOrder: order("cliOrder"), handbook: text("handbook") };
      return id ? client.call("manager.update", { id, config }) : client.call("manager.create", { projectId, config });
    }
  }
}

export function ConfigEditor({ client, snapshot, importLinksProblem = null, initialTarget = defaultTarget }: {
  client: ControlClient; snapshot: Snapshot; importLinksProblem?: string | null; initialTarget?: ConfigTarget;
}) {
  const [location, setLocation] = useState(initialTarget);
  const [message, report] = useState("");
  const [busy, setBusy] = useState(false);
  const nameInput = useRef<HTMLInputElement>(null);
  const kind = location.kind;
  const select = (id: string) => setLocation({ ...location, id });
  const rows: Template[] = snapshot[`${kind}s`];
  const id = location.id ?? rows[0]?.id ?? "";
  const row = rows.find(r => r.id === id);
  const owner = row && "projectId" in row ? row.projectId : location.projectId;
  async function action(work: () => Promise<void>) {
    if (busy) return;
    setBusy(true);
    report("");
    try { await work(); } catch (error) { report(error instanceof Error ? error.message : String(error)); }
    finally { setBusy(false); }
  }
  return <section className="config-editor" aria-label="Configuration">
    <header className="admin-header"><h2>Configuration</h2><p>Manage projects, teams, roles, managers, and machine profiles.</p></header>
    <nav aria-label="Configuration types">{(Object.keys(titles) as Kind[]).map(k =>
      <button type="button" key={k} className="btn btn-sm" disabled={busy} aria-pressed={kind === k} onClick={() => { setLocation({ kind: k }); report(""); }}>{titles[k]}</button>)}</nav>
    <div className="config-layout"><aside>
      <button type="button" className="new-config" disabled={busy} onClick={() => { select(""); report(""); window.requestAnimationFrame(() => nameInput.current?.focus()); }}>New {titles[kind]}</button>
      {rows.map(r => <button type="button" key={r.id} aria-pressed={id === r.id} disabled={busy} onClick={() => { select(r.id); report(""); }}>{r.config.name}</button>)}
      <button type="button" disabled={busy} onClick={() => void action(async () => { await client.call(`${kind}.list`, {}); })}>Refresh</button>
    </aside><div>
      {id && !row ? <p>Deleted {titles[kind]} ({id})</p> :
        <form key={JSON.stringify([kind, id, row])} onSubmit={event => {
          event.preventDefault();
          const data = new FormData(event.currentTarget);
          void action(async () => { const result = await save(client, kind, row?.id, data); select(result.id); report("Saved"); });
        }}>
          <div className="form-heading"><h3>{row ? row.config.name : `New ${titles[kind]}`}</h3>
            <p>{descriptions[kind]}</p></div>
          {row && <p><code>{row.id}</code></p>}
          {row && (kind === "role" || kind === "project") && <LinkState problem={importLinksProblem}
            link={"sourceLink" in row ? row.sourceLink : "rulesLink" in row ? row.rulesLink : null} />}
          <label>Name<input ref={nameInput} name="name" required defaultValue={row?.config.name} /></label>
          {(kind === "team" || kind === "manager") && <label>Project<select name="projectId" disabled={!!row} defaultValue={owner ?? ""} required={kind === "manager"}>
            <Options rows={snapshot.projects} value={owner} placeholder={kind === "team" ? "Global" : "Select"} /></select></label>}
          <Fields kind={kind} row={row} snapshot={snapshot} />
          <button className="config-save" disabled={busy}>Save</button>
        </form>}
      {kind === "team" && row && !owner && snapshot.projects.length > 0 &&
        <form onSubmit={event => { event.preventDefault(); const projectId = String(new FormData(event.currentTarget).get("projectId"));
          void action(async () => { const copy = await client.call("team.copy", { teamId: row.id, projectId }); select(copy.id); report("Copied"); });
        }}><label>Copy to Project<select name="projectId" required><Options rows={snapshot.projects} /></select></label>
          <button className="btn btn-sm" disabled={busy}>Create project copy</button></form>}
      {message && <p role="status">{message}</p>}
    </div></div></section>;
}
