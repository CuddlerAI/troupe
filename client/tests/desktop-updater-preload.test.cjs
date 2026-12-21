const assert = require("node:assert/strict");
const { EventEmitter } = require("node:events");
const { readFileSync } = require("node:fs");
const { join } = require("node:path");
const test = require("node:test");
const vm = require("node:vm");

test("the preload exposes desktop updates, forwards only options and removes the listener on unsubscribe", async () => {
  const ipc = new EventEmitter();
  const calls = [];
  ipc.invoke = async (...args) => { calls.push(args); };
  let updater;
  vm.runInNewContext(readFileSync(join(__dirname, "../dist/preload.js"), "utf8"), {
    require: () => ({ ipcRenderer: ipc, contextBridge: { exposeInMainWorld(_name, bridge) { updater = bridge.updater; } } }),
    process: { platform: "darwin" }, document: { addEventListener() {} },
  });
  assert.ok(updater, "Expose the desktop updater on window.troupe");
  const snapshots = [];
  const stop = updater.subscribe(state => snapshots.push(state));
  ipc.emit("updater:state", {}, { status: "available" });
  stop();
  ipc.emit("updater:state", {}, { status: "error" });
  assert.deepEqual(snapshots, [{ status: "available" }]);
  for (const method of ["getState", "cancelDownload", "openInstaller", "revealInstaller", "openReleasePage"]) {
    await updater[method]("/arbitrary.dmg");
    assert.deepEqual(calls.shift(), ["updater:" + method]);
  }
  for (const method of ["checkForUpdates", "downloadUpdate", "openInstaller", "revealInstaller", "openReleasePage"]) {
    const options = { targetTag: "v1.2.3" };
    await updater[method](options);
    assert.deepEqual(structuredClone(calls.shift()), ["updater:" + method, options]);
  }
});
