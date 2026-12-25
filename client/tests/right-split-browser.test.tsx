import { fill } from "./dom";
import assert from "node:assert/strict";
import test, { type TestContext } from "node:test";
import { createRoot } from "react-dom/client";
import { BrowserSplitPane } from "../src/browser-split-pane";
import type { BrowserTabState } from "../src/browser-api";
import { createBrowserFixture } from "./browser-fixture";
import type { BrowserSplitTarget } from "../src/workspace-sidebar";
import { pane } from "./terminal-scenario";
import { sessionScenario } from "./session-scenario";
import { button, openWorkspace, press } from "./workspace-dom";
import { act } from "react";

test("open PR CI badges appear only for live checks in Delivery PRs", async t => {
  const scenario = sessionScenario();
  scenario.start();
  const rd = { ...pane("pane:rd", "rd", "primary/rd"), role: { roleId: "role:rd", agent: "rd" } };
  scenario.arrange([rd], { kind: "leaf", paneId: rd.id });
  scenario.updateWorktree({ deliveryBranches: [
    { branch: "rd/a", prUrl: "https://github.com/org/repo/pull/1", state: "open", ciStatus: "running" },
    { branch: "rd/b", prUrl: "https://github.com/org/repo/pull/2", state: "open", ciStatus: "failed" },
    { branch: "rd/c", prUrl: "https://github.com/org/repo/pull/3", state: "open", ciStatus: "passed" },
    { branch: "rd/d", prUrl: "https://github.com/org/repo/pull/4", state: "merged", ciStatus: "running" },
    { branch: "rd/e", prUrl: "https://github.com/org/repo/pull/5", state: "closed", ciStatus: "failed" },
  ] });
  const { view } = await openWorkspace(t, scenario.control, undefined, "session:demo");
  await press(view, "Show right sidebar");
  await press(view.querySelector('[aria-label="Inspector tabs"]')!, "Handoff");
  const rows = view.querySelectorAll(".right-sidebar-panel .tier-row");
  assert.equal(rows.length, 5);
  assert.equal(rows[0].querySelector(".badge-blue")?.textContent, "CI running");
  assert.equal(rows[1].querySelector(".badge-red")?.textContent, "CI failed");
  assert.equal(rows[2].querySelector(".badge-green")?.textContent, "CI passed");
  assert.doesNotMatch(rows[3].textContent! + rows[4].textContent, /CI/);
});

test("Roles restores its grid page and focus, and the sidebar restores the active Browser tab", async t => {
  const scenario = sessionScenario();
  scenario.start();
  const panes = Array.from({ length: 5 }, (_, i) => ({
    ...pane("pane:" + i, "engineer-" + i, null), role: { roleId: "role:rd", agent: "engineer-" + i },
  }));
  scenario.arrange(panes, { kind: "leaf", paneId: panes[0].id });
  scenario.updateWorktree({ deliveryBranches: [{ branch: "feature/test", prUrl: "https://github.com/org/repo/pull/2", state: "open" }] });
  const { view } = await openWorkspace(t, scenario.control, undefined, "session:demo");
  await press(view, "Toggle Workspace team");
  const group = view.querySelector<HTMLButtonElement>(".tree-role-row")!;
  await act(async () => group.click());
  const grid = () => view.querySelector<HTMLElement>('[aria-label="RD frontend Terminals Grid"]')!;
  assert.equal(grid().querySelectorAll(".mosaic-tile").length, 4);
  assert.match(grid().textContent!, /Current \/ Live/);
  assert.ok(button(grid(), "Previous").disabled);
  await press(grid(), "Next");
  assert.match(grid().textContent!, /Page 2 of 2/);
  assert.equal(grid().querySelectorAll(".mosaic-tile").length, 1);
  assert.ok(button(grid(), "Next").disabled);
  await press(grid(), "Previous");
  assert.equal(grid().querySelectorAll(".mosaic-tile").length, 4);
  await press(grid(), "Next");
  await press(view.querySelector('[role="tablist"][aria-label="Right sidebar tabs"]')!, "Browser");
  const browser = view.querySelector(".browser-split")!;
  assert.equal(browser.querySelectorAll(".view-subbar, .browser-linked-pages").length, 0);
  assert.deepEqual([...browser.children].slice(0, 2).map(el => el.className), ["browser-tabbar", "browser-toolbar"]);
  for (const label of ["Open in External Browser", "Toggle DevTools", "Clear browser session"]) {
    const action = browser.querySelector(`.browser-toolbar [aria-label="${label}"]`)!;
    assert.equal(action.getAttribute("title"), label);
    assert.ok(action.querySelector("svg"));
  }
  assert.ok(browser.contains(document.activeElement));
  await press(view.querySelector('[role="tablist"][aria-label="Right sidebar tabs"]')!, "Roles");
  assert.ok(grid().contains(document.activeElement));
  assert.match(grid().textContent!, /Page 2 of 2/);
  await press(view.querySelector('[role="tablist"][aria-label="Right sidebar tabs"]')!, "Browser");
  await press(view, "Hide right sidebar");
  assert.equal(view.querySelectorAll(".right-sidebar").length, 0);
  await press(view, "Show right sidebar");
  assert.ok(view.querySelector(".browser-split"));
});

