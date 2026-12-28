import { spawn } from "node:child_process";
import { accessSync, constants, statSync } from "node:fs";
import { homedir } from "node:os";
import { isAbsolute, join } from "node:path";
import { isDirectLocal, sshVerificationCommand, type ControlDiagnosticKind, type ControlTarget } from "./control-profiles";
import { isTrpTarget, sshCommand } from "./machine-api";
import { remoteHcEnvironment } from "./hc-session";
import type { OpenPipe } from "./stdio";

export const sshAuthFailure = /Permission denied \((?:publickey|password|keyboard-interactive|hostbased|gssapi-with-mic|none)(?:,[\w@.-]+)*\)|Too many authentication failures|No supported authentication methods|Permission denied, please try again|^[^\s:]+@[^\s:]+: Permission denied\.?$/im;

export function sshAuthenticationHint(profile?: ControlTarget | null) {
  const verify = profile && profile.kind !== "local" && sshVerificationCommand(profile, "batch");
  return "Configure an SSH key for the target machine." + (verify ? " Verify passwordless login with: " + verify : "");
}

type Command = [string, ...string[]];

export function localControlTrp(env: NodeJS.ProcessEnv, bundled?: string) {
  const home = env.HOME || homedir();
  const data = env.TROUPE_DATA_DIR ?? join(env.XDG_DATA_HOME ?? join(home, ".local/share"), "troupe");
  for (const candidate of [join(data, "bin/trp"), join(home, ".local/bin/trp")]) {
    if (!isAbsolute(candidate)) continue;
    try {
      accessSync(candidate, constants.X_OK);
      if (statSync(candidate).isFile()) return candidate;
    } catch {
      continue;
    }
  }
  return bundled ?? (process.resourcesPath ? join(process.resourcesPath, "trp") : "trp");
}

export function controlCommand(env: NodeJS.ProcessEnv, active?: ControlTarget, bundled?: string): Command {
  if (env.TROUPE_CONTROL_COMMAND) {
    const command: unknown = JSON.parse(env.TROUPE_CONTROL_COMMAND);
    if (!Array.isArray(command) || !command[0] || !command.every(arg => typeof arg === "string"))
      throw Error("TROUPE_CONTROL_COMMAND must be a JSON array containing program and arguments");
    return command as Command;
  }
  if (isDirectLocal(env, active)) return [localControlTrp(env, bundled), "control", "connect"];
  return [...sshCommand(env, active), "trp", "control", "connect"];
}

export function isLocalControlCommand(command: readonly string[]) {
  return command.length === 3 && command[0] === "trp" && command[1] === "control" && command[2] === "connect";
}

function controlBinaryCommand(action: string, args: string[], env: NodeJS.ProcessEnv, active?: ControlTarget): Command {
  if (isDirectLocal(env, active)) return ["sh", "-c", 'trp="$0"; ' + action, localControlTrp(env), ...args];
  const script = [
    'trp="${TROUPE_DATA_DIR:-${XDG_DATA_HOME:-$HOME/.local/share}/troupe}/bin/trp"',
    '[ -x "$trp" ] || trp=trp',
    action,
  ].join("; ");
  if (env.TROUPE_CONTROL_COMMAND && isLocalControlCommand(controlCommand(env))) return ["sh", "-c", script, "trp", ...args];
  return [...sshCommand(env, active), "sh", "-c", "'" + script + "'", "trp", ...args];
}

export function binaryCommand(target: string, env: NodeJS.ProcessEnv, active?: ControlTarget): Command {
  if (!isTrpTarget(target)) throw Error("Unsupported binary target");
  return controlBinaryCommand('exec "$trp" machine binary "$1"', [target], env, active);
}

export function cacheBinaryCommand(target: string, digest: string, version: string, env: NodeJS.ProcessEnv, active?: ControlTarget): Command {
  if (!isTrpTarget(target) || !/^[a-f0-9]{64}$/.test(digest) || !/^[a-zA-Z0-9.+-]+$/.test(version))
    throw Error("Invalid binary cache arguments");
  return controlBinaryCommand('test "$("$trp" --version)" = "trp $3" || exit 72; exec "$trp" machine cache-binary "$1" "$2"',
    [target, digest, version], env, active);
}

