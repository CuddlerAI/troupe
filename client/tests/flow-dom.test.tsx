import { page } from "./dom";
import assert from "node:assert/strict";
import test, { type TestContext } from "node:test";
import { act, useSyncExternalStore } from "react";
import { createRoot } from "react-dom/client";
import { useStore } from "zustand";
import { setTimeout as delay } from "node:timers/promises";
import { ControlClient } from "../src/control-client";
import { conversationFlow, flowItems, unansweredEntries, type ReadManagerTerminal } from "../src/conversation-flow";
import { editMessage, unsentMessages } from "../src/conversation-input";
import type { ConversationEntry } from "../src/generated/contract";
import { SessionWorkspace } from "../src/session-workspace";
import { TerminalPool, type PaneTarget } from "../src/terminal-pool";
import type { Terminals } from "../src/terminal-view";
import { answerConfirmation, confirmationDialog } from "./confirm-dialog";
import { replyingHistory, sessionScenario, startingManager } from "./session-scenario";
import { pane } from "./terminal-scenario";
import { button, press } from "./workspace-dom";

function managerTerminals() {
  const attached: PaneTarget[] = [];
  const typed: string[] = [];
  let closed = 0;
  const view: Terminals = {
    pool: new TerminalPool({ screen: () => ({ write() {}, resize() {}, accelerate() {}, dispose() {} }), attach: target => {
      attached.push(target);
      return { input: bytes => typed.push(Buffer.from(bytes).toString()), resize() {}, focus() {}, credit() {}, resync() {}, close: () => { closed++; } };
    } }),
    mount: terminal => { terminal.fitted(80, 24); return () => {}; },
    focus() {},
    storage: { getItem: () => null, setItem() {} },
  };
  return { view, attached, typed, closed: () => closed,
    type: (text: string) => view.pool.terminal("session:demo")!.type(Buffer.from(text)) };
}

function Workspace({ client, read, view }: { client: ControlClient; read: ReadManagerTerminal; view: Terminals }) {
  const state = useSyncExternalStore(client.store.subscribe, client.store.getState);
  const unsent = useStore(unsentMessages);
  return <SessionWorkspace initialSessionId="session:demo" client={client} {...state} unsentMessages={unsent} readTerminal={async () => ""} readManagerTerminal={read}
    managerTerminals={view} terminals={view} />;
}

async function open(t: TestContext, read: ReadManagerTerminal = async () => "") {
  const scenario = sessionScenario();
  const { control } = scenario;
  page.localStorage.clear();
  unsentMessages.setState({}, true);
  const client = new ControlClient(control.open, "desktop", 5);
  t.after(() => act(async () => client.stop()));
  client.start();
  await control.until(() => client.store.getState().status === "connected");
  const container = page.document.createElement("div") as unknown as HTMLElement;
  page.document.body.appendChild(container as never);
  const root = createRoot(container);
  t.after(() => act(() => root.unmount()));
  const manager = managerTerminals();
  await act(async () => root.render(<Workspace client={client} read={read} view={manager.view} />));
  const until = (condition: () => boolean, cause = () => {}) => act(async () => { cause(); await control.until(condition); });
  const session = await act(() => client.call("session.create", { managerId: scenario.managerId, name: "Fix login" }));
  const entries = () => client.store.getState().conversations[session.id]?.length ?? 0;
  const flow = () => container.querySelector('[aria-label="Manager conversation"]')!;
  const chat = () => flow().querySelector(".chat-inner") ?? flow();
  const buttons = (within: Element = flow()) => [...within.querySelectorAll("button")];
  const click = (button: Element) => act(async () => { button.dispatchEvent(new page.MouseEvent("click", { bubbles: true }) as unknown as Event); });
  return { scenario, control, client, container, session, until, entries, flow, chat, buttons, click, manager };
}

const managerAt = (hcTerminalId: string): PaneTarget =>
  ({ paneId: "session:demo", hcMachineId: null, hcTerminalId, label: "troupe-session" });

test("Task actions opens the Manager terminal from Board, returns to Chat and reuses the task rename dialog", async t => {
  const { scenario, container, until, manager } = await open(t);
  await act(async () => {
    scenario.start();
    scenario.update({ managerTerminal: { machineId: "machine:primary", hcTerminalId: "primary/m1" }, conversationState: { kind: "ready" } });
  });
  const header = container.querySelector(".topbar")!;
  const select = async (action: string) => {
    await press(header, "Task actions");
    await press(document.querySelector('[role="menu"][aria-label="Task actions"]')!, action);
  };
  await press(header, "Board");
  await select("Open Manager terminal");
  await until(() => manager.attached.length === 1);
  assert.deepEqual(manager.attached, [managerAt("primary/m1")]);
  assert.equal(button(header, "Chat").getAttribute("aria-pressed"), "true");
  await select("Return to conversation");
  assert.equal(container.querySelector('[aria-label="Manager terminal"]'), null);
  await select("Rename task...");
  const rename = container.querySelector('dialog[aria-label="Rename task"]')!;
  assert.ok(rename);
  await press(rename, "Cancel");
  await act(async () => scenario.updateWorktree({ archiveProgress: { status: "running", step: "preflight" } }));
  await press(header, "Task actions");
  assert.doesNotMatch(document.querySelector('[role="menu"][aria-label="Task actions"]')!.textContent!, /Rename task|Abandon/);
});

test("Mark delivery seen and archive only on click", async t => {
  t.mock.method(page.document, "hasFocus", () => true);
  const { scenario, control, container, until, click } = await open(t);
  await act(async () => scenario.start());
  const seen = () => control.requests.filter(request => request.method === "client.seen").length;
  await until(() => seen() > 0);
  const before = seen();
  await until(() => seen() > before, () => scenario.update({ phase: "delivered" }));
  const topbar = container.querySelector(".topbar-right")!;
  const archiveRequests = () => control.requests.filter(request => request.method === "worktree.archive");
  const rd = { ...pane("pane:rd", "Builder", "primary/t1"), role: { roleId: "role:rd", agent: "Builder" } };
  await act(async () => scenario.arrange([rd], { kind: "leaf", paneId: rd.id }));
  const strip = container.querySelector(".closure-strip")!;
  assert.equal(strip.querySelector(".closure-label")?.textContent, "Delivered");
  assert.equal(container.querySelector(".archive-progress"), null);
  assert.deepEqual(archiveRequests(), []);
  await press(strip, "Archive");
  const description = confirmationDialog().textContent;
  assert.match(description!, /stop all role terminals and the Manager.*working folders and delivery branches.*permanently read-only/i);
  await answerConfirmation(false);
  assert.deepEqual(archiveRequests(), []);
  await act(async () => scenario.arrange([{ ...rd, state: { kind: "known", activity: { kind: "working" } } }], { kind: "leaf", paneId: rd.id }));
  assert.equal(strip.querySelector(".closure-label")?.textContent, "Running");
  assert.doesNotMatch(strip.textContent!, /Archive/);
  assert.doesNotMatch(topbar.textContent!, /Archive/);
  await click(container.querySelector(".tree-task-row")!);
  assert.equal(container.querySelector(".stage-split")?.getAttribute("data-active-view"), "chat");
  await press(topbar, "Board");
  assert.equal(topbar.querySelectorAll(".badge").length, 0);
  assert.equal(strip.querySelector(".closure-label")?.textContent, "Running");
  assert.equal(container.querySelector(".stage-split")?.getAttribute("data-active-view"), "board");
  assert.doesNotMatch(topbar.textContent!, /Archive/);
  await act(async () => scenario.arrange([{ ...rd, state: { kind: "known", activity: { kind: "done" } } }], { kind: "leaf", paneId: rd.id }));
  assert.equal(strip.querySelector(".closure-label")?.textContent, "Delivered");
  await press(strip, "Archive");
  assert.equal(confirmationDialog().textContent, description);
  await answerConfirmation(true);
  await press(topbar, "Chat");
  await until(() => container.querySelector(".archive-progress")?.textContent === "Archiving · Checking folders and PRs");
  assert.deepEqual(control.requests.filter(request => request.method === "worktree.archive").map(request => request.params.input), [{ id: "wt:demo" }]);
});

for (const [phase, label, method] of [
  ["draft", "Archive draft", "session.archive"],
  ["draft", "Delete draft...", "session.delete"],
  ["archived", "Delete archived task...", "session.delete"],
  ["archived with record", "Delete archived task...", "session.delete"],
  ["executing", "Abandon task...", "worktree.abandon"],
  ["preparation", "Abandon", "worktree.abandon"],
] as const) {
  test(`${phase} task requires confirmation for ${label}`, async t => {
    const { scenario, control, container } = await open(t);
    await act(async () => {
      if (phase === "archived") scenario.update({ phase, managerTerminal: null });
      if (phase === "archived with record") {
        scenario.start();
        scenario.archive({ outcome: "abandoned", files: [], prs: [], screens: [], summary: [],
          pending: [{ machineId: "machine:desk", description: "Stop terminal" }],
          leftovers: [{ id: "kept", machineId: "machine:desk", path: "/work/rd", canDelete: true }] });
        scenario.update({ managerTerminal: null });
      }
      if (phase === "executing" || phase === "preparation") scenario.start();
      if (phase === "preparation") scenario.fail();
    });
    const requests = () => control.requests.filter(request => request.method === method).map(request => request.params.input);
    const trigger = button(container.querySelector(".topbar")!, "Task actions");
    const chooseAction = async () => {
      await act(async () => trigger.click());
      assert.equal(trigger.getAttribute("aria-expanded"), "true");
      const menu = document.querySelector('[role="menu"][aria-label="Task actions"]')!;
      if (phase === "preparation") {
        assert.doesNotMatch(menu.textContent!, /Abandon/);
        await act(async () => trigger.click());
        await press(container.querySelector(".worktree-error")!, label);
      } else {
        const action = button(menu, label);
        assert.equal(action.classList.contains("danger"), method !== "session.archive");
        if (phase === "archived with record" || phase === "draft" && method === "session.delete") {
          const separator = action.previousElementSibling;
          assert.equal(separator?.getAttribute("role"), "separator");
          assert.equal(separator?.previousElementSibling?.textContent, phase === "draft" ? "Archive draft" : "View archive");
        }
        if (phase === "archived") assert.equal(menu.firstElementChild, action, "A lone delete action needs no separator");
        await act(async () => action.click());
      }
      assert.equal(trigger.getAttribute("aria-expanded"), "false");
    };
    await chooseAction();
    if (label === "Delete archived task...") assert.match(confirmationDialog().textContent!, /permanently delete the conversation, task board, and archive record/i);
    await answerConfirmation(false);
    assert.deepEqual(requests(), []);
    await chooseAction();
    await answerConfirmation(true);
    assert.deepEqual(requests(), [{ id: method === "worktree.abandon" ? "wt:demo" : "session:demo" }]);
    if (phase === "archived with record") assert.ok(!control.requests.some(request => request.method === "archive.deleteLeftover"));
  });
}

