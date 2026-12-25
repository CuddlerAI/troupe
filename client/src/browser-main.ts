import type { BrowserWindow, Session, WebContents, WebContentsView, WebPreferences } from "electron";
import { randomUUID } from "node:crypto";
import { browserOpenOptions, type BrowserBounds, type BrowserOpenOptions, type BrowserSnapshot, type BrowserTabState } from "./browser-api";
import { findShortcut, isViewShortcut, workspaceDialogShortcut } from "./shortcut-keys";
import { rightSidebarShortcut } from "./right-sidebar-tabs";
import type { OpenResult } from "./browser-preference-api";
import { safeBrowserUrl } from "./browser-url";

type Desktop = Pick<typeof import("electron"), "app" | "WebContentsView" | "session"> & {
  shell: { openExternal(url: string): Promise<OpenResult> };
};

interface Tab {
  state: BrowserTabState;
  loadedUrl?: string;
  findOpen?: boolean;
  findRequest?: number;
  view?: WebContentsView;
  popups: Set<BrowserWindow>;
  pendingPopups: Set<symbol>;
}

interface BrowserPool {
  scope: string;
  tabs: Map<string, Tab>;
  activeTabId: string | null;
  visible: boolean;
  bounds?: BrowserBounds;
}

function webPreferences(session: Session): WebPreferences {
  return { session, sandbox: true, contextIsolation: true, webSecurity: true, nodeIntegration: false };
}

const guardedPartitions = new WeakSet<Session>();
const devToolsFrontends = new WeakSet<WebContents>();
function securePartition(session: Session) {
  if (guardedPartitions.has(session)) return;
  session.setPermissionRequestHandler((_wc, _permission, respond) => respond(false));
  session.setPermissionCheckHandler(() => false);
  session.on("will-download", event => event.preventDefault());
  session.webRequest.onBeforeRequest({ urls: ["<all_urls>"] }, (request, done) => {
    const bundledDevTools = request.webContents && devToolsFrontends.has(request.webContents)
      && request.url.startsWith("devtools://devtools/bundled/");
    done({ cancel: !bundledDevTools && !safeBrowserUrl(request.url.replace(/^ws(s?):/i, "http$1:")) });
  });
  guardedPartitions.add(session);
}

function openDevTools(app: Electron.App, wc: WebContents) {
  function registerFrontend(_event: Electron.Event, frontend: WebContents) {
    if (frontend.getType() === "remote" && frontend.session === wc.session) {
      devToolsFrontends.add(frontend);
      frontend.once("destroyed", () => devToolsFrontends.delete(frontend));
    }
  }
  app.on("web-contents-created", registerFrontend);
  try {
    wc.openDevTools({ mode: "detach" });
  } finally {
    app.removeListener("web-contents-created", registerFrontend);
  }
}

function guardNavigation(wc: WebContents, allowBlank = false) {
  function guard(e: { url: string; preventDefault(): void }) {
    if (!safeBrowserUrl(e.url) && !(allowBlank && e.url === "about:blank")) e.preventDefault();
  }
  wc.on("will-navigate", guard);
  wc.on("will-redirect", guard);
  wc.on("will-frame-navigate", guard);
}

function rejectCertificates(wc: WebContents, failed?: (url: string) => void) {
  wc.on("certificate-error", (event, url, _error, _cert, respond, isMainFrame) => {
    event.preventDefault();
    respond(false);
    if (isMainFrame) failed?.(url);
  });
}

function validBounds(value: unknown): value is BrowserBounds {
  if (!value || typeof value !== "object") return false;
  const b = value as Partial<BrowserBounds>;
  return [b.x, b.y, b.width, b.height].every(n => typeof n === "number" && Number.isSafeInteger(n) && n >= 0 && n <= 0x7fffffff);
}

function requireUrl(input: unknown) {
  const url = safeBrowserUrl(input);
  if (!url) throw Error("Enter a valid HTTP or HTTPS address.");
  return url;
}

function relatedPage(sourceUrl: string, destination: string) {
  const source = new URL(sourceUrl);
  const url = new URL(destination);
  if (source.origin !== url.origin) return false;
  if (source.pathname === url.pathname) return source.search === url.search;
  const path = source.pathname.replace(/\/$/, "");
  return path !== "" && url.pathname.startsWith(path + "/");
}

function loadError(code: number, description: string) {
  if (code === -102) return "The website refused the connection.";
  if (code === -105) return "The website's domain name could not be resolved.";
  if (code === -7 || code === -118) return "The connection to the website timed out.";
  if (code === -106) return "The network is disconnected.";
  if (code <= -200 && code >= -299) return "The website certificate could not be verified.";
  return "The website could not be loaded (" + (description || code) + ").";
}

