import "./dom";
import assert from "node:assert/strict";
import test, { type TestContext } from "node:test";
import { act, useRef } from "react";
import { createRoot } from "react-dom/client";
import { QuoteBar, SelectionQuote } from "../src/composer-quote";
import { ControlClient } from "../src/control-client";
import { FlowMessage } from "../src/conversation-flow";
import { editMessage, unsentMessages } from "../src/conversation-drafts";
import type { ConversationQuote } from "../src/generated/contract";
import { FakeControl } from "./fake-control";
import { sessionScenario } from "./session-scenario";
import { button, openWorkspace, press } from "./workspace-dom";

const sessionId = "session:demo";
const quoted = { entryId: 'entry:"]', author: "Manager", excerpt: "Quoted text" };

async function history(t: TestContext, managerText = " Talk **about** this. ") {
  const host = document.body.appendChild(document.createElement("div"));
  const root = createRoot(host);
  const client = new ControlClient(new FakeControl().open, "quotes");
  const quotes: ConversationQuote[] = [];
  let removals = 0;
  function History({ enabled = true, quote = quoted }: { enabled?: boolean; quote?: ConversationQuote }) {
    const scroll = useRef<HTMLElement>(null);
    const onQuote = enabled ? (value: ConversationQuote) => { quotes.push(value); } : undefined;
    return <div data-quote-session={sessionId}>
      <section ref={scroll} className="conversation-scroll">
        <FlowMessage entryId={quoted.entryId} sessionId={sessionId} client={client} createdAt="2025-12-08T19:55:00"
          content={{ kind: "manager", text: managerText, options: [] }} />
        <FlowMessage entryId="user" sessionId={sessionId} client={client} createdAt="2025-12-08T19:55:00"
          content={{ kind: "user", text: "Reply text", quote: quoted }} />
        <FlowMessage entryId="report" sessionId={sessionId} client={client} createdAt="2025-12-08T19:55:00"
          content={{ kind: "roleReport", paneId: "RD", text: "Result", fileIds: [] }} />
        <SelectionQuote scroll={scroll} onQuote={onQuote} />
      </section>
      <QuoteBar sessionId={sessionId} quote={quote} onRemove={() => { removals++; }} />
    </div>;
  }
  const render = (enabled = true, quote: ConversationQuote = quoted) => act(async () => root.render(<History enabled={enabled} quote={quote} />));
  await render();
  t.after(() => act(() => { root.unmount(); host.remove(); document.getSelection()?.removeAllRanges(); }));
  const entries = [...host.querySelectorAll<HTMLElement>("[data-entry-id]")];
  const scroll = host.querySelector<HTMLElement>(".conversation-scroll")!;
  const popup = () => document.querySelector<HTMLButtonElement>(".selection-quote");
  return { host, render, entries, scroll, popup, quotes, removals: () => removals };
}

test("message actions show local time and icon-only Copy with temporary feedback and no Reply", async t => {
  const { entries, render, quotes } = await history(t);
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const copied = t.mock.method(window.navigator.clipboard, "writeText", async () => {});
  assert.equal(entries[0].querySelector(".message-actions"), null);
  await act(async () => entries[0].focus());
  await press(entries[0], "Copy");
  assert.deepEqual(copied.mock.calls[0].arguments, [" Talk **about** this. "]);
  assert.ok(button(entries[0], "Copied"));
  await act(async () => t.mock.timers.tick(1600));
  assert.ok(button(entries[0], "Copy"));
  for (const entry of entries) {
    await act(async () => entry.focus());
    const time = entry.querySelector("time");
    assert.ok(time, "Show the local send time on User, Manager and Role messages");
    assert.equal(time.textContent, "Dec 8, 7:55 PM");
    assert.match(time.title, /2025/);
    assert.ok(button(entry, "Copy").querySelector("svg"));
    assert.equal(entry.querySelector(".message-actions [role=tooltip]")?.textContent, "Copy");
    assert.equal(entry.querySelectorAll(".message-actions button").length, 1);
    assert.equal(entry.querySelector('[aria-label="Reply"]'), null);
  }
  assert.deepEqual(quotes, []);
  await render(false);
  await act(async () => entries[0].dispatchEvent(new window.MouseEvent("mouseover", { bubbles: true })));
  assert.ok(button(entries[0], "Copy"));
  assert.ok(![...entries[0].querySelectorAll("button")].some(item => item.textContent === "Reply"));
  copied.mock.mockImplementation(async () => { throw Error("Denied"); });
  await press(entries[0], "Copy");
  assert.ok(button(entries[0], "Copy failed"));
});

