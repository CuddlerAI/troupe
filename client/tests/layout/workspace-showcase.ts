import assert from "node:assert/strict";
import { mkdirSync } from "node:fs";
import { join } from "node:path";
import type { Locator, Page } from "playwright-core";
import { FakeRpcError } from "../fake-control";
import { sessionScenario } from "../session-scenario";
import { pane } from "../terminal-scenario";
import { taskMenuItem, usesColorToken } from "./browser";

const failure = "Could not start the Reviewer pane. Reconnect the Machine and try again.";

export function addProfile({ control }: ReturnType<typeof sessionScenario>, profile: { machine: string; model: string }) {
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "machine", value: {
    id: "machine:primary", config: { name: profile.machine, canSleep: false }, address: { kind: "ssh", host: "studio" },
    connection: "online", hcVersionStatus: "supported", setup: { kind: "ready" }, cliHealth: [], toolHealth: [],
  } } } });
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "cliProfile", value: {
    id: "cli-profile:dev", config: { cli: "codex", name: "Codex", model: profile.model, reasoning: "high", flags: [], machineId: "machine:primary" },
  } } } });
}

export function showcaseScenario(scenario: ReturnType<typeof sessionScenario>, profile = { machine: "Studio", model: "gpt-5.4" }) {
  const { control } = scenario;
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "manager", value: {
    id: scenario.managerId, projectId: scenario.projectId, config: { name: "Product Manager", scope: "Delivery",
      handbook: "", cliOrder: ["cli-profile:dev"], defaultTeamId: "team:launch" },
  } } } });
  const reviewer = { id: "role:review", config: { name: "Reviewer", instructions: "" } };
  const worktree = scenario.updateWorktree({});
  const team = worktree.frozenTeam.team;
  scenario.updateWorktree({ frozenTeam: { ...worktree.frozenTeam, roles: [...worktree.frozenTeam.roles, reviewer],
    team: { ...team, config: { name: "Product team", roles: [...team.config.roles, { ...team.config.roles[0], roleId: reviewer.id, count: 1 }] } } } });
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "pane", value: {
    ...pane("pane:review", "review", "primary/r1"), role: { roleId: reviewer.id, agent: "review" },
    state: { kind: "known", activity: { kind: "working" } },
  } } } });
  addProfile(scenario, profile);
  scenario.update({ name: "Workspace navigation", managerState: { kind: "known", activity: { kind: "idle" } } });
  scenario.transcribe({ user: "How is the workspace update coming along?" }, { kind: "manager", options: [],
    text: "The navigation changes are ready. The Reviewer is checking keyboard access and the compact layout." });
  control.handle("pane.create", () => { throw new FakeRpcError(failure, -32000); });
  return control;
}

async function checkShell(page: Page, state: string) {
  const faults = await page.evaluate(() => {
    const errors: string[] = [];
    const header = document.querySelector(".topbar")!;
    const bar = header.getBoundingClientRect();
    const buttons = [...header.querySelectorAll("button")];
    for (const el of buttons) {
      const rect = el.getBoundingClientRect();
      const label = el.getAttribute("aria-label") ?? el.textContent;
      if (rect.width <= 0 || rect.height <= 0 || rect.left < bar.left - 0.5 || rect.right > bar.right + 0.5
        || rect.top < bar.top - 0.5 || rect.bottom > bar.bottom + 0.5) {
        errors.push(label + " is outside the topbar row: " + JSON.stringify(rect.toJSON()));
      }
      const walker = document.createTreeWalker(el, NodeFilter.SHOW_TEXT);
      while (walker.nextNode()) {
        if (!walker.currentNode.textContent?.trim()) continue;
        const lines = document.createRange();
        lines.selectNodeContents(walker.currentNode);
        if (lines.getClientRects().length > 1) errors.push(label + " wraps to multiple lines");
      }
    }
    const ordered = buttons.map(el => el.getBoundingClientRect()).sort((a, b) => a.left - b.left);
    if (ordered.some((rect, i) => i > 0 && rect.left < ordered[i - 1].right - 0.5)) errors.push("topbar buttons overlap");
    if (Math.max(...ordered.map(r => r.top)) >= Math.min(...ordered.map(r => r.bottom))) errors.push("topbar buttons span two rows");
    const sidebar = document.querySelector(".sidebar")!;
    for (const node of [document.documentElement, header, sidebar, ...sidebar.querySelectorAll("nav, .tree-action-row")]) {
      if (node.scrollWidth > node.clientWidth + 1) errors.push(node.className + ": " + node.scrollWidth + " > " + node.clientWidth);
    }
    return errors;
  });
  assert.deepEqual(faults, [], state + ": keep all toolbar controls on one line and tree actions inside the sidebar");
}