function snapshot(pool: BrowserPool): BrowserSnapshot {
  return { scope: pool.scope, tabs: Array.from(pool.tabs.values(), tab => ({ ...tab.state })), activeTabId: pool.activeTabId };
}

function liveView(tab: Tab | undefined) {
  const view = tab?.view;
  const wc = view?.webContents;
  return wc && !wc.isDestroyed() ? view : undefined;
}

function popupCount(tab: Tab) {
  return tab.pendingPopups.size + tab.popups.size;
}

function hasPopupSlot(pool: BrowserPool, tab: Tab) {
  if (popupCount(tab) >= 4) return false;
  let count = 0;
  for (const member of pool.tabs.values()) count += popupCount(member);
  return count < 8;
}

function workspaceAction(input: Electron.Input) {
  if (input.type !== "keyDown" || input.isComposing) return;
  if (process.platform === "darwin" ? !input.meta || input.control : !input.control || input.meta) return;
  if (isViewShortcut({ key: input.key, code: input.code, altKey: input.alt, shiftKey: input.shift })) return "toggle-view";
  return workspaceDialogShortcut(input.key, input.alt, input.shift) ?? rightSidebarShortcut(input.key, input.code, input.alt, input.shift);
}

export function registerSplitShortcuts(main: WebContents) {
  main.on("before-input-event", (event, input) => {
    const shortcut = workspaceAction(input);
    if (shortcut !== "roles") return;
    event.preventDefault();
    if (!input.isAutoRepeat) main.send("browser:rightSidebarShortcut", shortcut, "main");
  });
}

