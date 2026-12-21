import { requireBase } from "./repository.mjs";
import { execFileSync, spawnSync } from "node:child_process";
import { existsSync, lstatSync, readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

const root = "crates/trp/src";
const astGrep = fileURLToPath(import.meta.resolve("@ast-grep/cli/ast-grep"));
const debtFile = "scripts/hook-event-debt.json";
const debt = existsSync(debtFile) ? JSON.parse(readFileSync(debtFile, "utf8")) : {};
const HOOK_KEY_READ = /(?:\[\s*"hook_event_name"\s*\]|\.get\(\s*"hook_event_name"\s*\)|\.pointer\(\s*"\/hook_event_name"\s*\))/;
const AGY_KEY = /\bhookEventName\b/;

function loadHookFixture(name) {
  const local = `crates/testkit/fakes/hooks/${name}.json`;
  const path = existsSync(local) ? local : fileURLToPath(new URL(`../${local}`, import.meta.url));
  return JSON.parse(readFileSync(path, "utf8"));
}

const agyEvents = new Set(Object.keys(loadHookFixture("agy")));
const otherEvents = new Set([
  ...Object.keys(loadHookFixture("claude")),
  ...Object.keys(loadHookFixture("codex")),
]);
const crossCliEvents = new Set([...agyEvents].filter(name => otherEvents.has(name)));

const RULES = `
id: test-item
language: rust
rule:
  any:
    - kind: mod_item
      follows:
        kind: attribute_item
        regex: "^#\\\\[cfg\\\\((?:[^)]*[,(\\\\s])?test[),\\\\s].*\\\\]$"
        stopBy:
          not:
            kind: attribute_item
    - kind: function_item
      follows:
        kind: attribute_item
        regex: "^#\\\\[(?:cfg\\\\((?:[^)]*[,(\\\\s])?test[),\\\\s].*|(?:[A-Za-z_][A-Za-z0-9_]*::)*test(?:\\\\(.*\\\\))?)\\\\]$"
        stopBy:
          not:
            kind: attribute_item
---
id: block-item
language: rust
rule:
  kind: block
---
id: binary-eq
language: rust
rule:
  kind: binary_expression
  pattern: $A == $B
---
id: binary-ne
language: rust
rule:
  kind: binary_expression
  pattern: $A != $B
---
id: dual-or
language: rust
rule:
  kind: binary_expression
  regex: "\\\\bhookEventName\\\\b"
  pattern: $A || $B
---
id: dual-and
language: rust
rule:
  kind: binary_expression
  regex: "\\\\bhookEventName\\\\b"
  pattern: $A && $B
---
id: matches-macro
language: rust
rule:
  kind: macro_invocation
  has:
    field: macro
    regex: "^matches$"
---
id: match-expr
language: rust
rule:
  kind: match_expression
---
id: match-pattern
language: rust
rule:
  kind: match_pattern
---
id: let-cond
language: rust
rule:
  kind: let_condition
---
id: let-decl
language: rust
rule:
  kind: let_declaration
`;

function scanAst(source) {
  const run = spawnSync(
    astGrep,
    ["scan", "--inline-rules", RULES, "--stdin", "--json=compact"],
    { input: source, encoding: "utf8", maxBuffer: 16 * 1024 * 1024 },
  );
  if (run.error) throw run.error;
  if (run.status === 1 && !run.stderr) return [];
  if (run.status !== 0) throw Error(run.stderr);
  return JSON.parse(run.stdout || "[]");
}

function containsRange(outer, inner) {
  return outer.start <= inner.start && inner.end <= outer.end;
}

function lineAtOffset(source, offset) {
  let line = 1;
  for (let i = 0; i < offset && i < source.length; i++) {
    if (source.charCodeAt(i) === 10) line++;
  }
  return line;
}

function matchLine(source, sourceBuf, match) {
  const index = match.text.indexOf("hook_event_name");
  if (index >= 0) {
    const startByte = match.range.byteOffset.start;
    const prefix = sourceBuf.subarray(0, startByte).toString("utf8");
    return lineAtOffset(source, prefix.length + index);
  }
  return match.range.start.line + 1;
}

function crossEventsInText(text) {
  const found = [];
  for (const match of text.matchAll(/"([^"\\]*)"/g)) {
    const value = match[1];
    if (crossCliEvents.has(value) && !found.includes(value)) found.push(value);
  }
  return found;
}

function splitTopLevel(text, isSeparator) {
  let depth = 0;
  let inString = false;
  let escaped = false;
  for (let pos = 0; pos < text.length; pos++) {
    const ch = text[pos];
    if (inString) {
      if (escaped) escaped = false;
      else if (ch === "\\") escaped = true;
      else if (ch === '"') inString = false;
      continue;
    }
    if (ch === '"') {
      inString = true;
    } else if (ch === "(" || ch === "[" || ch === "{") {
      depth++;
    } else if (ch === ")" || ch === "]" || ch === "}") {
      depth--;
    } else if (depth === 0 && isSeparator(ch, text, pos)) {
      return [text.slice(0, pos), text.slice(pos + 1)];
    }
  }
  return null;
}

