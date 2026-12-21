import { page } from "./dom";
import assert from "node:assert/strict";
import test, { type TestContext } from "node:test";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { useStore } from "zustand";
import { ControlClient } from "../src/control-client";
import { blankDraft, unsentMessages } from "../src/conversation-drafts";
import { ConversationInput } from "../src/conversation-input";
import type { ConversationEntry, ConversationSuggestions } from "../src/generated/contract";
import { FakeControl } from "./fake-control";

const first = "session:editing";
const second = "session:other";
const multi = "first\nmiddle\nlast";
const catalog: ConversationSuggestions = {
  commands: [{ name: "compact", description: "" }],
  skills: [{ name: "review", description: "", source: "pack" }],
};

function history(sessionId: string, texts: string[]): ConversationEntry[] {
  return texts.map((text, index) => ({ id: sessionId + index, sessionId, turnId: String(index),
    createdAt: new Date(index).toISOString(), content: { kind: "user", text } }));
}

async function setup(t: TestContext, texts = ["oldest", multi]) {
  unsentMessages.setState({}, true);
  const control = new FakeControl();
  control.handle("conversation.suggestions", () => catalog);
  control.handle("conversation.send", () => null);
  const client = new ControlClient(control.open, "composer-editing");
  const host = document.body.appendChild(document.createElement("div"));
  const root = createRoot(host);
  t.after(() => act(() => {
    root.unmount();
    client.stop();
    host.remove();
    unsentMessages.setState({}, true);
    window.localStorage.clear();
  }));
  const conversations: Record<string, ConversationEntry[]> = {
    [first]: history(first, texts), [second]: history(second, ["other"]),
  };
  function Composer({ id, enabled }: { id: string; enabled: boolean }) {
    const draft = useStore(unsentMessages, state => state[id]);
    return <ConversationInput client={client} sessionId={id} status={{ canSend: enabled }}
      unsent={draft} entries={conversations[id]} localSuggestions={catalog} />;
  }
  await act(async () => client.start());
  const show = (id: string, enabled = true) => act(async () => root.render(<Composer id={id} enabled={enabled} />));
  await show(first);
  const input = host.querySelector("textarea")!;
  await act(async () => { input.focus(); });
  const key = async (name: string, init: KeyboardEventInit = {}) => {
    const event = new window.KeyboardEvent("keydown", { key: name, bubbles: true, cancelable: true, ...init });
    await act(async () => { input.dispatchEvent(event); });
    await act(async () => {
      input.dispatchEvent(new window.KeyboardEvent("keyup", { key: name, bubbles: true, ...init }));
    });
    return event.defaultPrevented;
  };
  const type = (text: string) => act(async () => {
    Object.getOwnPropertyDescriptor(window.HTMLTextAreaElement.prototype, "value")!.set!.call(input, text);
    input.setSelectionRange(text.length, text.length);
    input.dispatchEvent(new window.Event("input", { bubbles: true }));
  });
  return { host, input, show, key, type, control };
}

test("History only navigates at the requested edge of recalled text and places the caret at the end", async t => {
  const { input, key, type } = await setup(t);
  assert.ok(await key("ArrowUp"));
  assert.equal(input.value, multi);
  assert.deepEqual([input.selectionStart, input.selectionEnd], [multi.length, multi.length]);
  assert.equal(await key("ArrowUp"), false);
  input.setSelectionRange(6, 6);
  assert.equal(await key("ArrowDown"), false);
  assert.equal(await key("ArrowUp"), false);
  input.setSelectionRange(0, 2);
  assert.equal(await key("ArrowUp"), false);
  input.setSelectionRange(0, 0);
  assert.ok(await key("ArrowUp"));
  assert.equal(input.value, "oldest");
  assert.ok(await key("ArrowUp"));
  assert.equal(input.value, "oldest");
  assert.ok(await key("ArrowDown"));
  assert.equal(input.value, multi);
  assert.ok(await key("ArrowDown"));
  assert.equal(input.value, "");
  assert.equal(await key("ArrowDown"), false);
  assert.ok(await key("ArrowUp"));
  await type("edit");
  await type(multi);
  assert.equal(await key("ArrowDown"), false);
  assert.equal(input.value, multi);
});

test("Recalled commands and skills can be browsed and sent unchanged until the draft is edited", async t => {
  const { input, key, type, control } = await setup(t, ["oldest", "$review", "/compact"]);
  const suggestions = () => document.querySelector('[aria-label="Composer suggestions"]');
  for (const [direction, text] of [
    ["ArrowUp", "/compact"], ["ArrowUp", "$review"], ["ArrowUp", "oldest"],
    ["ArrowDown", "$review"], ["ArrowDown", "/compact"],
  ]) {
    assert.ok(await key(direction));
    assert.equal(input.value, text);
    assert.ok(!suggestions(), "Keep completion closed after recalling a history item.");
  }
  await key("Enter");
  await key("ArrowUp");
  await key("ArrowUp");
  await key("Enter");
  assert.deepEqual(control.requests.filter(request => request.method === "conversation.send").map(request => request.params.input),
    [{ sessionId: first, mode: "auto", text: "/compact" }, { sessionId: first, mode: "auto", text: "$review" }], "Send the exact recalled text on Enter.");
  await key("ArrowUp");
  await type("/comp");
  assert.ok(suggestions(), "Re-enable completion when the user edits recalled text.");
});