const url = "https://reports.example.org/results";

async function browserFixture(t: TestContext, targetUrl = url, openError?: Error, existingUrl?: string) {
  const scope = "control-a";
  const target: BrowserSplitTarget = { kind: "browser", url: targetUrl, title: "Latest results" };
  const view = document.body.appendChild(document.createElement("div"));
  const root = createRoot(view);
  const { calls, bridge, publish, focusAddress, otherScope } = createBrowserFixture({ scope, existingUrl, openError: openError?.message });
  const remembered: { tabId: string; url: string }[] = [];
  const previous = window.troupe;
  Object.assign(window, { troupe: { browser: bridge } });
  t.after(() => {
    act(() => root.unmount());
    Object.assign(window, { troupe: previous });
    view.remove();
  });
  async function render(count = 0, dragging = false, nextTarget = target) {
    await act(async () => root.render(<BrowserSplitPane
      scope={scope} overlayCount={count} isDraggingSplit={dragging} target={nextTarget}
      onActiveTab={(tabId, url) => remembered.push({ tabId, url })} onSelectTarget={() => {}} />));
  }
  const input = () => view.querySelector<HTMLInputElement>('input[aria-label="Address"]')!;
  async function edit(value: string) {
    await act(async () => {
      Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value")!.set!.call(input(), value);
      input().dispatchEvent(new window.Event("input", { bubbles: true }));
    });
  }
  async function submit() {
    await act(async () => input().form!.dispatchEvent(new window.Event("submit", { cancelable: true, bubbles: true })));
  }
  return { view, calls, bridge, render, remembered, scope, input, edit, submit, target,
    publish: (patch: Partial<BrowserTabState>) => act(() => publish(patch)),
    otherScope: () => act(otherScope), focusAddress: () => act(focusAddress),
    close: () => act(() => root.render(null)) };
}

test("Nested overlays and dragging hide the native page, then send its latest CSS bounds", async t => {
  const { view, calls, render, scope } = await browserFixture(t);
  await render();
  assert.ok(calls.some(call => call[0] === "openUrl" && call[1] === scope && call[2] === url));
  let rect = new window.DOMRect(300.7, 105.2, 344.4, 411.5);
  view.querySelector<HTMLElement>(".browser-viewport-host")!.getBoundingClientRect = () => rect;
  const frame = () => new Promise<void>(resolve => window.requestAnimationFrame(() => resolve()));
  window.dispatchEvent(new window.Event("resize"));
  await frame();
  assert.deepEqual(calls.slice(-2), [["setBounds", scope, { x: 300.7, y: 105.2, width: 344.4, height: 411.5 }], ["setVisible", scope, true]]);
  await render(2);
  assert.deepEqual(calls.at(-1), ["setVisible", scope, false]);
  await render(1);
  await render(0, true);
  rect = new window.DOMRect(420.1, 90.8, 330.9, 480.1);
  await frame();
  assert.deepEqual(calls.at(-1), ["setVisible", scope, false]);
  await render();
  await frame();
  assert.deepEqual(calls.slice(-2), [["setBounds", scope, { x: 420.1, y: 90.8, width: 330.9, height: 480.1 }], ["setVisible", scope, true]]);
});

