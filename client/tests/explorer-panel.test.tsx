import "./dom";
import assert from "node:assert/strict";
import test, { type TestContext } from "node:test";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { ControlClient } from "../src/control-client";
import { detectComposerTrigger, insertSuggestion } from "../src/composer-suggestions";
import { editMessage, setDraftQuote, unsentMessages } from "../src/conversation-drafts";
import { ExplorerPanel } from "../src/explorer-panel";
import { archiveDisplayPath, ExplorerStore, type ExplorerOpenRequest } from "../src/explorer-store";
import type { ExplorerEntry, ExplorerFileContent, ExplorerRoot, Machine, RpcMethods } from "../src/generated/contract";
import type { ErrorToastActions } from "../src/toast-stack";
import { page } from "./dom";
import { FakeControl, FakeRpcError } from "./fake-control";
import { sessionScenario } from "./session-scenario";
import { button, openWorkspace, press } from "./workspace-dom";

const sessionId = "session:demo";
const project: ExplorerRoot = { id: "project", label: "Troupe", kind: "project", path: "/work/troupe",
  machineId: "machine:primary", branch: "integration", available: true };
const agent: ExplorerRoot = { ...project, id: "agent:rd", label: "rd", kind: "agent",
  path: "/work/rd", branch: "troupe/rd/feature" };

function entry(path: string, kind: ExplorerEntry["kind"] = "file"): ExplorerEntry {
  const name = path.split("/").at(-1)!;
  return { path, name, kind, hidden: name.startsWith(".") };
}

async function pressFileLink(root: Element, label: string) {
  const match = [...root.querySelectorAll<HTMLElement>('.explorer-markdown .markdown-file-link[role="button"]')]
    .find(item => item.textContent?.trim() === label);
  assert.ok(match, `Expected a Markdown file link matching ${label}`);
  await act(async () => match.click());
}

function directoryFixture(control: FakeControl) {
  control.handle("explorer.roots", () => ({ roots: [agent, project], defaultRootId: project.id }));
  control.handle("explorer.list", input => {
    const rootId = input.rootId ?? "project", path = input.path ?? "";
    const entries = rootId === agent.id ? [entry("agent-only.rs")]
      : path === "src" ? [entry("src/lib.rs"), entry("src/bin", "directory")]
      : path === "src/bin" ? [entry("src/bin/main.rs")]
      : [entry("src", "directory"), entry("README.md"), entry(".env")];
    return { rootId, path, entries, truncated: false };
  });
  control.handle("explorer.readFile", ({ rootId, path }) => ({ rootId: rootId ?? "project", path,
    content: "first line\nsecond line\nthird line", sizeBytes: 33, truncated: false, binary: false }));
}

async function mount(t: TestContext, control = new FakeControl()) {
  const client = new ControlClient(control.open, "explorer-panel");
  await act(async () => client.start());
  assert.equal(client.store.getState().status, "connected");
  const view = document.body.appendChild(document.createElement("div"));
  const root = createRoot(view);
  const notices: string[] = [];
  let held: { method: keyof RpcMethods; gate: Promise<void> } | undefined;
  const rpc: Pick<ControlClient, "call"> = { async call(method, input) {
    const wait = held?.method === method ? held.gate : undefined;
    if (wait) held = undefined;
    const result = await client.call(method, input);
    if (wait) await wait;
    return result;
  } };
  const render = (session = sessionId) => act(async () => root.render(
    <ExplorerPanel rpc={rpc} sessionId={session} onMention={() => {}}
      onNotify={notice => { notices.push(notice); }} />));
  t.after(() => act(() => { root.unmount(); client.stop(); view.remove(); }));
  return { view, control, rpc, render, notices,
    holdNext(method: keyof RpcMethods) {
      let release!: () => void;
      held = { method, gate: new Promise<void>(resolve => { release = resolve; }) };
      return () => act(async () => release());
    },
  };
}

function requests(control: FakeControl, method: keyof RpcMethods) {
  return control.requests.filter(request => request.method === method).map(request => request.params.input);
}

function edit(element: HTMLInputElement | HTMLSelectElement, value: string) {
  const select = element.tagName === "SELECT";
  const prototype = select ? window.HTMLSelectElement.prototype : window.HTMLInputElement.prototype;
  return act(async () => {
    Object.getOwnPropertyDescriptor(prototype, "value")!.set!.call(element, value);
    element.dispatchEvent(new window.Event(select ? "change" : "input", { bubbles: true }));
  });
}

function searchBox(view: Element, placeholder: string) {
  const field = view.querySelector<HTMLInputElement>(`input[placeholder="${placeholder}"]`);
  assert.ok(field, `Expected search field "${placeholder}"`);
  return field;
}

async function search(view: Element, control: FakeControl, placeholder: string, query: string) {
  const count = requests(control, "explorer.search").length;
  await edit(searchBox(view, placeholder), query);
  await act(async () => control.until(() => requests(control, "explorer.search").length > count));
}

function selectRoot(view: Element, id: string) {
  const select = view.querySelector<HTMLSelectElement>('select[aria-label="Root directory"]');
  assert.ok(select, "Expose the available Project and agent git worktrees in a root selector.");
  return edit(select, id);
}

async function menuAction(view: Element, label: string) {
  await press(view, "More");
  const menu = document.querySelector('[role="menu"]');
  assert.ok(menu);
  await press(menu, label);
}

test("tree loading is lazy, expanded directories collapse together and Refresh reloads the selected root", async t => {
  const { view, control, notices, render } = await mount(t);
  directoryFixture(control);
  await render();
  const options = [...view.querySelectorAll("option")];
  assert.ok(options.some(option => option.value === agent.id && option.textContent?.includes(agent.branch!)));
  assert.match(view.textContent!, /Troupe/);
  assert.equal(view.querySelector<HTMLSelectElement>("select")?.value, project.id);
  const listings = () => control.requests.filter(r => r.method === "explorer.list").map(r => [r.params.input.rootId, r.params.input.path ?? ""]);
  assert.deepEqual(listings(), [["project", ""]]);
  assert.equal(button(view, "src").getAttribute("aria-expanded"), "false");
  assert.doesNotMatch(view.textContent!, /lib\.rs|\.env/);
  await press(view, "src");
  assert.ok(button(view, "src/lib.rs"));
  await press(view, "src/bin");
  assert.ok(button(view, "src/bin/main.rs"));
  await press(view, "src");
  assert.doesNotMatch(view.textContent!, /lib\.rs/);
  await press(view, "src");
  assert.ok(button(view, "src/bin/main.rs"));
  assert.deepEqual(listings(), [["project", ""], ["project", "src"], ["project", "src/bin"]]);
  await press(view, "Collapse all");
  await press(view, "src");
  assert.equal(button(view, "src/bin").getAttribute("aria-expanded"), "false");

  await menuAction(view, "Show hidden files");
  assert.ok(button(view, ".env"));
  await menuAction(view, "Hide hidden files");
  assert.doesNotMatch(view.textContent!, /\.env/);
  t.mock.getter(globalThis, "navigator", () => page.navigator as unknown as Navigator);
  const copied = t.mock.method(window.navigator.clipboard, "writeText", async () => {});
  await menuAction(view, "Copy root path");
  assert.deepEqual(copied.mock.calls.at(-1)?.arguments, [project.path]);
  assert.match(notices.at(-1) ?? "", /copied/i);

  control.handle("explorer.list", input => ({ path: input.path ?? "", rootId: input.rootId!,
    entries: [entry("fresh.txt")], truncated: true }));
  await press(view, "Refresh");
  assert.ok(button(view, "fresh.txt"));
  assert.match(view.textContent!, /truncat|limited|only the first|more entries/i);
});

test("Names search debounces input, ignores older responses and reveals a nested directory in the tree", async t => {
  const { view, control, render, holdNext } = await mount(t);
  directoryFixture(control);
  control.handle("explorer.search", ({ rootId, query, mode }) => ({
    rootId: rootId!, query, mode, files: query === "old" ? [{ path: "obsolete.ts", kind: "file" }] : [{ path: "src/bin", kind: "directory" }, { path: "src/lib.rs", kind: "file" }],
    matches: [], truncated: false,
  }));
  await render();
  const releaseOld = holdNext("explorer.search");
  await edit(searchBox(view, "Find files"), "o");
  await search(view, control, "Find files", "old");
  await search(view, control, "Find files", "new");
  assert.deepEqual(control.requests.filter(r => r.method === "explorer.search").map(r => [r.params.input.mode, r.params.input.query]),
    [["names", "old"], ["names", "new"]]);
  assert.ok(button(view, "src/lib.rs").textContent?.includes("src/lib.rs"));
  await releaseOld();
  assert.doesNotMatch(view.textContent!, /obsolete/);
  await press(view, "src/lib.rs");
  assert.ok(button(view, "Back"));
  await press(view, "Back");
  assert.equal(searchBox(view, "Find files").value, "new");
  await press(view, "src/bin");
  assert.equal(searchBox(view, "Find files").value, "");
  assert.equal(button(view, "src").getAttribute("aria-expanded"), "true");
  assert.equal(button(view, "src/bin").getAttribute("aria-expanded"), "true");
  assert.ok(button(view, "src/bin/main.rs"));
});

