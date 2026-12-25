const assert = require("node:assert/strict");
const { EventEmitter } = require("node:events");
const test = require("node:test");
const { registerBrowser, registerSplitShortcuts } = require("../dist/src/browser-main");

function contents() {
  const calls = [];
  return Object.assign(new EventEmitter(), {
    calls, url: "", title: "", loading: false, devTools: false, destroyed: false, focused: false,
    getURL() { return this.url; }, getTitle() { return this.title; },
    isFocused() { return this.focused; },
    isLoading() { return this.loading; }, isLoadingMainFrame() { return this.loading; },
    isDestroyed() { return this.destroyed; }, isDevToolsOpened() { return this.devTools; },
    async loadURL(url) {
      calls.push(["load", url]);
      this.loading = true;
      this.emit("did-start-navigation", { url, isMainFrame: true, isSameDocument: false });
      this.emit("did-start-loading");
      this.url = url;
      this.emit("did-navigate", {}, url, 200, "OK");
      this.emit("did-finish-load");
      this.loading = false;
      this.emit("did-stop-loading");
    },
    close() { this.destroyed = true; this.emit("destroyed"); },
    stop() { calls.push("stop"); }, reload() { calls.push("reload"); },
    openDevTools(options) { calls.push(["openDevTools", options]); this.devTools = true; this.emit("devtools-opened"); },
    closeDevTools() { this.devTools = false; this.emit("devtools-closed"); },
    setWindowOpenHandler(fn) { this.openWindow = fn; },
    navigationHistory: {
      canGoBack: () => true, canGoForward: () => false,
      goBack: () => calls.push("back"), goForward: () => calls.push("forward"),
    },
  });
}

function fixture(configureGuest = () => {}) {
  const handlers = new Map(), partitions = new Map();
  const app = new EventEmitter();
  const f = { scope: "a".repeat(64), views: [], inspectors: [], external: [], states: [], focusEvents: [], partitions, handlers };
  const children = new Set();
  const main = Object.assign(new EventEmitter(), {
    isDestroyed: () => false, mainFrame: {},
    focus() { f.focusEvents.push("focus"); },
    send(channel, ...args) {
      if (channel === "browser:findShortcut" || channel === "browser:findResult" || channel === "browser:focusAddress" || channel === "browser:rightSidebarShortcut") f.focusEvents.push([channel, ...args]);
      else {
        assert.equal(channel, "browser:state");
        f.states.push(structuredClone(args[0]));
      }
    },
    ipc: { handle: (channel, fn) => handlers.set(channel, fn) },
  });
  const window = Object.assign(new EventEmitter(), {
    webContents: main, destroyed: false, visible: true,
    isDestroyed() { return this.destroyed; },
    isVisible() { assert.ok(!this.destroyed, "Guard isVisible() after the main window is destroyed"); return this.visible; },
  });
  Object.defineProperty(window, "contentView", { get() {
    assert.ok(!window.destroyed, "Guard contentView after the main window is destroyed");
    return { addChildView: v => children.add(v), removeChildView: v => children.delete(v) };
  } });
  const makeSession = id => Object.assign(new EventEmitter(), {
    id, cleared: [], cacheClears: 0,
    clearStorageData(options) { this.cleared.push(options); return Promise.resolve(); },
    clearCache() { this.cacheClears++; return Promise.resolve(); },
    setPermissionRequestHandler(fn) { this.permission = fn; },
    setPermissionCheckHandler(fn) { this.check = fn; },
    webRequest: { onBeforeRequest(...args) { this.filter = args.length === 2 ? args[0] : undefined; this.before = args.at(-1); } },
  });
  const browser = registerBrowser(window, () => f.scope, {
    app, shell: { openExternal: async url => { f.external.push(url); } },
    session: { fromPartition(id) {
      if (!partitions.has(id)) partitions.set(id, makeSession(id));
      return partitions.get(id);
    } },
    WebContentsView: class {
      constructor(options) {
        this.prefs = options.webPreferences;
        const wc = this.webContents = contents();
        wc.once("destroyed", () => {
          wc.destroyed = true;
          if (this.webContents === wc) this.webContents = undefined;
          children.delete(this);
        });
        wc.session = this.prefs.session;
        const open = wc.openDevTools.bind(wc);
        wc.openDevTools = options => {
          const inspector = Object.assign(contents(), { session: wc.session, getType: () => "remote" });
          f.inspectors.push(inspector);
          app.emit("web-contents-created", {}, inspector);
          wc.devToolsWebContents = inspector;
          open(options);
        };
        configureGuest(wc);
        f.views.push(this);
      }
      setBounds(bounds) { this.bounds = bounds; }
      getVisible() { return this.visible; }
      setVisible(value) { this.visible = value; }
    },
  });
  return Object.assign(f, {
    window, children, browser,
    invoke(name, ...args) { return handlers.get("browser:" + name)({ senderFrame: main.mainFrame }, f.scope, ...args); },
    snapshot() { return this.invoke("getSnapshot"); },
    async active() { const snap = await this.snapshot(); return snap.tabs.find(tab => tab.tabId === snap.activeTabId); },
  });
}

function nav(wc, event, url, isMainFrame = true) {
  let prevented = false;
  wc.emit(event, { url, isMainFrame, preventDefault: () => { prevented = true; } });
  return prevented;
}

function popup() {
  return Object.assign(new EventEmitter(), {
    webContents: contents(), destroyed: false, visible: true,
    isDestroyed() { return this.destroyed; }, isVisible() { return this.visible; },
    showInactive() { this.visible = true; }, hide() { this.visible = false; },
    destroy() { this.destroyed = true; this.emit("closed"); },
  });
}

const url = "http://localhost:3000/app";
const other = "https://identity.test/sign-in";
const bounds = { x: 460, y: 75, width: 420, height: 600 };

function pressGuest(view, input) {
  let intercepted = false;
  view.webContents.emit("before-input-event", { preventDefault() { intercepted = true; } },
    { type: "keyDown", key: "l", ...input });
  return intercepted;
}

test("the main window prevents force reload for Roles only and leaves Terminal to the renderer", () => {
  const main = contents();
  const sent = [];
  main.send = (...args) => sent.push(args);
  registerSplitShortcuts(main);
  const input = { key: "R", shift: true, [process.platform === "darwin" ? "meta" : "control"]: true };
  assert.equal(pressGuest({ webContents: main }, input), true);
  assert.equal(pressGuest({ webContents: main }, { ...input, isAutoRepeat: true }), true);
  assert.equal(pressGuest({ webContents: main }, { ...input, key: "t" }), false);
  for (const extra of [{ alt: true }, { shift: false }, { isComposing: true }, { key: "e" }, { type: "keyUp" }]) {
    assert.equal(pressGuest({ webContents: main }, { ...input, ...extra }), false);
  }
  assert.deepEqual(sent, [["browser:rightSidebarShortcut", "roles", "main"]]);
});

