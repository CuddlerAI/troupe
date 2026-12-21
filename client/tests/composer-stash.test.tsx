import "./dom";
import assert from "node:assert/strict";
import test from "node:test";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { useStore } from "zustand";
import { FakeControl } from "./fake-control";
import { ControlClient } from "../src/control-client";
import { ConversationInput, editMessage, unsentMessages } from "../src/conversation-input";
import { isStashShortcut, readStash, updateStash } from "../src/composer-stash";
import { controlStorage } from "../src/control-storage";

test("the stash keeps the latest 100 distinct texts within the control plane and uses the platform save shortcut", () => {
  const storage = controlStorage(window.localStorage, "stash-limit");
  storage.removeItem("troupe.promptStash");
  for (let i = 0; i <= 100; i++) updateStash(storage, undefined, "prompt " + i);
  updateStash(storage, undefined, "prompt 4");
  const entries = readStash(storage);
  assert.equal(entries.length, 100);
  assert.equal(entries[0].text, "prompt 4");
  assert.equal(entries[1].text, "prompt 100");
  assert.ok(!entries.some(entry => entry.text === "prompt 0"));
  assert.deepEqual(readStash(controlStorage(window.localStorage, "another-control")), []);
  for (const mac of [true, false]) {
    const shortcut = (init: KeyboardEventInit) => isStashShortcut(new window.KeyboardEvent("keydown", { key: "s", ...init }), mac);
    const modifiers = { metaKey: mac, ctrlKey: !mac };
    assert.ok(shortcut(modifiers));
    assert.ok(!shortcut({ metaKey: !mac, ctrlKey: mac }));
    assert.ok(!shortcut({ ...modifiers, shiftKey: true }));
  }
});

test("a malformed stash recovers on the next save and normalizes stored rows before applying the limit", () => {
  const storage = controlStorage(window.localStorage, "stash-recovery");
  const key = "troupe.promptStash";
  storage.setItem(key, "{broken");
  assert.deepEqual(readStash(storage), []);
  updateStash(storage, undefined, "recovered");
  assert.deepEqual(readStash(storage).map(entry => entry.text), ["recovered"]);
  const valid = Array.from({ length: 105 }, (_, savedAt) => ({ text: String(savedAt), savedAt }));
  const repeats = Array.from({ length: 110 }, (_, i) => ({ text: "repeat", savedAt: 200 + i }));
  storage.setItem(key, JSON.stringify([null, 1, [], {}, { text: true, savedAt: 5 },
    { text: "bad timestamp", savedAt: "500" }, { text: "   ", savedAt: 900 }, ...valid, ...repeats]));
  assert.deepEqual(readStash(storage), [{ text: "repeat", savedAt: 309 }, ...valid.reverse().slice(0, 99)]);
});

test("a failed stash read never overwrites existing prompts even when storage still accepts writes", () => {
  const values = new Map<string, string>();
  let denyRead = false;
  const underlying: Storage = {
    get length() { return values.size; },
    key: index => [...values.keys()][index] ?? null,
    getItem(key) {
      if (denyRead) throw new DOMException("Read denied", "SecurityError");
      return values.get(key) ?? null;
    },
    setItem(key, value) { values.set(key, value); },
    removeItem(key) { values.delete(key); },
    clear() { values.clear(); },
  };
  const storage = controlStorage(underlying, "read-denied");
  updateStash(storage, undefined, "existing");
  denyRead = true;
  assert.equal(storage.getItem("troupe.promptStash"), null);
  assert.throws(() => updateStash(storage, undefined, "keep in draft"), { name: "SecurityError" });
  denyRead = false;
  assert.deepEqual(readStash(storage).map(entry => entry.text), ["existing"]);
});

test("save, restore, choose and delete stashed prompts without sending or interrupting a reply", async t => {
  const storage = controlStorage(window.localStorage, "stash-ui");
  const control = new FakeControl();
  const client = new ControlClient(control.open, "stash");
  const host = document.body.appendChild(document.createElement("div"));
  const root = createRoot(host);
  let interruptions = 0;
  function Composer({ area = storage }: { area?: typeof storage }) {
    const unsent = useStore(unsentMessages, state => state.stash);
    return <ConversationInput client={client} sessionId="stash" status={{ canSend: true }} unsent={unsent}
      storage={area} replying onInterrupt={async () => { interruptions++; }} />;
  }
  t.after(() => act(() => { root.unmount(); host.remove(); unsentMessages.setState({}, true); }));
  await act(async () => root.render(<Composer />));
  const input = host.querySelector("textarea")!;
  const badge = () => host.querySelector<HTMLButtonElement>(".stash-badge");
  const menu = () => document.querySelector('[aria-label="Prompt stash"]');
  const key = async (name: string, init: KeyboardEventInit = {}) => {
    const event = new window.KeyboardEvent("keydown", { bubbles: true, cancelable: true, key: name, ...init });
    await act(async () => { input.dispatchEvent(event); });
    return event.defaultPrevented;
  };
  const save = () => key("s", /Mac/i.test(window.navigator.platform) ? { metaKey: true } : { ctrlKey: true });
  const edit = (text: string) => act(async () => editMessage("stash", text));
  await act(async () => input.focus());
  await edit("first");
  await key("s", { ctrlKey: true, isComposing: true });
  assert.equal(input.value, "first");
  assert.ok(await save());
  assert.equal(input.value, "");
  assert.equal(badge()?.textContent, "Stash (1)");
  await save();
  assert.equal(input.value, "first");
  assert.equal(badge(), null);
  await save();
  await edit("second");
  await save();
  assert.equal(badge()?.textContent, "Stash (2)");
  await save();
  assert.ok(menu());
  await key("Escape");
  assert.equal(menu(), null);
  assert.equal(interruptions, 0);
  assert.equal(document.activeElement, input);
  await act(async () => badge()!.click());
  await key("ArrowDown");
  assert.equal(menu()!.querySelector('[aria-selected="true"]')?.textContent, "first");
  await key("Enter");
  assert.equal(input.value, "first");
  await act(async () => badge()!.click());
  await act(async () => (menu()!.querySelector('[role="option"]') as HTMLElement).click());
  assert.equal(input.value, "second");
  assert.deepEqual(readStash(storage).map(item => item.text), ["first"]);
  await save();
  await save();
  await key("Delete");
  assert.equal(badge()?.textContent, "Stash (1)");
  await act(async () => menu()!.querySelector("button")!.click());
  assert.equal(menu(), null);
  assert.equal(badge(), null);
  await edit("keep on failure");
  t.mock.method(storage, "setItem", () => false);
  await save();
  assert.equal(input.value, "keep on failure");
  assert.match(host.querySelector('[role="alert"]')!.textContent!, /Could not save/);
  const other = controlStorage(window.localStorage, "stash-switched");
  updateStash(other, undefined, "other scope prompt");
  await act(async () => root.render(<Composer area={other} />));
  assert.equal(host.querySelector('[role="alert"]'), null);
  assert.equal(badge()?.textContent, "Stash (1)");
  await act(async () => badge()!.click());
  assert.equal(menu()?.querySelector('[role="option"]')?.textContent, "other scope prompt");
  await act(async () => root.render(<Composer />));
  assert.equal(menu(), null);
  assert.equal(badge(), null);
  assert.equal(interruptions, 0);
  assert.equal(control.requests.filter(item => item.method === "conversation.send").length, 0);
});