test("copying an attachment-only message uses filenames without modifying the Session draft", async t => {
  const scenario = sessionScenario();
  scenario.update({ name: "Quotes" });
  const file = (name: string) => ({ id: name, name, kind: "file" as const, mimeType: "text/plain", remotePath: "/" + name, sizeBytes: 3 });
  scenario.control.emit({ kind: "conversationAppended", entry: { id: "files", sessionId, turnId: "turn:1", createdAt: "2026-12-08T12:00:00Z",
    content: { kind: "user", text: "", attachments: [file("a.txt"), file("b.txt")] } } });
  const { view } = await openWorkspace(t, scenario.control);
  const entry = view.querySelector<HTMLElement>('[data-entry-id="files"]')!;
  await act(async () => editMessage(sessionId, "Keep this draft"));
  await act(async () => entry.focus());
  const copied = t.mock.method(window.navigator.clipboard, "writeText", async () => {});
  await press(entry, "Copy");
  assert.deepEqual(copied.mock.calls[0].arguments, ["a.txt\nb.txt"]);
  assert.ok(entry.querySelector("time"));
  const draft = unsentMessages.getState()[sessionId];
  assert.equal(draft.text, "Keep this draft");
  assert.equal(draft.quote, undefined);
  await act(async () => scenario.update({ phase: "archived" }));
  await act(async () => entry.focus());
  assert.ok(entry.querySelector(".message-actions"));
  assert.ok(![...entry.querySelectorAll("button")].some(item => item.textContent === "Reply"));
  unsentMessages.setState({}, true);
});

test("historical and draft quotes jump only to loaded entries in their Session, replay a short highlight and allow cancellation", async t => {
  const { host, entries, render, removals } = await history(t);
  const [source] = entries;
  const scroll = t.mock.method(source, "scrollIntoView", () => {});
  const other = document.body.insertBefore(document.createElement("div"), host);
  other.dataset.quoteSession = "session:other";
  const decoy = other.appendChild(document.createElement("article"));
  decoy.dataset.entryId = quoted.entryId;
  const wrong = t.mock.method(decoy, "scrollIntoView", () => {});
  t.after(() => other.remove());
  const block = host.querySelector<HTMLButtonElement>(".history-quote")!;
  assert.equal(block.parentElement?.classList.contains("conversation-bubble"), true);
  assert.match(block.textContent!, /ManagerQuoted text/);
  const bar = host.querySelector(".composer-quote-bar")!;
  assert.equal(bar.querySelector("strong")?.textContent, "Replying to Manager");
  for (const target of [button(bar, "Go to quoted message"), block]) {
    await act(async () => target.click());
    assert.equal(source.classList.contains("quote-highlight"), true);
    await act(async () => source.dispatchEvent(new window.AnimationEvent("animationend", { animationName: "quote-flash", bubbles: true })));
    assert.equal(source.classList.contains("quote-highlight"), false);
  }
  assert.equal(scroll.mock.callCount(), 2);
  await render(true, { ...quoted, entryId: "missing" });
  await press(bar, "Go to quoted message");
  assert.equal(scroll.mock.callCount(), 2);
  assert.equal(wrong.mock.callCount(), 0);
  assert.equal(host.querySelector('[role="status"], [role="alert"]'), null);
  await press(bar, "Remove quote");
  assert.equal(removals(), 1);
  await render(true, { author: "RD", excerpt: "External quote" });
  assert.equal(bar.querySelector("blockquote")?.textContent, "Replying to RDExternal quote");
});