test("Archived offline Panes retain answer and mention history without live terminal actions", async t => {
  const { scenario, control, client, container } = await open(t);
  const rd = { ...pane("pane:rd", "rd", "primary/t3"), role: { roleId: "role:rd", agent: "rd" } };
  await act(async () => {
    scenario.start();
    scenario.arrange([rd], { kind: "leaf", paneId: rd.id });
    scenario.transcribe({ kind: "managerAnswered", paneId: rd.id, prompt: "Run tests?", option: "Yes" },
      { kind: "roleReport", paneId: rd.id, text: "Ask @rd for results.", fileIds: [] });
  });
  const answered = () => container.querySelector('[aria-label="Manager answered"]')!;
  const report = () => container.querySelector(".conversation-card .markdown-content")!;
  const reportCard = () => report().closest(".conversation-card")!;
  assert.equal(button(answered(), "Open terminal").disabled, false);
  const headerMention = reportCard().querySelector<HTMLElement>(':scope > .inline-mention[role="button"]')!;
  assert.equal(headerMention.tagName, "SPAN");
  assert.equal(headerMention.tabIndex, 0);
  assert.equal(headerMention.textContent, "rd");
  assert.equal(headerMention.dataset.hasAt, undefined);
  const bodyMention = report().querySelector<HTMLElement>('.inline-mention[role="button"]')!;
  assert.equal(bodyMention.tagName, "SPAN");
  assert.equal(bodyMention.tabIndex, 0);
  assert.equal(bodyMention.textContent, "@rd");
  assert.equal(bodyMention.querySelector(".inline-mention-prefix")?.textContent, "@");
  assert.equal(bodyMention.previousSibling?.textContent, "Ask ");
  assert.equal(bodyMention.dataset.hasAt, "true");
  await act(async () => {
    bodyMention.querySelector<HTMLElement>(".inline-mention-prefix")!.click();
  });
  assert.ok(container.querySelector('section.right-split[aria-label="Pane rd"]'));
  await press(container, "Hide right sidebar");
  await act(async () => {
    headerMention.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }));
  });
  assert.ok(container.querySelector('section.right-split[aria-label="Pane rd"]'));
  await press(container, "Hide right sidebar");
  await act(async () => control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "pane",
    value: { ...rd, state: { kind: "unknown", reason: "offline", lastLines: [] } } } } }));
  await act(async () => scenario.archive({ outcome: "merged", pending: [{ machineId: rd.machineId, description: "Stop terminal" }],
    files: [], leftovers: [], prs: [], screens: [], summary: [] }));
  assert.equal(client.store.getState().snapshot.panes.find(pane => pane.id === rd.id)?.state.kind, "unknown",
    "Keep the offline Pane unclosed after archive to exercise pending cleanup.");
  const summary = container.querySelector('[aria-label="Archive summary"]')!;
  assert.match(summary.textContent!, /1 pending/);
  assert.equal(container.querySelector(".topbar-right .badge")?.textContent, "Archived",
    "Show the archived Session phase before counting pending offline Panes in the topbar.");
  assert.match(answered().textContent!, /Run tests\?/);
  assert.ok(![...answered().querySelectorAll("button")].some(item => item.textContent === "Open terminal"),
    "Remove the Open terminal action from Manager answered cards in archived Sessions.");
  assert.equal(report().textContent, "Ask @rd for results.");
  assert.equal(report().querySelectorAll('button, [role="button"], .inline-mention').length, 0,
    "Render archived report mentions as text by disabling live Pane navigation in the conversation.");
  assert.equal(reportCard().querySelector(':scope > .inline-mention'), null);
});

test("Conversation prompts render inline file links, external links, bold links and absorbed @ mentions", async t => {
  const { scenario, container } = await open(t);
  const rd = { ...pane("pane:rd", "rd-1", "primary/t4"), role: { roleId: "role:rd", agent: "rd-1" } };
  await act(async () => {
    scenario.start();
    scenario.arrange([rd], { kind: "leaf", paneId: rd.id });
    scenario.transcribe({
      kind: "prompt",
      promptKind: "question",
      text: "Check [**spec.md**](docs/spec.md), [**PR #384**](https://example.com/pull/384), and **@rd-1**.",
      action: { kind: "sendText" },
      options: ["Approve"],
    });
  });
  const prompt = container.querySelector(".conversation-prompt")!;
  const fileLink = prompt.querySelector<HTMLElement>('.markdown-file-link[role="button"]')!;
  const webLink = prompt.querySelector<HTMLAnchorElement>(".markdown-content a")!;
  const mention = prompt.querySelector<HTMLElement>('.inline-mention[role="button"]')!;
  assert.equal(fileLink.tagName, "SPAN");
  assert.equal(fileLink.querySelector("strong")?.textContent, "spec.m");
  assert.equal(fileLink.textContent, "spec.md");
  assert.equal(webLink.href, "https://example.com/pull/384");
  assert.equal(webLink.querySelector("strong")?.textContent, "PR #384");
  assert.equal(mention.textContent, "@rd-1");
  assert.equal(mention.querySelector(".inline-mention-prefix")?.textContent, "@");
  assert.equal(mention.dataset.hasAt, "true");
  await act(async () => mention.querySelector<HTMLElement>(".inline-mention-prefix")!.click());
  assert.ok(container.querySelector('section.right-split[aria-label="Pane rd-1"]'));
});

test("Archive details retain delivery and support reading and closing files, cleaning leftovers and deleting archives", async t => {
  const { scenario, control, container, until, click } = await open(t);
  const text = "Summary: Archive result verified by Manager";
  const bytes = Buffer.from(text);
  control.handle("archive.readFile", ({ offset }) => {
    const end = Math.min(offset + 10, bytes.length);
    return { base64: bytes.subarray(offset, end).toString("base64"), nextOffset: end < bytes.length ? end : null };
  });
  const run = "/var/troupe/runs/1234567890abcdef/project/abcdef0123456789/";
  await act(async () => scenario.archive({ outcome: "merged",
    leftovers: [{ id: "kept", machineId: "machine:desk", path: "/work/rd", canDelete: true, branch: "rd/demo" },
      { id: "folder-only", machineId: "machine:desk", path: "/work/notes", canDelete: true }], pending: [],
    prs: [{ branch: "troupe/rd/demo", prUrl: "https://example.org/pull/7", state: "merged" }],
    screens: [{ paneId: "pane:rd", screen: "Final role output" }], managerScreen: "Final manager output", summary: ["Role changed model"],
    files: [{ id: "role", path: run + "panes/rd/role.md", byteSize: "7", copied: false },
      { id: "result", path: run + "panes/rd/result.md", byteSize: "1100000", copied: false },
      { id: "summary", path: run + "delivery.md", byteSize: String(bytes.length), copied: true }] }));
  const summary = container.querySelector('[aria-label="Archive summary"]')!;
  const record = () => container.querySelector('[aria-label="Archive record"]');
  assert.equal(record(), null);
  assert.equal(button(summary, "Details").getAttribute("aria-expanded"), "false");
  await press(summary, "Details");
  const detail = record()!;
  assert.equal(button(summary, "Hide details").getAttribute("aria-expanded"), "true");
  const fileRows = [...detail.querySelectorAll('[aria-label="Result files"] li')];
  const paths = ["delivery.md", "panes/rd/result.md", "panes/rd/role.md"];
  assert.deepEqual(fileRows.map(row => row.querySelector('[title^="/var/troupe/runs/"]')?.textContent), paths);
  assert.deepEqual(fileRows.map(row => row.querySelector('[title^="/var/troupe/runs/"]')?.getAttribute("title")), paths.map(path => run + path));
  assert.match(fileRows[1].textContent!, /Path and size only/);
  assert.equal(fileRows[1].querySelector("button"), null);
  assert.match(fileRows[2].textContent!, /7 bytes/);
  const prs = detail.querySelector('[aria-label="Delivery PRs"]')!;
  assert.equal(prs.querySelector("a")?.getAttribute("href"), "https://example.org/pull/7");
  assert.match(prs.textContent!, /troupe\/rd\/demo.*Merged/);
  assert.match(detail.querySelector('[aria-label="Key events"]')!.textContent!, /Role changed model/);
  assert.deepEqual([...detail.querySelectorAll("details pre")].map(screen => screen.textContent), ["Final manager output", "Final role output"]);
  await press(fileRows[0], "Open");
  await until(() => detail.querySelector(".archive-file")?.textContent === text);
  assert.deepEqual(control.requests.filter(r => r.method === "archive.readFile").map(r => r.params.input.offset),
    Array.from({ length: Math.ceil(bytes.length / 10) }, (_, i) => i * 10));
  await click(container.querySelector(".archived-sessions .tree-task-row")!);
  assert.equal(record()?.querySelector(".archive-file")?.textContent, text);
  await press(fileRows[0], "Close");
  assert.equal(detail.querySelector(".archive-file"), null);
  assert.ok(button(fileRows[0], "Open"));
  control.handle("archive.deleteLeftover", () => null);
  const [withBranch, folderOnly] = detail.querySelectorAll('[aria-label="Remaining folders and branches"] li');
  await press(folderOnly, "Delete");
  assert.match(confirmationDialog().textContent!, /permanently delete \/work\/notes.*uncommitted changes/i);
  assert.doesNotMatch(confirmationDialog().textContent!, /branch/i);
  await answerConfirmation(false);
  assert.deepEqual(control.requests.filter(request => request.method === "archive.deleteLeftover"), []);
  await press(withBranch, "Delete");
  assert.match(confirmationDialog().textContent!, /permanently delete \/work\/rd.*uncommitted changes.*branch rd\/demo/i);
  await answerConfirmation(true);
  assert.deepEqual(control.requests.filter(request => request.method === "archive.deleteLeftover").map(r => r.params.input),
    [{ sessionId: "session:demo", leftoverId: "kept" }]);
  await press(detail, "Delete archived session");
  assert.match(confirmationDialog().textContent!, /permanently delete the conversation, task board, and archive record/i);
  await answerConfirmation(false);
  assert.deepEqual(control.requests.filter(request => request.method === "session.delete"), []);
  await press(detail, "Delete archived session");
  await answerConfirmation(true);
  assert.deepEqual(control.requests.filter(request => request.method === "session.delete").map(r => r.params.input), [{ id: "session:demo" }]);
});

