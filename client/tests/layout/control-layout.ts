import assert from "node:assert/strict";
import { join } from "node:path";
import type { Locator, Page } from "playwright-core";
import type { ControlApi } from "../../src/control-profiles";
import type { WindowChrome } from "../../src/window-chrome";
import { sessionScenario } from "../session-scenario";
import { checkBrandMark, checkUiBaseline, eachWindow, usesColorToken } from "./browser";
import { checkControlAhead, checkRequiredUpdate, installUpdateFixture } from "./desktop-updates";
import { showcaseScenario } from "./workspace-showcase";
import { checkWindowDialogs } from "./window-dialogs";

async function visible(element: Locator) {
  await element.scrollIntoViewIfNeeded();
  const fits = await element.evaluate(el => new Promise<boolean>(resolve => {
    const observer = new IntersectionObserver(([entry]) => {
      observer.disconnect();
      const { boundingClientRect: box, intersectionRect: shown } = entry;
      resolve(box.width > 0 && box.height > 0 && shown.width >= box.width - 1 && shown.height >= box.height - 1);
    });
    observer.observe(el);
  }));
  assert.ok(fits, "Element clipped: " + element);
}

async function bounds(element: Locator) {
  await element.waitFor();
  const box = await element.boundingBox();
  assert.ok(box, "Expected a visible " + element);
  return box;
}

async function checkOverflow(page: Page, message = "Keep these elements inside the window") {
  const overflowing = await page.evaluate(() => [document.documentElement, ...document.querySelectorAll(
    ".shell, .main, .topbar, aside.sidebar, .sidebar-window-bar, .sidebar-head, .sidebar-head button, .sidebar-window-bar button, " +
    ".sidebar-workspace-split, .project-rail, .project-focus-pane, .session-sidebar, .connection-shell, .connection-root, .connection-card",
  )].filter(el => el.scrollWidth > el.clientWidth + 1).map(el => el.className || el.tagName));
  assert.deepEqual(overflowing, [], message);
}

async function checkWorkspaceBar(page: Page, expanded: boolean, inset: 8 | 80 = 80) {
  const mainBar = page.locator(".main .topbar, .main .main-window-bar");
  const bar = expanded ? page.locator(".sidebar-window-bar") : mainBar;
  const toggle = bar.getByRole("button", { name: expanded ? "Hide sidebar" : "Show sidebar", exact: true });
  const rect = await bounds(toggle);
  assert.equal(await page.locator(".sidebar-brand").count(), 0);
  assert.equal(await page.locator("aside.sidebar .brand-mark").count(), 0);
  assert.ok(Math.abs(rect.x - inset) <= 1, `Align the sidebar toggle at ${inset}px, got x=${rect.x}`);
  for (const row of expanded ? [bar, mainBar] : [bar]) {
    const { x, y, width, height } = await bounds(row);
    assert.deepEqual([y, height], [0, 44], "Align the window controls and workspace title at the top");
    if (row === bar) {
      assert.ok(rect.x >= x && rect.x + rect.width <= x + width && rect.y >= y && rect.y + rect.height <= y + height,
        "Keep the whole toggle inside the 44px title bar");
    }
    assert.equal(await row.evaluate(el => getComputedStyle(el).getPropertyValue("-webkit-app-region")), "drag");
  }
  if (expanded) {
    assert.equal(await bar.evaluate(bar => bar.children.length), 2, "Keep only the toggle and the control plane or Back to app in the title bar");
    assert.ok(await bar.evaluate(el => ["::before", "::after"].every(pseudo =>
      getComputedStyle(el, pseudo).getPropertyValue("-webkit-app-region") !== "no-drag")),
    "Keep .sidebar-window-bar non-button area as -webkit-app-region: drag instead of masking it with a no-drag pseudo-element.");
    assert.ok(await bar.evaluate(el => {
      const action = el.querySelector(".sidebar-toggle + :is(button, span.control-status)");
      if (!action) return false;
      const box = action.getBoundingClientRect();
      const toggle = action.previousElementSibling!.getBoundingClientRect();
      const region = getComputedStyle(action).getPropertyValue("-webkit-app-region");
      return (action.matches("button") ? region === "no-drag" : region !== "no-drag")
        && box.left > toggle.right && box.right < el.getBoundingClientRect().right
        && box.top > 0 && box.bottom < 44 && Math.abs(box.top + box.bottom - toggle.top - toggle.bottom) <= 1;
    }), "Place the connection or Back to app beside Hide sidebar and keep only buttons outside the drag region");
  } else {
    const main = await bounds(page.locator(".main"));
    assert.deepEqual([main.x, main.width], [0, page.viewportSize()!.width], "Fill the window when the sidebar is hidden");
  }
  assert.equal(await toggle.evaluate(el => getComputedStyle(el).getPropertyValue("-webkit-app-region")), "no-drag");
  await toggle.click({ trial: true });
  await checkOverflow(page);
  return { toggle, x: rect.x };
}

