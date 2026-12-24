import "./dom";
import assert from "node:assert/strict";
import test, { type TestContext } from "node:test";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { externalClickAction } from "../src/external-link";
import type { ParsedFileLink } from "../src/file-link";
import { Markdown } from "../src/markdown";
import type { Pane } from "../src/generated/contract";

async function render(
  t: TestContext,
  text: string,
  panes: Pane[] = [],
  onOpenPane?: (pane: Pane) => void,
  onOpenFileLink?: (link: ParsedFileLink) => void,
) {
  const view = document.body.appendChild(document.createElement("div"));
  const root = createRoot(view);
  t.after(() => act(() => { root.unmount(); view.remove(); }));
  await act(() => root.render(<Markdown text={text} panes={panes} onOpenPane={onOpenPane} onOpenFileLink={onOpenFileLink} />));
  return view;
}

test("links outside a Session offer external opening and copying without a split action", async t => {
  const view = await render(t, "[Web](https://example.com) [Email](mailto:hi@example.com)");
  for (const link of view.querySelectorAll("a")) {
    const event = new window.MouseEvent("contextmenu", { bubbles: true, cancelable: true });
    await act(async () => { link.dispatchEvent(event); });
    assert.ok(event.defaultPrevented);
    assert.deepEqual([...document.querySelectorAll('[role="menuitem"]')].map(el => el.textContent),
      ["Open in System default", "Copy link address"]);
    await act(async () => { document.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Escape", bubbles: true })); });
  }
});

test("renders report structure, aligned table cells and nested lists without swallowing following paragraphs", async t => {
  const view = await render(t, [
    "# Report", "###### Detail", "**One** and __two__ with *three* and ~~four~~  ", "next", "soft",
    "", "---", "> quoted", "", "- parent", "  3. child", "     continued", "- second", "",
    "Outside", "", "| A | B |", "| :--- | ---: |", "| left\\|pipe | right |",
  ].join("\n"));
  assert.equal(view.querySelector("h1")?.textContent, "Report");
  assert.equal(view.querySelector("h6")?.textContent, "Detail");
  assert.deepEqual([...view.querySelectorAll("strong")].map(el => el.textContent), ["One", "two"]);
  assert.equal(view.querySelector("em")?.textContent, "three");
  assert.equal(view.querySelector("del")?.textContent, "four");
  assert.equal(view.querySelectorAll("br").length, 1);
  assert.match(view.querySelector("p")!.textContent!, /next soft$/);
  assert.ok(view.querySelector("hr"));
  assert.equal(view.querySelector("blockquote")?.textContent, "quoted");
  assert.equal(view.querySelector("ul > li > ol[start='3'] > li")?.textContent, "child continued");
  assert.equal(view.querySelector("ul + p")?.textContent, "Outside");
  assert.deepEqual([...view.querySelectorAll("td")].map(el => [el.textContent, el.style.textAlign]),
    [["left|pipe", "left"], ["right", "right"]]);
});

test("table escapes preserve pipes in inline code and keep the next cell separate", async t => {
  const view = await render(t, [
    "| Shell | Type | Note |", "| --- | --- | --- |",
    "| `a \\| b` | `string \\| null` | OK |", "", "Outside: `a \\| b`",
  ].join("\n"));
  assert.deepEqual([...view.querySelectorAll("td code")].map(code => code.textContent), ["a | b", "string | null"]);
  assert.equal(view.querySelector("td:last-child")?.textContent, "OK");
  assert.equal(view.querySelector("p code")?.textContent, "a \\| b");
});

test("only allowed external URLs become links, raw markup stays text", async t => {
  const raw = '<script>example</script> <img src=x onerror="example">';
  const view = await render(t, [
    "[web](https://example.com/doc_(note)) [http](http://example.com/) [email](mailto:rd@example.com)",
    "[blocked](javascript:void(0)) [data](data:text/plain,test) [file](file:///etc/example) [relative](/docs)",
    raw,
  ].join("\n"));
  const links = [...view.querySelectorAll("a")];
  assert.deepEqual(links.map(link => link.href), ["https://example.com/doc_(note)", "http://example.com/", "mailto:rd@example.com"]);
  assert.ok(links.every(link => link.target === "_blank" && link.relList.contains("noopener") && link.relList.contains("noreferrer")));
  assert.equal(view.querySelector("script, img"), null);
  assert.ok(view.textContent?.includes(raw));
});

test("mentions navigate from prose, code copies exactly, links and code contain no mention buttons", async t => {
  const pane = { id: "pane:01", name: "RD.1+", role: { agent: "rd-1" } } as Pane;
  const opened: string[] = [];
  const code = "rd-1\n  RD.1+";
  const copied: string[] = [];
  const previous = Object.getOwnPropertyDescriptor(navigator, "clipboard");
  Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText: async (value: string) => copied.push(value) } });
  t.after(() => {
    if (previous) Object.defineProperty(navigator, "clipboard", previous);
    else Reflect.deleteProperty(navigator, "clipboard");
  });
  const view = await render(t, [
    "@rd-1 **RD.1+** `rd-1` [rd-1](https://example.com) RDx11", "",
    "> RD.1+", "- rd-1", "", "| Role |", "| --- |", "| rd-1 |", "", "```ts", code, "```",
  ].join("\n"), [pane], target => opened.push(target.id));
  const mentions = [...view.querySelectorAll<HTMLElement>(".inline-mention")];
  assert.deepEqual(mentions.map(el => el.textContent), ["@rd-1", "RD.1+", "RD.1+", "rd-1", "rd-1"]);
  assert.ok(mentions.every(el => el.tagName === "SPAN" && el.getAttribute("role") === "button" && el.tabIndex === 0));
  assert.equal(mentions[0].dataset.hasAt, "true");
  assert.equal(mentions[0].querySelector(".inline-mention-prefix")?.textContent, "@",
    "Handwritten @ before a Role mention must be absorbed into .inline-mention so its color, hover underline and click target match auto-prefixed mentions without producing @@.");
  assert.equal(mentions[0].previousSibling, null,
    "Handwritten @ before a Role mention must be absorbed into .inline-mention so its color, hover underline and click target match auto-prefixed mentions without producing @@.");
  assert.equal(view.querySelector("p")?.textContent?.includes("@@"), false);
  assert.deepEqual(mentions.slice(1).map(el => el.dataset.hasAt), [undefined, undefined, undefined, undefined]);
  await act(() => mentions[0].querySelector<HTMLElement>(".inline-mention-prefix")!.click());
  await act(() => mentions[1].click());
  assert.deepEqual(opened, [pane.id, pane.id]);
  assert.equal(view.querySelector("code .inline-mention, a .inline-mention"), null);
  assert.equal(view.querySelector("pre code")?.textContent, code);
  assert.equal(view.querySelector(".markdown-code-toolbar > span")?.textContent, "ts");
  await act(async () => view.querySelector<HTMLButtonElement>(".markdown-code-toolbar button")!.click());
  assert.deepEqual(copied, [code]);
  assert.equal(view.querySelector(".markdown-code-toolbar [role='status']")?.textContent, "Copied");
});

test("formatting and link delimiters treat code spans as literal content", async t => {
  const pane = { id: "rd", name: "RD" } as Pane;
  const view = await render(t, [
    "*Use `x*y + RD` now*",
    "**bold *inner `**RD**`*** then RD",
    "[read `x](https://wrong.example) RD` first](https://example.com)",
    "~~note **bold**~~",
    "[Read `items[0]` here](https://example.com)",
  ].join("\n\n"), [pane], () => {});
  const paragraphs = [...view.querySelectorAll("p")];
  assert.equal(paragraphs[0].querySelector("em code")?.textContent, "x*y + RD");
  assert.equal(paragraphs[1].querySelector("strong em code")?.textContent, "**RD**");
  assert.equal(paragraphs[2].querySelector("a code")?.textContent, "x](https://wrong.example) RD");
  assert.equal(paragraphs[2].querySelector("a")?.href, "https://example.com/");
  assert.equal(paragraphs[3].querySelector("del strong")?.textContent, "bold");
  assert.equal(paragraphs[4].querySelector("a code")?.textContent, "items[0]");
  assert.equal(paragraphs[4].querySelector("a")?.href, "https://example.com/");
  assert.deepEqual([...view.querySelectorAll(".inline-mention")].map(el => el.textContent), ["RD"]);
});

