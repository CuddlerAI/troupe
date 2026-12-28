const assert = require("node:assert/strict");
const test = require("node:test");
const { buildControlSsh } = require("../dist/src/control-profiles");

const office = { name: "Office", host: "office", port: 2222, user: "dev", proxyJump: "ops@edge:22,relay" };

test("batch and interactive control connections use validated SSH arguments", () => {
  const options = ["-p", "2222", "-l", "dev", "-J", "ops@edge:22,relay", "--", "office"];
  assert.deepEqual(buildControlSsh(office), ["ssh", "-T", "-o", "BatchMode=yes", "-o", "ClearAllForwardings=yes",
    "-o", "ConnectTimeout=10", "-o", "ServerAliveInterval=10", "-o", "ServerAliveCountMax=2", ...options]);
  assert.deepEqual(buildControlSsh(office, "interactive").slice(-options.length), options);
  assert.deepEqual(buildControlSsh(office, "interactive").slice(0, 2), ["ssh", "-tt"]);
  for (const fields of [{ host: "-bad" }, { host: "[2001:db8::1]:2200" }, { host: "a\nb" }, { user: "-u" }, { port: 65536 },
    { proxyJump: "jump,-bad" }, { proxyJump: "u@-bad" }, { proxyJump: "jump:0" }, { proxyJump: "user@jump;cmd" }]) {
    assert.throws(() => buildControlSsh({ ...office, ...fields }));
  }
});

const { encodePairingCode, decodePairingCode, resolveControlTarget } = require("../dist/src/control-profiles");

test("a pairing code transfers only SSH details and preserves a Unicode display name", () => {
  const target = { ...office, name: "Pilot Zürich", id: "desktop-id" };
  const code = encodePairingCode({ target, override: null }, "office.internal");
  assert.match(code, /^troupe-pair:v1:[A-Za-z0-9_-]+$/);
  const bytes = Buffer.from(code.split(":")[2], "base64url");
  assert.deepEqual(JSON.parse(bytes), { v: 1, name: "Pilot Zürich", host: "office", port: 2222, user: "dev",
    proxyJump: "ops@edge:22,relay", controlHostName: "office.internal" });
  assert.deepEqual(decodePairingCode(code), { ...office, name: "Pilot Zürich", expectedControlHostName: "office.internal" });
  const packed = payload => "troupe-pair:v1:" + Buffer.from(JSON.stringify(payload)).toString("base64url");
  const valid = { v: 1, host: "plain" };
  assert.deepEqual(decodePairingCode(packed(valid)), { name: "plain", host: "plain" });
  for (const payload of [null, [], { ...valid, v: 2 }, { ...valid, host: "host;bad" },
    { ...valid, port: "22" }, { ...valid, controlHostName: "../private" }, { ...valid, name: "~/.ssh/id_x" },
    ...["id", "secret", "token", "IdentityFile", "ProxyCommand", "password", "unknown"].map(k => ({ ...valid, [k]: "x" }))]) {
    assert.throws(() => decodePairingCode(packed(payload)));
  }
  for (const invalid of ["not a code", "troupe-pair:v1:a", code + "=", code + ".".repeat(5000)]) {
    assert.throws(() => decodePairingCode(invalid));
  }
  assert.throws(() => encodePairingCode({ target, override: "TROUPE_CONTROL_COMMAND" }));
});

test("command and host overrides precede the saved and default control targets", () => {
  assert.deepEqual(resolveControlTarget({ TROUPE_CONTROL_HOST: "-bad", TROUPE_CONTROL_COMMAND: "custom" }, office),
    { target: null, override: "TROUPE_CONTROL_COMMAND" });
  assert.deepEqual(resolveControlTarget({ TROUPE_CONTROL_HOST: "sam@control" }, office),
    { target: { host: "control", user: "sam", name: "control" }, override: "TROUPE_CONTROL_HOST" });
  assert.deepEqual(resolveControlTarget({}, office), { target: office, override: null });
  assert.deepEqual(resolveControlTarget({}), { target: { name: "troupe-control", host: "troupe-control" }, override: null });
  assert.throws(() => resolveControlTarget({ TROUPE_CONTROL_HOST: "invalid+host" }), /Invalid SSH host name/);
});

const fs = require("node:fs");
const { tmpdir } = require("node:os");
const path = require("node:path");
const { ControlProfiles, readLocalSshHosts } = require("../dist/src/control-profiles-main");

