const assert = require("node:assert/strict");
const { execFileSync, spawnSync } = require("node:child_process");
const { mkdirSync, mkdtempSync, rmSync, writeFileSync } = require("node:fs");
const path = require("node:path");
const test = require("node:test");

const checker = path.resolve(__dirname, "../../scripts/check-ui-ux-guardrails.mjs");
const scanner = import(checker);
const view = "client/src/views/task.tsx";
const style = "client/src/views/task.css";
const theme = "client/src/style.css";
const debtFile = "scripts/ui-ux-debt.json";

async function linesFor(file, lines, rule) {
  const { scanUi } = await scanner;
  return scanUi(file, lines.join("\n")).filter(hit => hit.rule === rule).map(hit => hit.line);
}

test("rendered glyphs, conditional labels and nested close buttons report their source lines", async () => {
  const glyphs = ["⚙", "⊞", "✕", "↻", "←", "→", "↑", "▸", "▾", "✓"];
  const cases = [
    ...glyphs.map(glyph => `<span>${glyph}</span>`),
    "<button>← Back</button>",
    "<button>Focus →</button>",
    '<button>{busy ? "Pending" : "↻ Rescan"}</button>',
    '<span aria-hidden="true">{open ? "▾" : "▸"}</span>',
    "<button><span>{item.name}</span> ×</button>",
    '<div role="button"><span>&times;</span></div>',
    '<span>{ready && "✓"}</span>',
    "<span>",
    "  &#x2699;",
    "</span>",
  ];
  const expected = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 14, 15, 16, 17, 19];
  assert.deepEqual(await linesFor(view, ["<>", ...cases, "</>"], "text-icon"), expected.map(line => line + 1));
});

test("direction pairs, button actions and the selected option dot report each rendered glyph", async () => {
  const lines = [
    '<span aria-hidden="true">{open ? "▴" : "▾"}</span>',
    '<button>◂</button>', '<button>↓</button>', '<button>■</button>',
    '<button>‹</button>', '<button>›</button>', '<button>−</button>',
    '<button><span>Open task board ↗</span></button>',
    '<button role="option">{selected && <span aria-hidden="true">●</span>}</button>',
  ];
  assert.deepEqual(await linesFor(view, ["<>", ...lines, "</>"], "text-icon"), [2, 2, 3, 4, 5, 6, 7, 8, 9, 10]);
});

test("icon slots include boolean aria-hidden, close labels and concatenated strings", async () => {
  const lines = [
    '<span aria-hidden>↻ Refresh</span>',
    '<span aria-hidden={true}>↻ Refresh</span>',
    '<span aria-hidden="true">×</span>',
    '<a>× Close</a>',
    '<button>× Close</button>',
    '<button>{"↻ " + label}</button>',
    '<button>{label + " ↗"}</button>',
  ];
  assert.deepEqual(await linesFor(view, ["<>", ...lines, "</>"], "text-icon"), lines.map((_, i) => i + 2));
});

test("prose, paths, source strings, metadata and multiplication are not icons", async () => {
  const lines = [
    'const selector = "✕";', "const page = <>",
    "<p>Project · Session · Team</p>",
    "<button>Settings → Machines</button>",
    '<p>{models.join(" → ")}</p>',
    '<button title="✕" onClick={() => hide("×")}>Close</button>',
    '<p>{mode === "✓" ? "Ready" : "Wait"}</p>',
    "<title>{from} → {to}</title>",
    "<button>a × b</button>",
    "<button>{w} × {h}</button>",
    "<small>{w}×{h}</small>",
    "<p>×</p>",
    "<button>2×</button>",
    "<button>2×3</button>",
    "<button>{w}×{h}</button>",
    "<button>a × {h}</button>",
    "<button>{w} × b</button>",
    '<span aria-hidden>{w} × {h}</span>',
    '<span aria-hidden={false}>↻ Refresh</span>',
    '<span aria-hidden="false">×</span>',
    '<p>Verified ● selected</p>',
    '<button>{w + " × " + h}</button>',
    '<button>{"Settings → " + destination}</button>',
    "<span>{first} → {second}</span>",
    "</>;",
  ];
  assert.deepEqual(await linesFor(view, lines, "text-icon"), []);
});

