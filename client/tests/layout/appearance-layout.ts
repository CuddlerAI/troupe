import assert from "node:assert/strict";
import { join } from "node:path";
import type { Locator, Page } from "playwright-core";
import type { BrowserPreference, BrowserPreferenceApi } from "../../src/browser-preference-api";
import type { ProjectBoardState } from "../../src/generated/contract";
import { developmentWorkflow } from "../board-workflows";
import { ciHealth } from "../ci-health";
import { sessionScenario } from "../session-scenario";
import { pane } from "../terminal-scenario";
import { checkUiBaseline, eachWindow, usesColorToken } from "./browser";
import { checkRailFooter } from "./desktop-updates";
import { showcaseScenario } from "./workspace-showcase";

function scenario() {
  const task = sessionScenario();
  task.start();
  const control = showcaseScenario(task, {
    machine: "gpu-box-01-prod-01-accelerator-remote-machine",
    model: "gpt-5.4-codex-2026-03-05-extra-long-context",
  });
  const rd = { ...pane("pane:rd", "rd", "primary/t1"), role: { roleId: "role:rd", agent: "rd" },
    state: { kind: "known", activity: { kind: "working" } } as const };
  task.arrange([rd], { kind: "leaf", paneId: rd.id });
  const events = developmentWorkflow(rd.sessionId, task.managerId).slice(0, 5);
  control.setBoard(rd.sessionId, { items: [events[1].itemAfter!], events,
    summary: { latestKind: "dispatched", latestTitle: "Preserve request identity", doneCount: 0, totalCount: 1 } });
  const { team } = task.updateWorktree({}).frozenTeam;
  const board: ProjectBoardState = {
    projectId: task.projectId, revision: 1, undoDepth: 0, integrationBranch: "main", customWidgets: [], approvals: [], diagnostics: {},
    teams: [team], managers: [{ id: task.managerId, projectId: task.projectId,
      config: { name: "Product Manager", scope: "Delivery", handbook: "", cliOrder: ["cli-profile:dev"], defaultTeamId: team.id } }],
    widgets: [
      { id: "builtin:module-heatmap", title: "Module heatmap", modes: ["heatmap"] },
      { id: "builtin:change-locality", title: "Change locality", modes: ["line"] },
      { id: "builtin:ci-health", title: "CI health", modes: ["kpi", "line", "bar", "table"] },
    ],
    layout: [
      { widgetId: "builtin:ci-health", mode: "bar", x: 0, y: 0, w: 2, h: 2 },
      { widgetId: "builtin:module-heatmap", mode: "heatmap", x: 2, y: 0, w: 2, h: 1 },
      { widgetId: "builtin:change-locality", mode: "line", x: 2, y: 1, w: 2, h: 1 },
    ],
    snapshots: {
      "builtin:module-heatmap": { status: "neutral", heatmap: { cols: ["Dec 1", "Dec 8", "Dec 15", "Dec 22"],
        rows: [{ name: "client", vals: [4, 8, 0, 12] }, { name: "trp", vals: [12, 2, 7, 5] }] } },
      "builtin:change-locality": { status: "neutral", series: { unit: "modules",
        points: [{ x: "Dec 1", y: 4 }, { x: "Dec 8", y: 6 }, { x: "Dec 15", y: 3 }, { x: "Dec 22", y: 2 }] } },
      "builtin:ci-health": ciHealth,
    },
  };
  control.handle("projectBoard.get", () => board);
  control.handle("projectBoard.setLayout", ({ layout }) => {
    board.layout = layout;
    board.revision++;
    return board;
  });
  return control;
}

