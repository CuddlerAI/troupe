import { click, fill } from "./dom";
import assert from "node:assert/strict";
import test, { type TestContext } from "node:test";
import { act } from "react";
import type { BrowserPreference, BrowserPreferenceApi, OpenResult } from "../src/browser-preference-api";
import { sessionScenario } from "./session-scenario";
import { pane } from "./terminal-scenario";

let preference: BrowserPreference = { mode: "external", externalBrowser: { kind: "system" } };
let present = true;
const chrome = { id: "chrome", name: "Google Chrome", shortName: "Chrome", path: "/Applications/Google Chrome.app" };
const failures = new Set<(result: OpenResult) => void>();
const opened: string[] = [];
const api: BrowserPreferenceApi = {
  read: () => preference,
  save(value) { preference = value; return true; },
  rescan: async () => ({
    installed: present ? [chrome] : [], systemName: "Safari",
    available: preference.externalBrowser.kind === "system" || present,
  }),
  checkPath: path => path === "/Applications/Preview.app",
  pickCustomApp: async () => "/Applications/Preview.app",
  openExternal: async url => {
    opened.push(url);
    return { ok: true, usedFallback: false };
  },
  onOpenFailure(listener) {
    failures.add(listener);
    return () => { failures.delete(listener); };
  },
};
Object.assign(window, { troupe: { browserPreference: api } });
const { button, openWorkspace, press } = require("./workspace-dom") as typeof import("./workspace-dom");

async function workspace(t: TestContext, task = sessionScenario()) {
  opened.length = 0;
  const { view } = await openWorkspace(t, task.control, undefined, "session:demo", {
    windowChrome: { platform: "darwin", isFullScreen: async () => false, onFullScreenChange: () => () => {} },
  });
  return view;
}

async function settings(view: Element) {
  await press(view, "Settings");
  const group = [...view.querySelectorAll(".settings-nav-group")].at(-1)!;
  assert.deepEqual([...group.querySelectorAll(".settings-nav-label")].map(el => el.textContent), ["Appearance", "Browser"]);
  await press(group, /^Browser/);
  const page = view.querySelector('[aria-label="Settings: Browser"]')!;
  const summary = () => group.querySelector(".active .settings-nav-right")!.textContent;
  const radio = (label: string) => page.querySelector<HTMLInputElement>('input[aria-label="' + label + '"]')!;
  await press(page, "Rescan");
  return { page, summary, radio };
}

async function command(view: Element, name: string) {
  await act(async () => {
    document.body.dispatchEvent(new window.KeyboardEvent("keydown", { key: "k", metaKey: true, bubbles: true, cancelable: true }));
  });
  const option = [...view.querySelectorAll<HTMLElement>('[role="option"]')].find(el => el.querySelector(".palette-option-name")?.textContent === name);
  assert.ok(option, "Offer " + name + " in the command palette");
  await click(option);
}

test("Browser settings separates mode from external choice and shows missing apps with reset and rescan", async t => {
  const view = await workspace(t);
  const { page, summary, radio } = await settings(view);
  assert.equal(summary(), "System");
  assert.match(page.textContent!, /Currently Safari/);
  assert.equal(page.querySelectorAll(".settings-surface-card").length, 2);
  await click(radio("Google Chrome"));
  assert.equal(summary(), "Chrome");
  await press(page, "Troupe split pane");
  assert.equal(summary(), "Split pane");
  assert.equal(button(page, "Troupe split pane").getAttribute("aria-pressed"), "true");
  assert.match(page.textContent!, /External fallback browser/);
  assert.ok(radio("Google Chrome").checked);
  await press(page, "Test link");
  assert.deepEqual(opened, ["https://example.com/"]);
  present = false;
  await press(page, "Rescan");
  assert.match(summary()!, /Missing/);
  assert.match(page.querySelector('[role="alert"]')!.textContent!, /system default/);
  assert.ok(radio("Google Chrome").checked);
  assert.match(page.textContent!, /Not found/);
  await click(radio("Custom application…"));
  await click(radio("Google Chrome"));
  assert.match(summary()!, /Missing/);
  assert.ok(!page.querySelector(".browser-editor"));
  present = true;
  await press(page, "Rescan");
  assert.equal(summary(), "Split pane");
  assert.ok(!page.querySelector('[role="alert"]'));
  present = false;
  await press(page, "Rescan");
  await press(page, "Reset to System default");
  assert.ok(radio("System default").checked);
  await press(page, "External browser");
  assert.equal(summary(), "System");
  present = true;
});