test("modal roles and exact overlay classes flag each non-native container once", async () => {
  const elements = [
    '<section role="dialog" aria-modal="true" />',
    '<section aria-modal="true" role="alertdialog" />',
    '<section aria-modal={true} role={"alertdialog"} />',
    '<section aria-modal role="dialog" />',
    '<div role="dialog" aria-modal="true" className="sheet modal-backdrop" />',
    '<div className={`modal-backdrop ${theme}`} />',
    '<aside className={open ? "sheet ob-overlay" : "sheet"} />',
    '<div className={`sheet${open ? " modal-backdrop" : ""}`} />',
    '<div className="ob-overlay" />',
  ];
  assert.deepEqual(await linesFor(view, ["<>", ...elements, "</>"], "bare-dialog"), elements.map((_, i) => i + 2));
});

test("the bare-dialog rule ignores non-modal popovers, inline panels and native dialogs", async () => {
  const lines = [
    'const selector = \'[role="dialog"], .modal-backdrop\';',
    "const page = <>",
    '<section role="dialog" className="context-usage-details" />',
    '<section className="control-menu" role="dialog" />',
    '<section className="home-team-panel" role="dialog" />',
    '<section role="dialog" aria-modal="false" />',
    '<section role="alertdialog" aria-modal={false} />',
    '<section aria-modal="true"><div role="alertdialog" /></section>',
    '<dialog role="alertdialog" aria-modal="true" className="modal-backdrop ob-overlay" />',
    '<div className="modal-backdrop-extra not-ob-overlay" />',
    '<div className={`modal-backdrop${suffix}`} data-role="dialog" />',
    '<div className={"modal-backdrop" + suffix} />',
    "</>;",
  ];
  assert.deepEqual(await linesFor(view, lines, "bare-dialog"), []);
});

test("only the shared modal component can render a native dialog", async () => {
  const lines = ["const page = <>", "<ModalDialog />", "<dialog open />", "<dialog>Content</dialog>", "</>;"];
  assert.deepEqual(await linesFor(view, lines, "native-dialog"), [3, 4]);
  assert.deepEqual(await linesFor("client/src/views/modal-dialog.tsx", lines, "native-dialog"), [3, 4]);
  assert.deepEqual(await linesFor("client/src/modal-dialog.tsx", lines, "native-dialog"), []);
});

test("PostCSS reports fixed subminimum and fractional font sizes, including nested declarations", async () => {
  const bad = ["9px", "10px", "10.5px", "11.5px", "12.50PX", "13.5px !important", "11.25px", "12.2px"];
  const good = ["0", "11px", "12px", "13px", "14px", "15px", "20px", "1em", "calc(10px + 1vw)", "var(--text-xs)"];
  const lines = [
    "@media screen {",
    ...[...bad, ...good].map(value => `.text { font-size: ${value}; }`),
    '.text { --font-size: 9px; padding: 10px; content: "font-size: 9px"; }',
    "}",
  ];
  assert.deepEqual(await linesFor(style, lines, "font-size"), bad.map((_, i) => i + 2));
});

test("font shorthand checks the size token independently of line height, functions and quoted families", async () => {
  const bad = ["600 10px var(--font-mono)", "10.5px/1.4 monospace", 'italic 600 11.25px / 16px "Code"', "12.2px sans-serif"];
  const good = [
    '600 12px/9px "10px"', "italic 13px / 11.25px serif", '12px "Small 9px Label"',
    'var(--size, 9px)/10.5px monospace', 'calc(10px + 1vw) "11.25px"', '1em/9px serif', 'inherit',
  ];
  const lines = [...bad, ...good].map(value => `.text { font: ${value}; }`);
  assert.deepEqual(await linesFor(style, lines, "font-size"), bad.map((_, i) => i + 1));
});