test("Cmd+L and Ctrl+L transfer focus from the visible guest to the address bar", async () => {
  const f = fixture();
  await f.invoke("openUrl", url);
  await f.invoke("openUrl", other);
  await f.invoke("setBounds", bounds);
  await f.invoke("setVisible", true);
  const [background, active] = f.views;
  assert.equal(pressGuest(active, { meta: true, key: "L" }), true);
  assert.equal(pressGuest(active, { control: true }), true);
  for (const input of [{}, { meta: true, key: "a" }, { meta: true, type: "keyUp" },
    { control: true, alt: true }, { meta: true, shift: true }]) {
    assert.equal(pressGuest(active, input), false, "Leave other guest keys and shortcuts untouched");
  }
  assert.equal(pressGuest(background, { meta: true }), false, "Background tabs must not take focus");
  await f.invoke("setVisible", false);
  assert.equal(pressGuest(active, { control: true }), false, "Hidden panels must not take focus");
  assert.deepEqual(f.focusEvents, ["focus", ["browser:focusAddress"], "focus", ["browser:focusAddress"]],
    "Focus the host and send a payload-free signal for each visible guest shortcut");
});

test("the visible guest forwards right sidebar shortcuts to the host", async () => {
  const f = fixture();
  await f.invoke("openUrl", url);
  await f.invoke("openUrl", other);
  await f.invoke("setBounds", bounds);
  await f.invoke("setVisible", true);
  const [background, active] = f.views;
  const modifier = process.platform === "darwin" ? "meta" : "control";
  for (const [key, second, action] of [["b", "alt", "toggle"], ["r", "shift", "roles"], ["t", "shift", "terminal"],
    ["b", "shift", "browser"], ["e", "shift", "explorer"]]) {
    const input = { key: modifier === "meta" && second === "alt" ? "∫" : key,
      code: "Key" + key.toUpperCase(), [modifier]: true, [second]: true };
    assert.equal(pressGuest(active, input), true);
    assert.deepEqual(f.focusEvents.splice(0), [["browser:rightSidebarShortcut", action]],
      "Send the sidebar action over IPC without focusing the host or replaying a key into its focused terminal.");
  }
  for (const [key, action] of [["k", "palette"], ["/", "shortcuts"]]) {
    const input = { key, [modifier]: true };
    assert.equal(pressGuest(active, input), true);
    assert.deepEqual(f.focusEvents.splice(0), [["browser:rightSidebarShortcut", action]]);
    assert.equal(pressGuest(background, input), false);
    assert.equal(pressGuest(active, { ...input, alt: true }), false);
  }
  const shortcut = { key: "e", [modifier]: true, shift: true };
  assert.equal(pressGuest(background, shortcut), false);
  for (const extra of [{ type: "keyUp" }, { shift: false }, { alt: true }, { key: "x" }, { control: true, meta: true }]) {
    assert.equal(pressGuest(active, { ...shortcut, ...extra }), false);
  }
  assert.equal(pressGuest(active, { ...shortcut, isAutoRepeat: true }), true);
  await f.invoke("setVisible", false);
  assert.equal(pressGuest(active, shortcut), false);
  assert.deepEqual(f.focusEvents, []);
});

test("a focused browser forwards the Chat and Board shortcut exactly once", async () => {
  const f = fixture();
  await f.invoke("openUrl", url);
  await f.invoke("openUrl", other);
  await f.invoke("setBounds", bounds);
  await f.invoke("setVisible", true);
  const [background, active] = f.views;
  const modifier = process.platform === "darwin" ? "meta" : "control";
  const key = { key: "\\", [modifier]: true };
  for (const input of [key, { ...key, key: "|", code: "Backslash" }]) {
    assert.equal(pressGuest(active, input), true, "Forward the view shortcut from the visible browser tab");
    assert.deepEqual(f.focusEvents.splice(0), [["browser:rightSidebarShortcut", "toggle-view"]]);
  }
  assert.equal(pressGuest(background, key), false);
  for (const extra of [{ alt: true }, { shift: true }, { isComposing: true }, { meta: true, control: true }, { type: "keyUp" }]) {
    assert.equal(pressGuest(active, { ...key, ...extra }), false);
  }
  assert.equal(pressGuest(active, { ...key, isAutoRepeat: true }), true);
  assert.deepEqual(f.focusEvents, []);
});

test("hiding a focused guest returns focus to the host for the next keyboard shortcut", async () => {
  const f = fixture();
  await f.invoke("openUrl", url);
  await f.invoke("setBounds", bounds);
  await f.invoke("setVisible", true);
  const [view] = f.views;
  await f.invoke("setVisible", false);
  assert.deepEqual(f.focusEvents, [], "Preserve the current focus when hiding an unfocused page");
  await f.invoke("setVisible", true);
  view.webContents.focused = true;
  await f.invoke("setVisible", false);
  await f.invoke("setVisible", false);
  assert.deepEqual(f.focusEvents, ["focus"], "Return focus once when the focused page becomes hidden");
});

test("every browser IPC checks the caller frame and the current control scope", async () => {
  const f = fixture();
  const names = ["getSnapshot", "createTab", "openUrl", "navigate", "activateTab", "closeTab", "setBounds", "setVisible",
    "back", "forward", "reload", "stop", "clearSession", "openExternal", "toggleDevTools"];
  for (const name of names) {
    const handler = f.handlers.get("browser:" + name);
    assert.equal(typeof handler, "function", name);
    await assert.rejects(async () => handler({ senderFrame: {} }, f.scope), /main frame/i);
    await assert.rejects(async () => handler({ senderFrame: f.window.webContents.mainFrame }, "stale"), /scope/i);
  }
  assert.deepEqual(await f.snapshot(), { scope: f.scope, tabs: [], activeTabId: null });
  await assert.rejects(async () => f.invoke("setBounds", { ...bounds, x: NaN }), /bounds/i);
});

