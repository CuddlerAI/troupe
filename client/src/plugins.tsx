import { useEffect, useLayoutEffect, useState } from "react";
import { createStore, useStore, type StoreApi } from "zustand";
import type { ControlClient } from "./control-client";
import type {
  Cli, Health, Machine, MachineProfile, Plugin, PluginCheck, PluginConfig, RpcApplicationError, Snapshot, Terminal,
} from "./generated/contract";
import { Icon } from "./icons";
import { findMachine, machineLabel, useMachineLabel } from "./machine-label";
import { profileProblem } from "./machine-profile";
import { ModalDialog } from "./modal-dialog";
import { RpcError } from "./rpc";
import { canonicalMachineId, pluginHealthSummary } from "./settings-fleet";
import { TerminalLeaf, type Terminals } from "./terminal-view";
import type { Notify } from "./toast-stack";

export type PluginDrawerTab = "config" | "health" | "danger";

export interface PluginJumpRequest {
  entityId?: string;
  pluginTab?: PluginDrawerTab;
  pluginLogin?: { machineId: string; cli: Cli };
}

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

interface PluginInspectorState {
  view: "installed" | "matrix";
  drawer: { pluginId: string; tab: PluginDrawerTab } | null;
  creating: boolean;
  busy: boolean;
  outcome: Outcome | undefined;
  running: string;
  login: Login | undefined;
}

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
const cellKey = (pluginId: string, machineId: string, cli: Cli) => `${pluginId}\n${machineId}\n${cli}`;
const access = ({ pluginId, machineId, cli }: Login) => ({ pluginId, machineId, cli });
const sameCell = (a: Login, b: Login) => a.pluginId === b.pluginId && a.machineId === b.machineId && a.cli === b.cli;
const label = (check: PluginCheck) => check.loggedIn ? "Signed in" : healthLabels[check.status];
const healthClass = (check: PluginCheck) => `health-${check.loggedIn ? "loggedIn" : check.status}`;
const describe = (check: PluginCheck) =>
  [label(check) + (check.loggedIn ? " (health probes do not attach CLI auth; verify on launch)" : ""),
    check.httpStatus != null && `HTTP ${check.httpStatus}`, check.reason].filter(Boolean).join(" · ");

function endpointSummary(config: PluginConfig) {
  return config.endpoint.kind === "http"
    ? config.endpoint.url
    : `${config.endpoint.command} ${config.endpoint.args.join(" ")}`.trim();
}

function authBadgeClass(kind: PluginConfig["auth"]["kind"]) {
  if (kind === "oauth") return "badge badge-violet";
  if (kind === "pat") return "badge badge-cyan";
  return "badge";
}

function matrixPillClass(check?: PluginCheck) {
  if (!check) return "plugin-matrix-pill pill-dim";
  const cls = healthClass(check);
  if (check.loggedIn || check.status === "ready") return `plugin-matrix-pill pill-ok ${cls}`;
  if (check.status === "failed") return `plugin-matrix-pill pill-fail ${cls}`;
  if (check.status === "loginRequired" || check.status === "missing" || check.status === "outdated") {
    return `plugin-matrix-pill pill-warn ${cls}`;
  }
  return `plugin-matrix-pill pill-dim ${cls}`;
}

function findCheck(machines: Machine[], plugin: Plugin, machineId: string, cli: Cli) {
  return plugin.checks.find(c => c.cli === cli && canonicalMachineId(machines, c.machineId) === machineId);
}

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

export class PluginController {
  readonly store: StoreApi<PluginInspectorState>;
  private readonly client: ControlClient;
  private session = 0;
  private opSeq = 0;
  private activeOp = 0;
  private currentLogin: Login | undefined;

  constructor(client: ControlClient) {
    this.client = client;
    this.store = createStore<PluginInspectorState>(() => ({
      view: "installed",
      drawer: null,
      creating: false,
      busy: false,
      outcome: undefined,
      running: "",
      login: undefined,
    }));
  }

  private async closeLogin(old: Login | undefined): Promise<string> {
    if (!old) return "";
    try {
      await this.client.call("plugin.closeLogin", access(old));
      return "";
    } catch (error) {
      return `Failed to close login terminal: ${failure(error)}`;
    }
  }