test("motion debt counts files and requires a positive reduce media query in that stylesheet", async () => {
  const frames = ["a { color: red }", "@keyframes spin {}", "@keyframes slide {}"];
  for (const query of ["", "@media (prefers-reduced-motion: no-preference) {}", "@media not (prefers-reduced-motion: reduce) {}"]) {
    assert.deepEqual(await linesFor(style, [...frames, query], "reduced-motion"), [2]);
  }
  assert.deepEqual(await linesFor(style, [...frames, "@media print, screen and ( prefers-reduced-motion : reduce ) {}"], "reduced-motion"), []);
  assert.deepEqual(await linesFor(style, ['a { content: "@keyframes spin {}"; }'], "reduced-motion"), []);
});

test("only direct declarations of a top-level :root in style.css can define the theme", async () => {
  const values = "--ink: #abc; font-size: 13px; border-radius: 6px";
  const lines = [
    `:root { ${values} }`,
    `:root, html { ${values} }`,
    `:root.dark { ${values} }`,
    `@media screen { :root { ${values} } }`,
    `:root { .nested { ${values} } }`,
    `.templates-page { ${values} }`,
    `body { ${values} }`,
    `:ROOT { ${values} }`,
    `@font-face { ${values} }`,
  ];
  for (const rule of ["raw-color", "font-size-token", "raw-radius"]) {
    assert.deepEqual(await linesFor(theme, lines, rule), [2, 3, 4, 5, 6, 7, 9]);
    assert.deepEqual(await linesFor("client/src/views/style.css", lines, rule), [1, 2, 3, 4, 5, 6, 7, 8, 9]);
  }
  assert.deepEqual(await linesFor(theme, [":root { font-size: 9px }"], "font-size"), [1]);
  assert.deepEqual(await linesFor(theme, [":root { position: fixed }"], "fixed-drag-region"), [1]);
});

test("theme palettes allow only top-level custom colors in the main stylesheet", async () => {
  const lines = [
    ':root[data-theme="light"] { --ink: #111 }',
    ":root[data-theme='dark'] { --ink: white }",
    ":root[data-theme=light] { --ink: rgb(20 20 20) }",
    ":root[data-theme=auto] { --ink: #111 }",
    ":root[data-theme=light] .card { --ink: red }",
    ":root[data-theme=light], body { --ink: #111 }",
    "@media screen { :root[data-theme=dark] { --ink: #111 } }",
    ":root[data-theme=dark] { .nested { --ink: #111 } }",
    ":root[data-theme=light] { color: #111; font-size: 13px; border-radius: 6px }",
  ];
  assert.deepEqual(await linesFor(theme, lines, "raw-color"), [4, 5, 6, 7, 8, 9]);
  assert.deepEqual(await linesFor(style, lines, "raw-color"), [1, 2, 3, 4, 5, 6, 7, 8, 9]);
  for (const rule of ["font-size-token", "raw-radius"]) assert.deepEqual(await linesFor(theme, lines, rule), [9]);
});

test("raw colors count declarations, including nested functions, named colors and variable fallbacks", async () => {
  const bad = [
    ...["#abc", "#A12e", "#112233", "#9876ABcd"].map(value => `--ink: ${value}`),
    "color: rgb(1 2 3)", "background: RGBA(0,0,0,.5)", "border: 1px solid hsl(120 50% 20%)",
    "fill: hsla(0,0%,0%,.5)", "stroke: hwb(0 10% 20%)", "outline-color: lab(20% 0 0)",
    "stop-color: lch(40% 20 35)", "--bg: oklab(25% 0 0)", "box-shadow: 0 0 1px oklch(60% 0 0)",
    "background-image: linear-gradient(white, #aaa, rgba(1,2,3,.5))", "color: color-mix(in srgb, var(--fg), red)",
    "box-shadow: 0 1px #000, 0 2px #fff", "border-inline-start: 1px solid BLACK",
    "text-decoration: underline gray", "fill: url(#abc) navy", "filter: drop-shadow(0 0 2px grey)",
    "background: white", "color: var(--ink, #123)", "--local: RebeccaPurple", "--other: var(--accent, lime)",
    "-webkit-box-shadow: 0 0 2px black", "scrollbar-color: darkgrey transparent", "column-rule: 1px solid blue",
  ];
  const lines = bad.map(value => `.templates-page { ${value} }`);
  lines.push(".two { color: red; border-color: blue }");
  assert.deepEqual(await linesFor(style, lines, "raw-color"), [...lines.map((_, i) => i + 1), lines.length]);
});

