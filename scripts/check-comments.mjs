import { repositoryRules, requireBase } from "./repository.mjs";
import { execFileSync, spawnSync } from "node:child_process";
import { lstatSync, readFileSync } from "node:fs";
import { extname } from "node:path";
import { fileURLToPath } from "node:url";
import { parseTOML } from "toml-eslint-parser";

const roots = ["crates", "client/src", "client/tests", "client/bench", "scripts"];
const generatedFiles = new Set(["protocol/openrpc.json", "client/src/generated/contract.ts"]);
const archives = repositoryRules().commentIgnoredPrefixes ?? [];
const ignored = path => generatedFiles.has(path) || archives.some(prefix => path.startsWith(prefix));
const debt = JSON.parse(readFileSync("scripts/comment-debt.json", "utf8"));
const languages = {
  rs: "rust", ts: "typescript", mts: "typescript", cts: "typescript", tsx: "tsx", js: "javascript", cjs: "javascript", mjs: "javascript",
  jsx: "javascript", sh: "bash", bash: "bash", py: "python", css: "css", html: "html",
  sql: "sql", toml: "toml", json: "json", yaml: "yaml", yml: "yaml",
};
const astGrep = fileURLToPath(import.meta.resolve("@ast-grep/cli/ast-grep"));

function matches(language, kind, { source, files }) {
  const args = files ? ["--inspect=summary", ...files] : ["--stdin"];
  const run = spawnSync(astGrep, ["run", "--lang", language, "--kind", kind, "--json=compact", ...args],
    { input: source, encoding: "utf8", maxBuffer: 16 * 1024 * 1024 });
  if (files && (run.error || !run.stderr.includes(`scannedFileCount=${files.length},skippedFileCount=0`))) return null;
  if (run.error) throw run.error;
  if (run.status === 1 && (files || !run.stderr)) return [];
  if (run.status !== 0) throw Error(run.stderr);
  return JSON.parse(run.stdout);
}

const commentKind = language => language === "rust" ? "line_comment, block_comment" : "comment";

function addLines({ text, range }, language, lines, offset = 0) {
  if (range.byteOffset.start === 0 && text.startsWith("#!") && ["bash", "python"].includes(language)) return;
  const end = range.end.line - Number(range.end.column === 0);
  const parts = text.split("\n");
  for (let row = range.start.line; row <= end; row++) {
    const number = offset + row + 1;
    if (!lines.has(number)) lines.set(number, []);
    lines.get(number).push(parts[row - range.start.line]);
  }
}

function addCommentLines(language, source, lines, offset = 0) {
  for (const match of matches(language, commentKind(language), { source })) {
    addLines(match, language, lines, offset);
  }
  if (language === "html") {
    for (const [element, inner] of [["script_element", "javascript"], ["style_element", "css"]]) {
      for (const { text, range } of matches(language, element + " > raw_text", { source })) {
        addCommentLines(inner, text, lines, offset + range.start.line);
      }
    }
  }
}

function sqlCommentLines(source) {
  let end = "";
  const rows = new Map();
  for (const [row, line] of source.replace(/\n$/, "").split("\n").entries()) {
    const comments = [];
    let start = end === "*/" ? 0 : undefined;
    for (let i = 0; i < line.length; i++) {
      const ch = line[i];
      if (end) {
        if (!line.startsWith(end, i)) continue;
        i += end.length - 1;
        if (end === "*/") {
          comments.push(line.slice(start, i + 1));
          start = undefined;
        }
        if (end !== "]" && line[i + 1] === end) i++;
        else end = "";
      } else if (line.startsWith("--", i)) {
        comments.push(line.slice(i));
        break;
      } else if (line.startsWith("/*", i)) {
        start = i;
        end = "*/";
        i++;
      } else if (ch === "'" || ch === '"' || ch === "`") {
        end = ch;
      } else if (ch === "[") {
        end = "]";
      }
    }
    if (start !== undefined) comments.push(line.slice(start));
    if (comments.length) rows.set(row + 1, comments);
  }
  return rows;
}

