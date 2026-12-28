import assert from "node:assert/strict";
import test from "node:test";
import { validateProfileInput } from "../src/control-profiles";
import { readTailscaleStatus } from "../src/tailscale-main";

async function running(fields: Record<string, unknown>) {
  const result = await readTailscaleStatus(async () => ({ stdout: JSON.stringify({ BackendState: "Running", ...fields }) }));
  assert.equal(result.status, "ready");
  for (const { name, host } of result.peers) validateProfileInput({ name, host });
  return result;
}

test("MagicDNS prefers the DNS name, lists this machine first and removes duplicate IDs and hosts", async () => {
  const result = await running({
    CurrentTailnet: { Name: "example.org", MagicDNSEnabled: true },
    Self: { ID: "self", HostName: "Zoo", DNSName: "zoo.example.ts.net.", OS: "macOS", TailscaleIPs: ["fd7a::1", "100.64.0.1"] },
    Peer: {
      self: { ID: "self", DNSName: "old.example.ts.net." },
      alias: { ID: "alias", DNSName: "ZOO.example.ts.net." },
      offline: { ID: "a", HostName: "Alfa", DNSName: "a.example.ts.net.", sshHostKeys: [] },
      charlie: { ID: "c", HostName: "Charlie", DNSName: "c.example.ts.net.", Online: true, sshHostKeys: ["host key"] },
      bravo: { ID: "b", DNSName: "bravo.example.ts.net.", Online: true, SSH_HostKeys: ["host key"] },
    },
  });
  assert.equal(result.tailnet, "example.org");
  assert.equal(result.magicDnsEnabled, true);
  assert.deepEqual(result.peers.map(peer => peer.id), ["self", "b", "c", "a"]);
  assert.deepEqual(result.peers[0], {
    id: "self", name: "Zoo", host: "zoo.example.ts.net", dnsName: "zoo.example.ts.net", os: "macOS",
    ip: "100.64.0.1", isSelf: true, online: true, sshEnabled: false,
  });
  assert.equal(result.peers[1].name, "bravo");
  assert.deepEqual(result.peers.slice(1).map(peer => [peer.isSelf, peer.online, peer.sshEnabled]),
    [[false, true, true], [false, true, true], [false, false, false]]);
});

test("explicitly disabled MagicDNS overrides a suffix and uses the first valid IPv4 or IPv6", async () => {
  const result = await running({
    CurrentTailnet: { MagicDNSEnabled: false }, MagicDNSSuffix: "example.ts.net",
    Self: { Online: false, DNSName: "desk.example.ts.net.", TailscaleIPs: ["fd7a::1", "not.an.ip", "999.1.2.3", "100.64.0.2", "100.64.0.3"] },
    Peer: [null, { DNSName: "dns-only." }, { TailscaleIPs: ["bad:ip", "[fd7a::1]", "fd7a::2", "fd7a::3"], Online: true }],
  });
  assert.equal(result.magicDnsEnabled, false);
  assert.equal(result.peers[0].dnsName, undefined, "Do not expose an inactive DNS name as a connection address when MagicDNS is off");
  assert.deepEqual(result.peers.map(({ name, host, online }) => [name, host, online]),
    [["desk", "100.64.0.2", false], ["fd7a::2", "fd7a::2", true]]);
});

test("legacy MagicDNS falls back to an IP for invalid DNS and cleans display names for Connect", async () => {
  const result = await running({
    MagicDNSSuffix: "example.ts.net",
    Peer: [
      { ID: "a", HostName: "!# Dev/Mac\n", DNSName: "-oProxyCommand=bad.", TailscaleIPs: ["100.64.0.3"] },
      { ID: "b", HostName: "\0 \n!?", DNSName: "linux.example.ts.net." },
      { ID: "c", HostName: "A" + "𐐀".repeat(100), DNSName: "worker.example.ts.net." },
      { ID: "d", DNSName: "bad host", TailscaleIPs: ["-V", "worker.example.ts.net"] },
    ],
  });
  assert.equal(result.magicDnsEnabled, true);
  assert.equal(result.peers.length, 3);
  assert.equal(result.peers.find(peer => peer.id === "a")?.host, "100.64.0.3");
  assert.equal(result.peers.find(peer => peer.id === "a")?.name, "Dev Mac");
  assert.equal(result.peers.find(peer => peer.id === "b")?.name, "linux");
  assert.equal(result.peers.find(peer => peer.id === "c")?.name, "A" + "𐐀".repeat(95));
});

test("discovery and profile validation agree on display characters and the 96-code-point limit", async () => {
  const host = "100.64.0.1";
  const prefix = "Desk (HQ) ._-";
  const suffix = "𐐀".repeat(96 - prefix.length);
  const name = prefix + suffix;
  const { peers } = await running({ Self: { HostName: "!Desk/(HQ) ._-" + suffix + "X", TailscaleIPs: [host] } });
  assert.equal(peers[0].name, name);
  assert.deepEqual(validateProfileInput({ name, host }), { name, host });
  for (const invalid of [name + "X", "!Desk", "Desk/HQ", ""]) {
    assert.throws(() => validateProfileInput({ name: invalid, host }), /Invalid display name/);
  }
});

