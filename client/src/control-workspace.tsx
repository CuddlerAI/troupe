import { useCallback, useEffect, useState } from "react";
import { useStore } from "zustand";
import { useShallow } from "zustand/react/shallow";
import type { AppearanceApi } from "./appearance-api";
import type { BrowserPreferenceApi } from "./browser-preference-api";
import type { BrowserApi } from "./browser-api";
import { observeClientActivity } from "./client-activity";
import { ControlConnectionsContext } from "./connection-status";
import { ControlClient } from "./control-client";
import type { ControlApi, ControlState } from "./control-profiles";
import { browserStorage } from "./control-storage";
import type { ReadManagerTerminal } from "./conversation-flow";
import { persistConversationDrafts, unsentMessages } from "./conversation-drafts";
import type { DesktopUpdaterApi } from "./desktop-updater-api";
import type { DesktopFiles } from "./import-wizard";
import type { MachineApi } from "./machine-api";
import { paneSource, type PaneApi } from "./pane-api";
import type { ReadTerminal } from "./preparation-failure";
import { SessionWorkspace } from "./session-workspace";
import type { OpenPipe, PowerEvent } from "./stdio";
import { TerminalPool } from "./terminal-pool";
import type { Terminals } from "./terminal-view";
import type { WindowChrome } from "./window-chrome";
import { XtermScreen } from "./xterm-screen";

export interface DesktopBridge {
  appearance?: AppearanceApi;
  browserPreference?: BrowserPreferenceApi;
  updater?: DesktopUpdaterApi;
  onPower?(listener: (event: PowerEvent) => void): () => void;
  browser?: BrowserApi;
  open: OpenPipe;
  control: ControlApi;
  readPreparation: ReadTerminal;
  readManagerTerminal: ReadManagerTerminal;
  machines: MachineApi;
  panes: PaneApi;
  files: DesktopFiles;
  windowChrome?: WindowChrome;
}

interface WorkspaceProps {
  bridge: DesktopBridge;
  clientId: string;
  profiles: ControlState | null;
}

function WorkspaceBinding({ bridge, clientId, profiles, update }: WorkspaceProps & { update(next: ControlState): void }) {
  const [client] = useState(() => new ControlClient(bridge.open, clientId, 1500, profiles?.scope ?? "default"));
  const [storage] = useState(() => browserStorage(profiles?.scope ?? "default"));
  const [windowStorage] = useState(() => browserStorage());
  const [pools] = useState(() => {
    const source = paneSource(bridge.panes, terminal => new XtermScreen(terminal));
    function terminals(): Terminals {
      return { pool: new TerminalPool(source), storage,
        mount: (terminal, container, handlers) => (terminal.screen as XtermScreen).mount(container, handlers),
        focus: terminal => (terminal.screen as XtermScreen).focus() };
    }
    return { panes: terminals(), projectTerminals: terminals(), login: terminals(), manager: terminals() };
  });
  const { status, detail, diagnostic, controlHostName, snapshot, snapshotVersion, importLinksProblem } = useStore(client.store,
    useShallow(({ status, detail, diagnostic, controlHostName, snapshot, snapshotVersion, importLinksProblem }) =>
      ({ status, detail, diagnostic, controlHostName, snapshot, snapshotVersion, importLinksProblem })));
  const unsent = useStore(unsentMessages);
  useEffect(() => {
    if (status !== "connected" || snapshotVersion === 0) return;
    const active = new Set(snapshot.sessions.filter(session => session.phase !== "archived").map(session => session.id));
    const current = unsentMessages.getState();
    if (Object.keys(current).some(id => !active.has(id))) {
      unsentMessages.setState(Object.fromEntries(Object.entries(current).filter(([id]) => active.has(id))), true);
    }
  }, [snapshot.sessions, snapshotVersion, status]);
  useEffect(() => {
    const stopPersisting = persistConversationDrafts(storage);
    const unsubscribe = observeClientActivity(client, message => {
      if (typeof Notification !== "undefined" && Notification.permission === "granted")
        new Notification("Troupe", { body: message });
    });
    client.reconnectFresh();
    const stopPower = bridge.onPower?.(event => client.powerChanged(event));
    const close = () => {
      stopPower?.();
      stopPersisting();
      unsubscribe();
      client.stop();
      for (const terminals of Object.values(pools)) terminals.pool.keep(new Set());
      unsentMessages.setState({}, true);
    };
    window.addEventListener("pagehide", close, { once: true });
    return () => {
      window.removeEventListener("pagehide", close);
      close();
    };
  }, [bridge, client, pools, storage]);
  const onEditing = useCallback((editing: boolean) => client.setEditing(editing), [client]);
  const onRetry = useCallback(() => client.retryNow(), [client]);
  function onChanged(next: ControlState) {
    if (next.scope !== profiles?.scope) client.stop();
    else if (client.store.getState().status !== "connected") client.retryNow();
    update(next);
  }
  return <ControlConnectionsContext.Provider value={profiles && { api: bridge.control, state: profiles, controlHostName,
    diagnostic, onRetry, onEditing, onChanged }}>
    <SessionWorkspace client={client} status={status} detail={detail} snapshot={snapshot}
      unsentMessages={unsent} importLinksProblem={importLinksProblem}
      savedSessionId={storage.getItem("troupe.selectedSession")} storage={storage}
      windowChrome={bridge.windowChrome} windowStorage={windowStorage} updater={bridge.updater}
      readTerminal={bridge.readPreparation} readManagerTerminal={bridge.readManagerTerminal}
      terminals={pools.panes} projectTerminals={pools.projectTerminals} managerTerminals={pools.manager}
      desktop={{ machines: bridge.machines, files: bridge.files, loginTerminals: pools.login }} />
  </ControlConnectionsContext.Provider>;
}

export function ControlWorkspace({ bridge, clientId, profiles: initial }: WorkspaceProps) {
  const [profiles, update] = useState(initial);
  return <WorkspaceBinding key={profiles?.scope ?? "default"} bridge={bridge} clientId={clientId} profiles={profiles} update={update} />;
}
