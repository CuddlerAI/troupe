const assert = require("node:assert/strict");
const { EventEmitter } = require("node:events");
const { readFileSync } = require("node:fs");
const path = require("node:path");
const test = require("node:test");
const vm = require("node:vm");

test("the browser bridge exposes browser commands, state and guest shortcut subscriptions", async () => {
  const ipc = new EventEmitter();
  let zoom = 1;
  const calls = [];
  const scope = "control";
  const tabId = "tab";
  const url = "http://localhost:8080/report";
  const snapshot = {
    scope, activeTabId: tabId,
    tabs: [{ tabId, url, title: "Report", status: "ready", isLoading: false, canGoBack: false, canGoForward: false, devToolsOpen: false }],
  };
  ipc.invoke = async (...args) => {
    calls.push(args);
    if (args[0] === "browser:getSnapshot") return snapshot;
  };
  let api;
  const contextBridge = {
    exposeInMainWorld(name, bridge) {
      assert.equal(name, "troupe");
      api = bridge.browser;
    },
  };
  const bundle = readFileSync(path.join(__dirname, "../dist/preload.js"), "utf8");
  vm.runInNewContext(bundle, {
    require(name) {
      assert.equal(name, "electron");
      return { contextBridge, ipcRenderer: ipc, webFrame: { getZoomFactor: () => zoom } };
    },
    document: { addEventListener() {} },
    process: { platform: "darwin" },
  });
  assert.ok(api, "the browser bridge is present");
  const bounds = { x: 10, y: 20, width: 310, height: 400 };
  const commands = {
    getSnapshot: [scope], createTab: [scope, url], openUrl: [scope, url], navigate: [scope, tabId, url],
    activateTab: [scope, tabId], closeTab: [scope, tabId], setBounds: [scope, bounds], setVisible: [scope, true],
    back: [scope, tabId], forward: [scope, tabId], reload: [scope, tabId], stop: [scope, tabId],
    focusTab: [scope, tabId], beginFind: [scope, tabId], find: [scope, tabId, "text", { forward: true, matchCase: false, findNext: true }], stopFind: [scope, tabId],
    clearSession: [scope], openExternal: [scope, tabId], toggleDevTools: [scope, tabId],
  };
  assert.deepEqual(Object.keys(api).sort(), [...Object.keys(commands), "onState", "onFocusAddress", "onFindShortcut", "onFindResult", "onRightSidebarShortcut"].sort());
  for (const [command, args] of Object.entries(commands)) {
    const result = await api[command](...args);
    if (command === "getSnapshot") assert.deepEqual(result, snapshot);
    assert.deepEqual(structuredClone(calls.pop()), ["browser:" + command, ...args]);
  }
  const longTitle = "x".repeat(200);
  for (const [input, expected] of [
    [{ activate: false, lazy: true, title: "  ENG-109  ", extra: 42 }, { activate: false, lazy: true, title: "ENG-109" }],
    [{ activate: true, lazy: false, title: longTitle }, { activate: true, lazy: false, title: longTitle.slice(0, 160) }],
    [{ activate: 0, lazy: "true", title: {} }, {}],
    [Object.create({ activate: false, lazy: true }), {}],
    [null, {}],
  ]) {
    await api.openUrl(scope, url, input);
    assert.deepEqual(structuredClone(calls.pop()), ["browser:openUrl", scope, url, expected]);
  }
  zoom = 1.25;
  await api.setBounds(scope, { x: 300.7, y: 105.2, width: 344.4, height: 411.5 });
  const [channel, sentScope, scaled] = calls.pop();
  assert.equal(channel, "browser:setBounds");
  assert.equal(sentScope, scope);
  assert.deepEqual({ ...scaled }, { x: 376, y: 132, width: 430, height: 514 });
  for (const [name, event, payload] of [
    ["onFindShortcut", "browser:findShortcut", { scope, tabId, action: "previous" }],
    ["onFindResult", "browser:findResult", { scope, tabId, requestId: 4, matches: 2, activeMatchOrdinal: 1, finalUpdate: true }],
  ]) {
    const received = [];
    const stop = api[name]((...args) => received.push(args));
    ipc.emit(event, {}, payload, "ignored");
    stop();
    ipc.emit(event, {}, payload);
    assert.deepEqual(received, [[payload]]);
  }
  const states = [];
  const unsubscribe = api.onState((...args) => states.push(args));
  ipc.emit("browser:state", {}, snapshot);
  unsubscribe();
  ipc.emit("browser:state", {}, snapshot);
  assert.deepEqual(states, [[snapshot]]);
  const shortcuts = [];
  const stopShortcuts = api.onFocusAddress((...args) => shortcuts.push(args));
  ipc.emit("browser:focusAddress", {}, "unexpected payload");
  stopShortcuts();
  ipc.emit("browser:focusAddress", {});
  assert.deepEqual(shortcuts, [[]], "Forward only the focus signal and remove its listener on unsubscribe");
  const actions = [];
  const stopSidebar = api.onRightSidebarShortcut((...args) => actions.push(args));
  for (const action of ["toggle", "roles", "terminal", "browser", "explorer"]) ipc.emit("browser:rightSidebarShortcut", {}, action);
  ipc.emit("browser:rightSidebarShortcut", {}, "roles", "main");
  stopSidebar();
  ipc.emit("browser:rightSidebarShortcut", {}, "toggle");
  assert.deepEqual(actions, [["toggle", "guest"], ["roles", "guest"], ["terminal", "guest"], ["browser", "guest"], ["explorer", "guest"], ["roles", "main"]],
    "Forward only the sidebar action and remove its listener on unsubscribe");
});
