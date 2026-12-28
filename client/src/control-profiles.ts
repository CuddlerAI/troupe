export interface ControlProfileInput {
  id?: string;
  name: string;
  host: string;
  user?: string;
  port?: number;
  proxyJump?: string;
  expectedControlHostName?: string;
}

export interface ControlProfile extends ControlProfileInput {
  id: string;
  lastConnectedAt?: string;
}

export type ControlTarget = ControlProfileInput & (
  | { kind?: "ssh" }
  | { kind: "local"; id: "local"; name: "This machine" }
);

export interface ControlState {
  scope: string;
  profiles: ControlProfile[];
  activeProfileId: string | null;
  override: "TROUPE_CONTROL_COMMAND" | "TROUPE_CONTROL_HOST" | null;
  target: ControlTarget | null;
  warning?: string;
}

export interface LocalSshHost {
  host: string;
  hostname?: string;
  user?: string;
  port?: number;
  proxyJump?: string;
}

export interface TailscalePeer {
  id: string;
  name: string;
  host: string;
  dnsName?: string;
  ip?: string;
  os?: string;
  online: boolean;
  isSelf: boolean;
  sshEnabled: boolean;
}

export type TailscaleDiscovery =
  | { status: "ready"; tailnet?: string; magicDnsEnabled: boolean; peers: TailscalePeer[] }
  | { status: "notInstalled" }
  | { status: "stopped"; backendState?: string }
  | { status: "needsLogin"; backendState?: string }
  | { status: "unavailable"; message: string };

export const tailscaleUnavailable = { status: "unavailable", message: "Could not read Tailscale status. Check Tailscale and refresh." } as const;

export type ControlDiagnosticKind = "authFailed" | "tailscaleAuthCheck" | "hostKeyUnknown" | "hostKeyChanged" | "unreachable" | "controlNotRunning" | "remoteMissingTrp" | "contractMismatch" | "other";

export function canSignInInteractively(diagnostic?: ControlDiagnosticKind) {
  return diagnostic === "authFailed" || diagnostic === "hostKeyUnknown" || diagnostic === "tailscaleAuthCheck";
}

export interface LocalStatus {
  host: string;
  installed: boolean;
  running: boolean;
  hcRunning: boolean;
  hcVersion?: string | null;
  serviceManager: "launchd" | "systemd" | "none";
  serviceName: string;
  trpVersion: string;
}

export interface LocalFailure {
  ok: false;
  message: string;
  command: string;
  missingHc?: boolean;
  notInstalled?: boolean;
}

export type LocalResult = { ok: true; state: ControlState } | LocalFailure;
export type LocalStep = 1 | 2 | 3;

export interface LocalControlApi {
  getLocalStatus(): Promise<LocalStatus>;
  setupLocalControl(progress: (step: LocalStep) => void): Promise<LocalResult>;
  selectLocal(): Promise<LocalResult>;
  restartLocalControl(): Promise<LocalResult>;
  uninstallLocalControl(): Promise<LocalResult>;
  installLocalHc(): Promise<LocalResult>;
}

export interface ControlApi extends LocalControlApi {
  getState(): Promise<ControlState>;
  listLocalSshHosts(): Promise<LocalSshHost[]>;
  listTailscalePeers(): Promise<TailscaleDiscovery>;
  saveProfile(input: ControlProfileInput): Promise<ControlState>;
  deleteProfile(id: string): Promise<ControlState>;
  selectProfile(id: string): Promise<ControlState>;
  interactiveLogin(input: ControlProfileInput, onData: (data: string) => void, onEnd: (ok: boolean) => void): {
    write(data: string): void;
    close(): void;
  };
}

export function checkFields(value: unknown, allowed: readonly string[]): Record<string, unknown> {
  if (!value || typeof value !== "object" || Array.isArray(value) ||
      Object.keys(value).some(key => !allowed.includes(key))) throw Error("Invalid or unknown connection field");
  return value as Record<string, unknown>;
}

function checkedString(value: unknown, field: string, pattern: RegExp): string {
  if (typeof value !== "string" || !pattern.test(value) || /[\r\n\0]/.test(value)) throw Error("Invalid " + field);
  return value;
}