test("selection quotes are scoped to one visible message, fit the viewport and close on scroll, blank clicks, Escape or overlays", async t => {
  const { scroll, popup, entries, quotes, render } = await history(t);
  const text = entries[0].querySelector("strong:not(.msg-manager-name)")!.firstChild!;
  const user = entries[1].querySelector("[data-quote-text]")!.firstChild!;
  const outside = document.body.appendChild(document.createElement("span"));
  outside.textContent = "sidebar";
  t.after(() => outside.remove());
  const selection = document.getSelection()!;
  t.mock.method(scroll, "getBoundingClientRect", () => new window.DOMRect(20, 60, 250, 170));
  let bounds = new window.DOMRect(254, 110, 44, 18);
  t.mock.method(window.Range.prototype, "getBoundingClientRect", () => bounds);
  const select = (start: Node = text, end: Node = text, length = 5) => act(() => {
    const range = document.createRange();
    range.setStart(start, 0);
    range.setEnd(end, length);
    selection.removeAllRanges();
    selection.addRange(range);
    document.dispatchEvent(new window.Event("selectionchange"));
  });
  await select();
  const quote = popup()!;
  assertPosition(quote, 214, 80);
  assert.equal(quote.dispatchEvent(new window.MouseEvent("mousedown", { bubbles: true, cancelable: true })), false);
  await act(async () => quote.click());
  assert.deepEqual(quotes, [{ entryId: quoted.entryId, author: "Manager", excerpt: "about" }]);
  assert.equal(popup(), null);

  await select();
  await act(async () => scroll.dispatchEvent(new window.Event("scroll")));
  assert.equal(popup(), null);
  await select();
  await act(async () => document.body.dispatchEvent(new window.PointerEvent("pointerdown", { bubbles: true })));
  assert.equal(popup(), null);
  await select();
  await act(async () => outside.click());
  assert.equal(popup(), null);
  await select();
  const esc = new window.KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true });
  await act(async () => document.dispatchEvent(esc));
  assert.ok(esc.defaultPrevented);
  assert.equal(popup(), null);
  await select();
  await render(false);
  assert.equal(popup(), null);
  await render();
  await select(text, user, 3);
  assert.equal(popup(), null);
  await select(user, outside.firstChild!, 3);
  assert.equal(popup(), null);
  await select(text, text, 0);
  assert.equal(popup(), null);
  await act(async () => document.body.dispatchEvent(new window.CompositionEvent("compositionstart", { bubbles: true })));
  await select();
  assert.equal(popup(), null);
  await act(async () => document.body.dispatchEvent(new window.CompositionEvent("compositionend", { bubbles: true })));
  bounds = new window.DOMRect(30, 250, 60, 16);
  await select();
  assert.equal(popup(), null);
});

test("a drag ending in message padding keeps Quote through its click and ordinary blank clicks dismiss it", async t => {
  const { scroll, popup, entries, quotes } = await history(t);
  const body = entries[1].querySelector<HTMLElement>("[data-quote-text]")!;
  const padding = body.parentElement!;
  const outside = document.body.appendChild(document.createElement("div"));
  t.after(() => outside.remove());
  t.mock.method(scroll, "getBoundingClientRect", () => new window.DOMRect(0, 0, 400, 400));
  t.mock.method(window.Range.prototype, "getBoundingClientRect", () => new window.DOMRect(60, 60, 70, 20));
  async function drag() {
    await act(async () => {
      body.dispatchEvent(new window.PointerEvent("pointerdown", { bubbles: true }));
      const range = document.createRange();
      range.selectNodeContents(body);
      document.getSelection()!.removeAllRanges();
      document.getSelection()!.addRange(range);
      document.dispatchEvent(new window.Event("selectionchange"));
      padding.dispatchEvent(new window.MouseEvent("mouseup", { bubbles: true }));
    });
    assert.ok(popup());
  }
  const clickPadding = () => act(async () => padding.dispatchEvent(new window.MouseEvent("click", { bubbles: true, detail: 1 })));
  await drag();
  await clickPadding();
  assert.ok(popup());
  await act(async () => popup()!.click());
  assert.deepEqual(quotes, [{ entryId: "user", author: "User", excerpt: "Reply text" }]);
  await drag();
  await clickPadding();
  await clickPadding();
  assert.equal(popup(), null);
  await drag();
  await act(async () => outside.click());
  assert.equal(popup(), null);
  await drag();
  await act(async () => padding.dispatchEvent(new window.PointerEvent("pointerdown", { bubbles: true })));
  assert.equal(popup(), null);
  await clickPadding();
  assert.equal(popup(), null);
});

