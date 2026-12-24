import { createContext, useContext, useState, type ReactNode } from "react";
import { browserPreference } from "./browser-preference";
import { externalBrowserName, routeBrowserLink, type LinkAction } from "./browser-preference-api";
import { ContextMenu, type ContextMenuItem } from "./context-menu";
import type { Notify } from "./toast-stack";
import type { BrowserSplitTarget } from "./workspace-sidebar";

export const MarkdownLinks = createContext<{
  onSelectSplit(target: BrowserSplitTarget): void;
  notify: Notify;
} | null>(null);

export function MarkdownLink({ href, children }: { href: string; children: ReactNode }) {
  const session = useContext(MarkdownLinks);
  const [menu, setMenu] = useState<{ x: number; y: number; trigger: HTMLAnchorElement } | null>(null);

  function open(anchor: HTMLAnchorElement, action: LinkAction) {
    const route = routeBrowserLink(href, browserPreference.getState().mode, !!session, action);
    if (!route) return;
    if (route.kind === "split") {
      session?.onSelectSplit({ kind: "browser", url: route.url, title: anchor.textContent?.trim() || route.url });
    } else {
      void browserPreference.openExternal(route.url);
    }
  }

  function items(anchor: HTMLAnchorElement) {
    const { mode, externalBrowser } = browserPreference.getState();
    const route = routeBrowserLink(href, mode, !!session, "split");
    const choices: ContextMenuItem[] = [];
    if (route?.kind === "split") choices.push({
      id: "split", label: "Open in Troupe split pane", onSelect: () => open(anchor, "split"),
    });
    const name = route?.kind === "system" ? "System default" : externalBrowserName(externalBrowser);
    choices.push({ id: "external", label: "Open in " + name, onSelect: () => open(anchor, "external") },
      { id: "copy", label: "Copy link address", onSelect: async () => {
        try { await navigator.clipboard.writeText(href); }
        catch { session?.notify("Unable to copy the link.", "error", href); }
      } });
    return choices;
  }

  return <>
    <a href={href} target="_blank" rel="noopener noreferrer" onClick={event => {
      if (event.defaultPrevented) return;
      event.preventDefault();
      open(event.currentTarget, event.altKey ? "alternate" : "click");
    }} onContextMenu={event => {
      event.preventDefault();
      setMenu({ x: event.clientX, y: event.clientY, trigger: event.currentTarget });
    }}>{children}</a>
    {menu && <ContextMenu {...menu} label="Link actions" items={items(menu.trigger)} onClose={() => setMenu(null)} />}
  </>;
}