test("Switch between archive and browser panels and collapse on archived Session change", async t => {
  const { scenario, control, container, session } = await open(t);
  const archive = { outcome: "abandoned" as const, files: [], pending: [], prs: [], leftovers: [], summary: [], screens: [] };
  await act(async () => {
    scenario.archive(archive);
    const other = { ...session, id: "session:other", name: "Other task", phase: "archived" as const };
    control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "session", value: other } } });
    control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "archive", value: { ...archive, sessionId: other.id } } } });
  });
  const tabs = () => container.querySelector('[role="tablist"][aria-label="Right sidebar tabs"]')!;
  const summary = container.querySelector('[aria-label="Archive summary"]')!;
  const record = () => container.querySelector('[aria-label="Archive record"]');
  await press(summary, "Details");
  assert.equal(button(tabs(), "Archive").getAttribute("aria-selected"), "true");
  await press(tabs(), "Archive");
  assert.ok(record(), "Selecting the active tab keeps the sidebar open.");
  await press(tabs(), "Browser");
  assert.equal(record(), null);
  assert.equal(button(tabs(), "Browser").getAttribute("aria-selected"), "true");
  await press(tabs(), "Archive");
  assert.ok(record());
  await press(container, "Hide right sidebar");
  assert.equal(record(), null);
  await press(container, "Show right sidebar");
  assert.ok(record());
  await press(summary, "Hide details");
  assert.equal(record(), null);
  await press(summary, "Details");
  await press(container.querySelector(".archived-sessions")!, /Other task/);
  assert.equal(record(), null);
  assert.equal(button(container, "Details").getAttribute("aria-expanded"), "false");
  await press(container, "Details");
  await press(container, "Hide right sidebar");
  await act(async () => control.emit({ kind: "domainChanged", change: {
    operation: "delete", key: { resource: "archive", sessionId: "session:other" },
  } }));
  await press(container, "Show right sidebar");
  assert.equal(tabs().querySelector('[aria-label="Archive"]'), null);
  assert.equal(button(tabs(), "Terminal").getAttribute("aria-selected"), "true");
  assert.ok(container.querySelector('[aria-label="Terminal panel"]'));
});

test("Manager options send exact text once and preserve drafts", async t => {
  const { scenario, control, container, session, until, entries, flow, buttons, click } = await open(t);
  await until(() => entries() === 1, () => {
    editMessage(session.id, "unsent draft");
    scenario.transcribe({ kind: "manager", text: "Which first?", options: ["Fix build", "Write docs"] });
  });
  assert.equal(flow().querySelector(".manager-reply")!.textContent, "Which first?");
  assert.deepEqual(buttons().map(button => [button.textContent, button.disabled]), [["Fix build", false], ["Write docs", false]]);

  await click(buttons()[1]);
  await until(() => entries() === 2);
  assert.deepEqual(control.managerInput, [{ terminal: "primary/m1", text: "Write docs" }]);
  assert.equal(flow().querySelector(".conversation-bubble")!.textContent, "Write docs");
  assert.equal(container.querySelector("textarea")!.value, "unsent draft");
  assert.deepEqual(buttons().map(button => button.disabled), [true, true]);

  await until(() => entries() === 3, () => scenario.transcribe({ user: "Write docs" }, { kind: "manager", text: "Which doc?", options: ["README"] }));
  assert.deepEqual(buttons().map(button => [button.textContent, button.disabled]), [["Fix build", true], ["Write docs", true], ["README", false]]);
});

test("Composer places attachments and status on the left, model and send on the right", async t => {
  const { scenario, container, until } = await open(t);
  await until(() => !!container.querySelector(".manager-status"), () => scenario.update({ conversationState: { kind: "stopped" } }));
  const foot = container.querySelector(".composer-foot")!;
  assert.ok(foot.querySelector(":scope > .composer-foot-left:first-child + .composer-foot-right:last-child"),
    "Place the attachment and status group before the model and Send group in the composer footer.");
  assert.ok(foot.querySelector(".composer-foot-left > input[type=file][hidden]:first-child + .composer-plus + .manager-status:last-child"),
    "Keep the hidden file input, attachment button and Manager status together in the left group.");
  assert.ok(foot.querySelector(".composer-foot-right > .composer-combo:first-child + .composer-send:last-child"),
    "Place the Manager model picker immediately before Send in the right group.");
});

test("the composer follows the top bar's live Machine and opens the two-line CLI Profile picker", async t => {
  const { scenario, control, container, until } = await open(t);
  const picker = button(container.querySelector(".composer-foot")!, "Manager model");
  const top = button(container, "Switch CLI Profile for Manager");
  await until(() => !!picker.querySelector(".model-id"), () => {
    control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "machine", value: {
      id: "machine:primary", config: { name: "Primary", canSleep: false }, address: { kind: "ssh", host: "primary" },
      connection: "online", hcVersionStatus: "supported", setup: { kind: "ready" }, cliHealth: [], toolHealth: [],
    } } } });
    control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "cliProfile", value: {
      id: "cli-profile:dev", config: { name: "Gemini", cli: "agy", model: "gemini-4-neon-xhigh", flags: [], machineId: null },
    } } } });
  });
  assert.equal(picker.querySelectorAll(".host-chip, .dot, .machine-name").length, 0,
    "Hide the host chip, online dot and single primary Machine in the composer.");
  assert.equal(picker.querySelector(".profile-trigger .model-id")?.textContent, "gemini-4-neon");
  assert.equal(picker.querySelector(".tier-chip")?.textContent, "xhigh");
  const chevron = picker.querySelector("svg.combo-caret path")?.getAttribute("d");
  assert.ok(chevron && !/z\s*$/i.test(chevron), "Use an open chevron for the composer model picker.");
  await until(() => !!picker.querySelector(".dot-amber"), () => {
    control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "machine", value: {
      id: "machine:worker", config: { name: "Worker", canSleep: false }, address: { kind: "ssh", host: "worker" },
      connection: "connecting", hcVersionStatus: "supported", setup: { kind: "ready" }, cliHealth: [], toolHealth: [],
    } } } });
    scenario.update({ managerTerminal: { machineId: "machine:worker", hcTerminalId: "worker/m1" } });
  });
  for (const trigger of [picker, top]) {
    assert.equal(trigger.querySelector(".machine-name")?.textContent, "Worker");
    assert.ok(trigger.querySelector(".dot[aria-label='connecting'] + .model-id"));
  }
  await act(async () => picker.click());
  const menu = document.querySelector(".combo-popover-profile[aria-label='Manager model']")!;
  assert.ok(menu.querySelector(".dot-green[aria-label='online']"));
  assert.equal(menu.querySelector(".combo-profile-meta")?.textContent, "Primary · Antigravity · Gemini");
  assert.equal(menu.querySelector(".combo-profile-model .model-id")?.textContent, "gemini-4-neon");
});

test("Stopped Managers and archived Sessions disable options and rejected sends explain why", async t => {
  const { scenario, control, container, until, entries, buttons, click } = await open(t);
  const state = () => container.querySelector(".manager-status")?.textContent;
  await until(() => entries() === 1, () => scenario.transcribe({ kind: "manager", text: "Which first?", options: ["Fix build"] }));
  await until(() => state() === "Manager stopped", () => scenario.update({ conversationState: { kind: "stopped" } }));
  assert.deepEqual(buttons().map(button => button.disabled), [true]);

  await until(() => !container.querySelector(".manager-status"), () => scenario.update({ conversationState: { kind: "ready" } }));
  control.terminalFaults.set("primary/m1", "ended");
  await click(buttons()[0]);
  await until(() => !!container.querySelector("[role=alert]"));
  assert.equal(container.querySelector("[role=alert]")!.textContent, "Manager stopped");
  assert.equal(control.managerInput.length, 0);
  assert.deepEqual(buttons().map(button => button.disabled), [false]);

  await until(() => !container.querySelector("textarea"), () => scenario.update({ phase: "archived" }));
  assert.deepEqual(buttons().map(button => button.disabled), [true]);
});

test("Codex default mode renders question cards that send exact option text", async t => {
  const { scenario, control, until, entries, flow, buttons, click } = await open(t);
  await until(() => entries() === 1, () => scenario.transcribe(
    { kind: "prompt", promptKind: "question", text: "Next step?", options: ["Fix tests", "Write docs"], action: { kind: "sendText" } }));
  const card = flow().querySelector(".conversation-prompt")!;
  assert.equal(card.querySelector("strong")!.textContent, "Question");
  assert.equal(card.querySelector("p")!.textContent, "Next step?");
  assert.deepEqual(buttons(card).map(button => button.textContent), ["Fix tests", "Write docs"]);
  await click(buttons(card)[1]);
  await until(() => entries() === 2);
  assert.deepEqual(control.managerInput, [{ terminal: "primary/m1", text: "Write docs" }]);
  assert.deepEqual(buttons().map(button => button.disabled), [true, true]);
});