test("selection ownership follows the actual characters across paragraphs, toolbar and message edges", async t => {
  const { scroll, popup, entries, quotes } = await history(t, "First **paragraph**.\n\n```ts\nhello()\n```");
  t.mock.method(scroll, "getBoundingClientRect", () => new window.DOMRect(0, 0, 400, 400));
  t.mock.method(window.Range.prototype, "getBoundingClientRect", () => new window.DOMRect(60, 60, 70, 20));
  const first = entries[0].querySelector("[data-quote-text] p")!.firstChild!;
  const toolbar = entries[0].querySelector(".markdown-code-toolbar span")!;
  const code = entries[0].querySelector("pre code")!.firstChild!;
  const user = entries[1].querySelector("[data-quote-text]")!.firstChild!;
  await act(async () => entries[1].focus());
  const copy = button(entries[1], "Copy");
  const select = (start: Node, end: Node, offset: number) => act(() => {
    const range = document.createRange();
    range.setStart(start, 0);
    range.setEnd(end, offset);
    document.getSelection()!.removeAllRanges();
    document.getSelection()!.addRange(range);
    document.dispatchEvent(new window.Event("selectionchange"));
  });
  for (const end of [toolbar, toolbar.firstChild!]) {
    await select(first, end, 0);
    assert.ok(popup());
    await act(async () => popup()!.click());
    assert.deepEqual(quotes.at(-1), { entryId: quoted.entryId, author: "Manager", excerpt: "First paragraph." });
  }
  const time = entries[1].querySelector("time")!;
  await select(user, time, 0);
  assert.ok(popup());
  await act(async () => popup()!.click());
  assert.deepEqual(quotes.at(-1), { entryId: "user", author: "User", excerpt: "Reply text" });
  await select(user, time.firstChild!, 1);
  assert.equal(popup(), null);
  await select(user, copy.querySelector("[role=tooltip]")!.firstChild!, 1);
  assert.equal(popup(), null);
  await select(first, toolbar.firstChild!, 1);
  assert.equal(popup(), null);
  await select(first, code, 2);
  assert.equal(popup(), null);
  await select(code, user, 1);
  assert.equal(popup(), null);
});

function rect(left: number, top: number, width: number, height = 18) {
  return new window.DOMRect(left, top, width, height);
}

function rectList(rectangles: DOMRect[]): DOMRectList {
  return Object.assign([...rectangles], { item: (index: number) => rectangles[index] ?? null });
}

function extendSelection(first: Text, start: number, last: Node, end: number, backward = false) {
  return act(() => {
    const selection = document.getSelection()!;
    if (backward) selection.setBaseAndExtent(last, end, first, start);
    else selection.setBaseAndExtent(first, start, last, end);
    document.dispatchEvent(new window.Event("selectionchange"));
  });
}

function assertPosition(popup: HTMLButtonElement | null, left: number, top: number) {
  assert.ok(popup);
  assert.equal(parseFloat(popup.style.left), left);
  assert.equal(parseFloat(popup.style.top), top);
}

const firstLine = rect(65, 105, 88);
const lastLine = rect(48, 170, 64);
const visibleLines = [rect(40, -30, 80), firstLine, lastLine, rect(55, 290, 90)];
const quotePositions = [
  { name: "forward single-line selection", lines: [firstLine], left: 157, top: 75 },
  { name: "backward single-line selection", lines: [firstLine], backward: true, left: 65, top: 75 },
  { name: "forward multiline selection", lines: [firstLine, lastLine], left: 116, top: 140 },
  { name: "backward multiline selection", lines: [firstLine, lastLine], backward: true, left: 65, top: 75 },
  { name: "selection at the right edge", lines: [rect(290, 105, 28)], left: 264, top: 75 },
  { name: "selection at the top edge", lines: [rect(75, 7, 63)], left: 142, top: 29 },
  { name: "forward selection with offscreen lines", lines: visibleLines, left: 116, top: 140 },
  { name: "backward selection with offscreen lines", lines: visibleLines, backward: true, left: 65, top: 75 },
  { name: "selection without client rects", lines: [], left: 182, top: 61 },
];

