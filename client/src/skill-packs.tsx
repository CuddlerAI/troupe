import { useState } from "react";
import type { ControlClient } from "./control-client";
import type {
  Cli, ConversationContent, PackSkill, Role, RpcApplicationError, SkillPack, SkillPackConfig, SkillSelection, SkillSource, SkillSync,
  SkillUnavailableReason, Snapshot,
} from "./generated/contract";
import { profileProblem } from "./machine-profile";
import { findMachine, useMachineLabel } from "./machine-label";
import { RpcError } from "./rpc";

type Preview = { source: SkillSource; commit: string; skills: PackSkill[]; name: string; enabled: string[] };
type Retry = { config: SkillPackConfig; id?: string; commit?: string; done?: () => void };
type Conflict = Retry & { names: string[] };
type Choices = Record<string, "here" | "there">;
type Outcome = { origin: string; message: string; conflict?: Conflict };
type NameConflict = Extract<RpcApplicationError, { code: 1004 }>["data"];
type Actions = {
  busy: boolean; outcome?: Outcome; packs: SkillPack[];
  run(origin: string, work: () => Promise<string>): Promise<void>;
  save(origin: string, retry: Retry): Promise<void>;
  resolve(origin: string, conflict: Conflict, choices: Choices): void;
  dismiss(): void;
};

const syncLabels: Record<SkillSync, string> = { synced: "Synced", outdated: "Outdated", missing: "Missing", conflict: "Conflict" };
const unavailableLabels: Record<SkillUnavailableReason, string> = {
  packDeleted: "Pack deleted", notInPack: "Not in pack", disabled: "Disabled or conflicted", notOnMachine: "Not synced on machine",
};
const short = (commit?: string | null) => commit?.slice(0, 7) ?? "unpinned";
const sourceText = (source: SkillSource) => source.kind === "git" ? source.url : `Local folder ${source.path}`;
const packName = (packs: SkillPack[], id: string) => packs.find(pack => pack.id === id)?.config.name ?? id;
const inPack = (packs: SkillPack[], id: string) => {
  const pack = packs.find(item => item.id === id);
  return pack ? ` (${pack.config.name})` : "";
};
const pickable = (skill: PackSkill) => skill.enabled && !skill.conflict;
const holderOf = (packs: SkillPack[], name: string, except?: string) =>
  packs.find(pack => pack.id !== except && pack.config.enabledSkills.includes(name));

const unopenable: Record<string, string> = {
  reserved: "Conflicts with a reserved claude name and cannot be enabled",
  duplicate: "Duplicate skill name inside this pack",
  invalidName: "Invalid directory name and cannot be enabled",
};
const blocked = (conflict?: string | null) => !!conflict && Object.hasOwn(unopenable, conflict);
const conflictText = (conflict: string, packs: SkillPack[]) =>
  unopenable[conflict] ?? `Conflicts with enabled skill in pack "${packName(packs, conflict)}"`;

const toggled = (names: string[], name: string, order: PackSkill[]) =>
  names.includes(name) ? names.filter(n => n !== name) : order.map(s => s.name).filter(n => n === name || names.includes(n));

function SkillToggles({ skills, enabled, packs, disabled, toggle }: {
  skills: PackSkill[]; enabled: string[]; packs: SkillPack[]; disabled: boolean; toggle: (name: string) => void;
}) {
  return <ul className="skill-toggles">{skills.map(skill => <li key={skill.path}>
    <label><input type="checkbox" checked={enabled.includes(skill.name)} disabled={disabled || blocked(skill.conflict)}
      onChange={() => toggle(skill.name)} />{skill.name} <code>{skill.path}</code></label>
    {skill.conflict && <small className="skill-conflict">{conflictText(skill.conflict, packs)}</small>}
  </li>)}</ul>;
}