test("Claude question and permission cards open the correct Manager terminal for input and allow returning to chat", async t => {
  const reads: string[][] = [];
  const { scenario, control, until, entries, flow, buttons, click, manager } = await open(t, async (address, sessionId) => {
    reads.push([address, sessionId]);
    return "❯ 1. Fix build\n  2. Write docs";
  });
  const terminal = { machineId: "machine:primary", hcTerminalId: "primary/m1" };
  await until(() => entries() === 3, () => scenario.transcribe({ kind: "manager", text: "Quick question", options: [] },
    { kind: "prompt", promptKind: "question", text: "**Which** first?", options: ["Fix build", "Write docs"], action: { kind: "openTerminal", terminal } },
    { kind: "prompt", promptKind: "permission", text: "Bash: echo fixture", options: [], action: { kind: "openTerminal", terminal } }));
  const cards = () => [...flow().querySelectorAll(".conversation-prompt")];
  assert.deepEqual(cards().map(card => [...card.children].map(part => part.tagName + " " + part.textContent)), [
    ["STRONG Question", "DIV Which first?", "UL Fix buildWrite docs", "BUTTON Open terminal"],
    ["STRONG Permission required", "DIV Bash: echo fixture", "BUTTON Open terminal"],
  ]);
  assert.equal(cards()[0].querySelector(".markdown-content p strong")?.textContent, "Which");
  assert.deepEqual([...cards()[0].querySelectorAll("li")].map(option => option.textContent), ["Fix build", "Write docs"]);
  const terminals = () => flow().querySelectorAll('[aria-label="Manager terminal"]').length;
  assert.equal(terminals(), 0);
  assert.equal(reads.length, 0);
  const progress = () => flow().querySelectorAll(".reply-progress").length;
  await until(() => progress() === 1, () => scenario.update({ conversationState: { kind: "replying" } }));

  await click(buttons(cards()[0])[0]);
  await until(() => manager.attached.length === 1);
  assert.deepEqual(manager.attached, [managerAt("primary/m1")]);
  assert.equal(flow().querySelectorAll('[aria-label="Manager terminal"] [aria-label="Manager terminal screen"]').length, 1);
  manager.type("1\r");
  assert.deepEqual(manager.typed, ["1\r"]);
  assert.equal(reads.length, 0);
  assert.equal(cards().length, 0);
  assert.equal(flow().querySelectorAll(".manager-reply").length, 0);
  assert.equal(progress(), 0);
  assert.equal(control.managerInput.length, 0);

  await click(buttons().find(button => button.textContent === "Back to chat")!);
  assert.equal(terminals(), 0);
  assert.equal(manager.closed(), 1);
  assert.equal(cards().length, 2);
  assert.equal(progress(), 1);
  assert.equal(flow().querySelector(".manager-reply")!.textContent, "Quick question");
});

test("Unreadable transcripts show a terminal and reason until turn end", async t => {
  const { scenario, container, until, entries, flow, chat, buttons, manager } = await open(t);
  const reason = "Cannot read transcript; showing terminal";
  const view = () => flow().querySelector('[aria-label="Manager terminal"]');
  const replies = () => flow().querySelectorAll(".manager-reply, .conversation-unrecognized").length;
  await until(() => entries() === 2, () => scenario.transcribe({ kind: "manager", text: "Start", options: [] },
    { kind: "unrecognized", message: "4 unreadable entries" }));
  assert.equal(!!view(), false);

  await until(() => manager.attached.length === 1,
    () => scenario.update({ conversationState: { kind: "terminalFallback", reason } }));
  assert.equal(view()!.querySelector(":scope > header [role=status]")!.textContent, reason);
  assert.equal(container.textContent.split(reason).length, 2);
  assert.deepEqual(manager.attached, [managerAt("primary/m1")]);
  assert.deepEqual(buttons().map(button => button.textContent), []);
  assert.equal(replies(), 0);
  assert.ok(!container.querySelector(".manager-status"), "Hide the startup status in the composer");
  assert.equal(container.querySelector("textarea")!.disabled, false);

  await until(() => entries() === 3, () => scenario.transcribe({ kind: "manager", text: "Next", options: [] }));
  assert.equal(!!view(), true);
  assert.equal(replies(), 0);

  await until(() => !view(), () => scenario.update({ conversationState: { kind: "ready" } }));
  assert.deepEqual([...chat().querySelectorAll(".manager-reply, .conversation-unrecognized")].map(part => part.textContent),
    ["Start", "4 unreadable entries", "Next"]);
});

test("Late options appear above a newer user message and remain clickable", async t => {
  const { scenario, control, client, session, until, entries, chat, buttons, click } = await open(t);
  const say = (text: string) => client.call("conversation.send", { sessionId: session.id, text });
  await until(() => entries() === 1, () => void say("Check login"));
  await until(() => entries() === 2, () => { scenario.transcribe({ user: "Check login" }); void say("Check signup"); });
  await until(() => entries() === 3, () => scenario.transcribe({ kind: "manager", text: "Fix which part?", options: ["Styles", "Validation"] }));
  assert.deepEqual([...chat().querySelectorAll(".conversation-bubble, .manager-reply, .conversation-options")].map(part => part.textContent),
    ["Check login", "Fix which part?", "StylesValidation", "Check signup"]);
  assert.deepEqual(buttons().map(button => button.disabled), [false, false]);
  await click(buttons()[0]);
  await until(() => entries() === 4);
  assert.deepEqual(control.managerInput.map(input => input.text), ["Check login", "Check signup", "Styles"]);
  assert.deepEqual(buttons().map(button => button.disabled), [true, true]);
});

test("Old cards open the current Manager terminal when available", async t => {
  const { scenario, until, entries, buttons, click, manager } = await open(t);
  await until(() => entries() === 1, () => scenario.transcribe({ kind: "prompt", promptKind: "question", text: "Which first?", options: [],
    action: { kind: "openTerminal", terminal: { machineId: "machine:primary", hcTerminalId: "primary/m1" } } }));
  const opener = () => buttons().find(button => button.textContent === "Open terminal")!;
  await until(() => opener().disabled, () => scenario.update({ managerTerminal: null, conversationState: { kind: "stopped" } }));
  await until(() => !opener().disabled, () => scenario.update({ managerTerminal: { machineId: "machine:primary", hcTerminalId: "primary/m2" },
    conversationState: { kind: "ready" } }));
  await click(opener());
  await until(() => manager.attached.length === 1);
  assert.deepEqual(manager.attached, [managerAt("primary/m2")]);
});

async function chatScrollGeometry(view: HTMLElement, initialHeight = 2000) {
  let height = initialHeight;
  let top = 0;
  Object.defineProperties(view, {
    scrollHeight: { get: () => height },
    clientHeight: { value: 200 },
    scrollTop: { get: () => top, set: (value: number) => { top = Math.max(0, Math.min(value, height - 200)); } },
  });
  const dispatchScroll = () => act(async () => { view.dispatchEvent(new page.Event("scroll") as unknown as Event); });
  const scrollTo = async (value: number) => { view.scrollTop = value; await dispatchScroll(); };
  await scrollTo(height - 200);
  const resize = (nextHeight: number) => {
    height = nextHeight;
    view.scrollTop = top;
  };
  return { scrollTo, dispatchScroll, resize };
}

test("Late scroll after chat shrink restores bottom following as preview grows", async t => {
  const { scenario, flow, container } = await open(t);
  const view = flow() as HTMLElement;
  const layout = await chatScrollGeometry(view);
  assert.equal(view.scrollTop, 1800);
  layout.resize(1400);
  assert.equal(view.scrollTop, 1200);
  layout.resize(2200);
  assert.equal(view.scrollTop, 1200);
  await layout.dispatchScroll();
  assert.equal(view.scrollTop, 2000, "A delayed scroll from layout clamping must pin the asynchronous preview to the new bottom.");
  assert.equal(container.querySelector(".jump-to-latest"), null, "Keep Jump to latest hidden for a delayed layout scroll.");
  layout.resize(2360);
  await act(async () => scenario.transcribe({ kind: "manager", text: "Follow the latest reply", options: [] }));
  assert.equal(view.scrollTop, 2160);
  assert.equal(container.querySelector(".jump-to-latest"), null);
});

test("Scrolling up during preview growth preserves position and scrolling can toggle following without resizing", async t => {
  const { scenario, flow, container } = await open(t);
  const view = flow() as HTMLElement;
  const now = performance.now();
  t.mock.method(performance, "now", () => now);
  const layout = await chatScrollGeometry(view);
  const jump = () => container.querySelector(".jump-to-latest");
  await layout.scrollTo(1420);
  assert.ok(jump(), "Scrolling a stable viewport must allow leaving the bottom without a preceding wheel.");
  await layout.scrollTo(1800);
  assert.equal(jump(), null);
  layout.resize(2400);
  await act(async () => {
    view.dispatchEvent(new page.WheelEvent("wheel", { deltaY: -120, bubbles: true }) as unknown as Event);
    view.scrollTop -= 120;
    view.dispatchEvent(new page.Event("scroll") as unknown as Event);
  });
  assert.equal(view.scrollTop, 1680, "Retain the upward wheel movement even as the preview grows.");
  assert.ok(jump(), "Show Jump to latest as soon as the reader scrolls up.");
  layout.resize(2600);
  await act(async () => scenario.transcribe({ kind: "manager", text: "A new message below", options: [] }));
  assert.equal(view.scrollTop, 1680);
  await layout.scrollTo(2400);
  assert.equal(jump(), null);
  await act(async () => {
    view.dispatchEvent(new page.WheelEvent("wheel", { deltaY: -180, bubbles: true }) as unknown as Event);
    view.scrollTop -= 180;
    layout.resize(2800);
    scenario.transcribe({ kind: "manager", text: "Reply before the scroll notification", options: [] });
  });
  assert.equal(view.scrollTop, 2220, "A reply arriving before the wheel's scroll event must preserve the user's new position.");
  await layout.dispatchScroll();
  assert.equal(view.scrollTop, 2220);
  assert.ok(jump(), "The queued scroll event must leave the reader detached.");
});