function fixture(t) {
  const dir = fs.mkdtempSync(path.join(tmpdir(), "profile-fixture-"));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  return dir;
}

function tailscaleIpc(t) {
  const { profileIpc } = require("../dist/src/control-profile-ipc");
  const discovery = t.mock.method(require("../dist/src/tailscale-main"), "readTailscaleStatus", async () => ({ status: "stopped" }));
  const handlers = new Map();
  const view = { mainFrame: {}, ipc: { handle: (key, fn) => handlers.set(key, fn) } };
  profileIpc(view, new ControlProfiles(fixture(t), {}), () => assert.fail("Unexpected connection reset"));
  const list = handlers.get("control:listTailscalePeers");
  return { discovery, list, view };
}

test("only the main frame can discover Tailscale devices and it cannot supply a command", async t => {
  const { discovery, list, view } = tailscaleIpc(t);
  assert.throws(() => list({ senderFrame: {} }), /Only main frame/);
  assert.equal(discovery.mock.callCount(), 0);
  assert.deepEqual(await list({ senderFrame: view.mainFrame }, "untrusted"), { status: "stopped" });
  assert.deepEqual(discovery.mock.calls[0].arguments, []);
});

test("concurrent Tailscale requests share only the in-flight status command", async t => {
  const { discovery, list, view } = tailscaleIpc(t);
  const event = { senderFrame: view.mainFrame };
  const results = await Promise.all([list(event), list(event)]);
  assert.equal(discovery.mock.callCount(), 1, "Share the pending Tailscale status request across concurrent callers");
  assert.deepEqual(results, [{ status: "stopped" }, { status: "stopped" }]);
  discovery.mock.mockImplementationOnce(async () => { throw Error("CLI failed"); });
  await assert.rejects(list(event), /CLI failed/);
  assert.deepEqual(await list(event), { status: "stopped" });
  assert.equal(discovery.mock.callCount(), 3, "Clear the in-flight request after success or failure so Refresh can retry");
});

test("saving, selecting and deleting connections survive restart using a private atomic replacement", t => {
  const dir = fixture(t);
  const profiles = new ControlProfiles(dir, {});
  assert.deepEqual(profiles.getState().profiles, []);
  const saved = profiles.saveProfile(office);
  const first = saved.activeProfileId;
  assert.equal(saved.target.id, first);
  const file = path.join(dir, "control-profiles.json");
  const fd = fs.openSync(file, "r");
  t.after(() => fs.closeSync(fd));
  const second = profiles.saveProfile({ host: "home", name: "Home" });
  assert.equal(JSON.parse(fs.readFileSync(fd, "utf8")).activeProfileId, first);
  assert.equal(fs.statSync(file).mode & 0o777, 0o600);
  assert.deepEqual(fs.readdirSync(dir), ["control-profiles.json"]);
  const restored = new ControlProfiles(dir, {});
  assert.equal(restored.getState().target.host, "home");
  restored.selectProfile(first);
  restored.markConnected();
  assert.ok(new ControlProfiles(dir, {}).getState().profiles[0].lastConnectedAt);
  assert.equal(restored.saveProfile({ ...office, name: "Renamed", id: first }).scope, saved.scope);
  assert.notEqual(restored.saveProfile({ ...office, host: "replacement", id: first }).scope, saved.scope);
  restored.deleteProfile(second.activeProfileId);
  assert.deepEqual(restored.deleteProfile(first).profiles, []);
  assert.equal(new ControlProfiles(dir, {}).getState().target.host, "troupe-control");
});

test("damaged, inconsistent and credential-bearing profile files recover on explicit save", t => {
  const dir = fixture(t);
  const file = path.join(dir, "control-profiles.json");
  for (const content of ["{", '{"version":1,"activeProfileId":"gone","profiles":[]}',
    JSON.stringify({ version: 1, activeProfileId: "a", profiles: [{ ...office, id: "a", password: "bad" }] })]) {
    fs.writeFileSync(file, content);
    const profiles = new ControlProfiles(dir, {});
    assert.deepEqual(profiles.getState().profiles, []);
    assert.ok(profiles.getState().warning);
    assert.throws(() => profiles.saveProfile({ ...office, password: "bad" }));
    assert.equal(fs.readFileSync(file, "utf8"), content);
    assert.equal(profiles.saveProfile(office).warning, undefined);
  }
});

