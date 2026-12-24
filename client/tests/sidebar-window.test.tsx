import "./dom";
import assert from "node:assert/strict";
import test, { beforeEach, type TestContext } from "node:test";
import { act } from "react";
import type { ImportLink } from "../src/generated/contract";
import type { WindowChrome } from "../src/window-chrome";
import { createBrowserFixture } from "./browser-fixture";
import { FakeControl } from "./fake-control";
import { sessionScenario } from "./session-scenario";
import { pane } from "./terminal-scenario";
import { button, openWorkspace, press } from "./workspace-dom";

const collapsedKey = "troupe.sidebarCollapsed";
const modalRemedy = "Check open modal overlays before toggling the sidebar so a dialog keeps its shortcut and the sidebar stays in place.";
const storageRemedy = "Catch sidebar preference read and write errors so the workspace can open and toggle its sidebar in memory.";
beforeEach(() => window.localStorage.clear());

function windowChrome(platform: string, fullScreen = false) {
  const changes = new Set<(state: boolean) => void>();
  const bridge: WindowChrome = {
    platform, isFullScreen: async () => fullScreen,
    onFullScreenChange(listener) {
      changes.add(listener);
      return () => changes.delete(listener);
    },
  };
  return { bridge, resize(state: boolean) {
    fullScreen = state;
    return act(async () => { for (const listener of changes) listener(state); });
  } };
}

function draft() {
  const task = sessionScenario();
  task.update({ name: "Release review" });
  return task;
}

function required(view: Element, selector: string) {
  const found = view.querySelector<HTMLElement>(selector);
  assert.ok(found, `Expected the workspace to contain ${selector}`);
  return found;
}

function assertExpanded(view: Element) {
  const sidebar = required(view, "aside.sidebar");
  assert.equal(sidebar.hidden, false);
  const bar = required(sidebar, "div.sidebar-window-bar:first-child");
  assert.equal(bar.children.length, 2, "Keep only the toggle and the control plane or Back to app in the title bar");
  assert.equal(bar.firstElementChild, button(sidebar, "Hide sidebar"));
  assert.equal(sidebar.querySelector(".sidebar-brand"), null);
  assert.equal(sidebar.querySelector(".brand-mark"), null);
  assert.ok(!sidebar.querySelector("header.sidebar-head"), "Omit the reminder row when there are no actions");
  if (sidebar.getAttribute("aria-label") === "Settings navigation") {
    assert.equal(bar.children[1], button(bar, "Back to app"));
    assert.ok(bar.nextElementSibling?.matches(".sidebar-search-wrap"));
  } else {
    assert.ok(bar.children[1]?.matches('[aria-label="Control plane connection"]'));
    assert.ok(bar.nextElementSibling?.matches(".sidebar-workspace-split"));
  }
  assert.equal(view.querySelector('[aria-label="Show sidebar"]'), null);
}

function assertShowInTopbar(view: Element) {
  const topbar = required(view, ".main .topbar");
  assert.equal(required(topbar, ".topbar-left").firstElementChild, button(view, "Show sidebar"));
  assert.equal(topbar.querySelector(".sidebar-brand"), null);
  assert.equal(view.querySelector(".main-window-bar"), null);
}

function assertControlsBefore(view: Element, content: string) {
  const bar = required(view, ".main > .main-window-bar:first-child");
  assert.equal(bar.children.length, 1);
  assert.equal(bar.firstElementChild, button(view, "Show sidebar"));
  assert.ok(bar.nextElementSibling?.matches(content), `Expected ${content} below the window controls`);
}

function assertNoticeBelowTopbar(view: Element, selector: string) {
  assertShowInTopbar(view);
  const session = required(view, ".session-detail");
  required(session, ":scope > .topbar");
  required(session, `:scope > .workspace-notices > ${selector}`);
}