test("strong emphasis preserves literal stars inside globs and formulas", async t => {
  const view = await render(t, "**client/tests/*.test.tsx** and **O(n*m)**");
  assert.deepEqual([...view.querySelectorAll("strong")].map(el => el.textContent), ["client/tests/*.test.tsx", "O(n*m)"]);
  assert.equal(view.querySelector("em"), null);
  assert.equal(view.textContent, "client/tests/*.test.tsx and O(n*m)");
});

test("strong emphasis supports adjacent punctuation and unpaired stars in reports", async t => {
  const examples = [
    ["**Note:**See", "Note:", "Note:See"],
    ["**Result:**Pass", "Result:", "Result:Pass"],
    ["**Note:**foo", "Note:", "Note:foo"],
    ["foo**(bar)**", "(bar)", "foo(bar)"],
    ["**glob *.test.tsx**", "glob *.test.tsx", "glob *.test.tsx"],
    ["**f(*x)**", "f(*x)", "f(*x)"],
    ["**pointer *p**", "pointer *p", "pointer *p"],
    ["**array[*i]**", "array[*i]", "array[*i]"],
  ];
  const view = await render(t, examples.map(([source]) => source).join("\n\n"));
  assert.deepEqual([...view.querySelectorAll("p")].map(p => [p.querySelector("strong")?.textContent, p.textContent]),
    examples.map(([, strong, text]) => [strong, text]));
  assert.equal(view.querySelector("em"), null);
});

test("strong emphasis and italics can open and close on shared star runs", async t => {
  const view = await render(t, ["**a*b*c**", "**bold *inner***", "*a**b***", "***bold italic***", "*foo**", "***x****"].join("\n\n"));
  const paragraphs = [...view.querySelectorAll("p")];
  assert.deepEqual(paragraphs.map(p => p.textContent), ["abc", "bold inner", "ab", "bold italic", "foo*", "x*"]);
  assert.equal(paragraphs[0].querySelector("strong > em")?.textContent, "b");
  assert.equal(paragraphs[1].querySelector("strong > em")?.textContent, "inner");
  assert.equal(paragraphs[2].querySelector("em > strong")?.textContent, "b");
  assert.ok(paragraphs[3].querySelector("em > strong, strong > em"));
  assert.equal(paragraphs[4].querySelector("em")?.textContent, "foo");
  assert.equal(paragraphs[5].querySelector("em strong, strong em")?.textContent, "x");
});

test("nested link labels keep only the innermost link clickable", async t => {
  const view = await render(t, [
    "[outer [inner](https://inner.example)](https://outer.example)",
    "[outer **[inner](https://inner.example)**](https://outer.example)",
    "[next](https://next.example)",
  ].join("\n\n"));
  const paragraphs = [...view.querySelectorAll("p")];
  assert.deepEqual([...view.querySelectorAll("a")].map(link => link.href),
    ["https://inner.example/", "https://inner.example/", "https://next.example/"]);
  assert.deepEqual(paragraphs.map(p => p.textContent), [
    "[outer inner](https://outer.example)", "[outer inner](https://outer.example)", "next",
  ]);
  assert.ok(paragraphs[1].querySelector("strong > a"));
  assert.equal(view.querySelector("a a"), null);
});

test("renders Style A file chips when onOpenFileLink is supplied, keeps external links as anchors and blocks dangerous schemes", async t => {
  const openedFiles: ParsedFileLink[] = [];
  const openedPanes: string[] = [];
  const pane: Pane = {
    id: "pane:rd",
    shortId: "rd",
    sessionId: "session:demo",
    worktreeId: "wt:demo",
    machineId: "machine:primary",
    name: "rd-1",
    role: { roleId: "role:rd", agent: "rd-1" },
    automaticModel: false,
    handoffHistory: [],
    state: { kind: "known", activity: { kind: "idle" } },
  };
  const view = await render(t, [
    "See [PR #371](https://example.com/pull/371) and [delivery-phase1.md](delivery-phase1.md).",
    "- [oss-snapshot-preview](oss-snapshot-preview/)",
    "- [markdown.tsx](client/src/markdown.tsx#L70-L84)",
    "- [explorer.rs:350](crates/trp/src/control/explorer.rs:350)",
    "- [visual-qa.png](visual-qa.png)",
    "- [rd-1 report](rd-1/report.md)",
    "Blocked: [js](javascript:alert(1)) [data](data:text/html,x) [vb](vbscript:1) [tel](tel:12345) [anchor](#top)",
  ].join("\n"), [pane], target => openedPanes.push(target.id), link => openedFiles.push(link));

  const anchors = [...view.querySelectorAll("a")];
  assert.deepEqual(anchors.map(a => a.href), ["https://example.com/pull/371"]);
  assert.equal(view.querySelector('a[href^="file:"]'), null);

  const chips = [...view.querySelectorAll<HTMLElement>('.markdown-file-link[role="button"]')];
  assert.equal(chips.length, 6);
  assert.deepEqual(chips.map(chip => chip.dataset.fileKind), ["file", "folder", "code", "code", "image", "file"]);
  assert.ok(chips.every(chip => chip.tagName === "SPAN" && chip.tabIndex === 0 && chip.querySelector('svg[width="14"][height="14"]')));
  assert.equal(externalClickAction(anchors[0])?.channel, "markdown:openExternal");
  assert.equal(externalClickAction(chips[0]), null);
  assert.equal(externalClickAction(chips[0].querySelector(".markdown-file-link-text")!), null);
  assert.equal(chips[2].querySelector(".markdown-file-link-lines")?.textContent, ":70-84");
  assert.equal(chips[2].getAttribute("title"), "client/src/markdown.tsx:70-84");
  assert.equal(chips[3].querySelector(".markdown-file-link-lines"), null,
    "Do not duplicate the line badge when the link label already includes the line number.");
  assert.equal(chips[5].querySelector(".inline-mention"), null,
    "Do not render nested pane mention buttons inside a file link chip.");

  await act(() => chips[2].click());
  await act(() => chips[5].click());
  assert.deepEqual(openedFiles.map(item => [item.target, item.startLine, item.endLine]), [
    ["client/src/markdown.tsx", 70, 84],
    ["rd-1/report.md", undefined, undefined],
  ]);
  assert.deepEqual(openedPanes, []);
  assert.match(view.textContent ?? "", /\[js\]\(javascript:alert\(1\)\)/);
  assert.match(view.textContent ?? "", /\[tel\]\(tel:12345\)/);
});

