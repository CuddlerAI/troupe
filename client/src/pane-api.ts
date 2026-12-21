import type { PaneAttach, StreamEvents } from "./ipc-types";
import type { Transport } from "./terminal-feed";
import type { PaneSource, PaneScreen, PaneTerminal } from "./terminal-pool";

export interface PaneApi {
  attach(request: PaneAttach, events: StreamEvents): Transport;
}

export function paneSource(api: PaneApi, screen: (terminal: PaneTerminal) => PaneScreen): PaneSource {
  return {
    screen,
    attach: ({ paneId, hcMachineId, hcTerminalId, label }, cols, rows, history, events) =>
      api.attach({ paneId, label, hcMachineId, hcTerminalId, cols, rows, history }, events),
  };
}
