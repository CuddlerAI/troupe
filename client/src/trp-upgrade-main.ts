import { execFile, spawn } from "node:child_process";
import { createHash } from "node:crypto";
import { once } from "node:events";
import { createReadStream, createWriteStream } from "node:fs";
import { chmod, copyFile, mkdir, mkdtemp, readFile, rename, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { pipeline } from "node:stream/promises";
import { promisify } from "node:util";
import { compare, valid } from "semver";
import { CONTRACT_VERSION, type ControlInfo, type Machine } from "./generated/contract";
import { isDirectLocal, resolveControlTarget, type ControlTarget } from "./control-profiles";
import { isRecord } from "./is-record";
import { cacheBinaryCommand, controlCommand, isLocalControlCommand, sshAuthFailure, sshAuthenticationHint } from "./process-pipe";
import { fingerprint, isTrpTarget, sshCommand, trpTargets, type TrpTarget } from "./machine-api";

const exec = promisify(execFile);
export const maxBinaryBytes = 128 * 1024 * 1024;
const sizeLimitMessage = "The trp binary exceeds 128 MiB.";

async function trpVersion(path: string, signal?: AbortSignal) {
  try {
    const { stdout } = await exec(path, ["--version"], { signal, timeout: 5000, maxBuffer: 4096 });
    return /^trp (\S+)$/.exec(stdout.trim())?.[1];
  } catch {
    return undefined;
  }
}

export async function matchesTrpVersion(path: string, version: string, signal?: AbortSignal) {
  return await trpVersion(path, signal) === version;
}

export async function installDesktopTrp(
  destination: string, bundled: string, version: string, fetchBinary: () => Promise<Buffer>,
  { signal, background }: { signal?: AbortSignal; background?: boolean } = {},
) {
  const installed = await trpVersion(destination, signal);
  signal?.throwIfAborted();
  if (installed === version) return destination;
  if (background && installed && valid(installed) && compare(installed, version) > 0) return destination;
  const directory = dirname(destination);
  await mkdir(directory, { recursive: true });
  const temp = await mkdtemp(join(directory, ".trp-"));
  try {
    const staged = join(temp, "trp");
    const matches = await matchesTrpVersion(bundled, version, signal);
    signal?.throwIfAborted();
    if (matches) await copyFile(bundled, staged);
    else await writeFile(staged, await fetchBinary(), { signal });
    await chmod(staged, 0o755);
    const verified = await matchesTrpVersion(staged, version, signal);
    signal?.throwIfAborted();
    if (!verified) throw Error("The trp fingerprint does not match the control plane. Retry the install.");
    await rename(staged, destination);
    return destination;
  } finally {
    await rm(temp, { recursive: true, force: true });
  }
}

export function desktopTarget(os = process.platform) {
  const platform = os === "darwin" ? "Darwin" : os === "linux" ? "Linux" : "";
  const arch = process.arch === "arm64" ? (platform === "Darwin" ? "arm64" : "aarch64") : process.arch === "x64" ? "x86_64" : "";
  const target = trpTargets[platform + " " + arch];
  if (!target) throw Error("Unsupported desktop platform");
  return target;
}

export function isControlInfo(value: unknown): value is ControlInfo {
  if (!isRecord(value) || typeof value.controlVersion !== "string" || typeof value.contractVersion !== "string") return false;
  const { buildChannel, connectedOtherClients } = value;
  return (buildChannel == null || (typeof buildChannel === "string" && /^[a-z][a-z0-9-]*$/.test(buildChannel))) &&
    (connectedOtherClients == null || (typeof connectedOtherClients === "number" &&
      Number.isSafeInteger(connectedOtherClients) && connectedOtherClients >= 0)) &&
    [value.buildCommit, value.controlHostName, value.controlMachineId, value.importLinksProblem]
      .every(field => field == null || typeof field === "string");
}

type DesktopBinding = Pick<Machine, "address" | "trpManaged"> & { setup: Pick<Machine["setup"], "kind"> };

function isDesktop(value: unknown, clientId: string): value is DesktopBinding {
  return isRecord(value) && isRecord(value.address) && value.address.kind === "desktop" && value.address.clientId === clientId &&
    isRecord(value.setup) && typeof value.setup.kind === "string" &&
    ["ready", "probing", "interactiveLogin", "confirmInstall", "failed"].includes(value.setup.kind) &&
    (value.trpManaged === undefined || typeof value.trpManaged === "boolean");
}

export function controlBinding(info: unknown, clientId: unknown, desktop: unknown) {
  if (!isControlInfo(info) || info.contractVersion !== CONTRACT_VERSION || typeof clientId !== "string" || !clientId ||
      (desktop !== undefined && !isDesktop(desktop, clientId))) return;
  return { info, clientId, desktop };
}

export async function readBundledBuild(bundled: string) {
  const { stdout } = await exec(bundled, ["--build-info"], { timeout: 5000, maxBuffer: 4096 });
  const build: unknown = JSON.parse(stdout);
  if (isControlInfo(build) && build.contractVersion === CONTRACT_VERSION && valid(build.controlVersion) &&
      build.buildChannel && build.buildCommit && /^[a-f0-9]{12}$/.test(build.buildCommit)) {
    const version = fingerprint(build);
    if (version) return { ...build, buildChannel: build.buildChannel, fingerprint: version };
  }
  throw Error("The bundled trp does not match this desktop client. Reinstall Troupe.");
}

export async function refreshManagedDesktopTrp(
  destination: string, bundled: string, remote: ControlInfo, clientId: string, desktop: DesktopBinding, signal: AbortSignal,
) {
  if (signal.aborted || !clientId || desktop.address.kind !== "desktop" || desktop.address.clientId !== clientId ||
      (desktop.trpManaged !== true && desktop.setup.kind !== "ready")) return;
  const local = await readBundledBuild(bundled);
  if (signal.aborted || local.fingerprint !== fingerprint(remote)) return;
  await installDesktopTrp(destination, bundled, local.fingerprint, bundleChanged, { signal, background: true });
}

function bundleChanged(): never {
  throw Error("The bundled trp changed. Reinstall Troupe.");
}

export async function initializeLocalControlTrp(
  bundled: string, destination: string, env: NodeJS.ProcessEnv, confirm: () => Promise<boolean>,
) {
  if (!env.TROUPE_CONTROL_COMMAND || !isLocalControlCommand(controlCommand(env))) return;
  try {
    await exec("trp", ["--version"], { env, timeout: 5000, maxBuffer: 4096 });
    return;
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw Error("The installed local trp cannot run.");
  }
  if (!(await confirm())) return;
  const local = await readBundledBuild(bundled);
  await installDesktopTrp(destination, bundled, local.fingerprint, bundleChanged);
}

const stageUpgrade = `set -eu
dir="$HOME/.local/bin"
mkdir -p "$dir"
tmp=$(mktemp "$dir/.trp-upgrade.XXXXXXXX")
trap 'rm -f "$tmp"' EXIT
cat >"$tmp"
if command -v sha256sum >/dev/null 2>&1; then sum=$(sha256sum <"$tmp"); else sum=$(shasum -a 256 <"$tmp"); fi
test "$(echo "$sum" | cut -d' ' -f1)" = "$1"
chmod 755 "$tmp"
test "$("$tmp" --version)" = "trp $2"
shift 2
"$tmp" control upgrade "$@"`;

export async function prepareControlUpgrade(
  bundled: string, remote: ControlInfo, env: NodeJS.ProcessEnv, profile: ControlTarget | undefined,
  confirm: (from: string, to: string, affected: number) => Promise<boolean>, signal?: AbortSignal,
) {
  const local = await readBundledBuild(bundled);
  signal?.throwIfAborted();
  const compatible = remote.contractVersion === CONTRACT_VERSION;
  if (!valid(remote.controlVersion) || compare(local.controlVersion, remote.controlVersion) <= 0) {
    if (compatible) return;
    throw Error(`Update the desktop client to match control plane ${remote.controlVersion}.`);
  }
  if (env.TROUPE_CONTROL_COMMAND && !isLocalControlCommand(controlCommand(env)))
    throw Error("Update the control plane used by this custom connection command.");
  const from = remote.buildChannel ?? "stable";
  const to = local.buildChannel;
  const outsideStable = from !== "stable" || to !== "stable";
  const others = remote.connectedOtherClients ?? 0;
  const affected = compatible ? 0 : others;
  if ((outsideStable || affected > 0) && !(await confirm(from, to, affected))) throw Error("Control plane upgrade cancelled.");
  signal?.throwIfAborted();
  return {
    notice: others > 0 && (!compatible || outsideStable) ? { targetVersion: local.controlVersion, breaking: !compatible } : undefined,
    run: () => upgradeControl(bundled, local.fingerprint, env, profile, outsideStable ? ["--confirm-channel"] : [], signal),
  };
}

async function upgradeControl(
  bundled: string, version: string, env: NodeJS.ProcessEnv, profile: ControlTarget | undefined,
  flags: string[], signal?: AbortSignal,
) {
  signal?.throwIfAborted();
  const options = { env, timeout: 180_000, signal };
  if (env.TROUPE_CONTROL_COMMAND || isDirectLocal(env, profile)) {
    await exec(bundled, ["control", "upgrade", ...flags], options);
    return;
  }
  const [ssh, ...route] = sshCommand(env, profile);
  const runSsh = (args: string[], input?: Buffer) => {
    const command = exec(ssh, [...route, ...args], options);
    if (input) command.child.stdin?.on("error", () => {}).end(input);
    return command.catch((error: Error) => {
      if (sshAuthFailure.test(error.message)) {
        const hint = sshAuthenticationHint(resolveControlTarget(env, profile).target);
        console.error(hint);
        throw Error(hint);
      }
      throw error;
    });
  };
  const { stdout: platform } = await runSsh(["uname", "-sm"]);
  const target = trpTargets[platform.trim()];
  if (!target) throw Error("Unsupported control plane platform.");
  const bytes = process.platform === "darwin" && target === desktopTarget() ? await readFile(bundled) :
    (await exec(bundled, ["machine", "binary", target], { ...options, encoding: "buffer", maxBuffer: maxBinaryBytes })).stdout;
  const digest = createHash("sha256").update(bytes).digest("hex");
  const args = ["sh", "-c", stageUpgrade, "trp-upgrade", digest, version, ...flags];
  const quoted = args.map(s => "'" + s.replaceAll("'", "'\\''") + "'").join(" ");
  await runSsh([quoted], bytes);
}

export interface RelayConnection {
  id: number;
  info: ControlInfo;
  signal: AbortSignal;
  profile?: ControlTarget;
  desktopPlatform?: NodeJS.Platform;
}

async function fetchTrp(bundled: string, args: string[], path: string, env: NodeJS.ProcessEnv, signal: AbortSignal) {
  const child = spawn(bundled, args, { env, signal, stdio: ["ignore", "pipe", "ignore"] });
  const tooLarge = Error(sizeLimitMessage);
  try {
    let size = 0;
    const [[code]] = await Promise.all([
      once(child, "close"),
      pipeline(child.stdout, async function* (source) {
        for await (const chunk of source) {
          size += chunk.length;
          if (size > maxBinaryBytes) throw tooLarge;
          yield chunk;
        }
      }, createWriteStream(path, { mode: 0o700, flags: "wx" }), { signal }),
    ]);
    if (code !== 0 || !size) throw Error("No verified trp binary");
  } catch (error) {
    child.kill();
    signal.throwIfAborted();
    if (error === tooLarge) throw error;
    throw Error("Could not download and verify trp on this computer. Check the Release or mirror and retry.");
  }
}

async function uploadTrp(path: string, target: TrpTarget, version: string, env: NodeJS.ProcessEnv,
  profile: ControlTarget | undefined, signal: AbortSignal) {
  const hash = createHash("sha256");
  let size = 0;
  for await (const chunk of createReadStream(path, { signal })) {
    size += chunk.length;
    if (size > maxBinaryBytes) throw Error(sizeLimitMessage);
    hash.update(chunk);
  }
  signal.throwIfAborted();
  if (!size) throw Error("The trp binary is empty.");
  const [program, ...args] = cacheBinaryCommand(target, hash.digest("hex"), version, env, profile);
  const request = exec(program, args, { env, signal, maxBuffer: 8192 });
  if (!request.child.stdin) {
    request.child.kill();
    await request.catch(() => undefined);
    signal.throwIfAborted();
    throw Error("Could not open the trp upload stream. Check the connection and retry.");
  }
  const [result, sent] = await Promise.allSettled([
    request,
    pipeline(createReadStream(path), request.child.stdin, { signal }),
  ]);
  signal.throwIfAborted();
  if (result.status === "rejected") {
    const err: unknown = result.reason;
    if (program === "ssh" && err instanceof Error && sshAuthFailure.test(err.message))
      throw Error(sshAuthenticationHint(resolveControlTarget(env, profile).target));
    if (isRecord(err) && err.code === 72) throw Error("The control plane build changed. Reconnect before uploading trp.");
  }
  if (result.status === "rejected" || sent.status === "rejected")
    throw Error("Could not cache trp on the control plane. Check the connection and retry.");
}

export async function warmControlTrpCache(
  bundled: string, env: NodeJS.ProcessEnv, connection: RelayConnection | undefined, ...args: unknown[]
) {
  const [id, target] = args;
  if (args.length !== 2 || !Number.isSafeInteger(id) || !isTrpTarget(target)) throw Error("Invalid binary cache request");
  if (!connection || connection.id !== id) throw Error("The control connection changed. Reconnect and retry.");
  const { info, profile, desktopPlatform = process.platform } = connection;
  const signal = AbortSignal.any([connection.signal, AbortSignal.timeout(180_000)]);
  signal.throwIfAborted();
  const version = fingerprint(info);
  if (!version || !info.buildCommit || !/^[a-f0-9]{12}$/.test(info.buildCommit) ||
      !valid(info.controlVersion) || info.contractVersion !== CONTRACT_VERSION)
    throw Error("The connected control plane has no compatible build fingerprint.");
  if (env.TROUPE_CONTROL_COMMAND && !isLocalControlCommand(controlCommand(env)))
    throw Error("Cannot upload trp using a custom TROUPE_CONTROL_COMMAND. Use an SSH profile or a local control plane.");
  const native = target === desktopTarget(desktopPlatform);
  if (desktopPlatform === "darwin" && native && await matchesTrpVersion(bundled, version, signal))
    return uploadTrp(bundled, target, version, env, profile, signal);
  signal.throwIfAborted();
  const directory = await mkdtemp(join(tmpdir(), "troupe-trp-"));
  try {
    const staged = join(directory, "trp");
    await fetchTrp(bundled, ["machine", "binary", target, "--for-build", version], staged, env, signal);
    if (native && !(await matchesTrpVersion(staged, version, signal))) {
      signal.throwIfAborted();
      throw Error("The downloaded trp fingerprint does not match the control plane.");
    }
    await uploadTrp(staged, target, version, env, profile, signal);
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
}
