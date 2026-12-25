import assert from "node:assert/strict";
import test from "node:test";
import { join } from "node:path";
import type { Locator, Page } from "playwright-core";
import { createBrowserFixture } from "../browser-fixture";
import { pane } from "../terminal-scenario";
import { sessionScenario } from "../session-scenario";
import { checkUiBaseline, eachWindow, measureContrast, taskMenuItem, usesColorToken } from "./browser";
import { addProfile } from "./workspace-showcase";

function scenario(mode?: "offline" | "single") {
  const task = sessionScenario();
  task.start();
  task.update({ name: "Review retry behavior", managerState: { kind: "known", activity: { kind: "idle" } } });
  const machineId = "machine:primary";
  addProfile(task, { machine: "gpu-workstation-accelerator-remote-machine", model: "gpt-5.4-codex-2026-03-05-extra-long-context" });
  task.transcribe({ user: "Where does retry start?" }, { kind: "manager", options: [], text:
    "Start with **retry** in the queue. The retry limit is shared by all workers.\n\n" +
    Array.from({ length: 22 }, (_, i) => "Step " + (i + 1) + ". Check the next batch of scheduled jobs.").join("\n\n") + "\n\nLast retry." });
  const roles = ["rd", "rd2"].map(agent => ({ ...pane("pane:" + agent, agent, "primary/" + agent),
    role: { roleId: "role:rd", agent }, state: { kind: "known", activity: { kind: "working" } } as const }));
  if (mode) roles.length = 1;
  task.arrange(mode === "offline" ? [{ ...roles[0], lastScreen: "Last saved screen",
    state: { kind: "unknown", reason: "offline", lastLines: [] } }] : roles, { kind: "leaf", paneId: roles[0].id });
  const { control, projectId } = task;
  const root = { id: "project", label: "Troupe", machineId, kind: "project" as const, path: "/repo", available: true };
  control.handle("explorer.roots", () => ({ roots: [root], defaultRootId: root.id }));
  control.handle("explorer.list", () => ({ rootId: root.id, path: "", truncated: false,
    entries: ["queue.ts", "empty.txt", "long-name-".repeat(12) + "uniquesuffix"].map(name => ({ path: name, kind: "file", name, hidden: false })) }));
  const content = ["export const retry = 3;", "export function run() {", "  return retry;", "}", "",
    ...Array.from({ length: 50 }, (_, i) => "runJob(" + (i + 1) + ");"), "runJob(retry);"].join("\n");
  control.handle("explorer.readFile", ({ path }) => {
    const body = path === "empty.txt" ? "" : content;
    return { rootId: root.id, path, binary: false, truncated: false, sizeBytes: body.length, content: body };
  });
  control.handle("projectTerminal.roots", () => ({ roots: [root], defaultRootId: root.id }));
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "projectTerminal", value: {
    projectId, id: "pterm:1", name: "shell", rootId: root.id, machineId, cwd: root.path, createdAt: "1",
    terminal: { machineId, hcTerminalId: "t1" },
  } } } });
  return control;
}

async function setup(page: Page, output = "$ grep retry queue.ts\r\nretry = 3\r\nreturn retry\r\n$ ", defer = false) {
  await page.emulateMedia({ reducedMotion: "reduce", colorScheme: "dark" });
  await page.addInitScript(({ output, defer }) => {
    document.addEventListener("DOMContentLoaded", () => {
      window.troupe.panes.attach = (request, events) => {
        const paint = () => {
          events.paint(request.cols, request.rows);
          events.data(new TextEncoder().encode(output), performance.now());
        };
        if (defer) window.addEventListener("paint-live", paint, { once: true });
        else queueMicrotask(paint);
        return { input(bytes) { window.dispatchEvent(new CustomEvent("terminal-input", { detail: [...bytes] })); },
          resize() {}, focus() {}, credit() {}, resync() {}, close() {} };
      };
    });
  }, { output, defer });
}

