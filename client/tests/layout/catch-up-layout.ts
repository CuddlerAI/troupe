import assert from "node:assert/strict";
import { join } from "node:path";
import type { Pane } from "../../src/generated/contract";
import type { Locator, Page } from "playwright-core";
import { pane } from "../terminal-scenario";
import { sessionScenario } from "../session-scenario";
import { eachWindow, insideOf, taskMenuItem } from "./browser";

async function reachable(button: Locator) {
  assert.ok(await insideOf("main")(button), button + " is outside the workspace");
  await button.click({ trial: true });
}

async function check(page: Page, size: string, out: string) {
  const bar = page.getByRole("region", { name: "Since you were away" });
  const toggle = bar.getByRole("button", { name: "Since you were away" });
  const list = page.getByRole("region", { name: "Catch-up items" });
  await toggle.waitFor();
  await page.locator("[data-manager-input]").fill("Continue");
  for (const expanded of [false, true]) {
    if (expanded) await toggle.click();
    assert.equal(await toggle.getAttribute("aria-expanded"), String(expanded));
    await reachable(toggle);
    await reachable(bar.getByRole("button", { name: "Dismiss" }));
    if (expanded) {
      assert.equal(await list.count(), 1, "Catch-up items must be accessible separately from the summary");
      assert.ok(await list.evaluate(el => el.parentElement === document.body), "Workspace overflow can clip catch-up items");
      const deliveries = list.getByRole("button", { name: /Review release .*Delivered/ });
      assert.equal(await deliveries.count(), 12);
      await deliveries.last().scrollIntoViewIfNeeded();
      await deliveries.last().click({ trial: true });
      assert.ok(await list.evaluate(el => el.scrollTop > 0), "Scroll the Catch-up list to reach the final delivery");
      assert.ok(await list.evaluate(el => [el, ...el.querySelectorAll("ul, li, button")].every(node =>
        node.scrollWidth <= node.clientWidth + 1)), "Expanded list overflowed horizontally");
    }
    assert.ok(await bar.evaluate(el => {
      const main = el.closest("main")!;
      return [el, main, document.documentElement, ...el.querySelectorAll("ul, li, button")].every(node =>
        node.scrollWidth <= node.clientWidth + 1);
    }), "Catch-up content overflowed horizontally");
    await reachable(page.getByRole("button", { name: "Task actions", exact: true }));
    const abandon = await taskMenuItem(page, "Abandon task...");
    assert.ok(await insideOf(".context-menu")(abandon), "Keep Abandon task within the menu and viewport");
    await abandon.click({ trial: true });
    await page.keyboard.press("Escape");
    await reachable(page.getByRole("button", { name: "Send", exact: true }));
    await page.screenshot({ path: join(out, "catch-up-" + (expanded ? "expanded-" : "summary-") + size + ".png") });
  }
  await toggle.click();
  const barHeight = await bar.evaluate(el => el.getBoundingClientRect().height);
  const taskHeader = page.locator("main .topbar");
  const stage = page.locator(".stage-split");
  const beforeDismiss = await stage.evaluate(el => el.getBoundingClientRect().top);
  assert.ok(await bar.evaluate(el => el.getBoundingClientRect().top) >=
    await taskHeader.evaluate(el => el.getBoundingClientRect().bottom), "Place the summary below the title bar");
  await bar.getByRole("button", { name: "Dismiss" }).click();
  assert.equal(await bar.count(), 0);
  const reopen = page.locator("aside.sidebar header").getByRole("button", { name: "Catch up", exact: true });
  assert.equal(await reopen.count(), 1, "Place the Catch up reopen button in the sidebar header");
  assert.ok(await insideOf("aside.sidebar header")(reopen), "Keep Catch up within the sidebar header");
  assert.ok(await stage.evaluate(el => el.getBoundingClientRect().top) <= beforeDismiss - barHeight + 1,
    "Dismiss must return the full summary row to the workspace");
  await reopen.click();
  assert.equal(await toggle.getAttribute("aria-expanded"), "true");
  await list.waitFor();
  const viewport = page.viewportSize()!;
  await page.setViewportSize({ ...viewport, width: viewport.width - 100 });
  await page.waitForFunction(() => {
    const head = document.querySelector("[aria-label='Since you were away'] .catch-up-head")!.getBoundingClientRect();
    const list = document.querySelector("[aria-label='Catch-up items']")!.getBoundingClientRect();
    return Math.abs(head.left - list.left) <= 1 && Math.abs(head.right - list.right) <= 1 && Math.abs(head.bottom - list.top) <= 1;
  });
  await page.keyboard.press("Escape");
  assert.equal(await toggle.getAttribute("aria-expanded"), "false");
  assert.ok(await toggle.evaluate(el => el === document.activeElement), "Escape did not return focus to the summary");
  await page.setViewportSize(viewport);
  await page.locator(".tree-task-row", { hasText: "Review deployment" }).click();
  await page.locator(".session-view-switch button[value=board]").click();
  const board = page.locator('.stage-split[data-active-view="board"]');
  const chat = page.locator('.stage-split[data-active-view="chat"]');
  const terminal = page.getByRole("region", { name: "Pane tester", exact: true });
  const waiting = page.getByRole("button", { name: "2 waiting", exact: true });
  await waiting.click();
  await terminal.waitFor();
  assert.equal(await board.count(), 1);
  await waiting.click();
  await chat.waitFor();
  assert.equal(await terminal.count(), 0);

  await page.locator(".tree-task-row", { hasText: "Review deployment" }).click();
  await page.locator(".session-view-switch button[value=board]").click();
  await toggle.click();
  await list.getByRole("button", { name: /Approve the test run/ }).click();
  await terminal.waitFor();
  assert.equal(await board.count(), 1);
  await list.getByRole("button", { name: /Which branch should we deploy/ }).click();
  await chat.waitFor();
  assert.equal(await terminal.count(), 0);
  console.log(size + " passed waiting notifications and catch-up items targeting both Role Terminal and Manager chat");
  console.log(size + " passed catch-up summary, portalled list, sidebar reopening, resize and Escape with task and composer actions accessible");
}

