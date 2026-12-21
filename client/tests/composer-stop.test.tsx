import { page } from "./dom";
import assert from "node:assert/strict";
import test, { type TestContext } from "node:test";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { useStore } from "zustand";
import { ControlClient } from "../src/control-client";
import { useEscapeHandler } from "../src/escape-stack";
import { blankDraft, setDraftQuote } from "../src/conversation-drafts";
import { ConversationInput, editMessage, unsentMessages } from "../src/conversation-input";
import { sessionScenario } from "./session-scenario";
import type { QueuedMessage } from "../src/generated/contract";
import { FakeControl, FakeRpcError } from "./fake-control";

const sessionId = "session:stop";
function fileAttachment(status: "uploading" | "ready") {
  const file = new page.File(["log"], "trace.txt", { type: "text/plain" }) as unknown as File;
  return { id: "draft", file, kind: "file" as const, name: file.name, mimeType: file.type,
    sizeBytes: file.size, attachmentId: "attachment:trace", receivedBytes: file.size, status };
}
async function setup(t: TestContext, withUsage = false) {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  unsentMessages.setState({}, true);
  const control = new FakeControl();
  control.handle("conversation.interrupt", () => null);
  control.handle("conversation.send", () => null);
  const client = new ControlClient(control.open, "composer-stop");
  await act(async () => client.start());
  assert.equal(client.store.getState().status, "connected");
  const host = document.body.appendChild(document.createElement("div"));
  const root = createRoot(host);
  t.after(() => act(async () => {
    root.unmount();
    host.remove();
    client.stop();
    unsentMessages.setState({}, true);
  }));
  let outerEscapes = 0;
  function Composer({ replying, id, queue, overlay }: { replying: boolean; id: string; queue: QueuedMessage[]; overlay: boolean }) {
    useEscapeHandler(overlay, () => { outerEscapes++; });
    const unsent = useStore(unsentMessages, state => state[id]);
    return <ConversationInput client={client} sessionId={id} unsent={unsent} replying={replying} queuedMessages={queue} queuePaused={queue.length > 0}
      contextUsage={withUsage ? { usedTokens: 42, updatedAt: new Date(0).toISOString() } : undefined}
      status={{ canSend: true }} onInterrupt={() => client.call("conversation.interrupt", { sessionId: id })} />;
  }
  const show = (replying: boolean, id = sessionId, queue: QueuedMessage[] = [], overlay = false) => act(async () => root.render(<Composer key={id} id={id} replying={replying} queue={queue} overlay={overlay} />));
  await show(true);
  const action = () => host.querySelector<HTMLButtonElement>(".composer-send")!;
  const label = () => action().getAttribute("aria-label");
  const edit = (text: string) => act(async () => editMessage(sessionId, text));
  const enter = () => host.querySelector<HTMLTextAreaElement>("[data-manager-input]")!.dispatchEvent(
    new page.KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }) as unknown as KeyboardEvent);
  const requests = (method: "conversation.interrupt" | "conversation.send" | "conversation.queueSteer") =>
    control.requests.filter(r => r.method === method).map(r => r.params.input);
  const tick = (milliseconds: number) => act(async () => t.mock.timers.tick(milliseconds));
  return { control, host, show, action, label, edit, enter, requests, tick, outerEscapes: () => outerEscapes };
}

test("the composer distinguishes send, queue, stop and stopping without changing the action labels", async t => {
  const { host, action, label, edit, show } = await setup(t);
  const icon = () => action().querySelector("svg[aria-hidden='true'][width='16']")!;
  const attach = host.querySelector("[aria-label='Attach file'][title='Attach file']")!;
  assert.equal(attach.textContent, "");
  assert.ok(attach.querySelector("svg[width='16'] path"));
  await show(false);
  assert.equal(label(), "Send");
  assert.ok(action().disabled);
  const arrow = icon().querySelector("path")!.getAttribute("d");
  await edit("Continue");
  assert.ok(!action().disabled);
  assert.equal(icon().querySelector("path")!.getAttribute("d"), arrow);
  await show(true);
  assert.equal(label(), "Queue message");
  assert.notEqual(icon().querySelector("path")!.getAttribute("d"), arrow);
  await edit("");
  assert.equal(label(), "Stop generation");
  assert.ok(icon().querySelector("rect[fill='currentColor'][rx]"));
  await act(async () => action().click());
  assert.equal(label(), "Stopping...");
  assert.ok(action().disabled);
  assert.ok(icon().matches(".composer-spinner"));
  assert.ok(icon().querySelector("path"));
});

