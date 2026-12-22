const assert = require("node:assert/strict");
const { execFileSync, spawnSync } = require("node:child_process");
const { copyFileSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } = require("node:fs");
const { tmpdir } = require("node:os");
const path = require("node:path");
const test = require("node:test");

const root = path.resolve(__dirname, "../..");
const script = "scripts/check-client-english.mjs";
const han = String.fromCodePoint(0x4e2d);
const comma = String.fromCodePoint(0xff0c);

function fixture(t) {
  const dir = mkdtempSync(path.join(tmpdir(), "troupe-english-"));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  execFileSync("git", ["init", "-q", dir]);
  mkdirSync(path.join(dir, "scripts"));
  for (const file of [script, "scripts/repository.mjs"]) copyFileSync(path.join(root, file), path.join(dir, file));
  mkdirSync(path.join(dir, "client/src"), { recursive: true });
  writeFileSync(path.join(dir, "client/index.html"), "");
  return {
    write(file, text) {
      const target = path.join(dir, file);
      mkdirSync(path.dirname(target), { recursive: true });
      writeFileSync(target, text);
    },
    check(...args) {
      return spawnSync(process.execPath, [script, ...args], { cwd: dir, encoding: "utf8" });
    },
  };
}

test("exported files use English", () => {
  execFileSync(process.execPath, [script], { cwd: root });
});

test("the default gate checks every exported area and reports exact lines", t => {
  const { write, check } = fixture(t);
  const files = [
    "client/src/view.tsx", "client/index.html", "client/tests/a.test.cjs", "client/bench/demo.ts",
    "crates/trp/src/main.rs", "crates/trp/defaults/roles/rd.md", "crates/trp/tests/fixtures/frame.txt",
    "crates/contract/src/lib.rs", "crates/testkit/README.md", "crates/testkit/fakes/agent.py",
    "protocol/client.md", "GLOSSARY.md", "scripts/build.sh", "scripts/test.mjs",
  ];
  for (const file of files) write(file, "éΩ · × —\n" + han);
  write("client/src/view.tsx", 'const url = "https://example.org/";\n<div>https://example.org/ // ' + han + "</div>");
  write("client/index.html", "<title>Troupe</title>\n<style>p { content: '" + comma + "'; }</style>\n<script>'" + han + "'</script>");
  write("client/tests/astral.ts", String.fromCodePoint(0x20bb7));
  write("protocol/stop.md", String.fromCodePoint(0x3002));
  const result = check();
  assert.equal(result.status, 1);
  for (const file of files) assert.ok(result.stderr.includes(file + ":2"), result.stderr);
  assert.match(result.stderr, /client\/index\.html:3/);
  assert.match(result.stderr, /astral\.ts:1/);
  assert.match(result.stderr, /stop\.md:1/);
  assert.match(result.stderr, /use English/);
  const targeted = check("client/src");
  assert.equal(targeted.status, 1);
  assert.match(targeted.stderr, /view\.tsx:2/);
  assert.doesNotMatch(targeted.stderr, /index\.html/);
});

test("an explicit missing path fails even alongside a valid target", t => {
  const { check } = fixture(t);
  const result = check("client", "missing/path.ts");
  assert.equal(result.status, 1, "Report missing paths instead of silently skipping them");
  assert.match(result.stderr, /Path not found: missing\/path\.ts/);
});

test("directory arguments honor git ignores and still check untracked sources", t => {
  const { write, check } = fixture(t);
  write(".gitignore", "client/dist/\n");
  write("client/dist/out.js", han);
  write("protocol/outside.md", han);
  const clean = check("client");
  assert.equal(clean.status, 0, clean.stderr);
  write("client/src/new.ts", han);
  const result = check("client", "client/src");
  assert.equal(result.status, 1, result.stderr);
  assert.match(result.stderr, /client\/src\/new\.ts:1/);
  assert.doesNotMatch(result.stderr, /out\.js|outside\.md/);
  assert.equal(result.stderr.trim().split("\n").length, 1);
});

test("the root README and unconfigured paths must be English", t => {
  const { write, check } = fixture(t);
  write("README.md", han);
  write("notes/internal.md", han);
  const result = check();
  assert.equal(result.status, 1);
  assert.match(result.stderr, /README\.md:1/);
  assert.match(result.stderr, /notes\/internal\.md:1/);
});

test("only configured files and prefixes are excluded", t => {
  const { write, check } = fixture(t);
  write("scripts/oss-exclude.json", JSON.stringify({ files: ["draft.md"], prefixes: ["notes/", "scripts/local-"] }));
  for (const file of ["draft.md", "notes/internal.md", "scripts/local-check.mjs"]) write(file, han);
  const result = check();
  assert.equal(result.status, 0, result.stderr);
  write("draft.md.txt", han);
  assert.match(check().stderr, /draft\.md\.txt:1/);
});

test("compatibility lines are accepted once in their own file only", t => {
  const { write, check } = fixture(t);
  const files = ["crates/trp/src/control/quota.rs", "client/src/plugins.tsx", "crates/trp/src/control/board_links.rs"];
  const lines = files.map(file => {
    const matches = readFileSync(path.join(root, file), "utf8").split("\n").filter(line => /[\p{Script=Han}\u3000-\u303f\uff01-\uff60]/u.test(line));
    assert.equal(matches.length, 1);
    write(file, matches[0]);
    return matches[0];
  });
  const clean = check();
  assert.equal(clean.status, 0, clean.stderr);
  files.forEach((file, i) => write(file, [lines[i], lines[i], lines[i] + han, lines[(i + 1) % files.length]].join("\n")));
  const result = check();
  assert.equal(result.status, 1);
  for (const file of files) {
    assert.ok(!result.stderr.includes(file + ":1"), result.stderr);
    for (const n of [2, 3, 4]) assert.ok(result.stderr.includes(file + ":" + n), result.stderr);
  }
});

test("only the root README.zh-CN.md is exempt from the English check", t => {
  const { write, check } = fixture(t);
  write("README.zh-CN.md", "# Troupe\n\n" + han + comma + "\n");
  const clean = check();
  assert.equal(clean.status, 0, clean.stderr);
  const targeted = check("README.zh-CN.md");
  assert.equal(targeted.status, 0, targeted.stderr);

  write("README.fr.md", han);
  write("docs/README.zh-CN.md", han);
  const blocked = check();
  assert.equal(blocked.status, 1);
  assert.match(blocked.stderr, /README\.fr\.md:1/);
  assert.match(blocked.stderr, /docs\/README\.zh-CN\.md:1/);
  assert.doesNotMatch(blocked.stderr, /(?:^|\n)README\.zh-CN\.md:/);
});

test("the root README language switcher line is accepted once in README.md only", t => {
  const { write, check } = fixture(t);
  const switcher = "<p><strong>English</strong> &middot; <a href=\"README.zh-CN.md\">\u7b80\u4f53\u4e2d\u6587</a></p>";
  write("README.md", "# Troupe\n" + switcher + "\n");
  const clean = check();
  assert.equal(clean.status, 0, clean.stderr);

  write("README.md", [switcher, switcher, switcher + han, han].join("\n"));
  write("docs/README.md", switcher);
  write("README.other.md", switcher);
  const blocked = check();
  assert.equal(blocked.status, 1);
  assert.doesNotMatch(blocked.stderr, /(?:^|\n)README\.md:1\b/);
  for (const line of ["README.md:2", "README.md:3", "README.md:4", "docs/README.md:1", "README.other.md:1"]) {
    assert.ok(blocked.stderr.includes(line), blocked.stderr);
  }
});
