import "./dom";
import assert from "node:assert/strict";
import test, { type TestContext } from "node:test";
import { act, useRef } from "react";
import { createRoot } from "react-dom/client";
import { useComposerQueue } from "../src/composer-queue";
import { normalizeQueuedMessages } from "../src/composer-queue-data";
import { ControlClient } from "../src/control-client";
import { useEscapeHandler } from "../src/escape-stack";
import type { QueuedMessage } from "../src/generated/contract";
import { FakeControl, FakeRpcError } from "./fake-control";

const sessionId = "session:queued";
const first: QueuedMessage = {
  id: "q1", text: "Check the logs\nFirst and second line", createdAt: "2026-12-07T00:00:00Z",
  quote: { author: "Manager", excerpt: "A prior reply" },
  attachments: [{ id: "a1", name: "trace.txt", kind: "file", mimeType: "text/plain", sizeBytes: 10, remotePath: "/trace.txt" }],
};
const last: QueuedMessage = { id: "q2", text: "Second prompt", attachments: [], createdAt: "2026-12-07T01:00:00Z" };
const queue = [first, last];
const rejectQueueAction = () => { throw new FakeRpcError("Queued message not found", -32000); };

test("queue data retains valid rows, removes invalid IDs and isolates malformed attachments and quotes", () => {
  for (const invalid of [undefined, null, {}, "q"]) assert.deepEqual(normalizeQueuedMessages(invalid), []);
  const attachmentOnly = { ...first, id: "files", text: "" };
  const dirty = { ...first, id: "dirty", attachments: [null, { ...first.attachments[0], id: {} },
    { ...first.attachments[0], name: " " }, first.attachments[0]], quote: { author: "Manager", excerpt: [] } };
  const result = normalizeQueuedMessages([null, 12, {}, first, { ...last, id: first.id }, { ...first, id: " " },
    { ...last, text: 4 }, { ...last, attachments: null }, { ...last, text: " " }, attachmentOnly, dirty,
    { ...last, quote: { author: {}, excerpt: "message" } }]);
  assert.deepEqual(result.map(row => row.id), [first.id, "files", "dirty", last.id]);
  assert.equal(result[0], first);
  assert.equal(result[1], attachmentOnly);
  assert.equal(result[2].attachments[0], first.attachments[0]);
  assert.equal(result[2].attachments.length, 1);
  assert.equal(result[2].quote, null);
  assert.equal(result[3].quote, null);
  assert.equal(dirty.attachments.length, 4);
});

interface Props {
  id?: string;
  items?: QueuedMessage[];
  paused?: boolean;
  enabled?: boolean;
  overlay?: boolean;
}

async function setup(t: TestContext) {
  const peer = new FakeControl();
  peer.handle("conversation.queueResume", () => null);
  peer.handle("conversation.queueSteer", () => null);
  peer.handle("conversation.queueDelete", () => null);
  peer.handle("conversation.queueReorder", () => null);
  peer.handle("conversation.queueUpdate", () => null);
  const client = new ControlClient(peer.open, "queue-test");
  client.start();
  await peer.until(() => client.store.getState().status === "connected");
  const host = document.body.appendChild(document.createElement("div"));
  const root = createRoot(host);
  let overlayEscapes = 0;
  function Composer({ id = sessionId, items = queue, paused = false, enabled = true, overlay = false }: Props) {
    const input = useRef<HTMLTextAreaElement>(null);
    const actions = useComposerQueue(client, id, items, paused, enabled, input);
    useEscapeHandler(overlay, () => { overlayEscapes++; });
    return <form onSubmit={event => { event.preventDefault(); assert.fail("Queue controls must not submit the draft"); }}>
      {actions.panel}<textarea ref={input} aria-label="Draft" defaultValue="Unsent draft" />
      <button type="button" disabled={actions.busy} onClick={actions.steerFirst}>Steer first</button>
    </form>;
  }
  const render = (props: Props) => act(async () => root.render(<Composer {...props} />));
  await render({});
  t.after(() => act(() => { root.unmount(); host.remove(); client.stop(); }));
  const rows = () => [...host.querySelectorAll("li")];
  const button = (label: string, within: Element = host) => {
    const found = [...within.querySelectorAll("button")].find(item => (item.getAttribute("aria-label") ?? item.textContent) === label);
    assert.ok(found, label);
    return found;
  };
  const click = (label: string, within?: Element) => act(async () => button(label, within).click());
  const editor = () => host.querySelector<HTMLTextAreaElement>('[aria-label="Edit queued message"]');
  const type = (value: string) => act(() => {
    const field = editor()!;
    Object.getOwnPropertyDescriptor(window.HTMLTextAreaElement.prototype, "value")!.set!.call(field, value);
    field.dispatchEvent(new window.Event("input", { bubbles: true }));
  });
  const payloads = (method: string) => peer.requests.filter(request => request.method === method).map(request => request.params.input);
  return { peer, host, render, rows, button, click, editor, type, payloads, overlayEscapes: () => overlayEscapes };
}