test("raw colors ignore keywords, references, strings, URLs and identifiers outside color properties", async () => {
  const lines = [
    ...["var(--red)", "transparent", "currentColor", "inherit", "initial", "unset", "revert", "none",
      "color-mix(in srgb, var(--foreground) 6%, transparent)", "color-mix(in oklab, currentColor, var(--bg))",
      "var(--ink, var(--foreground))"].map(value => `.text { color: ${value} }`),
    "#abc { fill: url(#abc); stroke: url(#abcdef); background: URL(#abcd) }",
    '.icon { background-image: url("data:image/svg+xml,#abcdef"); --svg: url(#11223344) }',
    '.text { content: "#1"; --label: "red #fff rgb(1 2 3)"; content: "#fff" }',
    ".text { animation: red 1s; font-family: Black; transition-property: color; --red: var(--white) }",
  ];
  assert.deepEqual(await linesFor(style, lines, "raw-color"), []);
});

test("color() is a raw color even inside a mix or variable fallback", async () => {
  const lines = [
    ".text { color: color(srgb 1 0 0) }",
    ".card { --ink: COLOR(display-p3 1 0 0 / 50%) }",
    ".label { color: color-mix(in srgb, var(--ink), color(srgb 1 0 0)) }",
    ".badge { background: var(--bg, color(srgb 0 0 0)) }",
    '.text { content: "color(srgb 1 0 0)" }',
    ":root { --accent: color(srgb 1 0 0) }",
  ];
  assert.deepEqual(await linesFor(theme, lines, "raw-color"), [1, 2, 3, 4]);
  assert.deepEqual(await linesFor(style, lines, "raw-color"), [1, 2, 3, 4, 6]);
});

test("font-size-token checks fixed sizes but ignores shorthand line height, families and variable calculations", async () => {
  const bad = [
    ...["9px", "10.5px", "11px", "12px", "13px", "14px", "15px", "16px", "18px", "19px", "20PX !important",
      "calc(12px + 1vw)", "var(--size, 13px)", "clamp(11px, 1em, 15px)"].map(value => `font-size: ${value}`),
    "font: italic 600 12px/1.4 monospace", 'font: bold 18px / 24px "Code"', "font: calc(6px + 6px) serif",
  ];
  const good = [
    ...["xs", "sm", "base", "lg", "xl"].map(size => `font-size: var(--text-${size})`),
    "font-size: 0", "font-size: 0px", "font-size: 1.25em", "font-size: 2rem", "font-size: 125%",
    "font-size: calc(8px + 16px * var(--h))", "font-size: calc(2px + max(1em, var(--h)))",
    'font: italic 1em/12px "13px"', "font: var(--text-sm) / 19px serif", "font: calc(1px + var(--h))/16px serif",
    "line-height: 14px", "--font-size: 13px",
  ];
  const lines = [...bad, ...good].map(value => `.markdown-content { ${value} }`);
  assert.deepEqual(await linesFor(style, lines, "font-size-token"), bad.map((_, i) => i + 1));
});

test("raw-radius checks every axis and physical or logical corner, exempting only variable calc terms", async () => {
  const corners = ["top-left", "top-right", "bottom-left", "bottom-right", "start-start", "start-end", "end-start", "end-end"];
  const bad = [
    ...corners.map(corner => `border-${corner}-radius: 6px`),
    ...["8px", "10px", "12PX", "0 0 2px 0", "50% / 3.5px", "999px 99px", "calc(4px + 1px)",
      "var(--radius-sm, 4px)", "calc(var(--radius-sm) - 1px) 2px"].map(value => `border-radius: ${value}`),
  ];
  const good = [
    ...["sm", "md", "lg", "xl"].map(size => `border-radius: var(--radius-${size})`),
    ...["0", "0px", "999px", "0 50% / 999px 0px", "inherit", "initial", "unset",
      "calc(var(--radius-sm) - 1px) 0 0 calc(var(--radius-sm) - 1px)"].map(value => `border-radius: ${value}`),
    "border-start-end-radius: 50%", "border-width: 3px", "--radius: 2px",
  ];
  const lines = [...bad, ...good].map(value => `.card { ${value} }`);
  assert.deepEqual(await linesFor(style, lines, "raw-radius"), bad.map((_, i) => i + 1));
});

