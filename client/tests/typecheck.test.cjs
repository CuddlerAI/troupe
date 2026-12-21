const assert = require("node:assert/strict");
const { spawnSync } = require("node:child_process");
const { copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, statSync, utimesSync, writeFileSync } = require("node:fs");
const { tmpdir } = require("node:os");
const path = require("node:path");
const test = require("node:test");

function project(t) {
  const root = mkdtempSync(path.join(tmpdir(), "troupe-typecheck-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const cwd = path.join(root, "client");
  const dependency = path.join(cwd, "node_modules/sample");
  const src = path.join(cwd, "src");
  mkdirSync(path.join(root, "node_modules"));
  mkdirSync(dependency, { recursive: true });
  mkdirSync(src);
  copyFileSync(path.resolve(__dirname, "../tsconfig.json"), path.join(cwd, "tsconfig.json"));
  const packageFile = path.join(cwd, "package.json");
  const declaration = path.join(dependency, "index.d.ts");
  writeFileSync(packageFile, '{"type":"commonjs"}');
  writeFileSync(declaration, "export declare const value: string;");
  writeFileSync(path.join(src, "other.ts"), "export const local = 1;");
  writeFileSync(path.join(src, "index.ts"), [
    'import { value } from "sample";',
    'import { local } from "./other";',
    'export const text: string = value;',
    'export const id = local;',
  ].join("\n"));
  const check = (...args) => spawnSync(process.execPath, [path.resolve(__dirname, "../../scripts/typecheck.mjs"), ...args], {
    cwd, encoding: "utf8",
  });
  return { check, packageFile, declaration, src, cache: path.join(root, "node_modules/.cache/troupe/typecheck.json") };
}

test("cached typecheck detects changes to package metadata and dependency declarations", t => {
  const { check, packageFile, declaration } = project(t);
  const initial = check("--cache");
  assert.equal(initial.status, 0, initial.stdout + initial.stderr);
  writeFileSync(packageFile, '{"type":"module"}');
  const moduleChange = check("--cache");
  assert.equal(moduleChange.status, 2, moduleChange.stdout + moduleChange.stderr);
  assert.match(moduleChange.stdout, /TS2835/);
  writeFileSync(packageFile, '{"type":"commonjs"}');
  writeFileSync(declaration, "export declare const value: number;");
  const declarationChange = check("--cache");
  assert.equal(declarationChange.status, 2, declarationChange.stdout + declarationChange.stderr);
  assert.match(declarationChange.stdout, /TS2322/);
});

test("cached typecheck reuses successful checks and rebuilds damaged records", t => {
  const { check, cache } = project(t);
  function pass() {
    const result = check("--cache");
    assert.equal(result.status, 0, result.stdout + result.stderr);
  }
  pass();
  const good = readFileSync(cache, "utf8");
  const stamp = new Date("2001-01-01T00:00:00Z");
  utimesSync(cache, stamp, stamp);
  pass();
  assert.equal(statSync(cache).mtimeMs, stamp.getTime());

  const saved = JSON.parse(good);
  for (const broken of [null, { ...saved, inputs: "oops" }, { ...saved, inputs: [null] },
    { ...saved, inputs: [] }, { ...saved, inputs: saved.inputs.slice(1) }]) {
    writeFileSync(cache, JSON.stringify(broken));
    pass();
    assert.deepEqual(JSON.parse(readFileSync(cache, "utf8")), saved);
  }
});

test("uncached typecheck forwards compiler flags and flushes all piped diagnostics", t => {
  const { check, src, cache } = project(t);
  const count = 1000;
  writeFileSync(path.join(src, "many.ts"), Array.from({ length: count }, (_, i) =>
    'export const bad' + i + ': number = "oops";').join("\n"));
  for (const args of [[], ["--cache", "--pretty", "false"]]) {
    const result = check(...args);
    assert.equal(result.status, 2, result.stderr);
    assert.equal((result.stdout.match(/error TS2322/g) ?? []).length, count);
    assert.equal(existsSync(cache), false);
  }
});
