import { createContext, useCallback, useContext, useRef, useState } from "react";
import { domFind, type FindCount, type FindSession, type StartFind } from "./dom-find";
import { useEscapeHandler } from "./escape-stack";
import { Icon } from "./icons";
import { findShortcut, type FindShortcut } from "./shortcut-keys";

type Area = "conversation" | "board" | "explorer" | "file" | "archive" | "project" | "settings" | "terminal" | "page";
interface Target {
  host: HTMLElement;
  origin: HTMLElement | null;
  id: number;
  view: string;
}

function findHost(target: Element | null) {
  const region = target?.closest(".pane-screen, .pane-leaf, .mosaic-tile, .right-sidebar, .main") ?? document.querySelector(".shell .main");
  return region?.querySelector<HTMLElement>("[data-find-host]:not([inert] *)");
}

export function useWorkspaceFind(mac: boolean, view: string) {
  const [target, setTarget] = useState<Target>();
  const navigate = useRef<(step: "next" | "previous") => void>(null);
  const nextId = useRef(0);
  const last = useRef<Element | null>(null);
  const close = useCallback((host?: HTMLElement) => {
    setTarget(current => !host || current?.host === host ? undefined : current);
  }, []);
  if (target && target.view !== view) setTarget(undefined);

  const open = useCallback((source?: Element | null, action: FindShortcut = "open") => {
    if (document.querySelector("dialog[open]")) return false;
    const origin = source && source !== document.body ? source
      : last.current?.isConnected ? last.current : document.activeElement;
    const host = findHost(origin);
    if (!host) return false;
    const input = host.querySelector<HTMLInputElement>("[data-find-bar] input");
    if (input) {
      input.focus();
      if (action === "open") input.select();
      else navigate.current?.(action);
    } else {
      setTarget({ id: ++nextId.current, view, host, origin: origin instanceof window.HTMLElement ? origin : null });
    }
    return true;
  }, [view]);

  const bind = useCallback((shell: HTMLDivElement | null) => {
    if (!shell) return;
    const doc = shell.ownerDocument;
    const remember = (event: Event) => {
      if (event.target instanceof window.Element && !event.target.closest("dialog")) {
        last.current = event.target.closest(".explorer-panel") ?? event.target;
      }
    };
    const shortcut = (event: KeyboardEvent) => {
      if (event.defaultPrevented || event.isComposing || event.keyCode === 229 || findShortcut(event, mac) !== "open") return;
      if (open(event.target instanceof window.Element ? event.target : null)) {
        event.preventDefault();
        event.stopPropagation();
      }
    };
    doc.addEventListener("focusin", remember, true);
    doc.addEventListener("pointerdown", remember, true);
    doc.addEventListener("keydown", shortcut, true);
    return () => {
      doc.removeEventListener("focusin", remember, true);
      doc.removeEventListener("pointerdown", remember, true);
      doc.removeEventListener("keydown", shortcut, true);
    };
  }, [mac, open]);
  return { target, open, close, mac, navigate, bind };
}

export const FindContext = createContext<ReturnType<typeof useWorkspaceFind> | null>(null);

interface FindProps {
  area: Area;
  start?: StartFind;
  selection?(): string;
  restore?(origin: HTMLElement | null): void;
}

export function FindSlot(props: FindProps) {
  const find = useContext(FindContext);
  const host = useRef<HTMLDivElement>(null);
  const target = find?.target;
  const close = find?.close;
  const bind = useCallback((slot: HTMLDivElement | null) => {
    host.current = slot;
    if (slot) return () => close?.(slot);
  }, [close]);
  return <div ref={bind} data-find-host={props.area} onClick={event => event.stopPropagation()} onPointerDown={event => event.stopPropagation()}>
    {target && target.host === host.current && <FindBar key={target.id} {...props} target={target} />}
  </div>;
}