test("blank tabs are lazy, linked URLs reuse tabs, and hidden pages retain their contents", async () => {
  const f = fixture();
  await f.invoke("createTab");
  const blank = await f.active();
  assert.equal(blank.status, "idle");
  assert.equal(blank.url, "");
  assert.equal(f.views.length, 0);
  await f.invoke("openUrl", url);
  const first = await f.active();
  assert.equal(first.tabId, blank.tabId);
  assert.equal(first.url, url);
  assert.equal(first.status, "ready");
  await f.invoke("setBounds", bounds);
  await f.invoke("setVisible", true);
  const [a] = f.views;
  assert.equal(a.visible, true);
  assert.deepEqual(a.bounds, bounds);
  await f.invoke("openUrl", other);
  const second = await f.active(), b = f.views[1];
  assert.equal(a.visible, false);
  assert.equal(b.visible, true);
  await f.invoke("setVisible", false);
  assert.equal(b.visible, false);
  await f.invoke("openUrl", url);
  assert.equal((await f.active()).tabId, first.tabId);
  assert.equal(a.visible, false);
  await f.invoke("setVisible", true);
  assert.equal(a.visible, true);
  assert.deepEqual(a.webContents.calls, [["load", url]]);
  assert.deepEqual((await f.snapshot()).tabs.map(t => t.tabId), [first.tabId, second.tabId]);
  await f.invoke("activateTab", second.tabId);
  assert.equal(b.visible, true);
  await f.invoke("navigate", second.tabId, "http://[::1]/next");
  assert.equal((await f.active()).url, "http://[::1]/next");
  assert.equal(f.children.size, 2);
  const closedGuest = b.webContents;
  await f.invoke("closeTab", second.tabId);
  assert.equal(closedGuest.isDestroyed(), true);
  assert.equal(b.webContents, undefined);
  assert.equal(f.children.size, 1);
  assert.equal((await f.active()).tabId, first.tabId);
  await f.invoke("closeTab", first.tabId);
  assert.deepEqual(await f.snapshot(), { scope: f.scope, tabs: [], activeTabId: null });
});

test("invalid destinations preserve the current tab and cannot create an unsafe external action", async () => {
  const f = fixture();
  await f.invoke("openUrl", url);
  const initial = await f.snapshot();
  for (const target of ["file:///fixture", "about:blank", "https://guest:pass@tracker.test"]) {
    for (const [action, ...args] of [["openUrl", target], ["createTab", target], ["navigate", initial.activeTabId, target]]) {
      await assert.rejects(async () => f.invoke(action, ...args), /address|url/i);
      assert.deepEqual(await f.snapshot(), initial);
    }
  }
  assert.equal(f.views.length, 1);
  await f.invoke("openExternal", initial.activeTabId);
  assert.deepEqual(f.external, [url]);
});

test("issue links reuse their slug URL until the tab leaves that issue's path segment", async () => {
  const f = fixture();
  const issue = "https://linear.app/workspace/issue/ENG-109";
  await f.invoke("openUrl", issue);
  const id = (await f.active()).tabId;
  const wc = f.views[0].webContents;
  wc.emit("did-navigate-in-page", {}, issue + "/browser-header", true);
  assert.equal((await f.active()).sourceUrl, issue);
  await f.invoke("createTab");
  const blank = (await f.active()).tabId;
  await f.invoke("openUrl", issue, { activate: false, lazy: true });
  assert.equal((await f.active()).tabId, blank);
  await f.invoke("openUrl", issue.replace("linear.app", "LINEAR.APP:443"));
  assert.equal((await f.active()).tabId, id);
  assert.equal((await f.active()).url, issue + "/browser-header");
  assert.deepEqual(wc.calls, [["load", issue]]);
  wc.emit("did-start-navigation", { url: issue + "0/next", isMainFrame: true, isSameDocument: false });
  wc.emit("did-navigate", {}, issue + "0/next", 200, "OK");
  assert.equal((await f.active()).sourceUrl, undefined);
  await f.invoke("openUrl", issue);
  assert.equal((await f.active()).tabId, blank);
});

test("the initial load keeps its source through multiple off-origin commits until loading stops", async () => {
  const destination = other + "/callback/slug";
  const f = fixture(wc => {
    wc.loadURL = async address => {
      wc.emit("did-start-navigation", { url: address, isMainFrame: true, isSameDocument: false });
      wc.emit("did-navigate", {}, other, 200, "OK");
      wc.emit("did-start-navigation", { url: other + "/callback", isMainFrame: true, isSameDocument: false });
      wc.emit("did-navigate", {}, other + "/callback", 200, "OK");
      wc.emit("did-navigate-in-page", {}, destination, true);
      wc.emit("did-stop-loading");
    };
  });
  await f.invoke("openUrl", url);
  const first = await f.active();
  assert.equal(first.sourceUrl, url);
  assert.equal(first.url, destination);
  await f.invoke("openUrl", url);
  assert.equal((await f.active()).tabId, first.tabId);
  assert.equal((await f.snapshot()).tabs.length, 1);
  const wc = f.views[0].webContents;
  wc.emit("did-navigate-in-page", {}, other + "/unrelated", true);
  assert.equal((await f.active()).sourceUrl, undefined);
});

test("the first commit may redirect off origin, while a later unrelated navigation releases the source URL", async () => {
  const f = fixture(wc => {
    wc.loadURL = async address => {
      wc.emit("did-start-navigation", { url: address, isMainFrame: true, isSameDocument: false });
      wc.emit("did-navigate", {}, other, 200, "OK");
      wc.emit("did-stop-loading");
    };
  });
  await f.invoke("openUrl", url);
  const id = (await f.active()).tabId;
  assert.equal((await f.active()).url, other);
  await f.invoke("openUrl", url);
  assert.equal((await f.snapshot()).tabs.length, 1);
  assert.equal((await f.active()).tabId, id);
  const wc = f.views[0].webContents;
  wc.emit("did-navigate-in-page", {}, other + "#details", true);
  assert.equal((await f.active()).sourceUrl, url);
  await f.invoke("navigate", id, url + "/next");
  assert.equal((await f.active()).sourceUrl, url + "/next");
  wc.emit("did-navigate-in-page", {}, "https://different.test/app/next/slug", true);
  assert.equal((await f.active()).sourceUrl, undefined);
});

test("background placeholders leave blank tabs and focus intact and load only on first activation", async () => {
  const f = fixture();
  await f.invoke("createTab");
  const blank = (await f.active()).tabId;
  const options = { activate: false, lazy: true, title: "  PR #251 (merged)  ", extra: true };
  await f.invoke("openUrl", url, options);
  await f.invoke("openUrl", url, options);
  const snap = await f.snapshot();
  assert.equal(snap.activeTabId, blank);
  assert.equal(snap.tabs.length, 2);
  const tab = snap.tabs[1];
  assert.deepEqual(tab, { tabId: tab.tabId, url, externalUrl: url, sourceUrl: url, title: "PR #251 (merged)",
    status: "idle", isLoading: false, canGoBack: false, canGoForward: false, devToolsOpen: false });
  assert.deepEqual(f.states.at(-1), snap);
  assert.equal(f.views.length, 0);
  await f.invoke("activateTab", tab.tabId);
  await f.invoke("activateTab", tab.tabId);
  assert.equal((await f.active()).status, "ready");
  assert.equal((await f.active()).sourceUrl, url);
  assert.deepEqual(f.views[0].webContents.calls, [["load", url]]);
  await f.invoke("openUrl", other, { ...options, title: "x".repeat(200) });
  assert.equal((await f.snapshot()).tabs[2].title.length, 160);
  await f.invoke("openUrl", other);
  assert.equal((await f.active()).status, "ready");
  assert.equal((await f.snapshot()).tabs.length, 3);
  assert.deepEqual(f.views[1].webContents.calls, [["load", other]]);
});

