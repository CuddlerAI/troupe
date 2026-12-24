const assert = require("node:assert/strict");
const { EventEmitter } = require("node:events");
const { readFileSync } = require("node:fs");
const { join } = require("node:path");
const test = require("node:test");
const vm = require("node:vm");

function preload() {
  const ipc = new EventEmitter();
  const calls = [];
  const fallback = { ok: true, usedFallback: true, missingBrowserName: "Dia" };
  ipc.send = ipc.sendSync = (...args) => { calls.push(args); };
  ipc.invoke = async (...args) => { calls.push(args); return fallback; };
  let api, click;
  class Element {
    constructor(board) { this.board = board; }
    closest(selector) {
      return this.board === selector.includes("data-external-link") ? { href: "https://example.com/" } : null;
    }
  }
  vm.runInNewContext(readFileSync(join(__dirname, "../dist/preload.js"), "utf8"), {
    require: () => ({ ipcRenderer: ipc, contextBridge: { exposeInMainWorld(_name, bridge) { api = bridge; } } }),
    process: { platform: "linux" }, Element,
    document: { addEventListener(name, listener) { if (name === "click") click = listener; } },
  });
  return { api, click, calls, Element, fallback };
}

test("preload never reopens a Markdown click already handled by the renderer", () => {
  const { click, calls, Element } = preload();
  let prevented = 0;
  const event = { target: new Element(false), isTrusted: true, preventDefault: () => { prevented++; } };
  click({ ...event, defaultPrevented: true });
  click({ ...event, isTrusted: false });
  assert.deepEqual(calls, [], "Respect defaultPrevented to avoid opening both a split and the external browser");
  assert.equal(prevented, 0);
  click(event);
  click({ ...event, target: new Element(true) });
  assert.equal(prevented, 2);
  assert.deepEqual(calls, [["markdown:openExternal", "https://example.com/"], ["board:openExternal", "https://example.com/"]]);
});

test("Markdown, board and the Browser toolbar share fallback notifications and unsubscribe on close", async () => {
  const { api, click, calls, Element, fallback } = preload();
  const received = [];
  const prefs = api.browserPreference;
  assert.ok(prefs);
  const stop = prefs.onOpenFailure(result => received.push(result));
  const link = "https://example.com/";
  assert.equal(await prefs.openExternal(link), fallback);
  click({ target: new Element(true), isTrusted: true, preventDefault() {} });
  await api.browser.openExternal("scope", "tab");
  stop();
  await prefs.openExternal(link);
  assert.deepEqual(received, [fallback, fallback, fallback]);
  assert.deepEqual(calls, [["markdown:openExternal", link], ["board:openExternal", link],
    ["browser:openExternal", "scope", "tab"], ["markdown:openExternal", link]]);
});
