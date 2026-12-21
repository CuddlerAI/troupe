import { DATA, FrameReader, encodeFrame } from "../src/hc-frames";
import type { OpenPipe } from "../src/stdio";
import { PaneStreams } from "../src/pane-streams";
import { loginCommand } from "../src/machine-api";
import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { promisify } from "node:util";
import { join } from "node:path";
import test from "node:test";
import { ControlClient } from "../src/control-client";
import { binaryCommand, controlCommand, controlHcCommand, processPipe } from "../src/process-pipe";
import { setTimeout as delay } from "node:timers/promises";
import { EventEmitter } from "node:events";
import { monitorPower } from "../src/power-monitor";

test("resume reconnects the desktop relay immediately even during control backoff", async t => {
  const monitor = new EventEmitter();
  let attempts = 0;
  const connect = processPipe([process.execPath, join(__dirname, "fake-stdio.js")]);
  const client = new ControlClient((receive, end) => {
    if (++attempts === 1) return processPipe([process.execPath, "-e", "process.exit(1)"])(receive, end);
    return connect(receive, end);
  }, "desk", 60000);
  t.after(() => client.stop());
  const dispose = monitorPower(monitor, event => client.powerChanged(event));
  client.start();
  const failed = Date.now() + 3000;
  while (client.store.getState().status !== "offline" && Date.now() < failed) await delay(10);
  assert.equal(client.store.getState().status, "offline");
  assert.equal(attempts, 1);
  monitor.emit("resume");
  assert.equal(attempts, 2);
  assert.equal(client.store.getState().status, "connecting");
  const deadline = Date.now() + 3000;
  while (client.store.getState().status !== "connected" && Date.now() < deadline) await delay(10);
  assert.equal(client.store.getState().status, "connected");
  monitor.emit("suspend");
  assert.equal(client.store.getState().status, "offline");
  dispose();
  monitor.emit("resume");
  assert.equal(attempts, 2);
});

test("the desktop transport connects over a configured local command's stdio", async t => {
  const env = { TROUPE_CONTROL_COMMAND: JSON.stringify([process.execPath, join(__dirname, "fake-stdio.js")]) };
  const client = new ControlClient(processPipe(controlCommand(env)), "desk");
  t.after(() => client.stop());
  client.start();
  const deadline = Date.now() + 3000;
  while (client.store.getState().status !== "connected" && Date.now() < deadline) await delay(10);
  assert.equal(client.store.getState().status, "connected", client.store.getState().detail);
});

test("the desktop SSH transport uses batch authentication and the configured host", () => {
  const command = controlCommand({ TROUPE_CONTROL_HOST: "devbox" });
  assert.deepEqual(command, ["ssh", "-T", "-o", "BatchMode=yes", "-o", "ClearAllForwardings=yes",
    "-o", "ConnectTimeout=10", "-o", "ServerAliveInterval=10", "-o", "ServerAliveCountMax=2",
    "--", "devbox", "trp", "control", "connect"]);
});

test("the transport ends when a local command closes stdout mid-frame and stays alive", async t => {
  const command = "process.on('SIGTERM', () => {}); setTimeout(() => process.exit(), 2000); process.stdout.end(Buffer.from([1,0,0]), () => require('node:fs').closeSync(1)); setInterval(() => {}, 1000)";
  let finish!: (reason: string) => void;
  const ended = new Promise<string>(resolve => { finish = resolve; });
  const pipe = processPipe([process.execPath, "-e", command])(() => {}, finish);
  t.after(() => pipe.close());
  const abort = new AbortController();
  t.after(() => abort.abort());
  const timedOut = delay(750, "timeout", { signal: abort.signal });
  assert.notEqual(await Promise.race([ended, timedOut]), "timeout");
});

test("SSH authentication failures give the same key setup instructions in stderr and the UI", async t => {
  const diagnostics = t.mock.method(console, "error", () => {});
  for (const methods of ["publickey", "password", "keyboard-interactive,publickey"]) {
    const command = "console.error('devbox: Permission denied (' + process.argv[1] + ').')";
    const message = await new Promise<string>(ended =>
      processPipe([process.execPath, "-e", command, methods], "Control plane", {},
        { name: "Dev", host: "devbox", port: 2222, user: "developer", proxyJump: "gateway" })(() => {}, ended));
    assert.match(message, /Configure an SSH key.*ssh -T -o BatchMode=yes.*-p 2222 -l developer -J gateway -- devbox trp --version/);
    assert.doesNotMatch(message, /Permission denied/);
    assert.equal(diagnostics.mock.calls.at(-1)?.arguments[0], message);
  }
});