export function registerBrowser(window: BrowserWindow, getScope: () => string, desktop: Desktop) {
  const main = window.webContents;
  let current: BrowserPool | undefined;

  function live() {
    return !window.isDestroyed() && !main.isDestroyed();
  }
  function owns(pool: BrowserPool, tab: Tab) {
    return live() && current === pool && pool.tabs.has(tab.state.tabId) && pool.scope === getScope();
  }
  function partition(scope: string) {
    const storage = desktop.session.fromPartition("persist:troupe-browser-" + scope.slice(0, 16));
    securePartition(storage);
    return storage;
  }
  function stopFind(tab: Tab) {
    tab.findOpen = false;
    if (tab.findRequest === undefined) return;
    tab.findRequest = undefined;
    liveView(tab)?.webContents.stopFindInPage("clearSelection");
  }
  function releaseView(tab: Tab) {
    stopFind(tab);
    const view = tab.view;
    const wc = liveView(tab)?.webContents;
    tab.view = undefined;
    tab.pendingPopups.clear();
    for (const popup of tab.popups) if (!popup.isDestroyed()) popup.destroy();
    tab.popups.clear();
    if (!view) return;
    if (!window.isDestroyed()) window.contentView.removeChildView(view);
    if (!wc || wc.isDestroyed()) return;
    view.setVisible(false);
    if (wc.isDevToolsOpened()) wc.closeDevTools();
    wc.close();
  }
  function closeTab(pool: BrowserPool, tab: Tab) {
    const id = tab.state.tabId;
    const ids = [...pool.tabs.keys()];
    const index = ids.indexOf(id);
    if (index < 0) return;
    pool.tabs.delete(id);
    releaseView(tab);
    if (pool.activeTabId === id) {
      pool.activeTabId = ids[index + 1] ?? ids[index - 1] ?? null;
      const next = pool.activeTabId && pool.tabs.get(pool.activeTabId);
      if (next) return activateTab(pool, next);
    }
    publish(pool);
  }
  function reset() {
    const old = current;
    current = undefined;
    if (old) for (const tab of old.tabs.values()) releaseView(tab);
  }
  function visibleTab(pool: BrowserPool, tab: Tab) {
    return pool.activeTabId === tab.state.tabId && pool.visible && !!pool.bounds?.width && !!pool.bounds.height
      && (tab.state.status === "ready" || tab.state.status === "loading") && live() && window.isVisible();
  }
  function updateVisibility(pool: BrowserPool) {
    if (!live()) return;
    for (const tab of pool.tabs.values()) {
      const active = visibleTab(pool, tab);
      if (!active) stopFind(tab);
      const view = liveView(tab);
      if (view && view.getVisible() !== active) {
        const returnFocus = !active && view.webContents.isFocused() && window.isVisible();
        view.setVisible(active);
        if (returnFocus) main.focus();
      }
      for (const popup of tab.popups) {
        if (popup.isDestroyed() || popup.isVisible() === active) continue;
        if (active) popup.showInactive();
        else popup.hide();
      }
    }
  }
  function windowVisibilityChanged() {
    if (current) updateVisibility(current);
  }
  window.on("hide", windowVisibilityChanged);
  window.on("show", windowVisibilityChanged);

  function publish(pool: BrowserPool) {
    if (current !== pool || !live() || pool.scope !== getScope()) return;
    updateVisibility(pool);
    main.send("browser:state", snapshot(pool));
  }
  function attach(pool: BrowserPool, tab: Tab, view: WebContentsView) {
    const wc = view.webContents;
    const state = tab.state;
    function attached() {
      return owns(pool, tab) && liveView(tab) === view;
    }
    wc.once("destroyed", () => {
      if (tab.view === view) closeTab(pool, tab);
    });
    function update(patch: Partial<BrowserTabState>) {
      if (!attached()) return;
      Object.assign(state, patch);
      state.canGoBack = wc.navigationHistory.canGoBack();
      state.canGoForward = wc.navigationHistory.canGoForward();
      publish(pool);
    }
    function sourceFor(url: string) {
      const source = state.sourceUrl;
      if (source && tab.loadedUrl && tab.loadedUrl.split("#", 1)[0] !== url.split("#", 1)[0]
          && !relatedPage(source, url)) return undefined;
      return source;
    }
    function failed(reason: string, destination: string) {
      const url = safeBrowserUrl(destination) ?? state.url;
      update({ status: "failed", reason, isLoading: false, url, externalUrl: url, sourceUrl: sourceFor(url) });
    }
    function committed(destination: string, isLoading = state.isLoading) {
      const url = safeBrowserUrl(destination);
      if (!url || !attached()) return;
      const sourceUrl = sourceFor(url);
      if (tab.loadedUrl) tab.loadedUrl = url;
      update({ url, externalUrl: url, sourceUrl, status: "ready", reason: undefined, isLoading });
    }
    guardNavigation(wc);
    wc.on("found-in-page", (_event, result) => {
      if (!attached() || !visibleTab(pool, tab) || tab.findRequest !== result.requestId) return;
      const { requestId, activeMatchOrdinal, matches, finalUpdate } = result;
      main.send("browser:findResult", { scope: pool.scope, tabId: state.tabId, requestId, activeMatchOrdinal, matches, finalUpdate });
    });
    wc.on("before-input-event", (event, input) => {
      if (input.type !== "keyDown" || input.isComposing || !attached() || !visibleTab(pool, tab)) return;
      if (input.key === "Escape" && tab.findOpen && !input.meta && !input.control && !input.alt && !input.shift) {
        event.preventDefault();
        main.send("browser:findShortcut", { scope: pool.scope, tabId: state.tabId, action: "close" });
        return;
      }
      const action = findShortcut({ key: input.key, metaKey: input.meta, ctrlKey: input.control,
        altKey: input.alt, shiftKey: input.shift }, process.platform === "darwin");
      if (action) {
        event.preventDefault();
        main.focus();
        main.send("browser:findShortcut", { scope: pool.scope, tabId: state.tabId, action });
        return;
      }
      if (input.key.toLowerCase() === "l" && (input.meta || input.control) && !input.alt && !input.shift) {
        event.preventDefault();
        main.focus();
        main.send("browser:focusAddress");
        return;
      }
      const shortcut = workspaceAction(input);
      if (!shortcut) return;
      event.preventDefault();
      if (input.isAutoRepeat) return;
      main.send("browser:rightSidebarShortcut", shortcut);
    });
    rejectCertificates(wc, url => failed("The website certificate could not be verified.", url));
    wc.setWindowOpenHandler(details => {
      if (!attached() || !visibleTab(pool, tab)) return { action: "deny" };
      const url = safeBrowserUrl(details.url);
      if (details.disposition === "foreground-tab" || details.disposition === "background-tab") {
        if (url && pool.tabs.size < 16) createTab(pool, url, { activate: details.disposition === "foreground-tab" });
      } else if (details.disposition === "new-window" && (url || details.url === "" || details.url === "about:blank")
          && hasPopupSlot(pool, tab)) {
        const reservation = Symbol();
        tab.pendingPopups.add(reservation);
        setImmediate(() => { if (tab.view === view) tab.pendingPopups.delete(reservation); });
        return { action: "allow", outlivesOpener: false, overrideBrowserWindowOptions: {
          parent: window, width: 640, height: 740, autoHideMenuBar: true, webPreferences: webPreferences(partition(pool.scope)),
        } };
      }
      return { action: "deny" };
    });
    wc.on("did-create-window", popup => {
      if (!attached()) {
        if (!popup.isDestroyed()) popup.destroy();
        return;
      }
      const [reservation] = tab.pendingPopups;
      tab.pendingPopups.delete(reservation);
      if (popup.isDestroyed()) return;
      if (!visibleTab(pool, tab) || !hasPopupSlot(pool, tab)) {
        popup.destroy();
        return;
      }
      tab.popups.add(popup);
      popup.once("closed", () => tab.popups.delete(popup));
      popup.webContents.setWindowOpenHandler(() => ({ action: "deny" }));
      guardNavigation(popup.webContents, true);
      rejectCertificates(popup.webContents);
      updateVisibility(pool);
    });
    wc.on("did-start-navigation", details => {
      if (!details.isMainFrame || !attached()) return;
      stopFind(tab);
      if (details.isSameDocument) return;
      const url = safeBrowserUrl(details.url);
      if (url) update({ url, externalUrl: url, status: "loading", reason: undefined, isLoading: true });
    });
    wc.on("did-navigate", (_event, url) => committed(url));
    wc.on("did-navigate-in-page", (_event, url, mainFrame) => { if (mainFrame) committed(url); });
    wc.on("did-fail-load", (_event, code, description, url, mainFrame) => {
      if (mainFrame && code !== -3 && state.status !== "failed") failed(loadError(code, description), url);
    });
    wc.on("render-process-gone", () => failed("The browser page stopped responding.", state.url));
    wc.on("page-title-updated", (_event, title) => update({ title }));
    wc.on("did-start-loading", () => update({ isLoading: true }));
    wc.on("did-stop-loading", () => {
      if (!attached()) return;
      if (state.status === "loading") {
        const url = safeBrowserUrl(wc.getURL());
        if (url) committed(url, false);
        else update({ status: "idle", url: "", externalUrl: undefined, sourceUrl: undefined, isLoading: false });
      } else update({ isLoading: false });
      tab.loadedUrl = state.url || undefined;
    });
    wc.on("devtools-opened", () => update({ devToolsOpen: true }));
    wc.on("devtools-closed", () => update({ devToolsOpen: false }));
  }
  function navigate(pool: BrowserPool, tab: Tab, url: string, title = "", sourceUrl = url) {
    if (!live()) return;
    stopFind(tab);
    let view = liveView(tab);
    if (!view) {
      releaseView(tab);
      view = new desktop.WebContentsView({ webPreferences: webPreferences(partition(pool.scope)) });
      tab.view = view;
      tab.state.devToolsOpen = false;
      tab.state.canGoBack = false;
      tab.state.canGoForward = false;
      view.setVisible(false);
      if (pool.bounds) view.setBounds(pool.bounds);
      attach(pool, tab, view);
      window.contentView.addChildView(view);
    }
    tab.loadedUrl = undefined;
    Object.assign(tab.state, { url, externalUrl: url, sourceUrl, status: "loading", title, isLoading: true, reason: undefined });
    publish(pool);
    if (liveView(tab) === view) void view.webContents.loadURL(url).catch(() => {});
  }
  function activateTab(pool: BrowserPool, tab: Tab) {
    pool.activeTabId = tab.state.tabId;
    if (tab.state.status === "idle" && tab.state.url && !liveView(tab)) navigate(pool, tab, tab.state.url, tab.state.title, tab.state.sourceUrl);
    else publish(pool);
  }
  function createTab(pool: BrowserPool, url?: string, options: BrowserOpenOptions = {}) {
    if (pool.tabs.size >= 16) throw Error("Close a browser tab before opening another (limit 16).");
    const tabId = randomUUID();
    const tab: Tab = {
      state: { tabId, url: url ?? "", externalUrl: url, sourceUrl: url, title: options.title ?? "",
        status: "idle", isLoading: false, canGoBack: false, canGoForward: false, devToolsOpen: false },
      popups: new Set(), pendingPopups: new Set(),
    };
    pool.tabs.set(tabId, tab);
    if (options.activate !== false) pool.activeTabId = tabId;
    if (url && !(options.activate === false && options.lazy)) navigate(pool, tab, url, options.title);
    else publish(pool);
  }
  function handle(name: string, action: (pool: BrowserPool, ...args: unknown[]) => unknown) {
    main.ipc.handle("browser:" + name, (event, scope: unknown, ...args: unknown[]) => {
      if (!live() || event.senderFrame !== main.mainFrame) throw Error("Only main frame requests are accepted");
      if (typeof scope !== "string" || scope !== getScope()) throw Error("Invalid browser control scope");
      if (current?.scope !== scope) {
        reset();
        current = { scope, tabs: new Map(), activeTabId: null, visible: false };
      }
      return action(current, ...args);
    });
  }
  function onTab(name: string, action: (pool: BrowserPool, tab: Tab, arg: unknown) => unknown) {
    handle(name, (pool, id, arg) => {
      const tab = typeof id === "string" && pool.tabs.get(id);
      if (tab) return action(pool, tab, arg);
    });
  }
  handle("getSnapshot", snapshot);
  handle("createTab", (pool, input) => createTab(pool, input === undefined ? undefined : requireUrl(input)));
  handle("openUrl", (pool, input, rawOptions) => {
    const url = requireUrl(input);
    const options = browserOpenOptions(rawOptions);
    const tabs = [...pool.tabs.values()];
    const existing = tabs.find(tab => tab.state.url === url || tab.state.sourceUrl === url);
    if (existing) {
      if (options.activate === false && options.lazy) return;
      if (options.activate !== false) pool.activeTabId = existing.state.tabId;
      if (!liveView(existing)) navigate(pool, existing, existing.state.url, existing.state.title || options.title, existing.state.sourceUrl);
      else publish(pool);
      return;
    }
    if (options.activate === false) {
      if (options.lazy && pool.tabs.size >= 16) return;
      createTab(pool, url, options);
      return;
    }
    const blank = tabs.filter(tab => !tab.state.url);
    if (blank.length === 1) {
      pool.activeTabId = blank[0].state.tabId;
      navigate(pool, blank[0], url, options.title);
    } else createTab(pool, url, options);
  });
  onTab("navigate", (pool, tab, input) => navigate(pool, tab, requireUrl(input)));
  onTab("activateTab", activateTab);
  onTab("closeTab", closeTab);
  handle("setBounds", (pool, bounds) => {
    if (!validBounds(bounds)) throw Error("Invalid browser bounds");
    pool.bounds = bounds;
    for (const tab of pool.tabs.values()) liveView(tab)?.setBounds(bounds);
    updateVisibility(pool);
  });
  handle("setVisible", (pool, visible) => {
    pool.visible = visible === true;
    updateVisibility(pool);
  });
  onTab("back", (_pool, tab) => {
    const history = liveView(tab)?.webContents.navigationHistory;
    if (history?.canGoBack()) history.goBack();
  });
  onTab("forward", (_pool, tab) => {
    const history = liveView(tab)?.webContents.navigationHistory;
    if (history?.canGoForward()) history.goForward();
  });
  onTab("reload", (_pool, tab) => liveView(tab)?.webContents.reload());
  onTab("beginFind", (pool, tab) => {
    if (visibleTab(pool, tab) && liveView(tab)?.getVisible()) tab.findOpen = true;
  });
  onTab("focusTab", (pool, tab) => {
    const view = liveView(tab);
    if (visibleTab(pool, tab) && view?.getVisible()) view.webContents.focus();
  });
  handle("find", (pool, id, text, options) => {
    const tab = typeof id === "string" && pool.tabs.get(id);
    if (!tab || !visibleTab(pool, tab)) return;
    const wc = liveView(tab)?.webContents;
    if (!wc) return;
    if (typeof text !== "string" || !text || !options || typeof options !== "object"
      || !("forward" in options) || typeof options.forward !== "boolean"
      || !("findNext" in options) || typeof options.findNext !== "boolean"
      || !("matchCase" in options) || typeof options.matchCase !== "boolean") throw Error("Invalid browser find request");
    const { forward, findNext, matchCase } = options;
    tab.findRequest = wc.findInPage(text, { forward, findNext, matchCase });
    tab.findOpen = true;
    return tab.findRequest;
  });
  onTab("stopFind", (_pool, tab) => stopFind(tab));
  onTab("stop", (_pool, tab) => liveView(tab)?.webContents.stop());
  onTab("toggleDevTools", (_pool, tab) => {
    const wc = liveView(tab)?.webContents;
    if (!wc) return;
    if (wc.isDevToolsOpened()) wc.closeDevTools();
    else openDevTools(desktop.app, wc);
  });
  onTab("openExternal", (_pool, tab) => {
    const url = safeBrowserUrl(tab.state.externalUrl);
    if (url) return desktop.shell.openExternal(url);
  });
  handle("clearSession", async pool => {
    const storage = partition(pool.scope);
    await storage.clearStorageData({ storages: ["cookies", "localstorage", "indexdb", "serviceworkers", "cachestorage", "shadercache"] });
    await storage.clearCache?.();
    if (current === pool && live() && getScope() === pool.scope && pool.activeTabId) {
      liveView(pool.tabs.get(pool.activeTabId))?.webContents.reload();
    }
  });
  return { reset };
}
