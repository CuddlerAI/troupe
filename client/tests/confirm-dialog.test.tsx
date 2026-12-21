import "./dom";
import assert from "node:assert/strict";
import test, { type TestContext } from "node:test";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { useConfirmDialog, type ConfirmAction } from "../src/confirm-dialog";
import { OverlayGuardContext } from "../src/overlay-guard";
import { answerConfirmation, confirmationDialog } from "./confirm-dialog";

async function mount(t: TestContext, run: (confirm: ConfirmAction) => void) {
  let overlays = 0;
  const guard = { acquire() { overlays++; return () => { overlays--; }; } };
  function Example() {
    const { confirm, dialog } = useConfirmDialog();
    return <><button type="button" onClick={() => run(confirm)}>Open</button>{dialog}</>;
  }
  const host = document.body.appendChild(document.createElement("div"));
  const root = createRoot(host);
  t.after(() => act(() => { root.unmount(); host.remove(); }));
  await act(async () => root.render(<OverlayGuardContext.Provider value={guard}><Example /></OverlayGuardContext.Provider>));
  const open = () => act(async () => host.querySelector("button")!.click());
  return { open, count: () => overlays };
}

const options = { title: "Delete draft", message: "This permanently deletes your draft.", confirmLabel: "Delete", danger: true };

test("confirmation is modal, focuses Cancel and releases the browser overlay after Escape, cancel or confirmation", async t => {
  let calls = 0;
  const { open, count } = await mount(t, confirm => confirm(options, () => { calls++; }));
  await open();
  const dialog = confirmationDialog();
  assert.equal(dialog.parentElement, document.body);
  assert.equal(dialog.getAttribute("aria-label"), options.title);
  assert.equal(document.activeElement?.textContent, "Cancel");
  assert.ok(dialog.querySelector("button.btn-danger"));
  assert.equal(count(), 1);
  await act(async () => document.activeElement!.dispatchEvent(new window.KeyboardEvent("keydown", {
    key: "Escape", bubbles: true, cancelable: true,
  })));
  assert.equal(dialog.isConnected, false);
  assert.equal(count(), 0);
  await open();
  await act(async () => confirmationDialog().dispatchEvent(new window.Event("cancel", { cancelable: true })));
  assert.equal(count(), 0);
  await open();
  await answerConfirmation(false);
  assert.equal(calls, 0);
  await open();
  await answerConfirmation(true);
  assert.equal(calls, 1);
  assert.equal(count(), 0);
});

test("pending confirmations cannot be canceled or submitted twice and failed actions can be retried", async t => {
  let calls = 0;
  let reject!: (error: Error) => void;
  const { open, count } = await mount(t, confirm => confirm(options, async () => {
    calls++;
    if (calls === 1) await new Promise<void>((_, fail) => { reject = fail; });
  }));
  await open();
  const dialog = confirmationDialog();
  const submit = dialog.querySelector<HTMLButtonElement>(".btn-danger")!;
  await act(async () => { submit.click(); submit.click(); });
  assert.equal(calls, 1);
  assert.equal(document.activeElement, dialog, "Focus the dialog before disabling the buttons of a pending confirmation.");
  assert.ok([...dialog.querySelectorAll("button")].every(button => button.disabled));
  await act(async () => dialog.dispatchEvent(new window.Event("cancel", { cancelable: true })));
  assert.equal(count(), 1);
  await act(async () => reject(new Error("Draft is busy.")));
  assert.equal(dialog.querySelector('[role="alert"]')?.textContent, "Draft is busy.");
  await answerConfirmation(true);
  assert.equal(calls, 2);
  assert.equal(count(), 0);
});
