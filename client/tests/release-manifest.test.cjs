const assert = require("node:assert/strict");
const { spawnSync } = require("node:child_process");
const { createHash } = require("node:crypto");
const { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } = require("node:fs");
const { tmpdir } = require("node:os");
const { join } = require("node:path");
const test = require("node:test");
const { pathToFileURL } = require("node:url");

const script = join(__dirname, "../../scripts/build-release-manifest.mjs");
const commit = "0123456789ab";
const publishedAt = "2026-01-02T03:04:05Z";
const notes = "Release notes\nSecond line";
const targets = ["x86_64-unknown-linux-musl", "aarch64-unknown-linux-musl", "aarch64-apple-darwin", "x86_64-apple-darwin"];
const platforms = ["darwin-arm64", "darwin-x64"];
const contract = JSON.parse(readFileSync(join(__dirname, "../../protocol/openrpc.json")));

function fixture(t, version = "1.2.3") {
  const cwd = mkdtempSync(join(tmpdir(), "release-"));
  t.after(() => rmSync(cwd, { recursive: true, force: true }));
  for (const dir of ["client", "protocol", "dist"]) mkdirSync(join(cwd, dir));
  writeFileSync(join(cwd, "Cargo.toml"), `[workspace.package]\nversion = "${version}"\n`);
  writeFileSync(join(cwd, "client/package.json"), JSON.stringify({ version }));
  writeFileSync(join(cwd, "protocol/openrpc.json"), JSON.stringify(contract));
  const file = name => join(cwd, "dist", name);
  const assets = (keys, prefix, suffix = "") => Object.fromEntries(keys.map(key => {
    const filename = prefix + key + suffix;
    const bytes = Buffer.from("binary:" + filename);
    const sha256 = createHash("sha256").update(bytes).digest("hex");
    writeFileSync(file(filename), bytes);
    writeFileSync(file(filename + ".sha256"), `${sha256}  ${filename}\n`);
    return [key, { filename, sha256, size: bytes.length }];
  }));
  const trp = assets(targets, "trp-");
  const desktop = assets(platforms, `Troupe-${version}-`, ".dmg");
  const invoke = (...args) => spawnSync(process.execPath, [script, ...args], { cwd, encoding: "utf8" });
  const run = (time = publishedAt, text = notes) => invoke("dist", "v" + version, commit, time, text);
  const identity = (tag = "v" + version, ...extra) => invoke("--identity", tag, commit, ...extra);
  return { cwd, run, identity, file, trp, desktop };
}

for (const [version, channel] of [["1.2.3", "stable"], ["1.2.3-beta.2", "beta"]]) {
  test(`${channel} manifest and checksums contain exactly six verified assets and are reproducible`, t => {
    const { run, file, trp, desktop } = fixture(t, version);
    const result = run();
    assert.equal(result.status, 0, result.stderr);
    const manifest = readFileSync(file("release-manifest.json"), "utf8");
    assert.deepEqual(JSON.parse(manifest), {
      version, channel, tag: "v" + version, publishedAt, notes, contractVersion: contract.info.version, desktop, trp,
    });
    const sums = readFileSync(file("SHA256SUMS"), "utf8");
    assert.deepEqual(sums.trimEnd().split("\n").sort(), Object.values({ ...trp, ...desktop })
      .map(({ filename, sha256 }) => `${sha256}  ${filename}`).sort());
    assert.equal(run().status, 0);
    assert.equal(readFileSync(file("release-manifest.json"), "utf8"), manifest);
    assert.equal(readFileSync(file("SHA256SUMS"), "utf8"), sums);
  });
}

test("preflight validates semantic tags and legacy commit identity before building", t => {
  const { identity } = fixture(t);
  const legacy = "trp-nightly-" + commit;
  const result = identity(legacy);
  assert.equal(result.status, 0, result.stderr);
  assert.equal(JSON.parse(result.stdout).channel, "nightly");
  for (const tag of ["v1.2.4", "v1.2.3-beta", "trp-dev-abcdef123456", "trp-dev-0123456789ab00"]) {
    const invalid = identity(tag);
    assert.equal(invalid.status, 1);
    assert.match(invalid.stderr, /tag/);
  }
});