test("opening an untitled placeholder adopts the supplied title on its first load", async () => {
  const f = fixture();
  await f.invoke("openUrl", other, { activate: false, lazy: true });
  const [tab] = (await f.snapshot()).tabs;
  assert.equal(tab.title, "");
  await f.invoke("openUrl", other, { title: "  PR #251 (merged)  " });
  assert.equal((await f.active()).tabId, tab.tabId);
  assert.equal((await f.active()).title, "PR #251 (merged)");
  assert.deepEqual(f.views[0].webContents.calls, [["load", other]]);
});

test("an overflowing background request leaves the primary tab loaded and selected", async () => {
  const f = fixture();
  const options = { activate: false, lazy: true };
  await f.invoke("openUrl", url);
  for (let i = 0; i < 14; i++) await f.invoke("openUrl", url + "/" + i, options);
  await f.invoke("openUrl", other);
  const full = await f.snapshot();
  assert.equal(full.tabs.length, 16);
  await f.invoke("openUrl", other + "/overflow", options);
  assert.deepEqual(await f.snapshot(), full);
  assert.equal((await f.active()).url, other);
  assert.equal(f.views.length, 2);
});

test("closing the active tab also loads its newly selected neighbor", async () => {
  const f = fixture();
  await f.invoke("openUrl", url);
  const id = (await f.active()).tabId;
  await f.invoke("openUrl", other, { activate: false, lazy: true });
  assert.equal(f.views.length, 1);
  assert.equal((await f.snapshot()).tabs[1].status, "idle");
  await f.invoke("closeTab", id);
  assert.equal((await f.active()).url, other);
  assert.equal((await f.active()).status, "ready");
  assert.deepEqual(f.views[1].webContents.calls, [["load", other]]);
});

test("the main process accepts only typed options from raw IPC callers", async () => {
  const f = fixture();
  await f.invoke("openUrl", url, { activate: "false", lazy: true, title: 42 });
  assert.equal((await f.active()).url, url);
  assert.equal((await f.active()).title, "");
  await f.invoke("openUrl", other, { activate: false, lazy: "yes" });
  assert.equal((await f.active()).url, url);
  assert.equal((await f.snapshot()).tabs[1].status, "ready");
});

test("the tab limit preserves existing pages and openUrl still finds a matching page", async () => {
  const f = fixture();
  for (let i = 0; i < 16; i++) await f.invoke("createTab", url + "/" + i);
  const full = await f.snapshot();
  assert.equal(full.tabs.length, 16);
  assert.equal(f.views.length, 16);
  for (const operation of ["createTab", "openUrl"]) {
    await assert.rejects(async () => f.invoke(operation, other), /limit|16|many|maximum/i);
    assert.deepEqual(await f.snapshot(), full);
  }
  await f.invoke("openUrl", full.tabs[0].url);
  assert.equal((await f.active()).tabId, full.tabs[0].tabId);
});

test("web and socket requests reach local and remote hosts while the guest partition denies permissions and downloads", async () => {
  const f = fixture();
  await f.invoke("openUrl", url);
  const { session, ...preferences } = f.views[0].prefs;
  assert.deepEqual(preferences, { sandbox: true, contextIsolation: true, webSecurity: true, nodeIntegration: false });
  const { webRequest } = session;
  if (webRequest.filter) assert.ok(webRequest.filter.urls.includes("<all_urls>"), "Install the protocol guard for all URLs");
  for (const [target, cancel] of [[url, false], [other, false], ["ws://localhost:4000/events", false],
    ["wss://[::1]/", false], ["file:///fixture.txt", true], ["data:text/plain,fixture", true]]) {
    let decision;
    webRequest.before({ url: target }, response => { decision = response; });
    assert.equal(decision.cancel, cancel, target);
  }
  for (const permission of ["media", "geolocation", "notifications", "clipboard-read"]) {
    let granted;
    session.permission(null, permission, value => { granted = value; }, {});
    assert.equal(granted, false, permission);
    assert.equal(session.check(null, permission), false, permission);
  }
  let prevented = false;
  session.emit("will-download", { preventDefault() { prevented = true; } });
  assert.ok(prevented);
});

test("web redirects and error documents stay visible, only main-frame failures replace a page", async () => {
  const f = fixture();
  await f.invoke("openUrl", url);
  const wc = f.views[0].webContents;
  for (const name of ["will-navigate", "will-redirect", "will-frame-navigate"]) {
    assert.equal(nav(wc, name, other), false);
    assert.equal(nav(wc, name, url, false), false);
    assert.equal(nav(wc, name, "file:///fixture", false), true);
  }
  for (const status of [404, 503]) {
    wc.url = other;
    wc.emit("did-navigate", {}, other, status, "");
    assert.equal((await f.active()).status, "ready");
    assert.equal((await f.active()).url, other);
  }
  wc.emit("did-fail-load", {}, -3, "ERR_ABORTED", other, true);
  wc.emit("did-fail-load", {}, -102, "ERR_CONNECTION_REFUSED", other, false);
  assert.equal((await f.active()).status, "ready");
  for (const [code, description, message] of [[-102, "ERR_CONNECTION_REFUSED", /refused/i], [-105, "ERR_NAME_NOT_RESOLVED", /resolve|found/i]]) {
    await f.invoke("navigate", (await f.active()).tabId, other);
    wc.emit("did-fail-load", {}, code, description, other, true);
    wc.emit("did-stop-loading");
    const failed = await f.active();
    assert.equal(failed.status, "failed");
    assert.match(failed.reason, message);
  }
  await f.invoke("navigate", (await f.active()).tabId, url);
  for (const mainFrame of [false, true]) {
    let prevented = false, accepted;
    wc.emit("certificate-error", { preventDefault() { prevented = true; } }, url, "bad", {}, ok => { accepted = ok; }, mainFrame);
    assert.equal(prevented, true);
    assert.equal(accepted, false);
    assert.equal((await f.active()).status, mainFrame ? "failed" : "ready");
  }
  assert.match((await f.active()).reason, /certificate/i);
  wc.emit("render-process-gone", {}, { reason: "crashed" });
  assert.equal((await f.active()).status, "failed");
  assert.ok((await f.active()).reason);
});

