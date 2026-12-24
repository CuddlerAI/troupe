import assert from "node:assert/strict";
import { join } from "node:path";
import type { Page } from "playwright-core";
import type { Machine } from "../../src/generated/contract";
import { pluginScenario } from "../plugin-scenario";
import { checkSidebarFooter, checkUiBaseline, eachWindow, insideOf } from "./browser";

const local = "machine:9c1e5b7a2d4f60838e2a1b7c5d9f0e34";
const other = "machine:5b20d6e1f93a47c8a0e4b6d2c1f8e795";
const secretHcId = "hc-secret-ctrl-9c1e5b7a2d4f";
const longMachineName = "build-worker-eastasia-production-01";

async function check(page: Page, size: string, out: string) {
  const step = (text: string) => console.log(size + " passed " + text);
  const inside = insideOf(".plugin-form");
  await page.getByRole("button", { name: "Set up later", exact: true }).click();
  await page.locator(".settings-trigger").click();
  await page.getByRole("button", { name: /Plugins/ }).click();

  const pluginsPage = page.getByLabel("Settings: Plugins");
  await pluginsPage.waitFor();
  assert.equal(await pluginsPage.locator(".admin-header").count(), 0, "Plugins page must not duplicate admin-header");
  assert.ok(await pluginsPage.locator(".topbar-right").getByRole("button", { name: "+ New Plugin", exact: true }).isVisible());
  assert.equal(await pluginsPage.locator("article.plugin-card").count(), 2);
  await checkSidebarFooter(page);
  await checkUiBaseline(page, size + " Plugins installed list");
  await page.screenshot({ path: join(out, "plugin-installed-" + size + ".png"), animations: "disabled" });
  step("Installed Plugins cards render cleanly with topbar + New Plugin CTA");

  await pluginsPage.getByRole("tab", { name: "Fleet Health Matrix" }).click();
  const matrix = pluginsPage.getByRole("table", { name: "Plugin health across machines" });
  await matrix.waitFor();
  const matrixText = (await matrix.textContent()) ?? "";
  assert.ok(matrixText.includes(longMachineName), "Fleet Health Matrix must render registered long machine name");
  assert.equal(matrixText.includes(secretHcId) || matrixText.includes(local), false, "Fleet Health Matrix leaked hcMachineId");
  assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth), "Fleet Health Matrix overflows page horizontally");
  await checkUiBaseline(page, size + " Plugins Fleet Health Matrix");
  await page.screenshot({ path: join(out, "plugin-matrix-" + size + ".png"), animations: "disabled" });
  step("Fleet Health Matrix fits cleanly without hcMachineId leak or horizontal overflow");

  await matrix.getByRole("button", { name: "claude: Sign in required" }).click();
  const healthDrawer = page.locator("dialog.settings-drawer[open]");
  await healthDrawer.waitFor();
  assert.ok(await healthDrawer.evaluate(el => getComputedStyle(el).getPropertyValue("-webkit-app-region") === "no-drag"),
    "Slide-over drawer must set -webkit-app-region: no-drag");
  await healthDrawer.getByLabel("Sign-in terminal", { exact: true }).waitFor();
  const healthCheck = await healthDrawer.evaluate(el => {
    const names = [...el.querySelectorAll(".plugin-health-table .plugin-health-machine-name")];
    const wrapped = names.filter(span => {
      const range = document.createRange();
      range.selectNodeContents(span);
      const lines = new Set([...range.getClientRects()].map(rect => Math.round(rect.top)));
      return lines.size !== 1;
    }).map(span => span.textContent);
    const body = el.querySelector(".settings-drawer-body")!;
    return {
      count: names.length,
      wrapped,
      drawerScroll: el.scrollWidth,
      drawerClient: el.clientWidth,
      bodyScroll: body.scrollWidth,
      bodyClient: body.clientWidth,
      pageScroll: document.documentElement.scrollWidth,
      innerWidth: window.innerWidth,
    };
  });
  assert.ok(
    healthCheck.count >= 3
    && healthCheck.wrapped.length === 0
    && healthCheck.drawerScroll <= healthCheck.drawerClient + 1
    && healthCheck.bodyScroll <= healthCheck.bodyClient + 1
    && healthCheck.pageScroll <= healthCheck.innerWidth,
    `Health table machine name wrapped or overflowed: ${JSON.stringify(healthCheck)}`,
  );
  await checkUiBaseline(page, size + " Plugin drawer Health & Sign in");
  await page.screenshot({ path: join(out, "plugin-drawer-health-" + size + ".png"), animations: "disabled" });
  step("Fleet Health Matrix click opens drawer on Health & Sign in with single-line machine names and embedded terminal");

  await healthDrawer.getByRole("tab", { name: "Danger Zone" }).click();
  await healthDrawer.getByRole("button", { name: "Delete plugin", exact: true }).click();
  const dangerAlert = healthDrawer.locator('[role="alert"]');
  await dangerAlert.waitFor();
  const dangerText = (await healthDrawer.textContent()) ?? "";
  assert.equal((dangerText.match(/Global Antigravity MCP entry/g) ?? []).length, 1, "Danger Zone duplicated impact list");
  await checkUiBaseline(page, size + " Plugin drawer Danger Zone confirmation");
  await page.screenshot({ path: join(out, "plugin-drawer-danger-" + size + ".png"), animations: "disabled" });
  step("Danger Zone renders deduplicated confirmation alert cleanly");

  await healthDrawer.getByRole("button", { name: "Close drawer", exact: true }).click();
  await healthDrawer.waitFor({ state: "detached" });
  assert.ok(await page.getByRole("complementary", { name: "Settings navigation" }).isVisible(), "Closing drawer must keep Settings open");

  await pluginsPage.getByRole("tab", { name: /Installed Plugins/ }).click();
  await pluginsPage.locator("article.plugin-card", { hasText: "Sentry" }).getByRole("button", { name: "Configure", exact: true }).click();
  const configDrawer = page.locator("dialog.settings-drawer[open]");
  await configDrawer.waitFor();
  const form = configDrawer.locator(".plugin-form");
  const radios = form.getByRole("radio");
  assert.equal(await radios.count(), 2);
  assert.ok(await radios.evaluateAll(inputs => inputs.every(input => {
    const text = document.createRange();
    text.selectNodeContents(input.closest("label")!);
    text.setStartAfter(input);
    const width = input.getBoundingClientRect().width;
    return width > 0 && width <= 24 && text.getClientRects().length === 1;
  })), "Plugin role scope radio inputs have wrong width or wrapped labels");
  step("Plugin role scope radio buttons and single-line labels fit cleanly");
  for (const text of ["Credential file on Control plane", "Credential file on Unregistered machine " + other]) {
    const label = form.locator("label", { hasText: text });
    await label.waitFor();
    await label.scrollIntoViewIfNeeded();
    assert.ok(await inside(label), text + " label clipped in form");
    assert.ok(await inside(label.locator("input")), text + " input clipped in form");
  }
  assert.equal((await form.textContent())!.includes(local), false, "Plugin form leaked control plane hc core ID");
  assert.ok(await form.evaluate(el => el.scrollWidth <= el.clientWidth + 1), "Plugin form overflows horizontally");
  assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth), "Plugins page overflows horizontally");
  await checkUiBaseline(page, size + " Plugin drawer Configuration");
  step("PAT credential file labels and inputs fit cleanly without horizontal overflow");
  await page.screenshot({ path: join(out, "plugin-machines-" + size + ".png"), animations: "disabled" });
  await page.keyboard.press("Escape");
  await configDrawer.waitFor({ state: "detached" });
  assert.ok(await page.getByRole("complementary", { name: "Settings navigation" }).isVisible(), "Escape on drawer must not exit Settings");
}

eachWindow(() => {
  const scenario = pluginScenario();
  scenario.control.controlMachineId = local;
  const controlNode: Machine = {
    id: "machine:control-node",
    hcMachineId: secretHcId,
    config: { name: longMachineName, canSleep: false, profileId: "machine-profile:common" },
    address: { kind: "control" },
    connection: "online",
    hcVersionStatus: "supported",
    setup: { kind: "ready" },
    cliHealth: [],
    toolHealth: [],
  };
  scenario.control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "machine", value: controlNode } } });
  const sentry = scenario.plugin("plugin:sentry")!;
  if (sentry.config.auth.kind !== "pat") throw Error("Sentry should be a PAT plugin");
  scenario.control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "plugin", value: { ...sentry,
    config: { ...sentry.config, auth: { ...sentry.config.auth, credentialFiles: [...sentry.config.auth.credentialFiles,
      { machineId: local, path: "/srv/local.env" }, { machineId: other, path: "/srv/other.env" }] } } } } } });
  return scenario.control;
}, check).catch(error => { console.error(error); process.exitCode = 1; });
