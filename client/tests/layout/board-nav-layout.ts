import assert from "node:assert/strict";
import { join } from "node:path";
import type { Page } from "playwright-core";
import {
  RESIZE_KEY_STEP,
  RIGHT_SPLIT_DEFAULT_RATIO,
  RIGHT_SPLIT_RATIO_KEY,
  SIDEBAR_DEFAULT_WIDTH,
  SIDEBAR_WIDTH_KEY,
} from "../../src/pane-resize";
import { creationScenario } from "../board-creation";
import { sessionScenario } from "../session-scenario";
import { pane } from "../terminal-scenario";
import { checkSidebarFooter, checkUiBaseline, eachWindow, taskMenuItem } from "./browser";
import { addProfile, checkWorkspaceShowcase, showcaseScenario } from "./workspace-showcase";

async function dragSeparator(page: Page, label: string, deltaX: number) {
  const sep = page.getByRole("separator", { name: label, exact: true });
  const box = await sep.boundingBox();
  assert.ok(box, `Separator ${label} must be visible`);
  const startX = box.x + box.width / 2;
  const startY = box.y + box.height / 2;
  await page.mouse.move(startX, startY);
  await page.mouse.down();
  await page.mouse.move(startX + deltaX, startY, { steps: 6 });
  await page.mouse.up();
}

