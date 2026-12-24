import "./dom";
import assert from "node:assert/strict";
import test, { type TestContext } from "node:test";
import { act } from "react";
import { editMessage, sendMessage, setDraftQuote, unsentMessages } from "../src/conversation-drafts";
import type { ConversationEntry, Session } from "../src/generated/contract";
import { type FakeControl, FakeRpcError } from "./fake-control";
import { addProfile } from "./layout/workspace-showcase";
import { sessionScenario } from "./session-scenario";
import { button, openWorkspace, press } from "./workspace-dom";

const sessionId = "session:demo";
const method = "conversation.editAndResend";
const createdAt = "2026-12-08T19:55:00";
const files = ["notes", "patch"].map(id => ({ id, name: id + ".txt", kind: "file" as const, mimeType: "text/plain", sizeBytes: 4, remotePath: "/" + id }));
const first: ConversationEntry = { sessionId, id: "first", turnId: "one", createdAt, content: { kind: "user", text: "Original", attachments: files } };
const last: ConversationEntry = { ...first, id: "last", turnId: "two", content: { kind: "user", text: "", attachments: files } };
const answer: ConversationEntry = { ...first, id: "answer", content: { kind: "manager", text: "Done", options: [] } };
const quote = { entryId: answer.id, author: "Manager", excerpt: "Done" };

async function addOtherSession(session: Session, control: FakeControl) {
  const other = { ...session, id: "session:other", name: "Other task" };
  await act(async () => {
    control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "session", value: other } } });
    control.emit({ kind: "conversationAppended", entry: { ...first, sessionId: other.id, id: "other" } });
  });
  return other;
}

async function setup(t: TestContext) {
  t.after(() => { unsentMessages.setState({}, true); });
  const task = sessionScenario();
  addProfile(task, { machine: "Studio", model: "gpt-5.4" });
  const session = task.update({ name: "First task", currentProfileId: "cli-profile:dev", managerState: { kind: "known", activity: { kind: "idle" } } });
  const { control } = task;
  for (const entry of [first, answer, last]) control.emit({ kind: "conversationAppended", entry });
  const { view, client } = await openWorkspace(t, control, undefined, sessionId);
  const entry = (id: string) => view.querySelector<HTMLElement>('[data-entry-id="' + id + '"]')!;
  const editor = () => view.querySelector<HTMLElement>(".msg-edit-box");
  const field = () => editor()!.querySelector("textarea")!;
  const focus = (id: string) => act(async () => entry(id).focus());
  async function open(id: string) {
    await focus(id);
    await press(entry(id), "Edit message");
    assert.ok(editor(), "Replace the selected user bubble with an inline editor");
  }
  const type = (text: string) => act(async () => {
    Object.getOwnPropertyDescriptor(window.HTMLTextAreaElement.prototype, "value")!.set!.call(field(), text);
    field().dispatchEvent(new window.Event("input", { bubbles: true }));
  });
  async function key(key: string, init: KeyboardEventInit = {}) {
    const event = new window.KeyboardEvent("keydown", { key, bubbles: true, cancelable: true, ...init });
    await act(async () => { field().dispatchEvent(event); });
    return event.defaultPrevented;
  }
  const update = (patch: Partial<Session>) => act(async () => { task.update(patch); });
  const select = async (name: string) => {
    const row = [...view.querySelectorAll<HTMLElement>(".tree-task-row")].find(row => row.querySelector(".tree-task-name")?.textContent === name)!;
    await act(async () => row.click());
  };
  const calls = () => control.requests.filter(request => request.method === method).map(request => request.params.input);
  return { task, control, client, view, select, session, entry, focus, editor, field, open, type, key, update, calls };
}

