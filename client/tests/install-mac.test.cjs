const assert = require("node:assert/strict");
const { spawnSync } = require("node:child_process");
const { createHash } = require("node:crypto");
const {
  chmodSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, readlinkSync, renameSync, rmSync, symlinkSync, writeFileSync,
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
    [ "$2 $3 $4" = "--proto $PROTOCOLS --tlsv1.2" ]
    if [ "$FAULT" = private ] || { [ "$FAULT" = private-image ] && [ "$1" = -fL ]; }; then
      echo curl >> "$TRACE"
      exit 22
    fi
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
  stub("osascript", `
    [ "$1 $2 $3" = "-l JavaScript -" ]
    target="$(cd "$TROUPE_APP_DIR/Troupe.app" && pwd -P)"
    if [ "$#" = 5 ]; then
      [ "$4" = "$TROUPE_APP_DIR/Troupe.app" ]
      [ -f "$4/old" ] && [ -f "$5/new" ]
      echo swap >> "$TRACE"
      if [ "$FAULT" = swap ]; then exit 1; fi
      if [ -x /usr/bin/osascript ]; then exec /usr/bin/osascript "$@"; fi
      mv "$4" "$5.old" && mv "$5" "$4" && mv "$5.old" "$5"
      exit 0
    fi
    [ "$4" = "$target" ]
    exec "${process.execPath}" -e '
      const fs = require("node:fs");
      const { FAULT, TRACE, RUNNING } = process.env;
      const target = process.argv[1];
      const app = path => ({
        bundleURL: { URLByResolvingSymlinksInPath: { path: { js: path } } },
        processIdentifier: FAULT === "timeout" ? ${process.pid} : 99999999,
        get terminate() {
          if (path !== target) throw Error("Attempted to quit another copy");
          fs.appendFileSync(TRACE, "quit\\n");
          return FAULT !== "quit";
        },
      });
      const apps = [app("/Other/Troupe.app")];
      if (RUNNING === "1") apps.push(app(target));
      const ObjC = { import() {} };
      const $ = { NSRunningApplication: { runningApplicationsWithBundleIdentifier: id => {
        if (id !== "ai.cuddler.troupe") throw Error("Wrong bundle identifier");
        return { js: apps };
      } } };
      const run = require("node:vm").runInNewContext(fs.readFileSync(0, "utf8") + "\\nrun", { ObjC, $ });
      console.log(run([target]));
    ' "$target"`);
  stub("sleep", `echo wait >> "$TRACE"`);
  stub("open", `
    [ "$1" = "$TROUPE_APP_DIR/Troupe.app" ]
    [ -f "$1/new" ]
    echo open >> "$TRACE"`);

  function run(env = {}, { args = [], pipe = false, expectStage = false } = {}) {
    const result = spawnSync("/bin/sh", pipe ? ["-c", command] : [installer, ...args], {
      cwd, encoding: "utf8", timeout: 10000,
      env: {
        PATH: `${bin}:/bin:/usr/bin`, TMPDIR: tmp, TROUPE_APP_DIR: apps, TRACE: trace,
        STAGE_PREFIX: join(env.TROUPE_APP_DIR || apps, ".Troupe-install."),
        SYSTEM: "Darwin", MACHINE: "arm64", INSTALLER: installer, FAULT: "", RUNNING: "0", PROTOCOLS: "=https", ...env,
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
  return { app, apps, bin, cwd, run, stub, tmp };
}

function installed(t, sums) {
  const setup = fixture(t, sums);
  mkdirSync(setup.app);
  writeFileSync(join(setup.app, "old"), "original");
  return setup;
}

const repo = "example-org/app_v1.test";
const tag = "v1.2.3-preview.20261225000000.1";

function github(stub) {
  stub("gh", `
    [ "$GH_PROMPT_DISABLED" = 1 ]
    if [ "$FAULT" = auth ]; then exit 4; fi
    if [ "$1" = api ]; then
      [ "$2" = "repos/${repo}/releases?per_page=100" ]
      [ "$3 $4" = "--paginate --jq" ]
      echo releases >> "$TRACE"
      printf '%s' "$RELEASES"
      exit 0
    fi
    [ "$1 $2" = "release download" ]
    shift 2
    version=latest
    if [ "$1" != --repo ]; then version=$1; shift; fi
    [ "$1 $3 $5 $6" = "--repo --pattern --clobber --output" ]
    echo "gh $2 $version $4" >> "$TRACE"
    case "$4" in
      SHA256SUMS) cp sums "$7" ;;
      *.dmg) cp image "$7" ;;
      *) exit 2 ;;
    esac`);
}

test("help works before checking the platform or downloading", t => {
  const { run } = fixture(t);
  for (const flag of ["-h", "--help"]) {
    const result = run({ SYSTEM: "Linux" }, { args: [flag] });
    assert.equal(result.status, 0, result.stderr);
    for (const option of ["--repo", "--tag", "--preview", "--base-url"]) assert.ok(result.stdout.includes(option));
    assert.deepEqual(result.calls, []);
  }
});

test("rejects unsafe or conflicting arguments before any download", t => {
  const { run } = fixture(t);
  for (const args of [
    ["--repo"], ["--tag"], ["--base-url"], ["--other"], ["extra"],
    ["--tag", tag, "--preview"], ["--preview", "--tag", tag],
    ["--base-url", base, "--repo", repo], ["--preview", "--base-url", base],
    ["--tag", tag, "--tag", tag], ["--base-url", base, "--base-url", base],
    ...["", "owner", "/r", "o/", "a/b/c", "a b/c", "./b", "a/.", "a/..", "a/b..c", "a@b/c", "a/b\n"]
      .map(value => ["--repo", value]),
    ...["", "-x", ".tag", "v1..2", "../v1", "v1/2", "v1?", "v1.", "v1.lock", "a b", "v1\n"]
      .map(value => ["--tag", value]),
    ...["", "file:///x", "https://", "https:///x", "https://user@host", "https://u:p@host/path",
      "https://host/path?query", "https://host/#frag", "https://host\n", "https://a b", "https://host:bad",
      "http://example.org", "http://localhost.evil", "http://127.0.0.1:80@elsewhere", "http://localhost:65536"]
      .map(value => ["--base-url", value]),
  ]) {
    const result = run({}, { args });
    assert.equal(result.status, 1, JSON.stringify(args));
    assert.ok(result.stderr);
    assert.deepEqual(result.calls, []);
  }
});

for (const [args, url] of [
  [["--repo", repo], `https://github.com/${repo}/releases/latest/download`],
  [["--repo", repo, "--tag", tag], `https://github.com/${repo}/releases/download/${tag}`],
  [["--tag", tag], `https://github.com/CuddlerAI/troupe/releases/download/${tag}`],
  [["--base-url", "https://mirror.example.org:8443/assets///"], "https://mirror.example.org:8443/assets"],
  [["--base-url", "http://localhost:8080/", "--tag", tag], `http://localhost:8080/${tag}`],
  [["--base-url", "http://127.0.0.1/images"], "http://127.0.0.1/images"],
]) {
  test(`downloads and verifies both files from ${url}`, t => {
    const { run, app } = fixture(t);
    const result = run({ PROTOCOLS: url.startsWith("http:") ? "=http,https" : "=https" }, { args });
    assert.equal(result.status, 0, result.stderr);
    assert.deepEqual(result.calls, [url + "/SHA256SUMS", url + "/" + arm, "attach", "ditto", "detach"]);
    assert.equal(readFileSync(join(app, "new"), "utf8"), image);
  });
}

for (const [args, owner, version] of [
  [["--repo", repo, "--tag", tag], repo, tag],
  [["--repo", repo], repo, "latest"],
  [["--tag", tag], "CuddlerAI/troupe", tag],
]) {
  test(`falls back to authenticated downloads for ${owner} ${version}`, t => {
    const { run, stub } = fixture(t);
    github(stub);
    const result = run({ FAULT: "private" }, { args });
    assert.equal(result.status, 0, result.stderr);
    assert.deepEqual(result.calls, [
      "curl", `gh ${owner} ${version} SHA256SUMS`, `gh ${owner} ${version} ${arm}`, "attach", "ditto", "detach",
    ]);
  });
}

test("mirror failures never fall back to GitHub", t => {
  const { run, stub } = fixture(t);
  github(stub);
  const result = run({ FAULT: "private" }, { args: ["--base-url", "https://mirror.example.org"] });
  assert.notEqual(result.status, 0);
  assert.deepEqual(result.calls, ["curl"]);
});

test("an image download failure still falls back after curl returned a valid manifest", t => {
  const { run, stub } = fixture(t);
  github(stub);
  const result = run({ FAULT: "private-image" }, { args: ["--repo", repo, "--tag", tag] });
  assert.equal(result.status, 0, result.stderr);
  assert.deepEqual(result.calls.slice(0, 3), [
    `https://github.com/${repo}/releases/download/${tag}/SHA256SUMS`, "curl", `gh ${repo} ${tag} ${arm}`,
  ]);
});

test("unavailable GitHub CLI after a curl failure gives installation and login instructions", t => {
  const { run, stub } = fixture(t);
  stub("gh", "exit 127");
  const result = run({ FAULT: "private" }, { args: ["--repo", repo] });
  assert.equal(result.status, 1);
  assert.match(result.stderr, /Install GitHub CLI.*gh auth login/);
  assert.deepEqual(result.calls, ["curl"]);
});

const releases = [
  "true\ttrue\t2026-12-27T01:00:00Z\tv2.0.0-rc.2",
  "false\tfalse\t2026-12-26T01:00:00Z\tv1.3.0",
  `false\ttrue\t2026-12-25T02:00:00Z\t${tag}`,
  "false\ttrue\t2026-12-25T01:00:00Z\tv2.0.0-rc.1",
].join("\n");
const previewArgs = ["--repo", repo, "--preview"];

function homeGithubCli(t, relative = false) {
  const { bin, cwd, run, stub } = fixture(t);
  const home = relative ? cwd : join(cwd, "Test Home");
  mkdirSync(join(home, ".local/bin"), { recursive: true });
  github(stub);
  renameSync(join(bin, "gh"), join(home, ".local/bin/gh"));
  for (const tool of [
    "/bin/cat", "/bin/cp", "/bin/mkdir", "/bin/mv", "/bin/rm", "/usr/bin/awk", "/usr/bin/mktemp", "/usr/bin/shasum",
  ]) {
    symlinkSync(tool, join(bin, basename(tool)));
  }
  const env = {
    PATH: bin, HOME: relative ? "." : home + "///", RELEASES: releases,
    GH_CONFIG_DIR: join(cwd, "gh-config"), GH_HOST: "localhost:1",
  };
  return { preview: () => run(env, { args: previewArgs }), stub };
}

test("preview finds gh under an absolute HOME with spaces when PATH lacks gh", t => {
  const { preview } = homeGithubCli(t);
  const result = preview();
  assert.equal(result.status, 0, result.stderr);
  assert.deepEqual(result.calls, [
    "releases", `gh ${repo} ${tag} SHA256SUMS`, `gh ${repo} ${tag} ${arm}`, "attach", "ditto", "detach",
  ]);
});

test("preview ignores gh under a relative HOME", t => {
  const { preview } = homeGithubCli(t, true);
  const result = preview();
  assert.equal(result.status, 1);
  assert.match(result.stderr, /gh auth login/);
  assert.deepEqual(result.calls, []);
});

test("preview stops after a failing gh on PATH even when HOME has a working gh", t => {
  const { preview, stub } = homeGithubCli(t);
  stub("gh", 'echo path-gh >> "$TRACE"; exit 4');
  const result = preview();
  assert.equal(result.status, 1);
  assert.match(result.stderr, /gh auth login/);
  assert.deepEqual(result.calls, ["path-gh"]);
});

test("preview uses the most recently published non-draft prerelease for both downloads", t => {
  const { run, stub } = fixture(t);
  github(stub);
  const result = run({ RELEASES: releases }, { args: previewArgs });
  assert.equal(result.status, 0, result.stderr);
  assert.deepEqual(result.calls, [
    "releases", `gh ${repo} ${tag} SHA256SUMS`, `gh ${repo} ${tag} ${arm}`, "attach", "ditto", "detach",
  ]);
});

for (const [fault, data, error] of [
  ["auth", "", /gh auth login/],
  ["no prerelease", releases.split("\n").slice(0, 2).join("\n"), /no .*prerelease/i],
  ["invalid tag", "false\ttrue\t2026-12-25T01:00:00Z\t../escape", /tag/],
]) {
  test(`preview rejects ${fault} before downloading`, t => {
    const { run, stub } = fixture(t);
    github(stub);
    const result = run({ FAULT: fault, RELEASES: data }, { args: previewArgs });
    assert.equal(result.status, 1);
    assert.match(result.stderr, error);
    assert.deepEqual(result.calls, fault === "auth" ? [] : ["releases"]);
  });
}

for (const args of [previewArgs, ["--repo", repo, "--tag", tag], ["--base-url", base]]) {
  for (const sums of [entry(arm) + entry(arm), entry(arm).replace(digest, "0".repeat(64))]) {
    test(`${args.at(-1)} rejects ${sums.includes(digest) ? "duplicate entries" : "a corrupt image"} before mounting`, t => {
      const { app, run, stub } = installed(t, sums);
      github(stub);
      const result = run({ RELEASES: releases, FAULT: args.includes("--tag") ? "private" : "" }, { args });
      assert.notEqual(result.status, 0);
      assert.ok(!result.calls.includes("attach"));
      assert.deepEqual(readdirSync(app), ["old"]);
    });
  }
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

test("a running app quits only after verification, mount and staging, then reopens the new bundle", t => {
  const { run } = installed(t);
  const result = run({ RUNNING: "1" });
  assert.equal(result.status, 0, result.stderr);
  assert.deepEqual(result.calls, [manifest, base + "/" + arm, "attach", "ditto", "quit", "swap", "open", "detach"]);
});

test("a failed atomic swap preserves the existing bundle", t => {
  const { run, app } = installed(t);
  const result = run({ RUNNING: "1", FAULT: "swap" });
  assert.notEqual(result.status, 0);
  assert.deepEqual(result.calls.slice(-3), ["quit", "swap", "detach"]);
  assert.deepEqual(readdirSync(app), ["old"]);
});

for (const fault of ["quit", "timeout"]) {
  test(`a graceful quit failure (${fault}) preserves the running app`, t => {
    const { run, app } = installed(t);
    const result = run({ RUNNING: "1", FAULT: fault });
    assert.notEqual(result.status, 0);
    assert.match(result.stderr, /quit/i);
    assert.ok(result.calls.includes("quit"));
    assert.equal(result.calls.includes("wait"), fault === "timeout");
    assert.ok(!result.calls.includes("open"));
    assert.equal(result.calls.at(-1), "detach");
    assert.deepEqual(readdirSync(app), ["old"]);
    assert.equal(readFileSync(join(app, "old"), "utf8"), "original");
  });
}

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
    const result = run({ FAULT: fault, RUNNING: "1" });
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