async function checkSidebarCollapse(page: Page, inset: 8 | 80) {
  const hide = await checkWorkspaceBar(page, true, inset);
  await hide.toggle.click();
  const show = await checkWorkspaceBar(page, false, inset);
  const positions = `Hide sidebar x=${hide.x}, Show sidebar x=${show.x}`;
  assert.ok(Math.abs(hide.x - show.x) <= 1, "Keep the sidebar toggle in place: " + positions);
  console.log(positions);
  return show.toggle;
}

async function changeFullScreen(page: Page, fullScreen: boolean) {
  await page.evaluate(value => (window as any).setWindowFullScreen(value), fullScreen);
  await page.locator(".shell.has-traffic-lights").waitFor({ state: fullScreen ? "hidden" : "visible" });
}

async function minimizeSidebar(page: Page) {
  const resize = page.getByRole("separator", { name: "Resize sidebar", exact: true });
  await resize.press("Home");
  await resize.blur();
  assert.equal((await bounds(page.locator("aside.sidebar"))).width, 200);
}

async function checkFullLabel(label: Locator) {
  await visible(label);
  const metrics = await label.evaluate(el => {
    const text = document.createRange();
    text.selectNodeContents(el);
    const host = el.closest(".conn-badge")!.querySelector(".control-host");
    return {
      label: el.textContent, text: text.getBoundingClientRect().width, box: el.getBoundingClientRect().width,
      host: host?.getBoundingClientRect().width ?? 0, fits: el.scrollWidth <= el.clientWidth + 1,
    };
  });
  assert.ok(metrics.fits && metrics.text <= metrics.box,
    `Prioritize the complete name over the host hint: ${metrics.label} text=${metrics.text}px, box=${metrics.box}px, host=${metrics.host}px`);
}

async function checkEllipsizedName(name: Locator) {
  assert.ok(await name.evaluate(el => el.clientWidth >= 30 && el.scrollWidth > el.clientWidth
    && getComputedStyle(el).textOverflow === "ellipsis" && getComputedStyle(el).overflow === "hidden"),
    "Ellipsize long control names while keeping at least 30px of readable text");
}

async function checkHost(host: Locator, expected: "inline" | "wrapped" | "hidden") {
  const state = await host.evaluate(el => new Promise<string>(resolve => {
    const observer = new IntersectionObserver(([entry]) => {
      observer.disconnect();
      const { boundingClientRect: box, intersectionRect: shown } = entry;
      const row = el.parentElement!.getBoundingClientRect();
      if (getComputedStyle(el).display === "none") resolve("hidden");
      else if (box.width > 0 && box.top >= row.bottom && shown.height === 0) resolve("wrapped");
      else if (box.width > 0 && box.height > 0 && box.top >= row.top && box.bottom <= row.bottom
        && shown.width >= box.width - 1 && shown.height >= box.height - 1) resolve("inline");
      else resolve("partially clipped");
    });
    observer.observe(el);
  }));
  assert.equal(state, expected, "Keep the host inline only when it fits, otherwise clip the entire second line or hide below 155px");
}

async function checkRegularControlStyle(badge: Locator) {
  assert.ok(await badge.evaluate(el =>
    getComputedStyle(el.querySelector('[role="status"]')!).fontSize === "13px"
    && getComputedStyle(el.querySelector(".dot-green")!).boxShadow !== "none"),
  "Keep regular 13px control label and status halo at standard widths and 200px Linux/full-screen; apply compact @container sidebar-window-bar only for narrow macOS sidebars.");
}

async function checkStandardControlRow(page: Page) {
  const trigger = page.getByRole("button", { name: "Control plane connection" });
  await checkRegularControlStyle(trigger);
  const row = await bounds(trigger);
  const bar = page.locator(".sidebar-window-bar");
  const toggle = await bounds(bar.locator(".sidebar-toggle"));
  const panel = await bounds(page.locator(".project-focus-pane"));
  const rail = await bounds(page.locator(".project-rail"));
  assert.equal(row.x, toggle.x + toggle.width + 4, "Place the switcher directly after Hide sidebar");
  assert.equal(rail.x + rail.width, panel.x, "Place the focus panel beside the Project rail");
  for (const selector of [".tree-search-trigger", ".tree-filter-field"]) {
    const box = await bounds(page.locator(selector));
    assert.ok(box.x >= panel.x && box.x + box.width <= panel.x + panel.width, "Keep " + selector + " inside the focus panel");
  }
  assert.ok(row.height >= 28 && row.height <= 30);
  assert.ok(Math.abs(row.y + row.height / 2 - 22) <= 1, "Center the switcher in the 44px window bar");
  assert.equal(await trigger.evaluate(el => getComputedStyle(el).columnGap), "6px");
  const status = trigger.getByRole("status");
  const slot = await bounds(trigger.locator(".control-dot"));
  assert.equal((await bounds(status)).x, slot.x + slot.width + 6, "Leave a 6px gap between the icon slot and the name");
  assert.deepEqual([slot.width, slot.height], [14, 14], "Reserve a full icon slot for the connection dot");
  const green = trigger.locator(".dot-green");
  const dot = await bounds(green);
  assert.equal(dot.x + dot.width / 2, slot.x + slot.width / 2, "Center the connection dot inside its slot");
  assert.deepEqual([dot.width, dot.height], [7, 7]);
  const chevrons = await bounds(trigger.locator("svg"));
  assert.deepEqual([chevrons.width, chevrons.height], [14, 14], "Keep both chevrons at their native size");
  assert.ok(await usesColorToken(status, "color", "--foreground"));
  return trigger;
}

