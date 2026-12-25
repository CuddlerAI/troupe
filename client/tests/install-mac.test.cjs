const assert = require("node:assert/strict");
const { spawnSync } = require("node:child_process");
const { createHash } = require("node:crypto");
const {
  chmodSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, readlinkSync, rmSync, symlinkSync, writeFileSync,
} = require("node:fs");
const { tmpdir } = require("node:os");
const { basename, join } = require("node:path");
const test = require("node:test");

const root = join(__dirname, "../..");
const installer = join(root, "scripts/install-mac.sh");
const source = "https://raw.githubusercontent.com/CuddlerAI/troupe/main/scripts/install-mac.sh";
const command = `curl -fsSL ${source} | sh`;
const base = "https://github.com/CuddlerAI/troupe/releases/latest/download";
const manifest = base + "/SHA256SUMS";
const arm = "Troupe-1.2.3-darwin-arm64.dmg";
const intel = "Troupe-1.2.3-darwin-x64.dmg";
const image = "test disk image";
const digest = createHash("sha256").update(image).digest("hex");
const entry = name => `${digest}  ${name}\n`;

function fixture(t, sums = entry(arm) + entry(intel)) {
  const cwd = mkdtempSync(join(tmpdir(), "troupe-installer-"));
  const bin = join(cwd, "bin");
  const tmp = join(cwd, "temp files");
  const apps = join(cwd, "Test Applications");
  const app = join(apps, "Troupe.app");
  const trace = join(cwd, "trace");
  for (const dir of [bin, tmp, apps]) mkdirSync(dir);
  t.after(() => {
    chmodSync(apps, 0o755);
    rmSync(cwd, { recursive: true, force: true });
  });
  writeFileSync(trace, "");
  writeFileSync(join(cwd, "sums"), sums);
  writeFileSync(join(cwd, "image"), image);
  const stub = (name, body) => writeFileSync(join(bin, name), `#!/bin/sh\nset -eu\n${body}\n`, { mode: 0o755 });
  stub("uname", `
    case "$1" in
      -s) echo "$SYSTEM" ;;
      -m) echo "$MACHINE" ;;
      *) exit 2 ;;
    esac`);
  stub("curl", `
    if [ "$#" = 2 ]; then
      [ "$1" = -fsSL ]
      echo "$2" >> "$TRACE"
      cat "$INSTALLER"
      exit 0
    fi
    [ "$2 $3 $4" = "--proto =https --tlsv1.2" ]
    case "$1" in
      -fsSL) echo "$5" >> "$TRACE"; [ "$6" = -o ]; cp sums "$7" ;;
      -fL) echo "$6" >> "$TRACE"; [ "$5 $7" = "--progress-bar -o" ]; cp image "$8" ;;
      *) exit 2 ;;
    esac`);
  stub("hdiutil", `
    printf '%s\\n' "$@" >> paths
    case "$1" in
      attach)
        echo attach >> "$TRACE"
        [ "$3 $4 $5" = "-nobrowse -readonly -mountpoint" ]
        [ -d "$6" ]
        echo "$6" > mountpoint
        if [ "$FAULT" = missing-app ]; then exit 0; fi
        mkdir "$6/Troupe.app"
        cp "$2" "$6/Troupe.app/new"
        ;;
      detach)
        if [ "$2" = -force ]; then
          [ "$3" = "$(cat mountpoint)" ]
          echo force-detach >> "$TRACE"
        else
          [ "$2" = "$(cat mountpoint)" ]
          echo detach >> "$TRACE"
          [ "$FAULT" != busy ]
        fi
        ;;
      *) exit 2 ;;
    esac`);
  stub("ditto", `
    printf '%s\\n' "$@" >> paths
    echo ditto >> "$TRACE"
    case "$2" in
      "$STAGE_PREFIX"*/Troupe.app) ;;
      *) exit 2 ;;
    esac
    if [ "$FAULT" = missing-stage ]; then exit 0; fi
    cp -R "$1" "$2"
    if [ "$FAULT" = copy ]; then exit 3; fi`);

  function run(env = {}, { pipe = false, expectStage = false } = {}) {
    const result = spawnSync("/bin/sh", pipe ? ["-c", command] : [installer], {
      cwd, encoding: "utf8", timeout: 10000,
      env: {
        PATH: `${bin}:/bin:/usr/bin`, TMPDIR: tmp, TROUPE_APP_DIR: apps, TRACE: trace,
        STAGE_PREFIX: join(env.TROUPE_APP_DIR || apps, ".Troupe-install."),
        SYSTEM: "Darwin", MACHINE: "arm64", INSTALLER: installer, FAULT: "", ...env,
      },
    });
    assert.ifError(result.error);
    assert.deepEqual(readdirSync(tmp), []);
    const remaining = readdirSync(apps).filter(name => name !== "Troupe.app");
    assert.equal(remaining.length, expectStage ? 1 : 0);
    if (expectStage) assert.match(remaining[0], /^\.Troupe-install\./);
    const stage = expectStage ? join(apps, remaining[0]) : undefined;
    return { ...result, stage, calls: readFileSync(trace, "utf8").trim().split("\n").filter(Boolean) };
  }
  return { app, apps, cwd, run, stub, tmp };
}