test("Address submission opens local pages in a blank tab, ignores invalid input and Escape restores the current URL", async t => {
  const { view, calls, input, render, edit, submit, scope, otherScope } = await browserFixture(t, "");
  await render();
  assert.ok(calls.some(call => call[0] === "createTab" && call[1] === scope));
  assert.equal(input().value, "");
  await edit("localhost:4567/callback");
  await submit();
  const local = "http://localhost:4567/callback";
  assert.deepEqual(calls.filter(call => call[0] === "navigate"), [["navigate", scope, "tab-1", local]]);
  assert.equal(input().value, local);
  await edit("javascript:alert(1)");
  await submit();
  assert.match(view.querySelector('[role="alert"]')!.textContent!, /valid HTTP or HTTPS address/);
  assert.equal(calls.filter(call => call[0] === "navigate").length, 1);
  await act(async () => input().dispatchEvent(new window.KeyboardEvent("keydown", { key: "Escape", bubbles: true })));
  assert.equal(input().value, local);
  assert.equal(view.querySelectorAll('[role="alert"]').length, 0);
  await otherScope();
  assert.equal(input().value, local);
});

test("Closing the panel hides the native page and reopening restores its navigated tab without opening another URL", async t => {
  const { calls, remembered, input, render, publish, close, scope, target } = await browserFixture(t);
  await render();
  await publish({ url: url + "/history" });
  assert.deepEqual(remembered, [{ tabId: "tab-1", url }, { tabId: "tab-1", url: url + "/history" }]);
  await close();
  assert.deepEqual(calls.at(-1), ["setVisible", scope, false]);
  await render(0, false, { ...target, ...remembered.at(-1)! });
  assert.equal(input().value, url + "/history");
  assert.equal(calls.filter(c => ["openUrl", "createTab", "navigate", "closeTab"].includes(String(c[0]))).length, 1);
});

test("closing the last tab during a target change still creates and focuses one blank tab", async t => {
  const { render, target, scope, bridge, calls, view, input } = await browserFixture(t);
  await render();
  const read = bridge.getSnapshot;
  t.mock.method(bridge, "getSnapshot", async () => {
    const snapshot = await read(scope);
    await bridge.closeTab(scope, "tab-1");
    return snapshot;
  }, { times: 1 });
  await render(0, false, { ...target, tabId: "tab-1" });
  assert.deepEqual(calls.filter(call => call[0] === "createTab"), [["createTab", scope]]);
  const tabs = browserTabs(view);
  assert.equal(tabs.querySelectorAll('[role="tab"]').length, 1);
  assert.equal(button(tabs, "New Tab").getAttribute("aria-selected"), "true");
  assert.equal(input().value, "");
  assert.equal(document.activeElement, input());
});