async function checkControlRow(page: Page, size: string, out: string) {
  await page.locator(".tree-project-row").waitFor();
  assert.equal(await page.locator(".sidebar-head").count(), 0, "Omit the entire reminder row when nothing is waiting");
  const title = await bounds(page.locator(".main .topbar"));
  assert.equal((await bounds(page.locator(".sidebar-workspace-split"))).y, title.y + title.height,
    "Start the Project rail at the main title bar boundary");
  await checkWorkspaceBar(page, true);
  const trigger = await checkStandardControlRow(page);
  assert.equal((await bounds(page.locator("aside.sidebar"))).width, 308);
  const status = trigger.getByRole("status");
  assert.equal(await status.textContent(), "GPU1");
  await checkFullLabel(status);
  const host = trigger.getByText("gpu-box-01", { exact: true });
  await checkHost(host, "inline");
  await checkFullLabel(host);
  await page.mouse.move(0, 0);
  await page.screenshot({ path: join(out, "control-switcher-row-" + size + ".png") });
  await trigger.click();
  const menu = page.getByRole("dialog", { name: "Control plane switcher" });
  await menu.waitFor();
  const bar = page.locator(".sidebar-window-bar");
  const box = await bounds(bar);
  const action = await bounds(trigger);
  const edge = { x: box.width - 4, y: box.height / 2 };
  assert.ok(action.x + action.width < edge.x, "Reserve a blank right edge outside both controls");
  await page.locator(".project-rail").click({ position: { x: 4, y: 4 } });
  await menu.waitFor({ state: "hidden" });
  await page.waitForFunction(() => document.activeElement?.matches(".control-trigger"));
  await bar.click({ position: edge });
  assert.ok(await bar.isVisible(), "Clicking the blank title bar must not collapse the sidebar");
  await minimizeSidebar(page);
  await checkFullLabel(status);
  await checkHost(host, "hidden");
  await page.screenshot({ path: join(out, "control-switcher-row-200-" + size + ".png") });
  await checkOverflow(page);
  console.log(size + " passed 44px alignment, outside click focus return and wide/narrow host hints");
}

async function checkNamePriority(page: Page, size: string, out: string) {
  const head = page.locator(".sidebar-head");
  await head.getByRole("button", { name: "1 waiting", exact: true }).waitFor();
  assert.equal(await head.getByRole("button", { name: "Catch up", exact: true }).count(), 0);
  await dragSidebar(page, [200, 240, 255, 265, 270, 272, 273, 276, 277, 308, 340, 260], async width => {
    const trigger = width === 200 ? page.locator(".control-trigger") : await checkStandardControlRow(page);
    const name = trigger.getByRole("status");
    const host = trigger.getByText("work-node", { exact: true });
    const triggerWidth = (await bounds(trigger)).width;
    assert.equal(await name.textContent(), "Development");
    if (width >= 270 || await name.evaluate(el => el.scrollWidth <= el.clientWidth)) await checkFullLabel(name);
    else await checkEllipsizedName(name);
    if (width === 276 || width === 277) assert.equal(triggerWidth, width === 276 ? 154 : 155);
    await checkHost(host, triggerWidth < 155 ? "hidden" : width === 340 ? "inline" : "wrapped");
    if (width === 340) await checkFullLabel(host);
    await checkReminderStrip(page);
    await checkOverflow(page);
    if (width === 200) await page.screenshot({ path: join(out, `control-switcher-development-waiting-200-${size}.png`) });
  });
  console.log(`${size} passed Development with waiting: full name at 270px, whole host at 340px`);
}

async function checkLongName(page: Page, size: string, out: string) {
  await page.locator(".tree-project-row").waitFor();
  await dragSidebar(page, [340], async () => {
    const trigger = await checkStandardControlRow(page);
    const name = trigger.getByRole("status");
    assert.equal(await name.textContent(), "prod-gpu-cluster-bj-01");
    await checkFullLabel(name);
    await checkHost(trigger.getByText("gpu-box-01", { exact: true }), "wrapped");
    await checkOverflow(page);
  });
  await minimizeSidebar(page);
  const trigger = page.locator(".sidebar-window-bar .control-trigger");
  await checkHost(trigger.locator(".control-host"), "hidden");
  await checkEllipsizedName(trigger.getByRole("status"));
  await checkOverflow(page);
  await page.screenshot({ path: join(out, "control-switcher-long-name-200-" + size + ".png") });
  console.log(size + " passed long control name priority at 340px and ellipsis at 200px");
}

