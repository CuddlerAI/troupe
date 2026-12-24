const assert = require("node:assert/strict");
const { EventEmitter } = require("node:events");
const { readFileSync } = require("node:fs");
const { join } = require("node:path");
const test = require("node:test");
const vm = require("node:vm");

test("appearance preload synchronizes startup and preferences and keeps native events private", () => {
  const ipc = new EventEmitter();
  const state = { preference: "auto", terminalSurface: "match-theme", systemTheme: "light" };
  const calls = [];
  ipc.sendSync = (...args) => { calls.push(args); return state; };
  let api;
  vm.runInNewContext(readFileSync(join(__dirname, "../dist/preload.js"), "utf8"), {
    require: () => ({ ipcRenderer: ipc, contextBridge: { exposeInMainWorld(_name, bridge) { api = bridge.appearance; } } }),
    process: { platform: "darwin" }, document: { addEventListener() {} },
  });
  assert.ok(api, "Expose local appearance through the desktop preload");
  assert.equal(api.read(), state);
  const change = { preference: "dark", terminalSurface: "match-theme" };
  assert.equal(api.save(change), state);
  assert.deepEqual(calls, [["appearance:read"], ["appearance:save", change]]);
  const updates = [];
  const stop = api.onChange((...args) => updates.push(args));
  ipc.emit("appearance:changed", {});
  stop();
  ipc.emit("appearance:changed", {});
  assert.deepEqual(updates, [[]]);
});