async function keydown(target: EventTarget, key: string, modifiers: KeyboardEventInit = {}) {
  const event = new window.KeyboardEvent("keydown", { key, bubbles: true, cancelable: true, ...modifiers });
  await act(async () => { target.dispatchEvent(event); });
  return event.defaultPrevented;
}

test("a saved collapse opens the task edge to edge and both sidebar buttons update the preference", async t => {
  window.localStorage.setItem(collapsedKey, "1");
  const { view } = await openWorkspace(t, draft().control);
  assert.ok(required(view, "aside.sidebar").hidden);
  assertShowInTopbar(view);
  await press(view, "Show sidebar");
  assertExpanded(view);
  const connection = required(view, '.sidebar-window-bar [aria-label="Control plane connection"]');
  assert.ok(connection.matches("span.conn-badge.control-status:not(.badge, .badge-green)"));
  assert.equal(required(connection, '[role="status"]').textContent, "Connected");
  required(connection, ".dot-green");
  assert.equal(window.localStorage.getItem(collapsedKey), "0");
  await press(view, "Hide sidebar");
  assert.ok(required(view, "aside.sidebar").hidden);
  assertShowInTopbar(view);
  assert.equal(window.localStorage.getItem(collapsedKey), "1");
});

test("opening the workspace reads its sidebar preference without writing it back", async t => {
  const writes: string[] = [];
  const windowStorage = {
    getItem: () => "1",
    setItem: (_key: string, value: string) => { writes.push(value); },
  };
  const { view } = await openWorkspace(t, draft().control, undefined, undefined, { windowStorage });
  assertShowInTopbar(view);
  assert.deepEqual(writes, [], "Write troupe.sidebarCollapsed only after the user toggles the sidebar.");
  await press(view, "Show sidebar");
  assert.deepEqual(writes, ["0"]);
});

for (const failure of ["SecurityError", "QuotaExceededError"]) {
  test(`sidebar preference ${failure} leaves both toggle directions available`, async t => {
    const writes: string[] = [];
    const windowStorage = {
      getItem(key: string) {
        assert.equal(key, collapsedKey);
        if (failure === "SecurityError") throw new DOMException("Storage access is disabled", failure);
        return null;
      },
      setItem(key: string, value: string) {
        assert.equal(key, collapsedKey);
        writes.push(value);
        if (failure === "QuotaExceededError") throw new DOMException("Storage is full", failure);
      },
    };
    await assert.doesNotReject(async () => {
      const { view } = await openWorkspace(t, draft().control, undefined, undefined, { windowStorage });
      assertExpanded(view);
      await press(view, "Hide sidebar");
      assertShowInTopbar(view);
      await press(view, "Show sidebar");
      assertExpanded(view);
    }, storageRemedy);
    assert.deepEqual(writes, ["1", "0"], "Attempt to persist each user toggle and skip the initial mount.");
  });
}