test("custom paths validate on blur and submit, and stale or canceled picks never save an invalid application", async t => {
  const view = await workspace(t);
  const { page, radio, summary } = await settings(view);
  await click(radio("Custom application…"));
  const input = page.querySelector<HTMLInputElement>('[aria-label="Custom browser path"]')!;
  await fill(input, "invalid");
  await act(async () => { input.focus(); input.blur(); });
  assert.match(page.querySelector(".field-error")!.textContent!, /absolute/);
  assert.equal(input.getAttribute("aria-describedby"), page.querySelector(".field-error")!.id);
  await fill(input, "/not/installed.app");
  await press(page, "Apply");
  assert.equal(input.getAttribute("aria-invalid"), "true");
  assert.equal(preference.externalBrowser.kind, "system");
  let resolve!: (value: string | null) => void;
  const pick = t.mock.method(api, "pickCustomApp", () => new Promise<string | null>(done => { resolve = done; }));
  await press(page, "Choose app…");
  await fill(input, "/new/typed.app");
  await act(async () => resolve("/old.app"));
  assert.equal(input.value, "/new/typed.app");
  await press(page, "Choose app…");
  await act(async () => resolve(null));
  assert.equal(input.value, "/new/typed.app");
  pick.mock.restore();
  await press(page, "Choose app…");
  assert.equal(input.value, "/Applications/Preview.app");
  assert.equal(preference.externalBrowser.kind, "system");
  await press(page, "Apply");
  assert.equal(summary(), "Preview");
  assert.ok(!page.querySelector(".field-error"));
  await click(radio("System default"));
  assert.equal(page.querySelector(".browser-editor"), null);
});

test("Browser commands switch from Chat, jump to Settings, and repair notices navigate back to Browser", async t => {
  const view = await workspace(t);
  await command(view, "Browser: Troupe split pane");
  assert.equal(preference.mode, "built-in");
  assert.ok(!view.querySelector(".settings-nav-list"));
  await command(view, "Settings: Browser");
  assert.ok(view.querySelector('[aria-label="Settings: Browser"]'));
  await command(view, "Browser: External browser");
  assert.equal(preference.mode, "external");
  await press(view, "Back to app");
  await act(async () => {
    for (const listener of failures) listener({ ok: true, usedFallback: true, missingBrowserName: "Dia" });
  });
  assert.match(view.querySelector(".toast-item")!.textContent!, /Dia.*system default/);
  await press(view, "Open Settings");
  assert.ok(view.querySelector('[aria-label="Settings: Browser"]'));
  assert.ok(!view.querySelector(".toast-item"));
});

async function dispatchLink(link: Element, type = "click", altKey = false) {
  const event = new window.MouseEvent(type, { bubbles: true, cancelable: true, altKey });
  await act(async () => { link.dispatchEvent(event); });
  assert.ok(event.defaultPrevented, "Claim the click once before preload sees it");
}

test("Session links in replies, prompts, reports and the Role Inspector replace the right split without double opening", async t => {
  const task = sessionScenario();
  task.start();
  const rd = { ...pane("pane:rd", "rd", "primary/t3"), role: { roleId: "role:rd", agent: "rd" } };
  task.arrange([rd], { kind: "leaf", paneId: rd.id });
  task.transcribe({ kind: "manager", text: "[**Review**](https://example.com/review)", options: [] },
    { kind: "roleReport", paneId: rd.id, text: "[Proof](https://example.com/proof)", fileIds: [] },
    { kind: "prompt", promptKind: "question", text: "[Docs](http://localhost:3000/docs)", options: [], action: { kind: "sendText" } });
  const view = await workspace(t, task);
  const address = () => view.querySelector<HTMLInputElement>(".browser-url-text")?.value;
  const reply = view.querySelector(".manager-reply a strong")!;
  await dispatchLink(reply);
  assert.equal(address(), undefined);
  await dispatchLink(reply, "click", true);
  assert.equal(address(), "https://example.com/review");
  assert.deepEqual(opened, ["https://example.com/review"]);
  await command(view, "Browser: Troupe split pane");
  const prompt = view.querySelector(".conversation-prompt a")!;
  await dispatchLink(prompt);
  assert.equal(address(), "http://localhost:3000/docs");
  await dispatchLink(reply, "click", true);
  assert.equal(address(), "http://localhost:3000/docs");
  await dispatchLink(view.querySelector(".conversation-card a")!);
  assert.equal(address(), "https://example.com/proof");
  await click(view.querySelector<HTMLElement>(".conversation-card .inline-mention")!);
  await press(view.querySelector(".right-split")!, "Handoff");
  await dispatchLink(view.querySelector(".right-split .markdown-content a")!);
  assert.equal(address(), "https://example.com/proof");
  assert.deepEqual(opened, ["https://example.com/review", "https://example.com/review"]);
  await command(view, "Browser: External browser");
});