test("returning from another file does not scroll back to a previously revealed search directory", async t => {
  const { view, control, render } = await mount(t);
  directoryFixture(control);
  control.handle("explorer.search", ({ rootId, query, mode }) => ({ rootId: rootId!, query, mode,
    files: [{ path: "src/bin", kind: "directory" }], matches: [], truncated: false }));
  await render();
  await search(view, control, "Find files", "bin");
  const scroll = t.mock.method(window.HTMLElement.prototype, "scrollIntoView", () => {});
  const reveals = () => scroll.mock.calls.filter(call => call.this instanceof window.HTMLElement
    && call.this.getAttribute("aria-label") === "src/bin").length;
  await press(view, "src/bin");
  const initial = reveals();
  assert.ok(initial > 0, "Selecting a directory search result must reveal the tree row.");
  await press(view, "README.md");
  await press(view, "Back");
  assert.equal(button(view, "src/bin").getAttribute("aria-expanded"), "true");
  assert.equal(reveals(), initial, "Clear the directory reveal after opening another file so Back does not scroll to the old search result.");
});

test("More returns focus to its trigger on Escape and closes when clicking outside", async t => {
  const { view, control, render } = await mount(t);
  directoryFixture(control);
  await render();
  const more = button(view, "More");
  const menu = () => document.querySelector('[role="menu"][aria-label="Explorer options"]');
  await press(view, "More");
  const open = menu();
  assert.ok(open);
  const escape = new window.KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true });
  await act(async () => { button(open, "Copy root path").dispatchEvent(escape); });
  assert.equal(escape.defaultPrevented, true);
  assert.equal(menu(), null);
  assert.equal(document.activeElement, more);
  await press(view, "More");
  assert.ok(menu());
  await act(async () => { searchBox(view, "Find files").click(); });
  assert.equal(menu(), null);
  assert.equal(more.getAttribute("aria-expanded"), "false");
});

test("a second pointer click on More closes the Explorer menu", async t => {
  const { view, control, render } = await mount(t);
  directoryFixture(control);
  await render();
  const more = button(view, "More");
  const menu = () => document.querySelector('[role="menu"][aria-label="Explorer options"]');
  async function clickMore() {
    await act(async () => { more.dispatchEvent(new window.PointerEvent("pointerdown", { bubbles: true, button: 0 })); });
    await act(async () => more.click());
  }
  await clickMore();
  assert.ok(menu());
  assert.equal(more.getAttribute("aria-expanded"), "true");
  await clickMore();
  assert.ok(menu() === null, "Clicking More a second time must close the menu without reopening it on click.");
  assert.equal(more.getAttribute("aria-expanded"), "false");
});

test("the right-aligned Explorer menu survives pending scroll until its trigger moves", async t => {
  const { view, control, render } = await mount(t);
  directoryFixture(control);
  await render();
  const more = button(view, "More");
  let left = 100;
  t.mock.method(more, "getBoundingClientRect", () => new window.DOMRect(left, 30, 24, 24));
  await press(view, "More");
  const menu = document.querySelector('[role="menu"][aria-label="Explorer options"]');
  assert.ok(menu);
  await act(() => { view.dispatchEvent(new window.Event("scroll")); });
  assert.ok(menu.isConnected);
  left -= 12;
  await act(() => { view.dispatchEvent(new window.Event("scroll")); });
  assert.equal(menu.isConnected, false);
});

test("Retry repeats a failed search on the same root and replaces the error with fresh results", async t => {
  const { view, control, render } = await mount(t);
  directoryFixture(control);
  control.handle("explorer.search", () => { throw new FakeRpcError("Machine unavailable", -32603); });
  await render();
  await selectRoot(view, agent.id);
  await search(view, control, "Find files", "agent");
  const error = view.querySelector('[role="alert"]');
  assert.ok(error);
  control.handle("explorer.search", ({ rootId, query, mode }) => ({ rootId: rootId!, query, mode,
    files: [{ path: "agent-only.rs", kind: "file" }], matches: [], truncated: false }));
  await press(error, "Retry");
  const input = { sessionId, rootId: agent.id, mode: "names", query: "agent" };
  assert.deepEqual(requests(control, "explorer.search"), [input, input]);
  assert.equal(searchBox(view, "Find files").value, "agent");
  assert.equal(view.querySelector('[role="alert"]'), null);
  assert.ok(button(view, "agent-only.rs"));
});

test("Contents groups and highlights hits, opens the target line, refreshes and returns to the same search", async t => {
  const { view, control, render } = await mount(t);
  directoryFixture(control);
  control.handle("explorer.search", ({ rootId, mode, query }) => ({ rootId: rootId!, mode, query, files: [], truncated: true,
    matches: [2, 3].map(line => ({ path: "src/lib.rs", line, column: 1, text: `LiNe ${line}` })) }));
  await render();
  await press(view, "Contents");
  assert.match(view.textContent!, /type to search file contents/i);
  assert.equal(requests(control, "explorer.search").length, 0);
  await search(view, control, "Search in files", "line");
  assert.ok(button(view, "src/lib.rs, line 2"));
  assert.ok(button(view, "src/lib.rs, line 3"));
  assert.deepEqual([...view.querySelectorAll("mark")].map(mark => mark.textContent), ["LiNe", "LiNe"]);
  const group = view.querySelector('section[aria-label="src/lib.rs"]');
  assert.equal(group?.querySelectorAll("button").length, 2, "Group hits from the same file under one path.");
  assert.match(view.textContent!, /truncat|limited|only the first|more results/i);
  await press(view, "Refresh");
  assert.equal(requests(control, "explorer.search").length, 2);
  const scroll = t.mock.method(window.HTMLElement.prototype, "scrollIntoView", () => {});
  await press(view, "src/lib.rs, line 2");
  const current = view.querySelector('[data-line="2"][aria-current="location"]');
  assert.match(current?.textContent ?? "", /second line/);
  assert.match(view.querySelector('[data-line="1"]')?.textContent ?? "", /first line/);
  assert.ok(scroll.mock.calls.some(call => call.this === current && typeof call.arguments[0] === "object" && call.arguments[0].block === "center"));
  const path = view.querySelector('[title="src/lib.rs"]');
  assert.ok(path);
  const copy = t.mock.method(window.navigator.clipboard, "writeText", async () => {});
  t.mock.getter(globalThis, "navigator", () => page.navigator as unknown as Navigator);
  await press(view, "Copy path");
  assert.deepEqual(copy.mock.calls.at(-1)?.arguments, ["src/lib.rs"]);
  await press(view, "Refresh");
  assert.equal(requests(control, "explorer.readFile").length, 2);
  await press(view, "Back");
  assert.equal(searchBox(view, "Search in files").value, "line");
  assert.ok(button(view, "src/lib.rs, line 2"));
  await press(view, "Clear search");
  assert.equal(searchBox(view, "Search in files").value, "");
});

test("a content hit beyond the first preview gets one larger read and explains the limit if the target is still unavailable", async t => {
  const { view, control, render } = await mount(t);
  directoryFixture(control);
  control.handle("explorer.search", ({ rootId, mode, query }) => ({ rootId: rootId!, mode, query, files: [], truncated: false,
    matches: [2, 8].map(line => ({ path: "notes.txt", line, column: 1, text: query })) }));
  control.handle("explorer.readFile", ({ rootId, path, maxBytes }) => ({ rootId: rootId!, path, binary: false,
    sizeBytes: 600_000, truncated: true, content: maxBytes ? "one\nmatch here\n" : "one\n" }));
  await render();
  await press(view, "Contents");
  await search(view, control, "Search in files", "match");
  await press(view, "notes.txt, line 2");
  assert.match(view.querySelector('[data-line="2"][aria-current="location"]')?.textContent ?? "", /match here/);
  await press(view, "Back");
  await press(view, "notes.txt, line 8");
  assert.match(view.textContent!, /line 8.*preview limit/i);
  assert.equal(view.querySelector('[aria-current="location"]'), null);
  const maxBytes = control.requests.filter(r => r.method === "explorer.readFile").map(r => r.params.input.maxBytes);
  assert.deepEqual(maxBytes, [undefined, 524288, undefined, 524288], "Cap each target-line lookup at one additional bounded read.");
});

test("long previews retain the first and last lines and center a distant hit before and after Refresh", async t => {
  const { view, control, render } = await mount(t);
  directoryFixture(control);
  const lines = Array.from({ length: 9_000 }, (_, n) => `source ${n + 1}`);
  const content = lines.join("\n");
  control.handle("explorer.search", ({ rootId, query, mode }) => ({ rootId: rootId!, query, mode, files: [], truncated: false,
    matches: [{ path: "long.txt", line: 8193, column: 8, text: "source 8193" }] }));
  control.handle("explorer.readFile", ({ rootId, path }) => ({ rootId: rootId!, path, content,
    sizeBytes: content.length, binary: false, truncated: false }));
  const scroll = t.mock.method(window.HTMLElement.prototype, "scrollIntoView", () => {});
  await render();
  await press(view, "Contents");
  await search(view, control, "Search in files", "8193");
  await press(view, "long.txt, line 8193");
  for (const refresh of [false, true]) {
    if (refresh) await press(view, "Refresh");
    const source = view.querySelector('[aria-label="File contents"]');
    assert.ok(source);
    const target = source.querySelector('[data-line="8193"][aria-current="location"]');
    assert.match(target?.textContent ?? "", /source 8193/);
    assert.match(source.textContent!, /source 1\b/);
    assert.match(source.textContent!, /source 9000/);
    assert.ok(source.querySelectorAll("[data-line]").length < 2_000, "Keep the full text without allocating a row element for every line.");
    assert.ok(scroll.mock.calls.some(call => call.this === target && typeof call.arguments[0] === "object" && call.arguments[0].block === "center"));
  }
});

