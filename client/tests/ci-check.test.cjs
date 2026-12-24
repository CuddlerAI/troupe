const assert = require("node:assert/strict");
const { spawnSync } = require("node:child_process");
const { mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, symlinkSync, writeFileSync } = require("node:fs");
const { tmpdir } = require("node:os");
const { join, resolve } = require("node:path");
const test = require("node:test");

const root = resolve(__dirname, "../..");

function check(t, { fail = "", skipLayout = false, skipBackend = false, skipHc = false } = {}) {
  const cwd = mkdtempSync(join(tmpdir(), "troupe-ci-"));
  t.after(() => rmSync(cwd, { recursive: true, force: true }));
  const logs = join(cwd, "logs");
  mkdirSync(logs);
  mkdirSync(join(cwd, "scripts"));
  symlinkSync(join(root, "scripts/run-check.sh"), join(cwd, "scripts/run-check.sh"));
  writeFileSync(join(cwd, "scripts/check-hc-leaks.py"), `
import os, sys
from pathlib import Path
if "--count-only" in sys.argv:
    Path("counted").touch()
else:
    assert Path(os.environ["TP_HC_FIXTURE_MANIFEST"]).is_dir()
    if os.environ["EXPECT_BACKEND"] == "1":
        assert Path("backend-done").exists()
    else:
        assert not Path("backend-done").exists()
    if os.environ["SKIP_LAYOUT"] != "1":
        assert Path("layout-done").exists() == (os.environ["FAIL"] != "check-client-build")
    Path("checked").touch()
    sys.exit(os.environ["FAIL"] == "leaks")
`);
  writeFileSync(join(cwd, "make"), `#!/bin/bash
set -eu
test -f counted
cd "$TP_HC_FIXTURE_MANIFEST"
touch "$1"
case "$1" in
  check-backend|check-repo-static)
    if [[ $EXPECT_BACKEND == 1 ]]; then
      for ((i=0; i<250; i++)); do
        if [[ -e check-backend && -e check-repo-static ]]; then break; fi
        sleep .02
      done
      test -e check-backend && test -e check-repo-static || exit 7
    fi
    if [[ $1 == check-backend ]]; then touch ../backend-done; fi ;;
  check-client-test) test -f check-client-build ;;
  layout-check-built) test -f check-client-test; touch ../layout-done ;;
  check-hc)
    if [[ $EXPECT_BACKEND == 1 ]]; then test -f ../backend-done || exit 8; fi
    test -f check-client-test || exit 8
    [[ $SKIP_LAYOUT == 1 || -f ../layout-done ]] || exit 8
    touch ../hc ;;
esac
echo "$1 output"
[[ $FAIL != "$1" ]]
`, { mode: 0o755 });
  const baseEnv = Object.fromEntries(
    Object.entries(process.env).filter(
      ([key]) => !["CI_BACKEND_SLOTS", "CI_LOCK_DIR", "CI_SKIP_BACKEND", "CI_SKIP_HC"].includes(key),
    ),
  );
  const result = spawnSync("make", ["-f", join(root, "Makefile"), "check-ci", "MAKE=" + join(cwd, "make")], {
    cwd, timeout: 15000, encoding: "utf8", env: {
      ...baseEnv,
      TMPDIR: cwd,
      CHECK_LOG_DIR: logs,
      FAIL: fail,
      SKIP_LAYOUT: skipLayout ? "1" : "0",
      CI_SKIP_BACKEND: skipBackend ? "1" : "0",
      CI_SKIP_HC: skipHc ? "1" : "0",
      EXPECT_BACKEND: skipBackend ? "0" : "1",
    },
  });
  assert.ifError(result.error);
  assert.equal(result.status, fail ? 2 : 0, result.stdout + result.stderr);
  const files = readdirSync(cwd);
  assert.ok(files.includes("checked"));
  assert.equal(files.includes("hc"), !skipHc && ["", "check-hc", "leaks"].includes(fail));
  assert.deepEqual(files.filter(name => name.startsWith("troupe-check.")), []);
  assert.deepEqual(readdirSync(logs).filter(name => name.endsWith(".failed.log")), fail ? [fail + ".failed.log"] : []);
  return Array.from(result.stdout.matchAll(/^(\S+) output$/gm), match => match[1]);
}

test("local checks run repository static checks before the backend and share all CI stages except layout", t => {
  const makefile = readFileSync(join(root, "Makefile"), "utf8");
  const suite = makefile.match(/^check-suite: (.+)\n((?:\t.+\n)+)/m);
  const fix = "Keep the check-suite stages in Makefile and the targets in scripts/run-check.sh in sync. Only layout-check-built is CI-only.";
  assert.ok(suite, fix);
  const prerequisites = suite[1].trim().split(/\s+/);
  const commands = Array.from(suite[2].matchAll(/\$\(MAKE\) (\S+)/g), match => match[1]);
  assert.equal(prerequisites[0], "check-repo-static", "Run check-repo-static before check-backend in Makefile's check-suite.");
  assert.deepEqual(check(t).sort(), [...prerequisites, ...commands, "layout-check-built"].sort(), fix);
});

test("a failed browser install skips only layout and still runs backend, client, hc and leak checks", t => {
  const stages = check(t, { skipLayout: true });
  assert.ok(!stages.includes("layout-check-built"), "With SKIP_LAYOUT=1 skip layout-check-built and preserve the browser installation failure.");
});

test("CI shares one manifest, waits for both lines before hc and checks leaks last", t => { check(t); });
test("CI skips backend and hc in frontend-only mode while preserving frontend and leak checks", t => {
  const stages = check(t, { skipBackend: true, skipHc: true });
  assert.deepEqual(stages.sort(), ["check-client-build", "check-client-test", "check-repo-static", "layout-check-built"]);
});
test("CI skips only backend in frontend-hc mode while preserving frontend, hc and leak checks", t => {
  const stages = check(t, { skipBackend: true, skipHc: false });
  assert.deepEqual(stages.sort(), ["check-client-build", "check-client-test", "check-hc", "check-repo-static", "layout-check-built"]);
});
for (const failure of ["check-backend", "check-repo-static", "check-client-build", "check-client-test", "layout-check-built", "check-hc", "leaks"]) {
  test("CI reports " + failure + " failure and still checks leaks after both lines", t => check(t, { fail: failure }));
}