async function checkRoleGeometry(row: Locator, size: string, capture?: () => Promise<void>) {
  const parts = row.locator(".tree-role-name, .role-strip-status, .instance-pill");
  const measure = () => parts.evaluateAll(elements => elements.map(el => {
    const { left, width } = el.getBoundingClientRect();
    return { name: el.textContent, left, width };
  }));
  const before = await measure();
  assert.ok(before.length >= 2 && before.every(part => part.width > 0), "Measure the Role name and its status or instance pills");
  await row.hover();
  for (const sel of [".role-add", ".tree-more"]) {
    const action = row.locator(sel);
    await action.click({ trial: true });
    assert.equal(await action.evaluate(el => getComputedStyle(el).opacity), "1", "Reveal " + sel + " on Role hover");
  }
  const after = await measure();
  assert.deepEqual(after.map(el => el.name), before.map(el => el.name));
  let maxShift = 0;
  for (const [i, part] of after.entries()) {
    maxShift = Math.max(maxShift, Math.abs(part.left - before[i].left), Math.abs(part.width - before[i].width));
    assert.ok(maxShift <= 0.5, size + " " + part.name + " moved on hover: " + JSON.stringify({ before: before[i], after: part })
      + ". Reserve fixed slots for the Add pane and menu buttons.");
  }
  console.log(size + " Role " + before[0].name + ": measured " + before.length + " labels/status/pills, max hover shift=" + maxShift + "px");
  await capture?.();
}