test("preview handles loading, read failure and retry, binary, empty and truncated text", async t => {
  const { view, control, render, holdNext } = await mount(t);
  directoryFixture(control);
  const file: ExplorerFileContent = { rootId: "project", path: "README.md", content: "", binary: true, sizeBytes: 2048, truncated: false };
  let fail = false;
  control.handle("explorer.readFile", () => {
    if (fail) throw new FakeRpcError("Read failed", -32603);
    return file;
  });
  await render();
  const release = holdNext("explorer.readFile");
  await press(view, "README.md");
  assert.match(view.textContent!, /loading/i);
  await release();
  assert.match(view.textContent!, /Binary file preview is not supported/i);
  assert.match(view.textContent!, /2[.,0-9 ]*\s*(KiB|KB)|2,?048\s*(B|bytes)/i);
  file.binary = false;
  file.sizeBytes = 0;
  await press(view, "Refresh");
  assert.match(view.textContent!, /Empty file/i);
  fail = true;
  await press(view, "Refresh");
  assert.ok(view.querySelector('[role="alert"]'));
  fail = false;
  Object.assign(file, { truncated: true, sizeBytes: 999999, content: "partial first line" });
  await press(view, "Retry");
  assert.match(view.textContent!, /Preview truncated to first/i);
  assert.match(view.textContent!, /partial first line/);
});

test("switching roots and Sessions discards previously expanded directories, previews and late replies", async t => {
  const { view, control, render, holdNext } = await mount(t);
  directoryFixture(control);
  await render();
  await press(view, "src");
  const releaseProject = holdNext("explorer.readFile");
  await press(view, "src/lib.rs");
  await selectRoot(view, agent.id);
  assert.ok(button(view, "agent-only.rs"));
  await releaseProject();
  assert.doesNotMatch(view.textContent!, /first line|lib\.rs/);
  await selectRoot(view, project.id);
  assert.equal(button(view, "src").getAttribute("aria-expanded"), "false");
  await press(view, "src");
  const releaseSession = holdNext("explorer.list");
  await press(view, "src/bin");
  control.handle("explorer.list", ({ path, rootId, sessionId }) => ({ rootId: rootId!, path: path ?? "",
    entries: [entry(sessionId === "session:next" ? "next-only.txt" : "other.txt")], truncated: false }));
  await render("session:next");
  assert.ok(button(view, "next-only.txt"));
  await releaseSession();
  assert.ok(button(view, "next-only.txt"));
  assert.doesNotMatch(view.textContent!, /main\.rs|lib\.rs|first line/);
  assert.deepEqual(control.requests.filter(r => r.method === "explorer.roots").map(r => r.params.input.sessionId), [sessionId, "session:next"]);
});

for (const stale of ["error", "outdated roots"] as const) {
  test(`a delayed Refresh reply with ${stale} cannot replace the newly selected root`, async t => {
    const { view, control, render } = await mount(t);
    directoryFixture(control);
    await render();
    const release = control.hold("explorer.roots");
    control.handle("explorer.roots", () => {
      if (stale === "error") throw new FakeRpcError("Could not load old roots", -32603);
      return { roots: [project], defaultRootId: project.id };
    });
    await press(view, "Refresh");
    await selectRoot(view, agent.id);
    assert.ok(button(view, "agent-only.rs"));
    const listings = requests(control, "explorer.list").length;
    await act(async () => release());
    assert.ok(view.querySelector('[role="alert"]') === null, "Ignore stale Refresh errors after switching roots so the Agent tree remains visible.");
    assert.equal(view.querySelector<HTMLSelectElement>('select[aria-label="Root directory"]')?.value, agent.id,
      "Ignore stale Refresh results after switching roots so the selected Agent root cannot revert to Project.");
    assert.ok(button(view, "agent-only.rs"));
    assert.equal(requests(control, "explorer.list").length, listings, "Do not reload the current tree in response to a stale Refresh result.");
  });
}

test("first subscription keeps the loading snapshot and an offline root clears the pending search", async t => {
  const { rpc, control } = await mount(t);
  directoryFixture(control);
  const store = new ExplorerStore(rpc, sessionId);
  const initial = store.getSnapshot();
  const notify = t.mock.fn();
  t.after(store.subscribe(notify));
  assert.equal(notify.mock.callCount(), 0, "Notify subscribers only when the loading state changes.");
  assert.equal(store.getSnapshot(), initial);
  await control.until(() => store.getSnapshot().rootId === project.id);
  store.setQuery("notes");
  assert.equal(store.getSnapshot().search.loading, true);
  control.handle("explorer.roots", () => ({ roots: [{ ...project, available: false }] }));
  store.refresh();
  await control.until(() => store.getSnapshot().roots[0]?.available === false);
  assert.equal(store.getSnapshot().search.loading, false, "Clear the pending search state when the root goes offline.");
});

test("a Refresh that reports the selected root offline cancels its pending debounced search", async t => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const { view, control, render } = await mount(t);
  directoryFixture(control);
  await render();
  await edit(searchBox(view, "Find files"), "notes");
  control.handle("explorer.roots", () => ({ roots: [{ ...project, available: false }], defaultRootId: project.id }));
  await press(view, "Refresh");
  assert.match(view.querySelector('[role="alert"]')?.textContent ?? "", /offline/i);
  await act(async () => t.mock.timers.tick(1000));
  assert.equal(requests(control, "explorer.search").length, 0,
    "Cancel the pending search when Refresh marks the same root offline. Do not query the offline Machine when the debounce timer expires.");
});

test("switching search mode uses the current query immediately and cancels its pending Names lookup", async t => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const { view, control, render } = await mount(t);
  directoryFixture(control);
  control.handle("explorer.search", ({ rootId, mode, query }) => ({ rootId: rootId!, mode, query, files: [], matches: [], truncated: false }));
  await render();
  await edit(searchBox(view, "Find files"), "notes");
  await press(view, "Contents");
  const input = { sessionId, rootId: project.id, mode: "contents", query: "notes" };
  assert.deepEqual(requests(control, "explorer.search"), [input], "Switching modes must search the current query immediately without waiting for the typing debounce.");
  await act(async () => t.mock.timers.tick(1000));
  assert.deepEqual(requests(control, "explorer.search"), [input], "Cancel the old Names search when switching modes.");
});

test("empty and offline roots and failed directory reads show retryable English states", async t => {
  const { view, control, render } = await mount(t);
  directoryFixture(control);
  control.handle("explorer.roots", () => { throw new FakeRpcError("Machine unavailable", -32603); });
  await render();
  assert.ok(view.querySelector('[role="alert"]'));
  assert.doesNotMatch(view.textContent!, /Machine unavailable/);
  control.handle("explorer.roots", () => ({ roots: [], defaultRootId: null }));
  await press(view, "Retry");
  assert.match(view.textContent!, /no .*director|no .*root/i);
  control.handle("explorer.roots", () => ({ roots: [{ ...project, available: false }], defaultRootId: "project" }));
  await render("session:offline");
  assert.match(view.textContent!, /offline|unavailable/i);
  assert.equal(requests(control, "explorer.list").length, 0);
  directoryFixture(control);
  control.handle("explorer.list", () => { throw new FakeRpcError("Unavailable path", -32004); });
  await press(view, "Retry");
  assert.ok(view.querySelector('[role="alert"]'));
  directoryFixture(control);
  await press(view, "Retry");
  assert.ok(button(view, "README.md"));
});

test("Alt-clicking a Markdown web link in Explorer opens the Browser in the same Session", async t => {
  const scenario = sessionScenario();
  scenario.update({ name: "Markdown preview" });
  directoryFixture(scenario.control);
  scenario.control.handle("explorer.readFile", ({ rootId, path }) => ({ rootId: rootId ?? "project", path,
    content: "[Guide](https://example.org/guide)", sizeBytes: 34, truncated: false, binary: false }));
  const { view } = await openWorkspace(t, scenario.control, undefined, sessionId);
  await press(view, "Show right sidebar");
  await press(view.querySelector('[role="tablist"][aria-label="Right sidebar tabs"]')!, "Explorer");
  await press(view.querySelector('[aria-label="Explorer panel"]')!, "README.md");
  const link = view.querySelector(".explorer-markdown a")!;
  const event = new window.MouseEvent("click", { altKey: true, bubbles: true, cancelable: true });
  await act(async () => { link.dispatchEvent(event); });
  assert.ok(event.defaultPrevented);
  assert.equal(view.querySelector<HTMLInputElement>(".browser-url-text")?.value, "https://example.org/guide");
});

test("mention from the Board opens Manager chat, preserves the draft and quote, and focuses the composer", async t => {
  const scenario = sessionScenario();
  scenario.update({ name: "Explorer project" });
  directoryFixture(scenario.control);
  t.after(() => { unsentMessages.setState({}, true); });
  const { view } = await openWorkspace(t, scenario.control, undefined, sessionId);
  await act(async () => {
    editMessage("session:other", "Other Session draft");
    editMessage(sessionId, "Look here");
    setDraftQuote(sessionId, { entryId: "entry:idea", author: "Manager", excerpt: "Keep this quote" });
  });
  await press(view.querySelector(".topbar")!, "Board");
  assert.equal(view.querySelector(".stage-split")?.getAttribute("data-active-view"), "board");
  await press(view, "Show right sidebar");
  await press(view.querySelector('[role="tablist"][aria-label="Right sidebar tabs"]')!, "Explorer");
  const panel = () => view.querySelector('[aria-label="Explorer panel"]')!;
  await press(panel(), "src");
  await press(panel(), "src/lib.rs");
  await press(panel(), "@ Mention");
  assert.equal(view.querySelector(".stage-split")?.getAttribute("data-active-view"), "chat");
  const draft = unsentMessages.getState()[sessionId];
  assert.equal(draft.text, "Look here @src/lib.rs ");
  assert.equal(draft.quote?.excerpt, "Keep this quote");
  assert.equal(unsentMessages.getState()["session:other"].text, "Other Session draft");
  assert.equal(document.activeElement, view.querySelector("[data-manager-input]"));
  assert.equal(scenario.control.requests.filter(r => r.method === "conversation.send").length, 0);
  await act(async () => scenario.update({ conversationState: { kind: "stopped" }, managerState: { kind: "closed" } }));
  assert.equal(button(panel(), "@ Mention").disabled, true);
  await act(async () => scenario.update({ phase: "archived" }));
  assert.equal(button(panel(), "@ Mention").disabled, true);
});

