import { useEffect, useLayoutEffect, useRef, useState } from "react";
import type { ControlClient } from "./control-client";
import type {
  Cli, Health, Machine, MachineProfile, Plugin, PluginCheck, PluginConfig, RpcApplicationError, Snapshot, Terminal,
} from "./generated/contract";
import { profileProblem } from "./machine-profile";
import { useMachineLabel } from "./machine-label";
import { RpcError } from "./rpc";
import { TerminalLeaf, type Terminals } from "./terminal-view";

type Draft = {
  name: string; endpoint: PluginConfig["endpoint"]["kind"]; url: string; headers: string; command: string; args: string;
  auth: PluginConfig["auth"]["kind"]; envNames: string; files: Record<string, string>; scope: PluginConfig["roles"]["kind"]; roleIds: string[];
};
type Login = { pluginId: string; machineId: string; cli: Cli; terminal: Terminal };
type Outcome = { origin: string; message: string };
type Actions = {
  busy: boolean; outcome?: Outcome;
  run(origin: string, work: () => Promise<string>): Promise<void>;
};
type VariableDenied = Extract<RpcApplicationError, { code: 1006 }>["data"];
type NeedsConfirmation = Extract<RpcApplicationError, { code: 1003 }>["data"];

const clis: Cli[] = ["claude", "codex", "agy"];
const healthLabels: Record<Health, string> = {
  ready: "Ready", outdated: "Outdated", missing: "Unconfigured", loginRequired: "Sign in required", unknown: "Unknown", unsupported: "Unsupported on agy", failed: "Failed",
};
const manager = { id: "role:manager", config: { name: "Manager" } };
const words = (text: string) => text.split(/[\s,，、]+/).filter(Boolean);
const lines = (text: string) => text.split("\n").filter(line => line.trim());
const registration = (id: string) => `troupe-${id.replace(/^plugin:/, "")}`;
const canLogin = (config: PluginConfig, machine: Machine, cli: Cli) =>
  config.auth.kind === "oauth" && config.endpoint.kind === "http" && cli !== "agy" && machine.connection !== "offline";
const cellKey = (machineId: string, cli: Cli) => `${machineId}\n${cli}`;
const access = ({ pluginId, machineId, cli }: Login) => ({ pluginId, machineId, cli });
const sameCell = (a: Login, b: Login) => a.pluginId === b.pluginId && a.machineId === b.machineId && a.cli === b.cli;
const label = (check: PluginCheck) => check.loggedIn ? "Signed in" : healthLabels[check.status];
const healthClass = (check: PluginCheck) => `health-${check.loggedIn ? "loggedIn" : check.status}`;
const describe = (check: PluginCheck) =>
  [label(check) + (check.loggedIn ? " (health probes do not attach CLI auth; verify on launch)" : ""),
    check.httpStatus != null && `HTTP ${check.httpStatus}`, check.reason].filter(Boolean).join(" · ");

function draftOf(config?: PluginConfig): Draft {
  const endpoint = config?.endpoint;
  const auth = config?.auth;
  return {
    name: config?.name ?? "", endpoint: endpoint?.kind ?? "http",
    url: endpoint?.kind === "http" ? endpoint.url : "",
    headers: endpoint?.kind === "http" ? Object.entries(endpoint.headerEnv).map(([key, name]) => `${key} ${name}`).join("\n") : "",
    command: endpoint?.kind === "stdio" ? endpoint.command : "", args: endpoint?.kind === "stdio" ? endpoint.args.join("\n") : "",
    auth: auth?.kind ?? "none", envNames: auth?.kind === "pat" ? auth.envNames.join("\n") : "",
    files: Object.fromEntries(auth?.kind === "pat" ? auth.credentialFiles.map(file => [file.machineId, file.path]) : []),
    scope: config?.roles.kind ?? "all", roleIds: config?.roles.kind === "selected" ? config.roles.roleIds : [],
  };
}