for (const platform of ["darwin", "linux", "win32"]) {
  test(`${platform} shows the Settings shortcut only in keyboard help and still toggles Settings`, async t => {
    const { view } = await openWorkspace(t, draft().control, undefined, undefined, { windowChrome: windowChrome(platform).bridge });
    const mac = platform === "darwin";
    const command = mac ? { metaKey: true } : { ctrlKey: true };
    const footer = required(view, ".sidebar-app-foot");
    assert.equal(required(footer, ".settings-trigger").textContent, "Settings");
    await press(footer, "Keyboard shortcuts");
    const help = required(view, "dialog[open]");
    const row = [...help.querySelectorAll(".shortcut-row")].find(item => item.querySelector("dt")?.textContent === "Open or close Settings");
    assert.equal(row?.querySelector("kbd")?.textContent, mac ? "⌘," : "Ctrl+,");
    await press(help, "Close keyboard shortcuts");

    assert.equal(await keydown(document, ",", command), true);
    const settingsFoot = required(view, 'aside[aria-label="Settings navigation"] .sidebar-foot');
    assert.equal(settingsFoot.querySelectorAll("button").length, 1);
    assert.ok(required(settingsFoot, ".settings-foot-row"));
    assert.doesNotMatch(settingsFoot.textContent ?? "", /Setup guide/);
    assert.equal(await keydown(document, ",", command), true);
    required(view, ".sidebar-app-foot .settings-trigger");
  });

  test(`${platform} respects its sidebar shortcut, editor keys, terminal input and dialogs`, async t => {
    const chrome = windowChrome(platform);
    const { view } = await openWorkspace(t, draft().control, undefined, undefined, { windowChrome: chrome.bridge });
    const mac = platform === "darwin";
    assert.equal(required(view, ".shell").classList.contains("has-traffic-lights"), mac);
    assert.equal(button(view, "Hide sidebar").title, `Hide sidebar (${mac ? "⌘" : "Ctrl+"}B)`);

    const shortcut = mac ? { metaKey: true } : { ctrlKey: true };
    const editor = required(view, ".main textarea");
    for (const modifiers of [{}, { metaKey: !mac, ctrlKey: mac },
      { ...shortcut, altKey: true, shiftKey: true }, { ctrlKey: true, metaKey: true }]) {
      assert.equal(await keydown(editor, "b", modifiers), false);
    }
    const terminal = view.appendChild(document.createElement("div"));
    terminal.className = "xterm";
    assert.equal(await keydown(terminal.appendChild(document.createElement("input")), "b", shortcut), false);
    assertExpanded(view);
    assert.equal(await keydown(editor, "b", shortcut), true);
    assertShowInTopbar(view);
    assert.equal(await keydown(editor, "b", { ...shortcut, repeat: true }), false, "Ignore repeated sidebar shortcut keydown events.");
    assertShowInTopbar(view);
    assert.equal(await keydown(document, "b", shortcut), true);
    assertExpanded(view);
  });
}

for (const platform of ["darwin", "linux"] as const) {
  test(`${platform} opens sidebar tabs directly, restores the last tab and keeps terminal keystrokes in the terminal`, async t => {
    const { bridge } = windowChrome(platform);
    const { view } = await openWorkspace(t, draft().control, undefined, undefined, { windowChrome: bridge });
    const mac = platform === "darwin";
    const command = mac ? { metaKey: true } : { ctrlKey: true };
    const toggle = { ...command, altKey: true, code: "KeyB" };
    const toggleKey = mac ? "∫" : "b";
    const editor = required(view, ".main textarea");
    const tabs = () => required(view, '[role="tablist"][aria-label="Right sidebar tabs"]');
    const selected = () => required(tabs(), '[role="tab"][aria-selected="true"]');
    const show = button(view, "Show right sidebar");
    assert.equal(show.parentElement, required(view, ".topbar-right"));
    assert.equal(show.parentElement!.lastElementChild, show);
    assert.equal(show.getAttribute("aria-expanded"), "false");
    assert.equal(show.title, `Show right sidebar (${mac ? "⌘⌥B" : "Ctrl+Alt+B"})`);
    assert.equal(await keydown(editor, toggleKey, toggle), true);
    assert.equal(selected().getAttribute("aria-label"), "Roles");
    const hide = button(view, "Hide right sidebar");
    assert.equal(hide.getAttribute("aria-expanded"), "true");
    assert.equal(hide.title, `Hide right sidebar (${mac ? "⌘⌥B" : "Ctrl+Alt+B"})`);
    assert.equal(required(view, ".right-sidebar-bar").lastElementChild, hide);
    assert.deepEqual([...tabs().querySelectorAll('[role="tab"]')].map(tab => tab.getAttribute("aria-label")),
      ["Roles", "Terminal", "Browser", "Explorer"]);
    for (const [key, tab] of [["B", "Browser"], ["T", "Terminal"], ["R", "Roles"], ["E", "Explorer"]]) {
      assert.equal(await keydown(document, key, { ...command, shiftKey: true }), true);
      assert.equal(selected().getAttribute("aria-label"), tab);
      assert.equal(selected().title, `${tab} (${mac ? "⌘⇧" : "Ctrl+Shift+"}${key})`);
    }
    assert.ok(view.querySelector('[aria-label="Explorer panel"]'));
    assert.equal(await keydown(editor, toggleKey, toggle), true);
    assert.equal(view.querySelector(".right-sidebar"), null);
    assert.equal(await keydown(editor, toggleKey, toggle), true);
    assert.equal(selected().getAttribute("aria-label"), "Explorer");
    await press(view, "Hide right sidebar");

    const terminal = view.appendChild(document.createElement("div"));
    terminal.className = "xterm";
    const input = terminal.appendChild(document.createElement("textarea"));
    input.focus();
    assert.equal(await keydown(input, toggleKey, toggle), false);
    assert.equal(await keydown(input, "E", { ...command, shiftKey: true }), false);
    assert.equal(view.querySelector(".right-sidebar"), null);
    input.blur();
    assert.equal(await keydown(editor, "E", { ...command, shiftKey: true }), true);
    assert.equal(selected().getAttribute("aria-label"), "Explorer");
    assertExpanded(view);
  });
}

