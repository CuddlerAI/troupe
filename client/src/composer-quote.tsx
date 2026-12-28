import { useEffect, useRef, useState, type ReactNode, type RefObject } from "react";
import { createPortal } from "react-dom";
import { Icon } from "./icons";
import { messageTime } from "./message-edit";
import { normalizeQuoteExcerpt } from "./conversation-quote-data";
import { useEscapeHandler } from "./escape-stack";
import type { ConversationQuote } from "./generated/contract";

type OnQuote = (quote: ConversationQuote) => void;

export function MessageEntry({ id, author, text, createdAt, onEdit, editor, children }: {
  id?: string; author: string; text: string; createdAt?: string; onEdit?: () => void; editor?: ReactNode; children: ReactNode;
}) {
  const [feedback, setFeedback] = useState("");
  const [hovered, setHovered] = useState(false);
  const [focused, setFocused] = useState(false);
  const actionable = !!id && !!text.trim();
  const generation = useRef(0);
  const timer = useRef<ReturnType<typeof setTimeout>>(undefined);
  useEffect(() => {
    setFeedback("");
    return () => { generation.current += 1; clearTimeout(timer.current); };
  }, [id, text]);
  async function copy() {
    const attempt = ++generation.current;
    clearTimeout(timer.current);
    let result = "Copied";
    try { await window.navigator.clipboard.writeText(text); } catch { result = "Copy failed"; }
    if (attempt !== generation.current) return;
    setFeedback(result);
    timer.current = setTimeout(() => setFeedback(""), 1500);
  }
  const showActions = actionable && !editor && (hovered || focused);
  const time = showActions && createdAt ? messageTime(createdAt, new Date()) : undefined;
  const copied = feedback === "Copied";
  return <article className="quote-entry" data-entry-id={id} data-entry-author={author}
    tabIndex={actionable ? 0 : undefined}
    onMouseEnter={() => setHovered(true)} onMouseLeave={() => setHovered(false)}
    onFocus={() => setFocused(true)} onBlur={event => {
      if (!(event.relatedTarget instanceof window.Node) || !event.currentTarget.contains(event.relatedTarget)) setFocused(false);
    }}
    onAnimationEnd={event => {
      if (event.target === event.currentTarget && event.animationName === "quote-flash") event.currentTarget.classList.remove("quote-highlight");
    }}>
    {editor ?? children}
    {showActions && <div className="message-actions" role="group" aria-label="Message actions">
      {time && <time dateTime={createdAt} title={time.title}>{time.label}</time>}
      <button type="button" aria-live="polite" aria-label={feedback || "Copy"} data-feedback={feedback || undefined} onClick={() => void copy()}>
        <Icon name={copied ? "check" : "copy"} size={14} />
        <span role="tooltip">{feedback || "Copy"}</span>
      </button>
      {onEdit && <button type="button" aria-label="Edit message" onClick={onEdit}>
        <Icon name="edit" size={14} /><span role="tooltip">Edit message</span>
      </button>}
    </div>}
  </article>;
}

export function QuoteLink({ quote, sessionId, history }: { quote: ConversationQuote; sessionId: string; history?: boolean }) {
  const content = <><strong>{history ? quote.author : `Replying to ${quote.author}`}</strong><span>{quote.excerpt}</span></>;
  const className = history ? "history-quote" : "draft-quote-source";
  if (!quote.entryId) return <blockquote className={className}>{content}</blockquote>;
  return <button type="button" className={className} aria-label="Go to quoted message" aria-description={quote.author + ": " + quote.excerpt}
    title={quote.excerpt} onClick={event => {
      const scope = event.currentTarget.closest<HTMLElement>("[data-quote-session]");
      if (!scope || scope.dataset.quoteSession !== sessionId) return;
      const target = [...scope.querySelectorAll<HTMLElement>("[data-entry-id]")]
        .find(node => node.dataset.entryId === quote.entryId && node.closest("[data-quote-session]") === scope);
      if (!target) return;
      target.classList.remove("quote-highlight");
      target.scrollIntoView({ block: "center", inline: "nearest" });
      target.getBoundingClientRect();
      target.classList.add("quote-highlight");
    }}>{content}</button>;
}

