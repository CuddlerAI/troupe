import assert from "node:assert/strict";
import test from "node:test";
import { renderToStaticMarkup } from "react-dom/server";
import { loginCommand, type MachineApi, type MachineLogin } from "../src/machine-api";
import { controlLoginTerminal, createControlLoginHandler, machineDeleteMessage, MachineDetails, MachineList } from "../src/machine-list";
import { controlCommand } from "../src/process-pipe";
import { ControlClient } from "../src/control-client";
import type { Machine } from "../src/generated/contract";
import { FakeControl } from "./fake-control";

test("the machine list reflects health baselines, login and connectivity from the control plane", async (t) => {
  const control = new FakeControl();
  const client = new ControlClient(control.open, "desk");
  t.after(() => client.stop());
  client.start();
  await control.until(() => client.store.getState().status === "connected");
  const worker: Machine = {
    id: "machine:worker",
    config: { name: "Worker", canSleep: false },
    address: { kind: "ssh", host: "worker" },
    hcMachineId: "worker-id",
    hcVersion: "0.1.22",
    hcVersionStatus: "supported",
    setup: { kind: "ready" },
    connection: "online",
    cliHealth: [{ cli: "claude", version: "2.1.330", versionStatus: "belowBaseline", login: "loggedIn" }],
    toolHealth: [],
  };
  const publish = () =>
    control.emit({
      kind: "domainChanged",
      change: { operation: "upsert", entity: { resource: "machine", value: worker } },
    });
  const render = () => {
    const snapshot = client.store.getState().snapshot;
    return renderToStaticMarkup(<MachineDetails machine={snapshot.machines[0]} snapshot={snapshot} />);
  };
  publish();
  await control.until(() => client.store.getState().sequence === "1");
  assert.match(render(), /class="below-baseline">claude 2.1.330/);
  assert.match(render(), /Signed in/);
  worker.cliHealth[0].versionStatus = "supported";
  publish();
  await control.until(() => client.store.getState().sequence === "2");
  assert.doesNotMatch(render(), /class="below-baseline"/);
  control.emit({ kind: "machineConnection", machineId: worker.id, status: "offline" });
  await control.until(() => client.store.getState().sequence === "3");
  assert.match(render(), /Unknown/);
});

test("the machine list renders only in its tab and mounts the dialog on demand", () => {
  const client = new ControlClient(new FakeControl().open, "desk");
  const render = (visible: boolean) =>
    renderToStaticMarkup(<MachineList client={client} api={{} as MachineApi} visible={visible} />);
  assert.match(render(true), /aria-label="Machines"/);
  assert.doesNotMatch(render(true), /<dialog/);
  assert.doesNotMatch(render(false), /aria-label="Machines"/);
  assert.doesNotMatch(render(false), /<dialog/);
});

test("offline machine removal shows every remaining Skill location", () => {
  assert.equal(
    machineDeleteMessage({
      warning: "Machine offline; Skill copies were not removed",
      paths: ["~/.local/share/troupe/skills", "~/.local/share/troupe/skill-revisions", "~/.local/share/troupe/uploads", "~/.agents/skills/troupe-*"],
    }),
    "Machine offline; Skill copies were not removed. Remaining paths: ~/.local/share/troupe/skills, ~/.local/share/troupe/skill-revisions, ~/.local/share/troupe/uploads, ~/.agents/skills/troupe-*",
  );
});

test("control login reaches the control plane through the desktop's own alias and desktop login runs locally", async () => {
  const localTrp = async () => "/desktop/trp";
  const control = { kind: "controlSsh", sshHost: "control-worker" } as const;
  const env = { TROUPE_CONTROL_HOST: "desktop-control" };
  assert.deepEqual(await loginCommand(control, localTrp, env),
    ["ssh", "-tt", "-e", "none", "-o", "BatchMode=no", "-o", "ClearAllForwardings=yes", "-o", "StrictHostKeyChecking=ask", "--", "desktop-control", "trp", "machine", "add", "control-worker"]);
  const machine = {
    setup: { kind: "interactiveLogin", terminal: control },
  } as Machine;
  assert.deepEqual(controlLoginTerminal(machine), control);
  let selected: MachineLogin | undefined;
  const start = createControlLoginHandler(machine, (terminal) => {
    selected = terminal;
  });
  assert.ok(start);
  start();
  assert.deepEqual(selected, control);
  assert.deepEqual(await loginCommand({ kind: "desktopLocal", sshHost: "desktop-worker" }, localTrp, env),
    ["/desktop/trp", "machine", "add", "desktop-worker"]);
  await assert.rejects(loginCommand(control, localTrp, { TROUPE_CONTROL_HOST: "-bad" }), /Invalid SSH host name/);
  await assert.rejects(loginCommand({ ...control, sshHost: "two words" }, localTrp, env), /Invalid SSH host name/);
});

test("control login and the control connection read the same desktop alias", async () => {
  const localTrp = async () => "/desktop/trp";
  const control = { kind: "controlSsh", sshHost: "worker" } as const;
  const devbox = { TROUPE_CONTROL_HOST: "devbox" };
  assert.deepEqual(await loginCommand(control, localTrp, devbox),
    ["ssh", "-tt", "-e", "none", "-o", "BatchMode=no", "-o", "ClearAllForwardings=yes", "-o", "StrictHostKeyChecking=ask", "--", "devbox", "trp", "machine", "add", "worker"]);
  assert.equal(controlCommand(devbox).at(-4), "devbox");
  assert.deepEqual(await loginCommand(control, localTrp, {}),
    ["ssh", "-tt", "-e", "none", "-o", "BatchMode=no", "-o", "ClearAllForwardings=yes", "-o", "StrictHostKeyChecking=ask", "--", "troupe-control", "trp", "machine", "add", "worker"]);
  assert.equal(controlCommand({}).at(-4), "troupe-control");
  assert.throws(() => controlCommand({ TROUPE_CONTROL_HOST: "two words" }), /Invalid SSH host name/);
  assert.throws(() => controlCommand({ TROUPE_CONTROL_HOST: "dev+box" }), /Invalid SSH host name/);
});

test("a custom control connection has no alias, so control login explains why it cannot start", async () => {
  const localTrp = async () => "/desktop/trp";
  const env = { TROUPE_CONTROL_COMMAND: '["node","fake-stdio.js"]', TROUPE_CONTROL_HOST: "devbox" };
  await assert.rejects(loginCommand({ kind: "controlSsh", sshHost: "worker" }, localTrp, env),
    /Custom control-plane connection \(TROUPE_CONTROL_COMMAND\) has no control SSH alias/);
  assert.deepEqual(await loginCommand({ kind: "desktopLocal", sshHost: "worker" }, localTrp, env),
    ["/desktop/trp", "machine", "add", "worker"]);
});

test("a login the control plane assigns to the desktop offers no control login", () => {
  const terminal = { kind: "desktopLocal", sshHost: "worker" } as const;
  const machine = { setup: { kind: "interactiveLogin", terminal } } as Machine;
  assert.equal(controlLoginTerminal(machine), undefined);
  assert.equal(createControlLoginHandler(machine, () => assert.fail("Unexpected login terminal selection")), undefined);
  assert.equal(controlLoginTerminal({ setup: { kind: "ready" } } as Machine), undefined);
});