test("mention in Manager chat matches Composer completion for paths containing spaces and quotes", async t => {
  const scenario = sessionScenario();
  scenario.update({ name: "Explorer project" });
  directoryFixture(scenario.control);
  const paths = ["docs/my spec.md", 'docs/"draft".md'];
  scenario.control.handle("explorer.list", ({ rootId, path }) => ({ rootId: rootId!, path: path ?? "",
    entries: path === "docs" ? paths.map(path => entry(path)) : [entry("docs", "directory")], truncated: false }));
  t.after(() => { unsentMessages.setState({}, true); });
  const { view } = await openWorkspace(t, scenario.control, undefined, sessionId);
  await press(view, "Show right sidebar");
  await press(view.querySelector('[role="tablist"][aria-label="Right sidebar tabs"]')!, "Explorer");
  const panel = view.querySelector('[aria-label="Explorer panel"]')!;
  await press(panel, "docs");
  const prefix = "Please read ";
  const typed = prefix + "@";
  const trigger = detectComposerTrigger(typed, typed.length, typed.length)!;
  for (const path of paths) {
    await press(panel, path);
    await act(async () => editMessage(sessionId, prefix));
    assert.equal(view.querySelector(".stage-split")?.getAttribute("data-active-view"), "chat");
    await press(panel, "@ Mention");
    const expected = insertSuggestion(typed, trigger, { kind: "file", path }).text;
    assert.equal(expected, prefix + "@" + JSON.stringify(path) + " ");
    assert.equal(unsentMessages.getState()[sessionId].text, expected,
      "Explorer @ Mention must use the Composer file reference format and quote paths containing spaces or quotes.");
    assert.equal(document.activeElement, view.querySelector("[data-manager-input]"));
    await press(panel, "Back");
  }
});

test("multi-machine Explorer labels each root with its Machine and disables only offline roots", async t => {
  const control = new FakeControl();
  const machines: Machine[] = [
    {
      id: "machine:primary",
      address: { kind: "ssh", host: "127.0.0.1" },
      config: { name: "mac-studio", canSleep: false },
      hcMachineId: "primary",
      hcVersionStatus: "supported",
      connection: "online",
      setup: { kind: "ready" },
      cliHealth: [],
      toolHealth: [],
    },
    {
      id: "machine:worker",
      address: { kind: "ssh", host: "10.0.0.2" },
      config: { name: "gpu-box", canSleep: false },
      hcMachineId: "worker",
      hcVersionStatus: "supported",
      connection: "offline",
      setup: { kind: "ready" },
      cliHealth: [],
      toolHealth: [],
    },
  ];
  const onlineProject: ExplorerRoot = {
    id: "project", label: "Troupe", kind: "project", path: "/work/troupe",
    machineId: "machine:primary", branch: "integration", available: true,
  };
  const offlineAgent: ExplorerRoot = {
    id: "agent:rd", label: "rd", kind: "agent", path: "/work/rd",
    machineId: "machine:worker", branch: "troupe/rd/feature", available: false,
  };
  control.handle("explorer.roots", () => ({ roots: [onlineProject, offlineAgent], defaultRootId: onlineProject.id }));
  control.handle("explorer.list", ({ rootId, path }) => ({
    rootId: rootId ?? "project",
    path: path ?? "",
    entries: [entry("README.md")],
    truncated: false,
  }));

  const client = new ControlClient(control.open, "explorer-multi");
  await act(async () => client.start());
  const view = document.body.appendChild(document.createElement("div"));
  const root = createRoot(view);
  t.after(() => act(() => { root.unmount(); client.stop(); view.remove(); }));

  await act(async () => root.render(
    <ExplorerPanel rpc={client} sessionId={sessionId} machines={machines} controlMachineId="machine:primary"
      onMention={() => {}} onNotify={() => {}} />,
  ));

  const options = [...view.querySelectorAll("option")];
  assert.equal(options.length, 2);
  assert.equal(options[0].value, onlineProject.id);
  assert.equal(options[0].disabled, false);
  assert.match(options[0].textContent ?? "", /Troupe \(Project\) · mac-studio · integration/);
  assert.equal(options[1].value, offlineAgent.id);
  assert.equal(options[1].disabled, true);
  assert.equal(options[1].getAttribute("data-offline"), "true");
  assert.match(options[1].textContent ?? "", /rd · gpu-box · troupe\/rd\/feature \(Offline\)/);
  assert.ok(button(view, "README.md"));
  assert.equal(view.querySelector('[role="alert"]'), null);

  control.handle("explorer.roots", () => ({
    roots: [{ ...offlineAgent, available: false }],
    defaultRootId: offlineAgent.id,
  }));
  await press(view, "Refresh");
  assert.match(view.querySelector('[role="alert"]')?.textContent ?? "", /Machine gpu-box is offline\./);
  assert.equal(view.querySelector(".explorer-root")?.getAttribute("data-offline"), "true");
});

test("Session root labels omit Project suffix and show previous offline session roots cleanly", async t => {
  const control = new FakeControl();
  const machines: Machine[] = [
    {
      id: "machine:primary",
      address: { kind: "ssh", host: "127.0.0.1" },
      config: { name: "mac-studio", canSleep: false },
      hcMachineId: "primary",
      hcVersionStatus: "supported",
      connection: "online",
      setup: { kind: "ready" },
      cliHealth: [],
      toolHealth: [],
    },
    {
      id: "machine:worker",
      address: { kind: "ssh", host: "10.0.0.2" },
      config: { name: "gpu-box", canSleep: false },
      hcMachineId: "worker",
      hcVersionStatus: "supported",
      connection: "offline",
      setup: { kind: "ready" },
      cliHealth: [],
      toolHealth: [],
    },
  ];
  const sessionRoot: ExplorerRoot = {
    id: "session",
    label: "Session",
    kind: "session",
    path: "/runs/abc/troupe/demo",
    machineId: "machine:primary",
    branch: null,
    available: true,
  };
  const previousSessionRoot: ExplorerRoot = {
    id: "session:remote:0",
    label: "Session (previous)",
    kind: "session",
    path: "/remote/runs/demo",
    machineId: "machine:worker",
    branch: null,
    available: false,
  };
  control.handle("explorer.roots", () => ({
    roots: [sessionRoot, previousSessionRoot, project],
    defaultRootId: sessionRoot.id,
  }));
  control.handle("explorer.list", ({ rootId, path }) => ({
    rootId: rootId ?? "session",
    path: path ?? "",
    entries: [entry("delivery-phase1.md")],
    truncated: false,
  }));

  const client = new ControlClient(control.open, "explorer-session-root");
  await act(async () => client.start());
  const view = document.body.appendChild(document.createElement("div"));
  const root = createRoot(view);
  t.after(() => act(() => { root.unmount(); client.stop(); view.remove(); }));

  await act(async () => root.render(
    <ExplorerPanel rpc={client} sessionId={sessionId} machines={machines} controlMachineId="machine:primary"
      onMention={() => {}} onNotify={() => {}} />,
  ));

  const options = [...view.querySelectorAll("option")];
  assert.equal(options[0].textContent, "Session · mac-studio");
  assert.doesNotMatch(options[0].textContent ?? "", /\(Project\)/);
  assert.equal(options[1].textContent, "Session (previous) · gpu-box (Offline)");
  assert.equal(options[1].disabled, true);
  assert.equal(options[2].textContent, "Troupe (Project) · mac-studio · integration");
});

