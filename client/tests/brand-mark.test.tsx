import "./dom";
import assert from "node:assert/strict";
import test from "node:test";
import { renderToStaticMarkup } from "react-dom/server";
import { BrandMark } from "../src/brand-mark";

test("both BrandMark sizes draw two decorative ribbons and leave the accessible name to the label", () => {
  const view = document.createElement("div");
  for (const size of [undefined, "sm", "lg"] as const) {
    view.innerHTML = renderToStaticMarkup(<><BrandMark size={size} />Troupe</>);
    const mark = view.querySelector("span");
    assert.ok(mark);
    assert.equal(mark.className, size === "lg" ? "brand-mark lg" : "brand-mark");
    assert.equal(mark.getAttribute("aria-hidden"), "true");
    assert.equal(view.textContent, "Troupe");
    const svg = mark.querySelector("svg");
    assert.ok(svg);
    assert.equal(svg.getAttribute("viewBox"), "0 0 24 24");
    assert.equal(svg.getAttribute("fill"), "currentColor");
    assert.equal(svg.getAttribute("focusable"), "false");
    assert.equal(svg.getAttribute("aria-hidden"), "true");
    assert.equal(svg.querySelectorAll("path[d]").length, 2);
  }
});