async function check(page: Page, size: string, out: string) {
  await page.locator(".chat-exec-card").waitFor();
  assert.equal(await page.locator(".stage-split").getAttribute("data-active-view"), "chat");
  const team = page.getByRole("button", { name: /^Toggle .* team$/ });
  assert.equal(await team.getAttribute("aria-expanded"), "false");
  await team.click();
  assert.equal(await page.locator(".tree-node.active").count(), 0);
  assert.equal(await page.locator(".tree-task-row.active").count(), 1);
  await checkSidebarFooter(page);
  assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth + 1), "Chat view overflows horizontally");

  await page.locator(".chat-exec-card-main").click();
  await page.locator(".board-stage").waitFor();
  assert.equal(await page.locator(".stage-split").getAttribute("data-active-view"), "board");
  assert.equal(await page.locator(".tree-task-row.active").count(), 1);
  assert.equal(await page.locator(".tree-node.active").count(), 0);
  await page.getByRole("button", { name: /Implement board navigation and three-column shell/ }).waitFor();

  const layoutNoSplit = await page.locator(".board-stage").evaluate(stage => {
    const cols = Array.from(stage.querySelectorAll(".board-col"), el => el.getBoundingClientRect());
    return {
      stageWidth: stage.getBoundingClientRect().width,
      cols: cols.map(c => ({ left: c.left, right: c.right, top: c.top, bottom: c.bottom, width: c.width })),
      overflowX: document.documentElement.scrollWidth > window.innerWidth + 1,
    };
  });
  assert.equal(layoutNoSplit.overflowX, false, "Board view overflows horizontally");
  assert.equal(layoutNoSplit.cols.length, 2);
  if (layoutNoSplit.stageWidth >= 680) {
    assert.ok(Math.abs(layoutNoSplit.cols[0].top - layoutNoSplit.cols[1].top) <= 2, "Expected side-by-side board columns >= 680px");
  } else {
    assert.ok(layoutNoSplit.cols[1].top >= layoutNoSplit.cols[0].bottom - 2, "Expected stacked board columns < 680px");
  }
  await page.screenshot({ path: join(out, "board-nav-board-" + size + ".png") });

  const initialSidebar = (await page.locator("aside.sidebar").boundingBox())!.width;
  assert.ok(Math.abs(initialSidebar - SIDEBAR_DEFAULT_WIDTH) <= 2, `Expected default sidebar width ~${SIDEBAR_DEFAULT_WIDTH}, got ${initialSidebar}`);

  await dragSeparator(page, "Resize sidebar", 64);
  const widenedSidebar = (await page.locator("aside.sidebar").boundingBox())!.width;
  assert.ok(widenedSidebar > initialSidebar + 20, `Expected sidebar to widen after drag (${initialSidebar} -> ${widenedSidebar})`);
  const savedLeft = await page.evaluate(key => {
    const match = Object.keys(localStorage).find(item => item === key || item.endsWith("." + key));
    return match ? localStorage.getItem(match) : null;
  }, SIDEBAR_WIDTH_KEY);
  assert.ok(Number(savedLeft) > SIDEBAR_DEFAULT_WIDTH, "Sidebar width not persisted to localStorage");

  const leftSep = page.getByRole("separator", { name: "Resize sidebar", exact: true });
  await leftSep.focus();
  await page.keyboard.press("ArrowLeft");
  const steppedSidebar = (await page.locator("aside.sidebar").boundingBox())!.width;
  assert.ok(steppedSidebar < widenedSidebar, "ArrowLeft did not shrink sidebar");

  await leftSep.dblclick();
  const resetSidebar = (await page.locator("aside.sidebar").boundingBox())!.width;
  assert.ok(Math.abs(resetSidebar - SIDEBAR_DEFAULT_WIDTH) <= 2, `Double-click did not reset sidebar width (${resetSidebar})`);

  await page.getByRole("button", { name: /Implement board navigation and three-column shell/ }).click();
  const browserSplit = page.locator("section.browser-split");
  await browserSplit.waitFor();
  assert.equal(await page.locator(".stage-split").getAttribute("data-active-view"), "board");
  await page.locator(".board-item").getByRole("button", { name: "PR #42", exact: true }).click();
  assert.match(await browserSplit.getByRole("textbox", { name: "Address" }).inputValue(), /pull\/42/);

  const splitMetrics = await page.evaluate(() => {
    const stage = document.querySelector(".board-stage")!;
    const cols = Array.from(stage.querySelectorAll(".board-col"), el => el.getBoundingClientRect());
    const topbar = document.querySelector(".topbar")!;
    const header = topbar.getBoundingClientRect();
    const actions = topbar.querySelector(".topbar-right")!.getBoundingClientRect();
    return {
      stageWidth: stage.getBoundingClientRect().width,
      cols: cols.map(c => ({ top: c.top, bottom: c.bottom })),
      overflowX: document.documentElement.scrollWidth > window.innerWidth + 1,
      topbarFits: actions.width > 0 && actions.height > 0 && actions.left >= header.left && actions.right <= header.right + 1,
    };
  });
  assert.equal(splitMetrics.overflowX, false, "Split view overflows horizontally");
  assert.equal(splitMetrics.topbarFits, true, "Topbar actions overflow viewport when right split is open");
  if (splitMetrics.stageWidth < 680) {
    assert.ok(splitMetrics.cols[1].top >= splitMetrics.cols[0].bottom - 2, "Expected board columns to stack when right split narrows center < 680px");
  }
  await page.screenshot({ path: join(out, "board-nav-split-" + size + ".png") });

  const host = page.locator(".browser-viewport-host");
  assert.equal(await host.getAttribute("data-native-hidden"), "false");
  assert.equal(await host.getAttribute("data-overlay-count"), "0");
  await page.getByRole("button", { name: "New task in Troupe", exact: true }).click();
  await page.getByRole("dialog", { name: /New task/ }).waitFor();
  assert.equal(await host.getAttribute("data-native-hidden"), "true");
  assert.ok(Number(await host.getAttribute("data-overlay-count")) >= 1);
  await page.keyboard.press("Escape");
  await page.getByRole("dialog", { name: /New task/ }).waitFor({ state: "detached" });
  assert.equal(await host.getAttribute("data-native-hidden"), "false");
  assert.equal(await host.getAttribute("data-overlay-count"), "0");

  const rightSep = page.getByRole("separator", { name: "Resize right panel", exact: true });
  const rightSidebar = page.locator(".right-sidebar");
  const rightWidth = async () => (await rightSidebar.boundingBox())!.width;
  const min = Number(await rightSep.getAttribute("aria-valuemin"));
  const fixedWithLeftSidebar = Number(await rightSep.getAttribute("aria-valuemax")) === min;
  if (fixedWithLeftSidebar) {
    assert.equal(await rightWidth(), 320, "Keep the Browser usable in a narrow window");
    await page.getByRole("button", { name: "Hide sidebar", exact: true }).click();
  }
  const max = Number(await rightSep.getAttribute("aria-valuemax"));
  assert.ok(max > min, "Allow resizing the right panel after the left sidebar releases its space");
  const distance = Math.min(24, max - min);
  await rightSep.press("Home");
  await dragSeparator(page, "Resize right panel", -distance);
  assert.equal(await rightWidth(), min + distance);
  await dragSeparator(page, "Resize right panel", distance);
  assert.equal(await rightWidth(), min);
  await rightSep.press("ArrowLeft");
  const adjusted = Math.min(min + RESIZE_KEY_STEP, max);
  assert.equal(await rightWidth(), adjusted);
  const stage = (await page.locator(".session-main-column").boundingBox())!.width + adjusted;
  const savedRatio = () => page.evaluate(key => Number(localStorage.getItem("troupe.control.default." + key)), RIGHT_SPLIT_RATIO_KEY);
  assert.equal(await savedRatio(), Number((adjusted / stage).toFixed(4)), "Store the ratio of the two measured columns");
  await rightSep.dblclick();
  assert.equal(await savedRatio(), RIGHT_SPLIT_DEFAULT_RATIO);
  assert.equal(await rightWidth(), Math.max(min, Math.min(max, Math.round(stage * RIGHT_SPLIT_DEFAULT_RATIO))));
  if (fixedWithLeftSidebar) await page.getByRole("button", { name: "Show sidebar", exact: true }).click();

  await page.getByRole("tablist", { name: "Right sidebar tabs" }).getByRole("tab", { name: "Roles", exact: true }).click();
  await page.locator("section.right-split:not(.browser-split)").waitFor();
  assert.equal(await page.locator(".stage-split").getAttribute("data-active-view"), "board");

  await page.getByRole("button", { name: "Hide right sidebar", exact: true }).click();
  await page.locator("section.right-split").waitFor({ state: "detached" });

  await page.getByRole("button", { name: "Open Manager conversation", exact: true }).click();
  assert.equal(await page.locator(".stage-split").getAttribute("data-active-view"), "chat");
  assert.equal(await page.locator(".tree-task-row.active").count(), 1);

  console.log(size + " passed board navigation, resizers, <680px stacking, Terminal/Browser switching, and overlay guard");
}