test("file links keep leading fragments bound to their icon across plain text, CJK, leading spaces, whitespace-only and nested formatting", async t => {
  const opened: ParsedFileLink[] = [];
  const cjk = "\u9636\u6bb5\u4e00\u4ea4\u4ed8\u62a5\u544a";
  const mixed = "\u6d4b\u8bd5 report.md";
  const view = await render(t, [
    "[client/src/markdown.tsx](client/src/markdown.tsx#L148-L166)",
    "[`client/src/style.css`](client/src/style.css:10-20)",
    "[**important** report](docs/important.md)",
    "[*italic title*](docs/italic.md)",
    "[~~legacy-doc~~](docs/legacy.md)",
    `[${cjk}](docs/phase1.md)`,
    "[  report.md](docs/report.md)",
    "[a.ts](a.ts)",
    "[local](file:///tmp/demo.md)",
    `[${mixed}](docs/mixed.md)`,
    "[   ](docs/blank.md:10)",
    "[   ](docs/blank.md)",
  ].join("\n\n"), [], undefined, link => opened.push(link));

  assert.equal(view.querySelector('a[href^="file:"]'), null);
  const links = [...view.querySelectorAll<HTMLElement>('.markdown-file-link[role="button"]')];
  assert.equal(links.length, 12);

  const inspect = (el: HTMLElement) => {
    const lead = el.querySelector<HTMLElement>(".markdown-file-link-lead")!;
    const texts = [...el.querySelectorAll<HTMLElement>(".markdown-file-link-text")];
    assert.ok(lead.querySelector('svg.markdown-file-link-icon[width="14"][height="14"]'));
    return {
      leadText: lead.textContent,
      restText: texts.slice(1).map(node => node.textContent).join(""),
      lines: el.querySelector(".markdown-file-link-lines")?.textContent ?? null,
      full: el.textContent,
    };
  };

  assert.deepEqual(inspect(links[0]), {
    leadText: "client",
    restText: "/src/markdown.tsx",
    lines: ":148-166",
    full: "client/src/markdown.tsx:148-166",
  });
  assert.deepEqual(inspect(links[1]), {
    leadText: "client",
    restText: "/src/style.css",
    lines: ":10-20",
    full: "client/src/style.css:10-20",
  });
  assert.equal(links[1].querySelector(".markdown-file-link-lead code")?.textContent, "client");
  assert.equal(links[1].querySelectorAll("code").length, 2);

  assert.deepEqual(inspect(links[2]), {
    leadText: "import",
    restText: "ant report",
    lines: null,
    full: "important report",
  });
  assert.equal(links[2].querySelector(".markdown-file-link-lead strong")?.textContent, "import");

  assert.deepEqual(inspect(links[3]), {
    leadText: "italic",
    restText: " title",
    lines: null,
    full: "italic title",
  });
  assert.equal(links[3].querySelector(".markdown-file-link-lead em")?.textContent, "italic");

  assert.deepEqual(inspect(links[4]), {
    leadText: "legacy",
    restText: "-doc",
    lines: null,
    full: "legacy-doc",
  });
  assert.equal(links[4].querySelector(".markdown-file-link-lead del")?.textContent, "legacy");

  assert.deepEqual(inspect(links[5]), {
    leadText: "\u9636\u6bb5",
    restText: "\u4e00\u4ea4\u4ed8\u62a5\u544a",
    lines: null,
    full: cjk,
  });

  assert.deepEqual(inspect(links[6]), {
    leadText: "  report",
    restText: ".md",
    lines: null,
    full: "  report.md",
  });

  assert.deepEqual(inspect(links[7]), {
    leadText: "a.ts",
    restText: "",
    lines: null,
    full: "a.ts",
  });
  assert.equal(links[7].querySelectorAll(".markdown-file-link-text").length, 1);

  assert.equal(externalClickAction(links[8]), null);
  await act(() => links[8].click());
  assert.deepEqual(opened.map(item => item.target), ["/tmp/demo.md"]);

  assert.deepEqual(inspect(links[9]), {
    leadText: "\u6d4b\u8bd5",
    restText: " report.md",
    lines: null,
    full: mixed,
  });

  assert.equal(links[10].querySelector(".markdown-file-link-lead .markdown-file-link-lines")?.textContent, ":10");
  assert.equal(links[10].querySelectorAll(".markdown-file-link-lines").length, 1);
  assert.equal(links[11].querySelector(".markdown-file-link-lead")?.textContent, "   ");
  assert.equal(links[11].querySelector(".markdown-file-link-lines"), null);
});

test("inline file links and mentions trigger on Enter and Space without scroll, repeat re-entrancy or selection hijack", async t => {
  const openedFiles: string[] = [];
  const openedPanes: string[] = [];
  const pane = { id: "pane:rd", name: "rd-1", role: { agent: "rd-1" } } as Pane;
  const view = await render(
    t,
    "Check [report.md](docs/report.md) with rd-1.",
    [pane],
    target => openedPanes.push(target.id),
    link => openedFiles.push(link.target),
  );

  const fileLink = view.querySelector<HTMLElement>('.markdown-file-link[role="button"]')!;
  const mention = view.querySelector<HTMLElement>('.inline-mention[role="button"]')!;

  const dispatchKey = async (target: HTMLElement, init: KeyboardEventInit) => {
    const event = new window.KeyboardEvent("keydown", { bubbles: true, cancelable: true, ...init });
    await act(async () => { target.dispatchEvent(event); });
    return event.defaultPrevented;
  };

  assert.equal(await dispatchKey(fileLink, { key: "Enter" }), true);
  assert.equal(await dispatchKey(fileLink, { key: " " }), true);
  assert.equal(await dispatchKey(fileLink, { key: " ", repeat: true }), true);
  assert.equal(await dispatchKey(fileLink, { key: "Enter", repeat: true }), true);
  assert.equal(await dispatchKey(fileLink, { key: "Enter", ctrlKey: true }), false);
  assert.equal(await dispatchKey(fileLink, { key: " ", shiftKey: true }), false);
  assert.equal(await dispatchKey(fileLink, { key: "a" }), false);
  assert.deepEqual(openedFiles, ["docs/report.md", "docs/report.md"]);

  assert.equal(await dispatchKey(mention, { key: "Enter" }), true);
  assert.equal(await dispatchKey(mention, { key: " " }), true);
  assert.equal(await dispatchKey(mention, { key: " ", repeat: true }), true);
  assert.equal(await dispatchKey(mention, { key: "Enter", metaKey: true }), false);
  assert.deepEqual(openedPanes, ["pane:rd", "pane:rd"]);

  const textNode = fileLink.querySelector(".markdown-file-link-text")!.firstChild!;
  const range = document.createRange();
  range.setStart(textNode, 0);
  range.setEnd(textNode, 3);
  const selection = document.getSelection()!;
  selection.removeAllRanges();
  selection.addRange(range);
  t.after(() => selection.removeAllRanges());
  await act(() => fileLink.click());
  assert.equal(openedFiles.length, 2, "Do not navigate when clicking after dragging a selection inside the link.");

  const mentionText = mention.firstChild!;
  const mentionRange = document.createRange();
  mentionRange.setStart(mentionText, 0);
  mentionRange.setEnd(mentionText, 2);
  selection.removeAllRanges();
  selection.addRange(mentionRange);
  await act(() => mention.click());
  assert.equal(openedPanes.length, 2, "Do not navigate when clicking after dragging a selection inside a Role mention.");
});

test("mentions absorb adjacent @ prefixes into .inline-mention-prefix and prevent @@ across formatting and line-badge boundaries", async t => {
  const opened: string[] = [];
  const rd = { id: "pane:rd", name: "rd-1", role: { agent: "rd-1" } } as Pane;
  const ops = { id: "pane:ops", name: "@ops", role: { agent: "@ops" } } as Pane;
  const view = await render(
    t,
    "Ask @rd-1, \uFF20rd-1, @**rd-1**, **@**rd-1, rd-1, **rd-1**, @ops, and [foo@](docs/foo.md:10)rd-1.",
    [rd, ops],
    target => opened.push(target.id),
    () => {},
  );
  const mentions = [...view.querySelectorAll<HTMLElement>(".inline-mention")];
  assert.deepEqual(
    mentions.map(el => [el.textContent, el.querySelector(".inline-mention-prefix")?.textContent ?? null, el.dataset.hasAt ?? null]),
    [
      ["@rd-1", "@", "true"],
      ["\uFF20rd-1", "\uFF20", "true"],
      ["rd-1", null, "true"],
      ["rd-1", null, "true"],
      ["rd-1", null, null],
      ["rd-1", null, null],
      ["@ops", "@", "true"],
      ["rd-1", null, null],
    ],
    "Handwritten @ before a Role mention must be absorbed into .inline-mention so its color, hover underline and click target match auto-prefixed mentions without producing @@.",
  );
  assert.equal(mentions[0].previousSibling?.textContent, "Ask ",
    "Handwritten @ before a Role mention must be absorbed into .inline-mention so its color, hover underline and click target match auto-prefixed mentions without producing @@.");
  assert.equal(mentions[1].previousSibling?.textContent, ", ");
  assert.equal(view.querySelector("p")?.textContent,
    "Ask @rd-1, \uFF20rd-1, @rd-1, @rd-1, rd-1, rd-1, @ops, and foo@:10rd-1.");
  assert.equal(view.querySelector("p")?.textContent?.includes("@@"), false);

  await act(() => mentions[0].querySelector<HTMLElement>(".inline-mention-prefix")!.click());
  await act(() => mentions[6].querySelector<HTMLElement>(".inline-mention-prefix")!.click());
  assert.deepEqual(opened, ["pane:rd", "pane:ops"]);
});