async function check(page: Page, size: string, out: string) {
  const narrow = size === "800x600";
  const composer = page.locator(".composer-input");
  await composer.waitFor();
  if (narrow) {
    await page.getByRole("separator", { name: "Resize sidebar", exact: true }).press("Home");
    assert.equal(await page.locator("aside.sidebar").evaluate(el => el.clientWidth), 200);
  }
  const bar = page.locator("[data-find-bar]");
  const input = bar.getByRole("searchbox");
  const count = bar.locator(".find-count");
  const fixture = await page.evaluateHandle(createBrowserFixture, { existingUrl: "https://example.org/report" });
  await page.evaluate(fake => { window.troupe.browser = fake.bridge; }, fixture);
  const open = async (target: Locator, area: string) => {
    await target.focus();
    await page.keyboard.press("Control+f");
    await input.waitFor();
    assert.equal(await input.getAttribute("placeholder"), "Find in " + area);
    assert.ok(await input.evaluate(el => el === document.activeElement));
    await input.fill("retry");
    await page.mouse.move(0, 0);
  };
  const close = async () => {
    await page.keyboard.press("Escape");
    await bar.waitFor({ state: "detached" });
    assert.ok(await page.evaluate(() => !CSS.highlights.has("find-current") && !CSS.highlights.has("find-match")));
  };
  const shot = async (theme: string, area: string, viewport: Locator) => {
    const label = "find-" + size + "-" + theme + "-" + area;
    const rect = (await bar.boundingBox())!;
    const frame = (await viewport.boundingBox())!;
    assert.equal(rect.height, 36);
    assert.ok(rect.width <= Math.min(360, frame.width - 24) + 1 && rect.x >= frame.x && rect.x + rect.width <= frame.x + frame.width);
    assert.ok(await bar.evaluate(el => {
      const row = el.getBoundingClientRect();
      const boxes = [...el.querySelectorAll(":scope > svg, input, button, .find-count")].map(node => node.getBoundingClientRect());
      return el.scrollWidth <= el.clientWidth && boxes.every((box, i) => box.width > 0 && box.left >= row.left && box.right <= row.right
        && Math.abs(box.top + box.height / 2 - row.top - row.height / 2) <= 1 && (!i || box.left >= boxes[i - 1].right));
    }), label + " align every Find control on one line without overlap");
    const ratios = await Promise.all((await bar.locator("input, button, svg, .find-count").all()).map(async node => (await measureContrast(node)).ratio));
    ratios.push((await measureContrast(input, "::placeholder")).ratio);
    if (area === "chat" || area === "file") {
      for (const pseudo of ["::highlight(find-match)", "::highlight(find-current)"] as const) {
        ratios.push((await measureContrast(viewport, pseudo)).ratio);
      }
      const visible = async () => assert.ok(await viewport.evaluate(el => {
        const current = CSS.highlights.get("find-current")?.values().next().value;
        if (!(current instanceof Range) || !el.contains(current.startContainer)) return false;
        const box = current.getBoundingClientRect(), view = el.getBoundingClientRect();
        return box.top >= document.querySelector("[data-find-bar]")!.getBoundingClientRect().bottom
          && box.bottom <= view.bottom + 1 && box.left >= view.left && box.right <= view.right + 1;
      }), label + " keep active match visible below Find");
      assert.ok(rect.y >= frame.y);
      await visible();
      await input.press("Shift+F3");
      await visible();
      await input.press("Enter");
      await visible();
      if (area === "file") {
        for (const name of ["Back", "Copy path", "@ Mention"]) {
          const button = page.locator(".explorer-preview-header").getByRole("button", { name, exact: true });
          const b = (await button.boundingBox())!;
          assert.ok(b.y + b.height <= rect.y);
          await button.click({ trial: true });
        }
      }
    } else {
      assert.ok(rect.y + rect.height <= frame.y, label + " reserve a separate row above the canvas");
      if (area === "terminal") {
        const screen = (await viewport.locator(".xterm-screen").boundingBox())!;
        const pane = (await viewport.locator("..").boundingBox())!;
        assert.ok(screen.y + screen.height <= pane.y + pane.height + 1, label + " fit the last terminal row below Find");
        for (const color of ["terminal-match", "terminal-current"] as const) ratios.push((await measureContrast(viewport, color)).ratio);
      } else {
        const toolbar = (await page.locator(".browser-toolbar").boundingBox())!;
        assert.ok(rect.y >= toolbar.y + toolbar.height);
        await page.waitForFunction(fake => {
          const call = fake.calls.filter(item => item[0] === "setBounds").at(-1);
          const box = document.querySelector(".browser-viewport-host")!.getBoundingClientRect();
          return call && Math.abs((call[2] as { y: number }).y - box.y) <= 1;
        }, fixture);
      }
    }
    const minimum = Math.min(...ratios);
    assert.ok(minimum >= 4.5, label + " contrast " + ratios);
    await checkUiBaseline(page, label);
    await page.screenshot({ path: join(out, label + ".png"), animations: "disabled" });
    console.log(label, "contrast", minimum.toFixed(2), "width", rect.width, "count", await count.textContent());
  };
  for (const theme of ["dark", "light"] as const) {
    await page.emulateMedia({ colorScheme: theme });
    await page.locator("html[data-theme=" + theme + "]").waitFor();
    await open(composer, "conversation");
    await shot(theme, "chat", page.locator(".conversation-scroll"));
    await close();
    await page.keyboard.press("Control+Shift+e");
    await page.getByRole("button", { name: "queue.ts" }).click();
    const file = page.locator(".explorer-source");
    await open(file, "file");
    await shot(theme, "file", file);
    await close();
    await page.keyboard.press("Control+Shift+t");
    const terminal = page.locator(".project-terminal .xterm");
    await terminal.waitFor();
    await open(terminal.locator("textarea"), "terminal");
    await bar.getByText("1 / 3").waitFor();
    await shot(theme, "terminal", terminal);
    await close();
    await terminal.locator(".xterm-helper-textarea:focus").waitFor({ state: "attached" });
    await page.locator(".right-sidebar-bar").getByRole("tab", { name: "Browser" }).click();
    const address = page.locator(".browser-url-text");
    await address.waitFor();
    await page.getByRole("tab", { name: "example.org", exact: true }).click();
    await page.waitForFunction(() => document.querySelector<HTMLInputElement>(".browser-url-text")?.value === "https://example.org/report");
    await page.waitForFunction(fake => fake.calls.some(item => item[0] === "setBounds"), fixture);
    await open(address, "page");
    await fixture.evaluate(fake => fake.findResult({ matches: 3 }));
    await bar.getByText("1 / 3").waitFor();
    await shot(theme, "browser", page.locator(".browser-viewport-host"));
    await close();
    await page.getByRole("button", { name: "Hide right sidebar" }).click();
  }
  await page.getByRole("button", { name: "Settings", exact: true }).click();
  await page.locator(".settings-nav-list").getByRole("button", { name: /^Appearance/ }).click();
  await page.getByRole("button", { name: "Match theme", exact: true }).click();
  await page.getByRole("button", { name: "Back to app" }).click();
  await page.getByRole("button", { name: "Toggle Review retry behavior team" }).click();
  await page.locator("button.tree-role-row", { hasText: "RD frontend" }).click();
  const grid = page.locator(".mosaic-grid");
  const tile = grid.locator(".xterm").nth(1);
  await tile.waitFor();
  await open(tile.locator("textarea"), "terminal");
  await bar.getByText("1 / 3").waitFor();
  await shot("light-match", "terminal", tile);
  await close();
  assert.ok(await tile.locator("textarea").evaluate(el => el === document.activeElement));
}