function runningScenario() {
  const scenario = sessionScenario();
  scenario.start();
  const role = (id: string, name: string, hcTerminalId: string) => ({
    ...pane(id, name, hcTerminalId),
    role: { roleId: "role:rd", agent: name },
  });
  scenario.arrange(
    [role("pane:rd1", "rd1", "primary/t1"), role("pane:rd2", "rd2", "primary/t2")],
    {
      kind: "split",
      direction: "horizontal",
      ratio: 0.5,
      first: { kind: "leaf", paneId: "pane:rd1" },
      second: { kind: "leaf", paneId: "pane:rd2" },
    },
  );
  scenario.control.setBoard("session:demo", {
    rev: "3",
    summary: {
      latestKind: "dispatched",
      latestTitle: "Implement board navigation and split resizers",
      doneCount: 1,
      totalCount: 2,
      fromActor: "Manager",
      activeActor: "rd1",
      action: "dispatch",
      itemLabel: "ENG-106",
      packetLabel: "spec",
    },
    items: [
      {
        sessionId: "session:demo",
        itemId: "ENG-106",
        position: 1,
        title: "Implement board navigation and three-column shell",
        state: "inProgress",
        version: 1,
        links: [
          { provider: "linear", externalId: "ENG-106", label: "ENG-106", url: "https://linear.app/workspace/issue/ENG-106", kind: "ticket" },
          { provider: "github", externalId: "#42", label: "PR #42", url: "https://github.com/acme/app/pull/42", kind: "pr" },
        ],
        meta: { description: "ChatExecCard, six entries, and resizable three-column shell." },
        createdAt: "2026-12-08T10:00:00Z",
        updatedAt: "2026-12-08T10:05:00Z",
      },
      {
        sessionId: "session:demo",
        itemId: "ENG-105",
        position: 2,
        title: "Contract and storage layer",
        state: "done",
        version: 1,
        links: [],
        meta: {},
        createdAt: "2026-12-08T09:00:00Z",
        updatedAt: "2026-12-08T09:30:00Z",
      },
    ],
    events: [
      {
        sessionId: "session:demo",
        rev: "1",
        recordedAt: "2026-12-08T10:00:00Z",
        kind: "worktreeStarted",
        title: "Worktree feature started",
        inputs: [],
        outputs: [],
      },
      {
        sessionId: "session:demo",
        rev: "2",
        recordedAt: "2026-12-08T10:01:00Z",
        kind: "itemCreated",
        itemId: "ENG-106",
        title: "Registered ENG-106",
        inputs: [],
        outputs: [],
      },
      {
        sessionId: "session:demo",
        rev: "3",
        recordedAt: "2026-12-08T10:02:00Z",
        kind: "dispatched",
        itemId: "ENG-106",
        from: "Manager",
        to: "rd1",
        packet: "spec",
        title: "Implement board navigation and split resizers",
        inputs: [{ kind: "ticket", label: "ENG-106", value: "https://linear.app/workspace/issue/ENG-106", source: "linear", available: true }],
        outputs: [],
      },
    ],
  });
  return scenario;
}

