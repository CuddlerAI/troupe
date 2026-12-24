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

test("root palettes define the daylight baseline and isolate terminal and PCB surfaces", () => {
  const light = ':root[data-theme="light"]';
  const surface = light + '[data-terminal-surface="match-theme"]';
  checkDeclarations("style.css", light, {
    "--background": "#ffffff",
    "--window-bg": "#f4f4f5",
    "--sidebar": "#f4f4f5",
    "--sidebar-accent": "#e6e6ea",
    "--card": "#ffffff",
    "--card-elevated": "#ffffff",
    "--popover": "#ffffff",
    "--secondary": "#eaecef",
    "--accent": "#dfe2e7",
    "--foreground": "#111111",
    "--muted-foreground": "#52525b",
    "--dim-foreground": "#63636e",
    "--primary": "#171717",
    "--primary-foreground": "#ffffff",
    "--primary-hover": "#000000",
    "--amber": "#a84b08",
    "--blue": "#1d4ed8",
    "--green": "#157347",
    "--red": "#c81e1e",
    "--cyan": "#0369a1",
    "--violet": "#6d28d9",
  });
  checkDeclarations("style.css", ":root", { "--terminal-bg": "#070707", "--pcb-bg": "#080d13" });
  checkDeclarations("style.css", surface, { "--terminal-bg": "var(--console-bg)", "--pcb-bg": "var(--blueprint-bg)" });
  const src = path.join(__dirname, "../src");
  const colors = new Set();
  const palette = /^:root(?:\[data-theme=(["']?)(?:light|dark)\1\])?$/;
  postcss.parse(readFileSync(path.join(src, "style.css"), "utf8")).walkRules(rule => {
    if (rule.parent.type !== "root" || (!palette.test(rule.selector) && rule.selector !== surface)) return;
    rule.walkDecls(/^--/, decl => {
      if (rule.selector === surface || /^(#|rgba?\()/.test(decl.value)) colors.add(decl.prop);
    });
  });
  const overrides = [];
  for (const file of readdirSync(src).filter(name => name.endsWith(".css"))) {
    const source = path.join(src, file);
    postcss.parse(readFileSync(source, "utf8"), { from: source }).walkDecls(/^--/, decl => {
      if (!colors.has(decl.prop)) return;
      if (file === "style.css" && decl.parent.parent?.type === "root") {
        if (palette.test(decl.parent.selector)) return;
        if (decl.parent.selector === surface && /^--(terminal|pcb)-/.test(decl.prop) && /^var\(--[\w-]+\)$/.test(decl.value)) return;
      }
      overrides.push(`${file}:${decl.source.start.line} Define ${decl.prop} in a top-level style.css palette. Use only terminal or PCB aliases for Match theme.`);
    });
  }
  assert.deepEqual(overrides, []);
});

test("PixelBot paths use semantic parts defined by the PCB palette", () => {
  const source = readFileSync(path.join(__dirname, "../src/pixel-bots.ts"), "utf8");
  assert.doesNotMatch(source, /#[\da-f]{3,8}\b/i, "Route PixelBot colors through --pcb-bot-* tokens in style.css");
  const { botHeads, botFrames } = require("../dist/src/pixel-bots.js");
  const parts = new Set([...Object.values(botHeads), ...Object.values(botFrames).flat()].flatMap(Object.keys));
  const css = readFileSync(path.join(__dirname, "../src/style.css"), "utf8");
  for (const part of parts) {
    assert.ok(css.includes(`--pcb-bot-${part}:`), `Define --pcb-bot-${part} in the PCB palette`);
  }
});

test("desktop startup backgrounds match both window color tokens", () => {
  const { prepareAppearance } = require("../dist/src/appearance-main.js");
  for (const dark of [true, false]) {
    const native = { themeSource: "system", shouldUseDarkColors: dark };
    const { backgroundColor } = prepareAppearance(path.join(__dirname, "missing-user-data"), native);
    checkDeclarations("style.css", dark ? ":root" : ':root[data-theme="light"]', { "--window-bg": backgroundColor });
  }
});

test("the connection card title uses the baseline heading size", () => {
  checkDeclarations("control-connections.css", ".control-card-head h1", { "font-size": "var(--text-xl)" });
});

test("connection form fields use the baseline small text size", () => {
  checkDeclarations("control-connections.css", ".control-form .field", { "font-size": "var(--text-sm)" });
});
