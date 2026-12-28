import { execFile } from "node:child_process";
import { hostname } from "node:os";
import { setTimeout as delay } from "node:timers/promises";
import { promisify } from "node:util";
import { gte, valid } from "semver";
import type { LocalFailure, LocalStatus, LocalStep } from "./control-profiles";
import { localControlEnv } from "./hc-session";
import { isRecord } from "./is-record";

const exec = promisify(execFile);
const verify = "trp control status --json";
const supportedHc = (version?: string) => !!version && !!valid(version) && gte(version, "0.1.22");

export async function probeLocalHc(env: NodeJS.ProcessEnv) {
  try {
    const { stdout } = await exec("herdr-core", ["--version"], { env, timeout: 5000, maxBuffer: 4096 });
    const version = stdout.trim().split(/\s+/).pop();
    return { supported: supportedHc(version), version };
  } catch {
    return { supported: false };
  }
}

export function localFailure(message: string): LocalFailure {
  return { ok: false, message, command: verify };
}

export class LocalControl {
  private readonly env: NodeJS.ProcessEnv;

  constructor(
    private readonly bundled: string, env: NodeJS.ProcessEnv, readonly installHc: () => Promise<void>,
    private readonly readiness = { timeoutMs: 9000, intervalMs: 200 },
  ) {
    this.env = localControlEnv(env);
  }

  private async run(action: "status" | "install" | "uninstall" | "restart") {
    try {
      const args = action === "status" ? ["status", "--json"] : [action];
      const { stdout } = await exec(this.bundled, ["control", ...args], {
        env: this.env, timeout: action === "status" ? 8000 : 60_000, maxBuffer: 64 * 1024,
      });
      return stdout;
    } catch {
      throw Error(`Could not run trp control ${action}. Check the background service and retry.`);
    }
  }

  async status(): Promise<LocalStatus> {
    const value: unknown = JSON.parse(await this.run("status"));
    if (!isRecord(value)) throw Error("Invalid background service status.");
    const { installed, running, hcRunning, hcVersion, serviceManager, serviceName, trpVersion } = value;
    if (typeof installed !== "boolean" || typeof running !== "boolean" || typeof hcRunning !== "boolean" ||
        (hcVersion != null && typeof hcVersion !== "string") ||
        typeof trpVersion !== "string" || typeof serviceName !== "string" ||
        !(serviceManager === "systemd" || serviceManager === "launchd" || serviceManager === "none"))
      throw Error("Invalid background service status.");
    return { installed, running, hcRunning, hcVersion, serviceManager, serviceName, trpVersion, host: hostname() };
  }

  async start(mode: "setup" | "select" | "restart", step: (current: LocalStep) => void): Promise<LocalFailure | undefined> {
    step(1);
    const before = await this.status();
    if (mode !== "setup" && !before.installed)
      return { ...localFailure("Set up the background service first."), notInstalled: true };
    if (!before.installed && before.running)
      return localFailure("Stop the existing local control plane before setting up the background service.");
    const missingHc: LocalFailure = {
      ok: false, missingHc: true, message: "Install herdr-core 0.1.22 or newer, then retry.",
      command: "command -v herdr-core && herdr-core --version",
    };
    if (!(await probeLocalHc(this.env)).supported) return missingHc;
    if (!before.installed) await this.run("install");
    else if (mode === "restart" || !before.running || !before.hcRunning) await this.run("restart");
    step(2);
    const deadline = performance.now() + this.readiness.timeoutMs;
    do {
      const status = await this.status();
      if (!status.installed || !status.running) return localFailure("The background service did not start.");
      if (status.hcRunning) return status.hcVersion != null && !supportedHc(status.hcVersion) ? missingHc : undefined;
      const remaining = deadline - performance.now();
      if (remaining <= 0) break;
      await delay(Math.min(this.readiness.intervalMs, remaining));
    } while (performance.now() < deadline);
    return localFailure("The background service started, but herdr-core is unavailable.");
  }

  async uninstall() {
    await this.run("uninstall");
  }
}