test("Find in the focused area across themes", () => eachWindow(scenario, check, setup));

test("Find follows Explorer clicks without refocusing the file or tree", () => eachWindow(scenario, async page => {
  await page.locator(".composer-input").waitFor();
  await page.keyboard.press("Control+Shift+e");
  await page.getByRole("button", { name: "queue.ts" }).click();
  await page.locator(".explorer-source").waitFor();
  const input = page.locator("[data-find-bar] input");
  await page.keyboard.press("Control+f");
  assert.equal(await input.getAttribute("placeholder"), "Find in file");
  await page.getByRole("button", { name: "Back", exact: true }).click();
  await page.keyboard.press("Control+f");
  assert.equal(await input.getAttribute("placeholder"), "Find in explorer");
}, setup, ["800x600", "1280x800"]));

test("Find exposes a long Explorer filename suffix in the viewport", () => eachWindow(scenario, async page => {
  await page.locator(".composer-input").waitFor();
  await page.keyboard.press("Control+Shift+e");
  await page.getByLabel("Find files", { exact: true }).click();
  await page.keyboard.press("Control+f");
  await page.locator("[data-find-bar] input").fill("uniquesuffix");
  const row = page.locator(".explorer-ellipsis", { hasText: "uniquesuffix" });
  assert.ok(await row.evaluate(el => {
    const match = CSS.highlights.get("find-current")?.values().next().value;
    if (!(match instanceof Range) || !el.contains(match.startContainer)) return false;
    const box = el.getBoundingClientRect();
    return [...match.getClientRects()].every(r => r.left >= box.left && r.right <= box.right + 1 &&
      r.right <= innerWidth && r.top >= document.querySelector("[data-find-bar]")!.getBoundingClientRect().bottom && r.bottom <= innerHeight);
  }), "Reveal the entire matching suffix instead of clipping it with an ellipsis");
}, setup, ["800x600"]));

