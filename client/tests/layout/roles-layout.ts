import assert from "node:assert/strict";
import type { Locator, Page } from "playwright-core";
import { join } from "node:path";
import { creationScenario } from "../board-creation";
import { checkEqualRowCards, checkProjectRoleRows, checkUiBaseline, eachWindow, usesColorToken } from "./browser";

const machine = "build-worker-eastasia-production-inference-accelerator-02";
const model = "gpt-5.4-extended-reasoning-preview-2026-12-20-ultra-long";

function scenario() {
  const control = creationScenario(machine);
  let projectSequence = 0;
  control.handle("project.create", input => {
    const id = `project:repo-${++projectSequence}`;
    const value = {
      id,
      hostingAccess: "ready" as const,
      repoConfigMode: "repo" as const,
      repoConfigFingerprint: "repo-fingerprint",
      repoConfigBranchMismatch: true,
      repoRoles: [
        { role: "rd", name: "RD", writesCode: true, status: "unresolved" as const, roleId: "role:rd" },
        { role: "reviewer", name: "Reviewer", writesCode: false, status: "projectOnly" as const, roleId: `role:repo:${id.replaceAll(":", "_")}:reviewer` },
      ],
      commandApprovals: [{ kind: "prepare" as const, fingerprint: "prepare-fingerprint", commandPreview: "pnpm test --coverage", status: "pending" as const, updatedAt: "now" }],
      config: input,
    };
    control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "project", value } } });
    return value;
  });
  control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "cliProfile", value: {
    id: "cli-profile:p1", config: { name: model, model, cli: "codex", reasoning: "high", flags: [], machineId: "machine:m1" },
  } } } });
  for (const [name, instructions] of [
    ["RD", "Implement changes and verify them against the acceptance criteria."],
    ["Reviewer", "Review pull requests for correctness and regression risk."],
    ["Designer", "Check keyboard navigation and accessibility."],
    ["QA", "Exercise the release workflow and report reproducible issues."],
    ["Expert", "Investigate technical questions and cite sources."],
    ["Auditor", "Check permissions and review operational risks."],
  ]) {
    control.emit({ kind: "domainChanged", change: { operation: "upsert", entity: { resource: "role", value: {
      id: "role:" + name.toLowerCase(), config: { name, instructions, writesCode: name === "RD" },
    } } } });
  }
  control.handle("project.probeDirectory", () => ({ exists: true, kind: "git", branch: "main", hasDotTroupe: true, dotTroupe: {
    name: "Troupe", integrationBranch: "main", trackerUrl: "https://tracker.example/roles", roleCount: 6,
    roles: [
      { role: "rd", name: "RD", writesCode: true, hasGlobalRole: false, matchedRoleId: null },
      { role: "reviewer", name: "Reviewer", writesCode: false, hasGlobalRole: false, matchedRoleId: null },
    ], hasRules: true, hasManager: true, hasDashboard: true, pendingCommandsCount: 1,
  } }));
  return control;
}

async function setupRoleWindow(page: Page) {
  await page.emulateMedia({ reducedMotion: "reduce", colorScheme: "dark" });
  await page.addInitScript(() => {
    Object.assign(window, { windowChrome: {
      platform: "darwin", isFullScreen: async () => false, onFullScreenChange: () => () => {},
    } });
  });
}

async function checkWindowClearance(dialog: Locator) {
  const { top, bottom, gap, height } = await dialog.evaluate(el => {
    const box = el.getBoundingClientRect();
    return { top: box.top, bottom: box.bottom, gap: getComputedStyle(el).getPropertyValue("--dialog-top-gap").trim(),
      height: innerHeight };
  });
  assert.equal(gap, "44px", "Exercise Roles with the macOS traffic lights visible.");
  assert.ok(top >= 44 && bottom <= height, "Reserve --dialog-top-gap above the centered Roles dialog and keep it within the viewport.");
}

async function dragToBackdrop(page: Page, dialog: Locator, text: Locator) {
  await text.scrollIntoViewIfNeeded();
  const box = (await text.boundingBox())!;
  const dialogBox = (await dialog.boundingBox())!;
  const y = box.y + Math.min(18, box.height / 2);
  await page.mouse.move(box.x + 30, y);
  await page.mouse.down();
  await page.mouse.move(dialogBox.x - 8, y, { steps: 8 });
  await page.mouse.up();
}

async function clickBackdrop(page: Page, dialog: Locator) {
  const box = (await dialog.boundingBox())!;
  await page.mouse.click(box.x - 8, box.y + box.height / 2);
}

async function checkDraft(page: Page, editor: Locator, field: Locator, draft: string) {
  await field.fill(draft);
  await dragToBackdrop(page, editor, field);
  assert.ok(await editor.isVisible(), "Keep the role editor open when a selection drag ends outside its bounds.");
  assert.equal(await field.inputValue(), draft, "Preserve unsaved role text when a selection drag ends on the backdrop.");
  await clickBackdrop(page, editor);
  assert.ok(await editor.isVisible(), "Keep the role editor open on backdrop clicks.");
  assert.equal(await field.inputValue(), draft, "Preserve unsaved role text when the backdrop is clicked.");
}

