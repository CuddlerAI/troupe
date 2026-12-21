import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { join } from "node:path";
import type { Locator, Page } from "playwright-core";
import type { BoardPlacement, BoardTemplate, Entity, Manager, ProjectBoardState, Session, Team, WidgetPayload } from "../../src/generated/contract";
import { menuHeaderContrast } from "../menu-header-contrast";
import { creationScenario } from "../board-creation";
import { sessionScenario } from "../session-scenario";
import { checkSidebarFooter, eachWindow, taskMenuItem, usesColorToken } from "./browser";

const coverage = "custom:coverage";
const audit = "custom:audit";
const handoffs = "custom:handoffs";
const turnaround = "custom:review-turnaround";
const preview = JSON.stringify({ command: "/opt/metrics/collector", args: ["full coverage", "all:" + "x".repeat(90)], workingMode: "L2", envAllowlist: [] });
const missingCredentials = "GitHub data is unavailable. Check gh credentials and repository access.";

function stage() {
  const { control, projectId, managerId, start } = sessionScenario(creationScenario());
  const publish = (entity: Entity) => control.emit({ kind: "domainChanged", change: { operation: "upsert", entity } });
  const path = "/workspace/troupe";
  publish({ resource: "project", value: { id: projectId, directoryKind: "git", hostingAccess: "ready",
    config: { name: "Troupe", primaryMachineId: "machine:m1", repositories: [{ machineId: "machine:m1", path }],
      repository: path, integrationBranch: "main" } } });
  publish({
    resource: "machine",
    value: {
      id: "machine:long",
      config: { name: "gpu-cluster-production-east-01-node-01", canSleep: true, profileId: null },
      address: { kind: "ssh", host: "gpu-box-01" },
      hcMachineId: "long",
      hcVersion: "0.1.22",
      hcVersionStatus: "supported",
      setup: { kind: "ready" },
      connection: "online",
      cliHealth: [{ cli: "codex", version: "0.170.0", versionStatus: "supported", login: "loggedIn",
        models: [{ model: "gpt-6.3-astra-preview-long-edition", levels: ["max"] }] }],
      toolHealth: [],
    },
  });
  publish({
    resource: "cliProfile",
    value: { id: "cli-profile:long-default", config: {
      name: "gpu-cluster-production-east-01-node-01 · gpt-6.3-astra-preview-long-edition · max",
      cli: "codex", model: "gpt-6.3-astra-preview-long-edition", reasoning: "max", flags: [], machineId: "machine:long",
    } },
  });
  publish({
    resource: "cliProfile",
    value: { id: "cli-profile:long-custom", config: {
      name: "custom · max",
      cli: "codex", model: "gpt-6.3-astra-preview-long-edition", reasoning: "max", flags: ["-p", "custom"], machineId: "machine:long",
    } },
  });
  const team: Team = { id: "team:global", config: { name: "Platform", roles: [
    { roleId: "role:rd", count: 1, cliOrder: ["cli-profile:long-custom", "cli-profile:long-default"], overrides: "", skills: [] },
  ] } };
  const manager: Manager = { id: managerId, projectId, config: { name: "Delivery", defaultTeamId: team.id,
    cliOrder: ["cli-profile:p1"], scope: "Development", handbook: "" } };
  const privateTeam: Team = { ...team, id: "team:qa", projectId, config: { ...team.config, name: "QA" } };
  const qa = { ...manager, id: "manager:qa", config: { ...manager.config, name: "Quality", defaultTeamId: privateTeam.id } };
  for (const value of [manager, qa]) publish({ resource: "manager", value });
  for (const value of [team, privateTeam]) publish({ resource: "team", value });
  let draftCount = 0;
  control.handle("session.create", input => {
    const id = ++draftCount;
    assert.equal(input.managerId, id === 1 ? qa.id : managerId);
    const draft: Session = { id: `session:widget-${id}`, managerId: input.managerId, managerShortId: `w${id}`,
      name: input.name, teamId: id === 1 ? privateTeam.id : team.id, phase: "draft", cliSessions: [],
      conversationState: { kind: "ready" }, managerState: { kind: "known", activity: { kind: "idle" } },
      managerTerminal: { machineId: "machine:m1", hcTerminalId: `m1/w${id}` } };
    publish({ resource: "session", value: draft });
    return draft;
  });
  const heatmap = "builtin:module-heatmap";
  const locality = "builtin:change-locality";
  const churn = "builtin:churn-files";
  const debtOverview = "builtin:troupe-debt-overview";
  const protocolTrace = "builtin:troupe-protocol-trace";
  const firstPass = "builtin:pr-first-pass";
  let board: ProjectBoardState = { projectId, revision: 0, undoDepth: 0, integrationBranch: "main",
    managers: [manager, qa], teams: [team, privateTeam], customWidgets: [], diagnostics: {},
    approvals: [
      { widgetId: coverage, sessionId: "session:widget-1", status: "PendingApproval", fingerprint: "a".repeat(64), commandPreview: preview },
      { widgetId: audit, sessionId: "session:widget-2", status: "PendingApproval", fingerprint: "b".repeat(64), commandPreview: "/opt/metrics/audit" },
    ],
    widgets: [
      { id: heatmap, title: "Module heatmap", modes: ["heatmap", "table"] },
      { id: locality, title: "Change locality", modes: ["line", "bar", "kpi", "table"] },
      { id: debtOverview, title: "Debt overview", modes: ["progress", "table", "kpi"] },
      { id: churn, title: "File churn", modes: ["table", "bar"] },
      { id: coverage, title: "Coverage", modes: ["progress"] },
      { id: audit, title: "Audit", modes: ["kpi"] },
      { id: protocolTrace, title: "Protocol docs & traceability", modes: ["progress", "kpi", "table"] },
      { id: firstPass, title: "PR first pass", modes: ["line", "bar", "kpi", "table"] },
      { id: "builtin:ci-health", title: "CI health", modes: ["kpi", "line", "bar", "table"] },
      { id: handoffs, title: "Team handoffs", modes: ["table"] },
      { id: turnaround, title: "Median review turnaround across all contributing teams", modes: ["kpi"] },
    ],
    layout: [
      { widgetId: coverage, x: 2, y: 2, w: 1, h: 1, mode: "progress" },
      { widgetId: heatmap, x: 0, y: 0, w: 2, h: 1, mode: "heatmap" },
      { widgetId: locality, x: 2, y: 0, w: 2, h: 1, mode: "line" },
      { widgetId: debtOverview, x: 0, y: 1, w: 2, h: 1, mode: "progress" },
      { widgetId: firstPass, x: 0, y: 2, w: 2, h: 1, mode: "line" },
      { widgetId: "builtin:ci-health", x: 2, y: 1, w: 1, h: 1, mode: "kpi" },
      { widgetId: turnaround, x: 2, y: 3, w: 1, h: 1, mode: "kpi" },
      { widgetId: audit, x: 0, y: 7, w: 2, h: 1, mode: "kpi" },
    ],
    snapshots: {
      "builtin:ci-health": { status: "neutral", note: missingCredentials },
      [turnaround]: { status: "ok", kpi: { headline: "2.4 h", sub: "This week" } },
      [heatmap]: { status: "neutral", heatmap: { cols: ["May 4", "May 11"], rows: [{ name: "client", vals: [8, 12] }] } },
      [locality]: { status: "neutral", badge: "33.3% scatter",
        kpi: { headline: "1.67", sub: "33.3% scatter across 3 source commits" },
        series: { unit: "modules", points: [{ x: "May 4", y: 5 / 3 }, { x: "May 11", y: 1 }] },
        table: { columns: ["Week", "Modules"], rows: [["May 4", "1.67"], ["May 11", "1"]] } },
      [debtOverview]: {
        status: "warn",
        badge: "Unchanged",
        note: "101 files across 5 debt gates.",
        kpi: { headline: "274", sub: "101 files across 5 gates · unchanged" },
        progress: { items: [
          { label: "useEffect", cur: 71, max: 71, tone: "warn" },
          { label: "Comments", cur: 198, max: 211, tone: "ok" },
          { label: "Renderer boundary", cur: 4, max: 4, tone: "warn" },
          { label: "cliOrder", cur: 2, max: 1, tone: "error" },
          { label: "cli_parsers boundary", cur: 0, max: 0, tone: "ok" },
        ] },
        table: { columns: ["Debt", "Remaining"], rows: [["Comments", "198"]] },
      },
      [churn]: { status: "neutral", table: { columns: ["File", "Changes"], rows: [["README.md", "14"]] } },
      [protocolTrace]: {
        status: "warn",
        badge: "12 gaps · 100% refs",
        progress: { items: [{ label: "RPC methods", cur: 137, max: 149, tone: "warn" }, { label: "Commit refs", cur: 100, max: 100, tone: "ok" }] },
      },
      [firstPass]: { status: "warn", badge: "Comment mode", kpi: { headline: "50%", sub: "Median rework: 1 round" },
        series: { unit: "%", points: [{ x: "May 4", y: 80 }, { x: "May 11", y: 50 }] } },
    },
  };
  board.customWidgets = board.widgets.filter(widget => [coverage, audit].includes(widget.id)).map(widget => ({
    ...widget, collector: { command: "collect", workingMode: "L2" },
  }));
  const history: ProjectBoardState[] = [];
  function change(expectedRevision: number, update: Partial<ProjectBoardState>, undo = false) {
    assert.equal(expectedRevision, board.revision);
    if (!undo) history.push(board);
    board = { ...board, ...update, undoDepth: history.length, revision: board.revision + 1 };
    control.emit({ kind: "projectBoardChanged", projectId, revision: board.revision });
    return board;
  }
  control.handle("projectBoard.get", () => board);
  control.handle("projectBoard.exportTemplate", ({ projectId: target, widgetId }) => {
    assert.equal(target, projectId);
    const definitions = [...board.customWidgets, ...board.widgets.filter(widget => widget.id === handoffs)];
    return { schemaVersion: 1, widgets: definitions.filter(widget => !widgetId || widget.id === widgetId),
      ...(!widgetId && { layout: board.layout }) };
  });
  control.handle("projectBoard.importTemplate", ({ template, projectId: target, expectedRevision, conflictPolicy }) => {
    assert.equal(target, projectId);
    assert.equal(conflictPolicy, "copy");
    assert.deepEqual(template.widgets, board.widgets.filter(widget => widget.id === handoffs));
    const [source] = template.widgets;
    const widget = { ...source, id: source.id + "-copy", title: source.title + " copy" };
    return change(expectedRevision, { widgets: [...board.widgets, widget] });
  });
  const publishCoverage = (cur: number) => {
    board = { ...board, snapshots: { ...board.snapshots, [coverage]: {
      status: "ok", progress: { items: [{ label: "Checks", cur, max: 10 }] },
    } } };
    control.emit({ kind: "projectWidgetSnapshotChanged", projectId, widgetId: coverage });
  };
  control.handle("projectBoard.decideApproval", input => {
    const { widgetId, approve } = input;
    assert.deepEqual(input, { projectId, widgetId, approve, expectedRevision: board.revision,
      fingerprint: (widgetId === coverage ? "a" : "b").repeat(64) });
    assert.equal(approve, widgetId === coverage);
    board = { ...board, approvals: board.approvals.map(a => a.widgetId === widgetId
      ? { ...a, status: approve ? "Approved" : "Rejected" } : a) };
    control.emit({ kind: "projectCollectorApprovalChanged", projectId, widgetId });
    if (approve) queueMicrotask(() => publishCoverage(8));
    return board;
  });
  control.handle("projectBoard.refreshWidget", input => {
    assert.deepEqual(input, { projectId, widgetId: coverage });
    publishCoverage(9);
    return null;
  });
  const refreshed: WidgetPayload[] = [
    { status: "ok", badge: "Native review", kpi: { headline: "75%" } },
    { status: "error", badge: "Comment mode", kpi: { headline: "20%" } },
    { status: "neutral", note: "No review records were found." },
  ];
  control.handle("projectBoard.refresh", input => {
    assert.deepEqual(input, { projectId });
    const result = refreshed.shift();
    assert.ok(result);
    board = { ...board, snapshots: { ...board.snapshots, [firstPass]: result } };
    control.emit({ kind: "projectWidgetSnapshotChanged", projectId, widgetId: firstPass });
    return null;
  });
  control.handle("project.updateIntegrationBranch", ({ expectedRevision, integrationBranch }) => change(expectedRevision, { integrationBranch }));
  control.handle("projectBoard.undo", ({ expectedRevision }) => {
    const previous = history.pop();
    assert.ok(previous);
    return change(expectedRevision, previous, true);
  });
  control.handle("projectBoard.setLayout", ({ expectedRevision, layout }) => change(expectedRevision, { layout }));
  control.handle("projectBoard.setPinned", ({ expectedRevision, widgetId, pinned }) => {
    const tile: BoardPlacement = { widgetId, x: 2, y: 4, w: 2, h: 1, mode: "table" };
    const layout = pinned ? [...board.layout, tile] : board.layout.filter(item => item.widgetId !== widgetId);
    return change(expectedRevision, { layout });
  });
  start();
  return control;
}