async function checkReminderStrip(page: Page) {
  const head = page.locator("header.sidebar-head");
  const bar = page.locator(".sidebar-window-bar");
  assert.ok(await bar.evaluate(el => getComputedStyle(el).borderBottomWidth === "1px" && el.getBoundingClientRect().bottom === 44)
    && await usesColorToken(bar, "borderBottomColor", "--border"), "Keep the divider on the 44px title bar when reminders appear");
  assert.ok(await head.evaluate(el => {
    const row = el.getBoundingClientRect();
    const buttons = [...el.querySelectorAll("button")];
    const boxes = buttons.map(button => button.getBoundingClientRect());
    return row.top === 44 && row.height <= 32 && getComputedStyle(el).borderTopWidth === "0px"
      && el.previousElementSibling?.matches(".sidebar-window-bar") && el.nextElementSibling?.getBoundingClientRect().top === row.bottom
      && boxes.length > 0 && boxes.every((box, i) => box.left >= (i ? boxes[i - 1].right : row.left) && box.right <= row.right
        && box.top >= row.top && box.bottom <= row.bottom && box.top <= row.top + row.height / 2 && box.bottom >= row.top + row.height / 2
        && buttons[i].scrollWidth <= buttons[i].clientWidth + 1);
  }), "Keep the reminders in one row of at most 32px between the title bar and the Project rail");
}

async function checkHeaderRow(page: Page, waiting: number) {
  const head = page.locator("header.sidebar-head");
  await checkReminderStrip(page);
  assert.equal(await head.getByRole("button", { name: "Catch up", exact: true }).count(), 0);
  const pill = await bounds(head.getByRole("button", { name: waiting + " waiting", exact: true }));
  assert.ok(pill.x + pill.width >= (await bounds(head)).width - 12, "Right-align the waiting reminder");
  return (await bounds(page.locator(".sidebar-window-bar").getByRole("status"))).width;
}

async function checkNarrowHeader(page: Page, size: string, status: string, waiting: number) {
  await minimizeSidebar(page);
  const text = page.locator(".sidebar-window-bar").getByRole("status");
  assert.equal(await text.textContent(), status);
  const textWidth = await checkHeaderRow(page, waiting);
  assert.ok(textWidth >= 30,
    `At the 200px sidebar minimum, reserve >= 30px of readable connection text; ${status} has ${textWidth}px with ${waiting} waiting`);
  if (status === "Connected") await checkFullLabel(text);
  else await visible(text);
  await checkOverflow(page);
  console.log(`${size} passed 200px sidebar: ${status}, ${waiting} waiting, readable status width=${textWidth}px`);
}

async function dragSidebar(page: Page, widths: number[], check: (width: number) => Promise<void>) {
  const handle = await bounds(page.getByRole("separator", { name: "Resize sidebar", exact: true }));
  const startWidth = (await bounds(page.locator("aside.sidebar"))).width;
  const x = handle.x + handle.width / 2;
  const y = handle.y + handle.height / 2;
  await page.mouse.move(x, y);
  await page.mouse.down();
  try {
    for (const width of widths) {
      await page.mouse.move(x + width - startWidth, y);
      await page.waitForFunction(expected => document.querySelector("aside.sidebar")?.getBoundingClientRect().width === expected, width);
      await check(width);
    }
  } finally {
    await page.mouse.up();
  }
}

async function checkSidebarWidthRange(page: Page, size: string) {
  await dragSidebar(page, Array.from({ length: 61 }, (_, i) => 200 + i), async width => {
    const textWidth = await checkHeaderRow(page, 12);
    const icon = await bounds(page.locator(".control-trigger svg"));
    assert.ok(icon.width >= 12 && icon.height >= 12, "Keep switcher chevrons at least 12px even with both reminders");
    assert.ok(await page.locator(".control-host").isHidden(), "Hide the host below the trigger width threshold");
    const measurement = `sidebar=${width}px, Development with 12 waiting: status=${textWidth}px`;
    const remedy = measurement + ". Raise the narrow @container threshold to keep >= 30px of readable text without horizontal overflow.";
    assert.ok(textWidth >= 30, remedy);
    await checkOverflow(page, remedy);
    console.log(measurement);
  });
  console.log(size + " passed continuous sidebar drag from 200px through 260px");
}

async function checkSettingsBar(page: Page, size: string) {
  await checkWorkspaceBar(page, true);
  const bar = await bounds(page.locator(".sidebar-window-bar"));
  const search = await bounds(page.getByRole("combobox", { name: "Search settings" }));
  assert.ok(search.y - (bar.y + bar.height) >= 8, "Keep at least 8px above Search settings on the 4px spacing grid");
  await checkUiBaseline(page, size + " Settings sidebar " + bar.width + "px");
}

async function checkTailscale(page: Page, container: Locator, screenshot: string) {
  await container.getByRole("tab", { name: "Tailscale" }).click();
  const panel = container.getByRole("tabpanel", { name: "Tailscale" });
  await panel.getByRole("button", { name: "Refresh" }).click();
  await panel.getByRole("button", { name: "Connect to Desktop" }).waitFor();
  await checkOverflow(page);
  const overflow = await container.evaluate(el => [el, ...el.querySelectorAll(
    ".modal-body, .control-editor, .control-tabs, .control-rows, .control-row, .control-actions, button",
  )].filter(item => item.scrollWidth > item.clientWidth).map(item => item.className || item.tagName));
  assert.deepEqual(overflow, [], "Wrap long Tailscale names and addresses without clipping the connection controls");
  await page.screenshot({ path: screenshot });
  for (const action of await panel.getByRole("button").all()) {
    await visible(action);
    await action.click({ trial: true });
  }
}