function commentLines(path, source) {
  let language = languages[extname(path).slice(1)];
  if (!language && source.startsWith("#!")) {
    const interpreter = source.split("\n", 1)[0].match(/\b(python[\d.]*|bash|sh|node)\b/)?.[1];
    if (interpreter) language = interpreter.startsWith("python") ? "python" : interpreter === "node" ? "javascript" : "bash";
  }
  if (language === "sql") return sqlCommentLines(source);
  const lines = new Map();
  if (language === "toml") {
    for (const token of parseTOML(source).comments) lines.set(token.loc.start.line, [token.value]);
    return lines;
  }
  if (language) addCommentLines(language, source, lines);
  return lines;
}

function* hunkComments(comments, start, count = "1") {
  const end = Number(start) + Number(count);
  for (let row = Number(start); row < end; row++) {
    for (const text of comments.get(row) ?? []) yield { row, text };
  }
}

function* addedCommentRows(diff, previous, current) {
  for (const hunk of diff.matchAll(/^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@/gm)) {
    const [, oldStart, oldCount, newStart, newCount] = hunk;
    const removed = new Map();
    for (const { text } of hunkComments(previous, oldStart, oldCount)) {
      removed.set(text, (removed.get(text) ?? 0) + 1);
    }
    for (const { row, text } of hunkComments(current, newStart, newCount)) {
      if (removed.get(text) > 0) removed.set(text, removed.get(text) - 1);
      else yield row;
    }
  }
}

const git = (...args) => execFileSync("git", args, { encoding: "utf8", maxBuffer: 16 * 1024 * 1024 });
const paths = (...args) => git(...args, "-z", "--", ...roots).split("\0").filter(Boolean);
const base = requireBase();
const existing = new Set(paths("ls-tree", "-r", "--name-only", base));
const changed = new Set(paths("diff", "--no-renames", "--name-only", base));
const originalPath = new Map();
const renames = paths("diff", "--find-renames=100%", "--diff-filter=R", "--name-status", base);
for (let i = 0; i < renames.length; i += 3) {
  const [, from, to] = renames.slice(i, i + 3);
  if (!ignored(from)) originalPath.set(to, from);
}
const files = new Set([...paths("ls-files", "--cached", "--others", "--exclude-standard"), ...Object.keys(debt)]
  .filter(path => !ignored(path)));

const regularFiles = [...files].filter(path => lstatSync(path, { throwIfNoEntry: false })?.isFile());
const comments = new Map();
for (const [language, paths] of Map.groupBy(regularFiles, path => languages[extname(path).slice(1)])) {
  const found = ["rust", "typescript", "tsx", "javascript"].includes(language)
    ? matches(language, commentKind(language), { files: paths }) : null;
  if (found) {
    const lines = new Map(paths.map(path => [path, new Map()]));
    for (const match of found) addLines(match, language, lines.get(match.file));
    for (const [path, rows] of lines) comments.set(path, rows);
  } else {
    for (const path of paths) comments.set(path, commentLines(path, readFileSync(path, "utf8")));
  }
}

for (const path of [...files].sort()) {
  const current = comments.get(path) ?? new Map();
  const actual = current.size;
  const recorded = debt[path] ?? 0;
  const before = originalPath.get(path) ?? path;
  let ceiling = existing.has(before) ? actual : 0;
  if ((recorded > 0 || actual > 0) && changed.has(path) && existing.has(before)) {
    const previous = commentLines(before, git("show", `${base}:${before}`));
    ceiling = previous.size;
    if (actual && before === path) {
      const diff = git("diff", "--no-ext-diff", "--no-color", "--unified=0", base, "--", path);
      for (const row of addedCommentRows(diff, previous, current)) {
        console.error(`${path}:${row} added a comment. Remove it and reduce the recorded debt for any removals.`);
        process.exitCode = 1;
      }
    }
  }
  if (actual !== recorded || recorded > ceiling) {
    console.error(`${path}  actual ${actual}  debt ${recorded}  base limit ${ceiling}`);
    if (extname(path) === ".sql" && (actual > recorded || actual > ceiling)) {
      for (const row of current.keys()) console.error(`${path}:${row}`);
    }
    process.exitCode = 1;
  }
}
if (process.exitCode) {
  console.error("Remove new comments. This project has no code comments. Lower recorded debt when removing comments. Use git mv or git add before checking renames.");
}
