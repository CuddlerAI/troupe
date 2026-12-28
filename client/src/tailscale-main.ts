import { execFile } from "node:child_process";
import { isIPv4, isIPv6 } from "node:net";
import { promisify } from "node:util";
import { checkSshHost, cleanProfileName, tailscaleUnavailable, type TailscaleDiscovery, type TailscalePeer } from "./control-profiles";

const limits = { timeout: 5000, maxBuffer: 4 * 1024 * 1024, shell: false };
type Runner = (file: string, args: string[], options: typeof limits & { env?: NodeJS.ProcessEnv }) => Promise<{ stdout: string }>;
const exec = promisify(execFile);

function fields(value: unknown): Record<string, unknown> {
  return value && typeof value === "object" ? value as Record<string, unknown> : {};
}

function validHost(value: unknown) {
  try {
    return checkSshHost(value);
  } catch {
    return undefined;
  }
}

function address(values: unknown) {
  if (!Array.isArray(values)) return;
  let ipv6: string | undefined;
  for (const value of values) {
    if (typeof value !== "string") continue;
    if (isIPv4(value)) return checkSshHost(value);
    if (!ipv6 && isIPv6(value)) ipv6 = validHost(value);
  }
  return ipv6;
}

function peerFromNode(raw: unknown, isSelf: boolean, magicDnsEnabled: boolean): TailscalePeer | undefined {
  const node = fields(raw);
  const dnsName = typeof node.DNSName === "string" ? validHost(node.DNSName.replace(/\.$/, "")) : undefined;
  const ip = address(node.TailscaleIPs);
  const host = magicDnsEnabled && dnsName ? dnsName : ip;
  if (!host) return;
  const fallback = dnsName && !dnsName.includes(":") ? dnsName.split(".")[0] : host;
  const name = cleanProfileName(node.HostName).trimEnd() || fallback;
  return {
    id: typeof node.ID === "string" && node.ID ? node.ID : host, name, host,
    ...(magicDnsEnabled && dnsName && { dnsName }), ...(ip && { ip }),
    ...(typeof node.OS === "string" && node.OS && { os: node.OS }),
    online: Boolean(node.Online ?? isSelf), isSelf,
    sshEnabled: [node.sshHostKeys, node.SSH_HostKeys].some(keys => Array.isArray(keys) && keys.length > 0),
  };
}

function ready(status: Record<string, unknown>): TailscaleDiscovery {
  const tailnet = fields(status.CurrentTailnet);
  const magicDnsEnabled = typeof tailnet.MagicDNSEnabled === "boolean" ? tailnet.MagicDNSEnabled : Boolean(status.MagicDNSSuffix);
  const ids = new Set<string>();
  const hosts = new Set<string>();
  const peers: TailscalePeer[] = [];
  function add(node: unknown, isSelf: boolean) {
    const peer = peerFromNode(node, isSelf, magicDnsEnabled);
    if (!peer || ids.has(peer.id) || hosts.has(peer.host.toLowerCase())) return;
    ids.add(peer.id);
    hosts.add(peer.host.toLowerCase());
    peers.push(peer);
  }
  add(status.Self, true);
  for (const node of Object.values(fields(status.Peer))) add(node, false);
  peers.sort((a, b) => Number(b.isSelf) - Number(a.isSelf) || Number(b.online) - Number(a.online) || a.name.localeCompare(b.name));
  return {
    status: "ready", magicDnsEnabled, peers,
    ...(typeof tailnet.Name === "string" && tailnet.Name && { tailnet: tailnet.Name }),
  };
}

function parseStatus(stdout: string, stderr?: string): TailscaleDiscovery {
  let status: Record<string, unknown>;
  try {
    status = fields(JSON.parse(stdout));
  } catch {
    if (stderr === undefined) return tailscaleUnavailable;
    const output = stderr + "\n" + stdout;
    if (/logged out|not logged in|needs? ?login|login required|please log in|not authenticated|to authenticate, visit/i.test(output)) {
      return { status: "needsLogin" };
    }
    if (/connect to (?:the )?(?:local )?(?:tailscaled|tailscale daemon)|(?:tailscaled?|daemon) (?:is )?(?:not running|not connected|stopped)/i.test(output)) {
      return { status: "stopped" };
    }
    return tailscaleUnavailable;
  }
  const backendState = status.BackendState;
  switch (backendState) {
    case "Running": return ready(status);
    case "NeedsLogin":
    case "NeedsMachineAuth": return { status: "needsLogin", backendState };
    case "Stopped":
    case "NoState":
    case "Starting": return { status: "stopped", backendState };
    default: return tailscaleUnavailable;
  }
}

export async function readTailscaleStatus(
  run: Runner = exec, platform = process.platform, env: NodeJS.ProcessEnv = process.env,
): Promise<TailscaleDiscovery> {
  const options = platform === "darwin" ? { ...limits, env: { ...env, TAILSCALE_BE_CLI: "true" } } : limits;
  const candidates = ["tailscale"];
  if (platform === "darwin") candidates.push("/Applications/Tailscale.app/Contents/MacOS/Tailscale", "/opt/homebrew/bin/tailscale", "/usr/local/bin/tailscale");
  if (platform === "linux") candidates.push("/usr/bin/tailscale", "/usr/local/bin/tailscale");
  let fallback: TailscaleDiscovery | undefined;
  for (const candidate of candidates) {
    let parsed: TailscaleDiscovery;
    try {
      const { stdout } = await run(candidate, ["status", "--json"], options);
      parsed = parseStatus(stdout);
    } catch (error) {
      const { code, killed, stdout, stderr } = fields(error);
      if (code === "ENOENT") continue;
      if (code === "EACCES" || code === "ETIMEDOUT" || killed) return tailscaleUnavailable;
      parsed = parseStatus(typeof stdout === "string" ? stdout : "", typeof stderr === "string" ? stderr : "");
    }
    if (parsed.status !== "stopped") return parsed;
    fallback ??= parsed;
  }
  return fallback ?? { status: "notInstalled" };
}
