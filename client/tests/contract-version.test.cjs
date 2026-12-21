const assert = require("node:assert/strict");
const { createHash } = require("node:crypto");
const test = require("node:test");
const { spawnSync } = require("node:child_process");
const { mkdtempSync, mkdirSync, readFileSync, writeFileSync, rmSync } = require("node:fs");
const { tmpdir } = require("node:os");
const path = require("node:path");

const repoRoot = path.join(__dirname, "../..");
const script = path.join(repoRoot, "scripts/contract-version.mjs");

function canonical(value) {
  if (value === null || typeof value !== "object") return JSON.stringify(value);
  if (Array.isArray(value)) return `[${value.map(canonical).join(",")}]`;
  const keys = Object.keys(value).sort((a, b) => Buffer.compare(Buffer.from(a, "utf8"), Buffer.from(b, "utf8")));
  return `{${keys.map(key => `${JSON.stringify(key)}:${canonical(value[key])}`).join(",")}}`;
}

function hashOf(doc) {
  const { info, ...rest } = doc;
  const strippedInfo = Object.fromEntries(Object.entries(info).filter(([key]) => key !== "version"));
  const digest = createHash("sha256").update(canonical({ ...rest, info: strippedInfo }), "utf8").digest("hex");
  return `sha256:${digest.slice(0, 16)}`;
}

function buildDocument({ methods = ["a"], errors = { e1: { code: 1001, message: "m1" } }, version } = {}) {
  const base = {
    components: { errors, schemas: { S1: { type: "object", properties: { id: { type: "string" } } } } },
    info: { title: "Troupe client contract", version: version ?? "" },
    methods: methods.map(name => ({ name, params: [], result: { name: "result", schema: {} } })),
    openrpc: "1.3.2",
    "x-notifications": [{ name: "events.push", params: [] }],
  };
  base.info.version = version === undefined ? hashOf(base) : version;
  return base;
}

function clientContractSource(version, methods = ["a"]) {
  return [
    "// Generated from protocol/openrpc.json. Run make generate to update.",
    `export type Methods = ${methods.map(m => JSON.stringify(m)).join(" | ")};`,
    "",
    `export const CONTRACT_VERSION = ${JSON.stringify(version)} as const;`,
    "",
  ].join("\n");
}

function cleanGitEnvironment(extra = {}) {
  const env = { ...process.env, ...extra };
  for (const name of Object.keys(env)) {
    if (name.startsWith("GIT_")) delete env[name];
  }
  return env;
}

function gitRaw(dir, ...args) {
  return spawnSync("git", [
    "-c", "user.name=test",
    "-c", "user.email=test@example.invalid",
    "-c", "commit.gpgsign=false",
    ...args,
  ], { cwd: dir, encoding: "utf8", env: cleanGitEnvironment() });
}

function git(dir, ...args) {
  const result = gitRaw(dir, ...args);
  assert.equal(result.status, 0, result.stderr);
  return result.stdout.trim();
}

function writeContract(dir, contract, { withClient = false, clientVersion } = {}) {
  mkdirSync(path.join(dir, "protocol"), { recursive: true });
  writeFileSync(path.join(dir, "protocol/openrpc.json"), `${JSON.stringify(contract, null, 2)}\n`);
  if (withClient) {
    mkdirSync(path.join(dir, "client/src/generated"), { recursive: true });
    const methods = Array.isArray(contract.methods) ? contract.methods.map(m => m.name ?? String(m)) : [];
    const version = clientVersion ?? contract.info.version;
    writeFileSync(path.join(dir, "client/src/generated/contract.ts"), clientContractSource(version, methods));
  }
}

function runCheck(dir, env = {}) {
  const childEnv = cleanGitEnvironment(env);
  childEnv.GIT_CEILING_DIRECTORIES = tmpdir();
  return spawnSync(process.execPath, [script], { cwd: dir, encoding: "utf8", env: childEnv });
}

test("an unchanged contract keeps its version and passes check", t => {
  const dir = mkdtempSync(path.join(tmpdir(), "contract-version-"));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const first = buildDocument({ methods: ["a"] });
  const second = buildDocument({ methods: ["a"] });
  assert.match(first.info.version, /^sha256:[0-9a-f]{16}$/);
  assert.equal(first.info.version, second.info.version);
  writeContract(dir, first, { withClient: true });
  const result = runCheck(dir);
  assert.equal(result.status, 0, result.stderr);
});

test("a changed contract gets a new version and fails check when version does not match content", t => {
  const dir = mkdtempSync(path.join(tmpdir(), "contract-version-"));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const original = buildDocument({ methods: ["a"] });
  const stale = buildDocument({ methods: ["a", "b"], version: original.info.version });
  const regenerated = buildDocument({ methods: ["a", "b"] });
  assert.notEqual(regenerated.info.version, original.info.version);

  writeContract(dir, stale, { withClient: true });
  const failed = runCheck(dir);
  assert.equal(failed.status, 1);
  assert.match(failed.stderr, new RegExp(original.info.version));
  assert.match(failed.stderr, new RegExp(regenerated.info.version));
  assert.match(failed.stderr, /make generate/);
  assert.doesNotMatch(failed.stderr, /crates\/contract\/src\/openrpc\.rs/);

  writeContract(dir, regenerated, { withClient: true });
  const passed = runCheck(dir);
  assert.equal(passed.status, 0, passed.stderr);
});

