import assert from "node:assert/strict";
import { join } from "node:path";
import type { Locator, Page } from "playwright-core";
import { createBrowserFixture } from "../browser-fixture";
import { sessionScenario } from "../session-scenario";
import { pane } from "../terminal-scenario";
import { eachWindow, insideOf, taskMenuItem } from "./browser";

const sessionId = "session:demo";
const title = "Review the desktop report";
const description = "Check the report and its linked ticket.";
const ticketUrl = "https://tracker.example.org/issues/DESK-1";
const reportUrl = "https://reports.example.org/desktop/result";

function stage() {
  const scenario = sessionScenario();
  scenario.start();
  scenario.control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: {
    resource: "cliProfile", value: { id: "cli-profile:dev", config: { name: "Developer", cli: "codex", model: "dev", flags: [] } },
  } } });
  for (let n = 1; n <= 13; n++) {
    const roleId = n <= 5 ? "role:rd" : n <= 12 ? "role:expert" : "role:review";
    const agent = n <= 5 ? "rd" + n : n <= 12 ? "expert" + n : "reviewer";
    const value = { ...pane("pane:" + agent, agent, "primary/t" + n), role: { roleId, agent } };
    scenario.control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "pane", value } } });
  }
  const timestamp = "2026-12-08T10:00:00Z";
  scenario.control.setBoard(sessionId, {
    items: [{
      sessionId, itemId: "desktop-report", position: 0, title, state: "inProgress", version: 1,
      meta: { description }, createdAt: timestamp, updatedAt: timestamp,
      links: [
        { kind: "ticket", provider: "tracker", externalId: "DESK-1", label: "Ticket", url: ticketUrl },
        { kind: "report", provider: "report", externalId: "desktop", label: "Report", url: reportUrl },
      ],
    }],
    events: [{ sessionId, rev: "1", recordedAt: timestamp, kind: "itemCreated", title, inputs: [], outputs: [] }],
  });
  return scenario.control;
}

async function checkBrowserControls(browser: Locator) {
  const fit = await browser.evaluate(panel => {
    const bounds = panel.getBoundingClientRect();
    const rect = (el: Element) => el.getBoundingClientRect();
    const tabs = panel.querySelector('[aria-label="Browser tabs"]')!;
    const add = panel.querySelector('button[aria-label="New tab"]')!;
    const toolbar = panel.querySelector(".browser-toolbar")!;
    const page = panel.querySelector(".browser-viewport-host")!;
    const withinPanel = (box: DOMRect) => box.width > 0 && box.height > 0
      && box.left >= Math.max(bounds.left, 0) - 1 && box.right <= Math.min(bounds.right, innerWidth) + 1
      && box.top >= Math.max(bounds.top, 0) - 1 && box.bottom <= Math.min(bounds.bottom, innerHeight) + 1;
    function separate(boxes: DOMRect[]) {
      return boxes.every((box, index) => boxes.slice(index + 1).every(other =>
        box.bottom <= other.top + 1 || other.bottom <= box.top + 1 || box.right <= other.left + 1 || other.right <= box.left + 1));
    }
    const rows = [tabs, toolbar, page].map(rect);
    const tabControls = [tabs.querySelector(".browser-tabs")!, add].map(rect);
    const controls = [...toolbar.querySelectorAll("input, button, a")].map(rect);
    const singleRow = controls.every(box => Math.abs((box.top + box.bottom) - (controls[0].top + controls[0].bottom)) < 2);
    const slot = toolbar.nextElementSibling;
    const closed = slot?.matches('[data-find-host="page"]:empty') && slot.getBoundingClientRect().height === 0;
    return panel.firstElementChild === tabs && tabs.nextElementSibling === toolbar && (slot === page || closed && slot?.nextElementSibling === page)
      && rows.every(withinPanel) && separate(rows) && tabControls.every(withinPanel) && separate(tabControls)
      && controls.length === 7 && singleRow && controls.every(withinPanel) && separate(controls)
      && toolbar.scrollWidth <= toolbar.clientWidth
      && document.documentElement.scrollWidth <= innerWidth + 1;
  });
  assert.ok(fit, "Place the tab strip above one toolbar row. Keep the address and all six controls visible without clipping or overflow.");
}

