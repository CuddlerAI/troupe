const assert = require("node:assert/strict");
const { readFileSync, readdirSync } = require("node:fs");
const path = require("node:path");
const test = require("node:test");
const postcss = require("postcss");

test("interactive fixed overlays opt out of the window drag region", () => {
  const src = path.resolve(__dirname, "../src");
  const noDrag = new Set();
  const fixed = [];
  for (const file of readdirSync(src, { recursive: true }).filter(name => name.endsWith(".css"))) {
    const sheet = postcss.parse(readFileSync(path.join(src, file), "utf8"), { from: file });
    sheet.walkRules(rule => {
      const style = Object.fromEntries(rule.nodes.filter(node => node.type === "decl")
        .map(node => [node.prop.toLowerCase(), node.value.trim().toLowerCase()]));
      const region = style["-webkit-app-region"];
      if (region === "no-drag" && rule.parent.type === "root") {
        for (const selector of rule.selectors) noDrag.add(selector);
      }
      if (style.position === "fixed" && style["pointer-events"] !== "none") {
        for (const selector of rule.selectors) fixed.push({ file, selector, region });
      }
    });
  }
  for (const selector of [".toast-stack", ".toast-item button"]) {
    assert.ok(noDrag.has(selector), `Add -webkit-app-region: no-drag to ${selector} so notification controls can be used in the title bar.`);
  }
  const missing = fixed.filter(({ selector, region }) => region ? region !== "no-drag" : !noDrag.has(selector));
  assert.deepEqual(missing, [], missing.map(({ file, selector }) =>
    `${file}: add -webkit-app-region: no-drag to the fixed overlay "${selector}" or include it in the shared no-drag rule.`
  ).join("\n"));
});