async function checkRegionContrast(locator: Locator, label: string) {
  const failures = await locator.evaluate(root => {
    const out: string[] = [];
    const ctx = document.createElement("canvas").getContext("2d", { willReadFrequently: true })!;
    const paint = (color: string) => { ctx.fillStyle = color; ctx.fillRect(0, 0, 1, 1); };
    const luminance = (pixel: Uint8ClampedArray) => {
      const [r, g, b] = Array.from(pixel, ch => {
        const c = ch / 255;
        return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
      });
      return 0.2126 * r + 0.7152 * g + 0.0722 * b;
    };
    const rootStyle = getComputedStyle(root);
    if (rootStyle.position === "fixed" && rootStyle.pointerEvents !== "none"
      && rootStyle.getPropertyValue("-webkit-app-region") !== "no-drag") {
      out.push("Fixed overlay lacks -webkit-app-region: no-drag");
    }
    const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
    const hosts = new Set<Element>();
    for (let node = walker.nextNode(); node; node = walker.nextNode()) {
      const host = node.parentElement;
      if (!host || !node.textContent?.trim() || host.closest('[aria-hidden="true"], :disabled, [aria-disabled="true"], svg')) continue;
      hosts.add(host);
    }
    for (const host of hosts) {
      if (!host.checkVisibility({ visibilityProperty: true, contentVisibilityAuto: true })) continue;
      const layers: CSSStyleDeclaration[] = [];
      let opacity = 1;
      for (let el: Element | null = host; el; el = el.parentElement) {
        const style = getComputedStyle(el);
        opacity *= Number(style.opacity);
        if (opacity < 0.99) break;
        if (style.display !== "contents") layers.push(style);
      }
      if (opacity < 0.99) continue;
      ctx.clearRect(0, 0, 1, 1);
      for (const layer of layers.reverse()) {
        if (layer.backgroundImage !== "none") ctx.clearRect(0, 0, 1, 1);
        else paint(layer.backgroundColor);
      }
      const bgPixel = ctx.getImageData(0, 0, 1, 1).data;
      if (bgPixel[3] !== 255) continue;
      paint(getComputedStyle(host).color);
      const fg = luminance(ctx.getImageData(0, 0, 1, 1).data);
      const bg = luminance(bgPixel);
      const ratio = (Math.max(fg, bg) + 0.05) / (Math.min(fg, bg) + 0.05);
      if (ratio < 4.5) out.push(`"${host.textContent?.trim().slice(0, 40)}" contrast=${ratio.toFixed(2)}:1`);
    }
    return out;
  });
  assert.deepEqual(failures, [], `[${label}] ${failures.join("; ")}`);
}