test("Find excludes empty file notices from the searchable area", () => eachWindow(scenario, async page => {
  await page.locator(".composer-input").waitFor();
  await page.keyboard.press("Control+Shift+e");
  await page.getByRole("button", { name: "empty.txt" }).click();
  const notice = page.getByText("Empty file", { exact: true });
  await notice.click();
  await page.keyboard.press("Control+f");
  assert.equal(await page.locator("[data-find-bar]").count(), 0, "Empty files have no searchable body");
  await notice.click({ trial: true });
}, setup, ["800x600"]));

test("Find cancels smooth scrolling on rapid reverse and forward jumps", () => eachWindow(scenario, async page => {
  await page.emulateMedia({ reducedMotion: "no-preference" });
  const composer = page.locator(".composer-input");
  await composer.focus();
  const view = page.locator(".conversation-scroll");
  await view.evaluate(el => { el.scrollTop = el.scrollHeight; });
  await page.keyboard.press("Control+f");
  const input = page.locator("[data-find-bar] input");
  const settle = async (count: string) => {
    await page.waitForTimeout(950);
    assert.equal(await page.locator(".find-count").textContent(), count);
    assert.ok(await view.evaluate(el => {
      const hit = CSS.highlights.get("find-current")?.values().next().value;
      if (!(hit instanceof Range)) return false;
      const box = hit.getBoundingClientRect();
      return box.top >= document.querySelector("[data-find-bar]")!.getBoundingClientRect().bottom
        && box.bottom <= el.getBoundingClientRect().bottom + 1;
    }), "The final hit must stay visible after smooth scrolling settles");
  };
  await input.fill("retry");
  await page.keyboard.press("Shift+F3");
  await settle("4 / 4");
  await page.keyboard.press("F3");
  await settle("1 / 4");
  await page.keyboard.press("Shift+F3");
  await page.keyboard.press("F3");
  await settle("1 / 4");
  await page.keyboard.press("Shift+F3");
  await input.fill("Where does");
  await settle("1 / 1");
  await input.fill("Last retry");
  await page.keyboard.press("Escape");
  await page.waitForTimeout(950);
  assert.ok(await view.evaluate(el => el.scrollTop < el.clientHeight / 2));
}, setup, ["800x600"]));

test("Find lets the newly focused terminal receive Ctrl+G and F3 bytes", () => eachWindow(scenario, async page => {
  const composer = page.locator(".composer-input");
  await composer.waitFor();
  await page.keyboard.press("Control+Shift+t");
  const terminal = page.locator(".project-terminal .xterm textarea");
  await terminal.waitFor({ state: "attached" });
  const input = await page.evaluateHandle(() => {
    const data: number[][] = [];
    window.addEventListener("terminal-input", event => data.push((event as CustomEvent<number[]>).detail));
    return data;
  });
  await composer.focus();
  await page.keyboard.press("Control+f");
  await page.locator("[data-find-bar] input").fill("retry");
  await terminal.focus();
  await page.keyboard.press("Control+g");
  await page.keyboard.press("F3");
  assert.deepEqual(await input.jsonValue(), [[7], [27, 79, 82]]);
  assert.equal(await page.locator(".find-count").textContent(), "1 / 4");
}, setup, ["800x600"]));