async function checkNativeTabLayout(page: Page, card: Locator, size: string, out: string) {
  const fixture = await page.evaluateHandle(createBrowserFixture, {});
  await page.evaluate(fake => { window.troupe.browser = fake.bridge; }, fixture);
  await card.click();
  const browser = page.getByRole("region", { name: "Browser panel" });
  const tabs = browser.getByRole("tablist", { name: "Browser tabs" });
  const address = browser.getByRole("textbox", { name: "Address" });
  const add = browser.getByRole("button", { name: "New tab", exact: true });
  const devTools = browser.getByRole("button", { name: "Toggle DevTools" });
  const ticket = tabs.getByRole("tab").nth(0);
  const report = tabs.getByRole("tab").nth(1);
  await tabs.locator('[data-lazy="true"]').getByRole("tab", { name: "Report", exact: true }).waitFor();
  assert.equal(await ticket.getAttribute("aria-selected"), "true");
  assert.equal(await address.inputValue(), ticketUrl);
  await page.screenshot({ path: join(out, "right-split-browser-lazy-" + size + ".png") });
  await ticket.press("ArrowRight");
  assert.equal(await address.inputValue(), reportUrl);
  assert.equal(await tabs.locator('[data-lazy="true"]').count(), 0);
  await ticket.click();
  assert.equal(await address.inputValue(), ticketUrl);
  assert.equal(await tabs.getByRole("tab").count(), 2, "Reuse the existing Ticket tab while keeping Report open.");
  const beforeSwitch = await fixture.evaluate(fake => fake.calls.length);
  await report.click();
  assert.equal(await report.getAttribute("aria-selected"), "true");
  assert.deepEqual(await fixture.evaluate((fake, from) => fake.calls.slice(from)
    .filter(call => ["openUrl", "createTab", "navigate", "activateTab"].includes(String(call[0])))
    .map(call => call[0]), beforeSwitch), ["activateTab"], "Switch the active tab without reopening the work item URL.");
  assert.equal(await address.inputValue(), reportUrl);
  await add.click();
  assert.ok(await address.evaluate(input => input === document.activeElement));
  await address.fill("example.net");
  await address.press("Enter");
  await tabs.getByRole("tab", { name: "example.net", selected: true }).waitFor();
  const reload = browser.getByRole("button", { name: "Reload", exact: true });
  const stop = browser.getByRole("button", { name: "Stop loading" });
  await reload.click();
  await fixture.evaluate(fake => fake.publish({ status: "loading", isLoading: true }));
  await stop.waitFor();
  await checkBrowserControls(browser);
  await page.getByRole("separator", { name: "Resize right panel" }).press("Home");
  assert.equal((await page.locator(".right-sidebar").boundingBox())?.width, 320);
  await checkBrowserControls(browser);
  await stop.click();
  await fixture.evaluate(fake => fake.publish({ status: "ready", isLoading: false }));
  await reload.waitFor();
  assert.deepEqual(await fixture.evaluate(fake => fake.calls.filter(call => ["reload", "stop"].includes(String(call[0])))
    .map(call => call[0])), ["reload", "stop"], "Send Reload and Stop to the visible tab through the toolbar.");
  await devTools.click();
  assert.equal(await devTools.getAttribute("aria-pressed"), "true");

  const views = page.getByRole("tablist", { name: "Right sidebar tabs" });
  await views.getByRole("tab", { name: "Roles", exact: true }).click();
  await browser.waitFor({ state: "detached" });
  await views.getByRole("tab", { name: "Browser", exact: true }).click();
  await tabs.getByRole("tab", { name: "example.net", selected: true }).waitFor();
  assert.equal(await tabs.getByRole("tab").count(), 3);
  assert.equal(await devTools.getAttribute("aria-pressed"), "true", "Restore the same browser tab when returning from Roles.");

  for (let i = 3; i < 16; i++) await add.click();
  assert.equal(await tabs.getByRole("tab").count(), 16);
  assert.ok(await add.isDisabled());
  await checkBrowserControls(browser);
  const scrolls = await tabs.getByRole("tab").first().evaluate(chip => {
    let parent = chip.parentElement;
    while (parent && !parent.classList.contains("browser-split")) {
      if (/(auto|scroll)/.test(getComputedStyle(parent).overflowX) && parent.scrollWidth > parent.clientWidth + 1) {
        parent.scrollLeft = 0;
        parent.scrollLeft = parent.scrollWidth;
        return parent.scrollLeft > 1;
      }
      parent = parent.parentElement;
    }
    return false;
  });
  assert.ok(scrolls, "Give the tab strip its own horizontal scroll area when many browser tabs are open.");
  await page.screenshot({ path: join(out, "right-split-browser-tabs-" + size + ".png") });
  await tabs.getByRole("button", { name: "Close tab New Tab" }).last().click();
  assert.equal(await tabs.getByRole("tab").count(), 15, "Remove the closed tab and make room for another page.");
  assert.ok(await add.isEnabled(), "Enable New tab once a tab slot is available.");
  await fixture.dispose();
}

