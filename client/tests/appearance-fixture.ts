import type { TestContext } from "node:test";
import { appearance } from "../src/appearance";

export function restoreAppearanceAfter(t: TestContext) {
  const { preference, terminalSurface } = appearance.getState();
  const key = "troupe.appearance.v1";
  const saved = window.localStorage.getItem(key);
  t.after(() => {
    appearance.update({ preference, terminalSurface });
    if (saved === null) window.localStorage.removeItem(key);
    else window.localStorage.setItem(key, saved);
  });
}