function configOf(draft: Draft): PluginConfig {
  const headerEnv: Record<string, string> = {};
  if (draft.auth === "pat") for (const line of lines(draft.headers)) {
    const parts = /^(\S+)\s+(\S+)$/.exec(line.trim());
    if (!parts) throw Error("Enter one header per line as: Header-Name ENV_VAR");
    headerEnv[parts[1]] = parts[2];
  }
  return {
    name: draft.name.trim(),
    endpoint: draft.endpoint === "http" ? { kind: "http", url: draft.url.trim(), headerEnv }
      : { kind: "stdio", command: draft.command.trim(), args: lines(draft.args) },
    auth: draft.auth === "pat" ? { kind: "pat", envNames: words(draft.envNames),
      credentialFiles: Object.entries(draft.files).filter(([, path]) => path.trim()).map(([machineId, path]) => ({ machineId, path: path.trim() })) }
      : { kind: draft.auth },
    roles: draft.scope === "all" ? { kind: "all" } : { kind: "selected", roleIds: draft.roleIds },
  };
}

function failure(error: unknown) {
  if (error instanceof RpcError && error.code === 1006) {
    const denied = error.data as VariableDenied;
    return `Environment variable ${denied.variable} is not allowed (${denied.reason}); choose another name`;
  }
  return error instanceof Error ? error.message : String(error);
}

function Feedback({ origin, actions }: { origin: string; actions: Actions }) {
  return actions.outcome?.origin === origin && actions.outcome.message ? <p role="status">{actions.outcome.message}</p> : null;
}

function PluginForm({ client, snapshot, plugin, actions, saved }: {
  client: ControlClient; snapshot: Snapshot; plugin?: Plugin; actions: Actions; saved(id: string): void;
}) {
  const [draft, setDraft] = useState(() => draftOf(plugin?.config));
  const machineName = useMachineLabel(client, snapshot.machines);
  const set = (change: Partial<Draft>) => setDraft({ ...draft, ...change });
  const fixed = plugin?.config.auth.kind === "oauth";
  const roles = [manager, ...snapshot.roles];
  const gone = draft.roleIds.filter(id => !roles.some(role => role.id === id));
  const fileMachines = [...snapshot.machines.map(m => m.id), ...Object.keys(draft.files).filter(id => !snapshot.machines.some(m => m.id === id))];
  return <form className="plugin-form" onSubmit={event => {
    event.preventDefault();
    void actions.run("form", async () => {
      const config = configOf(draft);
      const result = plugin ? await client.call("plugin.update", { id: plugin.id, config }) : await client.call("plugin.create", config);
      saved(result.id);
      const missing = result.missingMachines ?? [];
      return missing.length ? `Saved. Missing credential files on: ${missing.map(machineName).join(", ")}. ` +
        "Roles launched on those machines will skip this plugin (health shows Unconfigured)." : "Saved";
    });
  }}>
    {plugin && <p><code>{plugin.id}</code></p>}
    <label>Name<input required value={draft.name} onChange={event => set({ name: event.currentTarget.value })} /></label>
    <label>MCP transport<select value={draft.endpoint} disabled={fixed} onChange={event => {
      const endpoint = event.currentTarget.value as Draft["endpoint"];
      set({ endpoint, auth: endpoint === "stdio" && draft.auth === "oauth" ? "none" : draft.auth });
    }}><option value="http">HTTP</option><option value="stdio">stdio (local command)</option></select></label>
    {draft.endpoint === "http" ? <label>MCP URL<input required value={draft.url} disabled={fixed}
      onChange={event => set({ url: event.currentTarget.value })} /></label> : <>
      <label>Command<input required value={draft.command} onChange={event => set({ command: event.currentTarget.value })} /></label>
      <label>Arguments (one per line)<textarea value={draft.args} onChange={event => set({ args: event.currentTarget.value })} /></label></>}
    <label>Authentication<select value={draft.auth} disabled={fixed} onChange={event => set({ auth: event.currentTarget.value as Draft["auth"] })}>
      <option value="none">None</option><option value="pat">PAT (credential file on machine)</option>
      <option value="oauth" disabled={draft.endpoint !== "http"}>OAuth (interactive sign-in)</option></select></label>
    {fixed && <p className="plugin-note">OAuth plugin URL and auth mode cannot be changed after saving; create a new plugin instead.</p>}
    {draft.auth === "pat" && <fieldset><legend>PAT credentials</legend>
      <label>Environment variables (one per line)<textarea required value={draft.envNames} onChange={event => set({ envNames: event.currentTarget.value })} /></label>
      {draft.endpoint === "http" && <label>Headers (Header-Name ENV_VAR per line; Authorization sends Bearer token)
        <textarea value={draft.headers} onChange={event => set({ headers: event.currentTarget.value })} /></label>}
      <p className="plugin-note">Store dotenv files on each machine (chmod 600). Troupe stores only paths and variable names, never values.</p>
      {fileMachines.map(id => <label key={id}>Credential file on {machineName(id)}
        <input value={draft.files[id] ?? ""} placeholder="e.g. /home/me/.config/troupe/gitlab.env"
          onChange={event => set({ files: { ...draft.files, [id]: event.currentTarget.value } })} /></label>)}
    </fieldset>}
    <fieldset><legend>Allowed roles</legend>
      <label className="plugin-inline"><input type="radio" checked={draft.scope === "all"} onChange={() => set({ scope: "all" })} />All roles</label>
      <label className="plugin-inline"><input type="radio" checked={draft.scope === "selected"} onChange={() => set({ scope: "selected" })} />Selected roles only</label>
      {draft.scope === "selected" && <div className="plugin-roles">{[...roles, ...gone.map(id => ({ id, config: { name: `Deleted Role (${id})` } }))].map(role =>
        <label key={role.id} className="plugin-inline"><input type="checkbox" checked={draft.roleIds.includes(role.id)} onChange={() => set({
          roleIds: draft.roleIds.includes(role.id) ? draft.roleIds.filter(id => id !== role.id) : [...draft.roleIds, role.id] })} />{role.config.name}</label>)}</div>}
      <p className="plugin-note">Antigravity registers MCP globally on the machine, so all agy roles on that machine share it.</p>
    </fieldset>
    <button className="primary-button" disabled={actions.busy}>Save</button>
    <Feedback origin="form" actions={actions} />
  </form>;
}