async function checkTopbarExtremes(page: Page) {
  const projectName = "sample-project-demo";
  await page.setViewportSize({ width: 1440, height: 900 });
  const projectDialog = page.getByRole("dialog", { name: "Create Project & Team" });
  await projectDialog.locator("#project-folder-input").fill("/fixtures/" + projectName);
  await projectDialog.getByRole("button", { name: "Create & Start Chat" }).click();
  const header = page.locator("header.session-topbar");
  async function createTask(name: string) {
    await page.getByRole("button", { name: "New task in " + projectName }).click();
    const dialog = page.getByRole("dialog", { name: /^New task for / });
    await dialog.getByLabel("Task name").fill(name);
    await dialog.getByRole("button", { name: "Create task", exact: true }).click();
    await header.getByText(name, { exact: true }).waitFor();
  }
  await createTask("ENG-111");
  const wide = await header.getByRole("button", { name: projectName }).evaluate(el => ({
    clientWidth: el.clientWidth, scrollWidth: el.scrollWidth,
  }));
  console.log(`1440x900 Project ${projectName} / ENG-111: clientWidth=${wide.clientWidth}px, scrollWidth=${wide.scrollWidth}px`);

  await createTask("Verify compact workspace navigation with both sidebars open");
  await page.setViewportSize({ width: 800, height: 600 });
  await header.getByRole("button", { name: "Show right sidebar" }).click();
  await page.locator(".right-sidebar").waitFor();
  await page.locator(".closure-strip[data-state=draft]").waitFor();
  await (await taskMenuItem(page, "Open Manager terminal")).click();
  await header.getByText("Manager only", { exact: true }).waitFor();
  assert.equal(await header.getByRole("group", { name: "Session view" }).count(), 0);
  const narrow = await header.evaluate(el => {
    const crumb = el.querySelector(".topbar-crumb")!.getBoundingClientRect();
    const task = el.querySelector(".topbar-task")!.getBoundingClientRect();
    const badge = el.querySelector(".topbar-right > .badge")!.getBoundingClientRect();
    return {
      width: el.getBoundingClientRect().width, taskWidth: task.width, badgeWidth: badge.width,
      overlapX: Math.max(0, Math.min(crumb.right, badge.right) - Math.max(crumb.left, badge.left)),
      overlapY: Math.max(0, Math.min(crumb.bottom, badge.bottom) - Math.max(crumb.top, badge.top)),
    };
  });
  console.log(`800x600 pure Chat with right split: topbar=${narrow.width}px, task=${narrow.taskWidth}px, Manager only=${narrow.badgeWidth}px, breadcrumb/badge overlap=${narrow.overlapX}x${narrow.overlapY}px`);
  const errors: string[] = [];
  if (wide.clientWidth <= 0 || wide.scrollWidth > wide.clientWidth)
    errors.push("Give the breadcrumb the full available track so the long Project name fits beside ENG-111.");
  if (narrow.width > 330 || narrow.taskWidth <= 0 || narrow.badgeWidth <= 0 || (narrow.overlapX > 0 && narrow.overlapY > 0))
    errors.push("Reserve the width of the Manager only badge in the narrow topbar and keep the task title beside it.");
  assert.deepEqual(errors, []);
}

