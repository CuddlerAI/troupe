import { useCallback, useContext, useId, useLayoutEffect, useRef, useState } from "react";
import { WorkItemState } from "./board-activity";
import { BoardItemLinks } from "./board-item-links";
import type { ControlClient } from "./control-client";
import { FindContext, FindSlot } from "./find-bar";
import type { StartFind } from "./dom-find";
import { Icon } from "./icons";
import type { BrowserApi, BrowserBounds, BrowserSnapshot, BrowserTabState } from "./browser-api";
import { browserPreference } from "./browser-preference";
import { normalizeBrowserInput, safeBrowserUrl } from "./browser-url";
import { safeHttpsUrl } from "./external-link";
import type { BoardItem, BoardLink } from "./generated/contract";
import type { BrowserSplitTarget } from "./workspace-sidebar";

function tabLabel(tab: Pick<BrowserTabState, "title" | "url">) {
  if (!tab.url) return "New Tab";
  if (tab.title.trim()) return tab.title;
  try {
    return new URL(tab.url).host || tab.url;
  } catch {
    return tab.url;
  }
}

const actionIcons = {
  external: "M9 2h5v5m0-5L7 9M6 3H3a1 1 0 0 0-1 1v9a1 1 0 0 0 1 1h9a1 1 0 0 0 1-1v-3",
  devTools: "m5 5-3 3 3 3m6-6 3 3-3 3m-2-8-2 10",
  clear: "M2 4h12M6 4V2h4v2M4 4l.7 10h6.6L12 4M6.5 6.5l.3 5M9.5 6.5l-.3 5",
};

function ActionIcon({ name }: { name: keyof typeof actionIcons }) {
  return <svg width="15" height="15" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.4"
    strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><path d={actionIcons[name]} /></svg>;
}

function tabMatches(tab: BrowserTabState, url: string) {
  return tab.url === url || tab.sourceUrl === url;
}