async function checkSidebarLayout(page: Page) {
  const bar = page.locator(".right-sidebar-bar");
  const tablist = bar.getByRole("tablist", { name: "Right sidebar tabs" });
  const hide = bar.getByRole("button", { name: "Hide right sidebar" });
  for (const header of [page.locator(".sidebar-window-bar"), page.locator(".topbar"), bar]) {
    const rect = await header.boundingBox();
    assert.ok(rect);
    assert.deepEqual([rect.y, rect.height], [0, 44], "Align the three title bars at the window top");
  }
  const viewport = page.viewportSize()!;
  const sidebar = await page.locator(".right-sidebar").boundingBox();
  const divider = await page.getByRole("separator", { name: "Resize right panel" }).boundingBox();
  assert.ok(sidebar && divider);
  assert.deepEqual([divider.y, divider.height, sidebar.y, sidebar.height], [0, viewport.height, 0, viewport.height],
    "Stretch the sidebar and its divider to the full window height");
  assert.equal(divider.x + divider.width, sidebar.x);
  assert.equal(sidebar.x + sidebar.width, viewport.width);

  const tabsRect = await tablist.boundingBox();
  const toggleRect = await hide.boundingBox();
  assert.ok(tabsRect && toggleRect && tabsRect.x + tabsRect.width <= toggleRect.x + 1,
    "Keep the tabs left of the collapse toggle");
  assert.equal(await bar.evaluate(el => getComputedStyle(el).getPropertyValue("-webkit-app-region")), "drag");
  for (const button of [hide, ...await tablist.getByRole("tab").all()]) {
    assert.equal(await button.evaluate(el => getComputedStyle(el).getPropertyValue("-webkit-app-region")), "no-drag");
    assert.ok(await insideOf(".right-sidebar-bar")(button), "Keep the sidebar controls within the title bar");
    await button.click({ trial: true });
  }
}

