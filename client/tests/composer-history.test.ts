import assert from "node:assert/strict";
import test from "node:test";
import { composerHistory, recallHistory } from "../src/composer-history";
import type { ConversationContent, ConversationEntry } from "../src/generated/contract";

function entry(id: string, time: number, content: ConversationContent): ConversationEntry {
  return { id, createdAt: new Date(time).toISOString(), sessionId: "s", turnId: id, content };
}

test("History orders loaded user entries, omits empty messages and keeps the latest adjacent duplicate", () => {
  const entries = [
    entry("c", 4, { kind: "user", text: "same" }),
    entry("start", 0, { kind: "user", text: "  exact text\n" }),
    entry("b", 2, { kind: "user", text: " \n " }),
    entry("a", 1, { kind: "user", text: "same" }),
    entry("reply", 3, { kind: "manager", text: "reply", options: [] }),
    entry("d", 4, { kind: "user", text: "different" }),
    entry("e", 5, { kind: "user", text: "same" }),
  ];
  assert.deepEqual(composerHistory(entries), [
    { id: "start", text: "  exact text\n" }, { id: "c", text: "same" },
    { id: "d", text: "different" }, { id: "e", text: "same" },
  ]);
});

const oldest = { id: "1", text: "first" };
const newest = { id: "2", text: "this\nthen\nlast" };
const history = [oldest, newest];

test("Only Up on an empty draft starts history; edits become ordinary drafts", () => {
  assert.deepEqual(recallHistory(history, null, "", 0, 0, "ArrowUp"), { text: newest.text, recalled: newest });
  for (const key of ["ArrowDown", "ArrowLeft", "Enter"]) assert.equal(recallHistory(history, null, "", 0, 0, key), null);
  for (const draft of [" ", "unsent", newest.text]) assert.equal(recallHistory(history, null, draft, 0, 0, "ArrowUp"), null);
  assert.equal(recallHistory(history, newest, "edited", 0, 0, "ArrowUp"), null);
  assert.equal(recallHistory([], null, "", 0, 0, "ArrowUp"), null);
});

test("Navigation only handles a collapsed caret on the requested edge line", () => {
  for (const index of [0, 2, 4]) {
    assert.deepEqual(recallHistory(history, newest, newest.text, index, index, "ArrowUp"), { text: oldest.text, recalled: oldest });
    assert.equal(recallHistory(history, newest, newest.text, index, index, "ArrowDown"), null);
  }
  for (const index of [5, 7, 9]) {
    for (const key of ["ArrowUp", "ArrowDown"]) assert.equal(recallHistory(history, newest, newest.text, index, index, key), null);
  }
  for (const index of [10, 12, 14]) {
    assert.deepEqual(recallHistory(history, newest, newest.text, index, index, "ArrowDown"), { text: "", recalled: null });
    assert.equal(recallHistory(history, newest, newest.text, index, index, "ArrowUp"), null);
  }
  assert.equal(recallHistory(history, newest, newest.text, 0, 2, "ArrowUp"), null);
  assert.equal(recallHistory(history, newest, newest.text, 10, 12, "ArrowDown"), null);
});

test("Up at the oldest message stops there and Down walks forward to an empty draft", () => {
  assert.deepEqual(recallHistory(history, oldest, oldest.text, 1, 1, "ArrowUp"), { text: oldest.text, recalled: oldest });
  assert.deepEqual(recallHistory(history, oldest, oldest.text, 1, 1, "ArrowDown"), { text: newest.text, recalled: newest });
  assert.deepEqual(recallHistory(history, newest, newest.text, 14, 14, "ArrowDown"), { text: "", recalled: null });
});
