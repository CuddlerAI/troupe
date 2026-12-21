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