function installed(t, sums) {
  const setup = fixture(t, sums);
  mkdirSync(setup.app);
  writeFileSync(join(setup.app, "old"), "original");
  return setup;
}

for (const [machine, dmg, pipe] of [["arm64", arm, false], ["x86_64", intel, true]]) {
  test(`installs the verified ${machine} image via ${pipe ? "curl | sh" : "/bin/sh"}`, t => {
    const { app, run } = fixture(t);
    const result = run({ MACHINE: machine }, { pipe });
    assert.equal(result.status, 0, result.stderr);
    assert.deepEqual(result.calls, [
      ...(pipe ? [source] : []), manifest, `${base}/${dmg}`, "attach", "ditto", "detach",
    ]);
    assert.ok(result.stdout.includes(`Downloading ${dmg}...`));
    assert.ok(result.stdout.includes(`Installed ${app}`));
    assert.equal(readFileSync(join(app, "new"), "utf8"), image);
  });
}

test("trailing slashes are removed from mount, copy and installation paths", t => {
  const { app, apps, cwd, run, tmp } = fixture(t);
  const result = run({ TMPDIR: tmp + "/", TROUPE_APP_DIR: apps + "///" });
  assert.equal(result.status, 0, result.stderr);
  assert.deepEqual(result.calls.slice(-3), ["attach", "ditto", "detach"]);
  assert.doesNotMatch(readFileSync(join(cwd, "paths"), "utf8"), /\/\//);
  assert.doesNotMatch(result.stdout, /\/\//);
  assert.ok(result.stdout.includes(`Installed ${app}`));
  assert.equal(readFileSync(join(app, "new"), "utf8"), image);
});

test("a root TMPDIR keeps a single leading slash", t => {
  const { run, stub } = fixture(t);
  stub("mktemp", `
    echo "$2" >> "$TRACE"
    exit 6`);
  const result = run({ TMPDIR: "/" });
  assert.equal(result.status, 6);
  assert.deepEqual(result.calls, ["/troupe-install.XXXXXXXX"]);
});

test("a relative application directory resolves from the starting directory", t => {
  const { app, apps, run } = fixture(t);
  const result = run({ TROUPE_APP_DIR: basename(apps) });
  assert.equal(result.status, 0, result.stderr);
  assert.equal(readFileSync(join(app, "new"), "utf8"), image);
});

test("an upgrade through a symlink leaves the application directory link intact", t => {
  const { app, apps, cwd, run } = installed(t);
  const link = join(cwd, "Linked Applications");
  symlinkSync(apps, link, "dir");
  const result = run({ TROUPE_APP_DIR: link });
  assert.equal(result.status, 0, result.stderr);
  assert.equal(readlinkSync(link), apps);
  assert.deepEqual(readdirSync(app), ["new"]);
});

test("an upgrade replaces the entire existing bundle", t => {
  const { app, run } = installed(t);
  const result = run();
  assert.equal(result.status, 0, result.stderr);
  assert.deepEqual(readdirSync(app), ["new"]);
  assert.equal(readFileSync(join(app, "new"), "utf8"), image);
});

test("a busy disk image is detached with force after a normal detach fails", t => {
  const { run } = fixture(t);
  const result = run({ FAULT: "busy" });
  assert.equal(result.status, 0, result.stderr);
  assert.deepEqual(result.calls.slice(-2), ["detach", "force-detach"]);
});

for (const [reason, fault, steps] of [
  ["checksum mismatch", "checksum", []],
  ["missing app in the image", "missing-app", ["attach", "detach"]],
  ["failed copy", "copy", ["attach", "ditto", "detach"]],
  ["missing staged bundle during the final move", "missing-stage", ["attach", "ditto", "detach"]],
]) {
  test(`a ${reason} leaves the original app intact`, t => {
    const sums = fault === "checksum" ? entry(arm).replace(digest, "0".repeat(64)) : entry(arm);
    const { app, run } = installed(t, sums);
    const result = run({ FAULT: fault });
    assert.notEqual(result.status, 0);
    if (fault === "missing-app") assert.match(result.stderr, /Troupe\.app/);
    if (fault === "copy") assert.equal(result.status, 3);
    assert.deepEqual(result.calls, [manifest, `${base}/${arm}`, ...steps]);
    assert.deepEqual(readdirSync(app), ["old"]);
    assert.equal(readFileSync(join(app, "old"), "utf8"), "original");
  });
}

test("a failed final move restores a dangling Troupe.app symlink", t => {
  const { app, run } = fixture(t);
  symlinkSync("missing", app);
  const result = run({ FAULT: "missing-stage" });
  assert.notEqual(result.status, 0);
  assert.deepEqual(result.calls, [manifest, `${base}/${arm}`, "attach", "ditto", "detach"]);
  assert.equal(readlinkSync(app), "missing");
});

test("a failed rollback reports and preserves the backup while cleaning the download", t => {
  const { app, run, stub } = installed(t);
  stub("mv", `
    if [ "$1" = -- ]; then shift; fi
    if [ "$2" = "$TROUPE_APP_DIR/Troupe.app" ]; then
      basename "$1" >> "$TRACE"
      exit 4
    fi
    exec /bin/mv -- "$@"`);
  const result = run({}, { expectStage: true });
  assert.equal(result.status, 4);
  assert.deepEqual(result.calls.slice(-3), ["Troupe.app", "detach", "Troupe.app.old"]);
  const backup = join(result.stage, "Troupe.app.old");
  assert.ok(result.stderr.includes(`Failed to restore ${app}; previous app remains at ${backup}`), result.stderr);
  assert.equal(readFileSync(join(backup, "old"), "utf8"), "original");
});

for (const fault of ["copy", "missing-stage"]) {
  test(`a stage cleanup error after ${fault} still removes the download`, t => {
    const { app, run, stub } = installed(t);
    stub("rm", `
      case "$*" in
        *"/.Troupe-install."*) exit 5 ;;
      esac
      exec /bin/rm "$@"`);
    const result = run({ FAULT: fault }, { expectStage: true });
    assert.equal(result.status, fault === "copy" ? 3 : 1);
    assert.equal(result.calls.at(-1), "detach");
    assert.equal(readFileSync(join(app, "old"), "utf8"), "original");
  });
}

for (const [signal, code] of [["INT", 130], ["TERM", 143]]) {
  test(`SIG${signal} after moving the original app restores it and cleans up`, t => {
    const { app, run, stub } = installed(t);
    stub("mv", `
      /bin/mv "$@"
      case "$*" in
        */Troupe.app.old) kill -${signal} "$PPID" ;;
      esac`);
    const result = run();
    assert.equal(result.status, code, result.stderr);
    assert.equal(result.calls.at(-1), "detach");
    assert.deepEqual(readdirSync(app), ["old"]);
    assert.equal(readFileSync(join(app, "old"), "utf8"), "original");
  });
}

for (const [reason, env, error] of [
  ["non-macOS system", { SYSTEM: "Linux" }, /macOS/],
  ["unsupported architecture", { MACHINE: "i386" }, /architecture/],
  ["missing application directory", { TROUPE_APP_DIR: "missing" }, /directory/],
]) {
  test(`rejects ${reason} before downloading`, t => {
    const { run } = fixture(t);
    const result = run(env);
    assert.equal(result.status, 1, result.stderr);
    assert.match(result.stderr, error);
    assert.deepEqual(result.calls, []);
  });
}

test("rejects a read-only application directory before downloading", t => {
  if (process.getuid?.() === 0) return t.skip("Root can write to read-only directories.");
  const { apps, run } = fixture(t);
  chmodSync(apps, 0o555);
  const result = run();
  assert.equal(result.status, 1, result.stderr);
  assert.match(result.stderr, /writable/);
  assert.deepEqual(result.calls, []);
});

for (const [reason, sums] of [
  ["path traversal", entry("../" + arm)],
  ["invalid characters", entry("Troupe-1?2-darwin-arm64.dmg")],
  ["consecutive dots", entry("Troupe-1..2-darwin-arm64.dmg")],
  ["unexpected prefix", entry("Other-1-darwin-arm64.dmg")],
  ["missing architecture", entry(intel)],
  ["extra fields", entry(arm).trimEnd() + " extra\n"],
  ["duplicate names", entry(arm) + entry(arm)],
  ["multiple versions for one architecture", entry("Troupe-0.1.1-darwin-arm64.dmg") + entry("Troupe-0.1.2-darwin-arm64.dmg")],
  ["a short digest", entry(arm).slice(1)],
  ["a non-hexadecimal digest", "g" + entry(arm).slice(1)],
  ["a single separating space", entry(arm).replace("  ", " ")],
  ["CRLF line endings", entry(arm).replace("\n", "\r\n")],
  ["a leading asterisk", entry(arm).replace("  ", " *")],
  ["a malformed second entry", entry(arm) + entry(arm).trimEnd() + " extra\n"],
]) {
  test(`rejects SHA256SUMS with ${reason} before downloading a disk image`, t => {
    const { run } = fixture(t, sums);
    const result = run();
    assert.equal(result.status, 1, result.stderr);
    assert.match(result.stderr, /SHA256SUMS/);
    assert.deepEqual(result.calls, [manifest]);
  });
}

for (const file of ["README.md", "README.zh-CN.md"]) {
  test(`${file} links to the installer and includes the one-line command`, () => {
    const readme = readFileSync(join(root, file), "utf8");
    assert.ok(readme.includes("[scripts/install-mac.sh](scripts/install-mac.sh)"), "Link to scripts/install-mac.sh.");
    assert.ok(readme.includes("\n```sh\n" + command + "\n```\n"), `Use a single line: ${command}`);
  });
}