async function checkCreation(page: Page, size: string) {
  const chat = page.locator('.stage-split[data-active-view="chat"]');
  const split = page.locator("section.right-split");
  const dialog = page.getByRole("dialog", { name: "Create Project & Team" });

  await dialog.locator("#project-folder-input").fill("/fixtures/solo");
  await dialog.getByRole("button", { name: "Create & Start Chat" }).click();
  await chat.waitFor();
  const solo = page.locator(".tree-task-row.active", { hasText: "Main thread" });
  await solo.click();
  assert.equal(await page.getByRole("group", { name: "Session view" }).count(), 0, "Pure Manager conversations have no Board switch");
  assert.equal(await chat.count(), 1);
  assert.equal(await split.count(), 0);

  await page.getByRole("button", { name: "New project", exact: true }).click();
  await dialog.locator("#project-folder-input").fill("/fixtures/team");
  await dialog.getByRole("switch", { name: "Configure a team for this project" }).click();
  await dialog.getByRole("button", { name: "Create & Start Chat" }).click();
  await dialog.waitFor({ state: "detached" });
  await page.locator(".sidebar-task:has(.tree-task-row.active) .tree-node", { hasText: "Manager" }).waitFor();
  assert.equal(await chat.count(), 1);
  assert.equal(await split.count(), 0);

  await page.getByRole("button", { name: "New task in team", exact: true }).click();
  await page.getByLabel("Task name").fill("Review launch");
  await page.getByRole("button", { name: "Create task", exact: true }).click();
  const task = page.locator(".tree-task-row.active", { hasText: "Review launch" });
  await task.waitFor();
  assert.equal(await chat.count(), 1);
  assert.equal(await page.locator(".tree-node.active", { hasText: "Manager" }).count(), 0);
  assert.equal(await task.getAttribute("aria-current"), "true");
  await task.click({ button: "right" });
  const menu = page.getByRole("menuitem");
  assert.equal(await menu.first().innerText(), "Open conversation");
  assert.equal(await menu.nth(1).innerText(), "Open task board");
  await menu.nth(1).click();
  await page.locator(".board-stage").waitFor();
  await task.click({ button: "right" });
  await page.getByRole("menuitem", { name: "Open conversation" }).click();
  await chat.waitFor();
  console.log(size + " passed Onboarding, pure Manager, New Project, New Task and tree context routes");
}

async function checkSplitRatio(page: Page) {
  const resize = async (width: number) => {
    await page.setViewportSize({ width, height: 800 });
    await page.evaluate(() => new Promise<void>(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve()))));
  };
  async function checkWidths(expected: number[]) {
    const widths = await page.evaluate(() => [".sidebar", ".split-resizer-left", ".session-main-column", ".split-resizer-right", ".right-sidebar"]
      .map(selector => document.querySelector(selector)?.getBoundingClientRect().width ?? 0));
    assert.deepEqual(widths, expected, "Size both columns and their separators from the available window width");
    assert.equal(widths.reduce((sum, width) => sum + width, 0), page.viewportSize()!.width);
    console.log("Measured left / divider / center / divider / right: " + widths.join(" / "));
  }

  await resize(1282);
  await page.getByRole("button", { name: "Show right sidebar", exact: true }).click();
  const separator = page.getByRole("separator", { name: "Resize right panel" });
  await checkWidths([292, 6, 567, 6, 411]);
  await dragSeparator(page, "Resize right panel", -400);
  await checkWidths([292, 6, 441, 6, 537]);
  await separator.dblclick();
  await checkWidths([292, 6, 567, 6, 411]);

  await dragSeparator(page, "Resize right panel", -78);
  await checkWidths([292, 6, 489, 6, 489]);
  await resize(1600);
  await checkWidths([292, 6, 648, 6, 648]);
  await resize(1200);
  await checkWidths([292, 6, 448, 6, 448]);
  await page.getByRole("button", { name: "Hide sidebar", exact: true }).click();
  await checkWidths([0, 0, 597, 6, 597]);
  await page.getByRole("button", { name: "Show sidebar", exact: true }).click();
  await checkWidths([292, 6, 448, 6, 448]);
  await dragSeparator(page, "Resize sidebar", -32);
  await checkWidths([260, 6, 464, 6, 464]);
  await separator.dblclick();
  await resize(1440);
  await checkWidths([260, 6, 677, 6, 491]);
  await resize(1920);
  await checkWidths([260, 6, 956, 6, 692]);
  await resize(1280);
  await checkWidths([260, 6, 585, 6, 423]);
  console.log("1282x800 passed the default and maximum split, legacy pixel preference isolation and proportional resizing");
}

