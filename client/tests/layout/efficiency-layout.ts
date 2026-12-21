import assert from "node:assert/strict";
import { mkdirSync } from "node:fs";
import { join } from "node:path";
import type { Locator, Page } from "playwright-core";
import { sessionScenario } from "../session-scenario";
import { pane } from "../terminal-scenario";
import { eachWindow } from "./browser";
import { checkRailFooter, checkUpdates, installUpdateFixture } from "./desktop-updates";
import { showcaseScenario } from "./workspace-showcase";

function efficiencyScenario() {
  const task = sessionScenario();
  task.start();
  const control = showcaseScenario(task, { machine: "gpu-box-01-prod-01-accelerator-remote-machine", model: "gpt-5.4-codex-2026-03-05" });
  control.controlVersion = "0.1.0";
  const update = task.update({ name: "Workspace navigation", queuedMessages: [
    { id: "queue:review", text: "Verify the keyboard flow at the smallest window size.", attachments: [], createdAt: "2026-12-14T08:00:00Z" },
  ] });
  const reviewer = { ...pane("pane:review", "Reviewer", "primary/r1"), role: { roleId: "role:review", agent: "Reviewer" } };
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "pane", value: { ...reviewer, state: { kind: "known", activity: { kind: "blocked", reason: "question",
    message: "Which keyboard flow should I verify first?", actions: ["openTerminal"] } } } } } });
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "session",
    value: { ...update, name: "Release notes", phase: "archived", id: "session:release", worktreeId: null, managerTerminal: null } } } });
  return control;
}

async function assertInsideViewport(element: Locator, label: string, top = 0) {
  const box = await element.evaluate(el => {
    const { top, left, right, bottom } = el.getBoundingClientRect();
    const badge = el.querySelector(":scope > .rail-blocked")?.getBoundingClientRect();
    const rail = el.closest(".rail-scroll, .project-rail")?.getBoundingClientRect();
    const badgeFits = !badge || (rail && badge.right === right + 2 && badge.top === top - 3
      && badge.right < rail.right && badge.left > rail.left && badge.top >= rail.top && badge.bottom <= rail.bottom);
    return { top, left, right, bottom, width: el.clientWidth, content: el.scrollWidth, vw: innerWidth, vh: innerHeight,
      badgeFits, overhang: badge ? 2 : 1 };
  });
  assert.ok(box.badgeFits && box.width > 0 && box.content <= box.width + box.overhang && box.top >= top - 0.5 && box.left >= -0.5
    && box.right <= box.vw + 0.5 && box.bottom <= box.vh + 0.5, label + " must fit the available space: " + JSON.stringify(box));
}