for (const platform of ["darwin", "linux", "win32"]) {
  test(platform + " opens both workspace dialogs outside terminals, rejects nested shortcuts, and restores focus", async t => {
    const { view } = await openWorkspace(t, draft().control, undefined, undefined, { windowChrome: windowChrome(platform).bridge });
    const command = platform === "darwin" ? { metaKey: true } : { ctrlKey: true };
    const wrong = platform === "darwin" ? { ctrlKey: true } : { metaKey: true };
    const terminal = view.appendChild(document.createElement("div"));
    terminal.className = "xterm";
    const editor = required(view, "textarea[data-manager-input]");
    for (const [key, label] of [["k", "Command palette"], ["/", "Keyboard shortcuts"]]) {
      assert.equal(await keydown(terminal, key, command), false);
      assert.equal(await keydown(editor, key, wrong), false);
      assert.equal(await keydown(editor, key, { ...command, isComposing: true }), false);
      assert.equal(await keydown(editor, key, { ...command, keyCode: 229 }), false);
      assert.equal(view.querySelector("dialog[open]"), null);
      editor.focus();
      assert.equal(await keydown(editor, key, command), true);
      const modal = required(view, "dialog[open]");
      assert.ok(modal.getAttribute("aria-label") === label || modal.querySelector("h2")?.textContent === label);
      assert.ok(modal.contains(document.activeElement));
      assert.equal(await keydown(document.body, key === "/" ? "k" : "/", command), false);
      assert.equal(view.querySelectorAll("dialog[open]").length, 1);
      await keydown(document.activeElement!, "Escape");
      assert.equal(view.querySelector("dialog[open]"), null);
      assert.equal(document.activeElement, editor);
    }
  });
}

test("palette actions reach their workspace destinations and preserve native dialog focus", async t => {
  const { view } = await openWorkspace(t, draft().control, undefined, undefined, { windowChrome: windowChrome("linux").bridge });
  async function choose(group: string, name: string) {
    assert.ok(await keydown(document, "k", { ctrlKey: true }));
    const palette = required(view, 'dialog[aria-label="Command palette"]');
    const items = palette.querySelectorAll<HTMLElement>(`[role="group"][aria-label="${group}"] [role="option"]`);
    const option = [...items].find(item => item.querySelector(".palette-option-name")?.textContent === name);
    assert.ok(option, "Expected a palette result for " + name);
    await act(async () => option.click());
    assert.equal(view.querySelector('dialog[aria-label="Command palette"]'), null);
  }
  await choose("Quick actions", "Toggle right sidebar");
  required(view, ".right-sidebar");
  await choose("Quick actions", "Toggle left sidebar");
  assert.ok(required(view, "aside.sidebar").hidden);
  await choose("Quick actions", "New task");
  required(view, 'dialog[aria-label^="New task"]');
  await keydown(document.activeElement!, "Escape");
  await choose("Quick actions", "New Project");
  required(view, 'dialog[aria-label="Create Project & Team"]');
  await keydown(document.activeElement!, "Escape");
  await choose("Quick actions", "Keyboard shortcuts");
  assert.ok(required(view, "dialog[open]").contains(document.activeElement));
  await keydown(document.activeElement!, "Escape");
  await choose("Quick actions", "Settings");
  required(view, '[aria-label="Settings: Overview"]');
  await choose("Projects", "Troupe");
  required(view, ".project-home");
  await choose("Sessions / Tasks", "Release review");
  required(view, 'section[aria-label="Session Release review"]');
});