test("Markdown preview supports Preview/Source toggle, nested relative link navigation, Back history stack and rapid-click cancellation", async t => {
  const { view, control, rpc, holdNext } = await mount(t);
  const sessionRoot: ExplorerRoot = {
    id: "session",
    label: "Session",
    kind: "session",
    path: "/runs/s1",
    machineId: "machine:primary",
    branch: null,
    available: true,
  };
  control.handle("explorer.roots", () => ({ roots: [sessionRoot, project], defaultRootId: sessionRoot.id }));
  control.handle("explorer.list", ({ rootId, path }) => ({
    rootId: rootId ?? "session",
    path: path ?? "",
    entries: rootId === "session" ? [entry("delivery-phase1.md")] : [entry("CONTRIBUTING.md")],
    truncated: false,
  }));
  control.handle("explorer.readFile", ({ rootId, path }) => {
    if (path === "delivery-phase1.md") {
      return {
        rootId: rootId ?? "session",
        path,
        content: "# Delivery\nSee [README](oss-snapshot-preview/README.md) and [Slow](slow.md) and [Fast](fast.md).",
        sizeBytes: 90,
        truncated: false,
        binary: false,
      };
    }
    if (path === "oss-snapshot-preview/README.md") {
      return {
        rootId: rootId ?? "session",
        path,
        content: "# Snapshot\nRead [Contributing](../../CONTRIBUTING.md).",
        sizeBytes: 56,
        truncated: false,
        binary: false,
      };
    }
    if (path === "CONTRIBUTING.md") {
      return {
        rootId: rootId ?? "project",
        path,
        content: "# Contributing\nLine two.",
        sizeBytes: 24,
        truncated: false,
        binary: false,
      };
    }
    return {
      rootId: rootId ?? "session",
      path,
      content: `# ${path}`,
      sizeBytes: path.length + 2,
      truncated: false,
      binary: false,
    };
  });
  control.handle("explorer.resolvePath", input => {
    if (input.target === "oss-snapshot-preview/README.md") {
      return { status: "file", rootId: "session", path: "oss-snapshot-preview/README.md", displayPath: "/runs/s1/oss-snapshot-preview/README.md" };
    }
    if (input.target === "../../CONTRIBUTING.md") {
      return { status: "file", rootId: "project", path: "CONTRIBUTING.md", displayPath: "/work/troupe/CONTRIBUTING.md" };
    }
    if (input.target === "slow.md") {
      return { status: "file", rootId: "session", path: "slow.md", displayPath: "/runs/s1/slow.md" };
    }
    return { status: "file", rootId: "session", path: "fast.md", displayPath: "/runs/s1/fast.md" };
  });

  const host = document.body.appendChild(document.createElement("div"));
  const root = createRoot(host);
  t.after(() => act(() => { root.unmount(); host.remove(); }));
  await act(async () => root.render(<ExplorerPanel rpc={rpc} sessionId={sessionId} onMention={() => {}} onNotify={() => {}} />));
  assert.ok(view);

  await press(host, "delivery-phase1.md");
  assert.ok(host.querySelector(".explorer-markdown h1"));
  assert.equal(button(host, "Preview").getAttribute("aria-pressed"), "true");
  assert.equal(button(host, "Source").getAttribute("aria-pressed"), "false");

  const readsBeforeToggle = requests(control, "explorer.readFile").length;
  await press(host, "Source");
  assert.ok(host.querySelector(".explorer-source"));
  assert.equal(requests(control, "explorer.readFile").length, readsBeforeToggle);
  await press(host, "Preview");
  assert.ok(host.querySelector(".explorer-markdown"));

  await pressFileLink(host, "README");
  assert.equal(host.querySelector(".explorer-markdown h1")?.textContent, "Snapshot");
  assert.deepEqual(requests(control, "explorer.resolvePath").at(-1), {
    sessionId,
    target: "oss-snapshot-preview/README.md",
    baseRootId: "session",
    basePath: "delivery-phase1.md",
  });

  await pressFileLink(host, "Contributing");
  assert.equal(host.querySelector(".explorer-markdown h1")?.textContent, "Contributing");
  assert.equal(host.querySelector<HTMLSelectElement>('select[aria-label="Root directory"]')?.value, "project");
  assert.deepEqual(requests(control, "explorer.resolvePath").at(-1), {
    sessionId,
    target: "../../CONTRIBUTING.md",
    baseRootId: "session",
    basePath: "oss-snapshot-preview/README.md",
  });

  await press(host, "Back");
  assert.equal(host.querySelector(".explorer-markdown h1")?.textContent, "Snapshot");
  assert.equal(host.querySelector<HTMLSelectElement>('select[aria-label="Root directory"]')?.value, "session");

  await press(host, "Back");
  assert.equal(host.querySelector(".explorer-markdown h1")?.textContent, "Delivery");

  const releaseSlow = holdNext("explorer.resolvePath");
  await pressFileLink(host, "Slow");
  await pressFileLink(host, "Fast");
  assert.equal(host.querySelector(".explorer-markdown h1")?.textContent, "fast.md");
  await releaseSlow();
  assert.equal(host.querySelector(".explorer-markdown h1")?.textContent, "fast.md",
    "Late resolvePath response from an earlier nested link click must not overwrite a newer navigation.");

  await press(host, "Back");
  assert.equal(host.querySelector(".explorer-markdown h1")?.textContent, "Delivery");
  await press(host, "Back");
  assert.ok(button(host, "delivery-phase1.md"));
});

test("line range open defaults Markdown to Source, highlights every line in range without grouping, and expands reads to 512 KiB", async t => {
  const { control, rpc } = await mount(t);
  directoryFixture(control);
  const longLines = Array.from({ length: 2400 }, (_, i) => `row ${i + 1}`);
  const fullText = longLines.join("\n");
  const shortText = longLines.slice(0, 65).join("\n");
  control.handle("explorer.readFile", ({ rootId, path, maxBytes }) => ({
    rootId: rootId ?? "project",
    path,
    content: maxBytes ? fullText : shortText,
    sizeBytes: fullText.length,
    truncated: !maxBytes,
    binary: false,
  }));

  const host = document.body.appendChild(document.createElement("div"));
  const root = createRoot(host);
  t.after(() => act(() => { root.unmount(); host.remove(); }));
  const scroll = t.mock.method(window.HTMLElement.prototype, "scrollIntoView", () => {});

  const request: ExplorerOpenRequest = {
    seq: 1,
    target: { kind: "file", rootId: "project", path: "README.md", startLine: 70, endLine: 74 },
  };
  await act(async () => root.render(
    <ExplorerPanel rpc={rpc} sessionId={sessionId} openRequest={request} onMention={() => {}} onNotify={() => {}} />,
  ));

  assert.equal(button(host, "Source").getAttribute("aria-pressed"), "true");
  const readSizes = control.requests.filter(r => r.method === "explorer.readFile").map(r => r.params.input.maxBytes);
  assert.deepEqual(readSizes, [undefined, 524288]);
  const highlighted = [...host.querySelectorAll('[aria-current="location"]')].map(el => el.getAttribute("data-line"));
  assert.deepEqual(highlighted, ["70", "71", "72", "73", "74"]);
  const anchor = host.querySelector('[data-line="70"][aria-current="location"]');
  assert.ok(scroll.mock.calls.some(call => call.this === anchor && typeof call.arguments[0] === "object" && call.arguments[0].block === "center"));
});

test("image preview supports zoom controls 50%-250%, Fit toggle and >5 MiB notice", async t => {
  const { control, rpc } = await mount(t);
  directoryFixture(control);
  const tinyPngBase64 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
  let oversized = false;
  control.handle("explorer.readFile", ({ rootId, path }) => ({
    rootId: rootId ?? "project",
    path,
    content: "",
    binary: true,
    sizeBytes: oversized ? 5_500_000 : 68,
    truncated: oversized,
    imageMime: "image/png",
    imageBase64: oversized ? null : tinyPngBase64,
  }));

  const host = document.body.appendChild(document.createElement("div"));
  const root = createRoot(host);
  t.after(() => act(() => { root.unmount(); host.remove(); }));

  const openShot: ExplorerOpenRequest = {
    seq: 1,
    target: { kind: "file", rootId: "project", path: "shot.png" },
  };
  await act(async () => root.render(
    <ExplorerPanel rpc={rpc} sessionId={sessionId} openRequest={openShot} onMention={() => {}} onNotify={() => {}} />,
  ));

  const img = host.querySelector<HTMLImageElement>(".explorer-image-stage img")!;
  assert.ok(img);
  assert.match(img.src, /^blob:/);
  assert.match(host.querySelector(".explorer-image-meta")?.textContent ?? "", /PNG · 68 B/);
  assert.equal(button(host, "Fit").getAttribute("aria-pressed"), "true");
  assert.equal(host.querySelector(".explorer-image-stage")?.getAttribute("data-zoom"), "fit");

  await press(host, "Zoom in");
  assert.equal(host.querySelector(".explorer-image-stage")?.getAttribute("data-zoom"), "125");
  assert.equal(button(host, "Fit").getAttribute("aria-pressed"), "false");
  for (let i = 0; i < 6; i++) await press(host, "Zoom in");
  assert.equal(host.querySelector(".explorer-image-stage")?.getAttribute("data-zoom"), "250");
  assert.equal(button(host, "Zoom in").disabled, true);

  await press(host, "Actual size (100%)");
  assert.equal(host.querySelector(".explorer-image-stage")?.getAttribute("data-zoom"), "100");
  await press(host, "Zoom out");
  await press(host, "Zoom out");
  assert.equal(host.querySelector(".explorer-image-stage")?.getAttribute("data-zoom"), "50");
  assert.equal(button(host, "Zoom out").disabled, true);

  await press(host, "Fit");
  assert.equal(button(host, "Fit").getAttribute("aria-pressed"), "true");

  oversized = true;
  await press(host, "Refresh");
  assert.equal(host.querySelector(".explorer-image-stage"), null);
  assert.match(host.textContent ?? "", /Image exceeds 5 MiB preview limit \(5\.2 MiB\)\./);
});