  private dismissLogin(): Promise<string> {
    const old = this.currentLogin;
    this.currentLogin = undefined;
    this.store.setState({ login: undefined });
    return this.closeLogin(old);
  }

  private reportHealth(message: string, expectedSession: number) {
    if (message && this.session === expectedSession) {
      this.store.setState({ outcome: { origin: "health", message } });
    }
  }

  private invalidate(nextState: Partial<PluginInspectorState>, silent = false) {
    this.session += 1;
    const expected = this.session;
    this.activeOp = 0;
    const old = this.currentLogin;
    this.currentLogin = undefined;
    this.store.setState({
      busy: false,
      running: "",
      login: undefined,
      ...nextState,
    });
    if (old) {
      if (silent) {
        void this.closeLogin(old);
      } else {
        void this.closeLogin(old).then(message => this.reportHealth(message, expected));
      }
    }
  }

  teardown() {
    this.invalidate({ drawer: null, creating: false, outcome: undefined }, true);
  }

  setView(view: "installed" | "matrix") {
    this.store.setState({ view });
  }

  async run(origin: string, work: (opSession: number) => Promise<string | undefined>) {
    if (this.activeOp !== 0) return;
    const opSession = this.session;
    const opId = ++this.opSeq;
    this.activeOp = opId;
    this.store.setState({ busy: true, outcome: undefined });
    try {
      const message = await work(opSession);
      if (this.session === opSession && message !== undefined) {
        this.store.setState({ outcome: { origin, message } });
      }
    } catch (error) {
      if (this.session === opSession) {
        this.store.setState({ outcome: { origin, message: failure(error) } });
      }
    } finally {
      if (this.activeOp === opId) {
        this.activeOp = 0;
        this.store.setState({ busy: false });
      }
    }
  }

  private async probe(pluginId: string, machineId: string, cli: Cli) {
    const key = cellKey(pluginId, machineId, cli);
    this.store.setState({ running: key });
    try {
      await this.client.call("plugin.check", { pluginId, machineId, cli });
    } finally {
      if (this.store.getState().running === key) {
        this.store.setState({ running: "" });
      }
    }
  }

  checkOne(pluginId: string, machineId: string, cli: Cli) {
    void this.run("health", async opSession => {
      await this.probe(pluginId, machineId, cli);
      return this.session === opSession ? "" : undefined;
    });
  }

  checkAll(pluginId: string, machines: Machine[], machineName: (id: string) => string) {
    void this.run("health", async opSession => {
      const failed: string[] = [];
      for (const machine of machines) {
        for (const cli of clis) {
          if (this.session !== opSession) return undefined;
          await this.probe(pluginId, machine.id, cli).catch((error: unknown) => {
            if (this.session === opSession) failed.push(`${machineName(machine.id)} (${cli}): ${failure(error)}`);
          });
          if (this.session !== opSession) return undefined;
        }
      }
      return failed.length ? `Failed checks: ${failed.join("; ")}` : "Health checks completed";
    });
  }

  startLogin(pluginId: string, machineId: string, cli: Cli) {
    void this.run("health", async opSession => {
      const terminal = await this.client.call("plugin.login", { pluginId, machineId, cli });
      const next: Login = { pluginId, machineId, cli, terminal };
      if (this.session !== opSession) {
        await this.closeLogin(next);
        return undefined;
      }
      const old = this.currentLogin;
      this.currentLogin = next;
      this.store.setState({ login: next });
      return old && !sameCell(old, next) ? this.closeLogin(old) : "";
    });
  }

  private launchAutoLogin(snapshot: Snapshot, pluginId: string, autoLogin: { machineId: string; cli: Cli }) {
    const targetPlugin = snapshot.plugins.find(p => p.id === pluginId);
    const targetMachine = findMachine(snapshot.machines, autoLogin.machineId);
    if (!targetPlugin || !targetMachine) return;
    if (canLogin(targetPlugin.config, targetMachine, autoLogin.cli)) {
      this.startLogin(pluginId, targetMachine.id, autoLogin.cli);
    } else {
      const name = machineLabel(snapshot.machines, this.client.store.getState().controlMachineId, targetMachine.id);
      this.store.setState({
        outcome: {
          origin: "health",
          message: targetMachine.connection === "offline"
            ? `${name} is offline. Reconnect to sign in.`
            : `OAuth sign-in is not available for ${autoLogin.cli} on ${name}.`,
        },
      });
    }
  }