test("table wraps scroll container, marks wide columns by visible display width, and ignores link URL lengths", async t => {
  const openedFiles: ParsedFileLink[] = [];
  const openedPanes: string[] = [];
  const pane: Pane = {
    id: "pane:qa",
    shortId: "qa",
    sessionId: "session:demo",
    worktreeId: "wt:demo",
    machineId: "machine:primary",
    name: "qa-1",
    role: { roleId: "role:qa", agent: "qa-1" },
    automaticModel: false,
    handoffHistory: [],
    state: { kind: "known", activity: { kind: "idle" } },
  };
  const cjk8 = "\u4e00\u4e8c\u4e09\u56db\u4e94\u516d\u4e03\u516b";
  const cjk9 = cjk8 + "\u4e5d";
  const view = await render(t, [
    "| Short | ASCII18 | CJK8 | CJK9 | Link | File | Long heading column | Fmt | Mention |",
    "| :--- | --- | :---: | ---: | --- | --- | --- | --- | --- |",
    `| 12345678901234567 | 123456789012345678 | ${cjk8} | ${cjk9} | [Docs](https://example.com/very/long/path/that/must/not/count/as/wide) | [\`style.css\`](client/src/style.css#L1635) | ok | **\`alpha\`** *beta* | @qa-1 |`,
  ].join("\n"), [pane], target => openedPanes.push(target.id), link => openedFiles.push(link));

  const block = view.querySelector(".markdown-table-block");
  const zone = block?.querySelector(":scope > .markdown-table-copy-zone");
  const actions = zone?.querySelector(":scope > .markdown-table-actions");
  const copyBtn = actions?.querySelector(":scope > button.markdown-table-copy");
  const expandBtn = actions?.querySelector(":scope > button.markdown-table-expand");
  const wrap = block?.querySelector(":scope > .markdown-table-wrap");
  const scroll = wrap?.querySelector(":scope > .markdown-table-scroll");
  const table = scroll?.querySelector(":scope > table");
  assert.equal(view.querySelectorAll(".markdown-table-toolbar").length, 0, "Remove the permanent .markdown-table-toolbar row.");
  assert.ok(block && zone && actions && copyBtn && expandBtn && wrap && scroll && table,
    "Render .markdown-table-actions with Copy and Expand inside .markdown-table-copy-zone.");
  assert.equal(copyBtn.nextElementSibling, expandBtn, "Place Copy button immediately before Expand button inside .markdown-table-actions.");
  assert.equal(zone.nextElementSibling, wrap, "Place .markdown-table-copy-zone immediately before .markdown-table-wrap.");

  const headers = [...table.querySelectorAll<HTMLTableCellElement>("thead th")];
  assert.deepEqual(
    headers.map(th => th.classList.contains("markdown-table-wide-col")),
    [false, true, false, true, false, false, true, false, false],
  );
  assert.deepEqual(
    headers.slice(0, 4).map(th => th.style.textAlign),
    ["left", "", "center", "right"],
  );

  const fileLink = table.querySelector<HTMLElement>("td .markdown-file-link");
  assert.ok(fileLink);
  assert.equal(fileLink.getAttribute("role"), "button");
  assert.equal([...fileLink.querySelectorAll(".markdown-file-link-text code")].map(node => node.textContent).join(""), "style.css");
  assert.equal(fileLink.querySelector(".markdown-file-link-lines")?.textContent, ":1635");
  await act(() => fileLink.click());
  assert.deepEqual(openedFiles.map(item => [item.target, item.startLine]), [["client/src/style.css", 1635]]);

  const mention = table.querySelector<HTMLElement>("td .inline-mention");
  assert.ok(mention);
  assert.equal(mention.getAttribute("role"), "button");
  assert.equal(mention.textContent, "@qa-1");
  await act(() => mention.click());
  assert.deepEqual(openedPanes, ["pane:qa"]);
});

function mockClipboard(t: TestContext, writeText: (value: string) => Promise<void>) {
  const previous = Object.getOwnPropertyDescriptor(navigator, "clipboard");
  const set = (value: { writeText: (text: string) => Promise<void> } | undefined) => {
    Object.defineProperty(navigator, "clipboard", { configurable: true, value });
  };
  set({ writeText });
  t.after(() => {
    if (previous) Object.defineProperty(navigator, "clipboard", previous);
    else Reflect.deleteProperty(navigator, "clipboard");
  });
  return set;
}

async function mountMarkdown(t: TestContext, text: string) {
  const view = document.body.appendChild(document.createElement("div"));
  const root = createRoot(view);
  let mounted = true;
  const unmount = async () => {
    if (!mounted) return;
    mounted = false;
    await act(() => root.unmount());
  };
  t.after(async () => {
    await unmount();
    view.remove();
  });
  await act(() => root.render(<Markdown text={text} />));
  return { view, unmount };
}

test("table copy pill reuses .btn .btn-xs, mounts persistent external status in .markdown-table-copy-zone, copies GFM, handles failure, races, and unmount timers", async t => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const copied: string[] = [];
  let writeImpl: (value: string) => Promise<void> = async value => { copied.push(value); };
  const setClipboard = mockClipboard(t, value => writeImpl(value));

  const source = [
    "| Name | State | Progress | Note |",
    "| :-- | :-: | --: | --- |",
    "| `a \\| b` | Done | 100% | [spec](https://example.com/spec) |",
  ].join("\n");
  const expectedGfm = [
    "| Name | State | Progress | Note |",
    "| :--- | :---: | ---: | --- |",
    "| `a \\| b` | Done | 100% | [spec](https://example.com/spec) |",
  ].join("\n");

  const { view, unmount } = await mountMarkdown(t, source);
  assert.equal(view.querySelectorAll(".markdown-table-toolbar").length, 0, "Remove the permanent .markdown-table-toolbar row.");
  const block = view.querySelector(".markdown-table-block");
  const zone = block?.querySelector(":scope > .markdown-table-copy-zone");
  const actions = zone?.querySelector(":scope > .markdown-table-actions");
  const btn = actions?.querySelector<HTMLButtonElement>(":scope > button.markdown-table-copy");
  const expandBtn = actions?.querySelector<HTMLButtonElement>(":scope > button.markdown-table-expand");
  assert.ok(block && zone && actions && btn && expandBtn, "Render unified .markdown-table-actions with Copy and Expand inside .markdown-table-copy-zone.");
  assert.equal(btn.type, "button");
  assert.equal(btn.getAttribute("aria-label"), "Copy table");
  assert.equal(btn.getAttribute("title"), "Copy table");
  assert.ok(btn.classList.contains("btn") && btn.classList.contains("btn-xs") && btn.classList.contains("btn-ghost"),
    "Reuse .btn, .btn-xs, and .btn-ghost classes on table copy button.");
  assert.equal(btn.textContent, "", "Render table copy button as an icon-only pill without visible label text.");
  assert.equal(btn.dataset.status, undefined);
  assert.equal(btn.querySelectorAll('[role="status"]').length, 0, 'Keep role="status" outside <button> as a persistent live region.');
  assert.equal(expandBtn.type, "button");
  assert.equal(expandBtn.getAttribute("aria-label"), "Expand table");
  assert.equal(expandBtn.getAttribute("title"), "Expand table");
  assert.ok(expandBtn.classList.contains("btn") && expandBtn.classList.contains("btn-xs") && expandBtn.classList.contains("btn-ghost"),
    "Reuse .btn, .btn-xs, and .btn-ghost classes on table expand button.");
  assert.equal(expandBtn.textContent, "", "Render table expand button as an icon-only pill without visible label text.");
  const expandIconPath = expandBtn.querySelector('svg[width="14"][height="14"] path')?.getAttribute("d");
  const status = zone.querySelector<HTMLElement>(':scope > [role="status"]');
  assert.ok(status && status.nextElementSibling === actions && !btn.contains(status),
    'Keep role="status" outside <button> to the left of .markdown-table-actions as a persistent live region.');
  assert.equal(status.textContent, "");
  assert.equal(status.dataset.status, undefined);
  const copyIconPath = btn.querySelector('svg[width="14"][height="14"] path')?.getAttribute("d");
  assert.ok(copyIconPath && expandIconPath && expandIconPath !== copyIconPath);

  await act(async () => { btn.click(); await Promise.resolve(); });
  assert.deepEqual(copied, [expectedGfm]);
  assert.equal(btn.textContent, "");
  assert.equal(btn.dataset.status, "copied");
  assert.equal(btn.getAttribute("title"), "Copied");
  assert.equal(status.textContent, "Copied");
  assert.equal(status.dataset.status, "copied");
  const checkIconPath = btn.querySelector('svg[width="14"][height="14"] path')?.getAttribute("d");
  assert.ok(checkIconPath && checkIconPath !== copyIconPath);

  await act(async () => { t.mock.timers.tick(1599); });
  assert.equal(btn.dataset.status, "copied");
  assert.equal(status.textContent, "Copied");
  await act(async () => { t.mock.timers.tick(1); });
  assert.equal(btn.dataset.status, undefined);
  assert.equal(btn.getAttribute("title"), "Copy table");
  assert.equal(btn.textContent, "");
  assert.equal(status.textContent, "");
  assert.equal(status.dataset.status, undefined);
  assert.equal(btn.querySelector('svg[width="14"][height="14"] path')?.getAttribute("d"), copyIconPath);

  writeImpl = async () => { throw new Error("Clipboard denied"); };
  await act(async () => { btn.click(); await Promise.resolve(); });
  assert.equal(btn.textContent, "");
  assert.equal(btn.dataset.status, "failed");
  assert.equal(btn.getAttribute("title"), "Copy failed");
  assert.equal(status.textContent, "Copy failed");
  assert.equal(status.dataset.status, "failed");
  await act(async () => { t.mock.timers.tick(1600); });
  assert.equal(btn.dataset.status, undefined);
  assert.equal(btn.getAttribute("title"), "Copy table");
  assert.equal(status.textContent, "");
  assert.equal(status.dataset.status, undefined);

  setClipboard(undefined);
  await act(async () => { btn.click(); await Promise.resolve(); });
  assert.equal(btn.textContent, "");
  assert.equal(btn.dataset.status, "failed");
  assert.equal(btn.getAttribute("title"), "Copy failed");
  assert.equal(status.textContent, "Copy failed");
  await act(async () => { t.mock.timers.tick(1600); });

  let rejectFirst: ((error: Error) => void) | undefined;
  let resolveSecond: (() => void) | undefined;
  let calls = 0;
  setClipboard({
    writeText: () => {
      calls += 1;
      if (calls === 1) return new Promise<void>((_, reject) => { rejectFirst = reject; });
      return new Promise<void>(resolve => { resolveSecond = resolve; });
    },
  });
  await act(async () => { btn.click(); });
  await act(async () => { btn.click(); });
  await act(async () => { resolveSecond?.(); await Promise.resolve(); });
  assert.equal(btn.dataset.status, "copied");
  assert.equal(status.textContent, "Copied");
  await act(async () => { rejectFirst?.(new Error("Stale failure")); await Promise.resolve(); });
  assert.equal(btn.dataset.status, "copied", "Ignore stale earlier copy rejection after a newer copy succeeded.");
  assert.equal(status.textContent, "Copied");
  await act(async () => { t.mock.timers.tick(1600); });
  assert.equal(status.textContent, "");

  const scheduled = t.mock.method(globalThis, "setTimeout");
  const cleared = t.mock.method(globalThis, "clearTimeout");
  setClipboard({ writeText: async () => {} });
  await act(async () => { btn.click(); await Promise.resolve(); });
  assert.equal(status.textContent, "Copied");
  const activeCall = scheduled.mock.calls.at(-1);
  assert.ok(activeCall && activeCall.arguments[1] === 1600 && activeCall.result !== undefined,
    "Schedule the 1600ms reset timer after entering Copied state.");
  const activeHandle = activeCall.result;
  await unmount();
  assert.ok(cleared.mock.calls.some(call => call.arguments[0] === activeHandle),
    "Clear the active 1600ms timer handle on unmount.");
  t.mock.timers.tick(2000);

  let resolvePending: (() => void) | undefined;
  setClipboard({ writeText: () => new Promise<void>(resolve => { resolvePending = resolve; }) });
  const pending = await mountMarkdown(t, source);
  const pendingBtn = pending.view.querySelector<HTMLButtonElement>("button.markdown-table-copy")!;
  await act(async () => { pendingBtn.click(); });
  const beforeUnmountTimers = scheduled.mock.callCount();
  await pending.unmount();
  resolvePending?.();
  await Promise.resolve();
  assert.equal(scheduled.mock.callCount(), beforeUnmountTimers, "Do not schedule a reset timer after unmount.");
  t.mock.timers.tick(2000);
});