async function checkTeamOverflow(panel: Locator) {
  assert.ok(await panel.evaluate(el => [el, ...el.querySelectorAll(".home-profile-order, .home-profile-slot, .home-profile-slot-row, .combo-trigger")]
    .every(node => node.scrollWidth <= node.clientWidth + 1)),
  "ProjectHomeTeam controls must not overflow horizontally with long Machine, model and flags");
}

async function fits(page: Page, ...elements: Locator[]) {
  assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth + 1), "Window overflows horizontally");
  for (const element of elements) {
    assert.ok(await element.evaluate(el => {
      const r = el.getBoundingClientRect();
      return r.width > 0 && r.height > 0 && r.left >= -1 && r.top >= -1 && r.right <= innerWidth + 1 && r.bottom <= innerHeight + 1;
    }), `${element} is outside the window`);
  }
}

async function bounds(element: Locator) {
  const rect = await element.boundingBox();
  assert.ok(rect);
  return rect;
}

async function gridColumns(grid: Locator) {
  return grid.evaluate(el => getComputedStyle(el).gridTemplateColumns.split(" ").length);
}

async function gesture(page: Page, source: Locator, dx: number, dy: number, valid: boolean, badge?: string) {
  await source.scrollIntoViewIfNeeded();
  const rect = await bounds(source);
  const x = rect.x + Math.min(rect.width / 2, 24);
  const y = rect.y + Math.min(rect.height / 2, 42);
  await page.mouse.move(x, y);
  await page.mouse.down();
  await page.mouse.move(x + dx, y + dy, { steps: 8 });
  const target = page.locator(`.widget-target[data-valid="${valid}"]`);
  await target.waitFor();
  if (badge) assert.equal(await target.innerText(), badge);
  await page.mouse.up();
  await target.waitFor({ state: "detached" });
}