  openDrawer(snapshot: Snapshot, pluginId: string, tab: PluginDrawerTab, autoLogin?: { machineId: string; cli: Cli }) {
    const current = this.store.getState().drawer;
    if (!current || current.pluginId !== pluginId || current.tab !== tab || autoLogin) {
      this.invalidate({ creating: false, drawer: { pluginId, tab }, outcome: undefined });
    }
    if (autoLogin) {
      this.launchAutoLogin(snapshot, pluginId, autoLogin);
    }
  }

  openJump(snapshot: Snapshot, req: PluginJumpRequest) {
    if (!req.entityId || !snapshot.plugins.some(p => p.id === req.entityId)) return;
    const nextTab = req.pluginTab ?? "config";
    this.invalidate({
      creating: false,
      view: "installed",
      drawer: { pluginId: req.entityId, tab: nextTab },
      outcome: undefined,
    });
    if (req.pluginLogin) {
      this.launchAutoLogin(snapshot, req.entityId, req.pluginLogin);
    }
  }

  openNewModal() {
    this.invalidate({ drawer: null, creating: true, outcome: undefined });
  }

  closeNewModal() {
    if (this.store.getState().busy) return;
    this.store.setState({ creating: false, outcome: undefined });
  }

  markCreated(id: string, onNotify?: Notify) {
    this.store.setState({ creating: false, drawer: { pluginId: id, tab: "config" } });
    onNotify?.("Saved Plugin", "success");
  }

  markSaved(id: string) {
    this.store.setState(prev => ({
      drawer: prev.drawer ? { ...prev.drawer, pluginId: id } : { pluginId: id, tab: "config" },
    }));
  }

  closeDrawer() {
    this.invalidate({ drawer: null, outcome: undefined });
  }

  switchDrawerTab(tab: PluginDrawerTab) {
    const current = this.store.getState().drawer;
    if (!current || current.tab === tab) return;
    this.invalidate({ drawer: { ...current, tab }, outcome: undefined });
  }

  closeLoginPanel() {
    const expected = this.session;
    void this.dismissLogin().then(message => this.reportHealth(message, expected));
  }

  finishLogin(pluginId: string, login: Login) {
    void this.run("health", async opSession => {
      const left = await this.dismissLogin();
      if (this.session !== opSession) return undefined;
      await this.probe(pluginId, login.machineId, login.cli);
      if (this.session !== opSession) return undefined;
      return ["Re-checked", left].filter(Boolean).join("; ");
    });
  }

  deletePlugin(plugin: Plugin, confirmOauth: boolean, onNeedsConfirm: (reason: string) => void, onNotify?: Notify) {
    void this.run("delete", async opSession => {
      try {
        await this.client.call("plugin.delete", { id: plugin.id, confirmOauth: confirmOauth || undefined });
      } catch (error) {
        if (this.session !== opSession) return undefined;
        if (error instanceof RpcError && error.code === 1003) {
          onNeedsConfirm((error.data as NeedsConfirmation).reason);
          return "";
        }
        throw error;
      }
      if (this.session !== opSession) return undefined;
      const message = `Deleted "${plugin.config.name}"`;
      this.invalidate({ drawer: null, outcome: { origin: "delete", message } });
      onNotify?.(message, "success");
      return undefined;
    });
  }

  refreshList() {
    void this.run("list", async opSession => {
      await this.client.call("plugin.list", {});
      return this.session === opSession ? "" : undefined;
    });
  }
}

const controllers = new WeakMap<ControlClient, PluginController>();

export function pluginControllerFor(client: ControlClient) {
  let controller = controllers.get(client);
  if (!controller) {
    controller = new PluginController(client);
    controllers.set(client, controller);
  }
  return controller;
}

