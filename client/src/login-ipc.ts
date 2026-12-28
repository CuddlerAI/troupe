import { LoginError } from "./login-error";
import type { WebContents } from "electron";
import { startLoginProcess } from "./login-process";

type LoginCommand = string[] | { args: string[]; env: NodeJS.ProcessEnv };

export function registerLogin<T>(view: WebContents, channel: string, command: (input: T) => LoginCommand | Promise<LoginCommand>, env = process.env) {
  let child: ReturnType<typeof startLoginProcess> | undefined;
  let owner: { id: number } | undefined;
  function close() {
    owner = undefined;
    const proc = child;
    child = undefined;
    if (!proc?.pid) return;
    const group = -proc.pid;
    try {
      process.kill(group, "SIGTERM");
      const timer = setTimeout(() => {
        try { process.kill(group, "SIGKILL"); } catch {}
      }, 500).unref();
      proc.once("exit", () => clearTimeout(timer));
    } catch {}
  }
  view.ipc.on(channel + ":login", async (event, id: number, input: T) => {
    if (event.senderFrame !== view.mainFrame || !Number.isSafeInteger(id) || id <= 0) return;
    close();
    const request = { id };
    owner = request;
    const output = (data: string) => { if (owner === request) view.send(channel + ":output", id, data); };
    const finish = (ok: boolean) => {
      if (owner !== request) return;
      owner = undefined;
      child = undefined;
      view.send(channel + ":end", id, ok);
    };
    try {
      const launch = await command(input);
      if (owner !== request) return;
      const proc = Array.isArray(launch) ? startLoginProcess(launch, env) : startLoginProcess(launch.args, launch.env);
      child = proc;
      proc.stdout.setEncoding("utf8").on("data", output);
      proc.stderr.setEncoding("utf8").on("data", output);
      proc.stdin.on("error", () => {});
      proc.once("error", () => finish(false));
      proc.once("close", code => finish(code === 0));
    } catch (error) {
      output(error instanceof LoginError ? error.message : "Unable to start the requested login terminal.");
      finish(false);
    }
  });
  view.ipc.on(channel + ":key", (event, id: number, data: string) => {
    if (event.senderFrame === view.mainFrame && owner?.id === id && typeof data === "string") child?.stdin.write(data);
  });
  view.ipc.on(channel + ":close", (event, id: number) => {
    if (event.senderFrame === view.mainFrame && owner?.id === id) close();
  });
  view.on("did-start-navigation", event => { if (event.isMainFrame && !event.isSameDocument) close(); });
  view.on("render-process-gone", close);
  view.once("destroyed", close);
  return close;
}
