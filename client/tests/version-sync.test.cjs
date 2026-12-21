const assert = require("node:assert/strict");
const { spawnSync } = require("node:child_process");
const { mkdirSync, mkdtempSync, rmSync, symlinkSync, writeFileSync } = require("node:fs");
const { tmpdir } = require("node:os");
const { join } = require("node:path");
const test = require("node:test");

function check(t, cargo, client) {
  const cwd = mkdtempSync(join(tmpdir(), "version-sync-"));
  t.after(() => rmSync(cwd, { recursive: true, force: true }));
  mkdirSync(join(cwd, "client"));
  writeFileSync(join(cwd, "Cargo.toml"), `[workspace.package]\nversion = '${cargo}' # release\n`);
  writeFileSync(join(cwd, "client/package.json"), JSON.stringify({ version: client }));
  symlinkSync(join(__dirname, "../../scripts"), join(cwd, "scripts"), "dir");
  return spawnSync(process.execPath, ["scripts/check-version-sync.mjs"], { cwd, encoding: "utf8" });
}

test("matching release and prerelease versions pass", t => {
  for (const version of ["0.1.1", "1.2.3-beta.1"]) {
    const result = check(t, version, version);
    assert.equal(result.status, 0, result.stderr);
    assert.equal(result.stdout.trim(), version);
  }
});

test("different versions report both files and how to synchronize them", t => {
  const result = check(t, "1.2.3", "1.2.4");
  assert.equal(result.status, 1);
  assert.match(result.stderr, /Cargo\.toml.*1\.2\.3/);
  assert.match(result.stderr, /client\/package\.json.*1\.2\.4/);
  assert.match(result.stderr, /Please.*match/);
});

test("identical invalid versions cannot pass via normalization", t => {
  for (const version of ["v1.2.3", "1.2", "1.2.03", "1.2.3-beta.01", " 1.2.3", null]) {
    const result = check(t, version, version);
    assert.equal(result.status, 1);
    assert.match(result.stderr, /SemVer/);
  }
});

test("matching build metadata is reserved for the trp fingerprint", t => {
  for (const version of ["1.2.3+build", "1.2.3-beta.1+build.42"]) {
    const result = check(t, version, version);
    assert.equal(result.status, 1);
    assert.ok(result.stderr.includes(`Cargo.toml [workspace.package].version = "${version}"`));
    assert.ok(result.stderr.includes(`client/package.json version = "${version}"`));
    assert.ok(result.stderr.includes("Please match both versions using valid SemVer (e.g. 1.2.3 or 1.2.3-beta.1) without a v prefix or build metadata"));
  }
});