test("environment-controlled instances keep saved connections read-only and never expose the command", t => {
  const dir = fixture(t);
  for (const key of ["TROUPE_CONTROL_COMMAND", "TROUPE_CONTROL_HOST"]) {
    const env = { [key]: key.endsWith("COMMAND") ? '["private-cli","private-arg"]' : "dev" };
    const profiles = new ControlProfiles(dir, env);
    assert.equal(profiles.getState().override, key);
    assert.doesNotMatch(JSON.stringify(profiles.getState()), /private/);
    assert.throws(() => profiles.saveProfile(office));
  }
});

test("SSH config discovery returns only concrete host aliases and allowlisted settings", t => {
  const config = path.join(fixture(t), "config");
  assert.deepEqual(readLocalSshHosts(config), []);
  fs.writeFileSync(config, [
    "Host *", "User default", 'Host "work" second !skip *.wild ?skip # inside comment',
    'HostName = "work.example"', "User=tina", "Port 2200", "ProxyJump alice@relay:22,edge",
    "IdentityFile ~/.ssh/private", "CertificateFile cert", "ProxyCommand bad", "LocalCommand bad",
    'Match exec "secret"', "User private", "Port 9999", "Host work", "User other",
    "Host other", "HostName ../unsafe", "User -option", "Port 70000", "ProxyJump -option",
  ].join("\n"));
  const fields = { hostname: "work.example", user: "tina", port: 2200, proxyJump: "alice@relay:22,edge" };
  assert.deepEqual(readLocalSshHosts(config), [{ host: "work", ...fields }, { host: "second", ...fields }, { host: "other" }]);
});

test("invalid environment hosts keep the settings page available with an actionable warning", t => {
  const profiles = new ControlProfiles(fixture(t), { TROUPE_CONTROL_HOST: "-invalid" });
  const state = profiles.getState();
  assert.equal(state.override, "TROUPE_CONTROL_HOST");
  assert.equal(state.target, null);
  assert.match(state.warning, /TROUPE_CONTROL_HOST/);
  assert.doesNotMatch(state.warning, /-invalid/);
});

test("SSH destination IPv6 must omit brackets and ProxyJump IPv6 must include brackets", () => {
  const destination = "2001:db8::1";
  const jump = "dev@[2001:db8::2]:22";
  const command = buildControlSsh({ name: "V6", host: destination, proxyJump: jump });
  assert.deepEqual(command.slice(-4), ["-J", jump, "--", destination]);
  assert.throws(() => buildControlSsh({ ...office, host: "[2001:db8::1]" }), /SSH host/);
  assert.throws(() => resolveControlTarget({ TROUPE_CONTROL_HOST: "[::1]" }), /SSH host/);
  for (const proxyJump of ["2001:db8::2", "[example.com]"]) assert.throws(() => buildControlSsh({ ...office, proxyJump }));
});

test("expanding a valid SSH alias preserves its display name in a portable pairing code", () => {
  const state = { override: null, target: { name: "_devbox", host: "_devbox" } };
  const code = encodePairingCode(state, undefined, [{ host: "_devbox", hostname: "10.0.0.5" }]);
  assert.deepEqual(decodePairingCode(code), { name: "_devbox", host: "10.0.0.5" });
});

test("a non-DNS control machine name does not prevent pairing with its SSH destination", () => {
  const destination = { name: "Mac", host: "mac.example" };
  const state = { override: null, target: { ...destination, expectedControlHostName: "retired-box" } };
  assert.deepEqual(decodePairingCode(encodePairingCode(state, "Alice Mac")), destination);
  assert.deepEqual(decodePairingCode(encodePairingCode(state)), state.target);
});

test("restoring an older bracketed IPv6 profile preserves the active connection and the other saved profiles", t => {
  const dir = fixture(t);
  fs.writeFileSync(path.join(dir, "control-profiles.json"), JSON.stringify({ version: 1, activeProfileId: "v6",
    profiles: [{ ...office, id: "work" }, { id: "v6", host: "[2001:db8::1]", name: "[2001:db8::1]", expectedControlHostName: "[::1]" }] }));
  const state = new ControlProfiles(dir, {}).getState();
  assert.equal(state.profiles.length, 2);
  assert.deepEqual(state.target, { id: "v6", host: "2001:db8::1", name: "2001:db8::1", expectedControlHostName: "::1" });
});