test("table expand button opens a portalled modal without recursive controls, syncs copy state, closes on links, mentions, Esc or Close, and restores focus", async t => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const copied: string[] = [];
  let failCopy = false;
  mockClipboard(t, async value => {
    if (failCopy) throw new Error("Denied");
    copied.push(value);
  });
  const openedFiles: ParsedFileLink[] = [];
  const openedPanes: string[] = [];
  const pane: Pane = {
    id: "pane:qa",
    shortId: "qa",
    sessionId: "session:demo",
    worktreeId: "wt:demo",
    machineId: "machine:primary",
    name: "qa-1",
    role: { roleId: "role:qa", agent: "qa-1" },
    automaticModel: false,
    handoffHistory: [],
    state: { kind: "known", activity: { kind: "idle" } },
  };
  const source = [
    "| Item | File | Owner | Score |",
    "| :--- | --- | --- | ---: |",
    "| One | [`style.css`](client/src/style.css:10) | @qa-1 | 98 |",
    "| Two | plain text | idle | 100 |",
  ].join("\n");
  const view = await render(t, source, [pane], target => openedPanes.push(target.id), link => openedFiles.push(link));
  const expandBtn = view.querySelector<HTMLButtonElement>("button.markdown-table-expand");
  assert.ok(expandBtn, "Render Expand table button inside .markdown-table-actions.");
  expandBtn.focus();
  await act(async () => { expandBtn.click(); });

  const dialog = document.body.querySelector<HTMLDialogElement>('dialog.markdown-table-dialog[aria-label="Expanded table"]');
  assert.ok(dialog && dialog.open && !view.contains(dialog), "Portal expanded table modal into document.body using ModalDialog.");
  assert.equal(dialog.querySelector(".markdown-table-dialog-title strong")?.textContent, "Table");
  assert.equal(dialog.querySelector(".markdown-table-dialog-title span")?.textContent, "2 rows \u00b7 4 cols");
  assert.equal(dialog.querySelectorAll(".markdown-table-copy-zone, button.markdown-table-expand").length, 0,
    "Do not render recursive .markdown-table-copy-zone or Expand buttons inside the expanded table modal.");
  assert.equal(dialog.querySelectorAll(".markdown-table-dialog-body .markdown-content .markdown-table-wrap .markdown-table-scroll table tbody tr").length, 2);

  const closeBtn = dialog.querySelector<HTMLButtonElement>("button.markdown-table-dialog-close")!;
  assert.ok(closeBtn && closeBtn.getAttribute("aria-label") === "Close table");
  assert.equal(document.activeElement, closeBtn, "Focus close button on opening expanded table modal.");

  const dialogCopy = dialog.querySelector<HTMLButtonElement>("button.markdown-table-dialog-copy")!;
  const dialogStatus = dialog.querySelector<HTMLElement>('.modal-head [role="status"]')!;
  const inlineStatus = view.querySelector<HTMLElement>('.markdown-table-copy-zone > [role="status"]')!;
  assert.ok(dialogCopy.classList.contains("btn") && dialogCopy.classList.contains("btn-xs") && dialogCopy.classList.contains("btn-secondary"));
  assert.equal(dialogCopy.textContent, "Copy");
  assert.equal(dialogCopy.querySelectorAll('[role="status"]').length, 0);
  assert.equal(dialogStatus.textContent, "");

  await act(async () => { dialogCopy.click(); await Promise.resolve(); });
  assert.deepEqual(copied, [source]);
  assert.equal(dialogCopy.textContent, "Copy");
  assert.equal(dialogCopy.dataset.status, "copied");
  assert.equal(dialogStatus.textContent, "Copied");
  assert.equal(inlineStatus.textContent, "Copied", "Sync modal Copy feedback with the inline table Copy store.");

  failCopy = true;
  await act(async () => { dialogCopy.click(); await Promise.resolve(); });
  assert.equal(dialogCopy.textContent, "Copy");
  assert.equal(dialogCopy.dataset.status, "failed");
  assert.equal(dialogStatus.textContent, "Copy failed");
  assert.equal(inlineStatus.textContent, "Copy failed");
  await act(async () => { t.mock.timers.tick(1600); });
  assert.equal(dialogStatus.textContent, "");
  assert.equal(inlineStatus.textContent, "");

  await act(async () => { dialog.dispatchEvent(new window.Event("cancel", { cancelable: true })); });
  assert.equal(document.body.querySelectorAll("dialog.markdown-table-dialog").length, 0, "Close expanded table modal on Escape/cancel.");
  assert.equal(document.activeElement, expandBtn, "Restore focus to the Expand button when closing expanded table modal.");

  await act(async () => { expandBtn.click(); });
  const reopened = document.body.querySelector<HTMLDialogElement>("dialog.markdown-table-dialog")!;
  await act(async () => { reopened.querySelector<HTMLButtonElement>("button.markdown-table-dialog-close")!.click(); });
  assert.equal(document.body.querySelectorAll("dialog.markdown-table-dialog").length, 0);
  assert.equal(document.activeElement, expandBtn);

  await act(async () => { expandBtn.click(); });
  const forFile = document.body.querySelector<HTMLDialogElement>("dialog.markdown-table-dialog")!;
  await act(async () => { forFile.querySelector<HTMLElement>("td .markdown-file-link")!.click(); });
  assert.equal(document.body.querySelectorAll("dialog.markdown-table-dialog").length, 0, "Close expanded table modal before opening file links.");
  assert.deepEqual(openedFiles.map(item => [item.target, item.startLine]), [["client/src/style.css", 10]]);

  await act(async () => { expandBtn.click(); });
  const forMention = document.body.querySelector<HTMLDialogElement>("dialog.markdown-table-dialog")!;
  await act(async () => { forMention.querySelector<HTMLElement>("td .inline-mention")!.click(); });
  assert.equal(document.body.querySelectorAll("dialog.markdown-table-dialog").length, 0, "Close expanded table modal before opening Role mentions.");
  assert.deepEqual(openedPanes, ["pane:qa"]);

  const singleView = await render(t, "| Solo |\n| --- |\n| Only |");
  await act(async () => { singleView.querySelector<HTMLButtonElement>("button.markdown-table-expand")!.click(); });
  const singleDialog = document.body.querySelector<HTMLDialogElement>("dialog.markdown-table-dialog")!;
  assert.equal(singleDialog.querySelector(".markdown-table-dialog-title span")?.textContent, "1 row \u00b7 1 col");
  await act(async () => { singleDialog.querySelector<HTMLButtonElement>("button.markdown-table-dialog-close")!.click(); });
});