test("a local file permission error does not ask the user to reconfigure SSH keys", async t => {
  const diagnostics = t.mock.method(console, "error", () => {});
  const command = "console.error('Error: Permission denied (os error 13)')";
  const message = await new Promise<string>(ended =>
    processPipe([process.execPath, "-e", command])(() => {}, ended));
  assert.doesNotMatch(message, /SSH key/);
  assert.equal(diagnostics.mock.callCount(), 0);
});

test("Tailscale SSH checks end the waiting batch connection without exposing the sign-in URL", { timeout: 2000 }, async t => {
  for (const prompt of [
    "Tailscale SSH requires an additional check",
    "To authenticate, visit:\nhttps://login.tailscale.com/a/private",
  ]) {
    const command = "process.stderr.write(process.argv[1]); setTimeout(() => console.error(process.argv[2]), 10); setTimeout(() => {}, 30000)";
    const [detail, kind] = await new Promise<[string, string | undefined]>(resolve => {
      const pipe = processPipe([process.execPath, "-e", command, prompt.slice(0, 12), prompt.slice(12)],
        "Control plane", {}, { name: "Dev", host: "devbox" })(() => {}, (message, category) => resolve([message, category]));
      t.after(() => pipe.close());
    });
    assert.equal(kind, "tailscaleAuthCheck");
    assert.match(detail, /Sign in interactively.*browser.*check.*accept/);
    assert.doesNotMatch(detail, /https:|private/);
    assert.ok(!detail.includes(prompt));
  }
});

for (const [peer, profile] of [["Control plane", { name: "Dev", host: "devbox" }], ["Local hc", undefined]] as const) {
  test(`Tailscale SSH checks do not interrupt ${profile ? "an established SSH connection" : "a local pipe without a profile"}`, { timeout: 2000 }, async t => {
    const command = [
      "function check() { console.error('Tailscale SSH requires an additional check'); setTimeout(() => process.stdout.write('alive'), 50); }",
      profile ? "process.stdin.once('data', check); process.stdout.write('ready');" : "check();",
    ].join("\n");
    await new Promise<void>((resolve, reject) => {
      let output = "";
      const pipe = processPipe([process.execPath, "-e", command], peer, {}, profile)(bytes => {
        output += Buffer.from(bytes).toString();
        if (output === "ready") pipe.write(Buffer.from("ack"));
        if (output.endsWith("alive")) resolve();
      }, reason => reject(Error(`${peer} closed before forwarding data after the check: ${reason}`)));
      t.after(() => pipe.close());
    });
  });
}

test("a write reports done only once the command's stdin has taken the bytes", async t => {
  const command = "setTimeout(() => process.stdin.resume().on('end', () => process.exit()), 300)";
  const pipe = processPipe([process.execPath, "-e", command])(() => {}, () => {});
  t.after(() => pipe.close());
  let written = false;
  pipe.write(new Uint8Array(4 * 1024 * 1024), () => { written = true; });
  await delay(150);
  assert.equal(written, false);
  const deadline = Date.now() + 5000;
  while (!written && Date.now() < deadline) await delay(10);
  assert.equal(written, true);
});

test("the RPC pipe reports actionable SSH diagnostics without forwarding raw stderr", async () => {
  const cases = [
    ["hostKeyUnknown", "Host key verification failed."],
    ["hostKeyChanged", "REMOTE HOST IDENTIFICATION HAS CHANGED!\nHost key verification failed."],
    ["hostKeyChanged", "REMOTE HOST IDENTIFICATION HAS CHANGED!\nTailscale SSH requires an additional check"],
    ["other", "To authenticate, visit: https://login.tailscale.com.example.org/"],
    ["unreachable", "ssh: Could not resolve hostname devbox"],
    ["unreachable", "ssh: connect to host devbox port 22: Connection refused"],
    ["unreachable", "ssh: connect to host devbox port 22: Connection timed out"],
    ["controlNotRunning", "trp: connect to trp control: Connection refused (os error 111)"],
    ["controlNotRunning", "trp: connect to trp control: No such file or directory (os error 2)"],
    ["remoteMissingTrp", "sh: trp: command not found"],
    ["authFailed", "devbox: Permission denied (publickey)."],
    ["authFailed", "developer@devbox: Permission denied."],
    ["other", "Error: Permission denied (os error 13)"],
  ];
  for (const [expected, stderr] of cases) {
    const [detail, kind] = await new Promise<[string, string | undefined]>(resolve => {
      processPipe([process.execPath, "-e", "console.error(process.argv[1])", stderr], "Control plane", {}, { name: "Dev", host: "devbox" })(
        () => {}, (message, category) => resolve([message, category]));
    });
    assert.equal(kind, expected, stderr);
    if (kind === "controlNotRunning") assert.match(detail, /Start trp control on that machine/);
    assert.ok(detail);
    assert.ok(!detail.includes(stderr));
  }
});