function HealthTable({ plugin, machines, profiles, running, actions, checkAll, check, login }: {
  plugin: Plugin; machines: Machine[]; profiles: MachineProfile[]; running: string; actions: Actions;
  checkAll(): void; check(machineId: string, cli: Cli): void; login(machineId: string, cli: Cli): void;
}) {
  return <section className="plugin-health" aria-label="Health check">
    <h3>Health check</h3>
    <div className="plugin-health-actions">
      <button type="button" className="btn btn-sm" disabled={actions.busy || !machines.length} onClick={checkAll}>Check all</button>
      <span className="plugin-note">Re-run checks after updating configuration.</span>
    </div>
    <div className="plugin-health-table"><table aria-label={`Health results for ${plugin.config.name}`}>
      <thead><tr><th>Machine</th>{clis.map(cli => <th key={cli}>{cli}</th>)}</tr></thead>
      <tbody>{machines.map(machine => { const problem = profileProblem(machine, profiles); return <tr key={machine.id}>
        <td>{machine.config.name}{machine.connection === "offline" && " (offline)"}
          {problem && <small className="plugin-note plugin-profile">{problem}</small>}</td>
        {clis.map(cli => {
          const result = plugin.checks.find(c => c.machineId === machine.id && c.cli === cli);
          return <td key={cli} className={result && healthClass(result)}>
            {running === cellKey(machine.id, cli) ? "Checking..." : result ? describe(result) : "Not checked"}
            <span className="health-actions">
              <button type="button" className="btn btn-xs" disabled={actions.busy} onClick={() => check(machine.id, cli)}>Check</button>
              {canLogin(plugin.config, machine, cli) && <button type="button" className="btn btn-xs" disabled={actions.busy} onClick={() => login(machine.id, cli)}>Sign in</button>}
            </span>
          </td>;
        })}
      </tr>; })}</tbody>
    </table></div>
    {plugin.config.auth.kind === "oauth" && <p className="plugin-note">Click Sign in for claude or codex cells to authorize in an embedded terminal. Offline machines can sign in once reconnected.</p>}
    <Feedback origin="health" actions={actions} />
  </section>;
}