function catchUpScenario() {
  const scenario = sessionScenario();
  scenario.start();
  const session = scenario.update({ name: "Review deployment", managerState: { kind: "known", activity: {
    kind: "blocked", reason: "question", actions: ["openTerminal"], message: "Which branch should we deploy?",
  } } });
  const tester: Pane = { ...pane("pane:tester", "tester", "primary/t1"), role: { roleId: "role:rd", agent: "tester" },
    state: { kind: "known", activity: { kind: "blocked", reason: "question", message: "Approve the test run?", actions: ["openTerminal"] } } };
  const worktree = scenario.updateWorktree({});
  scenario.arrange([tester], { kind: "leaf", paneId: tester.id });
  for (let i = 1; i <= 12; i++) {
    const id = `session:release-${i}`;
    const worktreeId = `wt:release-${i}`;
    scenario.control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "session", value: {
      ...session, id, worktreeId, name: `Review release ${i} ` + "long-release-name".repeat(12), phase: "delivered",
      managerShortId: `release-${i}`, managerTerminal: null, managerState: { kind: "closed" }, conversationState: { kind: "stopped" },
    } } } });
    scenario.control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "worktree", value: {
      ...worktree, id: worktreeId, sessionId: id, activity: { kind: "done" },
    } } } });
  }
  return scenario.control;
}

function brokenImports(count: number) {
  const scenario = sessionScenario();
  scenario.start();
  for (let i = 1; i <= count; i++) {
    scenario.control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: {
      resource: "role", value: { id: `role:import-${i}`, config: { name: `Import ${i}`, instructions: "" },
        sourceLink: { originalPath: `/team/import-${i}.md`, status: "broken" } },
    } } });
  }
  return scenario.control;
}

async function checkBrokenImports(page: Page, size: string, count: number) {
  const wrapper = page.locator(".session-detail .workspace-notices");
  const notice = wrapper.getByRole("alert", { name: "Import link attention required" });
  await notice.waitFor();
  assert.equal(await notice.getByRole("listitem").count(), count);
  const metrics = await notice.evaluate(el => {
    const rect = el.getBoundingClientRect();
    return {
      height: rect.height,
      scrollHeight: el.scrollHeight,
      clientHeight: el.clientHeight,
      maxHeight: Math.ceil(innerHeight * 0.2) + 2,
      gap: el.closest(".workspace-notices")!.getBoundingClientRect().bottom - rect.bottom,
    };
  });
  const message = `Grid auto rows require definite notice heights such as vh. Avoid percentage max-height (${size}, ${count} broken links, ${JSON.stringify(metrics)})`;
  if (count === 1) assert.ok(metrics.scrollHeight <= metrics.clientHeight + 1, message);
  else assert.ok(metrics.height <= metrics.maxHeight, message);
  assert.ok(metrics.gap <= 2, message);
  console.log(`${size} passed import notice with ${count} broken link${count === 1 ? "" : "s"}: ${JSON.stringify(metrics)}`);
}

async function main() {
  await eachWindow(catchUpScenario, check, undefined, ["800x600", "1280x800", "1320x840", "1440x900"]);
  for (const count of [1, 10]) {
    await eachWindow(() => brokenImports(count), (page, size) => checkBrokenImports(page, size, count),
      undefined, ["800x600", "1280x800"]);
  }
}

main().catch(error => { console.error(error); process.exitCode = 1; });
