import { execFile } from "node:child_process";
import { isDirectLocal, type ControlTarget } from "./control-profiles";
import { sshCommand } from "./machine-api";
import { localControlEnv, remoteHcEnvironment } from "./hc-session";

const readScreen = [
  'IFS= read -r terminal || exit 1',
  'hc=$(command -v herdr-core) || hc="$HOME/.local/bin/herdr-core"',
  remoteHcEnvironment,
  '"$hc" get --json -- "$terminal" || exit 1',
  "printf '\\0'",
  'exec "$hc" read --lines 100 -- "$terminal"',
].join("\n");

async function readLabeled(name: string, unavailable: string, address: string, env: NodeJS.ProcessEnv, active?: ControlTarget, signal?: AbortSignal) {
  if (typeof address !== "string" || !address || /[\r\n\0]/.test(address)) throw Error(`Invalid ${name} address`);
  if (env.TROUPE_CONTROL_COMMAND) throw Error(unavailable);
  const local = isDirectLocal(env, active);
  const [program, ...args] = local ? ["/bin/sh", "-c"] : sshCommand(env, active);
  const childEnv = local ? localControlEnv(env) : env;
  const output = await new Promise<string>((resolve, reject) => {
    const child = execFile(program, [...args, readScreen], { env: childEnv, signal, timeout: 15000, maxBuffer: 1024 * 1024 },
      (error, stdout) => error ? reject(Error("Failed to read terminal")) : resolve(stdout));
    child.stdin?.on("error", reject);
    child.stdin?.end(address + "\n");
  });
  const boundary = output.indexOf("\0");
  if (boundary < 0) throw Error(`Incomplete ${name} metadata`);
  const labels: Record<string, string> | undefined = JSON.parse(output.slice(0, boundary)).labels;
  return { labels, screen: output.slice(boundary + 1) };
}

export async function readPreparation(address: string, worktreeId: string, env: NodeJS.ProcessEnv, active?: ControlTarget, signal?: AbortSignal): Promise<string> {
  const { labels, screen } = await readLabeled("preparation terminal", "Custom control-plane command does not provide preparation terminal reader", address, env, active, signal);
  if (!labels?.["troupe-prepare"] || labels["troupe-worktree"] !== worktreeId)
    throw Error("Terminal does not match this Worktree preparation record");
  return screen;
}

export async function readManagerTerminal(address: string, sessionId: string, env: NodeJS.ProcessEnv, active?: ControlTarget, signal?: AbortSignal): Promise<string> {
  const { labels, screen } = await readLabeled("Manager terminal", "Custom control-plane command does not provide Manager terminal reader", address, env, active, signal);
  if (!sessionId || labels?.["troupe-session"] !== sessionId) throw Error("Terminal does not match this Session Manager");
  return screen;
}