test("archived read-only copy renders UTF-8 Markdown and PNG magic bytes even when roots are empty, disables Mention and resolves nested links with session base", async t => {
  const { control, rpc } = await mount(t);
  control.handle("explorer.roots", () => ({ roots: [], defaultRootId: null }));
  const mdText = "# Archived Report\nSee [Shot](shot.png) and [Missing](gone.md) and [Outside](/etc/hosts) and [Removed](old.md) and [Offline](remote.md).";
  const mdBytes = Buffer.from(mdText, "utf8");
  const pngBytes = Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=", "base64");
  control.handle("archive.readFile", ({ fileId, offset }) => {
    const data = fileId === "file-md" ? mdBytes : pngBytes;
    if (offset === 0 && data.length > 24) {
      return { base64: data.subarray(0, 24).toString("base64"), nextOffset: 24 };
    }
    return { base64: data.subarray(offset).toString("base64"), nextOffset: null };
  });
  let offlineResolved = false;
  control.handle("explorer.resolvePath", input => {
    if (input.target === "shot.png") {
      return { status: "archiveFile", fileId: "file-png", path: "/runs/0123456789abcdef/shot.png", sizeBytes: pngBytes.length };
    }
    if (input.target === "gone.md") {
      return { status: "missing", rootId: "session", path: "gone.md", displayPath: "/runs/0123456789abcdef/gone.md" };
    }
    if (input.target === "/etc/hosts") {
      return { status: "outsideRoots", path: "/etc/hosts" };
    }
    if (input.target === "old.md") {
      return { status: "archivedUnavailable", path: "old.md", reason: "Session directory was cleaned up during archive and no copy was saved." };
    }
    if (input.target === "remote.md") {
      if (!offlineResolved) {
        return { status: "offline", rootId: "session:remote:0", path: "remote.md", displayPath: "/remote/remote.md", machineId: "machine:worker" };
      }
      return { status: "archiveFile", fileId: "file-png", path: "/runs/0123456789abcdef/shot.png", sizeBytes: pngBytes.length };
    }
    return { status: "missing", rootId: null, path: input.target, displayPath: input.target };
  });

  const machines: Machine[] = [{
    id: "machine:worker",
    address: { kind: "ssh", host: "10.0.0.2" },
    config: { name: "gpu-box", canSleep: false },
    hcMachineId: "worker",
    hcVersionStatus: "supported",
    connection: "offline",
    setup: { kind: "ready" },
    cliHealth: [],
    toolHealth: [],
  }];
  const errors: { message: string; actions?: ErrorToastActions }[] = [];
  const host = document.body.appendChild(document.createElement("div"));
  const root = createRoot(host);
  t.after(() => act(() => { root.unmount(); host.remove(); }));

  const openArchive: ExplorerOpenRequest = {
    seq: 1,
    target: {
      kind: "archiveFile",
      fileId: "file-md",
      path: "/runs/0123456789abcdef/delivery-phase1.md",
      sizeBytes: mdBytes.length,
    },
  };
  await act(async () => root.render(
    <ExplorerPanel
      rpc={rpc}
      sessionId={sessionId}
      machines={machines}
      openRequest={openArchive}
      onMention={() => {}}
      onNotify={(message: string, level?: "info" | "success" | "error", _copyText?: string, actions?: ErrorToastActions) => {
        if (level === "error") errors.push({ message, actions });
      }}
    />,
  ));

  assert.match(host.querySelector(".explorer-archive-banner")?.textContent ?? "", /Archived copy.*Read only/);
  assert.equal(host.querySelector(".explorer-markdown h1")?.textContent, "Archived Report");
  assert.equal(button(host, "@ Mention").disabled, true);
  assert.equal(button(host, "Copy path").disabled, false);

  await pressFileLink(host, "Outside");
  await pressFileLink(host, "Missing");
  await pressFileLink(host, "Removed");
  await pressFileLink(host, "Offline");
  assert.deepEqual(errors.map(item => [item.message, item.actions?.copyPath]), [
    ["Outside session directories. This path is outside the allowed roots.", "/etc/hosts"],
    ["File not found.", "/runs/0123456789abcdef/gone.md"],
    ["Session directory was cleaned up during archive and no copy was saved.", "old.md"],
    ["Machine gpu-box is offline.", "/remote/remote.md"],
  ]);

  offlineResolved = true;
  await act(async () => errors[3].actions?.onRetry?.());
  assert.ok(host.querySelector(".explorer-image-stage img"));
  assert.match(host.querySelector(".explorer-image-meta")?.textContent ?? "", /PNG/);
  assert.deepEqual(requests(control, "explorer.resolvePath").at(-1), {
    sessionId,
    target: "remote.md",
    baseRootId: "session",
    basePath: "delivery-phase1.md",
  });

  await press(host, "Back");
  assert.equal(host.querySelector(".explorer-markdown h1")?.textContent, "Archived Report");
  await pressFileLink(host, "Shot");
  assert.ok(host.querySelector(".explorer-image-stage img"));
  await press(host, "Back");
  await press(host, "Back");
  assert.match(host.textContent ?? "", /No directory is associated with this session\./);
});

test("reconnected offline root refreshes roots before opening via openRequest or nested link and revokes previous blob URL", async t => {
  const { control, rpc } = await mount(t);
  const tinyPngBase64 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
  const sessionRoot: ExplorerRoot = {
    id: "session",
    label: "Session",
    kind: "session",
    path: "/runs/s1",
    machineId: "machine:primary",
    branch: null,
    available: true,
  };
  let projectOnline = false;
  control.handle("explorer.roots", () => ({
    roots: [sessionRoot, { ...project, available: projectOnline }],
    defaultRootId: sessionRoot.id,
  }));
  control.handle("explorer.list", ({ rootId, path }) => ({
    rootId: rootId ?? sessionRoot.id,
    path: path ?? "",
    entries: rootId === "session" ? [entry("shot.png"), entry("notes.md")] : [entry("src/main.rs")],
    truncated: false,
  }));
  control.handle("explorer.readFile", ({ rootId, path }) => {
    if (path === "shot.png") {
      return {
        rootId: rootId ?? "session",
        path,
        content: "",
        binary: true,
        sizeBytes: 68,
        truncated: false,
        imageMime: "image/png",
        imageBase64: tinyPngBase64,
      };
    }
    if (path === "notes.md") {
      return {
        rootId: rootId ?? "session",
        path,
        content: "# Notes\nOpen [main](../project/src/main.rs).",
        binary: false,
        sizeBytes: 40,
        truncated: false,
      };
    }
    return {
      rootId: rootId ?? "project",
      path,
      content: "fn main() {}",
      binary: false,
      sizeBytes: 12,
      truncated: false,
    };
  });
  control.handle("explorer.resolvePath", () => ({
    status: "file",
    rootId: "project",
    path: "src/main.rs",
    displayPath: "/work/troupe/src/main.rs",
  }));

  const created: string[] = [];
  const revoked: string[] = [];
  let blobSeq = 0;
  const origCreate = URL.createObjectURL;
  const origRevoke = URL.revokeObjectURL;
  URL.createObjectURL = () => {
    const url = `blob:test-reconnect-${++blobSeq}`;
    created.push(url);
    return url;
  };
  URL.revokeObjectURL = (url: string) => {
    revoked.push(url);
  };
  t.after(() => {
    URL.createObjectURL = origCreate;
    URL.revokeObjectURL = origRevoke;
  });

  const host = document.body.appendChild(document.createElement("div"));
  const root = createRoot(host);
  t.after(() => act(() => { root.unmount(); host.remove(); }));
  const renderPanel = (openRequest?: ExplorerOpenRequest) => act(async () => root.render(
    <ExplorerPanel rpc={rpc} sessionId={sessionId} openRequest={openRequest} onMention={() => {}} onNotify={() => {}} />,
  ));

  await renderPanel({ seq: 1, target: { kind: "file", rootId: "session", path: "shot.png" } });
  assert.deepEqual(created, ["blob:test-reconnect-1"]);
  assert.deepEqual(revoked, []);

  projectOnline = true;
  const rootsBefore = requests(control, "explorer.roots").length;
  const readsBefore = requests(control, "explorer.readFile").length;
  await renderPanel({ seq: 2, target: { kind: "file", rootId: "project", path: "src/main.rs" } });
  assert.equal(requests(control, "explorer.roots").length, rootsBefore + 1);
  assert.equal(requests(control, "explorer.readFile").length, readsBefore + 1);
  assert.match(host.textContent ?? "", /fn main\(\) \{\}/);
  assert.deepEqual(revoked, ["blob:test-reconnect-1"]);

  projectOnline = false;
  await renderPanel({ seq: 3, target: { kind: "file", rootId: "session", path: "notes.md" } });
  await press(host, "Refresh");
  projectOnline = true;
  const rootsBeforeNested = requests(control, "explorer.roots").length;
  await pressFileLink(host, "main");
  assert.equal(requests(control, "explorer.roots").length, rootsBeforeNested + 1);
  assert.match(host.textContent ?? "", /fn main\(\) \{\}/);
  await press(host, "Back");
  assert.equal(host.querySelector(".explorer-markdown h1")?.textContent, "Notes");
});