test("local selection survives a v1 reload, is never an SSH profile and respects overrides", t => {
  const dir = fixture(t);
  const env = {};
  const profiles = new ControlProfiles(dir, env);
  const remote = profiles.saveProfile(office);
  const local = profiles.selectLocal();
  assert.equal(local.activeProfileId, "local");
  assert.equal(local.target.kind, "local");
  assert.equal(local.target.name, "This machine");
  assert.notEqual(local.scope, remote.scope);
  assert.deepEqual(local.profiles, remote.profiles);
  assert.deepEqual(new ControlProfiles(dir, env).getState(), local);
  assert.throws(() => encodePairingCode(local), /Tailscale or SSH/);
  assert.throws(() => profiles.saveProfile({ ...office, id: "local" }));
  assert.throws(() => profiles.deleteProfile("local"));
  assert.throws(() => profiles.selectProfile("local"));
  assert.deepEqual(JSON.parse(fs.readFileSync(path.join(dir, "control-profiles.json"))),
    { version: 1, activeProfileId: "local", profiles: remote.profiles });
  env.TROUPE_CONTROL_HOST = "another";
  assert.equal(profiles.getState().target.host, "another");
  env.TROUPE_CONTROL_COMMAND = "custom";
  assert.equal(profiles.getState().target, null);
  assert.throws(() => profiles.selectLocal(), /environment/);
  delete env.TROUPE_CONTROL_COMMAND;
  delete env.TROUPE_CONTROL_HOST;
  assert.deepEqual(profiles.selectProfile(remote.activeProfileId), remote);
});

test("a legacy remote with the reserved id remains SSH until local is selected", t => {
  const dir = fixture(t);
  fs.writeFileSync(path.join(dir, "control-profiles.json"), JSON.stringify({
    version: 1, activeProfileId: "local", profiles: [{ ...office, id: "local" }, { ...office, id: "ssh-local" }],
  }));
  const profiles = new ControlProfiles(dir, {});
  const state = profiles.getState();
  assert.equal(state.target.host, office.host);
  assert.notEqual(state.activeProfileId, "local");
  assert.notEqual(state.profiles[0].id, state.profiles[1].id);
  profiles.selectLocal();
  assert.deepEqual(new ControlProfiles(dir, {}).getState().profiles, state.profiles);
});

test("direct local transport prefers the managed executable and never invokes SSH for control, hc, cache or Machine login", async t => {
  const { controlCommand, controlHcCommand, binaryCommand, cacheBinaryCommand } = require("../dist/src/process-pipe");
  const { loginCommand } = require("../dist/src/machine-api");
  const { controlLoginCommand } = require("../dist/src/login-process");
  const dir = fixture(t);
  const env = { HOME: dir, TROUPE_DATA_DIR: path.join(dir, "data dir") };
  const local = { name: "This machine", id: "local", kind: "local", host: "dev" };
  const bundled = path.join(dir, "bundle/trp");
  const user = path.join(dir, ".local/bin/trp");
  const managed = path.join(env.TROUPE_DATA_DIR, "bin/trp");
  assert.deepEqual(controlCommand(env, local, bundled), [bundled, "control", "connect"]);
  for (const exe of [user, managed]) {
    fs.mkdirSync(path.dirname(exe), { recursive: true });
    fs.writeFileSync(exe, '#!/bin/sh\nif test "$1" = --version; then echo "trp 1.2.3"; else echo "$*"; fi\n', { mode: 0o755 });
    assert.deepEqual(controlCommand(env, local, bundled), [exe, "control", "connect"]);
  }
  assert.deepEqual(controlHcCommand(env, local), ["herdr-core", "connect"]);
  const target = "x86_64-unknown-linux-musl";
  for (const [cmd, expected] of [
    [binaryCommand(target, env, local), "machine binary " + target],
    [cacheBinaryCommand(target, "a".repeat(64), "1.2.3", env, local), "machine cache-binary " + target + " " + "a".repeat(64)],
  ]) {
    assert.deepEqual(cmd.slice(0, 2), ["sh", "-c"]);
    assert.equal(require("node:child_process").execFileSync(cmd[0], cmd.slice(1), { env, encoding: "utf8" }).trim(), expected);
  }
  assert.deepEqual(await loginCommand({ kind: "controlSsh", sshHost: "lab" }, async () => managed, env, local),
    [managed, "machine", "add", "lab"]);
  assert.throws(() => controlLoginCommand(office, local, "authFailed"), /unavailable/);
  const override = { ...env, TROUPE_CONTROL_HOST: "office" };
  for (const cmd of [controlCommand(override, local), controlHcCommand(override, local), binaryCommand(target, override, local)]) {
    assert.equal(cmd[0], "ssh");
    assert.ok(cmd.includes("office"));
  }
});

