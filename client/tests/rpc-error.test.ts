import assert from "node:assert/strict";
import test from "node:test";
import { ControlClient } from "../src/control-client";
import { RpcError } from "../src/rpc";
import { FakeControl, FakeRpcError } from "./fake-control";

test("Pass control plane error codes and data to callers", async t => {
  const control = new FakeControl();
  control.handle("skillPack.update", () => { throw new FakeRpcError("Duplicate Skill name", 1004, { names: ["review"] }); });
  const client = new ControlClient(control.open, "desk");
  t.after(() => client.stop());
  client.start();
  await control.until(() => client.store.getState().status === "connected");
  const error = await client.call("skillPack.update", { id: "skill-pack:a", config: {
    name: "a", enabledSkills: ["review"], lockedCommit: "c1", source: { kind: "directory", path: "/p" } } }).catch(e => e);
  assert.ok(error instanceof RpcError);
  assert.equal(error.message, "Duplicate Skill name");
  assert.equal(error.code, 1004);
  assert.deepEqual(error.data, { names: ["review"] });
});
