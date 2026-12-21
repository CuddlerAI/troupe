import "./dom";
import assert from "node:assert/strict";
import test, { type TestContext } from "node:test";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { Markdown } from "../src/markdown";
import type { Pane } from "../src/generated/contract";

async function render(t: TestContext, text: string, panes: Pane[] = [], onOpenPane?: (pane: Pane) => void) {
  const view = document.body.appendChild(document.createElement("div"));
  const root = createRoot(view);
  t.after(() => act(() => { root.unmount(); view.remove(); }));
  await act(() => root.render(<Markdown text={text} panes={panes} onOpenPane={onOpenPane} />));
  return view;
}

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
  const mentions = [...view.querySelectorAll<HTMLButtonElement>(".inline-mention")];
  assert.deepEqual(mentions.map(el => el.textContent), ["rd-1", "RD.1+", "RD.1+", "rd-1", "rd-1"]);
  await act(() => mentions[1].click());
  assert.deepEqual(opened, [pane.id]);
  assert.equal(view.querySelector("code .inline-mention, a .inline-mention"), null);
  assert.equal(view.querySelector("pre code")?.textContent, code);
  assert.equal(view.querySelector(".markdown-code-toolbar > span")?.textContent, "ts");
  await act(async () => view.querySelector<HTMLButtonElement>(".markdown-code-toolbar button")!.click());
  assert.deepEqual(copied, [code]);
  assert.equal(view.querySelector("[role='status']")?.textContent, "Copied");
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