async function openBrowserWorkspace(t: TestContext) {
  const browser = createBrowserFixture({ existingUrl: "https://example.org/review" });
  const previous = window.troupe;
  Object.assign(window, { troupe: { browser: browser.bridge } });
  t.after(() => { Object.assign(window, { troupe: previous }); });
  const { view } = await openWorkspace(t, draft().control, undefined, undefined, { windowChrome: windowChrome("linux").bridge });
  const openBrowser = () => keydown(document.body, "B", { ctrlKey: true, shiftKey: true });
  await openBrowser();
  assert.ok(view.querySelector('[aria-label="Browser panel"]'));
  return { browser, view, openBrowser };
}

test("Browser guest quick search and shortcut help open in the host and respect the current dialog", async t => {
  const { browser, view } = await openBrowserWorkspace(t);
  await act(async () => browser.rightSidebarShortcut("palette"));
  const palette = required(view, 'dialog[aria-label="Command palette"]');
  assert.ok(palette.contains(document.activeElement));
  await act(async () => browser.rightSidebarShortcut("shortcuts"));
  assert.equal(view.querySelector("dialog[open]"), palette);
  await keydown(document.activeElement!, "Escape");
  await act(async () => browser.rightSidebarShortcut("shortcuts"));
  assert.equal(required(view, "dialog[open] h2").textContent, "Keyboard shortcuts");
});

test("a Browser guest shortcut uses its action when the host remembers xterm focus", async t => {
  const { browser, view, openBrowser } = await openBrowserWorkspace(t);
  const terminal = view.appendChild(document.createElement("div"));
  terminal.className = "xterm";
  const input = terminal.appendChild(document.createElement("textarea"));
  const keys = t.mock.fn();
  input.addEventListener("keydown", keys);
  for (const action of ["roles", "explorer", "terminal", "toggle"] as const) {
    await openBrowser();
    input.focus();
    assert.equal(document.activeElement, input);
    await act(async () => browser.rightSidebarShortcut(action));
    if (action === "toggle") assert.equal(view.querySelector(".right-sidebar"), null);
    else {
      const tab = required(view, '[aria-label="Right sidebar tabs"] [aria-selected="true"]');
      assert.equal(tab.getAttribute("aria-label")?.toLowerCase(), action);
    }
  }
  assert.equal(keys.mock.callCount(), 0, "Forward guest actions directly without replaying input into the terminal.");
});

test("the first right sidebar toggle selects the live shell in a shell-only Worktree", async t => {
  const task = draft();
  task.start();
  const { frozenTeam } = task.updateWorktree({});
  task.updateWorktree({ frozenTeam: { ...frozenTeam, team: { ...frozenTeam.team,
    config: { ...frozenTeam.team.config, roles: [] } }, roles: [] }, addedRoles: [] });
  const shell = pane("pane:shell", "shell", "primary/shell");
  task.arrange([shell], { kind: "leaf", paneId: shell.id });
  const { view } = await openWorkspace(t, task.control);
  await press(view, "Show right sidebar");
  assert.equal(button(required(view, '[aria-label="Right sidebar tabs"]'), "Roles").getAttribute("aria-selected"), "true");
  assert.ok(view.querySelector('[aria-label="Pane shell"]'));
});

