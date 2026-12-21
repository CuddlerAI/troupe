import type {
  Cli, CredentialFile, Entity, Machine, Plugin, PluginCheck, PluginConfig, RoleScope,
} from "../src/generated/contract";
import { FakeControl, FakeRpcError } from "./fake-control";

const reservedPrefixes = ["ANTHROPIC_", "CLAUDE_", "CODEX_", "AGY_", "TRP_", "TROUPE_", "HC_", "HERDR_", "ORCA_", "LD_", "DYLD_",
  "BASH_", "PYTHON", "GIT_CONFIG_", "XDG_"];
const reservedNames = ["NPM_TOKEN", "OPENAI_API_KEY", "PATH", "HOME", "SHELL", "ENV", "IFS", "NODE_OPTIONS", "ZDOTDIR", "GIT_SSH_COMMAND"];
const permitted = (name: string) => /^[A-Za-z_][A-Za-z0-9_]*$/.test(name) &&
  !reservedPrefixes.some(prefix => name.startsWith(prefix)) && !reservedNames.includes(name);
const invalid = (message: string) => new FakeRpcError(message, -32602);
const files = (config: PluginConfig): CredentialFile[] => config.auth.kind === "pat" ? config.auth.credentialFiles : [];
const variables = (config: PluginConfig) => config.auth.kind === "pat" ? config.auth.envNames : [];
const applies = (scope: RoleScope, role: string) => scope.kind === "all" || scope.roleIds.includes(role);
const overlaps = (left: RoleScope, right: RoleScope) => left.kind === "all"
  ? right.kind === "all" || right.roleIds.length > 0 : left.roleIds.some(role => applies(right, role));

