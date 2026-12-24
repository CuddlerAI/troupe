import assert from "node:assert/strict";
import { join } from "node:path";
import type { Page } from "playwright-core";
import type { DesktopRelease, DesktopUpdaterApi, DesktopUpdateState } from "../../src/desktop-updater-api";
import { SIDEBAR_DEFAULT_WIDTH } from "../../src/pane-resize";
import { checkUiBaseline, usesColorToken } from "./browser";

type Scene = "idle" | "available" | "downloading" | "downloaded";
declare const window: Window & {
  desktopUpdater: DesktopUpdaterApi;
  showUpdate(status: Scene): DesktopUpdateState;
};

export function installUpdateFixture() {
  const currentVersion = "0.1.1";
  const filename = "Troupe-0.2.0-darwin-arm64.dmg";
  const update: DesktopRelease = {
    version: "0.2.0", publishedAt: "2026-12-16T09:00:00Z", tag: "v0.2.0", channel: "stable",
    notes: "Keep track of active tasks with a refreshed sidebar.\n\nThis release also improves keyboard navigation and reconnects to sleeping Machines more reliably.",
    contractVersion: "sha256:0123456789abcdef",
    asset: { filename, size: 104857600, sha256: "a".repeat(64) },
    downloadUrl: "https://example.org/releases/download/v0.2.0/" + filename,
    releaseUrl: "https://example.org/releases/tag/v0.2.0",
  };
  const scenes = {
    idle: { currentVersion, status: "idle" },
    available: { currentVersion, status: "available", update },
    downloading: { currentVersion, status: "downloading", update,
      progress: { percent: 42, receivedBytes: 44040192, totalBytes: update.asset.size } },
    downloaded: { currentVersion, status: "downloaded", update, installerPath: "/updates/v0.2.0/" + filename },
  } satisfies Record<Scene, DesktopUpdateState>;
  let state: DesktopUpdateState = scenes.idle;
  const listeners = new Set<(state: DesktopUpdateState) => void>();
  window.showUpdate = status => {
    state = scenes[status];
    for (const listener of listeners) listener(state);
    return state;
  };
  window.desktopUpdater = {
    getState: async () => state,
    subscribe(listener) { listeners.add(listener); return () => listeners.delete(listener); },
    checkForUpdates: async () => window.showUpdate("available"),
    downloadUpdate: async () => window.showUpdate("downloading"),
    cancelDownload: async () => window.showUpdate("available"),
    openInstaller: async () => {},
    revealInstaller: async () => {},
    openReleasePage: async () => {},
  };
}

export async function checkRailFooter(page: Page, width: number, update?: string) {
  const layout = await page.locator(".sidebar-app-foot").evaluate(foot => {
    const rail = foot.closest(".project-rail");
    if (!rail) return null;
    const track = rail.getBoundingClientRect();
    const area = foot.getBoundingClientRect();
    const center = track.left + rail.clientLeft + rail.clientWidth / 2;
    const bottom = track.top + rail.clientTop + rail.clientHeight - parseFloat(getComputedStyle(rail).paddingBottom);
    const buttons = [...foot.querySelectorAll(":scope > button")];
    const boxes = buttons.map(button => button.getBoundingClientRect());
    const fits = (el: Element) => el.scrollWidth <= el.clientWidth + 1 && el.scrollHeight <= el.clientHeight + 1;
    return {
      labels: buttons.map(button => button.getAttribute("aria-label") ?? button.textContent),
      docked: Math.abs(area.bottom - bottom) <= 1 && Math.abs(area.left + area.width / 2 - center) <= 1
        && area.left >= Math.max(track.left, 0) && area.right <= Math.min(track.right, innerWidth)
        && area.top >= Math.max(track.top, 0) && area.bottom <= innerHeight && fits(foot),
      stacked: boxes.every((box, i) => box.width >= 30 && box.height >= 30 && Math.abs(box.left + box.width / 2 - center) <= 1
        && box.top >= (i ? boxes[i - 1].bottom : area.top) && box.bottom <= area.bottom
        && box.left >= area.left && box.right <= area.right && fits(buttons[i])),
    };
  });
  assert.ok(layout, "Place the app footer inside the Project rail");
  assert.deepEqual(layout.labels, ["Settings", ...(update ? [update] : []), "Keyboard shortcuts"],
    "Keep only Settings and keyboard shortcuts on the Project rail, with an update button between them when available");
  assert.ok(layout.docked, "Center the app footer at the bottom of the Project rail at " + width + "px");
  assert.ok(layout.stacked, "Stack centered 30×30px or larger actions without overlap or clipping at " + width + "px");
}

