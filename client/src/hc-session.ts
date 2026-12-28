import { homedir } from "node:os";

export function desktopHcEnv(env: NodeJS.ProcessEnv) {
  const session = env.TROUPE_HC_SESSION || env.HC_SESSION || "troupe";
  const childEnv: NodeJS.ProcessEnv & { HC_SESSION: string } = {
    ...env,
    HC_SESSION: session,
    PATH: `${env.HOME || homedir()}/.local/bin:${env.PATH ?? "/usr/bin:/bin"}`,
  };
  if (env.TROUPE_HC_SESSION && env.HC_SESSION !== session) delete childEnv.HC_SOCKET;
  return childEnv;
}

export function localControlEnv(env: NodeJS.ProcessEnv): NodeJS.ProcessEnv {
  const child = desktopHcEnv({ ...env, TROUPE_HC_SESSION: env.TROUPE_HC_SESSION || "troupe" });
  child.PATH += ":/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin";
  return child;
}

export const remoteHcEnvironment = [
  'if [ -n "$TROUPE_HC_SESSION" ] && [ "$TROUPE_HC_SESSION" != "$HC_SESSION" ]; then unset HC_SOCKET; fi',
  'export HC_SESSION="${TROUPE_HC_SESSION:-${HC_SESSION:-troupe}}"',
].join("; ");