function LoginPanel({ login, plugin, machines, machineName, terminals, busy, finish, close }: {
  login: Login; plugin: Plugin; machines: Machine[]; machineName(id: string): string; terminals: Terminals; busy: boolean; finish(): void; close(): void;
}) {
  const hcMachineId = machines.find(m => m.id === login.terminal.machineId)?.hcMachineId ?? null;
  const { pluginId, terminal: { hcTerminalId } } = login;
  useLayoutEffect(() => {
    terminals.pool.show("plugin-login", [{ paneId: pluginId, hcMachineId, hcTerminalId, label: "troupe-plugin" }]);
    return () => terminals.pool.keep(new Set());
  }, [terminals, pluginId, hcMachineId, hcTerminalId]);
  const where = `${login.cli} on ${machineName(login.machineId)}`;
  return <section className="plugin-login" aria-label="Sign-in terminal">
    <h3>Sign in to {plugin.config.name} ({where})</h3>
    <ol>
      <li>Copy the authorization URL printed in the terminal and open it in your browser.</li>
      <li>Copy the callback URL from your browser back into the terminal and press Enter.</li>
      <li>Once signed in, click Finish &amp; re-check below.</li>
    </ol>
    <TerminalLeaf terminals={terminals} id={login.pluginId} title={`Sign-in terminal (${where})`} />
    <div className="form-actions">
      <button type="button" className="btn btn-primary btn-sm" disabled={busy} onClick={finish}>Finish &amp; re-check</button>
      <button type="button" className="btn btn-sm" disabled={busy} onClick={close}>Close terminal</button>
    </div>
  </section>;
}

function HealthOverview({ machines, ...props }: { plugins: Plugin[]; machines: Machine[] }) {
  if (!props.plugins.length || !machines.length) return null;
  const plugins = [...props.plugins].sort((a, b) => a.config.name.localeCompare(b.config.name) || a.id.localeCompare(b.id));
  return <section className="plugin-overview" aria-label="Health overview">
    <h3>Health overview</h3>
    <div className="plugin-health-table"><table aria-label="Plugin health across machines">
      <thead><tr><th>Machine</th>{plugins.map(plugin => <th key={plugin.id}>{plugin.config.name}</th>)}</tr></thead>
      <tbody>{machines.map(machine => <tr key={machine.id}>
        <td>{machine.config.name}{machine.connection === "offline" && " (offline)"}</td>
        {plugins.map(plugin => <td key={plugin.id}>{clis.map(cli => {
          const result = plugin.checks.find(c => c.machineId === machine.id && c.cli === cli);
          return <div key={cli} className={result && healthClass(result)}>{cli}: {result ? label(result) : "Not checked"}</div>;
        })}</td>)}
      </tr>)}</tbody>
    </table></div>
    <p className="plugin-note">Select a plugin on the left to re-check or sign in.</p>
  </section>;
}

function DeletePlugin({ client, plugin, actions, deleted }: {
  client: ControlClient; plugin: Plugin; actions: Actions; deleted(): void;
}) {
  const [step, setStep] = useState<{ reason?: string }>();
  const name = registration(plugin.id);
  const remove = (confirmOauth: boolean) => void actions.run("delete", async () => {
    try {
      await client.call("plugin.delete", { id: plugin.id, confirmOauth: confirmOauth || undefined });
    } catch (error) {
      if (error instanceof RpcError && error.code === 1003) {
        setStep({ reason: (error.data as NeedsConfirmation).reason });
        return "";
      }
      throw error;
    }
    deleted();
    return `Deleted "${plugin.config.name}"`;
  });
  if (!step) return <button type="button" className="btn btn-ghost btn-sm plugin-delete-button" disabled={actions.busy} onClick={() => setStep({})}>Delete plugin</button>;
  return <div role="alert" className="plugin-delete">
    <p>Deleting "{plugin.config.name}" removes:</p>
    <ul>
      <li>The plugin configuration and health records on the control plane</li>
      <li>Global Antigravity MCP entry <code>{name}</code> on registered machines</li>
      {plugin.config.auth.kind === "oauth" && <li>Claude MCP registration <code>{name}</code> and its OAuth tokens on signed-in machines</li>}
    </ul>
    <p>Local credential files are untouched. Offline machines are cleaned up when they reconnect.</p>
    {step.reason && <p className="plugin-confirm"><strong>{step.reason}</strong> — confirm to proceed.</p>}
    <div className="form-actions">
      {step.reason ? <button type="button" className="btn btn-primary btn-sm" disabled={actions.busy} onClick={() => remove(true)}>Confirm revoke &amp; delete</button>
        : <button type="button" className="btn btn-primary btn-sm" disabled={actions.busy} onClick={() => remove(false)}>Confirm delete</button>}
      <button type="button" className="btn btn-sm" disabled={actions.busy} onClick={() => setStep(undefined)}>Cancel</button>
    </div>
  </div>;
}