test("bare http/https URLs and angle-bracket autolinks render clickable anchors while rejecting invalid or unsafe forms", async t => {
  const view = await render(t, [
    "Visit https://example.com/path?a=1&b=2#top and http://[::1]:8080/health and HTTP://LOCALHOST:3000/dev",
    "Angle: <https://example.com/a?x=1&y=2> <http://example.com/demo> <mailto:rd@example.com> <mailto:rd@example.com?subject=Hi> <HTTPS://EXAMPLE.COM/Case> <<https://nested.example>>",
    "Invalid bare: https:// http:// https://. https://example.com:99999 https://[invalid",
    "Invalid angle: <https://> <http://> <mailto:> <https://bad host> <https://example.com:99999> <https://a\\b> <https://unclosed",
    "Unsafe: javascript:alert(1) data:text/plain,hello file:///etc/passwd mailto:rd@example.com <javascript:alert(1)> <data:text/html,x> <file:///etc/passwd> <script>alert(1)</script> <b>raw</b>",
  ].join("\n\n"));

  const links = [...view.querySelectorAll("a")];
  assert.deepEqual(
    links.map(link => [link.textContent, link.href]),
    [
      ["https://example.com/path?a=1&b=2#top", "https://example.com/path?a=1&b=2#top"],
      ["http://[::1]:8080/health", "http://[::1]:8080/health"],
      ["HTTP://LOCALHOST:3000/dev", "http://localhost:3000/dev"],
      ["https://example.com/a?x=1&y=2", "https://example.com/a?x=1&y=2"],
      ["http://example.com/demo", "http://example.com/demo"],
      ["mailto:rd@example.com", "mailto:rd@example.com"],
      ["mailto:rd@example.com?subject=Hi", "mailto:rd@example.com?subject=Hi"],
      ["HTTPS://EXAMPLE.COM/Case", "https://example.com/Case"],
      ["https://nested.example", "https://nested.example/"],
    ],
  );
  assert.ok(links.every(link => link.target === "_blank" && link.relList.contains("noopener") && link.relList.contains("noreferrer")));
  assert.ok(links.every(link => {
    const action = externalClickAction(link);
    return action?.channel === "markdown:openExternal" && action.href === link.href;
  }));

  const paragraphs = [...view.querySelectorAll("p")];
  assert.equal(paragraphs[1].textContent,
    "Angle: https://example.com/a?x=1&y=2 http://example.com/demo mailto:rd@example.com mailto:rd@example.com?subject=Hi HTTPS://EXAMPLE.COM/Case <https://nested.example>");
  assert.equal(paragraphs[2].querySelectorAll("a").length, 0);
  assert.equal(paragraphs[3].querySelectorAll("a").length, 0);
  assert.equal(paragraphs[4].querySelectorAll("a").length, 0);
  assert.equal(view.querySelectorAll("script, b").length, 0);
  assert.ok(paragraphs[4].textContent?.includes("<script>alert(1)</script> <b>raw</b>"));
});

test("bare URLs honor Chinese/punctuation prefixes, reject English identifier pseudo-prefixes, strip trailing punctuation and balance brackets", async t => {
  const preview = "\u5728\u7ebf\u9884\u89c8\uff1ahttps://preview.example.com/h/0123456789abcdef0123456789abcdef";
  const cjkWrapped = "\uff08https://example.com/fullwidth\uff09 \u89c1https://example.com/after-han";
  const asciiPrefixes = '(https://example.com/p) [https://example.com/b] {https://example.com/c} "https://example.com/q" \'https://example.com/s\' URL:https://example.com/col';
  const pseudoPrefixes = "foohttps://example.com/no1 bar_https://example.com/no2 123http://example.com/no3 foo__https://example.com/no4__";
  const englishPunct = "https://example.com/1. https://example.com/2, https://example.com/3; https://example.com/4: https://example.com/5! https://example.com/6? https://example.com/newton's_law. https://example.com/7?!.";
  const cjkPunct = [
    "https://example.com/c1\u3002",
    "https://example.com/c2\uff0c",
    "https://example.com/c3\u3001",
    "https://example.com/c4\uff1b",
    "https://example.com/c5\uff1a",
    "https://example.com/c6\uff01",
    "https://example.com/c7\uff1f",
    "\uff08https://example.com/c8\uff09",
    "\u3010https://example.com/c9\u3011",
    "\u300ahttps://example.com/c10\u300b",
    "\u201chttps://example.com/c11\u201d",
    "\u2018https://example.com/c12\u2019",
    "\u300chttps://example.com/c13\u300d",
    "\u300ehttps://example.com/c14\u300f",
    "\u8bbf\u95eehttps://example.com/c15\u540e\u70b9\u51fbOK",
    "https://a.example\uff0c\u518d\u770bhttps://b.example",
  ].join(" ");
  const brackets = [
    "https://en.wikipedia.org/wiki/Rust_(programming_language)",
    "(\u89c1 https://en.wikipedia.org/wiki/Rust_(programming_language))",
    "(https://example.com/a.)",
    "(https://example.com/b).",
    "({[https://example.com/a(b)[c]{d}]})",
    "https://example.com/search?filter[0]=a",
    "https://example.com/api/{id}",
    "https://example.com/open(\u8bf4\u660e)",
  ].join(" ");

  const view = await render(t, [
    preview,
    cjkWrapped,
    asciiPrefixes,
    pseudoPrefixes,
    englishPunct,
    cjkPunct,
    brackets,
  ].join("\n\n"));

  const paragraphs = [...view.querySelectorAll("p")];
  const texts = (p: Element) => [...p.querySelectorAll("a")].map(a => a.textContent);

  assert.deepEqual(texts(paragraphs[0]), ["https://preview.example.com/h/0123456789abcdef0123456789abcdef"]);
  assert.equal(paragraphs[0].textContent, preview);

  assert.deepEqual(texts(paragraphs[1]), ["https://example.com/fullwidth", "https://example.com/after-han"]);
  assert.equal(paragraphs[1].textContent, cjkWrapped);

  assert.deepEqual(texts(paragraphs[2]), [
    "https://example.com/p",
    "https://example.com/b",
    "https://example.com/c",
    "https://example.com/q",
    "https://example.com/s",
    "https://example.com/col",
  ]);
  assert.equal(paragraphs[2].textContent, asciiPrefixes);

  assert.deepEqual(texts(paragraphs[3]), []);
  assert.equal(paragraphs[3].textContent, pseudoPrefixes);

  assert.deepEqual(texts(paragraphs[4]), [
    "https://example.com/1",
    "https://example.com/2",
    "https://example.com/3",
    "https://example.com/4",
    "https://example.com/5",
    "https://example.com/6",
    "https://example.com/newton's_law",
    "https://example.com/7",
  ]);
  assert.equal(paragraphs[4].textContent, englishPunct);

  assert.deepEqual(texts(paragraphs[5]), [
    "https://example.com/c1",
    "https://example.com/c2",
    "https://example.com/c3",
    "https://example.com/c4",
    "https://example.com/c5",
    "https://example.com/c6",
    "https://example.com/c7",
    "https://example.com/c8",
    "https://example.com/c9",
    "https://example.com/c10",
    "https://example.com/c11",
    "https://example.com/c12",
    "https://example.com/c13",
    "https://example.com/c14",
    "https://example.com/c15",
    "https://a.example",
    "https://b.example",
  ]);
  assert.equal(paragraphs[5].textContent, cjkPunct);

  assert.deepEqual(texts(paragraphs[6]), [
    "https://en.wikipedia.org/wiki/Rust_(programming_language)",
    "https://en.wikipedia.org/wiki/Rust_(programming_language)",
    "https://example.com/a",
    "https://example.com/b",
    "https://example.com/a(b)[c]{d}",
    "https://example.com/search?filter[0]=a",
    "https://example.com/api/{id}",
    "https://example.com/open",
  ]);
  assert.equal(paragraphs[6].textContent, brackets);
});

