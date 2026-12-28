import type { ControlClient } from "./control-client";
import { LoginError } from "./login-error";
import { buildControlSsh, isDirectLocal, resolveControlTarget, type ControlTarget } from "./control-profiles";
import type { Cli, ControlInfo, LoginTerminal, Machine } from "./generated/contract";

const targets = {
  "Linux x86_64": "x86_64-unknown-linux-musl",
  "Linux aarch64": "aarch64-unknown-linux-musl",
  "Darwin arm64": "aarch64-apple-darwin",
  "Darwin x86_64": "x86_64-apple-darwin",
} as const;

export type TrpTarget = typeof targets[keyof typeof targets];
export const trpTargets: Readonly<Partial<Record<string, TrpTarget>>> = targets;

export function isTrpTarget(value: unknown): value is TrpTarget {
  return Object.values(targets).some(target => target === value);
}

export function fingerprint(build?: ControlInfo) {
  if (!build?.buildCommit || !build.buildChannel) return;
  return build.controlVersion + "+" + build.buildCommit + "." + build.buildChannel + "." + build.contractVersion.slice(7);
}

export type DesktopRegistration =
  | { kind: "ready"; id: string }
  | { kind: "login" | "missingHc" }
  | { kind: "failed"; message: string };
export type MachineLogin = Exclude<LoginTerminal, { kind: "hc" }>;

export function checkHost(host: unknown): string {
  if (typeof host !== "string" || !/^[a-zA-Z0-9_@[\].:][a-zA-Z0-9_@.[\]:-]{0,254}$/.test(host))
    throw new LoginError("Invalid SSH host name");
  return host;
}

export function cliLoginCommand(machine: Machine | undefined, cli: Cli): string {
  const cmd = cli === "codex" ? "codex login" : cli === "agy" ? "agy auth login" : "claude auth login";
  return machine?.address.kind === "ssh" ? `ssh -t ${checkHost(machine.address.host)} ${cmd}` : cmd;
}

export function sshCommand(env: NodeJS.ProcessEnv, active?: ControlTarget, mode: "batch" | "interactive" = "batch") {
  const { target } = resolveControlTarget(env, active);
  if (target?.kind === "local") throw new LoginError("Direct local connections do not use SSH");
  if (!target) throw new LoginError("Custom control-plane connection (TROUPE_CONTROL_COMMAND) has no control SSH alias");
  return buildControlSsh(target, mode);
}

export async function loginCommand(
  terminal: MachineLogin,
  localTrp: () => Promise<string>,
  env: NodeJS.ProcessEnv,
  active?: ControlTarget,
): Promise<string[]> {
  const host = checkHost(terminal.sshHost);
  switch (terminal.kind) {
    case "controlSsh":
      if (isDirectLocal(env, active)) return [await localTrp(), "machine", "add", host];
      return [...sshCommand(env, active, "interactive"), "trp", "machine", "add", host];
    case "desktopLocal":
      return [await localTrp(), "machine", "add", host];
    default:
      throw new LoginError("Invalid login target");
  }
}

export interface MachineApi {
  localHc(): Promise<{ supported: boolean; version?: string }>;
  localName(): Promise<string>;
  installLocalHc(): Promise<void>;
  installLocalTrp?(version: string): Promise<void>;
  warmControlTrpCache?(target: TrpTarget): Promise<void>;
  register(host: string, expected?: string): Promise<DesktopRegistration>;
  remove(id: string): Promise<void>;
  login(
    terminal: MachineLogin,
    onData: (data: string) => void,
    onEnd: (ok: boolean) => void,
  ): { write(data: string): void; close(): void };
}

export async function confirmMachineInstall(client: ControlClient, api: MachineApi | undefined, machine: Machine) {
  if (machine.setup.kind !== "confirmInstall") return;
  const tools = machine.setup.tools;
  if (machine.address.kind === "desktop" && machine.address.clientId === client.clientId &&
      tools.length === 1 && tools[0].tool === "trp" && api?.installLocalTrp) {
    await api.installLocalTrp(tools[0].minimumVersion);
    return client.call("machine.check", { id: machine.id });
  }
  return client.call("machine.install", { machineId: machine.id, tools: tools.map(t => t.tool) });
}
