import assert from "node:assert/strict";
import { EventEmitter, once } from "node:events";
import test from "node:test";
import type { WebContents } from "electron";
import { registerLogin } from "../src/login-ipc";
import { loginCommand } from "../src/machine-api";
import { controlLoginCommand, startLoginProcess } from "../src/login-process";

const target = { name: "Office", host: "devbox", port: 2222 };

test("only the current SSH endpoint with an authentication or first-use failure can start verification", () => {
  for (const kind of ["authFailed", "hostKeyUnknown", "tailscaleAuthCheck"] as const) {
    const args = controlLoginCommand(target, target, kind);
    assert.equal(args[0], "ssh");
    assert.ok(args.includes("StrictHostKeyChecking=ask"));
    assert.ok(args.includes("BatchMode=no"));
    assert.deepEqual(args.slice(-6), ["-p", "2222", "--", "devbox", "trp", "--version"]);
  }
  assert.throws(() => controlLoginCommand(target, target, "hostKeyChanged"));
  assert.throws(() => controlLoginCommand({ ...target, host: "other" }, target, "authFailed"));
  assert.throws(() => controlLoginCommand({ ...target, host: "other" }, target, "tailscaleAuthCheck"));
  assert.throws(() => controlLoginCommand({ ...target, command: "pwd" }, target, "authFailed"));
  assert.throws(() => controlLoginCommand(target, null, "authFailed"));
});

test("the login PTY passes arguments literally and preserves an unsuccessful exit", async () => {
  const child = startLoginProcess(["/bin/sh", "-c", 'printf "%s" "$1"; exit 7', "login", "two words"], process.env);
  let output = "";
  child.stdout.on("data", data => { output += data; });
  const code = await new Promise(resolve => child.once("close", resolve));
  assert.match(output, /two words/);
  assert.equal(code, 7);
});

async function failedLogin(channel: string, command: () => string[] | Promise<string[]>) {
  const messages: unknown[][] = [];
  const view = Object.assign(new EventEmitter(), {
    ipc: new EventEmitter(),
    mainFrame: {},
    send(name: string, ...args: unknown[]) {
      messages.push([name, ...args]);
      view.emit(name);
    },
  });
  const ended = once(view, channel + ":end");
  registerLogin(view as unknown as WebContents, channel, command, {});
  view.ipc.emit(channel + ":login", { senderFrame: view.mainFrame }, 1);
  await ended;
  return messages;
}

test("machine login IPC explains why a custom control command cannot open a remote SSH login terminal", async () => {
  const messages = await failedLogin("machine", () => loginCommand(
    { kind: "controlSsh", sshHost: "worker" }, async () => "trp", { TROUPE_CONTROL_COMMAND: '["trp"]' }));
  assert.deepEqual(messages, [
    ["machine:output", 1, "Custom control-plane connection (TROUPE_CONTROL_COMMAND) has no control SSH alias"],
    ["machine:end", 1, false],
  ], "Send the safe SSH configuration error so the user can choose another login method");
});

test("interactive sign-in IPC asks the user to retry if the control plane changed", async () => {
  const messages = await failedLogin("controlLogin", () => controlLoginCommand(
    { ...target, host: "home" }, target, "authFailed"));
  assert.deepEqual(messages, [
    ["controlLogin:output", 1, "The control plane changed. Retry the connection."],
    ["controlLogin:end", 1, false],
  ]);
});

test("login IPC hides paths and stderr from unexpected setup failures", async () => {
  const messages = await failedLogin("machine", () => loginCommand(
    { kind: "desktopLocal", sshHost: "worker" }, async () => { throw Error("exec /private/trp: internal stderr"); }, {}));
  assert.deepEqual(messages, [
    ["machine:output", 1, "Unable to start the requested login terminal."],
    ["machine:end", 1, false],
  ], "Never forward an unexpected setup error or its process output to the renderer");
});
