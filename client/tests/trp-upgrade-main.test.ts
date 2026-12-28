import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { mkdir, mkdtemp, open, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { CONTRACT_VERSION, type ControlInfo, type Machine } from "../src/generated/contract";
import { fingerprint } from "../src/machine-api";
import {
  controlBinding, desktopTarget, warmControlTrpCache, initializeLocalControlTrp, installDesktopTrp, isControlInfo,
  prepareControlUpgrade, refreshManagedDesktopTrp,
} from "../src/trp-upgrade-main";

test("upgrade IPC validates the channel and count before building a native prompt", () => {
  const info = { controlVersion: "1.0.0", contractVersion: "old" };
  assert.ok(isControlInfo(info));
  assert.ok(isControlInfo({ ...info, buildChannel: null, connectedOtherClients: null }));
  assert.ok(isControlInfo({ ...info, buildChannel: "rc-1", connectedOtherClients: 0 }));
  assert.ok(isControlInfo({ ...info, buildChannel: "stable", connectedOtherClients: Number.MAX_SAFE_INTEGER }));
  for (const bad of [null, [], {}, { ...info, controlVersion: 1 }, { ...info, contractVersion: 1 }])
    assert.equal(isControlInfo(bad), false);
  for (const buildChannel of ["", "1beta", "RC", "bad channel", "dev\nSwitch now", ["dev"], 123])
    assert.equal(isControlInfo({ ...info, buildChannel }), false, "reject invalid build channels before prompting");
  for (const connectedOtherClients of [-1, 1.5, Number.MAX_SAFE_INTEGER + 1, Infinity, NaN, "2", false])
    assert.equal(isControlInfo({ ...info, connectedOtherClients }), false, "require a non-negative safe client count");
});

test("binding IPC validates the client and Desktop Machine before marking the profile connected", () => {
  const info = { controlVersion: "1.0.0", contractVersion: CONTRACT_VERSION };
  const desktop = { address: { kind: "desktop", clientId: "desk" }, setup: { kind: "ready" }, trpManaged: true };
  assert.ok(controlBinding(info, "desk", undefined));
  assert.ok(controlBinding(info, "desk", desktop));
  assert.ok(controlBinding(info, "desk", { ...desktop, setup: { kind: "probing" }, trpManaged: false }));
  assert.equal(controlBinding({ ...info, contractVersion: "other" }, "desk", desktop), undefined);
  for (const clientId of [null, undefined, false, 123, [], ""])
    assert.equal(controlBinding(info, clientId, undefined), undefined, "require a desktop client ID");
  for (const bad of [null, [], {}, { ...desktop, address: null }, { ...desktop, address: { kind: "ssh" } },
    { ...desktop, address: { kind: "desktop", clientId: "other" } }, { ...desktop, setup: null },
    { ...desktop, setup: { kind: "unknown" } }, { ...desktop, trpManaged: "true" }])
    assert.equal(controlBinding(info, "desk", bad), undefined, "reject malformed or unrelated Desktop Machines");
});

async function upgradeControl(...args: Parameters<typeof prepareControlUpgrade>) {
  const plan = await prepareControlUpgrade(...args);
  await plan?.run();
}

test("a confirmed Desktop Machine installs the matching app binary offline and preserves the open executable", async t => {
  const dir = await mkdtemp(join(tmpdir(), "troupe-desktop-install-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const bundled = join(dir, "Resources/trp"), installed = join(dir, ".local/bin/trp");
  const version = "0.1.1+0123456789ab.stable.123456789abcdef0";
  const old = "#!/bin/sh\necho 'trp 0.1.0'\n";
  const candidate = `#!/bin/sh\necho 'trp ${version}'\n`;
  await mkdir(join(dir, "Resources"));
  await mkdir(join(dir, ".local/bin"), { recursive: true });
  await writeFile(bundled, candidate, { mode: 0o755 });
  await writeFile(installed, old, { mode: 0o755 });
  const running = await open(installed);
  t.after(() => running.close());
  await installDesktopTrp(installed, bundled, version, () => { throw Error("offline"); });
  assert.equal(await readFile(installed, "utf8"), candidate);
  assert.equal(await running.readFile("utf8"), old);

  await writeFile(bundled, old);
  await writeFile(installed, old);
  await assert.rejects(installDesktopTrp(installed, bundled, version, async () => Buffer.from(old)), /fingerprint/);
  assert.equal(await readFile(installed, "utf8"), old);
  await installDesktopTrp(installed, bundled, version, async () => Buffer.from(candidate));
  assert.equal(await readFile(installed, "utf8"), candidate);
});

test("a local profile switch cancels an in-flight Machine binary install before replacing the executable", async t => {
  const dir = await mkdtemp(join(tmpdir(), "troupe-switch-control-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const binary = join(dir, "trp");
  const previous = "#!/bin/sh\necho 'trp 0.1.1'\n";
  await writeFile(binary, previous, { mode: 0o755 });
  const connection = new AbortController();
  await assert.rejects(installDesktopTrp(binary, binary, "0.1.2", async () => {
    connection.abort();
    return Buffer.from("#!/bin/sh\necho 'trp 0.1.2'\n");
  }, { signal: connection.signal }), { name: "AbortError" });
  assert.equal(await readFile(binary, "utf8"), previous);
});

test("the desktop handshake upgrades a legacy control plane, asks before crossing channels and directs older clients to update", async t => {
  const dir = await mkdtemp(join(tmpdir(), "troupe-control-upgrade-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const local = { controlVersion: "0.10.0", buildCommit: "001122334455", buildChannel: "stable", contractVersion: CONTRACT_VERSION };
  const remote = { controlVersion: "0.9.9", contractVersion: "sha256:1111111111111111", buildChannel: "stable" };
  const binary = join(dir, "trp");
  const upgraded = join(dir, "upgraded");
  const env = { ...process.env, HOME: dir, PATH: dir + ":" + process.env.PATH, TROUPE_CONTROL_HOST: "test-control" };
  const fixture = `#!/bin/sh
case "$1" in
--build-info) echo '${JSON.stringify(local)}';;
--version) echo 'trp ${local.controlVersion}+${local.buildCommit}.stable.${CONTRACT_VERSION.slice(7)}';;
machine) [ "$3" = "aarch64-unknown-linux-musl" ] && cat "$0";;
control) echo "$*" > "$HOME/upgraded";;
esac
`;
  await writeFile(binary, fixture, { mode: 0o755 });
  await writeFile(join(dir, "ssh"), '#!/bin/sh\nwhile [ "$1" != "--" ]; do shift; done\nshift 2\nif [ "$1" = "uname" ]; then echo "Linux aarch64"; else /bin/sh -c "$*"; fi\n', { mode: 0o755 });
  const noPrompt = async () => { throw Error("Unexpected channel prompt"); };
  await upgradeControl(binary, { ...remote, controlVersion: "99.0.0", contractVersion: CONTRACT_VERSION }, env, undefined, noPrompt);
  await assert.rejects(readFile(upgraded), { code: "ENOENT" });
  await upgradeControl(binary, { ...remote, buildChannel: undefined }, env, undefined, noPrompt);
  assert.equal((await readFile(upgraded, "utf8")).trim(), "control upgrade");
  await rm(upgraded);
  await assert.rejects(upgradeControl(binary, { ...remote, controlVersion: "0.11.0" }, env, undefined, noPrompt), /Update the desktop client/);
  await assert.rejects(upgradeControl(binary, { ...remote, buildChannel: "test" }, env, undefined, async () => false), /cancelled/);
  await assert.rejects(readFile(upgraded), { code: "ENOENT" });
  await upgradeControl(binary, { ...remote, buildChannel: "test" }, env, undefined, async () => true);
  assert.equal((await readFile(upgraded, "utf8")).trim(), "control upgrade --confirm-channel");

  await writeFile(join(dir, "ssh"), "#!/bin/sh\necho 'user@test-control: Permission denied (publickey).' >&2\nexit 255\n");
  const stderr = t.mock.method(console, "error", () => {});
  await assert.rejects(upgradeControl(binary, remote, env, undefined, noPrompt), (error: Error) => {
    assert.match(error.message, /Configure an SSH key/);
    assert.match(error.message, /BatchMode=yes.*-- test-control/);
    assert.doesNotMatch(error.message, /Permission denied/);
    assert.equal(stderr.mock.calls[0].arguments[0], error.message);
    return true;
  });
});

test("a newer dev desktop needs consent even when the control plane also uses dev", async t => {
  const dir = await mkdtemp(join(tmpdir(), "troupe-upgrade-dev-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const bundled = join(dir, "trp"), upgraded = join(dir, "upgraded");
  const local = { controlVersion: "1.2.0", buildCommit: "001122334455", buildChannel: "dev", contractVersion: CONTRACT_VERSION };
  const remote = { ...local, controlVersion: "1.1.0", contractVersion: "sha256:1111111111111111" };
  await writeFile(bundled, `#!/bin/sh
case "$1" in
--build-info) echo '${JSON.stringify(local)}';;
control) echo "$*" > "$HOME/upgraded";;
esac
`, { mode: 0o755 });
  const env = { HOME: dir, TROUPE_CONTROL_COMMAND: '["trp","control","connect"]' };
  await assert.rejects(upgradeControl(bundled, remote, env, undefined, async () => false), /cancelled/);
  await assert.rejects(readFile(upgraded), { code: "ENOENT" });
  await upgradeControl(bundled, remote, env, undefined, async (from, to) => {
    assert.deepEqual([from, to], ["dev", "dev"]);
    return true;
  });
  assert.equal((await readFile(upgraded, "utf8")).trim(), "control upgrade --confirm-channel");
});

test("the first explicit local control connection installs the app's trp only after confirmation", async t => {
  const dir = await mkdtemp(join(tmpdir(), "troupe-local-control-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const bundled = join(dir, "app-trp"), destination = join(dir, ".local/bin/trp");
  const build = { controlVersion: "1.2.3", buildCommit: "001122334455", buildChannel: "dev", contractVersion: CONTRACT_VERSION };
  const contents = `#!/bin/sh
case "$1" in
--build-info) echo '${JSON.stringify(build)}';;
--version) echo 'trp 1.2.3+001122334455.dev.${CONTRACT_VERSION.slice(7)}';;
esac
`;
  await writeFile(bundled, contents, { mode: 0o755 });
  const env = { PATH: join(dir, ".local/bin"), TROUPE_CONTROL_COMMAND: '["trp","control","connect"]' };
  await initializeLocalControlTrp(bundled, destination, env, async () => false);
  await assert.rejects(readFile(destination), { code: "ENOENT" });
  await initializeLocalControlTrp(bundled, destination, env, async () => true);
  assert.equal(await readFile(destination, "utf8"), contents);
  await initializeLocalControlTrp(bundled, destination, env, () => { throw Error("Installation was already confirmed"); });
});

test("a managed Desktop Machine reuses only its matching bundle and preserves newer installs", async t => {
  const dir = await mkdtemp(join(tmpdir(), "troupe-desktop-reuse-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const bundled = join(dir, "app-trp"), installed = join(dir, "trp");
  const local = { controlVersion: "1.10.0", buildCommit: "001122334455", buildChannel: "stable", contractVersion: CONTRACT_VERSION };
  const version = fingerprint(local);
  assert.ok(version);
  const desktop: Machine = {
    id: "machine:local", address: { kind: "desktop", clientId: "desk" }, config: { name: "My Mac", canSleep: true },
    connection: "online", setup: { kind: "ready" }, cliHealth: [], toolHealth: [], hcVersionStatus: "supported",
  };
  const candidate = `#!/bin/sh
case "$1" in
--build-info) echo '${JSON.stringify(local)}';;
--version) echo 'trp ${version}';;
esac
`;
  const old = "#!/bin/sh\necho 'trp 1.9.0'\n";
  await writeFile(bundled, candidate, { mode: 0o755 });
  await writeFile(installed, old, { mode: 0o755 });
  const refresh = (machine: Machine, remote: ControlInfo = local, signal = new AbortController().signal) =>
    refreshManagedDesktopTrp(installed, bundled, remote, "desk", machine, signal);
  await refresh({ ...desktop, address: { kind: "desktop", clientId: "other" } });
  await refresh({ ...desktop, address: { kind: "ssh", host: "desk" } });
  await refresh({ ...desktop, setup: { kind: "confirmInstall", tools: [{ tool: "trp", minimumVersion: version }] } });
  await refresh({ ...desktop, setup: { kind: "probing" } });
  await refresh(desktop, { ...local, buildCommit: "111111111111" });
  await refresh(desktop, { ...local, buildChannel: "dev" });
  await refresh(desktop, { ...local, contractVersion: "sha256:9999999999999999" });
  await refresh(desktop, { ...local, controlVersion: "1.9.9" });
  await refresh(desktop, local, AbortSignal.abort());
  assert.equal(await readFile(installed, "utf8"), old);
  const original = await open(installed);
  t.after(() => original.close());
  await refresh(desktop);
  assert.equal(await original.readFile("utf8"), old);
  assert.equal(await readFile(installed, "utf8"), candidate);
  await writeFile(installed, old);
  await refresh({ ...desktop, trpManaged: true, setup: { kind: "failed", message: "Offline" } });
  assert.equal(await readFile(installed, "utf8"), candidate);
  const newer = "#!/bin/sh\necho 'trp 2.0.0'\n";
  await writeFile(installed, newer);
  await refresh(desktop);
  assert.equal(await readFile(installed, "utf8"), newer);
});

test("stable compatible upgrades are silent and breaking or cross-channel upgrades share one confirmation", async t => {
  const dir = await mkdtemp(join(tmpdir(), "troupe-consent-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const bundled = join(dir, "trp"), upgraded = join(dir, "upgraded");
  const local = { controlVersion: "1.10.0", buildCommit: "001122334455", buildChannel: "stable", contractVersion: CONTRACT_VERSION };
  const remote = { ...local, controlVersion: "1.9.0", connectedOtherClients: 3 };
  await writeFile(bundled, `#!/bin/sh
case "$1" in
--build-info) echo '${JSON.stringify(local)}';;
control) echo "$*" > "$HOME/upgraded";;
esac
`, { mode: 0o755 });
  const env = { HOME: dir, TROUPE_CONTROL_COMMAND: '["trp","control","connect"]' };
  const silent = await prepareControlUpgrade(bundled, remote, env, undefined, assert.fail);
  assert.ok(silent);
  assert.equal(silent.notice, undefined);
  await silent.run();
  assert.equal((await readFile(upgraded, "utf8")).trim(), "control upgrade");
  await rm(upgraded);
  const breaking = { ...remote, contractVersion: "old" };
  const solo = await prepareControlUpgrade(bundled, { ...breaking, connectedOtherClients: 0 }, env, undefined, assert.fail);
  assert.ok(solo);
  assert.equal(solo.notice, undefined);
  for (const from of ["stable", "dev"]) {
    const confirm = t.mock.fn(async () => false);
    const previous = { ...breaking, buildChannel: from };
    await assert.rejects(prepareControlUpgrade(bundled, previous, env, undefined, confirm), /cancelled/);
    assert.deepEqual(confirm.mock.calls.map(call => call.arguments), [[from, "stable", 3]]);
    await assert.rejects(readFile(upgraded), { code: "ENOENT" });
    const controller = new AbortController();
    const plan = await prepareControlUpgrade(bundled, previous, env, undefined, async () => true, controller.signal);
    assert.ok(plan);
    assert.deepEqual(plan.notice, { targetVersion: local.controlVersion, breaking: true });
    controller.abort();
    await assert.rejects(plan.run(), { name: "AbortError" });
    await assert.rejects(readFile(upgraded), { code: "ENOENT" });
  }
});

const build = { controlVersion: "1.2.3", buildCommit: "001122334455", buildChannel: "dev", contractVersion: CONTRACT_VERSION };
const connection = { id: 7, info: build, profile: { name: "Lab", host: "control", port: 2202 }, signal: new AbortController().signal };
const otherTarget = desktopTarget() === "aarch64-apple-darwin" ? "x86_64-unknown-linux-musl" : "aarch64-apple-darwin";

async function relayFixture(t: test.TestContext) {
  const dir = await mkdtemp(join(tmpdir(), "troupe-relay-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const bundled = join(dir, "bundled");
  const env: NodeJS.ProcessEnv = { HOME: dir, PATH: dir + ":" + process.env.PATH, TROUPE_DATA_DIR: dir, TROUPE_TRP_RELEASE_BASE_URL: "http://mirror" };
  await mkdir(join(dir, "bin"));
  await writeFile(bundled, `#!/bin/sh
case "$1" in
--build-info) echo '${JSON.stringify(build)}';;
--version) echo 'trp ${fingerprint(build)}';;
machine) test "$TROUPE_TRP_RELEASE_BASE_URL" = http://mirror || exit 1
  echo "$*" > "$HOME/fetched"
  printf 'verified binary';;
esac
`, { mode: 0o755 });
  await writeFile(join(dir, "bin/trp"), `#!/bin/sh
if [ "$1" = --version ]; then echo 'trp ${fingerprint(build)}'; exit; fi
echo "$*" > "$HOME/args"
cat > "$HOME/received"
`, { mode: 0o755 });
  await writeFile(join(dir, "ssh"), `#!/bin/sh
echo "$*" > "$HOME/route"
while [ "$#" -gt 0 ] && [ "$1" != -- ]; do shift; done
shift 2
exec /bin/sh -c "$*"
`, { mode: 0o755 });
  const read = (file: string) => readFile(join(dir, file), "utf8");
  return { env, bundled, dir, read };
}

test("cache relay rejects incomplete build fingerprints", () => {
  assert.equal(fingerprint({ ...build, buildCommit: null }), undefined);
  assert.equal(fingerprint({ ...build, buildChannel: undefined }), undefined);
});

test("cache relay on Darwin uploads the matching bundle directly on a local control plane", async t => {
  const { env, bundled, read } = await relayFixture(t);
  env.TROUPE_CONTROL_COMMAND = '["trp","control","connect"]';
  const target = process.arch === "arm64" ? "aarch64-apple-darwin" : "x86_64-apple-darwin";
  await warmControlTrpCache(bundled, env, { ...connection, desktopPlatform: "darwin" }, 7, target);
  const bytes = await readFile(bundled, "utf8");
  assert.equal(await read("received"), bytes);
  assert.equal((await read("args")).trim(), `machine cache-binary ${target} ${createHash("sha256").update(bytes).digest("hex")}`);
  for (const file of ["route", "fetched"]) await assert.rejects(read(file), { code: "ENOENT" });
});

test("cache relay on Linux fetches the verified musl asset even when the local PATH trp matches", async t => {
  const { env, bundled, read } = await relayFixture(t);
  const target = process.arch === "arm64" ? "aarch64-unknown-linux-musl" : "x86_64-unknown-linux-musl";
  const bytes = `#!/bin/sh\necho 'trp ${fingerprint(build)}'\n`;
  await writeFile(bundled, `#!/bin/sh
if [ "$1" = --version ]; then echo 'trp ${fingerprint(build)}'; exit; fi
echo "$*" > "$HOME/fetched"
cat <<'ASSET'
${bytes}ASSET
`);
  await warmControlTrpCache(bundled, env, { ...connection, desktopPlatform: "linux" }, 7, target);
  assert.equal(await read("received"), bytes, "Linux must fetch the verified musl asset instead of uploading local PATH trp");
  assert.equal((await read("fetched")).trim(), `machine binary ${target} --for-build ${fingerprint(build)}`);
  assert.equal((await read("args")).trim(), `machine cache-binary ${target} ${createHash("sha256").update(bytes).digest("hex")}`);
});

test("cache relay reports the download limit and does not send oversized bytes to SSH", { timeout: 15_000 }, async t => {
  const { env, bundled, read } = await relayFixture(t);
  await writeFile(bundled, "#!/bin/sh\nif [ \"$1\" = --version ]; then exit 1; fi\nexec dd if=/dev/zero bs=1048576 count=129\n");
  await assert.rejects(warmControlTrpCache(bundled, env, connection, 7, otherTarget), /exceeds 128 MiB/);
  await assert.rejects(read("route"), { code: "ENOENT" });
});

test("cache relay fetches the verified cross-platform asset and streams it to the selected SSH control", async t => {
  const { env, bundled, read } = await relayFixture(t);
  await warmControlTrpCache(bundled, env, connection, 7, otherTarget);
  assert.match(await read("route"), /-p 2202 -- control /);
  assert.equal((await read("fetched")).trim(), `machine binary ${otherTarget} --for-build ${fingerprint(build)}`);
  assert.equal(await read("received"), "verified binary");
  const digest = createHash("sha256").update("verified binary").digest("hex");
  assert.equal((await read("args")).trim(), `machine cache-binary ${otherTarget} ${digest}`);
});

test("cache relay rejects unbound, stale, aborted and malformed IPC before fetching", async t => {
  const { env, bundled, read } = await relayFixture(t);
  for (const args of [[7, "../trp"], [7, otherTarget + "\n"], [7, ["x86_64-apple-darwin"]], [7, null], [7, otherTarget, 0], []])
    await assert.rejects(warmControlTrpCache(bundled, env, connection, ...args), /Invalid|Unsupported/);
  await assert.rejects(warmControlTrpCache(bundled, env, undefined, 7, otherTarget), /connected|connection changed/);
  await assert.rejects(warmControlTrpCache(bundled, env, connection, 6, otherTarget), /connection changed/);
  await assert.rejects(warmControlTrpCache(bundled, env, { ...connection, signal: AbortSignal.abort() }, 7, otherTarget), { name: "AbortError" });
  env.TROUPE_CONTROL_COMMAND = '["custom","connect"]';
  await assert.rejects(warmControlTrpCache(bundled, env, connection, 7, otherTarget), /TROUPE_CONTROL_COMMAND/);
  for (const file of ["route", "fetched", "received"]) await assert.rejects(read(file), { code: "ENOENT" });
});

test("cache relay sanitizes SSH failures and keeps the authentication hint", async t => {
  const { env, bundled, dir } = await relayFixture(t);
  for (const auth of [true, false]) {
    await writeFile(join(dir, "ssh"), `#!/bin/sh\necho "private diagnostic ${auth ? "Permission denied (publickey)" : "error"}" >&2\nexit 255\n`);
    await assert.rejects(warmControlTrpCache(bundled, env, connection, 7, otherTarget), (err: Error) => {
      assert.doesNotMatch(err.message, /private diagnostic|Permission denied|Command failed/);
      if (auth) assert.match(err.message, /Configure an SSH key.*BatchMode=yes.*-- control/);
      return true;
    });
  }
});

test("cache relay requests the connected build when the desktop differs and refuses a stale receiver", async t => {
  const { env, bundled, read, dir } = await relayFixture(t);
  const remote = { ...build, buildCommit: "aabbccddeeff" };
  const active = { ...connection, info: remote };
  await assert.rejects(warmControlTrpCache(bundled, env, active, 7, otherTarget), /build changed/);
  assert.equal((await read("fetched")).trim(), `machine binary ${otherTarget} --for-build ${fingerprint(remote)}`);
  await assert.rejects(read("received"), { code: "ENOENT" });
  await writeFile(join(dir, "bin/trp"), (await read("bin/trp")).replace(build.buildCommit, remote.buildCommit));
  await warmControlTrpCache(bundled, env, active, 7, otherTarget);
  assert.equal(await read("received"), "verified binary");
});

test("cache relay discards a failed or interrupted download before opening SSH", { timeout: 10_000 }, async t => {
  const { env, bundled, read } = await relayFixture(t);
  const header = `#!/bin/sh\nif [ "$1" = --version ]; then echo 'trp ${fingerprint(build)}'; exit; fi\n`;
  await writeFile(bundled, header + "echo partial; echo 'private diagnostic' >&2; exit 1\n");
  await assert.rejects(warmControlTrpCache(bundled, env, connection, 7, otherTarget), /download and verify/);
  await writeFile(bundled, header + 'echo started >"$HOME/started"; exec sleep 5\n');
  const controller = new AbortController();
  const running = warmControlTrpCache(bundled, env, { ...connection, signal: controller.signal }, 7, otherTarget);
  const interrupted = assert.rejects(running, { name: "AbortError" });
  await t.waitFor(() => read("started"), { timeout: 3000 });
  controller.abort();
  await interrupted;
  await assert.rejects(read("route"), { code: "ENOENT" });
});

test("a local profile uses the bundled upgrade and local cache without a control SSH hop", async t => {
  const { env, bundled, read } = await relayFixture(t);
  const profile = { kind: "local", id: "local", name: "This machine", host: "studio" } as const;
  const target = desktopTarget("darwin");
  await warmControlTrpCache(bundled, env, { ...connection, profile, desktopPlatform: "darwin" }, 7, target);
  assert.equal(await read("received"), await readFile(bundled, "utf8"));
  await writeFile(bundled, `#!/bin/sh
case "$1" in
--build-info) echo '${JSON.stringify({ ...build, controlVersion: "2.0.0", buildChannel: "stable" })}';;
control) echo "$*" > "$HOME/upgraded";;
esac
`);
  await upgradeControl(bundled, { ...build, controlVersion: "1.0.0", buildChannel: "stable" }, env, profile, async () => assert.fail("Unexpected prompt"));
  assert.equal((await read("upgraded")).trim(), "control upgrade");
  await assert.rejects(read("route"), { code: "ENOENT" });
});