test("message edit follows live reply, stop, switch, fallback and archive state without another hover", async t => {
  const { entry, update, focus, session } = await setup(t);
  await update({ conversationState: { kind: "replying" } });
  await act(async () => entry(first.id).dispatchEvent(new window.MouseEvent("mouseover", { bubbles: true })));
  const edit = () => entry(first.id)?.querySelector('[aria-label="Edit message"]');
  assert.ok(button(entry(first.id), "Copy"));
  assert.ok(entry(first.id).querySelector("time"));
  assert.equal(edit(), null);
  await update({ conversationState: { kind: "ready" } });
  assert.ok(edit(), "Show Edit message immediately when the reply ends");
  await update({ conversationState: { kind: "stopped" }, managerTerminal: null, managerState: { kind: "closed" } });
  assert.ok(edit());
  await update({ ...session, managerState: { kind: "switching", cause: "manual", from: "old", to: "new" } });
  assert.equal(edit(), null);
  await update({ ...session, conversationState: { kind: "terminalFallback", reason: "Unsupported output" } });
  assert.ok(!edit());
  await update(session);
  await focus(first.id);
  assert.ok(edit());
  await update({ phase: "archived" });
  assert.ok(!edit());
});

test("message edit prefills text and attachments, switches targets, handles IME and cancels without interrupting", async t => {
  const { view, entry, open, editor, field, type, key, calls, control, update } = await setup(t);
  await update({ queuedMessages: [{ id: "q1", createdAt, text: "Later", attachments: [] }] });
  await open(first.id);
  assert.equal(document.activeElement, field());
  assert.equal(field().selectionStart, "Original".length);
  assert.equal(field().selectionEnd, "Original".length);
  assert.equal(field().value, "Original");
  assert.equal(entry(first.id).querySelector(".msg-user-wrap"), null);
  assert.match(editor()!.textContent!, /Rewinds 1 subsequent turn · clears 1 queued/);
  await press(editor()!, "Remove notes.txt");
  await type("Unsaved");
  assert.equal(await key("Enter", { shiftKey: true }), false);
  for (const init of [{ isComposing: true }, { keyCode: 229 }]) {
    assert.equal(await key("Enter", init), false);
    assert.equal(await key("Escape", init), false);
    assert.equal(field().value, "Unsaved");
  }
  await open(last.id);
  assert.equal(view.querySelectorAll(".msg-edit-box").length, 1);
  assert.equal(field().value, "");
  assert.ok(!button(editor()!, "Send").disabled);
  await press(editor()!, "Remove notes.txt");
  await press(editor()!, "Remove patch.txt");
  await type("  \n ");
  assert.ok(button(editor()!, "Send").disabled);
  await key("Enter");
  await press(editor()!, "Cancel");
  assert.equal(editor(), null);
  await open(first.id);
  assert.equal(editor()!.querySelectorAll(".msg-edit-file").length, 2);
  assert.equal(field().value, "Original");
  await update({ conversationState: { kind: "replying" } });
  assert.ok(button(editor()!, "Send").disabled);
  assert.ok(await key("Escape"));
  assert.equal(editor(), null);
  assert.equal(document.activeElement, entry(first.id));
  assert.match(entry(first.id).textContent!, /Original/);
  assert.equal(control.requests.some(r => r.method === "conversation.interrupt"), false);
  assert.deepEqual(calls(), []);
});

