import assert from "node:assert/strict";
import { join, resolve } from "node:path";
import test from "node:test";
import { applyAppIcon } from "../src/app-icon-main";

const root = resolve(__dirname, "../..");
const icon = join(root, "assets/icon.png");

function application(isPackaged: boolean, path = root) {
  const calls: string[] = [];
  return { isPackaged, getAppPath: () => path, dock: { setIcon: (file: string) => calls.push(file) }, calls };
}

test("only a development Mac overrides the Dock icon and neither Mac sets a window icon", () => {
  for (const isPackaged of [false, true]) {
    const app = application(isPackaged);
    assert.deepEqual(applyAppIcon(app, "darwin"), {});
    assert.deepEqual(app.calls, isPackaged ? [] : [icon]);
  }
});

test("a missing Dock or a rejected Dock image does not prevent opening the window", () => {
  const app = application(false);
  assert.deepEqual(applyAppIcon({ ...app, dock: undefined }, "darwin"), {});
  app.dock.setIcon = () => { throw Error("Invalid image"); };
  assert.deepEqual(applyAppIcon(app, "darwin"), {});
});

test("Linux and Windows use the PNG for BrowserWindow without calling the Dock", () => {
  for (const platform of ["linux", "win32"] as const) {
    for (const isPackaged of [false, true]) {
      const app = application(isPackaged);
      assert.deepEqual(applyAppIcon(app, platform), { icon });
      assert.deepEqual(app.calls, []);
    }
  }
});

test("a missing PNG leaves both the Dock and BrowserWindow unchanged", () => {
  const app = application(false, join(root, "dist"));
  for (const platform of ["darwin", "linux", "win32"] as const) {
    assert.deepEqual(applyAppIcon(app, platform), {});
  }
  assert.deepEqual(app.calls, []);
});
