import { execFile } from "node:child_process";
import { existsSync } from "node:fs";
import { mkdtemp, rm } from "node:fs/promises";
import { homedir, hostname, tmpdir } from "node:os";
import { join } from "node:path";
import { promisify } from "node:util";
import { app, type BrowserWindow, type WebContents } from "electron";
import { checkHost, fingerprint, loginCommand, type DesktopRegistration, type MachineLogin } from "./machine-api";

import type { ControlInfo } from "./generated/contract";
import { desktopTarget, installDesktopTrp, matchesTrpVersion, maxBinaryBytes, warmControlTrpCache, type RelayConnection } from "./trp-upgrade-main";
import type { ControlProfileInput } from "./control-profiles";
import { binaryCommand } from "./process-pipe";
import { registerLogin } from "./login-ipc";
import { desktopHcEnv } from "./hc-session";

const exec = promisify(execFile);
const env = desktopHcEnv(process.env);
const session = env.HC_SESSION;
export const hcEnv: NodeJS.ProcessEnv = env;
const options = { env, timeout: 35_000, maxBuffer: 1024 * 1024 };
const hc = (...args: string[]) => exec("herdr-core", args, options);

async function localHc() {
  try {
    const { stdout } = await hc("--version");
    const version = stdout.trim().split(/\s+/).pop();
    const parts = version?.match(/^(\d+)\.(\d+)\.(\d+)(?:\+.*)?$/);
    const supported = !!parts && (+parts[1] > 0 || +parts[2] > 1 || (+parts[2] === 1 && +parts[3] >= 22));
    return { supported, version };
  } catch {
    return { supported: false };
  }
}

async function installLocalHc() {
  const dir = await mkdtemp(join(tmpdir(), "troupe-hc-"));
  try {
    const file = join(dir, "install.sh");
    await exec(
      "curl",
      [
        "-fLsS",
        "--proto",
        "=https",
        "--max-time",
        "60",
        "https://releases.herdr.dev/core/install.sh",
        "-o",
        file,
      ],
      { env },
    );
    await exec("sh", [file], {
      env: { ...env, HC_VERSION: "0.1.22", HC_INSTALL_DIR: join(homedir(), ".local/bin") },
      timeout: 120_000,
    });
    if (!(await localHc()).supported) throw Error("Local hc is still below 0.1.22 after install");
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
}

interface Route {
  id: string;
  target: string;
  session?: string;
  name: string;
}
async function routes(): Promise<Route[]> {
  return JSON.parse((await hc("machine", "ls", "--json")).stdout).machines;
}
async function register(host: string, expected?: string): Promise<DesktopRegistration> {
  checkHost(host);
  try {
    const target = /^[^:]+:\d+$/.test(host) ? `ssh://${host}` : host;
    const existing = (await routes()).find(
      (r) => (expected && r.id === expected) || (r.target === target && r.session === session),
    );
    const route: Route =
      existing ?? JSON.parse((await hc("machine", "add", "--json", "--session", session, "--", host)).stdout);
    if (expected && route.id !== expected) {
      if (!existing) await hc("machine", "rm", "--", route.name);
      return { kind: "failed", message: "SSH configs on both sides point to different hc Machines; check host alias" };
    }
    return { kind: "ready", id: route.id };
  } catch (error) {
    const e = error as { stdout?: string; stderr?: string };
    for (const data of [e.stdout, e.stderr]) {
      try {
        const kind = JSON.parse(data ?? "").error.kind;
        if (kind === "needs_login") return { kind: "login" };
        if (kind === "hc_missing" || kind === "incompatible") return { kind: "missingHc" };
      } catch {
      }
    }
    return { kind: "failed", message: "Desktop could not register this Machine; check SSH configuration and retry" };
  }
}
async function remove(id: string) {
  const route = (await routes()).find((r) => r.id === id);
  if (route) await hc("machine", "rm", "--", route.name);
}

async function localName() {
  return hostname().replace(/\.local$/, "");
}

export const bundledTrp = app.isPackaged ? join(process.resourcesPath, "trp") :
  env.PATH?.split(":").map(dir => join(dir, "trp")).find(path => existsSync(path)) ?? join(process.resourcesPath, "trp");

async function localTrp(destination: string, version: string, active?: ControlProfileInput) {
  return installDesktopTrp(destination, bundledTrp, version, async () => {
    const [program, ...args] = binaryCommand(desktopTarget(), process.env, active);
    return (await exec(program, args, { env, encoding: "buffer", maxBuffer: maxBinaryBytes, timeout: 180_000 })).stdout;
  });
}

type ConnectedBuild = () => ControlInfo | undefined;

export function machineIpc(view: WebContents, connection: () => RelayConnection | undefined) {
  async function installLocalTrp(version: string) {
    const active = connection();
    if (!active || !version || fingerprint(active.info) !== version) throw Error("The control plane changed. Retry the install.");
    await localTrp(join(homedir(), ".local/bin/trp"), version, active.profile);
  }
  const functions = {
    localHc, localName, installLocalHc, installLocalTrp, register, remove,
    warmControlTrpCache: (...args: unknown[]) => warmControlTrpCache(bundledTrp, env, connection(), ...args),
  };
  for (const [name, fn] of Object.entries(functions)) {
    view.ipc.handle(`machine:${name}`, (event, ...args) => {
      if (event.senderFrame !== view.mainFrame) throw Error("Invalid window");
      return (fn as (...args: unknown[]) => unknown)(...args);
    });
  }
}

export function loginTerminal(window: BrowserWindow, target: () => ControlProfileInput | undefined, build: ConnectedBuild) {
  return registerLogin(window.webContents, "machine", (terminal: MachineLogin) => {
    const active = target();
    return loginCommand(terminal, async () => {
      const info = build();
      if (!info) throw Error("Control plane is not connected");
      const installed = join(homedir(), ".local/bin/trp");
      const version = fingerprint(info);
      if (!version) throw Error("The connected control plane has no compatible build fingerprint.");
      if (await matchesTrpVersion(installed, version)) return installed;
      return localTrp(join(app.getPath("userData"), "trp"), version, active);
    }, process.env, active);
  }, env);
}
