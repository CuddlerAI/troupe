import "./dom";
import assert from "node:assert/strict";
import test from "node:test";
import { act } from "react";
import type { Pane, PaneState } from "../src/generated/contract";
import { createBrowserFixture } from "./browser-fixture";
import { answerConfirmation } from "./confirm-dialog";
import { sessionScenario } from "./session-scenario";
import { pane } from "./terminal-scenario";
import { button, openWorkspace, press } from "./workspace-dom";

const blocked: PaneState = { kind: "known", activity: { kind: "blocked", reason: "question", message: "Approve?", actions: ["openTerminal"] } };
const working: PaneState = { kind: "known", activity: { kind: "working" } };
const closed = { branch: "old", prUrl: "https://github.com/org/repo/pull/341", state: "closed" } as const;
const merged = { branch: "first", prUrl: "https://gitlab.com/org/repo/-/merge_requests/353", state: "merged" } as const;
const open = { branch: "next", prUrl: "https://github.com/org/repo/pull/355", state: "open" } as const;

function role(name: string, state: PaneState): Pane {
  return { ...pane("pane:" + name, name, "primary/" + name), role: { roleId: "role:rd", agent: name }, state };
}

function strip(view: Element, status: string) {
  const row = view.querySelector(".closure-strip");
  assert.ok(row, "Keep task status in both Chat and Board");
  assert.equal(row.querySelector(".closure-label")?.textContent, status);
  assert.equal(view.querySelector(".topbar-right > .badge, .topbar-right > .btn-primary"), null);
  return row;
}

test("The progress button opens Board before the summary arrives and returns to the composer in place", async t => {
  const scenario = sessionScenario();
  scenario.start();
  const release = scenario.control.hold("board.read");
  const { view } = await openWorkspace(t, scenario.control);
  const row = view.querySelector(".closure-strip")!;
  const progress = button(row, "0 items");
  assert.ok(progress.previousElementSibling?.matches('[role="status"]'));
  assert.equal(row.querySelectorAll(".closure-actions button").length, 0);
  await act(async () => progress.click());
  assert.ok(view.querySelector(".board-stage"));
  const back = button(row, "Back to Chat");
  assert.ok(back.previousElementSibling?.matches('[role="status"]'));
  assert.doesNotMatch(row.textContent!, /items|Board/);
  await act(async () => { release(); });
  await press(row, "Back to Chat");
  assert.ok(view.querySelector("[data-manager-input]") === document.activeElement);
  assert.ok(button(row, "0 items"));
});

