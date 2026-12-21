import { spawnSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { fileURLToPath, pathToFileURL } from "node:url";

const DEFAULT_FILE = "crates/trp/src/db.rs";
const UPGRADE_CALL = /^(?:(?:crate|super|self|[A-Za-z_][A-Za-z0-9_]*)::)*(?:migrate|Store::open)\s*(?:::<[^>]*>\s*)?\(/;
const IMPLICIT_INSERT = /\bINSERT\s+(?:OR\s+[A-Za-z]+\s+)?INTO\s+(?:["`[]?[A-Za-z_][A-Za-z0-9_]*["`\]]?\.)?(["`[]?[A-Za-z_][A-Za-z0-9_]*["`\]]?)(?:\s+AS\s+[A-Za-z_][A-Za-z0-9_]*)?\s+(?:VALUES|SELECT)\b/gi;
const CFG_TEST_ATTR = /^#\[\s*cfg\s*\(\s*test\s*\)\s*\]$/;
const TEST_ATTR = /^#\[\s*(?:[A-Za-z_][A-Za-z0-9_]*::)*test\b/;
const ERROR_GUIDE = "List columns explicitly after upgrading to latest (INSERT INTO table(col1,col2) VALUES(...)). Never assume the current migration is last.";
const astGrep = fileURLToPath(import.meta.resolve("@ast-grep/cli/ast-grep"));

function queryAst(kind, source) {
  const run = spawnSync(
    astGrep,
    ["run", "--lang", "rust", "--kind", kind, "--stdin", "--json=compact"],
    { input: source, encoding: "utf8", maxBuffer: 16 * 1024 * 1024 },
  );
  if (run.error) throw run.error;
  if (run.status === 1 && !run.stderr) return [];
  if (run.status !== 0) throw Error(run.stderr);
  return JSON.parse(run.stdout);
}

function precedingAttributes(buffer, attributes, itemStart) {
  const attached = [];
  let cursor = itemStart;
  for (let i = attributes.length - 1; i >= 0; i--) {
    const attr = attributes[i];
    if (attr.range.byteOffset.end > cursor) continue;
    const gap = buffer.subarray(attr.range.byteOffset.end, cursor).toString("utf8");
    if (!/^\s*$/.test(gap)) break;
    attached.push(attr.text.trim());
    cursor = attr.range.byteOffset.start;
  }
  return attached;
}

function contains(outer, inner) {
  return (
    inner.range.byteOffset.start >= outer.range.byteOffset.start &&
    inner.range.byteOffset.end <= outer.range.byteOffset.end
  );
}

function literalBody(text) {
  const raw = text.match(/^r(#*)"([\s\S]*)"\1$/);
  if (raw) return raw[2];
  const normal = text.match(/^"([\s\S]*)"$/);
  if (normal) return normal[1];
  return null;
}

export function checkDbMigrationInserts(source, filePath = DEFAULT_FILE) {
  const buffer = Buffer.from(source, "utf8");
  const attributes = queryAst("attribute_item", source).sort(
    (a, b) => a.range.byteOffset.start - b.range.byteOffset.start,
  );
  const testMods = queryAst("mod_item", source).filter(mod => {
    if (/^mod\s+tests\b/.test(mod.text)) return true;
    return precedingAttributes(buffer, attributes, mod.range.byteOffset.start).some(attr =>
      CFG_TEST_ATTR.test(attr),
    );
  });
  const allFns = queryAst("function_item", source);
  const candidateFns = allFns.filter(fn => {
    if (testMods.some(mod => contains(mod, fn))) return true;
    return precedingAttributes(buffer, attributes, fn.range.byteOffset.start).some(attr =>
      TEST_ATTR.test(attr),
    );
  });
  const testFns = candidateFns.filter(
    fn => !candidateFns.some(other => other !== fn && contains(other, fn)),
  );
  if (testFns.length === 0) return [];
  const calls = queryAst("call_expression", source).filter(call => UPGRADE_CALL.test(call.text));
  const strings = queryAst("string_literal, raw_string_literal", source);
  const violations = [];
  for (const fn of testFns) {
    const upgrades = calls.filter(call => contains(fn, call));
    if (upgrades.length === 0) continue;
    const afterOffset = Math.min(...upgrades.map(call => call.range.byteOffset.end));
    const fnName = fn.text.match(/\bfn\s+([A-Za-z_][A-Za-z0-9_]*)/)?.[1] ?? "<anonymous>";
    const fnStrings = strings.filter(
      str => contains(fn, str) && str.range.byteOffset.start >= afterOffset,
    );
    for (const str of fnStrings) {
      const body = literalBody(str.text);
      if (body === null) continue;
      IMPLICIT_INSERT.lastIndex = 0;
      let match;
      while ((match = IMPLICIT_INSERT.exec(body)) !== null) {
        const line = str.range.start.line + 1 + body.slice(0, match.index).split("\n").length - 1;
        const table = match[1].replace(/^["`[]|["`\]]$/g, "");
        const snippet = match[0].replace(/\s+/g, " ");
        violations.push({ filePath, line, fnName, table, snippet });
      }
    }
  }
  return violations.sort((a, b) => a.line - b.line);
}

function main(args) {
  const filePath = args[0] ?? DEFAULT_FILE;
  const source = readFileSync(filePath, "utf8");
  const violations = checkDbMigrationInserts(source, filePath);
  if (violations.length === 0) return;
  for (const { filePath: path, line, fnName, snippet } of violations) {
    console.error(`${path}:${line} (${fnName}): ${snippet}`);
  }
  console.error(ERROR_GUIDE);
  process.exit(1);
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href) main(process.argv.slice(2));