test("Back from archive image revokes blob URL and recovers or shows offline state when previous root is offline or missing", async t => {
  const { control, rpc } = await mount(t);
  const pngBytes = Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=", "base64");
  let rootsResponse: { roots: ExplorerRoot[]; defaultRootId: string | null } = {
    roots: [project],
    defaultRootId: project.id,
  };
  control.handle("explorer.roots", () => rootsResponse);
  control.handle("explorer.list", ({ rootId, path }) => ({
    rootId: rootId ?? "project",
    path: path ?? "",
    entries: [entry("README.md")],
    truncated: false,
  }));
  control.handle("explorer.readFile", ({ rootId, path }) => ({
    rootId: rootId ?? "project",
    path,
    content: "# Project\nOpen [Archived Shot](shot.png).",
    binary: false,
    sizeBytes: 40,
    truncated: false,
  }));
  control.handle("explorer.resolvePath", () => ({
    status: "archiveFile",
    fileId: "file-shot",
    path: "/runs/0123456789abcdef/shot.png",
    sizeBytes: pngBytes.length,
  }));
  control.handle("archive.readFile", () => ({
    base64: pngBytes.toString("base64"),
    nextOffset: null,
  }));

  const created: string[] = [];
  const revoked: string[] = [];
  let blobSeq = 0;
  const origCreate = URL.createObjectURL;
  const origRevoke = URL.revokeObjectURL;
  URL.createObjectURL = () => {
    const url = `blob:test-back-${++blobSeq}`;
    created.push(url);
    return url;
  };
  URL.revokeObjectURL = (url: string) => {
    revoked.push(url);
  };
  t.after(() => {
    URL.createObjectURL = origCreate;
    URL.revokeObjectURL = origRevoke;
  });

  const store = new ExplorerStore(rpc, sessionId);
  const stop = store.subscribe(() => {});
  t.after(() => stop());
  await control.until(() => store.getSnapshot().rootId === "project");

  await store.openFile("README.md");
  await store.openNestedLink({ target: "shot.png", rawHref: "shot.png", kindHint: "image" }, { onNotify: () => {} });
  await control.until(() => store.getSnapshot().preview?.source.kind === "archive" && Boolean(store.getSnapshot().preview?.imageUrl));
  assert.deepEqual(created, ["blob:test-back-1"]);

  rootsResponse = { roots: [{ ...project, available: false }], defaultRootId: project.id };
  store.applyOpenRequest({ seq: 99, target: { kind: "file", rootId: "missing", path: "x" } });
  await control.until(() => store.getSnapshot().roots[0]?.available === false);
  assert.deepEqual(revoked, ["blob:test-back-1"]);

  rootsResponse = { roots: [project], defaultRootId: project.id };
  store.refresh();
  await control.until(() => store.getSnapshot().roots[0]?.available === true);
  await store.openFile("README.md");
  await store.openNestedLink({ target: "shot.png", rawHref: "shot.png", kindHint: "image" }, { onNotify: () => {} });
  await control.until(() => store.getSnapshot().preview?.source.kind === "archive" && Boolean(store.getSnapshot().preview?.imageUrl));
  assert.deepEqual(created, ["blob:test-back-1", "blob:test-back-2"]);

  const offlineRoots: ExplorerRoot[] = [{ ...project, available: false }];
  rootsResponse = { roots: offlineRoots, defaultRootId: project.id };
  store.getSnapshot().roots[0].available = false;
  store.back();
  await control.until(() => !store.getSnapshot().rootsLoading && store.getSnapshot().preview === null);
  assert.deepEqual(revoked, ["blob:test-back-1", "blob:test-back-2"]);
  assert.equal(store.getSnapshot().preview, null);
  assert.equal(store.getSnapshot().roots[0]?.available, false);

  rootsResponse = { roots: [project], defaultRootId: project.id };
  store.refresh();
  await control.until(() => store.getSnapshot().roots[0]?.available === true);
  await store.openFile("README.md");
  await store.openNestedLink({ target: "shot.png", rawHref: "shot.png", kindHint: "image" }, { onNotify: () => {} });
  await control.until(() => store.getSnapshot().preview?.source.kind === "archive" && Boolean(store.getSnapshot().preview?.imageUrl));

  store.getSnapshot().roots[0].available = false;
  store.back();
  await control.until(() => store.getSnapshot().preview?.source.kind === "file" && !store.getSnapshot().preview?.loading);
  assert.equal(store.getSnapshot().preview?.path, "README.md");
  assert.deepEqual(revoked, ["blob:test-back-1", "blob:test-back-2", "blob:test-back-3"]);

  await store.openNestedLink({ target: "shot.png", rawHref: "shot.png", kindHint: "image" }, { onNotify: () => {} });
  await control.until(() => store.getSnapshot().preview?.source.kind === "archive" && Boolean(store.getSnapshot().preview?.imageUrl));

  rootsResponse = { roots: [], defaultRootId: null };
  store.getSnapshot().roots.length = 0;
  store.back();
  await control.until(() => !store.getSnapshot().rootsLoading && store.getSnapshot().roots.length === 0);
  assert.equal(store.getSnapshot().preview, null);
  assert.deepEqual(revoked, ["blob:test-back-1", "blob:test-back-2", "blob:test-back-3", "blob:test-back-4"]);
});

test("nested link offline Retry preserves original base context across preview changes and aborts after unmount", async t => {
  const { control, rpc } = await mount(t);
  const sessionRoot: ExplorerRoot = {
    id: "session",
    label: "Session",
    kind: "session",
    path: "/runs/s1",
    machineId: "machine:primary",
    branch: null,
    available: true,
  };
  control.handle("explorer.roots", () => ({ roots: [sessionRoot], defaultRootId: sessionRoot.id }));
  control.handle("explorer.list", ({ path }) => ({
    rootId: "session",
    path: path ?? "",
    entries: [entry("docs/guide.md"), entry("other/notes.md")],
    truncated: false,
  }));
  control.handle("explorer.readFile", ({ rootId, path }) => ({
    rootId: rootId ?? "session",
    path,
    content: path === "docs/guide.md"
      ? "# Guide\nOpen [Remote](sub/remote.md) and [Other](../other/notes.md)."
      : path === "other/notes.md"
        ? "# Other Notes"
        : "# Remote Loaded",
    binary: false,
    sizeBytes: 64,
    truncated: false,
  }));
  let remoteOnline = false;
  control.handle("explorer.resolvePath", input => {
    if (input.target === "../other/notes.md") {
      return { status: "file", rootId: "session", path: "other/notes.md", displayPath: "/runs/s1/other/notes.md" };
    }
    if (!remoteOnline) {
      return { status: "offline", rootId: "session:remote:0", path: "docs/sub/remote.md", displayPath: "/remote/docs/sub/remote.md", machineId: "machine:worker" };
    }
    return { status: "file", rootId: "session", path: "docs/sub/remote.md", displayPath: "/runs/s1/docs/sub/remote.md" };
  });

  const errors: { message: string; actions?: ErrorToastActions }[] = [];
  const host = document.body.appendChild(document.createElement("div"));
  const root = createRoot(host);
  let mounted = true;
  t.after(() => {
    if (mounted) act(() => { root.unmount(); });
    host.remove();
  });

  await act(async () => root.render(
    <ExplorerPanel
      rpc={rpc}
      sessionId={sessionId}
      openRequest={{ seq: 1, target: { kind: "file", rootId: "session", path: "docs/guide.md" } }}
      onMention={() => {}}
      onNotify={(message: string, level?: "info" | "success" | "error", _copyText?: string, actions?: ErrorToastActions) => {
        if (level === "error") errors.push({ message, actions });
      }}
    />,
  ));

  await pressFileLink(host, "Remote");
  assert.equal(errors.length, 1);
  const firstRetry = errors[0].actions?.onRetry;
  assert.ok(firstRetry);

  await pressFileLink(host, "Other");
  assert.equal(host.querySelector(".explorer-markdown h1")?.textContent, "Other Notes");

  remoteOnline = true;
  await act(async () => firstRetry());
  assert.deepEqual(requests(control, "explorer.resolvePath").at(-1), {
    sessionId,
    target: "sub/remote.md",
    baseRootId: "session",
    basePath: "docs/guide.md",
  });
  assert.equal(host.querySelector(".explorer-markdown h1")?.textContent, "Remote Loaded");

  await press(host, "Back");
  await press(host, "Back");
  assert.equal(host.querySelector(".explorer-markdown h1")?.textContent, "Guide");

  remoteOnline = false;
  await pressFileLink(host, "Remote");
  assert.equal(errors.length, 2);
  const treeRetry = errors[1].actions?.onRetry;
  assert.ok(treeRetry);
  await press(host, "Back");
  assert.ok(button(host, "docs/guide.md"));

  remoteOnline = true;
  await act(async () => treeRetry());
  assert.deepEqual(requests(control, "explorer.resolvePath").at(-1), {
    sessionId,
    target: "sub/remote.md",
    baseRootId: "session",
    basePath: "docs/guide.md",
  });
  assert.equal(host.querySelector(".explorer-markdown h1")?.textContent, "Remote Loaded");

  await act(() => { root.unmount(); mounted = false; });
  const resolvesBeforeUnmountRetry = requests(control, "explorer.resolvePath").length;
  await act(async () => treeRetry());
  assert.equal(requests(control, "explorer.resolvePath").length, resolvesBeforeUnmountRetry);
});

