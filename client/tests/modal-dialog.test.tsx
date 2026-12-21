import "./dom";
import assert from "node:assert/strict";
import test, { type TestContext } from "node:test";
import { act, useState } from "react";
import { createRoot } from "react-dom/client";
import { getTopModalDialog, ModalDialog, subscribeModalDialogs } from "../src/modal-dialog";
import { ModelCombobox } from "../src/model-spec";
import { OverlayGuardContext } from "../src/overlay-guard";

function container(t: TestContext) {
  const host = document.body.appendChild(document.createElement("div"));
  const root = createRoot(host);
  t.after(() => act(() => { root.unmount(); host.remove(); }));
  return { host, root };
}

test("stacked dialogs use native modal focus containment, consume one Escape and restore each trigger", async t => {
  const changes: (HTMLDialogElement | null)[] = [];
  t.after(subscribeModalDialogs(() => changes.push(getTopModalDialog())));
  const showModal = t.mock.method(window.HTMLDialogElement.prototype, "showModal");
  let overlays = 0;
  const guard = { acquire() { overlays++; return () => { overlays--; }; } };
  function Example() {
    const [outer, setOuter] = useState(false);
    const [inner, setInner] = useState(false);
    return <>
      <button onClick={() => setOuter(true)}>Open settings</button>
      {outer && <ModalDialog aria-label="Settings" onDismiss={() => setOuter(false)} initialFocus="button">
        <button onClick={() => setInner(true)}>Open details</button>
        {inner && <ModalDialog aria-label="Details" onDismiss={() => setInner(false)} initialFocus="button">
          <button onClick={() => setInner(false)}>Done</button>
        </ModalDialog>}
      </ModalDialog>}
    </>;
  }
  const { host, root } = container(t);
  await act(async () => root.render(<OverlayGuardContext.Provider value={guard}><Example /></OverlayGuardContext.Provider>));
  const launcher = host.querySelector("button")!;
  launcher.focus();
  await act(async () => launcher.click());
  const outer = host.querySelector<HTMLDialogElement>('dialog[aria-label="Settings"]')!;
  const details = outer.querySelector("button")!;
  assert.equal(document.activeElement, details);
  await act(async () => details.click());
  const inner = outer.querySelector<HTMLDialogElement>('dialog[aria-label="Details"]')!;
  assert.equal(showModal.mock.callCount(), 2);
  assert.ok(inner.open && outer.open);
  assert.equal(overlays, 2);
  assert.equal(document.activeElement, inner.querySelector("button"));
  await act(async () => inner.dispatchEvent(new window.Event("cancel", { cancelable: true })));
  assert.equal(inner.isConnected, false);
  assert.ok(outer.open);
  assert.equal(overlays, 1);
  assert.equal(document.activeElement, details);
  await act(async () => details.dispatchEvent(new window.KeyboardEvent("keydown", {
    key: "Escape", bubbles: true, cancelable: true,
  })));
  assert.equal(outer.isConnected, false);
  assert.equal(overlays, 0);
  assert.equal(document.activeElement, launcher);
  assert.deepEqual(changes, [outer, inner, outer, null]);
});

test("changing initialFocus keeps the same open dialog and its original trigger", async t => {
  const { host, root } = container(t);
  const changes = t.mock.fn();
  t.after(subscribeModalDialogs(changes));
  const render = (selector?: string) => act(async () => root.render(<>
    <button>Launch</button>
    {selector && <ModalDialog aria-label="Details" initialFocus={selector} onDismiss={() => {}}>
      <input /><button>Save</button>
    </ModalDialog>}
  </>));
  await render();
  const trigger = host.querySelector("button")!;
  trigger.focus();
  await render("input");
  const dialog = host.querySelector("dialog")!;
  const field = dialog.querySelector("input")!;
  assert.equal(document.activeElement, field);
  await render("button");
  assert.equal(changes.mock.callCount(), 1, "Keep the dialog in the top layer when its initial focus selector changes");
  assert.equal(document.activeElement, field);
  await render();
  assert.equal(document.activeElement, trigger);
  assert.equal(changes.mock.callCount(), 2);
});

test("a selection drag, canceled press or open model list cannot dismiss a dialog from its backdrop", async t => {
  const { host, root } = container(t);
  const dismiss = t.mock.fn();
  await act(async () => root.render(<ModalDialog dismissOnBackdrop aria-label="New task" onDismiss={dismiss}>
    <input defaultValue="Unfinished draft" />
    <ModelCombobox value="local" onChange={() => {}} options={[{
      id: "local", machineId: null, machineName: "Local", cli: "codex", flags: [], flagsText: "", fullModel: "standard", model: "standard", tier: null, connection: "online",
    }]} />
  </ModalDialog>));
  const dialog = host.querySelector("dialog")!;
  const input = dialog.querySelector("input")!;
  t.mock.method(dialog, "getBoundingClientRect", () => new window.DOMRect(20, 20, 300, 200));
  const down = (target: Element, x: number) => act(async () => target.dispatchEvent(new window.PointerEvent("pointerdown", {
    bubbles: true, cancelable: true, button: 0, clientX: x, clientY: 100,
  })));
  const releaseOutside = () => act(async () => {
    dialog.dispatchEvent(new window.PointerEvent("pointerup", { bubbles: true, clientX: 5, clientY: 100 }));
    dialog.dispatchEvent(new window.MouseEvent("click", { bubbles: true, clientX: 5, clientY: 100 }));
  });
  await down(input, 50);
  await releaseOutside();
  assert.equal(dismiss.mock.callCount(), 0, "Keep the draft when selection ends on the backdrop");
  await down(dialog, 5);
  await act(async () => dialog.dispatchEvent(new window.PointerEvent("pointercancel", { bubbles: true })));
  await releaseOutside();
  assert.equal(dismiss.mock.callCount(), 0, "Ignore a canceled backdrop press");
  await act(async () => dialog.querySelector("button")!.click());
  assert.ok(dialog.querySelector('[role="listbox"]'));
  await down(dialog, 5);
  assert.equal(dialog.querySelector('[role="listbox"]'), null);
  await releaseOutside();
  assert.equal(dismiss.mock.callCount(), 0, "The first backdrop press closes only the model list");
  await down(dialog, 5);
  await releaseOutside();
  assert.equal(dismiss.mock.callCount(), 1);
});