function ConflictChoice({ origin, conflict, actions }: { origin: string; conflict: Conflict; actions: Actions }) {
  const [choices, setChoices] = useState<Choices>({});
  return <div className="skill-choice" aria-label="Conflicting skills">
    <p>Choose which pack keeps each conflicting skill name:</p>
    {conflict.names.map(name => {
      const holder = holderOf(actions.packs, name, conflict.id);
      if (!holder) return <p key={name}>{name}: invalid or duplicate name; skipped on retry</p>;
      return <fieldset key={name}><legend>{name}</legend>
        <label><input type="radio" name={`keep-${name}`} checked={choices[name] === "here"}
          onChange={() => setChoices({ ...choices, [name]: "here" })} />Keep here and disable {name} in "{holder.config.name}"</label>
        <label><input type="radio" name={`keep-${name}`} checked={choices[name] === "there"}
          onChange={() => setChoices({ ...choices, [name]: "there" })} />Keep in "{holder.config.name}" and leave {name} off here</label>
      </fieldset>;
    })}
    <div className="form-actions">
      <button type="button" className="btn btn-primary btn-sm" disabled={actions.busy || conflict.names.some(name => holderOf(actions.packs, name, conflict.id) && !choices[name])}
        onClick={() => actions.resolve(origin, conflict, choices)}>Retry with selection</button>
      <button type="button" className="btn btn-sm" disabled={actions.busy} onClick={actions.dismiss}>Cancel</button>
    </div>
  </div>;
}

function Feedback({ origin, actions }: { origin: string; actions: Actions }) {
  const outcome = actions.outcome?.origin === origin ? actions.outcome : undefined;
  if (!outcome) return null;
  return <>{outcome.conflict && <ConflictChoice key={outcome.conflict.names.join("\n")} origin={origin} conflict={outcome.conflict} actions={actions} />}
    {outcome.message && <p role="status">{outcome.message}</p>}</>;
}

function ImportPack({ client, actions }: { client: ControlClient; actions: Actions }) {
  const [preview, setPreview] = useState<Preview>();
  const origin = "import";
  return <section className="skill-import" aria-label="Import Skill Pack"><h3>Import Skill Pack</h3>
    <form onSubmit={event => {
      event.preventDefault();
      const form = new FormData(event.currentTarget);
      const address = String(form.get("address")).trim();
      const source: SkillSource = form.get("kind") === "git" ? { kind: "git", url: address } : { kind: "directory", path: address };
      void actions.run(origin, async () => {
        const result = await client.call("skillPack.preview", source);
        const name = address.replace(/\/+$/, "").split("/").pop()?.replace(/\.git$/, "") || address;
        setPreview({ source, commit: result.commit, skills: result.skills, name, enabled: [] });
        return "";
      });
    }}>
      <label>Source<select name="kind" defaultValue="git"><option value="git">Git repository</option><option value="directory">Control plane folder</option></select></label>
      <label className="skill-import-address">URL or path<input name="address" required placeholder="https://github.com/org/skills.git or /path/to/skills" /></label>
      <button className="primary-button" disabled={actions.busy}>Preview</button>
    </form>
    {preview && <div className="skill-preview" aria-label="Import preview">
      <p>{preview.skills.length} skills · commit <code>{short(preview.commit)}</code> · select skills to enable</p>
      <label>Pack name<input name="name" value={preview.name} onChange={event => setPreview({ ...preview, name: event.currentTarget.value })} /></label>
      <SkillToggles skills={preview.skills} enabled={preview.enabled} packs={actions.packs} disabled={actions.busy}
        toggle={name => setPreview({ ...preview, enabled: toggled(preview.enabled, name, preview.skills) })} />
      <div className="form-actions">
        <button type="button" className="btn btn-primary btn-sm" disabled={actions.busy || !preview.name.trim()} onClick={() => void actions.save(origin, { done: () => setPreview(undefined),
          config: { name: preview.name.trim(), source: preview.source, enabledSkills: preview.enabled, lockedCommit: preview.commit } })}>Import</button>
        <button type="button" className="btn btn-sm" disabled={actions.busy} onClick={() => setPreview(undefined)}>Cancel</button>
      </div>
    </div>}
    <Feedback origin={origin} actions={actions} />
  </section>;
}

