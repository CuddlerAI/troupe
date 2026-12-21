const assert = require("node:assert/strict");
const { spawnSync } = require("node:child_process");
const { mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } = require("node:fs");
const { tmpdir } = require("node:os");
const { join, resolve } = require("node:path");
const test = require("node:test");

const root = resolve(__dirname, "../..");
const runner = join(root, "scripts/run-layout-check.mjs");

function fixture(t) {
  const dir = mkdtempSync(join(tmpdir(), "troupe-layout-"));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  return dir;
}

function run(dir, scripts, jobs, args = []) {
  const result = spawnSync(process.execPath, [runner, ...scripts, "--", ...args], {
    cwd: dir, encoding: "utf8", timeout: 15000, env: { ...process.env, LAYOUT_JOBS: jobs },
  });
  assert.ifError(result.error);
  return result;
}

test("layout workers overlap up to LAYOUT_JOBS and forward output paths and sizes unchanged", t => {
  const dir = fixture(t);
  const scripts = ["a.mjs", "b.mjs", "c.mjs", "d.mjs"];
  const args = ["--out", join(dir, "shots with spaces"), "800x600", "1280x800"];
  for (const script of scripts) {
    writeFileSync(join(dir, script), `
      import { appendFileSync, readFileSync } from "node:fs";
      import { setTimeout } from "node:timers/promises";
      const log = event => appendFileSync("events", JSON.stringify([event, "${script}", ...process.argv.slice(2)]) + "\\n");
      log("start");
      const deadline = Date.now() + 5000;
      while (readFileSync("events", "utf8").trim().split("\\n").length < 2) {
        if (Date.now() > deadline) throw Error("Second worker did not start");
        await setTimeout(10);
      }
      await setTimeout(100);
      log("end");
    `);
  }
  const result = run(dir, scripts, "2", args);
  assert.equal(result.status, 0, result.stderr);
  const events = readFileSync(join(dir, "events"), "utf8").trim().split("\n").map(line => JSON.parse(line));
  const started = [];
  let active = 0, peak = 0;
  for (const [event, script, ...received] of events) {
    assert.deepEqual(received, args);
    if (event === "start") started.push(script);
    active += event === "start" ? 1 : -1;
    peak = Math.max(peak, active);
  }
  assert.equal(peak, 2);
  assert.equal(active, 0);
  assert.deepEqual(started.slice(0, 2).sort(), scripts.slice(0, 2));
  assert.deepEqual(started.sort(), scripts);
});

test("layout failures keep both streams and still drain the queue", t => {
  const dir = fixture(t);
  writeFileSync(join(dir, "fail.mjs"), 'console.log("before error"); console.error("failure detail"); process.exitCode = 3;');
  writeFileSync(join(dir, "last.mjs"), 'console.log("last ran");');
  const result = run(dir, ["fail.mjs", "last.mjs"], "1");
  assert.equal(result.status, 1);
  const output = result.stdout + result.stderr;
  for (const message of ["fail.mjs", "before error", "failure detail", "last ran"]) assert.ok(output.includes(message), output);
});

test("invalid layout concurrency fails instead of silently skipping scripts", t => {
  const dir = fixture(t);
  for (const jobs of ["0", "-1", "1.5", "bad"]) {
    const result = run(dir, ["unused.mjs"], jobs);
    assert.notEqual(result.status, 0);
    assert.match(result.stderr, /LAYOUT_JOBS/);
  }
});

test("failed Chromium launches clean only their own temporary directories", t => {
  const dir = fixture(t);
  mkdirSync(join(dir, "tmp-neighbor"));
  for (const script of ["flow", "pane", "plugin"]) {
    const result = spawnSync(process.execPath, [join(root, "client/dist/tests/layout", script + "-layout.js"), "--out", dir], {
      encoding: "utf8", timeout: 10000, env: { ...process.env, LAYOUT_CHROMIUM: join(dir, "missing-browser") },
    });
    assert.ifError(result.error);
    assert.notEqual(result.status, 0);
    assert.match(result.stderr, /missing-browser/);
    assert.deepEqual(readdirSync(dir).sort(), ["tmp-neighbor"]);
  }
});