for (const example of quotePositions) {
  test("Quote follows the focus of a " + example.name, async t => {
    const { scroll, popup, entries } = await history(t, "First line.\n\nLast line.");
    t.mock.method(scroll, "getBoundingClientRect", () => rect(20, 0, 300, 260));
    t.mock.method(window.Range.prototype, "getClientRects", () => rectList(example.lines));
    t.mock.method(window.Range.prototype, "getBoundingClientRect", () => rect(40, 91, 138, 100));
    const paragraphs = entries[0].querySelectorAll("[data-quote-text] p");
    const first = paragraphs[0].firstChild as Text;
    const last = example.lines.length > 1 ? paragraphs[1].firstChild as Text : first;
    await extendSelection(first, 3, last, first === last ? 5 : 1, example.backward);
    assertPosition(popup(), example.left, example.top);
  });
}

test("a triple-click ending at the toolbar anchors Quote to the last selected text rectangle", async t => {
  const { scroll, popup, entries, quotes } = await history(t, "Selected **text**\n\n```ts\nhello()\n```");
  const paragraph = entries[0].querySelector("[data-quote-text] p")!;
  const first = paragraph.firstChild as Text;
  const last = paragraph.querySelector("strong")!.firstChild as Text;
  const toolbar = entries[0].querySelector(".markdown-code-toolbar span")!;
  t.mock.method(scroll, "getBoundingClientRect", () => rect(20, 0, 340, 300));
  t.mock.method(window.Range.prototype, "getClientRects", function (this: Range) {
    if (this.comparePoint(last, last.length) > 0) return rectList([firstLine]);
    const lines = [firstLine, lastLine, rect(210, 220, 0), rect(215, 225, 30, 0)];
    if (toolbar.contains(this.endContainer)) lines.push(rect(220, 230, 40));
    return rectList(lines);
  });
  t.mock.method(window.Range.prototype, "getBoundingClientRect", () => rect(40, 70, 250, 170));
  await extendSelection(first, 0, toolbar, 0);
  assertPosition(popup(), 116, 140);
  await act(async () => popup()!.click());
  assert.deepEqual(quotes.at(-1), { entryId: quoted.entryId, author: "Manager", excerpt: "Selected text" });
});

test("selection across inline file links and Role mentions remains quotable while toolbar controls stay excluded", async t => {
  const host = document.body.appendChild(document.createElement("div"));
  const root = createRoot(host);
  const client = new ControlClient(new FakeControl().open, "quotes-inline");
  const quotes: ConversationQuote[] = [];
  const pane = {
    id: "pane:rd",
    shortId: "rd",
    sessionId,
    worktreeId: "wt:demo",
    machineId: "machine:primary",
    name: "rd-1",
    role: { roleId: "role:rd", agent: "rd-1" },
    automaticModel: false,
    handoffHistory: [],
    state: { kind: "known" as const, activity: { kind: "idle" as const } },
  };
  function View() {
    const scroll = useRef<HTMLElement>(null);
    return <section ref={scroll} className="conversation-scroll">
      <FlowMessage
        entryId="entry:inline"
        sessionId={sessionId}
        client={client}
        panes={[pane]}
        onOpenPane={() => {}}
        onOpenFileLink={() => {}}
        content={{ kind: "manager", text: "Check [delivery-phase1.md](delivery-phase1.md) with @rd-1 now.\n\n```ts\nconst ok = true;\n```", options: [] }}
      />
      <SelectionQuote scroll={scroll} onQuote={quote => quotes.push(quote)} />
    </section>;
  }
  await act(async () => root.render(<View />));
  t.after(() => act(() => { root.unmount(); host.remove(); document.getSelection()?.removeAllRanges(); }));
  const scroll = host.querySelector<HTMLElement>(".conversation-scroll")!;
  t.mock.method(scroll, "getBoundingClientRect", () => rect(0, 0, 400, 300));
  t.mock.method(window.Range.prototype, "getBoundingClientRect", () => rect(60, 80, 120, 18));
  const p = host.querySelector("[data-quote-text] p")!;
  const first = p.firstChild as Text;
  const last = p.lastChild as Text;
  await extendSelection(first, 0, last, last.length);
  const popup = document.querySelector<HTMLButtonElement>(".selection-quote")!;
  assert.ok(popup);
  await act(async () => popup.click());
  assert.deepEqual(quotes, [{
    entryId: "entry:inline",
    author: "Manager",
    excerpt: "Check delivery-phase1.md with @rd-1 now.",
  }]);

  const toolbarLang = host.querySelector(".markdown-code-toolbar span")!.firstChild as Text;
  await extendSelection(first, 0, toolbarLang, toolbarLang.length);
  assert.equal(document.querySelector(".selection-quote"), null,
    "Selections overlapping .markdown-code-toolbar must stay excluded from quoting.");

  const copyBtn = host.querySelector(".markdown-code-toolbar button")!.firstChild as Text;
  await extendSelection(copyBtn, 0, copyBtn, copyBtn.length);
  assert.equal(document.querySelector(".selection-quote"), null,
    "Selections inside code toolbar buttons must stay excluded from quoting.");
});