test("queue cards follow the Session order, steer by ID, reorder all IDs, delete and resume", async t => {
  const { render, rows, button, click, payloads, host } = await setup(t);
  await render({ paused: true });
  assert.match(host.textContent!, /Queue paused/);
  assert.deepEqual(rows().map(row => row.querySelector(".queue-preview")?.textContent), [first.text, last.text]);
  assert.equal(rows()[0].querySelector("blockquote")?.textContent, "Manager A prior reply");
  assert.equal(rows()[0].querySelector(".queue-count")?.textContent, "1 attachment");
  assert.ok(button("Move up", rows()[0]).disabled);
  assert.ok(button("Move down", rows()[1]).disabled);
  await click("Send now", rows()[1]);
  await click("Resume");
  await click("Move down", rows()[0]);
  await click("Move up", rows()[1]);
  await click("Delete", rows()[1]);
  assert.deepEqual(payloads("conversation.queueSteer"), [{ sessionId, messageId: last.id }]);
  assert.deepEqual(payloads("conversation.queueResume"), [{ sessionId }]);
  assert.deepEqual(payloads("conversation.queueReorder"), Array(2).fill({ sessionId, messageIds: [last.id, first.id] }));
  assert.deepEqual(payloads("conversation.queueDelete"), [{ sessionId, messageId: last.id }]);
  assert.equal(rows().length, 2);
  await render({ items: [last] });
  assert.deepEqual(rows().map(row => row.querySelector(".queue-preview")?.textContent), [last.text]);
  await render({ items: [] });
  assert.equal(host.querySelector(".composer-queue"), null);
});

test("editing keeps the main draft, saves the precise text and removed attachments, and respects overlay and IME Escape", async t => {
  const { click, rows, editor, type, button, host, render, overlayEscapes, payloads } = await setup(t);
  await click("Edit", rows()[0]);
  assert.equal(document.activeElement, editor());
  assert.equal(editor()?.value, first.text);
  await type("");
  assert.ok(!button("Save").disabled);
  await click("Remove trace.txt");
  assert.ok(button("Save").disabled);
  await type(" Edited\ncontent ");
  await click("Save");
  assert.deepEqual(payloads("conversation.queueUpdate"), [{ sessionId, messageId: first.id, text: " Edited\ncontent ", removeAttachmentIds: ["a1"] }]);
  const main = host.querySelector<HTMLTextAreaElement>('[aria-label="Draft"]')!;
  assert.equal(main.value, "Unsent draft");
  assert.equal(document.activeElement, main);
  await click("Edit", rows()[1]);
  await render({ overlay: true });
  const escape = (init?: KeyboardEventInit) => act(() => {
    editor()!.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true, ...init }));
  });
  await escape({ keyCode: 229 });
  assert.equal(overlayEscapes(), 0);
  await act(() => { editor()!.dispatchEvent(new window.Event("compositionstart", { bubbles: true })); });
  await escape();
  assert.equal(overlayEscapes(), 0, "Keep Escape inside the active IME session when the native key has no composition flag.");
  assert.ok(editor());
  await act(() => { main.focus(); editor()!.focus(); });
  await escape();
  assert.equal(overlayEscapes(), 1, "Restore normal Escape handling after a blur without compositionend.");
  assert.ok(editor());
  await render({});
  await escape();
  assert.equal(editor(), null);
  assert.equal(document.activeElement, main);
  await click("Edit", rows()[1]);
  await click("Save");
  assert.deepEqual(payloads("conversation.queueUpdate").at(-1), { sessionId, messageId: last.id, text: last.text });
});

test("pending queue actions are locked synchronously, keep failed edits and expose a dismissible error", async t => {
  const { peer, render, click, rows, editor, type, button, host, payloads } = await setup(t);
  peer.handle("conversation.queueUpdate", rejectQueueAction);
  await click("Edit", rows()[1]);
  await type("keep my edit");
  const release = peer.hold("conversation.queueUpdate");
  await act(async () => { button("Save").click(); button("Save").click(); button("Delete", rows()[0]).click(); });
  assert.equal(payloads("conversation.queueUpdate").length, 1);
  assert.equal(payloads("conversation.queueDelete").length, 0);
  assert.ok(button("Cancel").disabled);
  await click("Cancel");
  assert.equal(editor()?.value, "keep my edit");
  await act(async () => release());
  assert.equal(editor()?.value, "keep my edit");
  assert.equal(host.querySelector('[role="alert"]')!.textContent, "Could not save the queued message. Try again.");
  await click("Dismiss queue error");
  assert.equal(host.querySelector('[role="alert"]'), null);
  await render({ enabled: false });
  assert.ok(!button("Cancel").disabled);
  await click("Cancel");
  await render({ paused: true, enabled: false });
  assert.ok([...host.querySelectorAll(".composer-queue button")].every(item => (item as HTMLButtonElement).disabled));
});