export function controlHcCommand(env: NodeJS.ProcessEnv, active?: ControlTarget): Command | undefined {
  if (env.TROUPE_CONTROL_COMMAND) return undefined;
  if (isDirectLocal(env, active)) return ["herdr-core", "connect"];
  const script = [remoteHcEnvironment, 'hc=$(command -v herdr-core) || hc="$HOME/.local/bin/herdr-core"', 'exec "$hc" connect'].join("; ");
  return [...sshCommand(env, active), "sh", "-c", `'${script}'`];
}

function classify(stderr: string): ControlDiagnosticKind {
  if (/REMOTE HOST IDENTIFICATION HAS CHANGED|host key for .* has changed/i.test(stderr)) return "hostKeyChanged";
  if (/Tailscale SSH requires an additional check|To authenticate, visit:\s*https:\/\/login\.tailscale\.com\//i.test(stderr)) return "tailscaleAuthCheck";
  if (/host key verification failed/i.test(stderr)) return "hostKeyUnknown";
  if (sshAuthFailure.test(stderr)) return "authFailed";
  if (/trp: connect to trp control: (?:connection refused|no such file or directory)/i.test(stderr)) return "controlNotRunning";
  if (/could not resolve hostname|connection (?:timed out|refused)|operation timed out|no route to host|network is unreachable/i.test(stderr)) return "unreachable";
  if (/trp: (?:command )?not found|command not found: trp|trp: no such file or directory/i.test(stderr)) return "remoteMissingTrp";
  if (/contract (?:version )?mismatch/i.test(stderr)) return "contractMismatch";
  return "other";
}

export function processPipe([program, ...args]: Command, peer = "Control plane", env?: NodeJS.ProcessEnv, profile?: ControlTarget): OpenPipe {
  return (data, ended) => {
    const child = spawn(program, args, { stdio: "pipe", shell: false, env });
    let closed = false;
    let stdoutSeen = false;
    let diagnostic = "";
    let kind: ControlDiagnosticKind = "other";
    let killTimer: NodeJS.Timeout | undefined;
    function reap() {
      if (child.exitCode !== null || child.signalCode !== null || killTimer) return;
      child.kill();
      killTimer = setTimeout(() => child.kill("SIGKILL"), 500).unref();
    }
    child.once("exit", () => clearTimeout(killTimer));
    const finish = (reason: string) => {
      if (closed) return;
      closed = true;
      const hints = {
        hostKeyChanged: "The SSH host key changed. Verify the fingerprint with the administrator before updating known_hosts.",
        hostKeyUnknown: "Verify the host fingerprint and accept it during interactive sign-in.",
        tailscaleAuthCheck: "Tailscale SSH needs verification. Choose Sign in interactively to verify in your browser, or ask your administrator to change the SSH rule from check to accept.",
        authFailed: sshAuthenticationHint(profile),
        controlNotRunning: "The control plane is not listening. Start trp control on that machine and retry.",
        unreachable: "The control plane is unreachable. Check its address, network and SSH port.",
        remoteMissingTrp: "Install trp on the control plane and make it available on the SSH PATH.",
        contractMismatch: "The contract versions differ. Update the desktop client or the control plane.",
        other: reason,
      };
      if (kind === "authFailed") console.error(hints[kind]);
      ended(hints[kind], kind);
    };
    function receive(bytes: Uint8Array) {
      stdoutSeen = true;
      data(bytes);
    }
    child.stderr.setEncoding("utf8").on("data", (chunk: string) => {
      const full = diagnostic + chunk;
      const detected = classify(full);
      if (kind !== "hostKeyChanged" && detected !== "other") kind = detected;
      diagnostic = full.slice(-512);
      if (!stdoutSeen && profile && profile.kind !== "local" && kind === "tailscaleAuthCheck") {
        child.stdout.off("data", receive);
        finish("Tailscale SSH verification required");
        reap();
      }
    });
    child.stdout.on("data", receive);
    child.stdout.once("end", () => {
      setImmediate(() => {
        finish(`${peer} closed stdout`);
        reap();
      });
    });
    child.once("error", () => finish(`Failed to start ${peer} connection`));
    child.once("close", (code, signal) => finish(`${peer} connection exited (${signal ?? code})`));
    child.stdin.on("error", reap);
    return {
      write: (bytes, written) => { if (!closed) child.stdin.write(bytes, written); },
      close: () => {
        closed = true;
        child.stdout.off("data", receive);
        child.stdin.end();
        reap();
      },
    };
  };
}