test("Show reply and message notices 64px above bottom and preserve composer focus when returning", async t => {
  const { scenario, container, flow, click, entries, until } = await open(t);
  const view = flow() as HTMLElement;
  let height = 2000;
  const layout = await chatScrollGeometry(view, height);
  const scroll = layout.scrollTo;
  const jump = () => container.querySelector<HTMLButtonElement>(".jump-to-latest");
  await scroll(1736);
  assert.equal(jump(), null);
  await scroll(1735);
  assert.equal(jump()?.textContent, "Jump to latest");
  await until(() => entries() === 1, () => scenario.transcribe({ kind: "thought", stepId: "thought", text: "Investigating" }));
  assert.equal(jump()?.textContent, "Jump to latest");
  height += 150;
  layout.resize(height);
  await until(() => entries() === 2, () => scenario.transcribe({ kind: "manager", text: "Found the cause", options: [] }));
  assert.equal(jump()?.textContent, "Jump to latest · New messages");
  await act(async () => scenario.update({ conversationState: { kind: "replying" } }));
  assert.equal(jump()?.textContent, "Jump to latest · Replying");
  await act(async () => scenario.update({ conversationState: { kind: "ready" } }));
  assert.equal(jump()?.textContent, "Jump to latest · New messages");
  assert.equal(view.scrollTop, 1735);
  const input = container.querySelector("textarea")!;
  input.focus();
  const down = new page.MouseEvent("mousedown", { bubbles: true, cancelable: true }) as unknown as Event;
  assert.equal(jump()!.dispatchEvent(down), false, "Prevent pointer activation from moving focus out of the composer.");
  await click(jump()!);
  assert.equal(container.ownerDocument.activeElement, input);
  assert.equal(view.scrollTop, height - 200);
  assert.equal(jump(), null);
  height += 100;
  layout.resize(height);
  await until(() => entries() === 3, () => scenario.transcribe({ kind: "manager", text: "Verified", options: [] }));
  assert.equal(view.scrollTop, height - 200);
  assert.equal(jump(), null);
});

test("Returning to a Session preserves first observation time until a new reply", async t => {
  const { scenario, container, session, control, flow, click } = await open(t);
  t.mock.timers.enable({ apis: ["Date"], now: new Date("2026-12-01T08:00:00Z") });
  const other = { ...session, id: "session:other", name: "Other task" };
  await act(async () => {
    scenario.update({ conversationState: { kind: "replying" } });
    control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "session", value: other } } });
  });
  const status = () => container.querySelector(".reply-status")?.textContent;
  assert.match(status()!, /Working for 0s/);
  const sidebar = container.querySelector(".sidebar")!;
  const openChat = async (name: string) => {
    const row = [...sidebar.querySelectorAll(".tree-task-row")].find(row => row.querySelector(".tree-task-name")?.textContent === name)!;
    const header = row.closest(".tree-task-header")!;
    const toggle = header.querySelector('.tree-caret-btn[aria-expanded="false"]');
    if (toggle) await click(toggle);
    await click(header.nextElementSibling?.querySelector(".tree-node") ?? row);
  };
  const view = flow() as HTMLElement;
  const layout = await chatScrollGeometry(view, 1800);
  await layout.scrollTo(1200);
  assert.ok(container.querySelector(".jump-to-latest"));
  await openChat("Other task");
  assert.equal(status(), undefined);
  assert.equal(container.querySelector(".jump-to-latest"), null);
  t.mock.timers.tick(14000);
  await openChat("Fix login");
  assert.match(status()!, /Working for 14s/);
  await openChat("Other task");
  await act(async () => scenario.update({ conversationState: { kind: "ready" } }));
  t.mock.timers.tick(20000);
  await act(async () => scenario.update({ conversationState: { kind: "replying" } }));
  await openChat("Fix login");
  assert.match(status()!, /Working for 0s/);
});

test("Returning from a card terminal restores chat position", async t => {
  const { scenario, until, entries, flow, buttons, click, container } = await open(t);
  await until(() => entries() === 2, () => scenario.transcribe({ kind: "prompt", promptKind: "permission", text: "Bash: make check", options: [],
    action: { kind: "openTerminal", terminal: { machineId: "machine:primary", hcTerminalId: "primary/m1" } } }, { kind: "manager", text: "More later", options: [] }));
  const view = flow() as HTMLElement;
  const { scrollTo } = await chatScrollGeometry(view);
  await scrollTo(561);
  const jump = () => container.querySelector(".jump-to-latest");
  assert.ok(jump());
  await click(buttons().find(button => button.textContent === "Open terminal")!);
  assert.equal(jump(), null);
  await scrollTo(0);
  await click(buttons().find(button => button.textContent === "Back to chat")!);
  assert.equal(view.scrollTop, 561);
  assert.equal(jump()?.textContent, "Jump to latest");

  await scrollTo(1790);
  await click(buttons().find(button => button.textContent === "Open terminal")!);
  await scrollTo(0);
  await until(() => entries() === 3, () => scenario.transcribe({ kind: "manager", text: "Arrived while in terminal", options: [] }));
  await click(buttons().find(button => button.textContent === "Back to chat")!);
  assert.equal(view.scrollTop, 1800);
});

test("Manually opened terminal stays open through transcript failure and turn end", async t => {
  const { scenario, until, entries, flow, buttons, click } = await open(t);
  await until(() => entries() === 1, () => scenario.transcribe({ kind: "prompt", promptKind: "permission", text: "Bash: make check", options: [],
    action: { kind: "openTerminal", terminal: { machineId: "machine:primary", hcTerminalId: "primary/m1" } } }));
  const labels = () => buttons().map(button => button.textContent);
  const notice = () => flow().querySelector(".manager-terminal > header [role=status]")?.textContent;
  await click(buttons()[0]);
  assert.deepEqual(labels(), ["Back to chat"]);
  await until(() => notice() === "Unreadable transcript", () => scenario.update({ conversationState: { kind: "terminalFallback", reason: "Unreadable transcript" } }));
  assert.deepEqual(labels(), []);
  await until(() => notice() === undefined, () => scenario.update({ conversationState: { kind: "ready" } }));
  assert.deepEqual(labels(), ["Back to chat"]);
  await click(buttons()[0]);
  assert.deepEqual(labels(), ["Open terminal"]);
});

test("Manager restart after manual terminal use stays in chat", async t => {
  const { scenario, until, entries, flow, buttons, click, manager } = await open(t);
  const reads = () => manager.attached.map(target => target.hcTerminalId);
  await until(() => entries() === 1, () => scenario.transcribe({ kind: "prompt", promptKind: "permission", text: "Bash: make check", options: [],
    action: { kind: "openTerminal", terminal: { machineId: "machine:primary", hcTerminalId: "primary/m1" } } }));
  const blocks = () => flow().querySelectorAll('[aria-label="Manager terminal"]').length;
  const openers = () => buttons().filter(button => button.textContent === "Open terminal" && !button.disabled).length;
  await click(buttons()[0]);
  assert.equal(blocks(), 1);
  await until(() => blocks() === 0, () => scenario.update({ managerTerminal: null, conversationState: { kind: "stopped" } }));
  await until(() => blocks() + openers() === 1, () => scenario.update({ managerTerminal: { machineId: "machine:primary", hcTerminalId: "primary/m2" },
    conversationState: { kind: "ready" } }));
  assert.equal(blocks(), 0);
  assert.equal(reads().includes("primary/m2"), false);
  await click(buttons()[0]);
  await until(() => reads().includes("primary/m2"));
  assert.equal(blocks(), 1);
});

test("New options remain usable when an older user message arrives late", async t => {
  const { scenario, control, client, session, until, entries, chat, buttons, click } = await open(t);
  const say = (text: string) => client.call("conversation.send", { sessionId: session.id, text });
  await until(() => entries() === 1, () => void say("Check login"));
  control.heldSends = [];
  void say("Check signup");
  await control.until(() => control.managerInput.length === 2);
  await delay(5);
  await until(() => entries() === 2, () => scenario.transcribe({ kind: "manager", text: "Fix which part?", options: ["Styles", "Validation"] }));
  const held = control.heldSends.splice(0);
  control.heldSends = undefined;
  await until(() => entries() === 3, () => held.forEach(finish => finish()));
  assert.deepEqual([...chat().querySelectorAll(".conversation-bubble, .manager-reply, .conversation-options")].map(part => part.textContent),
    ["Check login", "Fix which part?", "StylesValidation", "Check signup"]);
  assert.deepEqual(buttons().map(button => button.disabled), [false, false]);
  await click(buttons()[1]);
  await until(() => entries() === 4);
  assert.deepEqual(control.managerInput.map(input => input.text), ["Check login", "Check signup", "Validation"]);
  assert.deepEqual(buttons().map(button => button.disabled), [true, true]);
});

test("Use send time to resolve answered options and break ties by arrival", () => {
  const entry = (id: string, createdAt: string, user = false): ConversationEntry => ({ id, turnId: id, sessionId: "session:demo", createdAt,
    content: user ? { kind: "user", text: id } : { kind: "manager", text: id, options: ["OK"] } });
  assert.deepEqual([...unansweredEntries([entry("a", "2026-11-29T08:00:00.100Z"), entry("u", "2026-11-29T08:00:00.050Z", true)])], ["a"]);
  assert.deepEqual([...unansweredEntries([entry("a", "2026-11-29T08:00:00.100Z"), entry("u", "2026-11-29T08:00:00.100Z", true)])], []);
  assert.deepEqual([...unansweredEntries([entry("u", "2026-11-29T08:00:00.100Z", true), entry("a", "2026-11-29T08:00:00.100Z")])], ["a"]);
  assert.deepEqual([...unansweredEntries([entry("a", "2026-11-29T08:00:00.100Z"), entry("u", "2026-11-29T08:00:00.200Z", true)])], []);
});