async function setup(page: Page) {
  await page.emulateMedia({ colorScheme: "light", reducedMotion: "reduce" });
  await page.addInitScript(() => {
    let value: BrowserPreference = { mode: "external", externalBrowser: { kind: "system" } };
    const apps = [
      { id: "chrome", name: "Google Chrome", shortName: "Chrome", path: "/Applications/Google Chrome.app" },
      { id: "safari", name: "Safari", shortName: "Safari", path: "/System/Volumes/Preboot/Cryptexes/App/System/Applications/Safari.app" },
      { id: "dia", name: "Dia", shortName: "Dia", path: "/Applications/Dia.app" },
    ];
    const browserPreference: BrowserPreferenceApi = {
      read: () => value,
      save(next) { value = next; return true; },
      async rescan() {
        const installed = document.body.dataset.uninstalled ? apps.slice(1) : apps;
        const browser = value.externalBrowser;
        return { installed, systemName: "Safari", available: browser.kind !== "detected" || installed.some(app => app.id === browser.id) };
      },
      checkPath: path => path.endsWith(".app"),
      pickCustomApp: async () => "/Users/developer/Applications/Preview Builds/Development and Testing/Browser Preview.app",
      openExternal: async () => ({ ok: true, usedFallback: false }),
      onOpenFailure: () => () => {},
    };
    Object.assign(window, { browserPreference, windowChrome: { platform: "darwin", isFullScreen: async () => false, onFullScreenChange: () => () => {} } });
    document.addEventListener("DOMContentLoaded", () => {
      document.body.dataset.initialTheme = document.documentElement.dataset.theme;
      window.troupe.panes.attach = (request, events) => {
        queueMicrotask(() => {
          events.paint(request.cols, request.rows);
          const screen = "\x18\x1b[!p$ npm test\r\n\x1b[32mPASS\x1b[0m  Navigation\r\n\x1b[36mReady for review\x1b[0m\r\n$ \x1b[?9001l";
          events.data(new TextEncoder().encode(screen), performance.now());
        });
        return { input() {}, resize() {}, focus() {}, credit() {}, resync() {}, close() {} };
      };
    });
  });
}

async function checkBrowserSettings(page: Page, size: string, out: string) {
  const nav = page.locator(".settings-nav-list");
  const item = nav.getByRole("button", { name: /^Browser/ });
  const panel = page.getByLabel("Settings: Browser");
  const summary = item.locator(".settings-nav-right");
  const content = panel.locator(".scroll-pane");
  const choices = panel.getByRole("radiogroup");
  const rescan = panel.locator(".settings-card-head").getByRole("button", { name: "Rescan" });
  assert.equal(await item.count(), 1, "Place Browser in Settings navigation");
  await item.click();
  assert.equal(await summary.textContent(), "System");
  for (const theme of ["dark", "light"] as const) {
    const shot = async (scene: string) => {
      await page.mouse.move(0, 0);
      const label = "browser-" + size + "-" + theme + "-" + scene;
      await checkUiBaseline(page, label);
      const clipped = await panel.evaluate(el => [...el.querySelectorAll(
        ".settings-surface-card, button, .settings-row, .row-copy, .badge, .browser-editor-row, .settings-card-head",
      )].filter(control => control.scrollWidth > control.clientWidth + 1 || control.scrollHeight > control.clientHeight + 1
        || control.getBoundingClientRect().right > innerWidth).map(control => control.className + " " + control.textContent));
      assert.deepEqual(clipped, [], "Keep the Browser controls readable at " + label);
      assert.ok(await item.evaluate(el => [...el.querySelectorAll(".settings-nav-label, .settings-nav-right")].every(
        part => part.scrollWidth <= part.clientWidth + 1)), "Keep the Browser label and summary visible");
      await page.screenshot({ path: join(out, label + ".png"), animations: "disabled" });
    };
    await page.emulateMedia({ colorScheme: theme });
    await page.locator('html[data-theme="' + theme + '"]').waitFor();
    await panel.getByRole("button", { name: "External browser", exact: true }).click();
    await choices.getByRole("radio", { name: "Google Chrome" }).check();
    assert.equal(await summary.textContent(), "Chrome");
    await content.evaluate(el => el.scrollTop = 0);
    const columns = await panel.locator(".browser-modes").evaluate(el =>
      new Set([...el.children].map(child => child.getBoundingClientRect().left)).size);
    assert.equal(columns, size === "800x600" ? 1 : 2);
    await shot("modes");

    await panel.getByRole("button", { name: "Troupe split pane" }).click();
    assert.equal(await summary.textContent(), "Split pane");
    await page.evaluate(() => { document.body.dataset.uninstalled = "true"; });
    await rescan.click();
    await panel.getByRole("alert").waitFor();
    assert.ok(await choices.getByRole("radio", { name: "Google Chrome" }).isChecked());
    assert.match(await summary.innerText(), /Missing/);
    await choices.getByText("Not found").evaluate(el => el.closest(".settings-row")!.scrollIntoView({ block: "nearest" }));
    await shot("missing");

    await panel.getByRole("button", { name: "Reset to System default" }).click();
    await page.evaluate(() => { delete document.body.dataset.uninstalled; });
    await rescan.click();
    await choices.getByRole("radio", { name: "Custom application…" }).check();
    await panel.getByRole("button", { name: "Choose app…" }).click();
    await panel.getByRole("button", { name: "Apply" }).click();
    await panel.getByText("Browser Preview", { exact: true }).waitFor();
    await content.evaluate(el => el.scrollTop = el.scrollHeight);
    await shot("custom");
  }
  await choices.getByRole("radio", { name: "System default" }).check();
  await panel.getByRole("button", { name: "External browser", exact: true }).click();
}