test("variable calculations allow pixel offsets but check nested variable fallbacks", async () => {
  const lines = [
    ".title { font-size: calc(var(--size, 13px)) }",
    ".card { border-radius: calc(var(--radius-sm, 4px) - 1px) }",
    ".title { font: calc(2px + max(1em, var(--size, var(--other, 15px)))) / 22px serif }",
    ".card { border-radius: calc(1px + var(--x, calc(2px + 4px))) }",
    ".kpi { font-size: calc(8px + 16px * var(--h)) }",
    ".card { border-radius: calc(var(--radius-sm) - 1px) }",
    ".pill { border-radius: calc(var(--radius, 999px) - 1px) }",
    ".title { font-size: calc(1px + var(--size, var(--text-sm))) }",
  ];
  assert.deepEqual(await linesFor(style, lines, "font-size-token"), [1, 3]);
  assert.deepEqual(await linesFor(style, lines, "raw-radius"), [2, 4]);
});

test("fixed overlays need no-drag or pointer pass-through in their own block", async () => {
  const lines = [
    ".menu, .popup { -webkit-app-region: no-drag }",
    ".menu {",
    "  position: fixed;",
    "  pointer-events: auto; -webkit-app-region: drag;",
    "}",
    ".popup { position: fixed; .child { pointer-events: none } }",
    "@media screen { .layer { POSITION: FIXED !important; position: fixed } }",
    ".menu { -webkit-app-region: no-drag; position: fixed }",
    ".portal { position: fixed; pointer-events: none !important }",
    ".pass { pointer-events: NONE; position: fixed }",
    ".other { position: sticky; --position: fixed }",
    ".parent { -webkit-app-region: no-drag; & .child { position: fixed } }",
  ];
  assert.deepEqual(await linesFor(style, lines, "fixed-drag-region"), [3, 6, 7, 12]);
});

test("fixed overlays use the last declaration of each property in the block", async () => {
  const lines = [
    ".menu { position: fixed; -webkit-app-region: no-drag; -webkit-app-region: drag }",
    ".portal { pointer-events: none; position: fixed; pointer-events: auto }",
    ".static { position: fixed; position: static }",
    ".sticky { position: fixed; position: sticky }",
    ".menu { position: fixed; -webkit-app-region: drag; -webkit-app-region: no-drag }",
    ".portal { pointer-events: auto; position: fixed; pointer-events: none }",
    ".layer { position: fixed; position: static;",
    "  position: fixed }",
    ".pass { position: fixed; pointer-events: none; -webkit-app-region: no-drag; -webkit-app-region: drag }",
  ];
  assert.deepEqual(await linesFor(style, lines, "fixed-drag-region"), [1, 2, 8]);
});

test("fixed overlays respect important declarations before applying source order", async () => {
  const lines = [
    ".a { position: fixed !important; position: static }",
    ".a { position: fixed; -webkit-app-region: drag !important; -webkit-app-region: no-drag }",
    ".a { position: fixed; pointer-events: auto !important; pointer-events: none }",
    ".a { position: fixed; -webkit-app-region: no-drag !important; -webkit-app-region: drag }",
    ".a { position: fixed; pointer-events: none !important; pointer-events: auto }",
    ".a { position: fixed !important; position: static !important }",
    ".a { position: static !important; position: fixed !important }",
    ".a { position: fixed; pointer-events: none !important; pointer-events: auto !important }",
    ".a { position: fixed; -webkit-app-region: drag !important; -webkit-app-region: no-drag !important }",
  ];
  assert.deepEqual(await linesFor(style, lines, "fixed-drag-region"), [1, 2, 3, 7, 8]);
});

