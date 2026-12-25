import { fill } from "./dom";
import assert from "node:assert/strict";
import test from "node:test";
import { act } from "react";
import { sessionScenario } from "./session-scenario";
import { openWorkspace, press } from "./workspace-dom";

async function key(target: EventTarget, key: string, options: KeyboardEventInit = {}) {
  const event = new window.KeyboardEvent("keydown", { key, ...options, bubbles: true, cancelable: true });
  await act(async () => { target.dispatchEvent(event); });
  return event.defaultPrevented;
}

function searchbox(view: Element, area: string) {
  const input = view.querySelector<HTMLInputElement>('[data-find-bar] [role="searchbox"]');
  assert.ok(input, "Open Find in " + area);
  assert.equal(input.placeholder, "Find in " + area);
  assert.equal(document.activeElement, input);
  return input;
}

async function refreshMatches() {
  await act(async () => {
    await new Promise(resolve => window.requestAnimationFrame(() => window.requestAnimationFrame(resolve)));
  });
}

test("Find respects the platform, refocuses the selection and leaves modal navigation alone", async t => {
  const scenario = sessionScenario();
  scenario.start();
  const { view } = await openWorkspace(t, scenario.control, undefined, "session:demo", { windowChrome: { platform: "darwin", isFullScreen: async () => false, onFullScreenChange: () => () => {} } });
  const composer = view.querySelector<HTMLElement>(".composer-input")!;
  await act(async () => composer.focus());
  for (const options of [{ ctrlKey: true }, { metaKey: true, ctrlKey: true }, { metaKey: true, altKey: true },
    { metaKey: true, shiftKey: true }, { metaKey: true, isComposing: true }]) {
    assert.equal(await key(composer, "f", options), false);
  }
  assert.equal(await key(composer, "F", { metaKey: true }), true);
  const input = searchbox(view, "conversation");
  await fill(input, "word");
  assert.equal(await key(input, "f", { metaKey: true }), true);
  assert.deepEqual([input.selectionStart, input.selectionEnd], [0, 4]);
  await key(input, "Escape");
  assert.equal(document.activeElement, composer);
  assert.ok(!view.querySelector("[data-find-bar]"));
  await key(composer, "/", { metaKey: true });
  assert.ok(view.querySelector("dialog[open]"));
  assert.equal(await key(document, "f", { metaKey: true }), false);
  assert.ok(!view.querySelector("[data-find-bar]"));
  await press(view, "Close keyboard shortcuts");
});

test("conversation Find counts literal text, wraps both ways and clears ranges without editing the transcript", async t => {
  const highlights = new Map<string, Set<Range>>();
  Object.defineProperty(window, "CSS", { value: Object.assign(window.CSS, { highlights }), configurable: true });
  Object.defineProperty(window, "Highlight", { value: class extends Set<Range> {
    constructor(...ranges: Range[]) { super(ranges); }
  }, configurable: true });
  t.after(() => {
    Reflect.deleteProperty(window, "CSS");
    Reflect.deleteProperty(window, "Highlight");
  });
  const scenario = sessionScenario();
  scenario.start();
  scenario.transcribe({ user: "Fix a.b A.B axb" }, { kind: "manager", text: "a.b", options: [] });
  const { view } = await openWorkspace(t, scenario.control, undefined, "session:demo");
  const flow = view.querySelector(".chat-inner")!;
  const excluded = document.createElement("div");
  excluded.innerHTML = '<span hidden>a.b</span><span style="display:none">a.b</span><textarea>a.b</textarea><select><option>a.b</option></select>';
  flow.append(excluded);
  const selected = [...flow.querySelectorAll("*")].find(el => el.firstChild?.nodeValue === "Fix a.b A.B axb")!.firstChild!;
  const range = document.createRange();
  range.setStart(selected, 4);
  range.setEnd(selected, 7);
  await act(async () => { window.getSelection()?.addRange(range); });
  const html = flow.innerHTML;
  await key(document, "f", { ctrlKey: true });
  const input = searchbox(view, "conversation");
  const status = () => view.querySelector('[data-find-bar] [role="status"]')?.textContent;
  assert.equal(input.value, "a.b");
  assert.equal(status(), "1 of 3 matches");
  assert.equal(highlights.get("find-match")?.size, 3);
  await key(input, "Enter", { shiftKey: true });
  assert.equal(status(), "3 of 3 matches");
  await key(input, "Enter", { isComposing: true });
  assert.equal(status(), "3 of 3 matches");
  await key(input, "g", { ctrlKey: true });
  await key(input, "F3");
  assert.equal(status(), "2 of 3 matches");
  assert.equal([...highlights.get("find-current")!][0].toString(), "A.B");
  await key(input, "F3", { shiftKey: true });
  await key(input, "g", { ctrlKey: true, shiftKey: true });
  assert.equal(status(), "3 of 3 matches");
  await press(view, "Match case");
  assert.equal(status(), "1 of 2 matches");
  assert.equal(flow.innerHTML, html);
  await fill(input, "Engineering Manager");
  assert.equal(status(), "No matches");
  assert.ok(view.querySelector('[aria-label="Next match"]:disabled'));
  await fill(input, "a.b");
  await press(view, "Close find");
  assert.equal(highlights.size, 0);
  await key(document, "f", { ctrlKey: true });
  const reopened = searchbox(view, "conversation");
  await fill(reopened, "axb");
  assert.equal(highlights.get("find-match")?.size, 1);
  await key(reopened, "\\", { ctrlKey: true });
  assert.equal(highlights.size, 0);
});