export function PluginPage({ client, snapshot, loginTerminals }: { client: ControlClient; snapshot: Snapshot; loginTerminals: Terminals }) {
  const plugins = snapshot.plugins;
  const machines = snapshot.machines;
  const machineName = useMachineLabel(client, machines);
  const [selection, setSelection] = useState(() => plugins[0]?.id ?? "");
  const [busy, setBusy] = useState(false);
  const [outcome, setOutcome] = useState<Outcome>();
  const [running, setRunning] = useState("");
  const [login, setLogin] = useState<Login>();
  const shown = useRef<Login>(undefined);
  const plugin = plugins.find(p => p.id === selection);
  useEffect(() => { shown.current = login; }, [login]);
  useEffect(() => () => {
    if (shown.current) void client.call("plugin.closeLogin", access(shown.current)).catch(() => {});
  }, [client]);
  async function closeLogin(old: Login | undefined) {
    if (!old) return "";
    try { await client.call("plugin.closeLogin", access(old)); return ""; }
    catch (error) { return `Failed to close login terminal: ${failure(error)}`; }
  }
  function dismiss() {
    const old = shown.current;
    shown.current = undefined;
    setLogin(undefined);
    return closeLogin(old);
  }
  const report = (message: string) => { if (message) setOutcome({ origin: "health", message }); };
  async function run(origin: string, work: () => Promise<string>) {
    if (busy) return;
    setBusy(true);
    setOutcome(undefined);
    try { setOutcome({ origin, message: await work() }); }
    catch (error) { setOutcome({ origin, message: failure(error) }); }
    finally { setBusy(false); }
  }
  async function probe(pluginId: string, machineId: string, cli: Cli) {
    setRunning(cellKey(machineId, cli));
    try { await client.call("plugin.check", { pluginId, machineId, cli }); }
    finally { setRunning(""); }
  }
  function choose(id: string) {
    setSelection(id);
    setOutcome(undefined);
    void dismiss().then(report);
  }
  const actions: Actions = { busy, outcome, run };
  return <section className="plugins" aria-label="Plugins">
    <header className="admin-header"><h2>Plugins</h2><p>Register external MCP tools, manage credentials, and check machine health.</p></header>
    <div className="plugin-layout"><aside>
      <button type="button" disabled={busy} aria-pressed={!selection} onClick={() => choose("")}>+ New plugin</button>
      {plugins.map(p => <button type="button" key={p.id} disabled={busy} aria-pressed={p.id === selection} onClick={() => choose(p.id)}>{p.config.name}</button>)}
      <button type="button" disabled={busy} onClick={() => void run("form", async () => { await client.call("plugin.list", {}); return ""; })}>Refresh</button>
    </aside><div className="plugin-detail">
      {selection && !plugin ? <p>Plugin deleted ({selection})</p> : <PluginForm key={JSON.stringify([selection, plugin?.config])}
        client={client} snapshot={snapshot} plugin={plugin} actions={actions} saved={setSelection} />}
      {plugin && <>
        <HealthTable plugin={plugin} machines={machines} profiles={snapshot.machineProfiles} running={running} actions={actions}
          checkAll={() => void run("health", async () => {
            const failed: string[] = [];
            for (const machine of machines) for (const cli of clis)
              await probe(plugin.id, machine.id, cli).catch((error: unknown) => failed.push(`${machine.config.name} (${cli}): ${failure(error)}`));
            return failed.length ? `Failed checks: ${failed.join("; ")}` : "Health checks completed";
          })}
          check={(machineId, cli) => void run("health", async () => { await probe(plugin.id, machineId, cli); return ""; })}
          login={(machineId, cli) => void run("health", async () => {
            const terminal = await client.call("plugin.login", { pluginId: plugin.id, machineId, cli });
            const next = { pluginId: plugin.id, machineId, cli, terminal };
            const old = shown.current;
            shown.current = next;
            setLogin(next);
            return old && !sameCell(old, next) ? closeLogin(old) : "";
          })} />
        {login?.pluginId === plugin.id && <LoginPanel login={login} plugin={plugin} machines={machines} machineName={machineName} terminals={loginTerminals} busy={busy}
          close={() => void dismiss().then(report)} finish={() => void run("health", async () => {
            const left = await dismiss();
            await probe(plugin.id, login.machineId, login.cli);
            return ["Re-checked", left].filter(Boolean).join("; ");
          })} />}
        <DeletePlugin key={plugin.id} client={client} plugin={plugin} actions={actions} deleted={() => choose("")} />
      </>}
      <Feedback origin="delete" actions={actions} />
    </div></div>
    <HealthOverview plugins={plugins} machines={machines} />
  </section>;
}
