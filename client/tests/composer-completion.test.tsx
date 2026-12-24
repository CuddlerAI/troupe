import { page } from "./dom";
import assert from "node:assert/strict";
import test, { type TestContext } from "node:test";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { useStore } from "zustand";
import { ControlClient } from "../src/control-client";
import { ConversationInput, unsentMessages } from "../src/conversation-input";
import type { ConversationFiles, ConversationSearchFiles, ConversationSuggestions } from "../src/generated/contract";
import { useEscapeHandler } from "../src/escape-stack";
import { FakeControl, FakeRpcError } from "./fake-control";

const local: ConversationSuggestions = {
  cli: "codex",
  commands: [{ name: "compact", description: "Summarize the conversation." }, { name: "clear", description: "Clear the conversation." }],
  skills: [{ name: "tdd", description: "Design tests first.", source: "pack" }],
};

async function setup(t: TestContext, initial = local) {
  unsentMessages.setState({}, true);
  const control = new FakeControl();
  control.handle("conversation.suggestions", () => local);
  control.handle("conversation.send", () => null);
  const client = new ControlClient(control.open, "composer-completion");
  await act(async () => client.start());
  const host = document.body.appendChild(document.createElement("div"));
  const root = createRoot(host);
  t.after(() => act(() => {
    root.unmount();
    client.stop();
    host.remove();
    unsentMessages.setState({}, true);
  }));
  let outerEscapes = 0;
  let outerOpen = false;
  function Composer({ enabled, sessionId }: { enabled: boolean; sessionId: string }) {
    useEscapeHandler(outerOpen, () => { outerEscapes++; });
    const draft = useStore(unsentMessages, state => state[sessionId]);
    return <ConversationInput client={client} sessionId={sessionId} unsent={draft} status={{ canSend: enabled }}
      localSuggestions={initial} />;
  }
  const enable = (enabled: boolean, sessionId = "session:one") => act(async () => root.render(<Composer enabled={enabled} sessionId={sessionId} />));
  await enable(true);
  const input = host.querySelector("textarea")!;
  const type = (value: string, caret = value.length) => act(async () => {
    input.focus();
    Object.getOwnPropertyDescriptor(window.HTMLTextAreaElement.prototype, "value")!.set!.call(input, value);
    input.setSelectionRange(caret, caret);
    input.dispatchEvent(new window.Event("input", { bubbles: true }));
  });
  const menu = () => document.querySelector<HTMLElement>('[role="listbox"][aria-label="Composer suggestions"]');
  const key = async (name: string, init: Pick<KeyboardEventInit, "isComposing" | "keyCode" | "shiftKey"> = {}) => {
    const event = new page.KeyboardEvent("keydown", { bubbles: true, cancelable: true, key: name, ...init }) as unknown as KeyboardEvent;
    await act(async () => { input.dispatchEvent(event); });
    return event;
  };
  const fileMenu = () => document.querySelector<HTMLElement>('[role="listbox"][aria-label="Workspace files"]');
  return { input, type, menu, fileMenu, key, client, control, enable, openOuter: async () => { outerOpen = true; await enable(true); }, outerEscapes: () => outerEscapes };
}

function searchClock(t: TestContext) {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"] });
  return (ms: number) => act(async () => t.mock.timers.tick(ms));
}

test("File completion debounces queries, caches per session for 15 seconds and leaves email addresses alone", async t => {
  const tick = searchClock(t);
  const { input, type, fileMenu, key, control, enable } = await setup(t);
  control.handle("conversation.searchFiles", ({ sessionId }) => ({ files: [{ kind: "file", path: sessionId }], truncated: false }));
  const requests = () => control.requests.filter(request => request.method === "conversation.searchFiles").map(request => request.params.input);
  await type("address@example.org");
  await tick(120);
  assert.equal(fileMenu(), null);
  await type("@s");
  await tick(119);
  await type("@src");
  await tick(119);
  assert.deepEqual(requests(), []);
  assert.match(fileMenu()!.textContent!, /Searching workspace files/);
  await tick(1);
  assert.deepEqual(requests(), [{ sessionId: "session:one", query: "src", limit: 30 }]);
  await key("Escape");
  await type("@src2");
  assert.equal(fileMenu(), null);
  await type("");
  await type("@src");
  assert.match(fileMenu()!.textContent!, /session:one/);
  await tick(120);
  assert.equal(requests().length, 1);
  await enable(true, "session:two");
  await type("@src");
  await tick(120);
  assert.match(fileMenu()!.textContent!, /session:two/);
  assert.equal(requests().length, 2);
  await type("");
  await tick(15_001);
  await type("@src");
  await tick(120);
  assert.equal(requests().length, 3);
  await act(async () => {
    input.setSelectionRange(1, 3);
    input.dispatchEvent(new window.Event("click", { bubbles: true }));
  });
  assert.equal(fileMenu(), null);
  assert.ok(control.requests.every(request => request.method !== "conversation.suggestions"));
});

