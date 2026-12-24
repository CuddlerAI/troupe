import { comparisonBase } from "./repository.mjs";
import { execFileSync } from "node:child_process";
import { lstatSync, readFileSync } from "node:fs";
import { extname } from "node:path";
import { pathToFileURL } from "node:url";
import { decodeHTMLStrict } from "entities";
import postcss from "postcss";
import parseValue from "postcss-value-parser";
import ts from "typescript";

const debtFile = "scripts/ui-ux-debt.json";
const iconGlyphs = /[⚙⊞✕×←→↻↑↓▴▾◂▸✓■‹›−↗●]\uFE0F?/gu;
const unknownOperand = "\uFFFC";
const strictHunkRules = new Set(["raw-color", "font-size-token", "raw-radius", "fixed-drag-region", "undefined-var"]);
const fixes = {
  "text-icon": "Use the shared vector <Icon /> component.",
  "font-size": "Use the five standard sizes (11/12/13/15/20px).",
  "bare-dialog": "Use the native <dialog> wrapper shared by all modals.",
  "native-dialog": "Replace bare <dialog> with client/src/modal-dialog.tsx.",
  "reduced-motion": "In the same CSS file add a prefers-reduced-motion: reduce fallback.",
  "raw-color": "Use :root semantic colors from client/src/style.css or color-mix() with those variables. Define new semantic colors in a top-level :root or :root[data-theme] palette.",
  "font-size-token": "Use standard size variables (--text-xs 11px / --text-sm 12px / --text-base 13px / --text-lg 15px / --text-xl 20px).",
  "raw-radius": "Use standard radii (--radius-sm 6px / --radius-md 8px / --radius-lg 10px / --radius-xl 12px), 999px, 50%, 0 or inherit.",
  "fixed-drag-region": "Add -webkit-app-region: no-drag in this block or pointer-events: none for pass-through containers.",
  "undefined-var": "Define this custom property in :root in client/src/style.css (or locally) or replace it with an existing :root semantic variable.",
};

const namedColors = new Set(`
  aliceblue antiquewhite aqua aquamarine azure beige bisque black blanchedalmond blue blueviolet brown burlywood
  cadetblue chartreuse chocolate coral cornflowerblue cornsilk crimson cyan darkblue darkcyan darkgoldenrod
  darkgray darkgreen darkgrey darkkhaki darkmagenta darkolivegreen darkorange darkorchid darkred darksalmon
  darkseagreen darkslateblue darkslategray darkslategrey darkturquoise darkviolet deeppink deepskyblue dimgray
  dimgrey dodgerblue firebrick floralwhite forestgreen fuchsia gainsboro ghostwhite gold goldenrod gray green
  greenyellow grey honeydew hotpink indianred indigo ivory khaki lavender lavenderblush lawngreen lemonchiffon
  lightblue lightcoral lightcyan lightgoldenrodyellow lightgray lightgreen lightgrey lightpink lightsalmon
  lightseagreen lightskyblue lightslategray lightslategrey lightsteelblue lightyellow lime limegreen linen magenta
  maroon mediumaquamarine mediumblue mediumorchid mediumpurple mediumseagreen mediumslateblue mediumspringgreen
  mediumturquoise mediumvioletred midnightblue mintcream mistyrose moccasin navajowhite navy oldlace olive olivedrab
  orange orangered orchid palegoldenrod palegreen paleturquoise palevioletred papayawhip peachpuff peru pink plum
  powderblue purple rebeccapurple red rosybrown royalblue saddlebrown salmon sandybrown seagreen seashell sienna
  silver skyblue slateblue slategray slategrey snow springgreen steelblue tan teal thistle tomato turquoise violet
  wheat white whitesmoke yellow yellowgreen
`.trim().split(/\s+/));
const colorProperty = /^--|(?:^|-)color$|^(?:-(?:webkit|moz)-)?(?:background|border|outline|column-rule|text-decoration|text-emphasis|caret|fill|stroke|box-shadow|text-shadow|text-stroke)(?:-|$)/;
const radiusProperty = /^border-(?:(?:top|bottom)-(?:left|right)-|(?:start|end)-(?:start|end)-)?radius$/;

function hasRawColor(nodes, checkNames) {
  return nodes.some(node => {
    const value = node.value.toLowerCase();
    if (node.type === "word") {
      return /^#(?:[a-f0-9]{3,4}|[a-f0-9]{6}|[a-f0-9]{8})$/.test(value) || (checkNames && namedColors.has(value));
    }
    if (node.type !== "function" || value === "url") return false;
    if (/^(?:rgba?|hsla?|hwb|lab|lch|oklab|oklch|color)$/.test(value)) return true;
    return hasRawColor(node.nodes, checkNames || /(?:-gradient|^color-mix|^light-dark|^drop-shadow)$/.test(value));
  });
}