test("autolinks never nest inside code or explicit external/file links and never break explicit link parsing", async t => {
  const openedFiles: ParsedFileLink[] = [];
  const view = await render(t, [
    "`https://code.example` and `<https://code-angle.example>`",
    "```txt\nhttps://fence.example\n<https://fence-angle.example>\n```",
    "[https://a.com](https://b.com)",
    "[\u8bf4\u660e](https://a.com)",
    "[\u89c1 https://a.com](file:///path/to/file.ts)",
    "[**https://a.com**](https://b.com)",
    "[<https://a.com>](https://b.com)",
    "[https://example.com/?a[0]=1](https://b.com)",
    "[https://a.com/x__y__z](https://b.com)",
    "[note https://bracketed.example]",
  ].join("\n\n"), [], undefined, link => openedFiles.push(link));

  assert.equal(view.querySelectorAll("a a").length, 0);
  assert.equal(view.querySelectorAll("code a, pre a").length, 0);
  assert.equal(view.querySelectorAll(".markdown-file-link a").length, 0);

  const anchors = [...view.querySelectorAll("a")];
  assert.deepEqual(
    anchors.map(a => [a.textContent, a.href]),
    [
      ["https://a.com", "https://b.com/"],
      ["\u8bf4\u660e", "https://a.com/"],
      ["https://a.com", "https://b.com/"],
      ["<https://a.com>", "https://b.com/"],
      ["https://example.com/?a[0]=1", "https://b.com/"],
      ["https://a.com/x__y__z", "https://b.com/"],
      ["https://bracketed.example", "https://bracketed.example/"],
    ],
  );
  assert.equal(anchors[2].querySelector("strong")?.textContent, "https://a.com");
  assert.equal(anchors[5].querySelectorAll("strong").length, 0);

  const fileLink = view.querySelector<HTMLElement>('.markdown-file-link[role="button"]');
  assert.ok(fileLink);
  assert.equal(fileLink.textContent, "\u89c1 https://a.com");
  await act(() => fileLink.click());
  assert.deepEqual(openedFiles.map(item => item.target), ["/path/to/file.ts"]);
});

test("autolinks protect internal emphasis tokens while honoring wrapping emphasis and isolating mentions", async t => {
  const pane = { id: "pane:rd", name: "rd-1", role: { agent: "rd-1" } } as Pane;
  const opened: string[] = [];
  const view = await render(t, [
    "https://example.com/a__b__c https://example.com/a*b*c https://example.com/~~draft~~ https://example.com/a_b_c https://example.com/tail__",
    "<https://example.com/a__b__c> <https://example.com/a*b*c> <https://example.com/~~draft~~>",
    "**https://example.com/strong** *https://example.com/em* ~~https://example.com/del~~ __https://example.com/under__ ***https://example.com/both***",
    "**https://example.com/a__b__c** *https://example.com/a*b*c* ~~https://example.com/~~draft~~~~ **bold *https://example.com/nested1*** *italic **https://example.com/nested2***",
    "(**https://example.com/p1**) **(https://example.com/p2)** **https://example.com/p3**. **https://example.com/p4.** **https://example.com/unclosed*",
    "**<https://example.com/a1>** *<https://example.com/a2>* ~~<https://example.com/a3>~~",
    "Check https://example.com/rd-1/pr and <https://example.com/rd-1/issue> and <mailto:rd-1@example.com> with @rd-1",
  ].join("\n\n"), [pane], target => opened.push(target.id));

  const paragraphs = [...view.querySelectorAll("p")];

  assert.equal(paragraphs[0].querySelectorAll("strong, em, del").length, 0);
  assert.deepEqual(
    [...paragraphs[0].querySelectorAll("a")].map(a => a.textContent),
    [
      "https://example.com/a__b__c",
      "https://example.com/a*b*c",
      "https://example.com/~~draft~~",
      "https://example.com/a_b_c",
      "https://example.com/tail__",
    ],
  );

  assert.equal(paragraphs[1].querySelectorAll("strong, em, del").length, 0);
  assert.deepEqual(
    [...paragraphs[1].querySelectorAll("a")].map(a => a.textContent),
    [
      "https://example.com/a__b__c",
      "https://example.com/a*b*c",
      "https://example.com/~~draft~~",
    ],
  );

  assert.deepEqual([...paragraphs[2].querySelectorAll(":scope > strong > a")].map(a => a.textContent), [
    "https://example.com/strong",
    "https://example.com/under",
  ]);
  assert.equal(paragraphs[2].querySelector(":scope > em > a")?.textContent, "https://example.com/em");
  assert.equal(paragraphs[2].querySelector(":scope > del > a")?.textContent, "https://example.com/del");
  assert.equal(paragraphs[2].querySelector("strong > em > a, em > strong > a")?.textContent, "https://example.com/both");

  assert.equal(paragraphs[3].querySelector(":scope > strong > a")?.textContent, "https://example.com/a__b__c");
  assert.equal(paragraphs[3].querySelector(":scope > em > a")?.textContent, "https://example.com/a*b*c");
  assert.equal(paragraphs[3].querySelector(":scope > del > a")?.textContent, "https://example.com/~~draft~~");
  assert.equal(paragraphs[3].querySelector("strong > em > a")?.textContent, "https://example.com/nested1");
  assert.equal(paragraphs[3].querySelector("em > strong > a")?.textContent, "https://example.com/nested2");

  assert.deepEqual(
    [...paragraphs[4].querySelectorAll(":scope > strong > a")].map(a => a.textContent),
    [
      "https://example.com/p1",
      "https://example.com/p2",
      "https://example.com/p3",
      "https://example.com/p4",
    ],
  );
  assert.equal(paragraphs[4].querySelector(":scope > a")?.textContent, "https://example.com/unclosed*");
  assert.equal(paragraphs[4].textContent, "(https://example.com/p1) (https://example.com/p2) https://example.com/p3. https://example.com/p4. **https://example.com/unclosed*");

  assert.equal(paragraphs[5].querySelector("strong > a")?.textContent, "https://example.com/a1");
  assert.equal(paragraphs[5].querySelector("em > a")?.textContent, "https://example.com/a2");
  assert.equal(paragraphs[5].querySelector("del > a")?.textContent, "https://example.com/a3");

  assert.equal(paragraphs[6].querySelectorAll("a .inline-mention").length, 0);
  assert.deepEqual([...paragraphs[6].querySelectorAll("a")].map(a => a.href), [
    "https://example.com/rd-1/pr",
    "https://example.com/rd-1/issue",
    "mailto:rd-1@example.com",
  ]);
  const mentions = [...paragraphs[6].querySelectorAll<HTMLElement>(".inline-mention")];
  assert.deepEqual(mentions.map(el => el.textContent), ["@rd-1"]);
  await act(() => mentions[0].click());
  assert.deepEqual(opened, ["pane:rd"]);
});