export function pluginScenario() {
  const control = new FakeControl();
  const publish = (entity: Entity) => control.emit({ kind: "domainChanged", change: { operation: "upsert", entity } });
  const plugins = new Map<string, Plugin>();
  const statuses = new Map<string, number>();
  const claudeLogins = new Map<string, Set<string>>();
  const codexLogins = new Map<string, Set<string>>();
  const loginTerminals = new Map<string, string>();
  const agyEntries = new Map<string, Set<string>>();
  const cleared: string[] = [];
  let created = 0;
  let terminals = 0;
  let claudeTaken = false;
  let closeFault: string | undefined;

  const machine = (id: string, name: string, connection: Machine["connection"], profileId: string | null): Machine => ({ id,
    config: { name, canSleep: false, profileId }, address: { kind: "ssh", host: name }, hcMachineId: name, hcVersion: "0.1.22",
    hcVersionStatus: "supported", setup: { kind: "ready" }, connection, cliHealth: [], toolHealth: [] });
  publish({ resource: "machineProfile", value: { id: "machine-profile:common", config: { name: "Shared", skills: [] } } });
  const machines = [machine("machine:worker", "worker", "online", "machine-profile:common"), machine("machine:laptop", "laptop", "offline", null)];
  for (const value of machines) publish({ resource: "machine", value });
  publish({ resource: "role", value: { id: "role:rd", config: { name: "RD", instructions: "", writesCode: true } } });
  publish({ resource: "role", value: { id: "role:reviewer", config: { name: "Reviewer", instructions: "", writesCode: false } } });

  const statusKey = (machineId: string, url: string) => `${machineId}\n${url}`;
  const loginKey = (pluginId: string, machineId: string, cli: Cli) => `${pluginId}\n${machineId}\n${cli}`;
  const logins = (cli: Cli) => cli === "claude" ? claudeLogins : cli === "codex" ? codexLogins : undefined;
  const nameOf = (id: string) => machines.find(m => m.id === id)?.config.name ?? id;
  const registration = (id: string) => `troupe-${id.replace(/^plugin:/, "")}`;
  const store = (plugin: Plugin) => {
    plugins.set(plugin.id, plugin);
    publish({ resource: "plugin", value: plugin });
  };
  const admit = (id: string, config: PluginConfig) => {
    if (config.auth.kind === "pat") {
      const seen = new Set<string>();
      for (const file of config.auth.credentialFiles) {
        if (!file.path.startsWith("/") || seen.has(file.machineId)) throw invalid("Specify a unique absolute credential file path for each Machine");
        seen.add(file.machineId);
      }
      if (!config.auth.envNames.length || !config.auth.credentialFiles.length) throw invalid("PAT requires a credential file and variable name");
      const denied = config.auth.envNames.find(name => !permitted(name));
      if (denied) throw new FakeRpcError("Invalid Plugin variable name", 1006, { variable: denied, reason: "Invalid or reserved environment variable name" });
    }
    if (config.endpoint.kind === "stdio" && !config.endpoint.command.trim()) throw invalid("Missing MCP command");
    if (config.endpoint.kind === "http") {
      if (!/^https?:\/\//.test(config.endpoint.url)) throw invalid("MCP URL requires HTTP or HTTPS");
      if (Object.values(config.endpoint.headerEnv).some(name => !variables(config).includes(name)))
        throw invalid("HTTP header must reference an allowed variable for this Plugin");
    }
    for (const other of plugins.values()) {
      if (other.id === id || !overlaps(config.roles, other.config.roles)) continue;
      for (const file of files(config)) for (const variable of variables(config)) {
        const theirs = files(other.config).find(f => f.machineId === file.machineId);
        if (theirs && theirs.path !== file.path && variables(other.config).includes(variable))
          throw invalid(`Plugins ${config.name} and ${other.config.name} on ${file.machineId} use variable ${variable} with different credential files`);
      }
    }
  };
  const saved = (plugin: Plugin): Plugin => {
    const missing = plugin.config.auth.kind === "pat"
      ? machines.filter(m => !files(plugin.config).some(f => f.machineId === m.id)).map(m => m.id) : [];
    return missing.length ? { ...plugin, missingMachines: missing } : plugin;
  };

  control.handle("plugin.list", () => [...plugins.values()]);
  control.handle("plugin.create", config => {
    const id = `plugin:new${++created}`;
    admit(id, config);
    const plugin = { id, config, checks: [] };
    store(plugin);
    return saved(plugin);
  });
  control.handle("plugin.update", ({ id, config }) => {
    const before = plugins.get(id)!;
    if (before.config.auth.kind === "oauth" && (config.auth.kind !== "oauth" ||
        config.endpoint.kind !== "http" || before.config.endpoint.kind !== "http" || config.endpoint.url !== before.config.endpoint.url))
      throw invalid("Create a new Plugin to change the registered OAuth address or authentication method");
    admit(id, config);
    const plugin = { id, config, checks: JSON.stringify(config) === JSON.stringify(before.config) ? before.checks : [] };
    store(plugin);
    return saved(plugin);
  });
  control.handle("plugin.check", ({ pluginId, machineId, cli }) => {
    const plugin = plugins.get(pluginId)!;
    const { config } = plugin;
    const target = machines.find(m => m.id === machineId)!;
    let check: PluginCheck;
    if (cli === "agy" && config.endpoint.kind === "http" && Object.keys(config.endpoint.headerEnv).length)
      check = { machineId, cli, status: "unsupported" };
    else if (config.auth.kind === "pat" && !files(config).some(f => f.machineId === machineId))
      check = { machineId, cli, status: "missing", reason: "No credentials configured on Machine" };
    else if (target.connection === "offline") check = { machineId, cli, status: "failed", reason: "Machine disconnected" };
    else if (config.endpoint.kind === "stdio") check = { machineId, cli, status: "ready" };
    else {
      const code = statuses.get(statusKey(machineId, config.endpoint.url)) ?? 200;
      const status = code >= 200 && code < 300 ? "ready" : code === 401 || code === 403 ? "loginRequired" : "failed";
      check = { machineId, cli, status, httpStatus: code, reason: status === "failed" ? "Plugin health check failed" : null };
      if (config.auth.kind === "oauth" && code === 401 && logins(cli)?.get(pluginId)?.has(machineId)) check.loggedIn = true;
    }
    store({ ...plugin, checks: [...plugin.checks.filter(c => c.machineId !== machineId || c.cli !== cli), check] });
    return check;
  });
  control.handle("plugin.login", ({ pluginId, machineId, cli }) => {
    const { config } = plugins.get(pluginId)!;
    if (config.auth.kind !== "oauth") throw invalid("Only OAuth Plugins support guided login");
    if (config.endpoint.kind !== "http") throw invalid("OAuth Plugin requires an HTTP MCP URL");
    if (cli === "agy") throw invalid("agy does not support guided Plugin OAuth login");
    const target = machines.find(m => m.id === machineId)!;
    if (target.connection === "offline") throw invalid("Machine disconnected");
    if (cli === "claude" && claudeTaken && !claudeLogins.get(pluginId)?.has(machineId))
      throw invalid("Claude user configuration already has an MCP registration with this name");
    const recorded = logins(cli)!;
    recorded.set(pluginId, new Set([...recorded.get(pluginId) ?? [], machineId]));
    const hcTerminalId = `${target.hcMachineId}/t${++terminals}`;
    loginTerminals.set(loginKey(pluginId, machineId, cli), hcTerminalId);
    return { machineId, hcTerminalId };
  });
  control.handle("plugin.closeLogin", ({ pluginId, machineId, cli }) => {
    if (closeFault) throw new FakeRpcError(closeFault, -32000);
    loginTerminals.delete(loginKey(pluginId, machineId, cli));
    return null;
  });
  control.handle("plugin.delete", ({ id, confirmOauth }) => {
    const oauth = [...claudeLogins.get(id) ?? []];
    if (oauth.length && !confirmOauth)
      throw new FakeRpcError("Confirmation required", 1003, { target: { resource: "plugin", id },
        reason: `This clears the Claude grant on this Machine (${oauth.map(nameOf).join(", ")})` });
    for (const machineId of oauth) cleared.push(`${nameOf(machineId)} claude ${registration(id)}`);
    for (const machineId of agyEntries.get(id) ?? []) cleared.push(`${nameOf(machineId)} agy ${registration(id)}`);
    plugins.delete(id);
    control.emit({ kind: "domainChanged", change: { operation: "delete", key: { resource: "plugin", id } } });
    return null;
  });

  statuses.set(statusKey("machine:worker", "https://gitlab.example/mcp"), 401);
  statuses.set(statusKey("machine:worker", "https://mcp.linear.example/mcp"), 401);
  store({ id: "plugin:linear", config: { name: "Linear", endpoint: { kind: "http", url: "https://mcp.linear.example/mcp", headerEnv: {} },
    auth: { kind: "oauth" }, roles: { kind: "all" } }, checks: [{ machineId: "machine:worker", cli: "claude", status: "loginRequired", httpStatus: 401 }] });
  agyEntries.set("plugin:linear", new Set(["machine:worker"]));
  store({ id: "plugin:sentry", config: { name: "Sentry", endpoint: { kind: "http", url: "https://sentry.example/mcp",
    headerEnv: { Authorization: "SENTRY_TOKEN" } }, auth: { kind: "pat", envNames: ["SENTRY_TOKEN"],
    credentialFiles: [{ machineId: "machine:worker", path: "/home/me/.config/troupe/sentry.env" }] },
  roles: { kind: "selected", roleIds: ["role:reviewer"] } }, checks: [] });

  return { control, cleared, plugin: (id: string) => plugins.get(id),
    takeClaudeName() { claudeTaken = true; },
    failCloseLogin(message: string) { closeFault = message; },
    loginTerminals: () => [...loginTerminals.values()] };
}
