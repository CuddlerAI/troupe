const assert = require("node:assert/strict");
const { execFileSync } = require("node:child_process");
const { readFileSync } = require("node:fs");
const path = require("node:path");
const test = require("node:test");

test("the README documents the browser scenarios run by make layout-check", () => {
  const root = path.resolve(__dirname, "../..");
  const commands = execFileSync("make", ["-n", "layout-check"], { cwd: root, encoding: "utf8" });
  const scripts = commands.match(/client\/dist\/tests\/layout\/[\w.-]+\.js\b/g) ?? [];
  assert.ok(scripts.length > 0, "Expected make layout-check to run browser scenarios.");

  const readme = readFileSync(path.join(root, "README.md"), "utf8");
  const summary = readme.split("\n").find(line => line.startsWith("| `make layout-check` |")) ?? "";
  const sources = scripts.map(script => script.replace("client/dist/", "client/").replace(/\.js$/, ".ts"));
  const unlisted = sources.filter(source => !summary.includes("(" + source + ")"));
  assert.deepEqual(unlisted, [], "Link each scenario in the README command table: " + unlisted.join(", "));

  const missing = scripts.filter(script => !readme.includes(script));
  assert.deepEqual(missing, [], "Document the missing layout-check scripts in README.md: " + missing.join(", "));
});