test("Tool results return to their original step across replies and turns", () => {
  const entry = (id: string, turnId: string, content: ConversationEntry["content"]): ConversationEntry =>
    ({ id, turnId, sessionId: "session:demo", createdAt: "", content });
  const start = { kind: "command", command: "pwd", stepId: "call", running: true, head: "", tail: null, truncated: false, omittedBytes: 0 } as const;
  const done = { ...start, running: false, head: "/repo" };
  const message = entry("reply", "first", { kind: "manager", text: "Waiting for output", options: [] });
  assert.deepEqual(flowItems([
    entry("call-1", "first", start), message, entry("call-2", "second", start), entry("late", "first", done),
  ]), [
    { key: "call-1", steps: [[start, done]] }, { key: "reply", entry: message }, { key: "call-2", steps: [[start]] },
  ]);
});

test("Turn trace keeps progress, separate command runs and complete subagent reports behind one summary", async t => {
  const { scenario, flow, click } = await open(t);
  const command = (stepId: string) => ({ kind: "command" as const, command: "make check", stepId, head: "ok", truncated: false, omittedBytes: 0 });
  await act(async () => scenario.transcribe({ user: "Verify the change" },
    { kind: "thought", stepId: "plan", text: "Review fixtures" },
    { kind: "progress", stepId: "update", text: "Looking into the timeout" },
    command("first"), { ...command("next"), failed: true },
    { kind: "subagent", stepId: "review", text: "/root/feedback" },
    command("last"), { reply: "Checks finished", replyDurationMs: 59000 },
    { kind: "subagentResult", stepId: "review", head: "Findings\nAll clear", durationMs: 18000, truncated: false, omittedBytes: 0 }));
  const summary = flow().querySelector(".conversation-steps > button")!;
  assert.match(summary.textContent!, /Worked for 59s · Thought · 1 update · Ran 3 commands · 1 subagent/);
  assert.match(summary.textContent!, /1 failed/);
  assert.equal(flow().querySelectorAll(".msg-manager-meta").length, 1);
  assert.doesNotMatch(flow().textContent!, /Looking into|Review fixtures|All clear/);
  await click(summary);
  const rail = flow().querySelector('[aria-label="Manager work trace"]')!;
  assert.equal(rail.querySelector(".trace-update p")?.textContent, "Looking into the timeout");
  assert.equal(rail.querySelectorAll(".msg-manager-meta").length, 0);
  const pills = rail.querySelectorAll(".trace-node > button");
  assert.equal(pills.length, 4);
  assert.match(pills[1].textContent!, /Ran 2 commands/);
  assert.match(pills[2].textContent!, /Subagent \/root\/feedback.*18s.*View report/);
  assert.match(pills[3].textContent!, /Ran 1 command/);
  await click(pills[1]);
  assert.equal(rail.querySelectorAll(".conversation-step").length, 2);
  await click(pills[2]);
  assert.match(rail.textContent!, /Findings\nAll clear/);
  await click(summary);
  assert.equal(flow().querySelectorAll(".trace-node").length, 0);
  await act(async () => scenario.transcribe({ user: "Old session" }, command("old"), { kind: "manager", text: "Ready", options: [] }));
  assert.doesNotMatch(flow().querySelectorAll(".conversation-steps > button")[1].textContent!, /Worked for/);
});

test("Later updates replace the same step and distinguish interrupted, rejected and background commands", async t => {
  const { scenario, until, entries, flow, click } = await open(t);
  const command = (stepId: string, head: string, extra: { running?: boolean; interrupted?: boolean; notExecuted?: boolean; background?: boolean } = {}) =>
    ({ kind: "command" as const, stepId, command: `run ${stepId}`, head, tail: null, truncated: false, omittedBytes: 0, ...extra });
  await until(() => entries() === 7, () => scenario.transcribe({ user: "Run commands" }, command("bg", "", { running: true }), command("bg", "", { background: true }), command("cut", "", { interrupted: true }),
    command("denied", "", { notExecuted: true, interrupted: true }), command("claude", "partial"), command("claude", "partial", { interrupted: true })));
  const group = () => flow().querySelector(".conversation-steps")!;
  const summary = () => group().querySelector("button")!;
  assert.match(summary().textContent!, /Ran 4 commands/);
  assert.match(summary().textContent!, /2 interrupted/);
  assert.match(summary().textContent!, /1 failed/);
  assert.equal(summary().getAttribute("aria-expanded"), "false");
  await click(summary());
  await click(group().querySelector('.trace-node[data-kind="command"] > button')!);
  const rows = () => [...group().querySelectorAll(".conversation-step")];
  const states = () => rows().map(row => row.querySelector(".step-state")?.textContent ?? "");
  assert.deepEqual(states(), ["Running in background", "Interrupted", "Not executed", "Interrupted"]);
  for (const row of rows()) await click(row.querySelector("button")!);
  assert.equal(rows()[3].querySelector(".step-detail pre:last-child")?.textContent, "partial");
  assert.equal(group().textContent!.includes("(no output)"), false);
  await until(() => entries() === 8, () => scenario.transcribe(command("bg", "build ok")));
  assert.deepEqual(states(), ["", "Interrupted", "Not executed", "Interrupted"]);
  assert.equal(rows()[0].querySelector(".step-detail pre:last-child")?.textContent, "build ok");
  await until(() => entries() === 9, () => scenario.transcribe(command("cut", "", { notExecuted: true })));
  assert.deepEqual(states(), ["", "Not executed", "Not executed", "Interrupted"]);
  assert.match(summary().textContent!, /1 interrupted/);

});

test("Summary, details and panel tracking reflect merged commands, thinking and subtasks", async t => {
  const { scenario, flow, click } = await open(t);
  const command = (stepId: string, command: string, overrides: Partial<Extract<ConversationEntry["content"], { kind: "command" }>> = {}) =>
    ({ kind: "command" as const, stepId, command, head: "", omittedBytes: 0, truncated: false, ...overrides });
  const output = { kind: "subagentResult" as const, stepId: "helper", truncated: false, omittedBytes: 0 };
  await act(async () => scenario.transcribe({ user: "Check repo" }, { kind: "thought", stepId: "t", text: "Review the files" },
    { kind: "thought", stepId: "t", text: "Verify changes" }, command("r", "Read /home/dev/worktree/src/components/sidebar.tsx", {
      toolKind: "read", target: "/home/dev/worktree/src/components/sidebar.tsx",
      startedAt: "2026-12-09T05:00:00Z", finishedAt: "2026-12-09T05:00:02Z",
    }), command("c", "npm test\ncat results", { head: "error head", tail: "error tail", failed: true,
      truncated: true, omittedBytes: 2048, startedAt: "2026-12-09T05:00:01Z", finishedAt: "2026-12-09T05:00:05Z" }),
    { kind: "subagent", stepId: "helper", text: "Look for more examples" }, { ...output, head: "Outdated" }, { ...output, head: "Final result" }));
  const summary = flow().querySelector(".conversation-steps > button")!;
  assert.match(summary.textContent!, /Thought · Ran 2 commands · 1 subagent/);
  assert.doesNotMatch(summary.textContent!, /Worked for/);
  assert.match(summary.textContent!, /1 failed/);
  assert.equal(flow().querySelector(".step-list"), null);
  await click(summary);
  const trace = flow().querySelector(".trace-rail")!;
  const groups = trace.querySelectorAll(".trace-node > button");
  assert.match(groups[1].textContent!, /5s/);
  for (const pill of groups) await click(pill);
  const panel = trace.querySelector<HTMLOListElement>(".step-list")!;
  const row = (index: number) => panel.querySelectorAll(".conversation-step")[index];
  assert.equal(row(0).querySelector(".step-duration")?.textContent, "2s");
  assert.match(row(0).querySelector("button")!.textContent!, /…\/src\/components\/sidebar.tsx/);
  assert.doesNotMatch(row(1).querySelector("button")!.textContent!, /cat results/);
  for (const e of panel.querySelectorAll(".conversation-step > button")) await click(e);
  assert.deepEqual([...trace.querySelectorAll('[data-kind="thought"] p')].map(node => node.textContent), ["Review the files", "Verify changes"]);
  assert.match(row(0).querySelector("pre")!.textContent!, /\/home\/dev\/worktree/);
  assert.deepEqual([...row(1).querySelectorAll(".step-detail > *")].map(node => node.textContent),
    ["npm test\ncat results", "error head", "Omitted ~2 KB", "error tail"]);
  assert.equal(trace.querySelector('[data-kind="subagent"] pre')?.textContent, "Final result");
  assert.doesNotMatch(trace.textContent!, /Outdated/);
  Object.defineProperties(panel, { scrollHeight: { value: 700 }, clientHeight: { value: 200 } });
  const scroll = (top: number) => act(() => { panel.scrollTop = top; panel.dispatchEvent(new page.Event("scroll") as unknown as Event); });
  scroll(200);
  await act(async () => scenario.transcribe(command("new", "pwd")));
  assert.equal(panel.scrollTop, 200);
  scroll(500);
  await act(async () => scenario.transcribe(command("last", "ls")));
  assert.equal(panel.scrollTop, 700);
  const later = trace.querySelectorAll('[data-kind="command"]')[1];
  await click(later.querySelector("button")!);
  await click(later.querySelector(".conversation-step > button")!);
  assert.equal(later.querySelector("pre:last-child")?.textContent, "(no output)");
});