test("card targets compare normalized source URLs and open only missing canonical links", async t => {
  const { render, target, scope, bridge, calls, input, publish } = await browserFixture(t);
  await render();
  const redirected = url + "/summary";
  await publish({ url: redirected, sourceUrl: url });
  const primary = { kind: "ticket" as const, provider: "tracker", externalId: "42", label: "Ticket", url: "HTTPS://TRACKER.example.org:443" };
  const relatedLinks = [primary, { ...primary, label: "Report", url: "HTTPS://REPORTS.example.org:443/results" },
    { ...primary, url: "file:///invalid" }];
  const card = { ...target, url: primary.url, linkLabel: primary.label, relatedLinks, keepRelatedTab: true };
  const start = calls.length;
  await render(0, false, card);
  assert.deepEqual(calls.slice(start).filter(call => call[0] === "openUrl"), [
    ["openUrl", scope, "https://tracker.example.org/", { activate: false, lazy: true, title: "Ticket" }],
  ], "Keep the redirected report active and stage the missing ticket with a normalized URL.");
  assert.equal(input().value, redirected);

  const reads = t.mock.method(bridge, "getSnapshot");
  const beforeRepeat = calls.length;
  await render(0, false, { ...card });
  assert.equal(reads.mock.callCount(), 1, "Use the initial snapshot when all related links already exist.");
  assert.equal(calls.slice(beforeRepeat).filter(call => call[0] === "activateTab" || call[0] === "openUrl").length, 0);
  assert.equal(input().value, redirected);
  const clicked = { ...card, keepRelatedTab: false };
  await render(0, false, clicked);
  assert.equal(input().value, "https://tracker.example.org/",
    "An explicit link must activate its own tab even when the related list includes the normalized target");
});

test("Failure, retry and toolbar commands address the active tab in the current scope", async t => {
  const { view, calls, render, publish, scope } = await browserFixture(t);
  await render();
  await publish({ status: "failed", reason: "The connection was refused." });
  assert.match(view.textContent!, /connection was refused/);
  await press(view, "Open in External Browser");
  await press(view, "Retry");
  await publish({ status: "ready", canGoBack: true, canGoForward: false });
  assert.equal(button(view, "Forward").disabled, true);
  await press(view, "Back");
  await press(view, "Reload");
  await press(view, "Clear browser session");
  assert.deepEqual(calls.filter(c => ["openExternal", "reload", "back", "clearSession"].includes(String(c[0]))), [
    ["openExternal", scope, "tab-1"], ["reload", scope, "tab-1"], ["back", scope, "tab-1"],
    ["reload", scope, "tab-1"], ["clearSession", scope],
  ]);
});

test("An unavailable bridge preserves a labeled external link to the original page", async t => {
  const { view, render } = await browserFixture(t, url, Error("Bridge unavailable"));
  await render();
  assert.match(view.querySelector('[role="alert"]')!.textContent!, /could not open this tab/);
  assert.equal(view.querySelector<HTMLAnchorElement>('a[data-external-link="true"]')?.href, url);
});

test("a full browser keeps the existing tab usable when a work item requests another page", async t => {
  const { view, calls, render, scope, input, edit, submit } =
    await browserFixture(t, url, Error("Close a browser tab before opening another (limit 16)."), "https://example.org/manual");
  await render();
  assert.match(view.querySelector('[role="alert"]')!.textContent!, /16 open tabs/);
  assert.equal(input().value, "https://example.org/manual");
  await edit("example.org/next");
  await submit();
  assert.ok(calls.some(c => c[0] === "navigate" && c[1] === scope && c[2] === "tab-1" && c[3] === "https://example.org/next"));
});

test("an invalid work item URL leaves the current page active and displays an inline error", async t => {
  const currentUrl = "http://localhost:8000/preview";
  const { view, calls, render, input } = await browserFixture(t, "file:///invalid", undefined, currentUrl);
  await render();
  assert.match(view.querySelector('[role="alert"]')!.textContent!, /valid HTTP or HTTPS address/);
  assert.equal(input().value, currentUrl);
  assert.equal(calls.filter(c => ["openUrl", "createTab", "navigate"].includes(String(c[0]))).length, 0);
});

function browserTabs(view: Element) {
  const tabs = view.querySelector('[role="tablist"][aria-label="Browser tabs"]');
  assert.ok(tabs, "Render the native browser tabs as their own tablist.");
  return tabs;
}

