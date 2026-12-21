import { comparisonBase } from "./repository.mjs";
import { execFileSync } from "node:child_process";
import { lstatSync, readFileSync } from "node:fs";
import { matchesGlob } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { boundaryRules } from "./boundary-rules.mjs";

const astGrep = fileURLToPath(import.meta.resolve("@ast-grep/cli/ast-grep"));
const options = { encoding: "utf8", maxBuffer: 16 * 1024 * 1024 };
const git = (...args) => execFileSync("git", args, options);
const paths = (...args) => git(...args, "-z").split("\0").filter(Boolean);

function scan(checks, languages, args, input) {
  const definitions = languages.flatMap(language => checks.map(({ id, rule }) =>
    JSON.stringify({ id, language, rule: typeof rule === "function" ? rule(language) : rule })
  ));
  const result = execFileSync(astGrep, [
    "scan", "--inline-rules", definitions.join("\n---\n"), "--json=compact", ...args,
  ], { ...options, input });
  return JSON.parse(result);
}

function renamedFiles(base, includeEdits) {
  const mode = includeEdits ? "--find-renames" : "--find-renames=100%";
  const entries = paths("diff", mode, "--diff-filter=R", "--name-status", base);
  const original = new Map();
  for (let i = 0; i < entries.length; i += 3) original.set(entries[i + 2], entries[i + 1]);
  return original;
}

function hunkMatches(matches, line, count = "1") {
  const start = count === "0" ? Number(line) : Number(line) - 1;
  const end = start + Number(count);
  return Map.groupBy(matches.filter(({ range }) => range.start.line < end && range.end.line >= start), match => match.ruleId);
}

function addedViolations(base, before, file, previous, current) {
  const diff = git("--literal-pathspecs", "diff", "--no-ext-diff", "--no-textconv", "--no-color",
    "--unified=0", "--inter-hunk-context=0", "--find-renames", base, "--", ...new Set([before, file]));
  const added = new Map();
  for (const hunk of diff.matchAll(/^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@/gm)) {
    const [, oldStart, oldCount, newStart, newCount] = hunk;
    const firstLine = newCount === "0" ? Number(newStart) + 1 : Number(newStart);
    const removed = hunkMatches(previous, oldStart, oldCount);
    for (const [ruleId, matches] of hunkMatches(current, newStart, newCount)) {
      if (matches.length <= (removed.get(ruleId)?.length ?? 0)) continue;
      for (const match of matches) added.set(match, Math.max(firstLine, match.range.start.line + 1));
    }
  }
  return added;
}

function readDebt(path) {
  if (!path) return {};
  try {
    return JSON.parse(readFileSync(path, "utf8"));
  } catch (error) {
    if (error.code === "ENOENT") return {};
    throw error;
  }
}

export function checkBoundaries(rules = boundaryRules) {
  const { base, error } = comparisonBase();
  if (error) return [error];
  const existing = new Set(paths("ls-tree", "-r", "--name-only", base));
  const changed = new Set(paths("diff", "--no-renames", "--name-only", base));
  const exactRenames = renamedFiles(base, false);
  const renamesWithEdits = rules.some(rule => rule.perHunk) ? renamedFiles(base, true) : exactRenames;
  const untracked = new Set(paths("ls-files", "--others", "--exclude-standard"));
  const files = [...paths("ls-files", "--cached"), ...untracked];
  const errors = [];
  for (const { id, scope, language, checks, debtFile, perHunk } of rules) {
    const original = perHunk ? renamesWithEdits : exactRenames;
    const debt = readDebt(debtFile);
    const scoped = files.filter(file => matchesGlob(file, scope) && lstatSync(file, { throwIfNoEntry: false })?.isFile());
    const matches = scoped.length ? scan(checks, [language].flat(), ["--", ...scoped]) : [];
    const byFile = Map.groupBy(matches, match => match.file);
    const fixes = new Map(checks.map(check => [check.id, check.fix]));
    for (const file of [...new Set([...byFile.keys(), ...Object.keys(debt)])].sort()) {
      const actual = byFile.get(file) || [];
      const recorded = debt[file] ?? 0;
      const before = original.get(file) ?? file;
      const inBase = existing.has(before) && matchesGlob(before, scope) && !(perHunk && untracked.has(file));
      let ceiling = inBase ? actual.length : 0;
      let added = new Map();
      if (ceiling && changed.has(file) && (perHunk || !original.has(file))) {
        const sourceLanguage = before.endsWith(".tsx") ? "Tsx" : before.endsWith(".ts") ? "TypeScript" : actual[0].language;
        const previous = scan(checks, [sourceLanguage], ["--stdin"], git("show", `${base}:${before}`));
        ceiling = previous.length;
        if (perHunk) added = addedViolations(base, before, file, previous, actual);
      }
      const countsMatch = actual.length === recorded && recorded <= ceiling;
      if (!added.size && countsMatch) continue;
      if (!added.size && (actual.length > recorded || recorded > ceiling)) {
        for (const match of actual) added.set(match, match.range.start.line + 1);
      }
      for (const [{ ruleId }, line] of added) {
        errors.push(`${file}:${line} [${id}/${ruleId}] ${fixes.get(ruleId)}`);
      }
      const limit = actual.length ? `  base limit ${ceiling}` : "";
      errors.push(`${file}  actual ${actual.length}  debt ${recorded}${limit}`);
      if (countsMatch) errors.push(`Reductions in other hunks or rules cannot offset new violations. Remove new violations and lower the recorded count for ${file} in ${debtFile}.`);
      if (actual.length < recorded) errors.push(`Please lower the recorded count for ${file} in ${debtFile}.`);
    }
  }
  return errors;
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const errors = checkBoundaries();
  for (const error of errors) console.error(error);
  process.exitCode = Number(errors.length > 0);
}