test("Turn trace uses server time and keeps live steps, commands and terminal independently expandable", async t => {
  const reads: string[] = [];
  const { scenario, flow, click } = await open(t, async (address, id) => { reads.push(address + " " + id); return "Raw screen"; });
  let now = Date.now();
  t.mock.method(Date, "now", () => now);
  const replyStartedAt = new Date(now - 14000).toISOString();
  await act(async () => {
    scenario.update({ conversationState: { kind: "replying" }, replyStartedAt });
    scenario.transcribe({ user: "Test activity" }, { kind: "thought", stepId: "thought", text: "one\ntwo\nthree\nfour\nfive" });
  });
  const activity = () => flow().querySelector(".reply-progress")!;
  const action = () => activity().querySelector('[aria-label="Toggle current steps"]')!;
  assert.match(activity().textContent!, /Working for 14s/);
  assert.equal(action().querySelector(".step-label")!.textContent, "Thinking");
  assert.doesNotMatch(activity().textContent!, /two|three|four|five/);
  const call = { kind: "command" as const, toolKind: "command" as const, toolName: "Bash", command: "cargo test", target: "cargo test",
    stepId: "tests", head: "", running: true, truncated: false, omittedBytes: 0 };
  await act(async () => scenario.transcribe(call));
  assert.match(action().textContent!, /Running cargo test/);
  assert.equal(activity().querySelector(".trace-rail"), null);
  assert.equal(activity().querySelector(".step-summary")?.textContent, "Thought · Ran 1 command");
  assert.equal(flow().querySelector(".conversation-steps"), null);
  assert.equal(reads.length, 0);
  await click(action());
  assert.equal(activity().querySelectorAll(".trace-node").length, 2);
  assert.equal(activity().querySelectorAll(".trace-node .reply-pulse").length, 1);
  await click(activity().querySelector('[data-kind="command"] > button')!);
  await click(activity().querySelector(".conversation-step > button")!);
  assert.doesNotMatch(activity().textContent!, /\(no output\)/);
  await act(async () => scenario.transcribe({ ...call, running: false, failed: true, head: "compile error" }));
  assert.equal(activity().querySelector(".reply-summary .step-state")?.textContent, "1 failed");
  assert.equal(activity().querySelector(".step-list .step-state")?.textContent, "Failed");
  assert.equal(action().querySelector(".step-label")!.textContent, "Thinking");
  assert.match(activity().querySelector(".step-detail")!.textContent!, /compile error/);
  await act(async () => scenario.transcribe({ kind: "subagent", stepId: "agent", text: "Review the patch" }));
  assert.match(action().textContent!, /Delegating Review the patch/);
  now += 51000;
  await act(async () => { await delay(1050); });
  assert.match(activity().textContent!, /Working for 1m 05s/);
  await click(button(activity(), "Terminal"));
  assert.deepEqual(reads, ["primary/m1 session:demo"]);
  assert.equal(activity().querySelector(".terminal-preview")?.textContent, "Raw screen");
  await click(button(activity(), "Terminal"));
  assert.equal(activity().querySelector(".terminal-preview"), null);
  await act(async () => scenario.transcribe({ reply: "Test complete", replyDurationMs: 65000 }));
  assert.equal(flow().querySelectorAll(".reply-progress").length, 0);
  assert.equal(flow().querySelectorAll(".trace-rail").length, 0);
  assert.match(flow().querySelector(".conversation-steps")!.textContent!, /Worked for 1m 05s/);
  await act(async () => scenario.transcribe({ kind: "subagentResult", stepId: "agent",
    head: "Late review", truncated: false, omittedBytes: 0 }));
  assert.equal(flow().querySelectorAll(".reply-progress").length, 0);
  await act(async () => scenario.update({ conversationState: { kind: "ready" }, replyStartedAt: null }));
  assert.equal(flow().querySelector(".reply-progress"), null);
  assert.match(flow().querySelector(".conversation-steps")?.textContent ?? "", /1 failed/);
});

test("Activity maps tool actions, targets and icons including legacy names and compaction without a terminal", async t => {
  const { scenario, flow } = await open(t);
  await act(async () => {
    scenario.transcribe({ user: "/compact" });
    scenario.update({ conversationState: { kind: "replying" }, managerTerminal: null });
  });
  const progress = () => flow().querySelector(".reply-progress")!;
  assert.match(progress().textContent!, /Compacting context\.\.\./);
  assert.equal(progress().querySelector(".reply-terminal"), null);
  const icons = new Set<string | null>();
  const cases = [
    ["read", "src/one.ts", "Reading"], ["edit", "src/two.ts", "Editing"], ["search", "config", "Searching for"],
    ["command", "cargo test", "Running"], ["web", "https://example.org", "Browsing"], ["subagent", "Review", "Delegating"],
    ["plan", "tasks", "Planning"], ["mcp", "Lookup", "Calling"], ["other", "tool", "Using"],
  ] as const;
  for (const [toolKind, target, verb] of cases) {
    await act(async () => scenario.transcribe({ kind: "command", stepId: toolKind, toolKind, command: target, target,
      running: true, head: "", truncated: false, omittedBytes: 0 }));
    assert.equal(progress().querySelector(".reply-action .step-label")!.textContent, verb + " " + target);
    icons.add(progress().querySelector(".reply-action .step-icon path")!.getAttribute("d"));
  }
  assert.equal(icons.size, cases.length);
  await act(async () => scenario.transcribe({ kind: "command", stepId: "legacy", command: "Read src/legacy.ts",
    running: true, head: "", truncated: false, omittedBytes: 0 }));
  assert.equal(progress().querySelector(".reply-action .step-label")!.textContent, "Reading src/legacy.ts");
});

test("Reply trace preserves the permission card and one duration across updates in a turn", () => {
  const createdAt = "2026-12-09T00:00:10Z";
  const row = (id: string, content: ConversationEntry["content"]): ConversationEntry =>
    ({ turnId: "first", id, sessionId: "s", createdAt, content });
  const permission = row("permission", { kind: "prompt", promptKind: "permission", text: "Allow edit?", options: [],
    action: { kind: "openTerminal", terminal: { machineId: "local", hcTerminalId: "m" } } });
  const updates = [row("a", { kind: "progress", stepId: "a", text: "Before" }),
    row("b", { kind: "progress", stepId: "b", text: "After" })];
  const history = [row("user", { kind: "user", text: "Check" }), updates[0], permission, updates[1]];
  const live = conversationFlow(history, true, createdAt);
  assert.deepEqual(live.steps.map(group => group[0]), updates.map(entry => entry.content));
  assert.deepEqual(live.items.map(item => item.key), ["user", "permission"]);
  const reply = { ...row("answer", { kind: "manager", text: "Done", options: [] }), replyDurationMs: 6000 };
  const done = conversationFlow([...history, reply], true, createdAt);
  assert.equal(done.answered, true);
  assert.deepEqual(done.items.map(item => "steps" in item ? [item.durationMs, item.steps.map(group => group[0].stepId)] : item.entry.id),
    ["user", "permission", [6000, ["a", "b"]], "answer"]);
  assert.equal(flowItems([updates[0], permission, { ...reply, turnId: "second" }])
    .some(item => "steps" in item && item.durationMs != null), false);
});

test("Reply trace stays on the responding turn across independent cards", () => {
  const start = "2026-12-09T00:00:10Z";
  const entry = (turnId: string, id: string, content: ConversationEntry["content"]): ConversationEntry =>
    ({ turnId, id, sessionId: "s", createdAt: start, content });
  const call = { kind: "command" as const, stepId: "r", command: "ls", head: "", running: true, truncated: false, omittedBytes: 0 };
  for (const card of [{ kind: "forwarded", text: "Status" }, { kind: "worktreeStarted", worktreeId: "w" }] as const) {
    const history = [entry("a", "user", { kind: "user", text: "Check" }),
      entry("a", "update", { kind: "progress", stepId: "note", text: "Checking" }), entry("a", "run", call),
      entry("b", "card", card)];
    const live = conversationFlow(history, true, start);
    assert.deepEqual(live.steps.map(step => step[0].stepId), ["note", "r"], card.kind);
    assert.ok(live.items.some(item => "entry" in item && item.entry.id === "card"));
    history.push(entry("a", "result", { ...call, running: false, head: "file" }));
    assert.equal(conversationFlow(history, true, start).steps.length, 2);
    history.push({ ...entry("a", "reply", { kind: "manager", text: "Done", options: [] }), replyDurationMs: 8000 });
    const settled = conversationFlow(history, true, start);
    assert.ok(settled.answered, card.kind);
    assert.equal(settled.steps.length, 0);
    assert.deepEqual(settled.items.flatMap(item => "steps" in item ? [item.durationMs] : []), [8000]);
  }
});

test("Reply trace preserves interleaved legacy Claude blocks with the same record ID", () => {
  const parts: ConversationEntry["content"][] = [
    { kind: "progress", stepId: "record", text: "A" },
    { kind: "subagent", stepId: "agent", text: "Review" },
    { kind: "progress", stepId: "record", text: "B" },
  ];
  const items = flowItems(parts.map((content, i) =>
    ({ sessionId: "s", turnId: "turn", id: String(i), createdAt: "2026-12-09T00:00:10Z", content })));
  assert.deepEqual(items.flatMap(item => "steps" in item ? item.steps.map(step => step[0]) : []), parts);
});

test("Reply trace shows the full subagent path next to its expanded report", async t => {
  const { scenario, flow, click } = await open(t);
  const path = "/root/" + "investigation/".repeat(20) + "feedback";
  await act(async () => scenario.transcribe({ user: "Verify" },
    { kind: "subagent", stepId: "review", text: path },
    { kind: "subagentResult", stepId: "review", head: "All clear", truncated: false, omittedBytes: 0 },
    { reply: "Done", replyDurationMs: 8000 }));
  await click(flow().querySelector(".conversation-steps > button")!);
  await click(flow().querySelector('[data-kind="subagent"] > button')!);
  assert.equal(flow().querySelector(".step-detail p")?.textContent, path);
  assert.equal(flow().querySelector(".step-detail pre")?.textContent, "All clear");
});

test("A late result on the latest page cannot take over the active turn while its original step is missing", () => {
  const { latest, older, replyStartedAt } = replyingHistory();
  for (const start of [undefined, replyStartedAt]) {
    const first = conversationFlow(latest, true, start);
    assert.deepEqual(first.steps, [[latest[99].content]]);
    assert.ok(first.items.every(item => "entry" in item));
    const full = conversationFlow([...older, ...latest], true, start);
    assert.deepEqual(full.steps, first.steps);
    assert.deepEqual(full.items.filter(item => "steps" in item), [
      { key: "delegate", steps: [[older[1].content, latest[50].content]] },
    ]);
  }
  const compact = { ...latest[0], content: { kind: "user" as const, text: "/compact" } };
  assert.ok(conversationFlow([compact, latest[50]], true).compacting);
});