async function check(page: Page, size: string, out: string) {
  const card = page.locator(".connection-card");
  const signIn = card.getByRole("button", { name: "Sign in interactively" });
  await signIn.waitFor();
  const connectionBar = page.locator(".connection-window-bar");
  const { x, y, height, width } = await bounds(connectionBar);
  assert.deepEqual([x, y, height, width], [0, 0, 44, page.viewportSize()!.width]);
  assert.equal(await connectionBar.evaluate(el => getComputedStyle(el).getPropertyValue("-webkit-app-region")), "drag");
  assert.ok((await bounds(card)).y >= height, "Keep the sign-in card below the window controls");
  await checkOverflow(page);
  const screenshot = async (state: string) => {
    await page.mouse.move(0, 0);
    await page.screenshot({ path: join(out, "window-macos-" + state + "-" + size + ".png") });
  };
  await checkBrandMark(card, 36);
  await screenshot("disconnected");
  await checkTailscale(page, card, join(out, "control-tailscale-" + size + ".png"));
  await card.getByRole("tab", { name: "Saved" }).click();
  await signIn.click();
  const terminal = card.getByLabel("SSH login terminal");
  await terminal.locator(".xterm").waitFor();
  await visible(terminal);
  assert.ok(await card.evaluate(el => el.scrollWidth <= el.clientWidth + 1 &&
    document.documentElement.scrollWidth <= window.innerWidth + 1), "Connection card overflowed");
  await page.screenshot({ path: join(out, "control-login-" + size + ".png") });
  await page.evaluate(() => (window as any).finishControlLogin());
  const trigger = page.getByRole("button", { name: "Control plane connection" });
  await trigger.click();
  const menu = page.getByRole("dialog", { name: "Control plane switcher" });
  await visible(menu);
  await menu.evaluate(async el => { await Promise.all(el.getAnimations().map(animation => animation.finished)); });
  const menuBox = await bounds(menu);
  const anchor = await bounds(trigger);
  assert.equal(menuBox.width, 300);
  assert.ok(Math.abs(menuBox.x - anchor.x) <= 1 && Math.abs(menuBox.y - anchor.y - anchor.height - 6) <= 1,
    "Anchor the menu just below the title bar switcher");
  await checkUiBaseline(page, size + " control menu");
  assert.equal(await menu.evaluate(el => getComputedStyle(el).getPropertyValue("-webkit-app-region")), "no-drag");
  assert.deepEqual(await menu.locator("dt, dd").allTextContents(),
    ["Host", "work-node", "SSH", "developer@office.example.org", "Jump", "office-jump"]);
  await visible(menu.getByText("Switch control plane", { exact: true }));
  await visible(menu.locator('[aria-current="true"] svg'));
  await visible(menu.getByRole("button", { name: "Switch to Staging", exact: true }));
  await visible(menu.getByRole("button", { name: "Copy pairing code" }));
  await visible(menu.getByRole("button", { name: "Manage connections...", exact: true }));
  assert.ok(await menu.evaluate(el => el.parentElement === document.body && el.scrollWidth <= el.clientWidth + 1));
  await page.screenshot({ path: join(out, "control-switcher-" + size + ".png") });
  await page.keyboard.press("Escape");
  await menu.waitFor({ state: "hidden" });
  assert.ok(await trigger.evaluate(el => el === document.activeElement));
  await trigger.click();
  await menu.getByRole("button", { name: "Manage connections..." }).click();
  const manage = page.getByRole("dialog", { name: "Manage connections" });
  await checkTailscale(page, manage, join(out, "manage-tailscale-" + size + ".png"));
  await manage.getByRole("button", { name: "Close", exact: true }).click();
  await manage.waitFor({ state: "hidden" });
  console.log(size + " passed Tailscale connection and management layouts with no horizontal overflow and clickable actions");
  await checkWindowDialogs(page, size, out);
  if (size === "1280x800") await checkNamePriority(page, size, out);
  else await dragSidebar(page, [260], () => checkOverflow(page));
  const head = page.locator("header.sidebar-head");
  assert.equal(await page.locator(".catch-up").count(), 0);
  assert.equal(await head.getByRole("button", { name: "Catch up", exact: true }).count(), 0);
  await head.getByRole("button", { name: "1 waiting", exact: true }).waitFor();
  await checkHost(trigger.getByText("work-node"), "hidden");
  assert.equal((await bounds(page.locator("aside.sidebar"))).width, 260);
  const padding = await head.getByRole("button", { name: "1 waiting", exact: true }).evaluate(el => {
    const style = getComputedStyle(el);
    return [parseFloat(style.paddingInlineStart), parseFloat(style.paddingInlineEnd)];
  });
  assert.ok(padding.every(px => px >= 6), "Keep >= 6px padding on each side of the waiting pill at 260px; compact it only in narrow sidebars: " + padding);
  console.log(size + " passed 260px sidebar: waiting pill inline padding=" + padding.join("/") + "px");
  await checkWorkspaceBar(page, true);
  await screenshot("expanded");
  const resize = page.getByRole("separator", { name: "Resize sidebar", exact: true });
  await checkNarrowHeader(page, size, "Development", 1);
  await checkWorkspaceBar(page, true);
  await screenshot("expanded-narrow");
  await changeFullScreen(page, true);
  await checkStandardControlRow(page);
  await checkFullLabel(trigger.getByRole("status"));
  await screenshot("expanded-full-screen");
  const showFullScreen = await checkSidebarCollapse(page, 8);
  await screenshot("full-screen");
  await changeFullScreen(page, false);
  await checkWorkspaceBar(page, false);
  await showFullScreen.click();
  const show = await checkSidebarCollapse(page, 80);
  await screenshot("collapsed");
  await show.click();
  await resize.press("Enter");
  await page.locator(".tree-project-row").click();
  await page.locator(".home-titlebar").waitFor();
  const showProject = await checkSidebarCollapse(page, 80);
  await showProject.click();
  await changeFullScreen(page, true);
  const showProjectFullScreen = await checkSidebarCollapse(page, 8);
  await showProjectFullScreen.click();
  await changeFullScreen(page, false);
  await page.locator(".settings-trigger").click();
  const back = page.locator(".sidebar-window-bar").getByRole("button", { name: "Back to app" });
  await back.waitFor();
  assert.equal(await head.count(), 0, "Keep Settings free of App reminders");
  assert.equal((await bounds(page.locator(".sidebar-search-wrap"))).y, 44);
  await checkSettingsBar(page, size);
  await screenshot("settings");
  await dragSidebar(page, [232, 220], async () => {
    assert.ok(await back.locator(".troupe-icon").isVisible(), "Keep the Back to app arrow visible at 220–232px");
    await checkOverflow(page);
  });
  await minimizeSidebar(page);
  await visible(back);
  await checkSettingsBar(page, size);
  await screenshot("settings-narrow");
  const showSettings = await checkSidebarCollapse(page, 80);
  await screenshot("settings-collapsed");
  await showSettings.click();
  await back.click();
  await page.locator(".sidebar-window-bar .control-trigger").waitFor();
  await checkHeaderRow(page, 1);
  console.log(size + " passed control connection card, interactive terminal and sidebar switcher");
  console.log(size + " passed macOS title bar alignment, sidebar collapse, full-screen changes, settings and disconnected layout");
}

