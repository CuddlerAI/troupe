import assert from "node:assert/strict";
import test, { type TestContext } from "node:test";
import { PaneStreams, type PaneEvent } from "../../src/pane-streams";
import type { OpenPipe } from "../../src/stdio";
import { connect, hcConnection, remoteEnv, run, until } from "./fixture";

function start(t: TestContext, controlEnv: NodeJS.ProcessEnv) {
  const opened = { local: 0, control: 0 };
  const seen = new Map<number, PaneEvent[]>();
  const counting = (name: "local" | "control", env: NodeJS.ProcessEnv): OpenPipe => (data, ended) => {
    opened[name]++;
    return hcConnection(t, env)(data, ended);
  };
  const streams = new PaneStreams({ local: counting("local", process.env), control: counting("control", controlEnv) },
    (id, event) => { seen.set(id, [...seen.get(id) ?? [], event]); }, 200, 300);
  t.after(() => streams.stop());
  const output = (id: number) => Buffer.concat((seen.get(id) ?? []).flatMap(event => event[0] === "data" ? [event[1]] : [])).toString("latin1");
  const paints = (id: number) => (seen.get(id) ?? []).filter(event => event[0] === "paint").length;
  return { streams, opened, output, paints };
}

function attach(paneId: string, hcMachineId: string | null, hcTerminalId: string) {
  return { paneId, hcMachineId, hcTerminalId, cols: 80, rows: 24, history: 100 };
}

test("Use desktop hc directly for reachable terminals with echo and no control plane connection", async t => {
  const local = await connect(t);
  const worker = await connect(t, remoteEnv("worker"));
  const here = await run(local.link, "pane:here", "echo here-ready; exec cat");
  const there = await run(worker.link, "pane:there", "echo there-ready; exec cat");
  const { streams, opened, output } = start(t, remoteEnv("worker"));
  streams.attach(1, attach("pane:here", local.link.core!.id, `desktop/${here}`));
  streams.attach(2, attach("pane:there", worker.link.core!.id, there));
  await until(() => output(1).includes("here-ready") && output(2).includes("there-ready"), "Two streams");
  streams.input(2, Buffer.from("typed-direct\r"));
  await until(() => output(2).split("typed-direct").length === 3, "Direct echo");
  assert.deepEqual(opened, { local: 1, control: 0 });
});

test("Relay unregistered Machines via control plane hc and share connections across Panes", async t => {
  const worker = await connect(t, remoteEnv("worker"));
  const first = await run(worker.link, "pane:r1", "echo relay-one; exec cat");
  const second = await run(worker.link, "pane:r2", "echo relay-two; exec cat");
  const { streams, opened, output } = start(t, remoteEnv("worker"));
  streams.attach(1, attach("pane:r1", "core-the-desktop-never-added", first));
  await until(() => output(1).includes("relay-one"), "First stream");
  streams.attach(2, attach("pane:r2", "core-the-desktop-never-added", second));
  await until(() => output(2).includes("relay-two"), "Second stream");
  streams.input(1, Buffer.from("typed-relayed\r"));
  await until(() => output(1).split("typed-relayed").length === 3, "Relayed echo");
  assert.deepEqual(opened, { local: 1, control: 1 });
});

test("Fall back to control plane hc on direct failure and switch back on recovery", async t => {
  const local = await connect(t);
  const spare = await connect(t, remoteEnv("spare"));
  const address = await run(spare.link, "pane:s", "echo spare-ready; exec cat");
  const { streams, opened, output, paints } = start(t, remoteEnv("spare"));
  streams.attach(1, attach("pane:s", spare.link.core!.id, address));
  await until(() => output(1).includes("spare-ready"), "Direct screen");
  assert.equal(opened.control, 0);
  const route = (await local.link.call("machine.list", {})).machines.find(item => item.name === "spare");
  assert.ok(route);
  await local.link.call("machine.rm", { machine: "spare" });
  try {
    await until(() => opened.control === 1 && paints(1) === 2, "Reconnected via control plane", 15_000);
    streams.input(1, Buffer.from("after-reroute\r"));
    await until(() => output(1).split("after-reroute").length === 3, "Echo after reconnect");
  } finally {
    await local.link.call("machine.add", { name: "spare", session: route.session, [route.via ? "via" : "target"]: route.target });
  }
  await until(() => paints(1) === 3, "Return to direct route", 15_000);
  streams.input(1, Buffer.from("direct-again\r"));
  await until(() => output(1).split("direct-again").length === 3, "Echo after direct recovery");
  assert.equal(opened.control, 1);
});

test("Replay input typed before route selection and connection finish", async t => {
  const local = await connect(t);
  const worker = await connect(t, remoteEnv("worker"));
  const here = await run(local.link, "pane:early", "exec cat");
  const there = await run(worker.link, "pane:early-relay", "exec cat");
  const { streams, output } = start(t, remoteEnv("worker"));
  streams.attach(1, attach("pane:early", local.link.core!.id, `desktop/${here}`));
  streams.input(1, Buffer.from("typed-before-route\r"));
  streams.attach(2, attach("pane:early-relay", "core-the-desktop-never-added", there));
  streams.input(2, Buffer.from("typed-before-relay\r"));
  await until(() => output(1).includes("typed-before-route") && output(2).includes("typed-before-relay"), "Replayed input echoed");
});