test("open PR CI stays visible without 0 running or Archive in the strip and details", async t => {
  const scenario = sessionScenario();
  scenario.start();
  scenario.update({ phase: "delivered" });
  scenario.updateWorktree({ deliveryBranches: [
    { ...merged, ciStatus: "failed" }, { ...open, ciStatus: "running" },
  ] });
  const { view } = await openWorkspace(t, scenario.control);
  for (const tab of ["Chat", "Board"]) {
    if (tab === "Board") await press(view.querySelector(".topbar")!, "Board");
    const row = strip(view, "Running");
    const pr = button(row, "PR #355 · CI running");
    assert.equal(pr.textContent, "PR #355 · CI running");
    assert.equal(pr.getAttribute("data-ci"), "running");
    assert.doesNotMatch(row.textContent!, /0 running|Archive|CI failed/);
    await press(row, "Task details");
    const menu = document.querySelector('[role="menu"]')!;
    assert.match(menu.textContent!, /PR #355 · CI running/);
    assert.doesNotMatch(menu.textContent!, /0 running|CI failed/);
    await press(row, "Task details");
  }
  for (const ciStatus of ["failed", "passed"] as const) {
    await act(async () => { scenario.updateWorktree({ deliveryBranches: [{ ...open, ciStatus }] }); });
    const row = strip(view, "Delivered");
    assert.equal(button(row, "PR #355 · CI " + ciStatus).getAttribute("data-ci"), ciStatus);
    assert.ok(button(row, "Archive"));
  }
});

test("Delivered keeps one Archive in both Chat and Board, requires confirmation and yields to archive progress", async t => {
  const scenario = sessionScenario();
  scenario.start();
  scenario.update({ phase: "delivered" });
  const { view } = await openWorkspace(t, scenario.control);
  const row = strip(view, "Delivered");
  const header = view.querySelector(".topbar")!;
  await press(header, "Board");
  assert.ok(view.querySelector(".board-stage"));
  assert.ok(strip(view, "Delivered") === row, "Keep the same status row across view changes");
  assert.ok(view.querySelector(".session-main-column > .closure-strip + .stage-split"));
  const requests = () => scenario.control.requests.filter(r => r.method === "worktree.archive").map(r => r.params.input);
  await press(strip(view, "Delivered"), "Archive");
  await answerConfirmation(false);
  assert.deepEqual(requests(), []);
  await press(header, "Chat");
  await press(strip(view, "Delivered"), "Archive");
  await answerConfirmation(true);
  assert.deepEqual(requests(), [{ id: "wt:demo" }]);
  function legacy(label: string) {
    assert.equal(view.querySelector(".closure-strip"), null);
    assert.equal(header.querySelector(".badge")?.textContent, label);
  }
  legacy("Archiving");
  await act(async () => { scenario.updateWorktree({ archiveProgress: { status: "blocked", step: "preflight", reason: "Busy" } }); });
  legacy("Archive paused");
  await act(async () => {
    scenario.update({ phase: "abandoning" });
    scenario.updateWorktree({ archiveProgress: { status: "running", step: "preflight" } });
  });
  legacy("Abandoning");
  await act(async () => { scenario.archive({ outcome: "merged", files: [], prs: [], pending: [], leftovers: [], screens: [], summary: [] }); });
  legacy("Archived");
});

for (const source of ["Role", "Manager", "Worktree"]) {
  test("A blocked " + source + " takes precedence over Delivered until input is resolved", async t => {
    const scenario = sessionScenario();
    scenario.start();
    scenario.update({ phase: "delivered" });
    const { view } = await openWorkspace(t, scenario.control);
    const row = strip(view, "Delivered");
    const setBlocked = (waiting: boolean) => act(async () => {
      const state: PaneState = waiting ? blocked : { kind: "known", activity: { kind: "idle" } };
      if (source === "Role") scenario.arrange([role("rd", state)], { kind: "leaf", paneId: "pane:rd" });
      if (source === "Manager") scenario.update({ managerState: state });
      if (source === "Worktree") scenario.updateWorktree({ activity: state.activity });
    });
    await setBlocked(true);
    const hint = "Blocked Panes or Manager must take precedence over Delivered and suppress Archive";
    assert.equal(row.querySelector(".closure-label")?.textContent, "Waiting for input", hint);
    assert.doesNotMatch(row.textContent!, /Archive/, hint);
    if (source === "Role") assert.ok(button(row, "Jump to RD frontend"));
    if (source === "Manager") assert.ok(button(row, "Reply to Manager"));
    await setBlocked(false);
    assert.ok(button(strip(view, "Delivered"), "Archive"));
  });
}

test("blocked Role takes priority over Manager, opens the exact instance, then hands focus back to the composer", async t => {
  const scenario = sessionScenario();
  scenario.start();
  scenario.update({ managerState: blocked });
  const rd = role("rd2", blocked);
  scenario.arrange([role("rd1", working), rd], { kind: "split", direction: "horizontal", ratio: 0.5,
    first: { kind: "leaf", paneId: "pane:rd1" }, second: { kind: "leaf", paneId: rd.id } });
  const { view } = await openWorkspace(t, scenario.control);
  const row = strip(view, "Waiting for input");
  assert.equal(row.querySelector(".closure-role")?.textContent, "RD frontend · blocked");
  await press(row, "Jump to RD frontend");
  assert.equal(view.querySelector(".right-split")?.getAttribute("aria-label"), "Pane rd2");
  assert.equal(view.querySelector('[role="tab"][aria-selected="true"]')?.getAttribute("aria-label"), "Roles");
  await act(async () => scenario.arrange([role("rd2", working)], { kind: "leaf", paneId: rd.id }));
  const reply = button(strip(view, "Waiting for input"), "Reply to Manager");
  reply.focus();
  await act(async () => reply.click());
  assert.ok(document.activeElement === view.querySelector("[data-manager-input]"));
  await act(async () => { scenario.update({ managerTerminal: null }); });
  assert.doesNotMatch(row.textContent!, /Reply to Manager|Archive/);
});

test("Reply to Manager leaves Board and focuses the Chat composer", async t => {
  const scenario = sessionScenario();
  scenario.start();
  scenario.update({ managerState: blocked });
  const { view } = await openWorkspace(t, scenario.control);
  await press(view.querySelector(".session-view-switch")!, "Board");
  assert.ok(view.querySelector(".board-stage"));
  await press(strip(view, "Waiting for input"), "Reply to Manager");
  assert.ok(!view.querySelector(".board-stage"));
  assert.ok(view.querySelector("[data-manager-input]") === document.activeElement);
});

test("Running opens the selected PR even from another related tab, supports overflow and switching Role instances", async t => {
  const scenario = sessionScenario();
  scenario.start();
  scenario.updateWorktree({ deliveryBranches: [closed, merged, open] });
  scenario.arrange([role("rd1", { kind: "switching", from: "a", to: "b", cause: "rateLimit" }), role("rd2", working), role("rd3", working)],
    { kind: "leaf", paneId: "pane:rd1" });
  scenario.control.setBoard("session:demo", { rev: "1", summary: { doneCount: 2, totalCount: 4, latestTitle: "Running" }, items: [], events: [] });
  const browser = createBrowserFixture({});
  const previous = window.troupe;
  Object.assign(window, { troupe: { browser: browser.bridge } });
  t.after(() => { Object.assign(window, { troupe: previous }); });
  const { view } = await openWorkspace(t, scenario.control);
  const row = strip(view, "Running");
  assert.doesNotMatch(row.textContent!, /Archive/);
  assert.deepEqual([...row.querySelectorAll(".closure-pr")].map(el => el.textContent), ["PR #355 open", "PR !353 merged"]);
  assert.equal(row.querySelectorAll(".closure-role").length, 2);
  const address = () => view.querySelector<HTMLInputElement>(".browser-url-text")?.value;
  await press(row, "PR !353 merged");
  assert.equal(address(), merged.prUrl);
  assert.deepEqual(new Set(browser.snapshot().tabs.map(tab => tab.url)), new Set([merged.prUrl, open.prUrl, closed.prUrl]));
  await press(row, "PR #355 open");
  assert.equal(address(), open.prUrl);
  await press(row, "1 more PR");
  await press(document.querySelector('[role="menu"]')!, "PR #341 closed");
  assert.equal(address(), closed.prUrl);
  await press(row, "RD frontend · working");
  assert.equal(view.querySelector(".right-split")?.getAttribute("aria-label"), "Pane rd1");
  await press(row, "2/4 items");
  assert.ok(view.querySelector(".board-stage"));
  assert.doesNotMatch(row.textContent!, /items/);
  await press(row, "Back to Chat");
  assert.ok(view.querySelector("[data-manager-input]") === document.activeElement);
  assert.ok(button(row, "2/4 items"));
  assert.equal(view.querySelector(".right-split")?.getAttribute("aria-label"), "Pane rd1");
});

test("Status and Role keep their accessible names when the text is folded", async t => {
  const scenario = sessionScenario();
  scenario.start();
  scenario.arrange([role("rd2", blocked)], { kind: "leaf", paneId: "pane:rd2" });
  const { view } = await openWorkspace(t, scenario.control);
  const row = strip(view, "Waiting for input");
  assert.equal(row.querySelector(".closure-label")?.getAttribute("aria-label"), "Waiting for input");
  assert.equal(row.querySelector(".closure-role")?.getAttribute("aria-label"), "RD frontend (rd2) · blocked");
});

for (const entering of [true, false]) {
  test("Close the open facts menu when " + (entering ? "entering" : "leaving") + " blocked", async t => {
    const scenario = sessionScenario();
    scenario.start();
    scenario.updateWorktree({ deliveryBranches: [closed, merged, open] });
    scenario.update({ managerState: entering ? working : blocked });
    const { view } = await openWorkspace(t, scenario.control);
    const row = strip(view, entering ? "Running" : "Waiting for input");
    await press(row, entering ? "1 more PR" : "Task details");
    const menus = () => document.querySelectorAll('[role="menu"]').length;
    assert.equal(menus(), 1);
    await act(async () => { scenario.update({ managerState: entering ? blocked : working }); });
    assert.equal(menus(), 0, "Unmount the facts menu when the blocked breakpoint hides its trigger");
  });
}

test("An open PR menu keeps its click position on updates and closes when overflow disappears", async t => {
  const scenario = sessionScenario();
  scenario.start();
  scenario.updateWorktree({ deliveryBranches: [closed, merged, open] });
  const { view } = await openWorkspace(t, scenario.control);
  const trigger = button(view, "1 more PR");
  const reads = t.mock.method(trigger, "getBoundingClientRect");
  await act(async () => trigger.click());
  const count = reads.mock.callCount();
  await act(async () => { scenario.update({ name: "Renamed" }); });
  assert.equal(reads.mock.callCount(), count, "Capture the menu anchor at click time instead of measuring on every render");
  assert.equal(document.querySelectorAll('[role="menu"]').length, 1);
  await act(async () => { scenario.updateWorktree({ deliveryBranches: [open, merged] }); });
  assert.equal(document.querySelectorAll('[role="menu"]').length, 0, "Drop the empty overflow menu");
});

test("Palette task navigation opens Chat without unfolding the Team, but a Pane reveals it", async t => {
  const scenario = sessionScenario();
  scenario.start();
  scenario.arrange([role("rd1", working)], { kind: "leaf", paneId: "pane:rd1" });
  const { view } = await openWorkspace(t, scenario.control, undefined, "session:demo", {
    windowChrome: { platform: "darwin", isFullScreen: async () => false, onFullScreenChange: () => () => {} },
  });
  const choose = async (group: string) => {
    await act(async () => { view.dispatchEvent(new window.KeyboardEvent("keydown", { key: "k", metaKey: true, bubbles: true })); });
    const option = document.querySelector<HTMLElement>('[aria-label="' + group + '"] [role="option"]');
    assert.ok(option);
    await act(async () => option.click());
  };
  await press(view.querySelector(".session-view-switch")!, "Board");
  const expanded = () => view.querySelectorAll(".tree-team-block").length;
  assert.equal(expanded(), 0);
  await choose("Sessions / Tasks");
  assert.equal(view.querySelector(".stage-split")?.getAttribute("data-active-view"), "chat");
  assert.equal(expanded(), 0, "Keep a collapsed Team folded when selecting an ordinary task from the palette");
  await choose("Roles & Panes");
  assert.equal(expanded(), 1, "Reveal the selected Pane in its Team");
  assert.equal(view.querySelector(".right-split")?.getAttribute("aria-label"), "Pane rd1");
});

test("A delivery URL on an unknown host does not claim to be a GitHub PR", async t => {
  const scenario = sessionScenario();
  scenario.start();
  scenario.updateWorktree({ deliveryBranches: [{ ...open, prUrl: "https://forge.example.org/review/87" }] });
  const { view } = await openWorkspace(t, scenario.control);
  await press(view, "PR open");
  const browser = view.querySelector(".browser-split");
  assert.ok(browser);
  assert.doesNotMatch(browser.textContent!, /Source:/, "Leave provider empty for an unrecognized PR host");
});

test("Draft Team and Archive draft share a single strip and archive only after confirmation", async t => {
  const scenario = sessionScenario();
  scenario.update({});
  const { view } = await openWorkspace(t, scenario.control);
  const row = strip(view, "Draft");
  assert.match(row.textContent!, /No Worktree/);
  assert.equal(view.querySelectorAll(".session-main-column select").length, 1);
  const select = row.querySelector<HTMLSelectElement>('select[aria-label="Draft Team"]')!;
  await act(async () => {
    select.value = "team:other";
    select.dispatchEvent(new window.Event("change", { bubbles: true }));
  });
  assert.deepEqual(scenario.control.requests.filter(r => r.method === "session.update").map(r => r.params.input),
    [{ id: "session:demo", config: { teamId: "team:other" } }]);
  await press(row, "Archive draft");
  assert.equal(scenario.control.requests.some(r => r.method === "session.archive"), false);
  await answerConfirmation(true);
  assert.equal(scenario.control.requests.filter(r => r.method === "session.archive").length, 1);
  assert.equal(view.querySelector(".closure-strip"), null);
});

test("Idle distinguishes closed PRs from no PRs and never offers Archive", async t => {
  const scenario = sessionScenario();
  scenario.start();
  scenario.updateWorktree({ activity: { kind: "idle" }, deliveryBranches: [closed] });
  const { view } = await openWorkspace(t, scenario.control);
  const row = strip(view, "Idle · No merged PR");
  assert.ok(button(row, "PR #341 closed"));
  assert.doesNotMatch(row.textContent!, /Archive/);
  await act(async () => { scenario.updateWorktree({ deliveryBranches: [] }); });
  await press(strip(view, "Idle"), "0 running");
  assert.ok(view.querySelector(".board-stage"));
});

test("0 running on Board must not navigate back to Chat", async t => {
  const scenario = sessionScenario();
  scenario.start();
  scenario.updateWorktree({ activity: { kind: "idle" }, deliveryBranches: [open] });
  const { view } = await openWorkspace(t, scenario.control);
  const row = strip(view, "Idle");
  const details = async () => {
    await press(row, "Task details");
    const menu = document.querySelector('[role="menu"][aria-label="Task details"]');
    assert.ok(menu);
    assert.ok(button(menu, "PR #355 open"));
    return menu;
  };
  await press(await details(), "0 running");
  assert.ok(view.querySelector(".board-stage"));
  const hint = "0 running on Board must not navigate back to Chat";
  const fact = [...row.querySelectorAll<HTMLElement>(".closure-fact")].find(el => el.textContent === "0 running");
  assert.ok(fact, hint);
  await act(async () => fact.click());
  assert.ok(view.querySelector(".board-stage"), hint);
  assert.ok(fact.matches("span:not([role]):not([tabindex])"), hint);
  assert.doesNotMatch((await details()).textContent!, /0 running/, hint);
  await act(async () => { scenario.updateWorktree({ deliveryBranches: [] }); });
  assert.ok(!row.querySelector(".closure-details"), "Hide the empty Task details menu on Board");
  await press(row, "Back to Chat");
  assert.ok(button(row, "0 running"));
});

function boardFromManagerTerminal(view: Element) {
  const hint = "Board view must keep .closure-strip visible and hide topbar status even when Manager terminal is opened or in terminalFallback";
  assert.ok(view.querySelector(".board-stage"));
  const row = view.querySelector(".session-main-column > .closure-strip");
  assert.ok(row, hint);
  assert.equal(view.querySelectorAll(".session-topbar .badge, .session-topbar .btn-primary").length, 0, hint);
  return row;
}

test("Switch to Board from the palette while the Manager terminal is open, then return to the composer", async t => {
  const scenario = sessionScenario();
  scenario.start();
  scenario.update({ phase: "delivered" });
  const { view } = await openWorkspace(t, scenario.control, undefined, "session:demo", {
    windowChrome: { platform: "darwin", isFullScreen: async () => false, onFullScreenChange: () => () => {} },
  });
  const header = view.querySelector(".session-topbar")!;
  await press(header, "Task actions");
  await press(document.querySelector('[role="menu"]')!, "Open Manager terminal");
  assert.ok(view.querySelector(".manager-terminal"));
  assert.ok(button(header, "Archive"));
  await act(async () => { view.dispatchEvent(new window.KeyboardEvent("keydown", { key: "k", metaKey: true, bubbles: true })); });
  const option = [...document.querySelectorAll<HTMLElement>('[role="option"]')].find(el => el.textContent === "Switch to Board");
  assert.ok(option);
  await act(async () => option.click());
  const row = boardFromManagerTerminal(view);
  assert.ok(button(row, "Archive"));
  await press(row, "Back to Chat");
  assert.ok(!view.querySelector(".manager-terminal"));
  assert.ok(view.querySelector("[data-manager-input]") === document.activeElement);
  strip(view, "Delivered");
});

test("A Draft in terminalFallback keeps one Team selector on Board and restores the Manager terminal on Chat", async t => {
  const scenario = sessionScenario();
  const reason = "Unreadable transcript";
  scenario.update({ conversationState: { kind: "terminalFallback", reason } });
  const { view } = await openWorkspace(t, scenario.control);
  const header = view.querySelector(".session-topbar")!;
  const checkFallback = () => {
    assert.equal(view.querySelector(".manager-terminal [role=status]")?.textContent, reason);
    assert.ok(!view.querySelector(".closure-strip"));
    assert.ok(header.querySelector(".badge"));
  };
  checkFallback();
  await press(header, "Board");
  const row = boardFromManagerTerminal(view);
  assert.ok(row.querySelector('select[aria-label="Draft Team"]'));
  assert.equal(view.querySelectorAll(".session-main-column select").length, 1);
  await press(row, "Back to Chat");
  checkFallback();
});

for (const platform of ["darwin", "linux"]) {
  test(platform + " toggles Chat and Board from the shortcut and palette, respecting modal, terminal and IME boundaries", async t => {
    const scenario = sessionScenario();
    scenario.start();
    const { view } = await openWorkspace(t, scenario.control, undefined, "session:demo", {
      windowChrome: { platform, isFullScreen: async () => false, onFullScreenChange: () => () => {} },
    });
    const mac = platform === "darwin";
    const header = view.querySelector(".topbar")!;
    const key = (init: KeyboardEventInit = {}, target: Element = view) => act(async () => {
      target.dispatchEvent(new window.KeyboardEvent("keydown", { bubbles: true, cancelable: true,
        key: "\\", metaKey: mac, ctrlKey: !mac, ...init }));
    });
    const active = () => view.querySelector(".stage-split")?.getAttribute("data-active-view");
    await key();
    assert.equal(active(), "board");
    assert.ok(button(header, "Chat").title.includes(mac ? "⌘\\" : "Ctrl+\\"));
    await key({ key: "|", code: "Backslash" });
    assert.equal(active(), "chat");
    for (const init of [{ altKey: true }, { shiftKey: true }, { repeat: true }, { isComposing: true }, { ctrlKey: mac, metaKey: !mac }]) {
      await key(init);
      assert.equal(active(), "chat");
    }
    const terminal = view.appendChild(document.createElement("div"));
    terminal.className = "xterm";
    await key({}, terminal);
    assert.equal(active(), "chat");
    for (const label of ["Switch to Board", "Switch to Chat"]) {
      await key({ key: "k" });
      const before = active();
      await key();
      assert.equal(active(), before);
      const option = [...document.querySelectorAll<HTMLElement>('[role="option"]')].find(el => el.textContent === label);
      assert.ok(option);
      await act(async () => option.click());
      assert.equal(active(), before === "chat" ? "board" : "chat");
    }
    await press(header, "Task actions");
    await press(document.querySelector('[role="menu"]')!, "Open Manager terminal");
    assert.equal(view.querySelector(".closure-strip"), null);
    assert.ok(header.querySelector(".badge"));
    await key();
    boardFromManagerTerminal(view);
    await key();
    assert.ok(!view.querySelector(".manager-terminal"));
    strip(view, "Running");
    await act(async () => { scenario.update({ phase: "executing", teamId: "missing", worktreeId: null }); });
    await key();
    assert.equal(active(), "chat");
    assert.equal(view.querySelector(".closure-strip"), null);
    assert.equal(header.querySelector(".badge")?.textContent, "Manager only");
  });
}