async function checkClosure(page: Page, size: string, out: string, task: ReturnType<typeof sessionScenario>) {
  const strip = page.locator(".closure-strip");
  const topbar = page.locator(".session-topbar");
  const button = (name: string) => strip.getByRole("button", { name, exact: true });
  const shot = async (state: string, scene = state) => {
    await page.locator('.closure-strip[data-state="' + state + '"]').waitFor();
    assert.equal(await topbar.locator(".badge, .btn-primary").count(), 0);
    const failures = await strip.evaluate(el => {
      const issues: string[] = [];
      const box = el.getBoundingClientRect();
      const elements = [el, ...el.querySelectorAll("button, select, .closure-actions, .closure-facts, .btn-primary > span, .closure-pr span, .closure-role span"),
        ...document.querySelectorAll(".session-topbar, .chat-exec-card, .chat-exec-card-main")];
      for (const item of elements) {
        const rect = item.getBoundingClientRect();
        if (!rect.width) continue;
        if (item.scrollWidth > item.clientWidth + 1) {
          if (item.matches(".closure-pr span, .closure-role span")) {
            const kind = item.closest(".closure-pr") ? "PR" : "Role";
            issues.push(kind + " pill truncated inside closure strip; fold secondary detail earlier in @container chat");
          } else issues.push(item.className + " overflows");
        }
        if (el.contains(item) && (rect.left < box.left || rect.right > box.right || rect.top < box.top || rect.bottom > box.bottom))
          issues.push(item.className + " outside status row");
      }
      if (box.height > 44) issues.push("status row wrapped");
      return issues;
    });
    assert.equal(failures.length, 0, size + " " + scene + " " + failures.join(", "));
    await checkUiBaseline(page, size + " closure " + scene);
    await page.screenshot({ path: join(out, "closure-" + scene + "-" + size + ".png"), animations: "disabled" });
  };
  if (size === "800x600") {
    await page.getByRole("separator", { name: "Resize sidebar", exact: true }).press("Home");
    assert.equal((await page.locator(".sidebar").boundingBox())!.width, 200);
  }
  await shot("draft");
  await topbar.getByRole("button", { name: "Show right sidebar" }).click();
  await page.locator(".right-sidebar").waitFor();
  await shot("draft", "draft-split");
  await page.getByRole("button", { name: "Hide right sidebar" }).click();
  task.transcribe({ user: "Check the implementation and delivery status." });
  task.start();
  task.transcribe({ kind: "manager", options: [], text: "The team is checking the task navigation and keyboard shortcuts." });
  const closed = { branch: "old", prUrl: "https://github.com/team/repo/pull/341", state: "closed" } as const;
  const deliveries = [closed, { branch: "api", prUrl: "https://github.com/team/repo/pull/353", state: "merged" },
    { branch: "client", prUrl: "https://github.com/team/repo/pull/355", state: "open" }] as const;
  task.updateWorktree({ deliveryBranches: [...deliveries] });
  const rd = { ...pane("pane:rd", "rd", "primary/t1"), role: { roleId: "role:rd", agent: "rd" } };
  const setRole = (kind: "working" | "blocked" | "done") => task.arrange([{ ...rd, state: { kind: "known",
    activity: kind === "blocked" ? { kind, message: "Confirm the change", actions: ["openTerminal"], reason: "question" } : { kind } } }],
    { kind: "leaf", paneId: rd.id });
  setRole("working");
  await button("PR #355 open").waitFor();
  await strip.locator(".closure-role").waitFor();
  await shot("working");
  await button("PR #355 open").click();
  await page.locator(".browser-split").waitFor();
  await shot("working", "browser");
  if (await button("Task details").isVisible()) {
    await button("Task details").click();
    const menu = page.getByRole("menu", { name: "Task details" });
    await menu.getByRole("menuitem", { name: "PR #341 closed" }).waitFor();
    await checkUiBaseline(page, size + " compact details");
    await page.keyboard.press("Escape");
  }
  setRole("blocked");
  await button("Jump to RD frontend").click();
  await page.getByRole("region", { name: "Pane rd", exact: true }).waitFor();
  await shot("blocked", "terminal");
  await page.getByRole("button", { name: "Hide right sidebar" }).click();
  await shot("blocked");
  setRole("done");
  task.update({ managerState: { kind: "known", activity: { kind: "blocked", message: "Approve delivery?", reason: "question", actions: [] } } });
  await button("Reply to Manager").click();
  await page.locator("[data-manager-input]:focus").waitFor();
  await shot("blocked", "manager");
  task.update({ managerState: { kind: "known", activity: { kind: "idle" } } });
  task.updateWorktree({ activity: { kind: "idle" }, deliveryBranches: [closed] });
  await shot("idle");
  task.updateWorktree({ activity: { kind: "done" }, deliveryBranches: [deliveries[1]] });
  task.update({ phase: "delivered" });
  await button("Archive").waitFor();
  await shot("done");
  await button("Open task board").click();
  await page.locator(".board-stage").waitFor();
  assert.equal(await strip.count(), 0);
  await topbar.getByRole("button", { name: "Archive", exact: true }).waitFor();
  await checkUiBaseline(page, size + " closure Board");
  await page.screenshot({ path: join(out, "closure-board-" + size + ".png"), animations: "disabled" });
  await page.keyboard.press("Control+Backslash");
  await button("Archive").waitFor();
  await page.keyboard.press("Control+Backslash");
  await page.locator(".board-stage").waitFor();
  await page.locator(".tree-task-row.active").click();
  await button("Archive").waitFor();
  console.log(size + " passed task closure states, PR and Role splits, Chat and Board navigation");
}