async function setup(page: Page, loginRequired = true, profileName: string | null = "Development", platform = "darwin") {
  await page.addInitScript(({ loginRequired, profileName, platform }) => {
    const browser = window as any;
    const profile = { id: "dev", name: profileName, host: "office.example.org", user: "developer", proxyJump: "office-jump" };
    const staging = { id: "staging", name: "Staging", host: "staging-" + "service-".repeat(6) + "example.org" };
    let fullScreen = false;
    const listeners = new Set<(value: boolean) => void>();
    browser.windowChrome = {
      platform,
      isFullScreen: async () => fullScreen,
      onFullScreenChange(listener: (value: boolean) => void) {
        listeners.add(listener);
        return () => listeners.delete(listener);
      },
    };
    browser.setWindowFullScreen = (value: boolean) => {
      fullScreen = value;
      listeners.forEach(listener => listener(value));
    };
    browser.controlLoginRequired = loginRequired;
    if (profileName === null) return;
    browser.controlProfiles = {
      getLocalStatus: async () => ({ host: "studio", serviceManager: "launchd", installed: false, running: false }),
      getState: async () => ({ scope: "dev", profiles: [profile, staging], activeProfileId: profile.id, target: profile, override: null }),
      listLocalSshHosts: async () => Array.from({ length: 16 }, (_, i) => ({ host: "host-" + i })),
      listTailscalePeers: async () => ({
        status: "ready", tailnet: "engineering.example", magicDnsEnabled: true,
        peers: [
          { id: "self", name: "Desktop", os: "macOS", isSelf: true, online: true, sshEnabled: false,
            host: "desktop.team.ts.net", dnsName: "desktop.team.ts.net", ip: "100.64.0.1" },
          { id: "remote", name: "workstation-".repeat(8), os: "linux", isSelf: false, online: false, sshEnabled: true,
            host: "lab".repeat(20) + ".team.ts.net", dnsName: "lab".repeat(20) + ".team.ts.net", ip: "fd7a:115c:a1e0::1234:5678" },
        ],
      }),
      interactiveLogin(_input: unknown, data: (s: string) => void, end: (ok: boolean) => void) {
        data("SSH authentication required");
        browser.finishControlLogin = () => { browser.controlLoginRequired = false; end(true); };
        return { write() {}, close() {} };
      },
    };
  }, { loginRequired, profileName, platform });
}

function waitingScenario(count: number) {
  const scenario = sessionScenario();
  scenario.control.controlHostName = "work-node";
  const session = scenario.update({ name: "Integrated title bar", managerState: { kind: "known", activity: {
    kind: "blocked", reason: "question", message: "Pick a branch", actions: [],
  } } });
  for (let i = 1; i < count; i++) {
    scenario.control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: {
      resource: "session", value: { ...session, id: "session:waiting-" + i, name: "Waiting task " + i },
    } } });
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