test("arrow keys wrap across right sidebar tabs and keep the newly selected tab focused", async t => {
  const { view } = await openWorkspace(t, draft().control);
  await press(view, "Show right sidebar");
  const tabs = required(view, '[role="tablist"][aria-label="Right sidebar tabs"]');
  button(tabs, "Roles").focus();
  for (const [key, name] of [["ArrowLeft", "Explorer"], ["ArrowRight", "Roles"], ["ArrowRight", "Terminal"], ["ArrowRight", "Browser"]]) {
    await keydown(document.activeElement!, key);
    const next = button(tabs, name);
    assert.equal(next.getAttribute("aria-selected"), "true");
    assert.equal(document.activeElement, next);
    assert.equal([...tabs.querySelectorAll<HTMLButtonElement>('[role="tab"]')].filter(tab => tab.tabIndex === 0).length, 1);
    assert.equal(next.tabIndex, 0);
  }
});

for (const platform of ["darwin", "linux"]) {
  for (const modal of ["Onboarding", "New task", "Native dialog"]) {
    test(`${platform} leaves the sidebar alone while ${modal} is open, even when the key lands on the body`, async t => {
      const { bridge } = windowChrome(platform);
      const { view } = await openWorkspace(t, draft().control, undefined, undefined, { windowChrome: bridge });
      let control: HTMLElement;
      if (modal === "Onboarding") {
        await press(view, /Setup guide/);
        control = required(view, "dialog.ob-dialog[open] button");
      } else if (modal === "New task") {
        await press(view, "New task in Troupe");
        control = required(view, "#new-task-name");
      } else {
        const dialog = view.appendChild(document.createElement("dialog"));
        dialog.showModal();
        control = dialog.appendChild(document.createElement("input"));
      }
      control.focus();
      for (const target of [control, document.body]) {
        if (target === document.body) control.blur();
        assert.equal(document.activeElement, target);
        const command = platform === "darwin" ? { metaKey: true } : { ctrlKey: true };
        assert.equal(await keydown(target, "b", command), false, modalRemedy);
        assert.equal(await keydown(target, "b", { ...command, altKey: true }), false, modalRemedy);
        assert.equal(await keydown(target, "E", { ...command, shiftKey: true }), false, modalRemedy);
        assert.equal(view.querySelector(".right-sidebar"), null);
        assert.equal(required(view, "aside.sidebar").hidden, false, modalRemedy);
      }
    });
  }
}

test("every visible modal blocks both sidebar shortcuts and guest actions before focus enters it", async t => {
  const { view, browser } = await openBrowserWorkspace(t);
  const browserTab = button(required(view, '[aria-label="Right sidebar tabs"]'), "Browser");
  for (const kind of ["dialog", "modal-backdrop", "ob-overlay", "aria-modal"]) {
    const blocker = document.body.appendChild(document.createElement(kind === "dialog" ? "dialog" : "div"));
    try {
      if (kind === "dialog") (blocker as HTMLDialogElement).showModal();
      else if (kind === "aria-modal") {
        blocker.setAttribute("role", "dialog");
        blocker.setAttribute("aria-modal", "true");
      } else blocker.className = kind;
      assert.equal(await keydown(document.body, "b", { ctrlKey: true }), false, modalRemedy);
      assert.equal(await keydown(document.body, "b", { ctrlKey: true, altKey: true }), false, modalRemedy);
      assert.equal(await keydown(document.body, "E", { ctrlKey: true, shiftKey: true }), false, modalRemedy);
      await act(async () => browser.rightSidebarShortcut("explorer"));
      assert.equal(browserTab.getAttribute("aria-selected"), "true", `Keep Browser selected while ${kind} is open.`);
      await act(async () => browser.rightSidebarShortcut("toggle"));
      assert.ok(required(view, ".right-sidebar").contains(browserTab));
      assertExpanded(view);
    } finally {
      blocker.remove();
    }
  }
  await act(async () => browser.rightSidebarShortcut("explorer"));
  assert.ok(view.querySelector('[aria-label="Explorer panel"]'));
});