const gitEnv = Object.fromEntries(Object.entries(process.env).filter(([name]) => !name.startsWith("GIT_") && name !== "CONTRACT_BASE"));

function repository(t, files = {}) {
  const cwd = mkdtempSync(path.resolve(__dirname, "../../troupe-ui-ux-"));
  t.after(() => rmSync(cwd, { recursive: true, force: true }));
  const git = (...args) => execFileSync("git", [
    "-c", "user.name=test", "-c", "user.email=test@example.invalid", "-c", "commit.gpgsign=false", ...args,
  ], { cwd, env: gitEnv, encoding: "utf8" }).trim();
  const write = (file, source) => {
    mkdirSync(path.dirname(path.join(cwd, file)), { recursive: true });
    writeFileSync(path.join(cwd, file), source);
  };
  const record = counts => write(debtFile, JSON.stringify(counts));
  function check(status, messages = [], extraEnv = {}) {
    const result = spawnSync(process.execPath, [checker], { cwd, env: { ...gitEnv, ...extraEnv }, encoding: "utf8" });
    assert.equal(result.status, status, result.stderr);
    for (const message of messages) assert.ok(result.stderr.includes(message), result.stderr);
    return result.stderr;
  }
  git("init", "-q", "-b", "feature");
  record({});
  for (const [file, source] of Object.entries(files)) write(file, source);
  git("add", ".");
  git("commit", "-qm", "base");
  git("update-ref", "refs/remotes/origin/main", "HEAD");
  return { check, git, record, write };
}

test("CONTRACT_BASE can select a valid base and explains missing or unrelated history", t => {
  const { git, check } = repository(t);
  git("branch", "valid-base");
  git("update-ref", "-d", "refs/remotes/origin/main");
  check(0, [], { CONTRACT_BASE: "valid-base" });
  check(0);
  check(1, ["origin/missing", "git fetch origin", "CONTRACT_BASE"], { CONTRACT_BASE: "origin/missing" });
  git("branch", "other-history", git("commit-tree", "HEAD^{tree}", "-m", "unrelated"));
  check(1, ["other-history", "common history", "CONTRACT_BASE"], { CONTRACT_BASE: "other-history" });
});

test("an untracked violation of each rule fails with its file, line and fix, even with inflated debt", t => {
  const { check, record, write } = repository(t);
  write(view, '<><span>⚙</span>\n<div role="dialog" aria-modal="true" />\n<dialog /></>');
  write(style, "a { font-size: 10px; }\n@keyframes spin {}");
  write("client/tests/outside.tsx", '<div role="dialog">✕</div>');
  write("client/src/other.ts", 'const sample = "<button>↑</button>";');
  write("client/src/reduce.css", "@media (prefers-reduced-motion: reduce) {}");
  const output = check(1, [view + ":1 [text-icon] Use the shared vector <Icon />", view + ":2 [bare-dialog] Use the native <dialog>",
    view + ":3 [native-dialog] Replace bare <dialog> with client/src/modal-dialog.tsx",
    style + ":1 [font-size] Use the five standard sizes (11/12/13/15/20px)", style + ":2 [reduced-motion] In the same CSS file add"]);
  assert.doesNotMatch(output, /outside\.tsx|other\.ts/);
  record({ "text-icon": { [view]: 1 }, "bare-dialog": { [view]: 1 }, "native-dialog": { [view]: 1 },
    "font-size": { [style]: 1 }, "reduced-motion": { [style]: 1 } });
  check(1, ["debt 1  base limit 0"]);
});

test("per-file, per-rule debt must match both the working tree and its integration ceiling", t => {
  const debt = { "font-size": { [style]: 2 }, "font-size-token": { [style]: 2 } };
  const bad = ".one { font-size: 10px }";
  const base = bad + "\n.two { font-size: 9px }\n";
  const { check, write, record } = repository(t, { [style]: base, [debtFile]: JSON.stringify(debt) });
  check(0);
  write(style, base + ".three { font-size: 12.5px }\n");
  record({ "font-size": { [style]: 3 }, "font-size-token": { [style]: 3 } });
  check(1, [style + ":3", "actual 3  debt 3  base limit 2"]);
  write(style, bad);
  check(1, ["actual 1  debt 3", debtFile, "lower to 1"]);
  record({ "font-size": { [style]: 1 }, "font-size-token": { [style]: 1 } });
  check(0);
  write(style, ".one { font-size: 11px }");
  const cleared = check(1, [style, "actual 0", "debt 1", "lower to 0"]);
  assert.doesNotMatch(cleared, /base limit 0/);
  write(style, "@keyframes spin {}");
  record({ "reduced-motion": { [style]: 1 } });
  check(1, [style + ":1 [reduced-motion]", "base limit 0"]);
});

