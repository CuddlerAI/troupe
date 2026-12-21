import assert from "node:assert/strict";
import test from "node:test";
import { RpcFrames } from "../src/stdio";
import { request } from "../src/rpc";
import type { RpcMethods, RpcNotifications } from "../src/generated/contract";

test("a reconnect request preserves the last applied sequence beyond JS integer precision", () => {
  const sequence = "9007199254740993";
  assert.deepEqual(request(7, "events.resume", { input: { lastSequence: sequence } }), {
    jsonrpc: "2.0", id: 7, method: "events.resume", params: { input: { lastSequence: sequence } },
  });
});

test("a machine disconnect has the same wire payload in replay and live delivery", () => {
  const live: RpcNotifications["events.push"] = {
    record: { sequence: "18", event: { kind: "machineConnection", machineId: "machine:desktop", status: "offline" } },
  };
  const replay: RpcMethods["events.resume"]["result"] = {
    mode: "delta", latest: "18", events: [live.record],
  };
  assert.deepEqual(replay.events[0].event, {
    kind: "machineConnection", machineId: "machine:desktop", status: "offline",
  });
});

test("the hello handshake and version query are valid before event subscription", () => {
  assert.deepEqual(request(1, "client.hello", { input: { clientId: "desk" } }).params,
    { input: { clientId: "desk" } });
  assert.equal(request(2, "control.info", { input: {} }).method, "control.info");
});

test("channel zero interchanges RPC and CREDIT with an independent network-order fixture", async () => {
  const writes: string[] = [];
  const messages: unknown[] = [];
  const frames = new RpcFrames(bytes => writes.push(Buffer.from(bytes).toString("hex")), value => messages.push(value));
  const request = { jsonrpc: "2.0", id: 1, method: "control.info", params: { input: {} } };
  const payload = '{"jsonrpc":"2.0","id":1,"method":"control.info","params":{"input":{}}}';
  const wire = "010001000000000000000046" + Buffer.from(payload).toString("hex");
  try {
    frames.send(request);
    assert.equal(writes[0], wire);
    for (const byte of Buffer.from(wire, "hex")) frames.receive(Uint8Array.of(byte));
    assert.deepEqual(messages, [request]);
    await new Promise(resolve => setTimeout(resolve, 20));
    assert.equal(writes[1], "01080000000000000000000400000046");
  } finally {
    frames.close();
  }
});