async function checkTemplates(page: Page, drawer: Locator, size: string, out: string) {
  const exportJson = drawer.getByRole("button", { name: "Export JSON", exact: true });
  const importJson = drawer.getByRole("button", { name: "Import JSON", exact: true });
  async function download() {
    const [download] = await Promise.all([page.waitForEvent("download"), exportJson.click()]);
    const content = await readFile((await download.path())!);
    const template: BoardTemplate = JSON.parse(content.toString());
    return { content, template, name: download.suggestedFilename() };
  }
  await importJson.scrollIntoViewIfNeeded();
  await fits(page, importJson, exportJson);
  const whole = await download();
  assert.equal(whole.template.schemaVersion, 1);
  assert.ok(whole.template.layout?.some(tile => tile.widgetId === "builtin:module-heatmap"));
  assert.ok(whole.template.widgets.some(widget => widget.id === coverage));
  const scope = drawer.getByRole("combobox", { name: "Export scope" });
  await scope.selectOption(handoffs);
  const single = await download();
  assert.deepEqual(single.template.widgets.map(widget => widget.id), [handoffs]);
  assert.match(single.name, /\.json$/);
  const [picker] = await Promise.all([page.waitForEvent("filechooser"), importJson.click()]);
  await picker.setFiles({ name: single.name, mimeType: "application/json", buffer: single.content });
  const conflicts = drawer.getByRole("group", { name: "Matching widgets" });
  await conflicts.getByText(handoffs, { exact: true }).waitFor();
  const actions = ["Skip", "Import as Copy", "Overwrite"].map(name => conflicts.getByRole("button", { name, exact: true }));
  await actions[1].scrollIntoViewIfNeeded();
  await fits(page, ...actions);
  await page.screenshot({ path: join(out, `widget-template-conflicts-${size}.png`) });
  await actions[1].click();
  await drawer.getByRole("button", { name: "Add Team handoffs copy", exact: true }).waitFor();
  assert.equal(await scope.getByRole("option", { name: "Team handoffs", exact: true }).getAttribute("value"), handoffs);
  assert.equal(await scope.getByRole("option", { name: "Team handoffs copy", exact: true }).getAttribute("value"), handoffs + "-copy");
  await drawer.getByText("Import complete.", { exact: true }).waitFor();
  console.log(`Widget template download, file import and conflict choices passed at ${size}`);
}

async function captureBoard(page: Page, size: string, out: string, name: string) {
  if (size !== "1280x800") return;
  assert.equal(await page.evaluate(() => devicePixelRatio), 2);
  await page.screenshot({ path: join(out, name + ".png") });
}

async function openWidgetMenu(page: Page, card: Locator) {
  const trigger = card.getByRole("button", { name: /^Widget actions: / });
  await trigger.click();
  const menu = page.getByRole("menu", { name: /^Widget actions: / });
  await menu.waitFor();
  return menu;
}

async function displayMode(page: Page, card: Locator, mode: string) {
  const label = "Show " + mode;
  const shortcut = card.getByRole("button", { name: label, exact: true });
  if (await shortcut.isVisible()) {
    await shortcut.click();
  } else {
    const menu = await openWidgetMenu(page, card);
    await menu.getByRole("menuitem", { name: "Display mode", exact: true }).click();
    await page.getByRole("menuitem", { name: label, exact: true }).click();
  }
}

async function checkHeaders(page: Page, grid: Locator) {
  const cards = grid.getByRole("article");
  for (const card of await cards.all()) {
    const title = card.locator("header h2");
    const bar = card.locator(".widget-actions");
    const titleBox = await bounds(title);
    const actionBox = await bounds(bar);
    assert.ok(titleBox.width > 0 && titleBox.x + titleBox.width <= actionBox.x + 1,
      "Reserve separate space for the widget title and its actions, including one-column widgets");
    assert.ok(await bar.evaluate(el => el.scrollWidth <= el.clientWidth + 1 && getComputedStyle(el).opacity === "1"));
    assert.ok(await card.locator("header").evaluate(el => el.scrollWidth <= el.clientWidth + 1));
    await card.hover();
    assert.equal((await bounds(title)).width, titleBox.width, "Hover must not change the title width");
    assert.equal((await bounds(bar)).width, actionBox.width, "Keep the action area the same width on hover");
  }
  assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth + 1));
  const longTitle = grid.locator(`[data-widget-id="${turnaround}"] h2`);
  assert.ok(await longTitle.evaluate(el => el.scrollWidth > el.clientWidth && getComputedStyle(el).textOverflow === "ellipsis"),
    "Truncate the long one-column title in its own space");
}

async function keyboardAction(page: Page, name: string) {
  const menu = page.getByRole("menu", { name: /^Widget actions: / });
  const item = menu.getByRole("menuitem", { name, exact: true });
  assert.ok(await item.isEnabled());
  const count = await menu.getByRole("menuitem").count();
  for (let i = 0; i < count && !await item.evaluate(el => document.activeElement === el); i++) {
    await page.keyboard.press("ArrowDown");
  }
  assert.ok(await item.evaluate(el => document.activeElement === el), "Reach " + name + " with the arrow keys");
  await page.keyboard.press("Enter");
  await menu.waitFor({ state: "detached" });
}

function cardPosition(card: Locator) {
  return card.evaluate(el => {
    const box = el.getBoundingClientRect();
    const grid = el.parentElement!.getBoundingClientRect();
    return [box.x - grid.x, box.y - grid.y];
  });
}

async function checkMenuHeader(menu: Locator) {
  const header = menu.locator(".context-menu-header");
  assert.match(await header.innerText(), /^(Row \d+, column \d+|Position \d+ of \d+) · 2 × 1$/);
  const contrast = await header.evaluate(menuHeaderContrast);
  assert.ok(contrast >= 4.5, `Menu summary contrast was ${contrast}:1`);
  return contrast;
}