test("message edit holds one RPC, keeps the draft on error, then applies rewind and append broadcasts on retry", async t => {
  const { entry, open, editor, field, type, key, calls, control, focus, task, update, session } = await setup(t);
  editMessage(sessionId, "Keep my draft");
  setDraftQuote(sessionId, quote);
  const release = control.holdOnce(method);
  control.handle(method, () => { throw new FakeRpcError("Manager restart failed", -32000); });
  await open(first.id);
  await type("Changed\ntext");
  await press(editor()!, "Remove notes.txt");
  assert.ok(await key("Enter"));
  assert.deepEqual(calls(), [{ sessionId, entryId: first.id, text: "Changed\ntext", attachmentIds: ["patch"] }]);
  assert.ok(button(editor()!, "Send").disabled && field().readOnly);
  assert.equal(editor()!.querySelector('[role="status"]')?.textContent, "Rewinding context...");
  await key("Enter");
  await key("Escape");
  await focus(last.id);
  assert.equal(entry(last.id).querySelector('[aria-label="Edit message"]'), null);
  assert.equal(calls().length, 1);
  assert.ok(entry(answer.id));
  await update({ conversationState: { kind: "stopped" }, managerTerminal: null, managerState: {
    kind: "known", activity: { kind: "blocked", reason: "error", message: "Manager restart failed", actions: ["resume"] },
  } });
  await act(async () => release());
  assert.equal(button(editor()!, "Send").disabled, false);
  assert.match(editor()!.querySelector('[role="alert"]')!.textContent!, /Manager restart failed/);
  assert.equal(field().value, "Changed\ntext");
  assert.ok(button(editor()!, "Remove patch.txt"));
  assert.equal(editor()!.querySelectorAll(".msg-edit-file").length, 1);
  assert.deepEqual(unsentMessages.getState()[sessionId].quote, quote);
  await press(editor()!, "Dismiss edit error");
  assert.equal(editor()!.querySelector('[role="alert"]'), null);
  control.handle(method, input => {
    const entry: ConversationEntry = { ...first, id: "new", content: { kind: "user", text: input.text, attachments: [files[1]] } };
    control.emit({ kind: "conversationRewound", sessionId, beforeEntryId: input.entryId });
    control.emit({ kind: "conversationAppended", entry });
    task.update({ ...session, conversationState: { kind: "replying" } });
    return entry;
  });
  await press(editor()!, "Send");
  assert.deepEqual(calls(), [calls()[0], calls()[0]]);
  assert.equal(editor(), null);
  for (const id of [first.id, answer.id, last.id]) assert.equal(entry(id), null);
  assert.match(entry("new").textContent!, /Changed\ntext/);
  assert.equal(unsentMessages.getState()[sessionId].quote, undefined);
  assert.equal(unsentMessages.getState()[sessionId].text, "Keep my draft");
});

test("message edit resends only retained files and preserves a quote from the retained prefix", async t => {
  const { open, editor, calls, control } = await setup(t);
  setDraftQuote(sessionId, quote);
  control.handle(method, () => last);
  await open(last.id);
  assert.match(editor()!.textContent!, /Esc to cancel · Enter to send/);
  await press(editor()!, "Remove patch.txt");
  await press(editor()!, "Send");
  assert.deepEqual(calls(), [{ sessionId, entryId: last.id, text: "", attachmentIds: ["notes"] }]);
  assert.equal(editor(), null);
  assert.deepEqual(unsentMessages.getState()[sessionId].quote, quote);
});

test("message edit ignores a delayed failure after switching Sessions, including switching back", async t => {
  const { session, select, open, control, editor, field, type, focus, entry } = await setup(t);
  const other = await addOtherSession(session, control);
  const release = control.holdOnce(method);
  control.handle(method, () => { throw new FakeRpcError("Old failure", -32000); });
  await open(first.id);
  await press(editor()!, "Send");
  await select(other.name);
  assert.equal(editor(), null);
  await open("other");
  await type("Other draft");
  await select(session.name);
  await focus(first.id);
  assert.equal(entry(first.id).querySelector('[aria-label="Edit message"]'), null);
  await select(other.name);
  await open("other");
  assert.equal(field().value, "Original");
  await type("Current draft");
  await act(async () => release());
  assert.equal(field().value, "Current draft");
  assert.equal(editor()!.querySelector('[role="alert"]'), null);
  await select(session.name);
  assert.equal(editor(), null);
  await open(first.id);
  assert.equal(field().value, "Original");
});

test("message edit survives a real RPC timeout and reconnect with the selected files and text intact", async t => {
  const { control, client, editor, field, open, type } = await setup(t);
  await act(async () => client.stop());
  t.mock.timers.enable({ apis: ["setTimeout"] });
  await act(async () => client.start());
  control.holdOnce(method);
  control.handle(method, () => first);
  await open(first.id);
  await type("Unsent after timeout");
  await press(editor()!, "Remove patch.txt");
  await press(editor()!, "Send");
  await act(async () => {
    for (let i = 0; i < 9; i++) t.mock.timers.tick(15_000);
  });
  assert.equal(client.store.getState().status, "offline");
  assert.match(client.store.getState().detail, /timed out/);
  t.mock.timers.reset();
  await act(async () => {
    client.retryNow();
    await control.until(() => client.store.getState().status === "connected");
  });
  assert.ok(editor(), "Restore the inline draft after a transport timeout");
  assert.equal(field().value, "Unsent after timeout");
  assert.equal(editor()!.querySelectorAll(".msg-edit-file").length, 1);
  assert.ok(button(editor()!, "Remove notes.txt"));
  assert.match(editor()!.querySelector('[role="alert"]')!.textContent!, /connection closed/);
  assert.equal(button(editor()!, "Send").disabled, false);
});