function SyncTable({ client, pack, snapshot }: { client: ControlClient; pack: SkillPack; snapshot: Snapshot }) {
  const machineName = useMachineLabel(client, snapshot.machines);
  const skills = [...new Set(pack.installations.map(row => row.skill))];
  const rows = new Map<string, { machineId: string; cli: Cli; status: Map<string, SkillSync> }>();
  for (const row of pack.installations) {
    const key = `${row.machineId}\n${row.cli}`;
    const entry = rows.get(key) ?? { machineId: row.machineId, cli: row.cli, status: new Map() };
    entry.status.set(row.skill, row.status);
    rows.set(key, entry);
  }
  const withoutProfile = snapshot.machines.flatMap(machine => {
    const problem = profileProblem(machine, snapshot.machineProfiles);
    return problem ? [{ machine, problem }] : [];
  });
  const withoutProfileNote = withoutProfile.length > 0 && <div className="skill-sync-unprofiled">
    <p>Assign a Machine Profile in Machines &amp; Models so these machines sync skills:</p>
    <ul>{withoutProfile.map(({ machine, problem }) => <li key={machine.id}>{machine.config.name}: {problem}</li>)}</ul>
  </div>;
  if (!rows.size) return <><p className="skill-sync-empty">No machines are syncing skills from this pack yet.</p>{withoutProfileNote}</>;
  return <><div className="skill-sync"><table aria-label={`Sync status for ${pack.config.name}`}>
    <thead><tr><th>Machine</th><th>CLI</th>{skills.map(skill => <th key={skill}>{skill}</th>)}</tr></thead>
    <tbody>{[...rows].map(([key, row]) => {
      const machine = findMachine(snapshot.machines, row.machineId);
      return <tr key={key}>
        <td>{machineName(row.machineId)}{machine?.connection === "offline" && " (offline, syncs on reconnect)"}</td>
        <td>{row.cli}</td>
        {skills.map(skill => {
          const status = row.status.get(skill);
          return <td key={skill} className={status && `sync-${status}`}>{status ? syncLabels[status] : "—"}</td>;
        })}
      </tr>;
    })}</tbody>
  </table></div>{withoutProfileNote}</>;
}

function PackCard({ client, pack, snapshot, actions }: { client: ControlClient; pack: SkillPack; snapshot: Snapshot; actions: Actions }) {
  const [deleting, setDeleting] = useState(false);
  const teams = pack.teamIds.map(id => snapshot.teams.find(team => team.id === id)?.config.name ?? id);
  const available = pack.availableCommit;
  return <article className="skill-pack" aria-label={`Skill Pack ${pack.config.name}`}>
    <h3>{pack.config.name}</h3>
    <p className="skill-source">{sourceText(pack.config.source)} · pinned at <code>{short(pack.config.lockedCommit)}</code></p>
    {available && <p className="skill-update">Update available <code>{short(available)}</code>
      <button type="button" className="btn btn-sm" disabled={actions.busy}
        onClick={() => void actions.save(pack.id, { id: pack.id, config: pack.config, commit: available })}>Update to latest</button></p>}
    <SkillToggles skills={pack.skills} enabled={pack.config.enabledSkills} packs={actions.packs} disabled={actions.busy}
      toggle={name => void actions.save(pack.id, { id: pack.id,
        config: { ...pack.config, enabledSkills: toggled(pack.config.enabledSkills, name, pack.skills) } })} />
    <SyncTable client={client} pack={pack} snapshot={snapshot} />
    {deleting ? <div role="alert" className="skill-delete">
      <p>{teams.length ? `Referenced by teams: ${teams.join(", ")}. Removing this pack invalidates those selections.` : "No team references skills in this pack."}
        {" "}Running Claude and Antigravity roles keep their frozen copies; Codex roles use machine symlinks and will lose these skills.</p>
      <div className="form-actions">
        <button type="button" className="btn btn-primary btn-sm" disabled={actions.busy} onClick={() => void actions.run(pack.id, async () => {
          await client.call("skillPack.delete", { id: pack.id });
          return "";
        })}>Confirm delete</button>
        <button type="button" className="btn btn-sm" disabled={actions.busy} onClick={() => setDeleting(false)}>Cancel</button>
      </div>
    </div> : <button type="button" className="btn btn-ghost btn-sm" disabled={actions.busy} onClick={() => setDeleting(true)}>Delete pack</button>}
    <Feedback origin={pack.id} actions={actions} />
  </article>;
}