async function checkKeyboardLayout(page: Page, home: Locator, grid: Locator, size: string, out: string) {
  const narrow = page.viewportSize()!.width < 900;
  const heat = grid.getByRole("article", { name: "Module heatmap" });
  const trigger = heat.getByRole("button", { name: "Widget actions: Module heatmap" });
  const menu = page.getByRole("menu", { name: /^Widget actions: / });
  const order = () => grid.getByRole("article").evaluateAll(cards => cards.map(card => card.getAttribute("data-widget-id")));
  const before = await order();
  const original = await cardPosition(heat);
  await trigger.focus();
  await page.keyboard.press("Enter");
  await menu.waitFor();
  const contrast = await checkMenuHeader(menu);
  await keyboardAction(page, narrow ? "Move later" : "Move right");
  await home.getByText('Moved "Module heatmap" · 1 step available', { exact: true }).waitFor();
  assert.deepEqual(await order(), [before[1], before[0], ...before.slice(2)]);
  assert.notDeepEqual(await cardPosition(heat), original, "A dense first-row move must change the onscreen card position");
  assert.ok(await trigger.evaluate(el => document.activeElement === el), "Return keyboard focus to the moved Widget");
  await page.keyboard.press("Enter");
  await menu.waitFor();
  await checkMenuHeader(menu);
  await fits(page, menu);
  await captureBoard(page, size, out, "widget-actions-menu");
  const wide = (await bounds(heat)).width;
  await keyboardAction(page, "Narrower");
  await home.getByText('Resized "Module heatmap" · 2 steps available', { exact: true }).waitFor();
  assert.ok((await bounds(heat)).width < wide);
  await captureBoard(page, size, out, "project-home-undo-bar");
  await home.getByRole("button", { name: "Undo (2)", exact: true }).click();
  await home.getByText('Moved "Module heatmap" · 1 step available', { exact: true }).waitFor();
  assert.equal((await bounds(heat)).width, wide);
  await home.getByRole("button", { name: "Undo (1)", exact: true }).click();
  await home.locator(".home-undo").waitFor({ state: "detached" });
  assert.deepEqual(await order(), before);
  assert.deepEqual(await cardPosition(heat), original);
  if (narrow) {
    const ci = grid.getByRole("article", { name: "CI health" });
    const initial = await cardPosition(ci);
    await openWidgetMenu(page, ci);
    assert.equal(await menu.getByRole("menuitem", { name: "Move right", exact: true }).count(), 0);
    await keyboardAction(page, "Move later");
    await home.getByText('Moved "CI health" · 1 step available', { exact: true }).waitFor();
    assert.notDeepEqual(await order(), before);
    assert.notDeepEqual(await cardPosition(ci), initial);
    await home.getByRole("button", { name: "Undo (1)", exact: true }).click();
    await home.locator(".home-undo").waitFor({ state: "detached" });
    assert.deepEqual(await order(), before);
    assert.deepEqual(await cardPosition(ci), initial);
  }
  console.log(`${size} passed dense keyboard swap, visible reorder, resize and undo; menu summary contrast ${contrast.toFixed(2)}:1`);
}

async function checkTooltip(page: Page, point: Locator, text: string) {
  await point.hover();
  const tip = page.getByRole("tooltip");
  await tip.waitFor();
  assert.equal(await tip.count(), 1);
  assert.equal(await tip.innerText(), text);
  await fits(page, tip);
  assert.ok(await tip.evaluate(el => {
    const style = getComputedStyle(el);
    if (style.fontSize !== style.getPropertyValue("--text-xs").trim()) return false;
    const rect = el.getBoundingClientRect();
    const header = document.querySelector(".home-header")!.getBoundingClientRect();
    if (rect.top < Math.max(44, header.bottom) || style.pointerEvents !== "none") return false;
    for (let parent = el.parentElement; parent; parent = parent.parentElement) {
      if (!/(hidden|clip|scroll|auto)/.test(getComputedStyle(parent).overflow)) continue;
      const box = parent.getBoundingClientRect();
      if (rect.left < box.left - 1 || rect.right > box.right + 1 || rect.top < box.top - 1 || rect.bottom > box.bottom + 1) return false;
    }
    return el.scrollWidth <= el.clientWidth + 1;
  }), "Keep the full tooltip inside every clipping boundary");
  return tip;
}

async function checkTooltipScroll(page: Page, point: Locator, tip: Locator) {
  await page.mouse.move(0, 0);
  await point.evaluate(el => { (el as HTMLElement).blur(); });
  await point.focus();
  await tip.waitFor();
  await point.evaluate(el => {
    const content = el.closest(".home-content")!;
    content.scrollTop += el.getBoundingClientRect().top - content.getBoundingClientRect().top - 12;
  });
  await page.waitForFunction(() => {
    const tip = document.querySelector('[role="tooltip"]');
    const header = document.querySelector(".home-header")!;
    return tip && tip.getBoundingClientRect().top >= Math.max(44, header.getBoundingClientRect().bottom);
  });
  await point.evaluate(el => {
    const content = el.closest(".home-content")!;
    content.scrollTop += el.getBoundingClientRect().bottom - content.getBoundingClientRect().top + 30;
  });
  assert.ok(await point.evaluate(el => el.getBoundingClientRect().bottom <= el.closest(".home-content")!.getBoundingClientRect().top));
  await tip.waitFor({ state: "detached" });
  await page.locator(".home-content").evaluate(el => { el.scrollTop = 0; });
}