function containsVar(node) {
  return node.type === "function" && (node.value.toLowerCase() === "var" || node.nodes.some(containsVar));
}

function hasFixedPixels(nodes, allowed, onlyFallbacks = false) {
  return nodes.some(node => {
    if (node.type === "function") {
      const name = node.value.toLowerCase();
      if (name === "var") return hasFixedPixels(node.nodes, allowed);
      const variableCalc = name === "calc" && node.nodes.some(containsVar);
      return hasFixedPixels(node.nodes, allowed, onlyFallbacks || variableCalc);
    }
    if (onlyFallbacks || node.type !== "word") return false;
    const dimension = parseValue.unit(node.value);
    if (!dimension || dimension.unit.toLowerCase() !== "px") return false;
    return !allowed.includes(Number(dimension.number));
  });
}

function checkFixedRegion(block, report) {
  const effective = new Map();
  for (const node of block.nodes) {
    if (node.type !== "decl") continue;
    const prop = node.prop.toLowerCase();
    if (prop !== "position" && prop !== "pointer-events" && prop !== "-webkit-app-region") continue;
    if (node.important || !effective.get(prop)?.important) effective.set(prop, node);
  }
  const value = prop => effective.get(prop)?.value.trim().toLowerCase();
  if (value("position") === "fixed" && value("pointer-events") !== "none" && value("-webkit-app-region") !== "no-drag") {
    report("fixed-drag-region", effective.get("position").source.start.line);
  }
}

const customPropertyName = /^--[A-Za-z0-9_-]+$/;

function collectCssDefinedVars(file, source, defined) {
  const root = postcss.parse(source, { from: file });
  root.walkDecls(decl => {
    if (decl.prop.startsWith("--")) defined.add(decl.prop);
  });
}

function collectScriptDefinedVars(file, source, defined) {
  if (!source.includes("--")) return;
  const kind = file.endsWith(".tsx") ? ts.ScriptKind.TSX : ts.ScriptKind.TS;
  const root = ts.createSourceFile(file, source, ts.ScriptTarget.Latest, false, kind);
  function visit(node) {
    if (ts.isPropertyAssignment(node) && ts.isStringLiteralLike(node.name) && customPropertyName.test(node.name.text)) {
      defined.add(node.name.text);
    } else if (
      ts.isCallExpression(node)
      && ts.isPropertyAccessExpression(node.expression)
      && node.expression.name.text === "setProperty"
      && node.arguments.length >= 1
      && ts.isStringLiteralLike(node.arguments[0])
      && customPropertyName.test(node.arguments[0].text)
    ) {
      defined.add(node.arguments[0].text);
    }
    ts.forEachChild(node, visit);
  }
  visit(root);
}

function hasUndefinedVar(nodes, definedVars) {
  let found = false;
  function walk(list) {
    for (const node of list) {
      if (node.type !== "function") continue;
      if (node.value.toLowerCase() === "var") {
        const first = node.nodes.find(child => child.type === "word");
        if (first && first.value.startsWith("--") && !definedVars.has(first.value)) found = true;
      }
      walk(node.nodes);
    }
  }
  walk(nodes);
  return found;
}

