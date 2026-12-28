import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, rmSync } from "node:fs";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { chromium, type Browser, type Locator, type Page } from "playwright-core";
import type { FakeControl } from "../fake-control";
import { checkEqualRowCards, checkUiBaseline } from "./ui-baseline";

export { checkEqualRowCards, checkUiBaseline };

const client = resolve(__dirname, "../../..");

export async function usesColorToken(el: Locator, prop: "color" | "outlineColor" | "borderTopColor" | "borderBottomColor" | "backgroundColor", token: string) {
  return el.evaluate((node, { prop, token }) => {
    const canvas = document.createElement("canvas").getContext("2d")!;
    const rootColor = getComputedStyle(document.documentElement).getPropertyValue(token).trim();
    if (!rootColor) return false;
    canvas.fillStyle = rootColor;
    const expected = canvas.fillStyle;
    canvas.fillStyle = getComputedStyle(node)[prop];
    return canvas.fillStyle === expected;
  }, { prop, token });
}

export async function measureContrast(locator: Locator, pseudo?: "::before" | "::placeholder" | "::highlight(find-match)" | "::highlight(find-current)" | "terminal-match" | "terminal-current") {
  return locator.evaluate((el, pseudo) => {
    const ctx = document.createElement("canvas").getContext("2d", { willReadFrequently: true })!;
    const paint = (color: string, alpha = 1) => {
      ctx.globalAlpha = alpha;
      ctx.fillStyle = color;
      ctx.fillRect(0, 0, 1, 1);
      ctx.globalAlpha = 1;
    };
    const luminance = (pixel: Uint8ClampedArray) => {
      const [r, g, b] = Array.from(pixel, channel => {
        const c = channel / 255;
        return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
      });
      return 0.2126 * r + 0.7152 * g + 0.0722 * b;
    };
    const layers: CSSStyleDeclaration[] = [];
    for (let node: Element | null = el; node; node = node.parentElement) {
      const style = getComputedStyle(node);
      if (style.display !== "contents") layers.push(style);
    }
    ctx.clearRect(0, 0, 1, 1);
    for (const layer of layers.reverse()) paint(layer.backgroundColor);
    const terminal = pseudo === "terminal-match" || pseudo === "terminal-current";
    const style = getComputedStyle(el, terminal ? undefined : pseudo);
    if (pseudo?.startsWith("::highlight")) paint(style.backgroundColor);
    if (terminal) paint(style.getPropertyValue(pseudo === "terminal-match" ? "--terminal-find-match" : "--terminal-find-current"));
    const bgPixel = ctx.getImageData(0, 0, 1, 1).data;
    const opacity = Number(style.opacity);
    const color = terminal ? style.getPropertyValue("--terminal-fg") : style.color;
    paint(color, opacity);
    const fgPixel = ctx.getImageData(0, 0, 1, 1).data;
    const fg = luminance(fgPixel);
    const bg = luminance(bgPixel);
    return {
      ratio: (Math.max(fg, bg) + 0.05) / (Math.min(fg, bg) + 0.05),
      opacity,
      color,
      bg: `rgb(${bgPixel.slice(0, 3).join(", ")})`,
    };
  }, pseudo);
}

export async function checkBrandMark(container: Locator, size: 22 | 36) {
  const mark = container.locator(".brand-mark");
  const inner = size === 22 ? 16 : 26;
  assert.deepEqual(await mark.evaluate(el => {
    const svg = el.querySelector("svg");
    return [el.clientWidth, el.clientHeight, svg?.clientWidth, svg?.clientHeight];
  }), [size, size, inner, inner], "Keep the ribbon SVG and its padding inside the brand mark");
  assert.ok(await usesColorToken(mark, "backgroundColor", "--foreground"));
  assert.ok(await usesColorToken(mark, "color", "--background"));
}

