import assert from "node:assert/strict";
import { join } from "node:path";
import type { Page } from "playwright-core";
import type { ProjectTerminalRoot } from "../../src/generated/contract";
import { sessionScenario } from "../session-scenario";
import { checkUiBaseline, eachWindow, insideOf } from "./browser";
import { addProfile } from "./workspace-showcase";

const machine = "dev-workstation-multi-region-integration-server-508";
const path = "/srv/engineering/troupe/projects/long-running-development-environment/right-sidebar-role-and-terminal";
const primary: ProjectTerminalRoot = { id: "project:machine:primary", label: "Project", machineId: "machine:primary",
  kind: "project", path, available: true };
const spare: ProjectTerminalRoot = { ...primary, id: "project:machine:spare", machineId: "machine:spare", available: false };
const checkout: ProjectTerminalRoot = { ...primary, id: "agent:rd", label: "RD", kind: "worktree",
  branch: "rd/feat-right-sidebar-terminal", path: path + "/worktrees/rd" };

function stage() {
  const task = sessionScenario();
  task.start();
  task.update({ name: "Review terminal behavior", currentProfileId: "cli-profile:dev", managerMachineId: "machine:primary" });
  addProfile(task, { machine, model: "codex-development-model-extended-context-2026-12" });
  const { control, projectId } = task;
  control.handle("projectTerminal.roots", () => ({ roots: [primary, spare, checkout], defaultRootId: primary.id }));
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "machine", value: {
    id: spare.machineId, config: { name: "build-host", canSleep: false }, connection: "offline", cliHealth: [], toolHealth: [],
    address: { kind: "ssh", host: "build-host" }, setup: { kind: "ready" }, hcVersionStatus: "supported",
  } } } });
  ["shell 1", "build", "tests", "integration-and-acceptance-tests", "logs", "dev server"].forEach((name, i) => {
    const root = i === 1 ? spare : primary;
    control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "projectTerminal", value: {
      id: "pterm:" + i, name, machineId: root.machineId, rootId: root.id, projectId, cwd: root.path, createdAt: String(i),
      terminal: { machineId: root.machineId, hcTerminalId: "t" + i },
    } } } });
  });
  return control;
}

async function setup(page: Page) {
  await page.addInitScript(() => {
    window.troupe.panes.attach = (request, events) => {
      setTimeout(() => {
        events.paint(request.cols, request.rows);
        const output = request.hcTerminalId === "t2" ? "$ npm test\r\nProcess finished.\r\n"
          : "$ git status --short\r\n M client/src/right-split.css\r\n$ git branch --show-current\r\nrd/feat-right-sidebar-terminal\r\n$ ";
        events.data(new TextEncoder().encode(output), performance.now());
        if (request.hcTerminalId === "t2") events.closed({ reason: "exited", exitCode: 1 });
      }, 10);
      return { input() {}, resize() {}, focus() {}, credit() {}, resync() {}, close() {} };
    };
  });
}

async function check(page: Page, size: string, out: string) {
  if (size === "800x600") {
    await page.getByRole("separator", { name: "Resize sidebar", exact: true }).press("Home");
    assert.equal(await page.locator("aside.sidebar").evaluate(el => el.getBoundingClientRect().width), 200);
  }
  await page.getByRole("button", { name: "Show right sidebar", exact: true }).waitFor();
  await page.keyboard.press("Control+Shift+t");
  const panel = page.getByRole("region", { name: "Terminal panel" });
  const tabs = panel.getByRole("tablist");
  const root = panel.getByRole("combobox");
  const toolbar = page.getByRole("tablist", { name: "Right sidebar tabs" });
  await panel.waitFor();
  assert.equal(await toolbar.getByRole("tab", { name: "Roles" }).locator('circle[fill="currentColor"]').count(), 2);
  await panel.locator(".xterm.focus").waitFor();
  await page.waitForFunction(() => document.querySelector(".project-terminal select")?.getAttribute("title")?.includes("/srv/"));
  assert.ok((await root.getAttribute("title"))?.includes(machine));
  assert.equal(await tabs.getByRole("tab").count(), 6);
  const shot = async (name: string) => {
    await page.mouse.move(1, 1);
    for (const locator of [root, ...await panel.locator(".explorer-actions button, .browser-tab-new, .shell-recovery button").all()]) {
      assert.ok(await insideOf(".project-terminal")(locator), "Keep the directory picker and actions inside the panel");
    }
    assert.ok(await panel.evaluate(el => el.scrollWidth <= el.clientWidth + 1));
    await checkUiBaseline(page, size + " " + name);
    await page.screenshot({ path: join(out, "project-terminal-" + name + "-" + size + ".png") });
  };
  await tabs.getByRole("tab", { name: "build", exact: true }).click();
  await panel.getByRole("button", { name: "Open on " + machine }).waitFor();
  await shot("offline");
  await tabs.getByRole("tab", { name: "tests", exact: true }).click();
  await panel.getByText("Process exited (code 1)").waitFor();
  await shot("exited");
  await tabs.getByRole("tab", { name: "dev server" }).click();
  assert.ok(await tabs.evaluate(el => el.scrollLeft > 0), "Scroll an overflowing tab strip to the active shell");
  await tabs.getByRole("tab", { name: "shell 1" }).click();
  await panel.locator(".xterm.focus").waitFor();
  await shot("live");
  const first = tabs.getByRole("tab", { name: "shell 1", exact: true });
  await first.focus();
  await page.keyboard.press("ArrowRight");
  await panel.getByRole("button", { name: "Open on " + machine }).waitFor();
  assert.ok(await tabs.getByRole("tab", { name: "build", exact: true }).evaluate(el => document.activeElement === el),
    "Shell navigation must keep focus on the selected tab");
  await page.keyboard.press("ArrowLeft");
  assert.ok(await first.evaluate(el => document.activeElement === el));
  await toolbar.getByRole("tab", { name: "Roles" }).click();
  await toolbar.getByRole("tab", { name: "Roles" }).focus();
  await page.keyboard.press("ArrowRight");
  await panel.locator(".xterm").waitFor();
  assert.ok(await toolbar.getByRole("tab", { name: "Terminal" }).evaluate(el => document.activeElement === el),
    "A mounted xterm must not interrupt keyboard navigation across the main tabs");
  await page.keyboard.press("ArrowRight");
  assert.ok(await toolbar.getByRole("tab", { name: "Browser" }).evaluate(el => document.activeElement === el));
  await toolbar.getByRole("tab", { name: "Terminal" }).click();
  await panel.locator(".xterm.focus").waitFor();
  console.log(size + " passed Project terminal tabs, long directory, offline recovery, exit status and keyboard focus");
}

eachWindow(stage, check, setup).catch(error => { console.error(error); process.exitCode = 1; });