async function check(page: Page, size: string, out: string) {
  const showSidebar = page.locator(".topbar-right").getByRole("button", { name: "Show right sidebar" });
  assert.equal(await showSidebar.evaluate(el => el === el.parentElement?.lastElementChild), true);
  await page.locator(".chat-exec-card-main").click();
  await page.getByRole("button", { name: "Open reviewer terminal", exact: true }).click();
  await page.getByRole("region", { name: "Pane reviewer", exact: true }).waitFor();
  await page.getByRole("button", { name: "Open RD frontend ×5 terminal grid", exact: true }).click();
  const grid = page.getByRole("region", { name: "RD frontend Terminals Grid" });
  const tiles = grid.locator(".mosaic-tile");
  await grid.waitFor();
  await checkSidebarLayout(page);
  assert.equal(await tiles.count(), 4, "Show the first four Role instances on page one");
  const rects = await tiles.evaluateAll(elements => elements.map(el => {
    const { x, y, right, bottom } = el.getBoundingClientRect();
    return { x, y, right, bottom };
  }));
  assert.ok(rects[0].right <= rects[1].x && rects[0].bottom <= rects[2].y &&
    rects[0].x === rects[2].x && rects[1].x === rects[3].x &&
    rects[0].y === rects[1].y && rects[2].y === rects[3].y, "Keep four Terminals in two columns and two rows");
  await grid.getByText("Current / Live", { exact: true }).waitFor();
  await grid.getByText("Page 1 of 2", { exact: true }).waitFor();
  await page.screenshot({ path: join(out, "right-split-grid-" + size + ".png") });
  const next = grid.getByRole("button", { name: "Next", exact: true });
  const previous = grid.getByRole("button", { name: "Previous", exact: true });
  assert.ok(await previous.isDisabled());
  assert.ok(await insideOf(".right-split")(next));
  await next.press("Enter");
  await tiles.getByText("rd5", { exact: true }).waitFor();
  assert.equal(await tiles.count(), 1);
  assert.ok(await next.isDisabled());
  await previous.click();
  await tiles.getByText("rd1", { exact: true }).waitFor();

  const views = page.getByRole("tablist", { name: "Right sidebar tabs" });
  const browser = page.getByRole("region", { name: "Browser panel" });
  const rolesTab = views.getByRole("tab", { name: "Roles", exact: true });
  const explorerTab = views.getByRole("tab", { name: "Explorer", exact: true });
  await rolesTab.press("ArrowLeft");
  await page.getByRole("region", { name: "Explorer panel" }).waitFor();
  assert.equal(await explorerTab.getAttribute("aria-selected"), "true");
  assert.equal(await explorerTab.evaluate(el => el === document.activeElement), true);
  assert.equal(await explorerTab.getAttribute("title"), "Explorer (Ctrl+Shift+E)");
  await page.screenshot({ path: join(out, "right-sidebar-explorer-" + size + ".png") });
  await page.keyboard.press("ArrowRight");
  await grid.waitFor();
  assert.equal(await rolesTab.evaluate(el => el === document.activeElement), true);

  const card = page.locator(".board-item-card", { hasText: title });
  await card.scrollIntoViewIfNeeded();
  assert.ok(await card.evaluate(el => {
    const rect = el.getBoundingClientRect();
    return el.contains(document.elementFromPoint(rect.x + rect.width / 2, rect.y + rect.height / 2));
  }), "Execution activity must leave the center of the work item clickable with the grid open");
  await card.click();
  const host = browser.getByRole("tabpanel");
  await host.getByText(description, { exact: true }).waitFor();
  assert.equal(await browser.getByRole("link", { name: "Open in External Browser" }).getAttribute("href"), ticketUrl);
  assert.match(await host.getByRole("status").innerText(), /embedded browser is unavailable/i);
  assert.ok(await browser.getByRole("button", { name: "New tab" }).isDisabled());
  assert.ok(await browser.getByRole("button", { name: "Toggle DevTools" }).isDisabled());
  await checkBrowserControls(browser);
  const address = browser.getByRole("textbox", { name: "Address" });
  assert.equal(await address.inputValue(), ticketUrl);
  assert.ok(await insideOf(".browser-split")(address), "Keep the address field inside the panel");
  await address.fill("file:///fixture");
  await address.press("Enter");
  const error = browser.getByRole("alert");
  await error.waitFor();
  assert.ok(await insideOf(".browser-split")(error), "Display invalid addresses inside the panel");
  assert.equal(await browser.getByRole("link", { name: "Open in External Browser" }).getAttribute("href"), ticketUrl);
  await address.press("Escape");
  assert.equal(await address.inputValue(), ticketUrl);
  await error.waitFor({ state: "hidden" });
  const report = browser.getByRole("tab", { name: "Report", exact: true });
  await page.getByRole("button", { name: "Report", exact: true }).click();
  assert.equal(await report.getAttribute("aria-selected"), "true");
  const external = browser.getByRole("link", { name: "Open in External Browser" });
  assert.equal(await external.getAttribute("href"), reportUrl);
  assert.equal(await address.inputValue(), reportUrl);
  assert.ok(await insideOf(".browser-split")(external), "Keep the system browser action in view");
  await external.click({ trial: true });
  assert.ok(await insideOf(".right-sidebar-bar")(page.getByRole("button", { name: "Hide right sidebar" })));
  await page.screenshot({ path: join(out, "right-split-browser-" + size + ".png") });

  await (await taskMenuItem(page, "Abandon task...")).click();
  const cancel = page.locator("dialog.confirm-dialog").getByRole("button", { name: "Cancel", exact: true });
  await cancel.waitFor();
  assert.ok(await cancel.evaluate(button => document.activeElement === button));
  await browser.locator('[data-overlay-count="1"][data-native-hidden="true"]').waitFor();
  await cancel.press("Escape");
  await browser.locator('[data-overlay-count="0"][data-native-hidden="false"]').waitFor();

  await page.getByRole("button", { name: "New project", exact: true }).click();
  const dialog = page.getByRole("dialog", { name: "Create Project & Team" });
  await dialog.waitFor();
  await browser.locator('[data-overlay-count="1"][data-native-hidden="true"]').waitFor();
  await dialog.getByRole("button", { name: "Manager model", exact: true }).click();
  await page.getByRole("listbox", { name: "Manager model" }).waitFor();
  await browser.locator('[data-overlay-count="2"][data-native-hidden="true"]').waitFor();
  await page.keyboard.press("Escape");
  await browser.locator('[data-overlay-count="1"][data-native-hidden="true"]').waitFor();
  await dialog.getByRole("button", { name: "Manager model", exact: true }).click();
  const models = dialog.getByRole("listbox", { name: "Manager model" });
  await models.waitFor();
  await page.mouse.click(1, 1);
  await models.waitFor({ state: "hidden" });
  assert.ok(await dialog.isVisible(), "Clicking outside an open model menu must keep the New Project dialog open");
  await dialog.getByRole("button", { name: "Cancel", exact: true }).click();
  await browser.locator('[data-overlay-count="0"][data-native-hidden="false"]').waitFor();

  const separator = await page.getByRole("separator", { name: "Resize right panel" }).boundingBox();
  assert.ok(separator);
  await page.mouse.move(separator.x + separator.width / 2, separator.y + separator.height / 2);
  await page.mouse.down();
  await browser.locator('[data-dragging-split="true"][data-native-hidden="true"]').waitFor();
  await page.mouse.up();
  await browser.locator('[data-dragging-split="false"][data-native-hidden="false"]').waitFor();

  await views.getByRole("tab", { name: "Roles", exact: true }).press("Enter");
  await grid.waitFor();
  await views.getByRole("tab", { name: "Browser", exact: true }).press("Enter");
  await browser.waitFor();
  assert.equal(await report.getAttribute("aria-selected"), "true", "Remember the linked page across Roles switches");
  await page.getByRole("button", { name: "Hide right sidebar", exact: true }).click();
  await browser.waitFor({ state: "detached" });
  await page.getByRole("button", { name: "Show right sidebar", exact: true }).click();
  await views.getByRole("tab", { name: "Browser", selected: true }).waitFor();
  await address.fill("localhost:3000/report");
  await address.press("Enter");
  await browser.locator('a[href="http://localhost:3000/report"]').waitFor();
  assert.equal(await address.inputValue(), "http://localhost:3000/report");
  assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth + 1));
  await page.getByRole("button", { name: "Hide right sidebar", exact: true }).click();
  await browser.waitFor({ state: "detached" });
  await checkNativeTabLayout(page, card, size, out);
  console.log(size + " passed PCB Role Terminal, grid pagination, card links, lazy tabs, address entry, nested overlays, tab scrolling, single-row toolbar at 320px and Browser restoration");
}

eachWindow(stage, check, undefined, ["800x600", "1320x840"]).catch(error => {
  console.error(error);
  process.exitCode = 1;
});