test("selection quotes exclude .markdown-table-copy-zone status text while keeping table cells quotable", async t => {
  const { scroll, popup, entries, quotes } = await history(t, "Lead paragraph.\n\n| Col |\n| --- |\n| Cell value |");
  t.mock.method(scroll, "getBoundingClientRect", () => rect(0, 0, 400, 400));
  t.mock.method(window.Range.prototype, "getBoundingClientRect", () => rect(60, 60, 70, 20));
  const previous = Object.getOwnPropertyDescriptor(navigator, "clipboard");
  Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText: async () => {} } });
  t.after(() => {
    if (previous) Object.defineProperty(navigator, "clipboard", previous);
    else Reflect.deleteProperty(navigator, "clipboard");
  });
  const select = (start: Node, end: Node, offset: number) => act(() => {
    const range = document.createRange();
    range.setStart(start, 0);
    range.setEnd(end, offset);
    document.getSelection()!.removeAllRanges();
    document.getSelection()!.addRange(range);
    document.dispatchEvent(new window.Event("selectionchange"));
  });

  const lead = entries[0].querySelector("[data-quote-text] p")!.firstChild!;
  assert.equal(entries[0].querySelectorAll(".markdown-table-toolbar").length, 0, "Remove .markdown-table-toolbar from rendered Markdown tables.");
  const zone = entries[0].querySelector(".markdown-table-copy-zone");
  assert.ok(zone, "Render .markdown-table-copy-zone for table quoting exclusion check.");
  const actions = zone.querySelector(":scope > .markdown-table-actions");
  assert.ok(actions, "Wrap Copy and Expand buttons in .markdown-table-actions inside .markdown-table-copy-zone.");
  const copyBtn = actions.querySelector<HTMLButtonElement>(":scope > button.markdown-table-copy")!;
  const expandBtn = actions.querySelector<HTMLButtonElement>(":scope > button.markdown-table-expand")!;
  assert.ok(copyBtn && expandBtn && expandBtn.textContent === "");
  const status = zone.querySelector<HTMLElement>(':scope > [role="status"]')!;
  const cell = entries[0].querySelector("tbody td")!.firstChild!;

  await select(cell, cell, cell.textContent!.length);
  assert.ok(popup());
  await act(async () => popup()!.click());
  assert.deepEqual(quotes.at(-1), { entryId: quoted.entryId, author: "Manager", excerpt: "Cell value" });

  await act(async () => { copyBtn.click(); await Promise.resolve(); });
  assert.equal(status.textContent, "Copied");

  await select(status.firstChild!, status.firstChild!, status.textContent.length);
  assert.equal(Boolean(popup()), false, "Exclude .markdown-table-copy-zone status text from selection quotes.");

  await select(lead, status.firstChild!, 2);
  assert.equal(Boolean(popup()), false, "Exclude selections crossing into .markdown-table-copy-zone status text.");

  await select(lead, cell, 4);
  assert.equal(Boolean(popup()), false, "Exclude selections crossing active .markdown-table-copy-zone between paragraph and table cells.");

  await select(lead, status, 0);
  assert.ok(popup());
  await act(async () => popup()!.click());
  assert.deepEqual(quotes.at(-1), { entryId: quoted.entryId, author: "Manager", excerpt: "Lead paragraph." });
});