const escapeHint = "Escape inside composer or queue editor must not dismiss an open inline MessageEditor; decline in useEscapeHandler when focus is outside the editor.";
const quoteHint = "Stale unsent.quote referencing a rewound entry must be cleared even when editAndResend completes after switching sessions or views.";
const writeHint = "Disable concurrent conversation writes (options send, file drop upload, mention, quick prompt) while a rewind request is in flight.";

test("message edit review: Escape belongs to the focused queue editor, then the inline editor", async t => {
  const { update, open, view, type, editor, field, key, entry } = await setup(t);
  await update({ queuedMessages: [{ id: "queued", text: "Later", attachments: [], createdAt }] });
  await open(first.id);
  await type("Keep this edit");
  await press(editor()!, "Remove patch.txt");
  await press(view.querySelector(".composer-queue")!, "Edit");
  const queueField = view.querySelector<HTMLTextAreaElement>(".queue-editor textarea")!;
  assert.ok(queueField && document.activeElement === queueField);
  await act(async () => {
    queueField.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
  });
  assert.ok(editor(), escapeHint);
  assert.equal(view.querySelector(".queue-editor"), null, escapeHint);
  assert.equal(field().value, "Keep this edit");
  assert.equal(editor()!.querySelectorAll(".msg-edit-file").length, 1);
  await act(async () => field().focus());
  assert.ok(await key("Escape"));
  assert.equal(editor(), null);
  assert.equal(document.activeElement, entry(first.id));
});

for (const destination of ["Session", "Board"] as const) {
  test("message edit review: delayed success clears the old quote after switching to " + destination, async t => {
    const { session, control, open, editor, select, view, entry } = await setup(t);
    const other = await addOtherSession(session, control);
    editMessage(sessionId, "Keep the bottom draft");
    setDraftQuote(sessionId, quote);
    setDraftQuote(other.id, quote);
    const release = control.holdOnce(method);
    const replacement: ConversationEntry = { ...first, id: "replacement" };
    control.handle(method, () => replacement);
    await open(first.id);
    await press(editor()!, "Send");
    if (destination === "Board") await press(view, "Board");
    else await select(other.name);
    assert.equal(editor(), null);
    await act(async () => release());
    assert.equal(unsentMessages.getState()[sessionId].quote, undefined, quoteHint);
    await act(async () => {
      control.emit({ kind: "conversationRewound", sessionId, beforeEntryId: first.id });
      control.emit({ kind: "conversationAppended", entry: replacement });
    });
    if (destination === "Board") await press(view, "Chat");
    else await select(session.name);
    assert.ok(entry(replacement.id));
    assert.equal(editor(), null);
    assert.equal(unsentMessages.getState()[sessionId].quote, undefined, quoteHint);
    assert.equal(unsentMessages.getState()[sessionId].text, "Keep the bottom draft");
    assert.deepEqual(unsentMessages.getState()[other.id].quote, quote);
  });
}

test("message edit review: external rewind clears only references to the truncated suffix", async t => {
  const { control } = await setup(t);
  setDraftQuote(sessionId, quote);
  const rewind = (beforeEntryId: string) => act(async () => {
    control.emit({ kind: "conversationRewound", sessionId, beforeEntryId });
  });
  await rewind(last.id);
  assert.deepEqual(unsentMessages.getState()[sessionId].quote, quote);
  await rewind(first.id);
  assert.equal(unsentMessages.getState()[sessionId].quote, undefined, quoteHint);
  const external = { author: "RD", excerpt: "External note" };
  setDraftQuote(sessionId, external);
  await act(async () => control.emit({ kind: "conversationAppended", entry: first }));
  await rewind(first.id);
  assert.deepEqual(unsentMessages.getState()[sessionId].quote, external);
});

