export interface FindCount {
  current: number | null;
  total: number;
  limited?: boolean;
  status?: "pending" | "error";
}
export type StartFind = (report: (count: FindCount) => void) => FindSession;
export interface FindSession {
  search(query: string, matchCase: boolean, step?: "next" | "previous"): void;
  dispose(): void;
}

const exclude = "[data-find-bar], [hidden], [inert], [aria-hidden=true], .sr-only, .explorer-notice, .explorer-error, input, textarea, select, script, style, svg, dialog, .xterm";

function matches(root: Element, query: string, matchCase: boolean) {
  const ranges: Range[] = [];
  if (!query) return ranges;
  const pattern = new RegExp(query.replace(/[.*+?^${}()|[\]\\]/g, "\\$&"), matchCase ? "gu" : "giu");
  let text = "";
  const parts: { node: Text; offset: number }[] = [];
  function flush() {
    if (!text) return;
    let index = 0;
    for (const match of text.matchAll(pattern)) {
      const end = match.index + match[0].length;
      while (parts[index + 1]?.offset <= match.index) index++;
      const range = document.createRange();
      range.setStart(parts[index].node, match.index - parts[index].offset);
      while (parts[index + 1]?.offset < end) index++;
      range.setEnd(parts[index].node, end - parts[index].offset);
      ranges.push(range);
    }
    text = "";
    parts.length = 0;
  }
  function visit(el: Element) {
    if (el.matches(exclude)) return;
    const style = window.getComputedStyle(el);
    if (style.display === "none" || style.visibility === "hidden" || style.opacity === "0") return;
    const block = el.tagName === "BR" || style.display && !style.display.startsWith("inline") && style.display !== "contents";
    if (block) flush();
    const closed = el.matches("details:not([open])");
    for (const child of el.childNodes) {
      if (closed && child.nodeName !== "SUMMARY") continue;
      if (child instanceof window.Text && child.length) {
        parts.push({ node: child, offset: text.length });
        text += child.data;
      } else if (child instanceof window.Element) visit(child);
    }
    if (block) flush();
  }
  visit(root);
  flush();
  return ranges;
}

function reveal(range: Range, root: Element, scrolling: Set<HTMLElement>) {
  if (!range.getBoundingClientRect) return;
  const rect = range.getBoundingClientRect();
  const behavior = window.matchMedia("(prefers-reduced-motion: reduce)").matches ? "instant" : "smooth";
  let top = rect.top;
  let left = rect.left;
  for (let el = range.startContainer.parentElement; el && root.contains(el); el = el.parentElement) {
    if (el.scrollHeight <= el.clientHeight && el.scrollWidth <= el.clientWidth) continue;
    const style = window.getComputedStyle(el);
    const box = el.getBoundingClientRect();
    const inset = parseFloat(style.scrollPaddingTop) || 0;
    let dy = 0;
    let dx = 0;
    if (/auto|scroll/.test(style.overflowY) && (top < box.top + inset || top + rect.height > box.bottom - 4)) {
      dy = top - box.top - inset - Math.max(0, (el.clientHeight - inset - rect.height) / 2);
    }
    if (/auto|scroll/.test(style.overflowX) && (left < box.left || left + rect.width > box.right)) {
      dx = left - box.left - Math.max(0, (el.clientWidth - rect.width) / 2);
    }
    if (dx || dy) {
      top -= Math.min(el.scrollHeight - el.clientHeight - el.scrollTop, Math.max(-el.scrollTop, dy));
      left -= Math.min(el.scrollWidth - el.clientWidth - el.scrollLeft, Math.max(-el.scrollLeft, dx));
      if (behavior === "smooth") scrolling.add(el);
      el.scrollBy({ top: dy, left: dx, behavior });
    }
  }
}

export function domFind(host: HTMLElement, report: (count: FindCount) => void): FindSession {
  let ranges: Range[] = [];
  let index = 0;
  let text = "";
  let sensitive = false;
  let frame: number | undefined;
  const highlights = window.CSS?.highlights;
  const scrolling = new Set<HTMLElement>();
  function cancelScroll() {
    for (const el of scrolling) el.scrollTo({ top: el.scrollTop, left: el.scrollLeft, behavior: "instant" });
    scrolling.clear();
  }
  function clear() {
    highlights?.delete("find-match");
    highlights?.delete("find-current");
  }
  function activate(scroll: boolean) {
    const range = ranges[index];
    if (range && highlights && window.Highlight) highlights.set("find-current", new window.Highlight(range));
    if (scroll) cancelScroll();
    if (scroll && range && host.nextElementSibling) reveal(range, host.nextElementSibling, scrolling);
    report({ current: range ? index + 1 : 0, total: ranges.length });
  }
  function rebuild(keep: boolean) {
    const previous = keep && ranges[index];
    clear();
    ranges = host.nextElementSibling ? matches(host.nextElementSibling, text, sensitive) : [];
    const retained = previous ? ranges.findIndex(range => range.startContainer === previous.startContainer
      && range.startOffset === previous.startOffset) : -1;
    index = retained >= 0 ? retained : keep && ranges.length ? Math.min(index, ranges.length - 1) : 0;
    if (highlights && window.Highlight && ranges.length) {
      const all = new window.Highlight();
      for (const range of ranges) all.add(range);
      highlights.set("find-match", all);
    }
    activate(retained < 0);
  }
  const observer = new window.MutationObserver(records => {
    if (!text || frame !== undefined || records.every(record => host.contains(record.target))) return;
    frame = window.requestAnimationFrame(() => {
      frame = undefined;
      rebuild(true);
    });
  });
  observer.observe(host.parentElement!, { subtree: true, childList: true, characterData: true, attributes: true,
    attributeFilter: ["hidden", "open", "aria-hidden", "class", "style", "inert"] });
  return {
    search(query, matchCase, step) {
      if (!step) {
        text = query;
        sensitive = matchCase;
        rebuild(false);
      } else if (ranges.length) {
        index = (index + ranges.length + (step === "previous" ? -1 : 1)) % ranges.length;
        activate(true);
      }
    },
    dispose() {
      cancelScroll();
      observer.disconnect();
      if (frame !== undefined) window.cancelAnimationFrame(frame);
      clear();
    },
  };
}