async function checkCards(panel: Locator) {
  const narrow = await panel.locator(".appearance-card").first().evaluate(el => el.clientWidth <= 600);
  const groups = panel.locator(".appearance-cards");
  assert.deepEqual(await groups.evaluateAll(nodes => nodes.map(group =>
    new Set([...group.children].map(button => button.getBoundingClientRect().left)).size)),
    narrow ? [1, 1] : [3, 2], "Stack both sets of choices in narrow windows and keep them side by side otherwise");
  assert.equal(await groups.locator('button[aria-pressed="true"] .badge-green').count(), 2);
  assert.equal(await groups.locator('button[aria-pressed="false"] .badge-green').count(), 0);
  const failures = await panel.evaluate(el => [...el.querySelectorAll(".settings-surface-card, button, .appearance-line, .settings-xs-copy")].filter(item => {
    const rect = item.getBoundingClientRect();
    return !rect.width || !rect.height || rect.left < 0 || rect.right > innerWidth
      || item.scrollWidth > item.clientWidth + 1 || item.scrollHeight > item.clientHeight + 1;
  }).map(item => item.className + " " + item.textContent));
  assert.deepEqual(failures, [], "Keep both Appearance sections readable without clipping their controls");
}

async function checkSurfaceContrast(page: Page, match: boolean) {
  const minimum = await page.evaluate(match => {
    const ctx = document.createElement("canvas").getContext("2d", { willReadFrequently: true })!;
    const root = getComputedStyle(document.documentElement);
    function luminance(color: string) {
      if (!CSS.supports("color", color)) throw Error("Missing surface color: " + color);
      ctx.fillStyle = color;
      ctx.fillRect(0, 0, 1, 1);
      const [r, g, b] = Array.from(ctx.getImageData(0, 0, 1, 1).data, channel => {
        const c = channel / 255;
        return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
      });
      return 0.2126 * r + 0.7152 * g + 0.0722 * b;
    }
    function contrast(text: string, surface: string) {
      const a = luminance(text), b = luminance(surface);
      return (Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05);
    }
    const ansi = ["black", "red", "green", "yellow", "blue", "magenta", "cyan", "white"];
    const colors = match ? ["fg", ...ansi, ...ansi.map(name => "bright-" + name)] : ["fg"];
    const terminal = colors.map(name => contrast(root.getPropertyValue("--terminal-" + name), root.getPropertyValue("--terminal-bg")));
    const pcb = [...document.querySelectorAll(".pcb-chip text")].map(text => {
      const background = text.closest(".pcb-bubble")?.querySelector("rect") ?? text.closest(".pcb-chip")!.querySelector(".pcb-chip-body")!;
      return contrast(getComputedStyle(text).fill, getComputedStyle(background).fill);
    });
    const summary = { terminal: Math.min(...terminal), pcb: Math.min(...pcb), labels: pcb.length };
    if (!match) return summary;

    const bot = [...document.querySelectorAll(".pcb-chip g path[stroke]")].map(path => {
      const chip = path.closest(".pcb-chip")!.querySelector(".pcb-chip-body")!;
      const stroke = getComputedStyle(path).stroke;
      const bg = getComputedStyle(chip).fill;
      const ratio = contrast(stroke, bg);
      if (ratio < 3) {
        throw Error(`PixelBot stroke ${stroke} on ${bg} lacks contrast in light PCB blueprint; route bot colors through --pcb-bot-* tokens`);
      }
      return ratio;
    });
    if (!bot.length) throw Error("Include PixelBot paths in the PCB contrast fixture");
    const tokens = Array.from(root);
    const fills = tokens.filter(name => /^--pcb-chip(-\w+)?-fill$/.test(name));
    const parts = tokens.filter(name => name.startsWith("--pcb-bot-") && name !== "--pcb-bot-body");
    if (!parts.length || !fills.length) throw Error("Define --pcb-bot-* and --pcb-chip-*-fill colors for the blueprint");
    for (const part of parts) for (const fill of fills) {
      if (contrast(root.getPropertyValue(part), root.getPropertyValue(fill)) < 3) {
        throw Error(`Increase ${part} contrast on ${fill} to at least 3:1 in the light PCB blueprint`);
      }
    }
    return { ...summary, bot: Math.min(...bot), paths: bot.length, combinations: parts.length * fills.length };
  }, match);
  assert.ok(minimum.labels && minimum.terminal >= 4.5 && minimum.pcb >= 4.5, "Check terminal and PCB text contrast: " + JSON.stringify(minimum));
  console.log("Terminal and PCB minimum contrast", JSON.stringify(minimum));
}