test("RPC, hc, machine login and binary fetch use the selected SSH endpoint", async () => {
  const profile = { name: "Office", host: "office", port: 2202, user: "dev", proxyJump: "gateway" };
  const endpoint = ["-p", "2202", "-l", "dev", "-J", "gateway", "--", "office"];
  assert.deepEqual(controlCommand({}, profile).slice(-11), [...endpoint, "trp", "control", "connect"]);
  assert.deepEqual(controlHcCommand({}, profile)?.slice(-11, -3), endpoint);
  assert.deepEqual((await loginCommand({ kind: "controlSsh", sshHost: "worker" }, async () => "", {}, profile)).slice(-12),
    [...endpoint, "trp", "machine", "add", "worker"]);
  const fetch = binaryCommand("aarch64-apple-darwin", {}, profile);
  assert.deepEqual(fetch.slice(-13, -5), endpoint);
  assert.equal(fetch.at(-1), "aarch64-apple-darwin");
  assert.throws(() => controlHcCommand({}, { ...profile, proxyJump: "-unsafe" }));
});

test("switching control planes preserves the local hc pipe and reopens only the control endpoint", async t => {
  const opened: string[] = [], closed: string[] = [], attached: string[] = [];
  const endpoint = (name: string): OpenPipe => receive => {
    opened.push(name);
    let hello = true;
    const reader = new FrameReader((channel, kind, payload) => {
      if (channel !== 0 || kind !== DATA) return;
      const { id, method, params } = JSON.parse(new TextDecoder().decode(payload));
      let result;
      switch (method) {
        case "events.subscribe": result = { channel: 1 }; break;
        case "machine.list": result = { machines: [] }; break;
        case "terminal.attach":
          attached.push(name + "/" + params.terminal);
          result = { channel: 2, terminal: { labels: { "troupe-pane": "p1" } } };
          break;
        default: throw Error("Unexpected hc request: " + method);
      }
      receive(encodeFrame(0, DATA, Buffer.from(JSON.stringify({ id, result }))));
    });
    return {
      write(bytes) {
        if (!hello) { reader.push(bytes); return; }
        hello = false;
        const result = { framed: true, features: ["attach"], core: { id: name } };
        receive(Buffer.from(JSON.stringify({ id: 0, result }) + "\n"));
      },
      close() { closed.push(name); },
    };
  };
  let host = "office";
  const streams = new PaneStreams({
    local: endpoint("desktop"),
    control: (receive, end) => endpoint(host)(receive, end),
  }, () => {});
  t.after(() => streams.stop());
  const pane = { paneId: "p1", hcTerminalId: "t1", cols: 80, rows: 24, history: 0 };
  async function attachBoth(firstId: number) {
    streams.attach(firstId, { ...pane, hcMachineId: "desktop" });
    streams.attach(firstId + 1, { ...pane, hcMachineId: null });
    await delay(0);
  }
  await attachBoth(1);
  assert.deepEqual(attached, ["desktop/t1", "office/t1"]);
  host = "home";
  streams.resetControl();
  assert.deepEqual(closed, ["office"], "Reset must close only the previous control-side hc pipe");
  await attachBoth(3);
  assert.deepEqual(opened, ["desktop", "office", "home"], "The existing local hc connection must be reused");
  assert.deepEqual(attached.slice(2), ["desktop/t1", "home/t1"]);
});

test("binary fetch prefers the active service installation when the SSH PATH still points to the legacy trp", async t => {
  const dir = await mkdtemp(join(tmpdir(), "troupe-service-binary-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const data = join(dir, "control data"), bin = join(data, "bin");
  await mkdir(bin, { recursive: true });
  await writeFile(join(bin, "trp"), '#!/bin/sh\necho managed "$@"\n', { mode: 0o755 });
  await writeFile(join(dir, "trp"), '#!/bin/sh\necho legacy "$@"\n', { mode: 0o755 });
  const ssh = '#!/bin/sh\nwhile [ "$1" != "--" ]; do shift; done\nshift 2\nexec /bin/sh -c "$*"\n';
  await writeFile(join(dir, "ssh"), ssh, { mode: 0o755 });
  const env = { ...process.env, TROUPE_DATA_DIR: data, TROUPE_CONTROL_HOST: "fixture", PATH: dir + ":" + process.env.PATH };
  const [program, ...args] = binaryCommand("x86_64-apple-darwin", env);
  const fetch = () => promisify(execFile)(program, args, { env });
  assert.equal((await fetch()).stdout.trim(), "managed machine binary x86_64-apple-darwin");
  await rm(join(bin, "trp"));
  assert.equal((await fetch()).stdout.trim(), "legacy machine binary x86_64-apple-darwin");
});