async function checkCanvas(page: Page, size: string, out: string) {
  const home = page.getByRole("main", { name: "Project home" });
  const grid = home.getByRole("region", { name: "Widget canvas" });
  const heat = grid.getByRole("article", { name: "Module heatmap" });
  const locality = grid.getByRole("article", { name: "Change locality" });
  const debt = grid.getByRole("article", { name: "Debt overview" });
  const viewport = page.viewportSize()!;
  await heat.locator('table[data-mode="heatmap"] td').getByText("12").waitFor();
  await locality.locator('div[data-mode="line"] svg polyline').waitFor();
  assert.equal(await locality.locator(".widget-scale").innerText(), "1.67 modules");
  await checkHeaders(page, grid);
  await page.mouse.move(0, 0);
  const ci = grid.getByRole("article", { name: "CI health" });
  await checkKeyboardLayout(page, home, grid, size, out);
  await home.locator(".home-content").evaluate(el => el.scrollTop = 0);
  await page.mouse.move(0, 0);
  await captureBoard(page, size, out, "project-home-board");
  const linePoint = locality.locator('.widget-line .widget-point[role="img"]').first();
  const hit = await bounds(linePoint);
  assert.ok(hit.height >= 16 && hit.width >= 16, `Line point hit area is ${hit.width} × ${hit.height}`);
  const tip = await checkTooltip(page, linePoint, "May 4 · 1.6667 modules");
  const cardHeader = await bounds(locality.locator("header"));
  assert.ok((await bounds(tip)).y >= cardHeader.y + cardHeader.height, "Keep the data label clear of the card title");
  await captureBoard(page, size, out, "widget-chart-tooltip");
  await page.keyboard.press("Escape");
  await tip.waitFor({ state: "detached" });
  await page.mouse.move(0, 0);
  await linePoint.focus();
  await page.keyboard.press("Tab");
  await tip.filter({ hasText: "May 11 · 1 modules" }).waitFor();
  assert.ok(await locality.locator(".widget-point:focus-visible").evaluate(el => getComputedStyle(el).outlineOffset === "2px"));
  await fits(page, tip);
  await checkTooltip(page, heat.locator('td[tabindex="0"]').last(), "client · May 11 · 12");
  await page.keyboard.press("Escape");
  await tip.waitFor({ state: "detached" });
  await checkTooltipScroll(page, linePoint, tip);
  console.log(`${size} passed a ${hit.height}px line hit area, single cross-card tooltip, header clearance and offscreen dismissal`);
  await locality.getByText("33.3% scatter", { exact: true }).waitFor();
  assert.equal(await debt.getAttribute("data-status"), "warn");
  const progressItems = debt.locator('ul[data-mode="progress"] li.widget-progress-item');
  assert.equal(await progressItems.count(), 5);
  assert.equal(await progressItems.nth(1).getAttribute("data-tone"), "ok");
  assert.equal(await progressItems.nth(1).locator(".widget-progress-count").innerText(), "198/211");
  assert.equal(await progressItems.nth(3).getAttribute("data-tone"), "error");
  assert.equal(await progressItems.nth(3).locator(".widget-progress-count").innerText(), "2/1");
  const debtBody = debt.locator(".widget-body");
  assert.ok(await debtBody.evaluate(el => el.scrollHeight > el.clientHeight && el.scrollWidth <= el.clientWidth + 1),
    "Overflowing progress card should scroll vertically without horizontal overflow");
  await displayMode(page, debt, "kpi");
  await debt.locator('div[data-mode="kpi"] strong').getByText("274").waitFor();
  await displayMode(page, debt, "progress");
  await debt.locator('ul[data-mode="progress"]').waitFor();
  assert.equal(await gridColumns(grid), viewport.width < 900 ? 2 : 4);
  const empty = ci.locator(".widget-body .widget-empty");
  assert.equal(await empty.innerText(), missingCredentials, "A compact empty card must show the specific reason in its body");
  assert.equal(await ci.getByText(missingCredentials, { exact: true }).count(), 1);
  assert.ok(await empty.evaluate(el => {
    const range = document.createRange();
    range.selectNodeContents(el);
    const body = el.parentElement!;
    return range.getClientRects().length > 1 && body.scrollWidth <= body.clientWidth + 1 && body.scrollHeight <= body.clientHeight + 1;
  }), "The reason must wrap and fit inside the default one-cell card");
  await displayMode(page, locality, "bar");
  const firstBar = locality.locator('ul[data-mode="bar"] li').first();
  await firstBar.waitFor();
  assert.equal(await firstBar.locator("strong").innerText(), "1.67");
  await checkTooltip(page, firstBar.locator(".widget-point"), "May 4 · 1.6667 modules");
  await page.keyboard.press("Escape");
  await tip.waitFor({ state: "detached" });
  console.log(`Line, bar and heatmap tooltips fit the viewport and clipping ancestors at ${size}`);
  await displayMode(page, locality, "table");
  await locality.locator('table[data-mode="table"] td').getByText("May 11").waitFor();
  const open = home.getByRole("button", { name: "+ Add Widget" });
  await open.click();
  const drawer = page.getByRole("dialog", { name: "Widget library" });
  await drawer.getByText("Protocol docs & traceability").waitFor();
  await drawer.getByRole("button", { name: "Add Protocol docs & traceability" }).waitFor();
  await drawer.getByRole("button", { name: "Add Team handoffs" }).waitFor();
  await drawer.getByRole("button", { name: "Add File churn" }).click();
  await drawer.getByRole("button", { name: "Remove File churn" }).waitFor();
  await checkTemplates(page, drawer, size, out);
  await fits(page, drawer);
  await page.screenshot({ path: join(out, `widget-library-${size}.png`) });
  await drawer.getByRole("button", { name: "Close widget library" }).click();
  const churn = grid.getByRole("article", { name: "File churn" });
  await churn.getByText("README.md").waitFor();
  await (await openWidgetMenu(page, churn)).getByRole("menuitem", { name: "Remove from board", exact: true }).click();
  await churn.waitFor({ state: "detached" });
  await open.click();
  await drawer.getByRole("button", { name: "Add File churn" }).waitFor();
  await page.keyboard.press("Escape");
  await drawer.waitFor({ state: "detached" });
  assert.ok(await open.evaluate(el => document.activeElement === el), "Restore focus to Add Widget after dismissing the Widget library.");

  const wide = viewport.width < 900 ? { width: 1280, height: 800 } : viewport;
  await page.setViewportSize(wide);
  const horizontal = ((await bounds(grid)).width + 12) / 4;
  const row = 148;
  const resize = heat.locator(".widget-resize");
  const initial = await bounds(heat);
  await gesture(page, resize, horizontal, 0, false, "3 × 1");
  assert.equal((await bounds(heat)).width, initial.width);
  await gesture(page, heat.locator("header"), horizontal * 2, 0, false);
  assert.equal((await bounds(heat)).x, initial.x);
  await gesture(page, heat.locator("header"), 0, 3 * row, true);
  await gesture(page, heat.locator("header"), 0, row, true);
  assert.ok(Math.abs((await bounds(heat)).y - (await bounds(locality)).y - 4 * row) < 2);
  await gesture(page, resize, horizontal * 2, row, true, "4 × 2");
  const resized = await bounds(heat);
  assert.ok(Math.abs(resized.width - (await bounds(grid)).width) < 2);
  assert.equal(resized.height, 284);
  await page.reload();
  await page.locator(".tree-project-row").click();
  await heat.waitFor();
  assert.equal((await bounds(heat)).height, resized.height);
  assert.ok(Math.abs((await bounds(heat)).y - (await bounds(locality)).y - 4 * row) < 2);
  await page.setViewportSize({ width: 800, height: 600 });
  assert.equal(await gridColumns(grid), 2);
  assert.ok(Math.abs((await bounds(heat)).width - (await bounds(grid)).width) < 2);
  assert.ok(Math.abs((await bounds(heat)).y - (await bounds(grid.locator(`[data-widget-id="${turnaround}"]`))).y - row) < 2);
  assert.ok(Math.abs((await bounds(debt)).y - (await bounds(locality)).y - row) < 2);
  assert.equal(await resize.isVisible(), false);
  assert.ok(await home.locator(".home-content").evaluate(el => el.scrollWidth <= el.clientWidth + 1));
  assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth + 1));
  await page.setViewportSize(wide);
  assert.equal(await gridColumns(grid), 4);
  assert.ok(Math.abs((await bounds(heat)).y - (await bounds(locality)).y - 4 * row) < 2);
  await home.getByText(/^Project configuration changed · \d+ steps available$/).waitFor();
  await home.getByRole("button", { name: /^Undo \(\d+\)$/ }).click();
  await page.waitForFunction(() => document.querySelector<HTMLElement>('[data-widget-id="builtin:module-heatmap"]')?.offsetHeight === 136);
  assert.ok(Math.abs((await bounds(heat)).width - initial.width) < 2);
  const firstPass = grid.getByRole("article", { name: "PR first pass" });
  await firstPass.locator('.widget-line .widget-point[role="img"]').first().waitFor();
  await displayMode(page, firstPass, "kpi");
  const headline = firstPass.getByText("50%", { exact: true });
  await headline.scrollIntoViewIfNeeded();
  const fontSize = () => headline.evaluate(el => parseFloat(getComputedStyle(el).fontSize));
  const compactFont = await fontSize();
  const health = firstPass.getByRole("img");
  const color = () => health.evaluate(el => getComputedStyle(el).color);
  assert.equal(await health.getAttribute("aria-label"), "Warning");
  const colors = [await color()];
  await firstPass.getByText("Median rework: 1 round").waitFor();
  await firstPass.getByText("Comment mode", { exact: true }).waitFor();
  await gesture(page, firstPass.locator(".widget-resize"), 0, row, true, "2 × 2");
  assert.ok(await fontSize() > compactFont, "The KPI headline grows on a two-row card");
  await page.setViewportSize(viewport);
  assert.ok(await fontSize() > compactFont);
  await headline.scrollIntoViewIfNeeded();
  await fits(page, headline);
  const refresh = home.getByRole("button", { name: "Refresh hosting metrics" });
  for (const [status, value] of [["Healthy", "75%"], ["Unhealthy", "20%"], ["Neutral", "No review records were found."]]) {
    await refresh.click();
    await firstPass.getByRole("img", { name: status, exact: true }).waitFor();
    await firstPass.getByText(value, { exact: true }).waitFor();
    colors.push(await color());
  }
  assert.equal(new Set(colors).size, 4);
  assert.equal(await home.getByRole("alert").count(), 0);
  console.log(`Widget canvas, responsive coordinates, library, KPI health, headline resizing and hosting refresh passed at ${size}`);
}