export function openPluginJump(client: ControlClient, snapshot: Snapshot, request: PluginJumpRequest) {
  pluginControllerFor(client).openJump(snapshot, request);
}

function Feedback({ origin, actions }: { origin: string; actions: Actions }) {
  return actions.outcome?.origin === origin && actions.outcome.message ? <p role="status" className="settings-status-line">{actions.outcome.message}</p> : null;
}

function PluginForm({ client, snapshot, plugin, actions, saved, onCancel }: {
  client: ControlClient; snapshot: Snapshot; plugin?: Plugin; actions: Actions; saved(id: string): void; onCancel?(): void;
}) {
  const [draft, setDraft] = useState(() => draftOf(plugin?.config));
  const machineName = useMachineLabel(client, snapshot.machines);
  const set = (change: Partial<Draft>) => setDraft({ ...draft, ...change });
  const fixed = plugin?.config.auth.kind === "oauth";
  const roles = [manager, ...snapshot.roles];
  const gone = draft.roleIds.filter(id => !roles.some(role => role.id === id));
  const fileMachines = [...snapshot.machines.map(m => m.id), ...Object.keys(draft.files).filter(id => !snapshot.machines.some(m => m.id === id))];
  const radioName = plugin ? `plugin-scope-${plugin.id}` : "plugin-scope-new";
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
    {plugin && <p className="plugin-id-line"><code>{plugin.id}</code></p>}
    <label>Name<input required value={draft.name} onChange={event => set({ name: event.currentTarget.value })} /></label>
    <div className="plugin-form-grid">
      <label>MCP transport<select value={draft.endpoint} disabled={fixed} onChange={event => {
        const endpoint = event.currentTarget.value as Draft["endpoint"];
        set({ endpoint, auth: endpoint === "stdio" && draft.auth === "oauth" ? "none" : draft.auth });
      }}><option value="http">HTTP</option><option value="stdio">stdio (local command)</option></select></label>
      <label>Authentication<select value={draft.auth} disabled={fixed} onChange={event => set({ auth: event.currentTarget.value as Draft["auth"] })}>
        <option value="none">None</option><option value="pat">PAT (credential file on machine)</option>
        <option value="oauth" disabled={draft.endpoint !== "http"}>OAuth (interactive sign-in)</option></select></label>
    </div>
    {draft.endpoint === "http" ? <label>MCP URL<input required value={draft.url} disabled={fixed}
      onChange={event => set({ url: event.currentTarget.value })} /></label> : <>
      <label>Command<input required value={draft.command} onChange={event => set({ command: event.currentTarget.value })} /></label>
      <label>Arguments (one per line)<textarea value={draft.args} onChange={event => set({ args: event.currentTarget.value })} /></label></>}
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
      <div className="plugin-scope-radios">
        <label className="plugin-inline"><input type="radio" name={radioName} checked={draft.scope === "all"} onChange={() => set({ scope: "all" })} />All roles</label>
        <label className="plugin-inline"><input type="radio" name={radioName} checked={draft.scope === "selected"} onChange={() => set({ scope: "selected" })} />Selected roles only</label>
      </div>
      {draft.scope === "selected" && <div className="plugin-roles">{[...roles, ...gone.map(id => ({ id, config: { name: `Deleted Role (${id})` } }))].map(role =>
        <label key={role.id} className="plugin-inline"><input type="checkbox" checked={draft.roleIds.includes(role.id)} onChange={() => set({
          roleIds: draft.roleIds.includes(role.id) ? draft.roleIds.filter(id => id !== role.id) : [...draft.roleIds, role.id] })} />{role.config.name}</label>)}</div>}
      <p className="plugin-note">Antigravity registers MCP globally on the machine, so all agy roles on that machine share it.</p>
    </fieldset>
    <div className="form-actions">
      <button type="submit" className="btn btn-primary btn-sm" disabled={actions.busy}>Save</button>
      {onCancel && <button type="button" className="btn btn-sm" disabled={actions.busy} onClick={onCancel}>Cancel</button>}
    </div>
    <Feedback origin="form" actions={actions} />
  </form>;
}

