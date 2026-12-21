import assert from "node:assert/strict";
import { join } from "node:path";
import type { Locator, Page } from "playwright-core";
import type { ExplorerEntry, ExplorerRoot } from "../../src/generated/contract";
import { sessionScenario } from "../session-scenario";
import { eachWindow } from "./browser";

const project: ExplorerRoot = {
  id: "project", kind: "project", label: "troupe", path: "/projects/troupe",
  machineId: "machine:primary", branch: "release/next", available: true,
};
const agent: ExplorerRoot = {
  id: "agent:rd", kind: "agent", label: "rd", path: "/worktrees/troupe/rd",
  machineId: "machine:primary", branch: "troupe/rd/explorer-sidebar", available: true,
};
const previewPath = "src/control/machine-connection-status-and-recovery.ts";
const hitLine = 62;
const hitText = "export const connectionStatus = resolveConnectionStatus(machine);";
const lines = Array.from({ length: 2400 }, (_, i) => `step(${i + 1});`);
lines[hitLine - 1] = hitText;
lines[hitLine] = "x".repeat(300);
const content = lines.join("\n");

function entry(path: string, kind: ExplorerEntry["kind"] = "file"): ExplorerEntry {
  return { path, name: path.split("/").at(-1)!, kind, hidden: path.startsWith(".") };
}

function stage() {
  const scenario = sessionScenario();
  scenario.start();
  const { control } = scenario;
  control.handle("explorer.roots", () => ({ defaultRootId: project.id, roots: [project, agent] }));
  control.handle("explorer.list", ({ rootId, path }) => {
    const entries = rootId === agent.id ? [entry("handoff.md")] : path === "src" ? [entry("src/control", "directory")]
      : path === "src/control" ? [entry(previewPath)] : [entry("client", "directory"), entry("docs", "directory"),
        entry("src", "directory"), entry(".gitignore"), entry("Cargo.toml"), entry("GLOSSARY.md"), entry("README.md")];
    return { rootId: rootId ?? project.id, path: path ?? "", entries, truncated: false };
  });
  control.handle("explorer.search", ({ mode, query, rootId }) => ({
    rootId: rootId ?? project.id, mode, query, truncated: false,
    files: mode === "names" ? [{ path: previewPath, kind: "file" }] : [],
    matches: mode === "contents" ? [{ path: previewPath, line: hitLine, column: 14, text: hitText }] : [],
  }));
  control.handle("explorer.readFile", ({ rootId, path }) => ({
    rootId: rootId ?? project.id, path, content, sizeBytes: Buffer.byteLength(content), binary: false, truncated: false,
  }));
  return control;
}

async function checkGeometry(page: Page, panel: Locator, controls: Locator[]) {
  const viewport = page.viewportSize()!;
  const bounds = await panel.boundingBox();
  const bar = page.locator(".right-sidebar-bar");
  const header = await bar.boundingBox();
  assert.ok(bounds && header && header.y === 0 && header.y + header.height <= bounds.y + 1,
    "Place the sidebar tabs above the Explorer panel.");
  assert.ok(bounds.width > 0 && bounds.height > 0 && bounds.x >= 0
    && Math.abs(bounds.x + bounds.width - viewport.width) <= 1 && bounds.y + bounds.height <= viewport.height + 1,
    "Keep the Explorer panel within the window.");
  const tabBounds = await bar.getByRole("tablist").boundingBox();
  const toggle = await bar.getByRole("button", { name: "Hide right sidebar" }).boundingBox();
  assert.ok(tabBounds && toggle && tabBounds.x + tabBounds.width <= toggle.x + 1
    && toggle.x + toggle.width <= viewport.width + 1, "Keep sidebar tabs clear of the window controls.");
  const boxes = await Promise.all(controls.map(async control => {
    const rect = await control.boundingBox();
    assert.ok(rect && rect.width > 0 && rect.height > 0
      && rect.x >= bounds.x - 1 && rect.x + rect.width <= bounds.x + bounds.width + 1
      && rect.y >= bounds.y - 1 && rect.y + rect.height <= bounds.y + bounds.height + 1,
      `Keep ${await control.getAttribute("aria-label") || await control.textContent()} fully visible in Explorer.`);
    return rect;
  }));
  boxes.forEach((a, i) => {
    for (const b of boxes.slice(i + 1)) {
      assert.ok(a.x + a.width <= b.x + 1 || b.x + b.width <= a.x + 1
        || a.y + a.height <= b.y + 1 || b.y + b.height <= a.y + 1, "Keep Explorer controls and rows from overlapping.");
    }
  });
  assert.ok(await panel.evaluate(el => [el, ...el.querySelectorAll(".explorer-results, .explorer-source")]
    .every(area => area.scrollWidth <= area.clientWidth + 1) && document.documentElement.scrollWidth <= innerWidth + 1),
    "Contain long branch names, paths, matches and file contents in the sidebar.");
}