export async function checkWorkspaceShowcase(page: Page, size: string, out: string) {
  const directory = join(out, "showcase");
  mkdirSync(directory, { recursive: true });
  const shot = (scene: string) => page.screenshot({ path: join(directory, scene + "-" + size + ".png"), animations: "disabled" });
  const header = page.locator(".topbar");
  const sidebar = page.locator(".sidebar");
  const views = header.getByRole("group", { name: "Session view" });
  const board = views.getByRole("button", { name: "Board", exact: true });
  const chat = views.getByRole("button", { name: "Chat", exact: true });
  async function verifyView(view: "board" | "chat") {
    await page.locator(`.stage-split[data-active-view="${view}"]`).waitFor();
    assert.equal(await board.getAttribute("aria-pressed"), String(view === "board"));
    assert.equal(await chat.getAttribute("aria-pressed"), String(view === "chat"));
  }
  await verifyView("chat");
  await page.getByText("The navigation changes are ready.", { exact: false }).waitFor();
  const project = header.locator(".topbar-project");
  assert.equal(await project.innerText(), "Troupe");
  assert.ok(await project.evaluate(el => !el.matches("button, a, [role=button]") && (el as HTMLElement).tabIndex < 0),
    "Keep the Session Project name out of the Tab order and remove button semantics");
  assert.equal(await header.evaluate(el => getComputedStyle(el).getPropertyValue("-webkit-app-region")), "drag");
  assert.notEqual(await project.evaluate(el => getComputedStyle(el).getPropertyValue("-webkit-app-region")), "no-drag");
  const background = await project.evaluate(el => getComputedStyle(el).backgroundColor);
  await project.hover();
  assert.equal(await project.evaluate(el => getComputedStyle(el).backgroundColor), background);
  await project.click();
  assert.ok(await page.getByRole("region", { name: "Session Workspace navigation" }).isVisible());
  assert.equal(await page.getByRole("main", { name: "Project home" }).count(), 0);
  await verifyView("chat");
  await sidebar.getByRole("button", { name: "Toggle Workspace navigation team" }).click();
  await page.mouse.move(0, 0);
  const selectedRow = sidebar.locator(".tree-task-row.active");
  assert.ok(await usesColorToken(selectedRow, "backgroundColor", "--sidebar-accent"), "Keep the selected task highlighted in Chat");
  assert.equal(await sidebar.locator(".tree-node.active").count(), 0);
  await checkShell(page, size + " Chat");
  await shot("chat-topbar-and-sidebar");

  await page.getByRole("separator", { name: "Resize sidebar", exact: true }).press("Tab");
  assert.ok(await chat.evaluate(el => document.activeElement === el), "Tab past the Project name to Chat");
  await page.keyboard.press("Tab");
  assert.ok(await board.evaluate(el => document.activeElement === el), "Tab from Chat to Board without changing views");
  await verifyView("chat");

  await page.keyboard.press("Meta+b");
  await sidebar.waitFor({ state: "hidden" });
  await board.click();
  await verifyView("board");
  await page.keyboard.press("Shift+Tab");
  assert.ok(await chat.evaluate(el => document.activeElement === el), "Include Chat in the natural Tab order when Board is active");
  await chat.click();
  await verifyView("chat");
  await chat.press("ArrowRight");
  await verifyView("board");
  await board.press("ArrowLeft");
  await verifyView("chat");
  assert.ok(await chat.evaluate(el => el === document.activeElement), "Move keyboard focus with the active Session view");
  await checkShell(page, size + " collapsed");
  await shot("chat-sidebar-collapsed");
  await page.keyboard.press("Meta+b");
  await sidebar.waitFor();

  const abandon = await taskMenuItem(page, "Abandon task...");
  const menu = page.getByRole("menu", { name: "Task actions" });
  assert.equal(await menu.getByRole("separator").count(), 1);
  assert.equal(await menu.getByRole("menuitem").last().textContent(), "Abandon task...");
  const restingBackground = await abandon.evaluate(el => getComputedStyle(el).backgroundColor);
  await abandon.hover();
  assert.ok(await usesColorToken(abandon, "color", "--red"), "Use the red danger token for Abandon task");
  assert.notEqual(await abandon.evaluate(el => getComputedStyle(el).backgroundColor), restingBackground, "Show a danger background on hover");
  await shot("topbar-menu-abandon");
  await abandon.click();
  const confirm = page.getByRole("dialog", { name: 'Abandon "Workspace navigation"?' });
  await confirm.waitFor();
  assert.ok(await confirm.evaluate(el => el.matches("dialog:modal")));
  assert.ok(await confirm.getByRole("button", { name: "Cancel" }).evaluate(el => el === document.activeElement));
  await shot("topbar-abandon-confirmation");
  await confirm.getByRole("button", { name: "Cancel" }).click();

  const single = sidebar.locator(".role-strip-row", { hasText: "Reviewer" });
  const multiple = sidebar.locator(".role-strip-row", { hasText: "RD frontend" });
  await page.mouse.move(0, 0);
  await checkRoleGeometry(single, size);
  await checkRoleGeometry(multiple, size, async () => { await shot("sidebar-hover-stable"); });
  const actions = sidebar.getByRole("button", { name: /^(Project|Task|Manager|Role) actions:/ });
  assert.equal(await actions.count(), 5, "Provide a menu button for the Project, task, Manager and both Roles");
  for (const action of await actions.all()) {
    await action.focus();
    await action.click();
    const treeMenu = page.getByRole("menu", { name: "Tree context menu" });
    const items = await treeMenu.getByRole("menuitem").allTextContents();
    assert.ok(items.length > 0);
    assert.equal(await action.getAttribute("aria-expanded"), "true");
    await page.keyboard.press("Escape");
    const primary = action.locator("xpath=..").locator(".tree-project-row, .tree-task-row, .tree-node, .role-strip-main");
    await primary.click({ button: "right" });
    assert.deepEqual(await treeMenu.getByRole("menuitem").allTextContents(), items);
    await page.keyboard.press("Escape");
    await primary.press("Shift+F10");
    assert.deepEqual(await treeMenu.getByRole("menuitem").allTextContents(), items);
    await page.keyboard.press("Escape");
  }
  await single.hover();
  await page.clock.install();
  await single.getByRole("button", { name: "Add Reviewer pane" }).click();
  const toast = page.getByRole("alert").filter({ hasText: failure });
  await toast.waitFor();
  await page.clock.fastForward(4000);
  assert.ok(await toast.isVisible() && await usesColorToken(toast, "borderTopColor", "--red"), "Keep the red error visible beyond the transient timeout");
  const opacity = await toast.evaluate(async el => {
    await Promise.all(el.getAnimations().map(animation => animation.finished));
    return getComputedStyle(el).opacity;
  });
  assert.equal(opacity, "1", "Capture the persistent error after its appearance animation finishes");
  await shot("error-toast-persistent");
  await toast.getByRole("button", { name: "Dismiss notification" }).click();

  await page.getByRole("button", { name: "New task in Troupe" }).click();
  const dialog = page.getByRole("dialog", { name: "New task for Product Manager" });
  await dialog.waitFor();
  assert.ok(await dialog.evaluate(el => el.matches("dialog:modal")), "Open New task through the native dialog base");
  await shot("native-modal-dialog");
  await dialog.getByRole("button", { name: "Cancel" }).click();

  await header.getByRole("button", { name: "Show right sidebar" }).click();
  await page.locator(".right-sidebar").waitFor();
  await checkShell(page, size + " right split");
  await sidebar.locator(".tree-project-row").click();
  await page.getByRole("main", { name: "Project home" }).waitFor();
  await page.getByRole("heading", { name: "Troupe", exact: true }).waitFor();
  console.log(size + " passed Session view switching with the sidebar collapsed, Project navigation, task and tree menus, native dialogs, persistent error and overflow checks");
}
