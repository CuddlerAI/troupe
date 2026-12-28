import { LoginError } from "./login-error";
import { spawn } from "node:child_process";
import { buildControlSsh, canSignInInteractively, validateProfileInput, type ControlDiagnosticKind, type ControlTarget } from "./control-profiles";

export function controlLoginCommand(input: unknown, active: ControlTarget | null, diagnostic?: ControlDiagnosticKind) {
  if (!active || active.kind === "local" || !canSignInInteractively(diagnostic))
    throw new LoginError("Interactive sign-in is unavailable for this connection");
  const requested = buildControlSsh(validateProfileInput(input), "interactive");
  const current = buildControlSsh(active, "interactive");
  if (JSON.stringify(requested) !== JSON.stringify(current)) throw new LoginError("The control plane changed. Retry the connection.");
  return [...current, "trp", "--version"];
}

export function startLoginProcess(command: string[], env: NodeJS.ProcessEnv) {
  const childEnv = { ...env, TERM: "xterm-256color", SHELL: "/bin/sh" };
  const options = { env: childEnv, stdio: "pipe", detached: true } as const;
  if (process.platform === "darwin") {
    return spawn("/bin/bash", ["-c", 'exec /usr/bin/script -q /dev/null "$@" < <(/bin/cat)', "troupe-login", ...command], options);
  }
  const quoted = command.map(arg => "'" + arg.replaceAll("'", "'\\''") + "'").join(" ");
  return spawn("/usr/bin/script", ["-q", "-e", "-E", "never", "-c", "exec " + quoted, "/dev/null"], options);
}