test("Files and directories wrap keyboard selection and replace only the token left of the caret", async t => {
  const tick = searchClock(t);
  const { input, type, fileMenu, key, control } = await setup(t);
  control.handle("conversation.searchFiles", () => ({ truncated: false, files: [
    { kind: "directory", path: "src" }, { kind: "file", path: "src/two words.ts" },
  ] }));
  await type("check @srTAIL", 9);
  await tick(120);
  const selected = () => fileMenu()!.querySelector('[aria-selected="true"]');
  assert.equal(selected()?.getAttribute("title"), "src");
  assert.equal(selected()?.querySelector(".suggestion-source")?.textContent, "Directory");
  assert.ok((await key("ArrowUp")).defaultPrevented);
  assert.equal(selected()?.querySelector(".suggestion-source")?.textContent, "File");
  assert.equal(document.getElementById(input.getAttribute("aria-activedescendant")!), selected());
  assert.ok((await key("Tab")).defaultPrevented);
  assert.equal(input.value, 'check @"src/two words.ts" TAIL');
  assert.equal(input.selectionStart, input.value.indexOf("TAIL"));
  assert.equal(fileMenu(), null);
  await type("@sr");
  await key("ArrowDown");
  await key("ArrowDown");
  assert.ok((await key("Enter")).defaultPrevented);
  assert.equal(input.value, "@src ");
  assert.ok(control.requests.every(request => request.method !== "conversation.send"));
});

test("Late file responses cannot replace a closer match or reopen a dismissed file menu", async t => {
  const tick = searchClock(t);
  const { client, type, fileMenu, key } = await setup(t);
  const pending = new Map<string, (result: ConversationFiles) => void>();
  const reply = (query: string): ConversationFiles => ({ files: [{ kind: "file", path: query }], truncated: false });
  t.mock.method(client, "call", (_: string, { query }: ConversationSearchFiles) => query === "new"
    ? Promise.resolve(reply(query)) : new Promise<ConversationFiles>(resolve => pending.set(query, resolve)));
  await type("@old");
  await tick(120);
  await type("@new");
  await tick(120);
  assert.equal(fileMenu()!.querySelector('[role="option"]')?.getAttribute("title"), "new");
  await act(async () => pending.get("old")!(reply("old")));
  assert.equal(fileMenu()!.querySelector('[role="option"]')?.getAttribute("title"), "new");
  await type("@cancel");
  await tick(120);
  await key("Escape");
  await act(async () => pending.get("cancel")!(reply("cancel")));
  assert.equal(fileMenu(), null);
});

test("File search failures and empty results preserve the draft and permit another query", async t => {
  const tick = searchClock(t);
  const { input, type, fileMenu, key, control } = await setup(t);
  control.handle("conversation.searchFiles", ({ query }) => {
    if (query === "fail") throw new FakeRpcError("unavailable", -32000);
    return { files: [], truncated: false };
  });
  await type("@fail");
  await tick(120);
  assert.equal(fileMenu()?.querySelector('[role="status"]')?.textContent, "File search unavailable.");
  assert.ok((await key("Enter")).defaultPrevented);
  assert.equal(input.value, "@fail");
  await type("@missing");
  await tick(120);
  assert.equal(fileMenu()?.querySelector('[role="status"]')?.textContent, "No matching files or directories");
  assert.ok(control.requests.every(request => request.method !== "conversation.send"));
});