test("both sidebar shortcuts remain available with Role configuration open", async t => {
  const task = draft();
  const { view } = await openWorkspace(t, task.control, undefined, undefined, { windowChrome: windowChrome("linux").bridge });
  await press(view, "Show right sidebar");
  await press(view, "Role config");
  const overlayButton = () => required(required(document.body, '[aria-label="Role configuration"]'), "button");
  assert.ok(Number(required(view, ".shell").dataset.overlayCount) > 0);
  assert.equal(await keydown(overlayButton(), "b", { ctrlKey: true }), true);
  assertShowInTopbar(view);
  const wasOpen = Boolean(view.querySelector(".right-sidebar"));
  assert.equal(await keydown(overlayButton(), "b", { ctrlKey: true, altKey: true }), true);
  assert.equal(Boolean(view.querySelector(".right-sidebar")), !wasOpen);
  if (wasOpen) await press(view, "Show right sidebar");
  assert.equal(await keydown(overlayButton(), "E", { ctrlKey: true, shiftKey: true }), true);
  assert.ok(view.querySelector('[aria-label="Explorer panel"]'));
});

test("macOS full screen releases and restores traffic-light space on the active window bar", async t => {
  const chrome = windowChrome("darwin", true);
  const { view } = await openWorkspace(t, draft().control, undefined, undefined, { windowChrome: chrome.bridge });
  const hasLights = () => required(view, ".shell").classList.contains("has-traffic-lights");
  assert.equal(hasLights(), false);
  await chrome.resize(false);
  assert.equal(hasLights(), true);
  await press(view, "Hide sidebar");
  assertShowInTopbar(view);
  await chrome.resize(true);
  assert.equal(hasLights(), false);
  await chrome.resize(false);
  assert.equal(hasLights(), true);
  assertShowInTopbar(view);
});

test("each Settings section keeps the sidebar toggle in the top row", async t => {
  const { view } = await openWorkspace(t, draft().control);
  await press(view, /Settings/);
  for (const [navLabel, heading] of [
    ["Overview", "Overview"],
    ["Machines & Models", "Machines & Models"],
    ["Control Plane", "Control Plane & Updates"],
    ["Roles", "Roles"],
    ["Plugins", "Plugins"],
    ["Skills", "Skills"],
    ["Appearance", "Appearance"],
    ["Browser", "Browser"],
  ]) {
    await press(required(view, '[aria-label="Settings sections"]'), new RegExp(navLabel));
    assertExpanded(view);
    await press(view, "Hide sidebar");
    assertShowInTopbar(view);
    assert.equal(required(view, ".main > .topbar:first-child strong").textContent, heading);
    await press(view, "Show sidebar");
  }
  await press(view, /Back to app/);
  assert.ok(view.querySelector('[aria-label="App sidebar"]'));
});

test("a waiting task keeps the reminder pill in sidebar-head across sidebar collapse without Catch-up", async t => {
  const task = draft();
  task.update({ managerState: { kind: "known", activity: {
    kind: "blocked", reason: "question", message: "Pick a branch", actions: [],
  } } });
  const { view } = await openWorkspace(t, task.control);
  const reminders = () => required(view, ".sidebar-window-bar + header.sidebar-head");
  assert.ok(!view.querySelector(".catch-up"), "Catch-up bar must not render");
  button(reminders(), "1 waiting");
  assert.equal(reminders().querySelectorAll("button").length, 1);
  await press(view, "Hide sidebar");
  assertShowInTopbar(view);
  assert.ok(!view.querySelector(".catch-up"), "Catch-up bar must not render when sidebar is collapsed");
  await press(view, "Show sidebar");
  const header = reminders();
  required(view, '.sidebar-window-bar > [aria-label="Control plane connection"]');
  assert.equal(header.querySelector(".conn-badge"), null);
  assert.equal(header.querySelectorAll("button").length, 1);
  button(header, "1 waiting");
});

