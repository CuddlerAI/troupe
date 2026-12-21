import assert from "node:assert/strict";
import { join } from "node:path";
import type { Locator, Page } from "playwright-core";
import { offlineScenario } from "../offline-scenario";
import { pane } from "../terminal-scenario";
import { eachWindow, insideOf, taskMenuItem } from "./browser";

const savedScreen = "Review complete on Laptop A\n" + "build-output-".repeat(18) + ".json";

async function fits(element: Locator, container: string) {
  assert.ok(await insideOf(container)(element), element + " is outside its container or viewport");
  assert.ok(await element.evaluate(el => {
    const rect = el.getBoundingClientRect();
    return el.contains(document.elementFromPoint(rect.left + rect.width / 2, rect.top + rect.height / 2));
  }), element + " is covered or clipped");
  assert.ok(await element.evaluate(el => [el, el.closest("main, [role=dialog], [role=menu]")!, document.documentElement]
    .every(node => node.scrollWidth <= node.clientWidth + 1)), element + " overflows horizontally");
}

async function check(page: Page, size: string, out: string) {
  const banner = page.locator(".offline-machine-banner");
  await banner.waitFor();
  await fits(banner, "main");
  const move = banner.getByRole("button", { name: "Switch reviewer to Desk B" });
  await move.scrollIntoViewIfNeeded();
  await fits(move, ".offline-machine-banner");
  await move.click({ trial: true });
  const reopen = banner.getByRole("button", { name: "Reopen writer on Desk B" });
  await reopen.click();
  await banner.getByText("I understand the risk").click();
  const confirm = banner.getByText("Confirm restart");
  await confirm.scrollIntoViewIfNeeded();
  await fits(confirm, ".offline-machine-banner");
  await banner.getByText("Cancel", { exact: true }).click();
  const leftover = banner.getByText("View leftover");
  await leftover.scrollIntoViewIfNeeded();
  await fits(leftover, ".offline-machine-banner");
  await fits(page.locator(".handoff-progress").first(), "main");
  await page.locator("[data-manager-input]").fill("Continue");
  for (const name of ["Task actions", "Send"]) {
    const button = page.getByRole("button", { name, exact: true });
    await fits(button, "main");
    await button.click({ trial: true });
  }
  const abandon = await taskMenuItem(page, "Abandon task...");
  await fits(abandon, ".context-menu");
  await abandon.click({ trial: true });
  await page.keyboard.press("Escape");
  await page.screenshot({ path: join(out, "offline-banner-" + size + ".png") });

  const tasks = page.getByRole("navigation", { name: "Projects and Tasks" });
  await tasks.getByRole("button", { name: "Toggle Code review team" }).click();
  await tasks.getByTitle(/^reviewer · /).click();
  const split = page.getByRole("region", { name: "Pane reviewer" });
  const status = split.getByText("Machine offline · Last saved terminal screen", { exact: true });
  await status.waitFor();
  await fits(status, ".right-split");
  await fits(split.getByText(savedScreen, { exact: true }), ".right-split");
  const close = page.getByRole("button", { name: "Hide right sidebar" });
  await fits(close, ".right-sidebar-bar");
  await page.screenshot({ path: join(out, "offline-screen-" + size + ".png") });
  await close.click();

  await page.locator(".tree-project-row").first().click({ button: "right" });
  await page.getByText("Edit project settings...", { exact: true }).click();
  const settings = page.getByRole("dialog", { name: "Edit project settings" });
  const commands = settings.getByLabel("Commands on Desk B", { exact: true });
  await commands.selectOption("override");
  for (const field of ["Prepare", "Cleanup"]) {
    const input = settings.getByLabel(field + " command on Desk B");
    await input.scrollIntoViewIfNeeded();
    await fits(input, "[role=dialog]");
  }
  await page.keyboard.press("Escape");

  await page.getByRole("button", { name: /^New task in / }).click();
  const dialog = page.getByRole("dialog", { name: /^New task for / });
  const warning = dialog.getByRole("status").filter({ hasText: /sleep/i });
  await warning.waitFor();
  await fits(warning, "[role=dialog]");
  for (const name of ["Cancel", "Create task"]) {
    const button = dialog.getByRole("button", { name, exact: true });
    await fits(button, "[role=dialog]");
    await button.click({ trial: true });
  }
  await page.screenshot({ path: join(out, "sleep-warning-" + size + ".png") });
  console.log(size + " passed offline banner, saved screen and sleep warning with task, composer and dialog actions accessible");
}

eachWindow(() => {
  const scenario = offlineScenario();
  scenario.publish({ resource: "cliProfile", value: { id: "desk", config: {
    name: "Desk", model: "desk", cli: "codex", machineId: scenario.target.id, flags: [] } } });
  scenario.publish({ resource: "pane", value: { ...pane("pane:writer", "writer", "primary/one"),
    role: { roleId: "role:writer", agent: "writer" }, state: { kind: "unknown", reason: "offline", lastLines: [] } } });
  scenario.update({ transferProgress: { stage: "transferChanges", sourceMachineId: scenario.source.id,
    targetMachineId: scenario.target.id, targetProfileId: "desk" } });
  scenario.updateWorktree({ wakeLeftovers: [{ id: "kept", path: "/worktrees/rd.leftover", machineId: scenario.target.id, canDelete: true }] });
  scenario.publish({ resource: "pane", value: { ...scenario.reviewer, lastScreen: savedScreen } });
  return scenario.control;
}, check).catch(error => { console.error(error); process.exitCode = 1; });
