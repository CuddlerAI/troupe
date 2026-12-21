import assert from "node:assert/strict";
import { join } from "node:path";
import type { Page } from "playwright-core";
import { skillScenario } from "../skill-scenario";
import { checkSidebarFooter, eachWindow, insideOf } from "./browser";

const local = "9c1e5b7a2d4f60838e2a1b7c5d9f0e34";
const other = "5b20d6e1f93a47c8a0e4b6d2c1f8e795";
const unregistered = "Unregistered machine machine:" + other;

async function check(page: Page, size: string, out: string) {
  const step = (text: string) => console.log(size + " passed " + text);
  const inside = insideOf(".skill-sync");
  await page.getByRole("button", { name: "Set up later", exact: true }).click();
  await page.locator(".settings-trigger").click();
  await page.getByRole("button", { name: /Skills & Import/ }).click();
  const address = page.getByRole("textbox", { name: "URL or path" });
  await address.scrollIntoViewIfNeeded();
  assert.ok(await address.evaluate(node => {
    const input = node as HTMLInputElement;
    const form = input.form!;
    const box = input.getBoundingClientRect();
    const style = getComputedStyle(input);
    const context = document.createElement("canvas").getContext("2d")!;
    context.font = getComputedStyle(input, "::placeholder").font;
    const available = input.clientWidth - parseFloat(style.paddingLeft) - parseFloat(style.paddingRight);
    const preview = form.querySelector("button")!.getBoundingClientRect();
    const sameLine = preview.top < box.bottom && preview.bottom > box.top;
    const right = sameLine ? preview.left - parseFloat(getComputedStyle(form).columnGap) : form.getBoundingClientRect().right;
    return available >= context.measureText(input.placeholder).width && Math.abs(box.right - right) <= 1 &&
      form.scrollWidth <= form.clientWidth + 1;
  }), "URL or path must fit its placeholder and fill the space available on its line");
  await page.screenshot({ path: join(out, "skill-import-" + size + ".png") });
  step("full Skill Pack URL or path placeholder and input width");
  const table = page.getByRole("table", { name: "Sync status for Shared Skill" });
  await table.waitFor();
  const machines = table.locator("tbody td:first-child");
  await machines.filter({ hasText: unregistered }).first().waitFor();
  assert.deepEqual(await machines.allTextContents(), [
    "worker",
    "worker",
    "laptop (offline, syncs on reconnect)",
    "Control plane",
    "Control plane",
    "Control plane",
    unregistered,
    unregistered,
    unregistered,
  ]);
  assert.equal((await table.textContent())!.includes(local), false, "Sync table leaked control plane hc core ID");
  const columnsFit = await table.evaluate(el => {
    const container = el.closest(".skill-sync")!;
    const bounds = container.getBoundingClientRect();
    const headers = Array.from(el.querySelectorAll("th"));
    return headers.length > 2 && headers.every(header => {
      const text = document.createRange();
      text.selectNodeContents(header);
      return text.getClientRects().length === 1;
    }) && container.scrollWidth <= container.clientWidth + 1 && Array.from(el.querySelectorAll("th, td")).every(cell => {
      const item = cell.getBoundingClientRect();
      return item.width > 0 && item.left >= bounds.left - 1 && item.right <= bounds.right + 1;
    });
  });
  assert.ok(columnsFit, "Skill sync table header wraps or right columns clip");
  step("Sync table headers stay single-line and all columns fit inside table");
  await checkSidebarFooter(page);
  for (const text of ["Control plane", unregistered]) {
    const cells = machines.filter({ hasText: text });
    for (let i = 0; i < await cells.count(); i++) {
      const cell = cells.nth(i);
      await cell.scrollIntoViewIfNeeded();
      assert.ok(await inside(cell), text + " row clipped in table");
      const cli = cell.locator("xpath=..").locator("td").nth(1);
      assert.ok(await inside(cli), text + " CLI cell clipped in table");
    }
  }
  assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth), "Skills & Import page overflows horizontally");
  step("Control plane and unregistered cores render cleanly without horizontal overflow");
  await page.screenshot({ path: join(out, "skill-local-" + size + ".png") });
}

eachWindow(() => {
  const scenario = skillScenario();
  scenario.control.controlMachineId = "machine:" + local;
  scenario.syncCore(local);
  scenario.syncCore(other);
  return scenario.control;
}, check).catch(error => { console.error(error); process.exitCode = 1; });