test("each failed queue action offers a dismissible English retry message", async t => {
  const { peer, host, render, rows, click } = await setup(t);
  await render({ paused: true });
  peer.handle("conversation.queueSteer", rejectQueueAction);
  peer.handle("conversation.queueReorder", rejectQueueAction);
  peer.handle("conversation.queueDelete", rejectQueueAction);
  peer.handle("conversation.queueResume", rejectQueueAction);
  for (const [label, message] of [
    ["Send now", "Could not send the queued message."], ["Move up", "Could not reorder the queue."],
    ["Delete", "Could not delete the queued message."], ["Resume", "Could not resume the queue."],
  ]) {
    await click(label, label === "Resume" ? host : rows()[1]);
    assert.equal(host.querySelector('[role="alert"]')!.textContent, message + " Try again.");
    await click("Dismiss queue error");
    assert.equal(host.querySelector('[role="alert"]'), null);
  }
});

test("a queued item's removal or Session switch clears its editor, pending action and late error", async t => {
  const { peer, render, click, rows, editor, host, button } = await setup(t);
  peer.handle("conversation.queueUpdate", () => { throw new FakeRpcError("Stale action", -32000); });
  for (const switchSession of [false, true]) {
    await render({});
    await click("Edit", rows()[0]);
    const release = peer.hold("conversation.queueUpdate");
    await click("Save");
    await render(switchSession ? { id: "session:other" } : { items: [last] });
    assert.equal(editor(), null);
    assert.ok(!button("Edit", rows()[0]).disabled);
    await click("Edit", rows()[0]);
    await act(async () => release());
    assert.equal(editor()?.value, switchSession ? first.text : last.text);
    assert.equal(host.querySelector('[role="alert"]'), null);
    await click("Cancel");
  }
});

test("Resume stays locked during delivery and its failure remains visible until a later unpaused snapshot", async t => {
  const { peer, render, click, rows, host, button, payloads } = await setup(t);
  peer.handle("conversation.queueResume", rejectQueueAction);
  for (const pausedAtReject of [true, false]) {
    await render({ paused: true });
    const release = peer.hold("conversation.queueResume");
    await click("Resume");
    await render({ paused: false });
    assert.ok(button("Edit", rows()[0]).disabled);
    await click("Steer first");
    assert.deepEqual(payloads("conversation.queueSteer"), []);
    if (pausedAtReject) await render({ paused: true });
    await act(async () => release());
    assert.ok(!button("Edit", rows()[0]).disabled);
    assert.equal(host.querySelector('[role="alert"]')?.textContent, "Could not resume the queue. Try again.");
    await render({ paused: pausedAtReject, overlay: true, items: [...queue] });
    assert.ok(host.querySelector('[role="alert"]'));
    if (!pausedAtReject) await render({ paused: true });
    await render({ paused: false, items: [...queue] });
    assert.equal(host.querySelector('[role="alert"]'), null);
  }
});

test("steering the server's queue head stays locked when the first visible item leaves and reports failure", async t => {
  const { peer, render, click, rows, host, button, payloads } = await setup(t);
  peer.handle("conversation.queueSteer", rejectQueueAction);
  const release = peer.hold("conversation.queueSteer");
  await click("Steer first");
  assert.deepEqual(payloads("conversation.queueSteer"), [{ sessionId }]);
  await render({ items: [last] });
  assert.ok(button("Delete", rows()[0]).disabled);
  await click("Delete", rows()[0]);
  assert.deepEqual(payloads("conversation.queueDelete"), []);
  await act(async () => release());
  assert.equal(host.querySelector('[role="alert"]')?.textContent, "Could not send the queued message. Try again.");
  assert.ok(!button("Edit", rows()[0]).disabled);
  await render({ items: [] });
  assert.equal(host.querySelector('[role="alert"]'), null);
});

test("a missing head and a fully cleared queue release their locks and ignore late failures", async t => {
  const { peer, render, click, host, button } = await setup(t);
  for (const method of ["conversation.queueSteer", "conversation.queueResume"] as const) {
    peer.handle(method, rejectQueueAction);
    const release = peer.hold(method);
    await render({ paused: true });
    await click(method === "conversation.queueSteer" ? "Steer first" : "Resume");
    assert.ok(button("Steer first").disabled);
    await render({ items: [], paused: true });
    assert.equal(button("Steer first").disabled, method === "conversation.queueResume");
    await render({ items: [], paused: false });
    assert.ok(!button("Steer first").disabled);
    await act(async () => release());
    assert.equal(host.querySelector('[role="alert"]'), null);
  }
});
