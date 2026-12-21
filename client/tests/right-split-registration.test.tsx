import "./dom";
import assert from "node:assert/strict";
import test, { type TestContext } from "node:test";
import { act } from "react";
import type { BrowserSnapshot, BrowserTabState } from "../src/browser-api";
import type { BoardItem } from "../src/generated/contract";
import { sessionScenario } from "./session-scenario";
import { openWorkspace, press } from "./workspace-dom";

const sessionId = "session:demo";
const url = "https://tracker.example.org/issues/12";
const item: BoardItem = {
  sessionId, itemId: "issue-12", title: "Review link registration", position: 0, state: "planned", version: 1,
  links: [{ url, label: "Ticket", provider: "tracker", externalId: "12", kind: "ticket" }],
  meta: {}, createdAt: "2026-12-08T12:00:00Z", updatedAt: "2026-12-08T12:00:00Z",
};

async function openLinkedItem(t: TestContext) {
  const scenario = sessionScenario();
  const { control } = scenario;
  scenario.start();
  control.setBoard(sessionId, { items: [item], events: [] });
  const opened: string[] = [];
  let tab: BrowserTabState | undefined;
  const visibility: boolean[] = [];
  let listener: ((next: BrowserSnapshot) => void) | undefined;
  const previous = window.troupe;
  const snapshot = (scope: string): BrowserSnapshot => ({ scope, activeTabId: tab?.tabId ?? null, tabs: tab ? [tab] : [] });
  Object.assign(window, { troupe: { browser: {
    async getSnapshot(scope: string) { return snapshot(scope); },
    async openUrl(scope: string, url: string) {
      opened.push(url);
      tab = { tabId: "tab-1", url, title: "", status: "ready", isLoading: false,
        canGoBack: false, canGoForward: false, devToolsOpen: false };
      listener?.(snapshot(scope));
    },
    async setBounds() {}, async setVisible(_scope: string, visible: boolean) { visibility.push(visible); },
    onFocusAddress() { return () => {}; },
    onRightSidebarShortcut() { return () => {}; },
    onState(callback: (next: BrowserSnapshot) => void) {
      listener = callback;
      return () => { listener = undefined; };
    },
  } } });
  t.after(() => { Object.assign(window, { troupe: previous }); });
  const { client, view } = await openWorkspace(t, control, undefined, sessionId);
  const reads = () => control.requests.filter(r => r.method === "board.read" && r.params.input.mode !== "summary").length;
  assert.equal(reads(), 0);
  await press(view.querySelector(".topbar")!, "Board");
  await press(view, /Review link registration/);
  assert.deepEqual(opened, [url]);
  const navigatedUrl = "http://localhost:3000/result";
  await act(async () => {
    tab = { ...tab!, url: navigatedUrl, externalUrl: navigatedUrl, canGoBack: true };
    listener!(snapshot(client.scope));
  });
  function assertHistory() {
    assert.deepEqual(opened, [url]);
    assert.equal(view.querySelector<HTMLInputElement>(".browser-url-text")?.value, navigatedUrl);
  }
  assertHistory();
  return { scenario, control, client, view, visibility, reads, assertHistory };
}

for (const center of ["board", "chat"] as const) {
  test("an open WorkItem keeps its browser history through a full snapshot in " + center, async t => {
    const { scenario, control, client, view, assertHistory } = await openLinkedItem(t);
    if (center === "chat") await press(view, "Open Manager conversation");
    const before = client.store.getState().snapshotVersion;
    const release = control.hold("board.read");
    await act(async () => control.disconnect());
    assert.ok(view.querySelector(".connection-shell"));
    assert.ok(view.querySelector('.shell[inert] [data-native-hidden="true"]'));
    await act(async () => {
      scenario.update({ name: "Updated task" });
      control.expireHistory();
      client.retryNow();
      await control.until(() => client.store.getState().snapshotVersion > before);
    });
    assertHistory();
    assert.ok(client.store.getState().boardDetails[sessionId]?.loading);
    await act(async () => {
      release();
      await control.until(() => client.store.getState().boardDetails[sessionId]?.loading === false);
    });
    assertHistory();
  });
}

test("restoring a WorkItem during a board read resumes the navigated tab immediately", async t => {
  const { scenario, control, client, view, visibility, reads, assertHistory } = await openLinkedItem(t);
  await press(view, "Open Manager conversation");
  await press(view, "Hide right sidebar");
  assert.equal(visibility.at(-1), false);
  const before = reads();
  await act(async () => {
    scenario.archive({ outcome: "merged", files: [], prs: [], pending: [], leftovers: [], screens: [], summary: [] });
    await control.until(() => !client.store.getState().boardDetails[sessionId]);
  });
  assert.equal(reads(), before);
  const release = control.hold("board.read");
  await press(view, "Show right sidebar");
  assert.ok(reads() > before);
  assertHistory();
  await act(async () => {
    release();
    await control.until(() => client.store.getState().boardDetails[sessionId]?.loading === false);
  });
  assertHistory();
});

test("visiting Explorer hides the native browser and preserves the current page's history", async t => {
  const { view, visibility, assertHistory } = await openLinkedItem(t);
  const tabs = view.querySelector('[role="tablist"][aria-label="Right sidebar tabs"]')!;
  await press(tabs, "Explorer");
  assert.equal(visibility.at(-1), false);
  assert.ok(view.querySelector('[aria-label="Explorer panel"]'));
  await press(tabs, "Browser");
  assertHistory();
});

test("removing a board link leaves its current page and history accessible", async t => {
  const { scenario, control, view, assertHistory } = await openLinkedItem(t);
  await press(view, "Open Manager conversation");
  await act(async () => {
    control.setBoard(sessionId, { items: [{ ...item, links: [] }], events: [] });
    scenario.archive({ outcome: "merged", files: [], prs: [], pending: [], leftovers: [], screens: [], summary: [] });
  });
  assertHistory();
});
