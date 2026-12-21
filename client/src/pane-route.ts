import type { HcRoute } from "./hc-link";

export interface PaneRoute { via: "local" | "control"; terminal: string }

export function paneRoute(
  hcTerminalId: string,
  hcMachineId: string | null,
  local?: { core?: string; routes: HcRoute[] },
): PaneRoute {
  const terminal = hcTerminalId.slice(hcTerminalId.lastIndexOf("/") + 1);
  if (local && hcMachineId) {
    if (local.core === hcMachineId) return { via: "local", terminal };
    const route = local.routes.find(item => item.id === hcMachineId && item.state === "connected");
    if (route) return { via: "local", terminal: `${route.name}/${terminal}` };
  }
  return { via: "control", terminal: hcTerminalId };
}
