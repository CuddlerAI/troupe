import assert from "node:assert/strict";
import { join } from "node:path";
import type { Page } from "playwright-core";
import { pluginScenario } from "../plugin-scenario";
import { eachWindow, insideOf } from "./browser";

const local = "machine:9c1e5b7a2d4f60838e2a1b7c5d9f0e34";
const other = "machine:5b20d6e1f93a47c8a0e4b6d2c1f8e795";

async function check(page: Page, size: string, out: string) {
  const step = (text: string) => console.log(size + " passed " + text);
  const inside = insideOf(".plugin-form");
  await page.getByRole("button", { name: "Set up later", exact: true }).click();
  await page.locator(".settings-trigger").click();
  await page.getByRole("button", { name: /Plugins/ }).click();
  await page.getByRole("button", { name: "Sentry", exact: true }).click();
  const form = page.locator(".plugin-form");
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
  step("PAT credential file labels and inputs fit cleanly without horizontal overflow");
  await page.screenshot({ path: join(out, "plugin-machines-" + size + ".png") });
}

eachWindow(() => {
  const scenario = pluginScenario();
  scenario.control.controlMachineId = local;
  const sentry = scenario.plugin("plugin:sentry")!;
  if (sentry.config.auth.kind !== "pat") throw Error("Sentry should be a PAT plugin");
  scenario.control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "plugin", value: { ...sentry,
    config: { ...sentry.config, auth: { ...sentry.config.auth, credentialFiles: [...sentry.config.auth.credentialFiles,
      { machineId: local, path: "/srv/local.env" }, { machineId: other, path: "/srv/other.env" }] } } } } } });
  return scenario.control;
}, check).catch(error => { console.error(error); process.exitCode = 1; });