test("replying offers Stop only without a draft, while Enter and attachment-only drafts queue", async t => {
  const { host, action, label, edit, enter, requests } = await setup(t);
  assert.equal(label(), "Stop generation");
  await edit("  ");
  await act(async () => { enter(); host.querySelector("form")!.requestSubmit(); });
  assert.deepEqual(requests("conversation.interrupt"), []);
  assert.deepEqual(requests("conversation.send"), []);
  await edit("Continue with the tests");
  assert.equal(label(), "Queue message");
  await act(async () => { enter(); });
  assert.deepEqual(requests("conversation.send"), [{ sessionId, mode: "queue", text: "Continue with the tests" }]);
  await act(async () => unsentMessages.setState({ [sessionId]: { ...blankDraft, sending: true } }));
  assert.equal(label(), "Queue message");
  assert.equal(action().disabled, true);
  await act(async () => unsentMessages.setState({ [sessionId]: { ...blankDraft, attachments: [fileAttachment("uploading")] } }));
  assert.equal(label(), "Queue message");
  assert.equal(action().disabled, true);
  await act(async () => unsentMessages.setState({ [sessionId]: { ...blankDraft, attachments: [fileAttachment("ready")] } }));
  assert.equal(action().disabled, false);
  await act(async () => action().click());
  assert.deepEqual(requests("conversation.send")[1], { sessionId, mode: "queue", text: "", attachmentIds: ["attachment:trace"] });
  assert.equal(label(), "Stop generation");
});

test("one Stop request protects click, Enter and form submit through reply completion and its cooldown", async t => {
  const { host, action, label, edit, enter, requests, show, tick } = await setup(t);
  assert.ok(host.querySelector(".composer-queue-hint"));
  await act(async () => { action().click(); action().click(); });
  assert.deepEqual(requests("conversation.interrupt"), [{ sessionId }]);
  assert.equal(label(), "Stopping...");
  assert.ok(!host.querySelector(".composer-queue-hint"));
  assert.equal(action().disabled, true);
  await act(async () => unsentMessages.setState({ [sessionId]: { ...blankDraft, attachments: [fileAttachment("ready")] } }));
  assert.equal(label(), "Queue message");
  assert.equal(action().disabled, true);
  const trySending = () => act(async () => { action().click(); enter(); host.querySelector("form")!.requestSubmit(); });
  await trySending();
  assert.deepEqual(requests("conversation.send"), []);
  await act(async () => unsentMessages.setState({ [sessionId]: blankDraft }));
  await edit("Preserve this draft");
  assert.equal(label(), "Queue message");
  assert.equal(action().disabled, true);
  await tick(9_999);
  await trySending();
  assert.deepEqual(requests("conversation.send"), []);
  await show(false);
  await tick(499);
  assert.equal(label(), "Send");
  assert.equal(action().disabled, true);
  await edit("");
  assert.equal(label(), "Stopping...");
  await edit("Preserve this draft");
  await trySending();
  assert.deepEqual(requests("conversation.send"), []);
  await tick(1);
  assert.equal(label(), "Send");
  assert.equal(action().disabled, false);
  await act(async () => action().click());
  assert.deepEqual(requests("conversation.send"), [{ sessionId, mode: "auto", text: "Preserve this draft" }]);
});