export function QuoteBar({ quote, sessionId, disabled = false, onRemove }: {
  quote?: ConversationQuote | null; sessionId: string; disabled?: boolean; onRemove(): void;
}) {
  if (!quote) return null;
  return <div className="composer-quote-bar" role="group" aria-label="Reply quote">
    <QuoteLink quote={quote} sessionId={sessionId} />
    <button className="quote-remove" type="button" aria-label="Remove quote" disabled={disabled} onClick={onRemove}><Icon name="close" size={14} /></button>
  </div>;
}

const excludedQuoteText = "button, input, textarea, [contenteditable], .markdown-code-toolbar, .markdown-table-copy-zone";

function textOwner(node: Node) {
  const el = node instanceof window.Element ? node : node.parentElement;
  if (el?.closest(excludedQuoteText)) return null;
  return el?.closest<HTMLElement>("[data-quote-text]") ?? null;
}

function boundaryText(doc: Document, range: Range, edge: "start" | "end") {
  const atEnd = edge === "end";
  const container = atEnd ? range.endContainer : range.startContainer;
  const offset = atEnd ? range.endOffset : range.startOffset;
  if (container instanceof window.Text && (atEnd ? offset > 0 : offset < container.length)) return container;
  const walker = doc.createTreeWalker(range.commonAncestorContainer, window.NodeFilter.SHOW_TEXT);
  const nextChild = container.childNodes[offset];
  if (nextChild) {
    walker.currentNode = nextChild;
    if (!atEnd && nextChild instanceof window.Text && nextChild.length) return nextChild;
  } else {
    let last = container;
    while (last.lastChild) last = last.lastChild;
    walker.currentNode = last;
    if (atEnd && last !== container && last instanceof window.Text && last.length) return last;
  }
  let node: Node | null;
  while ((node = atEnd ? walker.previousNode() : walker.nextNode())) {
    if (node instanceof window.Text && node.length) return node;
  }
  return null;
}

function selectedTextRange(view: HTMLElement, range: Range) {
  if (!view.contains(range.startContainer)) return null;
  const common = range.commonAncestorContainer;
  if (common instanceof window.Text) return textOwner(common) ? range : null;
  const first = boundaryText(view.ownerDocument, range, "start");
  const last = boundaryText(view.ownerDocument, range, "end");
  const owner = first && textOwner(first);
  if (!owner || !last || !view.contains(owner) || owner !== textOwner(last)) return null;
  const body = view.ownerDocument.createRange();
  body.setStart(first, first === range.startContainer ? range.startOffset : 0);
  body.setEnd(last, last === range.endContainer ? range.endOffset : last.length);
  const scope = body.commonAncestorContainer;
  const excluded = scope instanceof window.Element && [...scope.querySelectorAll(excludedQuoteText)]
    .some(control => control.textContent && body.intersectsNode(control));
  return excluded ? null : body;
}

function selectionQuote(view: HTMLElement) {
  const selection = view.ownerDocument.getSelection();
  if (!selection?.anchorNode || !selection.focusNode || selection.rangeCount !== 1 || selection.isCollapsed) return null;
  const range = selectedTextRange(view, selection.getRangeAt(0));
  if (!range) return null;
  const entry = range.startContainer.parentElement?.closest<HTMLElement>("[data-entry-id]");
  if (!entry?.dataset.entryId || !entry.dataset.entryAuthor) return null;
  const excerpt = normalizeQuoteExcerpt(selection.toString());
  if (!excerpt) return null;
  const bounds = view.getBoundingClientRect();
  const left = Math.max(4, bounds.left), right = Math.min(window.innerWidth - 4, bounds.right);
  const top = Math.max(4, bounds.top), bottom = Math.min(window.innerHeight - 4, bounds.bottom);
  const width = 56, height = 26, gap = 4;
  if (bottom <= top || right - left < width) return null;
  const rects = Array.from(range.getClientRects?.() ?? []);
  if (!rects.length) rects.push(range.getBoundingClientRect());
  const visible = rects.filter(rect => rect.width > 0 && rect.height > 0 && rect.right > left && rect.left < right &&
    rect.bottom > top && rect.top < bottom);
  const anchor = view.ownerDocument.createRange();
  anchor.setStart(selection.anchorNode, selection.anchorOffset);
  anchor.collapse(true);
  const backward = anchor.comparePoint(selection.focusNode, selection.focusOffset) < 0;
  const focus = backward ? visible[0] : visible.at(-1);
  if (!focus) return null;
  const x = backward ? focus.left : focus.right + gap;
  const above = Math.max(focus.top, top) - gap - height;
  const y = above >= 4 ? above : Math.min(focus.bottom, bottom) + gap;
  if (y + height > window.innerHeight - 4) return null;
  return {
    quote: { entryId: entry.dataset.entryId, author: entry.dataset.entryAuthor, excerpt },
    style: { left: Math.max(left, Math.min(x, right - width)), top: y, width, height },
  };
}