function splitMatchesArgs(text) {
  const open = text.indexOf("!");
  if (open < 0) return null;
  let i = open + 1;
  while (i < text.length && /\s/.test(text[i])) i++;
  const opener = text[i];
  const closer = opener === "(" ? ")" : opener === "[" ? "]" : opener === "{" ? "}" : null;
  if (!closer) return null;
  const inner = text.slice(i + 1, text.lastIndexOf(closer));
  return splitTopLevel(inner, ch => ch === ",");
}

function splitLetCondition(text) {
  const stripped = text.replace(/^let\s+/, "");
  return splitTopLevel(stripped, (ch, s, pos) => ch === "=" && s[pos + 1] !== "=" && s[pos - 1] !== "!");
}

function matchScrutinee(text) {
  const brace = text.indexOf("{");
  if (brace < 0) return "";
  return text.slice(0, brace).replace(/^match\b/, "");
}

function isDirectHookRead(text, aliases) {
  if (AGY_KEY.test(text)) return false;
  if (HOOK_KEY_READ.test(text)) return true;
  const unquoted = text.replace(/"(?:[^"\\]|\\.)*"/g, "");
  for (const name of aliases) {
    if (new RegExp(`(?<!\\.)\\b${name}\\b`).test(unquoted)) return true;
  }
  return false;
}

function parseLetDecl(text) {
  const stripped = text.replace(/^let\s+(?:mut\s+)?/, "");
  const eq = stripped.indexOf("=");
  if (eq < 0) return null;
  const lhs = stripped.slice(0, eq).split(":")[0].trim();
  const rhs = stripped.slice(eq + 1);
  if (!/^[A-Za-z_][A-Za-z0-9_]*$/.test(lhs)) return null;
  if (/^\s*(?:move\s+)?\|/.test(rhs)) return null;
  const tainted = HOOK_KEY_READ.test(rhs) && !AGY_KEY.test(rhs);
  return { name: lhs, tainted };
}

function isNegatedBefore(sourceBuf, byteStart) {
  let pos = byteStart - 1;
  while (pos >= 0 && (sourceBuf[pos] === 32 || sourceBuf[pos] === 9 || sourceBuf[pos] === 10 || sourceBuf[pos] === 13)) {
    pos--;
  }
  return pos >= 0 && sourceBuf[pos] === 33;
}

function unguardedEvents(node, events, duals) {
  return events.filter(event => {
    const paired = duals.some(dual => {
      if (!containsRange(dual.range.byteOffset, node.range.byteOffset)) return false;
      const a = dual.metaVariables?.single?.A;
      const b = dual.metaVariables?.single?.B;
      if (!a || !b) return false;
      const other = containsRange(a.range.byteOffset, node.range.byteOffset) ? b.text : a.text;
      return AGY_KEY.test(other) && other.includes(`"${event}"`);
    });
    return !paired;
  });
}