test("style debt can only decrease and never pays for new violations in the same or another hunk", t => {
  const violations = [
    ".old { color: #fff }",
    ".label { font-size: 13px }",
    ".card { border-radius: 6px }",
    ".menu { position: fixed }",
  ];
  const fixes = {
    "raw-color": ["client/src/style.css", ":root", "color-mix()"],
    "font-size-token": ["--text-xs 11px", "--text-sm 12px", "--text-base 13px", "--text-lg 15px", "--text-xl 20px"],
    "raw-radius": ["--radius-sm 6px", "--radius-md 8px", "--radius-lg 10px", "--radius-xl 12px", "999px", "0", "50%", "inherit"],
    "fixed-drag-region": ["-webkit-app-region: no-drag", "pointer-events: none"],
  };
  const rules = Object.keys(fixes);
  const debt = count => Object.fromEntries(rules.map(rule => [rule, { [style]: count }]));
  const divider = ".spacer { margin: 0 }";
  const base = [...violations, divider].join("\n") + "\n";
  const { check, write, record } = repository(t, { [style]: base, [debtFile]: JSON.stringify(debt(1)) });
  check(0);
  const added = violations.map(line => ".new " + line).join("\n");
  write(style, base + added);
  record(debt(2));
  const output = check(1, rules.map(rule => `[${rule}] actual 2  debt 2  base limit 1`));
  for (const [i, rule] of rules.entries()) {
    const message = output.split("\n").find(line => line.startsWith(`${style}:${i + 6} [${rule}]`));
    for (const hint of fixes[rule]) assert.ok(message?.includes(hint), output);
  }
  record(debt(1));
  write(style, added + "\n" + divider + "\n");
  check(1, rules.map((rule, i) => `${style}:${i + 1} [${rule}]`));
  write(style, divider + "\n" + added);
  check(1, rules.map((rule, i) => `${style}:${i + 2} [${rule}]`));
  write(style, divider);
  check(1, rules.map(rule => `${debtFile} ${rule} ${style} lower to 0`));
  record({});
  check(0);
});

for (const [change, replacement] of [["deleting no-drag", ""], ["overriding no-drag", "  -webkit-app-region: drag;\n"]]) {
  test(`${change} cannot borrow debt from a repaired fixed overlay`, t => {
    const base = ".old { position: fixed }\n.good {\n  position: fixed;\n  -webkit-app-region: no-drag;\n}\n";
    const debt = { "fixed-drag-region": { [style]: 1 } };
    const { check, write } = repository(t, { [style]: base, [debtFile]: JSON.stringify(debt) });
    write(style, ".old { position: fixed; -webkit-app-region: no-drag }\n.good {\n  position: fixed;\n" + replacement + "}\n");
    check(1, [style + ":3 [fixed-drag-region]", "-webkit-app-region: no-drag", "pointer-events: none"]);
  });
}

test("editing a continuation cannot transfer raw-color debt to an unchanged declaration line", t => {
  const base = ".old { color: #fff }\n.good {\n  background:\n    var(--card);\n}\n";
  const debt = { "raw-color": { [style]: 1 } };
  const { check, write } = repository(t, { [style]: base, [debtFile]: JSON.stringify(debt) });
  write(style, ".old {\n  color: var(--foreground);\n}\n.good {\n  background:\n    #123456;\n}\n");
  check(1, [style + ":5 [raw-color]", "client/src/style.css", ":root", "color-mix()"]);
});

