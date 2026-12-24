import "./dom";
import assert from "node:assert/strict";
import type { TestContext } from "node:test";
import { act, useSyncExternalStore } from "react";
import { createRoot } from "react-dom/client";
import { ControlClient } from "../src/control-client";
import type { WorkspaceStorage } from "../src/control-storage";
import type { DesktopUpdaterApi } from "../src/desktop-updater-api";
import type { DesktopFiles } from "../src/import-wizard";
import type { MachineApi } from "../src/machine-api";
import { SessionWorkspace } from "../src/session-workspace";
import type { Terminals } from "../src/terminal-view";
import type { WindowChrome } from "../src/window-chrome";
import type { FakeControl } from "./fake-control";

export async function openWorkspace(t: TestContext, control: FakeControl, terminals?: Terminals, selected?: string,
  windowOptions: {
    projectTerminals?: Terminals;
    windowChrome?: WindowChrome;
    windowStorage?: WorkspaceStorage;
    storage?: WorkspaceStorage;
    updater?: DesktopUpdaterApi;
    desktop?: { machines: MachineApi; files: DesktopFiles; loginTerminals: Terminals };
  } = {}) {
  const client = new ControlClient(control.open, "desk", 120_000);
  const view = document.body.appendChild(document.createElement("div"));
  const root = createRoot(view);
  function Workspace() {
    const state = useSyncExternalStore(client.store.subscribe, client.store.getState);
    return <SessionWorkspace client={client} {...state} initialSessionId={selected} terminals={terminals} {...windowOptions}
      unsentMessages={{}} readTerminal={async () => ""} readManagerTerminal={async () => ""} />;
  }
  t.after(() => act(() => { root.unmount(); client.stop(); view.remove(); }));
  await act(async () => root.render(<Workspace />));
  await act(async () => {
    client.start();
    await control.until(() => client.store.getState().status === "connected");
  });
  return { view, client };
}

export function button(root: Element, label: string | RegExp) {
  const match = [...root.querySelectorAll("button")].find(item =>
    label instanceof RegExp ? label.test(item.textContent!) : [item.getAttribute("aria-label"), item.textContent?.trim()].includes(label));
  assert.ok(match, `Expected a button matching ${label}`);
  return match;
}

export async function press(root: Element, label: string | RegExp) {
  await act(async () => button(root, label).click());
}