const localHost = "research-studio-east-asia-build-machine-0123456789.example.internal";

declare const window: Window & {
  windowChrome: WindowChrome;
  controlProfiles: Partial<ControlApi>;
  controlLoginRequired: boolean;
  localControlStopped: boolean;
  completeSetup(): void;
};

function localFixture(host: string) {
  window.windowChrome = { platform: "darwin", isFullScreen: async () => false, onFullScreenChange: () => () => {} };
  const mode = sessionStorage.getItem("local-test");
  const remote = { id: "studio", name: "Studio", host: "studio.example.org", user: "developer" };
  const local = { id: "local", kind: "local", name: "This machine", host } as const;
  const profiles = mode === "first" ? [] : [remote, { id: "lab", name: "Lab", host: "lab.example.org" }];
  const state = (target: typeof remote | typeof local) => ({
    profiles, activeProfileId: mode === "first" ? null : target.id, override: null, scope: target.id, target,
  });
  let installed = mode === "stopped";
  let running = false;
  let missing = true;
  window.localControlStopped = installed;
  window.controlLoginRequired = mode === "first";
  window.controlProfiles = {
    getState: async () => state(installed ? local : remote),
    getLocalStatus: async () => ({ host, installed, running, hcRunning: running, hcVersion: running ? "0.1.22" : null, serviceManager: "launchd",
      serviceName: "ai.troupe.control", trpVersion: "0.1.3" }),
    selectLocal: async () => installed ? { ok: true, state: state(local) }
      : { ok: false, notInstalled: true, message: "Set up the service first.", command: "trp control status --json" },
    selectProfile: async () => state(remote),
    installLocalHc: async () => { missing = false; return { ok: true, state: state(remote) }; },
    setupLocalControl: async progress => {
      if (missing) return { ok: false, missingHc: true, message: "Install herdr-core 0.1.22 or newer, then retry.",
        command: "command -v herdr-core && herdr-core --version" };
      progress(2);
      await new Promise<void>(resolve => { window.completeSetup = resolve; });
      progress(3);
      installed = running = true;
      return { ok: true, state: state(local) };
    },
    restartLocalControl: async () => {
      running = true;
      window.localControlStopped = false;
      return { ok: true, state: state(local) };
    },
  };
}

async function checkLocal(page: Page, size: string, out: string) {
  const button = (name: string) => page.getByRole("button", { name, exact: true });
  const trigger = page.locator(".control-trigger");
  const menu = page.getByRole("dialog", { name: "Control plane switcher" });
  const manage = page.getByRole("dialog", { name: "Manage connections" });
  const shot = async (scene: string) => {
    await page.mouse.move(0, 0);
    const label = "local-" + size + "-" + scene;
    await checkOverflow(page);
    const clipped = await page.evaluate(() => [...document.querySelectorAll(
      ".local-panel, .local-heading, .local-heading code, .control-tabs, .control-tabs button, .local-issue, " +
      ".local-progress, .local-service-actions, .local-trigger .control-labels, .local-trigger .control-host, .settings-meta-grid dd",
    )].filter(el => el.scrollWidth > el.clientWidth + 1 || el.scrollHeight > el.clientHeight + 1).map(el => el.className || el.tagName));
    assert.deepEqual(clipped, [], label);
    await checkUiBaseline(page, label);
    await page.screenshot({ path: join(out, label + ".png"), animations: "disabled" });
  };
  const both = async (scene: string) => {
    for (const colorScheme of ["dark", "light"] as const) {
      await page.emulateMedia({ colorScheme, reducedMotion: "reduce" });
      await page.locator('html[data-theme="' + colorScheme + '"]').waitFor();
      await shot(scene + "-" + colorScheme);
    }
  };
  if (size === "800x600") await minimizeSidebar(page);
  await trigger.click();
  await button("Switch to This machine").click();
  await visible(button("Set up & connect"));
  assert.equal(await manage.getByRole("tab").count(), 5);
  assert.equal(new Set(await manage.getByRole("tab").evaluateAll(tabs => tabs.map(tab => tab.getBoundingClientRect().top))).size, 1);
  await both("manage");
  await button("Set up & connect").click();
  await both("confirm");
  await button("Install & connect").click();
  await visible(button("Install herdr-core & retry"));
  await both("failure");
  await button("Install herdr-core & retry").click();
  await visible(manage.getByRole("progressbar"));
  assert.ok(await button("Close").isDisabled());
  await page.keyboard.press("Escape");
  assert.ok(await manage.isVisible());
  await both("progress");
  await page.evaluate(() => window.completeSetup());
  await trigger.getByText("This machine", { exact: true }).waitFor();
  if (size === "800x600") {
    await dragSidebar(page, [200, 220, 230, 238, 240, 246, 250, 260, 272, 300, 315], async () => {
      await checkFullLabel(trigger.getByRole("status"));
      await checkFullLabel(trigger.getByText("Local", { exact: true }));
    });
    await minimizeSidebar(page);
  }
  await checkFullLabel(trigger.getByRole("status"));
  await checkFullLabel(trigger.getByText("Local", { exact: true }));
  await trigger.click();
  await visible(menu.getByText("Direct local", { exact: true }));
  assert.equal(await menu.getByText("SSH", { exact: true }).count(), 0);
  assert.equal(await menu.getByText("Copy pairing code").count(), 0);
  await both("switcher");
  await button("Switch to Studio").click();
  await trigger.getByText("Studio", { exact: true }).waitFor();
  await trigger.click();
  await button("Switch to This machine").click();
  await trigger.getByText("This machine", { exact: true }).waitFor();
  if (size === "800x600") await minimizeSidebar(page);
  await page.locator(".settings-trigger").click();
  await page.locator('aside[aria-label="Settings navigation"]').getByRole("button", { name: /Control Plane/ }).click();
  await page.getByText(/Running · macOS LaunchAgent/).waitFor();
  await both("settings");
  for (const action of ["Restart", "Uninstall"]) {
    await button(action).click();
    const dialog = page.locator(".confirm-dialog");
    await visible(dialog);
    if (action === "Uninstall") await visible(dialog.getByText(/Project and Session data/));
    await both(action.toLowerCase());
    await dialog.getByRole("button", { name: "Cancel" }).click();
  }
  for (const mode of ["first", "stopped"]) {
    await page.evaluate(mode => sessionStorage.setItem("local-test", mode), mode);
    await page.reload();
    await visible(button(mode === "first" ? "Set up & connect" : "Start & connect"));
    if (mode === "first") await visible(page.getByText("Choose your first control plane"));
    await both(mode);
  }
  await button("Start & reconnect").click();
  await trigger.getByText("This machine", { exact: true }).waitFor();
  console.log(size + " passed local setup, switch, service confirmations and recovery in dark and light");
}