const variants = ["light-island", "light-match", "dark"] as const;

async function checkCiLayout(card: Locator, mode: "bar" | "line", width: number, height: number) {
  assert.equal(await card.locator(".widget-sample").isVisible(), width === 2 || height === 2);
  assert.equal(await card.getByText(ciHealth.kpi.secondarySub, { exact: true }).isVisible(), height === 2);
  assert.ok(await card.evaluate((el, { mode, width }) => {
    const body = el.querySelector(".widget-body")!;
    const plot = el.querySelector(mode === "bar" ? ".widget-stacks" : ".widget-line")!.getBoundingClientRect();
    const numbers = [...el.querySelectorAll(".widget-metrics strong")].map(node => node.getBoundingClientRect());
    const contained = [...el.querySelectorAll(".widget-body, .widget-metrics, .widget-metrics *, .widget-stacks, .widget-point")].every(node =>
      node.scrollWidth <= node.clientWidth + 1 && node.scrollHeight <= node.clientHeight + 1);
    if (!contained || plot.height < 24 || numbers.length !== 2 || numbers.some(n => !n.height)) return false;
    if (width === 1) {
      const columns = [...el.querySelectorAll(".widget-metrics > div")];
      const blocks = columns.map(column => column.getBoundingClientRect());
      return numbers[0].top === numbers[1].top && plot.width >= body.clientWidth - 1
        && blocks.length === 2 && blocks[0].right <= blocks[1].left && columns.every((column, i) => {
          const block = blocks[i];
          const text = [...column.querySelectorAll("strong, span")].map(node => node.getBoundingClientRect()).filter(r => r.height);
          return block.bottom <= plot.top && text.every((r, j) =>
            r.left >= block.left && r.right <= block.right && r.top >= block.top && r.bottom <= block.bottom
            && text.slice(0, j).every(prev => prev.bottom <= r.top || prev.right <= r.left));
        });
    }
    return numbers[0].bottom <= numbers[1].top && numbers.every(n => n.right < plot.left);
  }, { mode, width }), `Keep both CI ${mode} metrics in separate blocks without overlap or overflow in the ${width}x${height} card`);
}

async function checkCiBars(card: Locator, width: number, height: number) {
  const points = card.locator(".widget-stacks .widget-point");
  assert.equal(await points.count(), ciHealth.series.points.length);
  assert.ok(await usesColorToken(points.first().locator(".widget-exec"), "backgroundColor", "--green"));
  assert.ok(await usesColorToken(points.nth(1).locator(".widget-exec"), "backgroundColor", "--red"));
  assert.ok(await usesColorToken(card.locator(".widget-metrics strong").first(), "color", "--red"));
  assert.equal(await card.locator(".widget-legend").isVisible(), height === 2);
  assert.equal(await card.locator(".widget-axis").isVisible(), height === 2);
  assert.equal(await card.getByText("Q 19.6m", { exact: true }).isVisible(), width === 2 && height === 1);
  await checkCiLayout(card, "bar", width, height);
}