export async function checkProjectRoleRows(dialog: Locator, stacked: boolean) {
  const rows = dialog.locator(".member-grid-row");
  assert.equal(await rows.count(), 2);
  assert.equal(await dialog.locator(".member-grid-head").isVisible(), !stacked);
  for (const row of await rows.all()) {
    const fits = await row.evaluate((el, stacked) => {
      const box = (selector: string) => el.querySelector(selector)!.getBoundingClientRect();
      const role = box(".member-role-cell");
      const access = box(".member-role-access");
      const model = box(".combo-trigger");
      const startup = box("[aria-haspopup=listbox][aria-label$=' startup']");
      const remove = box("button[aria-label^='Remove ']");
      const name = el.querySelector("strong")!;
      const text = document.createRange();
      text.selectNodeContents(name);
      if (name.textContent === "Reviewer" && text.getClientRects().length !== 1) return false;
      if (access.left < role.left - 1 || access.right > role.right + 1 || access.bottom > role.bottom + 1
        || role.right > startup.left || startup.right > remove.left || remove.width !== 26 || remove.height !== 26
        || Math.abs(startup.top + startup.height / 2 - remove.top - remove.height / 2) > 1) return false;
      if (stacked) return model.top >= Math.max(startup.bottom, role.bottom, remove.bottom)
        && model.left <= role.left + 1 && model.right >= remove.right - 1;
      const headers = el.closest(".settings-group")!.querySelectorAll(".member-grid-head > span");
      return role.right <= model.left && model.right <= startup.left
        && Math.abs(headers[0].getBoundingClientRect().left - role.left) <= 1
        && Math.abs(headers[2].getBoundingClientRect().left - startup.left) <= 1
        && Math.abs(startup.top + startup.height / 2 - model.top - model.height / 2) <= 1;
    }, stacked);
    assert.ok(fits, "Align Role, Model, Startup and Remove and stack only the model in narrow rows.");
  }
  const clipped = await rows.evaluateAll(rows => rows.flatMap(row => [row, ...row.querySelectorAll(
    ".member-role-cell, .member-role-access, strong, button, .combo-model-primary, .combo-model-secondary, .model-id, .combo-model-caption",
  )].filter(el => el.scrollWidth > el.clientWidth || el.scrollHeight > el.clientHeight + 1).map(el => el.className)));
  assert.deepEqual(clipped, [], "Wrap long model and Machine names without clipping any part of a Role row.");
}