async function check(page: Page, size: string, out: string) {
  await page.locator(".topbar-right").getByRole("button", { name: "Show right sidebar" }).click();
  const explorerTab = page.getByRole("tab", { name: "Explorer", exact: true });
  assert.match(await explorerTab.getAttribute("title") ?? "", /Explorer.*(?:Ctrl\+Shift\+|⌘⇧)E/);
  await explorerTab.click();
  const panel = page.getByRole("region", { name: "Explorer panel" });
  const button = (name: string) => panel.getByRole("button", { name, exact: true });
  const root = panel.getByRole("combobox", { name: "Root directory" });
  const toolbar = [root, button("Collapse all"), button("Refresh"), button("More")];
  const modes = [button("Names"), button("Contents")];
  const names = panel.getByPlaceholder("Find files");
  await button("src").click();
  await button("src/control").click();
  await button(previewPath).waitFor();
  await checkGeometry(page, panel, [...toolbar, ...modes, names, button("src"), button("src/control"), button(previewPath)]);
  const screenshot = (view: string) => page.screenshot({ path: join(out, `explorer-${view}-${size}.png`) });
  await screenshot("tree");

  await root.selectOption(agent.id);
  await button("handoff.md").waitFor();
  assert.equal(await button(previewPath).count(), 0);
  await checkGeometry(page, panel, [...toolbar, ...modes, names, button("handoff.md")]);
  await screenshot("worktree");
  await root.selectOption(project.id);
  await button("README.md").waitFor();
  await names.fill("machine");
  await button(previewPath).waitFor();
  await checkGeometry(page, panel, [...toolbar, ...modes, names, button(previewPath)]);
  await screenshot("names");

  await button("Contents").click();
  const contents = panel.getByPlaceholder("Search in files");
  await contents.fill("connection");
  const hit = button(`${previewPath}, line ${hitLine}`);
  await hit.waitFor();
  assert.match(await hit.locator("mark").first().innerText(), /connection/i);
  await checkGeometry(page, panel, [...toolbar, ...modes, contents, hit]);
  await screenshot("contents");

  await hit.click();
  const line = panel.locator(`[data-line="${hitLine}"][aria-current="location"]`);
  await line.waitFor();
  assert.ok(await line.evaluate(el => {
    const rect = el.getBoundingClientRect();
    const view = el.closest(".explorer-source")!.getBoundingClientRect();
    const center = rect.top + rect.height / 2;
    return Math.abs(center - (view.top + view.height / 2)) <= rect.height
      && document.elementFromPoint(rect.left + 2, center)?.closest("[data-line]") === el;
  }), "Scroll the matching line to the center of the preview.");
  const fileTitle = panel.getByTitle(previewPath, { exact: true });
  await checkGeometry(page, panel, [...toolbar, button("Back"), fileTitle, button("Copy path"), button("@ Mention"), line]);
  assert.ok(await fileTitle.evaluate(el => getComputedStyle(el).whiteSpace === "nowrap" && getComputedStyle(el).textOverflow === "ellipsis"),
    "Show the full relative path in a tooltip when the preview title is too narrow.");
  await screenshot("preview");
  await button("Back").click();
  await hit.waitFor();
  assert.equal(await contents.inputValue(), "connection");
  console.log(`Explorer tree, Worktree switch, Names, Contents and preview passed at ${size}`);
}

eachWindow(stage, check, undefined, ["800x600", "1280x800", "1320x840"]).catch(error => {
  console.error(error);
  process.exitCode = 1;
});
