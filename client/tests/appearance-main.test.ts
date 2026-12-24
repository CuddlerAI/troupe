import assert from "node:assert/strict";
import { EventEmitter } from "node:events";
import { linkSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, rmdirSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import test, { type TestContext } from "node:test";
import { prepareAppearance } from "../src/appearance-main";
import { defaultAppearance, type AppearanceState } from "../src/appearance-api";

function desktop(t: TestContext, raw?: string) {
  const directory = mkdtempSync(join(__dirname, "appearance-"));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  const path = join(directory, "appearance.json");
  if (raw !== undefined) writeFileSync(path, raw);
  const native = Object.assign(new EventEmitter(), { themeSource: "system" as const, shouldUseDarkColors: false });
  const view = Object.assign(new EventEmitter(), {
    mainFrame: {}, ipc: new EventEmitter(), isDestroyed: () => false, send: t.mock.fn(),
  });
  const window = Object.assign(new EventEmitter(), { webContents: view, isDestroyed: () => false, setBackgroundColor: t.mock.fn() });
  const init = (mac?: Parameters<typeof prepareAppearance>[2]) => {
    const prepared = prepareAppearance(directory, native, mac);
    prepared.register(window);
    return prepared.backgroundColor;
  };
  function call(action: "read" | "save", input?: unknown, senderFrame = view.mainFrame) {
    const event: { senderFrame: object; returnValue?: AppearanceState | null } = { senderFrame };
    view.ipc.emit("appearance:" + action, event, input);
    return event.returnValue;
  }
  return { init, path, native, view, window, call };
}

test("desktop applies saved theme before window creation and persists Auto for the next window", t => {
  const { init, native, window, view, call, path } = desktop(t, JSON.stringify({ ...defaultAppearance, preference: "dark" }));
  assert.equal(init(), "#111111");
  assert.equal(native.themeSource, "dark");
  const next = { preference: "auto", terminalSurface: "match-theme" };
  assert.deepEqual(call("save", next), { ...next, systemTheme: "light" });
  assert.deepEqual(JSON.parse(readFileSync(path, "utf8")), next);
  assert.equal(native.themeSource, "system");
  assert.deepEqual(window.setBackgroundColor.mock.calls.at(-1)?.arguments, ["#f4f4f5"]);
  native.shouldUseDarkColors = true;
  native.emit("updated");
  assert.deepEqual(window.setBackgroundColor.mock.calls.at(-1)?.arguments, ["#111111"]);
  assert.deepEqual(view.send.mock.calls.at(-1)?.arguments, ["appearance:changed"]);
  assert.equal(call("read")?.systemTheme, "dark");
  window.emit("closed");
  assert.equal(native.listenerCount("updated"), 0);
  assert.equal(call("read"), undefined);
  native.shouldUseDarkColors = false;
  assert.equal(init(), "#f4f4f5");
  assert.deepEqual(call("read"), { ...next, systemTheme: "light" });
  call("save", { ...next, preference: "light" });
  native.shouldUseDarkColors = true;
  native.emit("updated");
  assert.equal(native.themeSource, "light");
  assert.deepEqual(window.setBackgroundColor.mock.calls.at(-1)?.arguments, ["#f4f4f5"]);
});

test("desktop creates the missing settings directory before saving appearance", t => {
  const { init, path, call } = desktop(t);
  rmdirSync(dirname(path));
  init();
  assert.equal(call("save", defaultAppearance)?.preference, "auto");
  assert.deepEqual(JSON.parse(readFileSync(path, "utf8")), defaultAppearance);
});

test("desktop atomically replaces the previous appearance file", t => {
  const light = { ...defaultAppearance, preference: "light" };
  const { init, path, call } = desktop(t, JSON.stringify(light));
  const directory = dirname(path);
  init();
  const original = join(directory, "original");
  linkSync(path, original);
  assert.equal(call("save", defaultAppearance)?.preference, "auto");
  assert.deepEqual(JSON.parse(readFileSync(original, "utf8")), light, "Replace appearance.json by rename instead of truncating the old file");
  assert.deepEqual(JSON.parse(readFileSync(path, "utf8")), defaultAppearance);
  assert.deepEqual(readdirSync(directory).sort(), ["appearance.json", "original"]);
});

test("malformed files, bad frames, invalid values and failed writes leave the native theme untouched", t => {
  const { init, native, window, view, call, path } = desktop(t, "{");
  assert.equal(init(), "#f4f4f5");
  assert.deepEqual(call("read"), { ...defaultAppearance, systemTheme: "light" });
  const dark = { ...defaultAppearance, preference: "dark" };
  assert.equal(call("read", undefined, {}), null);
  assert.equal(call("save", dark, {}), null);
  assert.equal(call("save", { ...dark, terminalSurface: "bad" }), null);
  assert.equal(readFileSync(path, "utf8"), "{");
  rmSync(path);
  mkdirSync(path);
  assert.equal(call("save", dark), null);
  assert.deepEqual(readdirSync(dirname(path)), ["appearance.json"], "Remove the temporary file after a failed rename");
  assert.equal(call("read")?.preference, "auto");
  assert.equal(native.themeSource, "system");
  assert.equal(view.send.mock.callCount(), 0);
  assert.equal(window.setBackgroundColor.mock.callCount(), 0);
  view.emit("destroyed");
  native.emit("updated");
  assert.equal(native.listenerCount("updated"), 0);
  assert.equal(view.ipc.listenerCount("appearance:save"), 0);
});

test("macOS notifications update the Auto preview independently from a pinned app theme", t => {
  const { init, window, call } = desktop(t, JSON.stringify({ ...defaultAppearance, preference: "light" }));
  let changed: () => void;
  let os = "Dark";
  const unsubscribe = t.mock.fn();
  assert.equal(init({
    getUserDefault: () => os,
    subscribeNotification(name: string, listener: () => void) {
      assert.equal(name, "AppleInterfaceThemeChangedNotification");
      changed = listener;
      return 7;
    },
    unsubscribeNotification: unsubscribe,
  }), "#f4f4f5");
  assert.equal(call("read")?.systemTheme, "dark");
  os = "";
  changed!();
  assert.equal(call("read")?.systemTheme, "light");
  assert.deepEqual(window.setBackgroundColor.mock.calls.at(-1)?.arguments, ["#f4f4f5"]);
  window.emit("closed");
  assert.deepEqual(unsubscribe.mock.calls[0].arguments, [7]);
});