function HealthTable({ plugin, machines, machineName, profiles, running, actions, checkAll, check, login }: {
  plugin: Plugin; machines: Machine[]; machineName(id: string): string; profiles: MachineProfile[]; running: string; actions: Actions;
  checkAll(): void; check(machineId: string, cli: Cli): void; login(machineId: string, cli: Cli): void;
}) {
  return <section className="plugin-health" aria-label="Health check">
    <div className="plugin-health-actions">
      <button type="button" className="btn btn-sm" disabled={actions.busy || !machines.length} onClick={checkAll}>Check all</button>
      <span className="plugin-note">Re-run checks after updating configuration.</span>
    </div>
    {machines.length === 0 ? <p className="dim-copy">No Machines registered yet.</p> : <div className="plugin-health-table"><table aria-label={`Health results for ${plugin.config.name}`}>
      <thead><tr><th>Machine</th>{clis.map(cli => <th key={cli}>{cli}</th>)}</tr></thead>
      <tbody>{machines.map(machine => { const problem = profileProblem(machine, profiles); return <tr key={machine.id}>
        <td><div className="plugin-health-machine">
          <span className="plugin-health-machine-name">{`${machineName(machine.id)}${machine.connection === "offline" ? " (offline)" : ""}`}</span>
          {problem && <small className="plugin-note plugin-profile">{problem}</small>}
        </div></td>
        {clis.map(cli => {
          const result = findCheck(machines, plugin, machine.id, cli);
          return <td key={cli} className={result && healthClass(result)}>
            <div className="plugin-health-cell-text">{running === cellKey(plugin.id, machine.id, cli) ? "Checking..." : result ? describe(result) : "Not checked"}</div>
            <span className="health-actions">
              <button type="button" className="btn btn-xs" disabled={actions.busy} onClick={() => check(machine.id, cli)}>Check</button>
              {canLogin(plugin.config, machine, cli) && <button type="button" className="btn btn-xs" disabled={actions.busy} onClick={() => login(machine.id, cli)}>Sign in</button>}
            </span>
          </td>;
        })}
      </tr>; })}</tbody>
    </table></div>}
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

function FleetHealthMatrix({ plugins, machines, machineName, busy, onSelectCell }: {
  plugins: Plugin[];
  machines: Machine[];
  machineName(id: string): string;
  busy: boolean;
  onSelectCell(plugin: Plugin, machine: Machine, cli: Cli, check?: PluginCheck): void;
}) {
  const sorted = [...plugins].sort((a, b) => a.config.name.localeCompare(b.config.name) || a.id.localeCompare(b.id));
  if (!sorted.length || !machines.length) {
    return <div className="settings-surface-card">
      <div className="settings-row">
        <span className="dim-copy">{!sorted.length ? "No Plugins configured yet." : "No Machines registered yet."}</span>
      </div>
    </div>;
  }
  return <section className="settings-surface-card" aria-label="Fleet Health Matrix">
    <div className="settings-card-head">
      <div className="settings-card-head-left">
        <strong>Fleet Health Matrix</strong>
        <span className="badge badge-mono">{machines.length} × {sorted.length}</span>
      </div>
      <span className="settings-xs-copy">Click any status pill to inspect or sign in</span>
    </div>
    <div className="settings-table-wrap">
      <table className="plugin-matrix-table" aria-label="Plugin health across machines">
        <thead>
          <tr>
            <th>Machine</th>
            {sorted.map(plugin => <th key={plugin.id}>{plugin.config.name}</th>)}
          </tr>
        </thead>
        <tbody>
          {machines.map(machine => <tr key={machine.id}>
            <td className="plugin-matrix-machine">
              <span>{machineName(machine.id)}</span>
              {machine.connection === "offline" && <span className="dim-copy"> (offline)</span>}
            </td>
            {sorted.map(plugin => <td key={plugin.id}>
              <div className="plugin-matrix-pills">
                {clis.map(cli => {
                  const check = findCheck(machines, plugin, machine.id, cli);
                  return <button
                    key={cli}
                    type="button"
                    className={matrixPillClass(check)}
                    disabled={busy}
                    onClick={() => onSelectCell(plugin, machine, cli, check)}
                  >
                    {cli}: {check ? label(check) : "Not checked"}
                  </button>;
                })}
              </div>
            </td>)}
          </tr>)}
        </tbody>
      </table>
    </div>
  </section>;
}

function DeletePlugin({ plugin, actions, onDelete }: {
  plugin: Plugin; actions: Actions; onDelete(confirmOauth: boolean, onNeedsConfirm: (reason: string) => void): void;
}) {
  const [step, setStep] = useState<{ reason?: string }>();
  const name = registration(plugin.id);
  const impactList = <ul className="settings-danger-list">
    <li>The Plugin configuration and health records on the Control plane</li>
    <li>Global Antigravity MCP entry <code>{name}</code> on registered Machines</li>
    {plugin.config.auth.kind === "oauth" && <li>Claude MCP registration <code>{name}</code> and its OAuth tokens on signed-in Machines</li>}
  </ul>;
  const remove = (confirmOauth: boolean) => onDelete(confirmOauth, reason => setStep({ reason }));
  return <div className="settings-danger-box">
    <div className="settings-danger-head">
      <Icon name="warning" size={16} />
      <strong>Delete Plugin</strong>
    </div>
    {!step ? <>
      <p className="settings-xs-copy">Removing this Plugin cleans up Control plane records and registered MCP entries across Machines.</p>
      {impactList}
      <p className="settings-xs-copy">Local credential files are untouched. Offline Machines are cleaned up when they reconnect.</p>
      <button type="button" className="btn btn-danger btn-sm plugin-delete-button" disabled={actions.busy} onClick={() => setStep({})}>Delete plugin</button>
    </> : <div role="alert" className="plugin-delete">
      <p>Deleting "{plugin.config.name}" removes:</p>
      {impactList}
      <p>Local credential files are untouched. Offline Machines are cleaned up when they reconnect.</p>
      {step.reason && <p className="plugin-confirm"><strong>{step.reason}</strong> — confirm to proceed.</p>}
      <div className="form-actions">
        {step.reason ? <button type="button" className="btn btn-danger btn-sm" disabled={actions.busy} onClick={() => remove(true)}>Confirm revoke &amp; delete</button>
          : <button type="button" className="btn btn-danger btn-sm" disabled={actions.busy} onClick={() => remove(false)}>Confirm delete</button>}
        <button type="button" className="btn btn-sm" disabled={actions.busy} onClick={() => setStep(undefined)}>Cancel</button>
      </div>
    </div>}
    <Feedback origin="delete" actions={actions} />
  </div>;
}

export function PluginPage({
  client,
  snapshot,
  loginTerminals,
  showNewButton = true,
  onNotify,
}: {
  client: ControlClient;
  snapshot: Snapshot;
  loginTerminals: Terminals;
  showNewButton?: boolean;
  onNotify?: Notify;
}) {
  const controller = pluginControllerFor(client);
  const { view, drawer, creating, busy, outcome, running, login } = useStore(controller.store);
  const plugins = snapshot.plugins;
  const machines = snapshot.machines;
  const machineName = useMachineLabel(client, machines);
  const drawerPlugin = drawer ? plugins.find(p => p.id === drawer.pluginId) : undefined;

  useEffect(() => () => {
    controller.teardown();
  }, [controller]);

  const actions: Actions = {
    busy,
    outcome,
    run: (origin, work) => controller.run(origin, () => work()),
  };
  const drawerSummary = drawerPlugin ? pluginHealthSummary(snapshot, drawerPlugin) : undefined;

  return <section className="plugins" aria-label="Plugins">
    <div className="settings-subbar">
      <div className="settings-seg-tabs" role="tablist" aria-label="Plugins view">
        <button type="button" role="tab" aria-selected={view === "installed"}
          className={view === "installed" ? "settings-seg-tab active" : "settings-seg-tab"}
          onClick={() => controller.setView("installed")}>
          Installed Plugins <span className="settings-seg-cnt">{plugins.length}</span>
        </button>
        <button type="button" role="tab" aria-selected={view === "matrix"}
          className={view === "matrix" ? "settings-seg-tab active" : "settings-seg-tab"}
          onClick={() => controller.setView("matrix")}>
          Fleet Health Matrix
        </button>
      </div>
      <div className="settings-subbar-actions">
        <button type="button" className="btn btn-sm" disabled={busy} onClick={() => controller.refreshList()}>
          <Icon name="refresh" size={14} /> Refresh
        </button>
        {showNewButton && <button type="button" className="btn btn-primary btn-sm" disabled={busy} onClick={() => controller.openNewModal()}>+ New Plugin</button>}
      </div>
    </div>

    {!drawer && <Feedback origin="delete" actions={actions} />}
    <Feedback origin="list" actions={actions} />
    {!drawer && <Feedback origin="health" actions={actions} />}

    {view === "installed" ? (
      plugins.length === 0 ? <div className="settings-surface-card">
        <div className="settings-row">
          <div>
            <div className="row-title">No Plugins configured yet</div>
            <div className="dim-copy">Register an external MCP server to share tools across Roles and Machines.</div>
          </div>
          <button type="button" className="btn btn-primary btn-sm" disabled={busy} onClick={() => controller.openNewModal()}>+ New Plugin</button>
        </div>
      </div> : <div className="plugin-grid">
        {plugins.map(item => {
          const sum = pluginHealthSummary(snapshot, item);
          const roleSummary = item.config.roles.kind === "all"
            ? "All roles"
            : `${item.config.roles.roleIds.length} ${item.config.roles.roleIds.length === 1 ? "role" : "roles"}`;
          return <article key={item.id} className="plugin-card settings-surface-card" aria-label={`Plugin ${item.config.name}`}>
            <div className="plugin-card-main">
              <span className="plugin-card-ico" aria-hidden="true"><Icon name="plug" size={16} /></span>
              <div className="plugin-card-copy">
                <div className="plugin-card-title-row">
                  <strong className="plugin-card-name">{item.config.name}</strong>
                  <span className="badge badge-mono">{item.config.endpoint.kind.toUpperCase()}</span>
                  <span className={authBadgeClass(item.config.auth.kind)}>{item.config.auth.kind.toUpperCase()}</span>
                  <span className="badge">{roleSummary}</span>
                </div>
                <div className="plugin-card-endpoint mono">{endpointSummary(item.config)}</div>
              </div>
            </div>
            <div className="plugin-card-right">
              {sum.total === 0 || (sum.ok === 0 && sum.warn === 0) ? <span className="badge">Not checked</span>
                : sum.warn > 0 ? <span className="badge badge-amber"><Icon name="warning" size={14} /> {sum.ok}/{sum.total} ready · {sum.warn} attention</span>
                  : <span className="badge badge-green"><Icon name="check" size={14} /> {sum.ok}/{sum.total} ready</span>}
              <div className="plugin-card-actions">
                <button type="button" className="btn btn-sm" disabled={busy} onClick={() => controller.openDrawer(snapshot, item.id, "health")}>Health &amp; Sign in</button>
                <button type="button" className="btn btn-sm" disabled={busy} onClick={() => controller.openDrawer(snapshot, item.id, "config")}>Configure</button>
              </div>
            </div>
          </article>;
        })}
      </div>
    ) : <FleetHealthMatrix
      plugins={plugins}
      machines={machines}
      machineName={machineName}
      busy={busy}
      onSelectCell={(targetPlugin, targetMachine, cli, check) => {
        const shouldLogin = check?.status === "loginRequired" && !check.loggedIn && canLogin(targetPlugin.config, targetMachine, cli);
        controller.openDrawer(snapshot, targetPlugin.id, "health", shouldLogin ? { machineId: targetMachine.id, cli } : undefined);
      }}
    />}

    {creating && <ModalDialog aria-label="New Plugin" dismissOnBackdrop busy={busy} onDismiss={() => controller.closeNewModal()} initialFocus=".plugin-form input">
      <div className="modal-head">
        <strong>New Plugin</strong>
        <button type="button" className="btn btn-ghost btn-sm" aria-label="Close" disabled={busy} onClick={() => controller.closeNewModal()}><Icon name="close" size={14} /></button>
      </div>
      <div className="modal-body">
        <PluginForm
          key="new"
          client={client}
          snapshot={snapshot}
          actions={actions}
          saved={id => controller.markCreated(id, onNotify)}
          onCancel={() => controller.closeNewModal()}
        />
      </div>
    </ModalDialog>}

    {drawer && <ModalDialog
      unstyled
      className="settings-drawer"
      dismissOnBackdrop
      onDismiss={() => controller.closeDrawer()}
      initialFocus=".settings-drawer-close"
      aria-label={drawerPlugin ? `Inspect Plugin ${drawerPlugin.config.name}` : "Plugin deleted"}
    >
      <div className="settings-drawer-head">
        <div className="settings-drawer-head-left">
          <span className="plugin-card-ico" aria-hidden="true"><Icon name="plug" size={16} /></span>
          <strong className="settings-drawer-title">{drawerPlugin ? drawerPlugin.config.name : "Plugin deleted"}</strong>
          {drawerPlugin && <>
            <span className="badge badge-mono">{drawerPlugin.config.endpoint.kind.toUpperCase()}</span>
            <span className={authBadgeClass(drawerPlugin.config.auth.kind)}>{drawerPlugin.config.auth.kind.toUpperCase()}</span>
          </>}
        </div>
        <button type="button" className="btn btn-ghost btn-sm settings-drawer-close" aria-label="Close drawer" onClick={() => controller.closeDrawer()}>
          <Icon name="close" size={14} />
        </button>
      </div>

      {!drawerPlugin ? <div className="settings-drawer-body">
        <p className="dim-copy">This Plugin was deleted.</p>
      </div> : <>
        <div className="settings-underline-tabs" role="tablist" aria-label="Plugin sections">
          <button type="button" role="tab" aria-selected={drawer.tab === "config"}
            className={drawer.tab === "config" ? "settings-underline-tab active" : "settings-underline-tab"}
            onClick={() => controller.switchDrawerTab("config")}>
            Configuration
          </button>
          <button type="button" role="tab" aria-selected={drawer.tab === "health"}
            className={drawer.tab === "health" ? "settings-underline-tab active" : "settings-underline-tab"}
            onClick={() => controller.switchDrawerTab("health")}>
            Health &amp; Sign in
            {drawerSummary && drawerSummary.warn > 0 && <span className="badge badge-amber">
              {drawerSummary.warn}<span className="sr-only"> issues</span>
            </span>}
          </button>
          <button type="button" role="tab" aria-selected={drawer.tab === "danger"}
            className={drawer.tab === "danger" ? "settings-underline-tab active" : "settings-underline-tab"}
            onClick={() => controller.switchDrawerTab("danger")}>
            Danger Zone
          </button>
        </div>

        <div className="settings-drawer-body">
          {drawer.tab === "config" && <PluginForm
            key={JSON.stringify([drawerPlugin.id, drawerPlugin.config])}
            client={client}
            snapshot={snapshot}
            plugin={drawerPlugin}
            actions={actions}
            saved={id => controller.markSaved(id)}
          />}

          {drawer.tab === "health" && <>
            <HealthTable
              plugin={drawerPlugin}
              machines={machines}
              machineName={machineName}
              profiles={snapshot.machineProfiles}
              running={running}
              actions={actions}
              checkAll={() => controller.checkAll(drawerPlugin.id, machines, machineName)}
              check={(machineId, cli) => controller.checkOne(drawerPlugin.id, machineId, cli)}
              login={(machineId, cli) => controller.startLogin(drawerPlugin.id, machineId, cli)}
            />
            {login?.pluginId === drawerPlugin.id && <LoginPanel
              login={login}
              plugin={drawerPlugin}
              machines={machines}
              machineName={machineName}
              terminals={loginTerminals}
              busy={busy}
              close={() => controller.closeLoginPanel()}
              finish={() => controller.finishLogin(drawerPlugin.id, login)}
            />}
          </>}

          {drawer.tab === "danger" && <DeletePlugin
            key={drawerPlugin.id}
            plugin={drawerPlugin}
            actions={actions}
            onDelete={(confirmOauth, onNeedsConfirm) => controller.deletePlugin(drawerPlugin, confirmOauth, onNeedsConfirm, onNotify)}
          />}
        </div>
      </>}
    </ModalDialog>}
  </section>;
}