test("only a ready managed service may activate local via main-frame IPC, with serialized mutations", async t => {
  const { profileIpc } = require("../dist/src/control-profile-ipc");
  const { LocalControl } = require("../dist/src/local-control-main");
  const dir = fixture(t);
  const env = { HOME: dir, PATH: dir, TROUPE_HC_SESSION: "tp-setup" };
  const profiles = new ControlProfiles(dir, env);
  const remote = profiles.saveProfile(office);
  const commands = path.join(dir, "commands");
  const executable = (name, body) => {
    const file = path.join(dir, name);
    fs.writeFileSync(file, "#!/bin/sh\nset -eu\n" + body + "\n", { mode: 0o700 });
    return file;
  };
  const trp = executable("trp", `
test "$HC_SESSION" = tp-setup
echo "$*" >> "$HOME/commands"
case "$2" in
  status) test "$3" = --json; /bin/cat "$HOME/status";;
  install|restart|uninstall) test ! -f "$HOME/fail";;
  *) exit 2;;
esac`);
  const setStatus = (installed, running, hcRunning, hcVersion = null) => fs.writeFileSync(path.join(dir, "status"),
    JSON.stringify({ installed, running, hcRunning, hcVersion, serviceManager: "launchd", serviceName: "ai.troupe.control", trpVersion: "1.2.0" }));
  setStatus(false, false, false);
  const version = value => executable("herdr-core", 'test "$1" = --version\necho "herdr-core ' + value + '"');
  version("0.1.21");
  let installs = 0, resets = 0;
  const steps = [];
  const local = new LocalControl(trp, env, async () => { installs++; version("0.1.22"); }, { timeoutMs: 150, intervalMs: 5 });
  const handlers = new Map();
  const view = { mainFrame: { send: (_channel, _id, step) => steps.push(step) }, ipc: { handle: (key, fn) => handlers.set(key, fn) } };
  profileIpc(view, profiles, () => resets++, local);
  const invoke = (key, frame = view.mainFrame) => Promise.resolve().then(() =>
    handlers.get("control:" + key)({ senderFrame: frame }, ...(key === "setupLocalControl" ? [1] : [])));
  const mutations = ["selectLocal", "setupLocalControl", "restartLocalControl", "uninstallLocalControl", "installLocalHc"];
  for (const key of [...mutations, "getLocalStatus"]) await assert.rejects(invoke(key, {}), /main frame/);
  env.TROUPE_CONTROL_HOST = "office";
  for (const key of mutations) await assert.rejects(invoke(key), /environment/);
  assert.equal(installs, 0);
  assert.ok(!fs.existsSync(commands));
  delete env.TROUPE_CONTROL_HOST;
  assert.equal((await invoke("getLocalStatus")).installed, false);
  assert.equal((await invoke("selectLocal")).notInstalled, true);
  const missing = await invoke("setupLocalControl");
  assert.equal(missing.missingHc, true);
  assert.match(missing.command, /herdr-core --version/);
  assert.equal(profiles.getState().scope, remote.scope);
  await invoke("installLocalHc");
  assert.equal(installs, 1);
  setStatus(false, true, true);
  assert.equal((await invoke("setupLocalControl")).ok, false);
  assert.doesNotMatch(fs.readFileSync(commands, "utf8"), /control install/);
  setStatus(false, false, false);
  fs.writeFileSync(path.join(dir, "fail"), "");
  const pending = invoke("setupLocalControl");
  await assert.rejects(invoke("uninstallLocalControl"), /in progress/);
  assert.equal((await pending).ok, false);
  fs.unlinkSync(path.join(dir, "fail"));
  setStatus(true, true, false);
  assert.equal((await invoke("setupLocalControl")).ok, false);
  setStatus(true, true, true, "0.1.21");
  assert.equal((await invoke("selectLocal")).missingHc, true);
  assert.deepEqual(new ControlProfiles(dir, env).getState(), remote);
  assert.equal(resets, 0);
  steps.length = 0;
  setStatus(true, true, true, "0.1.22");
  const selected = await invoke("setupLocalControl");
  assert.deepEqual(steps, [1, 2, 3]);
  assert.equal(selected.state.target.kind, "local");
  assert.equal(resets, 1);
  await invoke("restartLocalControl");
  await invoke("uninstallLocalControl");
  assert.match(fs.readFileSync(commands, "utf8"), /control restart[\s\S]*control uninstall/);
});