async function keydown(element: HTMLElement, key: string, modifiers: KeyboardEventInit = {}) {
  const event = new window.KeyboardEvent("keydown", { key, bubbles: true, cancelable: true, ...modifiers });
  await act(async () => { element.dispatchEvent(event); });
  return event;
}

test("browser tab titles follow the page, arrows activate tabs and closing a background tab keeps the active page", async t => {
  const { calls, view, render, input, edit, submit, publish, scope } = await browserFixture(t);
  await render();
  const tabs = browserTabs(view);
  const initial = button(tabs, "reports.example.org");
  assert.equal(initial.getAttribute("aria-selected"), "true");
  await publish({ isLoading: true, status: "loading" });
  assert.equal(initial.getAttribute("aria-busy"), "true");
  await publish({ isLoading: false, status: "ready", title: "Results" });
  assert.equal(button(tabs, "Results"), initial);
  assert.notEqual(initial.getAttribute("aria-busy"), "true");

  await press(view, "New tab");
  assert.equal(button(tabs, "New Tab").getAttribute("aria-selected"), "true");
  assert.equal(input().value, "");
  assert.equal(document.activeElement, input(), "Focus the address field when a blank tab is created.");
  await edit("linear.app/workspace");
  await submit();
  const second = button(tabs, "linear.app");
  await keydown(second, "ArrowLeft");
  assert.equal(initial.getAttribute("aria-selected"), "true");
  assert.equal(document.activeElement, initial);
  assert.equal(input().value, url);
  await keydown(initial, "ArrowRight");
  assert.equal(second.getAttribute("aria-selected"), "true");
  assert.equal(document.activeElement, second);

  await press(view, "Close tab Results");
  assert.equal(tabs.querySelectorAll('[role="tab"]').length, 1);
  assert.equal(second.getAttribute("aria-selected"), "true");
  assert.deepEqual(calls.filter(call => ["openUrl", "createTab", "navigate", "activateTab", "closeTab"].includes(String(call[0]))), [
    ["openUrl", scope, url], ["createTab", scope], ["navigate", scope, "tab-2", "https://linear.app/workspace"],
    ["activateTab", scope, "tab-1"], ["activateTab", scope, "tab-2"], ["closeTab", scope, "tab-1"],
  ], "Update the active tab once per action without reopening links or activating a tab being closed.");

  await press(view, "Close tab linear.app");
  assert.equal(tabs.querySelectorAll('[role="tab"]').length, 1);
  assert.equal(button(tabs, "New Tab").getAttribute("aria-selected"), "true");
  assert.equal(document.activeElement, input(), "Closing the final tab should focus a fresh blank tab.");
  assert.equal(input().value, "");
  assert.equal(calls.filter(call => call[0] === "createTab").length, 2);
});

test("the new tab button explains the sixteen-tab limit and becomes available when a tab closes", async t => {
  const { calls, view, render } = await browserFixture(t);
  await render();
  const add = button(view, "New tab");
  for (let i = 1; i < 16; i++) await press(view, "New tab");
  assert.equal(browserTabs(view).querySelectorAll('[role="tab"]').length, 16);
  assert.ok(add.disabled);
  assert.match(add.title, /16/);
  await act(async () => add.click());
  assert.equal(calls.filter(call => call[0] === "createTab").length, 15);
  await press(view, "Close tab reports.example.org");
  assert.equal(add.disabled, false);
});

