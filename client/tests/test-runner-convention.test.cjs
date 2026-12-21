const assert = require("node:assert/strict");
const { readFileSync, readdirSync } = require("node:fs");
const path = require("node:path");
const test = require("node:test");

const repo = path.resolve(__dirname, "../..");
const runners = ["vitest", "jest", "mocha", "ava", "tap"];
const remedy = "Use node:test + node:assert/strict, name client tests *.test.{ts,tsx,cjs}, and remove extra test runners from package.json and package-lock.json.";

test("client tests use the Node test runner and the .test filename convention", () => {
  for (const filename of ["package.json", "client/package.json"]) {
    const manifest = JSON.parse(readFileSync(path.join(repo, filename), "utf8"));
    for (const section of ["dependencies", "devDependencies", "optionalDependencies", "peerDependencies"]) {
      for (const runner of runners) {
        assert.ok(!Object.hasOwn(manifest[section] ?? {}, runner), `${filename} ${section}.${runner}: ${remedy}`);
      }
    }
    const command = manifest.scripts?.test;
    if (filename === "client/package.json" || command !== undefined) {
      assert.match(command ?? "", /^node[ \t]+--test(?:[ \t]+[^;&|<>$`\\()\r\n]+)?$/,
        `Run a single node --test command in ${filename} scripts.test. ${remedy} Found: ${command}`);
    }
  }
  for (const file of readdirSync(__dirname, { recursive: true, withFileTypes: true })) {
    if (file.isFile() && /\.spec\./.test(file.name)) {
      assert.fail(`${path.relative(repo, path.join(file.parentPath, file.name))}: ${remedy}`);
    }
  }
});
