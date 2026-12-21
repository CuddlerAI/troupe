import { useRef, useState } from "react";
import type { BrowserTabState } from "./browser-api";
import { safeBrowserUrl } from "./browser-url";
import type { ControlClient } from "./control-client";
import { safeHttpsUrl } from "./external-link";
import type { BoardItem, BoardLink } from "./generated/contract";
import { RpcError } from "./rpc";
import { boardLinksToOptions } from "./workspace-sidebar";

function boardLinkUrl(raw: string) {
  return safeHttpsUrl(safeBrowserUrl(raw));
}

function linkablePage(tabs: BrowserTabState[], activeTabId: string | undefined, links: BoardLink[]) {
  const linked = new Set(links.map(link => link.url));
  const pages = tabs.flatMap(tab => {
    const url = boardLinkUrl(tab.url);
    if (!url || tab.status !== "ready" || tab.isLoading) return [];
    return [{ tab, linked: linked.has(url) || linked.has(safeBrowserUrl(tab.sourceUrl) ?? "") }];
  });
  const active = pages.find(page => page.tab.tabId === activeTabId);
  if (!active) return;
  return active.linked ? pages.find(page => !page.linked)?.tab : active.tab;
}

function pageTitle(page: BrowserTabState) {
  const url = new URL(page.url);
  return page.title.trim() || url.host + url.pathname;
}

function invalidParams(err: unknown): err is RpcError {
  return err instanceof RpcError && err.code === -32602;
}

const versionConflict = /version (?:mismatch|conflict)/iu;

export function BoardItemLinks({ client, item, tabs, activeTabId, onSendQuickPrompt, onOpen, onRemove }: {
  client: ControlClient;
  item: BoardItem;
  tabs: BrowserTabState[];
  activeTabId?: string;
  onSendQuickPrompt?(text: string): Promise<void>;
  onOpen(link: BoardLink): void;
  onRemove(url: string, fallback?: BoardLink): void;
}) {
  const form = useRef<HTMLFormElement>(null);
  const pending = useRef(false);
  const [busy, setBusy] = useState(false);
  const [draft, setDraft] = useState("");
  const [label, setLabel] = useState("");
  const [error, setError] = useState("");
  const [sent, setSent] = useState(false);
  const { sessionId, itemId, version } = item;
  const links = boardLinksToOptions(item.links);
  const page = linkablePage(tabs, activeTabId, links);

  async function run(work: () => Promise<void>, onError: (err: unknown) => void | Promise<void>) {
    if (pending.current) return;
    pending.current = true;
    setBusy(true);
    setSent(false);
    setError("");
    try {
      await work();
    } catch (err) {
      if (form.current) await onError(err);
    } finally {
      pending.current = false;
      if (form.current) setBusy(false);
    }
  }

  function addLink(url: string, label?: string) {
    return run(async () => {
      const normalized = boardLinkUrl(url);
      if (!normalized) {
        setError("Enter a valid HTTPS link to a ticket, PR, or report.");
        return;
      }
      const result = await client.linkItem({ sessionId, itemId, url, ...(label ? { label } : {}), expectedVersion: version });
      const current = form.current && client.applyBoardItem(result);
      if (!current) return;
      setDraft("");
      setLabel("");
      const added = boardLinksToOptions(current.links).find(link => link.url === normalized);
      if (added) onOpen(added);
    }, err => {
      if (!invalidParams(err)) {
        setError("Could not add the link. Check your connection and try again.");
        return;
      }
      if (versionConflict.test(err.message)) {
        setError("This work item changed. Check the latest links and try again.");
        return client.loadBoard(sessionId, { force: true });
      }
      setError("Link rejected. Check the URL and the latest work item, then try again.");
    });
  }

  function removeLink(url: string) {
    return run(async () => {
      const result = await client.unlinkItem({ sessionId, itemId, url, expectedVersion: version });
      const current = form.current && client.applyBoardItem(result);
      if (!current) return;
      const next = boardLinksToOptions(current.links);
      if (next.some(link => link.url === url)) return;
      const index = links.findIndex(link => link.url === url);
      onRemove(url, next[index] ?? next[0]);
    }, err => {
      setError("Could not remove the link. Check the latest work item and try again.");
      if (invalidParams(err)) return client.loadBoard(sessionId, { force: true });
    });
  }

  function askManager() {
    if (!onSendQuickPrompt) return;
    return run(async () => {
      await onSendQuickPrompt(`Please link the ticket and PR to board work item ${JSON.stringify(itemId)}. Check the URLs before adding them.`);
      if (form.current) setSent(true);
    }, () => setError("Could not confirm delivery. Check the Manager conversation before retrying."));
  }

  return <form ref={form} className="item-link-form" onSubmit={event => {
    event.preventDefault();
    void addLink(draft.trim(), label.trim());
  }}>
    <input className="input" aria-label="Link URL" placeholder="https://…" autoComplete="off" spellCheck={false}
      value={draft} disabled={busy} onChange={event => { setDraft(event.currentTarget.value); setError(""); }} />
    <div className="item-link-row">
      <input className="input" aria-label="Link label" placeholder="Label (optional)" autoComplete="off"
        value={label} disabled={busy} onChange={event => { setLabel(event.currentTarget.value); setError(""); }} />
      <button type="submit" className="btn btn-primary btn-sm" disabled={busy}>Add link</button>
    </div>
    {error && <p className="field-error" role="alert">{error}</p>}
    {page && <div className="item-link-row">
      <button type="button" className="btn btn-sm" disabled={busy} onClick={() => void addLink(page.url)}>
        {page.tabId === activeTabId ? "Link current page" : "Link open page"}
      </button>
      <span className="dim-copy item-link-preview" title={page.url}>{pageTitle(page)}</span>
    </div>}
    {!links.length && onSendQuickPrompt && <div className="item-link-row">
      <button type="button" className="btn btn-sm" disabled={busy} onClick={() => void askManager()}>Ask Manager to link</button>
      {sent && <span className="dim-copy" role="status">Request sent.</span>}
    </div>}
    {links.map(link => <div className="item-link-row item-link-entry" key={link.url}>
      <button type="button" disabled={busy} onClick={() => onOpen(link)}>
        <strong>{link.label}</strong>
        <span className="dim-copy">{link.url}</span>
      </button>
      <button type="button" className="btn btn-xs" disabled={busy}
        aria-label={links.some(other => other !== link && other.label === link.label)
          ? `Remove ${link.label} (${link.url})` : `Remove ${link.label}`}
        onClick={() => void removeLink(link.url)}>Remove</button>
    </div>)}
  </form>;
}
