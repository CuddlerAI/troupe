const assert = require("node:assert/strict");
const { spawnSync } = require("node:child_process");
const { copyFileSync, mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } = require("node:fs");
const { tmpdir } = require("node:os");
const { join } = require("node:path");
const test = require("node:test");
const { PNG } = require("pngjs");

const read = file => readFileSync(join(__dirname, "..", file));
const rebuild = "Generate with macOS sips and iconutil -c icns from client/assets/icon.png. Avoid assembling raw PNG files manually.";

function icnsChunks() {
  const file = read("assets/icon.icns");
  assert.equal(file.toString("latin1", 0, 4), "icns", rebuild);
  assert.ok(file.length >= 8 && file.readUInt32BE(4) === file.length, `Invalid ICNS length. ${rebuild}`);
  const chunks = new Map();
  for (let offset = 8; offset < file.length;) {
    assert.ok(offset + 8 <= file.length, `Truncated ICNS header. ${rebuild}`);
    const type = file.toString("latin1", offset, offset + 4);
    const length = file.readUInt32BE(offset + 4);
    assert.ok(length > 8 && length <= file.length - offset, `Invalid ${type} chunk length. ${rebuild}`);
    assert.ok(!chunks.has(type), `Duplicate ICNS chunk ${type}. ${rebuild}`);
    chunks.set(type, file.subarray(offset + 8, offset + length));
    offset += length;
  }
  return chunks;
}

function readIconPng(type, png) {
  assert.ok(png, `Missing ${type}. ${rebuild}`);
  assert.equal(png.toString("hex", 0, 8), "89504e470d0a1a0a", `Invalid ${type} PNG signature. ${rebuild}`);
  const blocks = new Set();
  for (let offset = 8; offset < png.length;) {
    assert.ok(offset + 12 <= png.length, `Truncated ${type} PNG chunk. ${rebuild}`);
    const length = png.readUInt32BE(offset);
    const name = png.toString("latin1", offset + 4, offset + 8);
    offset += 12 + length;
    assert.ok(offset <= png.length, `Invalid ${type} ${name} length. ${rebuild}`);
    if (name === "IEND") break;
    if (length > 0) blocks.add(name);
  }
  assert.ok(blocks.has("sRGB") && blocks.has("eXIf"), `${type} requires sRGB and eXIf. ${rebuild}`);
  try {
    return PNG.sync.read(png);
  } catch (error) {
    assert.fail(`Invalid ${type} PNG: ${error.message}. ${rebuild}`);
  }
}

test("the iconutil ICNS uses ARGB and a binary plist instead of legacy icp4 and icp5", () => {
  const chunks = icnsChunks();
  for (const [type, magic] of Object.entries({ ic04: "ARGB", ic05: "ARGB", info: "bplist00" })) {
    assert.equal(chunks.get(type)?.toString("latin1", 0, magic.length), magic, `Expected iconutil ${type} (${magic}). ${rebuild}`);
  }
  for (const type of ["icp4", "icp5"]) assert.ok(!chunks.has(type), `Unexpected ${type}. ${rebuild}`);
  assert.equal(chunks.size, 11, `Expected two ARGB icons, eight PNGs and one plist. ${rebuild}`);
});

test("all eight iconutil PNG sizes include sRGB and eXIf metadata", () => {
  const chunks = icnsChunks();
  const sizes = { ic11: 32, ic12: 64, ic07: 128, ic08: 256, ic13: 256, ic09: 512, ic14: 512, ic10: 1024 };
  for (const [type, size] of Object.entries(sizes)) {
    const { width, height, data } = readIconPng(type, chunks.get(type));
    assert.deepEqual([width, height], [size, size], `Wrong ${type} dimensions. ${rebuild}`);
    if (type === "ic10") assert.ok(data.equals(PNG.sync.read(read("assets/icon.png")).data), rebuild);
  }
});

test("the 1024px RGBA app icon has visible artwork with transparent corners and edge midpoints", () => {
  const { width, height, colorType, data } = PNG.sync.read(read("assets/icon.png"));
  assert.deepEqual([width, height, colorType], [1024, 1024, 6]);
  const alpha = (x, y) => data[(y * width + x) * 4 + 3];
  for (const x of [0, width - 1]) {
    for (const y of [0, height - 1]) assert.equal(alpha(x, y), 0);
  }
  for (const [x, y] of [[512, 0], [512, 1023], [0, 512], [1023, 512]]) {
    assert.equal(alpha(x, y), 0, `Expected a transparent margin at (${x}, ${y})`);
  }
  assert.equal(alpha(512, 512), 255);
});