export async function dragSeparator(page: Page, label: string, deltaX: number) {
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

export async function checkSidebarFooter(page: Page) {
  const fit = await page.locator("aside.sidebar").evaluate(sidebar => {
    const bounds = sidebar.getBoundingClientRect();
    const foot = sidebar.querySelector(".sidebar-foot");
    if (!foot) return false;
    const items = Array.from(foot.querySelectorAll("button"));
    return items.length >= 1
      && sidebar.scrollWidth <= sidebar.clientWidth + 1
      && items.every(btn => {
        const rect = btn.getBoundingClientRect();
        return rect.width > 0 && rect.height > 0 && rect.left >= bounds.left - 1 && rect.right <= bounds.right + 1 && rect.bottom <= window.innerHeight + 1;
      });
  });
  assert.ok(fit, "Sidebar footer button overflows or clips");
}

export const insideOf = (container: string) => (locator: Locator) => locator.evaluate((el, container) => {
  const view = el.closest(container)!.getBoundingClientRect(), item = el.getBoundingClientRect();
  return item.height > 0 && item.left >= view.left - 1 && item.right <= view.right + 1
    && item.top >= -1 && item.bottom <= window.innerHeight + 1 && item.left >= -1 && item.right <= window.innerWidth + 1;
}, container);

export async function taskMenuItem(page: Page, label: string) {
  const trigger = page.locator(".topbar").getByRole("button", { name: "Task actions", exact: true });
  await trigger.click();
  assert.equal(await trigger.getAttribute("aria-expanded"), "true");
  return page.getByRole("menu", { name: "Task actions", exact: true }).getByRole("menuitem", { name: label, exact: true });
}

export async function withLayoutBrowser(out: string, check: (browser: Browser) => Promise<void>) {
  mkdirSync(out, { recursive: true });
  const tmp = mkdtempSync(join(out, "tmp-"));
  const previous = process.env.TMPDIR;
  process.env.TMPDIR = tmp;
  try {
    const browser = await chromium.launch({ executablePath: process.env.LAYOUT_CHROMIUM || undefined, args: ["--no-sandbox"] });
    try {
      await check(browser);
    } finally {
      await browser.close();
    }
  } finally {
    if (previous === undefined) delete process.env.TMPDIR;
    else process.env.TMPDIR = previous;
    rmSync(tmp, { recursive: true, force: true });
  }
  console.log("Screenshots in " + out);
}

export async function eachWindow(control: () => FakeControl, check: (page: Page, size: string, out: string) => Promise<void>,
  setup?: (page: Page) => Promise<void>, defaultSizes = ["800x600", "1280x800", "1440x900"], deviceScaleFactor = 1) {
  const args = process.argv.slice(2);
  const outAt = args.indexOf("--out");
  const out = resolve(outAt >= 0 ? args.splice(outAt, 2)[1] : join(client, "dist/layout"));
  const sizes = (args.length ? args : defaultSizes).map(size => size.split("x").map(Number) as [number, number]);
  await withLayoutBrowser(out, async browser => {
    for (const [width, height] of sizes) {
      const size = width + "x" + height;
      const fake = control();
      const page = await browser.newPage({ viewport: { width, height }, deviceScaleFactor });
      page.setDefaultTimeout(8000);
      const errors: string[] = [];
      page.on("pageerror", error => errors.push(error.message));
      const pipes = new Map<string, ReturnType<typeof fake.open>>();
      let sending = Promise.resolve();
      const toPage = (fn: (values: never) => void, ...values: unknown[]) => {
        sending = sending.then(() => page.evaluate(fn, values as never)).catch(() => {});
      };
      await page.exposeFunction("openPipe", (id: string) => {
        pipes.set(id, fake.open(
          bytes => toPage(([id, bytes]: [string, number[]]) => (window as any).pipes[id]?.receive(Uint8Array.from(bytes)), id, [...bytes]),
          detail => toPage(([id, detail]: [string, string]) => (window as any).pipes[id]?.ended(detail), id, detail)));
      });
      await page.exposeFunction("writeFrame", (id: string, bytes: number[]) => pipes.get(id)?.write(Uint8Array.from(bytes)));
      await page.exposeFunction("closePipe", (id: string) => { pipes.get(id)?.close(); pipes.delete(id); });
      await page.addInitScript(() => {
        const page = window as any;
        page.pipes = {};
        window.addEventListener("pagehide", () => {
          for (const id of Object.keys(page.pipes)) page.closePipe(id);
        });
        page.troupe = {
          get control() { return page.controlProfiles; },
          get updater() { return page.desktopUpdater; },
          get windowChrome() { return page.windowChrome; },
          get browserPreference() { return page.browserPreference; },
          readPreparation: async () => "",
          readManagerTerminal: async () => "",
          files: { pick: async () => ({ files: [], skipped: [] }), pickFolder: async () => null },
          machines: {
            localHc: async () => ({ supported: true, version: "0.1.22" }),
            localName: async () => "Desktop",
            installLocalHc: async () => {},
            register: async () => ({ kind: "ready", id: "local" }),
            remove: async () => {},
            login: () => ({ write() {}, close() {} }),
          },
          panes: { attach() { return { input() {}, resize() {}, focus() {}, credit() {}, resync() {}, close() {} }; } },
          open(receive: unknown, ended: (reason: string, kind?: string) => void) {
            if (page.localControlStopped) {
              queueMicrotask(() => ended("The control plane is not listening.", "controlNotRunning"));
              return { write() {}, close() {} };
            }
            if (page.controlLoginRequired) {
              queueMicrotask(() => ended("SSH authentication failed", "authFailed"));
              return { write() {}, close() {} };
            }
            const id = crypto.randomUUID();
            page.pipes[id] = { receive, ended };
            page.openPipe(id);
            return { desktopVersion: page.desktopVersion, write: (bytes: Uint8Array) => page.writeFrame(id, [...bytes]),
              close() { delete page.pipes[id]; page.closePipe(id); } };
          },
        };
      });
      await setup?.(page);
      await page.goto(pathToFileURL(join(client, "dist/index.html")).href);
      await check(page, size, out);
      await checkUiBaseline(page, size);
      assert.deepEqual(errors, []);
      await sending;
      await page.close();
    }
  });
}