async function checkRolePointers(page: Page, roleModal: Locator, roleButton: Locator) {
  const viewport = page.viewportSize()!;
  const size = `${viewport.width}x${viewport.height}`;
  await dragToBackdrop(page, roleModal, roleModal.locator("#tpl-role-instructions"));
  assert.ok(await roleModal.isVisible(), "Close Global Roles modal only when the pointer starts and ends on the backdrop.");
  await roleModal.getByRole("button", { name: "Default model for Designer", exact: true }).click();
  const roleMenu = page.getByRole("listbox", { name: "Default model for Designer", exact: true });
  await roleMenu.waitFor();
  await checkUiBaseline(page, size + " role model menu open");
  await clickBackdrop(page, roleModal);
  await roleMenu.waitFor({ state: "hidden" });
  assert.ok(await roleModal.isVisible(), "A backdrop click while the model menu is open must close only the menu.");
  await clickBackdrop(page, roleModal);
  await roleModal.waitFor({ state: "hidden" });

  await roleButton.click();
  const reopened = page.getByRole("dialog", { name: "Global Roles", exact: true });
  await checkDraft(page, reopened, reopened.locator("#tpl-role-instructions"), "Unsaved review instructions.");
  await reopened.getByRole("button", { name: "Close", exact: true }).click();
  await reopened.waitFor({ state: "hidden" });
}