test("the built page loads the local ribbon favicon under the existing CSP", () => {
  const html = read("dist/index.html").toString();
  assert.match(html, /<link rel="icon" type="image\/svg\+xml" href="favicon\.svg">/);
  assert.match(html, /default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' blob:; object-src 'none'"/);
  const svg = read("assets/favicon.svg");
  assert.ok(read("dist/favicon.svg").equals(svg));
  assert.match(svg.toString(), /<svg [^>]*viewBox="0 0 64 64"/);
  assert.equal(svg.toString().match(/<path\b/g)?.length, 2);
});

const bundle = "release/Troupe-darwin-arm64/Troupe.app";

function packageMac(t, env = {}) {
  const cwd = mkdtempSync(join(tmpdir(), "troupe-icon-"));
  t.after(() => rmSync(cwd, { recursive: true, force: true }));
  for (const dir of ["client", "scripts", "trp-bin"]) mkdirSync(join(cwd, dir));
  copyFileSync(join(__dirname, "../../scripts/package-mac.sh"), join(cwd, "scripts/package-mac.sh"));
  for (const file of ["assets", "dist", "package.json"]) symlinkSync(join(__dirname, "..", file), join(cwd, "client", file));
  const { version, devDependencies } = require("../package.json");
  writeFileSync(join(cwd, "trp-bin/trp-aarch64-apple-darwin"), `#!/bin/sh
case "$1" in
  --version) echo 'trp ${version}' ;;
  --build-info) echo '{"controlVersion":"${version}"}' ;;
  *) exit 2 ;;
esac
`, { mode: 0o755 });

  const fixture = `
    uname() { echo Darwin; }
    node() {
      case "$*" in
        scripts/check-version-sync.mjs) echo "${version}" ;;
        "-p process.arch") echo arm64 ;;
        *electron/package.json*) echo "${devDependencies.electron}" ;;
        *) command node "$@" ;;
      esac
    }
    bash() { :; }
    npm() { :; }
    esbuild() { if [[ $PRINT_BUILD == 1 ]]; then printf '%s\\n' "$@"; fi; }
    electron-packager() {
      [[ " $* " == *" --icon=$PWD/assets/icon.icns "* ]] || exit 2
      cmp -s assets/favicon.svg "$1/dist/favicon.svg" || exit 2
      resources=release/Troupe-darwin-arm64/Troupe.app/Contents/Resources
      mkdir -p "$resources"
      cp assets/icon.icns "$resources/Troupe.icns"
      echo default > "$resources/Electron.icns"
      for arg in "$@"; do
        case "$arg" in
          --extra-resource=*) cp "\${arg#*=}" "$resources/" ;;
          --osx-*) echo "$arg" ;;
        esac
      done
    }
    plutil() {
      [[ $6 == "$bundle/Contents/Info.plist" ]] || exit 2
      case "$2" in
        CFBundleIconFile) echo "$ICON_NAME" ;;
        CFBundleShortVersionString) echo "${version}" ;;
        *) exit 2 ;;
      esac
    }
    codesign() { printf 'codesign'; printf ' %q' "$@"; echo; }
    xcrun() { printf 'xcrun'; printf ' %q' "$@"; echo; }
    ditto() { exit 0; }
    source "$0"
  `;
  return spawnSync("bash", ["-c", fixture, "scripts/package-mac.sh"], {
    cwd, encoding: "utf8", timeout: 5000,
    env: { PATH: process.env.PATH, TMPDIR: cwd, CARGO_TARGET_DIR: cwd, ICON_NAME: "Troupe", PRINT_BUILD: "0", ...env },
  });
}

test("macOS packaging injects the validated release repository into the main process", t => {
  for (const repo of [undefined, "", "Example_1/desktop.test-2"]) {
    const result = packageMac(t, { TROUPE_RELEASE_REPO: repo, PRINT_BUILD: "1" });
    assert.equal(result.status, 0, result.stderr);
    const args = result.stdout.split("\n");
    assert.equal(args[0], "src/main.ts");
    assert.ok(args.includes('--define:__TROUPE_RELEASE_REPO__="' + (repo || "CuddlerAI/troupe") + '"'));
  }
});

test("macOS packaging rejects invalid release repositories before building", t => {
  for (const repo of ["a", "./b", "a/.", "a/", "/b", "a/b/c", "a/a..b", "../b", "a/b?", "a/b\n", "a/é"]) {
    const result = packageMac(t, { TROUPE_RELEASE_REPO: repo, PRINT_BUILD: "1" });
    assert.equal(result.status, 1, repo);
    assert.match(result.stderr, /TROUPE_RELEASE_REPO/);
    assert.equal(result.stdout, "");
  }
});

test("macOS packaging stages the favicon and checks the icon chosen by Info.plist before signing verification", t => {
  for (const [name, expected] of [["Troupe", 0], ["Troupe.icns", 0], ["Missing", 1], ["Electron.icns", 1]]) {
    const result = packageMac(t, { ICON_NAME: name });
    assert.equal(result.status, expected, `${name}: ${result.stderr}`);
    if (expected === 1) assert.equal(result.stdout, "");
  }
});

test("macOS packaging signs the app ad hoc before verifying trp and the full bundle without notarization", t => {
  const result = packageMac(t);
  assert.equal(result.status, 0, result.stderr);
  assert.deepEqual(result.stdout.trim().split("\n"), [
    `codesign --force --deep --sign - ${bundle}`,
    `codesign --verify --strict ${bundle}/Contents/Resources/trp`,
    `codesign --verify --deep --strict ${bundle}`,
  ]);
});

test("macOS packaging preserves the Developer ID signature and validates the notarized bundle", t => {
  const result = packageMac(t, {
    TROUPE_MAC_SIGN_IDENTITY: "Developer ID Application: Test",
    TROUPE_MAC_NOTARY_PROFILE: "Test Profile",
  });
  assert.equal(result.status, 0, result.stderr);
  assert.deepEqual(result.stdout.trim().split("\n"), [
    "--osx-sign.identity=Developer ID Application: Test",
    "--osx-notarize.keychainProfile=Test Profile",
    `codesign --verify --strict ${bundle}/Contents/Resources/trp`,
    `codesign --verify --deep --strict ${bundle}`,
    `xcrun stapler validate ${bundle}`,
  ]);
});