async function checkApprovals(page: Page, home: Locator, size: string, out: string) {
  const bar = home.getByRole("region", { name: "Pending Approval" });
  const coverageRequest = bar.getByRole("group", { name: "Coverage" });
  const auditRequest = bar.getByRole("group", { name: "Audit" });
  await coverageRequest.waitFor();
  assert.equal(await coverageRequest.locator("code").textContent(), preview);
  assert.ok((await bounds(bar)).y < (await bounds(home.getByRole("region", { name: "Widget canvas" }))).y);
  await fits(page, bar, coverageRequest.getByRole("button", { name: "Approve & Run" }));
  const task = home.getByRole("button", { name: "+ New Widget Task" });
  await fits(page, task);
  await task.click();
  const draft = page.getByRole("region", { name: "Session Widget task" });
  const conversation = draft.getByRole("region", { name: "Manager conversation" });
  const prompt = draft.getByRole("textbox", { name: "Message to Manager" });
  await prompt.waitFor();
  assert.ok(await usesColorToken(page.locator(".task-status.progress-idle"), "color", "--dim-foreground"),
    "Use the dim foreground for the Idle task icon");
  assert.match(await prompt.inputValue(), /quality board/i);
  const archiveDraft = await taskMenuItem(page, "Archive draft");
  await archiveDraft.click({ trial: true });
  await page.keyboard.press("Escape");
  const pending = conversation.getByRole("region", { name: "Pending Approval" });
  assert.equal(await pending.locator("code").textContent(), preview);
  assert.equal(await pending.getByRole("group", { name: "Audit" }).count(), 0);
  const approve = pending.getByRole("button", { name: "Approve & Run" });
  await approve.scrollIntoViewIfNeeded();
  await fits(page, approve);
  await page.screenshot({ path: join(out, `session-widget-approval-${size}.png`) });
  await approve.click();
  await pending.waitFor({ state: "detached" });
  await page.locator(".tree-project-row").click();
  await auditRequest.waitFor();
  assert.equal(await coverageRequest.count(), 0);
  await auditRequest.getByRole("button", { name: "Decline" }).click();
  await bar.waitFor({ state: "detached" });
  const success = page.locator(".collector-approval-toasts").filter({ hasText: "Declined collector" });
  await success.waitFor();
  await home.getByRole("button", { name: "+ Add Widget" }).click();
  const library = page.getByRole("dialog", { name: "Widget library" });
  await library.locator(".collector-approval-toasts").waitFor();
  await library.locator('input[type="file"]').setInputFiles({ name: "invalid.json", mimeType: "application/json", buffer: Buffer.from("{") });
  await library.getByRole("alert").filter({ hasText: "Choose a valid JSON file." }).waitFor();
  assert.equal(await success.count(), 1, "Exercise an active approval toast before its expiry");
  assert.equal(await success.isVisible(), false, "A template error takes priority over the approval toast in the modal");
  await library.getByRole("button", { name: "Close widget library" }).click();
  const card = home.getByRole("article", { name: "Coverage" });
  await card.getByText("8/10").waitFor();
  await (await openWidgetMenu(page, card)).getByRole("menuitem", { name: "Refresh", exact: true }).click();
  await card.getByText("9/10").waitFor();
  await success.waitFor({ state: "detached", timeout: 5000 });
  console.log(`${size} passed approval toast expiry and alert priority inside the Widget library`);
}