test("the toolbar opens a safe local web address externally even before a tab is available", async t => {
  const task = sessionScenario();
  task.start();
  task.transcribe({ kind: "manager", text: "[Preview](http://localhost:3000/docs)", options: [] });
  const view = await workspace(t, task);
  await dispatchLink(view.querySelector(".manager-reply a")!, "click", true);
  await dispatchLink(view.querySelector('.browser-split [aria-label="Open in External Browser"]')!);
  assert.deepEqual(opened, ["http://localhost:3000/docs"]);
});

test("links in an expanded Markdown table keep the menu inside the dialog and reveal the split after selection", async t => {
  const task = sessionScenario();
  task.start();
  task.transcribe({ kind: "manager", text: "| Result |\n| --- |\n| [Build](https://example.org/build) |", options: [] });
  const view = await workspace(t, task);
  await click(view.querySelector<HTMLButtonElement>(".markdown-table-expand")!);
  const table = document.querySelector("dialog.markdown-table-dialog")!;
  await dispatchLink(table.querySelector("a")!, "contextmenu");
  await press(table, "Open in Troupe split pane");
  assert.ok(!document.querySelector("dialog.markdown-table-dialog"));
  assert.equal(view.querySelector<HTMLInputElement>(".browser-url-text")?.value, "https://example.org/build");
  assert.deepEqual(opened, []);
});

test("Markdown menus support explicit targets, mail handlers and clipboard without mutating the preference", async t => {
  const task = sessionScenario();
  task.start();
  task.transcribe({ kind: "manager", text: "[A](https://example.org/a) [B](mailto:me@example.org)", options: [] });
  const view = await workspace(t, task);
  const { radio } = await settings(view);
  await click(radio("Google Chrome"));
  await press(view, "Back to app");
  const previous = Object.getOwnPropertyDescriptor(navigator, "clipboard");
  const copied: string[] = [];
  Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText: async (text: string) => copied.push(text) } });
  t.after(() => {
    if (previous) Object.defineProperty(navigator, "clipboard", previous);
    else Reflect.deleteProperty(navigator, "clipboard");
  });
  const [web, mail] = view.querySelectorAll(".manager-reply a");
  const menu = () => document.querySelector('[role="menu"][aria-label="Link actions"]')!;
  await dispatchLink(web, "contextmenu");
  assert.deepEqual([...menu().querySelectorAll("button")].map(el => el.textContent),
    ["Open in Troupe split pane", "Open in Google Chrome", "Copy link address"]);
  await press(menu(), "Copy link address");
  assert.deepEqual(copied, ["https://example.org/a"]);
  await dispatchLink(web, "contextmenu");
  await press(menu(), "Open in Troupe split pane");
  assert.ok(view.querySelector(".browser-split"));
  await dispatchLink(web, "contextmenu");
  await press(menu(), "Open in Google Chrome");
  await dispatchLink(mail, "contextmenu");
  assert.deepEqual([...menu().querySelectorAll("button")].map(el => el.textContent), ["Open in System default", "Copy link address"]);
  await press(menu(), "Open in System default");
  assert.deepEqual(opened, ["https://example.org/a", "mailto:me@example.org"]);
  assert.deepEqual(preference, { mode: "external", externalBrowser: { kind: "detected", id: "chrome" } });
});