export function SkillPackPage({ client, snapshot }: { client: ControlClient; snapshot: Snapshot }) {
  const packs = snapshot.skillPacks;
  const [busy, setBusy] = useState(false);
  const [outcome, setOutcome] = useState<Outcome>();
  async function run(origin: string, work: () => Promise<string>, retry?: Retry) {
    if (busy) return;
    setBusy(true);
    setOutcome(undefined);
    try {
      setOutcome({ origin, message: await work() });
      retry?.done?.();
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error);
      const names = error instanceof RpcError && error.code === 1004 ? (error.data as NameConflict).names : undefined;
      setOutcome({ origin, message, conflict: names && retry ? { ...retry, names } : undefined });
    } finally {
      setBusy(false);
    }
  }
  async function store({ config, id, commit }: Retry, closed: string[] = []) {
    if (!id) {
      await client.call("skillPack.create", config);
      return `Imported "${config.name}"`;
    }
    const dropped = packs.find(pack => pack.id === id)!.config.enabledSkills.filter(name => !config.enabledSkills.includes(name));
    if (!commit || dropped.length) await client.call("skillPack.update", { id, config });
    if (!commit) return "";
    closed.push(...dropped.map(name => `${name} in "${config.name}"`));
    await client.call("skillPack.pin", { packId: id, commit });
    return `Updated to ${short(commit)}`;
  }
  const actions: Actions = {
    busy, outcome, packs,
    run: (origin, work) => run(origin, work),
    save: (origin, retry) => run(origin, () => store(retry), retry),
    resolve(origin, conflict, choices) {
      const kept = conflict.names.filter(name => choices[name] === "here" && holderOf(packs, name, conflict.id));
      const config = { ...conflict.config, enabledSkills: conflict.config.enabledSkills.filter(name =>
        !conflict.names.includes(name) || kept.includes(name)) };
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
            await client.call("skillPack.update", { id: holder.id, config: { ...holder.config,
              enabledSkills: holder.config.enabledSkills.filter(name => !names.includes(name)) } });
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
  return <section className="skill-packs" aria-label="Skill Packs">
    <header className="admin-header"><h2>Skill Packs</h2><p>Import Skill Packs from a Git repository or control-plane folder, then enable skills per machine or role.</p></header>
    <ImportPack client={client} actions={actions} />
    {packs.map(pack => <PackCard key={pack.id} client={client} pack={pack} snapshot={snapshot} actions={actions} />)}
  </section>;
}

function selectionProblem(packs: SkillPack[], selection: SkillSelection): SkillUnavailableReason | undefined {
  const pack = packs.find(item => item.id === selection.packId);
  if (!pack) return "packDeleted";
  const skill = pack.skills.find(item => item.name === selection.skill);
  if (!skill) return "notInPack";
  if (!pickable(skill)) return "disabled";
}

const selectionKey = (selection: SkillSelection) => `${selection.packId}\n${selection.skill}`;
const same = (a: SkillSelection) => (b: SkillSelection) => selectionKey(a) === selectionKey(b);

const roleHint = (count: number) => `${count ? `${count} selected` : "None selected — all skills synced on the machine are available"}. Codex always uses all skills synced to the machine.`;

export function SkillPicker({ packs, selected, change, hint = roleHint, deletedHint = "Remove selections from deleted packs before changing role." }: {
  packs: SkillPack[]; selected: SkillSelection[]; change: (next: SkillSelection[]) => void;
  hint?: (count: number) => string; deletedHint?: string;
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
          const checked = selected.some(same(selection));
          return <label key={skill.name}><input type="checkbox" checked={checked} onChange={() =>
            change(checked ? selected.filter(item => !same(selection)(item)) : [...selected, selection])} />{skill.name}</label>;
        })}</div>;
    })}
    {invalid.length > 0 && <ul aria-label="Invalid skill selections" className="skill-invalid">{invalid.map(({ selection, reason }) =>
      <li key={selectionKey(selection)}>Invalid: {selection.skill}{inPack(packs, selection.packId)}: {unavailableLabels[reason]}
        <button type="button" className="btn btn-ghost btn-xs" onClick={() => change(selected.filter(item => !same(selection)(item)))}>Remove</button></li>)}
      {invalid.some(({ reason }) => reason === "packDeleted") && <li>{deletedHint}</li>}</ul>}
  </fieldset>;
}

export function SkillsUnavailable({ content, roles, packs }: {
  content: Extract<ConversationContent, { kind: "skillsUnavailable" }>; roles: Role[]; packs: SkillPack[];
}) {
  const role = roles.find(item => item.id === content.roleId)?.config.name ?? content.roleId;
  return <aside className="conversation-card skills-unavailable"><strong>Skills unavailable</strong>
    {" "}{content.skills.length} selected {content.skills.length === 1 ? "skill" : "skills"} could not be attached for {role}:
    <ul>{content.skills.map(item => <li key={selectionKey(item)}>
      {item.skill}{inPack(packs, item.packId)}: {unavailableLabels[item.reason]}</li>)}</ul>
  </aside>;
}