test("a stalled Stop can be retried after ten seconds and a late rejection cannot unlock its successor", async t => {
  const { control, host, action, label, requests, tick } = await setup(t);
  control.handle("conversation.interrupt", () => { throw new FakeRpcError("Terminal unavailable", -32000); });
  const release = control.hold("conversation.interrupt");
  await act(async () => action().click());
  await tick(9_999);
  assert.equal(label(), "Stopping...");
  await tick(1);
  assert.equal(label(), "Stop generation");
  assert.match(host.querySelector("[role=alert]")!.textContent!, /try stopping again/i);
  control.handle("conversation.interrupt", () => null);
  await act(async () => action().click());
  await act(async () => release());
  assert.equal(label(), "Stopping...");
  assert.equal(host.querySelector("[role=alert]"), null);
  assert.equal(requests("conversation.interrupt").length, 2);
});

test("Stop errors are dismissible and retryable, and switching sessions drops a pending Stop", async t => {
  const { control, host, action, label, requests, show, tick } = await setup(t);
  control.handle("conversation.interrupt", () => { throw new FakeRpcError("Terminal unavailable", -32000); });
  await act(async () => action().click());
  assert.equal(label(), "Stop generation");
  assert.equal(action().disabled, false);
  assert.match(host.querySelector("[role=alert]")!.textContent!, /Terminal unavailable/);
  await act(async () => host.querySelector<HTMLButtonElement>("[aria-label='Dismiss error']")!.click());
  assert.equal(host.querySelector("[role=alert]"), null);
  const release = control.hold("conversation.interrupt");
  await act(async () => action().click());
  await show(true, "session:other");
  await act(async () => release());
  await tick(10_000);
  assert.equal(host.querySelector("[role=alert]"), null);
  assert.equal(label(), "Stop generation");
  control.handle("conversation.interrupt", () => null);
  await act(async () => action().click());
  assert.deepEqual(requests("conversation.interrupt").at(-1), { sessionId: "session:other" });
});

test("Escape interrupts a focused reply with text and attachments, preserving both throughout cooldown", async t => {
  const { host, edit, label, show, requests, tick, action } = await setup(t);
  const input = host.querySelector<HTMLTextAreaElement>("[data-manager-input]")!;
  const escape = () => input.dispatchEvent(new page.KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }) as unknown as Event);
  const attachment = fileAttachment("ready");
  await act(async () => unsentMessages.setState({ [sessionId]: { ...blankDraft, attachments: [attachment] } }));
  await edit("/command");
  await act(async () => { escape(); });
  assert.deepEqual(requests("conversation.interrupt"), []);
  await act(async () => {
    input.focus();
    input.setSelectionRange(input.value.length, input.value.length);
    input.dispatchEvent(new window.Event("click", { bubbles: true }));
  });
  assert.ok(document.querySelector('[aria-label="Composer suggestions"]'));
  await act(async () => { escape(); });
  assert.deepEqual(requests("conversation.interrupt"), []);
  await act(async () => { escape(); escape(); });
  assert.deepEqual(requests("conversation.interrupt"), [{ sessionId }]);
  assert.equal(unsentMessages.getState()[sessionId].text, "/command");
  assert.deepEqual(unsentMessages.getState()[sessionId].attachments, [attachment]);
  assert.equal(label(), "Queue message");
  assert.equal(action().disabled, true);
  await show(false);
  await tick(500);
  assert.equal(action().disabled, false);
  await act(async () => { escape(); });
  assert.equal(requests("conversation.interrupt").length, 1);
});

const queued = ["first", "latest"].map((text, i) => ({
  id: text, text, createdAt: new Date(i).toISOString(), attachments: [],
}));

function shortcut(input: HTMLTextAreaElement, key: string) {
  const modifier = /Mac/i.test(window.navigator.platform) ? "metaKey" : "ctrlKey";
  return act(async () => {
    input.dispatchEvent(new window.KeyboardEvent("keydown", { key, [modifier]: true, bubbles: true, cancelable: true }));
  });
}