export function BrowserSplitPane({
  target, item, linkClient, onSendQuickPrompt, scope, onActiveTab, overlayCount, isDraggingSplit, onSelectTarget,
}: {
  target: BrowserSplitTarget;
  item?: BoardItem;
  linkClient?: ControlClient;
  onSendQuickPrompt?(text: string): Promise<void>;
  scope: string;
  onActiveTab(tabId: string, url: string): void;
  overlayCount: number;
  isDraggingSplit: boolean;
  onSelectTarget(next: BrowserSplitTarget): void;
}) {
  const panelId = useId();
  const section = useRef<HTMLElement>(null);
  const viewport = useRef<HTMLDivElement>(null);
  const address = useRef<HTMLInputElement>(null);
  const tabs = useRef<HTMLDivElement>(null);
  const hadTabs = useRef(false);
  const creatingBlank = useRef(false);
  const linkedUrl = safeBrowserUrl(target.url);
  const browser = typeof window !== "undefined" ? window.troupe?.browser : undefined;
  const [snapshot, setSnapshot] = useState<BrowserSnapshot>();
  const [draft, setDraft] = useState<string>();
  const [actionError, setActionError] = useState("");
  const [management, setManagement] = useState<{ target: BrowserSplitTarget; open: boolean }>();
  const setManaging = (open: boolean) => setManagement({ target, open });
  const open = management?.target === target ? management.open : !target.url;
  const editing = !!item && !!linkClient && open;
  const standby = editing || (!!item && !target.url && open);
  const hidden = overlayCount > 0 || isDraggingSplit || standby;
  const readOnlyStandby = standby && !editing;
  const activeTab = snapshot?.tabs.find(tab => tab.tabId === snapshot.activeTabId);
  const current = readOnlyStandby ? undefined : activeTab;
  const displayUrl = current?.url ?? linkedUrl ?? "";
  const fallbackLabel = tabLabel({ url: displayUrl, title: target.linkLabel ?? "" });
  const externalUrl = safeBrowserUrl(current?.externalUrl ?? displayUrl);
  const ready = current?.status === "ready";
  const tabId = activeTab?.tabId;
  const hasTab = !!tabId;
  const showLinkToggle = readOnlyStandby ? hasTab : !!item && !!linkClient && (!editing || !!displayUrl || !!target.url);
  const tabList = snapshot?.tabs ?? [];
  const tabLimitReached = tabList.length >= 16;

  const focusAddress = useCallback(() => {
    if (viewport.current?.dataset.nativeHidden !== "false" || section.current?.closest("[inert]")) return;
    address.current?.focus();
    address.current?.select();
  }, []);

  const find = useContext(FindContext);
  const openFind = find?.open;
  const closeFind = find?.close;
  const findVisibility = useRef<(visible: boolean) => void>(null);
  const startFind = useCallback<StartFind>(report => {
    if (!browser || !tabId) throw Error("Find requires an active browser tab");
    let request: Promise<number | undefined> | undefined;
    let query = "";
    let sensitive = false;
    let visible = true;
    const begin = () => { void browser.beginFind(scope, tabId).catch(() => {}); };
    const stop = () => {
      request = undefined;
      void browser.stopFind(scope, tabId).catch(() => {});
    };
    const unsubscribe = browser.onFindResult(result => {
      const pending = request;
      if (!pending || !result.finalUpdate || result.scope !== scope || result.tabId !== tabId) return;
      void pending.then(id => {
        if (pending === request && result.requestId === id) report({ current: result.activeMatchOrdinal, total: result.matches });
      });
    });
    const search = (text: string, matchCase: boolean, step?: "next" | "previous") => {
      query = text;
      sensitive = matchCase;
      if (!visible) return;
      if (!text) {
        stop();
        begin();
        return report({ current: 0, total: 0 });
      }
      if (!step) report({ current: 0, total: 0, status: "pending" });
      const pending = browser.find(scope, tabId, text, { matchCase, forward: step !== "previous", findNext: !step })
        .catch(() => undefined);
      request = pending;
      void pending.then(id => {
        if (pending === request && id === undefined) report({ current: 0, total: 0, status: "error" });
      });
    };
    begin();
    findVisibility.current = active => {
      if (visible === active) return;
      visible = active;
      if (!active) stop();
      else if (query) search(query, sensitive);
      else begin();
    };
    return {
      search,
      dispose() {
        findVisibility.current = null;
        unsubscribe();
        if (visible) stop();
      },
    };
  }, [browser, scope, tabId]);

  const createBlank = useCallback(async () => {
    if (!browser || creatingBlank.current) return;
    creatingBlank.current = true;
    try {
      await browser.createTab(scope);
      focusAddress();
    } catch {
      setActionError("The desktop browser could not create a tab.");
    } finally {
      creatingBlank.current = false;
    }
  }, [browser, scope, focusAddress]);

  useLayoutEffect(() => {
    focusAddress();
  }, [focusAddress]);

  useLayoutEffect(() => {
    if (hidden || !browser) return;
    const releaseAddress = browser.onFocusAddress?.(focusAddress);
    const releaseFind = browser.onFindShortcut?.(event => {
      if (event.scope !== scope || event.tabId !== tabId) return;
      if (event.action === "close") {
        const host = section.current?.querySelector<HTMLElement>('[data-find-host="page"]');
        if (host) closeFind?.(host);
      } else openFind?.(section.current, event.action);
    });
    return () => { releaseAddress?.(); releaseFind?.(); };
  }, [browser, hidden, focusAddress, openFind, closeFind, scope, tabId]);

  useLayoutEffect(() => {
    hadTabs.current = false;
  }, [browser, scope]);

  useLayoutEffect(() => {
    setDraft(undefined);
    setActionError(target.url && !linkedUrl ? "Enter a valid HTTP or HTTPS address." : "");
    if (!browser) return;
    let active = true;
    let received = false;
    function apply(next: BrowserSnapshot) {
      const closedLast = hadTabs.current && next.tabs.length === 0;
      hadTabs.current = next.tabs.length > 0;
      setSnapshot(next);
      if (closedLast) void createBlank();
    }
    const unsubscribe = browser.onState(next => {
      if (active && next.scope === scope) {
        received = true;
        apply(next);
      }
    });
    async function open(api: BrowserApi) {
      const initial = await api.getSnapshot(scope);
      if (!active) return;
      const saved = initial.tabs.find(tab => tab.tabId === target.tabId);
      if ((saved && saved.tabId === initial.activeTabId) || (target.url && !linkedUrl)
        || (!saved && target.itemId && !target.url && (initial.tabs.length || received || creatingBlank.current))) {
        if (!received) apply(initial);
        return;
      }
      try {
        if (saved) await api.activateTab(scope, saved.tabId);
        else if (linkedUrl) {
          const related = (target.relatedLinks ?? []).flatMap(link => {
            const url = safeBrowserUrl(link.url);
            return url ? [{ url, label: link.label }] : [];
          });
          const currentTab = initial.tabs.find(tab => tab.tabId === initial.activeTabId);
          const keepCurrent = target.keepRelatedTab && currentTab && related.some(link => tabMatches(currentTab, link.url));
          const missing = related.filter(link => (keepCurrent || link.url !== linkedUrl)
            && !initial.tabs.some(tab => tabMatches(tab, link.url)));
          if (keepCurrent && !missing.length) {
            if (!received) apply(initial);
            return;
          }
          if (!keepCurrent) {
            if (target.linkLabel) await api.openUrl(scope, linkedUrl, { title: target.linkLabel });
            else await api.openUrl(scope, linkedUrl);
          }
          if (!active) return;
          await Promise.all(missing.map(link => api.openUrl(scope, link.url, { activate: false, lazy: true, title: link.label })));
        } else await api.createTab(scope);
      } catch (error) {
        if (!active) return;
        if (!received) apply(initial);
        setActionError(error instanceof Error && error.message.includes("limit 16")
          ? "The browser has 16 open tabs. Enter an address to use the current tab."
          : "The desktop browser could not open this tab.");
        return;
      }
      if (active && !received) {
        const latest = await api.getSnapshot(scope);
        if (active && !received) apply(latest);
      }
    }
    void open(browser).catch(() => {
      if (active) setActionError("The desktop browser could not open this tab.");
    });
    return () => {
      active = false;
      unsubscribe();
    };
  }, [browser, scope, target, linkedUrl, createBlank]);

  useLayoutEffect(() => {
    if (tabId && !(standby && !target.url)) onActiveTab(tabId, displayUrl);
  }, [onActiveTab, tabId, displayUrl, standby, target.url]);

  useLayoutEffect(() => {
    setDraft(undefined);
    tabs.current?.querySelector<HTMLElement>('[aria-selected="true"]')?.scrollIntoView({ block: "nearest", inline: "nearest" });
  }, [tabId]);

  const showViewport = useCallback(async (bounds: BrowserBounds, current: () => boolean) => {
    if (!browser) return;
    try {
      await browser.setBounds(scope, bounds);
      if (!current()) return;
      await browser.setVisible(scope, true);
      if (current()) findVisibility.current?.(true);
    } catch {
      if (current()) setActionError("The desktop browser could not display this page.");
    }
  }, [browser, scope]);

  useLayoutEffect(() => {
    const host = viewport.current;
    if (!browser || !host) return;
    if (!hasTab || hidden) {
      findVisibility.current?.(false);
      void browser.setVisible(scope, false).catch(() => {});
      return;
    }
    let revision = 0;
    let frame: number | undefined;
    const sync = () => {
      const request = ++revision;
      frame = undefined;
      const rect = host.getBoundingClientRect();
      const bounds = { x: rect.left, y: rect.top, width: rect.width, height: rect.height };
      if (bounds.width <= 0 || bounds.height <= 0) {
        findVisibility.current?.(false);
        void browser.setVisible(scope, false).catch(() => {});
        return;
      }
      void showViewport(bounds, () => revision === request);
    };
    const schedule = () => {
      if (frame === undefined) frame = window.requestAnimationFrame(sync);
    };
    const observer = new window.ResizeObserver(schedule);
    observer.observe(host);
    window.addEventListener("resize", schedule);
    window.addEventListener("scroll", schedule, true);
    schedule();
    return () => {
      revision++;
      observer.disconnect();
      window.removeEventListener("resize", schedule);
      window.removeEventListener("scroll", schedule, true);
      if (frame !== undefined) window.cancelAnimationFrame(frame);
      void browser.setVisible(scope, false).catch(() => {});
    };
  }, [browser, hidden, scope, hasTab, showViewport]);

  function tabButton(id: string) {
    return Array.from(tabs.current?.querySelectorAll<HTMLButtonElement>('[role="tab"]') ?? [])
      .find(button => button.dataset.tabId === id);
  }

  function openLink(link?: BoardLink) {
    onSelectTarget({
      kind: "browser", itemId: item?.itemId, title: item?.title, url: link?.url ?? "",
      linkLabel: link?.label, provider: link?.provider, externalId: link?.externalId, linkKind: link?.kind,
    });
  }

  function removeLink(url: string, fallback?: BoardLink) {
    const removed = tabList.filter(tab => tabMatches(tab, url));
    for (const tab of removed) {
      void browser?.closeTab(scope, tab.tabId).catch(() => setActionError("The browser could not close the unlinked tab."));
    }
    if (current ? removed.includes(current) : linkedUrl === url) {
      openLink(fallback);
    } else if (linkedUrl === url) {
      onSelectTarget({ kind: "browser", itemId: item?.itemId, title: item?.title, url: displayUrl, tabId });
    }
  }

  function activate(id: string) {
    setManaging(false);
    setActionError("");
    tabButton(id)?.focus();
    void browser?.activateTab(scope, id).catch(() => setActionError("The desktop browser could not activate this tab."));
  }

  function closeTab(id: string) {
    if (!snapshot || !browser) return;
    const list = snapshot.tabs;
    const index = list.findIndex(tab => tab.tabId === id);
    const next = id === tabId ? list[index + 1]?.tabId ?? list[index - 1]?.tabId : tabId;
    if (next) tabButton(next)?.focus();
    setActionError("");
    void browser.closeTab(scope, id).catch(() => setActionError("The desktop browser could not close this tab."));
  }

  function run(action: keyof Pick<BrowserApi, "back" | "forward" | "reload" | "stop" | "openExternal" | "clearSession" | "toggleDevTools">) {
    if (!browser || !tabId) return;
    setActionError("");
    const operation = action === "clearSession" ? browser.clearSession(scope) : browser[action](scope, tabId);
    void operation.catch(() => setActionError("The desktop browser could not complete this action."));
  }

  function submitAddress() {
    const url = normalizeBrowserInput(draft ?? displayUrl);
    if (!url) {
      setActionError("Enter a valid HTTP or HTTPS address.");
      return;
    }
    setActionError("");
    setManaging(false);
    setDraft(undefined);
    if (!browser) {
      onSelectTarget({ kind: "browser", url });
      return;
    }
    const operation = tabId ? browser.navigate(scope, tabId, url) : browser.openUrl(scope, url);
    void operation.catch(() => setActionError("The desktop browser could not navigate to this address."));
  }

  const unlinkedReason = "No ticket, PR, or report URL is linked to this item yet.";
  const idleReason = item && !target.url ? unlinkedReason : target.missingReason || "Enter an address to open a page.";
  const reason = readOnlyStandby ? idleReason : current?.reason || (!browser ? "The embedded browser is unavailable here. " +
    (displayUrl ? "Open the page in your system browser." : idleReason) : !displayUrl ? idleReason : "Loading the page…");

  return <section ref={section} className="stage-pane right-split browser-split" aria-label="Browser panel"
    onKeyDown={event => {
      if (hidden || event.altKey || event.shiftKey || event.metaKey === event.ctrlKey || event.key.toLowerCase() !== "l") return;
      event.preventDefault();
      event.stopPropagation();
      focusAddress();
    }}>
    <div className="browser-tabbar" role="tablist" aria-label="Browser tabs">
      <div ref={tabs} className="browser-tabs">
        {!browser && <div className="browser-tab-item" data-active="true">
          <button type="button" role="tab" aria-selected="true" id={panelId + "-fallback"} aria-controls={panelId} title={fallbackLabel}>
            <span className="browser-tab-label">{fallbackLabel}</span>
          </button>
        </div>}
        {tabList.map((tab, index, list) => {
          const selected = tab.tabId === tabId;
          const lazy = tab.status === "idle" && !!tab.url;
          const label = tabLabel(tab);
          return <div className="browser-tab-item" key={tab.tabId} data-active={selected} data-lazy={lazy}>
            <button type="button" role="tab" id={panelId + "-" + tab.tabId} data-tab-id={tab.tabId} aria-selected={selected} aria-controls={panelId}
              aria-busy={tab.isLoading} tabIndex={selected ? 0 : -1} title={lazy ? `Load ${label} on selection` : label}
              onClick={() => activate(tab.tabId)}
              onKeyDown={event => {
                if (event.key !== "ArrowLeft" && event.key !== "ArrowRight") return;
                event.preventDefault();
                const next = (index + (event.key === "ArrowLeft" ? -1 : 1) + list.length) % list.length;
                activate(list[next].tabId);
              }}>
              {lazy && <span className="browser-tab-lazy-dot" aria-hidden="true" />}
              {tab.isLoading && <span className="browser-tab-loading" aria-hidden="true" />}
              <span className="browser-tab-label">{label}</span>
            </button>
            <button type="button" className="browser-tab-close" aria-label={`Close tab ${label}`} tabIndex={selected ? 0 : -1}
              onClick={event => { event.stopPropagation(); closeTab(tab.tabId); }}><Icon name="close" size={14} /></button>
          </div>;
        })}
      </div>
      <button type="button" className="btn btn-ghost btn-xs browser-tab-new" aria-label="New tab"
        disabled={!browser || tabLimitReached} title={tabLimitReached ? "Maximum 16 tabs open" : "New tab"}
        onClick={() => { setManaging(false); setActionError(""); void createBlank(); }}>+</button>
      {showLinkToggle && <button type="button" className="btn btn-xs browser-link-toggle"
        aria-expanded={standby} aria-controls={panelId} onClick={() => setManaging(!standby)}>
        {standby ? "Back to page" : "Manage links"}
      </button>}
    </div>
    <div className="browser-toolbar">
      <div className="browser-actions" role="group" aria-label="Browser navigation">
        <button className="btn btn-ghost btn-xs" type="button" aria-label="Back" title="Back"
          disabled={!current?.canGoBack} onClick={() => run("back")}><Icon name="arrow-left" /></button>
        <button className="btn btn-ghost btn-xs" type="button" aria-label="Forward" title="Forward"
          disabled={!current?.canGoForward} onClick={() => run("forward")}><Icon name="arrow-right" /></button>
        {current?.isLoading
          ? <button className="btn btn-ghost btn-xs" type="button" aria-label="Stop loading" title="Stop loading"
              onClick={() => run("stop")}><Icon name="stop" /></button>
          : <button className="btn btn-ghost btn-xs" type="button" aria-label="Reload" title="Reload"
              disabled={!current?.url} onClick={() => run("reload")}><Icon name="refresh" /></button>}
      </div>
      <form className="browser-url-bar" onSubmit={event => { event.preventDefault(); submitAddress(); }}>
        <input ref={address} className="browser-url-text" aria-label="Address" placeholder="Enter an address" spellCheck={false}
          autoComplete="off" value={draft ?? displayUrl}
          onChange={event => { setDraft(event.currentTarget.value); setActionError(""); }}
          onKeyDown={event => {
            if (event.key !== "Escape") return;
            event.preventDefault();
            event.stopPropagation();
            setDraft(undefined);
            setActionError("");
          }} />
      </form>
      <div className="browser-actions" role="group" aria-label="Browser controls">
        {externalUrl && (!browser || !tabId)
          ? <a className="btn btn-ghost btn-xs" aria-label="Open in External Browser" title="Open in External Browser"
              data-external-link={safeHttpsUrl(externalUrl) ? "true" : undefined} href={externalUrl} target="_blank" rel="noopener noreferrer"
              onClick={event => {
                event.preventDefault();
                void browserPreference.openExternal(externalUrl);
              }}>
              <ActionIcon name="external" /></a>
          : <button className="btn btn-ghost btn-xs" type="button" aria-label="Open in External Browser" title="Open in External Browser"
              disabled={!externalUrl} onClick={() => run("openExternal")}><ActionIcon name="external" /></button>}
        <button className="btn btn-ghost btn-xs" type="button" aria-label="Toggle DevTools" aria-pressed={!!current?.devToolsOpen}
          title="Toggle DevTools" disabled={!browser || !current?.url} onClick={() => run("toggleDevTools")}><ActionIcon name="devTools" /></button>
        <button className="btn btn-ghost btn-xs" type="button" aria-label="Clear browser session" title="Clear browser session"
          disabled={!browser || !tabId} onClick={() => run("clearSession")}><ActionIcon name="clear" /></button>
      </div>
    </div>
    {!standby && browser && tabId && <FindSlot key={JSON.stringify([scope, tabId, displayUrl, current?.status])}
      area="page" start={startFind} restore={origin => {
        if (origin === section.current) void browser.focusTab(scope, tabId).catch(() => {});
        else origin?.focus({ preventScroll: true });
      }} />}
    {actionError && <p className="inline-alert" role="alert">{actionError}</p>}
    <div id={panelId} ref={viewport} role="tabpanel" aria-labelledby={!browser ? panelId + "-fallback" : tabId ? panelId + "-" + tabId : undefined} className="browser-viewport-host"
      data-overlay-count={overlayCount} data-dragging-split={isDraggingSplit ? "true" : "false"} data-native-hidden={hidden ? "true" : "false"}>
      {(!ready || standby) && <div className="standby-card">
        <div className="tier-row">
          <strong>{item?.title || target.title || "Linked web resource"}</strong>
          {item && <WorkItemState state={item.state} />}
        </div>
        {item?.meta.description && <p className="muted-copy">{item.meta.description}</p>}
        {editing ? <>
          {!item.links.length && <p className="muted-copy">{unlinkedReason}</p>}
          <BoardItemLinks key={`${item.sessionId}:${item.itemId}`} client={linkClient} item={item}
            tabs={tabList} activeTabId={tabId}
            onSendQuickPrompt={onSendQuickPrompt} onOpen={openLink} onRemove={removeLink} />
        </> : <>
          {target.provider && <div className="dim-copy">Source: {target.provider}{target.externalId && ` · ${target.externalId}`}</div>}
          {externalUrl && <div className="dim-copy mono">{externalUrl}</div>}
          <p className="muted-copy" role="status">{reason}</p>
          {browser && current?.status === "failed" &&
            <button type="button" className="btn btn-xs" onClick={() => run("reload")}>Retry</button>}
        </>}
      </div>}
    </div>
  </section>;
}