test("Find follows appended Manager output, keeps the active hit and releases the old view", async t => {
  const scenario = sessionScenario();
  scenario.start();
  scenario.transcribe({ user: "one needle two needle" });
  const { view } = await openWorkspace(t, scenario.control, undefined, "session:demo");
  await key(document, "f", { ctrlKey: true });
  const input = searchbox(view, "conversation");
  await fill(input, "needle");
  await key(input, "Enter");
  const status = () => view.querySelector('[data-find-bar] [role="status"]')?.textContent;
  assert.equal(status(), "2 of 2 matches");
  await act(async () => scenario.transcribe({ kind: "manager", text: "another needle", options: [] }));
  await refreshMatches();
  assert.equal(status(), "2 of 3 matches");
  await key(input, "\\", { ctrlKey: true });
  assert.ok(!view.querySelector("[data-find-bar]"));
  await key(document, "f", { ctrlKey: true });
  searchbox(view, "board");
});

test("Quick actions opens Find in Settings and Project Home, Escape closes Find first", async t => {
  const scenario = sessionScenario();
  scenario.start();
  const { view } = await openWorkspace(t, scenario.control, undefined, "session:demo");
  async function choose(label: string) {
    await key(document, "k", { ctrlKey: true });
    const option = [...view.querySelectorAll<HTMLElement>(".palette-option")].find(row =>
      row.querySelector(".palette-option-name")?.textContent === label);
    assert.ok(option, label);
    await act(async () => option.click());
  }
  await choose("Settings");
  await choose("Find in view");
  const input = searchbox(view, "settings");
  await key(input, "Escape");
  assert.ok(view.querySelector('[aria-label="Settings: Overview"]'));
  assert.ok(!view.querySelector("[data-find-bar]"));
  await choose("Troupe");
  await choose("Find in view");
  searchbox(view, "project");
});

test("Find moves from the conversation to the Explorer tree and follows Markdown source changes", async t => {
  const scenario = sessionScenario();
  scenario.update({ name: "Read docs" });
  const { control } = scenario;
  control.handle("explorer.roots", () => ({ roots: [{ id: "project", label: "Troupe", kind: "project",
    path: "/work", machineId: "machine:primary", available: true }], defaultRootId: "project" }));
  control.handle("explorer.list", () => ({ rootId: "project", path: "", truncated: false,
    entries: [{ path: "README.md", name: "README.md", kind: "file", hidden: false }] }));
  control.handle("explorer.readFile", () => ({ rootId: "project", path: "README.md",
    content: "some **bold** words", truncated: false, binary: false, sizeBytes: 19 }));
  const { view } = await openWorkspace(t, control, undefined, "session:demo");
  await press(view, "Show right sidebar");
  await press(view.querySelector(".right-sidebar-bar")!, "Explorer");
  await key(view.querySelector(".composer-input")!, "f", { ctrlKey: true });
  searchbox(view, "conversation");
  const panel = view.querySelector(".explorer-panel")!;
  await key(panel.querySelector(".explorer-entry")!, "f", { ctrlKey: true });
  assert.equal(view.querySelectorAll("[data-find-bar]").length, 1);
  await fill(searchbox(panel, "explorer"), "README");
  const status = () => panel.querySelector('[data-find-bar] [role="status"]')?.textContent;
  assert.equal(status(), "1 of 1 match");
  await press(panel, "README.md");
  await key(panel.querySelector(".explorer-markdown")!, "f", { ctrlKey: true });
  await fill(searchbox(panel, "file"), "some bold");
  assert.equal(status(), "1 of 1 match");
  await press(panel, "Source");
  await refreshMatches();
  assert.equal(status(), "No matches");
});

test("Archive record search is scoped to its split", async t => {
  const scenario = sessionScenario();
  scenario.start();
  scenario.archive({ outcome: "merged", pending: [], leftovers: [], files: [], prs: [], screens: [], summary: ["sample result"] });
  const { view } = await openWorkspace(t, scenario.control, undefined, "session:demo");
  await press(view, "Details");
  const split = view.querySelector(".archive-split")!;
  await key(split, "f", { ctrlKey: true });
  await fill(searchbox(split, "archive"), "sample result");
  assert.equal(split.querySelector('[data-find-bar] [role="status"]')?.textContent, "1 of 1 match");
});

test("Find is available once on every Settings page and resets between sections", async t => {
  const scenario = sessionScenario();
  scenario.start();
  const { view } = await openWorkspace(t, scenario.control, undefined, "session:demo");
  await press(view, "Settings");
  const tabs = view.querySelectorAll<HTMLButtonElement>(".settings-nav-list .settings-nav-item");
  assert.ok(tabs.length >= 8);
  for (const tab of tabs) {
    await act(async () => tab.click());
    assert.equal(view.querySelectorAll('[data-find-host="settings"]').length, 1, tab.textContent ?? "");
    assert.ok(!view.querySelector("[data-find-bar]"));
    await key(tab, "f", { ctrlKey: true });
    assert.equal(searchbox(view, "settings").value, "");
    await fill(searchbox(view, "settings"), "content");
  }
});