function findViolations(source) {
  if (!source.includes("hook_event_name")) return [];
  const sourceBuf = Buffer.from(source, "utf8");
  const all = scanAst(source);
  const testRanges = all
    .filter(m => m.ruleId === "test-item")
    .map(m => m.range.byteOffset);
  const inTest = m => testRanges.some(range => containsRange(range, m.range.byteOffset));
  const prod = all.filter(m => !inTest(m));

  const blocks = prod.filter(m => m.ruleId === "block-item");
  const dualOr = prod.filter(m => m.ruleId === "dual-or");
  const dualAnd = prod.filter(m => m.ruleId === "dual-and");
  const matchPatterns = prod.filter(m => m.ruleId === "match-pattern");

  const letDecls = prod
    .filter(m => m.ruleId === "let-decl")
    .map(decl => {
      const parsed = parseLetDecl(decl.text);
      if (!parsed) return null;
      const owner = blocks
        .filter(b => containsRange(b.range.byteOffset, decl.range.byteOffset))
        .sort((a, b) => (a.range.byteOffset.end - a.range.byteOffset.start) - (b.range.byteOffset.end - b.range.byteOffset.start))[0];
      return {
        ...parsed,
        start: decl.range.byteOffset.end,
        end: owner ? owner.range.byteOffset.end : sourceBuf.length,
        ownerStart: owner ? owner.range.byteOffset.start : 0,
      };
    })
    .filter(Boolean);

  const aliasBindings = [];
  for (const decl of letDecls) {
    if (!decl.tainted) continue;
    const shadowedAt = letDecls
      .filter(
        other =>
          other !== decl &&
          other.name === decl.name &&
          other.ownerStart === decl.ownerStart &&
          other.start > decl.start &&
          other.start < decl.end,
      )
      .map(other => other.start)
      .sort((a, b) => a - b)[0];
    aliasBindings.push({
      name: decl.name,
      start: decl.start,
      end: shadowedAt ?? decl.end,
    });
  }

  const activeAliasesAt = offset =>
    aliasBindings
      .filter(b => offset >= b.start && offset <= b.end)
      .map(b => b.name);

  const violations = [];
  const seen = new Set();
  const add = (line, events) => {
    if (events.length === 0) return;
    const label = events.join(" / ");
    const key = `${line}:${label}`;
    if (!seen.has(key)) {
      seen.add(key);
      violations.push({ line, event: label });
    }
  };

  for (const m of prod.filter(x => x.ruleId === "binary-eq" || x.ruleId === "binary-ne")) {
    const left = m.metaVariables?.single?.A;
    const right = m.metaVariables?.single?.B;
    if (!left || !right) continue;
    const aliases = activeAliasesAt(m.range.byteOffset.start);
    let events = [];
    if (isDirectHookRead(left.text, aliases)) {
      events = crossEventsInText(right.text);
    } else if (isDirectHookRead(right.text, aliases)) {
      events = crossEventsInText(left.text);
    }
    if (events.length === 0) continue;
    const duals = m.ruleId === "binary-eq" ? dualOr : dualAnd;
    add(matchLine(source, sourceBuf, m), unguardedEvents(m, events, duals));
  }

  for (const m of prod.filter(x => x.ruleId === "matches-macro")) {
    const parts = splitMatchesArgs(m.text);
    if (!parts) continue;
    const [scrutinee, pattern] = parts;
    const aliases = activeAliasesAt(m.range.byteOffset.start);
    if (!isDirectHookRead(scrutinee, aliases)) continue;
    const events = crossEventsInText(pattern);
    if (events.length === 0) continue;
    const duals = isNegatedBefore(sourceBuf, m.range.byteOffset.start) ? dualAnd : dualOr;
    add(matchLine(source, sourceBuf, m), unguardedEvents(m, events, duals));
  }

  for (const m of prod.filter(x => x.ruleId === "match-expr")) {
    const scrutinee = matchScrutinee(m.text);
    const aliases = activeAliasesAt(m.range.byteOffset.start);
    if (!isDirectHookRead(scrutinee, aliases)) continue;
    const nestedMatches = prod.filter(
      other =>
        other.ruleId === "match-expr" &&
        other !== m &&
        containsRange(m.range.byteOffset, other.range.byteOffset),
    );
    const patterns = matchPatterns.filter(
      p =>
        containsRange(m.range.byteOffset, p.range.byteOffset) &&
        !nestedMatches.some(nested => containsRange(nested.range.byteOffset, p.range.byteOffset)),
    );
    const events = [];
    for (const p of patterns) {
      for (const ev of crossEventsInText(p.text)) {
        if (!events.includes(ev)) events.push(ev);
      }
    }
    add(matchLine(source, sourceBuf, m), events);
  }

  for (const m of prod.filter(x => x.ruleId === "let-cond")) {
    const parts = splitLetCondition(m.text);
    if (!parts) continue;
    const [pattern, value] = parts;
    const aliases = activeAliasesAt(m.range.byteOffset.start);
    if (!isDirectHookRead(value, aliases)) continue;
    add(matchLine(source, sourceBuf, m), crossEventsInText(pattern));
  }

  return violations.sort((a, b) => a.line - b.line);
}

const git = (...args) => execFileSync("git", args, { encoding: "utf8", maxBuffer: 16 * 1024 * 1024 });
const isRust = path => path.endsWith(".rs");
const paths = (...args) => git(...args, "-z", "--", root).split("\0").filter(Boolean);
const base = requireBase();
const existing = new Set(paths("ls-tree", "-r", "--name-only", base).filter(isRust));
const changed = new Set(paths("diff", "--no-renames", "--name-only", base).filter(isRust));
const originalPath = new Map();
const renames = paths("diff", "--find-renames=100%", "--diff-filter=R", "--name-status", base);
for (let i = 0; i < renames.length; i += 3) {
  const [, from, to] = renames.slice(i, i + 3);
  if (isRust(from) && isRust(to)) originalPath.set(to, from);
}
const files = new Set([
  ...paths("ls-files", "--cached", "--others", "--exclude-standard").filter(isRust),
  ...Object.keys(debt),
]);

for (const path of [...files].sort()) {
  const regular = lstatSync(path, { throwIfNoEntry: false })?.isFile();
  const actual = regular ? findViolations(readFileSync(path, "utf8")) : [];
  const recorded = debt[path] ?? 0;
  const before = originalPath.get(path) ?? path;
  let ceiling = existing.has(before) ? actual.length : 0;
  if ((recorded > 0 || actual.length > 0) && changed.has(path) && existing.has(before)) {
    ceiling = findViolations(git("show", `${base}:${before}`)).length;
  }
  if (actual.length !== recorded || recorded > ceiling) {
    if (actual.length > recorded || recorded > ceiling) {
      for (const { line, event } of actual) {
        console.error(
          `${path}:${line} Matching ${event} directly via hook_event_name misses agy hookEventName. Use hook::event_name(body) or handle both hook_event_name and hookEventName`,
        );
      }
    }
    console.error(`${path}  actual ${actual.length}  debt ${recorded}  base limit ${ceiling}`);
    process.exitCode = 1;
  }
}
if (process.exitCode) {
  console.error(
    "Use crate::hook::event_name(body) or also handle hookEventName." +
    (Object.keys(debt).length ? `Lower ${debtFile} counts when removing violations. Use git mv or git add before checking renames.` : ""),
  );
}