test("Malformed file results fail safely and malformed rows cannot enter the list or the draft", async t => {
  const tick = searchClock(t);
  const { client, input, type, fileMenu, key } = await setup(t);
  t.mock.method(client, "call", async (_: string, { query }: ConversationSearchFiles) => query === "broken" ? { files: null } : { files: [
    null, { kind: "file", path: 42 }, { kind: "tool", path: "name" }, { kind: "directory", path: "" },
    { kind: "file", path: "/elsewhere" }, { kind: "file", path: "../escaped" }, { kind: "file", path: "\ud800" },
    { kind: "file", path: "valid.ts" },
  ] });
  await type("@broken");
  await tick(120);
  assert.equal(fileMenu()?.querySelector('[role="status"]')?.textContent, "File search unavailable.");
  assert.equal(input.value, "@broken");
  await type("@rows");
  await tick(120);
  assert.deepEqual([...fileMenu()!.querySelectorAll('[role="option"]')].map(row => row.getAttribute("title")), ["valid.ts"]);
  await key("Enter");
  assert.equal(input.value, "@valid.ts ");
});

test("File search waits for IME composition and never accepts IME navigation, Enter, Tab or Escape", async t => {
  const tick = searchClock(t);
  const { input, type, fileMenu, key, control } = await setup(t);
  control.handle("conversation.searchFiles", () => ({ files: [{ kind: "file", path: "word.txt" }], truncated: false }));
  await act(async () => { input.focus(); input.dispatchEvent(new window.Event("compositionstart", { bubbles: true })); });
  await type("@word");
  await tick(120);
  assert.equal(fileMenu(), null);
  assert.ok(control.requests.every(request => request.method !== "conversation.searchFiles"));
  await act(async () => { input.dispatchEvent(new window.Event("compositionend", { bubbles: true })); });
  await tick(120);
  assert.ok(fileMenu());
  for (const flags of [{ isComposing: true }, { keyCode: 229 }]) {
    for (const name of ["ArrowUp", "ArrowDown", "Enter", "Tab", "Escape"]) assert.equal((await key(name, flags)).defaultPrevented, false);
  }
  assert.equal(input.value, "@word");
  assert.ok(fileMenu());
});

test("typing a slash shows grouped commands and skills with their source and description", async t => {
  const { input, type, menu } = await setup(t);
  await type("/");
  assert.ok(menu(), "Open Composer suggestions as soon as the user types a slash.");
  assert.deepEqual([...menu()!.querySelectorAll('[role="group"]')].map(group => group.getAttribute("aria-label")), ["Commands", "Skills"]);
  assert.match(menu()!.textContent!, /\/compact.*Built-in.*Summarize the conversation\./s);
  assert.match(menu()!.textContent!, /\$tdd.*Pack.*Design tests first\./s);
  assert.equal(document.activeElement, input);
});

test("arrow keys wrap through both groups and Enter or Tab completes at the caret without sending", async t => {
  const { input, type, menu, key, control } = await setup(t);
  const selected = () => menu()?.querySelector('[aria-selected="true"] strong')?.textContent;
  await type("/");
  assert.equal(selected(), "/compact");
  await key("ArrowUp");
  assert.equal(selected(), "$tdd");
  await key("ArrowDown");
  assert.equal(selected(), "/compact");
  await key("ArrowDown");
  assert.equal(selected(), "/clear");
  assert.equal((await key("Enter")).defaultPrevented, true);
  assert.equal(input.value, "/clear ");
  assert.equal(input.selectionStart, 7);
  assert.ok(!menu(), "Close the suggestions list.");
  await type("Try /td then continue", 7);
  assert.equal((await key("Tab")).defaultPrevented, true);
  assert.equal(input.value, "Try $tdd then continue");
  assert.equal(input.selectionStart, 9);
  assert.equal(document.activeElement, input);
  assert.equal(control.requests.filter(request => request.method === "conversation.send").length, 0);
});

