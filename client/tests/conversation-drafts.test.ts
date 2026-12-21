import { page } from "./dom";
import assert from "node:assert/strict";
import test from "node:test";
import { ControlClient } from "../src/control-client";
import { controlStorage } from "../src/control-storage";
import { readConversationQuote, normalizeQuoteExcerpt } from "../src/conversation-quote-data";
import { setDraftQuote, editMessage, persistConversationDrafts, sendMessage, unsentMessages } from "../src/conversation-drafts";
import { FakeControl, FakeRpcError } from "./fake-control";

const id = "session:one";
const key = "troupe.conversationDraftV2." + id;
const legacy = "troupe.conversationDraft." + id;
const quote = { entryId: "entry:one", author: "Manager", excerpt: "First line" };

test("draft persistence debounces typing, flushes hidden and unmounted pages, and restores text per Session", t => {
  page.localStorage.clear();
  const storage = controlStorage(window.localStorage, "first");
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const stop = persistConversationDrafts(storage);
  editMessage(id, "first");
  t.mock.timers.tick(200);
  editMessage(id, "first draft");
  t.mock.timers.tick(249);
  editMessage("session:two", "other typing");
  assert.equal(storage.getItem(key), null);
  t.mock.timers.tick(1);
  assert.equal(storage.getItem(key), JSON.stringify({ text: "first draft" }));
  editMessage(id, "first draft\n ");
  t.mock.getter(document, "visibilityState", () => "hidden");
  document.dispatchEvent(new window.Event("visibilitychange"));
  assert.equal(storage.getItem(key), JSON.stringify({ text: "first draft\n " }));
  editMessage("session:two", "second draft");
  stop();

  unsentMessages.setState({}, true);
  const stopRestored = persistConversationDrafts(storage);
  t.after(stopRestored);
  assert.deepEqual(unsentMessages.getState()[id], { text: "first draft\n ", sending: false, error: "", attachments: [] });
  assert.equal(unsentMessages.getState()["session:two"].text, "second draft");
  editMessage(id, "");
  assert.equal(storage.getItem(key), null);
  assert.equal(unsentMessages.getState()["session:two"].text, "second draft");
});

test("a failed send keeps the stored text and a successful send removes it immediately", async t => {
  page.localStorage.clear();
  const storage = controlStorage(window.localStorage, "first");
  storage.setItem(legacy, "send me");
  t.after(persistConversationDrafts(storage));
  const control = new FakeControl();
  const client = new ControlClient(control.open, "test");
  t.after(() => client.stop());
  client.start();
  await control.until(() => client.store.getState().status === "connected");
  control.handle("conversation.send", () => { throw new FakeRpcError("Rejected", -32000); });
  await sendMessage(client, id);
  assert.equal(storage.getItem(legacy), "send me");
  control.handle("conversation.send", () => null);
  await sendMessage(client, id);
  assert.equal(storage.getItem(key), null);
});

test("unavailable storage and quota failures keep the draft editable and retry pending text on flush", t => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const storage = controlStorage(window.localStorage, "unavailable");
  const write = t.mock.method(storage, "setItem", () => false);
  const stop = persistConversationDrafts(storage);
  editMessage(id, "in memory");
  t.mock.timers.tick(250);
  assert.equal(write.mock.callCount(), 1);
  assert.equal(unsentMessages.getState()[id].text, "in memory");
  write.mock.restore();
  stop();
  assert.equal(storage.getItem(key), JSON.stringify({ text: "in memory" }));
});

test("quote and text share a persisted record and legacy text survives migration and a damaged quote", t => {
  page.localStorage.clear();
  const storage = controlStorage(window.localStorage, "quotes");
  const original = '{"text":"this is literal message text"}';
  storage.setItem(legacy, original);
  storage.setItem(key, "{broken");
  const stop = persistConversationDrafts(storage);
  assert.equal(unsentMessages.getState()[id].text, original);
  setDraftQuote(id, quote);
  stop();
  assert.equal(storage.getItem(legacy), null);
  assert.deepEqual(JSON.parse(storage.getItem(key)!), { text: original, quote });
  const stopRestored = persistConversationDrafts(storage);
  assert.deepEqual(unsentMessages.getState()[id].quote, quote);
  setDraftQuote(id);
  assert.equal(storage.getItem(key), JSON.stringify({ text: original }));
  setDraftQuote(id, quote);
  editMessage(id, "");
  stopRestored();
  assert.deepEqual(unsentMessages.getState()[id].quote, quote);
  assert.deepEqual(JSON.parse(storage.getItem(key)!), { text: "", quote });
  const stopQuoteOnly = persistConversationDrafts(storage);
  assert.deepEqual(unsentMessages.getState()[id].quote, quote);
  assert.equal(unsentMessages.getState()[id].text, "");
  stopQuoteOnly();
  storage.setItem("troupe.conversationDraftV2.damaged", "{");
  storage.setItem(key, JSON.stringify({ text: original, quote: { author: 3, excerpt: "wrong" } }));
  t.after(persistConversationDrafts(storage));
  assert.equal(unsentMessages.getState()[id].text, original);
  assert.equal(unsentMessages.getState()[id].quote, undefined);
  assert.equal(unsentMessages.getState().damaged.text, "");
  assert.equal(unsentMessages.getState().damaged.quote, undefined);
});

test("quote excerpts trim surrounding whitespace, normalize newlines and count Unicode code points", () => {
  const emoji = String.fromCodePoint(0x1f680);
  assert.equal(normalizeQuoteExcerpt("  abc\r\ndef\r  "), "abc\ndef");
  assert.equal(normalizeQuoteExcerpt("  " + emoji.repeat(2001)), emoji.repeat(2000));
  for (const invalid of [null, [], { excerpt: "x" }, { author: "", excerpt: "x" }, { ...quote, entryId: 17 }]) {
    assert.equal(readConversationQuote(invalid), undefined);
  }
});

test("quote-only drafts stay unsent and quoted sends keep their RPC mode, clearing the quote only on success", async t => {
  page.localStorage.clear();
  const storage = controlStorage(window.localStorage, "delivery");
  t.after(persistConversationDrafts(storage));
  const control = new FakeControl();
  const client = new ControlClient(control.open, "quotes");
  t.after(() => client.stop());
  client.start();
  await control.until(() => client.store.getState().status === "connected");
  setDraftQuote(id, quote);
  await sendMessage(client, id);
  assert.ok(!control.requests.some(r => r.method === "conversation.send"));
  editMessage(id, "reply");
  control.handle("conversation.send", () => { throw new FakeRpcError("Retry", -32000); });
  await sendMessage(client, id, "queue");
  assert.deepEqual(unsentMessages.getState()[id].quote, quote);
  control.handle("conversation.send", () => null);
  for (const mode of ["queue", "steer", "auto"] as const) {
    setDraftQuote(id, quote);
    editMessage(id, "reply");
    await sendMessage(client, id, mode);
    assert.deepEqual(control.requests.filter(r => r.method === "conversation.send").at(-1)?.params.input, { sessionId: id, text: "reply", mode, quote });
    assert.equal(unsentMessages.getState()[id].quote, undefined);
    assert.equal(storage.getItem(key), null);
  }
});