test("A command completed from before the reply cannot claim the latest page's running steps", () => {
  const { latest, older, replyStartedAt } = replyingHistory();
  const finished = { ...latest[50], content: { kind: "command" as const, stepId: "previous", command: "ls",
    running: false, startedAt: older[0].createdAt, head: "file", truncated: false, omittedBytes: 0 } };
  const notice = { ...latest[0], id: "notice", turnId: "notice", content: { kind: "forwarded" as const, text: "Status" } };
  for (const cards of [[], [notice]]) {
    const flow = conversationFlow([latest[0], finished, ...cards, latest[99]], true, replyStartedAt);
    assert.deepEqual(flow.steps, [[latest[99].content]]);
    assert.deepEqual(flow.items.flatMap(item => "steps" in item ? item.steps : []), [[finished.content]]);
  }
});

test("Late results keep their original position and new replies clear prior steps and compaction state", () => {
  const entry = (turnId: string, createdAt: string, content: ConversationEntry["content"]): ConversationEntry =>
    ({ turnId, id: turnId + createdAt, sessionId: "s", createdAt, content });
  const before = "2026-12-09T00:00:00Z", start = "2026-12-09T00:00:10Z", after = "2026-12-09T00:00:20Z";
  const command = { kind: "command" as const, stepId: "r", command: "ls", head: "", running: true, truncated: false, omittedBytes: 0 };
  const history = [entry("old", before, command), entry("new", start, { kind: "user", text: "/compact now" }),
    entry("old", after, { ...command, running: false, head: "file" })];
  const compact = conversationFlow(history, true, start);
  assert.equal(compact.compacting, true);
  assert.equal(compact.steps.length, 0);
  assert.equal(compact.items.filter(item => "steps" in item).length, 1);
  assert.equal(conversationFlow([entry("pending", before, { kind: "user", text: "/compact" })], true, start).compacting, true);
  const ended = conversationFlow([...history, entry("new", after, { kind: "divider", reason: "compaction" })], true, start);
  assert.equal(ended.compacting, false);
  assert.equal(conversationFlow([entry("old", before, command)], true, start).steps.length, 0);
});

test("a starting Manager queues pasted attachments, preserves failed messages and allows recovery", async t => {
  const { scenario, container, control, session, until } = await open(t);
  const attachment = { id: "a1", name: "note.txt", kind: "file" as const, mimeType: "text/plain", sizeBytes: 3, remotePath: "/note.txt" };
  control.handle("conversation.beginAttachment", () => ({ attachmentId: attachment.id, chunkSize: 512 }));
  control.handle("conversation.appendAttachment", () => ({ receivedBytes: 3 }));
  control.handle("conversation.finishAttachment", () => attachment);
  control.handle("conversation.send", ({ text }) => {
    scenario.update({ queuedMessages: [{ id: "q1", text, attachments: [attachment], createdAt: "2026-12-07T01:00:00Z" }] });
    return null;
  });
  await act(async () => {
    control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "cliProfile", value: {
      id: "cli-profile:dev", config: { name: "Codex", cli: "codex", model: "gpt-5.4", flags: [] },
    } } } });
    scenario.update(startingManager);
  });
  const text = container.querySelector("textarea")!;
  const sidebar = () => container.querySelector('.tree-task-row [aria-label="Starting Manager..."]');
  assert.equal(container.querySelector(".manager-status")?.textContent, "Starting Manager...", "Identify a Manager starting without a terminal.");
  assert.ok(sidebar(), "Show the same starting state on the task in the sidebar.");
  assert.equal(text.disabled, false);
  assert.equal(button(container, "Manager model").disabled, true);
  assert.equal(button(container, "Switch CLI Profile for Manager").disabled, true);
  assert.doesNotMatch(container.querySelector(".composer-queue-hint")?.textContent ?? "", /steer/);
  await act(async () => {
    editMessage(session.id, "Review");
    const file = new page.File(["abc"], attachment.name, { type: attachment.mimeType });
    text.dispatchEvent(Object.assign(new page.Event("paste", { bubbles: true, cancelable: true }), {
      clipboardData: { items: [{ kind: "file", getAsFile: () => file }] },
    }) as unknown as Event);
  });
  await until(() => unsentMessages.getState()[session.id]?.attachments[0]?.status === "ready");
  await act(async () => text.dispatchEvent(new page.KeyboardEvent("keydown", { bubbles: true, key: "Enter", ctrlKey: true }) as unknown as Event));
  assert.equal(control.requests.some(item => item.method === "conversation.send"), false, "Keep steer disabled until the Manager is ready.");
  await press(container, "Queue message");
  assert.deepEqual(control.requests.filter(item => item.method === "conversation.send").map(item => item.params.input),
    [{ sessionId: session.id, mode: "queue", text: "Review", attachmentIds: [attachment.id] }]);
  assert.equal(container.querySelector(".queue-preview")?.textContent, "Review");
  assert.equal(button(container, "Send now").disabled, true);
  assert.equal(button(container.querySelector(".queue-actions")!, "Edit").disabled, false);
  await act(async () => scenario.update({ queuePaused: true, managerState: { kind: "known", activity: {
    kind: "blocked", reason: "error", message: "Launch failed", actions: ["relaunch"],
  } } }));
  assert.equal(sidebar(), null);
  assert.ok(container.querySelector(".queue-paused"));
  assert.equal(container.querySelector(".queue-preview")?.textContent, "Review");
  assert.equal(text.disabled, true);
  await press(container, "Relaunch Manager");
  assert.equal(container.querySelector(".manager-status"), null);
  assert.equal(button(container, "Manager model").disabled, false);
  assert.equal(text.disabled, false);
  assert.equal(button(container, "Send now").disabled, false);
});

test("Relaunch Manager restores chat after CLI exit", async t => {
  const { scenario, control, client, container, session, until, chat, buttons, click } = await open(t);
  const relaunch = () => buttons().find(button => button.textContent === "Relaunch Manager");
  const box = () => container.querySelector("textarea")!;
  await until(() => !!relaunch(), () => scenario.update({ managerState: { kind: "known", activity: { kind: "blocked", reason: "error",
    message: "User exited CLI", actions: ["relaunch"], quotaExhausted: null } } }));
  assert.equal(chat().lastElementChild!.textContent, "Relaunch Manager");
  await click(relaunch()!);
  await until(() => !relaunch());
  assert.deepEqual(control.requests.filter(request => request.method === "session.relaunch").map(request => request.params.input), [{ id: session.id }]);
  assert.ok(!container.querySelector(".manager-status"), "Hide the idle status after Manager relaunches");
  assert.equal(box().disabled, false);
  await act(() => client.call("conversation.send", { sessionId: session.id, text: "Continue" }));
  assert.deepEqual(control.managerInput, [{ terminal: "primary/m2", text: "Continue" }]);

  await until(() => !!container.querySelector(".manager-status")?.textContent?.includes("Permission"), () => scenario.update({ managerState: { kind: "known",
    activity: { kind: "blocked", reason: "permission", message: "", actions: ["openTerminal"], quotaExhausted: null } } }));
  assert.equal(relaunch(), undefined);
  await until(() => !container.querySelector("textarea"), () => scenario.update({ phase: "archived", managerState: { kind: "known",
    activity: { kind: "blocked", reason: "error", message: "User exited CLI", actions: ["relaunch"], quotaExhausted: null } } }));
  assert.equal(relaunch(), undefined);
});

test("Resume conversation calls session.resume after Manager termination", async t => {
  const { scenario, control, container, session, until, buttons, click } = await open(t);
  const resume = () => buttons().find(button => button.textContent === "Resume conversation");
  await until(() => !!resume(), () => scenario.update({ managerTerminal: null, conversationState: { kind: "stopped" },
    managerState: { kind: "known", activity: { kind: "blocked", reason: "error", message: "Manager stopped", actions: ["resume"], quotaExhausted: null } } }));
  assert.equal(container.querySelector(".manager-status")!.textContent, "Manager stopped");
  control.handle("session.resume", () => session);
  await click(resume()!);
  assert.deepEqual(control.requests.filter(request => request.method === "session.resume").map(request => request.params.input), [{ id: session.id }]);
});

test("the workspace interrupts its replying session without sending a user message", async t => {
  const { scenario, control, container, session, click } = await open(t);
  control.handle("conversation.interrupt", () => null);
  await act(async () => scenario.update({ conversationState: { kind: "replying" } }));
  await click(container.querySelector('[aria-label="Stop generation"]')!);
  assert.deepEqual(control.requests.filter(r => r.method === "conversation.interrupt").map(r => r.params.input), [{ sessionId: session.id }]);
  assert.equal(control.requests.some(r => r.method === "conversation.send"), false);
  assert.equal(container.querySelector<HTMLButtonElement>(".composer-send")?.disabled, true);
});

test("a live quota notice opens this Session's current Manager terminal and clears with its snapshot", async t => {
  const { container, scenario, manager, flow, click, until } = await open(t);
  const notice = () => container.querySelector('[aria-label="Usage limit"]');
  await act(async () => scenario.update({
    quotaLimit: { message: "Usage limit reached.", window: "five_hour" },
    managerTerminal: { machineId: "machine:primary", hcTerminalId: "primary/current" },
  }));
  const openTerminal = [...notice()!.querySelectorAll("button")].find(button => button.textContent === "Open terminal")!;
  await click(openTerminal);
  await until(() => manager.attached.length === 1);
  assert.deepEqual(manager.attached, [managerAt("primary/current")]);
  assert.ok(flow().querySelector('[aria-label="Manager terminal"]'));
  await act(async () => scenario.update({ quotaLimit: null }));
  assert.equal(notice(), null);
});
