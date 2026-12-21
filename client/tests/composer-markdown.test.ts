import assert from "node:assert/strict";
import test from "node:test";
import { editMarkdown } from "../src/composer-markdown";

test("Shift+Enter continues the current list or quote at the caret and preserves the remaining draft", () => {
  for (const [head, prefix] of [
    ["- item", "- "], ["  * item", "  * "], ["+ item", "+ "], ["99. item", "100. "],
    ["  * [X] item", "  - [ ] "], ["  + [ ] item", "  - [ ] "], ["- [x] item", "- [ ] "],
    ["   >>> quote", "   >>> "], [">word", "> "],
  ]) {
    const before = "intro\n" + head;
    const after = " suffix\nlast";
    const caret = before.length + 1 + prefix.length;
    assert.deepEqual(editMarkdown(before + after, before.length, before.length, "Enter", true),
      { text: before + "\n" + prefix + after, start: caret, end: caret });
  }
});

test("Shift+Enter uses native handling until the caret reaches the content of a nonempty Markdown item", () => {
  const before = "intro\n";
  for (const [prefix, next] of [
    ["  +  ", "  + "], ["  * [X]  ", "  - [ ] "], ["  12.  ", "  13. "], ["  >>>  ", "  >>> "], [">", "> "],
  ]) {
    const text = before + prefix + "body\nlast";
    const boundary = before.length + prefix.length;
    for (let caret = before.length; caret < boundary; caret++) {
      assert.equal(editMarkdown(text, caret, caret, "Enter", true), null,
        `Leave Shift+Enter native at offset ${caret - before.length} inside ${JSON.stringify(prefix)}.`);
    }
    const caret = boundary + 1 + next.length;
    assert.deepEqual(editMarkdown(text, boundary, boundary, "Enter", true),
      { text: before + prefix + "\n" + next + "body\nlast", start: caret, end: caret },
      "Continue the item once the caret reaches its content.");
  }
});

test("An empty item or quote exits the list and permits normal newline handling next time", () => {
  for (const empty of ["-", "  + ", "  *  ", "10. ", "  - [x]", "+ [ ] ", "  >>>", ">  "]) {
    for (let caret = 6; caret <= 6 + empty.length; caret++) {
      assert.deepEqual(editMarkdown("intro\n" + empty + "\nlast", caret, caret, "Enter", true),
        { text: "intro\n\nlast", start: 6, end: 6 }, "Remove an empty prefix from any caret position.");
    }
  }
  assert.equal(editMarkdown("intro\n\nlast", 6, 6, "Enter", true), null);
});

test("Indentation tracks the selected text without touching an unselected line at the end boundary", () => {
  const source = "- one\n   > two\nparagraph";
  const last = source.indexOf("paragraph");
  const indented = editMarkdown(source, 0, last, "Tab", false);
  assert.deepEqual(indented, { text: "  - one\n     > two\nparagraph", start: 2, end: last + 4 });
  assert.deepEqual(editMarkdown(indented!.text, indented!.start, indented!.end, "Tab", true),
    { text: source, start: 0, end: last });
  assert.deepEqual(editMarkdown(" - item", 0, 0, "Tab", true), { text: "- item", start: 0, end: 0 });
  assert.deepEqual(editMarkdown("  - item", 1, 1, "Tab", true), { text: "- item", start: 0, end: 0 });
  assert.deepEqual(editMarkdown("one\n- two", 4, 4, "Tab", false), { text: "one\n  - two", start: 6, end: 6 });
});

test("Ordinary text, mixed selections and unhandled keyboard gestures keep their native behavior", () => {
  const plain = "plain\n- item\n";
  assert.equal(editMarkdown(plain, 0, 0, "Tab", false), null);
  assert.equal(editMarkdown(plain, 0, 0, "Tab", true), null);
  assert.equal(editMarkdown(plain, 1, 9, "Tab", false), null);
  assert.equal(editMarkdown(plain, 8, 9, "Enter", true), null);
  assert.equal(editMarkdown(plain, 9, 9, "Enter", false), null);
  assert.equal(editMarkdown(plain, 9, 9, "ArrowUp", true), null);
  for (const text of ["plain", "-word", "42.no space", "1) not supported"]) {
    assert.equal(editMarkdown(text, text.length, text.length, "Enter", true), null);
  }
});