test("image blob URLs are revoked 1:1 across switching images, Refresh, Back, root switch and unmount", async t => {
  const { control, rpc } = await mount(t);
  directoryFixture(control);
  const tinyPngBase64 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
  control.handle("explorer.readFile", ({ rootId, path }) => {
    if (path.endsWith(".png")) {
      return {
        rootId: rootId ?? "project",
        path,
        content: "",
        binary: true,
        sizeBytes: 68,
        truncated: false,
        imageMime: "image/png",
        imageBase64: tinyPngBase64,
      };
    }
    return {
      rootId: rootId ?? "project",
      path,
      content: "# Doc\nSee [Shot B](b.png).",
      binary: false,
      sizeBytes: 24,
      truncated: false,
    };
  });
  control.handle("explorer.resolvePath", ({ target }) => ({
    status: "file",
    rootId: "project",
    path: target,
    displayPath: `/work/troupe/${target}`,
  }));

  const created: string[] = [];
  const revoked: string[] = [];
  const active = new Set<string>();
  let seq = 0;
  const origCreate = URL.createObjectURL;
  const origRevoke = URL.revokeObjectURL;
  URL.createObjectURL = () => {
    const url = `blob:lifecycle-${++seq}`;
    created.push(url);
    active.add(url);
    return url;
  };
  URL.revokeObjectURL = (url: string) => {
    revoked.push(url);
    active.delete(url);
  };
  t.after(() => {
    URL.createObjectURL = origCreate;
    URL.revokeObjectURL = origRevoke;
  });

  const host = document.body.appendChild(document.createElement("div"));
  const root = createRoot(host);
  let mounted = true;
  t.after(() => {
    if (mounted) act(() => { root.unmount(); });
    host.remove();
  });
  const renderPanel = (openRequest: ExplorerOpenRequest) => act(async () => root.render(
    <ExplorerPanel rpc={rpc} sessionId={sessionId} openRequest={openRequest} onMention={() => {}} onNotify={() => {}} />,
  ));

  await renderPanel({ seq: 1, target: { kind: "file", rootId: "project", path: "a.png" } });
  assert.equal(active.size, 1);

  await renderPanel({ seq: 2, target: { kind: "file", rootId: "project", path: "b.png" } });
  assert.equal(active.size, 1);
  assert.deepEqual(revoked, ["blob:lifecycle-1"]);

  await press(host, "Refresh");
  assert.equal(active.size, 1);
  assert.deepEqual(revoked, ["blob:lifecycle-1", "blob:lifecycle-2"]);

  await press(host, "Back");
  assert.equal(active.size, 0);
  assert.deepEqual(revoked, ["blob:lifecycle-1", "blob:lifecycle-2", "blob:lifecycle-3"]);

  await renderPanel({ seq: 3, target: { kind: "file", rootId: "project", path: "README.md" } });
  await pressFileLink(host, "Shot B");
  assert.equal(active.size, 1);
  await press(host, "Back");
  assert.equal(active.size, 0);

  await renderPanel({ seq: 4, target: { kind: "file", rootId: "project", path: "a.png" } });
  assert.equal(active.size, 1);
  await selectRoot(host, agent.id);
  assert.equal(active.size, 0);

  await renderPanel({ seq: 5, target: { kind: "file", rootId: "project", path: "a.png" } });
  assert.equal(active.size, 1);
  await act(() => { root.unmount(); mounted = false; });
  assert.equal(active.size, 0);
  assert.equal(revoked.length, created.length);
});

test("corrupt base64 in live and archived previews enters retryable alert state without unhandled rejection", async t => {
  const { control, rpc } = await mount(t);
  directoryFixture(control);
  const tinyPngBase64 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
  let corruptLive = true;
  control.handle("explorer.readFile", ({ rootId, path }) => ({
    rootId: rootId ?? "project",
    path,
    content: "",
    binary: true,
    sizeBytes: 68,
    truncated: false,
    imageMime: "image/png",
    imageBase64: corruptLive ? "%%%not-base64%%%" : tinyPngBase64,
  }));
  let archiveMode: "corrupt-first" | "corrupt-second-image" | "corrupt-second-text" | "valid" = "corrupt-first";
  const pngBytes = Buffer.from(tinyPngBase64, "base64");
  const textBytes = Buffer.from("# Archive OK", "utf8");
  control.handle("archive.readFile", ({ fileId, offset }) => {
    if (archiveMode === "corrupt-first") {
      return { base64: "%%%not-base64%%%", nextOffset: null };
    }
    if (archiveMode === "corrupt-second-image") {
      if (offset === 0) return { base64: pngBytes.subarray(0, 16).toString("base64"), nextOffset: 16 };
      return { base64: "%%%bad-chunk-2%%%", nextOffset: null };
    }
    if (archiveMode === "corrupt-second-text") {
      if (offset === 0) return { base64: textBytes.subarray(0, 4).toString("base64"), nextOffset: 4 };
      return { base64: "%%%bad-text-chunk-2%%%", nextOffset: null };
    }
    const payload = fileId === "bad-archive-text" ? textBytes : pngBytes;
    return { base64: payload.toString("base64"), nextOffset: null };
  });

  const host = document.body.appendChild(document.createElement("div"));
  const root = createRoot(host);
  t.after(() => act(() => { root.unmount(); host.remove(); }));
  const renderPanel = (openRequest: ExplorerOpenRequest) => act(async () => root.render(
    <ExplorerPanel rpc={rpc} sessionId={sessionId} openRequest={openRequest} onMention={() => {}} onNotify={() => {}} />,
  ));

  await renderPanel({ seq: 1, target: { kind: "file", rootId: "project", path: "bad.png" } });
  assert.match(host.querySelector('[role="alert"]')?.textContent ?? "", /Could not preview this file\./);
  assert.doesNotMatch(host.textContent ?? "", /Loading file/);

  corruptLive = false;
  await press(host, "Retry");
  assert.ok(host.querySelector(".explorer-image-stage img"));

  await renderPanel({
    seq: 2,
    target: { kind: "archiveFile", fileId: "bad-archive", path: "/runs/0123456789abcdef/bad.png", sizeBytes: pngBytes.length },
  });
  assert.match(host.querySelector('[role="alert"]')?.textContent ?? "", /Could not preview this archived copy\./);
  assert.doesNotMatch(host.textContent ?? "", /Loading file/);

  archiveMode = "corrupt-second-image";
  await press(host, "Retry");
  assert.match(host.querySelector('[role="alert"]')?.textContent ?? "", /Could not preview this archived copy\./);

  archiveMode = "valid";
  await press(host, "Retry");
  assert.ok(host.querySelector(".explorer-image-stage img"));

  archiveMode = "corrupt-second-text";
  await renderPanel({
    seq: 3,
    target: { kind: "archiveFile", fileId: "bad-archive-text", path: "/runs/0123456789abcdef/bad.md", sizeBytes: textBytes.length },
  });
  assert.match(host.querySelector('[role="alert"]')?.textContent ?? "", /Could not preview this archived copy\./);

  archiveMode = "valid";
  await press(host, "Retry");
  assert.equal(host.querySelector(".explorer-markdown h1")?.textContent, "Archive OK");
});

test("when URL.createObjectURL is unavailable non-truncated images show unavailable notice instead of 5 MiB limit", async t => {
  const { control, rpc } = await mount(t);
  directoryFixture(control);
  const tinyPngBase64 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
  control.handle("explorer.readFile", ({ rootId, path }) => ({
    rootId: rootId ?? "project",
    path,
    content: "",
    binary: true,
    sizeBytes: 68,
    truncated: false,
    imageMime: "image/png",
    imageBase64: tinyPngBase64,
  }));
  control.handle("archive.readFile", () => ({
    base64: tinyPngBase64,
    nextOffset: null,
  }));

  const descriptor = Object.getOwnPropertyDescriptor(URL, "createObjectURL");
  Object.defineProperty(URL, "createObjectURL", { configurable: true, writable: true, value: undefined });
  t.after(() => {
    if (descriptor) Object.defineProperty(URL, "createObjectURL", descriptor);
  });

  const host = document.body.appendChild(document.createElement("div"));
  const root = createRoot(host);
  t.after(() => act(() => { root.unmount(); host.remove(); }));
  const renderPanel = (openRequest: ExplorerOpenRequest) => act(async () => root.render(
    <ExplorerPanel rpc={rpc} sessionId={sessionId} openRequest={openRequest} onMention={() => {}} onNotify={() => {}} />,
  ));

  await renderPanel({ seq: 1, target: { kind: "file", rootId: "project", path: "small.png" } });
  assert.match(host.textContent ?? "", /Image preview is unavailable\./);
  assert.doesNotMatch(host.textContent ?? "", /5 MiB/);

  await renderPanel({
    seq: 2,
    target: { kind: "archiveFile", fileId: "small-arch", path: "/runs/0123456789abcdef/small.png", sizeBytes: 68 },
  });
  assert.match(host.textContent ?? "", /Image preview is unavailable\./);
  assert.doesNotMatch(host.textContent ?? "", /5 MiB/);
});

test("archive display path and nested base context preserve 16+ hex commit subdirectories under session runs", async t => {
  const canonicalPath = "/home/user/.local/share/troupe/runs/0123456789abcdef/project/123456789abcdef0/abcdef0123456789/report.md";
  assert.equal(archiveDisplayPath(canonicalPath), "abcdef0123456789/report.md");
  assert.equal(archiveDisplayPath("/runs/0123456789abcdef/abcdef0123456789/report.md"), "abcdef0123456789/report.md");

  const { control, rpc } = await mount(t);
  control.handle("explorer.roots", () => ({ roots: [], defaultRootId: null }));
  const mdBytes = Buffer.from("# Commit Report\nSee [Sibling](detail.md).", "utf8");
  control.handle("archive.readFile", () => ({ base64: mdBytes.toString("base64"), nextOffset: null }));
  control.handle("explorer.resolvePath", () => ({
    status: "missing",
    rootId: "session",
    path: "abcdef0123456789/detail.md",
    displayPath: "/home/user/.local/share/troupe/runs/0123456789abcdef/project/123456789abcdef0/abcdef0123456789/detail.md",
  }));

  const host = document.body.appendChild(document.createElement("div"));
  const root = createRoot(host);
  t.after(() => act(() => { root.unmount(); host.remove(); }));
  await act(async () => root.render(
    <ExplorerPanel
      rpc={rpc}
      sessionId={sessionId}
      openRequest={{
        seq: 1,
        target: { kind: "archiveFile", fileId: "commit-report", path: canonicalPath, sizeBytes: mdBytes.length },
      }}
      onMention={() => {}}
      onNotify={() => {}}
    />,
  ));

  assert.equal(host.querySelector(".explorer-preview-path")?.textContent, "abcdef0123456789/report.md");
  await pressFileLink(host, "Sibling");
  assert.deepEqual(requests(control, "explorer.resolvePath").at(-1), {
    sessionId,
    target: "detail.md",
    baseRootId: "session",
    basePath: "abcdef0123456789/report.md",
  });
});