test("Escape dismisses only the active word until the caret leaves or its trigger is removed", async t => {
  const { input, type, key, menu, openOuter, outerEscapes } = await setup(t);
  await type("/c");
  assert.equal((await key("Escape")).defaultPrevented, true);
  assert.equal(outerEscapes(), 0);
  assert.ok(!menu(), "Close the suggestions list.");
  await type("/com");
  assert.ok(!menu(), "Close the suggestions list.");
  const moveCaret = (position: number, key: string) => act(async () => {
    input.setSelectionRange(position, position);
    input.dispatchEvent(new page.KeyboardEvent("keyup", { key, bubbles: true }) as unknown as Event);
  });
  await moveCaret(0, "Home");
  await moveCaret(4, "End");
  assert.ok(menu());
  await key("Escape");
  await type("/com $");
  assert.match(menu()!.textContent!, /Skills/);
  await key("Escape");
  await type("/com ");
  await type("/com $");
  assert.ok(menu());
  await openOuter();
  await key("Escape");
  assert.equal(outerEscapes(), 1);
  assert.ok(menu(), "Give the outer dialog priority over the open completion.");
});

test("IME navigation, commit and Escape leave completion, the surrounding view and the draft alone", async t => {
  const { input, type, key, menu, control, openOuter, outerEscapes } = await setup(t);
  await type("/com");
  await openOuter();
  for (const flags of [{ isComposing: true }, { keyCode: 229 }]) {
    for (const name of ["ArrowDown", "ArrowUp", "Enter", "Tab", "Escape"]) {
      assert.equal((await key(name, flags)).defaultPrevented, false, "Leave " + name + " to the input method.");
    }
  }
  assert.equal(outerEscapes(), 0, "An IME Escape must also bypass the surrounding Escape stack.");
  await act(async () => { input.dispatchEvent(new window.Event("compositionstart", { bubbles: true })); });
  assert.equal((await key("Enter")).defaultPrevented, false);
  assert.equal(menu()?.querySelector('[aria-selected="true"] strong')?.textContent, "/compact");
  assert.equal(input.value, "/com");
  assert.equal(control.requests.filter(request => request.method === "conversation.send").length, 0);
  await act(async () => { input.dispatchEvent(new window.Event("compositionend", { bubbles: true })); });
  await key("Enter");
  assert.equal(input.value, "/compact ");
});

test("a dismissed dollar stays quiet when a price is typed and erased inside the same word", async t => {
  const { type, key, menu } = await setup(t);
  await type("Budget $");
  await key("Escape");
  await type("Budget $100");
  assert.ok(!menu(), "Close the suggestions list.");
  await type("Budget $");
  assert.ok(!menu(), "Keep the dismissal until the user leaves this word or removes its prefix.");
  await type("Budget ");
  await type("Budget $");
  assert.ok(menu());
});

test("Enter prefers an exact skill name over a match in a built-in command description", async t => {
  const { input, type, key, menu, control } = await setup(t);
  control.handle("conversation.suggestions", () => ({
    ...local, commands: [{ name: "review", description: "Review changes from the TDD cycle." }],
  }));
  await type("/tdd");
  assert.equal(menu()!.querySelector('[aria-selected="true"] strong')?.textContent, "$tdd");
  await key("Enter");
  assert.equal(input.value, "$tdd ");
});

test("an empty skill menu shows discovery progress, serves the new skill and closes for a selection or disabled draft", async t => {
  const { input, type, menu, key, control, enable } = await setup(t, { cli: "claude", skills: [], commands: [] });
  control.handle("conversation.suggestions", () => ({
    cli: "claude", commands: [], skills: [{ name: "release", source: "project", description: "Run the release checks." }],
  }));
  const release = control.hold("conversation.suggestions");
  await type("$");
  assert.equal(menu()?.querySelector('[role="status"]')?.textContent, "Loading skills...");
  await act(async () => { release(); });
  assert.match(menu()?.textContent ?? "", /\/releaseProjectRun the release checks\./);
  await type("$unknown");
  assert.equal(menu()?.textContent, "No matching commands or skills");
  assert.equal((await key("Enter")).defaultPrevented, true);
  await type("$re");
  await act(async () => {
    input.setSelectionRange(0, 3);
    input.dispatchEvent(new window.Event("click", { bubbles: true }));
  });
  assert.ok(!menu());
  await act(async () => {
    input.setSelectionRange(3, 3);
    input.dispatchEvent(new window.Event("click", { bubbles: true }));
  });
  assert.ok(menu());
  await enable(false);
  assert.ok(!menu());
  assert.equal(control.requests.filter(request => request.method === "conversation.send").length, 0);
});

