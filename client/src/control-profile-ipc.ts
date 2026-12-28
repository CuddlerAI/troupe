import type { WebContents } from "electron";
import { ControlProfiles, readLocalSshHosts } from "./control-profiles-main";
import { localFailure, type LocalControl } from "./local-control-main";
import type { ControlState, LocalResult, LocalStep } from "./control-profiles";
import { readTailscaleStatus } from "./tailscale-main";

export function profileIpc(view: WebContents, profiles: ControlProfiles, reset: () => void, local: LocalControl) {
  let pending = false;
  function writable() {
    profiles.requireWritable();
    if (pending) throw Error("A local service operation is already in progress.");
  }
  async function operation(action: "setup" | "select" | "restart" | "uninstall" | "hc", id?: number): Promise<LocalResult> {
    writable();
    const frame = view.mainFrame;
    const progress = (step: LocalStep) => {
      if (id !== undefined && view.mainFrame === frame) frame.send("control:localStep", id, step);
    };
    pending = true;
    try {
      if (action === "hc") await local.installHc();
      else if (action === "uninstall") await local.uninstall();
      else {
        const failure = await local.start(action, progress);
        if (failure) return failure;
        if (action !== "restart") {
          if (view.mainFrame !== frame) return localFailure("The connection window changed.");
          progress(3);
          return { ok: true, state: mutate(() => profiles.selectLocal()) };
        }
      }
      return { ok: true, state: profiles.getState() };
    } catch (err) {
      return localFailure(action !== "hc" && err instanceof Error ? err.message : "Could not install herdr-core. Check your network and retry.");
    } finally {
      pending = false;
    }
  }
  let tailscaleRequest: ReturnType<typeof readTailscaleStatus> | undefined;
  function handle(channel: string, fn: (...args: unknown[]) => unknown) {
    view.ipc.handle(channel, (event, ...args) => {
      if (event.senderFrame !== view.mainFrame) throw Error("Only main frame requests are accepted");
      return fn(...args);
    });
  }
  function edit(change: () => ControlState) {
    writable();
    return mutate(change);
  }
  function mutate(change: () => ControlState) {
    const before = profiles.getState();
    const next = change();
    if (before.scope !== next.scope) reset();
    return next;
  }
  handle("control:getLocalStatus", () => local.status());
  handle("control:setupLocalControl", id => {
    if (typeof id !== "number" || !Number.isSafeInteger(id)) throw Error("Invalid setup request");
    return operation("setup", id);
  });
  handle("control:selectLocal", () => operation("select"));
  handle("control:restartLocalControl", () => operation("restart"));
  handle("control:uninstallLocalControl", () => operation("uninstall"));
  handle("control:installLocalHc", () => operation("hc"));
  handle("control:getState", () => profiles.getState());
  handle("control:listLocalSshHosts", () => readLocalSshHosts());
  handle("control:listTailscalePeers", () => {
    tailscaleRequest ??= readTailscaleStatus().finally(() => { tailscaleRequest = undefined; });
    return tailscaleRequest;
  });
  handle("control:saveProfile", input => edit(() => profiles.saveProfile(input)));
  handle("control:deleteProfile", id => edit(() => profiles.deleteProfile(id)));
  handle("control:selectProfile", id => edit(() => profiles.selectProfile(id)));
}