test("a missing version or mismatched client CONTRACT_VERSION fails check with regenerate hint", t => {
  const dir = mkdtempSync(path.join(tmpdir(), "contract-version-"));
  t.after(() => rmSync(dir, { recursive: true, force: true }));

  const missing = buildDocument({ methods: ["a"], version: "" });
  delete missing.info.version;
  writeContract(dir, missing);
  const missingResult = runCheck(dir);
  assert.equal(missingResult.status, 1);
  assert.match(missingResult.stderr, /info\.version/);
  assert.match(missingResult.stderr, /make generate/);

  const valid = buildDocument({ methods: ["a"] });
  writeContract(dir, valid, { withClient: true, clientVersion: "sha256:0000000000000000" });
  const clientMismatch = runCheck(dir);
  assert.equal(clientMismatch.status, 1);
  assert.match(clientMismatch.stderr, /client\/src\/generated\/contract\.ts/);
  assert.match(clientMismatch.stderr, /make generate/);
});

test("a changed contract larger than one MiB must still be checked", t => {
  const dir = mkdtempSync(path.join(tmpdir(), "contract-version-"));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const methods = Array.from({ length: 20000 }, (_, index) => `method-${index}-${"x".repeat(20)}`);
  const original = buildDocument({ methods });
  const stale = buildDocument({ methods: [...methods, "new-method"], version: original.info.version });
  const regenerated = buildDocument({ methods: [...methods, "new-method"] });
  writeContract(dir, stale);
  const failed = runCheck(dir);
  assert.equal(failed.status, 1);
  assert.match(failed.stderr, new RegExp(regenerated.info.version));
  assert.match(failed.stderr, /make generate/);
  writeContract(dir, regenerated);
  const passed = runCheck(dir);
  assert.equal(passed.status, 0, passed.stderr);
});

test("two branches that both change the contract pass after rebasing and regenerating without manual version edits", t => {
  const dir = mkdtempSync(path.join(tmpdir(), "contract-version-"));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const baseErrors = { e1: { code: 1001, message: "m1" } };
  const baseDoc = buildDocument({ methods: ["a"], errors: baseErrors });
  const integrationErrors = { ...baseErrors, e2: { code: 1002, message: "m2" } };
  const integrationDoc = buildDocument({ methods: ["a"], errors: integrationErrors });
  const featureDoc = buildDocument({ methods: ["a", "b"], errors: baseErrors });
  const combinedDoc = buildDocument({ methods: ["a", "b"], errors: integrationErrors });

  git(dir, "init", "-q", "-b", "integration");
  writeContract(dir, baseDoc, { withClient: true });
  git(dir, "add", "-A");
  git(dir, "commit", "-q", "-m", "base");
  git(dir, "checkout", "-q", "-b", "feature");

  git(dir, "checkout", "-q", "integration");
  writeContract(dir, integrationDoc, { withClient: true });
  git(dir, "commit", "-q", "-am", "other contract change");

  git(dir, "checkout", "-q", "feature");
  writeContract(dir, featureDoc, { withClient: true });
  git(dir, "commit", "-q", "-am", "feature contract change");

  const rebase = gitRaw(dir, "rebase", "integration");
  assert.notEqual(rebase.status, 0);
  writeContract(dir, combinedDoc, { withClient: true });
  git(dir, "add", "-A");
  const continued = gitRaw(dir, "-c", "core.editor=true", "rebase", "--continue");
  assert.equal(continued.status, 0, continued.stderr);

  const checked = runCheck(dir);
  assert.equal(checked.status, 0, checked.stderr);
  const merged = JSON.parse(readFileSync(path.join(dir, "protocol/openrpc.json"), "utf8"));
  assert.equal(merged.info.version, combinedDoc.info.version);
  assert.notEqual(merged.info.version, baseDoc.info.version);
  assert.notEqual(merged.info.version, integrationDoc.info.version);
  assert.notEqual(merged.info.version, featureDoc.info.version);
});