test("foreground and background links open as tabs and tracked login windows retain the opener", async () => {
  const f = fixture();
  await f.invoke("openUrl", url);
  const opener = await f.active(), wc = f.views[0].webContents;
  await f.invoke("setBounds", bounds);
  await f.invoke("setVisible", true);
  for (const disposition of ["foreground-tab", "background-tab", "new-window"]) {
    assert.equal(wc.openWindow({ url: "file:///fixture", disposition }).action, "deny");
  }
  assert.equal(wc.openWindow({ url: other, disposition: "background-tab" }).action, "deny");
  assert.equal((await f.snapshot()).tabs.length, 2);
  assert.equal((await f.active()).tabId, opener.tabId);
  assert.equal(wc.openWindow({ url: other + "/next", disposition: "foreground-tab" }).action, "deny");
  assert.equal((await f.active()).url, other + "/next");
  await f.invoke("activateTab", opener.tabId);
  const children = [];
  for (const target of ["", "about:blank", other]) {
    const decision = wc.openWindow({ url: target, disposition: "new-window" });
    assert.equal(decision.action, "allow");
    assert.equal(decision.outlivesOpener, false);
    assert.deepEqual(decision.overrideBrowserWindowOptions, {
      parent: f.window, width: 640, height: 740, autoHideMenuBar: true, webPreferences: f.views[0].prefs,
    });
    const child = popup();
    children.push(child);
    wc.emit("did-create-window", child, { url: target });
    assert.equal(nav(child.webContents, "will-redirect", url), false);
    assert.equal(nav(child.webContents, "will-navigate", "about:blank"), false);
    assert.equal(nav(child.webContents, "will-frame-navigate", "file:///fixture", false), true);
    let allowed;
    child.webContents.emit("certificate-error", { preventDefault() {} }, other, "bad", {}, ok => { allowed = ok; }, false);
    assert.equal(allowed, false);
  }
  await f.invoke("setVisible", false);
  assert.ok(children.every(child => !child.visible && !child.destroyed));
  await f.invoke("setVisible", true);
  assert.ok(children.every(child => child.visible));
  await f.invoke("closeTab", opener.tabId);
  assert.ok(children.every(child => child.destroyed));
  assert.equal(wc.isDestroyed(), true);
});

test("title, loading, DevTools, history and browser commands belong to the addressed tab", async () => {
  const f = fixture();
  await f.invoke("openUrl", url);
  const id = (await f.active()).tabId;
  const wc = f.views[0].webContents;
  wc.title = "Dashboard";
  wc.emit("page-title-updated", {}, wc.title, true);
  assert.equal((await f.active()).title, "Dashboard");
  wc.loading = true;
  wc.emit("did-start-loading");
  assert.equal((await f.active()).isLoading, true);
  wc.loading = false;
  wc.emit("did-stop-loading");
  assert.equal((await f.active()).isLoading, false);
  wc.navigationHistory.canGoForward = () => true;
  wc.url += "#details";
  wc.emit("did-navigate-in-page", {}, wc.url, true);
  assert.equal((await f.active()).url, wc.url);
  assert.equal((await f.active()).canGoForward, true);
  await f.invoke("createTab");
  for (const action of ["back", "forward", "reload", "stop", "openExternal", "toggleDevTools"]) await f.invoke(action, id);
  assert.deepEqual(wc.calls, [["load", url], "back", "forward", "reload", "stop", ["openDevTools", { mode: "detach" }]]);
  assert.deepEqual(f.external, [wc.url]);
  assert.equal((await f.snapshot()).tabs[0].devToolsOpen, true);
  await f.invoke("toggleDevTools", id);
  assert.equal((await f.snapshot()).tabs[0].devToolsOpen, false);
});

test("bundled DevTools resources are restricted to the inspector opened for this guest", async () => {
  const f = fixture();
  await f.invoke("openUrl", url);
  const guest = f.views[0].webContents, id = (await f.active()).tabId;
  await f.invoke("toggleDevTools", id);
  const inspector = f.inspectors[0];
  assert.ok(inspector);
  const otherRemote = Object.assign(contents(), { session: guest.session, getType: () => "remote" });
  const frontend = "devtools://devtools/bundled/devtools_app.html";
  for (const [webContents, target, cancel] of [[inspector, frontend, false], [guest, frontend, true],
    [otherRemote, frontend, true], [inspector, "file:///fixture", true],
    [inspector, "devtools://devtools/elsewhere", true], [undefined, frontend, true]]) {
    guest.session.webRequest.before({ webContents, url: target }, result => assert.equal(result.cancel, cancel, target));
  }
});

test("clearing the session removes scoped storage and cache then reloads the active guest only", async () => {
  const f = fixture();
  await f.invoke("openUrl", url);
  await f.invoke("openUrl", other);
  const [a, b] = f.views;
  const session = b.prefs.session;
  await f.invoke("clearSession");
  assert.deepEqual([...session.cleared[0].storages].sort(), ["cookies", "localstorage", "indexdb", "serviceworkers", "cachestorage", "shadercache"].sort());
  assert.equal(session.cacheClears, 1);
  assert.ok(b.webContents.calls.includes("reload"));
  assert.ok(!a.webContents.calls.includes("reload"));
  delete session.clearCache;
  await f.invoke("clearSession");
});

test("an in-flight clearSession cannot reload the next control connection", async () => {
  const f = fixture();
  await f.invoke("openUrl", url);
  const old = f.views[0];
  const oldGuest = old.webContents;
  let finish;
  old.prefs.session.clearStorageData = () => new Promise(resolve => { finish = resolve; });
  const clearing = f.invoke("clearSession");
  f.scope = "b".repeat(64);
  f.browser.reset();
  await f.invoke("openUrl", other);
  finish();
  await clearing;
  assert.equal(oldGuest.isDestroyed(), true);
  assert.equal(old.webContents, undefined);
  assert.deepEqual(f.views[1].webContents.calls, [["load", other]]);
  assert.equal(f.views[1].prefs.session.cacheClears, 0);
});