async function check(page: Page, size: string, out: string) {
  const html = page.locator("html");
  const settings = page.getByRole("button", { name: "Settings", exact: true });
  const nav = page.locator(".settings-nav-list");
  const item = nav.getByRole("button", { name: /^Appearance/ });
  const panel = page.getByLabel("Settings: Appearance");
  const back = page.getByRole("button", { name: "Back to app" });
  const palette = page.getByRole("dialog", { name: "Command palette" });
  const search = palette.getByRole("combobox", { name: "Search workspace" });
  const narrow = size === "800x600";
  const shot = async (variant: string, scene: string) => {
    await page.mouse.move(0, 0);
    const label = "appearance-" + size + "-" + variant + "-" + scene;
    await checkUiBaseline(page, label);
    await page.screenshot({ path: join(out, label + ".png"), animations: "disabled" });
  };
  const choose = async (variant: typeof variants[number]) => {
    const theme = variant === "dark" ? "Dark" : "Light";
    const match = variant === "light-match";
    await settings.click();
    await item.click();
    await panel.getByRole("button", { name: theme, exact: true }).click();
    await panel.getByRole("button", { name: match ? "Match theme" : "Keep dark" }).click();
    assert.equal(await html.getAttribute("data-theme"), theme.toLowerCase());
    assert.equal(await html.getAttribute("data-terminal-surface"), match ? "match-theme" : "dark-island");
    assert.equal(await item.locator(".settings-nav-right").textContent(), theme);
    const strip = panel.locator('[aria-label="Light"] .appearance-mini > span:last-child i:last-child');
    assert.ok(await usesColorToken(strip, "backgroundColor", match ? "--preview-console-light" : "--preview-console"),
      "Update the Light preview when the terminal surface changes");
  };

  assert.equal(await page.locator("body").getAttribute("data-initial-theme"), "light");
  await settings.waitFor();
  if (narrow) await page.getByRole("separator", { name: "Resize sidebar", exact: true }).press("Home");
  const width = (await page.locator("aside.sidebar").boundingBox())!.width;
  if (narrow) assert.equal(width, 200);
  await checkRailFooter(page, width);
  await settings.click();
  await checkBrowserSettings(page, size, out);
  await item.click();
  for (const theme of ["Dark", "Light"]) {
    await page.emulateMedia({ colorScheme: theme === "Dark" ? "dark" : "light" });
    await panel.getByText("Following OS · " + theme).waitFor();
    assert.equal(await item.locator(".settings-nav-right").textContent(), "Auto");
    assert.equal(await html.getAttribute("data-theme"), theme.toLowerCase());
  }
  await back.click();
  await page.getByRole("button", { name: "Toggle Workspace navigation team" }).click();
  await page.getByTitle(/^rd · /).click();
  const terminal = page.locator('.pane-screen[data-pane-input="pane:rd"] .xterm');
  const viewport = terminal.locator(".xterm-scrollable-element");
  await terminal.waitFor();
  for (const variant of variants) {
    await choose(variant);
    await panel.locator(".scroll-pane").evaluate(el => el.scrollTop = 0);
    await checkCards(panel);
    await shot(variant, "settings");
    const openPalette = panel.getByRole("button", { name: "Open ⌘K" });
    if (narrow) assert.ok(await openPalette.evaluate(el => el.getBoundingClientRect().bottom <= innerHeight),
      "Keep quick switching visible at 800×600 with a 200px sidebar");
    await openPalette.click();
    await search.fill("theme");
    assert.deepEqual(await palette.locator(".palette-option-name").allTextContents(),
      ["Theme: Light", "Theme: Dark", "Theme: Auto (Follow System)"]);
    await page.keyboard.press("Escape");
    await palette.waitFor({ state: "detached" });
    await nav.getByRole("button", { name: /Control Plane/ }).click();
    const system = page.getByLabel("Settings: Control Plane & Updates");
    await system.waitFor();
    assert.equal(await system.locator(".appearance-card").count(), 0);
    await shot(variant, "control-plane");
    await back.click();
    await terminal.waitFor();
    await checkRailFooter(page, width);
    assert.equal(await page.locator(".appearance-trigger").count(), 0);
    assert.ok(await usesColorToken(viewport, "backgroundColor", "--terminal-bg"));
    assert.equal(await viewport.evaluate(node => getComputedStyle(node).backgroundColor),
      variant === "light-match" ? "rgb(250, 250, 250)" : "rgb(7, 7, 7)");
    await shot(variant, "chat-terminal");
    if (variant === "light-match") {
      const mounted = await terminal.elementHandle();
      for (const theme of ["Dark", "Light"]) {
        await settings.focus();
        await page.keyboard.press("Meta+k");
        await search.fill("theme");
        await palette.getByText("Theme: " + theme, { exact: true }).click();
        assert.ok(await mounted.evaluate(el => el.isConnected), "Switching theme must preserve the live xterm instance");
        assert.equal(await html.getAttribute("data-theme"), theme.toLowerCase());
        assert.ok(await usesColorToken(viewport, "backgroundColor", "--terminal-bg"));
      }
    }
  }
  await page.getByRole("button", { name: "Hide right sidebar" }).click();
  await page.getByRole("group", { name: "Session view" }).getByRole("button", { name: "Board" }).click();
  const pcb = page.locator(".pcb-viewport");
  await pcb.waitFor();
  for (const variant of variants) {
    await choose(variant);
    await back.click();
    await pcb.waitFor();
    assert.ok(await usesColorToken(pcb, "backgroundColor", "--pcb-bg"));
    assert.equal(await pcb.evaluate(el => getComputedStyle(el).backgroundColor),
      variant === "light-match" ? "rgb(246, 247, 249)" : "rgb(8, 13, 19)");
    await checkSurfaceContrast(page, variant === "light-match");
    await shot(variant, "board-pcb");
  }
  await page.locator(".sidebar .tree-project-row").click();
  const ci = page.getByRole("article", { name: "CI health" });
  const actions = ci.getByRole("button", { name: "Widget actions: CI health" });
  const widgetAction = async (label: string, submenu?: string) => {
    await actions.click();
    if (submenu) await page.getByRole("menuitem", { name: submenu, exact: true }).click();
    await page.getByRole("menuitem", { name: label, exact: true }).click();
    await actions.evaluate(el => el.blur());
  };
  for (const variant of variants) {
    await choose(variant);
    await back.click();
    await page.locator(".widget-heatmap").waitFor();
    await checkCiBars(ci, 2, 2);
    await shot(variant, "project-home");
    await widgetAction("Shorter");
    await checkCiBars(ci, 2, 1);
    await shot(variant, "ci-2x1");
    await widgetAction("Narrower");
    await checkCiBars(ci, 1, 1);
    await shot(variant, "ci-1x1");
    await widgetAction("Taller");
    await checkCiBars(ci, 1, 2);
    await shot(variant, "ci-1x2");
    await widgetAction("Show line", "Display mode");
    await ci.locator(".widget-line").waitFor();
    assert.equal(await ci.locator(".widget-line .widget-point").count(), ciHealth.series.points.length);
    await checkCiLayout(ci, "line", 1, 2);
    await shot(variant, "ci-1x2-line");
    await widgetAction("Show bar", "Display mode");
    await ci.locator(".widget-stacks").waitFor();
    await widgetAction("Wider");
  }
  await settings.click();
  await item.click();
  await page.emulateMedia({ colorScheme: "dark" });
  await panel.getByText("Follow OS (Dark right now)").waitFor();
  await page.emulateMedia({ colorScheme: "light" });
  await panel.getByText("Follow OS (Light right now)").waitFor();
  assert.equal(await html.getAttribute("data-theme"), "dark");
  await page.reload();
  assert.equal(await page.locator("body").getAttribute("data-initial-theme"), "dark", "Restore manual Dark before rendering on a light OS");
  console.log(size + " passed Light (Keep dark and Match theme) and Dark across Appearance, Control Plane, Chat, Board and Project Home");
}

eachWindow(scenario, check, setup).catch(error => { console.error(error); process.exitCode = 1; });
