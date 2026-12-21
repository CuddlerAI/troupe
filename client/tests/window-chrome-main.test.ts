import assert from "node:assert/strict";
import { EventEmitter } from "node:events";
import test from "node:test";
import type { BrowserWindow } from "electron";
import { registerWindowChrome, windowChromeOptions } from "../src/window-chrome-main";

test("only macOS hides the title bar and positions the native window buttons", () => {
  assert.deepEqual(windowChromeOptions("darwin"), { titleBarStyle: "hidden", trafficLightPosition: { x: 16, y: 16 } });
  for (const platform of ["linux", "win32"] as const) assert.deepEqual(windowChromeOptions(platform), {});
});

function setup() {
  type Handler = (event: { senderFrame: object }) => boolean;
  const handlers = new Map<string, Handler>();
  const messages: [string, boolean][] = [];
  const view = Object.assign(new EventEmitter(), {
    mainFrame: {},
    isDestroyed: (): boolean => false,
    ipc: {
      handle: (channel: string, handler: Handler) => handlers.set(channel, handler),
      removeHandler: (channel: string) => handlers.delete(channel),
    },
    send(channel: string, value: boolean) {
      if (this.isDestroyed()) throw new TypeError("Object has been destroyed");
      messages.push([channel, value]);
    },
  });
  const window = Object.assign(new EventEmitter(), {
    webContents: view,
    isFullScreen: (): boolean => false,
    isDestroyed: (): boolean => false,
  });
  registerWindowChrome(window as unknown as BrowserWindow);
  return { window, view, handlers, messages };
}

test("the current main frame can read native fullscreen state and receives both transitions", () => {
  const { window, view, handlers, messages } = setup();
  const query = handlers.get("window:isFullScreen")!;
  assert.throws(() => query({ senderFrame: {} }), /main frame/);
  assert.equal(query({ senderFrame: view.mainFrame }), false);
  window.isFullScreen = () => true;
  assert.equal(query({ senderFrame: view.mainFrame }), true);
  window.emit("enter-full-screen");
  window.emit("leave-full-screen");
  assert.deepEqual(messages, [["window:fullScreen", true], ["window:fullScreen", false]]);
});

for (const target of ["window", "view"] as const) {
  test(`fullscreen transitions skip a destroyed ${target} before disposal runs`, () => {
    const chrome = setup();
    chrome[target].isDestroyed = () => true;
    const fix = "Guard registerWindowChrome send() with !window.isDestroyed() && !view.isDestroyed() before calling view.send().";
    for (const event of ["enter-full-screen", "leave-full-screen"]) {
      assert.doesNotThrow(() => chrome.window.emit(event), fix);
      assert.deepEqual(chrome.messages, [], fix);
    }
  });

  test(`fullscreen queries return false when the ${target} is destroyed before disposal runs`, () => {
    const chrome = setup();
    const query = chrome.handlers.get("window:isFullScreen")!;
    const request = { senderFrame: chrome.view.mainFrame };
    chrome[target].isDestroyed = () => true;
    const fix = "Return false from window:isFullScreen when the window or view is destroyed, before accessing its main frame or native fullscreen state.";
    Object.defineProperty(chrome.view, "mainFrame", { get: () => assert.fail(fix) });
    chrome.window.isFullScreen = () => assert.fail(fix);
    assert.equal(query(request), false, fix);
  });
}

test("closing the window or destroying its view removes the fullscreen handlers", () => {
  for (const event of ["closed", "destroyed"]) {
    const { window, view, handlers, messages } = setup();
    (event === "closed" ? window : view).emit(event);
    assert.equal(window.listenerCount("enter-full-screen"), 0);
    assert.equal(window.listenerCount("leave-full-screen"), 0);
    assert.equal(window.listenerCount("closed"), 0);
    assert.equal(view.listenerCount("destroyed"), 0);
    assert.equal(handlers.has("window:isFullScreen"), false);
    window.emit("enter-full-screen");
    assert.deepEqual(messages, []);
  }
});
