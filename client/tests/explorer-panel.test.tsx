import "./dom";
import assert from "node:assert/strict";
import test, { type TestContext } from "node:test";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { ControlClient } from "../src/control-client";
import { detectComposerTrigger, insertSuggestion } from "../src/composer-suggestions";
import { editMessage, setDraftQuote, unsentMessages } from "../src/conversation-drafts";
import { ExplorerPanel } from "../src/explorer-panel";
import { ExplorerStore } from "../src/explorer-store";
import type { ExplorerEntry, ExplorerFileContent, ExplorerRoot, Machine, RpcMethods } from "../src/generated/contract";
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
