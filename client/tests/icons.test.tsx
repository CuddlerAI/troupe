import "./dom";
import assert from "node:assert/strict";
import test from "node:test";
import { renderToStaticMarkup } from "react-dom/server";
import { Icon } from "../src/icons";

test("a decorative icon leaves the button's text as its accessible name", () => {
  const view = document.createElement("div");
  view.innerHTML = renderToStaticMarkup(<button><Icon name="settings" />Settings</button>);
  const icon = view.querySelector("svg");
  assert.ok(icon);
  assert.equal(view.querySelector("button")?.textContent, "Settings");
  assert.equal(icon.getAttribute("aria-hidden"), "true");
  assert.equal(icon.getAttribute("focusable"), "false");
  assert.equal(icon.hasAttribute("role"), false);
  assert.equal(icon.hasAttribute("aria-label"), false);
  assert.equal(icon.getAttribute("width"), "16");
  assert.equal(icon.getAttribute("height"), "16");
});

test("a standalone icon exposes its label to assistive technology", () => {
  const view = document.createElement("div");
  view.innerHTML = renderToStaticMarkup(<Icon name="check" label="Verified" />);
  const icon = view.querySelector('[role="img"]');
  assert.ok(icon);
  assert.equal(icon.getAttribute("aria-label"), "Verified");
  assert.equal(icon.hasAttribute("aria-hidden"), false);
});

test("all three icon sizes keep a 1.5 pixel round stroke in the current color", () => {
  const view = document.createElement("div");
  for (const size of [14, 16, 18] as const) {
    view.innerHTML = renderToStaticMarkup(<Icon name="arrow-right" size={size} className="next-icon" />);
    const icon = view.querySelector("svg.next-icon");
    assert.ok(icon);
    assert.equal(icon.getAttribute("width"), String(size));
    assert.equal(icon.getAttribute("height"), String(size));
    assert.equal(icon.getAttribute("fill"), "none");
    assert.equal(icon.getAttribute("stroke"), "currentColor");
    assert.equal(icon.getAttribute("stroke-width"), "1.5");
    assert.equal(icon.getAttribute("stroke-linecap"), "round");
    assert.equal(icon.getAttribute("stroke-linejoin"), "round");
    const path = icon.querySelector("path");
    assert.ok(path?.getAttribute("d"));
    assert.equal(path?.getAttribute("vector-effect"), "non-scaling-stroke");
  }
});