test("local controlSsh login launches machine add with the control PATH and hc session, isolated from Desktop login", { timeout: 10_000 }, async t => {
  const { EventEmitter, once } = require("node:events");
  const dir = fixture(t);
  const socket = path.join(dir, "external.sock");
  const original = process.env;
  const electron = require.resolve("electron");
  const machineMain = require.resolve("../dist/src/machine-main");
  const originalElectron = require.cache[electron];
  t.after(() => {
    process.env = original;
    delete require.cache[machineMain];
    if (originalElectron) require.cache[electron] = originalElectron;
    else delete require.cache[electron];
  });
  process.env = { HOME: dir, PATH: "/usr/bin:/bin", HC_SESSION: "tp-external", HC_SOCKET: socket };
  require.cache[electron] = { exports: { app: { isPackaged: false } } };
  const info = { controlVersion: "0.1.3", buildCommit: "0123456789ab", buildChannel: "stable", contractVersion: "sha256:1234" };
  const version = require("../dist/src/machine-api").fingerprint(info);
  const binary = path.join(dir, ".local/bin/trp");
  fs.mkdirSync(path.dirname(binary), { recursive: true });
  fs.writeFileSync(binary, `#!/bin/sh
if test "$1" = --version; then echo "trp ${version}"; exit 0; fi
test "$*" = "machine add worker" || exit 1
printf '%s\\n' "$PATH" "$TROUPE_HC_SESSION" "$HC_SESSION" "$HC_SOCKET" > "$HOME/login-env"
`, { mode: 0o755 });

  const { loginTerminal } = require(machineMain);
  const view = Object.assign(new EventEmitter(), {
    mainFrame: {}, ipc: new EventEmitter(), send(...args) { view.emit(...args); },
  });
  const profile = { id: "local", kind: "local", name: "This machine", host: "studio" };
  const stop = loginTerminal({ webContents: view }, () => profile, () => ({ info, profile, signal: new AbortController().signal }));
  t.after(stop);
  async function login(id, kind) {
    const done = once(view, "machine:end");
    view.ipc.emit("machine:login", { senderFrame: view.mainFrame }, id, { kind, sshHost: "worker" });
    assert.deepEqual(await done, [id, true], "Run the matching trp machine add through the login terminal");
    return fs.readFileSync(path.join(dir, "login-env"), "utf8").split("\n");
  }
  const [search, troupe, session, inherited] = await login(1, "controlSsh");
  assert.ok(search.split(":").includes("/opt/homebrew/bin"), "Use localControlEnv for direct controlSsh login so Homebrew herdr-core is on PATH");
  assert.equal(troupe, "troupe");
  assert.equal(session, "troupe");
  assert.equal(inherited, "", "Discard HC_SOCKET when switching to the control plane's hc session");
  const [, , desktopSession, desktopSocket] = await login(2, "desktopLocal");
  assert.equal(desktopSession, "tp-external");
  assert.equal(desktopSocket, socket);
});

test("local restart waits beyond ten probes for a cold hc start", { timeout: 7_000 }, async t => {
  const { LocalControl } = require("../dist/src/local-control-main");
  const dir = fixture(t);
  fs.writeFileSync(path.join(dir, "herdr-core"), "#!/bin/sh\necho 'herdr-core 0.1.22'\n", { mode: 0o755 });
  const trp = path.join(dir, "trp");
  fs.writeFileSync(trp, `#!/bin/sh
set -eu
if test "$2" = restart; then echo 0 > "$HOME/probes"; exit 0; fi
hc=false
if test -f "$HOME/probes"; then
  read -r n < "$HOME/probes"
  echo $((n+1)) > "$HOME/probes"
  if test "$n" -ge 11; then hc=true; fi
fi
printf '{"installed":true,"running":true,"hcRunning":%s,"serviceManager":"launchd","serviceName":"ai.test","trpVersion":"0.1.3"}\\n' "$hc"
`, { mode: 0o755 });
  const service = new LocalControl(trp, { HOME: dir, PATH: dir }, async () => assert.fail(), { timeoutMs: 4000, intervalMs: 1 });
  assert.equal(await service.start("restart", () => {}), undefined);
  assert.equal(fs.readFileSync(path.join(dir, "probes"), "utf8").trim(), "12");
});