async function main() {
  function workspace() {
    const task = sessionScenario();
    task.start();
    return showcaseScenario(task, { machine: "gpu-box-01-prod-01-accelerator-remote-machine", model: "gpt-5.4-codex-2026-03-05" });
  }
  await eachWindow(() => {
    const control = workspace();
    control.controlHostName = localHost;
    control.controlVersion = "0.1.3";
    return control;
  }, checkLocal, async page => { await page.addInitScript(localFixture, localHost); },
  ["800x600", "1024x720", "1280x800", "1440x900"]);
  for (const count of [1, 10]) {
    await eachWindow(() => brokenImports(count), (page, size) => checkBrokenImports(page, size, count),
      undefined, ["800x600", "1280x800"]);
  }
  for (const compatible of [false, true]) {
    await eachWindow(() => {
      const control = workspace();
      control.controlVersion = "0.2.0";
      if (!compatible) control.contractVersion = "sha256:0123456789abcdef";
      return control;
    }, compatible ? checkControlAhead : checkRequiredUpdate, async page => {
      await setup(page, false);
      await page.addInitScript(installUpdateFixture);
      await page.addInitScript(() => { Object.assign(window, { desktopVersion: async () => "0.1.1" }); });
    });
  }
  await eachWindow(() => {
    const { control } = sessionScenario();
    control.controlHostName = "gpu-box-01";
    return control;
  }, checkLongName, page => setup(page, false, "prod-gpu-cluster-bj-01"), ["1280x800"]);
  await eachWindow(() => waitingScenario(1), check, setup);
  await eachWindow(() => {
    const control = workspace();
    control.controlHostName = "gpu-box-01";
    return control;
  }, checkControlRow, page => setup(page, false, "GPU1"));
  await eachWindow(() => sessionScenario().control, async page => {
    await minimizeSidebar(page);
    const show = await checkSidebarCollapse(page, 8);
    await show.click();
    await checkWorkspaceBar(page, true, 8);
    await checkStandardControlRow(page);
    await checkFullLabel(page.locator(".control-trigger").getByRole("status"));
  }, page => setup(page, false, "GPU1", "linux"), ["800x600"]);
  for (const [status, count] of [["Development", 12], ["Connected", 1], ["Connected", 12]] as const) {
    await eachWindow(() => waitingScenario(count), async (page, size, out) => {
      assert.equal(await page.locator(".catch-up").count(), 0);
      await checkNarrowHeader(page, size, status, count);
      await page.screenshot({ path: join(out, `sidebar-narrow-${status}-${count}-${size}.png`) });
      if (status === "Connected") {
        await checkWorkspaceBar(page, true);
        const badge = page.locator(".sidebar-window-bar > span.control-status");
        const dot = badge.locator(".control-dot");
        const positions: number[] = [];
        await dragSidebar(page, [260, 272, 273], async () => {
          await checkRegularControlStyle(badge);
          positions.push((await bounds(dot)).x);
        });
        assert.equal(new Set(positions).size, 1, "Keep the Connected indicator aligned across regular sidebar widths");
      }
      if (status === "Development" && count === 12) await checkSidebarWidthRange(page, size);
    }, page => setup(page, false, status === "Connected" ? null : status), ["1280x800"]);
  }
}

main().catch(error => { console.error(error); process.exitCode = 1; });