test("reset discards live pages, popups and detached DevTools, including after window destruction", async () => {
  const f = fixture();
  await f.invoke("openUrl", url);
  const wc = f.views[0].webContents;
  await f.invoke("toggleDevTools", (await f.active()).tabId);
  await f.invoke("setBounds", bounds);
  await f.invoke("setVisible", true);
  const child = openPopup(wc);
  const previous = f.views[0].prefs.session;
  f.scope = "b".repeat(64);
  f.browser.reset();
  assert.ok(wc.isDestroyed());
  assert.ok(!wc.isDevToolsOpened());
  assert.ok(child.isDestroyed());
  assert.equal(f.children.size, 0);
  const count = f.states.length;
  wc.emit("page-title-updated", {}, "Old", true);
  assert.equal(f.states.length, count);
  await f.invoke("openUrl", url);
  assert.notEqual(f.views[1].prefs.session, previous);
  const liveGuest = f.views[1].webContents;
  f.window.destroyed = true;
  f.window.emit("hide");
  f.browser.reset();
  assert.equal(liveGuest.isDestroyed(), true);
  assert.equal(f.views[1].webContents, undefined);
});

const destroyedGuard = "Guard missing or destroyed guest WebContents and release the tab, its view and popups before publishing the new snapshot.";
const visibilityGuard = "Check the opener is the active tab and both panel and window are visible before handling any window.open disposition.";
const popupLimit = "Cap concurrent native popups at four per tab and eight per control scope, and release the slot when the popup or tab closes.";

function openPopup(wc) {
  const decision = wc.openWindow({ url: other, disposition: "new-window" });
  assert.equal(decision.action, "allow", popupLimit);
  const child = popup();
  wc.emit("did-create-window", child, { url: other });
  assert.equal(child.isDestroyed(), false, popupLimit);
  return child;
}

test("a self-closing guest releases its tab and popup and cannot interrupt cleanup of the remaining guests", async () => {
  const f = fixture();
  await f.invoke("setBounds", bounds);
  await f.invoke("setVisible", true);
  await f.invoke("openUrl", url);
  const first = f.views[0].webContents, firstId = (await f.active()).tabId;
  const firstPopup = openPopup(first);
  await f.invoke("createTab", other);
  const second = f.views[1].webContents, secondId = (await f.active()).tabId;
  const secondPopup = openPopup(second);
  await f.invoke("toggleDevTools", secondId);
  await f.invoke("activateTab", firstId);
  assert.doesNotThrow(() => first.close(), destroyedGuard);
  assert.equal(f.views[0].webContents, undefined, destroyedGuard);
  assert.equal(firstPopup.isDestroyed(), true, destroyedGuard);
  const afterClose = await f.snapshot();
  assert.deepEqual(afterClose.tabs.map(tab => tab.tabId), [secondId], destroyedGuard);
  assert.equal(afterClose.activeTabId, secondId, destroyedGuard);
  assert.deepEqual(f.states.at(-1), afterClose, destroyedGuard);
  for (const command of ["back", "forward", "reload", "stop", "toggleDevTools", "closeTab"]) {
    await assert.doesNotReject(async () => f.invoke(command, firstId), command + ": " + destroyedGuard);
  }
  await assert.doesNotReject(async () => f.invoke("navigate", firstId, other), destroyedGuard);
  await assert.doesNotReject(async () => f.invoke("clearSession"), destroyedGuard);
  assert.doesNotThrow(() => f.browser.reset(), destroyedGuard);
  assert.equal(f.children.size, 0, destroyedGuard);
  assert.equal(second.isDestroyed(), true, destroyedGuard);
  assert.equal(second.isDevToolsOpened(), false, destroyedGuard);
  assert.equal(secondPopup.isDestroyed(), true, destroyedGuard);
});

for (const missing of [true, false]) {
  test("navigation replaces a " + (missing ? "missing" : "destroyed") + " guest before its destroyed event arrives", async () => {
    const f = fixture();
    await f.invoke("openUrl", url);
    const view = f.views[0], old = view.webContents, id = (await f.active()).tabId;
    old.emit("did-start-navigation", { url, isMainFrame: true, isSameDocument: false });
    old.destroyed = true;
    if (missing) view.webContents = undefined;
    const calls = old.calls.slice();
    old.navigationHistory.canGoBack = old.navigationHistory.canGoForward = () => assert.fail(destroyedGuard);
    old.getURL = () => assert.fail(destroyedGuard);
    old.isDevToolsOpened = () => assert.fail(destroyedGuard);
    const original = await f.snapshot();
    old.emit("page-title-updated", {}, "Expired guest");
    old.emit("did-start-navigation", { url: other, isMainFrame: true, isSameDocument: false });
    old.emit("did-stop-loading");
    assert.deepEqual(await f.snapshot(), original, destroyedGuard);
    for (const command of ["back", "forward", "reload", "stop", "toggleDevTools"]) {
      await assert.doesNotReject(async () => f.invoke(command, id), command + ": " + destroyedGuard);
    }
    await assert.doesNotReject(async () => f.invoke("clearSession"), destroyedGuard);
    assert.deepEqual(old.calls, calls, destroyedGuard);
    await assert.doesNotReject(async () => f.invoke("navigate", id, other), "Recreate a missing guest view before calling loadURL.");
    assert.equal(f.views.length, 2, "Create a new WebContentsView when navigation finds an expired guest.");
    const replacement = f.views[1].webContents;
    assert.deepEqual(replacement.calls, [["load", other]], "Navigate the replacement guest to the requested address.");
    old.emit("destroyed");
    old.emit("did-stop-loading");
    assert.equal((await f.active())?.tabId, id, "Ignore delayed destruction from an earlier view of the same tab.");
    assert.equal((await f.active()).url, other, "Publish the replacement guest's URL when reusing the tab.");
    assert.deepEqual([...f.children], [f.views[1]], destroyedGuard);
    f.browser.reset();
    assert.equal(replacement.isDestroyed(), true, destroyedGuard);
  });
}

test("closing and resetting missing WebContents before the destroyed event still cleans up later tabs", async () => {
  const f = fixture();
  await f.invoke("openUrl", url);
  await f.invoke("openUrl", other);
  await f.invoke("createTab", url);
  const closingId = (await f.active()).tabId;
  f.views[2].webContents = undefined;
  await assert.doesNotReject(async () => f.invoke("closeTab", closingId), destroyedGuard);
  assert.equal(f.children.has(f.views[2]), false, destroyedGuard);
  assert.equal((await f.snapshot()).tabs.length, 2, destroyedGuard);
  f.views[0].webContents = undefined;
  const remaining = f.views[1].webContents;
  assert.doesNotThrow(() => f.browser.reset(), destroyedGuard);
  assert.equal(remaining.isDestroyed(), true, destroyedGuard);
  assert.equal(f.children.size, 0, destroyedGuard);
});