test("clearing the last waiting task removes sidebar-head without replacing the connection status", async t => {
  const task = draft();
  task.start();
  task.update({ phase: "delivered" });
  task.updateWorktree({ activity: { kind: "done" } });
  const { view } = await openWorkspace(t, task.control);
  assertExpanded(view);
  assert.ok(!view.querySelector(".catch-up"), "Catch-up bar must not render");
  const status = required(view, ".sidebar-window-bar .conn-badge");
  await act(async () => {
    task.update({ managerState: { kind: "known", activity: {
      kind: "blocked", reason: "question", message: "Pick a branch", actions: [],
    } } });
  });
  const header = required(view, ".sidebar-window-bar + header.sidebar-head");
  button(header, "1 waiting");
  assert.equal(header.querySelectorAll("button").length, 1);
  await act(async () => {
    task.update({ managerState: { kind: "known", activity: { kind: "idle" } } });
  });
  assertExpanded(view);
  assert.equal(required(view, ".sidebar-window-bar .conn-badge"), status);
});

test("import notices appear below the Session topbar while a link needs attention", async t => {
  const { control } = draft();
  const { view } = await openWorkspace(t, control);
  const setLinkStatus = (status: ImportLink["status"]) => act(async () => {
    control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: {
      resource: "role", value: { id: "role:review", config: { name: "Review", instructions: "" },
        sourceLink: { originalPath: "/team/review.md", status } },
    } } });
  });
  await press(view, "Hide sidebar");
  for (const status of ["broken", "replaced"] as const) {
    await setLinkStatus(status);
    assertNoticeBelowTopbar(view, ".import-link-notice");
    await setLinkStatus("intact");
    assertShowInTopbar(view);
  }
});

test("an import index error without link records also appears below the Session topbar", async t => {
  const { control } = draft();
  control.importLinksProblem = "Unable to read index";
  const { view } = await openWorkspace(t, control);
  await press(view, "Hide sidebar");
  assertNoticeBelowTopbar(view, ".import-link-notice");
});

test("an empty workspace can reopen its sidebar and disconnected cards sit below the window bar", async t => {
  const control = new FakeControl();
  const { view } = await openWorkspace(t, control);
  await press(view, "Set up later");
  assert.ok(view.querySelector(".main > .main-window-bar:first-child + .empty-workspace"));
  await press(view, "Hide sidebar");
  assertControlsBefore(view, ".empty-workspace");
  await press(view, "Show sidebar");
  assertExpanded(view);
  await act(async () => control.disconnect());
  assert.ok(view.querySelector(".connection-shell > .connection-window-bar:first-child + .connection-root .connection-card"));
});

test("main window Roles respects xterm and dialog focus while guest Roles still navigates", async t => {
  const { browser, view, openBrowser } = await openBrowserWorkspace(t);
  const selected = () => required(view, '.right-sidebar-bar [aria-selected="true"]').getAttribute("aria-label");
  const terminal = view.appendChild(document.createElement("div"));
  terminal.className = "xterm";
  const input = terminal.appendChild(document.createElement("textarea"));
  input.focus();
  assert.equal(await keydown(input, "T", { ctrlKey: true, shiftKey: true }), false);
  await act(async () => browser.rightSidebarShortcut("roles", "main"));
  assert.equal(selected(), "Browser");
  await act(async () => browser.rightSidebarShortcut("roles", "guest"));
  assert.equal(selected(), "Roles");
  await openBrowser();
  await act(async () => browser.rightSidebarShortcut("shortcuts"));
  assert.ok(view.querySelector("dialog[open]"));
  await act(async () => browser.rightSidebarShortcut("roles", "main"));
  assert.equal(selected(), "Browser");
  await keydown(document.activeElement!, "Escape");
  button(required(view, ".right-sidebar-bar"), "Browser").focus();
  await act(async () => browser.rightSidebarShortcut("roles", "main"));
  assert.equal(selected(), "Roles");
});