test("message edit review: external rewind during a rejected send keeps the text without reviving the quote", async t => {
  const { control, client } = await setup(t);
  editMessage(sessionId, "Keep for retry");
  setDraftQuote(sessionId, quote);
  const release = control.holdOnce("conversation.send");
  control.handle("conversation.send", () => { throw new FakeRpcError("Manager busy", -32000); });
  const sending = sendMessage(client, sessionId);
  await control.until(() => control.requests.some(r => r.method === "conversation.send"));
  await act(async () => {
    control.emit({ kind: "conversationRewound", sessionId, beforeEntryId: first.id });
    release();
    await sending;
  });
  const draft = unsentMessages.getState()[sessionId];
  assert.equal(draft.sending, false);
  assert.equal(draft.text, "Keep for retry");
  assert.match(draft.error, /Manager busy/);
  assert.equal(draft.quote, undefined, quoteHint);
});

for (const mode of ["delta", "snapshot"]) {
  test("message edit review: reconnect applies a missed rewind via " + mode, async t => {
    const { control, client } = await setup(t);
    setDraftQuote(sessionId, quote);
    await act(async () => client.stop());
    control.emit({ kind: "conversationRewound", sessionId, beforeEntryId: first.id });
    if (mode === "snapshot") control.expireHistory();
    await act(async () => {
      client.start();
      await control.until(() => client.store.getState().status === "connected" &&
        client.store.getState().historyCursors[sessionId] === undefined);
    });
    assert.deepEqual(client.store.getState().conversations[sessionId], []);
    assert.equal(unsentMessages.getState()[sessionId].quote, undefined, quoteHint);
  });
}

for (const retained of [true, false]) {
  test("message edit review: reloading history " + (retained ? "keeps a prefix quote on a later page" : "clears an unloaded stale quote"), async t => {
    const { control, client } = await setup(t);
    const previous = { ...first, id: "previous" };
    const source = { ...quote, entryId: retained ? previous.id : "removed" };
    setDraftQuote(sessionId, source);
    const release = control.holdOnce("conversation.read");
    control.handle("conversation.read", ({ cursor }) => cursor === null
      ? { entries: [first], nextCursor: "older" } : { entries: [previous], nextCursor: null });
    await act(async () => {
      control.emit({ kind: "conversationRewound", sessionId, beforeEntryId: "unloaded" });
      await control.until(() => client.store.getState().historyCursors[sessionId] === null);
    });
    assert.deepEqual(client.store.getState().conversations[sessionId], []);
    assert.deepEqual(unsentMessages.getState()[sessionId].quote, source, "Wait for the retained prefix before discarding an unknown quote");
    await act(async () => {
      release();
      await control.until(() => client.store.getState().historyCursors[sessionId] === undefined);
    });
    assert.deepEqual(unsentMessages.getState()[sessionId].quote, retained ? source : undefined, quoteHint);
  });
}

test("message edit review: block unanswered options, file drops and Board quick prompts during a rewind", async t => {
  const { control, editor, open, view, entry } = await setup(t);
  await act(async () => control.emit({ kind: "conversationAppended", entry: {
    ...last, id: "options", content: { kind: "manager", text: "Proceed?", options: ["Continue"] },
  } }));
  const option = () => button(entry("options"), "Continue");
  assert.ok(!option().disabled);
  const release = control.holdOnce(method);
  control.handle(method, () => { throw new FakeRpcError("Manager busy", -32000); });
  await open(first.id);
  await press(editor()!, "Send");
  const history = view.querySelector(".conversation-scroll")!;
  const dataTransfer = { types: ["Files"], files: [new window.File(["log"], "trace.txt", { type: "text/plain" })] };
  await act(async () => {
    for (const name of ["dragenter", "dragover", "drop"]) {
      history.dispatchEvent(Object.assign(new window.Event(name, { bubbles: true, cancelable: true }), { dataTransfer }));
    }
  });
  assert.deepEqual({ disabled: option().disabled, uploads: control.requests.filter(r => r.method === "conversation.beginAttachment").length },
    { disabled: true, uploads: 0 }, writeHint);
  assert.equal(unsentMessages.getState()[sessionId]?.attachments.length ?? 0, 0, writeHint);
  await press(view, "Board");
  assert.equal(view.querySelector(".board-quick-form"), null, writeHint);
  await act(async () => release());
  assert.ok(view.querySelector(".board-quick-form"));
  await press(view, "Chat");
  assert.ok(!option().disabled);
});