test("both panel shortcuts and the native page shortcut select the address, without capturing shortcuts outside the panel", async t => {
  const { view, input, render, focusAddress } = await browserFixture(t);
  await render();
  const toolbarControl = button(view, "Reload");
  for (const modifiers of [{ metaKey: true }, { ctrlKey: true }]) {
    toolbarControl.focus();
    const handled = await keydown(toolbarControl, "l", modifiers);
    assert.ok(handled.defaultPrevented, "Consume the address shortcut when a browser control has focus.");
    assert.equal(document.activeElement, input());
    assert.equal(input().selectionStart, 0);
    assert.equal(input().selectionEnd, input().value.length);
    input().setSelectionRange(1, 2);
  }
  toolbarControl.focus();
  await focusAddress();
  assert.equal(document.activeElement, input());
  assert.equal(input().selectionStart, 0);
  assert.equal(input().selectionEnd, input().value.length);
  const outside = document.body.appendChild(document.createElement("button"));
  try {
    outside.focus();
    assert.equal((await keydown(outside, "l", { ctrlKey: true })).defaultPrevented, false);
    assert.equal(document.activeElement, outside);
  } finally {
    outside.remove();
  }
});

test("loading toggles Stop and Reload, and DevTools follows the loaded active tab", async t => {
  const { view, render, edit, input, submit, publish, calls, scope } = await browserFixture(t, "");
  await render();
  const devTools = button(view, "Toggle DevTools");
  assert.ok(devTools.disabled);
  await edit("example.org");
  await submit();
  assert.equal(input().value, "https://example.org/");
  assert.equal(devTools.disabled, false);
  assert.equal(devTools.getAttribute("aria-pressed"), "false");
  await press(view, "Toggle DevTools");
  assert.equal(devTools.getAttribute("aria-pressed"), "true");
  await press(view, "Toggle DevTools");
  assert.equal(devTools.getAttribute("aria-pressed"), "false");
  await publish({ status: "ready", isLoading: true });
  assert.equal(view.querySelectorAll('button[aria-label="Reload"]').length, 0);
  await press(view, "Stop loading");
  await publish({ status: "ready", isLoading: false });
  assert.equal(view.querySelectorAll('button[aria-label="Stop loading"]').length, 0);
  await press(view, "Reload");
  assert.deepEqual(calls.filter(call => ["stop", "reload", "toggleDevTools"].includes(String(call[0]))), [
    ["toggleDevTools", scope, "tab-1"], ["toggleDevTools", scope, "tab-1"], ["stop", scope, "tab-1"], ["reload", scope, "tab-1"],
  ]);
});

async function workspaceBrowser(t: TestContext) {
  const scenario = sessionScenario();
  scenario.start();
  const fake = createBrowserFixture({ existingUrl: url });
  const previous = window.troupe;
  Object.assign(window, { troupe: { browser: fake.bridge } });
  t.after(() => { window.troupe = previous; });
  const { view, client } = await openWorkspace(t, scenario.control, undefined, "session:demo");
  await press(view, "Show right sidebar");
  await press(view.querySelector(".right-sidebar-bar")!, "Browser");
  const panel = view.querySelector(".browser-split")!;
  const address = panel.querySelector<HTMLInputElement>(".browser-url-text")!;
  panel.querySelector<HTMLElement>(".browser-viewport-host")!.getBoundingClientRect = () => new window.DOMRect(400, 112, 360, 420);
  await act(async () => fake.bridge.openUrl(client.scope, url));
  const input = () => panel.querySelector<HTMLInputElement>('[data-find-bar] [placeholder="Find in page"]');
  return { fake, client, view, panel, address, input };
}