test("Typing a slash outside the field opens completion at the new caret on keydown", async t => {
  const { input } = await setup(t);
  await act(async () => {
    input.blur();
    document.body.dispatchEvent(new window.KeyboardEvent("keydown", { key: "/", bubbles: true, cancelable: true }));
  });
  assert.equal(input.value, "/");
  assert.ok(document.activeElement === input, "Move focus to the composer on the first keydown.");
  assert.equal(input.selectionStart, 1);
  assert.ok(document.querySelector('[aria-label="Composer suggestions"]'), "Synchronize the caret before keyup.");
});

test("Modified arrows, IME, attachments, sending and disabled input preserve the current draft", async t => {
  const { input, show, key } = await setup(t);
  for (const init of [{ shiftKey: true }, { altKey: true }, { ctrlKey: true }, { metaKey: true }, { keyCode: 229 }, { isComposing: true }]) {
    assert.equal(await key("ArrowUp", init), false);
    assert.equal(input.value, "");
  }
  const file = new page.File(["x"], "note.txt", { type: "text/plain" }) as unknown as File;
  const attachment = { id: "attachment", file, kind: "file" as const, name: file.name, mimeType: file.type,
    receivedBytes: 1, sizeBytes: 1, status: "ready" as const };
  await act(async () => unsentMessages.setState({ [first]: { ...blankDraft, attachments: [attachment] } }));
  assert.equal(await key("ArrowUp"), false);
  await act(async () => unsentMessages.setState({ [first]: { ...blankDraft, sending: true } }));
  assert.equal(input.readOnly, true);
  assert.equal(await key("ArrowUp"), false);
  await act(async () => unsentMessages.setState({ [first]: blankDraft }));
  await show(first, false);
  assert.equal(input.disabled, true);
  assert.equal(await key("ArrowUp"), false);
  assert.equal(input.value, "");
});

test("Switching sessions keeps their ordinary drafts and history independent", async t => {
  const { input, key, show, type } = await setup(t);
  await key("ArrowUp");
  assert.equal(input.value, multi);
  await show(second);
  assert.equal(input.value, "");
  await key("ArrowUp");
  assert.equal(input.value, "other");
  await type("other draft");
  await show(first);
  assert.equal(input.value, multi);
  await show(second);
  assert.equal(input.value, "other draft");
  assert.equal(await key("ArrowUp"), false);
});

test("Markdown continuation and indentation preserve selection, leaving ordinary Tab and IME keys native", async t => {
  const { input, key, type } = await setup(t);
  await type("paragraph");
  assert.equal(await key("Tab"), false);
  assert.equal(await key("Tab", { shiftKey: true }), false);
  await type("  + [x] done");
  for (const init of [{ isComposing: true }, { keyCode: 229 }, { ctrlKey: true }]) {
    assert.equal(await key("Enter", { shiftKey: true, ...init }), false);
    assert.equal(await key("Tab", init), false);
  }
  input.setSelectionRange(3, 5);
  assert.equal(await key("Enter", { shiftKey: true }), false);
  input.setSelectionRange(input.value.length, input.value.length);
  assert.ok(await key("Enter", { shiftKey: true }));
  assert.equal(input.value, "  + [x] done\n  - [ ] ");
  assert.equal(input.selectionStart, input.value.length);
  assert.ok(await key("Enter", { shiftKey: true }));
  assert.equal(input.value, "  + [x] done\n");
  const list = "9. one\n> two";
  await type(list);
  const end = list.length;
  input.setSelectionRange(0, end);
  assert.ok(await key("Tab"));
  assert.equal(input.value, "  9. one\n  > two");
  assert.deepEqual([input.selectionStart, input.selectionEnd], [2, end + 4]);
  assert.ok(await key("Tab", { shiftKey: true }));
  assert.equal(input.value, list);
  assert.deepEqual([input.selectionStart, input.selectionEnd], [0, end]);
});

test("Completion and stash menus take priority over history and Markdown editing", async t => {
  const { host, input, key, type } = await setup(t);
  await type("- $");
  assert.ok(document.querySelector('[aria-label="Composer suggestions"]'));
  assert.equal(await key("Enter", { shiftKey: true }), false);
  assert.equal(input.value, "- $");
  assert.ok(await key("Tab"));
  assert.match(input.value, /^- [/$]review $/u);
  await type("saved");
  await key("s", /Mac/i.test(window.navigator.platform) ? { metaKey: true } : { ctrlKey: true });
  const badge = host.querySelector<HTMLButtonElement>(".stash-badge")!;
  await act(async () => badge.click());
  assert.ok(document.querySelector('[aria-label="Prompt stash"]'));
  assert.ok(await key("ArrowUp"));
  assert.equal(input.value, "");
  await key("Escape");
  await type("- active");
  await act(async () => badge.click());
  assert.equal(await key("Tab"), false);
  assert.equal(input.value, "- active");
});