test("status probes missing candidates in order without a shell and forces CLI mode only on macOS", async () => {
  const env = Object.freeze({ HOME: "/Users/test", PATH: "/usr/bin:/bin:/usr/sbin:/sbin" });
  const limits = { timeout: 5000, maxBuffer: 4 * 1024 * 1024, shell: false };
  const macOptions = { ...limits, env: { ...env, TAILSCALE_BE_CLI: "true" } };
  for (const [platform, files, expected] of [
    ["darwin", ["tailscale", "/Applications/Tailscale.app/Contents/MacOS/Tailscale", "/opt/homebrew/bin/tailscale", "/usr/local/bin/tailscale"], macOptions],
    ["linux", ["tailscale", "/usr/bin/tailscale", "/usr/local/bin/tailscale"], limits],
    ["win32", ["tailscale"], limits],
  ] as const) {
    const calls: unknown[] = [];
    const result = await readTailscaleStatus(async (file, args, options) => {
      calls.push({ file, args, options });
      throw Object.assign(Error(), { code: "ENOENT" });
    }, platform, env);
    assert.deepEqual(result, { status: "notInstalled" });
    assert.deepEqual(calls, files.map(file => ({ file, args: ["status", "--json"], options: expected })));
  }
  const result = await readTailscaleStatus(async file => {
    if (file === "tailscale") throw Object.assign(Error(), { code: "ENOENT" });
    assert.equal(file, "/usr/bin/tailscale");
    return { stdout: '{"BackendState":"Running"}' };
  }, "linux");
  assert.deepEqual(result, { status: "ready", magicDnsEnabled: false, peers: [] });
});

test("macOS overrides GUI mode only for the child when falling back to the Tailscale app", async () => {
  const env = { TAILSCALE_BE_CLI: "false" };
  const calls: string[] = [];
  const result = await readTailscaleStatus(async (file, _args, options) => {
    calls.push(file);
    if (file === "tailscale") throw Object.assign(Error(), { code: 1, stderr: "failed to connect to local tailscaled" });
    if (options.env?.TAILSCALE_BE_CLI !== "true") return { stdout: "The Tailscale GUI failed to start" };
    return { stdout: '{"BackendState":"Running"}' };
  }, "darwin", env);
  assert.equal(env.TAILSCALE_BE_CLI, "false");
  assert.equal(result.status, "ready", "On macOS keep probing the other installation paths after a stopped daemon");
  assert.deepEqual(calls, ["tailscale", "/Applications/Tailscale.app/Contents/MacOS/Tailscale"]);
});

test("a stopped installation yields to login or an error but survives missing and stopped alternatives", async () => {
  for (const state of ["NeedsLogin", "Unknown", "Stopped"]) {
    let calls = 0;
    const result = await readTailscaleStatus(async () => {
      calls++;
      if (calls === 1) return { stdout: '{"BackendState":"Starting"}' };
      if (calls === 2) return { stdout: JSON.stringify({ BackendState: state }) };
      throw Object.assign(Error(), { code: "ENOENT" });
    }, "darwin");
    assert.equal(calls, state === "Stopped" ? 4 : 2, "Stop probing immediately on a login requirement or unexpected failure");
    if (state === "Stopped") assert.deepEqual(result, { status: "stopped", backendState: "Starting" });
    else assert.equal(result.status, state === "NeedsLogin" ? "needsLogin" : "unavailable");
  }
});

test("valid status JSON takes priority over stderr on nonzero exit", async () => {
  for (const backendState of ["NeedsLogin", "NeedsMachineAuth", "Stopped", "NoState", "Starting"]) {
    const result = await readTailscaleStatus(async () => {
      throw Object.assign(Error(), { code: 1, stdout: JSON.stringify({ BackendState: backendState }), stderr: "not logged in" });
    });
    assert.deepEqual(result, { status: backendState.startsWith("Needs") ? "needsLogin" : "stopped", backendState });
  }
});

test("non-JSON CLI failures classify both output streams without exposing their contents", async () => {
  for (const [message, status] of [
    ["failed to connect to local tailscaled (which appears to be running)", "stopped"],
    ["Unable to connect to the Tailscale daemon", "stopped"],
    ["Tailscale is stopped.", "stopped"],
    ["Logged out.", "needsLogin"],
    ["Not logged in.", "needsLogin"],
  ]) {
    for (const stream of ["stdout", "stderr"]) {
      const result = await readTailscaleStatus(async () => { throw Object.assign(Error(), { code: 1, [stream]: message }); });
      assert.deepEqual(result, { status }, "Classify non-JSON failures written to " + stream);
    }
  }
});

test("unexpected failures and unknown states return the same safe guidance without retrying", async () => {
  const unavailable = await readTailscaleStatus(async () => ({ stdout: "bad" }));
  assert.equal(unavailable.status, "unavailable");
  assert.match(unavailable.message, /Tailscale/);
  for (const failure of [
    { code: "EACCES" }, { code: "ETIMEDOUT", stderr: "failed to connect to local tailscaled" },
    { killed: true, stdout: "Tailscale is stopped." }, { code: 1, stdout: "null" },
    { code: 1, stdout: '{"BackendState":"private"}', stderr: "Logged out." },
  ]) {
    let calls = 0;
    const result = await readTailscaleStatus(async () => {
      calls++;
      throw Object.assign(Error("private"), { stderr: "private", ...failure });
    }, "darwin");
    assert.equal(calls, 1, "Do not retry timeouts, permission failures or unavailable states on another path");
    assert.deepEqual(result, unavailable);
    assert.doesNotMatch(JSON.stringify(result), /private/);
  }
});