async function main() {
  let task: ReturnType<typeof sessionScenario>;
  await eachWindow(() => {
    task = sessionScenario();
    addProfile(task, { machine: "design-studio-very-long-remote-machine-name", model: "long-model-name-for-frontend-layout-verification" });
    task.update({ name: "Verify task navigation and delivery status for the desktop application across all Machines" });
    task.control.setBoard("session:demo", { rev: "1", summary: { doneCount: 3, totalCount: 5, latestTitle: "Verify navigation" },
      events: [{ sessionId: "session:demo", rev: "1", kind: "worktreeStarted", title: "Worktree started",
        recordedAt: "2026-12-08T10:00:00Z", inputs: [], outputs: [] }], items: [] });
    return task.control;
  }, (page, size, out) => checkClosure(page, size, out, task));
  const sizes = ["800x600", "1320x840"];
  await eachWindow(creationScenario, checkTopbarExtremes, undefined, ["1440x900"]);
  await eachWindow(() => runningScenario().control, check, undefined, sizes);
  await eachWindow(() => showcaseScenario(runningScenario()), checkWorkspaceShowcase, async page => {
    await page.addInitScript(() => {
      Object.assign(window, { windowChrome: { platform: "darwin", isFullScreen: async () => false, onFullScreenChange: () => () => {} } });
    });
  }, ["800x600", "1280x800", "1440x900"], 2);
  await eachWindow(creationScenario, checkCreation, undefined, sizes);
  await eachWindow(() => runningScenario().control, checkSplitRatio, async page => {
    await page.addInitScript(() => {
      localStorage.setItem("troupe.control.default.troupe.layout.sidebarWidth", "292");
      localStorage.setItem("troupe.control.default.troupe.layout.rightSplitWidth", "704");
    });
  }, ["1282x800"]);
}

main().catch(error => { console.error(error); process.exitCode = 1; });