for (const terminal of [false, true]) {
  test("Find keeps unmatched text editable with the default sidebar in " + (terminal ? "Manager Terminal" : "Chat"), () =>
    eachWindow(scenario, async (page, size, out) => {
      const composer = page.locator(".composer-input");
      await composer.waitFor();
      await page.keyboard.press("Control+Shift+e");
      await page.locator(".explorer-results").waitFor();
      assert.ok(await page.locator("aside.sidebar").evaluate(el => el.clientWidth > 200));
      if (terminal) await (await taskMenuItem(page, "Open Manager terminal")).click();
      const target = terminal ? page.locator(".conversation-scroll .xterm textarea") : composer;
      await target.focus();
      await page.keyboard.press("Control+f");
      const bar = page.locator("[data-find-bar]");
      const input = bar.getByRole("searchbox");
      assert.equal(await input.getAttribute("placeholder"), terminal ? "Find in terminal" : "Find in conversation");
      await input.fill("absent");
      assert.equal(await bar.getByRole("status").textContent(), "No matches");
      const width = await input.evaluate(el => el.clientWidth);
      assert.ok(width >= 44, "Reserve editable width for a query with no matches, got " + width);
      assert.ok(await bar.evaluate(el => el.scrollWidth <= el.clientWidth && el.getBoundingClientRect().right <= innerWidth));
      assert.ok(await bar.getByRole("button", { name: "Next match" }).isDisabled());
      await checkUiBaseline(page, size + " default sidebar, no matches");
      await page.screenshot({ path: join(out, "find-default-" + (terminal ? "manager-" : "chat-") + size + ".png") });
      console.log(size, terminal ? "Manager Terminal" : "Chat", "no matches input width", width);
    }, setup, ["800x600"]));
}

test("Find uses a shared focus outline and checks pressed hover contrast", () => eachWindow(scenario, async (page, size, out) => {
  const bar = page.locator("[data-find-bar]");
  const input = bar.getByRole("searchbox");
  await page.locator(".composer-input").focus();
  await page.keyboard.press("Control+f");
  await input.fill("retry");
  for (const theme of ["dark", "light"] as const) {
    await page.emulateMedia({ colorScheme: theme });
    await page.locator("html[data-theme=" + theme + "]").waitFor();
    await input.focus();
    assert.equal(await input.evaluate(el => getComputedStyle(el).outlineStyle), "none");
    assert.ok(await usesColorToken(bar, "outlineColor", "--selected-border"));
    assert.equal(await bar.evaluate(el => getComputedStyle(el).outlineStyle), "solid");
    await page.keyboard.press("Tab");
    const toggle = bar.getByRole("button", { name: "Match case" });
    assert.ok(await toggle.evaluate(el => document.activeElement === el && getComputedStyle(el).outlineStyle !== "none"));
    const before = await toggle.boundingBox();
    await toggle.press("Space");
    await toggle.hover();
    assert.ok(await toggle.evaluate(el => el.matches(':hover[aria-pressed="true"]')));
    assert.deepEqual(await toggle.boundingBox(), before);
    const ratio = (await measureContrast(toggle)).ratio;
    assert.ok(ratio >= 4.5);
    const label = "find-hover-" + size + "-" + theme;
    await checkUiBaseline(page, label);
    await page.screenshot({ path: join(out, label + ".png") });
    console.log(label, "pressed hover contrast", ratio.toFixed(2));
    await toggle.click();
    await page.mouse.move(0, 0);
  }
}, setup));

