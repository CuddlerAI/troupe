import assert from "node:assert/strict";
import type { Locator, Page } from "playwright-core";

export async function setupTemplateWindow(page: Page) {
  if (page.viewportSize()!.width !== 800) return;
  await page.addInitScript(() => {
    Object.assign(window, { windowChrome: {
      platform: "darwin", isFullScreen: async () => false, onFullScreenChange: () => () => {},
    } });
  });
}

export async function checkWindowClearance(dialog: Locator) {
  const { top, bottom, gap, height } = await dialog.evaluate(el => {
    const box = el.getBoundingClientRect();
    return { top: box.top, bottom: box.bottom, gap: getComputedStyle(el).getPropertyValue("--dialog-top-gap").trim(),
      height: innerHeight };
  });
  assert.equal(gap, "44px", "Exercise Templates with the macOS traffic lights visible.");
  assert.ok(top >= 44 && bottom <= height, "Reserve --dialog-top-gap above the centered Templates dialog and keep it within the viewport.");
}

export async function checkTeamEditor(page: Page, details: Locator) {
  await details.getByRole("button", { name: "Edit team" }).click();
  const editor = page.getByRole("dialog", { name: "Edit team template", exact: true });
  await checkWindowClearance(editor);
  const rows = editor.locator(".member-grid-row");
  assert.equal(await rows.count(), 6);
  const overlaps = await rows.evaluateAll(items => items.filter(row => {
    const badge = row.querySelector(".badge")!.getBoundingClientRect();
    const roleName = document.createRange();
    roleName.selectNodeContents(row.querySelector("strong")!);
    const count = row.querySelector("select")!.getBoundingClientRect();
    const intersectsBadge = (box: DOMRect) => box.left < badge.right && box.right > badge.left &&
      box.top < badge.bottom && box.bottom > badge.top;
    return intersectsBadge(roleName.getBoundingClientRect()) || intersectsBadge(count);
  }).map(row => row.querySelector("strong")!.textContent));
  assert.deepEqual(overlaps, [], "Wrap the Role name and access badge before either overlaps the Team editor's startup selector at 800px.");
  await editor.getByRole("button", { name: "Cancel" }).click();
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
  assert.ok(await editor.isVisible(), "Keep the template editor open when a selection drag ends outside its bounds.");
  assert.equal(await field.inputValue(), draft, "Preserve unsaved template text when a selection drag ends on the backdrop.");
  await clickBackdrop(page, editor);
  assert.ok(await editor.isVisible(), "Keep the template editor open on backdrop clicks.");
  assert.equal(await field.inputValue(), draft, "Preserve unsaved template text when the backdrop is clicked.");
}

export async function checkTemplatePointers(page: Page, drawer: Locator, roleButton: Locator) {
  await dragToBackdrop(page, drawer, drawer.locator(".template-instructions"));
  assert.ok(await drawer.isVisible(), "Close Role details only when the pointer starts and ends on the backdrop.");
  await drawer.getByRole("button", { name: "Default model for Designer" }).click();
  const menu = page.getByRole("listbox");
  await menu.waitFor();
  await clickBackdrop(page, drawer);
  await menu.waitFor({ state: "hidden" });
  assert.ok(await drawer.isVisible(), "A backdrop click while the model menu is open must close only the menu.");
  await clickBackdrop(page, drawer);
  await drawer.waitFor({ state: "hidden" });

  await roleButton.click();
  await drawer.getByRole("button", { name: "Edit role" }).click();
  const roleEditor = page.getByRole("dialog", { name: "Edit role", exact: true });
  await checkDraft(page, roleEditor, roleEditor.getByLabel("Role instructions"), "Unsaved review instructions.");
  await roleEditor.getByRole("button", { name: "Cancel" }).click();

  await page.getByRole("button", { name: "New team template", exact: true }).click();
  const teamEditor = page.getByRole("dialog", { name: "New team template", exact: true });
  const name = teamEditor.getByLabel("Team template name");
  const draft = "Unsaved review team";
  await checkDraft(page, teamEditor, name, draft);
  await teamEditor.getByRole("button", { name: "Designer model", exact: true }).click();
  await menu.waitFor();
  await clickBackdrop(page, teamEditor);
  await menu.waitFor({ state: "hidden" });
  assert.ok(await teamEditor.isVisible(), "Closing the Team model menu from the backdrop must keep the editor open.");
  assert.equal(await name.inputValue(), draft, "Closing the Team model menu must preserve the draft name.");
  await teamEditor.getByRole("button", { name: "Cancel" }).click();
}
