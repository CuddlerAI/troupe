import { page } from "./dom";
import assert from "node:assert/strict";
import type { TestContext } from "node:test";
import { act, useSyncExternalStore } from "react";
import { createRoot } from "react-dom/client";
import { ControlClient } from "../src/control-client";
import { SettingsView } from "../src/settings-view";
import type { FakeControl } from "./fake-control";

export async function mountTemplates(t: TestContext, control: FakeControl) {
  const client = new ControlClient(control.open, "desk", 5);
  client.start();
  await control.until(() => client.store.getState().status === "connected");
  const view = document.body.appendChild(document.createElement("div"));
  const root = createRoot(view);
  t.after(() => act(() => { root.unmount(); client.stop(); view.remove(); }));
  function Templates() {
    const { snapshot, importLinksProblem } = useSyncExternalStore(client.store.subscribe, client.store.getState);
    return <SettingsView client={client} snapshot={snapshot} tab="templates" verifications={{}} roleDefaultModels={{}}
      onVerified={() => {}} onRoleDefaultModelChange={() => {}} onUseTemplate={() => {}} onNotify={() => {}} importLinksProblem={importLinksProblem} />;
  }
  await act(async () => root.render(<Templates />));
  return view;
}

export function button(root: Element, name: string) {
  const buttons = [...root.querySelectorAll("button")].filter(item => (item.getAttribute("aria-label") ?? item.textContent?.trim()) === name);
  assert.equal(buttons.length, 1, `Expected one "${name}" button`);
  return buttons[0];
}

export async function click(element: HTMLElement) {
  await act(async () => element.click());
}

export async function openTemplateDetails(root: Element, kind: "team" | "role", name: string) {
  await click(button(root, `View ${kind} ${name}`));
  const dialog = root.querySelector<HTMLDialogElement>('[role="dialog"], dialog');
  assert.ok(dialog, `Expected details for ${kind} ${name}`);
  return dialog;
}

export async function fill(element: Element, value: string) {
  await act(async () => {
    Object.getOwnPropertyDescriptor(Object.getPrototypeOf(element), "value")!.set!.call(element, value);
    element.dispatchEvent(new page.Event(element.tagName === "SELECT" ? "change" : "input", { bubbles: true }) as never);
  });
}