test("Find releases the browser row even if animationend is lost", () => eachWindow(scenario, async page => {
  await page.emulateMedia({ reducedMotion: "no-preference" });
  await page.locator(".composer-input").waitFor();
  const fixture = await page.evaluateHandle(createBrowserFixture, { existingUrl: "https://example.org/report" });
  await page.evaluate(fake => { window.troupe.browser = fake.bridge; }, fixture);
  await page.keyboard.press("Control+Shift+e");
  await page.locator(".right-sidebar-bar").getByRole("tab", { name: "Browser" }).click();
  await page.locator(".browser-url-text").focus();
  await page.locator('[data-find-host="page"]').waitFor({ state: "attached" });
  await page.keyboard.press("Control+f");
  const bar = page.locator(".find-bar");
  const duration = await bar.evaluate(el => {
    el.addEventListener("animationend", event => event.stopPropagation());
    return getComputedStyle(el).animationDuration;
  });
  await page.keyboard.press("Escape");
  await bar.waitFor({ state: "detached", timeout: 1500 });
  assert.equal(duration, "0.18s");
  assert.equal(await page.locator('[data-find-host="page"]').evaluate(el => el.getBoundingClientRect().height), 0);
}, setup, ["800x600"]));

async function projectFind(page: Page, query = "retry") {
  await page.locator(".composer-input").waitFor();
  await page.keyboard.press("Control+Shift+t");
  const terminal = page.locator(".project-terminal .xterm");
  await terminal.locator("textarea").focus();
  await page.keyboard.press("Control+f");
  await page.locator("[data-find-bar] input").fill(query);
  return terminal;
}

test("Find announces a lower bound when xterm stops tracking the result index", () => eachWindow(scenario, async page => {
  await projectFind(page);
  await page.locator(".find-count").filter({ hasText: "1000" }).waitFor();
  await page.keyboard.press("Shift+F3");
  const status = page.locator('[data-find-bar] [role="status"]');
  assert.equal(await status.textContent(), "At least 1000 matches");
  assert.equal(await page.locator(".find-count").textContent(), "1000+");
  await page.keyboard.press("F3");
  assert.equal(await status.textContent(), "1 of at least 1000 matches");
}, page => setup(page, "retry\r\n".repeat(1005)), ["1280x800"]));

test("Find discards old highlights after clicking Clear terminal and pressing F3", () => eachWindow(scenario, async page => {
  const terminal = await projectFind(page);
  const count = page.locator(".find-count");
  await count.filter({ hasText: "1 / 3" }).waitFor();
  await page.getByRole("button", { name: "Clear terminal" }).click();
  assert.equal(await count.textContent(), "No matches");
  await page.locator("[data-find-bar] input").focus();
  await page.keyboard.press("F3");
  assert.equal(await count.textContent(), "No matches");
  assert.equal(await terminal.locator(".xterm-find-result-decoration").count(), 0);
}, setup, ["1280x800"]));

async function openRole(page: Page) {
  await page.getByRole("button", { name: "Toggle Review retry behavior team" }).click();
  await page.locator("button.role-strip-main", { hasText: "RD frontend" }).click();
  const terminal = page.locator(".terminal-host-box .xterm");
  await terminal.waitFor({ state: "attached" });
  return terminal;
}

test("Find reserves the terminal origin after a saved screen receives a live paint", () =>
  eachWindow(() => scenario("offline"), async (page, size) => {
    const terminal = await openRole(page);
    await page.locator(".saved-screen-status").waitFor();
    await page.evaluate(() => window.dispatchEvent(new Event("paint-live")));
    await page.locator(".saved-screen-status").waitFor({ state: "detached" });
    await terminal.locator("textarea").focus();
    await page.keyboard.press("Control+f");
    const bar = page.locator("[data-find-bar]");
    await bar.getByRole("searchbox").fill("retry");
    await bar.getByText("1 / 3").waitFor();
    const rect = (await bar.boundingBox())!;
    assert.ok(rect.y + rect.height <= (await terminal.boundingBox())!.y, "Keep the first live row below Find after recovery");
    await checkUiBaseline(page, size + " live Role recovery");
  }, page => setup(page, undefined, true), ["1280x800"]));

test("Find releases the inert Role terminal behind Role config", () =>
  eachWindow(() => scenario("single"), async (page, size) => {
    const terminal = await openRole(page);
    await terminal.locator("textarea").focus();
    await page.keyboard.press("Control+f");
    await page.locator("[data-find-bar] input").fill("retry");
    await page.locator(".find-count").filter({ hasText: "1 / 3" }).waitFor();
    await page.getByRole("button", { name: "Role config", exact: true }).click();
    await page.locator(".role-config-drawer").waitFor();
    assert.equal(await page.evaluate(() => document.activeElement!.dispatchEvent(
      new KeyboardEvent("keydown", { key: "F3", bubbles: true, cancelable: true }))), true);
    assert.equal(await page.locator(".role-panel-surface[inert] .find-bar").count(), 0);
    assert.equal(await terminal.locator(".xterm-find-result-decoration").count(), 0);
    await checkUiBaseline(page, size + " Role config over terminal");
  }, setup, ["1280x800"]));