function FindBar({ area, target, start, selection: selected, restore }: FindProps & { target: Target }) {
  const { mac, close, navigate: guestNavigation } = useContext(FindContext)!;
  const [closing, setClosing] = useState(false);
  const [query, setQuery] = useState(() => {
    const selection = window.getSelection();
    const root = target.host.nextElementSibling;
    const text = selected?.() ?? (selection && root?.contains(selection.anchorNode) && root.contains(selection.focusNode)
      ? selection.toString() : "");
    return text.length <= 120 && !/[\r\n]/.test(text) ? text : "";
  });
  const [matchCase, setMatchCase] = useState(false);
  const [{ current, total, limited, status }, report] = useState<FindCount>({ current: 0, total: 0 });
  const session = useRef<FindSession>(null);
  const attach = useCallback((input: HTMLInputElement | null) => {
    if (!input) return;
    const controller = start ? start(report) : domFind(target.host, report);
    const visibility = new window.MutationObserver(() => {
      if (target.host.closest("[inert]")) close(target.host);
    });
    for (let parent = target.host.parentElement; parent; parent = parent.parentElement) {
      visibility.observe(parent, { attributes: true, attributeFilter: ["inert"] });
    }
    session.current = controller;
    input.focus({ preventScroll: true });
    input.closest(".mosaic-tile")?.scrollIntoView({ block: "nearest" });
    if (input.value) {
      controller.search(input.value, false);
      input.select();
    }
    return () => {
      visibility.disconnect();
      controller.dispose();
      session.current = null;
    };
  }, [target, start, close]);
  const jump = useCallback((step: "next" | "previous") => {
    if (query) session.current?.search(query, matchCase, step);
  }, [query, matchCase]);
  const bindKeys = useCallback((bar: HTMLDivElement | null) => {
    if (!bar) return;
    const doc = bar.ownerDocument;
    const navigate = (event: KeyboardEvent) => {
      if (event.defaultPrevented || event.isComposing || event.keyCode === 229 || document.querySelector("dialog[open]")) return;
      if (!(event.target instanceof window.Element) || !event.target.closest(".main, .right-sidebar")
        || findHost(event.target) !== target.host) return;
      const step = event.key === "Enter" && event.target === bar.querySelector("input") && !event.metaKey && !event.ctrlKey && !event.altKey
        ? event.shiftKey ? "previous" : "next" : findShortcut(event, mac);
      if (!step || step === "open") return;
      event.preventDefault();
      event.stopPropagation();
      jump(step);
    };
    guestNavigation.current = jump;
    doc.addEventListener("keydown", navigate, true);
    return () => {
      guestNavigation.current = null;
      doc.removeEventListener("keydown", navigate, true);
    };
  }, [mac, jump, guestNavigation, target.host]);
  const finishClosing = useCallback((bar: HTMLDivElement | null) => {
    if (!bar) return;
    const timer = window.setTimeout(() => close(target.host), 240);
    return () => window.clearTimeout(timer);
  }, [close, target.host]);
  function dismiss() {
    if (window.matchMedia("(prefers-reduced-motion: no-preference)").matches) setClosing(true);
    else close();
    if (restore) return restore(target.origin);
    target.origin?.focus({ preventScroll: true });
    if (!target.origin || document.activeElement !== target.origin || target.origin === document.body) {
      const root = target.host.nextElementSibling;
      if (root instanceof window.HTMLElement) {
        if (!root.hasAttribute("tabindex")) root.tabIndex = -1;
        root.focus({ preventScroll: true });
      }
    }
  }
  useEscapeHandler(!closing, dismiss);

  const label = "Find in " + area;
  const message = !query ? "" : status === "pending" ? "Searching…" : status === "error" ? "Find failed" : "No matches";
  const count = (current ? current + " / " : "") + total + (limited ? "+" : "");
  const announcement = (current ? current + " of " : "") + (limited ? current ? "at least " : "At least " : "")
    + total + (total === 1 ? " match" : " matches");
  return <div ref={closing ? finishClosing : bindKeys} data-find-bar={closing ? undefined : ""} className="find-bar" inert={closing}
    onAnimationEnd={() => { if (closing) close(target.host); }}>
    <Icon name="search" size={14} />
    <input ref={closing ? null : attach} role="searchbox" aria-label={label} placeholder={label} autoComplete="off" spellCheck={false}
      value={query} onChange={event => {
        setQuery(event.target.value);
        session.current?.search(event.target.value, matchCase);
      }} />
    <span className="find-count" data-empty={query && !total && !status || undefined} aria-hidden="true">{total ? count : <span>{message}</span>}</span>
    <span className="sr-only" role="status" aria-live="polite" aria-atomic="true">
      {total ? announcement : message}
    </span>
    <button type="button" aria-pressed={matchCase} aria-label="Match case" title="Match case"
      onClick={() => {
        setMatchCase(!matchCase);
        session.current?.search(query, !matchCase);
      }}>Aa</button>
    <button type="button" disabled={!total} aria-label="Previous match" title="Previous match (Shift+Enter)" onClick={() => jump("previous")}>
      <Icon name="chevron-up" size={14} />
    </button>
    <button type="button" disabled={!total} aria-label="Next match" title="Next match (Enter)" onClick={() => jump("next")}>
      <Icon name="chevron-down" size={14} />
    </button>
    <button type="button" aria-label="Close find" title="Close find (Esc)" onClick={dismiss}><Icon name="close" size={14} /></button>
  </div>;
}
