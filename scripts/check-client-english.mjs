import { execFileSync } from "node:child_process";
import { lstatSync, readdirSync, readFileSync } from "node:fs";
import { isAbsolute, join, relative, resolve, sep } from "node:path";
import { excluded, repositoryRules } from "./repository.mjs";
import { fileURLToPath, pathToFileURL } from "node:url";

const root = fileURLToPath(new URL("../", import.meta.url));
const localizedReadmes = new Set(["README.zh-CN.md"]);
const compatibility = new Map([
  ["README.md", "<p><strong>English</strong> &middot; <a href=\"README.zh-CN.md\">\u7b80\u4f53\u4e2d\u6587</a></p>"],
  ["client/src/plugins.tsx", "const words = (text: string) => text.split(/[\\s,\uff0c\u3001]+/).filter(Boolean);"],
  ["crates/trp/src/control/board_links.rs", "text.split(|c: char| c.is_whitespace() || \"[]()<>\\\"'`\uff0c\u3002\uff1b\uff1a\u3001\uff01\uff1f\uff08\uff09\u3010\u3011,;\".contains(c))"],
  ["crates/trp/src/control/quota.rs", "const CLI_QUOTA_MESSAGES: [&str; 3] = [\"\u989d\u5ea6\u5df2\u7528\u5b8c\", \"\u989d\u5ea6\u7528\u5b8c\", \"\u989d\u5ea6\u4e0d\u8db3\"];"],
]);
const nonEnglish = /[\p{Script=Han}\u3000-\u303f\uff01-\uff60\uffe0-\uffe6]/u;

function* repositoryFiles(directory) {
  const listed = execFileSync(
    "git", ["--literal-pathspecs", "ls-files", "-z", "--cached", "--others", "--exclude-standard", "--", directory || "."],
    { cwd: root, encoding: "utf8", maxBuffer: 16 * 1024 * 1024 },
  );
  for (const name of listed.split("\0")) {
    if (!name) continue;
    const file = join(root, name);
    if (lstatSync(file, { throwIfNoEntry: false })?.isFile()) yield file;
  }
}

function* files(target) {
  const path = resolve(target);
  const stat = lstatSync(path, { throwIfNoEntry: false });
  if (!stat) {
    console.error(`Path not found: ${target}. Check the path and run the English check again.`);
    process.exitCode = 1;
    return;
  }
  if (stat.isFile()) yield path;
  if (!stat.isDirectory()) return;
  const directory = relative(root, path);
  if (!isAbsolute(directory) && directory !== ".." && !directory.startsWith(".." + sep)) {
    yield* repositoryFiles(directory);
    return;
  }
  for (const entry of readdirSync(path)) {
    if (entry !== ".git" && entry !== "node_modules") yield* files(join(path, entry));
  }
}

export function englishViolations() {
  const allowed = new Map(compatibility);
  return (name, text) => {
    const errors = [];
    if (localizedReadmes.has(name) || !nonEnglish.test(text)) return errors;
    for (const [index, line] of text.split(/\r?\n/).entries()) {
      if (!nonEnglish.test(line)) continue;
      if (allowed.get(name) === line.trim()) {
        allowed.delete(name);
        continue;
      }
      errors.push(`${name}:${index + 1} contains Han characters or fullwidth punctuation. Please use English text and ASCII punctuation.`);
    }
    return errors;
  };
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const rules = repositoryRules(root);
  const check = englishViolations();
  const args = process.argv.slice(2);
  const checked = new Set();
  for (const target of args.length ? args : [root]) {
    for (const file of files(target)) {
      const name = relative(root, file).split(sep).join("/");
      if (excluded(name, rules) || checked.has(name)) continue;
      checked.add(name);
      const bytes = readFileSync(file);
      if (bytes.includes(0)) continue;
      for (const error of check(name, bytes.toString("utf8"))) {
        console.error(error);
        process.exitCode = 1;
      }
    }
  }
}
