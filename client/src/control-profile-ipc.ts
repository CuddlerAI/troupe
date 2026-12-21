import type { WebContents } from "electron";
import { ControlProfiles, readLocalSshHosts } from "./control-profiles-main";
import type { ControlState } from "./control-profiles";
import { readTailscaleStatus } from "./tailscale-main";

export function profileIpc(view: WebContents, profiles: ControlProfiles, reset: () => void) {
  let tailscaleRequest: ReturnType<typeof readTailscaleStatus> | undefined;
  function handle(channel: string, fn: (...args: unknown[]) => unknown) {
    view.ipc.handle(channel, (event, ...args) => {
      if (event.senderFrame !== view.mainFrame) throw Error("Only main frame requests are accepted");
      return fn(...args);
    });
  }
  function mutate(change: () => ControlState) {
    const before = profiles.getState();
    const next = change();
    if (before.scope !== next.scope) reset();
    return next;
  }
  handle("control:getState", () => profiles.getState());
  handle("control:listLocalSshHosts", () => readLocalSshHosts());
  handle("control:listTailscalePeers", () => {
    tailscaleRequest ??= readTailscaleStatus().finally(() => { tailscaleRequest = undefined; });
    return tailscaleRequest;
  });
  handle("control:saveProfile", input => mutate(() => profiles.saveProfile(input)));
  handle("control:deleteProfile", id => mutate(() => profiles.deleteProfile(id)));
  handle("control:selectProfile", id => mutate(() => profiles.selectProfile(id)));
}