test("autolinks work across headings, lists, blockquotes and tables while preserving table Copy Markdown and wide-column sizing", async t => {
  const copied: string[] = [];
  mockClipboard(t, async value => { copied.push(value); });

  const tableSource = [
    "| Short | Bare | Angle |",
    "| :--- | --- | --- |",
    "| <http://a.cn> | \u5728\u7ebf\u9884\u89c8\uff1ahttps://preview.example.com/h/0123456789abcdef0123456789abcdef | <https://example.com/table/preview> |",
  ].join("\n");
  const view = await render(t, [
    "## \u9884\u89c8 https://example.com/heading",
    "",
    "https://example.com/line1\nhttps://example.com/line2  \nhttps://example.com/line3\\\nhttps://example.com/line4",
    "",
    "- https://example.com/bullet",
    "1. <https://example.com/ordered>",
    "",
    "> https://example.com/quote",
    "",
    tableSource,
  ].join("\n"));

  assert.equal(view.querySelector<HTMLAnchorElement>("h2 a")?.href, "https://example.com/heading");
  assert.deepEqual(
    [...view.querySelectorAll<HTMLAnchorElement>(".markdown-content > p a")].map(a => a.href),
    [
      "https://example.com/line1",
      "https://example.com/line2",
      "https://example.com/line3",
      "https://example.com/line4",
    ],
  );
  assert.equal(view.querySelectorAll(".markdown-content > p br").length, 2);
  assert.equal(view.querySelector<HTMLAnchorElement>("ul li a")?.href, "https://example.com/bullet");
  assert.equal(view.querySelector<HTMLAnchorElement>("ol li a")?.href, "https://example.com/ordered");
  assert.equal(view.querySelector<HTMLAnchorElement>("blockquote a")?.href, "https://example.com/quote");
  assert.deepEqual(
    [...view.querySelectorAll<HTMLAnchorElement>("td a")].map(a => [a.textContent, a.href]),
    [
      ["http://a.cn", "http://a.cn/"],
      ["https://preview.example.com/h/0123456789abcdef0123456789abcdef", "https://preview.example.com/h/0123456789abcdef0123456789abcdef"],
      ["https://example.com/table/preview", "https://example.com/table/preview"],
    ],
  );
  assert.deepEqual(
    [...view.querySelectorAll("thead th")].map(th => th.classList.contains("markdown-table-wide-col")),
    [false, true, true],
  );

  const copyBtn = view.querySelector<HTMLButtonElement>("button.markdown-table-copy")!;
  await act(async () => { copyBtn.click(); await Promise.resolve(); });
  assert.deepEqual(copied, [tableSource]);

  const expandBtn = view.querySelector<HTMLButtonElement>("button.markdown-table-expand")!;
  await act(async () => { expandBtn.click(); });
  const dialog = document.body.querySelector<HTMLDialogElement>("dialog.markdown-table-dialog")!;
  assert.ok(dialog && dialog.open);
  const modalLinks = [...dialog.querySelectorAll<HTMLAnchorElement>(".markdown-content td a")];
  assert.deepEqual(
    modalLinks.map(a => [a.textContent, a.href]),
    [
      ["http://a.cn", "http://a.cn/"],
      ["https://preview.example.com/h/0123456789abcdef0123456789abcdef", "https://preview.example.com/h/0123456789abcdef0123456789abcdef"],
      ["https://example.com/table/preview", "https://example.com/table/preview"],
    ],
  );
  assert.ok(modalLinks.every(a => externalClickAction(a)?.channel === "markdown:openExternal"));
  await act(async () => { dialog.querySelector<HTMLButtonElement>("button.markdown-table-dialog-close")!.click(); });
  assert.equal(document.body.querySelectorAll("dialog.markdown-table-dialog").length, 0);
});

test("emphasis-wrapped bare URLs before brackets and bare URLs after closed double underscores render exact DOM", async t => {
  const view = await render(t, [
    "**https://example.com**(note)",
    "*https://example.com*(note)",
    "~~https://example.com~~(note)",
    "**https://example.com**[1]",
    "__Note:__https://example.com",
    "__https://example.com__(note)",
    "**https://en.wikipedia.org/wiki/Rust_(programming_language)**(note)",
    "**https://example.com/a__b__c**(note)",
    "~~https://example.com/~~draft~~~~(note)",
    "**https://example.com**{meta}",
    "**https://example.com**[docs](https://docs.example)",
    "__Note:__bar_https://example.com __Note:__foo__https://example.com__",
  ].join("\n\n"));

  const paragraphs = [...view.querySelectorAll("p")];

  assert.equal(paragraphs[0].querySelector<HTMLAnchorElement>(":scope > strong > a")?.href, "https://example.com/");
  assert.equal(paragraphs[0].querySelector(":scope > strong > a")?.textContent, "https://example.com");
  assert.equal(paragraphs[0].querySelector(":scope > strong")?.textContent, "https://example.com");
  assert.equal(paragraphs[0].textContent, "https://example.com(note)");

  assert.equal(paragraphs[1].querySelector<HTMLAnchorElement>(":scope > em > a")?.href, "https://example.com/");
  assert.equal(paragraphs[1].querySelector(":scope > em > a")?.textContent, "https://example.com");
  assert.equal(paragraphs[1].querySelector(":scope > em")?.textContent, "https://example.com");
  assert.equal(paragraphs[1].textContent, "https://example.com(note)");

  assert.equal(paragraphs[2].querySelector<HTMLAnchorElement>(":scope > del > a")?.href, "https://example.com/");
  assert.equal(paragraphs[2].querySelector(":scope > del > a")?.textContent, "https://example.com");
  assert.equal(paragraphs[2].querySelector(":scope > del")?.textContent, "https://example.com");
  assert.equal(paragraphs[2].textContent, "https://example.com(note)");

  assert.equal(paragraphs[3].querySelector<HTMLAnchorElement>(":scope > strong > a")?.href, "https://example.com/");
  assert.equal(paragraphs[3].querySelector(":scope > strong > a")?.textContent, "https://example.com");
  assert.equal(paragraphs[3].querySelector(":scope > strong")?.textContent, "https://example.com");
  assert.equal(paragraphs[3].textContent, "https://example.com[1]");

  assert.equal(paragraphs[4].querySelector(":scope > strong")?.textContent, "Note:");
  assert.equal(paragraphs[4].querySelector<HTMLAnchorElement>(":scope > a")?.href, "https://example.com/");
  assert.equal(paragraphs[4].querySelector(":scope > a")?.textContent, "https://example.com");
  assert.equal(paragraphs[4].textContent, "Note:https://example.com");

  assert.equal(paragraphs[5].querySelector<HTMLAnchorElement>(":scope > strong > a")?.href, "https://example.com/");
  assert.equal(paragraphs[5].textContent, "https://example.com(note)");

  assert.equal(paragraphs[6].querySelector<HTMLAnchorElement>(":scope > strong > a")?.href,
    "https://en.wikipedia.org/wiki/Rust_(programming_language)");
  assert.equal(paragraphs[6].textContent, "https://en.wikipedia.org/wiki/Rust_(programming_language)(note)");

  assert.equal(paragraphs[7].querySelector<HTMLAnchorElement>(":scope > strong > a")?.href, "https://example.com/a__b__c");
  assert.equal(paragraphs[7].querySelectorAll("strong strong").length, 0);
  assert.equal(paragraphs[7].textContent, "https://example.com/a__b__c(note)");

  assert.equal(paragraphs[8].querySelector<HTMLAnchorElement>(":scope > del > a")?.href, "https://example.com/~~draft~~");
  assert.equal(paragraphs[8].textContent, "https://example.com/~~draft~~(note)");

  assert.equal(paragraphs[9].querySelector<HTMLAnchorElement>(":scope > strong > a")?.href, "https://example.com/");
  assert.equal(paragraphs[9].textContent, "https://example.com{meta}");

  assert.deepEqual(
    [...paragraphs[10].querySelectorAll<HTMLAnchorElement>("a")].map(a => [a.textContent, a.href]),
    [
      ["https://example.com", "https://example.com/"],
      ["docs", "https://docs.example/"],
    ],
  );
  assert.equal(paragraphs[10].querySelector(":scope > strong > a")?.textContent, "https://example.com");

  assert.equal(paragraphs[11].querySelectorAll("a").length, 0);
  assert.equal(paragraphs[11].textContent, "Note:bar_https://example.com Note:foo__https://example.com__");
});

test("autolink scanning stays linear on pathological repeated scheme and punctuation inputs", async t => {
  const started = performance.now();
  const longUrl = "https://example.com/" + "a".repeat(4000);
  const view = await render(t, [
    "https://:".repeat(3000),
    "<https://".repeat(3000),
    "<https://" + "a".repeat(12000),
    "**https://example.com/" + "*".repeat(10000) + "a",
    longUrl + ".".repeat(1000),
  ].join("\n\n"));
  const elapsed = performance.now() - started;
  assert.ok(elapsed < 2000, `Expected linear autolink scanning under 2000ms (took ${elapsed.toFixed(1)}ms).`);
  const anchors = [...view.querySelectorAll("a")];
  assert.deepEqual(anchors.map(a => a.href), ["https://example.com/" + "*".repeat(10000) + "a", longUrl]);
});
