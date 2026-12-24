import "./dom";
import assert from "node:assert/strict";
import test from "node:test";
import { Terminal } from "@xterm/xterm";
import { appearance, createAppearance } from "../src/appearance";
import { defaultAppearance, parseAppearance, resolvedTheme, type AppearanceState } from "../src/appearance-api";
import { themedTerminal } from "../src/terminal-theme";
import { restoreAppearanceAfter } from "./appearance-fixture";

test("corrupt, missing and invalid preferences safely fall back to Auto with a dark island", () => {
  for (const raw of [null, "{", "42", "null", "[]", '{"preference":"light"}',
    '{"preference":"system","terminalSurface":"match-theme"}', '{"preference":"auto","terminalSurface":"light"}']) {
    assert.deepEqual(parseAppearance(raw), defaultAppearance);
  }
  const root = document.createElement("div");
  const store = createAppearance(root, { getItem: () => "{", setItem: () => assert.fail("Do not save on startup") });
  assert.equal(root.dataset.theme, "dark");
  assert.equal(root.dataset.terminalSurface, "dark-island");
  assert.ok(root.classList.contains("dark"));
  assert.equal(root.style.colorScheme, "dark");
  store.dispose();
});

test("Auto follows OS changes, pinning locks the theme and reload restores both preferences locally", () => {
  const root = document.createElement("div");
  const media = Object.assign(new EventTarget(), { matches: false });
  const change = (dark: boolean) => { media.matches = dark; media.dispatchEvent(new Event("change")); };
  const values = new Map<string, string>();
  const storage = { getItem: (key: string) => values.get(key) ?? null, setItem(key: string, value: string) { values.set(key, value); } };
  const store = createAppearance(root, storage, media as MediaQueryList);
  assert.equal(root.dataset.theme, "light");
  change(true);
  assert.equal(root.dataset.theme, "dark");
  assert.equal(values.size, 0);
  for (const preference of ["light", "dark"] as const) {
    store.update({ preference });
    change(false);
    change(true);
    assert.equal(root.style.colorScheme, preference);
    assert.equal(root.classList.contains("dark"), preference === "dark");
  }
  store.update({ preference: "auto", terminalSurface: "match-theme" });
  change(false);
  assert.equal(root.dataset.theme, "light");
  assert.deepEqual([...values.keys()], ["troupe.appearance.v1"]);
  assert.deepEqual(JSON.parse(values.get("troupe.appearance.v1")!), { preference: "auto", terminalSurface: "match-theme" });
  store.dispose();
  change(true);
  assert.equal(root.dataset.theme, "light");
  const restored = createAppearance(root, storage, media as MediaQueryList);
  assert.equal(root.dataset.theme, "dark");
  assert.equal(root.dataset.terminalSurface, "match-theme");
  restored.dispose();
});

test("desktop startup wins over old browser data and rejected changes never reach local storage", () => {
  const root = document.createElement("div");
  let current: AppearanceState | null = { ...defaultAppearance, systemTheme: "light" };
  let notify: (() => void) | undefined;
  const store = createAppearance(root, { getItem: () => JSON.stringify({ ...defaultAppearance, preference: "dark" }),
    setItem: () => assert.fail("Rejected change was persisted") }, undefined, {
    read: () => current, save: () => null, onChange(fn) { notify = fn; return () => { notify = undefined; }; },
  });
  assert.equal(root.dataset.theme, "light");
  store.update({ preference: "dark" });
  assert.equal(resolvedTheme(store.getState()), "light");
  const previous = store.getState();
  current = null;
  notify!();
  assert.equal(store.getState(), previous, "A rejected desktop read must leave the current appearance unchanged");
  current = { ...previous, systemTheme: "dark" };
  notify!();
  assert.equal(root.dataset.theme, "dark");
  store.dispose();
  assert.equal(notify, undefined);
});

test("desktop changes use only native notifications and preserve the current state on a rejected read", t => {
  const media = Object.assign(new EventTarget(), { matches: false });
  const root = document.createElement("div");
  let state: AppearanceState | null = { ...defaultAppearance, systemTheme: "light" };
  const read = t.mock.fn(() => state);
  let refresh: () => void;
  const store = createAppearance(root, window.localStorage, media as MediaQueryList, {
    read, save: () => null, onChange(listener) { refresh = listener; return () => {}; },
  });
  t.after(store.dispose);
  const previous = store.getState();
  media.matches = true;
  media.dispatchEvent(new Event("change"));
  assert.equal(read.mock.callCount(), 1, "Use only native notifications on desktop to avoid duplicate synchronous IPC");
  state = null;
  refresh!();
  assert.equal(store.getState(), previous, "A rejected desktop read must not fall back to the forced media theme");
  assert.equal(root.dataset.theme, "light");
  state = { ...defaultAppearance, systemTheme: "dark" };
  refresh!();
  assert.equal(read.mock.callCount(), 3);
  assert.equal(root.dataset.theme, "dark");
});

test("a live xterm picks up Match theme without losing its buffer and unsubscribes on disposal", async t => {
  restoreAppearanceAfter(t);
  const css = document.createElement("style");
  t.after(() => css.remove());
  css.textContent = `
    :root { --terminal-bg: #070707; --terminal-fg: #d4d4d4; }
    :root[data-theme="light"][data-terminal-surface="match-theme"] {
      --terminal-bg: #fafafa; --terminal-fg: #18181b; --terminal-black: #111111; --terminal-bright-blue: #1d4ed8;
    }`;
  document.head.append(css);
  appearance.update({ preference: "light", terminalSurface: "dark-island" });
  const term = themedTerminal(new Terminal());
  await new Promise<void>(resolve => term.write("ready", resolve));
  assert.equal(term.options.theme?.background, "#070707");
  appearance.update({ terminalSurface: "match-theme" });
  assert.equal(term.options.theme?.background, "#fafafa");
  assert.equal(term.options.theme?.brightBlue, "#1d4ed8");
  assert.equal(term.buffer.active.getLine(0)?.translateToString(true), "ready");
  appearance.update({ preference: "dark" });
  assert.equal(term.options.theme?.background, "#070707");
  assert.equal(term.options.theme?.brightBlue, undefined);
  term.dispose();
  appearance.update({ preference: "light" });
  assert.equal(term.options.theme?.background, "#070707");
});
