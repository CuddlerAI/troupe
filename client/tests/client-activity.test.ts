import "./dom";
import assert from "node:assert/strict";
import test from "node:test";
import { observeClientActivity } from "../src/client-activity";
import { ControlClient } from "../src/control-client";

test("Mark seen after 500 ms of focus, throttle keys for two seconds and suppress foreground notifications only", t => {
  t.mock.timers.enable({ apis: ["Date", "setTimeout"] });
  t.mock.method(document, "hasFocus", () => true);
  const client = new ControlClient(() => { throw Error("unused"); }, "desktop");
  client.store.setState({ status: "connected" });
  const rpc = t.mock.method(client, "call", async () => null);
  const messages: string[] = [];
  const dispose = observeClientActivity(client, text => messages.push(text));
  const pane = document.createElement("textarea");
  pane.dataset.paneInput = "pane:one";
  document.body.append(pane);
  t.after(() => { dispose(); pane.remove(); });
  pane.focus();
  t.mock.timers.tick(499);
  pane.blur();
  t.mock.timers.tick(1);
  assert.equal(rpc.mock.calls.length, 0);
  pane.focus();
  t.mock.timers.tick(500);
  assert.equal(rpc.mock.calls[0].arguments[0], "client.seen");
  const key = () => pane.dispatchEvent(new window.KeyboardEvent("keydown", { bubbles: true }));
  key(); key();
  assert.equal(rpc.mock.calls.filter(call => call.arguments[0] === "client.keypress").length, 1);
  const manager = document.createElement("textarea");
  manager.dataset.managerInput = "session:one";
  document.body.append(manager);
  t.after(() => manager.remove());
  manager.focus(); manager.dispatchEvent(new window.KeyboardEvent("keydown", { bubbles: true }));
  pane.focus(); key();
  assert.equal(rpc.mock.calls.filter(call => call.arguments[0] === "client.keypress").length, 2);
  t.mock.timers.tick(2000);
  key();
  assert.equal(rpc.mock.calls.filter(call => call.arguments[0] === "client.keypress").length, 3);
  const notice = (paneId: string) => client.store.setState(state => ({ notices: [...state.notices, {
    kind: "notification", reason: { kind: "blocked" }, sessionId: "session:one", paneId, message: paneId,
  }] }));
  notice("pane:one"); notice("pane:two");
  assert.deepEqual(messages, ["pane:two"]);
  pane.blur();
  notice("pane:one");
  assert.deepEqual(messages, ["pane:two", "pane:one"]);
});