test("guest Find moves into a separate browser row, ignores stale results and stops on overlay and tab changes", async t => {
  const { fake, client, view, panel, input } = await workspaceBrowser(t);
  await act(async () => fake.findShortcut("open"));
  assert.ok(input());
  assert.equal(document.activeElement, input());
  const row = panel.querySelector(".browser-toolbar")!.nextElementSibling!;
  assert.ok(row.contains(input()));
  assert.ok(row.nextElementSibling?.classList.contains("browser-viewport-host"));
  await fill(input()!, "one");
  await fill(input()!, "two");
  assert.deepEqual(fake.calls.filter(call => call[0] === "find").at(-1), [
    "find", client.scope, "tab-1", "two", { matchCase: false, forward: true, findNext: true },
  ]);
  await act(async () => {
    fake.findResult({});
    fake.findResult({ tabId: "other", matches: 10 });
    fake.findResult({ scope: "other", matches: 20 });
    fake.findResult({ requestId: 1, matches: 30 });
  });
  assert.equal(row.querySelector('[role="status"]')?.textContent, "1 of 2 matches");
  await act(async () => fake.findShortcut("previous"));
  assert.deepEqual(fake.calls.filter(call => call[0] === "find").at(-1)?.[4], { forward: false, matchCase: false, findNext: false });
  await keydown(input()!, "/", { ctrlKey: true });
  const trigger = input();
  assert.ok(trigger?.isConnected);
  const stops = () => fake.calls.filter(call => call[0] === "stopFind");
  assert.deepEqual(stops(), [["stopFind", client.scope, "tab-1"]]);
  await keydown(view.querySelector("dialog[open]")!, "Escape");
  assert.equal(document.activeElement, trigger);
  assert.equal(input()?.value, "two");
  await act(async () => { await new Promise(resolve => window.requestAnimationFrame(resolve)); });
  assert.equal(fake.calls.filter(call => call[0] === "find").at(-1)?.[3], "two");
  await act(async () => fake.findResult({ matches: 4 }));
  assert.equal(row.querySelector('[role="status"]')?.textContent, "1 of 4 matches");
  await fill(input()!, "again");
  await press(panel, "New tab");
  assert.equal(input(), null);
  assert.equal(stops().length, 2);
});

test("Find restores the guest, address or toolbar that opened it and respects guest Escape", async t => {
  const { fake, client, panel, address, input } = await workspaceBrowser(t);
  const focusCalls = () => fake.calls.filter(call => call[0] === "focusTab");
  for (const close of ["Escape", "button"]) {
    await act(async () => fake.findShortcut("open"));
    assert.equal(document.activeElement, input());
    if (close === "Escape") await keydown(input()!, "Escape");
    else await press(panel, "Close find");
    assert.equal(input(), null);
    assert.notEqual(document.activeElement, address);
    assert.deepEqual(focusCalls().at(-1), ["focusTab", client.scope, "tab-1"]);
  }
  for (const origin of [address, button(panel, "Toggle DevTools")]) {
    await act(async () => origin.focus());
    address.setSelectionRange(2, 4);
    await keydown(origin, "f", { ctrlKey: true });
    await keydown(input()!, "Escape");
    assert.equal(document.activeElement, origin);
    assert.deepEqual([address.selectionStart, address.selectionEnd], [2, 4]);
  }
  assert.equal(focusCalls().length, 2);
  await act(async () => fake.findShortcut("open"));
  await act(async () => fake.findShortcut("close"));
  assert.equal(input(), null);
  assert.equal(focusCalls().length, 2);
});

test("Find waits for the final guest result and distinguishes a failed request from no matches", async t => {
  const { fake, panel, input } = await workspaceBrowser(t);
  await act(async () => fake.findShortcut("open"));
  const status = () => panel.querySelector('[data-find-bar] [role="status"]')?.textContent;
  await fill(input()!, "later");
  assert.equal(status(), "Searching…");
  await act(async () => fake.findResult({ activeMatchOrdinal: 0, matches: 0, finalUpdate: false }));
  assert.equal(status(), "Searching…");
  await act(async () => fake.findResult({ activeMatchOrdinal: 2, matches: 4 }));
  assert.equal(status(), "2 of 4 matches");
  await fill(input()!, "none");
  await act(async () => fake.findResult({ activeMatchOrdinal: 0, matches: 0 }));
  assert.equal(status(), "No matches");
  fake.bridge.find = async () => { throw new Error("Tab unavailable"); };
  await fill(input()!, "failed");
  assert.equal(status(), "Find failed");
  fake.bridge.find = async () => undefined;
  await fill(input()!, "hidden");
  assert.equal(status(), "Find failed");
  await fill(input()!, "");
  assert.equal(status(), "");
});
