import type { BrowserFindShortcut, BrowserFindResult, BrowserApi, BrowserOpenOptions, BrowserShortcut, BrowserSnapshot, BrowserTabState } from "../src/browser-api";

export function createBrowserFixture(options: { scope?: string; existingUrl?: string; openError?: string }) {
  const calls: unknown[][] = [];
  let scope = options.scope;
  let tabs: BrowserTabState[] = [];
  let activeTabId: string | null = null;
  let nextId = 1;
  let requestId = 0;
  let shortcut: ((event: BrowserFindShortcut) => void) | undefined;
  let result: ((event: BrowserFindResult) => void) | undefined;
  let listener: ((snapshot: BrowserSnapshot) => void) | undefined;
  let focusListener: (() => void) | undefined;
  let sidebarListener: ((action: BrowserShortcut, source: "main" | "guest") => void) | undefined;
  function snapshot(): BrowserSnapshot {
    return { scope: scope!, tabs, activeTabId };
  }
  function create(url = "", open: BrowserOpenOptions = {}) {
    if (tabs.length >= 16) throw Error("Close a browser tab before opening another (limit 16).");
    const lazy = open.activate === false && open.lazy === true;
    const tab: BrowserTabState = {
      tabId: "tab-" + nextId++, url, title: open.title ?? "", status: url && !lazy ? "ready" : "idle",
      externalUrl: url || undefined, sourceUrl: url || undefined,
      isLoading: false, devToolsOpen: false, canGoBack: false, canGoForward: false,
    };
    tabs = [...tabs, tab];
    if (open.activate !== false) activeTabId = tab.tabId;
  }
  function publish(patch: Partial<BrowserTabState>, id = activeTabId) {
    tabs = tabs.map(tab => tab.tabId === id ? { ...tab, ...patch } : tab);
    listener?.(snapshot());
  }
  function load(tab?: BrowserTabState, title = "") {
    if (tab?.url && tab.status === "idle") publish({ status: "ready", title: tab.title || title }, tab.tabId);
    else listener?.(snapshot());
  }
  if (options.existingUrl) create(options.existingUrl);

  const bridge: BrowserApi = {
    async beginFind(...args) { calls.push(["beginFind", ...args]); },
    async focusTab(...args) { calls.push(["focusTab", ...args]); },
    async find(...args) { calls.push(["find", ...args]); return ++requestId; },
    async stopFind(...args) { calls.push(["stopFind", ...args]); },
    onFindShortcut(fn) { shortcut = fn; return () => { shortcut = undefined; }; },
    onFindResult(fn) { result = fn; return () => { result = undefined; }; },
    async getSnapshot(requestScope) {
      scope ??= requestScope;
      if (requestScope !== scope) throw Error("Use the active control scope when reading browser tabs.");
      return snapshot();
    },
    async openUrl(...args) {
      calls.push(["openUrl", ...args]);
      if (options.openError) throw Error(options.openError);
      const [, url, open = {}] = args;
      const existing = tabs.find(tab => tab.url === url || tab.sourceUrl === url);
      if (open.activate === false && open.lazy && (existing || tabs.length >= 16)) return;
      if (existing) {
        if (open.activate !== false) activeTabId = existing.tabId;
        load(existing, open.title);
        return;
      }
      const blank = tabs.filter(tab => !tab.url);
      if (open.activate !== false && blank.length === 1) {
        activeTabId = blank[0].tabId;
        publish({ url, sourceUrl: url, externalUrl: url, title: open.title ?? "", status: "ready" });
      } else {
        create(url, open);
        listener?.(snapshot());
      }
    },
    async navigate(...args) {
      calls.push(["navigate", ...args]);
      publish({ url: args[2], externalUrl: args[2], sourceUrl: args[2], title: "", status: "ready" }, args[1]);
    },
    async createTab(...args) {
      calls.push(["createTab", ...args]);
      create(args[1]);
      listener?.(snapshot());
    },
    async activateTab(...args) {
      calls.push(["activateTab", ...args]);
      const tab = tabs.find(tab => tab.tabId === args[1]);
      if (!tab) return;
      activeTabId = tab.tabId;
      load(tab);
    },
    async closeTab(...args) {
      calls.push(["closeTab", ...args]);
      const index = tabs.findIndex(tab => tab.tabId === args[1]);
      if (index < 0) return;
      tabs = tabs.filter(tab => tab.tabId !== args[1]);
      if (activeTabId === args[1]) {
        const adjacent = tabs[index] ?? tabs[index - 1];
        activeTabId = adjacent?.tabId ?? null;
        load(adjacent);
      } else listener?.(snapshot());
    },
    async setBounds(...args) { calls.push(["setBounds", ...args]); },
    async setVisible(...args) { calls.push(["setVisible", ...args]); },
    async back(...args) { calls.push(["back", ...args]); },
    async forward(...args) { calls.push(["forward", ...args]); },
    async reload(...args) { calls.push(["reload", ...args]); },
    async stop(...args) { calls.push(["stop", ...args]); },
    async clearSession(...args) { calls.push(["clearSession", ...args]); },
    async openExternal(...args) { calls.push(["openExternal", ...args]); },
    async toggleDevTools(...args) {
      calls.push(["toggleDevTools", ...args]);
      const tab = tabs.find(tab => tab.tabId === args[1])!;
      publish({ devToolsOpen: !tab.devToolsOpen }, tab.tabId);
    },
    onState(callback) {
      listener = callback;
      return () => { listener = undefined; };
    },
    onFocusAddress(callback) {
      focusListener = callback;
      return () => { focusListener = undefined; };
    },
    onRightSidebarShortcut(callback) {
      sidebarListener = callback;
      return () => { sidebarListener = undefined; };
    },
  };
  return { bridge, calls, snapshot, publish, focusAddress: () => focusListener?.(),
    findShortcut: (action: BrowserFindShortcut["action"]) => shortcut?.({ scope: scope!, tabId: activeTabId!, action }),
    findResult: (patch: Partial<BrowserFindResult>) => result?.({
      scope: scope!, tabId: activeTabId!, requestId, finalUpdate: true, activeMatchOrdinal: 1, matches: 2, ...patch,
    }),
    rightSidebarShortcut: (action: BrowserShortcut, source: "main" | "guest" = "guest") => sidebarListener?.(action, source),
    otherScope: () => listener?.({ scope: "other", tabs: [], activeTabId: null }) };
}