test("steering the queue head closes the open stash without restoring its highlighted prompt", async t => {
  const { control, host, show, edit, requests } = await setup(t);
  t.after(() => window.localStorage.removeItem("troupe.promptStash"));
  control.handle("conversation.queueSteer", () => null);
  const input = host.querySelector<HTMLTextAreaElement>("[data-manager-input]")!;
  await act(async () => input.focus());
  for (const prompt of ["Saved one", "Saved two"]) {
    await edit(prompt);
    await shortcut(input, "s");
  }
  await shortcut(input, "s");
  const stash = () => document.querySelector('[role="listbox"][aria-label="Prompt stash"]');
  assert.ok(stash());
  await shortcut(input, "Enter");
  assert.ok(stash(), "Keep the stash open when there is no draft or queue head to steer.");
  await show(true, sessionId, queued);
  await shortcut(input, "Enter");
  assert.deepEqual(requests("conversation.queueSteer"), [{ sessionId }]);
  assert.ok(!stash(), "Close the stash when the shortcut steers the queue head.");
  assert.equal(input.value, "");
  assert.equal(host.querySelector(".stash-badge")?.textContent, "Stash (2)");
});

test("steering an unfinished file mention closes completion and sends the draft verbatim", async t => {
  const { control, host, edit, requests, tick } = await setup(t);
  control.handle("conversation.searchFiles", () => ({ files: [{ kind: "file", path: "src/main.ts" }], truncated: false }));
  const input = host.querySelector<HTMLTextAreaElement>("[data-manager-input]")!;
  for (const fail of [false, true]) {
    await edit("@src");
    await act(async () => {
      input.focus();
      input.setSelectionRange(4, 4);
      input.dispatchEvent(new window.Event("click", { bubbles: true }));
    });
    await tick(120);
    const files = () => document.querySelector('[role="listbox"][aria-label="Workspace files"]');
    assert.ok(files()?.querySelector('[role="option"]'));
    if (fail) control.handle("conversation.send", () => { throw new FakeRpcError("Unavailable", -32000); });
    await shortcut(input, "Enter");
    assert.deepEqual(requests("conversation.send").at(-1), { sessionId, mode: "steer", text: "@src" });
    assert.equal(input.value, fail ? "@src" : "");
    assert.ok(!files(), "Dismiss file completion when dispatching the steer shortcut, including when the draft is retained after a failed request.");
  }
});

test("the file panel stays anchored above queued messages when their accessible label changes", async t => {
  const { host, show, edit } = await setup(t);
  await show(true, sessionId, queued);
  const queue = host.querySelector<HTMLElement>(".composer-queue")!;
  t.mock.method(queue, "getBoundingClientRect", () => new window.DOMRect(0, 200, 400, 100));
  const input = host.querySelector<HTMLTextAreaElement>("[data-manager-input]")!;
  await edit("@");
  await act(async () => { input.focus(); });
  const panel = document.querySelector<HTMLElement>('[aria-label="Workspace files"]')!;
  const before = parseFloat(panel.style.bottom);
  assert.ok(before >= window.innerHeight - 200 && before < window.innerHeight, "Anchor the file panel near the top of the queued messages.");
  queue.setAttribute("aria-label", "Pending messages");
  await act(async () => { window.dispatchEvent(new window.Event("resize")); });
  assert.equal(parseFloat(panel.style.bottom), before, "Locate the queue by its layout class so renaming its label does not move the panel.");
});

test("idle with a paused queue enqueues Enter, while the platform shortcut steers a draft, an attachment or the queue head", async t => {
  const { control, host, show, action, label, edit, enter, requests } = await setup(t);
  control.handle("conversation.queueSteer", () => null);
  await show(false, sessionId, queued);
  await edit("Append to paused queue");
  assert.equal(label(), "Queue message");
  await act(async () => { enter(); });
  const input = host.querySelector<HTMLTextAreaElement>("[data-manager-input]")!;
  assert.equal(input.value, "");
  function steer(modifier: "ctrlKey" | "metaKey", extra: KeyboardEventInit = {}) {
    input.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true, [modifier]: true, ...extra }));
  }
  await edit("Send this first");
  await act(async () => { input.focus(); steer("ctrlKey", { isComposing: true }); steer("metaKey"); });
  assert.equal(input.value, "Send this first");
  await act(async () => { steer("ctrlKey"); });
  assert.equal(input.value, "");
  await show(true, sessionId, queued);
  const attachment = fileAttachment("ready");
  await act(async () => unsentMessages.setState({ [sessionId]: { ...blankDraft, attachments: [attachment] } }));
  t.mock.method(window.navigator, "platform", () => "MacIntel", { getter: true });
  await act(async () => { steer("metaKey"); });
  assert.deepEqual(requests("conversation.send"), [
    { sessionId, mode: "queue", text: "Append to paused queue" },
    { sessionId, mode: "steer", text: "Send this first" },
    { sessionId, mode: "steer", text: "", attachmentIds: ["attachment:trace"] },
  ]);
  assert.equal(label(), "Stop generation");
  const release = control.hold("conversation.queueSteer");
  await act(async () => { steer("metaKey"); steer("metaKey"); });
  assert.deepEqual(requests("conversation.queueSteer"), [{ sessionId }]);
  await edit("Wait for the queue action");
  assert.equal(action().disabled, true);
  await act(async () => { steer("metaKey"); enter(); });
  assert.equal(requests("conversation.send").length, 3);
  await act(async () => release());
  assert.equal(action().disabled, false);
});