test("two branches that both change disjoint parts of the contract cannot merge without conflict or bypass version check", t => {
  const dir = mkdtempSync(path.join(tmpdir(), "contract-version-"));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const baseErrors = { e1: { code: 1001, message: "m1" } };
  const baseDoc = buildDocument({ methods: ["a"], errors: baseErrors });
  const integrationErrors = { ...baseErrors, e2: { code: 1002, message: "m2" } };
  const integrationDoc = buildDocument({ methods: ["a"], errors: integrationErrors });
  const featureDoc = buildDocument({ methods: ["a", "b"], errors: baseErrors });
  const combinedDoc = buildDocument({ methods: ["a", "b"], errors: integrationErrors });

  git(dir, "init", "-q", "-b", "integration");
  writeContract(dir, baseDoc, { withClient: true });
  git(dir, "add", "-A");
  git(dir, "commit", "-q", "-m", "base");
  git(dir, "checkout", "-q", "-b", "feature");

  git(dir, "checkout", "-q", "integration");
  writeContract(dir, integrationDoc, { withClient: true });
  git(dir, "commit", "-q", "-am", "integration contract change");

  git(dir, "checkout", "-q", "feature");
  writeContract(dir, featureDoc, { withClient: true });
  git(dir, "commit", "-q", "-am", "feature contract change");

  git(dir, "checkout", "-q", "integration");
  const merge = gitRaw(dir, "merge", "--no-commit", "--no-ff", "feature");
  assert.notEqual(merge.status, 0);
  const conflicted = git(dir, "diff", "--name-only", "--diff-filter=U").split("\n").sort();
  assert.deepEqual(conflicted, ["client/src/generated/contract.ts", "protocol/openrpc.json"]);
  const conflictedJson = readFileSync(path.join(dir, "protocol/openrpc.json"), "utf8");
  assert.match(conflictedJson, /<<<<<<< HEAD/);
  assert.match(conflictedJson, new RegExp(integrationDoc.info.version));
  assert.match(conflictedJson, new RegExp(featureDoc.info.version));
  git(dir, "merge", "--abort");

  const squash = gitRaw(dir, "merge", "--squash", "feature");
  assert.notEqual(squash.status, 0);
  const squashConflicted = git(dir, "diff", "--name-only", "--diff-filter=U").split("\n").sort();
  assert.deepEqual(squashConflicted, ["client/src/generated/contract.ts", "protocol/openrpc.json"]);

  const badManualResolution = buildDocument({
    methods: ["a", "b"],
    errors: integrationErrors,
    version: integrationDoc.info.version,
  });
  writeContract(dir, badManualResolution, { withClient: true });
  const checked = runCheck(dir);
  assert.equal(checked.status, 1);
  assert.match(checked.stderr, new RegExp(combinedDoc.info.version));
  assert.match(checked.stderr, /make generate/);
});

test("a branch that leaves the contract alone passes after the base branch publishes a new version", t => {
  const dir = mkdtempSync(path.join(tmpdir(), "contract-version-"));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const baseDoc = buildDocument({ methods: ["a"] });
  const integrationDoc = buildDocument({ methods: ["a", "c"] });

  git(dir, "init", "-q", "-b", "integration");
  writeContract(dir, baseDoc, { withClient: true });
  git(dir, "add", "-A");
  git(dir, "commit", "-q", "-m", "base");
  git(dir, "checkout", "-q", "-b", "feature");
  writeFileSync(path.join(dir, "README.md"), "feature work\n");
  git(dir, "add", "-A");
  git(dir, "commit", "-q", "-m", "unrelated change");

  git(dir, "checkout", "-q", "integration");
  writeContract(dir, integrationDoc, { withClient: true });
  git(dir, "commit", "-q", "-am", "other contract change");

  git(dir, "checkout", "-q", "feature");
  const result = runCheck(dir, { CONTRACT_BASE: "integration" });
  assert.equal(result.status, 0, result.stderr);

  git(dir, "checkout", "-q", "integration");
  git(dir, "merge", "--squash", "feature");
  const afterMerge = runCheck(dir, { CONTRACT_BASE: "integration" });
  assert.equal(afterMerge.status, 0, afterMerge.stderr);
  const merged = JSON.parse(readFileSync(path.join(dir, "protocol/openrpc.json"), "utf8"));
  assert.equal(merged.info.version, integrationDoc.info.version);
});

test("checked-in openrpc.json and generated contract.ts match the content hash", () => {
  const result = runCheck(repoRoot);
  assert.equal(result.status, 0, result.stderr);
  const openrpc = JSON.parse(readFileSync(path.join(repoRoot, "protocol/openrpc.json"), "utf8"));
  assert.match(openrpc.info.version, /^sha256:[0-9a-f]{16}$/);
});

test("version check works outside a git checkout and ignores caller GIT_DIR", t => {
  const outside = mkdtempSync(path.join(tmpdir(), "contract-version-outside-"));
  const dir = mkdtempSync(path.join(tmpdir(), "contract-version-nogit-"));
  t.after(() => {
    rmSync(outside, { recursive: true, force: true });
    rmSync(dir, { recursive: true, force: true });
  });
  git(outside, "init", "-q", "-b", "integration");
  writeFileSync(path.join(outside, "README.md"), "");
  git(outside, "add", "-A");
  git(outside, "commit", "-q", "-m", "outside");
  const before = git(outside, "rev-parse", "HEAD");

  const doc = buildDocument({ methods: ["a"] });
  const reordered = {
    "x-notifications": doc["x-notifications"],
    openrpc: doc.openrpc,
    methods: doc.methods,
    info: { version: doc.info.version, title: doc.info.title },
    components: doc.components,
  };
  writeContract(dir, reordered, { withClient: true });
  const result = runCheck(dir, { GIT_DIR: outside });
  assert.equal(result.status, 0, result.stderr);
  assert.equal(git(outside, "rev-parse", "HEAD"), before);
});