export async function checkUpdates(page: Page, size: string, width: number, out: string) {
  const footer = page.locator(".sidebar-app-foot");
  const modal = page.getByRole("dialog", { name: "Desktop update" });
  const capture = async (scene: string) => {
    await checkUiBaseline(page, scene);
    await page.screenshot({ path: join(out, "efficiency", "update-" + scene + "-" + size + "-" + width + ".png"), animations: "disabled" });
  };
  for (const [status, label] of [["available", "Update available"], ["downloading", "Downloading update"], ["downloaded", "Update ready"]] as const) {
    await page.evaluate(status => window.showUpdate(status), status);
    const trigger = footer.getByRole("button", { name: label });
    await trigger.waitFor();
    await checkRailFooter(page, width, label);
    await trigger.hover();
    assert.ok(await usesColorToken(trigger, "color", status === "downloaded" ? "--green-foreground" : "--blue"),
      "Preserve DesktopUpdates semantic status color on hover inside the Project rail");
    assert.ok(await usesColorToken(trigger, "backgroundColor", status === "downloaded" ? "--green-soft" : "--sidebar-accent"),
      "Keep the downloaded update background green and the other update states on the sidebar accent on hover");
    await capture(status);
    await trigger.click();
    await modal.waitFor();
    assert.ok(await modal.evaluate(dialog => {
      const box = dialog.getBoundingClientRect();
      return dialog.matches("dialog:modal") && box.top >= 44 && box.bottom <= innerHeight && box.left >= 0 && box.right <= innerWidth
        && dialog.scrollWidth <= dialog.clientWidth + 1 && [...dialog.querySelectorAll("button")].every(button => {
          const rect = button.getBoundingClientRect();
          return rect.left >= box.left && rect.right <= box.right && rect.top >= box.top && rect.bottom <= box.bottom
            && button.scrollWidth <= button.clientWidth + 1;
        });
    }), "Keep every action visible inside the native update dialog");
    const numbers = modal.locator(".update-versions dd, .update-progress strong, .update-progress span span");
    assert.equal(await numbers.count(), status === "downloading" ? 5 : 2);
    assert.ok(await numbers.evaluateAll(nodes => nodes.every(node => getComputedStyle(node).fontFamily.includes("monospace"))),
      "Use the monospace font for versions and download progress");
    if (status === "downloading") assert.equal(await modal.getByRole("progressbar").evaluate(el => (el as HTMLProgressElement).value), 42);
    await capture(status + "-dialog");
    await page.keyboard.press("Escape");
    await modal.waitFor({ state: "detached" });
  }
  await footer.getByRole("button", { name: "Settings", exact: true }).click();
  const settings = page.getByRole("complementary", { name: "Settings navigation" });
  await settings.getByRole("button", { name: /Control Plane/ }).click();
  const systemPage = page.getByLabel("Settings: Control Plane & Updates");
  await systemPage.getByRole("button", { name: "Check for updates" }).click({ trial: true });
  assert.ok(await settings.evaluate(el => el.scrollWidth <= el.clientWidth + 1 && el.scrollHeight <= el.clientHeight + 1));
  await capture("settings");
  await settings.getByRole("button", { name: "Back to app" }).click();
  await page.evaluate(() => window.showUpdate("idle"));
  await footer.locator(".sidebar-update").waitFor({ state: "detached" });
  console.log(size + " passed desktop update icons, dialogs and Settings at " + width + "px");
}

export async function checkRequiredUpdate(page: Page, size: string, out: string) {
  const panel = page.getByRole("region", { name: "Required desktop update" });
  const capture = async (scene: string, labels: string[]) => {
    for (const name of ["View release", ...labels]) {
      await panel.getByRole("button", { name, exact: true }).click({ trial: true });
    }
    assert.ok(await panel.evaluate(el => {
      const card = el.closest(".connection-card")!;
      const rect = card.getBoundingClientRect();
      return [card, el, ...el.querySelectorAll("button, progress")].every(item => {
        const box = item.getBoundingClientRect();
        return box.left >= rect.left && box.right <= rect.right && box.top >= Math.max(44, rect.top)
          && box.bottom <= Math.min(innerHeight, rect.bottom) && item.scrollWidth <= item.clientWidth + 1;
      });
    }), "Keep the entire update card and its actions readable below the window bar");
    await checkUiBaseline(page, scene);
    await page.mouse.move(0, 0);
    await page.screenshot({ path: join(out, "control-update-" + scene + "-" + size + ".png"), animations: "disabled" });
  };
  await capture("required", ["Download Troupe v0.2.0"]);
  await panel.getByRole("button", { name: "Download Troupe v0.2.0" }).click();
  assert.equal(await panel.getByRole("progressbar").evaluate(el => (el as HTMLProgressElement).value), 42);
  await capture("downloading", ["Cancel download"]);
  await page.evaluate(() => window.showUpdate("downloaded"));
  await capture("ready", ["Show in Finder", "Open installer"]);
  console.log(size + " passed required desktop download, progress and verified installer actions");
}

export async function checkControlAhead(page: Page, size: string, out: string) {
  const trigger = page.getByRole("button", { name: "Update available" });
  await trigger.waitFor();
  if (size === "800x600") await page.getByRole("separator", { name: "Resize sidebar", exact: true }).press("Home");
  const notice = page.getByRole("status").filter({ hasText: "Control plane upgraded to v0.2.0" });
  await notice.waitFor();
  assert.ok(await notice.evaluate(el => {
    const rect = el.getBoundingClientRect();
    return rect.left >= 0 && rect.right <= innerWidth && rect.top >= 0 && rect.bottom <= innerHeight
      && el.scrollWidth <= el.clientWidth + 1;
  }), "Keep the compatible update notification readable");
  const width = size === "800x600" ? 200 : SIDEBAR_DEFAULT_WIDTH;
  assert.equal((await page.locator("aside.sidebar").boundingBox())!.width, width);
  await checkRailFooter(page, width, "Update available");
  await page.screenshot({ path: join(out, "control-update-compatible-" + size + ".png"), animations: "disabled" });
  console.log(size + " passed compatible update reminder and Settings icon at " + width + "px");
}