test("Alt+Up edits the tail only at the start, leaves the main draft intact and Escape cancels before interrupting", async t => {
  const { host, show, edit, requests } = await setup(t);
  await show(true, sessionId, queued);
  await edit("keep draft");
  const input = host.querySelector<HTMLTextAreaElement>("[data-manager-input]")!;
  const editor = () => host.querySelector<HTMLTextAreaElement>('[aria-label="Edit queued message"]');
  const key = (target: HTMLElement, name: string, options: KeyboardEventInit = {}) => act(async () => {
    target.dispatchEvent(new window.KeyboardEvent("keydown", { key: name, bubbles: true, cancelable: true, ...options }));
  });
  await act(async () => input.focus());
  input.setSelectionRange(2, 2);
  await key(input, "ArrowUp", { altKey: true });
  assert.equal(editor(), null);
  input.setSelectionRange(0, 2);
  await key(input, "ArrowUp", { altKey: true });
  assert.equal(editor(), null);
  input.setSelectionRange(0, 0);
  await key(input, "ArrowUp", { altKey: true, isComposing: true });
  assert.equal(editor(), null);
  await key(input, "ArrowUp", { altKey: true });
  assert.equal(editor()?.value, "latest");
  assert.equal(document.activeElement, editor());
  await key(editor()!, "x");
  assert.equal(document.activeElement, editor());
  assert.equal(input.value, "keep draft");
  await act(async () => input.focus());
  await key(input, "Escape");
  assert.equal(editor(), null);
  assert.equal(requests("conversation.interrupt").length, 0);
  await edit("");
  await key(input, "ArrowUp", { altKey: true });
  await key(editor()!, "Escape");
  assert.equal(document.activeElement, input);
  await key(input, "Escape");
  assert.deepEqual(requests("conversation.interrupt"), [{ sessionId }]);
});

test("an unacknowledged enqueue keeps the draft and protects its queued attachment from retries and deletion", async t => {
  const { control, host, action, edit, requests } = await setup(t);
  const scenario = sessionScenario(control);
  const attachment = fileAttachment("ready");
  await edit("queued before the acknowledgement");
  await act(async () => unsentMessages.setState(state => ({
    [sessionId]: { ...state[sessionId], attachments: [attachment] },
  })));
  control.handle("conversation.send", () => {
    scenario.update({ id: sessionId, queuedMessages: [{ ...queued[0], attachments: [{
      id: attachment.attachmentId, name: attachment.name, kind: attachment.kind, mimeType: attachment.mimeType,
      remotePath: "trace.txt", sizeBytes: attachment.sizeBytes,
    }] }] });
    throw new FakeRpcError("Delivery unconfirmed", -32000);
  });
  await act(async () => action().click());
  assert.match(host.querySelector('[role="alert"]')!.textContent!, /check the queue before retrying/i);
  assert.equal(unsentMessages.getState()[sessionId].text, "queued before the acknowledgement");
  await act(async () => action().click());
  assert.equal(requests("conversation.send").length, 1);
  await act(async () => host.querySelector<HTMLButtonElement>('[aria-label="Remove trace.txt"]')!.click());
  assert.equal(unsentMessages.getState()[sessionId].attachments.length, 0);
  assert.ok(!control.requests.some(request => request.method === "conversation.deleteAttachment"));
});

