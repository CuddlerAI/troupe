import "./dom";
import assert from "node:assert/strict";
import test from "node:test";
import { act } from "react";
import { isComposerTypingKey } from "../src/composer-focus";
import { unsentMessages } from "../src/conversation-drafts";
import { sessionScenario } from "./session-scenario";
import { openWorkspace, press } from "./workspace-dom";

test("type to focus accepts printable keys and preserves composition, shortcuts and scrolling", () => {
  const plain = { key: "a", altKey: false, metaKey: false, ctrlKey: false, isComposing: false, keyCode: 0, defaultPrevented: false };
  for (const key of ["A", "9", ".", "é", "🙂"]) assert.equal(isComposerTypingKey({ ...plain, key }), true, key);
  for (const key of [" ", "\t", "\u0000", "ArrowUp", "Enter", "Tab", "Escape", "PageDown", "F12", "Dead", "Process"]) {
    assert.equal(isComposerTypingKey({ ...plain, key }), false, key);
  }
  for (const override of [{ altKey: true }, { metaKey: true }, { ctrlKey: true }, { isComposing: true }, { keyCode: 229 }, { defaultPrevented: true }]) {
    assert.equal(isComposerTypingKey({ ...plain, ...override }), false);
  }
});

async function type(target: EventTarget, key = "x") {
  const event = new window.KeyboardEvent("keydown", { key, cancelable: true, bubbles: true });
  await act(async () => { target.dispatchEvent(event); });
  return event.defaultPrevented;
}

test("document typing appends one character at the end and leaves editable or interactive targets alone", async t => {
  const task = sessionScenario();
  task.start();
  const { view } = await openWorkspace(t, task.control);
  t.after(() => unsentMessages.setState({}, true));
  const input = view.querySelector<HTMLTextAreaElement>("[data-manager-input]")!;
  input.value = "Draft";
  await act(async () => input.setSelectionRange(1, 2));
  assert.ok(await type(document.body));
  assert.equal(document.activeElement, input);
  assert.equal(unsentMessages.getState()[input.dataset.managerInput!].text, "Draftx");
  assert.equal(await type(input), false);

  await act(async () => input.blur());
  const host = view.appendChild(document.createElement("div"));
  for (const html of [
    "<input>", "<textarea></textarea>", "<select></select>", "<div contenteditable><span></span></div>",
    '<div role="textbox"></div>', "<button><b></b></button>", '<a href="#"><span></span></a>', "<summary></summary>",
    ...["button", "menuitem", "option", "tab"].map(role => '<div role="' + role + '"><span></span></div>'),
    '<div class="xterm"><span></span></div>', '<section class="browser-split"><div></div></section>',
  ]) {
    host.innerHTML = html;
    assert.equal(await type(host.querySelector(":empty")!), false, html);
  }
  assert.notEqual(document.activeElement, input);
  for (const attribute of ["readonly", "disabled"]) {
    input.setAttribute(attribute, "");
    assert.equal(await type(document.body), false, attribute);
    input.removeAttribute(attribute);
  }
});

test("typing outside the controls of open overlays and settings keeps the composer unfocused", async t => {
  const task = sessionScenario();
  task.start();
  const { view } = await openWorkspace(t, task.control);
  const dialog = view.appendChild(document.createElement("dialog"));
  dialog.showModal();
  assert.equal(await type(document.body), false);
  dialog.close();
  await press(view, "New task in Troupe");
  assert.ok(view.querySelector('[role="dialog"]'));
  assert.equal(await type(document.body), false);
  await type(document.body, "Escape");
  await press(view, /Settings/);
  assert.equal(await type(document.body), false);
});

test("the Role configuration drawer blocks document typing while open and releases focus on close", async t => {
  const task = sessionScenario();
  task.start();
  const { view } = await openWorkspace(t, task.control);
  t.after(() => unsentMessages.setState({}, true));
  await press(view, "Toggle Workspace team");
  await press(view, "On call (1)");
  await press(view, "RD frontend");
  const shell = view.querySelector<HTMLElement>(".shell")!;
  const input = view.querySelector<HTMLTextAreaElement>("[data-manager-input]")!;
  assert.equal(shell.dataset.overlayCount, "0");
  await press(view, "Role config");
  const drawer = view.querySelector('[aria-label="Role configuration"]');
  assert.ok(drawer);
  assert.equal(shell.dataset.overlayCount, "1", "Register the Role drawer with useOverlayPresence while it is mounted.");
  assert.equal(await type(drawer.querySelector("h3")!), false);
  assert.equal(await type(document.body), false);
  assert.notEqual(document.activeElement, input);
  await press(drawer, "Close role config");
  assert.equal(shell.dataset.overlayCount, "0", "Release the overlay guard when the Role drawer closes.");
  assert.ok(await type(document.body));
  assert.equal(document.activeElement, input);
});
