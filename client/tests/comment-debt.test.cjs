const assert = require("node:assert/strict");
const { execFileSync, spawnSync } = require("node:child_process");
const { mkdirSync, mkdtempSync, rmSync, writeFileSync } = require("node:fs");
const path = require("node:path");
const test = require("node:test");

test("comment debt follows physical lines per file and can only decrease", t => {
  const cwd = mkdtempSync(path.resolve(__dirname, "../../troupe-comment-debt-"));
  t.after(() => rmSync(cwd, { recursive: true, force: true }));
  const env = Object.fromEntries(Object.entries(process.env).filter(([name]) => !name.startsWith("GIT_") && name !== "CONTRACT_BASE"));
  const git = (...args) => execFileSync("git", args, { cwd, env });
  const write = (file, text) => writeFileSync(path.join(cwd, file), text);
  const file = "crates/sample.rs";
  const debt = count => write("scripts/comment-debt.json", JSON.stringify({ [file]: count }));
  const check = (expected, fileWithError) => {
    const result = spawnSync(process.execPath, [path.resolve(__dirname, "../../scripts/check-comments.mjs")],
      { cwd, env, encoding: "utf8" });
    assert.equal(result.status, expected, result.stderr);
    if (fileWithError) {
      assert.ok(result.stderr.includes(fileWithError), result.stderr);
      assert.ok(result.stderr.includes("Remove new comments. This project has no code comments. Lower recorded debt when removing comments. Use git mv or git add before checking renames."), result.stderr);
    }
    return result.stderr;
  };
  git("init", "-q", "-b", "main");
  mkdirSync(path.join(cwd, "crates"));
  mkdirSync(path.join(cwd, "scripts"));
  const source = 'const URL: &str = r#"https://example.org/*x*/"#; /* a */ /* b\nc */\n';
  write(file, source);
  git("add", file);
  git("-c", "user.name=test", "-c", "user.email=test@example.invalid", "-c", "commit.gpgsign=false", "commit", "-qm", "base");
  debt(2);
  check(0);
  write(file, source + "// new\n");
  check(1, file);
  write(file, source);
  git("update-ref", "refs/remotes/origin/main", "HEAD");
  mkdirSync(path.join(cwd, "client/src/generated"), { recursive: true });
  write("client/src/generated/contract.ts", "/** @maxItems 3 */\nexport type Items = string[];\n");
  write("scripts/oss-exclude.json", JSON.stringify({
    files: ["scripts/private.mjs"],
    prefixes: ["scripts/overlay/", "scripts/archive/", "scripts/check-internal"],
    commentIgnoredPrefixes: ["scripts/archive/"],
  }));
  mkdirSync(path.join(cwd, "scripts/archive"));
  mkdirSync(path.join(cwd, "scripts/overlay"));
  write("scripts/archive/example.mjs", "// archived evidence\n");
  check(0);
  for (const script of ["scripts/example.mjs", "scripts/private.mjs", "scripts/check-internal.test.mjs", "scripts/overlay/example.mjs"]) {
    write(script, "// new\n");
    check(1, script);
    rmSync(path.join(cwd, script));
  }
  check(0);
  write(file, source.replace("/* a */", "/* replacement */"));
  check(1, file + ":1 added a comment");
  write(file, source.replace("const URL", "const LINK"));
  check(0);
  write(file, source + "// additional\n");
  check(1, file);
  debt(3);
  check(1, file);
  write(file, source.replace(" /* b\nc */", ""));
  debt(2);
  check(1, file);
  debt(1);
  check(0);
  write("crates/new.py", '#!/usr/bin/env python3\nvalue = "#"  # new\n');
  check(1, "crates/new.py");
  write("crates/new.py", "value = 1  #! inline comment\n");
  check(1, "crates/new.py");
  write("crates/new.py", "#!/usr/bin/env python3\n");
  write("crates/module.mts", "export const n = 1; // new\n");
  check(1, "crates/module.mts");
  rmSync(path.join(cwd, "crates/module.mts"));

  const sql = "crates/migration.sql";
  const quoted = [
    "SELECT 'x''-- still a string",
    "/* still a string */', \"name\"\"--\", `col``/*`, [col--];",
  ].join("\n");
  write(sql, quoted);
  check(0);
  write(sql, quoted + "\n" + [
    "SELECT 1; -- /* line comment",
    "/* first */ /* second",
    "",
    "'--' */ SELECT '--'; -- trailing",
    "/* open at EOF",
    "",
  ].join("\n"));
  const errors = check(1, sql + "  actual 5");
  assert.deepEqual(errors.split("\n").filter(line => line.startsWith(sql + ":")),
    [3, 4, 5, 6, 7].map(line => sql + ":" + line));
  const legacy = "SELECT 1; /* first */ /* second */ -- trailing\n";
  write(sql, legacy);
  git("add", sql);
  git("-c", "user.name=test", "-c", "user.email=test@example.invalid", "-c", "commit.gpgsign=false", "commit", "-qm", "SQL baseline");
  git("update-ref", "refs/remotes/origin/main", "HEAD");
  write("scripts/comment-debt.json", JSON.stringify({ [file]: 1, [sql]: 1 }));
  write(sql, legacy.replace("SELECT 1", "SELECT 2"));
  check(0);
  write(sql, legacy.replace("second", "replacement"));
  check(1, sql + ":1 added a comment");
  rmSync(path.join(cwd, sql));

  write(file, source);
  debt(2);
  const renamed = "crates/renamed.rs";
  git("mv", file, renamed);
  check(1, renamed);
  write("scripts/comment-debt.json", JSON.stringify({ [renamed]: 2 }));
  check(0);

  write("crates/copy.rs", source);
  check(1, "crates/copy.rs");
  rmSync(path.join(cwd, "crates/copy.rs"));
  write(renamed, source + "// extra\n");
  write("scripts/comment-debt.json", JSON.stringify({ [renamed]: 3 }));
  check(1, renamed);
});