function scanCss(file, source, report, definedVars) {
  const root = postcss.parse(source, { from: file });
  root.walk(node => {
    if (node.nodes) return checkFixedRegion(node, report);
    if (node.type !== "decl") return;
    const palette = file === "client/src/style.css" && node.parent.parent === root && node.parent.selector;
    const prop = node.prop.toLowerCase();
    const line = node.source.start.line;
    const { nodes } = parseValue(node.value);
    if (definedVars && hasUndefinedVar(nodes, definedVars)) report("undefined-var", line);
    if (palette && palette.toLowerCase() === ":root") return;
    const themeColor = palette && /^:root\[data-theme=(["']?)(?:light|dark)\1\]$/i.test(palette) && node.prop.startsWith("--");
    if (!themeColor && hasRawColor(nodes, colorProperty.test(prop))) report("raw-color", line);
    if (prop === "font" || prop === "font-size") {
      const end = nodes.findIndex(token => token.type === "div" || token.type === "string");
      if (hasFixedPixels(end === -1 ? nodes : nodes.slice(0, end), [0])) report("font-size-token", line);
    }
    if (radiusProperty.test(prop) && hasFixedPixels(nodes, [0, 999])) report("raw-radius", line);
  });
  root.walkDecls(/^(font|font-size)$/i, decl => {
    for (const token of parseValue(decl.value).nodes) {
      if (token.type === "div" || token.type === "string") return;
      if (token.type !== "word") continue;
      const dimension = parseValue.unit(token.value);
      if (!dimension || dimension.unit.toLowerCase() !== "px") continue;
      const px = Number(dimension.number);
      if (px < 11 || !Number.isInteger(px)) report("font-size", decl.source.start.line);
      return;
    }
  });
  let keyframes;
  let reduced = false;
  root.walkAtRules(/^(keyframes|media)$/i, rule => {
    if (rule.name.toLowerCase() === "keyframes") keyframes ??= rule;
    else reduced ||= postcss.list.comma(rule.params).some(query =>
      !/\bnot\b/i.test(query) && /\(\s*prefers-reduced-motion\s*:\s*reduce\s*\)/i.test(query)
    );
  });
  if (keyframes && !reduced) report("reduced-motion", keyframes.source.start.line);
}

const isTextToken = node => ts.isStringLiteralLike(node) || ts.isTemplateLiteralToken(node);

function* joinedParts(operands) {
  const values = operands.map(operand => isTextToken(operand) ? operand.text : unknownOperand);
  for (const [i, operand] of operands.entries()) {
    const before = values.slice(0, i).join("");
    const after = values.slice(i + 1).join("");
    for (const { node, text, prefix = "", suffix = "" } of literalParts(operand)) {
      yield { node, text, prefix: before + prefix, suffix: suffix + after };
    }
  }
}

function* literalParts(node) {
  if (!node) return;
  if (ts.isJsxText(node) || isTextToken(node)) {
    const inMarkup = ts.isJsxText(node) || ts.isJsxAttribute(node.parent);
    yield { node, text: inMarkup ? decodeHTMLStrict(node.text) : node.text };
  } else if (ts.isJsxExpression(node) || ts.isParenthesizedExpression(node) || ts.isAsExpression(node)) {
    yield* literalParts(node.expression);
  } else if (ts.isConditionalExpression(node)) {
    yield* literalParts(node.whenTrue);
    yield* literalParts(node.whenFalse);
  } else if (ts.isBinaryExpression(node)) {
    if (node.operatorToken.kind === ts.SyntaxKind.PlusToken) {
      yield* joinedParts([node.left, node.right]);
    } else if ([ts.SyntaxKind.BarBarToken, ts.SyntaxKind.QuestionQuestionToken].includes(node.operatorToken.kind)) {
      yield* literalParts(node.left);
      yield* literalParts(node.right);
    } else if (node.operatorToken.kind === ts.SyntaxKind.AmpersandAmpersandToken) {
      yield* literalParts(node.right);
    }
  } else if (ts.isTemplateExpression(node)) {
    yield* joinedParts([node.head, ...node.templateSpans.flatMap(span => [span.expression, span.literal])]);
  }
}

function attributeMatches(tag, name, matches) {
  return tag.attributes.properties.find(attr => {
    if (!ts.isJsxAttribute(attr) || attr.name.getText() !== name) return false;
    const value = attr.initializer;
    if (!value || value.expression?.kind === ts.SyntaxKind.TrueKeyword) return matches("true");
    return [...literalParts(value)].some(({ text, prefix = "", suffix = "" }) => matches(prefix + text + suffix));
  });
}

function hasTrueAttribute(tag, name) {
  return !!attributeMatches(tag, name, text => text === "true");
}

function scanTsx(file, source, report) {
  const root = ts.createSourceFile(file, source, ts.ScriptTarget.Latest, true, ts.ScriptKind.TSX);
  const lineAt = offset => root.getLineAndCharacterOfPosition(offset).line + 1;
  function scanChild(child) {
    const glyphs = [...literalParts(child)].flatMap(part =>
      [...part.text.matchAll(iconGlyphs)].map(match => ({ ...part, match }))
    );
    if (!glyphs.length) return;
    let iconSlot = false;
    for (let parent = child.parent; parent; parent = parent.parent) {
      if (!ts.isJsxElement(parent)) continue;
      const tag = parent.openingElement;
      const name = tag.tagName.getText();
      if (["title", "desc", "code", "pre"].includes(name)) return;
      iconSlot ||= ["a", "button", "summary"].includes(name) || name.endsWith("Button") ||
        !!attributeMatches(tag, "role", text => text === "button") || hasTrueAttribute(tag, "aria-hidden");
    }
    const siblings = child.parent.children;
    const index = siblings.indexOf(child);
    const previousValue = index > 0 && ts.isJsxExpression(siblings[index - 1]);
    const nextValue = index + 1 < siblings.length && ts.isJsxExpression(siblings[index + 1]);
    for (const { node, text, match, prefix = "", suffix = "" } of glyphs) {
      const precedingText = text.slice(0, match.index);
      const before = (prefix + precedingText).trim();
      const after = (text.slice(match.index + match[0].length) + suffix).trim();
      const standalone = !before && !after;
      const separator = (before || previousValue) && (after || nextValue);
      if (!standalone && !iconSlot) continue;
      if (match[0].startsWith("×") && (!iconSlot || separator || /\d$/.test(before) || /^\d/.test(after))) continue;
      if (/[←→]/.test(match[0]) && separator) continue;
      const line = ts.isJsxText(node) ? lineAt(node.pos) + precedingText.split("\n").length - 1 : lineAt(node.getStart());
      report("text-icon", line);
    }
  }
  function visit(node) {
    if (ts.isJsxOpeningElement(node) || ts.isJsxSelfClosingElement(node)) {
      if (node.tagName.getText() === "dialog") {
        if (file !== "client/src/modal-dialog.tsx") report("native-dialog", lineAt(node.getStart()));
      } else {
        const modalRole = hasTrueAttribute(node, "aria-modal") &&
          attributeMatches(node, "role", text => text === "dialog" || text === "alertdialog");
        const attr = modalRole || attributeMatches(node, "className", text =>
          text.split(/\s+/).some(token => token === "modal-backdrop" || token === "ob-overlay")
        );
        if (attr) report("bare-dialog", lineAt(attr.getStart()));
      }
    } else if (ts.isJsxText(node) || (ts.isJsxExpression(node) && !ts.isJsxAttribute(node.parent))) {
      scanChild(node);
    }
    ts.forEachChild(node, visit);
  }
  visit(root);
}

export function scanUi(file, source, options = {}) {
  const findings = [];
  if (file.endsWith(".css")) scanCss(file, source, (rule, line) => findings.push({ rule, line }), options.definedVars);
  else scanTsx(file, source, (rule, line) => findings.push({ rule, line }));
  return findings;
}

function addedFindings(rule, matches, prior, hunks) {
  if (rule === "reduced-motion" || !hunks.length || !matches.length) return [];
  if (!strictHunkRules.has(rule)) {
    return hunks.flatMap(({ oldLine, oldCount, newLine, newCount }) => {
      const added = matches.filter(hit => hit.line >= newLine && hit.line < newLine + newCount);
      const removed = prior.filter(hit => hit.line >= oldLine && hit.line < oldLine + oldCount);
      return added.length > removed.length ? added : [];
    });
  }
  const remaining = new Map();
  for (const { line } of prior) remaining.set(line, (remaining.get(line) ?? 0) + 1);
  return matches.filter(({ line }) => {
    let oldLine = line;
    for (const { oldCount, newLine, newCount } of hunks) {
      const start = newCount === 0 ? newLine + 1 : newLine;
      if (line < start) break;
      if (line < start + newCount) return true;
      oldLine += oldCount - newCount;
    }
    const count = remaining.get(oldLine);
    if (!count) return true;
    remaining.set(oldLine, count - 1);
    return false;
  });
}

function readGitBlobs(base, files) {
  if (!files.length) return new Map();
  const input = files.map(file => `${base}:${file}\n`).join("");
  const raw = execFileSync("git", ["cat-file", "--batch"], { input, maxBuffer: 64 * 1024 * 1024 });
  const contents = new Map();
  let offset = 0;
  for (const file of files) {
    const newline = raw.indexOf(10, offset);
    if (newline === -1) break;
    const header = raw.subarray(offset, newline).toString("utf8");
    offset = newline + 1;
    if (header.endsWith(" missing")) continue;
    const size = Number(header.split(" ")[2]);
    contents.set(file, raw.subarray(offset, offset + size).toString("utf8"));
    offset += size + 1;
  }
  return contents;
}

function check() {
  const git = (...args) => execFileSync("git", args, { encoding: "utf8", maxBuffer: 16 * 1024 * 1024 });
  const paths = (...args) => git(...args, "-z", "--", "client/src").split("\0").filter(Boolean);
  const { base, error } = comparisonBase();
  if (error) return [error];
  const changed = new Set(paths("diff", "--no-renames", "--name-only", base));
  const existing = new Set(paths("ls-tree", "-r", "--name-only", base));
  const renames = paths("diff", "--find-renames=100%", "--diff-filter=R", "--name-status", base);
  const original = new Map();
  for (let i = 0; i < renames.length; i += 3) {
    const [, from, to] = renames.slice(i, i + 3);
    if (extname(from) === extname(to)) original.set(to, from);
  }
  const renamedAway = new Set(original.values());
  const debt = JSON.parse(readFileSync(debtFile, "utf8"));
  const allWorking = paths("ls-files", "--cached", "--others", "--exclude-standard");
  const scoped = new Set(allWorking.filter(file => /\.(tsx|css)$/.test(file)));
  const workingDefined = new Set();
  for (const file of allWorking) {
    if (!/\.(css|tsx|ts)$/.test(file) || !lstatSync(file, { throwIfNoEntry: false })?.isFile()) continue;
    const source = readFileSync(file, "utf8");
    if (file.endsWith(".css")) collectCssDefinedVars(file, source, workingDefined);
    else collectScriptDefinedVars(file, source, workingDefined);
  }
  const workingOptions = scoped.has("client/src/style.css") || workingDefined.size > 0 ? { definedVars: workingDefined } : {};
  let baseOptionsCache;
  function getBaseOptions() {
    if (baseOptionsCache !== undefined) return baseOptionsCache;
    const baseFiles = [...existing].filter(file => /\.(css|tsx|ts)$/.test(file));
    const blobs = readGitBlobs(base, baseFiles);
    const baseDefined = new Set();
    for (const [file, source] of blobs) {
      if (file.endsWith(".css")) collectCssDefinedVars(file, source, baseDefined);
      else collectScriptDefinedVars(file, source, baseDefined);
    }
    baseOptionsCache = existing.has("client/src/style.css") || baseDefined.size > 0 ? { definedVars: baseDefined } : {};
    return baseOptionsCache;
  }
  const files = new Set([...scoped, ...Object.values(debt).flatMap(Object.keys)]);
  const errors = [];
  for (const file of [...files].sort()) {
    const actual = scoped.has(file) && lstatSync(file, { throwIfNoEntry: false })?.isFile()
      ? scanUi(file, readFileSync(file, "utf8"), workingOptions) : [];
    const before = original.get(file) ?? file;
    let baseline = [];
    let hunks = [];
    if (actual.length && existing.has(before) && !(before === file && renamedAway.has(file))) {
      const needsBaseCss = file.endsWith(".css") && actual.some(hit => hit.rule === "undefined-var");
      if (before !== file && file.endsWith(".css")) baseline = scanUi(before, git("show", `${base}:${before}`), getBaseOptions());
      else if ((before !== file || !changed.has(file)) && !needsBaseCss) baseline = actual;
      else if (!changed.has(file) && needsBaseCss) baseline = scanUi(before, git("show", `${base}:${before}`), getBaseOptions());
      else {
        baseline = scanUi(file, git("show", `${base}:${file}`), file.endsWith(".css") ? getBaseOptions() : {});
        const diff = git("diff", "--no-ext-diff", "--no-color", "--unified=0", "--ignore-space-at-eol", base, "--", file);
        hunks = [...diff.matchAll(/^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@/gm)].map(match => ({
          oldLine: Number(match[1]), oldCount: Number(match[2] ?? 1),
          newLine: Number(match[3]), newCount: Number(match[4] ?? 1),
        }));
      }
    }
    for (const [rule, fix] of Object.entries(fixes)) {
      const matches = actual.filter(hit => hit.rule === rule);
      const recorded = debt[rule]?.[file] ?? 0;
      const prior = baseline.filter(hit => hit.rule === rule);
      const ceiling = prior.length;
      const additions = addedFindings(rule, matches, prior, hunks);
      if (matches.length === recorded && recorded <= ceiling && !additions.length) continue;
      const limit = matches.length ? `  base limit ${ceiling}` : "";
      errors.push(`${file} [${rule}] actual ${matches.length}  debt ${recorded}${limit}`);
      if (matches.length > recorded || matches.length > ceiling || additions.length) {
        for (const { line } of additions.length ? additions : matches) errors.push(`${file}:${line} [${rule}] ${fix}`);
      }
      if (matches.length < recorded) errors.push(`${debtFile} ${rule} ${file} lower to ${matches.length}.`);
    }
  }
  return errors;
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const errors = check();
  for (const message of errors) console.error(message);
  process.exitCode = Number(errors.length > 0);
}