test("incomplete builds, tampering and mismatched builder filenames cannot publish either file", t => {
  for (const [filename, content, message] of [
    ["trp-aarch64-apple-darwin", null, /trp-aarch64-apple-darwin/],
    ["Troupe-1.2.3-darwin-x64.dmg", null, /darwin-x64/],
    ["trp-x86_64-unknown-linux-musl.sha256", null, /\.sha256/],
    ["Troupe-1.2.3-darwin-arm64.dmg", "damaged", /SHA-256/],
    ["trp-x86_64-apple-darwin", "damaged", /SHA-256/],
    ["trp-aarch64-unknown-linux-musl.sha256", "0".repeat(64) + "  other\n", /SHA-256/],
  ]) {
    const { file, run } = fixture(t);
    if (content === null) rmSync(file(filename));
    else writeFileSync(file(filename), content);
    const result = run();
    assert.equal(result.status, 1);
    assert.match(result.stderr, message);
    assert.equal(existsSync(file("SHA256SUMS")), false);
    assert.equal(existsSync(file("release-manifest.json")), false);
  }
});

test("a matching digest cannot make a zero-byte asset valid", t => {
  const { file, run } = fixture(t);
  const name = "trp-" + targets[0];
  writeFileSync(file(name), "");
  writeFileSync(file(name + ".sha256"), `${createHash("sha256").digest("hex")}  ${name}\n`);
  const result = run();
  assert.equal(result.status, 1);
  assert.match(result.stderr, /size/);
  assert.equal(existsSync(file("release-manifest.json")), false);
});

test("invalid publication timestamps fail validation", t => {
  const { run } = fixture(t);
  const result = run("yesterday");
  assert.equal(result.status, 1);
  assert.match(result.stderr, /publishedAt/);
});

for (const version of ["1.2.3-dev.1", "1.2.3-stable.1", "1.2.3-0", "1.2.3-RC.1", "1.2.3--rc.1"]) {
  test(`${version} stays on preview during preflight and publication`, t => {
    const { identity, run, file } = fixture(t, version);
    const result = identity();
    assert.equal(result.status, 0, result.stderr);
    assert.equal(JSON.parse(result.stdout).channel, "preview");
    const published = run();
    assert.equal(published.status, 0, published.stderr);
    assert.equal(JSON.parse(readFileSync(file("release-manifest.json"))).channel, "preview");
  });
}

for (const source of ["protocol/openrpc.json", "client/src/generated/contract.ts"]) {
  test(`preflight and manifest both reject drift in ${source}`, t => {
    const { cwd, identity, run, file } = fixture(t);
    mkdirSync(join(cwd, "client/src/generated"), { recursive: true });
    const generated = version => `export const CONTRACT_VERSION = "${version}" as const;\n`;
    writeFileSync(join(cwd, "client/src/generated/contract.ts"), generated(contract.info.version));
    const valid = identity();
    assert.equal(valid.status, 0, valid.stderr);
    assert.equal(JSON.parse(valid.stdout).contractVersion, contract.info.version);
    writeFileSync(join(cwd, source), source.endsWith(".json")
      ? JSON.stringify({ ...contract, methods: [] })
      : generated("sha256:0000000000000000"));
    for (const result of [identity(), run()]) {
      assert.equal(result.status, 1);
      assert.ok(result.stderr.includes(source), result.stderr);
      assert.match(result.stderr, /make generate/);
    }
    assert.equal(existsSync(file("SHA256SUMS")), false);
    assert.equal(existsSync(file("release-manifest.json")), false);
  });
}

test("empty release notes cannot publish a manifest", t => {
  const { run, file } = fixture(t);
  for (const text of ["", "   "]) {
    const result = run(publishedAt, text);
    assert.equal(result.status, 1);
    assert.match(result.stderr, /notes/);
    assert.equal(existsSync(file("SHA256SUMS")), false);
    assert.equal(existsSync(file("release-manifest.json")), false);
  }
});

test("identity mode rejects publication arguments and importing the module runs no CLI", t => {
  const { cwd, identity } = fixture(t);
  const invalid = identity("v1.2.3", publishedAt, notes);
  assert.equal(invalid.status, 1);
  assert.match(invalid.stderr, /--identity/);
  const result = spawnSync(process.execPath, ["--input-type=module", "-e",
    `await import(${JSON.stringify(pathToFileURL(script).href)})`], { cwd, encoding: "utf8" });
  assert.equal(result.status, 0, result.stderr);
  assert.equal(result.stdout, "");
  assert.equal(result.stderr, "");
});