test("suggestions with empty descriptions omit the description row and keep their names", async t => {
  const { control, type, menu } = await setup(t);
  control.handle("conversation.suggestions", () => ({
    ...local, commands: [...local.commands, { name: "help", description: "" }],
    skills: [...local.skills, { name: "pack-only", description: "", source: "pack" }],
  }));
  await type("/");
  const descriptions = Object.fromEntries([...menu()!.querySelectorAll('[role="option"]')].map(option => [
    option.querySelector("strong")!.textContent, option.querySelector(".suggestion-description")?.textContent ?? null,
  ]));
  assert.deepEqual(descriptions, { "/compact": "Summarize the conversation.", "/clear": "Clear the conversation.", "/help": null,
    "$tdd": "Design tests first.", "$pack-only": null }, "Render a description row only when the suggestion has description text.");
});

test("Variant B renders Pack name pill with package icon, filters by packName, and falls back to Pack when missing", async t => {
  const catalog: ConversationSuggestions = {
    cli: "claude",
    commands: [{ name: "compact", description: "Summarize the conversation." }],
    skills: [
      { name: "implement", description: "Implement a spec.", source: "pack", packName: "matt-pocock" },
      { name: "sql-runner", description: "Run warehouse SQL.", source: "pack", packName: "ops-tools" },
      { name: "nameless-pack", description: "No pack name.", source: "pack" },
      { name: "blank-pack", description: "Whitespace pack name.", source: "pack", packName: "   " },
      { name: "brainstorming", description: "Explore ideas.", source: "user" },
      { name: "release-check", description: "Verify release.", source: "project" },
    ],
  };
  const { input, type, menu, key, control } = await setup(t, catalog);
  control.handle("conversation.suggestions", () => catalog);

  await type("/");
  const options = () => [...menu()!.querySelectorAll<HTMLElement>('[role="option"]')];
  const byToken = (token: string) => options().find(opt => opt.querySelector("strong")?.textContent === token)!;

  const implementOpt = byToken("/implement");
  assert.ok(implementOpt.querySelector(".suggestion-title.suggestion-title-command"));
  const packPill = implementOpt.querySelector<HTMLElement>(".suggestion-source-pack");
  assert.ok(packPill, "Pack skill with packName must render .suggestion-source-pack");
  assert.equal(packPill.getAttribute("title"), "Skill Pack: matt-pocock");
  assert.ok(packPill.querySelector("svg.troupe-icon"), "Pack pill must render vector package Icon");
  assert.equal(packPill.querySelector(".suggestion-source-pack-name")?.textContent, "matt-pocock");

  for (const fallbackToken of ["/nameless-pack", "/blank-pack"]) {
    const opt = byToken(fallbackToken);
    assert.equal(opt.querySelector(".suggestion-source-pack"), null);
    assert.equal(opt.querySelector(".suggestion-source")?.textContent, "Pack");
  }
  assert.equal(byToken("/compact").querySelector(".suggestion-source")?.textContent, "Built-in");
  assert.equal(byToken("/brainstorming").querySelector(".suggestion-source")?.textContent, "User");
  assert.equal(byToken("/release-check").querySelector(".suggestion-source")?.textContent, "Project");

  await type("/matt");
  assert.equal(menu()!.querySelector('[aria-selected="true"] strong')?.textContent, "/implement");
  const skillOptions = [...menu()!.querySelectorAll<HTMLElement>('[role="group"][aria-label="Skills"] [role="option"] strong')].map(el => el.textContent);
  assert.deepEqual(skillOptions, ["/implement"]);
  await type("/matt-p");
  assert.deepEqual(
    options().map(opt => opt.querySelector("strong")?.textContent),
    ["/implement"],
  );
  await key("Enter");
  assert.equal(input.value, "/implement ");
});