async function check(page: Page, size: string, out: string) {
  const sidebar = page.getByRole("complementary", { name: "App sidebar" });
  const list = page.getByRole("navigation", { name: "Projects and Tasks" });
  const search = sidebar.getByRole("button", { name: "Search workspace", exact: true });
  const filter = sidebar.getByRole("searchbox", { name: "Filter projects and tasks" });
  const taskFilter = sidebar.getByRole("group", { name: "Task filter" });
  const waiting = taskFilter.getByRole("button", { name: "Wait 1", exact: true });
  const all = taskFilter.getByRole("button", { name: "All 1", exact: true });
  const hints = page.locator(".composer-queue-hint");
  const folder = join(out, "efficiency");
  mkdirSync(folder, { recursive: true });
  const shot = async (name: string) => {
    if (size !== "1280x800") return;
    await page.screenshot({ path: join(folder, name + ".png"), animations: "disabled" });
  };
  const inspectModal = async (dialog: Locator) => {
    await dialog.waitFor();
    assert.ok(await dialog.evaluate(el => el.matches("dialog:modal")), "Use the native modal focus boundary");
    await assertInsideViewport(dialog, size + " macOS dialog", 44);
  };
  await page.locator(".shell.has-traffic-lights").waitFor();
  await search.waitFor();
  await assertInsideViewport(hints, size + " composer queue hint");
  assert.match(await hints.innerText(), /Enter queue/);
  await shot("composer-queue-hints");

  const resizer = page.getByRole("separator", { name: "Resize sidebar", exact: true });
  const footer = sidebar.locator(".sidebar-app-foot");
  const settings = footer.getByRole("button", { name: "Settings", exact: true });
  const shortcutButton = footer.getByRole("button", { name: "Keyboard shortcuts" });
  const rail = sidebar.locator(".project-rail");
  const buttons = [search, waiting, all, settings, shortcutButton,
    ...["Run 0", "Done 0", "Grouped", "Flat", "All projects overview", "Focus project: Troupe", "New project"]
      .map(name => sidebar.getByRole("button", { name, exact: true }))];
  const task = list.locator(".tree-task-row", { hasText: "Workspace navigation" });
  const toggle = list.getByRole("button", { name: "Toggle Workspace navigation team" });
  assert.equal(await toggle.getAttribute("aria-expanded"), "false", "Start with the Team drawer collapsed");
  for (const width of [308, 200]) {
    if (width === 200) await resizer.press("Home");
    assert.equal((await sidebar.boundingBox())!.width, width);
    assert.equal((await rail.boundingBox())!.width, width === 200 ? 36 : 42);
    await assertInsideViewport(sidebar, size + " sidebar at " + width);
    for (const el of [rail, sidebar.locator(".project-focus-pane"), taskFilter, filter, toggle, task, ...buttons]) {
      await assertInsideViewport(el, size + " sidebar control at " + width);
      const box = (await el.boundingBox())!;
      assert.ok(box.x >= 0 && box.x + box.width <= width + 0.5, "Keep the controls inside the sidebar at " + width + "px");
    }
    assert.equal(await task.evaluate(el => el.parentElement!.getBoundingClientRect().height), 28, "Keep the entire task row on one line");
    assert.ok(await list.evaluate(el => el.clientHeight > 0 && el.scrollWidth <= el.clientWidth), "Keep the Project tree inside " + width + "px");
    await checkRailFooter(page, width);
    if (width === (size === "800x600" ? 200 : 308)) {
      await page.screenshot({ path: join(folder, `sidebar-footer-${size}-${width}.png`), animations: "disabled" });
      await checkUpdates(page, size, width, out);
    }
  }
  assert.equal(await settings.textContent(), "Settings");
  await page.keyboard.press("Meta+,");
  await page.getByRole("navigation", { name: "Settings sections" }).waitFor();
  assert.equal(await page.locator(".sidebar-app-foot").count(), 0, "Remove the Project rail footer while Settings is open");
  await page.keyboard.press("Meta+,");
  await settings.waitFor();
  await checkRailFooter(page, 200);
  await waiting.click();
  await filter.fill("workspace");
  await list.locator(".tree-task-name").filter({ hasText: /^Workspace navigation$/ }).waitFor();
  await shot("sidebar-filter");
  await filter.fill("no such session");
  await sidebar.getByRole("button", { name: "Clear filter", exact: true }).click();
  assert.equal(await filter.inputValue(), "");
  assert.ok(await filter.evaluate(el => el === document.activeElement), "Return focus to the filter after clearing it");
  assert.equal(await all.getAttribute("aria-pressed"), "true");

  await search.focus();
  await page.keyboard.press("Meta+k");
  const palette = page.getByRole("dialog", { name: "Command palette" });
  await inspectModal(palette);
  const combo = palette.getByRole("combobox", { name: "Search workspace" });
  assert.ok(await combo.evaluate(el => el === document.activeElement));
  assert.equal(await palette.getByRole("group").first().getAttribute("aria-label"), "Waiting for input");
  await shot("command-palette");
  await combo.fill("release");
  await combo.press("Enter");
  await page.getByRole("region", { name: "Session Release notes" }).waitFor();

  await shortcutButton.focus();
  await page.keyboard.press("Meta+/");
  const help = page.getByRole("dialog", { name: "Keyboard shortcuts" });
  await inspectModal(help);
  await shot("shortcuts-modal");
  await page.keyboard.press("Escape");
  await help.waitFor({ state: "detached" });
  assert.ok(await shortcutButton.evaluate(el => el === document.activeElement), "Return focus to the shortcut guide trigger");
  assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), size + " overflows the viewport");
  console.log(size + " passed Project rail, Settings footer, palette, filter, queue hints and shortcuts at 200px and 308px with native macOS modal clearance");
}

void eachWindow(efficiencyScenario, check, async page => {
  await page.addInitScript(installUpdateFixture);
  await page.addInitScript(() => {
    Object.assign(window, { windowChrome: { platform: "darwin", isFullScreen: async () => false, onFullScreenChange: () => () => {} } });
  });
}, ["800x600", "1280x800", "1440x900"], 2).catch(error => { console.error(error); process.exitCode = 1; });