test("Escape dismisses the outer overlay, completion, queue edit, context details and quote before stopping", async t => {
  const { host, show, edit, requests, outerEscapes } = await setup(t, true);
  await show(true, sessionId, queued);
  const input = host.querySelector<HTMLTextAreaElement>("[data-manager-input]")!;
  const quoted = { author: "Manager", entryId: "entry:source", excerpt: "important reply" };
  const attachment = fileAttachment("ready");
  const quoteBar = () => host.querySelector('[aria-label="Reply quote"]');
  const details = () => host.querySelector('[aria-label="Context usage details"]');
  const suggestions = () => document.querySelector('[aria-label="Composer suggestions"]');
  const editor = () => host.querySelector('[aria-label="Edit queued message"]');
  const press = (key: string, init: KeyboardEventInit = {}) => act(async () => {
    input.dispatchEvent(new window.KeyboardEvent("keydown", { key, ...init, bubbles: true, cancelable: true }));
  });
  await act(async () => {
    unsentMessages.setState({ [sessionId]: { ...blankDraft, attachments: [attachment] } });
    setDraftQuote(sessionId, quoted);
    input.focus();
  });
  await press("ArrowUp", { altKey: true });
  assert.ok(editor());
  await edit("/command");
  await act(async () => {
    input.focus();
    input.setSelectionRange(input.value.length, input.value.length);
    input.dispatchEvent(new window.Event("click", { bubbles: true }));
    host.querySelector('[aria-label="Context usage"]')!.dispatchEvent(new window.MouseEvent("mouseover", { bubbles: true }));
  });
  assert.ok(suggestions());
  assert.equal(details(), null);
  await show(true, sessionId, queued, true);
  await press("Escape", { isComposing: true });
  assert.equal(outerEscapes(), 0);
  await press("Escape");
  assert.equal(outerEscapes(), 1);
  assert.ok(suggestions());
  await show(true, sessionId, queued);
  await press("Escape");
  assert.equal(suggestions(), null);
  assert.ok(editor());
  await act(async () => host.querySelector('[aria-label="Context usage"]')!.dispatchEvent(new window.MouseEvent("mouseover", { bubbles: true })));
  assert.ok(details());
  await press("Escape");
  assert.equal(editor(), null);
  assert.ok(details());
  await press("Escape");
  assert.equal(details(), null);
  assert.ok(quoteBar());
  await press("Escape", { keyCode: 229 });
  assert.ok(quoteBar());
  await press("Escape");
  assert.equal(quoteBar(), null);
  assert.equal(input.value, "/command");
  await press("Escape", { repeat: true });
  assert.deepEqual(unsentMessages.getState()[sessionId].attachments, [attachment]);
  assert.deepEqual(requests("conversation.interrupt"), []);
  await press("Escape");
  assert.deepEqual(requests("conversation.interrupt"), [{ sessionId }]);
});

test("Escape closes the prompt stash before cancelling a quote-only draft", async t => {
  const { host, show, edit, requests } = await setup(t);
  t.after(() => window.localStorage.removeItem("troupe.promptStash"));
  await show(true, sessionId, queued);
  const input = host.querySelector<HTMLTextAreaElement>("[data-manager-input]")!;
  await act(async () => input.focus());
  for (const text of ["Prompt A", "Prompt B"]) {
    await edit(text);
    await shortcut(input, "s");
  }
  await act(async () => setDraftQuote(sessionId, { author: "User", excerpt: "Earlier note" }));
  await shortcut(input, "Enter");
  assert.deepEqual(requests("conversation.queueSteer"), []);
  await shortcut(input, "s");
  const stash = () => document.querySelector('[aria-label="Prompt stash"]');
  assert.ok(stash());
  const escape = () => act(async () => { input.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true })); });
  await escape();
  assert.equal(stash(), null);
  assert.ok(host.querySelector('[aria-label="Reply quote"]'));
  await escape();
  assert.equal(host.querySelector('[aria-label="Reply quote"]'), null);
  assert.deepEqual(requests("conversation.interrupt"), []);
});