test("unchanged debt follows line offsets across insertions and pure deletions", t => {
  const base = ".a { color: red }\n.gap { margin: 0 }\n.b { color: blue; background:\n  var(--card); }\n";
  const debt = { "raw-color": { [style]: 2 } };
  const { check, write } = repository(t, { [style]: base, [debtFile]: JSON.stringify(debt) });
  write(style, ".head { margin: 0 }\n.a { color: red }\n.b { color: blue; background:\n  var(--card); }\n");
  check(0);
  write(style, ".a { color: var(--fg) }\n.b { color: blue; background:\n  #123456; }\n");
  check(1, [style + ":2 [raw-color]", "color-mix()"]);
});

test("renaming the theme file cannot turn previously exempt declarations into recorded debt", t => {
  const { check, git, record } = repository(t, { [theme]: ":root { --ink: #fff; font-size: 12px; border-radius: 8px }" });
  const renamed = "client/src/other.css";
  git("mv", theme, renamed);
  const rules = ["raw-color", "font-size-token", "raw-radius"];
  record(Object.fromEntries(rules.map(rule => [rule, { [renamed]: 1 }])));
  check(1, rules.map(rule => `${renamed}:1 [${rule}]`));
});

test("retiring old debt does not authorize a new violation elsewhere in the same file", t => {
  const old = [".one { font-size: 10px }", ".label { color: red }", ".two { font-size: 12px }"];
  const debt = { "font-size": { [style]: 1 } };
  const { check, write } = repository(t, { [style]: old.join("\n"), [debtFile]: JSON.stringify(debt) });
  write(style, [".one { font-size: 11px }", old[1], ".two { font-size: 9px }"].join("\n"));
  check(1, [style + ":3 [font-size]"]);
});

test("an exact rename carries debt once and a deleted file must retire its recorded debt", t => {
  const renamed = "client/src/renamed.tsx";
  const source = "<button>×</button>";
  const { check, git, record, write } = repository(t, { [view]: source, [debtFile]: JSON.stringify({ "text-icon": { [view]: 1 } }) });
  git("mv", view, renamed);
  record({ "text-icon": { [renamed]: 1 } });
  check(0);
  write(view, source);
  record({ "text-icon": { [renamed]: 1, [view]: 1 } });
  check(1, [view + ":1", "base limit 0"]);
  write(view, "<button>Close</button>");
  git("rm", "-f", renamed);
  record({ "text-icon": { [renamed]: 1 } });
  const cleared = check(1, [renamed, "actual 0", "debt 1", "lower to 0"]);
  assert.doesNotMatch(cleared, /base limit 0/);
  record({});
  check(0);
});

test("a single commit without remotes still rejects new text icons", t => {
  const { git, check, write } = repository(t);
  git("update-ref", "-d", "refs/remotes/origin/main");
  check(0);
  write(view, "<button>×</button>");
  check(1, [view, "text-icon"]);
});

test("undefined-var flags missing custom properties including nested fallbacks while allowing defined CSS and runtime TSX vars", async t => {
  const { scanUi } = await scanner;
  const defined = new Set(["--card", "--blue", "--sidebar-width"]);
  const lines = [
    ".ok { background: var(--card); width: var(--sidebar-width, 300px); }",
    ".bad { background: var(--selected); }",
    ".nested { color: color-mix(in srgb, var(--missing-a) 40%, var(--blue)); }",
    ".fallback { background: var(--card, var(--missing-b)); }",
  ];
  assert.deepEqual(
    scanUi(style, lines.join("\n"), { definedVars: defined }).filter(hit => hit.rule === "undefined-var").map(hit => hit.line),
    [2, 3, 4],
  );

  const { check, write } = repository(t, {
    [theme]: ":root { --card: #171717; --blue: #60a5fa; }\n",
    "client/src/layout.tsx": 'export const panel = (w: number) => ({ "--panel-w": `${w}px` });\n',
    [style]: ".box { background: var(--card); width: var(--panel-w); }\n",
  });
  check(0);
  write(style, ".box { background: var(--card); width: var(--panel-w); }\n.active { background: var(--selected); }\n");
  check(1, [style + ":2 [undefined-var]", ":root", "client/src/style.css"]);
});