export function SelectionQuote({ scroll, syncedScroll, onQuote }: {
  scroll: RefObject<HTMLElement | null>;
  syncedScroll?: RefObject<{ top: number }>;
  onQuote?: OnQuote;
}) {
  const [selected, setSelected] = useState<ReturnType<typeof selectionQuote>>(null);
  const button = useRef<HTMLButtonElement>(null);
  const enabled = !!onQuote;
  useEscapeHandler(enabled && !!selected, () => {
    scroll.current?.ownerDocument.getSelection()?.removeAllRanges();
    setSelected(null);
  });
  useEffect(() => {
    setSelected(null);
    const view = scroll.current;
    if (!enabled || !view) return;
    const doc = view.ownerDocument;
    let composing = false;
    let pointerInText = false;
    let keepSelectionClick = false;
    const hide = () => setSelected(null);
    const current = () => composing ? null : selectionQuote(view);
    const refresh = () => setSelected(current());
    const onScroll = (event: Event) => {
      if (event.target === view && syncedScroll?.current.top === view.scrollTop) {
        setSelected(previous => previous && current());
      } else hide();
    };
    const pointerDown = (event: PointerEvent) => {
      const target = event.target;
      keepSelectionClick = false;
      pointerInText = event.button === 0 && target instanceof window.Node && view.contains(target) && !!textOwner(target);
      if (!(target instanceof window.Node) || !button.current?.contains(target)) hide();
    };
    const mouseUp = () => {
      const result = current();
      keepSelectionClick = pointerInText && !!result;
      pointerInText = false;
      setSelected(result);
    };
    const blankClick = (event: MouseEvent) => {
      const completedSelection = keepSelectionClick && event.detail > 0;
      keepSelectionClick = false;
      if (completedSelection) return;
      const target = event.target;
      if (!(target instanceof window.Element) || (!textOwner(target) && !button.current?.contains(target))) hide();
    };
    const startComposition = () => { composing = true; hide(); };
    const endComposition = () => { composing = false; };
    const resize = window.ResizeObserver ? new window.ResizeObserver(() => {
      setSelected(previous => previous && current());
    }) : null;
    resize?.observe(view);
    doc.addEventListener("selectionchange", refresh);
    view.addEventListener("mouseup", mouseUp);
    doc.addEventListener("pointerdown", pointerDown, true);
    doc.addEventListener("click", blankClick, true);
    doc.addEventListener("compositionstart", startComposition, true);
    doc.addEventListener("compositionend", endComposition, true);
    doc.addEventListener("focusout", endComposition, true);
    window.addEventListener("scroll", onScroll, true);
    window.addEventListener("resize", hide);
    return () => {
      resize?.disconnect();
      doc.removeEventListener("selectionchange", refresh);
      view.removeEventListener("mouseup", mouseUp);
      doc.removeEventListener("pointerdown", pointerDown, true);
      doc.removeEventListener("click", blankClick, true);
      doc.removeEventListener("compositionstart", startComposition, true);
      doc.removeEventListener("compositionend", endComposition, true);
      doc.removeEventListener("focusout", endComposition, true);
      window.removeEventListener("scroll", onScroll, true);
      window.removeEventListener("resize", hide);
    };
  }, [scroll, syncedScroll, enabled]);
  if (!selected || !onQuote) return null;
  return createPortal(<button ref={button} className="selection-quote" type="button" style={selected.style}
    onMouseDown={event => event.preventDefault()} onClick={() => {
      const view = scroll.current;
      const current = view && selectionQuote(view);
      setSelected(null);
      if (!current) return;
      view.ownerDocument.getSelection()?.removeAllRanges();
      onQuote(current.quote);
    }}>Quote</button>, document.body);
}