async function sampleTerminal(page: Page, terminal: Locator, path: string) {
  const decorations = terminal.locator(".xterm-find-result-decoration");
  await decorations.nth(2).waitFor();
  const rows = await decorations.evaluateAll(nodes => {
    const rects = nodes.map(node => node.getBoundingClientRect());
    return [...new Set(rects.map(r => r.y))].sort((a, b) => a - b).map(y => {
      const r = rects.find(rect => rect.y === y)!;
      return { x: Math.ceil(r.left) + 2, y: Math.ceil(y) + 2, right: Math.floor(r.right) - 2, bottom: Math.floor(r.bottom) - 2 };
    });
  });
  assert.equal(rows.length, 3);
  const { PNG } = require("pngjs");
  const { data, width }: { data: Buffer; width: number } = PNG.sync.read(await page.screenshot({ path }));
  const luminance = (rgb: number) => {
    const [r, g, b] = [16, 8, 0].map(shift => {
      const c = ((rgb >>> shift) & 255) / 255;
      return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
    });
    return r * 0.2126 + g * 0.7152 + b * 0.0722;
  };
  return rows.map(row => {
    const pixels = new Map<number, number>();
    for (let y = row.y; y < row.bottom; y++) {
      for (let x = row.x; x < row.right; x++) {
        const rgb = data.readUIntBE((y * width + x) * 4, 3);
        pixels.set(rgb, (pixels.get(rgb) ?? 0) + 1);
      }
    }
    const background = luminance([...pixels].sort((a, b) => b[1] - a[1])[0][0]);
    return Math.max(...[...pixels.keys()].map(rgb => {
      const fg = luminance(rgb);
      return (Math.max(background, fg) + 0.05) / (Math.min(background, fg) + 0.05);
    }));
  });
}

test("Find keeps ANSI dim and regular matches legible on the rendered terminal", () =>
  eachWindow(scenario, async (page, size, out) => {
    const ratios: number[] = [];
    for (const theme of ["dark", "light", "light-match"] as const) {
      await page.emulateMedia({ colorScheme: theme === "dark" ? "dark" : "light" });
      if (theme === "light-match") {
        await page.getByRole("button", { name: "Settings", exact: true }).click();
        await page.locator(".settings-nav-list").getByRole("button", { name: /^Appearance/ }).click();
        await page.getByRole("button", { name: "Match theme", exact: true }).click();
        await page.getByRole("button", { name: "Back to app" }).click();
      }
      const terminal = await projectFind(page, "HIMWretry");
      const input = page.locator("[data-find-bar] input");
      await page.locator(".find-count").filter({ hasText: "1 / 3" }).waitFor();
      const name = "find-pixels-" + size + "-" + theme;
      await checkUiBaseline(page, name);
      const [current, dim, normal] = await sampleTerminal(page, terminal, join(out, name + ".png"));
      await input.press("Enter");
      await page.locator(".find-count").filter({ hasText: "2 / 3" }).waitFor();
      const [, activeDim] = await sampleTerminal(page, terminal, join(out, name + "-active-dim.png"));
      console.log(name, "normal", normal.toFixed(2), "dim", dim.toFixed(2), "current", current.toFixed(2), "current-dim", activeDim.toFixed(2));
      ratios.push(normal, dim, current, activeDim);
      await page.keyboard.press("Escape");
      await page.getByRole("button", { name: "Hide right sidebar" }).click();
    }
    assert.ok(Math.min(...ratios) >= 4.5, "Raise measured contrast for every rendered terminal match to at least 4.5");
  }, page => setup(page, "\r\n".repeat(4) + "HIMWretry\r\n\x1b[2mHIMWretry\x1b[0m\r\nHIMWretry\r\n$ "), ["1280x800"]));