async function check(page: Page, size: string, out: string) {
  const narrow = size === "800x600";
  await page.getByRole("button", { name: "Set up later", exact: true }).click();
  if (narrow) {
    await page.getByRole("separator", { name: "Resize sidebar", exact: true }).press("Home");
    assert.equal((await page.locator("aside.sidebar").boundingBox())!.width, 200);
  }
  const settings = page.locator(".settings-trigger");
  for (const theme of ["dark", "light"] as const) {
    await page.emulateMedia({ colorScheme: theme });
    await page.locator("html[data-theme=" + theme + "]").waitFor();
    if (theme === "dark") {
      await settings.click();
      await page.getByRole("button", { name: /^Roles/ }).click();
    } else {
      await settings.focus();
      await page.keyboard.press("Meta+k");
      const palette = page.getByRole("dialog", { name: "Command palette" });
      await palette.getByRole("combobox").fill("settings roles");
      await palette.getByText("Settings: Roles", { exact: true }).click();
    }
    const roles = page.getByLabel("Settings: Roles");
    const designer = roles.getByRole("button", { name: "Edit role Designer" });
    await designer.waitFor();
    assert.equal(await roles.locator(".template-role-card").count(), 6);
    await checkEqualRowCards(page, ".template-role-grid", ".template-role-card", size + " " + theme + " Roles");
    await capture(roles, "roles", theme);
    if (narrow && theme === "dark") {
      await designer.click();
      const modal = page.getByRole("dialog", { name: "Global Roles", exact: true });
      await checkWindowClearance(modal);
      await checkUiBaseline(page, size + " Global Roles modal");
      await checkRolePointers(page, modal, designer);
    }
    await page.getByRole("button", { name: "Back to app", exact: true }).click();
    await page.getByRole("button", { name: "New project", exact: true }).click();
    const create = page.getByRole("dialog", { name: "Create Project & Team" });
    await create.getByLabel("Project folder", { exact: true }).fill("/workspace/troupe");
    await create.getByText(/Git repository detected/).waitFor();
    await create.getByText(".troupe/ detected", { exact: true }).waitFor();
    assert.equal(await create.getByText("Initialize .troupe/ after creation", { exact: true }).count(), 0);
    await checkWindowClearance(create);
    await create.locator(".dot-troupe-preview").scrollIntoViewIfNeeded();
    await create.getByText("No global · Reviewer", { exact: true }).waitFor();
    const useRepo = create.getByRole("checkbox", { name: /Use repository .troupe/ });
    assert.ok(await useRepo.isChecked());
    await useRepo.scrollIntoViewIfNeeded();
    await capture(create, "create-project-source", theme);
    await useRepo.uncheck();
    assert.equal(await create.locator(".dot-troupe-preview").count(), 0);
    await capture(create, "create-project-local", theme);
    await useRepo.check();
    await create.locator(".modal-body").evaluate(el => { el.scrollTop = el.scrollHeight; });
    const choices = create.locator('[role="group"][aria-label="Pick roles"]');
    for (const name of ["RD", "Reviewer"]) {
      const choice = choices.locator("button.role-toggle").filter({ hasText: name }).first();
      await choice.evaluate(el => (el as HTMLButtonElement).click());
      const startup = create.getByRole("button", { name: name + " startup" });
      assert.equal(await startup.count(), 1);
      assert.equal(await startup.innerText(), "On-demand");
    }
    await create.getByRole("button", { name: "RD startup" }).click();
    await create.getByRole("option", { name: "Pre-start ×2", exact: true }).click();
    await checkPicker(create, "create-project", theme);
    await create.getByRole("button", { name: theme === "dark" ? "Cancel" : "Create & Start Chat", exact: true }).click();
    await create.waitFor({ state: "hidden" });
  }

  await page.getByText('Created project "troupe"', { exact: true }).waitFor({ state: "hidden" });
  for (const theme of ["light", "dark"] as const) {
    await page.emulateMedia({ colorScheme: theme });
    await page.locator("html[data-theme=" + theme + "]").waitFor();
    await page.locator(".tree-project-row").click({ button: "right" });
    await page.getByRole("menuitem", { name: "Edit project settings...", exact: true }).click();
    const edit = page.getByRole("dialog", { name: "Edit project settings" });
    await edit.getByRole("tab", { name: "Team & roles" }).click();
    await checkWindowClearance(edit);
    await checkPicker(edit, "project-team", theme);
    await edit.locator("summary").first().click();
    await edit.getByLabel("RD project role rules").fill("Run the targeted tests before requesting review.");
    await capture(edit, "project-team-details", theme);
    await edit.getByRole("button", { name: "Cancel", exact: true }).click();
    await edit.waitFor({ state: "hidden" });
  }
  console.log(size + " passed Roles, Create Project and Project Team in both themes");

  async function checkPicker(dialog: Locator, name: string, theme: string) {
    await dialog.locator(".project-role-picker").scrollIntoViewIfNeeded();
    if (narrow) await dialog.locator(".modal-body").evaluate(el => { el.scrollTop += 8; });
    await checkProjectRoleRows(dialog, narrow);
    const rd = dialog.getByRole("button", { name: "RD startup" });
    const reviewer = dialog.getByRole("button", { name: "Reviewer startup" });
    const trigger = dialog.getByRole("button", { name: "Reviewer model" });
    const remove = dialog.getByRole("button", { name: "Remove Reviewer" });
    assert.equal(await trigger.locator(".model-id").textContent(), model);
    assert.ok((await trigger.locator(".combo-model-caption").innerText()).includes(machine));
    await page.mouse.move(0, 0);
    assert.equal(await rd.innerText(), "Pre-start ×2");
    assert.equal(await remove.getAttribute("title"), "Remove Reviewer");
    assert.ok(await usesColorToken(rd, "backgroundColor", "--blue-soft"));
    assert.ok(await usesColorToken(rd, "color", "--blue-foreground"));
    assert.ok(await usesColorToken(reviewer, "color", "--dim-foreground"));
    await capture(dialog, name, theme);
    await remove.hover();
    assert.ok(await usesColorToken(remove, "backgroundColor", "--red-soft"));
    await checkUiBaseline(page, name + " " + size + " " + theme + " Remove hover");
    await trigger.hover();
    assert.ok(await usesColorToken(trigger, "borderTopColor", "--border-strong"));
    await checkUiBaseline(page, name + " " + size + " " + theme + " Model hover");
    await trigger.click();
    const models = dialog.getByRole("listbox", { name: "Reviewer model" });
    await models.waitFor();
    await page.mouse.move(0, 0);
    assert.ok(await usesColorToken(trigger, "backgroundColor", "--hover-subtle"));
    await capture(dialog, name + "-model", theme);
    await page.keyboard.press("Escape");
    await models.waitFor({ state: "hidden" });
    await reviewer.click();
    const menu = dialog.getByRole("listbox", { name: "Reviewer startup" });
    await menu.waitFor();
    assert.ok(await menu.evaluate(el => {
      const r = el.getBoundingClientRect();
      return r.top >= 0 && r.left >= 0 && r.right <= innerWidth && r.bottom <= innerHeight
        && [r.left + 6, r.right - 6].every(x => [r.top + 6, r.bottom - 6].every(y => el.contains(document.elementFromPoint(x, y))));
    }), "Keep the Startup menu visible and clickable up to all four corners.");
    await capture(dialog, name + "-startup", theme);
    await clickBackdrop(page, dialog);
    await menu.waitFor({ state: "detached" });
    assert.ok(await dialog.isVisible(), "A backdrop click must only close the Startup menu.");
    assert.ok(await reviewer.evaluate(el => el === document.activeElement), "Restore focus on Startup after a backdrop click.");
    assert.equal(await reviewer.innerText(), "On-demand");
  }

  async function capture(area: Locator, name: string, theme: string) {
    const label = name + "-" + size + "-" + theme;
    const overflow = await area.evaluate(root => [root, ...root.querySelectorAll(
      ".templates-scroll, .template-role-filters, .template-role-card, .template-role-foot, .template-role-model-name, " +
      ".modal-body, .member-grid-row, .member-role-cell, .model-id, .combo-model-caption, .project-summary, button",
    )].filter(el => el.scrollWidth > el.clientWidth + 1
      || (el.scrollHeight > el.clientHeight + 1 && el.matches("button, .model-id, .combo-model-caption")))
      .map(el => el.className));
    assert.deepEqual(overflow, [], label + " must fit without clipped controls or horizontal scrolling");
    await checkUiBaseline(page, label);
    await page.screenshot({ path: join(out, label + ".png"), animations: "disabled" });
  }
}

eachWindow(scenario, check, setupRoleWindow).catch(error => { console.error(error); process.exitCode = 1; });
