import { page } from "./dom";
import assert from "node:assert/strict";
import test from "node:test";
import { inspect } from "node:util";
import { act } from "react";
import { createRoot } from "react-dom/client";
import type * as HappyDom from "happy-dom" with { "resolution-mode": "import" };

const { Element, HTMLElement, Node, Window }: typeof HappyDom = require("happy-dom");

function Tree({ depth }: { depth: number }) {
  if (depth === 0) return <span className="leaf">leaf</span>;
  return (
    <div className={`node-${depth}`} id={depth === 3 ? "target" : undefined}>
      <Tree depth={depth - 1} />
      <Tree depth={depth - 1} />
    </div>
  );
}

test("Happy DOM Node custom inspect formats elements, text, fragments, and prototypes cleanly", () => {
  const div = document.createElement("div");
  div.id = "panel";
  div.className = "card active";
  assert.equal(inspect(div), '<div id="panel" class="card active">');

  const btn = document.createElement("button");
  btn.setAttribute("aria-label", "Archive");
  assert.equal(inspect(btn), '<button aria-label="Archive">');

  const alertEl = document.createElement("div");
  alertEl.setAttribute("role", "alert");
  alertEl.className = "c ".repeat(40);
  const alertSummary = inspect(alertEl);
  assert.match(alertSummary, /^<div class="[^"]+\.\.\." role="alert">$/);

  const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  svg.setAttribute("class", "icon");
  assert.equal(inspect(svg), '<svg class="icon">');

  assert.equal(inspect(document.createTextNode("  hello   world  ")), '#text "hello world"');
  assert.match(inspect(document.createTextNode("word ".repeat(30))), /^#text "[^"]+\.\.\."$/);
  assert.equal(inspect(document.createComment("note")), "<!-- note -->");
  assert.equal(inspect(document), "#document");
  assert.equal(inspect(document.implementation.createDocumentType("html", "", "")), "<!DOCTYPE html>");
  assert.equal(inspect(document.createDocumentFragment()), "[DocumentFragment]");

  const host = document.createElement("div");
  assert.equal(inspect(host.attachShadow({ mode: "open" })), "[ShadowRoot]");

  assert.match(inspect(Node.prototype), /Node/);
  assert.match(inspect(Element.prototype), /Element/);
  assert.match(inspect(HTMLElement.prototype), /HTMLElement/);
  assert.equal(inspect(Object.create(Element.prototype)), "[Element prototype]");

  const otherWindow = new Window({ url: "http://localhost/" });
  const otherDiv = otherWindow.document.createElement("section");
  otherDiv.id = "isolated";
  assert.equal(inspect(otherDiv), '<section id="isolated">');
  assert.equal(page.Node, otherWindow.Node);
});

test("failing assertions against React-mounted Happy DOM nodes exit in milliseconds with summaries", async t => {
  const container = document.body.appendChild(document.createElement("div"));
  const root = createRoot(container);
  t.after(() => act(() => {
    root.unmount();
    container.remove();
  }));
  await act(async () => root.render(<Tree depth={4} />));

  const target = container.querySelector("#target");
  const leaf = container.querySelector(".leaf");
  const missing = container.querySelector(".does-not-exist");
  assert.ok(target);
  assert.ok(leaf);
  assert.equal(missing, null);
  assert.equal(target, target);
  assert.notEqual(target, null);
  assert.deepEqual([target], [target]);
  assert.notDeepEqual([target], [leaf]);

  const start = performance.now();
  assert.throws(
    () => assert.equal(target, null),
    error => {
      assert.ok(error instanceof assert.AssertionError);
      assert.equal(error.operator, "strictEqual");
      assert.match(error.message, /<div id="target" class="node-3">/);
      assert.equal(error.actual instanceof Node, false);
      assert.equal(inspect(error.actual), '<div id="target" class="node-3">');
      return true;
    },
  );
  assert.ok(performance.now() - start < 1000, "DOM assertion failure should complete well under 1s");

  assert.throws(
    () => assert.strictEqual(null, target),
    error => error instanceof assert.AssertionError && error.message.includes('<div id="target" class="node-3">'),
  );

  assert.throws(
    () => assert.equal(target, null, "expected node to be absent"),
    error => error instanceof assert.AssertionError
      && error.message.includes("expected node to be absent")
      && error.message.includes('<div id="target" class="node-3">')
      && !(error.actual instanceof Node),
  );

  const customError = new TypeError("custom failure");
  assert.throws(() => assert.equal(target, null, customError), error => error === customError);

  assert.throws(
    () => assert.notEqual(target, target),
    error => error instanceof assert.AssertionError
      && error.operator === "notStrictEqual"
      && error.message.includes('<div id="target" class="node-3">'),
  );

  assert.throws(
    () => assert.equal(target, '<div id="target" class="node-3">'),
    error => error instanceof assert.AssertionError && error.message.includes("InspectedNode"),
  );

  assert.throws(
    () => assert.deepEqual([target], [leaf]),
    error => error instanceof assert.AssertionError
      && error.operator === "deepStrictEqual"
      && error.message.includes('<div id="target" class="node-3">')
      && error.message.includes('<span class="leaf">'),
  );

  assert.throws(
    () => assert.notDeepEqual([target], [target]),
    error => error instanceof assert.AssertionError
      && error.operator === "notDeepStrictEqual"
      && error.message.includes('<div id="target" class="node-3">'),
  );

  assert.throws(
    () => assert.equal(1, 2),
    error => error instanceof assert.AssertionError && error.actual === 1 && error.expected === 2,
  );
});