function isSshHost(value: unknown): value is string {
  if (typeof value !== "string") return false;
  if (/^[a-z0-9_][a-z0-9_.-]{0,254}$/i.test(value)) return true;
  return value.includes(":") && /^[a-f0-9:.]+$/i.test(value) && URL.canParse("http://[" + value + "]/");
}

export function checkSshHost(value: unknown): string {
  if (!isSshHost(value)) throw Error("Invalid SSH host name. Enter an IPv6 destination without brackets.");
  return value;
}

export function checkSshUser(value: unknown): string {
  return checkedString(value, "SSH user", /^[a-z0-9_][a-z0-9_.-]{0,63}$/i);
}

export function checkSshPort(value: unknown): number {
  if (typeof value !== "number" || !Number.isInteger(value) || value < 1 || value > 65535) throw Error("Invalid SSH port");
  return value;
}

function parseJumpHost(hop: string) {
  const parts = /^(?:([^@]+)@)?(\[[^\]]+\]|[^:@]+)(?::(\d+))?$/.exec(hop);
  if (!parts) throw Error("Invalid SSH jump host");
  const host = parts[2].replace(/^\[(.*:.*)\]$/, "$1");
  return { host: checkSshHost(host), user: parts[1] && checkSshUser(parts[1]),
    port: parts[3] ? checkSshPort(Number(parts[3])) : undefined };
}

export function checkProxyJump(value: unknown): string {
  if (typeof value !== "string" || value.length > 1024) throw Error("Invalid SSH jump host");
  for (const hop of value.split(",")) parseJumpHost(hop);
  return value;
}

export function cleanProfileName(value: unknown): string {
  if (typeof value !== "string") return "";
  const label = value.replace(/[^\p{L}\p{N} ._()-]+/gu, " ").replace(/^[^\p{L}\p{N}]+/u, "");
  return Array.from(label).slice(0, 96).join("");
}

export function validateProfileInput(raw: unknown): ControlProfileInput {
  const entry = checkFields(raw, ["name", "host", "id", "user", "port", "proxyJump", "expectedControlHostName"]);
  const host = checkSshHost(entry.host);
  const name = entry.name;
  if (typeof name !== "string" || !name || (!isSshHost(name) && cleanProfileName(name) !== name)) throw Error("Invalid display name");
  const profile: ControlProfileInput = { name, host };
  if (entry.id !== undefined) profile.id = checkedString(entry.id, "profile ID", /^[a-z0-9][a-z0-9_.-]{0,127}$/i);
  if (entry.user !== undefined) profile.user = checkSshUser(entry.user);
  if (entry.port !== undefined) profile.port = checkSshPort(entry.port);
  if (entry.proxyJump !== undefined) profile.proxyJump = checkProxyJump(entry.proxyJump);
  if (entry.expectedControlHostName !== undefined) profile.expectedControlHostName = checkSshHost(entry.expectedControlHostName);
  return profile;
}

export function buildControlSsh(input: ControlProfileInput, mode: "batch" | "interactive" = "batch"): [string, ...string[]] {
  const target = validateProfileInput(input);
  const command: [string, ...string[]] = mode === "batch"
    ? ["ssh", "-T", "-o", "BatchMode=yes", "-o", "ClearAllForwardings=yes", "-o", "ConnectTimeout=10",
      "-o", "ServerAliveInterval=10", "-o", "ServerAliveCountMax=2"]
    : ["ssh", "-tt", "-e", "none", "-o", "BatchMode=no", "-o", "ClearAllForwardings=yes", "-o", "StrictHostKeyChecking=ask"];
  if (target.port) command.push("-p", String(target.port));
  if (target.user) command.push("-l", target.user);
  if (target.proxyJump) command.push("-J", target.proxyJump);
  command.push("--", target.host);
  return command;
}

export function sshVerificationCommand(profile: ControlProfileInput, mode: "batch" | "interactive"): string {
  const args = [...buildControlSsh(profile, mode), "trp", "--version"];
  return args.map(arg => arg.includes("[") ? "'" + arg + "'" : arg).join(" ");
}