test("message edit review: Escape in the focused composer still stops a reply without discarding the inline draft", async t => {
  const { view, open, update, editor, field, type, control } = await setup(t);
  control.handle("conversation.interrupt", () => null);
  await open(first.id);
  await type("Keep my edit");
  await update({ conversationState: { kind: "replying" } });
  const composer = view.querySelector<HTMLTextAreaElement>("[data-manager-input]")!;
  await act(async () => {
    composer.focus();
    composer.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
  });
  assert.ok(editor(), escapeHint);
  assert.equal(field().value, "Keep my edit");
  assert.equal(document.activeElement, composer);
  assert.equal(control.requests.filter(r => r.method === "conversation.interrupt").length, 1);
});

test("message edit review: Explorer mention is disabled during a rewind and available again after rejection", async t => {
  const { control, editor, open, view } = await setup(t);
  const path = "notes.txt";
  control.handle("explorer.roots", () => ({ roots: [{ id: "project", label: "Troupe", kind: "project", path: "/work/troupe",
    machineId: "machine:primary", available: true }], defaultRootId: "project" }));
  control.handle("explorer.list", () => ({ rootId: "project", path: "", truncated: false,
    entries: [{ name: path, path, kind: "file", hidden: false }] }));
  control.handle("explorer.readFile", () => ({ rootId: "project", path, content: "Notes", sizeBytes: 5, truncated: false, binary: false }));
  await press(view, "Show right sidebar");
  await press(view.querySelector('[aria-label="Right sidebar tabs"]')!, "Explorer");
  const panel = view.querySelector('[aria-label="Explorer panel"]')!;
  await press(panel, path);
  assert.ok(!button(panel, "@ Mention").disabled);
  const release = control.holdOnce(method);
  control.handle(method, () => { throw new FakeRpcError("Manager busy", -32000); });
  await open(first.id);
  await press(editor()!, "Send");
  assert.ok(button(panel, "@ Mention").disabled, writeHint);
  await act(async () => release());
  assert.ok(!button(panel, "@ Mention").disabled);
});

test("message edit review: a rewind during pagination immediately drops a known stale quote and ignores the prior page", async t => {
  const { control, client } = await setup(t);
  await act(async () => client.stop());
  control.emit({ kind: "conversationAppended", entry: { ...last, id: "recent" } });
  control.expireHistory();
  let past: (() => void) | undefined;
  control.handle("conversation.read", ({ cursor }) => {
    if (cursor === null) return { entries: [first, answer, last], nextCursor: "older" };
    past = control.holdOnce("conversation.read");
    return { entries: [{ ...first, id: "old" }], nextCursor: null };
  });
  await act(async () => {
    client.start();
    await control.until(() => !!past);
  });
  assert.equal(client.store.getState().historyCursors[sessionId], "older");
  setDraftQuote(sessionId, quote);
  const reload = control.holdOnce("conversation.read");
  control.handle("conversation.read", () => ({ entries: [first], nextCursor: null }));
  await act(async () => {
    control.emit({ kind: "conversationRewound", sessionId, beforeEntryId: answer.id });
    await control.until(() => client.store.getState().historyCursors[sessionId] === null);
  });
  assert.equal(unsentMessages.getState()[sessionId].quote, undefined, quoteHint);
  await act(async () => { assert.ok(past); past(); reload(); });
  assert.deepEqual(client.store.getState().conversations[sessionId], [first]);
});
