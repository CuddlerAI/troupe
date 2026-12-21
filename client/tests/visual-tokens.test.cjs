const assert = require("node:assert/strict");
const { readdirSync, readFileSync } = require("node:fs");
const path = require("node:path");
const test = require("node:test");
const postcss = require("postcss");

function checkDeclarations(file, selector, expected) {
  const source = path.join(__dirname, "../src", file);
  const sheet = postcss.parse(readFileSync(source, "utf8"), { from: source });
  const actual = new Map();
  for (const rule of sheet.nodes) {
    if (rule.type !== "rule" || !rule.selectors.includes(selector)) continue;
    for (const node of rule.nodes) {
      if (node.type === "decl") actual.set(node.prop, node.value);
    }
  }
  for (const [property, baseline] of Object.entries(expected)) {
    const value = actual.get(property);
    assert.equal(value, baseline,
      `${file} ${selector} ${property} measured ${value ?? "unset"}. Use baseline ${baseline}`);
  }
}

test("root colors, text sizes and radii match the UI/UX baseline", () => {
  checkDeclarations("style.css", ":root", {
    "--background": "#0a0a0a",
    "--window-bg": "#111111",
    "--sidebar": "#111111",
    "--card": "#171717",
    "--card-elevated": "#1e1e1e",
    "--popover": "#1e1e1e",
    "--secondary": "#262626",
    "--foreground": "#f0f0f0",
    "--muted-foreground": "#b0b0b0",
    "--dim-foreground": "#8e8e8e",
    "--primary": "#e5e5e5",
    "--primary-foreground": "#171717",
    "--primary-hover": "#ffffff",
    "--amber": "#f59e0b",
    "--blue": "#60a5fa",
    "--green": "#22c55e",
    "--red": "#f87171",
    "--cyan": "#38bdf8",
    "--violet": "#a78bfa",
    "--text-xs": "11px",
    "--text-sm": "12px",
    "--text-base": "13px",
    "--text-lg": "15px",
    "--text-xl": "20px",
    "--radius-sm": "6px",
    "--radius-md": "8px",
    "--radius-lg": "10px",
    "--radius-xl": "12px",
  });
});

test("only :root defines the global semantic colors", () => {
  const src = path.join(__dirname, "../src");
  const colors = new Set();
  postcss.parse(readFileSync(path.join(src, "style.css"), "utf8")).walkRules(":root", rule => {
    rule.walkDecls(/^--/, decl => {
      if (/^(#|rgba?\()/.test(decl.value)) colors.add(decl.prop);
    });
  });
  const overrides = [];
  for (const file of readdirSync(src).filter(name => name.endsWith(".css"))) {
    const source = path.join(src, file);
    postcss.parse(readFileSync(source, "utf8"), { from: source }).walkDecls(/^--/, decl => {
      if (colors.has(decl.prop) && decl.parent.selector !== ":root")
        overrides.push(`${file}:${decl.source.start.line} Do not override global baseline ${decl.prop} outside :root. Reuse the :root definition.`);
    });
  }
  assert.deepEqual(overrides, []);
});

test("the connection card title uses the baseline heading size", () => {
  checkDeclarations("control-connections.css", ".control-card-head h1", { "font-size": "var(--text-xl)" });
});

test("connection form fields use the baseline small text size", () => {
  checkDeclarations("control-connections.css", ".control-form .field", { "font-size": "var(--text-sm)" });
});