export function resolveControlTarget(env: Record<string, string | undefined>, active?: ControlTarget): Pick<ControlState, "override" | "target"> {
  if (env.TROUPE_CONTROL_COMMAND) return { override: "TROUPE_CONTROL_COMMAND", target: null };
  const destination = env.TROUPE_CONTROL_HOST;
  if (destination) {
    const separator = destination.indexOf("@");
    const host = checkSshHost(destination.slice(separator + 1));
    const user = separator < 0 ? undefined : checkSshUser(destination.slice(0, separator));
    return { override: "TROUPE_CONTROL_HOST", target: { name: host, host, ...(user && { user }) } };
  }
  if (active?.kind === "local") return { target: active, override: null };
  const { lastConnectedAt, ...input } = (active ?? { name: "troupe-control", host: "troupe-control" }) as ControlProfile;
  return { target: validateProfileInput(input), override: null };
}

export function isDirectLocal(env: Record<string, string | undefined>, active?: ControlTarget) {
  return active?.kind === "local" && !env.TROUPE_CONTROL_COMMAND && !env.TROUPE_CONTROL_HOST;
}

const pairingPrefix = "troupe-pair:v1:";
const maximumCodeLength = 4096;

function portableJumpHost(hop: string, hosts: LocalSshHost[]): string {
  const target = parseJumpHost(hop);
  const alias = hosts.find(entry => entry.host.toLowerCase() === target.host.toLowerCase());
  if (!alias) return hop;
  const user = target.user ?? alias.user;
  const port = target.port ?? alias.port;
  let host = alias.hostname ?? target.host;
  if (host.includes(":") && !host.startsWith("[")) host = "[" + host + "]";
  return (user ? user + "@" : "") + host + (port ? ":" + port : "");
}

export function encodePairingCode(state: ControlState, controlHostName?: string, hosts: LocalSshHost[] = []): string {
  if (state.override === "TROUPE_CONTROL_COMMAND" || !state.target) {
    throw Error("A custom control command has no SSH address to share.");
  }
  if (state.target.kind === "local") throw Error("Direct local connections have no pairing code. Share via Tailscale or SSH.");
  const profile = validateProfileInput(state.target);
  const alias = hosts.find(entry => entry.host.toLowerCase() === profile.host.toLowerCase());
  const jumps = profile.proxyJump ?? alias?.proxyJump;
  const { name, host, user, port, proxyJump, expectedControlHostName } = validateProfileInput({
    ...profile, host: alias?.hostname ?? profile.host, user: profile.user ?? alias?.user, port: profile.port ?? alias?.port,
    proxyJump: jumps?.split(",").map(hop => portableJumpHost(hop, hosts)).join(","),
  });
  const reportedHost = controlHostName ?? expectedControlHostName;
  const json = JSON.stringify({ v: 1, name, host, user, port, proxyJump, controlHostName: isSshHost(reportedHost) ? reportedHost : undefined });
  const bytes = new TextEncoder().encode(json);
  return pairingPrefix + btoa(String.fromCharCode(...bytes)).replaceAll("+", "-").replaceAll("/", "_").replace(/=+$/, "");
}

export function decodePairingCode(code: string): ControlProfileInput {
  if (typeof code !== "string" || code.length > maximumCodeLength || !code.startsWith(pairingPrefix)) throw Error("Invalid pairing code");
  const encoded = code.slice(pairingPrefix.length);
  if (!/^[a-zA-Z0-9_-]+$/.test(encoded)) throw Error("Invalid pairing code");
  let decoded: unknown;
  try {
    const bytes = Uint8Array.from(atob(encoded.replaceAll("-", "+").replaceAll("_", "/")), c => c.charCodeAt(0));
    decoded = JSON.parse(new TextDecoder("utf-8", { fatal: true }).decode(bytes));
  } catch {
    throw Error("Invalid pairing code");
  }
  const { v, controlHostName, ...input } = checkFields(decoded, ["v", "host", "name", "user", "port", "proxyJump", "controlHostName"]);
  if (v !== 1) throw Error("Unsupported pairing code version");
  return validateProfileInput({ ...input, name: input.name === undefined ? input.host : input.name, expectedControlHostName: controlHostName });
}