test("inactive guests, a hidden browser panel and a hidden main window cannot open tabs or popups", async () => {
  const f = fixture();
  await f.invoke("openUrl", url);
  await f.invoke("openUrl", other);
  await f.invoke("setBounds", bounds);
  await f.invoke("setVisible", true);
  const [background, foreground] = f.views;
  const initial = await f.snapshot();
  async function denyAll(wc) {
    for (const disposition of ["foreground-tab", "background-tab", "new-window"]) {
      assert.equal(wc.openWindow({ url, disposition }).action, "deny", visibilityGuard);
      assert.deepEqual(await f.snapshot(), initial, visibilityGuard);
    }
  }
  await denyAll(background.webContents);
  await f.invoke("setVisible", false);
  await denyAll(foreground.webContents);
  await f.invoke("setVisible", true);
  f.window.visible = false;
  f.window.emit("hide");
  await denyAll(foreground.webContents);
});

test("native popup slots are bounded per tab and scope and are released on popup and tab closure", async () => {
  const f = fixture();
  await f.invoke("setBounds", bounds);
  await f.invoke("setVisible", true);
  await f.invoke("openUrl", url);
  const first = f.views[0].webContents, firstId = (await f.active()).tabId;
  const deny = wc => assert.equal(wc.openWindow({ url: other, disposition: "new-window" }).action, "deny", popupLimit);
  const firstPopups = Array.from({ length: 4 }, () => openPopup(first));
  deny(first);
  firstPopups[0].destroy();
  firstPopups.push(openPopup(first));
  deny(first);
  await f.invoke("createTab", other);
  const secondPopups = Array.from({ length: 4 }, () => openPopup(f.views[1].webContents));
  await f.invoke("createTab", url);
  const third = f.views[2].webContents;
  deny(third);
  secondPopups[0].destroy();
  openPopup(third);
  deny(third);
  await f.invoke("closeTab", firstId);
  assert.ok(firstPopups.every(child => child.isDestroyed()), popupLimit);
  openPopup(third);
});

test("stopping the first navigation shows the idle placeholder instead of an empty native view", async () => {
  const f = fixture(wc => {
    wc.loadURL = target => new Promise(resolve => {
      wc.loading = true;
      wc.emit("did-start-navigation", { url: target, isMainFrame: true, isSameDocument: false });
      wc.emit("did-start-loading");
      wc.stop = () => {
        wc.loading = false;
        wc.emit("did-fail-load", {}, -3, "ERR_ABORTED", target, true);
        wc.emit("did-stop-loading");
        resolve();
      };
    });
  });
  await f.invoke("setBounds", bounds);
  await f.invoke("setVisible", true);
  await f.invoke("openUrl", url);
  const view = f.views[0];
  assert.equal((await f.active()).status, "loading");
  await f.invoke("stop", (await f.active()).tabId);
  assert.equal((await f.active()).status, "idle", "Return a stopped first navigation with no committed URL to idle.");
  assert.equal(view.visible, false, "Hide idle WebContentsView instances so the renderer's address prompt stays visible.");
});

test("popup limits include allowed windows still waiting for did-create-window", async () => {
  const f = fixture();
  await f.invoke("setBounds", bounds);
  await f.invoke("setVisible", true);
  const request = wc => wc.openWindow({ url: other, disposition: "new-window" }).action;
  for (let i = 0; i < 2; i++) {
    await f.invoke("createTab", url);
    for (let n = 0; n < 4; n++) assert.equal(request(f.views[i].webContents), "allow", popupLimit);
    assert.equal(request(f.views[i].webContents), "deny", "Reserve popup slots at approval time to enforce the per-tab limit.");
  }
  await f.invoke("createTab", url);
  const third = f.views[2].webContents;
  assert.equal(request(third), "deny", "Count all pending popup approvals toward the scope limit.");
  const sourceTab = (await f.snapshot()).tabs[0];
  await f.invoke("activateTab", sourceTab.tabId);
  await f.invoke("setVisible", false);
  const late = popup();
  f.views[0].webContents.emit("did-create-window", late, { url: other });
  assert.equal(late.isDestroyed(), true, "Recheck opener visibility in did-create-window and destroy a popup if its panel was hidden.");
  await f.invoke("setVisible", true);
  await f.invoke("activateTab", (await f.snapshot()).tabs[2].tabId);
  assert.equal(request(third), "allow", "Release the pending slot after destroying a late popup from a hidden panel.");
  assert.equal(request(third), "deny", popupLimit);
});

test("a late popup from a replaced guest is destroyed without consuming the new guest's approval", async () => {
  const f = fixture();
  await f.invoke("setBounds", bounds);
  await f.invoke("setVisible", true);
  await f.invoke("openUrl", url);
  const view = f.views[0], expired = view.webContents;
  const details = { url: other, disposition: "new-window" };
  assert.equal(expired.openWindow(details).action, "allow", popupLimit);
  expired.destroyed = true;
  view.webContents = undefined;
  const id = (await f.active()).tabId;
  await assert.doesNotReject(async () => f.invoke("navigate", id, other), "Recreate a missing guest view before calling loadURL.");
  assert.ok(f.views[1], "Replace the expired guest view while preserving the tab.");
  const replacement = f.views[1].webContents;
  assert.equal(replacement.openWindow(details).action, "allow", popupLimit);
  const late = popup();
  expired.emit("did-create-window", late, details);
  assert.equal(late.isDestroyed(), true, "Match did-create-window to the live opener view and destroy windows from an expired guest.");
  const valid = popup();
  replacement.emit("did-create-window", valid, details);
  assert.equal(valid.isDestroyed(), false, "Process a late event from an expired guest without consuming the replacement guest's pending approval.");
  assert.equal(typeof valid.webContents.openWindow, "function", "Install the popup navigation guards on the window from the live guest.");
});

test("cancelled or uncreated windows release approvals and leave four slots for real popups", async () => {
  const f = fixture();
  await f.invoke("setBounds", bounds);
  await f.invoke("setVisible", true);
  await f.invoke("openUrl", url);
  const wc = f.views[0].webContents;
  const details = { url: other, disposition: "new-window" };
  for (let i = 0; i < 4; i++) assert.equal(wc.openWindow(details).action, "allow", popupLimit);
  const cancelled = popup();
  cancelled.destroy();
  wc.emit("did-create-window", cancelled, details);
  assert.equal(wc.openWindow(details).action, "allow", "Release an approval immediately when its native window was already closed.");
  assert.equal(wc.openWindow(details).action, "deny", popupLimit);
  await new Promise(resolve => setImmediate(resolve));
  for (let i = 0; i < 4; i++) {
    assert.equal(wc.openWindow(details).action, "allow", "Expire unused approvals after the event loop turn when no native window was created.");
    const child = popup();
    wc.emit("did-create-window", child, details);
    assert.equal(child.isDestroyed(), false, popupLimit);
  }
  assert.equal(wc.openWindow(details).action, "deny", popupLimit);
});