async function check(page: Page, size: string, out: string) {
  const toggle = page.getByRole("button", { name: "Toggle Running tasks" });
  const home = page.locator("main[aria-label='Project home']");
  const session = page.locator(".tree-task-row").first();
  await session.waitFor();
  await toggle.click();
  assert.equal(await session.count(), 0);
  assert.equal(await home.count(), 0);
  await toggle.click();
  await session.waitFor();
  await page.locator(".tree-project-row").click();
  await home.waitFor();
  const header = page.locator(".project-focus-header .tree-project-header");
  const project = header.locator(".tree-project-row");
  assert.equal(await project.getAttribute("aria-current"), "page");
  await page.mouse.move(0, 0);
  assert.equal(await header.getByRole("button").count(), 2, "Keep only the Project name and menu in the header");
  for (const action of [null, "Project actions: Troupe"]) {
    if (action) await header.getByRole("button", { name: action }).hover();
    assert.equal(await header.evaluate(el => getComputedStyle(el).backgroundColor), "rgba(0, 0, 0, 0)",
      "Keep the Project header transparent on " + (action ?? "Project home"));
    assert.ok(await usesColorToken(project, "backgroundColor", "--sidebar-accent"), "Highlight only the current Project name");
  }
  console.log(size + " passed independent Project home and action hover backgrounds");
  const editBranch = home.getByRole("button", { name: "Edit integration branch" });
  const editTeam = home.getByRole("button", { name: "Edit team" });
  await home.getByText("/workspace/troupe", { exact: true }).waitFor();
  assert.match(await home.innerText(), /dev-box/i);
  assert.match(await home.innerText(), /online/i);
  await fits(page, editBranch, editTeam);
  await checkSidebarFooter(page);
  await page.screenshot({ path: join(out, `project-home-${size}.png`) });

  await editBranch.click();
  await home.getByRole("textbox", { name: "Integration branch" }).fill("release");
  await home.getByRole("button", { name: "Save branch" }).click();
  await editBranch.filter({ hasText: "release" }).waitFor();
  await home.getByText("Updated integration branch · 1 step available", { exact: true }).waitFor();
  const undo = home.getByRole("button", { name: "Undo (1)", exact: true });
  await fits(page, undo);
  await undo.click();
  await editBranch.filter({ hasText: "main" }).waitFor();
  await editTeam.click();
  const panel = page.getByRole("dialog", { name: "Edit project team" });
  const managers = panel.getByRole("combobox", { name: "Manager", exact: true });
  const warning = panel.getByText(/saving creates a private team/i);
  await warning.waitFor();
  const primaryModel = panel.getByRole("button", { name: "RD model 1", exact: true });
  const fallbackModel = panel.getByRole("button", { name: "RD model 2", exact: true });
  const addFallback = panel.getByRole("button", { name: "Add RD fallback model", exact: true });
  assert.equal(await primaryModel.locator(".flag-chip").innerText(), "-p custom");
  assert.equal(await fallbackModel.locator(".flag-chip").count(), 0);
  await fits(page, panel, managers, warning, primaryModel, fallbackModel, addFallback, panel.getByRole("button", { name: "Save team" }));
  await checkTeamOverflow(panel);
  await checkRegionContrast(panel, `${size}-team-panel`);
  await primaryModel.hover();
  await checkRegionContrast(primaryModel, `${size}-team-trigger-hover`);
  await page.mouse.move(0, 0);
  await page.screenshot({ path: join(out, `project-home-team-${size}.png`) });
  await primaryModel.click();
  const listbox = page.getByRole("listbox", { name: "RD model 1", exact: true });
  await listbox.waitFor();
  assert.equal(await listbox.locator(".flag-chip").innerText(), "-p custom");
  await listbox.getByText("Codex · custom", { exact: true }).waitFor();
  await fits(page, listbox);
  await checkRegionContrast(listbox, `${size}-team-popover`);
  await page.screenshot({ path: join(out, `project-home-team-open-${size}.png`) });
  await page.keyboard.press("Escape");
  await listbox.waitFor({ state: "detached" });
  assert.ok(await panel.isVisible(), "First Escape must close only the ModelCombobox popover");
  if (size === "800x600") {
    const resizer = page.getByRole("separator", { name: "Resize sidebar", exact: true });
    await resizer.focus();
    await page.keyboard.press("Home");
    assert.equal(await resizer.getAttribute("aria-valuenow"), "200");
    await fits(page, panel, primaryModel, fallbackModel, addFallback);
    await checkTeamOverflow(panel);
    await checkRegionContrast(panel, `${size}-200px-team-panel`);
    await page.screenshot({ path: join(out, `project-home-team-${size}-200px.png`) });
    await resizer.focus();
    await page.keyboard.press("Enter");
  }
  await managers.selectOption("manager:qa");
  assert.equal(await warning.count(), 0);
  await page.keyboard.press("Escape");
  await panel.waitFor({ state: "detached" });
  await page.getByRole("button", { name: "New task in Troupe" }).click();
  await page.getByRole("dialog", { name: /New task/ }).waitFor();
  await page.keyboard.press("Escape");
  await home.waitFor();
  await checkApprovals(page, home, size, out);
  await checkCanvas(page, size, out);
  await home.getByRole("button", { name: "+ Add Widget" }).click();
  const fromLibrary = page.getByRole("dialog", { name: "Widget library" }).getByRole("button", { name: "+ New Widget Task" });
  await fromLibrary.scrollIntoViewIfNeeded();
  await fits(page, fromLibrary);
  await fromLibrary.click();
  const nextDraft = page.locator('[data-quote-session="session:widget-2"]');
  await nextDraft.waitFor();
  assert.match(await nextDraft.getByRole("textbox", { name: "Message to Manager" }).inputValue(), /quality board/i);
  assert.equal(await nextDraft.getByRole("region", { name: "Pending Approval" }).count(), 0);
  await home.waitFor({ state: "detached" });
  console.log(`Project home, team editor, branch save and undo passed at ${size}`);
}

eachWindow(stage, check, undefined, undefined, 2).catch(error => { console.error(error); process.exitCode = 1; });
