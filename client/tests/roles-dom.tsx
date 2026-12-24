import { button, click } from "./dom";
import assert from "node:assert/strict";
import type { TestContext } from "node:test";
import { act, useState, useSyncExternalStore } from "react";
import { createRoot } from "react-dom/client";
import { ControlClient } from "../src/control-client";
import { SettingsView } from "../src/settings-view";
import type { Notify } from "../src/toast-stack";
import type { FakeControl } from "./fake-control";

export interface MountRolesOptions {
  initialRoleId?: string;
  roleDefaultModels?: Record<string, string>;
  onRoleDefaultModelChange?(roleId: string, profileId: string): void;
  onOpenProjectTeam?(projectId: string, roleId: string): void;
  onNotify?: Notify;
}

export async function mountRoles(t: TestContext, control: FakeControl, options: MountRolesOptions = {}) {
  const client = new ControlClient(control.open, "desk", 5);
  client.start();
  await control.until(() => client.store.getState().status === "connected");
  const view = document.body.appendChild(document.createElement("div"));
  const root = createRoot(view);
  t.after(() => act(() => { root.unmount(); client.stop(); view.remove(); }));
  function Roles() {
    const { snapshot, importLinksProblem } = useSyncExternalStore(client.store.subscribe, client.store.getState);
    const [defaults, setDefaults] = useState<Record<string, string>>(options.roleDefaultModels ?? {});
    return <SettingsView
      client={client}
      snapshot={snapshot}
      tab="roles"
      initialRoleId={options.initialRoleId}
      verifications={{}}
      roleDefaultModels={defaults}
      onVerified={() => {}}
      onRoleDefaultModelChange={(roleId, profileId) => {
        setDefaults(prev => ({ ...prev, [roleId]: profileId }));
        options.onRoleDefaultModelChange?.(roleId, profileId);
      }}
      onOpenProjectTeam={options.onOpenProjectTeam}
      onNotify={options.onNotify ?? (() => {})}
      importLinksProblem={importLinksProblem}
    />;
  }
  await act(async () => root.render(<Roles />));
  return view;
}

export async function openRoleDetails(root: Element, name: string) {
  await click(button(root, "Edit role " + name));
  const dialog = root.querySelector<HTMLDialogElement>('dialog[open], [role="dialog"]');
  assert.ok(dialog, "Expected dialog for role " + name);
  return dialog;
}