test("delayed native creations must recheck the scope limit after their approvals expire", async () => {
  const f = fixture();
  await f.invoke("setBounds", bounds);
  await f.invoke("setVisible", true);
  await f.invoke("openUrl", url);
  const original = f.views[0].webContents, tabId = (await f.active()).tabId;
  const details = { url: other, disposition: "new-window" };
  for (let i = 0; i < 2; i++) assert.equal(original.openWindow(details).action, "allow", popupLimit);
  await new Promise(resolve => setImmediate(resolve));
  const children = [];
  for (let i = 1; i <= 2; i++) {
    await f.invoke("createTab", url);
    for (let n = 0; n < 4; n++) children.push(openPopup(f.views[i].webContents));
  }
  await f.invoke("activateTab", tabId);
  const excess = popup();
  original.emit("did-create-window", excess, details);
  assert.equal(excess.isDestroyed(), true, "Recheck the eight-window scope limit before adopting a late native popup.");
  children[0].destroy();
  const available = popup();
  original.emit("did-create-window", available, details);
  assert.equal(available.isDestroyed(), false, "Adopt a late popup from a live visible opener when the scope has a free slot.");
  assert.equal(typeof available.webContents.openWindow, "function", "Apply popup guards even when did-create-window arrives after the approval expired.");
  assert.equal(original.openWindow(details).action, "deny", popupLimit);
});

test("guest Find is limited to the visible tab, current request, control scope and main frame", async () => {
  let sequence = 0;
  const f = fixture(wc => {
    wc.findInPage = (text, options) => { wc.calls.push(["find", text, options]); return ++sequence; };
    wc.stopFindInPage = action => wc.calls.push(["stopFind", action]);
  });
  f.invoke("createTab", url);
  const tab = (await f.active()).tabId;
  const view = f.views[0];
  const wc = view.webContents;
  const options = { findNext: true, matchCase: false, forward: true };
  const modifier = process.platform === "darwin" ? { meta: true } : { control: true };
  assert.equal(pressGuest(view, { key: "f", ...modifier }), false);
  f.invoke("setBounds", bounds);
  f.invoke("setVisible", true);
  for (const [action, input] of [
    ["open", { ...modifier, key: "f" }], ["next", { ...modifier, key: "G" }],
    ["previous", { ...modifier, key: "g", shift: true }], ["next", { key: "F3" }], ["previous", { key: "F3", shift: true }],
  ]) {
    assert.ok(pressGuest(view, input));
    assert.deepEqual(f.focusEvents.splice(0), ["focus", ["browser:findShortcut", { scope: f.scope, tabId: tab, action }]]);
  }
  for (const input of [{ isComposing: true }, { shift: true }, { alt: true }, { control: true, meta: true }, { type: "keyUp" }]) {
    assert.equal(pressGuest(view, { key: "f", ...modifier, ...input }), false);
  }
  for (const command of ["find", "stopFind"]) {
    const handler = f.handlers.get("browser:" + command);
    assert.throws(() => handler({ senderFrame: {} }, f.scope, tab, "word", options), /main frame/);
    assert.throws(() => handler({ senderFrame: f.window.webContents.mainFrame }, "other", tab, "word", options), /scope/);
    f.invoke(command, "other", "word", options);
  }
  assert.throws(() => f.invoke("find", tab, "", options), /find/i);
  assert.throws(() => f.invoke("find", tab, "word", { ...options, forward: 1 }), /find/i);
  assert.equal(sequence, 0);
  const first = f.invoke("find", tab, "word", { ...options, ignored: 1 });
  assert.deepEqual(wc.calls.at(-1), ["find", "word", options]);
  const second = f.invoke("find", tab, "updated", options);
  const result = { requestId: second, activeMatchOrdinal: 2, matches: 5, finalUpdate: true };
  wc.emit("found-in-page", {}, { ...result, requestId: first });
  wc.emit("found-in-page", {}, { ...result, selectionArea: {} });
  assert.deepEqual(f.focusEvents.splice(0), [["browser:findResult", { scope: f.scope, tabId: tab, ...result }]]);
  for (const stop of [
    () => f.invoke("stopFind", tab),
    () => wc.emit("did-start-navigation", { url: other, isMainFrame: true, isSameDocument: false }),
    () => f.invoke("setVisible", false),
    () => f.invoke("createTab", other),
    () => f.invoke("closeTab", tab),
  ]) {
    f.invoke("setVisible", true);
    f.invoke("activateTab", tab);
    const requestId = f.invoke("find", tab, "again", options);
    const before = wc.calls.length;
    stop();
    assert.deepEqual(wc.calls[before], ["stopFind", "clearSelection"]);
    wc.emit("found-in-page", {}, { ...result, requestId });
    assert.deepEqual(f.focusEvents, []);
  }
});

test("Find returns focus and forwards Escape only for a live visible guest with an open bar", async () => {
  const f = fixture(wc => { wc.focus = () => wc.calls.push("focus"); });
  f.invoke("createTab", url);
  const id = (await f.active()).tabId;
  const view = f.views[0];
  const calls = view.webContents.calls;
  const escape = { key: "Escape" };
  for (const name of ["beginFind", "focusTab"]) {
    const handler = f.handlers.get("browser:" + name);
    assert.ok(handler);
    assert.throws(() => handler({ senderFrame: {} }, f.scope, id), /main frame/);
    assert.throws(() => handler({ senderFrame: f.window.webContents.mainFrame }, "another", id), /scope/);
    f.invoke(name, id);
    f.invoke(name, "unknown");
  }
  assert.ok(!calls.includes("focus"));
  f.invoke("setBounds", bounds);
  f.invoke("setVisible", true);
  assert.equal(pressGuest(view, escape), false);
  f.invoke("beginFind", id);
  assert.equal(pressGuest(view, { ...escape, isComposing: true }), false);
  assert.equal(pressGuest(view, escape), true);
  assert.deepEqual(f.focusEvents.splice(0), [["browser:findShortcut", { scope: f.scope, tabId: id, action: "close" }]]);
  f.invoke("stopFind", id);
  assert.equal(pressGuest(view, escape), false);
  f.invoke("focusTab", id);
  assert.equal(calls.at(-1), "focus");
  f.invoke("createTab", other);
  f.invoke("focusTab", id);
  f.invoke("activateTab", id);
  f.invoke("beginFind", id);
  f.invoke("setVisible", false);
  f.invoke("focusTab", id);
  f.invoke("setVisible", true);
  assert.equal(pressGuest(view, escape), false);
  assert.equal(calls.filter(call => call === "focus").length, 1);
});
